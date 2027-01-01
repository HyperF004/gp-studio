//! Position-level score editing, by byte splicing.
//!
//! Editing a note in GPIF is not a local operation, for two independent reasons.
//!
//! **1. Four properties are coupled.** A note stores its pitch four times over:
//!
//! ```text
//! <Property name="Fret">            <Fret>14</Fret>
//! <Property name="Midi">            <Number>78</Number>       <- child is Number
//! <Property name="ConcertPitch">    <Pitch><Step>F</Step><Accidental>#</Accidental><Octave>6</Octave></Pitch>
//! <Property name="TransposedPitch"> <Pitch><Step>F</Step><Accidental>#</Accidental><Octave>7</Octave></Pitch>
//! ```
//!
//! Changing a fret and leaving the other three stale produces a note that
//! contradicts itself — measured against Guitar Pro's own output, all four move
//! together. The good news is that they can be derived without knowing anything
//! about tuning, capo or transpose: the string does not change, so **the pitch
//! moves by exactly the fret delta in semitones**. Measured on the GP8-authored
//! ground truth: fret 4→21 moves midi 42→59, fret 14→17 moves midi 78→81 and
//! F#6→A6 / F#7→A7. Every one of those is Δ+17 and Δ+3 respectively.
//!
//! **2. Objects are shared by id, so the edit has a scope.** One `<Note>` element
//! serves many positions, and one `<Beat>` element serves many too. Guitar Pro's
//! own saved files show it doing *both* things, depending on the operation:
//!
//! | GP8 file | positions changed | `<Beat>`/`<Note>` pool | semantics |
//! |---|---|---|---|
//! | `stage3b-fret14.gp` | 3 | +0 / +0 | the shared object was mutated in place |
//! | `demo-edit.gp` | 1 | +1 / +1 | the object was cloned so only one position changed |
//! | `stage3a-fret.gp` | 6 | +6 / +5 | cloning, six times |
//!
//! [`Scope::Object`] reproduces the first; [`Scope::Position`] the second. The
//! distinction is not cosmetic — it is the difference between "change this note"
//! and "change this note *here*".

use std::collections::BTreeMap;

use anyhow::{bail, Context, Result};

use crate::model::{GpifDocument, Id};

/// How widely each shared object is referenced, counted over the **dereferenced**
/// graph rather than the element list.
///
/// The distinction matters: 124 `<Beat>` elements are referenced 1791 times in
/// the sample score, so a `<Beat>` with "share count 1" in element terms can
/// still serve 200 positions. Copy-on-write decisions must use the position
/// count, which is what this computes.
#[derive(Debug, Clone, Default)]
pub struct ReferenceCounts {
    pub beats: BTreeMap<Id, usize>,
    pub notes: BTreeMap<Id, usize>,
}

impl ReferenceCounts {
    pub fn compute(doc: &GpifDocument) -> Self {
        let mut out = Self::default();
        for track_bars in doc.track_bar_ids() {
            for bar_id in track_bars {
                let Some(bar) = doc.bar(bar_id) else { continue };
                for voice_id in bar.live_voice_ids() {
                    let Some(voice) = doc.voice(voice_id) else { continue };
                    for beat_id in &voice.beat_ids {
                        *out.beats.entry(*beat_id).or_insert(0) += 1;
                        let Some(beat) = doc.beat(*beat_id) else { continue };
                        for note_id in &beat.note_ids {
                            *out.notes.entry(*note_id).or_insert(0) += 1;
                        }
                    }
                }
            }
        }
        out
    }

    pub fn beat(&self, id: Id) -> usize {
        self.beats.get(&id).copied().unwrap_or(0)
    }

    pub fn note(&self, id: Id) -> usize {
        self.notes.get(&id).copied().unwrap_or(0)
    }
}

/// Which occurrence of a note to edit, addressed the way the model addresses it.
///
/// Deliberately not an id: ids are an implementation detail that Guitar Pro
/// renumbers on every save, so a caller that thinks in ids cannot survive a
/// round trip through Guitar Pro. Positions survive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    /// Index into `<Tracks>`.
    pub track: usize,
    /// Index into `<MasterBars>`.
    pub master_bar: usize,
    /// Which staff of this track (a 2-staff piano track has 0 and 1).
    pub staff: usize,
    /// Which of the four voice slots in the bar.
    pub voice_slot: usize,
    /// Which beat within that voice.
    pub beat: usize,
    /// Which note within that beat (a chord has several).
    pub note: usize,
}

impl Default for Position {
    fn default() -> Self {
        Self { track: 0, master_bar: 0, staff: 0, voice_slot: 0, beat: 0, note: 0 }
    }
}

/// Whether an edit targets the shared object or just this one position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Mutate the `<Note>` element itself. Every position that references it
    /// changes. This is what `stage3b-fret14.gp` shows Guitar Pro doing.
    Object,
    /// Change only this position. Shared objects are cloned first, and only the
    /// reference at this position is re-pointed. This is `demo-edit.gp`.
    Position,
}

