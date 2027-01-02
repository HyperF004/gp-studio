#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! GP Studio - native Rust desktop UI for reading and practising Guitar Pro scores.
//!
//! The application is a single native process: eframe/egui draws the window,
//! resvg rasterises the Rust SVG pages, and RustySynth + cpal render a
//! multi-timbral SoundFont mix. There is no HTTP server and no browser shell.

mod chord_diagram;
mod editor;
mod mcp;
mod mcp_protocol;
mod audio;
#[cfg(windows)]
mod asio_input;
mod auto_mix;
mod cabinet;
mod facet;
mod score_delay;
mod fast_pedal;
mod geoff;
mod harmonics;
mod linein;
mod overtones;
mod pedalhost;
mod pick_noise;
mod plugins;
mod preferences;
mod preset;
mod recording;
mod score;
mod soundfont;
mod steel_string;
mod ui_theme;
mod ui_widgets;
mod ui_shell;
mod ui_panels;
mod view;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32};
use score::{DocInfo, LoadedDoc, StaffView, TrackAudio, TrackNote};

const TRACK_COLORS: [Color32; 8] = [
    Color32::from_rgb(228, 162, 98),
    Color32::from_rgb(127, 167, 217),
    Color32::from_rgb(127, 200, 169),
    Color32::from_rgb(219, 143, 166),
    Color32::from_rgb(180, 155, 222),
    Color32::from_rgb(219, 136, 112),
    Color32::from_rgb(121, 190, 205),
    Color32::from_rgb(196, 186, 130),
];

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("GP Studio - native Guitar Pro reader and multi-track practice player");
        println!("usage: gp-studio [score.gp|score.gpx|score.gpif]");
        return Ok(());
    }
    let start = args.into_iter().find(|a| !a.starts_with("--")).map(PathBuf::from);
    let icon = image::load_from_memory(include_bytes!("../../../assets/gp-studio-logo-v3.ico"))
        .expect("embedded GP Studio icon")
        .into_rgba8();
    let (width, height) = icon.dimensions();
    let logo = egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &icon);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(egui::IconData { rgba: icon.into_raw(), width, height })
            .with_title("GP Studio")
            .with_inner_size([1320.0, 760.0])
            .with_min_inner_size([1100.0, 680.0]),
        ..Default::default()
    };
    eframe::run_native("GP Studio", options, Box::new(move |cc| Ok(Box::new(GpStudio::new(cc, start, logo)))))
}

fn fmt_time(secs: f64) -> String {
    let s = secs.max(0.0);
    let m = (s / 60.0).floor() as i64;
    let r = s - m as f64 * 60.0;
    format!("{m}:{r:04.1}")
}

fn library_file() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|p| PathBuf::from(p).join("Library/Application Support/GPStudio").join("library.json"))
}

fn load_library() -> Vec<DocInfo> {
    let Some(path) = library_file() else { return Vec::new(); };
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new(); };
    serde_json::from_str::<Vec<DocInfo>>(&text).unwrap_or_default()
}

fn save_library(items: &[DocInfo]) {
    let Some(path) = library_file() else { return; };
    if let Some(dir) = path.parent() { let _ = std::fs::create_dir_all(dir); }
    if let Ok(text) = serde_json::to_string_pretty(items) { let _ = std::fs::write(path, text); }
}

/// Decibels to linear gain for the Facet bus compensation slider.
pub(crate) fn db_to_linear(db: f32) -> f32 {
    (10.0f32).powf(db / 20.0)
}

fn lower_note(notes: &[TrackNote], t: f64) -> usize {
    let mut lo = 0usize;
    let mut hi = notes.len();
    while lo < hi {
        let mid = (lo + hi) / 2;
        if notes[mid].start < t - 1e-6 { lo = mid + 1; } else { hi = mid; }
    }
    lo
}

/// Dedicated GM channel for damped/dead guitar notes. Channel 15 is reserved
/// from track allocation and carries program 28 (Muted Guitar), so an x-note
/// stays audible without changing the track's own instrument or channel state.
const DEAD_NOTE_CHANNEL: i32 = 15;

/// General MIDI channel for a track. Channel 9 is percussion and channel 15 is
/// reserved for dead-note attacks; the remaining channels are assigned
/// round-robin so ordinary tracks keep their own program and mixer settings.
fn channel_for(index: usize, drum: bool) -> i32 {
    if drum {
        9
    } else if index < 9 {
        index as i32
    } else {
        let mut ch = ((index + 1) % 16) as i32;
        while ch == 9 || ch == DEAD_NOTE_CHANNEL {
            ch = (ch + 1) % 16;
        }
        ch
    }
}

/// How consecutive chord attacks are brushed by the automatic strummer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StrumMode {
    /// Down, up, down, … for each multi-note attack on the track.
    Alternate,
    /// Low string to high string every time.
    Down,
    /// High string to low string every time.
    Up,
}

impl StrumMode {
    pub(crate) fn label(self) -> &'static str {
        match self { Self::Alternate => "交替", Self::Down => "下扫", Self::Up => "上扫" }
    }
    fn down(self, chord_ordinal: usize) -> bool {
        match self { Self::Alternate => chord_ordinal % 2 == 0, Self::Down => true, Self::Up => false }
    }
}

/// General MIDI guitar programs (nylon/steel/jazz/clean/muted/overdrive/
/// distortion/harmonics). Bass and keyboard tracks keep their block attacks.
fn is_strummable_program(program: u8) -> bool {
    matches!(program, 24..=31)
}

fn is_strum_chord(note: &TrackNote) -> bool {
    note.pitches.iter().filter(|p| !p.dead).count() >= 2
}

/// Per-pitch (delay in real output seconds, velocity gain) for one chord.
/// Rank 0 is the first plucked string. A downstroke starts at the lowest MIDI
/// pitch and a upstroke at the highest. The first string carries full velocity
/// and subsequent strings taper gently (about -1.4 dB across six strings).
/// For very short chords the interval is capped so the roll never consumes
/// more than 45% of the written duration.
fn strum_pitch_plan(
    note: &TrackNote,
    enabled: bool,
    down: bool,
    gap_ms: f32,
    speed: f64,
    dur_secs: f64,
) -> Vec<(f64, f32)> {
    let mut plan = vec![(0.0, 1.0); note.pitches.len()];
    let mut order: Vec<usize> = note.pitches.iter().enumerate()
        .filter(|(_, p)| !p.dead)
        .map(|(i, _)| i)
        .collect();
    let count = order.len();
    if !enabled || count < 2 {
        return plan;
    }
    order.sort_by_key(|&i| note.pitches[i].midi);
    let raw_step = gap_ms.max(0.0) as f64 / 1000.0 / speed.max(0.1);
    let capped_step = dur_secs.max(0.05) / (count - 1) as f64 * 0.45;
    let step = raw_step.min(capped_step);
    for (ascending_rank, &pitch_index) in order.iter().enumerate() {
        let rank = if down { ascending_rank } else { count - 1 - ascending_rank };
        let delay = rank as f64 * step;
        let gain = 1.0 - 0.14 * rank as f32 / (count - 1) as f32;
        plan[pitch_index] = (delay, gain);
    }
    plan
}

/// Give tracks that contain bends a secondary MIDI channel carrying the same
/// program/volume/pan. Pitch bend is channel-wide in General MIDI, so isolating
/// bent tracks keeps their bends from detuning ordinary accompaniment notes.
/// MIDI pitch wheel value for a GPIF bend percentage. Bend channels are set
/// to a ±12 semitone range (RPN 0), so one GPIF unit is always 0.02 semitone:
/// 50% = +1 st, 100% = +2 st (full), 150% = +3 st. Using a wide range keeps
/// three-semitone bends reachable while the 14-bit wheel stays sub-cent accurate.
pub(crate) const BEND_RANGE_SEMITONES: f32 = 12.0;
fn push_pitch_bend(batch: &mut Vec<audio::MidiBatchEvent>, ch: i32, percent: f32, at_secs: f64, lane: u16) {
    let semitones = percent * 0.02;
    let norm = (semitones / BEND_RANGE_SEMITONES).clamp(-1.0, 1.0);
    let raw = (8192.0 + norm * 8191.0).round().clamp(0.0, 16383.0) as i32;
    batch.push(audio::MidiBatchEvent { channel: ch, command: 0xE0, data1: raw & 0x7F, data2: raw >> 7, at_secs: at_secs.max(0.0), note_id: 0, lane });
}

/// Convert a GPIF bend shape (origin -> middle plateau -> destination, with
/// offsets in percent of the beat) into a smooth stream of pitch-bend messages.
/// `start_at` is absolute transport-epoch time in output-timeline seconds.
fn schedule_bend_curve(batch: &mut Vec<audio::MidiBatchEvent>, ch: i32, bend: &gp_render::model::BendData, start_at: f64, beat_sec: f64, lane: u16) {
    let mut points = [
        (bend.origin_offset, bend.origin),
        (bend.middle_offset1, bend.middle),
        (bend.middle_offset2, bend.middle),
        (bend.dest_offset, bend.dest),
    ];
    points.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    // Starting pitch (handles pre-bends and bends that begin after the attack).
    push_pitch_bend(batch, ch, bend.origin, start_at, lane);
    let mut prev_t = 0.0f32;
    let mut prev_v = bend.origin;
    for (t_raw, v) in points {
        let t = t_raw.clamp(0.0, 100.0).max(prev_t);
        if (v - prev_v).abs() < 0.01 && t <= prev_t {
            continue;
        }
        let span = ((t - prev_t) as f64 / 100.0 * beat_sec).max(0.0);
        let steps = if (v - prev_v).abs() < 0.01 { 1 } else { (span / 0.005).ceil().max(2.0) as usize };
        let steps = steps.min(256);
        for i in 1..=steps {
            let f = i as f32 / steps as f32;
            let value = prev_v + (v - prev_v) * f;
            let when = start_at + (prev_t + (t - prev_t) * f) as f64 / 100.0 * beat_sec;
            push_pitch_bend(batch, ch, value, when, lane);
        }
        prev_t = t;
        prev_v = v;
    }
}

/// A fretted string tends to rise under finger pressure and relax back
/// towards the fret. Keep the attack clear and let the wrist build speed.
fn schedule_vibrato_curve(
    batch: &mut Vec<audio::MidiBatchEvent>, ch: i32, vibrato: gp_render::model::Vibrato,
    start_at: f64, end_at: f64, lane: u16, bend: Option<(&gp_render::model::BendData, f64)>,
) {
    use std::f64::consts::TAU;
    let (depth, hz) = match vibrato {
        gp_render::model::Vibrato::Slight => (0.24, 4.85),
        gp_render::model::Vibrato::Wide => (0.54, 5.85),
        gp_render::model::Vibrato::None => return,
    };
    let span = end_at - start_at;
    if span <= 0. { return; }
    // Use the written bend as the moving reference pitch. Never run two
    // competing wheel streams on the same channel.
    let mut baseline = Vec::new();
    if let Some((curve, beat)) = bend {
        schedule_bend_curve(&mut baseline, ch, curve, start_at, beat, lane);
    }
    let wheel = |e: &audio::MidiBatchEvent| {
        ((e.data2 << 7 | e.data1) - 8192) as f64 * BEND_RANGE_SEMITONES as f64 / 8191.
    };
    let mut segment = 0;
    let ease = |x: f64| {
        let x = x.clamp(0., 1.);
        x * x * (3. - 2. * x)
    };
    // Wrist motion follows real seconds even during slow practice. Bound
    // event count for long ties without stopping halfway through a note.
    let steps = (span * hz * 42.).ceil().clamp(1., 8192.) as usize;
    let mut phase: f64 = 0.;
    let dt = span / steps as f64;
    let mut previous = None;
    for i in 0..=steps {
        let t = i as f64 * dt;
        let at = if i == steps { end_at } else { start_at + t };
        let mut base = 0.;
        let mut room = 1.;
        if !baseline.is_empty() {
            while segment + 1 < baseline.len() && baseline[segment + 1].at_secs <= at {
                segment += 1;
            }
            let left = &baseline[segment];
            base = wheel(left);
            if let Some(right) = baseline.get(segment + 1) {
                let width = right.at_secs - left.at_secs;
                let delta = wheel(right) - base;
                base += delta * ((at - left.at_secs) / width).clamp(0., 1.);
                room = 1. / (1. + (delta / width / 5.).powi(2));
            }
        }
        let attack = ease((t - 0.052) / 0.195);
        let release = ease((span - t) / 0.095);
        let pressure = 0.92 + 0.055 * (TAU * 0.91 * t).sin() + 0.025 * (TAU * 1.73 * t).sin();
        let wave = 0.42 - 0.58 * phase.cos();
        let offset = wave * depth * pressure * attack * release * room;
        let percent = ((base + offset) * 50.) as f32;
        if i == steps || previous != Some(percent) {
            push_pitch_bend(batch, ch, percent, at, lane);
            previous = Some(percent);
        }
        let drift = 0.044 * (TAU * 0.72 * t).sin() + 0.022 * (TAU * 1.36 * t).sin();
        phase += TAU * hz * dt * (0.86 + 0.14 * ease(t / 0.38) + drift);
    }
}

fn assign_bend_channels(mix: &mut [MixTrack]) {
    let mut used: Vec<i32> = mix.iter().enumerate().map(|(i, t)| channel_for(i, t.drum)).collect();
    for (i, track) in mix.iter_mut().enumerate() {
        track.bend_channel = None;
        if track.drum {
            continue;
        }
        let has_bend = track.notes.iter().any(|n| n.pitches.iter().any(|p| {
            p.bend.is_some() || (p.vibrato != gp_render::model::Vibrato::None && !p.dead)
        }));
        if !has_bend {
            continue;
        }
        let primary = channel_for(i, false);
        let free = (0..16).find(|c| *c != 9 && *c != DEAD_NOTE_CHANNEL && !used.contains(c));
        if let Some(ch) = free {
            used.push(ch);
            track.bend_channel = Some(ch);
        } else {
            track.bend_channel = Some(primary);
        }
    }
    // Give each track its first auxiliary channel before allocating extras.
    for track in mix {
        track.vibrato_channel = None;
        if track.bend_channel.is_none() { continue; }
        let mut bend = false;
        let mut vibrato = false;
        for pitch in track.notes.iter().flat_map(|n| &n.pitches) {
            bend |= pitch.bend.is_some();
            vibrato |= pitch.bend.is_none() && !pitch.dead && pitch.vibrato != gp_render::model::Vibrato::None;
            if bend && vibrato {
                if let Some(ch) = (0..16).find(|c| *c != 9 && *c != DEAD_NOTE_CHANNEL && !used.contains(c)) {
                    used.push(ch);
                    track.vibrato_channel = Some(ch);
                }
                break;
            }
        }
    }
}

