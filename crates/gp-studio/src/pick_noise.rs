//! Short, deterministic pick-attack noise for the instrument DI path.
//!
//! Physical-model and clean DI notes can sound overly smooth when there is no
//! plectrum/finger contact transient. This layer adds a brief band-limited
//! noise click plus a softer low "tock" on genuinely picked Note-On events.
//! It enters before pedals/cabinet so the selected rig shapes and decays it
//! naturally. Hammer-ons, pull-offs and score harmonics carry their own
//! transient model and are left untouched.

use gp_sound::{MidiEvent, MidiMessage};

use crate::geoff::Articulation;

const MAX_VOICES: usize = 16;
const HP_HZ: f32 = 1_100.0;
const BRIGHT_LP_HZ: f32 = 4_800.0;
const BODY_LP_HZ: f32 = 520.0;
const FAST_DECAY_SEC: f32 = 0.0028;
const BODY_DECAY_SEC: f32 = 0.008;
const BASE_GAIN: f32 = 0.036;
const BODY_GAIN: f32 = 0.85;

#[derive(Clone, Copy, Default)]
struct Voice {
    seed: u64,
    gain: f32,
    attack: f32,
    fast: f32,
    body: f32,
    hp: f32,
    bright: f32,
    low: f32,
}

impl Voice {
    fn level(&self) -> f32 {
        (self.fast + self.body * BODY_GAIN) * self.gain
    }
}

pub struct PickNoise {
    voices: [Option<Voice>; MAX_VOICES],
    hp_alpha: f32,
    bright_alpha: f32,
    low_alpha: f32,
    rise: f32,
    fast_decay: f32,
    body_decay: f32,
}

fn next_noise(seed: &mut u64) -> f32 {
    *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    let bits = (*seed >> 40) as u32;
    (bits as f32 / 8_388_608.0) - 1.0
}

fn alpha(hz: f32, rate: f32) -> f32 {
    1.0 - (-std::f32::consts::TAU * hz / rate.max(1.0)).exp()
}

impl PickNoise {
    pub fn new(sample_rate: u32) -> Self {
        let rate = sample_rate.max(1) as f32;
        Self {
            voices: [None; MAX_VOICES],
            hp_alpha: alpha(HP_HZ, rate),
            bright_alpha: alpha(BRIGHT_LP_HZ, rate),
            low_alpha: alpha(BODY_LP_HZ, rate),
            rise: 1.0 - (-1.0 / (0.00035 * rate)).exp(),
            fast_decay: (-1.0 / (FAST_DECAY_SEC * rate)).exp(),
            body_decay: (-1.0 / (BODY_DECAY_SEC * rate)).exp(),
        }
    }

    pub fn reset(&mut self) {
        self.voices = [None; MAX_VOICES];
    }

    fn trigger(&mut self, message: &MidiMessage, amount: f32) {
        let MidiMessage::NoteOn { channel, key, velocity, note_id } = *message else { return; };
        if velocity <= 0 || !(0..=127).contains(&key) || !(0..16).contains(&channel) {
            return;
        }
        let id = note_id.unwrap_or(0);
        let art = Articulation::from_tag(id);
        // These continuations are produced by hammer-on/pull-off or the modal
        // harmonic voice, which already supplies its own attack noise.
        if art.is_legato() || art.is_tapped() || art.harmonic().is_some() {
            return;
        }
        let vel = (velocity as f32 / 127.0).clamp(0.02, 1.0);
        let contact = if art.is_dead() || art.is_mute() { 1.12 } else { 1.0 };
        let gain = BASE_GAIN * amount * (0.25 + 0.75 * vel) * contact;
        let mut seed = id
            ^ ((key as u64).rotate_left(21))
            ^ ((channel as u64).rotate_left(7))
            ^ 0x9e37_79b9_7f4a_7c15;
        seed = seed.wrapping_mul(2862933555777941757).wrapping_add(1);
        let voice = Voice { seed, gain, attack: 0.0, fast: 1.0, body: 1.0, hp: 0.0, bright: 0.0, low: 0.0 };
        let slot = if let Some(i) = self.voices.iter().position(Option::is_none) {
            i
        } else {
            let mut quietest = 0usize;
            let mut quiet = f32::INFINITY;
            for (i, slot) in self.voices.iter().enumerate() {
                if let Some(v) = slot {
                    let level = v.level();
                    if level < quiet { quiet = level; quietest = i; }
                }
            }
            quietest
        };
        self.voices[slot] = Some(voice);
    }

