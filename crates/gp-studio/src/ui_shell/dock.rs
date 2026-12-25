use super::*;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Meters {
    rows: Vec<Reading>,
    last: Option<Instant>,
}

#[derive(Default)]
struct Reading {
    level: [f32; 2],
    hold: [f32; 2],
    remaining: [f32; 2],
    overload: bool,
}

impl Reading {
    fn update(&mut self, peaks: [f32; 2], dt: f32) {
        // Release at 24 dB per second, independent of the UI frame rate.
        let release = 10_f32.powf(-1.2 * dt);
        for (ch, peak) in peaks.into_iter().enumerate() {
            self.overload |= peak >= 1.;
            self.level[ch] = peak.max(self.level[ch] * release);
            self.remaining[ch] -= dt;
            if peak >= self.hold[ch] {
                self.hold[ch] = peak;
                self.remaining[ch] = 1.2;
            } else if self.remaining[ch] <= 0. {
                self.hold[ch] = self.level[ch];
            }
        }
    }
}

fn fraction(peak: f32) -> f32 {
    (1. + peak.log10() / 3.).clamp(0., 1.)
}

impl Meters {
    pub(crate) fn bus(
        &mut self,
        ui: &mut egui::Ui,
        index: usize,
        width: f32,
        name: &str,
        volume: Option<&mut f32>,
    ) -> bool {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.;
            ui.allocate_ui_with_layout(
                Vec2::new(width - 6., 30.),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_width(width - 6.);
                    ui.label(bold(
                        name,
                        12.,
                        if volume.is_some() {
                            TEXT_SOFT
                        } else {
                            MUTED
                        },
                    ));
                    if let Some(v) = volume {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.add_sized(
                                [36., 22.],
                                egui::Label::new(mono(
                                    format!("{:.0}%", *v * 100.),
                                    11.,
                                    TEXT_SOFT,
                                )),
                            );
                            flat_slider(ui, v, 126., 22., true, false);

                        });
                    }
                },
            );
            self.row(ui, index, name)
        })
        .inner
    }

    pub(crate) fn row(&mut self, ui: &mut egui::Ui, index: usize, name: &str) -> bool {
        let meter = &mut self.rows[index];
        let (rect, response) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 27.), Sense::click());
        if !ui.is_rect_visible(rect) {
            return false;
        }
        let p = ui.painter();
        let y = rect.center().y;
        let start = rect.left() + 20.;
        let end = rect.right() - 104.;
        let at = |v: f32| start + (end - start) * v;
        for ch in 0..2 {
            let cy = y + if ch == 0 { -4. } else { 4. };
            p.text(
                Pos2::new(start - 8., cy),
                Align2::RIGHT_CENTER,
                ["L", "R"][ch],
                FontId::monospace(8.),
                MUTED,
            );
            let bar = |a: f32, b: f32| {
                Rect::from_min_max(Pos2::new(at(a), cy - 1.75), Pos2::new(at(b), cy + 1.75))
            };
            p.rect_filled(bar(0., 1.), 1., SURFACE_3);
            let v = fraction(meter.level[ch]);
            if v > 0. {
                p.rect_filled(bar(0., v), 1., METER_GREEN);
            }
            let hold = fraction(meter.hold[ch]);
            if hold > 0. {
                p.vline(at(hold), cy - 3.0..=cy + 3., Stroke::new(1.5, TEXT));
            }
        }
        for db in [-48, -36, -24, -18, -12, -6, -3] {
            p.vline(
                at(1. + db as f32 / 60.),
                y - 7.0..=y + 7.,
                Stroke::new(1., SURFACE_1),
            );
        }
        let peak = meter.hold[0].max(meter.hold[1]);
        let text = if peak < 0.001 {
            "−∞".to_owned()
        } else {
            format!("{:.1}", 20. * peak.log10())
        };
        p.text(
            Pos2::new(rect.right() - 54., y),
            Align2::RIGHT_CENTER,
            text,
            FontId::monospace(12.),
            if meter.overload { RED } else { TEXT },
        );
        p.text(
            Pos2::new(rect.right() - 10., y),
            Align2::RIGHT_CENTER,
            "dBFS",
            FontId::monospace(10.),
            MUTED,
        );
        let clip = Rect::from_center_size(Pos2::new(end + 8., y), Vec2::new(5., 13.));
        p.rect_filled(clip, 1., if meter.overload { RED } else { SURFACE_3 });
        let reset = response.clicked()
            && response
                .interact_pointer_pos()
                .is_some_and(|pos| pos.x >= end);
        if reset {
            meter.overload = false;
        }
        response
            .on_hover_text(format!("{name} · 双声道峰值 · 点击右侧清除过载提示"))
            .clicked()
            && !reset
    }
}

