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

pub struct LoadedDoc {
    pub info: DocInfo,
    pub timeline: Timeline,
    pub pages: Vec<PageTex>,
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
    Ok(LoadedDoc {
        info: DocInfo { path: path.to_path_buf(), name, title, artist, format, bars: layout.master_bars.len(), tracks },
        timeline,
        pages: pages_tex,
    })
}
