//! Settings pages for library, mixer, LINE-IN and plugins.

mod linein_sidebar;
use std::time::Duration;

use eframe::egui::{self, Align, Color32, FontFamily, FontId, Frame, Layout, Margin, Pos2, Rect, RichText, Sense, Ui, Vec2};

use crate::linein;
use crate::score::DocInfo;
use crate::audio::LIVE_BOARD;
use crate::ui_shell::WorkspaceTab;
use crate::ui_theme::studio::*;
use crate::ui_widgets::*;
use crate::GpStudio;

fn font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

fn drawer_heading(ui: &mut Ui, title: &str, badge: Option<String>) {
    ui.horizontal(|ui| {
        ui.label(bold(title, 18.0, TEXT));
        if let Some(badge) = badge {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(badge).size(11.0).color(MUTED_2));
            });
        }
    });
}

fn empty_card(ui: &mut Ui, title: &str, min_h: f32) {
    Frame::NONE.fill(SURFACE_2).corner_radius(8).inner_margin(Margin::symmetric(16, 22)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.set_min_height(min_h);
        ui.vertical_centered(|ui| {
            ui.add_space((min_h * 0.3).max(16.0));
            ui.label(bold(title, 13.5, TEXT_SOFT));
            ui.add_space((min_h * 0.3).max(16.0));
        });
    });
}

