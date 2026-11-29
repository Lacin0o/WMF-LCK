// WMF Control (Windows Mac Fan Control) - MIT License
//! Self-healing watchdog.
//!
//! Runs on its own thread and checks two things every few seconds:
//! * the fan worker thread still completes control cycles (heartbeat), and
//! * the UI thread still processes window messages (`SendMessageTimeout(WM_NULL)`).
//!
//! If either stays stuck for a long time, the program starts a fresh copy of itself
//! (minimized to tray). The new instance terminates this one on startup
//! (`kill_other_instances`), re-discovers the SMC and takes over fan control. This is
//! exactly what previously had to be done by hand in Task Manager.
//! Every restart is written to `%APPDATA%\WMF Control\watchdog.log`.

use crate::tray::WindowCtl;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// Worker without a finished cycle for this long counts as hung.
const WORKER_HUNG_MS: u64 = 90_000;
/// Consecutive failed UI pings (each ~5 s check + up to 5 s timeout) before restart.
const UI_HUNG_CHECKS: u32 = 6;
const CHECK_EVERY: Duration = Duration::from_secs(5);

pub fn spawn(win: Arc<WindowCtl>, demo: bool) {
    if demo {
        return;
    }
    let _ = std::thread::Builder::new().name("watchdog".into()).spawn(move || run(win));
}

fn run(win: Arc<WindowCtl>) {
    // Startup (driver load, SMC key scan, WMI query) can be slow: give it time.
    let mut grace_until = Instant::now() + Duration::from_secs(120);
    let mut last = Instant::now();
    let mut ui_fail = 0u32;
    loop {
        std::thread::sleep(CHECK_EVERY);
        let now = Instant::now();
        let gap = now.duration_since(last);
        last = now;
        // This thread was frozen too -> the whole system was asleep / hibernated.
        // Give everything time to wake up before judging.
        if gap > Duration::from_secs(20) {
            grace_until = now + Duration::from_secs(90);
            ui_fail = 0;
            continue;
        }
        if now < grace_until {
            continue;
        }

        if crate::control::workers_running() > 0 {
            let age = crate::control::heartbeat_age_ms();
            if age > WORKER_HUNG_MS {
                relaunch(&win, &format!("fan worker unresponsive for {} s", age / 1000));
            }
        }

        let h = win.hwnd.load(Ordering::Relaxed);
        if h != 0 {
            if ui_responds(h) {
                ui_fail = 0;
            } else {
                ui_fail += 1;
                if ui_fail >= UI_HUNG_CHECKS {
                    relaunch(&win, "UI thread not responding");
                }
            }
        }
    }
}

#[cfg(windows)]
fn ui_responds(hwnd: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_NULL};
    let mut result: usize = 0;
    unsafe { SendMessageTimeoutW(hwnd as _, WM_NULL, 0, 0, SMTO_ABORTIFHUNG, 5000, &mut result) != 0 }
}

#[cfg(not(windows))]
fn ui_responds(_hwnd: isize) -> bool {
    true
}

fn log(msg: &str) {
    use std::io::Write;
    let dir = crate::config::Config::app_dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("watchdog.log");
    // keep the log small
    if std::fs::metadata(&path).map(|m| m.len() > 256 * 1024).unwrap_or(false) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "[unix {secs}] {msg} -> restarting WMF Control");
    }
}

fn relaunch(win: &WindowCtl, reason: &str) -> ! {
    log(reason);
    let _ = win; // window state is not carried over: the new instance starts in the tray
    if let Ok(exe) = std::env::current_exe() {
        let mut args: Vec<String> = std::env::args()
            .skip(1)
            .filter(|a| !matches!(a.as_str(), "--minimized" | "-minimized" | "/tray" | "--tray"))
            .collect();
        args.push("--minimized".into());
        let _ = std::process::Command::new(exe).args(args).spawn();
    }
    // The new instance terminates this process when it starts. If that somehow
    // does not happen, leave on our own so two instances never fight over the SMC.
    std::thread::sleep(Duration::from_secs(20));
    std::process::exit(3);
}
