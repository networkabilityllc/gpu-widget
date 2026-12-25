#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(windows))]
compile_error!("This application targets Windows 10/11 (64-bit).");

#[cfg(windows)]
mod processes;
mod telemetry;
mod app_icon;
#[cfg(windows)]
mod windows_integration;

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Vec2};
use processes::{Processes, Top, Usage, TOP};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};
use telemetry::{Monitor, Point, Sample, State, HISTORY};
use windows_integration::{Tray, TrayAction};

const TITLE: &str = "NVIDIA GPU Widget";
const BASE: Vec2 = Vec2::new(350.0, 412.0);
const MIN_SCALE: f32 = 0.85;
const MAX_SCALE: f32 = 3.0;
const BG: Color32 = Color32::from_rgb(16, 19, 24);
const CARD: Color32 = Color32::from_rgb(29, 34, 41);
const TRACK: Color32 = Color32::from_rgb(48, 55, 65);
const TEXT: Color32 = Color32::from_rgb(242, 245, 247);
const MUTED: Color32 = Color32::from_rgb(158, 170, 184);
const GREEN: Color32 = Color32::from_rgb(145, 211, 75);
const AMBER: Color32 = Color32::from_rgb(233, 180, 76);
const YELLOW: Color32 = Color32::from_rgb(250, 219, 60);
const RED: Color32 = Color32::from_rgb(248, 115, 106);
const BLUE: Color32 = Color32::from_rgb(96, 165, 250);

#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    always_on_top: bool,
    scale: f32,
    opacity: u8,
    gpu: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self { always_on_top: false, scale: 1.0, opacity: 100, gpu: 0 }
    }
}

struct Widget {
    settings: Settings,
    monitor: Monitor,
    processes: Processes,
    state: State,
    /// Pointer offset from the window corner while the resize grip is dragged.
    grip: Option<Vec2>,
    notice: Option<String>,
    settings_open: bool,
    startup: bool,
    demo: bool,
    tray: Option<Tray>,
    tray_attempted: bool,
    applied_opacity: Option<u8>,
    applied_top: Option<bool>,
}

impl Widget {
    fn new(cc: &eframe::CreationContext<'_>, demo: bool, reset: bool) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let mut settings: Settings = cc.storage
            .and_then(|s| eframe::get_value(s, "gpu-widget-settings"))
            .unwrap_or_default();
        if reset {
            settings = Settings::default();
        }
        if !settings.scale.is_finite() {
            settings.scale = 1.0;
        }
        settings.scale = settings.scale.clamp(MIN_SCALE, MAX_SCALE);
        settings.opacity = settings.opacity.clamp(45, 100);
        let monitor = Monitor::start(settings.gpu, demo, cc.egui_ctx.clone());
        let processes = Processes::start(demo, cc.egui_ctx.clone());
        Self {
            settings, monitor, processes, state: State::default(), grip: None,
            notice: None, settings_open: false,
            startup: windows_integration::startup_enabled(),
            demo, tray: None, tray_attempted: false,
            applied_opacity: None, applied_top: None,
        }
    }

    fn live(&self) -> bool {
        self.state.updated.is_some_and(|t| t.elapsed().as_secs() < 5)
    }

