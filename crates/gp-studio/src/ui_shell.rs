//! Application chrome: song header, transport dock, navigation rail, score
//! stage, welcome screen, status bar and floating dialogs.

use std::time::Duration;

use eframe::egui::{self, Align, Align2, Color32, FontFamily, FontId, Frame, Layout, Margin, Pos2, Rect, Response, RichText, Sense, Stroke, StrokeKind, Vec2};

use crate::score::StaffView;
use crate::ui_theme::*;
use crate::ui_widgets::*;
use crate::GpStudio;

pub const RAIL_W: f32 = 68.0;
pub const DRAWER_W: f32 = 304.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WorkspaceTab {
    Library,
    Mixer,
    Tone,
    Input,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InputView {
    LineIn,
    Plugins,
}

/// Pure-UI state for the shell. Never touches audio state directly: panels set
/// these flags and the frame-end reconciliation applies them through the
/// existing mixer / reload / RSE methods.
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

pub(crate) fn letter_toggle(ui: &mut egui::Ui, label: &str, on: bool, active_fill: Color32, tooltip: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(28.0, 28.0), Sense::click());
    let hovered = resp.hovered();
    let (fill, stroke, fg) = if on {
        (active_fill, active_fill, Color32::from_rgb(26, 19, 14))
    } else if hovered {
        (SURFACE_4, LINE_STRONG, TEXT)
    } else {
        (SURFACE_2, LINE_STRONG, MUTED)
    };
    ui.painter().rect_filled(rect, 7.0, fill);
    if !on {
        ui.painter().rect_stroke(rect.shrink(0.5), 7.0, Stroke::new(1.0, stroke), StrokeKind::Inside);
    }
    let galley = ui.painter().layout_no_wrap(label.to_owned(), bold_font(11.0), fg);
    ui.painter().galley((rect.center() - galley.size() * 0.5).round(), galley, fg);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_text(tooltip)
}

fn fx_entry_button(ui: &mut egui::Ui, blocks: usize, enabled: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(92.0, 30.0), if enabled { Sense::click() } else { Sense::hover() });
    let hovered = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();
    let (fill, border, fg) = if !enabled {
        (SURFACE_1, LINE, FAINT)
    } else if pressed {
        (ACCENT_SOFT_HOVER, ACCENT, ACCENT_HOVER)
    } else if hovered {
        (ACCENT_SOFT_HOVER, ACCENT_LINE, ACCENT_HOVER)
    } else {
        (ACCENT_SOFT, ACCENT_LINE, ACCENT)
    };
    ui.painter().rect_filled(rect, 8.0, fill);
    ui.painter().rect_stroke(rect.shrink(0.5), 8.0, Stroke::new(1.0, border), StrokeKind::Inside);
    paint_icon(ui.painter(), Pos2::new(rect.left() + 17.0, rect.center().y), 15.0, Icon::Sliders, fg, 1.7);
    let text = if blocks > 0 { format!("效果器 · {blocks}") } else { "效果器".to_owned() };
    let galley = ui.painter().layout_no_wrap(text, bold_font(11.5), fg);
    ui.painter().galley(Pos2::new(rect.left() + 29.0, rect.center().y - galley.size().y * 0.5), galley, fg);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_text(if enabled { "打开当前音轨的音色工作台" } else { "打开乐谱后即可编辑效果链" })
}

