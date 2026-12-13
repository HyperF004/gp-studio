//! Glyph table: code point -> drawn outline.
//!
//! The code points are the ones GP8 itself uses in its exported SVG
//! (analysis/notes/gpbavura-codepoints.md, [观测] on GPBravuraRegular):
//! U+E06D = 6-string TAB clef, U+E084 = timeSig4, U+E1E7 = augmentation dot,
//! U+E4E3..U+E4E6 = whole/half/quarter/8th rest, U+E260/E262 = flat/sharp.
//! Everything else here is the SMuFL name for the same shape, so a real Bravura
//! outline can be dropped in later without touching the layout code:
//!
//!   1. the layout asks for a GlyphCode,
//!   2. [Glyph] says how to draw it (path / ellipse / text) and how wide it is,
//!   3. [crate::svg] serialises that.
//!
//! The outlines below are HAND-DRAWN approximations in staff-space units with the
//! y axis pointing UP - [推断] 近似, NOT Bravura outlines. They are recognisable,
//! they scale with the staff, and they never move a note: the geometry the
//! acceptance tests look at (staff lines, barlines, note anchors) comes from
//! [crate::layout], not from these shapes.

/// Code points we know how to draw.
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
    /// U+E0A2 noteheadWhole
    NoteWhole,
    /// U+E0A3 noteheadHalf
    NoteHalf,
    /// U+E0A4 noteheadBlack
    NoteBlack,
    /// U+E0A9 noteheadXBlack (dead / ghost)
    NoteX,
}

impl GlyphCode {
    /// SMuFL code point, so a caller can key into a real font later.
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
            GlyphCode::NoteWhole => 0xE0A2,
            GlyphCode::NoteHalf => 0xE0A3,
            GlyphCode::NoteBlack => 0xE0A4,
            GlyphCode::NoteX => 0xE0A9,
        }
    }

    /// (ink above, ink below) the reference point, in staff spaces. Used to keep
    /// glyphs inside their system band; [推断] for every entry without a
    /// measured bbox.
    pub fn ink(self) -> (f64, f64) {
        match self {
            GlyphCode::TabClef => (1.6, -5.2),
            GlyphCode::TrebleClef => (3.0, -2.4),
            GlyphCode::BassClef => (1.7, -1.8),
            GlyphCode::AltoClef => (1.7, -1.8),
            GlyphCode::TimeSig(_) => (2.0, 0.0),
            GlyphCode::Flat => (2.2, -0.9),
            GlyphCode::Natural => (2.1, -0.85),
            GlyphCode::Sharp => (2.2, -0.85),
            GlyphCode::AugDot => (0.6, -0.6),
            GlyphCode::RestWhole | GlyphCode::RestHalf => (0.55, -0.55),
            GlyphCode::RestQuarter => (1.2, -1.2),
            GlyphCode::Rest8th | GlyphCode::Rest16th | GlyphCode::Rest32nd => (1.4, -1.3),
            GlyphCode::NoteWhole | GlyphCode::NoteHalf | GlyphCode::NoteBlack => (0.5, -0.5),
            GlyphCode::NoteX => (0.6, -0.6),
        }
    }
}