/// Where a [`Position`] resolved to, plus how widely the objects are shared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Located {
    pub track_id: Id,
    pub bar_id: Id,
    pub voice_id: Id,
    pub beat_index: usize,
    pub beat_id: Id,
    pub note_index: usize,
    pub note_id: Id,
    /// Number of positions that reference this beat.
    pub beat_sharers: usize,
    /// Number of (position, note-index) pairs that reference this note.
    pub note_sharers: usize,
}

impl Located {
    /// Whether [`Scope::Position`] would need to clone anything.
    pub fn needs_clone(&self) -> bool {
        self.beat_sharers > 1 || self.note_sharers > 1
    }
}

impl GpifDocument {
    /// Resolve a [`Position`] to the ids that implement it.
    ///
    /// Mirrors the canonical walk in `analysis/tools/gpif_canonical.py`, which is
    /// what makes the two comparable.
    pub fn locate(&self, p: &Position) -> Result<Located> {
        let track_ids = self.track_bar_ids();
        let track = track_ids
            .get(p.track)
            .with_context(|| format!("no track at index {}", p.track))?;
        let bar_id = *track
            .get(p.master_bar)
            .with_context(|| {
                format!(
                    "track {} has only {} bar(s); master bar {} does not exist",
                    p.track,
                    track.len(),
                    p.master_bar
                )
            })?;
        let bar = self
            .bar(bar_id)
            .with_context(|| format!("bar id {bar_id} is referenced but not defined"))?;
        let voice_id = *bar
            .voice_ids
            .get(p.voice_slot)
            .with_context(|| format!("bar {bar_id} has no voice slot {}", p.voice_slot))?;
        if voice_id < 0 {
            bail!("voice slot {} of bar {bar_id} is empty (-1)", p.voice_slot);
        }
        let voice = self
            .voice(voice_id)
            .with_context(|| format!("voice id {voice_id} is referenced but not defined"))?;
        let beat_id = *voice.beat_ids.get(p.beat).with_context(|| {
            format!("voice {voice_id} has only {} beat(s)", voice.beat_ids.len())
        })?;
        let beat = self
            .beat(beat_id)
            .with_context(|| format!("beat id {beat_id} is referenced but not defined"))?;
        let note_id = *beat.note_ids.get(p.note).with_context(|| {
            format!("beat {beat_id} has only {} note(s)", beat.note_ids.len())
        })?;

        Ok(Located {
            track_id: self.tracks[p.track].id,
            bar_id,
            voice_id,
            beat_index: p.beat,
            beat_id,
            note_index: p.note,
            note_id,
            beat_sharers: self.beat_sharer_count(beat_id),
            note_sharers: self.note_sharer_count(note_id),
        })
    }

    /// How many positions reference `beat_id`.
    pub fn beat_sharer_count(&self, beat_id: Id) -> usize {
        ReferenceCounts::compute(self).beat(beat_id)
    }

    /// How many (position, note-index) pairs reference `note_id`.
    pub fn note_sharer_count(&self, note_id: Id) -> usize {
        ReferenceCounts::compute(self).note(note_id)
    }
}

// ---------------------------------------------------------------------------
// pitch arithmetic
// ---------------------------------------------------------------------------

/// Semitone offset of a note name within an octave.
pub fn step_class(step: &str) -> Option<i32> {
    Some(match step {
        "C" => 0,
        "D" => 2,
        "E" => 4,
        "F" => 5,
        "G" => 7,
        "A" => 9,
        "B" => 11,
        _ => return None,
    })
}

/// Semitones added by an `<Accidental>` body.
pub fn accidental_offset(acc: &str) -> Option<i32> {
    Some(match acc {
        "" => 0,
        "#" => 1,
        "##" | "x" => 2,
        "b" => -1,
        "bb" => -2,
        "n" | "Natural" => 0,
        _ => return None,
    })
}

/// A pitch as Guitar Pro writes it, kept in its own octave convention.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pitch {
    pub step: &'static str,
    pub accidental: &'static str,
    pub octave: i32,
}

impl Pitch {
    /// Absolute semitone position. The octave numbering is Guitar Pro's own and
    /// is only ever used relatively, so the origin does not matter.
    pub fn absolute(self) -> i32 {
        self.octave * 12 + step_class(self.step).unwrap_or(0)
            + accidental_offset(self.accidental).unwrap_or(0)
    }

    /// Transpose by `semitones`, spelling the result the way the original was
    /// spelled: a note written with flats stays flat, everything else uses
    /// sharps. That is what the corpus shows Guitar Pro doing (only `''` and
    /// `'#'` occur, but flats are accepted on input).
    pub fn transpose(self, semitones: i32) -> Pitch {
        Self::from_absolute(self.absolute() + semitones, matches!(self.accidental, "b" | "bb"))
    }

