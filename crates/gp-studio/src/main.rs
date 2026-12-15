#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! GP Studio - native Rust desktop UI for reading and practising Guitar Pro scores.
//!
//! The application is a single native process: eframe/egui draws the window,
//! resvg rasterises the Rust SVG pages, and RustySynth + cpal render a
//! multi-timbral SoundFont mix. There is no HTTP server and no browser shell.

mod audio;
mod plugins;
mod score;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Align2, Color32, FontData, FontDefinitions, FontFamily, FontId, Frame, Layout, Margin, Pos2, Rect, RichText, Stroke, TextureId, Vec2};
use score::{DocInfo, LoadedDoc, StaffView, TrackAudio, TrackNote};

const BG: Color32 = Color32::from_rgb(12, 14, 18);
const PANEL: Color32 = Color32::from_rgb(20, 24, 31);
const PANEL_2: Color32 = Color32::from_rgb(27, 32, 41);
const LINE: Color32 = Color32::from_rgb(43, 50, 63);
const TEXT: Color32 = Color32::from_rgb(233, 231, 226);
const MUTED: Color32 = Color32::from_rgb(146, 153, 166);
const MUTED_2: Color32 = Color32::from_rgb(104, 113, 129);
const ACCENT: Color32 = Color32::from_rgb(242, 178, 75);
const ACCENT_DARK: Color32 = Color32::from_rgb(38, 28, 11);
const RED: Color32 = Color32::from_rgb(255, 82, 82);
const GREEN: Color32 = Color32::from_rgb(107, 214, 160);
const PX_PER_MM: f32 = 96.0 / 25.4;
const TRACK_COLORS: [Color32; 8] = [
    Color32::from_rgb(242, 178, 75),
    Color32::from_rgb(104, 173, 255),
    Color32::from_rgb(124, 214, 160),
    Color32::from_rgb(240, 122, 148),
    Color32::from_rgb(193, 143, 255),
    Color32::from_rgb(255, 143, 92),
    Color32::from_rgb(92, 208, 224),
    Color32::from_rgb(202, 218, 111),
];

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("GP Studio - native Guitar Pro reader and multi-track practice player");
        println!("usage: gp-studio [score.gp|score.gpx|score.gpif]");
        return Ok(());
    }
    let start = args.into_iter().find(|a| !a.starts_with("--")).map(PathBuf::from);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("GP Studio")
            .with_inner_size([1320.0, 760.0])
            .with_min_inner_size([1100.0, 680.0]),
        ..Default::default()
    };
    eframe::run_native("GP Studio", options, Box::new(move |cc| Ok(Box::new(GpStudio::new(cc, start)))))
}

fn setup_look(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    if let Ok(bytes) = std::fs::read("C:\\Windows\\Fonts\\msyh.ttc") {
        fonts.font_data.insert("yahei".to_owned(), Arc::new(FontData::from_owned(bytes)));
        for fam in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts.families.entry(fam).or_default().insert(0, "yahei".to_owned());
        }
    }
    ctx.set_fonts(fonts);

    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = PANEL;
    v.faint_bg_color = PANEL_2;
    v.extreme_bg_color = Color32::from_rgb(14, 17, 23);
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = Color32::from_rgb(71, 55, 27);
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.hyperlink_color = ACCENT;
    v.widgets.noninteractive.bg_fill = PANEL;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    v.widgets.inactive.bg_fill = Color32::from_rgb(33, 40, 51);
    v.widgets.inactive.weak_bg_fill = Color32::from_rgb(29, 35, 45);
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(52, 61, 76));
    v.widgets.hovered.bg_fill = Color32::from_rgb(47, 57, 72);
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(43, 52, 66);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(91, 104, 126));
    v.widgets.active.bg_fill = Color32::from_rgb(64, 75, 94);
    v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    ctx.set_visuals(v);
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = Vec2::new(8.0, 7.0);
        style.spacing.button_padding = Vec2::new(10.0, 6.0);
    });
}

fn fmt_time(secs: f64) -> String {
    let s = secs.max(0.0);
    let m = (s / 60.0).floor() as i64;
    let r = s - m as f64 * 60.0;
    format!("{m}:{r:04.1}")
}

fn library_file() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("GPStudio").join("library.json"))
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

