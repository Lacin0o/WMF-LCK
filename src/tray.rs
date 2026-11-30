// WMF Control (Windows Mac Fan Control) - MIT License
//! System tray icon + window hide/show (minimize to tray).
//!
//! While the window is hidden eframe stops painting frames, so everything the
//! tray menu does is handled directly in the event handlers (they run on the UI
//! thread's message loop) instead of waiting for the next egui frame.
//!
//! For the same reason the icon / tooltip are refreshed by a Win32 thread timer
//! (once per second, on the UI thread) and not from the egui frame: before, the
//! tooltip was frozen whenever the window was hidden in the tray.

use crate::config::{Lang, Profile, TrayTemp};
use crate::i18n::tr;
use crate::control::{Command, Snapshot, Worker, lk};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};

/// Hidden longer than this -> open the window in a fresh instance (10 minutes).
const FRESH_WINDOW_AFTER_MS: u64 = 10 * 60 * 1000;

/// Show the main window - or, if it has been hidden across a sleep or for a long
/// time, hand over to a fresh instance that opens a newly created window.
fn open_window(worker: &Arc<Mutex<Worker>>, win: &WindowCtl, ctx: &eframe::egui::Context) {
    if win.needs_fresh_window() {
        crate::log::info("Window was hidden for a long time / across sleep: opening it in a fresh instance");
        #[cfg(windows)]
        unsafe {
            // let the new process bring its window to the front
            use windows_sys::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
            AllowSetForegroundWindow(ASFW_ANY);
        }
        if crate::watchdog::spawn_new_instance(true, true) {
            // hand the fans to the SMC until the new instance takes over (~2 s)
            let w = lk(worker).clone();
            w.shutdown();
            TRAY.with(|c| {
                if let Ok(g) = c.try_borrow() {
                    if let Some(t) = g.as_ref() {
                        let _ = t.icon.set_visible(false);
                    }
                }
            });
            std::process::exit(0);
        }
        crate::log::warn("Could not start a fresh instance, showing the old window");
    }
    win.show(ctx);
}
use std::sync::{Arc, Mutex};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

/// Simple 32×32 fan icon drawn in code (no image files needed).
pub fn icon_rgba(size: u32) -> Vec<u8> {
    let mut px = vec![0u8; (size * size * 4) as usize];
    let c = (size as f32 - 1.0) / 2.0;
    let r_out = size as f32 / 2.0 - 0.5;
    for y in 0..size {
        for x in 0..size {
            let (dx, dy) = (x as f32 - c, y as f32 - c);
            let r = (dx * dx + dy * dy).sqrt();
            let i = ((y * size + x) * 4) as usize;
            if r > r_out {
                continue;
            }
            // dark disc with a blue rim
            let (mut cr, mut cg, mut cb) = (30u8, 34u8, 42u8);
            if r > r_out - 2.2 {
                (cr, cg, cb) = (80, 160, 255);
            } else if r < r_out * 0.18 {
                (cr, cg, cb) = (200, 220, 255);
            } else {
                // three curved blades
                let a = dy.atan2(dx) + r / r_out * 1.2;
                let blade = (a * 3.0).rem_euclid(std::f32::consts::TAU);
                if blade < 2.2 {
                    (cr, cg, cb) = (110, 185, 255);
                }
            }
            px[i..i + 4].copy_from_slice(&[cr, cg, cb, 255]);
        }
    }
    px
}

/// 5×7 bitmap glyphs for the temperature shown in the tray icon.
fn glyph(c: char) -> Option<[u8; 7]> {
    Some(match c {
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        _ => return None,
    })
}

