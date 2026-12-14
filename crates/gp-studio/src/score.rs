//! Score loading and native rasterisation for GP Studio.

use std::path::{Path, PathBuf};
use anyhow::{Context, Result};
use egui::{ColorImage, TextureHandle, TextureOptions};
use gp_layout::PageStyle;
use gp_render::timeline::{Playback, Timeline};
use gp_render::{model, render_page, svg, RenderOptions, StaffChoice, PLAYER_DEFAULT_STRETCH};
use serde::{Deserialize, Serialize};

/// 5 px per paper millimetre: sharp at 100% zoom and reasonable at 150%.
const RASTER_PX_PER_MM: f32 = 5.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StaffView {
    Auto,
    Tab,
    Notation,
}

impl StaffView {
    pub fn label(self) -> &'static str {
        match self { StaffView::Auto => "自动", StaffView::Tab => "TAB", StaffView::Notation => "五线谱" }
    }
    pub fn from_index(i: usize) -> Self {
        match i { 1 => StaffView::Tab, 2 => StaffView::Notation, _ => StaffView::Auto }
    }
    pub fn choice(self) -> StaffChoice {
        match self {
            StaffView::Auto => StaffChoice::Auto,
            StaffView::Tab => StaffChoice::Tab,
            StaffView::Notation => StaffChoice::Notation,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DocInfo {
    pub path: PathBuf,
    pub name: String,
    pub title: String,
    pub artist: String,
    pub format: String,
    pub bars: usize,
    pub tracks: Vec<String>,
}

pub struct PageTex {
    pub texture: TextureHandle,
    pub width_mm: f32,
    pub height_mm: f32,
}

#[derive(Clone, Debug)]
pub struct TrackNote {
    pub start: f64,
    pub dur: f64,
    pub pitches: Vec<i32>,
}

#[derive(Clone, Debug)]
pub struct TrackAudio {
    pub notes: Vec<TrackNote>,
    pub program: u8,
    pub drum: bool,
    pub instrument: String,
}

pub struct LoadedDoc {
    pub info: DocInfo,
    pub timeline: Timeline,
    pub pages: Vec<PageTex>,
    pub tracks_audio: Vec<TrackAudio>,
}

/// Instrument programs selectable in the track mixer. All are General MIDI
/// programs present in GeneralUser GS; the first group covers guitar tracks.
pub const INSTRUMENTS: &[(u8, &str)] = &[
    (24, "Nylon Guitar"),
    (25, "Steel Guitar"),
    (27, "Clean Guitar"),
    (28, "Muted Guitar"),
    (29, "Overdrive Guitar"),
    (30, "Distortion Guitar"),
    (31, "Guitar Harmonics"),
    (33, "Electric Bass"),
    (34, "Pick Bass"),
    (35, "Fretless Bass"),
    (32, "Acoustic Bass"),
    (0, "Piano"),
    (16, "Organ"),
    (48, "Strings"),
    (52, "Choir"),
    (53, "Voice Oohs"),
];

pub fn instrument_label(program: u8) -> &'static str {
    INSTRUMENTS.iter().find(|(p, _)| *p == program).map(|(_, n)| *n).unwrap_or("Clean Guitar")
}

fn default_track_instrument(name: &str, tab: bool) -> (u8, bool) {
    let lower = name.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    if has(&["drum", "percussion", "battery", "kit", "鼓", "打击"]) {
        return (0, true);
    }
    if has(&["bass", "贝斯", "贝司"]) {
        return (33, false);
    }
    if has(&["distort", "heavy", "metal", "失真", "重金属"]) {
        return (30, false);
    }
    if has(&["lead", "solo", "主音", "主旋律"]) {
        return (30, false);
    }
    if has(&["overdrive", "crunch", "过载"]) {
        return (29, false);
    }
    if has(&["rhythm", "riff", "节奏吉他"]) {
        return (29, false);
    }
    if has(&["muted", "mute", "palm", "闷音"]) {
        return (28, false);
    }
    if has(&["nylon", "classical", "尼龙", "古典"]) {
        return (24, false);
    }
    if has(&["steel", "acoustic", "folk", "民谣", "木吉他", "原声"]) {
        return (25, false);
    }
    if has(&["voice", "vocal", "choir", "人声", "主唱", "和声"]) {
        return (53, false);
    }
    if has(&["piano", "keyboard", "keys", "钢琴", "键盘"]) {
        return (0, false);
    }
    if has(&["organ", "风琴"]) {
        return (16, false);
    }
    if has(&["string", "弦乐"]) {
        return (48, false);
    }
    if has(&["electric", "clean", "guitar", "吉他"]) || tab {
        return (27, false);
    }
    (0, false)
}

fn build_track_audio(
    layout: &gp_layout::Score,
    model: &model::ScoreModel,
    timeline: &Timeline,
    names: &[String],
) -> Vec<TrackAudio> {
    let mut result = Vec::with_capacity(names.len());
    for (ti, name) in names.iter().enumerate() {
        let slot = layout.staff_slot_of_track(ti);
        let tab = model.tracks.get(ti).map(|t| t.tab).unwrap_or(false);
        let (program, drum) = default_track_instrument(name, tab);
        let mut notes: Vec<TrackNote> = Vec::new();
        for (instance, step) in timeline.order.iter().enumerate() {
            let Some(clock) = timeline.bars.get(instance) else { continue; };
            if !(clock.bpm > 0.0) { continue; }
            let Some(mb) = model.master_bars.get(step.mb) else { continue; };
            let Some(bar_id) = mb.bar_ids.get(slot) else { continue; };
            let Some(bar) = model.bars.get(bar_id) else { continue; };
            for voice in &bar.voices {
                let mut onset = 0.0f64;
                for beat in voice {
                    let quarters = beat.duration.to_f64();
                    let dur_sec = quarters * 60.0 / clock.bpm;
                    if !beat.rest && dur_sec > 0.0 {
                        let mut pitches: Vec<i32> = beat
                            .notes
                            .iter()
                            .filter(|n| n.midi.is_some() && !n.tie_destination && !n.ghost)
                            .filter_map(|n| n.midi)
                            .collect();
                        pitches.sort_unstable();
                        pitches.dedup();
                        if !pitches.is_empty() {
                            notes.push(TrackNote {
                                start: clock.start_sec + onset * 60.0 / clock.bpm,
                                dur: dur_sec,
                                pitches,
                            });
                        }
                    }
                    onset += quarters;
                }
            }
        }
        notes.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));
        let instrument = if drum { "Drum Kit".to_string() } else { instrument_label(program).to_string() };
        result.push(TrackAudio { notes, program, drum, instrument });
    }
    result
}

