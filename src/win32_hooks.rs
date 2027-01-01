use crate::config::MomentumConfig;
use crate::physics::{Bounds, MomentumPhysics, OneEuroFilter2D, ScrollMomentum};
use crate::process_helper::ProcessHelper;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::{
    GetRawInputData, RegisterRawInputDevices, MOUSE_MOVE_ABSOLUTE, RAWINPUTDEVICE, RAWINPUTHEADER,
    RAWMOUSE, RIDEV_INPUTSINK, RID_INPUT, RIM_TYPEMOUSE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_WHEEL, MOUSEINPUT,
    VK_CONTROL, VK_LBUTTON, VK_RBUTTON, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetCursorPos, SetCursorPos, SetWindowsHookExW, SystemParametersInfoW,
    UnhookWindowsHookEx, HHOOK, LLMHF_INJECTED, MSLLHOOKSTRUCT, SPI_GETMOUSESPEED,
    WH_MOUSE_LL, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN,
};

pub struct SharedMotionState {
    pub config: MomentumConfig,
    pub physics: MomentumPhysics,
    pub jitter: OneEuroFilter2D,
    pub scroll: ScrollMomentum,
    pub flick_pending: bool,
    pub last_hook_move: Option<Instant>,
    pub last_raw_input: Option<Instant>,
    pub last_raw_pt: POINT,
    pub has_last_raw_pt: bool,
    pub last_set_x: i32,
    pub last_set_y: i32,
    pub pending_break_trail: bool,
    pub pending_trail_pts: Vec<(f32, f32)>,
    pub pending_ripples: Vec<(f32, f32)>,
    pub proc_helper: ProcessHelper,
}

pub struct MotionEngine {
    pub state: Arc<(Mutex<SharedMotionState>, Condvar)>,
    pub suspended_all: Arc<AtomicBool>,
    pub dpi_scale_bits: Arc<AtomicU32>,
    pub disposing: Arc<AtomicBool>,
    hook_handle: AtomicIsize,
    mouse_speed_scale: f64,
    motion_thread: Option<JoinHandle<()>>,
}

static GLOBAL_ENGINE: OnceLock<Arc<MotionEngine>> = OnceLock::new();

pub fn set_global_engine(eng: Arc<MotionEngine>) {
    let _ = GLOBAL_ENGINE.set(eng);
}

pub fn get_global_engine() -> Option<&'static Arc<MotionEngine>> {
    GLOBAL_ENGINE.get()
}

pub fn get_dpi_scale_for_point(pt: POINT) -> f64 {
    unsafe {
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        if !mon.0.is_null() {
            let mut dx = 96u32;
            let mut dy = 96u32;
            if GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx > 0 {
                return dx as f64 / 96.0;
            }
        }
    }
    1.0
}

pub fn get_monitor_bounds(pt: POINT) -> Bounds {
    unsafe {
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        if !mon.0.is_null() {
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(mon, &mut info).as_bool() {
                return Bounds {
                    left: info.rcMonitor.left,
                    top: info.rcMonitor.top,
                    right: info.rcMonitor.right,
                    bottom: info.rcMonitor.bottom,
                };
            }
        }
    }
    Bounds {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    }
}

pub fn get_mouse_speed_scale() -> f64 {
    unsafe {
        let mut speed: u32 = 10;
        let ok = SystemParametersInfoW(
            SPI_GETMOUSESPEED,
            0,
            Some(&mut speed as *mut u32 as *mut core::ffi::c_void),
            Default::default(),
        );
        if ok.is_ok() && (1..=20).contains(&speed) {
            return speed as f64 / 10.0;
        }
    }
    1.0
}

pub fn register_raw_mouse(hwnd: HWND) -> bool {
    let rid = [RAWINPUTDEVICE {
        usUsagePage: 0x01,
        usUsage: 0x02,
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: hwnd,
    }];
    unsafe {
        RegisterRawInputDevices(&rid, std::mem::size_of::<RAWINPUTDEVICE>() as u32).is_ok()
    }
}