/// 32×32 RGBA icon with up to three digits on a dark rounded square.
pub fn text_icon_rgba(text: &str, color: [u8; 3]) -> Vec<u8> {
    const S: usize = 32;
    let mut px = vec![0u8; S * S * 4];
    let r = 5.0f32;
    for y in 0..S {
        for x in 0..S {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let (cx, cy) = (fx.clamp(r, S as f32 - r), fy.clamp(r, S as f32 - r));
            if (fx - cx).powi(2) + (fy - cy).powi(2) <= r * r {
                let i = (y * S + x) * 4;
                px[i..i + 4].copy_from_slice(&[20, 22, 28, 255]);
            }
        }
    }
    let chars: Vec<[u8; 7]> = text.chars().filter_map(glyph).take(3).collect();
    if chars.is_empty() {
        return px;
    }
    let n = chars.len();
    // Two digits: 3 px wide strokes; three digits (100+ or °F): 2 px.
    let (sx, sy) = if n <= 2 { (3usize, 4usize) } else { (2usize, 4usize) };
    let gap = 1usize;
    let total_w = n * 5 * sx + (n - 1) * gap;
    let x0 = S.saturating_sub(total_w) / 2;
    let y0 = S.saturating_sub(7 * sy) / 2;
    for (ci, g) in chars.iter().enumerate() {
        let gx = x0 + ci * (5 * sx + gap);
        for (row, bits) in g.iter().enumerate() {
            for col in 0..5usize {
                if bits & (0b10000 >> col) == 0 {
                    continue;
                }
                for dy in 0..sy {
                    for dx in 0..sx {
                        let (x, y) = (gx + col * sx + dx, y0 + row * sy + dy);
                        if x < S && y < S {
                            let i = (y * S + x) * 4;
                            px[i..i + 4].copy_from_slice(&[color[0], color[1], color[2], 255]);
                        }
                    }
                }
            }
        }
    }
    px
}

fn temp_rgb(c: f64) -> [u8; 3] {
    if c > 82.0 {
        [255, 80, 70]
    } else if c >= 65.0 {
        [255, 175, 50]
    } else {
        [110, 225, 140]
    }
}

pub struct Tray {
    icon: TrayIcon,
    worker: Arc<Mutex<Worker>>,
    mode_auto: CheckMenuItem,
    mode_custom: CheckMenuItem,
    mode_silent: CheckMenuItem,
    mode_blast: CheckMenuItem,
    temp_off: CheckMenuItem,
    temp_cpu: CheckMenuItem,
    temp_gpu: CheckMenuItem,
    temp_max: CheckMenuItem,
    temp_menu: Submenu,
    show: MenuItem,
    quit: MenuItem,
    /// Language the menu texts were last set in.
    lang: Option<Lang>,
    last_tooltip: String,
    /// What the icon currently shows: None = fan icon, Some = (text, color).
    last_icon: Option<(String, [u8; 3])>,
}

thread_local! {
    /// The tray lives on the UI thread (it is not `Send`); the timer below runs there too.
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

/// Create the tray icon and start its 1 s refresh timer. Returns false if the
/// tray icon could not be created.
pub fn install(worker: Arc<Mutex<Worker>>, win: Arc<WindowCtl>, ctx: eframe::egui::Context) -> bool {
    match Tray::new(worker, win, ctx) {
        Ok(t) => {
            TRAY.with(|c| *c.borrow_mut() = Some(t));
            #[cfg(windows)]
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::SetTimer(std::ptr::null_mut(), 0, 1000, Some(timer_proc));
            }
            refresh();
            true
        }
        Err(_) => false,
    }
}

/// Update tray icon, tooltip and check marks from the latest worker snapshot.
pub fn refresh() {
    TRAY.with(|c| {
        if let Ok(mut g) = c.try_borrow_mut() {
            if let Some(t) = g.as_mut() {
                t.update();
            }
        }
    });
}

#[cfg(windows)]
unsafe extern "system" fn timer_proc(_hwnd: windows_sys::Win32::Foundation::HWND, _msg: u32, _id: usize, _time: u32) {
    // Never let a panic cross the FFI boundary (it would abort the process).
    let _ = std::panic::catch_unwind(refresh);
}

