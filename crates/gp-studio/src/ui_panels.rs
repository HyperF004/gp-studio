//! Focused sidebar workspaces: library, mixer, tone/FX, LINE-IN and plugins.
//! Only one is visible at a time beside the slim navigation rail.

use std::time::Duration;

use eframe::egui::{self, Align, Color32, FontFamily, FontId, Frame, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2};

use crate::linein;
use crate::score::DocInfo;
use crate::ui_shell::{InputView, WorkspaceTab, DRAWER_W};
use crate::ui_theme::*;
use crate::ui_widgets::*;
use crate::GpStudio;

fn font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

fn drawer_heading(ui: &mut Ui, title: &str, badge: Option<String>, subtitle: &str) {
    ui.horizontal(|ui| {
        ui.label(bold(title, 18.0, TEXT));
        if let Some(badge) = badge {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(badge).size(11.0).color(MUTED_2));
            });
        }
    });
    ui.add_space(2.0);
    ui.label(RichText::new(subtitle).size(11.5).color(MUTED_2));
}

fn eyebrow_label(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(10.5).color(MUTED_2).strong());
}

fn pill(ui: &mut Ui, label: &str, fill: Color32, stroke: Color32, fg: Color32, dot: Color32) {
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font(10.5), fg);
    let size = Vec2::new(galley.size().x + 30.0, 23.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, 7.0, fill);
    ui.painter().rect_stroke(rect.shrink(0.5), 7.0, Stroke::new(1.0, stroke), StrokeKind::Inside);
    ui.painter().circle_filled(Pos2::new(rect.left() + 11.0, rect.center().y), 2.8, dot);
    ui.painter().galley(Pos2::new(rect.left() + 19.0, rect.center().y - galley.size().y * 0.5), galley, fg);
}

fn empty_card(ui: &mut Ui, title: &str, line1: &str, line2: &str, min_h: f32) {
    Frame::NONE.fill(SURFACE_2).stroke(Stroke::new(1.0, LINE)).corner_radius(12).inner_margin(Margin::symmetric(16, 22)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.set_min_height(min_h);
        ui.vertical_centered(|ui| {
            ui.add_space((min_h * 0.22).max(8.0));
            ui.label(bold(title, 13.5, TEXT_SOFT));
            ui.add_space(4.0);
            ui.label(RichText::new(line1).size(11.5).color(MUTED));
            ui.label(RichText::new(line2).size(11.5).color(MUTED_2));
        });
    });
}

fn library_card(ui: &mut Ui, index: usize, item: &DocInfo, active: bool) -> (bool, bool) {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 58.0), Sense::click());
    let remove_rect = Rect::from_center_size(Pos2::new(rect.right() - 20.0, rect.center().y), Vec2::splat(26.0));
    let remove_resp = ui.interact(remove_rect, ui.scope_id().with(("gp-library-remove", index)), Sense::click());
    let hovered = resp.hovered() && !remove_resp.hovered();
    let fill = if active { SURFACE_3 } else if hovered { SURFACE_3 } else { SURFACE_2 };
    let border = if active { ACCENT_LINE } else if hovered { LINE_STRONG } else { LINE };
    ui.painter().rect_filled(rect, 11.0, fill);
    ui.painter().rect_stroke(rect.shrink(0.5), 11.0, Stroke::new(1.0, border), StrokeKind::Inside);
    if active {
        let bar = Rect::from_min_max(Pos2::new(rect.left(), rect.top() + 13.0), Pos2::new(rect.left() + 3.0, rect.bottom() - 13.0));
        ui.painter().rect_filled(bar, 1.5, ACCENT);
    }
    let title_color = if active { TEXT } else { TEXT_SOFT };
    let tg = fit_galley(ui.painter(), &item.title, FontId::new(13.5, FontFamily::Name(FAMILY_BOLD.into())), title_color, rect.width() - 64.0);
    ui.painter().galley(Pos2::new(rect.left() + 15.0, rect.top() + 9.0), tg, title_color);
    // metadata line: format chip + bars (+ artist if there is room)
    let fmt_text = item.format.to_uppercase();
    let fg = ui.painter().layout_no_wrap(fmt_text, FontId::new(9.5, FontFamily::Name(FAMILY_BOLD.into())), ACCENT);
    let fx = rect.left() + 15.0;
    let fy = rect.bottom() - 20.0;
    let fw = fg.size().x;
    ui.painter().galley(Pos2::new(fx, fy), fg, ACCENT);
    let mut extra = format!("  ·  {} 小节", item.bars);
    if !item.artist.trim().is_empty() {
        extra.push_str(&format!("  ·  {}", item.artist.trim()));
    }
    let mg = fit_galley(ui.painter(), &extra, font(10.5), MUTED_2, (rect.width() - 62.0 - fw).max(40.0));
    ui.painter().galley(Pos2::new(fx + fw, fy), mg, MUTED_2);
    // remove affordance
    if remove_resp.hovered() {
        ui.painter().rect_filled(remove_rect, 6.0, RED_SOFT);
    }
    paint_icon(ui.painter(), remove_rect.center(), 13.0, Icon::Close, if remove_resp.hovered() { RED } else { MUTED_2 }, 1.6);
    if remove_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let _ = remove_resp.clone().on_hover_text("从乐谱库移除");
    if resp.hovered() && !remove_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    (resp.clicked() && !remove_resp.hovered(), remove_resp.clicked())
}

