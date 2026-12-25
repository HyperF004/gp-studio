//! Music notation glyphs (SMuFL) and their drawing metadata.
//!
//! The notation shapes come from the open-source Bravura music font
//! (Steinberg Media Technologies, SIL Open Font License 1.1): the original
//! outlines are embedded as SVG paths in `bravura.rs` so rendering never needs
//! a system font. Clefs, accidentals, rests, time-signature digits, noteheads
//! and flags are real engraved shapes instead of hand-drawn approximations.
//!
//! TAB fret numbers are plain text and are drawn by the SVG serializer; the
//! TAB clef keeps its simple text label.

use crate::bravura;

/// Code points we know how to draw (SMuFL names in the comments).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlyphCode {
    /// U+E06D 6stringTabClef
    TabClef,
    /// U+E050 gClef
    TrebleClef,
    /// U+E062 fClef
    BassClef,
    /// U+E05C cClef
    AltoClef,
    /// U+E080..U+E089 timeSig0..timeSig9
    TimeSig(u8),
    /// U+E260 accidentalFlat
    Flat,
    /// U+E261 accidentalNatural
    Natural,
    /// U+E262 accidentalSharp
    Sharp,
    /// U+E1E7 augmentationDot
    AugDot,
    /// U+E4E3 restWhole
    RestWhole,
    /// U+E4E4 restHalf
    RestHalf,
    /// U+E4E5 restQuarter
    RestQuarter,
    /// U+E4E6 rest8th
    Rest8th,
    /// U+E4E7 rest16th
    Rest16th,
    /// U+E4E8 rest32nd
    Rest32nd,
    /// U+E4E9 rest64th
    Rest64th,
    /// U+E0A2 noteheadWhole
    NoteWhole,
    /// U+E0A3 noteheadHalf
    NoteHalf,
    /// U+E0A4 noteheadBlack
    NoteBlack,
    /// U+E0A9 noteheadXBlack (dead note)
    NoteX,
    TriangleUpBlack,
    HeavyXHat,
    HeavyX,
    DiamondWhite,
    CircleSlash,
    CircleX,
    PercussionClef,
    /// Flags for unbeamed stems (SMuFL flag8thUp .. flag256thDown).
    Flag8Up,
    Flag8Down,
    Flag16Up,
    Flag16Down,
    Flag32Up,
    Flag32Down,
    Flag64Up,
    Flag64Down,
    Flag128Up,
    Flag128Down,
    Flag256Up,
    Flag256Down,
}

impl GlyphCode {
    /// SMuFL code point.
    pub fn code(self) -> u32 {
        match self {
            GlyphCode::TabClef => 0xE06D,
            GlyphCode::TrebleClef => 0xE050,
            GlyphCode::BassClef => 0xE062,
            GlyphCode::AltoClef => 0xE05C,
            GlyphCode::TimeSig(d) => 0xE080 + d as u32,
            GlyphCode::Flat => 0xE260,
            GlyphCode::Natural => 0xE261,
            GlyphCode::Sharp => 0xE262,
            GlyphCode::AugDot => 0xE1E7,
            GlyphCode::RestWhole => 0xE4E3,
            GlyphCode::RestHalf => 0xE4E4,
            GlyphCode::RestQuarter => 0xE4E5,
            GlyphCode::Rest8th => 0xE4E6,
            GlyphCode::Rest16th => 0xE4E7,
            GlyphCode::Rest32nd => 0xE4E8,
            GlyphCode::Rest64th => 0xE4E9,
            GlyphCode::NoteWhole => 0xE0A2,
            GlyphCode::NoteHalf => 0xE0A3,
            GlyphCode::NoteBlack => 0xE0A4,
            GlyphCode::NoteX => 0xE0A9,
            GlyphCode::TriangleUpBlack => 0xE0BE,
            GlyphCode::HeavyXHat => 0xE0F9,
            GlyphCode::HeavyX => 0xE0F8,
            GlyphCode::DiamondWhite => 0xE0DD,
            GlyphCode::CircleSlash => 0xE0F7,
            GlyphCode::CircleX => 0xE0B3,
            GlyphCode::PercussionClef => 0xE069,
            GlyphCode::Flag8Up => 0xE240,
            GlyphCode::Flag8Down => 0xE241,
            GlyphCode::Flag16Up => 0xE242,
            GlyphCode::Flag16Down => 0xE243,
            GlyphCode::Flag32Up => 0xE244,
            GlyphCode::Flag32Down => 0xE245,
            GlyphCode::Flag64Up => 0xE246,
            GlyphCode::Flag64Down => 0xE247,
            GlyphCode::Flag128Up => 0xE248,
            GlyphCode::Flag128Down => 0xE249,
            GlyphCode::Flag256Up => 0xE24A,
            GlyphCode::Flag256Down => 0xE24B,
        }
    }

