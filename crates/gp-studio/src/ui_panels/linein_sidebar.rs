use super::*;

fn meters(ui: &mut Ui, levels: (f32, f32)) {
    let (area, _) = ui.allocate_exact_size(Vec2::new(91., 112.), Sense::hover());
    let painter = ui.painter();
    let bottom = area.top() + 91.;
    for db in [0, -12, -24, -36, -48, -60] {
        let y = bottom - (60 + db) as f32 * 1.2;
        painter.text(
            Pos2::new(area.center().x, y),
            egui::Align2::CENTER_CENTER,
            db.to_string(),
            FontId::monospace(9.),
            MUTED,
        );
    }
    for (offset, label, value) in [(17., "输入", levels.0), (74., "总输出", levels.1)] {
        let x = area.left() + offset;
        let db = linein::linear_to_db(value);
        let text = if db < -60. {
            "—".to_string()
        } else {
            format!("{db:.1}")
        };
        painter.text(
            Pos2::new(x, area.top() + 6.),
            egui::Align2::CENTER_CENTER,
            text,
            FontId::monospace(10.),
            if db >= 0. { RED } else { TRACK_CONTROL },
        );
        for i in 0..24 {
            let y = bottom - i as f32 * 3. - 1.5;
            let color = if db <= -60. + i as f32 * 2.5 {
                TRACK_DOCK
            } else if i == 23 {
                RED
            } else if i >= 20 {
                AMBER
            } else {
                METER_GREEN
            };
            painter.rect_filled(
                Rect::from_center_size(Pos2::new(x, y), Vec2::new(12., 2.)),
                0.,
                color,
            );
        }
        painter.text(
            Pos2::new(x, bottom + 13.),
            egui::Align2::CENTER_CENTER,
            label,
            font(10.5),
            TEXT_SOFT,
        );
    }
}

