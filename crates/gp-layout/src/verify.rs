//! Verification against a Frida runtime dump (`MasterBarView+0x30`).
//!
//! Two readers of the same dump, because the two Python scripts define the
//! acceptance slightly differently and both numbers matter:
//!
//! * **union grid** (= `beat_spacing.py --dump`): onsets of the master bar from
//!   *all* staves;
//! * **staff-slot grid** (= `beat_spacing_accept.py`, whose slot 0 is track 0):
//!   onsets from the first id of the master bar's `<Bars>` list.
//!
//! Live-instance rule [观测] (`format-beat-spacing.md` 4.1): a dump holds the
//! instances in creation order, so the **last** instance per bar index is the
//! live one; earlier ones are stale pointers whose maps no longer parse. Only
//! instances with `src.setIndex`, `index ∈ [0, barCount)` and a parsable
//! non-empty key map count.
//!
//! Key layout: `am::utils::rational` sits at node `+0x20`; `num` at `+0x18` and
//! `den` at `+0x1c` of the 0x20-byte key, both little-endian `i32` [观测].

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use serde_json::Value;

use crate::rat::Rat;
use crate::score::Score;
use crate::spacing::{linear_shares, shares, Grid};

/// Threshold the Python acceptance gate uses for "exact" (relative).
pub const EXACT_REL_ERR: f64 = 1e-4;

/// Which onset set the map keys are compared against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridSource {
    Union,
    StaffSlot(usize),
}

/// One beat of a dump instance: the key's onset rational and the stored float.
#[derive(Clone, Debug)]
pub struct DumpBeat {
    pub onset: Rat,
    pub share: f64,
}

/// One bar's comparison.
#[derive(Clone, Debug)]
pub struct BarDetail {
    pub mb: usize,
    pub time: String,
    pub content_mm: f64,
    /// `None` when the key count differs from the predicted onset count.
    pub max_rel_err: Option<f64>,
    pub mode: &'static str,
    pub err_sqrt: Option<f64>,
    pub err_linear: Option<f64>,
    pub beats: Vec<(Rat, Rat, f64, f64, f64, f64)>, // onset, gap, obs, pred, mm_obs, mm_pred
    /// The map's key count differs from the model's beat count.
    pub count_mismatch: Option<(usize, usize)>, // (pred, obs)
    /// Same count but different onsets (or an outright key-count difference).
    pub grid_mismatch: bool,
}

/// Totals for one dump, one grid source.
#[derive(Clone, Debug, Default)]
pub struct DumpScan {
    pub instances: usize,
    pub live: usize,
    pub grid_ok: usize,
    pub exact: usize,
    pub worst_rel_err: f64,
    pub bad: Vec<(usize, String)>,
    pub detail: Vec<BarDetail>,
}

/// Decode a `rational` key from its hex dump (`bytes.fromhex` on the Python side).
pub fn decode_key(hex: &str) -> Option<Rat> {
    let raw = hex_decode(hex)?;
    if raw.len() < 0x20 {
        return None;
    }
    let num = i32::from_le_bytes([raw[0x18], raw[0x19], raw[0x1a], raw[0x1b]]);
    let den = i32::from_le_bytes([raw[0x1c], raw[0x1d], raw[0x1e], raw[0x1f]]);
    if den <= 0 || num < 0 {
        return None;
    }
    Some(Rat::new(num as i64, den as i64))
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks(2) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push((hi * 16 + lo) as u8);
    }
    Some(out)
}

/// Load a dump document.
pub fn load_dump(path: &Path) -> Result<Value> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading dump {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parsing dump {}", path.display()))
}

/// One live instance: bar index, its key map, and the two anchor fields.
#[derive(Clone, Debug)]
pub struct LiveInstance {
    pub index: usize,
    pub content_right_mm: f64,
    pub first_beat_offset_mm: f64,
    pub beats: Vec<DumpBeat>,
}

/// The last (== live) instance per bar index, following the acceptance rules.
pub fn live_instances(doc: &Value, bar_count: usize) -> Vec<LiveInstance> {
    let Some(bars) = doc.get("bars").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut latest: BTreeMap<usize, LiveInstance> = BTreeMap::new();
    for b in bars {
        let has_set_index = b
            .get("src")
            .and_then(|s| s.get("setIndex"))
            .is_some();
        if !has_set_index {
            continue;
        }
        let Some(index) = b.get("index").and_then(Value::as_i64) else {
            continue;
        };
        if index < 0 || index as usize >= bar_count {
            continue;
        }
        let Some(beats) = b.get("beats").and_then(Value::as_array) else {
            continue;
        };
        let mut keys = Vec::with_capacity(beats.len());
        let mut ok = true;
        for r in beats {
            let key = r.get("key").and_then(Value::as_str).unwrap_or("");
            let Some(onset) = decode_key(key) else {
                ok = false;
                break;
            };
            let share = r
                .get("v")
                .and_then(Value::as_array)
                .and_then(|v| v.first())
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            keys.push(DumpBeat { onset, share });
        }
        if !ok || keys.is_empty() {
            continue;
        }
        keys.sort_by(|a, b| a.onset.cmp(&b.onset));
        latest.insert(
            index as usize,
            LiveInstance {
                index: index as usize,
                content_right_mm: b.get("f_8c").and_then(Value::as_f64).unwrap_or(0.0),
                first_beat_offset_mm: b.get("f_94").and_then(Value::as_f64).unwrap_or(0.0),
                beats: keys,
            },
        );
    }
    latest.into_values().collect()
}

