//! WMF Control - Windows Mac Fan Control
//! Fan control and sensor monitor for Intel Macs running Windows (Boot Camp).
//! License: MIT

#![windows_subsystem = "windows"]

mod app;

pub const APP_NAME: &str = "WMF Control";
pub const APP_FULL_NAME: &str = "LCK Edition";
pub const REPO_URL: &str = "https://github.com/Lacin0o/WMF-LCK";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
mod config;
mod control;
mod cpufreq;
mod cpupower;
mod i18n;
mod io;
mod log;
mod predictive;
mod rapl;
mod sensors;
mod shmem;
mod sim;
mod smc;
mod theme;
mod tray;
mod watchdog;

use eframe::egui;

/// Quit requests between instances (a named Windows event).
mod handover {
    #[cfg(windows)]
    fn event_name() -> Vec<u16> {
        "Local\\WMFControl.QuitRequest".encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Signal running instances to quit.
    #[cfg(windows)]
    pub fn request_quit() {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{EVENT_MODIFY_STATE, OpenEventW, SetEvent};
        let name = event_name();
        unsafe {
            let h = OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr());
            if !h.is_null() {
                SetEvent(h);
                CloseHandle(h);
            }
        }
    }

    /// Wait (on a background thread) for a quit request from a newer instance.
    /// The tray timer then quits cleanly on the UI thread; if that does not happen
    /// within 4 s, this thread restores the CPU limit and exits itself.
    #[cfg(windows)]
    pub fn listen() {
        use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, ResetEvent, WaitForSingleObject};
        let name = event_name();
        let h = unsafe { CreateEventW(std::ptr::null(), 1, 0, name.as_ptr()) };
        if h.is_null() {
            return;
        }
        unsafe { ResetEvent(h) };
        let raw = h as usize;
        let _ = std::thread::Builder::new().name("quit-listener".into()).spawn(move || {
            let h = raw as windows_sys::Win32::Foundation::HANDLE;
            if unsafe { WaitForSingleObject(h, INFINITE) } == 0 {
                crate::log::info("Another instance asked this one to quit");
                crate::tray::QUIT_REQUESTED.store(true, std::sync::atomic::Ordering::Relaxed);
                std::thread::sleep(std::time::Duration::from_secs(4));
                crate::cpupower::restore();
                std::process::exit(0);
            }
        });
    }

    #[cfg(not(windows))]
    pub fn request_quit() {}
    #[cfg(not(windows))]
    pub fn listen() {}
}

