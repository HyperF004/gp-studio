//! Hand-drawn, theme-aware controls used across GP Studio.
//! All custom widgets paint themselves so the interface does not fall back to
//! the default egui look, while still using egui's interaction/response system.

use eframe::egui::{self, Align2, Color32, FontFamily, FontId, Pos2, Response, Sense, Stroke, StrokeKind, Ui, Vec2};
use std::f32::consts::PI;

use crate::ui_theme::*;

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
    ChevronUp,
    ChevronDown,
    Close,
    Plus,
    Search,
    Trash,
    Reset,
    Sliders,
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
            painter.circle_stroke(p(0.0, 2.5), 6.0 * s, stroke);
            painter.circle_filled(p(0.0, 2.5), 2.1 * s, color);
            painter.line_segment([p(-3.0, -4.0), p(-3.0, -9.5)], stroke);
            painter.line_segment([p(3.0, -4.0), p(3.0, -9.5)], stroke);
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
        Icon::ChevronUp => line(painter, &[p(-5.0, 2.5), p(0.0, -2.5), p(5.0, 2.5)], stroke),
        Icon::ChevronDown => line(painter, &[p(-5.0, -2.5), p(0.0, 2.5), p(5.0, -2.5)], stroke),
        Icon::Close => {
            painter.line_segment([p(-5.0, -5.0), p(5.0, 5.0)], stroke);
            painter.line_segment([p(5.0, -5.0), p(-5.0, 5.0)], stroke);
        }
        Icon::Plus => {
            painter.line_segment([p(-6.0, 0.0), p(6.0, 0.0)], stroke);
            painter.line_segment([p(0.0, -6.0), p(0.0, 6.0)], stroke);
        }
        Icon::Search => {
            painter.circle_stroke(p(-1.5, -1.5), 6.0 * s, stroke);
            painter.line_segment([p(3.2, 3.2), p(8.0, 8.0)], stroke);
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
        Icon::Sliders => {
            for (y, knob_x) in [(-6.0f32, 3.0f32), (0.0, -4.0), (6.0, 5.0)] {
                painter.line_segment([p(-9.0, y), p(9.0, y)], stroke);
                painter.circle_filled(p(knob_x, y), 2.6 * s, color);
            }
        }
    }
}

/// Square icon button with hover/active feedback. 'active' paints a copper tile.
pub fn icon_button(ui: &mut Ui, icon: Icon, size: f32, enabled: bool, active: bool, tooltip: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), if enabled { Sense::click() } else { Sense::hover() });
    let hovered = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();
    let (fill, fg) = if !enabled {
        (Color32::TRANSPARENT, FAINT)
    } else if pressed {
        (SURFACE_4, ACCENT)
    } else if active {
        (ACCENT_SOFT, ACCENT)
    } else if hovered && icon == Icon::Trash {
        (RED_SOFT, RED)
    } else if hovered {
        (SURFACE_3, TEXT)
    } else {
        (SURFACE_2, MUTED)
    };
    let radius = (size * 0.28).clamp(5.0, 10.0);
    if fill != Color32::TRANSPARENT {
        let r = egui::Rect::from_center_size(rect.center(), Vec2::splat((size - 4.0).max(10.0)));
        ui.painter().rect_filled(r, radius, fill);
        if active {
            ui.painter().rect_stroke(r, radius, Stroke::new(1.0, ACCENT_LINE), StrokeKind::Inside);
        }
    }
    paint_icon(ui.painter(), rect.center(), size * 0.58, icon, fg, 1.75);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_text(tooltip)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonTone {
    Accent,
    Soft,
}

