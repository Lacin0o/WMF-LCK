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
    /// Lower the CPU power when the hottest chip gets too hot.
    pub thermal_enabled: bool,
    /// Below this temperature the CPU runs without a thermal limit.
    pub start_c: f64,
    /// At this temperature the limit reaches `thermal_min_w`.
    pub max_c: f64,
    /// Power the thermal limit allows at `start_c` (W).
    pub thermal_start_w: u32,
    /// Power the thermal limit allows at `max_c` and above (W).
    pub thermal_min_w: u32,
    /// Without access to the power register: lowest clock of the fallback
    /// (Turbo off at `start_c`, then down to this clock at `max_c`).
    pub min_mhz: u32,
    /// Executable name (e.g. "game.exe") -> power limit in W while it is in the foreground.
    pub app_watts: BTreeMap<String, u32>,
    /// Turbo Boost allowed. Off = the CPU stays at its base clock (much cooler).
    pub turbo_enabled: bool,
    /// CPU package power limit in W on AC power (0 = no limit).
    pub power_w: u32,
    /// Power limit on battery: None = same as on AC power, Some(0) = no limit.
    pub battery_power_w: Option<u32>,
}

impl Default for CpuLimitSettings {
    fn default() -> Self {
        // Fans reach maximum at 90 °C; the CPU brake starts shortly before and is
        // fully applied at 95 °C, well below the 100 °C limit of the CPU.
        CpuLimitSettings {
            thermal_enabled: true,
            start_c: 88.0,
            max_c: 95.0,
            thermal_start_w: 45,
            thermal_min_w: 15,
            min_mhz: 2000,
            app_watts: BTreeMap::new(),
            turbo_enabled: true,
            power_w: 0,
            battery_power_w: Some(15),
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
            self.min_mhz = 2000;
        }
        let ok_w = |w: u32| w == 0 || (crate::rapl::MIN_W..=250).contains(&w);
        if !ok_w(self.power_w) {
            self.power_w = 0;
        }
        if self.battery_power_w.is_some_and(|w| !ok_w(w)) {
            self.battery_power_w = Some(15);
        }
        if !(crate::rapl::MIN_W..=100).contains(&self.thermal_start_w) {
            self.thermal_start_w = 45;
        }
        if !(crate::rapl::MIN_W..=self.thermal_start_w).contains(&self.thermal_min_w) {
            self.thermal_min_w = 15.min(self.thermal_start_w);
        }
        self.app_watts.retain(|k, v| !k.trim().is_empty() && (crate::rapl::MIN_W..=250).contains(v));
    }

