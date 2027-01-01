use super::*;
use crate::{score::StaffView, MixTrack};
use gp_gpif::tab::TrackSource;

const PRESETS: &[(&str, u8, usize)] = &[
    ("电吉他 · 清音", 27, 6),
    ("电吉他 · 过载", 29, 6),
    ("电吉他 · 失真", 30, 6),
    ("七弦电吉他", 27, 7),
    ("钢弦木吉他", 25, 6),
    ("古典吉他", 24, 6),
    ("四弦贝斯", 33, 4),
    ("五弦贝斯", 33, 5),
    ("拨片贝斯", 34, 4),
];

#[derive(Default)]
pub(super) struct NewTrack {
    name: String,
    choice: usize,
}

impl Editor {
    pub(crate) fn reveal_track(&mut self, i: usize) -> bool {
        if self.tab.reveal_track == Some(i) {
            self.tab.reveal_track = None;
            true
        } else {
            false
        }
    }
    pub(crate) fn open_track_dialog(&mut self) {
        self.new_track = Some(NewTrack::default());
    }
}

impl GpStudio {
    pub(crate) fn new_track_dialog(&mut self, ctx: &egui::Context) {
        let Some(form) = self.shell.editor.new_track.as_mut() else {
            return;
        };
        let Some(doc) = self.current.as_ref() else {
            self.shell.editor.new_track = None;
            return;
        };
        if form.choice >= PRESETS.len() + doc.info.tracks.len() {
            form.choice = 0;
        }
        let mut request = None;
        let mut cancel = false;
        let response = egui::Modal::new(egui::Id::new("create-track")).show(ctx, |ui| {
            ui.set_width(330.);
            ui.spacing_mut().item_spacing.y = 10.;
            ui.heading("新建音轨");
            if !matches!(score::extension_of(&doc.info.path).as_str(), "gp" | "gpif") {
                ui.label("请先将乐谱另存为 GP8 格式。");
                cancel = ui.button("关闭").clicked();
                return;
            }
            let names = &doc.info.tracks;
            let label = |i: usize| {
                if let Some(&(name, _, _)) = PRESETS.get(i) {
                    name.to_owned()
                } else {
                    let idx = i - PRESETS.len();
                    format!("沿用 {:02}  {}", idx + 1, names[idx])
                }
            };
            ui.label("乐器");
            egui::ComboBox::from_id_salt("track-instrument")
                .width(330.)
                .selected_text(label(form.choice))
                .show_ui(ui, |ui| {
                    for i in 0..PRESETS.len() + names.len() {
                        if i == PRESETS.len() {
                            ui.separator();
                            ui.weak("沿用已有乐器，不复制音符");
                        }
                        ui.selectable_value(&mut form.choice, i, label(i));
                    }
                });
            let (instrument, suggested) =
                if let Some(&(title, program, strings)) = PRESETS.get(form.choice) {
                    (
                        TrackSource::Strings { program, strings },
                        format!("{title} {}", names.len() + 1),
                    )
                } else {
                    let index = form.choice - PRESETS.len();
                    (
                        TrackSource::Existing(index),
                        format!("{} {}", names[index], names.len() + 1),
                    )
                };
            let tuning = instrument
                .tuning()
                .or_else(|| {
                    doc.score_model
                        .tracks
                        .get(form.choice.saturating_sub(PRESETS.len()))
                        .map(|tr| tr.tuning.as_slice())
                })
                .unwrap_or_default();
            if !tuning.is_empty() {
                let notes = tuning
                    .iter()
                    .map(|p| {
                        format!(
                            "{}{}",
                            [
                                "C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B"
                            ][p.rem_euclid(12) as usize],
                            p.div_euclid(12) - 1
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("  ");
                ui.weak(format!("{} 弦    {notes}", tuning.len()));
            }
            ui.label("音轨名称");
            let suggested = suggested.chars().take(64).collect::<String>();
            let field = ui.add(
                egui::TextEdit::singleline(&mut form.name)
                    .hint_text(&suggested)
                    .desired_width(330.)
                    .char_limit(64),
            );
            ui.weak(format!("与现有乐谱对齐，共 {} 小节", doc.info.bars));
            ui.separator();
            ui.horizontal(|ui| {
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if ui
                    .add_sized([156., 32.], egui::Button::new("创建音轨"))
                    .clicked()
                    || enter
                {
                    let name = if form.name.trim().is_empty() {
                        suggested
                    } else {
                        form.name.trim().to_owned()
                    };
                    request = Some(Change::AddTrack { name, instrument });
                }
                cancel = ui
                    .add_sized([156., 32.], egui::Button::new("取消"))
                    .clicked();
            });
        });
        if response.should_close() || cancel || request.is_some() {
            self.shell.editor.new_track = None;
        }
        if let Some(change) = request {
            self.settings_open = false;
            self.shell.editor.open = true;
            self.shell.editor.taiwan = false;
            self.submit_edit(ctx, Op::Edit(Target::default(), change));
        }
    }

    pub(super) fn sync_track_count(&mut self, doc: &LoadedDoc) {
        let n = doc.tracks_audio.len();
        let adding = n > self.mix.len();
        let single = self.mix.iter().filter(|t| t.visible).count() <= 1;
        self.mix.truncate(n);
        for i in self.mix.len()..n {
            let audio = &doc.tracks_audio[i];
            let mut m = MixTrack::from_audio(audio, None);
            m.name = doc.info.tracks[i].clone();
            m.default_staff = StaffView::instrument(
                &m.name,
                audio.program,
                audio.drum,
                &doc.score_model.tracks[i].instrument_type,
            );
            self.mix.push(m);
        }
        self.track = if adding { n - 1 } else { self.track.min(n - 1) };
        self.shell.editor.tab.reveal_track = Some(self.track);
        self.voice = 0;
        if single {
            for t in &mut self.mix {
                t.visible = false;
            }
        }
        self.mix[self.track].visible = true;
        self.shell.reset_dock();
        self.shell.switch_track = None;
        if self
            .fx_track
            .is_some_and(|t| t >= n && t != crate::audio::LIVE_BOARD)
        {
            self.fx_track = None;
            self.fx_selected_slot = None;
        }
        let slots = self
            .mix
            .iter()
            .map(|t| t.realistic)
            .collect::<Vec<_>>();
        self.audio.resize_score_lanes(&slots);
        self.retire_prepared();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gp_render::timeline::{build_with, Playback};
    use gp_render::{RenderOptions, StaffChoice};
    fn add(instrument: TrackSource) -> Change {
        Change::AddTrack {
            name: "轨道 & <2>".into(),
            instrument,
        }
    }
    #[test]
    fn mixer_opens_dialog_and_creates_track() {
        let mut app = crate::bend_tests::scheduling_fixture();
        let ctx = egui::Context::default();
        crate::ui_theme::setup_look(&ctx);
        app.new_score(&ctx);
        let frame = |app: &mut GpStudio, events| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400., 860.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| app.shell_ui(ui),
            );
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
                            pressed,
                            button: egui::PointerButton::Primary,
                            modifiers: Default::default(),
                        },
                    ],
                );
            }
        };
        click(&mut app, "+ 新建音轨");
        assert!(app.shell.editor.new_track.is_some());
        click(&mut app, "取消");
        assert!(!app.shell.editor.busy());
        assert!(app.shell.editor.new_track.is_none());
        click(&mut app, "+ 新建音轨");
        click(&mut app, "创建音轨");
        assert!(app.shell.editor.busy());
        let start = std::time::Instant::now();
        while app.shell.editor.busy() {
            assert!(start.elapsed().as_secs() < 10);
            app.poll_edit(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        frame(&mut app, vec![]);
        assert_eq!(app.mix.len(), 2);
        assert_eq!(app.track, 1);
    }
    #[test]
    fn rename_updates_score_and_mixer_and_undo() {
        let ctx = egui::Context::default();
        let mut app = crate::bend_tests::scheduling_fixture();
        app.new_score(&ctx);
        let original = app.mix[0].name.clone();
        let change = |name: &str| Op::Edit(Target::default(), Change::RenameTrack {
            track: 0, name: name.into(),
        });
        app.tab_op(change("  吉他 & <A>  "));
        assert_eq!(app.mix[0].name, "吉他 & <A>");
        assert_eq!(app.current.as_ref().unwrap().info.tracks[0], app.mix[0].name);
        let bytes = app.current.as_ref().unwrap().source.export().unwrap();
        let reopened = gp_render::model::load_models_from_bytes(&bytes, "renamed.gp").unwrap();
        assert_eq!(reopened.layout.tracks[0].name.as_deref(), Some("吉他 & <A>"));
        app.tab_op(Op::Undo);
        assert_eq!(app.mix[0].name, original);
        app.tab_op(Op::Redo);
        assert_eq!(app.mix[0].name, "吉他 & <A>");
    }

    #[test]
    fn new_tracks_render_and_roundtrip_with_distinct_tuning_and_sound() {
        let doc = blank::document().unwrap();
        for &(_, program, strings) in PRESETS {
            let source = TrackSource::Strings { program, strings };
            let d = changed_doc(&doc, Target::default(), add(source)).unwrap();
            assert_eq!(d.info.tracks[1], "轨道 & <2>");
            assert_eq!(d.score_model.tracks[1].tuning, source.tuning().unwrap());
            assert_eq!(d.tracks_audio[1].program, program);
            assert!(d.tracks_audio[1].notes.is_empty());
            for i in 0..4 {
                assert!(d.score_model.bar_of(i, 1).unwrap().voices.is_empty());
            }
            let options = RenderOptions {
                track: 1,
                staff: StaffChoice::Tab,
                only_system: Some(0),
                system_slices: Some(vec![(0, 4)]),
                ..Default::default()
            };
            let page = gp_render::render_page(
                &d.layout,
                &d.score_model,
                &gp_layout::PageStyle::a4_10mm(),
                &options,
            )
            .unwrap();
            let timeline = build_with(&d.layout, &[page], Playback { track: 1, voice: 0 }).unwrap();
            assert_eq!(timeline.stops.len(), 4);
            let d = changed_doc(
                &d,
                Target {
                    slot: 1,
                    ..Default::default()
                },
                Change::Put {
                    fret: 3,
                    open: source.tuning().unwrap()[0],
                    written_offset: 12,
                    fingers: Default::default(),
                },
            )
            .unwrap();
            let saved = d.source.export().unwrap();
            let reopened = score::from_bytes(&d.info.path, Arc::from(saved.as_ref())).unwrap();
            assert_eq!(reopened.tracks_audio[1].program, program);
            assert_eq!(
                reopened.tracks_audio[1].notes[0].pitches[0].midi,
                source.tuning().unwrap()[0] + 3
            );
            assert!(reopened.tracks_audio[0].notes.is_empty());
            let copy =
                changed_doc(&reopened, Target::default(), add(TrackSource::Existing(1))).unwrap();
            assert_eq!(copy.score_model.tracks[2].tuning, source.tuning().unwrap());
            assert!(copy.tracks_audio[2].notes.is_empty());
        }
    }

    #[test]
    fn track_history_resizes_mixer_and_preserves_existing_controls() {
        let mut app = crate::bend_tests::scheduling_fixture();
        let ctx = egui::Context::default();
        app.new_score(&ctx);
        app.mix[0].volume = 0.43;
        let initial = app.current.as_ref().unwrap().source.clone();
        for (op, n) in [
            (
                Op::Edit(
                    Target::default(),
                    add(TrackSource::Strings {
                        program: 27,
                        strings: 6,
                    }),
                ),
                2,
            ),
            (Op::Undo, 1),
            (Op::Redo, 2),
        ] {
            app.submit_edit(&ctx, op);
            let start = std::time::Instant::now();
            while app.shell.editor.busy() {
                assert!(start.elapsed().as_secs() < 10);
                app.poll_edit(&ctx);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert_eq!(app.mix.len(), n, "{}", app.shell.editor.tab.status);
            assert_eq!(app.track, n - 1);
            assert!(app.mix[n - 1].visible);
            assert_eq!(app.mix[0].volume, 0.43);
            assert_eq!(app.audio.lane_count(), n);
            assert_eq!(app.audio.meters.len(), n + 2);
            if n == 1 {
                assert_eq!(app.current.as_ref().unwrap().source, initial);
            } else {
                assert_eq!(app.mix[1].display_staff(), StaffView::Tab);
            }
        }
    }
}
