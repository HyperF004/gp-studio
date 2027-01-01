//! Score stage, playback dock and categorized settings.

pub(crate) mod dock;
use eframe::egui::{self, Align, Align2, Color32, FontFamily, FontId, Frame, Layout, Margin, Pos2, Rect, Response, RichText, Sense, Stroke, Vec2};
use gp_render::timeline::{Stop, Timeline};

mod fx;
mod cabinet_panel;
use crate::ui_theme::studio::*;
use crate::ui_widgets::*;
use crate::{db_to_linear, GpStudio, PreparedView, StrumMode};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WorkspaceTab {
    Practice,
    Score,
    Tone,
    Library,
    Mixer,
    Input,
    Plugins,
    Mcp,
}

const SETTINGS: &[(WorkspaceTab, &str)] = &[
    (WorkspaceTab::Practice, "播放与练习"),
    (WorkspaceTab::Score, "谱面显示"),
    (WorkspaceTab::Mixer, "音轨与混音"),
    (WorkspaceTab::Tone, "音源与音色"),
    (WorkspaceTab::Input, "LINE-IN 输入"),
    (WorkspaceTab::Plugins, "插件"),
    (WorkspaceTab::Mcp, "智能体 MCP"),
];

/// Pure-UI state for the shell. Never touches audio state directly: panels set
/// these flags and the frame-end reconciliation applies them through the
/// existing mixer / reload / transport methods.
pub struct ShellState {
    pub editor: crate::editor::Editor,
    pub board_preview: Option<crate::audio::BoardPreview>,
    pub tab: WorkspaceTab,
    resize_origin: f32,
    pub(crate) track_popup: Option<usize>,
    pub(crate) track_name: String,
    pub(crate) meters: dock::Meters,
    pub linein_open: bool,
    pub route_error: Option<String>,
    pub reload: bool,
    pub reset_mix: bool,
    pub live_mix: bool,
    pub switch_track: Option<usize>,
    pub(crate) metro_rect: Option<Rect>,
    pub(crate) settings_rect: Option<Rect>,
    pub(crate) metro_volume_open: bool,
    pub(crate) metro_vol_track: Option<Rect>,
    pub(crate) metro_vol_rect: Option<Rect>,
    pub(crate) speed_rect: Option<Rect>,
    pub(crate) speed_popup_open: bool,
    pub(crate) speed_gauge_rect: Option<Rect>,
    pub(crate) speed_popup_rect: Option<Rect>,
}

impl ShellState {
    pub fn reset_dock(&mut self) {
        self.track_popup = None;
        self.board_preview = None;
        self.meters = Default::default();
    }
}

impl Default for ShellState {
    fn default() -> Self {
        Self {
            tab: WorkspaceTab::Practice,
            editor: Default::default(),
            board_preview: None,
            resize_origin: 0.,
            track_popup: None,
            track_name: String::new(),
            meters: Default::default(),
            linein_open: false,
            route_error: None,
            reload: false,
            reset_mix: false,
            live_mix: false,
            switch_track: None,
            metro_rect: None,
            settings_rect: None,
            metro_volume_open: false,
            metro_vol_track: None,
            metro_vol_rect: None,
            speed_rect: None,
            speed_popup_open: false,
            speed_gauge_rect: None,
            speed_popup_rect: None,
        }
    }
}

fn bold_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FAMILY_BOLD.into()))
}

fn divider_vertical(ui: &mut egui::Ui, height: f32) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(1.0, height), Sense::hover());
    ui.painter().rect_filled(r, 0.0, TRANSPORT_RAIL);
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
    toggle_letter(ui, label, on, active_fill, MUTED_2)
}

pub(crate) fn toggle_letter(ui: &mut egui::Ui, label: &str, on: bool, active_fill: Color32, idle: Color32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(28.0, 28.0), Sense::click());
    let hovered = resp.hovered();
    let fg = if on { active_fill } else if hovered { Color32::WHITE } else { idle };
    if hovered {
        ui.painter().rect_filled(rect.shrink(1.), 4., SURFACE_3);
    }
    if on {
        let y = rect.bottom() - 3.;
        ui.painter().hline(rect.left()+7.0..=rect.right()-7., y, Stroke::new(2., active_fill));
    }
    let galley = ui.painter().layout_no_wrap(label.to_owned(), bold_font(11.0), fg);
    ui.painter().galley((rect.center() - galley.size() * 0.5).round(), galley, fg);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

mod transport;
use transport::{play_button, timeline_bar};

/// Flat transport-bar icon button: ink glyph, copper when active, soft hover disc.
fn transport_icon_button(ui: &mut egui::Ui, icon: Icon, active: bool, enabled: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(32.0, 32.0), if enabled { Sense::click() } else { Sense::hover() });
    let hovered = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();
    let center = rect.center();
    let fg = if !enabled { TRANSPORT_RAIL } else if active || pressed { TRANSPORT_ACCENT } else { TRANSPORT_FG };
    if hovered {
        ui.painter().circle_filled(center, 15.5, Color32::from_white_alpha(if active { 60 } else { 36 }));
    }
    paint_icon(ui.painter(), center, if icon == Icon::Input { 21.0 } else { 17.0 }, icon, fg, 1.9);
    if active {
        ui.painter().hline(rect.left() + 7.0..=rect.right() - 7.0, rect.bottom() - 3.0, Stroke::new(2.0, TRANSPORT_ACCENT));
    }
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
fn paint_playhead(painter: &egui::Painter, stop: &Stop, strip_top: f32, paper_x: f32, paper_w: f32, total_width_mm: f64, scale: f32) {
    use crate::ui_theme::studio::PLAYHEAD;
    let sx = if stop.center { (stop.x_mm + stop.x_end_mm) * 0.5 } else { stop.x_mm };
    let x = paper_x + (sx as f32 / total_width_mm as f32) * paper_w;
    let x1 = paper_x + (stop.x_mm as f32 / total_width_mm as f32) * paper_w;
    let x2 = paper_x + (stop.x_end_mm as f32 / total_width_mm as f32) * paper_w;
    let y1 = strip_top + stop.y_top_mm as f32 * scale;
    let y2 = strip_top + stop.y_bottom_mm as f32 * scale;
    painter.rect_filled(Rect::from_min_max(Pos2::new(x1, y1), Pos2::new(x2.max(x1 + 2.0), y2)), 2.0, Color32::from_rgba_unmultiplied(77, 163, 255, 36));
    painter.line_segment([Pos2::new(x, y1), Pos2::new(x, y2)], Stroke::new(2.0, PLAYHEAD));
    painter.circle_filled(Pos2::new(x, y1), 3.2, PLAYHEAD);
}

/// Keep part numbers from the name, independent of the track's position in the mixer.
fn part_label(name: &str) -> String {
    let name = name.trim();
    let part = name.trim_end_matches(|c: char| c.is_ascii_digit());
    let number = &name[part.len()..];
    let part = part.trim_end();
    let short = match part.to_ascii_lowercase().as_str() {
        "ele. guitar" | "electric guitar" | "电吉他" => "E.Gt.",
        "acoustic guitar" | "木吉他" | "原声吉他" => "A.Gt.",
        "lead guitar" | "主音吉他" => "Ld.Gt.",
        "rhythm guitar" | "节奏吉他" => "Rh.Gt.",
        "guitar" | "吉他" => "Gt.",
        "ele. bass" | "electric bass" | "电贝斯" => "E.B.",
        "bass" | "贝斯" => "Bs.",
        "drum kit" | "drums" | "架子鼓" => "Dr.",
        "piano" | "钢琴" => "Pno.",
        "vocal" | "vocals" | "人声" => "Vox",
        _ => part,
    };
    let mut label = if short.chars().count() > 7 && short.split_whitespace().count() > 1 {
        short.split_whitespace().filter_map(|w| w.chars().next()).take(6).collect::<String>()
    } else {
        short.chars().take(if short.is_ascii() { 7 } else { 4 }).collect()
    };
    if !number.is_empty() {
        if !label.is_empty() { label.push(' '); }
        label.push_str(number);
    }
    label
}

