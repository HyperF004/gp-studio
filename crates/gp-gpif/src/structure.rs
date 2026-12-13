//! Structural editing: insert and remove master bars, beats and tracks.
//!
//! Position edits (edit.rs) touch one object. Structural edits touch the whole
//! reference graph at once, because GPIF addresses everything by shared id:
//!
//! MasterBar/Bars  ->  Bar/Voices  ->  Voice/Beats  ->  Beat/Notes
//!
//! Removing a master bar means removing its element *and*, in the same pass,
//! every object that only it could reach - otherwise a later save leaves orphaned
//! bars in the file, and an orphan is not cosmetic: it is a bar that no longer
//! belongs to any staff. Inserting means creating the new object *and* extending
//! every list that has to mention it (a MasterBar is one bar id per staff).
//!
//! Three invariants are checked after every operation instead of being assumed:
//!
//! 1. no object is unreachable (nothing left behind, nothing deleted that is
//!    still referenced),
//! 2. every MasterBar bar list is exactly as wide as the score has staves,
//! 3. no dangling reference, and no duplicate id hiding behind the id-keyed maps.
//!
//! ## What Guitar Pro does, and what of it is reproduced here
//!
//! Measured on out/poc/fresh-15.gp (GP8 removed one master bar and saved), by
//! comparing every surviving *position* against the source with a field-complete
//! content key (see tools/pool_redivide.py, mode "positions"): 35 of the 1774
//! surviving beats changed content, and nothing else in the document moved:
//!
//!   * 34 positions: TransposedPitchStemOrientation Upward|Downward -> Undefined.
//!     That is a rendering field, and the *whole* score is reset, not just the
//!     neighbourhood of the edit (13 of 124 objects carried a value, 0 do after).
//!   * 1 position: the note that starts a tie into the removed bar lost its Tie.
//!     Guitar Pro split that shared beat instead of clearing the flag everywhere,
//!     which is why its note pool grows by one.
//!
//! Both are reproduced here (migrate.rs), so the content of our output matches
//! Guitar Pro's exactly, field for field.
//!
//! What is *not* reproduced is Guitar Pro's object **partition**. Its pool is not
//! a function of the content: in the very same file, beats 10 and 16 of
//! samples/Божевілля двох.gp carry identical content *and* the same note id and
//! are still two objects, and the notes 5/10/27/32 are byte-identical after
//! stripping their ids. A writer that interned by content could not produce that,
//! so the pool is an artefact of the editing history (loader-preserved sharing
//! plus copy-on-write), and the two extra merges Guitar Pro performs here are its
//! own re-creation path, not a rule the file states. The gate is therefore:
//!
//!   * the field-complete content of every surviving position must match exactly,
//!   * the *set* of distinct contents must match exactly,
//!   * the note pool must match exactly,
//!   * the beat pool is held to reachability plus the measured, explained
//!     difference, and a dedicated test asserts that no content-driven writer can
//!     match it (which is why equality is not a target).

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{anyhow, bail, Context, Result};

use crate::edit::{element_span, find_bytes, id_edit, token_edit};
use crate::fingerprint;
use crate::migrate;
use crate::model::{GpifDocument, Id};
use crate::span::{self, DocSpans, Span};

// ---------------------------------------------------------------------------
// addresses and reports
// ---------------------------------------------------------------------------

/// One beat, addressed the way the model walks the graph.
///
/// Ids are deliberately absent: Guitar Pro renumbers them on every save, so an
/// address that survives a round trip has to be positional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BeatPos {
    pub track: usize,
    pub master_bar: usize,
    pub staff: usize,
    pub voice_slot: usize,
    /// Insert before this beat; for a removal, the beat to remove.
    pub beat: usize,
}

impl Default for BeatPos {
    fn default() -> Self {
        Self { track: 0, master_bar: 0, staff: 0, voice_slot: 0, beat: 0 }
    }
}

/// The five `createTrack` parameters that are neither the index nor the prototype.
///
/// Named after Guitar Pro's slots rather than after the agent's `a..e` so the two
/// cannot be confused: slot 4 is `arg3`, slots 5..7 are `b1`/`b2`/`b3` and slot 8 is
/// `arg7` (analysis/agent/api-spec.md §2.1.1). `b2` is the agent's `c`, the one that
/// is refused. See [`GpifDocument::create_track`] for the measured effect of each.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CreateTrackArgs {
    pub arg3: u32,
    pub b1: bool,
    pub b2: bool,
    pub b3: bool,
    pub arg7: u32,
}

/// Element pools: the counts in the XML.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pool {
    pub master_bars: usize,
    pub tracks: usize,
    pub bars: usize,
    pub voices: usize,
    pub beats: usize,
    pub notes: usize,
}

/// Expanded counts: the same objects after dereferencing shared ids, which is
/// what a running Guitar Pro walks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Census {
    pub bars: usize,
    pub voices: usize,
    pub beats: usize,
    pub notes: usize,
}

/// Ids that the operation removed because nothing could reach them any more.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Collected {
    pub bars: Vec<Id>,
    pub voices: Vec<Id>,
    pub beats: Vec<Id>,
    pub notes: Vec<Id>,
}

impl Collected {
    pub fn is_empty(&self) -> bool {
        self.bars.is_empty()
            && self.voices.is_empty()
            && self.beats.is_empty()
            && self.notes.is_empty()
    }

    pub fn total(&self) -> usize {
        self.bars.len() + self.voices.len() + self.beats.len() + self.notes.len()
    }
}

/// What one structural edit did, for reporting and for assertions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructureReport {
    pub op: &'static str,
    pub pool_before: Pool,
    pub pool_after: Pool,
    pub census_before: Census,
    pub census_after: Census,
    pub new_bar_ids: Vec<Id>,
    pub new_beat_id: Option<Id>,
    pub new_voice_id: Option<Id>,
    pub new_track_id: Option<Id>,
    pub collected: Collected,
    pub bytes_before: usize,
    pub bytes_after: usize,
    /// Automation entries that moved or lost their bar.
    pub automations: migrate::AutomationReport,
    /// Ties that pointed into a removed bar.
    pub ties: TieReport,
    /// Cached stem orientations that were cleared.
    pub stems: migrate::StemReport,
}

/// What the tie migration did on a bar removal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TieReport {
    /// Ties whose source note was found in the bar before the removed one.
    pub dangling: usize,
    /// Copies made because the source object was shared (Guitar Pro splits too).
    pub beats_cloned: usize,
    pub notes_cloned: usize,
}

impl TieReport {
    pub fn summary(&self) -> String {
        if self.dangling == 0 {
            return "no tie pointed into the removed bar".to_string();
        }
        format!(
            "{} dangling tie(s) dropped ({} beat + {} note clone(s) so the other \
             positions keep theirs)",
            self.dangling, self.beats_cloned, self.notes_cloned
        )
    }
}

impl StructureReport {
    /// One-line summary for the CLI and for test output.
    pub fn summary(&self) -> String {
        let mut text = format!(
            "{}: master bars {}->{}, bars {}->{}, voices {}->{}, beats {}->{}, notes {}->{}; \
             instances bar {}, beat {}->{}, note {}->{}",
            self.op,
            self.pool_before.master_bars,
            self.pool_after.master_bars,
            self.pool_before.bars,
            self.pool_after.bars,
            self.pool_before.voices,
            self.pool_after.voices,
            self.pool_before.beats,
            self.pool_after.beats,
            self.pool_before.notes,
            self.pool_after.notes,
            self.census_after.bars,
            self.census_before.beats,
            self.census_after.beats,
            self.census_before.notes,
            self.census_after.notes,
        );
        if let Some(id) = self.new_beat_id {
            text.push_str(&format!(" new beat {id}"));
        }
        if let Some(id) = self.new_voice_id {
            text.push_str(&format!(" new voice {id}"));
        }
        if let Some(id) = self.new_track_id {
            text.push_str(&format!(" new track {id}"));
        }
        if !self.collected.is_empty() {
            text.push_str(&format!(
                " collected {} bar, {} voice, {} beat, {} note",
                self.collected.bars.len(),
                self.collected.voices.len(),
                self.collected.beats.len(),
                self.collected.notes.len()
            ));
        }
        text
    }
}

// ---------------------------------------------------------------------------
// the edit plan
// ---------------------------------------------------------------------------

/// The document as the operation intends it to look, before any byte is touched.
///
/// Reachability is computed from this rather than from the spliced bytes, so the
/// set of objects to delete is decided by the graph, not by whatever survives a
/// half-applied edit.
#[derive(Debug, Clone, Default)]
struct Plan {
    /// Bar ids of each master bar, in master bar order.
    grid: Vec<Vec<Id>>,
    /// Replacement voice slots, only for bars the operation repoints.
    bar_voices: BTreeMap<Id, Vec<Id>>,
    /// Replacement beat lists, only for voices the operation changes.
    voice_beats: BTreeMap<Id, Vec<Id>>,
    /// Note counts of beats this operation creates, which the document being
    /// edited does not know about yet (so the census cannot look them up).
    new_beat_notes: BTreeMap<Id, usize>,
}

impl Plan {
    fn of(doc: &GpifDocument) -> Self {
        Plan {
            grid: doc.master_bars.iter().map(|mb| mb.bar_ids.clone()).collect(),
            bar_voices: BTreeMap::new(),
            voice_beats: BTreeMap::new(),
            new_beat_notes: BTreeMap::new(),
        }
    }

    fn beats_of<'a>(&'a self, doc: &'a GpifDocument, voice_id: Id) -> &'a [Id] {
        if let Some(list) = self.voice_beats.get(&voice_id) {
            return list;
        }
        doc.voice(voice_id).map(|v| v.beat_ids.as_slice()).unwrap_or(&[])
    }

    /// Voice slots of a bar, accounting for a slot this operation repoints.
    fn voices_of<'a>(&'a self, doc: &'a GpifDocument, bar_id: Id) -> &'a [Id] {
        if let Some(list) = self.bar_voices.get(&bar_id) {
            return list;
        }
        doc.bar(bar_id).map(|b| b.voice_ids.as_slice()).unwrap_or(&[])
    }
}

#[derive(Debug, Clone, Default)]
struct Reach {
    bars: BTreeSet<Id>,
    voices: BTreeSet<Id>,
    beats: BTreeSet<Id>,
    notes: BTreeSet<Id>,
}

/// One mutation of the document bytes.
///
/// Inserts at the same offset are merged in push order, so a caller can emit
/// "insert this bar, then that one" and get them in that order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Edit {
    Replace { at: usize, len: usize, with: Vec<u8> },
    Insert { at: usize, with: Vec<u8> },
}

// ---------------------------------------------------------------------------
// the operations
// ---------------------------------------------------------------------------

