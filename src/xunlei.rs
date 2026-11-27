//! 迅雷下载进度：只读本机迅雷 Profile 目录，不联网、不写迅雷的任何文件。
//!
//! 数据源（均为迅雷客户端自己维护的本地文件）：
//!   1. `Profiles/TaskSpeedInfo/TaskInfoEx_<id>.txt` —— JSON，含 progress(0..=100)、
//!      aveSpeed、speedInfoMap；下载中由迅雷持续刷新，作为实时进度与主源。
//!   2. `Profiles/TaskDb.dat` —— SQLite（winsqlite3 只读打开），补任务名、总大小、保存路径。
//!
//! 活跃判定：速度文件在最近 ACTIVE_WINDOW 秒内有更新，且 progress < 100。
//! 这样完成很久的历史任务不会被误报为「正在下载」；暂停超过窗口也自动收起。

use std::{collections::HashMap, ffi::CString, path::{Path, PathBuf}, time::SystemTime};

/// 一条正在进行的迅雷下载任务（只读快照）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Download {
    pub task_id: u64,
    pub name: String,
    /// 0..=100
    pub progress: f32,
    /// 字节 / 秒
    pub speed: f64,
    /// 文件总字节数
    pub total: u64,
    /// 已下载字节数（由 progress 推算）
    pub received: u64,
    pub save_path: String,
    /// 文件最后更新时间（Unix 秒），供 UI 判断是否还新鲜
    pub updated_at: u64,
}

impl Download {
    /// 预计剩余秒数；速度不可用时返回 None。
    pub fn eta_secs(&self) -> Option<f64> {
        if self.speed <= 1.0 || self.progress >= 100.0 { return None; }
        let remaining = self.total.saturating_sub(self.received) as f64;
        if remaining <= 0.0 { return None; }
        Some(remaining / self.speed)
    }
    /// 人类可读速度，如 `2.4 MB/s`。
    pub fn speed_text(&self) -> String {
        if self.speed <= 1.0 { return "—".into(); }
        human_speed(self.speed)
    }
    /// 人类可读剩余时间，如 `3 分 20 秒`。
    pub fn eta_text(&self) -> String {
        match self.eta_secs() {
            None => String::new(),
            Some(secs) if secs < 60.0 => format!("{} 秒", secs.round() as u64),
            Some(secs) if secs < 3600.0 => format!("{} 分", (secs / 60.0).round() as u64),
            Some(secs) => format!("{:.1} 小时", secs / 3600.0),
        }
    }
}

pub fn human_speed(bytes_per_sec: f64) -> String {
    const UNITS: [&str; 4] = ["B/s", "KB/s", "MB/s", "GB/s"];
    let mut value = bytes_per_sec;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() { value /= 1024.0; unit += 1; }
    if value >= 100.0 { format!("{:.0} {}", value, UNITS[unit]) }
    else if value >= 10.0 { format!("{:.1} {}", value, UNITS[unit]) }
    else { format!("{:.2} {}", value, UNITS[unit]) }
}

/// 活跃判定窗口：超过这个时间没有速度文件更新，就认为下载已停止 / 暂停。
pub const ACTIVE_WINDOW_SECS: u64 = 15 * 60;
/// 最多同时展示的任务数（岛体一行放不下更多）。
pub const MAX_TASKS: usize = 6;

/// 探测迅雷 Profile 目录。显式设置优先，随后尝试自定义安装目录与标准位置。
pub fn discover_profiles(explicit: &str) -> Option<PathBuf> {
    let explicit = explicit.trim();
    if !explicit.is_empty() {
        let path = PathBuf::from(explicit);
        if path.is_dir() { return Some(path); }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let local = PathBuf::from(local);
        candidates.push(local.join("Thunder Network/Thunder/Profiles"));
        candidates.push(local.join("Thunder Network/Xmp/profiles"));
    }
    // 本机是自定义安装目录（D:\tool\Thunder Network），不是标准 APPDATA。
    candidates.push(PathBuf::from(r"D:\tool\Thunder Network\Thunder\Profiles"));
    candidates.push(PathBuf::from(r"C:\Program Files (x86)\Thunder Network\Thunder\Profiles"));
    candidates.push(PathBuf::from(r"C:\Program Files\Thunder Network\Thunder\Profiles"));
    candidates.into_iter().find(|p| p.join("TaskSpeedInfo").is_dir() || p.join("TaskDb.dat").is_file())
}

