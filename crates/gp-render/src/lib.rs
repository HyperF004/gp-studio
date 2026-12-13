//! gp-render: single-page SVG for Guitar Pro scores.
//!
//! Horizontal geometry is gp-layout's (bar widths, system division, the
//! gap^rhythmPower share law); this crate adds the note level (strings, frets,
//! pitches, rests, clefs, key/time signatures) and the vertical page layout.
//!
//! Public surface:
//!
//! * [render] - file in, SVG string + geometry out;
//! * [run_cli] - the whole command line, so gp-cli can forward argv unchanged.
//!
//! Units are millimetres, origin = page top-left. See crate::layout for the
//! coordinate contract and analysis/notes/gp-render-impl.md for the evidence.

pub mod glyphs;
pub mod layout;
pub mod model;
pub mod player;
pub mod serve;
pub mod stems;
pub mod svg;
pub mod timeline;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use gp_layout::PageStyle;

pub use layout::{
    render_page, BarGeom, Item, NoteAnchor, Page, RenderOptions, StaffChoice, SystemGeom, PX_PER_MM,
};
pub use timeline::{PlayStep, Playback};
pub use model::{BeatModel, NoteModel, ScoreModel, TrackModel};

/// Render one page of a score.
pub fn render(path: &Path, opts: &RenderOptions) -> Result<(Page, String)> {
    let (layout, model) = model::load(path).with_context(|| format!("loading {}", path.display()))?;
    let style = PageStyle::a4_10mm();
    let page = render_page(&layout, &model, &style, opts)?;
    let svg = svg::to_svg(&page);
    Ok((page, svg))
}

/// Everything the command line can change.
pub struct Task {
    pub input: PathBuf,
    pub output: PathBuf,
    pub opts: RenderOptions,
}

/// Parse argv (without the program name) into a [Task].
pub fn parse_args(argv: &[String]) -> Result<Option<Task>> {
    let mut input: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut opts = RenderOptions::default();
    let mut i = 0;
    while i < argv.len() {
        let a = argv[i].as_str();
        match a {
            "--help" | "-h" => {
                print_usage();
                return Ok(None);
            }
            "--page" => {
                i += 1;
                let v = argv.get(i).context("--page needs a number")?;
                opts.page = v.trim().parse().context("--page wants a non-negative integer")?;
            }
            "--system" => {
                i += 1;
                let v = argv.get(i).context("--system needs a number")?;
                opts.only_system = Some(v.trim().parse().context("--system wants an integer")?);
            }
            "--tab" => opts.staff = StaffChoice::Tab,
            "--staff" => {
                i += 1;
                opts.staff = match argv.get(i).map(|s| s.as_str()) {
                    Some("tab") => StaffChoice::Tab,
                    Some("notation") => StaffChoice::Notation,
                    Some("auto") => StaffChoice::Auto,
                    other => anyhow::bail!("--staff wants auto|tab|notation, got {:?}", other),
                };
            }
            "--no-bar-numbers" => opts.bar_numbers = false,
            "--track" => {
                i += 1;
                opts.track = argv
                    .get(i)
                    .and_then(|s| s.trim().parse::<usize>().ok())
                    .context("--track wants a 0-based track index, e.g. --track 1")?;
            }
            "--voice" => {
                i += 1;
                opts.voice = argv
                    .get(i)
                    .and_then(|s| s.trim().parse::<usize>().ok())
                    .context("--voice wants a 0-based voice index, e.g. --voice 1")?;
            }
            "--stretch" => {
                i += 1;
                opts.stretch = argv
                    .get(i)
                    .and_then(|s| s.trim().parse::<f64>().ok())
                    .filter(|f| f.is_finite() && *f > 0.0)
                    .context("--stretch wants a positive factor, e.g. 1.6")?;
            }
            "--tab-spacing" => {
                i += 1;
                opts.tab_spacing_mm = argv
                    .get(i)
                    .and_then(|s| s.trim().parse::<f64>().ok())
                    .context("--tab-spacing wants millimetres")?;
            }
            "--system-gap" => {
                i += 1;
                opts.system_gap_mm = argv
                    .get(i)
                    .and_then(|s| s.trim().parse::<f64>().ok())
                    .context("--system-gap wants millimetres")?;
            }
            other if other.starts_with("--") => {
                anyhow::bail!("unknown option {}", other);
            }
            _ => {
                if input.is_none() {
                    input = Some(PathBuf::from(a));
                } else if output.is_none() {
                    output = Some(PathBuf::from(a));
                } else {
                    anyhow::bail!("unexpected argument {}", a);
                }
            }
        }
        i += 1;
    }
    let input = input.context("usage: gp-render <in.gp|in.gpx> <out.svg> [--page N] [--system N]")?;
    let output = output.unwrap_or_else(|| PathBuf::from("out.svg"));
    Ok(Some(Task { input, output, opts }))
}