    /// (ink above, ink below) relative to the reference point, in staff spaces.
    pub fn ink(self) -> (f64, f64) {
        match self {
            GlyphCode::TabClef => (1.6, -5.2),
            GlyphCode::TrebleClef => (4.4, -2.65),
            GlyphCode::BassClef => (1.05, -2.55),
            GlyphCode::AltoClef => (2.03, -2.03),
            GlyphCode::TimeSig(_) => (1.02, -1.02),
            GlyphCode::Flat => (1.23, -1.23),
            GlyphCode::Natural => (1.36, -1.36),
            GlyphCode::Sharp => (1.4, -1.4),
            GlyphCode::AugDot => (0.2, -0.2),
            GlyphCode::RestWhole | GlyphCode::RestHalf => (0.57, -0.57),
            GlyphCode::RestQuarter => (1.5, -1.5),
            GlyphCode::Rest8th => (0.7, -1.01),
            GlyphCode::Rest16th => (0.72, -2.0),
            GlyphCode::Rest32nd => (1.71, -2.0),
            GlyphCode::Rest64th => (1.73, -3.02),
            GlyphCode::NoteWhole => (0.5, -0.5),
            GlyphCode::NoteHalf | GlyphCode::NoteBlack => (0.5, -0.5),
            GlyphCode::NoteX => (0.5, -0.5),
            GlyphCode::TriangleUpBlack => (0.5000, -0.5000),
            GlyphCode::HeavyXHat => (0.7700, -0.7700),
            GlyphCode::HeavyX => (0.5000, -0.5000),
            GlyphCode::DiamondWhite => (0.5640, -0.5640),
            GlyphCode::CircleSlash => (0.5000, -0.5000),
            GlyphCode::CircleX => (0.5000, -0.5000),
            GlyphCode::PercussionClef => (1.0000, -1.0000),
            GlyphCode::Flag8Up | GlyphCode::Flag16Up | GlyphCode::Flag32Up
            | GlyphCode::Flag64Up | GlyphCode::Flag128Up | GlyphCode::Flag256Up => (0.0, -3.25),
            GlyphCode::Flag8Down | GlyphCode::Flag16Down | GlyphCode::Flag32Down
            | GlyphCode::Flag64Down | GlyphCode::Flag128Down | GlyphCode::Flag256Down => (3.25, 0.0),
        }
    }
}

