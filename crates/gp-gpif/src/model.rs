//! Typed in-memory model of a GPIF document.
//!
//! GPIF is a *shared-id object graph*, not a tree: one `<Beat id="7">` element is
//! referenced from many `<Voice>`s and one `<Bar id="3">` from one slot per staff
//! of every master bar. The model therefore keeps
//!
//! * the raw [`crate::xml::Element`] DOM, so nothing the format carries is lost,
//! * an id-keyed `BTreeMap` for every referenced object kind ([`Bar`], [`Voice`],
//!   [`Beat`], [`Note`], [`Rhythm`], [`ScoreView`]),
//! * owner objects ([`Track`], [`MasterBar`]) that hold *references* (ids), and
//!   accessors ([`GpifDocument::beat_notes`] and friends) that dereference them.
//!
//! `<Score>` holds header text only — the object-graph containers are siblings of
//! `<Score>`, not children of it. The oracle tolerates the containers living
//! inside `<Score>` in odd files, so [`GpifDocument::container`] looks at the
//! root first and falls back to `<Score>`, exactly like the oracle does.

use std::collections::BTreeMap;

use anyhow::{anyhow, bail, Result};

use crate::xml::Element;

/// GPIF ids and integer field values. The oracle uses Python ints (arbitrary
/// precision, accepting `-?[0-9]+`); `i64` covers everything the format holds.
pub type Id = i64;

/// Text fields of `<Score>`, in document order (the oracle's `SCORE_TEXT`).
///
/// Only these are reported; the model still keeps any other `<Score>` child in
/// [`ScoreHeader::extra`].
pub const SCORE_TEXT_TAGS: [&str; 20] = [
    "Title",
    "SubTitle",
    "Artist",
    "Album",
    "Words",
    "Music",
    "WordsAndMusic",
    "Copyright",
    "Tabber",
    "Instructions",
    "Notices",
    "FirstPageHeader",
    "FirstPageFooter",
    "PageHeader",
    "PageFooter",
    "ScoreSystemsDefaultLayout",
    "ScoreSystemsLayout",
    "ScoreZoomPolicy",
    "ScoreZoom",
    "MultiVoice",
];

/// `ints()` from the oracle: whitespace-separated integer tokens, everything
/// else ignored. An empty or absent field yields no ids.
pub fn ints(text: &str) -> Vec<Id> {
    text.split_whitespace().filter_map(parse_int_token).collect()
}

/// `ints(child_text(elem, tag))` — the very common "absent child" case.
pub fn ints_of(text: Option<String>) -> Vec<Id> {
    text.map(|t| ints(&t)).unwrap_or_default()
}

/// One `-?[0-9]+` token; anything else (including overflow) is skipped.
///
/// The oracle's regex is `-?\d+`, which in Python also matches non-ASCII digits
/// (and `int()` accepts them). GPIF is machine-written ASCII, so restricting
/// this to ASCII digits only narrows the divergence to input the format cannot
/// produce.
fn parse_int_token(token: &str) -> Option<Id> {
    let digits = token.strip_prefix('-').unwrap_or(token);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    token.parse::<Id>().ok()
}

fn require_id(el: &Element, what: &str) -> Result<Id> {
    let raw = el
        .attr("id")
        .ok_or_else(|| anyhow!("<{what}> element without an id attribute"))?;
    parse_int_token(raw.trim())
        .ok_or_else(|| anyhow!("<{what}> has non-integer id {raw:?}"))
}

// ---------------------------------------------------------------------------
// document header
// ---------------------------------------------------------------------------

/// `<GPRevision required=".." recommended="..">value</GPRevision>`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Revision {
    /// Element text, stripped (the oracle strips it; the score text is not).
    pub value: String,
    pub required: Option<String>,
    pub recommended: Option<String>,
}

impl Revision {
    fn from_element(el: &Element) -> Self {
        Revision {
            value: el.text.trim().to_string(),
            required: el.attr("required").map(str::to_string),
            recommended: el.attr("recommended").map(str::to_string),
        }
    }
}

/// `<Encoding><EncodingDescription>GP8</EncodingDescription></Encoding>`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Encoding {
    pub description: Option<String>,
}

