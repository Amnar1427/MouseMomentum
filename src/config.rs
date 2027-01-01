use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ, REG_VALUE_TYPE,
};

const RUN_KEY_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE_NAME: &str = "MouseMomentum";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MomentumConfig {
    pub enabled: bool,
    pub preset: String,
    pub physics_mode: String, // "FlickInertia" | "ContinuousInertia"
    pub friction: f64,
    pub mass: f64,
    pub impulse: f64,
    pub edge_mode: String, // "Stop" | "Bounce" | "Wrap"
    pub bounce_restitution: f64,
    pub micro_precision_braking: bool,
    pub micro_precision_speed: f64,
    pub micro_precision_boost: f64,
    pub anti_jitter_enabled: bool,
    pub anti_jitter_strength: String, // "Low" | "Medium" | "High"
    pub smooth_scroll_enabled: bool,
    pub scroll_friction: f64,
    pub scroll_strength: f64,
    pub brake_on_click: bool,
    pub pause_during_drag: bool,
    pub shift_brake: bool,
    pub pause_in_fullscreen: bool,
    pub show_trail: bool,
    pub trail_length: i32,
    pub trail_lifetime_ms: i32,
    pub show_bounce_ripple: bool,
    pub trail_color_hex: String,
    pub ui_language: String, // "en" | "ar"
    pub excluded_apps: String,
}

impl Default for MomentumConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            preset: "Fluid".to_string(),
            physics_mode: "ContinuousInertia".to_string(),
            friction: 2.8,
            mass: 1.25,
            impulse: 1.2,
            edge_mode: "Stop".to_string(),
            bounce_restitution: 0.55,
            micro_precision_braking: true,
            micro_precision_speed: 160.0,
            micro_precision_boost: 2.5,
            anti_jitter_enabled: true,
            anti_jitter_strength: "Low".to_string(),
            smooth_scroll_enabled: true,
            scroll_friction: 7.5,
            scroll_strength: 1.0,
            brake_on_click: true,
            pause_during_drag: true,
            shift_brake: true,
            pause_in_fullscreen: true,
            show_trail: false,
            trail_length: 18,
            trail_lifetime_ms: 210,
            show_bounce_ripple: true,
            trail_color_hex: "#14B8A6".to_string(),
            ui_language: "en".to_string(),
            excluded_apps: "VALORANT-Win64-Shipping.exe,javaw.exe,cs2.exe,League of Legends.exe,DeadCells.exe,RobloxPlayerBeta.exe".to_string(),
        }
    }
}

pub fn clamp_min(v: f64, min: f64) -> f64 {
    if v.is_nan() || v.is_infinite() || v < min {
        min
    } else if v > 1_000_000.0 {
        1_000_000.0
    } else if v < 10_000.0 {
        (v * 100.0).round() / 100.0
    } else {
        v
    }
}

pub fn clamp_min_i32(v: i32, min: i32) -> i32 {
    if v < min {
        min
    } else if v > 1_000_000 {
        1_000_000
    } else {
        v
    }
}

fn fmt_num(v: f64) -> String {
    let r = (v * 100.0).round() / 100.0;
    let s = format!("{:.2}", r);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() {
        "0".to_string()
    } else {
        s.to_string()
    }
}

impl MomentumConfig {
    pub fn sanitize(&mut self) {
        if self.physics_mode.eq_ignore_ascii_case("FlickInertia")
            || self.physics_mode.eq_ignore_ascii_case("FlickGlide")
        {
            self.physics_mode = "FlickInertia".to_string();
        } else {
            self.physics_mode = "ContinuousInertia".to_string();
        }
        self.friction = clamp_min(self.friction, 0.0);
        self.mass = clamp_min(self.mass, 0.01);
        self.impulse = clamp_min(self.impulse, 0.0);
        if self.edge_mode.eq_ignore_ascii_case("Bounce") {
            self.edge_mode = "Bounce".to_string();
        } else if self.edge_mode.eq_ignore_ascii_case("Wrap") {
            self.edge_mode = "Wrap".to_string();
        } else {
            self.edge_mode = "Stop".to_string();
        }
        self.bounce_restitution = clamp_min(self.bounce_restitution, 0.0);
        self.micro_precision_speed = clamp_min(self.micro_precision_speed, 0.0);
        self.micro_precision_boost = clamp_min(self.micro_precision_boost, 0.0);
        if self.anti_jitter_strength.eq_ignore_ascii_case("High") {
            self.anti_jitter_strength = "High".to_string();
        } else if self.anti_jitter_strength.eq_ignore_ascii_case("Medium") {
            self.anti_jitter_strength = "Medium".to_string();
        } else {
            self.anti_jitter_strength = "Low".to_string();
        }
        self.scroll_friction = clamp_min(self.scroll_friction, 0.0);
        self.scroll_strength = clamp_min(self.scroll_strength, 0.0);
        self.trail_length = clamp_min_i32(self.trail_length, 2);
        self.trail_lifetime_ms = clamp_min_i32(self.trail_lifetime_ms, 0);
        let hex = self.trail_color_hex.trim();
        if hex.starts_with('#') && (hex.len() == 7 || hex.len() == 4) {
            self.trail_color_hex = hex.to_ascii_uppercase();
        } else {
            self.trail_color_hex = "#14B8A6".to_string();
        }
        if self.ui_language.eq_ignore_ascii_case("ar") {
            self.ui_language = "ar".to_string();
        } else {
            self.ui_language = "en".to_string();
        }
    }