#[derive(serde::Deserialize, Default)]
struct SpeedInfo {
    #[serde(default, rename = "progress")]
    progress: f32,
    #[serde(default, rename = "aveSpeed")]
    ave_speed: f64,
    #[serde(default, rename = "speedInfoMap")]
    speed_map: HashMap<String, serde_json::Value>,
}

impl SpeedInfo {
    /// 当前速度优先取速度曲线里最后一档（最接近当前进度），其次用平均速度。
    fn current_speed(&self) -> f64 {
        let mut best_key: Option<u64> = None;
        let mut best_speed = 0.0f64;
        for (key, value) in &self.speed_map {
            let Ok(k) = key.parse::<u64>() else { continue; };
            let v = value.get("downloadSpeed").and_then(serde_json::Value::as_f64).unwrap_or(0.0);
            if best_key.is_none_or(|b| k >= b) { best_key = Some(k); best_speed = v; }
        }
        if best_speed > 1.0 { best_speed } else { self.ave_speed }
    }
}

/// 从速度文件里解析一条任务的进度与速度（纯函数，便于单测）。
/// 返回 `(progress, speed)`；内容非法或进度为 0 时返回 None。
pub fn parse_speed_file(bytes: &[u8]) -> Option<(f32, f64)> {
    let value: SpeedInfo = serde_json::from_slice(bytes).ok()?;
    if !(0.0..=100.0).contains(&value.progress) { return None; }
    Some((value.progress, value.current_speed()))
}

/// 从文件名 `TaskInfoEx_12345.txt` 中取任务 ID。
pub fn task_id_from_name(name: &str) -> Option<u64> {
    let stem = name.strip_prefix("TaskInfoEx_")?.strip_suffix(".txt")?;
    stem.parse().ok()
}

fn unix_secs(time: SystemTime) -> u64 {
    time.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// 采样一次。显式路径为空时自动探测；任何一步失败都返回空列表，绝不影响主程序。
pub fn sample(explicit: &str) -> Vec<Download> {
    #[cfg(not(windows))]
    { let _ = explicit; return Vec::new(); }
    #[cfg(windows)]
    {
        let Some(root) = discover_profiles(explicit) else { return Vec::new(); };
        let speed_dir = root.join("TaskSpeedInfo");
        let now = unix_secs(SystemTime::now());

        // 只看最近修改的一批文件，避免扫描 / 解析几百个历史任务。
        let mut recent: Vec<(u64, u64, PathBuf)> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&speed_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(id) = task_id_from_name(&name.to_string_lossy()) else { continue; };
                let Ok(meta) = entry.metadata() else { continue; };
                let Ok(modified) = meta.modified() else { continue; };
                let updated = unix_secs(modified);
                if updated + ACTIVE_WINDOW_SECS < now { continue; }
                recent.push((updated, id, entry.path()));
            }
        }
        recent.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        recent.truncate(MAX_TASKS * 4);

        let meta = task_meta(&root.join("TaskDb.dat"));
        let mut result: Vec<Download> = Vec::new();
        for (updated, id, path) in recent {
            let Ok(bytes) = std::fs::read(&path) else { continue; };
            if bytes.len() > 256 * 1024 { continue; }
            let Some((progress, speed)) = parse_speed_file(&bytes) else { continue; };
            // 100% 的任务即使文件刚更新也算完成，不展示为「正在下载」。
            if progress >= 100.0 || progress <= 0.0 { continue; }
            let (name, total, save_path) = meta.get(&id).cloned().unwrap_or_default();
            let received = (total as f64 * progress as f64 / 100.0) as u64;
            let name = if name.is_empty() { format!("任务 {id}") } else { name };
            result.push(Download { task_id: id, name, progress, speed, total, received, save_path, updated_at: updated });
            if result.len() >= MAX_TASKS { break; }
        }
        result
    }
}

