//! Real-time adaptive mix-bus DSP.
//!
//! A lightweight mastering assistant that works on the already mixed stereo
//! bus: it levels dynamics, gently rebalances low-end buildup and missing air,
//! and keeps bass focused without narrowing the rest of the stereo image.
//! Every control runs per sample, so behaviour does not change with the audio
//! device's callback size, and fader, pedal and cabinet settings remain the
//! primary tone controls.

const LOW_CROSSOVER_HZ: f32 = 170.0;
const AIR_CROSSOVER_HZ: f32 = 4_200.0;

/// Target RMS for the gentle level ride. Quiet passages receive at most
/// +1.4 dB and loud ones at most -2.6 dB, avoiding the pumping caused by hard
/// loudness normalisation.
// A neutral zone avoids chasing every small change in picking intensity.
const LEVEL_LOW: f32 = 0.105;
const LEVEL_HIGH: f32 = 0.18;
const MIN_LEVEL_GAIN: f32 = 0.74;
const MAX_LEVEL_GAIN: f32 = 1.18;
const LEVEL_GATE_RMS: f32 = 0.006;

/// Low band share above which excess weight is eased off. The share is an
/// amplitude ratio (sqrt of band energy / total energy), matching how the ear
/// responds to a broad low-end buildup.
const LOW_SHARE_START: f32 = 0.58;
const LOW_SHARE_CUT: f32 = 0.85;
const MAX_LOW_CUT: f32 = 0.28;

/// Below this high-band share the mix is losing sparkle; add a small,
/// bounded lift. Balanced material stays untouched instead of being pushed
/// bright on every block.
const AIR_SHARE_FLOOR: f32 = 0.30;
const AIR_RESTORE: f32 = 0.42;
const MAX_AIR_LIFT: f32 = 0.13;
/// Below this high-band RMS the material is effectively dark/quiet rather
/// than merely dull; leave it alone so bass-only passages never receive gain.
const AIR_DETECT_FLOOR_RMS: f32 = 0.001;

/// Low-frequency stereo width when the low band dominates. Only the low band
/// is narrowed; upper-frequency stereo detail is preserved.
const NARROW_BASS_ABOVE: f32 = 0.72;
const FULL_NARROW_BASS_ABOVE: f32 = 0.78;
const NARROW_BASS_WIDTH: f32 = 0.82;

fn tau_coeff(tau_seconds: f32, rate: f32) -> f32 {
    1.0 - (-1.0 / (tau_seconds.max(1.0e-6) * rate.max(1.0))).exp()
}

#[derive(Clone, Copy, Debug)]
pub struct AutoMix {
    pub enabled: bool,
    pub amount: f32,
    wet: f32,
    ramp_step: f32,
    low_alpha: f32,
    air_alpha: f32,
    hp_norm: f32,
    power_coeff: f32,
    gain_attack: f32,
    gain_release: f32,
    tone_smooth: f32,
    width_smooth: f32,
    /// Exponentially averaged signal power (mean of L^2 and R^2).
    level_power: f32,
    low_power: f32,
    high_power: f32,
    low_l: f32,
    low_r: f32,
    split_l: f32,
    split_r: f32,
    air_l: f32,
    air_r: f32,
    detect_hp_l: f32,
    detect_hp_r: f32,
    gain: f32,
    low_gain: f32,
    high_gain: f32,
    bass_width: f32,
}

