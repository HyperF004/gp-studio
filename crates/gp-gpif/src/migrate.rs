//! The data that lives *beside* the beat graph, and has to be migrated when the
//! structure changes.
//!
//! GPIF keeps three kinds of objects that no id list points at, so a structural
//! edit that only rewrites the bar/voice/beat graph leaves them stale:
//!
//! 1. <Automations> - every entry is addressed by <Bar> **and** <Position>;
//!    removing or inserting a master bar shifts every later bar index, and an
//!    entry that pointed at the removed bar no longer has a target.
//! 2. <Tie origin=.. destination=..> on a note - a tie whose *destination* is
//!    deleted dangles: the source note would claim a continuation that no longer
//!    exists.
//! 3. <TransposedPitchStemOrientation> on a beat - a *rendering* field Guitar Pro
//!    recomputes, not music (see the measurement note in structure.rs).
//!
//! Everything here works on the bytes, not on the DOM, for the same reason
//! structure.rs does: a structural edit is a splice, and the splice has to be
//! planned against offsets that the DOM does not carry.

use anyhow::{Context, Result};

use crate::edit::{element_span, find_bytes};
use crate::span::{DocSpans, Span};

/// What an automation remap did, so the caller can report it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutomationReport {
    /// <Automation> entries seen in the whole document.
    pub entries: usize,
    /// Entries whose bar index was rewritten.
    pub rewritten: usize,
    /// Entries dropped because their bar no longer exists.
    pub dropped: usize,
}

/// What a stem reset did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StemReport {
    /// Beats that carry <TransposedPitchStemOrientation> at all.
    pub beats_with_the_field: usize,
    /// Beats whose value was not Undefined and therefore changed.
    pub rewritten: usize,
}

/// One <Automation> entry located in the source.
struct Entry {
    /// Byte range of the whole <Automation>...</Automation> element.
    span: Span,
    /// Byte ranges of the <Bar>/<BarIndex> **value** text inside it.
    values: Vec<(Span, i32)>,
    /// The bar the entry addresses, when it says so.
    bar: Option<i32>,
}

const AUTOMATION_OPEN: &[u8] = b"<Automation>";
const AUTOMATION_CLOSE: &[u8] = b"</Automation>";
const AUTOMATIONS_OPEN: &[u8] = b"<Automations>";
const AUTOMATIONS_CLOSE: &[u8] = b"</Automations>";

/// Plan the edits that move every <Automation> onto the shifted bar grid.
///
/// map(old) -> Some(new) rewrites, None drops the entry. Entries that name a bar
/// through neither <Bar> nor <BarIndex> are left exactly as they are: this
/// function has no opinion about data it does not understand, and inventing one
/// would corrupt documents that use fields this project has not measured.
pub(crate) fn automation_edits(
    xml: &[u8],
    map: &dyn Fn(i32) -> Option<i32>,
    edits: &mut Vec<super::structure::Edit>,
) -> Result<AutomationReport> {
    let mut report = AutomationReport::default();
    let mut at = 0;
    while let Some(open) = find_bytes(xml, AUTOMATIONS_OPEN, at) {
        let close = find_bytes(xml, AUTOMATIONS_CLOSE, open)
            .with_context(|| format!("<Automations> at byte {open} has no close tag"))?;
        for entry in scan_entries(xml, open, close)? {
            report.entries += 1;
            let Some(bar) = entry.bar else { continue };
            match map(bar) {
                Some(new) => {
                    report.rewritten += 1;
                    if new != bar {
                        for (span, value) in &entry.values {
                            if *value == bar {
                                edits.push(super::structure::Edit::Replace {
                                    at: span.0,
                                    len: span.1 - span.0,
                                    with: new.to_string().into_bytes(),
                                });
                            }
                        }
                    }
                }
                None => {
                    report.dropped += 1;
                    edits.push(delete_element(xml, entry.span));
                }
            }
        }
        at = close + 1;
    }
    Ok(report)
}

