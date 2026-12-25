//! Steel-string brilliance layer for the instrument DI path.
//!
//! The physical-model guitar has a warm, largely low-order spectrum: above
//! roughly 5 kHz its ordinary notes are almost dark. Steel strings, on the
//! other hand, have a hard, bright upper-partial shimmer which is part of
//! their tone rather than a pick click. This stage derives that shimmer from
//! the vibrating string itself, without synthesising a second pitched voice.
//!
//! A high-passed copy of the DI passes through a full-wave rectifier. The
//! bending at zero crossings generates even/high-order products (strong upper
//! harmonics and sums of the existing partials), which are then isolated by a
//! steep 2.6 kHz high-pass and a 10 kHz low-pass. The result is mixed in
//! parallel with the dry string, so the existing texture, bends, vibrato and
//! dynamics remain those of the source. There is no noise source, pitch
//! shifter or triggered voice here. 0% is a bit-exact bypass; the layer runs
//! before pedals and cabinet so the rig shapes the extra steel sheen too.

use std::f32::consts::{FRAC_1_SQRT_2, TAU};

const INPUT_HIGH_PASS_HZ: f32 = 800.0;
const BRILLIANCE_HIGH_PASS_HZ: f32 = 2_600.0;
const BRILLIANCE_LOW_PASS_HZ: f32 = 10_000.0;
/// Linear mix gain at amount = 1. Half of that is the default app setting.
const MAX_MIX_GAIN: f32 = 3.0;
/// Fourth-order Butterworth section Qs. Two cascaded sections give 24 dB/oct.
const BUTTERWORTH_4_Q: [f32; 2] = [0.541_196_1, 1.306_563];

