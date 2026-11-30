// WMF Control (Windows Mac Fan Control) - MIT License
//! CPU frequency limit through the standard Windows power-management API.
//!
//! Adapted from the CPU Clock Control of WMF Control v1.4.0 (Gleb200, MIT).
//!
//! `PROCFREQMAX` (a hidden setting of the processor subgroup of the active power
//! plan) caps the maximum CPU frequency. It is used as the last line of the
//! thermal protection: when the fans are already at maximum and the chips keep
//! heating up, the CPU clock is lowered step by step.
//!
//! * Every call into `powrprof.dll` runs on one dedicated thread, so neither the
//!   UI nor the fan control can block on the power API.
//! * The original value is restored when the program quits. A small state file
//!   remembers an active limit, so a limit left behind by a crash or a hard kill is
//!   removed on the next start - the CPU never stays capped.
//! * No drivers, no registry edits: only `PowerWriteACValueIndex` /
//!   `PowerWriteDCValueIndex` + `PowerSetActiveScheme`.

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock, mpsc};

/// User settings (stored in config.json).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CpuLimitSettings {
    /// Lower the CPU clock when the hottest chip gets too hot.
    pub thermal_enabled: bool,
    /// Below this temperature the CPU runs without a limit.
    pub start_c: f64,
    /// At this temperature the limit reaches `min_mhz`.
    pub max_c: f64,
    /// Lowest frequency the thermal limit goes down to.
    pub min_mhz: u32,
    /// Executable name (e.g. "game.exe") -> frequency cap in MHz while it is in the foreground.
    pub app_profiles: BTreeMap<String, u32>,
    /// Turbo Boost allowed. Off = the CPU stays at its base clock (much cooler).
    pub turbo_enabled: bool,
}

impl Default for CpuLimitSettings {
    fn default() -> Self {
        // Fans reach maximum at 90 °C; the CPU brake starts shortly before and is
        // fully applied at 95 °C, well below the 100 °C limit of the CPU.
        CpuLimitSettings {
            thermal_enabled: true,
            start_c: 88.0,
            max_c: 95.0,
            min_mhz: 2400,
            app_profiles: BTreeMap::new(),
            turbo_enabled: true,
        }
    }
}

impl CpuLimitSettings {
    /// Repair impossible values (hand-edited config).
    pub fn sanitize(&mut self) {
        if !(60.0..=98.0).contains(&self.start_c) {
            self.start_c = 88.0;
        }
        if !(self.start_c + 1.0..=100.0).contains(&self.max_c) {
            self.max_c = (self.start_c + 7.0).min(100.0);
        }
        if !(800..=5000).contains(&self.min_mhz) {
            self.min_mhz = 2400;
        }
        self.app_profiles.retain(|k, v| !k.trim().is_empty() && (*v == 0 || (800..=6000).contains(v)));
    }
}

// Native GUID layout.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}
const PROCESSOR: Guid = Guid { data1: 0x54533251, data2: 0x82be, data3: 0x4824, data4: [0x96, 0xc1, 0x47, 0xb6, 0x0b, 0x74, 0x0d, 0x00] };
const FREQ_MAX: Guid = Guid { data1: 0x75b0ae3f, data2: 0xbce0, data3: 0x45a7, data4: [0x8c, 0x89, 0xc9, 0x61, 0x1c, 0x25, 0xe1, 0x00] };
/// "Processor performance boost mode" (PERFBOOSTMODE): 0 = disabled, 1+ = Turbo Boost allowed.
const BOOST_MODE: Guid = Guid { data1: 0xbe337238, data2: 0x0d82, data3: 0x4146, data4: [0xa9, 0x60, 0x4f, 0x37, 0x49, 0xd4, 0x70, 0xc7] };

type WriteValue = unsafe extern "system" fn(*mut c_void, *const Guid, *const Guid, *const Guid, u32) -> u32;
type ReadValue = unsafe extern "system" fn(*mut c_void, *const Guid, *const Guid, *const Guid, *mut u32) -> u32;

struct PowerApi {
    _power: libloading::Library,
    _kernel: libloading::Library,
    get: unsafe extern "system" fn(*mut c_void, *mut *mut Guid) -> u32,
    set: unsafe extern "system" fn(*mut c_void, *const Guid) -> u32,
    ac: WriteValue,
    dc: WriteValue,
    read_ac: Option<ReadValue>,
    read_dc: Option<ReadValue>,
    free: unsafe extern "system" fn(*mut c_void) -> *mut c_void,
}

