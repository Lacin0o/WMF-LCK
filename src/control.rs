// WMF Control (Windows Mac Fan Control) - MIT License
//! Background worker: polls the SMC, applies fan rules, publishes snapshots to the UI.
//!
//! Control strategy: we never take the fan away from
//! the SMC. Instead we raise the fan's *minimum* speed (`FnMn`). The SMC keeps full
//! authority to spin faster when it needs to, so a crash of this program can never
//! leave the machine without cooling. If writing the minimum is refused, forced mode
//! (`FnMd` / `FS!` + `FnTg`) is used as a fallback.

use crate::config::{Accent, Config, FanMode, Lang, Profile, TrayTemp};
use crate::i18n::tr;
use crate::sensors::{self, Kind};
use crate::smc::{Key, Smc, key, key_str};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Key of the virtual "hotter of CPU / dGPU" sensor (selectable for fan curves).
pub const VIRTUAL_MAX_KEY: &str = "@MAX";
pub const VIRTUAL_MAX_NAME: &str = "Max CPU / dGPU";

/// How often a forced fan target is re-written even if nothing changed. The SMC can
/// silently drop forced mode (sleep/resume, internal thermal events), after which the
/// fans were left under automatic control until the target happened to change.
const REASSERT_EVERY: Duration = Duration::from_secs(20);

// ---- Thermal guard (applies to every profile, including Auto and Silent) ----
// The goal: the CPU / GPU must never get near 98 °C because of this program.
/// Soft guard switches on here: a minimum fan speed starts to rise...
const GUARD_SOFT_ON: f64 = 82.0;
/// ...and reaches maximum RPM here.
const GUARD_SOFT_FULL: f64 = 90.0;
/// Soft guard switches off below this.
const GUARD_SOFT_OFF: f64 = 78.0;
/// Hard guard: every fan at maximum immediately.
const GUARD_HARD_ON: f64 = 92.0;
const GUARD_HARD_OFF: f64 = 84.0;

/// Number of samples kept for the temperature graphs.
const HISTORY_LEN: usize = 150;

/// Fan ramp rates in RPM per second (independent of the polling interval).
const RAMP_UP_PER_S: f64 = 250.0;
const RAMP_DOWN_PER_S: f64 = 80.0;

/// Temperatures outside this range are treated as read errors.
const TEMP_VALID: std::ops::RangeInclusive<f64> = 5.0..=115.0;
/// A single reading that jumps by more than this is only accepted when the next
/// reading confirms it (filters one-off garbage values from the SMC).
const TEMP_MAX_JUMP: f64 = 20.0;

/// Lock a mutex even if another thread panicked while holding it.
pub fn lk<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---- liveness information for the watchdog ----
static T0: OnceLock<Instant> = OnceLock::new();
static HEARTBEAT_MS: AtomicU64 = AtomicU64::new(0);
static WORKERS_RUNNING: AtomicU32 = AtomicU32::new(0);

/// Milliseconds since process start (monotonic).
pub fn now_ms() -> u64 {
    T0.get_or_init(Instant::now).elapsed().as_millis() as u64
}
fn beat() {
    HEARTBEAT_MS.store(now_ms(), Ordering::Relaxed);
}
/// Milliseconds since the worker thread last completed a cycle.
pub fn heartbeat_age_ms() -> u64 {
    now_ms().saturating_sub(HEARTBEAT_MS.load(Ordering::Relaxed))
}
pub fn workers_running() -> u32 {
    WORKERS_RUNNING.load(Ordering::Relaxed)
}

static RESUMES: AtomicU32 = AtomicU32::new(0);
/// Record that the system was suspended (sleep / hibernate) and has resumed.
pub fn note_resume() {
    RESUMES.fetch_add(1, Ordering::Relaxed);
}
/// How many resumes from sleep were seen since the program started.
pub fn resume_count() -> u32 {
    RESUMES.load(Ordering::Relaxed)
}

/// One point of the live graphs. NaN = unknown (e.g. dGPU switched off).
#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub cpu: f32,
    pub gpu: f32,
    pub fans: [f32; 2],
    /// Average effective CPU clock (MHz).
    pub mhz: f32,
    /// CPU package power (W).
    pub watts: f32,
}