/// Fully painted text button. Returns the egui Response so callers can attach
/// tooltips or inspect .clicked() / .changed().
pub fn text_button(ui: &mut Ui, label: &str, size: Vec2, font_size: f32, tone: ButtonTone, enabled: bool) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let hovered = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();
    let bf = bold_font(font_size);
    let (fill, stroke_color, text_color) = match tone {
        ButtonTone::Accent => {
            if !enabled {
                (SURFACE_2, LINE, MUTED_2)
            } else if pressed {
                (ACCENT_PRESSED, ACCENT_PRESSED, ACCENT_DARK)
            } else if hovered {
                (ACCENT_HOVER, ACCENT_HOVER, ACCENT_DARK)
            } else {
                (ACCENT, ACCENT, ACCENT_DARK)
            }
        }
        ButtonTone::Soft => {
            if !enabled {
                (SURFACE_1, LINE, FAINT)
            } else if pressed {
                (SURFACE_4, LINE_STRONG, TEXT)
            } else if hovered {
                (SURFACE_3, LINE_STRONG, TEXT)
            } else {
                (SURFACE_2, LINE_STRONG, TEXT_SOFT)
            }
        }
    };
    let radius = 9.0;
    if fill != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, radius, fill);
    }
    if stroke_color != Color32::TRANSPARENT {
        ui.painter().rect_stroke(rect.shrink(0.5), radius, Stroke::new(1.0, stroke_color), StrokeKind::Inside);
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

/// Checkable pill used for transport / practice toggles. Copper fill + dot when on.
pub fn toggle_chip(ui: &mut Ui, label: &str, on: &mut bool, enabled: bool, tooltip: &str) -> bool {
    let font = FontId::new(12.0, FontFamily::Proportional);
    let color = if !enabled { FAINT } else if *on { ACCENT } else { TEXT_SOFT };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, color);
    let w = galley.size().x + 34.0;
    let size = Vec2::new(w, 28.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let hovered = enabled && resp.hovered();
    let (fill, border) = if !enabled {
        (SURFACE_1, LINE)
    } else if *on {
        (if hovered { ACCENT_SOFT_HOVER } else { ACCENT_SOFT }, ACCENT_LINE)
    } else if hovered {
        (SURFACE_3, LINE_STRONG)
    } else {
        (SURFACE_2, LINE)
    };
    ui.painter().rect_filled(rect, 8.0, fill);
    ui.painter().rect_stroke(rect.shrink(0.5), 8.0, Stroke::new(1.0, border), StrokeKind::Inside);
    let dot = Pos2::new(rect.left() + 12.0, rect.center().y);
    if *on && enabled {
        ui.painter().circle_filled(dot, 3.2, ACCENT);
    } else {
        ui.painter().circle_stroke(dot, 2.7, Stroke::new(1.2, if enabled { MUTED_2 } else { FAINT }));
    }
    ui.painter().galley(Pos2::new(rect.left() + 21.0, rect.center().y - galley.size().y * 0.5), galley, color);
    if hovered && enabled {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let changed = resp.clicked() && enabled;
    if changed {
        *on = !*on;
    }
    let _ = resp.on_hover_text(tooltip);
    changed
}

/// Compact horizontal slider with a copper fill and circular thumb. The value
/// is written directly to 'value' while dragging or clicking on the track.
pub fn flat_slider(ui: &mut Ui, value: &mut f32, width: f32, height: f32, enabled: bool, dim: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height.max(16.0)), if enabled { Sense::click_and_drag() } else { Sense::hover() });
    let mut resp = resp;
    let pad = 6.0;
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
    ui.painter().rect_filled(track, 3.0, base);
    if v > 0.0 {
        let fill = egui::Rect::from_min_max(track.min, Pos2::new(track.left() + track.width() * v, track.max.y));
        ui.painter().rect_filled(fill, 3.0, if enabled { if dim { ACCENT_PRESSED } else { ACCENT } } else { LINE_STRONG });
    }
    let hx = track.left() + track.width() * v;
    let hovered = enabled && resp.hovered();
    let r = if hovered || resp.dragged() { 6.2 } else { 5.2 };
    let center = Pos2::new(hx, rect.center().y);
    if enabled {
        ui.painter().circle_filled(center, r + 1.5, with_alpha(ACCENT, 40));
    }
    ui.painter().circle_filled(center, r, if enabled { if dim { TEXT_SOFT } else { TEXT } } else { MUTED_2 });
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// Rotary knob bound to a normalised 0..1 value. Vertical drag changes the
/// value (drag up = higher), double click restores the default. The displayed
/// text is derived from the live value after interaction, so there is no lag.
pub fn knob(
    ui: &mut Ui,
    value: &mut f32,
    label: &str,
    default: f32,
    dim: bool,
    format: impl Fn(f32) -> String,
) -> Response {
    let cell = Vec2::new(76.0, 92.0);
    let (rect, mut resp) = ui.allocate_exact_size(cell, Sense::click_and_drag());
    let mut changed = false;
    if resp.dragged() {
        let dy = resp.drag_delta().y;
        if dy != 0.0 {
            *value = (*value - dy * 0.0055).clamp(0.0, 1.0);
            changed = true;
        }
    }
    if resp.double_clicked() {
        *value = default.clamp(0.0, 1.0);
        changed = true;
    }
    if resp.has_focus() {
        let bump = if ui.input(|i| i.key_pressed(egui::Key::ArrowUp) || i.key_pressed(egui::Key::ArrowRight)) {
            0.01
        } else if ui.input(|i| i.key_pressed(egui::Key::ArrowDown) || i.key_pressed(egui::Key::ArrowLeft)) {
            -0.01
        } else {
            0.0
        };
        if bump != 0.0 {
            *value = (*value + bump).clamp(0.0, 1.0);
            changed = true;
        }
    }
    if changed {
        resp.mark_changed();
    }
    let v = if value.is_finite() { value.clamp(0.0, 1.0) } else { 0.5 };
    let hovered = resp.hovered();
    let active = resp.dragged();
    let center = Pos2::new(rect.center().x, rect.top() + 35.0);
    let radius = 24.0;
    let arc_r = radius - 2.0;
    let start = 0.75 * PI;
    let sweep = 1.5 * PI;
    let pt = |a: f32, r: f32| Pos2::new(center.x + a.cos() * r, center.y + a.sin() * r);
    // dial well
    ui.painter().circle_filled(center + Vec2::new(0.0, 1.5), radius + 1.5, Color32::from_black_alpha(70));
    ui.painter().circle_filled(center, radius, if dim { SURFACE_1 } else { SURFACE_2 });
    ui.painter().circle_stroke(center, radius, Stroke::new(1.0, if hovered { LINE_STRONG } else { LINE }));
    // track arc
    let mut bg_pts = Vec::new();
    let mut fg_pts = Vec::new();
    let steps = 44usize;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let a = start + sweep * t;
        bg_pts.push(pt(a, arc_r));
        if t <= v + 1e-4 {
            fg_pts.push(pt(a, arc_r));
        }
    }
    ui.painter().add(egui::Shape::line(bg_pts, Stroke::new(3.2, if dim { SURFACE_3 } else { SURFACE_4 })));
    if fg_pts.len() >= 2 {
        let c = if dim { ACCENT_PRESSED } else if hovered || active { ACCENT_HOVER } else { ACCENT };
        ui.painter().add(egui::Shape::line(fg_pts, Stroke::new(3.4, c)));
    }
    // indicator line + centre cap
    let angle = start + sweep * v;
    ui.painter().line_segment([pt(angle, 8.0), pt(angle, radius - 6.0)], Stroke::new(2.2, if dim { TEXT_SOFT } else { TEXT }));
    ui.painter().circle_filled(center, 4.2, if dim { MUTED_2 } else { ACCENT });
    if hovered || active {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    // live value + parameter label
    let value_text = format(v);
    let vcolor = if dim { MUTED } else { TEXT };
    ui.painter().text(Pos2::new(center.x, rect.bottom() - 28.0), Align2::CENTER_CENTER, value_text, FontId::new(11.5, FontFamily::Monospace), vcolor);
    ui.painter().text(Pos2::new(center.x, rect.bottom() - 10.0), Align2::CENTER_CENTER, label, FontId::new(10.5, FontFamily::Proportional), if dim { MUTED_2 } else { MUTED });
    resp.on_hover_text(format!("{label} · 拖动调节，双击恢复默认\n归一化值 {v:.2}（0..1）"))
}

/// Lay out text on one line, trimming with an ellipsis when wider than max_w.
pub fn fit_galley(painter: &egui::Painter, text: &str, font: FontId, color: Color32, max_w: f32) -> std::sync::Arc<egui::Galley> {
    let total = text.chars().count();
    let mut keep = total;
    loop {
        let candidate = if keep >= total {
            text.to_owned()
        } else if keep == 0 {
            "…".to_owned()
        } else {
            let mut s: String = text.chars().take(keep).collect();
            s.push('…');
            s
        };
        let g = painter.layout_no_wrap(candidate, font.clone(), color);
        if g.size().x <= max_w || keep == 0 {
            return g;
        }
        keep = keep.saturating_sub(1);
    }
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