pub fn try_read_raw_mouse_delta(lparam: LPARAM) -> Option<(i32, i32)> {
    unsafe {
        let hraw = windows::Win32::UI::Input::HRAWINPUT(lparam.0 as *mut core::ffi::c_void);
        let header_size = std::mem::size_of::<RAWINPUTHEADER>() as u32;
        let mut size = 0u32;
        if GetRawInputData(hraw, RID_INPUT, None, &mut size, header_size) != 0
            || size < header_size + std::mem::size_of::<RAWMOUSE>() as u32
        {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        let read = GetRawInputData(
            hraw,
            RID_INPUT,
            Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
            &mut size,
            header_size,
        );
        if read == u32::MAX || read < header_size + std::mem::size_of::<RAWMOUSE>() as u32 {
            return None;
        }
        let header = &*(buf.as_ptr() as *const RAWINPUTHEADER);
        if header.dwType != RIM_TYPEMOUSE.0 {
            return None;
        }
        let mouse = &*(buf.as_ptr().add(header_size as usize) as *const RAWMOUSE);
        if (mouse.usFlags.0 & MOUSE_MOVE_ABSOLUTE.0) != 0 {
            return None;
        }
        if mouse.lLastX == 0 && mouse.lLastY == 0 {
            return None;
        }
        Some((mouse.lLastX, mouse.lLastY))
    }
}

pub fn send_smooth_wheel(delta: i32) {
    if delta == 0 {
        return;
    }
    let inp = [INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: delta as u32,
                dwFlags: MOUSEEVENTF_WHEEL,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }];
    unsafe {
        let _ = SendInput(&inp, std::mem::size_of::<INPUT>() as i32);
    }
}

