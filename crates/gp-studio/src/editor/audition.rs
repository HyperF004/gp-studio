use super::{Change, GpStudio, Op};
use crate::{
    audio::{MidiBatchEvent, LANE_NONE},
    geoff::Articulation,
};

impl GpStudio {
    pub(super) fn audition(&mut self, op: &Op) {
        let events = self.preview_events(op);
        if !events.is_empty() {
            self.pause();
            self.audio.audition(events);
        }
    }

    fn preview_events(&mut self, op: &Op) -> Vec<MidiBatchEvent> {
        let mut events = Vec::new();
        let Some(track) = self.mix.get(self.track) else {
            return events;
        };
        if !self.sound || !track.audible(self.mix.iter().any(|t| t.solo)) || track.volume <= 0. {
            return events;
        }
        let (target, change) = match op {
            Op::Fret(t, c, _) | Op::Edit(t, c) => (t, c),
            _ => return events,
        };
        let guitar =
            self.prefs.app.facet_enabled && crate::facet::is_electric_guitar_program(track.program);
        let mut add = |pitch: i32, art: Articulation, short: bool, velocity: i32| {
            if !(0..=127).contains(&pitch) {
                return;
            }
            self.next_note_seq = self.next_note_seq.wrapping_add(1).max(1);
            let on = MidiBatchEvent {
                channel: if art.is_dead() {
                    crate::DEAD_NOTE_CHANNEL
                } else {
                    crate::channel_for(self.track, track.drum)
                },
                command: 0x90,
                data1: pitch,
                data2: if art.is_dead() {
                    (velocity as f32 * track.volume).round() as i32
                } else {
                    velocity
                },
                at_secs: 0.,
                note_id: art.tag(self.next_note_seq),
                lane: if guitar && (!art.is_dead() || self.audio.uses_geoff(self.track)) {
                    self.track as u16
                } else {
                    LANE_NONE
                },
            };
            events.push(on);
            events.push(MidiBatchEvent {
                command: 0x80,
                data2: 0,
                at_secs: if short || art.is_dead() { 0.115 } else { 0.38 },
                ..on
            });
        };
        match change {
            Change::Put {
                fret,
                open,
                fingers: f,
                ..
            } if (0..=36).contains(fret) => {
                let art = Articulation::new(target.string as i32, f.palm, f.hopo, f.muted)
                    .with_contact(f.tap, 0.);
                add(open + fret, art, f.short, 96);
            }
            Change::Chord { opens, shape, .. } => {
                for (i, (&open, &fret)) in opens.iter().zip(shape).enumerate() {
                    if fret >= 0 {
                        add(
                            open + fret,
                            Articulation::new(i as i32, false, false, false),
                            false,
                            76,
                        )
                    }
                }
            }
            _ => {}
        }
        events
    }
}

#[test]
fn note_preview_respects_pitch_string_and_mute_without_starting_transport() {
    let mut app = crate::bend_tests::scheduling_fixture();
    app.new_score(&egui::Context::default());
    app.sound = true;
    let note = Op::Fret(
        super::Target {
            string: 4,
            ..Default::default()
        },
        Change::Put {
            open: 61,
            fret: 10,
            written_offset: 12,
            fingers: Default::default(),
        },
        true,
    );
    let a = app.preview_events(&note);
    assert_eq!(a.len(), 2);
    assert_eq!((a[0].data1, a[1].data1), (71, 71));
    assert_eq!((a[0].command, a[1].command), (0x90, 0x80));
    assert_eq!(a[0].note_id, a[1].note_id);
    assert_eq!(Articulation::from_tag(a[0].note_id).string(), 2);
    assert!(a[0].at_secs < a[1].at_secs);
    assert_ne!(app.preview_events(&note)[0].note_id, a[0].note_id);
    app.mix[0].mute = true;
    assert!(app.preview_events(&note).is_empty());
    assert!(app.preview_events(&Op::Undo).is_empty());
    assert!(!app.playing);
}
