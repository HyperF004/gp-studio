//! Calibrating [PageStyle] against GP8's own geometry.
//!
//! Two independent sources, no GP8 process needed:
//!
//! * **`out/mbv/pdf_rows.json`** — GP8 exported `mbv-1.pdf`; every long horizontal
//!   stroke is a bar line, so each row is one system and each `(x0, x1)` pair is
//!   one bar's extent in mm [观测]. This is the ground truth for *widths*.
//! * **`out/mbv/dump1.json`** — a runtime probe of the same score, giving
//!   `MasterBarView`'s four width terms per bar [观测]. This is the ground truth
//!   for the *algebra*, and the provenance of every [PageStyle] default.
//!
//! The report is deliberately a **residual** report, not a fit: content width is
//! decided by glyph metrics (which this crate does not have — that is T-R2), so
//! the honest output is "these parameters explain X mm, and this much is left".

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{bail, Context, Result};
use serde_json::Value;

use crate::page::{BarHeader, PageStyle};
use crate::score::Score;
use crate::spacing::{grids_union, sqrt_weight, Grid};

/// The three "how is the system's content budget split between bars" hypotheses
/// measured (never assumed) by the residual report.
pub const HYPOTHESES: [&str; 3] = ["uniform", "beats", "sqrt-gap"];

/// One row of `pdf_rows.json`: a system at `(page, y)` with one span per bar.
#[derive(Clone, Debug)]
pub struct PdfRow {
    pub page: i64,
    pub y: f64,
    pub spans: Vec<(f64, f64)>,
}

impl PdfRow {
    pub fn span_mm(&self) -> f64 {
        match (self.spans.first(), self.spans.last()) {
            (Some(first), Some(last)) => last.1 - first.0,
            _ => 0.0,
        }
    }
}

/// `[[[page, y], [[x0, x1], ...]], ...]`
pub fn load_pdf_rows(path: &Path) -> Result<Vec<PdfRow>> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading pdf rows {}", path.display()))?;
    let doc: Value = serde_json::from_str(&text)
        .with_context(|| format!("parsing pdf rows {}", path.display()))?;
    let Some(rows) = doc.as_array() else {
        bail!("pdf rows file is not an array");
    };
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(pair) = row.as_array() else { continue };
        if pair.len() != 2 {
            continue;
        }
        let Some(head) = pair[0].as_array() else { continue };
        let page = head.first().and_then(Value::as_i64).unwrap_or(0);
        let y = head.get(1).and_then(Value::as_f64).unwrap_or(0.0);
        let mut spans = Vec::new();
        for span in pair[1].as_array().into_iter().flatten() {
            let Some(ab) = span.as_array() else { continue };
            if ab.len() != 2 {
                continue;
            }
            if let (Some(a), Some(b)) = (ab[0].as_f64(), ab[1].as_f64()) {
                spans.push((a, b));
            }
        }
        out.push(PdfRow { page, y, spans });
    }
    Ok(out)
}

/// Collapse staff lines into systems.
///
/// `pdf_rows.json` holds every long horizontal stroke, i.e. **five rows per staff
/// line system**: the five lines of one staff are 1.5 mm apart, while two systems
/// are more than 10 mm apart [观测]. Grouping by "same page and `dy <= 5 mm`"
/// therefore recovers exactly the systems (125 rows -> 25 systems on
/// `mbv-1.pdf`) without depending on the bar counts matching.
pub fn group_pdf_systems(rows: &[PdfRow]) -> Vec<PdfRow> {
    let mut out: Vec<PdfRow> = Vec::new();
    let mut prev: Option<(i64, f64)> = None;
    for r in rows {
        // Compare with the *previous row*, not with the system's first row: the
        // five staff lines of one system span 6 mm in total.
        let same_system = match prev {
            Some((page, y)) => page == r.page && (r.y - y).abs() <= 5.0,
            None => false,
        };
        if !same_system {
            out.push(r.clone());
        }
        prev = Some((r.page, r.y));
    }
    out
}

/// `[2, 4, 4, 1]` -> `[(0, 2), (2, 4), (6, 4), (10, 1)]`.
pub fn system_slices(layout: &[i64]) -> Vec<(usize, usize)> {
    let mut out = Vec::with_capacity(layout.len());
    let mut start = 0usize;
    for n in layout {
        let n = if *n > 0 { *n as usize } else { 0 };
        out.push((start, n));
        start += n;
    }
    out
}

