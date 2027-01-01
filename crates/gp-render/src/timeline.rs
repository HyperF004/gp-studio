//! The clock: turn a laid-out page into a list of timed playhead stops.
//!
//! Guitar Pro stores *durations* (quarter notes) and a *tempo map*; it never
//! stores seconds. So playback is: `Δseconds = Δquarters × 60 / bpm`, where
//! `bpm` is the last `<Automation><Type>Tempo</Type>` at or before the bar.
//!
//! ## What this is and is not
//!
//! This is a **silent** transport: it produces the times at which the playhead
//! must be at a given x, which is all a follow-along practice view needs. It is
//! not an audio engine — no samples, no mixing and no audio device code.
//! Nothing here needs Guitar Pro at runtime.
//!
//! ## What is `[观测]` and what is `[推断]`
//!
//! * `[观测]` `<Value>` is the text `<bpm> <n>`; field 0 is the BPM. 400+ `.gp`
//!   files carry exactly 12 distinct values, all `<bpm> 2`.
//! * `[观测]` A bar without a Tempo automation keeps the previous tempo: every
//!   real score in the corpus has exactly one automation, at bar 0.
//! * `[观测]` **Repeats are unrolled into performed time.** GP8's own MIDI export
//!   is the performed timeline, not a jump table: a 2-bar `count="2"` section
//!   yields 4 note-ons at ticks 0/1920/3840/5760, `count="3"` six of them, and
//!   `count="0"` is byte-identical to `count="2"`. Alternate endings carry their
//!   **pass number** (1-based) and a bar is played only on the passes listed
//!   there. See `analysis/notes/export-matrix.md` §1.3.
//! * `[推断]` Beats are played at their written duration with no swing and no
//!   fermata stretch. `Fermata` is still read but not applied.
//!
//! ## Why durations come from the model and x from the geometry
//!
//! `BarGeom.marks` is filled while drawing, so the x of each mark is the same
//! number the SVG used. Taking x from anywhere else would let the playhead
//! drift from the glyphs by exactly the amount a second implementation differs.
//!
//! A bar that is played three times is drawn **once**, so the unrolled order is
//! a list of `(master bar, pass)` instances that all point at the same geometry.
//! Timing is booked **per instance**, never per master bar: a bar inside a
//! repeat must not reuse the previous pass' seconds.

use std::collections::HashMap;

use anyhow::Result;

use crate::layout::Page;

/// Which track and voice the playhead follows.
///
/// `[观测]` the layout grid is the selected track's own staff (T-R1: 93/93 onsets
/// on `mbv-1` where the cross-track union only matched 75/93), so the clock and
/// the drawing have to agree on the slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Playback {
    /// 0-based track index.
    pub track: usize,
    /// 0-based voice index inside each bar.
    pub voice: usize,
}

impl Default for Playback {
    fn default() -> Self {
        Playback {
            track: 0,
            voice: 0,
        }
    }
}

impl Playback {
    /// Staff slot (index into `<MasterBar><Bars>`) this track draws from.
    pub fn slot(&self, score: &gp_layout::Score) -> usize {
        score.staff_slot_of_track(self.track)
    }
}

/// One performed bar: which master bar, and which pass of its repeat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayStep {
    pub mb: usize,
    /// 1-based pass number. Bars outside a repeat are always pass 1.
    pub pass: usize,
}

/// One stop of the playhead.
#[derive(Clone, Debug)]
pub struct Stop {
    pub t_sec: f64,
    pub dur_sec: f64,
    pub mb: usize,
    /// Index into the master bar's beat list of the selected voice.
    pub beat: usize,
    /// Which pass of the repeat this stop belongs to (1 outside a repeat).
    pub pass: usize,
    pub page: usize,
    pub system: usize,
    pub x_mm: f64,
    pub x_end_mm: f64,
    /// TAB: put the playhead at the slot midpoint (the digit is centred).
    pub center: bool,
    /// Vertical span of the staff this stop belongs to, mm: the playhead is
    /// drawn as a line from `y_top_mm` to `y_bottom_mm`.
    pub y_top_mm: f64,
    pub y_bottom_mm: f64,
    pub rest: bool,
    /// Sounding MIDI pitches for this beat, low to high. Empty for a rest.
    /// Tie destinations are filtered out: the note was already attacked.
    pub pitches: Vec<i32>,
}

