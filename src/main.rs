#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
use windows::core::{HSTRING, w};

use one_desktop::hotkey::HotkeyMode;
use one_desktop::instance::SingleInstanceGuard;
use one_desktop::tray;

fn parse_mode_from_args() -> HotkeyMode {
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--win-shift-d" => return HotkeyMode::WinShiftD,
            "--win-d" => return HotkeyMode::WinD,
            _ => {}
        }
    }
    HotkeyMode::WinD
}

fn show_error_dialog(message: &str) {
    let body = HSTRING::from(message);
    unsafe {
        MessageBoxW(None, &body, w!("One Desktop"), MB_OK | MB_ICONERROR);
    }
}

fn main() {
    let _instance_guard = match SingleInstanceGuard::acquire() {
        Ok(Some(guard)) => guard,
        Ok(None) => return, // Another instance is already running.
        Err(err) => {
            show_error_dialog(&format!("Failed to initialize single-instance lock: {err}"));
            return;
        }
    };

    let initial_mode = parse_mode_from_args();
    if let Err(err) = tray::run(initial_mode) {
        show_error_dialog(&format!("Failed to start One Desktop: {err}"));
    }
}