pub(crate) fn scale(ui: &mut egui::Ui) {
    let (scale, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 16.), Sense::hover());
    let p = ui.painter();
    let y = scale.center().y;

    for db in [-60, -48, -36, -24, -18, -12, -6, -3, 0] {
        let x = scale.left() + 20. + (scale.width() - 124.) * (1. + db as f32 / 60.);
        if scale.width() < 550. && matches!(db, -3 | -18) {
            continue;
        }
        p.text(
            Pos2::new(x, y),
            Align2::CENTER_CENTER,
            db.to_string(),
            FontId::monospace(10.),
            MUTED,
        );
    }
    p.text(
        Pos2::new(scale.right() - 10., y),
        Align2::RIGHT_CENTER,
        "峰值  /  dBFS",
        FontId::proportional(10.),
        MUTED,
    );
}

impl GpStudio {
    pub(super) fn mixer_splitter(&mut self, ui: &mut egui::Ui) -> f32 {
        let limit = (ui.ctx().content_rect().height() - 295.).max(34.);
        let shared = self.metro
            || !self.prefs.app.facet_enabled
            || self.audio.meter_lanes.iter().any(|lane| !lane);
        let rows = (self.mix.len() + usize::from(shared)).clamp(1, 4);
        let default_height = rows as f32 * 34. - 1.;
        let current = self
            .prefs
            .mixer_height
            .unwrap_or(default_height)
            .clamp(0., limit);
        let (rect, response) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), 13.),
            Sense::click_and_drag(),
        );
        let response = response
            .on_hover_cursor(egui::CursorIcon::ResizeVertical)
            .on_hover_text("上下拖动调整混音台高度 · 向下收起 · 双击恢复默认");
        let center = rect.center();
        let active = response.hovered() || response.dragged();
        let tint = if active { ACCENT } else { LINE_STRONG };
        ui.painter().hline(
            rect.x_range(),
            center.y,
            Stroke::new(1., if active { ACCENT_PRESSED } else { LINE }),
        );
        ui.painter()
            .rect_filled(Rect::from_center_size(center, Vec2::new(58., 4.)), 2., tint);
        if response.drag_started() {
            self.shell.resize_origin = current;
        }
        let before = self.prefs.mixer_height;
        if response.double_clicked() {
            self.prefs.mixer_height = None;
        } else if let Some(delta) = response.total_drag_delta() {
            let h = (self.shell.resize_origin - delta.y).clamp(0., limit);
            self.prefs.mixer_height = Some(if h < 16. { 0. } else { h.max(33.) });
        }
        if before != self.prefs.mixer_height {
            self.prefs_dirty_at = Some(Instant::now());
            ui.ctx().request_repaint();
        }
        self.prefs
            .mixer_height
            .unwrap_or(default_height)
            .clamp(0., limit)
    }

    pub(super) fn meter_panel(&mut self, ui: &mut egui::Ui, height: f32) {
        let n = self.mix.len();
        let meters = &mut self.shell.meters;
        let now = Instant::now();
        let dt = meters
            .last
            .replace(now)
            .map_or(0., |t| now.duration_since(t).as_secs_f32());
        meters.rows.resize_with(n + 2, Reading::default);
        let mut fading = false;
        for (i, r) in meters.rows.iter_mut().enumerate() {
            r.update(self.audio.meters.get(i).map_or([0.; 2], |m| m.take()), dt);
            fading |= r.hold.iter().any(|v| *v > 0.001);
        }
        if height <= 0. {
            self.shell.track_popup = None;
            return;
        }
        if fading || self.audio.linein_is_running() {
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        }
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 3.;
            self.mixer_table(ui, Some(height));
        });
    }
}

#[test]
fn peak_hold_and_clip_are_independent_of_release() {
    let mut reading = Reading::default();
    reading.update([1.1, 0.1], 0.);
    reading.update([0.; 2], 0.5);
    assert_eq!(reading.hold, [1.1, 0.1]);
    assert!(reading.level[0] < 0.3);
    reading.update([0.; 2], 3.);
    assert_eq!(fraction(reading.hold[0]), 0.);
    assert!(reading.overload);
    assert_eq!(fraction(0.), 0.);
    assert_eq!(fraction(1.), 1.);
}
