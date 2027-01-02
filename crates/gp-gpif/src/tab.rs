//! Position-local TAB edits. Only the new path through the shared pools is
//! written. Unrelated tracks, automation and the original note stay intact.
use crate::{span, xml, Element, Id, Pitch};
use anyhow::{ensure, Context, Result};

mod ranges;
pub mod bulk;
mod tracks;
mod tuning;
pub use tracks::TrackSource;
pub use ranges::BarClip;
pub const MAX_INSERT_BARS: usize = 256;
pub const VALUES: [&str; 7] = ["Whole", "Half", "Quarter", "Eighth", "16th", "32nd", "64th"];
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct Fingers {
    pub left: String,
    pub right: String,
    pub muted: bool,
    pub palm: bool,
    pub ring: bool,
    pub tap: bool,
    pub hopo: bool,
    pub vibrato: bool,
    pub short: bool,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Target {
    pub measure: usize,
    pub slot: usize,
    pub voice: usize,
    pub beat: usize,
    pub string: usize,
}
#[derive(Clone)]
pub enum Change {
    RenameTrack { track: usize, name: String },
    Pair(Box<Change>, Target, Box<Change>),
    Retune { track: usize, pitches: Vec<i32> },
    Put {
        fret: i32,
        open: i32,
        written_offset: i32,
        fingers: Fingers,
    },
    Delete,
    Rest,
    Chord {
        track: usize,
        name: String,
        shape: [i32; 6],
        opens: [i32; 6],
        written_offset: i32,
    },
    Pedal {
        track: usize,
        position: f64,
        down: bool,
    },
    Move {
        string: usize,
        fret: i32,
    },
    Note(Mark),
    Beat(BeatTool),
    Measure(Measure),
    Clef(&'static str),
    Simile(&'static str),
    Rhythm {
        value: usize,
        dots: u8,
        tuplet: Option<(i64, i64)>,
    },
    Duration {
        value: usize,
        dotted: bool,
    },
    InsertRest,
    Append {
        value: usize,
        dots: u8,
        tuplet: Option<(i64, i64)>,
        change: Box<Change>,
    },
    RemoveBeat,
    InsertBars {
        before: bool,
        count: usize,
    },
    RemoveBars(usize),
    ExtendBar,
    AddTrack { name: String, instrument: TrackSource },
    PasteBars {
        before: bool,
        clip: BarClip,
    },
    RepeatRange {
        count: usize,
        passes: u8,
    },
    Tempo(Option<u16>),
}

#[derive(Clone, Debug)]
pub enum Mark {
    Tap(Option<bool>), // Some(true) selects the fretting hand.
    Alter(i32),
    Ghost,
    Accent(u8),
    Slide(u8),
    Harmonic(&'static str),
    Bend(u8),
    Trill,
    Vibrato(&'static str),
    Ornament(&'static str),
    Tie(bool, bool),
    Hopo(bool, bool),
}
#[derive(Clone, Debug)]
pub enum BeatTool {
    Dynamic(&'static str),
    Hairpin(&'static str),
    Stroke(&'static str),
    Brush(&'static str),
    Arpeggio(&'static str),
    Tremolo(&'static str),
    Fade(&'static str),
    Octave(&'static str),
    Grace(&'static str),
    Stem(&'static str),
    Beam(&'static str),
    Slashed,
    DeadSlap,
    Slap,
    Pop,
    Rasgueado,
    Dip,
    Timer(u64),
    Barre(i32, bool),
    Golpe(&'static str),
    Wah(&'static str),
    BarVibrato(&'static str),
    Text(String),
    Lyrics(String),
    Legato(bool, bool),
}
#[derive(Clone, Debug)]
pub enum Measure {
    Time(u8, u8),
    Key(i8),
    Double,
    Repeat(bool),
    Ending(u8),
    Section(String),
    Swing,
    Free,
    RepeatCount(u8),
    Pickup,
    Jump(&'static str),
    Target(&'static str),
    Fermata(String),
}
fn toggle(el: &mut Element, key: &str, value: &str) {
    if el.child_text_ref(key).is_some_and(|s| s.trim() == value) {
        set(el, key, "")
    } else {
        set(el, key, value)
    }
}
fn presence(el: &mut Element, key: &str) {
    if el.child(key).is_some() {
        set(el, key, "")
    } else {
        child(el, key);
    }
}
fn attr(el: &mut Element, k: &str, v: impl ToString) {
    el.attributes.retain(|(name, _)| name != k);
    el.attributes.push((k.into(), v.to_string()))
}
fn endpoint(el: &mut Element, key: &str, origin: bool, on: bool) {
    let e = child(el, key);
    attr(e, if origin { "origin" } else { "destination" }, on);
    let other = if origin { "destination" } else { "origin" };
    if e.attr(other).is_none() {
        attr(e, other, false)
    }
    if !on && e.attr(other) != Some("true") {
        set(el, key, "")
    }
}
fn prop<'a>(el: &'a Element, key: &str) -> Option<&'a Element> {
    el.child("Properties")?
        .children_named("Property")
        .find(|p| p.attr("name") == Some(key))
}
fn mark(n: &mut Element, m: Mark) -> Result<()> {
    use Mark::*;
    match m {
        Tap(hand) => {
            flag(n, &["Tapped", "LeftHandTapped", "RightHandTapped"], false);
            if let Some(left) = hand {
                flag(n, &[if left { "LeftHandTapped" } else { "Tapped" }], true)
            }
        }
        Alter(delta) => {
            ensure!((-2..=2).contains(&delta), "升降超出范围");
            ensure!(n.child("Tie").is_none(), "请先解除延音线");
            let pitch = prop(n, "TransposedPitch")
                .and_then(|p| p.child("Pitch"))
                .context("缺少记谱音高")?;
            let prev = crate::edit::accidental_offset(
                pitch.child_text_ref("Accidental").unwrap_or("").trim(),
            )
            .context("未知升降号")?;
            let shift = delta - prev;
            let fret = number(n, "Fret", "Fret")
                .context("没有品位")?
                .saturating_add(shift);
            ensure!((0..=36).contains(&fret), "品位超出范围");
            let midi = number(n, "Midi", "Number")
                .context("没有 MIDI 音高")?
                .saturating_add(shift);
            ensure!((0..=127).contains(&midi), "音高超出范围");
            for k in ["ConcertPitch", "TransposedPitch"] {
                let p = child(property(n, k), "Pitch");
                let a = crate::edit::accidental_offset(
                    p.child_text_ref("Accidental").unwrap_or("").trim(),
                )
                .context("未知升降号")?
                    + shift;
                ensure!((-2..=2).contains(&a), "移调后超出重升降范围");
                child(p, "Accidental").text = ["bb", "b", "", "#", "##"][(a + 2) as usize].into()
            }
            set(property(n, "Fret"), "Fret", &fret.to_string());
            set(property(n, "Midi"), "Number", &midi.to_string());
        }
        Ghost => {
            let on = n.child("AntiAccent").is_none()
                && n.child("Ghost").is_none()
                && prop(n, "Ghost").is_none();
            flag(n, &["Ghost"], false);
            set(n, "AntiAccent", if on { "normal" } else { "" })
        }
        Accent(bit) => {
            let mask = n
                .child_text_ref("Accent")
                .and_then(|s| s.trim().parse::<u8>().ok())
                .unwrap_or_default()
                ^ bit;
            if mask == 0 {
                set(n, "Accent", "")
            } else {
                set(n, "Accent", &mask.to_string())
            }
        }
        Slide(bit) => {
            let old = number(n, "Slide", "Flags").unwrap_or_default();
            let group = if bit & 48 != 0 { 48 } else { 207 };
            let mask = if old & bit as i32 != 0 {
                old & !(bit as i32)
            } else {
                (old & !group) | bit as i32
            };
            if mask == 0 {
                flag(n, &["Slide"], false)
            } else {
                set(property(n, "Slide"), "Flags", &mask.to_string())
            }
        }
        Harmonic(kind) => {
            let on = prop(n, "HarmonicType").and_then(|p| p.child_text_ref("HType")) != Some(kind);
            flag(n, &["Harmonic", "HarmonicType", "HarmonicFret"], false);
            if on {
                let fret = if kind == "Natural" {
                    number(n, "Fret", "Fret").unwrap_or(12)
                } else {
                    12
                };
                flag(n, &["Harmonic"], true);
                set(property(n, "HarmonicType"), "HType", kind);
                set(property(n, "HarmonicFret"), "HFret", &fret.to_string());
            }
        }
        Bend(amount) => {
            let on = prop(n, "BendDestinationValue")
                .and_then(|p| p.child_text_ref("Float"))
                .and_then(|s| s.trim().parse::<f32>().ok())
                != Some(amount as f32);
            flag(n, &["Bended"], on);
            for (key, value) in [
                ("BendOriginValue", 0),
                ("BendMiddleValue", amount),
                ("BendDestinationValue", amount),
                ("BendOriginOffset", 0),
                ("BendMiddleOffset1", 50),
                ("BendMiddleOffset2", 50),
                ("BendDestinationOffset", 100),
            ] {
                if on {
                    set(property(n, key), "Float", &value.to_string())
                } else {
                    flag(n, &[key], false)
                }
            }
        }
        Trill => {
            if n.child("Trill").is_some() {
                set(n, "Trill", "")
            } else {
                let midi = number(n, "Midi", "Number").context("找不到音高")?;
                ensure!((0..=125).contains(&midi), "颤音超出音域");
                set(n, "Trill", &(midi + 2).to_string())
            }
        }
        Vibrato(v) => toggle(n, "Vibrato", v),
        Ornament(v) => toggle(n, "Ornament", v),
        Tie(origin, on) => endpoint(n, "Tie", origin, on),
        Hopo(origin, on) => flag(
            n,
            &[if origin {
                "HopoOrigin"
            } else {
                "HopoDestination"
            }],
            on,
        ),
    }
    Ok(())
}
fn beat_tool(b: &mut Element, m: BeatTool) {
    use BeatTool::*;
    match m {
        Dynamic(v) => toggle(b, "Dynamic", v),
        Hairpin(v) => toggle(b, "Hairpin", v),
        Stroke(v) | Brush(v) => {
            let key = if matches!(m, Stroke(_)) {
                "PickStroke"
            } else {
                "Brush"
            };
            if prop(b, key).and_then(|p| p.child_text_ref("Direction")) == Some(v) {
                flag(b, &[key], false)
            } else {
                set(property(b, key), "Direction", v)
            }
        }
        Arpeggio(v) => toggle(b, "Arpeggio", v),
        Tremolo(v) => toggle(b, "Tremolo", v),
        Fade(v) => toggle(b, "Fadding", v),
        Octave(v) => toggle(b, "Ottavia", v),
        Grace(v) => toggle(b, "GraceNotes", v),
        Stem(v) => toggle(b, "TransposedPitchStemOrientation", v),
        Beam(v) => {
            let on = !v.is_empty() && b.child_text_ref("Beam") != Some(v);
            set(b, "Beam", if on { v } else { "" });
            let xs = child(b, "XProperties");
            xs.children.retain(|p| p.attr("id") != Some("1124204546"));
            if on {
                let mut x = node("XProperty", "");
                attr(&mut x, "id", 1124204546);
                set(&mut x, "Int", if v == "Begin" { "1" } else { "2" });
                xs.children.push(x);
            }
        }
        Timer(ms) => {
            if b.child("Timer").is_some() {
                set(b, "Timer", "")
            } else {
                set(b, "Timer", &ms.to_string())
            }
        }
        Barre(f, half) => {
            let remove = number(b, "BarreFret", "Fret") == Some(f)
                && number(b, "BarreString", "String") == Some(half as i32);
            flag(b, &["BarreFret", "BarreString"], false);
            if !remove {
                set(property(b, "BarreFret"), "Fret", &f.to_string());
                set(
                    property(b, "BarreString"),
                    "String",
                    if half { "1" } else { "0" },
                );
            }
        }
        Golpe(v) => toggle(b, "Golpe", v),
        Wah(v) => toggle(b, "Wah", v),
        BarVibrato(v) => {
            if prop(b, "VibratoWTremBar").and_then(|p| p.child_text_ref("Strength")) == Some(v) {
                flag(b, &["VibratoWTremBar"], false)
            } else {
                set(property(b, "VibratoWTremBar"), "Strength", v)
            }
        }
        Slashed => presence(b, "Slashed"),
        DeadSlap => presence(b, "DeadSlapped"),
        Slap | Pop => {
            let key = if matches!(m, Slap) {
                "Slapped"
            } else {
                "Popped"
            };
            let on = prop(b, key).is_none();
            flag(b, &["Slapped", "Popped"], false);
            flag(b, &[key], on)
        }
        Rasgueado => {
            if prop(b, "Rasgueado").is_some() {
                flag(b, &["Rasgueado"], false)
            } else {
                set(property(b, "Rasgueado"), "Rasgueado", "ii_1")
            }
        }
        Dip => {
            if b.child("Whammy").is_some() {
                set(b, "Whammy", "")
            } else {
                let w = child(b, "Whammy");
                for (k, v) in [
                    ("originOffset", 0),
                    ("originValue", 0),
                    ("middleOffset1", 50),
                    ("middleOffset2", 50),
                    ("middleValue", -100),
                    ("destinationOffset", 100),
                    ("destinationValue", 0),
                ] {
                    attr(w, k, v)
                }
            }
        }
        Text(s) => set(b, "FreeText", &s),
        Lyrics(s) => {
            let l = child(b, "Lyrics");
            child(l, "Line").text = s;
            if l.children.iter().all(|c| c.text.is_empty()) {
                set(b, "Lyrics", "")
            }
        }
        Legato(origin, on) => endpoint(b, "Legato", origin, on),
    }
}
fn measure_tool(el: &mut Element, m: Measure) -> Result<()> {
    use Measure::*;
    match m {
        Time(n, d) => {
            ensure!(n > 0 && d.is_power_of_two(), "无效拍号");
            set(el, "Time", &format!("{n}/{d}"))
        }
        Key(k) => {
            ensure!((-7..=7).contains(&k), "无效调号");
            set(child(el, "Key"), "AccidentalCount", &k.to_string())
        }
        Double => presence(el, "DoubleBar"),
        Repeat(start) => {
            let e = child(el, "Repeat");
            let key = if start { "start" } else { "end" };
            let on = e.attr(key) != Some("true");
            attr(e, key, on);
            for k in ["start", "end"] {
                if e.attr(k).is_none() {
                    attr(e, k, false)
                }
            }
            if e.attr("end") == Some("true") && e.attr("count").is_none() {
                attr(e, "count", 2)
            }
            if e.attr("start") == Some("false") && e.attr("end") == Some("false") {
                set(el, "Repeat", "")
            }
        }
        Ending(n) => toggle(el, "AlternateEndings", &n.to_string()),
        Section(s) => {
            if s.is_empty() {
                set(el, "Section", "")
            } else {
                set(child(el, "Section"), "Text", &s)
            }
        }
        Free => presence(el, "FreeTime"),
        Pickup => presence(el, "Anacrusis"),
        RepeatCount(count) => {
            ensure!((2..=16).contains(&count), "反复次数超出范围");
            let rep = child(el, "Repeat");
            if rep.attr("start").is_none() {
                attr(rep, "start", false)
            }
            attr(rep, "end", true);
            attr(rep, "count", count);
        }
        Jump(v) => toggle(child(el, "Directions"), "Jump", v),
        Swing => toggle(el, "TripletFeel", "Triplet8th"),
        Target(v) => {
            let ds = child(el, "Directions");
            if ds
                .children
                .iter()
                .any(|d| d.name == "Target" && d.text == v)
            {
                ds.children.retain(|d| d.name != "Target" || d.text != v)
            } else {
                ds.children.push(node("Target", v))
            }
        }
        Fermata(offset) => {
            let fs = child(el, "Fermatas");
            if let Some(i) = fs
                .children
                .iter()
                .position(|f| f.child_text_ref("Offset") == Some(offset.as_str()))
            {
                fs.children.remove(i);
            } else {
                let mut f = node("Fermata", "");
                set(&mut f, "Type", "Medium");
                set(&mut f, "Length", "1.5");
                set(&mut f, "Offset", &offset);
                fs.children.push(f)
            }
        }
    }
    Ok(())
}

fn node(name: &str, text: impl ToString) -> Element {
    Element {
        name: name.into(),
        text: text.to_string(),
        ..Default::default()
    }
}
fn child<'a>(el: &'a mut Element, name: &str) -> &'a mut Element {
    if let Some(i) = el.children.iter().position(|c| c.name == name) {
        return &mut el.children[i];
    }
    el.children.push(node(name, ""));
    el.children.last_mut().unwrap()
}
fn property<'a>(el: &'a mut Element, name: &str) -> &'a mut Element {
    let props = child(el, "Properties");
    if let Some(i) = props
        .children
        .iter()
        .position(|c| c.attr("name") == Some(name))
    {
        return &mut props.children[i];
    }
    let mut p = node("Property", "");
    p.attributes.push(("name".into(), name.into()));
    props.children.push(p);
    props.children.last_mut().unwrap()
}
fn number(el: &Element, name: &str, tag: &str) -> Option<i32> {
    el.child("Properties")?
        .children_named("Property")
        .find(|p| p.attr("name") == Some(name))?
        .child_text_ref(tag)?
        .trim()
        .parse()
        .ok()
}
fn set(el: &mut Element, tag: &str, value: &str) {
    if value.is_empty() {
        el.children.retain(|c| c.name != tag)
    } else {
        child(el, tag).text = value.into()
    }
}
fn flag(el: &mut Element, keys: &[&str], on: bool) {
    let has = |c: &Element| {
        keys.contains(&c.name.as_str()) || c.attr("name").is_some_and(|k| keys.contains(&k))
    };
    let exists = el.children.iter().any(has)
        || el
            .child("Properties")
            .is_some_and(|p| p.children.iter().any(has));
    if exists == on {
        return;
    }
    el.children.retain(|c| !has(c));
    child(el, "Properties").children.retain(|p| !has(p));
    if on {
        if keys[0] == "LetRing" {
            child(el, "LetRing");
        } else {
            child(property(el, keys[0]), "Enable");
        }
    }
}
fn write_note(n: &mut Element, fret: i32, open: i32, offset: i32, f: &Fingers) -> Result<()> {
    ensure!((0..=36).contains(&fret), "品位须在 0–36 之间");
    let old = number(n, "Fret", "Fret");
    let base = number(n, "Midi", "Number")
        .zip(old)
        .map_or(open, |(m, x)| m.saturating_sub(x));
    let midi = base.saturating_add(fret);
    ensure!((0..=127).contains(&midi), "超出 MIDI 音域");
    if old != Some(fret) {
        ensure!(n.child("Tie").is_none(), "请先解除延音线再修改音高");
        for (key, shift) in [("ConcertPitch", 0), ("TransposedPitch", offset)] {
            let p = child(property(n, key), "Pitch");
            let new = if let Some(prev) = old {
                let s = p.child_text("Step").context("缺少音名")?;
                let a = p.child_text("Accidental").unwrap_or_default();
                let octave = p
                    .child_text("Octave")
                    .context("缺少八度")?
                    .trim()
                    .parse::<i32>()?;
                let abs = 12 * octave.clamp(-3, 14)
                    + crate::edit::step_class(s.trim()).context("无效音名")?
                    + crate::edit::accidental_offset(a.trim()).context("无效升降号")?;
                abs + fret - prev.clamp(-1, 127)
            } else {
                midi + shift
            };
            let pitch = Pitch {
                step: "C",
                accidental: "",
                octave: 0,
            }
            .transpose(new);
            for (tag, v) in [
                ("Step", pitch.step),
                ("Accidental", pitch.accidental),
                ("Octave", &pitch.octave.to_string()),
            ] {
                child(p, tag).text = v.into();
            }
        }
        child(property(n, "Fret"), "Fret").text = fret.to_string();
        child(property(n, "Midi"), "Number").text = midi.to_string();
    }
    set(n, "LeftFingering", &f.left);
    set(n, "RightFingering", &f.right);
    flag(n, &["Muted", "Dead"], f.muted);
    flag(n, &["PalmMuted", "PalmMute"], f.palm);
    flag(n, &["LetRing"], f.ring);
    flag(n, &["Tapped", "LeftHandTapped", "RightHandTapped"], f.tap);
    flag(n, &["HopoOrigin"], f.hopo);
    if !f.vibrato {
        set(n, "Vibrato", "")
    } else if n.child("Vibrato").is_none() {
        set(n, "Vibrato", "Slight")
    }
    let accent = n
        .child_text("Accent")
        .and_then(|s| s.trim().parse::<u8>().ok())
        .unwrap_or(0);
    let mask = if f.short { accent | 1 } else { accent & !1 };
    if accent != mask {
        set(
            n,
            "Accent",
            &if mask == 0 {
                String::new()
            } else {
                mask.to_string()
            },
        )
    }
    Ok(())
}
fn encode(el: &Element, out: &mut String) {
    out.push('<');
    out.push_str(&el.name);
    for (k, v) in &el.attributes {
        out.push_str(&format!(
            " {k}=\"{}\"",
            quick_xml::escape::escape(v.as_str())
        ))
    }
    if el.children.is_empty() && el.text.is_empty() && el.name != "Accidental" {
        out.push_str("/>");
        return;
    }
    out.push('>');
    out.push_str(&quick_xml::escape::escape(el.text.as_str()));
    for c in &el.children {
        encode(c, out)
    }
    out.push_str("</");
    out.push_str(&el.name);
    out.push('>');
}
fn ids(el: &Element, name: &str) -> Result<Vec<Id>> {
    el.child_text_ref(name)
        .unwrap_or_default()
        .split_whitespace()
        .map(|s| Ok(s.parse()?))
        .collect()
}
fn list(el: &mut Element, name: &str, v: &[Id]) {
    set(
        el,
        name,
        &v.iter().map(Id::to_string).collect::<Vec<_>>().join(" "),
    )
}
struct Patch<'a> {
    source: &'a [u8],
    index: span::DocSpans,
    edits: Vec<(usize, usize, String)>,
}
impl Patch<'_> {
    fn get(&self, pool: &str, id: Id) -> Result<Element> {
        let (a, b) = self
            .index
            .object(pool, id)
            .with_context(|| format!("{pool} 缺少对象 {id}"))?;
        xml::parse(&self.source[a..b])
    }
    fn remove(&mut self, pool: &str, id: Id) -> Result<()> {
        let (a, b) = self.index.object(pool, id).context("找不到待移除的对象")?;
        self.edits.push((a, b, String::new()));
        Ok(())
    }
    // An object can be replaced in place only when the whole path to it is private.
    fn store(&mut self, pool: &str, el: Element, private: bool) -> Result<Id> {
        if private {
            let id = el.attr("id").context("对象缺少 ID")?.parse()?;
            let (a, b) = self.index.object(pool, id).context("找不到待更新的对象")?;
            let mut text = String::new();
            encode(&el, &mut text);
            self.edits.push((a, b, text));
            Ok(id)
        } else {
            self.append(pool, el)
        }
    }
    fn append(&mut self, pool: &str, el: Element) -> Result<Id> {
        Ok(self.append_many(pool, vec![el])?[0])
    }
    fn append_many(&mut self, pool: &str, els: Vec<Element>) -> Result<Vec<Id>> {
        let mut id = self.index.object_ids(pool).into_iter().max().unwrap_or(-1);
        let mut text = String::new();
        let mut ids = Vec::with_capacity(els.len());
        for mut el in els {
            id = id.checked_add(1).context("ID 超限")?;
            ids.push(id);
            attr(&mut el, "id", id);
            text.push('\n');
            encode(&el, &mut text);
        }
        let (a, b) = self.index.container(pool).context("缺少 GPIF 对象池")?;
        if self.source[a..b].ends_with(b"/>") {
            self.edits.push((a, b, format!("<{pool}>{text}</{pool}>")));
        } else {
            let at = self.index.append_point(self.source, pool)?;
            self.edits.push((at, at, text));
        }
        Ok(ids)
    }
}
pub fn edit(source: &[u8], t: Target, action: Change) -> Result<Vec<u8>> {
    if let Change::RenameTrack { track, name } = action {
        return tracks::rename(source, track, &name);
    }
    if let Change::Retune { track, pitches } = action {
        return tuning::apply(source, track, t.slot, &pitches);
    }
    if let Change::AddTrack {name,instrument}=action {return tracks::add(source,&name,instrument);}
    if let Change::ExtendBar = action {
        return ranges::extend(source, t);
    }
    if let Change::PasteBars { before, clip } = action {
        return ranges::paste(source, t.measure, before, clip);
    }
    if let Change::RepeatRange { count, passes } = action {
        return ranges::repeat(source, t.measure, count, passes);
    }
    if let Change::InsertBars { before, count } = action {
        let doc = crate::GpifDocument::parse(source)?;
        ensure!(t.measure < doc.master_bars.len(), "目标小节不存在");
        ensure!(
            (1..=MAX_INSERT_BARS).contains(&count),
            "每次可插入 1 至 {MAX_INSERT_BARS} 小节"
        );
        let start = t.measure + usize::from(!before);
        return Ok(doc.insert_bar_range(source, start, count)?.0);
    }
    if let Change::RemoveBars(count) = action {
        let doc = crate::GpifDocument::parse(source)?;
        let total = doc.master_bars.len();
        ensure!(
            count > 0 && count <= total.saturating_sub(t.measure),
            "删除范围超出谱面"
        );
        ensure!(count < total, "请至少保留一个小节");
        return Ok(doc.remove_bar_range(source, t.measure, count)?.0);
    }
    if let Change::Pair(a, t2, b) = action {
        return edit(&edit(source, t, *a)?, t2, *b);
    }
    let mut counts =
        std::collections::HashMap::<String, std::collections::HashMap<Id, usize>>::new();
    let index = span::index_with_lists(source, |pool, raw| {
        if !counts.contains_key(pool) {
            counts.insert(pool.into(), Default::default());
        }
        let refs = counts.get_mut(pool).unwrap();
        let body = std::str::from_utf8(raw)?
            .split_once('>')
            .context("对象列表无效")?
            .1
            .rsplit_once('<')
            .context("对象列表未闭合")?
            .0;
        let complex;
        let text = if body.contains(['<', '&']) {
            complex = xml::parse(raw)?;
            complex.text.as_str()
        } else {
            body
        };
        for s in text.split_whitespace() {
            let id = s.parse::<Id>()?;
            if id >= 0 {
                *refs.entry(id).or_default() += 1;
            }
        }
        Ok(())
    })?;
    let unique = |pool: &str, id: Id| counts.get(pool).and_then(|v| v.get(&id)) == Some(&1);
    let mut patch = Patch {
        source,
        index,
        edits: vec![],
    };
    let (ma, mb) = patch
        .index
        .child("MasterBars", t.measure)
        .context("小节不存在")?;
    if let Change::Pedal {
        track,
        position,
        down,
    } = action
    {
        ensure!((0.0..=1.0).contains(&position), "踏板位置无效");
        let (a, b) = patch.index.child("Tracks", track).context("找不到音轨")?;
        let mut tr = xml::parse(&source[a..b])?;
        let pool = child(&mut tr, "Automations");
        let mut same = false;
        let value = if down { "0 1" } else { "0 3" };
        pool.children.retain(|v| {
            if v.child_text_ref("Type") == Some("SustainPedal")
                && v.child_text_ref("Bar").and_then(|s| s.parse().ok()) == Some(t.measure)
                && v.child_text_ref("Position")
                    .and_then(|s| s.parse::<f64>().ok())
                    .is_some_and(|p| (p - position).abs() < 1e-6)
            {
                same = v.child_text_ref("Value") == Some(value);
                return false;
            }
            true
        });
        if !same {
            let mut e = node("Automation", "");
            set(&mut e, "Type", "SustainPedal");
            set(&mut e, "Linear", "false");
            set(&mut e, "Bar", &t.measure.to_string());
            set(&mut e, "Position", &position.to_string());
            set(&mut e, "Visible", "true");
            set(&mut e, "Value", value);
            pool.children.push(e)
        }
        let mut text = String::new();
        encode(&tr, &mut text);
        patch.edits.push((a, b, text));
        return patch.finish();
    }
    if let Change::Tempo(bpm) = action {
        let (a, b) = patch.index.container("MasterTrack").context("缺少主轨")?;
        let mut tr = xml::parse(&source[a..b])?;
        let autos = child(&mut tr, "Automations");
        let existing = autos.children.iter().position(|v| {
            v.child_text_ref("Type") == Some("Tempo")
                && v.child_text_ref("Bar").and_then(|s| s.trim().parse().ok()) == Some(t.measure)
                && v.child_text_ref("Position")
                    .and_then(|v| v.parse::<f64>().ok())
                    .unwrap_or(0.)
                    == 0.
        });
        if let Some(bpm) = bpm {
            ensure!((20..=400).contains(&bpm), "速度须在 20 至 400 之间");
            let mut e = existing
                .map(|i| autos.children.remove(i))
                .unwrap_or_else(|| node("Automation", ""));
            set(&mut e, "Type", "Tempo");
            set(&mut e, "Linear", "false");
            set(&mut e, "Bar", &t.measure.to_string());
            set(&mut e, "Position", "0");
            set(&mut e, "Visible", "true");
            set(&mut e, "Value", &format!("{bpm} 2"));
            autos
                .children
                .insert(existing.unwrap_or(autos.children.len()), e)
        } else if let Some(i) = existing {
            autos.children.remove(i);
        }
        let mut text = String::new();
        encode(&tr, &mut text);
        patch.edits.push((a, b, text));
        return patch.finish();
    }
    let mut master = xml::parse(&source[ma..mb])?;
    if let Change::Measure(m) = action {
        measure_tool(&mut master, m)?;
        let mut text = String::new();
        encode(&master, &mut text);
        let mut out = source.to_vec();
        out.splice(ma..mb, text.bytes());
        return Ok(out);
    }
    let mut bars = ids(&master, "Bars")?;
    let bar_id = bars.get_mut(t.slot).context("谱表不存在")?;
    let mut bar = patch.get("Bars", *bar_id)?;
    let private_bar = unique("Bars", *bar_id);
    if matches!(action, Change::Clef(_) | Change::Simile(_)) {
        match action {
            Change::Clef(c) => set(&mut bar, "Clef", c),
            Change::Simile(s) => set(&mut bar, "SimileMark", s),
            _ => unreachable!(),
        }
    } else {
        ensure!(bar.child("SimileMark").is_none(), "重复小节请在原小节编辑");
        let mut voices = ids(&bar, "Voices")?;
        voices.resize(voices.len().max(4), -1);
        let slot = voices
            .iter()
            .enumerate()
            .filter(|(_, v)| **v >= 0)
            .nth(t.voice)
            .map(|x| x.0)
            .or_else(|| {
                (voices.iter().filter(|&&v| v >= 0).count() == t.voice)
                    .then(|| voices.iter().rposition(|&v| v >= 0).map_or(0, |i| i + 1))
                    .filter(|&i| i < 4)
            })
            .context("请按顺序建立声部")?;
        let private_voice = private_bar && unique("Voices", voices[slot]);
        let mut voice = if voices[slot] < 0 {
            node("Voice", "")
        } else {
            patch.get("Voices", voices[slot])?
        };
        let mut beats = ids(&voice, "Beats")?;
        // A second digit may reach the worker after the first has created the beat.
        let (action, append) = match action {
            Change::Append {
                value,
                dots,
                tuplet,
                change,
            } => {
                ensure!(
                    matches!(
                        *change,
                        Change::Put { .. }
                            | Change::Rest
                            | Change::Chord { .. }
                            | Change::Rhythm { .. }
                            | Change::Beat(_)
                            | Change::InsertRest
                    ),
                    "无效的追加操作"
                );
                (
                    *change,
                    (t.beat == beats.len()).then_some((value, dots, tuplet)),
                )
            }
            other => (other, None),
        };
        let empty = beats.is_empty() || append.is_some();
        ensure!(
            t.beat < beats.len() || (empty && t.beat == beats.len()),
            "音符位置不存在"
        );
        let private_beat = private_voice && !empty && unique("Beats", beats[t.beat]);
        let private_note = |n| private_beat && unique("Notes", n);
        if matches!(action, Change::RemoveBeat) {
            ensure!(
                beats.len() > 1,
                "小节须保留一个位置，可将最后一个音改为休止符"
            );
            let beat = patch.get("Beats", beats[t.beat])?;
            for id in ids(&beat, "Notes")? {
                ensure!(
                    patch.get("Notes", id)?.child("Tie").is_none(),
                    "不能移除含延音线的拍位"
                );
                if private_note(id) {
                    patch.remove("Notes", id)?;
                }
            }
            if private_beat {
                patch.remove("Beats", beats[t.beat])?;
            }
            beats.remove(t.beat);
        } else {
            let insert = matches!(action, Change::InsertRest);
            let mut beat = if empty || insert {
                node("Beat", "")
            } else {
                patch.get("Beats", beats[t.beat])?
            };
            if empty || insert || matches!(action, Change::Duration { .. } | Change::Rhythm { .. })
            {
                let (value, dots, tuplet) = match action {
                    Change::Duration { value, dotted } => (value, dotted as u8, None),
                    Change::Rhythm {
                        value,
                        dots,
                        tuplet,
                    } => (value, dots, tuplet),
                    _ => append.unwrap_or((2, 0, None)),
                };
                let mut r = node("Rhythm", "");
                r.children
                    .push(node("NoteValue", VALUES.get(value).context("未知时值")?));
                if dots > 0 {
                    attr(child(&mut r, "AugmentationDot"), "count", dots)
                }
                if let Some((n, d)) = tuplet {
                    ensure!(n > 0 && d > 0, "无效连音");
                    let t = child(&mut r, "PrimaryTuplet");
                    attr(t, "num", n);
                    attr(t, "den", d)
                }
                let id = patch.append("Rhythms", r)?;
                child(&mut beat, "Rhythm").attributes = vec![("ref".into(), id.to_string())];
            }
            if let Change::Beat(m) = action {
                beat_tool(&mut beat, m)
            } else if matches!(action, Change::Rest | Change::Chord { .. }) {
                for id in ids(&beat, "Notes")? {
                    ensure!(
                        patch.get("Notes", id)?.child("Tie").is_none(),
                        "请先解除延音线"
                    );
                    if private_note(id) {
                        patch.remove("Notes", id)?
                    }
                }
                set(&mut beat, "Notes", "");
                set(&mut beat, "DeadSlapped", "");
                if let Change::Chord {
                    track,
                    name,
                    shape,
                    opens,
                    written_offset,
                } = action
                {
                    let mut notes = Vec::new();
                    for (string, fret) in shape.into_iter().enumerate() {
                        if fret < 0 {
                            continue;
                        }
                        let mut n = node("Note", "");
                        n.children.push(node("InstrumentArticulation", 0));
                        set(property(&mut n, "String"), "String", &string.to_string());
                        write_note(
                            &mut n,
                            fret,
                            opens[string],
                            written_offset,
                            &Fingers::default(),
                        )?;
                        notes.push(n);
                    }
                    ensure!(!notes.is_empty(), "和弦缺少音符");
                    let refs = patch.append_many("Notes", notes)?;
                    list(&mut beat, "Notes", &refs);
                    let id = patch.chord_diagram(track, &name, &shape)?;
                    set(&mut beat, "Chord", &id);
                }
            } else if matches!(
                action,
                Change::Put { .. } | Change::Delete | Change::Note(_) | Change::Move { .. }
            ) {
                let mut notes = ids(&beat, "Notes")?;
                let mut found = None;
                for (i, &id) in notes.iter().enumerate() {
                    let n = patch.get("Notes", id)?;
                    if number(&n, "String", "String") == Some(t.string as i32) {
                        found = Some((i, n));
                        break;
                    }
                }
                match action {
                    Change::Move { string, fret } => {
                        ensure!(
                            string != t.string && (0..=36).contains(&fret),
                            "该弦无法演奏这个音"
                        );
                        let (i, mut n) = found.context("该弦没有音符")?;
                        ensure!(n.child("Tie").is_none(), "请先解除延音线");
                        for &id in &notes {
                            ensure!(
                                number(&patch.get("Notes", id)?, "String", "String")
                                    != Some(string as i32),
                                "目标弦已有音符"
                            );
                        }
                        set(property(&mut n, "Fret"), "Fret", &fret.to_string());
                        set(property(&mut n, "String"), "String", &string.to_string());
                        notes[i] = patch.store("Notes", n, private_note(notes[i]))?;
                    }
                    Change::Note(m) => {
                        let (i, mut n) = found.context("这根弦没有音符")?;
                        mark(&mut n, m)?;
                        notes[i] = patch.store("Notes", n, private_note(notes[i]))?;
                    }
                    Change::Delete => {
                        let (i, n) = found.context("这根弦没有音符")?;
                        ensure!(n.child("Tie").is_none(), "不能删除延音线上的音符");
                        let id = notes.remove(i);
                        if private_note(id) {
                            patch.remove("Notes", id)?;
                        }
                    }
                    Change::Put {
                        fret,
                        open,
                        written_offset,
                        fingers,
                    } => {
                        let (i, mut n) = found.unwrap_or_else(|| {
                            let mut n = node("Note", "");
                            n.children.push(node("InstrumentArticulation", 0));
                            child(property(&mut n, "String"), "String").text = t.string.to_string();
                            (notes.len(), n)
                        });
                        write_note(&mut n, fret, open, written_offset, &fingers)?;
                        let id = patch.store(
                            "Notes",
                            n,
                            notes.get(i).copied().is_some_and(private_note),
                        )?;
                        if i == notes.len() {
                            notes.push(id)
                        } else {
                            notes[i] = id
                        }
                    }
                    _ => unreachable!(),
                }
                list(&mut beat, "Notes", &notes);
            }
            let id = patch.store("Beats", beat, private_beat && !insert)?;
            if empty {
                beats.push(id)
            } else if insert {
                beats.insert(t.beat + 1, id)
            } else {
                beats[t.beat] = id
            }
        }
        list(&mut voice, "Beats", &beats);
        let new_voice = patch.store("Voices", voice, private_voice)?;
        if new_voice != voices[slot] {
            voices[slot] = new_voice;
            list(&mut bar, "Voices", &voices);
        } else {
            return patch.finish();
        }
    }
    let new_bar = patch.store("Bars", bar, private_bar)?;
    if new_bar != *bar_id {
        *bar_id = new_bar;
        // Keep the master bar (including its section text, key and repeat data) byte exact.
        let (a, len, with) = crate::edit::token_edit(&source[ma..mb], "Bars", t.slot, *bar_id)
            .context("无法定位小节引用")?;
        patch
            .edits
            .push((ma + a, ma + a + len, String::from_utf8(with)?));
    }
    patch.finish()
}
impl Patch<'_> {
    // The palette targets the first staff of the selected six-string track.
    // Keep chord names separate from FreeText so annotations survive replacement.
    fn chord_diagram(&mut self, track: usize, name: &str, shape: &[i32; 6]) -> Result<String> {
        let (a, b) = self
            .index
            .child("Tracks", track)
            .context("找不到和弦音轨")?;
        let mut tr = xml::parse(&self.source[a..b])?;
        let owner = if tr.child("Staves").and_then(|s| s.child("Staff")).is_some() {
            child(child(&mut tr, "Staves"), "Staff")
        } else {
            &mut tr
        };
        let items = child(property(owner, "DiagramCollection"), "Items");
        let mut item = node("Item", "");
        attr(&mut item, "name", name);
        let diagram = child(&mut item, "Diagram");
        let base = (shape.iter().copied().max().unwrap_or(0) - 5).max(0);
        attr(diagram, "stringCount", 6);
        attr(diagram, "fretCount", 5);
        attr(diagram, "baseFret", base);
        attr(diagram, "barsStates", "1 1 1 1 1");
        let mut fingering = node("Fingering", "");
        for (string, &f) in shape.iter().enumerate() {
            let fret = if f > 0 { f - base } else { f };
            if f >= 0 {
                let mut entry = node("Fret", "");
                attr(&mut entry, "string", string);
                attr(&mut entry, "fret", fret);
                diagram.children.push(entry);
            }
            let mut pos = node("Position", "");
            attr(&mut pos, "finger", "None");
            attr(&mut pos, "fret", fret as u32);
            attr(&mut pos, "string", string);
            fingering.children.push(pos);
        }
        diagram.children.push(fingering);
        for k in ["ShowName", "ShowDiagram", "ShowFingering"] {
            let mut p = node("Property", "");
            attr(&mut p, "name", k);
            attr(&mut p, "type", "bool");
            attr(&mut p, "value", k == "ShowName");
            diagram.children.push(p);
        }
        let mut next = 0u32;
        for other in items.children_named("Item") {
            let Some(id) = other.attr("id") else { continue };
            if let Ok(n) = id.parse::<u32>() {
                next = next.max(n.checked_add(1).context("和弦编号超限")?);
            }
            if other.attr("name") == Some(name)
                && other.child("Diagram").is_some_and(|d| {
                    d.attr("baseFret").unwrap_or("0") == base.to_string()
                        && d.children_named("Fret")
                            .map(|f| (f.attr("string"), f.attr("fret")))
                            .eq(diagram
                                .children_named("Fret")
                                .map(|f| (f.attr("string"), f.attr("fret"))))
                })
            {
                return Ok(id.into());
            }
        }
        attr(&mut item, "id", next);
        items.children.push(item);
        let mut text = String::new();
        encode(&tr, &mut text);
        self.edits.push((a, b, text));
        Ok(next.to_string())
    }
    fn finish(mut self) -> Result<Vec<u8>> {
        self.edits.sort_by_key(|e| e.0);
        let source = self.source;
        // Retuning may replace thousands of notes. Copy each unchanged span once.
        let mut out = Vec::with_capacity(source.len());
        let mut cursor = 0;
        for (a, b, text) in self.edits {
            ensure!(cursor <= a && a <= b && b <= source.len(), "GPIF 编辑范围冲突");
            out.extend_from_slice(&source[cursor..a]);
            out.extend_from_slice(text.as_bytes());
            cursor = b;
        }
        out.extend_from_slice(&source[cursor..]);
        Ok(out)
    }
}