/// Process ids of other running copies of this program.
#[cfg(windows)]
fn other_instance_pids() -> Vec<u32> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;

    // Match our own file name (the exe may have been renamed), plus the default name.
    let own_name = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()))
        .unwrap_or_else(|| "wmf-control.exe".into());

    let mut pids = Vec::new();
    unsafe {
        let current_pid = GetCurrentProcessId();
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            return pids;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                if entry.th32ProcessID != current_pid {
                    let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
                    let name = String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase();
                    if name == own_name || name == "wmf-control.exe" {
                        pids.push(entry.th32ProcessID);
                    }
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    pids
}

#[cfg(windows)]
fn other_instance_running() -> bool {
    !other_instance_pids().is_empty()
}

#[cfg(not(windows))]
fn other_instance_running() -> bool {
    false
}

/// Terminate other running copies (a new start replaces the old one). Returns how many.
#[cfg(windows)]
fn kill_other_instances() -> usize {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    let mut n = 0;
    for pid in other_instance_pids() {
        unsafe {
            let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !h.is_null() {
                if TerminateProcess(h, 0) != 0 {
                    n += 1;
                }
                CloseHandle(h);
            }
        }
    }
    n
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let diagnostic = args.iter().any(|a| a == "--dump" || a == "--selftest" || a == "--register-autostart");

    // Diagnostic runs must never kill the running controller: terminating it would
    // leave the fans stuck at a fixed forced speed with nobody controlling them.
    if diagnostic {
        if args.iter().any(|a| a == "--register-autostart") {
            let _ = app::set_autostart(true);
            return Ok(());
        }
        if other_instance_running() {
            let name = if args.iter().any(|a| a == "--dump") { "smc-dump.txt" } else { "selftest.txt" };
            let out = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join(name)))
                .unwrap_or_else(|| name.into());
            let _ = std::fs::write(out, "WMF Control is running. Quit it first (tray icon -> Quit), then run this again.\n");
            return Ok(());
        }
    }

    // Graceful handover: ask a running instance to quit by itself (it gives the fans
    // back to the SMC, removes the CPU limit and its tray icon), terminate it only
    // if it does not manage that within 6 seconds.
    if other_instance_running() {
        handover::request_quit();
        for _ in 0..60 {
            if !other_instance_running() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    #[cfg(windows)]
    let killed = kill_other_instances();
    #[cfg(not(windows))]
    let killed = 0usize;
    log::install_panic_hook();
    handover::listen();
    // logs from older builds of this patch
    let _ = std::fs::remove_file(config::Config::app_dir().join("watchdog.log"));
    log::info(format!("=== {APP_NAME} v{VERSION} started (args: {:?}) ===", &args[1..]));
    if killed > 0 {
        log::info(format!("Replaced {killed} previously running instance(s)"));
    }

    let demo = args.iter().any(|a| a == "--demo");
    let no_mmio = args.iter().any(|a| a == "--no-mmio");
    let start_minimized_arg = args.iter().any(|a| a == "--minimized" || a == "-minimized" || a == "/tray" || a == "--tray");
    let cfg = config::Config::load();
    i18n::init(cfg.language);
    theme::set_accent(cfg.accent);
    let show_arg = args.iter().any(|a| a == "--show");
    let start_minimized = !show_arg && (start_minimized_arg || cfg.start_minimized);

    if args.iter().any(|a| a == "--selftest") {
        selftest(demo, no_mmio);
        return Ok(());
    }
    if args.iter().any(|a| a == "--dump") {
        dump(demo, no_mmio);
        return Ok(());
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(format!("{APP_NAME} — {APP_FULL_NAME}"))
            .with_inner_size([1120.0, 780.0])
            .with_min_inner_size([920.0, 640.0])
            .with_visible(!start_minimized)
            .with_active(!start_minimized)
            .with_icon(std::sync::Arc::new(egui::IconData { rgba: tray::icon_rgba(64), width: 64, height: 64 })),
        // wgpu (DirectX 12 / Vulkan) instead of OpenGL: it recreates the window surface
        // when it gets lost (sleep, display off, GPU switch). With OpenGL the window
        // could stay white after being hidden in the tray for a while.
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: {
            let mut o = eframe::WgpuConfiguration::default();
            if let eframe::egui_wgpu::WgpuSetup::CreateNew(c) = &mut o.wgpu_setup {
                // draw on the integrated GPU when possible: don't wake up the dGPU (gmux)
                c.power_preference = eframe::wgpu::PowerPreference::LowPower;
            }
            o
        },
        ..Default::default()
    };
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        eframe::run_native(
            "WMF Control",
            options,
            Box::new(move |cc| Ok(Box::new(app::App::new(cc, demo, no_mmio, start_minimized)))),
        )
    }));
    match run {
        Ok(result) => result,
        Err(_) => {
            tray::remove_icon();
            // The window crashed (the panic hook logged why) - typically the graphics
            // device was lost during sleep. The fans and the CPU limits were already
            // handed back while unwinding; start a fresh copy in the same window state.
            if !demo && restart_after_crash_allowed() {
                let visible = tray::WINDOW_HIDDEN.get().is_some_and(|h| !h.load(std::sync::atomic::Ordering::Relaxed));
                log::warn("The window crashed - restarting WMF Control");
                watchdog::spawn_new_instance(visible, false);
            } else if !demo {
                log::error("The window crashed again within 2 minutes - not restarting");
            }
            std::process::exit(4);
        }
    }
}