/// The header text of `<Score>` — and nothing else.
///
/// A field is `Some("")` when the element exists but is empty (GPIF writes
/// `<Title><![CDATA[]]></Title>`), and `None` when the element is absent; the
/// report keeps the distinction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScoreHeader {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub words: Option<String>,
    pub music: Option<String>,
    pub words_and_music: Option<String>,
    pub copyright: Option<String>,
    pub tabber: Option<String>,
    pub instructions: Option<String>,
    pub notices: Option<String>,
    pub first_page_header: Option<String>,
    pub first_page_footer: Option<String>,
    pub page_header: Option<String>,
    pub page_footer: Option<String>,
    pub score_systems_default_layout: Option<String>,
    pub score_systems_layout: Option<String>,
    pub score_zoom_policy: Option<String>,
    pub score_zoom: Option<String>,
    pub multi_voice: Option<String>,
    /// Any further `<Score>` child text (not reported by the oracle).
    pub extra: BTreeMap<String, String>,
}

impl ScoreHeader {
    fn from_element(el: &Element) -> Self {
        let mut header = ScoreHeader::default();
        for child in &el.children {
            header.set(&child.name, child.text.clone());
        }
        header
    }

    /// First wins, like `ElementTree.find`.
    fn set(&mut self, tag: &str, value: String) {
        let slot = match tag {
            "Title" => &mut self.title,
            "SubTitle" => &mut self.subtitle,
            "Artist" => &mut self.artist,
            "Album" => &mut self.album,
            "Words" => &mut self.words,
            "Music" => &mut self.music,
            "WordsAndMusic" => &mut self.words_and_music,
            "Copyright" => &mut self.copyright,
            "Tabber" => &mut self.tabber,
            "Instructions" => &mut self.instructions,
            "Notices" => &mut self.notices,
            "FirstPageHeader" => &mut self.first_page_header,
            "FirstPageFooter" => &mut self.first_page_footer,
            "PageHeader" => &mut self.page_header,
            "PageFooter" => &mut self.page_footer,
            "ScoreSystemsDefaultLayout" => &mut self.score_systems_default_layout,
            "ScoreSystemsLayout" => &mut self.score_systems_layout,
            "ScoreZoomPolicy" => &mut self.score_zoom_policy,
            "ScoreZoom" => &mut self.score_zoom,
            "MultiVoice" => &mut self.multi_voice,
            other => {
                self.extra.entry(other.to_string()).or_insert(value);
                return;
            }
        };
        if slot.is_none() {
            *slot = Some(value);
        }
    }

    /// Field by tag name, for the tags the oracle reports.
    pub fn get(&self, tag: &str) -> Option<&str> {
        let slot = match tag {
            "Title" => self.title.as_ref(),
            "SubTitle" => self.subtitle.as_ref(),
            "Artist" => self.artist.as_ref(),
            "Album" => self.album.as_ref(),
            "Words" => self.words.as_ref(),
            "Music" => self.music.as_ref(),
            "WordsAndMusic" => self.words_and_music.as_ref(),
            "Copyright" => self.copyright.as_ref(),
            "Tabber" => self.tabber.as_ref(),
            "Instructions" => self.instructions.as_ref(),
            "Notices" => self.notices.as_ref(),
            "FirstPageHeader" => self.first_page_header.as_ref(),
            "FirstPageFooter" => self.first_page_footer.as_ref(),
            "PageHeader" => self.page_header.as_ref(),
            "PageFooter" => self.page_footer.as_ref(),
            "ScoreSystemsDefaultLayout" => self.score_systems_default_layout.as_ref(),
            "ScoreSystemsLayout" => self.score_systems_layout.as_ref(),
            "ScoreZoomPolicy" => self.score_zoom_policy.as_ref(),
            "ScoreZoom" => self.score_zoom.as_ref(),
            "MultiVoice" => self.multi_voice.as_ref(),
            _ => return None,
        };
        slot.map(String::as_str)
    }

    /// Present fields in `SCORE_TEXT` order: `(tag, value)`.
    pub fn iter_present(&self) -> impl Iterator<Item = (&'static str, &str)> + '_ {
        SCORE_TEXT_TAGS
            .iter()
            .filter_map(move |tag| self.get(tag).map(|v| (*tag, v)))
    }
}

// ---------------------------------------------------------------------------
// shared leaf objects
// ---------------------------------------------------------------------------

/// One `<Property name="..">` of a `<Properties>` block. GPIF uses these for
/// beat properties, staff setup and note attributes alike.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property {
    /// `name` attribute when present, otherwise the element tag — the oracle's
    /// `p.get("name") or p.tag`.
    pub name: String,
    pub tag: String,
    pub attributes: Vec<(String, String)>,
    /// Text of the first child element (`<Fret>7</Fret>` -> `"7"`).
    pub value: Option<String>,
    /// The retained subtree, for properties with structure
    /// (`<Pitch><Step>A</Step><Octave>4</Octave></Pitch>`).
    pub children: Vec<Element>,
}