    /// Add this block's attacks into a DI buffer. Offsets are block-relative,
    /// events are sorted by offset. Amount 0 is a true bypass.
    pub fn process_add(&mut self, events: &[MidiEvent], left: &mut [f32], right: &mut [f32], amount: f32) {
        let amount = if amount.is_finite() { amount.clamp(0.0, 1.0) } else { 0.0 };
        if amount <= 0.0 {
            self.reset();
            return;
        }
        let frames = left.len().min(right.len());
        let mut next_event = 0usize;
        for frame in 0..frames {
            while next_event < events.len() && events[next_event].sample_offset as usize <= frame {
                self.trigger(&events[next_event].message, amount);
                next_event += 1;
            }
            let mut sum = 0f32;
            let mut overlap = 0.0f32;
            for slot in &mut self.voices {
                let Some(v) = slot else { continue };
                let white = next_noise(&mut v.seed);
                // Broad 1.1–4.8 kHz contact click. The one-pole sections are
                // intentionally gentle: enough air for a plectrum without a
                // fizzy white-noise hiss.
                v.hp += self.hp_alpha * (white - v.hp);
                let high = white - v.hp;
                v.bright += self.bright_alpha * (high - v.bright);
                // Short low-frequency body knock gives the pick some weight.
                v.low += self.low_alpha * (white - v.low);
                // Normalize coincident contacts by their remaining energy.
                // Decayed voices should not attenuate the next pick.
                overlap += v.body * v.body;
                sum += v.attack * v.gain * (v.bright * v.fast + v.low * v.body * BODY_GAIN);
                v.attack += self.rise * (1.0 - v.attack);
                v.fast *= self.fast_decay;
                v.body *= self.body_decay;
                if v.fast < 2.0e-4 && v.body < 2.0e-4 {
                    *slot = None;
                }
            }
            if overlap > 1.0 { sum /= overlap.sqrt(); }
            left[frame] += sum;
            right[frame] += sum;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PickNoise;
    use gp_sound::{MidiEvent, MidiMessage};
    use crate::geoff::Articulation;

    const RATE: f32 = 48_000.0;

    fn note_on(key: u8, velocity: u8, legato: bool, harmonic: Option<gp_render::model::HarmonicType>, id: u64) -> MidiEvent {
        let art = Articulation::new(0, false, legato, false).with_harmonic(harmonic).tag(id);
        MidiEvent::new(0, MidiMessage::NoteOn { channel: 0, key, velocity, note_id: Some(art) })
    }

    fn render(events: &[MidiEvent], amount: f32, frames: usize) -> Vec<f32> {
        let mut fx = PickNoise::new(RATE as u32);
        let mut left = vec![0.0f32; frames];
        let mut right = vec![0.0f32; frames];
        fx.process_add(events, &mut left, &mut right, amount);
        assert_eq!(left, right, "DI contact noise must stay mono-compatible");
        left
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    #[test]
    fn zero_amount_is_bit_exact_bypass() {
        let mut left = [0.123f32, -0.4, 0.2, 0.01];
        let mut right = [-0.2f32, 0.33, -0.7, 0.02];
        let (ol, or) = (left, right);
        let events = [note_on(64, 100, false, None, 1)];
        PickNoise::new(48_000).process_add(&events, &mut left, &mut right, 0.0);
        assert_eq!(left, ol);
        assert_eq!(right, or);
    }

    #[test]
    fn contact_noise_is_centered_and_chord_peaks_are_bounded() {
        let mut seed = 42;
        let mean = (0..48000).map(|_| super::next_noise(&mut seed)).sum::<f32>() / 48000.0;
        assert!(mean.abs() < 0.01, "noise bias: {mean}");
        let chord: Vec<_> = (0..6).map(|i| note_on(45 + i, 127, false, None, i as u64 + 1)).collect();
        let one = render(&chord[..1], 1.0, 960);
        let six = render(&chord, 1.0, 960);
        assert_eq!(six[0], 0.0);
        assert!(rms(&six) < rms(&one) * 1.65);
        assert!(six.iter().all(|v| v.abs() < 0.045));
    }

    #[test]
    fn explicit_pick_has_a_short_audible_transient() {
        let out = render(&[note_on(64, 100, false, None, 42)], 0.5, 9_600);
        let attack = rms(&out[..480]);
        let tail = rms(&out[6_000..9_600]);
        assert!(attack > 0.0005, "pick transient should be audible, rms={attack}");
        assert!(attack > tail * 100.0, "noise must decay quickly: attack={attack} tail={tail}");
        assert!(out.iter().all(|x| x.is_finite()));
    }

    #[test]
    fn legato_harmonics_and_releases_do_not_trigger_noise() {
        let legato = [note_on(64, 100, true, None, 2)];
        let harmonic = [note_on(64, 100, false, Some(gp_render::model::HarmonicType::Natural), 3)];
        let release = [MidiEvent::new(0, MidiMessage::NoteOff { channel: 0, key: 64, velocity: 0, note_id: Some(4) })];
        for events in [&legato[..], &harmonic[..], &release[..]] {
            let out = render(events, 1.0, 1_500);
            assert!(out.iter().all(|&x| x == 0.0), "non-pick event generated contact noise");
        }
    }

    #[test]
    fn velocity_and_amount_scale_contact_strength() {
        let soft = render(&[note_on(64, 35, false, None, 5)], 0.5, 2_000);
        let hard = render(&[note_on(64, 120, false, None, 5)], 0.5, 2_000);
        let low_amount = render(&[note_on(64, 120, false, None, 5)], 0.2, 2_000);
        assert!(rms(&hard) > rms(&soft) * 1.3, "hard pluck should have stronger contact noise");
        assert!(rms(&hard) > rms(&low_amount) * 2.0, "amount should scale the layer");
    }

    #[test]
    fn deterministic_per_attack_and_reset_clears_state() {
        let events = [note_on(52, 100, false, None, 1001)];
        let a = render(&events, 0.5, 1_200);
        let b = render(&events, 0.5, 1_200);
        let c = render(&[note_on(52, 100, false, None, 1002)], 0.5, 1_200);
        assert_eq!(a, b);
        assert_ne!(a, c, "different attacks should not be identical noise copies");
        let mut fx = PickNoise::new(48_000);
        let mut l = vec![0.0; 700];
        let mut r = vec![0.0; 700];
        fx.process_add(&events, &mut l, &mut r, 0.5);
        assert!(rms(&l) > 0.0);
        fx.reset();
        l.fill(0.0);
        r.fill(0.0);
        fx.process_add(&[], &mut l, &mut r, 0.5);
        assert!(l.iter().all(|&x| x == 0.0));
    }
}
