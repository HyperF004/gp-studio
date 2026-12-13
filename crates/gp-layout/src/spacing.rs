//! Beat onset grids and the `gap^rp` share law.
//!
//! Mirrors `analysis/tools/beat_spacing.py`:
//!
//! * `load_score` — for every master bar, walk **every** live voice of **every**
//!   bar id in its `<Bars>` list, accumulate the beat durations into a position,
//!   collect the positions into a set, and take `end` = max(pos + duration).
//!   The onsets of a master bar are therefore the **union across staves**, not
//!   one track's set (the Python reference does the same;
//!   `analysis/tools/beat_spacing_accept.py`'s `per_track` is the *per-staff*
//!   variant, used only for the dump gate — see [grids_per_staff_slot]).
//! * `shares` — `share_i = gap_i^rp / sum_j gap_j^rp` with
//!   `gap_i = onset_{i+1} - onset_i` and `gap_last = end - onset_last` [观测]
//!   (rp = style key `Global/rhythmPower`, default 0.5 = sqrt).

use crate::rat::Rat;
use crate::score::Score;

/// One master bar's onset grid.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Grid {
    pub onsets: Vec<Rat>,
    pub end: Rat,
}

impl Grid {
    pub fn len(&self) -> usize {
        self.onsets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.onsets.is_empty()
    }
}

/// One beat: where it starts, how long it lasts, and its share of the content.
#[derive(Clone, Debug)]
pub struct BeatSlot {
    pub onset: Rat,
    pub gap: Rat,
    /// `None` only when every gap is zero (degenerate bar).
    pub share: Option<f64>,
}

fn grid_from_bar_ids(score: &Score, bar_ids: impl IntoIterator<Item = crate::score::Id>) -> Grid {
    let mut seen = std::collections::BTreeSet::new();
    let mut end = Rat::ZERO;
    for bid in bar_ids {
        let Some(bar) = score.bars.get(&bid) else {
            continue;
        };
        for vid in bar.voices.iter().filter(|v| **v >= 0) {
            let Some(beat_ids) = score.voices.get(vid) else {
                continue;
            };
            let mut pos = Rat::ZERO;
            for btid in beat_ids.iter().filter(|b| **b >= 0) {
                let val = score.beat_values.get(btid).copied().unwrap_or(Rat::ZERO);
                seen.insert(pos);
                if pos.add(val) > end {
                    end = pos.add(val);
                }
                pos = pos.add(val);
            }
        }
    }
    Grid {
        onsets: seen.into_iter().collect(),
        end,
    }
}

/// Onsets per master bar, **union across all staves/tracks** (Python's
/// `load_score`).
pub fn grids_union(score: &Score) -> Vec<Grid> {
    score
        .master_bars
        .iter()
        .map(|mb| grid_from_bar_ids(score, mb.bar_ids.iter().copied()))
        .collect()
}

/// Onsets per master bar for **one staff slot** (Python's
/// `beat_spacing_accept.per_track`, which indexes `<Bars>` and whose slot 0 is
/// track 0's staff). Slot `s` is the `s`-th id of the master bar's `<Bars>` list.
pub fn grids_per_staff_slot(score: &Score, slot: usize) -> Vec<Grid> {
    score
        .master_bars
        .iter()
        .map(|mb| match mb.bar_ids.get(slot) {
            Some(id) => grid_from_bar_ids(score, std::iter::once(*id)),
            None => Grid::default(),
        })
        .collect()
}

/// `share_i = gap_i^rp / sum gap_j^rp`.
pub fn shares(grid: &Grid, rp: f64) -> Vec<BeatSlot> {
    if grid.onsets.is_empty() {
        return Vec::new();
    }
    let n = grid.onsets.len();
    let mut gaps = Vec::with_capacity(n);
    for (i, p) in grid.onsets.iter().enumerate() {
        let next = grid.onsets.get(i + 1).copied().unwrap_or(grid.end);
        let g = next.sub(*p);
        gaps.push(if g <= Rat::ZERO { Rat::ZERO } else { g });
    }
    let weights: Vec<f64> = gaps.iter().map(|g| g.powf(rp)).collect();
    let total: f64 = weights.iter().sum();
    grid.onsets
        .iter()
        .enumerate()
        .map(|(i, p)| BeatSlot {
            onset: *p,
            gap: gaps[i],
            share: if total > 0.0 {
                Some(weights[i] / total)
            } else {
                None
            },
        })
        .collect()
}

