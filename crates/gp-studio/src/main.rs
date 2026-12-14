//! GP Studio - native Rust desktop UI for reading and practising Guitar Pro scores.
//!
//! No HTTP server, no browser iframe, no WebAudio: eframe/egui draws the window,
//! resvg turns the Rust SVG pages into textures, cpal plays the notes.

mod audio;
mod score;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Align2, Color32, FontData, FontDefinitions, FontFamily, FontId, Frame, Layout, Margin, Pos2, Rect, RichText, Stroke, TextureId, Vec2};
use score::{DocInfo, LoadedDoc, StaffView};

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
const PX_PER_MM: f32 = 96.0 / 25.4;

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("GP Studio - native Guitar Pro reader and practice player");
        println!("usage: gp-studio [score.gp|score.gpx|score.gpif]");
        return Ok(());
    }
    let start = args.into_iter().find(|a| !a.starts_with("--")).map(PathBuf::from);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("GP Studio")
            .with_inner_size([1240.0, 740.0])
            .with_min_inner_size([1040.0, 660.0]),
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

fn lower_bound<T: AsRef<[f64]>>(values: &T, t: f64) -> usize {
    let values = values.as_ref();
    let mut lo = 0usize;
    let mut hi = values.len();
    while lo < hi {
        let mid = (lo + hi) / 2;
        if values[mid] < t - 1e-6 { lo = mid + 1; } else { hi = mid; }
    }
    lo
}

struct GpStudio {
    library: Vec<DocInfo>,
    current: Option<LoadedDoc>,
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
    next_stop: usize,
    next_click: usize,
    clicks: Vec<(f64, u8)>,
    clicks_subdiv: u32,
    last_tick: Instant,
    audio: audio::AudioEngine,
    error: Option<String>,
    about: bool,
    follow_key: Option<(usize, usize)>,
    notice: Option<(String, Instant)>,
}

