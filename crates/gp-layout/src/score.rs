//! The layout view of a score: the exact subset of GPIF that decides geometry.
//!
//! Why a DOM walk instead of [gp_gpif::GpifDocument]? Three of the facts that
//! matter here are **attributes or element presence**, which the typed model
//! deliberately flattens away:
//!
//! * `<AugmentationDot count="N"/>` — the dot count is an attribute, and
//!   `Rhythm::fields` only keeps child *text*;
//! * tuplets — GP8 writes `<PrimaryTuplet num="3" den="2"/>` on the first
//!   beat's rhythm and `<SecondaryTuplet num="…" den="…"/>` on the rest;
//!   the legacy spelling is `<Tuplet><Num>/<Den>` nested children. Neither is
//!   in `Rhythm::fields`;
//! * bare-element flags `<Anacrusis/>`, `<Section/>`, `<Fermata/>` and the
//!   `<Repeat start="true">` attributes.
//!
//! Everything else is read straight from the same DOM the typed parser uses
//! (`gp_gpif::xml::parse`), and `tests/cross_check.rs` asserts the object-graph
//! counts agree with `GpifDocument` so the two parsers cannot drift apart
//! silently.
//!
//! [观测] rules mirrored 1:1 from the Python reference
//! (`analysis/tools/beat_spacing.py` `load_score` and
//! `analysis/tools/layout_predict.py` `load` / `bar_features`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result};

use crate::binary_stylesheet::StyleSheet;
use crate::part_config::{self, PartConfiguration};
use crate::rat::Rat;

/// GPIF object id.
pub type Id = i64;

/// `NOTE_VALUE` in the Python reference: note value -> length in quarter notes.
pub const NOTE_VALUES: &[(&str, (i64, i64))] = &[
    ("Whole", (4, 1)),
    ("Half", (2, 1)),
    ("Quarter", (1, 1)),
    ("Eighth", (1, 2)),
    ("16th", (1, 4)),
    ("32nd", (1, 8)),
    ("64th", (1, 16)),
    ("128th", (1, 32)),
    ("256th", (1, 64)),
];

/// Note value length in quarter notes; unknown values fall back to 1 (as the
/// Python reference does — and the caller records the unknown name).
pub fn note_value_quarters(name: &str) -> Option<Rat> {
    NOTE_VALUES
        .iter()
        .find(|(k, _)| *k == name)
        .map(|(_, (n, d))| Rat::new(*n, *d))
}

/// Tuplet ratio `(num, den)` of a `<Rhythm>` element.
///
/// Real GP8 files (re-saved `.gp`, verified on `out/export/MIDI/revalidate/dot_tuplet.gp`)
/// carry the ratio as attributes on `<PrimaryTuplet num="3" den="2"/>` (first
/// beat of a group) or `<SecondaryTuplet num="…" den="…"/>` (following beats;
/// the ratio is repeated, e.g. 5:4 or 6:4, not just a flag). Older / synthetic
/// documents use `<Tuplet><Num>3</Num><Den>2</Den></Tuplet>`. Every form gives
/// the same duration multiplier `den / num`. Returns `None` for non-positive
/// or incomplete ratios.
pub fn rhythm_tuplet(r: &gp_gpif::Element) -> Option<(i64, i64)> {
    fn ratio(el: &gp_gpif::Element) -> Option<(i64, i64)> {
        let read = |attr: &str, child: &str| -> Option<i64> {
            el.attr(attr)
                .map(str::to_string)
                .or_else(|| el.child_text_ref(child).map(str::to_string))
                .and_then(|s| s.trim().parse::<i64>().ok())
        };
        let num = read("num", "Num")?;
        let den = read("den", "Den")?;
        if num > 0 && den > 0 {
            Some((num, den))
        } else {
            None
        }
    }
    r.child("PrimaryTuplet")
        .and_then(ratio)
        .or_else(|| r.child("SecondaryTuplet").and_then(ratio))
        .or_else(|| r.child("Tuplet").and_then(ratio))
}

