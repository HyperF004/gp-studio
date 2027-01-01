//! Hand-drawn, theme-aware controls used across GP Studio.
//! All custom widgets paint themselves so the interface does not fall back to
//! the default egui look, while still using egui's interaction/response system.

use eframe::egui::{self, Color32, FontFamily, FontId, Pos2, Response, Sense, Stroke, Ui, Vec2};
use std::f32::consts::PI;

use crate::ui_theme::studio::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    Library,
    Mixer,
    Tone,
    Input,
    Info,
    Play,
    Pause,
    SkipStart,
    ChevronLeft,
    ChevronRight,
    Close,
    Trash,
    Reset,
    Metronome,
    Pencil,
    Gear,
}

fn bold_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FAMILY_BOLD.into()))
}

/// Vector icon painter. 'center' is the icon centre in screen points.
pub fn paint_icon(painter: &egui::Painter, center: Pos2, size: f32, icon: Icon, color: Color32, width: f32) {
    let s = size / 24.0;
    let p = |x: f32, y: f32| Pos2::new(center.x + x * s, center.y + y * s);
    let stroke = Stroke::new(width * s.max(0.6), color);
    let line = |painter: &egui::Painter, pts: &[Pos2], stroke: Stroke| {
        painter.add(egui::Shape::line(pts.to_vec(), stroke));
    };
    let fill_poly = |painter: &egui::Painter, pts: &[Pos2], c: Color32| {
        painter.add(egui::Shape::convex_polygon(pts.to_vec(), c, Stroke::NONE));
    };
    match icon {
        Icon::Library => {
            // beamed pair of notes
            line(painter, &[p(-6.5, 6.0), p(-6.5, -8.0), p(7.0, -10.0), p(7.0, 4.0)], stroke);
            line(painter, &[p(-6.5, -3.5), p(7.0, -5.5)], stroke);
            painter.circle_filled(p(-9.0, 6.2), 3.3 * s, color);
            painter.circle_filled(p(4.5, 4.2), 3.3 * s, color);
        }
        Icon::Mixer => {
            for (x, knob_y) in [(-7.0f32, -3.0f32), (0.0, 4.0), (7.0, -6.0)] {
                painter.line_segment([p(x, -9.5), p(x, 9.5)], stroke);
                painter.rect_filled(egui::Rect::from_center_size(p(x, knob_y), Vec2::new(6.5 * s, 4.0 * s)), 2.0 * s, color);
            }
        }
        Icon::Tone => {
            // soft waveform with a copper peak
            let pts = [p(-10.0, 0.0), p(-7.0, -2.0), p(-4.0, 3.0), p(-1.0, -8.0), p(2.5, 7.0), p(5.5, -3.0), p(8.0, 1.0), p(10.0, 0.0)];
            let stroke2 = Stroke::new(width * s.max(0.6), color);
            painter.add(egui::Shape::line(pts.to_vec(), stroke2));
        }
        Icon::Input => {
            // 1/4-inch TS jack: angled tip, insulating ring, sleeve and cable.
            let q = |x: f32, y: f32| p((x+y)*0.7071, (y-x)*0.7071);
            let bar = |a, b, half: f32| fill_poly(painter, &[q(a,-half),q(b,-half),q(b,half),q(a,half)],color);
            bar(1.0, 9.3, 1.55);
            fill_poly(painter, &[q(10.5,-1.55),q(12.,-1.95),q(14.3,0.),q(12.,1.95),q(10.5,1.55)], color);
            line(painter, &[q(-8.,-3.3),q(0.,-3.3),q(0.,3.3),q(-8.,3.3),q(-8.,-3.3)],stroke);
            bar(-11., -8., 1.95);
            line(painter, &[q(-11.,0.),p(-10.,10.),p(-12.,10.)],stroke);
        }
        Icon::Info => {
            painter.circle_stroke(p(0.0, 0.0), 9.0 * s, stroke);
            painter.circle_filled(p(0.0, -4.3), 1.35 * s, color);
            painter.line_segment([p(0.0, -0.5), p(0.0, 5.0)], Stroke::new(width * s.max(0.6) * 1.25, color));
        }
        Icon::Play => {
            fill_poly(painter, &[p(-4.5, -7.5), p(7.5, 0.0), p(-4.5, 7.5)], color);
        }
        Icon::Pause => {
            painter.rect_filled(egui::Rect::from_min_max(p(-6.0, -7.0), p(-1.8, 7.0)), 1.5 * s, color);
            painter.rect_filled(egui::Rect::from_min_max(p(1.8, -7.0), p(6.0, 7.0)), 1.5 * s, color);
        }
        Icon::SkipStart => {
            painter.rect_filled(egui::Rect::from_min_max(p(-8.0, -7.0), p(-5.3, 7.0)), 1.2 * s, color);
            fill_poly(painter, &[p(7.0, -7.0), p(-3.8, 0.0), p(7.0, 7.0)], color);
        }
        Icon::ChevronLeft => line(painter, &[p(3.5, -6.5), p(-3.0, 0.0), p(3.5, 6.5)], stroke),
        Icon::ChevronRight => line(painter, &[p(-3.5, -6.5), p(3.0, 0.0), p(-3.5, 6.5)], stroke),
        Icon::Close => {
            painter.line_segment([p(-5.0, -5.0), p(5.0, 5.0)], stroke);
            painter.line_segment([p(5.0, -5.0), p(-5.0, 5.0)], stroke);
        }
        Icon::Trash => {
            painter.line_segment([p(-8.0, -5.5), p(8.0, -5.5)], stroke);
            line(painter, &[p(-2.5, -5.5), p(-2.0, -8.5), p(2.0, -8.5), p(2.5, -5.5)], stroke);
            line(painter, &[p(-6.0, -5.5), p(-5.2, 8.5), p(5.2, 8.5), p(6.0, -5.5)], stroke);
            painter.line_segment([p(-2.0, -2.0), p(-1.6, 5.0)], Stroke::new(stroke.width * 0.8, color));
            painter.line_segment([p(2.0, -2.0), p(1.6, 5.0)], Stroke::new(stroke.width * 0.8, color));
        }
        Icon::Reset => {
            // almost full circle with an arrow head at the upper right
            let r = 7.2 * s;
            let mut pts = Vec::new();
            let start = -0.35 * PI;
            let end = 1.45 * PI;
            for i in 0..=28 {
                let a = start + (end - start) * i as f32 / 28.0;
                pts.push(Pos2::new(center.x + a.cos() * r, center.y + a.sin() * r + 0.6 * s));
            }
            if let Some(&tip) = pts.last() {
                let prev = pts[pts.len() - 3];
                let dir = (tip - prev).normalized();
                let normal = Vec2::new(-dir.y, dir.x);
                let base = tip - dir * 4.2 * s;
                fill_poly(painter, &[tip + dir * 2.0 * s, base + normal * 3.3 * s, base - normal * 3.3 * s], color);
            }
            painter.add(egui::Shape::line(pts, stroke));
        }
        Icon::Metronome => {
            // Flat metronome: trapezoid case, pendulum arm and sliding weight.
            line(painter, &[p(-3.2, -8.5), p(-8.6, 9.0), p(8.6, 9.0), p(3.2, -8.5), p(-3.2, -8.5)], stroke);
            painter.line_segment([p(0.0, 8.2), p(4.4, -6.8)], stroke);
            painter.circle_filled(p(3.15, -2.5), 2.1 * s, color);
        }
        Icon::Pencil => {
            line(painter,&[p(-9.,9.),p(-8.,4.),p(5.,-9.),p(9.,-5.),p(-4.,8.),p(-9.,9.)],stroke);
            line(painter,&[p(2.,-6.),p(6.,-2.)],stroke);
        }
        Icon::Gear => {
            // Flat cog: outlined ring, eight solid teeth and a hub.
            for i in 0..8 {
                let a = i as f32 * PI / 4.0;
                let d = Vec2::new(a.cos(), a.sin());
                let n = Vec2::new(-d.y, d.x);
                let base = center + d * 5.8 * s;
                let tip = center + d * 9.4 * s;
                fill_poly(painter, &[base + n * 2.1 * s, tip + n * 1.35 * s, tip - n * 1.35 * s, base - n * 2.1 * s], color);
            }
            painter.circle_stroke(center, 6.0 * s, stroke);
            painter.circle_filled(center, 2.3 * s, color);
        }
    }
}