impl GpifDocument {
    /// Insert an empty master bar at position index (0..=master bar count).
    ///
    /// One new Bar per staff is created, with every voice slot empty, which is the
    /// shape Guitar Pro gives a bar with nothing in it (measured: bars 281..284 of
    /// samples/Божевілля двох.gp are a Clef plus -1 -1 -1 -1 and carry no voice at
    /// all).
    ///
    /// Two measured differences from Guitar Pro's `createBars`, both of them pool-only
    /// (content is identical, see out/w1/w1-A-20261204-223927-out.gp):
    /// Guitar Pro splits the objects around the insertion point (`<Beat>` +2,
    /// `<Note>` +1, `beatRefs`/`noteRefs` unchanged), and this writer does not, since
    /// the pool is editing history rather than a rule (see the module docs); and Guitar
    /// Pro's cache handling is reproduced by doing nothing at all, because an insertion
    /// does **not** clear `<TransposedPitchStemOrientation>` (9 Upward + 4 Downward
    /// before and after).
    pub fn insert_bar(&self, xml: &[u8], index: usize) -> Result<(Vec<u8>, StructureReport)> {
        let spans = span::index(xml).context("indexing the document for a bar insert")?;
        check_automation_bar_index_mirror(xml)?;
        let count = self.master_bars.len();
        if index > count {
            bail!("cannot insert master bar {index}: the score has {count}");
        }

        let staves = self.total_staves();
        let next_bar = self.next_bar_id();
        let mut plan = Plan::of(self);
        let mut new_bar_ids = Vec::with_capacity(staves);
        let mut bar_elements = Vec::with_capacity(staves);

        // The bar that will follow the new one lends its clef per staff; when the
        // new bar is appended, the last existing master bar does.
        let source = if count == 0 { None } else { Some(index.min(count - 1)) };
        for staff in 0..staves {
            let id = next_bar + staff as Id;
            let clef = source
                .and_then(|mb| self.clef_at(&plan.grid, mb, staff))
                .or_else(|| {
                    count
                        .checked_sub(1)
                        .and_then(|mb| self.clef_at(&plan.grid, mb, staff))
                });
            bar_elements.push(bar_element(id, clef.as_deref()));
            new_bar_ids.push(id);
        }
        plan.grid.insert(index, new_bar_ids.clone());

        let mut edits = Vec::new();
        edits.push(self.insert_master_bar(xml, &spans, index, &new_bar_ids)?);
        edits.push(append_children(xml, &spans, "Bars", &bar_elements)?);

        // A new master bar in front of them pushes every later automation one bar
        // down the grid; entries before the insertion point keep their index.
        let at = index as i32;
        let automations =
            migrate::automation_edits(xml, &|b| Some(if b >= at { b + 1 } else { b }), &mut edits)?;

        let expected = self.census_of(&plan);
        let out = self.finish(xml, edits, &plan, expected, "insert_bar")?;
        let mut report = self.report(
            "insert_bar",
            &out,
            xml,
            &plan,
            new_bar_ids,
            None,
            None,
            None,
            Collected::default(),
        );
        report.automations = automations;
        Ok((out, report))
    }

    /// Remove master bar index, with every object only it could reach.
    pub fn remove_bar(&self, xml: &[u8], index: usize) -> Result<(Vec<u8>, StructureReport)> {
        let spans = span::index(xml).context("indexing the document for a bar removal")?;
        check_automation_bar_index_mirror(xml)?;
        let count = self.master_bars.len();
        if index >= count {
            bail!("cannot remove master bar {index}: the score has {count}");
        }
        let mut plan = Plan::of(self);
        let mut edits = Vec::new();

        // Ties are resolved *before* the bar list changes: the question is which
        // surviving note used to point into the bar that is about to disappear.
        let ties = self.drop_ties_into_removed_bar(xml, &spans, index, &mut plan, &mut edits)?;

        plan.grid.remove(index);

        let span = spans
            .child("MasterBars", index)
            .with_context(|| format!("no <MasterBar> at position {index}"))?;
        edits.push(delete_span(xml, span));

        // Every surviving beat loses its cached stem orientation, as Guitar Pro's
        // own remove-bar save does (34 positions, 13 objects, measured).
        let reach = self.reach(&plan);
        let stems = migrate::stem_reset_edits(xml, &spans, &reach.beats, &mut edits)?;

        // Automation entries address a bar by index, so the ones past the removed
        // bar move down one and the ones pointing at it have nowhere to point.
        let at = index as i32;
        let automations = migrate::automation_edits(
            xml,
            &|b| match b.cmp(&at) {
                std::cmp::Ordering::Less => Some(b),
                std::cmp::Ordering::Equal => None,
                std::cmp::Ordering::Greater => Some(b - 1),
            },
            &mut edits,
        )?;

        let collected = self.collect_orphans(xml, &spans, &plan, &mut edits)?;

        let expected = self.census_of(&plan);
        let out = self.finish(xml, edits, &plan, expected, "remove_bar")?;
        let mut report = self.report(
            "remove_bar",
            &out,
            xml,
            &plan,
            Vec::new(),
            None,
            None,
            None,
            collected,
        );
        report.ties = ties;
        report.stems = stems;
        report.automations = automations;
        Ok((out, report))
    }

    /// Insert an empty beat before pos.beat (== beat count appends).
    ///
    /// The new beat is a rest: the template beat's attributes are kept (dynamic,
    /// stem orientation, pickup properties) but its note list is dropped and its
    /// rhythm is repointed at a quarter. That is what Guitar Pro's createBeat
    /// produces - out/poc/fresh-16.gp has "Quarter, no notes" at the inserted
    /// position, and nothing else in the score moved.
    pub fn insert_beat(&self, xml: &[u8], pos: &BeatPos) -> Result<(Vec<u8>, StructureReport)> {
        let spans = span::index(xml).context("indexing the document for a beat insert")?;
        let (voice_id, beat_ids) = self.resolve_voice(pos)?;
        if pos.beat > beat_ids.len() {
            bail!(
                "cannot insert beat {} into a voice of {} beat(s)",
                pos.beat,
                beat_ids.len()
            );
        }

        let new_beat_id = self.next_beat_id();
        let template = self.beat_template(&spans, voice_id, pos.beat)?;
        let new_beat = self.build_rest_beat(xml, template, new_beat_id)?;

        let mut plan = Plan::of(self);
        let mut list = beat_ids.clone();
        list.insert(pos.beat, new_beat_id);
        plan.voice_beats.insert(voice_id, list);

        let mut edits = Vec::new();
        edits.push(append_children(xml, &spans, "Beats", &[new_beat])?);
        let new_voice_id =
            self.point_voice_at(xml, &spans, pos, voice_id, &mut plan, &mut edits)?;

        let expected = self.census_of(&plan);
        let out = self.finish(xml, edits, &plan, expected, "insert_beat")?;
        let report = self.report(
            "insert_beat",
            &out,
            xml,
            &plan,
            Vec::new(),
            Some(new_beat_id),
            new_voice_id,
            None,
            Collected::default(),
        );
        Ok((out, report))
    }

    /// Remove one beat from a voice, with every object only it could reach.
    ///
    /// A voice that loses its **last** beat is not left behind as an empty voice:
    /// Guitar Pro points the bar's slot at nothing (`-1`) and drops the `<Voice>`
    /// element, because nothing references it any more. Measured on 8.1.1.17 for
    /// `removeBeatRange(track 1, bar 2, voice 0, beat 0, count 8)` - the whole voice:
    /// the bar went `<Voices>4 -1 -1 -1</Voices>` -> `<-1 -1 -1 -1>`, the `<Voice>`
    /// pool 278 -> 277, and `<Beat>`/`<Note>` elements stayed at 124/75 because those
    /// objects are still played by other positions (analysis/notes/gp-w1w2.md §2.4).
    pub fn remove_beat(&self, xml: &[u8], pos: &BeatPos) -> Result<(Vec<u8>, StructureReport)> {
        let spans = span::index(xml).context("indexing the document for a beat removal")?;
        let (voice_id, beat_ids) = self.resolve_voice(pos)?;
        if pos.beat >= beat_ids.len() {
            bail!(
                "cannot remove beat {} from a voice of {} beat(s)",
                pos.beat,
                beat_ids.len()
            );
        }

        let mut plan = Plan::of(self);
        let mut list = beat_ids.clone();
        list.remove(pos.beat);
        // An empty beat list is not planned as "this voice plays nothing": the slot is
        // about to point at nothing, and planning the empty list for a *shared* voice
        // would silently empty the other bars that still reference it.
        let emptied = list.is_empty();
        if !emptied {
            plan.voice_beats.insert(voice_id, list);
        }

        let mut edits = Vec::new();
        let new_voice_id = if emptied {
            self.clear_voice_slot(xml, &spans, pos, &mut plan, &mut edits)?
        } else {
            self.point_voice_at(xml, &spans, pos, voice_id, &mut plan, &mut edits)?
        };
        let collected = self.collect_orphans(xml, &spans, &plan, &mut edits)?;

        let expected = self.census_of(&plan);
        let out = self.finish(xml, edits, &plan, expected, "remove_beat")?;
        let report = self.report(
            "remove_beat",
            &out,
            xml,
            &plan,
            Vec::new(),
            None,
            new_voice_id,
            None,
            collected,
        );
        Ok((out, report))
    }

    // -- range operations ---------------------------------------------------
    //
    // A range operation is *defined* as "the single operations, applied one after
    // another": remove_bar_range(xml, start, count) must produce the bytes that
    //   let mut cur = xml; for _ in 0..count { cur = remove_bar(&cur, start).0 }
    // produces. Everything that makes a single call what it is - id allocation from
    // max+1, copy-on-write cloning of shared voices, pool collection, the tie
    // cleanup, the stem reset, the automation remap - then applies once per bar,
    // exactly as it does for a user clicking remove count times.
    //
    // The implementation is therefore a loop and not a single planned pass, and that
    // is the point rather than a shortcut: a single pass would have to reproduce, in
    // one edit set, the id allocation of N passes (each pass re-reads the ids the
    // previous one wrote) and the pool compression that only the *later* passes can
    // see. The two-step test in tests/structure_range.rs asserts the equality byte
    // for byte, so the loop cannot drift from the single operation without a failure.

    /// Remove `count` master bars starting at `start`.
    ///
    /// Equivalent, byte for byte, to `count` successive [`Self::remove_bar`] calls
    /// on `start` (each on the output of the previous one), which is the semantic
    /// the control layer gives `removeBarRange(from, count)`
    /// (analysis/notes/control-surface-2.md §3.3: `removeBarRange(3,4)` on a
    /// 95-bar score leaves 91 bars and a fingerprint equal to the baseline once the
    /// same bars are put back).
    ///
    /// count 0 is refused rather than silently returning the input: Guitar Pro's
    /// own range calls reject `count 0` (BAD_REQUEST, control-surface-2 §6.1), and a
    /// no-op that reports "removed 0" is the kind of success that hides a caller
    /// bug.
    pub fn remove_bar_range(
        &self,
        xml: &[u8],
        start: usize,
        count: usize,
    ) -> Result<(Vec<u8>, StructureReport)> {
        let total = self.master_bars.len();
        if count == 0 {
            bail!("remove_bar_range: count 0 is not a removal; the score has {total} master bar(s)");
        }
        if start >= total {
            bail!("cannot remove master bar {start}: the score has {total}");
        }
        if count > total - start {
            bail!(
                "cannot remove {count} master bar(s) from {start}: the score has {total}, so only \
                 {} can go",
                total - start
            );
        }
        self.repeat(xml, count, "remove_bar_range", |doc, cur| doc.remove_bar(cur, start))
    }

    /// Insert `count` empty master bars at `start`, in order (the first one ends up
    /// at `start`, the second at `start + 1`, ...).
    ///
    /// Equivalent, byte for byte, to `insert_bar(start + j)` for j in 0..count. The
    /// control layer's `createBars(at, count)` is the same operation
    /// (control-surface-2 §3.3: 95 -> 97 master bars and 285 -> 291 `<Bar>` elements
    /// for `createBars(3, 2)`, i.e. two bars on three staves, no beats).
    pub fn insert_bar_range(
        &self,
        xml: &[u8],
        start: usize,
        count: usize,
    ) -> Result<(Vec<u8>, StructureReport)> {
        let total = self.master_bars.len();
        if count == 0 {
            bail!("insert_bar_range: count 0 inserts nothing; the score has {total} master bar(s)");
        }
        if start > total {
            bail!("cannot insert master bar {start}: the score has {total}");
        }
        let mut cur = xml.to_vec();
        let mut passes = Vec::with_capacity(count);
        for j in 0..count {
            let doc = GpifDocument::parse(&cur)
                .context("insert_bar_range: re-parsing the document between passes")?;
            let (next, report) = doc.insert_bar(&cur, start + j)?;
            passes.push(report);
            cur = next;
        }
        Ok((cur, combined("insert_bar_range", xml.len(), &passes)))
    }