fn lower_bound(values: &[f64], t: f64) -> usize {
    let mut lo = 0usize;
    let mut hi = values.len();
    while lo < hi {
        let mid = (lo + hi) / 2;
        if values[mid] < t - 1e-6 { lo = mid + 1; } else { hi = mid; }
    }
    lo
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

/// General MIDI channel for a track. Channel 9 is the percussion channel; the
/// other 15 channels are used round-robin so ordinary tracks keep their own
/// program and mixer settings.
fn channel_for(index: usize, drum: bool) -> i32 {
    if drum {
        9
    } else if index < 9 {
        index as i32
    } else {
        ((index + 1) % 16) as i32
    }
}

/// Give tracks that contain bends a secondary MIDI channel carrying the same
/// program/volume/pan. Pitch bend is channel-wide in General MIDI, so isolating
/// bent tracks keeps their bends from detuning ordinary accompaniment notes.
/// MIDI pitch wheel value for a GPIF bend percentage. Bend channels are set
/// to a ±12 semitone range (RPN 0), so one GPIF unit is always 0.02 semitone:
/// 50% = +1 st, 100% = +2 st (full), 150% = +3 st. Using a wide range keeps
/// three-semitone bends reachable while the 14-bit wheel stays sub-cent accurate.
pub(crate) const BEND_RANGE_SEMITONES: f32 = 12.0;
fn push_pitch_bend(batch: &mut Vec<audio::MidiBatchEvent>, ch: i32, percent: f32, delay: f32) {
    let semitones = percent * 0.02;
    let norm = (semitones / BEND_RANGE_SEMITONES).clamp(-1.0, 1.0);
    let raw = (8192.0 + norm * 8191.0).round().clamp(0.0, 16383.0) as i32;
    batch.push(audio::MidiBatchEvent { channel: ch, command: 0xE0, data1: raw & 0x7F, data2: raw >> 7, delay_secs: delay.max(0.0) });
}

/// Convert a GPIF bend shape (origin -> middle plateau -> destination, with
/// offsets in percent of the beat) into a smooth stream of pitch-bend messages.
fn schedule_bend_curve(batch: &mut Vec<audio::MidiBatchEvent>, ch: i32, bend: &gp_render::model::BendData, start_delay: f32, beat_sec: f32) {
    let mut points = [
        (bend.origin_offset, bend.origin),
        (bend.middle_offset1, bend.middle),
        (bend.middle_offset2, bend.middle),
        (bend.dest_offset, bend.dest),
    ];
    points.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    // Starting pitch (handles pre-bends and bends that begin after the attack).
    push_pitch_bend(batch, ch, bend.origin, start_delay);
    let mut prev_t = 0.0f32;
    let mut prev_v = bend.origin;
    for (t_raw, v) in points {
        let t = t_raw.clamp(0.0, 100.0).max(prev_t);
        if (v - prev_v).abs() < 0.01 && t <= prev_t {
            continue;
        }
        let span = ((t - prev_t) / 100.0 * beat_sec).max(0.0);
        let steps = if (v - prev_v).abs() < 0.01 { 1 } else { (span / 0.025).ceil().max(2.0) as usize };
        let steps = steps.min(40);
        for i in 1..=steps {
            let f = i as f32 / steps as f32;
            let value = prev_v + (v - prev_v) * f;
            let when = start_delay + (prev_t + (t - prev_t) * f) / 100.0 * beat_sec;
            push_pitch_bend(batch, ch, value, when);
        }
        prev_t = t;
        prev_v = v;
    }
}

fn assign_bend_channels(mix: &mut [MixTrack]) {
    let mut used: Vec<i32> = mix.iter().enumerate().map(|(i, t)| channel_for(i, t.drum)).collect();
    for (i, track) in mix.iter_mut().enumerate() {
        track.bend_channel = None;
        if track.drum {
            continue;
        }
        let has_bend = track.notes.iter().any(|n| n.pitches.iter().any(|p| p.bend.is_some()));
        if !has_bend {
            continue;
        }
        let primary = channel_for(i, false);
        let free = (0..16).find(|c| *c != 9 && !used.contains(c));
        if let Some(ch) = free {
            used.push(ch);
            track.bend_channel = Some(ch);
        } else {
            track.bend_channel = Some(primary);
        }
    }
}

#[derive(Clone)]
struct MixTrack {
    name: String,
    notes: Vec<TrackNote>,
    program: u8,
    drum: bool,
    instrument: String,
    mute: bool,
    solo: bool,
    volume: f32,
    pan: f32,
    /// Auxiliary MIDI channel used only for bent pitches of this track.
    bend_channel: Option<i32>,
}

impl MixTrack {
    fn from_audio(audio: &TrackAudio, old: Option<&MixTrack>) -> Self {
        let mut track = Self {
            name: String::new(),
            notes: audio.notes.clone(),
            program: audio.program,
            drum: audio.drum,
            instrument: audio.instrument.clone(),
            mute: false,
            solo: false,
            volume: 0.8,
            pan: 0.5,
            bend_channel: None,
        };
        if let Some(o) = old {
            track.program = o.program;
            track.drum = o.drum;
            track.instrument = o.instrument.clone();
            track.mute = o.mute;
            track.solo = o.solo;
            track.volume = o.volume;
            track.pan = o.pan;
        }
        track
    }

    fn audible(&self, any_solo: bool) -> bool {
        !self.mute && (!any_solo || self.solo)
    }
}

struct GpStudio {
    library: Vec<DocInfo>,
    current: Option<LoadedDoc>,
    mix: Vec<MixTrack>,
    track: usize,
    voice: usize,
    staff: StaffView,
    playing: bool,
    pos: f64,
    speed: f32,
    loop_on: bool,
    follow: bool,
    metro: bool,
    sound: bool,
    volume: f32,
    subdiv: u32,
    zoom: f32,
    next_note: Vec<usize>,
    next_click: usize,
    clicks: Vec<(f64, u8)>,
    clicks_subdiv: u32,
    last_tick: Instant,
    audio: audio::AudioEngine,
    error: Option<String>,
    about: bool,
    follow_key: Option<(usize, usize)>,
    notice: Option<(String, Instant)>,
    /// Plugin discovery, commands and the report window state.
    plugins: plugins::PluginPanel,
    /// Sidebar section fold state (true = expanded).
    lib_open: bool,
    plugins_open: bool,
    tracks_open: bool,
}

/// Draw a clickable sidebar section title with a fold arrow. Clicking either
/// the arrow or the title toggles `open`; the caller hides the section body
/// while it is false. The arrow is painted rather than a font glyph so it
/// renders on every bundled font.
fn section_toggle(ui: &mut egui::Ui, title: &str, open: &mut bool) {
    let mut clicked = false;
    let (arrow_rect, arrow_resp) = ui.allocate_exact_size(Vec2::new(9.0, 12.0), egui::Sense::click());
    let c = arrow_rect.center();
    let pts = if *open {
        vec![c + Vec2::new(-4.0, -2.0), c + Vec2::new(4.0, -2.0), c + Vec2::new(0.0, 3.0)]
    } else {
        vec![c + Vec2::new(-2.0, -4.0), c + Vec2::new(3.0, 0.0), c + Vec2::new(-2.0, 4.0)]
    };
    let arrow_color = if arrow_resp.hovered() { TEXT } else { MUTED_2 };
    ui.painter().add(egui::Shape::convex_polygon(pts, arrow_color, Stroke::NONE));
    if arrow_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if arrow_resp.on_hover_text(if *open { "点击折叠" } else { "点击展开" }).clicked() {
        clicked = true;
    }
    // Clicking the title text toggles too; the text is a clickable Label.
    let label = egui::Label::new(RichText::new(title).size(10.0).strong().color(ACCENT))
        .sense(egui::Sense::click());
    let resp = ui.add(label);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if resp.on_hover_text(if *open { "点击折叠" } else { "点击展开" }).clicked() {
        clicked = true;
    }
    if clicked {
        *open = !*open;
    }
}

impl GpStudio {
    fn new(cc: &eframe::CreationContext<'_>, start: Option<PathBuf>) -> Self {
        setup_look(&cc.egui_ctx);
        let mut app = Self {
            library: load_library(),
            current: None,
            mix: Vec::new(),
            track: 0,
            voice: 0,
            staff: StaffView::Auto,
            playing: false,
            pos: 0.0,
            speed: 1.0,
            loop_on: false,
            follow: true,
            metro: false,
            sound: true,
            volume: 0.68,
            subdiv: 1,
            zoom: 0.0,
            next_note: Vec::new(),
            next_click: 0,
            clicks: Vec::new(),
            clicks_subdiv: 1,
            last_tick: Instant::now(),
            audio: audio::AudioEngine::new(),
            error: None,
            about: false,
            follow_key: None,
            notice: None,
            plugins: plugins::PluginPanel::new(),
            lib_open: true,
            plugins_open: true,
            tracks_open: true,
        };
        if let Some(path) = start {
            app.open_path(&cc.egui_ctx, &path);
        }
        app
    }

    fn open_dialog(&mut self, ctx: &egui::Context) {
        let picked = rfd::FileDialog::new()
            .set_title("打开 Guitar Pro 乐谱")
            .add_filter("Guitar Pro", &["gp", "gpx", "gpif"])
            .pick_file();
        if let Some(path) = picked {
            self.open_path(ctx, &path);
        }
    }

    fn open_path(&mut self, ctx: &egui::Context, path: &Path) {
        self.pause();
        match score::load_document(ctx, path, 0, 0, StaffView::Auto) {
            Ok(doc) => {
                self.track = 0;
                self.voice = 0;
                self.staff = StaffView::Auto;
                self.error = None;
                self.install_doc(ctx, doc);
            }
            Err(e) => {
                self.error = Some(format!("{e:#}"));
            }
        }
    }

    fn install_doc(&mut self, ctx: &egui::Context, doc: LoadedDoc) {
        self.info_upsert(&doc.info);
        let title = doc.info.title.clone();
        let names = doc.info.tracks.clone();
        self.mix = doc.tracks_audio.iter().enumerate().map(|(i, a)| {
            let mut m = MixTrack::from_audio(a, None);
            m.name = names.get(i).cloned().unwrap_or_else(|| format!("轨道 {}", i + 1));
            m
        }).collect();
        assign_bend_channels(&mut self.mix);
        self.current = Some(doc);
        self.playing = false;
        self.pos = 0.0;
        self.next_note = vec![0; self.mix.len()];
        self.next_click = 0;
        self.last_tick = Instant::now();
        self.follow_key = None;
        self.audio.clear();
        self.apply_mix();
        self.rebuild_clicks();
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!("{title} - GP Studio")));
        self.notice = Some((format!("已打开 {title} · {} 条音轨", self.mix.len()), Instant::now()));
    }

    fn info_upsert(&mut self, info: &DocInfo) {
        self.library.retain(|d| d.path != info.path);
        self.library.insert(0, info.clone());
        self.library.truncate(24);
        save_library(&self.library);
    }

    fn rebuild_clicks(&mut self) {
        let Some(doc) = &self.current else { self.clicks.clear(); return; };
        self.clicks = doc.timeline.clicks(self.subdiv).into_iter().map(|(t, kind)| {
            let k = match kind { "accent" => 0, "beat" => 1, _ => 2 };
            (t, k)
        }).collect();
        self.clicks_subdiv = self.subdiv;
    }

    fn reload_current(&mut self, ctx: &egui::Context) {
        let Some(path) = self.current.as_ref().map(|d| d.info.path.clone()) else { return; };
        let was_playing = self.playing;
        let old_pos = self.pos;
        let old_mix = std::mem::take(&mut self.mix);
        // Keep the transport state. Rendering the newly selected track's pages
        // takes a moment, after which the same playhead continues with the mix.
        self.audio.clear();
        match score::load_document(ctx, &path, self.track, self.voice, self.staff) {
            Ok(doc) => {
                let total = doc.timeline.total_sec;
                self.info_upsert(&doc.info);
                let title = doc.info.title.clone();
                let names = doc.info.tracks.clone();
                self.mix = doc.tracks_audio.iter().enumerate().map(|(i, a)| {
                    let mut m = MixTrack::from_audio(a, old_mix.get(i));
                    m.name = names.get(i).cloned().unwrap_or_else(|| format!("轨道 {}", i + 1));
                    m
                }).collect();
                assign_bend_channels(&mut self.mix);
                self.current = Some(doc);
                self.pos = old_pos.min(total);
                self.playing = was_playing;
                self.next_note = self.mix.iter().map(|t| lower_note(&t.notes, self.pos)).collect();
                self.last_tick = Instant::now();
                self.follow_key = None;
                self.audio.clear();
                self.apply_mix();
                self.rebuild_clicks();
                self.next_click = self.lower_click(self.pos);
                ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!("{title} - GP Studio")));
                ctx.request_repaint();
            }
            Err(e) => {
                self.mix = old_mix;
                self.error = Some(format!("{e:#}"));
                self.playing = was_playing;
                self.last_tick = Instant::now();
                self.apply_mix();
                self.reset_note_cursors();
                self.next_click = self.lower_click(self.pos);
            }
        }
    }

    fn total(&self) -> f64 {
        self.current.as_ref().map(|d| d.timeline.total_sec).unwrap_or(0.0)
    }

    fn lower_click(&self, t: f64) -> usize {
        let v: Vec<f64> = self.clicks.iter().map(|(t, _)| *t).collect();
        lower_bound(&v, t)
    }

    fn reset_note_cursors(&mut self) {
        self.next_note = self.mix.iter().map(|t| lower_note(&t.notes, self.pos)).collect();
    }

    /// Push the current track programs, volumes and pans into the MIDI engine.
    fn apply_mix(&self) {
        self.audio.set_master_volume(self.volume * 0.95);
        // Percussion channel: shared by drum tracks and the metronome.
        self.audio.midi(9, 0xC0, 0, 0);
        self.audio.midi(9, 0xB0, 7, 127);
        self.audio.midi(9, 0xB0, 10, 64);
        self.audio.midi(9, 0xB0, 91, 18);
        self.audio.midi(9, 0xB0, 93, 12);
        for (i, t) in self.mix.iter().enumerate() {
            if t.drum { continue; }
            let primary = channel_for(i, false);
            let mut channels = vec![primary];
            if let Some(aux) = t.bend_channel {
                if aux != primary {
                    channels.push(aux);
                }
            }
            for ch in channels {
                self.audio.midi(ch, 0xC0, t.program as i32, 0);
                self.audio.midi(ch, 0xB0, 7, (t.volume.clamp(0.0, 1.0) * 127.0).round() as i32);
                self.audio.midi(ch, 0xB0, 10, (t.pan.clamp(0.0, 1.0) * 127.0).round() as i32);
                self.audio.midi(ch, 0xB0, 91, 26);
                self.audio.midi(ch, 0xB0, 93, 18);
                // RPN 0: pitch-bend sensitivity = 12 semitones / 0 cents.
                self.audio.midi(ch, 0xB0, 101, 0);
                self.audio.midi(ch, 0xB0, 100, 0);
                self.audio.midi(ch, 0xB0, 6, BEND_RANGE_SEMITONES as i32);
                self.audio.midi(ch, 0xB0, 38, 0);
                // Centre the pitch wheel (8192 = LSB 0 / MSB 64) on every
                // resynchronisation so a stopped bend never leaves a channel detuned.
                self.audio.midi(ch, 0xE0, 0, 64);
            }
        }
    }

    /// Stop all voices, re-apply mixer state and restart scheduling at the
    /// current transport position. Used for seek, speed changes and mute/solo.
    fn resync_mix(&mut self) {
        self.audio.clear();
        self.apply_mix();
        self.reset_note_cursors();
        self.next_click = self.lower_click(self.pos);
        self.last_tick = Instant::now();
    }

    fn play(&mut self) {
        if self.current.is_none() || self.playing { return; }
        let total = self.total();
        if self.pos >= total - 1e-6 {
            self.pos = 0.0;
            self.reset_note_cursors();
            self.next_click = 0;
            self.audio.clear();
            self.apply_mix();
        }
        self.playing = true;
        self.last_tick = Instant::now();
        self.follow_key = None;
    }

    fn pause(&mut self) {
        if self.playing {
            self.playing = false;
            self.audio.clear();
            self.apply_mix();
        }
    }

    fn seek_to(&mut self, t: f64) {
        self.pos = t.clamp(0.0, self.total());
        self.reset_note_cursors();
        self.next_click = self.lower_click(self.pos);
        self.follow_key = None;
        self.last_tick = Instant::now();
        self.audio.clear();
        self.apply_mix();
    }

    fn reset_scheduling(&mut self) {
        self.reset_note_cursors();
        self.next_click = self.lower_click(self.pos);
        self.last_tick = Instant::now();
        self.audio.clear();
        self.apply_mix();
    }

    fn handle_keys(&mut self, ctx: &egui::Context) {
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
        let dt = now.duration_since(self.last_tick).as_secs_f64();
        self.last_tick = now;
        self.pos += dt * self.speed as f64;
        let total = self.total();
        if self.pos >= total {
            if self.loop_on {
                self.pos = 0.0;
                for n in &mut self.next_note { *n = 0; }
                self.next_click = 0;
                self.audio.clear();
                self.apply_mix();
            } else {
                self.pos = total;
                self.playing = false;
                self.audio.clear();
                self.apply_mix();
                return;
            }
        }
        self.schedule_audio();
        ctx.request_repaint_after(Duration::from_millis(16));
    }

    fn schedule_audio(&mut self) {
        if self.current.is_none() { return; }
        let speed = self.speed.max(0.1) as f64;
        let horizon = self.pos + 0.10 * speed;
        let any_solo = self.mix.iter().any(|t| t.solo);
        let mut batch: Vec<audio::MidiBatchEvent> = Vec::new();
        let push = |batch: &mut Vec<audio::MidiBatchEvent>, ch: i32, command: i32, data1: i32, data2: i32, delay: f32| {
            batch.push(audio::MidiBatchEvent { channel: ch, command, data1, data2, delay_secs: delay });
        };
        for (ti, track) in self.mix.iter().enumerate() {
            if self.next_note.len() <= ti { continue; }
            let next = &mut self.next_note[ti];
            if !self.sound || !track.audible(any_solo) {
                while *next < track.notes.len() && track.notes[*next].start <= horizon { *next += 1; }
                continue;
            }
            let ch = channel_for(ti, track.drum);
            while *next < track.notes.len() && track.notes[*next].start <= horizon {
                let note = &track.notes[*next];
                *next += 1;
                let delay = ((note.start - self.pos) / speed).max(0.0) as f32;
                let dur = (note.dur / speed).max(0.05) as f32;
                let velocity = if track.drum {
                    (104.0 * track.volume).round().clamp(1.0, 127.0) as i32
                } else {
                    100
                };
                for pitch in &note.pitches {
                    // Bent pitches live on the track's auxiliary channel so a
                    // channel-wide wheel movement never detunes held chord tones.
                    let note_ch = if pitch.bend.is_some() { track.bend_channel.unwrap_or(ch) } else { ch };
                    let velocity = if track.drum {
                        velocity
                    } else {
                        (velocity as f32 * pitch.velocity).round().clamp(1.0, 127.0) as i32
                    };
                    if let Some(bend) = &pitch.bend {
                        schedule_bend_curve(&mut batch, note_ch, bend, delay, (pitch.beat_sec / speed) as f32);
                    }
                    push(&mut batch, note_ch, 0x90, pitch.midi, velocity, delay);
                    push(&mut batch, note_ch, 0x80, pitch.midi, 0, delay + dur);
                    if pitch.bend.is_some() {
                        // Release the wheel back to centre at note-off. For two
                        // consecutive bent notes the reset is queued first and
                        // the next note's bend curve is queued after it on the
                        // same frame, so the new bend starts from its own value.
                        push(&mut batch, note_ch, 0xE0, 0, 64, delay + dur);
                    }
                }
            }
        }
        if self.metro {
            while self.next_click < self.clicks.len() && self.clicks[self.next_click].0 <= horizon {
                let (t, kind) = self.clicks[self.next_click];
                self.next_click += 1;
                let delay = ((t - self.pos) / speed).max(0.0) as f32;
                // GM percussion: hi wood block for accents, low wood block for
                // beats and a side stick for subdivisions.
                let note = match kind { 0 => 76, 1 => 77, _ => 37 };
                let velocity = match kind { 0 => 118, 1 => 94, _ => 58 };
                push(&mut batch, 9, 0x90, note, velocity, delay);
                push(&mut batch, 9, 0x80, note, 0, delay + 0.06);
            }
        } else {
            while self.next_click < self.clicks.len() && self.clicks[self.next_click].0 <= horizon { self.next_click += 1; }
        }
        // One lock, one sort per UI frame instead of two locks per pitch. This
        // keeps the cpal callback from waiting behind a storm of small batches
        // while a chord is strummed.
        self.audio.midi_batch(&batch);
    }

    fn toast(&mut self, text: impl Into<String>) {
        self.notice = Some((text.into(), Instant::now()));
    }

    // ------------------------------------------------------------------ UI

    /// Returns (live mixer change, reset needed, track to display).
    fn sidebar(&mut self, ui: &mut egui::Ui) -> (bool, bool, Option<usize>) {
        let mut live = false;
        let mut reset_mix = false;
        let mut select_track: Option<usize> = None;
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("GP").size(19.0).strong().color(ACCENT));
            ui.vertical(|ui| {
                ui.label(RichText::new("GP Studio").size(15.5).strong().color(TEXT));
                ui.label(RichText::new("READER  ·  MULTITRACK  ·  PRACTICE").size(8.0).color(MUTED_2));
            });
        });
        ui.add_space(7.0);
        let open = egui::Button::new(RichText::new("+  打开 GP 文件").size(12.5).strong().color(ACCENT))
            .fill(Color32::from_rgb(38, 31, 20))
            .stroke(Stroke::new(1.0, Color32::from_rgb(81, 64, 36)))
            .corner_radius(9.0)
            .min_size(Vec2::new(ui.available_width(), 34.0));
        if ui.add(open).clicked() {
            self.open_dialog(ui.ctx());
        }
        ui.add_space(7.0);
        ui.horizontal(|ui| {
            section_toggle(ui, "文件库", &mut self.lib_open);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(format!("{}", self.library.len())).size(9.0).color(MUTED_2));
            });
        });

        let mut pick: Option<PathBuf> = None;
        let mut remove: Option<PathBuf> = None;
        let current_path = self.current.as_ref().map(|d| d.info.path.clone());
        if self.lib_open {
        egui::ScrollArea::vertical().id_salt("library-scroll").max_height(128.0).auto_shrink([false, true]).show(ui, |ui| {
            if self.library.is_empty() {
                ui.add_space(10.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("还没有打开乐谱").color(MUTED).size(11.5));
                    ui.label(RichText::new("拖入文件，或点击上方按钮").color(MUTED_2).size(10.0));
                });
            }
            for item in &self.library {
                let active = current_path.as_deref() == Some(item.path.as_path());
                let fill = if active { Color32::from_rgb(29, 36, 48) } else { Color32::TRANSPARENT };
                let stroke = if active { Stroke::new(1.0, Color32::from_rgb(55, 67, 86)) } else { Stroke::NONE };
                let frame = Frame::NONE.fill(fill).stroke(stroke).corner_radius(7.0).inner_margin(Margin::symmetric(8, 5));
                let resp = frame.show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        if active { ui.label(RichText::new("|").size(14.0).strong().color(ACCENT)); }
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&item.title).size(12.0).strong().color(if active { TEXT } else { Color32::from_rgb(211, 214, 220) }));
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&item.format).size(8.5).color(ACCENT).background_color(Color32::from_rgb(43, 34, 20)));
                                ui.label(RichText::new(format!("{} 小节", item.bars)).size(9.0).color(MUTED_2));
                            });
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(egui::Button::new(RichText::new("×").color(MUTED_2)).frame(false)).on_hover_text("从文件库移除").clicked() {
                                remove = Some(item.path.clone());
                            }
                        });
                    });
                }).response.interact(egui::Sense::click());
                if resp.clicked() { pick = Some(item.path.clone()); }
            }
        });
        }

        if let Some(path) = remove {
            self.library.retain(|d| d.path != path);
            save_library(&self.library);
            if self.current.as_ref().map(|d| &d.info.path) == Some(&path) {
                self.pause();
                self.current = None;
                self.mix.clear();
            }
        }
        if let Some(path) = pick { self.open_dialog_path(ui.ctx(), path); }

        ui.add_space(5.0);
        ui.separator();
        ui.add_space(3.0);
        self.plugin_section(ui);
        ui.add_space(4.0);
        ui.separator();
        ui.add_space(2.0);
        let any_solo = self.mix.iter().any(|t| t.solo);
        let track_count = self.mix.len();
        ui.horizontal(|ui| {
            section_toggle(ui, "音轨 / MIXER", &mut self.tracks_open);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(format!("{track_count} 轨")).size(9.0).color(MUTED_2));
            });
        });
        if self.tracks_open {
        if !self.mix.is_empty() {
            ui.label(RichText::new("点击轨道名切换谱面 · M 静音 · S 独奏").size(8.5).color(MUTED_2));
        }
        ui.add_space(2.0);

        let mut track_scroll = egui::ScrollArea::vertical().id_salt("tracks-panel").auto_shrink([false, false]);
        track_scroll = track_scroll.max_height((ui.available_height() - 36.0).max(140.0));
        track_scroll.show(ui, |ui| {
            if self.mix.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(18.0);
                    ui.label(RichText::new("打开乐谱后显示全部音轨").size(10.5).color(MUTED_2));
                });
            }
            for i in 0..self.mix.len() {
                let active = i == self.track;
                let audible = self.mix[i].audible(any_solo);
                let color = TRACK_COLORS[i % TRACK_COLORS.len()];
                let fill = if active { Color32::from_rgb(28, 35, 47) } else { Color32::from_rgb(22, 26, 34) };
                let stroke = if active { Stroke::new(1.0, Color32::from_rgb(62, 76, 98)) } else { Stroke::new(1.0, Color32::from_rgb(34, 40, 52)) };
                Frame::NONE.fill(fill).stroke(stroke).corner_radius(8.0).inner_margin(Margin::symmetric(8, 6)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let track = &mut self.mix[i];
                    ui.horizontal(|ui| {
                        let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(3.0, 15.0), egui::Sense::hover());
                        ui.painter().rect_filled(bar_rect, 1.0, if audible { color } else { Color32::from_rgb(62, 68, 78) });
                        let name_w = (ui.available_width() - 54.0).max(90.0);
                        let name_resp = ui.add_sized(
                            Vec2::new(name_w, 22.0),
                            egui::Button::new(RichText::new(format!("{}. {}", i + 1, track.name)).size(11.5).strong().color(if active { TEXT } else if audible { Color32::from_rgb(203, 207, 214) } else { MUTED_2 })).frame(false),
                        ).on_hover_text("点击整行切换显示这条音轨的谱面");
                        if name_resp.clicked() { select_track = Some(i); }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let solo_color = if track.solo { ACCENT_DARK } else { TEXT };
                            let solo = egui::Button::new(RichText::new("S").size(10.0).strong().color(solo_color))
                                .fill(if track.solo { ACCENT } else { Color32::from_rgb(34, 41, 53) })
                                .stroke(Stroke::NONE).corner_radius(4.0).min_size(Vec2::new(22.0, 20.0));
                            if ui.add(solo).on_hover_text("独奏：只听带 S 的音轨").clicked() { track.solo = !track.solo; reset_mix = true; }
                            let mute_color = if track.mute { Color32::from_rgb(20, 14, 14) } else { TEXT };
                            let mute = egui::Button::new(RichText::new("M").size(10.0).strong().color(mute_color))
                                .fill(if track.mute { RED } else { Color32::from_rgb(34, 41, 53) })
                                .stroke(Stroke::NONE).corner_radius(4.0).min_size(Vec2::new(22.0, 20.0));
                            if ui.add(mute).on_hover_text("静音这条音轨").clicked() { track.mute = !track.mute; reset_mix = true; }
                        });
                    });
                    if track.drum {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Drum Kit").size(10.0).color(MUTED));
                            ui.label(RichText::new("· GM 打击乐").size(9.0).color(MUTED_2));
                            if track.solo { ui.label(RichText::new("SOLO").size(8.5).color(ACCENT)); }
                            if track.mute { ui.label(RichText::new("MUTED").size(8.5).color(RED)); }
                        });
                    } else {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("音色").size(9.0).color(MUTED_2));
                            egui::ComboBox::from_id_salt(("track-inst", i)).width(158.0).selected_text(track.instrument.as_str()).show_ui(ui, |ui| {
                                for (group, items) in score::INSTRUMENT_GROUPS {
                                    ui.label(RichText::new(*group).size(8.5).strong().color(ACCENT));
                                    for (program, label) in *items {
                                        if ui.selectable_value(&mut track.program, *program, *label).changed() {
                                            track.instrument = (*label).to_string();
                                            reset_mix = true;
                                        }
                                    }
                                    ui.separator();
                                }
                            });
                        });
                    }
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        ui.label(RichText::new("音量").size(9.0).color(MUTED_2));
                        ui.spacing_mut().slider_width = 58.0;
                        let vr = ui.add(egui::Slider::new(&mut track.volume, 0.0..=1.0).show_value(false)).on_hover_text(format!("音量 {:.0}%", track.volume * 100.0));
                        if vr.changed() { live = true; }
                        ui.label(RichText::new("声像").size(9.0).color(MUTED_2));
                        ui.spacing_mut().slider_width = 48.0;
                        let pr = ui.add(egui::Slider::new(&mut track.pan, 0.0..=1.0).show_value(false)).on_hover_text(if track.pan < 0.49 { "偏左" } else if track.pan > 0.51 { "偏右" } else { "居中" });
                        if pr.changed() { live = true; }
                    });
                });
                ui.add_space(4.0);
            }
        });
        }

        ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("● 本地处理 · 无网络请求").size(9.0).color(MUTED_2));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(egui::Button::new(RichText::new("关于").size(9.5).color(MUTED_2)).frame(false)).clicked() {
                        self.about = true;
                    }
                });
            });
            ui.separator();
        });
        (live, reset_mix, select_track)
    }

    /// 插件：就绪状态、每个命令一个按钮，以及调用失败时的红色错误行。
    fn plugin_section(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            section_toggle(ui, "插件", &mut self.plugins_open);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let rescan = egui::Button::new(RichText::new("重新扫描").size(8.5).color(MUTED_2)).frame(false);
                if ui.add(rescan).on_hover_text("重新扫描 plugins/ 目录").clicked() {
                    self.plugins.reload();
                }
                ui.label(RichText::new(format!("{} 个", self.plugins.entries.len())).size(8.5).color(MUTED_2));
            });
        });
        if !self.plugins_open {
            return;
        }
        let has_doc = self.current.is_some();
        let mut pending: Option<(usize, String)> = None;
        if self.plugins.entries.is_empty() {
            Frame::NONE
                .fill(Color32::from_rgb(22, 26, 34))
                .stroke(Stroke::new(1.0, Color32::from_rgb(34, 40, 52)))
                .corner_radius(8.0)
                .inner_margin(Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("未找到插件").size(10.5).color(MUTED));
                    ui.label(RichText::new("把插件放进 plugins/ 目录后点「重新扫描」").size(8.5).color(MUTED_2));
                });
        } else {
            egui::ScrollArea::vertical().id_salt("plugins-panel").max_height(188.0).auto_shrink([false, true]).show(ui, |ui| {
                for index in 0..self.plugins.entries.len() {
                    let entry = &self.plugins.entries[index];
                    let stroke = if entry.ready { Stroke::new(1.0, Color32::from_rgb(41, 49, 63)) } else { Stroke::new(1.0, Color32::from_rgb(34, 40, 52)) };
                    Frame::NONE
                        .fill(Color32::from_rgb(22, 26, 34))
                        .stroke(stroke)
                        .corner_radius(8.0)
                        .inner_margin(Margin::symmetric(8, 6))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&entry.name).size(11.5).strong().color(TEXT));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(RichText::new(format!("v{}", entry.version)).size(8.5).color(MUTED_2));
                                });
                            });
                            let state_color = if entry.ready { GREEN } else { MUTED_2 };
                            let state = ui
                                .horizontal(|ui| {
                                    ui.label(RichText::new("●").size(7.0).color(state_color));
                                    ui.label(RichText::new(&entry.state).size(9.0).color(state_color));
                                })
                                .response;
                            if !entry.detail.is_empty() {
                                state.on_hover_text(&entry.detail);
                            }
                            if entry.ready && !entry.commands.is_empty() {
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    for command in &entry.commands {
                                        let label = plugins::command_label(command);
                                        let button = egui::Button::new(RichText::new(label).size(10.5).color(if has_doc { TEXT } else { MUTED_2 }))
                                            .fill(Color32::from_rgb(33, 40, 51))
                                            .stroke(Stroke::new(1.0, LINE))
                                            .corner_radius(6.0)
                                            .min_size(Vec2::new(52.0, 22.0));
                                        let resp = if has_doc {
                                            ui.add(button).on_hover_text(format!("运行 {}", entry.name))
                                        } else {
                                            ui.add_enabled(false, button).on_hover_text("先打开一个乐谱文件")
                                        };
                                        if resp.clicked() {
                                            pending = Some((index, command.clone()));
                                        }
                                    }
                                });
                            }
                            if entry.ready && !has_doc {
                                ui.label(RichText::new("先打开乐谱，插件命令才可用").size(8.5).color(MUTED_2));
                            }
                        });
                    ui.add_space(4.0);
                }
            });
        }

        if let Some((index, command)) = pending {
            let plugin_name = self.plugins.entries.get(index).map(|e| e.name.clone()).unwrap_or_default();
            let names: Vec<String> = self.mix.iter().map(|m| m.name.clone()).collect();
            let document = self.current.as_ref().map(|doc| plugins::document_info(doc, &names));
            match self.plugins.invoke(index, &command, document) {
                Ok(report) => {
                    self.plugins.report = Some(plugins::PluginReport::new(&plugin_name, &command, report));
                    self.plugins.report_open = true;
                    self.plugins.error = None;
                }
                Err(message) => {
                    self.plugins.error = Some(format!("{} 失败：{message}", plugins::command_label(&command)));
                }
            }
        }
        if let Some(error) = self.plugins.error.clone() {
            ui.label(RichText::new(error).size(9.0).color(RED));
        }
    }

    fn open_dialog_path(&mut self, ctx: &egui::Context, path: PathBuf) {
        if self.current.as_ref().map(|d| &d.info.path) == Some(&path) {
            self.toast("这份乐谱已经打开");
            return;
        }
        self.open_path(ctx, &path);
    }

    fn topbar(&mut self, ui: &mut egui::Ui) -> bool {
        let mut reload = false;
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("当前乐谱").size(9.0).color(MUTED_2));
                if let Some(doc) = &self.current {
                    ui.label(RichText::new(&doc.info.title).size(15.0).strong().color(TEXT));
                    let mut parts: Vec<String> = Vec::new();
                    if let Some(name) = doc.info.tracks.get(self.track) {
                        parts.push(format!("查看 {}. {}", self.track + 1, name));
                    }
                    if !doc.info.artist.trim().is_empty() {
                        parts.push(doc.info.artist.trim().to_string());
                    }
                    let prefix = if parts.is_empty() { String::new() } else { format!("{} · ", parts.join(" · ")) };
                    ui.label(RichText::new(format!("{prefix}{} · {} 轨 · {} 小节 · {} 页", doc.info.format, doc.info.tracks.len(), doc.info.bars, doc.pages.len())).size(10.0).color(MUTED_2));
                } else {
                    ui.label(RichText::new("未打开文件").size(15.0).strong().color(MUTED));
                    ui.label(RichText::new("选择一个 Guitar Pro 文件开始").size(10.0).color(MUTED_2));
                }
            });
            if self.current.is_some() {
                // Track selection lives exclusively in the mixer on the left;
                // the top bar only changes notation view settings.
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    egui::ComboBox::from_id_salt("top-staff").width(84.0).selected_text(self.staff.label()).show_ui(ui, |ui| {
                        for i in 0..3 {
                            let v = StaffView::from_index(i);
                            if ui.selectable_value(&mut self.staff, v, v.label()).changed() { reload = true; }
                        }
                    });
                    egui::ComboBox::from_id_salt("top-voice").width(78.0).selected_text(format!("声部 {}", self.voice + 1)).show_ui(ui, |ui| {
                        for v in 0..2usize {
                            if ui.selectable_value(&mut self.voice, v, format!("声部 {}", v + 1)).changed() { reload = true; }
                        }
                    });
                });
            }
        });
        reload
    }

    fn transport(&mut self, ui: &mut egui::Ui) {
        let total = self.total();
        let has_doc = self.current.is_some();
        ui.horizontal(|ui| {
            let label = if self.playing { "暂停" } else { "播放" };
            let play = egui::Button::new(RichText::new(label).size(13.0).strong().color(ACCENT_DARK))
                .fill(ACCENT)
                .stroke(Stroke::NONE)
                .corner_radius(8.0)
                .min_size(Vec2::new(84.0, 32.0));
            if ui.add_enabled(has_doc, play).clicked() {
                if self.playing { self.pause(); } else { self.play(); }
            }
            let back = egui::Button::new(RichText::new("开头").size(11.5).color(TEXT))
                .fill(Color32::from_rgb(33, 40, 51))
                .stroke(Stroke::new(1.0, LINE))
                .corner_radius(8.0)
                .min_size(Vec2::new(64.0, 32.0));
            if ui.add_enabled(has_doc, back).clicked() {
                self.pause();
                self.seek_to(0.0);
            }
            ui.label(RichText::new(format!("{} / {}", fmt_time(self.pos), fmt_time(total))).size(11.0).color(MUTED).monospace());
            let mut p = self.pos;
            let w = (ui.available_width() - 10.0).max(120.0);
            ui.spacing_mut().slider_width = w;
            let resp = ui.add_enabled(has_doc, egui::Slider::new(&mut p, 0.0..=total.max(0.01)).show_value(false));
            if resp.changed() { self.seek_to(p); }
        });
        ui.add_space(1.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("速度").size(10.0).color(MUTED_2));
            let mut changed_speed = false;
            egui::ComboBox::from_id_salt("speed").width(68.0).selected_text(format!("{}×", self.speed)).show_ui(ui, |ui| {
                for v in [0.5f32, 0.75, 1.0, 1.25, 1.5, 2.0] {
                    if ui.selectable_value(&mut self.speed, v, format!("{v}×")).changed() { changed_speed = true; }
                }
            });
            if changed_speed { self.reset_scheduling(); }
            ui.separator();
            ui.checkbox(&mut self.loop_on, RichText::new("循环").size(11.0).color(TEXT));
            ui.checkbox(&mut self.follow, RichText::new("跟随").size(11.0).color(TEXT));
            let old_metro = self.metro;
            let old_sound = self.sound;
            ui.checkbox(&mut self.metro, RichText::new("节拍器").size(11.0).color(TEXT));
            ui.checkbox(&mut self.sound, RichText::new("音轨声音").size(11.0).color(TEXT));
            if old_metro != self.metro || old_sound != self.sound { self.resync_mix(); }
            ui.label(RichText::new("总音量").size(10.0).color(MUTED_2));
            let vr = ui.add(egui::Slider::new(&mut self.volume, 0.0..=1.0).show_value(false));
            if vr.changed() { self.apply_mix(); }
            ui.separator();
            ui.label(RichText::new("节拍细分").size(10.0).color(MUTED_2));
            let old_subdiv = self.subdiv;
            egui::ComboBox::from_id_salt("subdiv").width(68.0).selected_text(match self.subdiv { 1 => "每拍", 2 => "八分", 3 => "三连", _ => "十六分" }).show_ui(ui, |ui| {
                for (v, label) in [(1u32, "每拍"), (2, "八分"), (3, "三连"), (4, "十六分")] {
                    ui.selectable_value(&mut self.subdiv, v, label);
                }
            });
            if old_subdiv != self.subdiv { self.rebuild_clicks(); self.reset_scheduling(); }
            ui.separator();
            ui.label(RichText::new("缩放").size(10.0).color(MUTED_2));
            let labels = ["适应宽度", "50%", "75%", "100%", "125%", "150%", "200%"];
            let vals = [0.0f32, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
            let text = self.zoom_label();
            egui::ComboBox::from_id_salt("zoom").width(82.0).selected_text(text).show_ui(ui, |ui| {
                for (label, v) in labels.iter().zip(vals.iter()) {
                    ui.selectable_value(&mut self.zoom, *v, *label);
                }
            });
        });
    }

    fn zoom_label(&self) -> &'static str {
        match self.zoom {
            0.0 => "适应宽度",
            0.5 => "50%",
            0.75 => "75%",
            1.0 => "100%",
            1.25 => "125%",
            1.5 => "150%",
            2.0 => "200%",
            _ => "自定义",
        }
    }

    fn welcome(&mut self, ui: &mut egui::Ui) {
        ui.with_layout(Layout::top_down(Align::Center), |ui| {
            ui.add_space((ui.available_height() * 0.14).max(20.0));
            Frame::NONE
                .fill(Color32::from_rgb(23, 28, 36))
                .stroke(Stroke::new(1.0, Color32::from_rgb(45, 54, 68)))
                .corner_radius(16.0)
                .inner_margin(Margin::symmetric(32, 28))
                .show(ui, |ui| {
                    ui.set_width(560.0);
                    ui.label(RichText::new("LOCAL FIRST  ·  MULTITRACK").size(9.5).strong().color(ACCENT));
                    ui.add_space(5.0);
                    ui.label(RichText::new("把乐队放进同一个播放器。").size(23.0).strong().color(TEXT));
                    ui.add_space(7.0);
                    ui.label(RichText::new("GP Studio 读取每条音轨并同时演奏：主音、节奏、贝斯和鼓各用独立音色、音量与声像。内置 RustySynth 与 GeneralUser GS 采样库，全部在本机处理。").size(12.0).color(MUTED));
                    ui.add_space(18.0);
                    let drop = egui::Button::new(RichText::new("+  拖入或打开 .gp / .gpx / .gpif").size(14.0).strong().color(ACCENT))
                        .fill(Color32::from_rgb(20, 25, 34))
                        .stroke(Stroke::new(1.0, Color32::from_rgb(67, 76, 92)))
                        .corner_radius(12.0)
                        .min_size(Vec2::new(560.0, 88.0));
                    if ui.add(drop).clicked() { self.open_dialog(ui.ctx()); }
                    ui.add_space(12.0);
                    ui.label(RichText::new("GP8 .gp     ·     GPX     ·     裸 GPIF").size(10.5).color(MUTED_2));
                });
        });
    }

    fn stage(&mut self, ui: &mut egui::Ui) {
        if self.current.is_none() {
            self.welcome(ui);
            return;
        }
        let Some(doc) = &self.current else { return; };
        let pages: Vec<(TextureId, f32, f32)> = doc.pages.iter().map(|p| (p.texture.id(), p.width_mm, p.height_mm)).collect();
        let timeline = doc.timeline.clone();
        let total_pages = pages.len();
        let avail_w = ui.available_width();
        let fit = ((avail_w - 86.0) / (pages.first().map(|p| p.1).unwrap_or(210.0) * PX_PER_MM)).clamp(0.35, 1.9);
        let zoom = if self.zoom <= 0.0 { fit } else { self.zoom };
        let current_idx = timeline.index_at(self.pos);
        let current_stop = timeline.stops.get(current_idx);
        let follow_key = if self.follow && self.playing { current_stop.map(|s| (s.page, s.system)) } else { None };
        let scroll_key = if follow_key.is_some() && follow_key != self.follow_key { self.follow_key = follow_key; follow_key } else { None };

        let mut seek_request: Option<f64> = None;
        egui::ScrollArea::both().id_salt(("score-stage", self.track, self.voice, self.staff.label())).auto_shrink([false, false]).show(ui, |ui| {
            ui.with_layout(Layout::top_down(Align::Center), |ui| {
                ui.add_space(18.0);
                for (idx, (tex, wmm, hmm)) in pages.iter().enumerate() {
                    let w = *wmm * PX_PER_MM * zoom;
                    let h = *hmm * PX_PER_MM * zoom;
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), egui::Sense::click());
                    let painter = ui.painter();
                    painter.rect_filled(rect.translate(Vec2::new(0.0, 5.0)).expand(4.0), 6.0, Color32::from_black_alpha(95));
                    painter.rect_filled(rect.expand(1.0), 3.0, Color32::from_white_alpha(15));
                    painter.image(*tex, rect, Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)), Color32::WHITE);
                    painter.text(rect.left_top() + Vec2::new(10.0, 7.0), Align2::LEFT_TOP, format!("{} / {}", idx + 1, total_pages), FontId::proportional(10.0), Color32::from_gray(130));

                    if let Some(stop) = current_stop {
                        if stop.page == idx {
                            let sx = if stop.center { (stop.x_mm + stop.x_end_mm) * 0.5 } else { stop.x_mm };
                            let x = rect.left() + (sx as f32 / *wmm) * w;
                            let x1 = rect.left() + (stop.x_mm as f32 / *wmm) * w;
                            let x2 = rect.left() + (stop.x_end_mm as f32 / *wmm) * w;
                            let y1 = rect.top() + (stop.y_top_mm as f32 / *hmm) * h;
                            let y2 = rect.top() + (stop.y_bottom_mm as f32 / *hmm) * h;
                            painter.rect_filled(Rect::from_min_max(Pos2::new(x1, y1), Pos2::new(x2, y2)), 0.0, Color32::from_rgba_unmultiplied(255, 196, 92, 34));
                            painter.line_segment([Pos2::new(x, y1), Pos2::new(x, y2)], Stroke::new(1.8, RED));
                            painter.circle_filled(Pos2::new(x, y1), 3.2, RED);
                            if scroll_key == Some((stop.page, stop.system)) {
                                ui.scroll_to_rect(Rect::from_min_max(Pos2::new(rect.left(), y1 - 12.0), Pos2::new(rect.right(), y2 + 12.0)), Some(Align::Center));
                            }
                        }
                    }
                    if resp.clicked() {
                        if let Some(pointer) = resp.interact_pointer_pos() {
                            let mm_x = ((pointer.x - rect.left()) / w) as f64 * *wmm as f64;
                            let mm_y = ((pointer.y - rect.top()) / h) as f64 * *hmm as f64;
                            let mut best: Option<(f64, f64)> = None;
                            for s in &timeline.stops {
                                if s.page != idx { continue; }
                                let dx = s.x_mm - mm_x;
                                let dy = (s.y_top_mm + s.y_bottom_mm) * 0.5 - mm_y;
                                let d = dx * dx + dy * dy * 4.0;
                                if best.map(|(bd, _)| d < bd).unwrap_or(true) { best = Some((d, s.t_sec)); }
                            }
                            if let Some((_, t)) = best { seek_request = Some(t); }
                        }
                    }
                    ui.add_space(20.0);
                }
            });
        });
        if let Some(t) = seek_request { self.seek_to(t); }
    }

    fn statusbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if let Some(doc) = &self.current {
                let solo = self.mix.iter().filter(|t| t.solo).count();
                let muted = self.mix.iter().filter(|t| t.mute).count();
                let extra = if solo > 0 { format!(" · {solo} 独奏") } else if muted > 0 { format!(" · {muted} 静音") } else { String::new() };
                ui.label(RichText::new(format!("{}  ·  {} 小节  ·  {} 轨  ·  {} 拍位{}", doc.info.format, doc.info.bars, doc.info.tracks.len(), doc.timeline.stops.len(), extra)).size(9.5).color(MUTED_2));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(&self.audio.status).size(9.5).color(if self.audio.running { GREEN } else { ACCENT }));
                });
            } else {
                ui.label(RichText::new("GP Studio · native Rust · eframe / resvg / RustySynth / cpal").size(9.5).color(MUTED_2));
            }
        });
    }

    fn popup(&mut self, ctx: &egui::Context) {
        if self.about {
            let mut open = true;
            egui::Window::new("关于 GP Studio").open(&mut open).collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.set_width(430.0);
                ui.label(RichText::new("GP Studio").size(20.0).strong().color(ACCENT));
                ui.add_space(4.0);
                ui.label(RichText::new("本地优先的 Guitar Pro 多轨乐谱阅读与跟弹工具。").color(TEXT));
                ui.add_space(8.0);
                ui.label(RichText::new("界面：eframe / egui（原生 Rust 窗口）\n乐谱：第一方 Rust GPIF/布局/SVG 渲染器 + resvg\n音频：RustySynth（MIT）+ GeneralUser GS 2.0.3 SoundFont + cpal\n音轨：每条轨独立音色、静音、独奏、音量、声像；支持鼓与贝斯\n文件：.gp (ZIP+GPIF)、.gpx (BCFZ/BCFS+GPIF)、裸 .gpif").size(11.5).color(MUTED));
                ui.add_space(8.0);
                ui.label(RichText::new("GeneralUser GS 按作者许可可随软件分发；许可证见 assets/GeneralUser-GS-LICENSE.txt。").size(10.0).color(MUTED_2));
                ui.add_space(6.0);
                ui.label(RichText::new("旧版 .gp3/.gp4/.gp5 二进制尚未接入完整读取器。").size(10.5).color(MUTED_2));
                ui.add_space(6.0);
                ui.label(RichText::new("MIT License · 2026 HyperF004").size(10.0).color(MUTED_2));
            });
            if !open { self.about = false; }
        }
        if let Some(err) = self.error.clone() {
            let mut open = true;
            egui::Window::new("打不开这份乐谱").open(&mut open).collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.set_width(420.0);
                ui.label(RichText::new(err).color(MUTED));
                ui.add_space(10.0);
                if ui.button("返回").clicked() { self.error = None; }
            });
            if !open { self.error = None; }
        }
        if self.plugins.report_open {
            let mut open = true;
            if let Some(report) = &self.plugins.report {
                let frame = Frame::NONE
                    .fill(PANEL_2)
                    .stroke(Stroke::new(1.0, LINE))
                    .corner_radius(10.0)
                    .inner_margin(Margin::symmetric(14, 12));
                egui::Window::new(report.title.as_str())
                    .open(&mut open)
                    .collapsible(false)
                    .resizable(true)
                    .frame(frame)
                    .default_width(430.0)
                    .show(ctx, |ui| {
                        ui.label(RichText::new(&report.subtitle).size(9.5).color(MUTED_2));
                        ui.add_space(5.0);
                        egui::ScrollArea::vertical().id_salt("plugin-report").auto_shrink([false, true]).max_height(420.0).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            for (heading, lines) in &report.sections {
                                ui.label(RichText::new(heading).size(11.5).strong().color(ACCENT));
                                for line in lines {
                                    ui.label(RichText::new(line).size(10.5).color(TEXT));
                                }
                                ui.add_space(7.0);
                            }
                        });
                    });
            }
            if !open {
                self.plugins.report_open = false;
            }
        }
        if let Some((text, at)) = &self.notice {
            if at.elapsed() < Duration::from_secs(3) {
                egui::Area::new(egui::Id::unique("gpstudio-toast")).anchor(Align2::CENTER_BOTTOM, [0.0, -46.0]).show(ctx, |ui| {
                    Frame::NONE.fill(Color32::from_rgb(38, 46, 59)).stroke(Stroke::new(1.0, Color32::from_rgb(64, 78, 99))).corner_radius(9.0).inner_margin(Margin::symmetric(14, 8)).show(ui, |ui| {
                        ui.label(RichText::new(text).size(11.5).color(TEXT));
                    });
                });
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
    }
}

