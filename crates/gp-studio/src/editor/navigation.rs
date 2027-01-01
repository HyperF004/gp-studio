//! A writable position after the last beat. Moving here does not change the score.
use super::{Change, Editor, LoadedDoc, Op, Tab};
use gp_render::{model::BeatModel, timeline::Stop};

#[derive(Clone)]
pub(super) struct Tail {
    pub stop: Stop,
    pub slot: usize,
    pub voice: usize,
    pub rhythm: (usize, u8, Option<(i64, i64)>),
}

pub(super) fn rhythm(beat: &BeatModel) -> (usize, u8, Option<(i64, i64)>) {
    let dots = beat.dots.clamp(0, 3) as u8;
    let value = (4. * (2. - 2f64.powi(-(dots as i32))) / beat.nominal_quarters())
        .log2()
        .round()
        .clamp(0., 6.) as usize;
    (value, dots, beat.tuplet)
}

impl Tail {
    pub(super) fn after(
        doc: &LoadedDoc,
        stop: &Stop,
        slot: usize,
        voice: usize,
        beats: &[BeatModel],
    ) -> Option<Self> {
        let last = beats.last()?;
        if stop.beat + 1 != beats.len() {
            return None;
        }
        let info = doc.layout.master_bars.get(stop.mb)?;
        if info.free_time || info.anacrusis {
            return None;
        }
        let clocks = &doc.timeline.bars;
        let clock = clocks.get(
            clocks
                .partition_point(|b| b.start_sec <= stop.t_sec + 1e-8)
                .checked_sub(1)?,
        )?;
        if clock.mb != stop.mb || clock.pass != stop.pass {
            return None;
        }
        let used: f64 = beats.iter().map(|b| b.duration.to_f64()).sum();
        // A single-track playback clock can end at the last written note.
        // Measure capacity comes from the effective time signature instead.
        let capacity = crate::view::time_quarters(
            doc.layout.master_bars[..=stop.mb]
                .iter()
                .rev()
                .find_map(|m| m.time.as_deref()),
        );
        let left = capacity - used;
        if left < 1e-7 || used <= 0. {
            return None;
        }
        let (mut value, mut dots, tuplet) = rhythm(last);
        let scale = tuplet.map_or(1., |(n, d)| d as f64 / n as f64);
        while 4. * scale * (2. - 2f64.powi(-(dots as i32))) / 2f64.powi(value as i32) > left + 1e-7
        {
            if dots > 0 {
                dots -= 1
            } else if value < 6 {
                value += 1
            } else {
                return None;
            }
        }
        // Leave the transport anchored to the preceding beat until the
        // editor creates this position. The next bar may already start at used.
        let t_sec = stop.t_sec;
        let x = if stop.center {
            (stop.x_mm + stop.x_end_mm) * 0.5
        } else {
            stop.x_mm
        };
        let next = x + ((stop.x_end_mm - x) * 0.72).clamp(3.0, 8.0);
        let stop = Stop {
            beat: beats.len(),
            t_sec,
            dur_sec: clock.start_sec + clock.seconds - t_sec,
            rest: true,
            pitches: vec![],
            x_mm: next - 1.3,
            x_end_mm: next + 1.3,
            center: true,
            ..stop.clone()
        };
        Some(Self {
            stop,
            slot,
            voice,
            rhythm: (value, dots, tuplet),
        })
    }
}

// A newly appended bar has no geometry in the previous atlas. Supply its
// time and address immediately so fast input never modifies the old final beat.
pub(super) fn preview_last_bar(doc: &mut LoadedDoc) {
    let Some(clock) = doc.timeline.bars.last() else {
        return;
    };
    let Some(prev) = doc.timeline.stops.last() else {
        return;
    };
    if prev.mb >= clock.mb || clock.mb + 1 != doc.info.bars {
        return;
    }
    let x = prev.x_end_mm;
    doc.timeline.stops.push(Stop {
        mb: clock.mb,
        beat: 0,
        pass: clock.pass,
        t_sec: clock.start_sec,
        dur_sec: clock.seconds,
        rest: true,
        pitches: vec![],
        x_mm: x,
        x_end_mm: x + 3.,
        ..prev.clone()
    });
}

