//! Stereo sample voice: raw PCM -> pitch resampling -> corrections/gain -> stereo.
//!
//! ### What is faithful to AMAudio / GPRSE
//! - base pitch is clamped to `[-24, +24]` semitones (`GP7SamplePlayer::fillBuffer`);
//! - effective pitch = clamped base - `SoundCorrection[0]` (GPRSE consumer),
//! - source-position increment = `(sample_rate / output_rate) * 2^(eff / 12)`;
//! - `SoundCorrection[1]` is a linear gain multiplier, absent means 1.0;
//! - Wav gain is `10^(gain_db / 20)` dB conversion, independent of correction[1];
//! - raw frames come exclusively from the AMAudio-semantics [`Looper`].
//!
//! ### Simplifications / additions (not instruction-identical to native DSP)
//! - Resampling is streaming linear interpolation (one-frame lookahead); it is
//!   not AMAudio's windowed/overlap `SampleConverter`, and has no anti-alias
//!   filter or phase vocoder.
//! - `release()` applies an added short linear fade-out (8 ms) to avoid clicks;
//!   AMAudio's raw looper has no envelope. `stop_immediately` and `retrigger`
//!   are also conveniences.
//! - Mono raw data is duplicated to both output channels; stereo stays stereo.

use std::collections::VecDeque;

use crate::bank::Wave;
use crate::correction::{SoundCorrection, CORRECTION_GAIN, CORRECTION_PITCH};
use crate::error::{Result, RseError};
use crate::looper::Looper;
use crate::ogg::SampleData;

/// Duration of the added release fade.
pub const RELEASE_SECONDS: f32 = 0.008;
const RELEASE_MICROS: u64 = 8_000;
const PULL_FRAMES: usize = 256;
const DEFAULT_GAIN_DB: f32 = 0.0;

/// One playing voice over decoded [`SampleData`].
///
/// The voice owns a cloned raw PCM looper, so one decoded sample can spawn any
/// number of independent voices at different pitches/corrections.
#[derive(Debug, Clone)]
pub struct Voice {
    looper: Looper,
    source_channels: usize,
    source_sample_rate: u32,
    output_sample_rate: u32,
    base_semitones: f32,
    gain_db: f32,
    correction: SoundCorrection,
    /// Lookahead FIFO of source frames; mono frames are already duplicated.
    buffer: VecDeque<[f32; 2]>,
    /// Fractional source-frame position relative to the front of `buffer`.
    position: f64,
    scratch: Vec<f32>,
    source_eof: bool,
    finished: bool,
    release_total: usize,
    release_left: usize,
}

impl Voice {
    /// Creates a voice for `output_rate` Hz. `output_rate` must be non-zero.
    pub fn new(data: &SampleData, output_rate: u32) -> Result<Self> {
        if output_rate == 0 {
            return Err(RseError::InvalidOutputRate(output_rate));
        }
        if data.sample_rate == 0 {
            return Err(RseError::InvalidOgg("sample has sample rate 0".into()));
        }
        if data.channels != 1 && data.channels != 2 {
            return Err(RseError::UnsupportedChannels(data.channels));
        }
        let looper = Looper::from_sample_data(data);
        let source_channels = looper.channels();
        Ok(Self {
            looper,
            source_channels,
            source_sample_rate: data.sample_rate,
            output_sample_rate: output_rate,
            base_semitones: 0.0,
            gain_db: DEFAULT_GAIN_DB,
            correction: SoundCorrection::new(),
            buffer: VecDeque::with_capacity(PULL_FRAMES + 2),
            position: 0.0,
            scratch: vec![0.0; PULL_FRAMES * source_channels],
            source_eof: false,
            finished: false,
            release_total: 0,
            release_left: 0,
        })
    }

    /// Creates a voice and applies one XML `<Wave>`:
    /// correction[0] = `repitch * 0.01` (raw centitones -> semitones),
    /// correction[1] = `ratio` only when the XML attribute is present,
    /// and `gain_db = Wave.gain_db`.
    pub fn from_wave(data: &SampleData, output_rate: u32, wave: &Wave) -> Result<Self> {
        let mut voice = Self::new(data, output_rate)?;
        voice.gain_db = wave.gain_db;
        voice
            .correction
            .set(CORRECTION_PITCH, wave.repitch * 0.01);
        if let Some(ratio) = wave.ratio {
            voice.correction.set(CORRECTION_GAIN, ratio);
        }
        Ok(voice)
    }

    /// Read-only access to the underlying raw looper.
    pub fn looper(&self) -> &Looper {
        &self.looper
    }

