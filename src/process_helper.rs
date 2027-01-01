use crate::config::MomentumConfig;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};
use windows::core::PWSTR;
use windows::Win32::Foundation::{BOOL, CloseHandle, HWND, LPARAM, POINT};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetAncestor, GetForegroundWindow, GetWindowThreadProcessId, IsWindowVisible,
    WindowFromPoint, GA_ROOT,
};

pub struct ProcessHelper {
    pid_cache: HashMap<u32, String>,
    cache_reset: Instant,
    last_fs_check: Option<Instant>,
    cached_fs: bool,
    last_excl_raw: String,
    cached_excl: HashSet<String>,
}

impl ProcessHelper {
    pub fn new() -> Self {
        Self {
            pid_cache: HashMap::new(),
            cache_reset: Instant::now(),
            last_fs_check: None,
            cached_fs: false,
            last_excl_raw: String::new(),
            cached_excl: HashSet::new(),
        }
    }

    pub fn get_process_at_point(&mut self, pt: POINT) -> String {
        unsafe {
            let hwnd = WindowFromPoint(pt);
            if hwnd.0.is_null() {
                return String::new();
            }
            let root = GetAncestor(hwnd, GA_ROOT);
            let target = if !root.0.is_null() { root } else { hwnd };
            self.get_process_for_window(target)
        }
    }

    pub fn get_foreground_process(&mut self) -> String {
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.0.is_null() {
                return String::new();
            }
            self.get_process_for_window(hwnd)
        }
    }

    pub fn get_process_for_window(&mut self, hwnd: HWND) -> String {
        if hwnd.0.is_null() {
            return String::new();
        }
        if self.cache_reset.elapsed() > Duration::from_secs(30) {
            self.pid_cache.clear();
            self.cache_reset = Instant::now();
        }
        let mut pid: u32 = 0;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        if pid == 0 {
            return String::new();
        }
        if let Some(name) = self.pid_cache.get(&pid) {
            return name.clone();
        }
        let name = query_exe_name(pid);
        if self.pid_cache.len() > 128 {
            self.pid_cache.clear();
        }
        self.pid_cache.insert(pid, name.clone());
        name
    }

    pub fn is_excluded(&mut self, proc_name: &str, cfg: &MomentumConfig) -> bool {
        if proc_name.is_empty() || cfg.excluded_apps.is_empty() {
            return false;
        }
        if self.last_excl_raw != cfg.excluded_apps {
            self.cached_excl.clear();
            for part in cfg.excluded_apps.split(|c| matches!(c, ',' | ';' | '\n' | '\r')) {
                let p = part.trim();
                if !p.is_empty() {
                    self.cached_excl.insert(p.to_ascii_lowercase());
                }
            }
            self.last_excl_raw = cfg.excluded_apps.clone();
        }
        self.cached_excl.contains(&proc_name.to_ascii_lowercase())
    }

    pub fn is_fullscreen_active(&mut self) -> bool {
        if let Some(t) = self.last_fs_check {
            if t.elapsed() < Duration::from_millis(250) {
                return self.cached_fs;
            }
        }
        self.last_fs_check = Some(Instant::now());
        unsafe {
            if let Ok(state) = SHQueryUserNotificationState() {
                self.cached_fs = state == QUNS_RUNNING_D3D_FULL_SCREEN
                    || state == QUNS_BUSY
                    || state == QUNS_PRESENTATION_MODE;
                return self.cached_fs;
            }
        }
        self.cached_fs = false;
        false
    }
}

fn query_exe_name(pid: u32) -> String {
    unsafe {
        let Ok(hproc) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0u16; 512];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(hproc, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut size).is_ok();
        let _ = CloseHandle(hproc);
        if ok && size > 0 {
            let full = String::from_utf16_lossy(&buf[..size as usize]);
            return Path::new(&full)
                .file_name()
                .map(|f| f.to_string_lossy().to_string())
                .unwrap_or_default();
        }
        String::new()
    }
}

pub fn get_running_windowed_processes() -> Vec<String> {
    struct Ctx {
        current_pid: u32,
        unique: HashSet<String>,
        display: Vec<String>,
    }
    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx);
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == ctx.current_pid {
            return BOOL(1);
        }
        let exe = query_exe_name(pid);
        if !exe.is_empty() {
            let low = exe.to_ascii_lowercase();
            if ctx.unique.insert(low) {
                ctx.display.push(exe);
            }
        }
        BOOL(1)
    }
    let mut ctx = Ctx {
        current_pid: std::process::id(),
        unique: HashSet::new(),
        display: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    ctx.display.sort_by_key(|a| a.to_ascii_lowercase());
    ctx.display
}
