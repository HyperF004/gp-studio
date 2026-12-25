//! Real-time modal voice for score harmonics.
//!
//! Geoff's DI contains plucked-note recordings up to fret 22, not dedicated
//! natural/artificial/pinch harmonic takes. Feeding the stopped pitch to that
//! sampler (or to Facet's normal pluck) sounds like an ordinary fretted note.
//! Harmonics therefore get their own small additive/modal source here. It is
//! mixed at the guitar's DI point, so the selected guitar source's level, clean
//! boost, pedals, graphic EQ and cabinet/IR tail all apply to the overtone too.
//! No allocation or locking happens while rendering.

use gp_render::model::HarmonicType;
use gp_sound::{MidiEvent, MidiMessage};

use crate::geoff::Articulation;

const MAX_VOICES: usize = 16;
const MAX_PARTIALS: usize = 16;
const TAU: f32 = std::f32::consts::TAU;

#[derive(Clone, Copy)]
struct Voice {
    kind: HarmonicType,
    phases: [f32; MAX_PARTIALS],
    amps: [f32; MAX_PARTIALS],
    decay: [f32; MAX_PARTIALS],
    partials: u8,
    fade: f32,
    fade_step: f32,
    attack: f32,
    attack_step: f32,
    drive: f32,
    drive_norm: f32,
    noise: f32,
    noise_lp: f32,
    noise_decay: f32,
    noise_seed: u64,
    channel: usize,
    key: u8,
    id: u64,
}

impl Voice {
    fn level(&self) -> f32 {
        let sum: f32 = self.amps[..self.partials as usize].iter().sum();
        sum * self.fade * self.attack
    }
}

/// Additive pluck model driven by the same tagged note-on/off events as the
/// other guitar sources. Each family has its own partial tilt, decay and
/// saturation: natural is bell-like, artificial is brighter, pinch is the
/// most cutting and sustains its upper partials longest.
#[derive(Default)]
pub struct HarmonicSynth {
    voices: [Option<Voice>; MAX_VOICES],
    bend: [f32; 16],
}

fn family(kind: HarmonicType) -> (usize, f32, f32, f32, f32, f32) {
    // partials, spectral falloff, fundamental decay seconds, drive, pick noise,
    // attack seconds
    match kind {
        HarmonicType::Natural => (12, 1.78, 2.10, 1.00, 0.012, 0.0014),
        HarmonicType::Artificial => (14, 1.30, 1.60, 1.22, 0.025, 0.0009),
        HarmonicType::Pinch => (16, 0.92, 1.45, 1.75, 0.045, 0.00065),
        HarmonicType::Tap => (14, 1.34, 1.50, 1.15, 0.030, 0.0008),
        HarmonicType::Semi => (16, 1.42, 1.75, 1.16, 0.022, 0.00085),
        HarmonicType::Feedback => (16, 1.05, 2.35, 1.52, 0.015, 0.0011),
    }
}

fn next_noise(seed: &mut u64) -> f32 {
    // Deterministic tiny PRNG for the pick-contact transient. Seeded from the
    // attack id so repeated notes differ while tests remain reproducible.
    *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    let bits = (*seed >> 40) as u32;
    (bits as f32 / 16_777_216.0) - 1.0
}

impl HarmonicSynth {
    pub fn reset(&mut self) {
        self.voices = Default::default();
        self.bend = [0.0; 16];
    }