impl PowerApi {
    fn new() -> Result<Self> {
        let power = unsafe { libloading::Library::new("powrprof.dll") }?;
        let kernel = unsafe { libloading::Library::new("kernel32.dll") }?;
        unsafe {
            let get = *power.get(b"PowerGetActiveScheme\0")?;
            let set = *power.get(b"PowerSetActiveScheme\0")?;
            let ac = *power.get(b"PowerWriteACValueIndex\0")?;
            let dc = *power.get(b"PowerWriteDCValueIndex\0")?;
            let read_ac = power.get::<ReadValue>(b"PowerReadACValueIndex\0").ok().map(|s| *s);
            let read_dc = power.get::<ReadValue>(b"PowerReadDCValueIndex\0").ok().map(|s| *s);
            let free = *kernel.get(b"LocalFree\0")?;
            Ok(Self { _power: power, _kernel: kernel, get, set, ac, dc, read_ac, read_dc, free })
        }
    }

    /// GUID of the active power plan.
    fn active(&self) -> Result<Guid> {
        let mut p = std::ptr::null_mut();
        let code = unsafe { (self.get)(std::ptr::null_mut(), &mut p) };
        if code != 0 {
            bail!("PowerGetActiveScheme failed ({code})");
        }
        if p.is_null() {
            bail!("PowerGetActiveScheme returned null");
        }
        let result = unsafe { *p };
        unsafe { (self.free)(p.cast()) };
        Ok(result)
    }

    /// Current AC / DC values of a processor setting.
    fn read_setting(&self, scheme: &Guid, setting: &Guid) -> (u32, u32) {
        let (mut ac, mut dc) = (0u32, 0u32);
        if let Some(read) = self.read_ac {
            unsafe { read(std::ptr::null_mut(), scheme, &PROCESSOR, setting, &mut ac) };
        }
        if let Some(read) = self.read_dc {
            unsafe { read(std::ptr::null_mut(), scheme, &PROCESSOR, setting, &mut dc) };
        }
        (ac, dc)
    }

    fn write_setting(&self, scheme: &Guid, setting: &Guid, ac: u32, dc: u32) -> Result<()> {
        let a = unsafe { (self.ac)(std::ptr::null_mut(), scheme, &PROCESSOR, setting, ac) };
        let d = unsafe { (self.dc)(std::ptr::null_mut(), scheme, &PROCESSOR, setting, dc) };
        if a != 0 || d != 0 {
            bail!("PowerWriteValueIndex failed (AC={a}, DC={d})");
        }
        Ok(())
    }

    /// Current AC / DC values of `PROCFREQMAX` (0 = no limit).
    fn read_values(&self, scheme: &Guid) -> (u32, u32) {
        self.read_setting(scheme, &FREQ_MAX)
    }

    fn write_values(&self, scheme: &Guid, ac: u32, dc: u32) -> Result<()> {
        self.write_setting(scheme, &FREQ_MAX, ac, dc)
    }

    /// Re-activate the plan so the new value takes effect (never switches away
    /// from a plan the user picked in the meantime).
    fn activate(&self, scheme: &Guid) -> Result<()> {
        if self.active()? == *scheme {
            let code = unsafe { (self.set)(std::ptr::null_mut(), scheme) };
            if code != 0 {
                bail!("PowerSetActiveScheme failed ({code})");
            }
        }
        Ok(())
    }
}

/// Status for the UI.
#[derive(Clone, Debug, Default)]
pub struct CpuLimitStatus {
    /// Limit in effect right now (MHz, 0 = none).
    pub applied_mhz: u32,
    /// Limit coming from the temperature (MHz, 0 = none).
    pub thermal_mhz: u32,
    /// Limit coming from the foreground application (MHz, 0 = none).
    pub app_mhz: u32,
    /// Executable in the foreground (only looked up when app profiles exist).
    pub foreground_exe: Option<String>,
    /// Turbo Boost is switched off by this program right now.
    pub turbo_off: bool,
    pub error: Option<String>,
}

static STATUS: OnceLock<Arc<Mutex<CpuLimitStatus>>> = OnceLock::new();