pub fn extension_of(path: &Path) -> String {
    path.extension().map(|s| s.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

pub fn detect_format(data: &[u8], ext: &str) -> Result<String> {
    if data.windows(20).any(|w| w == b"FICHIER GUITAR PRO") {
        anyhow::bail!("旧版 Guitar Pro 二进制格式（.gp3/.gp4/.gp5）目前不在 GP Studio 的读取范围内；请用 GP8 另存为 .gp 或 .gpx");
    }
    if data.starts_with(b"PK\x03\x04") && ext == "gp" {
        return Ok("GP8 .gp".to_string());
    }
    if ext == "gpx" {
        return Ok("GPX".to_string());
    }
    if ext == "gpif" || data.starts_with(b"<?xml") || data.starts_with(b"<GPIF") {
        return Ok("GPIF".to_string());
    }
    if ext == "gp" {
        anyhow::bail!("不是有效的 GP8 .gp 容器（应为 ZIP 包）");
    }
    anyhow::bail!("不支持的文件类型 .{ext}；请选择 .gp / .gpx / .gpif")
}

fn song_meta(data: &[u8]) -> (Option<String>, Option<String>) {
    let Ok(xml) = gp_gpif::extract_score_xml(data) else { return (None, None); };
    let Ok(root) = gp_gpif::xml::parse(&xml) else { return (None, None); };
    let Some(score) = root.child("Score") else { return (None, None); };
    let text = |name: &str| {
        score.child(name).and_then(|c| {
            let t = c.text.trim();
            if t.is_empty() { None } else { Some(t.to_string()) }
        })
    };
    (text("Title"), text("Artist"))
}

/// Render one page SVG to an opaque RGBA pixmap at a fixed paper density.
fn rasterize(svg_text: &str) -> Result<(Vec<u8>, u32, u32)> {
    let resolver = usvg::FontdbResolver::system();
    let resolvers = usvg::Resolvers { font: &resolver, ..Default::default() };
    let tree = usvg::Tree::from_str(svg_text, &usvg::Options::default(), &resolvers)
        .context("解析 SVG 页面")?;
    let size = tree.size();
    // usvg reports CSS pixels at 96 dpi; convert to our target px/mm.
    let scale = RASTER_PX_PER_MM / (96.0 / 25.4);
    let w = (size.width() * scale).ceil().max(1.0) as u32;
    let h = (size.height() * scale).ceil().max(1.0) as u32;
    if w > 8192 || h > 8192 {
        anyhow::bail!("页面尺寸过大（{w}×{h}）");
    }
    let mut pixmap = tiny_skia::Pixmap::new(w, h).context("分配乐谱页面位图")?;
    pixmap.fill(tiny_skia::Color::WHITE);
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    Ok((pixmap.take(), w, h))
}

/// Load a score, render every page, rasterise it and build the transport.
pub fn load_document(ctx: &egui::Context, path: &Path, track: usize, voice: usize, staff: StaffView) -> Result<LoadedDoc> {
    let data = std::fs::read(path).with_context(|| format!("读取 {}", path.display()))?;
    let ext = extension_of(path);
    let format = detect_format(&data, &ext)?;
    let (layout, model) = model::load(path).context("解析乐谱失败")?;
    let name = path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "score.gp".into());
    let song = song_meta(&data);
    let title = song.0.unwrap_or_else(|| Path::new(&name).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| name.clone()));
    let artist = song.1.unwrap_or_default();
    let tracks: Vec<String> = layout.tracks.iter().enumerate().map(|(i, t)| {
        t.name.clone().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| format!("轨道 {}", i + 1))
    }).collect();
    if tracks.is_empty() {
        anyhow::bail!("文件里没有可显示的轨道");
    }
    let track = track.min(tracks.len() - 1);
    let mut opts = RenderOptions::default();
    opts.stretch = PLAYER_DEFAULT_STRETCH;
    opts.track = track;
    opts.voice = voice;
    opts.staff = staff.choice();
    let style = PageStyle::a4_10mm();
    let mut pages_geom = Vec::new();
    let mut pages_tex = Vec::new();
    for page in 0..200usize {
        let mut po = opts.clone();
        po.page = page;
        po.all_pages = false;
        po.only_system = None;
        let p = render_page(&layout, &model, &style, &po)?;
        if p.systems.is_empty() { break; }
        let svg_text = svg::to_svg(&p);
        let (pixels, w, h) = rasterize(&svg_text).with_context(|| format!("渲染第 {} 页", page + 1))?;
        let image = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &pixels);
        let texture = ctx.load_texture(format!("gpstudio-page-{}-{}-{}-{}", page, track, voice, staff.label()), image, TextureOptions::LINEAR);
        pages_tex.push(PageTex { texture, width_mm: p.width_mm as f32, height_mm: p.height_mm as f32 });
        pages_geom.push(p);
    }
    if pages_tex.is_empty() {
        anyhow::bail!("没有渲染出任何页面");
    }
    let timeline = gp_render::timeline::build_with(&layout, &pages_geom, Playback { track, voice })?;
    let tracks_audio = build_track_audio(&layout, &model, &timeline, &tracks);
    Ok(LoadedDoc {
        info: DocInfo { path: path.to_path_buf(), name, title, artist, format, bars: layout.master_bars.len(), tracks },
        timeline,
        pages: pages_tex,
        tracks_audio,
    })
}