impl eframe::App for GpStudio {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_keys(&ctx);
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if let Some(path) = dropped.first() {
            self.open_path(&ctx, path);
        }
        self.advance_playback(&ctx);

        let mut panel_live = false;
        let mut panel_reset = false;
        let mut panel_select: Option<usize> = None;
        egui::Panel::left("sidebar").exact_size(286.0).resizable(false).frame(Frame::NONE.fill(PANEL).inner_margin(Margin::symmetric(12, 10))).show(ui, |ui| {
            let (live, reset, select) = self.sidebar(ui);
            panel_live = live;
            panel_reset = reset;
            panel_select = select;
        });

        let mut reload = false;
        egui::Panel::top("topbar").frame(Frame::NONE.fill(Color32::from_rgb(18, 21, 27)).inner_margin(Margin::symmetric(18, 9))).show(ui, |ui| {
            reload = self.topbar(ui);
        });
        egui::Panel::top("transport").frame(Frame::NONE.fill(Color32::from_rgb(22, 26, 33)).inner_margin(Margin::symmetric(18, 8))).show(ui, |ui| {
            self.transport(ui);
        });
        egui::Panel::bottom("status").frame(Frame::NONE.fill(Color32::from_rgb(16, 19, 25)).inner_margin(Margin::symmetric(14, 5))).show(ui, |ui| {
            self.statusbar(ui);
        });
        egui::CentralPanel::default().frame(Frame::NONE.fill(Color32::from_rgb(11, 13, 17)).inner_margin(Margin::same(0))).show(ui, |ui| {
            self.stage(ui);
        });
        if let Some(index) = panel_select {
            if index < self.mix.len() && index != self.track {
                self.track = index;
                reload = true;
            }
        }
        if reload {
            self.reload_current(&ctx);
        } else if panel_reset {
            self.resync_mix();
        } else if panel_live {
            self.apply_mix();
        }
        self.popup(&ctx);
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
        schedule_bend_curve(&mut batch, 5, &bend, 0.0, 0.5);
        assert!(batch.len() >= 5, "curve should be streamed smoothly, got {}", batch.len());
        assert!(batch.iter().all(|e| e.channel == 5 && e.command == 0xE0));
        assert_eq!(raw(batch.first().unwrap()), 8192, "starts centred");
        assert!(batch.windows(2).all(|w| w[0].delay_secs <= w[1].delay_secs), "events stay sorted");
        let peak = batch.iter().map(raw).max().unwrap();
        let expected_full = (8192.0 + (2.0 / BEND_RANGE_SEMITONES) * 8191.0).round() as i32;
        assert!((peak - expected_full).abs() <= 1, "GPIF 100% full bend maps to +2 semitones, raw={peak}");
        assert!((batch.last().unwrap().delay_secs - 0.5).abs() < 0.03, "curve reaches destination by beat end");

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
        schedule_bend_curve(&mut rel_batch, 5, &release, 0.0, 0.5);
        assert!(rel_batch.iter().map(raw).max().unwrap() > 9500, "release bend rises to +2 semitones");
        assert_eq!(raw(rel_batch.last().unwrap()), 8192, "bend-and-release returns to pitch centre");
    }

    #[test]
    fn bend_percentages_map_to_the_expected_semitones() {
        let mut batch = Vec::new();
        push_pitch_bend(&mut batch, 3, 50.0, 0.1);
        push_pitch_bend(&mut batch, 3, 150.0, 0.2);
        let expected = |semitones: f32| (8192.0 + (semitones / BEND_RANGE_SEMITONES) * 8191.0).round() as i32;
        assert!((raw(&batch[0]) - expected(1.0)).abs() <= 1, "50% = +1 semitone, raw={}", raw(&batch[0]));
        assert!((raw(&batch[1]) - expected(3.0)).abs() <= 1, "150% = +3 semitones, raw={}", raw(&batch[1]));
    }

    #[test]
    fn bent_track_gets_a_dedicated_channel_away_from_other_tracks() {
        let bend = gp_render::model::BendData { origin: 0.0, middle: 100.0, dest: 100.0, origin_offset: 0.0, middle_offset1: 25.0, middle_offset2: 25.0, dest_offset: 100.0 };
        let make = |name: &str, bend: Option<gp_render::model::BendData>, drum: bool| MixTrack {
            name: name.to_string(),
            notes: vec![TrackNote { start: 0.0, dur: 0.5, pitches: vec![score::TrackPitch { midi: 60, velocity: 1.0, bend, beat_sec: 0.5 }] }],
            program: 30, drum, instrument: "Guitar".into(), mute: false, solo: false, volume: 0.8, pan: 0.5, bend_channel: None,
        };
        let mut mix = vec![make("Rhythm", None, false), make("Lead", Some(bend), false), make("Drumkit", None, true)];
        assign_bend_channels(&mut mix);
        assert_eq!(mix[0].bend_channel, None, "unbent track stays on its primary channel");
        let aux = mix[1].bend_channel.expect("bent track gets an auxiliary channel");
        assert!(aux != 9 && ![0, 1, 9].contains(&aux), "aux channel {aux} must be free and non-percussion");
        assert_eq!(mix[2].bend_channel, None);
    }
}