impl GpStudio {
    pub(super) fn linein_route(&mut self, ui: &mut Ui, route: &mut Option<usize>) {
        let label = match *route {
            Some(LIVE_BOARD) => "自定义 · LINE-IN".into(),
            Some(i) if i < self.mix.len() => format!("{:02}  {}", i + 1, self.mix[i].name),
            _ => "直通 · 干声".into(),
        };
        let mut next = *route;
        egui::ComboBox::from_id_salt("monitor-route")
            .width(ui.available_width())
            .selected_text(truncate_chars(&label, 24))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut next, None, "直通 · 干声");
                ui.selectable_value(&mut next, Some(LIVE_BOARD), "自定义 · LINE-IN");
                for (i, t) in self.mix.iter().enumerate() {
                    if !t.drum && self.audio.lane_exists(i) {
                        ui.selectable_value(
                            &mut next,
                            Some(i),
                            format!("{:02}  {}", i + 1, truncate_chars(&t.name, 25)),
                        );
                    }
                }
            });
        if next != *route {
            self.shell.route_error = None;
            if next == Some(LIVE_BOARD) {
                if let Err(err) = self
                    .audio
                    .ensure_live_board(self.prefs.linein_board.as_ref())
                {
                    self.shell.route_error = Some(err);
                }
            }
            if self.shell.route_error.is_none() {
                *route = next;
            }
        }
        if let Some(err) = &self.shell.route_error {
            ui.colored_label(RED, err);
            if ui.button("使用空白效果链").clicked() {
                match self.audio.ensure_live_board(None) {
                    Ok(()) => {
                        *route = Some(LIVE_BOARD);
                        self.shell.route_error = None;
                    }
                    Err(e) => self.shell.route_error = Some(e),
                }
            }
        }
    }

    pub(crate) fn linein_sidebar(&mut self, ui: &mut Ui) {
        egui::Panel::right("live-input-drawer")
            .exact_size(312.)
            .resizable(false)
            .frame(
                Frame::NONE
                    .fill(TRANSPORT_BG)
                    .inner_margin(Margin::symmetric(14, 13)),
            )
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(7., 7.);
                ui.horizontal(|ui| {
                    ui.label(bold("LINE-IN", 16., TRANSPORT_FG));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icon_button(ui, Icon::Close, 26., true, false)
                            .on_hover_text("收起侧栏，保持输入")
                            .clicked()
                        {
                            self.shell.linein_open = false;
                        }
                        if icon_button(ui, Icon::Gear, 26., true, false)
                            .on_hover_text("输入设备与录音设置")
                            .clicked()
                        {
                            self.shell.tab = WorkspaceTab::Input;
                            self.settings_open = true;
                        }
                    });
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt("live-scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let running = self.audio.linein_is_running();
                        let selected = self.linein_picker(ui, running);
                        let info = self.audio.linein_runtime_info();
                        let mut params = self.audio.linein_params();
                        Frame::NONE
                            .fill(SURFACE_1)
                            .corner_radius(7)
                            .inner_margin(10)
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    meters(ui, self.audio.linein_levels());
                                    ui.add_space(4.);
                                    ui.vertical(|ui| {
                                        ui.horizontal(|ui| {
                                            header_dot_label(
                                                ui,
                                                if running { "运行中" } else { "未启用" },
                                                running,
                                            );
                                        });
                                        let w = ui.available_width();
                                        if soft_button(
                                            ui,
                                            if running {
                                                "停止输入"
                                            } else {
                                                "启用输入"
                                            },
                                            Vec2::new(w, 30.),
                                            12.,
                                            running || selected.is_some(),
                                        )
                                        .clicked()
                                        {
                                            if running {
                                                self.recorder.stop();
                                                self.audio.linein_stop();
                                            } else if let Some(idx) = selected {
                                                let _ = self.audio.linein_start(idx);
                                            }
                                        }
                                        if toggle_chip(
                                            ui,
                                            "监听输出",
                                            &mut params.monitor_enabled,
                                            running,
                                        ) {
                                            self.audio.linein_set_monitor(params.monitor_enabled);
                                        }
                                        if let Some(info) = &info {
                                            ui.label(mono(
                                                format!(
                                                    "{}  {:.1} kHz",
                                                    if info.is_asio { "ASIO" } else { "系统音频" },
                                                    info.input_rate as f32 / 1000.
                                                ),
                                                10.,
                                                MUTED,
                                            ));
                                        }
                                    });
                                });
                                if params.monitor_enabled && running {
                                    ui.label(
                                        RichText::new("监听时建议佩戴耳机，避免啸叫")
                                            .size(10.5)
                                            .color(AMBER),
                                    );
                                }
                                let range = linein::GAIN_MAX_DB - linein::GAIN_MIN_DB;
                                for (name, gain, input) in [
                                    ("输入增益", params.input_gain, true),
                                    ("监听增益", params.output_gain, false),
                                ] {
                                    let mut v = ((linein::linear_to_db(gain)
                                        - linein::GAIN_MIN_DB)
                                        / range)
                                        .clamp(0., 1.);
                                    let w = (ui.available_width() - 127.).max(70.);
                                    if gain_row(ui, name, &mut v, w, true, false, |x| {
                                        gain_db_text(linein::GAIN_MIN_DB + range * x)
                                    }) {
                                        let gain =
                                            linein::db_to_linear(linein::GAIN_MIN_DB + range * v);
                                        if input {
                                            self.audio.linein_set_input_gain(gain);
                                        } else {
                                            self.audio.linein_set_output_gain(gain);
                                        }
                                    }
                                }
                            });
                        if let Some(err) = self.audio.linein_error() {
                            ui.colored_label(RED, err);
                        }
                        ui.add_space(4.);
                        ui.label(bold("监听效果链", 13., TEXT_SOFT));
                        let mut route = params.effect_track;
                        self.linein_route(ui, &mut route);
                        if route != params.effect_track {
                            self.audio.linein_set_effect_track(route);
                        }
                        if let Some(lane) = route {
                            if self.shell.board_preview.as_ref().map(|b| b.lane) != Some(lane) {
                                self.shell.board_preview = self.audio.board_preview(lane);
                            }
                            let Some(board) = &self.shell.board_preview else {
                                ui.ctx().request_repaint_after(Duration::from_millis(33));
                                return;
                            };
                            let units = &board.pedals;
                            let cab = &board.cabinet;
                            Frame::NONE
                                .fill(SURFACE_1)
                                .corner_radius(7)
                                .inner_margin(10)
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    for (i, (name, enabled)) in units.iter().enumerate() {
                                        ui.horizontal(|ui| {
                                            ui.label(mono(format!("{:02}", i + 1), 10., MUTED));
                                            ui.label(
                                                RichText::new(truncate_chars(name, 21))
                                                    .size(12.)
                                                    .color(if *enabled {
                                                        TEXT_SOFT
                                                    } else {
                                                        MUTED
                                                    }),
                                            )
                                            .on_hover_text(name);
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    header_dot_label(
                                                        ui,
                                                        if *enabled { "开启" } else { "旁通" },
                                                        *enabled,
                                                    )
                                                },
                                            );
                                        });
                                    }
                                    if units.is_empty() {
                                        ui.label(
                                            RichText::new("尚未添加单块").size(11.5).color(MUTED),
                                        );
                                    }
                                    {
                                        ui.separator();
                                        ui.horizontal(|ui| {
                                            let name = if cab.path.is_some() {
                                                "自定义 IR"
                                            } else {
                                                ["2×12 清晰", "1×12 开放", "4×12 厚重"]
                                                    .get(cab.preset)
                                                    .copied()
                                                    .unwrap_or("内置")
                                            };
                                            ui.label(
                                                RichText::new(format!("箱体  ·  {name}"))
                                                    .size(12.)
                                                    .color(TRACK_CONTROL),
                                            );
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    header_dot_label(
                                                        ui,
                                                        if cab.enabled {
                                                            "开启"
                                                        } else {
                                                            "旁通"
                                                        },
                                                        cab.enabled,
                                                    )
                                                },
                                            );
                                        });
                                    }
                                });
                            let w = ui.available_width();
                            if soft_button(
                                ui,
                                if lane == LIVE_BOARD {
                                    "编辑自定义效果链"
                                } else {
                                    "编辑音轨效果链"
                                },
                                Vec2::new(w, 32.),
                                12.,
                                true,
                            )
                            .clicked()
                            {
                                self.fx_track = Some(lane);
                                self.fx_selected_slot = None;
                                self.fx_error = None;
                            }
                        } else {
                            ui.label(
                                RichText::new("直通监听不经过单块和箱体")
                                    .size(11.)
                                    .color(MUTED),
                            );
                        }
                        ui.add_space(5.);
                        self.recording_card(ui);
                        if running {
                            ui.ctx().request_repaint_after(Duration::from_millis(33));
                        }
                    });
            });
    }
}