    fn event(&mut self, message: MidiMessage, rate: f32) {
        match message {
            MidiMessage::NoteOn { channel, key, velocity, note_id } if velocity > 0 => {
                let Some(id) = note_id else { return };
                let art = Articulation::from_tag(id);
                let Some(kind) = art.harmonic() else { return };
                if !(0..=127).contains(&key) || !(0..16).contains(&channel) { return; }
                let rate = rate.max(1.0);
                let (partials, falloff, tau_secs, drive, noise, attack_secs) = family(kind);
                let freq = 440.0 * 2f32.powf((key as f32 - 69.0) / 12.0);
                if !freq.is_finite() { return; }
                let nyquist = rate * 0.47;
                let mut weights = [0f32; MAX_PARTIALS];
                let mut norm = 0.0;
                let mut count = 0usize;
                for h in 1..=partials.min(MAX_PARTIALS) {
                    // A tiny stiffness term gives upper modes the slight
                    // inharmonic spread of a real vibrating string.
                    let hf = freq * h as f32 * (1.0 + 0.000045 * (h * h) as f32).sqrt();
                    if hf >= nyquist { break; }
                    let w = 1.0 / (h as f32).powf(falloff);
                    weights[h - 1] = w;
                    norm += w;
                    count = h;
                }
                if count == 0 || norm <= 0.0 { return; }
                let vel = (velocity as f32 / 127.0).clamp(0.02, 1.0);
                // Match the DI level of the sampled guitar's medium/hard pluck
                // closely enough that the lane trim and cabinet see a normal
                // instrument signal rather than a line-level synth tone.
                let strength = 0.42 * (0.12 + 0.88 * vel);
                let mut phases = [0f32; MAX_PARTIALS];
                let mut amps = [0f32; MAX_PARTIALS];
                let mut decay = [0f32; MAX_PARTIALS];
                let mut seed = id ^ ((key as u64).rotate_left(19)) ^ ((channel as u64) << 7);
                seed = seed.wrapping_mul(2862933555777941757).wrapping_add(1);
                for h in 0..count {
                    // Random-but-stable starting phases avoid a giant click from
                    // every mode firing in lockstep; the pluck noise supplies onset.
                    phases[h] = (next_noise(&mut seed) * 0.5 + 0.5) * TAU;
                    amps[h] = strength * weights[h] / norm;
                    // High modes shed energy faster. Pinch/feedback keep more
                    // upper-partial sustain, which is what makes them sing.
                    let tau = tau_secs / (1.0 + 0.42 * (h as f32).sqrt());
                    decay[h] = (-1.0 / (tau * rate)).exp();
                }
                let voice = Voice {
                    kind, phases, amps, decay, partials: count as u8,
                    fade: 1.0, fade_step: 0.0,
                    attack: 0.0, attack_step: 1.0 / (rate * attack_secs).max(1.0),
                    drive, drive_norm: 1.0 / drive.tanh(),
                    noise: noise * vel,
                    noise_lp: 0.0,
                    noise_decay: (-1.0 / (rate * 0.007)).exp(),
                    noise_seed: seed,
                    channel: channel as usize, key: key as u8, id,
                };
                let slot = if let Some(i) = self.voices.iter().position(Option::is_none) {
                    i
                } else {
                    let mut quietest = 0usize;
                    let mut quiet = f32::INFINITY;
                    for (i, v) in self.voices.iter().enumerate() {
                        if let Some(v) = v {
                            let level = v.level();
                            if level < quiet { quiet = level; quietest = i; }
                        }
                    }
                    quietest
                };
                self.voices[slot] = Some(voice);
            }
            MidiMessage::NoteOff { channel, key, note_id, .. }
            | MidiMessage::NoteOn { channel, key, note_id, .. } => {
                for v in self.voices.iter_mut().flatten() {
                    if v.channel == channel as usize && v.key == key && note_id.is_none_or(|id| id == v.id) {
                        if v.fade_step == 0.0 {
                            let release = match v.kind {
                                HarmonicType::Natural => 0.22,
                                HarmonicType::Artificial | HarmonicType::Tap => 0.18,
                                HarmonicType::Pinch => 0.16,
                                HarmonicType::Semi => 0.19,
                                HarmonicType::Feedback => 0.24,
                            };
                            v.fade_step = 1.0 / (rate * release).max(1.0);
                        }
                    }
                }
            }
            MidiMessage::PitchBend { channel, value } => {
                if (0..16).contains(&channel) {
                    self.bend[channel as usize] = (2f64.powf((value as f64 - 8192.0) / 8192.0) - 1.0) as f32;
                }
            }
            MidiMessage::ControlChange { channel, controller: 123, .. } => {
                for v in &mut self.voices {
                    if let Some(voice) = v {
                        if voice.channel == channel as usize { voice.fade = 0.0; }
                    }
                }
            }
            _ => {}
        }
    }

