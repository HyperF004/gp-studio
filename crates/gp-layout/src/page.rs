//! Page + engraver parameters, in **millimetres**, plus the width algebra.
//!
//! The layout formula [反编译] (`format-layout-widths.md` 5.2):
//!
//! ```text
//! bar_width = firstBeatXOffset + beginBarLineRightAnchor + contentWidth + rightMargin
//! contentWidth = content_right_x - firstBeatXOffset        (= sum of beat widths)
//! bar_head   = max(clef_right, key_right, time_right)       (max, never a sum)
//! ```
//!
//! Two of those inputs — the bar head and the two horizontal anchors — are
//! **runtime** values: GP8 lays the glyphs out and measures them. They are
//! parameters here, with defaults taken from a runtime dump of one score
//! (`out/mbv/dump1.json`, 95 master bars) and reported per bar against the GP8
//! PDF in `--calibrate`. Nothing in this module is a guess presented as
//! measurement: every default carries its provenance and the residual report
//! says how much it fails to explain.
//!
//! Units: **mm**, origin = **top-left corner of the page**, x grows right,
//! y grows down. Widths are therefore always positive and a bar's left edge is
//! the running sum of the widths before it inside its system.

use std::collections::BTreeMap;

use crate::spacing::BeatSlot;

/// Points -> millimetres (PDF geometry arrives in pt).
pub const MM_PER_PT: f64 = 25.4 / 72.0;

/// Everything the engraver reads from the page/style layer.
///
/// Defaults are the A4 + 10/10 mm score the corpus uses ([观测]: every GP8 PDF
/// row in `out/mbv/pdf_rows.json` spans exactly x = 10.000 .. 200.000 mm).
#[derive(Clone, Debug)]
pub struct PageStyle {
    pub page_w_mm: f64,
    pub page_h_mm: f64,
    pub margin_left_mm: f64,
    pub margin_right_mm: f64,
    pub margin_top_mm: f64,
    pub margin_bottom_mm: f64,
    /// `Global/spaceSizeMM` (one staff space).
    pub space_size_mm: f64,
    /// `Global/spaceSizePixel` (kept because the px/mm pair is what the style
    /// layer uses to convert glyph metrics).
    pub space_size_pixel: f64,
    /// `MasterBarView+0x94` `firstBeatXOffset` [观测: 0.807..1.155 mm].
    pub first_beat_offset_mm: f64,
    /// `MasterBarView+0x80` `beginBarLineRightAnchor`, **excluding** the bar head
    /// drawn at a system start [观测: 3.000 mm on every non-system-start bar].
    pub begin_bar_line_anchor_mm: f64,
    /// `MasterBarView+0x84` `rightMargin` [观测: 0.740 mm; 2.090 mm on the last bar].
    pub right_margin_mm: f64,
    /// Extra right margin GP8 adds on the very last bar of the score [观测: 1.350].
    pub end_barline_extra_mm: f64,
    /// Bar head width for a **system-start** bar when the table has no entry
    /// [观测: 4.041 mm on 23 of the 24 system starts of `mbv-1.gp`].
    pub system_header_mm: f64,
    /// Extra head width on the **first bar of the score** [观测: 3.325 mm;
    /// 10.366 - 7.041]. Cause [未知] — no PageStyle parameter produces it.
    pub score_start_extra_mm: f64,
    /// `"clef|accidentals|time"` -> head width in mm. Empty by default: the
    /// corpus has one clef/key/time combination, so a table would be a
    /// one-entry fiction. `--calibrate` fills it from measurements.
    pub header_table: BTreeMap<String, f64>,
    /// `Global/rhythmPower`, the spacing exponent.
    pub rhythm_power: f64,
}

impl Default for PageStyle {
    fn default() -> Self {
        PageStyle::a4_10mm()
    }
}

impl PageStyle {
    pub fn a4_10mm() -> Self {
        PageStyle {
            page_w_mm: 210.0,
            page_h_mm: 297.0,
            margin_left_mm: 10.0,
            margin_right_mm: 10.0,
            margin_top_mm: 10.0,
            margin_bottom_mm: 10.0,
            space_size_mm: 1.5,
            space_size_pixel: 5.0,
            first_beat_offset_mm: 0.885,
            begin_bar_line_anchor_mm: 3.0,
            right_margin_mm: 0.74,
            end_barline_extra_mm: 1.35,
            system_header_mm: 4.041,
            score_start_extra_mm: 3.325,
            header_table: BTreeMap::new(),
            rhythm_power: 0.5,
        }
    }

    /// The invariant of S2 step 4: A4 with 10/10 margins gives a **190 mm** body.
    pub fn body_width_mm(&self) -> f64 {
        self.page_w_mm - self.margin_left_mm - self.margin_right_mm
    }

    pub fn body_height_mm(&self) -> f64 {
        self.page_h_mm - self.margin_top_mm - self.margin_bottom_mm
    }

    pub fn with_rhythm_power(mut self, rp: f64) -> Self {
        self.rhythm_power = rp;
        self
    }

