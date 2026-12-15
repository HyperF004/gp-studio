//! Signal-processing units for the RSE effect library.
//!
//! These are GP Studio's own analogue-inspired models, not Overloud binaries.
//! The important design goals are musical gain staging, a controlled top end,
//! low-aliasing nonlinear stages (4x oversampled) and deterministic state so
//! that offline rendering and live playback sound the same.

use std::f32::consts::PI;

pub use crate::rse_catalog::Family;
use super::FxSpec;

#[derive(Clone, Debug, PartialEq)]
pub struct DriveParams {
    /// 0 = clean, 1 = heavy saturation.
    pub drive: f32,
    /// 0 = dark, 1 = bright.
    pub tone: f32,
    /// 0.5 = unity, +/-6 dB (conservative output trim).
    pub level: f32,
}
#[derive(Clone, Debug, PartialEq)]
pub struct AmpParams {
    /// Native discrete channel selector, stored as normalized 0..1.
    pub channel: f32,
    pub drive: f32,
    pub bass: f32,
    pub mid: f32,
    pub treble: f32,
    /// Native power-amp presence control (0.5 is neutral here).
    pub presence: f32,
    /// 0.5 = unity, +/-6 dB (conservative output trim).
    pub level: f32,
}
#[derive(Clone, Debug, PartialEq)]
pub struct GraphicEqParams { pub bands: Vec<f32>, pub level: f32 }
#[derive(Clone, Debug, PartialEq)]
pub struct ToneEqParams { pub bands: Vec<f32>, pub level: f32 }
#[derive(Clone, Debug, PartialEq)]
pub struct CompParams { pub threshold: f32, pub ratio: f32, pub makeup: f32 }
#[derive(Clone, Debug, PartialEq)]
pub struct ReverbParams { pub size: f32, pub decay: f32, pub tone: f32, pub mix: f32 }

fn clamp01(v: f32) -> f32 { if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.5 } }
fn db_to_lin(db: f32) -> f32 { 10.0f32.powf(db / 20.0) }

/// Normalised EQ-band value: 0.5 is flat, range +/-12 dB.
fn norm_db(v: f32) -> f32 { (clamp01(v) - 0.5) * 24.0 }
/// Output-level controls are deliberately gentler than raw gain: +/-6 dB.
fn level_db(v: f32) -> f32 { (clamp01(v) - 0.5) * 12.0 }
fn level_gain(v: f32) -> f32 { db_to_lin(level_db(v)) }

/// Master / per-unit safety stage. Transparent below the knee, C1-continuous
/// above it and hard-bounded so digital full-scale can never be exceeded.
/// Last-resort converter guard for the combined SoundFont + RSE mix. It is
/// bit-transparent up to -0.18 dBFS and approaches 0.999 instead of clipping
/// flat when an unusually dense transient overshoots digital full scale.
#[inline]
pub fn output_guard(x: f32) -> f32 {
    if !x.is_finite() { return 0.0; }
    const KNEE: f32 = 0.98;
    const CEILING: f32 = 0.999;
    let a = x.abs();
    if a <= KNEE { return x; }
    let y = KNEE + (CEILING - KNEE) * ((a - KNEE) / (CEILING - KNEE)).tanh();
    if x.is_sign_negative() { -y } else { y }
}

#[inline]
pub fn soft_limit_sample(x: f32) -> f32 {
    if !x.is_finite() { return 0.0; }
    const KNEE: f32 = 0.82;
    const CEILING: f32 = 0.975;
    const SPAN: f32 = CEILING - KNEE;
    let a = x.abs();
    if a <= KNEE { return x; }
    let y = KNEE + SPAN * ((a - KNEE) / SPAN).tanh();
    if x.is_sign_negative() { -y } else { y }
}

#[derive(Clone, Copy, Default)]
struct Biquad { b0: f32, b1: f32, b2: f32, a1: f32, a2: f32, z1: f32, z2: f32 }
impl Biquad {
    fn identity() -> Self { Biquad { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0, z1: 0.0, z2: 0.0 } }
    fn set(&mut self, b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) {
        if a0.abs() < 1e-12 { *self = Biquad::identity(); return; }
        self.b0 = b0 / a0; self.b1 = b1 / a0; self.b2 = b2 / a0;
        self.a1 = a1 / a0; self.a2 = a2 / a0;
        // Coefficient changes keep the stored state; invalid coefficients reset.
        if ![self.b0, self.b1, self.b2, self.a1, self.a2].iter().all(|v| v.is_finite()) { *self = Biquad::identity(); }
    }
    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        if !y.is_finite() || !self.z1.is_finite() || !self.z2.is_finite() { self.z1 = 0.0; self.z2 = 0.0; return 0.0; }
        // Flushing prevents denormal stalls on silent reverb/echo tails.
        if self.z1.abs() < 1e-20 { self.z1 = 0.0; }
        if self.z2.abs() < 1e-20 { self.z2 = 0.0; }
        y
    }
    fn lowpass(&mut self, fs: f32, fc: f32, q: f32) {
        let (c, s) = omega(fs, fc); let alpha = s / (2.0 * q.max(0.05)); let a0 = 1.0 + alpha;
        self.set((1.0 - c) * 0.5, 1.0 - c, (1.0 - c) * 0.5, a0, -2.0 * c, 1.0 - alpha);
    }
    fn highpass(&mut self, fs: f32, fc: f32, q: f32) {
        let (c, s) = omega(fs, fc); let alpha = s / (2.0 * q.max(0.05)); let a0 = 1.0 + alpha;
        self.set((1.0 + c) * 0.5, -(1.0 + c), (1.0 + c) * 0.5, a0, -2.0 * c, 1.0 - alpha);
    }
    fn peaking(&mut self, fs: f32, fc: f32, q: f32, db: f32) {
        let (c, s) = omega(fs, fc); let alpha = s / (2.0 * q.max(0.05)); let a = 10.0f32.powf(db / 40.0);
        let a0 = 1.0 + alpha / a;
        self.set(1.0 + alpha * a, -2.0 * c, 1.0 - alpha * a, a0, -2.0 * c, 1.0 - alpha / a);
    }
    fn low_shelf(&mut self, fs: f32, fc: f32, db: f32) {
        let (c, s) = omega(fs, fc); let a = 10.0f32.powf(db / 40.0);
        let alpha = s / 2.0 * 2.0f32.sqrt(); let beta = 2.0 * a.sqrt() * alpha;
        let a0 = (a + 1.0) + (a - 1.0) * c + beta;
        let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * c);
        let a2 = (a + 1.0) + (a - 1.0) * c - beta;
        self.set(a * ((a + 1.0) - (a - 1.0) * c + beta), 2.0 * a * ((a - 1.0) - (a + 1.0) * c), a * ((a + 1.0) - (a - 1.0) * c - beta), a0, a1, a2);
    }
    fn high_shelf(&mut self, fs: f32, fc: f32, db: f32) {
        let (c, s) = omega(fs, fc); let a = 10.0f32.powf(db / 40.0);
        let alpha = s / 2.0 * 2.0f32.sqrt(); let beta = 2.0 * a.sqrt() * alpha;
        let a0 = (a + 1.0) - (a - 1.0) * c + beta;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * c);
        let a2 = (a + 1.0) - (a - 1.0) * c - beta;
        self.set(a * ((a + 1.0) + (a - 1.0) * c + beta), -2.0 * a * ((a - 1.0) + (a + 1.0) * c), a * ((a + 1.0) + (a - 1.0) * c - beta), a0, a1, a2);
    }
}
fn omega(fs: f32, fc: f32) -> (f32, f32) {
    let fs = fs.max(8000.0); let fc = fc.clamp(10.0, fs * 0.45);
    let w0 = 2.0 * PI * fc / fs; (w0.cos(), w0.sin())
}

/// Re-express a 48 kHz calibrated IIR at another sample rate. Inverse bilinear
/// transform (poles and zeros in the analogue s plane), then bilinear transform
/// at the requested rate. Poles inside the unit circle stay inside, and a rate
/// of 48 kHz reproduces the measured coefficients exactly up to rounding.
fn resample_calibrated_biquad(x: [f64; 5], fs: u32) -> [f64; 5] {
    let rate = fs.max(8000) as f64;
    if rate == 48_000.0 { return x; }
    let t1 = 1.0 / 48_000.0;
    // H(z) with z^-1 = (1-y)/(1+y), y = s*T/2: numerator/denominator in y.
    let n = [x[0] + x[1] + x[2], 2.0 * (x[0] - x[2]) * t1, (x[0] - x[1] + x[2]) * t1 * t1 * 0.25];
    let d = [1.0 + x[3] + x[4], 2.0 * (1.0 - x[4]) * t1, (1.0 - x[3] + x[4]) * t1 * t1 * 0.25];
    let k = 2.0 * rate; // s = k*y at the new rate
    let c = [n[0], n[1] * k, n[2] * k * k];
    let e = [d[0], d[1] * k, d[2] * k * k];
    // y = (z-1)/(z+1), then read the coefficients in z^-1.
    let b = [c[0] + c[1] + c[2], 2.0 * (c[0] - c[2]), c[0] - c[1] + c[2]];
    let a = [e[0] + e[1] + e[2], 2.0 * (e[0] - e[2]), e[0] - e[1] + e[2]];
    [b[0] / a[0], b[1] / a[0], b[2] / a[0], a[1] / a[0], a[2] / a[0]]
}

fn calibrated_biquad(x: [f64; 5], fs: u32) -> Biquad {
    let x = resample_calibrated_biquad(x, fs);
    let mut b = Biquad::identity();
    b.set(x[0] as f32, x[1] as f32, x[2] as f32, 1.0, x[3] as f32, x[4] as f32);
    b
}

// ---------------------------------------------------------------------------
// 4x oversampling for the waveshaping stages.
// ---------------------------------------------------------------------------
const OS: usize = 4;
const OS_TAPS: usize = 49;

/// Streaming 4x oversampler. 49-tap Blackman-windowed sinc interpolation and
/// decimation filters give >70 dB stopband rejection; all state survives block
/// boundaries, so processing a buffer whole or in arbitrary chunks is equal.
struct OsChannel {
    up_coeff: [f32; OS_TAPS],
    down_coeff: [f32; OS_TAPS],
    up_hist: [f32; OS_TAPS],
    down_hist: [f32; OS_TAPS],
    phase: usize,
    high: Vec<f32>,
    low: Vec<f32>,
}
impl OsChannel {
    fn new() -> Self {
        let mut up_coeff = [0.0f32; OS_TAPS];
        let mut down_coeff = [0.0f32; OS_TAPS];
        let centre = (OS_TAPS - 1) as f32 * 0.5;
        for n in 0..OS_TAPS {
            let x = n as f32 - centre;
            let sinc = if x.abs() < 1e-6 { 1.0 } else { let xx = PI * x / OS as f32; xx.sin() / xx };
            let p = n as f32 / (OS_TAPS - 1) as f32;
            let window = 0.42 - 0.5 * (2.0 * PI * p).cos() + 0.08 * (4.0 * PI * p).cos();
            up_coeff[n] = sinc * window;
            down_coeff[n] = up_coeff[n] / OS as f32;
        }
        OsChannel { up_coeff, down_coeff, up_hist: [0.0; OS_TAPS], down_hist: [0.0; OS_TAPS], phase: 0, high: Vec::new(), low: Vec::new() }
    }
    fn process(&mut self, input: &mut [f32], mut shape: impl FnMut(f32) -> f32) {
        if input.is_empty() { return; }
        self.high.clear();
        self.high.reserve(input.len() * OS);
        for &x in input.iter() {
            let x = if x.is_finite() { x } else { 0.0 };
            for p in 0..OS {
                self.up_hist.copy_within(0..OS_TAPS - 1, 1);
                self.up_hist[0] = if p == 0 { x } else { 0.0 };
                let mut y = 0.0f32;
                for i in 0..OS_TAPS { y += self.up_coeff[i] * self.up_hist[i]; }
                self.high.push(y);
            }
        }
        for x in self.high.iter_mut() { *x = shape(*x); }
        self.low.clear();
        self.low.reserve(input.len());
        for &x in self.high.iter() {
            self.down_hist.copy_within(0..OS_TAPS - 1, 1);
            self.down_hist[0] = x;
            let mut y = 0.0f32;
            for i in 0..OS_TAPS { y += self.down_coeff[i] * self.down_hist[i]; }
            self.phase += 1;
            if self.phase >= OS { self.phase = 0; self.low.push(y); }
        }
        debug_assert_eq!(self.low.len(), input.len());
        input.copy_from_slice(&self.low);
    }
}