/// The head inputs of one master bar (staff slot 0 decides clef/key/time here —
/// [推断] the head is measured across the staves and the widest one wins; with
/// one staff per track the slot does not matter).
pub fn bar_header(score: &Score, mb: usize, system_start: bool) -> BarHeader {
    bar_header_at(score, mb, system_start, 0)
}

/// [bar_header] for an explicit staff slot. `slot` is the index into the master
/// bar `<Bars>` list, i.e. the staff whose clef decides the header; the caller
/// gets it from [gp_layout::Score::staff_slot_of_track] when a track is chosen.
pub fn bar_header_at(score: &Score, mb: usize, system_start: bool, slot: usize) -> BarHeader {
    let clef = score
        .tbars
        .get(slot)
        .and_then(|ids| ids.get(mb))
        .copied()
        .flatten()
        .and_then(|id| score.bars.get(&id))
        .and_then(|b| b.clef.clone());
    let accidentals = score
        .master_bars
        .get(mb)
        .and_then(|m| m.accidental_count.as_deref())
        .and_then(|s| s.trim().parse::<i64>().ok());
    BarHeader {
        clef,
        accidentals,
        time: score.master_bars.get(mb).and_then(|m| m.time.clone()),
        system_start,
        first_bar_of_score: mb == 0,
    }
}

/// One bar's residual against GP8's PDF.
#[derive(Clone, Debug)]
pub struct BarResidual {
    pub mb: usize,
    pub system: usize,
    pub system_start: bool,
    pub w_meas: f64,
    pub header_mm: f64,
    pub fixed_mm: f64,
    pub content_meas: f64,
    pub content_pred: [f64; 3],
    pub residual: [f64; 3],
}

/// One system's residual table.
#[derive(Clone, Debug)]
pub struct SystemResidual {
    pub index: usize,
    pub page: i64,
    pub y: f64,
    pub bars_model: usize,
    pub bars_meas: usize,
    pub span_meas: f64,
    /// `span_meas - body_width`: the 190 mm invariant's deviation.
    pub span_dev: f64,
    pub sum_fixed: f64,
    pub budget: f64,
    pub bars: Vec<BarResidual>,
    pub max_abs: [f64; 3],
    pub mean_abs: [f64; 3],
}