    fn dashboard(&mut self, ui: &mut egui::Ui) {
        let (rect, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
        let p = Panel::new(ui, rect);
        p.fill([0.0, 0.0, BASE.x, BASE.y], BG, 0.0);
        p.fill([0.0, 0.0, BASE.x, 3.0], GREEN, 0.0);

        if p.button(ui, [257.0, 12.0, 44.0, 22.0], "SET", "Widget settings") {
            self.settings_open = true;
        }
        if p.button(ui, [304.0, 12.0, 19.0, 22.0], "–", "Minimize") {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        if p.button(ui, [326.0, 12.0, 19.0, 22.0], "×", "Exit widget") {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let drag = ui.interact(p.rect([0.0, 3.0, 254.0, 62.0]),
            ui.id().with("drag_handle"), Sense::click_and_drag());
        if drag.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }

        p.fill([15.0, 16.0, 13.0, 13.0], GREEN, 3.0);
        p.text(36.0, 22.5, "NVIDIA GPU", 11.0, MUTED, Align2::LEFT_CENTER);
        let name = if self.state.sample.name.is_empty() { "GPU monitor" }
            else { self.state.sample.name.strip_prefix("NVIDIA ").unwrap_or(&self.state.sample.name) };
        p.text(15.0, 42.0, &shorten(name, 32), 18.0, TEXT, Align2::LEFT_CENTER);
        let details = if self.demo {
            "Simulated telemetry • preview mode".to_owned()
        } else {
            match (&self.state.sample.driver, &self.state.sample.cuda) {
                (Some(driver), Some(cuda)) => format!("Driver {driver}  •  CUDA {cuda}"),
                (Some(driver), None) => format!("Driver {driver}"),
                _ => "NVIDIA Management Library".to_owned(),
            }
        };
        p.text(15.0, 61.0, &details, 11.0, MUTED, Align2::LEFT_CENTER);
        p.fill([15.0, 74.0, 320.0, 1.0], TRACK, 0.0);

        let blank = Sample::default();
        let live = self.live();
        let sample = if live { &self.state.sample } else { &blank };
        let gpu = sample.gpu.map(f64::from);
        p.meter(15.0, 90.0, "GPU utilization", gpu, 0, GREEN);

        let memory = sample.memory_percent();
        p.meter(15.0, 141.0, "VRAM utilization", memory, 1, memory_color(memory));
        let memory_text = sample.memory
            .map(|(used, total)| format!("{} / {} MiB  •  {:.2} / {:.2} GiB", used / 1_048_576, total / 1_048_576, bytes_to_gib(used), bytes_to_gib(total)))
            .unwrap_or_else(|| "Memory data unavailable".to_owned());
        p.text(15.0, 174.0, &memory_text, 11.0, MUTED, Align2::LEFT_CENTER);

        p.history([15.0, 189.0, 320.0, 66.0], &self.state.history);

        let temperature = sample.temperature.map(|n| format!("{n}°C")).unwrap_or("—".into());
        let thermal_color = temperature_color(sample.temperature, sample.temperature_limit);
        let power = sample.power.map(|w| format!("{w:.0} W")).unwrap_or("—".into());
        let power_subtitle = sample.power_limit
            .map(|w| format!("Limit {w:.0} W")).unwrap_or("Limit unavailable".into());
        let power_fraction = match (sample.power, sample.power_limit) {
            (Some(w), Some(l)) if l > 0.0 => Some(w / l),
            _ => None,
        };
        p.stat([15.0, 263.0, 156.0, 67.0], "TEMPERATURE", &temperature, thermal_color, None);
        p.stat([179.0, 263.0, 156.0, 67.0], "POWER DRAW", &power, TEXT, Some(&power_subtitle));
        p.bar([190.0, 324.0, 134.0, 3.0], power_fraction, AMBER);

        let fan = sample.fan.map(|n| format!("{n}%")).unwrap_or("—".into());
        p.stat([15.0, 338.0, 156.0, 47.0], "FAN SPEED", &fan, TEXT, None);
        p.stat([179.0, 338.0, 156.0, 47.0], "PERFORMANCE STATE",
            sample.pstate.as_deref().unwrap_or("—"), TEXT, None);

        let (color, state) = if self.demo { (AMBER, "Demo") }
            else if !live && self.state.error.is_some() { (RED, "NVML unavailable") }
            else if !live && self.state.updated.is_some() { (AMBER, "Telemetry stale") }
            else if !live { (MUTED, "Connecting") }
            else if sample.gpu.is_none() && sample.memory.is_none() { (AMBER, "Limited telemetry") }
            else { (GREEN, "Live") };
        p.fill([15.0, 397.0, 7.0, 7.0], color, 3.0);
        p.text(28.0, 400.5, state, 10.5, color, Align2::LEFT_CENTER);
        p.text(326.0, 400.5, "1 s refresh", 10.5, MUTED, Align2::RIGHT_CENTER);
        if let Some(error) = &self.state.error {
            ui.interact(p.rect([12.0, 387.0, 230.0, 25.0]),
                ui.id().with("error_tooltip"), Sense::hover()).on_hover_text(error.as_str());
        }
        self.top_users(ui, &p, 90.0, "TOP GPU USERS", GREEN, |top| &top.gpu, |v| format!("{v:.1}%"));
        self.top_users(ui, &p, 141.0, "TOP VRAM USERS", BLUE, |top| &top.memory, format_memory);
        self.resize_grip(ui, &p);
    }

    /// Info icon beside a meter, listing the programs that use the most of it.
    #[allow(clippy::too_many_arguments)]
    fn top_users(&self, ui: &mut egui::Ui, p: &Panel, y: f32, title: &str, color: Color32,
        list: fn(&Top) -> &[Usage], format: fn(f64) -> String) {
        let response = ui.interact(p.rect([315.0, y - 12.0, 24.0, 24.0]),
            ui.id().with(title), Sense::hover());
        let hovered = response.hovered();
        p.info_icon(327.0, y, if hovered { TEXT } else { MUTED });
        if !hovered {
            return;
        }
        let top = self.processes.top(self.state.sample.bus);
        // Shown at once, and kept up while the pointer moves within the icon.
        egui::show_tooltip_for(ui.ctx(), response.layer_id, response.id.with("panel"),
            &response.rect, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                match top {
                    Some(Ok(top)) => p.usage_list(ui, title, color, list(&top), format),
                    Some(Err(error)) => p.row(ui, &error, "", 10.0, RED),
                    None if self.state.sample.bus.is_none() => p.row(ui, "GPU not available", "", 10.0, MUTED),
                    None => p.row(ui, "Measuring…", "", 10.0, MUTED),
                }
            });
    }

    /// Resize from the bottom-right corner with the aspect ratio locked. The
    /// result is the same saved scale that the settings slider controls.
    fn resize_grip(&mut self, ui: &mut egui::Ui, p: &Panel) {
        let response = ui.interact(p.rect([BASE.x - 20.0, BASE.y - 20.0, 20.0, 20.0]),
            ui.id().with("resize_grip"), Sense::drag())
            .on_hover_cursor(egui::CursorIcon::ResizeNwSe);
        let color = if response.hovered() || response.dragged() { TEXT } else { MUTED };
        for inset in [6.0, 10.0, 14.0] {
            p.painter.line_segment([p.pos(BASE.x - inset, BASE.y - 3.0),
                p.pos(BASE.x - 3.0, BASE.y - inset)], egui::Stroke::new(p.scale, color));
        }
        if !response.dragged() {
            self.grip = None;
            return;
        }
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeNwSe);
        // The window's top-left corner stays put, so pointer positions remain
        // comparable from one resize to the next.
        if let Some(pointer) = response.interact_pointer_pos() {
            let pointer = pointer.to_vec2();
            let offset = *self.grip.get_or_insert(BASE * self.settings.scale - pointer);
            let scale = scale_for(pointer + offset);
            if (scale - self.settings.scale).abs() > 0.001 {
                self.settings.scale = scale;
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::InnerSize(BASE * scale));
            }
        }
    }

    fn settings_view(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.heading("Widget settings");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Back").clicked() {
                        self.settings_open = false;
                    }
                });
            });
            ui.separator();
            ui.add_space(3.0);
            ui.checkbox(&mut self.settings.always_on_top, "Always on top");
            if ui.add_enabled(!self.demo, egui::Checkbox::new(&mut self.startup,
                "Launch when I sign in")).changed() {
                match windows_integration::set_startup(self.startup) {
                    Ok(()) => self.notice = None,
                    Err(error) => {
                        self.startup = windows_integration::startup_enabled();
                        self.notice = Some(format!("Startup: {error}"));
                    }
                }
            }
            ui.label("Widget size");
            if ui.add(egui::Slider::new(&mut self.settings.scale, MIN_SCALE..=MAX_SCALE)
                .step_by(0.05).custom_formatter(|n, _| format!("{:.0}%", n * 100.0))).changed() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::InnerSize(BASE * self.settings.scale));
            }
            ui.label("Window opacity");
            ui.add(egui::Slider::new(&mut self.settings.opacity, 45..=100).suffix("%"));

            let count = self.state.sample.count;
            if count > 1 && !self.demo {
                egui::ComboBox::from_label("GPU")
                    .selected_text(format!("GPU {}", self.state.sample.index))
                    .show_ui(ui, |ui| {
                        for index in 0..count {
                            if ui.selectable_value(&mut self.settings.gpu, index, format!("GPU {index}")).changed() {
                                self.monitor.select(index);
                                self.state = State::default();
                            }
                        }
                    });
            }
            ui.add_space(6.0);
            if ui.button("Reset appearance").clicked() {
                self.settings.scale = 1.0;
                self.settings.opacity = 100;
                self.settings.always_on_top = false;
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::InnerSize(BASE));
            }
            if let Some(message) = &self.notice {
                ui.colored_label(AMBER, message);
            }
            if let Some(message) = &self.state.error {
                ui.colored_label(RED, message);
            } else {
                ui.small(if self.demo { "Preview mode. No GPU is being queried." }
                    else { "Read-only NVML telemetry. Fan speed refers to fan 0." });
            }
            ui.small("Position and appearance are saved automatically.");
        });
    }
}

