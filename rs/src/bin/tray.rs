//! remoteagent-tray: the notification-area icon for Claude Chat (the headless hub the phone talks
//! to). Its menu turns Claude Chat on or off; while it is on the tray keeps the remoteagent daemon
//! running (the daemon runs the hub). Starts with Windows (`remoteagent install` registers it).
#![windows_subsystem = "windows"]

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIconBuilder};

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_default().join(".remoteagent")
}

/// On unless switched off here, or remoteagent as a whole is off (`remoteagent off`).
fn is_on() -> bool {
    !home().join("hub-off").exists() && !home().join("off").exists()
}

fn set_on(on: bool) {
    let f = home().join("hub-off");
    let _ = if on { std::fs::remove_file(f) } else { std::fs::write(f, "") };
}

fn pipe_name() -> String {
    format!(r"\\.\pipe\remoteagent-{}", std::env::var("USERNAME").unwrap_or_else(|_| "user".into()))
}

/// Start the daemon unless it is running.
fn ensure_daemon() {
    if std::fs::OpenOptions::new().read(true).write(true).open(pipe_name()).is_ok() {
        return;
    }
    // `remoteagent spawn-daemon` decides how (wallenv or config.env) and detaches it.
    let mut cmd = Command::new(home().join("bin").join("remoteagent.exe"));
    cmd.arg("spawn-daemon");
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x0800_0000 | 0x0000_0200);
    let _ = cmd.spawn();
}

/// A filled circle: green when on, gray when off.
fn icon(on: bool) -> Icon {
    let (n, c) = (32u32, if on { [0x2e, 0xb8, 0x5c] } else { [0x8a, 0x8a, 0x8a] });
    let mut px = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = (x as f32 - 15.5, y as f32 - 15.5);
            let a = ((14.0 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0) * 255.0) as u8;
            px.extend_from_slice(&[c[0], c[1], c[2], a]);
        }
    }
    Icon::from_rgba(px, n, n).expect("valid icon")
}

fn tooltip(on: bool) -> &'static str {
    if on { "Claude Chat: encendido" } else { "Claude Chat: apagado" }
}

fn main() {
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, MSG, SetTimer, TranslateMessage};

    // One tray per user session.
    let name: Vec<u16> = "Local\\remoteagent-tray\0".encode_utf16().collect();
    unsafe {
        CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
    }

    let on = is_on();
    let toggle = CheckMenuItem::new("Claude Chat encendido", true, on, None);
    let quit = MenuItem::new("Apagar y salir", true, None);
    let menu = Menu::new();
    let _ = menu.append_items(&[&toggle, &PredefinedMenuItem::separator(), &quit]);
    let tray = TrayIconBuilder::new().with_menu(Box::new(menu)).with_tooltip(tooltip(on)).with_icon(icon(on)).build().expect("tray icon");

    // Keep the daemon up even with Claude Chat off: it is what hears "activate" from the phone.
    std::thread::spawn(|| {
        loop {
            if !home().join("off").exists() {
                ensure_daemon();
            }
            std::thread::sleep(Duration::from_secs(15));
        }
    });

    let mut shown = on;
    unsafe {
        // Wakes the loop below so the icon follows a switch made from the phone.
        SetTimer(std::ptr::null_mut(), 0, 3000, None);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
            while let Ok(ev) = MenuEvent::receiver().try_recv() {
                if ev.id == quit.id() {
                    set_on(false);
                    return;
                }
                if ev.id == toggle.id() {
                    let on = toggle.is_checked();
                    set_on(on);
                    if on {
                        ensure_daemon();
                    }
                }
            }
            let now = is_on();
            if now != shown {
                shown = now;
                toggle.set_checked(now);
                let _ = tray.set_icon(Some(icon(now)));
                let _ = tray.set_tooltip(Some(tooltip(now)));
            }
        }
    }
}