impl Editor {
    pub(crate) fn reveal_new_bar(&mut self, rendered: usize) -> bool {
        if self.tab.reveal_bar == Some(rendered) && self.editing_tab() {
            self.tab.reveal_bar = None;
            return true;
        }
        false
    }

    pub(crate) fn cancel_tail(&mut self) {
        self.tab.advance = false;
        self.tab.tail = None;
    }

    pub(crate) fn tail_stop(&self, pos: f64) -> Option<&Stop> {
        self.tab
            .tail
            .as_ref()
            .filter(|v| self.editing_tab() && v.stop.t_sec == pos)
            .map(|v| &v.stop)
    }
}

impl Tab {
    pub(super) fn wrap_tail(&self, mut op: Op) -> Op {
        let Some(tail) = &self.tail else { return op };
        if let Op::Fret(t, c, _) | Op::Edit(t, c) = &mut op {
            if t.measure == tail.stop.mb
                && t.beat == tail.stop.beat
                && matches!(
                    c,
                    Change::Put { .. }
                        | Change::Rest
                        | Change::Chord { .. }
                        | Change::Rhythm { .. }
                        | Change::Beat(_)
                        | Change::InsertRest
                )
            {
                let (value, dots, tuplet) = tail.rhythm;
                *c = Change::Append {
                    value,
                    dots,
                    tuplet,
                    change: Box::new(std::mem::replace(c, Change::Rest)),
                };
            }
        }
        op
    }

    // Keep a just-written beat addressable until the engraving thread replaces the old hit map.
    pub(super) fn restore_tail(
        &mut self,
        doc: &mut LoadedDoc,
        index: usize,
        pos: f64,
        track: usize,
        voice: usize,
        action: &Op,
    ) -> usize {
        let Some(tail) = self.tail.take() else {
            return index;
        };
        if !matches!(
            action,
            Op::Fret(..)
                | Op::Edit(
                    _,
                    Change::Append { .. } | Change::Put { .. } | Change::Delete
                )
        ) || tail.slot != doc.layout.staff_slot_of_track(track)
            || tail.voice != voice
            || tail.stop.t_sec != pos
        {
            return index;
        }
        let s = &tail.stop;
        let Some(beats) = doc
            .score_model
            .bar_of(s.mb, tail.slot)
            .and_then(|bar| bar.voices.get(voice))
        else {
            return index;
        };
        if beats.len() == s.beat {
            self.tail = Some(tail);
            return index;
        }
        if beats.len() < s.beat {
            return index;
        }
        let stops = &mut doc.timeline.stops;
        let i = (index + 1).min(stops.len());
        stops.insert(i, tail.stop);
        i
    }
}

