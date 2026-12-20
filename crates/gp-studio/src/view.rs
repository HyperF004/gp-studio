//! Responsive screen engraving for GP Studio.
//!
//! Guitar Pro does not magnify one fixed page bitmap. It keeps the score at
//! readable glyph size, reflows measures to the available width, and lets the
//! zoom percentage decide how many bars fit on a row. This module does the
//! same: a pure layout planner turns the score's rhythm density into line
//! breaks, then a background worker engraves each measure row as vector SVG
//! and rasterises it at the exact physical pixel width of the window.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result};
use gp_layout::PageStyle;
use gp_render::model::ScoreModel;
use gp_render::timeline::{Playback, Timeline};
use gp_render::{render_page, svg, RenderOptions, StaffChoice};

use crate::score::StaffView;

/// Logical pixels per paper millimetre at 100 %. 100 % is the natural reading
/// size; zooming in keeps glyphs larger and consequently fits fewer bars per
/// row, always using the full stage width.
pub const BASE_PX_PER_MM: f32 = 4.2;
pub const ZOOM_MIN: f32 = 0.5;
pub const ZOOM_MAX: f32 = 4.0;
pub const STAGE_SIDE_PAD: f32 = 24.0;
pub const TRACK_GUTTER_W: f32 = 86.0;

/// Left paper margin of the responsive score; the system-start barline begins here.
pub const MARGIN_X_MM: f64 = 7.0;
const STRIP_TOP_MM: f64 = 9.6;
const TAB_SPACE_MM: f64 = 2.25;
const TAB_LINES: usize = 6;
const STRIP_BOTTOM_MM: f64 = 10.6;
/// Top line to bottom line plus the annotation lane above and rhythm lane below.
pub const STRIP_HEIGHT_MM: f64 = STRIP_TOP_MM + TAB_SPACE_MM * (TAB_LINES as f64 - 1.0) + STRIP_BOTTOM_MM;
/// Five-line notation reserves room for a piano grand staff (treble + bass).
/// One-staff instruments simply leave the lower lane white, so every row in a
/// notation view has one common height for overlays and multi-track stacking.
pub const GRAND_NOTATION_HEIGHT_MM: f64 = STRIP_HEIGHT_MM + gp_render::GRAND_STAFF_SHIFT_MM;