    /// Add this block's harmonic DI into `left`/`right`. Non-harmonic events are
    /// ignored, so callers may pass the lane's complete MIDI stream.
    pub fn process_add(&mut self, events: &[MidiEvent], left: &mut [f32], right: &mut [f32], rate: f32) {
        let rate = rate.max(1.0);
        let frames = left.len().min(right.len());
        let mut next = 0usize;
        for frame in 0..frames {
            while next < events.len() && events[next].sample_offset as usize <= frame {
                self.event(events[next].message.clone(), rate);
                next += 1;
            }
            let mut sum = 0f32;
            for slot in &mut self.voices {
                let Some(v) = slot else { continue };
                let flick = (1.0 + self.bend[v.channel]).clamp(0.25, 4.0);
                let mut tone = 0f32;
                if v.fade > 0.0 {
                    let base_inc = TAU * 440.0 * 2f32.powf((v.key as f32 - 69.0) / 12.0) / rate;
                    for h in 0..v.partials as usize {
                        let a = v.amps[h];
                        if a <= 1e-7 { continue; }
                        let hf = (h + 1) as f32 * (1.0 + 0.000045 * ((h + 1) * (h + 1)) as f32).sqrt();
                        v.phases[h] = (v.phases[h] + base_inc * hf * flick) % TAU;
                        tone += a * v.phases[h].sin();
                        v.amps[h] = a * v.decay[h];
                    }
                    tone *= v.attack;
                    if v.noise > 1e-7 {
                        let white = next_noise(&mut v.noise_seed);
                        v.noise_lp += 0.55 * (white - v.noise_lp);
                        tone += v.noise_lp * v.noise * v.attack;
                        v.noise *= v.noise_decay;
                    }
                    // Pinch/feedback saturation thickens upper partials before
                    // the cabinet; keeping it per-voice avoids cross-note IMD.
                    tone = if v.drive > 1.01 {
                        (tone * v.drive).tanh() * v.drive_norm
                    } else { tone };
                    tone *= v.fade;
                    v.attack = (v.attack + v.attack_step).min(1.0);
                    v.fade -= v.fade_step;
                }
                sum += tone;
                if v.fade <= 0.0 { *slot = None; }
            }
            left[frame] += sum;
            right[frame] += sum;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(kind: HarmonicType, frames: usize) -> (HarmonicSynth, Vec<f32>) {
        let mut synth = HarmonicSynth::default();
        let mut left = vec![0f32; frames];
        let mut right = vec![0f32; frames];
        let id = Articulation::new(0, false, false, false).with_harmonic(Some(kind)).tag(1);
        let on = MidiMessage::NoteOn { channel: 0, key: 59, velocity: 100, note_id: Some(id) };
        synth.event(on, 48_000.0);
        // Drive in blocks, matching the real lane's process_add calls.
        for chunk in 0..frames.div_ceil(512) {
            let a = chunk * 512;
            let b = (a + 512).min(frames);
            synth.process_add(&[], &mut left[a..b], &mut right[a..b], 48_000.0);
        }
        (synth, left)
    }

    #[test]
    fn every_harmonic_family_is_audible_finite_and_mono() {
        for kind in [HarmonicType::Natural, HarmonicType::Artificial, HarmonicType::Pinch, HarmonicType::Tap, HarmonicType::Semi, HarmonicType::Feedback] {
            let (synth, left) = render(kind, 4096);
            assert!(left.iter().all(|v| v.is_finite()), "{kind:?} produced NaN/Inf");
            assert!(left.iter().any(|v| v.abs() > 0.01), "{kind:?} is inaudibly quiet");
            let v = synth.voices.iter().flatten().next().expect("harmonic voice");
            assert_eq!((v.kind, v.key), (kind, 59));
        }
    }

    #[test]
    fn plain_guitar_events_do_not_double_feed_the_harmonic_source() {
        let mut synth = HarmonicSynth::default();
        let mut l = vec![0f32; 256];
        let mut r = vec![0f32; 256];
        let plain = MidiEvent::new(0, MidiMessage::NoteOn { channel: 0, key: 59, velocity: 100, note_id: Some(7) });
        synth.process_add(&[plain], &mut l, &mut r, 48_000.0);
        assert!(l.iter().all(|v| *v == 0.0));
        assert!(synth.voices.iter().all(Option::is_none));
    }

    #[test]
    fn note_off_releases_and_reset_silences_the_voice() {
        let mut synth = HarmonicSynth::default();
        let id = Articulation::new(0, false, false, false).with_harmonic(Some(HarmonicType::Natural)).tag(9);
        synth.event(MidiMessage::NoteOn { channel: 0, key: 59, velocity: 100, note_id: Some(id) }, 48_000.0);
        synth.event(MidiMessage::NoteOff { channel: 0, key: 59, velocity: 0, note_id: Some(id) }, 48_000.0);
        assert!(synth.voices[0].is_some_and(|v| v.fade_step > 0.0));
        synth.process_add(&[], &mut vec![0f32; 48_000], &mut vec![0f32; 48_000], 48_000.0);
        assert!(synth.voices.iter().all(Option::is_none), "release must end the voice");
        let mut synth = HarmonicSynth::default();
        let on = MidiMessage::NoteOn { channel: 0, key: 59, velocity: 100, note_id: Some(id) };
        synth.event(on, 48_000.0);
        synth.reset();
        assert!(synth.voices.iter().all(Option::is_none));
    }
}