pub fn status() -> CpuLimitStatus {
    let s = STATUS.get_or_init(|| Arc::new(Mutex::new(CpuLimitStatus::default())));
    s.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn set_status(f: impl FnOnce(&mut CpuLimitStatus)) {
    let s = STATUS.get_or_init(|| Arc::new(Mutex::new(CpuLimitStatus::default())));
    f(&mut s.lock().unwrap_or_else(|e| e.into_inner()));
}

/// The ramp starts here just above `start_c`. Higher than any Intel Mac turbo
/// clock, so crossing `start_c` causes no sudden drop.
const RAMP_TOP_MHZ: f64 = 4800.0;

/// Linear ramp: <= start_c -> no limit, >= max_c -> min_mhz.
pub fn thermal_limit(temp: Option<f64>, s: &CpuLimitSettings) -> Result<u32> {
    if !s.thermal_enabled {
        return Ok(0);
    }
    if !s.start_c.is_finite() || !s.max_c.is_finite() || s.start_c >= s.max_c || !(800..=5000).contains(&s.min_mhz) {
        bail!("Invalid CPU limit settings");
    }
    let t = temp.filter(|v| v.is_finite() && (10.0..=125.0).contains(v)).ok_or_else(|| anyhow!("temperature unavailable"))?;
    if t <= s.start_c {
        return Ok(0);
    }
    let ratio = ((t - s.start_c) / (s.max_c - s.start_c)).clamp(0.0, 1.0);
    let limit = s.min_mhz as f64 + (RAMP_TOP_MHZ - s.min_mhz as f64) * (1.0 - ratio);
    // round to 100 MHz so tiny temperature changes don't rewrite the plan every second
    Ok(((limit / 100.0).round() * 100.0).clamp(s.min_mhz as f64, RAMP_TOP_MHZ) as u32)
}

/// Combine two limits: 0 = none, the lower limit wins.
pub fn combine(a: u32, b: u32) -> u32 {
    match (a, b) {
        (0, x) | (x, 0) => x,
        (x, y) => x.min(y),
    }
}

/// Limit configured for the given foreground executable (0 = none).
pub fn app_limit(profiles: &BTreeMap<String, u32>, exe: Option<&str>) -> u32 {
    let Some(exe) = exe else { return 0 };
    profiles.iter().filter(|(name, _)| name.trim().eq_ignore_ascii_case(exe)).map(|(_, &mhz)| mhz).fold(0, combine)
}

/// File name of the executable that owns the foreground window.
#[cfg(windows)]
fn foreground_exe() -> Option<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return None;
        }
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = None;
        let mut ok = Process32FirstW(snap, &mut entry);
        while ok != 0 {
            if entry.th32ProcessID == pid {
                let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
                found = Some(String::from_utf16_lossy(&entry.szExeFile[..len]));
                break;
            }
            ok = Process32NextW(snap, &mut entry);
        }
        CloseHandle(snap);
        found
    }
}

#[cfg(not(windows))]
fn foreground_exe() -> Option<String> {
    None
}

// ---- crash recovery -------------------------------------------------------

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct ClockState {
    /// A limit written by this program may still be active.
    dirty: bool,
    /// Values that were active before it was touched.
    saved_ac: u32,
    saved_dc: u32,
    /// Turbo Boost switched off by this program may still be off.
    boost_dirty: bool,
    saved_boost_ac: u32,
    saved_boost_dc: u32,
}

fn state_path() -> std::path::PathBuf {
    crate::config::Config::app_dir().join("cpu-limit-state.json")
}

