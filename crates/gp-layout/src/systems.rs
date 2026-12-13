//! System division: slot groups -> lines.
//!
//! Port of `LayoutHandler::groupLayouts` / `buildLayout` /
//! `defaultSystemBarsCount` (GPCore, decompiled in
//! `analysis/notes/format-layout-widths.md` 2/3) as re-implemented by
//! `analysis/tools/layout_predict.py`. The comparison against the file's own
//! `<SystemsLayout>` uses the same OK/MISS vocabulary and the same reason
//! classes as that script, so the two reports can be read side by side.
//!
//! Rules [反编译 + 观测]:
//!
//! * a group is 1 slot, except a **simile double group** (`<SimileMark>
//!   FirstOfDouble` at bar i) which covers bars i..i+2 and costs **2 slots**;
//! * a **multirest group** folds a run of all-rest bars into **1 slot**, only
//!   when the view's `multiRest` byte is set, and only until one of the 10 break
//!   conditions hits;
//! * packing: start a new line whenever the number of *groups* already placed is
//!   a multiple of `slotsPerLine` (groups, not slots — that is the quirk that
//!   makes a simile group able to overflow a line);
//! * `slotsPerLine` = the track's `SystemsDefautLayout` for a single-track view,
//!   the score's `ScoreSystemsDefaultLayout` for a multi-group (full score) view,
//!   and 4 when neither exists.

use crate::score::{Id, Score};

/// One layout group: bars `[first, first+span)`, costing `slots`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Group {
    pub first: usize,
    pub span: usize,
    pub slots: i64,
    /// `true` for a multirest folding group (span > 1, still 1 slot).
    pub folded: bool,
}

/// Ablation switches, mirroring `layout_predict.py --no-simile / --no-fold`.
#[derive(Clone, Copy, Debug)]
pub struct LayoutOptions {
    pub simile: bool,
    pub fold: bool,
}

impl Default for LayoutOptions {
    fn default() -> Self {
        LayoutOptions {
            simile: true,
            fold: true,
        }
    }
}

/// `view_of`: view N belongs to track N-1; returns `(multiRest, group count)`.
pub fn view_of(score: &Score, track: usize) -> (bool, usize) {
    for i in [track + 1, track] {
        if let Some(v) = score.part.view(i) {
            return (v.multi_rest, v.group_count());
        }
    }
    (false, 1)
}

/// `defaultSystemBarsCount`: bars per line for this track's view.
pub fn slots_per_line(score: &Score, track: usize) -> i64 {
    let (_multi_rest, groups) = view_of(score, track);
    let candidate = if groups > 1 {
        score.score_default_layout.clone()
    } else {
        score
            .tracks
            .get(track)
            .and_then(|t| t.systems_default.clone())
            .or_else(|| score.score_default_layout.clone())
    };
    if let Some(c) = candidate {
        if let Some(first) = c.split_whitespace().next() {
            if let Ok(n) = first.parse::<i64>() {
                if n > 0 {
                    return n;
                }
            }
        }
    }
    4
}

/// `isAMultiRestBar` (the parts that live on the bar).
pub fn is_multirest_bar(score: &Score, bar_id: Option<Id>) -> bool {
    match bar_id.and_then(|id| score.bars.get(&id)) {
        Some(bar) => bar.is_empty_or_rests(),
        None => false,
    }
}

/// `shouldBreakMultirestBefore`: the 10 break conditions, checked *before* bar `i`.
pub fn should_break_multirest_before(score: &Score, i: usize, track: usize) -> bool {
    if i == 0 || i >= score.master_bars.len() {
        return false;
    }
    let mb = &score.master_bars[i];
    let prev = &score.master_bars[i - 1];
    if mb.anacrusis || mb.section || mb.fermata || mb.repeat_start {
        return true;
    }
    if score.tempo_bars.contains(&i) {
        return true;
    }
    if mb.time != prev.time {
        return true;
    }
    if mb.key_text != prev.key_text {
        return true;
    }
    if mb.alternate != prev.alternate {
        return true;
    }
    if prev.repeat_end {
        return true;
    }
    let clef_at = |idx: usize| -> Option<String> {
        score
            .tbars
            .get(track)
            .and_then(|ids| ids.get(idx))
            .and_then(|id| id.and_then(|id| score.bars.get(&id)))
            .and_then(|bar| bar.clef.clone())
    };
    match (clef_at(i), clef_at(i - 1)) {
        (Some(a), Some(b)) if a != b => true,
        _ => false,
    }
}

