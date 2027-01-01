use crate::config::{is_startup_enabled, set_startup_enabled, MomentumConfig};
use crate::process_helper::get_running_windowed_processes;
use crate::tray::reload_message_id;
use crate::win32_hooks::get_dpi_scale_for_point;
use raw_window_handle::{HasWindowHandle, RawWindowHandle, Win32WindowHandle};
use serde::Deserialize;
use std::num::NonZeroIsize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMSBT_MAINWINDOW,
    DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    REG_VALUE_TYPE,
};
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_FILEMUSTEXIST, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST,
    OPENFILENAMEW,
};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GetClientRect,
    GetCursorPos, GetMessageW, GetSystemMetrics, PostMessageW, PostQuitMessage, RegisterClassW,
    SendMessageW, SetWindowPos, ShowWindow, TranslateMessage, HTCAPTION, MSG, SM_CXSCREEN,
    SM_CYSCREEN, SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_MINIMIZE, SW_SHOW,
    WM_DESTROY, WM_ERASEBKGND, WM_NCCALCSIZE, WM_NCLBUTTONDOWN, WM_SIZE, WNDCLASSW, WS_CAPTION,
    WS_MINIMIZEBOX, WS_OVERLAPPED,
};
use wry::{WebContext, WebView, WebViewBuilder};

const SETTINGS_HTML: &str = include_str!("ui/settings.html");

struct WinHandleWrapper(HWND);

impl HasWindowHandle for WinHandleWrapper {
    fn window_handle(
        &self,
    ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
        let raw = NonZeroIsize::new(self.0 .0 as isize).expect("HWND must be non-null");
        let handle = Win32WindowHandle::new(raw);
        let rwh = RawWindowHandle::Win32(handle);
        unsafe { Ok(raw_window_handle::WindowHandle::borrow_raw(rwh)) }
    }
}

#[derive(Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum IpcMessage {
    Init,
    Apply { config: MomentumConfig, startup: bool },
    Save { config: MomentumConfig, startup: bool },
    Reset { lang: String },
    ExportProfile { config: MomentumConfig },
    ImportProfile,
    OpenFolder,
    DragWindow,
    MinimizeWindow,
    CloseWindow,
    RefreshProcesses,
}

static mut SETTINGS_WEBVIEW_PTR: *mut Option<WebView> = std::ptr::null_mut();

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn is_windows_dark() -> bool {
    unsafe {
        let key_w = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
        let val_w = wide("AppsUseLightTheme");
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(key_w.as_ptr()), 0, KEY_READ, &mut hkey).is_err()
        {
            return true;
        }
        let mut data: u32 = 1;
        let mut size = std::mem::size_of::<u32>() as u32;
        let mut kind = REG_VALUE_TYPE(0);
        let ok = RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut kind),
            Some(&mut data as *mut u32 as *mut u8),
            Some(&mut size),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        if ok {
            data == 0
        } else {
            true
        }
    }
}

fn windows_accent_rgb() -> (u8, u8, u8) {
    unsafe {
        let key_w = wide("Software\\Microsoft\\Windows\\DWM");
        let val_w = wide("AccentColor");
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(key_w.as_ptr()), 0, KEY_READ, &mut hkey).is_err()
        {
            return (0, 120, 212);
        }
        let mut data: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let mut kind = REG_VALUE_TYPE(0);
        let ok = RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut kind),
            Some(&mut data as *mut u32 as *mut u8),
            Some(&mut size),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        if ok && data != 0 {
            let r = (data & 0xFF) as u8;
            let g = ((data >> 8) & 0xFF) as u8;
            let b = ((data >> 16) & 0xFF) as u8;
            (r, g, b)
        } else {
            (0, 120, 212)
        }
    }
}