/// One **performed** bar as the metronome sees it: a length in seconds and a
/// beat count, with no reference to what is written inside.
///
/// This is one entry per instance, not per master bar: a repeated bar appears
/// once per pass, each with its own `start_sec`. That is the whole reason the
/// metronome keeps clicking through a repeat instead of falling silent.
#[derive(Clone, Debug, PartialEq)]
pub struct BarClock {
    pub swing:bool,
    /// Quarter-note positions and extra held time in quarter units.
    pub holds:Vec<(f64,f64)>,
    pub mb: usize,
    /// 1-based pass number (1 outside a repeat).
    pub pass: usize,
    /// Index into [Timeline::bars].
    pub instance: usize,
    /// Transport seconds at the bar's left edge.
    pub start_sec: f64,
    /// The bar's length in seconds (already through the tempo map).
    pub seconds: f64,
    /// The bar's length in quarter notes.
    pub quarters: f64,
    /// How many clicks this bar gets: `round(quarters / unit)`, at least 1.
    pub beats: usize,
    /// Quarter notes per beat — `4 / denominator` of the time signature, so a
    /// `6/8` bar is measured in eighths (`unit = 0.5`, six clicks) and a `3/4`
    /// bar in quarters (`unit = 1`, three clicks).
    pub unit: f64,
    /// The time signature as written (`4/4`), for the UI.
    pub time: Option<String>,
    pub bpm: f64,
}

/// A whole score's transport data.
#[derive(Clone, Debug)]
pub struct Timeline {
    /// `(master bar, bpm)`, document order, already applied.
    pub tempo: Vec<(usize, f64)>,
    /// Tempo in force at bar 0.
    pub bpm_base: f64,
    pub stops: Vec<Stop>,
    /// One entry per **performed** bar: length, beat count and start time. The
    /// metronome is derived from this, not from [Timeline::stops].
    pub bars: Vec<BarClock>,
    /// The performed order: master bars with repeats expanded.
    pub order: Vec<PlayStep>,
    /// How many master bars the file stores (for the "32 → 36" readout).
    pub master_bars: usize,
    /// Which track / voice this clock follows.
    pub playback: Playback,
    pub total_sec: f64,
    /// What this clock does *not* do yet; printed by the UI so nobody mistakes
    /// a silent transport for a sequencer.
    pub notes: Vec<String>,
}

impl BarClock {
    pub fn offset(&self,q:f64)->f64{
        let q=q.max(0.).min(self.quarters);
        let phase=q.fract();
        let swing=if self.swing && q.floor()+1.<=self.quarters+1e-8 {phase.min(1.-phase)/3.}else{0.};
        let extra:f64=self.holds.iter().filter(|(at,_)|q>*at+1e-8).map(|(_,extra)|extra).sum();
        quarters_to_sec(q+swing+extra,self.bpm)
    }
}
impl Timeline {
    pub fn duration_sec(&self) -> f64 {
        self.total_sec
    }

    /// Tempo in force at a master bar.
    pub fn bpm_at(&self, mb: usize) -> f64 {
        let mut bpm = self.bpm_base;
        for (bar, value) in &self.tempo {
            if *bar <= mb {
                bpm = *value;
            } else {
                break;
            }
        }
        bpm
    }

    /// Did repeats change anything?
    pub fn is_unrolled(&self) -> bool {
        self.order.len() != self.master_bars
    }

    /// The stop that is current at `t`, as an index (`0` when `t` is negative).
    pub fn index_at(&self, t: f64) -> usize {
        match self.stops.binary_search_by(|s| {
            s.t_sec
                .partial_cmp(&t)
                .unwrap_or(std::cmp::Ordering::Equal)
        }) {
            Ok(mut i) => {
                // Several stops can share a timestamp (a chord split over
                // voices); take the last one that starts there.
                while i + 1 < self.stops.len() && self.stops[i + 1].t_sec <= t + f64::EPSILON {
                    i += 1;
                }
                i
            }
            Err(0) => 0,
            Err(i) => i - 1,
        }
    }