    /// Remove `count` beats starting at `pos.beat` from one voice.
    ///
    /// Equivalent, byte for byte, to `count` successive [`Self::remove_beat`] calls
    /// at the same position (each on the output of the previous one): the *same*
    /// position, not `pos.beat + j`, because every removal shortens the voice, so the
    /// next beat to go is the one that slid into `pos.beat`. That is what the control
    /// layer's `removeBeatRange(beat, count)` does - `beat` is the first beat that
    /// goes, `count` the number that go (control-surface-2 §4, settled with a fret
    /// marker: deleting at beat 0 removes the marked beat, deleting at beat 2 keeps
    /// it).
    ///
    /// Only the addressed voice loses beats. Its bar slot is the only one touched, and
    /// a voice shared with another position is cloned first exactly as a single
    /// removal would clone it.
    pub fn remove_beat_range(
        &self,
        xml: &[u8],
        pos: &BeatPos,
        count: usize,
    ) -> Result<(Vec<u8>, StructureReport)> {
        let (_, beat_ids) = self.resolve_voice(pos)?;
        if count == 0 {
            bail!(
                "remove_beat_range: count 0 is not a removal; the voice has {} beat(s)",
                beat_ids.len()
            );
        }
        if pos.beat >= beat_ids.len() {
            bail!(
                "cannot remove beat {} from a voice of {} beat(s)",
                pos.beat,
                beat_ids.len()
            );
        }
        if count > beat_ids.len() - pos.beat {
            bail!(
                "cannot remove {count} beat(s) from beat {}: the voice has {} beat(s), so only {} \
                 can go",
                pos.beat,
                beat_ids.len(),
                beat_ids.len() - pos.beat
            );
        }
        self.repeat(xml, count, "remove_beat_range", |doc, cur| doc.remove_beat(cur, pos))
    }

    /// Insert `count` quarter rests at `pos.beat`, in order (the first one ends up at
    /// `pos.beat`, the second at `pos.beat + 1`, ...).
    ///
    /// Equivalent, byte for byte, to `insert_beat(pos.beat + j)` for j in 0..count.
    /// Each new beat is what [`Self::insert_beat`] creates: a rest with the template's
    /// attributes and a Quarter rhythm.
    pub fn insert_beat_range(
        &self,
        xml: &[u8],
        pos: &BeatPos,
        count: usize,
    ) -> Result<(Vec<u8>, StructureReport)> {
        let (_, beat_ids) = self.resolve_voice(pos)?;
        if count == 0 {
            bail!(
                "insert_beat_range: count 0 inserts nothing; the voice has {} beat(s)",
                beat_ids.len()
            );
        }
        if pos.beat > beat_ids.len() {
            bail!(
                "cannot insert beat {} into a voice of {} beat(s)",
                pos.beat,
                beat_ids.len()
            );
        }
        let mut cur = xml.to_vec();
        let mut passes = Vec::with_capacity(count);
        for j in 0..count {
            let doc = GpifDocument::parse(&cur)
                .context("insert_beat_range: re-parsing the document between passes")?;
            let mut at = *pos;
            at.beat = pos.beat + j;
            let (next, report) = doc.insert_beat(&cur, &at)?;
            passes.push(report);
            cur = next;
        }
        Ok((cur, combined("insert_beat_range", xml.len(), &passes)))
    }

    /// [`Self::remove_beat_range`] with the address written out, for callers (the
    /// CLI) that do not build a [`BeatPos`] themselves.
    ///
    /// `staff` is carried into the address for symmetry with `--staff`; the model
    /// does not need it (a voice slot is inside a bar, and a bar is per staff), so it
    /// does not take part in the lookup. `slot` is the voice slot (0..3).
    #[allow(clippy::too_many_arguments)]
    pub fn remove_beat_range_at(
        &self,
        xml: &[u8],
        track: usize,
        master_bar: usize,
        beat: usize,
        count: usize,
        staff: usize,
        slot: usize,
    ) -> Result<(Vec<u8>, StructureReport)> {
        let pos = BeatPos { track, master_bar, staff, voice_slot: slot, beat };
        self.remove_beat_range(xml, &pos, count)
    }

    /// [`Self::insert_beat_range`] with the address written out.
    #[allow(clippy::too_many_arguments)]
    pub fn insert_beat_range_at(
        &self,
        xml: &[u8],
        track: usize,
        master_bar: usize,
        beat: usize,
        count: usize,
        staff: usize,
        slot: usize,
    ) -> Result<(Vec<u8>, StructureReport)> {
        let pos = BeatPos { track, master_bar, staff, voice_slot: slot, beat };
        self.insert_beat_range(xml, &pos, count)
    }

    /// Run one single operation `count` times, re-parsing between passes, and
    /// aggregate the reports into one.
    fn repeat(
        &self,
        xml: &[u8],
        count: usize,
        op: &'static str,
        step: impl Fn(&GpifDocument, &[u8]) -> Result<(Vec<u8>, StructureReport)>,
    ) -> Result<(Vec<u8>, StructureReport)> {
        let mut cur = xml.to_vec();
        let mut passes = Vec::with_capacity(count);
        for _ in 0..count {
            let doc = GpifDocument::parse(&cur)
                .with_context(|| format!("{op}: re-parsing the document between passes"))?;
            let (next, report) = step(&doc, &cur)?;
            passes.push(report);
            cur = next;
        }
        Ok((cur, combined(op, xml.len(), &passes)))
    }

    /// Append a track, as a copy of an existing one.
    ///
    /// template None is the plain "add track" command, and that is **track 0**:
    /// measured on Guitar Pro 8.1.1.17 (lead, 2026-12-04) - `createTrack` with no
    /// prototype in a 3-track score produced a new track whose serialized element is
    /// byte-identical to track 0's apart from its id (46428 bytes both, same
    /// InstrumentSet, SystemsLayout, RSE, Sounds, Staves and Automations). So Guitar
    /// Pro **clones, it does not synthesise a default**, and a new track in a drum
    /// score is another drum track.
    ///
    /// The factory-default track (what File > New writes, see defaults.rs) is a
    /// *different* thing and is offered separately by insert_default_track: in a
    /// one-track document the two are indistinguishable, which is exactly why this
    /// took a three-track experiment to settle.
    ///
    /// Either way the new track gets its own staff slots at the end of every master
    /// bar's bar list, and their clefs are read from the track being copied.
    pub fn insert_track(
        &self,
        xml: &[u8],
        template: Option<usize>,
    ) -> Result<(Vec<u8>, StructureReport)> {
        self.insert_track_from(xml, template.unwrap_or(0), None)
    }

    /// Append the factory-default track (samples/Empty.gp's track 0, see defaults.rs).
    ///
    /// This is *not* what Guitar Pro's add-track does (see insert_track); it is what
    /// a document built from File > New carries, and what a writer needs when it has
    /// to invent a track for a score that has none.
    pub fn insert_default_track(&self, xml: &[u8]) -> Result<(Vec<u8>, StructureReport)> {
        self.insert_track_from(xml, 0, Some(crate::defaults::DEFAULT_TRACK_STAVES))
    }

    /// Append a track through the shape of Guitar Pro's `createTrack` (`0x1df6a0`),
    /// including the five parameters that are not `index`/`prototype`.
    ///
    /// The measurement (analysis/SUMMARY.md §12.7, Guitar Pro 8.1.1.17, both a
    /// percussion and a pitched prototype) is that only one of the five does anything,
    /// and what it does is lose control of the process:
    ///
    /// | slot | demangled | agent name | measured effect |
    /// |---|---|---|---|
    /// | 4 | `uint` | `bars`/`a` | none: 0/1/5/100 and 0/3 give the same track |
    /// | 5 | `bool` | `b` | none: false/true give the same track |
    /// | 6 | `bool` | `c` | **catastrophic**: 9.6 GB RSS / 474 s CPU, dead event loop |
    /// | 7 | `bool` | `d` | none |
    /// | 8 | `uint` | `e` | none: 0/1/4/24, alone and combined |
    ///
    /// So this entry point accepts the four inert slots and hands them to
    /// [`CreateTrackArgs`] where they are documented and then dropped: they have no
    /// serialized effect, and pretending otherwise would write fields Guitar Pro
    /// itself does not write. The offline A/B is in tests/structure_edit.rs
    /// (`the_inert_create_track_parameters_change_no_byte`): every combination of the
    /// four produces the same bytes as the plain clone.
    ///
    /// `c` (slot 6) is refused rather than ignored, because ignoring it would mean a
    /// caller who asked for it gets a silently different operation, and honouring it
    /// is not something a writer can do at all: the damage described above happened
    /// inside Guitar Pro's own `createTrack`, so the flag reaches code that loops
    /// (a view/refresh path, judging by the symptom; the bool's meaning is still
    /// [unknown] - analysis/agent/api-spec.md §2.1.1). [需要 GP8] if it is ever to be
    /// resolved, see analysis/tools/gp8_w1_experiments.ps1.
    pub fn create_track(
        &self,
        xml: &[u8],
        prototype: Option<usize>,
        args: CreateTrackArgs,
    ) -> Result<(Vec<u8>, StructureReport)> {
        if args.b2 {
            bail!(
                "create_track refused: the c / slot-6 parameter (b2) is permanently disabled. \
                 Measured on Guitar Pro 8.1.1.17 it drives the process to 9.6 GB of RAM and \
                 474 s of CPU with a dead event loop, and only a forced kill recovers it \
                 (analysis/SUMMARY.md §12.7). Its meaning is unknown, so there is nothing to \
                 emulate: pass b2: false."
            );
        }
        // The four remaining slots are inert (see the table above); they are accepted
        // so a caller that copies Guitar Pro's signature can pass them, and dropped.
        let _ = (args.arg3, args.b1, args.b3, args.arg7);
        self.insert_track(xml, prototype)
    }

    /// Set every beat's cached `<TransposedPitchStemOrientation>` to `Undefined`.
    ///
    /// Separated from [`Self::insert_bar`] on purpose, because the two operations
    /// disagree about the cache and both answers are measured:
    ///
    /// * a master bar **removal** clears it (out/poc/fresh-15.gp: 13 of 124 objects
    ///   carried a value, 0 do after - see migrate.rs), and
    /// * an **insertion** keeps it (out/w1/w1-A-20261204-223927-out.gp, GP8 8.1.1.17:
    ///   `createBars(at:3,count:2)` left 9 Upward + 4 Downward before and after), and
    /// * a **beat-level** edit keeps it too (`removeBeatRange`, `createBeat`: the same
    ///   13 values survive in out/control2/s1-c1-beatrange.gp and out/poc/fresh-16.gp).
    ///
    /// So [`Self::insert_bar`] leaves it alone. The one artifact that suggested
    /// otherwise (out/control2/s1-r1-bars-created.gp, all 124 at `Undefined`) turns out
    /// to have been saved from a session that had already removed and undone a bar, and
    /// its extra `<Note>` is normal for `createBars` anyway - see
    /// analysis/notes/gp-w1w2.md §2.2. This entry point stays for a caller that has to
    /// reproduce a Guitar Pro file whose cache is already cleared.
    pub fn reset_stem_cache(&self, xml: &[u8]) -> Result<(Vec<u8>, migrate::StemReport)> {
        let spans = span::index(xml).context("indexing the document for a stem reset")?;
        let plan = Plan::of(self);
        let reach = self.reach(&plan);
        let mut edits = Vec::new();
        let report = migrate::stem_reset_edits(xml, &spans, &reach.beats, &mut edits)?;
        let out = apply_edits(xml, edits)?;
        Ok((out, report))
    }

