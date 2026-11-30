// WMF Control (Windows Mac Fan Control) - MIT License
//! Visual style (dark cards, one accent color) and the small custom widgets used by
//! the main window: pills, chips, segmented buttons, switches, live graphs and the
//! fan speed gauge.

use crate::config::Accent;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontFamily, FontId, Frame, Margin, Rect, Response, RichText, Sense, Stroke, Ui,
    Vec2, pos2, vec2,
};
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy)]
pub struct Pal {
    pub bg: Color32,
    pub card: Color32,
    pub card2: Color32,
    pub track: Color32,
    pub txt: Color32,
    pub dim: Color32,
    /// Accent color (values, active switches, primary button).
    pub acc: Color32,
    /// Dark accent (secondary button, selected chip).
    pub acc_d: Color32,
    /// Selected segment.
    pub acc_sel: Color32,
    /// Text on top of the accent color.
    pub on_acc: Color32,
    pub good: Color32,
    pub warn: Color32,
    pub bad: Color32,
    pub orange: Color32,
    pub violet: Color32,
}

static ACCENT: AtomicU8 = AtomicU8::new(0);

pub fn set_accent(a: Accent) {
    ACCENT.store(if a == Accent::Red { 1 } else { 0 }, Ordering::Relaxed);
}

pub fn is_red() -> bool {
    ACCENT.load(Ordering::Relaxed) == 1
}

pub fn pal() -> Pal {
    let red = ACCENT.load(Ordering::Relaxed) == 1;
    let base = Pal {
        bg: Color32::from_rgb(0x11, 0x13, 0x17),
        card: Color32::from_rgb(0x1a, 0x1d, 0x23),
        card2: Color32::from_rgb(0x23, 0x27, 0x31),
        track: Color32::from_rgb(0x2e, 0x33, 0x3f),
        txt: Color32::from_rgb(0xe8, 0xea, 0xed),
        dim: Color32::from_rgb(0x8b, 0x93, 0xa1),
        acc: Color32::from_rgb(0x4c, 0xc2, 0xff),
        acc_d: Color32::from_rgb(0x1f, 0x5a, 0x78),
        acc_sel: Color32::from_rgb(0x2a, 0x7f, 0xb0),
        on_acc: Color32::from_rgb(0x04, 0x14, 0x1c),
        good: Color32::from_rgb(0x4a, 0xde, 0x80),
        warn: Color32::from_rgb(0xfb, 0xbf, 0x24),
        bad: Color32::from_rgb(0xf8, 0x51, 0x49),
        orange: Color32::from_rgb(0xff, 0x8a, 0x65),
        violet: Color32::from_rgb(0xc0, 0x84, 0xfc),
    };
    if red {
        Pal {
            acc: Color32::from_rgb(0xff, 0x4d, 0x4f),
            acc_d: Color32::from_rgb(0x6e, 0x1d, 0x22),
            acc_sel: Color32::from_rgb(0xc4, 0x2b, 0x31),
            on_acc: Color32::WHITE,
            ..base
        }
    } else {
        base
    }
}

/// Font family with the bold Segoe UI face (falls back to the normal font).
pub fn bold_family() -> FontFamily {
    FontFamily::Name("bold".into())
}

pub fn bold(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).family(bold_family()).size(size)
}

/// Load Segoe UI from Windows (same font as the Windows UI); keep egui's fonts as fallback
/// for symbols. Always defines the "bold" family so it can be used safely.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let dir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    let load = |file: &str| std::fs::read(std::path::Path::new(&dir).join("Fonts").join(file)).ok();
    let proportional = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mut bold_list = proportional.clone();
    if let Some(regular) = load("segoeui.ttf") {
        fonts.font_data.insert("segoe".into(), std::sync::Arc::new(egui::FontData::from_owned(regular)));
        if let Some(list) = fonts.families.get_mut(&FontFamily::Proportional) {
            list.insert(0, "segoe".into());
        }
        bold_list.insert(0, "segoe".into());
    }
    if let Some(b) = load("segoeuib.ttf") {
        fonts.font_data.insert("segoe_bold".into(), std::sync::Arc::new(egui::FontData::from_owned(b)));
        bold_list.insert(0, "segoe_bold".into());
    }
    fonts.families.insert(bold_family(), bold_list);
    ctx.set_fonts(fonts);
}

