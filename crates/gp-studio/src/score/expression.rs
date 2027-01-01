//! Expand written gestures into note events before playback. No score parsing
//! or ornament allocation in the audio callback.
use super::{
    model::{ArpeggioDirection, BeatModel, BendData, NoteModel},
    PitchEvent,
};
use crate::audio::MidiBatchEvent;

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Envelope {
    from: f32,
    peak: f32,
    to: f32,
    wah: Option<bool>,
}
impl Envelope {
    fn for_beat(b: &BeatModel) -> Self {
        let (from, peak, to) = match b.fade.as_deref().or(b.hairpin.as_deref()) {
            Some("FadeIn") => (0., 0.66, 1.),
            Some("FadeOut") => (1., 0.55, 0.),
            Some("VolumeSwell") => (0., 1., 0.),
            Some("Crescendo") => (0.58, 0.8, 1.),
            Some("Decrescendo") => (1., 0.8, 0.58),
            _ => (0., 0., 0.),
        };
        Self {
            from,
            peak,
            to,
            wah: b.performance.wah,
        }
    }
    pub fn schedule(
        self,
        out: &mut Vec<MidiBatchEvent>,
        channel: i32,
        lane: u16,
        start: f64,
        end: f64,
    ) {
        if self == Self::default() {
            return;
        }
        let mut send = |ctrl, value: f32, t: f64| {
            out.push(MidiBatchEvent {
                channel,
                lane,
                command: 0xb0,
                data1: ctrl,
                data2: (127. * value).round().clamp(0., 127.) as i32,
                at_secs: start + (end - start) * t,
                note_id: 0,
            });
        };
        if let Some(open) = self.wah {
            send(74, if open { 1. } else { 0. }, 0.);
            send(74, 0.5, 1.);
        }
        if self.peak > 0. {
            let steps = ((end - start) * 80.).ceil().clamp(4., 80.) as usize;
            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                let v = if t < 0.5 {
                    self.from + (self.peak - self.from) * t * 2.
                } else {
                    self.peak + (self.to - self.peak) * (t * 2. - 1.)
                };
                send(11, v, t as f64 * 0.98)
            }
            send(11, 1., 1.);
        }
    }
}
pub(super) fn grace_offsets(voice: &[BeatModel], offsets: &mut [f64]) {
    for (i, b) in voice.iter().enumerate() {
        if let Some(kind) = b.performance.grace.as_deref() {
            let span = offsets[i + 1] - offsets[i];
            if kind == "BeforeBeat" && i > 0 {
                let share = ((offsets[i] - offsets[i - 1]) * 0.3).min(0.06);
                offsets[i] -= share;
                if i + 1 < voice.len() {
                    offsets[i + 1] -= span * 0.8
                }
            } else if i + 1 < voice.len() {
                offsets[i + 1] = offsets[i] + (span * 0.32).min(0.085);
            }
        }
    }
}
pub(super) fn body_hit(start: f64, thumb: bool) -> PitchEvent {
    PitchEvent {
        start,
        dur: 0.064,
        beat_sec: 0.064,
        pitch: if thumb { 40 } else { 55 },
        dead: true,
        velocity: if thumb { 0.92 } else { 0.68 },
        guitar: crate::geoff::Articulation::new(if thumb { 0 } else { 3 }, false, false, true),
        expression: Default::default(),
        vibrato: Default::default(),
        bend: None,
        trill: None,
        tremolo: None,
        arpeggio: None,
        pick_stroke: None,
    }
}
fn slide(n: &NoteModel, pitch: i32, next: Option<i32>) -> Option<BendData> {
    let s = n.slide?;
    let entry = if s.into_from_above {
        150.
    } else if s.into_from_below {
        -150.
    } else {
        0.
    };
    let exit = if s.out_downwards {
        -250.
    } else if s.out_upwards {
        250.
    } else if s.shift {
        (next? - pitch).clamp(-12, 12) as f32 * 50.
    } else {
        0.
    };
    if entry == 0. && exit == 0. {
        return None;
    }
    Some(BendData {
        origin: entry,
        middle: 0.,
        dest: exit,
        origin_offset: 0.,
        middle_offset1: 25.,
        middle_offset2: 66.,
        dest_offset: 96.,
    })
}
pub(super) fn expand(
    out: &mut Vec<PitchEvent>,
    mut event: PitchEvent,
    n: &NoteModel,
    voice: &[BeatModel],
    i: usize,
    tuning: &[i32],
    transpose: i32,
) -> usize {
    let b = &voice[i];
    let fx = &b.performance;
    if event.bend.is_none() && n.slide.is_some() {
        let next = voice
            .get(i + 1)
            .and_then(|v| v.notes.iter().find(|d| d.string == n.string))
            .and_then(|d| super::note_sounding_midi(d, tuning, transpose, false));
        event.bend = slide(n, event.pitch, next);
    }
    if let Some(s) = n
        .slide
        .filter(|s| s.out_downwards_scrape || s.out_upwards_scrape)
    {
        let step = event.dur.min(0.21) / 7.;
        for k in 0..7 {
            let mut hit = body_hit(event.start + event.dur - step * (7 - k) as f64, false);
            hit.pitch = 40
                + if s.out_upwards_scrape {
                    k * 3
                } else {
                    (6 - k) * 3
                };
            hit.velocity = 0.5;
            hit.dur = step;
            out.push(hit);
        }
        event.dur *= 0.6;
    }
    if fx.slap {
        let mut impact = body_hit(event.start, true);
        impact.velocity = 0.4;
        out.push(impact)
    }
    if fx.pop {
        event.bend.get_or_insert(BendData {
            origin: 11.,
            middle_offset1: 12.,
            middle_offset2: 50.,
            dest_offset: 100.,
            ..Default::default()
        });
    }
    let order = |up: bool| {
        b.notes
            .iter()
            .filter(|d| !d.dead && !d.tie_destination)
            .filter(|d| {
                if up {
                    d.string > n.string
                } else {
                    d.string < n.string
                }
            })
            .count() as f64
    };
    let envelope = Envelope::for_beat(b);
    if let Some(direction) = fx.brush {
        let delay = order(direction == ArpeggioDirection::Up)
            * (event.dur * 0.4 / b.notes.len().max(1) as f64).min(0.013);
        event.start += delay;
        event.dur -= delay;
    }
    if fx.rasgueado {
        let step = (event.dur / 3.).min(0.067);
        for k in 0..2 {
            let mut stroke = event.clone();
            stroke.start += k as f64 * step + order(k == 1) * step * 0.06;
            stroke.dur = step * 0.85;
            stroke.velocity *= if k == 0 { 0.78 } else { 0.66 };
            out.push(stroke);
        }
        event.start += 2. * step;
        event.dur -= 2. * step;
    }
    let ornaments: &[i32] = match n.ornament.as_deref() {
        Some("Turn") => &[2, 0, -1],
        Some("InvertedTurn") => &[-1, 0, 2],
        Some("UpperMordent") => &[0, 2],
        Some("LowerMordent") => &[0, -1],
        _ => &[],
    };
    if !ornaments.is_empty() {
        let step = (event.dur * 0.55 / ornaments.len() as f64).min(0.061);
        for &delta in ornaments {
            let mut extra = event.clone();
            extra.pitch = (extra.pitch + delta).clamp(0, 127);
            extra.dur = step;
            extra.velocity *= 0.79;
            extra.trill = None;
            extra.tremolo = None;
            extra.bend = None;
            out.push(extra);
            event.start += step;
            event.dur -= step;
            event.guitar = event.guitar.with_legato(true);
        }
    }
    if order(fx.brush == Some(ArpeggioDirection::Up)) == 0. {
        event.expression = envelope
    }
    out.push(event);
    out.len() - 1
}