#[derive(Clone)]
struct MixTrack {
    realistic: bool,
    staff: StaffView,
    default_staff: StaffView,
    name: String,
    notes: std::sync::Arc<[TrackNote]>,
    program: u8,
    drum: bool,
    instrument: String,
    mute: bool,
    solo: bool,
    volume: f32,
    pan: f32,
    /// Included in the engraved multi-track score view.
    visible: bool,
    /// Auxiliary MIDI channel used only for bent pitches of this track.
    bend_channel: Option<i32>,
    /// Separate GM wheel for a vibrating string alongside a bent string.
    vibrato_channel: Option<i32>,
}

impl MixTrack {
    fn pitch_channel(&self, p: &score::TrackPitch, primary: i32, isolated_lane: bool) -> i32 {
        if p.dead { return DEAD_NOTE_CHANNEL; }
        if p.bend.is_none() && p.vibrato == gp_render::model::Vibrato::None { return primary; }
        // Facet and Geoff each own a private 16-channel engine per track.
        // Reserve one wheel per physical string, skipping the dry channel.
        if isolated_lane {
            let string = i32::from(p.guitar.string());
            return string + i32::from(string >= primary);
        }
        if p.bend.is_none() {
            if let Some(ch) = self.vibrato_channel { return ch; }
        }
        self.bend_channel.unwrap_or(primary)
    }

    fn display_staff(&self) -> StaffView {
        match (self.default_staff, self.staff) {
            (StaffView::Tab, s @ (StaffView::Tab | StaffView::Notation | StaffView::Dual)) => s,
            (default, _) => default,
        }
    }

    fn from_audio(audio: &TrackAudio, old: Option<&MixTrack>) -> Self {
        let mut track = Self {
            realistic: old.map_or_else(|| !audio.drum && facet::is_electric_guitar_program(audio.program), |t| t.realistic),
            staff: old.map_or(StaffView::Auto, |t| t.staff),
            default_staff: StaffView::instrument("", audio.program, audio.drum, ""),
            name: String::new(),
            notes: audio.notes.clone(),
            program: audio.program,
            drum: audio.drum,
            instrument: audio.instrument.clone(),
            mute: false,
            solo: false,
            volume: 0.8,
            pan: 0.5,
            visible: false,
            bend_channel: None, vibrato_channel: None,
        };
        if let Some(o) = old {
            track.program = o.program;
            track.drum = o.drum;
            track.instrument = o.instrument.clone();
            track.mute = o.mute;
            track.solo = o.solo;
            track.volume = o.volume;
            track.pan = o.pan;
            track.visible = o.visible;
        }
        track
    }

    fn audible(&self, any_solo: bool) -> bool {
        !self.mute && (!any_solo || self.solo)
    }
}

struct PreparedTrack {
    diagrams: Vec<Vec<chord_diagram::Placement>>,
    height_mm: f64,
    bars: Vec<Vec<(usize, egui::Rect)>>,
    /// One slot per engraved row; `None` until that row's pixels have been
    /// uploaded (`poll_render` budgets uploads per frame, and the paint
    /// loop already falls back to a placeholder for missing rows).
    textures: Vec<Option<egui::TextureHandle>>,
    /// Packed live-frame atlases. Empty for the settled per-row revision.
    atlas: Vec<Option<egui::TextureHandle>>,
    /// Row -> (atlas chunk, normalised v0, v1) for a live frame.
    atlas_rows: Vec<Option<(usize, f32, f32)>>,
    timeline: gp_render::timeline::Timeline,
    /// Per-row staff extents `(top_mm, bottom_mm)`, computed once when the
    /// track arrives. The paint loop used to rescan every timeline stop of
    /// every track each repaint to rebuild these.
    staff_spans: Vec<Option<(f64, f64)>>,
}

/// One responsive layout revision. Track textures are uploaded as the worker
/// reports them; the revision becomes visible (and supplies playhead geometry)
/// as soon as the active track arrives, while the remaining tracks keep
/// filling in for instant zero-reload switching.
struct PreparedView {
    id: u64,
    /// A no-debounce active-track frame used while zooming. Final revisions
    /// include all visible tracks and replace this as the settled crisp view.
    is_live: bool,
    key: view::ViewKey,
    paper_width_pt: f32,
    total_width_mm: f64,
    rows_count: usize,
    tracks: Vec<Option<PreparedTrack>>,
    errors: Vec<Option<String>>,
    /// Engraved rows whose GPU upload is still pending. `poll_render`
    /// uploads a bounded number per frame (active track first) instead of
    /// the whole finished track in one vsync — that single-frame multi-MB
    /// upload (`ColorImage` copy + `load_texture` per row) was the
    /// open/zoom hitch.
    pending_rows: std::collections::VecDeque<(usize, usize, view::RenderedRow)>,
}

/// True only after every row of `track` in this revision owns a texture.
/// A freshly engraved revision is held off-screen until this passes, so a
/// zoom never swaps the complete old score for a wall of placeholders.
fn track_textures_ready(view: &PreparedView, track: usize) -> bool {
    view.tracks.get(track).and_then(|t| t.as_ref()).is_some_and(|t| {
        t.textures.len() == view.rows_count && t.textures.iter().all(Option::is_some)
    })
}

fn visible_textures_ready(view: &PreparedView, active: usize, mix: &[MixTrack]) -> bool {
    track_textures_ready(view, active)
        && mix.iter().enumerate().all(|(i, track)| !track.visible || track_textures_ready(view, i))
}

/// Detach a superseded revision's GPU handles instead of dropping them in one
/// burst. `GpStudio::poll_render` releases at most one retired handle per frame.
fn retire_view_textures(mut view: PreparedView, retired: &mut std::collections::VecDeque<egui::TextureHandle>) {
    for track in view.tracks.iter_mut().flatten() {
        for texture in track.textures.iter_mut() {
            if let Some(texture) = texture.take() {
                retired.push_back(texture);
            }
        }
        for texture in track.atlas.iter_mut() {
            if let Some(texture) = texture.take() {
                retired.push_back(texture);
            }
        }
    }
}

struct GpStudio {
    mcp: mcp::Bridge,
    logo: egui::TextureHandle,
    library: Vec<DocInfo>,
    current: Option<LoadedDoc>,
    mix: Vec<MixTrack>,
    track: usize,
    voice: usize,
    playing: bool,
    pos: f64,
    speed: f32,
    /// Song position and playback rate at the start of the current audio
    /// transport epoch. While playing, `pos = epoch_pos + audio_clock * epoch_speed`.
    epoch_pos: f64,
    epoch_speed: f64,
    /// Monotonic identity for scheduled note attacks; each note-on and its
    /// matching note-off carry the same id so repeated pitches never cross-kill.
    next_note_seq: u64,
    loop_on: bool,
    loop_bars: Option<(usize, usize)>,
    loop_segments: Vec<(f64, f64)>,
    drag_bars: Option<(usize, usize)>,
    follow: bool,
    metro: bool,
    sound: bool,
    /// Automatically brush guitar chords by staggering their note onsets.
    strum: bool,
    strum_ms: f32,
    strum_mode: StrumMode,
    volume: f32,
    subdiv: u32,
    zoom: f32,
    next_note: Vec<usize>,
    /// Cached auto-strum chord ordinal per track, valid for the note cursor
    /// in `strum_ordinal_for`. Recomputed only when a cursor is reset.
    strum_ordinals: Vec<usize>,
    strum_ordinal_for: Vec<usize>,
    clicks_subdiv: u32,
    last_tick: Instant,
    audio: audio::AudioEngine,
    error: Option<String>,
    about: bool,
    /// Settings window open + effect-chain editor target track.
    settings_open: bool,
    fx_track: Option<usize>,
    /// Pedalboard editor state: loaded panel-artwork textures by stem,
    /// the selected chain slot, library search text, and a transient
    /// "just added" highlight stem.
    fx_textures: std::collections::HashMap<String, egui::TextureHandle>,
    fx_selected_slot: Option<usize>,
    fx_search: String,
    fx_error: Option<String>,
    preset_import: Option<preset::Import>,
    follow_key: Option<(usize, usize)>,
    /// Plugin discovery, commands and the report window state.
    plugins: plugins::PluginPanel,
    /// Selected LINE-IN device.
    recorder: recording::Recorder,
    /// Playback dock and settings state.
    shell: ui_shell::ShellState,
    /// Persisted per-score mixer/view state.
    prefs: preferences::Preferences,
    /// When the last unsaved preference change landed. Saves are debounced
    /// (see `flush_preferences`): slider drags change the snapshot every
    /// frame, and the old code synchronously rewrote the whole JSON file —
    /// pretty-printed, unbounded history — on each of those frames.
    prefs_dirty_at: Option<Instant>,
    /// Adaptive, vector-at-device-resolution score engraver running off-thread.
    render: view::RenderService,
    /// Background score parser; the UI never blocks on a parse (see
    /// `score::ScoreLoader`). `opening` is the in-flight request id.
    loader: score::ScoreLoader,
    opening: Option<u64>,
    building: Option<PreparedView>,
    prepared: Option<PreparedView>,
    /// Last layout plan + its full input key. Playback repaints at 60 fps
    /// through identical inputs for minutes at a time; recomputing
    /// `plan_layout` (per-bar rhythm weights + line-break slices) every
    /// frame was the largest steady-state UI-thread cost. The key carries
    /// the score's layout `Arc` pointer plus the exact input bits, so a new
    /// score or any visible parameter change is always a miss.
    plan_cache: Option<((usize, usize, Vec<StaffView>, Option<usize>, u32, u32, u32), view::LayoutPlan)>,
    requested_layout: Option<view::ViewKey>,
    layout_changed_at: Option<Instant>,
    /// (layout revision, track) whose geometry currently drives the playhead.
    synced_view: Option<(u64, usize)>,
    /// Texture uploads are budgeted per egui frame, not per `poll_render` call
    /// (which runs twice each frame). One small row upload fits inside a vsync;
    /// a burst of half a dozen was the remaining slider-drag hitch.
    upload_frame: u64,
    uploads_this_frame: u8,
    /// Superseded/aborted revision textures waiting for a quiet, one-per-frame
    /// drop. Releasing dozens in the promotion frame caused a GL free burst.
    retired_textures: std::collections::VecDeque<egui::TextureHandle>,
}

impl GpStudio {
    fn new(cc: &eframe::CreationContext<'_>, start: Option<PathBuf>, logo: egui::ColorImage) -> Self {
        ui_theme::setup_look(&cc.egui_ctx);
        let audio = audio::AudioEngine::new();
        let prefs = preferences::load();
        let mut app = Self {
            logo: cc.egui_ctx.load_texture("gp-studio-logo", logo, egui::TextureOptions::LINEAR),
            library: load_library(),
            current: None,
            mix: Vec::new(),
            track: 0,
            voice: 0,
            playing: false,
            pos: 0.0,
            speed: 1.0,
            epoch_pos: 0.0,
            epoch_speed: 1.0,
            next_note_seq: 0,
            loop_on: false,
            loop_bars: None,
            loop_segments: Vec::new(),
            drag_bars: None,
            follow: true,
            metro: false,
            sound: true,
            strum: true,
            // A six-string distorted chord spans five gaps.  4 ms keeps the
            // attack audible without turning the chord into a 40 ms smear.
            strum_ms: 4.0,
            strum_mode: StrumMode::Alternate,
            volume: 0.68,
            subdiv: 1,
            zoom: 1.0,
            next_note: Vec::new(),
            strum_ordinals: Vec::new(),
            strum_ordinal_for: Vec::new(),
            clicks_subdiv: 1,
            last_tick: Instant::now(),
            audio,
            error: None,
            about: false,
            settings_open: false,
            fx_track: None,
            fx_textures: std::collections::HashMap::new(),
            fx_selected_slot: None,
            fx_search: String::new(),
            fx_error: None,
            preset_import: None,
            follow_key: None,
            plugins: plugins::PluginPanel::new(),
            recorder: Default::default(),
            shell: ui_shell::ShellState::default(),
            prefs,
            mcp: Default::default(),
            prefs_dirty_at: None,
            render: view::RenderService::new(),
            loader: score::ScoreLoader::new(),
            opening: None,
            plan_cache: None,
            building: None,
            prepared: None,
            requested_layout: None,
            layout_changed_at: None,
            synced_view: None,
            upload_frame: u64::MAX,
            uploads_this_frame: 0,
            retired_textures: std::collections::VecDeque::new(),
        };
        // Push the persisted Facet/pedal settings into the audio engine.
        app.apply_app_settings_to_audio();
        if let Some(path) = start {
            app.open_path(&cc.egui_ctx, &path);
        }
        app
    }

    /// Global Facet defaults only. Pedals belong to the loaded score.
    fn apply_app_settings_to_audio(&mut self) {
        let app = self.prefs.app.clone();
        self.audio.set_facet_enabled(app.facet_enabled);
        self.audio.set_facet_params(db_to_linear(app.facet_gain_db.clamp(-12.0, 12.0)), app.facet_release_ms);
        self.audio.set_auto_mix_amount(app.auto_mix_amount);
        self.audio.set_auto_mix(app.auto_mix);
        self.audio.set_overtone_amount(app.overtone_amount);
        self.audio.set_steel_string_amount(app.steel_string_amount);
        self.audio.set_pick_noise_amount(app.pick_noise_amount);
    }

    fn capture_pedal_settings(&mut self, lane: usize) {
        self.shell.board_preview = None;
        if !self.audio.lane_exists(lane) { return; }
        let board = preferences::TrackPedals {
            geoff: self.audio.uses_geoff(lane),
            slots: self.audio.pedal_slots(lane),
            cabinet: self.audio.cabinet_settings(lane).unwrap_or_default(),
            order: self.audio.pedal_chain_stems(lane),
            settings: self.audio.pedal_settings_snapshot(lane),
        };
        if lane == audio::LIVE_BOARD {
            self.prefs.linein_board = Some(board);
        } else if let Some(doc) = &self.current {
            let key = preferences::score_key(&doc.info.path);
            self.prefs.score_pedals.entry(key).or_default().insert(lane, board);
        }
    }

    fn open_dialog(&mut self, ctx: &egui::Context) {
        let picked = rfd::FileDialog::new()
            .set_title("打开乐谱或音色预设")
            .add_filter("乐谱与音色预设", &["gp", "gpx", "gpif", "gpfx", "cho", "chordpro"])
            .add_filter("GP Studio 音色预设", &["gpfx"])
            .add_filter("Guitar Pro", &["gp", "gpx", "gpif"])
            .add_filter("台湾谱", &["cho", "chordpro"])
            .pick_file();
        if let Some(path) = picked {
            self.open_path(ctx, &path);
        }
    }