#[derive(Clone, Debug)]
pub struct FanState {
    pub index: u8,
    pub actual: f64,
    /// Minimum speed reported by the SMC (checked by the tests).
    #[allow(dead_code)]
    pub min: f64,
    pub max: f64,
    pub default_min: f64,
    /// Speed we are currently requesting (None = automatic).
    pub requested: Option<f64>,
    /// Mode of this fan (checked by the tests).
    #[allow(dead_code)]
    pub mode: FanMode,
    pub predictive_boost: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct Sensor {
    pub key: String,
    pub name: String,
    pub kind: Kind,
    pub value: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub transport: String,
    pub error: Option<String>,
    pub warnings: Vec<String>,
    pub fans: Vec<FanState>,
    pub sensors: Vec<Sensor>,
    pub key_total: u32,
    pub ready: bool,
    pub full_blast: bool,
    pub profile: Profile,
    pub predictive: crate::predictive::PredictiveState,
    pub smart_setup_msg: Option<String>,
    /// CPU temperature (°C, 0 = unknown).
    pub cpu_temp: f64,
    /// Discrete GPU temperature (°C), if the machine has one.
    pub gpu_temp: Option<f64>,
    pub fahrenheit: bool,
    pub tray_temp: TrayTemp,
    /// Running on battery right now.
    pub on_battery: bool,
    /// Separate battery settings enabled.
    pub battery_enabled: bool,
    pub ac_profile: Profile,
    pub battery_profile: Profile,
    pub modes_ac: BTreeMap<u8, FanMode>,
    pub modes_battery: BTreeMap<u8, FanMode>,
    /// Thermal guard: 0 = idle, 1 = raising fan speed, 2 = all fans at maximum.
    pub guard_level: u8,
    /// Hottest CPU / GPU temperature (°C) seen by the guard.
    pub hottest: f64,
    /// Which chip is the hottest ("CPU" / "dGPU").
    pub hottest_name: &'static str,
    /// Recent samples for the live graphs, oldest first.
    pub history: Vec<Sample>,
    pub accent: Accent,
    /// Saved language preference (None = automatic).
    pub language: Option<Lang>,
    pub cpu_limit: crate::cpupower::CpuLimitSettings,
    /// Average effective CPU clock of all cores (MHz).
    pub cpu_mhz: Option<f64>,
    /// CPU package power from the SMC (W).
    pub cpu_watts: Option<f64>,
}

pub enum Command {
    /// Fan mode for the AC (default) settings.
    SetMode(u8, FanMode),
    /// Fan mode for the battery settings.
    SetBatteryMode(u8, FanMode),
    SetBatteryProfile(Profile),
    /// Profile of the AC settings (regardless of the current power source).
    SetAcProfile(Profile),
    SetBatteryEnabled(bool),
    /// Run every fan at maximum RPM (overrides the per-fan modes while on).
    FullBlast(bool),
    SetProfile(Profile),
    SetPredictiveMode(crate::config::PredictiveMode),
    SmartSetup,
    Reinit,
    SetPoll(u64),
    SetPrefs { fahrenheit: bool, show_all: bool, tray: bool },
    SetTrayTemp(TrayTemp),
    SetStartMinimized(bool),
    SetLanguage(Option<Lang>),
    SetAccent(Accent),
    SetCpuLimit(crate::cpupower::CpuLimitSettings),
    Quit,
}

/// Cheap, cloneable handle to the worker thread (the tray handler holds one too).
#[derive(Clone)]
pub struct Worker {
    pub tx: Sender<Command>,
    pub shared: Arc<Mutex<Snapshot>>,
    handle: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl Worker {
    pub fn spawn(
        open: impl FnOnce() -> anyhow::Result<Smc> + Send + 'static,
        repaint: impl Fn() + Send + 'static,
        is_hidden: Arc<AtomicBool>,
        no_mmio: bool,
    ) -> Self {
        let (tx, rx) = channel();
        let shared = Arc::new(Mutex::new(Snapshot::default()));
        let sh = shared.clone();
        beat();
        WORKERS_RUNNING.fetch_add(1, Ordering::Relaxed);
        let handle = std::thread::Builder::new()
            .name("smc-worker".into())
            .spawn(move || {
                // Decrement the running counter however the thread ends (incl. panic).
                struct Running;
                impl Drop for Running {
                    fn drop(&mut self) {
                        WORKERS_RUNNING.fetch_sub(1, Ordering::Relaxed);
                    }
                }
                let _running = Running;
                match open() {
                    Ok(smc) => run(smc, rx, sh, repaint, is_hidden, no_mmio),
                    Err(e) => {
                        let mut s = lk(&sh);
                        s.error = Some(format!("{e:#}"));
                        s.ready = true;
                        drop(s);
                        repaint();
                    }
                }
            })
            .expect("spawn worker");
        Worker { tx, shared, handle: Arc::new(Mutex::new(Some(handle))) }
    }

    /// Restore automatic control and wait (bounded) for the worker to finish.
    ///
    /// Waiting forever here is what made "Quit" / closing the window hang when the
    /// worker was stuck in a hardware call, so the wait is capped at 3 seconds.
    pub fn shutdown(&self) {
        let _ = self.tx.send(Command::Quit);
        let h = lk(&self.handle).take();
        if let Some(h) = h {
            let deadline = Instant::now() + Duration::from_secs(3);
            while !h.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            if h.is_finished() {
                let _ = h.join();
            }
        }
    }
}

fn fkey(i: u8, suffix: &str) -> Key {
    key(&format!("F{i}{suffix}"))
}

#[derive(Clone, Copy, PartialEq)]
enum Method {
    ForcedMd,
    ForcedFs,
}

struct Fan {
    index: u8,
    default_min: f64,
    max: f64,
    method: Method,
    applied: Option<f64>,
    /// When the current target was last written to the SMC.
    last_write: Option<Instant>,
    /// RPM measured in the previous cycle.
    last_actual: f64,
    /// Minimum speed demanded by the thermal guard (decays slowly).
    guard_floor: f64,
    /// Thermal guard took the fan over from SMC automatic control.
    guard_override: bool,
}

#[derive(Clone, Copy)]
struct CachedReading {
    value: f64,
    stale_count: u8,
    /// Control cycle in which a suspicious jump was seen; a reading in a *later*
    /// cycle decides (two reads within the same cycle don't confirm anything).
    suspect_at: Option<u64>,
}

struct Ctx {
    smc: Smc,
    cfg: Config,
    fans: Vec<Fan>,
    sensor_keys: Vec<(Key, Kind, String)>,
    warnings: Vec<String>,
    /// Hard thermal guard active (all fans at maximum).
    overheat: bool,
    /// Since when the hard guard has been active.
    overheat_since: Option<Instant>,
    /// Soft thermal guard active (rising minimum speed).
    guard_soft: bool,
    full_blast: bool,
    /// Length of the last control cycle in seconds (for per-second ramp rates).
    cycle_s: f64,
    on_battery: bool,
    /// Keys whose bad readings are worth logging.
    important_keys: Vec<Key>,
    /// Control cycle counter.
    tick_no: u64,
    /// Recent samples for the GUI graphs.
    history: VecDeque<Sample>,
    /// Effective CPU clock reader (performance counters), created on first use.
    cpu_freq: Option<crate::cpufreq::CpuFreq>,
    cpu_freq_tried: bool,
    no_mmio: bool,
    cache: HashMap<Key, CachedReading>,
    shmem: crate::shmem::SharedMem,
    smoothed_targets: HashMap<u8, f64>,
    peak_temps: HashMap<u8, f64>,
    last_tick: Instant,
    predictive_engine: crate::predictive::PredictiveThermalEngine,
    predictive_state: crate::predictive::PredictiveState,
    smart_setup_msg: Option<(String, Instant)>,
    /// Best discrete-GPU temperature key found on this machine.
    gpu_key: Option<String>,
}

/// Tests only: pretend to run on battery.
#[cfg(test)]
static TEST_ON_BATTERY: AtomicBool = AtomicBool::new(false);

/// True when the Mac runs on battery (AC adapter unplugged).
fn on_battery() -> bool {
    #[cfg(test)]
    if TEST_ON_BATTERY.load(Ordering::Relaxed) {
        return true;
    }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
        let mut st: SYSTEM_POWER_STATUS = std::mem::zeroed();
        if GetSystemPowerStatus(&mut st) != 0 {
            return st.ACLineStatus == 0;
        }
        false
    }
    #[cfg(not(windows))]
    false
}

/// Polling interval: the "Refresh" setting while the window is open, at least 2 s in the tray.
fn poll_interval_ms(cfg: &Config, hidden: bool) -> u64 {
    if hidden { cfg.poll_ms.max(2000) } else { cfg.poll_ms.max(1000) }
}

fn run(
    smc: Smc,
    rx: Receiver<Command>,
    shared: Arc<Mutex<Snapshot>>,
    repaint: impl Fn(),
    is_hidden: Arc<AtomicBool>,
    no_mmio: bool,
) {
    let cfg = Config::load();
    let predictive_engine = crate::predictive::PredictiveThermalEngine::new(
        cfg.predictive_mode,
        cfg.predictive_thermal_gain,
    );
    let mut cx = Ctx {
        smc,
        cfg,
        fans: vec![],
        sensor_keys: vec![],
        warnings: vec![],
        overheat: false,
        overheat_since: None,
        guard_soft: false,
        full_blast: false,
        cycle_s: 1.0,
        on_battery: on_battery(),
        important_keys: vec![],
        tick_no: 0,
        history: VecDeque::with_capacity(HISTORY_LEN + 1),
        cpu_freq: None,
        cpu_freq_tried: false,
        no_mmio,
        cache: HashMap::new(),
        shmem: crate::shmem::SharedMem::new(),
        smoothed_targets: HashMap::new(),
        peak_temps: HashMap::new(),
        last_tick: Instant::now(),
        predictive_engine,
        predictive_state: crate::predictive::PredictiveState::default(),
        smart_setup_msg: None,
        gpu_key: None,
    };
    cx.discover();
    // discovery can take several seconds: don't mistake it for a resume from sleep
    cx.last_tick = Instant::now();
    beat();
    let key_total = cx.smc.key_count().unwrap_or(0);
    let transport = cx.smc.transport_name();

    loop {
        beat();
        let hidden = is_hidden.load(Ordering::Relaxed);
        let start = Instant::now();
        // A panic inside one cycle must not kill the worker: that left the fans
        // without any controller at all.
        let tick = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cx.tick(hidden)));
        {
            let mut s = lk(&shared);
            match tick {
                Ok(snap) => *s = snap,
                Err(_) => {
                    crate::log::error("Control cycle panicked (details above); fans will be re-applied");
                    for f in cx.fans.iter_mut() {
                        f.applied = None;
                    }
                    s.warnings = vec![tr("Internal error in control cycle, recovering...", "Vnútorná chyba v cykle riadenia, obnovujem...").into()];
                }
            }
            s.transport = transport.clone();
            s.key_total = key_total;
            s.ready = true;
        }
        beat();
        if !hidden {
            repaint();
        }

