use eframe::egui;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    io,
    sync::{atomic::{AtomicBool, Ordering}, mpsc::{self, Receiver}, Arc},
    thread,
    time::Duration,
};
use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem},
    Icon, TrayIcon, TrayIconBuilder,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetWindowLongPtrW, SetLayeredWindowAttributes, SetWindowLongPtrW,
    ShowWindowAsync, PostMessageW, GWL_EXSTYLE, LWA_ALPHA, WS_EX_LAYERED,
    SW_RESTORE, WM_CLOSE,
};
use winreg::{enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE}, RegKey};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_NAME: &str = "NvidiaGpuWidget";

pub fn startup_enabled() -> bool {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(RUN_KEY, KEY_READ)
        .and_then(|key| key.get_value::<String, _>(RUN_NAME))
        .is_ok()
}

pub fn set_startup(enabled: bool) -> io::Result<()> {
    let current_user = RegKey::predef(HKEY_CURRENT_USER);
    if enabled {
        let executable = std::env::current_exe()?;
        let (key, _) = current_user.create_subkey(RUN_KEY)?;
        key.set_value(RUN_NAME, &format!("\"{}\"", executable.display()))
    } else {
        match current_user.open_subkey_with_flags(RUN_KEY, KEY_SET_VALUE) {
            Ok(key) => match key.delete_value(RUN_NAME) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                result => result,
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}

fn hwnd(frame: &eframe::Frame) -> Result<windows_sys::Win32::Foundation::HWND, String> {
    let handle = frame.window_handle().map_err(|e| e.to_string())?;
    let RawWindowHandle::Win32(win) = handle.as_raw() else {
        return Err("Not a Windows window handle.".into());
    };
    Ok(win.hwnd.get() as windows_sys::Win32::Foundation::HWND)
}

pub fn set_opacity(frame: &eframe::Frame, percent: u8) -> Result<(), String> {
    let hwnd = hwnd(frame)?;
    // Safety: the handle is supplied by the live eframe window, and all changes
    // run on the UI thread. No window pointers or application data are written.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if percent >= 100 {
            if style & WS_EX_LAYERED as isize != 0 {
                // Restore full opacity and remove the layered style.
                SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style & !(WS_EX_LAYERED as isize));
            }
            return Ok(());
        }
        let alpha = (f32::from(percent.clamp(45, 100)) * 2.55).round() as u8;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_LAYERED as isize);
        if SetLayeredWindowAttributes(hwnd, 0, alpha, LWA_ALPHA) == 0 {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style);
            return Err(io::Error::last_os_error().to_string());
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub enum TrayAction {
    Show,
    Exit,
}

pub struct Tray {
    _icon: TrayIcon,
    pub receiver: Receiver<TrayAction>,
    stop: Arc<AtomicBool>,
}

impl Tray {
    pub fn create(ctx: egui::Context, frame: &eframe::Frame) -> Result<Self, String> {
        let window = hwnd(frame)? as isize;
        let menu = Menu::new();
        let show = MenuItem::new("Show GPU widget", true, None);
        let exit = MenuItem::new("Exit", true, None);
        menu.append(&show).map_err(|e| e.to_string())?;
        menu.append(&exit).map_err(|e| e.to_string())?;
        let show_id = show.id().clone();
        let exit_id = exit.id().clone();

        // A small original monitor icon, generated from pixels.
        let mut pixels = vec![0u8; 32 * 32 * 4];
        for y in 0..32usize {
            for x in 0..32usize {
                let i = (y * 32 + x) * 4;
                let active = (5..27).contains(&x) && (5..25).contains(&y);
                let bar = ((8..12).contains(&x) && (17..22).contains(&y))
                    || ((14..18).contains(&x) && (13..22).contains(&y))
                    || ((20..24).contains(&x) && (9..22).contains(&y));
                let rgba = if bar { [145, 211, 75, 255] }
                    else if active { [31, 37, 44, 255] }
                    else { [0, 0, 0, 0] };
                pixels[i..i+4].copy_from_slice(&rgba);
            }
        }
        let icon = Icon::from_rgba(pixels, 32, 32).map_err(|e| e.to_string())?;
        let tray = TrayIconBuilder::new()
            .with_tooltip("NVIDIA GPU Widget")
            .with_menu(Box::new(menu))
            .with_icon(icon)
            .build().map_err(|e| e.to_string())?;

        // Wake egui when a tray command arrives, even while minimized.
        let events = MenuEvent::receiver().clone();
        let (tx, receiver) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        thread::spawn(move || {
            while !stopping.load(Ordering::Relaxed) {
                if let Ok(event) = events.recv_timeout(Duration::from_secs(1)) {
                    let action = if event.id == show_id { Some(TrayAction::Show) }
                        else if event.id == exit_id { Some(TrayAction::Exit) }
                        else { None };
                    if let Some(action) = action {
                        // Restore or request close using Windows messages even
                        // if the minimized egui viewport is not repainting.
                        let window = window as windows_sys::Win32::Foundation::HWND;
                        unsafe {
                            match action {
                                TrayAction::Show => { ShowWindowAsync(window, SW_RESTORE); }
                                TrayAction::Exit => { PostMessageW(window, WM_CLOSE, 0, 0); }
                            }
                        }
                        if tx.send(action).is_err() {
                            break;
                        }
                        ctx.request_repaint();
                    }
                }
            }
        });
        Ok(Self { _icon: tray, receiver, stop })
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