impl Property {
    pub fn from_element(el: &Element) -> Self {
        Property {
            name: el
                .attr("name")
                .map(str::to_string)
                .unwrap_or_else(|| el.name.clone()),
            tag: el.name.clone(),
            attributes: el.attributes.clone(),
            value: el.children.first().map(|c| c.text.clone()),
            children: el.children.clone(),
        }
    }

    pub fn text_value(&self) -> Option<&str> {
        self.value.as_deref()
    }

    /// The first child's text parsed as an integer, when it is one.
    pub fn int_value(&self) -> Option<Id> {
        self.value.as_deref().and_then(|v| parse_int_token(v.trim()))
    }

    /// Named child of the retained subtree, e.g. `Pitch` -> `Step`.
    pub fn child_text(&self, name: &str) -> Option<&str> {
        self.children
            .iter()
            .find(|c| c.name == name)
            .map(|c| c.text.as_str())
    }
}

/// One `<Automation>` (tempo, DSP parameter, ...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Automation {
    pub tag: String,
    pub attributes: Vec<(String, String)>,
    /// Scalar children (`Type`, `Linear`, `Bar`, `Position`, `Visible`, `Value`).
    pub fields: BTreeMap<String, String>,
}

impl Automation {
    pub fn from_element(el: &Element) -> Self {
        Automation {
            tag: el.name.clone(),
            attributes: el.attributes.clone(),
            fields: el.scalar_fields(&[]),
        }
    }

    /// `<Type>`: `Tempo`, `DSPParam_00`, ...
    pub fn automation_type(&self) -> Option<&str> {
        self.fields.get("Type").map(String::as_str)
    }
}

/// One `<Staff>` of `<Track><Staves>`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Staff {
    pub name: Option<String>,
    pub properties: Vec<Property>,
}

impl Staff {
    pub fn from_element(el: &Element) -> Self {
        let properties = el
            .child("Properties")
            .map(|p| p.children.iter().map(Property::from_element).collect())
            .unwrap_or_default();
        Staff {
            name: el.child("Properties").and_then(|p| p.child_text("Name")),
            properties,
        }
    }

    pub fn property(&self, name: &str) -> Option<&Property> {
        self.properties.iter().find(|p| p.name == name)
    }
}

// ---------------------------------------------------------------------------
// referenced objects
// ---------------------------------------------------------------------------

/// `<Bar id="N">` — one per (track, master bar) slot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bar {
    pub id: Id,
    pub clef: Option<String>,
    /// The `<Voices>` list verbatim: 4 slots, `-1` meaning an empty slot.
    pub voice_ids: Vec<Id>,
    /// `None` when the `<Bar>` has no `<Automations>` child at all — the oracle
    /// counts the *presence* of that element, not whether it holds anything.
    pub automations: Option<Vec<Automation>>,
    pub fields: BTreeMap<String, String>,
}

impl Bar {
    fn from_element(id: Id, el: &Element) -> Self {
        Bar {
            id,
            clef: el.child_text("Clef"),
            voice_ids: ints_of(el.child_text("Voices")),
            automations: el
                .child("Automations")
                .map(|a| a.children.iter().map(Automation::from_element).collect()),
            fields: el.scalar_fields(&["Clef", "Voices"]),
        }
    }

    pub fn has_automations(&self) -> bool {
        self.automations.is_some()
    }

    /// Non-empty voice slots of this bar.
    pub fn live_voice_ids(&self) -> impl Iterator<Item = Id> + '_ {
        self.voice_ids.iter().copied().filter(|v| *v >= 0)
    }
}

/// `<Voice id="N">` — the shared owner of a list of beats.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Voice {
    pub id: Id,
    pub beat_ids: Vec<Id>,
    pub fields: BTreeMap<String, String>,
}