/// How a glyph is drawn. Coordinates are staff spaces, y up.
#[derive(Clone, Copy, Debug)]
pub enum GlyphShape {
    /// One SVG path stroked at the glyph origin. Open shapes (clefs,
    /// accidentals, flags and the quarter/eighth rests) must not be filled:
    /// filling their implicit closing chord is what turned the old treble clef
    /// into a black blob.
    Path(&'static str),
    /// A stroked path with its own line weight (in staff spaces). Rest strokes
    /// need more weight than a clef outline or they read as accidental marks.
    StrokedPath(&'static str, f64),
    /// A closed, filled outline. Used for rest blocks and noteheads; hollow
    /// noteheads contain a reversed inner contour and use `evenodd`.
    FilledPath(&'static str),
    /// (rx, ry) ellipse centred on the origin: what a notehead really is.
    Ellipse(f64, f64),
    /// A short string rendered with a plain font (digits, the letters TAB).
    Text(&'static str),
}

/// One glyph: what to draw and how much horizontal room it needs.
#[derive(Clone, Copy, Debug)]
pub struct Glyph {
    pub code: GlyphCode,
    pub shape: GlyphShape,
    /// Width in staff spaces; [推断] from the drawn shape (the real table would
    /// come from the font advance widths).
    pub advance: f64,
}

const TREBLE_CLEF_PATH: &str = "M 0 -2.2 C -0.2 -2.35 -0.35 -2.5 -0.35 -2.75 C -0.35 -3.1 0 -3.3 0.25 -3.3 C 0.55 -3.3 0.8 -3.05 0.8 -2.7 C 0.8 -2.2 0.45 -1.8 0.05 -1.45 C -0.55 -0.95 -1.0 -0.5 -1.0 0.15 C -1.0 1.0 -0.35 1.6 0.45 1.6 C 1.3 1.6 1.85 1.0 1.85 0.25 C 1.85 -0.6 1.2 -1.2 0.35 -1.2 C -0.4 -1.2 -0.95 -0.75 -1.2 -0.2";
const BASS_CLEF_PATH: &str = "M -0.4 1.0 C -0.2 1.55 0.35 1.8 0.75 1.5 C 1.2 1.15 1.15 0.5 0.7 0.15 C 0.35 -0.1 -0.1 -0.2 -0.45 -0.1 M -0.45 -0.1 L -0.45 -1.6";
const ALTO_CLEF_PATH: &str = "M -0.1 1.6 L -0.1 -1.6 M -0.1 0.6 C -0.8 0.6 -1.1 0.2 -1.1 -0.1 C -1.1 -0.5 -0.8 -0.8 -0.1 -0.8 C 0.6 -0.8 0.9 -0.5 0.9 -0.1 C 0.9 0.2 0.6 0.6 -0.1 0.6 Z";
const FLAT_PATH: &str = "M 0 2.2 L 0 -0.9 M 0 -0.9 C 0.55 -0.9 0.85 -0.6 0.85 -0.25 C 0.85 0.15 0.55 0.45 0 -0.05";
const NATURAL_PATH: &str = "M -0.2 2.1 L -0.2 -0.85 M 0.2 0.85 L 0.2 -2.1 M -0.2 0.15 L 0.2 0.6 M -0.2 -0.1 L 0.2 0.35";
const SHARP_PATH: &str = "M -0.15 2.2 L -0.15 -0.85 M 0.15 2.2 L 0.15 -0.85 M -0.45 0.55 L 0.5 0.15 M -0.45 -0.15 L 0.5 -0.55";
// SMuFL rest shapes (U+E4E5..E4E8). Same designs as before, redrawn at the
// standard weight: a quarter rest is a hooked zigzag, an eighth rest is a
// stem with one hook, and 16th/32nd add one/two more hooks.
const REST_QUARTER_PATH: &str = "M 0.30 1.05 L -0.16 0.26 L 0.24 0.00 L -0.22 -0.78 C -0.34 -0.98 -0.12 -1.12 0.06 -1.03";
const REST_8TH_PATH: &str = "M 0.30 0.34 C 0.34 0.66 -0.02 0.82 -0.12 0.58 C -0.20 0.36 0.04 0.18 0.24 0.32 L 0.02 -0.92";
const REST_16TH_PATH: &str = "M 0.30 0.34 C 0.34 0.66 -0.02 0.82 -0.12 0.58 C -0.20 0.36 0.04 0.18 0.24 0.32 L 0.02 -0.92 M 0.20 0.16 C 0.02 0.02 -0.26 0.06 -0.22 0.28";
const REST_32ND_PATH: &str = "M 0.30 0.34 C 0.34 0.66 -0.02 0.82 -0.12 0.58 C -0.20 0.36 0.04 0.18 0.24 0.32 L 0.02 -0.92 M 0.20 0.16 C 0.02 0.02 -0.26 0.06 -0.22 0.28 M 0.20 -0.06 C 0.02 -0.20 -0.26 -0.16 -0.22 0.06";
// The origin is the staff line. A whole rest hangs half a space below it; a
// half rest sits half a space above it. The old +/-0.55 block was more than
// twice as tall as an engraved rest.
const REST_WHOLE_PATH: &str = "M -0.5 0 L 0.5 0 L 0.5 -0.5 L -0.5 -0.5 Z";
const REST_HALF_PATH: &str = "M -0.5 0 L 0.5 0 L 0.5 0.5 L -0.5 0.5 Z";
const NOTE_X_PATH: &str = "M -0.45 0.4 L 0.45 -0.4 M -0.45 -0.4 L 0.45 0.4";

// Slightly slanted noteheads, in staff spaces. The centre remains (0, 0), so
// replacing the old ellipse does not move a NoteAnchor or a playhead stop.
const NOTEHEAD_BLACK_PATH: &str = "M -0.72 -0.10 C -0.72 -0.38 -0.39 -0.52 0.03 -0.48 C 0.43 -0.45 0.72 -0.22 0.72 0.08 C 0.72 0.36 0.40 0.52 -0.02 0.48 C -0.44 0.45 -0.72 0.20 -0.72 -0.10 Z";
const NOTEHEAD_HALF_PATH: &str = concat!(
    "M -0.72 -0.10 C -0.72 -0.38 -0.39 -0.52 0.03 -0.48 C 0.43 -0.45 0.72 -0.22 0.72 0.08 C 0.72 0.36 0.40 0.52 -0.02 0.48 C -0.44 0.45 -0.72 0.20 -0.72 -0.10 Z ",
    "M -0.40 -0.05 C -0.40 -0.20 -0.20 -0.29 0.04 -0.26 C 0.27 -0.24 0.41 -0.12 0.41 0.04 C 0.41 0.19 0.21 0.29 -0.03 0.26 C -0.26 0.24 -0.40 0.10 -0.40 -0.05 Z"
);
const NOTEHEAD_WHOLE_PATH: &str = concat!(
    "M -0.72 -0.10 C -0.72 -0.38 -0.39 -0.52 0.03 -0.48 C 0.43 -0.45 0.72 -0.22 0.72 0.08 C 0.72 0.36 0.40 0.52 -0.02 0.48 C -0.44 0.45 -0.72 0.20 -0.72 -0.10 Z ",
    "M -0.46 -0.05 C -0.46 -0.22 -0.22 -0.31 0.04 -0.28 C 0.30 -0.26 0.46 -0.13 0.46 0.04 C 0.46 0.21 0.24 0.31 -0.03 0.28 C -0.29 0.25 -0.46 0.11 -0.46 -0.05 Z"
);

const DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];

/// Look up how to draw a glyph.
pub fn glyph(code: GlyphCode) -> Glyph {
    let (shape, advance) = match code {
        // GP8 stacks the three letters T-A-B vertically; a text label is the
        // closest cheap approximation and stays inside the clef's ink box.
        GlyphCode::TabClef => (GlyphShape::Text("TAB"), 1.6),
        GlyphCode::TrebleClef => (GlyphShape::Path(TREBLE_CLEF_PATH), 2.6),
        GlyphCode::BassClef => (GlyphShape::Path(BASS_CLEF_PATH), 2.3),
        GlyphCode::AltoClef => (GlyphShape::Path(ALTO_CLEF_PATH), 2.4),
        GlyphCode::TimeSig(d) => (GlyphShape::Text(DIGITS[(d as usize).min(9)]), 1.4),
        GlyphCode::Flat => (GlyphShape::Path(FLAT_PATH), 1.0),
        GlyphCode::Natural => (GlyphShape::Path(NATURAL_PATH), 1.0),
        GlyphCode::Sharp => (GlyphShape::Path(SHARP_PATH), 1.1),
        GlyphCode::AugDot => (GlyphShape::Ellipse(0.16, 0.16), 0.5),
        GlyphCode::RestWhole => (GlyphShape::FilledPath(REST_WHOLE_PATH), 1.0),
        GlyphCode::RestHalf => (GlyphShape::FilledPath(REST_HALF_PATH), 1.0),
        GlyphCode::RestQuarter => (GlyphShape::StrokedPath(REST_QUARTER_PATH, 0.30), 1.1),
        GlyphCode::Rest8th => (GlyphShape::StrokedPath(REST_8TH_PATH, 0.26), 1.1),
        GlyphCode::Rest16th => (GlyphShape::StrokedPath(REST_16TH_PATH, 0.26), 1.1),
        GlyphCode::Rest32nd => (GlyphShape::StrokedPath(REST_32ND_PATH, 0.26), 1.1),
        GlyphCode::NoteWhole => (GlyphShape::FilledPath(NOTEHEAD_WHOLE_PATH), 1.44),
        GlyphCode::NoteHalf => (GlyphShape::FilledPath(NOTEHEAD_HALF_PATH), 1.44),
        GlyphCode::NoteBlack => (GlyphShape::FilledPath(NOTEHEAD_BLACK_PATH), 1.44),
        GlyphCode::NoteX => (GlyphShape::Path(NOTE_X_PATH), 1.2),
    };
    Glyph {
        code,
        shape,
        advance,
    }
}

/// Rest glyph for a duration in quarter notes.
pub fn rest_for_quarters(duration: f64, dots: i64) -> GlyphCode {
    // Pick by written value: a dotted quarter is a quarter rest plus a dot.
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
    } else {
        GlyphCode::Rest32nd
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

fn dot_factor(dots: i64) -> f64 {
    if dots <= 0 {
        1.0
    } else {
        ((1i64 << (dots + 1)) - 1) as f64 / (1i64 << dots) as f64
    }
}