    /// The metronome grid: `(transport seconds, kind)` with `kind` in
    /// `accent | beat | sub`.
    ///
    /// **A metronome keeps time; it does not follow the notes.** The list is
    /// derived from each bar's *length* and time signature — one click per
    /// declared beat, whether or not anything is written there — and never from
    /// [Timeline::stops]. The difference is not academic: 六花救场solo has 246
    /// note events over 32 bars of 4/4, so a note-driven click track would tick
    /// 246 irregular times instead of 128 even ones.
    ///
    /// `subdiv` is clicks per beat (1 = plain beats, 2 = eighths, 3 = triplets,
    /// 4 = sixteenths). Subdivisions follow the same clock as the notes.
    pub fn clicks(&self, subdiv: u32) -> Vec<(f64, &'static str)> {
        let div = subdiv.max(1);
        let mut out = Vec::new();
        for bar in &self.bars {
            let span = bar.seconds;
            if !(span > 0.0) {
                continue;
            }
            let n = bar.beats as u32 * div;
            for i in 0..n {
                let kind = if i == 0 {
                    "accent"
                } else if i % div == 0 {
                    "beat"
                } else {
                    "sub"
                };
                out.push((bar.start_sec + bar.offset(bar.quarters*i as f64/n as f64), kind));
            }
        }
        // A tempo-less or empty score still has to answer, and callers sort by
        // time anyway, so leave the order as the bars produced it.
        out
    }

    /// Bars that carry a click grid (i.e. have a non-zero length).
    pub fn bars_with_beats(&self) -> usize {
        self.bars.iter().filter(|b| b.seconds > 0.0).count()
    }

    /// Total beats, rests included. Handy for the UI's "12 / 246" readout.
    pub fn beat_count(&self) -> usize {
        self.stops.len()
    }
}

/// Build the transport for one laid-out page set, following track 0 voice 0.
///
/// `pages` must be in page order; the clock is continuous across pages.
pub fn build(layout_score: &gp_layout::Score, pages: &[Page]) -> Result<Timeline> {
    build_with(layout_score, pages, Playback::default())
}