/// Natural millimetres of content per sqrt-of-duration weight. Dense bars get
/// more room, empty bars compact, and changing the zoom changes line breaks.
const NATURAL_MM_PER_WEIGHT: f64 = 6.5;
const BAR_FIXED_MM: f64 = 4.625;
const SYSTEM_HEADER_MM: f64 = 4.041;
const FIRST_SYSTEM_EXTRA_MM: f64 = 3.325;
const INTEGER_ZOOM_SCALE: f32 = 1000.0;
pub const RENDER_DEBOUNCE: Duration = Duration::from_millis(70);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewKey {
    pub width_px: u32,
    pub zoom_milli: i32,
    pub staff: u8,
    pub voice: usize,
    /// `Some(track)` reflows the single-track view around that part's rhythm;
    /// `None` is the shared, dense-aligned multi-track layout.
    pub focus: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct LayoutPlan {
    pub key: ViewKey,
    /// Logical width of the white paper; equals `width_px / dpr`.
    pub paper_width_pt: f32,
    /// Physical width of every engraved row in pixels.
    pub width_px: u32,
    pub total_width_mm: f64,
    pub height_mm: f64,
    pub slices: Vec<(usize, usize)>,
    /// Shared sqrt-of-duration weights used to justify every staff alike.
    pub weights: Vec<f64>,
}

pub fn staff_index(staff: StaffView) -> u8 {
    match staff { StaffView::Auto => 0, StaffView::Tab => 1, StaffView::Notation => 2 }
}

fn time_quarters(time: Option<&str>) -> f64 {
    let Some((num, den)) = time.and_then(|t| t.split_once('/')) else { return 4.0; };
    let (Ok(num), Ok(den)) = (num.trim().parse::<f64>(), den.trim().parse::<f64>()) else { return 4.0; };
    if num > 0.0 && den > 0.0 { num * 4.0 / den } else { 4.0 }
}

/// Per-master-bar rhythm weight shared by every staff in a simultaneous view.
/// A bar's contribution is sum(sqrt(performed beat duration)) in quarter
/// notes, exactly the share law used by the engraving inside each bar. Taking
/// the maximum across tracks keeps bar lines aligned in multi-track mode;
/// dense tracks therefore control the line break for the whole system.
pub fn rhythm_weights(score: &gp_layout::Score, model: &ScoreModel, voice: usize, focus: Option<usize>) -> Vec<f64> {
    let n = score.master_bar_count();
    let slot_count = model.master_bars.first().map(|m| m.bar_ids.len()).unwrap_or_else(|| score.track_count().max(model.tracks.len()));
    let mut out = Vec::with_capacity(n);
    for mb in 0..n {
        let mut best = 0.0f64;
        // A grand-staff piano owns both physical slots: its row must be wide
        // enough for the busier hand, otherwise one hand would look squeezed.
        let focus_slots: Option<Vec<usize>> = focus.map(|ti| gp_render::staff_slots_of_track(score, ti));
        // Iterate the raw <MasterBar><Bars> slots (a grand-staff piano owns two
        // slots, so slot ids are not simply track indices).
        for slot in 0..slot_count {
            if let Some(only) = &focus_slots {
                if !only.contains(&slot) { continue; }
            }
            if let Some(bar) = model.bar_of(mb, slot) {
                if let Some(beats) = bar.voices.get(voice) {
                    let weight: f64 = beats.iter().filter(|b| b.duration.to_f64() > 1e-9).map(|b| b.duration.to_f64().sqrt()).sum();
                    if weight > best { best = weight; }
                }
            }
        }
        if best <= 1e-9 {
            let quarters = model.master_bars.get(mb).map(|m| time_quarters(m.time.as_deref())).unwrap_or(4.0);
            best = quarters.max(0.0).sqrt();
        }
        out.push(best);
    }
    out
}

/// Plan line breaks for a paper width, zoom and voice. This function does no
/// I/O and is deterministic, which makes the reflow rules unit-testable.
pub fn plan_layout(
    score: &gp_layout::Score,
    model: &ScoreModel,
    voice: usize,
    staff: StaffView,
    raw_paper_width_pt: f32,
    zoom: f32,
    dpr: f32,
    focus: Option<usize>,
) -> LayoutPlan {
    let dpr = if dpr.is_finite() { dpr.clamp(0.5, 6.0) } else { 1.0 };
    let zoom = if zoom.is_finite() { zoom.clamp(ZOOM_MIN, ZOOM_MAX) } else { 1.0 };
    let zoom_milli = (zoom * INTEGER_ZOOM_SCALE).round() as i32;
    let zoom = zoom_milli as f32 / INTEGER_ZOOM_SCALE;
    let raw = if raw_paper_width_pt.is_finite() { raw_paper_width_pt.max(260.0) } else { 900.0 };
    let width_px = ((raw * dpr).round() as u32).max(260);
    let paper_width_pt = width_px as f32 / dpr;
    // Logical px per mm scales with zoom; dividing the viewport width by it
    // gives the physical paper width in millimetres at this zoom.
    let total_width_mm = (paper_width_pt / (BASE_PX_PER_MM * zoom)) as f64;
    let body_mm = (total_width_mm - MARGIN_X_MM * 2.0).max(40.0);
    let weights = rhythm_weights(score, model, voice, focus);
    let mut slices = Vec::new();
    let mut start = 0usize;
    let mut used = 0.0f64;
    let mut count = 0usize;
    for (mb, weight) in weights.iter().enumerate() {
        let mut natural = BAR_FIXED_MM + NATURAL_MM_PER_WEIGHT * weight;
        if count == 0 {
            natural += SYSTEM_HEADER_MM;
            if mb == 0 { natural += FIRST_SYSTEM_EXTRA_MM; }
        }
        if count > 0 && used + natural > body_mm + 1e-6 {
            slices.push((start, count));
            start = mb;
            count = 1;
            used = BAR_FIXED_MM + SYSTEM_HEADER_MM + if mb == 0 { FIRST_SYSTEM_EXTRA_MM } else { 0.0 } + NATURAL_MM_PER_WEIGHT * weight;
        } else {
            if count == 0 { start = mb; }
            used += natural;
            count += 1;
        }
    }
    if count > 0 { slices.push((start, count)); }
    LayoutPlan {
        key: ViewKey { width_px, zoom_milli, staff: staff_index(staff), voice, focus },
        paper_width_pt,
        width_px,
        total_width_mm,
        height_mm: if staff == StaffView::Notation { GRAND_NOTATION_HEIGHT_MM } else { STRIP_HEIGHT_MM },
        slices,
        weights,
    }
}

pub fn target_paper_width(avail_w: f32, multi_track: bool) -> f32 {
    let gutter = if multi_track { TRACK_GUTTER_W } else { 0.0 };
    (avail_w - STAGE_SIDE_PAD * 2.0 - gutter).max(260.0)
}

/// One engraved system row as RGBA pixels, plus the metadata needed to upload
/// it as an egui texture on the UI thread.
pub struct RenderedRow {
    pub bars: Vec<(usize, egui::Rect)>,
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

pub struct RenderedTrack {
    pub rows: Vec<RenderedRow>,
    pub timeline: Timeline,
}

pub struct RenderRequest {
    pub id: u64,
    pub ctx: egui::Context,
    pub score: Arc<gp_layout::Score>,
    pub model: Arc<ScoreModel>,
    pub track_count: usize,
    pub priority: Vec<usize>,
    pub voice: usize,
    pub staff: StaffChoice,
    pub slices: Vec<(usize, usize)>,
    pub weights: Vec<f64>,
    pub width_px: u32,
    pub total_width_mm: f64,
}

pub enum RenderMessage {
    Track { id: u64, track: usize, result: Result<RenderedTrack, String> },
}

pub struct RenderService {
    tx: mpsc::Sender<RenderRequest>,
    rx: mpsc::Receiver<RenderMessage>,
    latest: Arc<AtomicU64>,
    next_id: u64,
}

impl RenderService {
    pub fn new() -> Self {
        let (tx, job_rx) = mpsc::channel::<RenderRequest>();
        let (result_tx, rx) = mpsc::channel::<RenderMessage>();
        let latest = Arc::new(AtomicU64::new(0));
        let worker_latest = Arc::clone(&latest);
        std::thread::Builder::new().name("gp-score-engraver".into()).spawn(move || {
            let mut job: Option<RenderRequest> = None;
            loop {
                if job.is_none() {
                    match job_rx.recv() { Ok(j) => job = Some(j), Err(_) => break }
                }
                // Coalesce rapid slider/wheel events: only the newest layout matters.
                while let Ok(newer) = job_rx.try_recv() { job = Some(newer); }
                let Some(j) = job.take() else { continue; };
                if j.id != worker_latest.load(Ordering::SeqCst) { continue; }
                run_job(j, &result_tx, &worker_latest);
            }
        }).expect("spawn score engraver");
        Self { tx, rx, latest, next_id: 0 }
    }

    pub fn submit(&mut self, mut req: RenderRequest) -> u64 {
        self.next_id += 1;
        req.id = self.next_id;
        self.latest.store(req.id, Ordering::SeqCst);
        let id = req.id;
        let _ = self.tx.send(req);
        id
    }

    pub fn cancel_current(&self) {
        self.latest.store(u64::MAX, Ordering::SeqCst);
    }

    pub fn try_recv(&self) -> Option<RenderMessage> {
        self.rx.try_recv().ok()
    }
}

impl Default for RenderService {
    fn default() -> Self { Self::new() }
}

fn run_job(
    job: RenderRequest,
    result_tx: &mpsc::Sender<RenderMessage>,
    latest: &AtomicU64,
) {
    let alive = || latest.load(Ordering::SeqCst) == job.id;
    let n_rows = job.slices.len();
    if n_rows == 0 {
        let _ = result_tx.send(RenderMessage::Track { id: job.id, track: job.priority.first().copied().unwrap_or(0), result: Err("没有可排版的系统".into()) });
        job.ctx.request_repaint();
        return;
    }
    let mut style = PageStyle::a4_10mm();
    style.page_w_mm = job.total_width_mm;
    style.margin_left_mm = MARGIN_X_MM;
    style.margin_right_mm = MARGIN_X_MM;
    style.margin_top_mm = STRIP_TOP_MM;
    style.margin_bottom_mm = 0.0;
    style.page_h_mm = if job.staff == StaffChoice::Notation { GRAND_NOTATION_HEIGHT_MM } else { STRIP_HEIGHT_MM };
    let mut order: Vec<usize> = Vec::new();
    for t in job.priority.iter().copied().chain(0..job.track_count) {
        if t < job.track_count && !order.contains(&t) { order.push(t); }
    }
    for track in order {
        if !alive() { return; }
        let result: Result<(Vec<RenderedRow>, Timeline)> = (|| {
            let mut pages: Vec<gp_render::Page> = Vec::with_capacity(n_rows);
            let mut rows: Vec<RenderedRow> = Vec::with_capacity(n_rows);
            for system_idx in 0..n_rows {
                if !alive() { anyhow::bail!("布局已更新"); }
                let mut opts = RenderOptions::default();
                opts.track = track;
                opts.voice = job.voice;
                opts.staff = job.staff;
                opts.all_pages = false;
                opts.only_system = Some(system_idx);
                opts.page = 0;
                opts.system_slices = Some(job.slices.clone());
                opts.rhythm_justify = true;
                opts.rhythm_weights = Some(job.weights.clone());
                opts.stretch = 1.0;
                opts.first_system_top_mm = STRIP_TOP_MM;
                opts.tab_spacing_mm = TAB_SPACE_MM;
                // Standard notation: a multi-staff piano renders both hands as a
                // grand staff. Ordinary single-staff tracks use the same layout
                // height and leave the lower lane empty.
                let mut page = if job.staff == StaffChoice::Notation {
                    gp_render::render_grand_page(&job.score, &job.model, &style, &opts)
                } else {
                    render_page(&job.score, &job.model, &style, &opts)
                }
                    .with_context(|| format!("排版音轨 {} 第 {} 行", track + 1, system_idx + 1))?;
                let svg_text = svg::to_svg(&page);
                let (pixels, width, height) = rasterize_exact(&svg_text, job.width_px)
                    .with_context(|| format!("绘制音轨 {} 第 {} 行", track + 1, system_idx + 1))?;
                for sys in &mut page.systems { sys.page = system_idx; }
                page.items.clear();
                let mut bars = Vec::new();
                for sys in &page.systems {
                    let Some(&bottom) = sys.lines_mm.last() else { continue };
                    for bar in &sys.bars {
                        bars.push((bar.mb, egui::Rect::from_min_max(
                            egui::pos2(bar.x_mm as f32, sys.top_mm as f32),
                            egui::pos2((bar.x_mm + bar.width_mm) as f32, bottom as f32),
                        )));
                    }
                }
                pages.push(page);
                rows.push(RenderedRow { pixels, width, height, bars });
            }
            let timeline = gp_render::timeline::build_with(&job.score, &pages, Playback { track, voice: job.voice })?;
            Ok((rows, timeline))
        })();
        let aborted = matches!(&result, Err(_)) && !alive();
        if aborted { return; }
        let failed = result.is_err();
        let _ = result_tx.send(RenderMessage::Track { id: job.id, track, result: result.map(|(rows, timeline)| RenderedTrack { rows, timeline }).map_err(|e| format!("{e:#}")) });
        job.ctx.request_repaint();
        if failed { break; }
        if !alive() { return; }
    }
}

fn font_resolver() -> &'static usvg::FontdbResolver {
    static RESOLVER: OnceLock<usvg::FontdbResolver> = OnceLock::new();
    RESOLVER.get_or_init(usvg::FontdbResolver::system)
}

/// Rasterise one SVG row directly at the physical pixel width of the window.
/// Because the texture is painted one-to-one on a HiDPI display, frets, beams
/// and Bravura outlines are rendered at the real device resolution instead of
/// magnifying a low-density page bitmap.
fn rasterize_exact(svg_text: &str, target_width: u32) -> Result<(Vec<u8>, u32, u32)> {
    let tree = usvg::Tree::from_str(svg_text, &usvg::Options::default(), &usvg::Resolvers { font: font_resolver(), ..Default::default() })
        .context("解析 SVG 行")?;
    let size = tree.size();
    let scale = target_width as f32 / size.width().max(1.0);
    let w = target_width;
    let h = (size.height() * scale).ceil().max(1.0) as u32;
    anyhow::ensure!(w <= 8192 && h <= 8192, "歌谱行位图过大（{w}×{h}）");
    let mut pixmap = tiny_skia::Pixmap::new(w, h).context("分配歌谱行位图")?;
    pixmap.fill(tiny_skia::Color::WHITE);
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    Ok((pixmap.take(), w, h))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gp_render::model;

    fn fixture() -> Option<(Arc<gp_layout::Score>, Arc<ScoreModel>)> {
        let path = std::path::Path::new(r"F:/guitar tab/Hana to Mizuame,Saishuu Densha.gp");
        if !path.exists() { return None; }
        let (layout, model) = model::load(path).ok()?;
        Some((Arc::new(layout), Arc::new(model)))
    }

    #[test]
    fn zoom_and_width_reflow_the_same_voice_like_guitar_pro() {
        let Some((score, model)) = fixture() else { return; };
        let narrow = plan_layout(&score, &model, 0, StaffView::Auto, 1400.0, 1.25, 1.0, Some(2));
        let wide = plan_layout(&score, &model, 0, StaffView::Auto, 1400.0, 2.5, 1.0, Some(2));
        let wider_window = plan_layout(&score, &model, 0, StaffView::Auto, 1900.0, 1.25, 1.0, Some(2));
        let bars_narrow: usize = narrow.slices.iter().map(|(_, n)| n).sum();
        let bars_wide: usize = wide.slices.iter().map(|(_, n)| n).sum();
        assert_eq!(bars_narrow, score.master_bar_count());
        assert_eq!(bars_wide, score.master_bar_count());
        assert!(wide.slices.len() > narrow.slices.len(), "higher zoom uses more rows: {} vs {}", wide.slices.len(), narrow.slices.len());
        assert!(wide.slices[0].1 < narrow.slices[0].1, "higher zoom fits fewer bars in the first row");
        assert!(wider_window.slices.len() <= narrow.slices.len(), "a wider window keeps or reduces the row count");
        assert!(narrow.slices.iter().all(|(_, n)| *n > 0));
    }

    #[test]
    fn dense_voice_open_measures_compact_and_weights_are_shared() {
        let Some((score, model)) = fixture() else { return; };
        let w = rhythm_weights(&score, &model, 0, Some(2));
        assert_eq!(w.len(), score.master_bar_count());
        // Guitar2's bar 59 is a dense sixteenth pattern; the following empty
        // measures are engraved as whole-bar spaces and receive less room.
        assert!(w[58] > w[59] * 2.0, "dense={} empty={}", w[58], w[59]);
    }

    #[test]
    fn physical_pixel_width_tracks_hidpi_and_dpr_changes_the_key() {
        let Some((score, model)) = fixture() else { return; };
        let a = plan_layout(&score, &model, 0, StaffView::Auto, 900.0, 1.0, 1.0, None);
        let b = plan_layout(&score, &model, 0, StaffView::Auto, 900.0, 1.0, 1.5, None);
        assert_eq!(a.width_px, 900);
        assert_eq!(b.width_px, 1350);
        assert_ne!(a.key, b.key);
        assert!((a.paper_width_pt - b.paper_width_pt).abs() < 0.01);
    }

    #[test]
    fn background_engraver_prefetches_every_track_at_device_resolution() {
        let Some((score, model)) = fixture() else { return; };
        let plan = plan_layout(&score, &model, 0, StaffView::Auto, 900.0, 1.0, 1.0, Some(0));
        let rows = plan.slices.len();
        let track_count = model.tracks.len();
        let mut service = RenderService::new();
        let id = service.submit(RenderRequest {
            id: 0,
            ctx: egui::Context::default(),
            score: score.clone(),
            model: model.clone(),
            track_count,
            priority: (0..track_count).collect(),
            voice: 0,
            staff: StaffChoice::Auto,
            slices: plan.slices.clone(),
            weights: plan.weights.clone(),
            width_px: plan.width_px,
            total_width_mm: plan.total_width_mm,
        });
        let started = std::time::Instant::now();
        let mut got = vec![false; track_count];
        while got.iter().any(|g| !*g) && started.elapsed() < Duration::from_secs(40) {
            match service.try_recv() {
                Some(RenderMessage::Track { id: rid, track, result }) => {
                    assert_eq!(rid, id);
                    let rendered = result.expect("background row render succeeds");
                    assert_eq!(rendered.rows.len(), rows, "track {track} has one texture per system row");
                    assert_eq!(rendered.rows[0].width, plan.width_px, "device pixel target width");
                    assert!(rendered.rows[0].height > 0 && rendered.rows[0].pixels.len() == (rendered.rows[0].width * rendered.rows[0].height * 4) as usize);
                    assert!(!rendered.timeline.stops.is_empty(), "track {track} timeline has engraved stops");
                    got[track] = true;
                }
                None => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        assert!(got.iter().all(|g| *g), "all tracks prefetched, got {got:?}");
    }

    #[test]
    fn rasterized_note_columns_match_playhead_timeline_pixels() {
        let Some((score, model)) = fixture() else { return; };
        // Fractional page width/height and 147 % zoom reproduce the raster
        // letterboxing bug that compressed notes and shifted the playhead.
        let plan = plan_layout(&score, &model, 0, StaffView::Auto, 1300.0, 1.47, 1.25, Some(4));
        let row = plan.slices.iter().position(|&(start, len)| (start..start + len).contains(&92)).expect("bar 93 row");
        let mut style = PageStyle::a4_10mm();
        style.page_w_mm = plan.total_width_mm;
        style.margin_left_mm = MARGIN_X_MM;
        style.margin_right_mm = MARGIN_X_MM;
        style.margin_top_mm = STRIP_TOP_MM;
        style.margin_bottom_mm = 0.0;
        style.page_h_mm = STRIP_HEIGHT_MM;
        let mut opts = RenderOptions::default();
        opts.track = 4; opts.staff = StaffChoice::Auto; opts.only_system = Some(row);
        opts.system_slices = Some(plan.slices.clone()); opts.rhythm_justify = true;
        opts.rhythm_weights = Some(plan.weights.clone()); opts.first_system_top_mm = STRIP_TOP_MM;
        opts.tab_spacing_mm = TAB_SPACE_MM;
        let page = render_page(&score, &model, &style, &opts).expect("bass row renders");
        let mut expected_px = Vec::new();
        for item in &page.items {
            if let gp_render::Item::Line { class: "stem", x1, data, .. } = item {
                if data.iter().any(|(k, v)| *k == "mb" && v == "92") {
                    expected_px.push(x1 / plan.total_width_mm * plan.width_px as f64);
                }
            }
        }
        assert_eq!(expected_px.len(), 4, "bar 93 bass has four stemmed notes in this row");
        let svg_text = svg::to_svg(&page);
        let (pixels, w, h) = rasterize_exact(&svg_text, plan.width_px).expect("raster row");
        // Scan the lower stem-only part of the staff. Each dark run is one
        // engraved stem; anti-aliasing gives a one-or-two-pixel-wide run.
        let y0 = ((plan.height_mm - 21.0) / plan.height_mm * h as f64) as usize;
        let y1 = ((plan.height_mm - 11.0) / plan.height_mm * h as f64) as usize;
        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut start = None;
        for x in 0..w as usize {
            let dark = (y0..y1.min(h as usize)).filter(|&y| {
                let i = (y * w as usize + x) * 4;
                pixels[i] < 80 && pixels[i + 1] < 80 && pixels[i + 2] < 80
            }).count();
            let hit = dark > (y1 - y0) / 2;
            if hit && start.is_none() { start = Some(x); }
            if !hit { if let Some(s) = start.take() { if x - s <= 8 { runs.push((s, x - 1)); } } }
        }
        assert!(runs.len() > expected_px.len(), "raster contains stems from the whole row");
        for expected in &expected_px {
            let (left, right) = *runs.iter().min_by(|a, b| {
                let ca = (a.0 + a.1) as f64 * 0.5;
                let cb = (b.0 + b.1) as f64 * 0.5;
                (ca - expected).abs().partial_cmp(&(cb - expected).abs()).unwrap()
            }).expect("nearest stem");
            let actual = (left + right) as f64 * 0.5;
            assert!((actual - expected).abs() <= 1.1, "engraved stem {actual:.2}px must sit on playhead target {expected:.2}px (no centering/compression)");
        }
        // Adjacent spacing must also carry the exact layout scale, not a
        // letterboxed percentage of it.
        let expected_gap = expected_px[1] - expected_px[0];
        let nearest: Vec<f64> = expected_px.iter().map(|expected| {
            let (l, r) = *runs.iter().min_by(|a, b| {
                let ca = (a.0 + a.1) as f64 * 0.5; let cb = (b.0 + b.1) as f64 * 0.5;
                (ca - expected).abs().partial_cmp(&(cb - expected).abs()).unwrap()
            }).unwrap();
            (l + r) as f64 * 0.5
        }).collect();
        assert!(((nearest[1] - nearest[0]) - expected_gap).abs() <= 1.2, "note spacing is not compressed by SVG scaling");
    }
}
