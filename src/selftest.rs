use crate::config::MomentumConfig;
use crate::physics::{Bounds, MomentumPhysics, OneEuroFilter2D, ScrollMomentum};
use crate::trail_overlay::{render_trail_preview_png, TrailOverlay};
use crate::win32_hooks::{get_dpi_scale_for_point, register_raw_mouse};
use std::fs;
use std::path::Path;
use std::time::Instant;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, RegisterClassW, WNDCLASSW,
};

pub fn run_self_test(dpi_ok: bool, log_path: &str, out_dir: &str) -> i32 {
    let mut pt = POINT::default();
    let _ = unsafe { GetCursorPos(&mut pt) };
    let dpi_scale = get_dpi_scale_for_point(pt);

    let bounds = Bounds {
        left: 0,
        top: 0,
        right: 1000,
        bottom: 600,
    };

    // 1. Exponential flick decay
    let mut fluid = MomentumConfig::default();
    fluid.apply_preset("Fluid");
    let mut p1 = MomentumPhysics::new();
    p1.sync_position(500.0, 300.0);
    p1.vel_x = 1200.0;
    p1.is_gliding = true;
    let s0 = p1.current_speed();
    for _ in 0..30 {
        p1.step(0.016, bounds, dpi_scale, &fluid);
    }
    let flick_decay_ok = p1.current_speed() < s0 * 0.5 && p1.pos_x > 550.0;

    // 2. Continuous curved inertia
    let mut p2 = MomentumPhysics::new();
    p2.sync_position(500.0, 300.0);
    p2.feed_continuous_impulse(60.0, 0.0, dpi_scale, &fluid);
    p2.feed_continuous_impulse(0.0, 60.0, dpi_scale, &fluid);
    let continuous_ok = p2.vel_x > 100.0 && p2.vel_y > 100.0;

    // 3. Edge bounce
    let mut b_cfg = fluid.clone();
    b_cfg.edge_mode = "Bounce".to_string();
    let mut p3 = MomentumPhysics::new();
    p3.sync_position(995.0, 300.0);
    p3.vel_x = 1500.0;
    p3.is_gliding = true;
    let mut hit_once = false;
    for _ in 0..5 {
        if p3.step(0.016, bounds, dpi_scale, &b_cfg).bounced {
            hit_once = true;
        }
    }
    let bounce_ok = hit_once && p3.vel_x < -100.0;

    // 4. Edge wrap
    let mut w_cfg = fluid.clone();
    w_cfg.edge_mode = "Wrap".to_string();
    let mut pw = MomentumPhysics::new();
    pw.sync_position(995.0, 300.0);
    pw.vel_x = 1500.0;
    pw.is_gliding = true;
    let wr = pw.step(0.016, bounds, dpi_scale, &w_cfg);
    let wrap_ok = wr.wrapped && pw.pos_x < 20.0 && pw.vel_x > 500.0;

    // 5. Micro-Precision braking
    let mut mp_on = fluid.clone();
    mp_on.micro_precision_braking = true;
    mp_on.micro_precision_speed = 200.0;
    mp_on.micro_precision_boost = 3.5;
    let mut mp_off = fluid.clone();
    mp_off.micro_precision_braking = false;
    let mut pa = MomentumPhysics::new();
    pa.sync_position(500.0, 300.0);
    pa.vel_x = 140.0;
    pa.is_gliding = true;
    let mut pb = MomentumPhysics::new();
    pb.sync_position(500.0, 300.0);
    pb.vel_x = 140.0;
    pb.is_gliding = true;
    for _ in 0..10 {
        pa.step(0.016, bounds, dpi_scale, &mp_on);
        pb.step(0.016, bounds, dpi_scale, &mp_off);
    }
    let micro_brake_ok = pa.current_speed() < pb.current_speed() * 0.85;

    // 6. Instant brake
    p3.stop_immediately();
    let brake_ok = !p3.is_gliding && p3.current_speed() == 0.0;

    // 7. One-Euro velocity filter jitter reduction
    let mut f2d = OneEuroFilter2D::new();
    let mut raw_var = 0.0;
    let mut filt_var = 0.0;
    for i in 0..20 {
        let rvx = if i % 2 == 0 { 250.0 } else { -250.0 };
        let (fvx, _) = f2d.filter_velocity(rvx, 0.0, 0.008, "Medium");
        if i >= 4 {
            raw_var += rvx * rvx;
            filt_var += fvx * fvx;
        }
    }
    let one_euro_ok = filt_var < raw_var * 0.4;

    // 7b. No kickback after glide pause
    let mut fk = OneEuroFilter2D::new();
    let _ = fk.filter_velocity(20.0 / 0.008, 0.0, 0.008, "High");
    fk.clear();
    let (ovx, _) = fk.filter_velocity(4.0 / 0.008, 0.0, 0.008, "High");
    let (ovx2, _) = fk.filter_velocity(0.0, 0.0, 0.008, "High");
    let no_kickback_ok = ovx * 0.008 >= 3.9 && ovx2 >= 0.0;

    // 8. Scroll momentum + instant reversal brake
    let mut sm = ScrollMomentum::new();
    sm.add_wheel_impulse(120, 1.0);
    let mut total_emit = 0;
    for _ in 0..20 {
        total_emit += sm.step(0.008, 7.5);
    }
    sm.add_wheel_impulse(-120, 1.0);
    let rev_emit = sm.step(0.008, 7.5);
    let scroll_ok = total_emit > 20 && rev_emit < 0;

    // 9. Export / Import round-trip
    let _ = fs::create_dir_all(out_dir);
    let tmp_ini = Path::new(out_dir).join("tmp_rs_profile.ini");
    let mut exp = MomentumConfig::default();
    exp.apply_preset("LowFriction");
    exp.smooth_scroll_enabled = false;
    exp.anti_jitter_strength = "High".to_string();
    exp.save_to_file(&tmp_ini);
    let imp = MomentumConfig::load_from_file(&tmp_ini);
    let export_ok = imp.preset == "LowFriction"
        && imp.edge_mode == "Wrap"
        && !imp.smooth_scroll_enabled
        && imp.anti_jitter_strength == "High";
    let _ = fs::remove_file(&tmp_ini);

    // 9b. Unbounded values + zero-friction glide
    let tmp_wide = Path::new(out_dir).join("tmp_rs_wide.ini");
    let mut wc = MomentumConfig::default();
    wc.friction = 250.0;
    wc.mass = 150.0;
    wc.impulse = 85.0;
    wc.bounce_restitution = 3.5;
    wc.micro_precision_speed = 5000.0;
    wc.micro_precision_boost = 40.0;
    wc.scroll_friction = 0.0;
    wc.scroll_strength = 25.0;
    wc.trail_length = 500;
    wc.trail_lifetime_ms = 5000;
    wc.save_to_file(&tmp_wide);
    let wl = MomentumConfig::load_from_file(&tmp_wide);
    let _ = fs::remove_file(&tmp_wide);

    let mut zc = MomentumConfig::default();
    zc.friction = 0.0;
    zc.micro_precision_braking = false;
    let mut pz = MomentumPhysics::new();
    pz.sync_position(100.0, 100.0);
    pz.vel_x = 400.0;
    pz.is_gliding = true;
    for _ in 0..10 {
        pz.step(0.016, bounds, dpi_scale, &zc);
    }
    let mut sm_zero = ScrollMomentum::new();
    sm_zero.add_wheel_impulse(120, 25.0);
    let z1 = sm_zero.step(0.016, 0.0);
    let z2 = sm_zero.step(0.016, 0.0);

    let unbounded_ok = (wl.friction - 250.0).abs() < 0.01
        && (wl.mass - 150.0).abs() < 0.01
        && (wl.impulse - 85.0).abs() < 0.01
        && (wl.bounce_restitution - 3.5).abs() < 0.01
        && (wl.micro_precision_speed - 5000.0).abs() < 1.0
        && (wl.micro_precision_boost - 40.0).abs() < 0.01
        && wl.scroll_friction.abs() < 0.001
        && (wl.scroll_strength - 25.0).abs() < 0.01
        && wl.trail_length == 500
        && wl.trail_lifetime_ms == 5000
        && (pz.vel_x - 400.0).abs() < 0.1
        && z1 > 100
        && (z2 - z1).abs() <= 1;

    // 9c. DWM VSync pacing
    let mut dwm_hz = 0.0;
    let mut dwm_ok = false;
    unsafe {
        let _ = timeBeginPeriod(1);
        let _ = DwmFlush();
        let t0 = Instant::now();
        let mut all_ok = true;
        for _ in 0..4 {
            if DwmFlush().is_err() {
                all_ok = false;
            }
        }
        let elapsed = t0.elapsed().as_secs_f64();
        let _ = timeEndPeriod(1);
        if all_ok && elapsed / 4.0 > 0.001 {
            dwm_hz = 4.0 / elapsed;
            dwm_ok = (30.0..=400.0).contains(&dwm_hz);
        }
    }

    // 9d. Sub-pixel smoothness (0.75 px/frame at 120Hz)
    let mut p_sub = MomentumPhysics::new();
    p_sub.sync_position(100.0, 100.0);
    p_sub.vel_x = 90.0;
    p_sub.is_gliding = true;
    for _ in 0..30 {
        p_sub.step(1.0 / 120.0, bounds, dpi_scale, &zc);
    }
    let sub_pixel_ok = p_sub.pos_x > 115.0 && p_sub.pos_x < 130.0;

    // 9e. Raw Input registration check
    unsafe extern "system" fn st_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let raw_input_ok = unsafe {
        let hinst = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
        let cls = w!("MouseMomentum_SelfTestRaw_RS");
        let wc_t = WNDCLASSW {
            lpfnWndProc: Some(st_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc_t);
        if let Ok(hwnd) = CreateWindowExW(Default::default(), PCWSTR(cls.as_ptr()), w!(""), Default::default(), 0, 0, 0, 0, HWND::default(), None, hinst, None) {
            let ok = register_raw_mouse(hwnd);
            let _ = DestroyWindow(hwnd);
            ok
        } else {
            false
        }
    };

    // 9f. Low-speed drag with high friction + micro-precision never drops tiny 1px impulses
    let mut hi_cfg = MomentumConfig::default();
    hi_cfg.friction = 20.5;
    hi_cfg.mass = 0.26;
    hi_cfg.impulse = 0.6;
    hi_cfg.micro_precision_braking = true;
    hi_cfg.micro_precision_speed = 160.0;
    hi_cfg.micro_precision_boost = 2.5;
    let mut p_low = MomentumPhysics::new();
    p_low.sync_position(500.0, 300.0);
    let mut any_glide = false;
    for _ in 0..15 {
        p_low.feed_continuous_impulse(1.0, 0.0, dpi_scale, &hi_cfg);
        if p_low.is_gliding {
            any_glide = true;
        }
        p_low.step(1.0 / 120.0, bounds, dpi_scale, &hi_cfg);
    }
    let low_speed_ok = any_glide && p_low.pos_x > 502.0;

    // 10. Trail overlay WDA_EXCLUDEFROMCAPTURE + preview PNG
    let trail = TrailOverlay::new();
    let exclude_ok = trail.exclude_ok;
    drop(trail);
    let trail_png_ok = render_trail_preview_png(&Path::new(out_dir).join("trail_preview.png"), &fluid, dpi_scale as f32);

    let report = format!(
        "DpiAwareness={}\nDpiScale={:.2}\nTrailExcludeFromCapture={}\nTrailPreviewOk={}\n\
PhysicsFlickDecayOk={}\nPhysicsContinuousCurveOk={}\nPhysicsEdgeBounceOk={}\nPhysicsEdgeWrapOk={}\n\
PhysicsMicroBrakeOk={}\nPhysicsBrakeOk={}\nOneEuroFilterOk={}\nOneEuroNoKickbackOk={}\n\
ScrollMomentumOk={}\nProfileExportImportOk={}\nUnboundedValuesOk={}\nDwmVsyncOk={}\n\
DwmRefreshHz={:.1}\nSubPixelSmoothnessOk={}\nRawInputRegisteredOk={}\nLowSpeedNoDropOk={}\n",
        dpi_ok, dpi_scale, exclude_ok, trail_png_ok,
        flick_decay_ok, continuous_ok, bounce_ok, wrap_ok,
        micro_brake_ok, brake_ok, one_euro_ok, no_kickback_ok,
        scroll_ok, export_ok, unbounded_ok, dwm_ok,
        dwm_hz, sub_pixel_ok, raw_input_ok, low_speed_ok
    );

    if let Some(dir) = Path::new(log_path).parent() {
        if !dir.as_os_str().is_empty() {
            let _ = fs::create_dir_all(dir);
        }
    }
    if fs::write(log_path, report.as_bytes()).is_err() {
        return 2;
    }

    let all_pass = dpi_ok && exclude_ok && trail_png_ok && flick_decay_ok && continuous_ok
        && bounce_ok && wrap_ok && micro_brake_ok && brake_ok && one_euro_ok && no_kickback_ok
        && scroll_ok && export_ok && unbounded_ok && dwm_ok && sub_pixel_ok && raw_input_ok && low_speed_ok;
    if all_pass { 0 } else { 1 }
}