/// Flat icon button: no tile at rest, a soft fill appears on hover, a
/// tinted fill when active. The icon itself carries the state.
pub fn icon_button(ui: &mut Ui, icon: Icon, size: f32, enabled: bool, active: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), if enabled { Sense::click() } else { Sense::hover() });
    let hovered = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();
    let (fill, fg) = if !enabled {
        (Color32::TRANSPARENT, FAINT)
    } else if pressed {
        (SURFACE_4, TEXT)
    } else if active {
        (ACCENT_SOFT, ACCENT)
    } else if hovered && icon == Icon::Trash {
        (RED_SOFT, RED)
    } else if hovered {
        (SURFACE_3, TEXT)
    } else {
        (Color32::TRANSPARENT, MUTED)
    };
    if fill != Color32::TRANSPARENT {
        let r = egui::Rect::from_center_size(rect.center(), Vec2::splat(size.max(22.0)));
        ui.painter().rect_filled(r, 8.0, fill);
    }
    paint_icon(ui.painter(), rect.center(), size * 0.58, icon, fg, 1.75);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonTone {
    Accent,
    Soft,
}

/// Fully painted text button. Returns the egui Response so callers can inspect
/// .clicked() / .changed().
pub fn text_button(ui: &mut Ui, label: &str, size: Vec2, font_size: f32, tone: ButtonTone, enabled: bool) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let hovered = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();
    let bf = bold_font(font_size);
    // Flat: fill only, no outline. The accent button is a solid azure block
    // with dark ink; the soft button is a neutral filled block.
    let (fill, text_color) = match tone {
        ButtonTone::Accent => {
            if !enabled {
                (SURFACE_2, MUTED_2)
            } else if pressed {
                (ACCENT_PRESSED, ACCENT_DARK)
            } else if hovered {
                (ACCENT_HOVER, ACCENT_DARK)
            } else {
                (ACCENT, ACCENT_DARK)
            }
        }
        ButtonTone::Soft => {
            if !enabled {
                (SURFACE_1, FAINT)
            } else if pressed {
                (SURFACE_4, TEXT)
            } else if hovered {
                (SURFACE_3, TEXT)
            } else {
                (SURFACE_2, TEXT_SOFT)
            }
        }
    };
    let radius = 6.0;
    if fill != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, radius, fill);
    }
    let galley = ui.painter().layout_no_wrap(label.to_owned(), bf, text_color);
    let pos = rect.center() - galley.size() * 0.5;
    ui.painter().galley(pos.round(), galley, text_color);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

