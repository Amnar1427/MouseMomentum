use crate::config::{is_startup_enabled, set_startup_enabled, MomentumConfig};
use crate::process_helper::ProcessHelper;
use crate::trail_overlay::TrailOverlay;
use crate::win32_hooks::{
    get_dpi_scale_for_point, register_raw_mouse, set_global_engine, try_read_raw_mouse_delta,
    MotionEngine,
};
use std::process::Command;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, VK_ESCAPE,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, GetCursorPos, GetForegroundWindow, GetMessageW, KillTimer,
    PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, SetTimer,
    TrackPopupMenu, TranslateMessage, HICON, MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING,
    MF_UNCHECKED, MSG, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, WM_APP,
    WM_DESTROY, WM_HOTKEY, WM_INPUT, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP, WM_TIMER,
    WNDCLASSW,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, ICONINFO};

pub const WM_TRAY_ICON: u32 = WM_APP + 10;
const HOTKEY_ID: i32 = 0x5142;
const TIMER_UI_ID: usize = 1001;

const ID_ENABLED: usize = 101;
const ID_SETTINGS: usize = 102;
const ID_PRE_PREC: usize = 201;
const ID_PRE_FLUID: usize = 202;
const ID_PRE_LOW: usize = 203;
const ID_PRE_WEIGHT: usize = 204;
const ID_EDGE_STOP: usize = 211;
const ID_EDGE_BOUNCE: usize = 212;
const ID_EDGE_WRAP: usize = 213;
const ID_MICRO: usize = 301;
const ID_JITTER: usize = 302;
const ID_SCROLL: usize = 303;
const ID_TRAIL: usize = 304;
const ID_LANG_EN: usize = 401;
const ID_LANG_AR: usize = 402;
const ID_STARTUP: usize = 501;
const ID_EXIT: usize = 502;

struct TrayState {
    hwnd: HWND,
    engine: Arc<MotionEngine>,
    proc_helper: ProcessHelper,
    trail: TrailOverlay,
    icon_active: HICON,
    icon_paused: HICON,
    reload_msg: u32,
    last_fg: isize,
    last_refresh: Option<Instant>,
}

static mut TRAY_STATE_PTR: *mut TrayState = std::ptr::null_mut();

pub fn reload_message_id() -> u32 {
    unsafe { RegisterWindowMessageW(w!("MouseMomentum_ReloadConfig_RS")) }
}