    pub(crate) fn from_absolute(total: i32, prefer_flat: bool) -> Pitch {
        let octave = total.div_euclid(12);
        let pc = total.rem_euclid(12);
        let (step, accidental) = spell(pc, prefer_flat);
        Pitch { step, accidental, octave }
    }

    pub fn parse(body: &[u8]) -> Option<Pitch> {
        let text = std::str::from_utf8(body).ok()?;
        let step = between(text, "<Step>", "</Step>")?;
        let accidental = between(text, "<Accidental>", "</Accidental>")?;
        let octave: i32 = between(text, "<Octave>", "</Octave>")?.parse().ok()?;
        Some(Pitch {
            step: intern_step(step)?,
            accidental: intern_accidental(accidental)?,
            octave,
        })
    }
}

fn between<'a>(hay: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let s = hay.find(open)? + open.len();
    let e = hay[s..].find(close)? + s;
    Some(&hay[s..e])
}

fn intern_step(s: &str) -> Option<&'static str> {
    Some(match s {
        "C" => "C",
        "D" => "D",
        "E" => "E",
        "F" => "F",
        "G" => "G",
        "A" => "A",
        "B" => "B",
        _ => return None,
    })
}

fn intern_accidental(s: &str) -> Option<&'static str> {
    Some(match s {
        "" => "",
        "#" => "#",
        "##" | "x" => "##",
        "b" => "b",
        "bb" => "bb",
        "n" | "Natural" => "n",
        _ => return None,
    })
}

fn spell(pc: i32, prefer_flat: bool) -> (&'static str, &'static str) {
    const SHARP: [(&str, &str); 12] = [
        ("C", ""), ("C", "#"), ("D", ""), ("D", "#"), ("E", ""), ("F", ""),
        ("F", "#"), ("G", ""), ("G", "#"), ("A", ""), ("A", "#"), ("B", ""),
    ];
    const FLAT: [(&str, &str); 12] = [
        ("C", ""), ("D", "b"), ("D", ""), ("E", "b"), ("E", ""), ("F", ""),
        ("G", "b"), ("G", ""), ("A", "b"), ("A", ""), ("B", "b"), ("B", ""),
    ];
    let t = if prefer_flat { FLAT[pc as usize] } else { SHARP[pc as usize] };
    (t.0, t.1)
}

// ---------------------------------------------------------------------------
// byte splicing
// ---------------------------------------------------------------------------

/// One in-place replacement in the document.
struct Splice {
    at: usize,
    len: usize,
    with: Vec<u8>,
}

/// Apply every splice, highest offset first so the lower offsets stay valid.
fn apply_splices(xml: &[u8], mut splices: Vec<Splice>) -> Result<Vec<u8>> {
    splices.sort_by_key(|s| std::cmp::Reverse(s.at));
    let mut out = xml.to_vec();
    let mut last_at = usize::MAX;
    for s in splices {
        if s.at + s.len > out.len() {
            bail!("splice at {} length {} runs past the document", s.at, s.len);
        }
        if s.at + s.len > last_at {
            bail!("overlapping splices at {} and {last_at}", s.at);
        }
        last_at = s.at;
        out.splice(s.at..s.at + s.len, s.with);
    }
    Ok(out)
}

/// Byte span of `<tag ...>...</tag>`, given the offset of its `<`.
///
/// Depth-aware, so nested elements of the same name are handled, and a
/// self-closing open (`<Tag />`) returns just that tag.
pub(crate) fn element_span(raw: &[u8], open_at: usize, tag: &str) -> Option<(usize, usize)> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    if !raw[open_at..].starts_with(open.as_bytes()) {
        return None;
    }
    // The name must end here, so "<B" does not match "<Bar".
    match raw.get(open_at + open.len()).copied() {
        Some(b'>') | Some(b' ') | Some(b'/') | Some(b'\t') | Some(b'\n') => {}
        _ => return None,
    }
    let first_gt = raw[open_at..].iter().position(|&c| c == b'>')? + open_at;
    if first_gt > open_at && raw[first_gt - 1] == b'/' {
        return Some((open_at, first_gt + 1));
    }

    let mut depth = 1i32;
    let mut i = first_gt + 1;
    while i < raw.len() {
        if raw[i] != b'<' {
            i += 1;
            continue;
        }
        if raw[i..].starts_with(close.as_bytes()) {
            depth -= 1;
            if depth == 0 {
                return Some((open_at, i + close.len()));
            }
            i += close.len();
            continue;
        }
        if raw[i..].starts_with(open.as_bytes()) {
            let after = raw.get(i + open.len()).copied();
            if matches!(after, Some(b'>') | Some(b' ') | Some(b'/') | Some(b'\t') | Some(b'\n')) {
                let gt = raw[i..].iter().position(|&c| c == b'>')? + i;
                if gt > i && raw[gt - 1] == b'/' {
                    i = gt + 1; // self-closing: no depth change
                    continue;
                }
                depth += 1;
                i += open.len();
                continue;
            }
        }
        i += 1;
    }
    None
}