impl AutoMix {
    pub fn new(sample_rate: u32) -> Self {
        let rate = sample_rate.max(1) as f32;
        // Normalize the cascaded detector at Nyquist. Without this, the
        // same upper harmonics read much quieter on 44.1 kHz devices.
        let pole = (-std::f32::consts::TAU * (AIR_CROSSOVER_HZ / rate).min(0.45)).exp();
        Self {
            enabled: false,
            low_alpha: 1.0 - (-std::f32::consts::TAU * LOW_CROSSOVER_HZ / rate).exp(),
            air_alpha: 1.0 - pole,
            hp_norm: ((1.0 + pole) / (2.0 * pole)).powi(2),
            amount: 1.0,
            wet: 0.0,
            ramp_step: 1.0 / (0.020 * rate),
            power_coeff: tau_coeff(0.085, rate),
            gain_attack: tau_coeff(0.085, rate),
            gain_release: tau_coeff(0.42, rate),
            tone_smooth: tau_coeff(0.16, rate),
            width_smooth: tau_coeff(0.35, rate),
            level_power: 0.0,
            low_power: 0.0,
            high_power: 0.0,
            low_l: 0.0,
            low_r: 0.0,
            split_l: 0.0,
            split_r: 0.0,
            air_l: 0.0,
            air_r: 0.0,
            detect_hp_l: 0.0,
            detect_hp_r: 0.0,
            gain: 1.0,
            low_gain: 0.0,
            high_gain: 0.0,
            bass_width: 1.0,
        }
    }

