use crate::config::MomentumConfig;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::time::Instant;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
    HBITMAP, HDC, HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SetWindowDisplayAffinity,
    SetWindowPos, ShowWindow, UpdateLayeredWindow, HTTRANSPARENT, HWND_TOPMOST, MA_NOACTIVATE,
    SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, ULW_ALPHA, WDA_EXCLUDEFROMCAPTURE, WM_MOUSEACTIVATE,
    WM_NCHITTEST, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

#[derive(Clone, Copy)]
struct TrailSample {
    x: f32,
    y: f32,
    t: Instant,
}

#[derive(Clone, Copy)]
struct BounceRipple {
    x: f32,
    y: f32,
    t: Instant,
}

pub struct TrailOverlay {
    hwnd: HWND,
    mem_dc: HDC,
    hbmp: HBITMAP,
    old_obj: HGDIOBJ,
    bits: *mut u8,
    cap_w: i32,
    cap_h: i32,
    shown: bool,
    samples: Vec<TrailSample>,
    ripples: Vec<BounceRipple>,
    pub exclude_ok: bool,
}

unsafe impl Send for TrailOverlay {}

impl TrailOverlay {
    pub fn new() -> Self {
        let mut s = Self {
            hwnd: HWND::default(),
            mem_dc: HDC::default(),
            hbmp: HBITMAP::default(),
            old_obj: HGDIOBJ::default(),
            bits: std::ptr::null_mut(),
            cap_w: 0,
            cap_h: 0,
            shown: false,
            samples: Vec::new(),
            ripples: Vec::new(),
            exclude_ok: false,
        };
        unsafe {
            let hinst = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
            let cls_name = w!("MouseMomentum_TrailOverlay_RS");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(trail_wnd_proc),
                hInstance: hinst,
                lpszClassName: cls_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let ex = WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE
                | WS_EX_LAYERED
                | WS_EX_TRANSPARENT;
            if let Ok(hwnd) = CreateWindowExW(
                ex,
                PCWSTR(cls_name.as_ptr()),
                w!(""),
                WS_POPUP,
                0,
                0,
                16,
                16,
                HWND::default(),
                None,
                hinst,
                None,
            ) {
                s.hwnd = hwnd;
                s.exclude_ok = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_ok();
            }
            let screen_dc = GetDC(HWND::default());
            s.mem_dc = CreateCompatibleDC(screen_dc);
            ReleaseDC(HWND::default(), screen_dc);
        }
        s
    }

    pub fn has_visuals(&self) -> bool {
        self.samples.len() >= 2 || !self.ripples.is_empty()
    }

    pub fn add_point(&mut self, x: f32, y: f32, max_samples: i32) {
        let now = Instant::now();
        if let Some(last) = self.samples.last() {
            let dx = x - last.x;
            let dy = y - last.y;
            if dx * dx + dy * dy < 16.0 && last.t.elapsed().as_millis() < 12 {
                return;
            }
        }
        self.samples.push(TrailSample { x, y, t: now });
        let limit = max_samples.clamp(2, 2000) as usize;
        while self.samples.len() > limit {
            self.samples.remove(0);
        }
    }

    pub fn add_ripple(&mut self, x: f32, y: f32) {
        self.ripples.push(BounceRipple {
            x,
            y,
            t: Instant::now(),
        });
        while self.ripples.len() > 4 {
            self.ripples.remove(0);
        }
    }

    pub fn break_trail(&mut self) {
        self.samples.clear();
    }

    pub fn clear_all(&mut self) {
        self.samples.clear();
        self.ripples.clear();
        self.hide();
    }

    pub fn hide(&mut self) {
        if self.shown && !self.hwnd.0.is_null() {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.shown = false;
        }
    }