fn header_dot_label(ui: &mut Ui, text: &str, ready: bool) {
    let color = if ready { GREEN } else { MUTED_2 };
    let (d, _) = ui.allocate_exact_size(Vec2::new(9.0, 18.0), Sense::hover());
    ui.painter().circle_filled(d.center(), 3.0, color);
    ui.label(RichText::new(text).size(11.0).color(color));
}

fn gain_row(ui: &mut Ui, label: &str, norm: &mut f32, width: f32, enabled: bool, dim: bool, format: impl Fn(f32) -> String) -> bool {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.allocate_ui_with_layout(Vec2::new(52.0, 18.0), Layout::left_to_right(Align::Center), |ui| {
            ui.label(RichText::new(label).size(11.5).color(if enabled { MUTED } else { MUTED_2 }));
        });
        let r = flat_slider(ui, norm, width, 20.0, enabled, dim);
        let changed = r.changed();
        ui.label(mono(format(*norm), 10.5, if enabled { TEXT_SOFT } else { MUTED_2 }));
        changed
    }).inner
}

fn gain_db_text(db: f32) -> String {
    if db.abs() < 0.05 {
        "0.0 dB".to_owned()
    } else if db > 0.0 {
        format!("+{db:.1} dB")
    } else {
        format!("{db:.1} dB")
    }
}

fn meter_row(ui: &mut Ui, label: &str, level: f32, width: f32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 7.0;
        ui.allocate_ui_with_layout(Vec2::new(28.0, 16.0), Layout::left_to_right(Align::Center), |ui| {
            ui.label(RichText::new(label).size(11.0).color(MUTED));
        });
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 8.0), Sense::hover());
        ui.painter().rect_filled(rect, 3.0, SURFACE_0);
        let level = if level.is_finite() { level.clamp(0.0, 1.0) } else { 0.0 };
        if level > 0.0 {
            let fill = Rect::from_min_max(rect.min, Pos2::new(rect.left() + rect.width() * level, rect.max.y));
            let color = if level >= 0.98 { RED } else if level >= 0.8 { AMBER } else { GREEN };
            ui.painter().rect_filled(fill, 3.0, color);
        }
        let db = linein::linear_to_db(level);
        let text = if level <= 1e-5 || !db.is_finite() { "-∞ dB".to_owned() } else { format!("{db:.1} dB") };
        ui.label(mono(text, 10.0, MUTED));
    });
}

fn seg_button(ui: &mut Ui, label: &str, selected: bool, size: Vec2) -> bool {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let hovered = resp.hovered();
    let (fill, border, fg) = if selected {
        (ACCENT_SOFT, ACCENT_LINE, ACCENT)
    } else if hovered {
        (SURFACE_3, LINE_STRONG, TEXT)
    } else {
        (SURFACE_2, LINE, MUTED)
    };
    ui.painter().rect_filled(rect, 8.0, fill);
    ui.painter().rect_stroke(rect.shrink(0.5), 8.0, Stroke::new(1.0, border), StrokeKind::Inside);
    let g = ui.painter().layout_no_wrap(label.to_owned(), FontId::new(12.0, FontFamily::Name(FAMILY_BOLD.into())), fg);
    ui.painter().galley((rect.center() - g.size() * 0.5).round(), g, fg);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.clicked()
}

impl GpStudio {
    pub(crate) fn drawer_panel(&mut self, ui: &mut egui::Ui, tab: WorkspaceTab) {
        egui::Panel::left("gp-drawer")
            .exact_size(DRAWER_W)
            .resizable(false)
            .frame(Frame::NONE.fill(SURFACE_1).inner_margin(Margin::symmetric(16, 14)))
            .show(ui, |ui| match tab {
                WorkspaceTab::Library => self.library_panel(ui),
                WorkspaceTab::Mixer => self.mixer_panel(ui),
                WorkspaceTab::Tone => self.tone_panel(ui),
                WorkspaceTab::Input => self.input_panel(ui),
            });
    }