fn scan_entries(xml: &[u8], from: usize, to: usize) -> Result<Vec<Entry>> {
    let mut out = Vec::new();
    let mut at = from;
    while let Some(open) = find_bytes(xml, AUTOMATION_OPEN, at) {
        if open >= to {
            break;
        }
        let close = find_bytes(xml, AUTOMATION_CLOSE, open)
            .with_context(|| format!("<Automation> at byte {open} has no close tag"))?;
        let span = (open, close + AUTOMATION_CLOSE.len());
        let body = &xml[span.0..span.1];
        let mut values = Vec::new();
        let mut bar = None;
        for (tag, is_bar) in [("Bar", true), ("BarIndex", false)] {
            let open_tag = format!("<{tag}>");
            let close_tag = format!("</{tag}>");
            let mut cursor = 0;
            while let Some(o) = find_bytes(body, open_tag.as_bytes(), cursor) {
                let start = o + open_tag.len();
                let Some(c) = find_bytes(body, close_tag.as_bytes(), start) else { break };
                let text = std::str::from_utf8(&body[start..c]).unwrap_or("").trim();
                if let Ok(v) = text.parse::<i32>() {
                    values.push(((span.0 + start, span.0 + c), v));
                    if is_bar && bar.is_none() {
                        bar = Some(v);
                    }
                }
                cursor = c + close_tag.len();
            }
        }
        out.push(Entry { span, values, bar });
        at = span.1;
    }
    Ok(out)
}

/// Delete an element together with the newline that separates it from the
/// previous sibling, the same convention structure.rs uses.
fn delete_element(xml: &[u8], span: Span) -> super::structure::Edit {
    let at = match span.0.checked_sub(1) {
        Some(i) if xml.get(i) == Some(&b'\n') => i,
        _ => span.0,
    };
    super::structure::Edit::Replace { at, len: span.1 - at, with: Vec::new() }
}

/// Plan the edits that set every beat's <TransposedPitchStemOrientation> to
/// Undefined.
///
/// Measured on Guitar Pro's own save of "remove one master bar"
/// (out/poc/fresh-15.gp): the score has 13 beats with a non-Undefined value
/// before the edit and **0** after, while UserTransposedPitchStemOrientation
/// (the user's own choice) is untouched. The same score after *inserting* a beat
/// (fresh-16.gp) keeps all 13, so this is not a blanket normalisation: it is what
/// the remove-bar path does.
pub(crate) fn stem_reset_edits(
    xml: &[u8],
    spans: &DocSpans,
    keep: &std::collections::BTreeSet<crate::model::Id>,
    edits: &mut Vec<super::structure::Edit>,
) -> Result<StemReport> {
    let mut report = StemReport::default();
    let open = b"<TransposedPitchStemOrientation>";
    let close = b"</TransposedPitchStemOrientation>";
    for id in spans.object_ids("Beats") {
        if !keep.contains(&id) {
            continue; // it is about to be deleted; two edits on one span would clash
        }
        let Some(span) = spans.object("Beats", id) else { continue };
        let body = &xml[span.0..span.1];
        let Some(o) = find_bytes(body, open, 0) else { continue };
        let start = o + open.len();
        let Some(c) = find_bytes(body, close, start) else { continue };
        report.beats_with_the_field += 1;
        if &body[start..c] == b"Undefined" {
            continue;
        }
        report.rewritten += 1;
        edits.push(super::structure::Edit::Replace {
            at: span.0 + start,
            len: c - start,
            with: b"Undefined".to_vec(),
        });
    }
    Ok(report)
}

/// The <Tie ... /> element inside a note, when it has one.
pub fn tie_span(body: &[u8]) -> Option<Span> {
    let at = find_bytes(body, b"<Tie", 0)?;
    element_span(body, at, "Tie")
}

