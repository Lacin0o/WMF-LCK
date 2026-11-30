// WMF Control (Windows Mac Fan Control) - MIT License
use crate::config::{Accent, Config, FanMode, Lang, PredictiveMode, Profile, TrayTemp};
use crate::control::{Command, FanState, Snapshot, Worker, lk};
use crate::i18n::{profile_name, prediction_name, tr};
use crate::sensors::Kind;
use crate::theme::{self, BtnKind, bold, pal};
use crate::tray::WindowCtl;
use eframe::egui::{self, Color32, Frame, Margin, RichText};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

fn hwnd_of(w: &impl raw_window_handle::HasWindowHandle) -> Option<isize> {
    match w.window_handle().ok()?.as_raw() {
        raw_window_handle::RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

struct Editor {
    fan: u8,
    /// Editing the battery settings set (otherwise AC).
    battery: bool,
    choice: u8, // 0 auto, 1 constant, 2 sensor
    rpm: f64,
    sensor: String,
    low: f64,
    high: f64,
}

pub fn autostart_is_enabled() -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let res = std::process::Command::new("schtasks")
            .args(["/query", "/tn", "WMFControl"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        match res {
            Ok(out) => out.status.success(),
            Err(_) => false,
        }
    }
    #[cfg(not(windows))]
    false
}

pub fn set_autostart(enable: bool) -> anyhow::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if enable {
            let exe = std::env::current_exe()?;
            let exe_str = exe.to_string_lossy();
            let parent_dir = exe.parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
            let xml = format!(
                r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Author>WMF Control</Author>
    <URI>\WMFControl</URI>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <Delay>PT5S</Delay>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{}</Command>
      <Arguments>--minimized</Arguments>
      <WorkingDirectory>{}</WorkingDirectory>
    </Exec>
  </Actions>
</Task>"#,
                exe_str, parent_dir
            );

            let temp_xml = std::env::temp_dir().join("wmf_task.xml");
            let mut utf16_bytes: Vec<u8> = vec![0xFF, 0xFE];
            for u in xml.encode_utf16() {
                utf16_bytes.extend_from_slice(&u.to_le_bytes());
            }
            std::fs::write(&temp_xml, &utf16_bytes)?;

            let status = std::process::Command::new("schtasks")
                .args(["/create", "/tn", "WMFControl", "/xml", &temp_xml.to_string_lossy(), "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .output();

            let _ = std::fs::remove_file(&temp_xml);

            let status = status?;
            if !status.status.success() {
                let err = String::from_utf8_lossy(&status.stderr);
                anyhow::bail!("{err}");
            }
        } else {
            let _ = std::process::Command::new("schtasks")
                .args(["/delete", "/tn", "WMFControl", "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Fans,
    Sensors,
    Cpu,
}

pub struct App {
    worker: Worker,
    /// The same worker, shared with the tray menu handlers.
    worker_slot: Arc<Mutex<Worker>>,
    demo: bool,
    no_mmio: bool,
    editor: Option<Editor>,
    fahrenheit: bool,
    show_all: bool,
    minimize_to_tray: bool,
    start_minimized: bool,
    autostart: bool,
    autostart_err: Option<String>,
    poll_ms: u64,
    ctx: egui::Context,
    win: Arc<WindowCtl>,
    has_tray: bool,
    last_tray_refresh: std::time::Instant,
    /// Fans panel shows / edits the battery settings set.
    view_battery: bool,
    tab: Tab,
    /// Mac model identifier from the firmware, e.g. "MacBookPro16,1".
    model_id: String,
    /// Last lines of the log file for the console box.
    log_tail: Vec<String>,
    log_read_at: std::time::Instant,
    /// Accent the visuals were built with.
    accent: Accent,
    /// CPU limit settings being edited (sent when a change is finished).
    cpu_edit: Option<crate::cpupower::CpuLimitSettings>,
    new_app_exe: String,
    new_app_w: u32,
    /// Last CPU settings seen in a snapshot (to notice changes made elsewhere).
    cpu_seen: Option<crate::cpupower::CpuLimitSettings>,
}

fn spawn(ctx: &egui::Context, demo: bool, no_mmio: bool, is_hidden: Arc<std::sync::atomic::AtomicBool>) -> Worker {
    let c = ctx.clone();
    Worker::spawn(move || crate::open_smc(demo, no_mmio), move || c.request_repaint(), is_hidden, no_mmio)
}

/// Mac model identifier from the firmware (registry), e.g. "MacBookPro16,1".
fn mac_model_id() -> String {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
        let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let key = wide("HARDWARE\\DESCRIPTION\\System\\BIOS");
        let val = wide("SystemProductName");
        let mut buf = [0u16; 128];
        let mut size: u32 = (buf.len() * 2) as u32;
        let rc = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            val.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut core::ffi::c_void,
            &mut size,
        );
        if rc == 0 {
            let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            return String::from_utf16_lossy(&buf[..n]).trim().to_string();
        }
        String::new()
    }
    #[cfg(not(windows))]
    String::new()
}

fn friendly_model(id: &str) -> String {
    let name = match id {
        "MacBookPro16,1" | "MacBookPro16,4" => "MacBook Pro 16\" (2019)",
        "MacBookPro15,1" | "MacBookPro15,3" => "MacBook Pro 15\" (2018/2019)",
        "MacBookPro15,2" | "MacBookPro15,4" => "MacBook Pro 13\" (2018/2019)",
        "MacBookPro16,2" | "MacBookPro16,3" => "MacBook Pro 13\" (2020)",
        "MacBookAir8,1" | "MacBookAir8,2" | "MacBookAir9,1" => "MacBook Air",
        "iMac20,1" | "iMac20,2" => "iMac 27\" (2020)",
        "iMacPro1,1" => "iMac Pro",
        "Macmini8,1" => "Mac mini (2018)",
        "MacPro7,1" => "Mac Pro (2019)",
        _ => "",
    };
    if !name.is_empty() {
        name.to_string()
    } else if !id.is_empty() {
        id.to_string()
    } else {
        "WMF Control".to_string()
    }
}

fn temp_color(c: f64) -> Color32 {
    let p = pal();
    if c > 82.0 {
        p.bad
    } else if c >= 65.0 {
        p.warn
    } else {
        p.good
    }
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, demo: bool, no_mmio: bool, start_minimized: bool) -> Self {
        let cfg = Config::load();
        let ctx = cc.egui_ctx.clone();
        theme::install_fonts(&ctx);
        theme::set_accent(cfg.accent);
        theme::apply(&ctx);
        let win = WindowCtl::new(!cfg.no_minimize_to_tray, start_minimized);
        if let Some(h) = hwnd_of(cc) {
            win.hwnd.store(h, Ordering::Relaxed);
            if start_minimized {
                win.hide();
            }
        }
        let worker = spawn(&ctx, demo, no_mmio, win.hidden.clone());
        let worker_slot = Arc::new(Mutex::new(worker.clone()));
        let has_tray = crate::tray::install(worker_slot.clone(), win.clone(), ctx.clone());
        // Restarts the program automatically if the fan worker or the UI gets stuck.
        crate::watchdog::spawn(win.clone(), demo);
        let autostart = autostart_is_enabled();
        if autostart {
            let _ = set_autostart(true);
        }
        App {
            worker,
            worker_slot,
            demo,
            no_mmio,
            editor: None,
            fahrenheit: cfg.fahrenheit,
            show_all: cfg.show_all_sensors,
            minimize_to_tray: !cfg.no_minimize_to_tray,
            start_minimized: cfg.start_minimized,
            autostart,
            autostart_err: None,
            poll_ms: cfg.poll_ms,
            ctx,
            win,
            has_tray,
            last_tray_refresh: std::time::Instant::now(),
            view_battery: false,
            tab: Tab::Fans,
            model_id: mac_model_id(),
            log_tail: Vec::new(),
            // (checked: right after boot the clock may be smaller than 10 s)
            log_read_at: std::time::Instant::now()
                .checked_sub(std::time::Duration::from_secs(10))
                .unwrap_or_else(std::time::Instant::now),
            accent: cfg.accent,
            cpu_edit: None,
            new_app_exe: String::new(),
            new_app_w: 20,
            cpu_seen: None,
        }
    }

    fn send_prefs(&self) {
        let _ = self.worker.tx.send(Command::SetPrefs {
            fahrenheit: self.fahrenheit,
            show_all: self.show_all,
            tray: self.minimize_to_tray,
        });
    }

    fn fmt_value(&self, kind: Kind, v: f64) -> String {
        match kind {
            Kind::Temperature if self.fahrenheit => format!("{:.0} °F", v * 9.0 / 5.0 + 32.0),
            Kind::Temperature => format!("{v:.0} °C"),
            Kind::Power => format!("{v:.2} W"),
            Kind::Voltage => format!("{v:.2} V"),
            Kind::Current => format!("{v:.2} A"),
        }
    }

    fn fmt_temp(&self, c: f64) -> String {
        self.fmt_value(Kind::Temperature, c)
    }

    fn restart(&mut self, demo: bool) {
        self.worker.shutdown();
        self.demo = demo;
        self.worker = spawn(&self.ctx, demo, self.no_mmio, self.win.hidden.clone());
        *lk(&self.worker_slot) = self.worker.clone();
    }

    fn editing_battery(&self, snap: &Snapshot) -> bool {
        self.view_battery && snap.battery_enabled
    }

    /// Fan mode of the settings set shown in the Fans tab (AC or battery).
    fn shown_mode(&self, snap: &Snapshot, fan_index: u8) -> FanMode {
        let set = if self.editing_battery(snap) { &snap.modes_battery } else { &snap.modes_ac };
        set.get(&fan_index).cloned().unwrap_or_default()
    }

    fn send_mode(&self, fan_index: u8, mode: FanMode, battery: bool) {
        let cmd = if battery { Command::SetBatteryMode(fan_index, mode) } else { Command::SetMode(fan_index, mode) };
        let _ = self.worker.tx.send(cmd);
    }

    fn mode_label(&self, mode: &FanMode, snap: &Snapshot) -> String {
        match mode {
            FanMode::Auto => tr("Auto (system)", "Auto (systém)").into(),
            FanMode::Constant { rpm } => format!("{} {rpm:.0} RPM", tr("Constant", "Pevne")),
            FanMode::Sensor { key, low, high } => {
                let name = snap.sensors.iter().find(|s| &s.key == key).map(|s| s.name.as_str()).unwrap_or(key);
                format!("{name} {} -> {}", self.fmt_temp(*low), self.fmt_temp(*high))
            }
        }
    }

    /// One-line summary of a settings set for the Profiles card.
    fn set_summary(&self, snap: &Snapshot, battery: bool) -> String {
        let profile = if battery { snap.battery_profile } else { snap.ac_profile };
        let modes = if battery { &snap.modes_battery } else { &snap.modes_ac };
        let mut s = profile_name(profile).to_string();
        if profile == Profile::Custom {
            s += &format!(" · {}", prediction_name(snap.predictive.mode));
            if let Some(m) = modes.values().next() {
                s += &format!("\n{}", self.mode_label(m, snap));
            }
        }
        s
    }

    fn refresh_log_tail(&mut self) {
        use std::io::{Read, Seek, SeekFrom};
        if self.log_read_at.elapsed() < std::time::Duration::from_secs(2) {
            return;
        }
        self.log_read_at = std::time::Instant::now();
        let Ok(mut f) = std::fs::File::open(crate::log::path()) else { return };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        let _ = f.seek(SeekFrom::Start(len.saturating_sub(6000)));
        let mut buf = Vec::new();
        let _ = f.read_to_end(&mut buf);
        let text = String::from_utf8_lossy(&buf);
        let mut lines: Vec<String> = text
            .lines()
            .rev()
            .filter(|l| !l.trim().is_empty())
            .take(5)
            .map(|l| {
                // "2026-11-30 12:00:00.123 [INFO ] message" -> "12:00:00  message"
                match (l.get(11..19), l.find("] ")) {
                    (Some(time), Some(i)) if l.as_bytes().first().is_some_and(|b| b.is_ascii_digit()) => {
                        format!("{time}  {}", &l[i + 2..])
                    }
                    _ => l.to_string(),
                }
            })
            .collect();
        lines.reverse();
        self.log_tail = lines;
    }

    // --------------------------------------------------------------- header ----

    fn header_ui(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        let p = pal();
        ui.horizontal(|ui| {
            ui.label(bold(friendly_model(&self.model_id), 26.0).color(p.txt));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(l) = theme::segmented(ui, crate::i18n::current(), &[(Lang::Sk, "SK"), (Lang::En, "EN")], false) {
                    crate::i18n::set(l);
                    let _ = self.worker.tx.send(Command::SetLanguage(Some(l)));
                }
                if let Some(a) = theme::accent_switch(ui, snap.accent) {
                    let _ = self.worker.tx.send(Command::SetAccent(a));
                }
                theme::pill(ui, p.good, "admin");
                let cpu = crate::cpupower::status();
                if cpu.turbo_off {
                    theme::pill(ui, p.warn, tr("Turbo off", "Turbo vypnuté")).on_hover_text(tr(
                        "Turbo Boost is switched off - by the switch, the temperature or an application profile (CPU limit tab).",
                        "Turbo Boost je vypnutý - prepínačom, kvôli teplote alebo profilom aplikácie (záložka Limit CPU).",
                    ));
                }
                if cpu.power.applied_w > 0 {
                    theme::pill(ui, p.warn, &format!("CPU max {} W", cpu.power.applied_w)).on_hover_text(tr(
                        "The CPU power is limited (CPU limit tab).",
                        "Príkon CPU je obmedzený (záložka Limit CPU).",
                    ));
                }
                if cpu.applied_mhz > 0 && cpu.applied_mhz < crate::cpupower::cpu_info().base_mhz {
                    theme::pill(ui, p.warn, &format!("{} {} MHz", tr("CPU limit", "Limit CPU"), cpu.applied_mhz)).on_hover_text(tr(
                        "The CPU clock is limited (too hot, or an application profile). See the CPU limit tab.",
                        "Frekvencia CPU je obmedzená (príliš teplo alebo profil aplikácie). Pozri záložku Limit CPU.",
                    ));
                }
                let (dot, src) = if snap.on_battery { (p.warn, tr("Battery", "Batéria")) } else { (p.good, tr("AC power", "Adaptér")) };
                theme::pill(ui, dot, src);
                let (dot, g) = match snap.guard_level {
                    2 => (p.bad, tr("Guard: fans at max", "Tepelná ochrana: ventilátory na max")),
                    1 => (p.warn, tr("Guard: raising speed", "Tepelná ochrana: zvyšuje otáčky")),
                    _ => (p.good, tr("Thermal guard: ready", "Tepelná ochrana: pripravená")),
                };
                theme::pill(ui, dot, g).on_hover_text(tr(
                    "Always on, in every profile:\n- from 82 °C the fans speed up\n- at 90 °C they reach maximum\n- at 92 °C all fans go to maximum immediately",
                    "Zapnutá vždy, v každom profile:\n- od 82 °C ventilátory zrýchľujú\n- pri 90 °C sú na maxime\n- pri 92 °C okamžite všetky na maximum",
                ));
            });
        });
        let mut sub = format!("WMF-LCK v{}", crate::VERSION);
        if !self.model_id.is_empty() {
            sub += &format!("  ·  {}", self.model_id);
        }
        if !snap.transport.is_empty() {
            sub += &format!("  ·  SMC: {}", snap.transport);
        }
        if snap.hottest > 0.0 {
            sub += &format!("  ·  {} {} ({})", tr("Hottest:", "Najteplejší:"), self.fmt_temp(snap.hottest), snap.hottest_name);
        }
        ui.label(RichText::new(sub).color(p.dim).size(13.0));
    }

    // ------------------------------------------------------------ left side ----

    fn left_ui(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        if let Some(t) = theme::segmented(
            ui,
            self.tab,
            &[(Tab::Fans, tr("Fans", "Ventilátory")), (Tab::Sensors, tr("Sensors", "Senzory")), (Tab::Cpu, tr("CPU limit", "Limit CPU"))],
            true,
        ) {
            self.tab = t;
        }
        ui.add_space(8.0);
        egui::ScrollArea::vertical().id_salt("left_scroll").auto_shrink([false, false]).show(ui, |ui| match self.tab {
            Tab::Fans => self.fans_ui(ui, snap),
            Tab::Sensors => self.sensors_ui(ui, snap),
            Tab::Cpu => self.cpu_ui(ui, snap),
        });
    }

    fn fan_card(&mut self, ui: &mut egui::Ui, f: &FanState, snap: &Snapshot, editing_battery: bool, editing_active: bool, shown_profile: Profile) {
        let p = pal();
        let mode = self.shown_mode(snap, f.index);
        let gauge_col = if snap.guard_level == 2 { p.bad } else { p.acc };
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{} {}", tr("Fan", "Ventilátor"), f.index + 1)).color(p.dim).size(15.0));
                ui.add_space(6.0);
                if theme::chip(ui, tr("Edit curve", "Upraviť krivku"), false).clicked() {
                    self.editor = Some(editor_for(f, &mode, snap, editing_battery));
                }
                if mode != FanMode::Auto
                    && theme::chip(ui, "Auto", false)
                        .on_hover_text(tr("This fan follows the system (SMC) in the Predictive profile.", "Tento ventilátor v profile Prediktívny riadi systém (SMC)."))
                        .clicked()
                {
                    self.send_mode(f.index, FanMode::Auto, editing_battery);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(bold(format!("{:.0} RPM", f.actual), 26.0).color(gauge_col));
                });
            });
            let target = if editing_active { f.requested } else { None };
            theme::fan_gauge(ui, f.default_min.min(f.max), f.max, f.actual, target, tr("target", "cieľ"), gauge_col);
            let col = if mode == FanMode::Auto { p.dim } else { p.good };
            let text = format!("{}  {}", tr("Curve:", "Krivka:"), self.mode_label(&mode, snap));
            ui.add(egui::Label::new(RichText::new(text).color(col).size(13.0)).truncate());
            if let Some(b) = f.predictive_boost.filter(|_| editing_active) {
                ui.label(RichText::new(format!("{} +{b:.0} °C", tr("Prediction adds", "Predikcia pridáva"))).color(p.acc).size(12.0));
            }
            if shown_profile != Profile::Custom && mode != FanMode::Auto {
                ui.label(
                    RichText::new(format!(
                        "{} „{}“.",
                        tr("The curve is used only in the profile", "Krivka sa použije len v profile"),
                        profile_name(Profile::Custom)
                    ))
                    .color(p.dim)
                    .size(12.0),
                );
            }
        });
    }

    fn fans_ui(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        let p = pal();
        let editing_battery = self.editing_battery(snap);
        let editing_active = !snap.battery_enabled || editing_battery == snap.on_battery;
        let shown_profile = if editing_battery { snap.battery_profile } else { snap.ac_profile };

        if snap.battery_enabled {
            let which = if editing_battery { tr("battery", "batériu") } else { tr("AC power", "adaptér") };
            let state = if editing_active { tr("active now", "práve aktívne") } else { tr("not active now", "teraz neaktívne") };
            ui.label(RichText::new(format!("{} {which} ({state})", tr("Editing settings for", "Upravuješ nastavenia pre"))).color(p.acc).size(13.0));
            ui.add_space(4.0);
        }
        if snap.fans.is_empty() {
            ui.label(RichText::new(tr("No fans found.", "Nenašli sa žiadne ventilátory.")).color(p.dim));
        }
        // two fan cards side by side when there is room
        if snap.fans.len() >= 2 && ui.available_width() >= 700.0 {
            for pair in snap.fans.chunks(2) {
                ui.columns(2, |cs| {
                    for (i, f) in pair.iter().enumerate() {
                        self.fan_card(&mut cs[i], f, snap, editing_battery, editing_active, shown_profile);
                    }
                });
                ui.add_space(10.0);
            }
        } else {
            for f in &snap.fans {
                self.fan_card(ui, f, snap, editing_battery, editing_active, shown_profile);
                ui.add_space(10.0);
            }
        }

        // ---- profile + prediction "presets" ----
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(tr("Profile:", "Profil:")).color(p.dim).size(13.0));
            for (pr, hint) in [
                (Profile::Auto, tr("Fans controlled by the system (SMC), like in macOS.", "Ventilátory riadi systém (SMC) ako v macOS.")),
                (
                    Profile::Custom,
                    tr(
                        "Fans follow the curves above. Prediction spins them up earlier when the CPU starts working hard.",
                        "Ventilátory podľa kriviek vyššie. Predikcia ich roztočí skôr, keď CPU začne naplno pracovať.",
                    ),
                ),
                (Profile::Silent, tr("Fans at minimum. The thermal guard still speeds them up from 82 °C.", "Ventilátory na minime. Tepelná ochrana ich aj tak zrýchli od 82 °C.")),
                (Profile::FullBlast, tr("All fans at maximum.", "Všetky ventilátory na maximum.")),
            ] {
                if theme::chip(ui, profile_name(pr), shown_profile == pr).on_hover_text(hint).clicked() {
                    let cmd = if editing_battery { Command::SetBatteryProfile(pr) } else { Command::SetAcProfile(pr) };
                    let _ = self.worker.tx.send(cmd);
                }
            }
        });
        if shown_profile == Profile::Custom {
            ui.add_space(2.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(tr("Prediction:", "Predikcia:")).color(p.dim).size(13.0)).on_hover_text(tr(
                    "How much earlier the fans react to CPU load (adds up to +10 / +14 / +18 °C to the curve input). Shared by AC and battery settings.",
                    "O koľko skôr ventilátory reagujú na záťaž CPU (ku krivke pridá najviac +10 / +14 / +18 °C). Spoločné pre adaptér aj batériu.",
                ));
                for m in [PredictiveMode::Off, PredictiveMode::Silent, PredictiveMode::Balanced, PredictiveMode::Aggressive] {
                    if theme::chip(ui, prediction_name(m), snap.predictive.mode == m).clicked() {
                        let _ = self.worker.tx.send(Command::SetPredictiveMode(m));
                    }
                }
            });
        }
        ui.add_space(4.0);
        let pr = &snap.predictive;
        let note = if shown_profile != Profile::Custom {
            match shown_profile {
                Profile::Auto => tr("Auto: the system (SMC) controls the fans; the thermal guard steps in only if it is too slow.", "Auto: ventilátory riadi systém (SMC); tepelná ochrana zasiahne, len ak je príliš pomalý."),
                Profile::Silent => tr("Silent: fans at minimum until the thermal guard steps in (from 82 °C).", "Tichý: ventilátory na minime, kým nezasiahne tepelná ochrana (od 82 °C)."),
                _ => tr("Full Blast: every fan at maximum.", "Naplno: všetky ventilátory na maxime."),
            }
            .to_string()
        } else if pr.mode == PredictiveMode::Off {
            tr("Prediction off: the curves use the real temperature only.", "Predikcia vypnutá: krivky používajú len skutočnú teplotu.").to_string()
        } else if pr.boost_c > 0.5 {
            format!(
                "{} {} -> {} {} (+{:.0} °C)  ·  {} {:.1} W, {} {:.0} %",
                tr("Real", "Skutočná"),
                self.fmt_temp(pr.raw_temp),
                tr("curve input", "pre krivku"),
                self.fmt_temp(pr.predicted_temp),
                pr.boost_c,
                tr("CPU", "CPU"),
                pr.cpu_power_w,
                tr("load", "záťaž"),
                pr.cpu_load_pct
            )
        } else {
            format!(
                "{}  ·  {} {:.1} W, {} {:.0} %, {} {:.2} °C/W",
                tr("Prediction standing by (CPU not under load)", "Predikcia čaká (CPU nie je zaťažené)"),
                tr("CPU", "CPU"),
                pr.cpu_power_w,
                tr("load", "záťaž"),
                pr.cpu_load_pct,
                tr("calibrated", "kalibrácia"),
                pr.adapted_gain
            )
        };
        ui.add(egui::Label::new(RichText::new(note).color(p.dim).size(12.0)).wrap());
        ui.add(
            egui::Label::new(
                RichText::new(tr(
                    "Thermal guard (always on): from 82 °C the fans speed up, at 90 °C maximum, at 92 °C all fans at maximum immediately.",
                    "Tepelná ochrana (vždy zapnutá): od 82 °C ventilátory zrýchľujú, pri 90 °C maximum, pri 92 °C okamžite všetky na maximum.",
                ))
                .color(p.dim)
                .size(12.0),
            )
            .wrap(),
        );
    }

    fn sensors_ui(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        let p = pal();
        let mut all = self.show_all;
        if theme::toggle(ui, &mut all, tr("Show all sensors", "Zobraziť všetky senzory")).changed() {
            self.show_all = all;
            self.send_prefs();
        }
        ui.add_space(6.0);
        for kind in [Kind::Temperature, Kind::Power, Kind::Voltage, Kind::Current] {
            let mut items: Vec<_> = snap.sensors.iter().filter(|s| s.kind == kind).collect();
            if !self.show_all {
                items.retain(|s| is_primary_sensor(s));
            }
            if items.is_empty() {
                continue;
            }
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(bold(kind.title(), 15.0).color(p.txt));
                ui.add_space(2.0);
                // as many columns as fit (about 270 px each), filled top to bottom
                let cols = ((ui.available_width() / 270.0).floor() as usize).clamp(1, 4).min(items.len().max(1));
                let per_col = items.len().div_ceil(cols);
                ui.columns(cols, |cs| {
                    for (ci, col) in cs.iter_mut().enumerate() {
                        col.spacing_mut().item_spacing.y = 2.0;
                        for (ri, s) in items.iter().skip(ci * per_col).take(per_col).enumerate() {
                            let value = self.fmt_value(kind, s.value);
                            let vcol = if kind == Kind::Temperature { temp_color(s.value) } else { p.txt };
                            sensor_row(col, ri, &s.name, &s.key, &value, vcol);
                        }
                    }
                });
            });
            ui.add_space(10.0);
        }
    }

    // ------------------------------------------------------------- CPU tab ----

    fn cpu_ui(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        let p = pal();
        let st = crate::cpupower::status();
        // adopt changes made elsewhere (tray menu, power source switch)
        if self.cpu_seen.as_ref() != Some(&snap.cpu_limit) {
            self.cpu_seen = Some(snap.cpu_limit.clone());
            self.cpu_edit = None;
        }
        let mut c = self.cpu_edit.clone().unwrap_or_else(|| snap.cpu_limit.clone());
        let mut commit = false;
        let committed = |r: &egui::Response| r.drag_stopped() || (r.changed() && !r.dragged());
        let info = crate::cpupower::cpu_info();
        let cores = crate::rapl::cores();
        let ghz = |w: u32| crate::rapl::estimate_mhz(w as f64, cores, info.turbo_mhz);
        let est_short = |w: u32| format!("≈ {:.1} GHz", ghz(w).0 as f64 / 1000.0);
        let est_long = |w: u32| {
            let (all, one) = ghz(w);
            format!(
                "≈ {:.1} GHz {} · {} {:.1} GHz {}",
                all as f64 / 1000.0,
                tr("all cores", "všetky jadrá"),
                tr("up to", "až"),
                one as f64 / 1000.0,
                tr("one core", "jedno jadro")
            )
        };
        let now_txt = {
            let w = snap.cpu_watts.map(|w| format!("{w:.1} W")).unwrap_or_else(|| "– W".into());
            let f = snap.cpu_mhz.map(|m| format!("{:.2} GHz", m / 1000.0)).unwrap_or_else(|| "– GHz".into());
            format!("{w} · {f}")
        };

        // ---- status ----
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr("CPU now", "CPU teraz")).color(p.dim).size(15.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(bold(&now_txt, 22.0).color(p.txt));
                });
            });
            let applied = st.power.applied_w;
            let limit_line = if applied > 0 {
                let why = if applied == st.thermal_w {
                    tr("thermal limit", "tepelný limit")
                } else if applied == st.app_w {
                    tr("application", "aplikácia")
                } else if snap.on_battery {
                    tr("battery", "batéria")
                } else {
                    tr("adapter", "adaptér")
                };
                format!("{} max {applied} W ({}) - {why}", tr("Limit in effect:", "Platný limit:"), est_short(applied))
            } else if st.applied_mhz > 0 || st.turbo_off {
                format!("{} max {} MHz", tr("Limit in effect:", "Platný limit:"), effective_cap(&st))
            } else {
                format!("{} {}", tr("Limit in effect:", "Platný limit:"), tr("none (Apple's own limits)", "žiadny (limity Apple)"))
            };
            ui.label(bold(limit_line, 14.0).color(if applied > 0 || st.turbo_off { p.warn } else { p.good }));
            let thermal = if !st.thermal_active {
                tr("not active", "neaktívny").to_string()
            } else if st.thermal_w > 0 {
                format!("max {} W ({})", st.thermal_w, est_short(st.thermal_w))
            } else {
                format!("{} {} MHz", tr("Turbo off, max", "turbo vyp., max"), st.thermal_mhz)
            };
            let mut line = format!(
                "{} {} ({})  ·  {} {}",
                tr("Hottest:", "Najteplejší:"),
                self.fmt_temp(snap.hottest),
                snap.hottest_name,
                tr("thermal limit:", "tepelný limit:"),
                thermal
            );
            if st.app_w > 0 {
                line += &format!(
                    "  ·  {} {} max {} W",
                    tr("application:", "aplikácia:"),
                    st.foreground_exe.as_deref().unwrap_or("?"),
                    st.app_w
                );
            }
            ui.label(RichText::new(line).color(p.dim).size(12.0));
            if let Some(e) = &st.error {
                ui.label(RichText::new(e).color(p.bad).size(12.0));
            }
            if self.demo {
                ui.label(RichText::new(tr("Demo mode never changes the CPU.", "Ukážkový režim CPU nemení.")).color(p.dim).size(12.0));
            }
        });
        ui.add_space(10.0);

        // ---- Turbo Boost ----
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(bold("Turbo Boost", 15.0).color(p.txt));
                if st.turbo_off && c.turbo_enabled {
                    ui.label(
                        RichText::new(tr("off for now - temperature / application limit", "dočasne vypnutý - teplota / limit aplikácie"))
                            .color(p.warn)
                            .size(13.0),
                    );
                } else if st.turbo_off {
                    ui.label(RichText::new(tr("off right now", "teraz vypnutý")).color(p.warn).size(13.0));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::toggle(ui, &mut c.turbo_enabled, tr("On", "Zapnutý")).changed() {
                        commit = true;
                    }
                });
            });
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "{} {:.1} GHz {} {}",
                        tr("Off: the CPU stays at its base clock", "Vypnutý: CPU beží najviac na základnej frekvencii"),
                        info.base_mhz as f64 / 1000.0,
                        tr("- much cooler and quieter, less performance in heavy work.", "- oveľa chladnejšie a tichšie, menej výkonu pri náročnej práci."),
                        tr(
                            "Applies on adapter and battery; quitting WMF Control restores the original Windows setting.",
                            "Platí na adaptéri aj na batérii; po ukončení WMF Control sa vráti pôvodné nastavenie Windows.",
                        )
                    ))
                    .color(p.dim)
                    .size(12.0),
                )
                .wrap(),
            );
        });
        ui.add_space(10.0);

        // ---- CPU power limit ----
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let ps = &st.power;
            // 10-45 W are real limits (45 W = TDP of the i9-9980HK); the last notch
            // means "no limit from WMF" - Apple's own limits apply (55-80+ W)
            let hi = 46u32;
            let lo = crate::rapl::MIN_W;
            let usable = ps.available && !ps.locked;
            let presets: [(&str, u32); 6] = [
                (tr("Battery 10 W", "Batéria 10 W"), 10),
                (tr("Quiet 15 W", "Tichý 15 W"), 15),
                (tr("Balanced 20 W", "Vyvážený 20 W"), 20),
                (tr("Performance 30 W", "Výkon 30 W"), 30),
                (tr("TDP 45 W", "TDP 45 W"), 45),
                (tr("Apple (no limit)", "Apple (bez limitu)"), 0),
            ];
            ui.horizontal(|ui| {
                ui.label(bold(tr("CPU power limit", "Obmedzenie príkonu CPU"), 15.0).color(p.txt));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(bold(format!("{} {now_txt}", tr("now", "teraz")), 14.0).color(p.txt));
                });
            });
            ui.add(
                egui::Label::new(
                    RichText::new(tr(
                        "How many watts the processor may draw. It still boosts as high as it can, just never above this power - lower = cooler and quieter, everyday work barely changes. Apple = WMF sets no limit and Apple's own limits apply: up to ~80 W for a short time, ~55-65 W sustained.",
                        "Koľko wattov smie procesor brať. Stále boostuje tak vysoko, ako sa dá, len nikdy nad tento príkon - nižšie = chladnejšie a tichšie, bežná práca sa takmer nezmení. Apple = WMF nič neobmedzuje a platia limity Apple: krátko až ~80 W, dlhodobo ~55-65 W.",
                    ))
                    .color(p.dim)
                    .size(12.0),
                )
                .wrap(),
            );
            ui.add_space(6.0);
            ui.add_enabled_ui(usable, |ui| {
                // -- on AC power --
                let mut v = if c.power_w == 0 { hi } else { c.power_w.clamp(lo, hi) };
                ui.horizontal(|ui| {
                    let dot = if snap.on_battery { p.dim } else { p.good };
                    ui.label(RichText::new("●").color(dot).size(11.0));
                    ui.label(bold(tr("On AC power", "Na adaptéri"), 13.5).color(p.txt));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (txt, col) = if v >= hi {
                            (tr("Apple limit (55-80+ W)", "limit Apple (55-80+ W)").to_string(), p.good)
                        } else {
                            (format!("max {v} W"), p.warn)
                        };
                        ui.label(bold(txt, 14.0).color(col));
                    });
                });
                ui.spacing_mut().slider_width = (ui.available_width() - 20.0).max(120.0);
                let r = ui.add(egui::Slider::new(&mut v, lo..=hi).step_by(1.0).show_value(false));
                if committed(&r) {
                    c.power_w = if v >= hi { 0 } else { v };
                    commit = true;
                }
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{lo} W")).color(p.dim).size(11.5));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new("45 W · Apple").color(p.dim).size(11.5));
                    });
                });
                ui.horizontal_wrapped(|ui| {
                    for (label, w) in presets {
                        if theme::chip(ui, label, c.power_w == w).clicked() && c.power_w != w {
                            c.power_w = w;
                            v = if w == 0 { hi } else { w };
                            commit = true;
                        }
                    }
                });
                let est = if v >= hi { format!("≈ 3.2-3.9 GHz {}", tr("all cores", "všetky jadrá")) } else { est_long(v) };
                ui.label(RichText::new(format!("{} {est}", tr("Estimate:", "Odhad:"))).color(p.dim).size(12.5));

                // -- on battery --
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let dot = if snap.on_battery { p.warn } else { p.dim };
                    ui.label(RichText::new("●").color(dot).size(11.0));
                    ui.label(bold(tr("On battery", "Na batérii"), 13.5).color(p.txt));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let txt = match c.battery_power_w {
                            None => tr("same as on AC power", "rovnako ako na adaptéri").to_string(),
                            Some(0) => tr("Apple limit", "limit Apple").to_string(),
                            Some(w) => format!("max {w} W ({})", est_short(w)),
                        };
                        ui.label(bold(txt, 14.0).color(p.warn));
                    });
                });
                ui.horizontal_wrapped(|ui| {
                    if theme::chip(ui, tr("Same as AC", "Ako na adaptéri"), c.battery_power_w.is_none()).clicked()
                        && c.battery_power_w.is_some()
                    {
                        c.battery_power_w = None;
                        commit = true;
                    }
                    for (label, w) in presets {
                        if theme::chip(ui, label, c.battery_power_w == Some(w)).clicked() && c.battery_power_w != Some(w) {
                            c.battery_power_w = Some(w);
                            commit = true;
                        }
                    }
                });
            });
            ui.add_space(4.0);
            let note = if let Some(e) = &ps.error {
                Some((format!("{} {e}", tr("Not available:", "Nedostupné:")), p.bad))
            } else if ps.locked {
                Some((
                    tr(
                        "The firmware locked this register - the power limit can't be changed on this Mac.",
                        "Firmvér má tento register zamknutý - príkon sa na tomto Macu nedá zmeniť.",
                    )
                    .to_string(),
                    p.bad,
                ))
            } else if ps.available {
                let fw = if ps.programmed {
                    format!("{} PL1 {:.0} W · PL2 {:.0} W.", tr("Firmware values:", "Hodnoty firmvéru:"), ps.default_pl1_w, ps.default_pl2_w)
                } else {
                    tr(
                        "The firmware keeps its own limit elsewhere; this copy is empty until you set a limit.",
                        "Firmvér má vlastný limit inde; táto kópia registra je prázdna, kým nenastavíš obmedzenie.",
                    )
                    .to_string()
                };
                Some((
                    format!(
                        "{fw} {}",
                        tr(
                            "Written directly to the CPU (like ThrottleStop); the original value comes back on quit and is re-applied after sleep. The clock estimate is rough.",
                            "Zapisuje sa priamo do procesora (ako ThrottleStop); po ukončení programu sa vráti pôvodná hodnota a po prebudení zo spánku sa obmedzenie nastaví znova. Odhad frekvencie je približný.",
                        )
                    ),
                    p.dim,
                ))
            } else if self.demo {
                None
            } else {
                Some((tr("Looking for the power register...", "Hľadám register príkonu...").to_string(), p.dim))
            };
            if let Some((t, col)) = note {
                ui.add(egui::Label::new(RichText::new(t).color(col).size(12.0)).wrap());
            }
        });
        ui.add_space(10.0);

        // ---- thermal limit ----
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(bold(tr("Thermal CPU limit", "Tepelný limit CPU"), 15.0).color(p.txt));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::toggle(ui, &mut c.thermal_enabled, tr("On", "Zapnuté")).changed() {
                        commit = true;
                    }
                });
            });
            ui.add(
                egui::Label::new(
                    RichText::new(tr(
                        "Last line of the thermal protection, for when the fans are already at maximum: from the start temperature the CPU power is lowered step by step, down to the minimum at the end temperature. It is released 4 °C below the start.",
                        "Posledná línia tepelnej ochrany, keď sú ventilátory už na maxime: od začiatočnej teploty sa príkon CPU postupne znižuje až na minimum pri koncovej teplote. Uvoľní sa o 4 °C pod začiatkom.",
                    ))
                    .color(p.dim)
                    .size(12.0),
                )
                .wrap(),
            );
            ui.add_space(4.0);
            ui.add_enabled_ui(c.thermal_enabled, |ui| {
                let r = ui.add(egui::Slider::new(&mut c.start_c, 60.0..=97.0).step_by(1.0).suffix(" °C").text(tr("start", "začiatok")));
                commit |= committed(&r);
                let lo_c = c.start_c + 1.0;
                c.max_c = c.max_c.max(lo_c);
                let r = ui.add(egui::Slider::new(&mut c.max_c, lo_c..=100.0).step_by(1.0).suffix(" °C").text(tr("end", "koniec")));
                commit |= committed(&r);
                ui.horizontal(|ui| {
                    let r = ui.add(
                        egui::Slider::new(&mut c.thermal_start_w, crate::rapl::MIN_W..=60)
                            .step_by(1.0)
                            .suffix(" W")
                            .text(tr("power at start", "príkon na začiatku")),
                    );
                    commit |= committed(&r);
                    ui.label(RichText::new(est_short(c.thermal_start_w)).color(p.dim).size(12.5));
                });
                c.thermal_min_w = c.thermal_min_w.min(c.thermal_start_w);
                ui.horizontal(|ui| {
                    let r = ui.add(
                        egui::Slider::new(&mut c.thermal_min_w, crate::rapl::MIN_W..=c.thermal_start_w)
                            .step_by(1.0)
                            .suffix(" W")
                            .text(tr("power at end", "príkon na konci")),
                    );
                    commit |= committed(&r);
                    ui.label(RichText::new(est_short(c.thermal_min_w)).color(p.dim).size(12.5));
                });
            });
            ui.label(
                RichText::new(format!(
                    "{} {:.0} °C: max {} W ({}) → {} {:.0} °C: max {} W ({}).",
                    tr("At", "Pri"),
                    c.start_c,
                    c.thermal_start_w,
                    est_short(c.thermal_start_w),
                    tr("at", "pri"),
                    c.max_c,
                    c.thermal_min_w,
                    est_short(c.thermal_min_w),
                ))
                .color(p.txt)
                .size(12.5),
            );
            let fallback = !st.power_ok && !self.demo && (st.power.error.is_some() || st.power.locked);
            let note = if fallback {
                format!(
                    "{} {:.1} GHz.",
                    tr(
                        "The power register is not available, so the fallback applies: Turbo off at the start temperature and the clock down to",
                        "Register príkonu nie je dostupný, platí náhradné riešenie: pri začiatočnej teplote sa vypne turbo a frekvencia klesne až na",
                    ),
                    c.min_mhz as f64 / 1000.0
                )
            } else {
                tr(
                    "Fans reach maximum at 90 °C. Default: 45 W at 88 °C down to 15 W at 95 °C - keeps the chips well below 98 °C.",
                    "Ventilátory sú na maxime pri 90 °C. Predvolené: 45 W pri 88 °C až 15 W pri 95 °C - drží čipy bezpečne pod 98 °C.",
                )
                .to_string()
            };
            ui.add(egui::Label::new(RichText::new(note).color(if fallback { p.warn } else { p.dim }).size(12.0)).wrap());
            if theme::chip(ui, tr("Restore defaults", "Predvolené hodnoty"), false).clicked() {
                let d = crate::cpupower::CpuLimitSettings::default();
                c.thermal_enabled = d.thermal_enabled;
                c.start_c = d.start_c;
                c.max_c = d.max_c;
                c.thermal_start_w = d.thermal_start_w;
                c.thermal_min_w = d.thermal_min_w;
                c.min_mhz = d.min_mhz;
                commit = true;
            }
        });
        ui.add_space(10.0);

        // ---- limit per application ----
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(bold(tr("Limit per application", "Obmedzenie podľa aplikácie"), 15.0).color(p.txt));
            ui.add(
                egui::Label::new(
                    RichText::new(tr(
                        "While the application is in the foreground, the CPU does not draw more than the given power (e.g. a game that does not need full boost - cooler and quieter). The lowest of all limits wins.",
                        "Kým je aplikácia v popredí, CPU nebude brať viac než zadaný príkon (napr. hra, ktorá nepotrebuje plný boost - chladnejšie a tichšie). Platí najnižší zo všetkých limitov.",
                    ))
                    .color(p.dim)
                    .size(12.0),
                )
                .wrap(),
            );
            ui.add_space(4.0);
            let mut remove = None;
            for (exe, w) in &c.app_watts {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(exe).color(p.txt).size(13.0));
                    ui.label(RichText::new(format!("max {w} W")).color(p.acc).size(13.0));
                    ui.label(RichText::new(est_short(*w)).color(p.dim).size(12.5));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::chip(ui, tr("Remove", "Odstrániť"), false).clicked() {
                            remove = Some(exe.clone());
                        }
                    });
                });
            }
            if let Some(r) = remove {
                c.app_watts.remove(&r);
                commit = true;
            }
            if c.app_watts.is_empty() {
                ui.label(RichText::new(tr("No applications yet.", "Zatiaľ žiadne aplikácie.")).color(p.dim).size(12.0));
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.new_app_exe).hint_text(tr("game.exe", "hra.exe")).desired_width(170.0));
                ui.add(egui::DragValue::new(&mut self.new_app_w).range(crate::rapl::MIN_W..=45).speed(0.3).suffix(" W"));
                ui.label(RichText::new(est_short(self.new_app_w)).color(p.dim).size(12.5));
                if theme::chip(ui, tr("Add", "Pridať"), false).clicked() {
                    let mut name = self.new_app_exe.trim().to_string();
                    if !name.is_empty() {
                        if !name.to_ascii_lowercase().ends_with(".exe") {
                            name += ".exe";
                        }
                        c.app_watts.insert(name, self.new_app_w);
                        self.new_app_exe.clear();
                        commit = true;
                    }
                }
            });
            ui.label(
                RichText::new(tr(
                    "Tip: the exact name is shown in Task Manager -> Details.",
                    "Tip: presný názov nájdeš v Správcovi úloh -> Podrobnosti.",
                ))
                .color(p.dim)
                .size(12.0),
            );
        });

        if commit {
            let _ = self.worker.tx.send(Command::SetCpuLimit(c.clone()));
        }
        self.cpu_edit = Some(c);
    }

    // ----------------------------------------------------------- right side ----

    fn live_ui(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        let p = pal();
        egui::ScrollArea::vertical().id_salt("live_scroll").auto_shrink([false, false]).show(ui, |ui| {
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(bold(tr("Live values", "Živé hodnoty"), 17.0).color(p.txt));
                ui.add_space(4.0);
                let h = &snap.history;
                let series = |f: fn(&crate::control::Sample) -> f32| h.iter().map(f).collect::<Vec<f32>>();
                let cpu_v = if snap.cpu_temp > 0.0 { self.fmt_temp(snap.cpu_temp) } else { "–".into() };
                theme::spark(ui, tr("CPU temperature", "Teplota CPU"), &cpu_v, &series(|s| s.cpu), p.orange);
                let (gpu_t, gpu_v) = match snap.gpu_temp {
                    Some(g) => (tr("dGPU temperature", "Teplota dGPU"), self.fmt_temp(g)),
                    None => (tr("dGPU temperature (off)", "Teplota dGPU (vypnutá)"), "–".to_string()),
                };
                theme::spark(ui, gpu_t, &gpu_v, &series(|s| s.gpu), p.acc);
                // one graph for both fans: average of the fans that report a speed
                let avg = |v: &[f32]| {
                    let ok: Vec<f32> = v.iter().copied().filter(|x| x.is_finite() && *x > 0.0).collect();
                    if ok.is_empty() { f32::NAN } else { ok.iter().sum::<f32>() / ok.len() as f32 }
                };
                let fan_series: Vec<f32> = h.iter().map(|s| avg(&s.fans)).collect();
                let now: Vec<f32> = snap.fans.iter().map(|f| f.actual as f32).collect();
                let now_avg = avg(&now);
                let fan_v = if now_avg.is_finite() { format!("{now_avg:.0} RPM") } else { "–".into() };
                let fan_t = match snap.fans.len() {
                    0 | 1 => tr("Fan", "Ventilátor").to_string(),
                    _ => format!(
                        "{} ({})",
                        tr("Fans", "Ventilátory"),
                        snap.fans.iter().map(|f| format!("{:.0}", f.actual)).collect::<Vec<_>>().join(" / ")
                    ),
                };
                theme::spark(ui, &fan_t, &fan_v, &fan_series, p.good);
                let mhz_v = snap.cpu_mhz.map(|m| format!("{:.2} GHz", m / 1000.0)).unwrap_or_else(|| "–".into());
                let limit = effective_cap(&crate::cpupower::status());
                let mhz_t = if limit > 0 {
                    format!("{} · {} {limit} MHz", tr("CPU clock (avg)", "Frekvencia CPU (priemer)"), tr("limit", "limit"))
                } else {
                    tr("CPU clock (avg)", "Frekvencia CPU (priemer)").to_string()
                };
                theme::spark(ui, &mhz_t, &mhz_v, &series(|s| s.mhz), p.violet);
                let w_v = snap.cpu_watts.map(|w| format!("{w:.1} W")).unwrap_or_else(|| "–".into());
                let limit_w = crate::cpupower::status().power.applied_w;
                let w_t = if limit_w > 0 {
                    format!("{} · {} {limit_w} W", tr("CPU power", "Príkon CPU"), tr("limit", "limit"))
                } else {
                    tr("CPU power", "Príkon CPU").to_string()
                };
                theme::spark(ui, &w_t, &w_v, &series(|s| s.watts), p.warn);
                ui.label(
                    RichText::new(tr("Source: Apple SMC directly - no HWiNFO needed.", "Zdroj: priamo Apple SMC – HWiNFO netreba."))
                        .color(p.dim)
                        .size(12.0),
                );
            });
            ui.add_space(12.0);
            self.profiles_card(ui, snap);
        });
    }

    fn profiles_card(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        let p = pal();
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(bold(tr("Profiles", "Profily"), 17.0).color(p.txt));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut sep = snap.battery_enabled;
                    if theme::toggle(ui, &mut sep, tr("Switch with power source", "Prepínať podľa napájania"))
                        .on_hover_text(tr(
                            "Own profile and curves on battery. The first time they start as a copy of the AC settings.",
                            "Na batérii vlastný profil a krivky. Na začiatku sa skopírujú nastavenia z adaptéra.",
                        ))
                        .changed()
                    {
                        let _ = self.worker.tx.send(Command::SetBatteryEnabled(sep));
                        self.view_battery = sep && snap.on_battery;
                    }
                });
            });
            ui.add_space(4.0);
            for battery in [false, true] {
                let (name, dot) = if battery { (tr("Battery", "Batéria"), p.warn) } else { (tr("AC power", "Adaptér"), p.good) };
                ui.horizontal(|ui| {
                    ui.label(RichText::new("●").color(dot).size(11.0));
                    ui.label(RichText::new(name).color(p.txt).size(13.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let enabled = !battery || snap.battery_enabled;
                        let selected = self.editing_battery(snap) == battery && enabled;
                        if ui
                            .add_enabled_ui(enabled, |ui| theme::chip(ui, tr("Edit", "Upraviť"), selected))
                            .inner
                            .clicked()
                        {
                            self.view_battery = battery;
                            self.tab = Tab::Fans;
                        }
                    });
                });
                let summary = if battery && !snap.battery_enabled {
                    tr("same as AC power (switching is off)", "rovnaké ako adaptér (prepínanie je vypnuté)").to_string()
                } else {
                    self.set_summary(snap, battery)
                };
                ui.label(RichText::new(summary).color(p.dim).size(12.0));
                ui.add_space(4.0);
            }
            let now = if snap.on_battery { tr("battery", "batéria") } else { tr("AC power", "adaptér") };
            ui.label(RichText::new(format!("{} {now}", tr("Power now:", "Napájanie teraz:"))).color(p.dim).size(12.0));
        });
    }

    // ---------------------------------------------------------- bottom part ----

    fn controls_ui(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        let p = pal();
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                let mut auto = self.autostart;
                if theme::toggle(ui, &mut auto, tr("Start with Windows", "Spúšťať s Windowsom"))
                    .on_hover_text(tr("Task Scheduler, starts with admin rights without a UAC prompt.", "Plánovač úloh, spustí sa s právami správcu bez UAC výzvy."))
                    .changed()
                {
                    match set_autostart(auto) {
                        Ok(()) => {
                            self.autostart = auto;
                            self.autostart_err = None;
                        }
                        Err(e) => self.autostart_err = Some(e.to_string()),
                    }
                }
                ui.add_space(10.0);
                let mut sm = self.start_minimized;
                if theme::toggle(ui, &mut sm, tr("Start hidden in tray", "Spúšťať skryté v lište")).changed() {
                    self.start_minimized = sm;
                    let _ = self.worker.tx.send(Command::SetStartMinimized(sm));
                }
                ui.add_space(10.0);
                let mut mt = self.minimize_to_tray;
                if theme::toggle(ui, &mut mt, tr("Minimize to tray", "Minimalizovať do lišty")).changed() {
                    self.minimize_to_tray = mt;
                    self.send_prefs();
                }
                ui.add_space(10.0);
                let mut f = self.fahrenheit;
                if theme::toggle(ui, &mut f, "°F").changed() {
                    self.fahrenheit = f;
                    self.send_prefs();
                }
                ui.add_space(10.0);
                ui.label(RichText::new(tr("Tray icon:", "Ikona v lište:")).color(p.dim).size(13.0));
                if let Some(t) = theme::segmented(
                    ui,
                    snap.tray_temp,
                    &[(TrayTemp::Off, tr("Fan", "Ventilátor")), (TrayTemp::Cpu, "CPU"), (TrayTemp::Gpu, "dGPU"), (TrayTemp::MaxCpuGpu, "Max")],
                    false,
                ) {
                    let _ = self.worker.tx.send(Command::SetTrayTemp(t));
                }
            });
            if let Some(err) = &self.autostart_err {
                ui.label(RichText::new(format!("{} {err}", tr("Autostart error:", "Chyba automatického spúšťania:"))).color(p.bad).size(12.0));
            }
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                let ok = snap.ready && snap.error.is_none();
                if theme::big_button(ui, tr("Smart Setup", "Smart nastavenie"), BtnKind::Primary, ok)
                    .on_hover_text(tr(
                        "1-click setup: every fan follows the hotter of CPU / dGPU (62 °C -> 93 °C), profile Predictive with Balanced prediction.",
                        "Nastavenie jedným klikom: každý ventilátor podľa teplejšieho z CPU / dGPU (62 °C -> 93 °C), profil Prediktívny s vyváženou predikciou.",
                    ))
                    .clicked()
                {
                    let _ = self.worker.tx.send(Command::SmartSetup);
                }
                let (blast_txt, blast_kind) = if snap.full_blast {
                    (tr("FULL BLAST: ON", "NAPLNO: ZAP"), BtnKind::Danger)
                } else {
                    (tr("Full Blast", "Naplno"), BtnKind::Secondary)
                };
                if theme::big_button(ui, blast_txt, blast_kind, ok).clicked() {
                    let _ = self.worker.tx.send(Command::FullBlast(!snap.full_blast));
                }
                if self.has_tray
                    && theme::big_button(ui, tr("Hide to tray", "Skryť do lišty"), BtnKind::Plain, true)
                        .on_hover_text(tr(
                            "Keeps running in the background. The window's X does the same. Quit: right click on the tray icon.",
                            "Beží ďalej na pozadí. To isté robí X v okne. Ukončenie: pravý klik na ikonu v lište.",
                        ))
                        .clicked()
                {
                    self.win.hide();
                }
                if theme::big_button(ui, tr("Reconnect SMC", "Obnoviť SMC"), BtnKind::Plain, ok).clicked() {
                    let _ = self.worker.tx.send(Command::Reinit);
                }
                if theme::big_button(ui, tr("Open log", "Otvoriť log"), BtnKind::Plain, true).clicked() {
                    let _ = std::process::Command::new("notepad.exe").arg(crate::log::path()).spawn();
                }
                if theme::big_button(ui, tr("Settings folder", "Priečinok"), BtnKind::Plain, true).clicked() {
                    let _ = std::process::Command::new("explorer.exe").arg(Config::app_dir()).spawn();
                }
                ui.menu_button(bold(tr("More", "Viac"), 14.0), |ui| self.more_menu(ui, snap));
            });
        });
    }

    fn more_menu(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        let p = pal();
        ui.set_min_width(320.0);
        ui.label(RichText::new(tr("Refresh (open window):", "Obnovovanie (otvorené okno):")).color(p.txt));
        ui.horizontal(|ui| {
            for ms in [1000u64, 1500, 2000, 5000] {
                if theme::chip(ui, &format!("{:.1} s", ms as f64 / 1000.0), self.poll_ms == ms).clicked() {
                    self.poll_ms = ms;
                    let _ = self.worker.tx.send(Command::SetPoll(ms));
                }
            }
        });
        ui.label(RichText::new(tr("In the tray at least every 2 s.", "V lište najviac každé 2 s.")).color(p.dim).size(12.0));
        ui.separator();
        ui.label(RichText::new(tr("Accent color:", "Farba zvýraznenia:")).color(p.txt));
        ui.horizontal(|ui| {
            for (a, name) in [(Accent::Blue, tr("Blue", "Modrá")), (Accent::Red, tr("Red", "Červená"))] {
                if theme::chip(ui, name, snap.accent == a).clicked() {
                    let _ = self.worker.tx.send(Command::SetAccent(a));
                }
            }
        });
        ui.separator();
        ui.label(RichText::new(tr("Language:", "Jazyk:")).color(p.txt));
        ui.horizontal(|ui| {
            for (l, lbl) in [(None, tr("Automatic", "Automaticky")), (Some(Lang::Sk), "Slovenčina"), (Some(Lang::En), "English")] {
                if theme::chip(ui, lbl, snap.language == l).clicked() {
                    crate::i18n::init(l);
                    let _ = self.worker.tx.send(Command::SetLanguage(l));
                }
            }
        });
        ui.separator();
        ui.label(RichText::new(format!("WMF-LCK v{} · MIT", crate::VERSION)).color(p.dim).size(12.0));
        ui.hyperlink_to(tr("Source code on GitHub", "Zdrojový kód na GitHube"), crate::REPO_URL);
    }

    fn console_ui(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        let p = pal();
        self.refresh_log_tail();
        Frame::new()
            .fill(Color32::from_rgb(0x15, 0x17, 0x1c))
            .corner_radius(12)
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_min_height(92.0);
                let mono = |t: String, c: Color32| RichText::new(t).monospace().size(12.0).color(c);
                if let Some(msg) = &snap.smart_setup_msg {
                    ui.label(mono(format!("OK  {msg}"), p.good));
                }
                for w in &snap.warnings {
                    ui.label(mono(w.clone(), p.warn));
                }
                for l in &self.log_tail {
                    ui.add(egui::Label::new(mono(l.clone(), p.dim)).truncate());
                }
                if self.log_tail.is_empty() && snap.warnings.is_empty() {
                    ui.label(mono(tr("Log is empty.", "Log je prázdny.").into(), p.dim));
                }
            });
    }

    // --------------------------------------------------------------- editor ----

    fn editor_ui(&mut self, ctx: &egui::Context, snap: &Snapshot) {
        let Some(ed) = &mut self.editor else { return };
        let battery = ed.battery;
        let Some(fan) = snap.fans.iter().find(|f| f.index == ed.fan).cloned() else {
            self.editor = None;
            return;
        };
        let temps: Vec<_> = snap.sensors.iter().filter(|s| s.kind == Kind::Temperature).cloned().collect();
        let mut open = true;
        let mut result: Option<Option<FanMode>> = None;
        let fahrenheit = self.fahrenheit;
        let title = format!(
            "{} {} - {}{}",
            tr("Fan", "Ventilátor"),
            fan.index + 1,
            tr("curve", "krivka"),
            if battery { tr(" (battery)", " (batéria)") } else { "" }
        );
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.radio_value(&mut ed.choice, 0, tr("Auto (system controlled)", "Auto (riadi systém)"));
                ui.radio_value(&mut ed.choice, 1, tr("Constant speed", "Pevné otáčky"));
                ui.add_enabled_ui(ed.choice == 1, |ui| {
                    ui.add(egui::Slider::new(&mut ed.rpm, fan.default_min..=fan.max).suffix(" RPM").step_by(50.0));
                });
                ui.radio_value(&mut ed.choice, 2, tr("Follow a temperature sensor", "Podľa teploty senzora"));
                ui.add_enabled_ui(ed.choice == 2, |ui| {
                    let cur = temps.iter().find(|s| s.key == ed.sensor);
                    let label = cur
                        .map(|s| format!("{} ({})", s.name, s.key))
                        .unwrap_or_else(|| tr("Select sensor", "Vyber senzor").into());
                    egui::ComboBox::from_label(tr("Sensor", "Senzor")).selected_text(label).width(260.0).show_ui(ui, |ui| {
                        for s in &temps {
                            let t = if fahrenheit { s.value * 9.0 / 5.0 + 32.0 } else { s.value };
                            ui.selectable_value(&mut ed.sensor, s.key.clone(), format!("{} ({}) - {t:.0}°", s.name, s.key));
                        }
                    });
                    let (unit, conv, back): (&str, fn(f64) -> f64, fn(f64) -> f64) = if fahrenheit {
                        ("°F", |c| c * 9.0 / 5.0 + 32.0, |f| (f - 32.0) * 5.0 / 9.0)
                    } else {
                        ("°C", |c| c, |c| c)
                    };
                    let mut lo = conv(ed.low);
                    let mut hi = conv(ed.high);
                    ui.add(egui::Slider::new(&mut lo, conv(20.0)..=conv(100.0)).text(format!("{unit} {}", tr("speed starts to increase", "začína zrýchľovať"))));
                    ui.add(egui::Slider::new(&mut hi, conv(25.0)..=conv(105.0)).text(format!("{unit} {}", tr("max speed", "maximálne otáčky"))));
                    ed.low = back(lo);
                    ed.high = back(hi).max(ed.low + 1.0);
                    ui.label(
                        RichText::new(format!(
                            "{} {:.0} RPM, {} {:.0} RPM.",
                            tr("Below the first value the fan runs at", "Pod prvou hodnotou beží ventilátor na"),
                            fan.default_min,
                            tr("above the second at", "nad druhou na"),
                            fan.max
                        ))
                        .weak(),
                    );
                });
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() {
                        result = Some(Some(match ed.choice {
                            0 => FanMode::Auto,
                            1 => FanMode::Constant { rpm: ed.rpm },
                            _ => FanMode::Sensor { key: ed.sensor.clone(), low: ed.low, high: ed.high },
                        }));
                    }
                    if ui.button(tr("Cancel", "Zrušiť")).clicked() {
                        result = Some(None);
                    }
                });
            });
        if let Some(r) = result {
            if let Some(mode) = r {
                if !matches!(&mode, FanMode::Sensor { key, .. } if key.is_empty()) {
                    self.send_mode(fan.index, mode, battery);
                }
            }
            self.editor = None;
        } else if !open {
            self.editor = None;
        }
    }

}

