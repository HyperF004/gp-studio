//! RSE tone workbench: an ordered, editable signal chain with rotary controls
//! and a searchable library of the 67 real RSE model IDs.
//!
//! The UI never changes DSP: knobs write the same normalised 0..1 values in
//! rse_fx::FxSpec.params that the old sliders edited, and edits are committed
//! through GpStudio::apply_track_fx / select_rse_sound exactly as before.

use eframe::egui::{self, Align, Align2, Color32, FontFamily, FontId, Frame, Layout, Margin, Pos2, Rect, Response, RichText, Sense, Stroke, StrokeKind, Ui, Vec2};

use crate::rse_catalog::ModelDef;
use crate::rse_fx::FxSpec;
use crate::ui_theme::*;
use crate::ui_widgets::*;
use crate::GpStudio;

pub struct FxUiState {
    pub search: String,
    pub category: Option<&'static str>,
    /// Which track the accordion state belongs to and which block is open.
    pub expanded_track: Option<usize>,
    pub expanded_block: Option<usize>,
    /// Newly inserted block to reveal on the next painted frame.
    pub pending_scroll: Option<(usize, usize)>,
}

impl Default for FxUiState {
    fn default() -> Self {
        Self { search: String::new(), category: None, expanded_track: None, expanded_block: None, pending_scroll: None }
    }
}

fn bold_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FAMILY_BOLD.into()))
}

/// Human-friendly names for the real RSE model classes (IDs stay visible).
pub fn friendly_name(id: &str) -> &'static str {
    match id {
        "A01_ComboTop30" => "Top 30 一体箱",
        "A02_ComboAmericanClean" => "美式清音一体箱",
        "A03_ComboAmericanTweed" => "美式 Tweed 一体箱",
        "A04_ComboEddie" => "Eddie 高增益一体箱",
        "A05_StackBritishVintage" => "英式复古分体箱",
        "A06_StackBritishStack" => "英式叠层分体箱",
        "A07_StackRecti" => "Recti 重型分体箱",
        "A08_StackModern" => "现代高增益分体箱",
        "A09_StackOverloud" => "Overloud 分体箱",
        "A10_StackClassic" => "经典摇滚分体箱",
        "A11_StackAural" => "Aural 分体箱",
        "A12_SpeakerRotary" => "Rotary 旋转扬声器",
        "A14_LightBritishLight" => "英式轻量分体箱",
        "A15_LightBassLight" => "轻量贝斯分体箱",
        "E01_OverdriveBlues" => "Blues 过载",
        "E02_OverdrivePreamp" => "前级激励过载",
        "E03_OverdriveScreamer" => "Screamer 过载",
        "E04_OverdriveJordan" => "Jordan 过载",
        "E05_OverdriveBOverdrive" => "B-Overdrive 过载",
        "E06_DistortionRat" => "Rat 失真",
        "E07_DistortionGrunge" => "Grunge 失真",
        "E08_DistortionDistoPlus" => "Disto Plus 失真",
        "E09_DistortionClassic" => "经典失真",
        "E10_DistortionMetal" => "Metal 金属失真",
        "E11_FuzzMachine" => "Fuzz Machine 法兹",
        "E12_FuzzFast" => "Fast Fuzz 法兹",
        "E13_FuzzPi" => "Pi 法兹",
        "E14_FuzzBender" => "Bender 法兹",
        "E15_ChorusEnsemble" => "Ensemble 合唱",
        "E16_ChorusString" => "String 合唱",
        "E17_ChorusBChorus" => "B-Chorus 合唱",
        "E18_FlangerMistress" => "Mistress 镶边",
        "E19_FlangerJet" => "Jet 镶边",
        "E20_Phaser90" => "Phaser 90 移相",
        "E21_PhaserStone" => "Stone 移相",
        "E22_VibratoVibe" => "Vibe 颤音",
        "E23_TremoloOpto" => "Opto 光电颤音",
        "E24_TremoloBias" => "Bias 偏置颤音",
        "E25_ReverbSpring" => "Spring 弹簧混响",
        "E26_CompressorOrange" => "Orange 压缩器",
        "E27_CompressorSorr" => "Sorr 压缩器",
        "E28_PitchOctaver" => "Octaver 八度",
        "E29_PitchWham" => "Wham 八度",
        "E30_EqGEq" => "G-EQ 均衡",
        "E31_EqBEq" => "B-EQ 均衡",
        "E32_EqAcoustic" => "Acoustic 原声均衡",
        "E33_WahAutoWah" => "Auto Wah 自动哇音",
        "E34_WahGWah" => "G-Wah 哇音",
        "E35_WahBWah" => "B-Wah 哇音",
        "E36_WahJimi" => "Jimi 哇音",
        "E37_WahBaby" => "Baby 哇音",
        "E38_WahHorse" => "Horse 哇音",
        "E39_WahVintage" => "Vintage 哇音",
        "E40_Volume" => "音量踏板",
        "M01_StudioReverbHallConcertHall" => "音乐厅混响",
        "M02_StudioReverbHallSmallTheater" => "小剧场混响",
        "M03_StudioReverbRoomStudioA" => "Studio A 房间混响",
        "M04_StudioReverbRoomAmbience" => "Ambience 环境混响",
        "M05_StudioReverbPlatePercussive" => "Plate 板式混响",
        "M06_DynamicAnalogDynamic" => "Analog 模拟压缩",
        "M07_DynamicClassicDynamic" => "Classic 经典压缩",
        "M08_GraphicEQ10Band" => "10 段图示均衡",
        "M09_GraphicEQ15Band" => "15 段图示均衡",
        "M11_DelayTapeDelay" => "Tape 磁带延迟",
        "M12_DelayDigitalDelay" => "Digital 数字延迟",
        "M13_ModulationDigitalChorus" => "Digital 数字合唱",
        "M15_LimiterCompressorExpander" => "Limiter 动态限制器",
        _ => "RSE 效果器",
    }
}

