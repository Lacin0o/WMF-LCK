// WMF Control (Windows Mac Fan Control) - MIT License
use crate::config::{Config, FanMode, Lang, PredictiveMode, Profile, TrayTemp};
use crate::control::{Command, FanState, Snapshot, Worker, lk};
use crate::i18n::{profile_name, prediction_name, tr};
use crate::sensors::Kind;
use crate::tray::WindowCtl;
use eframe::egui::{self, Color32, RichText};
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
}

const ORANGE: Color32 = Color32::from_rgb(255, 170, 50);
const RED: Color32 = Color32::from_rgb(240, 70, 60);
const GREEN: Color32 = Color32::from_rgb(90, 200, 120);
const BLUE: Color32 = Color32::from_rgb(80, 160, 255);
/// Inner height of the dashboard tiles (all three the same).
const TILE_H: f32 = 78.0;

fn spawn(ctx: &egui::Context, demo: bool, no_mmio: bool, is_hidden: Arc<std::sync::atomic::AtomicBool>) -> Worker {
    let c = ctx.clone();
    Worker::spawn(move || crate::open_smc(demo, no_mmio), move || c.request_repaint(), is_hidden, no_mmio)
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, demo: bool, no_mmio: bool, start_minimized: bool) -> Self {
        let cfg = Config::load();
        let ctx = cc.egui_ctx.clone();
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
        }
    }

    fn send_prefs(&self) {
        let _ = self.worker.tx.send(Command::SetPrefs {
            fahrenheit: self.fahrenheit,
            show_all: self.show_all,
            tray: self.minimize_to_tray,
        });
    }

    fn full_blast_button(&self, ui: &mut egui::Ui, snap: &Snapshot) {
        let on = snap.full_blast;
        let (text, fill) = if on {
            (RichText::new(tr("FULL BLAST: ON", "NAPLNO: ZAP")).strong().color(Color32::WHITE), Color32::from_rgb(200, 45, 40))
        } else {
            (RichText::new(tr("Full Blast", "Naplno")).strong(), Color32::from_rgb(70, 40, 40))
        };
        let btn = egui::Button::new(text).fill(fill).min_size(egui::vec2(110.0, 24.0));
        if ui
            .add_enabled(snap.ready && snap.error.is_none(), btn)
            .on_hover_text(tr(
                "Run every fan at maximum RPM. Click again to go back to your settings.",
                "Všetky ventilátory na maximum. Ďalším kliknutím späť na tvoje nastavenia.",
            ))
            .clicked()
        {
            let _ = self.worker.tx.send(Command::FullBlast(!on));
        }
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

    /// Fan mode of the settings set shown in the Fans panel (AC or battery).
    fn shown_mode(&self, snap: &Snapshot, fan_index: u8) -> FanMode {
        let set = if self.view_battery && snap.battery_enabled { &snap.modes_battery } else { &snap.modes_ac };
        set.get(&fan_index).cloned().unwrap_or_default()
    }

    fn send_mode(&self, fan_index: u8, mode: FanMode, battery: bool) {
        let cmd = if battery { Command::SetBatteryMode(fan_index, mode) } else { Command::SetMode(fan_index, mode) };
        let _ = self.worker.tx.send(cmd);
    }

    // ------------------------------------------------------------ dashboard ----

    /// Row of three equally sized tiles: CPU, dGPU, thermal guard.
    fn tiles_ui(&self, ui: &mut egui::Ui, snap: &Snapshot) {
        let cpu_series: Vec<f32> = snap.history.iter().map(|h| h.0).collect();
        let gpu_series: Vec<f32> = snap.history.iter().map(|h| h.1).collect();
        let gpu_title = if snap.gpu_temp.is_none() && !gpu_series.iter().any(|v| v.is_finite()) {
            tr("dGPU (off / none)", "dGPU (vypnutá / žiadna)")
        } else {
            "dGPU"
        };
        ui.columns(3, |cols| {
            self.temp_tile(&mut cols[0], "CPU", (snap.cpu_temp > 0.0).then_some(snap.cpu_temp), &cpu_series);
            self.temp_tile(&mut cols[1], gpu_title, snap.gpu_temp, &gpu_series);
            self.guard_tile(&mut cols[2], snap);
        });
    }

    fn temp_tile(&self, ui: &mut egui::Ui, title: &str, value: Option<f64>, series: &[f32]) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_height(TILE_H);
            ui.vertical(|ui| {
                ui.label(RichText::new(title).small().weak());
                ui.horizontal(|ui| {
                    let (txt, col) = match value {
                        Some(v) => (self.fmt_temp(v), temp_color(v)),
                        None => ("--".to_string(), ui.visuals().weak_text_color()),
                    };
                    ui.add_sized(
                        egui::vec2(92.0, 40.0),
                        egui::Label::new(RichText::new(txt).size(26.0).strong().color(col)),
                    );
                    sparkline(ui, series, value.map(temp_color).unwrap_or(Color32::GRAY));
                });
            });
        });
    }

    fn guard_tile(&self, ui: &mut egui::Ui, snap: &Snapshot) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_height(TILE_H);
            ui.vertical(|ui| {
                ui.label(RichText::new(tr("Thermal guard", "Ochrana teploty")).small().weak());
                let (txt, col) = match snap.guard_level {
                    2 => (tr("FANS AT MAXIMUM", "VENTILÁTORY NA MAXIME"), RED),
                    1 => (tr("Raising fan speed", "Zvyšuje otáčky"), ORANGE),
                    _ => (tr("Standing by", "Pripravená"), GREEN),
                };
                ui.label(RichText::new(txt).size(18.0).strong().color(col)).on_hover_text(tr(
                    "Always on, in every profile:\n- from 82 °C the fans speed up\n- at 90 °C they reach maximum\n- at 92 °C all fans go to maximum immediately",
                    "Zapnutá vždy, v každom profile:\n- od 82 °C ventilátory zrýchľujú\n- pri 90 °C sú na maxime\n- pri 92 °C okamžite všetky na maximum",
                ));
                let hottest = if snap.hottest > 0.0 { self.fmt_temp(snap.hottest) } else { "--".into() };
                ui.label(RichText::new(format!("{} {hottest}", tr("Hottest chip:", "Najteplejší čip:"))).small());
                let src = if snap.on_battery { tr("On battery", "Na batérii") } else { tr("On AC power", "Na sieti") };
                ui.label(RichText::new(format!("{src} · {}", profile_name(snap.profile))).small().weak());
            });
        });
    }

    // -------------------------------------------------------------- profile ----

    fn profile_ui(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr("Profile", "Profil")).strong().size(15.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut sep = snap.battery_enabled;
                    if ui
                        .checkbox(&mut sep, tr("Separate settings on battery", "Samostatne na batérii"))
                        .on_hover_text(tr(
                            "When on, the fans use their own profile and curves while the adapter is unplugged.\nThe first time it starts as a copy of the AC settings.",
                            "Keď je zapnuté, na batérii platí vlastný profil a krivky.\nNa začiatku sa skopírujú nastavenia zo siete.",
                        ))
                        .changed()
                    {
                        let _ = self.worker.tx.send(Command::SetBatteryEnabled(sep));
                        self.view_battery = sep && snap.on_battery;
                    }
                });
            });
            if snap.battery_enabled {
                ui.horizontal(|ui| {
                    ui.label(tr("Editing:", "Upravuješ:"));
                    let (ac, bat) = if snap.on_battery {
                        (tr("AC power", "Sieť"), tr("Battery (active)", "Batéria (aktívne)"))
                    } else {
                        (tr("AC power (active)", "Sieť (aktívne)"), tr("Battery", "Batéria"))
                    };
                    ui.selectable_value(&mut self.view_battery, false, ac);
                    ui.selectable_value(&mut self.view_battery, true, bat);
                });
            }
            let editing_battery = self.view_battery && snap.battery_enabled;
            let cur = if editing_battery { snap.battery_profile } else { snap.ac_profile };
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                for (p, hint) in [
                    (Profile::Auto, tr("Fans controlled by the system (SMC), like in macOS.", "Ventilátory riadi systém (SMC) ako v macOS.")),
                    (
                        Profile::Custom,
                        tr(
                            "Fans follow your curves. Prediction spins them up earlier when the CPU starts working hard.",
                            "Ventilátory podľa tvojich kriviek. Predikcia ich roztočí skôr, keď CPU začne naplno pracovať.",
                        ),
                    ),
                    (Profile::Silent, tr("Fans at minimum. The thermal guard still speeds them up from 82 °C.", "Ventilátory na minime. Ochrana teploty ich aj tak zrýchli od 82 °C.")),
                    (Profile::FullBlast, tr("All fans at maximum.", "Všetky ventilátory na maximum.")),
                ] {
                    let text = RichText::new(profile_name(p)).size(14.0).strong();
                    if ui.selectable_label(cur == p, text).on_hover_text(hint).clicked() {
                        let cmd = if editing_battery { Command::SetBatteryProfile(p) } else { Command::SetAcProfile(p) };
                        let _ = self.worker.tx.send(cmd);
                    }
                }
            });

            if cur == Profile::Custom {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(tr("Prediction:", "Sila predikcie:")).on_hover_text(tr(
                        "How much earlier the fans react to CPU load (adds up to +10 / +14 / +18 °C to the curve input).\nShared by AC and battery settings.",
                        "O koľko skôr ventilátory reagujú na záťaž CPU (ku krivke pridá najviac +10 / +14 / +18 °C).\nSpoločné pre sieť aj batériu.",
                    ));
                    for m in [PredictiveMode::Off, PredictiveMode::Silent, PredictiveMode::Balanced, PredictiveMode::Aggressive] {
                        if ui.selectable_label(snap.predictive.mode == m, prediction_name(m)).clicked() {
                            let _ = self.worker.tx.send(Command::SetPredictiveMode(m));
                        }
                    }
                });
                let pr = &snap.predictive;
                if pr.mode == PredictiveMode::Off {
                    ui.label(RichText::new(tr("Curves use the real temperature only.", "Krivky používajú len skutočnú teplotu.")).weak().small());
                } else if pr.boost_c > 0.5 {
                    ui.label(
                        RichText::new(format!(
                            "{} {} -> {} {} (+{:.0} °C)",
                            tr("Real", "Skutočná"),
                            self.fmt_temp(pr.raw_temp),
                            tr("curve input", "pre krivku"),
                            self.fmt_temp(pr.predicted_temp),
                            pr.boost_c
                        ))
                        .color(Color32::from_rgb(0, 200, 255))
                        .small(),
                    );
                } else {
                    ui.label(RichText::new(tr("Prediction standing by (CPU not under load).", "Predikcia čaká (CPU nie je zaťažené).")).weak().small());
                }
                if pr.mode != PredictiveMode::Off {
                    ui.label(
                        RichText::new(format!(
                            "{} {:.1} W · {} {:.0} % · {} {:.2} °C/W",
                            tr("CPU power", "Príkon CPU"),
                            pr.cpu_power_w,
                            tr("load", "záťaž"),
                            pr.cpu_load_pct,
                            tr("calibrated", "kalibrácia"),
                            pr.adapted_gain
                        ))
                        .weak()
                        .small(),
                    );
                }
            }
        });
        ui.add_space(8.0);
    }

    fn mode_label(&self, mode: &FanMode, snap: &Snapshot) -> String {
        match mode {
            FanMode::Auto => tr("Auto", "Auto").into(),
            FanMode::Constant { rpm } => format!("{} {rpm:.0} RPM", tr("Constant", "Pevne")),
            FanMode::Sensor { key, low, high } => {
                let name = snap.sensors.iter().find(|s| &s.key == key).map(|s| s.name.as_str()).unwrap_or(key);
                format!("{name}: {} -> {}", self.fmt_temp(*low), self.fmt_temp(*high))
            }
        }
    }

    // ----------------------------------------------------------------- fans ----

    fn fans_ui(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        ui.heading(tr("Fans", "Ventilátory"));
        ui.add_space(4.0);
        egui::ScrollArea::vertical().id_salt("fans_scroll").auto_shrink([false, false]).show(ui, |ui| {
            self.profile_ui(ui, snap);

            if snap.fans.is_empty() {
                ui.label(tr("No fans found.", "Nenašli sa žiadne ventilátory."));
            }
            let editing_battery = self.view_battery && snap.battery_enabled;
            let editing_active = editing_battery == snap.on_battery || !snap.battery_enabled;
            let shown_profile = if editing_battery { snap.battery_profile } else { snap.ac_profile };
            for f in &snap.fans {
                let mode = self.shown_mode(snap, f.index);
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("{} {}", tr("Fan", "Ventilátor"), f.index + 1)).strong().size(16.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button(tr("Curve...", "Krivka...")).clicked() {
                                self.editor = Some(editor_for(f, &mode, snap, editing_battery));
                            }
                            if mode != FanMode::Auto
                                && ui
                                    .button("Auto")
                                    .on_hover_text(tr("This fan follows the system (SMC) in the Predictive profile.", "Tento ventilátor v profile Prediktívny riadi systém (SMC)."))
                                    .clicked()
                            {
                                self.send_mode(f.index, FanMode::Auto, editing_battery);
                            }
                        });
                    });
                    ui.horizontal(|ui| {
                        let frac = if f.max > 0.0 { (f.actual / f.max).clamp(0.0, 1.0) } else { 0.0 };
                        let col = if frac > 0.85 {
                            RED
                        } else if frac > 0.6 {
                            ORANGE
                        } else {
                            BLUE
                        };
                        ui.label(RichText::new(format!("{:.0} RPM", f.actual)).size(22.0).strong().color(col));
                        ui.label(RichText::new(format!("min {:.0} · max {:.0}", f.min, f.max)).weak());
                    });
                    let frac = if f.max > 0.0 { (f.actual / f.max).clamp(0.0, 1.0) } else { 0.0 } as f32;
                    let bar_col = if frac > 0.85 {
                        RED
                    } else if frac > 0.6 {
                        ORANGE
                    } else {
                        BLUE
                    };
                    ui.add(egui::ProgressBar::new(frac).desired_height(8.0).fill(bar_col));

                    let (status_text, col) = match &mode {
                        FanMode::Auto => (tr("Auto (system controlled)", "Auto (riadi systém)").to_string(), ui.visuals().weak_text_color()),
                        FanMode::Constant { rpm } => (format!("{} {:.0} RPM", tr("Constant", "Pevne"), rpm), ORANGE),
                        FanMode::Sensor { key, low, high } => {
                            let s_name = snap.sensors.iter().find(|s| &s.key == key).map(|s| s.name.as_str()).unwrap_or(key);
                            (format!("{s_name} ({low:.0}°C -> {high:.0}°C)"), ORANGE)
                        }
                    };
                    let hover_text = format!(
                        "{}: {}\n{}: {}\n{}: {:.0} RPM\n{}: {}",
                        tr("Control method", "Spôsob riadenia"),
                        f.method,
                        tr("Requested", "Požadované"),
                        f.requested.map(|r| format!("{r:.0} RPM")).unwrap_or_else(|| tr("none (SMC)", "nič (SMC)").into()),
                        tr("Actual", "Skutočné"),
                        f.actual,
                        tr("Curve", "Krivka"),
                        self.mode_label(&mode, snap)
                    );
                    ui.horizontal(|ui| {
                        ui.label(tr("Curve:", "Krivka:"));
                        ui.add(egui::Label::new(RichText::new(status_text).color(col)).truncate()).on_hover_text(hover_text);
                    });
                    if editing_active {
                        let target = f.requested.map(|r| format!("{r:.0} RPM")).unwrap_or_else(|| tr("system (SMC)", "systém (SMC)").into());
                        let boost = f.predictive_boost.map(|b| format!("  ·  {} +{b:.0} °C", tr("prediction", "predikcia"))).unwrap_or_default();
                        ui.label(RichText::new(format!("{} {target}{boost}", tr("Target now:", "Cieľ teraz:"))).small());
                    }
                    if shown_profile != Profile::Custom && mode != FanMode::Auto {
                        ui.label(
                            RichText::new(format!(
                                "{} „{}“",
                                tr("The curve is used only in the profile", "Krivka sa použije len v profile"),
                                profile_name(Profile::Custom)
                            ))
                            .weak()
                            .small(),
                        );
                    }
                    if !editing_active {
                        let when = if editing_battery { tr("on battery", "na batérii") } else { tr("on AC power", "na sieti") };
                        ui.label(RichText::new(format!("{} {when} {}", tr("Shown settings apply", "Zobrazené nastavenia platia"), tr("(not active right now).", "(teraz nie sú aktívne)."))).weak().small());
                    }
                });
                ui.add_space(6.0);
            }
        });
    }

    // -------------------------------------------------------------- sensors ----

    fn sensors_ui(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        ui.horizontal(|ui| {
            ui.heading(tr("Sensors", "Senzory"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.checkbox(&mut self.show_all, tr("Show all sensors", "Všetky senzory")).changed() {
                    self.send_prefs();
                }
            });
        });
        ui.add_space(4.0);
        egui::ScrollArea::vertical().id_salt("sensors_scroll").auto_shrink([false, false]).show(ui, |ui| {
            for kind in [Kind::Temperature, Kind::Power, Kind::Voltage, Kind::Current] {
                let mut items: Vec<_> = snap.sensors.iter().filter(|s| s.kind == kind).collect();
                if !self.show_all {
                    items.retain(|s| is_primary_sensor(s));
                }
                if items.is_empty() {
                    continue;
                }
                egui::CollapsingHeader::new(kind.title()).id_salt(("sensor_group", kind)).default_open(true).show(ui, |ui| {
                    egui::Grid::new(("sensor_grid", kind)).striped(true).num_columns(3).show(ui, |ui| {
                        for s in items {
                            ui.label(&s.name);
                            ui.label(RichText::new(&s.key).weak().monospace());
                            let mut t = RichText::new(self.fmt_value(kind, s.value)).strong();
                            if kind == Kind::Temperature {
                                t = t.color(temp_color(s.value));
                            }
                            ui.label(t);
                            ui.end_row();
                        }
                    });
                });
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

    // ---------------------------------------------------------------- menus ----

    fn preferences_menu(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        ui.set_min_width(330.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("Language:", "Jazyk:")).strong());
            for (l, lbl) in [(None, tr("Automatic", "Automaticky")), (Some(Lang::Sk), "Slovenčina"), (Some(Lang::En), "English")] {
                if ui.selectable_label(snap.language == l, lbl).clicked() {
                    crate::i18n::init(l);
                    let _ = self.worker.tx.send(Command::SetLanguage(l));
                }
            }
        });
        ui.separator();
        let mut changed = ui.checkbox(&mut self.fahrenheit, tr("Show °F", "Zobraziť °F")).changed();
        changed |= ui.checkbox(&mut self.show_all, tr("Show all sensors", "Zobraziť všetky senzory")).changed();
        changed |= ui.checkbox(&mut self.minimize_to_tray, tr("Minimize to system tray", "Minimalizovať do lišty")).changed();
        if ui.checkbox(&mut self.start_minimized, tr("Start minimized to tray", "Spúšťať skryté v lište")).changed() {
            let _ = self.worker.tx.send(Command::SetStartMinimized(self.start_minimized));
        }
        let mut auto = self.autostart;
        if ui.checkbox(&mut auto, tr("Start with Windows (Task Scheduler, no UAC)", "Spúšťať s Windowsom (Plánovač úloh, bez UAC)")).changed() {
            match set_autostart(auto) {
                Ok(()) => {
                    self.autostart = auto;
                    self.autostart_err = None;
                }
                Err(e) => {
                    self.autostart_err = Some(e.to_string());
                }
            }
        }
        if let Some(err) = &self.autostart_err {
            ui.label(RichText::new(format!("{} {err}", tr("Autostart error:", "Chyba automatického spúšťania:"))).color(RED).small());
        }
        if changed {
            self.send_prefs();
        }
        ui.separator();
        ui.label(RichText::new(tr("Temperature in tray icon:", "Teplota v ikone v lište:")).strong());
        ui.horizontal(|ui| {
            for (t, lbl) in [
                (TrayTemp::Off, tr("Off", "Vypnutá")),
                (TrayTemp::Cpu, "CPU"),
                (TrayTemp::Gpu, "dGPU"),
                (TrayTemp::MaxCpuGpu, "Max CPU/dGPU"),
            ] {
                if ui.selectable_label(snap.tray_temp == t, lbl).clicked() {
                    let _ = self.worker.tx.send(Command::SetTrayTemp(t));
                }
            }
        });
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(tr("Refresh (open window):", "Obnovovanie (otvorené okno):"));
            for ms in [1000u64, 1500, 2000, 5000] {
                if ui.selectable_label(self.poll_ms == ms, format!("{:.1} s", ms as f64 / 1000.0)).clicked() {
                    self.poll_ms = ms;
                    let _ = self.worker.tx.send(Command::SetPoll(ms));
                }
            }
        });
        ui.label(
            RichText::new(tr(
                "In the tray at least every 2 s, reading only the sensors that are needed.",
                "V lište najviac každé 2 s a číta len potrebné senzory.",
            ))
            .weak()
            .small(),
        );
        ui.separator();
        if ui.button(tr("Open log file", "Otvoriť log")).clicked() {
            let _ = std::process::Command::new("notepad.exe").arg(crate::log::path()).spawn();
        }
    }

    fn donate_menu(&self, ui: &mut egui::Ui) {
        ui.set_min_width(290.0);
        ui.label(RichText::new(tr("Support the developer", "Podpor autora")).strong().size(15.0));
        ui.label(tr(
            "If you find WMF Control helpful, consider supporting its open-source development:",
            "Ak ti WMF Control pomáha, zváž podporu jeho open-source vývoja:",
        ));
        ui.separator();
        ui.horizontal(|ui| {
            let boosty_btn = egui::Button::new(RichText::new("Boosty (Card / Global)").strong()).min_size(egui::vec2(210.0, 24.0));
            if ui.add(boosty_btn).clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab("https://boosty.to/gringleb/donate"));
            }
            if ui.button(tr("Copy", "Kopírovať")).clicked() {
                ui.ctx().copy_text("https://boosty.to/gringleb/donate".to_string());
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let crypto_btn = egui::Button::new(RichText::new("NOWPayments (Crypto: USDT / TON / BTC)").strong()).min_size(egui::vec2(210.0, 24.0));
            if ui.add(crypto_btn).clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab("https://nowpayments.io/donation/glebgrin"));
            }
            if ui.button(tr("Copy", "Kopírovať")).clicked() {
                ui.ctx().copy_text("https://nowpayments.io/donation/glebgrin".to_string());
            }
        });
        ui.separator();
        ui.label(RichText::new(tr("Thank you for supporting independent open-source software!", "Ďakujeme za podporu nezávislého open-source softvéru!")).weak().small());
    }
}