/// In a stacked multi-track card, one closing barline runs down the left of
/// the whole group. Individual rows already end at their own staff lines; this
/// bridge fills the spaces between them so the system reads as one closed block.
fn paint_group_spine(painter: &egui::Painter, span: StackedSpan, block_top: f32, offsets: &[f32], paper_x: f32, paper_w: f32, total_width_mm: f64) {
    let x1 = paper_x + (crate::view::MARGIN_X_MM as f32 / total_width_mm as f32) * paper_w;
    let x2 = paper_x + ((crate::view::MARGIN_X_MM + gp_render::BARLINE_W_MM) as f32 / total_width_mm as f32) * paper_w;
    let y1 = block_top + offsets[span.top_strip] + span.top_mm as f32 * paper_w / total_width_mm as f32;
    let y2 = block_top + offsets[span.bottom_strip] + span.bottom_mm as f32 * paper_w / total_width_mm as f32;
    painter.rect_filled(Rect::from_min_max(Pos2::new(x1, y1), Pos2::new(x2, y2)), 0.0, Color32::BLACK);
}

/// Compact speedometer trigger in the transport bar: a mini dial and the
/// current percentage. Clicking only opens the large gauge popup; the speed
/// itself is adjusted inside the popup.
fn speed_trigger(ui: &mut egui::Ui, speed: f32, open: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(92.0, 32.0), Sense::click());
    let hovered = resp.hovered();
    let hot = open || hovered;
    let fg = if hot { ACCENT_HOVER } else { TRANSPORT_FG };
    if hot {
        ui.painter().rect_filled(rect, 4.0, Color32::from_white_alpha(if open { 24 } else { 16 }));
    }
    let c = Pos2::new(rect.left() + 17.0, rect.center().y + 5.0);
    let p = ui.painter();
    let mut arc = Vec::with_capacity(17);
    for k in 0..=16 {
        arc.push(c + Vec2::angled(std::f32::consts::PI * (1.0 + k as f32 / 16.0)) * 9.0);
    }
    p.add(egui::Shape::line(arc, Stroke::new(1.5, fg)));
    let t = ((speed * 100.0 - 30.0) / 140.0).clamp(0.0, 1.0);
    let d = Vec2::angled(std::f32::consts::PI * (1.0 + t));
    p.line_segment([c, c + d * 6.6], Stroke::new(1.9, ACCENT));
    p.circle_filled(c, 1.9, ACCENT);
    p.text(
        Pos2::new(rect.left() + 34.0, rect.center().y),
        Align2::LEFT_CENTER,
        format!("{:.0}%", speed * 100.0),
        FontId::monospace(12.5),
        fg,
    );
    let ax = rect.right() - 9.0;
    let ay = rect.center().y;
    p.add(egui::Shape::convex_polygon(
        vec![Pos2::new(ax - 3.2, ay + 2.0), Pos2::new(ax + 3.2, ay + 2.0), Pos2::new(ax, ay - 2.2)],
        fg,
        Stroke::NONE,
    ));
    resp.on_hover_text(format!("播放速度 {:.0}% · 点击打开速度计", speed * 100.0))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Large flat speedometer for the popup. The scale is an arithmetic series
/// centred on 100% (30%–170% in 10% steps); sliding the pointer across the arc
/// snaps to the nearest tick, so playback never runs at a free speed.
fn speed_dial(ui: &mut egui::Ui, speed: &mut f32) -> Response {
    const MIN: i32 = 30;
    const MAX: i32 = 170;
    const STEP: i32 = 10;
    const PI: f32 = std::f32::consts::PI;
    const RADIUS: f32 = 78.0;
    let count = ((MAX - MIN) / STEP + 1) as usize;
    let center_idx = ((100 - MIN) / STEP) as usize;
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(212.0, 124.0), Sense::click_and_drag());
    let c = Pos2::new(rect.center().x, rect.bottom() - 16.0);
    let angle = |i: usize| PI * (1.0 + i as f32 / (count - 1) as f32);
    let pointer_idx = |pos: Pos2| -> Option<usize> {
        let v = pos - c;
        if v.length() < 5.0 {
            return None;
        }
        let a = (-v.y).atan2(v.x); // pi = left end, pi/2 = top, 0 = right end
        // Below the hub (negative y-up angle) clamp to the nearer end instead
        // of letting the angle wrap back to 0%.
        let t = if a < 0.0 {
            if v.x >= 0.0 { 1.0 } else { 0.0 }
        } else {
            ((PI - a) / PI).clamp(0.0, 1.0)
        };
        Some((t * (count - 1) as f32).round() as usize)
    };
    let pct = (*speed * 100.0).round() as i32;
    let mut idx = (((pct - MIN) + STEP / 2) / STEP).clamp(0, count as i32 - 1) as usize;
    let mut chosen = idx;
    if resp.is_pointer_button_down_on() {
        if let Some(pos) = resp.interact_pointer_pos() {
            if let Some(i) = pointer_idx(pos) {
                chosen = i;
            }
        }
    }
    if resp.double_clicked() {
        chosen = center_idx;
    }
    let wheel = if resp.hovered() { ui.input(|i| i.smooth_scroll_delta.y) } else { 0.0 };
    if wheel.abs() > 0.5 {
        chosen = (idx as i32 - if wheel > 0.0 { 1 } else { -1 }).clamp(0, count as i32 - 1) as usize;
    }
    let snapped = (MIN + chosen as i32 * STEP) as f32 / 100.0;
    if (snapped - *speed).abs() > 1e-4 {
        *speed = snapped;
        resp.mark_changed();
        idx = chosen;
    }
    let hover_idx = if resp.hovered() && !resp.is_pointer_button_down_on() {
        resp.hover_pos().and_then(pointer_idx)
    } else {
        None
    };
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let mut arc = Vec::with_capacity(41);
        for k in 0..=40 {
            arc.push(c + Vec2::angled(PI * (1.0 + k as f32 / 40.0)) * RADIUS);
        }
        p.add(egui::Shape::line(arc, Stroke::new(2.0, Color32::from_gray(118))));
        for i in 0..count {
            let d = Vec2::angled(angle(i));
            let labelled = [0, 2, 4, 7, 10, 12, 14].contains(&i);
            let len = if labelled { 12.0 } else { 6.0 };
            let ink = if i == idx {
                ACCENT
            } else if hover_idx == Some(i) {
                ACCENT_HOVER
            } else if labelled {
                TRANSPORT_FG
            } else {
                Color32::from_gray(118)
            };
            let w = if i == idx { 3.2 } else if labelled { 2.0 } else { 1.2 };
            p.line_segment([c + d * (RADIUS - 2.0), c + d * (RADIUS - 2.0 - len)], Stroke::new(w, ink));
            if labelled {
                p.text(
                    c + d * (RADIUS + 15.0),
                    Align2::CENTER_CENTER,
                    (MIN + i as i32 * STEP).to_string(),
                    FontId::monospace(10.5),
                    if i == center_idx { ACCENT_HOVER } else { MUTED },
                );
            }
        }
        let d = Vec2::angled(angle(idx));
        p.line_segment([c, c + d * (RADIUS - 16.0)], Stroke::new(3.0, ACCENT));
        p.circle_filled(c, 5.0, ACCENT);
    }
    resp.on_hover_text(format!(
        "播放速度 {:.0}% · {MIN}%–{MAX}% 每档 {STEP}% · 点击或拖动刻度滑动调节 · 滚轮微调 · 双击回到 100%",
        *speed * 100.0
    ))
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

