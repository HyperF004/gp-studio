//! Linear, constant-peak bandpass mixed in parallel with the guitar DI.
//! Raising existing partials avoids generating sum/difference tones on chords.
//! Fixed poles keep slider automation stable and leave the audio path allocation-free.

#[derive(Default, Clone, Copy)]
struct State {
    z1: f32,
    z2: f32,
}

pub struct ToneBand {
    b: f32,
    a1: f32,
    a2: f32,
    max_gain: f32,
    gain: f32,
    slew: f32,
    channels: [State; 2],
}

impl ToneBand {
    pub fn overtones(rate: u32) -> Self {
        Self::new(rate, 1050.0, 0.85, 2.0)
    }

    pub(super) fn new(rate: u32, center: f32, q: f32, db: f32) -> Self {
        let rate = rate.max(8000) as f32;
        let w = std::f32::consts::TAU * (center / rate).min(0.43);
        let alpha = w.sin() / (2.0 * q);
        Self {
            b: alpha / (1.0 + alpha),
            a1: -2.0 * w.cos() / (1.0 + alpha),
            a2: (1.0 - alpha) / (1.0 + alpha),
            max_gain: 10.0_f32.powf(db / 20.0) - 1.0,
            gain: 0.0,
            slew: 1.0 - (-1.0 / (0.006 * rate)).exp(),
            channels: [State::default(); 2],
        }
    }

    pub fn reset(&mut self) {
        self.channels = [State::default(); 2];
        self.gain = 0.0;
    }

    pub fn process(&mut self, left: &mut [f32], right: &mut [f32], amount: f32) {
        if !amount.is_finite() || amount <= 0.0 {
            self.reset();
            return;
        }
        let target = self.max_gain * amount.min(1.0);
        for (l, r) in left.iter_mut().zip(right) {
            self.gain += self.slew * (target - self.gain);
            for (sample, state) in [l, r].into_iter().zip(&mut self.channels) {
                let x = if sample.is_finite() { sample.clamp(-4.0, 4.0) } else { 0.0 };
                let y = self.b * x + state.z1;
                state.z1 = state.z2 - self.a1 * y;
                state.z2 = -self.b * x - self.a2 * y;
                *sample = (x + self.gain * y).clamp(-4.0, 4.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ToneBand;

    const RATE: u32 = 48_000;

    fn render(amp: f32, freq: f32, amount: f32, seconds: f32) -> Vec<f32> {
        let n = (RATE as f32 * seconds) as usize;
        let mut l: Vec<f32> = (0..n)
            .map(|i| amp * (std::f64::consts::TAU * freq as f64 * i as f64 / RATE as f64).sin() as f32)
            .collect();
        let mut r = l.clone();
        let mut fx = ToneBand::overtones(RATE);
        fx.process(&mut l, &mut r, amount);
        l
    }

    fn harmonic_db(samples: &[f32], hz: f32) -> f64 {
        let n = samples.len();
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (i, &x) in samples.iter().enumerate() {
            let a = std::f64::consts::TAU * f64::from(hz) * i as f64 / f64::from(RATE);
            re += f64::from(x) * a.cos();
            im -= f64::from(x) * a.sin();
        }
        20.0 * ((re * re + im * im).sqrt() / n as f64).max(1e-12).log10()
    }

    #[test]
    fn zero_amount_is_bit_exact_bypass() {
        let mut l = [0.1234f32, -0.45, 0.0, 0.2];
        let mut r = [-0.2f32, 0.31, 0.0, -0.7];
        let (ol, or) = (l, r);
        let mut fx = ToneBand::overtones(RATE);
        fx.process(&mut l, &mut r, 0.0);
        assert_eq!(l, ol);
        assert_eq!(r, or);
    }

    #[test]
    fn silence_and_non_finite_inputs_stay_safe() {
        let mut fx = ToneBand::overtones(RATE);
        let mut l = vec![0.0f32; 4096];
        let mut r = vec![0.0f32; 4096];
        fx.process(&mut l, &mut r, 0.8);
        assert!(l.iter().chain(r.iter()).all(|&x| x == 0.0));
        let mut l = [f32::NAN, f32::INFINITY, 0.2];
        let mut r = [0.1, f32::NEG_INFINITY, -0.2];
        fx.process(&mut l, &mut r, 0.55);
        assert!(l.iter().chain(r.iter()).all(|x| x.is_finite()));
    }

    #[test]
    fn existing_partials_rise_without_generating_distortion() {
        // Use exactly 315 cycles at 1050 Hz to avoid spectral leakage.
        let mut previous = harmonic_db(&render(0.2, 1050.0, 0.0, 0.5)[9600..], 1050.0);
        let dry = previous;
        for amount in [0.2, 0.4, 0.55, 0.8, 1.0] {
            let samples = render(0.2, 1050.0, amount, 0.5);
            let steady = &samples[9600..];
            let level = harmonic_db(steady, 1050.0);
            assert!(level > previous + 0.15 && level <= dry + 2.01);
            for h in 2..=6 {
                assert!(harmonic_db(steady, 1050.0 * h as f32) - level < -85.0);
            }
            previous = level;
        }
    }

    #[test]
    fn full_tone_controls_preserve_two_notes_without_intermodulation() {
        let mut l: Vec<_> = (0..48000).map(|i| {
            let phase = std::f64::consts::TAU * i as f64 / 48000.0;
            (0.25 * ((440.0 * phase).sin() + (660.0 * phase).sin())) as f32
        }).collect();
        let mut r = l.clone();
        ToneBand::overtones(RATE).process(&mut l, &mut r, 1.0);
        ToneBand::steel(RATE).process(&mut l, &mut r, 1.0);
        let steady = &l[24000..];
        let level = harmonic_db(steady, 440.0);
        for hz in [220.0, 880.0, 1100.0, 1320.0, 1760.0, 1980.0, 2640.0, 3300.0] {
            assert!(harmonic_db(steady, hz) - level < -85.0, "{hz} Hz");
        }
        assert!(steady.iter().all(|x| x.abs() < 0.60));
    }

    #[test]
    fn presence_band_has_no_dc_offset() {
        let samples = render(0.2, 440.0, 0.8, 0.6);
        let steady = &samples[12_000..];
        let mean = steady.iter().map(|&x| f64::from(x)).sum::<f64>() / steady.len() as f64;
        assert!(mean.abs() < 1.0e-4, "band left DC offset {mean}");
    }

    #[test]
    fn output_stays_bounded_for_hot_inputs_and_reset_clears_state() {
        let mut fx = ToneBand::overtones(RATE);
        let mut l = vec![0.8f32; 1024];
        let mut r = vec![-0.8f32; 1024];
        fx.process(&mut l, &mut r, 0.7);
        assert!(l.iter().chain(r.iter()).all(|x| x.abs() <= 1.5));
        fx.reset();
        let mut l = [0.0f32; 16];
        let mut r = [0.0f32; 16];
        fx.process(&mut l, &mut r, 0.0);
        assert!(l.iter().chain(r.iter()).all(|&x| x == 0.0));
    }
}