    fn ensure_surface(&mut self, w: i32, h: i32) -> bool {
        if self.cap_w == w && self.cap_h == h && !self.bits.is_null() {
            return true;
        }
        unsafe {
            if !self.old_obj.0.is_null() && !self.mem_dc.0.is_null() {
                SelectObject(self.mem_dc, self.old_obj);
                self.old_obj = HGDIOBJ::default();
            }
            if !self.hbmp.0.is_null() {
                let _ = DeleteObject(self.hbmp);
                self.hbmp = HBITMAP::default();
            }
            self.bits = std::ptr::null_mut();

            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            };
            let mut ptr: *mut core::ffi::c_void = std::ptr::null_mut();
            if let Ok(hbmp) = CreateDIBSection(self.mem_dc, &bmi, DIB_RGB_COLORS, &mut ptr, None, 0)
            {
                if !ptr.is_null() {
                    self.hbmp = hbmp;
                    self.old_obj = SelectObject(self.mem_dc, hbmp);
                    self.bits = ptr as *mut u8;
                    self.cap_w = w;
                    self.cap_h = h;
                    return true;
                }
                let _ = DeleteObject(hbmp);
            }
        }
        false
    }

    pub fn update_frame(&mut self, cfg: &MomentumConfig, dpi_scale: f32) {
        let now = Instant::now();
        let life_ms = cfg.trail_lifetime_ms.max(0) as f32;
        self.samples
            .retain(|s| cfg.show_trail && life_ms > 0.0 && now.duration_since(s.t).as_secs_f32() * 1000.0 <= life_ms);
        self.ripples
            .retain(|r| cfg.show_bounce_ripple && now.duration_since(r.t).as_secs_f32() * 1000.0 <= 280.0);

        if !self.has_visuals() || self.hwnd.0.is_null() || self.mem_dc.0.is_null() {
            self.hide();
            return;
        }

        let pad = 42.0 * dpi_scale.max(1.0);
        let mut min_x = f32::MAX;
        let mut min_y = f32::MAX;
        let mut max_x = f32::MIN;
        let mut max_y = f32::MIN;
        for s in &self.samples {
            min_x = min_x.min(s.x);
            min_y = min_y.min(s.y);
            max_x = max_x.max(s.x);
            max_y = max_y.max(s.y);
        }
        for r in &self.ripples {
            min_x = min_x.min(r.x);
            min_y = min_y.min(r.y);
            max_x = max_x.max(r.x);
            max_y = max_y.max(r.y);
        }
        let left = (min_x - pad).floor() as i32;
        let top = (min_y - pad).floor() as i32;
        let w = ((max_x - min_x + pad * 2.0).ceil() as i32).clamp(16, 1800);
        let h = ((max_y - min_y + pad * 2.0).ceil() as i32).clamp(16, 1400);

        if !self.ensure_surface(w, h) {
            return;
        }

        let slice = unsafe { std::slice::from_raw_parts_mut(self.bits, (w * h * 4) as usize) };
        slice.fill(0);
        let rgb = cfg.trail_rgb();
        let samples_age: Vec<(f32, f32, f32)> = self
            .samples
            .iter()
            .map(|s| (s.x - left as f32, s.y - top as f32, (now.duration_since(s.t).as_secs_f32() * 1000.0 / life_ms.max(1.0)).clamp(0.0, 1.0)))
            .collect();
        let ripples_age: Vec<(f32, f32, f32)> = self
            .ripples
            .iter()
            .map(|r| (r.x - left as f32, r.y - top as f32, (now.duration_since(r.t).as_secs_f32() * 1000.0 / 280.0).clamp(0.0, 1.0)))
            .collect();

        rasterize_visuals(slice, w, h, rgb, dpi_scale.max(1.0), &samples_age, &ripples_age);

        unsafe {
            let screen_dc = GetDC(HWND::default());
            let dst = POINT { x: left, y: top };
            let sz = SIZE { cx: w, cy: h };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                self.hwnd,
                screen_dc,
                Some(&dst),
                Some(&sz),
                self.mem_dc,
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            ReleaseDC(HWND::default(), screen_dc);
            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, left, top, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            self.shown = true;
        }
    }
}