impl Tray {
    fn new(worker: Arc<Mutex<Worker>>, win: Arc<WindowCtl>, ctx: eframe::egui::Context) -> anyhow::Result<Self> {
        let mode_auto = CheckMenuItem::new("Auto (Hardware)", true, false, None);
        let mode_custom = CheckMenuItem::new("Predictive", true, true, None);
        let mode_silent = CheckMenuItem::new("Silent", true, false, None);
        let mode_blast = CheckMenuItem::new("Full Blast", true, false, None);
        let temp_off = CheckMenuItem::new("Off (fan icon)", true, true, None);
        let temp_cpu = CheckMenuItem::new("CPU", true, false, None);
        let temp_gpu = CheckMenuItem::new("dGPU", true, false, None);
        let temp_max = CheckMenuItem::new("Max (CPU / dGPU)", true, false, None);
        let temp_menu = Submenu::new("Temperature in tray icon", true);
        temp_menu.append(&temp_off)?;
        temp_menu.append(&temp_cpu)?;
        temp_menu.append(&temp_gpu)?;
        temp_menu.append(&temp_max)?;
        let sep1 = PredefinedMenuItem::separator();
        let show = MenuItem::new("Show WMF Control", true, None);
        let sep2 = PredefinedMenuItem::separator();
        let quit = MenuItem::new("Quit (fans back to Auto)", true, None);

        let menu = Menu::new();
        menu.append(&mode_auto)?;
        menu.append(&mode_custom)?;
        menu.append(&mode_silent)?;
        menu.append(&mode_blast)?;
        menu.append(&sep1)?;
        menu.append(&temp_menu)?;
        menu.append(&show)?;
        menu.append(&sep2)?;
        menu.append(&quit)?;

        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip("WMF Control")
            .with_icon(Icon::from_rgba(icon_rgba(32), 32, 32)?)
            .build()?;

        let auto_id = mode_auto.id().clone();
        let custom_id = mode_custom.id().clone();
        let silent_id = mode_silent.id().clone();
        let blast_id = mode_blast.id().clone();
        let t_off_id = temp_off.id().clone();
        let t_cpu_id = temp_cpu.id().clone();
        let t_gpu_id = temp_gpu.id().clone();
        let t_max_id = temp_max.id().clone();
        let show_id = show.id().clone();
        let quit_id = quit.id().clone();

        {
            let (worker, win, ctx) = (worker.clone(), win.clone(), ctx.clone());
            MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
                let send = |c: Command| {
                    let w = lk(&worker).clone();
                    let _ = w.tx.send(c);
                    ctx.request_repaint();
                };
                if e.id == auto_id {
                    send(Command::SetProfile(Profile::Auto));
                } else if e.id == custom_id {
                    send(Command::SetProfile(Profile::Custom));
                } else if e.id == silent_id {
                    send(Command::SetProfile(Profile::Silent));
                } else if e.id == blast_id {
                    send(Command::SetProfile(Profile::FullBlast));
                } else if e.id == t_off_id {
                    send(Command::SetTrayTemp(TrayTemp::Off));
                } else if e.id == t_cpu_id {
                    send(Command::SetTrayTemp(TrayTemp::Cpu));
                } else if e.id == t_gpu_id {
                    send(Command::SetTrayTemp(TrayTemp::Gpu));
                } else if e.id == t_max_id {
                    send(Command::SetTrayTemp(TrayTemp::MaxCpuGpu));
                } else if e.id == show_id {
                    open_window(&worker, &win, &ctx);
                } else if e.id == quit_id {
                    // Fans are handed back to the SMC before the process exits
                    // (bounded wait, so a stuck worker can't freeze Quit).
                    let w = lk(&worker).clone();
                    w.shutdown();
                    std::process::exit(0);
                }
            }));
        }
        let worker_for_click = worker.clone();
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            let restore = matches!(
                e,
                TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }
                    | TrayIconEvent::DoubleClick { button: MouseButton::Left, .. }
            );
            if restore {
                open_window(&worker_for_click, &win, &ctx);
            }
        }));

        Ok(Tray {
            icon,
            worker,
            mode_auto,
            mode_custom,
            mode_silent,
            mode_blast,
            temp_off,
            temp_cpu,
            temp_gpu,
            temp_max,
            temp_menu,
            show,
            quit,
            lang: None,
            last_tooltip: String::new(),
            last_icon: None,
        })
    }

    /// (Re)write all menu texts in the current language.
    fn set_menu_texts(&mut self) {
        let l = crate::i18n::current();
        if self.lang == Some(l) {
            return;
        }
        self.lang = Some(l);
        self.mode_auto.set_text(crate::i18n::profile_name(Profile::Auto));
        self.mode_custom.set_text(crate::i18n::profile_name(Profile::Custom));
        self.mode_silent.set_text(crate::i18n::profile_name(Profile::Silent));
        self.mode_blast.set_text(crate::i18n::profile_name(Profile::FullBlast));
        self.temp_menu.set_text(tr("Temperature in tray icon", "Teplota v ikone"));
        self.temp_off.set_text(tr("Off (fan icon)", "Vypnutá (ikona ventilátora)"));
        self.temp_cpu.set_text("CPU");
        self.temp_gpu.set_text("dGPU");
        self.temp_max.set_text(tr("Max (CPU / dGPU)", "Max (CPU / dGPU)"));
        self.show.set_text(tr("Show WMF Control", "Zobraziť WMF Control"));
        self.quit.set_text(tr("Quit (fans back to Auto)", "Ukončiť (ventilátory späť na Auto)"));
    }

    fn update(&mut self) {
        self.set_menu_texts();
        let w = lk(&self.worker).clone();
        let snap: Snapshot = lk(&w.shared).clone();

        // --- check marks ---
        self.mode_auto.set_checked(snap.profile == Profile::Auto && !snap.full_blast);
        self.mode_custom.set_checked(snap.profile == Profile::Custom && !snap.full_blast);
        self.mode_silent.set_checked(snap.profile == Profile::Silent && !snap.full_blast);
        self.mode_blast.set_checked(snap.profile == Profile::FullBlast || snap.full_blast);
        self.temp_off.set_checked(snap.tray_temp == TrayTemp::Off);
        self.temp_cpu.set_checked(snap.tray_temp == TrayTemp::Cpu);
        self.temp_gpu.set_checked(snap.tray_temp == TrayTemp::Gpu);
        self.temp_max.set_checked(snap.tray_temp == TrayTemp::MaxCpuGpu);

        let fmt = |c: f64| {
            if snap.fahrenheit {
                format!("{:.0}°F", c * 9.0 / 5.0 + 32.0)
            } else {
                format!("{c:.0}°C")
            }
        };
        let cpu = (snap.cpu_temp > 0.0).then_some(snap.cpu_temp);
        let gpu = snap.gpu_temp;

        // --- tooltip (Windows limits it to 127 characters) ---
        let profile_name = if snap.full_blast {
            crate::i18n::profile_name(Profile::FullBlast)
        } else {
            crate::i18n::profile_name(snap.profile)
        };
        let mut tip = format!("WMF Control [{profile_name}]");
        if let Some(e) = &snap.error {
            tip += &format!("\n{}", e.lines().next().unwrap_or(""));
        }
        let mut temps = Vec::new();
        if let Some(c) = cpu {
            temps.push(format!("CPU {}", fmt(c)));
        }
        if let Some(g) = gpu {
            temps.push(format!("GPU {}", fmt(g)));
        }
        if !temps.is_empty() {
            tip += &format!("\n{}", temps.join(" | "));
            if snap.predictive.is_active {
                tip += &format!(" [+{:.0}°]", snap.predictive.boost_c);
            }
        }
        let fans: Vec<String> = snap.fans.iter().map(|f| format!("F{} {:.0}", f.index + 1, f.actual)).collect();
        if !fans.is_empty() {
            tip += &format!("\n{} RPM", fans.join(" | "));
        }
        if snap.guard_level > 0 {
            tip += tr("\nThermal guard active", "\nOchrana teploty aktívna");
        }
        let tip: String = tip.chars().take(127).collect();
        if tip != self.last_tooltip {
            let _ = self.icon.set_tooltip(Some(&tip));
            self.last_tooltip = tip;
        }

        // --- icon ---
        let shown = if !snap.ready || snap.error.is_some() {
            None
        } else {
            let value = match snap.tray_temp {
                TrayTemp::Off => None,
                TrayTemp::Cpu => Some(cpu),
                TrayTemp::Gpu => Some(gpu),
                TrayTemp::MaxCpuGpu => Some(match (cpu, gpu) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                }),
            };
            value.map(|v| match v {
                Some(c) => {
                    let d = if snap.fahrenheit { c * 9.0 / 5.0 + 32.0 } else { c };
                    (format!("{:.0}", d.clamp(0.0, 999.0)), temp_rgb(c))
                }
                None => ("--".to_string(), [150, 150, 150]),
            })
        };
        if shown != self.last_icon {
            let icon = match &shown {
                Some((text, color)) => Icon::from_rgba(text_icon_rgba(text, *color), 32, 32),
                None => Icon::from_rgba(icon_rgba(32), 32, 32),
            };
            if let Ok(icon) = icon {
                if self.icon.set_icon(Some(icon)).is_ok() {
                    self.last_icon = shown;
                }
            }
        }
    }
}

