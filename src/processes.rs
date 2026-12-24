//! Per-process GPU and VRAM use, from Windows performance counters.
//! NVML does not report per-process memory for desktop (WDDM) drivers.

use std::{
    collections::HashMap,
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    core::PCWSTR,
    Wdk::Graphics::Direct3D::{
        D3DKMTCloseAdapter, D3DKMTEnumAdapters2, D3DKMTQueryAdapterInfo, D3DKMT_ADAPTERADDRESS,
        D3DKMT_ADAPTERINFO, D3DKMT_CLOSEADAPTER, D3DKMT_ENUMADAPTERS2, D3DKMT_QUERYADAPTERINFO,
        KMTQAITYPE_ADAPTERADDRESS,
    },
    Win32::{
        Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
                TH32CS_SNAPPROCESS,
            },
            Performance::{
                PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData,
                PdhGetFormattedCounterArrayW, PdhOpenQueryW, PDH_FMT_COUNTERVALUE_ITEM_W,
                PDH_FMT_DOUBLE, PDH_MORE_DATA,
            },
        },
    },
};

pub const TOP: usize = 5;
/// Sampling stops this long after the panel was last drawn.
const LINGER: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq)]
pub struct Usage {
    pub name: String,
    pub processes: usize,
    /// GPU percentage or VRAM bytes, depending on the list.
    pub value: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Top {
    pub gpu: Vec<Usage>,
    pub memory: Vec<Usage>,
}

impl Top {
    fn demo() -> Self {
        let list = |items: [(&str, usize, f64); TOP]| items.into_iter()
            .map(|(name, processes, value)| Usage { name: name.into(), processes, value })
            .collect();
        const MIB: f64 = 1_048_576.0;
        Self {
            gpu: list([("example-llm", 1, 71.0), ("example-game", 1, 12.4), ("example-browser", 6, 4.2),
                ("example-video", 1, 1.8), ("example-desktop", 1, 0.6)]),
            memory: list([("example-llm", 1, 9216.0 * MIB), ("example-game", 1, 2150.0 * MIB),
                ("example-browser", 6, 640.0 * MIB), ("example-desktop", 1, 310.0 * MIB),
                ("example-video", 1, 120.0 * MIB)]),
        }
    }
}

#[derive(Default)]
struct Shared {
    /// PCI bus of the displayed GPU, and when the panel last asked for it.
    request: Option<(u32, Instant)>,
    result: Option<(u32, Result<Top, String>)>,
}

/// Samples only while the panel is open; otherwise its thread is parked.
pub struct Processes {
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    thread: thread::Thread,
    demo: bool,
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn wanted(shared: &Mutex<Shared>) -> Option<u32> {
    lock(shared).request.filter(|(_, at)| at.elapsed() < LINGER).map(|(bus, _)| bus)
}

impl Processes {
    pub fn start(demo: bool, context: eframe::egui::Context) -> Self {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (state, stopping) = (shared.clone(), stop.clone());
        let handle = thread::spawn(move || {
            while !stopping.load(Ordering::Relaxed) {
                if wanted(&state).is_none() {
                    lock(&state).result = None;
                    thread::park();
                    continue;
                }
                // Utilization is a rate, so it needs a baseline sample first.
                let query = Query::open();
                thread::sleep(Duration::from_millis(300));
                while let Some(bus) = wanted(&state) {
                    if stopping.load(Ordering::Relaxed) {
                        return;
                    }
                    let result = query.as_ref().map_err(Clone::clone)
                        .and_then(|query| query.top(bus));
                    lock(&state).result = Some((bus, result));
                    context.request_repaint();
                    thread::sleep(Duration::from_secs(1));
                }
            }
        });
        Self { shared, stop, thread: handle.thread().clone(), demo }
    }

    /// Asks for fresh data and returns the latest; None means still measuring.
    pub fn top(&self, bus: Option<u32>) -> Option<Result<Top, String>> {
        if self.demo {
            return Some(Ok(Top::demo()));
        }
        let bus = bus?;
        let mut shared = lock(&self.shared);
        shared.request = Some((bus, Instant::now()));
        let result = shared.result.as_ref().filter(|(b, _)| *b == bus).map(|(_, r)| r.clone());
        drop(shared);
        if result.is_none() {
            self.thread.unpark();
        }
        result
    }
}

impl Drop for Processes {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.unpark();
    }
}

/// An open Windows performance query, closed on drop.
struct Query {
    handle: isize,
    engine: isize,
    memory: isize,
}

impl Query {
    fn open() -> Result<Self, String> {
        let mut query = Self { handle: 0, engine: 0, memory: 0 };
        // Safety: all pointers are to live locals, and the strings are NUL-terminated.
        unsafe {
            check(PdhOpenQueryW(ptr::null(), 0, &mut query.handle))?;
            for (path, counter) in [
                (r"\GPU Engine(*)\Utilization Percentage", &mut query.engine),
                // Not "Dedicated Usage", which counts memory shared between
                // processes repeatedly and can add up to more than the card uses.
                (r"\GPU Process Memory(*)\Local Usage", &mut query.memory),
            ] {
                let path: Vec<u16> = path.encode_utf16().chain([0]).collect();
                check(PdhAddEnglishCounterW(query.handle, path.as_ptr(), 0, counter))?;
            }
            check(PdhCollectQueryData(query.handle))?;
        }
        Ok(query)
    }

