//! An id-free fingerprint of the dereferenced score graph.
//!
//! The Rust counterpart of analysis/tools/gpif_canonical.py, and the judge for
//! every structural gate: Guitar Pro renumbers ids whenever it inserts or removes
//! anything (measured; see the M2 section of analysis/rewrite-report.md), so a
//! byte or id comparison between our output and Guitar Pro's own file says
//! nothing. What cannot be renumbered is *what is played where*.
//!
//! One line per beat instance, addressed by track / master bar / staff / voice
//! slot / beat index, carrying values only:
//!
//! T1 MB2 staff0 slot0 beat0 clef=F4 dyn=MF rhythm=Quarter notes=[2:4:42]
//!
//! The field order, the "None" spelling of a missing field and the sorting of the
//! note list are all copied from the Python tool on purpose: the two
//! implementations have to produce byte-identical line lists, so that a gate can
//! compare them directly (and so that the Python side keeps validating this one).

use crate::model::{GpifDocument, Id};

/// Python's None: a missing element prints as the word None, not as an empty
/// string, because "absent" and "empty" are different facts in GPIF.
fn opt(o: Option<&str>) -> String {
    o.unwrap_or("None").to_string()
}

fn prop(note: &crate::model::Note, name: &str, child: &str) -> Option<String> {
    note.property(name)
        .and_then(|p| p.child_text(child))
        .map(|v| v.trim().to_string())
}

/// One position of the walk, or the reason a position could not be walked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// A position that is broken in the document itself; the text is the marker
    /// line the fingerprint prints.
    Broken(String),
    /// A playable position: it names a Bar and a Beat by id.
    Beat {
        track: usize,
        master_bar: usize,
        staff: usize,
        slot: usize,
        beat_index: usize,
        bar: Id,
        beat: Id,
    },
}

/// The walk itself: master bar, then track, then staff, then voice slot, then beat.
///
/// Shared by every fingerprint so that two of them always describe the same
/// positions in the same order, which is what makes them comparable line by line.
pub fn walk(doc: &GpifDocument) -> Vec<Step> {
    let staff_counts = doc.staff_counts();
    let mut offsets = Vec::with_capacity(staff_counts.len());
    let mut acc = 0usize;
    for count in &staff_counts {
        offsets.push(acc);
        acc += count;
    }
    let total: usize = acc;
    let mut steps = Vec::new();
    for (mbi, mb) in doc.master_bars.iter().enumerate() {
        let ids = &mb.bar_ids;
        if ids.len() != total {
            steps.push(Step::Broken(format!(
                "!MB{mbi} width={} total_staves={total}",
                ids.len()
            )));
        }
        for (ti, _track) in doc.tracks.iter().enumerate() {
            let lo = offsets[ti];
            let hi = lo + staff_counts[ti];
            for staff in 0..(hi - lo) {
                let Some(&bid) = ids.get(lo + staff) else {
                    steps.push(Step::Broken(format!(
                        "!T{ti} MB{mbi} staff{staff} missing bar None"
                    )));
                    continue;
                };
                let Some(bar) = doc.bar(bid) else {
                    steps.push(Step::Broken(format!(
                        "!T{ti} MB{mbi} staff{staff} missing bar {bid}"
                    )));
                    continue;
                };
                for (slot, vid) in bar.voice_ids.iter().copied().enumerate() {
                    if vid < 0 {
                        continue;
                    }
                    let Some(voice) = doc.voice(vid) else {
                        steps.push(Step::Broken(format!(
                            "!T{ti} MB{mbi} staff{staff} slot{slot} missing voice {vid}"
                        )));
                        continue;
                    };
                    for (bi, beid) in voice.beat_ids.iter().copied().enumerate() {
                        if doc.beat(beid).is_none() {
                            steps.push(Step::Broken(format!(
                                "!T{ti} MB{mbi} staff{staff} slot{slot} beat{bi} missing {beid}"
                            )));
                            continue;
                        }
                        steps.push(Step::Beat {
                            track: ti,
                            master_bar: mbi,
                            staff,
                            slot,
                            beat_index: bi,
                            bar: bid,
                            beat: beid,
                        });
                    }
                }
            }
        }
    }
    steps
}

/// One line per beat instance, in the model's walk order.
pub fn canonical_lines(doc: &GpifDocument) -> Vec<String> {
    let mut lines = Vec::new();
    for step in walk(doc) {
        let (ti, mbi, staff, slot, bi, bid, beid) = match step {
            Step::Broken(text) => {
                lines.push(text);
                continue;
            }
            Step::Beat { track, master_bar, staff, slot, beat_index, bar, beat } => {
                (track, master_bar, staff, slot, beat_index, bar, beat)
            }
        };
        let Some(bar) = doc.bar(bid) else { continue };
        let Some(beat) = doc.beat(beid) else { continue };
        let rhythm = doc.beat_rhythm(beid).and_then(|r| r.note_value.clone());
        let mut notes: Vec<String> = Vec::new();
        for nid in &beat.note_ids {
            let Some(note) = doc.note(*nid) else {
                notes.push("?".to_string());
                continue;
            };
            let dash = |v: Option<String>| {
                v.filter(|s| !s.is_empty()).unwrap_or_else(|| "-".to_string())
            };
            notes.push(format!(
                "{}:{}:{}",
                dash(prop(note, "String", "String")),
                dash(prop(note, "Fret", "Fret")),
                dash(prop(note, "Midi", "Number")),
            ));
        }
        notes.sort();
        lines.push(format!(
            "T{ti} MB{mbi} staff{staff} slot{slot} beat{bi} clef={} dyn={} rhythm={} notes=[{}]",
            opt(bar.clef.as_deref()),
            opt(beat.dynamic.as_deref()),
            opt(rhythm.as_deref()),
            notes.join(" "),
        ));
    }
    lines
}