impl eframe::App for Widget {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if !self.tray_attempted {
            self.tray_attempted = true;
            match Tray::create(ctx.clone(), frame) {
                Ok(tray) => self.tray = Some(tray),
                Err(error) => self.notice = Some(format!("Tray icon: {error}")),
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(BASE * self.settings.scale));
        }
        self.state = self.monitor.snapshot();
        if let Some(tray) = &self.tray {
            while let Ok(action) = tray.receiver.try_recv() {
                match action {
                    TrayAction::Show => {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                    TrayAction::Exit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                }
            }
        }

        if self.applied_top != Some(self.settings.always_on_top) {
            let level = if self.settings.always_on_top { egui::WindowLevel::AlwaysOnTop }
                else { egui::WindowLevel::Normal };
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(level));
            self.applied_top = Some(self.settings.always_on_top);
        }
        if self.applied_opacity != Some(self.settings.opacity) {
            if let Err(error) = windows_integration::set_opacity(frame, self.settings.opacity) {
                self.notice = Some(format!("Opacity: {error}"));
                self.settings.opacity = 100;
                let _ = windows_integration::set_opacity(frame, 100);
            }
            self.applied_opacity = Some(self.settings.opacity);
        }

        let margin = if self.settings_open { 12 } else { 0 };
        egui::CentralPanel::default().frame(
            egui::Frame::new().fill(BG).inner_margin(egui::Margin::same(margin)),
        ).show(ctx, |ui| {
            if self.settings_open {
                self.settings_view(ui);
            } else {
                self.dashboard(ui);
            }
        });
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, "gpu-widget-settings", &self.settings);
    }
}