fn read_state() -> ClockState {
    std::fs::read_to_string(state_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn write_state(state: &ClockState) {
    let path = state_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(s) = serde_json::to_string_pretty(state) {
        let _ = std::fs::write(path, s);
    }
}

// ---- worker ---------------------------------------------------------------

enum Message {
    Update { temp: Option<f64>, settings: CpuLimitSettings },
    Restore(mpsc::Sender<Result<()>>),
}

static WORKER: OnceLock<mpsc::Sender<Message>> = OnceLock::new();

fn worker() -> &'static mpsc::Sender<Message> {
    WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Message>();
        std::thread::Builder::new()
            .name("cpu-limit".into())
            .spawn(move || {
                let mut api: Option<PowerApi> = None;
                // (plan, original AC, original DC) of every plan that was touched
                let mut touched: Vec<(Guid, u32, u32)> = Vec::new();
                let mut applied: Option<(Guid, u32)> = None;
                let mut recovered = false;
                // (plan, original AC, original DC) of the boost mode of every plan touched
                let mut boost_touched: Vec<(Guid, u32, u32)> = Vec::new();
                let mut boost_off: Option<Guid> = None;
                // in-memory copy of the crash-recovery state file
                let mut st = ClockState::default();

                while let Ok(msg) = rx.recv() {
                    match msg {
                        Message::Update { temp, settings } => {
                            let profiles_active = settings.app_profiles.values().any(|&v| v != 0);
                            let exe = if profiles_active { foreground_exe() } else { None };
                            let thermal = thermal_limit(temp, &settings);
                            let config_error = thermal.as_ref().err().map(|e| format!("{e:#}"));
                            let app = app_limit(&settings.app_profiles, exe.as_deref());
                            // a lost sensor must never silently remove an active cap
                            let keep = applied.map_or(0, |x| x.1);
                            let thermal_mhz = thermal.unwrap_or(keep);
                            let desired = combine(thermal_mhz, app);

                            let result: Result<()> = (|| {
                                if api.is_none() {
                                    api = Some(PowerApi::new()?);
                                }
                                let Some(power) = api.as_ref() else { bail!("power API unavailable") };
                                if !recovered {
                                    recovered = true;
                                    // undo a limit left behind by a crashed / killed run
                                    let state = read_state();
                                    if state.dirty || state.boost_dirty {
                                        let scheme = power.active()?;
                                        if state.dirty {
                                            power.write_values(&scheme, state.saved_ac, state.saved_dc)?;
                                            crate::log::warn("CPU limit left by a previous run was removed");
                                        }
                                        if state.boost_dirty {
                                            power.write_setting(&scheme, &BOOST_MODE, state.saved_boost_ac, state.saved_boost_dc)?;
                                            crate::log::warn("Turbo Boost switched off by a previous run was restored");
                                        }
                                        power.activate(&scheme)?;
                                        write_state(&ClockState::default());
                                    }
                                }

                                // ---- Turbo Boost on / off ----
                                if !settings.turbo_enabled {
                                    let scheme = power.active()?;
                                    if boost_off != Some(scheme) {
                                        if !boost_touched.iter().any(|(g, _, _)| *g == scheme) {
                                            let (a, d) = power.read_setting(&scheme, &BOOST_MODE);
                                            boost_touched.push((scheme, a, d));
                                            st.boost_dirty = true;
                                            st.saved_boost_ac = a;
                                            st.saved_boost_dc = d;
                                            write_state(&st);
                                        }
                                        power.write_setting(&scheme, &BOOST_MODE, 0, 0)?;
                                        power.activate(&scheme)?;
                                        boost_off = Some(scheme);
                                        crate::log::warn("Turbo Boost switched off");
                                    }
                                } else if boost_off.is_some() {
                                    for (g, a, d) in boost_touched.drain(..) {
                                        power.write_setting(&g, &BOOST_MODE, a, d)?;
                                        power.activate(&g)?;
                                    }
                                    boost_off = None;
                                    st.boost_dirty = false;
                                    write_state(&st);
                                    crate::log::info("Turbo Boost allowed again");
                                }
                                if desired == 0 && touched.is_empty() {
                                    return Ok(());
                                }
                                let scheme = power.active()?;
                                if !touched.iter().any(|(g, _, _)| *g == scheme) {
                                    let (orig_ac, orig_dc) = power.read_values(&scheme);
                                    touched.push((scheme, orig_ac, orig_dc));
                                    st.dirty = true;
                                    st.saved_ac = orig_ac;
                                    st.saved_dc = orig_dc;
                                    write_state(&st);
                                }
                                if applied != Some((scheme, desired)) {
                                    // 0 = give the original value back
                                    let (ac, dc) = if desired == 0 {
                                        touched.iter().find(|(g, _, _)| *g == scheme).map(|t| (t.1, t.2)).unwrap_or((0, 0))
                                    } else {
                                        (desired, desired)
                                    };
                                    power.write_values(&scheme, ac, dc)?;
                                    power.activate(&scheme)?;
                                    let before = applied.map_or(0, |x| x.1);
                                    applied = Some((scheme, desired));
                                    if (before == 0) != (desired == 0) {
                                        if desired == 0 {
                                            crate::log::info("CPU limit removed");
                                        } else {
                                            crate::log::warn(format!(
                                                "CPU limited to {desired} MHz ({:.0} °C{})",
                                                temp.unwrap_or(0.0),
                                                exe.as_deref().map(|e| format!(", {e}")).unwrap_or_default()
                                            ));
                                        }
                                    }
                                }
                                Ok(())
                            })();

                            set_status(|s| {
                                s.applied_mhz = applied.map_or(0, |x| x.1);
                                s.thermal_mhz = thermal_mhz;
                                s.app_mhz = app;
                                s.foreground_exe = exe;
                                s.turbo_off = boost_off.is_some();
                                s.error = result.err().map(|e| format!("{e:#}")).or(config_error);
                            });
                        }
                        Message::Restore(reply) => {
                            let mut errors = Vec::new();
                            if let Some(power) = &api {
                                for (scheme, orig_ac, orig_dc) in touched.drain(..) {
                                    if let Err(e) = power.write_values(&scheme, orig_ac, orig_dc).and_then(|_| power.activate(&scheme)) {
                                        errors.push(format!("{e:#}"));
                                    }
                                }
                                for (scheme, a, d) in boost_touched.drain(..) {
                                    if let Err(e) = power.write_setting(&scheme, &BOOST_MODE, a, d).and_then(|_| power.activate(&scheme)) {
                                        errors.push(format!("{e:#}"));
                                    }
                                }
                            }
                            if errors.is_empty() {
                                applied = None;
                                boost_off = None;
                                st = ClockState::default();
                                write_state(&st);
                                set_status(|s| {
                                    s.applied_mhz = 0;
                                    s.thermal_mhz = 0;
                                    s.app_mhz = 0;
                                    s.turbo_off = false;
                                });
                            }
                            let _ = reply.send(if errors.is_empty() { Ok(()) } else { Err(anyhow!(errors.join("; "))) });
                        }
                    }
                }
            })
            .expect("spawn CPU limit thread");
        tx
    })
}