/// `groupLayouts` for one track.
pub fn groups_of(score: &Score, track: usize, opts: LayoutOptions) -> Vec<Group> {
    let ids = match score.tbars.get(track) {
        Some(ids) => ids,
        None => return Vec::new(),
    };
    let n = ids.len();
    let (multi_rest, _) = view_of(score, track);
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < n {
        // 1) simile double group: <SimileMark>FirstOfDouble</SimileMark> at bar i
        let simile_here = ids[i]
            .and_then(|id| score.bars.get(&id))
            .and_then(|bar| bar.simile.as_deref())
            == Some("FirstOfDouble");
        if opts.simile && simile_here {
            let span = (n - i).min(2);
            out.push(Group {
                first: i,
                span,
                slots: 2,
                folded: false,
            });
            i += span;
            continue;
        }
        // 2) multirest group: fold the run of all-rest bars into one slot
        if opts.fold && multi_rest && is_multirest_bar(score, ids[i]) {
            let mut j = i + 1;
            while j < n
                && is_multirest_bar(score, ids[j])
                && !should_break_multirest_before(score, j, track)
            {
                j += 1;
            }
            out.push(Group {
                first: i,
                span: j - i,
                slots: 1,
                folded: true,
            });
            i = j;
            continue;
        }
        out.push(Group {
            first: i,
            span: 1,
            slots: 1,
            folded: false,
        });
        i += 1;
    }
    out
}

/// `buildLayout`'s packing loop: `counts` = bars per line (slots, not groups).
pub fn pack(groups: &[Group], per_line: i64) -> Vec<i64> {
    let per_line = if per_line > 0 { per_line } else { 4 };
    let mut counts = Vec::new();
    let mut cur = 0i64;
    let mut placed = 0i64;
    for g in groups {
        if placed > 0 && placed % per_line == 0 {
            counts.push(cur);
            cur = 0;
        }
        cur += g.slots;
        placed += 1;
    }
    if cur > 0 {
        counts.push(cur);
    }
    counts
}

/// One track's prediction and how it compares to the stored list.
#[derive(Clone, Debug)]
pub struct TrackLayout {
    pub track: usize,
    pub multirest: bool,
    pub folded: bool,
    pub groups: usize,
    pub slots: i64,
    pub simile_groups: usize,
    pub per_line: i64,
    pub predicted: Vec<i64>,
    pub actual: Option<Vec<i64>>,
    pub ok: bool,
    pub sum_ok: bool,
    /// Empty when the stored list could have come from `buildLayout`.
    pub why: String,
}

impl TrackLayout {
    pub fn hit(&self) -> &'static str {
        if self.ok {
            "OK"
        } else {
            "MISS"
        }
    }
}

/// `layout_predict.diagnose`: can the stored list possibly come from `buildLayout`?
fn diagnose(row: &TrackLayout, slots: i64) -> String {
    let Some(actual) = row.actual.as_ref() else {
        return "no <SystemsLayout>".to_string();
    };
    let per = row.per_line.max(1);
    let max_slots = per * if row.simile_groups > 0 { 2 } else { 1 };
    let over: Vec<i64> = actual.iter().copied().filter(|c| *c > max_slots).collect();
    if let Some(worst) = over.iter().max() {
        return format!(
            "存盘列表不可能来自 buildLayout：某系统 {worst} 个 slot > 每行 {per} 组上限 {max_slots}"
        );
    }
    let total: i64 = actual.iter().sum();
    if total > slots {
        return format!(
            "存盘 slot 数 {total} > 全是单小节组时的上限 {slots}（无 simile 组却多出 slot）"
        );
    }
    if row.ok {
        return String::new();
    }
    "边界与默认打包不同（换行被人为改过）".to_string()
}

/// Predict every track and compare with the score's own `<SystemsLayout>`.
pub fn predict(score: &Score, opts: LayoutOptions) -> Vec<TrackLayout> {
    let mut rows = Vec::new();
    for t in 0..score.track_count() {
        let groups = groups_of(score, t, opts);
        let per_line = slots_per_line(score, t);
        let (multi_rest, _) = view_of(score, t);
        let predicted = pack(&groups, per_line);
        let actual = score.systems_layout.get(t).cloned();
        let slots: i64 = groups.iter().map(|g| g.slots).sum();
        let mut row = TrackLayout {
            track: t,
            multirest: multi_rest,
            folded: opts.fold && multi_rest,
            groups: groups.len(),
            slots,
            simile_groups: groups.iter().filter(|g| g.slots == 2).count(),
            per_line,
            predicted,
            ok: false,
            sum_ok: false,
            actual,
            why: String::new(),
        };
        row.ok = row
            .actual
            .as_ref()
            .map(|a| a == &row.predicted)
            .unwrap_or(false);
        row.sum_ok = row
            .actual
            .as_ref()
            .map(|a| a.iter().sum::<i64>() == slots)
            .unwrap_or(false);
        row.why = diagnose(&row, slots);
        rows.push(row);
    }
    rows
}

/// Summary line for reports: track rows + how many hits.
#[derive(Clone, Debug, Default)]
pub struct LayoutSummary {
    pub tracks: usize,
    pub hits: usize,
    pub files_all_hit: bool,
}

pub fn summarise(rows: &[TrackLayout]) -> LayoutSummary {
    LayoutSummary {
        tracks: rows.len(),
        hits: rows.iter().filter(|r| r.ok).count(),
        files_all_hit: !rows.is_empty() && rows.iter().all(|r| r.ok),
    }
}
