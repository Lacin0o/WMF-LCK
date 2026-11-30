// WMF Control (Windows Mac Fan Control) - MIT License
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode")]
pub enum FanMode {
    /// Let macOS-style SMC automatic control run the fan.
    Auto,
    /// Keep the fan at (at least) this RPM.
    Constant { rpm: f64 },
    /// Linear ramp: below `low` °C → minimum speed, above `high` °C → maximum.
    Sensor { key: String, low: f64, high: f64 },
}

impl Default for FanMode {
    fn default() -> Self {
        FanMode::Auto
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Profile {
    Auto,
    Custom,
    Silent,
    FullBlast,
}

impl Default for Profile {
    fn default() -> Self {
        Profile::Custom
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PredictiveMode {
    Off,
    Silent,
    Balanced,
    Aggressive,
}

impl Default for PredictiveMode {
    fn default() -> Self {
        PredictiveMode::Balanced
    }
}

/// User interface language.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Lang {
    En,
    Sk,
}

/// Accent color of the window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Accent {
    #[default]
    Blue,
    Red,
}

/// What the system tray icon shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrayTemp {
    /// Classic fan icon (no number).
    #[default]
    Off,
    Cpu,
    Gpu,
    /// The hotter of CPU and discrete GPU.
    MaxCpuGpu,
}

/// Separate settings used while the Mac runs on battery.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BatterySettings {
    /// Use these settings on battery (otherwise the AC settings apply everywhere).
    pub enabled: bool,
    pub profile: Profile,
    pub fans: BTreeMap<u8, FanMode>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Fan modes by fan index.
    pub fans: BTreeMap<u8, FanMode>,
    /// Active profile: Auto, Custom, Silent, FullBlast.
    pub profile: Profile,
    /// Factory minimum speeds, remembered while we have changed them so they can be
    /// restored even after a crash.
    pub saved_min: BTreeMap<u8, f64>,
    pub poll_ms: u64,
    pub fahrenheit: bool,
    pub show_all_sensors: bool,
    /// Minimizing hides the window to the system tray unless this is set.
    pub no_minimize_to_tray: bool,
    /// Launch directly into the system tray without showing the main window.
    pub start_minimized: bool,
    /// Adaptive Predictive Cooling sensitivity mode.
    pub predictive_mode: PredictiveMode,
    /// Self-calibrated online thermal gain (°C per Watt).
    pub predictive_thermal_gain: Option<f64>,
    /// Temperature drawn into the tray icon.
    pub tray_temp: TrayTemp,
    /// Settings used while running on battery.
    pub battery: BatterySettings,
    /// UI language; None = follow the Windows display language.
    pub language: Option<Lang>,
    /// Accent color of the window.
    pub accent: Accent,
    /// CPU frequency limit (thermal brake + per-app caps).
    pub cpu_limit: crate::cpupower::CpuLimitSettings,
    /// Flag indicating if config file did not exist yet (triggers 1-Click Smart Setup).
    #[serde(skip)]
    pub is_first_run: bool,
}

impl Config {
    /// Folder for config.json / watchdog.log in %APPDATA%.
    pub fn app_dir() -> PathBuf {
        Self::base().join("WMF Control")
    }

    fn base() -> PathBuf {
        std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
    }

    fn path() -> PathBuf {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(parent) = exe.parent() {
                let portable = parent.join("config.json");
                if portable.exists() {
                    return portable;
                }
            }
        }
        Self::base().join("WMF Control").join("config.json")
    }

    fn parse(path: &std::path::Path) -> Option<Config> {
        // Notepad and PowerShell may add a UTF-8 BOM; it must not make the file "damaged".
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(s.strip_prefix('\u{feff}').unwrap_or(&s)).ok())
    }

    pub fn load() -> Self {
        let p = Self::path();
        let bak = p.with_extension("json.bak");
        let old = Self::base().join("MacFan").join("config.json");
        let is_first_run = !p.exists() && !bak.exists() && !old.exists();
        let mut c = if let Some(c) = Self::parse(&p) {
            c
        } else if p.exists() {
            // Damaged file (e.g. power loss while saving): keep a copy for inspection
            // and fall back to the last good backup instead of silently resetting.
            let _ = std::fs::copy(&p, p.with_extension("json.broken"));
            match Self::parse(&bak) {
                Some(c) => {
                    crate::log::error(format!("{} is damaged, restored settings from config.json.bak", p.display()));
                    c
                }
                None => {
                    crate::log::error(format!("{} is damaged and no usable backup exists: using defaults", p.display()));
                    Config::default()
                }
            }
        } else {
            Self::parse(&bak).or_else(|| Self::parse(&old)).unwrap_or_default()
        };
        c.is_first_run = is_first_run;
        c.cpu_limit.sanitize();
        if c.poll_ms < 500 {
            c.poll_ms = 1000;
        }
        c
    }

    /// Save atomically: write a temporary file, flush it to disk, keep the previous
    /// file as `config.json.bak`, then replace. A crash can never leave a half-written
    /// config.json behind.
    pub fn save(&self) {
        use std::io::Write;
        let p = Self::path();
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let Ok(text) = serde_json::to_string_pretty(self) else { return };
        let tmp = p.with_extension("json.tmp");
        let written = std::fs::File::create(&tmp).and_then(|mut f| {
            f.write_all(text.as_bytes())?;
            f.sync_all()
        });
        if let Err(e) = written {
            crate::log::warn_throttled("config-save", format!("Could not save settings: {e}"));
            let _ = std::fs::remove_file(&tmp);
            return;
        }
        if Self::parse(&p).is_some() {
            let _ = std::fs::copy(&p, p.with_extension("json.bak"));
        }
        if let Err(e) = std::fs::rename(&tmp, &p) {
            crate::log::warn_throttled("config-save", format!("Could not replace config.json: {e}"));
            let _ = std::fs::remove_file(&tmp);
        }
    }
}