impl Voice {
    fn from_element(id: Id, el: &Element) -> Self {
        Voice {
            id,
            beat_ids: ints_of(el.child_text("Beats")),
            fields: el.scalar_fields(&["Beats"]),
        }
    }
}

/// `<Beat id="N">` — shared by every voice that references it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Beat {
    pub id: Id,
    pub dynamic: Option<String>,
    /// `<Rhythm ref="N" />`, when the beat carries one.
    pub rhythm_ref: Option<Id>,
    pub note_ids: Vec<Id>,
    pub properties: Vec<Property>,
    pub fields: BTreeMap<String, String>,
}

impl Beat {
    fn from_element(id: Id, el: &Element) -> Self {
        Beat {
            id,
            dynamic: el.child_text("Dynamic"),
            rhythm_ref: el
                .child("Rhythm")
                .and_then(|r| r.attr("ref"))
                .and_then(|r| parse_int_token(r.trim())),
            note_ids: ints_of(el.child_text("Notes")),
            properties: el
                .child("Properties")
                .map(|p| p.children.iter().map(Property::from_element).collect())
                .unwrap_or_default(),
            fields: el.scalar_fields(&["Dynamic", "Notes", "Rhythm"]),
        }
    }

    pub fn property(&self, name: &str) -> Option<&Property> {
        self.properties.iter().find(|p| p.name == name)
    }
}

/// `<Note id="N">` — a played note; its data lives in `<Properties>`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Note {
    pub id: Id,
    pub instrument_articulation: Option<Id>,
    pub properties: Vec<Property>,
    pub fields: BTreeMap<String, String>,
    /// (origin, destination) of the note Tie element, when it has one.
    ///
    /// A tie is a pair of flags on the source and on the continuation, and both
    /// live in attributes, which the flat field map cannot carry. The write side
    /// needs them: removing the bar that holds a continuation has to clear the
    /// origin flag, or the note claims a continuation that no longer exists.
    pub tie: Option<(bool, bool)>,
}

impl Note {
    fn from_element(id: Id, el: &Element) -> Self {
        let fields = el.scalar_fields(&["Properties"]);
        let tie = el.child("Tie").map(|t| {
            (
                t.attr("origin") == Some("true"),
                t.attr("destination") == Some("true"),
            )
        });
        Note {
            id,
            instrument_articulation: fields
                .get("InstrumentArticulation")
                .and_then(|v| parse_int_token(v.trim())),
            properties: el
                .child("Properties")
                .map(|p| p.children.iter().map(Property::from_element).collect())
                .unwrap_or_default(),
            fields,
            tie,
        }
    }

    /// True when this note starts a tie (origin=true).
    pub fn starts_tie(&self) -> bool {
        matches!(self.tie, Some((true, _)))
    }

    /// True when this note is the continuation of a tie (destination=true).
    pub fn continues_tie(&self) -> bool {
        matches!(self.tie, Some((_, true)))
    }

    pub fn property(&self, name: &str) -> Option<&Property> {
        self.properties.iter().find(|p| p.name == name)
    }

    /// `Properties/Midi/Number`.
    pub fn midi(&self) -> Option<Id> {
        self.property("Midi").and_then(Property::int_value)
    }

    /// `Properties/Fret/Fret` (also `-1` for "no fret").
    pub fn fret(&self) -> Option<Id> {
        self.property("Fret").and_then(Property::int_value)
    }

    /// `Properties/String/String` (1-based).
    pub fn string(&self) -> Option<Id> {
        self.property("String").and_then(Property::int_value)
    }
}

/// `<Rhythm id="N">` — a note value / tuplet / dot combination.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rhythm {
    pub id: Id,
    pub note_value: Option<String>,
    pub fields: BTreeMap<String, String>,
}

impl Rhythm {
    fn from_element(id: Id, el: &Element) -> Self {
        Rhythm {
            id,
            note_value: el.child_text("NoteValue"),
            fields: el.scalar_fields(&["NoteValue"]),
        }
    }
}

/// `<ScoreView id="N"/>` — a layout/view slot; carries no data.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScoreView {
    pub id: Id,
    pub attributes: Vec<(String, String)>,
}

impl ScoreView {
    fn from_element(id: Id, el: &Element) -> Self {
        ScoreView {
            id,
            attributes: el.attributes.clone(),
        }
    }
}

// ---------------------------------------------------------------------------
// owners
// ---------------------------------------------------------------------------