/// TaskId -> (名称, 总大小, 保存路径)。SQLite 只读，失败时返回空表（不影响进度展示）。
#[cfg(windows)]
fn task_meta(path: &Path) -> HashMap<u64, (String, u64, String)> {
    let mut result = HashMap::new();
    let Some(text) = path.to_str() else { return result; };
    let Ok(cpath) = CString::new(text) else { return result; };
    unsafe {
        let mut db = std::ptr::null_mut();
        // flags=1 即 SQLITE_OPEN_READONLY；不创建、不修改数据库文件。
        if sqlite3_open_v2(cpath.as_ptr(), &mut db, 1, std::ptr::null()) != 0 {
            if !db.is_null() { sqlite3_close(db); }
            return result;
        }
        let db = Database(db);
        sqlite3_busy_timeout(db.0, 100);
        let mut statement = std::ptr::null_mut();
        if sqlite3_prepare_v2(db.0, c"SELECT TaskId,Name,ResourceSize,SavePath FROM TaskBase".as_ptr(), -1, &mut statement, std::ptr::null_mut()) != 0 {
            return result;
        }
        let statement = Statement(statement);
        while sqlite3_step(statement.0) == 100 {
            let id = sqlite3_column_int64(statement.0, 0) as u64;
            if id == 0 { continue; }
            let name = read_text(statement.0, 1);
            let total = sqlite3_column_int64(statement.0, 2).max(0) as u64;
            let save_path = read_text(statement.0, 3);
            result.insert(id, (name, total, save_path));
        }
    }
    result
}

#[cfg(windows)]
unsafe fn read_text(statement: *mut std::ffi::c_void, column: i32) -> String {
    let bytes = sqlite3_column_bytes(statement, column);
    if !(1..=4096).contains(&bytes) { return String::new(); }
    let ptr = sqlite3_column_text(statement, column);
    if ptr.is_null() { return String::new(); }
    String::from_utf8_lossy(std::slice::from_raw_parts(ptr, bytes as usize)).into_owned()
}

#[cfg(windows)]
#[link(name = "winsqlite3")]
extern "C" {
    fn sqlite3_open_v2(name: *const std::ffi::c_char, db: *mut *mut std::ffi::c_void, flags: i32, vfs: *const std::ffi::c_char) -> i32;
    fn sqlite3_close(db: *mut std::ffi::c_void) -> i32;
    fn sqlite3_busy_timeout(db: *mut std::ffi::c_void, milliseconds: i32) -> i32;
    fn sqlite3_prepare_v2(db: *mut std::ffi::c_void, sql: *const std::ffi::c_char, len: i32, statement: *mut *mut std::ffi::c_void, tail: *mut *const std::ffi::c_char) -> i32;
    fn sqlite3_step(statement: *mut std::ffi::c_void) -> i32;
    fn sqlite3_column_int64(statement: *mut std::ffi::c_void, column: i32) -> i64;
    fn sqlite3_column_text(statement: *mut std::ffi::c_void, column: i32) -> *const u8;
    fn sqlite3_column_bytes(statement: *mut std::ffi::c_void, column: i32) -> i32;
    fn sqlite3_finalize(statement: *mut std::ffi::c_void) -> i32;
}
#[cfg(windows)]
struct Database(*mut std::ffi::c_void);
#[cfg(windows)]
impl Drop for Database { fn drop(&mut self) { unsafe { sqlite3_close(self.0); } } }
#[cfg(windows)]
struct Statement(*mut std::ffi::c_void);
#[cfg(windows)]
impl Drop for Statement { fn drop(&mut self) { unsafe { sqlite3_finalize(self.0); } } }

#[cfg(windows)]
pub mod poller {
    use super::*;
    use std::sync::{Arc, Mutex, atomic::{AtomicBool, AtomicU32, Ordering}};

    pub type Shared = Arc<Mutex<Vec<Download>>>;
    pub fn shared() -> Shared { Arc::new(Mutex::new(Vec::new())) }

    /// 迅雷下载采样器。持有者销毁即停止线程；不阻塞界面线程。
    pub struct Poller {
        enabled: Arc<AtomicBool>,
        stop: Arc<AtomicBool>,
        interval_ms: Arc<AtomicU32>,
        path: Arc<Mutex<String>>,
        worker: Option<std::thread::JoinHandle<()>>,
    }
    impl Poller {
        pub fn store(&self, enabled: bool) { self.enabled.store(enabled, Ordering::Relaxed); if let Some(w) = &self.worker { w.thread().unpark(); } }
        pub fn set_path(&self, path: String) { *self.path.lock().unwrap_or_else(|e| e.into_inner()) = path; if let Some(w) = &self.worker { w.thread().unpark(); } }
        pub fn set_interval(&self, duration: std::time::Duration) { self.interval_ms.store(duration.as_millis().clamp(200, 10_000) as u32, Ordering::Relaxed); }
    }
    impl Drop for Poller {
        fn drop(&mut self) { self.stop.store(true, Ordering::Release); if let Some(w) = &self.worker { w.thread().unpark(); } }
    }