/// The whole calibration.
#[derive(Clone, Debug)]
pub struct Calibration {
    pub hypotheses: [&'static str; 3],
    pub rows: Vec<SystemResidual>,
    pub max_abs: [f64; 3],
    pub mean_abs: [f64; 3],
    pub bars_total: usize,
    pub bars_unmeasured: usize,
    pub unmapped_bars: usize,
    pub systems_measured: usize,
    pub span_ok: usize,
    pub span_max_dev: f64,
    pub body_width_mm: f64,
    /// Systems whose bars all got the same content width to within 0.005 mm
    /// ([观测]: 24/25 on `mbv-1.gp` — the exception is the unstretched last system).
    pub uniform_systems: usize,
    /// Systems that are not full-width (the last one, normally).
    pub partial_systems: usize,
}

/// Compare the model's bar geometry with the PDF, per system and per bar.
pub fn calibrate(score: &Score, style: &PageStyle, pdf: &[PdfRow], layout: &[i64]) -> Calibration {
    let grids: Vec<Grid> = grids_union(score);
    let systems = group_pdf_systems(pdf);
    let slices = system_slices(layout);
    let body = style.body_width_mm();
    let mut rows = Vec::new();
    let mut bars_total = 0usize;
    let mut bars_unmeasured = 0usize;
    let mut span_ok = 0usize;
    let mut span_max_dev = 0.0f64;
    let mut systems_measured = 0usize;

    for (s, (start, len)) in slices.iter().enumerate() {
        let Some(row) = systems.get(s) else { continue };
        systems_measured += 1;
        let span = row.span_mm();
        let dev = span - body;
        span_max_dev = span_max_dev.max(dev.abs());
        if dev.abs() <= 0.005 {
            span_ok += 1;
        }
        let mut fixed_sum = 0.0;
        let mut bars = Vec::new();
        for k in 0..*len {
            let mb = start + k;
            if mb >= score.master_bar_count() {
                break;
            }
            bars_total += 1;
            let hdr = bar_header(score, mb, k == 0);
            let fixed = style.bar_fixed_mm(&hdr, mb + 1 == score.master_bar_count());
            fixed_sum += fixed;
            let Some((x0, x1)) = row.spans.get(k) else {
                bars_unmeasured += 1;
                continue;
            };
            bars.push((mb, hdr, x1 - x0, fixed));
        }
        // The content budget is what the system *actually* got: the last system of
        // the score is NOT stretched to the body width (24.68 mm for its single
        // bar), so using `body - fixed` there would invent 165 mm of residual.
        let budget = span - fixed_sum;
        let weights = |g: Option<&Grid>| -> [f64; 3] {
            let beats = g.map(|g| g.len()).unwrap_or(0) as f64;
            let sqrt = g.map(sqrt_weight).unwrap_or(0.0);
            [1.0, beats, sqrt]
        };
        let mut total_w = [0.0f64; 3];
        let mut bar_rows: Vec<(usize, f64, f64, f64, f64, [f64; 3])> = Vec::new();
        for (mb, hdr, w_meas, fixed) in &bars {
            let w = weights(grids.get(*mb));
            for i in 0..3 {
                total_w[i] += w[i];
            }
            bar_rows.push((*mb, *w_meas, style.header_mm(hdr), *fixed, w_meas - fixed, w));
        }
        let mut out_bars = Vec::with_capacity(bar_rows.len());
        let mut max_abs = [0.0f64; 3];
        let mut sum_abs = [0.0f64; 3];
        for (mb, w_meas, header, fixed, content_meas, w) in bar_rows {
            let mut content_pred = [0.0f64; 3];
            let mut residual = [0.0f64; 3];
            for i in 0..3 {
                let share = if total_w[i] > 0.0 { w[i] / total_w[i] } else { 0.0 };
                content_pred[i] = budget * share;
                residual[i] = content_meas - content_pred[i];
                max_abs[i] = max_abs[i].max(residual[i].abs());
                sum_abs[i] += residual[i].abs();
            }
            out_bars.push(BarResidual {
                mb,
                system: s,
                system_start: mb == *start,
                w_meas,
                header_mm: header,
                fixed_mm: fixed,
                content_meas,
                content_pred,
                residual,
            });
        }
        let n = out_bars.len().max(1) as f64;
        let mean_abs = [sum_abs[0] / n, sum_abs[1] / n, sum_abs[2] / n];
        rows.push(SystemResidual {
            index: s,
            page: row.page,
            y: row.y,
            bars_model: *len,
            bars_meas: row.spans.len(),
            span_meas: span,
            span_dev: dev,
            sum_fixed: fixed_sum,
            budget,
            bars: out_bars,
            max_abs,
            mean_abs,
        });
    }

    let mut max_abs = [0.0f64; 3];
    let mut sum_abs = [0.0f64; 3];
    let mut count = 0usize;
    for row in &rows {
        for b in &row.bars {
            count += 1;
            for i in 0..3 {
                max_abs[i] = max_abs[i].max(b.residual[i].abs());
                sum_abs[i] += b.residual[i].abs();
            }
        }
    }
    let n = count.max(1) as f64;
    let total_bars: usize = layout.iter().map(|n| *n as usize).sum();
    let uniform_systems = rows
        .iter()
        .filter(|r| r.max_abs[0] <= 0.005 && !r.bars.is_empty())
        .count();
    let partial_systems = rows
        .iter()
        .filter(|r| (r.span_meas - body).abs() > 0.005)
        .count();
    Calibration {
        uniform_systems,
        partial_systems,
        hypotheses: HYPOTHESES,
        rows,
        max_abs,
        mean_abs: [sum_abs[0] / n, sum_abs[1] / n, sum_abs[2] / n],
        bars_total,
        bars_unmeasured,
        unmapped_bars: score.master_bar_count().saturating_sub(total_bars),
        systems_measured,
        span_ok,
        span_max_dev,
        body_width_mm: body,
    }
}

// ---------------------------------------------------------------------------
// runtime fit: prove the four-term algebra on the probe dump
// ---------------------------------------------------------------------------

/// One bar of the runtime dump, reduced to the four width terms.
#[derive(Clone, Debug)]
pub struct RuntimeBar {
    pub mb: usize,
    pub system_start: bool,
    pub begin_anchor_mm: f64,
    pub right_margin_mm: f64,
    pub first_beat_offset_mm: f64,
    pub content_right_mm: f64,
    pub fixed_width_mm: f64,
    /// `f94 + f80 + (f8c - f94) + f84 == fixedWidth` (the task's formula, verbatim).
    pub formula_ok: bool,
}

/// What the runtime dump says about the [PageStyle] parameters.
#[derive(Clone, Debug)]
pub struct RuntimeFit {
    pub bars: Vec<RuntimeBar>,
    pub base_anchor_mm: f64,
    pub right_margin_mm: f64,
    pub end_barline_extra_mm: f64,
    pub header_by_mb: Vec<(usize, f64)>,
    pub first_beat_offset_range: (f64, f64),
    pub formula_ok: usize,
    pub bars_total: usize,
}

fn mode(values: impl Iterator<Item = f64>) -> Option<f64> {
    let mut counts: BTreeMap<i64, usize> = BTreeMap::new();
    for v in values {
        *counts.entry((v * 1000.0).round() as i64).or_insert(0) += 1;
    }
    counts
        .into_iter()
        .max_by_key(|(k, n)| (*n, std::cmp::Reverse(*k)))
        .map(|(k, _)| k as f64 / 1000.0)
}

/// Reduce a `dump1.json`-style document to the width terms and check the algebra.
pub fn runtime_fit(score: &Score, doc: &Value, layout: &[i64]) -> RuntimeFit {
    let slices = system_slices(layout);
    let mut system_start = vec![false; score.master_bar_count()];
    for (start, _len) in &slices {
        if *start < system_start.len() {
            system_start[*start] = true;
        }
    }
    // Every ~setIndex~ instance, including bars without a beat map: those still
    // carry the two margin fields (the last bar of the score has one, and so does
    // the pickup bar).
    let mut indices: Vec<usize> = doc
        .get("bars")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|b| b.get("src").and_then(|s| s.get("setIndex")).is_some())
        .filter_map(|b| b.get("index").and_then(Value::as_i64))
        .filter(|i| *i >= 0 && (*i as usize) < score.master_bar_count())
        .map(|i| i as usize)
        .collect();
    indices.sort_unstable();
    indices.dedup();
    let mut bars = Vec::with_capacity(indices.len());
    for index in indices {
        let f80 = field(doc, index, "f_80");
        let f84 = field(doc, index, "f_84");
        let f94 = field(doc, index, "f_94");
        let f8c = field(doc, index, "f_8c");
        let fixed = field(doc, index, "fixedWidth");
        bars.push(RuntimeBar {
            mb: index,
            system_start: system_start.get(index).copied().unwrap_or(false),
            begin_anchor_mm: f80,
            right_margin_mm: f84,
            first_beat_offset_mm: f94,
            content_right_mm: f8c,
            fixed_width_mm: fixed,
            formula_ok: (f94 + f80 + (f8c - f94) + f84 - fixed).abs() < 1e-3,
        });
    }
    let n = score.master_bar_count();
    let base_anchor = mode(
        bars.iter()
            .filter(|b| !b.system_start)
            .map(|b| b.begin_anchor_mm),
    )
    .unwrap_or(0.0);
    let right_margin = mode(
        bars.iter()
            .filter(|b| b.mb + 1 != n)
            .map(|b| b.right_margin_mm),
    )
    .unwrap_or(0.0);
    let end_margin = bars
        .iter()
        .find(|b| b.mb + 1 == n)
        .map(|b| b.right_margin_mm)
        .unwrap_or(right_margin);
    let header_by_mb: Vec<(usize, f64)> = bars
        .iter()
        .filter(|b| b.system_start)
        .map(|b| (b.mb, b.begin_anchor_mm - base_anchor))
        .collect();
    let f94_min = bars
        .iter()
        .map(|b| b.first_beat_offset_mm)
        .fold(f64::INFINITY, f64::min);
    let f94_max = bars
        .iter()
        .map(|b| b.first_beat_offset_mm)
        .fold(f64::NEG_INFINITY, f64::max);
    RuntimeFit {
        formula_ok: bars.iter().filter(|b| b.formula_ok).count(),
        bars_total: bars.len(),
        bars,
        base_anchor_mm: base_anchor,
        right_margin_mm: right_margin,
        end_barline_extra_mm: end_margin - right_margin,
        header_by_mb,
        first_beat_offset_range: (f94_min, f94_max),
    }
}

fn field(doc: &Value, index: usize, key: &str) -> f64 {
    doc.get("bars")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|b| b.get("src").and_then(|s| s.get("setIndex")).is_some())
        .filter(|b| b.get("index").and_then(Value::as_i64) == Some(index as i64))
        .last()
        .and_then(|b| b.get(key))
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
}