    pub fn apply_preset(&mut self, name: &str) {
        if name.eq_ignore_ascii_case("Precision") {
            self.preset = "Precision".to_string();
            self.physics_mode = "FlickInertia".to_string();
            self.friction = 7.5;
            self.mass = 1.0;
            self.impulse = 1.0;
            self.edge_mode = "Stop".to_string();
            self.bounce_restitution = 0.50;
            self.micro_precision_braking = true;
        } else if name.eq_ignore_ascii_case("LowFriction") {
            self.preset = "LowFriction".to_string();
            self.physics_mode = "ContinuousInertia".to_string();
            self.friction = 1.0;
            self.mass = 1.0;
            self.impulse = 1.35;
            self.edge_mode = "Wrap".to_string();
            self.bounce_restitution = 0.80;
        } else if name.eq_ignore_ascii_case("Weighted") {
            self.preset = "Weighted".to_string();
            self.physics_mode = "ContinuousInertia".to_string();
            self.friction = 2.0;
            self.mass = 2.4;
            self.impulse = 1.4;
            self.edge_mode = "Stop".to_string();
            self.bounce_restitution = 0.65;
        } else {
            self.preset = "Fluid".to_string();
            self.physics_mode = "ContinuousInertia".to_string();
            self.friction = 2.8;
            self.mass = 1.25;
            self.impulse = 1.2;
            self.edge_mode = "Stop".to_string();
            self.bounce_restitution = 0.55;
            self.micro_precision_braking = true;
        }
    }

    pub fn trail_rgb(&self) -> (u8, u8, u8) {
        let hex = self.trail_color_hex.trim().trim_start_matches('#');
        if hex.len() == 6 {
            if let (Ok(r), Ok(g), Ok(b)) = (
                u8::from_str_radix(&hex[0..2], 16),
                u8::from_str_radix(&hex[2..4], 16),
                u8::from_str_radix(&hex[4..6], 16),
            ) {
                return (r, g, b);
            }
        } else if hex.len() == 3 {
            let expand = |c: &str| u8::from_str_radix(&format!("{}{}", c, c), 16);
            if let (Ok(r), Ok(g), Ok(b)) = (expand(&hex[0..1]), expand(&hex[1..2]), expand(&hex[2..3]))
            {
                return (r, g, b);
            }
        }
        (20, 184, 166)
    }

    pub fn exe_dir() -> PathBuf {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."))
    }

