// WMF Control (Windows Mac Fan Control) - MIT License
//! CPU package power limit (PL1 / PL2).
//!
//! Under Boot Camp Windows drives the CPU through the old ACPI P-states: the whole
//! turbo range is a single state, so a frequency cap between the base clock and the
//! full turbo is impossible there. A power limit works instead - the CPU still
//! boosts as high as it can, but never draws more than the given number of watts.
//!
//! The limit is written to the memory-mapped copy of the RAPL register
//! (`MCHBAR + 0x59A0`, the same register ThrottleStop's "MMIO" option uses),
//! through the `inpoutx64` driver that the fan control already uses.
//! The CPU uses the lower of this and the MSR copy, so lowering it is enough.
//!
//! Safety rules:
//! * The register layout is checked first (Intel host bridge, power unit, sane
//!   PL1 value). Anything unexpected = nothing is ever written.
//! * Only lowers the firmware values, never raises them.
//! * A register locked by the firmware is left alone.
//! * The original value comes back on quit; a small state file restores it after a
//!   crash. When the firmware resets the register (e.g. after sleep), its new value
//!   becomes the original and the limit is applied again a few seconds later.

use crate::io::PortIo;
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// Offsets inside the page at `MCHBAR + 0x5000`.
const PAGE: u64 = 0x5000;
const POWER_UNIT: usize = 0x938; // PACKAGE_POWER_SKU_UNIT, bits 3:0
const LIMIT_LO: usize = 0x9A0; // PL1: bits 14:0 value, 15 enable
const LIMIT_HI: usize = 0x9A4; // PL2: bits 14:0 value, 15 enable, 31 = lock (bit 63)
const VALUE: u32 = 0x7FFF;
const ENABLE: u32 = 1 << 15;
const CLAMP: u32 = 1 << 16;
const LOCK: u32 = 1 << 31;
/// Time window field (bits 23:17 of each half): 2^Y * (1 + Z/4) time units.
const WINDOW: u32 = 0x7F << 17;

/// Lowest limit the user can set (W).
pub const MIN_W: u32 = 10;