/// `<MasterTrack>` — the global track (tempo, master RSE chain).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MasterTrack {
    /// `<Tracks>` of the master track: the ids of the tracks it conducts.
    pub track_ids: Vec<Id>,
    pub automations: Vec<Automation>,
    pub fields: BTreeMap<String, String>,
}

impl MasterTrack {
    fn from_element(el: &Element) -> Self {
        MasterTrack {
            track_ids: ints_of(el.child_text("Tracks")),
            automations: el
                .child("Automations")
                .map(|a| a.children.iter().map(Automation::from_element).collect())
                .unwrap_or_default(),
            fields: el.scalar_fields(&["Tracks"]),
        }
    }

    pub fn automation_count(&self) -> usize {
        self.automations.len()
    }
}

/// `<Track id="N">` — an instrument track.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Track {
    pub id: Id,
    pub name: Option<String>,
    pub short_name: Option<String>,
    /// `<Color>237 116 116</Color>`.
    pub color: Vec<Id>,
    pub icon_id: Option<String>,
    pub playing_style: Option<String>,
    pub audio_engine_state: Option<String>,
    /// `None` when the track has no `<Staves>` element at all — v6 documents
    /// carry `<Instrument>`/`<PartSounding>`/`<GeneralMidi>` instead, and every
    /// track of every v6 sample has exactly one staff. Such a track is
    /// *implicitly* single-staff; see [`Track::staff_count`].
    pub staves: Option<Vec<Staff>>,
    pub automations: Vec<Automation>,
    /// Other scalar children (palm mute depth, auto-brush, ...).
    pub fields: BTreeMap<String, String>,
}

impl Track {
    fn from_element(el: &Element) -> Result<Self> {
        Ok(Track {
            id: require_id(el, "Track")?,
            name: el.child_text("Name"),
            short_name: el.child_text("ShortName"),
            color: ints_of(el.child_text("Color")),
            icon_id: el.child_text("IconId"),
            playing_style: el.child_text("PlayingStyle"),
            audio_engine_state: el.child_text("AudioEngineState"),
            // The oracle counts *every* child of <Staves>, so parse all of them.
            staves: el.child("Staves").map(|s| {
                s.children
                    .iter()
                    .map(Staff::from_element)
                    .collect::<Vec<_>>()
            }),
            automations: el
                .child("Automations")
                .map(|a| a.children.iter().map(Automation::from_element).collect())
                .unwrap_or_default(),
            fields: el.scalar_fields(&[
                "Name",
                "ShortName",
                "Color",
                "IconId",
                "PlayingStyle",
                "AudioEngineState",
            ]),
        })
    }

    /// Number of staves: the children of `<Staves>`, or 1 when there is no
    /// `<Staves>` element (`"implicit"`).
    pub fn staff_count(&self) -> usize {
        self.staves.as_ref().map_or(1, Vec::len)
    }

    /// Where [`Track::staff_count`] came from: `"Staves"` or `"implicit"`.
    pub fn staff_count_source(&self) -> &'static str {
        if self.staves.is_some() {
            "Staves"
        } else {
            "implicit"
        }
    }

    pub fn automation_count(&self) -> usize {
        self.automations.len()
    }
}

/// `<Key>` of a master bar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Key {
    pub accidental_count: Option<Id>,
    pub mode: Option<String>,
    pub transpose_as: Option<String>,
    pub fields: BTreeMap<String, String>,
}

impl Key {
    fn from_element(el: &Element) -> Self {
        Key {
            accidental_count: el
                .child_text("AccidentalCount")
                .and_then(|v| parse_int_token(v.trim())),
            mode: el.child_text("Mode"),
            transpose_as: el.child_text("TransposeAs"),
            fields: el.scalar_fields(&["AccidentalCount", "Mode", "TransposeAs"]),
        }
    }
}

/// `<MasterBar>` — a bar of the score grid.
///
/// `<MasterBar>` elements carry **no** `id`; they are identified by position.
///
/// `<Bars>` here is the list of [`Bar`] ids for this master bar, **one slot per
/// staff**, in staff order across the whole score (all of track 0's staves, then
/// all of track 1's staves, ...) — a different `<Bars>` from the top-level
/// container of the same name. Corrected 2026-10-16: it is *not* one id per
/// track. The built-in piano template is the counterexample — 1 track, 2 staves,
/// 2 master bars: `<Bars>` lists two ids per master bar, and there are 4 `<Bar>`
/// elements, not 2.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MasterBar {
    /// Position in the `<MasterBars>` container.
    pub index: usize,
    pub key: Option<Key>,
    pub time: Option<String>,
    /// One bar id per staff, in staff order across the score.
    pub bar_ids: Vec<Id>,
    pub fields: BTreeMap<String, String>,
}