    /// Mutable access to the raw looper (for advanced cursor inspection).
    pub fn looper_mut(&mut self) -> &mut Looper {
        &mut self.looper
    }

    /// Source sample rate in Hz.
    pub fn source_sample_rate(&self) -> u32 {
        self.source_sample_rate
    }

    /// Output sample rate in Hz.
    pub fn output_sample_rate(&self) -> u32 {
        self.output_sample_rate
    }

    /// Current `SoundCorrection` slots.
    pub fn correction(&self) -> &SoundCorrection {
        &self.correction
    }

    /// Mutable correction slots; changes take effect on the next rendered frame.
    pub fn correction_mut(&mut self) -> &mut SoundCorrection {
        &mut self.correction
    }

    /// Sets one correction slot (0 = pitch semitones, 1 = linear gain).
    pub fn set_correction(&mut self, kind: usize, value: f32) {
        self.correction.set(kind, value);
    }

    /// Base pitch in semitones, clamped to `[-24, +24]`.
    pub fn set_pitch_semitones(&mut self, semitones: f32) {
        self.base_semitones = if semitones.is_finite() {
            semitones.clamp(-24.0, 24.0)
        } else {
            0.0
        };
    }

    /// Clamped base pitch in semitones (before SoundCorrection[0]).
    pub fn pitch_semitones(&self) -> f32 {
        self.base_semitones
    }

    /// `base_semitones - correction[0]` when slot 0 is present.
    pub fn effective_semitones(&self) -> f32 {
        self.base_semitones - self.correction.get(CORRECTION_PITCH).unwrap_or(0.0)
    }

    /// Current fractional source-frame increment per output frame:
    /// `(source_rate / output_rate) * 2^(effective_semitones / 12)`.
    pub fn playback_ratio(&self) -> f64 {
        let effective = self.effective_semitones();
        let effective = if effective.is_finite() { f64::from(effective) } else { 0.0 };
        let ratio = (f64::from(self.source_sample_rate) / f64::from(self.output_sample_rate))
            * 2.0_f64.powf(effective / 12.0);
        if ratio.is_finite() && ratio > 0.0 { ratio } else { 1.0 }
    }

    /// Sets the Wav `gain` in dB (converted via `10^(gain_db / 20)`).
    pub fn set_gain_db(&mut self, gain_db: f32) {
        self.gain_db = gain_db;
    }

    /// Current Wav gain in dB.
    pub fn gain_db(&self) -> f32 {
        self.gain_db
    }

    /// Combined linear gain: `10^(gain_db / 20) * correction[1].unwrap_or(1.0)`.
    pub fn linear_gain(&self) -> f32 {
        let db_gain = 10.0_f32.powf(self.gain_db / 20.0);
        db_gain * self.correction.get(CORRECTION_GAIN).unwrap_or(1.0)
    }

    /// Number of output frames in one release fade at the current output rate.
    pub fn release_frames(&self) -> usize {
        release_frames_for(self.output_sample_rate)
    }

    fn clear_stream_state(&mut self) {
        self.buffer.clear();
        self.position = 0.0;
        self.source_eof = false;
        self.finished = false;
        self.release_total = 0;
        self.release_left = 0;
    }

    /// Sets the raw starting frame, clamped to `[0, loop_start]`. A change in
    /// the cached starting frame also repositions the looper cursor and clears
    /// resampler/fade state; an unchanged start leaves playback untouched.
    pub fn set_starting_frame(&mut self, frame: i64) -> i64 {
        let before = self.looper.starting_frame();
        let after = self.looper.set_starting_frame(frame);
        if after != before {
            self.clear_stream_state();
        }
        after
    }

    /// Applies `setStartingCuePoint(selector)` with the native clamp to
    /// `[0, loop_start]` and resets resampler state only if the start changed.
    pub fn set_starting_cue(&mut self, selector: usize) -> i64 {
        let before = self.looper.starting_frame();
        let after = self.looper.set_starting_cue(selector);
        if after != before {
            self.clear_stream_state();
        }
        after
    }

    /// Disables looping on the raw looper (pre-loop only, as AMAudio).
    /// For an exact result apply before first render or after `retrigger`;
    /// frames already prefetched into the resampler are not rolled back.
    pub fn disable_loop(&mut self) {
        self.looper.disable_loop();
    }

    /// Stops after a short linear fade (8 ms) to avoid a click. Calling it
    /// again during an active fade keeps the remaining fade unchanged.
    pub fn release(&mut self) {
        if self.finished || self.release_left != 0 {
            return;
        }
        let frames = self.release_frames();
        self.release_total = frames;
        self.release_left = frames;
    }

