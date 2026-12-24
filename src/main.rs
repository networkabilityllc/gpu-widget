#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(windows))]
compile_error!("This application targets Windows 10/11 (64-bit).");

mod telemetry;
#[cfg(windows)]
mod windows_integration;

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Vec2};
use serde::{Deserialize, Serialize};
use std::time::Instant;
use telemetry::{Monitor, Sample};
use windows_integration::{Tray, TrayAction};

const TITLE: &str = "NVIDIA GPU Widget";
const BASE: Vec2 = Vec2::new(350.0, 338.0);
const BG: Color32 = Color32::from_rgb(16, 19, 24);
const CARD: Color32 = Color32::from_rgb(29, 34, 41);
const TRACK: Color32 = Color32::from_rgb(48, 55, 65);
const TEXT: Color32 = Color32::from_rgb(242, 245, 247);
const MUTED: Color32 = Color32::from_rgb(158, 170, 184);
const GREEN: Color32 = Color32::from_rgb(145, 211, 75);
const AMBER: Color32 = Color32::from_rgb(233, 180, 76);
const RED: Color32 = Color32::from_rgb(248, 115, 106);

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
    sample: Sample,
    updated: Option<Instant>,
    error: Option<String>,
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
        settings.scale = settings.scale.clamp(0.85, 1.75);
        settings.opacity = settings.opacity.clamp(45, 100);
        let monitor = Monitor::start(settings.gpu, demo, cc.egui_ctx.clone());
        Self {
            settings, monitor, sample: Sample::default(), updated: None,
            error: None, notice: None, settings_open: false,
            startup: windows_integration::startup_enabled(),
            demo, tray: None, tray_attempted: false,
            applied_opacity: None, applied_top: None,
        }
    }

    fn poll(&mut self) {
        while let Ok(result) = self.monitor.receiver.try_recv() {
            match result {
                Ok(sample) => {
                    self.updated = Some(Instant::now());
                    self.error = None;
                    self.sample = sample;
                }
                Err(error) => {
                    self.updated = None;
                    self.error = Some(error);
                    self.sample = Sample::default();
                }
            }
        }
    }

    fn live(&self) -> bool {
        self.updated.is_some_and(|t| t.elapsed().as_secs() < 5)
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
        let name = if self.sample.name.is_empty() { "GPU monitor" }
            else { self.sample.name.strip_prefix("NVIDIA ").unwrap_or(&self.sample.name) };
        p.text(15.0, 42.0, &shorten(name, 32), 18.0, TEXT, Align2::LEFT_CENTER);
        let details = if self.demo {
            "Simulated telemetry • preview mode".to_owned()
        } else {
            match (&self.sample.driver, &self.sample.cuda) {
                (Some(driver), Some(cuda)) => format!("Driver {driver}  •  CUDA {cuda}"),
                (Some(driver), None) => format!("Driver {driver}"),
                _ => "NVIDIA Management Library".to_owned(),
            }
        };
        p.text(15.0, 61.0, &details, 11.0, MUTED, Align2::LEFT_CENTER);
        p.fill([15.0, 74.0, 320.0, 1.0], TRACK, 0.0);

        let blank = Sample::default();
        let live = self.live();
        let sample = if live { &self.sample } else { &blank };
        let gpu = sample.gpu.map(f64::from);
        p.meter(15.0, 90.0, "GPU utilization", gpu, 0);

        let memory = sample.memory_percent();
        p.meter(15.0, 141.0, "VRAM utilization", memory, 1);
        let memory_text = sample.memory
            .map(|(used, total)| format!("{} / {} MiB  •  {:.2} / {:.2} GiB", used / 1_048_576, total / 1_048_576, bytes_to_gib(used), bytes_to_gib(total)))
            .unwrap_or_else(|| "Memory data unavailable".to_owned());
        p.text(15.0, 174.0, &memory_text, 11.0, MUTED, Align2::LEFT_CENTER);

        let temperature = sample.temperature.map(|n| format!("{n}°C")).unwrap_or("—".into());
        let thermal_color = match sample.temperature {
            Some(t) if t >= 85 => RED,
            Some(t) if t >= 75 => AMBER,
            Some(_) => GREEN,
            None => MUTED,
        };
        let power = sample.power.map(|w| format!("{w:.0} W")).unwrap_or("—".into());
        let power_subtitle = sample.power_limit
            .map(|w| format!("Limit {w:.0} W")).unwrap_or("Limit unavailable".into());
        let power_fraction = match (sample.power, sample.power_limit) {
            (Some(w), Some(l)) if l > 0.0 => Some(w / l),
            _ => None,
        };
        p.stat([15.0, 189.0, 156.0, 67.0], "TEMPERATURE", &temperature, thermal_color, None);
        p.stat([179.0, 189.0, 156.0, 67.0], "POWER DRAW", &power, TEXT, Some(&power_subtitle));
        p.bar([190.0, 250.0, 134.0, 3.0], power_fraction, AMBER);

        let fan = sample.fan.map(|n| format!("{n}%")).unwrap_or("—".into());
        p.stat([15.0, 264.0, 156.0, 47.0], "FAN SPEED", &fan, TEXT, None);
        p.stat([179.0, 264.0, 156.0, 47.0], "PERFORMANCE STATE",
            sample.pstate.as_deref().unwrap_or("—"), TEXT, None);

        let (color, state) = if self.demo { (AMBER, "Demo") }
            else if !live && self.error.is_some() { (RED, "NVML unavailable") }
            else if !live && self.updated.is_some() { (AMBER, "Telemetry stale") }
            else if !live { (MUTED, "Connecting") }
            else if sample.gpu.is_none() && sample.memory.is_none() { (AMBER, "Limited telemetry") }
            else { (GREEN, "Live") };
        p.fill([15.0, 323.0, 7.0, 7.0], color, 3.0);
        p.text(28.0, 326.5, state, 10.5, color, Align2::LEFT_CENTER);
        p.text(335.0, 326.5, "1 s refresh", 10.5, MUTED, Align2::RIGHT_CENTER);
        if let Some(error) = &self.error {
            ui.interact(p.rect([12.0, 313.0, 230.0, 25.0]),
                ui.id().with("error_tooltip"), Sense::hover()).on_hover_text(error.as_str());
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
            if ui.add(egui::Slider::new(&mut self.settings.scale, 0.85..=1.75)
                .step_by(0.05).custom_formatter(|n, _| format!("{:.0}%", n * 100.0))).changed() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::InnerSize(BASE * self.settings.scale));
            }
            ui.label("Window opacity");
            ui.add(egui::Slider::new(&mut self.settings.opacity, 45..=100).suffix("%"));

            let count = self.sample.count;
            if count > 1 && !self.demo {
                egui::ComboBox::from_label("GPU")
                    .selected_text(format!("GPU {}", self.sample.index))
                    .show_ui(ui, |ui| {
                        for index in 0..count {
                            if ui.selectable_value(&mut self.settings.gpu, index, format!("GPU {index}")).changed() {
                                self.monitor.select(index);
                                self.sample = Sample::default();
                                self.updated = None;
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
            if let Some(message) = &self.error {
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
        self.poll();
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

    fn meter(&self, x: f32, y: f32, label: &str, value: Option<f64>, decimals: usize) {
        self.text(x, y, label, 13.0, TEXT, Align2::LEFT_CENTER);
        let color = if value.is_some() { GREEN } else { MUTED };
        let percentage = value.map(|v| format!("{v:.decimals$}%")).unwrap_or("—".into());
        self.text(x + 320.0, y, &percentage, 22.0, color, Align2::RIGHT_CENTER);
        self.fill([x, y + 16.0, 320.0, 8.0], TRACK, 3.0);
        if let Some(v) = value {
            let w = (v / 100.0).clamp(0.0, 1.0) as f32 * 320.0;
            if w > 0.0 {
                self.fill([x, y + 16.0, w, 8.0], GREEN, 3.0);
            }
        }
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
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(TITLE)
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

    #[test]
    fn title_shortening_respects_unicode() {
        assert_eq!(shorten("GPU", 6), "GPU");
        assert_eq!(shorten("abcdef", 4), "abc…");
    }
}