/// A `<Rhythm>`: duration plus the raw inputs that produced it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RhythmMeta {
    pub note_value: Option<String>,
    pub dots: i64,
    pub tuplet: Option<(i64, i64)>,
}

impl RhythmMeta {
    /// Duration in quarter notes:
    /// `NOTE_VALUE * (2^(dots+1)-1)/2^dots * (tuplet.den / tuplet.num)` [观测],
    /// where the ratio comes from `PrimaryTuplet` / `SecondaryTuplet` (GP8)
    /// or the legacy `Tuplet` element.
    pub fn duration(&self) -> Rat {
        let mut val = self
            .note_value
            .as_deref()
            .and_then(note_value_quarters)
            .unwrap_or(Rat::ONE);
        if self.dots > 0 {
            val = val.mul(Rat::new((1i64 << (self.dots + 1)) - 1, 1i64 << self.dots));
        }
        if let Some((num, den)) = self.tuplet {
            val = val.mul(Rat::new(den, num));
        }
        val
    }
}

/// Per-bar facts used by the multirest folding rules and by the header table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BarInfo {
    pub voices: Vec<Id>,
    pub clef: Option<String>,
    pub simile: Option<String>,
    pub beat_count: usize,
    pub note_count: usize,
    pub freetext: bool,
    pub chord: bool,
}

impl BarInfo {
    /// `isAMultiRestBar` minus the anacrusis check (which is a master-bar fact):
    /// no free text / chord names / simile, and no notes at all [观测].
    pub fn is_empty_or_rests(&self) -> bool {
        !self.freetext && !self.chord && self.simile.is_none() && self.note_count == 0
    }
}

/// Per-master-bar facts: everything the layout rules read.
#[derive(Clone, Debug, Default)]
pub struct MasterBarInfo {
    pub index: usize,
    pub time: Option<String>,
    pub key_text: Option<String>,
    pub accidental_count: Option<String>,
    pub bar_ids: Vec<Id>,
    pub anacrusis: bool,
    pub section: bool,
    pub fermata: bool,
    pub swing_eighths: bool,
    pub holds: Vec<(Rat,String)>,
    pub free_time: bool,
    pub jump: Option<String>,
    pub targets: Vec<String>,
    pub repeat_start: bool,
    pub repeat_end: bool,
    /// `<Repeat count="N">`: **total passes** of the section, not extra ones.
    /// `[观测]` GP8 own MIDI export plays a 2-bar `count="2"` section twice
    /// (4 note-ons at 0/1920/3840/5760), `count="3"` three times, and
    /// `count="0"` is byte-identical to `count="2"` — see
    /// `analysis/notes/export-matrix.md` §1.3. GP8 writes the attribute on the
    /// **end** bar, but 6 corpus files also carry it on the start bar, so both
    /// sides are read (the end bar wins).
    pub repeat_count: Option<i64>,
    /// `<AlternateEndings>`: the pass numbers this bar is played on, 1-based.
    /// Text is a whitespace-separated list (`"1 2"`); the corpus only ever
    /// carries a single value `"1"` or `"2"` `[观测]`.
    pub alternate: Option<String>,
}

/// Per-track facts.
#[derive(Clone, Debug, Default)]
pub struct TrackInfo {
    pub name: Option<String>,
    /// `<SystemsDefautLayout>` (sic, GP8 spells it this way).
    pub systems_default: Option<String>,
    /// `<Staves><Staff>` count. `<MasterBar><Bars>` carries one id **per staff**
    /// (`[观测]`, HANDOFF §2.2), so a track first staff slot is the sum of the
    /// staves of every earlier track. A track without `<Staves>` counts as 1.
    pub staves: usize,
}