    pub fn config_dir() -> PathBuf {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let trimmed = local.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed).join("MouseMomentum");
            }
        }
        Self::exe_dir()
    }

    pub fn ini_path() -> PathBuf {
        Self::config_dir().join("MouseMomentum.ini")
    }

    pub fn load() -> Self {
        let target = Self::ini_path();
        if !target.exists() {
            let legacy = Self::exe_dir().join("MouseMomentum.ini");
            if legacy != target && legacy.exists() {
                let cfg = Self::load_from_file(&legacy);
                if cfg.save_to_file(&target) {
                    let _ = fs::remove_file(&legacy);
                }
                return cfg;
            }
        }
        Self::load_from_file(&target)
    }

    pub fn load_from_file(path: &Path) -> Self {
        let mut cfg = Self::default();
        let Ok(raw_bytes) = fs::read(path) else {
            return cfg;
        };
        let content = String::from_utf8_lossy(&raw_bytes);
        let content = content.trim_start_matches('\u{feff}');

        for line in content.lines() {
            let raw = line.trim();
            if raw.is_empty() || raw.starts_with('#') || raw.starts_with(';') {
                continue;
            }
            let Some(eq) = raw.find('=') else {
                continue;
            };
            let key = raw[..eq].trim();
            let val = raw[eq + 1..].trim();

            if key.eq_ignore_ascii_case("Enabled") {
                if let Ok(b) = parse_bool(val) { cfg.enabled = b; }
            } else if key.eq_ignore_ascii_case("Preset") && !val.is_empty() {
                cfg.preset = val.to_string();
            } else if key.eq_ignore_ascii_case("PhysicsMode") {
                cfg.physics_mode = val.to_string();
            } else if key.eq_ignore_ascii_case("Friction") {
                if let Ok(v) = val.parse::<f64>() { cfg.friction = clamp_min(v, 0.0); }
            } else if key.eq_ignore_ascii_case("Mass") {
                if let Ok(v) = val.parse::<f64>() { cfg.mass = clamp_min(v, 0.01); }
            } else if key.eq_ignore_ascii_case("Impulse") {
                if let Ok(v) = val.parse::<f64>() { cfg.impulse = clamp_min(v, 0.0); }
            } else if key.eq_ignore_ascii_case("EdgeMode") {
                cfg.edge_mode = val.to_string();
            } else if key.eq_ignore_ascii_case("EdgeBounce") {
                if let Ok(true) = parse_bool(val) { cfg.edge_mode = "Bounce".to_string(); }
            } else if key.eq_ignore_ascii_case("BounceRestitution") {
                if let Ok(v) = val.parse::<f64>() { cfg.bounce_restitution = clamp_min(v, 0.0); }
            } else if key.eq_ignore_ascii_case("MicroPrecisionBraking") {
                if let Ok(b) = parse_bool(val) { cfg.micro_precision_braking = b; }
            } else if key.eq_ignore_ascii_case("MicroPrecisionSpeed") {
                if let Ok(v) = val.parse::<f64>() { cfg.micro_precision_speed = clamp_min(v, 0.0); }
            } else if key.eq_ignore_ascii_case("MicroPrecisionBoost") {
                if let Ok(v) = val.parse::<f64>() { cfg.micro_precision_boost = clamp_min(v, 0.0); }
            } else if key.eq_ignore_ascii_case("AntiJitterEnabled") {
                if let Ok(b) = parse_bool(val) { cfg.anti_jitter_enabled = b; }
            } else if key.eq_ignore_ascii_case("AntiJitterStrength") {
                cfg.anti_jitter_strength = val.to_string();
            } else if key.eq_ignore_ascii_case("SmoothScrollEnabled") {
                if let Ok(b) = parse_bool(val) { cfg.smooth_scroll_enabled = b; }
            } else if key.eq_ignore_ascii_case("ScrollFriction") {
                if let Ok(v) = val.parse::<f64>() { cfg.scroll_friction = clamp_min(v, 0.0); }
            } else if key.eq_ignore_ascii_case("ScrollStrength") {
                if let Ok(v) = val.parse::<f64>() { cfg.scroll_strength = clamp_min(v, 0.0); }
            } else if key.eq_ignore_ascii_case("BrakeOnClick") {
                if let Ok(b) = parse_bool(val) { cfg.brake_on_click = b; }
            } else if key.eq_ignore_ascii_case("PauseDuringDrag") {
                if let Ok(b) = parse_bool(val) { cfg.pause_during_drag = b; }
            } else if key.eq_ignore_ascii_case("ShiftBrake") {
                if let Ok(b) = parse_bool(val) { cfg.shift_brake = b; }
            } else if key.eq_ignore_ascii_case("PauseInFullscreen") {
                if let Ok(b) = parse_bool(val) { cfg.pause_in_fullscreen = b; }
            } else if key.eq_ignore_ascii_case("ShowTrail") {
                if let Ok(b) = parse_bool(val) { cfg.show_trail = b; }
            } else if key.eq_ignore_ascii_case("TrailLength") {
                if let Ok(v) = val.parse::<i32>() { cfg.trail_length = clamp_min_i32(v, 2); }
            } else if key.eq_ignore_ascii_case("TrailLifetimeMs") {
                if let Ok(v) = val.parse::<i32>() { cfg.trail_lifetime_ms = clamp_min_i32(v, 0); }
            } else if key.eq_ignore_ascii_case("ShowBounceRipple") {
                if let Ok(b) = parse_bool(val) { cfg.show_bounce_ripple = b; }
            } else if key.eq_ignore_ascii_case("TrailColorHex") {
                cfg.trail_color_hex = val.to_string();
            } else if key.eq_ignore_ascii_case("UiLanguage") {
                cfg.ui_language = val.to_string();
            } else if key.eq_ignore_ascii_case("ExcludedApps") {
                cfg.excluded_apps = val.to_string();
            }
        }
        cfg.sanitize();
        cfg
    }

    pub fn save(&self) -> bool {
        self.save_to_file(&Self::ini_path())
    }

    pub fn save_to_file(&self, path: &Path) -> bool {
        let mut s = String::new();
        let b = |v: bool| if v { "True" } else { "False" };
        s.push_str("# MouseMomentum profile\r\n");
        s.push_str(&format!("Enabled={}\r\n", b(self.enabled)));
        s.push_str(&format!("Preset={}\r\n", self.preset));
        s.push_str(&format!("PhysicsMode={}\r\n", self.physics_mode));
        s.push_str(&format!("Friction={}\r\n", fmt_num(self.friction)));
        s.push_str(&format!("Mass={}\r\n", fmt_num(self.mass)));
        s.push_str(&format!("Impulse={}\r\n", fmt_num(self.impulse)));
        s.push_str(&format!("EdgeMode={}\r\n", self.edge_mode));
        s.push_str(&format!("BounceRestitution={}\r\n", fmt_num(self.bounce_restitution)));
        s.push_str(&format!("MicroPrecisionBraking={}\r\n", b(self.micro_precision_braking)));
        s.push_str(&format!("MicroPrecisionSpeed={}\r\n", fmt_num(self.micro_precision_speed)));
        s.push_str(&format!("MicroPrecisionBoost={}\r\n", fmt_num(self.micro_precision_boost)));
        s.push_str(&format!("AntiJitterEnabled={}\r\n", b(self.anti_jitter_enabled)));
        s.push_str(&format!("AntiJitterStrength={}\r\n", self.anti_jitter_strength));
        s.push_str(&format!("SmoothScrollEnabled={}\r\n", b(self.smooth_scroll_enabled)));
        s.push_str(&format!("ScrollFriction={}\r\n", fmt_num(self.scroll_friction)));
        s.push_str(&format!("ScrollStrength={}\r\n", fmt_num(self.scroll_strength)));
        s.push_str(&format!("BrakeOnClick={}\r\n", b(self.brake_on_click)));
        s.push_str(&format!("PauseDuringDrag={}\r\n", b(self.pause_during_drag)));
        s.push_str(&format!("ShiftBrake={}\r\n", b(self.shift_brake)));
        s.push_str(&format!("PauseInFullscreen={}\r\n", b(self.pause_in_fullscreen)));
        s.push_str(&format!("ShowTrail={}\r\n", b(self.show_trail)));
        s.push_str(&format!("TrailLength={}\r\n", self.trail_length));
        s.push_str(&format!("TrailLifetimeMs={}\r\n", self.trail_lifetime_ms));
        s.push_str(&format!("ShowBounceRipple={}\r\n", b(self.show_bounce_ripple)));
        s.push_str(&format!("TrailColorHex={}\r\n", self.trail_color_hex));
        s.push_str(&format!("UiLanguage={}\r\n", self.ui_language));
        s.push_str(&format!("ExcludedApps={}\r\n", self.excluded_apps));

        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                let _ = fs::create_dir_all(dir);
            }
        }
        fs::write(path, s.as_bytes()).is_ok()
    }
}