fn max_rel_err(pred: &[Option<f64>], obs: &[f64]) -> Option<f64> {
    let mut worst: Option<f64> = None;
    for (p, o) in pred.iter().zip(obs.iter()) {
        let (Some(p), true) = (p, *o != 0.0) else {
            continue;
        };
        let e = (p - o).abs() / o;
        worst = Some(match worst {
            Some(w) if w >= e => w,
            _ => e,
        });
    }
    worst
}

/// Compare every live instance against the model's grid and shares.
pub fn scan(score: &Score, doc: &Value, source: GridSource, rp: f64) -> DumpScan {
    let grids: Vec<Grid> = match source {
        GridSource::Union => crate::spacing::grids_union(score),
        GridSource::StaffSlot(slot) => crate::spacing::grids_per_staff_slot(score, slot),
    };
    let instances = doc
        .get("bars")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter(|b| b.get("src").and_then(|s| s.get("setIndex")).is_some())
                .count()
        })
        .unwrap_or(0);
    let live = live_instances(doc, score.master_bar_count());
    let mut scan = DumpScan {
        instances,
        live: live.len(),
        ..DumpScan::default()
    };
    for inst in &live {
        let grid = match grids.get(inst.index) {
            Some(g) => g,
            None => continue,
        };
        let onsets: Vec<Rat> = inst.beats.iter().map(|b| b.onset).collect();
        if onsets != grid.onsets {
            scan.bad.push((inst.index, "grid".to_string()));
            let content_mm = inst.content_right_mm - inst.first_beat_offset_mm;
            scan.detail.push(BarDetail {
                mb: inst.index,
                time: score
                    .master_bars
                    .get(inst.index)
                    .and_then(|m| m.time.clone())
                    .unwrap_or_else(|| "4/4".to_string()),
                content_mm,
                max_rel_err: None,
                mode: "?",
                err_sqrt: None,
                err_linear: None,
                beats: Vec::new(),
                count_mismatch: if grid.onsets.len() == inst.beats.len() {
                    None
                } else {
                    Some((grid.onsets.len(), inst.beats.len()))
                },
                grid_mismatch: true,
            });
            continue;
        }
        scan.grid_ok += 1;
        let pred = shares(grid, rp);
        if pred.len() != inst.beats.len() {
            scan.bad.push((inst.index, "count".to_string()));
            let content_mm = inst.content_right_mm - inst.first_beat_offset_mm;
            scan.detail.push(BarDetail {
                mb: inst.index,
                time: score
                    .master_bars
                    .get(inst.index)
                    .and_then(|m| m.time.clone())
                    .unwrap_or_else(|| "4/4".to_string()),
                content_mm,
                max_rel_err: None,
                mode: "?",
                err_sqrt: None,
                err_linear: None,
                beats: Vec::new(),
                count_mismatch: Some((pred.len(), inst.beats.len())),
                grid_mismatch: false,
            });
            continue;
        }
        let obs: Vec<f64> = inst.beats.iter().map(|b| b.share).collect();
        if obs.iter().all(|v| *v == 0.0) {
            scan.bad.push((inst.index, "all-zero-values".to_string()));
            continue;
        }
        let content_mm = inst.content_right_mm - inst.first_beat_offset_mm;
        let mut worst = 0.0f64;
        let mut beats = Vec::with_capacity(pred.len());
        for (p, o) in pred.iter().zip(obs.iter()) {
            let sh = p.share.unwrap_or(0.0);
            if *o != 0.0 {
                worst = worst.max((sh - o).abs() / o);
            }
            beats.push((p.onset, p.gap, *o, sh, o * content_mm, sh * content_mm));
        }
        scan.worst_rel_err = scan.worst_rel_err.max(worst);
        if worst < EXACT_REL_ERR {
            scan.exact += 1;
        } else {
            scan.bad.push((inst.index, format!("{worst:.6}")));
        }
        // Which regime does this bar follow? (sqrt / linear / both / neither)
        let pred_sqrt: Vec<Option<f64>> = shares(grid, 0.5).iter().map(|b| b.share).collect();
        let pred_lin: Vec<Option<f64>> = linear_shares(grid).iter().map(|b| b.share).collect();
        let e_sqrt = max_rel_err(&pred_sqrt, &obs);
        let e_lin = max_rel_err(&pred_lin, &obs);
        let mode = match (e_sqrt, e_lin) {
            (Some(a), Some(b)) if a < EXACT_REL_ERR && b < EXACT_REL_ERR => "both",
            (Some(a), _) if a < EXACT_REL_ERR => "sqrt",
            (_, Some(b)) if b < EXACT_REL_ERR => "linear",
            (None, None) => "?",
            _ => "neither",
        };
        scan.detail.push(BarDetail {
            mb: inst.index,
            time: score
                .master_bars
                .get(inst.index)
                .and_then(|m| m.time.clone())
                .unwrap_or_else(|| "4/4".to_string()),
            content_mm,
            max_rel_err: Some(worst),
            mode,
            err_sqrt: e_sqrt,
            err_linear: e_lin,
            beats,
            count_mismatch: None,
            grid_mismatch: false,
        });
    }
    scan
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_decoding_matches_the_struct_layout() {
        // 32 bytes of padding, then num = 3 at +0x18 and den = 2 at +0x1c.
        let mut raw = vec![0u8; 0x20];
        raw[0x18..0x1c].copy_from_slice(&3i32.to_le_bytes());
        raw[0x1c..0x20].copy_from_slice(&2i32.to_le_bytes());
        let hex: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(decode_key(&hex), Some(Rat::new(3, 2)));
    }

    #[test]
    fn non_positive_denominators_are_rejected() {
        let mut raw = vec![0u8; 0x20];
        raw[0x18..0x1c].copy_from_slice(&1i32.to_le_bytes());
        let hex: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(decode_key(&hex), None);
        assert_eq!(decode_key("00"), None);
        assert_eq!(decode_key("zz"), None);
    }
}
