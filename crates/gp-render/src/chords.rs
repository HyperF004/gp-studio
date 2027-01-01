//! GP chord references belong to a staff. Never resolve a shared beat against
//! the first guitar's diagram collection when displaying another part.
use crate::model::{BeatModel, TrackModel};
use gp_gpif::Element;
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Mode {
    Off,
    #[default]
    Written,
    Recognize,
}

#[derive(Clone, Copy, Debug)]
pub struct Shape {
    pub frets: [i32; 6],
    pub fingers: [u8; 6],
}

pub fn finger_id(name: &str) -> u8 {
    match name.trim() {
        "I" | "Index" | "1" => 1,
        "M" | "Middle" | "2" => 2,
        "A" | "Ring" | "3" => 3,
        "C" | "Little" | "Pinky" | "4" => 4,
        "P" | "Thumb" => 5,
        _ => 0,
    }
}

fn read_shape(d: &Element) -> Option<Shape> {
    if d.attr("stringCount")? != "6" {
        return None;
    }
    let base = d.attr("baseFret").unwrap_or("0").parse::<i32>().ok()?;
    let mut shape = Shape {
        frets: [-1; 6],
        fingers: [0; 6],
    };
    for f in d.children_named("Fret") {
        let string = f.attr("string")?.parse::<usize>().ok()?;
        let fret = f.attr("fret")?.parse::<i32>().ok()?;
        *shape.frets.get_mut(string)? = if fret > 0 {
            fret.checked_add(base)?
        } else {
            fret
        };
    }
    if let Some(hand) = d.child("Fingering") {
        for pos in hand.children_named("Position") {
            let Some(i) = pos
                .attr("string")
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|&i| i < 6)
            else {
                continue;
            };
            shape.fingers[i] = finger_id(pos.attr("finger").unwrap_or_default());
        }
    }
    shape.frets.iter().any(|&f| f >= 0).then_some(shape)
}

pub(crate) fn collection(
    track: &Element,
    staff: Option<&Element>,
    shapes: &mut BTreeMap<String, Shape>,
) -> BTreeMap<String, String> {
    let mut names = BTreeMap::new();
    for owner in std::iter::once(track).chain(staff) {
        let Some(props) = owner.child("Properties") else {
            continue;
        };
        for kind in ["ChordCollection", "DiagramCollection"] {
            for p in props
                .children_named("Property")
                .filter(|p| p.attr("name") == Some(kind))
            {
                let Some(items) = p.child("Items") else {
                    continue;
                };
                for item in items.children_named("Item") {
                    let Some(id) = item.attr("id") else { continue };
                    if let Some(shape) = item.child("Diagram").and_then(read_shape) {
                        shapes.insert(id.trim().into(), shape);
                    }
                    if let Some(name) = item
                        .attr("name")
                        .or_else(|| item.child_text_ref("Name"))
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        names.insert(id.trim().into(), name.into());
                    }
                }
            }
        }
    }
    names
}

// Older GP Studio chord buttons wrote the symbol into FreeText.
pub fn legacy(beat: &BeatModel) -> bool {
    if beat.notes.len() < 2 {
        return false;
    }
    let text = beat.text.trim();
    let Some(root) = text.chars().next() else {
        return false;
    };
    if !matches!(root, 'A'..='G') {
        return false;
    }
    let (text, bass) = text
        .split_once('/')
        .map_or((text, None), |(s, b)| (s, Some(b)));
    if let Some(bass) = bass {
        let mut chars = bass.chars();
        if !matches!(chars.next(), Some('A'..='G')) || !matches!(chars.as_str(), "" | "b" | "#") {
            return false;
        }
    }
    let suffix = text[1..].strip_prefix(['#', 'b']).unwrap_or(&text[1..]);
    matches!(
        suffix,
        "" | "m"
            | "7"
            | "maj7"
            | "m7"
            | "sus2"
            | "sus4"
            | "add9"
            | "dim"
            | "aug"
            | "6"
            | "m6"
            | "9"
            | "5"
    )
}

pub fn name(
    beat: &BeatModel,
    track: &TrackModel,
    slot: usize,
    mode: Mode,
    flats: bool,
) -> Option<String> {
    if mode == Mode::Off {
        return None;
    }
    if let Some(id) = &beat.chord_id {
        if let Some(name) = track.chords.get(&slot).and_then(|c| c.get(id)) {
            return Some(name.clone());
        }
    }
    if legacy(beat) {
        return Some(beat.text.trim().into());
    }
    if mode != Mode::Recognize || track.percussion || beat.slashed || beat.notes.len() < 3 {
        return None;
    }
    let mut mask = 0u16;
    let mut bass = i32::MAX;
    for n in beat.notes.iter().filter(|n| !n.dead && !n.ghost) {
        let pitch = n.midi.or_else(|| {
            track
                .tuning
                .get(n.string as usize)?
                .checked_add(n.fret?)?
                .checked_add(track.capo)
        })?;
        mask |= 1 << pitch.rem_euclid(12);
        bass = bass.min(pitch);
    }
    if !(3..=4).contains(&mask.count_ones()) {
        return None;
    }
    let names = if flats {
        [
            "C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B",
        ]
    } else {
        [
            "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
        ]
    };
    let bass = bass.rem_euclid(12) as usize;
    for offset in 0..12 {
        let root = (bass + offset) % 12;
        // Rotate the twelve pitch classes so that bit 0 is the candidate root.
        let bits = mask as u32;
        let intervals = ((bits | (bits << 12)) >> root) & 0xfff;
        let quality = match intervals {
            145 => "",
            137 => "m",
            73 => "dim",
            273 => "aug",
            1161 => "m7",
            1169 => "7",
            2193 => "maj7",
            1097 => "m7♭5",
            133 if offset == 0 => "sus2",
            161 if offset == 0 => "sus4",
            _ => continue,
        };
        let mut label = format!("{}{quality}", names[root]);
        if root != bass {
            label.push('/');
            label.push_str(names[bass]);
        }
        return Some(label);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::NoteModel;
    #[test]
    fn written_names_win_and_hidden_names_do_not_erase_text() {
        let mut track = TrackModel::default();
        let xml=gp_gpif::xml::parse(br#"<Staff><Properties><Property name="DiagramCollection"><Items><Item id="3" name="G/B"/></Items></Property></Properties></Staff>"#).unwrap();
        track
            .chords
            .insert(2, collection(&xml, None, &mut BTreeMap::new()));
        let mut beat = BeatModel {
            notes: [52, 55, 60]
                .into_iter()
                .map(|midi| NoteModel {
                    midi: Some(midi),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        assert_eq!(
            name(&beat, &track, 2, Mode::Recognize, false).as_deref(),
            Some("C/E")
        );
        beat.chord_id = Some("3".into());
        beat.text = "Chorus".into();
        assert!(!legacy(&beat));
        assert_eq!(
            name(&beat, &track, 2, Mode::Recognize, false).as_deref(),
            Some("G/B")
        );
        assert_eq!(name(&beat, &track, 1, Mode::Written, false), None);
        assert_eq!(name(&beat, &track, 2, Mode::Off, false), None);
    }
}