/// Dark visuals with the current accent color.
pub fn apply(ctx: &egui::Context) {
    let p = pal();
    let mut v = egui::Visuals::dark();
    v.panel_fill = p.bg;
    v.window_fill = p.card;
    v.window_stroke = Stroke::new(1.0, p.card2);
    v.window_corner_radius = CornerRadius::same(14);
    v.menu_corner_radius = CornerRadius::same(10);
    v.extreme_bg_color = Color32::from_rgb(0x0c, 0x0e, 0x11);
    v.faint_bg_color = p.card2;
    v.code_bg_color = p.card2;
    v.hyperlink_color = p.acc;
    v.warn_fg_color = p.warn;
    v.error_fg_color = p.bad;
    v.selection.bg_fill = p.acc_sel;
    v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    v.striped = true;

    let r = CornerRadius::same(10);
    v.widgets.noninteractive.bg_fill = p.card;
    v.widgets.noninteractive.weak_bg_fill = p.card;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.card2);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.txt);
    v.widgets.noninteractive.corner_radius = r;
    v.widgets.inactive.bg_fill = p.card2;
    v.widgets.inactive.weak_bg_fill = p.card2;
    v.widgets.inactive.bg_stroke = Stroke::NONE;
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, p.txt);
    v.widgets.inactive.corner_radius = r;
    v.widgets.hovered.bg_fill = p.acc_d;
    v.widgets.hovered.weak_bg_fill = p.acc_d;
    v.widgets.hovered.bg_stroke = Stroke::NONE;
    v.widgets.hovered.fg_stroke = Stroke::new(1.5, Color32::WHITE);
    v.widgets.hovered.corner_radius = r;
    v.widgets.active.bg_fill = p.acc_sel;
    v.widgets.active.weak_bg_fill = p.acc_sel;
    v.widgets.active.bg_stroke = Stroke::NONE;
    v.widgets.active.fg_stroke = Stroke::new(1.5, Color32::WHITE);
    v.widgets.active.corner_radius = r;
    v.widgets.open.bg_fill = p.card2;
    v.widgets.open.weak_bg_fill = p.card2;
    v.widgets.open.corner_radius = r;
    ctx.set_visuals(v);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.button_padding = vec2(12.0, 5.0);
        s.spacing.interact_size.y = 24.0;
    });
}

/// Rounded card (main surface).
pub fn card() -> Frame {
    Frame::new().fill(pal().card).corner_radius(16).inner_margin(Margin::same(14))
}

/// Rounded card one level deeper (inside a card).
pub fn card2() -> Frame {
    Frame::new().fill(pal().card2).corner_radius(12).inner_margin(Margin::same(10))
}

/// Small rounded label with a colored dot, e.g. "● admin".
pub fn pill(ui: &mut Ui, dot: Color32, text: &str) -> Response {
    let p = pal();
    Frame::new()
        .fill(p.card)
        .corner_radius(12)
        .inner_margin(Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            ui.horizontal(|ui| {
                ui.label(RichText::new("●").color(dot).size(11.0));
                ui.label(RichText::new(text).color(p.txt).size(13.0));
            });
        })
        .response
}