fn bytes_to_gib(bytes: u64) -> f64 {
    bytes as f64 / 1_073_741_824.0
}

fn format_memory(bytes: f64) -> String {
    let mib = bytes / 1_048_576.0;
    if mib >= 1024.0 { format!("{:.2} GiB", mib / 1024.0) } else { format!("{mib:.0} MiB") }
}

/// Scale whose window best matches the requested size at the fixed aspect ratio.
fn scale_for(size: Vec2) -> f32 {
    (size.dot(BASE) / BASE.length_sq()).clamp(MIN_SCALE, MAX_SCALE)
}

/// Yellow within 10 degrees of the GPU's maximum operating temperature, and
/// red from there on. Assumes 85 when the GPU does not report a maximum.
fn temperature_color(temperature: Option<u32>, limit: Option<u32>) -> Color32 {
    let limit = limit.unwrap_or(85);
    match temperature {
        Some(t) if t >= limit => RED,
        Some(t) if t + 10 >= limit => YELLOW,
        Some(_) => GREEN,
        None => MUTED,
    }
}

/// Models that no longer fit in VRAM spill into much slower system memory.
fn memory_color(percent: Option<f64>) -> Color32 {
    match percent {
        Some(p) if p >= 97.0 => RED,
        Some(p) if p >= 90.0 => AMBER,
        _ => GREEN,
    }
}

fn shorten(text: &str, count: usize) -> String {
    if text.chars().count() > count {
        format!("{}…", text.chars().take(count - 1).collect::<String>())
    } else {
        text.to_owned()
    }
}

struct Panel {
    painter: egui::Painter,
    origin: Pos2,
    scale: f32,
}

impl Panel {
    fn new(ui: &egui::Ui, rect: Rect) -> Self {
        let scale = (rect.width() / BASE.x).min(rect.height() / BASE.y).max(0.01);
        let origin = rect.center() - BASE * scale / 2.0;
        Self { painter: ui.painter().clone(), origin, scale }
    }

    fn pos(&self, x: f32, y: f32) -> Pos2 {
        self.origin + Vec2::new(x, y) * self.scale
    }

    fn rect(&self, [x, y, w, h]: [f32; 4]) -> Rect {
        Rect::from_min_size(self.pos(x, y), Vec2::new(w, h) * self.scale)
    }