fn play_button(ui: &mut egui::Ui, playing: bool, enabled: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(46.0, 46.0), if enabled { Sense::click() } else { Sense::hover() });
    let hovered = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();
    let center = rect.center();
    let r = 23.0;
    let (fill, fg) = if !enabled {
        (SURFACE_2, MUTED_2)
    } else if pressed {
        (ACCENT_PRESSED, ACCENT_DARK)
    } else if hovered {
        (ACCENT_HOVER, ACCENT_DARK)
    } else {
        (ACCENT, ACCENT_DARK)
    };
    if enabled {
        ui.painter().circle_filled(center, r + 3.0, with_alpha(ACCENT, if playing { 42 } else if hovered { 32 } else { 18 }));
    }
    ui.painter().circle_filled(center, r, fill);
    paint_icon(ui.painter(), center, 22.0, if playing { Icon::Pause } else { Icon::Play }, fg, 2.0);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_text(if playing { "暂停（空格）" } else { "播放（空格）" })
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
    ui.painter().rect_filled(track, 3.0, SURFACE_3);
    if shown_ratio > 0.0 {
        let fill = Rect::from_min_max(track.min, Pos2::new(track.left() + track.width() * shown_ratio, track.max.y));
        ui.painter().rect_filled(fill, 3.0, ACCENT);
    }
    let hx = track.left() + track.width() * shown_ratio;
    let center = Pos2::new(hx, rect.center().y);
    ui.painter().circle_filled(center, if hovered || resp.dragged() { 7.0 } else { 6.0 }, with_alpha(ACCENT, if hovered || resp.dragged() { 56 } else { 30 }));
    ui.painter().circle_filled(center, if hovered || resp.dragged() { 5.2 } else { 4.6 }, if hovered || resp.dragged() { ACCENT_HOVER } else { ACCENT });
    ui.painter().circle_filled(center, 1.8, ACCENT_DARK);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let tip = format!("{} / {}", crate::fmt_time(pos), crate::fmt_time(total));
    let _ = resp.on_hover_text(tip);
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
            if index < self.mix.len() && index != self.track {
                self.track = index;
                self.shell.reload = true;
            }
        }
        if self.shell.reload {
            self.shell.reload = false;
            self.shell.reset_mix = false;
            self.shell.live_mix = false;
            self.reload_current(&ctx);
        } else if self.shell.reset_mix {
            self.shell.reset_mix = false;
            self.shell.live_mix = false;
            self.resync_mix();
        } else if self.shell.live_mix {
            self.shell.live_mix = false;
            self.apply_mix();
        }
        self.popup(&ctx);
        self.rse_fx_window(&ctx);
    }

    // ------------------------------------------------------------- song header
    fn header_panel(&mut self, ui: &mut egui::Ui) {
        struct HeaderDoc {
            title: String,
            artist: String,
            bars: usize,
            tracks: usize,
            pages: usize,
        }
        let meta = self.current.as_ref().map(|doc| HeaderDoc {
            title: doc.info.title.clone(),
            artist: doc.info.artist.trim().to_string(),
            bars: doc.info.bars,
            tracks: doc.info.tracks.len(),
            pages: doc.pages.len(),
        });
        let has_doc = meta.is_some();
        let names: Vec<String> = self.mix.iter().map(|t| t.name.clone()).collect();
        let n_tracks = self.mix.len();
        let ti = self.track.min(n_tracks.saturating_sub(1));
        let mut track_sel = ti;
        let mut open_fx = false;
        let mut mute_toggled = false;
        let mut solo_toggled = false;
        let mut vol_changed = false;
        let track_mute = self.mix.get(ti).map(|t| t.mute).unwrap_or(false);
        let track_solo = self.mix.get(ti).map(|t| t.solo).unwrap_or(false);
        let blocks = self.rse_fx.get(ti).map(|v| v.len()).unwrap_or(0);

        egui::Panel::top("gp-header")
            .frame(Frame::NONE.fill(SURFACE_0).inner_margin(Margin::symmetric(20, 9)))
            .show(ui, |ui| {
                let total_w = ui.available_width();
                let right_w = if has_doc { 470.0 } else { 0.0 };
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
                                bits.push(format!("{} 页", meta.pages));
                                ui.add(egui::Label::new(RichText::new(bits.join("  ·  ")).size(11.5).color(MUTED)).truncate());
                            });
                        } else {
                            ui.label(RichText::new("本地多轨练习台").size(12.0).color(MUTED_2));
                        }
                    });
                    if has_doc && n_tracks > 0 {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.allocate_ui_with_layout(Vec2::new(right_w, 38.0), Layout::left_to_right(Align::Center), |ui| {
                                Frame::NONE
                                    .fill(SURFACE_1)
                                    .stroke(Stroke::new(1.0, LINE))
                                    .corner_radius(11)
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
                                            if letter_toggle(ui, "M", track_mute, RED, "静音当前音轨").clicked() {
                                                mute_toggled = true;
                                            }
                                            if letter_toggle(ui, "S", track_solo, ACCENT, "独奏当前音轨").clicked() {
                                                solo_toggled = true;
                                            }
                                            let vr = flat_slider(ui, &mut self.volume, 64.0, 24.0, true, false);
                                            let vchanged = vr.changed();
                                            let _ = vr.on_hover_text(format!("总音量 {:.0}%", self.volume * 100.0));
                                            if vchanged {
                                                vol_changed = true;
                                            }
                                            ui.label(mono(format!("{:.0}%", self.volume * 100.0), 10.5, MUTED));
                                            let (vdiv, _) = ui.allocate_exact_size(Vec2::new(1.0, 20.0), Sense::hover());
                                            ui.painter().rect_filled(vdiv, 0.0, LINE_STRONG);
                                            if fx_entry_button(ui, blocks, true).clicked() {
                                                open_fx = true;
                                            }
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
        if open_fx {
            self.rse_fx_track = ti;
            self.rse_fx_open = true;
            self.shell.tab = Some(WorkspaceTab::Tone);
        }
    }

    // ------------------------------------------------------------- transport
    fn transport_panel(&mut self, ui: &mut egui::Ui) {
        let total = self.total();
        let has_doc = self.current.is_some();
        let old_metro = self.metro;
        let old_sound = self.sound;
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
                    if icon_button(ui, Icon::SkipStart, 34.0, has_doc, false, "回到开头（Home）").clicked() {
                        restart = true;
                    }
                    if icon_button(ui, Icon::ChevronLeft, 32.0, has_doc, false, "上一小节（←）").clicked() {
                        step_bar = -1;
                    }
                    if play_button(ui, self.playing, has_doc).clicked() {
                        toggle_play = true;
                    }
                    if icon_button(ui, Icon::ChevronRight, 32.0, has_doc, false, "下一小节（→）").clicked() {
                        step_bar = 1;
                    }
                    ui.add_space(5.0);
                    let time_color = if self.playing { ACCENT } else { TEXT };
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
                    egui::ComboBox::from_id_salt("speed").width(60.0).selected_text(format!("{}×", self.speed)).show_ui(ui, |ui| {
                        for v in [0.5f32, 0.75, 1.0, 1.25, 1.5, 2.0] {
                            if ui.selectable_value(&mut self.speed, v, format!("{v}×")).changed() {
                                speed_changed = true;
                            }
                        }
                    });
                    ui.add_space(4.0);
                    toggle_chip(ui, "循环", &mut self.loop_on, true, "播放到结尾后从头循环");
                    toggle_chip(ui, "跟随", &mut self.follow, true, "播放时自动滚动到当前小节");
                    toggle_chip(ui, "节拍器", &mut self.metro, true, "播放节拍器提示音");
                    toggle_chip(ui, "音轨声音", &mut self.sound, true, "播放各音轨的声音（关闭后只保留节拍器）");
                    tool_divider(ui);
                    tool_label(ui, "总音量");
                    let vr = flat_slider(ui, &mut self.volume, 68.0, 24.0, true, false);
                    let vchanged = vr.changed();
                    let _ = vr.on_hover_text(format!("总音量 {:.0}%", self.volume * 100.0));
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
                    tool_label(ui, "缩放");
                    let labels = ["适应宽度", "50%", "75%", "100%", "125%", "150%", "200%"];
                    let vals = [0.0f32, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
                    let text = self.zoom_label();
                    egui::ComboBox::from_id_salt("zoom").width(90.0).selected_text(text).show_ui(ui, |ui| {
                        for (label, v) in labels.iter().zip(vals.iter()) {
                            ui.selectable_value(&mut self.zoom, *v, *label);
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
        if old_metro != self.metro || old_sound != self.sound {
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
        egui::Panel::left("gp-rail")
            .exact_size(RAIL_W)
            .resizable(false)
            .frame(Frame::NONE.fill(SURFACE_0).inner_margin(Margin::symmetric(7, 12)))
            .show(ui, |ui| {
                ui.with_layout(Layout::top_down(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    let items = [
                        (WorkspaceTab::Library, Icon::Library, "乐谱", "乐谱库：打开与最近乐谱"),
                        (WorkspaceTab::Mixer, Icon::Mixer, "混音", "混音台：音轨、音色、音量与声像"),
                        (WorkspaceTab::Tone, Icon::Tone, "音源", "音源与效果：RSE 采样和效果器链"),
                        (WorkspaceTab::Input, Icon::Input, "输入", "输入与插件：LINE-IN 与本地插件"),
                    ];
                    for (tab, icon, label, tip) in items {
                        let active = self.shell.tab == Some(tab);
                        let clicked = self.rail_item(ui, icon, label, active, tip);
                        if clicked {
                            self.shell.tab = if active { None } else { Some(tab) };
                        }
                    }
                });
                ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
                    if self.rail_item(ui, Icon::Info, "关于", self.about, "关于 GP Studio") {
                        about = true;
                    }
                });
            });
        if about {
            self.about = true;
        }
    }

    fn rail_item(&mut self, ui: &mut egui::Ui, icon: Icon, label: &str, active: bool, tip: &str) -> bool {
        let w = RAIL_W - 14.0;
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 57.0), Sense::click());
        let hovered = resp.hovered();
        let (fill, border) = if active {
            (ACCENT_SOFT, ACCENT_LINE)
        } else if hovered {
            (SURFACE_2, LINE_STRONG)
        } else {
            (Color32::TRANSPARENT, Color32::TRANSPARENT)
        };
        if fill != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, 12.0, fill);
            ui.painter().rect_stroke(rect.shrink(0.5), 12.0, Stroke::new(1.0, border), StrokeKind::Inside);
        }
        if active {
            let bar = Rect::from_min_max(Pos2::new(rect.left() - 7.0, rect.top() + 13.0), Pos2::new(rect.left() - 4.0, rect.bottom() - 13.0));
            ui.painter().rect_filled(bar, 1.5, ACCENT);
        }
        let fg = if active { ACCENT } else if hovered { TEXT } else { MUTED };
        paint_icon(ui.painter(), Pos2::new(rect.center().x, rect.top() + 21.0), 22.0, icon, fg, 1.75);
        let galley = ui.painter().layout_no_wrap(label.to_owned(), FontId::new(11.0, FontFamily::Proportional), fg);
        ui.painter().galley(Pos2::new(rect.center().x - galley.size().x * 0.5, rect.bottom() - 21.0).round(), galley, fg);
        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        resp.on_hover_text(tip).clicked()
    }

    // ------------------------------------------------------------- stage
    fn stage(&mut self, ui: &mut egui::Ui) {
        if self.current.is_none() {
            self.welcome(ui);
            return;
        }
        let Some(doc) = &self.current else { return; };
        let pages: Vec<(egui::TextureId, f32, f32)> = doc.pages.iter().map(|p| (p.texture.id(), p.width_mm, p.height_mm)).collect();
        let timeline = doc.timeline.clone();
        let total_pages = pages.len();
        let avail_w = ui.available_width();
        let fit = ((avail_w - 86.0) / (pages.first().map(|p| p.1).unwrap_or(210.0) * crate::PX_PER_MM)).clamp(0.35, 1.9);
        let zoom = if self.zoom <= 0.0 { fit } else { self.zoom };
        let current_idx = timeline.index_at(self.pos);
        let current_stop = timeline.stops.get(current_idx);
        let follow_key = if self.follow && self.playing { current_stop.map(|s| (s.page, s.system)) } else { None };
        let scroll_key = if follow_key.is_some() && follow_key != self.follow_key {
            self.follow_key = follow_key;
            follow_key
        } else {
            None
        };

        let mut seek_request: Option<f64> = None;
        egui::ScrollArea::both()
            .id_salt(("score-stage", self.track, self.voice, self.staff.label()))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.with_layout(Layout::top_down(Align::Center), |ui| {
                    ui.add_space(20.0);
                    for (idx, (tex, wmm, hmm)) in pages.iter().enumerate() {
                        let w = *wmm * crate::PX_PER_MM * zoom;
                        let h = *hmm * crate::PX_PER_MM * zoom;
                        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
                        let painter = ui.painter();
                        painter.rect_filled(rect.translate(Vec2::new(0.0, 6.0)).expand(7.0), 10.0, Color32::from_black_alpha(115));
                        painter.rect_filled(rect.expand(1.0), 3.0, Color32::from_white_alpha(22));
                        painter.image(*tex, rect, Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)), Color32::WHITE);

                        if let Some(stop) = current_stop {
                            if stop.page == idx {
                                let sx = if stop.center { (stop.x_mm + stop.x_end_mm) * 0.5 } else { stop.x_mm };
                                let x = rect.left() + (sx as f32 / *wmm) * w;
                                let x1 = rect.left() + (stop.x_mm as f32 / *wmm) * w;
                                let x2 = rect.left() + (stop.x_end_mm as f32 / *wmm) * w;
                                let y1 = rect.top() + (stop.y_top_mm as f32 / *hmm) * h;
                                let y2 = rect.top() + (stop.y_bottom_mm as f32 / *hmm) * h;
                                painter.rect_filled(Rect::from_min_max(Pos2::new(x1, y1), Pos2::new(x2, y2)), 2.0, Color32::from_rgba_unmultiplied(228, 162, 98, 36));
                                painter.line_segment([Pos2::new(x, y1), Pos2::new(x, y2)], Stroke::new(2.0, Color32::from_rgb(200, 124, 64)));
                                painter.circle_filled(Pos2::new(x, y1), 3.4, Color32::from_rgb(200, 124, 64));
                                if scroll_key == Some((stop.page, stop.system)) {
                                    ui.scroll_to_rect(Rect::from_min_max(Pos2::new(rect.left(), y1 - 14.0), Pos2::new(rect.right(), y2 + 14.0)), Some(Align::Center));
                                }
                            }
                        }
                        // page number sits in a quiet dark pill instead of on the paper
                        let badge = Rect::from_min_size(rect.left_top() + Vec2::new(10.0, 10.0), Vec2::new(42.0, 20.0));
                        painter.rect_filled(badge, 6.0, Color32::from_rgba_unmultiplied(20, 23, 28, 190));
                        painter.text(badge.center(), Align2::CENTER_CENTER, format!("{} / {}", idx + 1, total_pages), FontId::new(10.0, FontFamily::Monospace), Color32::from_rgb(224, 226, 230));

                        if resp.clicked() {
                            if let Some(pointer) = resp.interact_pointer_pos() {
                                let mm_x = ((pointer.x - rect.left()) / w) as f64 * *wmm as f64;
                                let mm_y = ((pointer.y - rect.top()) / h) as f64 * *hmm as f64;
                                let mut best: Option<(f64, f64)> = None;
                                for s in &timeline.stops {
                                    if s.page != idx { continue; }
                                    let dx = s.x_mm - mm_x;
                                    let dy = (s.y_top_mm + s.y_bottom_mm) * 0.5 - mm_y;
                                    let d = dx * dx + dy * dy * 4.0;
                                    if best.map(|(bd, _)| d < bd).unwrap_or(true) {
                                        best = Some((d, s.t_sec));
                                    }
                                }
                                if let Some((_, t)) = best {
                                    seek_request = Some(t);
                                }
                            }
                        }
                        ui.add_space(24.0);
                    }
                });
            });
        if let Some(t) = seek_request {
            self.seek_to(t);
        }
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
                ui.add_space(((ui.available_height() - 520.0) * 0.28).clamp(14.0, 46.0));
                ui.allocate_ui_with_layout(Vec2::new(w, 10.0), Layout::top_down(Align::Center), |ui| {
                    // emblem
                    let (badge, _) = ui.allocate_exact_size(Vec2::new(52.0, 52.0), Sense::hover());
                    ui.painter().circle_filled(badge.center(), 28.0, with_alpha(ACCENT, 22));
                    ui.painter().circle_filled(badge.center(), 23.0, ACCENT);
                    paint_icon(ui.painter(), badge.center(), 26.0, Icon::Tone, ACCENT_DARK, 2.2);
                    ui.add_space(12.0);
                    ui.label(eyebrow("本地多轨练习台", ACCENT));
                    ui.add_space(6.0);
                    ui.label(bold("把乐队放进同一个播放器。", 30.0, TEXT));
                    ui.add_space(5.0);
                    ui.label(RichText::new("打开 Guitar Pro 乐谱，逐轨练习。每条音轨拥有独立的音色、静音、独奏与音量。").size(13.0).color(MUTED));
                    ui.add_space(20.0);
                    if accent_button(ui, "打开乐谱", Vec2::new(212.0, 50.0), 15.0, true).clicked() {
                        open_clicked = true;
                    }
                    ui.add_space(9.0);
                    ui.label(RichText::new("或将  .gp  /  .gpx  /  .gpif  文件拖到窗口任意位置").size(11.5).color(MUTED_2));
                    ui.add_space(4.0);
                    ui.label(RichText::new("Ctrl + O 快速打开").size(10.5).color(FAINT));
                    ui.add_space(22.0);

                    // three capability cards
                    let gap = 10.0;
                    let cw = ((w - gap * 2.0) / 3.0).floor();
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        welcome_feature(ui, cw, Icon::Mixer, "逐轨混音", "独立调节每条音轨的音色、音量与声像");
                        welcome_feature(ui, cw, Icon::Sliders, "RSE 效果链", "按音轨编辑 GP8 预设，自由增删、重排与塑形");
                        welcome_feature(ui, cw, Icon::Input, "LINE-IN 输入", "接入麦克风或吉他，控制增益、噪声门与监听");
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
                    if let Some(doc) = &self.current {
                        let solo = self.mix.iter().filter(|t| t.solo).count();
                        let muted = self.mix.iter().filter(|t| t.mute).count();
                        let mut extra = String::new();
                        if solo > 0 {
                            extra.push_str(&format!("  ·  {solo} 独奏"));
                        } else if muted > 0 {
                            extra.push_str(&format!("  ·  {muted} 静音"));
                        }
                        let view_track = self.mix.get(self.track).map(|t| t.name.clone()).unwrap_or_default();
                        ui.label(RichText::new(format!("{}  ·  {} 小节  ·  {} 轨  ·  {} 拍位{}", doc.info.format, doc.info.bars, doc.info.tracks.len(), doc.timeline.stops.len(), extra)).size(10.5).color(MUTED_2));
                        ui.label(RichText::new("·").size(10.5).color(FAINT));
                        ui.label(RichText::new(format!("谱面：{}. {}", self.track + 1, view_track)).size(10.5).color(MUTED));
                    } else {
                        ui.label(RichText::new("就绪  ·  所有乐谱与音频都在本机处理").size(10.5).color(MUTED_2));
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

    // ------------------------------------------------------------- floating dialogs
    pub(crate) fn popup(&mut self, ctx: &egui::Context) {
        if self.about {
            let mut open = true;
            let frame = Frame::NONE.fill(SURFACE_1).stroke(Stroke::new(1.0, LINE_STRONG)).corner_radius(12).inner_margin(Margin::symmetric(18, 16));
            egui::Window::new("关于 GP Studio").open(&mut open).collapsible(false).resizable(false).frame(frame).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.set_width(430.0);
                let (mark, _) = ui.allocate_exact_size(Vec2::new(38.0, 38.0), Sense::hover());
                ui.painter().rect_filled(mark, 11.0, ACCENT);
                let g = ui.painter().layout_no_wrap("GP".to_owned(), bold_font(15.0), ACCENT_DARK);
                ui.painter().galley((mark.center() - g.size() * 0.5).round(), g, ACCENT_DARK);
                ui.add_space(4.0);
                ui.label(bold("GP Studio", 19.0, TEXT));
                ui.label(RichText::new("本地优先的 Guitar Pro 多轨乐谱阅读与跟弹工具。").size(12.5).color(MUTED));
                ui.add_space(10.0);
                ui.label(RichText::new("乐谱由 Rust GPIF 解析、布局与 SVG 渲染；音频由 RustySynth、GeneralUser GS 2.0.3 与 cpal 驱动。每条音轨可独立设置音色、静音、独奏、音量与声像。").size(12.0).color(TEXT_SOFT));
                ui.add_space(8.0);
                ui.label(RichText::new("支持 .gp（ZIP + GPIF）、.gpx 与裸 .gpif。旧版 .gp3 / .gp4 / .gp5 二进制格式尚未接入。").size(11.5).color(MUTED));
                ui.add_space(8.0);
                ui.label(RichText::new("GeneralUser GS 许可证见 assets/GeneralUser-GS-LICENSE.txt。").size(11.0).color(MUTED_2));
                ui.add_space(4.0);
                ui.label(RichText::new("MIT License · 2026 HyperF004").size(11.0).color(MUTED_2));
            });
            if !open {
                self.about = false;
            }
        }
        if let Some(err) = self.error.clone() {
            let mut open = true;
            let frame = Frame::NONE.fill(SURFACE_1).stroke(Stroke::new(1.0, LINE_STRONG)).corner_radius(12).inner_margin(Margin::symmetric(18, 16));
            egui::Window::new("打不开这份乐谱").open(&mut open).collapsible(false).resizable(false).frame(frame).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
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
                let frame = Frame::NONE.fill(SURFACE_1).stroke(Stroke::new(1.0, LINE_STRONG)).corner_radius(12).inner_margin(Margin::symmetric(18, 16));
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
        if let Some((text, at)) = &self.notice {
            if at.elapsed() < Duration::from_secs(3) {
                egui::Area::new(egui::Id::unique("gpstudio-toast")).anchor(Align2::CENTER_BOTTOM, [0.0, -42.0]).show(ctx, |ui| {
                    Frame::NONE
                        .fill(SURFACE_3)
                        .stroke(Stroke::new(1.0, LINE_STRONG))
                        .corner_radius(10)
                        .inner_margin(Margin::symmetric(16, 9))
                        .shadow(egui::epaint::Shadow { offset: [0, 5], blur: 16, spread: 0, color: Color32::from_black_alpha(110) })
                        .show(ui, |ui| {
                            ui.add(egui::Label::new(RichText::new(text).size(12.0).color(TEXT)).wrap_mode(egui::TextWrapMode::Extend));
                        });
                });
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
    }
}

fn welcome_feature(ui: &mut egui::Ui, width: f32, icon: Icon, title: &str, description: &str) {
    Frame::NONE
        .fill(SURFACE_1)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(12)
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(width - 30.0);
            ui.set_min_height(82.0);
            ui.vertical(|ui| {
                ui.set_width(width - 30.0);
                let (tile, _) = ui.allocate_exact_size(Vec2::new(28.0, 28.0), Sense::hover());
                ui.painter().rect_filled(tile, 8.0, ACCENT_SOFT);
                paint_icon(ui.painter(), tile.center(), 17.0, icon, ACCENT, 1.7);
                ui.add_space(7.0);
                ui.label(bold(title, 13.5, TEXT));
                ui.add_space(2.0);
                ui.add(egui::Label::new(RichText::new(description).size(11.0).color(MUTED)).wrap());
            });
        });
}

fn recent_row(ui: &mut egui::Ui, width: f32, title: &str, artist: &str, bars: usize, format: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 50.0), Sense::click());
    let hovered = resp.hovered();
    let fill = if hovered { SURFACE_3 } else { SURFACE_2 };
    let border = if hovered { LINE_STRONG } else { LINE };
    ui.painter().rect_filled(rect, 10.0, fill);
    ui.painter().rect_stroke(rect.shrink(0.5), 10.0, Stroke::new(1.0, border), StrokeKind::Inside);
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