fn derive_fluent_accents() -> (String, String) {
    let (r, g, b) = windows_accent_rgb();
    // Official Fluent 2 blue pair when using default Windows accent #0078D4
    if (r, g, b) == (0, 120, 212) {
        return ("#60CDFF".to_string(), "#005FB8".to_string());
    }
    let lerp = |c: u8, target: f64, t: f64| -> u8 {
        ((c as f64) + (target - c as f64) * t).round().clamp(0.0, 255.0) as u8
    };
    let dark_hex = format!(
        "#{:02X}{:02X}{:02X}",
        lerp(r, 255.0, 0.42),
        lerp(g, 255.0, 0.42),
        lerp(b, 255.0, 0.42)
    );
    let light_hex = format!(
        "#{:02X}{:02X}{:02X}",
        lerp(r, 0.0, 0.15),
        lerp(g, 0.0, 0.15),
        lerp(b, 0.0, 0.15)
    );
    (dark_hex, light_hex)
}

fn webview_data_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let dir = PathBuf::from(local).join("MouseMomentum").join("WebView2");
        let _ = std::fs::create_dir_all(&dir);
        return dir;
    }
    std::env::temp_dir().join("MouseMomentum_WebView2")
}

fn notify_daemon_reload() {
    unsafe {
        let msg = reload_message_id();
        if msg == 0 {
            return;
        }
        if let Ok(daemon) = FindWindowW(w!("MouseMomentum_Daemon_RS"), None) {
            if !daemon.0.is_null() {
                let _ = PostMessageW(daemon, msg, WPARAM(0), LPARAM(0));
            }
        }
    }
}

fn dialog_save_ini(owner: HWND, preset: &str) -> Option<PathBuf> {
    let mut file_buf = vec![0u16; 512];
    let default_name = format!("MouseMomentum-{}.ini", preset);
    for (i, ch) in default_name.encode_utf16().take(510).enumerate() {
        file_buf[i] = ch;
    }
    let filter: Vec<u16> = "MouseMomentum Profile (*.ini)\0*.ini\0All Files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let def_ext = wide("ini");
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: windows::core::PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: file_buf.len() as u32,
        lpstrDefExt: PCWSTR(def_ext.as_ptr()),
        Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST,
        ..Default::default()
    };
    unsafe {
        if GetSaveFileNameW(&mut ofn).as_bool() {
            let end = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
            return Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..end])));
        }
    }
    None
}

fn dialog_open_ini(owner: HWND) -> Option<PathBuf> {
    let mut file_buf = vec![0u16; 512];
    let filter: Vec<u16> = "MouseMomentum Profile (*.ini)\0*.ini\0All Files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: windows::core::PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: file_buf.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST,
        ..Default::default()
    };
    unsafe {
        if GetOpenFileNameW(&mut ofn).as_bool() {
            let end = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
            return Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..end])));
        }
    }
    None
}

fn build_init_payload(cfg: &MomentumConfig) -> String {
    let (accent_dark, accent_light) = derive_fluent_accents();
    let payload = serde_json::json!({
        "type": "init",
        "config": cfg,
        "startup": is_startup_enabled(),
        "dark": is_windows_dark(),
        "accentDark": accent_dark,
        "accentLight": accent_light,
        "processes": get_running_windowed_processes(),
    });
    serde_json::to_string(&payload).unwrap_or_default()
}