    /// Widen the body by `factor`, keeping the margins and **every glyph
    /// dimension** (space, clef, header, font) unchanged.
    ///
    /// This is a *display* knob, not a model of Guitar Pro: GP8 keeps the body
    /// at 190 mm and lets a dense system overflow it instead (measured: 六花's
    /// system 5 ends at 200.75 mm). We do not have that rule, so the cheapest
    /// honest way to stop 16th notes from colliding is to give the body more
    /// room and widen the page with it — nothing overflows, no coordinate
    /// contract changes, and `factor = 1.0` is byte-identical to the calibrated
    /// layout that the 555-bar and PDF gates verify.
    pub fn with_body_stretch(mut self, factor: f64) -> Self {
        if !factor.is_finite() || factor <= 0.0 {
            return self;
        }
        if (factor - 1.0).abs() <= f64::EPSILON {
            return self;
        }
        // Grow the page by exactly what the body gained, so the margins stay
        // the same physical size.
        self.page_w_mm += self.body_width_mm() * (factor - 1.0);
        self
    }

    pub fn set_header(&mut self, clef: Option<&str>, accidentals: Option<i64>, time: Option<&str>, mm: f64) {
        self.header_table
            .insert(header_key(clef, accidentals, time), mm);
    }

    /// `barHeaderRight()`: the head is drawn only where GP8 redraws it, i.e. at a
    /// system start [观测]; elsewhere `0`.
    pub fn header_mm(&self, hdr: &BarHeader) -> f64 {
        if !hdr.system_start {
            return 0.0;
        }
        let key = header_key(hdr.clef.as_deref(), hdr.accidentals, hdr.time.as_deref());
        let base = self
            .header_table
            .get(&key)
            .or_else(|| self.header_table.get("*"))
            .copied()
            .unwrap_or(self.system_header_mm);
        base + if hdr.first_bar_of_score {
            self.score_start_extra_mm
        } else {
            0.0
        }
    }

    /// Every width term except the content: what a bar costs even when empty.
    pub fn bar_fixed_mm(&self, hdr: &BarHeader, last_bar_of_score: bool) -> f64 {
        self.first_beat_offset_mm
            + self.begin_bar_line_anchor_mm
            + self.header_mm(hdr)
            + self.right_margin_mm
            + if last_bar_of_score {
                self.end_barline_extra_mm
            } else {
                0.0
            }
    }

    /// `bar_width = fixed + content`.
    pub fn bar_width_mm(&self, hdr: &BarHeader, content_mm: f64, last_bar_of_score: bool) -> f64 {
        self.bar_fixed_mm(hdr, last_bar_of_score) + content_mm
    }

    /// Where beat 0 starts, measured from the bar's left edge.
    ///
    /// `bar_width = first_beat_offset + anchor + header + content + right_margin`,
    /// and the beat region is the `content` run, so the origin is everything to
    /// its left. The *order* of `anchor`, `header` and `first_beat_offset` inside
    /// that sum is unobservable in the model (they never appear separately) —
    /// [推断] this ordering is the natural reading of the field names.
    pub fn first_beat_x_from_bar_left_mm(&self, hdr: &BarHeader) -> f64 {
        self.begin_bar_line_anchor_mm + self.header_mm(hdr) + self.first_beat_offset_mm
    }

    /// Content width per bar under GP8's observed behaviour: the leftover body
    /// width is split **equally** between the bars of the system [观测] — on
    /// `mbv-1.gp` that reproduces all 95 bar lines of GP8's own PDF to 0.003 mm,
    /// while splitting by beat count or by `sum sqrt(gap)` leaves up to 86.7 mm.
    ///
    /// [未知] whether "equal" is the rule or whether GP8 equalises *natural*
    /// widths (this score's bars are rhythmically homogeneous, so the two are
    /// indistinguishable here); see the notes for the GP8 experiment that decides
    /// it.
    pub fn uniform_content_mm(&self, system_fixed_mm: f64, bars: usize) -> f64 {
        if bars == 0 {
            return 0.0;
        }
        (self.body_width_mm() - system_fixed_mm) / bars as f64
    }

    /// Per-beat widths inside a bar: `w_i = share_i * content_mm` [观测].
    pub fn beat_widths_mm(&self, content_mm: f64, slots: &[BeatSlot]) -> Vec<f64> {
        slots
            .iter()
            .map(|b| b.share.unwrap_or(0.0) * content_mm)
            .collect()
    }
}

fn header_key(clef: Option<&str>, accidentals: Option<i64>, time: Option<&str>) -> String {
    format!(
        "{}|{}|{}",
        clef.unwrap_or("-"),
        accidentals.map(|a| a.to_string()).unwrap_or_else(|| "-".into()),
        time.unwrap_or("-")
    )
}

/// The inputs of one bar's head width.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BarHeader {
    pub clef: Option<String>,
    pub accidentals: Option<i64>,
    pub time: Option<String>,
    pub system_start: bool,
    pub first_bar_of_score: bool,
}