    /// Queue a background parse. The result lands in `poll_open`; until then
    /// the previous document (if any) keeps showing, so opening a big score
    /// no longer freezes the window. A second open supersedes the first.
    fn open_path(&mut self, _ctx: &egui::Context, path: &Path) {
        if editor::chart_file(path) { self.open_chart(path);return; }
        if preset::is_preset(path) {
            self.open_preset(path, self.fx_track.unwrap_or(self.track));
            return;
        }
        self.pause();
        self.error = None;
        if !self.confirm_tab_discard() {return}
        self.opening = Some(self.loader.submit(path.to_path_buf()));
    }

    /// Install the newest finished parse, if any. Called once per frame.
    fn poll_open(&mut self, ctx: &egui::Context) {
        while let Some((id, result)) = self.loader.try_recv() {
            if self.opening != Some(id) {
                continue; // superseded by a newer open
            }
            self.opening = None;
            match result {
                Ok(doc) => {
                    self.track = 0;
                    self.voice = 0;
                    self.zoom = 1.0;
                    self.settings_open = false;
                    self.shell.editor.reset_tab();
                    self.install_doc(ctx, doc);
                    self.restore_score_preferences();
                }
                Err(e) => {
                    self.error = Some(e);
                }
            }
        }
        if self.opening.is_some() {
            // Keep the frame loop turning while a parse is in flight so the
            // result is picked up promptly and the spinner stays animated.
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
    }

    fn install_doc(&mut self, ctx: &egui::Context, doc: LoadedDoc) {
        self.shell.reset_dock();
        if !self.shell.editor.is_new_score() { self.info_upsert(&doc.info); }
        let title = doc.info.title.clone();
        let names = doc.info.tracks.clone();
        self.mix = doc.tracks_audio.iter().enumerate().map(|(i, a)| {
            let mut m = MixTrack::from_audio(a, None);
            m.name = names.get(i).cloned().unwrap_or_else(|| format!("轨道 {}", i + 1));
            let kind = doc.score_model.tracks.get(i).map_or("", |t| t.instrument_type.as_str());
            m.default_staff = StaffView::instrument(&m.name, a.program, a.drum, kind);
            m
        }).collect();
        if let Some(first) = self.mix.first_mut() { first.visible = true; }
        assign_bend_channels(&mut self.mix);
        self.fx_track = None;
        self.fx_selected_slot = None;
        self.fx_error = None;
        self.mcp.revision += 1;
        self.current = Some(doc);
        self.clear_loop();
        self.playing = false;
        self.pos = 0.0;
        self.next_note = vec![0; self.mix.len()];
        self.strum_ordinals = vec![0; self.mix.len()];
        self.strum_ordinal_for = vec![0; self.mix.len()];
        self.last_tick = Instant::now();
        self.follow_key = None;
        // A new document invalidates every pending/old texture revision.
        self.render.cancel_current();
        self.retire_building();
        self.retire_prepared();
        self.requested_layout = None;
        self.layout_changed_at = None;
        self.synced_view = None;
        self.restart_audio_epoch();
        self.apply_mix();
        self.rebuild_clicks();
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!("{title} - GP Studio")));
    }

    /// Apply saved mixer levels, timbre, mute/solo, shown tracks and view state
    /// for the score that was just opened. Unknown programs are ignored so an
    /// old settings file can never put the MIDI engine in a bad state.
    fn restore_score_preferences(&mut self) {
        let Some(path) = self.current.as_ref().map(|d| d.info.path.clone()) else { return; };
        let key = preferences::score_key(&path);
        let saved = self.prefs.scores.get(&key).cloned().unwrap_or_default();
        let names: Vec<String> = self.current.as_ref().map(|d| d.info.tracks.clone()).unwrap_or_default();
        for (i, track) in self.mix.iter_mut().enumerate() {
            if let Some(ts) = saved.tracks.get(&i) {
                if score::is_known_instrument(ts.program) {
                    track.program = ts.program;
                    track.instrument = if ts.instrument.trim().is_empty() {
                        score::instrument_label(ts.program).to_string()
                    } else {
                        ts.instrument.clone()
                    };
                }
                track.realistic = ts.realistic.unwrap_or_else(|| !track.drum && facet::is_electric_guitar_program(track.program));
                track.staff = ts.staff;
                track.mute = ts.mute;
                track.solo = ts.solo;
                if ts.volume.is_finite() { track.volume = ts.volume.clamp(0.0, 1.0); }
                if ts.pan.is_finite() { track.pan = ts.pan.clamp(0.0, 1.0); }
            }
        }
        if !self.mix.is_empty() {
            self.track = saved.active_track.unwrap_or(0).min(self.mix.len() - 1);
        } else { self.track = 0; }
        self.voice = saved.voice.unwrap_or(0).min(3);
        if let Some(z) = saved.zoom { if z.is_finite() { self.zoom = z.clamp(view::ZOOM_MIN, view::ZOOM_MAX); } }
        // Multi-track display is deliberately session-only and OFF by default.
        // Opening a score always starts in single-track mode: only the active
        // part is on the score until the user explicitly presses 「谱」.
        for (i, t) in self.mix.iter_mut().enumerate() { t.visible = i == self.track; }
        // Names always come from the score file, not from stale preferences.
        for (i, t) in self.mix.iter_mut().enumerate() {
            if let Some(n) = names.get(i) { t.name = n.clone(); }
            if t.drum { t.program = 0; }
        }
        assign_bend_channels(&mut self.mix);
        let slots: Vec<_> = self.mix.iter().map(|t| t.realistic).collect();
        let boards = self.prefs.score_pedals.get(&key);
        // Keep saved rigs available to LINE-IN even when playback uses MIDI.
        let rigs: Vec<_> = slots.iter().enumerate()
            .map(|(i, on)| *on || boards.is_some_and(|b| b.contains_key(&i))).collect();
        self.audio.load_score_lanes(&rigs, boards);
        // LINE-IN defaults to the active guitar track's real effects lane so
        // plugging in an instrument works with the visible rig immediately.
        // The input panel can still switch to another lane or direct monitor.
        let linein_lane = if slots.get(self.track).copied().unwrap_or(false) {
            Some(self.track)
        } else {
            slots.iter().position(|enabled| *enabled)
        };
        if self.audio.linein_params().effect_track != Some(audio::LIVE_BOARD) {
            self.audio.linein_set_effect_track(linein_lane);
        }
        self.restart_audio_epoch();
        self.apply_mix();
        self.reset_note_cursors();
    }

    fn info_upsert(&mut self, info: &DocInfo) {
        self.library.retain(|d| d.path != info.path);
        self.library.insert(0, info.clone());
        self.library.truncate(24);
        save_library(&self.library);
    }

    fn rebuild_clicks(&mut self) {
        let grid = self.current.as_ref().map(|doc| doc.timeline.clicks(self.subdiv)).unwrap_or_default();
        self.audio.set_click_grid(grid);
        self.clicks_subdiv = self.subdiv;
    }

    fn total(&self) -> f64 {
        self.current.as_ref().map(|d| d.timeline.total_sec).unwrap_or(0.0)
    }

    fn reset_note_cursors(&mut self) {
        self.next_note = self.mix.iter().map(|t| lower_note(&t.notes, self.pos)).collect();
        self.strum_ordinals = self.mix.iter().enumerate().map(|(ti, t)| {
            let next = self.next_note.get(ti).copied().unwrap_or(0);
            t.notes[..next.min(t.notes.len())].iter().filter(|n| is_strum_chord(n)).count()
        }).collect();
        self.strum_ordinal_for = self.next_note.clone();
    }

    /// Flush queued/sounding audio and start a fresh transport epoch anchored at
    /// the current song position and speed. Every `AudioEngine::clear` must be
    /// paired with this so the playhead and the audio clock share one origin.
    fn restart_audio_epoch(&mut self) {
        self.epoch_pos = self.pos;
        self.epoch_speed = self.speed.max(0.1) as f64;
        let end = self.loop_segment(self.pos).map_or(self.total(), |i| self.loop_segments[i].1);
        self.audio.restart_transport(self.playing.then_some((self.pos, self.epoch_speed, end)),
            self.metro, self.prefs.app.metro_volume);
        if self.playing && self.prefs.app.facet_enabled {
            if let Some(doc) = &self.current {
                for (i, track) in doc.score_model.tracks.iter().enumerate() {
                    if !track.delays.is_empty() && self.mix.get(i).is_some_and(|m| m.realistic) {
                        self.audio.set_score_delay(i, track, &doc.timeline, self.pos, self.epoch_speed);
                    }
                }
            }
        }
    }

    /// Push the current track programs, volumes and pans into the MIDI engine.
    ///
    /// One batched lock instead of ~150 individually locked inserts: during a
    /// volume/pan drag this runs every frame, and each old `midi()` call
    /// locked `AudioState` and position-searched the queue — a lock storm
    /// contending with the callback on the exact frames the user is dragging.
    fn apply_mix(&self) {
        self.audio.set_master_volume(self.volume * 0.95);
        let mut batch: Vec<audio::MidiBatchEvent> = Vec::with_capacity(16 + self.mix.len() * 22);
        let push = |batch: &mut Vec<audio::MidiBatchEvent>, ch: i32, cmd: i32, d1: i32, d2: i32, lane: u16| {
            batch.push(audio::MidiBatchEvent {
                channel: ch,
                command: cmd,
                data1: d1,
                data2: d2,
                at_secs: 0.0,
                note_id: 0,
                lane,
            });
        };
        // Percussion channel for drum tracks. Clicks use a separate sample bus.
        push(&mut batch, 9, 0xC0, 0, 0, audio::LANE_NONE);
        push(&mut batch, 9, 0xB0, 7, 127, audio::LANE_NONE);
        push(&mut batch, 9, 0xB0, 10, 64, audio::LANE_NONE);
        push(&mut batch, 9, 0xB0, 91, 18, audio::LANE_NONE);
        push(&mut batch, 9, 0xB0, 93, 12, audio::LANE_NONE);
        // Damped/dead guitar attacks use their own channel with GM Muted Guitar.
        push(&mut batch, DEAD_NOTE_CHANNEL, 0xC0, 28, 0, audio::LANE_NONE);
        push(&mut batch, DEAD_NOTE_CHANNEL, 0xB0, 7, 127, audio::LANE_NONE);
        push(&mut batch, DEAD_NOTE_CHANNEL, 0xB0, 10, 64, audio::LANE_NONE);
        push(&mut batch, DEAD_NOTE_CHANNEL, 0xB0, 91, 18, audio::LANE_NONE);
        push(&mut batch, DEAD_NOTE_CHANNEL, 0xB0, 93, 12, audio::LANE_NONE);
        for (i, t) in self.mix.iter().enumerate() {
            if t.drum && !(self.prefs.app.facet_enabled && t.realistic) { continue; }
            let primary = channel_for(i, false);
            let mut channels = vec![primary];
            if let Some(aux) = t.bend_channel {
                if aux != primary {
                    channels.push(aux);
                }
            }
            channels.extend(t.vibrato_channel);
            // Facet lane mirrors of the same state for electric-guitar
            // tracks (the lane engine ignores most, but ProgramChange
            // keeps the routing decision consistent if the user switches
            // the track's timbre back and forth).
            let lane: u16 = if self.prefs.app.facet_enabled && t.realistic {
                i as u16
            } else {
                audio::LANE_NONE
            };
            for ch in channels {
                push(&mut batch, ch, 0xC0, t.program as i32, 0, lane);
                push(&mut batch, ch, 0xB0, 7, (t.volume.clamp(0.0, 1.0) * 127.0).round() as i32, lane);
                push(&mut batch, ch, 0xB0, 10, (t.pan.clamp(0.0, 1.0) * 127.0).round() as i32, lane);
                push(&mut batch, ch, 0xB0, 91, 26, lane);
                push(&mut batch, ch, 0xB0, 93, 18, lane);
                // RPN 0: pitch-bend sensitivity = 12 semitones / 0 cents.
                push(&mut batch, ch, 0xB0, 101, 0, lane);
                push(&mut batch, ch, 0xB0, 100, 0, lane);
                push(&mut batch, ch, 0xB0, 6, BEND_RANGE_SEMITONES as i32, lane);
                push(&mut batch, ch, 0xB0, 38, 0, lane);
                // Centre the pitch wheel (8192 = LSB 0 / MSB 64) on every
                // resynchronisation so a stopped bend never leaves a channel detuned.
                push(&mut batch, ch, 0xE0, 0, 64, lane);
            }
        }
        self.audio.midi_batch(&batch);
    }

    /// Stop all voices, re-apply mixer state and restart scheduling at the
    /// current transport position. Used for seek, speed changes and mute/solo.
    fn resync_mix(&mut self) {
        self.restart_audio_epoch();
        self.apply_mix();
        self.reset_note_cursors();
        self.last_tick = Instant::now();
    }

    fn play(&mut self) {
        if self.current.is_none() || self.playing { return; }
        let total = self.total();
        if self.pos >= total - 1e-6 {
            self.pos = 0.0;
        }
        self.shell.editor.cancel_tail();
        self.playing = true;
        // Pausing clears everything that was queued inside the look-ahead
        // horizon. Rebuild the note cursors from the frozen position.
        self.reset_note_cursors();
        // New epoch: the playhead resumes from exactly where it stopped and the
        // synth gets its channel state back (clear() resets it).
        self.restart_audio_epoch();
        self.apply_mix();
        self.last_tick = Instant::now();
        self.follow_key = None;
    }

    fn pause(&mut self) {
        if self.playing {
            self.playing = false;
            self.restart_audio_epoch();
            self.apply_mix();
        }
    }

    fn clear_loop(&mut self) {
        self.loop_on = false;
        self.loop_bars = None;
        self.loop_segments.clear();
        self.audio.set_click_end(self.total());
        self.drag_bars = None;
    }

    fn select_loop(&mut self, a: usize, b: usize) {
        let Some(doc) = &self.current else { return };
        let (first, last) = (a.min(b), a.max(b));
        // Resolve each written measure once, even across repeat jumps.
        let mut written = vec![None; last - first + 1];
        for bar in &doc.timeline.bars {
            if (first..=last).contains(&bar.mb) {
                written[bar.mb-first].get_or_insert((bar.start_sec, bar.start_sec + bar.seconds));
            }
        }
        self.clear_loop();
        for (start, end) in written.into_iter().flatten() {
            if let Some((_, prev_end)) = self.loop_segments.last_mut() {
                if (*prev_end - start).abs() < 1e-7 {
                    *prev_end = end;
                    continue;
                }
            }
            self.loop_segments.push((start, end));
        }
        if let Some(&(start, _)) = self.loop_segments.first() {
            self.loop_on = true;
            self.loop_bars = Some((first, last));
            self.pos = start;
            self.follow_key = None;
            self.playing = false;
            self.resync_mix();
        }
    }

    fn loop_segment(&self, t: f64) -> Option<usize> {
        self.loop_segments.iter().position(|&(start, end)| start <= t && t < end)
    }

    fn seek_to(&mut self, t: f64) {
        self.shell.editor.cancel_tail();
        if self.loop_bars.is_some() && self.loop_segment(t).is_none() {
            self.clear_loop();
        }
        self.pos = t.clamp(0.0, self.total());
        self.reset_note_cursors();
        self.follow_key = None;
        self.last_tick = Instant::now();
        self.restart_audio_epoch();
        self.apply_mix();
    }

    fn reset_scheduling(&mut self) {
        self.reset_note_cursors();
        self.last_tick = Instant::now();
        self.restart_audio_epoch();
        self.apply_mix();
    }

    fn handle_keys(&mut self, ctx: &egui::Context) {
        if self.editor_keys(ctx) || ctx.egui_wants_keyboard_input() {return}
        let (ctrl_o, space, left, right, home, end) = ctx.input(|i| (
            i.modifiers.ctrl && i.key_pressed(egui::Key::O),
            i.key_pressed(egui::Key::Space),
            i.key_pressed(egui::Key::ArrowLeft),
            i.key_pressed(egui::Key::ArrowRight),
            i.key_pressed(egui::Key::Home),
            i.key_pressed(egui::Key::End),
        ));
        if ctrl_o {
            self.open_dialog(ctx);
            return;
        }
        if self.current.is_none() { return; }
        if space { if self.playing { self.pause(); } else { self.play(); } }
        if home { self.seek_to(0.0); }
        if end { self.pause(); let total = self.total(); self.seek_to(total); }
        if left || right {
            let Some(doc) = &self.current else { return; };
            let stops = &doc.timeline.stops;
            if stops.is_empty() { return; }
            let cur = doc.timeline.index_at(self.pos);
            let target = if right {
                (cur + 1).min(stops.len() - 1)
            } else if self.pos - stops[cur].t_sec > 0.12 {
                cur
            } else {
                cur.saturating_sub(1)
            };
            let t = stops[target].t_sec;
            self.seek_to(t);
        }
    }

    fn advance_playback(&mut self, ctx: &egui::Context) {
        if !self.playing { return; }
        let now = Instant::now();
        let total = self.total();
        if self.audio.running {
            // The audio clock is the transport master clock: the playhead moves by
            // exactly the frames the output callback has rendered. Scheduling from
            // this position keeps every note on the engine's own timeline, so a
            // note's release can never drift past the next attack of the same pitch.
            self.pos = self.epoch_pos + self.audio.transport_secs() * self.epoch_speed;
        } else {
            // No output stream: keep a silent wall-clock transport for the UI.
            let dt = now.duration_since(self.last_tick).as_secs_f64();
            self.pos += dt * self.speed as f64;
        }
        self.last_tick = now;
        if let Some(i) = self.loop_segment(self.epoch_pos) {
            if self.pos >= self.loop_segments[i].1 {
                let next = self.loop_segments[(i + 1) % self.loop_segments.len()].0;
                self.seek_to(next);
            }
        } else if self.pos >= total {
            if self.loop_on {
                self.pos = 0.0;
                for n in &mut self.next_note { *n = 0; }
                self.restart_audio_epoch();
                self.apply_mix();
            } else {
                self.pos = total;
                self.playing = false;
                self.restart_audio_epoch();
                self.apply_mix();
                return;
            }
        }
        self.schedule_audio();
        ctx.request_repaint_after(Duration::from_millis(16));
    }

    fn schedule_audio(&mut self) {
        if self.current.is_none() { return; }
        let speed = self.epoch_speed.max(0.1);
        let epoch_pos = self.epoch_pos;
        // Windowed scheduling: queue only the next few seconds and top up on
        // every UI frame (`advance_playback` runs this each repaint).
        //
        // The previous design queued the ENTIRE remaining song at epoch start
        // (`horizon = total + 1`), which made every queue operation O(song):
        // the lock-side sort, the O(N²) missed-note scan in `schedule_batch`,
        // and each control-message insert all scaled with total length, and
        // every seek/mute/speed change re-paid it while the callback waited
        // on the same lock. With a rolling ~5 s window anchored at the
        // *current playhead* the queue holds hundreds of events, so all of
        // it collapses, while events still carry absolute epoch timestamps.
        //
        // The anchor must be `self.pos`, NOT `epoch_pos`: `epoch_pos` is
        // fixed for the whole epoch, so a horizon derived from it freezes
        // after the first window fills — the cursors stop at the edge, no
        // further notes are ever queued, and playback goes silent a few
        // seconds in while the playhead keeps running. Anchoring at the
        // live playhead rolls the edge forward every frame.
        let end = self.loop_segment(epoch_pos).map_or(f64::INFINITY, |i| self.loop_segments[i].1);
        let horizon = (self.pos + speed * 5.0 + 1.0).min(end);
        let any_solo = self.mix.iter().any(|t| t.solo);
        let mut batch: Vec<audio::MidiBatchEvent> = Vec::new();
        let push = |batch: &mut Vec<audio::MidiBatchEvent>, note_id: u64, ch: i32, command: i32, data1: i32, data2: i32, at_secs: f64, lane: u16| {
            batch.push(audio::MidiBatchEvent { channel: ch, command, data1, data2, at_secs, note_id, lane });
        };
        for (ti, track) in self.mix.iter().enumerate() {
            let guitar = self.prefs.app.facet_enabled && track.realistic;
            let sampled = guitar && self.audio.uses_geoff(ti);
            let drum = track.drum && !guitar;
            if self.next_note.len() <= ti { continue; }
            let next = &mut self.next_note[ti];
            if !self.sound || !track.audible(any_solo) {
                while *next < track.notes.len() && track.notes[*next].start < horizon { *next += 1; }
                continue;
            }
            let ch = channel_for(ti, drum);
            let strum_track = self.strum && !drum && (guitar || is_strummable_program(track.program));
            // Keep down/up alternation anchored to the song's chord sequence,
            // even when playback is resumed halfway through it.
            let mut chord_ordinal = if strum_track {
                if self.strum_ordinal_for.get(ti) != Some(next) {
                    let ordinal = track.notes[..(*next).min(track.notes.len())].iter().filter(|n| is_strum_chord(n)).count();
                    if let Some(slot) = self.strum_ordinals.get_mut(ti) { *slot = ordinal; }
                    if let Some(slot) = self.strum_ordinal_for.get_mut(ti) { *slot = *next; }
                }
                self.strum_ordinals.get(ti).copied().unwrap_or(0)
            } else {
                0
            };
            while *next < track.notes.len() && track.notes[*next].start < horizon {
                let note = &track.notes[*next];
                *next += 1;
                // Absolute epoch-timeline seconds; the engine anchors all events
                // of this epoch to the same rendered-frame origin. A UI stall can
                // make a note late: play only its remaining tail, and skip notes
                // whose end already passed. Never turn a late short note into a
                // zero-length on/off pair (which sounded as a dropped note).
                let rel_start = (note.start - epoch_pos) / speed;
                let rel_end = ((note.start + note.dur).min(end) - epoch_pos) / speed;
                if rel_end <= 0.0 {
                    continue;
                }
                let at = rel_start.max(0.0);
                let dur = (rel_end - at).max(0.008);
                let velocity = if drum {
                    (104.0 * track.volume).round().clamp(1.0, 127.0) as i32
                } else {
                    100
                };
                // Explicit GP arpeggio always rolls the chord; explicit strokes also work with auto-strum off.
                let explicit_arpeggio = note.pitches.iter().find_map(|p| p.arpeggio);
                let explicit_pick = note.pitches.iter().find_map(|p| p.pick_stroke);
                let strum_chord = !drum && is_strum_chord(note) && (explicit_arpeggio.is_some() || explicit_pick.is_some() || strum_track);
                let downstroke = match (explicit_arpeggio, explicit_pick) {
                    (Some(gp_render::model::ArpeggioDirection::Down), _) => true,
                    (Some(gp_render::model::ArpeggioDirection::Up), _) => false,
                    (None, Some(gp_render::model::PickStroke::Down)) => true,
                    (None, Some(gp_render::model::PickStroke::Up)) => false,
                    (None, None) => self.strum_mode.down(chord_ordinal),
                };
                let plan = if strum_chord {
                    chord_ordinal += 1;
                    if let Some(slot) = self.strum_ordinals.get_mut(ti) { *slot = chord_ordinal; }
                    if let Some(slot) = self.strum_ordinal_for.get_mut(ti) { *slot = *next; }
                    let gap = if explicit_arpeggio.is_some() { self.strum_ms.max(18.0) } else { self.strum_ms };
                    strum_pitch_plan(note, true, downstroke, gap, speed, dur)
                } else {
                    Vec::new()
                };
                for (pi, pitch) in note.pitches.iter().enumerate() {
                    let lane: u16 = if (!pitch.dead || sampled)
                        && guitar
                    {
                        ti as u16
                    } else {
                        audio::LANE_NONE
                    };
                    let isolated = lane != audio::LANE_NONE && self.audio.meter_lanes.get(ti) == Some(&true);
                    let note_ch = track.pitch_channel(pitch, ch, isolated);
                    let velocity = if drum {
                        velocity
                    } else if pitch.dead {
                        // Channel 15 is shared, so the source track's level is
                        // carried by note velocity instead of its channel fader.
                        (velocity as f32 * pitch.velocity * track.volume.clamp(0.0, 1.0))
                            .round()
                            .clamp(1.0, 127.0) as i32
                    } else {
                        (velocity as f32 * pitch.velocity).round().clamp(1.0, 127.0) as i32
                    };
                    // Auto-strum only changes the attack/release timestamps and
                    // a gentle per-string velocity taper. Each pitch still keeps
                    // its own fresh note identity and its full written duration.
                    let (pitch_delay, velocity_gain) = plan.get(pi).copied().unwrap_or((0.0, 1.0));
                    let pitch_at = at + pitch_delay;
                    let pitch_end = pitch_at + dur;
                    if !pitch.dead{
                        pitch.expression.schedule(&mut batch,note_ch,lane,pitch_at,pitch_end);
                    }
                    let velocity = ((velocity as f32 * velocity_gain).round() as i32).clamp(1, 127);
                    let vibrato = pitch.vibrato != gp_render::model::Vibrato::None && !pitch.dead && pitch.trill.is_none();
                    let modulated = pitch.bend.is_some() || vibrato;
                    if vibrato {
                        schedule_vibrato_curve(&mut batch, note_ch, pitch.vibrato, pitch_at, pitch_end,
                            lane, pitch.bend.as_ref().map(|b| (b, pitch.beat_sec / speed)));
                    } else if let Some(bend) = &pitch.bend {
                        schedule_bend_curve(&mut batch, note_ch, bend, pitch_at, pitch.beat_sec / speed, lane);
                    }
                    // Every fresh segment gets its own identity. Trill returns and
                    // tremolo repetitions use that identity to release only the
                    // stroke they started, never the following one.
                    if let Some(trill) = pitch.trill.filter(|t| t.alternate as i32 != pitch.midi) {
                        let total = (pitch_end - pitch_at).max(0.01);
                        let step = (trill.step_sec / speed).max(0.02);
                        let count = ((total / step).ceil() as usize).clamp(1, 2048);
                        let step = total / count as f64;
                        for i in 0..count {
                            let s = pitch_at + i as f64 * step;
                            let e = if i + 1 == count { pitch_end } else { s + step };
                            let key = if i % 2 == 0 { pitch.midi } else { trill.alternate as i32 };
                            // After the initial pick the upper neighbour is a
                            // hammer-on and the return is a pull-off.
                            let art = if i == 0 { pitch.guitar } else { pitch.guitar.with_legato(true).with_contact(false, 0.) };
                            self.next_note_seq = self.next_note_seq.wrapping_add(1).max(1);
                            let note_id = art.tag(self.next_note_seq);
                            let stroke_vel = if i == 0 { velocity } else { ((velocity as f32) * 0.80).round().clamp(1.0, 127.0) as i32 };
                            push(&mut batch, note_id, note_ch, 0x90, key, stroke_vel, s, lane);
                            push(&mut batch, note_id, note_ch, 0x80, key, 0, e, lane);
                        }
                    } else if let Some(tremolo) = pitch.tremolo {
                        let total = (pitch_end - pitch_at).max(0.01);
                        let step = (tremolo.step_sec / speed).max(0.012);
                        let count = ((total / step).ceil() as usize).clamp(1, 4096);
                        let step = total / count as f64;
                        for i in 0..count {
                            let s = pitch_at + i as f64 * step;
                            let e = if i + 1 == count { pitch_end } else { s + step * 0.88 };
                            self.next_note_seq = self.next_note_seq.wrapping_add(1).max(1);
                            let note_id = pitch.guitar.tag(self.next_note_seq);
                            let stroke_vel = if i == 0 { velocity } else {
                                ((velocity as f32) * if i % 2 == 1 { 0.84 } else { 0.80 }).round().clamp(1.0, 127.0) as i32
                            };
                            push(&mut batch, note_id, note_ch, 0x90, pitch.midi, stroke_vel, s, lane);
                            push(&mut batch, note_id, note_ch, 0x80, pitch.midi, 0, e, lane);
                        }
                    } else {
                        self.next_note_seq = self.next_note_seq.wrapping_add(1).max(1);
                        let note_id = pitch.guitar.tag(self.next_note_seq);
                        push(&mut batch, note_id, note_ch, 0x90, pitch.midi, velocity, pitch_at, lane);
                        push(&mut batch, note_id, note_ch, 0x80, pitch.midi, 0, pitch_end, lane);
                    }
                    if modulated {
                        // Release the wheel back to centre at note-off. Consecutive
                        // bent/vibrato notes reset first, then start their own curve.
                        push(&mut batch, 0, note_ch, 0xE0, 0, 64, pitch_end, lane);
                    }
                }
            }
        }
        // One lock, one sort per UI frame instead of two locks per pitch. This
        // keeps the cpal callback from waiting behind a storm of small batches
        // while a chord is strummed.
        self.audio.midi_batch(&batch);
    }

    // ------------------------------------------------------------------ UI

    /// Drop the in-progress revision without a GPU-handle free burst. Used when
    /// a newer zoom tick supersedes it or a different score is opened.
    fn retire_building(&mut self) {
        if let Some(view) = self.building.take() {
            retire_view_textures(view, &mut self.retired_textures);
        }
    }

    /// Retire the on-screen revision. Only called when replacing it with a
    /// fully uploaded revision or installing a different document.
    fn retire_prepared(&mut self) {
        if let Some(view) = self.prepared.take() {
            retire_view_textures(view, &mut self.retired_textures);
        }
    }

    fn open_dialog_path(&mut self, ctx: &egui::Context, path: PathBuf) {
        if self.current.as_ref().map(|d| &d.info.path) == Some(&path) {
            return;
        }
        self.open_path(ctx, &path);
    }

    /// Upload completed engraver rows a bounded batch at a time. A revision is
    /// promoted only once every visible track (including the active one) owns
    /// all its textures, so zoom swaps the complete old score directly to the
    /// complete new one. Hidden tracks keep filling in behind the scenes for a
    /// later track switch without another SVG parse or rasterisation.
    fn submit_live_frame(&mut self, ctx: &egui::Context, plan: &view::LayoutPlan) {
        let Some(doc) = self.current.as_ref() else { return; };
        // Live frames trade a little raster sharpness for latency while the
        // user is actively zooming. Geometry stays in millimetres and is
        // identical; the settled frame is re-rasterised at full device width.
        let zoom = (plan.key.zoom_milli as f32 / 1000.0).max(0.5);
        let moving_width = (1100.0 / zoom.sqrt()).round().max(384.0) as u32;
        let live_width_px = plan.width_px.min(moving_width);
        let req = view::RenderRequest {
            id: 0,
            ctx: ctx.clone(),
            score: doc.layout.clone(),
            model: doc.score_model.clone(),
            track_count: self.mix.len(),
            priority: vec![self.track],
            voice: self.voice,
            slices: plan.slices.clone(),
            weights: plan.weights.clone(),
            width_px: live_width_px,
            total_width_mm: plan.total_width_mm,
            paper_width_pt: plan.paper_width_pt,
            height_mm: plan.height_mm,
            key: plan.key.clone(),
            live: true,
        };
        self.render.submit(req);
    }

    fn poll_render(&mut self, ctx: &egui::Context) {
        let frame = ctx.cumulative_frame_nr();
        if frame != self.upload_frame {
            self.upload_frame = frame;
            self.uploads_this_frame = 0;
            // Spread texture frees over quiet frames too; one GL delete is
            // negligible, whereas dropping an entire layout at swap time stalls
            // the very frame that is supposed to feel like a seamless snap.
            if let Some(texture) = self.retired_textures.pop_front() {
                drop(texture);
            }
        }
        while let Some(msg) = self.render.try_recv() {
            let view::RenderMessage::Track { id, track, live, key, paper_width_pt, total_width_mm, height_mm, rows_count, result } = msg;
            if live {
                if self.requested_layout.as_ref().is_none_or(|wanted|wanted.revision!=key.revision || wanted.chords!=key.chords || wanted.diagrams!=key.diagrams){continue}
                // Streamed frames carry the focused track only. In stacked view
                // keep the complete previous stack on screen until the final
                // all-track revision is ready instead of blanking other staves.
                let single_staff_view = self.mix.iter().filter(|t| t.visible).count() <= 1;
                if !single_staff_view || track >= self.mix.len() || track != self.track { continue; }
                let Ok(mut rendered) = result else { continue; };
                if rendered.rows.len() != rows_count || rendered.chunks.is_empty() { continue; }
                // Reuse the previous live frame's atlas handles. `set` replaces
                // pixels in place: no new GL texture/free per animation frame.
                let mut reusable = Vec::new();
                if self.prepared.as_ref().is_some_and(|p| p.is_live) {
                    if let Some(old) = self.prepared.as_mut() {
                        if let Some(mut old_track) = old.tracks.get_mut(track).and_then(Option::take) {
                            reusable.extend(old_track.atlas.drain(..).flatten());
                            for texture in old_track.textures.drain(..).flatten() { self.retired_textures.push_back(texture); }
                        }
                    }
                }
                let chunk_count = rendered.chunks.len();
                let mut atlas_rows = vec![None; rows_count];
                let mut atlas = Vec::with_capacity(chunk_count);
                for (ci, chunk) in rendered.chunks.into_iter().enumerate() {
                    for (j, &(v0, v1)) in chunk.row_v.iter().enumerate() {
                        if let Some(slot) = atlas_rows.get_mut(chunk.first_row + j) { *slot = Some((ci, v0, v1)); }
                    }
                    let options = egui::TextureOptions::LINEAR;
                    let texture = if let Some(handle) = reusable.get_mut(ci) {
                        handle.set(chunk.image, options);
                        handle.clone()
                    } else {
                        ctx.load_texture(format!("gp-live-{id}-{track}-{ci}"), chunk.image, options)
                    };
                    atlas.push(Some(texture));
                }
                for texture in reusable.into_iter().skip(chunk_count) { self.retired_textures.push_back(texture); }
                if atlas.iter().any(|t| t.is_none()) || atlas_rows.iter().any(|r| r.is_none()) { continue; }
                let staff_spans = crate::ui_shell::staff_spans_by_row(&rendered.timeline, rows_count);
                let track_view = PreparedTrack {
                    height_mm,
                    diagrams: rendered.rows.iter_mut().map(|r| std::mem::take(&mut r.diagrams)).collect(),
                    bars: rendered.rows.iter_mut().map(|r| std::mem::take(&mut r.bars)).collect(),
                    textures: (0..rows_count).map(|_| None).collect(),
                    atlas, atlas_rows,
                    timeline: rendered.timeline,
                    staff_spans,
                };
                let mut tracks: Vec<Option<PreparedTrack>> = (0..self.mix.len()).map(|_| None).collect();
                tracks[track] = Some(track_view);
                let revision = PreparedView {
                    id, is_live: true, key, paper_width_pt, total_width_mm, rows_count,
                    tracks, errors: vec![None; self.mix.len()], pending_rows: std::collections::VecDeque::new(),
                };
                if let Some(old) = self.prepared.replace(revision) { retire_view_textures(old, &mut self.retired_textures); }
                self.synced_view = None;
                continue;
            }
            let in_building = self.building.as_ref().map(|v| v.id) == Some(id);
            let in_prepared = self.prepared.as_ref().map(|v| v.id) == Some(id);
            if !in_building && !in_prepared { continue; }
            let target = if in_building { self.building.as_mut() } else { self.prepared.as_mut() };
            let Some(target) = target else { continue; };
            if track >= target.tracks.len() { continue; }
            match result {
                Ok(mut rendered) => {
                    if rendered.rows.len() != target.rows_count {
                        target.errors[track] = Some(format!("谱面行数不一致：{} / {}", rendered.rows.len(), target.rows_count));
                        continue;
                    }
                    // Do NOT upload the whole track here: a dense track is
                    // dozens of ~2000px rows, and `load_texture` for all of
                    // them in one vsync was the open/zoom frame spike. The
                    // track becomes paintable immediately (placeholder rows
                    // until uploaded); pixels are budgeted out per frame.
                    let staff_spans = crate::ui_shell::staff_spans_by_row(&rendered.timeline, target.rows_count);
                    let n = rendered.rows.len();
                    target.tracks[track] = Some(PreparedTrack {
                        height_mm,
                        diagrams: rendered.rows.iter_mut().map(|r| std::mem::take(&mut r.diagrams)).collect(),
                    bars: rendered.rows.iter_mut().map(|r| std::mem::take(&mut r.bars)).collect(),
                        textures: (0..n).map(|_| None).collect(),
                        atlas: Vec::new(),
                        atlas_rows: Vec::new(),
                        timeline: rendered.timeline,
                        staff_spans,
                    });
                    for (ri, row) in rendered.rows.into_iter().enumerate() {
                        target.pending_rows.push_back((track, ri, row));
                    }
                    target.errors[track] = None;
                }
                Err(e) => target.errors[track] = Some(e),
            }
        }
        // Upload first, then promote only when all currently visible tracks
        // are complete. The previous revision stays on screen (and supplies
        // smooth GPU zoom previews) during both engraving and upload.
        let more_uploads = self.upload_pending_rows(ctx);
        let promote = self.building.as_ref().is_some_and(|b| {
            self.prepared.as_ref().map(|p| p.id) != Some(b.id)
                && visible_textures_ready(b, self.track, &self.mix)
        });
        if promote {
            if let Some(building) = self.building.take() {
                if let Some(old) = self.prepared.replace(building) {
                    retire_view_textures(old, &mut self.retired_textures);
                }
                self.synced_view = None;
            }
        }
        self.sync_active_timeline();
        if more_uploads && self.layout_changed_at.is_none() {
            // Engraving may already be finished while the per-frame upload
            // budget still has rows queued; keep the event loop alive instead
            // of leaving the last rows as frozen placeholders until mouse move.
            ctx.request_repaint_after(Duration::from_millis(1));
        }
    }

    /// Upload at most a few pending engraved rows per call, active track first.
    /// Returns true while rows remain so the caller keeps scheduling frames.
    /// This bounds texture-upload frame time without leaving a frozen queue
    /// when the engraver has already sent its final track.
    fn upload_pending_rows(&mut self, ctx: &egui::Context) -> bool {
        const ROWS_PER_FRAME: u8 = 1;
        let any_pending = |building: &Option<PreparedView>, prepared: &Option<PreparedView>| {
            building.as_ref().is_some_and(|v| !v.pending_rows.is_empty())
                || prepared.as_ref().is_some_and(|v| !v.pending_rows.is_empty())
        };
        // Never compete with an active zoom/resize gesture. Final-resolution
        // rows wait on the worker while live active-track frames stream at the
        // cheaper moving resolution.
        if self.layout_changed_at.is_some() {
            return any_pending(&self.building, &self.prepared);
        }
        let budget = ROWS_PER_FRAME.saturating_sub(self.uploads_this_frame);
        if budget == 0 {
            return any_pending(&self.building, &self.prepared);
        }
        let mut remaining = budget;
        // Try building first (its active track must appear ASAP), then prepared.
        for view in [&mut self.building, &mut self.prepared].into_iter().flatten() {
            if view.pending_rows.is_empty() {
                continue;
            }
            // Active track first: partition the queue, upload up to the
            // frame budget from the active side, then from the rest.
            // (`take` so `tracks` can be borrowed mutably while uploading.)
            let active = self.track;
            let mut pending = std::mem::take(&mut view.pending_rows);
            let mut rest: std::collections::VecDeque<(usize, usize, view::RenderedRow)> =
                std::collections::VecDeque::new();
            let drain = pending.drain(..).collect::<Vec<_>>();
            let upload = |view: &mut PreparedView, track: usize, ri: usize, row: view::RenderedRow| {
                let texture = ctx.load_texture(
                    format!("gp-score-{}-{track}-{ri}", view.id),
                    row.image.expect("final row pixels"),
                    egui::TextureOptions::LINEAR,
                );
                if let Some(slot) = view.tracks.get_mut(track).and_then(|t| t.as_mut()) {
                    if let Some(cell) = slot.textures.get_mut(ri) {
                        *cell = Some(texture);
                    }
                }
            };
            for (track, ri, row) in drain {
                if track == active {
                    if remaining > 0 {
                        upload(view, track, ri, row);
                        remaining -= 1;
                    } else {
                        view.pending_rows.push_back((track, ri, row));
                    }
                } else {
                    rest.push_back((track, ri, row));
                }
            }
            for (track, ri, row) in rest {
                if remaining > 0 {
                    upload(view, track, ri, row);
                    remaining -= 1;
                } else {
                    view.pending_rows.push_back((track, ri, row));
                }
            }
        }
        self.uploads_this_frame = self.uploads_this_frame.saturating_add(budget - remaining);
        any_pending(&self.building, &self.prepared)
    }

    /// Point the playhead at the active track's freshly engraved geometry.
    /// Musical clocks are identical across tracks; only stop coordinates change.
    fn sync_active_timeline(&mut self) {
        let Some(view) = self.prepared.as_ref() else { return; };
        let Some(track) = view.tracks.get(self.track).and_then(|t| t.as_ref()) else { return; };
        let signature = (view.id, self.track);
        if self.synced_view == Some(signature) { return; }
        let timeline = track.timeline.clone();
        if let Some(doc) = self.current.as_mut() { doc.timeline = timeline; }
        self.synced_view = Some(signature);
        self.follow_key = None;
        self.rebuild_clicks();
    }

    /// Normal card click: switch which track's score is displayed. This never
    /// turns multi-track mode on. If the clicked part is not currently part of
    /// an explicitly enabled multi-track set, collapse back to single-track
    /// view for that part; if it is already in the set, only move the focus.
    fn activate_score_track(&mut self, index: usize) {
        if index >= self.mix.len() { return; }
        let shown = self.mix.iter().filter(|t| t.visible).count();
        if !self.mix[index].visible && shown > 0 {
            for (i, t) in self.mix.iter_mut().enumerate() { t.visible = i == index; }
        } else if !self.mix[index].visible {
            self.mix[index].visible = true;
        }
        if self.track != index {
            self.track = index;
            self.sync_active_timeline();
        }
    }

    /// The 「谱」 button is the ONLY entry point into multi-track display.
    /// Pressing it on a hidden track adds that track to the score without
    /// changing the active track. Pressing it on a visible track removes it;
    /// if that was the active track, focus transfers to another shown track.
    /// The final visible track is never removed. Visibility is not persisted,
    /// so every new session starts with multi-track display off.
    fn toggle_score_track(&mut self, index: usize) {
        if index >= self.mix.len() { return; }
        if !self.mix[index].visible {
            self.mix[index].visible = true;
            return;
        }
        let shown = self.mix.iter().filter(|t| t.visible).count();
        if shown <= 1 { return; }
        self.mix[index].visible = false;
        if self.track == index {
            let n = self.mix.len();
            let next = (index + 1..n).chain((0..index).rev()).find(|&j| self.mix[j].visible)
                .or_else(|| self.mix.iter().position(|t| t.visible));
            if let Some(j) = next {
                self.track = j;
                self.sync_active_timeline();
            }
        }
    }

    /// Snapshot the current score's mixer/view state and persist it only when
    /// something actually changed. Called once per frame after all panels have
    /// reconciled their edits.
    fn remember_preferences(&mut self) {
        if self.shell.editor.is_new_score() { return; }
        let Some(doc) = self.current.as_ref() else { return; };
        let key = preferences::score_key(&doc.info.path);
        let mut tracks = std::collections::BTreeMap::new();
        for (i, t) in self.mix.iter().enumerate() {
            tracks.insert(i, preferences::TrackSettings {
                realistic: Some(t.realistic),
                staff: t.staff,
                program: t.program,
                instrument: t.instrument.clone(),
                mute: t.mute,
                solo: t.solo,
                volume: t.volume,
                pan: t.pan,
            });
        }
        let snapshot = preferences::ScoreSettings {
            tracks,
            active_track: Some(self.track),
            zoom: Some(self.zoom),
            voice: Some(self.voice),
        };
        if self.prefs.scores.get(&key) != Some(&snapshot) {
            self.prefs.scores.insert(key.clone(), snapshot);
            // Bound the remembered history so each whole-file save stays
            // cheap forever (see `preferences::MAX_REMEMBERED_SCORES`).
            while self.prefs.scores.len() > preferences::MAX_REMEMBERED_SCORES {
                let victim = self
                    .prefs
                    .scores
                    .keys()
                    .find(|k| *k != &key)
                    .cloned();
                match victim {
                    Some(v) => {
                        self.prefs.scores.remove(&v);
                    }
                    None => break,
                }
            }
            // Debounced save: mark now, `flush_preferences` writes once the
            // interaction settles. The old code wrote synchronously here,
            // i.e. a full-file disk write per dragged frame.
            self.prefs_dirty_at = Some(Instant::now());
        }
    }

    /// Write pending preferences if the last change is at least 500 ms old.
    /// Called once per frame; also flushed unconditionally on exit. When the
    /// debounce expires while the UI is idle, wake egui for one more frame so
    /// a single toggle reaches disk even without further mouse/keyboard input.
    fn flush_preferences(&mut self, ctx: &egui::Context) {
        let Some(at) = self.prefs_dirty_at else { return };
        let delay = Duration::from_millis(500).saturating_sub(at.elapsed());
        if delay.is_zero() {
            self.prefs_dirty_at = None;
            preferences::save(&self.prefs);
        } else {
            ctx.request_repaint_after(delay);
        }
    }
}