impl GpStudio {
    fn new(cc: &eframe::CreationContext<'_>, start: Option<PathBuf>) -> Self {
        setup_look(&cc.egui_ctx);
        let mut app = Self {
            library: load_library(),
            current: None,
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
            volume: 0.55,
            subdiv: 1,
            zoom: 0.0,
            next_stop: 0,
            next_click: 0,
            clicks: Vec::new(),
            clicks_subdiv: 1,
            last_tick: Instant::now(),
            audio: audio::AudioEngine::new(),
            error: None,
            about: false,
            follow_key: None,
            notice: None,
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
        self.current = Some(doc);
        self.playing = false;
        self.pos = 0.0;
        self.next_stop = 0;
        self.next_click = 0;
        self.last_tick = Instant::now();
        self.follow_key = None;
        self.audio.clear();
        self.rebuild_clicks();
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!("{title} - GP Studio")));
        self.notice = Some((format!("已打开 {title}"), Instant::now()));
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
        self.pause();
        let old_pos = self.pos;
        match score::load_document(ctx, &path, self.track, self.voice, self.staff) {
            Ok(doc) => {
                let total = doc.timeline.total_sec;
                self.info_upsert(&doc.info);
                let title = doc.info.title.clone();
                self.current = Some(doc);
                self.pos = old_pos.min(total);
                self.next_stop = self.lower_stop(self.pos);
                self.next_click = self.lower_click(self.pos);
                self.last_tick = Instant::now();
                self.follow_key = None;
                self.audio.clear();
                self.rebuild_clicks();
                ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!("{title} - GP Studio")));
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }

    fn total(&self) -> f64 {
        self.current.as_ref().map(|d| d.timeline.total_sec).unwrap_or(0.0)
    }

    fn lower_stop(&self, t: f64) -> usize {
        let Some(doc) = &self.current else { return 0; };
        let v: Vec<f64> = doc.timeline.stops.iter().map(|s| s.t_sec).collect();
        lower_bound(&v, t)
    }

    fn lower_click(&self, t: f64) -> usize {
        let v: Vec<f64> = self.clicks.iter().map(|(t, _)| *t).collect();
        lower_bound(&v, t)
    }

    fn play(&mut self) {
        let Some(_) = &self.current else { return; };
        if self.playing { return; }
        let total = self.total();
        if self.pos >= total - 1e-6 {
            self.pos = 0.0;
            self.next_stop = 0;
            self.next_click = 0;
            self.audio.clear();
        }
        self.playing = true;
        self.last_tick = Instant::now();
        self.follow_key = None;
    }

    fn pause(&mut self) {
        if self.playing {
            self.playing = false;
            self.audio.clear();
        }
    }

    fn seek_to(&mut self, t: f64) {
        self.pos = t.clamp(0.0, self.total());
        self.next_stop = self.lower_stop(self.pos);
        self.next_click = self.lower_click(self.pos);
        self.follow_key = None;
        self.last_tick = Instant::now();
        self.audio.clear();
    }

    fn reset_scheduling(&mut self) {
        self.next_stop = self.lower_stop(self.pos);
        self.next_click = self.lower_click(self.pos);
        self.last_tick = Instant::now();
        self.audio.clear();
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
                self.next_stop = 0;
                self.next_click = 0;
                self.audio.clear();
            } else {
                self.pos = total;
                self.playing = false;
                self.audio.clear();
                return;
            }
        }
        self.schedule_audio();
        ctx.request_repaint_after(Duration::from_millis(16));
    }

    fn schedule_audio(&mut self) {
        let Some(doc) = &self.current else { return; };
        let speed = self.speed.max(0.1) as f64;
        let horizon = self.pos + 0.10 * speed;
        if self.sound {
            while self.next_stop < doc.timeline.stops.len() && doc.timeline.stops[self.next_stop].t_sec <= horizon {
                let idx = self.next_stop;
                self.next_stop += 1;
                let stop = &doc.timeline.stops[idx];
                if stop.rest || stop.pitches.is_empty() { continue; }
                let delay = ((stop.t_sec - self.pos) / speed).max(0.0) as f32;
                let dur = (stop.dur_sec / speed).clamp(0.08, 4.0) as f32;
                let amp = 0.135 * self.volume;
                for midi in &stop.pitches {
                    self.audio.note(*midi, delay, dur, amp);
                }
            }
        } else {
            while self.next_stop < doc.timeline.stops.len() && doc.timeline.stops[self.next_stop].t_sec <= horizon {
                self.next_stop += 1;
            }
        }
        if self.metro {
            while self.next_click < self.clicks.len() && self.clicks[self.next_click].0 <= horizon {
                let (t, kind) = self.clicks[self.next_click];
                self.next_click += 1;
                let delay = ((t - self.pos) / speed).max(0.0) as f32;
                let base = match kind { 0 => 0.34, 1 => 0.24, _ => 0.13 };
                self.audio.click(kind, delay, base * self.volume);
            }
        } else {
            while self.next_click < self.clicks.len() && self.clicks[self.next_click].0 <= horizon {
                self.next_click += 1;
            }
        }
    }

    fn toast(&mut self, text: impl Into<String>) {
        self.notice = Some((text.into(), Instant::now()));
    }

    // ------------------------------------------------------------------ UI

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("GP").size(20.0).strong().color(ACCENT));
            ui.vertical(|ui| {
                ui.label(RichText::new("GP Studio").size(16.0).strong().color(TEXT));
                ui.label(RichText::new("GUITAR PRO READER & PRACTICE").size(8.5).color(MUTED_2));
            });
        });
        ui.add_space(12.0);
        let open = egui::Button::new(RichText::new("+  打开 GP 文件").size(13.0).strong().color(ACCENT))
            .fill(Color32::from_rgb(38, 31, 20))
            .stroke(Stroke::new(1.0, Color32::from_rgb(81, 64, 36)))
            .corner_radius(9.0)
            .min_size(Vec2::new(ui.available_width(), 38.0));
        if ui.add(open).clicked() {
            self.open_dialog(ui.ctx());
        }
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("文件库").size(9.5).color(MUTED_2));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(format!("{}", self.library.len())).size(9.5).color(MUTED_2));
            });
        });
        ui.add_space(2.0);

        let mut pick: Option<PathBuf> = None;
        let mut remove: Option<PathBuf> = None;
        let current_path = self.current.as_ref().map(|d| d.info.path.clone());
        egui::ScrollArea::vertical().id_salt("library-scroll").auto_shrink([false, false]).show(ui, |ui| {
            if self.library.is_empty() {
                ui.add_space(30.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("还没有打开乐谱").color(MUTED).size(12.0));
                    ui.add_space(4.0);
                    ui.label(RichText::new("拖入文件，或点击上方按钮").color(MUTED_2).size(10.5));
                });
            }
            for item in &self.library {
                let active = current_path.as_deref() == Some(item.path.as_path());
                let fill = if active { Color32::from_rgb(29, 36, 48) } else { Color32::TRANSPARENT };
                let stroke = if active { Stroke::new(1.0, Color32::from_rgb(55, 67, 86)) } else { Stroke::NONE };
                let frame = Frame::NONE.fill(fill).stroke(stroke).corner_radius(8.0).inner_margin(Margin::symmetric(9, 7));
                let resp = frame.show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        if active { ui.label(RichText::new("|").size(15.0).strong().color(ACCENT)); }
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&item.title).size(12.5).strong().color(if active { TEXT } else { Color32::from_rgb(211, 214, 220) }));
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&item.format).size(9.0).color(ACCENT).background_color(Color32::from_rgb(43, 34, 20)));
                                ui.label(RichText::new(format!("{} 小节", item.bars)).size(9.5).color(MUTED_2));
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
                ui.add_space(3.0);
            }
        });

        if let Some(path) = remove {
            self.library.retain(|d| d.path != path);
            save_library(&self.library);
            if self.current.as_ref().map(|d| &d.info.path) == Some(&path) {
                self.pause();
                self.current = None;
            }
        }
        if let Some(path) = pick { self.open_dialog_path(ui.ctx(), path); }

        ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("● 本地处理 · 无网络请求").size(9.5).color(MUTED_2));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(egui::Button::new(RichText::new("关于").size(10.0).color(MUTED_2)).frame(false)).clicked() {
                        self.about = true;
                    }
                });
            });
            ui.separator();
        });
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
                    let artist = if doc.info.artist.is_empty() { String::new() } else { format!("{} · ", doc.info.artist) };
                    ui.label(RichText::new(format!("{}{} · {} 轨 · {} 小节 · {} 页", artist, doc.info.format, doc.info.tracks.len(), doc.info.bars, doc.pages.len())).size(10.0).color(MUTED_2));
                } else {
                    ui.label(RichText::new("未打开文件").size(15.0).strong().color(MUTED));
                    ui.label(RichText::new("选择一个 Guitar Pro 文件开始").size(10.0).color(MUTED_2));
                }
            });
            if self.current.is_some() {
                let tracks = self.current.as_ref().map(|d| d.info.tracks.clone()).unwrap_or_default();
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
                    let track_label = tracks.get(self.track).map(|n| format!("{}. {}", self.track + 1, n)).unwrap_or_else(|| "轨道".into());
                    egui::ComboBox::from_id_salt("top-track").width(190.0).selected_text(track_label).show_ui(ui, |ui| {
                        for (i, name) in tracks.iter().enumerate() {
                            if ui.selectable_value(&mut self.track, i, format!("{}. {}", i + 1, name)).changed() { reload = true; }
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
                .min_size(Vec2::new(88.0, 32.0));
            if ui.add_enabled(has_doc, play).clicked() {
                if self.playing { self.pause(); } else { self.play(); }
            }
            let back = egui::Button::new(RichText::new("开头").size(11.5).color(TEXT))
                .fill(Color32::from_rgb(33, 40, 51))
                .stroke(Stroke::new(1.0, LINE))
                .corner_radius(8.0)
                .min_size(Vec2::new(68.0, 32.0));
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
            ui.checkbox(&mut self.metro, RichText::new("节拍器").size(11.0).color(TEXT));
            ui.checkbox(&mut self.sound, RichText::new("声音").size(11.0).color(TEXT));
            ui.label(RichText::new("音量").size(10.0).color(MUTED_2));
            ui.add(egui::Slider::new(&mut self.volume, 0.0..=1.0).show_value(false));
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
                    ui.label(RichText::new("LOCAL FIRST").size(9.5).strong().color(ACCENT));
                    ui.add_space(5.0);
                    ui.label(RichText::new("把乐谱放进来，开始跟弹。").size(23.0).strong().color(TEXT));
                    ui.add_space(7.0);
                    ui.label(RichText::new("GP Studio 用独立 Rust 读取器解析 GPIF 容器，原生窗口渲染页面、走针、合成音符与节拍器。文件只在这台电脑上处理。").size(12.0).color(MUTED));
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
        egui::ScrollArea::both().id_salt("score-stage").auto_shrink([false, false]).show(ui, |ui| {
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
        let _ = current_idx;
    }

    fn statusbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if let Some(doc) = &self.current {
                ui.label(RichText::new(format!("{}  ·  {} 小节  ·  {} 轨  ·  {} 个播放拍位", doc.info.format, doc.info.bars, doc.info.tracks.len(), doc.timeline.stops.len())).size(9.5).color(MUTED_2));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(&self.audio.status).size(9.5).color(if self.audio.running { Color32::from_rgb(107, 214, 160) } else { ACCENT }));
                });
            } else {
                ui.label(RichText::new("GP Studio · native Rust · eframe / resvg / cpal").size(9.5).color(MUTED_2));
            }
        });
    }

    fn popup(&mut self, ctx: &egui::Context) {
        if self.about {
            let mut open = true;
            egui::Window::new("关于 GP Studio").open(&mut open).collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.set_width(400.0);
                ui.label(RichText::new("GP Studio").size(20.0).strong().color(ACCENT));
                ui.add_space(4.0);
                ui.label(RichText::new("本地优先的 Guitar Pro 乐谱阅读与跟弹工具。").color(TEXT));
                ui.add_space(8.0);
                ui.label(RichText::new("界面：eframe / egui（原生 Rust 窗口）\n乐谱：第一方 Rust GPIF/布局/SVG 渲染器 + resvg\n音频：cpal 软件合成音符与节拍器\n文件：.gp (ZIP+GPIF)、.gpx (BCFZ/BCFS+GPIF)、裸 .gpif").size(11.5).color(MUTED));
                ui.add_space(8.0);
                ui.label(RichText::new("旧版 .gp3/.gp4/.gp5 二进制尚未接入完整读取器。").size(10.5).color(MUTED_2));
                ui.add_space(8.0);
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

        egui::Panel::left("sidebar").exact_size(248.0).resizable(false).frame(Frame::NONE.fill(PANEL).inner_margin(Margin::symmetric(14, 12))).show(ui, |ui| {
            self.sidebar(ui);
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
        if reload { self.reload_current(&ctx); }
        self.popup(&ctx);
    }
}
