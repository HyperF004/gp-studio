//! Application chrome: song header, transport dock, navigation rail, score
//! stage, welcome screen, status bar and floating dialogs.

use eframe::egui::{self, Align, Align2, Color32, FontFamily, FontId, Frame, Layout, Margin, Pos2, Rect, Response, RichText, Sense, Stroke, Vec2};
use gp_render::timeline::{Stop, Timeline};

use crate::score::StaffView;
mod fx;
use crate::ui_theme::*;
use crate::ui_widgets::*;
use crate::{db_to_linear, GpStudio, PreparedView, StrumMode};

pub const RAIL_W: f32 = 68.0;
pub const DRAWER_W: f32 = 304.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WorkspaceTab {
    Library,
    Mixer,
    Input,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InputView {
    LineIn,
    Plugins,
}

/// Pure-UI state for the shell. Never touches audio state directly: panels set
/// these flags and the frame-end reconciliation applies them through the
/// existing mixer / reload / transport methods.
pub struct ShellState {
    pub tab: Option<WorkspaceTab>,
    pub input_view: InputView,
    pub reload: bool,
    pub reset_mix: bool,
    pub live_mix: bool,
    pub switch_track: Option<usize>,
}

impl Default for ShellState {
    fn default() -> Self {
        Self {
            tab: None,
            input_view: InputView::LineIn,
            reload: false,
            reset_mix: false,
            live_mix: false,
            switch_track: None,
        }
    }
}

fn bold_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FAMILY_BOLD.into()))
}

fn divider_vertical(ui: &mut egui::Ui, height: f32) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(1.0, height), Sense::hover());
    ui.painter().rect_filled(r, 0.0, LINE_STRONG);
}

fn tool_label(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(11.5).color(MUTED));
}

fn tool_divider(ui: &mut egui::Ui) {
    ui.add_space(3.0);
    divider_vertical(ui, 18.0);
    ui.add_space(3.0);
}

pub(crate) fn letter_toggle(ui: &mut egui::Ui, label: &str, on: bool, active_fill: Color32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(28.0, 28.0), Sense::click());
    let hovered = resp.hovered();
    // Flat: filled square, no outline. `active_fill` paints solid with white
    // glyph when on (blue for solo, red for mute); off is neutral fill.
    let (fill, fg) = if on {
        (active_fill, Color32::WHITE)
    } else if hovered {
        (SURFACE_4, TEXT)
    } else {
        (SURFACE_2, MUTED)
    };
    ui.painter().rect_filled(rect, 8.0, fill);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), bold_font(11.0), fg);
    ui.painter().galley((rect.center() - galley.size() * 0.5).round(), galley, fg);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

fn play_button(ui: &mut egui::Ui, playing: bool, enabled: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(44.0, 44.0), if enabled { Sense::click() } else { Sense::hover() });
    let hovered = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();
    let center = rect.center();
    let r = 22.0;
    let (fill, fg) = if !enabled {
        (SURFACE_2, MUTED_2)
    } else if pressed {
        (ACCENT_PRESSED, Color32::WHITE)
    } else if hovered {
        (ACCENT_HOVER, Color32::WHITE)
    } else {
        (ACCENT, Color32::WHITE)
    };
    // Flat circular tint button — no halo ring.
    ui.painter().circle_filled(center, r, fill);
    paint_icon(ui.painter(), center, 21.0, if playing { Icon::Pause } else { Icon::Play }, fg, 2.0);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// The stop a particular track has reached at transport time `pos`. Every
/// visible track keeps its own clock stops, so simultaneous parts may sit at
/// different x positions when their rhythms differ.
fn stop_at_time(timeline: &Timeline, pos: f64) -> Option<&Stop> {
    timeline.stops.get(timeline.index_at(pos))
}

/// Vertical extent of a track's actual ink on each system row. A row contains
/// the top line of the first staff through the bottom line of the last staff,
/// so the space between separately rendered tracks is not included. One pass
/// over the stops keeps this cheap enough to refresh every frame.
/// Per-row staff extents from a timeline's stops. Computed once when a
/// rendered track lands in `main::PreparedTrack`; the paint loop only reads.
pub(crate) fn staff_spans_by_row(timeline: &Timeline, rows_n: usize) -> Vec<Option<(f64, f64)>> {
    let mut spans: Vec<Option<(f64, f64)>> = vec![None; rows_n];
    for stop in &timeline.stops {
        let Some(span) = spans.get_mut(stop.page) else { continue; };
        *span = Some(match *span {
            Some((top, bottom)) => (top.min(stop.y_top_mm), bottom.max(stop.y_bottom_mm)),
            None => (stop.y_top_mm, stop.y_bottom_mm),
        });
    }
    spans
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct StackedSpan {
    top_strip: usize,
    top_mm: f64,
    bottom_strip: usize,
    bottom_mm: f64,
}

/// Ink extent of an entire stacked card on one row: first shown track's top
/// line through last shown track's bottom line. `spans` is indexed by track;
/// strip positions are offsets into `visible`, since only shown tracks stack.
fn stacked_staff_span(visible: &[usize], spans: &[&Vec<Option<(f64, f64)>>], row: usize) -> Option<StackedSpan> {
    let span_at = |ti: usize| spans.get(ti).and_then(|rows| rows.get(row).copied()).flatten();
    let (top_strip, top_mm) = visible.iter().enumerate().find_map(|(k, &ti)| span_at(ti).map(|(top, _)| (k, top)))?;
    let (bottom_strip, bottom_mm) = visible.iter().enumerate().rev().find_map(|(k, &ti)| span_at(ti).map(|(_, bottom)| (k, bottom)))?;
    Some(StackedSpan { top_strip, top_mm, bottom_strip, bottom_mm })
}

/// Paint the playhead on its own track strip. `stop` already carries
/// the staff's vertical extent in paper millimetres.
fn paint_playhead(painter: &egui::Painter, stop: &Stop, strip_top: f32, paper_x: f32, paper_w: f32, total_width_mm: f64, height_mm: f64, strip_h: f32) {
    let sx = if stop.center { (stop.x_mm + stop.x_end_mm) * 0.5 } else { stop.x_mm };
    let x = paper_x + (sx as f32 / total_width_mm as f32) * paper_w;
    let x1 = paper_x + (stop.x_mm as f32 / total_width_mm as f32) * paper_w;
    let x2 = paper_x + (stop.x_end_mm as f32 / total_width_mm as f32) * paper_w;
    let y1 = strip_top + (stop.y_top_mm as f32 / height_mm as f32) * strip_h;
    let y2 = strip_top + (stop.y_bottom_mm as f32 / height_mm as f32) * strip_h;
    painter.rect_filled(Rect::from_min_max(Pos2::new(x1, y1), Pos2::new(x2.max(x1 + 2.0), y2)), 2.0, Color32::from_rgba_unmultiplied(10, 132, 255, 36));
    painter.line_segment([Pos2::new(x, y1), Pos2::new(x, y2)], Stroke::new(2.0, ACCENT));
    painter.circle_filled(Pos2::new(x, y1), 3.2, ACCENT);
}

/// In a stacked multi-track card, one closing barline runs down the left of
/// the whole group. Individual rows already end at their own staff lines; this
/// bridge fills the spaces between them so the system reads as one closed block.
fn paint_group_spine(painter: &egui::Painter, span: StackedSpan, block_top: f32, strip_h: f32, paper_x: f32, paper_w: f32, total_width_mm: f64, height_mm: f64) {
    let x1 = paper_x + (crate::view::MARGIN_X_MM as f32 / total_width_mm as f32) * paper_w;
    let x2 = paper_x + ((crate::view::MARGIN_X_MM + gp_render::BARLINE_W_MM) as f32 / total_width_mm as f32) * paper_w;
    let y1 = block_top + span.top_strip as f32 * strip_h + (span.top_mm as f32 / height_mm as f32) * strip_h;
    let y2 = block_top + span.bottom_strip as f32 * strip_h + (span.bottom_mm as f32 / height_mm as f32) * strip_h;
    painter.rect_filled(Rect::from_min_max(Pos2::new(x1, y1), Pos2::new(x2, y2)), 0.0, Color32::BLACK);
}

/// Custom seek bar: thin rail, copper elapsed segment and a bright thumb.
fn timeline_bar(ui: &mut egui::Ui, pos: f64, total: f64, width: f32) -> Option<f64> {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width.max(60.0), 30.0), Sense::click_and_drag());
    let pad = 7.0;
    let track = Rect::from_min_max(Pos2::new(rect.left() + pad, rect.center().y - 2.5), Pos2::new(rect.right() - pad, rect.center().y + 2.5));
    let ratio = if total > 0.0 { (pos / total).clamp(0.0, 1.0) as f32 } else { 0.0 };
    let hovered = resp.hovered() || resp.dragged();
    let mut seek = None;
    if let Some(pointer) = resp.interact_pointer_pos() {
        if resp.clicked() || resp.dragged() || resp.is_pointer_button_down_on() {
            let t = ((pointer.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0) as f64 * total;
            if (t - pos).abs() > 0.002 {
                seek = Some(t);
            }
        }
    }
    let shown_ratio = if let Some(t) = seek { if total > 0.0 { (t / total) as f32 } else { 0.0 } } else { ratio };
    ui.painter().rect_filled(track, 2.5, SURFACE_3);
    if shown_ratio > 0.0 {
        let fill = Rect::from_min_max(track.min, Pos2::new(track.left() + track.width() * shown_ratio, track.max.y));
        ui.painter().rect_filled(fill, 2.5, ACCENT);
    }
    let hx = track.left() + track.width() * shown_ratio;
    let center = Pos2::new(hx, rect.center().y);
    let r = if hovered || resp.dragged() { 6.5 } else { 5.5 };
    ui.painter().circle_filled(center + Vec2::new(0.0, 0.8), r, Color32::from_black_alpha(70));
    ui.painter().circle_filled(center, r, Color32::WHITE);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    seek
}