impl eframe::App for GpStudio {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.recorder.active() {
            self.recorder.poll();
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        self.poll_edit(&ctx);
        self.poll_mcp(&ctx);
        if ctx.input(|i|i.viewport().close_requested()) && !self.confirm_editor_close() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        self.handle_keys(&ctx);
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if let Some(path) = dropped.first() {
            self.open_path(&ctx, path);
        }
        self.advance_playback(&ctx);
        self.poll_render(&ctx);
        self.shell_ui(ui);
        self.poll_render(&ctx);
        self.poll_open(&ctx);
        self.plugins.poll_scan();
        self.remember_preferences();
        self.flush_preferences(&ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.recorder.stop();
        // Last chance to persist debounced preference changes.
        if self.prefs_dirty_at.is_some() {
            self.prefs_dirty_at = None;
            preferences::save(&self.prefs);
        }
    }
}

#[cfg(test)]
mod bend_tests {
    use super::*;

    fn raw(e: &audio::MidiBatchEvent) -> i32 {
        e.data1 | (e.data2 << 7)
    }

    #[test]
    fn bend_curve_rises_to_full_and_releases_to_centre() {
        let bend = gp_render::model::BendData {
            origin: 0.0,
            middle: 100.0,
            dest: 100.0,
            origin_offset: 0.0,
            middle_offset1: 25.0,
            middle_offset2: 25.0,
            dest_offset: 100.0,
        };
        let mut batch = Vec::new();
        schedule_bend_curve(&mut batch, 5, &bend, 0.0, 0.5, audio::LANE_NONE);
        assert!(batch.len() >= 5, "curve should be streamed smoothly, got {}", batch.len());
        assert!(batch.iter().all(|e| e.channel == 5 && e.command == 0xE0));
        assert_eq!(raw(batch.first().unwrap()), 8192, "starts centred");
        assert!(batch.windows(2).all(|w| w[0].at_secs <= w[1].at_secs), "events stay sorted");
        let peak = batch.iter().map(raw).max().unwrap();
        let expected_full = (8192.0 + (2.0 / BEND_RANGE_SEMITONES) * 8191.0).round() as i32;
        assert!((peak - expected_full).abs() <= 1, "GPIF 100% full bend maps to +2 semitones, raw={peak}");
        assert!((batch.last().unwrap().at_secs - 0.5).abs() < 0.03, "curve reaches destination by beat end");

        let release = gp_render::model::BendData {
            origin: 0.0,
            middle: 100.0,
            dest: 0.0,
            origin_offset: 0.0,
            middle_offset1: 40.0,
            middle_offset2: 40.0,
            dest_offset: 100.0,
        };
        let mut rel_batch = Vec::new();
        schedule_bend_curve(&mut rel_batch, 5, &release, 0.0, 0.5, audio::LANE_NONE);
        assert!(rel_batch.iter().map(raw).max().unwrap() > 9500, "release bend rises to +2 semitones");
        assert_eq!(raw(rel_batch.last().unwrap()), 8192, "bend-and-release returns to pitch centre");
    }

