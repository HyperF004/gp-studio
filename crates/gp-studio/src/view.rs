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
mod rows;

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
const STRIP_TOP_MM: f64 = 10.8;
pub(crate) const TAB_SPACE_MM: f64 = 2.52;
const TAB_LINES: usize = 6;
const STRIP_BOTTOM_MM: f64 = 13.0;
/// Top line to bottom line plus the annotation lane above and rhythm lane below.
pub const STRIP_HEIGHT_MM: f64 = STRIP_TOP_MM + TAB_SPACE_MM * (TAB_LINES as f64 - 1.0) + STRIP_BOTTOM_MM;


/// Natural millimetres of content per sqrt-of-duration weight. Dense bars get
/// more room, empty bars compact, and changing the zoom changes line breaks.
const NATURAL_MM_PER_WEIGHT: f64 = 7.15;
const BAR_FIXED_MM: f64 = 4.625;
const SYSTEM_HEADER_MM: f64 = 4.041;
const FIRST_SYSTEM_EXTRA_MM: f64 = 3.325;
const INTEGER_ZOOM_SCALE: f32 = 1000.0;
/// Idle time before the active live stream is upgraded to a full-device-width
/// prefetch of every track. Live reflow itself is never delayed by this.
pub const RENDER_DEBOUNCE: Duration = Duration::from_millis(110);
/// Texture row cap for streamed live frames. Keeps each texture update bounded
/// while still packing a typical complete track into one or two uploads.
const LIVE_ATLAS_MAX_HEIGHT: usize = 8192;