#[inline]
fn is_key_down(vk: u16) -> bool {
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

impl MotionEngine {
    pub fn new(config: MomentumConfig) -> Arc<Self> {
        let mut pt = POINT::default();
        let dpi = unsafe {
            if GetCursorPos(&mut pt).is_ok() {
                get_dpi_scale_for_point(pt)
            } else {
                1.0
            }
        };
        let mut phys = MomentumPhysics::new();
        phys.sync_position(pt.x as f64, pt.y as f64);

        let shared = SharedMotionState {
            config,
            physics: phys,
            jitter: OneEuroFilter2D::new(),
            scroll: ScrollMomentum::new(),
            flick_pending: false,
            last_hook_move: None,
            last_raw_input: None,
            last_raw_pt: pt,
            has_last_raw_pt: false,
            last_set_x: pt.x,
            last_set_y: pt.y,
            pending_break_trail: false,
            pending_trail_pts: Vec::new(),
            pending_ripples: Vec::new(),
            proc_helper: ProcessHelper::new(),
        };

        let state = Arc::new((Mutex::new(shared), Condvar::new()));
        let suspended_all = Arc::new(AtomicBool::new(false));
        let dpi_scale_bits = Arc::new(AtomicU32::new((dpi as f32).to_bits()));
        let disposing = Arc::new(AtomicBool::new(false));

        let eng = Arc::new(Self {
            state: Arc::clone(&state),
            suspended_all: Arc::clone(&suspended_all),
            dpi_scale_bits: Arc::clone(&dpi_scale_bits),
            disposing: Arc::clone(&disposing),
            hook_handle: AtomicIsize::new(0),
            mouse_speed_scale: get_mouse_speed_scale(),
            motion_thread: None,
        });

        let eng_bg = Arc::clone(&eng);
        let handle = thread::Builder::new()
            .name("MouseMomentum-VSync".to_string())
            .spawn(move || motion_thread_loop(eng_bg))
            .ok();

        // Store join handle safely only via leak-free wrapper? We stop via disposing + Condvar.
        let _ = handle;
        eng
    }

    pub fn dpi_scale(&self) -> f64 {
        f32::from_bits(self.dpi_scale_bits.load(Ordering::Relaxed)) as f64
    }

    pub fn wake(&self) {
        self.state.1.notify_one();
    }

    pub fn sync_hook(&self) {
        let enabled = self.state.0.lock().unwrap().config.enabled;
        let cur = self.hook_handle.load(Ordering::SeqCst);
        if enabled && cur == 0 {
            unsafe {
                let hmod = GetModuleHandleW(None).unwrap_or_default();
                if let Ok(hhk) = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), hmod, 0) {
                    self.hook_handle.store(hhk.0 as isize, Ordering::SeqCst);
                }
            }
        } else if !enabled && cur != 0 {
            self.unhook();
            let mut st = self.state.0.lock().unwrap();
            st.physics.stop_immediately();
            st.scroll.stop_immediately();
            st.jitter.clear();
            st.flick_pending = false;
            st.pending_trail_pts.clear();
            st.pending_ripples.clear();
            st.pending_break_trail = false;
        }
    }

    pub fn unhook(&self) {
        let cur = self.hook_handle.swap(0, Ordering::SeqCst);
        if cur != 0 {
            unsafe {
                let _ = UnhookWindowsHookEx(HHOOK(cur as *mut core::ffi::c_void));
            }
        }
    }

    pub fn on_raw_mouse_delta(&self, raw_x: i32, raw_y: i32) {
        if self.disposing.load(Ordering::Relaxed) {
            return;
        }
        let mut cur_os = POINT::default();
        if unsafe { GetCursorPos(&mut cur_os).is_err() } {
            return;
        }
        let shift_down = is_key_down(VK_SHIFT.0);
        let drag_down = is_key_down(VK_LBUTTON.0) || is_key_down(VK_RBUTTON.0);
        let susp_all = self.suspended_all.load(Ordering::Relaxed);
        let dpi = self.dpi_scale();
        let now = Instant::now();
        let wake;

        {
            let mut st = self.state.0.lock().unwrap();
            if !st.config.enabled {
                return;
            }
            st.last_raw_input = Some(now);
            let susp_cursor = susp_all
                || (st.config.shift_brake && shift_down)
                || (st.config.pause_during_drag && drag_down);
            if susp_cursor {
                st.physics.stop_immediately();
                st.physics.sync_position(cur_os.x as f64, cur_os.y as f64);
                st.jitter.clear();
                st.flick_pending = false;
                st.last_set_x = cur_os.x;
                st.last_set_y = cur_os.y;
                return;
            }

            let raw_dt = st
                .last_hook_move
                .map(|t| now.duration_since(t).as_secs_f64())
                .unwrap_or(0.008);
            let dt = raw_dt.clamp(0.001, 0.08);
            st.last_hook_move = Some(now);

            let raw_dx = raw_x as f64 * self.mouse_speed_scale;
            let raw_dy = raw_y as f64 * self.mouse_speed_scale;
            let cfg_clone = st.config.clone();

            if cfg_clone.physics_mode.eq_ignore_ascii_case("ContinuousInertia") {
                if raw_dt > 0.06 {
                    st.jitter.clear();
                }
                let (dx, dy) = if cfg_clone.anti_jitter_enabled {
                    let (vx, vy) = st.jitter.filter_velocity(
                        raw_dx / dt,
                        raw_dy / dt,
                        dt,
                        &cfg_clone.anti_jitter_strength,
                    );
                    (vx * dt, vy * dt)
                } else {
                    (raw_dx, raw_dy)
                };
                if (cur_os.x - st.last_set_x).abs() > 2 || (cur_os.y - st.last_set_y).abs() > 2 {
                    st.physics.sync_position(cur_os.x as f64, cur_os.y as f64);
                    st.last_set_x = cur_os.x;
                    st.last_set_y = cur_os.y;
                }
                st.physics.feed_continuous_impulse(dx, dy, dpi, &cfg_clone);
                wake = st.physics.is_gliding;
            } else {
                st.physics.feed_flick_input(raw_dx, raw_dy, dt, dpi);
                st.flick_pending = true;
                wake = true;
            }
        }
        if wake {
            self.wake();
        }
    }

    pub fn shutdown(&self) {
        self.disposing.store(true, Ordering::SeqCst);
        self.unhook();
        self.state.1.notify_all();
    }
}