/// Queue an update (non-blocking). `temp` = hottest chip temperature.
pub fn update(temp: Option<f64>, settings: CpuLimitSettings) {
    let _ = worker().send(Message::Update { temp, settings });
}

/// Give every touched power plan its original value back (waits up to 3 s).
pub fn restore() {
    let Some(tx) = WORKER.get() else { return };
    let (reply, rx) = mpsc::channel();
    if tx.send(Message::Restore(reply)).is_ok() {
        match rx.recv_timeout(std::time::Duration::from_secs(3)) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => crate::log::error(format!("Could not restore the CPU limit: {e:#}")),
            Err(_) => crate::log::error("Restoring the CPU limit timed out"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thermal_ramp() {
        let s = CpuLimitSettings::default();
        assert_eq!(thermal_limit(Some(70.0), &s).unwrap(), 0);
        assert_eq!(thermal_limit(Some(88.0), &s).unwrap(), 0);
        // just above the start: barely limited (no sudden drop)
        assert!(thermal_limit(Some(88.5), &s).unwrap() >= 4600);
        assert_eq!(thermal_limit(Some(95.0), &s).unwrap(), 2400);
        assert_eq!(thermal_limit(Some(99.0), &s).unwrap(), 2400);
        let mid = thermal_limit(Some(91.5), &s).unwrap();
        assert_eq!(mid, 3600);
        assert!(thermal_limit(None, &s).is_err());
        let mut off = s.clone();
        off.thermal_enabled = false;
        assert_eq!(thermal_limit(Some(99.0), &off).unwrap(), 0);
    }

    #[test]
    fn app_profiles_and_combine() {
        let mut p = BTreeMap::new();
        p.insert("Game.exe".to_string(), 2500);
        assert_eq!(app_limit(&p, Some("game.exe")), 2500);
        assert_eq!(app_limit(&p, Some("other.exe")), 0);
        assert_eq!(combine(0, 2500), 2500);
        assert_eq!(combine(3000, 2500), 2500);
        assert_eq!(combine(0, 0), 0);
    }

    #[test]
    fn sanitize_repairs() {
        let mut s = CpuLimitSettings { start_c: 200.0, max_c: 10.0, min_mhz: 5, ..Default::default() };
        s.app_profiles.insert(" ".into(), 2000);
        s.sanitize();
        assert_eq!(s.start_c, 88.0);
        assert_eq!(s.max_c, 95.0);
        assert_eq!(s.min_mhz, 2400);
        assert!(s.app_profiles.is_empty());
    }
}