/// One sensor line: name (left, clipped if needed), SMC key and value (right).
fn sensor_row(ui: &mut egui::Ui, row: usize, name: &str, key: &str, value: &str, value_col: Color32) {
    let p = pal();
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 26.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    if row % 2 == 1 {
        painter.rect_filled(rect, 6.0, p.card2);
    }
    let cy = rect.center().y;
    let value_x = rect.right() - 8.0;
    let key_x = rect.right() - 84.0;
    painter.text(egui::pos2(value_x, cy), egui::Align2::RIGHT_CENTER, value, egui::FontId::new(15.0, theme::bold_family()), value_col);
    painter.text(egui::pos2(key_x, cy), egui::Align2::RIGHT_CENTER, key, egui::FontId::monospace(12.5), p.dim);
    // the name gets everything left of the key column
    let name_rect = egui::Rect::from_min_max(rect.min, egui::pos2(key_x - 44.0, rect.max.y));
    ui.painter_at(name_rect).text(egui::pos2(rect.left() + 8.0, cy), egui::Align2::LEFT_CENTER, name, egui::FontId::proportional(14.0), p.txt);
    resp.on_hover_text(format!("{name} ({key})"));
}

fn editor_for(f: &FanState, mode: &FanMode, snap: &Snapshot, battery: bool) -> Editor {
    let default_sensor = snap
        .sensors
        .iter()
        .find(|s| s.key == crate::control::VIRTUAL_MAX_KEY)
        .or_else(|| snap.sensors.iter().find(|s| s.key == "TC0P"))
        .or_else(|| snap.sensors.iter().find(|s| s.kind == Kind::Temperature))
        .map(|s| s.key.clone())
        .unwrap_or_default();
    let mut ed = Editor { fan: f.index, battery, choice: 0, rpm: f.default_min.max(f.actual).round(), sensor: default_sensor, low: 62.0, high: 93.0 };
    match mode {
        FanMode::Auto => {}
        FanMode::Constant { rpm } => {
            ed.choice = 1;
            ed.rpm = *rpm;
        }
        FanMode::Sensor { key, low, high } => {
            ed.choice = 2;
            ed.sensor = key.clone();
            ed.low = *low;
            ed.high = *high;
        }
    }
    ed
}