pub(crate) fn find_bytes(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from >= hay.len() || needle.len() > hay.len() - from {
        return None;
    }
    hay[from..].windows(needle.len()).position(|w| w == needle).map(|p| p + from)
}

/// Span of the whole `<Property name="NAME">…</Property>` element inside `note`.
fn property_span(note: &[u8], name: &str) -> Option<(usize, usize)> {
    let open = format!("<Property name=\"{name}\">");
    let at = find_bytes(note, open.as_bytes(), 0)?;
    element_span(note, at, "Property")
}

/// Replace the text between `<open>` and `</open>` inside `body`, returning
/// `(relative_offset, length, replacement)` for the caller to splice.
fn text_edit(body: &[u8], open: &str, new: &str) -> Option<(usize, usize, Vec<u8>)> {
    let o = format!("<{open}>");
    let c = format!("</{open}>");
    let at = find_bytes(body, o.as_bytes(), 0)?;
    let start = at + o.len();
    // `find_bytes` returns an absolute offset, so it must not be added to start.
    let end = find_bytes(body, c.as_bytes(), start)?;
    Some((start, end - start, new.as_bytes().to_vec()))
}

// ---------------------------------------------------------------------------
// the edit itself
// ---------------------------------------------------------------------------

/// What an edit did, for reporting and for assertions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditScopeReport {
    pub located: Located,
    pub scope: Scope,
    /// The new `<Note>` id, when the edit cloned one.
    pub cloned_note: Option<Id>,
    /// The new `<Beat>` id, when the edit cloned one.
    pub cloned_beat: Option<Id>,
    /// Which properties actually changed.
    pub properties_changed: Vec<&'static str>,
}

/// The text of a property's single child element, e.g. `14` from
/// `<Property name="Fret">\n<Fret>14</Fret>\n</Property>`.
///
/// Not the text between the property tags — there are newlines there, which is
/// exactly the mistake that produced "the note's Fret is not an integer".
fn note_property(note: &[u8], name: &str) -> Option<String> {
    let (s, e) = property_span(note, name)?;
    let text = std::str::from_utf8(&note[s..e]).ok()?;

    // Skip the <Property ...> open tag, then read the next element's own tag name.
    let after_prop = text.find('>')? + 1;
    let child_at = text[after_prop..].find('<')? + after_prop;
    let name_end = text[child_at + 1..]
        .find(|c: char| c == '>' || c == ' ' || c == '/' || c == '\t' || c == '\n')
        .map(|p| p + child_at + 1)?;
    let child = &text[child_at + 1..name_end];
    if child.is_empty() {
        return None;
    }

    let open = format!("<{child}>");
    let close = format!("</{child}>");
    let start = text[child_at..].find(&open)? + child_at + open.len();
    let end = text[start..].find(&close)? + start;
    Some(text[start..end].to_string())
}

/// Build the splices that change a note's fret, **relative to the note element**.
///
/// Relative offsets are what let one builder serve both scopes: applied at
/// `note_start + offset` for an in-place edit, or applied to a *copy* of the
/// element when it has to be cloned first.
fn note_property_splices(note: &[u8], fret: i64) -> Result<(Vec<Splice>, Vec<&'static str>)> {
    let old_fret: i64 = note_property(note, "Fret")
        .context("the note has no <Property name=\"Fret\">")?
        .trim()
        .parse()
        .context("the note's Fret is not an integer")?;
    let old_midi: i64 = note_property(note, "Midi")
        .context("the note has no <Property name=\"Midi\">")?
        .trim()
        .parse()
        .context("the note's Midi is not an integer")?;
    let delta = fret - old_fret;
    let new_midi = old_midi + delta;

    let mut changed: Vec<&'static str> = Vec::new();
    let mut local: Vec<Splice> = Vec::new();

    let (fs, fl, _) = text_edit(note, "Fret", &fret.to_string())
        .context("cannot find <Fret> inside the Fret property")?;
    if old_fret != fret {
        changed.push("Fret");
    }
    local.push(Splice { at: fs, len: fl, with: fret.to_string().into_bytes() });

    let (ps, pe) = property_span(note, "Midi").context("no Midi property")?;
    let (s, l, _) = text_edit(&note[ps..pe], "Number", &new_midi.to_string())
        .context("cannot find <Number> inside the Midi property")?;
    if old_midi != new_midi {
        changed.push("Midi");
    }
    local.push(Splice { at: ps + s, len: l, with: new_midi.to_string().into_bytes() });

    // The two pitch properties move by the same semitone delta. No tuning, capo
    // or transpose knowledge is needed, because the string is unchanged.
    for (prop, label) in
        [("ConcertPitch", "ConcertPitch"), ("TransposedPitch", "TransposedPitch")]
    {
        let (ps, pe) = property_span(note, prop)
            .with_context(|| format!("the note has no <Property name=\"{prop}\">"))?;
        let body = &note[ps..pe];
        let old = Pitch::parse(body)
            .with_context(|| format!("cannot parse the {prop} pitch of this note"))?;
        let new = old.transpose(delta as i32);
        if old != new {
            changed.push(label);
        }
        for child in ["Step", "Accidental", "Octave"] {
            let octave;
            let text: &str = match child {
                "Step" => new.step,
                "Accidental" => new.accidental,
                _ => {
                    octave = new.octave.to_string();
                    &octave
                }
            };
            if let Some((s, l, _)) = text_edit(body, child, text) {
                local.push(Splice { at: ps + s, len: l, with: text.as_bytes().to_vec() });
            }
        }
    }

    Ok((local, changed))
}

