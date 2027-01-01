#![windows_subsystem = "windows"]

mod config;
mod physics;
mod process_helper;
mod selftest;
mod settings_window;
mod trail_overlay;
mod tray;
mod win32_hooks;

use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    AreDpiAwarenessContextsEqual, GetThreadDpiAwarenessContext, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE};

fn enable_dpi() -> bool {
    unsafe {
        if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_ok() {
            return true;
        }
        // Manifest already declares PerMonitorV2, so verify active thread context
        AreDpiAwarenessContextsEqual(
            GetThreadDpiAwarenessContext(),
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        )
        .as_bool()
    }
}

fn main() {
    let dpi_ok = enable_dpi();
    let args: Vec<String> = std::env::args().collect();

    if args.len() >= 4 && args[1].eq_ignore_ascii_case("--self-test") {
        let code = selftest::run_self_test(dpi_ok, &args[2], &args[3]);
        std::process::exit(code);
    }

    if args.len() >= 2 && args[1].eq_ignore_ascii_case("--settings") {
        unsafe {
            let Ok(hmutex) = CreateMutexW(None, true, w!("Local\\MouseMomentum_Settings_RS")) else {
                std::process::exit(0);
            };
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(hmutex);
                if let Ok(existing) = FindWindowW(w!("MouseMomentum_Settings_RS"), None) {
                    if !existing.0.is_null() {
                        let _ = ShowWindow(existing, SW_RESTORE);
                        let _ = SetForegroundWindow(existing);
                    }
                }
                std::process::exit(0);
            }
            let code = settings_window::run_settings_window();
            let _ = CloseHandle(hmutex);
            std::process::exit(code);
        }
    }

    unsafe {
        let Ok(hmutex) = CreateMutexW(None, true, w!("Local\\MouseMomentum_Daemon_RS")) else {
            std::process::exit(0);
        };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(hmutex);
            tray::spawn_settings_process();
            std::process::exit(0);
        }
        let code = tray::run_tray_app();
        let _ = CloseHandle(hmutex);
        std::process::exit(code);
    }
}
