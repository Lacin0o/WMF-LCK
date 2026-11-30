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

/// Hidden-state of the main window, readable after the window is gone
/// (`main` uses it to restart in the same state after a renderer crash).
pub static WINDOW_HIDDEN: std::sync::OnceLock<Arc<AtomicBool>> = std::sync::OnceLock::new();

/// Set when a newer instance asked this one to quit (see `main::handover`).
pub static QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Show the main window - or, if it has been hidden across a sleep or for a long
/// time, hand over to a fresh instance that opens a newly created window.
fn open_window(worker: &Arc<Mutex<Worker>>, win: &WindowCtl, ctx: &eframe::egui::Context) {
    if win.needs_fresh_window() {
        crate::log::info("Window was hidden across sleep: opening it in a fresh instance");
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
            crate::cpupower::restore();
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

/// Application icon (fan in a rounded square, blue or red like the accent),
/// drawn from `assets/icon*.svg`. Sizes below 48 px use the simplified small
/// variant. Returns RGBA pixels of `size` × `size`.
pub fn icon_rgba(size: u32) -> Vec<u8> {
    const BLUE_32: &[u8] = include_bytes!("../assets/icon_32.rgba");
    const BLUE_64: &[u8] = include_bytes!("../assets/icon_64.rgba");
    const RED_32: &[u8] = include_bytes!("../assets/icon_red_32.rgba");
    const RED_64: &[u8] = include_bytes!("../assets/icon_red_64.rgba");
    let red = crate::theme::is_red();
    let (src, s) = match (size >= 48, red) {
        (false, false) => (BLUE_32, 32u32),
        (false, true) => (RED_32, 32),
        (true, false) => (BLUE_64, 64),
        (true, true) => (RED_64, 64),
    };
    if size == s {
        return src.to_vec();
    }
    // nearest-neighbour resample for any other size
    let mut out = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let (sx, sy) = (x * s / size.max(1), y * s / size.max(1));
            let si = ((sy * s + sx) * 4) as usize;
            let di = ((y * size + x) * 4) as usize;
            out[di..di + 4].copy_from_slice(&src[si..si + 4]);
        }
    }
    out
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

/// Anti-aliased coverage mask (0-255 per pixel) of `text` drawn by Windows in
/// Segoe UI Bold - the same font as the Windows clock. None if GDI fails.
#[cfg(windows)]
fn gdi_text_mask(text: &str, size: i32) -> Option<Vec<u8>> {
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{
        ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS, CreateCompatibleDC, CreateDIBSection,
        CreateFontW, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject,
        DrawTextW, FW_BOLD, GdiFlush, GetDC, OUT_DEFAULT_PRECIS, ReleaseDC, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
    };
    unsafe {
        let screen = GetDC(null_mut());
        if screen.is_null() {
            return None;
        }
        let dc = CreateCompatibleDC(screen);
        if dc.is_null() {
            ReleaseDC(null_mut(), screen);
            return None;
        }
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = size;
        bmi.bmiHeader.biHeight = -size; // top-down
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;
        let mut bits: *mut c_void = null_mut();
        let bmp = CreateDIBSection(screen, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bmp.is_null() || bits.is_null() {
            if !bmp.is_null() {
                DeleteObject(bmp);
            }
            DeleteDC(dc);
            ReleaseDC(null_mut(), screen);
            return None;
        }
        let old_bmp = SelectObject(dc, bmp);
        let n = text.chars().count();
        let h = if n <= 2 { (size as f32 * 0.86) as i32 } else { (size as f32 * 0.62) as i32 };
        let face: Vec<u16> = "Segoe UI".encode_utf16().chain(std::iter::once(0)).collect();
        let font = CreateFontW(
            -h,
            0,
            0,
            0,
            FW_BOLD as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            ANTIALIASED_QUALITY as u32,
            DEFAULT_PITCH as u32,
            face.as_ptr(),
        );
        let mut mask = None;
        if !font.is_null() {
            let old_font = SelectObject(dc, font);
            let px = std::slice::from_raw_parts_mut(bits as *mut u8, (size * size * 4) as usize);
            px.fill(0);
            SetTextColor(dc, 0x00FF_FFFF);
            SetBkMode(dc, TRANSPARENT as i32);
            let mut rc = RECT { left: 0, top: 0, right: size, bottom: size };
            let wtext: Vec<u16> = text.encode_utf16().collect();
            DrawTextW(dc, wtext.as_ptr(), wtext.len() as i32, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            GdiFlush();
            // white text on black: the brightness is the coverage
            mask = Some(px.chunks_exact(4).map(|c| c[0].max(c[1]).max(c[2])).collect::<Vec<u8>>());
            SelectObject(dc, old_font);
            DeleteObject(font);
        }
        SelectObject(dc, old_bmp);
        DeleteObject(bmp);
        DeleteDC(dc);
        ReleaseDC(null_mut(), screen);
        mask
    }
}

#[cfg(not(windows))]
fn gdi_text_mask(_text: &str, _size: i32) -> Option<Vec<u8>> {
    None
}

/// Temperature digits in Segoe UI Bold on a transparent background with a thin
/// dark outline, readable on light and dark taskbars. Falls back to the bitmap
/// digits when GDI is not available.
pub fn temp_icon_rgba(text: &str, color: [u8; 3]) -> Vec<u8> {
    const S: usize = 32;
    let Some(mask) = gdi_text_mask(text, S as i32).filter(|m| m.len() == S * S && m.iter().any(|&a| a > 0)) else {
        return text_icon_rgba(text, color);
    };
    let mut out = vec![0u8; S * S * 4];
    for y in 0..S {
        for x in 0..S {
            let a = mask[y * S + x] as f32 / 255.0;
            // outline = coverage dilated by one pixel
            let mut d = 0u8;
            for yy in y.saturating_sub(1)..=(y + 1).min(S - 1) {
                for xx in x.saturating_sub(1)..=(x + 1).min(S - 1) {
                    d = d.max(mask[yy * S + xx]);
                }
            }
            let o = d as f32 / 255.0 * 0.85;
            let out_a = a + o * (1.0 - a);
            if out_a <= 0.0 {
                continue;
            }
            let i = (y * S + x) * 4;
            for k in 0..3 {
                // text colour over a black outline
                out[i + k] = ((color[k] as f32 * a) / out_a).round().clamp(0.0, 255.0) as u8;
            }
            out[i + 3] = (out_a * 255.0).round() as u8;
        }
    }
    out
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
    /// CPU power presets (W, 0 = Apple's own limits) for the current power source.
    power_menu: Submenu,
    power_items: Vec<(CheckMenuItem, u32)>,
    turbo: CheckMenuItem,
    show: MenuItem,
    quit: MenuItem,
    /// Language the menu texts were last set in.
    lang: Option<Lang>,
    last_tooltip: String,
    /// What the icon currently shows: None = fan icon, Some = (text, color).
    last_icon: Option<(String, [u8; 3])>,
    /// Accent the fan icon was drawn in.
    last_red: bool,
    /// Title of the CPU power submenu last set.
    last_power_title: &'static str,
}

/// CPU power presets in the tray menu (W, 0 = Apple's own limits).
const POWER_PRESETS: [u32; 6] = [10, 15, 20, 30, 45, 0];

fn power_label(w: u32) -> String {
    match w {
        10 => tr("Battery 10 W", "Batéria 10 W").to_string(),
        15 => tr("Quiet 15 W", "Tichý 15 W").to_string(),
        20 => tr("Balanced 20 W", "Vyvážený 20 W").to_string(),
        30 => tr("Performance 30 W", "Výkon 30 W").to_string(),
        45 => "TDP 45 W".to_string(),
        0 => tr("Apple (no limit)", "Apple (bez limitu)").to_string(),
        w => format!("{w} W"),
    }
}

thread_local! {
    /// The tray lives on the UI thread (it is not `Send`); the timer below runs there too.
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

/// Remove the tray icon (UI thread only), e.g. before exiting after a crash.
pub fn remove_icon() {
    TRAY.with(|c| {
        if let Ok(mut g) = c.try_borrow_mut() {
            if let Some(t) = g.as_ref() {
                let _ = t.icon.set_visible(false);
            }
            *g = None;
        }
    });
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
        let power_menu = Submenu::new("CPU power", true);
        let mut power_items = Vec::new();
        for w in POWER_PRESETS {
            let item = CheckMenuItem::new(power_label(w), true, false, None);
            power_menu.append(&item)?;
            power_items.push((item, w));
        }
        let turbo = CheckMenuItem::new("Turbo Boost", true, true, None);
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
        menu.append(&power_menu)?;
        menu.append(&turbo)?;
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
        let power_ids: Vec<_> = power_items.iter().map(|(i, w)| (i.id().clone(), *w)).collect();
        let turbo_id = turbo.id().clone();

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
                } else if let Some(&(_, w)) = power_ids.iter().find(|(id, _)| *id == e.id) {
                    // change the preset of the current power source
                    let wk = lk(&worker).clone();
                    let snap: Snapshot = lk(&wk.shared).clone();
                    let mut c = snap.cpu_limit.clone();
                    if snap.on_battery && c.battery_power_w.is_some() {
                        c.battery_power_w = Some(w);
                    } else {
                        c.power_w = w;
                    }
                    send(Command::SetCpuLimit(c));
                } else if e.id == turbo_id {
                    let wk = lk(&worker).clone();
                    let snap: Snapshot = lk(&wk.shared).clone();
                    let mut c = snap.cpu_limit.clone();
                    c.turbo_enabled = !c.turbo_enabled;
                    send(Command::SetCpuLimit(c));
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
            power_menu,
            power_items,
            turbo,
            show,
            quit,
            lang: None,
            last_tooltip: String::new(),
            last_icon: None,
            last_red: crate::theme::is_red(),
            last_power_title: "",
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
        for (item, w) in &self.power_items {
            item.set_text(power_label(*w));
        }
        self.show.set_text(tr("Show WMF Control", "Zobraziť WMF Control"));
        self.quit.set_text(tr("Quit (fans back to Auto)", "Ukončiť (ventilátory späť na Auto)"));
    }

    fn update(&mut self) {
        if QUIT_REQUESTED.load(Ordering::Relaxed) {
            // clean handover to the new instance: fans back to the SMC (and the CPU
            // limit removed) by the worker, tray icon gone, then exit
            let w = lk(&self.worker).clone();
            w.shutdown();
            crate::cpupower::restore();
            let _ = self.icon.set_visible(false);
            std::process::exit(0);
        }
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
        let user_w = snap.cpu_limit.user_power_w(snap.on_battery);
        for (item, w) in &self.power_items {
            item.set_checked(*w == user_w);
        }
        self.turbo.set_checked(snap.cpu_limit.turbo_enabled);
        let power_title = if snap.on_battery {
            tr("CPU power (battery)", "Príkon CPU (batéria)")
        } else {
            tr("CPU power (AC power)", "Príkon CPU (adaptér)")
        };
        if self.last_power_title != power_title {
            self.power_menu.set_text(power_title);
            self.last_power_title = power_title;
        }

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
            tip += tr("\nThermal guard active", "\nTepelná ochrana aktívna");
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
        let red = crate::theme::is_red();
        if shown != self.last_icon || (shown.is_none() && red != self.last_red) {
            let icon = match &shown {
                Some((text, color)) => Icon::from_rgba(temp_icon_rgba(text, *color), 32, 32),
                None => Icon::from_rgba(icon_rgba(32), 32, 32),
            };
            if let Ok(icon) = icon {
                if self.icon.set_icon(Some(icon)).is_ok() {
                    self.last_icon = shown;
                    self.last_red = red;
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
        let _ = WINDOW_HIDDEN.set(w.hidden.clone());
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

    /// The window has been hidden across a sleep/resume. The GPU driver may have been
    /// reset meanwhile (the window could show up white), so it is reopened in a fresh
    /// instance instead. Surface loss alone is handled by the wgpu renderer itself.
    pub fn needs_fresh_window(&self) -> bool {
        self.hidden.load(Ordering::Relaxed)
            && crate::control::resume_count() != self.resumes_at_hide.load(Ordering::Relaxed)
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