    fn top(&self, bus: u32) -> Result<Top, String> {
        let luid = adapter_luid(bus).ok_or("Could not match this GPU to Windows process data.")?;
        // Safety: the query handle stays open for the lifetime of self.
        check(unsafe { PdhCollectQueryData(self.handle) })?;
        let names = process_names();
        // Like Task Manager, a process counts as busy as its busiest engine.
        Ok(Top {
            gpu: rank(per_process(&values(self.engine)?, luid, f64::max), &names, 0.05),
            memory: rank(per_process(&values(self.memory)?, luid, |a, b| a + b), &names, 1.0),
        })
    }
}

impl Drop for Query {
    fn drop(&mut self) {
        if self.handle != 0 {
            // Safety: opened in Query::open and closed only here.
            unsafe { PdhCloseQuery(self.handle) };
        }
    }
}

fn check(status: u32) -> Result<(), String> {
    if status == 0 { Ok(()) } else {
        Err(format!("Windows GPU counters unavailable (0x{status:08X})."))
    }
}

/// Every (instance name, value) currently reported by a wildcard counter.
fn values(counter: isize) -> Result<Vec<(String, f64)>, String> {
    let item = size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
    let (mut bytes, mut count) = (0u32, 0u32);
    let mut buffer: Vec<PDH_FMT_COUNTERVALUE_ITEM_W> = Vec::new();
    // Safety: PDH writes at most `bytes` bytes into the aligned buffer, whose
    // names point into that same buffer and are copied before it is freed.
    unsafe {
        loop {
            let target = if buffer.capacity() == 0 { ptr::null_mut() } else { buffer.as_mut_ptr() };
            match PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, target) {
                PDH_MORE_DATA => {
                    buffer = Vec::with_capacity(bytes as usize / item + 1);
                    bytes = (buffer.capacity() * item) as u32;
                }
                status => break check(status)?,
            }
        }
        if buffer.capacity() == 0 {
            return Ok(Vec::new());
        }
        Ok(std::slice::from_raw_parts(buffer.as_ptr(), count as usize).iter()
            .filter(|i| i.FmtValue.CStatus <= 1) // Valid or new data.
            .map(|i| (wide(i.szName), i.FmtValue.Anonymous.doubleValue))
            .collect())
    }
}

/// Safety: `text` must point to a NUL-terminated UTF-16 string.
unsafe fn wide(text: PCWSTR) -> String {
    let length = (0..).take_while(|&i| *text.add(i) != 0).count();
    String::from_utf16_lossy(std::slice::from_raw_parts(text, length))
}

/// Reads the process and adapter from `pid_1_luid_0x00000000_0x0000ABCD_phys_0...`.
fn parse_instance(name: &str) -> Option<(u32, u64)> {
    let mut parts = name.split('_');
    let hex = |part: Option<&str>| u64::from_str_radix(part?.strip_prefix("0x")?, 16).ok();
    if parts.next()? != "pid" {
        return None;
    }
    let pid = parts.next()?.parse().ok()?;
    if parts.next()? != "luid" {
        return None;
    }
    Some((pid, hex(parts.next())? << 32 | hex(parts.next())?))
}

fn per_process(values: &[(String, f64)], luid: u64, combine: fn(f64, f64) -> f64) -> HashMap<u32, f64> {
    let mut usage = HashMap::new();
    for (instance, value) in values {
        if let Some((pid, adapter)) = parse_instance(instance) {
            if adapter == luid {
                let total = usage.entry(pid).or_insert(0.0);
                *total = combine(*total, *value);
            }
        }
    }
    usage
}