pub fn accent_button(ui: &mut Ui, label: &str, size: Vec2, font_size: f32, enabled: bool) -> Response {
    text_button(ui, label, size, font_size, ButtonTone::Accent, enabled)
}

pub fn soft_button(ui: &mut Ui, label: &str, size: Vec2, font_size: f32, enabled: bool) -> Response {
    text_button(ui, label, size, font_size, ButtonTone::Soft, enabled)
}

/// Flat switch used for practice settings: a compact rectangular track with a
/// square knob, azure when on and graphite when off.
pub fn toggle_chip(ui: &mut Ui, label: &str, on: &mut bool, enabled: bool) -> bool {
    let font = FontId::new(12.0, FontFamily::Proportional);
    let color = if !enabled { FAINT } else if *on { TEXT } else { TEXT_SOFT };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, color);
    // label + 8 gap + 36-wide switch, 26 tall hit area
    let w = galley.size().x + 8.0 + 36.0;
    let size = Vec2::new(w, 26.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let hovered = enabled && resp.hovered();
    let changed = resp.clicked() && enabled;
    if changed {
        *on = !*on;
    }
    ui.painter().galley(Pos2::new(rect.left(), rect.center().y - galley.size().y * 0.5), galley, color);
    let track = egui::Rect::from_min_max(
        Pos2::new(rect.right() - 36.0, rect.center().y - 9.0),
        Pos2::new(rect.right(), rect.center().y + 9.0),
    );
    let (track_fill, knob_fill) = if !enabled {
        (SURFACE_2, FAINT)
    } else if *on {
        (ACCENT, ACCENT_DARK)
    } else if hovered {
        (SURFACE_4, TEXT)
    } else {
        (SURFACE_3, TEXT_SOFT)
    };
    ui.painter().rect_filled(track, 3.0, track_fill);
    let knob_x = if *on { track.right() - 15.0 } else { track.left() + 3.0 };
    let knob = egui::Rect::from_min_size(Pos2::new(knob_x, track.top() + 3.0), Vec2::splat(12.0));
    ui.painter().rect_filled(knob, 2.5, knob_fill);
    if hovered && enabled {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    changed
}

#[derive(Clone, Copy)]
pub enum MixerKnob {
    Volume,
    Pan,
    Master,
}

pub fn mixer_knob(ui: &mut Ui, value: &mut f32, kind: MixerKnob) -> Response {
    let (name, reset) = match kind {
        MixerKnob::Volume => ("音量", 0.8),
        MixerKnob::Pan => ("声像", 0.5),
        MixerKnob::Master => ("总音量", 0.68),
    };
    let (rect, mut response) = ui.allocate_exact_size(Vec2::new(84., 30.), Sense::click_and_drag());
    let old = *value;
    if response.double_clicked() {
        *value = reset;
    } else if response.dragged() {
        let delta = response.drag_delta();
        let range = if ui.input(|i| i.modifiers.shift) { 800. } else { 160. };
        *value = (old + (delta.x - delta.y) / range).clamp(0., 1.);
    }
    if old != *value { response.mark_changed(); }
    let pan = matches!(kind, MixerKnob::Pan);
    let readout = if pan {
        match ((*value - 0.5) * 200.).round() as i32 {
            0 => "C".to_owned(),
            n if n < 0 => format!("L{}", -n),
            n => format!("R{n}"),
        }
    } else {
        format!("{:.0}%", *value * 100.)
    };
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let c = Pos2::new(rect.left() + 16., rect.center().y);
        let hot = response.hovered() || response.dragged();
        let angle = |v: f32| Vec2::angled((v * 1.5 - 1.25) * PI);
        // Flat dial: plain scale marks, one solid disc and a rotating pointer.
        for i in 0..=12 {
            let d = angle(i as f32 / 12.);
            let center = pan && i == 6;
            let ink = if center || i % 3 == 0 { TRACK_CONTROL } else { Color32::from_gray(135) };
            let width = if center { 2. } else if i % 3 == 0 { 1.4 } else { 1. };
            p.line_segment([c + d * 12.2, c + d * 14.6], Stroke::new(width, ink));
        }
        let face = if hot { Color32::from_gray(0xDC) } else { TRACK_CONTROL };
        p.circle_filled(c, 10.5, face);
        p.circle_stroke(c, 10.5, Stroke::new(1., Color32::from_gray(40)));
        let d = angle(*value);
        p.line_segment([c + d * 2.5, c + d * 8.6], Stroke::new(2.4, Color32::from_gray(28)));
        p.text(Pos2::new(rect.left() + 37., c.y), egui::Align2::LEFT_CENTER,
            &readout, FontId::monospace(11.), if hot { Color32::WHITE } else { TRACK_CONTROL });
    }
    let hint = if pan { "双击回中".to_owned() } else { format!("双击恢复 {:.0}%", reset * 100.) };
    response.on_hover_cursor(egui::CursorIcon::ResizeVertical)
        .on_hover_text(format!("{name}  {readout} · 上下拖动 · Shift 微调 · {hint}"))
}