impl MasterBar {
    fn from_element(index: usize, el: &Element) -> Self {
        MasterBar {
            index,
            key: el.child("Key").map(Key::from_element),
            time: el.child_text("Time"),
            bar_ids: ints_of(el.child_text("Bars")),
            fields: el.scalar_fields(&["Time", "Bars"]),
        }
    }

    /// The bar id in staff slot `staff_index` (a position across the whole
    /// score's staff order), if this master bar reaches that slot.
    pub fn bar_id_for_staff(&self, staff_index: usize) -> Option<Id> {
        self.bar_ids.get(staff_index).copied()
    }
}

// ---------------------------------------------------------------------------
// expanded-graph census
// ---------------------------------------------------------------------------

/// Counts obtained by walking the shared graph and dereferencing every id.
///
/// One `<Beat>` element that 30 voices reference contributes 30 to
/// `beat_instances`; that expanded number is what a live GP8 process sees.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GraphStats {
    pub bar_instances: usize,
    pub voice_instances: usize,
    pub beat_instances: usize,
    pub note_instances: usize,
    /// `beats per voice` histogram over the *reached* voices.
    pub beats_per_voice: BTreeMap<usize, usize>,
    /// `notes per beat` histogram over the *reached* beats.
    pub notes_per_beat: BTreeMap<usize, usize>,
    pub dangling_bars: usize,
    pub dangling_voices: usize,
    pub dangling_beats: usize,
    pub dangling_notes: usize,
}

impl GraphStats {
    /// The oracle's `refs` block: it increments each of these in lockstep with
    /// the corresponding instance count, so they are the same numbers.
    pub fn refs(&self) -> (usize, usize, usize) {
        (
            self.voice_instances,
            self.beat_instances,
            self.note_instances,
        )
    }

    /// Non-zero dangling counters as `kind -> count`.
    pub fn dangling(&self) -> BTreeMap<&'static str, usize> {
        let mut out = BTreeMap::new();
        if self.dangling_bars > 0 {
            out.insert("bar", self.dangling_bars);
        }
        if self.dangling_voices > 0 {
            out.insert("voice", self.dangling_voices);
        }
        if self.dangling_beats > 0 {
            out.insert("beat", self.dangling_beats);
        }
        if self.dangling_notes > 0 {
            out.insert("note", self.dangling_notes);
        }
        out
    }
}

// ---------------------------------------------------------------------------
// document
// ---------------------------------------------------------------------------

/// A parsed GPIF document: the DOM plus typed, id-keyed views of it.
#[derive(Debug, Clone)]
pub struct GpifDocument {
    dom: Element,
    pub root_tag: String,
    pub gp_version: Option<String>,
    pub revision: Option<Revision>,
    pub encoding: Option<Encoding>,
    pub score: ScoreHeader,
    pub master_track: MasterTrack,
    pub tracks: Vec<Track>,
    pub master_bars: Vec<MasterBar>,
    pub bars: BTreeMap<Id, Bar>,
    pub voices: BTreeMap<Id, Voice>,
    pub beats: BTreeMap<Id, Beat>,
    pub notes: BTreeMap<Id, Note>,
    pub rhythms: BTreeMap<Id, Rhythm>,
    pub score_views: BTreeMap<Id, ScoreView>,
}