/// Groups processes by program and keeps the largest users.
fn rank(usage: HashMap<u32, f64>, names: &HashMap<u32, String>, minimum: f64) -> Vec<Usage> {
    let mut programs: HashMap<String, (usize, f64)> = HashMap::new();
    for (pid, value) in usage {
        if value > 0.0 {
            let name = names.get(&pid).cloned().unwrap_or_else(|| format!("PID {pid}"));
            let entry = programs.entry(name).or_default();
            entry.0 += 1;
            entry.1 += value;
        }
    }
    let mut ranked: Vec<_> = programs.into_iter()
        .map(|(name, (processes, value))| Usage { name, processes, value })
        .filter(|usage| usage.value >= minimum)
        .collect();
    ranked.sort_by(|a, b| b.value.total_cmp(&a.value).then_with(|| a.name.cmp(&b.name)));
    ranked.truncate(TOP);
    ranked
}

fn process_names() -> HashMap<u32, String> {
    let mut names = HashMap::new();
    // Safety: the entry is sized as the API requires and the handle is closed.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return names;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry);
        while more != 0 {
            let length = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..length]);
            let name = name.strip_suffix(".exe").map(str::to_owned).unwrap_or(name);
            names.insert(entry.th32ProcessID, name);
            more = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
    }
    names
}

/// Finds the Windows adapter ID for the GPU that NVML reports on this PCI bus,
/// so that other GPUs (such as integrated graphics) are not mixed in.
fn adapter_luid(bus: u32) -> Option<u64> {
    let mut found = None;
    // Safety: the array holds as many entries as requested, each query buffer
    // matches its declared size, and every returned handle is closed.
    unsafe {
        let mut list = D3DKMT_ENUMADAPTERS2 { NumAdapters: 0, pAdapters: ptr::null_mut() };
        if D3DKMTEnumAdapters2(&mut list) < 0 {
            return None;
        }
        let mut adapters: Vec<D3DKMT_ADAPTERINFO> = vec![std::mem::zeroed(); list.NumAdapters as usize];
        list.pAdapters = adapters.as_mut_ptr();
        if D3DKMTEnumAdapters2(&mut list) < 0 {
            return None;
        }
        for adapter in adapters.iter().take(list.NumAdapters as usize) {
            let mut address: D3DKMT_ADAPTERADDRESS = std::mem::zeroed();
            let mut query = D3DKMT_QUERYADAPTERINFO {
                hAdapter: adapter.hAdapter,
                Type: KMTQAITYPE_ADAPTERADDRESS,
                pPrivateDriverData: ptr::from_mut(&mut address).cast(),
                PrivateDriverDataSize: size_of::<D3DKMT_ADAPTERADDRESS>() as u32,
            };
            if D3DKMTQueryAdapterInfo(&mut query) >= 0 && address.BusNumber == bus {
                let luid = adapter.AdapterLuid;
                found = found.or(Some(u64::from(luid.HighPart as u32) << 32 | u64::from(luid.LowPart)));
            }
            D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: adapter.hAdapter });
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_names_are_parsed() {
        assert_eq!(parse_instance("pid_44012_luid_0x00000001_0x00014ED1_phys_0_eng_3_engtype_Copy"),
            Some((44012, 0x1_0001_4ed1)));
        assert_eq!(parse_instance("luid_0x0_0x1_phys_0"), None);
        assert_eq!(parse_instance("pid_x_luid_0x0_0x1"), None);
    }

    #[test]
    fn other_gpus_are_ignored_and_busiest_engine_counts() {
        let values = [
            ("pid_1_luid_0x0_0xA_phys_0_eng_0_engtype_3D".to_owned(), 30.0),
            ("pid_1_luid_0x0_0xA_phys_0_eng_1_engtype_Copy".to_owned(), 10.0),
            ("pid_1_luid_0x0_0xB_phys_0_eng_0_engtype_3D".to_owned(), 90.0),
        ];
        assert_eq!(per_process(&values, 0xA, f64::max), HashMap::from([(1, 30.0)]));
    }

    #[test]
    fn programs_are_grouped_sorted_and_limited() {
        let names = (1..=8).map(|pid| (pid, if pid <= 2 { "browser".into() } else { format!("app{pid}") }))
            .collect();
        let mut usage: HashMap<u32, f64> = (1..=8).map(|pid| (pid, f64::from(pid))).collect();
        usage.extend([(1, 10.0), (2, 10.0), (99, 9.0)]);
        let top = rank(usage, &names, 0.05);
        assert_eq!(top.len(), TOP);
        assert_eq!(top[0], Usage { name: "browser".into(), processes: 2, value: 20.0 });
        assert_eq!(top[1].name, "PID 99");
        assert_eq!(top[2].name, "app8");
    }
}