// While the new layout is rendering, keep the previous glyph positions but
// retime the edited voice and following bars against the revised audio clock.
pub(super) fn refresh_times(old: &LoadedDoc, doc: &mut LoadedDoc, t: super::Target) {
    let Some(beats) = doc
        .score_model
        .bar_of(t.measure, t.slot)
        .and_then(|b| b.voices.get(t.voice))
    else {
        return;
    };
    if old
        .score_model
        .bar_of(t.measure, t.slot)
        .and_then(|b| b.voices.get(t.voice))
        .is_some_and(|prev| {
            prev.iter()
                .map(|b| b.duration)
                .eq(beats.iter().map(|b| b.duration))
        })
    {
        return;
    }
    if old.timeline.bars.len() != doc.timeline.bars.len() {
        return;
    }
    let mut q = 0.;
    let onsets: Vec<_> = beats
        .iter()
        .map(|b| {
            let at = q;
            q += b.duration.to_f64();
            at
        })
        .collect();
    let mut idx = 0;
    for stop in &mut doc.timeline.stops {
        while idx + 1 < old.timeline.bars.len()
            && old.timeline.bars[idx + 1].start_sec <= stop.t_sec + 1e-8
        {
            idx += 1
        }
        let Some(clock) = doc.timeline.bars.get(idx) else {
            break;
        };
        if clock.mb != stop.mb {
            continue;
        }
        if stop.mb == t.measure {
            if let Some(&at) = onsets.get(stop.beat) {
                stop.t_sec = clock.start_sec + clock.offset(at);
                stop.dur_sec =
                    clock.offset(at + beats[stop.beat].duration.to_f64()) - clock.offset(at);
            }
        } else {
            stop.t_sec += clock.start_sec - old.timeline.bars[idx].start_sec;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::{blank, changed_doc, GpStudio, Target};
    use egui::{Context, Key};

    fn setup() -> GpStudio {
        let mut app = crate::bend_tests::scheduling_fixture();
        let mut doc = blank::document().unwrap();
        for bar in &doc.timeline.bars {
            for beat in 0..4 {
                let x = (bar.mb * 4 + beat) as f64 * 10.;
                doc.timeline.stops.push(Stop {
                    mb: bar.mb,
                    pass: bar.pass,
                    beat,
                    t_sec: bar.start_sec + bar.offset(beat as f64),
                    dur_sec: bar.seconds / 4.,
                    page: 0,
                    system: 0,
                    x_mm: x,
                    x_end_mm: x + 10.,
                    center: true,
                    rest: true,
                    y_top_mm: 0.,
                    y_bottom_mm: 10.,
                    pitches: vec![],
                });
            }
        }
        app.pos = doc.timeline.stops[3].t_sec;
        app.current = Some(doc);
        app.track = 0;
        app.voice = 0;
        app.playing = false;
        app.shell.editor.open = true;
        app.shell.editor.select_string(2);
        app
    }

    fn frame(app: &mut GpStudio, ctx: &Context, key: Option<Key>) {
        let mut input = egui::RawInput::default();
        if let Some(key) = key {
            for pressed in [true, false] {
                input.events.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
        }
        let _ = ctx
            .run_ui(input, |ui| {
                app.handle_keys(ui.ctx());
                app.edit_panel(ui);
            })
            .textures_delta
            .clear();
    }

    fn wait(app: &mut GpStudio, ctx: &Context) {
        let start = std::time::Instant::now();
        while app.shell.editor.busy() {
            assert!(start.elapsed().as_secs() < 8);
            app.poll_edit(ctx);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(
            app.shell.editor.tab.status.is_empty(),
            "{}",
            app.shell.editor.tab.status
        );
        frame(app, ctx, None);
    }

    #[test]
    fn right_writes_missing_eighth_before_crossing_bar() {
        let ctx = Context::default();
        let mut app = setup();
        let t = Target {
            beat: 3,
            string: 2,
            ..Default::default()
        };
        app.submit_edit(
            &ctx,
            Op::Edit(
                t,
                Change::Rhythm {
                    value: 3,
                    dots: 0,
                    tuplet: None,
                },
            ),
        );
        frame(&mut app, &ctx, Some(Key::ArrowRight));
        wait(&mut app, &ctx);
        let original = app.current.as_ref().unwrap().source.clone();
        assert_eq!(app.shell.editor.tab.tail.as_ref().unwrap().stop.beat, 4);
        frame(&mut app, &ctx, Some(Key::ArrowLeft));
        assert_eq!(app.shell.editor.tab.target, Some(t));
        frame(&mut app, &ctx, Some(Key::ArrowRight));
        assert_eq!(app.current.as_ref().unwrap().source, original);
        frame(&mut app, &ctx, Some(Key::Num1));
        frame(&mut app, &ctx, Some(Key::Num2));
        wait(&mut app, &ctx);
        let doc = app.current.as_ref().unwrap();
        let beats = &doc.score_model.bar_of(0, 0).unwrap().voices[0];
        assert_eq!(beats.len(), 5);
        assert_eq!(beats[4].duration.to_f64(), 0.5);
        assert_eq!(beats[4].notes[0].fret, Some(12));
        assert_eq!(app.shell.editor.tab.target.unwrap().beat, 4);
        frame(&mut app, &ctx, Some(Key::ArrowRight));
        frame(&mut app, &ctx, None);
        assert_eq!(app.shell.editor.tab.target.unwrap().measure, 1);
        app.submit_edit(&ctx, Op::Undo);
        wait(&mut app, &ctx);
        assert_eq!(app.current.as_ref().unwrap().source, original);
    }

    #[test]
    fn consecutive_writes_extend_a_one_beat_bar_without_waiting_for_layout() {
        let ctx = Context::default();
        let mut app = setup();
        let mut doc = app.current.take().unwrap();
        let mut stops = std::mem::take(&mut doc.timeline.stops);
        for beat in (1..4).rev() {
            doc = changed_doc(
                &doc,
                Target {
                    beat,
                    ..Default::default()
                },
                Change::RemoveBeat,
            )
            .unwrap();
        }
        stops.drain(1..4);
        for s in &mut stops {
            let clock = &doc.timeline.bars[s.mb];
            s.t_sec = clock.start_sec + clock.offset(s.beat as f64);
        }
        doc.timeline.stops = stops;
        app.current = Some(doc);
        app.pos = 0.;
        frame(&mut app, &ctx, Some(Key::ArrowRight));
        for beat in 1..=3 {
            frame(&mut app, &ctx, Some(Key::Num5));
            frame(&mut app, &ctx, Some(Key::ArrowRight));
            wait(&mut app, &ctx);
            let doc = app.current.as_ref().unwrap();
            let beats = &doc.score_model.bar_of(0, 0).unwrap().voices[0];
            assert_eq!(beats.len(), beat + 1);
            assert_eq!(beats[beat].notes[0].string, 2);
            assert_eq!(beats[beat].notes[0].fret, Some(5));
        }
        frame(&mut app, &ctx, None);
        assert_eq!(app.shell.editor.tab.target.unwrap().measure, 1);
    }

    #[test]
    fn right_at_end_appends_and_buffers_fast_input() {
        let ctx = Context::default();
        let mut app = setup();
        app.pos = app
            .current
            .as_ref()
            .unwrap()
            .timeline
            .stops
            .last()
            .unwrap()
            .t_sec;
        let original = app.current.as_ref().unwrap().source.clone();
        frame(&mut app, &ctx, Some(Key::ArrowRight));
        assert!(app.shell.editor.busy());
        frame(&mut app, &ctx, Some(Key::Num1));
        frame(&mut app, &ctx, Some(Key::Num2));
        wait(&mut app, &ctx);
        let doc = app.current.as_ref().unwrap();
        assert_eq!(doc.info.bars, 5);
        assert_eq!(app.pos, doc.timeline.bars[4].start_sec);
        assert_eq!(app.shell.editor.tab.target.unwrap().measure, 4);
        assert_eq!(app.shell.editor.tab.target.unwrap().string, 2);
        assert!(doc.score_model.bar_of(3, 0).unwrap().voices[0][3]
            .notes
            .is_empty());
        let n = &doc.score_model.bar_of(4, 0).unwrap().voices[0][0].notes[0];
        assert_eq!((n.string, n.fret), (2, Some(12)));
        assert_eq!(app.shell.editor.tab.undo.len(), 2);
        let saved = doc.source.export().unwrap();
        let reopened =
            super::super::score::from_bytes(&doc.info.path, std::sync::Arc::from(saved.as_ref()))
                .unwrap();
        assert_eq!(reopened.info.bars, 5);
        assert_eq!(
            reopened.score_model.bar_of(4, 0).unwrap().voices[0][0].notes[0].fret,
            Some(12)
        );
        for _ in 0..2 {
            app.submit_edit(&ctx, Op::Undo);
            wait(&mut app, &ctx);
        }
        assert_eq!(app.current.as_ref().unwrap().source, original);
        app.submit_edit(&ctx, Op::Redo);
        wait(&mut app, &ctx);
        assert_eq!(app.current.as_ref().unwrap().info.bars, 5);
    }

    #[test]
    fn end_navigation_fills_short_bar_and_does_not_chain_empty_bars() {
        let ctx = Context::default();
        let mut app = setup();
        app.pos = app
            .current
            .as_ref()
            .unwrap()
            .timeline
            .stops
            .last()
            .unwrap()
            .t_sec;
        app.submit_edit(
            &ctx,
            Op::Edit(
                Target {
                    measure: 3,
                    beat: 3,
                    ..Default::default()
                },
                Change::Rhythm {
                    value: 3,
                    dots: 0,
                    tuplet: None,
                },
            ),
        );
        wait(&mut app, &ctx);
        frame(&mut app, &ctx, Some(Key::ArrowRight));
        assert!(app.shell.editor.tab.tail.is_some());
        assert!(!app.shell.editor.busy());
        frame(&mut app, &ctx, Some(Key::Num5));
        frame(&mut app, &ctx, Some(Key::ArrowRight));
        wait(&mut app, &ctx);
        wait(&mut app, &ctx);
        assert_eq!(app.current.as_ref().unwrap().info.bars, 5);
        frame(&mut app, &ctx, Some(Key::ArrowRight));
        assert!(!app.shell.editor.busy());
        assert_eq!(app.shell.editor.tab.target.unwrap().beat, 0);
    }

    #[test]
    fn continuation_inherits_meter_without_copying_repeat_or_section() {
        use gp_gpif::tab::Measure;
        let blank = blank::document().unwrap();
        let xml = &blank.source.xml;
        let (xml, _) = gp_gpif::GpifDocument::parse(xml)
            .unwrap()
            .insert_track(xml, Some(0))
            .unwrap();
        let mut doc =
            super::super::score::from_draft(&blank.info.path, blank.source.revised(xml)).unwrap();
        let t = Target {
            measure: 3,
            ..Default::default()
        };
        for change in [
            Change::Measure(Measure::Time(6, 8)),
            Change::Measure(Measure::Section("B".into())),
            Change::RepeatRange {
                count: 1,
                passes: 2,
            },
            Change::ExtendBar,
        ] {
            doc = changed_doc(&doc, t, change).unwrap();
        }
        assert_eq!(doc.info.bars, 5);
        assert_eq!(
            doc.timeline.bars.iter().map(|b| b.mb).collect::<Vec<_>>(),
            [0, 1, 2, 3, 3, 4]
        );
        assert_eq!(doc.layout.master_bars[4].time.as_deref(), Some("6/8"));
        assert!(doc.score_model.master_bars[4].section.is_empty());
        for slot in 0..2 {
            assert!(doc.score_model.bar_of(4, slot).unwrap().voices.is_empty());
        }
    }

    #[test]
    fn remaining_space_limits_default_duration_and_respects_pickup() {
        let app = setup();
        let doc = app.current.unwrap();
        let mut d = changed_doc(
            &doc,
            Target::default(),
            Change::Rhythm {
                value: 3,
                dots: 1,
                tuplet: None,
            },
        )
        .unwrap();
        let mut stop = doc.timeline.stops[3].clone();
        stop.t_sec = d.timeline.bars[0].offset(2.75);
        let next = |doc: &LoadedDoc| {
            Tail::after(
                doc,
                &stop,
                0,
                0,
                &doc.score_model.bar_of(0, 0).unwrap().voices[0],
            )
        };
        assert_eq!(next(&d).unwrap().rhythm, (4, 0, None));
        assert!(next(&doc).is_none());
        std::sync::Arc::get_mut(&mut d.layout).unwrap().master_bars[0].anacrusis = true;
        assert!(next(&d).is_none());
    }
}