/// The whole command line, so gp-cli can do: gp_render::run_cli(&args).
pub fn run_cli(argv: &[String]) -> Result<i32> {
    let Some(task) = parse_args(argv)? else {
        return Ok(0);
    };
    let (page, svg) = render(&task.input, &task.opts)?;
    if let Some(dir) = task.output.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir).ok();
        }
    }
    std::fs::write(&task.output, svg.as_bytes())
        .with_context(|| format!("writing {}", task.output.display()))?;
    eprintln!(
        "{}: page {} -> {} ({} systems, {:.4} x {:.4} mm, staff={})",
        task.input.display(),
        task.opts.page,
        task.output.display(),
        page.systems.len(),
        page.width_mm,
        page.height_mm,
        if page.staff.tab { "tab" } else { "notation" }
    );
    Ok(0)
}

fn print_usage() {
    eprintln!("usage: gp-render <in.gp|in.gpx> <out.svg> [--page N] [--system N]");
    eprintln!("       [--staff auto|tab|notation] [--track N] [--voice N] [--tab-spacing MM] [--system-gap MM]");
    eprintln!("       [--no-bar-numbers]");
}

// ---------------------------------------------------------------------------
// Player: every page of the score in one self-contained HTML file.
// ---------------------------------------------------------------------------

/// Horizontal stretch the player uses by default. Choosen by measuring: at the
/// calibrated 190 mm body a 16th-note run gets about 2.5 mm per slot while a
/// two-digit fret is ~3 mm wide, so they touch. 1.6 gives 4.0 mm and keeps the
/// page inside two screen widths.
pub const PLAYER_DEFAULT_STRETCH: f64 = 1.6;

/// A `gp player` job.
pub struct PlayerTask {
    pub input: PathBuf,
    pub output: PathBuf,
    pub opts: RenderOptions,
}

/// Render every page and build the player page in memory.
///
/// Pages are rendered one at a time (each `Page` holds exactly one page) and
/// concatenated, which is why a stop's `page` number is just the loop index.
///
/// Returns `(html, pages, stops)`.
pub fn render_player_html(task: &PlayerTask) -> Result<(String, usize, usize)> {
    let (layout, model) = model::load(&task.input)
        .with_context(|| format!("loading {}", task.input.display()))?;
    let style = PageStyle::a4_10mm();

    let mut pages: Vec<Page> = Vec::new();
    let mut svgs: Vec<player::PageSvg> = Vec::new();
    // 200 pages is a guard against a score whose pagination never terminates;
    // a real score needs tens at most.
    for page in 0..200usize {
        let mut opts = task.opts.clone();
        opts.page = page;
        opts.all_pages = false;
        opts.only_system = None;
        let p = render_page(&layout, &model, &style, &opts)?;
        if p.systems.is_empty() {
            break;
        }
        svgs.push(player::PageSvg {
            index: page,
            svg: svg::to_svg(&p),
        });
        pages.push(p);
    }
    anyhow::ensure!(!pages.is_empty(), "no pages rendered");

    let playback = Playback {
        track: task.opts.track,
        voice: task.opts.voice,
    };
    let timeline = timeline::build_with(&layout, &pages, playback)?;
    let staff = if pages[0].staff.tab { "tab" } else { "notation" };
    let title = task
        .input
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "score".to_string());
    let source = task.input.display().to_string();
    let tag = track_tag(&layout, playback);
    let extras = timeline_notes(&timeline);

    let html = player::to_html(&title, &source, &timeline, &svgs, staff, &tag, &extras)?;
    Ok((html, pages.len(), timeline.stops.len()))
}

/// "轨 2 Clean Guitar · 声部 2" — what the page header says it is showing.
pub fn track_tag(layout: &gp_layout::Score, playback: Playback) -> String {
    let name = layout
        .tracks
        .get(playback.track)
        .and_then(|t| t.name.as_deref())
        .unwrap_or("");
    let mut tag = format!("轨 {} ", playback.track + 1);
    if !name.is_empty() {
        tag.push_str(name);
        tag.push(' ');
    }
    if playback.voice > 0 {
        tag.push_str(&format!("· 声部 {} ", playback.voice + 1));
    }
    tag.trim_end().to_string()
}

/// What the transport did that a reader would not guess, for the page header:
/// `32 小节 → 36 个（反复已展开）` when repeats were unfolded.
pub fn timeline_notes(timeline: &timeline::Timeline) -> String {
    if timeline.is_unrolled() {
        format!(
            "{} 小节 → {} 个（反复已展开）",
            timeline.master_bars,
            timeline.order.len()
        )
    } else {
        String::new()
    }
}

/// Render every page and write the player page to `task.output`.
pub fn render_player(task: &PlayerTask) -> Result<(String, usize, usize)> {
    let (html, n_pages, n_stops) = render_player_html(task)?;
    if let Some(dir) = task.output.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir).ok();
        }
    }
    std::fs::write(&task.output, html.as_bytes())
        .with_context(|| format!("writing {}", task.output.display()))?;
    Ok((task.input.display().to_string(), n_pages, n_stops))
}