    pub fn spawn(state: Shared, ctx: eframe::egui::Context, enabled: bool, path: String) -> Poller {
        let enabled_flag = Arc::new(AtomicBool::new(enabled));
        let stop = Arc::new(AtomicBool::new(false));
        let interval_ms = Arc::new(AtomicU32::new(1000));
        let path_flag = Arc::new(Mutex::new(path));
        let (e, s, i, p) = (enabled_flag.clone(), stop.clone(), interval_ms.clone(), path_flag.clone());
        let worker = crate::resources::DOWNLOADS.spawn(move || loop {
            if s.load(Ordering::Acquire) || Arc::strong_count(&state) == 1 { break; }
            let active = e.load(Ordering::Relaxed);
            let path = p.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let next = if active { sample(&path) } else { Vec::new() };
            if let Ok(mut current) = state.lock() {
                let changed = current.len() != next.len() || current.iter().zip(&next).any(|(a, b)| {
                    a.task_id != b.task_id || (a.progress - b.progress).abs() > 0.5 || (a.speed - b.speed).abs() > 1024.0 || a.name != b.name
                });
                *current = next;
                if changed { ctx.request_repaint(); }
            }
            let wait = std::time::Duration::from_millis(i.load(Ordering::Relaxed) as u64);
            std::thread::park_timeout(if active { wait } else { std::time::Duration::from_millis(500) });
        });
        Poller { enabled: enabled_flag, stop, interval_ms, path: path_flag, worker }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_speed_file_shape() {
        let json = br#"{"taskId":420679681,"aveSpeed":144410,"maxSpeed":2842902,"progress":42,"speedInfoMap":{"0":{"progress":0,"downloadSpeed":30302,"addSpeed":0,"vipSpeedColor":0},"42":{"progress":42,"downloadSpeed":2300000,"addSpeed":0,"vipSpeedColor":0}}}"#;
        let (progress, speed) = parse_speed_file(json).unwrap();
        assert_eq!(progress, 42.0);
        assert_eq!(speed, 2_300_000.0, "应取速度曲线最后一档，而不是平均速度");
    }

    #[test]
    fn rejects_invalid_speed_files() {
        assert!(parse_speed_file(b"not json").is_none());
        assert!(parse_speed_file(br#"{"progress":101,"aveSpeed":1}"#).is_none());
        assert!(parse_speed_file(br#"{"progress":-1,"aveSpeed":1}"#).is_none());
        assert!(parse_speed_file(br#"{"aveSpeed":1}"#).is_some(), "缺省 progress 视为 0，由调用方过滤");
    }

    #[test]
    fn extracts_task_id_from_speed_filename() {
        assert_eq!(task_id_from_name("TaskInfoEx_420679681.txt"), Some(420679681));
        assert_eq!(task_id_from_name("TaskInfoEx_bad.txt"), None);
        assert_eq!(task_id_from_name("other.txt"), None);
    }

    #[test]
    fn computes_eta_and_readable_values() {
        let d = Download { progress: 50.0, speed: 10_000_000.0, total: 1_000_000_000, received: 500_000_000, ..Default::default() };
        assert_eq!(d.eta_secs(), Some(50.0));
        assert_eq!(d.eta_text(), "50 秒");
        assert_eq!(d.speed_text(), "9.54 MB/s");
        let done = Download { progress: 100.0, speed: 0.0, ..Default::default() };
        assert_eq!(done.eta_secs(), None);
    }

    #[test]
    fn speed_units_format_readably() {
        assert_eq!(human_speed(512.0), "512 B/s");
        assert_eq!(human_speed(2048.0), "2.00 KB/s");
        assert_eq!(human_speed(5.0 * 1024.0 * 1024.0), "5.00 MB/s");
    }
}