/// Rounded "chip" button (presets, small actions).
pub fn chip(ui: &mut Ui, text: &str, selected: bool) -> Response {
    let p = pal();
    let (fill, col) = if selected { (p.acc_sel, Color32::WHITE) } else { (p.card2, p.txt) };
    ui.add(
        egui::Button::new(RichText::new(text).color(col).size(13.0))
            .fill(fill)
            .corner_radius(14)
            .min_size(vec2(0.0, 28.0)),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BtnKind {
    Primary,
    Secondary,
    Danger,
    Plain,
}

/// Big rounded action button (bottom bar).
pub fn big_button(ui: &mut Ui, text: &str, kind: BtnKind, enabled: bool) -> Response {
    let p = pal();
    let (fill, col) = match kind {
        BtnKind::Primary => (p.acc, p.on_acc),
        BtnKind::Secondary => (p.acc_d, Color32::WHITE),
        BtnKind::Danger => (Color32::from_rgb(0xc8, 0x2d, 0x28), Color32::WHITE),
        BtnKind::Plain => (p.card2, p.txt),
    };
    ui.add_enabled(
        enabled,
        egui::Button::new(bold(text, 14.0).color(col))
            .fill(fill)
            .corner_radius(18)
            .min_size(vec2(120.0, 36.0)),
    )
}

/// Segmented control. Returns the newly selected value when clicked.
/// `full_width`: segments share the whole available width (tabs).
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, current: T, opts: &[(T, &str)], full_width: bool) -> Option<T> {
    let p = pal();
    let mut out = None;
    let outer_w = ui.available_width();
    Frame::new().fill(p.card2).corner_radius(10).inner_margin(Margin::same(3)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.horizontal(|ui| {
            let n = opts.len().max(1) as f32;
            let seg_w = ((outer_w - 6.0 - 2.0 * (n - 1.0)) / n).max(30.0);
            for (v, label) in opts {
                let sel = *v == current;
                let btn = egui::Button::new(RichText::new(*label).color(if sel { Color32::WHITE } else { p.txt }).size(13.0))
                    .fill(if sel { p.acc_sel } else { Color32::TRANSPARENT })
                    .corner_radius(8);
                let resp = if full_width {
                    ui.add_sized(vec2(seg_w, 26.0), btn)
                } else {
                    ui.add(btn.min_size(vec2(36.0, 24.0)))
                };
                if resp.clicked() && !sel {
                    out = Some(*v);
                }
            }
        });
    });
    out
}

/// On/off switch with a label. Returns a response whose `changed()` is true when toggled.
pub fn toggle(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    let p = pal();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let (rect, mut resp) = ui.allocate_exact_size(vec2(36.0, 20.0), Sense::click());
        let lab = ui.add(egui::Label::new(RichText::new(label).color(p.txt).size(13.0)).sense(Sense::click()));
        if resp.clicked() || lab.clicked() {
            *on = !*on;
            resp.mark_changed();
        }
        let t = ui.ctx().animate_bool(resp.id, *on);
        let painter = ui.painter();
        painter.rect_filled(rect, 10.0, p.track.lerp_to_gamma(p.acc, t));
        let x = egui::lerp((rect.left() + 10.0)..=(rect.right() - 10.0), t);
        painter.circle_filled(pos2(x, rect.center().y), 7.0, Color32::WHITE);
        resp
    })
    .inner
}

/// Live value graph in the style "title ........ big value" with an auto-scaled line.
/// NaN samples leave a gap (e.g. dGPU switched off).
pub fn spark(ui: &mut Ui, title: &str, value: &str, series: &[f32], color: Color32) -> Response {
    let p = pal();
    let w = ui.available_width().max(80.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 58.0), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.text(rect.left_top() + vec2(2.0, 2.0), Align2::LEFT_TOP, title, FontId::proportional(13.0), p.dim);
    painter.text(rect.right_top() + vec2(-2.0, 0.0), Align2::RIGHT_TOP, value, FontId::new(20.0, bold_family()), p.txt);
    let finite: Vec<f32> = series.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.len() >= 2 {
        let (mut lo, mut hi) = finite.iter().fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
        if hi - lo < 1.0 {
            lo -= 0.5;
            hi += 0.5;
        }
        let area = Rect::from_min_max(pos2(rect.left() + 4.0, rect.top() + 28.0), pos2(rect.right() - 4.0, rect.bottom() - 4.0));
        let n = series.len();
        let step = area.width() / (n.max(2) - 1) as f32;
        let mut run: Vec<egui::Pos2> = Vec::new();
        for (i, v) in series.iter().enumerate() {
            if v.is_finite() {
                let y = area.bottom() - (v - lo) / (hi - lo) * area.height();
                run.push(pos2(area.left() + i as f32 * step, y));
            } else if run.len() > 1 {
                painter.add(egui::Shape::line(std::mem::take(&mut run), Stroke::new(2.0, color)));
            } else {
                run.clear();
            }
        }
        if run.len() > 1 {
            painter.add(egui::Shape::line(run, Stroke::new(2.0, color)));
        }
    }
    resp
}

