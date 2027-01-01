//! Editable chord-over-lyric sheets. A small ChordPro subset plus {strum: ...}.
use super::{chart_file, confirm, new_file};
use crate::ui_theme::studio::*;
use egui::{self, vec2, Align2, Color32, FontId, RichText, Sense, Stroke, Ui};
use std::{collections::BTreeMap, path::Path};

const START:&str="{title: 我的弹唱谱}\n{key: C}\n{capo: 0}\n{time: 4/4}\n{strum: D - D U - U D U}\n\n{comment: 主歌}\n[C]在这里写歌词， [G]在换和弦的字前加标记\n\n{comment: 副歌}\n[Am]输入下一句歌词    [F]继续填写";
const INK: Color32 = Color32::from_rgb(33, 36, 42);
const BLUE: Color32 = Color32::from_rgb(28, 86, 152);
pub(super) const SHAPES: &[(&str, &str)] = &[
    ("C", "x32010"),
    ("D", "xx0232"),
    ("E", "022100"),
    ("F", "133211"),
    ("G", "320003"),
    ("A", "x02220"),
    ("B", "x24442"),
    ("Am", "x02210"),
    ("Bm", "x24432"),
    ("Cm", "x35543"),
    ("Dm", "xx0231"),
    ("Em", "022000"),
    ("Fm", "133111"),
    ("Gm", "355333"),
    ("C7", "x32310"),
    ("D7", "xx0212"),
    ("E7", "020100"),
    ("F7", "131211"),
    ("G7", "320001"),
    ("A7", "x02020"),
    ("B7", "x21202"),
    ("Am7", "x02010"),
    ("Em7", "020000"),
    ("Dm7", "xx0211"),
    ("Bm7", "x24232"),
    ("Cmaj7", "x32000"),
    ("Fmaj7", "xx3210"),
    ("Dsus4", "xx0233"),
    ("Asus4", "x02230"),
    ("Cadd9", "x32033"),
    ("G/B", "x20003"),
    ("C/E", "032010"),
    ("D/F#", "200232"),
    ("F#m", "244222"),
    ("C#m", "x46654"),
    ("Bb", "x13331"),
    ("F#", "244322"),
    ("Eb", "x65343"),
];
#[derive(Default)]
struct Sheet<'a> {
    title: &'a str,
    meta: Vec<String>,
    chords: Vec<&'a str>,
    custom: BTreeMap<&'a str, &'a str>,
    rows: Vec<Row<'a>>,
}
enum Row<'a> {
    Section(&'a str),
    Strum(&'a str),
    Line(Vec<(&'a str, &'a str)>),
    Gap,
}
fn segments(mut line: &str) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    let mut chord = "";
    while let Some((before, tail)) = line.split_once('[') {
        let Some((name, rest)) = tail.split_once(']') else {
            break;
        };
        if !before.is_empty() || !chord.is_empty() {
            out.push((chord, before))
        }
        chord = name.trim();
        line = rest;
    }
    out.push((chord, line));
    out
}
fn parse(text: &str) -> Sheet<'_> {
    let mut s = Sheet::default();
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            s.rows.push(Row::Gap);
            continue;
        }
        if let Some((k, v)) = line
            .strip_prefix('{')
            .and_then(|v| v.strip_suffix('}'))
            .and_then(|v| v.split_once(':'))
        {
            let v = v.trim();
            match k.trim() {
                "title" | "t" => s.title = v,
                "key" => s.meta.push(format!("调性  {v}")),
                "capo" => s.meta.push(format!("Capo  {v}")),
                "time" => s.meta.push(format!("拍号  {v}")),
                "tempo" => s.meta.push(format!("{v} BPM")),
                "artist" | "subtitle" | "st" => s.meta.push(v.into()),
                "comment" | "c" => s.rows.push(Row::Section(v)),
                "strum" => s.rows.push(Row::Strum(v)),
                "define" => {
                    if let Some((name, shape)) = v.split_once(" frets ") {
                        s.custom.insert(name.trim(), shape);
                    }
                }
                _ => s.rows.push(Row::Section(line)),
            }
            continue;
        }
        let cells = segments(line);
        for &(name, _) in &cells {
            if !name.is_empty() && !s.chords.contains(&name) {
                s.chords.push(name)
            }
        }
        s.rows.push(Row::Line(cells));
    }
    s
}
pub(super) fn frets(s: &str) -> Option<[i32; 6]> {
    let vals: Vec<_> = if s.contains(' ') {
        s.split_whitespace().map(str::to_owned).collect()
    } else {
        s.chars().map(|c| c.to_string()).collect()
    };
    let mut out = [0; 6];
    if vals.len() != 6 {
        return None;
    }
    for (i, x) in vals.iter().enumerate() {
        out[i] = if x.eq_ignore_ascii_case("x") {
            -1
        } else {
            x.parse().ok()?
        };
        if !(-1..=36).contains(&out[i]) {
            return None;
        }
    }
    let first = *out.iter().filter(|v| **v > 0).min().unwrap_or(&1);
    if out.iter().any(|v| *v > first + 4) {
        return None;
    }
    Some(out)
}
pub(super) fn diagram(ui: &mut Ui, name: &str, shape: Option<[i32; 6]>) {
    let (rect, resp) = ui.allocate_exact_size(vec2(104., 126.), Sense::hover());
    let p = ui.painter_at(rect);
    if let Some(d) = shape.and_then(|frets| {
        crate::chord_diagram::Diagram::new(
            name,
            gp_render::chords::Shape {
                frets,
                fingers: [0; 6],
            },
            crate::chord_diagram::STANDARD,
            None,
        )
    }) {
        d.paint(&p, rect.center_top(), 14.);
    } else {
        p.text(
            rect.center_top(),
            Align2::CENTER_TOP,
            name,
            FontId::proportional(16.),
            BLUE,
        );
        p.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "自定指法",
            FontId::proportional(12.),
            Color32::GRAY,
        );
        resp.on_hover_text("添加 {define: 和弦名 frets x 3 2 0 1 0} 指定六根弦");
    }
}
fn strum(ui: &mut Ui, pattern: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.label(bold("刷弦", 13., BLUE));
        for c in pattern.chars().filter(|c| !c.is_whitespace()) {
            let (r, _) = ui.allocate_exact_size(vec2(21., 30.), Sense::hover());
            let p = ui.painter();
            let center = r.center();
            match c {
                'D' | 'd' | '↓' | 'U' | 'u' | '↑' => {
                    let dir = if matches!(c, 'U' | 'u' | '↑') {
                        -1.
                    } else {
                        1.
                    };
                    let end = center + vec2(0., dir * 9.);
                    let pen = Stroke::new(1.8, INK);
                    p.line_segment([center - vec2(0., dir * 9.), end], pen);
                    for dx in [-5., 5.] {
                        p.line_segment([end, end + vec2(dx, -6. * dir)], pen);
                    }
                }
                _ => {
                    p.text(
                        center,
                        Align2::CENTER_CENTER,
                        c,
                        FontId::proportional(15.),
                        INK,
                    );
                }
            }
        }
    });
}
pub(super) struct Chart {
    text: String,
    saved: String,
    message: String,
    generation: u64,
}
impl Default for Chart {
    fn default() -> Self {
        Self {
            text: START.into(),
            saved: START.into(),
            message: String::new(),
            generation: 0,
        }
    }
}
impl Chart {
    pub(super) fn dirty(&self) -> bool {
        self.text != self.saved
    }
    fn replace(&mut self, text: String) {
        if self.dirty() && !confirm("台湾谱尚未保存，确定放弃当前内容吗？") {
            return;
        }
        self.saved = text.clone();
        self.text = text;
        self.generation += 1;
        self.message.clear();
    }
    pub(super) fn load(&mut self, path: &Path) {
        match std::fs::read_to_string(path) {
            Ok(text) => self.replace(text.trim_start_matches('\u{feff}').into()),
            Err(e) => self.message = format!("无法打开 · {e}"),
        }
    }
    pub(super) fn save(&mut self) {
        let Some(mut path) = rfd::FileDialog::new()
            .add_filter("台湾谱", &["cho", "chordpro"])
            .set_file_name("弹唱谱.cho")
            .save_file()
        else {
            return;
        };
        if !chart_file(&path) {
            path.set_extension("cho");
        }
        match new_file(&path, self.text.as_bytes()) {
            Ok(()) => {
                self.saved = self.text.clone();
                self.message = format!("已另存 · {}", path.display())
            }
            Err(e) => self.message = format!("{e:#}"),
        }
    }
    pub(super) fn controls(&mut self, ui: &mut Ui, read_only: &mut bool) {
        ui.horizontal(|ui| {
            if ui
                .button("读谱")
                .on_hover_text("隐藏编辑栏，按 Esc 返回")
                .clicked()
            {
                *read_only = true;
            }
            if ui.button("新建").clicked() {
                self.replace("{title: }\n{key: C}\n{capo: 0}\n{time: 4/4}\n\n".into())
            }
            if ui.button("打开").clicked() {
                if let Some(p) = rfd::FileDialog::new()
                    .add_filter("台湾谱", &["cho", "chordpro"])
                    .pick_file()
                {
                    self.load(&p)
                }
            }
            if ui
                .button(if self.dirty() { "另存 •" } else { "另存" })
                .clicked()
            {
                self.save()
            }
        });
        if !self.message.is_empty() {
            ui.colored_label(AMBER, &self.message);
        }
        ui.label(
            RichText::new("将光标放在歌词前，点击和弦插入。")
                .size(12.)
                .color(MUTED),
        );
        let mut add = None;
        ui.horizontal_wrapped(|ui| {
            for chord in [
                "C", "G", "Am", "F", "Dm", "Em", "D", "A", "E", "Bm", "G7", "Fmaj7",
            ] {
                if ui.button(chord).clicked() {
                    add = Some(format!("[{chord}]"));
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            for (name, s) in [
                ("段落", "\n{comment: 主歌}\n"),
                ("刷弦", "\n{strum: D - D U - U D U}\n"),
                ("指法图", "\n{define: C frets x 3 2 0 1 0}\n"),
            ] {
                if ui.button(name).clicked() {
                    add = Some(s.to_string());
                }
            }
        });
        ui.collapsing("标记说明",|ui|{
            ui.label("[C] 放在要换和弦的字前。D 下刷，U 上刷，X 切音，- 空拍。指法从六弦到一弦，x 不弹，0 空弦。可用 Ctrl+Z 撤销。");
        });
        let h = ui.available_height().max(100.);
        egui::ScrollArea::vertical()
            .id_salt("lyrics-input")
            .max_height(h)
            .show(ui, |ui| {
                let id = ui.scope_id().with(("chart-source", self.generation));
                if let Some(mark) = add {
                    let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                    let offset = state
                        .cursor
                        .char_range()
                        .map_or(self.text.chars().count(), |r| r.primary.index.0);
                    let byte = self
                        .text
                        .char_indices()
                        .nth(offset)
                        .map_or(self.text.len(), |v| v.0);
                    self.text.insert_str(byte, &mark);
                    state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::one(
                            egui::text::CCursor::new(offset + mark.chars().count()),
                        )));
                    state.store(ui.ctx(), id);
                    ui.memory_mut(|m| m.request_focus(id));
                }
                ui.add(
                    egui::TextEdit::multiline(&mut self.text)
                        .id(id)
                        .desired_width(f32::INFINITY)
                        .desired_rows(18)
                        .font(FontId::proportional(15.)),
                );
            });
    }
    pub(super) fn preview(&self, ui: &mut Ui) {
        let sheet = parse(&self.text);
        egui::Frame::NONE
            .fill(Color32::WHITE)
            .inner_margin(26)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("chart-preview")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = vec2(6., 8.);
                        ui.label(bold(
                            if sheet.title.is_empty() {
                                "未命名弹唱谱"
                            } else {
                                sheet.title
                            },
                            27.,
                            INK,
                        ));
                        ui.label(
                            RichText::new(sheet.meta.join("     ·     "))
                                .size(14.)
                                .color(Color32::DARK_GRAY),
                        );
                        ui.add_space(6.);
                        ui.horizontal_wrapped(|ui| {
                            for name in sheet.chords {
                                let shape = sheet.custom.get(name).copied().or_else(|| {
                                    SHAPES.iter().find(|(n, _)| *n == name).map(|(_, s)| *s)
                                });
                                diagram(ui, name, shape.and_then(frets));
                            }
                        });
                        ui.separator();
                        for row in sheet.rows {
                            match row {
                                Row::Gap => ui.add_space(8.),
                                Row::Section(text) => {
                                    ui.label(bold(text, 15., BLUE));
                                }
                                Row::Strum(s) => strum(ui, s),
                                Row::Line(cells) => {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = vec2(0., 7.);
                                        for (chord, words) in cells {
                                            let width = ui.max_rect().width().max(40.);
                                            let galley = ui.painter().layout(
                                                words.into(),
                                                FontId::proportional(19.),
                                                INK,
                                                width,
                                            );
                                            let label = ui.painter().layout(
                                                chord.into(),
                                                FontId::proportional(16.),
                                                BLUE,
                                                width,
                                            );
                                            let (r, _) = ui.allocate_exact_size(
                                                vec2(
                                                    galley.size().x.max(label.size().x + 10.),
                                                    galley.size().y + label.size().y + 3.,
                                                ),
                                                Sense::hover(),
                                            );
                                            ui.painter().galley(
                                                r.min + vec2(0., label.size().y + 3.),
                                                galley,
                                                INK,
                                            );
                                            ui.painter().galley(r.min, label, BLUE);
                                        }
                                    });
                                }
                            }
                        }
                    });
            });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_alignment_and_adjacent_chords() {
        assert_eq!(
            segments("前[C]字[G][Am]字["),
            vec![("", "前"), ("C", "字"), ("G", ""), ("Am", "字[")]
        );
    }
    #[test]
    fn diagrams_and_strums() {
        for (_, s) in SHAPES {
            assert!(frets(s).is_some())
        }
        let sheet = parse("{define: G/B frets x 2 0 0 0 3}\n{strum: D U}\n[G/B]字[G/B]");
        assert_eq!(sheet.chords, vec!["G/B"]);
        assert_eq!(frets(sheet.custom["G/B"]), Some([-1, 2, 0, 0, 0, 3]));
        assert!(matches!(sheet.rows[0], Row::Strum("D U")));
        assert!(frets("x 0 9").is_none());
    }
}