/// Compact horizontal slider: thin neutral track, tinted fill, plain white
/// circular thumb (no halo). Value is written while dragging/clicking.
pub fn flat_slider(ui: &mut Ui, value: &mut f32, width: f32, height: f32, enabled: bool, dim: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height.max(16.0)), if enabled { Sense::click_and_drag() } else { Sense::hover() });
    let mut resp = resp;
    let pad = 7.0;
    let track = egui::Rect::from_min_max(Pos2::new(rect.left() + pad, rect.center().y - 2.0), Pos2::new(rect.right() - pad, rect.center().y + 2.0));
    if enabled {
        if let Some(pos) = resp.interact_pointer_pos() {
            if resp.dragged() || resp.clicked() || resp.is_pointer_button_down_on() {
                let new = ((pos.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0);
                if (new - *value).abs() > 1e-4 {
                    *value = new;
                    resp.mark_changed();
                }
            }
        }
    }
    let v = if value.is_finite() { value.clamp(0.0, 1.0) } else { 0.0 };
    let base = if dim { SURFACE_3 } else { SURFACE_4 };
    ui.painter().rect_filled(track, 2.0, base);
    if v > 0.0 {
        let fill = egui::Rect::from_min_max(track.min, Pos2::new(track.left() + track.width() * v, track.max.y));
        ui.painter().rect_filled(fill, 2.0, if enabled { if dim { MUTED_2 } else { MUTED } } else { LINE_STRONG });
    }
    let hx = track.left() + track.width() * v;
    let hovered = enabled && resp.hovered();
    let r = if hovered || resp.dragged() { 5.5 } else { 4.0 };
    let center = Pos2::new(hx, rect.center().y);
    // White thumb with a soft shadow edge only (flat, no tinted halo).
    ui.painter().circle_filled(center + Vec2::new(0.0, 0.8), r, Color32::from_black_alpha(70));
    ui.painter().circle_filled(center, r, if enabled { TEXT_SOFT } else { MUTED_2 });
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// Lay out text on one line, trimming with an ellipsis when wider than max_w.
pub fn fit_galley(painter: &egui::Painter, text: &str, font: FontId, color: Color32, max_w: f32) -> std::sync::Arc<egui::Galley> {
    // Width is monotonically non-decreasing in the kept-prefix length, so a
    // binary search finds the widest fitting prefix in O(log n) layouts
    // instead of the old O(n) decrement loop — per visible row × track per
    // frame, that loop was O(n²) text shaping at 60 fps during playback.
    let total = text.chars().count();
    let build = |keep: usize| -> (String, bool) {
        if keep >= total {
            (text.to_owned(), true)
        } else if keep == 0 {
            ("…".to_owned(), false)
        } else {
            let mut s: String = text.chars().take(keep).collect();
            s.push('…');
            (s, false)
        }
    };
    let fits = |keep: usize| -> bool {
        let (candidate, _) = build(keep);
        painter.layout_no_wrap(candidate, font.clone(), color).size().x <= max_w
    };
    if fits(total) {
        let (candidate, _) = build(total);
        return painter.layout_no_wrap(candidate, font, color);
    }
    // Largest keep in [0, total) that fits; `fits(0)` (bare ellipsis) may
    // itself exceed max_w, in which case 0 is the answer by definition.
    let (mut lo, mut hi) = (0usize, total);
    while lo + 1 < hi {
        let mid = lo + (hi - lo) / 2;
        if fits(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let (candidate, _) = build(lo);
    painter.layout_no_wrap(candidate, font, color)
}

/// Shorten a string for combo boxes and compact labels.
pub fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_owned()
    } else {
        let mut s: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}
