//! Per-voice overtone enrichment for the instrument-lane DI path.
//!
//! This is deliberately not the score-harmonic voice in `harmonics.rs`: it
//! never creates a different pitch or changes notation. Ordinary guitar notes
//! are passed through a gentle asymmetric tube transfer with DC removal, then
//! blended in parallel with the dry DI. The generated even/odd partials make
//! sustained notes and clean-to-crunch tones feel richer before pedals and
//! cabinet shaping. The amount is live-tunable and 0 is a true bypass.

const DRIVE: f32 = 6.0;
const BIAS: f32 = 0.35;
const MAKEUP_AT_FULL: f32 = 0.20;
const DC_CUTOFF_HZ: f32 = 12.0;

pub struct OvertoneEnhancer {
    dc_alpha: f32,
    dc_l: f32,
    dc_r: f32,
}

impl OvertoneEnhancer {
    pub fn new(sample_rate: u32) -> Self {
        let rate = sample_rate.max(1) as f32;
        Self {
            dc_alpha: 1.0 - (-std::f32::consts::TAU * DC_CUTOFF_HZ / rate).exp(),
            dc_l: 0.0,
            dc_r: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.dc_l = 0.0;
        self.dc_r = 0.0;
    }

    /// Enhance both channels in place. Memoryless shaping plus one DC blocker
    /// per channel; no allocation or locking on the audio thread.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32], amount: f32) {
        let amount = if amount.is_finite() { amount.clamp(0.0, 1.0) } else { 0.0 };
        if amount <= 0.0 {
            self.reset();
            return;
        }
        let bias_tanh = BIAS.tanh();
        // Slope of tanh(DRIVE*x + BIAS) at x=0, so very quiet passages pass
        // at unity rather than receiving a fixed volume boost.
        let slope = DRIVE * (1.0 - bias_tanh * bias_tanh);
        let makeup = 1.0 + MAKEUP_AT_FULL * amount;
        let alpha = self.dc_alpha;
        let n = left.len().min(right.len());
        for i in 0..n {
            let xl = if left[i].is_finite() { left[i] } else { 0.0 };
            let xr = if right[i].is_finite() { right[i] } else { 0.0 };

            let shaped_l = ((DRIVE * xl + BIAS).tanh() - bias_tanh) / slope;
            let shaped_r = ((DRIVE * xr + BIAS).tanh() - bias_tanh) / slope;
            self.dc_l += alpha * (shaped_l - self.dc_l);
            self.dc_r += alpha * (shaped_r - self.dc_r);
            let wet_l = shaped_l - self.dc_l;
            let wet_r = shaped_r - self.dc_r;

            left[i] = ((xl + amount * (wet_l - xl)) * makeup).clamp(-4.0, 4.0);
            right[i] = ((xr + amount * (wet_r - xr)) * makeup).clamp(-4.0, 4.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::OvertoneEnhancer;

    const RATE: u32 = 48_000;

    fn render(amp: f32, freq: f32, amount: f32, seconds: f32) -> Vec<f32> {
        let n = (RATE as f32 * seconds) as usize;
        let mut l: Vec<f32> = (0..n)
            .map(|i| amp * (std::f32::consts::TAU * freq * i as f32 / RATE as f32).sin())
            .collect();
        let mut r = l.clone();
        let mut fx = OvertoneEnhancer::new(RATE);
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
        let mut fx = OvertoneEnhancer::new(RATE);
        fx.process(&mut l, &mut r, 0.0);
        assert_eq!(l, ol);
        assert_eq!(r, or);
    }

    #[test]
    fn silence_and_non_finite_inputs_stay_safe() {
        let mut fx = OvertoneEnhancer::new(RATE);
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
    fn tube_shaper_adds_even_and_odd_overtones_monotonically() {
        let fundamental = 440.0;
        let mut previous_second = f64::NEG_INFINITY;
        for amount in [0.2, 0.4, 0.55, 0.8, 1.0] {
            let samples = render(0.2, fundamental, amount, 0.5);
            let steady = &samples[12_000..];
            let f0 = harmonic_db(steady, fundamental);
            let second = harmonic_db(steady, fundamental * 2.0) - f0;
            let third = harmonic_db(steady, fundamental * 3.0) - f0;
            assert!(second.is_finite() && third.is_finite());
            assert!(second > -38.0, "amount {amount}: second harmonic only {second:.1} dB");
            assert!(third > -46.0, "amount {amount}: third harmonic only {third:.1} dB");
            assert!(second > previous_second + 0.25, "more amount should enrich overtones: {second:.2} vs {previous_second:.2}");
            previous_second = second;
        }
    }

    #[test]
    fn generated_harmonics_have_no_dc_offset() {
        let samples = render(0.2, 440.0, 0.8, 0.6);
        let steady = &samples[12_000..];
        let mean = steady.iter().map(|&x| f64::from(x)).sum::<f64>() / steady.len() as f64;
        assert!(mean.abs() < 1.0e-4, "shaper left DC offset {mean}");
    }

    #[test]
    fn output_stays_bounded_for_hot_inputs_and_reset_clears_state() {
        let mut fx = OvertoneEnhancer::new(RATE);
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