/// Byte span of the `<Note id="N">` element in a document.
fn note_element_span(xml: &[u8], note_id: Id) -> Result<(usize, usize)> {
    let anchor = format!("<Note id=\"{note_id}\">");
    let at = find_bytes(xml, anchor.as_bytes(), 0)
        .with_context(|| format!("cannot find the literal {anchor} in the document"))?;
    element_span(xml, at, "Note").with_context(|| format!("<Note id=\"{note_id}\"> is not closed"))
}

/// Byte span of the `<Beat id="N">` element in a document.
fn beat_element_span(xml: &[u8], beat_id: Id) -> Result<(usize, usize)> {
    let anchor = format!("<Beat id=\"{beat_id}\">");
    let at = find_bytes(xml, anchor.as_bytes(), 0)
        .with_context(|| format!("cannot find the literal {anchor} in the document"))?;
    element_span(xml, at, "Beat").with_context(|| format!("<Beat id=\"{beat_id}\"> is not closed"))
}

/// Insertion point for a new child of the top-level `<Tag>` container.
///
/// The container is located as the last `<Tag>` open before its first
/// `<Tag id=…>` child, which distinguishes it from the id-list uses of the same
/// name (`<Notes>0 1 2</Notes>` inside a `<Beat>`, `<Beats>…</Beats>` inside a
/// `<Voice>`) without depending on formatting.
fn container_insert_point(xml: &[u8], container: &str, child: &str) -> Result<usize> {
    let first_child = find_bytes(xml, format!("<{child} id=").as_bytes(), 0)
        .with_context(|| format!("no <{child} id=…> in the document"))?;
    let open = format!("<{container}>");
    let open_at = xml[..first_child]
        .windows(open.len())
        .rposition(|w| w == open.as_bytes())
        .with_context(|| format!("no <{container}> container before the first <{child}>"))?;
    // Children sit one per line, so the insertion point is the newline that
    // precedes the container's close tag.
    let close = format!("\n</{container}>");
    let close_at = find_bytes(xml, close.as_bytes(), open_at)
        .with_context(|| format!("<{container}> container is not closed"))?;
    Ok(close_at)
}

/// Replace the `index`-th whitespace-separated id inside `<tag>…</tag>`.
pub(crate) fn token_edit(body: &[u8], tag: &str, index: usize, new: Id) -> Option<(usize, usize, Vec<u8>)> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let at = find_bytes(body, open.as_bytes(), 0)?;
    let list_start = at + open.len();
    let list_end = find_bytes(body, close.as_bytes(), list_start)?;
    let text = std::str::from_utf8(&body[list_start..list_end]).ok()?;

    let mut off = 0usize;
    for (i, tok) in text.split_whitespace().enumerate() {
        let rel = text[off..].find(tok)? + off;
        if i == index {
            return Some((list_start + rel, tok.len(), new.to_string().into_bytes()));
        }
        off = rel + tok.len();
    }
    None
}

/// Swap the `id="…"` attribute value of an element.
pub(crate) fn id_edit(element: &[u8], old: Id, new: Id) -> Option<(usize, usize, Vec<u8>)> {
    let needle = format!("id=\"{old}\"");
    let at = find_bytes(element, needle.as_bytes(), 0)?;
    Some((at, needle.len(), format!("id=\"{new}\"").into_bytes()))
}

impl GpifDocument {
    /// Change a note's fret, updating every coupled property.
    ///
    /// [`Scope::Object`] mutates the shared `<Note>` element: every position that
    /// references it changes together, which is what `stage3b-fret14.gp` shows
    /// Guitar Pro doing, and creates no new elements.
    ///
    /// [`Scope::Position`] changes only this position. Shared objects are cloned
    /// first and only this position's references are re-pointed, which is exactly
    /// what `demo-edit.gp` shows Guitar Pro doing (`<Beat>` and `<Note>` pools
    /// both +1, one position changed).
    pub fn set_note_fret(
        &self,
        xml: &[u8],
        pos: &Position,
        fret: i64,
        scope: Scope,
    ) -> Result<(Vec<u8>, EditScopeReport)> {
        let located = self.locate(pos)?;
        match scope {
            Scope::Object => self.edit_note_in_place(xml, &located, fret),
            Scope::Position => self.edit_note_copy_on_write(xml, &located, fret),
        }
    }