fn category_short(category: &str) -> &'static str {
    match category {
        "音箱 / 箱体" => "音箱",
        "过载 / 失真 / 法兹" => "失真",
        "调制" => "调制",
        "混响" => "混响",
        "压缩 / 动态" => "动态",
        "八度 / 音高" => "音高",
        "均衡" => "均衡",
        "哇音" => "哇音",
        "音量" => "音量",
        "延迟" => "延迟",
        _ => "其他",
    }
}

fn category_abbr(category: &str) -> &'static str {
    match category {
        "音箱 / 箱体" => "AMP",
        "过载 / 失真 / 法兹" => "DRV",
        "调制" => "MOD",
        "混响" => "REV",
        "压缩 / 动态" => "DYN",
        "八度 / 音高" => "OCT",
        "均衡" => "EQ",
        "哇音" => "WAH",
        "音量" => "VOL",
        "延迟" => "DLY",
        _ => "FX",
    }
}

/// Meaningful read-outs derived from the normalised 0..1 parameter while the
/// underlying bound value stays untouched.
fn format_param(label: &str, v: f32, model_id: &str) -> String {
    let v = v.clamp(0.0, 1.0);
    // Recovered XML ranges take priority over the generic visual read-out.
    if model_id.starts_with("E30") || model_id.starts_with("E31") {
        let db = (v - 0.5) * 30.0;
        return if db.abs() < 0.05 { "0.0 dB".to_owned() } else { format!("{db:+.1} dB") };
    }
    if model_id.starts_with("E32") {
        if label == "电平" { return format!("{:+.1} dB", -36.0 + v * 48.0); }
        if matches!(label, "低频" | "高频" | "琴体") {
            let db = (v - 0.5) * 24.0;
            return if db.abs() < 0.05 { "0.0 dB".to_owned() } else { format!("{db:+.1} dB") };
        }
    }
    // Amp Gain/Bass/Middle/Treble/Volume are native 0..10 knob positions, so show
    // the real normalised position. Do not invent individual dB responses for them.
    match label {
        "阈值" => format!("{:.0} dB", (v - 1.0) * 60.0),
        "压缩比" => format!("{:.1}:1", 1.0 + v * 19.0),
        "时间" => format!("{:.0} ms", 20.0 + v * 980.0),
        "延迟" => format!("{:.1} ms", 1.0 + v * 79.0),
        "速率" => format!("{:.2} Hz", 0.1 + v * 9.9),
        _ => {
            if label.contains("Hz") {
                let db = (v - 0.5) * 24.0;
                if db.abs() < 0.05 { "0.0 dB".to_owned() } else { format!("{db:+.1} dB") }
            } else {
                format!("{:.0}%", v * 100.0)
            }
        }
    }
}

fn hrule(ui: &mut Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, color);
}

fn status_pill(ui: &mut Ui, label: &str, fill: Color32, stroke: Color32, fg: Color32, dot: Color32) -> Response {
    let galley = ui.painter().layout_no_wrap(label.to_owned(), FontId::new(11.0, FontFamily::Proportional), fg);
    let size = Vec2::new(galley.size().x + 33.0, 26.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, 8.0, fill);
    ui.painter().rect_stroke(rect.shrink(0.5), 8.0, Stroke::new(1.0, stroke), StrokeKind::Inside);
    ui.painter().circle_filled(Pos2::new(rect.left() + 12.0, rect.center().y), 3.0, dot);
    ui.painter().galley(Pos2::new(rect.left() + 21.0, rect.center().y - galley.size().y * 0.5), galley, fg);
    resp
}

fn bypass_toggle(ui: &mut Ui, bypassed: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(62.0, 28.0), Sense::click());
    let hovered = resp.hovered();
    let (fill, border, fg, dot) = if bypassed {
        (AMBER_SOFT, ACCENT_LINE, ACCENT, ACCENT)
    } else if hovered {
        (SURFACE_4, LINE_STRONG, TEXT, MUTED)
    } else {
        (SURFACE_2, LINE_STRONG, MUTED, FAINT)
    };
    ui.painter().rect_filled(rect, 8.0, fill);
    ui.painter().rect_stroke(rect.shrink(0.5), 8.0, Stroke::new(1.0, border), StrokeKind::Inside);
    let dc = Pos2::new(rect.left() + 13.0, rect.center().y);
    if bypassed {
        ui.painter().circle_filled(dc, 3.4, dot);
    } else {
        ui.painter().circle_stroke(dc, 2.8, Stroke::new(1.4, dot));
    }
    let galley = ui.painter().layout_no_wrap("旁通".to_owned(), FontId::new(11.0, FontFamily::Proportional), fg);
    ui.painter().galley(Pos2::new(rect.left() + 23.0, rect.center().y - galley.size().y * 0.5), galley, fg);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_text(if bypassed { "已旁通：信号跳过此模块，参数保留（点击恢复）" } else { "旁通此模块：保留参数与位置，处理暂时停用" })
}