    pub fn reset(&mut self) {
        self.wet = 0.0;
        self.level_power = 0.0;
        self.low_power = 0.0;
        self.high_power = 0.0;
        self.low_l = 0.0;
        self.low_r = 0.0;
        self.split_l = 0.0;
        self.split_r = 0.0;
        self.air_l = 0.0;
        self.air_r = 0.0;
        self.detect_hp_l = 0.0;
        self.detect_hp_r = 0.0;
        self.gain = 1.0;
        self.low_gain = 0.0;
        self.high_gain = 0.0;
        self.bass_width = 1.0;
    }

    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let n = left.len().min(right.len());
        let target = if self.enabled { self.amount.clamp(0.0, 1.0) } else { 0.0 };
        for i in 0..n {
            // A finite ramp returns to bit-exact bypass, even mid-block.
            if target == 0.0 && self.wet <= self.ramp_step {
                if self.wet > 0.0 { self.reset(); }
                return;
            }
            self.wet += (target - self.wet).clamp(-self.ramp_step, self.ramp_step);
            let l = if left[i].is_finite() { left[i] } else { 0.0 };
            let r = if right[i].is_finite() { right[i] } else { 0.0 };

            // ---- stereo-linked RMS detector and slow level ride ----------------
            let power = 0.5 * (l * l + r * r);
            // Integrate all bands with the same window. Asymmetric per-sample
            // attack/release biases RMS towards peaks and skews band ratios.
            self.level_power += self.power_coeff * (power - self.level_power);
            if self.level_power < 1.0e-12 { self.level_power = 0.0; }
            let rms = self.level_power.sqrt();
            // Fade out the lift near the noise floor and avoid compensating
            // for a whole dynamic change with inverse gain.
            let activity = ((rms - LEVEL_GATE_RMS) / 0.012).clamp(0.0, 1.0);
            let correction = if rms > LEVEL_HIGH {
                -0.60 * (1.0 - LEVEL_HIGH / rms)
            } else {
                0.30 * (1.0 - rms / LEVEL_LOW).max(0.0)
            };
            let target_gain = (1.0 + activity * correction).clamp(MIN_LEVEL_GAIN, MAX_LEVEL_GAIN);
            let gain_a = if target_gain < self.gain { self.gain_attack } else { self.gain_release };
            self.gain += gain_a * (target_gain - self.gain);

            // ---- complementary low / mid / air split ---------------------------
            // low = LP170(input), air = two-stage LP4200(input). The residual
            // bands sum back to the input exactly when their gains are unity,
            // so a balanced mix passes without phase cancellation or tonal
            // tilt. The two-stage upper split keeps bass fundamentals out of
            // the air detector far more effectively than a single RC pole.
            self.low_l += self.low_alpha * (l - self.low_l);
            self.low_r += self.low_alpha * (r - self.low_r);
            self.split_l += self.air_alpha * (l - self.split_l);
            self.split_r += self.air_alpha * (r - self.split_r);
            self.air_l += self.air_alpha * (self.split_l - self.air_l);
            self.air_r += self.air_alpha * (self.split_r - self.air_r);
            let low_l = self.low_l;
            let low_r = self.low_r;
            let high_l = l - self.air_l;
            let high_r = r - self.air_r;
            // Tonal detector: a true cascaded high-pass, so fundamental phase
            // leakage cannot masquerade as air and receive a treble boost.
            let first_hp_l = l - self.split_l;
            let first_hp_r = r - self.split_r;
            self.detect_hp_l += self.air_alpha * (first_hp_l - self.detect_hp_l);
            self.detect_hp_r += self.air_alpha * (first_hp_r - self.detect_hp_r);
            let detect_high_l = (first_hp_l - self.detect_hp_l) * self.hp_norm;
            let detect_high_r = (first_hp_r - self.detect_hp_r) * self.hp_norm;

            let low_p = 0.5 * (low_l * low_l + low_r * low_r);
            let high_p = 0.5 * (detect_high_l * detect_high_l + detect_high_r * detect_high_r);
            self.low_power += self.power_coeff * (low_p - self.low_power);
            self.high_power += self.power_coeff * (high_p - self.high_power);
            if self.low_power < 1.0e-12 { self.low_power = 0.0; }
            if self.high_power < 1.0e-12 { self.high_power = 0.0; }

            // ---- slow tonal balance decisions ----------------------------------
            let mut low_target = 0.0f32;
            let mut high_target = 0.0f32;
            let mut width_target = 1.0f32;
            if activity > 0.0 {
                let total = self.level_power.max(1.0e-12);
                let low_share = (self.low_power / total).sqrt();
                let high_share = (self.high_power / total).sqrt();
                low_target = -((low_share - LOW_SHARE_START).max(0.0) * LOW_SHARE_CUT)
                    .clamp(0.0, MAX_LOW_CUT);
                // Reject bass leakage and stop lifting treble on bright mixes.
                if self.high_power > AIR_DETECT_FLOOR_RMS.powi(2) && high_share > 0.008 {
                    high_target = ((AIR_SHARE_FLOOR - high_share).max(0.0) * AIR_RESTORE)
                        .clamp(0.0, MAX_AIR_LIFT);
                }
                if low_share > NARROW_BASS_ABOVE {
                    let t = ((low_share - NARROW_BASS_ABOVE)
                        / (FULL_NARROW_BASS_ABOVE - NARROW_BASS_ABOVE)).clamp(0.0, 1.0);
                    width_target = 1.0 - t * (1.0 - NARROW_BASS_WIDTH);
                }
            }
            self.low_gain += self.tone_smooth * (activity * low_target - self.low_gain);
            self.high_gain += self.tone_smooth * (activity * high_target - self.high_gain);
            self.bass_width += self.width_smooth * (1.0 + activity * (width_target - 1.0) - self.bass_width);

            // ---- reconstruct ---------------------------------------------------
            let mid_l = self.air_l - low_l;
            let mid_r = self.air_r - low_r;
            let low_mid = 0.5 * (low_l + low_r);
            let low_side = 0.5 * (low_l - low_r) * self.bass_width;
            let narrow_l = low_mid + low_side;
            let narrow_r = low_mid - low_side;
            let ol = (narrow_l * (1.0 + self.low_gain)
                + mid_l
                + high_l * (1.0 + self.high_gain)) * self.gain;
            let or = (narrow_r * (1.0 + self.low_gain)
                + mid_r
                + high_r * (1.0 + self.high_gain)) * self.gain;
            left[i] = l + self.wet * (soft_ceiling(ol) - l);
            right[i] = r + self.wet * (soft_ceiling(or) - r);
        }
    }
}