pub fn run_tray_app() -> i32 {
    let cfg = MomentumConfig::load();
    let engine = MotionEngine::new(cfg);
    set_global_engine(Arc::clone(&engine));

    let trail = TrailOverlay::new();
    let icon_active = create_orbital_icon(true);
    let icon_paused = create_orbital_icon(false);
    let reload_msg = reload_message_id();

    unsafe {
        let hinst = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
        let cls = w!("MouseMomentum_Daemon_RS");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(daemon_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let Ok(hwnd) = CreateWindowExW(
            Default::default(),
            PCWSTR(cls.as_ptr()),
            w!("MouseMomentum"),
            Default::default(),
            0,
            0,
            0,
            0,
            HWND::default(),
            None,
            hinst,
            None,
        ) else {
            return 1;
        };

        let _ = register_raw_mouse(hwnd);
        let _ = RegisterHotKey(
            hwnd,
            HOTKEY_ID,
            MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            VK_ESCAPE.0 as u32,
        );
        let _ = SetTimer(hwnd, TIMER_UI_ID, 16, None);

        let mut state = Box::new(TrayState {
            hwnd,
            engine: Arc::clone(&engine),
            proc_helper: ProcessHelper::new(),
            trail,
            icon_active,
            icon_paused,
            reload_msg,
            last_fg: 0,
            last_refresh: None,
        });
        TRAY_STATE_PTR = &mut *state;

        add_or_update_tray(&state, NIM_ADD);
        state.engine.sync_hook();

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        remove_tray(hwnd);
        let _ = KillTimer(hwnd, TIMER_UI_ID);
        let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
        state.engine.shutdown();
        let _ = DestroyIcon(state.icon_active);
        let _ = DestroyIcon(state.icon_paused);
        TRAY_STATE_PTR = std::ptr::null_mut();
        drop(state);
    }
    0
}

unsafe extern "system" fn daemon_wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let st_ptr = TRAY_STATE_PTR;
    if !st_ptr.is_null() {
        let st = &mut *st_ptr;
        if msg == st.reload_msg && st.reload_msg != 0 {
            let reloaded = MomentumConfig::load();
            {
                let mut inner = st.engine.state.0.lock().unwrap();
                inner.config = reloaded;
            }
            st.last_refresh = None;
            st.engine.sync_hook();
            add_or_update_tray(st, NIM_MODIFY);
            return LRESULT(0);
        }
        match msg {
            WM_INPUT => {
                if let Some((dx, dy)) = try_read_raw_mouse_delta(lp) {
                    st.engine.on_raw_mouse_delta(dx, dy);
                }
                return LRESULT(0);
            }
            WM_HOTKEY if wp.0 as i32 == HOTKEY_ID => {
                toggle_enabled(st);
                return LRESULT(0);
            }
            WM_TIMER if wp.0 == TIMER_UI_ID => {
                on_ui_timer(st);
                return LRESULT(0);
            }
            WM_TRAY_ICON => {
                let ev = (lp.0 & 0xFFFF) as u32;
                if ev == WM_LBUTTONUP {
                    toggle_enabled(st);
                } else if ev == WM_LBUTTONDBLCLK {
                    spawn_settings_process();
                } else if ev == WM_RBUTTONUP {
                    show_tray_menu(st);
                }
                return LRESULT(0);
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

fn toggle_enabled(st: &TrayState) {
    let cfg = {
        let mut inner = st.engine.state.0.lock().unwrap();
        inner.config.enabled = !inner.config.enabled;
        inner.config.clone()
    };
    cfg.save();
    st.engine.sync_hook();
    add_or_update_tray(st, NIM_MODIFY);
}

fn on_ui_timer(st: &mut TrayState) {
    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt).is_err() } {
        return;
    }
    let fg = unsafe { GetForegroundWindow().0 as isize };
    let need_refresh = fg != st.last_fg
        || st
            .last_refresh
            .map(|t| t.elapsed().as_millis() >= 100)
            .unwrap_or(true);

    let (enabled, cfg_draw, break_t, pts, rips) = {
        let mut inner = st.engine.state.0.lock().unwrap();
        let enabled = inner.config.enabled;
        let cfg = inner.config.clone();
        let brk = std::mem::take(&mut inner.pending_break_trail);
        let pts = std::mem::take(&mut inner.pending_trail_pts);
        let rips = std::mem::take(&mut inner.pending_ripples);
        (enabled, cfg, brk, pts, rips)
    };

    // Perform all Win32 queries strictly OUTSIDE the mutex lock to prevent re-entrant
    // WH_MOUSE_LL self-deadlock via WindowFromPoint -> WM_NCHITTEST.
    if need_refresh && enabled {
        let fs = cfg_draw.pause_in_fullscreen && st.proc_helper.is_fullscreen_active();
        let under = st.proc_helper.get_process_at_point(pt);
        let fg_name = st.proc_helper.get_foreground_process();
        let susp = fs
            || st.proc_helper.is_excluded(&under, &cfg_draw)
            || st.proc_helper.is_excluded(&fg_name, &cfg_draw);
        st.engine.suspended_all.store(susp, Ordering::Relaxed);
        st.engine
            .dpi_scale_bits
            .store((get_dpi_scale_for_point(pt) as f32).to_bits(), Ordering::Relaxed);
        st.last_fg = fg;
        st.last_refresh = Some(Instant::now());
    } else if !enabled {
        st.engine.suspended_all.store(true, Ordering::Relaxed);
    }

    if !enabled {
        if st.trail.has_visuals() {
            st.trail.clear_all();
        }
        return;
    }
    if break_t {
        st.trail.break_trail();
    }
    for (x, y) in pts {
        st.trail.add_point(x, y, cfg_draw.trail_length);
    }
    for (x, y) in rips {
        st.trail.add_ripple(x, y);
    }
    if st.trail.has_visuals() {
        st.trail.update_frame(&cfg_draw, st.engine.dpi_scale() as f32);
    }
}

pub fn spawn_settings_process() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = Command::new(exe).arg("--settings").spawn();
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn add_or_update_tray(st: &TrayState, action: windows::Win32::UI::Shell::NOTIFY_ICON_MESSAGE) {
    let (enabled, ar) = {
        let inner = st.engine.state.0.lock().unwrap();
        (inner.config.enabled, inner.config.ui_language.eq_ignore_ascii_case("ar"))
    };
    let tip = match (enabled, ar) {
        (true, true) => "MouseMomentum — نشط",
        (false, true) => "MouseMomentum — متوقف",
        (true, false) => "MouseMomentum — Active",
        (false, false) => "MouseMomentum — Paused",
    };
    let mut nid = NOTIFYICONDATAW::default();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = st.hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY_ICON;
    nid.hIcon = if enabled { st.icon_active } else { st.icon_paused };
    let tip_u16: Vec<u16> = tip.encode_utf16().take(127).collect();
    for (i, ch) in tip_u16.iter().enumerate() {
        nid.szTip[i] = *ch;
    }
    unsafe {
        let _ = Shell_NotifyIconW(action, &nid);
    }
}

fn remove_tray(hwnd: HWND) {
    let mut nid = NOTIFYICONDATAW::default();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

fn show_tray_menu(st: &TrayState) {
    let cfg = st.engine.state.0.lock().unwrap().config.clone();
    let ar = cfg.ui_language.eq_ignore_ascii_case("ar");
    let flag = |b: bool| if b { MF_CHECKED } else { MF_UNCHECKED };

    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let add_item = |m, id: usize, text: &str, checked: Option<bool>| {
            let w = wide(text);
            let f = MF_STRING | checked.map(flag).unwrap_or_default();
            let _ = AppendMenuW(m, f, id, PCWSTR(w.as_ptr()));
        };

        add_item(
            menu,
            ID_ENABLED,
            if ar { "مفعّل (Ctrl+Alt+Esc)" } else { "Enabled (Ctrl+Alt+Esc)" },
            Some(cfg.enabled),
        );
        add_item(menu, ID_SETTINGS, if ar { "الإعدادات..." } else { "Settings..." }, None);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);

        if let Ok(pre) = CreatePopupMenu() {
            add_item(pre, ID_PRE_PREC, if ar { "دقة يومية" } else { "Precision" }, Some(cfg.preset.eq_ignore_ascii_case("Precision")));
            add_item(pre, ID_PRE_FLUID, if ar { "انسيابي" } else { "Fluid" }, Some(cfg.preset.eq_ignore_ascii_case("Fluid")));
            add_item(pre, ID_PRE_LOW, if ar { "انزلاق حر" } else { "Low Friction" }, Some(cfg.preset.eq_ignore_ascii_case("LowFriction")));
            add_item(pre, ID_PRE_WEIGHT, if ar { "موزون" } else { "Weighted" }, Some(cfg.preset.eq_ignore_ascii_case("Weighted")));
            let lbl = wide(if ar { "الأنماط الجاهزة" } else { "Presets" });
            let _ = AppendMenuW(menu, MF_POPUP, pre.0 as usize, PCWSTR(lbl.as_ptr()));
        }

        if let Ok(edge) = CreatePopupMenu() {
            add_item(edge, ID_EDGE_STOP, if ar { "إيقاف" } else { "Stop" }, Some(cfg.edge_mode.eq_ignore_ascii_case("Stop")));
            add_item(edge, ID_EDGE_BOUNCE, if ar { "ارتداد" } else { "Bounce" }, Some(cfg.edge_mode.eq_ignore_ascii_case("Bounce")));
            add_item(edge, ID_EDGE_WRAP, if ar { "التفاف حلقي" } else { "Wrap" }, Some(cfg.edge_mode.eq_ignore_ascii_case("Wrap")));
            let lbl = wide(if ar { "سلوك الحواف" } else { "Edge Mode" });
            let _ = AppendMenuW(menu, MF_POPUP, edge.0 as usize, PCWSTR(lbl.as_ptr()));
        }

        add_item(menu, ID_MICRO, if ar { "فرملة الدقة البطيئة" } else { "Micro-Precision Braking" }, Some(cfg.micro_precision_braking));
        add_item(menu, ID_JITTER, if ar { "فلتر تنعيم الاهتزازات" } else { "Anti-Jitter Filter" }, Some(cfg.anti_jitter_enabled));
        add_item(menu, ID_SCROLL, if ar { "زخم التمرير الناعم" } else { "Smooth Scroll Momentum" }, Some(cfg.smooth_scroll_enabled));
        add_item(menu, ID_TRAIL, if ar { "الأثر البصري" } else { "Visual Motion Trail" }, Some(cfg.show_trail));

        if let Ok(lang) = CreatePopupMenu() {
            add_item(lang, ID_LANG_EN, "English", Some(!ar));
            add_item(lang, ID_LANG_AR, "العربية", Some(ar));
            let lbl = wide(if ar { "اللغة / Language" } else { "Language / اللغة" });
            let _ = AppendMenuW(menu, MF_POPUP, lang.0 as usize, PCWSTR(lbl.as_ptr()));
        }

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        add_item(menu, ID_STARTUP, if ar { "التشغيل مع ويندوز" } else { "Start with Windows" }, Some(is_startup_enabled()));
        add_item(menu, ID_EXIT, if ar { "إغلاق" } else { "Exit" }, None);

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(st.hwnd);
        let cmd = TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_NONOTIFY, pt.x, pt.y, 0, st.hwnd, None).0 as usize;
        let _ = DestroyMenu(menu);

        match cmd {
            ID_ENABLED => toggle_enabled(st),
            ID_SETTINGS => spawn_settings_process(),
            ID_PRE_PREC => apply_cfg_change(st, |c| c.apply_preset("Precision")),
            ID_PRE_FLUID => apply_cfg_change(st, |c| c.apply_preset("Fluid")),
            ID_PRE_LOW => apply_cfg_change(st, |c| c.apply_preset("LowFriction")),
            ID_PRE_WEIGHT => apply_cfg_change(st, |c| c.apply_preset("Weighted")),
            ID_EDGE_STOP => apply_cfg_change(st, |c| { c.edge_mode = "Stop".to_string(); c.preset = "Custom".to_string(); }),
            ID_EDGE_BOUNCE => apply_cfg_change(st, |c| { c.edge_mode = "Bounce".to_string(); c.preset = "Custom".to_string(); }),
            ID_EDGE_WRAP => apply_cfg_change(st, |c| { c.edge_mode = "Wrap".to_string(); c.preset = "Custom".to_string(); }),
            ID_MICRO => apply_cfg_change(st, |c| c.micro_precision_braking = !c.micro_precision_braking),
            ID_JITTER => apply_cfg_change(st, |c| c.anti_jitter_enabled = !c.anti_jitter_enabled),
            ID_SCROLL => apply_cfg_change(st, |c| c.smooth_scroll_enabled = !c.smooth_scroll_enabled),
            ID_TRAIL => apply_cfg_change(st, |c| c.show_trail = !c.show_trail),
            ID_LANG_EN => apply_cfg_change(st, |c| c.ui_language = "en".to_string()),
            ID_LANG_AR => apply_cfg_change(st, |c| c.ui_language = "ar".to_string()),
            ID_STARTUP => set_startup_enabled(!is_startup_enabled()),
            ID_EXIT => { let _ = DestroyWindow(st.hwnd); }
            _ => {}
        }
    }
}

