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

use anyhow::Result;
use gp_layout::calibrate::system_slices;
use gp_layout::page::{lay_out_system, PageStyle};
use gp_layout::spacing::{grids_per_staff_slot, shares};
use gp_layout::{BarHeader, Rat, Score};

use crate::glyphs::{self, GlyphCode};
use crate::model::{BeatModel, NoteModel, ScoreModel};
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
    /// 0-based page index.
    pub page: usize,
    /// Render only this system (index inside the whole score).
    pub only_system: Option<usize>,
    pub staff: StaffChoice,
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
}

impl Default for RenderOptions {
    fn default() -> Self {
        RenderOptions {
            page: 0,
            only_system: None,
            staff: StaffChoice::Auto,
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

const BARLINE_W_MM: f64 = 0.24;
const END_BARLINE_W_MM: f64 = 0.50;
const STAFF_LINE_W_MM: f64 = 0.08;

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
    let style = style
        .clone()
        .with_rhythm_power(rp)
        .with_body_stretch(stretch);

    // 1. systems, exactly as the file stores them (for the selected track: a
    // multi-track score carries one layout per track, and falling back to track
    // 0 would page a different score than the one being drawn)
    let slot = layout.staff_slot_of_track(opts.track);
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
    slices.retain(|(start, _)| *start < n_bars);
    if slices.is_empty() {
        anyhow::bail!("no systems in this score");
    }

    // 2. staff geometry
    let staff = resolve_staff(layout, model, opts);
    let lines = staff.lines;
    let space = staff.space_mm;

    // 3. grids (the view's own staff slot, not the cross-track union)
    let grids = grids_per_staff_slot(layout, slot);

    // 4. page assignment (vertical overflow decides the break)
    let body_h = style.body_height_mm();
    let staff_h = space * (lines.saturating_sub(1)) as f64;
    let advance = staff_h + opts.system_gap_mm;
    let first_top = opts.first_system_top_mm;

    let mut tie_ends: Vec<TieEnd> = Vec::new();
    let mut hopo_starts: Vec<HopoPos> = Vec::new();
    let mut hopo_ends: Vec<HopoPos> = Vec::new();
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

        // ---- horizontal: fixed sums, then the uniform content budget ----
        let mut hdrs: Vec<BarHeader> = Vec::with_capacity(*len);
        let mut fixed_sum = 0.0;
        for k in 0..*len {
            let mb = start + k;
            if mb >= n_bars {
                break;
            }
            let hdr = gp_layout::calibrate::bar_header_at(layout, mb, k == 0, slot);
            fixed_sum += style.bar_fixed_mm(&hdr, mb + 1 == n_bars);
            hdrs.push(hdr);
        }
        let bars_n = hdrs.len();
        let is_last_system = s + 1 == slices.len();
        let content = if is_last_system && bars_n == 1 {
            // The one-bar last system is a calibrated constant, so it does not
            // come from `uniform_content_mm` and needs the stretch applied here.
            opts.unstretched_content_mm * stretch
        } else {
            style.uniform_content_mm(fixed_sum, bars_n)
        };
        let parts: Vec<(usize, BarHeader, f64, bool)> = hdrs
            .iter()
            .enumerate()
            .map(|(k, hdr)| {
                let mb = start + k;
                (mb, hdr.clone(), content, mb + 1 == n_bars)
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
                width_mm: STAFF_LINE_W_MM,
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
            let clef_code = clef_glyph(hdr.clef.as_deref(), staff.tab);
            items.push(Item::Glyph {
                code: clef_code,
                x: bar_left + 1.02,
                y: *line_ys.get(line_ys.len().saturating_sub(2)).unwrap_or(&top),
                space_mm: space,
                rotate_deg: 0.0,
                class: "clef",
                data: vec![("system", s.to_string())],
            });
            if let Some(time) = mb.time.as_deref() {
                if let Some((num, den)) = parse_time(time) {
                    let tx = bar_left + 4.85;
                    let mid = top + staff_h / 2.0;
                    items.push(Item::Glyph {
                        code: GlyphCode::TimeSig(num),
                        x: tx,
                        y: mid - 0.35,
                        space_mm: space,
                        rotate_deg: 0.0,
                        class: "time-sig",
                        data: vec![("system", s.to_string()), ("part", "num".into())],
                    });
                    items.push(Item::Glyph {
                        code: GlyphCode::TimeSig(den),
                        x: tx,
                        y: mid + space + 0.35,
                        space_mm: space,
                        rotate_deg: 0.0,
                        class: "time-sig",
                        data: vec![("system", s.to_string()), ("part", "den".into())],
                    });
                }
            }
            if mb.accidentals != 0 {
                let key_x = bar_left + 3.2;
                for (i, step) in key_positions(mb.accidentals).iter().enumerate() {
                    let code = if mb.accidentals > 0 {
                        GlyphCode::Sharp
                    } else {
                        GlyphCode::Flat
                    };
                    items.push(Item::Glyph {
                        code,
                        x: key_x + i as f64 * space * 0.62,
                        y: line_ys[0] + staff_h - *step * space / 2.0,
                        space_mm: space,
                        rotate_deg: 0.0,
                        class: "key-sig",
                        data: vec![("system", s.to_string())],
                    });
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
            let slots = shares(&grid, rp);
            let x0 = bx + style.first_beat_x_from_bar_left_mm(&hdrs[k]);
            let widths = style.beat_widths_mm(b.content_mm, &slots);
            let mut beat_x: Vec<f64> = Vec::with_capacity(slots.len());
            {
                let mut acc = x0;
                for w in &widths {
                    beat_x.push(acc);
                    acc += *w;
                }
            }

            let bar_model = model.bar_of(mb, slot);
            let mut marks: Vec<BeatMark> = Vec::new();
            let mut spans: Vec<StemSpan> = Vec::new();
            if let Some(bar) = bar_model {
                if let Some(voice) = bar.voices.get(opts.voice) {
                    let mut onset = Rat::ZERO;
                    for (bi, beat) in voice.iter().enumerate() {
                        // The onset grid is exact (Rat), so a beat finds its slot
                        // by equality; anything without a slot (grace notes) is
                        // interpolated inside the bar's content run.
                        let slot = slots
                            .iter()
                            .position(|sl| sl.onset == onset)
                            .and_then(|idx| {
                                // `beat_x` holds the *absolute* left edge and
                                // `widths` the slot width, so the right edge is
                                // `p + w` — not `w` on its own.
                                beat_x.get(idx).copied().map(|p| {
                                    (p, p + widths.get(idx).copied().unwrap_or(0.0))
                                })
                            });
                        let (x, x_end) = match slot {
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
                        let x_end_of_beat = x_end;
                        marks.push(BeatMark {
                            mb,
                            beat: bi,
                            x_mm: x,
                            x_end_mm: x_end,
                            centered: staff.tab,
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
                            opts.page,
                            &mut tie_ends,
                            &mut hopo_starts,
                            &mut hopo_ends,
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
                    draw_beams(&mut items, &spans, group, space, mb, opts, staff.tab);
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
        systems.push(sys);
    }

    // Ties are resolved once the whole page exists: they cross barlines and
    // systems, so they cannot be drawn beat by beat.
    draw_ties(&mut items, &tie_ends, space);
    draw_hopo_arcs(&mut items, &hopo_starts, &hopo_ends, space);

    Ok(Page {
        width_mm: style.page_w_mm,
        height_mm: style.page_h_mm,
        systems,
        items,
        staff,
    })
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
    let slot = (x_end - x).max(0.0);
    let anchor_y = beat
        .notes
        .iter()
        .filter_map(|n| line_ys.get(tab_line(n.string, line_ys.len())).copied())
        .fold(f64::MIN, f64::max);
    // The text is drawn with text-anchor=middle, so this IS the glyph centre.
    (x + slot * 0.5, widest, anchor_y)
}
/// Standalone technique letter next to a note. Hammer-on/pull-off letters are
/// drawn above their connecting slur by draw_hopo_arcs instead.
fn technique_label(n: &NoteModel) -> Option<&'static str> {
    if n.tapped { Some("T") } else { None }
}

/// Position of one end of a hammer-on / pull-off slur.
#[derive(Clone, Debug)]
struct HopoPos {
    mb: usize,
    string: i32,
    x: f64,
    y: f64,
    mark: Option<&'static str>,
}

fn cubic(p0: f64, p1: f64, p2: f64, p3: f64, t: f64) -> f64 {
    let u = 1.0 - t;
    u * u * u * p0 + 3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t * t * t * p3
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
        let bulge = (space * 0.58).max(1.0);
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
        items.push(Item::Text {
            x: (x0 + x1) * 0.5,
            y: base_y - bulge - 0.30 * space,
            size_mm: (space * 0.92).max(1.15),
            text: mark.to_string(),
            anchor: "middle",
            class: "technique",
            data,
        });
    }
}

fn bend_label(percent: f32) -> String {
    let p = percent.max(0.0);
    if p >= 145.0 {
        "1½".to_string()
    } else if p >= 92.0 {
        "full".to_string()
    } else if p >= 70.0 {
        "¾".to_string()
    } else if p >= 46.0 {
        "½".to_string()
    } else if p >= 20.0 {
        "¼".to_string()
    } else {
        String::new()
    }
}

/// Draw a Guitar Pro-style bend: a curved rise and open arrowhead (or an
/// up-and-down arch for a bend-and-release), with the interval printed on top.
#[allow(clippy::too_many_arguments)]
fn draw_bend(items: &mut Vec<Item>, bend: &crate::model::BendData, x: f64, y_base: f64, space: f64, mb: usize, beat: usize, string: i32, tab: bool) {
    let origin = bend.origin as f64;
    let dest = bend.dest as f64;
    let peak = origin.max(bend.middle as f64).max(dest);
    let rise_value = (peak - origin).max(0.0);
    let semitones = rise_value / 100.0 * 2.0;
    let start_x = x + space * 0.28;
    let start_y = if tab { y_base - space * 1.15 } else { y_base - space * 0.72 };
    let top_x = x + space * (1.05 + semitones * 0.08);
    let height = space * (1.10 + 0.60 * semitones.max(0.4));
    let top_y = start_y - height;
    let release = dest + 5.0 < peak;
    let data = vec![
        ("mb", mb.to_string()),
        ("beat", beat.to_string()),
        ("string", string.to_string()),
        ("kind", if release { "bend-release".to_string() } else { "bend".to_string() }),
        ("peak", format!("{:.1}", peak)),
    ];
    let mut points: Vec<(f64, f64)> = Vec::new();
    let label_x;
    let label_y;
    if release {
        let end_x = top_x + space * 1.15;
        let apex_x = (start_x + end_x) * 0.5;
        let end_drop = ((peak - dest).max(0.0) / 100.0 * 2.0) * space * 0.42;
        let end_y = top_y + end_drop;
        for i in 0..=14 {
            let t = i as f64 / 14.0;
            points.push((cubic(start_x, start_x + space * 0.45, apex_x, apex_x, t), cubic(start_y, start_y, top_y, top_y, t)));
        }
        for i in 1..=14 {
            let t = i as f64 / 14.0;
            points.push((cubic(apex_x, apex_x, end_x - space * 0.35, end_x, t), cubic(top_y, top_y, end_y, end_y, t)));
        }
        label_x = apex_x;
        label_y = top_y - space * 0.27;
    } else {
        for i in 0..=14 {
            let t = i as f64 / 14.0;
            points.push((cubic(start_x, start_x + space * 0.72, top_x, top_x, t), cubic(start_y, start_y, top_y - height * 0.10, top_y, t)));
        }
        let wing = (space * 0.34).max(0.85);
        for (wx, wy) in [(top_x - wing * 0.62, top_y + wing * 1.05), (top_x + wing * 0.62, top_y + wing * 1.05)] {
            items.push(Item::Line {
                x1: wx,
                y1: wy,
                x2: top_x,
                y2: top_y,
                width_mm: 0.23,
                class: "bend-arrow",
                data: data.clone(),
            });
        }
        label_x = top_x;
        label_y = top_y - space * 0.27;
    }
    items.push(Item::Polyline { points, width_mm: 0.23, class: "bend", data: data.clone() });
    let label = bend_label(peak as f32);
    if !label.is_empty() {
        items.push(Item::Text {
            x: label_x,
            y: label_y,
            size_mm: (space * 0.90).max(1.15),
            text: label,
            anchor: "middle",
            class: "bend-label",
            data,
        });
    }
}

/// Draw the P.M. dashed bracket and its start label / end tick.
#[allow(clippy::too_many_arguments)]
fn draw_palm_mute(items: &mut Vec<Item>, beat: &BeatModel, mb: usize, beat_index: usize, x: f64, x_end: f64, line_ys: &[f64], space: f64) {
    let Some(top) = line_ys.iter().cloned().fold(None, |acc: Option<f64>, v| Some(acc.map_or(v, |a| a.min(v)))) else { return; };
    let y = top - space * 1.65;
    let data = vec![("mb", mb.to_string()), ("beat", beat_index.to_string())];
    items.push(Item::DashedLine { x1: x, y1: y, x2: x_end, y2: y, width_mm: 0.22, class: "palm-mute-line", data: data.clone() });
    if beat.palm_mute_start {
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
    _page: usize,
    ties: &mut Vec<TieEnd>,
    hopo_starts: &mut Vec<HopoPos>,
    hopo_ends: &mut Vec<HopoPos>,
) -> Option<StemSpan> {
    // Written value (tuplet scaling removed): glyph, stem and flag choices
    // follow what the composer wrote, not the shortened performed length.
    let nominal = beat.nominal_quarters();
    let slot_end = x_end;
    let baseline_shift = if staff.tab { opts.tab_baseline_mm } else { 0.0 };

    // An empty beat is a rest as far as the reader is concerned, even when the
    // file omits <Rest> — otherwise the bar shows nothing at all and the
    // duration of the surrounding music is unreadable.
    if beat.rest || beat.notes.is_empty() {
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
        draw_palm_mute(items, beat, mb, beat_index, x, x_end, line_ys, space);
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
    for n in beat.notes.iter() {
        if staff.tab {
            let line = tab_line(n.string, line_ys.len());
            let Some(y) = line_ys.get(line).copied() else {
                continue;
            };
            let (text_x, _, _) = tab_block
                .unwrap_or((x, fret_width(n, space), line_ys.last().copied().unwrap_or(y)));
            items.push(Item::Text {
                x: text_x,
                y: y + baseline_shift,
                size_mm: space * 1.35,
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
            if let Some(mark) = technique_label(n) {
                items.push(Item::Text {
                    x: text_x + space * 0.72,
                    y: y + baseline_shift - space * 0.52,
                    size_mm: (space * 0.95).max(1.15),
                    text: mark.to_string(),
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
            if n.hopo_origin {
                hopo_starts.push(HopoPos { mb, string: n.string, x: text_x, y: hopo_y, mark: n.hopo_mark });
            }
            // Every note is a potential slur destination: some GP8 files only
            // write HopoOrigin on the start and expect the next same-string note
            // to be the destination.
            hopo_ends.push(HopoPos { mb, string: n.string, x: text_x, y: hopo_y, mark: n.hopo_mark });
            if let Some(bend) = &n.bend {
                draw_bend(items, bend, text_x, y + baseline_shift, space, mb, beat_index, n.string, true);
            }
            // Tablature carries no noteheads, so the **stem is the only cue for
            // the note value**. GP8 draws it from the note's own string line down
            // to one common rhythm baseline below the staff, so every stem in a
            // bar ends on the same y and stays attached to its number.
            if !stem_drawn && nominal < 4.0 - 1e-9 {
                let bottom = line_ys.last().copied().unwrap_or(y);
                // Common baseline: measured on GP8's own export at 2.5 staff
                // spaces below the lowest string line.
                let baseline = bottom + 2.5 * space;
                // A chord shares one stem, hung from its lowest note.
                // Start below the digit's baseline, not at the string line:
                // the glyph hangs 0.856 mm below the line, so starting at the
                // line would cut through the centre of the number.
                let start_y = beat
                    .notes
                    .iter()
                    .filter_map(|n| line_ys.get(tab_line(n.string, line_ys.len())).copied())
                    .fold(y, f64::max)
                    + baseline_shift
                    + 0.20 * space;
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
                // centred display position, so the anchor stays on the slot.
                x_mm: x,
                y_mm: y,
                string: n.string,
                fret: n.fret,
                midi: n.midi,
                tie_destination: n.tie_destination,
                is_rest: false,
            });
            push_tie(
                ties,
                n,
                format!("s{}", n.string),
                text_x - fret_width(n, space) * 0.5,
                fret_width(n, space),
                slot_end,
                y,
                true,
                mb,
                beat_index,
            );
        } else {
            let index = staff_index(n, line_ys.len(), space);
            let y = line_ys[line_ys.len() - 1] - index * space / 2.0;
            let head = if n.ghost {
                GlyphCode::NoteX
            } else {
                glyphs::notehead_for_quarters(nominal, beat.dots)
            };
            // Ledger lines belong to the note, not to the staff: notes above
            // and below the five lines must remain readable instead of floating
            // in empty space. Even staff positions are lines (0 = bottom line).
            if head != GlyphCode::NoteX {
                let top_index = (line_ys.len().saturating_sub(1) * 2) as i32;
                let rounded = index.round() as i32;
                let mut ledger = if rounded < 0 {
                    -2
                } else {
                    top_index + 2
                };
                while (rounded < 0 && ledger >= rounded) || (rounded > top_index && ledger <= rounded) {
                    if ledger % 2 == 0 {
                        let ly = line_ys[line_ys.len() - 1] - ledger as f64 * space / 2.0;
                        items.push(Item::Line {
                            x1: x - 0.92 * space,
                            y1: ly,
                            x2: x + 0.92 * space,
                            y2: ly,
                            width_mm: STAFF_LINE_W_MM,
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
            items.push(Item::Glyph {
                code: head,
                x,
                y,
                space_mm: space,
                rotate_deg: 0.0,
                class: "notehead",
                data: vec![
                    ("system", system.to_string()),
                    ("mb", mb.to_string()),
                    ("beat", beat_index.to_string()),
                    ("string", n.string.to_string()),
                ],
            });
            if let Some(mark) = technique_label(n) {
                items.push(Item::Text {
                    x: x + space * 0.86,
                    y: y - space * 0.88,
                    size_mm: (space * 0.95).max(1.15),
                    text: mark.to_string(),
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
            if n.hopo_origin {
                hopo_starts.push(HopoPos { mb, string: n.string, x, y: hopo_y, mark: n.hopo_mark });
            }
            // Every note can be the destination of a preceding HOPO origin.
            hopo_ends.push(HopoPos { mb, string: n.string, x, y: hopo_y, mark: n.hopo_mark });
            if let Some(bend) = &n.bend {
                draw_bend(items, bend, x, y, space, mb, beat_index, n.string, false);
            }
            if let Some(acc) = n.accidental.as_deref() {
                let code = match acc {
                    "Sharp" => GlyphCode::Sharp,
                    "Flat" => GlyphCode::Flat,
                    _ => GlyphCode::Natural,
                };
                items.push(Item::Glyph {
                    code,
                    x: x - 1.9 * space,
                    y,
                    space_mm: space,
                    rotate_deg: 0.0,
                    class: "accidental",
                    data: vec![("mb", mb.to_string()), ("beat", beat_index.to_string())],
                });
            }
            // A semibreve (and anything longer) has no stem at all — drawing one
            // turns a whole note into something that reads as a filled half note.
            if !stem_drawn && nominal < 4.0 - 1e-9 {
                let direction = if opts.stems.trust_file_orientation {
                    beat.stem_orientation
                        .as_deref()
                        .and_then(stems::StemDirection::from_text)
                        .unwrap_or_else(|| stems::direction_for_index(index, &opts.stems))
                } else {
                    stems::direction_for_index(index, &opts.stems)
                };
                let stem = stems::stem_for(x, y, direction, nominal, space, &opts.stems);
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
                x_mm: x,
                y_mm: y,
                string: n.string,
                fret: n.fret,
                midi: n.midi,
                tie_destination: n.tie_destination,
                is_rest: false,
            });
            // Same pitch ties to itself; a different pitch is a slur, which the
            // file marks the same way and we do not pair.
            push_tie(
                ties,
                n,
                format!("p{}", staff_index(n, line_ys.len(), space).round() as i64),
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

    // augmentation dot(s) to the right of the beat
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
            let end = (start + group_len).min(run_end);
            // Collect the stems belonging to this group (rests have none).
            let group_spans: Vec<&StemSpan> = spans
                .iter()
                .filter(|s| s.beat >= start && s.beat < end)
                .collect();
            let x = if let (Some(a), Some(b)) = (group_spans.first(), group_spans.last()) {
                if group_spans.len() >= 2 {
                    (a.x + b.x) * 0.5
                } else {
                    a.x + space * 0.9
                }
            } else if let (Some(a), Some(b)) = (marks.get(start), marks.get(end - 1)) {
                (a.x_mm + b.x_end_mm) * 0.5 + if tab { 0.0 } else { -space * 0.4 }
            } else {
                start = end;
                continue;
            };
            let y = if tab {
                // TAB stems hang below the strings; the number goes underneath
                // the lowest stem tip / beam stack so it never touches digits.
                let bottom = group_spans
                    .iter()
                    .map(|s| s.y_end + (s.beams.saturating_sub(1) as f64) * 0.75 * space)
                    .fold(f64::NEG_INFINITY, f64::max);
                if bottom.is_finite() {
                    bottom + space * 1.25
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
                        bottom + space * 1.15
                    }
                    Some(stems::StemDirection::Up) => {
                        let top = group_spans.iter().map(|s| s.y_end).fold(f64::INFINITY, f64::min);
                        top - space * 0.65
                    }
                    // Rests only: above the staff.
                    None => first_line - space * 1.4,
                }
            };
            items.push(Item::Text {
                x,
                y,
                size_mm: (space * 1.05).max(1.2),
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

fn draw_beams(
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
            && bucket(spans[j + 1].onset) == bucket(spans[i].onset)
        {
            j += 1;
        }
        if j == i {
            draw_flags(items, &spans[i], space, mb, opts);
            i += 1;
            continue;
        }

        let x1 = spans[i].x;
        let x2 = spans[j].x;
        let level = spans[i..=j].iter().map(|s| s.beams).max().unwrap_or(0);
        let direction = spans[i].direction;
        let stack_sign = if stack_away {
            -direction.sign()
        } else {
            direction.sign()
        };
        for k in 0..level {
            // Horizontal beams (beam_slope_max = 0), so every stem end shares a
            // y; extra beams stack toward the notehead the way flags do.
            // Notated staff: extra beams go toward the noteheads (engraving
            // rule). Tablature: they stack away from the staff, which is what
            // every tab engine draws and what reads as a rhythm block.
            let y = spans[i].y_end + stack_sign * k as f64 * style.beam_gap_spaces * space;
            let thickness = style.stroke_spaces * space * 3.0;
            items.push(Item::Rect {
                x: x1,
                y: y - thickness * 0.5,
                w: (x2 - x1).max(style.stroke_spaces * space),
                h: thickness,
                class: "beam",
                data: vec![
                    ("mb", mb.to_string()),
                    ("beat", spans[i].beat.to_string()),
                    ("level", k.to_string()),
                ],
            });
        }
        // Close the beam stack at both ends. Stems stop at the *first* beam, so
        // without a cap the lower beams of a 16th/32nd group end in mid-air; an
        // engraver draws the outer stems through the whole stack.
        let stack_end = spans[i].y_end
            + stack_sign * (level.saturating_sub(1)) as f64 * style.beam_gap_spaces * space;
        let cap_thickness = style.stroke_spaces * space * 3.0;
        let top = stack_end.min(spans[i].y_end) - cap_thickness * 0.5;
        let bottom = stack_end.max(spans[i].y_end) + cap_thickness * 0.5;
        for (side, x) in [("left", x1), ("right", x2)] {
            items.push(Item::Rect {
                x: x - style.stroke_spaces * space * 0.5,
                y: top,
                w: style.stroke_spaces * space,
                h: bottom - top,
                class: "beam-end",
                data: vec![
                    ("mb", mb.to_string()),
                    ("beat", spans[i].beat.to_string()),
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

/// Flags for a stem that is not beamed: one stroke per beam level.
fn draw_flags(items: &mut Vec<Item>, span: &StemSpan, space: f64, mb: usize, opts: &RenderOptions) {
    let style = &opts.stems;
    for k in 0..span.beams {
        let y = span.y_end + span.direction.sign() * k as f64 * style.beam_gap_spaces * space;
        // A small tapered hook, not a right-angled line. The sign follows the
        // stem: an up-stem flag falls to the right; a down-stem flag rises.
        items.push(Item::Curve {
            x1: span.x,
            y1: y,
            x2: span.x + 1.15 * space,
            y2: y + span.direction.sign() * 1.05 * space,
            bulge_mm: span.direction.sign() * 0.34 * space,
            thickness_mm: 0.48 * space,
            class: "flag",
            data: vec![
                ("mb", mb.to_string()),
                ("beat", span.beat.to_string()),
                ("level", k.to_string()),
            ],
        });
    }
}

/// Width of a fret number, in mm. Digits in the serif face are about 0.62 em
/// wide and the size is 1.35 staff spaces, which is what `draw_beat` uses.
fn fret_width(n: &NoteModel, space: f64) -> f64 {
    fret_text(n).chars().count() as f64 * 0.62 * space * 1.35 + 0.15 * space
}

/// TAB line index for a 0-based-from-lowest string: the top line is the highest string.
fn tab_line(string: i32, lines: usize) -> usize {
    let idx = string.max(0) as usize;
    lines.saturating_sub(1).saturating_sub(idx)
}

/// Diatonic staff position (0 = bottom line) for a notation note.
fn staff_index(n: &NoteModel, lines: usize, _space: f64) -> f64 {
    // Written pitch; fall back to MIDI 60 = C4 = one ledger line below the treble staff.
    let d = match n.written {
        Some((step, octave, _)) => octave * 7 + step,
        None => {
            let midi = n.midi.unwrap_or(60);
            28 + (midi - 60)
        }
    };
    // Treble clef: bottom line = E4 = 4*7 + 2 = 30.
    let base = 30.0;
    let _ = lines;
    (d as f64 - base as f64) + 0.0
}

fn key_positions(accidentals: i64) -> Vec<f64> {
    // [推断] standard key-signature order, in staff steps above the bottom line.
    const SHARPS: [f64; 7] = [5.0, 2.0, 6.0, 3.0, 7.0, 4.0, 8.0];
    const FLATS: [f64; 7] = [3.0, 6.0, 2.0, 5.0, 1.0, 4.0, 0.0];
    let n = accidentals.unsigned_abs().min(7) as usize;
    if accidentals > 0 {
        SHARPS[..n].to_vec()
    } else {
        FLATS[..n].to_vec()
    }
}

fn clef_glyph(clef: Option<&str>, tab: bool) -> GlyphCode {
    if tab {
        return GlyphCode::TabClef;
    }
    match clef.unwrap_or("G2") {
        "F4" | "F3" => GlyphCode::BassClef,
        "C3" | "C4" | "C5" => GlyphCode::AltoClef,
        _ => GlyphCode::TrebleClef,
    }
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

fn fret_text(n: &NoteModel) -> String {
    let base = match n.fret {
        Some(f) => f.to_string(),
        None => "0".to_string(),
    };
    if n.tie_destination {
        format!("({base})")
    } else {
        base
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