    /// Power limit chosen by the user for the current power source (W, 0 = none).
    pub fn user_power_w(&self, on_battery: bool) -> u32 {
        if on_battery { self.battery_power_w.unwrap_or(self.power_w) } else { self.power_w }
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
    /// Clock limit in effect right now (MHz, 0 = none) - only without the power register.
    pub applied_mhz: u32,
    /// The thermal limit is active.
    pub thermal_active: bool,
    /// Power allowed by the thermal limit (W, 0 = none).
    pub thermal_w: u32,
    /// Clock allowed by the thermal limit without the power register (MHz, 0 = none).
    pub thermal_mhz: u32,
    /// Power limit of the foreground application (W, 0 = none).
    pub app_w: u32,
    /// Power limit chosen by the user for the current power source (W, 0 = none).
    pub user_w: u32,
    /// The power register works: limits are applied in watts.
    pub power_ok: bool,
    /// CPU package power limit (`applied_w` = the combined limit in effect).
    pub power: crate::rapl::PowerStatus,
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

/// The thermal limit switches off below `start_c - THERMAL_HYST_C`.
pub const THERMAL_HYST_C: f64 = 4.0;

/// Position on the thermal ramp with hysteresis: None = inactive, Some(0..1) =
/// from `start_c` (0) to `max_c` (1). Active from `start_c` until the temperature
/// falls below `start_c - THERMAL_HYST_C`.
pub fn thermal_ramp(temp: Option<f64>, s: &CpuLimitSettings, was_active: bool) -> Result<Option<f64>> {
    if !s.thermal_enabled {
        return Ok(None);
    }
    if !s.start_c.is_finite() || !s.max_c.is_finite() || s.start_c >= s.max_c {
        bail!("Invalid CPU limit settings");
    }
    let t = temp.filter(|v| v.is_finite() && (10.0..=125.0).contains(v)).ok_or_else(|| anyhow!("temperature unavailable"))?;
    let active = if was_active { t >= s.start_c - THERMAL_HYST_C } else { t >= s.start_c };
    Ok(active.then(|| ((t - s.start_c) / (s.max_c - s.start_c)).clamp(0.0, 1.0)))
}

/// Power allowed by the thermal limit at a ramp position (W): `thermal_start_w`
/// at `start_c` down to `thermal_min_w` at `max_c`.
pub fn thermal_watts(ratio: f64, s: &CpuLimitSettings) -> u32 {
    let (hi, lo) = (s.thermal_start_w as f64, s.thermal_min_w.min(s.thermal_start_w) as f64);
    (hi - (hi - lo) * ratio).round().max(crate::rapl::MIN_W as f64) as u32
}

/// Fallback without the power register: clock cap at a ramp position (MHz).
/// Under Boot Camp Windows can only switch the turbo range on or off, so this
/// starts at the base clock (= Turbo off) and goes down to `min_mhz`.
pub fn thermal_mhz(ratio: f64, s: &CpuLimitSettings, base_mhz: u32) -> u32 {
    let top = base_mhz.max(800) as f64;
    let min = (s.min_mhz as f64).clamp(800.0, top);
    let limit = min + (top - min) * (1.0 - ratio);
    // round to 100 MHz so tiny temperature changes don't rewrite the plan every second
    ((limit / 100.0).round() * 100.0).clamp(min, top) as u32
}

/// The installed CPU: name, base clock and maximum turbo clock (MHz).
#[derive(Clone, Debug)]
pub struct CpuInfo {
    pub name: String,
    pub base_mhz: u32,
    pub turbo_mhz: u32,
}

/// Base / maximum turbo clock of the CPUs used in Intel Macs (MHz).
fn known_clocks(name: &str) -> Option<(u32, u32)> {
    const TABLE: &[(&str, u32, u32)] = &[
        ("i9-9980HK", 2400, 5000),
        ("i9-9880H", 2300, 4800),
        ("i7-9750H", 2600, 4500),
        ("i9-8950HK", 2900, 4800),
        ("i7-8850H", 2600, 4300),
        ("i7-8750H", 2200, 4100),
        ("i7-8569U", 2800, 4700),
        ("i7-8559U", 2700, 4500),
        ("i5-8279U", 2400, 4100),
        ("i5-8259U", 2300, 3800),
        ("i5-8257U", 1400, 3900),
        ("i5-8210Y", 1600, 3600),
        ("i7-1068NG7", 2300, 4100),
        ("i5-1038NG7", 2000, 3800),
        ("i5-1030NG7", 1100, 3500),
        ("i3-1000NG4", 1100, 3200),
        ("i9-10910", 3600, 5000),
        ("i7-10700K", 3800, 5100),
        ("i5-10600", 3300, 4800),
        ("i5-10500", 3100, 4500),
        ("i9-9900K", 3600, 5000),
        ("i7-8700B", 3200, 4600),
        ("i5-8500B", 3000, 4100),
        ("i3-8100B", 3600, 3600),
        ("W-2140B", 3200, 4200),
        ("W-2150B", 3000, 4500),
        ("W-2170B", 2500, 4300),
        ("W-2191B", 2300, 4300),
    ];
    TABLE.iter().find(|(m, _, _)| name.contains(m)).map(|(_, b, t)| (*b, *t))
}

/// Name of the CPU from the registry plus its clocks (falls back to 2.0 / 5.0 GHz).
pub fn cpu_info() -> CpuInfo {
    static INFO: OnceLock<CpuInfo> = OnceLock::new();
    INFO.get_or_init(|| {
        let name = cpu_name().unwrap_or_default();
        let (base_mhz, turbo_mhz) = known_clocks(&name).unwrap_or((2000, 5000));
        CpuInfo { name, base_mhz, turbo_mhz }
    })
    .clone()
}

#[cfg(windows)]
fn cpu_name() -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let key = wide("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0");
    let val = wide("ProcessorNameString");
    let mut buf = [0u16; 128];
    let mut size: u32 = (buf.len() * 2) as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            val.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut c_void,
            &mut size,
        )
    };
    if rc != 0 {
        return None;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    // "Intel(R) Core(TM) i9-9980HK CPU @ 2.40GHz" -> "Intel Core i9-9980HK"
    let raw = String::from_utf16_lossy(&buf[..n]);
    let clean = raw.replace("(R)", "").replace("(TM)", "");
    let clean = clean.split(" CPU").next().unwrap_or(&clean);
    Some(clean.split_whitespace().collect::<Vec<_>>().join(" "))
}