    fn fill(&self, bounds: [f32; 4], color: Color32, radius: f32) {
        self.painter.rect_filled(self.rect(bounds), egui::CornerRadius::same((radius * self.scale).round().clamp(0.0, 255.0) as u8), color);
    }

    fn text(&self, x: f32, y: f32, text: &str, size: f32, color: Color32, align: Align2) {
        self.painter.text(self.pos(x, y), align, text, FontId::proportional(size * self.scale), color);
    }

    fn bar(&self, bounds: [f32; 4], fraction: Option<f64>, color: Color32) {
        self.fill(bounds, TRACK, 3.0);
        if let Some(value) = fraction.filter(|f| f.is_finite()) {
            let w = bounds[2] * value.clamp(0.0, 1.0) as f32;
            if w > 0.0 {
                self.fill([bounds[0], bounds[1], w, bounds[3]], color, 3.0);
            }
        }
    }

    fn meter(&self, x: f32, y: f32, label: &str, value: Option<f64>, decimals: usize, fill: Color32) {
        self.text(x, y, label, 13.0, TEXT, Align2::LEFT_CENTER);
        let color = if value.is_some() { fill } else { MUTED };
        let percentage = value.map(|v| format!("{v:.decimals$}%")).unwrap_or("—".into());
        // Leaves room for the info icon at the end of the row.
        self.text(x + 296.0, y, &percentage, 22.0, color, Align2::RIGHT_CENTER);
        self.fill([x, y + 16.0, 320.0, 8.0], TRACK, 3.0);
        if let Some(v) = value {
            let w = (v / 100.0).clamp(0.0, 1.0) as f32 * 320.0;
            if w > 0.0 {
                self.fill([x, y + 16.0, w, 8.0], fill, 3.0);
            }
        }
    }

    fn history(&self, bounds: [f32; 4], points: &std::collections::VecDeque<Point>) {
        let [x, y, w, h] = bounds;
        self.fill(bounds, CARD, 7.0);
        self.text(x + 11.0, y + 10.0, "LAST 60 SECONDS", 9.0, MUTED, Align2::LEFT_CENTER);
        self.text(x + w - 48.0, y + 10.0, "GPU", 9.0, GREEN, Align2::RIGHT_CENTER);
        self.text(x + w - 11.0, y + 10.0, "VRAM", 9.0, BLUE, Align2::RIGHT_CENTER);

        let (left, top, width, height) = (x + 11.0, y + 21.0, w - 22.0, h - 29.0);
        for fraction in [0.0, 0.5, 1.0] {
            let line = y + 21.0 + height * fraction;
            self.painter.line_segment([self.pos(left, line), self.pos(left + width, line)],
                egui::Stroke::new(0.5 * self.scale, TRACK));
        }
        // Allow half a stroke outside the plot so lines at 0% and 100% stay whole.
        let painter = self.painter.with_clip_rect(
            self.rect([left, top - 1.0, width, height + 2.0]));
        let now = Instant::now();
        let plot = |value: fn(&Point) -> Option<f64>, color: Color32| {
            for (a, b) in points.iter().zip(points.iter().skip(1)) {
                // Leave a gap where samples are missing instead of inventing data.
                if b.at.saturating_duration_since(a.at) > Duration::from_millis(2500) {
                    continue;
                }
                let at = |p: &Point| value(p).map(|v| {
                    let age = now.saturating_duration_since(p.at).as_secs_f32() / HISTORY.as_secs_f32();
                    self.pos(left + width * (1.0 - age),
                        top + height * (1.0 - (v / 100.0).clamp(0.0, 1.0) as f32))
                });
                if let (Some(from), Some(to)) = (at(a), at(b)) {
                    painter.line_segment([from, to], egui::Stroke::new(1.5 * self.scale, color));
                }
            }
        };
        plot(|p| p.memory, BLUE);
        plot(|p| p.gpu, GREEN);
    }

    fn stat(&self, bounds: [f32; 4], label: &str, value: &str, color: Color32, sub: Option<&str>) {
        let [x, y, _, h] = bounds;
        self.fill(bounds, CARD, 7.0);
        self.text(x + 11.0, y + 10.0, label, 9.0, MUTED, Align2::LEFT_CENTER);
        let value_size = if h > 50.0 { 25.0 } else { 19.0 };
        let center = if h > 50.0 { y + 33.0 } else { y + 30.0 };
        self.text(x + 11.0, center, value, value_size, color, Align2::LEFT_CENTER);
        if let Some(subtitle) = sub {
            self.text(x + 11.0, y + 53.0, subtitle, 10.0, MUTED, Align2::LEFT_CENTER);
        }
    }

