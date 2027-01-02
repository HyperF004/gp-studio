//! Page geometry: turn (gp_layout widths) + (note-level model) into drawable
//! primitives in millimetres.
//!
//! Contract (identical to gp-layout-lib): **mm, origin = page top-left, x right,
//! y down**. Bar boxes come from gp_layout relative to the body left edge, so
//! every x here adds PageStyle::margin_left_mm.
//!
//! Horizontal geometry is gp-layout's, unchanged:
//!
//!   bar_width = firstBeatOffset + beginBarLineAnchor + header + content + rightMargin
//!   content   = (body_width - sum(fixed)) / bars_in_system      [观测: 0.003 mm on mbv-1]
//!
//! Vertical geometry is NOT calibrated against GP8 yet: the frozen oracle shows
//! system tops at 31.312, 60.816, 93.431, 123.854, 153.793, 185.255, 212.266,
//! 239.652 mm on page 1 of out/export/SVG/in#1.svg, i.e. gaps that vary by up to
//! 5.6 mm because GP8 reserves space per system from its own content metrics.
//! We use the *minimum* observed gap (18.254 mm), so the first two systems land
//! exactly on GP8's y and the rest drift: [未知], see analysis/notes/gp-render-impl.md.

use anyhow::{Context, Result};
use gp_layout::calibrate::system_slices;
use gp_layout::page::{lay_out_system, PageStyle};
use gp_layout::spacing::{grids_per_staff_slot, shares};
use gp_layout::{BarHeader, Rat, Score};

use crate::glyphs::{self, GlyphCode};
use crate::model::{BeatModel, HarmonicType, NoteModel, ScoreModel, SlideData};
use crate::stems::{self, StemStyle};

/// Points per millimetre at the 96 dpi the GP8 SVG export uses.
pub const PX_PER_MM: f64 = 96.0 / 25.4;

/// Which staff to draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StaffChoice {
    Auto,
    Tab,
    Notation,
}
/// Everything the page builder needs.
#[derive(Clone, Debug)]
pub struct RenderOptions {
    pub chords: crate::chords::Mode,
    /// 0-based page index.
    pub page: usize,
    /// Render only this system (index inside the whole score).
    pub only_system: Option<usize>,
    pub staff: StaffChoice,
    /// Render the same string part as vertically aligned notation and TAB.
    pub paired_tab: bool,
    /// Force unpitched engraving for kits identified by the host.
    pub drum_staff: bool,
    /// Tablature line spacing [观测: 2.25 mm = 8.504 px on in#1.svg].
    pub tab_spacing_mm: f64,
    /// Notation staff line spacing [观测: 1.5 mm from out/mbv/pdf_rows.json].
    pub notation_spacing_mm: f64,
    /// Vertical gap between systems [观测: 18.254 mm, the minimum on page 1].
    pub system_gap_mm: f64,
    /// Top staff line of the first system [观测: 31.312 mm on page 1 of
    /// in#1.svg]. GP8 reserves per-system height from its own content metrics
    /// ([未知]), so only the first two systems land exactly; see the notes.
    pub first_system_top_mm: f64,
    /// Baseline of a TAB fret number below its string line
    /// [观测: 0.856 mm = 41.168 - 40.312 mm on in#1.svg].
    pub tab_baseline_mm: f64,
    pub stems: StemStyle,
    /// Draw the bar number above each bar (GP8 does; [观测] digit glyphs at
    /// y = top - 0.75 mm).
    pub bar_numbers: bool,
    /// Build geometry for every system instead of only the requested page. Used
    /// by the oracle test, which needs the whole-score system list to line up
    /// with the PDF's 25 systems.
    pub all_pages: bool,
    /// Content width of a last system that holds a single bar: GP8 does NOT
    /// stretch it to the body width [观测: 14.664 mm of content, 24.680 mm bar,
    /// last system of out/mbv/pdf_rows.json]. Whether the trigger is "last
    /// system" or "only one bar" is [未知] (T-R1 3.2 - the corpus has both at
    /// once); we apply it to "last system with exactly one bar" and record the
    /// value as a one-point calibration, not as a law.
    pub unstretched_content_mm: f64,
    /// Which track to draw (0-based). Its staff slot comes from
    /// [gp_layout::Score::staff_slot_of_track], so a score whose tracks each have
    /// one staff reads this as the track index. The track also decides which
    /// system layout is used and which staff the header is measured from.
    pub track: usize,
    /// Which voice of each bar to draw (0-based). Voices are the four independent
    /// layers of a bar in GPIF; voice 0 is the "main" one. A bar whose selected
    /// voice is absent draws empty, which is the honest result — the file really
    /// has nothing on that layer.
    pub voice: usize,
    /// Horizontal display stretch. `1.0` is the calibrated GP8 geometry (what
    /// every oracle gate checks); above `1.0` widens the body — and the page —
    /// while leaving glyph sizes alone, which is the only way to make dense
    /// bars readable. The player defaults to 1.6 because 16th-note runs at
    /// GP8's own 190 mm body collide when the glyphs are our approximations.
    pub stretch: f64,
    /// Explicit line breaks for responsive/screen rendering. Each entry is
    /// `(first_master_bar, bar_count)` in document order. `None` keeps the
    /// stored TAB systems / automatic notation breaks unchanged.
    pub system_slices: Option<Vec<(usize, usize)>>,
    /// Spread each system's horizontal budget by rhythm density instead of
    /// giving every bar the same width. The weight is the same sqrt-of-gap
    /// law the beat spacing uses, so a dense bar naturally receives more room
    /// and a mostly-empty bar compacts — the way Guitar Pro reflows a screen.
    pub rhythm_justify: bool,
    /// Optional shared rhythm weights indexed by master bar. Multi-track screen
    /// views pass one shared vector so every stacked staff gets identical bar
    /// lines; `None` derives the weight from this track's selected voice.
    pub rhythm_weights: Option<Vec<f64>>,
    /// Internal override for one physical staff of a multi-staff track. `None`
    /// uses the first staff of `track` (the historical single-staff path).
    pub staff_slot: Option<usize>,
    /// Minimum notation system-start header width (base mm, without the
    /// first-bar extra). Grand-staff engraving uses the same floor for both
    /// hands so every barline on the two staves lands on the same x.
    pub notation_header_floor_mm: Option<f64>,
}

impl Default for RenderOptions {
    fn default() -> Self {
        RenderOptions {
            chords: crate::chords::Mode::Written,
            page: 0,
            only_system: None,
            staff: StaffChoice::Auto,
            paired_tab: false,
            drum_staff: false,
            tab_spacing_mm: 2.25,
            notation_spacing_mm: 1.5,
            system_gap_mm: 18.254,
            first_system_top_mm: 31.312,
            tab_baseline_mm: 0.856,
            stems: StemStyle::default(),
            bar_numbers: true,
            all_pages: false,
            unstretched_content_mm: 14.664,
            track: 0,
            voice: 0,
            stretch: 1.0,
            system_slices: None,
            rhythm_justify: false,
            rhythm_weights: None,
            staff_slot: None,
            notation_header_floor_mm: None,
        }
    }
}