fn library_card(ui: &mut Ui, index: usize, item: &DocInfo, active: bool) -> (bool, bool) {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 58.0), Sense::click());
    let remove_rect = Rect::from_center_size(Pos2::new(rect.right() - 20.0, rect.center().y), Vec2::splat(26.0));
    let remove_resp = ui.interact(remove_rect, ui.scope_id().with(("gp-library-remove", index)), Sense::click());
    let hovered = resp.hovered() && !remove_resp.hovered();
    let fill = if active { ACCENT_SOFT } else if hovered { SURFACE_3 } else { SURFACE_2 };
    ui.painter().rect_filled(rect, 6.0, fill);
    if active {
        let marker = Rect::from_center_size(rect.left_center() + Vec2::new(5.0, 0.0), Vec2::new(3.0, 26.0));
        ui.painter().rect_filled(marker, 2.0, ACCENT_HOVER);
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
    let remove_resp = remove_resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(if active { "关闭并从乐谱库移除，保留原文件" } else { "从乐谱库移除，保留原文件" });
    let clicked = resp.clicked() && !remove_resp.hovered();
    if !remove_resp.hovered() {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text_at_pointer(item.path.display().to_string());
    }
    (clicked, remove_resp.clicked())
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

impl GpStudio {
    // ============================================================ library
    pub(crate) fn library_panel(&mut self, ui: &mut Ui) {
        let count = self.library.len();
        drawer_heading(ui, "乐谱库", Some(format!("{count} 份")));
        ui.add_space(12.0);
        let w = ui.available_width();
        let opened = accent_button(ui, "+  打开乐谱", Vec2::new(w, 38.0), 13.0, true).clicked();
        ui.add_space(12.0);
        let mut pick: Option<std::path::PathBuf> = None;
        let mut remove: Option<std::path::PathBuf> = None;
        let current_path = self.current.as_ref().map(|d| d.info.path.clone());
        egui::ScrollArea::vertical().id_salt("gp-library-scroll").auto_shrink([false, false]).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if self.library.is_empty() {
                empty_card(ui, "还没有最近乐谱", 150.0);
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
            if self.current.as_ref().is_some_and(|d| d.info.path==path) {
                if !self.confirm_tab_discard(){return}
                self.shell.editor.reset_tab();
            }
            self.library.retain(|d| d.path != path);
            crate::save_library(&self.library);
            if self.current.as_ref().map(|d| &d.info.path) == Some(&path) {
                self.pause();
                self.current = None;
                self.mix.clear();
                self.audio.load_score_lanes(&[], None);
                if self.audio.linein_params().effect_track != Some(LIVE_BOARD) {
                    self.audio.linein_set_effect_track(None);
                }
                if self.fx_track != Some(LIVE_BOARD) { self.fx_track = None; }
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
    pub(crate) fn mixer_panel(&mut self, ui: &mut Ui) {
        let count = self.mix.len();
        drawer_heading(ui, "混音台", Some(format!("{count} 轨")));
        ui.add_space(12.0);
        if self.mix.is_empty() {
            empty_card(ui, "尚未打开乐谱", 160.0);
            return;
        }
        self.mixer_table(ui, None);
    }

    fn set_track_source(&mut self, i: usize, realistic: bool) {
        if realistic && !self.audio.lane_exists(i) {
            let slots: Vec<_> = (0..self.mix.len()).map(|j| j == i).collect();
            self.audio.resize_score_lanes(&slots);
            if !self.audio.lane_exists(i) {
                self.error = Some("无法初始化拟真吉他音源，请检查音频设备。".into());
                return;
            }
        }
        if realistic && !self.prefs.app.facet_enabled {
            // Enabling the engine from one card must not switch other tracks.
            for track in &mut self.mix {
                track.realistic = false;
            }
            self.prefs.app.facet_enabled = true;
            self.audio.set_facet_enabled(true);
        }
        self.mix[i].realistic = realistic;
        self.prefs_dirty_at = Some(std::time::Instant::now());
        self.shell.reset_mix = true;
    }

    pub(crate) fn mixer_table(&mut self, ui: &mut Ui, list_height: Option<f32>) {
        let dock = list_height.is_some();
        use crate::ui_shell::dock::scale;
        let n = self.mix.len();
        let mut shared = self.metro;
        let any_solo = self.mix.iter().any(|t| t.solo);
        let mut select_track: Option<usize> = None;
        let mut open_fx = None;
        let mut change_source = None;
        let mut mode = None;
        let mut rename = None;
        let editable = self.opening.is_none() && !self.shell.editor.busy();
        let mut toggle_visible: Option<usize> = None;
        // Identical widths keep controls aligned even with long instrument names.
        let widths = if dock {
            [194., 0., 0., 114., 84., 84.]
        } else {
            [146., 146., 56., 100., 84., 84.]
        };
        let strip_width = widths.iter().sum::<f32>() + 6. * 4.;
        let height = if dock { 17. } else { 30. };
        let cell = |ui: &mut Ui, col: usize, draw: &mut dyn FnMut(&mut Ui)| {
            ui.allocate_ui_with_layout(
                Vec2::new(widths[col], ui.spacing().interact_size.y.max(16.)),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_width(widths[col]);
                    draw(ui);
                },
            );
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.;
            ui.spacing_mut().interact_size.y = height;
            let columns: &[(usize, &str)] = if dock {
                &[(0, "音轨"), (3, ""), (4, "音量"), (5, "声像")]
            } else {
                &[
                    (0, "音轨"),
                    (3, "谱面 / 静音 / 独奏"),
                    (4, "音量"),
                    (5, "声像"),
                    (1, "音源 / 音色"),
                    (2, "效果"),
                ]
            };
            for &(col, heading) in columns {
                cell(ui, col, &mut |ui| {
                    ui.label(RichText::new(heading).size(11.).color(TRACK_CONTROL));
                    if col==0 && self.current.is_some() {
                        let enabled=self.opening.is_none() && !self.shell.editor.busy();
                        if ui.add_enabled(enabled,egui::Button::new(RichText::new("+ 新建音轨").size(11.).color(TRACK_CONTROL)).frame(false)).clicked(){
                            self.shell.editor.open_track_dialog();
                        }
                    }
                });
            }
            if dock {
                scale(ui);
            }
        });
        if !dock {
            ui.separator();
        }
        egui::ScrollArea::vertical()
            .id_salt(("gp-mixer-scroll", dock))
            .max_height(list_height.unwrap_or_else(|| ui.available_height()))
            .min_scrolled_height(list_height.unwrap_or(64.))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (i, track) in self.mix.iter_mut().enumerate() {
                    let active = i == self.track;
                    let dim = !track.audible(any_solo);
                    let guitar = self.prefs.app.facet_enabled && track.realistic && self.audio.meter_lanes.get(i) == Some(&true);
                    shared |= !guitar;
                    if dock && active {
                        let band = Rect::from_min_size(ui.cursor().min, Vec2::new(ui.available_width(), 31.));
                        if self.shell.editor.reveal_track(i) {ui.scroll_to_rect(band,None);}
                        ui.painter().rect_filled(band, 2., TRACK_ACTIVE);
                        ui.painter().rect_filled(Rect::from_min_size(band.min, Vec2::new(3., band.height())), 1., ACCENT);
                    }
                    let display_staff = track.display_staff();
                    let staff_control = |ui: &mut Ui, staff: &mut crate::score::StaffView| {
                        use crate::score::StaffView;
                        if track.default_staff == StaffView::Tab {
                            egui::ComboBox::from_id_salt(("track-staff", dock, i))
                                .width(178.)
                                .selected_text(display_staff.label())
                                .show_ui(ui, |ui| {
                                    for mode in [StaffView::Tab, StaffView::Notation, StaffView::Dual] {
                                        if ui.selectable_label(display_staff == mode, mode.label()).clicked() { *staff = mode; }
                                    }
                                });
                        } else {
                            ui.label(display_staff.label());
                        }
                    };
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.;
                        ui.spacing_mut().interact_size.y = 30.;
                        let mut options = None;
                        cell(ui, 0, &mut |ui| {
                            ui.add_space(4.);
                            ui.label(mono(format!("{:02}", i + 1), 11., MUTED_2));
                            let name = bold(
                                &track.name,
                                12.,
                                if dim {
                                    MUTED_2
                                } else if active {
                                    TEXT
                                } else {
                                    TEXT_SOFT
                                },
                            );
                            let span = ui.available_width() - if dock { 34. } else { 0. };
                            if ui
                                .add_sized([span, 28.], egui::Label::new(name).halign(Align::Min).truncate().sense(Sense::click()))
                                .on_hover_text(&track.name)
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                select_track = Some(i);
                            }
                            if dock {
                                options = Some(
                                    ui.add_sized([28., 28.], egui::Label::new(bold("···", 14., TRACK_CONTROL)).sense(Sense::click()))
                                        .on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("音轨设置"),
                                );
                            }
                        });
                        cell(ui, 3, &mut |ui| {
                            use crate::ui_shell::toggle_letter;
                            if toggle_letter(ui, "谱", track.visible, ACCENT_HOVER, TRACK_CONTROL)
                                .on_hover_text("显示或隐藏本轨谱面")
                                .clicked()
                            {
                                toggle_visible = Some(i);
                            }
                            if toggle_letter(ui, "M", track.mute, RED, TRACK_CONTROL).on_hover_text("静音").clicked() {
                                track.mute = !track.mute;
                                self.shell.reset_mix = true;
                            }
                            if toggle_letter(ui, "S", track.solo, AMBER, TRACK_CONTROL).on_hover_text("独奏").clicked() {
                                track.solo = !track.solo;
                                self.shell.reset_mix = true;
                            }
                        });
                        cell(ui, 4, &mut |ui| {
                            self.shell.live_mix |= mixer_knob(ui, &mut track.volume, MixerKnob::Volume).changed();
                        });
                        cell(ui, 5, &mut |ui| {
                            self.shell.live_mix |= mixer_knob(ui, &mut track.pan, MixerKnob::Pan).changed();
                        });

                        let mut details = |ui: &mut Ui| {
                            let mut field = |col: usize, label: &str, draw: &mut dyn FnMut(&mut Ui)| {
                                if dock {
                                    ui.horizontal(|ui| {
                                        if !label.is_empty() {
                                            ui.add_sized([44., 24.], egui::Label::new(RichText::new(label).color(MUTED)));
                                        }
                                        draw(ui);
                                    });
                                } else {
                                    cell(ui, col, draw);
                                }
                            };
                            if dock {
                                field(0, "模式", &mut |ui| {
                                    for (on, label) in [(true, "拟真"), (false, "MIDI")] {
                                        let button = egui::Button::new(label).selected(guitar == on);
                                        if ui.add_sized([86., 28.], button).clicked() && guitar != on {
                                            mode = Some((i, on));
                                        }
                                    }
                                });
                                field(0, "谱面", &mut |ui| staff_control(ui, &mut track.staff));
                            }
                            field(1, "音源", &mut |ui| {
                                if track.drum && !guitar {
                                    ui.label("鼓组");
                                } else if guitar {
                                    let old = self.audio.uses_geoff(i);
                                    let mut sampled = old;
                                    egui::ComboBox::from_id_salt(("guitar-source", i))
                                        .width(if dock { 178. } else { 140. })
                                        .selected_text(if sampled { "Geoff's DI" } else { "Facet" })
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(&mut sampled, false, "SONFORM Facet");
                                            ui.selectable_value(&mut sampled, true, "Geoff's Guitar DI");
                                        });
                                    if sampled != old {
                                        change_source = Some((i, sampled));
                                    }
                                } else {
                                    egui::ComboBox::from_id_salt(("gp-mixer-inst", i))
                                        .width(if dock { 178. } else { 140. })
                                        .truncate()
                                        .selected_text(RichText::new(track.instrument.as_str()).size(11.5))
                                        .show_ui(ui, |ui| {
                                            for (group, items) in crate::score::INSTRUMENT_GROUPS {
                                                ui.label(RichText::new(*group).size(10.5).strong().color(ACCENT));
                                                for (program, label) in *items {
                                                    if ui.selectable_value(&mut track.program, *program, *label).changed() {
                                                        track.instrument = (*label).to_string();
                                                        track.realistic = false;
                                                        self.shell.reset_mix = true;
                                                    }
                                                }
                                                ui.separator();
                                            }
                                        });
                                }
                            });
                            if !dock {
                                field(2, "", &mut |ui| {
                                    if guitar
                                        && soft_button(ui, "FX", Vec2::new(46., 28.), 12., true)
                                            .on_hover_text("打开效果器")
                                            .clicked()
                                    {
                                        open_fx = Some(i);
                                    }
                                });
                            }
                        };
                        if let Some(button) = options {
                            // ComboBox owns egui's shared popup slot. Keep its parent independent.
                            if button.clicked() {
                                self.shell.track_popup = (self.shell.track_popup != Some(i)).then_some(i);
                                self.shell.track_name.clone_from(&track.name);
                            }
                            if self.shell.track_popup == Some(i) {
                                let mut open = true;
                                let behavior = if egui::Popup::is_any_open(ui.ctx()) {
                                    egui::PopupCloseBehavior::IgnoreClicks
                                } else {
                                    egui::PopupCloseBehavior::CloseOnClickOutside
                                };
                                egui::Popup::from_response(&button)
                                    .open_bool(&mut open)
                                    .close_behavior(behavior)
                                    .layout(Layout::top_down(Align::Min))
                                    .width(264.)
                                    .show(|ui| {
                                        workspace_style(ui);
                                        ui.set_width(248.);
                                        ui.spacing_mut().item_spacing.y = 10.;
                                        ui.horizontal(|ui| {
                                            ui.add_sized([44., 24.], egui::Label::new(RichText::new("名称").color(MUTED)));
                                            let name = &mut self.shell.track_name;
                                            let response = ui.add_enabled(editable,
                                                egui::TextEdit::singleline(name).id_salt(("track-name", i))
                                                    .desired_width(170.).char_limit(64))
                                                .on_hover_text("回车确认，Esc 取消，Ctrl+S 保存乐谱");
                                            let save = response.has_focus() && ui.input(|s| s.modifiers.command && s.key_pressed(egui::Key::S));
                                            if save {
                                                response.surrender_focus();
                                            }
                                            if editable && (save || response.lost_focus()) {
                                                if ui.input(|s| s.key_pressed(egui::Key::Escape)) || name.trim().is_empty() {
                                                    name.clone_from(&track.name);
                                                } else if name.trim() != track.name || save {
                                                    *name = name.trim().to_owned();
                                                    rename = Some((i, name.clone(), save));
                                                }
                                            }
                                        });
                                        ui.separator();
                                        details(ui);
                                        if guitar && soft_button(ui, "打开效果器", Vec2::new(248., 30.), 12., true).clicked()
                                        {
                                            self.fx_track = Some(i);
                                            self.settings_open = false;
                                            ui.close();
                                        }
                                    });
                                if !open {
                                    self.shell.track_popup = None;
                                }
                            }
                        } else {
                            details(ui);
                        }
                        if dock {
                            if guitar {
                                if self.shell.meters.row(ui, i, &track.name) {
                                    select_track = Some(i);
                                }
                            } else {
                                ui.label(RichText::new("SF2  ·  共享输出").size(11.).color(MUTED));
                            }
                        }
                    });
                    if !dock {
                        ui.horizontal(|ui| {
                            ui.add_space(28.);
                            ui.label(RichText::new("谱面").size(11.).color(MUTED));
                            staff_control(ui, &mut track.staff);
                        });
                        ui.separator();
                    }
                }
                if dock && shared {
                    if self.shell.meters.bus(ui, n, strip_width, "SF2   共享总线", None) {
                        self.settings_open = true;
                        self.shell.tab = crate::ui_shell::WorkspaceTab::Mixer;
                    }
                    // Shared voices are measured once, after the SoundFont mix.
                }
            });
        if dock {
            let old = self.volume;
            if self
                .shell
                .meters
                .bus(ui, n + 1, strip_width, "MASTER   总输出", Some(&mut self.volume))
            {
                self.settings_open = true;
                self.shell.tab = crate::ui_shell::WorkspaceTab::Mixer;
            }
            self.shell.live_mix |= self.volume != old;
        }
        if let Some(i) = open_fx {
            self.fx_track = Some(i);
            self.settings_open = false;
        }
        if let Some(i) = toggle_visible {
            self.toggle_score_track(i);
        }
        if let Some((i, name, save)) = rename {
            self.rename_track(ui.ctx(), i, name, save);
        }
        if let Some((i, on)) = mode {
            self.set_track_source(i, on);
        }
        if let Some((i, on)) = change_source {
            self.audio.set_geoff(i, on);
            self.capture_pedal_settings(i);
            self.prefs_dirty_at = Some(std::time::Instant::now());
            self.shell.reset_mix = true;
        }
        if let Some(i) = select_track {
            self.shell.switch_track = Some(i);
        }
    }

    fn recording_card(&mut self, ui: &mut Ui) {
        Frame::NONE.fill(SURFACE_2).corner_radius(8).inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let active = self.recorder.active();
            ui.horizontal(|ui| {
                ui.label(bold("干声录音", 13.5, TEXT_SOFT));
                if active {
                    let t = self.recorder.seconds;
                    ui.label(mono(format!("REC  {:02}:{:02}", t / 60, t % 60), 12., RED));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let enabled = active || (self.audio.linein_is_running() && self.audio.linein_error().is_none());
                    let label = if active { "停止并保存" } else { "开始录音…" };
                    if text_button(ui, label, Vec2::new(102., 30.), 12., ButtonTone::Soft, enabled).clicked() {
                        if active {
                            self.recorder.stop();
                        } else {
                            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
                            let name = format!("GPStudio-{}.wav", now.as_secs());
                            if let Some(mut path) = rfd::FileDialog::new().add_filter("WAV", &["wav"])
                                .set_file_name(&name).save_file() {
                                if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")) {
                                    path.set_extension("wav");
                                }
                                if let Err(e) = self.audio.record_line_in(&mut self.recorder, path) {
                                    self.recorder.failed = true;
                                    self.recorder.message = if e.kind() == std::io::ErrorKind::AlreadyExists {
                                        "文件已存在，请使用新文件名".into()
                                    } else { format!("无法开始录音 · {e}") };
                                }
                                ui.ctx().request_repaint();
                            }
                        }
                    }
                });
            });
            let description = if ui.available_width() < 320. {
                "单声道 WAV · 32 位浮点 · 仅录输入"
            } else {
                "单声道 WAV · 32 位浮点 · 保留输入增益，不录效果、伴奏或节拍器"
            };
            ui.label(RichText::new(description).size(11.).color(MUTED));
            if !self.recorder.message.is_empty() {
                let color = if self.recorder.failed { RED } else { TEXT_SOFT };
                ui.add(egui::Label::new(RichText::new(&self.recorder.message).size(11.).color(color)).wrap());
            }
        });
    }

    fn linein_picker(&mut self, ui: &mut Ui, running: bool) -> Option<usize> {
        let mut devices = self.audio.linein_devices();
        let old = self.prefs.linein_driver.clone();
        let mut selected = old.clone();
        let mut refresh = false;
        ui.add_enabled_ui(!running, |ui| {
            ui.horizontal(|ui| {
                if devices.is_empty() {
                    let msg = if cfg!(windows) { "未检测到 ASIO 驱动" } else { "未发现输入设备" };
                    ui.label(RichText::new(msg).size(12.).color(AMBER));
                } else {
                    let label = selected.as_deref()
                        .or_else(|| self.audio.linein_default_device().and_then(|i| devices.get(i)).map(String::as_str))
                        .unwrap_or("请选择输入驱动");
                    egui::ComboBox::from_id_salt("linein-device")
                        .width((ui.available_width()-38.).max(100.))
                        .selected_text(RichText::new(truncate_chars(label, 31)).size(11.5))
                        .show_ui(ui, |ui| {
                            for name in devices.iter() {
                                ui.selectable_value(&mut selected, Some(name.clone()), name);
                            }
                        });
                }
                refresh = icon_button(ui, Icon::Reset, 26., true, false).on_hover_text("刷新输入设备").clicked();
            });
        });
        if refresh { devices = self.audio.linein_refresh(); }
        if selected != old {
            self.prefs.linein_driver = selected.clone();
            self.prefs_dirty_at = Some(std::time::Instant::now());
        }
        match selected {
            Some(name) => {
                let idx = devices.iter().position(|n| n == &name);
                if idx.is_none() {
                    ui.colored_label(AMBER,"上次选择的驱动不可用，请重新选择");
                }
                idx
            }
            None => self.audio.linein_default_device(),
        }
    }

    pub(crate) fn linein_panel(&mut self, ui: &mut Ui) {
        let running = self.audio.linein_is_running();
        egui::ScrollArea::vertical().id_salt("gp-linein-scroll").auto_shrink([false, false]).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let mut selected = None;
            let runtime_info = self.audio.linein_runtime_info();
            let monitor_on = self.audio.linein_params().monitor_enabled;
            let mut toggle = false;

            Frame::NONE.fill(SURFACE_2).corner_radius(8).inner_margin(Margin::symmetric(12, 11)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(bold("输入设备", 13.5, TEXT_SOFT));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        header_dot_label(ui, if running { "运行中" } else { "未启用" }, running);
                    });
                });
                ui.add_space(8.0);
                selected = self.linein_picker(ui, running);
                ui.add_space(10.0);
                let label = if running { "停止输入" } else { "启用输入" };
                let enabled = running || selected.is_some();
                let bw = ui.available_width();
                let resp = if running {
                    text_button(ui, label, Vec2::new(bw, 36.0), 12.5, ButtonTone::Soft, true)
                } else {
                    accent_button(ui, label, Vec2::new(bw, 36.0), 12.5, enabled)
                };
                if resp.clicked() {
                    toggle = true;
                }
            });
            if toggle {
                if running {
                    self.recorder.stop();
                    self.audio.linein_stop();
                } else if let Some(selected) = selected {
                    let _ = self.audio.linein_start(selected);
                }
            }
            ui.add_space(8.0);
            self.recording_card(ui);
            if let Some(error) = self.audio.linein_error() {
                ui.add_space(6.0);
                ui.label(RichText::new(error).size(11.0).color(RED));
            }
            if let Some(info) = runtime_info {
                ui.add_space(8.0);
                let (text, color) = if info.is_asio {
                    let latency = info.reported_latency_ms.unwrap_or(0.0);
                    (
                        format!(
                            "ASIO 全双工 · {:.1} kHz · {} 路输入 · {} 帧 · 约 {:.1} ms",
                            info.input_rate as f32 / 1000.0,
                            info.input_channels,
                            info.buffer_frames.unwrap_or(0),
                            latency
                        ),
                        GREEN,
                    )
                } else {
                    (
                        format!(
                            "系统音频 · {:.1} kHz · {} 声道",
                            info.input_rate as f32 / 1000.0,
                            info.input_channels
                        ),
                        MUTED,
                    )
                };
                ui.label(RichText::new(text).size(10.8).color(color));
            }
            ui.add_space(8.0);
            ui.label(RichText::new(format!("监听输出：{}", self.audio.linein_playback_target())).size(10.8).color(TEXT_SOFT));
            if running && !monitor_on {
                ui.add_space(8.0);
                Frame::NONE.fill(AMBER_SOFT).corner_radius(5).inner_margin(Margin::symmetric(8, 7)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("输入已启动，监听输出仍关着：打开下方“监听输出”后，吉他才会经过效果链发声。").size(10.5).color(Color32::from_rgb(232, 196, 148)));
                });
            }

            ui.add_space(10.0);
            let before = self.audio.linein_params();
            let mut params = before;
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                Frame::NONE.fill(SURFACE_2).corner_radius(8).inner_margin(Margin::symmetric(12, 11)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(bold("监听与增益", 13.5, TEXT_SOFT));
                    ui.add_space(7.0);
                    ui.label(RichText::new("外接输入经过").size(11.0).color(MUTED));
                    ui.add_space(3.0);
                    self.linein_route(ui, &mut params.effect_track);
                    ui.add_space(8.0);
                    toggle_chip(ui, "监听输出", &mut params.monitor_enabled, true);
                    if params.monitor_enabled {
                        ui.add_space(4.0);
                        Frame::NONE.fill(AMBER_SOFT).corner_radius(5).inner_margin(Margin::symmetric(8, 6)).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new("可能啸叫").size(10.5).color(Color32::from_rgb(232, 196, 148)));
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
                        toggle_chip(ui, "噪声门", &mut params.gate_enabled, true);
                        toggle_chip(ui, "限幅器", &mut params.limiter_enabled, true);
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
                    if changed_count == 1 && before.effect_track == params.effect_track {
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
                Frame::NONE.fill(SURFACE_2).corner_radius(8).inner_margin(Margin::symmetric(12, 11)).show(ui, |ui| {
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

    pub(crate) fn plugins_panel(&mut self, ui: &mut Ui) {
        let has_doc = self.current.is_some();
        let mut pending: Option<(usize, String)> = None;
        let mut reload = false;
        egui::ScrollArea::vertical().id_salt("gp-plugins-scroll").auto_shrink([false, false]).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(bold("本地插件", 13.5, TEXT_SOFT));
                ui.label(RichText::new(format!("{} 个", self.plugins.entries.len())).size(10.5).color(MUTED_2));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    // The scan runs on a worker now (a hung plugin handshake
                    // used to freeze this button); disable while in flight.
                    let busy = self.plugins.is_scanning();
                    if soft_button(ui, if busy { "扫描中…" } else { "重新扫描" }, Vec2::new(76.0, 27.0), 11.0, !busy).clicked() {
                        reload = true;
                    }
                });
            });
            ui.add_space(8.0);
            if self.plugins.entries.is_empty() {
                Frame::NONE.fill(SURFACE_2).corner_radius(8).inner_margin(Margin::symmetric(14, 14)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(bold("尚未安装插件", 13.0, TEXT_SOFT));
                });
            } else {
                for index in 0..self.plugins.entries.len() {
                    let entry = &self.plugins.entries[index];
                    Frame::NONE.fill(SURFACE_2).corner_radius(8).inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(bold(entry.name.clone(), 13.5, TEXT_SOFT));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(mono(format!("v{}", entry.version), 10.0, MUTED_2));
                            });
                        });
                        ui.add_space(3.0);
                        let state_color = if entry.ready { GREEN } else { MUTED_2 };
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            let (d, _) = ui.allocate_exact_size(Vec2::new(9.0, 16.0), Sense::hover());
                            ui.painter().circle_filled(d.center(), 3.0, state_color);
                            ui.label(RichText::new(&entry.state).size(11.0).color(state_color));
                        });
                        if entry.ready && !entry.commands.is_empty() {
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                                for command in &entry.commands {
                                    let label = crate::plugins::command_label(command);
                                    let resp = soft_button(ui, label, Vec2::new(64.0, 28.0), 11.5, has_doc);
                                    if resp.clicked() {
                                        pending = Some((index, command.clone()));
                                    }
                                }
                            });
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