/// Transparent below 0 dBFS, with a smooth C1 shoulder above it. The master
/// limiter still follows this stage; the shoulder only prevents hard-clamp
/// distortion when the adaptive stage momentarily overshoots.
#[inline]
fn soft_ceiling(x: f32) -> f32 {
    const KNEE: f32 = 1.0;
    const RANGE: f32 = 0.22;
    let a = x.abs();
    if a <= KNEE {
        x
    } else {
        let y = KNEE + RANGE * ((a - KNEE) / RANGE).tanh();
        if x.is_sign_negative() { -y } else { y }
    }
}

#[cfg(test)]
mod tests {
    use super::{soft_ceiling, AutoMix, MAX_AIR_LIFT, MAX_LOW_CUT};

    fn stereo_sine(freq: f32, amp: f32, seconds: f32, rate: u32) -> (Vec<f32>, Vec<f32>) {
        let n = (seconds * rate as f32) as usize;
        let mut l = Vec::with_capacity(n);
        let mut r = Vec::with_capacity(n);
        for i in 0..n {
            let x = amp * (std::f32::consts::TAU * freq * i as f32 / rate as f32).sin();
            l.push(x);
            r.push(x);
        }
        (l, r)
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    #[test]
    fn disabled_is_bit_stable() {
        let mut p = AutoMix::new(48_000);
        let mut l = [0.2, -0.1];
        let mut r = [0.1, -0.2];
        p.process(&mut l, &mut r);
        assert_eq!(l, [0.2, -0.1]);
        assert_eq!(r, [0.1, -0.2]);
    }

    #[test]
    fn silence_stays_silent_and_non_finite_inputs_are_contained() {
        let mut p = AutoMix::new(48_000);
        p.enabled = true;
        let mut l = vec![0.0f32; 9600];
        let mut r = vec![0.0f32; 9600];
        p.process(&mut l, &mut r);
        assert!(l.iter().all(|&x| x == 0.0) && r.iter().all(|&x| x == 0.0));
        let mut l = [f32::NAN, f32::INFINITY, 0.1];
        let mut r = [0.2, f32::NEG_INFINITY, 0.0];
        p.process(&mut l, &mut r);
        assert!(l.iter().chain(r.iter()).all(|x| x.is_finite()));
    }

    #[test]
    fn level_ride_is_gentle_and_sample_rate_smooth() {
        let rate = 48_000;
        let (mut loud_l, mut loud_r) = stereo_sine(440.0, 0.5, 1.5, rate);
        let input_loud = rms(&loud_l);
        let mut p = AutoMix::new(rate);
        p.enabled = true;
        p.process(&mut loud_l, &mut loud_r);
        let output_loud = rms(&loud_l[24_000..]);
        assert!(output_loud < input_loud * 0.85, "loud passage should be eased: {input_loud} -> {output_loud}");
        assert!(p.gain >= 0.739 && p.gain <= 1.18);

        let (mut quiet_l, mut quiet_r) = stereo_sine(440.0, 0.02, 1.5, rate);
        let input_quiet = rms(&quiet_l);
        let mut p = AutoMix::new(rate);
        p.enabled = true;
        p.process(&mut quiet_l, &mut quiet_r);
        let output_quiet = rms(&quiet_l[24_000..]);
        assert!(output_quiet > input_quiet * 1.03, "quiet passage should get a small lift: {input_quiet} -> {output_quiet}");
        assert!(output_quiet < input_quiet * 1.18, "lift must stay bounded");
    }

    #[test]
    fn dark_signals_get_bounded_air_restoration() {
        let rate = 48_000;
        // Dark but non-empty top end: a quiet 6 kHz component under a dominant
        // midrange tone. There is real air to recover, unlike a bass-only tone.
        let n = (1.2 * rate as f32) as usize;
        let (mid_l, _) = stereo_sine(700.0, 0.025, 1.2, rate);
        let (mut l, _) = stereo_sine(6_000.0, 0.003, 1.2, rate);
        for i in 0..n { l[i] += mid_l[i]; }
        let mut r = l.clone();
        let input = rms(&l[24_000..]);
        let mut p = AutoMix::new(rate);
        p.enabled = true;
        p.process(&mut l, &mut r);
        let output = rms(&l[24_000..]);
        assert!(p.high_gain > 0.03 && p.high_gain <= MAX_AIR_LIFT, "air lift={}", p.high_gain);
        assert!(p.low_gain.abs() < 0.015, "a single mid tone must not trigger low-end cuts: {}", p.low_gain);
        assert!(output > input, "air lift should add presence to a dark tone");
    }

    #[test]
    fn low_buildup_is_cut_and_bass_side_is_narrowed_without_touching_balanced_mix() {
        let rate = 48_000;
        let (mut l, mut r) = stereo_sine(90.0, 0.04, 1.8, rate);
        let mut p = AutoMix::new(rate);
        p.enabled = true;
        p.process(&mut l, &mut r);
        assert!(p.low_gain < -0.12 && p.low_gain >= -MAX_LOW_CUT, "low gain={}", p.low_gain);
        assert!(p.low_gain > -MAX_LOW_CUT - 0.001);
        assert!(p.bass_width < 0.9, "bass width should focus: {}", p.bass_width);
        assert!(p.high_gain <= 0.001, "full low tone must not get high boost: {}", p.high_gain);

        // Balanced three-band material: low share ~0.3, air share well above threshold.
        let n = (1.8 * rate as f32) as usize;
        let mut bl = Vec::with_capacity(n);
        let mut br = Vec::with_capacity(n);
        for i in 0..n {
            let t = i as f32 / rate as f32;
            let lo = 0.03 * (std::f32::consts::TAU * 100.0 * t).sin();
            let mid = 0.055 * (std::f32::consts::TAU * 950.0 * t).sin();
            let air = 0.06 * (std::f32::consts::TAU * 6000.0 * t).sin();
            bl.push(lo + mid + air);
            br.push(lo - mid + air);
        }
        let mut p = AutoMix::new(rate);
        p.enabled = true;
        p.process(&mut bl, &mut br);
        assert!(p.low_gain.abs() < 0.03, "balanced low end altered: {}", p.low_gain);
        assert!(p.high_gain < 0.04, "present highs should get only a trace of air: {}", p.high_gain);
        assert!((p.bass_width - 1.0).abs() < 0.02, "balanced mix narrowed: {}", p.bass_width);
    }

    #[test]
    fn output_is_independent_of_audio_callback_size() {
        let rate = 48_000;
        let n = 24_000usize;
        let mut l = Vec::with_capacity(n);
        let mut r = Vec::with_capacity(n);
        for i in 0..n {
            let t = i as f32 / rate as f32;
            let lo = 0.045 * (std::f32::consts::TAU * 110.0 * t).sin();
            let mid = 0.04 * (std::f32::consts::TAU * 830.0 * t).sin();
            let hi = 0.025 * (std::f32::consts::TAU * 5200.0 * t).sin();
            l.push(lo + mid + hi);
            r.push(lo - mid * 0.6 + hi * 0.9);
        }
        let mut full_l = l.clone();
        let mut full_r = r.clone();
        let mut a = AutoMix::new(rate);
        a.enabled = true;
        a.process(&mut full_l, &mut full_r);

        let mut chunk_l = l;
        let mut chunk_r = r;
        let mut b = AutoMix::new(rate);
        b.enabled = true;
        let sizes = [1usize, 7, 64, 480, 1000];
        let mut pos = 0usize;
        let mut k = 0usize;
        while pos < n {
            let end = (pos + sizes[k % sizes.len()]).min(n);
            b.process(&mut chunk_l[pos..end], &mut chunk_r[pos..end]);
            pos = end;
            k += 1;
        }
        for i in 0..n {
            assert!((full_l[i] - chunk_l[i]).abs() < 1.0e-6, "L differs at {i}: {} vs {}", full_l[i], chunk_l[i]);
            assert!((full_r[i] - chunk_r[i]).abs() < 1.0e-6, "R differs at {i}: {} vs {}", full_r[i], chunk_r[i]);
        }
    }

    #[test]
    fn soft_ceiling_is_transparent_then_monotonic_and_bounded() {
        assert_eq!(soft_ceiling(0.5), 0.5);
        assert_eq!(soft_ceiling(-1.0), -1.0);
        let values: Vec<f32> = [1.0, 1.05, 1.2, 2.0, 10.0, 100.0].iter().map(|&x| soft_ceiling(x)).collect();
        for pair in values.windows(2) {
            assert!(pair[1] >= pair[0], "soft ceiling must remain monotonic: {pair:?}");
            assert!(pair[1] <= 1.22);
        }
        assert_eq!(soft_ceiling(-2.0), -soft_ceiling(2.0));
        assert!(soft_ceiling(f32::NEG_INFINITY).abs() <= 1.22);
    }

    #[test]
    fn strength_and_bypass_are_smooth_and_return_to_exact_dry() {
        let mut mix = AutoMix::new(48_000);
        mix.enabled = true;
        let mut l = vec![0.45; 48000];
        let mut r = l.clone();
        mix.process(&mut l, &mut r);
        let processed = l[47999];
        assert!(processed < 0.35);
        for (enabled, amount, expected) in [(true, 0.5, (0.45 + processed) * 0.5),
                                             (false, 0.5, 0.45), (true, 0.0, 0.45)] {
            mix.enabled = enabled;
            mix.amount = amount;
            l.fill(0.45);
            r.fill(0.45);
            mix.process(&mut l, &mut r);
            assert!(l.windows(2).all(|x| (x[1] - x[0]).abs() < 0.001));
            assert!((l[47999] - expected).abs() < 0.001);
            if !enabled || amount == 0.0 { assert_eq!(l[1000], 0.45); }
        }
    }

    #[test]
    fn a_single_pick_peak_does_not_duck_the_next_note() {
        for rate in [44100, 48000, 96000] {
            let mut mix = AutoMix::new(rate);
            mix.enabled = true;
            let (mut l, mut r) = stereo_sine(720.0, 0.2, 1.2, rate);
            l[rate as usize] = 1.0;
            r[rate as usize] = 1.0;
            mix.process(&mut l, &mut r);
            assert!((mix.gain - 1.0).abs() < 0.005);
        }
    }

    #[test]
    fn quiet_harmonics_are_restored_consistently_without_lifting_noise() {
        for rate in [44100, 48000, 96000] {
            let mut mix = AutoMix::new(rate);
            mix.enabled = true;
            let (mut l, _) = stereo_sine(700.0, 0.025, 1.2, rate);
            let (air, _) = stereo_sine(6000.0, 0.003, 1.2, rate);
            for (x, h) in l.iter_mut().zip(air) { *x += h; }
            let mut r = l.clone();
            mix.process(&mut l, &mut r);
            assert!((0.075..0.105).contains(&mix.high_gain), "{} Hz: {}", rate, mix.high_gain);
            mix.reset();
            let (mut l, mut r) = stereo_sine(6000.0, 0.004, 0.5, rate);
            mix.process(&mut l, &mut r);
            assert_eq!((mix.gain, mix.high_gain), (1.0, 0.0));
        }
    }

    #[test]
    fn reset_restores_neutral_controls() {
        let mut p = AutoMix::new(48_000);
        p.enabled = true;
        let (mut l, mut r) = stereo_sine(90.0, 0.1, 1.0, 48_000);
        p.process(&mut l, &mut r);
        assert!(p.gain != 1.0 || p.low_gain != 0.0);
        p.reset();
        assert_eq!((p.gain, p.low_gain, p.high_gain, p.bass_width), (1.0, 0.0, 0.0, 1.0));
        assert_eq!((p.level_power, p.low_power, p.high_power), (0.0, 0.0, 0.0));
    }
}