/// At most one automatic restart after a crash per 2 minutes (no restart loops).
fn restart_after_crash_allowed() -> bool {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let file = config::Config::app_dir().join("last-crash-restart.txt");
    let last = std::fs::read_to_string(&file).ok().and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0);
    if now.saturating_sub(last) < 120 {
        return false;
    }
    let _ = std::fs::write(&file, now.to_string());
    true
}

pub fn open_smc(demo: bool, no_mmio: bool) -> anyhow::Result<smc::Smc> {
    if demo {
        return Ok(smc::Smc::simulated());
    }
    let io = io::open_any()?;
    smc::Smc::open(io, !no_mmio)
}

/// `wmf-control.exe --selftest` – raise fan 0 minimum by 300 RPM, read back, restore.
fn selftest(demo: bool, no_mmio: bool) {
    let out = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("selftest.txt")))
        .unwrap_or_else(|| "selftest.txt".into());
    let mut log = String::new();
    match open_smc(demo, no_mmio) {
        Err(e) => log += &format!("open error: {e:#}\n"),
        Ok(mut s) => {
            let k = smc::key("F0Mn");
            let orig = s.read_f64(&k).unwrap_or(0.0);
            log += &format!("F0Mn original = {orig}\n");
            let want = orig + 300.0;
            log += &format!("write {want}: {:?}\n", s.write_f64(&k, want).err().map(|e| e.to_string()));
            std::thread::sleep(std::time::Duration::from_millis(300));
            log += &format!("read back = {:?}\n", s.read_f64(&k));
            log += &format!("restore {orig}: {:?}\n", s.write_f64(&k, orig).err().map(|e| e.to_string()));
            log += &format!("final = {:?}\n", s.read_f64(&k));

            // forced mode: target = max (no loss of cooling), then back to auto
            let (md, tg, mx) = (smc::key("F0Md"), smc::key("F0Tg"), smc::key("F0Mx"));
            let max = s.read_f64(&mx).unwrap_or(0.0);
            log += &format!("Md before = {:?}, Tg before = {:?}, max = {max}\n", s.read_f64(&md), s.read_f64(&tg));
            log += &format!("write Md=1: {:?}\n", s.write_f64(&md, 1.0).err().map(|e| e.to_string()));
            log += &format!("write Tg={max}: {:?}\n", s.write_f64(&tg, max).err().map(|e| e.to_string()));
            std::thread::sleep(std::time::Duration::from_millis(500));
            log += &format!("Md = {:?}, Tg = {:?}, Ac = {:?}\n", s.read_f64(&md), s.read_f64(&tg), s.read_f64(&smc::key("F0Ac")));
            log += &format!("write Md=0: {:?}\n", s.write_f64(&md, 0.0).err().map(|e| e.to_string()));
            std::thread::sleep(std::time::Duration::from_millis(500));
            log += &format!("Md after = {:?}, Tg after = {:?}\n", s.read_f64(&md), s.read_f64(&tg));
        }
    }
    let _ = std::fs::write(out, log);
}

/// `wmf-control.exe --dump` – print every SMC key to a text file next to the exe (diagnostics).
fn dump(demo: bool, no_mmio: bool) {
    let out = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("smc-dump.txt")))
        .unwrap_or_else(|| "smc-dump.txt".into());
    let text = match open_smc(demo, no_mmio) {
        Err(e) => format!("error: {e:#}\n"),
        Ok(mut s) => {
            let mut t = format!("transport: {}\n", s.transport_name());
            for k in s.all_keys() {
                let ks = smc::key_str(&k);
                match s.read_raw(&k) {
                    Ok((info, data)) => {
                        let hex: Vec<String> = data.iter().map(|b| format!("{b:02x}")).collect();
                        let v = smc::decode(&info, &data).map(|v| format!("{v:.3}")).unwrap_or_default();
                        t += &format!("{ks}  [{}] len={} {:<24} {v}\n", info.type_str(), info.len, hex.join(" "));
                    }
                    Err(e) => t += &format!("{ks}  <{e}>\n"),
                }
            }
            t
        }
    };
    let _ = std::fs::write(&out, text);
}