/// One drawing primitive. Coordinates in mm unless the variant says otherwise.
#[derive(Clone, Debug)]
pub enum Item {
    Line {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        width_mm: f64,
        class: &'static str,
        data: Vec<(&'static str, String)>,
    },
    Rect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        class: &'static str,
        data: Vec<(&'static str, String)>,
    },
    Ellipse {
        cx: f64,
        cy: f64,
        rx: f64,
        ry: f64,
        filled: bool,
        class: &'static str,
        data: Vec<(&'static str, String)>,
    },
    /// A glyph from the table, drawn by crate::svg.
    Glyph {
        code: GlyphCode,
        x: f64,
        y: f64,
        /// Size of one staff space in mm.
        space_mm: f64,
        rotate_deg: f64,
        class: &'static str,
        data: Vec<(&'static str, String)>,
    },
    /// A plain-text run (TAB fret numbers, bar numbers).
    Text {
        x: f64,
        y: f64,
        size_mm: f64,
        text: String,
        anchor: &'static str,
        class: &'static str,
        data: Vec<(&'static str, String)>,
    },
    /// A tie or slur: a tapered arc between two notes.
    ///
    /// Drawn as a *filled lens* rather than a stroked curve, because that is
    /// what an engraved tie is: thick in the middle, vanishing at both ends.
    /// `bulge_mm` is how far the arc leaves the straight line, signed in page
    /// coordinates (negative = upwards).
    Curve {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        bulge_mm: f64,
        thickness_mm: f64,
        class: &'static str,
        data: Vec<(&'static str, String)>,
    },
    /// A stroked open path (hammer-on/pull-off slur, bend curve).
    Polyline {
        points: Vec<(f64, f64)>,
        width_mm: f64,
        class: &'static str,
        data: Vec<(&'static str, String)>,
    },
    /// A straight dashed line (palm-mute P.M. bracket).
    DashedLine {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        width_mm: f64,
        class: &'static str,
        data: Vec<(&'static str, String)>,
    },
}

/// One placed note: what the residual tests compare against the oracle.
#[derive(Clone, Debug)]
pub struct NoteAnchor {
    pub mb: usize,
    pub system: usize,
    pub beat: usize,
    /// Anchor x: the notehead centre (notation) or the fret-number origin (TAB).
    pub x_mm: f64,
    /// Anchor y: the notehead centre (notation) or the string line (TAB).
    pub y_mm: f64,
    pub string: i32,
    pub fret: Option<i32>,
    /// Sounding MIDI pitch, when the model has one.
    pub midi: Option<i32>,
    /// The second half of a tie must not be re-attacked.
    pub tie_destination: bool,
    pub is_rest: bool,
}

/// One drawn beat of voice 0, as the playhead needs it: where it sits on the
/// page and how long it lasts. `t_sec` is *not* stored here — the tempo map in
/// [crate::timeline] turns durations into a clock, so a speed change never has
/// to re-run the geometry.
#[derive(Clone, Debug)]
pub struct BeatMark {
    pub mb: usize,
    /// Index into the master bar's voice-0 beat list (0-based).
    pub beat: usize,
    /// Left edge of the beat's slot, mm, page coordinates.
    pub x_mm: f64,
    /// Right edge of the beat's slot, mm (where the playhead jumps next).
    pub x_end_mm: f64,
    /// TAB digits are centred in their slot; the player puts the playhead at
    /// the slot midpoint instead of its left edge.
    pub centered: bool,
    /// Offset inside the bar, in quarter notes.
    pub onset: Rat,
    /// Length in quarter notes.
    pub duration: Rat,
    /// True when the beat holds no notes (a rest or an empty slot).
    pub rest: bool,
}

/// One bar of one system.
#[derive(Clone, Debug)]
pub struct BarGeom {
    pub mb: usize,
    pub x_mm: f64,
    pub width_mm: f64,
    pub content_mm: f64,
    pub header_mm: f64,
    /// Beat left edges inside the bar, in mm (page coordinates).
    pub beats: Vec<f64>,
    /// One entry per drawn beat of voice 0, with duration and slot width.
    pub marks: Vec<BeatMark>,
}

/// One system.
#[derive(Clone, Debug)]
pub struct SystemGeom {
    pub index: usize,
    pub page: usize,
    /// Top staff line, mm.
    pub top_mm: f64,
    /// Every staff line's y, mm (top to bottom).
    pub lines_mm: Vec<f64>,
    pub bars: Vec<BarGeom>,
    /// Barline x positions, mm, including the right edge of the last bar.
    pub barlines_mm: Vec<f64>,
    pub notes: Vec<NoteAnchor>,
}

/// A laid-out page.
#[derive(Clone, Debug)]
pub struct Page {
    pub width_mm: f64,
    pub height_mm: f64,
    pub systems: Vec<SystemGeom>,
    pub items: Vec<Item>,
    /// Diagnostics for the report.
    pub staff: Side,
}

/// Which side of the staff a bar was drawn on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Side {
    pub tab: bool,
    pub lines: usize,
    pub space_mm: f64,
}

/// Width of an ordinary (non-final) engraved barline, shared with studio
/// overlays that join the stacked staves of a multi-track view.
pub const BARLINE_W_MM: f64 = 0.24;
const END_BARLINE_W_MM: f64 = 0.50;
const STAFF_LINE_W_MM: f64 = 0.08;

// GPIF repeats the performance dynamic on every beat. Engrave only
// transitions, including a return to mf, independent of page/row breaks.
fn dynamic_marks(
    model: &ScoreModel, slot: usize, voice: usize, start: usize, len: usize,
) -> std::collections::BTreeMap<(usize, usize), &str> {
    let beats = |mb| model.bar_of(mb, slot).and_then(|b| b.voices.get(voice));
    let level = |b: &BeatModel| !b.rest && (!b.notes.is_empty() || b.dead_slapped);
    let mut prev = (0..start).rev().find_map(|mb| {
        beats(mb)?.iter().rev().filter(|b| level(b)).find_map(|b| b.dynamic.as_deref())
    }).unwrap_or("MF");
    let mut marks = std::collections::BTreeMap::new();
    for mb in start..start + len {
        let Some(bar) = beats(mb) else { continue };
        for (bi, beat) in bar.iter().enumerate() {
            if !level(beat) { continue; }
            if let Some(value) = beat.dynamic.as_deref() {
                if !value.eq_ignore_ascii_case(prev) {
                    marks.insert((mb, bi), value);
                    prev = value;
                }
            }
        }
    }
    marks
}

/// Build one page.
pub fn render_page(
    layout: &Score,
    model: &ScoreModel,
    style: &PageStyle,
    opts: &RenderOptions,
) -> Result<Page> {
    let rp = layout.stylesheet.rhythm_power();
    // `stretch` is a display knob only; `1.0` must stay bit-identical to the
    // calibrated geometry every oracle gate checks.
    let stretch = if opts.stretch.is_finite() && opts.stretch > 0.0 {
        opts.stretch
    } else {
        1.0
    };
    let mut style = style
        .clone()
        .with_rhythm_power(rp)
        .with_body_stretch(stretch);

    // Staff and track context are needed up front for standard-notation line
    // breaking (TAB keeps the stored GP8 system layout untouched).
    let staff = resolve_staff(layout, model, opts);
    let lines = staff.lines;
    let space = staff.space_mm;
    let track_model = model.tracks.get(opts.track);
    let tuning: &[i32] = track_model.map(|t| t.tuning.as_slice()).unwrap_or(&[]);
    let transposition = track_model.map(|t| t.transposition).unwrap_or(0);
    // TAB-only imports can retain the preceding piano hand's clef on
    // otherwise hidden guitar staves. Keep one clef throughout a string part.
    let string_clef = track_model.and_then(|track| {
        if track.instrument_type.contains("guitar") { Some("G2") }
        else if track.instrument_type.ends_with("bass") { Some("F4") }
        else { None }
    });
    let is_drum = opts.drum_staff || track_model.map(|t| t.percussion).unwrap_or(false);

    // 1. systems. For TAB, exactly as the file stores them (for the selected
    // track: a multi-track score carries one layout per track). For standard
    // notation, break lines by real engraved symbol widths instead.
    let slot = opts.staff_slot.unwrap_or_else(|| layout.staff_slot_of_track(opts.track));
    let rows = gp_layout::systems::predict(layout, Default::default());
    let layout_ints: Vec<i64> = rows
        .get(opts.track)
        .or_else(|| rows.first())
        .and_then(|r| r.actual.clone().or_else(|| Some(r.predicted.clone())))
        .unwrap_or_default();
    let mut slices = system_slices(&layout_ints);
    // A stored <SystemsLayout> can claim more systems than the score has bars
    // (a file edited by hand, or one copied from a longer score: the MIDI
    // fixtures carry [4, 4, 4, 4] for 4 bars). Those trailing entries would
    // otherwise render as staff-line-only systems with nothing in them, which
    // reads as a broken page rather than as a bad layout list.
    let n_bars = layout.master_bar_count();
    if let Some(custom) = &opts.system_slices {
        // Caller owns the line breaks (responsive screen layout). Keep only
        // in-range, non-empty slices and never let them cross the score end.
        slices = custom
            .iter()
            .filter_map(|(start, len)| {
                if *start >= n_bars || *len == 0 {
                    None
                } else {
                    Some((*start, (*len).min(n_bars - *start)))
                }
            })
            .collect();
    } else if !staff.tab {
        slices = notation_system_slices(
            layout,
            model,
            &style,
            opts,
            space,
            n_bars,
            tuning,
            transposition,
            is_drum,
            slot,
        );
    } else {
        slices.retain(|(start, _)| *start < n_bars);
    }
    if slices.is_empty() {
        anyhow::bail!("no systems in this score");
    }

    // 2. grids (the view's own staff slot, not the cross-track union)
    let grids = grids_per_staff_slot(layout, slot);

    // 4. page assignment (vertical overflow decides the break)
    let body_h = style.body_height_mm();
    let staff_h = space * (lines.saturating_sub(1)) as f64;
    let advance = staff_h + opts.system_gap_mm;
    let first_top = opts.first_system_top_mm;

    let mut tie_ends: Vec<TieEnd> = Vec::new();
    let mut hopo_starts: Vec<HopoPos> = Vec::new();
    let mut hopo_ends: Vec<HopoPos> = Vec::new();
    let mut slide_notes: Vec<SlidePos> = Vec::new();
    let mut page_of = vec![0usize; slices.len()];
    let mut top_of = vec![0f64; slices.len()];
    {
        let mut page = 0usize;
        let mut y = first_top;
        let mut placed_on_page = 0usize;
        for (i, _) in slices.iter().enumerate() {
            if placed_on_page > 0 && y + staff_h > style.margin_top_mm + body_h {
                page += 1;
                y = style.margin_top_mm;
                placed_on_page = 0;
            }
            page_of[i] = page;
            top_of[i] = y;
            y += advance;
            placed_on_page += 1;
        }
    }

    let mut systems: Vec<SystemGeom> = Vec::new();
    let mut items: Vec<Item> = Vec::new();

    for (s, (start, len)) in slices.iter().enumerate() {
        if let Some(only) = opts.only_system {
            if only != s {
                continue;
            }
        }
        if !opts.all_pages && opts.only_system.is_none() && page_of[s] != opts.page {
            continue;
        }
        if *len == 0 {
            continue;
        }

        let dynamics = if (opts.paired_tab && staff.tab)
            || layout.stylesheet.f64("StandardNotation/hideDynamics") == Some(1.) {
            Default::default()
        } else {
            dynamic_marks(model, slot, opts.voice, *start, *len)
        };

        // Keep names on a common baseline. A plain TAB row needs less
        // clearance than a staff with bends, vibrato or a second text lane.
        let chord_gap = if dynamics.is_empty() && staff.tab && opts.chords != crate::chords::Mode::Off
            && (*start..(*start + *len).min(n_bars)).all(|mb| {
                let plain = model.master_bars.get(mb).is_none_or(|m| m.section.is_empty() && m.marks.is_empty());
                plain && model.bar_of(mb,slot).and_then(|b|b.voices.get(opts.voice)).is_none_or(|v|
                    v.iter().all(|b| b.annotations.is_empty() && b.text.is_empty() && b.pick_stroke.is_none()
                        && b.notes.iter().all(|n| n.bend.is_none() && !n.let_ring && n.vibrato==crate::model::Vibrato::None)))
            }) { 5.5 } else { 11.3 };
        // ---- horizontal: fixed sums, then the uniform content budget ----
        let mut hdrs: Vec<BarHeader> = Vec::with_capacity(*len);
        let mut rhythm_weights: Vec<f64> = Vec::with_capacity(*len);
        let mut fixed_sum = 0.0;
        for k in 0..*len {
            let mb = start + k;
            if mb >= n_bars {
                break;
            }
            let hdr = gp_layout::calibrate::bar_header_at(layout, mb, k == 0, slot);
            // Standard notation needs room for a real clef, an optional key
            // signature and stacked time-signature digits. The calibrated
            // 4.041 mm fallback was measured for a compact single-line TAB
            // head and makes notation glyphs collide. Widen only the header
            // (never the glyph size) for notation; TAB keeps its geometry.
            if (!staff.tab || opts.paired_tab) && hdr.system_start {
                let space = opts.notation_spacing_mm;
                let voice = model.bar_of(mb, slot).and_then(|b| b.voices.get(opts.voice));
                let master = model.master_bars.get(mb);
                let time = master.and_then(|m| m.time.as_deref());
                let key = if is_drum { 0 } else { master.map(|m| m.accidentals).unwrap_or(0) };
                let clef = model
                    .bar_of(mb, slot)
                    .and_then(|b| b.clef.clone())
                    .or_else(|| hdr.clef.clone())
                    .unwrap_or_else(|| "G2".to_string());
                let clef = string_clef.map(str::to_owned).unwrap_or(clef);
                let metrics = voice
                    .map(|v| notation_bar_metrics(v, time, &clef, tuning, transposition, is_drum, key, space, opts))
                    .unwrap_or_default();
                let needed_base = notation_header_base_raw(
                    Some(&clef),
                    key,
                    time,
                    space,
                    metrics.first_left_spaces,
                )
                .max(style.system_header_mm)
                .max(opts.notation_header_floor_mm.unwrap_or(0.0));
                let current_base = style.header_mm(&hdr)
                    - if hdr.first_bar_of_score { style.score_start_extra_mm } else { 0.0 };
                if needed_base > current_base {
                    style.set_header(
                        hdr.clef.as_deref(),
                        hdr.accidentals,
                        hdr.time.as_deref(),
                        needed_base,
                    );
                }
            }
            fixed_sum += style.bar_fixed_mm(&hdr, mb + 1 == n_bars);
            hdrs.push(hdr);
            // Prefer the selected voice from the score model: gp-layout's
            // legacy grid cache can lag behind GP8 voice references. The
            // model's performed rational durations are the same values the
            // transport and audio scheduler use.
            let mut weight = opts.rhythm_weights.as_ref().and_then(|w| w.get(mb)).copied().unwrap_or(0.0);
            if weight <= 1e-9 {
                weight = model
                    .bar_of(mb, slot)
                    .and_then(|bar| bar.voices.get(opts.voice))
                    .map(|voice| {
                        voice
                            .iter()
                            .filter(|beat| beat.duration > Rat::ZERO)
                            .map(|beat| beat.duration.to_f64().sqrt())
                            .sum::<f64>()
                    })
                    .unwrap_or(0.0);
            }
            if weight <= 1e-9 {
                weight = grids.get(mb).map(gp_layout::spacing::sqrt_weight).unwrap_or(0.0);
            }
            // A bar with no stored voice is engraved as a full empty measure,
            // which is as wide as a whole-bar rest. Give it that same weight
            // instead of collapsing it to the minimum content width.
            let quarters = model
                .master_bars
                .get(mb)
                .and_then(|m| m.time.as_deref())
                .and_then(parse_time)
                .map(|(num, den)| num as f64 * 4.0 / den.max(1) as f64)
                .unwrap_or(4.0);
            rhythm_weights.push(if weight > 1e-9 { weight } else { quarters.max(0.0).sqrt() });
        }
        let bars_n = hdrs.len();
        let is_last_system = s + 1 == slices.len();
        let content = if opts.rhythm_justify {
            0.0
        } else if staff.tab && is_last_system && bars_n == 1 {
            // The one-bar last system is a calibrated constant, so it does not
            // come from `uniform_content_mm` and needs the stretch applied here.
            opts.unstretched_content_mm * stretch
        } else {
            style.uniform_content_mm(fixed_sum, bars_n)
        };
        let weight_sum: f64 = rhythm_weights.iter().sum::<f64>().max(1e-9);
        let justified_unit = (style.uniform_content_mm(fixed_sum, bars_n) * bars_n as f64) / weight_sum;
        let parts: Vec<(usize, BarHeader, f64, bool)> = hdrs
            .iter()
            .enumerate()
            .map(|(k, hdr)| {
                let mb = start + k;
                let bar_content = if opts.rhythm_justify {
                    justified_unit * rhythm_weights.get(k).copied().unwrap_or(1.0)
                } else {
                    content
                };
                (mb, hdr.clone(), bar_content, mb + 1 == n_bars)
            })
            .collect();
        let boxes = lay_out_system(&style, s, &parts);

        let top = top_of[s];
        let line_ys: Vec<f64> = (0..lines).map(|k| top + k as f64 * space).collect();

        let mut sys = SystemGeom {
            index: s,
            page: page_of[s],
            top_mm: top,
            lines_mm: line_ys.clone(),
            bars: Vec::new(),
            barlines_mm: Vec::new(),
            notes: Vec::new(),
        };

        // ---- staff lines ----
        let x_body_left = style.margin_left_mm;
        let x_body_right = style.margin_left_mm + style.body_width_mm();
        for (k, y) in line_ys.iter().enumerate() {
            items.push(Item::Line {
                x1: x_body_left,
                y1: *y,
                x2: x_body_right,
                y2: *y,
                width_mm: if staff.tab { STAFF_LINE_W_MM } else { 0.13 },
                class: "staff-line",
                data: vec![
                    ("system", s.to_string()),
                    ("line", k.to_string()),
                ],
            });
        }

        // ---- clef / key / time at the system start ----
        let mb0 = start;
        if let Some(mb) = model.master_bars.get(*mb0) {
            let hdr = &hdrs[0];
            let bar_left = x_body_left + boxes[0].x_mm;
            let bottom_y = *line_ys.last().unwrap_or(&top);
            if staff.tab {
                // Modern TAB systems carry no clef/key/time blob. A vertical
                // start barline closes the staff on the left, and the three
                // letters T / A / B are stacked vertically inside the six-line
                // grid — the compact Guitar Pro system-start signature.
                items.push(Item::Rect {
                    x: x_body_left,
                    y: line_ys[0],
                    w: BARLINE_W_MM,
                    h: staff_h,
                    class: "barline",
                    data: vec![("system", s.to_string()), ("mb", mb0.to_string()), ("pos", "left".into())],
                });
                let letters_x = x_body_left + space * 1.52;
                // Scale the three letters with the actual string count: the
                // fractions fill a six-string guitar staff top-to-bottom and
                // also keep a four-string bass TAB neatly inside its grid.
                let letter_size = staff_h * (1.48 / 5.0);
                for (letter, fraction) in [("T", 0.304), ("A", 0.676), ("B", 1.012)] {
                    items.push(Item::Text {
                        x: letters_x,
                        y: top + staff_h * fraction,
                        size_mm: letter_size,
                        text: letter.to_string(),
                        anchor: "middle",
                        class: "tab-clef",
                        data: vec![("system", s.to_string()), ("letter", letter.to_string())],
                    });
                }
            } else {
                // Standard engraved notation: SMuFL clef on its proper staff
                // line, optional key signature, then a stacked time signature.
                // Left barline closes the system (standard practice).
                items.push(Item::Rect {
                    x: x_body_left,
                    y: line_ys[0],
                    w: BARLINE_W_MM,
                    h: staff_h,
                    class: "barline",
                    data: vec![("system", s.to_string()), ("mb", mb0.to_string()), ("pos", "left".into())],
                });
                let first_clef = model
                    .bar_of(*mb0, slot)
                    .and_then(|b| b.clef.clone())
                    .or_else(|| hdr.clef.clone())
                    .unwrap_or_else(|| "G2".to_string());
                let first_clef = string_clef.map(str::to_owned).unwrap_or(first_clef);
                let (clef_code, clef_line) = if is_drum { (GlyphCode::PercussionClef, 4.) } else { clef_details(&first_clef) };
                let clef_x = bar_left + NOTATION_CLEF_PAD * space;
                let clef_y = bottom_y - clef_line * space / 2.0;
                let clef_adv = glyphs::glyph(clef_code).advance;
                items.push(Item::Glyph {
                    code: clef_code,
                    x: clef_x,
                    y: clef_y,
                    space_mm: space,
                    rotate_deg: 0.0,
                    class: "clef",
                    data: vec![("system", s.to_string())],
                });
                let mut cursor = clef_x + (clef_adv + NOTATION_CLEF_GAP) * space;
                if !is_drum && mb.accidentals != 0 {
                    let key_code = if mb.accidentals > 0 { GlyphCode::Sharp } else { GlyphCode::Flat };
                    let key_adv = glyphs::glyph(key_code).advance;
                    let key_step = key_adv * 0.95 * space;
                    let positions = key_positions_for(&first_clef, mb.accidentals);
                    for (i, step) in positions.iter().enumerate() {
                        items.push(Item::Glyph {
                            code: key_code,
                            x: cursor + (i as f64 + 0.5) * key_step,
                            y: bottom_y - *step * space / 2.0,
                            space_mm: space,
                            rotate_deg: 0.0,
                            class: "key-sig",
                            data: vec![("system", s.to_string())],
                        });
                    }
                    cursor += positions.len() as f64 * key_step + NOTATION_KEY_GAP * space;
                }
                if let Some(time) = mb.time.as_deref() {
                    if let Some((num, den)) = parse_time(time) {
                        let time_adv = glyphs::glyph(GlyphCode::TimeSig(num))
                            .advance
                            .max(glyphs::glyph(GlyphCode::TimeSig(den)).advance);
                        let tx = cursor + time_adv * space * 0.5;
                        let mid = top + staff_h / 2.0;
                        items.push(Item::Glyph {
                            code: GlyphCode::TimeSig(num),
                            x: tx,
                            y: mid - space,
                            space_mm: space,
                            rotate_deg: 0.0,
                            class: "time-sig",
                            data: vec![("system", s.to_string()), ("part", "num".into())],
                        });
                        items.push(Item::Glyph {
                            code: GlyphCode::TimeSig(den),
                            x: tx,
                            y: mid + space,
                            space_mm: space,
                            rotate_deg: 0.0,
                            class: "time-sig",
                            data: vec![("system", s.to_string()), ("part", "den".into())],
                        });
                    }
                }
            }
        }

        // ---- bars: barlines, notes, rests, dots, accidentals ----
        for (k, b) in boxes.iter().enumerate() {
            let mb = b.mb;
            let bx = x_body_left + b.x_mm;
            let is_last = mb + 1 == n_bars;

            // beats of voice 0, mapped onto the share law
            let grid = grids.get(mb).cloned().unwrap_or_default();
            let bar_model = model.bar_of(mb, slot);
            // Responsive screen rows use the model's own performed durations
            // for TAB spacing. This keeps every note's written start aligned
            // with its x position (and fixes GP8 voice caches that expose only
            // a subset of onsets); the calibrated default path is untouched.
            let model_grid = if opts.rhythm_justify && staff.tab {
                bar_model.and_then(|bar| bar.voices.get(opts.voice)).and_then(|voice| {
                    let mut onsets = Vec::with_capacity(voice.len());
                    let mut pos = Rat::ZERO;
                    for beat in voice {
                        if beat.duration > Rat::ZERO {
                            onsets.push(pos);
                            pos = pos.add(beat.duration);
                        }
                    }
                    if onsets.is_empty() {
                        None
                    } else {
                        Some(gp_layout::spacing::Grid { onsets, end: pos })
                    }
                })
            } else {
                None
            };
            let slots = shares(model_grid.as_ref().unwrap_or(&grid), rp);
            let x0 = bx + style.first_beat_x_from_bar_left_mm(&hdrs[k]);
            let mut widths = style.beat_widths_mm(b.content_mm, &slots);
            if model_grid.is_some() && !opts.paired_tab {
                if let Some(voice) = bar_model.and_then(|bar| bar.voices.get(opts.voice)) {
                    fit_tab_slots(&mut widths, voice, space);
                }
            }
            let mut beat_x: Vec<f64> = Vec::with_capacity(slots.len());
            {
                let mut acc = x0;
                for w in &widths {
                    beat_x.push(acc);
                    acc += *w;
                }
            }

            let mut marks: Vec<BeatMark> = Vec::new();
            let mut spans: Vec<StemSpan> = Vec::new();
            if let Some(bar) = bar_model {
                let simile = bar.simile.as_deref().map(str::trim).filter(|kind| {
                    matches!(*kind, "Simple" | "FirstOfDouble" | "SecondOfDouble")
                });
                if let Some(kind) = simile {
                    // A double simile is a pair of placeholder bars: the first
                    // is FirstOfDouble and the second SecondOfDouble. The wide
                    // double-repeat symbol straddles their shared barline, so
                    // it must be drawn once for the pair (not as a blank bar
                    // followed by a compact sign in the second bar). When a
                    // row break separates the pair, each rendered half falls
                    // back to a self-contained symbol in its own bar.
                    let row_start = *start;
                    let row_end = (*start + *len).min(n_bars);
                    let follows_first_here = mb > row_start
                        && model.bar_of(mb - 1, slot).and_then(|b| b.simile.as_deref()).map(str::trim) == Some("FirstOfDouble");
                    let second_beside_here = mb + 1 < row_end
                        && model.bar_of(mb + 1, slot).and_then(|b| b.simile.as_deref()).map(str::trim) == Some("SecondOfDouble");
                    let staff_mid_y = (line_ys[0] + line_ys[line_ys.len() - 1]) * 0.5;
                    draw_simile_mark(&mut items, bx, b.width_mm, staff_mid_y, space, mb, kind, second_beside_here, follows_first_here);
                } else if let Some(voice) = bar.voices.get(opts.voice) {
                    let bar_clef = bar
                        .clef
                        .clone()
                        .or_else(|| hdrs.get(k).and_then(|h| h.clef.clone()))
                        .unwrap_or_else(|| "G2".to_string());
                    let bar_clef = string_clef.map(str::to_owned).unwrap_or(bar_clef);
                    let key_alters = model.master_bars.get(mb).map(|m| m.accidentals).unwrap_or(0);
                    // Chromatic spelling/accidental state is scoped to this bar.
                    let mut accidental_state: std::collections::HashMap<(i32, i32), i32> =
                        std::collections::HashMap::new();
                    let stem_dirs = if staff.tab {
                        Vec::new()
                    } else {
                        notation_stem_directions(
                            voice,
                            layout.master_bars.get(mb).and_then(|m| m.time.as_deref()),
                            tuning,
                            transposition,
                            &bar_clef,
                            is_drum,
                            key_alters,
                            space,
                            opts,
                        )
                    };
                    // Standard notation gets engraved beat widths: every slot
                    // at least fits its glyphs (accidentals, flags, dots, rests),
                    // with any surplus spread by duration. The old fixed share
                    // law could allot a 32nd note or rest only 0.6 staff spaces.
                    if !staff.tab || opts.paired_tab {
                        let space = opts.notation_spacing_mm;
                        let time_ctx = model.master_bars.get(mb).and_then(|m| m.time.as_deref());
                        let metrics = notation_bar_metrics(
                            voice, time_ctx, &bar_clef, tuning, transposition, is_drum,
                            key_alters, space, opts,
                        );
                        let required: f64 = metrics.slots_mm.iter().sum();
                        // A single bar may exceed the viewport even on its own line.
                        // Respect its allotted width on both halves of a paired system.
                        let content_mm = b.content_mm.max(0.0);
                        let fit = (content_mm / required.max(1e-9)).min(1.0);
                        let extra = (content_mm - required).max(0.0);
                        let weights: Vec<f64> = voice.iter().map(|bb| bb.duration.to_f64().max(1e-6)).collect();
                        let total_weight: f64 = weights.iter().sum::<f64>().max(1e-9);
                        widths.clear();
                        beat_x.clear();
                        let mut acc = x0;
                        for i in 0..voice.len() {
                            let req = metrics.slots_mm.get(i).copied().unwrap_or(0.0);
                            let w = req * fit + extra * (weights[i] / total_weight);
                            beat_x.push(acc);
                            widths.push(w);
                            acc += w;
                        }
                    }
                    let mut last_chord = None;
                    let mut onset = Rat::ZERO;
                    for (bi, beat) in voice.iter().enumerate() {
                        // TAB finds its slot on the exact onset grid. Notation
                        // indexes the engraved widths computed above directly.
                        let beat_slot = if !staff.tab || opts.paired_tab {
                            beat_x.get(bi).copied().map(|p| (p, p + widths.get(bi).copied().unwrap_or(0.0)))
                        } else {
                            slots
                                .iter()
                                .position(|sl| sl.onset == onset)
                                .and_then(|idx| {
                                    // `beat_x` holds the *absolute* left edge and
                                    // `widths` the slot width, so the right edge is
                                    // `p + w` — not `w` on its own.
                                    beat_x.get(idx).copied().map(|p| {
                                        (p, p + widths.get(idx).copied().unwrap_or(0.0))
                                    })
                                })
                        };
                        let (x, x_end) = match beat_slot {
                            Some(pair) => pair,
                            None => {
                                let px = if grid.end.is_zero() {
                                    x0
                                } else {
                                    x0 + b.content_mm * (onset.to_f64() / grid.end.to_f64())
                                };
                                (px, px)
                            }
                        };
                        if !opts.paired_tab || !staff.tab {
                            let mut labels=beat.annotations.clone();
                            if let Some(m)=model.master_bars.get(mb){
                                if bi==0 {
                                    if mb>0{if let Some((_,bpm))=layout.tempo.iter().find(|(i,_)|*i==mb){labels.push(format!("{bpm:.0} bpm"))}}
                                    if !m.section.is_empty(){labels.push(m.section.clone())}
                                    labels.extend(m.marks.iter().cloned());
                                }
                                if m.fermatas.contains(&onset){
                                    let cx=(x+x_end)*0.5;
                                    let cy=line_ys[0]-space*1.85;
                                    items.push(Item::Glyph{code:GlyphCode::AugDot,x:cx,y:cy,space_mm:space,rotate_deg:0.,class:"fermata-dot",data:vec![]});
                                    items.push(Item::Curve{x1:cx-space*0.85,x2:cx+space*0.85,y1:cy+space*0.1,y2:cy+space*0.1,bulge_mm:-space*0.9,thickness_mm:space*0.13,class:"fermata",data:vec![]});
                                }
                            }
                            for n in &beat.notes {
                                if let Some(v)=n.ornament.as_deref(){
                                    labels.push(match v{"Turn"=>"turn","InvertedTurn"=>"inv.turn","UpperMordent"=>"mord.","LowerMordent"=>"inv.mord.",s=>s}.into())
                                }
                            }
                            if let Some(markers)=track_model.and_then(|t|t.pedals.get(&mb)){
                                let ratio=onset.to_f64()/grid.end.to_f64().max(1e-8);
                                for &(p,down) in markers{
                                    if (p-ratio).abs()<1e-6{labels.push(if down{"Ped."}else{"*"}.into())}
                                }
                            }
                            if let Some(pick)=beat.pick_stroke{labels.push(match pick{crate::model::PickStroke::Up=>"V",crate::model::PickStroke::Down=>"Π"}.to_owned())}
                            if let Some(v) = dynamics.get(&(mb, bi)) {
                                labels.push(v.to_ascii_lowercase());
                            }
                            if !beat.text.is_empty() && !crate::chords::legacy(beat) {
                                labels.push(beat.text.clone());
                            }
                            if let Some(name) = track_model.and_then(|track| crate::chords::name(
                                beat, track, slot, opts.chords, key_alters < 0,
                            )) {
                                if last_chord.as_ref() != Some(&name) {
                                    let cx = if staff.tab || opts.paired_tab { (x+x_end)*0.5 } else { x };
                                    let size = ((x_end-x)*1.45 / name.chars().count().max(1) as f64).clamp(1.6, 2.95);
                                    items.push(Item::Text {
                                        x: cx, y: line_ys[0] - chord_gap, size_mm: size,
                                        text: name.clone(), anchor: "middle", class: "chord-name",
                                        data: vec![("mb", mb.to_string()), ("beat", bi.to_string())],
                                    });
                                    last_chord = Some(name);
                                }
                            }
                            // A chord can carry the same ornament on several strings.
                            let mut unique = Vec::new();
                            for label in labels {
                                if !unique.contains(&label) { unique.push(label); }
                            }
                            let lyric_offset = if staff.tab && beat.tuplet.is_some() { 5.0 } else { 4.5 };
                            for (text,y,class) in [(unique.join(" "),line_ys[0]-space*2.6,"annotation"),
                                (beat.lyric.clone(),line_ys[line_ys.len()-1]+space*lyric_offset,"lyric")] {
                                if !text.is_empty(){items.push(Item::Text{x,y,size_mm:space*0.86,text,anchor:"start",class,
                                    data:vec![("mb",mb.to_string()),("beat",bi.to_string()),("system",s.to_string())]})}
                            }
                        }
                        let x_end_of_beat = x_end;
                        marks.push(BeatMark {
                            mb,
                            beat: bi,
                            x_mm: x,
                            x_end_mm: x_end,
                            centered: staff.tab || opts.paired_tab,
                            onset,
                            duration: beat.duration,
                            rest: beat.rest || beat.notes.is_empty(),
                        });
                        if let Some(span) = draw_beat(
                            &mut items,
                            &mut sys.notes,
                            beat,
                            mb,
                            s,
                            bi,
                            x,
                            x_end_of_beat,
                            onset.to_f64(),
                            &line_ys,
                            space,
                            staff,
                            opts,
                            mb == *start && bi == 0,
                            &bar_clef,
                            tuning,
                            transposition,
                            is_drum,
                            key_alters,
                            stem_dirs.get(bi).copied(),
                            &mut accidental_state,
                            &mut tie_ends,
                            &mut hopo_starts,
                            &mut hopo_ends,
                            &mut slide_notes,
                        ) {
                            spans.push(span);
                        }
                        onset = onset.add(beat.duration);
                    }
                    // Beams need the whole bar's stem ends, so they are drawn
                    // after the beats rather than inside draw_beat.
                    let group = beam_group_quarters(
                        layout
                            .master_bars
                            .get(mb)
                            .and_then(|m| m.time.as_deref()),
                    );
                    draw_beams(voice,&mut items, &spans, group, space, mb, opts, staff.tab);
                    draw_tuplet_marks(
                        &mut items,
                        voice,
                        &spans,
                        &marks,
                        mb,
                        s,
                        space,
                        &line_ys,
                        staff.tab,
                    );
                }
            }

            // barlines: single, end-of-score thicker
            let right = bx + b.width_mm;
            let w = if is_last { END_BARLINE_W_MM } else { BARLINE_W_MM };
            items.push(Item::Rect {
                x: right - w,
                y: line_ys[0],
                w,
                h: staff_h,
                class: "barline",
                data: vec![
                    ("system", s.to_string()),
                    ("mb", mb.to_string()),
                    ("pos", "right".into()),
                ],
            });
            if let Some(m)=model.master_bars.get(mb){
                if let Some(n) = layout.master_bars.get(mb).and_then(|v|v.repeat_count).filter(|&n| m.repeat_end && n>2) {
                    items.push(Item::Text {
                        x:right-0.9, y:line_ys[0]-1.25, size_mm:2.1, text:format!("×{n}"),
                        anchor:"end",class:"repeat-count",data:vec![("mb",mb.to_string())],
                    });
                }
                for (edge,dir,repeat) in [(bx,1.,m.repeat_start),(right,-1.,m.repeat_end)]{
                    if repeat || (dir<0. && m.double_bar){
                        items.push(Item::Rect{x:edge+dir*space*0.42-w*0.5,y:line_ys[0],w:BARLINE_W_MM,h:staff_h,class:"double-bar",data:vec![("mb",mb.to_string())]});
                    }
                    if repeat{
                        let mid=line_ys[0]+staff_h*0.5;
                        let gap=if line_ys.len()%2==0{space}else{space*0.5};
                        for y in [mid-gap,mid+gap]{
                            items.push(Item::Glyph{code:GlyphCode::AugDot,x:edge+dir*space*0.95,y,space_mm:space,rotate_deg:0.,class:"repeat-dot",data:vec![("mb",mb.to_string())]});
                        }
                    }
                }
            }
            sys.barlines_mm.push(right);

            // bar number above the staff [观测: 0.75 mm above the top line]
            if opts.bar_numbers {
                items.push(Item::Text {
                    x: bx + 0.2,
                    y: line_ys[0] - 0.75,
                    size_mm: 1.6,
                    text: (mb + 1).to_string(),
                    anchor: "start",
                    class: "bar-number",
                    data: vec![("mb", mb.to_string())],
                });
            }

            sys.bars.push(BarGeom {
                mb,
                x_mm: bx,
                width_mm: b.width_mm,
                content_mm: b.content_mm,
                header_mm: b.header_mm,
                beats: beat_x,
                marks,
            });
        }

        // No barline is drawn at the system's left edge: GP8 starts the staff
        // lines there instead ([观测] systems 0-2 of in#1.svg carry exactly one
        // barline rect per bar, none at the body's left margin).
        if staff.tab || !opts.paired_tab {
            crate::expression::draw_system(&mut items, &sys, model, slot, opts.voice, space, &layout.stylesheet);
        }
        systems.push(sys);
    }

    // Ties are resolved once the whole page exists: they cross barlines and
    // systems, so they cannot be drawn beat by beat.
    draw_ties(&mut items, &tie_ends, space);
    draw_hopo_arcs(&mut items, &hopo_starts, &hopo_ends, space);
    draw_slides(&mut items, &slide_notes, space);

    Ok(Page {
        width_mm: style.page_w_mm,
        height_mm: style.page_h_mm,
        systems,
        items,
        staff,
    })
}

/// Vertical distance between the top lines of adjacent staves in a piano
/// grand staff. Studio notation strips reserve this much extra height.
pub const GRAND_STAFF_SHIFT_MM: f64 = 15.0;
/// Leave room for lower ledger lines and the TAB technique lane between staves.
pub const PAIRED_TAB_SHIFT_MM: f64 = 23.0;

/// Physical staff slots owned by one track. A normal instrument has one; the
/// acoustic piano in a GP8 score owns two (treble right hand, bass left hand).
pub fn staff_slots_of_track(layout: &Score, track: usize) -> Vec<usize> {
    let mut first = 0usize;
    for (i, t) in layout.tracks.iter().enumerate() {
        let n = t.staves.max(1);
        if i == track { return (first..first + n).collect(); }
        first += n;
    }
    vec![layout.staff_slot_of_track(track)]
}

fn shift_item_y(item: &mut Item, dy: f64) {
    match item {
        Item::Line { y1, y2, .. } | Item::DashedLine { y1, y2, .. } => { *y1 += dy; *y2 += dy; }
        Item::Rect { y, .. } | Item::Glyph { y, .. } | Item::Text { y, .. } => *y += dy,
        Item::Ellipse { cy, .. } => *cy += dy,
        Item::Curve { y1, y2, .. } => { *y1 += dy; *y2 += dy; }
        Item::Polyline { points, .. } => for (_, y) in points { *y += dy; },
    }
}

fn brace_points(x: f64, top: f64, bottom: f64) -> Vec<(f64, f64)> {
    let mid = (top + bottom) * 0.5;
    let half = (bottom - top) * 0.5;
    let cubic = |p: [(f64, f64); 4], t: f64| -> (f64, f64) {
        let u = 1.0 - t;
        let w0 = u * u * u; let w1 = 3.0 * u * u * t; let w2 = 3.0 * u * t * t; let w3 = t * t * t;
        (w0 * p[0].0 + w1 * p[1].0 + w2 * p[2].0 + w3 * p[3].0, w0 * p[0].1 + w1 * p[1].1 + w2 * p[2].1 + w3 * p[3].1)
    };
    // Curly brace: right tip at the top, convex upper lobe, then the waist
    // sweeps left to the centre point. The lower half mirrors it exactly.
    let a = [(x + 1.24, top), (x + 0.20, top + half * 0.02), (x + 1.02, top + half * 0.30), (x + 0.24, top + half * 0.52)];
    let b = [a[3], (x - 0.22, top + half * 0.72), (x + 0.18, top + half * 0.91), (x - 0.82, mid)];
    let mut up = Vec::with_capacity(27);
    for i in 0..=13 { up.push(cubic(a, i as f64 / 13.0)); }
    for i in 1..=13 { up.push(cubic(b, i as f64 / 13.0)); }
    let mut pts = up.clone();
    for (px, py) in up.iter().rev().skip(1) { pts.push((*px, 2.0 * mid - *py)); }
    pts
}

/// Engrave every staff of a multi-staff track (GP8 grand-staff piano) into one
/// notation row. Both hands are laid out with the same slices, shared rhythm
/// weights and unified header width, then stacked vertically with continuous
/// barlines and a brace. For ordinary one-staff instruments this is exactly
/// [render_page]. Callers supply `system_slices` and a single `only_system`,
/// as the responsive studio engraver does.
pub fn render_grand_page(
    layout: &Score,
    model: &ScoreModel,
    style: &PageStyle,
    opts: &RenderOptions,
) -> Result<Page> {
    let mut slots = staff_slots_of_track(layout, opts.track);
    if opts.paired_tab {
        let slot = slots[0];
        slots = vec![slot, slot];
    }
    if slots.len() <= 1 || opts.staff == StaffChoice::Tab { return render_page(layout, model, style, opts); }
    anyhow::ensure!(opts.system_slices.is_some(), "grand-staff rendering needs caller-owned system slices");
    anyhow::ensure!(opts.only_system.is_some(), "grand-staff rendering lays out one requested system row at a time");
    let step = if opts.paired_tab { PAIRED_TAB_SHIFT_MM } else { GRAND_STAFF_SHIFT_MM };
    let shift = step * (slots.len() - 1) as f64;
    anyhow::ensure!(style.page_h_mm > shift + 8.0, "grand-staff page is too short for {} staves", slots.len());
    let mut part_style = style.clone();
    part_style.page_h_mm = style.page_h_mm - shift;
    let mut part_opts = opts.clone();
    if part_opts.rhythm_justify && part_opts.rhythm_weights.is_none() {
        let n = layout.master_bar_count();
        let mut weights = vec![0.0f64; n];
        for mb in 0..n {
            let mut best = 0.0f64;
            for &slot in &slots {
                if let Some(voice) = model.bar_of(mb, slot).and_then(|b| b.voices.get(opts.voice)) {
                    best = best.max(voice.iter().filter(|b| b.duration > Rat::ZERO).map(|b| b.duration.to_f64().sqrt()).sum::<f64>());
                }
            }
            weights[mb] = if best > 1e-9 { best } else { 2.0 };
        }
        part_opts.rhythm_weights = Some(weights);
    }
    // First pass calibrates each hand's notation header independently.
    let mut parts: Vec<Page> = Vec::with_capacity(slots.len());
    for (k, &slot) in slots.iter().enumerate() {
        if opts.paired_tab {
            part_opts.staff = if k == 0 { StaffChoice::Notation } else { StaffChoice::Tab };
        }
        part_opts.staff_slot = Some(slot);
        part_opts.notation_header_floor_mm = None;
        parts.push(render_page(layout, model, &part_style, &part_opts)?);
    }
    // A grand staff needs one shared header column: whichever hand needs more
    // room (clef/key/time/accidental clearance) dictates the first beat x for
    // both. Re-render both with that common base so bar lines stay aligned.
    let mut floor = 0.0f64;
    for part in &parts {
        if let Some(first) = part.systems.first().and_then(|s| s.bars.first()) {
            let extra = if first.mb == 0 { part_style.score_start_extra_mm } else { 0.0 };
            floor = floor.max(first.header_mm - extra);
        }
    }
    if floor > 0.0 && !opts.paired_tab {
        part_opts.notation_header_floor_mm = Some(floor);
        for (k, &slot) in slots.iter().enumerate() {
            part_opts.staff_slot = Some(slot);
            parts[k] = render_page(layout, model, &part_style, &part_opts)?;
        }
    }
    let mut it = parts.into_iter();
    let mut combined = it.next().context("grand staff has no upper staff")?;
    anyhow::ensure!(combined.systems.len() == 1, "grand-staff row contains exactly one requested system");
    if opts.paired_tab {
        // Both staves describe the same performance. Keep the upper staff's
        // slurs, ties and staccato dots, but print guitar instructions once,
        // next to the TAB fingering. Standalone notation is unchanged.
        combined.items.retain(|item| !matches!(item,
            Item::Text { class: "palm-mute" | "technique" | "beat-technique" | "bend-label", .. }
            | Item::DashedLine { class: "palm-mute-line", .. }
            | Item::Line { class: "palm-mute-tick", .. }
            | Item::Polyline { class: "bend" | "bend-arrow", .. }
        ));
    }
    let sys_index = combined.systems[0].index;
    let page_index = combined.systems[0].page;
    let upper_bottom = *combined.systems[0].lines_mm.last().context("upper staff has no lines")?;
    let barline_xs = combined.systems[0].barlines_mm.clone();
    let x_left = part_style.margin_left_mm;
    let mut previous_bottom = upper_bottom;
    let mut lower_tops: Vec<(f64, f64)> = Vec::new(); // (top line of lower staff, bottom line of previous staff)
    for (k, mut part) in it.enumerate() {
        anyhow::ensure!(part.systems.len() == 1, "grand-staff row contains exactly one requested system");
        let dy = step * (k + 1) as f64;
        // Measure numbers annotate the system once, above the top staff only.
        part.items.retain(|it| !matches!(it, Item::Text { class: "bar-number", .. }));
        for item in &mut part.items { shift_item_y(item, dy); }
        let lower = &mut part.systems[0];
        for y in &mut lower.lines_mm { *y += dy; }
        for note in &mut lower.notes { note.y_mm += dy; }
        lower.page = page_index;
        let lower_top = *lower.lines_mm.first().context("lower staff has no lines")?;
        let lower_bottom = *lower.lines_mm.last().unwrap_or(&lower_top);
        lower_tops.push((lower_top, previous_bottom));
        previous_bottom = lower_bottom;
        combined.systems[0].lines_mm.extend(lower.lines_mm.iter().copied());
        combined.systems[0].notes.extend(lower.notes.iter().cloned());
        combined.items.extend(part.items);
    }
    // Join both staves with continuous barlines at the left edge and at every
    // engraved barline, keeping the heavier final bar of the score heavier.
    let mut all_x = vec![x_left]; all_x.extend(barline_xs.iter().copied());
    for (gi, &x) in all_x.iter().enumerate() {
        let w = if gi + 1 == all_x.len() { END_BARLINE_W_MM } else { BARLINE_W_MM };
        for (li, &(lower_top, upper_prev_bottom)) in lower_tops.iter().enumerate() {
            combined.items.push(Item::Rect {
                x: x - w, y: upper_prev_bottom, w, h: (lower_top - upper_prev_bottom).max(0.0),
                class: "barline",
                data: vec![("system", sys_index.to_string()), ("pos", "grand-join".into()), ("staff", (li + 1).to_string())],
            });
        }
    }
    let grand_top = combined.systems[0].lines_mm.first().copied().unwrap_or(part_style.margin_top_mm);
    let grand_bottom = *combined.systems[0].lines_mm.last().unwrap_or(&previous_bottom);
    combined.items.push(Item::Polyline {
        points: brace_points(x_left - 1.30, grand_top - 0.15, grand_bottom + 0.15),
        width_mm: 0.34,
        class: "brace",
        data: vec![("system", sys_index.to_string()), ("kind", "grand-staff".into())],
    });
    combined.height_mm = style.page_h_mm;
    Ok(combined)
}

/// One end of a tie. Collected while drawing, paired after the whole page is
/// laid out — a tie routinely crosses a barline, so it cannot be resolved inside
/// `draw_beat`.
#[derive(Clone, Debug)]
pub struct TieEnd {
    /// What a tie connects: the string in tablature, the written pitch in
    /// notation. Two notes tie only when this matches [观测: every tie in the
    /// corpus joins the same string].
    pub key: String,
    pub x_start: f64,
    /// Right edge of the glyph itself — the fret text or the notehead. The arc
    /// starts here, not at the slot edge, which is far too wide.
    pub x_glyph_end: f64,
    /// Slot right edge (kept for the report; not used to place the arc).
    pub slot_end: f64,
    pub y: f64,
    pub is_origin: bool,
    pub is_destination: bool,
    /// Ties curve away from the stem.
    pub stem_up: bool,
    pub mb: usize,
    pub beat: usize,
}

/// Where a beat's stem ended, so the bar can connect neighbours with beams.
#[derive(Clone, Copy, Debug)]
pub struct StemSpan {
    pub beat: usize,
    pub x: f64,
    pub y_end: f64,
    pub direction: stems::StemDirection,
    pub beams: usize,
    /// Offset inside the bar, in quarter notes — used to beam notes that belong
    /// to the same beat of the bar.
    pub onset: f64,
}

/// TAB beat geometry: the number+stem group is centred in the slot, so the
/// playhead mark must move with it. Returns (text_x, block_width, anchor_y).
fn tab_block_metrics(beat: &BeatModel, x: f64, x_end: f64, space: f64, line_ys: &[f64]) -> (f64, f64, f64) {
    let widest = beat
        .notes
        .iter()
        .map(|n| fret_width(n, space))
        .fold(0.0, f64::max);
    let widest = if circled_tab_value(beat) {
        2.0 * long_fret_radius(&beat.notes[0], space)
    } else { widest };
    let slot = (x_end - x).max(0.0);
    let anchor_y = beat
        .notes
        .iter()
        .filter_map(|n| line_ys.get(tab_line(n.string, line_ys.len())).copied())
        .fold(f64::MIN, f64::max);
    // The text is drawn with text-anchor=middle, so this IS the glyph centre.
    (x + slot * 0.5, widest, anchor_y)
}
/// How far a rhythmic-slash notehead reaches from its centre: lower-left to
/// upper-right, in staff spaces.
const SLASH_TIP_X_SPACES: f64 = 0.38;
const SLASH_TIP_Y_SPACES: f64 = 0.58;
const SLASH_STEM_LENGTH_SPACES: f64 = 3.5;

/// Point where a rhythmic slash meets its stem. A down-stem (also every TAB
/// slash stem) grows from the lower-left tip; an up-stem leaves the upper-right
/// tip. The notehead and stem share this exact point, so round line caps close
/// the junction instead of leaving white space between them.
fn slash_stem_tip(slash_x: f64, slash_y: f64, space: f64, upper_right: bool) -> (f64, f64) {
    let sx = if upper_right { 1.0 } else { -1.0 };
    let sy = if upper_right { -1.0 } else { 1.0 };
    (slash_x + sx * SLASH_TIP_X_SPACES * space, slash_y + sy * SLASH_TIP_Y_SPACES * space)
}

/// Standalone technique letter next to a note. Hammer-on/pull-off letters are
/// drawn above their connecting slur by draw_hopo_arcs instead.
fn technique_label(n: &NoteModel) -> Option<&'static str> {
    if let Some(harmonic) = n.harmonic.as_ref() {
        Some(harmonic.kind.label())
    } else if n.trill.is_some() {
        Some("tr")
    } else if n.left_tapped {
        Some("LH")
    } else if n.tapped {
        Some("T")
    } else {
        None
    }
}

// Render detached notes as real ink, independent of font punctuation metrics.
fn staccato_dot(items: &mut Vec<Item>, cx: f64, cy: f64, space: f64,
                system: usize, mb: usize, beat: usize, string: i32) {
    let radius = 0.19 * space;
    items.push(Item::Ellipse {
        cx, cy, rx: radius, ry: radius, filled: true, class: "staccato-dot",
        data: vec![("system", system.to_string()), ("mb", mb.to_string()),
                   ("beat", beat.to_string()), ("string", string.to_string())],
    });
}

/// Overhead text combines the main technique with engraving accents. GPIF's
/// `<Accent>` uses a dot for staccato, wedge for staccatissimo, >/^ accents and
/// a tenuto dash; these plain-text equivalents avoid missing music-font glyphs.
fn overhead_label(n: &NoteModel) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(primary) = technique_label(n) { parts.push(primary.to_string()); }
    let accent = n.accent;
    if !accent.is_empty() {
        let mut mark = String::new();
        if accent.is_staccatissimo() { mark.push_str("''"); }
        if accent.is_strong() { mark.push('^'); }
        else if accent.is_accent() { mark.push('>'); }
        if accent.is_tenuto() { mark.push('-'); }
        if !mark.is_empty() { parts.push(mark); }
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Position of one end of a hammer-on / pull-off slur.
#[derive(Clone, Debug)]
struct HopoPos {
    mb: usize,
    string: i32,
    x: f64,
    y: f64,
    /// Top line of the six-line TAB staff. `Some` means the H/P/T label is
    /// engraved above the complete grid instead of between its string lines.
    staff_top: Option<f64>,
    mark: Option<&'static str>,
    /// A tapped origin already carries the standalone "T" above its note;
    /// an extra pull-off/hammer-on letter over the same slur would collide.
    tapped: bool,
}

/// Screen position of one engraved note, used after every beat is drawn to
/// connect slides to the next note on their string. `x`/`y` are the visual
/// centre of the fret digits or notehead; `half_w` keeps strokes out of ink.
#[derive(Clone, Debug)]
struct SlidePos {
    system: usize,
    mb: usize,
    beat: usize,
    string: i32,
    x: f64,
    y: f64,
    half_w: f64,
    tab: bool,
    midi: Option<i32>,
    slide: Option<SlideData>,
}

fn slide_paint_data(pos: &SlidePos, kind: &str, to: Option<&SlidePos>) -> Vec<(&'static str, String)> {
    let mut data = vec![
        ("system", pos.system.to_string()),
        ("mb", pos.mb.to_string()),
        ("beat", pos.beat.to_string()),
        ("string", pos.string.to_string()),
        ("kind", kind.to_string()),
    ];
    if let Some(target) = to {
        data.push(("to-mb", target.mb.to_string()));
        data.push(("to-beat", target.beat.to_string()));
    }
    data
}

/// Fine engraving weight for slide slashes and scrapes. They are directional
/// annotations beside the fret numbers, not melody noteheads: a heavy stroke
/// visually competes with the digits and chord stacks, so keep them much finer
/// than the fret ink while remaining crisp at normal zoom.
fn slide_stroke_width(space: f64) -> f64 {
    (space * 0.085).max(0.16)
}

fn push_slide_stroke(
    items: &mut Vec<Item>,
    points: Vec<(f64, f64)>,
    width_mm: f64,
    class: &'static str,
    data: Vec<(&'static str, String)>,
) {
    items.push(Item::Polyline { points, width_mm, class, data });
}

/// A short diagonal slash in the free space to the left of a note:
/// `/` enters from a lower fret, `\` enters from a higher fret.
fn push_slide_entry(items: &mut Vec<Item>, pos: &SlidePos, up_right: bool, kind: &str, space: f64) {
    let dy = space * 0.42;
    let run = space * 0.66;
    let x1 = pos.x - pos.half_w - space * 0.04;
    let x0 = x1 - run;
    let points = if up_right {
        vec![(x0, pos.y + dy), (x1, pos.y - dy)]
    } else {
        vec![(x0, pos.y - dy), (x1, pos.y + dy)]
    };
    push_slide_stroke(items, points, slide_stroke_width(space), "slide-in", slide_paint_data(pos, kind, None));
}

/// A diagonal tail to the right of a note: rising for a slide out upwards,
/// falling for a slide out downwards.
fn push_slide_exit(items: &mut Vec<Item>, pos: &SlidePos, up_right: bool, kind: &str, space: f64) {
    let dy = space * 0.42;
    let run = space * 0.76;
    let x0 = pos.x + pos.half_w + space * 0.04;
    let x1 = x0 + run;
    let points = if up_right {
        vec![(x0, pos.y + dy), (x1, pos.y - dy)]
    } else {
        vec![(x0, pos.y - dy), (x1, pos.y + dy)]
    };
    push_slide_stroke(items, points, slide_stroke_width(space), "slide-out", slide_paint_data(pos, kind, None));
}

/// Pick scrape: a jagged diagonal streak leaving the note to the right.
fn push_pick_scrape(items: &mut Vec<Item>, pos: &SlidePos, up_right: bool, kind: &str, space: f64) {
    let x0 = pos.x + pos.half_w + space * 0.07;
    let y0 = pos.y + if up_right { space * 0.50 } else { -space * 0.50 };
    let end = (x0 + space * 1.06, pos.y + if up_right { -space * 0.64 } else { space * 0.64 });
    let (dx, dy) = (end.0 - x0, end.1 - y0);
    let len = (dx * dx + dy * dy).sqrt().max(1e-6);
    // Unit normal to the overall direction; teeth alternate across it.
    let (nx, ny) = (-dy / len, dx / len);
    let amp = space * 0.16;
    let teeth = 8usize;
    let mut points = Vec::with_capacity(teeth + 1);
    for i in 0..=teeth {
        let t = i as f64 / teeth as f64;
        let off = if i == 0 || i == teeth { 0.0 } else if i % 2 == 1 { amp } else { -amp };
        points.push((x0 + dx * t + nx * off, y0 + dy * t + ny * off));
    }
    push_slide_stroke(items, points, slide_stroke_width(space), "slide-out", slide_paint_data(pos, kind, None));
}

/// Finish the slide layer once every note position is known.
///
/// * Shift / legato slides pair an origin with the next note on the same
///   string. Their slash rises or falls with pitch, and a legato slide also
///   gets a thin slur so it is distinguishable from a re-picked shift slide.
/// * Slide-in / slide-out flags are single-ended marks attached to the note
///   that carries them; they do not need the neighbouring note to be present.
/// * Pick scrapes are jagged streaks instead of smooth slashes.
fn draw_slides(items: &mut Vec<Item>, notes: &[SlidePos], space: f64) {
    for (idx, pos) in notes.iter().enumerate() {
        let Some(slide) = pos.slide else { continue; };
        if slide.into_from_below {
            push_slide_entry(items, pos, true, "in-from-below", space);
        }
        if slide.into_from_above {
            push_slide_entry(items, pos, false, "in-from-above", space);
        }
        if slide.out_upwards {
            push_slide_exit(items, pos, true, "out-upwards", space);
        }
        if slide.out_downwards {
            push_slide_exit(items, pos, false, "out-downwards", space);
        }
        if slide.out_upwards_scrape {
            push_pick_scrape(items, pos, true, "pick-scrape-up", space);
        }
        if slide.out_downwards_scrape {
            push_pick_scrape(items, pos, false, "pick-scrape-down", space);
        }
        if !slide.connects_next() { continue; }
        // The next note on this string, in performance order, is the slide
        // destination. Positions were pushed in engraving order (systems,
        // bars, beats), so a later index is a later note. A destination on
        // another row is deliberately left to that row's own marks rather
        // than drawing across unrelated systems.
        let Some(target) = notes.iter().skip(idx + 1).find(|q| q.system == pos.system && q.string == pos.string) else { continue; };
        let kind = if slide.legato { "legato" } else { "shift" };
        let data = slide_paint_data(pos, kind, Some(target));
        let higher = match (pos.midi, target.midi) {
            (Some(a), Some(b)) => b >= a,
            _ => target.x >= pos.x,
        };
        if pos.tab {
            let x0 = pos.x + pos.half_w + space * 0.025;
            let x1 = target.x - target.half_w - space * 0.025;
            let dy = space * 0.42;
            // The slash lives between the two fret numbers and leans in the
            // direction of the pitch move: `/` upwards, `\` downwards.
            let (mut left, mut right) = (x0, x1);
            if right - left < space * 0.20 {
                // Two-digit frets in a fast run can nearly touch. Keep a
                // short diagonal at their junction rather than lifting it
                // above the digits, where it would read as an ornament.
                let mid = (pos.x + target.x) * 0.5;
                left = mid - space * 0.12;
                right = mid + space * 0.12;
            }
            let points = if higher {
                vec![(left, pos.y + dy), (right, pos.y - dy)]
            } else {
                vec![(left, pos.y - dy), (right, pos.y + dy)]
            };
            push_slide_stroke(items, points, slide_stroke_width(space), "slide-line", data.clone());
        } else if target.x > pos.x + space * 0.20 {
            // Standard notation: the stroke joins the opposing edges of the
            // two noteheads, so its slope already shows the interval.
            let x0 = pos.x + pos.half_w * 0.75;
            let x1 = target.x - target.half_w * 0.75;
            let points = vec![(x0, pos.y), (x1, target.y)];
            push_slide_stroke(items, points, slide_stroke_width(space), "slide-line", data.clone());
        }
        if slide.legato && !pos.tab && target.x > pos.x + space * 0.20 {
            // A small slur above the pair marks the connected (non re-picked)
            // legato slide, parallel to the slur used for hammer-on/pull-off.
            let base_y = if pos.tab {
                pos.y.min(target.y) - space * 0.57
            } else {
                pos.y.min(target.y) - space * 0.42
            };
            let bulge = if pos.tab { space * 0.42 } else { space * 0.36 };
            let mut points = Vec::with_capacity(15);
            for i in 0..=14 {
                let t = i as f64 / 14.0;
                let u = 1.0 - t;
                let x = u * u * pos.x + 2.0 * u * t * ((pos.x + target.x) * 0.5) + t * t * target.x;
                let y = u * u * base_y + 2.0 * u * t * (base_y - 2.0 * bulge) + t * t * base_y;
                points.push((x, y));
            }
            push_slide_stroke(items, points, slide_stroke_width(space), "slide-slur", data);
        }
    }
}

/// Height of a TAB hammer-on/pull-off arc above its string baseline.
fn tab_slur_bulge(space: f64) -> f64 {
    (space * 0.58).max(1.0)
}

/// Baseline of a TAB technique letter. H/P letters share one calm annotation
/// lane above the staff, which is already high enough for slurs on lower
/// strings. On the top string the arc reaches into that lane, so its letter is
/// raised above the actual arc peak with clear space underneath the glyph.
fn tab_technique_lane(staff_top: f64, arc_base_y: f64, bulge: f64, space: f64) -> f64 {
    (arc_base_y - bulge - space * 0.33).min(staff_top - space * 1.42)
}

/// Draw the slurs connecting each HOPO origin to its next destination on the
/// same string, with the H/P letter above the arc (Guitar Pro style).
fn draw_hopo_arcs(items: &mut Vec<Item>, starts: &[HopoPos], ends: &[HopoPos], space: f64) {
    for start in starts {
        let Some(end) = ends
            .iter()
            .filter(|e| e.mb == start.mb && e.string == start.string && e.x > start.x + 0.05)
            .min_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal))
        else { continue; };
        let base_y = start.y.min(end.y);
        let mut x0 = start.x + space * 0.30;
        let mut x1 = end.x - space * 0.30;
        if x1 - x0 < space * 0.45 {
            x0 = start.x;
            x1 = end.x;
        }
        if x1 <= x0 + 0.05 { continue; }
        let bulge = tab_slur_bulge(space);
        let ctrl_y = base_y - 2.0 * bulge;
        let mut points = Vec::with_capacity(15);
        for i in 0..=14 {
            let t = i as f64 / 14.0;
            let u = 1.0 - t;
            let x = u * u * x0 + 2.0 * u * t * ((x0 + x1) * 0.5) + t * t * x1;
            let y = u * u * base_y + 2.0 * u * t * ctrl_y + t * t * base_y;
            points.push((x, y));
        }
        let mark = start.mark.unwrap_or("H");
        let data = vec![
            ("mb", start.mb.to_string()),
            ("string", start.string.to_string()),
            ("mark", mark.to_string()),
        ];
        items.push(Item::Polyline { points, width_mm: 0.23, class: "hopo-slur", data: data.clone() });
        // Tapped notes are labelled "T" above the note itself. The slur to
        // their destination stays, but does not repeat a second P/H letter
        // beside the T (the two used to overprint into one malformed glyph).
        if start.tapped {
            continue;
        }
        // Guitar Pro prints the technique letter in the annotation lane above
        // the six-line TAB grid. Keeping it on the string's own y put H/P/T
        // between the frets, where it collided with digits and staff lines.
        let label_y = match start.staff_top {
            // The normal annotation lane is clear of arcs on lower strings.
            // A top-string slur rises higher, though: keep its letter above
            // the peak instead of letting the arc cut into the glyph.
            Some(top) => tab_technique_lane(top, base_y, bulge, space),
            None => base_y - bulge - 0.30 * space,
        };
        items.push(Item::Text {
            x: (x0 + x1) * 0.5,
            y: label_y,
            size_mm: (space * 0.92).max(1.15),
            text: mark.to_string(),
            anchor: "middle",
            class: "technique",
            data,
        });
    }
}

/// Draw the P.M. dashed bracket and its start label / end tick.
#[allow(clippy::too_many_arguments)]
fn draw_palm_mute(items: &mut Vec<Item>, beat: &BeatModel, system_start: bool, mb: usize, beat_index: usize, x: f64, x_end: f64, line_ys: &[f64], space: f64) {
    let Some(top) = line_ys.iter().cloned().fold(None, |acc: Option<f64>, v| Some(acc.map_or(v, |a| a.min(v)))) else { return; };
    let y = top - space * 1.65;
    let data = vec![("mb", mb.to_string()), ("beat", beat_index.to_string())];
    items.push(Item::DashedLine { x1: x, y1: y, x2: x_end, y2: y, width_mm: 0.22, class: "palm-mute-line", data: data.clone() });
    if beat.palm_mute_start || system_start {
        items.push(Item::Text {
            x: x + space * 0.20,
            y: y - space * 0.32,
            size_mm: (space * 0.92).max(1.15),
            text: "P.M.".to_string(),
            anchor: "start",
            class: "palm-mute",
            data: data.clone(),
        });
    }
    if beat.palm_mute_end {
        items.push(Item::Line {
            x1: x_end,
            y1: y - space * 0.50,
            x2: x_end,
            y2: y + space * 0.50,
            width_mm: 0.22,
            class: "palm-mute-tick",
            data,
        });
    }
}

/// Engrave a simile (measure-repeat) mark.
///
/// * `Simple` is the percent-like one-bar repeat centred in its bar.
/// * `FirstOfDouble` + `SecondOfDouble` are the two halves of one two-bar
///   repeat. The wide double-slash glyph is centred on their shared barline,
///   with its left dot and stroke in the first bar and right half in the second:
///   neither bar is left as an empty measure. AlphaTab anchors the same Bravura
///   `Repeat2Bars` glyph at the second bar's left edge; its width spans both.
/// * If a system break separates the pair, the isolated half is drawn as a
///   complete double-slash mark inside its own bar, so no placeholder is blank.
#[allow(clippy::too_many_arguments)]
fn draw_simile_mark(
    items: &mut Vec<Item>,
    bar_x: f64,
    bar_w: f64,
    y: f64,
    space: f64,
    mb: usize,
    kind: &str,
    second_beside: bool,
    first_before: bool,
) {
    if kind == "FirstOfDouble" && second_beside {
        // The paired SecondOfDouble draws the shared glyph across our right barline.
        return;
    }
    let double_mark = matches!(kind, "FirstOfDouble" | "SecondOfDouble");
    let on_shared_barline = kind == "SecondOfDouble" && first_before;
    let cx = if on_shared_barline { bar_x } else { bar_x + bar_w * 0.5 };
    // Proportions measured from Bravura's SMuFL repeat glyphs (one staff
    // space = 1 unit): each slash is a 45-degree diagonal with a 0.354-space
    // stroke and square-cut ends, extending +/-0.934 spaces along each axis
    // from its centre. Dots have radius 0.2455 spaces, matching the engraving
    // weight of the printed symbols instead of the former miniature marks.
    let reach = space * 0.934;
    let stroke = space * 0.354;
    let dot_r = space * 0.2455;
    let mut data = vec![("mb", mb.to_string()), ("kind", kind.to_string())];
    if on_shared_barline {
        data.push(("position", "shared-barline".to_string()));
    }
    if double_mark {
        // Two-bar repeat: two parallel diagonals across the staff centre.
        // Centred on a paired bars' shared barline, the two slash centres and
        // dots sit at the Bravura offsets, so the left half is in the first
        // bar and the right half is in the second; one coherent sign replaces
        // the former blank bar followed by a small standalone mark.
        let shift = space * 0.459;
        for dx in [-shift, shift] {
            items.push(Item::Line {
                x1: cx + dx - reach,
                y1: y + reach,
                x2: cx + dx + reach,
                y2: y - reach,
                width_mm: stroke,
                class: "simile-slash",
                data: data.clone(),
            });
        }
        for (dx, dy) in [(-1.2725 * space, -0.495 * space), (1.2725 * space, 0.505 * space)] {
            items.push(Item::Ellipse {
                cx: cx + dx,
                cy: y + dy,
                rx: dot_r,
                ry: dot_r,
                filled: true,
                class: "simile-dot",
                data: data.clone(),
            });
        }
    } else {
        items.push(Item::Line {
            x1: cx - reach,
            y1: y + reach,
            x2: cx + reach,
            y2: y - reach,
            width_mm: stroke,
            class: "simile-slash",
            data: data.clone(),
        });
        for (dx, dy) in [(-0.8135 * space, -0.495 * space), (0.8135 * space, 0.505 * space)] {
            items.push(Item::Ellipse {
                cx: cx + dx,
                cy: y + dy,
                rx: dot_r,
                ry: dot_r,
                filled: true,
                class: "simile-dot",
                data: data.clone(),
            });
        }
    }
}

fn draw_beat(
    items: &mut Vec<Item>,
    anchors: &mut Vec<NoteAnchor>,
    beat: &BeatModel,
    mb: usize,
    system: usize,
    beat_index: usize,
    x: f64,
    x_end: f64,
    dur_onset: f64,
    line_ys: &[f64],
    space: f64,
    staff: Side,
    opts: &RenderOptions,
    system_start: bool,
    clef: &str,
    tuning: &[i32],
    transposition: i32,
    drum: bool,
    key_alters: i64,
    notation_dir: Option<stems::StemDirection>,
    accidental_state: &mut std::collections::HashMap<(i32, i32), i32>,
    ties: &mut Vec<TieEnd>,
    hopo_starts: &mut Vec<HopoPos>,
    hopo_ends: &mut Vec<HopoPos>,
    slide_notes: &mut Vec<SlidePos>,
) -> Option<StemSpan> {
    // Written value (tuplet scaling removed): glyph, stem and flag choices
    // follow what the composer wrote, not the shortened performed length.
    let nominal = beat.nominal_quarters();
    let x = if (opts.paired_tab && !staff.tab)
        || (staff.tab && (beat.rest || beat.notes.is_empty()) && (opts.paired_tab || opts.rhythm_justify)) {
        (x + x_end) * 0.5
    } else { x };
    let slot_end = x_end;
    let baseline_shift = if staff.tab { opts.tab_baseline_mm } else { 0.0 };

    // An empty beat is a rest as far as the reader is concerned, even when the
    // file omits <Rest> — otherwise the bar shows nothing at all and the
    // duration of the surrounding music is unreadable.
    if beat.rest || (beat.notes.is_empty() && !beat.dead_slapped) {
        let code = glyphs::rest_for_quarters(nominal, beat.dots);
        // Whole rest hangs from the line above the middle, half rest sits on it.
        let (y, shift) = match code {
            GlyphCode::RestWhole => (line_ys[1], 0.0),
            GlyphCode::RestHalf => (line_ys[line_ys.len() / 2], 0.0),
            _ => (line_ys[line_ys.len() / 2], 0.0),
        };
        items.push(Item::Glyph {
            code,
            x,
            y: y + shift,
            space_mm: space,
            rotate_deg: 0.0,
            class: "rest",
            data: vec![
                ("mb", mb.to_string()),
                ("beat", beat_index.to_string()),
            ],
        });
        // Augmentation dots on a rest are drawn the same way as on a note.
        for d in 0..beat.dots.max(0) {
            items.push(Item::Glyph {
                code: GlyphCode::AugDot,
                x: x + space * (1.4 + d as f64 * 0.6),
                y: y + shift,
                space_mm: space,
                rotate_deg: 0.0,
                class: "dot",
                data: vec![("mb", mb.to_string()), ("beat", beat_index.to_string())],
            });
        }
        anchors.push(NoteAnchor {
            mb,
            system,
            beat: beat_index,
            x_mm: x,
            y_mm: y,
            string: -1,
            fret: None,
            midi: None,
            tie_destination: false,
            is_rest: true,
        });
        return None;
    }


    if beat.notes.iter().any(|n| n.palm_muted) {
        draw_palm_mute(items, beat, system_start, mb, beat_index, x, x_end, line_ys, space);
    }

    // Beat-wide techniques are printed once, above the beat rather than once
    // per chord tone. Dead slap is a percussive muted strum; tremolo picking
    // carries an explicit count; GP arpeggio is an intentionally rolled chord.
    let mut beat_marks: Vec<&str> = Vec::new();
    if beat.dead_slapped { beat_marks.push("slap"); }
    if let Some(tremolo) = beat.tremolo {
        beat_marks.push(match tremolo.strokes_per_quarter { 2 => "trem.1/2", 4 => "trem.1/4", 8 => "trem.1/8", _ => "trem." });
    }
    if let Some(arp) = beat.arpeggio {
        beat_marks.push(match arp { crate::model::ArpeggioDirection::Up => "arp.up", crate::model::ArpeggioDirection::Down => "arp.down" });
    }
    if !beat_marks.is_empty() {
        let top_line = line_ys.first().copied().unwrap_or(0.0);
        items.push(Item::Text {
            x: x + space * 0.42,
            y: top_line - space * 1.02,
            size_mm: (space * 0.80).max(1.0),
            text: beat_marks.join(" "),
            anchor: "left",
            class: "beat-technique",
            data: vec![("system", system.to_string()), ("mb", mb.to_string()), ("beat", beat_index.to_string())],
        });
    }

    // Rhythmic slash notation: GP keeps the sounding chord/notes on the beat,
    // but engraves one slash instead of the fret numbers (TAB) or noteheads.
    // Keep stems, beams, dots and our pitch anchors; only the head changes.
    // A tied continuation follows the reference viewer and falls through to a
    // normal note so the tie remains readable.
    if beat.slashed && !beat.notes.iter().any(|n| n.tie_destination) {
        let slash_x = if staff.tab { (x + x_end) * 0.5 } else { x };
        let slash_y = line_ys[line_ys.len() / 2];
        let data = vec![
            ("system", system.to_string()),
            ("mb", mb.to_string()),
            ("beat", beat_index.to_string()),
        ];
        items.push(Item::Polyline {
            points: vec![
                (slash_x - SLASH_TIP_X_SPACES * space, slash_y + SLASH_TIP_Y_SPACES * space),
                (slash_x + SLASH_TIP_X_SPACES * space, slash_y - SLASH_TIP_Y_SPACES * space),
            ],
            width_mm: space * 0.18,
            class: "slash-notehead",
            data: data.clone(),
        });
        // Each rhythmic slash is one visible head, even for a full chord.
        if beat.notes.iter().any(|n| n.accent.is_staccato()) {
            staccato_dot(items, slash_x, line_ys[0] - 0.85 * space, space, system, mb, beat_index, -1);
        }
        // Playback/pitch tracking still sees every real note behind the slash.
        for n in &beat.notes {
            anchors.push(NoteAnchor {
                mb,
                system,
                beat: beat_index,
                x_mm: slash_x,
                y_mm: slash_y,
                string: n.string,
                fret: n.fret,
                midi: n.midi,
                tie_destination: n.tie_destination,
                is_rest: false,
            });
        }
        for d in 0..beat.dots.max(0) {
            items.push(Item::Glyph {
                code: GlyphCode::AugDot,
                x: slash_x + space * (0.72 + d as f64 * 0.56),
                y: slash_y,
                space_mm: space,
                rotate_deg: 0.0,
                class: "dot",
                data: data.clone(),
            });
        }
        let mut stem_span = None;
        if nominal < 4.0 - 1e-9 {
            // The slash is the notehead, so the stem has to grow out of its
            // actual corner. Down stems hang from the lower-left tip; up stems
            // rise from the upper-right tip. Starting at a fixed offset beside
            // or below the slash left a visible white gap, making the rhythm
            // symbol look detached from its stem, beam and flag.
            let direction = if staff.tab { stems::StemDirection::Down } else { notation_dir.unwrap_or(stems::StemDirection::Down) };
            let upper_right = !staff.tab && direction == stems::StemDirection::Up;
            let (stem_x, start_y) = slash_stem_tip(slash_x, slash_y, space, upper_right);
            let end_y = if staff.tab {
                let bottom = line_ys.last().copied().unwrap_or(slash_y);
                bottom + 2.5 * space
            } else if upper_right {
                start_y - SLASH_STEM_LENGTH_SPACES * space
            } else {
                start_y + SLASH_STEM_LENGTH_SPACES * space
            };
            items.push(Item::Line {
                x1: stem_x,
                y1: start_y,
                x2: stem_x,
                y2: end_y,
                width_mm: opts.stems.stroke_spaces * space,
                class: "stem",
                data: data.clone(),
            });
            stem_span = Some(StemSpan {
                beat: beat_index,
                x: stem_x,
                y_end: end_y,
                direction,
                beams: stems::beam_count(nominal),
                onset: dur_onset,
            });
        }
        return stem_span;
    }

    // The first note of a beat decides the stem direction (GP8 stores it per beat).
    // TAB numbers are centred in their beat slot instead of hugging its left
    // edge; the stem then sits a fixed gap to the right of the whole number
    // block, so a digit and its rhythm mark never collide.
    let tab_block = if staff.tab && !beat.notes.is_empty() {
        Some(tab_block_metrics(beat, x, x_end, space, line_ys))
    } else {
        None
    };
    let mut stem_span: Option<StemSpan> = None;
    let mut stem_drawn = false;
    let mut tab_marks = Vec::new();
    for n in beat.notes.iter() {
        if staff.tab {
            let line = tab_line(n.string, line_ys.len());
            let Some(y) = line_ys.get(line).copied() else {
                continue;
            };
            let (text_x, block_width, _) = tab_block
                .unwrap_or((x, fret_width(n, space), line_ys.last().copied().unwrap_or(y)));
            // A single long value has room for the GP-style open outline.
            // Keep stacked chord digits and technique marks unobstructed.
            if circled_tab_value(beat) {
                items.push(Item::Ellipse {
                    cx: text_x,
                    cy: y + baseline_shift - 0.36 * fret_size_mm(space),
                    rx: long_fret_radius(n, space),
                    ry: 0.54 * fret_size_mm(space),
                    filled: false,
                    class: "tab-long-value",
                    data: vec![("mb", mb.to_string()), ("beat", beat_index.to_string())],
                });
            }
            items.push(Item::Text {
                x: text_x,
                y: y + baseline_shift,
                size_mm: fret_size_mm(space),
                text: fret_text(n),
                anchor: "middle",
                class: "fret",
                data: vec![
                    ("system", system.to_string()),
                    ("mb", mb.to_string()),
                    ("beat", beat_index.to_string()),
                    ("string", n.string.to_string()),
                ],
            });
            let fingers = finger_label(n);
            if !fingers.is_empty() {
                items.push(Item::Text { x:text_x+fret_width(n,space)*0.5+0.08*space,
                    y:y-0.12*space, size_mm:0.64*space, text:fingers, anchor:"start",
                    class:"tab-fingering",data:vec![("string",n.string.to_string())]});
            }
            let top_line = line_ys.first().copied().unwrap_or(y);
            if n.accent.is_staccato() {
                // A shared overhead position would collapse every chord dot into one.
                let (cx, cy) = if beat.notes.len() > 1 {
                    (text_x - block_width * 0.5 - 0.29 * space, y - 0.39 * space)
                } else {
                    (text_x, top_line - 0.85 * space)
                };
                staccato_dot(items, cx, cy, space, system, mb, beat_index, n.string);
            }
            if let Some(mark) = overhead_label(n).filter(|mark| !tab_marks.contains(mark)) {
                tab_marks.push(mark.clone());
                let arc_base = y + baseline_shift - space * 1.34;
                let label_y = tab_technique_lane(top_line, arc_base, tab_slur_bulge(space), space);
                items.push(Item::Text {
                    // "T" belongs directly above the tapped fret, in the
                    // same annotation lane as H/P. Offsetting it sideways put
                    // it on top of the slur letter between this note and the
                    // next one.
                    x: text_x,
                    y: label_y,
                    size_mm: (space * 0.95).max(1.15),
                    text: mark,
                    anchor: "middle",
                    class: "technique",
                    data: vec![
                        ("system", system.to_string()),
                        ("mb", mb.to_string()),
                        ("beat", beat_index.to_string()),
                        ("string", n.string.to_string()),
                    ],
                });
            }
            let hopo_y = y + baseline_shift - space * 1.34;
            if n.hopo_origin || (beat.legato_origin && !n.tapped) {
                hopo_starts.push(HopoPos { mb, string: n.string, x: text_x, y: hopo_y, staff_top: Some(top_line), mark: n.hopo_mark, tapped: n.tapped });
            }
            // Every note is a potential slur destination: some GP8 files only
            // write HopoOrigin on the start and expect the next same-string note
            // to be the destination.
            hopo_ends.push(HopoPos { mb, string: n.string, x: text_x, y: hopo_y, staff_top: Some(top_line), mark: n.hopo_mark, tapped: n.tapped });
            slide_notes.push(SlidePos {
                system,
                mb,
                beat: beat_index,
                string: n.string,
                x: text_x,
                // Optical centre of the fret digits, just above the string line.
                y: y + baseline_shift - space * 0.44,
                half_w: fret_ink_half(n, space),
                tab: true,
                midi: n.midi.or(n.fret),
                slide: n.slide,
            });
            // A half note has a detached stroke on the rhythm baseline.
            // Quarter and shorter stems reach the lowest fret of the chord.
            if !stem_drawn && nominal < 4.0 - 1e-9 {
                let bottom = line_ys.last().copied().unwrap_or(y);
                // Common baseline: measured on GP8's own export at 2.5 staff
                // spaces below the lowest string line.
                let baseline = bottom + 2.5 * space;
                // A chord shares one stem, hung from its lowest note.
                // Start below the digit's baseline, not at the string line:
                // the glyph hangs 0.856 mm below the line, so starting at the
                // line would cut through the centre of the number.
                let start_y = if nominal >= 2.0 - 1e-9 {
                    baseline - space
                } else {
                    beat.notes.iter()
                        .filter_map(|n| line_ys.get(tab_line(n.string, line_ys.len())).copied())
                        .fold(y, f64::max)
                        + baseline_shift + 0.20 * space
                };
                // The stem is centred on the number, like GP8: the number sits
                // above the string line, so the stem starts below it and never
                // crosses the glyph.
                let stem_x = text_x;
                let mut tab_style = opts.stems;
                // No notehead in TAB: the stem must not be shifted to a head edge.
                tab_style.head_offset_spaces = 0.0;
                tab_style.offset_spaces = 0.0;
                tab_style.length_spaces = ((baseline - start_y) / space).max(0.5);
                let stem = stems::stem_for(
                    stem_x,
                    start_y,
                    stems::StemDirection::Down,
                    nominal,
                    space,
                    &tab_style,
                );
                items.push(Item::Line {
                    x1: stem.x,
                    y1: stem.y_notehead,
                    x2: stem.x,
                    y2: stem.y_end,
                    width_mm: opts.stems.stroke_spaces * space,
                    class: "stem",
                    data: vec![("mb", mb.to_string()), ("beat", beat_index.to_string())],
                });
                stem_span = Some(StemSpan {
                    beat: beat_index,
                    x: stem.x,
                    y_end: stem.y_end,
                    direction: stem.direction,
                    beams: stem.beams,
                    onset: dur_onset,
                });
                stem_drawn = true;
            }
            anchors.push(NoteAnchor {
                mb,
                system,
                beat: beat_index,
                // The oracle matches GP8 glyphs by the beat slot, not by the
                // centred display position. Paired staves share the actual centre.
                x_mm: if opts.paired_tab { text_x } else { x },
                y_mm: y,
                string: n.string,
                fret: n.fret,
                midi: n.midi,
                tie_destination: n.tie_destination,
                is_rest: false,
            });
            let tie_width = if beat.notes.len() == 1 { block_width } else { fret_width(n, space) };
            push_tie(
                ties,
                n,
                format!("s{}", n.string),
                text_x - tie_width * 0.5,
                tie_width,
                slot_end,
                y,
                true,
                mb,
                beat_index,
            );
        } else {
            // ---------- standard five-line notation ----------
            let dead = n.dead;
            let sp = notation_spelling(n, clef, tuning, transposition, dead, key_alters, drum);
            let index = sp.staff_index;
            let bottom_y = line_ys[line_ys.len() - 1];
            let y = bottom_y - index * space / 2.0;
            let natural_harmonic = !dead && n.harmonic.is_some_and(|h| h.kind == HarmonicType::Natural);
            let head = note_head(n, drum, glyphs::notehead_for_quarters(nominal, beat.dots));
            let head_adv = glyphs::glyph(head).advance;

            // Ledger lines: every line outside the five-line staff that the
            // notehead sits on or crosses, extending a little past the head.
            {
                let top_index = (line_ys.len().saturating_sub(1) * 2) as i32;
                let rounded = index.round() as i32;
                let mut ledger = if rounded < 0 { -2 } else { top_index + 2 };
                let half_w = (head_adv * 0.5 + 0.38) * space;
                while (rounded < 0 && ledger >= rounded) || (rounded > top_index && ledger <= rounded) {
                    if ledger % 2 == 0 {
                        let ly = bottom_y - ledger as f64 * space / 2.0;
                        items.push(Item::Line {
                            x1: x - half_w,
                            y1: ly,
                            x2: x + half_w,
                            y2: ly,
                            width_mm: 0.12,
                            class: "ledger-line",
                            data: vec![
                                ("system", system.to_string()),
                                ("mb", mb.to_string()),
                                ("beat", beat_index.to_string()),
                            ],
                        });
                    }
                    if rounded < 0 {
                        ledger -= 2;
                    } else {
                        ledger += 2;
                    }
                }
            }

            // Accidentals: engrave what differs from the key signature / the
            // current state of this bar; tied continuations do not repeat it.
            if !dead && !drum && !n.tie_destination && sp.step >= 0 {
                let key_default = key_signature_alter(key_alters, sp.step);
                let state_key = (sp.octave, sp.step);
                let current = accidental_state.get(&state_key).copied().unwrap_or(key_default);
                if sp.alter != current {
                    let code = match sp.alter {
                        a if a > 0 => GlyphCode::Sharp,
                        a if a < 0 => GlyphCode::Flat,
                        _ => GlyphCode::Natural,
                    };
                    let acc_adv = glyphs::glyph(code).advance;
                    let acc_x = x - (head_adv * 0.5 + 0.22 + acc_adv * 0.5) * space;
                    items.push(Item::Glyph {
                        code,
                        x: acc_x,
                        y,
                        space_mm: space,
                        rotate_deg: 0.0,
                        class: "accidental",
                        data: vec![("mb", mb.to_string()), ("beat", beat_index.to_string())],
                    });
                    if sp.alter.abs()==2{
                        items.push(Item::Glyph{code,x:acc_x-acc_adv*space,y,space_mm:space,rotate_deg:0.,class:"accidental",data:vec![("mb",mb.to_string()),("beat",beat_index.to_string())]});
                    }
                    accidental_state.insert(state_key, sp.alter);
                }
            }

            let mut head_data = vec![
                ("system", system.to_string()),
                ("mb", mb.to_string()),
                ("beat", beat_index.to_string()),
                ("string", n.string.to_string()),
            ];
            if n.ghost {
                head_data.push(("ghost", "true".into()));
            }
            if dead {
                head_data.push(("dead", "true".into()));
            }
            if let Some(harmonic) = n.harmonic.as_ref() {
                head_data.push(("harmonic", harmonic.kind.label().into()));
            }
            if natural_harmonic {
                // Natural harmonics use a diamond notehead. Drawing it as a
                // vector outline avoids relying on a music-font glyph that the
                // bundled subset may omit; the written pitch still positions y.
                let rx = head_adv * 0.5 * space;
                let ry = 0.50 * space;
                items.push(Item::Polyline {
                    points: vec![(x - rx, y), (x, y - ry), (x + rx, y), (x, y + ry), (x - rx, y)],
                    width_mm: (space * 0.15).max(0.16),
                    class: "harmonic-notehead",
                    data: head_data,
                });
            } else {
                items.push(Item::Glyph {
                    code: head,
                    x,
                    y,
                    space_mm: space,
                    rotate_deg: 0.0,
                    class: "notehead",
                    data: head_data,
                });
            }

            // Augmentation dots belong to each notehead (not the middle line).
            let on_line = (index.round() as i32) % 2 == 0;
            for d in 0..beat.dots.max(0) {
                let dot_y = y - if on_line { space * 0.5 } else { 0.0 };
                let dot_x = x + (head_adv * 0.5 + 0.42 + d as f64 * 0.42) * space;
                items.push(Item::Glyph {
                    code: GlyphCode::AugDot,
                    x: dot_x,
                    y: dot_y,
                    space_mm: space,
                    rotate_deg: 0.0,
                    class: "dot",
                    data: vec![("mb", mb.to_string()), ("beat", beat_index.to_string())],
                });
            }

            if n.accent.is_staccato() {
                let (cx, cy) = if beat.notes.len() > 1 {
                    (x + (0.5 * head_adv + 0.36) * space, y + 0.26 * space)
                } else {
                    let sign = if notation_dir == Some(stems::StemDirection::Up) { 1. } else { -1. };
                    (x, y + sign * space * if on_line { 1.5 } else { 1. })
                };
                staccato_dot(items, cx, cy, space, system, mb, beat_index, n.string);
            }
            if let Some(mark) = overhead_label(n) {
                items.push(Item::Text {
                    x: x + space * 0.86,
                    y: y - space * 0.88,
                    size_mm: (space * 0.95).max(1.15),
                    text: mark,
                    anchor: "middle",
                    class: "technique",
                    data: vec![
                        ("system", system.to_string()),
                        ("mb", mb.to_string()),
                        ("beat", beat_index.to_string()),
                        ("string", n.string.to_string()),
                    ],
                });
            }
            let hopo_y = y - space * 0.92;
            if n.hopo_origin || (beat.legato_origin && !n.tapped) {
                hopo_starts.push(HopoPos { mb, string: n.string, x, y: hopo_y, staff_top: None, mark: n.hopo_mark, tapped: n.tapped });
            }
            // Every note can be the destination of a preceding HOPO origin.
            hopo_ends.push(HopoPos { mb, string: n.string, x, y: hopo_y, staff_top: None, mark: n.hopo_mark, tapped: n.tapped });
            slide_notes.push(SlidePos {
                system,
                mb,
                beat: beat_index,
                string: n.string,
                x,
                y,
                half_w: head_adv * 0.5 * space,
                tab: false,
                midi: n.midi.or(n.fret),
                slide: n.slide,
            });

            anchors.push(NoteAnchor {
                mb,
                system,
                beat: beat_index,
                x_mm: x,
                y_mm: y,
                string: n.string,
                fret: n.fret,
                midi: n.midi,
                tie_destination: n.tie_destination,
                is_rest: false,
            });
            // Same pitch ties to itself; the key uses the engraved diatonic
            // staff position, which is also octave-exact for guitar/written pitch.
            push_tie(
                ties,
                n,
                format!("p{}", index.round() as i64),
                x,
                1.25 * space,
                slot_end,
                y,
                false,
                mb,
                beat_index,
            );
        }
    }

    // Standard notation stems are derived from the whole chord (not from the
    // first note) after all noteheads of this beat are known. Beamed groups use
    // the shared direction computed in `notation_stem_directions`.
    let mut stem_span = stem_span;
    let mut stem_drawn = stem_drawn;
    if !staff.tab && !beat.notes.is_empty() && nominal < 4.0 - 1e-9 {
        let fallback_dir = beat
            .stem_orientation
            .as_deref()
            .and_then(stems::StemDirection::from_text)
            .unwrap_or(stems::StemDirection::Up);
        let dir = notation_dir.unwrap_or(fallback_dir);
        let bottom_y = line_ys[line_ys.len() - 1];
        let middle_y = bottom_y - 2.0 * space;
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        let mut max_half = 0.59_f64;
        for n in &beat.notes {
            let sp = notation_spelling(n, clef, tuning, transposition, n.dead, key_alters, drum);
            let y = bottom_y - sp.staff_index * space / 2.0;
            min_y = min_y.min(y);
            max_y = max_y.max(y);
            let head = note_head(n, drum, glyphs::notehead_for_quarters(nominal, beat.dots));
            max_half = max_half.max(glyphs::glyph(head).advance * 0.5);
        }
        if min_y.is_finite() {
            let stem_x = x + dir.sign() * (max_half * space + 0.03 * space);
            let (y_start, mut y_end) = match dir {
                stems::StemDirection::Up => (max_y, min_y - 3.5 * space),
                stems::StemDirection::Down => (min_y, max_y + 3.5 * space),
            };
            // A stem always reaches the middle line when the note is farther
            // away than the standard 3.5-space length.
            match dir {
                stems::StemDirection::Up => {
                    if y_end > middle_y {
                        y_end = middle_y;
                    }
                }
                stems::StemDirection::Down => {
                    if y_end < middle_y {
                        y_end = middle_y;
                    }
                }
            }
            let width_mm = opts.stems.stroke_spaces * space;
            items.push(Item::Line {
                x1: stem_x,
                y1: y_start,
                x2: stem_x,
                y2: y_end,
                width_mm,
                class: "stem",
                data: vec![("mb", mb.to_string()), ("beat", beat_index.to_string())],
            });
            stem_span = Some(StemSpan {
                beat: beat_index,
                x: stem_x,
                y_end,
                direction: dir,
                beams: stems::beam_count(nominal),
                onset: dur_onset,
            });
            stem_drawn = true;
        }
    }
    let _ = (&mut stem_span, &mut stem_drawn);

    // TAB augmentation dots to the right of the beat. Notation dots are drawn
    // per notehead above, each at its own staff position.
    if staff.tab {
        for d in 0..beat.dots.max(0) {
            let y = if let Some((_, _, anchor_y)) = tab_block {
                anchor_y
            } else {
                line_ys[line_ys.len() / 2]
            };
            let dot_x = match tab_block {
                Some((text_x, block_w, _)) => text_x + block_w * 0.5 + space * (0.55 + d as f64 * 0.6),
                None => x + space * (1.4 + d as f64 * 0.6),
            };
            items.push(Item::Glyph {
                code: GlyphCode::AugDot,
                x: dot_x,
                y,
                space_mm: space,
                rotate_deg: 0.0,
                class: "dot",
                data: vec![("mb", mb.to_string()), ("beat", beat_index.to_string())],
            });
        }
    }

    stem_span
}

/// Record one tie end, if this note carries one.
///
/// A note can be both ends at once: `<Tie origin="true" destination="true"/>`
/// closes the previous tie and opens the next [观测: 4 of the 22 ties in
/// 六花救场solo.gp are written exactly like that], so both flags are kept rather
/// than folded into an enum.
#[allow(clippy::too_many_arguments)]
fn push_tie(
    ties: &mut Vec<TieEnd>,
    n: &NoteModel,
    key: String,
    x_start: f64,
    glyph_w: f64,
    slot_end: f64,
    y: f64,
    tab: bool,
    mb: usize,
    beat: usize,
) {
    if !n.tie_origin && !n.tie_destination {
        return;
    }
    ties.push(TieEnd {
        key,
        x_start,
        x_glyph_end: x_start + glyph_w,
        slot_end,
        y,
        is_origin: n.tie_origin,
        is_destination: n.tie_destination,
        // Tablature stems hang down, so the tie sits above the numbers; notation
        // curves away from the stem, which is the engraving rule.
        stem_up: tab,
        mb,
        beat,
    });
}

/// Pair the collected tie ends and emit one arc per pair.
///
/// The rule is "the most recent still-open origin on the same key, earlier on
/// the page". Ties cross barlines and even systems, which is exactly why this
/// runs after the whole page is laid out rather than inside `draw_beat`.
fn draw_ties(items: &mut Vec<Item>, ties: &[TieEnd], space: f64) {
    let debug = std::env::var("GP_TIE_DEBUG").is_ok();
    let (mut drawn, mut no_open, mut too_short) = (0usize, 0usize, 0usize);
    // Which notes are currently awaiting a destination, per key.
    let mut open: std::collections::BTreeMap<&str, &TieEnd> = std::collections::BTreeMap::new();
    for end in ties {
        if end.is_destination {
            if let Some(origin) = open.get(end.key.as_str()).copied() {
                // Start at the origin's right edge, end at the destination's
                // left edge; keep a hair of gap on both sides so the arc does
                // not touch the glyphs.
                let x1 = origin.x_glyph_end + 0.25 * space;
                let x2 = end.x_start - 0.3 * space;
                if x2 > x1 + 0.2 * space {
                    drawn += 1;
                    // Ties bulge away from the stems: `[推断]` 0.9 spaces is the
                    // usual height, thickness 0.13 spaces at the middle.
                    let bulge = if origin.stem_up {
                        -0.68 * space
                    } else {
                        0.68 * space
                    };
                    let (ya, yb) = if origin.stem_up {
                        (origin.y - 0.48 * space, end.y - 0.48 * space)
                    } else {
                        (origin.y + 0.48 * space, end.y + 0.48 * space)
                    };
                    items.push(Item::Curve {
                        x1,
                        y1: ya,
                        x2,
                        y2: yb,
                        bulge_mm: bulge,
                        thickness_mm: 0.11 * space,
                        class: "tie",
                        data: vec![
                            ("mb", origin.mb.to_string()),
                            ("beat", origin.beat.to_string()),
                            ("to-mb", end.mb.to_string()),
                            ("to-beat", end.beat.to_string()),
                        ],
                    });
                }
                if x2 <= x1 + 0.2 * space {
                    too_short += 1;
                }
                // A note that is both ends re-opens for the next note.
                if end.is_origin {
                    open.insert(end.key.as_str(), end);
                } else {
                    open.remove(end.key.as_str());
                }
            } else {
                no_open += 1;
                if end.is_origin {
                    open.insert(end.key.as_str(), end);
                }
            }
            continue;
        }
        if end.is_origin {
            open.insert(end.key.as_str(), end);
        }
    }
    if debug {
        eprintln!(
            "ties: {} ends, drawn {drawn}, no-open {no_open}, too-short {too_short}",
            ties.len()
        );
    }
}
/// Draw the beams for the beamed runs of one bar, and flags for the stems that
/// stand alone.
///
/// **The file carries no beaming.** `samples/六花救场solo.gp` has 122 beats and
/// **zero** `<Beam>` elements (`grep '<Beam>'` → 0), so the grouping has to
/// come from the rhythm the way an engraver would do it: consecutive notes
/// shorter than a quarter note, inside the same beat of the bar, with no rest
/// between them. `group_quarters` is that beat — a quarter in `x/4`, a dotted
/// quarter in `x/8` compound metres.
///
/// Beams and flags are the only cue for the note value once the stems are in
/// place, so a score without them cannot be read for rhythm at all.
/// Draw the tuplet digits (3 for a triplet, also 5/6/… tuplets) of one bar's
/// voice.
///
/// Real GP8 files give every beat of a tuplet group the same ratio — either a
/// shared `PrimaryTuplet` rhythm or `PrimaryTuplet` on the first beat followed
/// by `SecondaryTuplet` on the rest. Consecutive beats with the same ratio are
/// therefore one run; it is split into groups of `num` beats and the digit is
/// placed once at the start of each group, outside the stems/beams on the side
/// away from the staff. (Irregular groups whose beat count differs from the
/// tuplet number are drawn at each `num`-beat boundary; nested tuplets inherit
/// the outer grouping.)
#[allow(clippy::too_many_arguments)]
fn draw_tuplet_marks(
    items: &mut Vec<Item>,
    voice: &[BeatModel],
    spans: &[StemSpan],
    marks: &[BeatMark],
    mb: usize,
    system: usize,
    space: f64,
    line_ys: &[f64],
    tab: bool,
) {
    let Some(first_line) = line_ys.first().copied() else { return; };
    let Some(last_line) = line_ys.last().copied() else { return; };
    let mut i = 0usize;
    while i < voice.len() {
        let Some((num, den)) = voice[i].tuplet else {
            i += 1;
            continue;
        };
        if num <= 0 {
            i += 1;
            continue;
        }
        let mut run_end = i + 1;
        while run_end < voice.len() && voice[run_end].tuplet == Some((num, den)) {
            run_end += 1;
        }
        let group_len = num as usize;
        let mut start = i;
        while start < run_end {
            let end = start.saturating_add(group_len).min(run_end);
            // Collect the stems belonging to this group (rests have none).
            let group_spans: Vec<&StemSpan> = spans
                .iter()
                .filter(|s| s.beat >= start && s.beat < end)
                .collect();
            // Include rests at either end in the bracket, even without stems.
            let anchor = |index: usize| {
                group_spans.iter().find(|s| s.beat == index).map(|s| s.x)
                    .or_else(|| marks.get(index).map(|m| {
                        if m.centered { (m.x_mm + m.x_end_mm) * 0.5 } else { m.x_mm }
                    }))
            };
            let (Some(left), Some(right)) = (anchor(start), anchor(end - 1)) else {
                start = end;
                continue;
            };
            let x = (left + right) * 0.5;
            let y = if tab {
                // TAB stems hang below the strings; the number goes underneath
                // the lowest stem tip / beam stack so it never touches digits.
                let bottom = group_spans
                    .iter()
                    .map(|s| s.y_end + (s.beams.saturating_sub(1) as f64) * 0.75 * space)
                    .fold(f64::NEG_INFINITY, f64::max);
                if bottom.is_finite() {
                    bottom + space * 1.45
                } else {
                    last_line + 3.75 * space
                }
            } else {
                match group_spans.first().map(|s| s.direction) {
                    Some(stems::StemDirection::Down) => {
                        let bottom = group_spans
                            .iter()
                            .map(|s| s.y_end + (s.beams.saturating_sub(1) as f64) * 0.75 * space)
                            .fold(f64::NEG_INFINITY, f64::max);
                        bottom + space * 1.45
                    }
                    Some(stems::StemDirection::Up) => {
                        let top = group_spans.iter().map(|s| s.y_end).fold(f64::INFINITY, f64::min);
                        top - space * 0.65
                    }
                    // Rests only: above the staff.
                    None => first_line - space * 1.4,
                }
            };
            let size = (space * 1.25).max(1.2);
            let down = tab || matches!(group_spans.first().map(|s| s.direction), Some(stems::StemDirection::Down));
            let mid = y - size * 0.36;
            let gap = (0.22 + 0.33 * num.to_string().len() as f64) * size;
            if right - left > 2.0 * (gap + 0.2 * space) {
                for (edge, inner) in [(left, x - gap), (right, x + gap)] {
                    let hook = if down { -0.36 } else { 0.36 };
                    items.push(Item::Polyline {
                        points: vec![(edge, mid + hook * space), (edge, mid), (inner, mid)],
                        width_mm: space * 0.095,
                        class: "tuplet-bracket",
                        data: vec![("mb", mb.to_string()), ("beat", start.to_string())],
                    });
                }
            }
            items.push(Item::Text {
                x,
                y,
                size_mm: size,
                text: num.to_string(),
                anchor: "middle",
                class: "tuplet",
                data: vec![
                    ("system", system.to_string()),
                    ("mb", mb.to_string()),
                    ("beat", start.to_string()),
                    ("num", num.to_string()),
                    ("den", den.to_string()),
                ],
            });
            start = end;
        }
        i = run_end;
    }
}

/// Explicit breaks take priority. Automatic beams follow the same groups as
/// the tuplet brackets even when the group straddles a metrical boundary.
fn beam_join(voice: &[BeatModel], left: usize, same_bucket: bool) -> bool {
    let Some(beat) = voice.get(left) else { return same_bucket };
    match beat.beam.as_deref() {
        Some("Begin" | "Continue") => return true,
        Some("End") => return false,
        _ => {}
    }
    let next = voice.get(left + 1).and_then(|b| b.tuplet);
    if beat.tuplet != next { return false; }
    let Some((num, _)) = next.filter(|(n, _)| *n > 0) else { return same_bucket };
    let run_len = voice[..=left].iter().rev().take_while(|b| b.tuplet == next).count();
    run_len % num as usize != 0
}

fn draw_beams(
    voice:&[BeatModel],
    items: &mut Vec<Item>,
    spans: &[StemSpan],
    group_quarters: f64,
    space: f64,
    mb: usize,
    opts: &RenderOptions,
    stack_away: bool,
) {
    let style = &opts.stems;
    let group = if group_quarters > 0.0 {
        group_quarters
    } else {
        1.0
    };
    let bucket = |on: f64| (on / group + 1e-9).floor();

    let mut i = 0usize;
    while i < spans.len() {
        if spans[i].beams == 0 {
            i += 1;
            continue;
        }
        let mut j = i;
        while j + 1 < spans.len()
            && spans[j + 1].beams > 0
            && spans[j + 1].beat == spans[j].beat + 1
            && beam_join(voice, spans[j].beat, bucket(spans[j+1].onset)==bucket(spans[j].onset))
        {
            j += 1;
        }
        if j == i {
            draw_flags(items, &spans[i], space, mb, opts, stack_away);
            i += 1;
            continue;
        }

        let level = spans[i..=j].iter().map(|s| s.beams).max().unwrap_or(0);
        let direction = spans[i].direction;
        // Notation: beams are horizontal, so all stems of the group must reach
        // the same beam height. Unbeamed stems already reach the middle line;
        // extend the others with a short stem segment instead of leaving the
        // beam floating above/below them.
        let beam_y = if stack_away {
            spans[i].y_end
        } else {
            let target = if direction.sign() > 0.0 {
                spans[i..=j].iter().map(|s| s.y_end).fold(f64::INFINITY, f64::min)
            } else {
                spans[i..=j].iter().map(|s| s.y_end).fold(f64::NEG_INFINITY, f64::max)
            };
            for s in &spans[i..=j] {
                if (s.y_end - target).abs() > 1e-6 {
                    items.push(Item::Line {
                        x1: s.x,
                        y1: s.y_end,
                        x2: s.x,
                        y2: target,
                        width_mm: style.stroke_spaces * space,
                        class: "stem",
                        data: vec![
                            ("mb", mb.to_string()),
                            ("beat", s.beat.to_string()),
                            ("extended", "true".into()),
                        ],
                    });
                }
            }
            target
        };
        let stack_sign = if stack_away {
            -direction.sign()
        } else {
            direction.sign()
        };
        let thickness = if stack_away { style.stroke_spaces * space * 3.0 } else { 0.5 * space };
        let gap = stack_sign * style.beam_gap_spaces * space;
        let stroke = style.stroke_spaces * space;

        // Each level joins only consecutive stems that carry that value.
        // An isolated higher level gets a short hook, never a full bridge.
        for k in 0..level {
            let mut first = i;
            while first <= j {
                if spans[first].beams <= k {
                    first += 1;
                    continue;
                }
                let mut last = first;
                while last < j && spans[last + 1].beams > k {
                    last += 1;
                }
                let mut x1 = spans[first].x;
                let mut x2 = spans[last].x;
                if first == last {
                    // Point inward at group edges. Within a group prefer the
                    // neighbour sharing more levels, then the metrical pair.
                    let right = first == i || (first < j && {
                        let before = spans[first - 1].beams;
                        let after = spans[first + 1].beams;
                        let unit = 1.0 / (1usize << k) as f64;
                        after > before || (after == before
                            && (spans[first].onset / unit + 1e-8).fract() < 0.5)
                    });
                    let neighbor = if right { first + 1 } else { first - 1 };
                    let len = (1.15 * space).min((spans[neighbor].x - x1).abs() * 0.4);
                    if right { x2 += len; } else { x1 -= len; }
                }
                items.push(Item::Rect {
                    x: x1,
                    y: beam_y + gap * k as f64 - thickness * 0.5,
                    w: (x2 - x1).max(stroke),
                    h: thickness,
                    class: "beam",
                    data: vec![
                        ("mb", mb.to_string()),
                        ("beat", spans[first].beat.to_string()),
                        ("level", k.to_string()),
                    ],
                });
                first = last + 1;
            }
        }
        // TAB beams stack away from the fret. Extend each stem only as
        // far as its own last beam, including stems inside a mixed group.
        for (index, stem) in spans[i..=j].iter().enumerate() {
            let side = if index == 0 { "left" } else if i + index == j { "right" }
                else if stack_away && stem.beams > 1 { "inner" } else { continue };
            let extension = gap * (stem.beams - 1) as f64;
            items.push(Item::Rect {
                x: stem.x - stroke * 0.5,
                y: beam_y + extension.min(0.0) - thickness * 0.5,
                w: stroke,
                h: extension.abs() + thickness,
                class: "beam-end",
                data: vec![
                    ("mb", mb.to_string()),
                    ("beat", stem.beat.to_string()),
                    ("side", side.to_string()),
                ],
            });
        }
        i = j + 1;
    }
}
/// How long one beaming group is, in quarter notes, from the time signature.
///
/// `[推断]`: `4/4` beams per quarter; a compound `x/8` (numerator divisible by
/// 3) beams per dotted quarter, which is the grouping every engraver uses; a
/// simple `x/8` beams per eighth. The corpus only contains `4/4`, so only the
/// first branch is `[观测]`.
fn beam_group_quarters(time: Option<&str>) -> f64 {
    let Some((num, den)) = time.and_then(|t| t.split_once('/')) else {
        return 1.0;
    };
    let (Ok(num), Ok(den)) = (num.trim().parse::<usize>(), den.trim().parse::<usize>()) else {
        return 1.0;
    };
    match den {
        4 => 1.0,
        8 => {
            if num % 3 == 0 {
                1.5
            } else {
                0.5
            }
        }
        2 => 2.0,
        16 => 0.25,
        _ => 1.0,
    }
}

/// Bravura supplies a single outline for each flag count. All TAB flags
/// share the eighth's scale and the same stem attachment point.
fn draw_flags(items: &mut Vec<Item>, span: &StemSpan, space: f64, mb: usize, opts: &RenderOptions, tab: bool) {
    // The upper curl reaches 3.25 glyph spaces above the origin. Drop
    // the TAB outline below the lowest fret; its built-in stem still
    // overlaps the drawn stem (even the eighth has 0.94 glyph spaces).
    let origin_y = if tab { span.y_end + 0.46 * space } else { span.y_end };
    let down = span.direction == stems::StemDirection::Down;
    if let Some(code) = glyphs::flag_for(span.beams, down) {
        items.push(Item::Glyph {
            code,
            x: span.x - opts.stems.stroke_spaces * 0.5 * space,
            y: origin_y,
            space_mm: if tab { 0.72 * space } else { space },
            rotate_deg: 0.0,
            class: "flag",
            data: vec![
                ("mb", mb.to_string()),
                ("beat", span.beat.to_string()),
                ("level", span.beams.to_string()),
            ],
        });
    }
}

// Wider string spacing should separate stacked frets without enlarging
// the digits (and their white outlines) by the same amount.
fn fret_size_mm(space: f64) -> f64 {
    (1.35 * space).min(3.04)
}

// Estimated advances for the SVG sans-serif face. Include its white outline
// in the occupied area, but keep slide endpoints relative to the ink.
fn finger_label(n:&NoteModel)->String {
    let mut label=String::new();
    for (v,symbols) in [(&n.left_finger,"T1234"),(&n.right_finger,"pimac")] {
        if let Some(i)=["P","I","M","A","C"].iter().position(|x|*x==v.trim()) {
            label.push(symbols.as_bytes()[i] as char);
        }
    }
    label
}

fn fret_width(n: &NoteModel, space: f64) -> f64 {
    2.0 * fret_ink_half(n, space) + FRET_HALO_EM * fret_size_mm(space)
}

pub(crate) const FRET_HALO_EM: f64 = 0.13;

fn fret_ink_half(n: &NoteModel, space: f64) -> f64 {
    let em: f64 = fret_text(n).chars().map(|c| match c {
        '(' | ')' => 0.333,
        '.' => 0.278,
        '<' | '>' => 0.584,
        '?' => 0.611,
        _ => 0.556,
    }).sum();
    em * fret_size_mm(space) * 0.5
}

/// Right edge of a centred TAB number, including its halo and finger labels.
pub(super) fn bend_tail_offset(n: &NoteModel, space: f64) -> f64 {
    fret_width(n, space) * 0.5 + (0.12 + 0.5 * finger_label(n).len() as f64) * space
}

fn circled_tab_value(beat: &BeatModel) -> bool {
    beat.nominal_quarters() >= 2.0 - 1e-9 && beat.notes.len() == 1 && {
        let n = &beat.notes[0];
        n.fret.is_some() && !n.dead && !n.ghost && !n.tie_destination
            && n.harmonic.is_none() && n.bend.is_none() && n.slide.is_none()
            && !n.accent.is_staccato() && finger_label(n).is_empty()
    }
}

fn long_fret_radius(n: &NoteModel, space: f64) -> f64 {
    fret_ink_half(n, space) + 0.26 * fret_size_mm(space)
}

/// A chord shares one centre. Keep a small gap between adjacent outlines.
pub fn tab_slot_min_mm(beat: &BeatModel, space: f64) -> f64 {
    if beat.rest || (beat.notes.is_empty() && !beat.dead_slapped) {
        let rest = glyphs::rest_for_quarters(beat.nominal_quarters(), beat.dots);
        return (glyphs::glyph(rest).advance + 0.65 + 0.6 * beat.dots.clamp(0, 2) as f64) * space;
    }
    if beat.notes.is_empty() || (beat.slashed && !beat.notes.iter().any(|n| n.tie_destination)) {
        return 1.2 * space;
    }
    if circled_tab_value(beat) {
        let dot_room = beat.dots.clamp(0, 2) as f64 * 1.2;
        return 2.0 * long_fret_radius(&beat.notes[0], space) + (0.42 + dot_room) * space;
    }
    let widest = beat.notes.iter().map(|n| fret_width(n, space)+finger_label(n).len() as f64*space).fold(0.0, f64::max);
    // The bend lives to the right of the centred fret, not above the whole slot.
    let minimum = beat.notes.iter().filter(|n| n.bend.is_some())
        .map(|n| 2.0 * (bend_tail_offset(n, space) + 1.55 * space))
        .fold(0.0, f64::max);
    let gap = if beat.notes.len() > 1 && beat.notes.iter().any(|n| n.accent.is_staccato()) {
        1.1 // per-string dots sit to the left of the chord
    } else if beat.notes.iter().any(|n| n.slide.is_some() || n.hopo_origin) {
        0.95
    } else {
        0.52
    };
    (widest + gap * space).max(minimum)
}

/// Borrow only the missing width from other slots in the same measure.
/// An oversized measure still fits its barlines at extreme zoom.
fn fit_tab_slots(widths: &mut [f64], voice: &[BeatModel], space: f64) {
    let minima: Vec<_> = voice.iter().filter(|b| b.duration > Rat::ZERO)
        .map(|b| tab_slot_min_mm(b, space)).collect();
    if widths.len() != minima.len() { return; }
    let mut deficit = 0.0;
    let mut spare = 0.0;
    for (&w, &min) in widths.iter().zip(&minima) {
        deficit += (min - w).max(0.0);
        spare += (w - min).max(0.0);
    }
    if deficit <= 1e-9 { return; }
    let scale = if deficit > spare {
        widths.iter().sum::<f64>() / minima.iter().sum::<f64>()
    } else { 1.0 };
    let keep = if spare > deficit { 1.0 - deficit / spare } else { 0.0 };
    for (w, min) in widths.iter_mut().zip(minima) {
        *w = min * scale + (*w - min).max(0.0) * keep;
    }
}

/// TAB line index for a 0-based-from-lowest string: the top line is the highest string.
pub(super) fn tab_line(string: i32, lines: usize) -> usize {
    let idx = string.max(0) as usize;
    lines.saturating_sub(1).saturating_sub(idx)
}

// ---- Standard notation spelling, key signatures and spacing -----------------

/// Horizontal padding (in staff spaces) before the clef / between header items.
const NOTATION_CLEF_PAD: f64 = 0.65;
const NOTATION_CLEF_GAP: f64 = 0.22;
const NOTATION_KEY_GAP: f64 = 0.16;
/// Clear gap between the last header glyph (time signature / key / clef) and
/// the ink of the first note, INCLUDING any accidental reaching left of it.
const NOTATION_HEADER_NOTE_GAP: f64 = 1.60;
/// Minimum clear gap between neighbouring beats' ink in notation.
const NOTATION_BEAT_GAP: f64 = 0.75;
/// Minimum clear gap after the last beat before the barline.
const NOTATION_END_GAP: f64 = 0.60;

/// Base header width needed by a system-start bar in notation. The layout
/// formula puts the first beat at bar_left + 3.0mm + header + 0.885mm.
/// `first_left_spaces` is how far the first beat's ink (head, stem, accidental)
/// reaches left of its anchor; the header must leave room for all of it.
fn notation_header_base_raw(
    clef: Option<&str>,
    acc: i64,
    time: Option<&str>,
    space: f64,
    first_left_spaces: f64,
) -> f64 {
    let (clef_code, _) = clef_details(clef.unwrap_or("G2"));
    let clef_adv = glyphs::glyph(clef_code).advance;
    let key_count = acc.unsigned_abs().min(7) as f64;
    let key_adv = glyphs::glyph(if acc >= 0 { GlyphCode::Sharp } else { GlyphCode::Flat }).advance;
    let key_w = if key_count > 0.0 {
        key_count * key_adv * 0.95 + NOTATION_KEY_GAP
    } else {
        0.0
    };
    let time_w = match time.and_then(parse_time) {
        Some((num, den)) => glyphs::glyph(GlyphCode::TimeSig(num))
            .advance
            .max(glyphs::glyph(GlyphCode::TimeSig(den)).advance),
        None => 0.0,
    };
    let trailing = first_left_spaces.max(0.0) + NOTATION_HEADER_NOTE_GAP;
    let total_spaces = NOTATION_CLEF_PAD + clef_adv + NOTATION_CLEF_GAP + key_w + time_w + trailing;
    total_spaces * space - (3.0 + 0.885)
}

/// Clef glyph and the staff position (in diatonic steps above the bottom line)
/// of its registration line: G clef on G4 (line 2), F clef on F3 (line 6),
/// C clef on the middle line (4) or the tenor line (6).
fn clef_details(clef: &str) -> (GlyphCode, f64) {
    match clef {
        "F4" | "F3" | "F2" | "F5" => (GlyphCode::BassClef, 6.0),
        "C3" => (GlyphCode::AltoClef, 4.0),
        "C4" => (GlyphCode::AltoClef, 6.0),
        "C5" => (GlyphCode::AltoClef, 8.0),
        _ => (GlyphCode::TrebleClef, 2.0),
    }
}

/// Diatonic pitch number of the lowest staff line for a clef.
fn clef_bottom_diatonic(clef: &str) -> f64 {
    match clef {
        "F4" | "F3" | "F2" | "F5" => 18.0, // G2 = 2*7 + 4
        "C3" => 24.0,                     // alto: bottom line F3
        "C4" => 22.0,                     // tenor: bottom line D3
        "C5" => 20.0,
        _ => 30.0,                        // treble: bottom line E4
    }
}

/// Key signature accidentals in standard order placed on the correct lines and
/// spaces of the given clef (positions are staff steps above the bottom line).
fn key_positions_for(clef: &str, accidentals: i64) -> Vec<f64> {
    let n = accidentals.unsigned_abs().min(7) as usize;
    let table = match clef {
        "F4" | "F3" | "F2" | "F5" => {
            if accidentals > 0 {
                [6.0, 3.0, 7.0, 4.0, 1.0, 5.0, 2.0]
            } else {
                [2.0, 5.0, 1.0, 4.0, 0.0, 3.0, -1.0]
            }
        }
        "C3" => {
            if accidentals > 0 {
                [7.0, 4.0, 8.0, 5.0, 2.0, 6.0, 3.0]
            } else {
                [3.0, 6.0, 2.0, 5.0, 1.0, 4.0, 0.0]
            }
        }
        "C4" => {
            if accidentals > 0 {
                [2.0, 6.0, 3.0, 7.0, 4.0, 8.0, 5.0]
            } else {
                [5.0, 8.0, 4.0, 7.0, 3.0, 6.0, 2.0]
            }
        }
        _ => {
            if accidentals > 0 {
                [8.0, 5.0, 9.0, 6.0, 3.0, 7.0, 4.0]
            } else {
                [4.0, 7.0, 3.0, 6.0, 2.0, 5.0, 1.0]
            }
        }
    };
    table[..n].to_vec()
}

/// Alteration (in semitones) that the key signature applies to a letter step.
fn key_signature_alter(accidentals: i64, step: i32) -> i32 {
    const SHARP_ORDER: [i32; 7] = [3, 0, 4, 1, 5, 2, 6]; // F C G D A E B
    const FLAT_ORDER: [i32; 7] = [6, 2, 5, 1, 4, 0, 3];  // B E A D G C F
    let n = accidentals.unsigned_abs().min(7) as usize;
    if accidentals > 0 && SHARP_ORDER[..n].contains(&step) {
        1
    } else if accidentals < 0 && FLAT_ORDER[..n].contains(&step) {
        -1
    } else {
        0
    }
}

#[derive(Clone, Copy, Debug)]
struct NoteSpelling {
    /// Diatonic steps above the bottom staff line (0 = bottom line).
    staff_index: f64,
    step: i32,
    octave: i32,
    alter: i32,
}

/// Resolve the written pitch and its staff position for one note.
///
/// Sources, in GPIF order: explicit TransposedPitch (written), Tone+Octave
/// (written), Midi (sounding), or string+fret against the track tuning
/// (sounding; written = sounding - instrument transposition, so guitar sounds
/// an octave below its notation). Dead notes have no pitch and sit on the
/// middle staff line instead of being guessed as an open string.
fn notation_spelling(
    n: &NoteModel,
    clef: &str,
    tuning: &[i32],
    transposition: i32,
    dead: bool,
    key_alters: i64,
    drum: bool,
) -> NoteSpelling {
    if drum {
        return NoteSpelling { staff_index: drum_position(n).0, step: -1, octave: 0, alter: 0 };
    }
    let base = clef_bottom_diatonic(clef);
    if dead {
        return NoteSpelling { staff_index: 4.0, step: -1, octave: 0, alter: 0 };
    }
    if let Some((step, octave, alter)) = n.written {
        let d = octave * 7 + step;
        return NoteSpelling { staff_index: d as f64 - base, step, octave, alter };
    }
    let written_midi = if let (Some(tone), Some(octave)) = (n.tone, n.octave) {
        // GPX Tone+Octave is the written pitch.
        Some(12 * (octave + 1) + tone)
    } else {
        let sounding = if let Some(m) = n.midi {
            Some(m)
        } else if let Some(fret) = n.fret {
            tuning.get(n.string.max(0) as usize).map(|open| open + fret)
        } else {
            None
        };
        sounding.map(|s| s - transposition)
    };
    if let Some(midi) = written_midi {
        let use_flats = key_alters < 0;
        let (step, alter) = spell_pitch_class(midi.rem_euclid(12), use_flats);
        let octave = midi.div_euclid(12) - 1;
        let d = octave * 7 + step;
        return NoteSpelling { staff_index: d as f64 - base, step, octave, alter };
    }
    // No pitch (e.g. a percussion slot without Element): keep it on the middle
    // line, never pretend it is an open string.
    NoteSpelling { staff_index: 4.0, step: -1, octave: 0, alter: 0 }
}

// GP percussion fallback conventions (alphaTab PercussionMapper):
// https://github.com/CoderLine/alphaTab/blob/develop/packages/alphatab/src/model/PercussionMapper.ts
// GPIF StaffLine is measured down from the top. Layout measures up from the bottom.
fn drum_position(n: &NoteModel) -> (f64, Option<GlyphCode>) {
    use GlyphCode::*;
    let key = n.midi.or_else(|| crate::model::drum_note(n.element, n.variation))
        .or_else(|| n.tone.zip(n.octave).map(|(tone, oct)| 12 * (oct + 1) + tone))
        .or(n.fret);
    let (line, head) = match key.unwrap_or(-1) {
        35 => (8, None), 36 => (7, None),
        37 => (3, Some(NoteX)), 38 | 40 => (3, None), 91 => (3, Some(DiamondWhite)),
        41 | 43 => (6, None), 45 => (5, None), 47 => (4, None), 48 => (2, None), 50 => (1, None),
        44 => (9, Some(NoteX)), 42 => (-1, Some(NoteX)),
        46 => (-1, Some(CircleX)), 92 => (-1, Some(CircleSlash)),
        51 | 59 | 93 | 94 => (0, Some(NoteX)), 53 => (0, Some(DiamondWhite)),
        49 | 97 => (-2, Some(HeavyX)), 57 | 98 => (-1, Some(HeavyX)),
        52 | 96 => (-3, Some(HeavyXHat)), 55 | 95 => (-2, Some(NoteX)),
        99 => (1, Some(TriangleUpBlack)), 100 => (1, Some(NoteX)),
        56 => (0, Some(TriangleUpBlack)), 101 => (0, Some(NoteX)),
        102 => (-1, Some(TriangleUpBlack)), 103 => (-1, Some(NoteX)),
        _ => (4, None),
    };
    (8. - n.drum_mark.map_or(line, |mark| mark.line) as f64, head)
}

fn note_head(n: &NoteModel, drum: bool, base: GlyphCode) -> GlyphCode {
    if n.dead { return GlyphCode::NoteX; }
    if !drum { return base; }
    let index = match base { GlyphCode::NoteWhole => 2, GlyphCode::NoteHalf => 1, _ => 0 };
    n.drum_mark.and_then(|m| m.heads[index]).or_else(|| drum_position(n).1).unwrap_or(base)
}

fn spell_pitch_class(pc: i32, flats: bool) -> (i32, i32) {
    const SHARP: [(i32, i32); 12] = [
        (0, 0), (0, 1), (1, 0), (1, 1), (2, 0), (3, 0),
        (3, 1), (4, 0), (4, 1), (5, 0), (5, 1), (6, 0),
    ];
    const FLAT: [(i32, i32); 12] = [
        (0, 0), (1, -1), (1, 0), (2, -1), (2, 0), (3, 0),
        (4, -1), (4, 0), (5, -1), (5, 0), (6, -1), (6, 0),
    ];
    let table = if flats { &FLAT } else { &SHARP };
    table[pc.clamp(0, 11) as usize]
}

fn chord_average_index(
    beat: &BeatModel,
    clef: &str,
    tuning: &[i32],
    transposition: i32,
    drum: bool,
) -> Option<f64> {
    let mut sum = 0.0;
    let mut count = 0usize;
    for n in &beat.notes {
        if n.dead {
            continue;
        }
        let sp = notation_spelling(n, clef, tuning, transposition, n.dead, 0, drum);
        sum += sp.staff_index;
        count += 1;
    }
    if count == 0 {
        // chords made only of dead notes use the middle line
        return Some(4.0);
    }
    Some(sum / count as f64)
}

/// Decide stem direction per beat. Beamed groups share one direction (chosen
/// from the group's notes as a whole); unbeamed beats use their own chord.
/// A file-provided TransposedPitchStemOrientation wins when present.
fn notation_stem_directions(
    voice: &[BeatModel],
    time: Option<&str>,
    tuning: &[i32],
    transposition: i32,
    clef: &str,
    drum: bool,
    _key_alters: i64,
    _space: f64,
    opts: &RenderOptions,
) -> Vec<stems::StemDirection> {
    use stems::StemDirection::{Down, Up};
    let mut dirs = vec![Up; voice.len()];
    let group_q = beam_group_quarters(time);
    let mut onsets = Vec::with_capacity(voice.len());
    let mut onset = Rat::ZERO;
    for b in voice {
        onsets.push(onset.to_f64());
        onset = onset.add(b.duration);
    }
    let explicit = |b: &BeatModel| -> Option<stems::StemDirection> {
        if !opts.stems.trust_file_orientation { return None; }
        b.stem_orientation.as_deref().and_then(stems::StemDirection::from_text)
    };
    let fallback = |indices: &[usize]| -> stems::StemDirection {
        let mut sum = 0.0;
        let mut count = 0usize;
        for &k in indices {
            if let Some(avg) = chord_average_index(&voice[k], clef, tuning, transposition, drum) {
                sum += avg;
                count += 1;
            }
        }
        if count == 0 { return Up; }
        if sum / count as f64 >= 4.0 { Down } else { Up }
    };
    let mut i = 0usize;
    while i < voice.len() {
        let b = &voice[i];
        let nominal = b.nominal_quarters();
        let beams = stems::beam_count(nominal);
        if b.rest || b.notes.is_empty() || nominal >= 4.0 - 1e-9 {
            i += 1;
            continue;
        }
        if beams == 0 {
            dirs[i] = explicit(b).unwrap_or_else(|| fallback(&[i]));
            i += 1;
            continue;
        }

        let mut indices = Vec::new();
        let mut j = i;
        while j < voice.len() {
            let bj = &voice[j];
            let nj = bj.nominal_quarters();
            if bj.rest || bj.notes.is_empty() || nj >= 4.0 - 1e-9 || stems::beam_count(nj) == 0 {
                break;
            }
            let bj_bucket = (onsets[j] / group_q + 1e-9).floor() as i64;
            if j>i && !beam_join(voice, j-1, bj_bucket==(onsets[j-1]/group_q+1e-9).floor() as i64){break;}
            indices.push(j);
            j += 1;
        }
        let file_dir = (i..j).find_map(|k| explicit(&voice[k]));
        let dir = file_dir.unwrap_or_else(|| fallback(&indices));
        for k in i..j {
            dirs[k] = dir;
        }
        i = j.max(i + 1);
    }
    dirs
}

fn parse_time(text: &str) -> Option<(u8, u8)> {
    let (n, d) = text.split_once('/')?;
    let num: u8 = n.trim().parse().ok()?;
    let den: u8 = d.trim().parse().ok()?;
    if num <= 9 && den <= 9 {
        Some((num, den))
    } else {
        None
    }
}

/// Horizontal ink extents of one notated beat relative to its anchor, in staff
/// spaces. Left includes accidentals reaching into the preceding gap; right
/// includes dots, stems and (for unbeamed notes) the real SMuFL flag width.
fn notation_beat_extents(
    beat: &BeatModel,
    clef: &str,
    tuning: &[i32],
    transposition: i32,
    drum: bool,
    key_alters: i64,
    direction: stems::StemDirection,
    beamed: bool,
) -> (f64, f64) {
    let nominal = beat.nominal_quarters();
    if beat.rest || beat.notes.is_empty() {
        let code = glyphs::rest_for_quarters(nominal, beat.dots);
        let half = glyphs::glyph(code).advance * 0.5;
        let left = half;
        let mut right = half;
        if beat.dots > 0 {
            right = right.max(1.4 + (beat.dots.max(1) - 1) as f64 * 0.6 + 0.2);
        }
        return (left, right);
    }
    let base_head = glyphs::notehead_for_quarters(nominal, beat.dots);
    let mut left = 0.0_f64;
    let mut right = 0.0_f64;
    let mut max_half = 0.0_f64;
    for n in &beat.notes {
        let head_adv = glyphs::glyph(note_head(n, drum, base_head)).advance;
        let half = head_adv * 0.5;
        max_half = max_half.max(half);
        let mut nl = half;
        let mut nr = half;
        if !n.dead && !drum && !n.tie_destination {
            let sp = notation_spelling(n, clef, tuning, transposition, false, key_alters, drum);
            let key_default = key_signature_alter(key_alters, sp.step);
            if sp.step >= 0 && sp.alter != key_default {
                let acc = match sp.alter {
                    a if a > 0 => GlyphCode::Sharp,
                    a if a < 0 => GlyphCode::Flat,
                    _ => GlyphCode::Natural,
                };
                nl = nl.max(half + 0.22 + glyphs::glyph(acc).advance);
            }
        }
        if beat.dots > 0 {
            nr = nr.max(half + 0.42 + (beat.dots.max(1) - 1) as f64 * 0.42 + 0.20);
        }
        if n.bend.is_some() {
            // Bend arrows and bend labels extend a little beyond the note.
            nr = nr.max(1.9);
        }
        left = left.max(nl);
        right = right.max(nr);
    }
    let beams = stems::beam_count(nominal);
    if nominal < 4.0 - 1e-9 {
        let stem_reach = max_half + 0.03;
        match direction {
            stems::StemDirection::Up => right = right.max(stem_reach),
            stems::StemDirection::Down => left = left.max(stem_reach),
        }
        if !beamed && beams > 0 {
            if let Some(code) = glyphs::flag_for(beams, direction.sign() < 0.0) {
                let adv = glyphs::glyph(code).advance;
                let stem_x = if direction.sign() > 0.0 { stem_reach } else { -stem_reach };
                right = right.max(stem_x + adv);
            }
        }
    }
    (left, right)
}

fn notation_has_beam_neighbor(
    voice: &[BeatModel],
    onsets: &[f64],
    i: usize,
    group_q: f64,
) -> bool {
    let b = &voice[i];
    let nominal = b.nominal_quarters();
    if b.rest || b.notes.is_empty() || nominal >= 4.0 - 1e-9 || stems::beam_count(nominal) == 0 {
        return false;
    }
    let bucket = |on: f64| (on / group_q + 1e-9).floor() as i64;
    let target = bucket(onsets[i]);
    let good = |j: usize| -> bool {
        let bj = &voice[j];
        let nj = bj.nominal_quarters();
        !bj.rest
            && !bj.notes.is_empty()
            && nj < 4.0 - 1e-9
            && stems::beam_count(nj) > 0
            && beam_join(voice, j.min(i), bucket(onsets[j]) == target)
    };
    (i > 0 && good(i - 1)) || (i + 1 < voice.len() && good(i + 1))
}

/// Air required by one bar of notation: its first-beat left ink overhang and
/// the minimum width of every rhythmic slot. Slots are computed from the actual
/// engraved glyphs, so a short 32nd/rest cannot collapse into a neighbour.
fn notation_bar_metrics(
    voice: &[BeatModel],
    time: Option<&str>,
    clef: &str,
    tuning: &[i32],
    transposition: i32,
    drum: bool,
    key_alters: i64,
    space: f64,
    opts: &RenderOptions,
) -> NotationBarMetrics {
    if voice.is_empty() {
        return NotationBarMetrics::default();
    }
    let dirs = notation_stem_directions(voice, time, tuning, transposition, clef, drum, key_alters, space, opts);
    let group_q = beam_group_quarters(time);
    let mut onsets = Vec::with_capacity(voice.len());
    let mut onset = Rat::ZERO;
    for b in voice {
        onsets.push(onset.to_f64());
        onset = onset.add(b.duration);
    }
    let mut extents = Vec::with_capacity(voice.len());
    for (i, b) in voice.iter().enumerate() {
        let beamed = notation_has_beam_neighbor(voice, &onsets, i, group_q);
        extents.push(notation_beat_extents(b, clef, tuning, transposition, drum, key_alters, dirs[i], beamed));
    }
    let mut slots_mm = Vec::with_capacity(voice.len());
    for i in 0..voice.len() {
        let width_spaces = if i + 1 < voice.len() {
            extents[i].1 + extents[i + 1].0 + NOTATION_BEAT_GAP
        } else {
            extents[i].1 + NOTATION_END_GAP
        };
        let notation_mm = width_spaces.max(0.8) * space;
        slots_mm.push(if opts.paired_tab {
            // Both staves centre their glyphs in the same slot. A flag or
            // accidental must fit in its own half, including on the last beat.
            let (left, right) = extents[i];
            let gap = if i + 1 == voice.len() { 2.0 * NOTATION_END_GAP } else { NOTATION_BEAT_GAP };
            let centered = (2.0 * left.max(right) + gap) * space;
            let beat = &voice[i];
            let flagged = stems::beam_count(beat.nominal_quarters()) > 0
                && !beat.rest && !beat.notes.is_empty()
                && !notation_has_beam_neighbor(voice, &onsets, i, group_q);
            let flag_width = if flagged { 2.7 * opts.tab_spacing_mm } else { 0.0 };
            centered.max(flag_width).max(tab_slot_min_mm(beat, opts.tab_spacing_mm))
        } else {
            notation_mm
        });
    }
    NotationBarMetrics {
        first_left_spaces: extents[0].0,
        slots_mm,
    }
}

#[derive(Clone, Debug, Default)]
struct NotationBarMetrics {
    first_left_spaces: f64,
    slots_mm: Vec<f64>,
}

/// Standard-notation line breaker. GP8's stored systems come from TAB widths
/// and can cram 17 dense bars onto one line; notation is broken at A4 width
/// using each bar's real ink requirements instead. Bars stay in order and the
/// vertical pagination below assigns the resulting systems to pages.
fn notation_system_slices(
    layout: &Score,
    model: &ScoreModel,
    style: &PageStyle,
    opts: &RenderOptions,
    space: f64,
    n_bars: usize,
    tuning: &[i32],
    transposition: i32,
    drum: bool,
    slot: usize,
) -> Vec<(usize, usize)> {
    let mut slices: Vec<(usize, usize)> = Vec::new();
    let body_w = style.body_width_mm();
    let anchor_plus_offset = style.begin_bar_line_anchor_mm + style.first_beat_offset_mm;
    let right_margin = style.right_margin_mm;
    // Mirrors style.header_table growth in the drawing pass (system starts only).
    let mut header_bases: std::collections::HashMap<String, f64> = std::collections::HashMap::new();
    let mut cur_start: Option<usize> = None;
    let mut cur_fixed = 0.0_f64;
    let mut cur_max_content = 0.0_f64;
    let mut cur_len = 0usize;
    for mb in 0..n_bars {
        let bar_model = model.bar_of(mb, slot);
        let voice = bar_model.and_then(|b| b.voices.get(opts.voice));
        let master = model.master_bars.get(mb);
        let time = master.and_then(|m| m.time.as_deref());
        let key = master.map(|m| m.accidentals).unwrap_or(0);
        let clef = bar_model
            .and_then(|b| b.clef.clone())
            .or_else(|| gp_layout::calibrate::bar_header_at(layout, mb, false, slot).clef)
            .unwrap_or_else(|| "G2".to_string());
        let metrics = voice
            .map(|v| notation_bar_metrics(v, time, &clef, tuning, transposition, drum, key, space, opts))
            .unwrap_or_default();
        let min_content: f64 = metrics.slots_mm.iter().sum();
        let end_extra = if mb + 1 == n_bars { style.end_barline_extra_mm } else { 0.0 };
        let cont_fixed = anchor_plus_offset + right_margin + end_extra;
        let fits = cur_len > 0
            && cur_fixed + cont_fixed + (cur_len + 1) as f64 * cur_max_content.max(min_content)
                <= body_w + 1e-6;
        if fits {
            cur_fixed += cont_fixed;
            cur_max_content = cur_max_content.max(min_content);
            cur_len += 1;
            continue;
        }
        if cur_len > 0 {
            slices.push((cur_start.unwrap_or(0), cur_len));
        }
        // This bar opens a system: work out its engraved header including the
        // first note's left ink (accidentals) and keep the largest width seen
        // for the same clef/key/time combination, exactly as the drawing pass.
        let raw_base = notation_header_base_raw(
            Some(&clef),
            key,
            time,
            space,
            metrics.first_left_spaces,
        )
        .max(style.system_header_mm);
        let header_key = format!("{}|{}|{}", clef, key, time.unwrap_or("-"));
        let base = header_bases.get(&header_key).copied().unwrap_or(style.system_header_mm).max(raw_base);
        header_bases.insert(header_key, base);
        let score_extra = if mb == 0 { style.score_start_extra_mm } else { 0.0 };
        cur_start = Some(mb);
        cur_fixed = anchor_plus_offset + right_margin + end_extra + base + score_extra;
        cur_max_content = min_content;
        cur_len = 1;
    }
    if cur_len > 0 {
        slices.push((cur_start.unwrap_or(0), cur_len));
    }
    if slices.is_empty() {
        slices.push((0, n_bars.max(1)));
    }
    slices
}

fn fret_text(n: &NoteModel) -> String {
    // Dead notes are unpitched "x" hits. Ghost notes keep their real fret and
    // are wrapped in parentheses (Guitar Pro's TAB convention). An absent fret
    // is unknown pitch, never an open string: display "?" instead of "0".
    if n.dead {
        return "x".to_string();
    }
    // Guitar Pro's TAB puts the touched fret of a natural harmonic in angle
    // brackets (<7>, <12>); pinch/artificial harmonics keep the stopped fret
    // as the main number and identify themselves with the technique label.
    if let Some(harmonic) = n.harmonic.as_ref() {
        if harmonic.kind == HarmonicType::Natural && !n.ghost {
            let touch = harmonic.fret.filter(|v| v.is_finite() && *v != 0.0)
                .or_else(|| n.fret.map(|f| f as f32));
            if let Some(value) = touch {
                let rounded = (value * 10.0).round() / 10.0;
                let number = if (rounded - rounded.round()).abs() < 0.001 {
                    format!("{}", rounded.round() as i64)
                } else {
                    format!("{rounded:.1}")
                };
                return format!("<{number}>");
            }
        }
    }
    let Some(fret) = n.fret else {
        return if n.ghost { "(?)".to_string() } else { "?".to_string() };
    };
    if n.ghost {
        return format!("({fret})");
    }
    if n.tie_destination {
        format!("({fret})")
    } else {
        fret.to_string()
    }
}

/// Decide whether this page is tablature and how big one staff space is.
pub fn resolve_staff(layout: &Score, model: &ScoreModel, opts: &RenderOptions) -> Side {
    let track = model.tracks.get(opts.track);
    let strings = track
        .map(|t| t.strings)
        .filter(|n| *n >= 4)
        .unwrap_or(6);
    match opts.staff {
        StaffChoice::Tab => Side {
            tab: true,
            lines: strings,
            space_mm: opts.tab_spacing_mm,
        },
        StaffChoice::Notation => Side {
            tab: false,
            lines: 5,
            space_mm: opts.notation_spacing_mm,
        },
        StaffChoice::Auto => {
            let tab = track.map(|t| t.tab).unwrap_or(false);
            if tab {
                Side {
                    tab: true,
                    lines: strings,
                    space_mm: opts.tab_spacing_mm,
                }
            } else {
                let _ = layout;
                Side {
                    tab: false,
                    lines: 5,
                    space_mm: opts.notation_spacing_mm,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab_test_beat(fret: i32, ghost: bool) -> BeatModel {
        BeatModel {
            duration: Rat::new(1, 4),
            notes: vec![NoteModel { fret: Some(fret), ghost, ..Default::default() }],
            ..Default::default()
        }
    }

    #[test]
    fn paired_last_flag_has_clearance_on_both_sides() {
        let mut opts = RenderOptions::default();
        opts.paired_tab = true;
        let voice = [tab_test_beat(5, false)];
        let metrics = notation_bar_metrics(&voice, Some("4/4"), "G2", &[40], 0, false, 0, 1.5, &opts);
        assert!(metrics.slots_mm[0] >= 2.7 * opts.tab_spacing_mm);
    }

    #[test]
    fn tab_padding_uses_widest_label_and_preserves_roomy_slots() {
        let single = tab_test_beat(7, false);
        let double = tab_test_beat(12, false);
        let mut chord = tab_test_beat(12, true);
        let min = tab_slot_min_mm(&chord, 2.25);
        chord.notes.push(NoteModel { string: 1, fret: Some(3), ..Default::default() });
        assert_eq!(tab_slot_min_mm(&chord, 2.25), min);
        assert!(min > tab_slot_min_mm(&double, 2.25));
        assert!(tab_slot_min_mm(&double, 2.25) > tab_slot_min_mm(&single, 2.25));
        let mut widths = [4.0, 6.0, 9.0];
        fit_tab_slots(&mut widths, &[single, double, chord], 2.25);
        assert_eq!(widths, [4.0, 6.0, 9.0]);
    }

    #[test]
    fn tab_padding_borrows_spare_space_without_moving_barlines() {
        let voice = [tab_test_beat(7, false), tab_test_beat(12, true), tab_test_beat(8, false)];
        let mut widths = [6.0, 2.0, 6.0];
        fit_tab_slots(&mut widths, &voice, 2.25);
        assert_eq!(widths[0], widths[2]);
        for (w, beat) in widths.iter().zip(&voice) {
            assert!(*w >= tab_slot_min_mm(beat, 2.25));
        }
        assert!((widths.iter().sum::<f64>() - 14.0).abs() < 1e-9);
        let mut cramped = [1.0; 3];
        fit_tab_slots(&mut cramped, &voice, 2.25);
        assert!((cramped.iter().sum::<f64>() - 3.0).abs() < 1e-9);
        assert!(cramped[1] > cramped[0] && cramped[0] > 0.0);
    }

    #[test]
    fn kit_uses_gp_staff_lines_and_articulation_specific_heads() {
        use GlyphCode::*;
        for (key, position, head) in [
            (36, 1., NoteBlack), (38, 5., NoteBlack), (42, 9., NoteX),
            (46, 9., CircleX), (92, 9., CircleSlash), (49, 10., HeavyX),
            (53, 8., DiamondWhite), (52, 11., HeavyXHat), (44, -1., NoteX),
        ] {
            let n = NoteModel { midi: Some(key), ..Default::default() };
            assert_eq!(drum_position(&n).0, position);
            assert_eq!(note_head(&n, true, NoteBlack), head);
        }
        let mut n = NoteModel { element: Some(10), variation: Some(2), ..Default::default() };
        assert_eq!(note_head(&n, true, NoteBlack), CircleX);
        n.drum_mark = Some(crate::model::DrumMark { line: 2, heads: [Some(HeavyX), None, None] });
        assert_eq!(drum_position(&n).0, 6.);
        assert_eq!(note_head(&n, true, NoteBlack), HeavyX);
    }

    #[test]
    fn notation_spelling_resolves_written_pitch_and_dead_notes() {
        let tuning = [40, 45, 50, 55, 59, 64];
        let mut n = NoteModel::default();
        // Sounding low E, written an octave higher (guitar convention).
        n.string = 0;
        n.fret = Some(0);
        let sp = notation_spelling(&n, "G2", &tuning, -12, false, 0, false);
        assert_eq!((sp.step, sp.octave, sp.alter), (2, 3, 0));
        assert_eq!(sp.staff_index, -7.0, "written E3 on a treble staff");
        // A genuine open string is still fret 0 / a real pitch.
        assert_eq!(fret_text(&n), "0");
        // The same note in bass clef sits relative to G2 (bottom line = 18).
        let bass = notation_spelling(&n, "F4", &tuning, -12, false, 0, false);
        assert_eq!(bass.staff_index, 23.0 - 18.0);
        // Dead notes are unpitched: middle line, x in TAB, never "0".
        let mut dead = NoteModel::default();
        dead.string = 0;
        dead.dead = true;
        let d = notation_spelling(&dead, "G2", &tuning, -12, true, 0, false);
        assert_eq!(d.staff_index, 4.0);
        assert_eq!(fret_text(&dead), "x");
        // A missing fret is unknown, not an open string.
        let mut missing = NoteModel::default();
        missing.string = 0;
        assert_eq!(fret_text(&missing), "?");
        missing.ghost = true;
        assert_eq!(fret_text(&missing), "(?)");
        let mut ghost = NoteModel::default();
        ghost.string = 2;
        ghost.fret = Some(7);
        ghost.ghost = true;
        assert_eq!(fret_text(&ghost), "(7)");
        // D3 open + fret 7 = sounding A3, written A4 = staff step 3 (second space).
        assert_eq!(notation_spelling(&ghost, "G2", &tuning, -12, false, 0, false).staff_index,
                   3.0, "ghost keeps the real written pitch");
        // Natural harmonics print the touched node in angle brackets and carry
        // N.H.; other families keep their stopped fret and use A.H./P.H./etc.
        let mut natural = NoteModel::default();
        natural.string = 0;
        natural.fret = Some(7);
        natural.harmonic = Some(crate::model::HarmonicData { kind: HarmonicType::Natural, fret: Some(7.0) });
        assert_eq!(fret_text(&natural), "<7>");
        assert_eq!(technique_label(&natural), Some("N.H."));
        let mut fractional = natural.clone();
        fractional.harmonic.as_mut().unwrap().fret = Some(2.4);
        assert_eq!(fret_text(&fractional), "<2.4>");
        let mut pinch = NoteModel::default();
        pinch.string = 4;
        pinch.fret = Some(4);
        pinch.harmonic = Some(crate::model::HarmonicData { kind: HarmonicType::Pinch, fret: Some(24.0) });
        assert_eq!(fret_text(&pinch), "4", "non-natural TAB keeps the stopped fret");
        assert_eq!(technique_label(&pinch), Some("P.H."));
        let mut expressive = NoteModel::default();
        expressive.vibrato = crate::model::Vibrato::Wide;
        expressive.accent = crate::model::AccentFlags(9);
        assert_eq!(overhead_label(&expressive).as_deref(), Some(">"));
        expressive.vibrato = crate::model::Vibrato::None;
        expressive.trill = Some(73);
        expressive.accent = crate::model::AccentFlags(4 | 16);
        assert_eq!(overhead_label(&expressive).as_deref(), Some("tr ^-"));
    }

    #[test]
    fn key_signatures_alter_correct_steps_and_place_by_clef() {
        assert_eq!(key_signature_alter(2, 3), 1); // F# in D major
        assert_eq!(key_signature_alter(2, 0), 1); // C# in D major
        assert_eq!(key_signature_alter(2, 4), 0); // G natural
        assert_eq!(key_signature_alter(-2, 6), -1); // Bb in Bb major
        assert_eq!(key_signature_alter(-2, 2), -1); // Eb in Bb major
        assert_eq!(key_signature_alter(-2, 3), 0); // F natural
        assert_eq!(key_signature_alter(0, 3), 0);
        assert_eq!(key_positions_for("G2", 2), vec![8.0, 5.0]);
        assert_eq!(key_positions_for("G2", -2), vec![4.0, 7.0]);
        assert_eq!(key_positions_for("F4", 2), vec![6.0, 3.0]);
        assert_eq!(key_positions_for("F4", -2), vec![2.0, 5.0]);
    }

    #[test]
    fn clefs_register_on_their_standard_staff_lines() {
        assert_eq!(clef_details("G2"), (GlyphCode::TrebleClef, 2.0));
        assert_eq!(clef_details("F4"), (GlyphCode::BassClef, 6.0));
        assert_eq!(clef_details("C3"), (GlyphCode::AltoClef, 4.0));
        assert_eq!(clef_details("C4"), (GlyphCode::AltoClef, 6.0));
        assert_eq!(clef_bottom_diatonic("G2"), 30.0);
        assert_eq!(clef_bottom_diatonic("F4"), 18.0);
    }

    #[test]
    fn bravura_glyphs_are_filled_outlines_with_expected_smufl_codes() {
        for code in [
            GlyphCode::TrebleClef, GlyphCode::BassClef, GlyphCode::AltoClef,
            GlyphCode::Sharp, GlyphCode::Flat, GlyphCode::Natural, GlyphCode::AugDot,
            GlyphCode::RestWhole, GlyphCode::RestQuarter, GlyphCode::Rest8th,
            GlyphCode::NoteWhole, GlyphCode::NoteHalf, GlyphCode::NoteBlack, GlyphCode::NoteX,
            GlyphCode::Flag8Up, GlyphCode::Flag16Down,
        ] {
            let g = glyphs::glyph(code);
            assert!(matches!(g.shape, crate::glyphs::GlyphShape::FilledPath(p) if p.len() > 20), "real outline for {code:?}");
            assert!(g.advance > 0.3, "positive advance for {code:?}");
        }
        assert_eq!(glyphs::glyph(GlyphCode::TrebleClef).code.code(), 0xE050);
        assert_eq!(glyphs::glyph(GlyphCode::NoteX).code.code(), 0xE0A9);
        assert_eq!(glyphs::flag_for(1, false), Some(GlyphCode::Flag8Up));
        assert_eq!(glyphs::flag_for(2, true), Some(GlyphCode::Flag16Down));
        assert_eq!(glyphs::notehead_for_quarters(0.5, 0), GlyphCode::NoteBlack);
        assert_eq!(glyphs::notehead_for_quarters(2.0, 0), GlyphCode::NoteHalf);
        assert_eq!(glyphs::rest_for_quarters(0.25, 0), GlyphCode::Rest16th);
    }

    #[test]
    fn engraved_slots_keep_dense_rests_and_short_notes_apart() {
        let space = 1.5;
        let opts = RenderOptions::default();
        let tuning = [40, 45, 50, 55, 59, 64];
        let mut rest_half = BeatModel::default();
        rest_half.rest = true;
        rest_half.duration = Rat::new(2, 1);
        let mut rest_eighth = BeatModel::default();
        rest_eighth.rest = true;
        rest_eighth.duration = Rat::new(1, 2);
        let mut note = BeatModel::default();
        note.duration = Rat::new(1, 2);
        let mut n = NoteModel::default();
        n.string = 2;
        n.fret = Some(5);
        note.notes = vec![n];
        let voice = vec![rest_half, note.clone(), rest_eighth.clone(), note, rest_eighth];
        let metrics = notation_bar_metrics(
            &voice, Some("4/4"), "G2", &tuning, -12, false, 0, space, &opts,
        );
        assert_eq!(metrics.slots_mm.len(), 5);
        // Each of the first four slots includes the next symbol's left ink and
        // a mandatory clear gap; the rhythmic short note cannot collapse.
        for w in &metrics.slots_mm[..4] {
            assert!(*w >= 1.8 * space, "slot too narrow: {w:.2} mm");
        }
        assert!(metrics.slots_mm[4] >= 1.0 * space);
        assert!(metrics.slots_mm.iter().sum::<f64>() > 10.0,
            "dense bar needs real width, got {:.2} mm", metrics.slots_mm.iter().sum::<f64>());
    }

    #[test]
    fn system_header_clearance_counts_a_first_beat_accidental() {
        let space = 1.5;
        let opts = RenderOptions::default();
        let tuning = [40, 45, 50, 55, 59, 64];
        let make_voice = |alter: i32| -> Vec<BeatModel> {
            let mut n = NoteModel::default();
            n.written = Some((3, 4, alter)); // F4 natural or F#4
            let mut b = BeatModel::default();
            b.duration = Rat::new(1, 1);
            b.notes = vec![n];
            vec![b]
        };
        let m_nat = notation_bar_metrics(&make_voice(0), Some("4/4"), "G2", &tuning, -12, false, 0, space, &opts);
        let m_sharp = notation_bar_metrics(&make_voice(1), Some("4/4"), "G2", &tuning, -12, false, 0, space, &opts);
        assert!(m_sharp.first_left_spaces > m_nat.first_left_spaces + 1.2);
        let base_nat = notation_header_base_raw(Some("G2"), 0, Some("4/4"), space, m_nat.first_left_spaces);
        let base_sharp = notation_header_base_raw(Some("G2"), 0, Some("4/4"), space, m_sharp.first_left_spaces);
        assert!(base_sharp - base_nat > 1.5,
            "header must reserve the accidental's left overhang ({base_sharp:.2} vs {base_nat:.2})");
    }

    #[test]
    fn real_lead_fixture_bar_two_gets_readable_spacing_on_natural_a4() {
        let path = std::path::Path::new(r"E:/re-guitarpro/samples/言って.gpx");
        if !path.exists() {
            return;
        }
        let opts = RenderOptions {
            staff: StaffChoice::Notation,
            track: 0,
            stretch: 1.0,
            ..RenderOptions::default()
        };
        let (page, _) = crate::render(path, &opts).expect("render lead notation");
        assert!((page.width_mm - 210.0).abs() < 0.01, "A4 width, not stretched TAB paper");
        let sys = page.systems.iter().find(|s| s.bars.iter().any(|b| b.mb == 1)).expect("bar 2");
        assert!(sys.bars.len() <= 15, "dense bars must not be crammed 17 per line");
        let bar2 = sys.bars.iter().find(|b| b.mb == 1).unwrap();
        assert_eq!(bar2.marks.len(), 5, "half rest + two eighth notes/rests");
        for pair in bar2.marks.windows(2) {
            let gap = pair[1].x_mm - pair[0].x_mm;
            assert!(gap >= 2.2, "bar 2 slot spacing collapsed to {gap:.2} mm");
        }
    }

    #[test]
    fn real_simile_bars_are_engraved_as_repeat_shorthand_not_blank() {
        let path = std::path::Path::new(r"F:/guitar tab/Hana to Mizuame,Saishuu Densha.gp");
        if !path.exists() { return; }
        let opts = RenderOptions { staff: StaffChoice::Tab, track: 3, all_pages: true, ..RenderOptions::default() };
        let (page, _) = crate::render(path, &opts).expect("render Guitar3 TAB");
        let mut marked = Vec::new();
        for item in &page.items {
            if let Item::Line { class, data, .. } = item {
                if *class == "simile-slash" {
                    if let Some(mb) = data.iter().find(|(k, _)| *k == "mb").and_then(|(_, v)| v.parse::<usize>().ok()) {
                        marked.push(mb);
                    }
                }
            }
        }
        assert!(marked.contains(&81) && marked.contains(&82), "bars 82 and 83 are Simple similes, marked={marked:?}");
        let rests_inside_simile = page.items.iter().any(|item| matches!(item,
            Item::Glyph { code, class: "rest", data, .. }
            if matches!(code, GlyphCode::RestWhole | GlyphCode::RestHalf | GlyphCode::RestQuarter)
                && data.iter().any(|(k, v)| *k == "mb" && v == "81")));
        assert!(!rests_inside_simile, "a simile bar must show its repeat mark, not a rest");
    }

    #[test]
    fn dynamics_follow_sounding_beats_across_rows() {
        use crate::model::{BarModel, MasterBarModel};
        let mut model = ScoreModel::default();
        let note = |d: &str| BeatModel {
            dynamic: Some(d.into()), notes: vec![NoteModel::default()], ..Default::default()
        };
        for (id, voice) in [
            vec![note("F"), note("F")],
            vec![BeatModel { rest: true, dynamic: Some("P".into()), ..Default::default() }],
            vec![note("F"), note("MF"), note("MF"), note("PP")],
        ].into_iter().enumerate() {
            model.master_bars.push(MasterBarModel { bar_ids: vec![id as i64], ..Default::default() });
            model.bars.insert(id as i64, BarModel { voices: vec![voice], ..Default::default() });
        }
        let all = dynamic_marks(&model, 0, 0, 0, 3);
        assert_eq!(all.len(), 3);
        assert_eq!(all[&(0, 0)], "F");
        let row = dynamic_marks(&model, 0, 0, 2, 1);
        assert_eq!(row.len(), 2);
        assert_eq!(row[&(2, 1)], "MF");
        assert_eq!(row[&(2, 3)], "PP");
    }

    #[test]
    fn paired_guitar_keeps_one_clear_technique_lane() {
        let path = std::path::Path::new(r"F:/guitar tab/Guitar Pro File/忘れてやらない.gp");
        if !path.exists() { return; }
        let (layout, model) = crate::model::load(path).unwrap();
        let mut style = PageStyle::a4_10mm();
        style.page_w_mm = 244.;
        style.page_h_mm = 31.45 + PAIRED_TAB_SHIFT_MM;
        style.margin_top_mm = 9.6;
        style.margin_bottom_mm = 0.;
        let render = |start, len| {
            let opts = RenderOptions {
                track: 2, staff: StaffChoice::Notation, paired_tab: true,
                only_system: Some(0), system_slices: Some(vec![(start, len)]),
                first_system_top_mm: 9.6, rhythm_justify: true, ..Default::default()
            };
            render_grand_page(&layout, &model, &style, &opts).unwrap()
        };
        let arp = render(67, 1);
        assert!(arp.items.iter().any(|item| matches!(item,
            Item::Text { class: "let-ring", text, .. } if text == "Arp.")));
        let page = render(36, 6);
        let sys = &page.systems[0];
        let lowest = sys.notes.iter().filter(|n| n.mb == 40 && n.y_mm < sys.lines_mm[5])
            .map(|n| n.y_mm).fold(sys.lines_mm[4], f64::max);
        let mut labels = 0;
        for item in &page.items {
            if let Item::Text { class: "palm-mute", y, size_mm, .. } = item {
                assert!(y - size_mm > lowest + 1.5 && *y < sys.lines_mm[5]);
                labels += 1;
            }
        }
        assert_eq!(labels, 2);
        let page = render(42, 3);
        let labels: Vec<_> = page.items.iter().filter_map(|item| match item {
            Item::Text { class: "bend-label", y, .. } => Some(*y),
            _ => None,
        }).collect();
        assert_eq!(labels.len(), 1);
        assert!(labels[0] > page.systems[0].lines_mm[4]);
        let page = render(45, 5);
        let tab = render_page(&layout, &model, &style, &RenderOptions {
            track: 2, staff: StaffChoice::Tab, only_system: Some(0),
            system_slices: Some(vec![(45, 5)]), ..Default::default()
        }).unwrap();
        for row in [&page, &tab] {
            assert!(!row.items.iter().any(|i| matches!(i,
                Item::Text { class: "annotation", text, .. }
                if text.split_whitespace().any(|word| matches!(word, "f" | "mf")))));
            let waves: Vec<_> = row.items.iter().filter_map(|i| match i {
                Item::Polyline { class: "vibrato", points, data, .. }
                    if data.iter().any(|(k, v)| *k == "mb" && v == "48") => Some(points),
                _ => None,
            }).collect();
            assert_eq!(waves.len(), 2);
            let (x, y) = *waves[0].last().unwrap();
            assert!((x - waves[1][0].0).abs() < 1e-6 && (y - waves[1][0].1).abs() < 1e-6);
        }
        for beat in ["0", "1"] {
            let label = |wanted: &str| page.items.iter().find_map(|item| match item {
                Item::Text { text, y, size_mm, data, .. } if text == wanted
                    && data.iter().any(|(k,v)| *k == "mb" && v == "48")
                    && data.iter().any(|(k,v)| *k == "beat" && v == beat) => Some((*y, *size_mm)),
                _ => None,
            }).unwrap();
            let vib = page.items.iter().find_map(|item| match item {
                Item::Polyline { class: "vibrato", points, data, .. }
                    if data.iter().any(|(k,v)| *k == "mb" && v == "48")
                    && data.iter().any(|(k,v)| *k == "beat" && v == beat) =>
                    Some(points.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max)),
                _ => None,
            }).unwrap();
            let (bend, height) = label("1");
            assert!(vib < bend - height);
        }
    }

    #[test]
    fn staccato_dots_follow_each_marked_fret_and_rhythm_slash() {
        let mut beat = BeatModel::default();
        beat.notes = (1..=3).map(|string| NoteModel {
            string, fret: Some(6), accent: crate::model::AccentFlags(1), ..Default::default()
        }).collect();
        let draw = |beat: &BeatModel| {
            let mut items = Vec::new();
            draw_beat(&mut items, &mut vec![], beat, 1, 0, 0, 10., 18., 0.,
                &[10., 12., 14., 16., 18., 20.], 2., Side {tab:true, lines:6, space_mm:2.},
                &RenderOptions::default(), true, "G2", &[], 0, false, 0, None,
                &mut Default::default(), &mut vec![], &mut vec![], &mut vec![], &mut vec![]);
            items.into_iter().filter_map(|item| match item {
                Item::Ellipse { class: "staccato-dot", cx, cy, rx, ry, filled, .. } => {
                    assert!(filled && rx == ry && rx >= 0.35);
                    Some((cx, cy))
                }
                _ => None,
            }).collect::<Vec<_>>()
        };
        let dots = draw(&beat);
        assert_eq!(dots.len(), 3);
        assert!(dots.windows(2).all(|w| w[0].1 != w[1].1));
        beat.notes[1].accent = Default::default();
        assert_eq!(draw(&beat).len(), 2);
        beat.slashed = true;
        assert_eq!(draw(&beat).len(), 1);
        for note in &mut beat.notes { note.accent = Default::default(); }
        assert!(draw(&beat).is_empty());
    }

    #[test]
    fn real_slashed_chords_are_drawn_as_rhythm_slashes_not_fret_numbers() {
        let path = std::path::Path::new(r"F:/guitar tab/Guitar Pro File/転がる岩、君に朝が降る.gp");
        if !path.exists() { return; }
        let opts = RenderOptions { staff: StaffChoice::Tab, track: 2, all_pages: true, ..RenderOptions::default() };
        let (page, _) = crate::render(path, &opts).expect("render guitar 2 TAB");
        let slashes = page.items.iter().filter(|item| matches!(item,
            Item::Polyline { class: "slash-notehead", data, .. }
            if data.iter().any(|(k, v)| *k == "mb" && v == "40"))).count();
        assert_eq!(slashes, 8, "bar 41 is eight rhythm slashes over eight sounding chords");
        let bar41_frets = page.items.iter().filter(|item| matches!(item,
            Item::Text { class: "fret", data, .. }
            if data.iter().any(|(k, v)| *k == "mb" && v == "40"))).count();
        assert_eq!(bar41_frets, 0, "slash notation omits the redundant fret numbers");
    }

    #[test]
    fn consecutive_triplets_keep_separate_beams_and_respect_manual_breaks() {
        let mut beat = tab_test_beat(1, false);
        beat.tuplet = Some((3, 2));
        let mut beats = vec![beat; 6];
        assert!(beam_join(&beats, 1, false));
        assert!(!beam_join(&beats, 2, true));
        assert!(beam_join(&beats, 3, false));
        beats[3].beam = Some("End".into());
        assert!(!beam_join(&beats, 3, true));
        beats[4].tuplet = None;
        assert!(!beam_join(&beats, 4, true));
    }

    #[test]
    fn mixed_beams_cover_only_the_written_values() {
        for tab in [true, false] {
            for counts in [[2,1,2], [2,2,1], [1,2,2], [2,2,2], [3,2,3], [1,2,1]] {
                let mut onset = 0.0;
                let spans: Vec<_> = counts.iter().enumerate().map(|(beat, &beams)| {
                    let span = StemSpan {
                        beat, x: 10.0 + beat as f64 * 12.0, y_end: 20.0,
                        direction: stems::StemDirection::Down, beams, onset,
                    };
                    onset += 1.0 / (1 << beams) as f64;
                    span
                }).collect();
                let mut items = Vec::new();
                draw_beams(&[], &mut items, &spans, 2.0, 1.5, 7, &RenderOptions::default(), tab);
                let beams: Vec<_> = items.iter().filter_map(|item| match item {
                    Item::Rect { class: "beam", x, w, .. } => Some((*x, x + w)),
                    _ => None,
                }).collect();
                assert_eq!(beams[0], (10.0, 34.0));
                for stem in &spans {
                    assert_eq!(beams.iter().filter(|&&(a,b)| a <= stem.x && stem.x <= b).count(), stem.beams);
                }
                match counts {
                    [2,1,2] => {
                        assert_eq!(beams.len(), 3);
                        assert!(beams[1].0 == 10.0 && beams[1].1 < 16.0);
                        assert!(beams[2].0 > 28.0 && beams[2].1 == 34.0);
                    }
                    [2,2,1] => assert_eq!(beams[1..], [(10.0,22.0)]),
                    [1,2,2] => assert_eq!(beams[1..], [(22.0,34.0)]),
                    [2,2,2] => assert_eq!(beams[1..], [(10.0,34.0)]),
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn adaptive_screen_layout_reflows_bars_and_gives_dense_measures_more_width() {
        let path = std::path::Path::new(r"F:/guitar tab/Hana to Mizuame,Saishuu Densha.gp");
        if !path.exists() { return; }
        let (layout, model) = crate::model::load(path).expect("load target score");
        let mut style = PageStyle::a4_10mm();
        style.page_w_mm = 226.0;
        style.margin_left_mm = 7.0;
        style.margin_right_mm = 7.0;
        style.margin_top_mm = 9.5;
        style.margin_bottom_mm = 0.0;
        style.page_h_mm = 31.25;
        let opts = RenderOptions {
            staff: StaffChoice::Tab,
            track: 2,
            only_system: Some(0),
            system_slices: Some(vec![(58, 2)]),
            rhythm_justify: true,
            first_system_top_mm: 9.5,
            ..RenderOptions::default()
        };
        let page = render_page(&layout, &model, &style, &opts).expect("adaptive strip renders");
        assert_eq!(page.systems.len(), 1);
        let bars = &page.systems[0].bars;
        assert_eq!(bars.iter().map(|b| b.mb).collect::<Vec<_>>(), vec![58, 59], "caller-owned line break is honoured");
        let dense = bars[0].width_mm;
        let empty = bars[1].width_mm;
        assert!(dense > empty * 2.2, "dense bar {dense:.2} mm should be far wider than empty bar {empty:.2} mm");
        let used: f64 = bars.iter().map(|b| b.width_mm).sum();
        assert!((used - style.body_width_mm()).abs() < 1e-6, "the row fills the responsive body: {used}");
    }

    #[test]
    fn real_tab_hopo_labels_sit_above_the_six_string_grid() {
        let path = std::path::Path::new(r"E:\re-guitarpro\out\export\MIDI\revalidate\dot_tuplet.gp");
        if !path.exists() { return; }
        let opts = RenderOptions { staff: StaffChoice::Tab, track: 2, all_pages: true, ..RenderOptions::default() };
        let (page, _) = crate::render(path, &opts).expect("render HOPO triplet TAB");
        let first_top: std::collections::HashMap<usize, f64> = page.systems.iter().map(|s| (s.index, s.lines_mm[0])).collect();
        let mut checked = 0usize;
        for item in &page.items {
            let Item::Text { class: "technique", y, data, .. } = item else { continue };
            let mb: usize = data.iter().find(|(k, _)| *k == "mb").unwrap().1.parse().unwrap();
            let Some(system) = page.systems.iter().find(|s| s.bars.iter().any(|b| b.mb == mb)) else { continue };
            let top = first_top[&system.index];
            assert!(*y < top - 1.0, "H/P/T label at y={y:.2} must stay above the TAB grid top {top:.2} (mb {mb})");
            checked += 1;
        }
        assert!(checked > 0, "the real triplet guitar part contains HOPO technique labels");
    }

    #[test]
    fn shared_rhythm_weights_align_bar_lines_across_simultaneous_staves() {
        let path = std::path::Path::new(r"F:/guitar tab/Hana to Mizuame,Saishuu Densha.gp");
        if !path.exists() { return; }
        let (layout, model) = crate::model::load(path).expect("load target score");
        let mut style = PageStyle::a4_10mm();
        style.page_w_mm = 312.0;
        style.margin_left_mm = 7.0;
        style.margin_right_mm = 7.0;
        style.margin_top_mm = 9.5;
        style.margin_bottom_mm = 0.0;
        style.page_h_mm = 31.45;
        // A deliberately uneven shared weight vector: both tracks must use
        // these same system widths even though their own rhythms differ.
        let weights: Vec<f64> = (0..layout.master_bar_count()).map(|mb| 2.0 + (mb % 5) as f64).collect();
        let render = |track: usize| {
            let opts = RenderOptions {
                staff: StaffChoice::Tab, track, only_system: Some(0),
                system_slices: Some(vec![(50, 4)]), rhythm_justify: true,
                rhythm_weights: Some(weights.clone()), first_system_top_mm: 9.5,
                ..RenderOptions::default()
            };
            render_page(&layout, &model, &style, &opts).expect("shared system renders")
        };
        let a = render(2);
        let b = render(3);
        let ba = &a.systems[0].bars;
        let bb = &b.systems[0].bars;
        assert_eq!(ba.len(), 4);
        assert_eq!(bb.len(), 4);
        for k in 0..4 {
            assert!((ba[k].x_mm - bb[k].x_mm).abs() < 1e-6, "bar {k} left edges align");
            assert!((ba[k].width_mm - bb[k].width_mm).abs() < 1e-6, "bar {k} widths align");
        }
        assert!(ba[0].width_mm < ba[1].width_mm, "the lighter bar compacts relative to the denser bar");
    }

    #[test]
    fn tab_system_start_is_closed_by_barline_and_stacks_bold_tab_letters() {
        let path = std::path::Path::new(r"F:/guitar tab/Hana to Mizuame,Saishuu Densha.gp");
        if !path.exists() { return; }
        let (layout, model) = crate::model::load(path).expect("load target score");
        let style = PageStyle::a4_10mm();
        let opts = RenderOptions { staff: StaffChoice::Tab, track: 2, all_pages: true, ..RenderOptions::default() };
        let page = render_page(&layout, &model, &style, &opts).expect("TAB page renders");
        let first = &page.systems[0];
        assert_eq!(first.lines_mm.len(), 6, "guitar TAB uses the six-string grid");
        let top = first.lines_mm[0];
        let bottom = *first.lines_mm.last().unwrap();
        let mut letters: Vec<(String, f64, f64)> = Vec::new();
        let mut left_closed = false;
        for item in &page.items {
            match item {
                Item::Rect { class: "barline", x, y, w, h, data, .. } => {
                    let system = data.iter().find(|(k, _)| *k == "system").and_then(|(_, v)| v.parse::<usize>().ok());
                    let pos = data.iter().find(|(k, _)| *k == "pos").map(|(_, v)| v.as_str());
                    if system == Some(0) && pos == Some("left") {
                        assert!((*x - style.margin_left_mm).abs() < 1e-9, "start barline on left edge");
                        assert!((*y - top).abs() < 1e-9 && *h >= bottom - top - 1e-9, "barline closes all six string lines");
                        assert!(*w > 0.0);
                        left_closed = true;
                    }
                }
                Item::Text { class: "tab-clef", text, x, y, data, .. } => {
                    if data.iter().any(|(k, v)| *k == "system" && v == "0") { letters.push((text.clone(), *x, *y)); }
                }
                Item::Glyph { code, class, data, .. } => {
                    // No old Bravura TAB blob, key signature or time digits at a TAB start.
                    assert!(!(*code == GlyphCode::TabClef && data.iter().any(|(k, v)| *k == "system" && v == "0")), "legacy TAB glyph removed");
                    if matches!(*class, "key-sig" | "time-sig") {
                        assert!(!data.iter().any(|(k, v)| *k == "system" && v == "0"), "TAB start carries no {class} clutter");
                    }
                }
                _ => {}
            }
        }
        assert!(left_closed, "TAB system has a left closing barline");
        assert_eq!(letters.iter().map(|(t, _, _)| t.as_str()).collect::<Vec<_>>(), vec!["T", "A", "B"]);
        assert!(letters.windows(2).all(|w| (w[0].1 - w[1].1).abs() < 1e-9), "letters share one vertical column");
        assert!(letters[0].2 > top && letters[2].2 < bottom + 0.5, "letters span the six-line grid: letters={letters:?} top={top} bottom={bottom}");
        assert!(letters[0].2 < letters[1].2 && letters[1].2 < letters[2].2, "T, A, B go top to bottom");
        let svg = crate::svg::to_svg(&page);
        assert!(svg.contains("preserveAspectRatio=\"none\""), "raster viewport follows exact paper mm");
    }

    #[test]
    fn svg_keeps_fractional_millimetre_page_dimensions_exact() {
        let page = Page {
            width_mm: 175.1234,
            height_mm: 31.4567,
            systems: Vec::new(),
            items: Vec::new(),
            staff: Side { lines: 6, space_mm: 2.25, tab: true },
        };
        let svg = crate::svg::to_svg(&page);
        assert!(svg.contains("width=\"175.123400mm\" height=\"31.456700mm\""), "physical size must not round to whole mm");
        assert!(svg.contains("preserveAspectRatio=\"none\""), "no xMidYMid letterboxing inside the texture");
    }

    #[test]
    fn piano_notation_is_a_grand_staff_with_both_clefs_and_aligned_barlines() {
        let path = std::path::Path::new(r"F:/guitar tab/Hana to Mizuame,Saishuu Densha.gp");
        if !path.exists() { return; }
        let (layout, model) = crate::model::load(path).expect("load target score");
        assert_eq!(staff_slots_of_track(&layout, 0), vec![0, 1], "acoustic piano owns treble and bass staves");
        let mut style = PageStyle::a4_10mm();
        style.page_w_mm = 180.0;
        style.margin_left_mm = 7.0;
        style.margin_right_mm = 7.0;
        style.margin_top_mm = 9.5;
        style.margin_bottom_mm = 0.0;
        style.page_h_mm = 46.45;
        let weights = vec![2.0; layout.master_bar_count()];
        let opts = RenderOptions {
            staff: StaffChoice::Notation, track: 0, only_system: Some(0),
            system_slices: Some(vec![(0, 4)]), rhythm_justify: true, rhythm_weights: Some(weights),
            first_system_top_mm: 9.6, ..RenderOptions::default()
        };
        let page = render_grand_page(&layout, &model, &style, &opts).expect("piano grand staff renders");
        assert_eq!(page.systems.len(), 1);
        assert!((page.height_mm - style.page_h_mm).abs() < 1e-9);
        let sys = &page.systems[0];
        assert_eq!(sys.lines_mm.len(), 10, "two five-line staves are stacked");
        let upper_top = sys.lines_mm[0];
        let upper_bottom = sys.lines_mm[4];
        let lower_top = sys.lines_mm[5];
        let lower_bottom = sys.lines_mm[9];
        assert!((lower_top - upper_top - GRAND_STAFF_SHIFT_MM).abs() < 1e-9, "bass staff sits below treble");
        assert!(lower_top > upper_bottom + 5.0, "hands are separated by a real inter-staff gap");
        assert_eq!(sys.bars.iter().map(|b| b.mb).collect::<Vec<_>>(), vec![0, 1, 2, 3]);
        let mut clefs = Vec::new();
        let mut upper_bar_x = Vec::new();
        let mut lower_bar_x = Vec::new();
        let mut upper_heads = 0usize;
        let mut lower_heads = 0usize;
        let mut brace = false;
        let mut joins = 0usize;
        let mut bar_numbers = 0usize;
        for item in &page.items {
            match item {
                Item::Glyph { code, class: "clef", y, .. } => clefs.push((*code, *y)),
                Item::Glyph { class: "notehead", y, .. } => {
                    if *y >= lower_top - 2.0 { lower_heads += 1; } else if *y <= upper_bottom + 3.0 { upper_heads += 1; }
                }
                Item::Rect { class: "barline", x, y, data, .. } => {
                    let pos = data.iter().find(|(k, _)| *k == "pos").map(|(_, v)| v.as_str());
                    if pos == Some("right") {
                        if *y <= upper_top + 1e-6 { upper_bar_x.push(*x); }
                        else if (*y - lower_top).abs() < 1e-6 { lower_bar_x.push(*x); }
                    }
                    if pos == Some("grand-join") { joins += 1; }
                }
                Item::Text { class: "bar-number", y, .. } => {
                    assert!(*y < upper_top, "measure numbers belong above the top staff only, got y={y}");
                    bar_numbers += 1;
                }
                Item::Polyline { class: "brace", points, .. } => {
                    assert!(points.len() > 20, "brace is a sampled curve");
                    let lo = points.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
                    let hi = points.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
                    assert!(lo <= upper_top && hi >= lower_bottom, "brace spans both staves");
                    brace = true;
                }
                _ => {}
            }
        }
        clefs.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap());
        assert_eq!(clefs.len(), 2, "one clef per hand, not a treble-only line");
        assert_eq!(clefs[0].0, GlyphCode::TrebleClef);
        assert_eq!(clefs[1].0, GlyphCode::BassClef, "lower staff starts with the F/bass clef");
        assert!(clefs[0].1 < upper_bottom && clefs[1].1 > lower_top && clefs[1].1 < lower_bottom);
        assert!(upper_heads > 4, "right hand melody is engraved");
        assert!(lower_heads > 4, "left-hand bass notes are engraved in the lower register");
        upper_bar_x.sort_by(|a, b| a.partial_cmp(b).unwrap());
        lower_bar_x.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(upper_bar_x.len(), 4);
        assert_eq!(lower_bar_x.len(), upper_bar_x.len());
        for (a, b) in upper_bar_x.iter().zip(&lower_bar_x) { assert!((a - b).abs() < 1e-9, "barline x {a} vs {b} aligns on both hands"); }
        assert!(upper_bar_x.windows(2).all(|w| w[1] > w[0]), "bars advance across the row");
        assert!(brace, "grand staff has a piano brace");
        assert_eq!(joins, 5, "four right edges plus the left edge bridge the two staves");
        assert_eq!(bar_numbers, 4, "one measure number per bar, on the treble staff only");
        let svg = crate::svg::to_svg(&page);
        assert!(svg.contains("class=\"brace\"") && svg.contains("class=\"clef\""), "grand staff survives SVG export");
    }
    fn slide_pos(system: usize, mb: usize, beat: usize, string: i32, x: f64, midi: i32, half_w: f64, slide: Option<SlideData>) -> SlidePos {
        SlidePos { system, mb, beat, string, x, y: 40.0, half_w, tab: true, midi: Some(midi), slide }
    }

    fn assert_slash(points: &[(f64, f64)], rising_right: bool) {
        assert_eq!(points.len(), 2, "a connected slide is one straight slash");
        let (first, last) = (points[0], points[1]);
        assert!(last.0 > first.0, "slide slash advances to the right");
        if rising_right {
            assert!(last.1 < first.1, "an upward slide is a `/` slash");
        } else {
            assert!(last.1 > first.1, "a downward slide is a `\\` slash");
        }
    }

    #[test]
    fn tab_slide_links_follow_the_next_note_on_the_same_string_in_pitch_direction() {
        let space = 2.25;
        let legato = SlideData { legato: true, ..SlideData::default() };
        let shift = SlideData { shift: true, ..SlideData::default() };
        // Sparse spacing: an up-slide and a down-slide live in the gaps between the digits.
        for (flags, origin_midi, target_midi, rising) in [(legato, 60, 64, true), (shift, 60, 57, false)] {
            let notes = vec![
                slide_pos(0, 0, 0, 4, 100.0, origin_midi, 0.85, Some(flags)),
                slide_pos(0, 0, 1, 4, 105.0, target_midi, 0.85, None),
            ];
            let mut items = Vec::new();
            draw_slides(&mut items, &notes, space);
            let lines: Vec<_> = items.iter().filter_map(|item| match item {
                Item::Polyline { points, class: "slide-line", data, .. } => Some((points, data)),
                _ => None,
            }).collect();
            assert_eq!(lines.len(), 1, "one connection for one flagged origin");
            let (points, data) = lines[0];
            let kind = data.iter().find(|(k, _)| *k == "kind").map(|(_, v)| v.as_str());
            assert_eq!(kind, Some(if rising { "legato" } else { "shift" }));
            assert!(data.iter().any(|(k, v)| *k == "to-beat" && v == "1"));
            assert_slash(points, rising);
            assert!(points[0].0 > 100.0 + 0.85 && points[1].0 < 105.0 - 0.85, "the slash sits between the two fret numbers");
            assert!(matches!(items.iter().filter(|i| matches!(i, Item::Polyline { class, .. } if *class == "slide-line")).count(), 1));
            assert!(!items.iter().any(|i| matches!(i, Item::Polyline { class: "slide-slur", .. })), "TAB keeps dense legato slurs as clean in-gap slashes, not extra roof ornaments");
        }
        // Tight two-digit run: the slash stays at the junction of the digits, still leaning with the pitch.
        let pair = [
            slide_pos(0, 0, 0, 4, 100.0, 67, 1.69, Some(shift)),
            slide_pos(0, 0, 1, 4, 102.583, 64, 1.69, None),
        ];
        let mut items = Vec::new();
        draw_slides(&mut items, &pair, space);
        let Item::Polyline { points, class: "slide-line", .. } = &items[0] else { panic!("dense slide connection") };
        assert_slash(points, false);
        assert!(points.iter().all(|(x, _)| *x > 101.0 && *x < 102.6), "short but inside the junction occupied by the two digits");
    }

    #[test]
    fn tab_slide_links_cross_a_barline_but_not_an_unrendered_system() {
        let space = 2.25;
        let legato = Some(SlideData { legato: true, ..SlideData::default() });
        // Origin is the last note of bar 2; the next same-string note opens bar 3.
        let notes = vec![
            slide_pos(0, 1, 3, 1, 100.0, 52, 1.69, legato),
            slide_pos(0, 1, 4, 2, 102.0, 60, 0.85, None), // another string does not intercept the slide
            slide_pos(0, 2, 0, 1, 105.0, 55, 0.85, None),
        ];
        let mut items = Vec::new();
        draw_slides(&mut items, &notes, space);
        let links: Vec<_> = items.iter().filter_map(|i| match i {
            Item::Polyline { class: "slide-line", points, data, .. } => Some((points, data)),
            _ => None,
        }).collect();
        assert_eq!(links.len(), 1, "exactly one next-same-string destination");
        assert!(links[0].1.iter().any(|(k, v)| *k == "to-mb" && v == "2"));
        assert_slash(links[0].0, true);
        // A target on the next engraved row is not joined by a line across unrelated systems.
        let broken = vec![
            slide_pos(0, 1, 3, 1, 100.0, 52, 1.69, legato),
            slide_pos(1, 2, 0, 1, 105.0, 55, 0.85, None),
        ];
        let mut items = Vec::new();
        draw_slides(&mut items, &broken, space);
        assert!(!items.iter().any(|i| matches!(i, Item::Polyline { class: "slide-line", .. })));
    }

    #[test]
    fn standalone_slide_marks_show_entry_direction_exit_direction_and_scrapes() {
        let space = 2.25;
        let data = |slide| vec![slide_pos(0, 0, 0, 4, 100.0, 60, 0.85, Some(slide))];
        let entry_below = SlideData { into_from_below: true, ..SlideData::default() };
        let entry_above = SlideData { into_from_above: true, ..SlideData::default() };
        let out_up = SlideData { out_upwards: true, ..SlideData::default() };
        let out_down = SlideData { out_downwards: true, ..SlideData::default() };
        let scrape_up = SlideData { out_upwards_scrape: true, ..SlideData::default() };
        let scrape_down = SlideData { out_downwards_scrape: true, ..SlideData::default() };
        for (flags, class, kind, rising, before_note) in [
            (entry_below, "slide-in", "in-from-below", true, true),
            (entry_above, "slide-in", "in-from-above", false, true),
            (out_up, "slide-out", "out-upwards", true, false),
            (out_down, "slide-out", "out-downwards", false, false),
        ] {
            let mut items = Vec::new();
            draw_slides(&mut items, &data(flags), space);
            let Item::Polyline { points, class: actual, data: attrs, .. } = &items[0] else { panic!("slide stroke") };
            assert_eq!(*actual, class);
            assert!(attrs.iter().any(|(k, v)| *k == "kind" && v == kind));
            assert_slash(points, rising);
            if before_note {
                assert!(points[1].0 < 100.0 - 0.85, "a slide-in ends just before the target digit");
            } else {
                assert!(points[0].0 > 100.0 + 0.85, "a slide-out leaves after the origin digit");
            }
        }
        for (flags, kind_field) in [(scrape_up, "pick-scrape-up"), (scrape_down, "pick-scrape-down")] {
            let mut items = Vec::new();
            draw_slides(&mut items, &data(flags), space);
            let Item::Polyline { points, class: "slide-out", data: attrs, .. } = &items[0] else { panic!("pick scrape") };
            assert!(attrs.iter().any(|(k, v)| *k == "kind" && v == kind_field));
            assert!(points.len() >= 8, "a scrape is a jagged streak, not a straight slash");
            let rising = kind_field.ends_with("up");
            assert_eq!(points.last().unwrap().1 < points[0].1, rising, "scrape climbs or falls with its direction");
        }
    }

    #[test]
    fn tapped_note_keeps_its_slur_but_only_the_tap_is_lettered() {
        let space = 2.25;
        let top = 9.6;
        let baseline = 0.856;
        let arc_base = top + baseline - space * 1.34;
        let start = |string, x, mark, tapped| HopoPos { mb: 0, string, x, y: arc_base, staff_top: Some(top), mark, tapped };
        let starts = vec![start(5, 100.0, Some("P"), true), start(5, 120.0, Some("P"), false)];
        let ends = vec![start(5, 102.5, None, false), start(5, 122.5, None, false)];
        let mut items = Vec::new();
        draw_hopo_arcs(&mut items, &starts, &ends, space);
        let slurs: Vec<_> = items.iter().filter_map(|i| match i {
            Item::Polyline { class: "hopo-slur", points, .. } => Some(points), _ => None,
        }).collect();
        assert_eq!(slurs.len(), 2, "both transitions keep their connecting arc");
        let labels: Vec<_> = items.iter().filter_map(|i| match i {
            Item::Text { class: "technique", x, y, text, .. } => Some((*x, *y, text.as_str())), _ => None,
        }).collect();
        assert_eq!(labels.len(), 1, "the tapped origin must not add a second P/H letter beside T");
        assert_eq!(labels[0].2, "P");
        assert!(labels[0].0 > 120.0, "only the ordinary pull-off origin at x=120 carries its letter");
        // The top-string letter clears the highest point of its slur instead of being cut by the arc.
        let peak = arc_base - tab_slur_bulge(space);
        assert!(labels[0].1 <= peak - space * 0.30, "letter baseline {} above arc peak {peak}", labels[0].1);
        let arc_top = slurs[1].iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
        assert!(labels[0].1 < arc_top, "text sits above the complete arc");
    }

    #[test]
    fn technique_lane_rises_only_when_a_top_string_arc_would_reach_it() {
        let space = 2.25;
        let top = 9.6;
        let baseline = 0.856;
        let bulge = tab_slur_bulge(space);
        let arc_base = top + baseline - space * 1.34;
        let raised = tab_technique_lane(top, arc_base, bulge, space);
        assert!(raised < top - space * 1.42, "top-string label is raised above the arc");
        assert!(raised <= arc_base - bulge - space * 0.30, "clear gap between letter baseline and arc peak");
        assert!(raised > 3.0, "raised label still has room inside the row's top padding");
        // An arc on the next lower string peaks a full space lower: keep the standard lane.
        let lower = tab_technique_lane(top, arc_base + space, bulge, space);
        assert!((lower - (top - space * 1.42)).abs() < 1e-9);
    }
    #[test]
    fn slide_marks_use_fine_balanced_stroke_weight() {
        let space = 2.25;
        let expected = slide_stroke_width(space);
        assert!((expected - 0.19).abs() < 0.01, "TAB slide strokes are about 0.19 mm at the normal staff space: {expected}");
        assert!(expected < 0.23, "slides stay lighter than the connector arcs and fret ink");
        let variants = [
            SlideData { legato: true, ..SlideData::default() },
            SlideData { shift: true, ..SlideData::default() },
            SlideData { out_upwards: true, ..SlideData::default() },
            SlideData { out_downwards: true, ..SlideData::default() },
            SlideData { into_from_below: true, ..SlideData::default() },
            SlideData { into_from_above: true, ..SlideData::default() },
            SlideData { out_upwards_scrape: true, ..SlideData::default() },
            SlideData { out_downwards_scrape: true, ..SlideData::default() },
        ];
        for flags in variants {
            let mut notes = vec![slide_pos(0, 0, 0, 4, 100.0, 60, 0.85, Some(flags))];
            if flags.connects_next() {
                notes.push(slide_pos(0, 0, 1, 4, 104.0, 64, 0.85, None));
            }
            let mut items = Vec::new();
            draw_slides(&mut items, &notes, space);
            let widths: Vec<f64> = items.iter().filter_map(|item| match item {
                Item::Polyline { class, width_mm, .. } if class.starts_with("slide-") => Some(*width_mm),
                _ => None,
            }).collect();
            assert!(!widths.is_empty(), "a visible mark is produced for {flags:?}");
            assert!(widths.iter().all(|w| (*w - expected).abs() < 1e-12), "every slide kind uses the same fine weight");
        }
    }

    #[test]
    fn rhythmic_slash_heads_share_the_exact_corner_of_their_stems() {
        let space = 2.25;
        let (center_x, center_y) = (120.0, 40.0);
        let lower_left = (center_x - SLASH_TIP_X_SPACES * space, center_y + SLASH_TIP_Y_SPACES * space);
        let upper_right = (center_x + SLASH_TIP_X_SPACES * space, center_y - SLASH_TIP_Y_SPACES * space);
        assert_eq!(slash_stem_tip(center_x, center_y, space, false), lower_left, "down stems grow from the lower-left tip");
        assert_eq!(slash_stem_tip(center_x, center_y, space, true), upper_right, "up stems leave from the upper-right tip");
        // With a round-capped notehead and stem, equality of these centres
        // closes the junction completely in both stem directions.
        assert!(lower_left.1 > center_y && upper_right.1 < center_y);
    }

    #[test]
    fn reported_score_rhythmic_slashes_are_closed_with_their_stems() {
        let path = std::path::Path::new(r"F:\guitar tab\Guitar Pro File\砂寸奏.gp");
        if !path.exists() { return; }
        let opts = RenderOptions { staff: StaffChoice::Tab, track: 2, all_pages: true, ..RenderOptions::default() };
        let (page, _) = crate::render(path, &opts).expect("render Guitar 2-1 TAB");
        let mut checked = 0usize;
        for item in &page.items {
            let Item::Polyline { class: "slash-notehead", points, data, .. } = item else { continue; };
            let (mb, beat) = (data.iter().find(|(k, _)| *k == "mb").unwrap().1.as_str(), data.iter().find(|(k, _)| *k == "beat").unwrap().1.as_str());
            let attached = page.items.iter().any(|other| match other {
                Item::Line { class: "stem", x1, y1, data: stem_data, .. } => {
                    stem_data.iter().any(|(k, v)| *k == "mb" && v == mb) && stem_data.iter().any(|(k, v)| *k == "beat" && v == beat)
                        && (*x1 - points[0].0).abs() < 1e-9 && (*y1 - points[0].1).abs() < 1e-9
                }
                _ => false,
            });
            assert!(attached, "slash notehead in mbar {mb} beat {beat} must share its lower-left corner with the timing stem");
            checked += 1;
        }
        assert!(checked > 20, "the reported score contains many beamed rhythmic slashes to verify, got {checked}");
    }
    #[test]
    fn paired_double_simile_is_one_bravura_sized_sign_across_the_shared_barline() {
        let space = 2.25;
        let (bar_x, bar_w, y) = (100.0, 50.0, 30.0);
        let mut items = Vec::new();
        draw_simile_mark(&mut items, bar_x, bar_w, y, space, 5, "SecondOfDouble", false, true);
        let slashes: Vec<_> = items.iter().filter_map(|item| match item {
            Item::Line { class: "simile-slash", x1, y1, x2, y2, width_mm, data } => Some((*x1, *y1, *x2, *y2, *width_mm, data)),
            _ => None,
        }).collect();
        let dots: Vec<_> = items.iter().filter_map(|item| match item {
            Item::Ellipse { class: "simile-dot", cx, cy, rx, ry, data, .. } => Some((*cx, *cy, *rx, *ry, data)),
            _ => None,
        }).collect();
        assert_eq!((slashes.len(), dots.len()), (2, 2), "one wide two-bar repeat glyph: two slashes and two dots");
        assert!(slashes.iter().all(|(_, _, _, _, w, data)| (*w - space * 0.354).abs() < 1e-9 && data.iter().any(|(k, v)| *k == "position" && v == "shared-barline")));
        assert!(dots.iter().all(|(_, _, rx, ry, _)| (*rx - space * 0.2455).abs() < 1e-9 && (*ry - *rx).abs() < 1e-9));
        // The glyph's geometric centre is the barline itself. Its left dot/slash
        // reach well into the FirstOfDouble bar and its right ones into this bar.
        let slash_mid_x: f64 = slashes.iter().map(|(x1, _, x2, _, _, _)| (x1 + x2) * 0.5).sum::<f64>() / 2.0;
        let dot_mid_x: f64 = dots.iter().map(|(cx, _, _, _, _)| *cx).sum::<f64>() / 2.0;
        assert!((slash_mid_x - bar_x).abs() < 1e-9 && (dot_mid_x - bar_x).abs() < 1e-9, "paired glyph centre is the shared barline, not the second bar centre");
        let left_ink = slashes.iter().map(|(x1, _, x2, _, _, _)| x1.min(*x2)).chain(dots.iter().map(|(cx, _, rx, _, _)| cx - rx)).fold(f64::INFINITY, f64::min);
        let right_ink = slashes.iter().map(|(x1, _, x2, _, _, _)| x1.max(*x2)).chain(dots.iter().map(|(cx, _, rx, _, _)| cx + rx)).fold(f64::NEG_INFINITY, f64::max);
        assert!(left_ink < bar_x - 3.0 && right_ink > bar_x + 3.0, "the symbol occupies both bars, reaching {:.2} mm either side of their boundary", bar_x - left_ink);
        // Both slash centres are a full 0.918 staff spaces apart, with the
        // 45-degree stroke reaching +/-0.934 spaces from each centre.
        let mut mid_xs: Vec<f64> = slashes.iter().map(|(x1, _, x2, _, _, _)| (x1 + x2) * 0.5).collect();
        mid_xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert!(((mid_xs[1] - mid_xs[0]) - space * 0.918).abs() < 1e-9);
        for (x1, y1, x2, y2, _, _) in &slashes {
            assert!(((x2 - x1) - 2.0 * space * 0.934).abs() < 1e-9 && ((y1 - y2) - 2.0 * space * 0.934).abs() < 1e-9);
        }
    }

    #[test]
    fn paired_first_half_defers_to_the_shared_glyph_but_an_isolated_half_is_never_blank() {
        let space = 2.25;
        let mut items = Vec::new();
        draw_simile_mark(&mut items, 100.0, 50.0, 30.0, space, 4, "FirstOfDouble", true, false);
        assert!(items.is_empty(), "when its second bar is beside it, the next bar paints the one shared symbol");
        let mut alone = Vec::new();
        draw_simile_mark(&mut alone, 100.0, 50.0, 30.0, space, 4, "FirstOfDouble", false, false);
        assert_eq!(alone.len(), 4, "an isolated FirstOfDouble half still gets a complete double-slash mark in its own bar");
        assert_eq!(alone.iter().filter(|i| matches!(i, Item::Line { class: "simile-slash", .. })).count(), 2);
        let mut simple = Vec::new();
        draw_simile_mark(&mut simple, 100.0, 50.0, 30.0, space, 2, "Simple", false, false);
        assert_eq!(simple.iter().filter(|i| matches!(i, Item::Line { class: "simile-slash", .. })).count(), 1, "a one-bar repeat keeps its single slash");
        assert_eq!(simple.iter().filter(|i| matches!(i, Item::Ellipse { class: "simile-dot", .. })).count(), 2);
    }

    #[test]
    fn reported_score_double_similes_share_one_boundary_centered_glyph() {
        let path = std::path::Path::new(r"F:\guitar tab\Guitar Pro File\砂寸奏.gp");
        if !path.exists() { return; }
        let opts = RenderOptions { staff: StaffChoice::Tab, track: 2, all_pages: true, ..RenderOptions::default() };
        let (page, _) = crate::render(path, &opts).expect("render Guitar 2-1 TAB");
        let mut slashes_per_mb = std::collections::BTreeMap::new();
        for item in &page.items {
            let Item::Line { class: "simile-slash", data, .. } = item else { continue; };
            if !data.iter().any(|(k, v)| *k == "position" && v == "shared-barline") { continue; }
            let mb: usize = data.iter().find(|(k, _)| *k == "mb").unwrap().1.parse().unwrap();
            *slashes_per_mb.entry(mb).or_insert(0usize) += 1;
        }
        // Master bars 6 and 8 are the SecondOfDouble halves (0-based 5 and 7).
        assert_eq!(slashes_per_mb.get(&5), Some(&2), "the pair in measures 5-6 shares one symbol centered on their barline");
        assert_eq!(slashes_per_mb.get(&7), Some(&2), "the pair in measures 7-8 shares one symbol centered on their barline");
    }
}