    #[test]
    fn bend_percentages_map_to_the_expected_semitones() {
        let mut batch = Vec::new();
        push_pitch_bend(&mut batch, 3, 50.0, 0.1, audio::LANE_NONE);
        push_pitch_bend(&mut batch, 3, 150.0, 0.2, audio::LANE_NONE);
        let expected = |semitones: f32| (8192.0 + (semitones / BEND_RANGE_SEMITONES) * 8191.0).round() as i32;
        assert!((raw(&batch[0]) - expected(1.0)).abs() <= 1, "50% = +1 semitone, raw={}", raw(&batch[0]));
        assert!((raw(&batch[1]) - expected(3.0)).abs() <= 1, "150% = +3 semitones, raw={}", raw(&batch[1]));
    }

    #[test]
    fn vibrato_curves_surround_pitch_without_detuning_the_note_start_or_end() {
        let semitones = |event: &audio::MidiBatchEvent| {
            let wheel = raw(event);
            (wheel as f32 - 8192.0) / 8191.0 * BEND_RANGE_SEMITONES
        };
        let mut slight = Vec::new();
        schedule_vibrato_curve(&mut slight, 5, gp_render::model::Vibrato::Slight, 1.0, 1.5, audio::LANE_NONE, None);
        assert!(slight.len() > 40, "smooth vibrato stream");
        assert!(slight.windows(2).all(|w| w[0].at_secs <= w[1].at_secs));
        assert!((slight[0].at_secs - 1.0).abs() < 1e-9 && (raw(&slight[0]) - 8192).abs() < 20);
        let first_cycle_peak = slight.iter().take(10).map(|e| semitones(e).abs()).fold(0.0f32, f32::max);
        assert!(first_cycle_peak < 0.15, "vibrato should ease in after the attack");
        let peak = slight.iter().map(|e| semitones(e).abs()).fold(0.0f32, f32::max);
        assert!((0.17..=0.25).contains(&peak), "slight depth {peak}");
        let mut wide = Vec::new();
        schedule_vibrato_curve(&mut wide, 5, gp_render::model::Vibrato::Wide, 1.0, 1.5, audio::LANE_NONE, None);
        let wide_peak = wide.iter().map(|e| semitones(e).abs()).fold(0.0f32, f32::max);
        assert!((0.39..=0.55).contains(&wide_peak), "wide depth {wide_peak}");
        assert!(wide.len() > slight.len(), "wide vibrato uses the faster cycle");
        assert_eq!(raw(wide.last().unwrap()), 8192, "releases to centre");
    }