    fn info_icon(&self, x: f32, y: f32, color: Color32) {
        let center = self.pos(x, y);
        self.painter.circle_stroke(center, 7.0 * self.scale, egui::Stroke::new(1.5 * self.scale, color));
        self.painter.circle_filled(self.pos(x, y - 3.2), 1.2 * self.scale, color);
        // A lowercase "i" with serifs.
        for bar in [[x - 1.0, y - 1.0, 2.0, 5.0], [x - 2.0, y - 1.0, 2.0, 1.1], [x - 2.2, y + 3.0, 4.4, 1.1]] {
            self.fill(bar, color, 0.0);
        }
    }

    fn row(&self, ui: &mut egui::Ui, left: &str, right: &str, size: f32, color: Color32) {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(230.0, 15.0) * self.scale, Sense::hover());
        let font = FontId::proportional(size * self.scale);
        ui.painter().text(rect.left_center(), Align2::LEFT_CENTER, left, font.clone(), color);
        ui.painter().text(rect.right_center(), Align2::RIGHT_CENTER, right, font, color);
    }

    fn usage_list(&self, ui: &mut egui::Ui, title: &str, color: Color32, list: &[Usage],
        format: fn(f64) -> String) {
        self.row(ui, title, "", 9.0, color);
        for usage in list {
            let mut name = shorten(&usage.name, 24);
            if usage.processes > 1 {
                name += &format!(" ({})", usage.processes);
            }
            self.row(ui, &name, &format(usage.value), 11.0, TEXT);
        }
        // Keep the panel the same height as the number of active programs changes.
        for index in list.len()..TOP {
            self.row(ui, if index == 0 { "No activity" } else { "" }, "", 11.0, MUTED);
        }
    }

    fn button(&self, ui: &mut egui::Ui, bounds: [f32; 4], label: &str, tooltip: &str) -> bool {
        let area = self.rect(bounds);
        let response = ui.interact(area, ui.id().with(label), Sense::click());
        if response.hovered() {
            self.fill(bounds, TRACK, 4.0);
        }
        let center = self.pos(bounds[0] + bounds[2] / 2.0, bounds[1] + bounds[3] / 2.0);
        self.painter.text(center, Align2::CENTER_CENTER, label,
            FontId::proportional(11.0 * self.scale), MUTED);
        response.on_hover_text(tooltip).clicked()
    }
}