    /// Edit the shared object. Every reference to it changes.
    fn edit_note_in_place(
        &self,
        xml: &[u8],
        located: &Located,
        fret: i64,
    ) -> Result<(Vec<u8>, EditScopeReport)> {
        let (note_s, note_e) = note_element_span(xml, located.note_id)?;
        let (relative, changed) = note_property_splices(&xml[note_s..note_e], fret)?;
        let splices = relative
            .into_iter()
            .map(|s| Splice { at: note_s + s.at, ..s })
            .collect();
        let out = self.verify(xml, splices, None, None)?;
        Ok((
            out,
            EditScopeReport {
                located: located.clone(),
                scope: Scope::Object,
                cloned_note: None,
                cloned_beat: None,
                properties_changed: changed,
            },
        ))
    }

    /// Change only the position at `located`, cloning whatever it shares.
    ///
    /// Measured against `demo-edit.gp`, where Guitar Pro did exactly this: the
    /// target note was reachable from 96 positions and its beat from 48, yet only
    /// one position changed, because a new `<Beat>` and a new `<Note>` were
    /// created and only this position's references were re-pointed.
    fn edit_note_copy_on_write(
        &self,
        xml: &[u8],
        located: &Located,
        fret: i64,
    ) -> Result<(Vec<u8>, EditScopeReport)> {
        let (note_s, note_e) = note_element_span(xml, located.note_id)?;
        let note_bytes = &xml[note_s..note_e];
        let (relative, changed) = note_property_splices(note_bytes, fret)?;

        let clone_note = located.note_sharers > 1;
        let clone_beat = located.beat_sharers > 1;

        // A beat cannot be shared while one of its notes is not: every sharer of
        // the beat sees the whole note list. If this ever trips, the share
        // counting is wrong and the clone logic below would be unsound.
        if clone_beat && !clone_note {
            bail!(
                "internal inconsistency: the beat is shared by {} position(s) but its note by \
                 only {}; a shared beat shares its whole note list",
                located.beat_sharers,
                located.note_sharers
            );
        }

        let new_note_id = if clone_note { Some(self.next_note_id()) } else { None };
        let new_beat_id = if clone_beat { Some(self.next_beat_id()) } else { None };
        let mut splices: Vec<Splice> = Vec::new();

        // ---- the note ---------------------------------------------------------
        match new_note_id {
            Some(new_id) => {
                // Clone: take the element's own bytes, give it a new id, and apply
                // the property changes to the copy rather than the original.
                let mut rel: Vec<Splice> = relative
                    .iter()
                    .map(|s| Splice { at: s.at, len: s.len, with: s.with.clone() })
                    .collect();
                let (ia, il, iw) = id_edit(note_bytes, located.note_id, new_id)
                    .context("the note element has no id attribute")?;
                rel.push(Splice { at: ia, len: il, with: iw });
                let new_element = apply_splices(note_bytes, rel)?;
                // Children sit one per line, so a leading newline keeps the shape.
                let at = container_insert_point(xml, "Notes", "Note")?;
                splices.push(Splice {
                    at,
                    len: 0,
                    with: [b"\n".as_slice(), new_element.as_slice()].concat(),
                });
            }
            None => {
                // Not shared with anyone: edit it where it stands.
                for s in relative {
                    splices.push(Splice { at: note_s + s.at, ..s });
                }
            }
        }

        // ---- the beat ---------------------------------------------------------
        match new_beat_id {
            Some(new_id) => {
                let (bs, be) = beat_element_span(xml, located.beat_id)?;
                let beat_bytes = &xml[bs..be];
                let mut rel: Vec<Splice> = Vec::new();
                let (ia, il, iw) = id_edit(beat_bytes, located.beat_id, new_id)
                    .context("the beat element has no id attribute")?;
                rel.push(Splice { at: ia, len: il, with: iw });
                if let Some(nid) = new_note_id {
                    let (ta, tl, tw) = token_edit(beat_bytes, "Notes", located.note_index, nid)
                        .context("cannot find the note slot in the beat's <Notes> list")?;
                    rel.push(Splice { at: ta, len: tl, with: tw });
                }
                let new_element = apply_splices(beat_bytes, rel)?;
                let at = container_insert_point(xml, "Beats", "Beat")?;
                splices.push(Splice {
                    at,
                    len: 0,
                    with: [b"\n".as_slice(), new_element.as_slice()].concat(),
                });

                // Point this voice at the clone. The original beat keeps its own
                // references, so every other position is untouched.
                let (vs, ve) = voice_element_span(xml, located.voice_id)?;
                let (ta, tl, tw) = token_edit(&xml[vs..ve], "Beats", located.beat_index, new_id)
                    .context("cannot find the beat slot in the voice's <Beats> list")?;
                splices.push(Splice { at: vs + ta, len: tl, with: tw });
            }
            None => {
                if let Some(nid) = new_note_id {
                    // The beat is private but the note is shared, so only this
                    // beat's note slot needs re-pointing.
                    let (bs, be) = beat_element_span(xml, located.beat_id)?;
                    let (ta, tl, tw) = token_edit(&xml[bs..be], "Notes", located.note_index, nid)
                        .context("cannot find the note slot in the beat's <Notes> list")?;
                    splices.push(Splice { at: bs + ta, len: tl, with: tw });
                }
            }
        }

        let out = self.verify(
            xml,
            splices,
            Some(self.notes.len() + usize::from(clone_note)),
            Some(self.beats.len() + usize::from(clone_beat)),
        )?;
        Ok((
            out,
            EditScopeReport {
                located: located.clone(),
                scope: Scope::Position,
                cloned_note: new_note_id,
                cloned_beat: new_beat_id,
                properties_changed: changed,
            },
        ))
    }