impl GpStudio {
    /// Paint the whole application for one frame. Called from eframe::App::ui.
    pub fn shell_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.header_panel(ui);
        if self.current.is_some() {
            self.transport_panel(ui);
        }
        self.status_panel(ui);
        self.rail_panel(ui);
        if let Some(tab) = self.shell.tab {
            self.drawer_panel(ui, tab);
        }
        egui::CentralPanel::default().frame(Frame::NONE.fill(STAGE).inner_margin(Margin::same(0))).show(ui, |ui| {
            self.stage(ui);
        });

        if let Some(index) = self.shell.switch_track.take() {
            // Card clicks / track picker only switch the displayed score. They
            // never add tracks to the multi-track set; that is reserved for 「谱」.
            self.activate_score_track(index);
        }
        if self.shell.reload {
            // Staff/voice changes reflow the existing cached audio document;
            // they never re-read the file or interrupt playback.
            self.shell.reload = false;
            self.shell.reset_mix = false;
            self.shell.live_mix = false;
        } else if self.shell.reset_mix {
            self.shell.reset_mix = false;
            self.shell.live_mix = false;
            self.resync_mix();
        } else if self.shell.live_mix {
            self.shell.live_mix = false;
            self.apply_mix();
        }
        self.popup(&ctx);
    }

    // ------------------------------------------------------------- song header
    fn header_panel(&mut self, ui: &mut egui::Ui) {
        struct HeaderDoc {
            title: String,
            artist: String,
            bars: usize,
            tracks: usize,
            rows: usize,
        }
        let meta = self.current.as_ref().map(|doc| HeaderDoc {
            title: doc.info.title.clone(),
            artist: doc.info.artist.trim().to_string(),
            bars: doc.info.bars,
            tracks: doc.info.tracks.len(),
            rows: self.prepared.as_ref().map(|v| v.rows_count).unwrap_or(0),
        });
        let has_doc = meta.is_some();
        let names: Vec<String> = self.mix.iter().map(|t| t.name.clone()).collect();
        let n_tracks = self.mix.len();
        let ti = self.track.min(n_tracks.saturating_sub(1));
        let mut track_sel = ti;
        let mut mute_toggled = false;
        let mut solo_toggled = false;
        let mut vol_changed = false;
        let track_mute = self.mix.get(ti).map(|t| t.mute).unwrap_or(false);
        let track_solo = self.mix.get(ti).map(|t| t.solo).unwrap_or(false);

        egui::Panel::top("gp-header")
            .frame(Frame::NONE.fill(SURFACE_0).inner_margin(Margin::symmetric(20, 9)))
            .show(ui, |ui| {
                let total_w = ui.available_width();
                let right_w = if has_doc { 372.0 } else { 0.0 };
                let left_w = (total_w - right_w - 12.0).max(220.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.allocate_ui_with_layout(Vec2::new(left_w, 38.0), Layout::left_to_right(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        let (mark, _) = ui.allocate_exact_size(Vec2::new(30.0, 30.0), Sense::hover());
                        ui.painter().rect_filled(mark, 9.0, ACCENT);
                        let g = ui.painter().layout_no_wrap("GP".to_owned(), bold_font(12.5), ACCENT_DARK);
                        ui.painter().galley((mark.center() - g.size() * 0.5).round(), g, ACCENT_DARK);
                        ui.label(bold("GP Studio", 16.5, TEXT));
                        if let Some(meta) = &meta {
                            let (div, _) = ui.allocate_exact_size(Vec2::new(1.0, 24.0), Sense::hover());
                            ui.painter().rect_filled(div, 0.0, LINE_STRONG);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                ui.add(egui::Label::new(bold(&meta.title, 17.0, TEXT)).truncate());
                                let mut bits: Vec<String> = Vec::new();
                                if !meta.artist.is_empty() {
                                    bits.push(meta.artist.clone());
                                }
                                bits.push(format!("{} 小节", meta.bars));
                                bits.push(format!("{} 条音轨", meta.tracks));
                                 if meta.rows > 0 { bits.push(format!("{} 行谱面", meta.rows)); }
                                ui.add(egui::Label::new(RichText::new(bits.join("  ·  ")).size(11.5).color(MUTED)).truncate());
                            });
                        }
                    });
                    if has_doc && n_tracks > 0 {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.allocate_ui_with_layout(Vec2::new(right_w, 38.0), Layout::left_to_right(Align::Center), |ui| {
                                Frame::NONE
                                    .fill(SURFACE_2)
                                    .corner_radius(10)
                                    .inner_margin(Margin::symmetric(8, 4))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 5.0;
                                            let color = crate::TRACK_COLORS[ti % crate::TRACK_COLORS.len()];
                                            let (dot, _) = ui.allocate_exact_size(Vec2::new(9.0, 24.0), Sense::hover());
                                            ui.painter().circle_filled(dot.center(), 3.6, color);
                                            egui::ComboBox::from_id_salt("quick-track")
                                                .width(142.0)
                                                .selected_text(RichText::new(truncate_chars(&format!("{}  {}", ti + 1, names[ti]), 14)).size(12.0).color(TEXT))
                                                .show_ui(ui, |ui| {
                                                    for (i, name) in names.iter().enumerate() {
                                                        ui.selectable_value(&mut track_sel, i, format!("{}  {}", i + 1, name));
                                                    }
                                                });
                                            if letter_toggle(ui, "M", track_mute, RED).clicked() {
                                                mute_toggled = true;
                                            }
                                            if letter_toggle(ui, "S", track_solo, ACCENT).clicked() {
                                                solo_toggled = true;
                                            }
                                            let vr = flat_slider(ui, &mut self.volume, 64.0, 24.0, true, false);
                                            let vchanged = vr.changed();
                                            if vchanged {
                                                vol_changed = true;
                                            }
                                            ui.label(mono(format!("{:.0}%", self.volume * 100.0), 10.5, MUTED));
                                        });
                                    });
                            });
                        });
                    }
                });
            });

        if track_sel != ti {
            self.shell.switch_track = Some(track_sel);
        }
        if mute_toggled {
            if let Some(t) = self.mix.get_mut(ti) {
                t.mute = !t.mute;
                self.shell.reset_mix = true;
            }
        }
        if solo_toggled {
            if let Some(t) = self.mix.get_mut(ti) {
                t.solo = !t.solo;
                self.shell.reset_mix = true;
            }
        }
        if vol_changed {
            self.shell.live_mix = true;
        }
    }

    // ------------------------------------------------------------- transport
    fn transport_panel(&mut self, ui: &mut egui::Ui) {
        let total = self.total();
        let has_doc = self.current.is_some();
        let old_metro = self.metro;
        let old_sound = self.sound;
        let old_strum = self.strum;
        let old_strum_ms = self.strum_ms;
        let old_strum_mode = self.strum_mode;
        let mut speed_changed = false;
        let mut seek_request: Option<f64> = None;
        let mut restart = false;
        let mut step_bar: i32 = 0;
        let mut toggle_play = false;
        let mut reload = false;

        egui::Panel::top("gp-transport")
            .frame(Frame::NONE.fill(SURFACE_1).inner_margin(Margin::symmetric(20, 8)))
            .show(ui, |ui| {
                // ---- main row: playback · timecode · seek bar
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 7.0;
                    if icon_button(ui, Icon::SkipStart, 34.0, has_doc, false).clicked() {
                        restart = true;
                    }
                    if icon_button(ui, Icon::ChevronLeft, 32.0, has_doc, false).clicked() {
                        step_bar = -1;
                    }
                    if play_button(ui, self.playing, has_doc).clicked() {
                        toggle_play = true;
                    }
                    if icon_button(ui, Icon::ChevronRight, 32.0, has_doc, false).clicked() {
                        step_bar = 1;
                    }
                    ui.add_space(5.0);
                    let time_color = TEXT;
                    ui.label(RichText::new(crate::fmt_time(self.pos)).font(FontId::new(16.0, FontFamily::Monospace)).color(time_color));
                    ui.label(RichText::new(format!("/ {}", crate::fmt_time(total))).font(FontId::new(11.5, FontFamily::Monospace)).color(MUTED_2));
                    ui.add_space(8.0);
                    let w = (ui.available_width() - 4.0).max(80.0);
                    if let Some(t) = timeline_bar(ui, self.pos, total, w) {
                        seek_request = Some(t);
                    }
                });

                ui.add_space(7.0);

                // ---- practice & view toolbar: one calm grouped line
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    tool_label(ui, "速度");
                    egui::ComboBox::from_id_salt("speed").width(72.0).selected_text(format!("{:.0}%", self.speed * 100.0)).show_ui(ui, |ui| {
                        for percent in (30..=200).step_by(10) {
                            let v = percent as f32 / 100.0;
                            if ui.selectable_value(&mut self.speed, v, format!("{percent}%")).changed() {
                                speed_changed = true;
                            }
                        }
                    });
                    ui.add_space(4.0);
                    if toggle_chip(ui, "循环", &mut self.loop_on, true) && !self.loop_on {
                        self.clear_loop();
                    }
                    toggle_chip(ui, "跟随", &mut self.follow, true);
                    toggle_chip(ui, "节拍器", &mut self.metro, true);
                    toggle_chip(ui, "音轨声音", &mut self.sound, true);
                    toggle_chip(ui, "自动扫弦", &mut self.strum, true);
                    if self.strum {
                        egui::ComboBox::from_id_salt("strum-mode").width(54.0)
                            .selected_text(self.strum_mode.label())
                            .show_ui(ui, |ui| {
                                for v in [StrumMode::Alternate, StrumMode::Down, StrumMode::Up] {
                                    ui.selectable_value(&mut self.strum_mode, v, v.label());
                                }
                            });
                        egui::ComboBox::from_id_salt("strum-ms").width(64.0)
                            .selected_text(format!("{:.0} ms", self.strum_ms))
                            .show_ui(ui, |ui| {
                                for v in [2.0f32, 4.0, 6.0, 8.0, 12.0, 18.0, 25.0] {
                                    ui.selectable_value(&mut self.strum_ms, v, format!("{v:.0} ms/弦"));
                                }
                            });
                    }
                    tool_divider(ui);
                    tool_label(ui, "总音量");
                    let vr = flat_slider(ui, &mut self.volume, 68.0, 24.0, true, false);
                    let vchanged = vr.changed();
                    if vchanged {
                        self.apply_mix();
                    }
                    ui.add_sized(Vec2::new(34.0, 20.0), egui::Label::new(mono(format!("{:.0}%", self.volume * 100.0), 10.5, MUTED)));
                    tool_divider(ui);
                    tool_label(ui, "细分");
                    egui::ComboBox::from_id_salt("subdiv").width(66.0).selected_text(match self.subdiv { 1 => "每拍", 2 => "八分", 3 => "三连", _ => "十六分" }).show_ui(ui, |ui| {
                        for (v, label) in [(1u32, "每拍"), (2, "八分"), (3, "三连"), (4, "十六分")] {
                            ui.selectable_value(&mut self.subdiv, v, label);
                        }
                    });
                    tool_divider(ui);
                    tool_label(ui, "视图");
                    egui::ComboBox::from_id_salt("top-staff").width(78.0).selected_text(self.staff.label()).show_ui(ui, |ui| {
                        for i in 0..3 {
                            let v = StaffView::from_index(i);
                            if ui.selectable_value(&mut self.staff, v, v.label()).changed() {
                                reload = true;
                            }
                        }
                    });
                    egui::ComboBox::from_id_salt("top-voice").width(70.0).selected_text(format!("声部 {}", self.voice + 1)).show_ui(ui, |ui| {
                        for v in 0..2usize {
                            if ui.selectable_value(&mut self.voice, v, format!("声部 {}", v + 1)).changed() {
                                reload = true;
                            }
                        }
                    });
                });
            });

        if restart {
            self.pause();
            self.seek_to(0.0);
        }
        if step_bar != 0 {
            self.step_bar(step_bar);
        }
        if let Some(t) = seek_request {
            self.seek_to(t);
        }
        if toggle_play {
            if self.playing {
                self.pause();
            } else {
                self.play();
            }
        }
        if speed_changed {
            self.reset_scheduling();
        }
        if old_metro != self.metro || old_sound != self.sound
            || old_strum != self.strum || old_strum_ms != self.strum_ms || old_strum_mode != self.strum_mode {
            self.resync_mix();
        }
        // subdivision change is detected via the click rebuild below
        if self.clicks_subdiv != self.subdiv {
            self.rebuild_clicks();
            self.reset_scheduling();
        }
        if reload {
            self.shell.reload = true;
        }
    }

    /// Move the transport to the neighbouring bar stop.
    fn step_bar(&mut self, direction: i32) {
        let Some(doc) = &self.current else { return; };
        let stops = &doc.timeline.stops;
        if stops.is_empty() {
            return;
        }
        let cur = doc.timeline.index_at(self.pos);
        let target = if direction > 0 {
            (cur + 1).min(stops.len() - 1)
        } else if self.pos - stops[cur].t_sec > 0.12 {
            cur
        } else {
            cur.saturating_sub(1)
        };
        let t = stops[target].t_sec;
        self.seek_to(t);
    }

    // ------------------------------------------------------------- nav rail
    fn rail_panel(&mut self, ui: &mut egui::Ui) {
        let mut about = false;
        let mut settings = false;
        egui::Panel::left("gp-rail")
            .exact_size(RAIL_W)
            .resizable(false)
            .frame(Frame::NONE.fill(SURFACE_0).inner_margin(Margin::symmetric(7, 12)))
            .show(ui, |ui| {
                ui.with_layout(Layout::top_down(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    let items = [
                        (WorkspaceTab::Library, Icon::Library, "乐谱"),
                        (WorkspaceTab::Mixer, Icon::Mixer, "混音"),
                        (WorkspaceTab::Input, Icon::Input, "输入"),
                    ];
                    for (tab, icon, label) in items {
                        let active = self.shell.tab == Some(tab);
                        let clicked = self.rail_item(ui, icon, label, active);
                        if clicked {
                            self.shell.tab = if active { None } else { Some(tab) };
                        }
                    }
                });
                ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
                    if self.rail_item(ui, Icon::Info, "关于", self.about) {
                        about = true;
                    }
                    if self.rail_item(ui, Icon::Gear, "设置", self.settings_open) {
                        settings = true;
                    }
                });
            });
        if about {
            self.about = true;
        }
        if settings {
            self.settings_open = true;
        }
    }

    fn rail_item(&mut self, ui: &mut egui::Ui, icon: Icon, label: &str, active: bool) -> bool {
        let w = RAIL_W - 14.0;
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 57.0), Sense::click());
        let hovered = resp.hovered();
        // Flat sidebar selection: a neutral raised fill + tinted glyph.
        // No side bar, no outline — state reads from fill and icon colour.
        let fill = if active {
            SURFACE_3
        } else if hovered {
            SURFACE_2
        } else {
            Color32::TRANSPARENT
        };
        if fill != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, 10.0, fill);
        }
        let fg = if active { ACCENT } else if hovered { TEXT } else { MUTED };
        paint_icon(ui.painter(), Pos2::new(rect.center().x, rect.top() + 21.0), 22.0, icon, fg, 1.75);
        let galley = ui.painter().layout_no_wrap(label.to_owned(), FontId::new(11.0, FontFamily::Proportional), fg);
        ui.painter().galley(Pos2::new(rect.center().x - galley.size().x * 0.5, rect.bottom() - 21.0).round(), galley, fg);
        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        resp.clicked()
    }

    // ------------------------------------------------------------- stage
    fn stage(&mut self, ui: &mut egui::Ui) {
        if self.current.is_none() {
            if self.opening.is_some() {
                ui.with_layout(Layout::top_down(Align::Center), |ui| {
                    ui.add_space(92.0);
                    ui.spinner();
                    ui.add_space(12.0);
                    ui.label(bold("正在打开乐谱…", 17.0, TEXT));
                });
            } else {
                self.welcome(ui);
            }
            return;
        }
        let ctx = ui.ctx().clone();
        let stage_rect = ui.max_rect();
        let avail_w = ui.available_width();
        let pointer_over = ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| stage_rect.contains(p));
        if pointer_over {
            // Ctrl + wheel / trackpad pinch continuously adjusts zoom. The
            // engraver then reflows bars to the new effective paper width.
            let dz = ui.input(|i| i.zoom_delta());
            if dz.is_finite() && dz > 0.0 && (dz - 1.0).abs() > 1e-4 {
                self.zoom = (self.zoom * dz).clamp(crate::view::ZOOM_MIN, crate::view::ZOOM_MAX);
            }
        }

        let mut visible: Vec<usize> = self.mix.iter().enumerate().filter(|(_, t)| t.visible).map(|(i, _)| i).collect();
        if !visible.contains(&self.track) {
            if let Some(t) = self.mix.get_mut(self.track) { t.visible = true; }
            visible.push(self.track);
        }
        visible.sort_unstable();
        let multi = visible.len() > 1;
        let raw_w = crate::view::target_paper_width(avail_w, multi);
        let dpr = ctx.pixels_per_point();
        let plan = {
            let Some(doc) = self.current.as_ref() else { return; };
            let focus = if multi { None } else { Some(self.track) };
            // Steady-state playback repaints at 60 fps with identical inputs;
            // `plan_layout` recomputes per-bar rhythm weights + line-break
            // slices on every call. Cache keyed by (score identity, exact
            // input bits) so only a real parameter change replans.
            let cache_key = (
                std::sync::Arc::as_ptr(&doc.layout) as usize,
                self.voice,
                crate::view::staff_index(self.staff) as usize,
                focus,
                raw_w.to_bits(),
                self.zoom.to_bits(),
                dpr.to_bits(),
            );
            let hit = self
                .plan_cache
                .as_ref()
                .filter(|(k, _)| *k == cache_key)
                .map(|(_, p)| p.clone());
            match hit {
                Some(cached) => cached,
                None => {
                    let fresh = crate::view::plan_layout(&doc.layout, &doc.score_model, self.voice, self.staff, raw_w, self.zoom, dpr, focus);
                    self.plan_cache = Some((cache_key, fresh.clone()));
                    fresh
                }
            }
        };

        // Debounce continuous zoom gestures so the worker coalesces them into
        // one crisp device-resolution layout instead of rasterising every tick.
        if self.requested_layout.as_ref() != Some(&plan.key) {
            // Track-focus changes are discrete clicks: start engraving at once.
            // Only continuous zoom/resize gestures are debounced.
            let discrete_focus = self.requested_layout.as_ref().is_some_and(|old| {
                old.width_px == plan.key.width_px && old.zoom_milli == plan.key.zoom_milli
                    && old.staff == plan.key.staff && old.voice == plan.key.voice
            });
            self.requested_layout = Some(plan.key.clone());
            self.layout_changed_at = Some(if discrete_focus {
                std::time::Instant::now() - crate::view::RENDER_DEBOUNCE
            } else {
                std::time::Instant::now()
            });
            if !discrete_focus { ctx.request_repaint_after(crate::view::RENDER_DEBOUNCE); }
        }
        let requested_is_plan = self.requested_layout.as_ref() == Some(&plan.key);
        let have_revision = self.building.as_ref().is_some_and(|b| b.key == plan.key)
            || self.prepared.as_ref().is_some_and(|p| p.key == plan.key);
        let debounce_over = self.layout_changed_at.map(|t| t.elapsed() >= crate::view::RENDER_DEBOUNCE).unwrap_or(true);
        let empty_workspace = self.building.is_none() && self.prepared.is_none();
        if requested_is_plan && !have_revision && (debounce_over || empty_workspace) {
            self.layout_changed_at = None;
            let Some(doc) = self.current.as_ref() else { return; };
            let mut priority = Vec::new();
            for t in std::iter::once(self.track).chain(visible.iter().copied()).chain(0..self.mix.len()) {
                if !priority.contains(&t) { priority.push(t); }
            }
            let req = crate::view::RenderRequest {
                id: 0,
                ctx: ctx.clone(),
                score: doc.layout.clone(),
                model: doc.score_model.clone(),
                track_count: self.mix.len(),
                priority,
                voice: self.voice,
                staff: self.staff.choice(),
                slices: plan.slices.clone(),
                weights: plan.weights.clone(),
                width_px: plan.width_px,
                total_width_mm: plan.total_width_mm,
            };
            let id = self.render.submit(req);
            self.building = Some(PreparedView {
                id,
                key: plan.key.clone(),
                paper_width_pt: plan.paper_width_pt,
                total_width_mm: plan.total_width_mm,
                height_mm: plan.height_mm,
                rows_count: plan.slices.len(),
                tracks: (0..self.mix.len()).map(|_| None).collect(),
                errors: vec![None; self.mix.len()],
                pending_rows: std::collections::VecDeque::new(),
            });
        }

        let active_ready = self.prepared.as_ref().and_then(|v| v.tracks.get(self.track)).is_some_and(|t| t.is_some());
        if !active_ready {
            // First layout of a newly opened score. Subsequent zoom/width
            // changes keep the previous complete view until the new active
            // track is ready, so there is never a blank flash while typing or
            // dragging the zoom slider.
            let error = self.building.as_ref().and_then(|b| b.errors.get(self.track).cloned().flatten());
            ui.with_layout(Layout::top_down(Align::Center), |ui| {
                ui.add_space(92.0);
                ui.spinner();
                ui.add_space(12.0);
                ui.label(bold(if error.is_some() { "排版失败" } else { "正在排版" }, 17.0, TEXT));
                if let Some(error) = error {
                    ui.add_space(4.0);
                    ui.label(RichText::new(error).size(12.0).color(RED));
                }
            });
            self.zoom_overlay(ui, stage_rect);
            return;
        }

        let mut seek_request: Option<f64> = None;
        let mut switch_request: Option<usize> = None;
        let mut cancel_loop = false;
        let mut selected = None;
        let mut scroll_to_follow = false;
        {
            let Some(view) = self.prepared.as_ref() else { return; };
            let rows_n = view.rows_count;
            let paper_w = view.paper_width_pt.min(avail_w - 8.0).max(120.0);
            let gutter = if multi { crate::view::TRACK_GUTTER_W } else { 0.0 };
            let block_w = paper_w + gutter;
            let top_pad = 16.0f32;
            let strip_h = paper_w * (view.height_mm / view.total_width_mm) as f32;
            let block_h = strip_h * visible.len() as f32;
            let total_h = top_pad + rows_n as f32 * block_h + 28.0;
            let Some(active_view) = view.tracks.get(self.track).and_then(|t| t.as_ref()) else { return; };
            let timeline = &active_view.timeline;
            let current_idx = timeline.index_at(self.pos);
            let current_stop = timeline.stops.get(current_idx);
            // Each visible part follows the shared transport on its own
            // timeline, so its cursor lands on its own engraved beats.
            let playheads: Vec<Option<&Stop>> = view.tracks.iter().map(|track| {
                track.as_ref().and_then(|track| stop_at_time(&track.timeline, self.pos))
            }).collect();
            // Per-track staff extents per row are precomputed on the track
            // (see `PreparedTrack::staff_spans`) and reused for the group's
            // left closing barline. Only actual staff lines count, not paper
            // margins. Absent tracks contribute an all-None row set.
            let empty_spans: Vec<Option<(f64, f64)>> = vec![None; rows_n];
            let staff_spans: Vec<&Vec<Option<(f64, f64)>>> = view.tracks.iter().map(|track| {
                track.as_ref().map(|t| &t.staff_spans).unwrap_or(&empty_spans)
            }).collect();
            let follow_key_now = if self.follow && self.playing && self.drag_bars.is_none() { current_stop.map(|s| (s.page, s.system)) } else { None };
            if follow_key_now.is_some() && follow_key_now != self.follow_key {
                self.follow_key = follow_key_now;
                scroll_to_follow = true;
            }
            let uv = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0));

            egui::ScrollArea::vertical()
                .id_salt("score-stage")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let (canvas, resp) = ui.allocate_exact_size(Vec2::new(avail_w, total_h.max(ui.available_height())), Sense::click_and_drag());
                    let x0 = canvas.left() + ((avail_w - block_w) * 0.5).max(4.0);
                    let paper_x = x0 + gutter;
                    let painter = ui.painter().clone();
                    let clip = painter.clip_rect();
                    let hit = |ptr: Pos2| {
                        let y = ptr.y - canvas.top() - top_pad;
                        if y < 0.0 || !clip.contains(ptr) { return None; }
                        let row = (y / block_h) as usize;
                        let k = ((y % block_h) / strip_h) as usize;
                        let track = view.tracks.get(*visible.get(k)?)?.as_ref()?;
                        let local = egui::pos2((ptr.x - paper_x) / paper_w * view.total_width_mm as f32,
                            (y % strip_h) / strip_h * view.height_mm as f32);
                        let (mb, _) = track.bars.get(row)?.iter().find(|(_, rect)| rect.expand2(Vec2::new(0.0, 2.0)).contains(local))?;
                        Some((*mb, row, k, local.x))
                    };
                    let primary = egui::PointerButton::Primary;
                    if resp.drag_started_by(primary) {
                        self.drag_bars = ui.input(|i| i.pointer.press_origin()).and_then(hit).map(|(mb, ..)| (mb, mb));
                    }
                    if let Some((_, last)) = self.drag_bars.as_mut() {
                        if let Some((mb, ..)) = resp.interact_pointer_pos().and_then(hit) { *last = mb; }
                    }
                    if resp.drag_stopped_by(primary) {
                        selected = self.drag_bars.take();
                    } else if !ui.input(|i| i.pointer.primary_down()) {
                        self.drag_bars = None;
                    }
                    let range = self.drag_bars.or(selected).or(self.loop_bars);
                    if let Some(ptr) = resp.interact_pointer_pos().filter(|_| resp.clicked()) {
                        if let Some((mb, row, k, x)) = hit(ptr) {
                            let track = view.tracks[visible[k]].as_ref().unwrap();
                            let inside = self.loop_bars.is_some_and(|(a,b)| (a..=b).contains(&mb));
                            cancel_loop = self.loop_bars.is_some() && !inside;
                            let distance = |s: &Stop| {
                                let sx = if s.center { (s.x_mm + s.x_end_mm) * 0.5 } else { s.x_mm };
                                (sx - x as f64).abs()
                            };
                            seek_request = track.timeline.stops.iter()
                                .filter(|s| s.page == row && s.mb == mb && (!inside ||
                                    self.loop_segments.iter().any(|&(a,b)| (a..b).contains(&s.t_sec))))
                                .min_by(|a,b| distance(a).total_cmp(&distance(b))).map(|s| s.t_sec)
                                .or_else(|| track.timeline.bars.iter().find(|b| b.mb == mb).map(|b| b.start_sec));
                        } else if multi && (x0..paper_x).contains(&ptr.x) && (top_pad..top_pad + rows_n as f32 * block_h).contains(&(ptr.y - canvas.top())) {
                            let k = (((ptr.y - canvas.top() - top_pad) % block_h) / strip_h) as usize;
                            switch_request = visible.get(k).copied();
                        } else {
                            cancel_loop = true;
                        }
                    }
                    for row in 0..rows_n {
                        let block_top = canvas.top() + top_pad + row as f32 * block_h;
                        let block_rect = Rect::from_min_size(Pos2::new(x0, block_top), Vec2::new(block_w, block_h));
                        let paper_rect = Rect::from_min_size(Pos2::new(paper_x, block_top), Vec2::new(paper_w, block_h));
                        if scroll_to_follow && current_stop.is_some_and(|s| s.page == row) {
                            ui.scroll_to_rect(block_rect.expand2(Vec2::new(0.0, 12.0)), Some(Align::Center));
                        }
                        if !block_rect.intersects(clip.expand(40.0)) { continue; }

                        // One soft shadow under the white sheet (flat card).
                        painter.rect_filled(Rect::from_min_size(Pos2::new(paper_x, block_top + 4.0), paper_rect.size()).expand(4.0), 8.0, Color32::from_black_alpha(90));
                        painter.rect_filled(paper_rect, 4.0, Color32::WHITE);

                        for (k, &ti) in visible.iter().enumerate() {
                            let strip_top = block_top + k as f32 * strip_h;
                            let strip_rect = Rect::from_min_size(Pos2::new(paper_x, strip_top), Vec2::new(paper_w, strip_h));
                            let ready = view.tracks.get(ti).and_then(|t| t.as_ref()).is_some();
                            if let Some(Some(tex)) = view.tracks.get(ti).and_then(|t| t.as_ref()).and_then(|t| t.textures.get(row)) {
                                painter.image(tex.id(), strip_rect, uv, Color32::WHITE);
                            } else {
                                painter.rect_filled(strip_rect, 0.0, Color32::from_rgb(248, 247, 244));
                                painter.text(Pos2::new(paper_x + paper_w * 0.5, strip_top + strip_h * 0.5), Align2::CENTER_CENTER, "正在排版", FontId::new(11.5, FontFamily::Proportional), MUTED_2);
                            }
                            if multi {
                                let color = crate::TRACK_COLORS[ti % crate::TRACK_COLORS.len()];
                                let cy = strip_top + strip_h * 0.485;
                                if ti == self.track {
                                    painter.rect_filled(Rect::from_min_max(Pos2::new(x0, cy - 10.0), Pos2::new(x0 + 3.0, cy + 10.0)), 1.5, color);
                                }
                                painter.circle_filled(Pos2::new(x0 + 11.0, cy), 3.8, color);
                                let name = self.mix.get(ti).map(|t| t.name.as_str()).unwrap_or("");
                                let label = format!("{:02}  {}", ti + 1, name);
                                let fg = if ti == self.track { TEXT } else { TEXT_SOFT };
                                let gal = fit_galley(&painter, &label, FontId::new(11.0, FontFamily::Name(FAMILY_BOLD.into())), fg, gutter - 22.0);
                                painter.galley(Pos2::new(x0 + 19.0, cy - gal.size().y * 0.5).round(), gal, fg);
                                if ti == self.track {
                                    let underline = Rect::from_min_max(Pos2::new(x0 + 19.0, cy + 10.0), Pos2::new(x0 + 19.0 + 22.0, cy + 12.0));
                                    painter.rect_filled(underline, 1.0, color);
                                }
                                let _ = ready;
                            }
                        }
                        // Quiet rules separate stacked staves without breaking
                        // the single white system card.
                        for k in 1..visible.len() {
                            let y = block_top + k as f32 * strip_h;
                            painter.line_segment([Pos2::new(paper_x, y), Pos2::new(paper_x + paper_w, y)], Stroke::new(1.0, Color32::from_black_alpha(24)));
                        }

                        if multi {
                            if let Some(span) = stacked_staff_span(&visible, &staff_spans, row) {
                                paint_group_spine(&painter, span, block_top, strip_h, paper_x, paper_w, view.total_width_mm, view.height_mm);
                            }
                        }

                        // Every visible track gets its own copper cursor and
                        // current-beat highlight on its own strip.
                        for (k, &ti) in visible.iter().enumerate() {
                            let Some(stop) = playheads.get(ti).and_then(|stop| *stop).filter(|stop| stop.page == row) else { continue; };
                            let strip_top = block_top + k as f32 * strip_h;
                            paint_playhead(&painter, stop, strip_top, paper_x, paper_w, view.total_width_mm, view.height_mm, strip_h);
                        }

                        if let Some((a,b)) = range {
                            for (k, &ti) in visible.iter().enumerate() {
                                let Some(bars) = view.tracks[ti].as_ref().and_then(|t| t.bars.get(row)) else { continue };
                                let top = block_top + k as f32 * strip_h;
                                let map = |p: Pos2| Pos2::new(paper_x + p.x * paper_w / view.total_width_mm as f32,
                                    top + p.y * strip_h / view.height_mm as f32);
                                for &(mb, rect) in bars {
                                    if !(a.min(b)..=a.max(b)).contains(&mb) { continue; }
                                    let box_rect = Rect::from_min_max(map(rect.min), map(rect.max)).expand2(Vec2::new(0.0, 5.0));
                                    painter.rect_filled(box_rect, 0.0, Color32::from_rgba_unmultiplied(0, 165, 115, 38));
                                    painter.hline(box_rect.x_range(), box_rect.top(), Stroke::new(2.5, Color32::from_rgb(0, 148, 107)));
                                }
                            }
                        }
                    }
                });
        }
        if cancel_loop { self.clear_loop(); }
        if let Some((a,b)) = selected { self.select_loop(a,b); }
        if let Some(t) = seek_request { self.seek_to(t); }
        if let Some(ti) = switch_request {
            if ti != self.track {
                self.track = ti;
                if let Some(t) = self.mix.get_mut(ti) { t.visible = true; }
                self.sync_active_timeline();
            }
        }
        self.zoom_overlay(ui, stage_rect);
    }

    /// Compact floating zoom controls in the lower-right of the score stage,
    /// mirroring Guitar Pro's zoom widget. The percentage label resets to 100%.
    fn zoom_overlay(&mut self, ui: &mut egui::Ui, stage_rect: Rect) {
        let ctx = ui.ctx().clone();
        let pos = Pos2::new((stage_rect.right() - 286.0).max(stage_rect.left() + 12.0), stage_rect.bottom() - 56.0);
        egui::Area::new(egui::Id::unique("gp-zoom-overlay"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(&ctx, |ui| {
                Frame::NONE
                    .fill(Color32::from_rgba_unmultiplied(28, 28, 30, 245))
                    .corner_radius(14)
                    .inner_margin(Margin::symmetric(9, 7))
                    .shadow(egui::epaint::Shadow { offset: [0, 5], blur: 16, spread: 0, color: Color32::from_black_alpha(110) })
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            if letter_toggle(ui, "−", false, SURFACE_4).clicked() {
                                self.zoom = (self.zoom / 1.1).clamp(crate::view::ZOOM_MIN, crate::view::ZOOM_MAX);
                            }
                            let span = crate::view::ZOOM_MAX - crate::view::ZOOM_MIN;
                            let mut norm = ((self.zoom - crate::view::ZOOM_MIN) / span).clamp(0.0, 1.0);
                            let slider = flat_slider(ui, &mut norm, 104.0, 24.0, true, false);
                            if slider.changed() {
                                self.zoom = (crate::view::ZOOM_MIN + norm * span).clamp(crate::view::ZOOM_MIN, crate::view::ZOOM_MAX);
                            }
                            if letter_toggle(ui, "+", false, SURFACE_4).clicked() {
                                self.zoom = (self.zoom * 1.1).clamp(crate::view::ZOOM_MIN, crate::view::ZOOM_MAX);
                            }
                            let label = format!("{:.0}%", self.zoom * 100.0);
                            let reset = ui.add(egui::Label::new(mono(label, 11.5, TEXT)).sense(Sense::click()));
                            if reset.clicked() { self.zoom = 1.0; }
                        });
                    });
            });
    }

    // ------------------------------------------------------------- welcome
    fn welcome(&mut self, ui: &mut egui::Ui) {
        let recent: Vec<(String, String, usize, String, std::path::PathBuf)> = self.library.iter().take(2).map(|d| {
            (d.title.clone(), d.artist.clone(), d.bars, d.format.clone(), d.path.clone())
        }).collect();
        let mut open_clicked = false;
        let mut pick: Option<std::path::PathBuf> = None;

        egui::ScrollArea::vertical().id_salt("welcome-scroll").auto_shrink([false, false]).show(ui, |ui| {
            ui.with_layout(Layout::top_down(Align::Center), |ui| {
                let avail = ui.available_width();
                let w = (avail - 56.0).clamp(360.0, 720.0);
                ui.add_space(((ui.available_height() - 470.0) * 0.26).clamp(20.0, 68.0));
                ui.allocate_ui_with_layout(Vec2::new(w, 10.0), Layout::top_down(Align::Center), |ui| {
                    // emblem
                    let (badge, _) = ui.allocate_exact_size(Vec2::new(52.0, 52.0), Sense::hover());
                    ui.painter().circle_filled(badge.center(), 24.0, ACCENT);
                    paint_icon(ui.painter(), badge.center(), 26.0, Icon::Tone, ACCENT_DARK, 2.2);
                    ui.add_space(14.0);
                    ui.label(bold("GP Studio", 24.0, TEXT));
                    ui.add_space(24.0);
                    if accent_button(ui, "打开乐谱", Vec2::new(212.0, 50.0), 15.0, true).clicked() {
                        open_clicked = true;
                    }
                    ui.add_space(24.0);

                    // Feature names only.
                    let gap = 10.0;
                    let cw = ((w - gap * 2.0) / 3.0).floor();
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        welcome_feature(ui, cw, Icon::Mixer, "逐轨混音");
                        welcome_feature(ui, cw, Icon::Tone, "标准 MIDI 音源");
                        welcome_feature(ui, cw, Icon::Input, "LINE-IN 输入");
                    });

                    if !recent.is_empty() {
                        ui.add_space(22.0);
                        ui.horizontal(|ui| {
                            ui.set_width(w);
                            ui.label(eyebrow("最近乐谱", MUTED_2));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(format!("{} 份", self.library.len())).size(10.5).color(FAINT));
                            });
                        });
                        ui.add_space(7.0);
                        for (title, artist, bars, format, path) in &recent {
                            if recent_row(ui, w, title, artist, *bars, format).clicked() {
                                pick = Some(path.clone());
                            }
                            ui.add_space(6.0);
                        }
                    }
                    ui.add_space(18.0);
                });
            });
        });
        if open_clicked {
            self.open_dialog(ui.ctx());
        }
        if let Some(path) = pick {
            self.open_dialog_path(ui.ctx(), path);
        }
    }

    // ------------------------------------------------------------- status bar
    fn status_panel(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("gp-status")
            .frame(Frame::NONE.fill(SURFACE_0).inner_margin(Margin::symmetric(16, 6)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (dot, _) = ui.allocate_exact_size(Vec2::new(10.0, 16.0), Sense::hover());
                    if self.current.is_some() {
                        let color = crate::TRACK_COLORS[self.track.min(self.mix.len().saturating_sub(1)) % crate::TRACK_COLORS.len()];
                        ui.painter().circle_filled(dot.center(), 3.2, color);
                    } else {
                        ui.painter().circle_stroke(dot.center(), 3.0, Stroke::new(1.3, MUTED_2));
                    }
                    if self.current.is_some() {
                        let view_track = self.mix.get(self.track).map(|t| t.name.clone()).unwrap_or_default();
                        ui.label(RichText::new(view_track).size(10.5).color(MUTED));
                    } else {
                        ui.label(RichText::new("就绪").size(10.5).color(MUTED_2));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (adot, _) = ui.allocate_exact_size(Vec2::new(10.0, 16.0), Sense::hover());
                        ui.painter().circle_filled(adot.center(), 3.0, if self.audio.running { GREEN } else { AMBER });
                        let color = if self.audio.running { MUTED } else { AMBER };
                        ui.label(RichText::new(&self.audio.status).size(10.5).color(color));
                    });
                });
            });
    }

    // ------------------------------------------------------------- settings + fx editor
    /// Settings window: the Facet physical-modeling switch lives here.
    /// Toggling it re-routes electric guitars between Facet+pedals and the
    /// SoundFont, and the mixer cards swap their timbre picker accordingly.
    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let mut open = true;
        let frame = Frame::NONE.fill(SURFACE_1).corner_radius(16).inner_margin(Margin::symmetric(18, 16));
        egui::Window::new("设置").open(&mut open).collapsible(false).resizable(false).frame(frame).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.label(bold("拟真音源", 14.0, TEXT));
            ui.add_space(2.0);
            ui.label(RichText::new("SONFORM Facet · Geoff's Guitar DI · WT-Duskboard").size(11.5).color(MUTED));
            ui.add_space(10.0);
            let mut changed = false;
            let mut on = self.prefs.app.facet_enabled;
            if toggle_chip(ui, "电吉他音源", &mut on, true) {
                self.prefs.app.facet_enabled = on;
                self.audio.set_facet_enabled(on);
                changed = true;
            }
            ui.add_space(10.0);
            // `flat_slider` is a 0..1 normalized control: map the real dB
            // and ms ranges to/from it (feeding raw dB/ms straight in was
            // the bug that dragged these settings to 0.0 dB and 1 ms).
            const GAIN_LO: f32 = -12.0;
            const GAIN_HI: f32 = 12.0;
            let mut gain_norm = ((self.prefs.app.facet_gain_db - GAIN_LO) / (GAIN_HI - GAIN_LO)).clamp(0.0, 1.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(RichText::new("Facet 增益").size(11.5).color(TEXT_SOFT));
                let sw = (ui.available_width() - 52.0).max(80.0);
                let resp = flat_slider(ui, &mut gain_norm, sw, 20.0, on, false);
                if resp.changed() {
                    let gain_db = (GAIN_LO + gain_norm * (GAIN_HI - GAIN_LO)).clamp(GAIN_LO, GAIN_HI);
                    self.prefs.app.facet_gain_db = gain_db;
                    self.audio.set_facet_params(db_to_linear(gain_db), self.prefs.app.facet_release_ms);
                    changed = true;
                }
                ui.label(mono(format!("{:+.1} dB", self.prefs.app.facet_gain_db), 10.5, MUTED));
            });
            ui.add_space(6.0);
            const RELEASE_MAX_MS: f32 = 400.0;
            let mut release_norm = (self.prefs.app.facet_release_ms / RELEASE_MAX_MS).clamp(0.0, 1.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(RichText::new("延音跟随").size(11.5).color(TEXT_SOFT));
                let sw = (ui.available_width() - 64.0).max(80.0);
                let resp = flat_slider(ui, &mut release_norm, sw, 20.0, on, false);
                if resp.changed() {
                    let release = (release_norm * RELEASE_MAX_MS).clamp(0.0, RELEASE_MAX_MS);
                    self.prefs.app.facet_release_ms = release;
                    self.audio.set_facet_params(db_to_linear(self.prefs.app.facet_gain_db), release);
                    changed = true;
                }
                ui.label(mono(format!("{:.0} ms", self.prefs.app.facet_release_ms), 10.5, MUTED));
            });
            ui.label(RichText::new("增益是进入效果链前的输入电平（推高会让过载更饱和）；音量请用混音卡片推子。").size(11.0).color(MUTED_2));
            ui.label(RichText::new("延音跟随 = 音符松开后 Facet 总线的淡出时长；0 = 引擎自然衰减。").size(11.0).color(MUTED_2));
            ui.add_space(8.0);
            if soft_button(ui, "恢复默认（+6 dB / 90 ms）", Vec2::new(196.0, 26.0), 11.5, true).clicked() {
                self.prefs.app.facet_gain_db = 6.0;
                self.prefs.app.facet_release_ms = 90.0;
                self.audio.set_facet_params(db_to_linear(6.0), 90.0);
                changed = true;
            }
            if changed {
                self.prefs_dirty_at = Some(std::time::Instant::now());
            }
        });
        if !open {
            self.settings_open = false;
        }
    }


    // ------------------------------------------------------------- floating dialogs
    pub(crate) fn popup(&mut self, ctx: &egui::Context) {
        self.settings_window(ctx);
        self.fx_editor_window(ctx);
        self.preset_window(ctx);
        if self.about {
            let mut open = true;
            let frame = Frame::NONE.fill(SURFACE_1).corner_radius(16).inner_margin(Margin::symmetric(18, 16));
            egui::Window::new("关于 GP Studio").open(&mut open).collapsible(false).resizable(false).frame(frame).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.set_width(430.0);
                let (mark, _) = ui.allocate_exact_size(Vec2::new(38.0, 38.0), Sense::hover());
                ui.painter().rect_filled(mark, 11.0, ACCENT);
                let g = ui.painter().layout_no_wrap("GP".to_owned(), bold_font(15.0), ACCENT_DARK);
                ui.painter().galley((mark.center() - g.size() * 0.5).round(), g, ACCENT_DARK);
                ui.add_space(4.0);
                ui.label(bold("GP Studio", 19.0, TEXT));
                ui.label(RichText::new(format!("v{}", env!("CARGO_PKG_VERSION"))).size(12.0).color(MUTED));
                ui.add_space(12.0);
                ui.label(RichText::new("Rust · eframe/egui · SONFORM Facet · WT-Duskboard Pedal Pack · RustySynth · GeneralUser GS · cpal").size(12.0).color(TEXT_SOFT));
                ui.hyperlink_to("Geoff's Guitar DI · Geoffrey Waggott · CC BY 4.0", "https://github.com/gwaggott/geoffs-guitar-di");
                ui.add_space(8.0);
                ui.label(RichText::new("GNU AGPL-3.0-only · © 2026 HyperF004").size(11.0).color(MUTED_2));
            });
            if !open {
                self.about = false;
            }
        }
        if let Some(err) = self.error.clone() {
            let mut open = true;
            let frame = Frame::NONE.fill(SURFACE_1).corner_radius(16).inner_margin(Margin::symmetric(18, 16));
            egui::Window::new("打开失败").open(&mut open).collapsible(false).resizable(false).frame(frame).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.set_width(430.0);
                ui.label(RichText::new(err).size(12.0).color(TEXT_SOFT));
                ui.add_space(12.0);
                if soft_button(ui, "返回", Vec2::new(84.0, 32.0), 12.5, true).clicked() {
                    self.error = None;
                }
            });
            if !open {
                self.error = None;
            }
        }
        if self.plugins.report_open {
            let mut open = true;
            if let Some(report) = &self.plugins.report {
                let frame = Frame::NONE.fill(SURFACE_1).corner_radius(16).inner_margin(Margin::symmetric(18, 16));
                egui::Window::new(report.title.as_str()).open(&mut open).collapsible(false).resizable(true).frame(frame).default_width(460.0).show(ctx, |ui| {
                    ui.label(RichText::new(&report.subtitle).size(11.5).color(MUTED));
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical().id_salt("plugin-report").auto_shrink([false, true]).max_height(420.0).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        for (heading, lines) in &report.sections {
                            ui.label(bold(heading, 13.0, ACCENT));
                            ui.add_space(2.0);
                            for line in lines {
                                ui.label(RichText::new(line).size(12.0).color(TEXT_SOFT));
                            }
                            ui.add_space(9.0);
                        }
                    });
                });
            }
            if !open {
                self.plugins.report_open = false;
            }
        }
    }
}