impl Drop for MotionEngine {
    fn drop(&mut self) {
        self.shutdown();
        let _ = self.motion_thread.take();
    }
}

fn motion_thread_loop(eng: Arc<MotionEngine>) {
    let mut timer_res = false;
    let mut was_active = false;
    let mut last_frame = Instant::now();
    let mut cached_bounds = Bounds::EMPTY;

    struct ResGuard(*mut bool);
    impl Drop for ResGuard {
        fn drop(&mut self) {
            unsafe {
                if *self.0 {
                    let _ = timeEndPeriod(1);
                    *self.0 = false;
                }
            }
        }
    }
    let guard = ResGuard(&mut timer_res as *mut bool);

    loop {
        if eng.disposing.load(Ordering::Relaxed) {
            break;
        }
        {
            let st = eng.state.0.lock().unwrap();
            let active = st.config.enabled
                && (st.physics.is_gliding || st.scroll.is_active() || st.flick_pending);
            if !active {
                unsafe {
                    if *guard.0 {
                        let _ = timeEndPeriod(1);
                        *guard.0 = false;
                    }
                }
                was_active = false;
                let (s, _) = eng.state.1.wait_timeout(st, Duration::from_millis(500)).unwrap();
                drop(s);
                last_frame = Instant::now();
                continue;
            }
        }

        unsafe {
            if !*guard.0 {
                let _ = timeBeginPeriod(1);
                *guard.0 = true;
            }
        }

        if !was_active {
            was_active = true;
            last_frame = Instant::now() - Duration::from_millis(8);
        } else {
            let t0 = Instant::now();
            let hr = unsafe { DwmFlush() };
            if hr.is_err() || t0.elapsed() < Duration::from_micros(1500) {
                thread::sleep(Duration::from_millis(4));
            }
        }

        if eng.disposing.load(Ordering::Relaxed) {
            break;
        }

        let now = Instant::now();
        let dt = now.duration_since(last_frame).as_secs_f64().clamp(0.0005, 0.05);
        last_frame = now;

        let mut cur_os = POINT::default();
        if unsafe { GetCursorPos(&mut cur_os).is_err() } {
            continue;
        }
        if cached_bounds.is_empty() || !cached_bounds.contains(cur_os.x, cur_os.y) {
            cached_bounds = get_monitor_bounds(cur_os);
        }

        let shift_down = is_key_down(VK_SHIFT.0);
        let drag_down = is_key_down(VK_LBUTTON.0) || is_key_down(VK_RBUTTON.0);
        let susp_all = eng.suspended_all.load(Ordering::Relaxed);
        let dpi = eng.dpi_scale();

        let mut wheel_emit = 0i32;
        let mut do_set_cursor = false;
        let mut tx = cur_os.x;
        let mut ty = cur_os.y;

        {
            let mut st = eng.state.0.lock().unwrap();
            if !st.config.enabled || susp_all {
                st.physics.stop_immediately();
                st.scroll.stop_immediately();
                st.physics.sync_position(cur_os.x as f64, cur_os.y as f64);
                st.flick_pending = false;
                st.last_set_x = cur_os.x;
                st.last_set_y = cur_os.y;
                continue;
            }

            let cfg = st.config.clone();
            if cfg.smooth_scroll_enabled && st.scroll.is_active() {
                wheel_emit = st.scroll.step(dt, cfg.scroll_friction);
            }

            let susp_cursor = (cfg.shift_brake && shift_down) || (cfg.pause_during_drag && drag_down);
            if susp_cursor {
                st.physics.stop_immediately();
                st.physics.sync_position(cur_os.x as f64, cur_os.y as f64);
                st.jitter.clear();
                st.flick_pending = false;
                st.last_set_x = cur_os.x;
                st.last_set_y = cur_os.y;
            } else {
                if cfg.physics_mode.eq_ignore_ascii_case("FlickInertia") {
                    if st.physics.try_promote_flick_to_glide(dpi, &cfg) {
                        st.flick_pending = false;
                    } else if !st.physics.is_gliding {
                        if let Some(last) = st.last_hook_move {
                            if now.duration_since(last) > Duration::from_millis(170) {
                                st.flick_pending = false;
                            }
                        }
                    }
                }

                if st.physics.is_gliding {
                    let res = st.physics.step(dt, cached_bounds, dpi, &cfg);
                    tx = st.physics.pos_x.round() as i32;
                    ty = st.physics.pos_y.round() as i32;
                    st.last_set_x = tx;
                    st.last_set_y = ty;
                    st.last_raw_pt = POINT { x: tx, y: ty };
                    do_set_cursor = tx != cur_os.x || ty != cur_os.y;

                    if res.wrapped {
                        st.pending_break_trail = true;
                        st.jitter.clear();
                    } else if cfg.show_trail && do_set_cursor {
                        st.pending_trail_pts.push((tx as f32, ty as f32));
                        if st.pending_trail_pts.len() > 64 {
                            st.pending_trail_pts.remove(0);
                        }
                    }
                    if res.bounced && cfg.show_bounce_ripple {
                        st.pending_ripples.push((res.bounce_x as f32, res.bounce_y as f32));
                        if st.pending_ripples.len() > 8 {
                            st.pending_ripples.remove(0);
                        }
                    }
                }
            }
        }

        if wheel_emit != 0 {
            send_smooth_wheel(wheel_emit);
        }
        if do_set_cursor {
            unsafe {
                let _ = SetCursorPos(tx, ty);
            }
        }
    }
}