        let poll = Duration::from_millis(poll_interval_ms(&cx.cfg, hidden));
        let deadline = start + poll;
        loop {
            let wait = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(wait) {
                Ok(Command::Quit) | Err(RecvTimeoutError::Disconnected) => {
                    crate::log::info("Quit: handing all fans back to SMC automatic control");
                    cx.restore_all();
                    crate::cpupower::restore();
                    return;
                }
                Ok(Command::SetMode(i, m)) => {
                    crate::log::info(format!("Fan {} (AC settings) -> {m:?}", i + 1));
                    cx.cfg.fans.insert(i, m);
                    cx.cfg.save();
                    break; // apply immediately
                }
                Ok(Command::SetBatteryMode(i, m)) => {
                    crate::log::info(format!("Fan {} (battery settings) -> {m:?}", i + 1));
                    cx.cfg.battery.fans.insert(i, m);
                    cx.cfg.save();
                    break;
                }
                Ok(Command::SetBatteryProfile(p)) => {
                    crate::log::info(format!("Battery profile -> {p:?}"));
                    cx.cfg.battery.profile = p;
                    cx.cfg.save();
                    break;
                }
                Ok(Command::SetAcProfile(p)) => {
                    crate::log::info(format!("AC profile -> {p:?}"));
                    cx.cfg.profile = p;
                    cx.cfg.save();
                    break;
                }
                Ok(Command::SetBatteryEnabled(on)) => {
                    crate::log::info(format!("Separate battery settings: {on}"));
                    if on && cx.cfg.battery.fans.is_empty() {
                        // start from a copy of the AC settings
                        cx.cfg.battery.fans = cx.cfg.fans.clone();
                        cx.cfg.battery.profile = if cx.cfg.profile == Profile::FullBlast {
                            Profile::Custom
                        } else {
                            cx.cfg.profile
                        };
                    }
                    cx.cfg.battery.enabled = on;
                    cx.cfg.save();
                    break;
                }
                Ok(Command::FullBlast(on)) => {
                    let cur = cx.active_profile();
                    let next = if on {
                        Profile::FullBlast
                    } else if cur == Profile::FullBlast {
                        Profile::Custom
                    } else {
                        cur
                    };
                    crate::log::info(format!("Full Blast: {on}"));
                    cx.set_active_profile(next);
                    cx.cfg.save();
                    break;
                }
                Ok(Command::SetProfile(p)) => {
                    crate::log::info(format!(
                        "Profile ({}) -> {p:?}",
                        if cx.use_battery_settings() { "battery" } else { "AC" }
                    ));
                    cx.set_active_profile(p);
                    cx.cfg.save();
                    break;
                }
                Ok(Command::SetPredictiveMode(m)) => {
                    cx.predictive_engine.set_mode(m);
                    cx.cfg.predictive_mode = m;
                    cx.cfg.save();
                    break;
                }
                Ok(Command::SmartSetup) => {
                    let msg = cx.perform_smart_setup();
                    crate::log::info(format!("Smart Setup: {msg}"));
                    cx.smart_setup_msg = Some((msg, Instant::now()));
                    break;
                }
                Ok(Command::Reinit) => {
                    crate::log::info("Re-initializing SMC (user request)");
                    if let Err(e) = cx.smc.reinit(!cx.no_mmio) {
                        crate::log::error(format!("SMC re-init failed: {e:#}"));
                    }
                    cx.discover();
                    break;
                }
                Ok(Command::SetPoll(ms)) => {
                    cx.cfg.poll_ms = ms.max(500);
                    cx.cfg.save();
                }
                Ok(Command::SetTrayTemp(t)) => {
                    cx.cfg.tray_temp = t;
                    cx.cfg.save();
                    break;
                }
                Ok(Command::SetLanguage(l)) => {
                    crate::log::info(format!("Language -> {l:?}"));
                    cx.cfg.language = l;
                    cx.cfg.save();
                    crate::i18n::init(l);
                    // sensor names are translated when the list is built
                    cx.discover_sensors();
                    break;
                }
                Ok(Command::SetCpuLimit(mut c)) => {
                    c.sanitize();
                    crate::log::info(format!(
                        "CPU limit settings: thermal {} ({:.0} -> {:.0} °C, {} -> {} W), turbo {}, power limit {} W (battery {}), {} app limit(s)",
                        c.thermal_enabled,
                        c.start_c,
                        c.max_c,
                        c.thermal_start_w,
                        c.thermal_min_w,
                        c.turbo_enabled,
                        c.power_w,
                        c.battery_power_w.map_or("same".to_string(), |w| format!("{w} W")),
                        c.app_watts.len()
                    ));
                    cx.cfg.cpu_limit = c;
                    cx.cfg.save();
                    break;
                }
                Ok(Command::SetAccent(a)) => {
                    cx.cfg.accent = a;
                    cx.cfg.save();
                    break;
                }
                Ok(Command::SetStartMinimized(on)) => {
                    // Saved by the worker so its own copy of the config can't overwrite it.
                    cx.cfg.start_minimized = on;
                    cx.cfg.save();
                }
                Ok(Command::SetPrefs { fahrenheit, show_all, tray }) => {
                    cx.cfg.no_minimize_to_tray = !tray;
                    cx.cfg.fahrenheit = fahrenheit;
                    cx.cfg.show_all_sensors = show_all;
                    cx.cfg.save();
                    cx.discover_sensors();
                    break;
                }
                Err(RecvTimeoutError::Timeout) => break,
            }
        }
    }
}

impl Ctx {
    fn write_with_retry(&mut self, k: &Key, val: f64) -> anyhow::Result<()> {
        let mut last_err = None;
        for _ in 0..3 {
            match self.smc.write_f64(k, val) {
                Ok(()) => {
                    std::thread::sleep(Duration::from_millis(5));
                    return Ok(());
                }
                Err(e) => {
                    last_err = Some(e);
                    std::thread::sleep(Duration::from_millis(8));
                }
            }
        }
        if let Some(e) = last_err {
            Err(e)
        } else {
            anyhow::bail!("Write failed for key {}", key_str(k))
        }
    }

    fn use_battery_settings(&self) -> bool {
        self.on_battery && self.cfg.battery.enabled
    }

    /// Profile of the settings set that is in effect right now (AC or battery).
    fn active_profile(&self) -> Profile {
        if self.use_battery_settings() { self.cfg.battery.profile } else { self.cfg.profile }
    }

    fn set_active_profile(&mut self, p: Profile) {
        if self.use_battery_settings() {
            self.cfg.battery.profile = p;
        } else {
            self.cfg.profile = p;
        }
        self.full_blast = p == Profile::FullBlast;
    }

    /// Fan mode of the settings set that is in effect right now.
    fn active_mode(&self, fan_index: u8) -> FanMode {
        let set = if self.use_battery_settings() { &self.cfg.battery.fans } else { &self.cfg.fans };
        set.get(&fan_index).cloned().unwrap_or_default()
    }