impl Drop for TrailOverlay {
    fn drop(&mut self) {
        unsafe {
            if !self.old_obj.0.is_null() && !self.mem_dc.0.is_null() {
                SelectObject(self.mem_dc, self.old_obj);
            }
            if !self.hbmp.0.is_null() {
                let _ = DeleteObject(self.hbmp);
            }
            if !self.mem_dc.0.is_null() {
                let _ = DeleteDC(self.mem_dc);
            }
            if !self.hwnd.0.is_null() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

unsafe extern "system" fn trail_wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn blend_pixel_bgra(buf: &mut [u8], w: i32, x: i32, y: i32, r: u8, g: u8, b: u8, alpha: f32) {
    if alpha <= 0.004 {
        return;
    }
    let idx = ((y * w + x) * 4) as usize;
    let a = alpha.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    let out_b = (b as f32 * a + buf[idx] as f32 * inv).clamp(0.0, 255.0) as u8;
    let out_g = (g as f32 * a + buf[idx + 1] as f32 * inv).clamp(0.0, 255.0) as u8;
    let out_r = (r as f32 * a + buf[idx + 2] as f32 * inv).clamp(0.0, 255.0) as u8;
    let out_a = (a * 255.0 + buf[idx + 3] as f32 * inv).clamp(0.0, 255.0) as u8;
    buf[idx] = out_b;
    buf[idx + 1] = out_g;
    buf[idx + 2] = out_r;
    buf[idx + 3] = out_a;
}

fn draw_capsule_segment(
    buf: &mut [u8],
    w: i32,
    h: i32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    radius: f32,
    rgb: (u8, u8, u8),
    alpha: f32,
) {
    let min_x = ((x0.min(x1) - radius - 2.0).floor() as i32).max(0);
    let max_x = ((x0.max(x1) + radius + 2.0).ceil() as i32).min(w - 1);
    let min_y = ((y0.min(y1) - radius - 2.0).floor() as i32).max(0);
    let max_y = ((y0.max(y1) + radius + 2.0).ceil() as i32).min(h - 1);
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len_sq = dx * dx + dy * dy;

    for py in min_y..=max_y {
        for px in min_x..=max_x {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            let t = if len_sq > 0.0001 {
                (((fx - x0) * dx + (fy - y0) * dy) / len_sq).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let cx = x0 + t * dx;
            let cy = y0 + t * dy;
            let dist = ((fx - cx) * (fx - cx) + (fy - cy) * (fy - cy)).sqrt();
            if dist < radius + 1.0 {
                let cov = (radius + 0.5 - dist).clamp(0.0, 1.0);
                blend_pixel_bgra(buf, w, px, py, rgb.0, rgb.1, rgb.2, alpha * cov);
            }
        }
    }
}

fn draw_ring(
    buf: &mut [u8],
    w: i32,
    h: i32,
    cx: f32,
    cy: f32,
    radius: f32,
    half_thick: f32,
    rgb: (u8, u8, u8),
    alpha: f32,
) {
    let outer = radius + half_thick + 2.0;
    let min_x = ((cx - outer).floor() as i32).max(0);
    let max_x = ((cx + outer).ceil() as i32).min(w - 1);
    let min_y = ((cy - outer).floor() as i32).max(0);
    let max_y = ((cy + outer).ceil() as i32).min(h - 1);
    for py in min_y..=max_y {
        for px in min_x..=max_x {
            let d = ((px as f32 + 0.5 - cx).powi(2) + (py as f32 + 0.5 - cy).powi(2)).sqrt();
            let ring_d = (d - radius).abs();
            if ring_d < half_thick + 1.0 {
                let cov = (half_thick + 0.5 - ring_d).clamp(0.0, 1.0);
                blend_pixel_bgra(buf, w, px, py, rgb.0, rgb.1, rgb.2, alpha * cov);
            }
        }
    }
}

fn rasterize_visuals(
    buf: &mut [u8],
    w: i32,
    h: i32,
    rgb: (u8, u8, u8),
    scale: f32,
    samples: &[(f32, f32, f32)],
    ripples: &[(f32, f32, f32)],
) {
    if samples.len() >= 2 {
        let denom = (samples.len() - 1) as f32;
        for i in 1..samples.len() {
            let (x0, y0, _) = samples[i - 1];
            let (x1, y1, age) = samples[i];
            let life = (1.0 - age).clamp(0.0, 1.0);
            let frac = i as f32 / denom;
            let radius = (0.8 + 3.6 * frac) * life * scale;
            let alpha = (0.65 * life * frac).clamp(0.0, 1.0);
            if alpha > 0.015 {
                draw_capsule_segment(buf, w, h, x0, y0, x1, y1, radius * 2.0, rgb, alpha * 0.25);
                draw_capsule_segment(buf, w, h, x0, y0, x1, y1, radius, rgb, alpha);
            }
        }
    }
    for &(rx, ry, t) in ripples {
        let radius = (6.0 + 28.0 * t) * scale;
        let alpha = (0.78 * (1.0 - t)).clamp(0.0, 1.0);
        let half = (1.25 * (1.0 - t) * scale).max(0.8);
        draw_ring(buf, w, h, rx, ry, radius, half, rgb, alpha);
    }
}

pub fn render_trail_preview_png(png_path: &Path, cfg: &MomentumConfig, scale: f32) -> bool {
    let w = (340.0 * scale).round() as i32;
    let h = (160.0 * scale).round() as i32;
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    for p in bgra.chunks_exact_mut(4) {
        p[0] = 27;
        p[1] = 21;
        p[2] = 17;
        p[3] = 255;
    }
    let mut samples = Vec::new();
    for i in 0..16 {
        let t = i as f32 / 15.0;
        let x = (36.0 + 250.0 * t) * scale;
        let y = (118.0 - 66.0 * (t * std::f32::consts::PI * 0.85).sin()) * scale;
        let age = (1.0 - t) * 0.65;
        samples.push((x, y, age));
    }
    let ripples = vec![(286.0 * scale, 88.0 * scale, 0.28)];
    rasterize_visuals(&mut bgra, w, h, cfg.trail_rgb(), scale, &samples, &ripples);
    draw_capsule_segment(&mut bgra, w, h, 286.0 * scale, 88.0 * scale, 286.0 * scale, 88.0 * scale, 4.0 * scale, (255, 255, 255), 1.0);

    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for (i, p) in bgra.chunks_exact(4).enumerate() {
        let o = i * 4;
        rgba[o] = p[2];
        rgba[o + 1] = p[1];
        rgba[o + 2] = p[0];
        rgba[o + 3] = 255;
    }

    if let Some(dir) = png_path.parent() {
        if !dir.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(dir);
        }
    }
    let Ok(file) = File::create(png_path) else {
        return false;
    };
    let mut encoder = png::Encoder::new(BufWriter::new(file), w as u32, h as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let Ok(mut writer) = encoder.write_header() else {
        return false;
    };
    writer.write_image_data(&rgba).is_ok()
}
