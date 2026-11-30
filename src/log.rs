// WMF Control (Windows Mac Fan Control) - MIT License
//! Small size-capped log file: `%APPDATA%\WMF Control\wmf-control.log`.
//!
//! * When the file reaches 4 MB it is renamed to `wmf-control.log.1` (the previous
//!   `.1` is deleted), so the logs never take more than ~8 MB in total.
//! * Repeating problems (e.g. the same SMC error every cycle) are throttled: logged
//!   at most once per minute, with the number of suppressed repeats.
//! * Panics are written to the log as well.

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
const THROTTLE: Duration = Duration::from_secs(60);

#[derive(Default)]
struct State {
    /// key -> (last time written, repeats suppressed since then)
    throttle: HashMap<String, (Option<Instant>, u32)>,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();

fn state() -> &'static Mutex<State> {
    STATE.get_or_init(|| Mutex::new(State::default()))
}

pub fn path() -> PathBuf {
    crate::config::Config::app_dir().join("wmf-control.log")
}

pub fn info(msg: impl AsRef<str>) {
    write("INFO ", msg.as_ref());
}

pub fn warn(msg: impl AsRef<str>) {
    write("WARN ", msg.as_ref());
}

pub fn error(msg: impl AsRef<str>) {
    write("ERROR", msg.as_ref());
}

/// Log a warning, but the same `key` at most once per minute.
pub fn warn_throttled(key: &str, msg: impl AsRef<str>) {
    let suppressed = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        // keep the map from growing without bound
        if st.throttle.len() > 500 && !st.throttle.contains_key(key) {
            st.throttle.clear();
        }
        let entry = st.throttle.entry(key.to_string()).or_insert((None, 0));
        if let Some(last) = entry.0 {
            if now.duration_since(last) < THROTTLE {
                entry.1 += 1;
                return;
            }
        }
        let c = entry.1;
        entry.0 = Some(now);
        entry.1 = 0;
        c
    };
    if suppressed > 0 {
        write("WARN ", &format!("{} (repeated {suppressed}x in the last minute)", msg.as_ref()));
    } else {
        write("WARN ", msg.as_ref());
    }
}

/// Write panics into the log (the program has no console).
pub fn install_panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current().name().unwrap_or("?").to_string();
        write_line("PANIC", &format!("thread '{thread}': {info}"), true);
        default(info);
    }));
}

fn write(level: &str, msg: &str) {
    write_line(level, msg, false);
}

static FILE_LOCK: Mutex<()> = Mutex::new(());

fn write_line(level: &str, msg: &str, from_panic: bool) {
    // A panic while this thread holds the lock must not deadlock the hook.
    let _guard = if from_panic {
        match FILE_LOCK.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        }
    } else {
        FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    };
    let p = path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if std::fs::metadata(&p).map(|m| m.len() >= MAX_FILE_BYTES).unwrap_or(false) {
        let old = p.with_extension("log.1");
        let _ = std::fs::remove_file(&old);
        let _ = std::fs::rename(&p, &old);
    }
    let one_line = msg.replace("\r\n", " | ").replace('\n', " | ");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "{} [{level}] {one_line}", timestamp());
    }
}

fn timestamp() -> String {
    #[cfg(windows)]
    unsafe {
        let mut st: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut st);
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
        )
    }
    #[cfg(not(windows))]
    {
        let s = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        format!("unix {s}")
    }
}