/// Everything `gp-layout` needs, parsed once.
#[derive(Clone, Debug)]
pub struct Score {
    /// Where this came from (for reports).
    pub source: String,
    pub master_bars: Vec<MasterBarInfo>,
    pub rhythms: BTreeMap<Id, RhythmMeta>,
    pub rhythm_values: BTreeMap<Id, Rat>,
    pub beat_rhythm: BTreeMap<Id, Option<Id>>,
    pub beat_values: BTreeMap<Id, Rat>,
    pub voices: BTreeMap<Id, Vec<Id>>,
    pub bars: BTreeMap<Id, BarInfo>,
    pub tracks: Vec<TrackInfo>,
    pub score_default_layout: Option<String>,
    /// `<SystemsLayout>` lists in document order (the Python reference's regex).
    pub systems_layout: Vec<Vec<i64>>,
    /// Same lists, but resolved to the track that owns each one.
    pub systems_layout_per_track: Vec<Option<Vec<i64>>>,
    pub part: PartConfiguration,
    pub stylesheet: StyleSheet,
    /// Master-bar indices carrying a *visible* Tempo automation [观测].
    pub tempo_bars: BTreeSet<usize>,
    /// Every Tempo automation with its value, as `(master bar, bpm)` in document
    /// order. `<Value>` is the literal text `<bpm> <n>`; field 0 is the BPM and
    /// field 1 is the constant `2` in every file we have (12 distinct values
    /// across 400+ `.gp`). A bar without an entry inherits the previous tempo
    /// [观测] — Guitar Pro only writes one automation per change point.
    pub tempo: Vec<(usize, f64)>,
    /// NoteValue names encountered that are not in [NOTE_VALUES] (kept for the
    /// report: an unknown name silently means "quarter note" otherwise).
    pub unknown_note_values: BTreeSet<String>,
    /// `<Bars>` ids per (master bar, track slot), as `layout_predict.py` builds
    /// `tbars`: slot t = the t-th id of the master bar's `<Bars>` list.
    pub tbars: Vec<Vec<Option<Id>>>,
}

impl Score {
    /// Read a `.gp` / `.gpx` / bare-GPIF file.
    pub fn load_file(path: impl AsRef<Path>) -> Result<Score> {
        let path = path.as_ref();
        let data = std::fs::read(path)
            .with_context(|| format!("reading {}", path.display()))?;
        let score = Self::load_bytes(&data, &path.display().to_string())?;
        Ok(score)
    }

    /// Read an in-memory container image.
    pub fn load_bytes(data: &[u8], source: &str) -> Result<Score> {
        let members = gp_container::members(data)
            .with_context(|| format!("listing container members of {source}"))?;
        let xml = gp_gpif::extract_score_xml(data)
            .with_context(|| format!("extracting score.gpif from {source}"))?;
        Self::from_gpif(&xml, Some(&members), source)
    }

    /// Build the layout view from GPIF XML bytes plus the optional aux members
    /// (`Content/BinaryStylesheet`, `Content/PartConfiguration`).
    pub fn from_gpif(
        xml: &[u8],
        members: Option<&BTreeMap<String, Vec<u8>>>,
        source: &str,
    ) -> Result<Score> {
        let root = gp_gpif::xml::parse(xml).context("parsing GPIF XML")?;

        Self::from_dom(&root,members,source)
    }