/// How a glyph is drawn. Coordinates are staff spaces, y up.
#[derive(Clone, Copy, Debug)]
pub enum GlyphShape {
    /// One SVG path stroked at the glyph origin.
    Path(&'static str),
    /// A stroked path with its own line weight (in staff spaces).
    StrokedPath(&'static str, f64),
    /// A closed, filled outline (even-odd fill; Bravura outlines).
    FilledPath(&'static str),
    /// (rx, ry) ellipse centred on the origin.
    Ellipse(f64, f64),
    /// A short string rendered with a plain font.
    Text(&'static str),
}

/// One glyph: what to draw and how much horizontal room it needs.
#[derive(Clone, Copy, Debug)]
pub struct Glyph {
    pub code: GlyphCode,
    pub shape: GlyphShape,
    /// Width in staff spaces.
    pub advance: f64,
}

/// Look up how to draw a glyph.
pub fn glyph(code: GlyphCode) -> Glyph {
    use GlyphCode::*;
    let (shape, advance) = match code {
        TabClef => (GlyphShape::Text("TAB"), 1.6),
        TrebleClef => (GlyphShape::FilledPath(bravura::TREBLE_CLEF), 2.684),
        BassClef => (GlyphShape::FilledPath(bravura::BASS_CLEF), 2.736),
        AltoClef => (GlyphShape::FilledPath(bravura::ALTO_CLEF), 2.796),
        TimeSig(d) => {
            let path = match d {
                0 => bravura::TIME_SIG_0,
                1 => bravura::TIME_SIG_1,
                2 => bravura::TIME_SIG_2,
                3 => bravura::TIME_SIG_3,
                4 => bravura::TIME_SIG_4,
                5 => bravura::TIME_SIG_5,
                6 => bravura::TIME_SIG_6,
                7 => bravura::TIME_SIG_7,
                8 => bravura::TIME_SIG_8,
                _ => bravura::TIME_SIG_9,
            };
            (GlyphShape::FilledPath(path), 1.88)
        }
        Flat => (GlyphShape::FilledPath(bravura::FLAT), 0.904),
        Natural => (GlyphShape::FilledPath(bravura::NATURAL), 0.672),
        Sharp => (GlyphShape::FilledPath(bravura::SHARP), 0.996),
        AugDot => (GlyphShape::FilledPath(bravura::AUG_DOT), 0.4),
        RestWhole => (GlyphShape::FilledPath(bravura::REST_WHOLE), 1.132),
        RestHalf => (GlyphShape::FilledPath(bravura::REST_HALF), 1.132),
        RestQuarter => (GlyphShape::FilledPath(bravura::REST_QUARTER), 1.08),
        Rest8th => (GlyphShape::FilledPath(bravura::REST_8TH), 1.0),
        Rest16th => (GlyphShape::FilledPath(bravura::REST_16TH), 1.28),
        Rest32nd => (GlyphShape::FilledPath(bravura::REST_32ND), 1.452),
        Rest64th => (GlyphShape::FilledPath(bravura::REST_64TH), 1.696),
        NoteWhole => (GlyphShape::FilledPath(bravura::NOTE_WHOLE), 1.688),
        NoteHalf => (GlyphShape::FilledPath(bravura::NOTE_HALF), 1.18),
        NoteBlack => (GlyphShape::FilledPath(bravura::NOTE_BLACK), 1.18),
        NoteX => (GlyphShape::FilledPath(bravura::NOTE_X), 1.16),
        TriangleUpBlack => (GlyphShape::FilledPath(bravura::TRIANGLE_UP_BLACK), 1.1720),
        HeavyXHat => (GlyphShape::FilledPath(bravura::HEAVY_XHAT), 1.5400),
        HeavyX => (GlyphShape::FilledPath(bravura::HEAVY_X), 1.5400),
        DiamondWhite => (GlyphShape::FilledPath(bravura::DIAMOND_WHITE), 1.1280),
        CircleSlash => (GlyphShape::FilledPath(bravura::CIRCLE_SLASH), 1.0000),
        CircleX => (GlyphShape::FilledPath(bravura::CIRCLE_X), 0.9960),
        PercussionClef => (GlyphShape::FilledPath(bravura::PERCUSSION_CLEF), 1.5280),
        Flag8Up => (GlyphShape::FilledPath(bravura::FLAG_8TH_UP), 1.056),
        Flag8Down => (GlyphShape::FilledPath(bravura::FLAG_8TH_DOWN), 1.224),
        Flag16Up => (GlyphShape::FilledPath(bravura::FLAG_16TH_UP), 1.116),
        Flag16Down => (GlyphShape::FilledPath(bravura::FLAG_16TH_DOWN), 1.168),
        Flag32Up => (GlyphShape::FilledPath(bravura::FLAG_32ND_UP), 1.048),
        Flag32Down => (GlyphShape::FilledPath(bravura::FLAG_32ND_DOWN), 1.096),
        Flag64Up => (GlyphShape::FilledPath(bravura::FLAG_64TH_UP), 1.048),
        Flag64Down => (GlyphShape::FilledPath(bravura::FLAG_64TH_DOWN), 1.1),
        Flag128Up => (GlyphShape::FilledPath(bravura::FLAG_128TH_UP), 1.036),
        Flag128Down => (GlyphShape::FilledPath(bravura::FLAG_128TH_DOWN), 1.1),
        Flag256Up => (GlyphShape::FilledPath(bravura::FLAG_256TH_UP), 1.072),
        Flag256Down => (GlyphShape::FilledPath(bravura::FLAG_256TH_DOWN), 1.204),
    };
    Glyph { code, shape, advance }
}

/// Rest glyph for a duration in quarter notes.
pub fn rest_for_quarters(duration: f64, dots: i64) -> GlyphCode {
    let base = duration / dot_factor(dots);
    if base >= 4.0 {
        GlyphCode::RestWhole
    } else if base >= 2.0 {
        GlyphCode::RestHalf
    } else if base >= 1.0 {
        GlyphCode::RestQuarter
    } else if base >= 0.5 {
        GlyphCode::Rest8th
    } else if base >= 0.25 {
        GlyphCode::Rest16th
    } else if base >= 0.125 {
        GlyphCode::Rest32nd
    } else {
        GlyphCode::Rest64th
    }
}

/// Notehead glyph for a duration in quarter notes (and its dot count).
pub fn notehead_for_quarters(duration: f64, dots: i64) -> GlyphCode {
    let base = duration / dot_factor(dots);
    if base >= 4.0 {
        GlyphCode::NoteWhole
    } else if base >= 2.0 {
        GlyphCode::NoteHalf
    } else {
        GlyphCode::NoteBlack
    }
}

/// Flag glyph for an unbeamed stem with `beams` levels (1 = eighth .. 6 = 256th).
pub fn flag_for(beams: usize, down: bool) -> Option<GlyphCode> {
    use GlyphCode::*;
    Some(match (beams.clamp(1, 6), down) {
        (1, false) => Flag8Up,
        (1, true) => Flag8Down,
        (2, false) => Flag16Up,
        (2, true) => Flag16Down,
        (3, false) => Flag32Up,
        (3, true) => Flag32Down,
        (4, false) => Flag64Up,
        (4, true) => Flag64Down,
        (5, false) => Flag128Up,
        (5, true) => Flag128Down,
        (6, false) => Flag256Up,
        _ => Flag256Down,
    })
}

fn dot_factor(dots: i64) -> f64 {
    if dots <= 0 {
        1.0
    } else {
        ((1i64 << (dots + 1)) - 1) as f64 / (1i64 << dots) as f64
    }
}