    /// An id no existing note uses. Guitar Pro renumbers ids on save anyway, so
    /// any unused id is legal; `max + 1` keeps the document self-consistent.
    pub fn next_note_id(&self) -> Id {
        self.notes.keys().max().copied().unwrap_or(-1) + 1
    }

    pub fn next_beat_id(&self) -> Id {
        self.beats.keys().max().copied().unwrap_or(-1) + 1
    }

    /// Apply splices, then prove the result is still a well-formed document with
    /// the expected element pools.
    ///
    /// Cheap and decisive: a splice that lands in the wrong place usually still
    /// produces parseable bytes *somewhere*, so the pool counts are what catch it.
    /// This guard is not hypothetical — it caught a missing offset that was
    /// quietly rewriting `</Tracks>` into `</TracAs>`.
    fn verify(
        &self,
        xml: &[u8],
        splices: Vec<Splice>,
        expect_notes: Option<usize>,
        expect_beats: Option<usize>,
    ) -> Result<Vec<u8>> {
        let out = apply_splices(xml, splices)?;
        let reparsed = GpifDocument::parse(&out)
            .context("the edited document no longer parses; a splice landed in the wrong place")?;
        let want_notes = expect_notes.unwrap_or(self.notes.len());
        let want_beats = expect_beats.unwrap_or(self.beats.len());
        if reparsed.notes.len() != want_notes || reparsed.beats.len() != want_beats {
            bail!(
                "the edited document has {} note(s) and {} beat(s), expected {want_notes} and \
                 {want_beats}; a splice landed in the wrong place",
                reparsed.notes.len(),
                reparsed.beats.len()
            );
        }
        Ok(out)
    }
}