    pub fn from_dom(root:&gp_gpif::Element,members:Option<&BTreeMap<String,Vec<u8>>>,source:&str)->Result<Score>{
        // ---- rhythms -------------------------------------------------------
        let mut rhythms = BTreeMap::new();
        let mut rhythm_values = BTreeMap::new();
        let mut unknown_note_values = BTreeSet::new();
        if let Some(container) = root.child("Rhythms") {
            for r in container.children_named("Rhythm") {
                let Some(id) = r.attr("id").and_then(|s| s.trim().parse::<Id>().ok()) else {
                    continue;
                };
                let note_value = opt_text(r, "NoteValue");
                let dots = match r.child("AugmentationDot") {
                    Some(d) => d
                        .attr("count")
                        .and_then(|c| c.trim().parse::<i64>().ok())
                        .unwrap_or(1),
                    None => 0,
                };
                let tuplet = rhythm_tuplet(r);
                if let Some(nv) = note_value.as_deref() {
                    if note_value_quarters(nv).is_none() {
                        unknown_note_values.insert(nv.to_string());
                    }
                }
                let meta = RhythmMeta {
                    note_value,
                    dots,
                    tuplet,
                };
                rhythm_values.insert(id, meta.duration());
                rhythms.insert(id, meta);
            }
        }

        // ---- beats ---------------------------------------------------------
        let mut beat_rhythm = BTreeMap::new();
        let mut beat_values = BTreeMap::new();
        if let Some(container) = root.child("Beats") {
            for b in container.children_named("Beat") {
                let Some(id) = b.attr("id").and_then(|s| s.trim().parse::<Id>().ok()) else {
                    continue;
                };
                let rref = b
                    .child("Rhythm")
                    .and_then(|r| r.attr("ref"))
                    .and_then(|s| s.trim().parse::<Id>().ok());
                let val = rref
                    .and_then(|r| rhythm_values.get(&r).copied())
                    .unwrap_or(Rat::ZERO);
                beat_rhythm.insert(id, rref);
                beat_values.insert(id, val);
            }
        }

        // ---- voices --------------------------------------------------------
        let mut voices = BTreeMap::new();
        if let Some(container) = root.child("Voices") {
            for v in container.children_named("Voice") {
                let Some(id) = v.attr("id").and_then(|s| s.trim().parse::<Id>().ok()) else {
                    continue;
                };
                voices.insert(id, ints(v.child_text_ref("Beats")));
            }
        }

        // ---- bars ----------------------------------------------------------
        let beat_index: BTreeMap<Id, &gp_gpif::Element> = root
            .child("Beats")
            .map(|c| {
                c.children_named("Beat")
                    .filter_map(|b| {
                        b.attr("id")
                            .and_then(|s| s.trim().parse::<Id>().ok())
                            .map(|id| (id, b))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut bars = BTreeMap::new();
        if let Some(container) = root.child("Bars") {
            for b in container.children_named("Bar") {
                let Some(id) = b.attr("id").and_then(|s| s.trim().parse::<Id>().ok()) else {
                    continue;
                };
                let voice_ids = ints(b.child_text_ref("Voices"));
                let mut info = BarInfo {
                    voices: voice_ids.clone(),
                    clef: opt_text(b, "Clef"),
                    simile: opt_text(b, "SimileMark"),
                    ..BarInfo::default()
                };
                for vid in voice_ids.iter().filter(|v| **v >= 0) {
                    let Some(beat_ids) = voices.get(vid) else {
                        continue;
                    };
                    for btid in beat_ids.iter().filter(|b| **b >= 0) {
                        let Some(beat) = beat_index.get(btid) else {
                            continue;
                        };
                        info.beat_count += 1;
                        info.note_count += ints(beat.child_text_ref("Notes"))
                            .into_iter()
                            .filter(|n| *n >= 0)
                            .count();
                        if beat.child("FreeText").is_some() {
                            info.freetext = true;
                        }
                        if beat.child("Chord").is_some() {
                            info.chord = true;
                        }
                    }
                }
                bars.insert(id, info);
            }
        }

        // ---- master bars ---------------------------------------------------
        let mut master_bars = Vec::new();
        if let Some(container) = root.child("MasterBars") {
            for (index, mb) in container.children_named("MasterBar").enumerate() {
                let repeat = mb.child("Repeat");
                master_bars.push(MasterBarInfo {
                    index,
                    time: opt_text(mb, "Time"),
                    key_text: opt_text(mb, "Key"),
                    accidental_count: opt_text(mb, "AccidentalCount"),
                    bar_ids: ints(mb.child_text_ref("Bars")),
                    anacrusis: mb.child("Anacrusis").is_some(),
                    section: mb.child("Section").is_some(),
                    fermata: mb.child("Fermata").is_some() || mb.child("Fermatas").is_some(),
                    swing_eighths: mb.child_text_ref("TripletFeel").is_some_and(|v|v.trim()=="Triplet8th"),
                    free_time: mb.child("FreeTime").is_some(),
                    jump: mb.child("Directions").and_then(|d|d.child_text("Jump")),
                    targets: mb.child("Directions").into_iter().flat_map(|d|d.children_named("Target")).map(|v|v.text.trim().to_string()).collect(),
                    holds: mb.child("Fermatas").into_iter().flat_map(|fs|fs.children_named("Fermata")).filter_map(|f|{
                        let offset=Rat::parse(f.child_text_ref("Offset")?.trim())?;
                        Some((offset.mul(Rat::from_i64(4)),f.child_text("Length").unwrap_or_else(||"1.5".into())))
                    }).collect(),
                    repeat_start: repeat
                        .and_then(|r| r.attr("start"))
                        .map(|v| v.eq_ignore_ascii_case("true"))
                        .unwrap_or(false),
                    repeat_end: repeat
                        .and_then(|r| r.attr("end"))
                        .map(|v| v.eq_ignore_ascii_case("true"))
                        .unwrap_or(false),
                    repeat_count: repeat
                        .and_then(|r| r.attr("count"))
                        .and_then(|v| v.trim().parse::<i64>().ok()),
                    alternate: opt_text(mb, "AlternateEndings"),
                });
            }
        }

        // ---- tracks --------------------------------------------------------
        let mut tracks = Vec::new();
        let mut systems_layout_per_track = Vec::new();
        if let Some(container) = root.child("Tracks") {
            for t in container.children_named("Track") {
                let sys = t.child_text_ref("SystemsDefautLayout");
                systems_layout_per_track.push(sys.map(|s| parse_ints(s)));
                let staves = t
                    .child("Staves")
                    .map(|s| s.children_named("Staff").count())
                    .unwrap_or(0)
                    .max(1);
                tracks.push(TrackInfo {
                    name: opt_text(t, "Name"),
                    systems_default: sys.map(|s| s.to_string()),
                    staves,
                });
            }
        }

        // ---- score-level defaults + <SystemsLayout> in document order ------
        let score_default_layout = root
            .child("Score")
            .and_then(|s| s.child_text_ref("ScoreSystemsDefaultLayout"))
            .map(|s| s.to_string());
        let mut systems_layout = Vec::new();
        collect_ints_lists(root, "SystemsLayout", &mut systems_layout);

        // ---- automations (visible tempo changes break a multirest run) -----
        // `<Automations>` is the second child of `<MasterTrack>`, **not** a child
        // of `<GPIF>`: `GPIF/MasterTrack/Automations/Automation`. Reading it off
        // the root silently yields nothing, which is what happened until
        // 2026-12-05 — `tempo_bars` was always empty, so the "tempo change breaks
        // a multirest run" rule in `systems.rs` never fired. Harmless on the
        // corpus (every real score has one automation at bar 0, and bar 0 starts
        // a system anyway), but wrong.
        let mut tempo_bars = BTreeSet::new();
        let mut tempo: Vec<(usize, f64)> = Vec::new();
        if let Some(container) = root
            .child("MasterTrack")
            .and_then(|mt| mt.child("Automations"))
            .or_else(|| root.child("Automations"))
        {
            for au in container.children_named("Automation") {
                let is_tempo = au.child_text_ref("Type").map(|t| t.trim()) == Some("Tempo");
                let visible = au
                    .child_text_ref("Visible")
                    .map(|v| !v.eq_ignore_ascii_case("false"))
                    .unwrap_or(true);
                if is_tempo && visible {
                    if let Some(bar) = au
                        .child_text_ref("Bar")
                        .and_then(|b| b.trim().parse::<usize>().ok())
                    {
                        tempo_bars.insert(bar);
                        // `<Value>180 2</Value>`: field 0 is the BPM. A visible
                        // automation marks where the run breaks whether or not
                        // the value parses, so the two lists are kept apart.
                        if let Some(bpm) = au
                            .child_text_ref("Value")
                            .and_then(|v| v.split_whitespace().next().and_then(|f| f.parse::<f64>().ok()))
                            .filter(|b| *b > 0.0 && b.is_finite())
                        {
                            tempo.push((bar, bpm));
                        }
                    }
                }
            }
        }

        // ---- aux members ---------------------------------------------------
        let stylesheet = member(members, "Content/BinaryStylesheet")
            .map(|blob| StyleSheet::parse(blob))
            .transpose()
            .context("parsing Content/BinaryStylesheet")?
            .unwrap_or_default();
        let part = member(members, "Content/PartConfiguration")
            .map(|blob| part_config::parse(blob))
            .transpose()
            .context("parsing Content/PartConfiguration")?
            .unwrap_or_default();

        // ---- per-track bar ids (layout_predict's `tbars`) -------------------
        let track_count = tracks.len().max(1);
        let mut tbars: Vec<Vec<Option<Id>>> = vec![Vec::with_capacity(master_bars.len()); track_count];
        for mb in &master_bars {
            for (t, slot) in tbars.iter_mut().enumerate() {
                slot.push(mb.bar_ids.get(t).copied());
            }
        }

        Ok(Score {
            source: source.to_string(),
            master_bars,
            rhythms,
            rhythm_values,
            beat_rhythm,
            beat_values,
            voices,
            bars,
            tracks,
            score_default_layout,
            systems_layout,
            systems_layout_per_track,
            part,
            stylesheet,
            tempo_bars,
            tempo,
            unknown_note_values,
            tbars,
        })
    }

    pub fn master_bar_count(&self) -> usize {
        self.master_bars.len()
    }

    pub fn track_count(&self) -> usize {
        self.tbars.len()
    }

    /// The first staff slot of a track: the sum of `<Staves><Staff>` counts of
    /// every earlier track. `<MasterBar><Bars>` lists one id **per staff**, so
    /// this is the index a track own notes live at. For a score whose tracks all
    /// have a single staff (every real sample except the piano templates) this
    /// is simply the track index.
    ///
    /// A second staff of the *same* track (a grand staff) has no address of its
    /// own: `tbars` is sized by track count, so `staff_slot_of_track` cannot
    /// return it. Rendering one staff per track is the documented limit.
    pub fn staff_slot_of_track(&self, track: usize) -> usize {
        let width = self
            .master_bars
            .iter()
            .map(|mb| mb.bar_ids.len())
            .max()
            .unwrap_or(0);
        let mut slot = 0usize;
        for t in 0..track {
            slot += self.tracks.get(t).map(|t| t.staves).unwrap_or(1).max(1);
        }
        if width == 0 {
            0
        } else {
            slot.min(width - 1)
        }
    }
}

/// `elem.find(name).text`, with the empty string mapped to `None` (ElementTree
/// returns `None` for `<Key/>`, and the rules compare these values).
fn opt_text(el: &gp_gpif::Element, name: &str) -> Option<String> {
    el.child(name).and_then(|c| {
        if c.text.is_empty() {
            None
        } else {
            Some(c.text.clone())
        }
    })
}

/// `[int(x) for x in (s or "").split()]`
fn parse_ints(s: &str) -> Vec<i64> {
    s.split_whitespace()
        .filter_map(|t| t.parse::<i64>().ok())
        .collect()
}

fn ints(text: Option<&str>) -> Vec<Id> {
    text.map(parse_ints).unwrap_or_default()
}

/// Collect every `<name>``<![CDATA[ints]]>` list in document (pre-order) order —
/// the same order the Python reference's regex yields.
fn collect_ints_lists(el: &gp_gpif::Element, name: &str, out: &mut Vec<Vec<i64>>) {
    for child in &el.children {
        if child.name == name {
            out.push(parse_ints(&child.text));
        }
        collect_ints_lists(child, name, out);
    }
}

fn member<'a>(members: Option<&'a BTreeMap<String, Vec<u8>>>, path: &str) -> Option<&'a [u8]> {
    let members = members?;
    members
        .iter()
        .find(|(k, _)| k.trim_start_matches('/') == path)
        .map(|(_, v)| v.as_slice())
}
