use nvml_wrapper::{enum_wrappers::device::{TemperatureSensor, TemperatureThreshold}, Nvml};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Default)]
pub struct Sample {
    pub index: u32,
    pub count: u32,
    /// PCI bus number, used to find the same GPU in Windows.
    pub bus: Option<u32>,
    pub name: String,
    pub driver: Option<String>,
    pub cuda: Option<String>,
    pub gpu: Option<u32>,
    pub memory: Option<(u64, u64)>,
    pub temperature: Option<u32>,
    /// Maximum operating temperature reported for this GPU.
    pub temperature_limit: Option<u32>,
    pub power: Option<f64>,
    pub power_limit: Option<f64>,
    pub fan: Option<u32>,
    pub pstate: Option<String>,
}

impl Sample {
    pub fn memory_percent(&self) -> Option<f64> {
        self.memory.and_then(|(used, total)| {
            (total > 0).then(|| used as f64 / total as f64 * 100.0)
        })
    }

    pub fn demo(tick: u32) -> Self {
        // Explicit, synthetic preview data; never used as a live fallback.
        let gpu = [6, 37, 81, 94, 98, 64, 28, 12][tick as usize % 8];
        Self {
            index: 0,
            count: 1,
            bus: None,
            name: "GeForce RTX 5060 Ti".to_owned(),
            driver: Some("demo".to_owned()),
            cuda: None,
            gpu: Some(gpu),
            memory: Some((3206 * 1024 * 1024 + u64::from(gpu) * 120 * 1024 * 1024,
                         16311 * 1024 * 1024)),
            temperature: Some(38 + gpu / 2),
            temperature_limit: Some(87),
            power: Some(28.0 + f64::from(gpu) * 1.45),
            power_limit: Some(180.0),
            fan: Some(gpu / 2),
            pstate: Some(if gpu > 45 { "P0" } else { "P3" }.to_owned()),
        }
    }
}

fn initialize() -> Result<Nvml, String> {
    // Prefer the driver's installed copies over a DLL in the working directory.
    let mut paths = Vec::<PathBuf>::new();
    if let Some(root) = std::env::var_os("SystemRoot") {
        paths.push(PathBuf::from(root).join("System32").join("nvml.dll"));
    }
    if let Some(root) = std::env::var_os("ProgramW6432").or_else(|| std::env::var_os("ProgramFiles")) {
        paths.push(PathBuf::from(root).join("NVIDIA Corporation").join("NVSMI").join("nvml.dll"));
    }
    let mut errors = Vec::new();
    for path in paths {
        if path.is_file() {
            match Nvml::builder().lib_path(path.as_os_str()).init() {
                Ok(nvml) => return Ok(nvml),
                Err(err) => errors.push(format!("{}: {err}", path.display())),
            }
        }
    }

    // Older or unusual driver installations may expose NVML through PATH.
    // Search absolute PATH entries explicitly instead of loading from the CWD.
    if let Some(search_path) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&search_path) {
            if !directory.is_absolute() {
                continue;
            }
            let path = directory.join("nvml.dll");
            if path.is_file() {
                match Nvml::builder().lib_path(path.as_os_str()).init() {
                    Ok(nvml) => return Ok(nvml),
                    Err(err) => errors.push(format!("{}: {err}", path.display())),
                }
            }
        }
    }

    if errors.is_empty() {
        Err("NVML DLL not found. Check the NVIDIA driver installation.".into())
    } else {
        Err(format!("NVML initialization failed: {}", errors.join("; ")))
    }
}

fn read(nvml: &Nvml, index: u32) -> Result<Sample, String> {
    let count = nvml.device_count().map_err(|e| format!("GPU enumeration failed: {e}"))?;
    if count == 0 {
        return Err("No NVIDIA GPU detected.".to_owned());
    }
    let index = index.min(count - 1);
    let device = nvml.device_by_index(index).map_err(|e| format!("GPU {index}: {e}"))?;
    // A failed identity read signifies loss of access to the device, not zero usage.
    let name = device.name().map_err(|e| format!("GPU {index}: {e}"))?;
    let memory = device.memory_info().ok().map(|m| (m.used, m.total));
    let cuda = nvml.sys_cuda_driver_version().ok().filter(|v| *v > 0)
        .map(|v| format!("{}.{}", v / 1000, (v % 1000) / 10));
    let pstate = device.performance_state().ok().and_then(|s| {
        // The wrapped P-state enum contains the known values in P0-P15 order.
        let number = s as u32;
        (number <= 15).then(|| format!("P{number}"))
    });
    Ok(Sample {
        index,
        count,
        bus: device.pci_info().ok().map(|pci| pci.bus),
        name,
        driver: nvml.sys_driver_version().ok(),
        cuda,
        gpu: device.utilization_rates().ok().map(|u| u.gpu),
        memory,
        temperature: device.temperature(TemperatureSensor::Gpu).ok(),
        temperature_limit: device.temperature_threshold(TemperatureThreshold::GpuMax).ok()
            .filter(|limit| *limit > 0),
        power: device.power_usage().ok().map(|mw| f64::from(mw) / 1000.0),
        power_limit: device.enforced_power_limit().ok()
            .or_else(|| device.power_management_limit().ok())
            .map(|mw| f64::from(mw) / 1000.0),
        fan: device.fan_speed(0).ok(),
        pstate,
    })
}

