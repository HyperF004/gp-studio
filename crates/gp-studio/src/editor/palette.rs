use super::*;
use egui::{vec2, Align2, Color32, FontId, Rect, Sense};
use gp_render::model::{HarmonicType, Vibrato};
use tab::{BeatTool as B, Mark as N, Measure as M};
pub(super) fn chord_change(
    track: usize,
    name: &str,
    shape: [i32; 6],
    opens: &[i32],
    written_offset: i32,
) -> Change {
    Change::Chord {
        track,
        name: name.into(),
        shape,
        opens: opens.try_into().expect("six-string chord"),
        written_offset,
    }
}
pub(super) enum Input {
    Chord(usize),
    Tempo(u16),
    Count(u8),
    Text(String),
    Lyrics(String),
    Section(String),
    Time(u8, u8),
    Key(i8),
    Tuplet(i64, i64),
}
pub(super) enum Glyph<'a> {
    Label(&'a str),
    Music(usize),
}
impl<'a> From<&'a str> for Glyph<'a> {
    fn from(v: &'a str) -> Self {
        Self::Label(v)
    }
}
impl From<usize> for Glyph<'_> {
    fn from(v: usize) -> Self {
        Self::Music(v)
    }
}
// Bravura (SIL OFL, see assets/Bravura-OFL.txt), 8 columns of 64px ink-centred glyphs.
fn atlas(ctx: &egui::Context) -> egui::TextureHandle {
    let id = egui::Id::unique("bravura-palette");
    if let Some(tex) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return tex;
    }
    let img = image::load_from_memory(include_bytes!("../../../../assets/palette.png"))
        .unwrap()
        .into_rgba8();
    let tex = ctx.load_texture(
        "Bravura",
        egui::ColorImage::from_rgba_unmultiplied(
            [img.width() as usize, img.height() as usize],
            img.as_raw(),
        ),
        egui::TextureOptions::LINEAR,
    );
    ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
    tex
}
pub(super) fn icon<'a>(
    ui: &mut Ui,
    g: impl Into<Glyph<'a>>,
    name: &str,
    active: bool,
    enabled: bool,
) -> bool {
    let (rect, r) = ui.allocate_exact_size(
        vec2(32., 32.),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    if ui.is_rect_visible(rect) {
        if active || enabled && r.hovered() {
            ui.painter()
                .rect_filled(rect, 6., if active { ACCENT_SOFT } else { SURFACE_2 });
        }
        let ink = if !enabled {
            Color32::from_gray(110)
        } else if active {
            ACCENT_HOVER
        } else if r.hovered() {
            TEXT
        } else {
            TEXT_SOFT
        };
        match g.into() {
            Glyph::Label(
                s @ ("↶" | "↷" | "⇩" | "✓" | "⌢" | "⌒" | "+♪" | "−♪" | "♫³" | "♫" | "♪♪"),
            ) => {
                let p = ui.painter();
                let at = |x, y| rect.center() + vec2(x, y);
                let stroke = egui::Stroke::new(1.6, ink);
                let line = |pts: &[(f32, f32)]| {
                    p.add(egui::Shape::line(
                        pts.iter().map(|&(x, y)| at(x, y)).collect(),
                        stroke,
                    ));
                };
                match s {
                    "↶" | "↷" => {
                        let d = if s == "↶" { 1. } else { -1. };
                        line(&[(-3. * d, -8.), (-9. * d, -3.), (-3. * d, 2.)]);
                        line(&[
                            (-9. * d, -3.),
                            (4. * d, -3.),
                            (7. * d, -2.),
                            (9. * d, 1.),
                            (9. * d, 4.),
                            (7. * d, 7.),
                            (3. * d, 8.),
                            (-2. * d, 8.),
                        ]);
                    }
                    "⇩" => {
                        line(&[(0., -9.), (0., 4.)]);
                        line(&[(-5., -1.), (0., 4.), (5., -1.)]);
                        line(&[(-8., 4.), (-8., 9.), (8., 9.), (8., 4.)]);
                    }
                    "✓" => line(&[(-8., 0.), (-2., 6.), (9., -7.)]),
                    "⌢" | "⌒" => {
                        line(&[(-10., 2.), (-6., -1.), (0., -2.), (6., -1.), (10., 2.)]);
                        if s == "⌒" {
                            for x in [-8., 8.] {
                                p.circle_filled(at(x, 5.), 2., ink);
                            }
                        }
                    }
                    "+♪" | "−♪" => {
                        p.text(
                            at(-7., 0.),
                            Align2::CENTER_CENTER,
                            &s[..s.len() - 3],
                            FontId::proportional(16.),
                            ink,
                        );
                        let uv = Rect::from_min_size(egui::pos2(0.375, 0.), vec2(0.125, 0.1));
                        p.image(
                            atlas(ui.ctx()).id(),
                            Rect::from_center_size(at(6., 0.), vec2(21., 21.)),
                            uv,
                            ink,
                        );
                    }
                    _ => {
                        for x in [-4., 8.] {
                            p.circle_filled(at(x - 2., 7.), 2.6, ink);
                            line(&[(x, 7.), (x, -6.)]);
                        }
                        if s != "♪♪" {
                            line(&[(-4., -6.), (8., -6.)])
                        } else {
                            for x in [-4., 8.] {
                                line(&[(x, -6.), (x + 3., -2.), (x + 3., 1.)]);
                            }
                        }
                        if s == "♫³" {
                            p.text(
                                at(2., -10.),
                                Align2::CENTER_CENTER,
                                "3",
                                FontId::proportional(10.),
                                ink,
                            );
                        }
                    }
                }
            }
            Glyph::Label(s) => {
                let size = match s.chars().count() {
                    0 | 1 => 18.,
                    2 => 15.,
                    3 => 13.,
                    _ => 11.,
                };
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    s,
                    FontId::proportional(size),
                    ink,
                );
            }
            Glyph::Music(i) => {
                let tex = atlas(ui.ctx());
                let min = egui::pos2((i % 8) as f32 / 8., (i / 8) as f32 / 10.);
                let uv = Rect::from_min_size(min, vec2(0.125, 0.1));
                let size = match i {
                    0 | 10 | 13 | 31 | 32 | 35 | 36 | 37 | 39 | 57 | 58 => 16.,
                    33 => 6.,
                    34 => 12.,
                    _ => 25.,
                };
                ui.painter().image(
                    tex.id(),
                    Rect::from_center_size(rect.center(), vec2(size, size)),
                    uv,
                    ink,
                );
            }
        }
    }
    r.on_hover_text(name).clicked() && enabled
}
fn divider(ui: &mut Ui) {
    ui.add_space(3.);
    ui.separator();
    ui.add_space(3.);
}
impl Tab {
    pub(super) fn panel(
        &mut self,
        ui: &mut Ui,
        doc: &LoadedDoc,
        track: usize,
        voice: usize,
        pos: f64,
    ) -> Option<Op> {
        let mut op = None;
        let shortcuts = !ui.ctx().egui_wants_keyboard_input()
            && ui.is_enabled()
            && (self.pending.is_none() || self.typing);
        ui.style_mut().explanation_tooltips = false;
        ui.spacing_mut().item_spacing = egui::vec2(3., 3.);
        ui.horizontal(|ui| {
            for v in 0..4 {
                if icon(
                    ui,
                    ["1", "2", "3", "4"][v],
                    ["声部一", "声部二", "声部三", "声部四"][v],
                    voice == v,
                    self.pending.is_none() || self.typing,
                ) {
                    op = Some(Op::Voice(v))
                }
            }
            ui.add_space(9.);
            if icon(ui, "↶", "撤销", false, !self.undo.is_empty() || self.typing) {
                op = Some(Op::Undo)
            }
            if icon(ui, "↷", "重做", false, !self.redo.is_empty()) {
                op = Some(Op::Redo)
            }
            if icon(ui, "⇩", "另存副本", self.changed(), true) {
                op = Some(Op::Save)
            }
        });
        if self.pending.is_some() && !self.typing {
            ui.disable();
        }
        if !self.status.is_empty() {
            ui.colored_label(AMBER, &self.status);
        }
        if !matches!(score::extension_of(&doc.info.path).as_str(), "gp" | "gpif") {
            ui.label("音符编辑支持 GP8 .gp 和 .gpif。请先将旧版乐谱另存为 GP8。");
            return op;
        }
        let model = &doc.score_model;
        let tr = model.tracks.get(track)?;
        if tr.tuning.is_empty() || tr.percussion {
            ui.label("请选择有弦调音信息的吉他或贝斯音轨。");
            return op;
        }
        let written_offset = if tr.transposition != 0 {
            -tr.transposition.clamp(-48, 48)
        } else {
            12
        };
        if let Some(target) = self.extending {
            ui.monospace(format!("{:03}.01", target.measure + 1));
            if doc.layout.staff_slot_of_track(track) == target.slot && voice == target.voice {
                if let Some(merge) = self.typed_fret(target, ui.input(|i| i.time)) {
                    return Some(Op::Fret(
                        target,
                        Change::Put {
                            fret: self.fret,
                            open: tr.tuning[target.string].saturating_add(tr.capo),
                            written_offset,
                            fingers: Fingers::default(),
                        },
                        merge,
                    ));
                }
            }
            return op;
        }
        let timeline = &doc.timeline;
        let i = timeline.index_at(pos);
        let Some(base) = timeline.stops.get(i) else {
            ui.label("正在定位谱面…");
            return op;
        };
        let slot = *gp_render::staff_slots_of_track(&doc.layout, track).first()?;
        self.tail = self.tail.take().filter(|v| {
            v.slot == slot && v.voice == voice && v.stop.t_sec == pos && v.stop.mb == base.mb
        });
        let tail = self.tail.clone();
        let stop = tail.as_ref().map_or(base, |t| &t.stop);
        let Some(bar) = model.bar_of(stop.mb, slot) else {
            return op;
        };
        let beats = bar.voices.get(voice).map(Vec::as_slice).unwrap_or_default();
        let b = beats.get(stop.beat);
        if voice > bar.voices.len() {
            ui.colored_label(AMBER, "请按顺序建立声部");
            return op;
        }
        let notes = b.map(|b| b.notes.as_slice()).unwrap_or_default();
        let count = tr.tuning.len();
        let mut string = self.string.filter(|n| *n < count).unwrap_or_else(|| {
            notes
                .iter()
                .map(|n| n.string as usize)
                .filter(|n| *n < count)
                .max()
                .unwrap_or(count - 1)
        });
        let at_end = stop.mb + 1 == doc.info.bars && stop.beat + 1 == beats.len() && tail.is_none();
        let extra = if tail.is_none() {
            navigation::Tail::after(doc, stop, slot, voice, beats)
        } else {
            None
        };
        ui.horizontal(|ui| {
            if icon(ui, "‹", "上一拍", false, i > 0 || tail.is_some()) {
                self.tail = None;
                op = Some(Op::Seek(if tail.is_some() {
                    base.t_sec
                } else {
                    timeline.stops[i - 1].t_sec
                }))
            }
            ui.monospace(format!("{:03}.{:02}", stop.mb + 1, stop.beat + 1));
            if icon(
                ui,
                "›",
                "下一拍",
                false,
                at_end || extra.is_some() || i + 1 < timeline.stops.len(),
            ) {
                self.advance = true;
            }
            if self.advance && (self.pending.is_none() || self.typing && b.is_some()) {
                self.advance = false;
                if let Some(mut next) = extra {
                    next.stop.t_sec = pos;
                    self.string = Some(string);
                    self.prefix = None;
                    self.tail = Some(next);
                } else if at_end {
                    self.string = Some(string);
                    op = Some(Op::Edit(
                        Target {
                            measure: stop.mb,
                            slot,
                            voice,
                            beat: stop.beat,
                            string,
                        },
                        Change::ExtendBar,
                    ));
                } else if let Some(next) = timeline.stops.get(i + 1) {
                    op = Some(Op::Seek(next.t_sec));
                }
            }
            let (sum, capacity, bad) = meter(doc, stop.mb, slot, voice).unwrap_or((
                0.,
                crate::view::time_quarters(model.master_bars[stop.mb].time.as_deref()),
                false,
            ));
            ui.colored_label(
                if bad {
                    egui::Color32::from_rgb(255, 99, 99)
                } else {
                    MUTED
                },
                format!("  {sum:.2} / {capacity:.2}"),
            )
            .on_hover_text("小节拍数");
            if bad {
                ui.colored_label(
                    egui::Color32::from_rgb(255, 99, 99),
                    format!("{:+.2}", sum - capacity),
                )
                .on_hover_text(if sum > capacity { "超拍" } else { "欠拍" });
            }
        });
        ui.horizontal_wrapped(|ui| {
            for s in (0..count).rev() {
                let n = notes.iter().find(|n| n.string == s as i32);
                let t = Target {
                    measure: stop.mb,
                    slot,
                    voice,
                    beat: stop.beat,
                    string: s,
                };
                let f = if let Some(c) = self.cell(t) {
                    c.label()
                } else {
                    match n {
                        Some(n) if n.dead => "×".into(),
                        _ => n.and_then(|n| n.fret).map_or("–".into(), |f| f.to_string()),
                    }
                };
                if icon(
                    ui,
                    f.as_str(),
                    &format!("第 {} 弦", count - s),
                    string == s,
                    true,
                ) {
                    string = s;
                    self.string = Some(s);
                }
            }
            if icon(
                ui,
                "[C]",
                "和弦指法图",
                false,
                tr.tuning.as_slice() == [40, 45, 50, 55, 59, 64],
            ) {
                self.input = Some(Input::Chord(0))
            }
        });
        let target = Target {
            measure: stop.mb,
            slot,
            voice,
            beat: stop.beat,
            string,
        };
        let note = notes.iter().find(|n| n.string == string as i32);
        if self.target != Some(target) {
            self.target = Some(target);
            self.input = None;
            self.fret = note.and_then(|n| n.fret).unwrap_or(0).max(0);
            self.fingers = note
                .map(|n| Fingers {
                    left: n.left_finger.clone(),
                    right: n.right_finger.clone(),
                    muted: n.dead,
                    palm: n.palm_muted,
                    ring: n.let_ring,
                    tap: n.tapped,
                    hopo: n.hopo_origin,
                    short: n.accent.is_staccato(),
                    vibrato: n.vibrato != gp_render::model::Vibrato::None,
                })
                .unwrap_or_default();
            if let Some(c) = self.cell(target) {
                (self.fret, self.fingers) = c.note.clone().unwrap_or_default();
            }
        }
        let typed = self.typed_fret(target, ui.input(|i| i.time));
        let mut apply = false;
        let mut change = None;
        let has = self
            .cell(target)
            .map_or(note.is_some(), |c| c.note.is_some());
        let n = note.cloned().unwrap_or_default();
        let m = &model.master_bars[stop.mb];
        let empty = gp_render::model::BeatModel::default();
        let beat = b.unwrap_or(&empty);
        let (mut value, mut dots, mut tuplet) = tail
            .as_ref()
            .map(|v| v.rhythm)
            .or_else(|| b.map(navigation::rhythm))
            .unwrap_or((2, 0, None));
        let mut rhythm = false;
        macro_rules! tool {
            ($ui:expr,$g:expr,$name:expr,$on:expr,$enabled:expr,$c:expr) => {
                if icon($ui, $g, $name, $on, $enabled) {
                    change = Some($c)
                }
            };
        }
        macro_rules! nt {
            ($ui:expr,$g:expr,$name:expr,$on:expr,$c:expr) => {
                tool!($ui, $g, $name, $on, has, Change::Note($c))
            };
        }
        macro_rules! bt {
            ($ui:expr,$g:expr,$name:expr,$on:expr,$c:expr) => {
                tool!($ui, $g, $name, $on, b.is_some(), Change::Beat($c))
            };
        }
        ui.horizontal(|ui| {
            if icon(ui, "−", "降一品", false, self.fret > 0) {
                self.fret -= 1
            }
            ui.add(
                egui::DragValue::new(&mut self.fret)
                    .range(0..=36)
                    .speed(0.2),
            )
            .on_hover_text("品位");
            if icon(ui, "+", "升一品", false, self.fret < 36) {
                self.fret += 1
            }
            apply = icon(
                ui,
                "✓",
                if has { "应用品位" } else { "添加音符" },
                false,
                true,
            );
            tool!(ui, "×", "删除音符", false, has, Change::Delete);
            tool!(ui, "+♪", "插入休止符", false, true, Change::InsertRest);
            tool!(
                ui,
                "−♪",
                "删除整拍",
                false,
                b.is_some() && beats.len() > 1,
                Change::RemoveBeat
            );
        });
        if shortcuts && self.input.is_none() {
            apply |= ui.input(|i| i.key_pressed(Key::Enter));
        }
        if self.delete_note && has {
            change = Some(Change::Delete);
        }
        divider(ui);
        ui.horizontal(|ui| {
            tool!(
                ui,
                16,
                "高音谱号",
                bar.clef.as_deref() == Some("G2"),
                true,
                Change::Clef("G2")
            );
            tool!(
                ui,
                17,
                "低音谱号",
                bar.clef.as_deref() == Some("F4"),
                true,
                Change::Clef("F4")
            );
            if icon(ui, 18, "调号", m.accidentals != 0, true) {
                self.input = Some(Input::Key(m.accidentals as i8))
            }
            if icon(ui, "4/4", "拍号", false, true) {
                let (a, d) = m
                    .time
                    .as_deref()
                    .unwrap_or("4/4")
                    .split_once('/')
                    .unwrap_or(("4", "4"));
                self.input = Some(Input::Time(a.parse().unwrap_or(4), d.parse().unwrap_or(4)))
            }
            tool!(
                ui,
                "♫³",
                "摇摆节奏",
                m.marks.iter().any(|s| s == "Swing"),
                true,
                Change::Measure(M::Swing)
            );
            tool!(
                ui,
                25,
                "双小节线",
                m.double_bar,
                true,
                Change::Measure(M::Double)
            );
            tool!(
                ui,
                26,
                "重复前一小节",
                bar.simile.as_deref() == Some("Simple"),
                stop.mb > 0 && matches!(bar.simile.as_deref(), None | Some("Simple")),
                Change::Simile(if bar.simile.is_some() { "" } else { "Simple" })
            );
            if icon(
                ui,
                27,
                "重复前两小节",
                false,
                stop.mb >= 2
                    && stop.mb + 1 < model.master_bars.len()
                    && matches!(bar.simile.as_deref(), None | Some("FirstOfDouble"))
                    && model.bar_of(stop.mb + 1, slot).is_some_and(|v| {
                        if bar.simile.is_some() {
                            v.simile.as_deref() == Some("SecondOfDouble")
                        } else {
                            v.simile.is_none()
                        }
                    }),
            ) {
                let clear = bar.simile.as_deref() == Some("FirstOfDouble");
                change = Some(Change::Pair(
                    Box::new(Change::Simile(if clear { "" } else { "FirstOfDouble" })),
                    Target {
                        measure: stop.mb + 1,
                        ..target
                    },
                    Box::new(Change::Simile(if clear { "" } else { "SecondOfDouble" })),
                ))
            }
        });
        ui.horizontal(|ui| {
            tool!(
                ui,
                23,
                "反复开始",
                m.repeat_start,
                true,
                Change::Measure(M::Repeat(true))
            );
            for k in 1..=2 {
                tool!(
                    ui,
                    if k == 1 { "1." } else { "2." },
                    if k == 1 {
                        "第一结尾"
                    } else {
                        "第二结尾"
                    },
                    m.marks.contains(&format!("{k}.")),
                    true,
                    Change::Measure(M::Ending(k))
                );
            }
            tool!(
                ui,
                24,
                "反复结束",
                m.repeat_end,
                true,
                Change::Measure(M::Repeat(false))
            );
            tool!(
                ui,
                28,
                "尾声记号",
                m.marks.iter().any(|s| s == "Coda"),
                true,
                Change::Measure(M::Target("Coda"))
            );
            tool!(
                ui,
                29,
                "反复记号",
                m.marks.iter().any(|s| s == "Segno"),
                true,
                Change::Measure(M::Target("Segno"))
            );
            if icon(ui, "[A]", "段落", !m.section.is_empty(), true) {
                self.input = Some(Input::Section(m.section.clone()))
            }
            if icon(ui, "TXT", "文字", beat.has_freetext, true) {
                self.input = Some(Input::Text(beat.text.clone()))
            }
        });
        ui.horizontal(|ui| {
            tool!(
                ui,
                "Fine",
                "结束记号",
                m.marks.iter().any(|v| v == "Fine"),
                true,
                Change::Measure(M::Target("Fine"))
            );
            for (g, name, v) in [
                ("D.C.", "从头反复", "DaCapo"),
                ("D.S.", "从记号反复", "DalSegno"),
                ("DC.F", "从头反复至结束", "DaCapoAlFine"),
                ("DS.F", "从记号反复至结束", "DalSegnoAlFine"),
                ("DC.C", "从头反复至尾声", "DaCapoAlCoda"),
                ("DS.C", "从记号反复至尾声", "DalSegnoAlCoda"),
                ("→C", "跳至尾声", "DaCoda"),
            ] {
                tool!(
                    ui,
                    g,
                    name,
                    doc.layout.master_bars[stop.mb].jump.as_deref() == Some(v),
                    true,
                    Change::Measure(M::Jump(v))
                );
            }
        });
        ui.horizontal(|ui| {
            if icon(ui, "La", "歌词", !beat.lyric.is_empty(), true) {
                self.input = Some(Input::Lyrics(beat.lyric.clone()))
            }
            for (j, (v, label)) in [
                ("8va", "高八度"),
                ("8vb", "低八度"),
                ("15ma", "高两个八度"),
                ("15mb", "低两个八度"),
            ]
            .into_iter()
            .enumerate()
            {
                bt!(
                    ui,
                    if j % 2 == 1 {
                        Glyph::Label(v)
                    } else {
                        Glyph::Music(64 + j)
                    },
                    label,
                    beat.annotations.iter().any(|s| s == v),
                    B::Octave(v)
                );
            }
            bt!(ui, "/", "斜线记谱", beat.slashed, B::Slashed);
            bt!(
                ui,
                2,
                "符干向上",
                beat.stem_orientation.as_deref() == Some("Upward"),
                B::Stem("Upward")
            );
            bt!(
                ui,
                59,
                "符干向下",
                beat.stem_orientation.as_deref() == Some("Downward"),
                B::Stem("Downward")
            );
        });
        divider(ui);
        ui.horizontal(|ui| {
            for (j, label) in [
                "全音符",
                "二分音符",
                "四分音符",
                "八分音符",
                "十六分音符",
                "三十二分音符",
                "六十四分音符",
            ]
            .into_iter()
            .enumerate()
            {
                if icon(ui, j, label, value == j, true) {
                    value = j;
                    rhythm = true
                }
            }
            tool!(ui, 7, "休止符", beat.rest, true, Change::Rest);
        });
        ui.horizontal(|ui| {
            for (k, g, name) in [(1, "•", "附点"), (2, "••", "双附点")] {
                if icon(ui, g, name, dots == k, true) {
                    dots = if dots == k { 0 } else { k };
                    rhythm = true
                }
            }
            if icon(ui, "3:2", "三连音", tuplet == Some((3, 2)), true) {
                tuplet = if tuplet == Some((3, 2)) {
                    None
                } else {
                    Some((3, 2))
                };
                rhythm = true
            }
            if icon(ui, "n:m", "自定义连音", tuplet.is_some(), true) {
                let (a, d) = tuplet.unwrap_or((5, 4));
                self.input = Some(Input::Tuplet(a, d))
            }
            bt!(
                ui,
                "♫",
                "开始连梁",
                beat.beam.as_deref() == Some("Begin"),
                B::Beam("Begin")
            );
            bt!(
                ui,
                "♪♪",
                "结束连梁",
                beat.beam.as_deref() == Some("End"),
                B::Beam("End")
            );
            let offset = beats
                .iter()
                .take(stop.beat)
                .fold(gp_layout::Rat::ZERO, |a, v| a.add(v.duration));
            let frac = offset.mul(gp_layout::Rat::new(1, 4));
            tool!(
                ui,
                30,
                "延长记号",
                m.fermatas.contains(&offset),
                true,
                Change::Measure(M::Fermata(format!("{}/{}", frac.num(), frac.den())))
            );
            bt!(ui, 39, "死拍", beat.dead_slapped, B::DeadSlap);
        });
        ui.horizontal(|ui| {
            for (g, v, name) in [
                (22, -2, "重降"),
                (19, -1, "降号"),
                (20, 0, "还原"),
                (18, 1, "升号"),
                (21, 2, "重升"),
            ] {
                nt!(
                    ui,
                    g,
                    name,
                    n.written.is_some_and(|p| p.2 == v),
                    N::Alter(v)
                );
            }
            for (g, v, name) in [
                (52, "1/2", "单斜线震音"),
                (53, "1/4", "双斜线震音"),
                (54, "1/8", "三斜线震音"),
            ] {
                bt!(
                    ui,
                    g,
                    name,
                    beat.tremolo == gp_render::model::TremoloPicking::from_gpif(v),
                    B::Tremolo(v)
                );
            }
        });
        ui.horizontal(|ui| {
            for (j, (v, label)) in [
                ("PPP", "极弱"),
                ("PP", "很弱"),
                ("P", "弱"),
                ("MP", "中弱"),
                ("MF", "中强"),
                ("F", "强"),
                ("FF", "很强"),
                ("FFF", "极强"),
            ]
            .into_iter()
            .enumerate()
            {
                bt!(
                    ui,
                    8 + j,
                    label,
                    beat.dynamic
                        .as_deref()
                        .is_some_and(|s| s.eq_ignore_ascii_case(v)),
                    B::Dynamic(v)
                );
            }
        });
        ui.horizontal(|ui| {
            bt!(
                ui,
                61,
                "渐强",
                beat.hairpin.as_deref() == Some("Crescendo"),
                B::Hairpin("Crescendo")
            );
            bt!(
                ui,
                62,
                "渐弱",
                beat.hairpin.as_deref() == Some("Decrescendo"),
                B::Hairpin("Decrescendo")
            );
            bt!(
                ui,
                42,
                "淡入",
                beat.fade.as_deref() == Some("FadeIn"),
                B::Fade("FadeIn")
            );
            bt!(
                ui,
                43,
                "淡出",
                beat.fade.as_deref() == Some("FadeOut"),
                B::Fade("FadeOut")
            );
            bt!(
                ui,
                44,
                "音量起伏",
                beat.fade.as_deref() == Some("VolumeSwell"),
                B::Fade("VolumeSwell")
            );
            bt!(
                ui,
                50,
                "拍前倚音",
                beat.annotations.iter().any(|s| s == "gr."),
                B::Grace("BeforeBeat")
            );
            bt!(
                ui,
                51,
                "拍上倚音",
                beat.annotations.iter().any(|s| s == "gr+"),
                B::Grace("OnBeat")
            );
            bt!(
                ui,
                60,
                "摇把下压",
                beat.annotations.iter().any(|s| s == "dip"),
                B::Dip
            );
        });
        divider(ui);
        let next = if stop.beat + 1 < beats.len() {
            Target {
                beat: stop.beat + 1,
                ..target
            }
        } else {
            Target {
                measure: stop.mb + 1,
                beat: 0,
                ..target
            }
        };
        let adjacent = model
            .bar_of(next.measure, slot)
            .filter(|bar| bar.simile.is_none())
            .and_then(|bar| bar.voices.get(voice))
            .and_then(|v| v.get(next.beat));
        let dest = adjacent.and_then(|b| b.notes.iter().find(|n| n.string == string as i32));
        ui.horizontal(|ui| {
            nt!(ui, "(•)", "幽灵音", n.ghost, N::Ghost);
            for (g, bit, label) in [
                (31, 8, "重音"),
                (32, 4, "强重音"),
                (33, 1, "短音"),
                (34, 2, "极短音"),
                (35, 16, "保持音"),
            ] {
                nt!(ui, g, label, n.accent.0 & bit != 0, N::Accent(bit));
            }
            if icon(
                ui,
                "⌒",
                "延音线",
                n.tie_origin,
                has && dest.is_some_and(|d| d.fret == n.fret),
            ) {
                let on = !n.tie_origin;
                change = Some(Change::Pair(
                    Box::new(Change::Note(N::Tie(true, on))),
                    next,
                    Box::new(Change::Note(N::Tie(false, on))),
                ))
            }
            if icon(
                ui,
                "⌢",
                "连奏线",
                beat.legato_origin,
                has && adjacent.is_some_and(|b| !b.rest),
            ) {
                let on = !beat.legato_origin;
                change = Some(Change::Pair(
                    Box::new(Change::Beat(B::Legato(true, on))),
                    next,
                    Box::new(Change::Beat(B::Legato(false, on))),
                ))
            }
        });
        ui.horizontal(|ui| {
            for (g, label, flag) in [
                ("X", "死音", &mut self.fingers.muted),
                ("P.M.", "掌根闷音", &mut self.fingers.palm),
                ("L.R.", "延响", &mut self.fingers.ring),
            ] {
                if icon(ui, g, label, *flag, has) {
                    *flag = !*flag;
                    apply = true
                }
            }
            nt!(
                ui,
                57,
                "自然泛音",
                n.harmonic.is_some_and(|h| h.kind == HarmonicType::Natural),
                N::Harmonic("Natural")
            );
            nt!(
                ui,
                58,
                "人工泛音",
                n.harmonic
                    .is_some_and(|h| h.kind == HarmonicType::Artificial),
                N::Harmonic("Artificial")
            );
            nt!(
                ui,
                "P.H.",
                "捏弦泛音",
                n.harmonic.is_some_and(|h| h.kind == HarmonicType::Pinch),
                N::Harmonic("Pinch")
            );
            nt!(
                ui,
                "½↑",
                "半音推弦",
                n.bend.is_some_and(|b| b.dest == 50.),
                N::Bend(50)
            );
            nt!(
                ui,
                "1↑",
                "全音推弦",
                n.bend.is_some_and(|b| b.dest == 100.),
                N::Bend(100)
            );
        });
        let slide = n.slide.unwrap_or_default();
        ui.horizontal(|ui| {
            for (g, label, bit, on) in [
                ("x↗", "向上刮弦", 128, slide.out_upwards_scrape),
                ("x↘", "向下刮弦", 64, slide.out_downwards_scrape),
                ("1⌒3", "连奏滑音", 2, slide.legato),
                ("1/3", "换把滑音", 1, slide.shift),
                ("/3", "低音滑入", 16, slide.into_from_below),
                ("＼3", "高音滑入", 32, slide.into_from_above),
                ("3＼", "向下滑出", 4, slide.out_downwards),
                ("3/", "向上滑出", 8, slide.out_upwards),
            ] {
                nt!(ui, g, label, on, N::Slide(bit));
            }
        });
        ui.horizontal(|ui| {
            if icon(
                ui,
                "H/P",
                "击弦与勾弦",
                n.hopo_origin,
                has && dest.is_some(),
            ) {
                let on = !n.hopo_origin;
                change = Some(Change::Pair(
                    Box::new(Change::Note(N::Hopo(true, on))),
                    next,
                    Box::new(Change::Note(N::Hopo(false, on))),
                ))
            }
            let right = n.tapped && !n.left_tapped;
            nt!(
                ui,
                "tap",
                "右手点弦",
                right,
                N::Tap((!right).then_some(false))
            );
            bt!(
                ui,
                "slap",
                "拍弦",
                beat.annotations.iter().any(|s| s == "S"),
                B::Slap
            );
            bt!(
                ui,
                "pop",
                "勾弹",
                beat.annotations.iter().any(|s| s == "P"),
                B::Pop
            );
            nt!(
                ui,
                55,
                "揉弦",
                n.vibrato == Vibrato::Slight,
                N::Vibrato("Slight")
            );
            nt!(
                ui,
                56,
                "大幅揉弦",
                n.vibrato == Vibrato::Wide,
                N::Vibrato("Wide")
            );
            nt!(ui, 45, "颤音", n.trill.is_some(), N::Trill);
            nt!(
                ui,
                "T.H.",
                "点弦泛音",
                n.harmonic.is_some_and(|h| h.kind == HarmonicType::Tap),
                N::Harmonic("Tap")
            );
        });
        ui.horizontal(|ui| {
            bt!(
                ui,
                "↑",
                "向上扫弦",
                beat.annotations.iter().any(|s| s == "↑"),
                B::Brush("Up")
            );
            bt!(
                ui,
                "↓",
                "向下扫弦",
                beat.annotations.iter().any(|s| s == "↓"),
                B::Brush("Down")
            );
            bt!(
                ui,
                40,
                "向上琶音",
                beat.arpeggio == Some(gp_render::model::ArpeggioDirection::Up),
                B::Arpeggio("Up")
            );
            bt!(
                ui,
                41,
                "向下琶音",
                beat.arpeggio == Some(gp_render::model::ArpeggioDirection::Down),
                B::Arpeggio("Down")
            );
            bt!(
                ui,
                "rasg.",
                "轮扫",
                beat.annotations.iter().any(|s| s == "rasg."),
                B::Rasgueado
            );
            bt!(
                ui,
                36,
                "下拨",
                beat.pick_stroke == Some(gp_render::model::PickStroke::Down),
                B::Stroke("Down")
            );
            bt!(
                ui,
                37,
                "上拨",
                beat.pick_stroke == Some(gp_render::model::PickStroke::Up),
                B::Stroke("Up")
            );
        });
        ui.horizontal(|ui| {
            for (g, label, v) in [
                (48, "下波音", "LowerMordent"),
                (49, "上波音", "UpperMordent"),
                (46, "回音", "Turn"),
                (47, "逆回音", "InvertedTurn"),
            ] {
                nt!(
                    ui,
                    g,
                    label,
                    n.ornament.as_deref() == Some(v),
                    N::Ornament(v)
                );
            }
            nt!(
                ui,
                "S.H.",
                "半泛音",
                n.harmonic.is_some_and(|h| h.kind == HarmonicType::Semi),
                N::Harmonic("Semi")
            );
            nt!(
                ui,
                "F.B.",
                "反馈泛音",
                n.harmonic.is_some_and(|h| h.kind == HarmonicType::Feedback),
                N::Harmonic("Feedback")
            );
        });
        ui.horizontal(|ui| {
            bt!(
                ui,
                63,
                "拇指打板",
                beat.annotations.iter().any(|s| s == "golpe p"),
                B::Golpe("Thumb")
            );
            bt!(
                ui,
                "i•",
                "食指打板",
                beat.annotations.iter().any(|s| s == "golpe i"),
                B::Golpe("Finger")
            );
            bt!(
                ui,
                "o",
                "哇音踏板开",
                beat.annotations.iter().any(|s| s == "wah o"),
                B::Wah("Open")
            );
            bt!(
                ui,
                "+",
                "哇音踏板关",
                beat.annotations.iter().any(|s| s == "wah +"),
                B::Wah("Closed")
            );
            bt!(
                ui,
                "~V",
                "摇把揉弦",
                beat.annotations.iter().any(|s| s == "bar ~"),
                B::BarVibrato("Slight")
            );
            bt!(
                ui,
                "≈V",
                "摇把大幅揉弦",
                beat.annotations.iter().any(|s| s == "bar ~~"),
                B::BarVibrato("Wide")
            );
            bt!(
                ui,
                "0:00",
                "时间标记",
                beat.annotations.iter().any(|s| s.contains(':')),
                B::Timer((stop.t_sec * 1000.).round() as u64)
            );
        });
        ui.horizontal(|ui| {
            for (g, half, name) in [(70, false, "大横按"), (71, true, "小横按")] {
                let label = format!("{}{}", if half { "1/2 B" } else { "B" }, self.fret);
                tool!(
                    ui,
                    g,
                    name,
                    beat.annotations.contains(&label),
                    has && self.fret > 0,
                    Change::Beat(B::Barre(self.fret, half))
                );
            }
            let length = beats.iter().map(|v| v.duration.to_f64()).sum::<f64>();
            let position = beats
                .iter()
                .take(stop.beat)
                .map(|v| v.duration.to_f64())
                .sum::<f64>()
                / length.max(1e-8);
            for (g, down, name) in [(68, true, "踩下延音踏板"), (69, false, "松开延音踏板")]
            {
                let active = tr.pedals.get(&stop.mb).is_some_and(|v| {
                    v.iter()
                        .any(|&(p, d)| d == down && (position - p).abs() < 1e-6)
                });
                tool!(
                    ui,
                    g,
                    name,
                    active,
                    b.is_some(),
                    Change::Pedal {
                        track,
                        position,
                        down
                    }
                );
            }
            for (g, name, d) in [("↑n", "同音换到上弦", 1), ("↓n", "同音换到下弦", -1)]
            {
                let to = string.saturating_add_signed(d);
                let new_fret = n.fret.unwrap_or(0) + tr.tuning[string]
                    - tr.tuning.get(to).copied().unwrap_or(0);
                let ok = has
                    && !n.dead
                    && to < count
                    && to != string
                    && (0..=36).contains(&new_fret)
                    && !notes.iter().any(|v| v.string == to as i32);
                tool!(
                    ui,
                    g,
                    name,
                    false,
                    ok,
                    Change::Move {
                        string: to,
                        fret: new_fret
                    }
                );
            }
            tool!(
                ui,
                "free",
                "自由节拍",
                doc.layout.master_bars[stop.mb].free_time,
                true,
                Change::Measure(M::Free)
            );
        });
        ui.horizontal(|ui| {
            tool!(
                ui,
                "+|",
                "后插小节",
                false,
                true,
                Change::InsertBars {
                    before: false,
                    count: 1
                }
            );
            tool!(
                ui,
                "−|",
                "删除小节",
                false,
                doc.info.bars > 1,
                Change::RemoveBars(1)
            );
            let master = &doc.layout.master_bars[stop.mb];
            tool!(
                ui,
                "1/…",
                "弱起小节",
                master.anacrusis,
                true,
                Change::Measure(M::Pickup)
            );
            if icon(ui, "×n", "反复次数", m.repeat_end, true) {
                self.input = Some(Input::Count(
                    master.repeat_count.unwrap_or(2).clamp(2, 16) as u8
                ))
            }
            let tempo = doc.layout.tempo_bars.contains(&stop.mb);
            if icon(ui, 72, "小节速度", tempo, true) {
                self.input = Some(Input::Tempo(timeline.bpm_at(stop.mb).round() as u16))
            }
            tool!(ui, "−T", "移除速度变化", false, tempo, Change::Tempo(None));
            bt!(
                ui,
                "A",
                "自动符干",
                beat.stem_orientation.is_none(),
                B::Stem("")
            );
            bt!(ui, "♫A", "自动符杠", beat.beam.is_none(), B::Beam(""));
            nt!(
                ui,
                "LH",
                "左手点弦",
                n.left_tapped,
                N::Tap((!n.left_tapped).then_some(true))
            );
        });
        divider(ui);
        for (left, hand) in [
            (true, &mut self.fingers.left),
            (false, &mut self.fingers.right),
        ] {
            ui.horizontal(|ui| {
                ui.monospace(if left { " L " } else { " R " })
                    .on_hover_text(if left { "左手指法" } else { "右手指法" });
                for (j, k) in ["", "P", "I", "M", "A", "C"].into_iter().enumerate() {
                    let g = if left {
                        ["–", "T", "1", "2", "3", "4"]
                    } else {
                        ["–", "p", "i", "m", "a", "c"]
                    };
                    let name = format!(
                        "{}{}",
                        if left { "左手" } else { "右手" },
                        ["无指法", "拇指", "食指", "中指", "无名指", "小指"][j]
                    );
                    if icon(ui, g[j], &name, hand == k, true) {
                        *hand = k.into();
                        apply |= has
                    }
                }
            });
        }
        if let Some(input) = self.input.as_mut() {
            let mut close = false;
            egui::Window::new("参数")
                .id(egui::Id::unique("edit-value"))
                .title_bar(false)
                .resizable(false)
                .collapsible(false)
                .anchor(Align2::CENTER_CENTER, vec2(0., 0.))
                .show(ui.ctx(), |ui| {
                    ui.style_mut().explanation_tooltips = false;
                    ui.horizontal(|ui| {
                        let mut enter = false;
                        match input {
                            Input::Text(s) | Input::Section(s) | Input::Lyrics(s) => {
                                let r = ui.text_edit_singleline(s);
                                enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                            }
                            Input::Chord(i) => {
                                ui.vertical(|ui| {
                                    let (name, shape) = chart::SHAPES[*i];
                                    egui::Frame::NONE
                                        .fill(Color32::WHITE)
                                        .corner_radius(6.)
                                        .show(ui, |ui| {
                                            chart::diagram(ui, name, chart::frets(shape))
                                        });
                                    egui::Grid::new("chord-shapes")
                                        .num_columns(6)
                                        .show(ui, |ui| {
                                            for (j, (key, _)) in chart::SHAPES.iter().enumerate() {
                                                ui.selectable_value(i, j, *key);
                                                if j % 6 == 5 {
                                                    ui.end_row();
                                                }
                                            }
                                        });
                                });
                            }
                            Input::Tempo(v) => {
                                ui.add(egui::DragValue::new(v).range(20..=400).suffix(" BPM"));
                            }
                            Input::Count(v) => {
                                ui.add(egui::DragValue::new(v).range(2..=16).prefix("× "));
                            }
                            Input::Key(v) => {
                                ui.add(egui::DragValue::new(v).range(-7..=7));
                                ui.label(
                                    [
                                        "C♭", "G♭", "D♭", "A♭", "E♭", "B♭", "F", "C", "G", "D",
                                        "A", "E", "B", "F♯", "C♯",
                                    ][(*v as i32 + 7) as usize],
                                );
                            }
                            Input::Time(a, d) => {
                                ui.add(egui::DragValue::new(a).range(1..=32));
                                ui.label("/");
                                for den in [1, 2, 4, 8, 16, 32] {
                                    ui.selectable_value(d, den, den.to_string());
                                }
                            }
                            Input::Tuplet(a, d) => {
                                ui.add(egui::DragValue::new(a).range(1..=32));
                                ui.label(":");
                                ui.add(egui::DragValue::new(d).range(1..=32));
                            }
                        }
                        if icon(ui, "✓", "确定", true, true) || enter {
                            close = true;
                            change = match input {
                                Input::Tempo(v) => Some(Change::Tempo(Some(*v))),
                                Input::Count(v) => Some(Change::Measure(M::RepeatCount(*v))),
                                Input::Chord(i) => {
                                    let (name, shape) = chart::SHAPES[*i];
                                    let opens = tr
                                        .tuning
                                        .iter()
                                        .map(|n| n.saturating_add(tr.capo))
                                        .collect::<Vec<_>>();
                                    chart::frets(shape).map(|shape| {
                                        chord_change(track, name, shape, &opens, written_offset)
                                    })
                                }
                                Input::Text(s) => Some(Change::Beat(B::Text(s.clone()))),
                                Input::Lyrics(s) => Some(Change::Beat(B::Lyrics(s.clone()))),
                                Input::Section(s) => Some(Change::Measure(M::Section(s.clone()))),
                                Input::Key(v) => Some(Change::Measure(M::Key(*v))),
                                Input::Time(a, d) => Some(Change::Measure(M::Time(*a, *d))),
                                Input::Tuplet(a, d) => {
                                    tuplet = (*a != *d).then_some((*a, *d));
                                    rhythm = true;
                                    None
                                }
                            }
                        }
                        close |= icon(ui, "×", "取消", false, true)
                            || ui.input(|i| i.key_pressed(Key::Escape));
                    });
                });
            if close {
                self.input = None
            }
        }
        if rhythm {
            change = Some(Change::Rhythm {
                value,
                dots,
                tuplet,
            })
        }
        if apply || typed.is_some() {
            change = Some(Change::Put {
                fret: self.fret,
                open: tr.tuning[string].saturating_add(tr.capo),
                written_offset,
                fingers: self.fingers.clone(),
            })
        }
        change
            .map(|c| match typed {
                Some(merge) => Op::Fret(target, c, merge),
                None => Op::Edit(target, c),
            })
            .or(op)
    }
}