#[cfg(not(windows))]
fn cpu_name() -> Option<String> {
    None
}

/// Combine two limits: 0 = none, the lower limit wins.
pub fn combine(a: u32, b: u32) -> u32 {
    match (a, b) {
        (0, x) | (x, 0) => x,
        (x, y) => x.min(y),
    }
}

/// Power limit configured for the given foreground executable (W, 0 = none).
pub fn app_limit(profiles: &BTreeMap<String, u32>, exe: Option<&str>) -> u32 {
    let Some(exe) = exe else { return 0 };
    profiles.iter().filter(|(name, _)| name.trim().eq_ignore_ascii_case(exe)).map(|(_, &w)| w).fold(0, combine)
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
    Update { temp: Option<f64>, settings: CpuLimitSettings, on_battery: bool },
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
                // position on the thermal ramp (None = inactive); kept when the sensor is lost
                let mut thermal_state: Option<f64> = None;
                // CPU package power limit (opened on the first update)
                let mut rapl: Option<crate::rapl::PowerLimit> = None;
                let mut rapl_error: Option<String> = None;
                let info = cpu_info();
                // in-memory copy of the crash-recovery state file
                let mut st = ClockState::default();

                while let Ok(msg) = rx.recv() {
                    match msg {
                        Message::Update { temp, settings, on_battery } => {
                            let exe = if settings.app_watts.is_empty() { None } else { foreground_exe() };
                            let thermal = thermal_ramp(temp, &settings, thermal_state.is_some());
                            let config_error = thermal.as_ref().err().map(|e| format!("{e:#}"));
                            // a lost sensor must never silently remove an active limit
                            if let Ok(t) = thermal {
                                thermal_state = t;
                            }
                            let thermal_w = thermal_state.map_or(0, |r| thermal_watts(r, &settings));
                            let app_w = app_limit(&settings.app_watts, exe.as_deref());
                            let user_w = settings.user_power_w(on_battery);
                            let power_w = combine(combine(user_w, thermal_w), app_w);

                            // ---- package power limit (MMIO, separate from the power plan) ----
                            if rapl.is_none() && rapl_error.is_none() {
                                match crate::rapl::PowerLimit::open() {
                                    Ok(r) => rapl = Some(r),
                                    Err(e) => {
                                        crate::log::warn(format!("CPU power limit unavailable: {e:#}"));
                                        rapl_error = Some(format!("{e:#}"));
                                    }
                                }
                            }
                            let power_status = match rapl.as_mut() {
                                Some(r) => {
                                    let res = r.apply(power_w);
                                    let mut ps = r.status();
                                    ps.error = res.err().map(|e| format!("{e:#}"));
                                    ps
                                }
                                None => crate::rapl::PowerStatus { error: rapl_error.clone(), ..Default::default() },
                            };
                            let power_ok = power_status.available && !power_status.locked && power_status.error.is_none();

                            // Without the power register the thermal and app limits fall back to
                            // the power plan: Windows on Intel Macs can't cap inside the turbo
                            // range, so any limit means Turbo Boost off (+ a clock cap below base).
                            let fallback_mhz = if power_ok { 0 } else { thermal_state.map_or(0, |r| thermal_mhz(r, &settings, info.base_mhz)) };
                            let app_mhz = if !power_ok && app_w > 0 { info.base_mhz } else { 0 };
                            let desired = combine(fallback_mhz, app_mhz);
                            let boost_off_wanted = !settings.turbo_enabled || (desired > 0 && desired < info.turbo_mhz);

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
                                if boost_off_wanted {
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
                                        if settings.turbo_enabled {
                                            crate::log::warn(format!("Turbo Boost switched off (CPU limit {desired} MHz)"));
                                        } else {
                                            crate::log::warn("Turbo Boost switched off");
                                        }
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
                                s.thermal_active = thermal_state.is_some();
                                s.thermal_w = if power_ok { thermal_w } else { 0 };
                                s.thermal_mhz = fallback_mhz;
                                s.app_w = app_w;
                                s.user_w = user_w;
                                s.power_ok = power_ok;
                                s.power = power_status;
                                s.foreground_exe = exe;
                                s.turbo_off = boost_off.is_some();
                                s.error = result.err().map(|e| format!("{e:#}")).or(config_error);
                            });
                        }
                        Message::Restore(reply) => {
                            let mut errors = Vec::new();
                            if let Some(r) = rapl.as_mut() {
                                if let Err(e) = r.apply(0) {
                                    errors.push(format!("{e:#}"));
                                }
                            }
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
                                    s.thermal_w = 0;
                                    s.app_w = 0;
                                    s.turbo_off = false;
                                    s.thermal_active = false;
                                    s.power.applied_w = 0;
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
pub fn update(temp: Option<f64>, settings: CpuLimitSettings, on_battery: bool) {
    let _ = worker().send(Message::Update { temp, settings, on_battery });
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
    fn thermal_ramp_watts() {
        let s = CpuLimitSettings::default();
        let r = |t: f64, was: bool| thermal_ramp(Some(t), &s, was).unwrap();
        assert_eq!(r(70.0, false), None);
        assert_eq!(r(87.9, false), None);
        assert_eq!(r(88.0, false), Some(0.0));
        // hysteresis: stays on until 84 °C
        assert_eq!(r(85.0, true), Some(0.0));
        assert_eq!(r(83.9, true), None);
        assert_eq!(r(85.0, false), None);
        assert_eq!(r(99.0, true), Some(1.0));
        assert!(thermal_ramp(None, &s, false).is_err());
        let mut off = s.clone();
        off.thermal_enabled = false;
        assert_eq!(thermal_ramp(Some(99.0), &off, true).unwrap(), None);
        // 45 W at 88 °C down to 15 W at 95 °C
        assert_eq!(thermal_watts(0.0, &s), 45);
        assert_eq!(thermal_watts(0.5, &s), 30);
        assert_eq!(thermal_watts(1.0, &s), 15);
        // fallback clock: base clock (= Turbo off) down to 2000 MHz
        assert_eq!(thermal_mhz(0.0, &s, 2400), 2400);
        assert_eq!(thermal_mhz(0.5, &s, 2400), 2200);
        assert_eq!(thermal_mhz(1.0, &s, 2400), 2000);
        let mut hi = s.clone();
        hi.min_mhz = 3000;
        assert_eq!(thermal_mhz(1.0, &hi, 2400), 2400);
    }

    #[test]
    fn power_by_source() {
        let mut s = CpuLimitSettings::default();
        assert_eq!(s.user_power_w(false), 0);
        assert_eq!(s.user_power_w(true), 15);
        s.power_w = 30;
        s.battery_power_w = None;
        assert_eq!(s.user_power_w(true), 30);
        s.battery_power_w = Some(0);
        assert_eq!(s.user_power_w(true), 0);
        // the lowest limit wins
        assert_eq!(combine(combine(30, 22), 0), 22);
    }

    #[test]
    fn cpu_table() {
        assert_eq!(known_clocks("Intel Core i9-9980HK"), Some((2400, 5000)));
        assert_eq!(known_clocks("Intel Core i9-9880H"), Some((2300, 4800)));
        assert_eq!(known_clocks("unknown"), None);
        assert_eq!(known_clocks("Intel Core i7-9750H"), Some((2600, 4500)));
    }

    #[test]
    fn app_profiles_and_combine() {
        let mut p = BTreeMap::new();
        p.insert("Game.exe".to_string(), 25);
        assert_eq!(app_limit(&p, Some("game.exe")), 25);
        assert_eq!(app_limit(&p, Some("other.exe")), 0);
        assert_eq!(combine(0, 2500), 2500);
        assert_eq!(combine(3000, 2500), 2500);
        assert_eq!(combine(0, 0), 0);
    }

    #[test]
    fn sanitize_repairs() {
        let mut s = CpuLimitSettings {
            start_c: 200.0,
            max_c: 10.0,
            min_mhz: 5,
            thermal_start_w: 500,
            thermal_min_w: 2,
            battery_power_w: Some(3),
            ..Default::default()
        };
        s.app_watts.insert(" ".into(), 20);
        s.app_watts.insert("old.exe".into(), 2500); // MHz value from an old config
        s.sanitize();
        assert_eq!(s.start_c, 88.0);
        assert_eq!(s.max_c, 95.0);
        assert_eq!(s.min_mhz, 2000);
        assert_eq!((s.thermal_start_w, s.thermal_min_w), (45, 15));
        assert_eq!(s.battery_power_w, Some(15));
        assert!(s.app_watts.is_empty());
    }
}