    #[test]
    fn vibrato_keeps_short_attacks_clear_and_follows_a_held_bend() {
        use gp_render::model::{BendData, Vibrato};
        let mut events = Vec::new();
        schedule_vibrato_curve(&mut events, 1, Vibrato::Wide, 0., 0.09, 0, None);
        assert!(events.iter().all(|e| (raw(e) - 8192).abs() < 5));
        events.clear();
        let bend = BendData { origin: 0., middle: 100., dest: 100., origin_offset: 0.,
            middle_offset1: 30., middle_offset2: 30., dest_offset: 100. };
        schedule_vibrato_curve(&mut events, 1, Vibrato::Slight, 0., 1., 0, Some((&bend, 0.5)));
        let held = raw(events.last().unwrap());
        assert!((held - 9557).abs() <= 1);
        assert!(events.iter().any(|e| e.at_secs > 0.55 && raw(e) > held + 100));
        assert!(events.iter().filter(|e| e.at_secs > 0.25).all(|e| raw(e) >= held - 30));
    }

    #[test]
    fn simultaneous_bend_and_vibrato_have_independent_wheels() {
        use gp_render::model::{BendData, Vibrato};
        let mut app = scheduling_fixture();
        let note = &mut std::sync::Arc::make_mut(&mut app.mix[0].notes)[0];
        let mut pushed = note.pitches[0].clone();
        pushed.guitar = geoff::Articulation::new(4, false, false, false);
        pushed.bend = Some(BendData { origin: 0., middle: 50., dest: 100.,
            origin_offset: 0., middle_offset1: 12., middle_offset2: 12., dest_offset: 29. });
        note.pitches[0].vibrato = Vibrato::Slight;
        note.pitches[0].guitar = geoff::Articulation::new(5, false, false, false);
        note.pitches.push(pushed);
        assign_bend_channels(&mut app.mix);
        let track = &app.mix[0];
        let pitches = &track.notes[0].pitches;
        for isolated in [false, true] {
            let vib = track.pitch_channel(&pitches[0], 0, isolated);
            let bend = track.pitch_channel(&pitches[1], 0, isolated);
            assert_ne!(vib, bend);
            assert_ne!(vib, 0);
            assert_ne!(bend, 0);
        }
        for primary in 0..15 {
            let a = track.pitch_channel(&pitches[0], primary, true);
            let b = track.pitch_channel(&pitches[1], primary, true);
            assert!(a != b && a != primary && b != primary);
        }
    }

    #[test]
    fn bent_track_gets_a_dedicated_channel_away_from_other_tracks() {
        let bend = gp_render::model::BendData { origin: 0.0, middle: 100.0, dest: 100.0, origin_offset: 0.0, middle_offset1: 25.0, middle_offset2: 25.0, dest_offset: 100.0 };
        let make = |name: &str, bend: Option<gp_render::model::BendData>, drum: bool| MixTrack {
            realistic: true, staff: StaffView::Auto, default_staff: StaffView::Tab,
            name: name.to_string(),
            notes: vec![TrackNote { start: 0.0, dur: 0.5, pitches: vec![score::TrackPitch {expression:Default::default(), guitar: Default::default(), midi: 60, velocity: 1.0, bend, beat_sec: 0.5, dead: false, vibrato: Default::default(), trill: None, tremolo: None, arpeggio: None, pick_stroke: None }] }].into(),
            program: 30, drum, instrument: "Guitar".into(), mute: false, solo: false, volume: 0.8, pan: 0.5, visible: false, bend_channel: None, vibrato_channel: None,
        };
        let mut mix = vec![make("Rhythm", None, false), make("Lead", Some(bend), false), make("Drumkit", None, true)];
        assign_bend_channels(&mut mix);
        assert_eq!(mix[0].bend_channel, None, "unbent track stays on its primary channel");
        let aux = mix[1].bend_channel.expect("bent track gets an auxiliary channel");
        assert!(aux != 9 && aux != DEAD_NOTE_CHANNEL && ![0, 1, 9].contains(&aux), "aux channel {aux} must be free and non-percussion");
        assert_eq!(mix[2].bend_channel, None);
    }

    #[test]
    fn ordinary_tracks_never_use_the_reserved_percussion_or_dead_note_channels() {
        for index in 0..24 {
            let ch = channel_for(index, false);
            assert!((0..16).contains(&ch));
            assert!(ch != 9 && ch != DEAD_NOTE_CHANNEL, "track {index} claimed reserved channel {ch}");
        }
        assert_eq!(channel_for(4, true), 9);
        assert_eq!(DEAD_NOTE_CHANNEL, 15, "interface reservation documented for developers");
    }

    fn chord_note(midis: &[(i32, bool)]) -> TrackNote {
        TrackNote {
            start: 0.0,
            dur: 1.0,
            pitches: midis.iter().map(|&(midi, dead)| score::TrackPitch {
                expression:Default::default(),
                guitar: Default::default(), midi, velocity: 1.0, bend: None, beat_sec: 1.0, dead, vibrato: Default::default(), trill: None, tremolo: None, arpeggio: None, pick_stroke: None,
            }).collect(),
        }
    }

    #[test]
    fn automatic_strum_rolls_down_low_to_high_and_up_high_to_low() {
        let chord = chord_note(&[(40, false), (45, false), (52, false), (57, false), (64, false)]);
        let down = strum_pitch_plan(&chord, true, true, 12.0, 1.0, 1.0);
        for (rank, (delay, gain)) in down.iter().enumerate() {
            assert!((delay - rank as f64 * 0.012).abs() < 1e-9, "downstroke low -> high delay at rank {rank}");
            let expected_gain = 1.0 - 0.14 * rank as f32 / 4.0;
            assert!((gain - expected_gain).abs() < 1e-6, "velocity tapers by string");
        }
        let up = strum_pitch_plan(&chord, true, false, 12.0, 1.0, 1.0);
        assert!((up[4].0 - 0.0).abs() < 1e-9, "upstroke starts on the highest string");
        assert!((up[0].0 - 0.048).abs() < 1e-9, "upstroke ends on the lowest string");
        assert!(up[4].1 > up[0].1);
        let fast = strum_pitch_plan(&chord, true, true, 12.0, 2.0, 1.0);
        assert!((fast[4].0 - 0.024).abs() < 1e-9, "roll stretches with slower playback speed");
        let off = strum_pitch_plan(&chord, false, true, 12.0, 1.0, 1.0);
        assert!(off.iter().all(|&(delay, gain)| delay == 0.0 && gain == 1.0), "switch off leaves a block chord");
    }

    #[test]
    fn automatic_strum_caps_very_short_chords_and_skips_dead_hits() {
        let short = chord_note(&[(40, false), (45, false), (52, false), (57, false), (64, false)]);
        let plan = strum_pitch_plan(&short, true, true, 25.0, 1.0, 0.02);
        assert!(plan.last().unwrap().0 <= 0.05 * 0.45 + 1e-9, "roll cannot consume a short rhythm");
        let mixed = chord_note(&[(40, true), (60, false), (64, false)]);
        let p = strum_pitch_plan(&mixed, true, true, 12.0, 1.0, 1.0);
        assert_eq!(p[0], (0.0, 1.0), "dead note is not part of the pitched strum roll");
        assert!((p[1].0 - 0.0).abs() < 1e-9 && (p[2].0 - 0.012).abs() < 1e-9);
    }