    fn discover(&mut self) {
        if let Err(e) = self.smc.reinit(!self.no_mmio) {
            crate::log::error(format!("SMC init failed: {e:#}"));
        }
        let count = self.smc.read_f64(&key("FNum")).unwrap_or(0.0) as u8;
        let has_md = self.smc.key_info(&fkey(0, "Md")).is_some();
        let has_fs = self.smc.key_info(&key("FS! ")).is_some();
        self.fans.clear();
        for i in 0..count.min(8) {
            let cur_min = self.smc.read_f64(&fkey(i, "Mn")).unwrap_or(1800.0);
            let default_min = if cur_min > 0.0 { cur_min } else { 1800.0 };
            let max = self.smc.read_f64(&fkey(i, "Mx")).unwrap_or(6000.0);
            // On Apple T2 / Intel Macs, control is ALWAYS done via forced target RPM (FnMd / FS! + FnTg)
            // FnMn is strictly read-only (error 0x86).
            let method = if self.smc.key_info(&fkey(i, "Md")).is_some() || has_md {
                Method::ForcedMd
            } else if has_fs {
                Method::ForcedFs
            } else {
                Method::ForcedMd
            };
            self.fans.push(Fan {
                index: i,
                default_min,
                max,
                method,
                applied: None,
                last_write: None,
                last_actual: 0.0,
                guard_floor: 0.0,
                guard_override: false,
            });
        }
        if count == 0 {
            self.warnings.push(tr("SMC reports no fans (FNum = 0)", "SMC nehlási žiadne ventilátory (FNum = 0)").into());
        }
        // Release any forced modes from a previous crashed run. NEVER write to FnMn!
        for i in 0..count.min(8) {
            let _ = self.write_with_retry(&fkey(i, "Md"), 0.0);
        }
        if has_fs {
            let _ = self.write_with_retry(&key("FS! "), 0.0);
        }
        self.cfg.saved_min.clear();
        self.cfg.save();
        self.discover_sensors();
        crate::log::info(format!(
            "SMC: {} | fans: {} | sensors: {} | dGPU sensor: {} | power: {}",
            self.smc.transport_name(),
            self.fans
                .iter()
                .map(|f| format!(
                    "#{} {:.0}-{:.0} RPM {}",
                    f.index + 1,
                    f.default_min,
                    f.max,
                    if f.method == Method::ForcedMd { "FnMd" } else { "FS!" }
                ))
                .collect::<Vec<_>>()
                .join(", "),
            self.sensor_keys.len(),
            self.gpu_key.as_deref().unwrap_or("none"),
            if self.on_battery { "battery" } else { "AC" }
        ));
        if self.cfg.is_first_run {
            self.cfg.is_first_run = false;
            let msg = self.perform_smart_setup();
            self.smart_setup_msg = Some((msg, Instant::now()));
        }
    }

    fn perform_smart_setup(&mut self) -> String {
        // 1. Scan available sensors to find best CPU and GPU sensors
        // Priority: TCXC (PECI) -> TC0E / TC0F (Die) -> TC0P -> TC1C..TC8C
        let cpu_sensor_key = self.sensor_keys.iter()
            .find(|(k, _, _)| key_str(k) == "TCXC")
            .or_else(|| self.sensor_keys.iter().find(|(k, _, _)| key_str(k) == "TC0E" || key_str(k) == "TC0F"))
            .or_else(|| self.sensor_keys.iter().find(|(k, _, _)| key_str(k) == "TC0P"))
            .or_else(|| self.sensor_keys.iter().find(|(k, _, _)| key_str(k) == "TC1C"))
            .map(|(k, _, _)| key_str(k))
            .unwrap_or_else(|| "TCXC".to_string());

        // A discrete GPU sensor key exists (the GPU itself may be powered off by gmux
        // right now; the "Max CPU / dGPU" sensor then simply follows the CPU).
        let has_gpu = self.gpu_key.is_some();

        // 2. Configure fan curves: start ramping at 62 °C, reach 100% at 93 °C
        let low = 62.0;
        let high = 93.0;
        let mut summary_parts = Vec::new();

        // With a discrete GPU every fan follows the virtual "Max CPU / dGPU" sensor:
        // CPU and GPU share the heat pipes on dual-fan MacBook Pros, so both fans
        // should react to whichever chip is hotter.
        for i in 0..self.fans.len() {
            let fan_idx = self.fans[i].index;
            let chosen_key = if has_gpu {
                VIRTUAL_MAX_KEY.to_string()
            } else {
                cpu_sensor_key.clone()
            };

            let mode = FanMode::Sensor {
                key: chosen_key.clone(),
                low,
                high,
            };
            self.cfg.fans.insert(fan_idx, mode.clone());
            if self.cfg.battery.enabled {
                self.cfg.battery.fans.insert(fan_idx, mode);
            }
            let s_name = if chosen_key == VIRTUAL_MAX_KEY {
                VIRTUAL_MAX_NAME.to_string()
            } else {
                crate::sensors::name(&chosen_key).unwrap_or_else(|| chosen_key.clone())
            };
            summary_parts.push(format!("{} {} ({} {:.0}°C -> {:.0}°C)", tr("Fan", "Ventilátor"), fan_idx + 1, s_name, low, high));
        }

        // 3. Set profile to Custom & Predictive Cooling to Balanced
        self.cfg.profile = Profile::Custom;
        if self.cfg.battery.enabled && self.cfg.battery.profile == Profile::FullBlast {
            self.cfg.battery.profile = Profile::Custom;
        }
        self.full_blast = false;
        self.cfg.predictive_mode = crate::config::PredictiveMode::Balanced;
        self.predictive_engine.set_mode(crate::config::PredictiveMode::Balanced);

        self.cfg.save();

        let desc = summary_parts.join(", ");
        format!(
            "{} {desc} + {}",
            tr("Auto-configured:", "Automaticky nastavené:"),
            tr("Predictive, Balanced", "Prediktívny, vyvážená predikcia")
        )
    }

    /// CPU / GPU chip temperature keys watched by the thermal guard.
    fn is_chip_key(k: &str) -> bool {
        // heatsink sensors are not chip temperatures
        (k.starts_with("TC") || k.starts_with("TG")) && k != "TC0H" && k != "TG0H"
    }

    fn discover_sensors(&mut self) {
        self.sensor_keys.clear();
        let show_all = self.cfg.show_all_sensors;
        for k in self.smc.all_keys() {
            let ks = key_str(&k);
            let Some(kind) = Kind::from_key(&ks) else { continue };
            let Some(info) = self.smc.key_info(&k) else { continue };
            if info.len > 8 {
                continue;
            }
            // Retry up to 3 times with 8ms delay so sensor list is complete and stable
            let mut read_val = None;
            for _ in 0..3 {
                if let Some(v) = self.smc.read_f64(&k) {
                    read_val = Some(v);
                    break;
                }
                std::thread::sleep(Duration::from_millis(8));
            }
            let Some(v) = read_val else { continue };
            if !kind.plausible(v) {
                continue;
            }
            let named = sensors::name(&ks);
            if named.is_none() && !show_all {
                continue;
            }
            let name = named.unwrap_or_else(|| ks.clone());
            self.sensor_keys.push((k, kind, name));
        }
        self.sensor_keys.sort_by(|a, b| a.1.cmp(&b.1).then(a.2.cmp(&b.2)));
        // Discrete GPU die first, proximity as fallback. Chosen by key existence, not
        // by the current reading: with gmux the dGPU can be powered off at this moment.
        let mut gpu_key = None;
        for g in ["TG0D", "TGDD", "TG0P"] {
            if self.smc.key_info(&key(g)).is_some() {
                gpu_key = Some(g.to_string());
                break;
            }
        }
        self.gpu_key = gpu_key;
    }