impl GpStudio {
    /// Paint the whole application for one frame. Called from eframe::App::ui.
    pub fn shell_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        workspace_style(ui);
        self.edit_panel(ui);
        self.transport_panel(ui);
        if self.shell.linein_open {
            self.linein_sidebar(ui);
        }
        self.settings_window(&ctx);
        self.new_track_dialog(&ctx);
        let background = if self.current.is_some() || self.shell.editor.chart_visible() { Color32::WHITE } else { STAGE };
        egui::CentralPanel::default().frame(Frame::NONE.fill(background).inner_margin(Margin::same(0))).show(ui, |ui| {
            if self.shell.editor.chart_visible(){self.shell.editor.preview(ui)} else {self.stage(ui);}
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


    fn transport_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.shell.metro_rect = None;
        self.shell.speed_rect = None;
        egui::Panel::bottom("playback-dock")
            .frame(Frame::NONE.fill(TRACK_DOCK))
            .show(ui, |ui| {
                if self.current.is_some() {
                    Frame::NONE.inner_margin(Margin::symmetric(18, 0)).show(ui, |ui| {
                        let height = self.mixer_splitter(ui);
                        self.meter_panel(ui, height);
                    });
                }
                Frame::NONE.fill(if self.current.is_some() { Color32::from_gray(25) } else { TRANSPORT_BG }).inner_margin(Margin::symmetric(18, 8)).show(ui, |ui| {
                    transport_style(ui);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.;
                        if self.recorder.active() {
                            let t = self.recorder.seconds;
                            let stop = RichText::new(format!("■  REC {:02}:{:02}", t / 60, t % 60)).monospace().color(RED);
                            if ui.button(stop).on_hover_text("停止录音并保存 WAV").clicked() {
                                self.recorder.stop();
                            }
                        } else if self.recorder.failed {
                            if ui.button(RichText::new("录音异常").color(RED)).on_hover_text(&self.recorder.message).clicked() {
                                self.shell.tab = WorkspaceTab::Input;
                                self.settings_open = true;
                                self.recorder.failed = false;
                            }
                        }
                        if self.current.is_some() {
                            if play_button(ui, self.playing)
                                .on_hover_text("播放 / 暂停   Space")
                                .clicked()
                            {
                                if self.playing {
                                    self.pause();
                                } else {
                                    self.play();
                                }
                            }
                            let total = self.total();
                            let timeline = &self.current.as_ref().unwrap().timeline;
                            let width = (ui.available_width() - 424.).max(180.);
                            if let Some(pos) = timeline_bar(ui, self.pos, timeline, width) {
                                self.seek_to(pos);
                            }
                            ui.label(mono(crate::fmt_time(total), 12., TRANSPORT_FG));
                            tool_divider(ui);
                            let metro = transport_icon_button(ui, Icon::Metronome, self.metro, true)
                                .on_hover_text(format!(
                                    "节拍器 · {} · 音量 {:.0}% · 右键调节",
                                    if self.metro { "开" } else { "关" },
                                    self.prefs.app.metro_volume * 100.
                                ));
                            self.shell.metro_rect = Some(metro.rect);
                            if metro.clicked() {
                                self.shell.metro_volume_open = false;
                                self.metro = !self.metro;
                                self.audio.set_click_level(self.metro, self.prefs.app.metro_volume);
                            }
                            if metro.secondary_clicked() {
                                self.shell.metro_volume_open = !self.shell.metro_volume_open;
                                self.shell.speed_popup_open = false;
                            }
                            let speed = speed_trigger(ui, self.speed, self.shell.speed_popup_open);
                            self.shell.speed_rect = Some(speed.rect);
                            if speed.clicked() {
                                self.shell.speed_popup_open = !self.shell.speed_popup_open;
                                self.shell.metro_volume_open = false;
                            }
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let settings = transport_icon_button(ui, Icon::Gear, false, true).on_hover_text("设置");
                            self.shell.settings_rect = Some(settings.rect);
                            let plug = transport_icon_button(ui, Icon::Input, self.shell.linein_open, true)
                                .on_hover_text("LINE-IN · 监听、效果链与录音");
                            if self.audio.linein_is_running() {
                                ui.painter().circle_filled(plug.rect.right_top() + Vec2::new(-3., 4.), 2.5, METER_GREEN);
                            }
                            if plug.clicked() {
                                self.shell.linein_open = !self.shell.linein_open;
                                if self.shell.linein_open {self.shell.editor.open=false;}
                                self.shell.speed_popup_open = false;
                                self.shell.metro_volume_open = false;
                            }
                            let edit=transport_icon_button(ui,Icon::Pencil,self.shell.editor.open,true)
                                .on_hover_text(if self.current.is_some(){"编辑乐谱"}else{"台湾谱"});
                            if self.shell.editor.dirty(){ui.painter().circle_filled(edit.rect.right_top()+Vec2::new(-3.,4.),2.5,AMBER);}
                            if edit.clicked(){
                                self.toggle_editor();
                            }
                            if settings.clicked() {
                                self.settings_open = true;
                            }
                        });
                    });
                });
            });
        if self.current.is_some() && self.shell.metro_volume_open {
            if let Some(button) = self.shell.metro_rect {
                self.metro_volume_popup(&ctx, button);
            } else {
                self.shell.metro_volume_open = false;
            }
        } else {
            self.shell.metro_vol_track = None;
            self.shell.metro_vol_rect = None;
        }
        if self.current.is_some() && self.shell.speed_popup_open {
            if let Some(button) = self.shell.speed_rect {
                self.speed_popup(&ctx, button);
            } else {
                self.shell.speed_popup_open = false;
            }
        } else {
            self.shell.speed_gauge_rect = None;
            self.shell.speed_popup_rect = None;
        }
    }

    /// Large flat speedometer popup opened from the transport speed trigger.
    /// Slide along the arc (or scroll the wheel) to pick a 10% step.
    fn speed_popup(&mut self, ctx: &egui::Context, button: Rect) {
        let screen = ctx.content_rect();
        let half_w = 128.0;
        let x = button.center().x.clamp(screen.left() + half_w, (screen.right() - half_w).max(screen.left() + half_w));
        let anchor = Pos2::new(x, button.top() - 6.0);
        let mut changed = false;
        let area = egui::Area::new(egui::Id::new("gp-speed-gauge"))
            .order(egui::Order::Foreground)
            .pivot(Align2::CENTER_BOTTOM)
            .fixed_pos(anchor)
            .show(ctx, |ui| {
                Frame::NONE
                    .fill(Color32::from_rgb(46, 46, 46))
                    .stroke(Stroke::new(1.0, LINE_STRONG))
                    .corner_radius(4)
                    .inner_margin(Margin::symmetric(14, 12))
                    .show(ui, |ui| {
                        ui.set_width(212.);
                        ui.vertical_centered(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.;
                            ui.label(mono(format!("{:.0}%", self.speed * 100.0), 21.0, TEXT));
                            let dial = speed_dial(ui, &mut self.speed);
                            changed = dial.changed();
                            self.shell.speed_gauge_rect = Some(dial.rect);
                        });
                    });
            });
        let popup = area.response.rect;
        self.shell.speed_popup_rect = Some(popup);
        if changed {
            self.reset_scheduling();
        }
        let (clicked_outside, esc) = ctx.input(|i| {
            let outside = i.pointer.any_click()
                && i.pointer.interact_pos().is_some_and(|p| !popup.contains(p) && !button.contains(p));
            (outside, i.key_pressed(egui::Key::Escape))
        });
        if clicked_outside || esc {
            self.shell.speed_popup_open = false;
        }
    }

    /// Flat pillar popup for the metronome click level: a vertical column whose
    /// azure fill rises from the bottom. Drag, click or wheel vertically.
    fn metro_volume_popup(&mut self, ctx: &egui::Context, button: Rect) {
        let anchor = Pos2::new(button.center().x, button.top() - 6.0);
        let mut changed = false;
        let area = egui::Area::new(egui::Id::new("gp-metro-volume"))
            .order(egui::Order::Foreground)
            .pivot(Align2::CENTER_BOTTOM)
            .fixed_pos(anchor)
            .show(ctx, |ui| {
                Frame::NONE
                    .fill(Color32::from_rgb(46, 46, 46))
                    .stroke(Stroke::new(1.0, LINE_STRONG))
                    .corner_radius(4)
                    .inner_margin(Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.set_width(58.);
                        ui.vertical_centered(|ui| {
                            ui.spacing_mut().item_spacing.y = 6.;
                            let mut level = self.prefs.app.metro_volume.clamp(0.0, 1.0);
                            ui.label(mono(format!("{:.0}%", level * 100.0), 12.0, TEXT));
                            let (rect, resp) = ui.allocate_exact_size(Vec2::new(24.0, 96.0), Sense::click_and_drag());
                            let track = Rect::from_center_size(Pos2::new(rect.center().x - 2.0, rect.center().y), Vec2::new(14.0, 92.0));
                            if resp.is_pointer_button_down_on() {
                                if let Some(pos) = resp.interact_pointer_pos() {
                                    level = ((track.bottom() - pos.y) / track.height()).clamp(0.0, 1.0);
                                }
                            } else if resp.hovered() {
                                let wheel = ui.input(|i| i.smooth_scroll_delta.y);
                                if wheel.abs() > 0.01 {
                                    level = (level + wheel * 0.0025).clamp(0.0, 1.0);
                                }
                            }
                            if (level - self.prefs.app.metro_volume).abs() > 1e-4 {
                                self.prefs.app.metro_volume = level;
                                changed = true;
                            }
                            let p = ui.painter();
                            // Recessed column with a flat azure fill rising from the base.
                            p.rect_filled(track, 2.0, Color32::from_rgb(24, 24, 24));
                            p.rect_stroke(track, 2.0, Stroke::new(1.0, Color32::from_rgb(58, 58, 58)), egui::StrokeKind::Inside);
                            if level > 0.0 {
                                let top = track.bottom() - track.height() * level;
                                let fill = Rect::from_min_max(Pos2::new(track.left() + 1.0, top), Pos2::new(track.right() - 1.0, track.bottom() - 1.0));
                                if fill.height() >= 1.0 {
                                    p.rect_filled(fill, 1.0, ACCENT);
                                }
                                p.hline(track.left()..=track.right(), top + 0.5, Stroke::new(2.0, ACCENT_HOVER));
                            }
                            for i in 0..=4 {
                                let y = track.bottom() - track.height() * (i as f32 / 4.0);
                                let len = if i % 2 == 0 { 5.0 } else { 3.0 };
                                p.hline(track.right() + 3.0..=track.right() + 3.0 + len, y, Stroke::new(1.0, MUTED_2));
                            }
                            if resp.hovered() || resp.dragged() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
                            }
                            self.shell.metro_vol_track = Some(track);
                            ui.add_space(2.0);
                            ui.label(RichText::new("节拍器音量").size(10.5).color(MUTED));
                        });
                    });
            });
        let popup = area.response.rect;
        self.shell.metro_vol_rect = Some(popup);
        if changed {
            self.audio.set_click_level(self.metro, self.prefs.app.metro_volume);
            self.prefs_dirty_at = Some(std::time::Instant::now());
        }
        let (clicked_outside, esc) = ctx.input(|i| {
            let outside = i.pointer.any_click()
                && i.pointer.interact_pos().is_some_and(|p| !popup.contains(p) && !button.contains(p));
            (outside, i.key_pressed(egui::Key::Escape))
        });
        if clicked_outside || esc {
            self.shell.metro_volume_open = false;
        }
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
                self.mix.iter().map(crate::MixTrack::display_staff).collect::<Vec<_>>(),
                focus,
                raw_w.to_bits(),
                self.zoom.to_bits(),
                dpr.to_bits(),
            );
            use gp_render::chords::Mode;
            let chords = if !self.prefs.app.show_chords { Mode::Off }
                else if self.prefs.app.recognize_chords { Mode::Recognize }
                else { Mode::Written };
            let diagrams = self.prefs.app.chord_diagrams && chords != Mode::Off;
            let hit = self
                .plan_cache
                .as_ref()
                .filter(|(k, p)| *k == cache_key && p.key.chords == chords && p.key.diagrams == diagrams)
                .map(|(_, p)| p.clone());
            match hit {
                Some(cached) => cached,
                None => {
                    let mut fresh = crate::view::plan_layout(&doc.layout, &doc.score_model, self.voice, &cache_key.2, raw_w, self.zoom, dpr, focus);
                    fresh.key.chords = chords;
                    fresh.key.diagrams = diagrams;
                    self.plan_cache = Some((cache_key, fresh.clone()));
                    fresh
                }
            }
        };

        // Every changed zoom/width produces a live active-track layout job
        // immediately. The worker finishes the frame it started (never starved
        // by a newer wheel tick), then coalesces queued ticks to the newest.
        if self.requested_layout.as_ref() != Some(&plan.key) {
            self.requested_layout = Some(plan.key.clone());
            // Retire any obsolete full prefetch, then publish a live frame at the
            // new layout without waiting for a gesture timeout.
            self.retire_building();
            self.render.cancel_current();
            self.submit_live_frame(&ctx, &plan);
            self.layout_changed_at = Some(std::time::Instant::now());
            ctx.request_repaint_after(crate::view::RENDER_DEBOUNCE);
        }
        let requested_is_plan = self.requested_layout.as_ref() == Some(&plan.key);
        let have_final = self.building.as_ref().is_some_and(|b| b.key == plan.key)
            || self.prepared.as_ref().is_some_and(|p| p.key == plan.key && !p.is_live);
        let debounce_over = self.layout_changed_at.map(|t| t.elapsed() >= crate::view::RENDER_DEBOUNCE).unwrap_or(true);
        if requested_is_plan && !have_final && !debounce_over {
            if let Some(changed) = self.layout_changed_at {
                ctx.request_repaint_after(crate::view::RENDER_DEBOUNCE.saturating_sub(changed.elapsed()));
            }
        }
        if requested_is_plan && !have_final && debounce_over {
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
                slices: plan.slices.clone(),
                weights: plan.weights.clone(),
                width_px: plan.width_px,
                total_width_mm: plan.total_width_mm,
                paper_width_pt: plan.paper_width_pt,
                height_mm: plan.height_mm,
                key: plan.key.clone(),
                live: false,
            };
            let id = self.render.submit(req);
            // A discrete focus change can replace a still-running prefetch; its
            // already uploaded rows must also leave through the paced retire queue.
            self.retire_building();
            self.building = Some(PreparedView {
                id,
                is_live: false,
                key: plan.key.clone(),
                paper_width_pt: plan.paper_width_pt,
                total_width_mm: plan.total_width_mm,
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
                ui.label(bold(if error.is_some() { "排版失败" } else { "正在排版" }, 17.0, Color32::BLACK));
                if let Some(error) = error {
                    ui.add_space(4.0);
                    ui.label(RichText::new(error).size(12.0).color(RED));
                }
            });
            return;
        }

        let mut bar_edit = None;
        let mut seek_request: Option<f64> = None;
        let mut switch_request: Option<usize> = None;
        let mut cancel_loop = false;
        let mut selected = None;
        let mut scroll_to_follow = false;
        {
            let Some(view) = self.prepared.as_ref() else { return; };
            if view.key.revision == plan.key.revision { self.shell.editor.retire_preview(); }
            let rows_n = view.rows_count;
            // Live frames already carry the latest reflowed layout. If the
            // pointer moves again before the next frame lands, scale that tiny
            // latency gap toward the new zoom; geometry and overlays stay on
            // one factor until the next live/final revision arrives.
            let base_paper_w = view.paper_width_pt.min(avail_w - 8.0).max(120.0);
            let preview_scale = crate::view::zoom_preview_scale(view.key.zoom_milli, plan.key.zoom_milli);
            let paper_w = (base_paper_w * preview_scale).max(1.0);
            // The paper has equal internal margins. Center its ink independently
            // of the part names and the vertical scrollbar, including during zoom.
            let paper_x = stage_rect.center().x - paper_w * 0.5;
            let top_pad = 16.0f32;
            // Mixed systems can contain a one-staff drum kit, piano and paired TAB.
            let scale = paper_w / view.total_width_mm as f32;
            let mut offsets = vec![0.0];
            for &ti in &visible {
                let mm = view.tracks[ti].as_ref().map_or(crate::view::STRIP_HEIGHT_MM, |t| t.height_mm);
                offsets.push(offsets.last().unwrap() + mm as f32 * scale);
            }
            let block_h = *offsets.last().unwrap();
            let strip_at = |y: f32| offsets.partition_point(|&v| v <= y).saturating_sub(1);
            let total_h = top_pad + rows_n as f32 * block_h + 28.0;
            let Some(active_view) = view.tracks.get(self.track).and_then(|t| t.as_ref()) else { return; };
            let timeline = &active_view.timeline;
            let current_idx = timeline.index_at(self.pos);
            let current_stop = timeline.stops.get(current_idx);
            // Each visible part follows the shared transport on its own
            // timeline, so its cursor lands on its own engraved beats.
            let tail_stop=self.shell.editor.tail_stop(self.pos).cloned();
            let playheads: Vec<Option<&Stop>> = view.tracks.iter().enumerate().map(|(ti,track)| {
                if ti==self.track && self.shell.editor.editing_tab() && !self.playing {
                    if let Some(s)=tail_stop.as_ref().or_else(||self.current.as_ref().and_then(|d|stop_at_time(&d.timeline,self.pos))) {
                        return Some(s);
                    }
                }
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
            if view.key.revision==plan.key.revision && current_stop.is_some_and(|s|self.shell.editor.reveal_new_bar(s.mb)) {
                scroll_to_follow=true;
            }
            let follow_key_now = if self.follow && self.playing && self.drag_bars.is_none() { current_stop.map(|s| (s.page, s.system)) } else { None };
            if follow_key_now.is_some() && follow_key_now != self.follow_key {
                self.follow_key = follow_key_now;
                scroll_to_follow = true;
            }
            let uv = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0));

            ui.spacing_mut().scroll.fade.strength = 0.0;
            let labels: Vec<_> = visible.iter().filter(|_| multi).map(|&ti| {
                let label = part_label(&self.mix[ti].name);
                let font = if ti == self.track { bold_font(12.0) } else { FontId::proportional(12.0) };
                ui.painter().layout_no_wrap(label, font, Color32::BLACK)
            }).collect();
            egui::ScrollArea::vertical()
                .id_salt("score-stage")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let (canvas, resp) = ui.allocate_exact_size(Vec2::new(avail_w, total_h.max(ui.available_height())), Sense::click_and_drag());
                    let staff_x = paper_x + crate::view::MARGIN_X_MM as f32 * scale;
                    let painter = ui.painter().clone();
                    let clip = painter.clip_rect();
                    let hit = |ptr: Pos2| {
                        let y = ptr.y - canvas.top() - top_pad;
                        if y < 0.0 || !clip.contains(ptr) { return None; }
                        let row = (y / block_h) as usize;
                        let k = strip_at(y % block_h);
                        let track = view.tracks.get(*visible.get(k)?)?.as_ref()?;
                        let local = egui::pos2((ptr.x - paper_x) / paper_w * view.total_width_mm as f32,
                            (y % block_h - offsets[k]) / scale);
                        let (mb, _) = track.bars.get(row)?.iter().find(|(_, rect)| rect.expand2(Vec2::new(0.0, 2.0)).contains(local))?;
                        Some((*mb, row, k, local.x))
                    };
                    if let Some(doc) = self.current.as_ref() {
                        let target = resp.interact_pointer_pos().and_then(hit).map(|(mb, ..)| mb);
                        let ready = self.opening.is_none() && view.key.revision == plan.key.revision;
                        bar_edit = self.shell.editor.measure_menu(&resp, target, doc, ready, self.loop_bars);
                    }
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
                            if self.shell.editor.open {
                                let ti=visible[k];
                                switch_request=Some(ti);
                                if matches!(self.mix[ti].display_staff(),crate::StaffView::Tab|crate::StaffView::Dual) {
                                    if let Some((_,bottom))=staff_spans[ti].get(row).copied().flatten() {
                                        let y=((ptr.y-canvas.top()-top_pad)%block_h-offsets[k])/scale;
                                        let string=((bottom-y as f64)/crate::view::TAB_SPACE_MM).round();
                                        let count=self.current.as_ref().and_then(|d|d.score_model.tracks.get(ti)).map_or(0,|t|t.tuning.len());
                                        if string>=0. && string<count as f64 {
                                            self.shell.editor.select_string(string as usize);
                                        }
                                    }
                                }
                            }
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
                        } else if multi && (stage_rect.left()..staff_x).contains(&ptr.x) && (top_pad..top_pad + rows_n as f32 * block_h).contains(&(ptr.y - canvas.top())) {
                            let k = strip_at((ptr.y - canvas.top() - top_pad) % block_h);
                            switch_request = visible.get(k).copied();
                        } else {
                            cancel_loop = true;
                        }
                    }
                    for row in 0..rows_n {
                        let block_top = canvas.top() + top_pad + row as f32 * block_h;
                        let block_rect = Rect::from_min_size(Pos2::new(paper_x, block_top), Vec2::new(paper_w, block_h));
                        if scroll_to_follow && current_stop.is_some_and(|s| s.page == row) {
                            ui.scroll_to_rect(block_rect.expand2(Vec2::new(0.0, 12.0)), Some(Align::Center));
                        }
                        if !block_rect.intersects(clip.expand(40.0)) { continue; }


                        for (k, &ti) in visible.iter().enumerate() {
                            let strip_top = block_top + offsets[k];
                            let strip_h = offsets[k + 1] - offsets[k];
                            let strip_rect = Rect::from_min_size(Pos2::new(paper_x, strip_top), Vec2::new(paper_w, strip_h));
                            let track_view = view.tracks.get(ti).and_then(|t| t.as_ref());
                            let mut painted = false;
                            if let Some(track_view) = track_view {
                                // Live frames store all rows in one or two atlas
                                // textures; settled frames keep one texture per row.
                                if let Some(Some((ci, v0, v1))) = track_view.atlas_rows.get(row).copied() {
                                    if let Some(Some(tex)) = track_view.atlas.get(ci) {
                                        let row_uv = Rect::from_min_max(Pos2::new(0.0, v0), Pos2::new(1.0, v1));
                                        painter.image(tex.id(), strip_rect, row_uv, Color32::WHITE);
                                        painted = true;
                                    }
                                } else if let Some(Some(tex)) = track_view.textures.get(row) {
                                    painter.image(tex.id(), strip_rect, uv, Color32::WHITE);
                                    painted = true;
                                }
                            }
                            if painted {
                                if let Some(diagrams) = track_view.and_then(|t| t.diagrams.get(row)) {
                                    crate::chord_diagram::paint_row(&painter,diagrams,strip_rect.left_top(),paper_w,scale);
                                }
                                if matches!(self.mix[ti].display_staff(), crate::StaffView::Tab | crate::StaffView::Dual) {
                                    if let (Some(track),Some(doc))=(track_view,self.current.as_ref()) {
                                        self.shell.editor.paint_preview(&painter,if ti==self.track{&doc.timeline}else{&track.timeline},doc.layout.staff_slot_of_track(ti),
                                            view.key.voice,strip_rect,row,scale);
                                    }
                                }
                            }
                            if !painted {
                                painter.text(Pos2::new(paper_x + paper_w * 0.5, strip_top + strip_h * 0.5), Align2::CENTER_CENTER, "正在排版", FontId::new(11.5, FontFamily::Proportional), MUTED_2);
                            }
                            if let Some(label) = labels.get(k) {
                                let cy = staff_spans[ti].get(row).copied().flatten()
                                    .map_or(strip_h * 0.5, |(top, bottom)| (top + bottom) as f32 * 0.5 * scale);
                                let pos = Pos2::new(staff_x - 10.0 - label.size().x, strip_top + cy - label.size().y * 0.5);
                                painter.galley(pos.round(), label.clone(), Color32::BLACK);
                            }
                        }
                        if multi {
                            if let Some(span) = stacked_staff_span(&visible, &staff_spans, row) {
                                paint_group_spine(&painter, span, block_top, &offsets, paper_x, paper_w, view.total_width_mm);
                            }
                        }

                        // Every visible track gets its own copper cursor and
                        // current-beat highlight on its own strip.
                        for (k, &ti) in visible.iter().enumerate() {
                            let Some(stop) = playheads.get(ti).and_then(|stop| *stop).filter(|stop| stop.page == row) else { continue; };
                            let strip_top = block_top + offsets[k];
                            paint_playhead(&painter, stop, strip_top, paper_x, paper_w, view.total_width_mm, scale);
                            if ti==self.track && !self.playing && matches!(self.mix[ti].display_staff(),crate::StaffView::Tab|crate::StaffView::Dual) {
                                if let Some(s)=self.shell.editor.selected_string() {
                                    let sx=if stop.center {(stop.x_mm+stop.x_end_mm)*0.5}else{stop.x_mm};
                                    let x=paper_x+(sx/view.total_width_mm) as f32*paper_w;
                                    let y=strip_top+(stop.y_bottom_mm-s as f64*crate::view::TAB_SPACE_MM) as f32*scale;
                                    let h=crate::view::TAB_SPACE_MM as f32*scale;
                                    painter.rect_stroke(Rect::from_center_size(egui::pos2(x,y),egui::vec2(1.65*h,1.05*h)),2.,Stroke::new(1.6,PLAYHEAD),egui::StrokeKind::Outside);
                                }
                            }
                        }

                        if self.shell.editor.editing_tab(){
                            if let Some(doc)=self.current.as_ref(){
                                for (k,&ti) in visible.iter().enumerate(){
                                    let Some(bars)=view.tracks[ti].as_ref().and_then(|t|t.bars.get(row)) else{continue};
                                    let Some(&slot)=gp_render::staff_slots_of_track(&doc.layout,ti).first() else{continue};
                                    for &(mb,rect) in bars{
                                        let Some((_,_,true))=crate::editor::meter(doc,mb,slot,self.voice) else{continue};
                                        let map=|p:Pos2| Pos2::new(paper_x+p.x*paper_w/view.total_width_mm as f32,block_top+offsets[k]+p.y*scale);
                                        let area=Rect::from_min_max(map(rect.min),map(rect.max)).expand2(Vec2::new(0.,4.));
                                        let red=Color32::from_rgb(200,38,48);
                                        painter.rect_filled(area,0.,Color32::from_rgba_unmultiplied(235,30,38,22));
                                        painter.hline(area.x_range(),area.bottom(),Stroke::new(2.,red));
                                    }
                                }
                            }
                        }
                        if let Some((a,b)) = range {
                            for (k, &ti) in visible.iter().enumerate() {
                                let Some(bars) = view.tracks[ti].as_ref().and_then(|t| t.bars.get(row)) else { continue };
                                let top = block_top + offsets[k];
                                let map = |p: Pos2| Pos2::new(paper_x + p.x * paper_w / view.total_width_mm as f32,
                                    top + p.y * scale);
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
        if let Some((measure, change)) = bar_edit {
            self.edit_measures(&ctx, measure, change);
            return;
        }
        if cancel_loop { self.clear_loop(); }
        if let Some((a,b)) = selected { self.select_loop(a,b); }
        if let Some(t) = seek_request { if self.shell.editor.open {self.pause();} self.seek_to(t); }
        if let Some(ti) = switch_request {
            if ti != self.track {
                self.track = ti;
                if let Some(t) = self.mix.get_mut(ti) { t.visible = true; }
                self.sync_active_timeline();
            }
        }
    }

    // ------------------------------------------------------------- welcome
    fn welcome(&mut self, ui: &mut egui::Ui) {
        const PREVIEW: usize = 10;
        let count = self.library.len();
        let expanded_id = ui.make_persistent_id("welcome-expanded");
        let expanded = ui.data(|d| d.get_temp::<bool>(expanded_id).unwrap_or(false));
        let dragging = ui.input(|i| !i.raw.hovered_files.is_empty());
        let recent = &self.library[..if expanded { count } else { count.min(PREVIEW) }];
        let mut open_clicked = false;
        let mut new_clicked = false;
        let mut pick: Option<std::path::PathBuf> = None;

        let list_height = (ui.available_height() - 322.).clamp(116., 610.);
        egui::ScrollArea::vertical().id_salt("welcome-scroll").auto_shrink([false, false]).show(ui, |ui| {
            ui.with_layout(Layout::top_down(Align::Center), |ui| {
                let avail = ui.available_width();
                let w = (avail - 32.0).clamp(0.0, 720.0);
                ui.add_space(((ui.available_height() - 470.0) * 0.26).clamp(20.0, 68.0));
                ui.allocate_ui_with_layout(Vec2::new(w, list_height + 224.), Layout::top_down(Align::Center), |ui| {
                    ui.image((self.logo.id(), Vec2::splat(52.0)));
                    ui.add_space(14.0);
                    ui.label(bold("GP Studio", 24.0, TEXT));
                    ui.add_space(24.0);
                    let label = if dragging { "松开以打开文件" } else { "打开乐谱" };
                    let actions = w.min(360.);
                    ui.allocate_ui_with_layout(Vec2::new(actions, 46.), Layout::left_to_right(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 10.;
                        let size = Vec2::new(((actions - 10.) / 2.).max(1.), 46.);
                        new_clicked = soft_button(ui, "新建 GP8", size, 15., true).on_hover_text("Ctrl+N").clicked();
                        open_clicked = accent_button(ui, label, size, 15., true).clicked();
                    });
                    ui.add_space(4.0);
                    let hint = if dragging { "仅打开第一个文件" } else { "可直接拖入文件，或按 Ctrl+O 选择" };
                    ui.label(RichText::new(hint).size(12.0).color(if dragging { ACCENT_HOVER } else { MUTED }));
                    ui.add_space(10.0);

                    if !recent.is_empty() {
                        ui.horizontal(|ui| {
                            ui.set_width(w);
                            ui.label(bold("最近乐谱", 14.0, TEXT_SOFT));
                            ui.label(RichText::new(format!("{} 份", recent.len())).size(11.5).color(MUTED));
                            if count > PREVIEW {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let label = if expanded { "收起".to_owned() } else { format!("查看全部 ({count})") };
                                    if soft_button(ui, &label, Vec2::new(108.0, 26.0), 12.0, true).clicked() {
                                        ui.data_mut(|d| d.insert_temp(expanded_id, !expanded));
                                    }
                                });
                            }
                        });
                        ui.add_space(7.0);
                        egui::ScrollArea::vertical()
                            .id_salt("recent-scores")
                            .max_height(list_height)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                let width = ui.available_width().min(w) - 10.;
                                for doc in recent {
                                    if recent_row(ui, width, &doc.title, &doc.artist, doc.bars, &doc.format)
                                            .on_hover_text_at_pointer(doc.path.display().to_string()).clicked() {
                                        pick = Some(doc.path.clone());
                                    }
                                    ui.add_space(5.);
                                }
                            });
                    }
                    ui.add_space(18.0);
                });
            });
        });
        if new_clicked { self.new_score(ui.ctx()); }
        if open_clicked {
            self.open_dialog(ui.ctx());
        }
        if let Some(path) = pick {
            self.open_dialog_path(ui.ctx(), path);
        }
    }

    // ------------------------------------------------------------- status bar

    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let mut open = true;
        egui::Window::new("设置")
            .id(egui::Id::unique("settings-page"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0., 0.])
            .frame(Frame::NONE.fill(SURFACE_1).corner_radius(8).inner_margin(18))
            .show(ctx, |ui| {
                workspace_style(ui);
                ui.set_width(962.);
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(Vec2::new(140., 470.), Layout::top_down(Align::Min), |ui| {
                        ui.spacing_mut().item_spacing.y = 6.;
                        ui.spacing_mut().interact_size.y = 30.;
                        if ui.button("新建 GP8").on_hover_text("Ctrl+N").clicked() {
                            self.new_score(ui.ctx());
                        }
                        if ui.button("打开乐谱…").on_hover_text("Ctrl+O").clicked() {
                            self.open_dialog(ui.ctx());
                        }
                        ui.separator();
                        for &(tab, name) in SETTINGS.iter().chain(&[(WorkspaceTab::Library, "乐谱库")]) {
                            ui.selectable_value(&mut self.shell.tab, tab, name);
                        }
                        ui.separator();
                        if ui.button("关于 GP Studio").clicked() { self.about = true; }
                        ui.label(RichText::new(&self.audio.status).size(11.).color(if self.audio.running {
                            MUTED
                        } else {
                            AMBER
                        }));
                    });
                    ui.separator();
                    ui.add_space(12.);
                    ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 470.), Layout::top_down(Align::Min), |ui| {
                        ui.spacing_mut().item_spacing.y = 6.;
                        match self.shell.tab {
                            WorkspaceTab::Library => self.library_panel(ui),
                            WorkspaceTab::Mixer => {
                                ui.horizontal(|ui| {
                                    tool_label(ui, "总音量");
                                    if flat_slider(ui, &mut self.volume, 300., 24., true, false).changed() {
                                        self.apply_mix();
                                    }
                                    ui.label(mono(format!("{:.0}%", self.volume * 100.), 12., TEXT));
                                });
                                self.mixer_panel(ui);
                            }
                            WorkspaceTab::Input => self.linein_panel(ui),
                            WorkspaceTab::Plugins => self.plugins_panel(ui),
                            WorkspaceTab::Mcp => self.mcp.panel(ui),
                            WorkspaceTab::Tone => {
                                egui::ScrollArea::vertical()
                                    .id_salt("tone")
                                    .show(ui, |ui| self.tone_settings(ui));
                            }
                            WorkspaceTab::Practice => self.practice_settings(ui),
                            WorkspaceTab::Score => {
                                ui.label(bold("谱面显示", 16., TEXT));
                                ui.add_space(10.);
                                let mut reload = false;
                                ui.horizontal(|ui| {
                                    tool_label(ui, "声部");
                                    egui::ComboBox::from_id_salt("top-voice")
                                        .width(70.0)
                                        .selected_text(format!("声部 {}", self.voice + 1))
                                        .show_ui(ui, |ui| {
                                            for v in 0..4usize {
                                                if ui
                                                    .selectable_value(&mut self.voice, v, format!("声部 {}", v + 1))
                                                    .changed()
                                                {
                                                    reload = true;
                                                }
                                            }
                                        });
                                });
                                self.shell.reload |= reload;
                                ui.add_space(10.);
                                tool_label(ui, "缩放");
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    if letter_toggle(ui, "−", false, SURFACE_4).clicked() {
                                        self.zoom = (self.zoom / 1.1).clamp(crate::view::ZOOM_MIN, crate::view::ZOOM_MAX);
                                    }
                                    let span = crate::view::ZOOM_MAX - crate::view::ZOOM_MIN;
                                    let mut norm = ((self.zoom - crate::view::ZOOM_MIN) / span).clamp(0.0, 1.0);
                                    let slider = flat_slider(ui, &mut norm, 104.0, 24.0, true, false);
                                    if slider.changed() {
                                        self.zoom = (crate::view::ZOOM_MIN + norm * span)
                                            .clamp(crate::view::ZOOM_MIN, crate::view::ZOOM_MAX);
                                    }
                                    if letter_toggle(ui, "+", false, SURFACE_4).clicked() {
                                        self.zoom = (self.zoom * 1.1).clamp(crate::view::ZOOM_MIN, crate::view::ZOOM_MAX);
                                    }
                                    let label = format!("{:.0}%", self.zoom * 100.0);
                                    let reset = ui.add(egui::Label::new(mono(label, 11.5, TEXT)).sense(Sense::click()));
                                    if reset.clicked() {
                                        self.zoom = 1.0;
                                    }
                                });

                                toggle_chip(ui, "播放时自动跟随", &mut self.follow, true);
                                ui.separator();
                                let app = &mut self.prefs.app;
                                let show = toggle_chip(ui, "显示和弦名称", &mut app.show_chords, true);
                                let guess = toggle_chip(ui, "自动识别未标注的和弦", &mut app.recognize_chords, app.show_chords);
                                let diagrams = toggle_chip(ui, "六弦和弦指法图与横按", &mut app.chord_diagrams, app.show_chords);
                                if show || guess || diagrams {
                                    self.prefs_dirty_at = Some(std::time::Instant::now());
                                }
                            }
                        }
                    });
                });
            });
        self.settings_open &= open && !ctx.input(|i| i.key_pressed(egui::Key::Escape));
    }

    fn metro_level_control(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            tool_label(ui, "节拍器音量");
            let level = &mut self.prefs.app.metro_volume;
            if flat_slider(ui, level, 172., 22., true, false).changed() {
                self.audio.set_click_level(self.metro, *level);
                self.prefs_dirty_at = Some(std::time::Instant::now());
            }
            ui.label(mono(format!("{:.0}%", *level * 100.), 12., TEXT));
        });
    }

    fn practice_settings(&mut self, ui: &mut egui::Ui) {
        let old = (self.sound, self.strum, self.strum_mode, self.strum_ms);
        ui.label(bold("播放与练习", 16., TEXT));
        ui.add_space(12.);
        ui.spacing_mut().item_spacing.y = 14.;
        if toggle_chip(ui, "循环", &mut self.loop_on, true) && !self.loop_on {
            self.clear_loop();
        }

        toggle_chip(ui, "音轨声音", &mut self.sound, true);
        toggle_chip(ui, "自动扫弦", &mut self.strum, true);
        if self.strum {
            ui.horizontal(|ui| {
                tool_label(ui, "扫弦方向");
                egui::ComboBox::from_id_salt("strum-mode")
                    .width(54.0)
                    .selected_text(self.strum_mode.label())
                    .show_ui(ui, |ui| {
                        for v in [StrumMode::Alternate, StrumMode::Down, StrumMode::Up] {
                            ui.selectable_value(&mut self.strum_mode, v, v.label());
                        }
                    });
                tool_label(ui, "每弦间隔");
                egui::ComboBox::from_id_salt("strum-ms")
                    .width(64.0)
                    .selected_text(format!("{:.0} ms", self.strum_ms))
                    .show_ui(ui, |ui| {
                        for v in [2.0f32, 4.0, 6.0, 8.0, 12.0, 18.0, 25.0] {
                            ui.selectable_value(&mut self.strum_ms, v, format!("{v:.0} ms/弦"));
                        }
                    });
            });
        }

        ui.separator();
        self.metro_level_control(ui);
        ui.horizontal(|ui| {
            tool_label(ui, "节拍器细分");
            egui::ComboBox::from_id_salt("subdiv")
                .width(66.0)
                .selected_text(match self.subdiv {
                    1 => "每拍",
                    2 => "八分",
                    3 => "三连",
                    _ => "十六分",
                })
                .show_ui(ui, |ui| {
                    for (v, label) in [(1u32, "每拍"), (2, "八分"), (3, "三连"), (4, "十六分")] {
                        ui.selectable_value(&mut self.subdiv, v, label);
                    }
                });
        });
        ui.label(
            RichText::new("空格 播放或暂停    ← / → 切换小节    Home 回到开头    End 跳到结尾")
                .size(12.)
                .color(MUTED),
        );
        if old != (self.sound, self.strum, self.strum_mode, self.strum_ms) {
            self.resync_mix();
        }
        if self.clicks_subdiv != self.subdiv {
            self.rebuild_clicks();
        }
    }

    fn tone_settings(&mut self, ui: &mut egui::Ui) {
            ui.horizontal(|ui| {
                ui.label(bold("实时音频性能", 14.0, TEXT));
                if ui.small_button("清零").clicked() {
                    self.audio.reset_performance();
                }
            });
            ui.label(RichText::new(self.audio.performance_report()).size(12.).color(MUTED))
                .on_hover_text("渲染耗时与当前缓冲区时限，不含设备延迟。音轨锁冲突时，事件推迟到下一次可用的渲染块。");
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
            ui.separator();
            ui.label(bold("拟真音源", 14.0, TEXT));
            ui.add_space(2.0);
            ui.label(RichText::new("SONFORM Facet · Geoff's Guitar DI · WT-Duskboard").size(11.5).color(MUTED));
            ui.add_space(10.0);
            let mut changed = false;
            let mut on = self.prefs.app.facet_enabled;
            if toggle_chip(ui, "电吉他音源", &mut on, true) {
                self.prefs.app.facet_enabled = on;
                self.audio.set_facet_enabled(on);
                self.shell.reset_mix = true;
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
            ui.add_space(8.0);
            if soft_button(ui, "恢复默认（+6 dB / 90 ms）", Vec2::new(196.0, 26.0), 11.5, true).clicked() {
                self.prefs.app.facet_gain_db = 6.0;
                self.prefs.app.facet_release_ms = 90.0;
                self.audio.set_facet_params(db_to_linear(6.0), 90.0);
                changed = true;
            }
            ui.add_space(12.0);
            ui.separator();
            ui.add_space(8.0);
            ui.label(bold("混音处理", 14.0, TEXT));
            ui.add_space(2.0);
            ui.label(RichText::new("平衡乐器响度与频段，节拍器独立输出").size(11.5).color(MUTED));
            ui.add_space(10.0);
            let mut auto_mix = self.audio.auto_mix_enabled();
            if toggle_chip(ui, "智能混音", &mut auto_mix, true) {
                self.audio.set_auto_mix(auto_mix);
                self.prefs.app.auto_mix = auto_mix;
                changed = true;
            }
            if auto_mix {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(RichText::new("混音强度").size(11.5).color(TEXT_SOFT));
                    let sw = (ui.available_width() - 52.0).max(80.0);
                    let amount = &mut self.prefs.app.auto_mix_amount;
                    if flat_slider(ui, amount, sw, 20.0, true, false).changed() {
                        self.audio.set_auto_mix_amount(*amount);
                        changed = true;
                    }
                    ui.label(mono(format!("{:.0}%", *amount * 100.0), 10.5, MUTED));
                });
            }
            ui.add_space(10.0);
            let mut overtone = self.prefs.app.overtone_amount.clamp(0.0, 1.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(RichText::new("泛音丰度").size(11.5).color(TEXT_SOFT));
                let sw = (ui.available_width() - 52.0).max(80.0);
                let resp = flat_slider(ui, &mut overtone, sw, 20.0, true, false);
                if resp.changed() {
                    let amount = overtone.clamp(0.0, 1.0);
                    self.prefs.app.overtone_amount = amount;
                    self.audio.set_overtone_amount(amount);
                    changed = true;
                }
                ui.label(mono(format!("{:.0}%", self.prefs.app.overtone_amount * 100.0), 10.5, MUTED));
            });
            ui.add_space(10.0);
            let mut steel_string = self.prefs.app.steel_string_amount.clamp(0.0, 1.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(RichText::new("钢弦质感").size(11.5).color(TEXT_SOFT));
                let sw = (ui.available_width() - 52.0).max(80.0);
                let resp = flat_slider(ui, &mut steel_string, sw, 20.0, true, false);
                if resp.changed() {
                    let amount = steel_string.clamp(0.0, 1.0);
                    self.prefs.app.steel_string_amount = amount;
                    self.audio.set_steel_string_amount(amount);
                    changed = true;
                }
                ui.label(mono(format!("{:.0}%", self.prefs.app.steel_string_amount * 100.0), 10.5, MUTED));
            });
            ui.add_space(10.0);
            let mut pick_noise = self.prefs.app.pick_noise_amount.clamp(0.0, 1.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(RichText::new("拨弦噪声").size(11.5).color(TEXT_SOFT));
                let sw = (ui.available_width() - 52.0).max(80.0);
                let resp = flat_slider(ui, &mut pick_noise, sw, 20.0, true, false);
                if resp.changed() {
                    let amount = pick_noise.clamp(0.0, 1.0);
                    self.prefs.app.pick_noise_amount = amount;
                    self.audio.set_pick_noise_amount(amount);
                    changed = true;
                }
                ui.label(mono(format!("{:.0}%", self.prefs.app.pick_noise_amount * 100.0), 10.5, MUTED));
            });
            if changed {
                self.prefs_dirty_at = Some(std::time::Instant::now());
            }

    }

    // ------------------------------------------------------------- floating dialogs
    pub(crate) fn popup(&mut self, ctx: &egui::Context) {
        self.fx_editor_window(ctx);
        self.preset_window(ctx);
        if self.about {
            let mut open = true;
            let frame = Frame::NONE.fill(SURFACE_1).corner_radius(8).inner_margin(Margin::symmetric(18, 16));
            egui::Window::new("关于 GP Studio").open(&mut open).collapsible(false).resizable(false).frame(frame).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.set_width(430.0);
                ui.image((self.logo.id(), Vec2::splat(38.0)));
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
            let frame = Frame::NONE.fill(SURFACE_1).corner_radius(8).inner_margin(Margin::symmetric(18, 16));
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
                let frame = Frame::NONE.fill(SURFACE_1).corner_radius(8).inner_margin(Margin::symmetric(18, 16));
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

fn recent_row(ui: &mut egui::Ui, width: f32, title: &str, artist: &str, bars: usize, format: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 50.0), Sense::click());
    let hovered = resp.hovered();
    let fill = if hovered { SURFACE_3 } else { SURFACE_2 };
    ui.painter().rect_filled(rect, 8.0, fill);
    let badge = Rect::from_center_size(Pos2::new(rect.left() + 35.0, rect.center().y), Vec2::new(46.0, 24.0));
    ui.painter().rect_filled(badge, 4.0, ACCENT_SOFT);
    let bg = ui.painter().layout_no_wrap(format.to_uppercase(), bold_font(9.5), ACCENT_HOVER);
    ui.painter().galley((badge.center() - bg.size() * 0.5).round(), bg, ACCENT_HOVER);
    let right = ui.painter().layout_no_wrap("打开  ›".to_owned(), FontId::new(11.5, FontFamily::Proportional), if hovered { ACCENT } else { MUTED });
    let rw = right.size().x;
    let rh = right.size().y;
    let tx = rect.left() + 70.0;
    let text_w = (rect.right() - rw - 26.0 - tx).max(0.0);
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

    #[test]
    fn part_labels_keep_guitar_numbers_and_abbreviate_long_names() {
        assert_eq!(part_label("Ele. Guitar 1"), "E.Gt. 1");
        assert_eq!(part_label("Ele. Guitar 2"), "E.Gt. 2");
        assert_eq!(part_label("电吉他12"), "E.Gt. 12");
        assert_eq!(part_label("Backing Vocals"), "BV");
        assert_eq!(part_label("Bass"), "Bs.");
    }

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