    /// template_index selects the track to copy; factory_staves Some(n) replaces the
    /// copy with the factory-default track, which always has n staff.
    fn insert_track_from(
        &self,
        xml: &[u8],
        template_index: usize,
        factory_staves: Option<usize>,
    ) -> Result<(Vec<u8>, StructureReport)> {
        let spans = span::index(xml).context("indexing the document for a track insert")?;
        let new_track_id = self.next_track_id();

        let source = self
            .tracks
            .get(template_index)
            .with_context(|| format!("no track at index {template_index}"))?;
        if source.staff_count() == 0 {
            bail!("track {template_index} has no staff");
        }
        let clef_source = template_slot(self, template_index);
        let staves = factory_staves.unwrap_or_else(|| source.staff_count());
        let next_bar = self.next_bar_id();
        let mut plan = Plan::of(self);
        let mut new_bar_ids = Vec::new();
        let mut bar_elements = Vec::new();

        // Every clef is read from the unmodified grid, so the bar ids are built
        // first and appended to the master bars afterwards.
        for mb in 0..plan.grid.len() {
            for staff in 0..staves {
                // A factory-default track is one treble staff and has no donor clef;
                // a clone reads its clefs from the track it copies.
                let clef = match factory_staves {
                    Some(_) => Some("G2".to_string()),
                    None => self
                        .clef_at(&plan.grid, mb, clef_source + staff)
                        .or_else(|| self.clef_at(&plan.grid, mb, clef_source)),
                };
                let id = next_bar + (mb * staves + staff) as Id;
                bar_elements.push(bar_element(id, clef.as_deref()));
                new_bar_ids.push(id);
            }
        }
        for (mb, slots) in plan.grid.iter_mut().enumerate() {
            slots.extend_from_slice(&new_bar_ids[mb * staves..(mb + 1) * staves]);
        }

        let mut edits = Vec::new();
        for (mb, slots) in plan.grid.iter().enumerate() {
            let span = spans
                .child("MasterBars", mb)
                .with_context(|| format!("no <MasterBar> at position {mb}"))?;
            edits.push(list_edit(xml, span, "Bars", slots)?);
        }
        edits.push(append_children(xml, &spans, "Bars", &bar_elements)?);

        let track_bytes = match factory_staves {
            // The factory-default track (File > New); see defaults.rs.
            Some(_) => crate::defaults::default_track(new_track_id),
            // A copy: Guitar Pro clones the prototype track byte for byte, including
            // its SystemsLayout and Automations - only the id changes.
            None => {
                let source = &self.tracks[template_index];
                let source_span = spans
                    .object("Tracks", source.id)
                    .with_context(|| {
                        format!("no Track element with id {}", source.id)
                    })?;
                let mut bytes = xml[source_span.0..source_span.1].to_vec();
                let (ia, il, _) = id_edit(&bytes, source.id, new_track_id)
                    .context("the Track element has no id attribute")?;
                bytes.splice(ia..ia + il, format!(r#"id="{new_track_id}""#).into_bytes());
                bytes
            }
        };
        edits.push(append_children(xml, &spans, "Tracks", &[track_bytes])?);
        let mut conductor = self.master_track.track_ids.clone();
        conductor.push(new_track_id);
        let master_span = spans
            .container("MasterTrack")
            .context("the document has no MasterTrack element")?;
        edits.push(self.nested_list_edit(xml, master_span, "Tracks", &conductor)?);

        let expected = self.census_of(&plan);
        let out = self.finish(xml, edits, &plan, expected, "insert_track")?;
        let report = self.report(
            "insert_track",
            &out,
            xml,
            &plan,
            new_bar_ids,
            None,
            None,
            Some(new_track_id),
            Collected::default(),
        );
        Ok((out, report))
    }

    /// Remove track, its staff slots in every master bar, and every object only it
    /// could reach.
    pub fn remove_track(&self, xml: &[u8], track: usize) -> Result<(Vec<u8>, StructureReport)> {
        let spans = span::index(xml).context("indexing the document for a track removal")?;
        let victim = self
            .tracks
            .get(track)
            .with_context(|| format!("no track at index {track}"))?;
        if self.tracks.len() == 1 {
            bail!("refusing to remove the only track; a score needs at least one");
        }
        let victim_id = victim.id;
        let victim_span = spans
            .object("Tracks", victim_id)
            .with_context(|| format!("no Track element with id {victim_id}"))?;

        let counts = self.staff_counts();
        let lo: usize = counts[..track].iter().sum();
        let hi = lo + counts[track];

        let mut plan = Plan::of(self);
        for slots in plan.grid.iter_mut() {
            if lo < slots.len() {
                let end = hi.min(slots.len());
                slots.drain(lo..end);
            }
        }

        let mut edits = vec![delete_span(xml, victim_span)];
        for (mb, slots) in plan.grid.iter().enumerate() {
            let span = spans
                .child("MasterBars", mb)
                .with_context(|| format!("no <MasterBar> at position {mb}"))?;
            edits.push(list_edit(xml, span, "Bars", slots)?);
        }
        let conductor: Vec<Id> = self
            .master_track
            .track_ids
            .iter()
            .copied()
            .filter(|id| *id != victim_id)
            .collect();
        if let Some(master_span) = spans.container("MasterTrack") {
            edits.push(self.nested_list_edit(xml, master_span, "Tracks", &conductor)?);
        }
        let collected = self.collect_orphans(xml, &spans, &plan, &mut edits)?;

        let expected = self.census_of(&plan);
        let out = self.finish(xml, edits, &plan, expected, "remove_track")?;
        let report = self.report(
            "remove_track",
            &out,
            xml,
            &plan,
            Vec::new(),
            None,
            None,
            None,
            collected,
        );
        Ok((out, report))
    }

    // -- id allocation ------------------------------------------------------

    /// An id no existing bar uses. max+1, the same choice Guitar Pro makes for the
    /// objects it creates (measured twice: beat 124 / note 75 in demo-edit.gp).
    pub fn next_bar_id(&self) -> Id {
        self.bars.keys().max().copied().unwrap_or(-1) + 1
    }

    pub fn next_voice_id(&self) -> Id {
        self.voices.keys().max().copied().unwrap_or(-1) + 1
    }


    pub fn next_track_id(&self) -> Id {
        self.tracks.iter().map(|t| t.id).max().unwrap_or(-1) + 1
    }

    /// The id of a Quarter rhythm in this document, when it has one.
    pub fn quarter_rhythm_id(&self) -> Option<Id> {
        self.rhythms
            .iter()
            .find(|(_, r)| r.note_value.as_deref() == Some("Quarter"))
            .map(|(id, _)| *id)
    }

    // -- internals ----------------------------------------------------------

    /// Resolve pos to a voice id and its current beat list.
    pub fn resolve_voice(&self, pos: &BeatPos) -> Result<(Id, Vec<Id>)> {
        let bar_id = self.bar_id_at(pos)?;
        let bar = self
            .bar(bar_id)
            .with_context(|| format!("bar id {bar_id} is referenced but not defined"))?;
        let voice_id = *bar
            .voice_ids
            .get(pos.voice_slot)
            .with_context(|| format!("bar {bar_id} has no voice slot {}", pos.voice_slot))?;
        if voice_id < 0 {
            bail!("voice slot {} of bar {bar_id} is empty (-1)", pos.voice_slot);
        }
        let voice = self
            .voice(voice_id)
            .with_context(|| format!("voice id {voice_id} is referenced but not defined"))?;
        Ok((voice_id, voice.beat_ids.clone()))
    }

    /// Clef of the bar in slot of master bar mb, when it has one.
    fn clef_at(&self, grid: &[Vec<Id>], mb: usize, slot: usize) -> Option<String> {
        let id = grid.get(mb)?.get(slot)?;
        self.bar(*id)?.clef.clone()
    }

    /// How many positions reference a voice.
    pub fn voice_sharers(&self, voice_id: Id) -> usize {
        let mut n = 0;
        for bars in self.track_bar_ids() {
            for bar_id in bars {
                let Some(bar) = self.bar(bar_id) else { continue };
                if bar.voice_ids.contains(&voice_id) {
                    n += 1;
                }
            }
        }
        n
    }

    fn bar_id_at(&self, pos: &BeatPos) -> Result<Id> {
        let track_bars = self.track_bar_ids();
        track_bars
            .get(pos.track)
            .and_then(|v| v.get(pos.master_bar))
            .copied()
            .with_context(|| format!("no bar at track {} master bar {}", pos.track, pos.master_bar))
    }

    fn bar_sharers(&self, bar_id: Id) -> usize {
        self.track_bar_ids()
            .iter()
            .flatten()
            .filter(|id| **id == bar_id)
            .count()
    }

    /// The beat element to copy: the one at the insertion point, else the last of
    /// the voice, else the first in the container.
    fn beat_template(&self, spans: &DocSpans, voice_id: Id, at: usize) -> Result<Span> {
        let voice = self
            .voice(voice_id)
            .with_context(|| format!("voice id {voice_id} is referenced but not defined"))?;
        let candidate = voice
            .beat_ids
            .get(at)
            .or_else(|| voice.beat_ids.last())
            .copied()
            .or_else(|| spans.object_ids("Beats").first().copied());
        match candidate {
            Some(id) => spans
                .object("Beats", id)
                .with_context(|| format!("no Beat element with id {id}")),
            None => Err(anyhow!("the document has no Beat to copy for a new one")),
        }
    }

    /// Build the bytes of a new beat: the template attributes, no notes, a quarter
    /// rhythm.
    fn build_rest_beat(&self, xml: &[u8], template: Span, new_id: Id) -> Result<Vec<u8>> {
        let old_id = element_id(xml, template).context("the template Beat has no id")?;
        let mut body = xml[template.0..template.1].to_vec();

        let (ia, il, _) =
            id_edit(&body, old_id, new_id).context("the template Beat has no id attribute")?;
        body.splice(ia..ia + il, format!("id=\"{new_id}\"").into_bytes());

        // A new beat is a rest, so its note list is gone entirely - Guitar Pro
        // omits the element rather than writing an empty one (Empty.gp beats 2/4).
        if let Some(span) = child_span(&body, (0, body.len()), "Notes") {
            body = apply_edits(&body, vec![delete_span(&body, span)])?;
        }

        // And it is a quarter (measured on fresh-16.gp). Without a quarter rhythm
        // in the document the template's own rhythm is kept.
        if let Some(quarter) = self.quarter_rhythm_id() {
            if let Some((at, len)) = rhythm_ref_span(&body) {
                body.splice(at..at + len, quarter.to_string().into_bytes());
            }
        }
        Ok(body)
    }

    /// Point a bar's voice slot at this voice's (possibly cloned) beat list.
    ///
    /// A voice is shared when two bars name the same id; editing it in place would
    /// change both. This is the copy-on-write rule from edit.rs one level up: clone
    /// the Voice, give it max+1, repoint only this bar's slot.
    fn point_voice_at(
        &self,
        xml: &[u8],
        spans: &DocSpans,
        pos: &BeatPos,
        voice_id: Id,
        plan: &mut Plan,
        edits: &mut Vec<Edit>,
    ) -> Result<Option<Id>> {
        let list = plan
            .voice_beats
            .get(&voice_id)
            .with_context(|| format!("voice {voice_id} has no planned beat list"))?
            .clone();

        let span = spans
            .object("Voices", voice_id)
            .with_context(|| format!("no Voice element with id {voice_id}"))?;

        if self.voice_sharers(voice_id) <= 1 {
            edits.push(list_edit(xml, span, "Beats", &list)?);
            return Ok(None);
        }

        // Shared: the original voice keeps its own beat list, and the clone takes
        // the edited one. Moving the plan entry rather than copying it is what
        // keeps the predicted census honest for the *other* bars that still point
        // at the original.
        plan.voice_beats.remove(&voice_id);
        let new_voice_id = self.next_voice_id();
        plan.voice_beats.insert(new_voice_id, list.clone());
        let mut body = xml[span.0..span.1].to_vec();
        let (ia, il, _) = id_edit(&body, voice_id, new_voice_id)
            .context("the Voice element has no id attribute")?;
        body.splice(ia..ia + il, format!("id=\"{new_voice_id}\"").into_bytes());
        let (la, ll, lw) =
            list_text_edit(&body, "Beats", &list).context("the Voice has no Beats list")?;
        body.splice(la..la + ll, lw);
        edits.push(append_children(xml, &spans, "Voices", &[body])?);

        // Repoint this bar's slot. A bar can itself be shared across staff slots,
        // and then this operation would change all of them; say so instead of
        // producing a document that quietly differs from the request.
        let bar_id = self.bar_id_at(pos)?;
        if self.bar_sharers(bar_id) > 1 {
            bail!(
                "bar {bar_id} is shared by {} slot(s); editing one of its voices would change \
                 all of them",
                self.bar_sharers(bar_id)
            );
        }
        let bar_span = spans
            .object("Bars", bar_id)
            .with_context(|| format!("no Bar element with id {bar_id}"))?;
        let (ta, tl, tw) =
            token_edit(&xml[bar_span.0..bar_span.1], "Voices", pos.voice_slot, new_voice_id)
                .with_context(|| format!("bar {bar_id} has no voice slot {}", pos.voice_slot))?;
        edits.push(Edit::Replace { at: bar_span.0 + ta, len: tl, with: tw });

        // The plan has to know that this slot now names the clone, or the census
        // it predicts would still count the original voice there.
        let mut slots = plan.voices_of(self, bar_id).to_vec();
        slots[pos.voice_slot] = new_voice_id;
        plan.bar_voices.insert(bar_id, slots);
        Ok(Some(new_voice_id))
    }

    /// Point a bar's voice slot at nothing (`-1`), for a voice that lost its last beat.
    ///
    /// The `<Voice>` element itself is left untouched: [`Self::collect_orphans`] runs
    /// after this and deletes it (and any beat/note only it could reach) because the
    /// plan no longer reaches it. Writing an empty `<Beats></Beats>` instead would
    /// produce a document Guitar Pro does not write, and would keep a live-looking
    /// voice in the pool that no position plays.
    ///
    /// When the voice is **shared** with another bar, only this bar's slot is cleared:
    /// the other bars keep their reference and their beats, and nothing is cloned
    /// (there is no content edit to make private). That case is [推断] - the measured
    /// sample had an exclusive voice - and tests/structure_range.rs pins it with a
    /// synthetic shared-voice document.
    fn clear_voice_slot(
        &self,
        xml: &[u8],
        spans: &DocSpans,
        pos: &BeatPos,
        plan: &mut Plan,
        edits: &mut Vec<Edit>,
    ) -> Result<Option<Id>> {
        let bar_id = self.bar_id_at(pos)?;
        if self.bar_sharers(bar_id) > 1 {
            bail!(
                "bar {bar_id} is shared by {} slot(s); editing one of its voices would change \
                 all of them",
                self.bar_sharers(bar_id)
            );
        }
        let bar_span = spans
            .object("Bars", bar_id)
            .with_context(|| format!("no Bar element with id {bar_id}"))?;
        let (ta, tl, tw) = token_edit(&xml[bar_span.0..bar_span.1], "Voices", pos.voice_slot, -1)
            .with_context(|| format!("bar {bar_id} has no voice slot {}", pos.voice_slot))?;
        edits.push(Edit::Replace { at: bar_span.0 + ta, len: tl, with: tw });

        let mut slots = plan.voices_of(self, bar_id).to_vec();
        slots[pos.voice_slot] = -1;
        plan.bar_voices.insert(bar_id, slots);
        Ok(None)
    }

    /// Insert a copy of a neighbouring master bar element, with the new bar ids.
    fn insert_master_bar(
        &self,
        xml: &[u8],
        spans: &DocSpans,
        index: usize,
        ids: &[Id],
    ) -> Result<Edit> {
        if self.master_bars.is_empty() {
            let body = format!(
                "<MasterBar>\n<Time>4/4</Time>\n<Bars>{}</Bars>\n</MasterBar>",
                join_ids(ids)
            );
            let at = spans.append_point(xml, "MasterBars")?;
            return Ok(Edit::Insert { at, with: [b"\n".as_slice(), body.as_bytes()].concat() });
        }

        let source = index.min(self.master_bars.len() - 1);
        let span = spans
            .child("MasterBars", source)
            .with_context(|| format!("no MasterBar at position {source}"))?;
        let mut body = xml[span.0..span.1].to_vec();
        let (at, len, with) = list_text_edit(&body, "Bars", ids)
            .context("the MasterBar template has no bar id list")?;
        body.splice(at..at + len, with);

        // Appending is not "insert before the last one": the plan puts the new
        // master bar at position index, and the count grows by one.
        match spans.child("MasterBars", index) {
            Some(target) => Ok(insert_before(xml, target, &body)),
            None => {
                let at = spans.append_point(xml, "MasterBars")?;
                Ok(Edit::Insert { at, with: [b"
".as_slice(), body.as_slice()].concat() })
            }
        }
    }

    /// Replace a list nested one level down (MasterTrack/Tracks) with new ids.
    fn nested_list_edit(&self, xml: &[u8], span: Span, tag: &str, ids: &[Id]) -> Result<Edit> {
        let body = &xml[span.0..span.1];
        let (at, len, with) = list_text_edit(body, tag, ids)
            .with_context(|| format!("the element has no {tag} list"))?;
        Ok(Edit::Replace { at: span.0 + at, len, with })
    }

    /// Drop the ties that pointed into the master bar that is being removed.
    ///
    /// A tie lives on the *source* note: origin="true" starts one, destination
    /// "true" continues one (analysis/notes/export-matrix.md measures that only
    /// destination notes do not retrigger). When the bar that carried the
    /// continuation goes away, the source keeps a flag that no longer has a
    /// target - and Guitar Pro drops exactly that flag, on exactly one note, in its
    /// own save of this edit (out/poc/fresh-15.gp: the last beat of master bar 2 in
    /// track 2 loses <Tie>, and the note pool grows by one because it splits the
    /// shared object instead of clearing it everywhere).
    ///
    /// So: clear the *content* at that one position, copying the note and the beat
    /// when they are shared, which is what keeps every other position intact.
    fn drop_ties_into_removed_bar(
        &self,
        xml: &[u8],
        spans: &DocSpans,
        removed: usize,
        plan: &mut Plan,
        edits: &mut Vec<Edit>,
    ) -> Result<TieReport> {
        let mut report = TieReport::default();
        if removed == 0 {
            return Ok(report);
        }
        let before = &self.master_bars[removed - 1].bar_ids;
        let gone = &self.master_bars[removed].bar_ids;
        let staves = self.total_staves();
        let mut cloned = 0usize;

        for staff in 0..staves {
            let (Some(prev_bar), Some(gone_bar)) = (before.get(staff), gone.get(staff)) else {
                continue;
            };
            let prev_voices = self.bar(*prev_bar).map(|b| b.voice_ids.clone()).unwrap_or_default();
            let gone_voices = self.bar(*gone_bar).map(|b| b.voice_ids.clone()).unwrap_or_default();
            for (vslot, (&v_prev, &v_gone)) in
                prev_voices.iter().zip(gone_voices.iter()).enumerate()
            {
                if v_prev < 0 || v_gone < 0 {
                    continue;
                }
                let Some(prev_voice) = self.voice(v_prev) else { continue };
                let Some(gone_voice) = self.voice(v_gone) else { continue };
                let Some(&last_beat) = prev_voice.beat_ids.last() else { continue };
                let Some(&first_gone) = gone_voice.beat_ids.first() else { continue };
                let Some(beat) = self.beat(last_beat) else { continue };
                let Some(gone_beat) = self.beat(first_gone) else { continue };

                // Notes that continue into the removed bar, matched the way a tie is
                // drawn: same string, and the continuation says destination="true".
                let destinations: Vec<Id> = gone_beat
                    .note_ids
                    .iter()
                    .copied()
                    .filter(|n| {
                        self.note_tie(*n).map(|(_, d)| d).unwrap_or(false)
                    })
                    .collect();
                for note_id in beat.note_ids.clone() {
                    if !self.note_tie(note_id).map(|(o, _)| o).unwrap_or(false) {
                        continue;
                    }
                    let Some(string) = self.notes.get(&note_id).and_then(|n| n.string()) else {
                        continue;
                    };
                    let reaches = destinations.iter().any(|d| {
                        self.notes.get(d).and_then(|n| n.string()) == Some(string)
                    });
                    if !reaches {
                        continue;
                    }
                    report.dangling += 1;
                    let positions = self.beat_positions(last_beat);
                    if positions <= 1 {
                        // Nobody else plays this beat: strip the flag in place.
                        let span = spans
                            .object("Notes", note_id)
                            .with_context(|| format!("no Note element with id {note_id}"))?;
                        let stripped = migrate::strip_tie(&xml[span.0..span.1])
                            .with_context(|| format!("note {note_id} has no <Tie>"))?;
                        edits.push(Edit::Replace {
                            at: span.0,
                            len: span.1 - span.0,
                            with: stripped,
                        });
                        continue;
                    }

                    // Shared: copy the note (untied) and the beat that plays it, and
                    // point just this position at the copy.
                    cloned += 1;
                    let new_note = self.next_note_id() + cloned as Id - 1;
                    let note_span = spans
                        .object("Notes", note_id)
                        .with_context(|| format!("no Note element with id {note_id}"))?;
                    let mut note_body = migrate::strip_tie(&xml[note_span.0..note_span.1])
                        .with_context(|| format!("note {note_id} has no <Tie>"))?;
                    let (ia, il, _) = id_edit(&note_body, note_id, new_note)
                        .context("the Note element has no id attribute")?;
                    note_body.splice(ia..ia + il, format!("id=\"{new_note}\"").into_bytes());
                    edits.push(append_children(xml, spans, "Notes", &[note_body])?);
                    report.notes_cloned += 1;

                    let new_beat = self.next_beat_id() + cloned as Id - 1;
                    let beat_span = spans
                        .object("Beats", last_beat)
                        .with_context(|| format!("no Beat element with id {last_beat}"))?;
                    let mut beat_body = xml[beat_span.0..beat_span.1].to_vec();
                    let (ba, bl, _) = id_edit(&beat_body, last_beat, new_beat)
                        .context("the Beat element has no id attribute")?;
                    beat_body.splice(ba..ba + bl, format!("id=\"{new_beat}\"").into_bytes());
                    let list: Vec<Id> = beat
                        .note_ids
                        .iter()
                        .map(|n| if *n == note_id { new_note } else { *n })
                        .collect();
                    let (la, ll, lw) = list_text_edit(&beat_body, "Notes", &list)
                        .context("the Beat has no note list")?;
                    beat_body.splice(la..la + ll, lw);
                    edits.push(append_children(xml, spans, "Beats", &[beat_body])?);
                    report.beats_cloned += 1;
                    plan.new_beat_notes.insert(new_beat, list.len());

                    let index = prev_voice.beat_ids.len() - 1;
                    self.repoint_beat_at(
                        xml,
                        spans,
                        *prev_bar,
                        vslot,
                        v_prev,
                        index,
                        new_beat,
                        plan,
                        edits,
                    )?;
                }
            }
        }
        Ok(report)
    }

    /// How many positions play this beat (its sharing multiplicity).
    fn beat_positions(&self, beat_id: Id) -> usize {
        let mut n = 0;
        for slots in &self.track_bar_ids() {
            for bar_id in slots {
                let Some(bar) = self.bar(*bar_id) else { continue };
                for voice_id in bar.live_voice_ids() {
                    let Some(voice) = self.voice(voice_id) else { continue };
                    n += voice.beat_ids.iter().filter(|b| **b == beat_id).count();
                }
            }
        }
        n
    }

    /// (origin, destination) of a note's Tie.
    fn note_tie(&self, note_id: Id) -> Option<(bool, bool)> {
        self.notes.get(&note_id).and_then(|n| n.tie)
    }

    /// Point one beat of a voice at a different object, copying the voice (and the
    /// bar slot) when they are shared. The mirror image of point_voice_at.
    #[allow(clippy::too_many_arguments)]
    fn repoint_beat_at(
        &self,
        xml: &[u8],
        spans: &DocSpans,
        bar_id: Id,
        voice_slot: usize,
        voice_id: Id,
        index: usize,
        new_beat: Id,
        plan: &mut Plan,
        edits: &mut Vec<Edit>,
    ) -> Result<()> {
        let mut list: Vec<Id> = match plan.voice_beats.get(&voice_id) {
            Some(list) => list.clone(),
            None => self.voice(voice_id).map(|v| v.beat_ids.clone()).unwrap_or_default(),
        };
        if index >= list.len() {
            bail!("voice {voice_id} has {} beat(s), cannot repoint {index}", list.len());
        }
        list[index] = new_beat;

        let span = spans
            .object("Voices", voice_id)
            .with_context(|| format!("no Voice element with id {voice_id}"))?;
        if self.voice_sharers(voice_id) <= 1 {
            edits.push(list_edit(xml, span, "Beats", &list)?);
            plan.voice_beats.insert(voice_id, list);
            return Ok(());
        }

        let new_voice = self.next_voice_id();
        let mut body = xml[span.0..span.1].to_vec();
        let (ia, il, _) = id_edit(&body, voice_id, new_voice)
            .context("the Voice element has no id attribute")?;
        body.splice(ia..ia + il, format!(r#"id="{new_voice}""#).into_bytes());
        let (la, ll, lw) = list_text_edit(&body, "Beats", &list)
            .context("the Voice has no Beats list")?;
        body.splice(la..la + ll, lw);
        edits.push(append_children(xml, spans, "Voices", &[body])?);
        plan.voice_beats.insert(new_voice, list);

        if self.bar_sharers(bar_id) > 1 {
            bail!(
                "bar {bar_id} is shared by {} slot(s); editing one of its voices would change \
                 all of them",
                self.bar_sharers(bar_id)
            );
        }
        let bar_span = spans
            .object("Bars", bar_id)
            .with_context(|| format!("no Bar element with id {bar_id}"))?;
        let (ta, tl, tw) = token_edit(&xml[bar_span.0..bar_span.1], "Voices", voice_slot, new_voice)
            .with_context(|| format!("bar {bar_id} has no voice slot {voice_slot}"))?;
        edits.push(Edit::Replace { at: bar_span.0 + ta, len: tl, with: tw });
        let mut slots = plan.voices_of(self, bar_id).to_vec();
        slots[voice_slot] = new_voice;
        plan.bar_voices.insert(bar_id, slots);
        Ok(())
    }

    /// Delete every object the plan can no longer reach.
    fn collect_orphans(
        &self,
        xml: &[u8],
        spans: &DocSpans,
        plan: &Plan,
        edits: &mut Vec<Edit>,
    ) -> Result<Collected> {
        let reach = self.reach(plan);
        let mut collected = Collected::default();
        for id in self.bars.keys() {
            if !reach.bars.contains(id) {
                edits.push(delete_object(xml, spans, "Bars", *id)?);
                collected.bars.push(*id);
            }
        }
        for id in self.voices.keys() {
            if !reach.voices.contains(id) {
                edits.push(delete_object(xml, spans, "Voices", *id)?);
                collected.voices.push(*id);
            }
        }
        for id in self.beats.keys() {
            if !reach.beats.contains(id) {
                edits.push(delete_object(xml, spans, "Beats", *id)?);
                collected.beats.push(*id);
            }
        }
        for id in self.notes.keys() {
            if !reach.notes.contains(id) {
                edits.push(delete_object(xml, spans, "Notes", *id)?);
                collected.notes.push(*id);
            }
        }
        Ok(collected)
    }

    fn reach(&self, plan: &Plan) -> Reach {
        let mut reach = Reach::default();
        for slots in &plan.grid {
            for bar_id in slots {
                reach.bars.insert(*bar_id);
                if self.bar(*bar_id).is_none() {
                    continue;
                }
                let voices: Vec<Id> = plan
                    .voices_of(self, *bar_id)
                    .iter()
                    .copied()
                    .filter(|v| *v >= 0)
                    .collect();
                for voice_id in voices {
                    reach.voices.insert(voice_id);
                    for beat_id in plan.beats_of(self, voice_id) {
                        reach.beats.insert(*beat_id);
                        if let Some(beat) = self.beat(*beat_id) {
                            reach.notes.extend(beat.note_ids.iter().copied());
                        }
                    }
                }
            }
        }
        reach
    }

    /// The expanded counts the plan implies, computed from the plan rather than
    /// from the bytes - an independent path, so comparing the two is a real check.
    fn census_of(&self, plan: &Plan) -> Census {
        let mut census = Census::default();
        for slots in &plan.grid {
            for bar_id in slots {
                census.bars += 1;
                if self.bar(*bar_id).is_none() {
                    continue;
                }
                let voices: Vec<Id> = plan
                    .voices_of(self, *bar_id)
                    .iter()
                    .copied()
                    .filter(|v| *v >= 0)
                    .collect();
                for voice_id in voices {
                    census.voices += 1;
                    for beat_id in plan.beats_of(self, voice_id) {
                        census.beats += 1;
                        match self.beat(*beat_id) {
                            Some(beat) => census.notes += beat.note_ids.len(),
                            // A beat this operation created: the document cannot know
                            // it yet, so the plan carries its note count.
                            None => {
                                census.notes += plan.new_beat_notes.get(beat_id).copied().unwrap_or(0)
                            }
                        }
                    }
                }
            }
        }
        census
    }

    /// Apply the edits, prove the result is the document the plan describes, and
    /// hand back the new bytes.
    fn finish(
        &self,
        xml: &[u8],
        edits: Vec<Edit>,
        plan: &Plan,
        expected: Census,
        what: &str,
    ) -> Result<Vec<u8>> {
        let out = apply_edits(xml, edits)?;
        let doc = GpifDocument::parse(&out)
            .with_context(|| format!("{what}: the edited document no longer parses"))?;

        if doc.master_bars.len() != plan.grid.len() {
            bail!(
                "{what}: the edited document has {} master bar(s), the plan says {}",
                doc.master_bars.len(),
                plan.grid.len()
            );
        }
        for (i, (mb, want)) in doc.master_bars.iter().zip(plan.grid.iter()).enumerate() {
            if &mb.bar_ids != want {
                bail!(
                    "{what}: master bar {i} lists {:?} but the plan says {want:?}",
                    mb.bar_ids
                );
            }
        }
        let got = expanded(&doc);
        if got != expected {
            bail!("{what}: the edited document walks as {got:?}, the plan says {expected:?}");
        }
        check_consistency(&doc, what)?;
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn report(
        &self,
        op: &'static str,
        new_xml: &[u8],
        old_xml: &[u8],
        plan: &Plan,
        new_bar_ids: Vec<Id>,
        new_beat_id: Option<Id>,
        new_voice_id: Option<Id>,
        new_track_id: Option<Id>,
        collected: Collected,
    ) -> StructureReport {
        let after = GpifDocument::parse(new_xml).expect("the finished document parses");
        let census_after = expanded(&after);
        // The plan and the bytes are two independent computations of the same
        // census; finish() already refused to return if they disagreed.
        debug_assert_eq!(self.census_of(plan), census_after);
        StructureReport {
            op,
            pool_before: pool_of(self),
            pool_after: pool_of(&after),
            census_before: expanded(self),
            census_after,
            new_bar_ids,
            new_beat_id,
            new_voice_id,
            new_track_id,
            collected,
            bytes_before: old_xml.len(),
            bytes_after: new_xml.len(),
            automations: migrate::AutomationReport::default(),
            ties: TieReport::default(),
            stems: migrate::StemReport::default(),
        }
    }
}

fn expanded(doc: &GpifDocument) -> Census {
    let stats = doc.graph_stats();
    Census {
        bars: stats.bar_instances,
        voices: stats.voice_instances,
        beats: stats.beat_instances,
        notes: stats.note_instances,
    }
}

/// Fold the reports of a range operation into the one the caller sees.
///
/// `before` comes from the first pass and `after` from the last, so the pooled and
/// expanded counts describe the whole run; the per-pass collections are summed,
/// which is exactly what N single calls would have reported in total.
fn combined(op: &'static str, bytes_before: usize, passes: &[StructureReport]) -> StructureReport {
    let Some(first) = passes.first() else {
        // Only reachable if a caller skips the count==0 guard; a range that did
        // nothing has nothing to report, and inventing a report would lie.
        return StructureReport {
            op,
            pool_before: Pool::default(),
            pool_after: Pool::default(),
            census_before: Census::default(),
            census_after: Census::default(),
            new_bar_ids: Vec::new(),
            new_beat_id: None,
            new_voice_id: None,
            new_track_id: None,
            collected: Collected::default(),
            bytes_before,
            bytes_after: bytes_before,
            automations: migrate::AutomationReport::default(),
            ties: TieReport::default(),
            stems: migrate::StemReport::default(),
        };
    };
    let last = passes.last().expect("a non-empty pass list has a last element");
    let mut collected = Collected::default();
    let mut ties = TieReport::default();
    let mut stems = migrate::StemReport::default();
    let mut automations = migrate::AutomationReport::default();
    let mut new_bar_ids = Vec::new();
    let mut new_beat_id = None;
    let mut new_voice_id = None;
    for pass in passes {
        collected.bars.extend_from_slice(&pass.collected.bars);
        collected.voices.extend_from_slice(&pass.collected.voices);
        collected.beats.extend_from_slice(&pass.collected.beats);
        collected.notes.extend_from_slice(&pass.collected.notes);
        ties.dangling += pass.ties.dangling;
        ties.beats_cloned += pass.ties.beats_cloned;
        ties.notes_cloned += pass.ties.notes_cloned;
        stems.beats_with_the_field += pass.stems.beats_with_the_field;
        stems.rewritten += pass.stems.rewritten;
        automations.entries += pass.automations.entries;
        automations.rewritten += pass.automations.rewritten;
        automations.dropped += pass.automations.dropped;
        new_bar_ids.extend_from_slice(&pass.new_bar_ids);
        // The first id each range handed out, which is what a caller wanting to name
        // "the first thing this call created" means.
        if new_beat_id.is_none() {
            new_beat_id = pass.new_beat_id;
        }
        if new_voice_id.is_none() {
            new_voice_id = pass.new_voice_id;
        }
    }
    StructureReport {
        op,
        pool_before: first.pool_before,
        pool_after: last.pool_after,
        census_before: first.census_before,
        census_after: last.census_after,
        new_bar_ids,
        new_beat_id,
        new_voice_id,
        new_track_id: None,
        collected,
        bytes_before,
        bytes_after: last.bytes_after,
        automations,
        ties,
        stems,
    }
}

fn pool_of(doc: &GpifDocument) -> Pool {
    Pool {
        master_bars: doc.master_bars.len(),
        tracks: doc.tracks.len(),
        bars: doc.bars.len(),
        voices: doc.voices.len(),
        beats: doc.beats.len(),
        notes: doc.notes.len(),
    }
}

/// `<BarIndex>` must be a mirror of `<Bar>`, and the migration relies on it.
///
/// migrate::automation_edits rewrites every `<Bar>`/`<BarIndex>` value that equals the
/// entry's own `<Bar>`, which keeps the two in step. It has no opinion about a
/// `<BarIndex>` that names a *different* bar, and neither does this module: the
/// corpus (47 readable files under F:\guitar tab, 717 `<Automation>` entries) has 11
/// entries with a `<BarIndex>` and **all 11 equal their `<Bar>`**, so "the two agree"
/// is the format as measured and a disagreement is data this project has not seen.
/// Refusing is the only honest option left: shifting one and not the other would
/// write a document that says two different things about the same sync point.
fn check_automation_bar_index_mirror(xml: &[u8]) -> Result<()> {
    let mut at = 0;
    while let Some(open) = find_bytes(xml, b"<Automation>", at) {
        let close = find_bytes(xml, b"</Automation>", open)
            .with_context(|| format!("<Automation> at byte {open} has no close tag"))?;
        let body = &xml[open..close];
        if let (Some(bar), Some(index)) = (tag_i32(body, "Bar"), tag_i32(body, "BarIndex")) {
            if bar != index {
                bail!(
                    "<Automation> at byte {open} says <Bar>{bar}</Bar> but <BarIndex>{index}</BarIndex>; two bar references in one entry would have to be migrated independently, which no measured document does, so the edit is refused rather than guessed"
                );
            }
        }
        at = close + 1;
    }
    Ok(())
}

/// The first `<tag>value</tag>` of a body, parsed as an integer.
fn tag_i32(body: &[u8], tag: &str) -> Option<i32> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let at = find_bytes(body, open.as_bytes(), 0)? + open.len();
    let end = find_bytes(body, close.as_bytes(), at)?;
    std::str::from_utf8(&body[at..end]).ok()?.trim().parse().ok()
}

/// The invariants every structural edit has to leave intact.
pub fn check_consistency(doc: &GpifDocument, what: &str) -> Result<()> {
    for (container, count) in [
        ("MasterBars", doc.master_bars.len()),
        ("Tracks", doc.tracks.len()),
        ("Bars", doc.bars.len()),
        ("Voices", doc.voices.len()),
        ("Beats", doc.beats.len()),
        ("Notes", doc.notes.len()),
    ] {
        let elements = doc.container_children(container).len();
        if elements != count {
            bail!(
                "{what}: the {container} container holds {elements} element(s) but the id map has \
                 {count}; ids are duplicated and the map silently collapses them"
            );
        }
    }

    let mismatches = doc.master_bar_width_mismatches();
    if !mismatches.is_empty() {
        bail!(
            "{what}: a master bar must list one bar id per staff; {:?} disagree with the {} staff \
             in the score",
            mismatches,
            doc.total_staves()
        );
    }

    let stats = doc.graph_stats();
    if !stats.dangling().is_empty() {
        bail!("{what}: dangling reference(s) {:?}", stats.dangling());
    }

    let (bars, voices, beats, notes) = fingerprint::orphaned(doc);
    if !(bars.is_empty() && voices.is_empty() && beats.is_empty() && notes.is_empty()) {
        bail!(
            "{what}: unreachable object(s) left behind: bar={bars:?} voice={voices:?} beat={beats:?} \
             note={notes:?}"
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// byte-level helpers
// ---------------------------------------------------------------------------

/// Apply every edit, highest offset first so the lower offsets stay valid.
///
/// Inserts at the same offset are merged in the order they were pushed (so the
/// caller controls the resulting order), and an insert at the start of a replaced
/// range lands *before* the replacement.
fn apply_edits(xml: &[u8], edits: Vec<Edit>) -> Result<Vec<u8>> {
    let mut inserts: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
    let mut replaces: Vec<(usize, usize, Vec<u8>)> = Vec::new();
    for edit in edits {
        match edit {
            Edit::Insert { at, with } => {
                if at > xml.len() {
                    bail!("insertion at {at} runs past the {}-byte document", xml.len());
                }
                inserts.entry(at).or_default().extend(with);
            }
            Edit::Replace { at, len, with } => {
                if at + len > xml.len() {
                    bail!("replacement at {at} length {len} runs past the document");
                }
                replaces.push((at, len, with));
            }
        }
    }

    replaces.sort_by_key(|(at, _, _)| *at);
    for pair in replaces.windows(2) {
        let (a, alen, _) = &pair[0];
        let (b, _, _) = &pair[1];
        if a + alen > *b {
            bail!("overlapping replacements at {a} and {b}");
        }
    }
    for at in inserts.keys() {
        for (start, len, _) in &replaces {
            if at > start && *at < start + len {
                bail!("an insertion at {at} falls inside a replacement at {start} (+{len})");
            }
        }
    }

    // Highest offset first; at equal offsets the replacement goes first so an
    // insertion there stays in front of the replaced bytes.
    let mut jobs: Vec<(usize, usize, u8, Vec<u8>)> = Vec::new();
    for (at, len, with) in replaces {
        jobs.push((at, len, 1, with));
    }
    for (at, with) in inserts {
        jobs.push((at, 0, 0, with));
    }
    jobs.sort_by(|a, b| b.0.cmp(&a.0).then(b.2.cmp(&a.2)));

    let mut out = xml.to_vec();
    for (at, len, _, with) in jobs {
        out.splice(at..at + len, with);
    }
    Ok(out)
}

/// Delete a child element, including the newline that separates it from the
/// previous one.
fn delete_span(xml: &[u8], span: Span) -> Edit {
    let at = match span.0.checked_sub(1) {
        Some(i) if xml.get(i) == Some(&b'\n') => i,
        _ => span.0,
    };
    Edit::Replace { at, len: span.1 - at, with: Vec::new() }
}

fn delete_object(xml: &[u8], spans: &DocSpans, container: &str, id: Id) -> Result<Edit> {
    let span = spans
        .object(container, id)
        .with_context(|| format!("no element with id {id} in the {container} container"))?;
    Ok(delete_span(xml, span))
}

fn insert_before(xml: &[u8], span: Span, bytes: &[u8]) -> Edit {
    let at = match span.0.checked_sub(1) {
        Some(i) if xml.get(i) == Some(&b'\n') => i,
        _ => span.0,
    };
    Edit::Insert { at, with: [b"\n".as_slice(), bytes].concat() }
}

/// Append children to a container as a single insertion, so several new children
/// keep their order.
fn append_children(
    xml: &[u8],
    spans: &DocSpans,
    container: &str,
    children: &[Vec<u8>],
) -> Result<Edit> {
    let at = spans.append_point(xml, container)?;
    let mut payload = Vec::new();
    for child in children {
        payload.push(b'\n');
        payload.extend_from_slice(child);
    }
    Ok(Edit::Insert { at, with: payload })
}

fn join_ids(ids: &[Id]) -> String {
    ids.iter().map(Id::to_string).collect::<Vec<_>>().join(" ")
}

/// Replace the text of a list element (an id list) inside body.
fn list_text_edit(body: &[u8], tag: &str, ids: &[Id]) -> Option<(usize, usize, Vec<u8>)> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let at = find_bytes(body, open.as_bytes(), 0)?;
    let start = at + open.len();
    let end = find_bytes(body, close.as_bytes(), start)?;
    Some((start, end - start, join_ids(ids).into_bytes()))
}

/// Span of a direct child element by tag name, inside span.
fn child_span(xml: &[u8], span: Span, tag: &str) -> Option<Span> {
    let body = &xml[span.0..span.1];
    let at = find_bytes(body, format!("<{tag}").as_bytes(), 0)? + span.0;
    element_span(xml, at, tag).filter(|(_, end)| *end <= span.1)
}

/// The id attribute of the element occupying span.
fn element_id(xml: &[u8], span: Span) -> Option<Id> {
    let body = &xml[span.0..span.1];
    let at = find_bytes(body, b"id=\"", 0)? + 4;
    let len = find_bytes(body, b"\"", at)? - at;
    std::str::from_utf8(&body[at..at + len]).ok()?.trim().parse().ok()
}

/// The byte range of the value of the ref attribute of a Rhythm child.
fn rhythm_ref_span(body: &[u8]) -> Option<(usize, usize)> {
    let at = find_bytes(body, b"<Rhythm", 0)?;
    let end = find_bytes(body, b">", at)?;
    let tag = &body[at..end];
    let key = find_bytes(tag, b"ref=\"", 0)? + 5;
    let close = find_bytes(tag, b"\"", key)?;
    Some((at + key, close - key))
}

/// A bar element in the shape Guitar Pro writes an empty one.
fn bar_element(id: Id, clef: Option<&str>) -> Vec<u8> {
    let mut text = format!("<Bar id=\"{id}\">\n");
    if let Some(clef) = clef {
        text.push_str(&format!("<Clef>{clef}</Clef>\n"));
    }
    text.push_str("<Voices>-1 -1 -1 -1</Voices>\n</Bar>");
    text.into_bytes()
}

/// First staff slot of a track in a master bar's id list.
fn template_slot(doc: &GpifDocument, track: usize) -> usize {
    doc.staff_counts()[..track].iter().sum()
}

/// Replace the tag id list of one master bar element.
fn list_edit(xml: &[u8], span: Span, tag: &str, ids: &[Id]) -> Result<Edit> {
    let body = &xml[span.0..span.1];
    let (at, len, with) =
        list_text_edit(body, tag, ids).with_context(|| format!("the element has no {tag} list"))?;
    Ok(Edit::Replace { at: span.0 + at, len, with })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two tracks, one staff each, two master bars, one beat per bar: small enough
    /// that every expected number is visible in the source.
    const DOC: &str = "<GPIF>\n<GPVersion>8.1.1</GPVersion>\n<Score><Title><![CDATA[x]]></Title></Score>\n<MasterTrack>\n<Tracks>0 1</Tracks>\n</MasterTrack>\n<Tracks>\n<Track id=\"0\">\n<Name><![CDATA[A]]></Name>\n<Staves><Staff /></Staves>\n</Track>\n<Track id=\"1\">\n<Name><![CDATA[B]]></Name>\n<Staves><Staff /></Staves>\n</Track>\n</Tracks>\n<MasterBars>\n<MasterBar>\n<Time>4/4</Time>\n<Bars>0 1</Bars>\n</MasterBar>\n<MasterBar>\n<Time>4/4</Time>\n<Bars>2 3</Bars>\n</MasterBar>\n</MasterBars>\n<Bars>\n<Bar id=\"0\">\n<Clef>G2</Clef>\n<Voices>0 -1 -1 -1</Voices>\n</Bar>\n<Bar id=\"1\">\n<Clef>F4</Clef>\n<Voices>1 -1 -1 -1</Voices>\n</Bar>\n<Bar id=\"2\">\n<Clef>G2</Clef>\n<Voices>2 -1 -1 -1</Voices>\n</Bar>\n<Bar id=\"3\">\n<Clef>F4</Clef>\n<Voices>3 -1 -1 -1</Voices>\n</Bar>\n</Bars>\n<Voices>\n<Voice id=\"0\">\n<Beats>0</Beats>\n</Voice>\n<Voice id=\"1\">\n<Beats>1</Beats>\n</Voice>\n<Voice id=\"2\">\n<Beats>2</Beats>\n</Voice>\n<Voice id=\"3\">\n<Beats>3</Beats>\n</Voice>\n</Voices>\n<Beats>\n<Beat id=\"0\">\n<Dynamic>MF</Dynamic>\n<Rhythm ref=\"0\" />\n<Notes>0</Notes>\n</Beat>\n<Beat id=\"1\">\n<Dynamic>MF</Dynamic>\n<Rhythm ref=\"0\" />\n<Notes>1</Notes>\n</Beat>\n<Beat id=\"2\">\n<Dynamic>MF</Dynamic>\n<Rhythm ref=\"0\" />\n<Notes>2</Notes>\n</Beat>\n<Beat id=\"3\">\n<Dynamic>MF</Dynamic>\n<Rhythm ref=\"0\" />\n<Notes>3</Notes>\n</Beat>\n</Beats>\n<Notes>\n<Note id=\"0\">\n<Properties>\n<Property name=\"Fret\">\n<Fret>1</Fret>\n</Property>\n</Properties>\n</Note>\n<Note id=\"1\">\n<Properties>\n<Property name=\"Fret\">\n<Fret>2</Fret>\n</Property>\n</Properties>\n</Note>\n<Note id=\"2\">\n<Properties>\n<Property name=\"Fret\">\n<Fret>3</Fret>\n</Property>\n</Properties>\n</Note>\n<Note id=\"3\">\n<Properties>\n<Property name=\"Fret\">\n<Fret>4</Fret>\n</Property>\n</Properties>\n</Note>\n</Notes>\n<Rhythms>\n<Rhythm id=\"0\">\n<NoteValue>Quarter</NoteValue>\n</Rhythm>\n</Rhythms>\n</GPIF>\n";

    fn doc() -> GpifDocument {
        GpifDocument::parse(DOC.as_bytes()).expect("test document parses")
    }

    #[test]
    fn removing_a_bar_collects_its_bars_and_voices() {
        let d = doc();
        let (out, report) = d.remove_bar(DOC.as_bytes(), 0).unwrap();
        let after = GpifDocument::parse(&out).unwrap();
        assert_eq!(after.master_bars.len(), 1);
        assert_eq!(after.master_bars[0].bar_ids, vec![2, 3]);
        assert_eq!(report.collected.bars, vec![0, 1]);
        assert_eq!(report.collected.voices, vec![0, 1]);
        assert_eq!(report.census_before.beats, 4);
        assert_eq!(report.census_after.beats, 2);
        assert_eq!(report.census_after.notes, 2);
    }

    #[test]
    fn insert_then_remove_a_bar_is_the_identity() {
        let d = doc();
        let (grown, report) = d.insert_bar(DOC.as_bytes(), 1).unwrap();
        assert_eq!(report.new_bar_ids, vec![4, 5]);
        let mid = GpifDocument::parse(&grown).unwrap();
        assert_eq!(mid.master_bars.len(), 3);
        // The new bar is empty, so it contributes no beat instance.
        assert_eq!(mid.graph_stats().beat_instances, 4);
        assert_eq!(mid.master_bars[1].bar_ids, vec![4, 5]);
        let (back, _) = mid.remove_bar(&grown, 1).unwrap();
        assert_eq!(
            String::from_utf8(back).unwrap(),
            DOC,
            "insert then remove must restore the bytes"
        );
    }

    #[test]
    fn beats_can_be_inserted_and_removed_at_a_position() {
        let d = doc();
        let pos = BeatPos { track: 0, master_bar: 0, staff: 0, voice_slot: 0, beat: 1 };
        let (grown, report) = d.insert_beat(DOC.as_bytes(), &pos).unwrap();
        assert_eq!(report.new_beat_id, Some(4), "max id + 1, like Guitar Pro");
        let mid = GpifDocument::parse(&grown).unwrap();
        assert_eq!(mid.voice(0).unwrap().beat_ids, vec![0, 4]);
        assert_eq!(mid.beat(4).unwrap().note_ids, Vec::<Id>::new(), "a new beat is a rest");

        let (back, _) = mid.remove_beat(&grown, &pos).unwrap();
        assert_eq!(String::from_utf8(back).unwrap(), DOC, "insert then remove restores the bytes");
    }

    #[test]
    fn removing_a_beat_that_nothing_else_uses_takes_its_object_with_it() {
        let d = doc();
        let pos = BeatPos { track: 0, master_bar: 0, staff: 0, voice_slot: 0, beat: 0 };
        let (out, report) = d.remove_beat(DOC.as_bytes(), &pos).unwrap();
        assert_eq!(report.collected.beats, vec![0]);
        assert_eq!(report.collected.notes, vec![0]);
        let after = GpifDocument::parse(&out).unwrap();
        assert!(after.beat(0).is_none() && after.note(0).is_none());
        assert_eq!(after.graph_stats().beat_instances, 3);
    }

    #[test]
    fn a_shared_voice_is_cloned_before_it_is_edited() {
        // Two bars name the same voice, so editing it in place would change both.
        // The elements the second bar used to reach are removed as well, because a
        // document with unreachable objects is not a legal starting point.
        let shared = DOC
            .replace(
                "<Bar id=\"2\">\n<Clef>G2</Clef>\n<Voices>2 -1 -1 -1</Voices>",
                "<Bar id=\"2\">\n<Clef>G2</Clef>\n<Voices>0 -1 -1 -1</Voices>",
            )
            .replace("<Voice id=\"2\">\n<Beats>2</Beats>\n</Voice>\n", "")
            .replace(
                "<Beat id=\"2\">\n<Dynamic>MF</Dynamic>\n<Rhythm ref=\"0\" />\n<Notes>2</Notes>\n</Beat>\n",
                "",
            )
            .replace(
                "<Note id=\"2\">\n<Properties>\n<Property name=\"Fret\">\n<Fret>3</Fret>\n</Property>\n</Properties>\n</Note>\n",
                "",
            );
        let d = GpifDocument::parse(shared.as_bytes()).unwrap();
        assert_eq!(d.voice_sharers(0), 2);
        let pos = BeatPos { track: 0, master_bar: 1, staff: 0, voice_slot: 0, beat: 1 };
        let (out, report) = d.insert_beat(shared.as_bytes(), &pos).unwrap();
        let after = GpifDocument::parse(&out).unwrap();
        let clone = report.new_voice_id.expect("a shared voice must be cloned");
        assert_eq!(after.voice(0).unwrap().beat_ids, vec![0], "the original is untouched");
        assert_eq!(after.voice(clone).unwrap().beat_ids, vec![0, 4]);
        assert_eq!(after.bar(2).unwrap().voice_ids[0], clone, "only this bar moves");
        assert_eq!(after.bar(0).unwrap().voice_ids[0], 0);
        // Four positions, one of which now carries two beats: 1+1+2+1.
        assert_eq!(d.graph_stats().beat_instances, 4);
        assert_eq!(after.graph_stats().beat_instances, 5);
    }

    #[test]
    fn tracks_can_be_added_and_removed() {
        let d = doc();
        let (grown, report) = d.insert_track(DOC.as_bytes(), Some(1)).unwrap();
        assert_eq!(report.new_track_id, Some(2));
        let mid = GpifDocument::parse(&grown).unwrap();
        assert_eq!(mid.tracks.len(), 3);
        assert_eq!(mid.total_staves(), 3);
        assert_eq!(mid.master_track.track_ids, vec![0, 1, 2]);
        assert_eq!(mid.master_bars[0].bar_ids, vec![0, 1, 4]);
        assert_eq!(mid.graph_stats().bar_instances, 6);

        let (back, _) = mid.remove_track(&grown, 2).unwrap();
        assert_eq!(String::from_utf8(back).unwrap(), DOC, "insert then remove restores the bytes");
    }

    #[test]
    fn a_duplicated_track_copies_its_instrument() {
        let d = doc();
        let (grown, _) = d.insert_track(DOC.as_bytes(), Some(0)).unwrap();
        let mid = GpifDocument::parse(&grown).unwrap();
        assert_eq!(mid.tracks[2].name.as_deref(), Some("A"), "a track is copied whole");
        assert_eq!(mid.tracks[2].staff_count(), 1);
        assert!(mid.master_bar_width_mismatches().is_empty());
    }


    #[test]
    fn a_plain_add_track_copies_track_zero_as_guitar_pro_does() {
        // Measured on Guitar Pro 8.1.1.17: createTrack with no prototype, in a
        // 3-track score, appends a track byte-identical to track 0 apart from its id.
        let d = doc();
        let (grown, report) = d.insert_track(DOC.as_bytes(), None).unwrap();
        assert_eq!(report.new_track_id, Some(2));
        let mid = GpifDocument::parse(&grown).unwrap();
        assert_eq!(mid.tracks.len(), 3);
        let added = &mid.tracks[2];
        let source = &mid.tracks[0];
        assert_eq!(added.name, source.name, "a copy of track 0, not a factory default");
        assert_eq!(added.short_name, source.short_name);
        assert_eq!(added.color, source.color);
        assert_eq!(added.icon_id, source.icon_id);
        assert_eq!(added.staff_count(), source.staff_count());
        // And field for field, once the id is levelled: that is what the measurement
        // showed (46428 bytes both ways, same InstrumentSet / SystemsLayout / RSE /
        // Sounds / Staves / Automations).
        let mut levelled = added.clone();
        levelled.id = source.id;
        assert_eq!(levelled, *source, "the copy differs from track 0 only in its id");
        let (back, _) = mid.remove_track(&grown, 2).unwrap();
        assert_eq!(String::from_utf8(back).unwrap(), DOC, "insert then remove restores the bytes");
    }

    #[test]
    fn the_factory_default_track_is_available_separately() {
        let d = doc();
        let (grown, report) = d.insert_default_track(DOC.as_bytes()).unwrap();
        assert_eq!(report.new_track_id, Some(2));
        let mid = GpifDocument::parse(&grown).unwrap();
        assert_eq!(mid.tracks.len(), 3);
        let added = &mid.tracks[2];
        assert_eq!(added.name.as_deref(), Some("Steel Guitar"), "the default name, not a neighbour's");
        assert_eq!(added.short_name.as_deref(), Some("s.guit."));
        assert_eq!(added.color, vec![237, 116, 116], "the default colour");
        assert_eq!(added.icon_id.as_deref(), Some("1"));
        assert_eq!(added.playing_style.as_deref(), Some("StringedPick"));
        assert_eq!(added.staff_count(), 1);
        assert!(mid.master_bar_width_mismatches().is_empty());
        // one staff slot per master bar, empty voices, clef borrowed from staff 0
        assert_eq!(mid.master_bars[0].bar_ids.len(), 3);
        assert_eq!(mid.master_bars[1].bar_ids.len(), 3);
        // the default track's own automation sits at bar 0 and is still valid
        assert!(added.automations.iter().all(|a| a.fields.get("Bar").map(|v| v.trim() == "0").unwrap_or(true)));
        let (back, _) = mid.remove_track(&grown, 2).unwrap();
        assert_eq!(String::from_utf8(back).unwrap(), DOC, "insert then remove restores the bytes");
    }

    #[test]
    fn out_of_range_requests_are_refused() {
        let d = doc();
        assert!(d.remove_bar(DOC.as_bytes(), 2).is_err());
        assert!(d.insert_bar(DOC.as_bytes(), 3).is_err());
        assert!(d.remove_track(DOC.as_bytes(), 5).is_err());
        let pos = BeatPos { track: 0, master_bar: 0, staff: 0, voice_slot: 1, beat: 0 };
        assert!(d.remove_beat(DOC.as_bytes(), &pos).is_err(), "an empty slot has no beat");
    }

    #[test]
    fn edits_apply_highest_offset_first_and_merge_inserts() {
        let out = apply_edits(
            b"abcdef",
            vec![
                Edit::Replace { at: 1, len: 2, with: b"X".to_vec() },
                Edit::Insert { at: 4, with: b"1".to_vec() },
                Edit::Insert { at: 4, with: b"2".to_vec() },
            ],
        )
        .unwrap();
        // Offsets are in the *original* coordinates: the insertion at 4 lands
        // before the original byte 4, and the replacement then shifts it right.
        assert_eq!(out, b"aXd12ef", "inserts at one offset keep push order");
    }

    #[test]
    fn an_insertion_inside_a_replacement_is_refused() {
        let err = apply_edits(
            b"abcdef",
            vec![
                Edit::Replace { at: 1, len: 3, with: Vec::new() },
                Edit::Insert { at: 2, with: b"!".to_vec() },
            ],
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("falls inside"), "got: {err}");
    }

    #[test]
    fn the_consistency_check_catches_a_lying_document() {
        // A master bar that lists one id while the score has two staves: the
        // invariant every structural edit is checked against.
        let broken = DOC.replace("<Bars>2 3</Bars>", "<Bars>2</Bars>");
        let d = GpifDocument::parse(broken.as_bytes()).unwrap();
        let err = check_consistency(&d, "test").unwrap_err().to_string();
        assert!(err.contains("one bar id per staff"), "got: {err}");
    }
}