/// Small temperature history graph with the thermal guard thresholds (82 / 92 °C).
/// New samples enter on the right; the graph fills up over the first minutes.
fn sparkline(ui: &mut egui::Ui, data: &[f32], color: Color32) {
    const SLOTS: usize = 150; // same as the worker's history length
    let w = ui.available_width().max(40.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 40.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let visuals = ui.visuals();
    painter.rect_filled(rect, 4.0, visuals.faint_bg_color);
    let (t_lo, t_hi) = (30.0f32, 100.0f32);
    let y_of = |t: f32| rect.bottom() - 2.0 - (t.clamp(t_lo, t_hi) - t_lo) / (t_hi - t_lo) * (rect.height() - 4.0);
    painter.hline(rect.x_range(), y_of(82.0), egui::Stroke::new(1.0, ORANGE.gamma_multiply(0.4)));
    painter.hline(rect.x_range(), y_of(92.0), egui::Stroke::new(1.0, RED.gamma_multiply(0.4)));
    let step = rect.width() / (SLOTS - 1) as f32;
    let n = data.len().min(SLOTS);
    let data = &data[data.len() - n..];
    // draw each continuous run of valid samples (dGPU can be off for a while)
    let mut run: Vec<egui::Pos2> = Vec::new();
    for (i, v) in data.iter().enumerate() {
        if v.is_finite() && *v > 0.0 {
            let x = rect.right() - (n - 1 - i) as f32 * step;
            run.push(egui::pos2(x, y_of(*v)));
        } else if run.len() > 1 {
            painter.add(egui::Shape::line(std::mem::take(&mut run), egui::Stroke::new(2.0, color)));
        } else {
            run.clear();
        }
    }
    if run.len() > 1 {
        painter.add(egui::Shape::line(run, egui::Stroke::new(2.0, color)));
    }
    resp.on_hover_text(tr(
        "Last few minutes (30-100 °C). Lines: 82 °C guard starts, 92 °C all fans at maximum.",
        "Posledné minúty (30-100 °C). Čiary: 82 °C začína ochrana, 92 °C všetky ventilátory na maximum.",
    ));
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

fn temp_color(c: f64) -> Color32 {
    if c > 82.0 {
        RED
    } else if c >= 65.0 {
        ORANGE
    } else {
        GREEN
    }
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
        let ctx = &root.ctx().clone();

        egui::Panel::top("top").show(root, |ui| {
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(crate::APP_NAME).strong().size(18.0)).on_hover_text(crate::APP_FULL_NAME);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.menu_button(tr("About", "O programe"), |ui| {
                        ui.label(RichText::new(format!("{} v{}", crate::APP_NAME, crate::VERSION)).strong().size(16.0));
                        ui.label(crate::APP_FULL_NAME);
                        ui.label(tr(
                            "Fan control and sensor monitor for Intel Macs running Windows (Boot Camp).",
                            "Ovládanie ventilátorov a monitor senzorov pre Intel Macy s Windowsom (Boot Camp).",
                        ));
                        ui.separator();
                        ui.hyperlink_to(tr("Source code on GitHub", "Zdrojový kód na GitHube"), crate::REPO_URL);
                        ui.label(RichText::new("MIT License").weak());
                    });
                    ui.menu_button(tr("Donate", "Podporiť"), |ui| self.donate_menu(ui));
                    ui.menu_button(tr("Preferences", "Nastavenia"), |ui| self.preferences_menu(ui, &snap));
                    if self.has_tray
                        && ui
                            .button(tr("Hide to tray", "Skryť do lišty"))
                            .on_hover_text(tr(
                                "Keeps running in the background; click the tray icon to come back.\nThe window's X button does the same. Quit: right click on the tray icon.",
                                "Beží ďalej na pozadí; späť kliknutím na ikonu v lište.\nTo isté robí aj X v okne. Ukončenie: pravý klik na ikonu v lište.",
                            ))
                            .clicked()
                    {
                        self.win.hide();
                    }
                    let smart_btn = egui::Button::new(RichText::new(tr("Smart Setup", "Smart nastavenie")).strong())
                        .fill(Color32::from_rgb(35, 75, 115))
                        .min_size(egui::vec2(95.0, 24.0));
                    if ui
                        .add_enabled(snap.ready && snap.error.is_none(), smart_btn)
                        .on_hover_text(tr(
                            "1-click setup: every fan follows the hotter of CPU / dGPU (62 °C -> 93 °C), profile Predictive with Balanced prediction.",
                            "Nastavenie jedným klikom: každý ventilátor podľa teplejšieho z CPU / dGPU (62 °C -> 93 °C), profil Prediktívny s vyváženou predikciou.",
                        ))
                        .clicked()
                    {
                        let _ = self.worker.tx.send(Command::SmartSetup);
                    }
                    self.full_blast_button(ui, &snap);
                });
            });
            if let Some(msg) = &snap.smart_setup_msg {
                ui.add_space(3.0);
                egui::Frame::group(ui.style())
                    .fill(Color32::from_rgb(20, 60, 40))
                    .stroke(egui::Stroke::new(1.0, Color32::from_rgb(60, 180, 100)))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("OK").strong().color(Color32::from_rgb(100, 255, 150)));
                            ui.label(RichText::new(msg).color(Color32::WHITE).size(13.0));
                        });
                    });
            }
            ui.add_space(2.0);
        });

        egui::Panel::bottom("status").show(root, |ui| {
            ui.horizontal(|ui| {
                if snap.ready && snap.error.is_none() {
                    ui.label(
                        RichText::new(format!(
                            "{} {} | {} {}",
                            snap.key_total,
                            tr("SMC keys", "SMC kľúčov"),
                            snap.sensors.len(),
                            tr("sensors", "senzorov")
                        ))
                        .weak(),
                    );
                }
                if !snap.transport.is_empty() {
                    ui.label(RichText::new(&snap.transport).weak());
                }
                for w in &snap.warnings {
                    ui.label(RichText::new(w).color(ORANGE));
                }
            });
        });

        egui::CentralPanel::default().show(root, |ui| {
            if !snap.ready {
                ui.centered_and_justified(|ui| ui.spinner());
                return;
            }
            if let Some(err) = &snap.error {
                ui.heading(tr("Cannot access the SMC", "Nedá sa pristúpiť k SMC"));
                ui.add_space(6.0);
                ui.label(RichText::new(err).color(RED).monospace());
                ui.add_space(10.0);
                ui.label(tr(
                    "This app needs a port I/O driver. Put inpoutx64.dll (recommended, supports T2 MMIO) or WinRing0x64.dll + WinRing0x64.sys next to wmf-control.exe and run it as administrator.",
                    "Program potrebuje ovládač pre prístup k hardvéru. Daj inpoutx64.dll (odporúčané, podporuje T2 MMIO) alebo WinRing0x64.dll + WinRing0x64.sys vedľa wmf-control.exe a spusti ho ako správca.",
                ));
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button(tr("Retry", "Skúsiť znova")).clicked() {
                        self.restart(false);
                    }
                    if ui.button(tr("Start demo mode", "Spustiť ukážkový režim")).clicked() {
                        self.restart(true);
                    }
                });
                return;
            }
            self.tiles_ui(ui, &snap);
            ui.add_space(6.0);
            ui.columns(2, |cols| {
                cols[0].set_max_width(cols[0].available_width());
                cols[1].set_max_width(cols[1].available_width());
                self.fans_ui(&mut cols[0], &snap);
                self.sensors_ui(&mut cols[1], &snap);
            });
        });

        self.editor_ui(ctx, &snap);
        if self.demo {
            egui::Area::new(egui::Id::new("demo")).anchor(egui::Align2::RIGHT_BOTTOM, [-8.0, -28.0]).show(ctx, |ui| {
                ui.label(RichText::new(tr("DEMO - simulated SMC", "UKÁŽKA - simulované SMC")).color(Color32::from_rgb(255, 120, 200)));
            });
        }
    }
}