/// Time span covered by the history graph.
pub const HISTORY: Duration = Duration::from_secs(60);

/// One graph point; percentages are None when the metric was unavailable.
#[derive(Clone, Copy, Debug)]
pub struct Point {
    pub at: Instant,
    pub gpu: Option<f64>,
    pub memory: Option<f64>,
}

/// The newest telemetry, stamped when it was read rather than when it is drawn.
#[derive(Clone, Default)]
pub struct State {
    selected: u32,
    pub sample: Sample,
    pub updated: Option<Instant>,
    pub error: Option<String>,
    pub history: VecDeque<Point>,
}

impl State {
    fn publish(&mut self, requested: u32, at: Instant, result: Result<Sample, String>) {
        if requested != self.selected {
            return; // The user switched GPU while this one was being read.
        }
        match result {
            Ok(sample) => {
                self.history.push_back(Point {
                    at,
                    gpu: sample.gpu.map(f64::from),
                    memory: sample.memory_percent(),
                });
                // Keep slightly more than is drawn so the line reaches the left edge.
                while self.history.front().is_some_and(|p| {
                    at.saturating_duration_since(p.at) > HISTORY + Duration::from_secs(2)
                }) {
                    self.history.pop_front();
                }
                self.sample = sample;
                self.updated = Some(at);
                self.error = None;
            }
            Err(error) => {
                self.sample = Sample::default();
                self.updated = None;
                self.error = Some(error);
            }
        }
    }

    fn select(&mut self, index: u32) {
        *self = Self { selected: index, ..Default::default() };
    }
}

pub struct Monitor {
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Monitor {
    pub fn start(index: u32, demo: bool, context: eframe::egui::Context) -> Self {
        let state = Arc::new(Mutex::new(State { selected: index, ..Default::default() }));
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, stopping) = (state.clone(), stop.clone());
        thread::spawn(move || {
            let mut nvml = None;
            let mut ticks = 0u32;
            let mut retry_at = Instant::now();

            while !stopping.load(Ordering::Relaxed) {
                let start = Instant::now();
                let requested = lock(&shared).selected;
                let mut result = None;
                if demo {
                    result = Some(Ok(Sample::demo(ticks)));
                } else {
                    if nvml.is_none() && start >= retry_at {
                        match initialize() {
                            Ok(library) => nvml = Some(library),
                            Err(error) => {
                                retry_at = start + Duration::from_secs(5);
                                result = Some(Err(error));
                            }
                        }
                    }
                    if let Some(library) = &nvml {
                        let reading = read(library, requested);
                        if reading.is_err() {
                            nvml = None;
                            retry_at = start + Duration::from_secs(3);
                        }
                        result = Some(reading);
                    }
                }
                if let Some(result) = result {
                    lock(&shared).publish(requested, Instant::now(), result);
                    context.request_repaint();
                }
                ticks = ticks.wrapping_add(1);
                thread::sleep(Duration::from_secs(1).saturating_sub(start.elapsed()));
            }
        });
        Self { state, stop }
    }

    pub fn snapshot(&self) -> State {
        lock(&self.state).clone()
    }

    pub fn select(&self, index: u32) {
        lock(&self.state).select(index);
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn memory_percentage_uses_allocated_bytes() {
        let sample = Sample { memory: Some((4, 16)), ..Default::default() };
        assert_eq!(sample.memory_percent(), Some(25.0));
    }

    #[test]
    fn missing_or_zero_memory_total_is_not_zero_usage() {
        assert_eq!(Sample::default().memory_percent(), None);
        let sample = Sample { memory: Some((0, 0)), ..Default::default() };
        assert_eq!(sample.memory_percent(), None);
    }

    #[test]
    fn newest_sample_wins_and_history_is_bounded() {
        let start = Instant::now();
        let mut state = State::default();
        for second in 0..200 {
            let sample = Sample { gpu: Some(second), ..Default::default() };
            state.publish(0, start + Duration::from_secs(second.into()), Ok(sample));
        }
        assert_eq!(state.sample.gpu, Some(199));
        assert_eq!(state.updated, Some(start + Duration::from_secs(199)));
        assert_eq!(state.history.len(), 63);
    }

    #[test]
    fn reading_from_previously_selected_gpu_is_discarded() {
        let now = Instant::now();
        let mut state = State::default();
        state.publish(0, now, Ok(Sample::demo(0)));
        state.select(1);
        state.publish(0, now, Ok(Sample::demo(1)));
        assert!(state.updated.is_none() && state.history.is_empty());
        state.publish(1, now, Ok(Sample::demo(2)));
        assert_eq!(state.history.len(), 1);
    }

    #[test]
    fn error_clears_measurements_but_keeps_history() {
        let now = Instant::now();
        let mut state = State::default();
        state.publish(0, now, Ok(Sample::demo(0)));
        state.publish(0, now, Err("lost".into()));
        assert!(state.updated.is_none() && state.sample.gpu.is_none());
        assert_eq!(state.history.len(), 1);
    }

    #[test]
    fn demo_samples_within_expected_bounds() {
        for tick in 0..100 {
            let sample = Sample::demo(tick);
            assert!(sample.gpu.unwrap() <= 100);
            assert!(sample.memory_percent().unwrap() <= 100.0);
            assert!(sample.power.unwrap() <= sample.power_limit.unwrap());
        }
    }
}