impl GpifDocument {
    /// Parse raw GPIF XML bytes.
    pub fn parse(xml: &[u8]) -> Result<Self> {
        let dom = crate::xml::parse(xml)?;
        let root_tag = dom.name.clone();

        let score_el = dom
            .child("Score")
            .ok_or_else(|| anyhow!("GPIF document has no <Score> element"))?;

        // The oracle's `container()` / `find_any()`: root first, then <Score>.
        let container = |tag: &str| dom.child(tag).or_else(|| score_el.child(tag));

        let master_track = container("MasterTrack")
            .map(MasterTrack::from_element)
            .unwrap_or_default();

        let tracks = match container("Tracks") {
            Some(el) => el
                .children
                .iter()
                .map(Track::from_element)
                .collect::<Result<Vec<_>>>()?,
            None => Vec::new(),
        };

        // Oracle: `container("MasterBars")` then `for mb in master_bars`. Every
        // child is treated as a master bar, whatever its tag.
        let master_bars = container("MasterBars")
            .map(|el| {
                el.children
                    .iter()
                    .enumerate()
                    .map(|(i, mb)| MasterBar::from_element(i, mb))
                    .collect()
            })
            .unwrap_or_default();

        let bars = id_map(container("Bars"), "Bars", "Bar", Bar::from_element)?;
        let voices = id_map(container("Voices"), "Voices", "Voice", Voice::from_element)?;
        let beats = id_map(container("Beats"), "Beats", "Beat", Beat::from_element)?;
        let notes = id_map(container("Notes"), "Notes", "Note", Note::from_element)?;
        let rhythms = id_map(container("Rhythms"), "Rhythms", "Rhythm", Rhythm::from_element)?;
        let score_views = id_map(
            container("ScoreViews"),
            "ScoreViews",
            "ScoreView",
            ScoreView::from_element,
        )?;

        Ok(GpifDocument {
            root_tag,
            gp_version: dom.child_text("GPVersion"),
            revision: dom.child("GPRevision").map(Revision::from_element),
            encoding: dom.child("Encoding").map(|el| Encoding {
                description: el.child_text("EncodingDescription"),
            }),
            score: ScoreHeader::from_element(score_el),
            master_track,
            tracks,
            master_bars,
            bars,
            voices,
            beats,
            notes,
            rhythms,
            score_views,
            dom,
        })
    }

    /// The retained XML tree.
    pub fn dom(&self) -> &Element {
        &self.dom
    }

    /// A top-level container (`Bars`, `Beats`, ...), falling back to `<Score>`
    /// the way the oracle does.
    pub fn container(&self, tag: &str) -> Option<&Element> {
        self.dom
            .child(tag)
            .or_else(|| self.dom.child("Score").and_then(|s| s.child(tag)))
    }

    /// Direct children of a container, empty when the container is absent.
    pub fn container_children(&self, tag: &str) -> &[Element] {
        self.container(tag)
            .map(|e| e.children.as_slice())
            .unwrap_or_default()
    }

    /// Top-level tag names, in document order (the oracle's `gpif_children`).
    pub fn top_level_tags(&self) -> Vec<&str> {
        self.dom.children.iter().map(|c| c.name.as_str()).collect()
    }

    // -- reference resolution ------------------------------------------------

    pub fn bar(&self, id: Id) -> Option<&Bar> {
        self.bars.get(&id)
    }
    pub fn voice(&self, id: Id) -> Option<&Voice> {
        self.voices.get(&id)
    }
    pub fn beat(&self, id: Id) -> Option<&Beat> {
        self.beats.get(&id)
    }
    pub fn note(&self, id: Id) -> Option<&Note> {
        self.notes.get(&id)
    }
    pub fn rhythm(&self, id: Id) -> Option<&Rhythm> {
        self.rhythms.get(&id)
    }
    pub fn score_view(&self, id: Id) -> Option<&ScoreView> {
        self.score_views.get(&id)
    }