#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    fn coefficients(mut self, b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Self {
        self.b0 = (b0 / a0) as f32;
        self.b1 = (b1 / a0) as f32;
        self.b2 = (b2 / a0) as f32;
        self.a1 = (a1 / a0) as f32;
        self.a2 = (a2 / a0) as f32;
        self
    }

    /// RBJ high-pass biquad. Coefficients are calculated once in `new`.
    fn high_pass(hz: f32, rate: f32, q: f32) -> Self {
        let w0 = TAU as f64 * f64::from(hz) / f64::from(rate);
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * f64::from(q));
        let a0 = 1.0 + alpha;
        let b0 = (1.0 + cos) * 0.5;
        Self::default().coefficients(b0, -(1.0 + cos), b0, a0, -2.0 * cos, 1.0 - alpha)
    }

    /// RBJ low-pass biquad, with coefficients calculated once in `new`.
    fn low_pass(hz: f32, rate: f32, q: f32) -> Self {
        let w0 = TAU as f64 * f64::from(hz) / f64::from(rate);
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * f64::from(q));
        let a0 = 1.0 + alpha;
        let b0 = (1.0 - cos) * 0.5;
        Self::default().coefficients(b0, 1.0 - cos, b0, a0, -2.0 * cos, 1.0 - alpha)
    }

    #[inline]
    fn process(&mut self, input: f32) -> f32 {
        // Transposed direct form II: two state words, numerically stable at
        // audio rates, and no allocation or coefficient update per sample.
        let output = self.b0 * input + self.z1;
        self.z1 = self.b1 * input - self.a1 * output + self.z2;
        self.z2 = self.b2 * input - self.a2 * output;
        output
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

#[derive(Clone, Copy)]
struct Channel {
    input_hp: Biquad,
    /// Two high-pass sections at `BRILLIANCE_HIGH_PASS_HZ`.
    brilliance_hp: [Biquad; 2],
    /// Two low-pass sections at `BRILLIANCE_LOW_PASS_HZ`.
    brilliance_lp: [Biquad; 2],
}

impl Channel {
    fn new(rate: f32) -> Self {
        Self {
            input_hp: Biquad::high_pass(INPUT_HIGH_PASS_HZ, rate, FRAC_1_SQRT_2),
            brilliance_hp: [
                Biquad::high_pass(BRILLIANCE_HIGH_PASS_HZ, rate, BUTTERWORTH_4_Q[0]),
                Biquad::high_pass(BRILLIANCE_HIGH_PASS_HZ, rate, BUTTERWORTH_4_Q[1]),
            ],
            brilliance_lp: [
                Biquad::low_pass(BRILLIANCE_LOW_PASS_HZ, rate, BUTTERWORTH_4_Q[0]),
                Biquad::low_pass(BRILLIANCE_LOW_PASS_HZ, rate, BUTTERWORTH_4_Q[1]),
            ],
        }
    }

    fn reset(&mut self) {
        self.input_hp.reset();
        for stage in &mut self.brilliance_hp { stage.reset(); }
        for stage in &mut self.brilliance_lp { stage.reset(); }
    }

    #[inline]
    fn process(&mut self, input: f32, gain: f32) -> f32 {
        // Keep circuit state bounded even if a caller feeds corrupt/hot data.
        // Normal DI peaks are well below this ceiling.
        let x = if input.is_finite() { input.clamp(-4.0, 4.0) } else { 0.0 };
        let upper_strings = self.input_hp.process(x);
        // Full-wave rectification is the generator of new high-frequency
        // partials. abs() is deliberately not followed by a filter that
        // overlaps the dry highs: its output only feeds the parallel air band.
        let mut sheen = upper_strings.abs();
        for stage in &mut self.brilliance_hp { sheen = stage.process(sheen); }
        for stage in &mut self.brilliance_lp { sheen = stage.process(sheen); }
        (x + sheen * gain).clamp(-4.0, 4.0)
    }
}

/// Stereo, allocation-free steel-string high-partial enhancer.
pub struct SteelStringEnhancer {
    channels: [Channel; 2],
}

impl SteelStringEnhancer {
    pub fn new(sample_rate: u32) -> Self {
        // The audio engine negotiates 44.1/48 kHz. The floor only protects
        // coefficient calculations on unusual test/device formats.
        let rate = sample_rate.max(8_000) as f32;
        Self { channels: [Channel::new(rate), Channel::new(rate)] }
    }

    pub fn reset(&mut self) {
        for channel in &mut self.channels { channel.reset(); }
    }

    /// Add steel-string upper partials to both channels in place.
    ///
    /// `amount` is 0..=1. At zero (including negative/NaN inputs) this is a
    /// bit-exact bypass and all filter memory is cleared. Positive amounts
    /// are clamped to 1 and produce a parallel additive layer; the dry signal
    /// is never phase-shifted or passed through the rectifier.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32], amount: f32) {
        let amount = if amount.is_finite() { amount.clamp(0.0, 1.0) } else { 0.0 };
        if amount <= 0.0 {
            self.reset();
            return;
        }
        let gain = amount * MAX_MIX_GAIN;
        let frames = left.len().min(right.len());
        for i in 0..frames {
            left[i] = self.channels[0].process(left[i], gain);
            right[i] = self.channels[1].process(right[i], gain);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// A bright-enough-for-excitation synthetic pluck: several harmonics of a
    /// low string, including the >800 Hz energy the real DI already contains.
    fn plucked_string(frames: usize, rate: u32) -> Vec<f32> {
        (0..frames)
            .map(|i| {
                let phase = TAU * 165.0 * i as f32 / rate as f32;
                // A decaying multi-partial pluck with no noise or clicks.
                let mut v = 0.0f32;
                for (h, amp) in [0.16, 0.19, 0.15, 0.10, 0.085, 0.07, 0.055, 0.05, 0.044, 0.034, 0.028, 0.022].into_iter().enumerate() {
                    v += amp * (phase * (h + 1) as f32).sin();
                }
                v
            })
            .collect()
    }

    fn render(amount: f32, frames: usize) -> Vec<f32> {
        let mut left = plucked_string(frames, RATE);
        let mut right = left.clone();
        let mut fx = SteelStringEnhancer::new(RATE);
        fx.process(&mut left, &mut right, amount);
        assert_eq!(left, right, "steel-string layer must stay mono-compatible");
        left
    }

    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>() / x.len().max(1) as f64).sqrt()
    }

    /// RMS of the first difference: low pitches contribute little, so growth
    /// here measures newly added high-frequency slope content.
    fn slope_rms(x: &[f32]) -> f64 {
        let d: Vec<f32> = x.windows(2).map(|w| w[1] - w[0]).collect();
        rms(&d)
    }

    #[test]
    fn zero_amount_is_bit_exact_bypass_and_clears_memory() {
        let mut fx = SteelStringEnhancer::new(RATE);
        let dry = plucked_string(2048, RATE);
        let mut warm_l = dry.clone();
        let mut warm_r = dry.clone();
        fx.process(&mut warm_l, &mut warm_r, 1.0);
        assert!(warm_l.iter().zip(&dry).any(|(a, b)| (a - b).abs() > 1e-3), "warm-up should charge filters");
        let mut l = dry.clone();
        let mut r = dry.clone();
        fx.process(&mut l, &mut r, 0.0);
        assert_eq!(l, dry);
        assert_eq!(r, dry);
        // Memory was cleared: enabling again starts from the same zero state.
        fx.process(&mut l, &mut r, 0.5);
        let mut fresh_l = dry.clone();
        let mut fresh_r = dry.clone();
        SteelStringEnhancer::new(RATE).process(&mut fresh_l, &mut fresh_r, 0.5);
        assert_eq!(l, fresh_l);
        assert_eq!(r, fresh_r);
    }

    #[test]
    fn silence_and_non_finite_inputs_stay_safe() {
        let mut fx = SteelStringEnhancer::new(RATE);
        let mut l = vec![0.0f32; 4096];
        let mut r = vec![0.0f32; 4096];
        fx.process(&mut l, &mut r, 1.0);
        assert!(l.iter().chain(&r).all(|&x| x == 0.0), "silence must stay exactly silent");
        let mut l = [f32::NAN, f32::INFINITY, 0.2, -0.15];
        let mut r = [0.1, f32::NEG_INFINITY, -0.2, f32::NAN];
        fx.process(&mut l, &mut r, 0.8);
        assert!(l.iter().chain(&r).all(|x| x.is_finite()));
        assert!(l.iter().chain(&r).all(|x| x.abs() <= 4.0));
    }

    #[test]
    fn rectified_partials_add_bright_string_slope_monotonically() {
        let frames = RATE as usize;
        let dry = plucked_string(frames, RATE);
        let dry_slope = slope_rms(&dry[1000..]);
        let mut previous = dry_slope;
        for amount in [0.2, 0.4, 0.5, 0.7, 1.0] {
            let y = render(amount, frames);
            let slope = slope_rms(&y[1000..]);
            // The dry slope dominates at tiny amounts; require a clear,
            // strictly increasing step above that unchanged baseline.
            assert!(slope > previous * 1.01, "amount {amount}: string brightness should grow, {slope:.6} vs {previous:.6}");
            previous = slope;
        }
        let full = render(1.0, frames);
        // At full mix the added upper-band slope is loud enough to matter: the
        // high-frequency slope RMS rises by about 75 percent (over 3x energy).
        assert!(slope_rms(&full[1000..]) > dry_slope * 1.6, "steel sheen should be clearly audible");
        assert!(slope_rms(&render(0.5, frames)[1000..]) > dry_slope * 1.2, "default amount should already brighten the tone");
    }

    #[test]
    fn rectification_adds_no_dc_and_leaves_the_dry_fundamental_alone() {
        let frames = 24_000usize;
        let f0 = 165.0f32;
        let dry: Vec<f32> = (0..frames).map(|i| 0.18 * (TAU * f0 * i as f32 / RATE as f32).sin() + 0.06 * (TAU * 3.0 * f0 * i as f32 / RATE as f32).sin()).collect();
        let mut wet = dry.clone();
        let mut r = dry.clone();
        SteelStringEnhancer::new(RATE).process(&mut wet, &mut r, 1.0);
        let settle = 4800usize;
        let mean = wet[settle..].iter().map(|&v| f64::from(v)).sum::<f64>() / (frames - settle) as f64;
        assert!(mean.abs() < 2.0e-4, "full-wave rectifier must not leave DC: {mean}");
        assert!(wet[settle..].iter().all(|x| x.is_finite()));
        fn tone_rms(x: &[f32], hz: f32) -> f64 {
            let n = x.len() as f64;
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for (i, &v) in x.iter().enumerate() {
                let a = std::f64::consts::TAU * f64::from(hz) * i as f64 / f64::from(RATE);
                re += f64::from(v) * a.cos();
                im -= f64::from(v) * a.sin();
            }
            2.0 * (re * re + im * im).sqrt() / n
        }
        let dry_f = tone_rms(&dry[settle..], f0);
        let wet_f = tone_rms(&wet[settle..], f0);
        assert!((dry_f - wet_f).abs() < dry_f * 0.005, "dry fundamental should pass through unchanged: {dry_f} vs {wet_f}");
    }

    #[test]
    fn hot_inputs_are_bounded_and_reset_clears_the_ringing_layer() {
        let mut fx = SteelStringEnhancer::new(RATE);
        let mut l = vec![0.8f32; 4096];
        let mut r = vec![-0.8f32; 4096];
        fx.process(&mut l, &mut r, 1.0);
        assert!(l.iter().chain(&r).all(|x| x.is_finite() && x.abs() <= 4.0));
        let mut l = vec![f32::MAX; 1024];
        let mut r = vec![f32::MIN; 1024];
        fx.process(&mut l, &mut r, 1.0);
        assert!(l.iter().chain(&r).all(|x| x.is_finite() && x.abs() <= 4.0));
        fx.reset();
        let mut l = [0.0f32; 512];
        let mut r = [0.0f32; 512];
        fx.process(&mut l, &mut r, 0.75);
        assert!(l.iter().chain(&r).all(|&x| x == 0.0), "reset must clear every resonator state");
    }

    #[cfg(facet_linked)]
    #[test]
    fn physical_model_lane_really_gets_the_steel_layer_before_its_cabinet() {
        use crate::facet::{FacetParams, FacetSource, LaneEngine};
        use crate::pedalhost::PedalChain;
        use gp_sound::{MidiEvent, MidiMessage, ProcessContext};

        fn render_lane(amount: f32) -> Vec<f32> {
            let mut lane = LaneEngine::new(FacetSource::new(RATE).expect("facet engine"), PedalChain::new());
            let frames = RATE as usize;
            let mut left = vec![0.0f32; frames];
            let mut right = vec![0.0f32; frames];
            let ctx = ProcessContext { sample_rate: RATE, transport_secs: 0.0, playing: true };
            let on = MidiEvent::new(0, MidiMessage::NoteOn { channel: 0, key: 52, velocity: 110, note_id: Some(1) });
            let params = FacetParams { steel_string_amount: amount, ..FacetParams::default() };
            lane.render_into(std::slice::from_ref(&on), &mut left, &mut right, &params, 1.0, &ctx).unwrap();
            assert_eq!(left, right, "mono physical model stays centred through the lane");
            left
        }

        let dry = render_lane(0.0);
        let half = render_lane(0.5);
        let full = render_lane(1.0);
        let (d, h, f) = (slope_rms(&dry[2000..]), slope_rms(&half[2000..]), slope_rms(&full[2000..]));
        assert!(h > d * 1.1, "default steel setting should brighten the modelled guitar: {h} vs {d}");
        assert!(f > h * 1.08, "full steel setting should be brighter still: {f} vs {h}");
        assert!(full.iter().all(|x| x.is_finite() && x.abs() <= 4.0));
    }

    #[test]
    fn brightness_layer_is_stable_across_supported_sample_rates() {
        // Kept as a DSP sample-rate invariance check; the audio engine itself
        // negotiates 48/44.1 kHz regardless of the Windows endpoint default.
        for rate in [44_100u32, 48_000, 96_000] {
            let frames = (rate as usize) / 2;
            let dry = plucked_string(frames, rate);
            let mut y = dry.clone();
            let mut r = dry.clone();
            SteelStringEnhancer::new(rate).process(&mut y, &mut r, 0.75);
            assert!(y.iter().chain(&r).all(|x| x.is_finite() && x.abs() <= 4.0));
            assert!(slope_rms(&y[1000..]) > slope_rms(&dry[1000..]) * 1.4, "rate {rate} should also gain steel brilliance");
        }
    }
}