fn welcome_feature(ui: &mut egui::Ui, width: f32, icon: Icon, title: &str) {
    Frame::NONE
        .fill(SURFACE_1)
        .corner_radius(14)
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(width - 24.0);
            ui.vertical(|ui| {
                ui.set_width(width - 24.0);
                let (tile, _) = ui.allocate_exact_size(Vec2::new(26.0, 26.0), Sense::hover());
                ui.painter().rect_filled(tile, 7.0, ACCENT_SOFT);
                paint_icon(ui.painter(), tile.center(), 16.0, icon, ACCENT, 1.7);
                ui.add_space(6.0);
                ui.label(bold(title, 13.5, TEXT));
            });
        });
}

fn recent_row(ui: &mut egui::Ui, width: f32, title: &str, artist: &str, bars: usize, format: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 50.0), Sense::click());
    let hovered = resp.hovered();
    let fill = if hovered { SURFACE_3 } else { SURFACE_1 };
    ui.painter().rect_filled(rect, 12.0, fill);
    let badge = Rect::from_center_size(Pos2::new(rect.left() + 35.0, rect.center().y), Vec2::new(46.0, 24.0));
    ui.painter().rect_filled(badge, 6.0, ACCENT_SOFT);
    let bg = ui.painter().layout_no_wrap(format.to_uppercase(), bold_font(9.5), ACCENT);
    ui.painter().galley((badge.center() - bg.size() * 0.5).round(), bg, ACCENT);
    let right = ui.painter().layout_no_wrap("打开  ›".to_owned(), FontId::new(11.5, FontFamily::Proportional), if hovered { ACCENT } else { MUTED });
    let rw = right.size().x;
    let rh = right.size().y;
    let tx = rect.left() + 70.0;
    let text_w = (rect.right() - rw - 34.0 - tx).max(80.0);
    let title_galley = fit_galley(ui.painter(), title, bold_font(13.5), if hovered { TEXT } else { TEXT_SOFT }, text_w);
    ui.painter().galley(Pos2::new(tx, rect.top() + 7.0), title_galley, if hovered { TEXT } else { TEXT_SOFT });
    let mut meta = String::new();
    if !artist.trim().is_empty() {
        meta.push_str(artist.trim());
        meta.push_str("  ·  ");
    }
    meta.push_str(&format!("{bars} 小节"));
    let mg = fit_galley(ui.painter(), &meta, FontId::new(11.0, FontFamily::Proportional), MUTED_2, text_w);
    ui.painter().galley(Pos2::new(tx, rect.bottom() - mg.size().y - 7.0), mg, MUTED_2);
    ui.painter().galley(Pos2::new(rect.right() - rw - 14.0, rect.center().y - rh * 0.5), right, if hovered { ACCENT } else { MUTED });
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stop(t: f64, page: usize, x: f64, x_end: f64, top: f64, bottom: f64) -> Stop {
        Stop {
            t_sec: t,
            dur_sec: 0.5,
            mb: page + 1,
            beat: 0,
            pass: 1,
            page,
            system: page,
            x_mm: x,
            x_end_mm: x_end,
            center: false,
            y_top_mm: top,
            y_bottom_mm: bottom,
            rest: false,
            pitches: Vec::new(),
        }
    }

    fn timeline(stops: Vec<Stop>) -> Timeline {
        Timeline {
            tempo: Vec::new(),
            bpm_base: 120.0,
            stops,
            bars: Vec::new(),
            order: Vec::new(),
            master_bars: 2,
            playback: gp_render::Playback::default(),
            total_sec: 2.0,
            notes: Vec::new(),
        }
    }

    #[test]
    fn simultaneous_tracks_each_keep_their_own_cursor_position() {
        let lead = timeline(vec![
            stop(0.0, 0, 30.0, 34.0, 9.6, 20.85),
            stop(1.0, 1, 12.0, 15.0, 9.6, 20.85),
        ]);
        let rhythm = timeline(vec![
            stop(0.0, 0, 32.0, 36.0, 9.6, 20.85),
            stop(0.5, 0, 58.0, 62.0, 9.6, 20.85),
            stop(1.0, 0, 82.0, 86.0, 9.6, 20.85),
        ]);

        let a = stop_at_time(&lead, 0.6).expect("lead cursor");
        let b = stop_at_time(&rhythm, 0.6).expect("rhythm cursor");
        assert_eq!((a.page, a.x_mm), (0, 30.0));
        assert_eq!((b.page, b.x_mm), (0, 58.0));
        assert_ne!(a.x_mm, b.x_mm, "different rhythms must show different playhead x positions");

        // On the next row only rhythm has reached its next engraved system.
        assert_eq!(stop_at_time(&lead, 1.1).unwrap().page, 1);
        assert_eq!(stop_at_time(&rhythm, 1.1).unwrap().page, 0);
    }

    #[test]
    fn stacked_group_line_bridges_first_top_line_to_last_bottom_line() {
        let acoustic = timeline(vec![
            stop(0.0, 0, 30.0, 34.0, 9.6, 20.85),
            stop(1.0, 1, 30.0, 34.0, 9.6, 20.85),
        ]);
        let piano = timeline(vec![
            // Treble + bass grand staff: its cursor spans both staves.
            stop(0.0, 0, 40.0, 44.0, 9.6, 43.1),
            stop(1.0, 1, 40.0, 44.0, 9.6, 43.1),
        ]);
        let bass = timeline(vec![
            // Four-string TAB: fewer lines, so its real ink ends higher.
            stop(0.0, 0, 50.0, 54.0, 9.6, 16.35),
            stop(1.0, 1, 50.0, 54.0, 9.6, 16.35),
        ]);
        let owned: Vec<Vec<Option<(f64, f64)>>> = [&acoustic, &piano, &bass].iter().map(|tl| staff_spans_by_row(tl, 2)).collect();
        let spans: Vec<&Vec<Option<(f64, f64)>>> = owned.iter().collect();

        assert_eq!(stacked_staff_span(&[0, 2], &spans, 0), Some(StackedSpan { top_strip: 0, top_mm: 9.6, bottom_strip: 1, bottom_mm: 16.35 }));
        assert_eq!(owned[1][0], Some((9.6, 43.1)));

        // Changing which parts are stacked changes both ends of the group line.
        assert_eq!(stacked_staff_span(&[2, 1], &spans, 0), Some(StackedSpan { top_strip: 0, top_mm: 9.6, bottom_strip: 1, bottom_mm: 43.1 }));
        assert_eq!(stacked_staff_span(&[0, 1], &spans, 1), Some(StackedSpan { top_strip: 0, top_mm: 9.6, bottom_strip: 1, bottom_mm: 43.1 }));
        assert_eq!(stacked_staff_span(&[0, 2], &spans, 2), None);
    }
}