// ---------------------------------------------------------------------------
// Stomp boxes: several physical families instead of one generic tanh.
// ---------------------------------------------------------------------------
#[derive(Clone, Copy, Debug, PartialEq)]
enum DriveKind { Transparent, Screamer, Jordan, Blues, Distortion, Fuzz }

fn drive_kind(id: &str) -> DriveKind {
    if id.contains("OverdriveScreamer") { DriveKind::Screamer }
    else if id.contains("OverdriveJordan") { DriveKind::Jordan }
    else if id.contains("Blues") || id.contains("BOverdrive") { DriveKind::Blues }
    else if id.contains("Preamp") { DriveKind::Transparent }
    else if id.contains("Distortion") { DriveKind::Distortion }
    else if id.contains("Fuzz") { DriveKind::Fuzz }
    else { DriveKind::Blues }
}

struct DriveUnit {
    p: DriveParams,
    kind: DriveKind,
    pre_dc: [Biquad; 2],
    clip_hp: [Biquad; 2],
    clean_lp: [Biquad; 2],
    tone: [Biquad; 2],
    dc_out: [Biquad; 2],
    os: [OsChannel; 2],
}
impl DriveUnit {
    fn new(p: DriveParams, fs: u32, id: &str) -> Self {
        let fs = fs.max(8000) as f32;
        let kind = drive_kind(id);
        let tone_setting = p.tone;
        let mut out = DriveUnit { p, kind, pre_dc: [Biquad::default(); 2], clip_hp: [Biquad::default(); 2], clean_lp: [Biquad::default(); 2], tone: [Biquad::default(); 2], dc_out: [Biquad::default(); 2], os: [OsChannel::new(), OsChannel::new()] };
        let (highpass, clean_cut, tone_lo, tone_hi): (f32, f32, f32, f32) = match kind {
            DriveKind::Transparent => (40.0, 40.0, 2800.0, 11000.0),
            DriveKind::Screamer => (240.0, 240.0, 1300.0, 7200.0),
            DriveKind::Jordan => (135.0, 135.0, 950.0, 6200.0),
            DriveKind::Blues => (125.0, 125.0, 1500.0, 8800.0),
            DriveKind::Distortion => (115.0, 115.0, 1000.0, 7200.0),
            DriveKind::Fuzz => (95.0, 95.0, 800.0, 5200.0),
        };
        let tone_fc: f32 = tone_lo * (tone_hi / tone_lo).powf(clamp01(tone_setting));
        for ch in 0..2 {
            out.pre_dc[ch].highpass(fs, 24.0, 0.707);
            out.clip_hp[ch].highpass(fs, highpass, 0.72);
            out.clean_lp[ch].lowpass(fs, clean_cut, 0.72);
            // Two-pole low-pass gives the tone pot a musical, steep roll-off.
            out.tone[ch].lowpass(fs, tone_fc, 0.62);
            out.dc_out[ch].highpass(fs, 26.0, 0.707);
        }
        out
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let d = clamp01(self.p.drive);
        let tone = clamp01(self.p.tone);
        let level = level_gain(self.p.level);
        // (pre-gain, bias, base output scale, low-frequency parallel amount, tone-dependent trim)
        let (gain, bias, scale, low_blend, tone_loss): (f32, f32, f32, f32, f32) = match self.kind {
            DriveKind::Transparent => (1.0 + d * 4.5, 0.04, 0.15, 0.32, 1.0),
            DriveKind::Screamer => (1.0 + d * d * 11.0, 0.16, 0.16, 0.24, 0.95 + 0.10 * tone),
            // Boss Tone style: lower bass cut, wider asymmetry and a more ragged attack than a TS.
            DriveKind::Jordan => (1.2 + d * d * 16.0, 0.29, 0.112, 0.08, 0.94 + 0.08 * tone),
            DriveKind::Blues => (1.0 + d * d * 8.5, 0.22, 0.12, 0.24, 0.98 + 0.08 * tone),
            DriveKind::Distortion => (1.8 + d * d * 22.0, 0.11, 0.085, 0.04, 0.94 + 0.10 * tone),
            DriveKind::Fuzz => (2.5 + d * d * 30.0, 0.26, 0.075, 0.02, 0.94 + 0.08 * tone),
        };
        let bias_t = bias.tanh();
        let n = l.len().min(r.len());
        for ch in 0..2 {
            let buf = if ch == 0 { &mut l[..n] } else { &mut r[..n] };
            let mut low_buf = vec![0.0f32; n];
            let mut clip_buf = vec![0.0f32; n];
            for (i, &x) in buf.iter().enumerate() {
                let x = self.pre_dc[ch].process(if x.is_finite() { x } else { 0.0 });
                low_buf[i] = self.clean_lp[ch].process(x);
                clip_buf[i] = self.clip_hp[ch].process(x);
            }
            // The parallel clean low end stays outside the clipper; only the band-limited
            // mid/high signal enters the oversampled nonlinear stage.
            self.os[ch].process(&mut clip_buf, |x| (x * gain + bias).tanh() - bias_t);
            for i in 0..n {
                let mut v = self.tone[ch].process(clip_buf[i]);
                v = self.dc_out[ch].process(v);
                let mixed = v * scale * tone_loss + low_buf[i] * low_blend;
                buf[i] = soft_limit_sample(mixed * level);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Amplifiers + cabinets.
// ---------------------------------------------------------------------------
#[derive(Clone, Copy, Debug, PartialEq)]
enum CabKind { Top30, AmericanClean, Tweed, BritishVintage, BritishStack, Rectifier, Modern, Classic, Aural, LightBritish, LightBass }
#[derive(Clone, Copy)]
struct AmpVoicing {
    input_trim: f32,
    drive_db: f32,
    gain2: f32,
    bias: f32,
    bass_scale: f32,
    mid_scale: f32,
    treble_scale: f32,
    presence_scale: f32,
    output_scale: f32,
    cab: CabKind,
}
fn amp_voicing(id: &str, channel: usize) -> AmpVoicing {
    let cab = if id.starts_with("A01") { CabKind::Top30 }
    else if id.starts_with("A02") { CabKind::AmericanClean }
    else if id.starts_with("A03") { CabKind::Tweed }
    else if id.starts_with("A04") { CabKind::BritishVintage }
    else if id.starts_with("A05") { CabKind::BritishVintage }
    else if id.starts_with("A06") { CabKind::BritishStack }
    else if id.starts_with("A07") { CabKind::Rectifier }
    else if id.starts_with("A08") { CabKind::Modern }
    else if id.starts_with("A09") { CabKind::Aural }
    else if id.starts_with("A10") { CabKind::Classic }
    else if id.starts_with("A11") { CabKind::Aural }
    else if id.starts_with("A14") { CabKind::LightBritish }
    else { CabKind::LightBass };
    let base = match cab {
        CabKind::Top30 => AmpVoicing { input_trim: 0.60, drive_db: 18.0, gain2: 0.55, bias: 0.10, bass_scale: 0.78, mid_scale: 0.90, treble_scale: 1.05, presence_scale: 1.0, output_scale: 0.29, cab },
        CabKind::AmericanClean => AmpVoicing { input_trim: 0.62, drive_db: 17.0, gain2: 0.30, bias: 0.08, bass_scale: 0.90, mid_scale: 0.90, treble_scale: 1.00, presence_scale: 1.0, output_scale: 0.34, cab },
        CabKind::Tweed => AmpVoicing { input_trim: 0.58, drive_db: 19.0, gain2: 0.72, bias: 0.15, bass_scale: 0.85, mid_scale: 1.00, treble_scale: 0.95, presence_scale: 1.0, output_scale: 0.28, cab },
        CabKind::BritishVintage => AmpVoicing { input_trim: 0.50, drive_db: 19.0, gain2: 0.95, bias: 0.13, bass_scale: 0.82, mid_scale: 1.05, treble_scale: 0.80, presence_scale: 1.0, output_scale: 0.36, cab },
        CabKind::BritishStack => AmpVoicing { input_trim: 0.68, drive_db: 23.0, gain2: 1.15, bias: 0.16, bass_scale: 0.82, mid_scale: 0.95, treble_scale: 0.85, presence_scale: 1.0, output_scale: 0.245, cab },
        CabKind::Rectifier => AmpVoicing { input_trim: 0.70, drive_db: 23.0, gain2: 1.18, bias: 0.18, bass_scale: 0.95, mid_scale: 0.88, treble_scale: 0.86, presence_scale: 1.0, output_scale: 0.23, cab },
        CabKind::Modern => AmpVoicing { input_trim: 0.72, drive_db: 23.0, gain2: 1.12, bias: 0.15, bass_scale: 0.88, mid_scale: 0.92, treble_scale: 0.85, presence_scale: 1.0, output_scale: 0.23, cab },
        CabKind::Classic => AmpVoicing { input_trim: 0.62, drive_db: 15.0, gain2: 0.45, bias: 0.11, bass_scale: 1.05, mid_scale: 0.95, treble_scale: 0.78, presence_scale: 1.0, output_scale: 0.32, cab },
        CabKind::Aural => AmpVoicing { input_trim: 0.62, drive_db: 19.0, gain2: 0.80, bias: 0.12, bass_scale: 0.86, mid_scale: 0.92, treble_scale: 0.95, presence_scale: 1.0, output_scale: 0.28, cab },
        CabKind::LightBritish => AmpVoicing { input_trim: 0.56, drive_db: 16.0, gain2: 0.65, bias: 0.10, bass_scale: 0.83, mid_scale: 1.00, treble_scale: 0.95, presence_scale: 1.0, output_scale: 0.32, cab },
        CabKind::LightBass => AmpVoicing { input_trim: 0.62, drive_db: 14.0, gain2: 0.42, bias: 0.10, bass_scale: 1.05, mid_scale: 0.94, treble_scale: 0.80, presence_scale: 1.0, output_scale: 0.35, cab },
    };
    amp_channel_voicing(id, channel, base)
}

/// Per-channel profiles are calibrated separately from the legacy five-knob
/// approximations.  Kept as an explicit seam: a channel switch selects a
/// different preamp transfer profile, not merely a renamed or scaled knob.
fn amp_channel_voicing(id: &str, channel: usize, base: AmpVoicing) -> AmpVoicing {
    // Measured against fresh native processes at 48 kHz (see
    // native-oracle/experiments/channel-switch/report.md).  These are distinct
    // preamp operating points fitted to the observable native channel
    // behaviour; they are not copied vendor coefficients.
    let tune = |input_trim: f32, drive_db: f32, gain2: f32, output_scale: f32| AmpVoicing {
        input_trim, drive_db, gain2, output_scale, bias: 0.0, ..base
    };
    match (id, channel) {
        ("A04_ComboEddie", 0) => tune(0.019, 48.7, 0.20, 4.80),
        ("A04_ComboEddie", 1) => tune(3.00, 5.0, 4.00, 0.75),
        ("A06_StackBritishStack", 0) => tune(0.072, 34.4, 0.25, 2.50),
        ("A06_StackBritishStack", 1) => tune(0.68, 19.1, 0.45, 1.40),
        ("A07_StackRecti", 0) => tune(0.069, 43.0, 0.15, 1.90),
        ("A07_StackRecti", 1) => tune(1.50, 15.0, 1.20, 0.60),
        ("A08_StackModern", 0) => tune(0.290, 20.0, 0.20, 2.30),
        ("A08_StackModern", 1) => tune(0.206, 37.2, 0.50, 1.80),
        ("A08_StackModern", 2) => tune(1.55, 24.0, 2.50, 0.52),
        ("A09_StackOverloud", 0) => tune(2.09, 2.0, 3.00, 1.05),
        ("A09_StackOverloud", 1) => tune(1.55, 16.0, 4.00, 0.45),
        ("A14_LightBritishLight", 0) => tune(0.262, 46.2, 0.05, 0.0385),
        ("A14_LightBritishLight", 1) => tune(2.370, 6.2, 1.00, 0.060),
        _ => base,
    }
}

fn configure_cab(f: &mut [Biquad; 8], fs: f32, cab: CabKind) {
    // high-pass, low resonance, low-mid body, presence, bite, LP1, LP2, air
    let (hp, low_f, low_db, body_f, body_db, pres_f, pres_db, bite_f, bite_db, lp1, lp2) = match cab {
        CabKind::Top30 => (72.0, 118.0, 1.8, 380.0, -1.6, 1900.0, 2.0, 3100.0, 2.2, 5200.0, 8200.0),
        CabKind::AmericanClean => (62.0, 120.0, 1.4, 420.0, -1.0, 2200.0, 1.8, 3200.0, 2.0, 5600.0, 9000.0),
        CabKind::Tweed => (68.0, 105.0, 2.1, 350.0, -1.1, 1900.0, 1.5, 2900.0, 1.0, 4700.0, 7600.0),
        CabKind::BritishVintage => (72.0, 104.0, 2.3, 340.0, -2.0, 1800.0, 1.6, 2800.0, 1.8, 4850.0, 7800.0),
        CabKind::BritishStack => (74.0, 108.0, 2.5, 360.0, -1.6, 2000.0, 2.1, 3150.0, 2.3, 5400.0, 8600.0),
        CabKind::Rectifier => (76.0, 96.0, 3.0, 480.0, -2.5, 2300.0, 2.0, 3300.0, 1.5, 4600.0, 7200.0),
        CabKind::Modern => (74.0, 100.0, 2.7, 430.0, -2.0, 2200.0, 1.8, 3200.0, 1.9, 5000.0, 8000.0),
        CabKind::Classic => (42.0, 88.0, 2.9, 310.0, -0.8, 1600.0, 1.2, 2600.0, 1.1, 3900.0, 6800.0),
        CabKind::Aural => (68.0, 110.0, 1.8, 390.0, -1.1, 2200.0, 1.7, 3200.0, 1.7, 5300.0, 8400.0),
        CabKind::LightBritish => (78.0, 112.0, 1.5, 370.0, -1.2, 2100.0, 1.8, 3050.0, 1.6, 5200.0, 8400.0),
        CabKind::LightBass => (42.0, 90.0, 2.1, 300.0, -1.0, 1300.0, 1.0, 2300.0, 0.8, 3600.0, 6200.0),
    };
    f[0].highpass(fs, hp, 0.78);
    f[1].peaking(fs, low_f, 1.1, low_db);
    f[2].peaking(fs, body_f, 0.9, body_db);
    f[3].peaking(fs, pres_f, 1.0, pres_db);
    f[4].peaking(fs, bite_f, 1.15, bite_db);
    f[5].lowpass(fs, lp1, 0.58);
    f[6].lowpass(fs, lp2, 0.707);
    // Gentle high-passed air slope helps the speaker sound miked rather than fizzy.
    f[7].high_shelf(fs, 6500.0, -2.0);
}

struct AmpUnit {
    input_gain: f32,
    gain2: f32,
    bias: f32,
    output_gain: f32,
    hp: [Biquad; 2],
    eq: [[Biquad; 3]; 2],
    presence: [Biquad; 2],
    cab: [[Biquad; 8]; 2],
    os: [OsChannel; 2],
}
impl AmpUnit {
    fn new(p: AmpParams, fs: u32, id: &str) -> Self {
        let fs_f = fs.max(8000) as f32;
        let channel = crate::rse_catalog::channel_index(id, p.channel);
        let v = amp_voicing(id, channel);
        let d = clamp01(p.drive);
        let input_gain = v.input_trim * db_to_lin(d * v.drive_db);
        let gain2 = 1.0 + d * v.gain2 * 1.05;
        let output_gain = v.output_scale * level_gain(p.level);
        let mut hp = [Biquad::default(); 2];
        let mut eq = [[Biquad::identity(); 3]; 2];
        let mut presence = [Biquad::identity(); 2];
        let mut cab = [[Biquad::identity(); 8]; 2];
        for ch in 0..2 {
            hp[ch].highpass(fs_f, 62.0, 0.707);
            eq[ch][0].low_shelf(fs_f, 120.0, (clamp01(p.bass) - 0.5) * 20.0 * v.bass_scale);
            eq[ch][1].peaking(fs_f, 820.0, 0.75, (clamp01(p.mid) - 0.5) * 20.0 * v.mid_scale);
            eq[ch][2].high_shelf(fs_f, 3100.0, (clamp01(p.treble) - 0.5) * 20.0 * v.treble_scale);
            presence[ch].peaking(fs_f, 1800.0, 0.80, (clamp01(p.presence) - 0.5) * 18.0 * v.presence_scale);
            configure_cab(&mut cab[ch], fs_f, v.cab);
        }
        AmpUnit { input_gain, gain2, bias: v.bias, output_gain, hp, eq, presence, cab, os: [OsChannel::new(), OsChannel::new()] }
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let n = l.len().min(r.len());
        let g1 = self.input_gain; let g2 = self.gain2; let b = self.bias; let bt = b.tanh();
        let b2 = b * 0.45; let b2t = b2.tanh();
        for ch in 0..2 {
            let buf = if ch == 0 { &mut l[..n] } else { &mut r[..n] };
            // High-pass before the nonlinear stage keeps pick thump from flubbing.
            for x in buf.iter_mut() { *x = self.hp[ch].process(if x.is_finite() { *x } else { 0.0 }); }
            self.os[ch].process(&mut buf[..n], |x| {
                let a = (x * g1 + b).tanh() - bt;
                (a * g2 + b2).tanh() - b2t
            });
            for x in buf.iter_mut() {
                let mut v = *x;
                v = self.eq[ch][0].process(v);
                v = self.eq[ch][1].process(v);
                v = self.eq[ch][2].process(v);
                v = self.presence[ch].process(v);
                for filter in self.cab[ch].iter_mut() { v = filter.process(v); }
                *x = soft_limit_sample(v * self.output_gain);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Equalisation, dynamics, time/modulation effects.
// ---------------------------------------------------------------------------
// Native AMOverloud steady-state EQ calibration (48 kHz).
// Source: eq-measurer measured/eq/fit_biquad_E30.csv and fit_biquad_E31.csv
// (7 bands x 21 normalization nodes each). The authoritative fits come from
// 2 s pre-warmed coherent steady-state tones, not from initial impulse transients.
// Coefficients are fitted data; native steady Level is the scalar 30*v - 15 dB.
const E30_EQ_BIQUADS: [[[f64; 5]; 21]; 7] = [
    [
        [0.951641311339, -1.89862037945, 0.947127605529, -1.9604730808, 0.960621623168],
        [0.954731343672, -1.90065824294, 0.946075018948, -1.95855867165, 0.958706792432],
        [0.957931398861, -1.90295668675, 0.945172988636, -1.95676418422, 0.95691188302],
        [0.961265627424, -1.90555941048, 0.944441124893, -1.95510218143, 0.955249584638],
        [0.964766502073, -1.90852514544, 0.943905627936, -1.9535901902, 0.953737234308],
        [0.96848010885, -1.9119362722, 0.943602964797, -1.95225154904, 0.952398285584],
        [0.972476188475, -1.91591734081, 0.94358766067, -1.95112139054, 0.951267898454],
        [0.976869402255, -1.9206713777, 0.943948303906, -1.95025638554, 0.950402653173],
        [0.981877865216, -1.92657978451, 0.94484813972, -1.94975871191, 0.949904934528],
        [0.988041879017, -1.93457664149, 0.946680884528, -1.94987143603, 0.950017672134],
        [0.999999999529, -1.99559107029, 0.99568347627, -1.99559107082, 0.995683475718],
        [1.01210295746, -1.97347023714, 0.961515338683, -1.9579902057, 0.958138147379],
        [1.01845657836, -1.98574527983, 0.9674375754, -1.96213862221, 0.962287439372],
        [1.02367819038, -1.99643499622, 0.972906532402, -1.96614962902, 0.966299355395],
        [1.02830278856, -2.00634338733, 0.978191234123, -1.97014298858, 0.970293620245],
        [1.03254568853, -2.01578898793, 0.983394869224, -1.97416180944, 0.97431326539],
        [1.03652025156, -2.02493576173, 0.988567927239, -1.97822490238, 0.978377316294],
        [1.04029512171, -2.03388353865, 0.993741598445, -1.9823443561, 0.982497654983],
        [1.04391598781, -2.04269738951, 0.998935657501, -1.98652716363, 0.986681299007],
        [1.0474151368, -2.05142378793, 1.00416398287, -1.99077808964, 0.990933240905],
        [1.05081605907, -2.06009685046, 1.00943682983, -1.9951009556, 0.995257057469],
    ],
    [
        [0.881612480459, -1.74701961037, 0.866494976124, -1.86803717602, 0.869124966471],
        [0.889626143048, -1.74941737904, 0.86087157404, -1.86224324769, 0.863323529587],
        [0.897816652373, -1.75240154825, 0.855658259578, -1.85685487445, 0.857928303571],
        [0.906243919714, -1.75606203807, 0.85088523098, -1.85190093091, 0.852968052351],
        [0.914987740374, -1.76052244193, 0.846596027232, -1.84742326808, 0.848484597681],
        [0.924160775126, -1.76595865423, 0.842854147187, -1.8434827153, 0.844538995048],
        [0.933931530033, -1.77263739693, 0.839757839299, -1.84017362024, 0.841225600431],
        [0.944577041321, -1.78099674558, 0.837468413282, -1.83765094351, 0.838699661858],
        [0.956622539729, -1.79186400711, 0.836288335503, -1.83620508351, 0.837251963502],
        [0.971370099768, -1.80726423235, 0.836941436871, -1.83653010783, 0.837577479692],
        [0.999999999529, -1.99559107029, 0.99568347627, -1.99559107082, 0.995683475718],
        [1.02947365803, -1.89065994584, 0.862264335136, -1.86053146533, 0.861609584546],
        [1.04534436014, -1.91946716897, 0.87521706205, -1.87311536076, 0.874209680469],
        [1.05867492474, -1.94547522738, 0.887910525746, -1.88549675132, 0.88660704289],
        [1.07074225539, -1.97035195283, 0.900736027539, -1.89803815094, 0.899164487882],
        [1.08206284089, -1.99476425287, 0.913844374288, -1.91087845962, 0.912021309574],
        [1.09291076178, -2.01906901625, 0.927318086749, -1.92409414709, 0.925254047547],
        [1.10345578524, -2.0434909265, 0.941212622085, -1.93773690425, 0.938914271138],
        [1.11381316448, -2.0681893844, 0.955571826974, -1.95184778849, 0.953043455828],
        [1.12406766156, -2.09328747847, 0.970434201795, -1.96646358269, 0.967677967267],
        [1.13428520636, -2.11888691762, 0.985835648959, -1.98161863118, 0.982852507511],
    ],
    [
        [0.908951759373, -1.79943110074, 0.892869670836, -1.85808909895, 0.860479369012],
        [0.914980412398, -1.79691024953, 0.884307530556, -1.85168416996, 0.854061867408],
        [0.921173274072, -1.79492516446, 0.876117782791, -1.84570950896, 0.848075345781],
        [0.927575999124, -1.79354173503, 0.868320782869, -1.84020096839, 0.84255602168],
        [0.934249631822, -1.79284926966, 0.860944790645, -1.83520898412, 0.837554262194],
        [0.941280720377, -1.79297587075, 0.854031660499, -1.8308058679, 0.833142380552],
        [0.948799314839, -1.79411445627, 0.847644388239, -1.82710060692, 0.829429801987],
        [0.957019323776, -1.79658128929, 0.841885617643, -1.82427158426, 0.826595303501],
        [0.966347277101, -1.8009676845, 0.8369409061, -1.82264850858, 0.824969016545],
        [0.977790594461, -1.80870515893, 0.833235725516, -1.82301349028, 0.825334774728],
        [0.999999999529, -1.99559107029, 0.99568347627, -1.99559107082, 0.995683475718],
        [1.02271390044, -1.86442137468, 0.844081411737, -1.84978795019, 0.852161835857],
        [1.03482472233, -1.88612175432, 0.853698350334, -1.86368598092, 0.866087185899],
        [1.04491090646, -1.90620150812, 0.863718577851, -1.87726751068, 0.879695609588],
        [1.05396366796, -1.92569783374, 0.874189093733, -1.89093162275, 0.893386614207],
        [1.06238234011, -1.94501576174, 0.885115712142, -1.90482578563, 0.907308078712],
        [1.07037770394, -1.96436679624, 0.896499394579, -1.91902590942, 0.921536155167],
        [1.07807874107, -1.98388157686, 0.90834180895, -1.93357932143, 0.936118238341],
        [1.08557212502, -2.00365088501, 0.920647006644, -1.94852076209, 0.951089127655],
        [1.0929195929, -2.02374193014, 0.933420922294, -1.96387836289, 0.966477006672],
        [1.10016835041, -2.04421088843, 0.946672176211, -1.97967717859, 0.982306936606],
    ],
    [
        [0.86579072264, -1.69454620577, 0.837832440287, -1.7498962662, 0.758973226425],
        [0.874989804888, -1.68796321655, 0.821979977352, -1.73951956025, 0.748526012168],
        [0.884364841589, -1.68219633949, 0.806772678794, -1.72988612823, 0.738827254731],
        [0.893984252028, -1.67732150838, 0.792218356923, -1.72104413906, 0.729925247023],
        [0.903939305947, -1.67344672736, 0.778334342145, -1.71306366087, 0.721890647298],
        [0.914357598748, -1.67072980873, 0.76515156921, -1.70605008845, 0.714829514498],
        [0.925430174089, -1.66941314909, 0.752722345789, -1.70016688186, 0.70890632005],
        [0.937470313717, -1.66989782439, 0.741136550148, -1.69568612925, 0.704395118516],
        [0.951071501149, -1.67294086582, 0.73056094934, -1.69311977245, 0.701811366509],
        [0.967704650917, -1.68037750751, 0.721368338901, -1.69369664267, 0.70239213308],
        [0.999999999529, -1.99559107029, 0.99568347627, -1.99559107082, 0.995683475718],
        [1.0333731145, -1.75022083106, 0.7258333624, -1.73645716639, 0.745442821298],
        [1.05144571914, -1.78022364517, 0.737916657794, -1.75900654377, 0.768145283065],
        [1.06670045792, -1.80878930103, 0.751378684912, -1.78128092403, 0.790570773052],
        [1.08057856066, -1.83716395098, 0.766029020843, -1.8039321029, 0.813375680219],
        [1.0936640536, -1.86584572536, 0.781783314503, -1.82721714353, 0.836818791916],
        [1.10626900159, -1.89510929113, 0.798605253028, -1.85128223734, 0.861047205883],
        [1.11858798361, -1.92513922609, 0.816485605177, -1.8762316932, 0.886165938579],
        [1.13075507395, -1.95607758714, 0.835432707716, -1.90215206967, 0.912262268674],
        [1.14287043468, -1.98804559282, 0.855468278621, -1.92912340854, 0.939416653075],
        [1.15501357754, -2.0211539572, 0.876624418144, -1.95722390361, 0.96770788581],
    ],
    [
        [0.744396143734, -1.40073642062, 0.685414895269, -1.4569515813, 0.486026237074],
        [0.763575127037, -1.38680346776, 0.651876312709, -1.43880065429, 0.467448604034],
        [0.782711321985, -1.37438650452, 0.619932390726, -1.42217512011, 0.450432278234],
        [0.801955517799, -1.36354609396, 0.589493437696, -1.40710218005, 0.435005170098],
        [0.821497197895, -1.35439081296, 0.560480335197, -1.3936490501, 0.421235809688],
        [0.84158992554, -1.34710305842, 0.532824725445, -1.38194232054, 0.409253955337],
        [0.862601398523, -1.34198682351, 0.506468205352, -1.37220505801, 0.399287821156],
        [0.885122771975, -1.33957424882, 0.481361121682, -1.36483934342, 0.391748943947],
        [0.91026061214, -1.34090342004, 0.457453762967, -1.36063982823, 0.387450829421],
        [0.94074511334, -1.34855039237, 0.434638386258, -1.36158234327, 0.388415555541],
        [0.999999999529, -1.99559107029, 0.99568347627, -1.99559107082, 0.995683475718],
        [1.06298720888, -1.44734499338, 0.41288083785, -1.43349215618, 0.462015196457],
        [1.09858655917, -1.49478071188, 0.425648248012, -1.47309856822, 0.50255256033],
        [1.12978674264, -1.54197748884, 0.442592814457, -1.51343328065, 0.543835422359],
        [1.1592840052, -1.59077554154, 0.462888056841, -1.55574397065, 0.587140566098],
        [1.18822718781, -1.64206150508, 0.486286690482, -1.60066451788, 0.633116783511],
        [1.2172895725, -1.69647465332, 0.512766014885, -1.64868592352, 0.682266927594],
        [1.2469519496, -1.75458886051, 0.542430504826, -1.7002763856, 0.735069989299],
        [1.27761019801, -1.81698550368, 0.575476990596, -1.75593031097, 0.792032004453],
        [1.30962886409, -1.88429477052, 0.612184155649, -1.81619776231, 0.853715960713],
        [1.34337068616, -1.95722627284, 0.652913431492, -1.88170838581, 0.920766295538],
    ],
    [
        [0.647857541104, -1.1013279743, 0.561348371145, -1.14721556036, 0.255093534681],
        [0.676075334725, -1.08456142337, 0.514195314432, -1.12677211691, 0.232481307054],
        [0.70378911099, -1.06964416668, 0.469598733982, -1.10824341867, 0.211987045931],
        [0.731246885684, -1.05658407364, 0.427315800168, -1.09160525578, 0.19358389507],
        [0.758741673917, -1.04544371583, 0.387118720041, -1.07688206257, 0.177298782563],
        [0.786646484193, -1.03636426447, 0.348785467525, -1.06416624886, 0.16323404095],
        [0.81548195863, -1.02961271778, 0.312083702221, -1.05365734786, 0.151610246678],
        [0.846064209563, -1.02568869449, 0.276738330657, -1.04574803827, 0.142861929708],
        [0.879898724953, -1.02560379988, 0.242342325477, -1.04125418848, 0.137891458346],
        [0.920675039607, -1.03192505956, 0.207994213467, -1.04226192889, 0.139006111284],
        [0.999999999529, -1.99559107029, 0.99568347627, -1.99559107082, 0.995683475718],
        [1.08615959431, -1.1320629902, 0.150982650436, -1.12083561414, 0.225914772331],
        [1.13649440922, -1.1833798099, 0.156712707953, -1.16559317647, 0.27542058032],
        [1.18194330546, -1.23601497118, 0.168854602877, -1.21230602899, 0.327088912476],
        [1.22626877613, -1.29206717304, 0.185914823765, -1.26258206524, 0.382698482826],
        [1.27121902412, -1.35278844447, 0.207506122035, -1.31744599123, 0.443382667555],
        [1.31797159611, -1.41930018182, 0.233674782791, -1.37786530266, 0.510211547403],
        [1.3675271395, -1.49279997459, 0.264731220031, -1.44490753011, 0.584365930468],
        [1.42088021172, -1.57468114358, 0.301208201362, -1.51983629442, 0.667243518348],
        [1.47912504001, -1.6666368082, 0.343868833724, -1.60420201933, 0.760559126322],
        [1.54354933135, -1.77078378234, 0.393749403997, -1.69995390389, 0.866468837661],
    ],
    [
        [0.255929978513, -0.410682625956, 0.154757998702, -1.8987832933, 0.898788645962],
        [0.330532938292, -0.564085022617, 0.233558036987, -1.90297806035, 0.902984014358],
        [0.399716767042, -0.706100625148, 0.306389943396, -1.90662794478, 0.906634031348],
        [0.464710029848, -0.839242683658, 0.374538937641, -1.9097853241, 0.909791609174],
        [0.526662707569, -0.965835243978, 0.439181497817, -1.91246132438, 0.912470286959],
        [0.586750805802, -1.08828277616, 0.501540342499, -1.91474053721, 0.914748910471],
        [0.646331846424, -1.20926916595, 0.56294637879, -1.91656701996, 0.916576080338],
        [0.707248029482, -1.33244459812, 0.625206366271, -1.9179135259, 0.917923324573],
        [0.772600468634, -1.46389556769, 0.691305642683, -1.91866508913, 0.918675633814],
        [0.849657658015, -1.61781135928, 0.768166041365, -1.91847320826, 0.918485549444],
        [0.999999999529, -1.99559107029, 0.99568347627, -1.99559107082, 0.995683475718],
        [1.17694460703, -2.25784159726, 1.08091924139, -1.90399342927, 0.904015681744],
        [1.29433000916, -2.48328993451, 1.18898134708, -1.8946899425, 0.894711365563],
        [1.41393101134, -2.71169012428, 1.29778176725, -1.88390901207, 0.883931667835],
        [1.54719304828, -2.96514863134, 1.417982149, -1.87087522587, 0.870901793576],
        [1.70430111401, -3.26319025761, 1.55891228494, -1.85470034613, 0.854723489555],
        [1.89874863073, -3.63121238213, 1.73248696802, -1.83384075484, 0.833863973789],
        [2.1518795303, -4.10936654711, 1.9575240946, -1.80582772573, 0.805864806671],
        [2.50177098274, -4.76970284455, 2.26796980922, -1.76640496689, 0.766442918023],
        [3.02541659209, -5.75706175635, 2.73168638983, -1.70651337854, 0.706554609104],
        [3.90731929435, -7.41864980122, 3.51140227944, -1.60453908659, 0.60461086664],
    ],
];
const E31_EQ_BIQUADS: [[[f64; 5]; 21]; 7] = [
    [
        [0.956897796626, -1.91067787979, 0.953826453221, -1.97292171141, 0.972968072079],
        [0.959639546315, -1.91331202737, 0.953718794078, -1.97159655022, 0.971642804808],
        [0.962481968732, -1.91617447203, 0.953738756017, -1.9703542705, 0.970400464814],
        [0.965446414305, -1.91930432078, 0.953904042665, -1.96920317912, 0.969249196153],
        [0.968561770074, -1.92275543232, 0.954239680551, -1.96815533913, 0.968201353937],
        [0.971869404709, -1.92660346484, 0.954780021676, -1.96722689924, 0.967272804519],
        [0.975431322564, -1.93096352934, 0.955578042014, -1.96644307909, 0.96648897359],
        [0.979349975487, -1.93602233292, 0.956718069203, -1.96584288647, 0.965888714407],
        [0.983820081674, -1.94213320733, 0.95835881988, -1.96549860036, 0.965544345446],
        [0.989323665426, -1.95015838242, 0.960880576291, -1.96557610513, 0.965621907364],
        [0.999999998877, -1.99712846155, 0.997206909139, -1.99712846231, 0.99720690866],
        [1.01079154268, -1.98678867981, 0.976043336433, -1.97120466333, 0.97125081338],
        [1.01644599657, -1.99782308914, 0.981423511572, -1.9740733659, 0.974119848489],
        [1.02108537987, -2.00729363139, 0.98625504166, -1.97684424252, 0.976890973294],
        [1.02518749926, -2.01597301028, 0.990832543231, -1.97959985924, 0.979646831025],
        [1.02894484847, -2.02416811575, 0.995270523762, -1.98236893566, 0.982416197014],
        [1.03245866802, -2.03203887123, 0.999627592322, -1.98516529074, 0.985212738345],
        [1.03579033565, -2.03968154873, 1.00393902195, -1.9879969154, 0.988044664606],
        [1.03898048676, -2.0471597269, 1.0082272827, -1.99086814044, 0.99091606537],
        [1.04205788065, -2.05451762398, 1.01250792172, -1.99378179921, 0.99383002665],
        [1.04504370431, -2.0617888426, 1.01679377518, -1.99674146961, 0.99678998692],
    ],
    [
        [0.940309466555, -1.8729049908, 0.932844133291, -1.93392154743, 0.934170151655],
        [0.944160278937, -1.87368177076, 0.929769206654, -1.93076192816, 0.931009756418],
        [0.948139603181, -1.8747917338, 0.92689907068, -1.92780423682, 0.928051172094],
        [0.95227712714, -1.87628523271, 0.924254388131, -1.92506829982, 0.92531457609],
        [0.956612886756, -1.87823044737, 0.921863125794, -1.92258154947, 0.922827051216],
        [0.961203813512, -1.88072410166, 0.919765258506, -1.92038217567, 0.920627081226],
        [0.96613543959, -1.88391043174, 0.91801941007, -1.91852727009, 0.918771678404],
        [0.971549213174, -1.888025735, 0.916720572803, -1.91710864446, 0.917352620684],
        [0.977713402087, -1.89351156875, 0.916041923086, -1.91629318661, 0.916537057104],
        [0.985293270706, -1.90144351159, 0.916394019296, -1.91647700637, 0.916720773594],
        [0.999999998877, -1.99712846155, 0.997206909139, -1.99712846231, 0.99720690866],
        [1.01492619595, -1.94508094718, 0.930402293925, -1.92982312538, 0.930070715083],
        [1.02279459958, -1.95997317501, 0.937428072637, -1.93667219212, 0.936921676812],
        [1.02928399506, -1.97324786458, 0.944215204048, -1.94331336618, 0.943564628253],
        [1.0350515868, -1.9857740657, 0.950975575115, -1.94994392803, 0.950196959576],
        [1.04036212224, -1.99789233049, 0.957785096522, -1.95663364434, 0.956888523556],
        [1.04535496613, -2.00977968355, 0.964681517956, -1.96341716832, 0.963673895884],
        [1.05011451185, -2.02154187938, 0.971685883789, -1.97031396624, 0.970572597422],
        [1.05469702929, -2.03324898635, 0.978812496149, -1.97733687001, 0.977597402183],
        [1.05914223578, -2.0449512622, 0.986071417365, -1.98449511118, 0.984757553122],
        [1.06347966359, -2.05668607773, 0.993470761294, -1.99179617158, 0.99206057779],
    ],
    [
        [0.920792873409, -1.82599502721, 0.907632585461, -1.88551909505, 0.887949520519],
        [0.925986704347, -1.82468907064, 0.901121713389, -1.88030998059, 0.882729266136],
        [0.931333893541, -1.82384185594, 0.894916813295, -1.87544422868, 0.877853132898],
        [0.936874029829, -1.82351370642, 0.889038925295, -1.8709528094, 0.873351994999],
        [0.942660151964, -1.8237869755, 0.883517307777, -1.86687780367, 0.869268278376],
        [0.94876766127, -1.82477877733, 0.878393903728, -1.86327980212, 0.865662581169],
        [0.955309745138, -1.82666494796, 0.873731545997, -1.86024967318, 0.862625886008],
        [0.962473154201, -1.8297329371, 0.869631116593, -1.85793440039, 0.860305665396],
        [0.970612345678, -1.83452071666, 0.866276818569, -1.85660543929, 0.85897387416],
        [0.980606136012, -1.84233011103, 0.864093020316, -1.85690464803, 0.859273620471],
        [0.999999998877, -1.99712846155, 0.997206909139, -1.99712846231, 0.99720690866],
        [1.01977743035, -1.89362873117, 0.876267304716, -1.87876593675, 0.881182049593],
        [1.03027749186, -1.91281815801, 0.884981004477, -1.89006480581, 0.892505015142],
        [1.03899002378, -1.9303750335, 0.893848859847, -1.90107410518, 0.903537950167],
        [1.04678093173, -1.94727354066, 0.902980052477, -1.91211779771, 0.914605235223],
        [1.05399882466, -1.9638945316, 0.912407228162, -1.92331463103, 0.925826085993],
        [1.06082772628, -1.98043561079, 0.922143827179, -1.93472362638, 0.937259569646],
        [1.06737935923, -1.99701630554, 0.932197806263, -1.94638084237, 0.948941762275],
        [1.07372879746, -2.01371833255, 0.942576075007, -1.95831129472, 0.960897838837],
        [1.07992911703, -2.03060149766, 0.953284975612, -1.97053479408, 0.973147505347],
        [1.08602046818, -2.04771234764, 0.964331407421, -1.98306801767, 0.985707607977],
    ],
    [
        [0.899080156414, -1.77683560072, 0.881565961673, -1.84748796774, 0.851298418321],
        [0.905816263299, -1.77484453951, 0.872816440432, -1.84078097091, 0.844569190093],
        [0.912723299393, -1.77343050298, 0.864474683442, -1.83453146684, 0.838298883113],
        [0.919851714924, -1.77266509246, 0.856561661478, -1.82877548725, 0.83252382129],
        [0.92726957216, -1.77264675687, 0.849108238625, -1.82356415774, 0.827295082804],
        [0.935072477155, -1.77351652641, 0.842159832528, -1.81897127749, 0.822686990554],
        [0.943404669374, -1.77548790728, 0.835786140919, -1.81510927546, 0.818812167234],
        [0.952502727655, -1.7789103211, 0.830100648941, -1.81216232834, 0.815855430558],
        [0.962816294561, -1.78444057477, 0.825311822468, -1.81047232379, 0.81415972967],
        [0.975459449031, -1.79367197916, 0.821901158019, -1.81085232123, 0.81454105528],
        [0.999999998877, -1.99712846155, 0.997206909139, -1.99712846231, 0.99720690866],
        [1.02515792392, -1.85640877835, 0.835032641007, -1.83879622087, 0.842577937239],
        [1.0386197577, -1.88039187118, 0.845602128343, -1.85335485364, 0.857184860417],
        [1.04986572849, -1.90252693025, 0.856538525683, -1.86761672282, 0.871494039012],
        [1.05999053051, -1.92399840105, 0.867932987771, -1.88200013856, 0.885925247659],
        [1.06943583329, -1.94527275984, 0.879810782637, -1.8966619632, 0.900635696979],
        [1.07843505886, -1.96659538573, 0.892183942176, -1.91168438461, 0.915708000674],
        [1.0871317394, -1.98811985789, 0.905062990682, -1.9271203489, 0.931195342421],
        [1.09562229949, -2.00995347058, 0.918458917894, -1.94300995434, 0.947137699645],
        [1.10397672825, -2.03217935603, 0.932384670134, -1.95938694426, 0.963568987531],
        [1.11224795544, -2.05486464701, 0.946854819997, -1.97628163794, 0.980519825831],
    ],
    [
        [0.865790714395, -1.69454620953, 0.837832440593, -1.74989628262, 0.758973232002],
        [0.874989801973, -1.68796322896, 0.821979976991, -1.73951957707, 0.748526010852],
        [0.884364831933, -1.68219636496, 0.806772694812, -1.72988616927, 0.738827273462],
        [0.893984247759, -1.677321542, 0.792218370969, -1.72104418223, 0.729925258755],
        [0.903939299086, -1.67344678891, 0.778334381769, -1.71306373702, 0.721890688501],
        [0.914357597618, -1.67072989302, 0.765151618046, -1.7060501781, 0.714829558563],
        [0.92543017076, -1.66941323974, 0.752722391379, -1.70016697994, 0.708906360619],
        [0.937470314545, -1.66989796888, 0.741136620052, -1.69568627779, 0.704395178264],
        [0.951071500739, -1.67294108076, 0.730561059655, -1.69311999634, 0.701811467689],
        [0.967704651547, -1.68037776223, 0.721368409989, -1.69369690248, 0.702392192611],
        [0.999999998877, -1.99712846155, 0.997206909139, -1.99712846231, 0.99720690866],
        [1.03337311304, -1.75022051365, 0.725833192636, -1.7364568579, 0.745442644724],
        [1.05144571866, -1.78022350159, 0.73791660347, -1.75900640711, 0.76814522152],
        [1.06670044564, -1.80878916191, 0.751378603945, -1.78128081122, 0.790570698663],
        [1.08057856078, -1.83716387209, 0.766028966874, -1.80393203191, 0.813375628591],
        [1.09366405751, -1.86584566247, 0.781783266674, -1.82721707733, 0.836818739022],
        [1.10626900237, -1.89510927477, 0.798605245304, -1.85128222379, 0.861047198617],
        [1.11858797118, -1.9251391609, 0.816485556066, -1.87623165045, 0.886165899774],
        [1.13075506629, -1.95607756777, 0.835432697734, -1.90215205723, 0.912262259124],
        [1.14287042721, -1.9880455709, 0.855468264959, -1.92912340456, 0.939416650854],
        [1.1550135609, -2.02115393251, 0.876624404065, -1.95722389959, 0.967707880047],
    ],
    [
        [0.409301640433, -0.582158585893, 0.262979740178, -0.607071989695, -0.30280518433],
        [0.463936064148, -0.565669078174, 0.188857413183, -0.58827817141, -0.324597328571],
        [0.515697277013, -0.551249642501, 0.120028068678, -0.571675712391, -0.343848562964],
        [0.5652869725, -0.538769503509, 0.0556334455882, -0.557104046401, -0.360744966783],
        [0.61341659125, -0.528162135403, -0.00511960954126, -0.5444667821, -0.37539839905],
        [0.660874345848, -0.519438453235, -0.063012169848, -0.533741517082, -0.387834745868],
        [0.708641271371, -0.512718389605, -0.118892687633, -0.525006762426, -0.397963039361],
        [0.758131008381, -0.508307226212, -0.173830398085, -0.518508365066, -0.405498221997],
        [0.811820547174, -0.506907994969, -0.229503721647, -0.514844692986, -0.409746406617],
        [0.875632508814, -0.510419135354, -0.289673780629, -0.515664446885, -0.408795908687],
        [0.999999998877, -1.99712846155, 0.997206909139, -1.99712846231, 0.99720690866],
        [1.14203154214, -0.58890531168, -0.466857442396, -0.582914959267, -0.330816220686],
        [1.23179923599, -0.634185534174, -0.50472499504, -0.624409088842, -0.282702198568],
        [1.3190331384, -0.683929892063, -0.534865310273, -0.670474241809, -0.229287854722],
        [1.41115140952, -0.740864149163, -0.561585970162, -0.723523333444, -0.167775399926],
        [1.51314699105, -0.807629564902, -0.586850788745, -0.785986909435, -0.0953464530244],
        [1.63021362095, -0.887597319599, -0.611979452369, -0.861017240347, -0.00834585493213],
        [1.76901293352, -0.985524401295, -0.63816248691, -0.95309025621, 0.0984163493771],
        [1.93912208579, -1.10854913097, -0.666764350607, -1.0689405133, 0.232749189905],
        [2.15546919094, -1.26801552547, -0.699659691468, -1.21928214297, 0.407076191191],
        [2.44318582248, -1.48318982725, -0.739809459622, -1.42232178714, 0.642508496304],
    ],
    [
        [0.255929977708, -0.410686474382, 0.154760323636, -1.89879833766, 0.898802163061],
        [0.330532939037, -0.564091904867, 0.233562897188, -1.9029988793, 0.903002809083],
        [0.399716770832, -0.706110828531, 0.306397761693, -1.90665345632, 0.906657158667],
        [0.464710026897, -0.839254567009, 0.374548512214, -1.90981090675, 0.909814877263],
        [0.52666270412, -0.965859408863, 0.4392016458, -1.9125072167, 0.912512156126],
        [0.586750809617, -1.088307609, 0.5015615639, -1.91478284809, 0.914787610884],
        [0.646331840372, -1.20929954612, 0.562972835183, -1.91661404061, 0.916619168366],
        [0.707248028238, -1.3324792671, 0.625237010485, -1.91796254776, 0.917968317703],
        [0.772600470524, -1.4639400599, 0.691345445631, -1.91872267338, 0.918728527855],
        [0.849657656244, -1.61787594359, 0.768224415245, -1.91854922327, 0.918555349393],
        [0.999999998877, -1.99712846155, 0.997206909139, -1.99712846231, 0.99720690866],
        [1.17694461072, -2.25798294366, 1.08104910204, -1.90411352201, 0.904124289168],
        [1.29432999468, -2.48342076498, 1.18910159837, -1.89479104057, 0.894801866613],
        [1.41393101904, -2.7118381003, 1.29791760981, -1.88401365698, 0.884024183549],
        [1.54719304319, -2.96530404323, 1.41812462759, -1.87097567994, 0.870989305322],
        [1.70430113054, -3.26332950321, 1.55903966574, -1.8547820308, 0.854793321712],
        [1.89874863286, -3.63133324446, 1.73259726927, -1.83390440489, 0.833917060562],
        [2.15187954284, -4.10955574918, 1.95769623766, -1.80591564039, 0.805935669818],
        [2.50177095907, -4.76987947595, 2.2681299958, -1.76647558412, 0.766497061476],
        [3.02541658264, -5.75725543008, 2.73186130798, -1.70657739894, 0.706599858175],
        [3.90731929923, -7.41898767222, 3.51170597967, -1.60462555585, 0.604663161529],
    ],
];

struct ToneEqUnit { bands: [[Biquad; 2]; 7], level: f32 }
impl ToneEqUnit {
    fn new(p: ToneEqParams, fs: u32, id: &str) -> Self {
        let fs_f = fs.max(8000) as f32;
        let mut bands = [[Biquad::identity(); 2]; 7];
        if id.starts_with("E32") {
            // Boss AC-2 style voicing: Low, High, Body, Level (XML range -36..+12 dB).
            let g = |i: usize| (clamp01(p.bands.get(i).copied().unwrap_or(0.5)) - 0.5) * 24.0;
            for ch in 0..2 {
                bands[0][ch].low_shelf(fs_f, 120.0, g(0));
                bands[1][ch].high_shelf(fs_f, 4200.0, g(1));
                bands[2][ch].peaking(fs_f, 900.0, 0.9, g(2));
            }
            ToneEqUnit { bands, level: db_to_lin(-36.0 + clamp01(p.level) * 48.0) }
        } else if id.starts_with("E30") || id.starts_with("E31") {
            // GE-7 / GEB-7 steady-state response at 48 kHz: each of the seven
            // bands has a fitted stable second-order section at every measured
            // normalization node (0.00, 0.05, ..., 1.00). This includes the
            // gain-dependent bandwidth, shifted centres and the seventh band's
            // high-frequency asymptote without assuming a bell/shelf formula.
            let table: &[[[f64; 5]; 21]; 7] = if id.starts_with("E31") { &E31_EQ_BIQUADS } else { &E30_EQ_BIQUADS };
            let get = |i: usize| clamp01(p.bands.get(i).copied().unwrap_or(0.5));
            for i in 0..7 {
                let pos = get(i) as f64 * 20.0;
                let lo = (pos.floor() as usize).min(20);
                let hi = (lo + 1).min(20);
                let t = (pos - lo as f64).clamp(0.0, 1.0);
                let mut coeff = [0.0; 5];
                for k in 0..5 { coeff[k] = table[i][lo][k] * (1.0 - t) + table[i][hi][k] * t; }
                bands[i][0] = calibrated_biquad(coeff, fs);
                bands[i][1] = bands[i][0];
            }
            // Steady-state native Level is a pure scalar: -15 dB at v=0,
            // 0 dB at v=.5, +15 dB at v=1, identical at every frequency.
            // The much smaller +6.12 dB seen on a short impulse is settling.
            let level_db = (clamp01(p.level) - 0.5) * 30.0;
            ToneEqUnit { bands, level: db_to_lin(level_db) }
        } else {
            // Keep the original catalogue-family approximation for unknown ids.
            let freqs: [f32; 7] = [100.0, 200.0, 400.0, 800.0, 1600.0, 3200.0, 6400.0];
            for i in 0..7 {
                let db = (clamp01(p.bands.get(i).copied().unwrap_or(0.5)) - 0.5) * 30.0;
                if db.abs() > 1e-5 { for ch in 0..2 { bands[i][ch].peaking(fs_f, freqs[i], 1.35, db); } }
            }
            ToneEqUnit { bands, level: db_to_lin((clamp01(p.level) - 0.5) * 30.0) }
        }
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let g = self.level;
        for (ch, buf) in [&mut *l, &mut *r].into_iter().enumerate() {
            for x in buf.iter_mut() {
                let mut v = if x.is_finite() { *x } else { 0.0 };
                for band in self.bands.iter_mut() { v = band[ch].process(v); }
                *x = soft_limit_sample(v * g);
            }
        }
    }
}

const CENTRES10: [f32; 10] = [31.25, 62.5, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];
const CENTRES15: [f32; 15] = [25.0, 40.0, 63.0, 100.0, 160.0, 250.0, 400.0, 630.0, 1000.0, 1600.0, 2500.0, 4000.0, 6300.0, 10000.0, 16000.0];
struct GraphicEqUnit { n: usize, bands: [[Biquad; 2]; 15], level: f32 }
impl GraphicEqUnit {
    fn new(p: GraphicEqParams, fs: u32) -> Self {
        let fs_f = fs.max(8000) as f32; let n = p.bands.len().min(15);
        let mut bands = [[Biquad::identity(); 2]; 15];
        for i in 0..n {
            let (fc, q) = if n == 15 { (CENTRES15[i], 1.45) } else { (CENTRES10[i.min(9)], 1.414) };
            let db = norm_db(p.bands[i]);
            if db.abs() > 1e-5 { for c in 0..2 { bands[i][c].peaking(fs_f, fc, q, db); } }
        }
        GraphicEqUnit { n, bands, level: db_to_lin(norm_db(p.level)) }
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        for (ch, buf) in [&mut *l, &mut *r].into_iter().enumerate() {
            for x in buf.iter_mut() {
                let mut v = if x.is_finite() { *x } else { 0.0 };
                for b in self.bands.iter_mut().take(self.n) { v = b[ch].process(v); }
                *x = soft_limit_sample(v * self.level);
            }
        }
    }
}

struct CompUnit { p: CompParams, env: f32 }
impl CompUnit {
    fn new(p: CompParams) -> Self { CompUnit { p, env: 0.0 } }
    fn process(&mut self, l: &mut [f32], r: &mut [f32], fs: u32) {
        let fs = fs.max(8000) as f32;
        // RMS-ish detector: 10 ms attack, 140 ms release, stereo linked, 6 dB soft knee.
        let attack = (-1.0 / (0.010 * fs)).exp(); let release = (-1.0 / (0.140 * fs)).exp();
        let threshold = 0.025 * 90.0f32.powf(clamp01(self.p.threshold));
        let ratio = 1.0 + clamp01(self.p.ratio) * 9.0;
        let makeup = level_gain(self.p.makeup);
        let slope = 1.0 - 1.0 / ratio;
        let knee_db = 6.0f32; let thr_db = 20.0 * threshold.log10();
        for (a, b) in l.iter_mut().zip(r.iter_mut()) {
            let xl = if a.is_finite() { *a } else { 0.0 }; let xr = if b.is_finite() { *b } else { 0.0 };
            // Square-law power envelope followed by smoothing gives a higher, less jittery average than peak detection.
            let detect = 0.5 * (xl * xl + xr * xr);
            let coef = if detect > self.env { attack } else { release };
            self.env = detect + (self.env - detect) * coef;
            let rms = self.env.max(0.0).sqrt();
            let db_in = 20.0 * rms.max(1e-8).log10();
            let over = db_in - thr_db;
            let gr_db = if over <= -knee_db * 0.5 { 0.0 }
                else if over >= knee_db * 0.5 { -slope * over }
                else { -slope * (over + knee_db * 0.5).powi(2) / (2.0 * knee_db) };
            let gain = db_to_lin(gr_db) * makeup;
            *a = soft_limit_sample(xl * gain); *b = soft_limit_sample(xr * gain);
        }
    }
}

#[derive(Clone)] struct Comb { buf: Vec<f32>, idx: usize, damp: f32 }
impl Comb {
    fn new(len: usize) -> Self { Comb { buf: vec![0.0; len.max(1)], idx: 0, damp: 0.0 } }
    #[inline]
    fn process(&mut self, input: f32, feedback: f32, damping: f32) -> f32 {
        let out = self.buf[self.idx];
        self.damp = out * (1.0 - damping) + self.damp * damping;
        let stored = input + self.damp * feedback;
        self.buf[self.idx] = if stored.is_finite() { stored } else { 0.0 };
        self.idx += 1; if self.idx >= self.buf.len() { self.idx = 0; }
        out
    }
}
#[derive(Clone)] struct Allpass { buf: Vec<f32>, idx: usize }
impl Allpass {
    fn new(len: usize) -> Self { Allpass { buf: vec![0.0; len.max(1)], idx: 0 } }
    #[inline]
    fn process(&mut self, input: f32) -> f32 {
        let delayed = self.buf[self.idx];
        let out = delayed - input;
        let stored = input + delayed * 0.5;
        self.buf[self.idx] = if stored.is_finite() { stored } else { 0.0 };
        self.idx += 1; if self.idx >= self.buf.len() { self.idx = 0; }
        out
    }
}
struct ReverbUnit { p: ReverbParams, combs: [[Comb; 8]; 2], allpasses: [[Allpass; 4]; 2] }
impl ReverbUnit {
    fn new(p: ReverbParams, fs: u32) -> Self {
        let fs_f = fs.max(8000) as f32; let scale = fs_f / 44100.0;
        let size = 0.68 + clamp01(p.size) * 0.52;
        let comb_rooms = [1116usize, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
        let ap_rooms = [556usize, 441, 341, 225];
        let mk = |rooms: &[usize], spread: usize| {
            let mut v: Vec<Comb> = rooms.iter().map(|&n| Comb::new(((n + spread) as f32 * scale * size).round().max(2.0) as usize)).collect();
            let mut arr = [Comb::new(2), Comb::new(2), Comb::new(2), Comb::new(2), Comb::new(2), Comb::new(2), Comb::new(2), Comb::new(2)];
            for (dst, src) in arr.iter_mut().zip(v.drain(..)) { *dst = src; } arr
        };
        let ap_mk = |spread: usize| {
            let mut arr = [Allpass::new(2), Allpass::new(2), Allpass::new(2), Allpass::new(2)];
            for (i, dst) in arr.iter_mut().enumerate() { *dst = Allpass::new(((ap_rooms[i] + spread) as f32 * scale * size).round().max(2.0) as usize); } arr
        };
        ReverbUnit { p, combs: [mk(&comb_rooms, 0), mk(&comb_rooms, 23)], allpasses: [ap_mk(0), ap_mk(23)] }
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let mix = clamp01(self.p.mix); if mix <= 1e-6 { return; }
        let feedback = 0.58 + clamp01(self.p.decay) * 0.37; // 0.58..0.95 stable
        let damping = (1.0 - clamp01(self.p.tone)) * 0.68;
        // Freeverb-like topology: eight damped combs + four diffusing allpasses per side.
        // Scale the input with (1 - feedback) so long decays do not keep increasing loudness.
        let in_gain = (1.0 - feedback) * 0.22;
        for i in 0..l.len().min(r.len()) {
            let dl = if l[i].is_finite() { l[i] } else { 0.0 }; let dr = if r[i].is_finite() { r[i] } else { 0.0 };
            let input_l = (dl + dr * 0.32) * in_gain;
            let input_r = (dr + dl * 0.32) * in_gain;
            let mut wet_l = 0.0; let mut wet_r = 0.0;
            for k in 0..8 {
                wet_l += self.combs[0][k].process(input_l, feedback, damping);
                wet_r += self.combs[1][k].process(input_r, feedback, damping);
            }
            for k in 0..4 { wet_l = self.allpasses[0][k].process(wet_l); wet_r = self.allpasses[1][k].process(wet_r); }
            let wet_scale = 0.95;
            l[i] = soft_limit_sample(dl * (1.0 - mix * 0.38) + wet_l * mix * wet_scale);
            r[i] = soft_limit_sample(dr * (1.0 - mix * 0.38) + wet_r * mix * wet_scale);
        }
    }
}

#[derive(Clone, Copy)] struct DelayParams { time: f32, feedback: f32, tone: f32, mix: f32 }
struct DelayUnit { p: DelayParams, fs: f32, lines: [Vec<f32>; 2], pos: usize, damp: [f32; 2], ping_pong: bool }
impl DelayUnit {
    fn new(p: DelayParams, fs: u32, id: &str) -> Self {
        let fs = fs.max(8000) as f32; let seconds = 0.03 + clamp01(p.time) * 0.647;
        let len = ((seconds * fs).round() as usize).max(32); // at least ~0.67 ms at 48 kHz
        DelayUnit { p, fs, lines: [vec![0.0; len], vec![0.0; len]], pos: 0, damp: [0.0; 2], ping_pong: id.contains("Digital") }
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let mix = clamp01(self.p.mix); if mix <= 1e-6 { return; }
        let fb = clamp01(self.p.feedback) * 0.78;
        let cutoff = 550.0 + clamp01(self.p.tone) * 8500.0;
        let a = (-2.0 * PI * cutoff / self.fs).exp();
        let len = self.lines[0].len();
        for i in 0..l.len().min(r.len()) {
            let dl = if l[i].is_finite() { l[i] } else { 0.0 }; let dr = if r[i].is_finite() { r[i] } else { 0.0 };
            let pos = self.pos; let wl = self.lines[0][pos]; let wr = self.lines[1][pos];
            self.damp[0] = wl * (1.0 - a) + self.damp[0] * a; self.damp[1] = wr * (1.0 - a) + self.damp[1] * a;
            let (in_l, in_r) = if self.ping_pong { (dl + dr * 0.45, self.damp[0] * fb) } else { (dl + self.damp[0] * fb, dr + self.damp[1] * fb) };
            self.lines[0][pos] = in_l.clamp(-2.5, 2.5); self.lines[1][pos] = in_r.clamp(-2.5, 2.5);
            l[i] = soft_limit_sample(dl * (1.0 - mix * 0.35) + wl * mix * 0.82);
            r[i] = soft_limit_sample(dr * (1.0 - mix * 0.35) + wr * mix * 0.82);
            self.pos = (pos + 1) % len;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)] enum ModMode { Chorus, Flanger, Vibrato, Rotary }
struct ModUnit { mode: ModMode, p: [f32; 4], fs: f32, lines: [Vec<f32>; 2], write: usize, phase: f32, feedback: [f32; 2] }
impl ModUnit {
    fn new(mode: ModMode, p: [f32; 4], fs: u32) -> Self {
        let fs = fs.max(8000) as f32; let len = ((0.08 * fs).ceil() as usize).max(64);
        ModUnit { mode, p, fs, lines: [vec![0.0; len], vec![0.0; len]], write: 0, phase: 0.0, feedback: [0.0; 2] }
    }
    fn read(&self, ch: usize, delay: f32) -> f32 {
        let len = self.lines[ch].len(); let d = delay.clamp(1.0, (len - 2) as f32);
        let back = self.write as f32 + len as f32 - d; let i0 = (back.floor() as usize) % len; let i1 = (i0 + 1) % len; let frac = back - back.floor();
        self.lines[ch][i0] * (1.0 - frac) + self.lines[ch][i1] * frac
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let rate_hz = 0.08 + clamp01(self.p[0]) * 5.5;
        let depth = clamp01(self.p[1]); let dphase = 2.0 * PI * rate_hz / self.fs; let len = self.lines[0].len();
        let n = l.len().min(r.len());
        for i in 0..n {
            let dry_l = if l[i].is_finite() { l[i] } else { 0.0 }; let dry_r = if r[i].is_finite() { r[i] } else { 0.0 };
            self.lines[0][self.write] = dry_l; self.lines[1][self.write] = dry_r;
            let ang = self.phase + i as f32 * dphase; let ph_l = ang.sin(); let ph_r = (ang + 0.62 * PI).sin();
            let (wet_l, wet_r) = match self.mode {
                ModMode::Chorus => {
                    let base_ms = 9.0 + clamp01(self.p[3]) * 18.0; let base = base_ms * self.fs / 1000.0;
                    let dep = depth * 0.42 * base; (self.read(0, base + dep * (0.5 + 0.5 * ph_l)), self.read(1, base + dep * (0.5 + 0.5 * ph_r)))
                }
                ModMode::Flanger => {
                    let base = (0.6 + clamp01(self.p[3]) * 2.4) * self.fs / 1000.0; let dep = depth * 0.82 * base;
                    let fb = clamp01(self.p[2]) * 0.62;
                    let dl = self.read(0, base + dep * (0.5 + 0.5 * ph_l)); let dr = self.read(1, base + dep * (0.5 + 0.5 * ph_r));
                    let wl = dl + self.feedback[0] * fb; let wr = dr + self.feedback[1] * fb;
                    self.feedback[0] = soft_limit_sample(wr * 0.8); self.feedback[1] = soft_limit_sample(wl * 0.8);
                    (wl * 0.8, wr * 0.8)
                }
                ModMode::Vibrato => {
                    let base = 5.5 * self.fs / 1000.0; let dep = depth * 3.2 * self.fs / 1000.0;
                    (self.read(0, base + dep * (0.5 + 0.5 * ph_l)), self.read(1, base + dep * (0.5 + 0.5 * ph_r)))
                }
                ModMode::Rotary => {
                    let base = (3.0 + clamp01(self.p[3]) * 7.5) * self.fs / 1000.0; let dep = depth * 0.58 * base;
                    let gl = 1.0 - depth * 0.32 * (0.5 + 0.5 * ph_l); let gr = 1.0 - depth * 0.32 * (0.5 + 0.5 * (ang + 0.5 * PI).sin());
                    (self.read(0, base + dep * (0.5 + 0.5 * ph_l)) * gl, self.read(1, base + dep * (0.5 + 0.5 * ph_r)) * gr)
                }
            };
            let mix = match self.mode { ModMode::Vibrato => 1.0, ModMode::Rotary => clamp01(self.p[2]), _ => clamp01(self.p[2]) * 0.72 };
            if self.mode == ModMode::Vibrato { l[i] = soft_limit_sample(wet_l); r[i] = soft_limit_sample(wet_r); }
            else { l[i] = soft_limit_sample(dry_l * (1.0 - mix) + wet_l * mix); r[i] = soft_limit_sample(dry_r * (1.0 - mix) + wet_r * mix); }
            self.write = (self.write + 1) % len;
        }
        self.phase = (self.phase + dphase * n as f32) % (2.0 * PI);
    }
}

struct PhaserUnit { p: [f32; 4], fs: f32, phase: f32, z: [[f32; 6]; 2], last: [f32; 2] }
impl PhaserUnit {
    fn new(p: [f32; 4], fs: u32) -> Self { PhaserUnit { p, fs: fs.max(8000) as f32, phase: 0.0, z: [[0.0; 6]; 2], last: [0.0; 2] } }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let rate = 0.05 + clamp01(self.p[0]) * 4.5; let depth = clamp01(self.p[1]); let fb = clamp01(self.p[2]) * 0.62; let mix = clamp01(self.p[3]);
        let dphase = 2.0 * PI * rate / self.fs; let n = l.len().min(r.len());
        for i in 0..n {
            let dry_l = if l[i].is_finite() { l[i] } else { 0.0 }; let dry_r = if r[i].is_finite() { r[i] } else { 0.0 };
            let lfo = (self.phase + i as f32 * dphase).sin();
            let cutoff = 2.0f32.powf(6.2 + depth * 4.8 * (0.5 + 0.5 * lfo)).clamp(80.0, self.fs * 0.42);
            let t = (PI * cutoff / self.fs).tan(); let a = ((t - 1.0) / (t + 1.0)).clamp(-0.97, 0.97);
            for (ch, dry) in [dry_l, dry_r].iter().enumerate() {
                let mut v = *dry + self.last[ch] * fb;
                for s in 0..6 { let y = -a * v + self.z[ch][s]; self.z[ch][s] = if (v + a * y).is_finite() { v + a * y } else { 0.0 }; v = y; }
                self.last[ch] = if v.is_finite() { soft_limit_sample(v) } else { 0.0 };
                let out = soft_limit_sample(dry * (1.0 - mix * 0.55) + v * mix * 0.85);
                if ch == 0 { l[i] = out; } else { r[i] = out; }
            }
        }
        self.phase = (self.phase + dphase * n as f32) % (2.0 * PI);
    }
}

struct TremoloUnit { p: [f32; 3], fs: f32, phase: f32, bias_kind: bool }
impl TremoloUnit {
    fn new(p: [f32; 3], fs: u32, bias: bool) -> Self { TremoloUnit { p, fs: fs.max(8000) as f32, phase: 0.0, bias_kind: bias } }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let rate = 0.2 + clamp01(self.p[0]) * 11.0; let depth = clamp01(self.p[1]); let wave = clamp01(self.p[2]); let dphase = 2.0 * PI * rate / self.fs;
        let n = l.len().min(r.len());
        for i in 0..n {
            let s = (self.phase + i as f32 * dphase).sin();
            let square = (s * 5.0).tanh(); let lfo = s * (1.0 - wave) + square * wave;
            let mut gain = 1.0 - depth * 0.55 * (1.0 - lfo);
            // Bias tremolo: modulate tube bias, with a level-dependent, slightly asymmetric swell.
            if self.bias_kind { gain *= 1.0 + depth * 0.10 * lfo; }
            if l[i].is_finite() { l[i] = soft_limit_sample(l[i] * gain); } else { l[i] = 0.0; }
            if r[i].is_finite() { r[i] = soft_limit_sample(r[i] * gain); } else { r[i] = 0.0; }
        }
        self.phase = (self.phase + dphase * n as f32) % (2.0 * PI);
    }
}

struct WahUnit { p: [f32; 4], fs: f32, phase: f32, state: [[f32; 2]; 2], env: f32, auto_wah: bool }
impl WahUnit {
    fn new(p: [f32; 4], fs: u32, auto_wah: bool) -> Self { WahUnit { p, fs: fs.max(8000) as f32, phase: 0.0, state: [[0.0; 2]; 2], env: 0.0, auto_wah } }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let pos = clamp01(self.p[0]); let sensitivity = clamp01(self.p[1]); let res = clamp01(self.p[2]); let mix = clamp01(self.p[3]);
        let rate = 0.15 + sensitivity * 2.2; let dphase = 2.0 * PI * rate / self.fs; let q = 0.22 + (1.0 - res) * 1.35;
        let att = (-1.0 / (0.012 * self.fs)).exp(); let rel = (-1.0 / (0.180 * self.fs)).exp(); let n = l.len().min(r.len());
        for i in 0..n {
            let dry_l = if l[i].is_finite() { l[i] } else { 0.0 }; let dry_r = if r[i].is_finite() { r[i] } else { 0.0 };
            let lfo = (self.phase + i as f32 * dphase).sin();
            let norm = if self.auto_wah {
                let detect = dry_l.abs().max(dry_r.abs()); let coef = if detect > self.env { att } else { rel }; self.env = detect + (self.env - detect) * coef;
                (self.env * (1.0 + sensitivity * 5.0)).clamp(0.0, 1.0) * (0.35 + 0.65 * pos)
            } else { (pos + sensitivity * 0.28 * lfo).clamp(0.0, 1.0) };
            let fc = 250.0 + norm * norm * 2500.0; let f = (2.0 * (PI * fc / self.fs).min(PI * 0.45).sin()).clamp(0.0001, 1.1);
            for (ch, dry) in [dry_l, dry_r].iter().enumerate() {
                let low = self.state[ch][0]; let band = self.state[ch][1]; let high = *dry - low - q * band;
                let new_band = (band + f * high).clamp(-2.5, 2.5); let new_low = (low + f * new_band).clamp(-2.5, 2.5);
                self.state[ch] = [new_low, new_band];
                let out = soft_limit_sample(*dry * (1.0 - mix * 0.55) + new_band * mix * 1.15);
                if ch == 0 { l[i] = out; } else { r[i] = out; }
            }
        }
        self.phase = (self.phase + dphase * n as f32) % (2.0 * PI);
    }
}

struct OctaverUnit { p: [f32; 4], prev: [f32; 2], divider: [f32; 2], hp_up: [Biquad; 2], lp_down: [Biquad; 2], wham: bool, os: [OsChannel; 2] }
impl OctaverUnit {
    fn new(p: [f32; 4], fs: u32, wham: bool) -> Self {
        let fs_f = fs.max(8000) as f32; let mut hp_up = [Biquad::default(); 2]; let mut lp_down = [Biquad::default(); 2];
        for f in &mut hp_up { f.highpass(fs_f, 110.0, 0.707); } for f in &mut lp_down { f.lowpass(fs_f, 900.0, 0.707); }
        OctaverUnit { p, prev: [0.0; 2], divider: [1.0; 2], hp_up, lp_down, wham, os: [OsChannel::new(), OsChannel::new()] }
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let dry_g = clamp01(self.p[0]); let up_g = clamp01(self.p[1]) * 0.62; let down_g = clamp01(self.p[2]) * 0.55; let mix = clamp01(self.p[3]);
        let n = l.len().min(r.len());
        for ch in 0..2 {
            let buf = if ch == 0 { &mut l[..n] } else { &mut r[..n] };
            // Full-wave rectification with proper DC removal, generated at 4x to keep upper harmonics clean.
            let mut rect = buf.to_vec();
            self.os[ch].process(&mut rect, |x| x.abs());
            for i in 0..n {
                let x = if buf[i].is_finite() { buf[i] } else { 0.0 };
                // Keep the lower octave quieter for polyphonic / whammy use; zero-crossing divider is a mono approximation.
                let up = self.hp_up[ch].process(rect[i]);
                if self.prev[ch] <= 0.0 && x > 0.0 { self.divider[ch] = -self.divider[ch]; }
                self.prev[ch] = x;
                let down = self.lp_down[ch].process(self.divider[ch] * x.abs().min(1.0));
                let wet = if self.wham { dry_g * 0.75 * x + up_g * 0.35 * up } else { dry_g * x + up_g * up + down_g * down };
                buf[i] = soft_limit_sample(wet * mix + x * (1.0 - mix));
            }
        }
    }
}

struct VolumeUnit { gain: f32 }
impl VolumeUnit {
    fn process(&self, l: &mut [f32], r: &mut [f32]) {
        // A volume pedal only attenuates: squared-law taper gives a natural -inf..0 dB sweep and never adds gain.
        let g = self.gain * self.gain;
        for x in l.iter_mut().chain(r.iter_mut()) { *x = if x.is_finite() { soft_limit_sample(*x * g) } else { 0.0 }; }
    }
}


#[cfg(test)]
mod os_tests {
    use super::*;
    #[test]
    fn four_times_oversampler_has_unity_gain_and_survives_block_boundaries() {
        let rate = 48_000usize;
        let src: Vec<f32> = (0..8192).map(|i| (2.0 * PI * 1000.0 * i as f32 / rate as f32).sin() * 0.3).collect();
        let mut a = OsChannel::new();
        let mut whole = src.clone();
        a.process(&mut whole, |x| x);
        let mut b = OsChannel::new();
        let mut split = Vec::new();
        for chunk in src.chunks(137) {
            let mut v = chunk.to_vec(); b.process(&mut v, |x| x); split.extend_from_slice(&v);
        }
        let rms = |v: &[f32]| (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt();
        let gain = rms(&whole[2048..]) / rms(&src[2048..]);
        assert!((gain - 1.0).abs() < 0.015, "identity oversampler gain {gain}");
        assert!(whole.iter().zip(&split).all(|(x, y)| (x - y).abs() < 1e-6), "block partition must not change output");
        assert!(whole.iter().all(|x| x.is_finite()));
    }
}

#[cfg(test)]
mod eq_calibration_tests {
    use super::*;
    #[test]
    fn calibrated_eq_sections_stay_schur_stable_across_controls_and_rates() {
        // |a2| < 1 and |a1| < 1 + a2 are the Schur stability conditions for a
        // second-order digital section. Check every band over a fine normalized
        // grid, including interpolation between measured table rows.
        for (id, fs) in [("E30_EqGEq", 44_100), ("E31_EqBEq", 44_100), ("E30_EqGEq", 48_000), ("E31_EqBEq", 48_000), ("E30_EqGEq", 96_000)] {
            for band in 0..7 {
                for step in 0..=200 {
                    let mut bands = vec![0.5f32; 7];
                    bands[band] = step as f32 / 200.0;
                    let u = ToneEqUnit::new(ToneEqParams { bands, level: step as f32 / 200.0 }, fs, id);
                    assert!(u.level.is_finite() && u.level > 0.0, "{id} level at {fs}");
                    for b in u.bands.iter() {
                        assert!(b[0].b0.is_finite() && b[0].b1.is_finite() && b[0].b2.is_finite() && b[0].a1.is_finite() && b[0].a2.is_finite());
                        let (a1, a2) = (b[0].a1 as f64, b[0].a2 as f64);
                        assert!(a2.abs() < 1.0 && a1.abs() < 1.0 + a2, "{id} unstable section at {fs} Hz band {band} value {}", step as f32 / 200.0);
                    }
                }
            }
        }
        // Bilinear round-trip at the calibration rate is an identity.
        for row in E31_EQ_BIQUADS.iter().enumerate().flat_map(|(i, band)| band.iter().enumerate().map(move |(j, row)| (i, j, row))) {
            let back = resample_calibrated_biquad(*row.2, 48_000);
            for k in 0..5 { assert!((back[k] - row.2[k]).abs() < 1e-12, "{row:?}"); }
        }
    }
}

enum FxUnit {
    Drive(DriveUnit), Amp(AmpUnit), ToneEq(ToneEqUnit), GraphicEq(GraphicEqUnit), Compressor(CompUnit), Reverb(ReverbUnit), Delay(DelayUnit), Modulation(ModUnit), Phaser(PhaserUnit), Tremolo(TremoloUnit), Wah(WahUnit), Octaver(OctaverUnit), Volume(VolumeUnit),
}

/// Running chain for one RSE channel. Each unit owns its state; channels are independent.
pub struct FxChain { units: Vec<FxUnit>, sample_rate: u32 }
impl FxChain {
    pub fn new(specs: &[FxSpec], sample_rate: u32) -> Self {
        let fs = sample_rate.max(8000); let mut units = Vec::new();
        for spec in specs {
            if spec.bypass { continue; }
            let mut s = spec.clone(); s.sanitize(); let p = &s.params; let g = |i: usize| p.get(i).copied().unwrap_or(0.5); let id = s.model.id;
            let unit = match s.model.family {
                Family::Drive => FxUnit::Drive(DriveUnit::new(DriveParams { drive: g(0), tone: g(1), level: g(2) }, fs, id)),
                Family::Amp => {
                    let p = if crate::rse_catalog::channel_labels(id).is_some() {
                        AmpParams { channel: g(0), drive: g(1), bass: g(2), mid: g(3), treble: g(4), presence: g(5), level: g(6) }
                    } else {
                        AmpParams { channel: 0.0, drive: g(0), bass: g(1), mid: g(2), treble: g(3), presence: 0.5, level: g(4) }
                    };
                    FxUnit::Amp(AmpUnit::new(p, fs, id))
                }
                Family::ToneEq => { let level = p.last().copied().unwrap_or(0.5); let bands = if p.len() > 1 { p[..p.len() - 1].to_vec() } else { vec![0.5; 7] }; FxUnit::ToneEq(ToneEqUnit::new(ToneEqParams { bands, level }, fs, id)) }
                Family::GraphicEq => { let level = p.last().copied().unwrap_or(0.5); let bands = if p.len() > 1 { p[..p.len() - 1].to_vec() } else { vec![0.5; 10] }; FxUnit::GraphicEq(GraphicEqUnit::new(GraphicEqParams { bands, level }, fs)) }
                Family::Compressor => FxUnit::Compressor(CompUnit::new(CompParams { threshold: g(0), ratio: g(1), makeup: g(2) })),
                Family::Reverb => FxUnit::Reverb(ReverbUnit::new(ReverbParams { size: g(0), decay: g(1), tone: g(2), mix: g(3) }, fs)),
                Family::Delay => FxUnit::Delay(DelayUnit::new(DelayParams { time: g(0), feedback: g(1), tone: g(2), mix: g(3) }, fs, id)),
                Family::Chorus => FxUnit::Modulation(ModUnit::new(ModMode::Chorus, [g(0), g(1), g(2), g(3)], fs)),
                Family::Flanger => FxUnit::Modulation(ModUnit::new(ModMode::Flanger, [g(0), g(1), g(2), g(3)], fs)),
                Family::Vibrato => FxUnit::Modulation(ModUnit::new(ModMode::Vibrato, [g(0), g(1), g(2), 0.35], fs)),
                Family::Rotary => FxUnit::Modulation(ModUnit::new(ModMode::Rotary, [g(0), g(1), g(2), g(3)], fs)),
                Family::Phaser => FxUnit::Phaser(PhaserUnit::new([g(0), g(1), g(2), g(3)], fs)),
                Family::Tremolo => FxUnit::Tremolo(TremoloUnit::new([g(0), g(1), g(2)], fs, id.contains("Bias"))),
                Family::Wah => FxUnit::Wah(WahUnit::new([g(0), g(1), g(2), g(3)], fs, id.contains("AutoWah"))),
                Family::Octaver => FxUnit::Octaver(OctaverUnit::new([g(0), g(1), g(2), g(3)], fs, id.contains("Wham"))),
                Family::Volume => FxUnit::Volume(VolumeUnit { gain: g(0) }),
            };
            units.push(unit);
        }
        FxChain { units, sample_rate: fs }
    }
    pub fn empty(sample_rate: u32) -> Self { FxChain { units: Vec::new(), sample_rate: sample_rate.max(8000) } }
    pub fn is_empty(&self) -> bool { self.units.is_empty() }
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let n = left.len().min(right.len()); if n == 0 || self.units.is_empty() { return; }
        for x in left[..n].iter_mut().chain(right[..n].iter_mut()) { if !x.is_finite() { *x = 0.0; } }
        let fs = self.sample_rate;
        for unit in self.units.iter_mut() {
            match unit {
                FxUnit::Drive(u) => u.process(&mut left[..n], &mut right[..n]),
                FxUnit::Amp(u) => u.process(&mut left[..n], &mut right[..n]),
                FxUnit::ToneEq(u) => u.process(&mut left[..n], &mut right[..n]),
                FxUnit::GraphicEq(u) => u.process(&mut left[..n], &mut right[..n]),
                FxUnit::Compressor(u) => u.process(&mut left[..n], &mut right[..n], fs),
                FxUnit::Reverb(u) => u.process(&mut left[..n], &mut right[..n]),
                FxUnit::Delay(u) => u.process(&mut left[..n], &mut right[..n]),
                FxUnit::Modulation(u) => u.process(&mut left[..n], &mut right[..n]),
                FxUnit::Phaser(u) => u.process(&mut left[..n], &mut right[..n]),
                FxUnit::Tremolo(u) => u.process(&mut left[..n], &mut right[..n]),
                FxUnit::Wah(u) => u.process(&mut left[..n], &mut right[..n]),
                FxUnit::Octaver(u) => u.process(&mut left[..n], &mut right[..n]),
                FxUnit::Volume(u) => u.process(&mut left[..n], &mut right[..n]),
            }
        }
        for x in left[..n].iter_mut().chain(right[..n].iter_mut()) { *x = soft_limit_sample(*x); }
    }
}