    /// Voices of a bar, dereferenced and with `-1` slots and dangling ids dropped.
    pub fn bar_voices(&self, bar_id: Id) -> Vec<&Voice> {
        self.bar(bar_id)
            .map(|bar| {
                bar.live_voice_ids()
                    .filter_map(|vid| self.voices.get(&vid))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Beats of a voice, dereferenced and with dangling ids dropped.
    pub fn voice_beats(&self, voice_id: Id) -> Vec<&Beat> {
        self.voice(voice_id)
            .map(|voice| voice.beat_ids.iter().filter_map(|b| self.beats.get(b)).collect())
            .unwrap_or_default()
    }

    /// Notes of a beat, dereferenced and with dangling ids dropped.
    pub fn beat_notes(&self, beat_id: Id) -> Vec<&Note> {
        self.beat(beat_id)
            .map(|beat| beat.note_ids.iter().filter_map(|n| self.notes.get(n)).collect())
            .unwrap_or_default()
    }

    /// Rhythm of a beat, when the beat carries a `ref` that resolves.
    pub fn beat_rhythm(&self, beat_id: Id) -> Option<&Rhythm> {
        self.beat(beat_id)
            .and_then(|b| b.rhythm_ref)
            .and_then(|r| self.rhythms.get(&r))
    }

    /// Staves per track, in track order.
    pub fn staff_counts(&self) -> Vec<usize> {
        self.tracks.iter().map(Track::staff_count).collect()
    }

    /// Total number of staves in the score (the width of one `<MasterBar><Bars>`
    /// list in a well-formed document).
    pub fn total_staves(&self) -> usize {
        self.tracks.iter().map(Track::staff_count).sum()
    }

    /// Bar ids per track **position**: `out[track]` lists that track's bars in
    /// master-bar order, one entry per staff the track owns.
    ///
    /// `<MasterBar><Bars>` holds one bar id per *staff*, in staff order across
    /// the whole score, so each track takes the slice of that list belonging to
    /// its own staves. A master bar that lists fewer ids than the score has
    /// staves simply leaves the later slots empty (the oracle slices with
    /// `ids[lo:hi]`, which clips at both ends).
    pub fn track_bar_ids(&self) -> Vec<Vec<Id>> {
        let staff_counts = self.staff_counts();
        let mut offsets = Vec::with_capacity(staff_counts.len());
        let mut acc = 0usize;
        for count in &staff_counts {
            offsets.push(acc);
            acc += count;
        }

        let mut out = vec![Vec::new(); self.tracks.len()];
        for mb in &self.master_bars {
            let ids = &mb.bar_ids;
            for (ti, slot) in out.iter_mut().enumerate() {
                let lo = offsets[ti].min(ids.len());
                let hi = (offsets[ti] + staff_counts[ti]).min(ids.len());
                if lo < hi {
                    slot.extend_from_slice(&ids[lo..hi]);
                }
            }
        }
        out
    }

    /// Master bars whose `<Bars>` list is not as wide as the score's total staff
    /// count, as `(master_bar_index, width, total_staves)`.
    pub fn master_bar_width_mismatches(&self) -> Vec<(usize, usize, usize)> {
        let total = self.total_staves();
        self.master_bars
            .iter()
            .filter(|mb| mb.bar_ids.len() != total)
            .map(|mb| (mb.index, mb.bar_ids.len(), total))
            .collect()
    }

    /// Walk the shared graph and dereference every reference.
    pub fn graph_stats(&self) -> GraphStats {
        let mut stats = GraphStats::default();
        for ids in self.track_bar_ids() {
            for bar_id in ids {
                stats.bar_instances += 1;
                let Some(bar) = self.bars.get(&bar_id) else {
                    stats.dangling_bars += 1;
                    continue;
                };
                for voice_id in bar.voice_ids.iter().copied() {
                    if voice_id < 0 {
                        continue;
                    }
                    stats.voice_instances += 1;
                    let Some(voice) = self.voices.get(&voice_id) else {
                        stats.dangling_voices += 1;
                        continue;
                    };
                    *stats.beats_per_voice.entry(voice.beat_ids.len()).or_default() += 1;
                    for beat_id in voice.beat_ids.iter().copied() {
                        stats.beat_instances += 1;
                        let Some(beat) = self.beats.get(&beat_id) else {
                            stats.dangling_beats += 1;
                            continue;
                        };
                        *stats.notes_per_beat.entry(beat.note_ids.len()).or_default() += 1;
                        for note_id in beat.note_ids.iter().copied() {
                            stats.note_instances += 1;
                            if !self.notes.contains_key(&note_id) {
                                stats.dangling_notes += 1;
                            }
                        }
                    }
                }
            }
        }
        stats
    }
}

/// Build an id-keyed map from a container's children, asserting their tag the
/// way the oracle's `by_id()` does.
fn id_map<T>(
    container: Option<&Element>,
    container_tag: &str,
    tag: &str,
    build: impl Fn(Id, &Element) -> T,
) -> Result<BTreeMap<Id, T>> {
    let mut map = BTreeMap::new();
    let Some(container) = container else {
        return Ok(map);
    };
    for child in &container.children {
        if child.name != tag {
            bail!(
                "expected <{tag}> inside <{container_tag}>, found <{}>",
                child.name
            );
        }
        let id = require_id(child, tag)?;
        map.insert(id, build(id, child));
    }
    Ok(map)
}