fn main() -> eframe::Result<()> {
    let demo = std::env::args().any(|arg| arg == "--demo");
    let reset = std::env::args().any(|arg| arg == "--reset-appearance");
    let icon = app_icon::load().expect("Failed to load application icon");
    let (width, height) = icon.dimensions();

    let icon_data = egui::IconData {
        rgba: icon.into_raw(),
        width,
        height,
    };

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(TITLE)
            .with_icon(icon_data)
            .with_inner_size(BASE)
            .with_decorations(false)
            .with_resizable(false),
        ..Default::default()
    };
    eframe::run_native(
        TITLE,
        options,
        Box::new(move |cc| Ok(Box::new(Widget::new(cc, demo, reset)))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_convert_to_gib() {
        assert_eq!(bytes_to_gib(1_073_741_824 * 16), 16.0);
    }

    fn demo_widget(ctx: &egui::Context) -> Widget {
        Widget {
            settings: Settings::default(), monitor: Monitor::start(0, true, ctx.clone()),
            processes: Processes::start(true, ctx.clone()),
            state: State::default(), grip: None, notice: None, settings_open: false,
            startup: false, demo: true, tray: None, tray_attempted: true,
            applied_opacity: None, applied_top: None,
        }
    }

    /// Runs one dashboard frame and applies any resize to the simulated window.
    fn frame(ctx: &egui::Context, widget: &mut Widget, size: &mut Vec2, events: Vec<egui::Event>) -> String {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, *size)),
            events,
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::new())
                .show(ctx, |ui| widget.dashboard(ui));
        });
        for command in &output.viewport_output[&egui::ViewportId::ROOT].commands {
            if let egui::ViewportCommand::InnerSize(new) = command {
                *size = *new;
            }
        }
        output.shapes.iter().filter_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) => Some(format!("{}\n", text.galley.text())),
            _ => None,
        }).collect()
    }

    #[test]
    fn hovering_each_info_icon_lists_its_own_top_users() {
        let ctx = egui::Context::default();
        let mut widget = demo_widget(&ctx);
        let mut size = BASE;
        let mut hover = |pos| {
            // egui measures a new tooltip for one frame before painting it.
            frame(&ctx, &mut widget, &mut size, vec![egui::Event::PointerMoved(pos)]);
            frame(&ctx, &mut widget, &mut size, vec![]);
            frame(&ctx, &mut widget, &mut size, vec![])
        };
        let gpu = hover(Pos2::new(327.0, 90.0));
        for expected in ["TOP GPU USERS", "example-browser (6)", "71.0%"] {
            assert!(gpu.contains(expected), "missing {expected} in {gpu}");
        }
        assert!(!gpu.contains("TOP VRAM USERS"));
        let memory = hover(Pos2::new(327.0, 141.0));
        for expected in ["TOP VRAM USERS", "example-browser (6)", "9.00 GiB", "640 MiB"] {
            assert!(memory.contains(expected), "missing {expected} in {memory}");
        }
        assert!(!memory.contains("TOP GPU USERS"));
        assert!(!hover(Pos2::new(100.0, 200.0)).contains("USERS"));
    }

    #[test]
    fn dragging_grip_resizes_with_locked_aspect_ratio() {
        let ctx = egui::Context::default();
        let mut widget = demo_widget(&ctx);
        let mut size = BASE;
        let start = (BASE - Vec2::splat(8.0)).to_pos2();
        let press = |pos, pressed| egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
        };
        frame(&ctx, &mut widget, &mut size, vec![egui::Event::PointerMoved(start)]);
        frame(&ctx, &mut widget, &mut size, vec![press(start, true)]);
        assert_eq!(size, BASE, "pressing the grip must not make the window jump");

        // Moves beyond the current window edge, as when dragging outwards.
        for step in 1..=10 {
            let pos = start + BASE * 0.05 * step as f32;
            frame(&ctx, &mut widget, &mut size, vec![egui::Event::PointerMoved(pos)]);
        }
        assert!((size - BASE * 1.5).length() < 1.0, "{size:?}");
        assert!((widget.settings.scale - 1.5).abs() < 0.005);

        // Sideways only: the height must follow the width.
        let wide = start + BASE * 0.5 + Vec2::new(100.0, 0.0);
        frame(&ctx, &mut widget, &mut size, vec![egui::Event::PointerMoved(wide)]);
        assert!(size.y > BASE.y * 1.5 && (size.x / size.y - BASE.x / BASE.y).abs() < 0.001);

        frame(&ctx, &mut widget, &mut size, vec![egui::Event::PointerMoved(Pos2::ZERO)]);
        assert_eq!(size, BASE * MIN_SCALE);
        frame(&ctx, &mut widget, &mut size, vec![press(Pos2::ZERO, false)]);
        frame(&ctx, &mut widget, &mut size, vec![egui::Event::PointerMoved(wide)]);
        assert_eq!(size, BASE * MIN_SCALE, "resizing must stop on release");
    }

    #[test]
    fn resizing_keeps_scale_in_range() {
        assert!((scale_for(BASE * 1.4) - 1.4).abs() < 0.001);
        assert_eq!(scale_for(Vec2::ZERO), MIN_SCALE);
        assert_eq!(scale_for(BASE * 10.0), MAX_SCALE);
    }

    #[test]
    fn temperature_color_follows_the_gpu_limit() {
        for (temperature, color) in [(76, GREEN), (77, YELLOW), (86, YELLOW), (87, RED), (95, RED)] {
            assert_eq!(temperature_color(Some(temperature), Some(87)), color, "{temperature}");
        }
        assert_eq!(temperature_color(Some(75), None), YELLOW);
        assert_eq!(temperature_color(Some(85), None), RED);
        assert_eq!(temperature_color(None, Some(87)), MUTED);
    }

    #[test]
    fn memory_color_warns_as_vram_fills() {
        assert_eq!(memory_color(Some(89.9)), GREEN);
        assert_eq!(memory_color(Some(90.0)), AMBER);
        assert_eq!(memory_color(Some(97.0)), RED);
    }

    #[test]
    fn title_shortening_respects_unicode() {
        assert_eq!(shorten("GPU", 6), "GPU");
        assert_eq!(shorten("abcdef", 4), "abc…");
    }
}