    // ============================================================ library
    fn library_panel(&mut self, ui: &mut Ui) {
        let count = self.library.len();
        drawer_heading(ui, "乐谱库", Some(format!("{count} 份")), "打开最近练习的乐谱，或从本机选择新文件。");
        ui.add_space(12.0);
        let w = ui.available_width();
        let opened = accent_button(ui, "+  打开乐谱", Vec2::new(w, 38.0), 13.0, true).on_hover_text("打开 Guitar Pro 乐谱（Ctrl + O）").clicked();
        ui.add_space(12.0);
        let mut pick: Option<std::path::PathBuf> = None;
        let mut remove: Option<std::path::PathBuf> = None;
        let current_path = self.current.as_ref().map(|d| d.info.path.clone());
        egui::ScrollArea::vertical().id_salt("gp-library-scroll").auto_shrink([false, false]).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if self.library.is_empty() {
                empty_card(ui, "还没有最近乐谱", "点击上方「打开乐谱」，", "或把 .gp / .gpx / .gpif 拖进窗口。", 150.0);
            } else {
                for (index, item) in self.library.iter().enumerate() {
                    let active = current_path.as_deref() == Some(item.path.as_path());
                    let (clicked, removed) = library_card(ui, index, item, active);
                    if removed {
                        remove = Some(item.path.clone());
                    } else if clicked {
                        pick = Some(item.path.clone());
                    }
                    ui.add_space(7.0);
                }
            }
        });
        if let Some(path) = remove {
            self.library.retain(|d| d.path != path);
            crate::save_library(&self.library);
            if self.current.as_ref().map(|d| &d.info.path) == Some(&path) {
                self.pause();
                self.current = None;
                self.mix.clear();
            }
        }
        if let Some(path) = pick {
            self.open_dialog_path(ui.ctx(), path);
        }
        if opened {
            self.open_dialog(ui.ctx());
        }
    }

    // ============================================================ mixer
    fn mixer_panel(&mut self, ui: &mut Ui) {
        let count = self.mix.len();
        let any_solo = self.mix.iter().any(|t| t.solo);
        let mut select_track: Option<usize> = None;
        drawer_heading(ui, "混音台", Some(format!("{count} 轨")), "点击轨道名切换谱面；M 静音，S 独奏。");
        ui.add_space(12.0);
        if self.mix.is_empty() {
            empty_card(ui, "尚未打开乐谱", "打开乐谱后，这里会列出每条音轨，", "可分别调节音色、音量与声像。", 160.0);
            return;
        }
        egui::ScrollArea::vertical().id_salt("gp-mixer-scroll").auto_shrink([false, false]).show(ui, |ui| {
            ui.set_width(ui.available_width());
            for i in 0..self.mix.len() {
                let active = i == self.track;
                let audible = self.mix[i].audible(any_solo);
                let color = crate::TRACK_COLORS[i % crate::TRACK_COLORS.len()];
                let card_fill = if active { Color32::from_rgb(31, 35, 43) } else { SURFACE_2 };
                let card_stroke = if active { Stroke::new(1.0, ACCENT_LINE) } else { Stroke::new(1.0, LINE) };
                Frame::NONE.fill(card_fill).stroke(card_stroke).corner_radius(12).inner_margin(Margin::symmetric(11, 10)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 5.0);
                    let track = &mut self.mix[i];
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let (dot, _) = ui.allocate_exact_size(Vec2::new(11.0, 24.0), Sense::hover());
                        if audible {
                            ui.painter().circle_filled(dot.center(), 4.0, color);
                        } else {
                            ui.painter().circle_stroke(dot.center(), 3.4, Stroke::new(1.3, FAINT));
                        }
                        ui.label(mono(format!("{:02}", i + 1), 10.0, MUTED_2));
                        let name_color = if active { TEXT } else if audible { TEXT_SOFT } else { MUTED_2 };
                        let name_resp = ui.add(egui::Label::new(bold(track.name.clone(), 13.0, name_color)).truncate().sense(Sense::click())).on_hover_text("点击切换显示这条音轨的谱面");
                        if name_resp.clicked() {
                            select_track = Some(i);
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            if crate::ui_shell::letter_toggle(ui, "S", track.solo, ACCENT, "独奏：只听带 S 的音轨").clicked() {
                                track.solo = !track.solo;
                                self.shell.reset_mix = true;
                            }
                            if crate::ui_shell::letter_toggle(ui, "M", track.mute, RED, "静音这条音轨").clicked() {
                                track.mute = !track.mute;
                                self.shell.reset_mix = true;
                            }
                        });
                    });
                    if track.drum {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("鼓组").size(11.0).color(MUTED));
                            ui.label(RichText::new("·  通用 MIDI 打击乐").size(10.5).color(MUTED_2));
                        });
                    } else {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(RichText::new("音色").size(11.0).color(MUTED));
                            let cw = (ui.available_width() - 4.0).max(110.0);
                            egui::ComboBox::from_id_salt(("gp-mixer-inst", i)).width(cw).selected_text(RichText::new(track.instrument.as_str()).size(11.5)).show_ui(ui, |ui| {
                                for (group, items) in crate::score::INSTRUMENT_GROUPS {
                                    ui.label(RichText::new(*group).size(10.5).strong().color(ACCENT));
                                    for (program, label) in *items {
                                        if ui.selectable_value(&mut track.program, *program, *label).changed() {
                                            track.instrument = (*label).to_string();
                                            self.shell.reset_mix = true;
                                        }
                                    }
                                    ui.separator();
                                }
                            });
                        });
                    }
                    // volume
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.allocate_ui_with_layout(Vec2::new(28.0, 18.0), Layout::left_to_right(Align::Center), |ui| {
                            ui.label(RichText::new("音量").size(11.0).color(MUTED));
                        });
                        let sw = (ui.available_width() - 42.0).max(60.0);
                        let vr = flat_slider(ui, &mut track.volume, sw, 20.0, true, false);
                        let changed = vr.changed();
                        let _ = vr.on_hover_text(format!("音量 {:.0}%", track.volume * 100.0));
                        if changed {
                            self.shell.live_mix = true;
                        }
                        ui.label(mono(format!("{:.0}%", track.volume * 100.0), 10.5, MUTED));
                    });
                    // pan
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.allocate_ui_with_layout(Vec2::new(28.0, 18.0), Layout::left_to_right(Align::Center), |ui| {
                            ui.label(RichText::new("声像").size(11.0).color(MUTED));
                        });
                        let sw = (ui.available_width() - 42.0).max(60.0);
                        let pr = flat_slider(ui, &mut track.pan, sw, 20.0, true, false);
                        let changed = pr.changed();
                        let pos_text = if track.pan < 0.49 { format!("L{:.0}", (0.5 - track.pan) * 200.0) } else if track.pan > 0.51 { format!("R{:.0}", (track.pan - 0.5) * 200.0) } else { "居中".to_owned() };
                        let _ = pr.on_hover_text(format!("声像：{pos_text}"));
                        if changed {
                            self.shell.live_mix = true;
                        }
                        ui.label(mono(pos_text, 10.5, MUTED));
                    });
                });
                ui.add_space(8.0);
            }
        });
        if let Some(i) = select_track {
            self.shell.switch_track = Some(i);
        }
    }

    // ============================================================ tone / RSE
    fn tone_panel(&mut self, ui: &mut Ui) {
        let mut request_mode: Option<bool> = None;
        let mut open_fx = false;
        drawer_heading(ui, "音源与效果", None, "选择采样音源，塑造每条音轨的音色。");
        ui.add_space(12.0);
        egui::ScrollArea::vertical().id_salt("gp-tone-scroll").auto_shrink([false, false]).show(ui, |ui| {
            ui.set_width(ui.available_width());
            eyebrow_label(ui, "采样音源");
            ui.add_space(6.0);
            let mut enabled = self.rse_enabled;
            Frame::NONE.fill(SURFACE_2).stroke(Stroke::new(1.0, LINE)).corner_radius(12).inner_margin(Margin::symmetric(12, 11)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(bold("RSE 采样音色", 14.0, TEXT_SOFT));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if self.rse_enabled {
                            if self.rse_status.contains("未加载") {
                                pill(ui, "不可用", RED_SOFT, Color32::from_rgb(98, 52, 52), RED, RED);
                            } else if self.rse_status.is_empty() {
                                pill(ui, "等待音色库", SURFACE_3, LINE_STRONG, MUTED, MUTED_2);
                            } else {
                                pill(ui, "启用中", GREEN_SOFT, Color32::from_rgb(48, 92, 72), GREEN, GREEN);
                            }
                        } else {
                            pill(ui, "SoundFont", SURFACE_3, LINE_STRONG, MUTED, MUTED_2);
                        }
                    });
                });
                ui.add_space(4.0);
                ui.label(RichText::new("持续音使用真实采样，鼓组与未映射音轨由 SoundFont 发声。").size(11.5).color(MUTED));
                ui.add_space(9.0);
                if toggle_chip(ui, "启用 RSE 采样", &mut enabled, true, "在 RSE 采样与 GeneralUser GS SoundFont 之间切换") {
                    request_mode = Some(enabled);
                }
                ui.add_space(6.0);
                let detail = if self.rse_status.is_empty() { "打开带 RSE 音色库的乐谱后即可启用。".to_owned() } else { self.rse_status.clone() };
                let dcolor = if self.rse_status.contains("未加载") { AMBER } else { MUTED_2 };
                ui.label(RichText::new(detail).size(10.5).color(dcolor));
                ui.add_space(3.0);
                ui.horizontal(|ui| {
                    let (ir, _) = ui.allocate_exact_size(Vec2::new(15.0, 15.0), Sense::hover());
                    paint_icon(ui.painter(), ir.center(), 13.0, Icon::Info, MUTED_2, 1.4);
                    ui.label(RichText::new("采样以 AMAudio 语义解码").size(10.5).color(MUTED_2)).on_hover_text("AMAudio 语义：smpl 循环点、cue 起点、音高/增益修正，支持 ±24 半音。\nRSE 采样不可用时，音轨仍由 SoundFont 发声。");
                });
            });

            ui.add_space(16.0);
            eyebrow_label(ui, "当前音轨效果链");
            ui.add_space(6.0);
            let len = self.mix.len();
            if len == 0 {
                empty_card(ui, "尚未打开乐谱", "打开乐谱后，可在这里为每条音轨", "编辑 GP8 预设与效果器链。", 140.0);
                return;
            }
            let ti = self.track.min(len - 1);
            let mapped_track = !self.mix[ti].drum && self.rse_status.contains("通道");
            let track_name = self.mix[ti].name.clone();
            let track_color = crate::TRACK_COLORS[ti % crate::TRACK_COLORS.len()];
            let track_drum = self.mix[ti].drum;
            let preset_name: Option<String> = self.rse_sounds.get(ti).and_then(|v| v.get(self.rse_sound_sel.get(ti).copied().unwrap_or(0))).map(|s| s.name.clone());
            Frame::NONE.fill(SURFACE_2).stroke(Stroke::new(1.0, LINE)).corner_radius(12).inner_margin(Margin::symmetric(12, 11)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 7.0;
                    let (dot, _) = ui.allocate_exact_size(Vec2::new(10.0, 24.0), Sense::hover());
                    ui.painter().circle_filled(dot.center(), 3.8, track_color);
                    ui.add(egui::Label::new(bold(format!("{}. {}", ti + 1, track_name), 13.5, TEXT_SOFT)).truncate());
                });
                if let Some(pn) = &preset_name {
                    if !pn.trim().is_empty() {
                        ui.label(RichText::new(format!("GP8 预设  ·  {}", truncate_chars(pn.trim(), 26))).size(10.5).color(MUTED_2));
                    }
                }
                ui.add_space(8.0);
                let blocks = self.rse_fx.get(ti).map(|v| v.len()).unwrap_or(0);
                if blocks == 0 {
                    ui.label(RichText::new("干声直出  ·  尚未添加效果器").size(11.5).color(MUTED));
                } else {
                    let mut preview: Vec<(String, bool, &'static str)> = Vec::new();
                    if let Some(specs) = self.rse_fx.get(ti) {
                        for spec in specs.iter() {
                            preview.push((crate::ui_fx::friendly_name(spec.display_name()).to_owned(), spec.bypass, spec.category()));
                        }
                    }
                    for (idx, (name, bypassed, cat)) in preview.iter().enumerate().take(4) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(mono(format!("{:02}", idx + 1), 9.5, MUTED_2));
                            ui.label(RichText::new(name).size(12.0).color(if *bypassed { MUTED_2 } else { TEXT_SOFT }));
                            if *bypassed {
                                ui.label(RichText::new("旁通").size(9.5).color(ACCENT));
                            }
                            let _ = cat;
                        });
                    }
                    if preview.len() > 4 {
                        ui.label(RichText::new(format!("+  另有 {} 个模块", preview.len() - 4)).size(10.5).color(MUTED_2));
                    }
                }
                ui.add_space(10.0);
                let bw = ui.available_width();
                if accent_button(ui, "打开音色工作台", Vec2::new(bw, 38.0), 13.0, true).on_hover_text(if blocks > 0 { "查看完整信号链，展开模块调节参数" } else { "打开效果器库，为这条音轨添加效果器" }).clicked() {
                    open_fx = true;
                }
                ui.add_space(6.0);
                if track_drum {
                    ui.label(RichText::new("鼓组不经过 RSE 效果链，仍由 SoundFont 打击乐发声。").size(10.5).color(MUTED_2));
                } else if !mapped_track {
                    ui.label(RichText::new("此音轨未映射 RSE 采样；效果链只作用于 RSE 声部。").size(10.5).color(AMBER));
                } else if !self.rse_enabled {
                    ui.label(RichText::new("调整模块或切换预设后，会自动启用 RSE 试听。").size(10.5).color(MUTED_2));
                } else {
                    ui.label(RichText::new(format!("{blocks} 个模块  ·  可在工作台中增删、重排与实时调节")).size(10.5).color(MUTED_2));
                }
            });
        });
        if let Some(enabled) = request_mode {
            self.set_rse_mode(enabled);
        }
        if open_fx {
            self.rse_fx_track = self.track.min(self.mix.len().saturating_sub(1));
            self.rse_fx_open = true;
        }
    }

    // ============================================================ input & plugins
    fn input_panel(&mut self, ui: &mut Ui) {
        drawer_heading(ui, "输入与插件", None, "实时乐器输入与本地扩展命令。");
        ui.add_space(11.0);
        let avail = ui.available_width();
        let seg_w = ((avail - 6.0) / 2.0).floor();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if seg_button(ui, "LINE-IN 输入", self.shell.input_view == InputView::LineIn, Vec2::new(seg_w, 32.0)) {
                self.shell.input_view = InputView::LineIn;
            }
            if seg_button(ui, "插件", self.shell.input_view == InputView::Plugins, Vec2::new(seg_w, 32.0)) {
                self.shell.input_view = InputView::Plugins;
            }
        });
        ui.add_space(12.0);
        match self.shell.input_view {
            InputView::LineIn => self.linein_panel(ui),
            InputView::Plugins => self.plugins_panel(ui),
        }
    }

    fn linein_panel(&mut self, ui: &mut Ui) {
        let running = self.audio.linein_is_running();
        egui::ScrollArea::vertical().id_salt("gp-linein-scroll").auto_shrink([false, false]).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let mut selected = self.linein_device;
            let mut devices = self.audio.linein_devices();
            let mut default_idx = self.audio.linein_default_device();
            let mut refresh = false;
            let mut toggle = false;

            Frame::NONE.fill(SURFACE_2).stroke(Stroke::new(1.0, LINE)).corner_radius(12).inner_margin(Margin::symmetric(12, 11)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(bold("输入设备", 13.5, TEXT_SOFT));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        header_dot_label(ui, if running { "运行中" } else { "未启用" }, running);
                    });
                });
                ui.add_space(8.0);
                if devices.is_empty() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("未发现输入设备").size(11.5).color(MUTED));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if icon_button(ui, Icon::Reset, 26.0, true, false, "重新枚举输入设备").clicked() {
                                refresh = true;
                            }
                        });
                    });
                } else {
                    if selected >= devices.len() {
                        selected = default_idx.unwrap_or(0).min(devices.len() - 1);
                    }
                    let selected_label = if Some(selected) == default_idx {
                        format!("{}（默认）", devices[selected])
                    } else {
                        devices[selected].clone()
                    };
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let cw = (ui.available_width() - 36.0).max(120.0);
                        egui::ComboBox::from_id_salt("linein-device").width(cw)
                            .selected_text(RichText::new(truncate_chars(&selected_label, 22)).size(11.5))
                            .show_ui(ui, |ui| {
                                for (idx, name) in devices.iter().enumerate() {
                                    let label = if Some(idx) == default_idx { format!("{name}（默认）") } else { name.clone() };
                                    ui.selectable_value(&mut selected, idx, label);
                                }
                            });
                        if icon_button(ui, Icon::Reset, 28.0, true, false, "重新枚举输入设备").clicked() {
                            refresh = true;
                        }
                    });
                }
                if refresh {
                    let previous_name = devices.get(selected).cloned();
                    devices = self.audio.linein_refresh();
                    let refreshed_default = self.audio.linein_default_device();
                    default_idx = refreshed_default;
                    selected = previous_name
                        .and_then(|name| devices.iter().position(|candidate| *candidate == name))
                        .unwrap_or_else(|| refreshed_default.unwrap_or(0).min(devices.len().saturating_sub(1)));
                }
                self.linein_device = selected;
                ui.add_space(10.0);
                let label = if running { "停止输入" } else { "启用输入" };
                let enabled = running || !devices.is_empty();
                let bw = ui.available_width();
                let resp = if running {
                    text_button(ui, label, Vec2::new(bw, 36.0), 12.5, ButtonTone::Soft, true)
                } else {
                    accent_button(ui, label, Vec2::new(bw, 36.0), 12.5, enabled)
                };
                let hint = if running { "停止采集并释放输入设备" } else if devices.is_empty() { "没有可用的输入设备" } else { "打开所选输入设备开始采集（监听默认关闭）" };
                if resp.on_hover_text(hint).clicked() {
                    toggle = true;
                }
            });
            if toggle {
                if running {
                    self.audio.linein_stop();
                } else if default_idx == Some(selected) {
                    let _ = self.audio.linein_start(linein::LineInDevice::Default);
                } else {
                    let _ = self.audio.linein_start(selected);
                }
            }
            if let Some(error) = self.audio.linein_error() {
                ui.add_space(6.0);
                ui.label(RichText::new(error).size(11.0).color(RED));
            }

            ui.add_space(10.0);
            let before = self.audio.linein_params();
            let mut params = before;
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                Frame::NONE.fill(SURFACE_2).stroke(Stroke::new(1.0, LINE)).corner_radius(12).inner_margin(Margin::symmetric(12, 11)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(bold("监听与增益", 13.5, TEXT_SOFT));
                    ui.add_space(7.0);
                    toggle_chip(ui, "监听输出", &mut params.monitor_enabled, true, "将输入信号输出到扬声器或耳机");
                    if params.monitor_enabled {
                        ui.add_space(4.0);
                        Frame::NONE.fill(AMBER_SOFT).corner_radius(7).inner_margin(Margin::symmetric(8, 6)).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new("监听可能产生啸叫（回授），建议使用耳机或降低增益。").size(10.5).color(Color32::from_rgb(232, 196, 148)));
                        });
                    }
                    ui.add_space(8.0);
                    let range = linein::GAIN_MAX_DB - linein::GAIN_MIN_DB;
                    let slider_w = (ui.available_width() - 118.0).clamp(88.0, 132.0);
                    let mut input_db = linein::linear_to_db(params.input_gain).clamp(linein::GAIN_MIN_DB, linein::GAIN_MAX_DB);
                    let mut in_norm = ((input_db - linein::GAIN_MIN_DB) / range).clamp(0.0, 1.0);
                    if gain_row(ui, "输入增益", &mut in_norm, slider_w, true, false, |v| gain_db_text(linein::GAIN_MIN_DB + v * range)) {
                        input_db = linein::GAIN_MIN_DB + in_norm * range;
                        params.input_gain = linein::db_to_linear(input_db);
                    }
                    let mut output_db = linein::linear_to_db(params.output_gain).clamp(linein::GAIN_MIN_DB, linein::GAIN_MAX_DB);
                    let mut out_norm = ((output_db - linein::GAIN_MIN_DB) / range).clamp(0.0, 1.0);
                    if gain_row(ui, "输出增益", &mut out_norm, slider_w, true, false, |v| gain_db_text(linein::GAIN_MIN_DB + v * range)) {
                        output_db = linein::GAIN_MIN_DB + out_norm * range;
                        params.output_gain = linein::db_to_linear(output_db);
                    }
                    ui.add_space(4.0);
                    let (hr, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
                    ui.painter().rect_filled(hr, 0.0, LINE);
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        toggle_chip(ui, "噪声门", &mut params.gate_enabled, true, "低于门限的输入会被静音，减少底噪");
                        toggle_chip(ui, "限幅器", &mut params.limiter_enabled, true, "限制监听输出峰值（仅监听时生效）");
                    });
                    ui.add_space(2.0);
                    let gate_active = params.gate_enabled;
                    let mut gate_norm = ((params.gate_threshold_db.clamp(-90.0, 0.0) + 90.0) / 90.0).clamp(0.0, 1.0);
                    if gain_row(ui, "门限", &mut gate_norm, slider_w, gate_active, !gate_active, |v| format!("{:.0} dB", -90.0 + v * 90.0)) {
                        params.gate_threshold_db = -90.0 + gate_norm * 90.0;
                    }
                });

                if params != before {
                    let monitor_changed = params.monitor_enabled != before.monitor_enabled;
                    let input_gain_changed = params.input_gain != before.input_gain;
                    let output_gain_changed = params.output_gain != before.output_gain;
                    let gate_changed = params.gate_enabled != before.gate_enabled || params.gate_threshold_db != before.gate_threshold_db;
                    let limiter_changed = params.limiter_enabled != before.limiter_enabled || params.limiter_threshold != before.limiter_threshold;
                    let changed_count = [monitor_changed, input_gain_changed, output_gain_changed, gate_changed, limiter_changed].iter().filter(|changed| **changed).count();
                    if changed_count == 1 {
                        if monitor_changed {
                            self.audio.linein_set_monitor(params.monitor_enabled);
                        } else if input_gain_changed {
                            self.audio.linein_set_input_gain(params.input_gain);
                        } else if output_gain_changed {
                            self.audio.linein_set_output_gain(params.output_gain);
                        } else if gate_changed {
                            self.audio.linein_set_gate(params.gate_enabled, params.gate_threshold_db);
                        } else if limiter_changed {
                            self.audio.linein_set_limiter(params.limiter_enabled, params.limiter_threshold);
                        }
                    } else {
                        self.audio.linein_set_params(params);
                    }
                }

                ui.add_space(10.0);
                Frame::NONE.fill(SURFACE_2).stroke(Stroke::new(1.0, LINE)).corner_radius(12).inner_margin(Margin::symmetric(12, 11)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(bold("输入 / 输出电平", 13.5, TEXT_SOFT));
                    ui.add_space(8.0);
                    let (input_level, output_level) = self.audio.linein_levels();
                    let meter_w = (ui.available_width() - 118.0).clamp(70.0, 132.0);
                    meter_row(ui, "输入", input_level, meter_w);
                    ui.add_space(5.0);
                    meter_row(ui, "输出", output_level, meter_w);
                });
            });
            if self.audio.linein_is_running() || params.monitor_enabled {
                ui.ctx().request_repaint_after(Duration::from_millis(50));
            }
        });
    }

    fn plugins_panel(&mut self, ui: &mut Ui) {
        let has_doc = self.current.is_some();
        let mut pending: Option<(usize, String)> = None;
        let mut reload = false;
        egui::ScrollArea::vertical().id_salt("gp-plugins-scroll").auto_shrink([false, false]).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(bold("本地插件", 13.5, TEXT_SOFT));
                ui.label(RichText::new(format!("{} 个", self.plugins.entries.len())).size(10.5).color(MUTED_2));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if soft_button(ui, "重新扫描", Vec2::new(76.0, 27.0), 11.0, true).on_hover_text("重新扫描 plugins/ 目录").clicked() {
                        reload = true;
                    }
                });
            });
            ui.add_space(8.0);
            if self.plugins.entries.is_empty() {
                Frame::NONE.fill(SURFACE_2).stroke(Stroke::new(1.0, LINE)).corner_radius(12).inner_margin(Margin::symmetric(14, 14)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(bold("尚未安装插件", 13.0, TEXT_SOFT));
                    ui.add_space(3.0);
                    ui.label(RichText::new("把插件放进 plugins/ 目录，然后点击「重新扫描」。").size(11.5).color(MUTED));
                });
            } else {
                for index in 0..self.plugins.entries.len() {
                    let entry = &self.plugins.entries[index];
                    Frame::NONE.fill(SURFACE_2).stroke(Stroke::new(1.0, LINE)).corner_radius(12).inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(bold(entry.name.clone(), 13.5, TEXT_SOFT));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(mono(format!("v{}", entry.version), 10.0, MUTED_2));
                            });
                        });
                        ui.add_space(3.0);
                        let state_color = if entry.ready { GREEN } else { MUTED_2 };
                        let state_resp = ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            let (d, _) = ui.allocate_exact_size(Vec2::new(9.0, 16.0), Sense::hover());
                            ui.painter().circle_filled(d.center(), 3.0, state_color);
                            ui.label(RichText::new(&entry.state).size(11.0).color(state_color));
                        }).response;
                        if !entry.detail.is_empty() {
                            let _ = state_resp.on_hover_text(&entry.detail);
                        }
                        if entry.ready && !entry.commands.is_empty() {
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                                for command in &entry.commands {
                                    let label = crate::plugins::command_label(command);
                                    let resp = soft_button(ui, label, Vec2::new(64.0, 28.0), 11.5, has_doc);
                                    let resp = if has_doc { resp.on_hover_text(format!("运行 {}", entry.name)) } else { resp.on_hover_text("先打开一个乐谱文件") };
                                    if resp.clicked() {
                                        pending = Some((index, command.clone()));
                                    }
                                }
                            });
                            if !has_doc {
                                ui.add_space(4.0);
                                ui.label(RichText::new("打开乐谱后即可运行插件命令。").size(10.5).color(MUTED_2));
                            }
                        }
                    });
                    ui.add_space(8.0);
                }
            }
            if let Some(error) = &self.plugins.error {
                ui.add_space(2.0);
                ui.label(RichText::new(error.clone()).size(11.0).color(RED));
            }
        });
        if reload {
            self.plugins.reload();
        }
        if let Some((index, command)) = pending {
            let plugin_name = self.plugins.entries.get(index).map(|e| e.name.clone()).unwrap_or_default();
            let names: Vec<String> = self.mix.iter().map(|m| m.name.clone()).collect();
            let document = self.current.as_ref().map(|doc| crate::plugins::document_info(doc, &names));
            match self.plugins.invoke(index, &command, document) {
                Ok(report) => {
                    self.plugins.report = Some(crate::plugins::PluginReport::new(&plugin_name, &command, report));
                    self.plugins.report_open = true;
                    self.plugins.error = None;
                }
                Err(message) => {
                    self.plugins.error = Some(format!("{} 失败：{message}", crate::plugins::command_label(&command)));
                }
            }
        }
    }
}
