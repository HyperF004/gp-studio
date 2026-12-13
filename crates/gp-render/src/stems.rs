//! Stem and beam rules, kept in one place so they can be re-tuned without
//! touching the layout.
//!
//! Evidence grade, honestly stated:
//!
//! * **Stem length 3.5 staff spaces** - [推断] the value every engraver uses;
//!   we have no stemmed sample (the only GP8 SVG we can read is a TAB score,
//!   and tablature draws no stems at all - [观测] on out/export/SVG/in#1.svg:
//!   no vertical stroke attached to a notehead, no beams).
//! * **Direction: down when the notehead is above the middle line** -
//!   [推断] the standard rule. GP8 also writes the choice into the file as
//!   <TransposedPitchStemOrientation> on every beat ([观测] present on 122/122
//!   beats of samples/六花救场solo.gp), so the caller should pass the file's own
//!   value and skip the heuristic.
//! * **Beam slope and count** - [推断]: beams are horizontal, one beam per
//!   halving below a quarter note (8th = 1, 16th = 2, 32nd = 3).
//!
//! Every constant here is a [推断] knob, not a measurement, and the acceptance
//! criteria never look at stems: they look at staff lines, barlines and note
//! anchors, all decided in crate::layout.

/// Stem + beam tuning.
#[derive(Clone, Copy, Debug)]
pub struct StemStyle {
    /// Stem length from the notehead centre, in staff spaces.
    pub length_spaces: f64,
    /// Shortest stem before it is flipped to the other side, in staff spaces.
    pub length_min_spaces: f64,
    /// Gap between the notehead edge and the stem, in staff spaces.
    pub offset_spaces: f64,
    /// Distance from the notehead centre to its edge. TAB has no notehead and
    /// sets this to zero so the stem lands exactly on the digit centre.
    pub head_offset_spaces: f64,
    /// Stem / beam stroke width in staff spaces.
    pub stroke_spaces: f64,
    /// Distance between stacked beams, in staff spaces.
    pub beam_gap_spaces: f64,
    /// Beam slope limit (rise / run); 0.0 keeps every beam horizontal.
    pub beam_slope_max: f64,
    /// Use the file's own <TransposedPitchStemOrientation> when present.
    pub trust_file_orientation: bool,
}

impl Default for StemStyle {
    fn default() -> Self {
        StemStyle {
            length_spaces: 3.5,
            length_min_spaces: 3.5,
            offset_spaces: 0.02,
            head_offset_spaces: 0.64,
            stroke_spaces: 0.12,
            beam_gap_spaces: 0.75,
            beam_slope_max: 0.0,
            trust_file_orientation: true,
        }
    }
}

/// Which way a stem points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StemDirection {
    Up,
    Down,
}

impl StemDirection {
    /// Parse the file's own orientation element.
    pub fn from_text(s: &str) -> Option<StemDirection> {
        match s.trim() {
            "Up" | "Upward" => Some(StemDirection::Up),
            "Down" | "Downward" => Some(StemDirection::Down),
            _ => None,
        }
    }

    /// Sign for "grows away from the notehead": +1 up, -1 down.
    pub fn sign(self) -> f64 {
        match self {
            StemDirection::Up => 1.0,
            StemDirection::Down => -1.0,
        }
    }
}

/// Fallback direction from the notehead's position on the staff.
///
/// index is the diatonic position in staff steps (0 = bottom line, 8 = top line
/// of a five-line staff, so 4 is the middle line).
pub fn direction_for_index(index: f64, style: &StemStyle) -> StemDirection {
    let _ = style;
    if !index.is_finite() {
        return StemDirection::Up;
    }
    if index > 4.0 {
        StemDirection::Down
    } else {
        StemDirection::Up
    }
}

/// How many beams a note value gets: 0 for a quarter note and longer.
pub fn beam_count(quarters: f64) -> usize {
    if quarters >= 1.0 - 1e-9 {
        0
    } else if quarters >= 0.5 - 1e-9 {
        1
    } else if quarters >= 0.25 - 1e-9 {
        2
    } else if quarters >= 0.125 - 1e-9 {
        3
    } else {
        4
    }
}

/// One stem to draw: from the notehead to the far end.
#[derive(Clone, Copy, Debug)]
pub struct Stem {
    pub x: f64,
    pub y_notehead: f64,
    pub y_end: f64,
    pub direction: StemDirection,
    pub beams: usize,
}

/// Build a stem from the notehead centre and the staff-space size.
pub fn stem_for(
    x_notehead: f64,
    y_notehead: f64,
    direction: StemDirection,
    quarters: f64,
    space_mm: f64,
    style: &StemStyle,
) -> Stem {
    // `length_spaces` is the actual request. Taking max(length_min) here made
    // the TAB branch's shorter 2.6-space stems silently revert to 3.5.
    let len = style.length_spaces.max(0.5) * space_mm;
    // Up = away from the staff bottom = smaller y in SVG coordinates.
    let dy = -direction.sign() * len;
    // Meet the slanted notehead at its edge instead of floating 0.8 spaces
    // away from its centre.
    let x = x_notehead
        + direction.sign() * (style.head_offset_spaces + style.offset_spaces) * space_mm;
    Stem {
        x,
        y_notehead,
        y_end: y_notehead + dy,
        direction,
        beams: beam_count(quarters),
    }
}