/// Fan speed gauge: track from minimum to maximum RPM, filled up to the actual speed,
/// white tick + label at the requested target.
pub fn fan_gauge(ui: &mut Ui, min: f64, max: f64, actual: f64, target: Option<f64>, target_label: &str, color: Color32) {
    let p = pal();
    let w = ui.available_width().max(120.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 58.0), Sense::hover());
    let painter = ui.painter_at(rect);
    let (xl, xr) = (rect.left() + 10.0, rect.right() - 10.0);
    let span = (max - min).max(1.0);
    let x_of = |v: f64| xl + (((v - min) / span).clamp(0.0, 1.0) as f32) * (xr - xl);
    let y = rect.top() + 26.0;
    let small = FontId::proportional(11.5);

    painter.rect_filled(Rect::from_min_max(pos2(xl, y - 3.0), pos2(xr, y + 3.0)), 3.0, p.track);
    let xa = x_of(actual);
    painter.rect_filled(Rect::from_min_max(pos2(xl, y - 3.0), pos2(xa.max(xl + 6.0), y + 3.0)), 3.0, color);

    let anchor_for = |x: f32, bottom: bool| {
        let left = x < rect.left() + 60.0;
        let right = x > rect.right() - 60.0;
        match (bottom, left, right) {
            (false, true, _) => Align2::LEFT_BOTTOM,
            (false, _, true) => Align2::RIGHT_BOTTOM,
            (false, _, _) => Align2::CENTER_BOTTOM,
            (true, true, _) => Align2::LEFT_TOP,
            (true, _, true) => Align2::RIGHT_TOP,
            (true, _, _) => Align2::CENTER_TOP,
        }
    };
    if let Some(t) = target {
        let xt = x_of(t);
        painter.line_segment([pos2(xt, y - 11.0), pos2(xt, y + 11.0)], Stroke::new(2.0, p.txt));
        painter.text(pos2(xt, y - 13.0), anchor_for(xt, false), format!("{target_label} {t:.0}"), small.clone(), p.txt);
    }
    painter.text(pos2(xl, y + 14.0), Align2::LEFT_TOP, format!("min {min:.0}"), small.clone(), p.dim);
    painter.text(pos2(xr, y + 14.0), Align2::RIGHT_TOP, format!("max {max:.0}"), small, p.dim);
    painter.circle_filled(pos2(xa, y), 9.5, p.card);
    painter.circle_filled(pos2(xa, y), 7.0, color);
}

/// Two colour dots (blue / red) to switch the accent. Returns the newly chosen accent.
pub fn accent_switch(ui: &mut Ui, current: Accent) -> Option<Accent> {
    let p = pal();
    let mut out = None;
    Frame::new().fill(p.card2).corner_radius(10).inner_margin(Margin::symmetric(6, 3)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.horizontal(|ui| {
            for (a, col) in [(Accent::Blue, Color32::from_rgb(0x4c, 0xc2, 0xff)), (Accent::Red, Color32::from_rgb(0xff, 0x4d, 0x4f))] {
                let (rect, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
                let painter = ui.painter();
                if a == current {
                    painter.circle_filled(rect.center(), 10.0, Color32::WHITE);
                    painter.circle_filled(rect.center(), 8.5, p.card2);
                } else if resp.hovered() {
                    painter.circle_filled(rect.center(), 10.0, p.track);
                }
                painter.circle_filled(rect.center(), 7.0, col);
                if resp.clicked() && a != current {
                    out = Some(a);
                }
            }
        });
    });
    out
}

/// Empty space of the given size.
pub fn gap(ui: &mut Ui, size: Vec2) {
    ui.allocate_exact_size(size, Sense::hover());
}