/// A copy of a note element body with its <Tie> removed (and the newline that
/// carried it), or None when the note has no tie.
pub fn strip_tie(body: &[u8]) -> Option<Vec<u8>> {
    let span = tie_span(body)?;
    let mut out = body.to_vec();
    let at = match span.0.checked_sub(1) {
        Some(i) if body.get(i) == Some(&b'\n') => i,
        _ => span.0,
    };
    out.drain(at..span.1);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::super::structure::Edit;
    use super::*;

    fn apply(planned: Vec<Edit>, xml: &str) -> String {
        let mut edits = planned;
        edits.sort_by(|a, b| {
            fn key(e: &Edit) -> usize {
                match e {
                    Edit::Replace { at, .. } => *at,
                    Edit::Insert { at, .. } => *at,
                }
            }
            key(b).cmp(&key(a))
        });
        let mut bytes = xml.as_bytes().to_vec();
        for e in edits {
            if let Edit::Replace { at, len, with } = e {
                bytes.splice(at..at + len, with);
            }
        }
        String::from_utf8(bytes).unwrap()
    }

    const DOC: &str = "<GPIF>\n<MasterTrack>\n<Automations>\n<Automation>\n<Type>Tempo</Type>\n<Bar>4</Bar>\n<Position>0</Position>\n<Value>120 2</Value>\n</Automation>\n<Automation>\n<Type>SyncPoint</Type>\n<Bar>4</Bar>\n<Position>0</Position>\n<Value>\n<BarIndex>4</BarIndex>\n<BarOccurrence>0</BarOccurrence>\n</Value>\n</Automation>\n</Automations>\n</MasterTrack>\n</GPIF>\n";

    #[test]
    fn automation_bars_shift_and_bar_index_moves_with_them() {
        let mut edits = Vec::new();
        let report = automation_edits(DOC.as_bytes(), &|b| Some(b + 1), &mut edits).unwrap();
        assert_eq!(report.entries, 2);
        assert_eq!(report.rewritten, 2);
        let out = apply(edits, DOC);
        assert_eq!(out.matches("<Bar>5</Bar>").count(), 2);
        assert_eq!(out.matches("<BarIndex>5</BarIndex>").count(), 1);
        assert_eq!(out.matches("<BarOccurrence>0</BarOccurrence>").count(), 1, "untouched");
    }

    #[test]
    fn an_automation_that_lost_its_bar_is_dropped_whole() {
        let mut edits = Vec::new();
        let report =
            automation_edits(DOC.as_bytes(), &|b| if b == 4 { None } else { Some(b) }, &mut edits)
                .unwrap();
        assert_eq!(report.dropped, 2);
        let out = apply(edits, DOC);
        assert!(!out.contains("<Automation>"), "both entries are gone: {out}");
        assert!(out.contains("<Automations>\n</Automations>"), "the container stays");
        assert!(out.contains("<MasterTrack>"));
    }

    #[test]
    fn an_entry_without_a_bar_field_is_left_alone() {
        let doc = "<GPIF>\n<Automations>\n<Automation>\n<Type>X</Type>\n<Value>1</Value>\n</Automation>\n</Automations>\n</GPIF>\n";
        let mut edits = Vec::new();
        let report = automation_edits(doc.as_bytes(), &|b| Some(b + 1), &mut edits).unwrap();
        assert_eq!(report.entries, 1);
        assert_eq!(report.rewritten, 0);
        assert!(edits.is_empty());
    }

    #[test]
    fn a_tie_can_be_stripped_without_touching_the_rest_of_the_note() {
        let body = b"<Note id=\"7\">\n<Tie origin=\"true\" destination=\"false\" />\n<InstrumentArticulation>0</InstrumentArticulation>\n</Note>";
        let stripped = strip_tie(body).expect("the note has a tie");
        let text = String::from_utf8(stripped).unwrap();
        assert!(!text.contains("<Tie"), "{text}");
        assert!(text.contains("<InstrumentArticulation>0</InstrumentArticulation>"));
        assert_eq!(text.matches('\n').count(), 2, "the tie's own line went with it");
        assert!(strip_tie(b"<Note id=\"1\">\n<Fret>3</Fret>\n</Note>").is_none());
    }
}