pub struct WindowCtl {
    pub hwnd: AtomicIsize,
    pub hidden: Arc<AtomicBool>,
    /// "Minimize to system tray" preference.
    pub minimize_to_tray: AtomicBool,
    /// When the window was hidden (ms since start, see `control::now_ms`).
    pub hidden_at_ms: AtomicU64,
    /// `control::resume_count()` at the moment the window was hidden.
    pub resumes_at_hide: AtomicU32,
    /// When the window was last opened from the tray.
    pub show_req_ms: AtomicU64,
    /// When the window last drew a visible frame.
    pub last_frame_ms: AtomicU64,
}

impl WindowCtl {
    pub fn new(minimize_to_tray: bool, start_hidden: bool) -> Arc<Self> {
        let w = Arc::new(WindowCtl {
            hwnd: AtomicIsize::new(0),
            hidden: Arc::new(AtomicBool::new(start_hidden)),
            minimize_to_tray: AtomicBool::new(minimize_to_tray),
            hidden_at_ms: AtomicU64::new(0),
            resumes_at_hide: AtomicU32::new(0),
            show_req_ms: AtomicU64::new(0),
            last_frame_ms: AtomicU64::new(0),
        });
        // A minimized window gets no egui frames, so watch the native state instead.
        let watch = w.clone();
        std::thread::Builder::new()
            .name("tray-watch".into())
            .spawn(move || {
                use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible};
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(150));
                    let h = watch.hwnd.load(Ordering::Relaxed);
                    if h == 0 || !watch.minimize_to_tray.load(Ordering::Relaxed) {
                        continue;
                    }
                    let minimized = unsafe { IsIconic(h as _) != 0 && IsWindowVisible(h as _) != 0 };
                    if minimized {
                        watch.hide();
                    }
                }
            })
            .ok();
        w
    }

    pub fn hide(&self) {
        let h = self.hwnd.load(Ordering::Relaxed);
        if h != 0 {
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(h as _, windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE) };
        }
        if !self.hidden.swap(true, Ordering::Relaxed) {
            self.hidden_at_ms.store(crate::control::now_ms(), Ordering::Relaxed);
            self.resumes_at_hide.store(crate::control::resume_count(), Ordering::Relaxed);
        }
    }

    /// The window has been hidden across a sleep/resume or for a long time. Its
    /// OpenGL surface may no longer be drawable then (the window shows up white),
    /// so it is reopened in a fresh instance instead.
    pub fn needs_fresh_window(&self) -> bool {
        if !self.hidden.load(Ordering::Relaxed) {
            return false;
        }
        let hidden_for = crate::control::now_ms().saturating_sub(self.hidden_at_ms.load(Ordering::Relaxed));
        hidden_for > FRESH_WINDOW_AFTER_MS || crate::control::resume_count() != self.resumes_at_hide.load(Ordering::Relaxed)
    }

    pub fn show(&self, ctx: &eframe::egui::Context) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow};
        let h = self.hwnd.load(Ordering::Relaxed);
        if h != 0 {
            unsafe {
                ShowWindow(h as _, SW_SHOW);
                ShowWindow(h as _, SW_RESTORE);
                SetForegroundWindow(h as _);
            }
        }
        self.show_req_ms.store(crate::control::now_ms(), Ordering::Relaxed);
        self.hidden.store(false, Ordering::Relaxed);
        ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Visible(true));
        ctx.request_repaint();
    }
}