fn parse_bool(val: &str) -> Result<bool, ()> {
    if val.eq_ignore_ascii_case("true") || val == "1" {
        Ok(true)
    } else if val.eq_ignore_ascii_case("false") || val == "0" {
        Ok(false)
    } else {
        Err(())
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn is_startup_enabled() -> bool {
    unsafe {
        let key_w = to_wide(RUN_KEY_PATH);
        let val_w = to_wide(RUN_VALUE_NAME);
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(key_w.as_ptr()), 0, KEY_READ, &mut hkey).is_err() {
            return false;
        }
        let mut kind = REG_VALUE_TYPE(0);
        let mut size: u32 = 0;
        let ok = RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut kind),
            None,
            Some(&mut size),
        )
        .is_ok()
            && size > 2;
        let _ = RegCloseKey(hkey);
        ok
    }
}

pub fn set_startup_enabled(enable: bool) {
    unsafe {
        let key_w = to_wide(RUN_KEY_PATH);
        let val_w = to_wide(RUN_VALUE_NAME);
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(key_w.as_ptr()), 0, KEY_SET_VALUE, &mut hkey).is_err() {
            return;
        }
        if enable {
            if let Ok(exe) = std::env::current_exe() {
                let data_str = format!("\"{}\"", exe.to_string_lossy());
                let data_w = to_wide(&data_str);
                let byte_slice = std::slice::from_raw_parts(
                    data_w.as_ptr() as *const u8,
                    data_w.len() * std::mem::size_of::<u16>(),
                );
                let _ = RegSetValueExW(hkey, PCWSTR(val_w.as_ptr()), 0, REG_SZ, Some(byte_slice));
            }
        } else {
            let _ = RegDeleteValueW(hkey, PCWSTR(val_w.as_ptr()));
        }
        let _ = RegCloseKey(hkey);
        let _ = PWSTR::null();
    }
}