/// The canonical line's *editorial* sibling: the same positions, plus every
/// per-beat field the Python oracle drops, so a gate can see the parts of the
/// file that are not "what is played":
///
/// * the three stem orientation fields (the transposed one is a rendering cache
///   that Guitar Pro clears on a bar removal - see structure.rs),
/// * each note's <Tie origin=.. destination=..> flags,
/// * the beat's own <Properties> (pickup volume/tone).
///
/// Kept separate from canonical_lines because that one has to stay byte-identical
/// to analysis/tools/gpif_canonical.py, which is the independent oracle.
pub fn extended_lines(doc: &GpifDocument) -> Vec<String> {
    let mut lines = Vec::new();
    for step in walk(doc) {
        let (ti, mbi, staff, slot, bi, bid, beid) = match step {
            Step::Broken(text) => {
                lines.push(text);
                continue;
            }
            Step::Beat { track, master_bar, staff, slot, beat_index, bar, beat } => {
                (track, master_bar, staff, slot, beat_index, bar, beat)
            }
        };
        let _ = bid;
        let Some(beat) = doc.beat(beid) else { continue };
        let beat_props: Vec<String> = beat
            .properties
            .iter()
            .map(|p| {
                format!(
                    "{}={}",
                    p.name,
                    p.children
                        .iter()
                        .map(|c| c.text.clone())
                        .collect::<Vec<_>>()
                        .join("/"),
                )
            })
            .collect();
        let mut ties: Vec<String> = Vec::new();
        for nid in &beat.note_ids {
            let tie = doc.note(*nid).and_then(|n| n.tie);
            ties.push(match tie {
                None => "-".to_string(),
                Some((o, d)) => format!("{o}:{d}"),
            });
        }
        ties.sort();
        let field = |name: &str| {
            beat.fields
                .get(name)
                .map(String::as_str)
                .unwrap_or("None")
                .to_string()
        };
        lines.push(format!(
            "T{ti} MB{mbi} staff{staff} slot{slot} beat{bi} tpstem={} utstem={} cpstem={} props=[{}] ties=[{}]",
            field("TransposedPitchStemOrientation"),
            field("UserTransposedPitchStemOrientation"),
            field("ConcertPitchStemOrientation"),
            beat_props.join(" "),
            ties.join(" "),
        ));
    }
    lines
}

/// How many note instances the fingerprint records (the "2022" of the report).
pub fn note_instances(lines: &[String]) -> usize {
    lines
        .iter()
        .filter_map(|l| l.find("notes=[").map(|at| &l[at + 7..]))
        .filter_map(|rest| rest.split(']').next())
        .map(|list| list.split_whitespace().filter(|s| !s.is_empty()).count())
        .sum()
}

/// Ids of one kind that no position reaches, for the "no orphans" invariant.
pub fn orphaned(doc: &GpifDocument) -> (Vec<Id>, Vec<Id>, Vec<Id>, Vec<Id>) {
    let mut bars = Vec::new();
    let mut voices = Vec::new();
    let mut beats = Vec::new();
    let mut notes = Vec::new();
    for bars_list in doc.track_bar_ids() {
        for bar_id in &bars_list {
            bars.push(*bar_id);
            let Some(bar) = doc.bar(*bar_id) else { continue };
            for voice_id in bar.live_voice_ids() {
                voices.push(voice_id);
                let Some(voice) = doc.voice(voice_id) else { continue };
                for beat_id in &voice.beat_ids {
                    beats.push(*beat_id);
                    let Some(beat) = doc.beat(*beat_id) else { continue };
                    notes.extend(beat.note_ids.iter().copied());
                }
            }
        }
    }
    let unique = |v: Vec<Id>| {
        let set: std::collections::BTreeSet<Id> = v.into_iter().collect();
        set
    };
    let (rb, rv, rbe, rn) = (unique(bars), unique(voices), unique(beats), unique(notes));
    (
        doc.bars.keys().copied().filter(|k| !rb.contains(k)).collect(),
        doc.voices.keys().copied().filter(|k| !rv.contains(k)).collect(),
        doc.beats.keys().copied().filter(|k| !rbe.contains(k)).collect(),
        doc.notes.keys().copied().filter(|k| !rn.contains(k)).collect(),
    )
}