    #[test]
    fn automatic_strum_targets_guitar_programs_and_alternates_chord_attacks() {
        for p in [24, 25, 27, 29, 30, 31] { assert!(is_strummable_program(p), "GM guitar {p}"); }
        for p in [0, 6, 32, 33, 40, 85, 104] { assert!(!is_strummable_program(p), "non-guitar program {p}"); }
        assert!(is_strum_chord(&chord_note(&[(52, false), (57, false)])));
        assert!(!is_strum_chord(&chord_note(&[(52, false)])));
        assert!(!is_strum_chord(&chord_note(&[(40, true), (45, true)])));
        assert!(StrumMode::Alternate.down(0));
        assert!(!StrumMode::Alternate.down(1));
        assert!(StrumMode::Down.down(3));
        assert!(!StrumMode::Up.down(0));
    }

    #[test]
    fn welcome_expands_and_collapses_recent_scores() {
        use eframe::egui::{self, Event, Pos2, Rect, Vec2};
        let mut app = scheduling_fixture();
        let mut item = app.current.take().unwrap().info;
        app.playing = false;
        for i in 0..11 {
            item.title = if i == 0 { "Long title ".repeat(12) } else { format!("Song {i}") };
            app.library.push(item.clone());
        }
        let ctx = egui::Context::default();
        crate::ui_theme::setup_look(&ctx);
        let mut frame = |events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(480.0, 900.0))),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| app.shell_ui(ui));
            output.textures_delta.clear();
            output.shapes.into_iter().filter_map(|shape| {
                let egui::Shape::Text(t) = shape.shape else { return None };
                Some((t.galley.text().to_owned(), Rect::from_min_size(t.pos, t.galley.size())))
            }).collect::<Vec<_>>()
        };
        let mut labels = frame(vec![]);
        for (button, expanded) in [("查看全部 (11)", false), ("收起", true)] {
            assert_eq!(labels.iter().any(|(s, _)| s == "11 份"), expanded);
            let title = labels.iter().find(|(s, _)| s.starts_with("Long")).unwrap().1;
            let open = labels.iter().find(|(s, _)| s.starts_with("打开  ")).unwrap().1;
            assert!(title.right() < open.left());
            let pos = labels.iter().find(|(s, _)| s == button).unwrap().1.center();
            for pressed in [true, false] {
                frame(vec![Event::PointerMoved(pos), Event::PointerButton {
                    pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
                }]);
            }
            labels = frame(vec![]);
        }
        assert!(!labels.iter().any(|(s, _)| s == "11 份"));
    }

    /// Regression: the scheduling horizon must roll with the playhead.
    ///
    /// The windowed-scheduling optimization first anchored the horizon at
    /// `epoch_pos` (fixed for the whole epoch). The note cursors then stopped
    /// at the first window edge (~6 s in), no further notes were ever queued,
    /// and playback went silent while the playhead kept running. This drives
    /// `schedule_audio` frame by frame and requires the cursor to keep
    /// following the playhead well past the first window.
    pub(super) fn scheduling_fixture() -> GpStudio {
        // 60 eighth notes at 0.5 s spacing = 30 s of music, one track.
        let notes: Vec<TrackNote> = (0..60)
            .map(|i| TrackNote {
                start: i as f64 * 0.5,
                dur: 0.45,
                pitches: vec![score::TrackPitch {expression:Default::default(), guitar: Default::default(), midi: 60, velocity: 1.0, bend: None, beat_sec: 0.5, dead: false, vibrato: Default::default(), trill: None, tremolo: None, arpeggio: None, pick_stroke: None }],
            })
            .collect();
        // Real parsed layout (Score has private cache fields and no Default);
        // the synthetic notes live only in `mix`, which `schedule_audio` reads.
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/Empty.gp");
        let fixture_data = std::fs::read(&fixture).expect("Empty.gp fixture");
        let loaded = gp_render::model::load_models_from_bytes(&fixture_data, "Empty.gp").expect("fixture parses");
        let layout = std::sync::Arc::new(loaded.layout);
        let doc = score::LoadedDoc {
            source: Default::default(),
            info: score::DocInfo {
                path: PathBuf::from("synthetic.gp"),
                name: "synthetic.gp".into(),
                title: "synthetic".into(),
                artist: String::new(),
                format: "GP8".into(),
                bars: 0,
                tracks: vec!["Lead".into()],
            },
            timeline: gp_render::timeline::Timeline {
                tempo: Vec::new(),
                bpm_base: 120.0,
                stops: Vec::new(),
                bars: Vec::new(),
                order: Vec::new(),
                master_bars: 0,
                playback: gp_render::Playback::default(),
                total_sec: 30.0,
                notes: Vec::new(),
            },
            pages: Vec::new(),
            tracks_audio: vec![score::TrackAudio { notes: notes.clone().into(), program: 30, drum: false, instrument: "Guitar".into() }],
            layout,
            score_model: std::sync::Arc::new(gp_render::model::ScoreModel::default()),
        };
        GpStudio {
            logo: egui::Context::default().load_texture("fixture", egui::ColorImage::filled([1,1],Color32::WHITE), Default::default()),
            library: Vec::new(),
            current: Some(doc),
            mix: vec![MixTrack {
                realistic: true, staff: StaffView::Auto, default_staff: StaffView::Tab,
                name: "Lead".into(),
                notes: notes.into(),
                program: 30,
                drum: false,
                instrument: "Guitar".into(),
                mute: false,
                solo: false,
                volume: 0.8,
                pan: 0.5,
                visible: true,
                bend_channel: None, vibrato_channel: None,
            }],
            track: 0,
            voice: 0,
            playing: true,
            pos: 0.0,
            speed: 1.0,
            epoch_pos: 0.0,
            epoch_speed: 1.0,
            next_note_seq: 0,
            loop_on: false,
            loop_bars: None,
            loop_segments: Vec::new(),
            drag_bars: None,
            follow: false,
            metro: false,
            sound: true,
            strum: false,
            strum_ms: 12.0,
            strum_mode: StrumMode::Alternate,
            volume: 0.68,
            subdiv: 1,
            zoom: 1.0,
            next_note: vec![0],
            strum_ordinals: vec![0],
            strum_ordinal_for: vec![0],
            clicks_subdiv: 1,
            last_tick: Instant::now(),
            audio: audio::AudioEngine::new(),
            error: None,
            about: false,
            settings_open: false,
            fx_track: None,
            fx_textures: std::collections::HashMap::new(),
            fx_selected_slot: None,
            fx_search: String::new(),
            fx_error: None,
            preset_import: None,
            follow_key: None,
            plugins: plugins::PluginPanel::new(),
            recorder: Default::default(),
            shell: ui_shell::ShellState::default(),
            prefs: preferences::Preferences::default(),
            mcp: Default::default(),
            prefs_dirty_at: None,
            render: view::RenderService::new(),
            loader: score::ScoreLoader::new(),
            opening: None,
            building: None,
            prepared: None,
            plan_cache: None,
            requested_layout: None,
            layout_changed_at: None,
            synced_view: None,
            upload_frame: u64::MAX,
            uploads_this_frame: 0,
            retired_textures: std::collections::VecDeque::new(),
        }
    }

    #[test]
    fn metro_volume_pillar_changes_volume_without_toggling_playback() {
        let mut app = scheduling_fixture();
        app.playing = false;
        let ctx = egui::Context::default();
        ui_theme::setup_look(&ctx);
        let frame = |app: &mut GpStudio, events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1100., 650.))),
                events, ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| app.shell_ui(ui));
            out.textures_delta.clear();
            out.shapes
        };
        let click = |app: &mut GpStudio, pos, button| {
            for pressed in [true, false] {
                frame(app, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                    pos, button, pressed, modifiers: Default::default(),
                }]);
            }
        };
        let metro = |app: &mut GpStudio| {
            for _ in 0..4 { frame(app, vec![]); }
            app.shell.metro_rect.expect("metronome button").center()
        };
        let button = metro(&mut app);
        click(&mut app, button, egui::PointerButton::Primary);
        assert!(app.metro);
        let button = metro(&mut app);
        click(&mut app, button, egui::PointerButton::Secondary);
        assert!(app.shell.metro_volume_open);
        for _ in 0..4 { frame(&mut app, vec![]); }
        let pillar = app.shell.metro_vol_track.expect("metronome volume pillar");
        let target = egui::pos2(pillar.center().x, pillar.bottom() - pillar.height() * 0.3);
        click(&mut app, target, egui::PointerButton::Primary);
        assert!((app.prefs.app.metro_volume - 0.3).abs() < 0.05, "volume {}", app.prefs.app.metro_volume);
        assert!(app.shell.metro_volume_open);
        assert!(app.metro && !app.playing);
        click(&mut app, egui::pos2(4.0, 4.0), egui::PointerButton::Primary);
        assert!(!app.shell.metro_volume_open);
    }

    #[test]
    fn speed_gauge_snaps_to_arithmetic_steps_centred_on_100() {
        let mut app = scheduling_fixture();
        app.playing = false;
        let ctx = egui::Context::default();
        ui_theme::setup_look(&ctx);
        let clock = std::cell::Cell::new(0.0f64);
        let frame = |app: &mut GpStudio, events| {
            let t = clock.get();
            clock.set(t + 1.0 / 60.0);
            let input = egui::RawInput {
                time: Some(t),
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1100., 650.))),
                events, ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| app.shell_ui(ui));
            out.textures_delta.clear();
            out.shapes
        };
        let click = |app: &mut GpStudio, pos| {
            for pressed in [true, false] {
                frame(app, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                    pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
                }]);
            }
        };
        for _ in 0..4 { frame(&mut app, vec![]); }
        // The bar trigger only opens the large gauge; it does not change speed.
        let trigger = app.shell.speed_rect.expect("speed trigger");
        click(&mut app, trigger.center());
        assert!(app.shell.speed_popup_open);
        assert_eq!(app.speed, 1.0);
        for _ in 0..4 { frame(&mut app, vec![]); }
        let rect = app.shell.speed_gauge_rect.expect("speed dial");
        let c = egui::pos2(rect.center().x, rect.bottom() - 16.0);
        let r = 78.0;
        // Left end is the 30% tick (MIN) and right end is 170% (MAX).
        click(&mut app, egui::pos2(c.x - r, c.y));
        assert_eq!(app.speed, 0.3);
        click(&mut app, egui::pos2(c.x, c.y - r));
        assert_eq!(app.speed, 1.0);
        click(&mut app, egui::pos2(c.x + r, c.y));
        assert_eq!(app.speed, 1.7);
        // A click between ticks snaps to the nearest 10% step, never a free value.
        click(&mut app, egui::pos2(c.x - r * 0.80, c.y - r * 0.60));
        assert!((app.speed * 100.0 - (app.speed * 100.0).round()).abs() < 1e-3);
        assert!((0.3..=1.7).contains(&app.speed));
        // Double click restores 100% (let the previous single click expire first).
        clock.set(clock.get() + 1.0);
        frame(&mut app, vec![egui::Event::PointerMoved(c)]);
        for pressed in [true, false, true, false] {
            frame(&mut app, vec![egui::Event::PointerButton {
                pos: c, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
            }]);
        }
        assert_eq!(app.speed, 1.0);
        assert!(app.shell.speed_popup_open);
        // Clicking outside closes the speedometer popup.
        click(&mut app, egui::pos2(4.0, 4.0));
        assert!(!app.shell.speed_popup_open);
    }

    #[test]
    fn settings_and_cabinet_open_directly() {
        let mut app = scheduling_fixture();
        app.playing = false;
        app.audio.load_score_lanes(&[true], None);
        let ctx = egui::Context::default();
        ui_theme::setup_look(&ctx);
        let frame = |app: &mut GpStudio, fx: bool, w: f32, events| {
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, 650.));
            let input = egui::RawInput {
                screen_rect: Some(rect),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                if fx {
                    ui_theme::studio::workspace_style(ui);
                    ui.spacing_mut().button_padding = egui::vec2(9., 5.);
                    egui::Frame::NONE.inner_margin(12).show(ui, |ui| app.fx_board(ui, 0));
                } else {
                    app.shell_ui(ui);
                }
            });
            output.textures_delta.clear();
            output
                .shapes
                .into_iter()
                .filter_map(|shape| match shape.shape {
                    egui::Shape::Text(t) => Some((t.galley.text().to_owned(), t.pos + t.galley.size() * 0.5)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let click = |app: &mut GpStudio, fx: bool, label: &str| {
            for _ in 0..4 {
                frame(app, fx, 1100., vec![]);
            }
            let labels = frame(app, fx, 1100., vec![]);
            let pos = labels
                .iter()
                .find(|t| t.0 == label)
                .unwrap_or_else(|| panic!("missing {label} in {labels:?}"))
                .1;
            for pressed in [true, false] {
                frame(
                    app,
                    fx,
                    1100.,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ],
                );
            }
        };
        let click_at = |app: &mut GpStudio, fx: bool, pos: egui::Pos2| {
            for pressed in [true, false] {
                frame(app, fx, 1100., vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ]);
            }
        };
        for _ in 0..4 { frame(&mut app, false, 1100., vec![]); }
        let settings = app.shell.settings_rect.expect("settings button").center();
        let plug = settings - egui::vec2(44., 0.);
        click_at(&mut app, false, plug);
        assert!(app.shell.linein_open);
        let side = frame(&mut app, false, 1100., vec![]);
        #[cfg(windows)]
        if let Some(i) = app.audio.linein_default_device() {
            let devices = app.audio.linein_devices();
            let expected = crate::ui_widgets::truncate_chars(&devices[i], 31);
            assert!(side.iter().any(|t| t.0 == expected), "selected ASIO driver not visible: {expected}");
        }
        for name in ["LINE-IN", "监听效果链", "干声录音"] {
            assert!(side.iter().any(|t| t.0 == name && t.1.x > 780.), "missing {name}");
        }
        click_at(&mut app, false, plug);
        assert!(!app.shell.linein_open);
        click_at(&mut app, false, settings);
        assert!(app.settings_open);
        app.settings_open = false;
        click(&mut app, true, "箱体与 EQ");
        let labels = frame(&mut app, true, 1100., vec![]);
        for name in ["箱体模拟", "低切", "高切", "湿声", "输出", "80", "5k", "EQ 归零"] {
            let pos = labels
                .iter()
                .find(|t| t.0 == name)
                .unwrap_or_else(|| panic!("missing {name} in {labels:?}"))
                .1;
            assert!(pos.x > 680. && pos.x < 1090. && pos.y < 640., "{name} at {pos:?}");
        }
        click(&mut app, true, "4×12 厚重");
        assert_eq!(app.audio.cabinet_settings(0).unwrap().preset, 2);
        let mut cab = app.audio.cabinet_settings(0).unwrap();
        cab.eq[3] = 4.;
        app.audio.set_cabinet(0, cab).unwrap();
        click(&mut app, true, "EQ 归零");
        let cab = app.audio.cabinet_settings(0).unwrap();
        assert_eq!(cab.eq, [0.; 7]);
        assert_eq!(cab.preset, 2);
        let mut edited = cab.clone();
        edited.eq[0] = -4.;
        app.audio.set_cabinet(0, edited).unwrap();
        click(&mut app, true, "重置箱体");
        let reset = app.audio.cabinet_settings(0).unwrap();
        assert_eq!(reset.preset, 0);
        assert_eq!(reset.eq[0], -4.);
        let key = preferences::score_key(&app.current.as_ref().unwrap().info.path);
        assert_eq!(app.prefs.score_pedals[&key][&0].cabinet, reset);
        let narrow = frame(&mut app, true, 580., vec![]);
        assert!(narrow.iter().any(|t| t.0 == "箱体模拟" && t.1.x < 150.));
    }

    #[test]
    fn mixer_splitter_drags_collapses_and_resets() {
        let mut app = scheduling_fixture();
        app.playing = false;
        app.mix.resize(10, app.mix[0].clone());
        app.audio.meter_lanes = vec![true; 10];
        let ctx = egui::Context::default();
        ui_theme::setup_look(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1100., 680.));
        let frame = |app: &mut GpStudio, events| {
            let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| app.shell_ui(ui));
            out.textures_delta.clear();
            out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.rect.size() == egui::vec2(58.,4.) => Some(r.rect.center()),
                _ => None,
            })
        };
        let settle = |app: &mut GpStudio| {
            for _ in 0..5 { frame(app,vec![]); }
            frame(app,vec![]).expect("resize grip")
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
        };
        let drag = |app: &mut GpStudio, start: egui::Pos2, dy| {
            let end = start + egui::vec2(0.,dy);
            frame(app,vec![egui::Event::PointerMoved(start), button(start,true)]);
            frame(app,vec![egui::Event::PointerMoved(end)]);
            frame(app,vec![button(end,false)]);
            settle(app)
        };
        let start = settle(&mut app);
        let expanded = drag(&mut app,start,-96.);
        assert!((start.y-expanded.y-96.).abs()<2., "{start:?} -> {expanded:?}");
        let saved = serde_json::to_string(&app.prefs).unwrap();
        let restored: preferences::Preferences = serde_json::from_str(&saved).unwrap();
        assert_eq!(restored.mixer_height, Some(231.));
        let collapsed = drag(&mut app,expanded,260.);
        assert_eq!(app.prefs.mixer_height,Some(0.));
        assert!(collapsed.y > start.y + 140.);
        for _ in 0..2 {
            frame(&mut app,vec![egui::Event::PointerMoved(collapsed),button(collapsed,true)]);
            frame(&mut app,vec![button(collapsed,false)]);
        }
        assert_eq!(app.prefs.mixer_height,None);
        assert!((settle(&mut app).y-start.y).abs()<2.);
    }

    #[test]
    fn dock_popup_switches_source_both_ways() {
        let mut app = scheduling_fixture();
        app.playing = false;
        app.prefs.app.facet_enabled = true;
        app.audio.load_score_lanes(&[true], None);
        app.audio.set_geoff(0, true);
        let ctx = egui::Context::default();
        ui_theme::setup_look(&ctx);
        let frame = |app: &mut GpStudio, events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1320., 760.),
                )),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| app.shell_ui(ui));
            out.textures_delta.clear();
            out.shapes
        };
        let click = |app: &mut GpStudio, label: &str| {
            for _ in 0..4 {
                frame(app, vec![]);
            }
            let pos = frame(app, vec![])
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => {
                        Some(t.pos + t.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {label}"));
            for pressed in [true, false] {
                frame(
                    app,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ],
                );
            }
        };
        click(&mut app, "···");
        let key = preferences::score_key(&app.current.as_ref().unwrap().info.path);
        for (current, option, geoff) in [
            ("Geoff's DI", "SONFORM Facet", false),
            ("Facet", "Geoff's Guitar DI", true),
        ] {
            click(&mut app, current);
            click(&mut app, option);
            assert_eq!(app.shell.track_popup, Some(0));
            assert_eq!(app.audio.uses_geoff(0), geoff);
            assert_eq!(app.prefs.score_pedals[&key][&0].geoff, geoff);
        }
        click(&mut app, "MIDI");
        assert!(!app.mix[0].realistic);
        app.mix[0].program = 25;
        app.audio.load_score_lanes(&[false], None);
        click(&mut app, "拟真");
        assert!(app.mix[0].realistic && app.audio.lane_exists(0));
        assert_eq!(app.mix[0].program, 25);
        click(&mut app, "TAB");
        click(&mut app, "五线谱 + TAB");
        assert_eq!(app.mix[0].display_staff(), StaffView::Dual);
        app.remember_preferences();
        assert_eq!(app.prefs.scores[&key].tracks[&0].staff, StaffView::Dual);
        assert_eq!(app.prefs.scores[&key].tracks[&0].realistic, Some(true));
        click(&mut app, "···");
        assert_eq!(app.shell.track_popup, None);
    }

    #[test]
    fn dock_controls_target_their_own_track() {
        let mut app = scheduling_fixture();
        app.playing = false;
        app.mix.push(app.mix[0].clone());
        app.mix[1].visible = false;
        app.mix[1].name = "Second".into();
        app.audio.meter_lanes = vec![true, false];
        app.prefs.app.facet_enabled = true;
        let ctx = egui::Context::default();
        ui_theme::setup_look(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1100., 680.));
        let frame = |app: &mut GpStudio, events| {
            let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| app.shell_ui(ui));
            out.textures_delta.clear();
            out.shapes
        };
        frame(&mut app, vec![]);
        // Allow the bottom panel and its nested scroll area to settle.
        for _ in 0..5 { frame(&mut app, vec![]); }
        let shapes = frame(&mut app, vec![]);
        let centers = |label: &str| {
            shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => Some(t.pos + t.galley.size()*0.5),
                _ => None,
            }).collect::<Vec<_>>()
        };
        assert!(centers("FX").is_empty());
        assert_eq!(centers("声像").len(), 1);
        assert!((centers("声像")[0].x - centers("音量")[0].x - 90.).abs() < 1.);
        assert_eq!(centers("···").len(), 2);
        let peaks = centers("dBFS");
        assert_eq!(peaks.len(), 3);
        assert!(peaks.iter().all(|p| screen.contains(*p)));
        // Moving the second channel's dials leaves the first channel untouched.
        let button = |pos, pressed| egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
        };
        let drag = |app: &mut GpStudio, pos: egui::Pos2, dy: f32| {
            let end = pos + egui::vec2(0., dy);
            frame(app, vec![egui::Event::PointerMoved(pos)]);
            frame(app, vec![button(pos, true)]);
            frame(app, vec![egui::Event::PointerMoved(end)]);
            frame(app, vec![button(end, false)]);
        };
        let volume = centers("80%")[1];
        let pan = centers("C")[1];
        drag(&mut app, volume, 24.);
        assert!(app.mix[1].volume < 0.8 && app.mix[1].pan == 0.5);
        drag(&mut app, pan, -24.);
        assert!(app.mix[1].pan > 0.5);
        assert_eq!((app.mix[0].volume, app.mix[0].pan), (0.8, 0.5));
        frame(&mut app, vec![egui::Event::PointerMoved(pan)]);
        for pressed in [true, false, true, false] { frame(&mut app, vec![button(pan, pressed)]); }
        assert_eq!(app.mix[1].pan, 0.5);
        for label in ["M", "S", "谱"] {
            let buttons = centers(label);
            assert_eq!(buttons.len(), 2);
            assert!((buttons[0].x-buttons[1].x).abs() < 1.);
            let pos = buttons[1];
            frame(&mut app, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true,false] {
                frame(&mut app, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                    pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
                }]);
            }
        }
        assert!(app.mix[1].mute && app.mix[1].solo && app.mix[1].visible);
        assert!(!app.mix[0].mute && !app.mix[0].solo && app.mix[0].visible);
        assert_eq!(app.track, 0);

        // Details belong to the requested track without changing the selected score.
        let pos = centers("···")[0];
        for pressed in [true,false] {
            frame(&mut app, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
            }]);
        }
        for _ in 0..3 { frame(&mut app, vec![]); }
        let expanded = frame(&mut app, vec![]);
        for label in ["音源","谱面","打开效果器"] {
            assert!(expanded.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t)
                if t.galley.text() == label && screen.contains(t.pos))), "missing {label}");
        }
    }

    #[test]
    fn welcome_scrolls_to_tenth_recent_score_only() {
        let mut app = scheduling_fixture();
        let info = app.current.take().unwrap().info;
        for i in 1..=14 {
            let mut doc = info.clone();
            doc.title = format!("Recent {i}");
            app.library.push(doc);
        }
        let ctx = egui::Context::default();
        ui_theme::setup_look(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1100., 680.));
        let frame = |app: &mut GpStudio, events| {
            let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| app.shell_ui(ui));
            output.textures_delta.clear();
            output.shapes.into_iter().filter_map(|item| {
                if let egui::Shape::Text(t) = item.shape {
                    if item.clip_rect.contains(t.pos + t.galley.size() * 0.5) {
                        return Some(t.galley.text().to_owned());
                    }
                }
                None
            }).collect::<Vec<_>>()
        };
        for _ in 0..3 { frame(&mut app, vec![]); }
        let first = frame(&mut app, vec![]);
        assert!(first.iter().any(|t|t=="Recent 1"));
        assert!(!first.iter().any(|t|t=="逐轨混音" || t=="标准 MIDI 音源" || t=="LINE-IN 输入"));
        for _ in 0..12 {
            frame(&mut app, vec![egui::Event::PointerMoved(egui::pos2(500.,420.)),egui::Event::MouseWheel {
                phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.,-80.), modifiers: Default::default(),
            }]);
        }
        let last = frame(&mut app,vec![]);
        assert!(last.iter().any(|t|t=="Recent 10"), "{last:?}");
        assert!(!last.iter().any(|t|t=="Recent 11"));
        assert_eq!(app.library.len(),14);
    }

    #[test]
    fn custom_chain_preferences_do_not_touch_the_score() {
        if !cfg!(facet_linked) { return; }
        let mut app = scheduling_fixture();
        app.audio.load_score_lanes(&[true], None);
        let original = app.audio.cabinet_settings(0).unwrap();
        app.audio.ensure_live_board(None).unwrap();
        let mut custom = original.clone();
        custom.enabled = !original.enabled;
        app.audio.set_cabinet(audio::LIVE_BOARD,custom.clone()).unwrap();
        app.capture_pedal_settings(audio::LIVE_BOARD);
        assert_eq!(app.prefs.linein_board.as_ref().unwrap().cabinet,custom);
        assert!(app.prefs.score_pedals.is_empty());
        assert_eq!(app.audio.cabinet_settings(0),Some(original));
        app.audio.load_score_lanes(&[], None);
        assert_eq!(app.audio.cabinet_settings(audio::LIVE_BOARD),Some(custom));
    }

    #[test]
    fn settings_fit_minimum_window_with_many_tracks() {
        use ui_shell::WorkspaceTab::*;
        let mut app = scheduling_fixture();
        app.playing = false;
        app.mix[0].name = "Overdriven Guitar · Lead".repeat(6);
        app.mix.resize(12, app.mix[0].clone());
        app.audio.meter_lanes = vec![true; 12];
        app.mix[1].drum = true;
        app.audio.meter_lanes[1] = false;
        app.audio.meter_lanes[2] = false;
        app.prefs.app.facet_enabled = true;
        app.settings_open = true;
        app.strum = true;
        let ctx = egui::Context::default();
        ui_theme::setup_look(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1100., 680.));
        for tab in [Mixer, Practice, Tone, Score, Library, Input, Plugins] {
            app.shell.tab = tab;
            for _ in 0..3 {
                let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
                ctx.run_ui(input, |ui| app.shell_ui(ui)).textures_delta.clear();
            }
            let rect = ctx.memory(|m| m.area_rect(egui::Id::unique("settings-page"))).unwrap();
            assert!(screen.contains_rect(rect), "{tab:?} exceeds window {rect:?}");
        }
    }

    #[test]
    fn measure_loop_obeys_written_bounds_and_resets_cursors() {
        let mut app = scheduling_fixture();
        app.audio.running = false;
        app.playing = false;
        app.current.as_mut().unwrap().timeline.bars = [0,1,2,1,2,3,4].into_iter()
            .enumerate().map(|(instance, mb)| gp_render::timeline::BarClock {
            swing:false, holds:vec![],
                mb, instance, pass: 1, start_sec: instance as f64 * 2.0,
                seconds: 2.0, beats: 4, quarters: 4.0, unit: 1.0, time: None, bpm: 120.0,
            }).collect();
        app.select_loop(3, 1);
        assert!(!app.playing && app.loop_on);
        app.play();
        assert!(app.playing && app.loop_on);
        assert_eq!(app.loop_segments, [(2.0, 6.0), (10.0, 12.0)]);
        assert_eq!(app.pos, 2.0);
        app.schedule_audio();
        assert_eq!(app.next_note[0], 12);
        let ctx = egui::Context::default();
        for (end, start) in [(6.0, 10.0), (12.0, 2.0)] {
            app.pos = end;
            app.advance_playback(&ctx);
            assert_eq!(app.pos, start);
        }
        app.seek_to(3.5);
        assert!(app.loop_on);
        app.seek_to(12.0);
        assert!(!app.loop_on && app.loop_segments.is_empty());
        app.select_loop(1, 2);
        assert_eq!(app.loop_segments, [(2.0, 6.0)]);
        app.clear_loop();
        assert!(!app.playing && !app.loop_on);
    }

    #[test]
    fn scheduling_window_rolls_with_the_playhead() {
        let mut app = scheduling_fixture();
        // Simulate 20 s of playback at 60 fps-ish steps.
        app.epoch_pos = 0.0;
        for step in 0..40 {
            app.pos = step as f64 * 0.5;
            app.schedule_audio();
        }
        let cursor = app.next_note[0];
        let next_start = if cursor < app.mix[0].notes.len() {
            app.mix[0].notes[cursor].start
        } else {
            f64::INFINITY
        };
        // Horizon is pos + ~6 s; after the last call (pos = 19.5) the cursor
        // must have passed every note that starts before ~24 s. With the old
        // frozen epoch_pos anchor it would have stopped at ~6 s.
        assert!(
            next_start > 20.0,
            "cursor stalled: next unscheduled note starts at {next_start}s, expected well past the first window"
        );
    }
}