    /// Immediately silences the voice; subsequent render calls emit zeros.
    pub fn stop_immediately(&mut self) {
        self.buffer.clear();
        self.release_left = 0;
        self.release_total = 0;
        self.finished = true;
    }

    /// True after a hard stop, after a release fade completes, or when a
    /// non-looping source has no frames left to produce.
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// Restarts from the cached starting frame, clearing FIFO, interpolation
    /// phase, release fade and hard-stop state. Pitch/gain/corrections persist.
    pub fn retrigger(&mut self) {
        self.looper.reset();
        self.clear_stream_state();
    }

    /// Alias for [`Voice::retrigger`].
    pub fn reset(&mut self) {
        self.retrigger();
    }

    /// Pulls decoded frames from the looper until at least `needed` are queued.
    fn fill_to(&mut self, needed: usize) {
        while self.buffer.len() < needed && !self.source_eof {
            let got = self.looper.read(PULL_FRAMES, &mut self.scratch);
            if got == 0 {
                self.source_eof = true;
                break;
            }
            if self.source_channels == 1 {
                for &sample in &self.scratch[..got] {
                    self.buffer.push_back([sample, sample]);
                }
            } else {
                for frame in self.scratch[..got * 2].chunks_exact(2) {
                    self.buffer.push_back([frame[0], frame[1]]);
                }
            }
            if got < PULL_FRAMES {
                self.source_eof = true;
            }
        }
    }

    /// Renders interleaved raw PCM resampled to stereo output buffers.
    ///
    /// Both output slices are zero-filled first. Processing stops at the shorter
    /// slice; the returned count is the number of output frames produced before
    /// finishing (equal to the shorter length while still playing / looping).
    /// Any unwritten or exhausted frames stay zero.
    pub fn render_stereo(&mut self, left: &mut [f32], right: &mut [f32]) -> usize {
        left.fill(0.0);
        right.fill(0.0);
        let frames = left.len().min(right.len());
        if frames == 0 || self.finished {
            return 0;
        }
        let step = self.playback_ratio();
        let gain = self.linear_gain();
        let mut produced = 0usize;
        for index in 0..frames {
            if self.finished {
                break;
            }
            let source_index = self.position.floor() as usize;
            self.fill_to(source_index.saturating_add(2));
            if source_index >= self.buffer.len() {
                self.finished = true;
                break;
            }
            let fraction = self.position - source_index as f64;
            let current = self.buffer[source_index];
            let next = if source_index + 1 < self.buffer.len() {
                self.buffer[source_index + 1]
            } else {
                [0.0, 0.0]
            };
            let mut sample_left =
                (f64::from(current[0]) + f64::from(next[0] - current[0]) * fraction) as f32;
            let mut sample_right =
                (f64::from(current[1]) + f64::from(next[1] - current[1]) * fraction) as f32;

            let mut envelope = 1.0_f32;
            if self.release_total != 0 {
                envelope = if self.release_total <= 1 {
                    0.0
                } else {
                    (self.release_left.saturating_sub(1)) as f32
                        / (self.release_total - 1) as f32
                };
                self.release_left = self.release_left.saturating_sub(1);
            }
            sample_left *= gain * envelope;
            sample_right *= gain * envelope;
            left[index] = sample_left;
            right[index] = sample_right;
            produced += 1;

            self.position += step;
            let consume = self.position.floor() as usize;
            if consume != 0 {
                let drop_count = consume.min(self.buffer.len());
                for _ in 0..drop_count {
                    self.buffer.pop_front();
                }
                self.position -= drop_count as f64;
            }

            if self.release_total != 0 && self.release_left == 0 {
                self.finished = true;
            }
        }
        produced
    }

    /// Alias for [`Voice::render_stereo`].
    pub fn render(&mut self, out_l: &mut [f32], out_r: &mut [f32]) -> usize {
        self.render_stereo(out_l, out_r)
    }
}

impl SampleData {
    /// Creates a stereo voice at `output_sample_rate` Hz from this decoded sample.
    pub fn voice(&self, output_sample_rate: u32) -> Result<Voice> {
        Voice::new(self, output_sample_rate)
    }

    /// Creates a voice preloaded with a `<Wave>`'s pitch/gain corrections.
    pub fn voice_with_wave(&self, output_sample_rate: u32, wave: &Wave) -> Result<Voice> {
        Voice::from_wave(self, output_sample_rate, wave)
    }
}

fn release_frames_for(output_rate: u32) -> usize {
    let numerator = u64::from(output_rate) * RELEASE_MICROS + 999_999;
    ((numerator / 1_000_000) as usize).max(2)
}