/// What the UI shows.
#[derive(Clone, Debug, Default)]
pub struct PowerStatus {
    /// The register was found and recognised.
    pub available: bool,
    /// The firmware locked the register; it cannot be changed.
    pub locked: bool,
    /// The firmware filled in this copy of the register (Apple leaves it empty and only
    /// uses the MSR copy - then there are no firmware values to show).
    pub programmed: bool,
    /// Firmware values (W).
    pub default_pl1_w: f64,
    pub default_pl2_w: f64,
    /// Limit in effect right now (W, 0 = none).
    pub applied_w: u32,
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct SavedState {
    dirty: bool,
    lo: u32,
    hi: u32,
}

fn state_path() -> std::path::PathBuf {
    crate::config::Config::app_dir().join("power-limit-state.json")
}

fn read_state() -> SavedState {
    std::fs::read_to_string(state_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn write_state(s: &SavedState) {
    let path = state_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(t) = serde_json::to_string_pretty(s) {
        let _ = std::fs::write(path, t);
    }
}

pub struct PowerLimit {
    /// Keeps the driver loaded (None only in tests).
    _io: Option<crate::io::InpOut>,
    regs: *mut u8,
    /// Watts per raw unit.
    unit: f64,
    /// Seconds per raw time unit.
    time_unit: f64,
    /// Firmware value of the register (lo = PL1 half, hi = PL2 half).
    orig: (u32, u32),
    /// What this program wrote last (None = untouched).
    expected: Option<(u32, u32)>,
    applied_w: u32,
    mismatch_since: Option<Instant>,
}

// The mapping stays valid for the lifetime of the process; it is only used from
// the CPU limit thread.
unsafe impl Send for PowerLimit {}

fn rd(base: *mut u8, off: usize) -> u32 {
    unsafe { std::ptr::read_volatile(base.add(off) as *const u32) }
}

fn wr(base: *mut u8, off: usize, v: u32) {
    unsafe { std::ptr::write_volatile(base.add(off) as *mut u32, v) }
}

/// Physical address of the PCI configuration space of segment 0, bus 0 (ACPI MCFG table).
#[cfg(windows)]
fn ecam_base() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{ACPI, GetSystemFirmwareTable};
    for id in [u32::from_le_bytes(*b"MCFG"), u32::from_be_bytes(*b"MCFG")] {
        let size = unsafe { GetSystemFirmwareTable(ACPI, id, std::ptr::null_mut(), 0) };
        if size < 60 || size > 4096 {
            continue;
        }
        let mut buf = vec![0u8; size as usize];
        let got = unsafe { GetSystemFirmwareTable(ACPI, id, buf.as_mut_ptr(), size) };
        if got != size || &buf[0..4] != b"MCFG" {
            continue;
        }
        // 36-byte header + 8 reserved, then 16-byte entries
        let mut off = 44;
        while off + 16 <= buf.len() {
            let base = u64::from_le_bytes(buf[off..off + 8].try_into().ok()?);
            let segment = u16::from_le_bytes([buf[off + 8], buf[off + 9]]);
            let start_bus = buf[off + 10];
            if segment == 0 && start_bus == 0 && base != 0 {
                return Some(base);
            }
            off += 16;
        }
    }
    None
}

#[cfg(not(windows))]
fn ecam_base() -> Option<u64> {
    None
}

impl PowerLimit {
    /// Find and check the register. Also undoes a limit left behind by a crash.
    pub fn open() -> Result<Self> {
        let io = crate::io::InpOut::load()?;
        let ecam = ecam_base().ok_or_else(|| anyhow!("ACPI MCFG table not found"))?;
        let cfg = io.map_physical(ecam, 0x1000).ok_or_else(|| anyhow!("PCI configuration space could not be mapped"))?;
        let vendor = rd(cfg, 0) & 0xFFFF;
        if vendor != 0x8086 {
            bail!("no Intel host bridge (vendor {vendor:04x})");
        }
        let (lo, hi) = (rd(cfg, 0x48), rd(cfg, 0x4C));
        if lo & 1 == 0 {
            bail!("MCHBAR is disabled");
        }
        let mchbar = (((hi as u64) << 32) | lo as u64) & 0x7F_FFFF_8000;
        if mchbar == 0 {
            bail!("MCHBAR not set");
        }
        let regs = io.map_physical(mchbar + PAGE, 0x1000).ok_or_else(|| anyhow!("MCHBAR could not be mapped"))?;
        let unit_reg = rd(regs, POWER_UNIT);
        let cur = (rd(regs, LIMIT_LO), rd(regs, LIMIT_HI));
        let diag = format!("MCHBAR {mchbar:#x}, unit {unit_reg:#010x}, limit {:#010x}_{:#010x}", cur.1, cur.0);
        crate::log::info(format!("CPU power register: {diag}"));
        // power unit bits 3:0, energy unit 12:8, time unit 19:16 (typically 0x000A0E03)
        let (pu, eu, tu) = (unit_reg & 0xF, (unit_reg >> 8) & 0x1F, (unit_reg >> 16) & 0xF);
        if !(2..=6).contains(&pu) || !(8..=20).contains(&eu) || !(6..=14).contains(&tu) {
            bail!("power register not recognised ({diag}) - nothing is changed");
        }
        let unit = 1.0 / (1u32 << pu) as f64;
        let time_unit = 1.0 / (1u32 << tu) as f64;
        let mut me = Self { _io: Some(io), regs, unit, time_unit, orig: (0, 0), expected: None, applied_w: 0, mismatch_since: None };

        // a limit left behind by a crashed / killed run
        let saved = read_state();
        let mut orig = cur;
        if saved.dirty {
            if me.valid(saved.lo, saved.hi) {
                orig = (saved.lo, saved.hi);
                if cur != orig && cur.1 & LOCK == 0 {
                    me.write(orig);
                    crate::log::warn("CPU power limit left by a previous run was removed");
                }
            }
            write_state(&SavedState::default());
        }
        if !me.valid(orig.0, orig.1) {
            bail!("power register not recognised ({diag}) - nothing is changed");
        }
        me.orig = orig;
        let st = me.status();
        crate::log::info(if st.programmed {
            format!("CPU power limit: PL1 {:.0} W, PL2 {:.0} W{}", st.default_pl1_w, st.default_pl2_w, if st.locked { " (locked)" } else { "" })
        } else {
            "CPU power limit: the MMIO copy is not used by the firmware (only the MSR limit applies)".to_string()
        });
        Ok(me)
    }

    fn watts(&self, half: u32) -> f64 {
        (half & VALUE) as f64 * self.unit
    }

    fn valid(&self, lo: u32, hi: u32) -> bool {
        let pl1_ok = lo & ENABLE == 0 || (5.0..=250.0).contains(&self.watts(lo));
        let pl2_ok = hi & ENABLE == 0 || (5.0..=400.0).contains(&self.watts(hi));
        pl1_ok && pl2_ok
    }

    /// Time window field closest to `secs`.
    fn window(&self, secs: f64) -> u32 {
        let target = secs / self.time_unit;
        let mut best = (f64::MAX, 0u32);
        for y in 0..32u32 {
            for z in 0..4u32 {
                let v = (1u64 << y) as f64 * (1.0 + z as f64 / 4.0);
                let err = (v - target).abs();
                if err < best.0 {
                    best = (err, (y << 17) | (z << 22));
                }
            }
        }
        best.1
    }

    fn read(&self) -> (u32, u32) {
        (rd(self.regs, LIMIT_LO), rd(self.regs, LIMIT_HI))
    }

    fn write(&self, (lo, hi): (u32, u32)) {
        let cur = self.read();
        // keep PL2 >= PL1 at every moment
        if (lo & VALUE) < (cur.0 & VALUE) {
            wr(self.regs, LIMIT_LO, lo);
            wr(self.regs, LIMIT_HI, hi);
        } else {
            wr(self.regs, LIMIT_HI, hi);
            wr(self.regs, LIMIT_LO, lo);
        }
    }

    /// Register value for a limit of `watts` - never above the firmware values.
    fn encode(&self, watts: u32) -> (u32, u32) {
        let raw = |w: f64| ((w / self.unit).round() as u32).clamp(1, VALUE);
        let (lo, hi) = self.orig;
        let w = watts as f64;
        let pl1_w = if lo & ENABLE != 0 { w.min(self.watts(lo)) } else { w };
        let pl2_w = if hi & ENABLE != 0 { w.min(self.watts(hi)) } else { w }.max(pl1_w);
        // an empty half gets sane defaults: averaging window 28 s / 2 ms, clamping
        // allowed (the limit may push the clock below the base clock)
        let lo_rest = if lo & ENABLE != 0 { lo & !VALUE } else { (lo & !VALUE & !WINDOW) | self.window(28.0) | CLAMP };
        let hi_rest = if hi & ENABLE != 0 { hi & !VALUE & !LOCK } else { (hi & !VALUE & !WINDOW & !LOCK) | self.window(0.002) | CLAMP };
        (lo_rest | raw(pl1_w) | ENABLE, hi_rest | raw(pl2_w) | ENABLE)
    }

    pub fn status(&self) -> PowerStatus {
        let (lo, hi) = self.orig;
        PowerStatus {
            available: true,
            locked: hi & LOCK != 0,
            programmed: lo & ENABLE != 0 || hi & ENABLE != 0,
            default_pl1_w: if lo & ENABLE != 0 { self.watts(lo) } else { 0.0 },
            default_pl2_w: if hi & ENABLE != 0 { self.watts(hi) } else { 0.0 },
            applied_w: self.applied_w,
            error: None,
        }
    }

    /// Apply a limit (0 = give the firmware value back). Cheap when nothing changes.
    pub fn apply(&mut self, watts: u32) -> Result<()> {
        let watts = if watts == 0 { 0 } else { watts.max(MIN_W) };
        let cur = self.read();

        if let Some(exp) = self.expected {
            if cur != exp {
                // the firmware replaced the value (sleep, power source change...)
                let since = *self.mismatch_since.get_or_insert_with(Instant::now);
                if since.elapsed() < Duration::from_secs(5) {
                    return Ok(());
                }
                self.mismatch_since = None;
                self.expected = None;
                self.applied_w = 0;
                if self.valid(cur.0, cur.1) {
                    self.orig = cur;
                }
                write_state(&SavedState::default());
                crate::log::warn("CPU power limit was reset by the firmware - applying it again");
            } else {
                self.mismatch_since = None;
            }
        }

        if watts == 0 {
            if self.expected.take().is_some() {
                if cur.1 & LOCK == 0 {
                    self.write(self.orig);
                }
                self.applied_w = 0;
                write_state(&SavedState::default());
                crate::log::info("CPU power limit removed");
            }
            return Ok(());
        }
        if self.applied_w == watts && self.expected == Some(cur) {
            return Ok(());
        }
        if cur.1 & LOCK != 0 {
            bail!("the firmware locked the power limit register");
        }
        let want = self.encode(watts);
        write_state(&SavedState { dirty: true, lo: self.orig.0, hi: self.orig.1 });
        self.write(want);
        let got = self.read();
        if got != want {
            self.write(self.orig);
            write_state(&SavedState::default());
            self.expected = None;
            self.applied_w = 0;
            bail!("the CPU did not accept the power limit");
        }
        let first = self.applied_w == 0;
        self.expected = Some(want);
        self.applied_w = watts;
        if first {
            crate::log::warn(format!("CPU power limited to {watts} W"));
        }
        Ok(())
    }
}

/// Physical cores (logical / 2 with Hyper-Threading).
pub fn cores() -> u32 {
    let logical = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(8);
    if logical >= 4 { logical / 2 } else { logical.max(1) }
}

/// Rough clock of one Coffee Lake core (14 nm) for a given power per core (W -> MHz).
const PER_CORE: &[(f64, f64)] = &[
    (0.5, 1000.0),
    (0.8, 1200.0),
    (1.25, 1600.0),
    (1.9, 1900.0),
    (2.5, 2200.0),
    (3.75, 2600.0),
    (5.0, 2900.0),
    (6.25, 3200.0),
    (7.5, 3500.0),
    (9.4, 3800.0),
    (10.6, 4000.0),
    (13.0, 4300.0),
    (16.0, 4600.0),
    (20.0, 5000.0),
];

fn per_core_mhz(w: f64) -> f64 {
    if w <= PER_CORE[0].0 {
        return PER_CORE[0].1 * (w / PER_CORE[0].0).max(0.5);
    }
    for pair in PER_CORE.windows(2) {
        let ((w0, f0), (w1, f1)) = (pair[0], pair[1]);
        if w <= w1 {
            return f0 + (f1 - f0) * (w - w0) / (w1 - w0);
        }
    }
    PER_CORE[PER_CORE.len() - 1].1
}

/// Estimated clock (MHz) at a package power limit: (all cores loaded, one core loaded).
/// About 5 W go to the rest of the chip (cache, memory controller, iGPU idle).
pub fn estimate_mhz(watts: f64, cores: u32, turbo_mhz: u32) -> (u32, u32) {
    let cores = cores.max(1) as f64;
    let round = |f: f64| ((f / 100.0).round() * 100.0) as u32;
    let all_core_max = turbo_mhz as f64 * 0.86;
    let all = per_core_mhz(((watts - 5.0) / cores).max(0.0)).min(all_core_max);
    let one = per_core_mhz((watts - 4.0).max(0.0)).min(turbo_mhz as f64);
    (round(all), round(one))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake(orig: (u32, u32)) -> PowerLimit {
        // regs is never touched by encode / valid / status / window
        PowerLimit {
            _io: None,
            regs: std::ptr::null_mut(),
            unit: 1.0 / 8.0,
            time_unit: 1.0 / 1024.0,
            orig,
            expected: None,
            applied_w: 0,
            mismatch_since: None,
        }
    }

    #[test]
    fn encode_empty_register() {
        // Apple: MMIO copy left empty
        let p = fake((0, 0));
        assert!(p.valid(0, 0));
        let st = p.status();
        assert!(!st.programmed && !st.locked);
        let (lo, hi) = p.encode(25);
        assert_eq!(lo & VALUE, 200);
        assert_eq!(hi & VALUE, 200);
        assert!(lo & ENABLE != 0 && hi & ENABLE != 0 && lo & CLAMP != 0);
        assert_eq!(hi & LOCK, 0);
        // 28 s = 2^14 * 1.75 / 1024
        assert_eq!(lo & WINDOW, (14 << 17) | (3 << 22));
    }

    #[test]
    fn encode_programmed_register_never_raises() {
        // PL1 45 W (360), PL2 90 W (720), both enabled, window bits kept
        let lo = 360 | ENABLE | (0x5A << 17);
        let hi = 720 | ENABLE | (0x21 << 17);
        let p = fake((lo, hi));
        assert!(p.valid(lo, hi));
        let (a, b) = p.encode(30);
        assert_eq!(a, (lo & !VALUE) | 240);
        assert_eq!(b, (hi & !VALUE) | 240);
        let (a, b) = p.encode(60);
        assert_eq!(a & VALUE, 360); // not above the firmware PL1
        assert_eq!(b & VALUE, 480);
        assert!(!p.valid(1 | ENABLE, 0)); // 0.125 W enabled = garbage
    }

    #[test]
    fn estimate() {
        // i9-9980HK: 8 cores, 5.0 GHz turbo
        let (all, one) = estimate_mhz(45.0, 8, 5000);
        assert_eq!(all, 2900);
        assert_eq!(one, 5000);
        let (all, one) = estimate_mhz(25.0, 8, 5000);
        assert_eq!(all, 2200);
        assert!(one >= 4800);
        let (all, _) = estimate_mhz(200.0, 8, 5000);
        assert_eq!(all, 4300); // all-core turbo ceiling
        let (all, one) = estimate_mhz(10.0, 8, 5000);
        assert!(all < 1300 && one >= 2800 && one <= 3300);
        // more watts never means a lower clock
        let mut last = 0;
        for w in 10..=120 {
            let (a, _) = estimate_mhz(w as f64, 8, 5000);
            assert!(a >= last);
            last = a;
        }
    }
}