pub fn run_settings_window() -> i32 {
    let initial_cfg = MomentumConfig::load();
    let mut pt = POINT::default();
    let dpi = unsafe {
        if GetCursorPos(&mut pt).is_ok() {
            get_dpi_scale_for_point(pt)
        } else {
            1.0
        }
    };
    let w_px = (920.0 * dpi).round() as i32;
    let h_px = (700.0 * dpi).round() as i32;
    let (sx, sy) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let w_px = w_px.min((sx as f64 * 0.94) as i32);
    let h_px = h_px.min((sy as f64 * 0.94) as i32);
    let x_px = ((sx - w_px) / 2).max(0);
    let y_px = ((sy - h_px) / 2).max(0);

    unsafe {
        let hinst = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
        let cls = w!("MouseMomentum_Settings_RS");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(settings_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let Ok(hwnd) = CreateWindowExW(
            Default::default(),
            PCWSTR(cls.as_ptr()),
            w!("MouseMomentum — Settings"),
            WS_OVERLAPPED | WS_CAPTION | WS_MINIMIZEBOX,
            x_px,
            y_px,
            w_px,
            h_px,
            HWND::default(),
            None,
            hinst,
            None,
        ) else {
            return 1;
        };

        let dark_val: i32 = if is_windows_dark() { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_val as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        let round: i32 = DWMWCP_ROUND.0 as i32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
        let backdrop: i32 = DWMSBT_MAINWINDOW.0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &backdrop as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        let _ = SetWindowPos(
            hwnd,
            HWND::default(),
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
        );

        let wv_holder: Box<Option<WebView>> = Box::new(None);
        SETTINGS_WEBVIEW_PTR = Box::into_raw(wv_holder);

        let mut web_ctx = WebContext::new(Some(webview_data_dir()));
        let cfg_arc = Arc::new(Mutex::new(initial_cfg));
        let cfg_ipc = Arc::clone(&cfg_arc);
        let ipc_queue: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let ipc_q_cb = Arc::clone(&ipc_queue);

        let wrapper = WinHandleWrapper(hwnd);
        let webview_res = WebViewBuilder::with_web_context(&mut web_ctx)
            .with_transparent(true)
            .with_html(SETTINGS_HTML)
            .with_ipc_handler(move |req| {
                let body = req.body();
                let Ok(parsed) = serde_json::from_str::<IpcMessage>(body) else {
                    return;
                };
                match parsed {
                    IpcMessage::Init => {
                        let c = cfg_ipc.lock().unwrap().clone();
                        ipc_q_cb.lock().unwrap().push(format!(
                            "window.__onHost({});",
                            build_init_payload(&c)
                        ));
                    }
                    IpcMessage::Apply { mut config, startup } => {
                        config.sanitize();
                        config.save();
                        set_startup_enabled(startup);
                        *cfg_ipc.lock().unwrap() = config;
                        notify_daemon_reload();
                        ipc_q_cb.lock().unwrap().push(
                            "window.__onHost({\"type\":\"toast\",\"kind\":\"applied\"});"
                                .to_string(),
                        );
                    }
                    IpcMessage::Save { mut config, startup } => {
                        config.sanitize();
                        config.save();
                        set_startup_enabled(startup);
                        *cfg_ipc.lock().unwrap() = config;
                        notify_daemon_reload();
                        let _ = PostMessageW(hwnd, windows::Win32::UI::WindowsAndMessaging::WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                    IpcMessage::Reset { lang } => {
                        let mut def = MomentumConfig::default();
                        def.ui_language = if lang.eq_ignore_ascii_case("ar") {
                            "ar".to_string()
                        } else {
                            "en".to_string()
                        };
                        *cfg_ipc.lock().unwrap() = def.clone();
                        ipc_q_cb.lock().unwrap().push(format!(
                            "window.__onHost({});",
                            build_init_payload(&def)
                        ));
                    }
                    IpcMessage::ExportProfile { mut config } => {
                        config.sanitize();
                        if let Some(path) = dialog_save_ini(hwnd, &config.preset) {
                            let ok = config.save_to_file(&path);
                            ipc_q_cb.lock().unwrap().push(format!(
                                "window.__onHost({{\"type\":\"toast\",\"kind\":\"{}\"}});",
                                if ok { "export_ok" } else { "io_err" }
                            ));
                        }
                    }
                    IpcMessage::ImportProfile => {
                        if let Some(path) = dialog_open_ini(hwnd) {
                            let loaded = MomentumConfig::load_from_file(&path);
                            *cfg_ipc.lock().unwrap() = loaded.clone();
                            ipc_q_cb.lock().unwrap().push(format!(
                                "window.__onHost({});",
                                build_init_payload(&loaded)
                            ));
                            ipc_q_cb.lock().unwrap().push(
                                "window.__onHost({\"type\":\"toast\",\"kind\":\"import_ok\"});"
                                    .to_string(),
                            );
                        }
                    }
                    IpcMessage::OpenFolder => {
                        let dir = MomentumConfig::config_dir();
                        let _ = std::fs::create_dir_all(&dir);
                        let dir_w = wide(&dir.to_string_lossy());
                        let op_w = wide("open");
                        let _ = ShellExecuteW(
                            hwnd,
                            PCWSTR(op_w.as_ptr()),
                            PCWSTR(dir_w.as_ptr()),
                            None,
                            None,
                            SW_SHOW,
                        );
                    }
                    IpcMessage::DragWindow => {
                        let _ = ReleaseCapture();
                        let _ = SendMessageW(hwnd, WM_NCLBUTTONDOWN, WPARAM(HTCAPTION as usize), LPARAM(0));
                    }
                    IpcMessage::MinimizeWindow => {
                        let _ = ShowWindow(hwnd, SW_MINIMIZE);
                    }
                    IpcMessage::CloseWindow => {
                        let _ = PostMessageW(hwnd, windows::Win32::UI::WindowsAndMessaging::WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                    IpcMessage::RefreshProcesses => {
                        let procs = serde_json::json!({
                            "type": "processes",
                            "processes": get_running_windowed_processes(),
                        });
                        ipc_q_cb
                            .lock()
                            .unwrap()
                            .push(format!("window.__onHost({});", procs));
                    }
                }
            })
            .build_as_child(&wrapper);

        if let Ok(wv) = webview_res {
            let mut rect = RECT::default();
            let _ = GetClientRect(hwnd, &mut rect);
            let _ = wv.set_bounds(wry::Rect {
                position: wry::dpi::PhysicalPosition::new(0, 0).into(),
                size: wry::dpi::PhysicalSize::new(
                    (rect.right - rect.left).max(1) as u32,
                    (rect.bottom - rect.top).max(1) as u32,
                )
                .into(),
            });
            *SETTINGS_WEBVIEW_PTR = Some(wv);
        } else {
            let _ = DestroyWindow(hwnd);
            drop(Box::from_raw(SETTINGS_WEBVIEW_PTR));
            SETTINGS_WEBVIEW_PTR = std::ptr::null_mut();
            return 1;
        }

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = windows::Win32::UI::WindowsAndMessaging::SetTimer(hwnd, 42, 16, None);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);

            let pending: Vec<String> = {
                let mut q = ipc_queue.lock().unwrap();
                std::mem::take(&mut *q)
            };
            if !pending.is_empty() && !SETTINGS_WEBVIEW_PTR.is_null() {
                if let Some(wv) = (*SETTINGS_WEBVIEW_PTR).as_ref() {
                    for js in pending {
                        let _ = wv.evaluate_script(&js);
                    }
                }
            }
        }

        if !SETTINGS_WEBVIEW_PTR.is_null() {
            drop(Box::from_raw(SETTINGS_WEBVIEW_PTR));
            SETTINGS_WEBVIEW_PTR = std::ptr::null_mut();
        }
    }
    0
}

unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCCALCSIZE => {
            if wp.0 != 0 {
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            if !SETTINGS_WEBVIEW_PTR.is_null() {
                if let Some(wv) = (*SETTINGS_WEBVIEW_PTR).as_ref() {
                    let mut rect = RECT::default();
                    let _ = GetClientRect(hwnd, &mut rect);
                    let _ = wv.set_bounds(wry::Rect {
                        position: wry::dpi::PhysicalPosition::new(0, 0).into(),
                        size: wry::dpi::PhysicalSize::new(
                            (rect.right - rect.left).max(1) as u32,
                            (rect.bottom - rect.top).max(1) as u32,
                        )
                        .into(),
                    });
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