struct CardEvents {
    toggle: bool,
    edited: bool,
    reset: bool,
    up: bool,
    down: bool,
    remove: bool,
    hovered: bool,
}

fn block_card(ui: &mut Ui, fi: usize, total: usize, spec: &mut FxSpec, expanded: bool, reveal: bool) -> CardEvents {
    let mut ev = CardEvents { toggle: false, edited: false, reset: false, up: false, down: false, remove: false, hovered: false };
    let dim = spec.bypass;
    let id = spec.display_name();
    let category = spec.category();
    let friendly = friendly_name(id);
    let abbr = category_abbr(category);
    let model = spec.model;
    let card_fill = if dim { SURFACE_1 } else if expanded { Color32::from_rgb(30, 34, 41) } else { SURFACE_2 };
    let card_stroke = if expanded && !dim { Stroke::new(1.0, ACCENT_LINE) } else if expanded { Stroke::new(1.0, LINE_STRONG) } else { Stroke::new(1.0, LINE) };
    let frame = Frame::NONE.fill(card_fill).stroke(card_stroke).corner_radius(12).inner_margin(Margin::symmetric(12, 10));
    let shown = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 5.0);
        ui.horizontal(|ui| {
            // controls on the right are allocated first inside an RTL sub-layout,
            // the clickable summary occupies the remaining width on the left
            let controls_w = 62.0 + 4.0 * 28.0 + 4.0 * 4.0 + 4.0;
            let left_w = (ui.available_width() - controls_w).max(180.0);
            let left_resp = ui.allocate_ui_with_layout(Vec2::new(left_w, 38.0), Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                // order badge
                let badge = Rect::from_center_size(Pos2::new(ui.cursor().left() + 13.0, ui.cursor().top() + 19.0), Vec2::new(26.0, 24.0));
                let _ = ui.allocate_exact_size(Vec2::new(26.0, 24.0), Sense::hover());
                let (bfill, bstroke, bfg) = if expanded && !dim {
                    (ACCENT_SOFT, ACCENT_LINE, ACCENT)
                } else if dim {
                    (SURFACE_1, LINE, MUTED_2)
                } else {
                    (SURFACE_3, LINE_STRONG, MUTED)
                };
                ui.painter().rect_filled(badge, 7.0, bfill);
                ui.painter().rect_stroke(badge.shrink(0.5), 7.0, Stroke::new(1.0, bstroke), StrokeKind::Inside);
                let num = ui.painter().layout_no_wrap(format!("{:02}", fi + 1), FontId::new(9.5, FontFamily::Monospace), bfg);
                ui.painter().galley((badge.center() - num.size() * 0.5).round(), num, bfg);
                // category tile
                let (tile, _) = ui.allocate_exact_size(Vec2::new(36.0, 36.0), Sense::hover());
                ui.painter().rect_filled(tile, 9.0, if dim { SURFACE_1 } else { SURFACE_3 });
                ui.painter().rect_stroke(tile.shrink(0.5), 9.0, Stroke::new(1.0, LINE_STRONG), StrokeKind::Inside);
                let tile_fg = if dim { MUTED_2 } else if matches!(category, "过载 / 失真 / 法兹" | "音箱 / 箱体" | "哇音" | "音量") { ACCENT } else { TEXT_SOFT };
                let ab = ui.painter().layout_no_wrap(abbr.to_owned(), bold_font(9.5), tile_fg);
                ui.painter().galley((tile.center() - ab.size() * 0.5).round(), ab, tile_fg);
                // names
                let avail_names = (ui.available_width() - 20.0).max(80.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    let name_color = if dim { MUTED } else { TEXT };
                    let name_font = bold_font(13.5);
                    let ng = fit_galley(ui.painter(), friendly, name_font.clone(), name_color, avail_names);
                    let (nr, _) = ui.allocate_exact_size(Vec2::new(avail_names, ng.size().y), Sense::hover());
                    ui.painter().galley(Pos2::new(nr.left(), nr.top()), ng, name_color);
                    let meta = format!("{}  ·  ", category);
                    let mf = FontId::new(10.5, FontFamily::Proportional);
                    let mg = ui.painter().layout_no_wrap(meta.clone(), mf.clone(), if dim { MUTED_2 } else { MUTED });
                    let mw = mg.size().x;
                    let mh = mg.size().y;
                    let (mr, _) = ui.allocate_exact_size(Vec2::new(avail_names, mh), Sense::hover());
                    ui.painter().galley(Pos2::new(mr.left(), mr.top()), mg, if dim { MUTED_2 } else { MUTED });
                    let id_color = if dim { FAINT } else { MUTED_2 };
                    let ig = fit_galley(ui.painter(), id, FontId::new(9.5, FontFamily::Monospace), id_color, (avail_names - mw).max(40.0));
                    let ih = ig.size().y;
                    ui.painter().galley(Pos2::new(mr.left() + mw, mr.top() + (mh - ih) * 0.5), ig, id_color);
                });
                // expand chevron pinned to the right of the summary
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (cr, _) = ui.allocate_exact_size(Vec2::new(14.0, 20.0), Sense::hover());
                    paint_icon(ui.painter(), cr.center(), 13.0, if expanded { Icon::ChevronUp } else { Icon::ChevronDown }, if dim { FAINT } else { MUTED_2 }, 1.8);
                });
            }).response.interact(Sense::click());
            ev.hovered = left_resp.hovered();
            if left_resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if left_resp.clicked() {
                ev.toggle = true;
            }
            let _ = left_resp.on_hover_text(format!("{friendly}\n模型 ID：{id}\n类型：{category}\n点击{}参数面板", if expanded { "收起" } else { "展开" }));

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if icon_button(ui, Icon::Trash, 28.0, true, false, "删除此模块").clicked() {
                    ev.remove = true;
                }
                if icon_button(ui, Icon::Reset, 28.0, true, false, "重置：恢复模型默认参数并取消旁通").clicked() {
                    ev.reset = true;
                }
                if icon_button(ui, Icon::ChevronDown, 28.0, fi + 1 < total, false, "下移：更靠近输出").clicked() {
                    ev.down = true;
                }
                if icon_button(ui, Icon::ChevronUp, 28.0, fi > 0, false, "上移：更靠近输入").clicked() {
                    ev.up = true;
                }
                let br = bypass_toggle(ui, spec.bypass);
                if br.clicked() {
                    spec.bypass = !spec.bypass;
                    ev.edited = true;
                }
            });
        });

        if expanded {
            ui.add_space(5.0);
            hrule(ui, if dim { LINE } else { LINE_STRONG });
            ui.add_space(5.0);
            let panel_fill = if dim { SURFACE_0 } else { SURFACE_1 };
            Frame::NONE.fill(panel_fill).corner_radius(10).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing = Vec2::new(2.0, 2.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(2.0, 4.0);
                    // Bind through FxSpec::params_mut so label order and parameter
                    // count always follow the active catalog definition.
                    let model_id = spec.model.id;
                    for (idx, (label, value)) in spec.params_mut().into_iter().enumerate() {
                        let default = model.defaults.get(idx).copied().unwrap_or(0.5);
                        if label == "通道" {
                            if let Some(labels) = crate::rse_catalog::channel_labels(model_id) {
                                // The native parameter is an enum switch
                                // (A08 has a third Crunch position), not a
                                // continuous distortion amount.
                                let mut selected = crate::rse_catalog::channel_index(model_id, *value);
                                Frame::NONE.fill(if dim { SURFACE_0 } else { SURFACE_3 })
                                    .corner_radius(8).inner_margin(Margin::symmetric(9, 5)).show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 5.0;
                                            ui.label(RichText::new("通道").size(10.0).color(MUTED));
                                            egui::ComboBox::from_id_salt(("fx-amp-channel", fi, model_id))
                                                .width(74.0)
                                                .selected_text(RichText::new(labels[selected]).size(11.0).strong().color(TEXT))
                                                .show_ui(ui, |ui| {
                                                    for (i, name) in labels.iter().enumerate() {
                                                        ui.selectable_value(&mut selected, i, *name);
                                                    }
                                                });
                                        });
                                    });
                                if selected != crate::rse_catalog::channel_index(model_id, *value) {
                                    *value = crate::rse_catalog::channel_position(model_id, selected);
                                    ev.edited = true;
                                }
                            }
                        } else {
                            let resp = knob(ui, value, label, default, dim, |v| format_param(label, v, model_id));
                            if resp.changed() {
                                ev.edited = true;
                            }
                        }
                    }
                });
            });
        }
    });
    if reveal {
        shown.response.scroll_to_me(Some(Align::Center));
    }
    ev
}