/// Uniform magnification for the last completed layout while a new zoom is
/// still being engraved. Textures stay untouched on the GPU; the paint rect
/// grows/shrinks around the same anchor, so pointer feedback starts on the
/// event frame instead of waiting for SVG layout + rasterisation.
pub fn zoom_preview_scale(rendered_zoom_milli: i32, target_zoom_milli: i32) -> f32 {
    if rendered_zoom_milli <= 0 || target_zoom_milli <= 0 {
        return 1.0;
    }
    (target_zoom_milli as f32 / rendered_zoom_milli as f32)
        .clamp(ZOOM_MIN / ZOOM_MAX, ZOOM_MAX / ZOOM_MIN)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewKey {
    pub diagrams: bool,
    pub chords: gp_render::chords::Mode,
    pub revision:usize,
    pub width_px: u32,
    pub zoom_milli: i32,
    pub staves: Vec<StaffView>,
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

pub(crate) fn time_quarters(time: Option<&str>) -> f64 {
    let Some((num, den)) = time.and_then(|t| t.split_once('/')) else { return 4.0; };
    let (Ok(num), Ok(den)) = (num.trim().parse::<f64>(), den.trim().parse::<f64>()) else { return 4.0; };
    if num > 0.0 && den > 0.0 { num * 4.0 / den } else { 4.0 }
}

// Reserve room per beat. A whole-measure maximum lets a long note mask
// the space needed by the short, labelled notes that follow it.
fn beat_width_mm(beat: &gp_render::model::BeatModel, tab: bool) -> f64 {
    let natural = beat.duration.to_f64().sqrt() * NATURAL_MM_PER_WEIGHT;
    let ink = if tab {
        let slot = gp_render::layout::tab_slot_min_mm(beat, TAB_SPACE_MM);
        if beat.notes.is_empty() || beat.rest || beat.slashed { slot }
        else { slot + if beat.notes.len() > 1 { 1.35 } else { 0.85 } }
    } else {
        let chord = if beat.notes.len() > 1 { 0.8 } else { 0.0 };
        3.55 + chord + beat.dots.clamp(0, 2) as f64 * 0.85
    };
    let label = beat.lyric.chars().take(12).map(|c| if c.is_ascii() { 0.56 } else { 1.0 }).sum::<f64>();
    natural.max(ink).max((label + 0.5) * 0.86 * if tab { TAB_SPACE_MM } else { 1.5 })
}

/// All visible tracks share the widest part's measure weight.
pub fn rhythm_weights(score: &gp_layout::Score, model: &ScoreModel, voice: usize, focus: Option<usize>, staves: &[StaffView]) -> Vec<f64> {
    let n = score.master_bar_count();
    let slot_count = model.master_bars.first().map(|m| m.bar_ids.len()).unwrap_or_else(|| score.track_count().max(model.tracks.len()));
    let mut out = Vec::with_capacity(n);
    let mut tab_slots = vec![false; slot_count];
    for (ti, track) in model.tracks.iter().enumerate() {
        let tab = match staves.get(ti).copied().unwrap_or_default() {
            StaffView::Tab | StaffView::Dual => true,
            StaffView::Auto => track.tab,
            StaffView::Notation | StaffView::Drums => false,
        };
        for slot in gp_render::staff_slots_of_track(score, ti) {
            if let Some(flag) = tab_slots.get_mut(slot) { *flag = tab; }
        }
    }
    let focus_slots = focus.map(|ti| gp_render::staff_slots_of_track(score, ti));
    for mb in 0..n {
        let mut best = 0.0f64;
        // A grand-staff piano owns both physical slots: its row must be wide
        // enough for the busier hand, otherwise one hand would look squeezed.
        // Iterate the raw <MasterBar><Bars> slots (a grand-staff piano owns two
        // slots, so slot ids are not simply track indices).
        for (slot, &tab) in tab_slots.iter().enumerate() {
            if let Some(only) = &focus_slots {
                if !only.contains(&slot) { continue; }
            }
            if let Some(bar) = model.bar_of(mb, slot) {
                if let Some(beats) = bar.voices.get(voice) {
                    let weight = beats.iter().filter(|b| b.duration.to_f64() > 1e-9)
                        .map(|beat| if bar.simile.is_some() {
                            beat.duration.to_f64().sqrt()
                        } else {
                            beat_width_mm(beat, tab) / NATURAL_MM_PER_WEIGHT
                        }).sum::<f64>();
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
    staves: &[StaffView],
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
    let weights = rhythm_weights(score, model, voice, focus, staves);
    // Clef, key and time signatures share a column in paired notation.
    let notation = model.tracks.iter().enumerate().any(|(i, track)| {
        if focus.is_some_and(|t| t != i) { return false; }
        match staves.get(i).copied().unwrap_or_default() {
            StaffView::Tab => false,
            StaffView::Auto => !track.tab,
            _ => true,
        }
    });
    let mut slices = Vec::new();
    let mut start = 0usize;
    let mut used = 0.0f64;
    let mut count = 0usize;
    for (mb, weight) in weights.iter().enumerate() {
        let natural = BAR_FIXED_MM + NATURAL_MM_PER_WEIGHT * weight;
        let header = if notation {
            let signs = model.master_bars.get(mb).map_or(0, |m| m.accidentals.unsigned_abs().min(7));
            10.0 + signs as f64 * 1.65
        } else { SYSTEM_HEADER_MM };
        if count > 0 && used + natural > body_mm + 1e-6 {
            slices.push((start, count));
            start = mb;
            count = 1;
            used = header + natural;
        } else {
            if count == 0 { used = header + FIRST_SYSTEM_EXTRA_MM; }
            used += natural;
            count += 1;
        }
    }
    if count > 0 { slices.push((start, count)); }
    LayoutPlan {
        key: ViewKey { diagrams: false, chords: gp_render::chords::Mode::Off, revision: score as *const _ as usize, width_px, zoom_milli, staves: staves.to_vec(), voice, focus },
        paper_width_pt,
        width_px,
        total_width_mm,
        height_mm: STRIP_HEIGHT_MM,
        slices,
        weights,
    }
}

pub fn target_paper_width(avail_w: f32, multi_track: bool) -> f32 {
    let gutter = if multi_track { TRACK_GUTTER_W } else { 0.0 };
    (avail_w - STAGE_SIDE_PAD * 2.0 - gutter).max(260.0)
}

/// One engraved system row already converted to the GPU-ready premultiplied
/// colour layout, plus the metadata needed to upload it as an egui texture.
/// The pixel conversion runs on the engraver worker, never on the UI thread.
pub struct RenderedRow {
    pub diagrams: Vec<crate::chord_diagram::Placement>,
    pub bars: Vec<(usize, egui::Rect)>,
    pub image: Option<Arc<egui::ColorImage>>,
}

/// Consecutive rows packed into one texture. `row_v` holds each row's
/// normalised vertical span, so painting a row needs one image quad per chunk.
pub struct RenderedChunk {
    pub image: egui::ColorImage,
    pub first_row: usize,
    pub row_v: Vec<(f32, f32)>,
}

pub struct RenderedTrack {
    pub rows: Vec<RenderedRow>,
    pub chunks: Vec<RenderedChunk>,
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
    pub slices: Vec<(usize, usize)>,
    pub weights: Vec<f64>,
    pub width_px: u32,
    pub total_width_mm: f64,
    pub paper_width_pt: f32,
    pub height_mm: f64,
    pub key: ViewKey,
    /// Streaming frame for the active track while a zoom gesture is live.
    /// It is never debounced and returns a packed atlas immediately.
    pub live: bool,
}

pub enum RenderMessage {
    Track {
        id: u64,
        track: usize,
        live: bool,
        key: ViewKey,
        paper_width_pt: f32,
        total_width_mm: f64,
        height_mm: f64,
        rows_count: usize,
        result: Result<RenderedTrack, String>,
    },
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
            let cache = rows::Cache::default();
            let mut job: Option<RenderRequest> = None;
            loop {
                if job.is_none() {
                    match job_rx.recv() { Ok(j) => job = Some(j), Err(_) => break }
                }
                // Coalesce rapid slider/wheel events: only the newest layout matters.
                while let Ok(newer) = job_rx.try_recv() { job = Some(newer); }
                let Some(j) = job.take() else { continue; };
                if j.id != worker_latest.load(Ordering::SeqCst) { continue; }
                run_job(j, &result_tx, &worker_latest, &cache);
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

fn render_one_track(job: &RenderRequest, track: usize, style: &PageStyle, cache: &rows::Cache, latest: &AtomicU64) -> Result<(Vec<RenderedRow>, Timeline)> {
    let n_rows = job.slices.len();
    type RowSlot = std::sync::Mutex<Option<Result<(gp_render::Page, RenderedRow), String>>>;
    let slots: Vec<RowSlot> = (0..n_rows).map(|_| std::sync::Mutex::new(None)).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).clamp(1, 12).min(n_rows.max(1));
    let slices = &job.slices;
    let weights = &job.weights;
    let score = &job.score;
    let model = &job.model;
    std::thread::scope(|scope| {
        for _ in 0..workers {
            let next = &next;
            let slots = &slots;
            scope.spawn(move || loop {
                let system_idx = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if system_idx >= n_rows || (!job.live && latest.load(Ordering::Relaxed) != job.id) { break; }
                let result = (|| -> Result<(gp_render::Page, RenderedRow)> {
                    let mut opts = RenderOptions::default();
                    opts.track = track;
                    opts.voice = job.voice;
                    let mode = job.key.staves.get(track).copied().unwrap_or(StaffView::Auto);
                    opts.staff = mode.choice();
                    opts.paired_tab = mode == StaffView::Dual;
                    opts.drum_staff = mode == StaffView::Drums;
                    opts.all_pages = false;
                    opts.only_system = Some(system_idx);
                    opts.page = 0;
                    opts.system_slices = Some(slices.clone());
                    opts.rhythm_justify = true;
                    opts.rhythm_weights = Some(weights.clone());
                    opts.stretch = 1.0;
                    opts.chords = job.key.chords;
                    opts.first_system_top_mm = style.margin_top_mm;
                    opts.tab_spacing_mm = TAB_SPACE_MM;
                    let mut page = if opts.staff == StaffChoice::Notation && !opts.drum_staff {
                        gp_render::render_grand_page(score, model, style, &opts)
                    } else {
                        render_page(score, model, style, &opts)
                    }.with_context(|| format!("排版音轨 {} 第 {} 行", track + 1, system_idx + 1))?;
                    let diagrams = if job.key.diagrams && opts.chords != gp_render::chords::Mode::Off {
                        crate::chord_diagram::collect(&mut page, model, track, score.staff_slot_of_track(track), opts.voice)
                    } else { Vec::new() };
                    let svg_text = svg::to_svg(&page);
                    let image = cache.render(svg_text, job.width_px)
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
                    Ok((page, RenderedRow { image: Some(image), bars, diagrams }))
                })();
                *slots[system_idx].lock().unwrap_or_else(|p| p.into_inner()) = Some(result.map_err(|e| format!("{e:#}")));
            });
        }
    });
    let mut pages: Vec<gp_render::Page> = Vec::with_capacity(n_rows);
    let mut rows: Vec<RenderedRow> = Vec::with_capacity(n_rows);
    for slot in slots {
        let value = slot.into_inner().unwrap_or_else(|p| p.into_inner()).take().context("渲染线程提前退出")?;
        let (page, row) = value.map_err(anyhow::Error::msg)?;
        pages.push(page);
        rows.push(row);
    }
    let timeline = gp_render::timeline::build_with(&job.score, &pages, Playback { track, voice: job.voice })?;
    Ok((rows, timeline))
}

/// Pack live-frame rows into bounded atlas chunks on the worker. The main
/// thread then uploads one texture per chunk rather than dozens of row textures.
fn pack_live_atlas(rows: &mut [RenderedRow]) -> Vec<RenderedChunk> {
    let mut chunks = Vec::new();
    let mut pixels: Vec<egui::Color32> = Vec::new();
    let mut heights: Vec<u32> = Vec::new();
    let mut first_row = 0usize;
    let mut width = 0usize;
    let mut total = 0usize;
    let flush = |chunks: &mut Vec<RenderedChunk>, pixels: &mut Vec<egui::Color32>, heights: &mut Vec<u32>, first_row: usize, width: usize, total: usize| {
        if heights.is_empty() { return; }
        let mut y = 0u32;
        let denom = total.max(1) as f32;
        let row_v = heights.iter().map(|&h| { let a = y as f32 / denom; y += h; (a, y as f32 / denom) }).collect();
        chunks.push(RenderedChunk { image: egui::ColorImage::new([width, total], std::mem::take(pixels)), first_row, row_v });
        heights.clear();
    };
    for i in 0..rows.len() {
        let Some(image) = rows[i].image.take() else { continue };
        let h = image.height();
        if !heights.is_empty() && total + h > LIVE_ATLAS_MAX_HEIGHT {
            flush(&mut chunks, &mut pixels, &mut heights, first_row, width, total);
            total = 0;
        }
        if heights.is_empty() {
            first_row = i;
            width = image.width();
        }
        debug_assert_eq!(width, image.width());
        pixels.extend_from_slice(image.pixels());
        total += h;
        heights.push(h as u32);
    }
    flush(&mut chunks, &mut pixels, &mut heights, first_row, width, total);
    chunks
}

fn run_job(job: RenderRequest, result_tx: &mpsc::Sender<RenderMessage>, latest: &AtomicU64, cache: &rows::Cache) {
    let alive = || latest.load(Ordering::SeqCst) == job.id;
    let n_rows = job.slices.len();
    if n_rows == 0 {
        let _ = result_tx.send(RenderMessage::Track { id: job.id, track: job.priority.first().copied().unwrap_or(0), live: job.live, key: job.key.clone(), paper_width_pt: job.paper_width_pt, total_width_mm: job.total_width_mm, height_mm: job.height_mm, rows_count: 0, result: Err("没有可排版的系统".into()) });
        job.ctx.request_repaint();
        return;
    }
    let mut style = PageStyle::a4_10mm();
    style.page_w_mm = job.total_width_mm;
    style.margin_left_mm = MARGIN_X_MM;
    style.margin_right_mm = MARGIN_X_MM;
    style.margin_top_mm = STRIP_TOP_MM;
    style.margin_bottom_mm = 0.0;

    let order: Vec<usize> = if job.live {
        job.priority.first().copied().into_iter().collect()
    } else {
        let mut order = Vec::new();
        for t in job.priority.iter().copied().chain(0..job.track_count) { if t < job.track_count && !order.contains(&t) { order.push(t); } }
        order
    };
    for track in order {
        if !job.live && !alive() { return; }
        let extra = match job.key.staves.get(track) {
            Some(StaffView::Dual) => gp_render::layout::PAIRED_TAB_SHIFT_MM,
            Some(StaffView::Notation) => job.score.tracks.get(track).map_or(0, |t| t.staves.saturating_sub(1)) as f64 * gp_render::GRAND_STAFF_SHIFT_MM,
            _ => 0.,
        };
        let chord_lane = if job.key.chords == gp_render::chords::Mode::Off { 0. } else {
            let track_model = job.model.tracks.get(track);
            let any = gp_render::staff_slots_of_track(&job.score, track).into_iter().any(|slot| {
                (0..job.model.master_bars.len()).any(|mb| {
                    job.model.bar_of(mb, slot).and_then(|b| b.voices.get(job.voice)).is_some_and(|v|
                        v.iter().any(|beat| track_model.is_some_and(|tr|
                            gp_render::chords::name(beat,tr,slot,job.key.chords,false).is_some())))
                })
            });
            if !any { 0. }
            else if job.key.diagrams && track_model.is_some_and(|tr| tr.tuning.len()==6) { 19.0 }
            else { 4.5 }
        };
        style.margin_top_mm = STRIP_TOP_MM + chord_lane;
        style.page_h_mm = job.height_mm + extra + chord_lane;
        let result = render_one_track(&job, track, &style, cache, latest);
        if !job.live && !alive() { return; }
        let failed = result.is_err();
        let result = result.map(|(mut rows, timeline)| {
            let chunks = if job.live { pack_live_atlas(&mut rows) } else { Vec::new() };
            RenderedTrack { rows, chunks, timeline }
        }).map_err(|e| format!("{e:#}"));
        let _ = result_tx.send(RenderMessage::Track { id: job.id, track, live: job.live, key: job.key.clone(), paper_width_pt: job.paper_width_pt, total_width_mm: job.total_width_mm, height_mm: style.page_h_mm, rows_count: n_rows, result });
        job.ctx.request_repaint();
        if failed { break; }
        if job.live { return; }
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

    #[test]
    fn tab_flags_share_one_typeface_and_scale() {
        use gp_layout::Rat;
        use gp_render::Item;
        let (score, mut model) = model::load(std::path::Path::new("tests/fixtures/Empty.gp")).unwrap();
        let id = model.master_bars[0].bar_ids[0];
        use gp_render::glyphs::GlyphCode::*;
        let voice = [5, 0].into_iter().flat_map(|string| {
            [2, 4, 8, 16].into_iter().map(move |div| model::BeatModel {
                duration: Rat::new(1, div),
                beam: Some("End".into()),
                notes: vec![model::NoteModel { string, fret: Some(12), ..Default::default() }],
                ..Default::default()
            })
        }).collect();
        model.bars.insert(id, model::BarModel { voices: vec![voice], ..Default::default() });
        let mut style = PageStyle::a4_10mm();
        style.page_w_mm = 110.;
        style.page_h_mm = STRIP_HEIGHT_MM;
        style.margin_top_mm = STRIP_TOP_MM;
        style.margin_bottom_mm = 0.;
        let opts = RenderOptions {
            staff: StaffChoice::Tab, only_system: Some(0), system_slices: Some(vec![(0, 1)]),
            rhythm_justify: true, tab_spacing_mm: TAB_SPACE_MM, first_system_top_mm: STRIP_TOP_MM,
            ..Default::default()
        };
        let page = render_page(&score, &model, &style, &opts).unwrap();
        let bottom = *page.systems[0].lines_mm.last().unwrap();
        let flags: Vec<_> = page.items.iter().filter_map(|item| match item {
            Item::Glyph { class: "flag", code, space_mm, y, .. } => {
                assert!(y - 3.25 * space_mm > bottom + opts.tab_baseline_mm + 0.15 * TAB_SPACE_MM);
                assert!(y - 0.94 * space_mm < bottom + 2.5 * TAB_SPACE_MM);
                assert!((*space_mm - 0.72 * TAB_SPACE_MM).abs() < 1e-6);
                Some(*code)
            }
            Item::Curve { class: "flag", .. } => panic!("unexpected hand-drawn flag"),
            _ => None,
        }).collect();
        assert_eq!(flags, [Flag8Down, Flag16Down, Flag32Down, Flag64Down].repeat(2));
    }

    #[test]
    fn tab_rhythm_symbols_distinguish_long_values_syncopation_and_triplets() {
        use gp_layout::Rat;
        use gp_render::Item;
        let (score, mut model) = model::load(std::path::Path::new("tests/fixtures/Empty.gp")).unwrap();
        let id = model.master_bars[0].bar_ids[0];
        let beat = |duration, triplet, string| model::BeatModel {
            duration,
            tuplet: if triplet { Some((3, 2)) } else { None },
            notes: vec![model::NoteModel { string, fret: Some(1), ..Default::default() }],
            ..Default::default()
        };
        let q = Rat::new(1, 1);
        let voice = vec![
            beat(Rat::new(2, 1), false, 5), beat(q, false, 5), beat(q, false, 5),
            beat(q, false, 0), beat(Rat::new(1, 2), false, 0), beat(q, false, 0),
            beat(Rat::new(1, 3), true, 0), beat(Rat::new(1, 3), true, 0),
            beat(Rat::new(1, 3), true, 0), beat(Rat::new(4, 1), false, 0),
        ];
        model.bars.insert(id, model::BarModel { voices: vec![voice], ..Default::default() });
        let mut style = PageStyle::a4_10mm();
        style.page_w_mm = 148.;
        style.page_h_mm = STRIP_HEIGHT_MM;
        style.margin_top_mm = STRIP_TOP_MM;
        style.margin_bottom_mm = 0.;
        let opts = RenderOptions {
            staff: StaffChoice::Tab, only_system: Some(0), system_slices: Some(vec![(0, 1)]),
            rhythm_justify: true, tab_spacing_mm: TAB_SPACE_MM, first_system_top_mm: STRIP_TOP_MM,
            ..Default::default()
        };
        let page = render_page(&score, &model, &style, &opts).unwrap();
        let svg = svg::to_svg(&page);
        assert!(svg.contains("class=\"tab-long-value\""));
        assert_eq!(page.items.iter().filter(|i| matches!(i, Item::Glyph { class: "flag", .. })).count(), 1);
        assert_eq!(page.items.iter().filter(|i| matches!(i, Item::Rect { class: "beam", .. })).count(), 1);
        let stems: Vec<_> = page.items.iter().filter_map(|i| match i {
            Item::Line { class: "stem", y1, y2, .. } => Some(y2-y1),
            _ => None,
        }).collect();
        assert_eq!(stems.len(), 9);
        assert!((stems[0] - TAB_SPACE_MM).abs() < 1e-6);
        assert!(stems[1] > stems[0] * 2.);
        assert_eq!(page.items.iter().filter(|i| matches!(i, Item::Ellipse { class: "tab-long-value", .. })).count(), 2);
        assert_eq!(page.items.iter().filter(|i| matches!(i, Item::Polyline { class: "tuplet-bracket", .. })).count(), 2);
        assert_eq!(page.items.iter().filter(|i| matches!(i, Item::Text { class: "tuplet", text, .. } if text=="3")).count(), 1);
        assert!(page.items.iter().any(|i| matches!(i, Item::Glyph { class: "flag", data, .. } if data.iter().any(|(k,v)|*k=="beat" && v=="4"))));
    }


    fn fixture() -> Option<(Arc<gp_layout::Score>, Arc<ScoreModel>)> {
        let path = std::path::Path::new(r"F:/guitar tab/Hana to Mizuame,Saishuu Densha.gp");
        if !path.exists() { return None; }
        let (layout, model) = model::load(path).ok()?;
        Some((Arc::new(layout), Arc::new(model)))
    }

    #[test]
    fn mixed_track_rows_keep_drum_heads_and_paired_beats() {
        let Some((score, model)) = fixture() else { return; };
        let modes = [StaffView::Notation, StaffView::Dual, StaffView::Tab,
                     StaffView::Tab, StaffView::Tab, StaffView::Drums];
        let plan = plan_layout(&score, &model, 0, &modes, 1300., 1.5, 1., None);
        for track in [0, 1, 5] {
            let mut opts = RenderOptions::default();
            opts.track = track;
            opts.staff = StaffChoice::Notation;
            opts.drum_staff = track == 5;
            opts.paired_tab = track == 1;
            opts.system_slices = Some(plan.slices.clone());
            opts.rhythm_weights = Some(plan.weights.clone());
            opts.rhythm_justify = true;
            opts.stretch = 1.;
            opts.first_system_top_mm = STRIP_TOP_MM;
            let slot = score.staff_slot_of_track(track);
            let row = plan.slices.iter().position(|&(start, len)| (start..start+len).any(|mb|
                model.bar_of(mb, slot).and_then(|b| b.voices.first())
                    .is_some_and(|v| v.iter().any(|beat| !beat.notes.is_empty())))).unwrap();
            opts.only_system = Some(row);
            let mut style = PageStyle::a4_10mm();
            style.page_w_mm = plan.total_width_mm;
            style.page_h_mm = STRIP_HEIGHT_MM + if track == 5 {0.} else if opts.paired_tab {gp_render::layout::PAIRED_TAB_SHIFT_MM} else {gp_render::GRAND_STAFF_SHIFT_MM};
            style.margin_top_mm = STRIP_TOP_MM;
            style.margin_bottom_mm = 0.;
            let page = gp_render::render_grand_page(&score, &model, &style, &opts).unwrap();
            let (rgba, _, _) = rasterize_exact(&svg::to_svg(&page), 1280).unwrap();
            assert!(rgba.chunks_exact(4).any(|pixel| pixel[0] < 20));
            let system = &page.systems[0];
            if track == 1 {
                assert_eq!(system.lines_mm.len(), 11);
                let (upper, lower) = system.notes.split_at(system.notes.len()/2);
                assert!(!upper.is_empty());
                assert_eq!(upper.len(), lower.len());
                for (a,b) in upper.iter().zip(lower) {
                    assert_eq!((a.mb, a.beat), (b.mb, b.beat));
                    assert!((a.x_mm - b.x_mm).abs() < 1e-5);
                }
            } else if track == 5 {
                assert_eq!(system.lines_mm.len(), 5);
                assert!(model.tracks[track].percussion);
                assert!(model.master_bars.iter().enumerate().any(|(mb,_)| model.bar_of(mb, slot)
                    .is_some_and(|bar| bar.voices.iter().flatten().any(|b| b.notes.iter().any(|n| n.drum_mark.is_some())))));
                assert!(page.items.iter().any(|it| matches!(it, gp_render::Item::Glyph {
                    code: gp_render::glyphs::GlyphCode::PercussionClef, .. })));
                assert!(!page.items.iter().any(|it| matches!(it, gp_render::Item::Glyph { class: "key-sig", .. })));
            } else {
                assert_eq!(system.lines_mm.len(), 10);
            }
        }
    }

    #[test]
    fn zoom_and_width_reflow_the_same_voice_like_guitar_pro() {
        let Some((score, model)) = fixture() else { return; };
        let narrow = plan_layout(&score, &model, 0, &[], 1400.0, 1.25, 1.0, Some(2));
        let wide = plan_layout(&score, &model, 0, &[], 1400.0, 2.5, 1.0, Some(2));
        let wider_window = plan_layout(&score, &model, 0, &[], 1900.0, 1.25, 1.0, Some(2));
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
    fn completed_view_scales_uniformly_while_target_zoom_is_pending() {
        assert!((zoom_preview_scale(1_000_000, 1_000_000) - 1.0).abs() < 1e-6);
        assert!((zoom_preview_scale(1_000_000, 2_000_000) - 2.0).abs() < 1e-6);
        assert!((zoom_preview_scale(1_500_000, 750_000) - 0.5).abs() < 1e-6);
        assert!((zoom_preview_scale(0, 1_000_000) - 1.0).abs() < 1e-6);
        // The texture and every geometric overlay share this one factor.
        let base_paper_w = 1_100.0f32;
        let old_strip_h = 180.0f32;
        let scale = zoom_preview_scale(1_250_000, 1_750_000);
        let new_paper_w = base_paper_w * scale;
        let new_strip_h = old_strip_h * scale;
        assert!((new_paper_w / new_strip_h - base_paper_w / old_strip_h).abs() < 1e-3,
            "aspect ratio must be preserved during the preview");
    }

    #[test]
    fn wide_frets_change_tab_reflow_but_leave_notation_alone() {
        let loaded = model::load_models_from_bytes(
            include_bytes!("../tests/fixtures/Empty.gp"), "Empty.gp",
        ).unwrap();
        let mut score = loaded.layout;
        let mut model = loaded.model;
        score.master_bars.resize(2, score.master_bars[0].clone());
        model.master_bars.resize(2, model.master_bars[0].clone());
        model.tracks[0].tab = true;
        let beat = model::BeatModel {
            duration: gp_layout::Rat::new(1, 4),
            notes: vec![model::NoteModel { fret: Some(12), ghost: true, ..Default::default() }],
            ..Default::default()
        };
        for mb in &model.master_bars {
            model.bars.insert(mb.bar_ids[0], model::BarModel {
                voices: vec![vec![beat.clone(); 16]], ..Default::default()
            });
        }
        let plan = |staff| plan_layout(&score, &model, 0, &[staff], 640.0, 1.0, 1.0, Some(0));
        assert_eq!(plan(StaffView::Dual).weights, plan(StaffView::Tab).weights);
        assert_eq!(plan(StaffView::Notation).slices, vec![(0, 2)]);
        assert_eq!(plan(StaffView::Tab).slices, vec![(0, 1), (1, 1)]);
        assert_eq!(plan(StaffView::Auto).weights, plan(StaffView::Tab).weights);
    }

    #[test]
    fn short_tab_beats_keep_space_for_chords_and_fingerings() {
        let mut beat = model::BeatModel {
            duration: gp_layout::Rat::new(1, 4),
            notes: vec![model::NoteModel { fret: Some(7), ..Default::default() }],
            ..Default::default()
        };
        let single = beat_width_mm(&beat, true);
        beat.notes[0].fret = Some(12);
        let wide = beat_width_mm(&beat, true);
        beat.notes.push(model::NoteModel { fret: Some(5), ..Default::default() });
        let chord = beat_width_mm(&beat, true);
        beat.notes[0].left_finger = "I".into();
        assert!(single < wide && wide < chord && chord < beat_width_mm(&beat, true));
        assert!(STRIP_BOTTOM_MM > 4.5 * TAB_SPACE_MM);
    }

    #[test]
    fn dense_voice_open_measures_compact_and_weights_are_shared() {
        let Some((score, model)) = fixture() else { return; };
        let w = rhythm_weights(&score, &model, 0, Some(2), &[]);
        assert_eq!(w.len(), score.master_bar_count());
        // Guitar2's bar 59 is a dense sixteenth pattern; the following empty
        // measures are engraved as whole-bar spaces and receive less room.
        assert!(w[58] > w[59] * 2.0, "dense={} empty={}", w[58], w[59]);
    }

    #[test]
    fn physical_pixel_width_tracks_hidpi_and_dpr_changes_the_key() {
        let Some((score, model)) = fixture() else { return; };
        let a = plan_layout(&score, &model, 0, &[], 900.0, 1.0, 1.0, None);
        let b = plan_layout(&score, &model, 0, &[], 900.0, 1.0, 1.5, None);
        assert_eq!(a.width_px, 900);
        assert_eq!(b.width_px, 1350);
        assert_ne!(a.key, b.key);
        assert!((a.paper_width_pt - b.paper_width_pt).abs() < 0.01);
    }

    #[test]
    fn background_engraver_prefetches_every_track_at_device_resolution() {
        let Some((score, model)) = fixture() else { return; };
        let plan = plan_layout(&score, &model, 0, &[], 900.0, 1.0, 1.0, Some(0));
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
            slices: plan.slices.clone(),
            weights: plan.weights.clone(),
            width_px: plan.width_px,
            total_width_mm: plan.total_width_mm,
            paper_width_pt: plan.paper_width_pt,
            height_mm: plan.height_mm,
            key: plan.key.clone(),
            live: false,
        });
        let started = std::time::Instant::now();
        let mut got = vec![false; track_count];
        while got.iter().any(|g| !*g) && started.elapsed() < Duration::from_secs(40) {
            match service.try_recv() {
                Some(RenderMessage::Track { id: rid, track, live, result, .. }) => {
                    assert_eq!(rid, id);
                    assert!(!live);
                    let rendered = result.expect("background row render succeeds");
                    assert_eq!(rendered.rows.len(), rows, "track {track} has one texture per system row");
                    assert!(rendered.chunks.is_empty(), "final prefetch keeps per-row uploads");
                    let image = rendered.rows[0].image.as_ref().expect("row pixels");
                    assert_eq!(image.width(), plan.width_px as usize, "device pixel target width");
                    assert!(image.height() > 0 && image.pixels().len() == image.width() * image.height());
                    assert!(!rendered.timeline.stops.is_empty(), "track {track} timeline has engraved stops");
                    got[track] = true;
                }
                None => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        assert!(got.iter().all(|g| *g), "all tracks prefetched, got {got:?}");
    }

    #[test]
    fn live_frame_returns_one_complete_active_track_packed_into_atlas_chunks() {
        let Some((score, model)) = fixture() else { return; };
        let plan = plan_layout(&score, &model, 0, &[], 900.0, 1.0, 1.0, Some(0));
        let rows = plan.slices.len();
        let mut service = RenderService::new();
        let id = service.submit(RenderRequest {
            id: 0, ctx: egui::Context::default(), score: score.clone(), model: model.clone(),
            track_count: model.tracks.len(), priority: vec![0], voice: 0,
            slices: plan.slices.clone(), weights: plan.weights.clone(), width_px: plan.width_px,
            total_width_mm: plan.total_width_mm, paper_width_pt: plan.paper_width_pt, height_mm: plan.height_mm,
            key: plan.key.clone(), live: true,
        });
        let started = std::time::Instant::now();
        let mut frame = None;
        while frame.is_none() && started.elapsed() < Duration::from_secs(20) {
            if let Some(RenderMessage::Track { id: rid, track, live, rows_count, result, .. }) = service.try_recv() {
                assert_eq!((rid, track, live, rows_count), (id, 0, true, rows));
                frame = Some(result.expect("live frame renders"));
            } else { std::thread::sleep(Duration::from_millis(2)); }
        }
        let frame = frame.expect("live frame arrives");
        assert_eq!(frame.rows.len(), rows);
        assert!(!frame.chunks.is_empty());
        assert!(frame.rows.iter().all(|r| r.image.is_none()), "live pixels live in atlases only");
        assert_eq!(frame.chunks[0].first_row, 0);
        let mut covered = vec![false; rows];
        for chunk in &frame.chunks {
            assert_eq!(chunk.image.width(), plan.width_px as usize);
            assert!(chunk.image.height() <= LIVE_ATLAS_MAX_HEIGHT);
            assert_eq!(chunk.image.pixels().len(), chunk.image.width() * chunk.image.height());
            for (j, &(a, b)) in chunk.row_v.iter().enumerate() {
                assert!(b > a && a >= 0.0 && b <= 1.0);
                covered[chunk.first_row + j] = true;
            }
        }
        assert!(covered.into_iter().all(|v| v), "every row maps to an atlas slice");
        assert!(!frame.timeline.stops.is_empty());
    }

    #[test]
    fn rasterized_note_columns_match_playhead_timeline_pixels() {
        let Some((score, model)) = fixture() else { return; };
        // Fractional page width/height and 147 % zoom reproduce the raster
        // letterboxing bug that compressed notes and shifted the playhead.
        let plan = plan_layout(&score, &model, 0, &[], 1300.0, 1.47, 1.25, Some(4));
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