/// Build the transport for the given track and voice.
///
/// Two things are computed here and they are deliberately independent:
///
/// * `bars` — how long each **performed** bar takes. This is musical truth: an
///   empty bar still costs a bar of time, so it comes from the bar's *grid
///   length* (quarters), not from the notes drawn in it.
/// * `stops` — where the playhead is inside those bars, taken straight from the
///   rendered geometry so the line lands on the glyphs.
pub fn build_with(
    layout_score: &gp_layout::Score,
    pages: &[Page],
    playback: Playback,
) -> Result<Timeline> {
    let bpm_base = layout_score
        .tempo
        .iter()
        .filter(|(bar, _)| *bar == 0)
        .map(|(_, bpm)| *bpm)
        .next()
        .or_else(|| layout_score.tempo.first().map(|(_, bpm)| *bpm))
        .unwrap_or(120.0);

    let mut tempo: Vec<(usize, f64)> = layout_score.tempo.clone();
    tempo.sort_by_key(|(bar, _)| *bar);

    // ---- 0. the performed order: repeats and alternate endings unfolded ----
    let order = play_order(layout_score);

    // ---- 1. the bar clock: length from the grid, not from the notes --------
    // All tracks share one musical clock. A picked track/voice can omit or
    // shorten its last grid entry, so take the longest grid across every staff
    // slot for each master bar; the performed second count then stays identical
    // whichever track the user is currently looking at.
    let mut bar_quarters: Vec<gp_layout::Rat> = gp_layout::spacing::grids_per_staff_slot(
        layout_score,
        playback.slot(layout_score),
    )
    .iter()
    .map(|g| g.end)
    .collect();
    let slot_count = layout_score.master_bars.iter().map(|mb| mb.bar_ids.len()).max().unwrap_or(0);
    for slot in 0..slot_count {
        let grids = gp_layout::spacing::grids_per_staff_slot(layout_score, slot);
        for (i, grid) in grids.iter().enumerate() {
            if let Some(q) = bar_quarters.get_mut(i) {
                if grid.end > *q { *q = grid.end; }
            }
        }
    }
    let mut bars: Vec<BarClock> = Vec::with_capacity(order.len());
    let mut clock = 0.0f64;
    for (instance, step) in order.iter().enumerate() {
        let mb = step.mb;
        let bpm = bpm_at(&tempo, bpm_base, mb);
        let info = layout_score.master_bars.get(mb);
        let time = info.and_then(|i| i.time.clone());
        let unit = unit_quarters(time.as_deref());
        let mut quarters = bar_quarters.get(mb).map(|q| q.to_f64()).unwrap_or(0.0);
        if !(quarters > 0.0) {
            // No beat grid (a bar with nothing in it, or a folded multirest):
            // fall back to the time signature, defaulting to 4/4.
            quarters = time_signature(time.as_deref())
                .map(|(num, unit)| num as f64 * unit)
                .unwrap_or(4.0);
        }
        let beats = ((quarters / unit).round() as usize).max(1);
        let holds:Vec<_>=info.into_iter().flat_map(|m|&m.holds).filter_map(|(q,len)|{
            let at=q.to_f64();
            let amount=len.trim().parse::<f64>().ok()?;
            if !(at>=0. && at<quarters && amount.is_finite()){return None}
            Some((at,(amount-1.).clamp(0.1,4.)*unit.min(quarters-at)))
        }).collect();
        let seconds = quarters_to_sec(quarters+holds.iter().map(|x|x.1).sum::<f64>(), bpm);
        bars.push(BarClock {
            swing:info.is_some_and(|m|m.swing_eighths),holds,
            mb,
            pass: step.pass,
            instance,
            start_sec: clock,
            seconds,
            quarters,
            beats,
            unit,
            time,
            bpm,
        });
        clock += seconds;
    }

    // ---- 2. the playhead stops, from the drawn geometry --------------------
    // A bar inside a repeat is drawn once and performed N times, so the geometry
    // is indexed by master bar and the loop runs over the performed order. This
    // is also why nothing may be keyed on "the last master bar I saw": the same
    // bar legitimately comes back with a different timestamp.
    let mut drawn: Vec<Option<DrawnBar>> = vec![None; layout_score.master_bar_count()];
    for page in pages {
        for system in &page.systems {
            let y_top = system.lines_mm.first().copied().unwrap_or(system.top_mm);
            let y_bottom = system.lines_mm.last().copied().unwrap_or(system.top_mm);
            for bar in &system.bars {
                if let Some(slot) = drawn.get_mut(bar.mb) {
                    *slot = Some(DrawnBar {
                        page: system.page,
                        system: system.index,
                        y_top,
                        y_bottom,
                        bar,
                    });
                }
            }
        }
    }

    // Pitches keyed by (master bar, beat). A repeated bar reuses the same
    // geometry, and therefore the same notes, on every pass.
    let mut pitches: HashMap<(usize, usize), Vec<i32>> = HashMap::new();
    for page in pages {
        for system in &page.systems {
            for n in &system.notes {
                if n.is_rest || n.tie_destination { continue; }
                if let Some(midi) = n.midi {
                    pitches.entry((n.mb, n.beat)).or_default().push(midi);
                }
            }
        }
    }
    for v in pitches.values_mut() {
        v.sort_unstable();
        v.dedup();
    }

    let mut stops: Vec<Stop> = Vec::new();
    for bar_clock in &bars {
        let Some(drawn) = drawn.get(bar_clock.mb).and_then(|d| *d) else {
            continue;
        };
        let bar = drawn.bar;
        if bar.marks.is_empty() {
            // An empty bar must still move the playhead: one rest stop across
            // the whole bar, anchored at the bar's left edge.
            stops.push(Stop {
                t_sec: bar_clock.start_sec,
                dur_sec: bar_clock.seconds,
                mb: bar.mb,
                beat: 0,
                pass: bar_clock.pass,
                page: drawn.page,
                system: drawn.system,
                x_mm: bar.x_mm + bar.header_mm,
                x_end_mm: bar.x_mm + bar.width_mm,
                center: false,
                y_top_mm: drawn.y_top,
                y_bottom_mm: drawn.y_bottom,
                rest: true,
                pitches: Vec::new(),
            });
            continue;
        }
        for mark in &bar.marks {
            stops.push(Stop {
                t_sec: bar_clock.start_sec + bar_clock.offset(mark.onset.to_f64()),
                dur_sec: bar_clock.offset(mark.onset.to_f64()+mark.duration.to_f64())-bar_clock.offset(mark.onset.to_f64()),
                mb: bar.mb,
                beat: mark.beat,
                pass: bar_clock.pass,
                page: drawn.page,
                system: drawn.system,
                x_mm: mark.x_mm,
                x_end_mm: mark.x_end_mm,
                center: mark.centered,
                y_top_mm: drawn.y_top,
                y_bottom_mm: drawn.y_bottom,
                rest: mark.rest,
                pitches: pitches.get(&(bar.mb, mark.beat)).cloned().unwrap_or_default(),
            });
        }
    }

    // Stops must be sorted for `index_at`; bars are visited in performed order,
    // which is time order, but a multi-page layout can interleave systems.
    stops.sort_by(|a, b| {
        a.t_sec
            .partial_cmp(&b.t_sec)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let master_bars = layout_score.master_bar_count();
    let mut notes = Vec::new();
    if order.len() != master_bars {
        notes.push(format!(
            "这份谱有反复/交替结尾；已按演奏序展开：{master_bars} 个小节 → 播 {} 个（每一遍单独计时）",
            order.len()
        ));
    }
    if layout_score.master_bars.iter().any(|mb| mb.fermata) {
        notes.push("这份谱有延长记号；播放按原速，未做延长（Fermata 未展开）".to_string());
    }
    notes.push(
        "节拍器是按拍号匀速响的等时拍，不跟随音符位置；拍点以四分音符为速度单位".to_string(),
    );

    Ok(Timeline {
        tempo,
        bpm_base,
        stops,
        bars,
        order,
        master_bars,
        playback,
        total_sec: clock,
        notes,
    })
}

/// A drawn bar, kept by reference so a repeated bar reuses one geometry.
#[derive(Clone, Copy)]
struct DrawnBar<'a> {
    page: usize,
    system: usize,
    y_top: f64,
    y_bottom: f64,
    bar: &'a crate::layout::BarGeom,
}

// ---------------------------------------------------------------------------
// Repeats: the performed order
// ---------------------------------------------------------------------------

/// Master-bar order with `<Repeat>` / `<AlternateEndings>` expanded into the order
/// the music is actually played in.
///
/// The rules are `[观测]` from GP8's own MIDI export
/// (`analysis/notes/export-matrix.md` §1.3, four purpose-built scores whose
/// exports are pinned by `out/midi/check_midi.py`):
///
/// 1. `count` on `<Repeat>` is the **total number of passes** (2 → 4 note-ons
///    from a 2-bar section, 3 → 6); `count="0"` behaves as `count="2"` and is
///    byte-identical in the export.
/// 2. `<AlternateEndings>` holds the pass numbers a bar belongs to (1-based). A
///    bar without it plays on every pass.
/// 3. The section ends at the `<Repeat end="true">` bar, **extended** over the
///    following bars that carry `<AlternateEndings>` — that run is the ending
///    group (bar 3 of `fresh-repeat_b` is `alt=2` *after* the repeat end).
///
/// Nesting is handled by recursion; GP8's editor produces flat repeats, so the
/// recursive case is exercised by unit tests only.
pub fn play_order(score: &gp_layout::Score) -> Vec<PlayStep> {
    let mbs = &score.master_bars;
    let mut out = Vec::with_capacity(mbs.len());
    emit_range(mbs, 0, mbs.len(), &mut out);
    if mbs.iter().any(|m|m.jump.is_some()){
        let mut performed=Vec::new();
        let mut taken=std::collections::HashSet::new();
        let mut pc=0;
        let mut ending=None;
        while let Some(step)=out.get(pc){
            let m=&mbs[step.mb];
            performed.push(step.clone());
            pc+=1;
            if ending==Some("Fine") && m.targets.iter().any(|s|s=="Fine"){break}
            let Some(jump)=m.jump.as_deref() else{continue};
            if jump=="DaCoda" && ending!=Some("Coda"){continue}
            if !taken.insert(step.mb){continue}
            let target=match jump{
                "DaCoda"=>out.iter().position(|s|mbs[s.mb].targets.iter().any(|t|t=="Coda")),
                s if s.starts_with("DaCapo")=>Some(0),
                s if s.starts_with("DalSegno")=>out.iter().position(|s|mbs[s.mb].targets.iter().any(|t|t=="Segno")),
                _=>None
            };
            if let Some(to)=target{
                ending=if jump.ends_with("AlFine"){Some("Fine")}else if jump.ends_with("AlCoda"){Some("Coda")}else{None};
                pc=to;
            }
            if performed.len()>out.len().saturating_mul(8){break}
        }
        return performed
    }
    out
}

fn emit_range(mbs: &[gp_layout::MasterBarInfo], lo: usize, hi: usize, out: &mut Vec<PlayStep>) {
    let mut i = lo;
    while i < hi {
        let start = i;
        let end = if mbs[start].repeat_start {
            matching_end(mbs, start, hi)
        } else {
            None
        };
        let Some(end) = end else {
            // No repeat, or a dangling `<Repeat start>` with no end: play once.
            out.push(PlayStep {
                mb: start,
                pass: 1,
            });
            i += 1;
            continue;
        };
        let passes = passes_of(&mbs[start], &mbs[end]);
        let group_end = ending_group(mbs, end, hi);
        for p in 1..=passes {
            emit_pass(mbs, start, group_end, p, out);
        }
        i = group_end + 1;
    }
}

/// One pass over `[from, to]`, skipping bars whose alternate endings do not
/// list `p` and expanding a nested repeat in place.
fn emit_pass(
    mbs: &[gp_layout::MasterBarInfo],
    from: usize,
    to: usize,
    p: usize,
    out: &mut Vec<PlayStep>,
) {
    let hi = to + 1;
    let mut k = from;
    while k <= to {
        if k > from && mbs[k].repeat_start {
            // A nested section inside this pass: it runs its own passes.
            if let Some(end) = matching_end(mbs, k, hi) {
                let group_end = ending_group(mbs, end, hi);
                emit_range(mbs, k, group_end + 1, out);
                k = group_end + 1;
                continue;
            }
        }
        let alts = alternates(&mbs[k]);
        if alts.is_empty() || alts.iter().any(|a| *a == p as i64) {
            out.push(PlayStep { mb: k, pass: p });
        }
        k += 1;
    }
}

/// The `<Repeat end>` that closes the section opened at `start`, counting
/// nesting. Without the depth count an inner section's end would be mistaken for
/// the outer one's and the outer section would silently shrink to the inner bars.
fn matching_end(mbs: &[gp_layout::MasterBarInfo], start: usize, hi: usize) -> Option<usize> {
    if mbs[start].repeat_end { return Some(start); }
    let mut depth = 0usize;
    for k in start + 1..hi {
        if mbs[k].repeat_start {
            depth += 1;
        }
        if mbs[k].repeat_end {
            if depth == 0 {
                return Some(k);
            }
            depth -= 1;
        }
    }
    None
}

/// Last bar of the ending group that starts at the repeat-end bar: the following
/// run of bars carrying `<AlternateEndings>` belongs to the same section.
fn ending_group(mbs: &[gp_layout::MasterBarInfo], end: usize, hi: usize) -> usize {
    let mut e = end;
    while e + 1 < hi && !mbs[e + 1].repeat_start && !alternates(&mbs[e + 1]).is_empty() {
        e += 1;
    }
    e
}

/// Total passes of a repeat section. `count` is read from the end bar and falls
/// back to the start bar (6 corpus files write it on the start bar); 0, absent
/// or nonsense means GP8's default of 2 `[观测]`.
fn passes_of(start: &gp_layout::MasterBarInfo, end: &gp_layout::MasterBarInfo) -> usize {
    let raw = end
        .repeat_count
        .filter(|n| *n > 0)
        .or(start.repeat_count.filter(|n| *n > 0))
        .unwrap_or(2);
    raw.max(2) as usize
}

/// `<AlternateEndings>` text → pass numbers. Anything non-numeric is ignored.
fn alternates(mb: &gp_layout::MasterBarInfo) -> Vec<i64> {
    mb.alternate
        .as_deref()
        .map(|text| {
            text.split_whitespace()
                .filter_map(|t| t.parse::<i64>().ok())
                .collect()
        })
        .unwrap_or_default()
}

/// `4 / denominator`, i.e. how many quarter notes one beat of that time
/// signature lasts. Unknown or absent → a quarter note.
fn unit_quarters(time: Option<&str>) -> f64 {
    time_signature(time).map(|(_, unit)| unit).unwrap_or(1.0)
}

/// `6/8` → `(6, 0.5)`; `3/4` → `(3, 1.0)`; `2/2` → `(2, 2.0)`.
fn time_signature(time: Option<&str>) -> Option<(usize, f64)> {
    let (num, den) = time?.split_once('/')?;
    let num: usize = num.trim().parse().ok()?;
    let den: usize = den.trim().parse().ok()?;
    if num == 0 || den == 0 {
        return None;
    }
    Some((num, 4.0 / den as f64))
}

fn quarters_to_sec(quarters: f64, bpm: f64) -> f64 {
    if bpm <= 0.0 || !bpm.is_finite() {
        return 0.0;
    }
    quarters * 60.0 / bpm
}

fn bpm_at(tempo: &[(usize, f64)], base: f64, mb: usize) -> f64 {
    let mut bpm = base;
    for (bar, value) in tempo {
        if *bar <= mb {
            bpm = *value;
        } else {
            break;
        }
    }
    bpm
}