/// Duration-proportional shares — the second regime the corpus shows for
/// toolkit-generated scores (`format-beat-spacing.md` 3.5). Only used to label
/// a bar as `sqrt` / `linear` / `neither`; it is never a prediction.
pub fn linear_shares(grid: &Grid) -> Vec<BeatSlot> {
    if grid.onsets.is_empty() {
        return Vec::new();
    }
    let n = grid.onsets.len();
    let mut gaps = Vec::with_capacity(n);
    for (i, p) in grid.onsets.iter().enumerate() {
        let next = grid.onsets.get(i + 1).copied().unwrap_or(grid.end);
        let g = next.sub(*p);
        gaps.push(if g <= Rat::ZERO { Rat::ZERO } else { g });
    }
    let total: f64 = gaps.iter().map(|g| g.to_f64()).sum();
    grid.onsets
        .iter()
        .enumerate()
        .map(|(i, p)| BeatSlot {
            onset: *p,
            gap: gaps[i],
            share: if total > 0.0 {
                Some(gaps[i].to_f64() / total)
            } else {
                None
            },
        })
        .collect()
}

/// Un-normalised ~sum_j sqrt(gap_j)~ for a bar: the "justify the system by beat
/// weight" hypothesis uses it as the bar's weight (that hypothesis was refuted
/// in `format-beat-spacing.md` 6.5 — it is measured here, not assumed).
pub fn sqrt_weight(grid: &Grid) -> f64 {
    if grid.onsets.is_empty() {
        return 0.0;
    }
    let n = grid.onsets.len();
    let mut total = 0.0;
    for (i, p) in grid.onsets.iter().enumerate() {
        let next = grid.onsets.get(i + 1).copied().unwrap_or(grid.end);
        let g = next.sub(*p);
        if g > Rat::ZERO {
            total += g.powf(0.5);
        }
    }
    let _ = n;
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(onsets: &[(&str, &str)]) -> Grid {
        Grid {
            onsets: onsets.iter().map(|(o, _)| Rat::parse(o).unwrap()).collect(),
            end: Rat::parse(onsets.last().unwrap().1).unwrap(),
        }
    }

    #[test]
    fn sqrt_law_on_eight_eighths() {
        // 8 eighth notes: every gap is 1/2 => equal shares of 1/8.
        let g = grid(&[("0", "1/2"), ("1/2", "1/2"), ("1", "1/2"), ("3/2", "1/2"),
                       ("2", "1/2"), ("5/2", "1/2"), ("3", "1/2"), ("7/2", "4")]);
        let s = shares(&g, 0.5);
        assert_eq!(s.len(), 8);
        for b in &s {
            assert!((b.share.unwrap() - 0.125).abs() < 1e-12);
        }
    }

    #[test]
    fn eighth_to_sixteenth_is_sqrt_two_not_two() {
        // gaps 1/2, 1/4 with the last beat closing the bar on 3/4.
        let g = grid(&[("0", "1/2"), ("1/2", "3/4")]);
        let s = shares(&g, 0.5);
        let ratio = s[0].share.unwrap() / s[1].share.unwrap();
        assert!((ratio - 2f64.sqrt()).abs() < 1e-12, "ratio {ratio}");
        // ... and with rp = 1 the ratio really is 2.
        let s1 = shares(&g, 1.0);
        let ratio1 = s1[0].share.unwrap() / s1[1].share.unwrap();
        assert!((ratio1 - 2.0).abs() < 1e-12);
    }

    #[test]
    fn dotted_eighth_beats_sixteenth_by_sqrt_three() {
        let g = grid(&[("0", "3/4"), ("3/4", "1")]);
        let s = shares(&g, 0.5);
        let ratio = s[0].share.unwrap() / s[1].share.unwrap();
        assert!((ratio - 3f64.sqrt()).abs() < 1e-12, "ratio {ratio}");
    }

    #[test]
    fn empty_grid_has_no_shares() {
        let g = Grid::default();
        assert!(shares(&g, 0.5).is_empty());
        assert_eq!(sqrt_weight(&g), 0.0);
    }

    #[test]
    fn zero_gaps_degenerate_bar_reports_none() {
        // Two beats at the same onset with no length: every gap is 0.
        let g = Grid {
            onsets: vec![Rat::ZERO, Rat::ZERO],
            end: Rat::ZERO,
        };
        let s = shares(&g, 0.5);
        assert_eq!(s.len(), 2);
        assert!(s.iter().all(|b| b.share.is_none()));
    }
}