fn apply_cfg_change<F: FnOnce(&mut MomentumConfig)>(st: &TrayState, f: F) {
    let cfg = {
        let mut inner = st.engine.state.0.lock().unwrap();
        f(&mut inner.config);
        inner.config.clone()
    };
    cfg.save();
    add_or_update_tray(st, NIM_MODIFY);
}

fn create_orbital_icon(active: bool) -> HICON {
    let sz = 32i32;
    let mut bgra = vec![0u8; (sz * sz * 4) as usize];
    let main_col = if active { (166u8, 184u8, 20u8) } else { (134u8, 124u8, 118u8) };
    let tail_col = if active { (191u8, 212u8, 45u8) } else { (154u8, 146u8, 140u8) };

    for y in 0..sz {
        for x in 0..sz {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let idx = ((y * sz + x) * 4) as usize;
            let mut r = 0f32;
            let mut g = 0f32;
            let mut b = 0f32;
            let mut a = 0f32;

            // Tail arc around (13, 17)
            let dx = fx - 13.0;
            let dy = fy - 17.0;
            let dist = (dx * dx + dy * dy).sqrt();
            let ang = dy.atan2(dx).to_degrees();
            if (ang >= 115.0 && ang <= 180.0) || ang <= -155.0 {
                let rd = (dist - 9.5).abs();
                if rd < 2.4 {
                    let cov = (2.1 - rd).clamp(0.0, 1.0) * 0.7;
                    b = tail_col.0 as f32 * cov;
                    g = tail_col.1 as f32 * cov;
                    r = tail_col.2 as f32 * cov;
                    a = cov;
                }
            }
            // Main sphere at (20, 13), r=7.8
            let md = ((fx - 20.0).powi(2) + (fy - 13.0).powi(2)).sqrt();
            if md < 8.4 {
                let cov = (8.0 - md).clamp(0.0, 1.0);
                let inv = 1.0 - cov;
                b = main_col.0 as f32 * cov + b * inv;
                g = main_col.1 as f32 * cov + g * inv;
                r = main_col.2 as f32 * cov + r * inv;
                a = cov + a * inv;
            }
            // Highlight dot at (18, 10.5)
            let hd = ((fx - 18.0).powi(2) + (fy - 10.5).powi(2)).sqrt();
            if hd < 2.6 {
                let cov = (2.2 - hd).clamp(0.0, 1.0) * 0.78;
                let inv = 1.0 - cov;
                b = 255.0 * cov + b * inv;
                g = 255.0 * cov + g * inv;
                r = 255.0 * cov + r * inv;
                a = cov + a * inv;
            }
            bgra[idx] = b.clamp(0.0, 255.0) as u8;
            bgra[idx + 1] = g.clamp(0.0, 255.0) as u8;
            bgra[idx + 2] = r.clamp(0.0, 255.0) as u8;
            bgra[idx + 3] = (a * 255.0).clamp(0.0, 255.0) as u8;
        }
    }

    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: sz,
                biHeight: -sz,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let Ok(hbm_color) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut ptr, None, 0) else {
            return HICON::default();
        };
        if !ptr.is_null() {
            std::ptr::copy_nonoverlapping(bgra.as_ptr(), ptr as *mut u8, bgra.len());
        }
        let mask_bits = vec![0u8; ((sz * sz) / 8) as usize];
        let hbm_mask: HBITMAP = CreateBitmap(sz, sz, 1, 1, Some(mask_bits.as_ptr() as *const _));
        let ii = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let hicon = CreateIconIndirect(&ii).unwrap_or_default();
        let _ = DeleteObject(hbm_color);
        let _ = DeleteObject(hbm_mask);
        hicon
    }
}