/// One bar placed in a system: widths in mm.
#[derive(Clone, Debug)]
pub struct BarBox {
    pub mb: usize,
    pub system: usize,
    pub header_mm: f64,
    pub fixed_mm: f64,
    pub content_mm: f64,
    pub width_mm: f64,
    /// Left edge relative to the page's left margin (0 = margin_left).
    pub x_mm: f64,
}

impl BarBox {
    pub fn right_mm(&self) -> f64 {
        self.x_mm + self.width_mm
    }
}

/// Lay out one system from explicit content widths.
pub fn lay_out_system(
    style: &PageStyle,
    system: usize,
    bars: &[(usize, BarHeader, f64, bool)],
) -> Vec<BarBox> {
    let mut x = 0.0;
    let mut out = Vec::with_capacity(bars.len());
    for (mb, hdr, content, last_of_score) in bars {
        let header = style.header_mm(hdr);
        let fixed = style.bar_fixed_mm(hdr, *last_of_score);
        let width = fixed + content;
        out.push(BarBox {
            mb: *mb,
            system,
            header_mm: header,
            fixed_mm: fixed,
            content_mm: *content,
            width_mm: width,
            x_mm: x,
        });
        x += width;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a4_body_is_190mm() {
        let s = PageStyle::a4_10mm();
        assert!((s.body_width_mm() - 190.0).abs() < 1e-12);
        assert!((s.body_height_mm() - 277.0).abs() < 1e-12);
    }

    #[test]
    fn header_only_at_system_start() {
        let s = PageStyle::a4_10mm();
        let mut hdr = BarHeader {
            clef: Some("G2".into()),
            accidentals: Some(0),
            time: Some("4/4".into()),
            system_start: false,
            first_bar_of_score: false,
        };
        assert_eq!(s.header_mm(&hdr), 0.0);
        hdr.system_start = true;
        assert!((s.header_mm(&hdr) - 4.041).abs() < 1e-12);
        hdr.first_bar_of_score = true;
        assert!((s.header_mm(&hdr) - (4.041 + 3.325)).abs() < 1e-12);
    }

    #[test]
    fn header_table_overrides_the_fallback() {
        let mut s = PageStyle::a4_10mm();
        s.set_header(Some("G2"), Some(0), Some("4/4"), 5.5);
        let hdr = BarHeader {
            clef: Some("G2".into()),
            accidentals: Some(0),
            time: Some("4/4".into()),
            system_start: true,
            first_bar_of_score: false,
        };
        assert!((s.header_mm(&hdr) - 5.5).abs() < 1e-12);
    }

    #[test]
    fn bar_width_is_fixed_plus_content() {
        let s = PageStyle::a4_10mm();
        let hdr = BarHeader::default();
        // 0.885 + 3.0 + 0 + 0.74 = 4.625, matching dump1.json's mb 1 exactly.
        assert!((s.bar_fixed_mm(&hdr, false) - 4.625).abs() < 1e-12);
        assert!((s.bar_width_mm(&hdr, 86.692, false) - 91.317).abs() < 1e-12);
    }

    #[test]
    fn first_beat_origin_is_the_sum_of_the_left_terms() {
        let s = PageStyle::a4_10mm();
        let hdr = BarHeader::default();
        // 3.0 + 0 + 0.885 = 3.885; the bar is 91.317 wide with 86.692 of content,
        // leaving 0.74 of right margin: 3.885 + 86.692 + 0.74 = 91.317.
        assert!((s.first_beat_x_from_bar_left_mm(&hdr) - 3.885).abs() < 1e-12);
    }

    #[test]
    fn uniform_content_matches_the_dump_on_a_four_bar_system() {
        let s = PageStyle::a4_10mm();
        // mbv-1 system 1: four bars, fixed 22.541 mm total, content 41.865 each.
        let c = s.uniform_content_mm(22.541, 4);
        assert!((c - 41.86475).abs() < 1e-4, "got {c}");
    }

    #[test]
    fn beat_widths_sum_to_content() {
        let s = PageStyle::a4_10mm();
        let slots = vec![
            BeatSlot { onset: crate::rat::Rat::ZERO, gap: crate::rat::Rat::ONE, share: Some(0.5) },
            BeatSlot { onset: crate::rat::Rat::ONE, gap: crate::rat::Rat::ONE, share: Some(0.5) },
        ];
        let w = s.beat_widths_mm(10.0, &slots);
        assert!((w.iter().sum::<f64>() - 10.0).abs() < 1e-12);
    }

    #[test]
    fn laying_out_a_system_chains_x_from_zero() {
        let s = PageStyle::a4_10mm();
        let bars = vec![
            (0usize, BarHeader::default(), 10.0, false),
            (1usize, BarHeader::default(), 20.0, false),
        ];
        let boxes = lay_out_system(&s, 0, &bars);
        assert_eq!(boxes.len(), 2);
        assert!((boxes[0].x_mm - 0.0).abs() < 1e-12);
        assert!((boxes[1].x_mm - boxes[0].width_mm).abs() < 1e-12);
        assert!((boxes[1].right_mm() - (boxes[0].width_mm + boxes[1].width_mm)).abs() < 1e-12);
    }
}