    fn read_f64_cached(&mut self, k: &Key) -> Option<f64> {
        let is_temp = k[0] == b'T';
        let raw = self.smc.read_f64(k);
        let fresh = raw.filter(|v| v.is_finite() && (!is_temp || TEMP_VALID.contains(v)));
        if is_temp && raw.is_some() && fresh.is_none() && self.important_keys.contains(k) {
            crate::log::warn_throttled(
                &format!("bad-{}", key_str(k)),
                format!("Sensor {} returned an impossible value {:.1} - ignored", key_str(k), raw.unwrap_or(0.0)),
            );
        }
        match fresh {
            Some(v) => {
                if is_temp {
                    let now_tick = self.tick_no;
                    if let Some(prev) = self.cache.get_mut(k) {
                        let confirmed = prev.suspect_at.is_some_and(|t| t < now_tick);
                        if (v - prev.value).abs() > TEMP_MAX_JUMP && !confirmed {
                            // keep the previous value; a real change will still be there next cycle
                            prev.suspect_at.get_or_insert(now_tick);
                            let old = prev.value;
                            if self.important_keys.contains(k) {
                                crate::log::warn_throttled(
                                    &format!("jump-{}", key_str(k)),
                                    format!("Sensor {} jumped {old:.1} -> {v:.1} °C, waiting for confirmation", key_str(k)),
                                );
                            }
                            return Some(old);
                        }
                    }
                }
                self.cache.insert(*k, CachedReading { value: v, stale_count: 0, suspect_at: None });
                Some(v)
            }
            None => {
                if let Some(entry) = self.cache.get_mut(k) {
                    if entry.stale_count < 3 {
                        entry.stale_count += 1;
                        Some(entry.value)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
        }
    }

    fn tick(&mut self, hidden: bool) -> Snapshot {
        self.tick_no += 1;
        let now = Instant::now();
        let elapsed = self.last_tick.elapsed();
        self.last_tick = now;
        // Wakeup / sleep detection: a cycle normally starts every poll interval
        // (1-5 s). Much longer means the system was suspended (or the SMC stalled).
        let expected = Duration::from_millis(self.cfg.poll_ms.max(2000));
        // ramp rates are per second; cap so a long pause doesn't cause a jump
        self.cycle_s = elapsed.as_secs_f64().clamp(0.5, 3.0);
        if elapsed > expected + Duration::from_secs(6) {
            note_resume();
            crate::log::info(format!(
                "Resume / long pause detected ({:.0} s): re-checking SMC and re-applying fan targets",
                elapsed.as_secs_f64()
            ));
            if let Err(e) = self.smc.reinit(!self.no_mmio) {
                crate::log::error(format!("SMC re-init after resume failed: {e:#}"));
            }
            self.cache.clear();
            self.smoothed_targets.clear();
            self.peak_temps.clear();
            // The SMC usually resets forced fan mode on resume: write every target again.
            for f in self.fans.iter_mut() {
                f.applied = None;
                f.last_write = None;
            }
        }

        // Power source (AC / battery) decides which settings set is used.
        let batt = on_battery();
        if batt != self.on_battery {
            self.on_battery = batt;
            crate::log::info(format!(
                "Power source: {}{}",
                if batt { "battery" } else { "AC" },
                if self.cfg.battery.enabled { " (switching fan settings)" } else { "" }
            ));
        }

        // Keys whose read problems are worth a log line.
        // (the dGPU sensor is left out: with gmux it legitimately reads 0 while off)
        let mut important = vec![key("TCXC"), key("TC1C"), key("TC0P")];
        for fi in 0..self.fans.len() {
            if let FanMode::Sensor { key: k, .. } = self.active_mode(self.fans[fi].index) {
                important.push(key(&k));
            }
        }
        self.important_keys = important;

        // 1. In the very beginning of the sensor update cycle (before fan control commands):
        // Read CPU PECI (TCXC, fallback to TC1C or TC0P) and immediately write to Local\WMF_CpuTemp (4-byte float)
        let cpu_temp = self.read_f64_cached(&key("TCXC"))
            .or_else(|| self.read_f64_cached(&key("TC1C")))
            .or_else(|| self.read_f64_cached(&key("TC0P")))
            .unwrap_or(0.0);
        self.shmem.write_cpu_temp(cpu_temp);

        let mut needed_keys: Vec<Key> = Vec::new();
        if hidden {
            // Essential keys for tray icon & CPU temp
            needed_keys.push(key("TC0P"));
            needed_keys.push(key("TCXC"));
            needed_keys.push(key("TC1C"));
            // Overheat protection sensors
            needed_keys.push(key("TG0P"));
            needed_keys.push(key("TG0D"));
            needed_keys.push(key("TGDD"));
            // Power telemetry for predictive cooling
            needed_keys.push(key("PCPT"));
            needed_keys.push(key("PCTR"));
            needed_keys.push(key("PCPC"));
            needed_keys.push(key("PC0R"));
            needed_keys.push(key("PG0R"));
            needed_keys.push(key("PSTR"));
            // Active fan curve sensor(s)
            for fi in 0..self.fans.len() {
                let mode = self.active_mode(self.fans[fi].index);
                if let FanMode::Sensor { ref key, .. } = mode {
                    needed_keys.push(crate::smc::key(key));
                }
            }
        }

        let mut sensors = Vec::with_capacity(self.sensor_keys.len());
        let sensor_keys = self.sensor_keys.clone();
        let mut fresh_hot: f64 = 0.0;
        let mut fresh_hot_gpu = false;
        for (k, kind, name) in &sensor_keys {
            if hidden && !needed_keys.contains(k) {
                // Background mode: reuse cached value if available, avoid bus transaction
                if let Some(entry) = self.cache.get(k) {
                    sensors.push(Sensor { key: key_str(k), name: name.clone(), kind: *kind, value: entry.value });
                }
                continue;
            }
            if let Some(v) = self.read_f64_cached(k) {
                let ks = key_str(k);
                // only freshly read values count for the guard (cached ones may be old)
                if *kind == Kind::Temperature && Self::is_chip_key(&ks) && v > fresh_hot {
                    fresh_hot = v;
                    fresh_hot_gpu = ks.starts_with("TG");
                }
                sensors.push(Sensor { key: ks, name: name.clone(), kind: *kind, value: v });
            }
            std::thread::sleep(Duration::from_millis(2));
        }

        // Virtual sensor: the hotter of CPU and discrete GPU. Fan curves can use it so
        // that either chip heating up spins the fans (MacBook Pro 16" shares heat pipes).
        let gpu_from_list = self.gpu_key.as_ref().and_then(|gk| sensors.iter().find(|s| &s.key == gk).map(|s| s.value));
        let gpu_temp = match (gpu_from_list, self.gpu_key.clone()) {
            (Some(v), _) => Some(v),
            // not in the sensor list (e.g. dGPU was off at startup): read it directly
            (None, Some(gk)) => self.read_f64_cached(&key(&gk)),
            (None, None) => None,
        }
        .filter(|v| (10.0..=130.0).contains(v));
        let max_temp = gpu_temp.unwrap_or(0.0).max(cpu_temp);
        if max_temp > 0.0 {
            sensors.insert(
                0,
                Sensor {
                    key: VIRTUAL_MAX_KEY.into(),
                    name: VIRTUAL_MAX_NAME.into(),
                    kind: Kind::Temperature,
                    value: max_temp,
                },
            );
        }

        // 2. Predictive Thermal Engine update.
        // Only CPU power is used: the idle thresholds (14-25 W) are CPU values. Adding
        // the dGPU (~17 W even when idle on a MacBook Pro 16") or the system total kept
        // the boost permanently active. Without a CPU power key the engine falls back
        // to its CPU-load based estimate.
        let cpu_pwr = self.read_f64_cached(&key("PCPT"))
            .or_else(|| self.read_f64_cached(&key("PCTR")))
            .or_else(|| self.read_f64_cached(&key("PCPC")))
            .or_else(|| self.read_f64_cached(&key("PC0R")));

        self.predictive_state = self.predictive_engine.update(cpu_temp, cpu_pwr);
        if self.predictive_engine.check_and_clear_save_request() {
            self.cfg.predictive_thermal_gain = Some(self.predictive_engine.current_gain());
            self.cfg.save();
        }

        // ---- Thermal guard ----
        let hot = fresh_hot.max(cpu_temp).max(gpu_temp.unwrap_or(0.0));
        if !self.overheat && hot >= GUARD_HARD_ON {
            self.overheat = true;
            self.overheat_since = Some(Instant::now());
            crate::log::warn(format!("Thermal guard HARD ON at {hot:.1} °C: all fans at maximum"));
        } else if self.overheat && hot < GUARD_HARD_OFF {
            self.overheat = false;
            self.overheat_since = None;
            crate::log::info(format!("Thermal guard hard off ({hot:.1} °C)"));
        }
        if !self.guard_soft && hot >= GUARD_SOFT_ON {
            self.guard_soft = true;
            crate::log::info(format!("Thermal guard soft on at {hot:.1} °C: raising minimum fan speed"));
        } else if self.guard_soft && hot < GUARD_SOFT_OFF {
            self.guard_soft = false;
            crate::log::info(format!("Thermal guard soft off ({hot:.1} °C)"));
        }
        if hot >= 95.0 && self.overheat_since.is_some_and(|t| t.elapsed() >= Duration::from_secs(15)) {
            crate::log::warn_throttled(
                "too-hot",
                format!("{hot:.1} °C even with the thermal guard active - fans cannot cool more, the CPU/GPU load is too high"),
            );
        }
        // Last line of defence: lower the CPU clock when the chips keep heating up
        // even with the fans at maximum (never in demo mode).
        if !self.smc.is_simulated() {
            crate::cpupower::update((hot > 0.0).then_some(hot), self.cfg.cpu_limit.clone(), self.on_battery);
        }
        let guard_frac = if self.guard_soft {
            ((hot - GUARD_SOFT_ON) / (GUARD_SOFT_FULL - GUARD_SOFT_ON)).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let mut fans = Vec::new();
        let mut errors = Vec::new();
        if self.overheat {
            errors.push(format!("{} ({hot:.0} °C)", tr("Thermal guard: fans at maximum", "Tepelná ochrana: ventilátory na maxime")));
        } else if guard_frac > 0.0 {
            errors.push(format!("{} ({hot:.0} °C)", tr("Thermal guard: raising fan speed", "Tepelná ochrana: zvyšuje otáčky")));
        }

        let active_profile = self.active_profile();
        let is_blast = active_profile == Profile::FullBlast;

        for fi in 0..self.fans.len() {
            let mode = self.active_mode(self.fans[fi].index);
            let (dmin, fmax, last_actual) = (self.fans[fi].default_min, self.fans[fi].max, self.fans[fi].last_actual);
            let base = match active_profile {
                Profile::Auto => None,
                Profile::Silent => Some(dmin),
                Profile::FullBlast => Some(fmax),
                Profile::Custom => self.target_for(fi, &mode, &sensors),
            };

            // Guard floor: rises immediately, falls at the normal ramp-down rate.
            let raw_floor = if guard_frac > 0.0 { dmin + (fmax - dmin) * guard_frac } else { 0.0 };
            let prev_floor = self.fans[fi].guard_floor;
            let floor = if raw_floor >= prev_floor {
                raw_floor
            } else {
                (prev_floor - RAMP_DOWN_PER_S * self.cycle_s).max(raw_floor)
            };
            self.fans[fi].guard_floor = floor;
            let floor = (floor > dmin + 1.0).then_some(floor);

            let target = if is_blast || self.overheat {
                Some(fmax)
            } else {
                match (base, floor) {
                    (Some(t), Some(f)) => Some(t.max(f)),
                    (Some(t), None) => Some(t),
                    (None, Some(f)) if self.guard_soft => {
                        // SMC automatic control: only step in when it runs the fan slower
                        // than the guard wants, and never go below what it was doing.
                        if self.fans[fi].guard_override || f > last_actual + 150.0 {
                            if !self.fans[fi].guard_override {
                                crate::log::info(format!(
                                    "Fan {}: SMC auto too slow ({last_actual:.0} RPM at {hot:.0} °C), guard takes over",
                                    self.fans[fi].index + 1
                                ));
                            }
                            self.fans[fi].guard_override = true;
                            Some(f.max(last_actual).min(fmax))
                        } else {
                            None
                        }
                    }
                    // cooled down: SMC automatic control takes over again
                    (None, _) => {
                        if self.fans[fi].guard_override {
                            crate::log::info(format!("Fan {}: guard released, back to SMC auto", self.fans[fi].index + 1));
                        }
                        self.fans[fi].guard_override = false;
                        None
                    }
                }
            };
            if let Err(e) = self.apply(fi, target) {
                let n = self.fans[fi].index + 1;
                crate::log::warn_throttled(&format!("apply-{n}"), format!("Fan {n}: writing target failed: {e:#}"));
                errors.push(format!("{} {n}: {e:#}", tr("Fan", "Ventilátor")));
            }
            let (idx, default_min, max, applied) = {
                let f = &self.fans[fi];
                (f.index, f.default_min, f.max, f.applied)
            };
            let actual = self.read_f64_cached(&fkey(idx, "Ac")).unwrap_or(0.0);
            self.fans[fi].last_actual = actual;
            std::thread::sleep(Duration::from_millis(2));
            let min = self.read_f64_cached(&fkey(idx, "Mn")).unwrap_or(default_min);
            std::thread::sleep(Duration::from_millis(2));

            let predictive_boost = if self.predictive_engine.is_enabled()
                && self.predictive_state.boost_c > 0.5
                && matches!(mode, FanMode::Sensor { .. })
            {
                Some(self.predictive_state.boost_c)
            } else {
                None
            };

            fans.push(FanState {
                index: idx,
                actual,
                min,
                max,
                default_min,
                requested: applied,
                mode,
                predictive_boost,
            });
        }

        // Update full status in Windows Named Shared Memory Local\WMF_CpuTemp
        let fan1 = fans.get(0).map(|f| f.actual).unwrap_or(0.0);
        let fan2 = fans.get(1).map(|f| f.actual).unwrap_or(0.0);
        self.shmem.write_status(cpu_temp, fan1, fan2);

        let mut warnings = self.warnings.clone();
        warnings.extend(errors);
        if !self.cpu_freq_tried {
            self.cpu_freq_tried = true;
            self.cpu_freq = crate::cpufreq::CpuFreq::new();
        }
        let cpu_mhz = self.cpu_freq.as_mut().and_then(|f| f.read_mhz());
        let fan_rpm = |i: usize| fans.get(i).map(|f: &FanState| f.actual as f32).unwrap_or(f32::NAN);
        self.history.push_back(Sample {
            cpu: if cpu_temp > 0.0 { cpu_temp as f32 } else { f32::NAN },
            gpu: gpu_temp.map(|g| g as f32).unwrap_or(f32::NAN),
            fans: [fan_rpm(0), fan_rpm(1)],
            mhz: cpu_mhz.map(|m| m as f32).unwrap_or(f32::NAN),
            watts: cpu_pwr.map(|w| w as f32).unwrap_or(f32::NAN),
        });
        while self.history.len() > HISTORY_LEN {
            self.history.pop_front();
        }

        let smart_msg = if let Some((msg, created)) = &self.smart_setup_msg {
            if created.elapsed() < Duration::from_secs(8) {
                Some(msg.clone())
            } else {
                None
            }
        } else {
            None
        };
        Snapshot {
            fans,
            sensors,
            warnings,
            full_blast: is_blast,
            profile: active_profile,
            predictive: self.predictive_state.clone(),
            smart_setup_msg: smart_msg,
            cpu_temp,
            gpu_temp,
            fahrenheit: self.cfg.fahrenheit,
            tray_temp: self.cfg.tray_temp,
            on_battery: self.on_battery,
            battery_enabled: self.cfg.battery.enabled,
            ac_profile: self.cfg.profile,
            battery_profile: self.cfg.battery.profile,
            modes_ac: self.cfg.fans.clone(),
            modes_battery: self.cfg.battery.fans.clone(),
            guard_level: if self.overheat {
                2
            } else if guard_frac > 0.0 {
                1
            } else {
                0
            },
            hottest: hot,
            hottest_name: if gpu_temp.is_some_and(|g| g >= hot - 0.05) || (fresh_hot_gpu && fresh_hot >= hot - 0.05) {
                "dGPU"
            } else {
                "CPU"
            },
            history: self.history.iter().copied().collect(),
            language: self.cfg.language,
            accent: self.cfg.accent,
            cpu_limit: self.cfg.cpu_limit.clone(),
            cpu_mhz,
            cpu_watts: cpu_pwr,
            ..Default::default()
        }
    }

    fn target_for(&mut self, fi: usize, mode: &FanMode, sensors: &[Sensor]) -> Option<f64> {
        let (idx, default_min, max) = {
            let f = &self.fans[fi];
            (f.index, f.default_min, f.max)
        };
        match mode {
            FanMode::Auto => None,
            FanMode::Constant { rpm } => {
                let clamped = rpm.clamp(default_min, max);
                self.smoothed_targets.insert(idx, clamped);
                Some(clamped)
            }
            FanMode::Sensor { key, low, high } => {
                // Fail safe: if the sensor disappears, run at full speed.
                let Some(t) = sensors.iter().find(|s| &s.key == key).map(|s| s.value) else {
                    crate::log::warn_throttled(
                        &format!("missing-{key}"),
                        format!("Fan {}: sensor {key} unavailable - running at maximum (fail-safe)", idx + 1),
                    );
                    return Some(max);
                };

                // Adaptive Predictive Cooling: feedforward ahead of silicon temperature rise
                let effective_input_t = if self.predictive_engine.is_enabled()
                    && (key.starts_with("TC") || key.starts_with("TG") || key == VIRTUAL_MAX_KEY)
                {
                    t + self.predictive_state.boost_c
                } else {
                    t
                };

                // Hysteresis: only lower the tracked temperature after a 2.5 °C cooldown
                let peak = self.peak_temps.entry(idx).or_insert(effective_input_t);
                if effective_input_t > *peak {
                    *peak = effective_input_t;
                } else if effective_input_t < *peak - 2.5 {
                    *peak = effective_input_t + 2.5;
                }
                let effective_t = (*peak).max(effective_input_t);
                let span = (high - low).max(1.0);
                let r = ((effective_t - low) / span).clamp(0.0, 1.0);
                // Acoustic power curve ratio.powf(1.4) keeps fans quiet (2000-3400 RPM) at 60-75°C
                let ratio = r.powf(1.4);
                let raw_target = default_min + (max - default_min) * ratio;
                let target_clamped = raw_target.clamp(default_min, max);

                // Smooth RPM ramping per second (same speed in the tray as with the window open)
                let (up, down) = (RAMP_UP_PER_S * self.cycle_s, RAMP_DOWN_PER_S * self.cycle_s);
                let prev = self.smoothed_targets.entry(idx).or_insert(target_clamped);
                if target_clamped > *prev {
                    *prev = (*prev + up).min(target_clamped);
                } else if target_clamped < *prev {
                    *prev = (*prev - down).max(target_clamped);
                }
                Some(*prev)
            }
        }
    }

    fn apply(&mut self, fi: usize, target: Option<f64>) -> anyhow::Result<()> {
        let (index, method, applied, last_write) = {
            let f = &self.fans[fi];
            (f.index, f.method, f.applied, f.last_write)
        };
        // Skip tiny changes to avoid hammering the SMC.
        let mut changed = match (applied, target) {
            (None, None) => false,
            (Some(a), Some(t)) => (a - t).abs() >= 25.0,
            _ => true,
        };
        if !changed && target.is_some() {
            // Make sure the SMC is still in forced mode for this fan; if it fell back
            // to automatic control on its own, take control again.
            let stale = last_write.map_or(true, |t| t.elapsed() >= REASSERT_EVERY);
            let reverted = match method {
                Method::ForcedMd => self.smc.read_f64(&fkey(index, "Md")).is_some_and(|v| v < 0.5),
                Method::ForcedFs => self
                    .smc
                    .read_f64(&key("FS! "))
                    .is_some_and(|v| (v as u16) & (1u16 << index) == 0),
            };
            if reverted {
                crate::log::warn_throttled(
                    &format!("revert-{index}"),
                    format!("Fan {}: SMC dropped forced mode, taking control again", index + 1),
                );
            }
            changed = stale || reverted;
        }
        if !changed {
            return Ok(());
        }
        let res = self.write_target(index, method, target);
        if res.is_ok() {
            self.fans[fi].applied = target;
            self.fans[fi].last_write = Some(Instant::now());
        }
        res
    }

    fn write_target(&mut self, i: u8, method: Method, target: Option<f64>) -> anyhow::Result<()> {
        match (method, target) {
            (Method::ForcedMd, Some(rpm)) => {
                // 1. Enable forced mode for fan i: FnMd = 1.0
                let _ = self.write_with_retry(&fkey(i, "Md"), 1.0);
                // 2. Set target RPM for fan i: FnTg = rpm
                self.write_with_retry(&fkey(i, "Tg"), rpm)
            }
            (Method::ForcedMd, None) => {
                // Return fan i to automatic SMC hardware control: FnMd = 0.0
                self.write_with_retry(&fkey(i, "Md"), 0.0)
            }
            (Method::ForcedFs, Some(rpm)) => {
                let cur = self.smc.read_f64(&key("FS! ")).unwrap_or(0.0) as u16;
                let bit = 1u16 << i;
                let next = cur | bit;
                let _ = self.write_with_retry(&key("FS! "), next as f64);
                self.write_with_retry(&fkey(i, "Tg"), rpm)
            }
            (Method::ForcedFs, None) => {
                let cur = self.smc.read_f64(&key("FS! ")).unwrap_or(0.0) as u16;
                let bit = 1u16 << i;
                let next = cur & !bit;
                self.write_with_retry(&key("FS! "), next as f64)
            }
        }
    }

    /// Hand every fan back to the SMC.
    fn restore_all(&mut self) {
        for fi in 0..self.fans.len() {
            let (i, m) = (self.fans[fi].index, self.fans[fi].method);
            let _ = self.write_target(i, m, None);
            self.fans[fi].applied = None;
            self.fans[fi].last_write = None;
        }
        if self.smc.key_info(&key("FS! ")).is_some() {
            let _ = self.write_with_retry(&key("FS! "), 0.0);
        }
        self.cfg.saved_min.clear();
        self.cfg.save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests share APPDATA and simulator globals: run them one at a time.
    static SERIAL: Mutex<()> = Mutex::new(());

    fn wait_for(w: &Worker, pred: impl Fn(&Snapshot) -> bool) -> Snapshot {
        let start = Instant::now();
        loop {
            let s = w.shared.lock().unwrap().clone();
            if s.ready && pred(&s) {
                return s;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "timeout: {s:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn modes_and_restore() {
        let _serial = lk(&SERIAL);
        let dir = std::env::temp_dir().join("wmf-control-test");
        let _ = std::fs::remove_dir_all(&dir);
        unsafe { std::env::set_var("APPDATA", &dir) };

        let w = Worker::spawn(|| Ok(Smc::simulated()), || {}, Arc::new(AtomicBool::new(false)), false);
        let s = wait_for(&w, |s| s.fans.len() == 2);
        assert_eq!(s.fans[0].min, 1800.0);
        assert!(s.sensors.iter().any(|x| x.key == "TC0P"));

        // constant: target speed set
        w.tx.send(Command::SetMode(0, FanMode::Constant { rpm: 4000.0 })).unwrap();
        let s = wait_for(&w, |s| s.fans[0].requested == Some(4000.0));
        assert_eq!(s.fans[0].requested, Some(4000.0));

        // clamped to [default_min, max]
        w.tx.send(Command::SetMode(1, FanMode::Constant { rpm: 99999.0 })).unwrap();
        wait_for(&w, |s| s.fans[1].requested == Some(5800.0));

        // sensor based: TC0P is between 20 and 200 -> somewhere between min and max
        w.tx.send(Command::SetMode(0, FanMode::Sensor { key: "TC0P".into(), low: 20.0, high: 200.0 })).unwrap();
        let s = wait_for(&w, |s| matches!(s.fans[0].mode, FanMode::Sensor { .. }));
        let r = s.fans[0].requested.unwrap();
        assert!(r > 1800.0 && r < 5300.0, "{r}");

        // missing sensor -> fail safe to max
        w.tx.send(Command::SetMode(0, FanMode::Sensor { key: "NONE".into(), low: 40.0, high: 80.0 })).unwrap();
        wait_for(&w, |s| s.fans[0].requested == Some(5300.0));

        // full blast: every fan at max, then back to its own mode
        w.tx.send(Command::SetMode(1, FanMode::Auto)).unwrap();
        wait_for(&w, |s| s.fans[1].requested.is_none());
        w.tx.send(Command::FullBlast(true)).unwrap();
        wait_for(&w, |s| s.full_blast && s.fans[0].requested == Some(5300.0) && s.fans[1].requested == Some(5800.0));
        w.tx.send(Command::FullBlast(false)).unwrap();
        wait_for(&w, |s| !s.full_blast && s.fans[1].requested.is_none());

        // auto restores factory min
        w.tx.send(Command::SetMode(0, FanMode::Auto)).unwrap();
        let s = wait_for(&w, |s| s.fans[0].requested.is_none());
        assert_eq!(s.fans[0].min, 1800.0);

        // shutdown restores everything and clears the crash-recovery record
        w.shutdown();
        assert!(Config::load().saved_min.is_empty());
    }

    #[test]
    fn thermal_guard_and_battery() {
        let _serial = lk(&SERIAL);
        let dir = std::env::temp_dir().join("wmf-control-test-guard");
        let _ = std::fs::remove_dir_all(&dir);
        unsafe { std::env::set_var("APPDATA", &dir) };
        let set_cpu = |t: Option<f64>| *lk(&crate::sim::TEST_CPU_TEMP) = t;

        // hottest simulated chip sensor = base + 5 (TC2C)
        set_cpu(Some(60.0));
        let w = Worker::spawn(|| Ok(Smc::simulated()), || {}, Arc::new(AtomicBool::new(false)), false);
        wait_for(&w, |s| s.fans.len() == 2);

        // ---- separate battery settings ----
        w.tx.send(Command::SetMode(0, FanMode::Constant { rpm: 2500.0 })).unwrap();
        w.tx.send(Command::SetBatteryEnabled(true)).unwrap();
        w.tx.send(Command::SetBatteryMode(0, FanMode::Constant { rpm: 4000.0 })).unwrap();
        // (each command is applied in its own cycle: wait for the last one)
        let s = wait_for(&w, |s| {
            s.battery_enabled
                && s.fans[0].requested == Some(2500.0)
                && s.modes_battery.get(&0) == Some(&FanMode::Constant { rpm: 4000.0 })
        });
        assert!(!s.on_battery);

        TEST_ON_BATTERY.store(true, Ordering::Relaxed);
        let s = wait_for(&w, |s| s.on_battery && s.fans[0].requested == Some(4000.0));
        assert_eq!(s.profile, Profile::Custom);

        // battery profile is independent of the AC profile
        w.tx.send(Command::SetBatteryProfile(Profile::Silent)).unwrap();
        let s = wait_for(&w, |s| s.profile == Profile::Silent && s.fans[0].requested == Some(1800.0));
        assert_eq!(s.ac_profile, Profile::Custom);

        TEST_ON_BATTERY.store(false, Ordering::Relaxed);
        wait_for(&w, |s| !s.on_battery && s.fans[0].requested == Some(2500.0));


        // Silent profile: minimum speed while cool
        w.tx.send(Command::SetProfile(Profile::Silent)).unwrap();
        wait_for(&w, |s| s.fans[0].requested == Some(1800.0));

        // 86 °C -> soft guard at 50 %: 1800 + (5300 - 1800) / 2 = 3550 RPM even in Silent
        set_cpu(Some(81.0));
        // (a jump > 20 °C is confirmed one cycle later, then the floor applies at once)
        let s = wait_for(&w, |s| s.fans[0].requested.is_some_and(|r| (r - 3550.0).abs() < 60.0));
        assert!(s.warnings.iter().any(|m| m.contains("Thermal guard")));

        // 95 °C -> hard guard: every fan at maximum
        set_cpu(Some(90.0));
        wait_for(&w, |s| s.fans[0].requested == Some(5300.0) && s.fans[1].requested == Some(5800.0));

        // Auto profile is protected too
        w.tx.send(Command::SetProfile(Profile::Auto)).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let s = wait_for(&w, |s| s.profile == Profile::Auto);
        assert_eq!(s.fans[0].requested, Some(5300.0));

        // cool down: hard guard releases (the fans then slow down gradually)
        set_cpu(Some(55.0));
        wait_for(&w, |s| !s.warnings.iter().any(|m| m.contains("fans at maximum")));

        set_cpu(None);
        w.shutdown();
    }
}