impl GpStudio {
    /// Floating, custom-chrome workbench for the per-track RSE effect chain.
    pub(crate) fn rse_fx_window(&mut self, ctx: &egui::Context) {
        if !self.rse_fx_open {
            return;
        }
        let n_tracks = self.mix.len();
        if self.current.is_none() || n_tracks == 0 || self.rse_fx.is_empty() {
            self.rse_fx_open = false;
            return;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.rse_fx_open = false;
            return;
        }

        let ti_start = self.rse_fx_track.min(n_tracks.saturating_sub(1));
        if self.fx_ui.expanded_track != Some(ti_start) {
            self.fx_ui.expanded_track = Some(ti_start);
            self.fx_ui.expanded_block = if self.rse_fx.get(ti_start).map(|v| !v.is_empty()).unwrap_or(false) { Some(0) } else { None };
            self.fx_ui.pending_scroll = None;
        }
        let mut expanded = self.fx_ui.expanded_block;

        let open = self.rse_fx_open;
        let mut close = false;
        let mut edited: Option<usize> = None;
        let mut preset_picked: Option<(usize, usize)> = None;
        let mut add_id: Option<&'static str> = None;
        let mut move_up: Option<(usize, usize)> = None;
        let mut move_down: Option<(usize, usize)> = None;
        let mut remove: Option<(usize, usize)> = None;
        let mut preset_reset: Option<(usize, usize)> = None;
        let mut new_track_sel: Option<usize> = None;

        let frame = Frame::NONE
            .fill(SURFACE_1)
            .stroke(Stroke::new(1.0, LINE_STRONG))
            .corner_radius(16)
            .inner_margin(Margin::symmetric(20, 16))
            .shadow(egui::epaint::Shadow { offset: [0, 14], blur: 38, spread: 0, color: Color32::from_black_alpha(150) });

        egui::Window::new("gp-rse-fx-workbench")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .fixed_size([1080.0, 668.0])
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_min_width(1030.0);
                ui.set_min_height(628.0);
                let ti = self.rse_fx_track.min(n_tracks.saturating_sub(1));
                let mapped = !self.mix[ti].drum && self.rse_status.contains("通道");

                // ---------------- header
                ui.horizontal(|ui| {
                    let (tile, _) = ui.allocate_exact_size(Vec2::new(40.0, 40.0), Sense::hover());
                    ui.painter().rect_filled(tile, 11.0, ACCENT_SOFT);
                    ui.painter().rect_stroke(tile.shrink(0.5), 11.0, Stroke::new(1.0, ACCENT_LINE), StrokeKind::Inside);
                    paint_icon(ui.painter(), tile.center(), 23.0, Icon::Sliders, ACCENT, 1.9);
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(bold("音色工作台", 20.0, TEXT));
                        ui.label(RichText::new("RSE 信号链  ·  模块自上而下依次处理").size(11.5).color(MUTED));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icon_button(ui, Icon::Close, 30.0, true, false, "关闭（Esc）").clicked() {
                            close = true;
                        }
                        ui.add_space(4.0);
                        if mapped {
                            if self.rse_enabled {
                                status_pill(ui, "RSE 采样 · 已启用", GREEN_SOFT, Color32::from_rgb(48, 92, 72), GREEN, GREEN);
                            } else {
                                let pill = status_pill(ui, "RSE 采样 · 待命", SURFACE_2, LINE_STRONG, MUTED, ACCENT).on_hover_text("当前试听走 SoundFont。调整任一模块或切换预设后会自动切到 RSE 采样试听。");
                                let _ = pill;
                            }
                        } else {
                            status_pill(ui, "当前音轨未映射 RSE", AMBER_SOFT, ACCENT_LINE, ACCENT, ACCENT);
                        }
                    });
                });
                ui.add_space(12.0);
                hrule(ui, LINE);
                ui.add_space(12.0);

                // ---------------- context: track + GP8 preset
                let mut track_sel = ti;
                let mut preset_sel = self.rse_sound_sel.get(ti).copied().unwrap_or(0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 7.0;
                    ui.label(RichText::new("音轨").size(11.5).color(MUTED));
                    let sel_text = RichText::new(format!("{}  {}", ti + 1, self.mix[ti].name)).size(12.5).color(TEXT);
                    egui::ComboBox::from_id_salt("rse-fx-track")
                        .width(226.0)
                        .selected_text(sel_text)
                        .show_ui(ui, |ui| {
                            for (i, t) in self.mix.iter().enumerate() {
                                let label = format!("{}  {}{}", i + 1, t.name, if t.drum { "  ·  未映射 RSE" } else { "" });
                                ui.selectable_value(&mut track_sel, i, label);
                            }
                        });
                    if track_sel != ti {
                        new_track_sel = Some(track_sel);
                    }
                    ui.add_space(8.0);
                    ui.label(RichText::new("GP8 预设").size(11.5).color(MUTED));
                    let names: Vec<String> = self.rse_sounds.get(ti).map(|v| v.iter().map(|s| s.name.clone()).collect()).unwrap_or_default();
                    if names.is_empty() {
                        ui.label(RichText::new("该乐谱未附带音色预设").size(11.5).color(MUTED_2));
                    } else {
                        let cur = preset_sel.min(names.len() - 1);
                        preset_sel = cur;
                        let pretty = if names[cur].trim().is_empty() { "未命名音色".to_owned() } else { names[cur].clone() };
                        egui::ComboBox::from_id_salt("rse-fx-preset")
                            .width(270.0)
                            .selected_text(RichText::new(format!("{}/{}  ·  {}", cur + 1, names.len(), truncate_chars(&pretty, 22))).size(12.5).color(TEXT))
                            .show_ui(ui, |ui| {
                                for (i, name) in names.iter().enumerate() {
                                    let shown = if name.trim().is_empty() { "未命名音色" } else { name.as_str() };
                                    ui.selectable_value(&mut preset_sel, i, format!("{}. {}", i + 1, shown));
                                }
                            });
                        ui.label(RichText::new(format!("共 {} 个预设", names.len())).size(10.5).color(MUTED_2));
                        if soft_button(ui, "重载预设", Vec2::new(76.0, 28.0), 11.0, true).on_hover_text("丢弃当前改动，重新载入这个 GP8 预设的原始效果链").clicked() {
                            preset_reset = Some((ti, cur));
                        }
                    }
                });
                if preset_sel != self.rse_sound_sel.get(ti).copied().unwrap_or(0) && self.rse_sounds.get(ti).map(|v| preset_sel < v.len()).unwrap_or(false) {
                    preset_picked = Some((ti, preset_sel));
                }
                if !mapped {
                    ui.add_space(8.0);
                    Frame::NONE.fill(AMBER_SOFT).stroke(Stroke::new(1.0, Color32::from_rgb(88, 69, 43))).corner_radius(8).inner_margin(Margin::symmetric(10, 7)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let (ir, _) = ui.allocate_exact_size(Vec2::new(16.0, 16.0), Sense::hover());
                            paint_icon(ui.painter(), ir.center(), 14.0, Icon::Info, ACCENT, 1.5);
                            ui.label(RichText::new("此音轨未映射到 RSE 采样（鼓组或无对应音色库）。效果链只作用于 RSE 声部，不会改变 SoundFont 音色。").size(11.5).color(Color32::from_rgb(232, 196, 148)));
                        });
                    });
                }
                ui.add_space(11.0);
                hrule(ui, LINE);
                ui.add_space(12.0);

                // ---------------- main: chain (left) + library (right)
                let available_h = ui.available_height();
                let main_h = (available_h - 30.0).clamp(360.0, 690.0);
                let gap = 16.0;
                let right_w = 310.0;
                let total_w = ui.available_width();
                let left_w = (total_w - right_w - gap).max(400.0);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;

                    // ===== left: signal chain
                    ui.allocate_ui_with_layout(Vec2::new(left_w, main_h), Layout::top_down(Align::Min), |ui| {
                        ui.set_width(left_w);
                        let len = self.rse_fx[ti].len();
                        ui.horizontal(|ui| {
                            ui.label(bold("信号链", 14.0, TEXT));
                            ui.label(RichText::new(format!("{len} 个模块")).size(11.0).color(MUTED_2));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new("输入  ↓  自上而下  ↓  输出").size(10.5).color(FAINT));
                            });
                        });
                        ui.add_space(7.0);
                        let list_h = (main_h - 30.0).max(120.0);
                        if len == 0 {
                            Frame::NONE.fill(SURFACE_2).stroke(Stroke::new(1.0, LINE)).corner_radius(12).inner_margin(Margin::symmetric(18, 22)).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.set_min_height((list_h - 48.0).max(180.0));
                                ui.with_layout(Layout::top_down(Align::Center), |ui| {
                                    ui.add_space(((list_h - 160.0) * 0.32).max(12.0));
                                    let (glyph, _) = ui.allocate_exact_size(Vec2::new(48.0, 48.0), Sense::hover());
                                    ui.painter().circle_filled(glyph.center(), 24.0, SURFACE_3);
                                    paint_icon(ui.painter(), glyph.center(), 24.0, Icon::Sliders, if mapped { ACCENT } else { MUTED_2 }, 1.8);
                                    ui.add_space(10.0);
                                    ui.label(bold("这条音轨还没有效果器", 15.0, TEXT));
                                    ui.add_space(3.0);
                                    ui.label(RichText::new("当前为干声直出。从右侧效果器库搜索或按类别挑选模块，")
                                        .size(11.5).color(MUTED));
                                    ui.label(RichText::new("添加后会立即接入这条音轨的 RSE 信号链。").size(11.5).color(MUTED));
                                });
                            });
                        } else {
                            egui::ScrollArea::vertical().id_salt("rse-fx-chain-scroll").max_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = 0.0;
                                for fi in 0..len {
                                    let is_open = expanded == Some(fi);
                                    let reveal = self.fx_ui.pending_scroll == Some((ti, fi));
                                    let ev = {
                                        let spec = &mut self.rse_fx[ti][fi];
                                        block_card(ui, fi, len, spec, is_open, reveal)
                                    };
                                    if ev.reset {
                                        let spec = &mut self.rse_fx[ti][fi];
                                        spec.params = spec.model.defaults.to_vec();
                                        spec.bypass = false;
                                        edited = Some(ti);
                                    }
                                    if ev.edited {
                                        edited = Some(ti);
                                    }
                                    if ev.toggle {
                                        expanded = if is_open { None } else { Some(fi) };
                                    }
                                    if ev.up {
                                        move_up = Some((ti, fi));
                                    }
                                    if ev.down {
                                        move_down = Some((ti, fi));
                                    }
                                    if ev.remove {
                                        remove = Some((ti, fi));
                                    }
                                    let _ = ev.hovered;

                                    // connector line between cards
                                    if fi + 1 < len {
                                        let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 16.0), Sense::hover());
                                        let x = r.left() + 25.0;
                                        ui.painter().line_segment([Pos2::new(x, r.top()), Pos2::new(x, r.bottom())], Stroke::new(1.5, LINE_STRONG));
                                        paint_icon(ui.painter(), Pos2::new(x, r.center().y), 12.0, Icon::ChevronDown, MUTED_2, 1.8);
                                    } else {
                                        ui.add_space(8.0);
                                    }
                                }
                            });
                        }
                    });

                    // ===== right: searchable model library
                    Frame::NONE.fill(SURFACE_0).stroke(Stroke::new(1.0, LINE)).corner_radius(12).inner_margin(Margin::symmetric(12, 12)).show(ui, |ui| {
                        ui.vertical(|ui| {
                        ui.set_width(right_w - 26.0);
                        ui.set_min_height(main_h - 26.0);
                        ui.spacing_mut().item_spacing.y = 4.0;
                        ui.horizontal(|ui| {
                            ui.label(bold("效果器库", 14.5, TEXT));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(format!("{} 个模型", crate::rse_catalog::MODELS.len())).size(10.5).color(MUTED_2));
                            });
                        });
                        ui.label(RichText::new("搜索或按类别浏览，点击模块即可加入当前音轨").size(10.5).color(MUTED_2));
                        ui.add_space(3.0);
                        // search field
                        let search_resp = Frame::NONE.fill(SURFACE_1).stroke(Stroke::new(1.0, LINE_STRONG)).corner_radius(8).inner_margin(Margin::symmetric(8, 4)).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 5.0;
                                let (ir, _) = ui.allocate_exact_size(Vec2::new(16.0, 22.0), Sense::hover());
                                paint_icon(ui.painter(), ir.center(), 14.0, Icon::Search, MUTED_2, 1.6);
                                let tw = (ui.available_width() - 24.0).max(60.0);
                                ui.add(egui::TextEdit::singleline(&mut self.fx_ui.search).hint_text(RichText::new("搜索名称、ID 或类型").size(11.5).color(MUTED_2)).frame(Frame::NONE).desired_width(tw).font(FontId::new(12.0, FontFamily::Proportional)).margin(Margin::symmetric(0, 4)).text_color(TEXT));
                                if !self.fx_ui.search.is_empty() {
                                    if icon_button(ui, Icon::Close, 20.0, true, false, "清空搜索").clicked() {
                                        self.fx_ui.search.clear();
                                    }
                                }
                            });
                        });
                        let _ = search_resp;
                        ui.add_space(2.0);
                        // category filter + result count
                        let categories = crate::rse_catalog::categories();
                        let mut filter = self.fx_ui.category;
                        let query = self.fx_ui.search.trim().to_lowercase();
                        let results: Vec<&'static ModelDef> = crate::rse_catalog::MODELS.iter().filter(|m| {
                            let cat_ok = filter.map(|c| c == m.category).unwrap_or(true);
                            if !cat_ok { return false; }
                            if query.is_empty() { return true; }
                            let name = friendly_name(m.id).to_lowercase();
                            name.contains(&query) || m.id.to_lowercase().contains(&query) || m.category.to_lowercase().contains(&query)
                        }).collect();
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("类别").size(11.0).color(MUTED));
                            egui::ComboBox::from_id_salt("fx-library-category").width(132.0)
                                .selected_text(if filter.is_none() { "全部类别" } else { category_short(filter.unwrap()) })
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut filter, None, "全部类别");
                                    for c in &categories {
                                        ui.selectable_value(&mut filter, Some(*c), format!("{}  ·  {}", category_short(c), c));
                                    }
                                });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(format!("{} 个结果", results.len())).size(10.5).color(if results.is_empty() { ACCENT } else { MUTED_2 }));
                            });
                        });
                        self.fx_ui.category = filter;
                        ui.add_space(3.0);
                        let list_h = (main_h - 26.0 - 130.0).max(120.0);
                        egui::ScrollArea::vertical().id_salt("fx-library-scroll").max_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = 2.0;
                            if results.is_empty() {
                                ui.add_space(18.0);
                                ui.vertical_centered(|ui| {
                                    ui.label(RichText::new("没有匹配的模块").size(12.5).color(TEXT_SOFT));
                                    ui.label(RichText::new("换个关键词，或把类别切回「全部类别」。").size(11.0).color(MUTED_2));
                                    if soft_button(ui, "清除筛选", Vec2::new(88.0, 28.0), 11.5, true).clicked() {
                                        self.fx_ui.search.clear();
                                        self.fx_ui.category = None;
                                    }
                                });
                                ui.add_space(12.0);
                            } else {
                                for c in &categories {
                                    let group: Vec<&&ModelDef> = results.iter().filter(|m| m.category == *c).collect();
                                    if group.is_empty() { continue; }
                                    let (hr, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), Sense::hover());
                                    let hg = ui.painter().layout_no_wrap(format!("{}  ·  {}", category_short(c), group.len()), bold_font(10.5), ACCENT);
                                    ui.painter().galley(Pos2::new(hr.left() + 4.0, hr.center().y - hg.size().y * 0.5), hg, ACCENT);
                                    for m in group {
                                        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 40.0), Sense::click());
                                        let hovered = resp.hovered();
                                        if hovered {
                                            ui.painter().rect_filled(rect, 8.0, SURFACE_2);
                                            ui.painter().rect_stroke(rect.shrink(0.5), 8.0, Stroke::new(1.0, LINE_STRONG), StrokeKind::Inside);
                                        }
                                        let name_color = if hovered { TEXT } else { TEXT_SOFT };
                                        let ng = fit_galley(ui.painter(), friendly_name(m.id), bold_font(12.0), name_color, rect.width() - 44.0);
                                        ui.painter().galley(Pos2::new(rect.left() + 8.0, rect.top() + 4.0), ng, name_color);
                                        let ig = fit_galley(ui.painter(), m.id, FontId::new(9.5, FontFamily::Monospace), if hovered { MUTED } else { MUTED_2 }, rect.width() - 44.0);
                                        ui.painter().galley(Pos2::new(rect.left() + 8.0, rect.bottom() - ig.size().y - 4.0), ig, if hovered { MUTED } else { MUTED_2 });
                                        let plus = Rect::from_center_size(Pos2::new(rect.right() - 19.0, rect.center().y), Vec2::new(22.0, 22.0));
                                        ui.painter().rect_filled(plus, 6.0, if hovered { ACCENT } else { SURFACE_2 });
                                        ui.painter().rect_stroke(plus.shrink(0.5), 6.0, Stroke::new(1.0, if hovered { ACCENT } else { LINE_STRONG }), StrokeKind::Inside);
                                        paint_icon(ui.painter(), plus.center(), 12.0, Icon::Plus, if hovered { ACCENT_DARK } else { MUTED }, 1.8);
                                        if hovered {
                                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                        }
                                        if resp.on_hover_text(format!("添加到当前音轨：{}（{}）", friendly_name(m.id), m.id)).clicked() {
                                            add_id = Some(m.id);
                                        }
                                    }
                                    ui.add_space(4.0);
                                }
                            }
                        });
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            let (ir, _) = ui.allocate_exact_size(Vec2::new(16.0, 16.0), Sense::hover());
                            paint_icon(ui.painter(), ir.center(), 13.0, Icon::Info, MUTED_2, 1.4);
                            ui.label(RichText::new("参数为 0–100% 归一化值 · GP Studio 模拟风格建模").size(10.0).color(MUTED_2)).on_hover_text("旋钮直接绑定 rse_fx::FxSpec.params（0..1），拖动即刻生效。\n名称与 ID 来自真实 RSE 类目录；E03/E04/A05/E30–E32 等主要模型已按恢复的原生 XML 校准旋钮顺序、范围和默认值，其余部分型号仍使用简化控件。\n声音由 GP Studio 自研的模拟风格 DSP 建模产生，并非 Overloud 原厂算法复刻；M16 通道条与 I00/I01 内部音量不在此库。");
                        });
                        });
                    });
                });
            });

        // ---------------- commit pure-UI state and audio edits after painting
        self.rse_fx_open = open && !close;
        self.fx_ui.pending_scroll = None;
        if let Some(nt) = new_track_sel {
            self.rse_fx_track = nt;
            expanded = if self.rse_fx.get(nt).map(|v| !v.is_empty()).unwrap_or(false) { Some(0) } else { None };
            self.fx_ui.expanded_track = Some(nt);
            self.fx_ui.expanded_block = expanded;
        }
        if let Some(id) = add_id {
            if let Some(spec) = FxSpec::from_model(id) {
                let ti = self.rse_fx_track.min(self.rse_fx.len().saturating_sub(1));
                let idx = self.rse_fx[ti].len();
                self.rse_fx[ti].push(spec);
                edited = Some(ti);
                expanded = Some(idx);
                self.fx_ui.expanded_track = Some(ti);
                self.fx_ui.expanded_block = Some(idx);
                self.fx_ui.pending_scroll = Some((ti, idx));
            }
        }
        if let Some((t, idx)) = preset_reset {
            if let Some(sound) = self.rse_sounds.get(t).and_then(|v| v.get(idx)) {
                if t < self.rse_fx.len() {
                    self.rse_fx[t] = sound.fx.clone();
                    edited = Some(t);
                    expanded = if self.rse_fx[t].is_empty() { None } else { Some(0) };
                    self.fx_ui.expanded_track = Some(t);
                    self.fx_ui.expanded_block = expanded;
                }
            }
        }
        if let Some((t, fi)) = move_up {
            if t < self.rse_fx.len() && fi > 0 && fi < self.rse_fx[t].len() {
                self.rse_fx[t].swap(fi, fi - 1);
                edited = Some(t);
                if expanded == Some(fi) { expanded = Some(fi - 1); }
                else if expanded == Some(fi - 1) { expanded = Some(fi); }
            }
        }
        if let Some((t, fi)) = move_down {
            if t < self.rse_fx.len() && fi + 1 < self.rse_fx[t].len() {
                self.rse_fx[t].swap(fi, fi + 1);
                edited = Some(t);
                if expanded == Some(fi) { expanded = Some(fi + 1); }
                else if expanded == Some(fi + 1) { expanded = Some(fi); }
            }
        }
        if let Some((t, fi)) = remove {
            if t < self.rse_fx.len() && fi < self.rse_fx[t].len() {
                self.rse_fx[t].remove(fi);
                let new_len = self.rse_fx[t].len();
                let _ = new_len;
                edited = Some(t);
                if expanded == Some(fi) {
                    expanded = if new_len == 0 { None } else { Some(fi.min(new_len - 1)) };
                } else if let Some(e) = expanded {
                    if e > fi { expanded = Some(e - 1); }
                }
            }
        }
        self.fx_ui.expanded_track = Some(self.rse_fx_track.min(n_tracks.saturating_sub(1)));
        self.fx_ui.expanded_block = expanded;
        if let Some((t, idx)) = preset_picked {
            let t = t.min(self.mix.len().saturating_sub(1));
            self.select_rse_sound(t, idx);
            expanded = if self.rse_fx.get(t).map(|v| !v.is_empty()).unwrap_or(false) { Some(0) } else { None };
            self.fx_ui.expanded_track = Some(t);
            self.fx_ui.expanded_block = expanded;
            self.fx_ui.pending_scroll = None;
        } else if let Some(t) = edited {
            self.apply_track_fx(t.min(self.mix.len().saturating_sub(1)));
        }
    }
}