unsafe extern "system" fn mouse_hook_proc(ncode: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let Some(eng) = get_global_engine() else {
        return CallNextHookEx(HHOOK::default(), ncode, wparam, lparam);
    };
    let hhk = HHOOK(eng.hook_handle.load(Ordering::Relaxed) as *mut core::ffi::c_void);
    if ncode < 0 {
        return CallNextHookEx(hhk, ncode, wparam, lparam);
    }

    let msg = wparam.0 as u32;
    let info = &*(lparam.0 as *const MSLLHOOKSTRUCT);
    if (info.flags & LLMHF_INJECTED) != 0 {
        return CallNextHookEx(hhk, ncode, wparam, lparam);
    }

    if msg == WM_MOUSEWHEEL {
        let ctrl_down = is_key_down(VK_CONTROL.0);
        let delta = ((info.mouseData >> 16) as u16) as i16 as i32;
        if delta != 0 && !ctrl_down {
            let mut wake = false;
            {
                let mut st = eng.state.0.lock().unwrap();
                let cfg = st.config.clone();
                if cfg.enabled && cfg.smooth_scroll_enabled {
                    let fs = cfg.pause_in_fullscreen && st.proc_helper.is_fullscreen_active();
                    let under = st.proc_helper.get_process_at_point(info.pt);
                    let fg = st.proc_helper.get_foreground_process();
                    let excl = st.proc_helper.is_excluded(&under, &cfg)
                        || st.proc_helper.is_excluded(&fg, &cfg);
                    if !fs && !excl {
                        st.scroll.add_wheel_impulse(delta, cfg.scroll_strength);
                        wake = true;
                    }
                }
            }
            if wake {
                eng.wake();
                return LRESULT(1);
            }
        }
        return CallNextHookEx(hhk, ncode, wparam, lparam);
    }

    if msg == WM_LBUTTONDOWN || msg == WM_RBUTTONDOWN || msg == WM_MBUTTONDOWN {
        let mut st = eng.state.0.lock().unwrap();
        if st.config.enabled && st.config.brake_on_click {
            st.physics.stop_immediately();
            st.jitter.clear();
            st.flick_pending = false;
            st.has_last_raw_pt = false;
        }
        return CallNextHookEx(hhk, ncode, wparam, lparam);
    }

    if msg == WM_MOUSEMOVE {
        let mut cur_os = info.pt;
        let _ = GetCursorPos(&mut cur_os);
        let shift_down = is_key_down(VK_SHIFT.0);
        let drag_down = is_key_down(VK_LBUTTON.0) || is_key_down(VK_RBUTTON.0);
        let susp_all = eng.suspended_all.load(Ordering::Relaxed);
        let dpi = eng.dpi_scale();
        let now = Instant::now();
        let mut wake = false;
        let mut consume = false;

        {
            let mut st = eng.state.0.lock().unwrap();
            if !st.config.enabled {
                return CallNextHookEx(hhk, ncode, wparam, lparam);
            }
            let susp_cursor = susp_all
                || (st.config.shift_brake && shift_down)
                || (st.config.pause_during_drag && drag_down);
            if susp_cursor {
                st.physics.stop_immediately();
                st.physics.sync_position(cur_os.x as f64, cur_os.y as f64);
                st.jitter.clear();
                st.flick_pending = false;
                st.has_last_raw_pt = false;
                st.last_set_x = cur_os.x;
                st.last_set_y = cur_os.y;
                return CallNextHookEx(hhk, ncode, wparam, lparam);
            }

            let raw_active = st
                .last_raw_input
                .map(|t| now.duration_since(t) <= Duration::from_millis(250))
                .unwrap_or(false);
            let cfg = st.config.clone();

            if cfg.physics_mode.eq_ignore_ascii_case("ContinuousInertia") {
                if raw_active {
                    consume = true;
                } else {
                    let raw_dt = st
                        .last_hook_move
                        .map(|t| now.duration_since(t).as_secs_f64())
                        .unwrap_or(0.008);
                    let dt = raw_dt.clamp(0.001, 0.08);
                    st.last_hook_move = Some(now);
                    if raw_dt > 0.06 {
                        st.jitter.clear();
                    }
                    let raw_dx = (info.pt.x - cur_os.x) as f64;
                    let raw_dy = (info.pt.y - cur_os.y) as f64;
                    let (dx, dy) = if cfg.anti_jitter_enabled && (raw_dx.abs() > 0.05 || raw_dy.abs() > 0.05) {
                        let (vx, vy) = st.jitter.filter_velocity(raw_dx / dt, raw_dy / dt, dt, &cfg.anti_jitter_strength);
                        (vx * dt, vy * dt)
                    } else {
                        (raw_dx, raw_dy)
                    };
                    if dx.abs() > 0.05 || dy.abs() > 0.05 {
                        if (cur_os.x - st.last_set_x).abs() > 2 || (cur_os.y - st.last_set_y).abs() > 2 {
                            st.physics.sync_position(cur_os.x as f64, cur_os.y as f64);
                            st.last_set_x = cur_os.x;
                            st.last_set_y = cur_os.y;
                        }
                        st.physics.feed_continuous_impulse(dx, dy, dpi, &cfg);
                        wake = st.physics.is_gliding;
                    }
                    consume = true;
                }
            } else {
                if !raw_active && st.has_last_raw_pt {
                    let raw_dt = st
                        .last_hook_move
                        .map(|t| now.duration_since(t).as_secs_f64())
                        .unwrap_or(0.008);
                    let dt = raw_dt.clamp(0.001, 0.08);
                    st.last_hook_move = Some(now);
                    let dx = (info.pt.x - st.last_raw_pt.x) as f64;
                    let dy = (info.pt.y - st.last_raw_pt.y) as f64;
                    st.physics.feed_flick_input(dx, dy, dt, dpi);
                    st.flick_pending = true;
                    wake = true;
                }
                st.last_raw_pt = info.pt;
                st.has_last_raw_pt = true;
                st.physics.sync_position(info.pt.x as f64, info.pt.y as f64);
                st.last_set_x = info.pt.x;
                st.last_set_y = info.pt.y;
            }
        }
        if wake {
            eng.wake();
        }
        if consume {
            return LRESULT(1);
        }
    }

    CallNextHookEx(hhk, ncode, wparam, lparam)
}