fn is_primary_sensor(s: &crate::control::Sensor) -> bool {
    let k = s.key.as_str();
    if k.starts_with('@')
        || k.starts_with("TC")
        || k.starts_with("TG")
        || k.starts_with("Th")
        || k == "TaLC"
        || k == "TaRC"
        || k.starts_with("TA")
        || k.starts_with("Ts")
        || k.starts_with("TB")
        || k.starts_with("TM")
        || k == "PSTR"
        || k == "PCPC"
        || k == "PCPT"
        || k == "PC0R"
        || k == "PCTR"
        || k == "PG0R"
        || k == "PGTR"
        || k == "PDTR"
        || k == "PPBR"
    {
        return true;
    }
    // names are translated, so check the English and Slovak words
    let n = s.name.as_str();
    ["CPU", "GPU", "Heatsink", "Chladič", "Battery", "Batéria", "Palm Rest", "Opierka", "Airflow", "Prúdenie"]
        .iter()
        .any(|w| n.contains(w))
}

impl Drop for App {
    fn drop(&mut self) {
        // Closing the window hands every fan back to the SMC.
        self.worker.shutdown();
    }
}

impl eframe::App for App {
    fn ui(&mut self, root: &mut egui::Ui, frame: &mut eframe::Frame) {
        if self.win.hwnd.load(Ordering::Relaxed) == 0 {
            if let Some(h) = hwnd_of(frame) {
                self.win.hwnd.store(h, Ordering::Relaxed);
                if self.win.hidden.load(Ordering::Relaxed) {
                    self.win.hide();
                }
            }
        }
        // The window's X button (and Alt+F4) only hides the window to the tray;
        // the program is quit exclusively from the tray menu (right click -> Quit).
        if self.has_tray && root.ctx().input(|i| i.viewport().close_requested()) {
            root.ctx().send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.win.hide();
        }
        // Minimize → hide to the tray is done by the watcher thread in WindowCtl.
        self.win.minimize_to_tray.store(self.minimize_to_tray && self.has_tray, Ordering::Relaxed);

        let snap = lk(&self.worker.shared).clone();
        // The tray normally refreshes itself from a 1 s timer; this is only a fallback.
        if self.last_tray_refresh.elapsed() >= std::time::Duration::from_secs(1) {
            self.last_tray_refresh = std::time::Instant::now();
            crate::tray::refresh();
        }

        // When hidden in tray, completely skip rendering UI and ensure viewport is hidden
        if self.win.hidden.load(Ordering::Relaxed) {
            root.ctx().send_viewport_cmd(egui::ViewportCommand::Visible(false));
            return;
        }
        self.win.last_frame_ms.store(crate::control::now_ms(), Ordering::Relaxed);

        if snap.ready && snap.accent != self.accent {
            self.accent = snap.accent;
            theme::set_accent(snap.accent);
            theme::apply(root.ctx());
        }
        let ctx = &root.ctx().clone();
        let p = pal();
        let side = |l: i8, r: i8, t: i8, b: i8| Frame::new().fill(p.bg).inner_margin(Margin { left: l, right: r, top: t, bottom: b });

        egui::Panel::top("header")
            .resizable(false)
            .show_separator_line(false)
            .frame(side(20, 20, 14, 8))
            .show(root, |ui| self.header_ui(ui, &snap));

        let running = snap.ready && snap.error.is_none();
        if running {
            egui::Panel::bottom("console")
                .resizable(false)
                .show_separator_line(false)
                .frame(side(20, 20, 6, 16))
                .show(root, |ui| self.console_ui(ui, &snap));
            egui::Panel::bottom("controls")
                .resizable(false)
                .show_separator_line(false)
                .frame(side(20, 20, 8, 4))
                .show(root, |ui| self.controls_ui(ui, &snap));
            egui::Panel::right("live")
                .resizable(false)
                .exact_size(390.0)
                .show_separator_line(false)
                .frame(side(8, 20, 6, 6))
                .show(root, |ui| self.live_ui(ui, &snap));
        }

        egui::CentralPanel::default().frame(side(20, 8, 6, 6)).show(root, |ui| {
            if !snap.ready {
                ui.centered_and_justified(|ui| ui.spinner());
                return;
            }
            if let Some(err) = &snap.error {
                theme::card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(bold(tr("Cannot access the SMC", "Nedá sa pristúpiť k SMC"), 18.0).color(p.bad));
                    ui.add_space(6.0);
                    ui.label(RichText::new(err).color(p.bad).monospace());
                    ui.add_space(10.0);
                    ui.add(
                        egui::Label::new(RichText::new(tr(
                            "This app needs a port I/O driver. Put inpoutx64.dll (recommended, supports T2 MMIO) or WinRing0x64.dll + WinRing0x64.sys next to wmf-control.exe and run it as administrator.",
                            "Program potrebuje ovládač pre prístup k hardvéru. Daj inpoutx64.dll (odporúčané, podporuje T2 MMIO) alebo WinRing0x64.dll + WinRing0x64.sys vedľa wmf-control.exe a spusti ho ako správca.",
                        )).color(p.txt))
                        .wrap(),
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if theme::big_button(ui, tr("Retry", "Skúsiť znova"), BtnKind::Primary, true).clicked() {
                            self.restart(false);
                        }
                        if theme::big_button(ui, tr("Start demo mode", "Ukážkový režim"), BtnKind::Plain, true).clicked() {
                            self.restart(true);
                        }
                    });
                });
                return;
            }
            self.left_ui(ui, &snap);
        });

        self.editor_ui(ctx, &snap);
        if self.demo {
            egui::Area::new(egui::Id::unique("demo")).anchor(egui::Align2::RIGHT_TOP, [-24.0, 64.0]).show(ctx, |ui| {
                ui.label(bold(tr("DEMO - simulated SMC", "UKÁŽKA - simulované SMC"), 13.0).color(Color32::from_rgb(255, 120, 200)));
            });
        }
    }
}

/// Highest clock the CPU may reach right now (MHz, 0 = full turbo).
fn effective_cap(st: &crate::cpupower::CpuLimitStatus) -> u32 {
    let base = crate::cpupower::cpu_info().base_mhz;
    if st.applied_mhz > 0 && st.applied_mhz < base {
        st.applied_mhz
    } else if st.turbo_off {
        base
    } else {
        0
    }
}