/// `gp player <in> <out.html> [--page N] [--staff ...]`
pub fn player_argv(argv: &[String]) -> Result<()> {
    let mut input: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut opts = RenderOptions::default();
    // The player is for reading at a music stand, not for matching GP8's
    // millimetres: our glyph approximations collide on 16th-note runs at the
    // calibrated 190 mm body, so the default is widened. `--stretch 1` restores
    // the exact geometry the oracle gates verify.
    opts.stretch = PLAYER_DEFAULT_STRETCH;
    let mut i = 0;
    while i < argv.len() {
        let a = argv[i].as_str();
        match a {
            "--help" | "-h" => {
                player_usage();
                return Ok(());
            }
            "--staff" => {
                i += 1;
                opts.staff = match argv.get(i).map(|s| s.as_str()) {
                    Some("tab") => StaffChoice::Tab,
                    Some("notation") => StaffChoice::Notation,
                    Some("auto") => StaffChoice::Auto,
                    other => anyhow::bail!("--staff wants auto|tab|notation, got {:?}", other),
                };
            }
            "--tab" => opts.staff = StaffChoice::Tab,
            "--no-bar-numbers" => opts.bar_numbers = false,
            "--track" => {
                i += 1;
                opts.track = argv
                    .get(i)
                    .and_then(|s| s.trim().parse::<usize>().ok())
                    .context("--track wants a 0-based track index, e.g. --track 1")?;
            }
            "--voice" => {
                i += 1;
                opts.voice = argv
                    .get(i)
                    .and_then(|s| s.trim().parse::<usize>().ok())
                    .context("--voice wants a 0-based voice index, e.g. --voice 1")?;
            }
            "--stretch" => {
                i += 1;
                opts.stretch = argv
                    .get(i)
                    .and_then(|s| s.trim().parse::<f64>().ok())
                    .filter(|f| f.is_finite() && *f > 0.0)
                    .context("--stretch wants a positive factor, e.g. 1.6")?;
            }
            other if other.starts_with("--") => anyhow::bail!("unknown option {}", other),
            _ => {
                if input.is_none() {
                    input = Some(PathBuf::from(a));
                } else if output.is_none() {
                    output = Some(PathBuf::from(a));
                } else {
                    anyhow::bail!("unexpected argument {}", a);
                }
            }
        }
        i += 1;
    }
    let input = input.context(
        "usage: gp player <in.gp|in.gpx> <out.html> [--staff auto|tab|notation] [--track N] [--voice N]",
    )?;
    let output = output.unwrap_or_else(|| PathBuf::from("player.html"));
    let task = PlayerTask { input, output, opts };
    let (source, n_pages, n_stops) = render_player(&task)?;
    eprintln!(
        "{}: {} page(s), {} beat(s) -> {}",
        source,
        n_pages,
        n_stops,
        task.output.display()
    );
    Ok(())
}

fn player_usage() {
    eprintln!("usage: gp player <in.gp|in.gpx> <out.html> [--staff auto|tab|notation] [--track N] [--voice N]");
    eprintln!("       [--no-bar-numbers]");
    eprintln!("       单文件播放器：内联 SVG + 走针，双击即可打开，不联网、不出声。");
}

/// `gp serve [--port N] [--root DIR]... [--open]`
pub fn serve_argv(argv: &[String]) -> Result<()> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut port: u16 = 7801;
    let mut open = false;
    let mut i = 0;
    while i < argv.len() {
        let a = argv[i].as_str();
        match a {
            "--help" | "-h" => {
                serve_usage();
                return Ok(());
            }
            "--port" | "-p" => {
                i += 1;
                port = argv
                    .get(i)
                    .and_then(|s| s.trim().parse::<u16>().ok())
                    .context("--port wants 1..65535")?;
            }
            "--root" | "-r" => {
                i += 1;
                roots.push(PathBuf::from(
                    argv.get(i).context("--root needs a directory")?,
                ));
            }
            "--open" => open = true,
            other if other.starts_with("--") => anyhow::bail!("unknown option {}", other),
            other => roots.push(PathBuf::from(other)),
        }
        i += 1;
    }
    if roots.is_empty() {
        // Default to the workspace's own corpus, which is what the CLI is used
        // from; falling back to the current directory keeps `gp serve` useful
        // from anywhere.
        let here = std::env::current_dir()?;
        for cand in ["samples", "out"] {
            let p = here.join(cand);
            if p.is_dir() {
                roots.push(p);
            }
        }
        if roots.is_empty() {
            roots.push(here);
        }
    }
    serve::serve(serve::ServeOptions { roots, port, open })
}

fn serve_usage() {
    eprintln!("usage: gp serve [--port N] [--root DIR]... [--open]");
    eprintln!("       本地网页 UI（只绑 127.0.0.1）：列目录里的谱 → 点开就是播放器。");
    eprintln!("       默认端口 7801；不给 --root 时自动用 ./samples 和 ./out。");
}