/// Byte span of the `<Voice id="N">` element in a document.
fn voice_element_span(xml: &[u8], voice_id: Id) -> Result<(usize, usize)> {
    let anchor = format!("<Voice id=\"{voice_id}\">");
    let at = find_bytes(xml, anchor.as_bytes(), 0)
        .with_context(|| format!("cannot find the literal {anchor} in the document"))?;
    element_span(xml, at, "Voice")
        .with_context(|| format!("<Voice id=\"{voice_id}\"> is not closed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn element_span_handles_nesting_and_self_closing_tags() {
        //           0123456789012345
        let raw = b"<A><B/><B>x</B></A>";
        assert_eq!(element_span(raw, 0, "A"), Some((0, raw.len())));
        assert_eq!(element_span(raw, 3, "B"), Some((3, 7)), "self-closing");
        assert_eq!(element_span(raw, 7, "B"), Some((7, 15)));
    }

    #[test]
    fn element_span_requires_the_whole_tag_name_to_match() {
        // "<Bar" must not be found when asking for "<B".
        assert!(element_span(b"<Bar id=\"1\"></Bar>", 0, "B").is_none());
    }

    #[test]
    fn element_span_rejects_a_mismatched_open() {
        assert!(element_span(b"<A></A>", 0, "B").is_none());
    }

    #[test]
    fn splices_apply_highest_first_without_corrupting_offsets() {
        // two edits in one string; the second must not invalidate the first
        let raw = b"0123456789";
        let out = apply_splices(
            raw,
            vec![
                Splice { at: 1, len: 2, with: b"XX".to_vec() },   // "12" -> "XX"
                Splice { at: 7, len: 1, with: b"YYY".to_vec() },  // "7" -> "YYY"
            ],
        )
        .unwrap();
        assert_eq!(out, b"0XX3456YYY89");
    }

    #[test]
    fn overlapping_splices_are_refused() {
        let err = apply_splices(
            b"0123456789",
            vec![
                Splice { at: 2, len: 4, with: b"".to_vec() },
                Splice { at: 1, len: 3, with: b"".to_vec() },
            ],
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("overlapping"), "got: {err}");
    }

    #[test]
    fn text_edit_finds_the_first_child() {
        let body = b"<Property name=\"Fret\">\n<Fret>14</Fret>\n</Property>";
        let (at, len, new) = text_edit(body, "Fret", "17").unwrap();
        assert_eq!(&body[at..at + len], b"14");
        assert_eq!(new, b"17");
    }

    /// The object-level edit must move all four coupled properties together.
    /// Expectations come from GP8's own output (`stage3b-fret14.gp`): fret 14->17
    /// with midi 78->81 and the pitches F#6->A6 / F#7->A7.
    #[test]
    fn object_scope_updates_every_coupled_property() {
        let xml = concat!(
            "<GPIF><Score><Title><![CDATA[x]]></Title></Score>",
            "<MasterBars><MasterBar><Bars>0</Bars></MasterBar></MasterBars>",
            "<Tracks><Track id=\"0\"><Staves><Staff /></Staves></Track></Tracks>",
            "<Bars><Bar id=\"0\"><Clef>G2</Clef><Voices>0 -1 -1 -1</Voices></Bar></Bars>",
            "<Voices><Voice id=\"0\"><Beats>0</Beats></Voice></Voices>",
            "<Beats><Beat id=\"0\"><Notes>0</Notes></Beat></Beats>",
            "<Notes><Note id=\"0\"><Properties>",
            "<Property name=\"Fret\">\n<Fret>14</Fret>\n</Property>",
            "<Property name=\"Midi\">\n<Number>78</Number>\n</Property>",
            "<Property name=\"ConcertPitch\">\n<Pitch><Step>F</Step>",
            "<Accidental>#</Accidental><Octave>6</Octave></Pitch></Property>",
            "<Property name=\"TransposedPitch\">\n<Pitch><Step>F</Step>",
            "<Accidental>#</Accidental><Octave>7</Octave></Pitch></Property>",
            "</Properties></Note></Notes></GPIF>"
        );
        let doc = GpifDocument::parse(xml.as_bytes()).unwrap();
        let pos = Position::default();
        let located = doc.locate(&pos).unwrap();
        assert_eq!(located.note_id, 0);

        let (out, report) = doc.set_note_fret(xml.as_bytes(), &pos, 17, Scope::Object).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("<Fret>17</Fret>"), "{text}");
        assert!(text.contains("<Number>81</Number>"), "{text}");
        assert!(text.contains("<Step>A</Step>"), "{text}");
        assert!(text.contains("<Octave>6</Octave>"), "{text}");
        assert!(text.contains("<Octave>7</Octave>"), "{text}");
        assert_eq!(report.properties_changed.len(), 4, "{:?}", report.properties_changed);
        assert_eq!(report.cloned_note, None);
    }

    #[test]
    fn pitch_arithmetic_matches_the_measured_ground_truth() {
        // stage3b-fret14.gp: fret 14 -> 17 moved ConcertPitch F#6 -> A6 and
        // TransposedPitch F#7 -> A7, i.e. +3 semitones.
        let concert = Pitch { step: "F", accidental: "#", octave: 6 };
        assert_eq!(concert.absolute(), 78, "F#6 must be midi 78");
        let moved = concert.transpose(3);
        assert_eq!(moved, Pitch { step: "A", accidental: "", octave: 6 });

        let transposed = Pitch { step: "F", accidental: "#", octave: 7 };
        assert_eq!(transposed.transpose(3), Pitch { step: "A", accidental: "", octave: 7 });
    }

    #[test]
    fn transposing_down_crosses_octaves_correctly() {
        let c4 = Pitch { step: "C", accidental: "", octave: 4 };
        assert_eq!(c4.absolute(), 48);
        assert_eq!(c4.transpose(-1), Pitch { step: "B", accidental: "", octave: 3 });
        assert_eq!(c4.transpose(-12), Pitch { step: "C", accidental: "", octave: 3 });
    }

    #[test]
    fn negative_octaves_are_handled() {
        // The drum track's pitches live at octave -1.
        let c = Pitch { step: "C", accidental: "", octave: -1 };
        assert_eq!(c.absolute(), -12);
        assert_eq!(c.transpose(1), Pitch { step: "C", accidental: "#", octave: -1 });
    }

    #[test]
    fn spelling_follows_the_original_accidental_style() {
        let flat_style = Pitch { step: "B", accidental: "b", octave: 5 };
        // Bb5 = 70; +2 = 72 = C6, spelled naturally in both styles.
        assert_eq!(flat_style.transpose(2).step, "C");
        // +3 = 73; sharp style says C#, flat style says Db.
        let sharp_style = Pitch { step: "B", accidental: "", octave: 5 };
        assert_eq!(sharp_style.transpose(4).step, "D");
        assert_eq!(sharp_style.transpose(4).accidental, "#");
        assert_eq!(Pitch { step: "A", accidental: "", octave: 5 }.transpose(1).accidental, "#");
    }

    #[test]
    fn parses_the_literal_form_guitar_pro_writes() {
        let body = b"<Pitch><Step>C</Step><Accidental></Accidental><Octave>-1</Octave></Pitch>";
        assert_eq!(
            Pitch::parse(body),
            Some(Pitch { step: "C", accidental: "", octave: -1 })
        );
    }
}
