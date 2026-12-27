//! LINE-IN capture, DSP and monitor path for GP Studio.
//!
//! The module is split in two layers:
//! * pure DSP (EnvelopeFollower, noise gate, limiter, ring buffer, resampler,
//!   LineInShared) which is deterministic and unit tested without any audio
//!   hardware;
//! * cpal capture-stream ownership (LineInInput, generic input callback) which
//!   only feeds mono frames into the shared DSP state.
//!
//! This is a Rust/cpal reconstruction of the AMAudio LINE-IN building blocks
//! documented in analysis/notes/linein-audio.md. Known approximations:
//! * cpal opens an input-only stream; the existing RustySynth output stream is
//!   kept and the monitored signal is summed into its output callback (AMAudio
//!   uses one full-duplex PortAudio stream).
//! * multi-channel input is folded to mono by following the strongest channel
//!   at each frame. A single instrument on input 2 keeps its full level, and
//!   opposite-phase channels cannot cancel each other.
//! * the limiter peaks over the current output callback block instead of
//!   AMAudio's historical max window; it only runs while monitoring is enabled
//!   so that turning monitoring off leaves the RustySynth output untouched.
//! * sample-rate conversion uses a streaming linear interpolator in the input
//!   callback when device and output rates differ.
//! * the noise gate is the memoryless per-sample dB threshold from the
//!   reverse-engineered NoiseGate::process (no attack/hold smoothing).

use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, Stream, StreamConfig};

/// Nominal envelope follower attack time (milliseconds), as in AMAudio.
pub const ENVELOPE_ATTACK_MS: f32 = 10.0;
/// Nominal envelope follower release time (milliseconds), as in AMAudio.
pub const ENVELOPE_RELEASE_MS: f32 = 500.0;
/// Default noise-gate threshold in dBFS.
pub const DEFAULT_GATE_THRESHOLD_DB: f32 = -60.0;
/// Default limiter ceiling in linear full-scale units.
pub const DEFAULT_LIMITER_THRESHOLD: f32 = 0.95;
/// Lowest gain shown by the LINE-IN UI sliders (dB).
pub const GAIN_MIN_DB: f32 = -40.0;
/// Highest gain shown by the LINE-IN UI sliders (dB).
pub const GAIN_MAX_DB: f32 = 24.0;
/// Upper bound for programmatic linear gain values (about +36 dB).
const MAX_LINEAR_GAIN: f32 = 64.0;
/// Fraction of the output sample rate stored in the input ring buffer.
const RING_SECONDS: f64 = 0.75;

/// Convert a decibel gain value to a linear multiplier: 10^(dB/20).
pub fn db_to_linear(db: f32) -> f32 {
    10.0f32.powf(db / 20.0)
}

/// Convert a linear multiplier to dB. Zero (and negative/non-finite input)
/// maps to negative infinity.
pub fn linear_to_db(linear: f32) -> f32 {
    if linear > 0.0 && linear.is_finite() {
        20.0 * linear.log10()
    } else if linear == f32::INFINITY {
        f32::INFINITY
    } else {
        f32::NEG_INFINITY
    }
}

/// Scalar parameters of the LINE-IN path. Gains are linear multipliers; the UI
/// converts its dB sliders with db_to_linear.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineInParams {
    /// Monitor input through the output stream. Defaults to false (Larsen
    /// feedback prevention).
    pub monitor_enabled: bool,
    /// Linear input gain applied before metering and gating. Default 1.0.
    pub input_gain: f32,
    /// Linear monitor gain applied to the captured signal before summing it
    /// into the output. Default 1.0.
    pub output_gain: f32,
    /// Enable the per-sample noise gate. Default false.
    pub gate_enabled: bool,
    /// Noise-gate threshold in dBFS. Default -60 dB.
    pub gate_threshold_db: f32,
    /// Enable the output block limiter (only active while monitoring).
    /// Default true.
    pub limiter_enabled: bool,
    /// Linear limiter ceiling. Default 0.95.
    pub limiter_threshold: f32,
    /// Optional lane whose pedal chain, cabinet and fader process the
    /// monitored input. `None` keeps the original direct-to-master monitor.
    pub effect_track: Option<usize>,
}

impl Default for LineInParams {
    fn default() -> Self {
        Self {
            monitor_enabled: false,
            input_gain: 1.0,
            output_gain: 1.0,
            gate_enabled: false,
            gate_threshold_db: DEFAULT_GATE_THRESHOLD_DB,
            limiter_enabled: true,
            limiter_threshold: DEFAULT_LIMITER_THRESHOLD,
            effect_track: None,
        }
    }
}

impl LineInParams {
    /// Keep every value in a safe, finite range. Called before parameters are
    /// stored so a bad programmatic write cannot poison the audio callback.
    pub fn sanitized(self) -> Self {
        fn finite_or(value: f32, fallback: f32) -> f32 {
            if value.is_finite() { value } else { fallback }
        }
        Self {
            monitor_enabled: self.monitor_enabled,
            input_gain: finite_or(self.input_gain, 1.0).clamp(0.0, MAX_LINEAR_GAIN),
            output_gain: finite_or(self.output_gain, 1.0).clamp(0.0, MAX_LINEAR_GAIN),
            gate_enabled: self.gate_enabled,
            gate_threshold_db: finite_or(self.gate_threshold_db, DEFAULT_GATE_THRESHOLD_DB)
                .clamp(-120.0, 0.0),
            limiter_enabled: self.limiter_enabled,
            limiter_threshold: finite_or(self.limiter_threshold, DEFAULT_LIMITER_THRESHOLD)
                .clamp(0.01, 1.0),
            effect_track: self.effect_track,
        }
    }
}

fn envelope_coefficient(sample_rate: f32, milliseconds: f32) -> f32 {
    // AMAudio: powf(0.01, 1 / (rate * ms * 0.001)). Guard non-positive times
    // so the coefficient stays in (0, 1).
    let rate = sample_rate.max(1.0);
    let ms = milliseconds.max(0.001);
    0.01f32.powf(1.0 / (rate * ms * 0.001))
}

/// Rectifying first-order envelope follower with a fast attack coefficient
/// and a slow release coefficient (10 ms / 500 ms by default).
#[derive(Clone, Copy, Debug)]
pub struct EnvelopeFollower {
    attack_coef: f32,
    release_coef: f32,
    env: f32,
}

impl EnvelopeFollower {
    /// attack_ms and release_ms are time constants in milliseconds.
    pub fn new(sample_rate: u32, attack_ms: f32, release_ms: f32) -> Self {
        let rate = sample_rate.max(1) as f32;
        Self {
            attack_coef: envelope_coefficient(rate, attack_ms),
            release_coef: envelope_coefficient(rate, release_ms),
            env: 0.0,
        }
    }

    /// Feed one sample (the follower rectifies it with abs) and return the new
    /// envelope. Uses the attack coefficient while the rectified value is above
    /// the current envelope, otherwise the release coefficient.
    pub fn update(&mut self, value: f32) -> f32 {
        let mean = if value.is_finite() { value.abs() } else { 0.0 };
        let coef = if mean > self.env { self.attack_coef } else { self.release_coef };
        self.env = (self.env - mean) * coef + mean;
        if self.env < 0.0 { 0.0 } else { self.env }
    }

    /// Clear the stored level to zero.
    pub fn reset(&mut self) {
        self.env = 0.0;
    }
}

/// Linear magnitude threshold for a dBFS gate setting: `10^(db/20)`.
/// Precomputing this once is bit-equivalent to comparing
/// `20*log10(|sample|) < db` per sample but deletes a transcendental per
/// captured sample (~48k/s on the input thread).
pub fn gate_linear_threshold(threshold_db: f32) -> f32 {
    10f32.powf(threshold_db / 20.0)
}

/// Memoryless noise gate: output the original sample only when its magnitude
/// is at or above the LINEAR threshold; otherwise 0.
pub fn noise_gate_sample(sample: f32, threshold_linear: f32) -> f32 {
    if !sample.is_finite() || sample.abs() < threshold_linear {
        0.0
    } else {
        sample
    }
}

/// Gain factor for a block with the given absolute peak: threshold / peak
/// when the peak exceeds the ceiling, otherwise unity.
pub fn limiter_gain_for_peak(peak: f32, threshold: f32) -> f32 {
    if peak.is_finite() && threshold > 0.0 && peak > threshold {
        threshold / peak
    } else {
        1.0
    }
}

/// Follow the input channel carrying the larger instantaneous magnitude.
/// Non-finite values are ignored; ties keep the earlier channel. Used by both
/// ASIO and Windows shared capture so a guitar on any physical input reaches
/// the mono LINE-IN path without a phase-cancelling channel sum.
pub(crate) fn stronger_input_sample(current: f32, candidate: f32) -> f32 {
    if candidate.is_finite() && candidate.abs() > current.abs() {
        candidate
    } else {
        current
    }
}

/// Scale a whole block by one gain so its absolute peak does not exceed
/// threshold. Low-level blocks are left bit-identical.
#[allow(dead_code)] // pure mono helper covered by tests; the stereo callback shares one gain via limiter_gain_for_peak
pub fn limit_block(samples: &mut [f32], threshold: f32) {
    let peak = samples.iter().fold(0.0f32, |acc, s| acc.max(s.abs()));
    let gain = limiter_gain_for_peak(peak, threshold);
    if gain < 1.0 {
        for sample in samples.iter_mut() {
            *sample *= gain;
        }
    }
}

/// Fixed-capacity FIFO of mono samples. Writing into a full ring drops the
/// oldest sample and keeps the newest capacity samples.
///
/// Capacity is rounded up to a power of two so the per-sample index wraps
/// with a mask instead of a `%` division (this runs per captured and per
/// monitored sample on audio threads).
struct RingBuffer {
    buf: Vec<f32>,
    head: usize,
    len: usize,
    cap: usize,
    mask: usize,
}

impl RingBuffer {
    fn new(capacity: usize) -> Self {
        let cap = capacity.max(1).next_power_of_two();
        Self { buf: vec![0.0; cap], head: 0, len: 0, cap, mask: cap - 1 }
    }

    fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }

    fn push(&mut self, sample: f32) {
        if self.len == self.cap {
            // Overwrite the oldest sample and advance the read cursor.
            self.buf[self.head] = sample;
            self.head = (self.head + 1) & self.mask;
        } else {
            let index = (self.head + self.len) & self.mask;
            self.buf[index] = sample;
            self.len += 1;
        }
    }

    fn pop(&mut self) -> Option<f32> {
        if self.len == 0 {
            return None;
        }
        let sample = self.buf[self.head];
        self.head = (self.head + 1) & self.mask;
        self.len -= 1;
        Some(sample)
    }
}

/// Streaming linear-interpolation resampler. step is input-rate /
/// output-rate: one output sample advances the input timeline by step
/// samples. Used only when the capture and output rates differ.
struct LinearResampler {
    step: f32,
    prev: f32,
    frac: f32,
    initialized: bool,
}

impl LinearResampler {
    fn new(step: f32) -> Self {
        Self {
            step: if step.is_finite() && step > 0.0 { step } else { 1.0 },
            prev: 0.0,
            frac: 0.0,
            initialized: false,
        }
    }

    fn reset(&mut self, step: f32) {
        *self = Self::new(step);
    }

    fn process(&mut self, sample: f32, emit: &mut impl FnMut(f32)) {
        if !self.initialized {
            self.prev = sample;
            self.initialized = true;
            self.frac = self.step;
            emit(sample);
            return;
        }
        // frac is the position of the next output sample in the interval
        // [prev, sample], measured in input samples. When it is below 1 the
        // output lies between the two most recent input samples.
        while self.frac < 1.0 {
            let interpolated = self.prev + (sample - self.prev) * self.frac;
            emit(interpolated);
            self.frac += self.step;
        }
        self.frac -= 1.0;
        self.prev = sample;
    }
}

/// State shared between the cpal capture callback, the cpal output callback
/// and UI-facing AudioEngine methods.
///
/// Lock order: the output callback holds the AudioState lock and then locks
/// this state once for the whole output block; the input callback locks only
/// this state, never AudioState, so the two orders cannot deadlock.
pub struct LineInShared {
    pub(crate) recording: Option<crate::recording::Tap>,
    params: LineInParams,
    /// `gate_linear_threshold(params.gate_threshold_db)`, cached at install
    /// time so the per-sample gate is a plain magnitude compare.
    gate_linear: f32,
    input_level: f32,
    output_level: f32,
    ring: RingBuffer,
    input_env: EnvelopeFollower,
    output_env: EnvelopeFollower,
    resampler: LinearResampler,
    input_rate: u32,
    output_rate: u32,
    stream_error: Option<String>,
    /// Whether the current output block already consumed the ring into an
    /// instrument lane (so finalize_output only limits/meters the final mix).
    block_routed_to_track: bool,
}

impl LineInShared {
    /// Create the shared state for an output stream running at output_rate.
    /// The ring holds about 0.75 seconds of output-rate mono samples.
    pub fn new(output_rate: u32) -> Self {
        let rate = output_rate.max(1);
        let capacity = ((rate as f64 * RING_SECONDS) as usize).max(1);
        Self {
            recording: None,
            params: LineInParams::default(),
            gate_linear: gate_linear_threshold(DEFAULT_GATE_THRESHOLD_DB),
            input_level: 0.0,
            output_level: 0.0,
            ring: RingBuffer::new(capacity),
            input_env: EnvelopeFollower::new(rate, ENVELOPE_ATTACK_MS, ENVELOPE_RELEASE_MS),
            output_env: EnvelopeFollower::new(rate, ENVELOPE_ATTACK_MS, ENVELOPE_RELEASE_MS),
            resampler: LinearResampler::new(1.0),
            input_rate: rate,
            output_rate: rate,
            stream_error: None,
            block_routed_to_track: false,
        }
    }

    pub fn params(&self) -> LineInParams {
        self.params
    }

    /// Install a full parameter set. Switching monitoring on or off clears the
    /// ring so stale captured audio is not replayed.
    pub fn set_params(&mut self, params: LineInParams) {
        let sanitized = params.sanitized();
        if sanitized.monitor_enabled != self.params.monitor_enabled
            || sanitized.effect_track != self.params.effect_track
        {
            self.ring.clear();
        }
        self.params = sanitized;
        self.gate_linear = gate_linear_threshold(sanitized.gate_threshold_db);
    }

    pub fn set_monitor(&mut self, enabled: bool) {
        let mut params = self.params;
        params.monitor_enabled = enabled;
        self.set_params(params);
    }

    pub fn set_input_gain(&mut self, gain: f32) {
        let mut params = self.params;
        params.input_gain = gain;
        self.set_params(params);
    }

    pub fn set_output_gain(&mut self, gain: f32) {
        let mut params = self.params;
        params.output_gain = gain;
        self.set_params(params);
    }

    pub fn set_gate(&mut self, enabled: bool, threshold_db: f32) {
        let mut params = self.params;
        params.gate_enabled = enabled;
        params.gate_threshold_db = threshold_db;
        self.set_params(params);
    }

    pub fn set_limiter(&mut self, enabled: bool, threshold: f32) {
        let mut params = self.params;
        params.limiter_enabled = enabled;
        params.limiter_threshold = threshold;
        self.set_params(params);
    }

    /// Route monitoring through one loaded track lane, or `None` for direct.
    pub fn set_effect_track(&mut self, lane: Option<usize>) {
        let mut params = self.params;
        params.effect_track = lane;
        self.set_params(params);
    }

    pub fn input_level(&self) -> f32 {
        self.input_level
    }

    pub fn output_level(&self) -> f32 {
        self.output_level
    }

    /// Capture rate currently feeding the resampler (diagnostics/runtime info).
    pub fn input_rate(&self) -> u32 {
        self.input_rate
    }

    /// Captured frames waiting for the output callback (diagnostics/tests).
    pub(crate) fn queued_input_frames(&self) -> usize {
        self.ring.len
    }

    pub fn stream_error(&self) -> Option<&str> {
        self.stream_error.as_deref()
    }

    /// Record an asynchronous input-driver notification for the panel.
    pub(crate) fn report_stream_error(&mut self, message: String) {
        self.interrupt_take();
        self.stream_error = Some(message);
    }

    fn interrupt_take(&mut self) {
        if let Some(tap) = &mut self.recording {
            tap.fault.get_or_insert("输入设备中断或采样率改变");
        }
    }

    /// Prepare for a capture stream running at input_rate: reset the input
    /// envelope and resampler, clear the ring and any stale stream error.
    pub(crate) fn prepare_input(&mut self, input_rate: u32) {
        self.interrupt_take();
        let input_rate = input_rate.max(1);
        let output_rate = self.output_rate.max(1);
        self.input_rate = input_rate;
        self.input_env = EnvelopeFollower::new(input_rate, ENVELOPE_ATTACK_MS, ENVELOPE_RELEASE_MS);
        self.input_level = 0.0;
        self.resampler.reset(input_rate as f32 / output_rate as f32);
        self.ring.clear();
        self.stream_error = None;
        self.block_routed_to_track = false;
    }

    /// Reset capture-side state when the input stream stops or fails to start.
    pub(crate) fn reset_input(&mut self) {
        self.interrupt_take();
        let output_rate = self.output_rate.max(1);
        self.input_rate = output_rate;
        self.input_env.reset();
        self.input_level = 0.0;
        self.resampler.reset(1.0);
        self.ring.clear();
        self.stream_error = None;
        self.block_routed_to_track = false;
    }

    /// One mono input frame: input gain -> input envelope meter -> optional
    /// noise gate -> resample if needed -> ring buffer.
    pub(crate) fn process_input_mono(&mut self, mono: f32) {
        let mono = if mono.is_finite() { mono } else { 0.0 };
        let params = self.params;
        let gained = mono * params.input_gain;
        // Record the native input clock independently of gate, monitor and playback.
        if let Some(tap) = &mut self.recording {
            tap.push(if gained.is_finite() { gained } else { 0.0 });
        }
        self.input_level = self.input_env.update(gained);
        let gated = if params.gate_enabled {
            noise_gate_sample(gained, self.gate_linear)
        } else {
            gained
        };
        if self.input_rate == self.output_rate {
            self.ring.push(gated);
        } else {
            // Split field borrows: the resampler emits zero or more linearly
            // interpolated output-rate samples into the ring.
            let resampler = &mut self.resampler;
            let ring = &mut self.ring;
            resampler.process(gated, &mut |sample| ring.push(sample));
        }
    }

    /// Consume one output-rate monitor block for a track effects insert.
    ///
    /// Returns the selected lane only when monitoring is on and `routable`
    /// accepts it. The captured samples are scaled by output gain before the
    /// lane so that control acts as input trim/drive into the pedal chain.
    /// When no lane accepts the block, nothing is consumed here and
    /// `finalize_output` falls back to the original direct monitor.
    pub(crate) fn read_monitor_block(&mut self, out: &mut [f32], routable: impl FnOnce(usize) -> bool) -> Option<usize> {
        self.block_routed_to_track = false;
        let params = self.params;
        if !params.monitor_enabled {
            return None;
        }
        let lane = params.effect_track?;
        if !routable(lane) {
            return None;
        }
        let gain = params.output_gain;
        for sample in out.iter_mut() {
            *sample = self.ring.pop().unwrap_or(0.0) * gain;
        }
        self.block_routed_to_track = true;
        Some(lane)
    }

    /// Finalize one output callback block (stereo scratch buffers, one value
    /// per frame). With monitoring disabled the audio buffers are left exactly
    /// as the synthesizer produced them; only the output meter is refreshed.
    /// With monitoring enabled the ring is drained at the output rate, scaled
    /// by output_gain and added equally to left/right, the optional limiter
    /// scales the whole mixed block by threshold / peak, and the block is
    /// clamped to [-1, 1] before the output envelope is updated.
    pub fn finalize_output(&mut self, left: &mut [f32], right: &mut [f32]) {
        let frames = left.len().min(right.len());
        let params = self.params;
        let already_in_mix = self.block_routed_to_track;
        self.block_routed_to_track = false;
        if !params.monitor_enabled {
            // Read-only pass: the legacy RustySynth signal is untouched.
            for i in 0..frames {
                let l = left[i].clamp(-1.0, 1.0);
                let r = right[i].clamp(-1.0, 1.0);
                self.output_level = self.output_env.update(0.5 * (l.abs() + r.abs()));
            }
            return;
        }
        if !already_in_mix {
            // Direct monitor: the instrument lane was not involved. A routed
            // block is already inside the master mix after its track fader,
            // cabinet and pan, so only the shared safety limiter/metering runs
            // below for both modes.
            let monitor_gain = params.output_gain;
            for i in 0..frames {
                let monitored = self.ring.pop().unwrap_or(0.0) * monitor_gain;
                left[i] += monitored;
                right[i] += monitored;
            }
        }
        if params.limiter_enabled {
            let mut peak = 0.0f32;
            for i in 0..frames {
                let l = left[i].abs();
                let r = right[i].abs();
                if l.is_finite() && l > peak {
                    peak = l;
                }
                if r.is_finite() && r > peak {
                    peak = r;
                }
            }
            let gain = limiter_gain_for_peak(peak, params.limiter_threshold);
            if gain < 1.0 {
                for i in 0..frames {
                    left[i] *= gain;
                    right[i] *= gain;
                }
            }
        }
        for i in 0..frames {
            left[i] = left[i].clamp(-1.0, 1.0);
            right[i] = right[i].clamp(-1.0, 1.0);
            self.output_level = self.output_env.update(0.5 * (left[i].abs() + right[i].abs()));
        }
    }
}

/// How AudioEngine::linein_start selects a capture device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LineInDevice {
    /// Preferred native ASIO driver on Windows, host default elsewhere.
    Default,
    /// Index into the list returned by `LineInInput::devices`.
    Index(usize),
    /// Exact display name from that unified list.
    Name(String),
}

impl From<usize> for LineInDevice {
    fn from(index: usize) -> Self {
        Self::Index(index)
    }
}

impl From<&str> for LineInDevice {
    fn from(name: &str) -> Self {
        Self::Name(name.to_string())
    }
}

impl From<String> for LineInDevice {
    fn from(name: String) -> Self {
        Self::Name(name)
    }
}

#[cfg(not(windows))]
struct DeviceList {
    names: Vec<String>,
    default_index: Option<usize>,
}

/// One selectable input backend behind a display name.
#[derive(Clone)]
enum InputSource {
    /// Windows shared capture device, selected by its cpal display name.
    Cpal(String),
    /// Installed native ASIO driver (not opened until selected).
    #[cfg(windows)]
    Asio(crate::asio_input::AsioDevice),
}

/// Some USB audio vendors publish a different product name for their native
/// ASIO driver than for their Windows endpoint. The Donner LiveJack is the
/// practical case on this machine: WASAPI sees `Line (4- Livejack Audio
/// Interface)`, while its TUSBAudio ASIO driver is registered as `Donner USB
/// Audio Device`. When Windows shared capture is already owned by our own
/// playback stream, that native driver is the full-duplex backend for the same
/// hardware. Keep the alias table explicit rather than guessing from arbitrary
/// driver names.
#[cfg(windows)]
fn shared_asio_alias(shared_name: &str, asio_name: &str) -> bool {
    let shared = shared_name.to_ascii_lowercase();
    let asio = asio_name.to_ascii_lowercase();
    shared.contains("livejack") && asio.contains("donner")
}

/// Live transport details shown beneath the input selector. ASIO values come
/// from the driver; shared inputs report what the OS endpoint exposes.
#[derive(Clone, Debug, PartialEq)]
pub struct LineInRuntimeInfo {
    pub is_asio: bool,
    /// Driver-reported name while native ASIO is active.
    pub driver: Option<String>,
    pub input_rate: u32,
    pub input_channels: u32,
    pub buffer_frames: Option<u32>,
    pub reported_latency_ms: Option<f32>,
}

enum ActiveCapture {
    Shared(Stream),
    #[cfg(windows)]
    Asio(crate::asio_input::AsioInput),
}

/// Human-readable device name (cpal 0.18 exposes names via description()).
fn device_name(device: &cpal::Device) -> Result<String, cpal::Error> {
    device.description().map(|description| description.name().to_string())
}

/// Enumerate the default host's input devices and locate the default one by
/// name. Devices whose name cannot be read are skipped.
#[cfg(not(windows))]
fn enumerate_input_devices() -> DeviceList {
    let host = cpal::default_host();
    let default_name = host.default_input_device().and_then(|device| device_name(&device).ok());
    let mut names = Vec::new();
    let mut default_index = None;
    if let Ok(devices) = host.input_devices() {
        for device in devices {
            let Ok(name) = device_name(&device) else { continue };
            if default_index.is_none() && default_name.as_deref() == Some(name.as_str()) {
                default_index = Some(names.len());
            }
            names.push(name);
        }
    }
    DeviceList { names, default_index }
}

/// Owns the optional cpal input stream (dropping or pausing the stream stops
/// capture) and the cached device list. Kept outside AudioState so the audio
/// callback never needs to lock this manager.
pub struct LineInInput {
    capture: Option<ActiveCapture>,
    /// Parallel to `devices`: what to open when a display entry is picked.
    sources: Vec<InputSource>,
    /// Shared snapshot of the cached display names. The panel polls this every
    /// repaint while LINE-IN is open; an `Arc` slice makes that a refcount
    /// bump instead of a deep `Vec<String>` clone per frame.
    devices: Arc<[String]>,
    default_device: Option<usize>,
    runtime_info: Option<LineInRuntimeInfo>,
    loaded: bool,
    error: Option<String>,
}

#[cfg(windows)]
fn preferred_asio(names: &[String]) -> Option<usize> {
    // The LiveJack registers under Donner. Prefer the hardware driver over
    // generic bridges, which may be configured to use the desktop microphone.
    names.iter().position(|s| s.eq_ignore_ascii_case("ASIO · Donner USB Audio Device"))
        .or_else(|| names.iter().position(|s| {
            let name = s.to_ascii_lowercase();
            !["asio4all", "flexasio", "generic low latency", "fl studio asio"]
                .iter().any(|bridge| name.contains(bridge))
        }))
}

impl LineInInput {
    pub fn new() -> Self {
        Self {
            capture: None,
            sources: Vec::new(),
            devices: Arc::from(Vec::new().as_slice()),
            default_device: None,
            runtime_info: None,
            loaded: false,
            error: None,
        }
    }

    /// Cached input device names; enumerates on first use.
    pub fn devices(&mut self) -> Arc<[String]> {
        if !self.loaded {
            return self.refresh_devices();
        }
        Arc::clone(&self.devices)
    }

    pub fn default_device(&self) -> Option<usize> {
        self.default_device
    }

    /// Windows LINE-IN exposes ASIO drivers only. In particular an empty
    /// registry must not turn index 0 into the Windows default microphone.
    pub fn refresh_devices(&mut self) -> Arc<[String]> {
        #[cfg(windows)]
        {
            let drivers = crate::asio_input::enumerate_devices();
            self.devices = drivers.iter().map(|d| d.display_name()).collect();
            self.default_device = preferred_asio(&self.devices);
            self.sources = drivers.into_iter().map(InputSource::Asio).collect();
        }
        #[cfg(not(windows))]
        {
            let list = enumerate_input_devices();
            self.sources = list.names.iter().cloned().map(InputSource::Cpal).collect();
            self.devices = list.names.into();
            self.default_device = list.default_index;
        }
        self.loaded = true;
        Arc::clone(&self.devices)
    }

    /// Transport details for the active input session.
    pub fn runtime_info(&self) -> Option<LineInRuntimeInfo> {
        self.runtime_info.clone()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn is_running(&self) -> bool {
        self.capture.is_some()
    }

    /// Stop and drop the capture stream, then clear capture-side DSP state.
    pub fn stop(&mut self, shared: &Arc<Mutex<LineInShared>>) {
        if let Some(capture) = self.capture.take() {
            match capture {
                ActiveCapture::Shared(stream) => {
                    let _ = stream.pause();
                    drop(stream);
                }
                #[cfg(windows)]
                ActiveCapture::Asio(opened) => drop(opened),
            }
        }
        if let Ok(mut guard) = shared.lock() {
            guard.reset_input();
        }
        self.runtime_info = None;
        self.error = None;
    }

    /// Open and start an input stream. Any previous stream is stopped first.
    /// Every failure is returned as a readable message and stored for the UI.
    pub fn start(
        &mut self,
        shared: &Arc<Mutex<LineInShared>>,
        selector: LineInDevice,
        #[cfg(windows)] renderer: Option<crate::asio_input::AsioRenderer>,
    ) -> Result<(), String> {
        self.stop(shared);
        if !self.loaded {
            self.refresh_devices();
        }
        let result = self.resolve_source(selector).and_then(|source| {
            #[cfg(windows)]
            { self.open_and_play(shared, source, renderer) }
            #[cfg(not(windows))]
            { self.open_and_play(shared, source) }
        });
        match result {
            Ok((capture, info)) => {
                self.capture = Some(capture);
                self.runtime_info = Some(info);
                self.error = None;
                Ok(())
            }
            Err(message) => {
                if let Ok(mut guard) = shared.lock() {
                    guard.reset_input();
                }
                self.runtime_info = None;
                self.error = Some(message.clone());
                Err(message)
            }
        }
    }

    /// Whether this selector resolves to a native ASIO driver (as opposed to a Windows shared endpoint).
    pub fn selector_uses_asio(&mut self, selector: &LineInDevice) -> bool {
        if !self.loaded {
            self.refresh_devices();
        }
        #[cfg(windows)]
        { matches!(self.resolve_source(selector.clone()), Ok(InputSource::Asio(_))) }
        #[cfg(not(windows))]
        { let _ = selector; false }
    }

    fn resolve_source(&self, selector: LineInDevice) -> Result<InputSource, String> {
        let pick = |index: usize| self.sources.get(index).cloned();
        match selector {
            LineInDevice::Default => self
                .default_device
                .and_then(pick)
                .ok_or_else(|| "没有默认输入，请手动选择驱动".to_string()),
            LineInDevice::Index(index) => pick(index).ok_or_else(|| format!("输入设备索引 {index} 不存在，请刷新设备列表")),
            LineInDevice::Name(wanted) => {
                if let Some(index) = self.devices.iter().position(|name| name == &wanted) {
                    if let Some(source) = pick(index) {
                        return Ok(source);
                    }
                }
                Err(format!("未找到输入设备 {wanted}，请刷新列表"))
            }
        }
    }

    /// Native ASIO alternative for a Windows shared endpoint that cannot be
    /// opened alongside our playback stream. Only called after a resource-in-
    /// use failure, so ordinary microphones keep their existing shared path.
    #[cfg(windows)]
    pub fn full_duplex_fallback(&self, selector: &LineInDevice) -> Option<LineInDevice> {
        let InputSource::Cpal(shared_name) = self.resolve_source(selector.clone()).ok()? else {
            return None;
        };
        self.sources.iter().find_map(|source| match source {
            InputSource::Asio(device) if shared_asio_alias(&shared_name, &device.name) => {
                Some(LineInDevice::Name(device.display_name()))
            }
            _ => None,
        })
    }

    #[cfg_attr(not(windows), allow(unused_variables))]
    fn open_and_play(
        &self,
        shared: &Arc<Mutex<LineInShared>>,
        source: InputSource,
        #[cfg(windows)] renderer: Option<crate::asio_input::AsioRenderer>,
    ) -> Result<(ActiveCapture, LineInRuntimeInfo), String> {
        match source {
            InputSource::Cpal(wanted) => {
                let host = cpal::default_host();
                let devices = host.input_devices().map_err(|e| format!("枚举输入设备失败：{e}"))?;
                let mut picked = None;
                for device in devices {
                    if let Ok(name) = device_name(&device) {
                        if name == wanted {
                            picked = Some((device, name));
                            break;
                        }
                    }
                }
                let (device, name) = picked.ok_or_else(|| format!("找不到输入设备「{wanted}」，请刷新设备列表"))?;
                let supported = device
                    .default_input_config()
                    .map_err(|e| format!("输入设备「{name}」没有可用的默认输入配置：{e}"))?;
                let format = supported.sample_format();
                let config: StreamConfig = supported.into();
                let input_rate = config.sample_rate;
                let channels = config.channels;
                if input_rate == 0 || channels == 0 {
                    return Err(format!("输入设备「{name}」返回了无效的默认配置"));
                }
                {
                    let mut guard = shared.lock().map_err(|_| "LINE-IN 共享状态锁不可用".to_string())?;
                    guard.prepare_input(input_rate);
                }
                let built = match format {
                    SampleFormat::F32 => build_input::<f32>(&device, &config, Arc::clone(shared)),
                    SampleFormat::I16 => build_input::<i16>(&device, &config, Arc::clone(shared)),
                    SampleFormat::U16 => build_input::<u16>(&device, &config, Arc::clone(shared)),
                    SampleFormat::I32 => build_input::<i32>(&device, &config, Arc::clone(shared)),
                    other => Err(format!("不支持的输入样本格式 {other:?}（支持 F32 / I16 / U16 / I32）")),
                };
                let stream = built?;
                stream.play().map_err(|e| format!("启动输入流失败：{e}"))?;
                let info = LineInRuntimeInfo {
                    is_asio: false,
                    driver: None,
                    input_rate,
                    input_channels: channels as u32,
                    buffer_frames: None,
                    reported_latency_ms: None,
                };
                Ok((ActiveCapture::Shared(stream), info))
            }
            #[cfg(windows)]
            InputSource::Asio(device) => {
                let desired_rate = shared
                    .lock()
                    .map(|guard| guard.output_rate)
                    .unwrap_or(48_000);
                let opened = crate::asio_input::AsioInput::open(&device, desired_rate, Arc::clone(shared), renderer)?;
                let asio = &opened.info;
                let info = LineInRuntimeInfo {
                    is_asio: true,
                    driver: Some(asio.driver.clone()),
                    input_rate: asio.sample_rate,
                    input_channels: asio.hardware_inputs.max(1) as u32,
                    buffer_frames: Some(asio.buffer_frames),
                    reported_latency_ms: Some(asio.capture_latency_ms()),
                };
                Ok((ActiveCapture::Asio(opened), info))
            }
        }
    }
}

/// Build a typed cpal input stream. Interleaved multi-channel samples are
/// converted to mono f32 by following the strongest channel of each frame, then handed
/// to LineInShared::process_input_mono.
fn build_input<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    shared: Arc<Mutex<LineInShared>>,
) -> Result<Stream, String>
where
    T: SizedSample + 'static,
    f32: FromSample<T>,
{
    let channels = config.channels.max(1) as usize;
    let error_shared = Arc::clone(&shared);
    let stream = device
        .build_input_stream(
            config.clone(),
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                let frames = data.len() / channels;
                if frames == 0 {
                    return;
                }
                let Ok(mut guard) = shared.lock() else { return };
                for frame in 0..frames {
                    let base = frame * channels;
                    let mut selected = 0.0f32;
                    for c in 0..channels {
                        let value: f32 = <f32 as FromSample<T>>::from_sample_(data[base + c]);
                        selected = stronger_input_sample(selected, value);
                    }
                    guard.process_input_mono(selected);
                }
            },
            move |err| {
                let message = format!("输入流错误：{err}");
                eprintln!("line-in {message}");
                if let Ok(mut guard) = error_shared.lock() {
                    guard.report_stream_error(message);
                }
            },
            None,
        )
        .map_err(|e| format!("打开输入流失败：{e}"))?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_db_conversion_matches_reference_values() {
        assert!((db_to_linear(0.0) - 1.0).abs() < 1e-6);
        assert!((db_to_linear(6.0) - 1.995262).abs() < 1e-4);
        assert!((db_to_linear(-6.0) - 0.5011872).abs() < 1e-5);
        assert!((db_to_linear(GAIN_MAX_DB) - 15.848932).abs() < 1e-3);
        assert!((db_to_linear(GAIN_MIN_DB) - 0.01).abs() < 1e-6);
        assert!((linear_to_db(1.0)).abs() < 1e-6);
        assert!((linear_to_db(2.0) - 6.0206).abs() < 1e-3);
        let round_trip = linear_to_db(db_to_linear(12.5));
        assert!((round_trip - 12.5).abs() < 1e-4, "round trip {round_trip}");
        assert!(linear_to_db(0.0).is_infinite() && linear_to_db(0.0) < 0.0);
    }

    #[test]
    fn envelope_attacks_and_releases_monotonically_toward_target() {
        let mut env = EnvelopeFollower::new(48_000, ENVELOPE_ATTACK_MS, ENVELOPE_RELEASE_MS);
        let expected_attack = 0.01f32.powf(1.0 / (48_000.0 * 10.0 * 0.001));
        let expected_release = 0.01f32.powf(1.0 / (48_000.0 * 500.0 * 0.001));
        assert!((env.attack_coef - expected_attack).abs() < 1e-6, "attack coefficient follows powf formula");
        assert!((env.release_coef - expected_release).abs() < 1e-6, "release coefficient follows powf formula");
        assert!(env.release_coef > env.attack_coef, "release must be slower than attack");

        // 10 ms = one nominal attack constant: env should be ~0.99 and rise
        // strictly at every step on the way there. Negative input checks abs().
        let mut previous = 0.0f32;
        for _ in 0..480 {
            let current = env.update(-1.0);
            assert!(current > previous, "attack must rise: previous={previous} current={current}");
            assert!(current <= 1.0 + 1e-6);
            previous = current;
        }
        assert!((previous - 0.99).abs() < 0.005, "after 10 ms attack env≈0.99, got {previous}");

        // Continue far beyond one time constant; the envelope approaches 1 and
        // never overshoots it.
        for _ in 0..4_800 {
            let current = env.update(1.0);
            assert!(current >= previous, "attack must not fall while driven");
            assert!(current <= 1.0 + 1e-6, "attack must not overshoot");
            previous = current;
        }
        assert!(previous > 0.999, "attack converges to the target, got {previous}");
        let peak = previous;

        // Release toward zero: one 500 ms constant leaves 1% of the start.
        let mut previous = peak;
        for _ in 0..24_000 {
            let current = env.update(0.0);
            assert!(current < previous, "release must fall: previous={previous} current={current}");
            assert!(current >= 0.0);
            previous = current;
        }
        let ratio = previous / peak;
        assert!((ratio - 0.01).abs() < 0.001, "after 10 ms attack / 500 ms release, residual ratio={ratio}");

        // A long silence decays to (almost) zero.
        for _ in 0..240_000 {
            previous = env.update(0.0);
        }
        assert!(previous < 1e-5, "release approaches zero, got {previous}");
    }

    #[test]
    fn envelope_reset_clears_the_level() {
        let mut env = EnvelopeFollower::new(44_100, ENVELOPE_ATTACK_MS, ENVELOPE_RELEASE_MS);
        for _ in 0..500 {
            env.update(0.5);
        }
        assert!(env.env > 0.0);
        env.reset();
        assert_eq!(env.env, 0.0);
    }

    #[test]
    fn noise_gate_silences_below_threshold_and_preserves_above() {
        let threshold = gate_linear_threshold(-60.0); // 0.001
        assert_eq!(noise_gate_sample(0.0005, threshold), 0.0, "-66 dB is gated out");
        assert_eq!(noise_gate_sample(-0.0005, threshold), 0.0, "negative low-level sample is gated");
        assert_eq!(noise_gate_sample(0.0, threshold), 0.0, "digital silence is gated");
        let above = 0.0015; // about -56.5 dB
        assert_eq!(noise_gate_sample(above, threshold), above, "sample above threshold is kept unchanged");
        let negative = -0.25;
        assert_eq!(noise_gate_sample(negative, threshold), negative, "negative sample above threshold keeps sign");
        assert_eq!(noise_gate_sample(f32::NAN, threshold), 0.0, "non-finite input is gated");
    }

    #[test]
    fn limiter_scales_peak_to_threshold_and_leaves_low_levels_unchanged() {
        let mut block = [0.5f32, -1.5, 0.75];
        let expected_gain = 0.95 / 1.5;
        limit_block(&mut block, 0.95);
        assert!((block[1] - (-0.95)).abs() < 1e-6, "peak 1.5 becomes 0.95, got {}", block[1]);
        assert!((block[0] - 0.5 * expected_gain).abs() < 1e-6, "whole block is scaled uniformly");
        assert!((block[2] - 0.75 * expected_gain).abs() < 1e-6);
        let peak = block.iter().fold(0.0f32, |a, s| a.max(s.abs()));
        assert!((peak - 0.95).abs() < 1e-6);

        let low = [0.1f32, -0.2, 0.3];
        let mut untouched = low;
        limit_block(&mut untouched, 0.95);
        assert_eq!(untouched, low, "low-level block stays bit-identical");
        assert_eq!(limiter_gain_for_peak(0.5, 0.95), 1.0);
    }

    #[test]
    fn ring_buffer_reads_in_order_and_overwrites_oldest_when_full() {
        let mut ring = RingBuffer::new(4);
        assert_eq!(ring.pop(), None, "empty ring yields no sample");
        for value in [1.0f32, 2.0, 3.0] {
            ring.push(value);
        }
        assert_eq!(ring.len, 3);
        assert_eq!(ring.pop(), Some(1.0));
        ring.push(4.0);
        ring.push(5.0);
        assert_eq!(ring.len, 4, "ring is full");
        // Newest four samples are 2,3,4,5; pushing 6 overwrites 2.
        ring.push(6.0);
        assert_eq!(ring.len, 4, "capacity never grows");
        let drained: Vec<f32> = (0..4).filter_map(|_| ring.pop()).collect();
        assert_eq!(drained, vec![3.0, 4.0, 5.0, 6.0], "oldest samples are dropped first");
        assert_eq!(ring.pop(), None);
        ring.push(7.0);
        assert_eq!(ring.pop(), Some(7.0), "ring stays usable after draining");
        ring.clear();
        assert_eq!(ring.pop(), None);
    }

    #[test]
    fn linear_resampler_interpolates_up_and_down() {
        let mut up = LinearResampler::new(0.5); // 24 kHz -> 48 kHz
        let mut upsampled = Vec::new();
        for i in 0..5 {
            up.process(i as f32, &mut |sample| upsampled.push(sample));
        }
        assert_eq!(upsampled.len(), 8);
        let expected_up = [0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5];
        for (got, want) in upsampled.iter().zip(expected_up) {
            assert!((got - want).abs() < 1e-5, "upsampled {got} vs {want}");
        }

        let mut down = LinearResampler::new(2.0); // 96 kHz -> 48 kHz
        let mut downsampled = Vec::new();
        for i in 0..8 {
            down.process(i as f32, &mut |sample| downsampled.push(sample));
        }
        assert_eq!(downsampled.len(), 4);
        let expected_down = [0.0, 2.0, 4.0, 6.0];
        for (got, want) in downsampled.iter().zip(expected_down) {
            assert!((got - want).abs() < 1e-5, "downsampled {got} vs {want}");
        }
    }

    #[test]
    fn input_gain_meter_gate_and_ring_chain() {
        let mut shared = LineInShared::new(48_000);
        shared.prepare_input(48_000);
        assert_eq!(shared.input_rate, 48_000);
        assert_eq!(shared.ring.cap, 65_536, "ring holds >= 0.75 s at 48 kHz (next pow2)");
        shared.set_params(LineInParams {
            input_gain: 2.0,
            gate_enabled: true,
            gate_threshold_db: -20.0,
            ..Default::default()
        });
        shared.process_input_mono(0.002); // gained 0.004 (-48 dB): below gate
        let low_meter = shared.input_level();
        shared.process_input_mono(0.25); // gained 0.5 (-6 dB): passes gate
        let high_meter = shared.input_level();
        assert!(low_meter > 0.0 && low_meter < 0.01, "input meter sees post-gain signal before gate: {low_meter}");
        assert!(high_meter > low_meter, "meter rises with the louder sample");
        assert_eq!(shared.ring.pop(), Some(0.0), "gated sample becomes zero in the ring");
        assert_eq!(shared.ring.pop(), Some(0.5), "passing sample keeps input gain");
        assert_eq!(shared.ring.pop(), None);
    }

    #[test]
    fn monitor_off_leaves_audio_buffers_bit_identical() {
        let mut shared = LineInShared::new(48_000);
        shared.prepare_input(48_000);
        // Defaults: monitor off, limiter on, gate off, gains 1.0.
        assert!(!shared.params().monitor_enabled);
        assert!(shared.params().limiter_enabled);
        for value in [0.25f32, -0.75, 1.0] {
            shared.process_input_mono(value);
        }
        let mut left = vec![0.5f32, -0.99, 1.2];
        let mut right = vec![0.1f32, 0.0, -0.3];
        let left_before = left.clone();
        let right_before = right.clone();
        shared.finalize_output(&mut left, &mut right);
        assert_eq!(left, left_before, "left buffer must be untouched when monitor is off");
        assert_eq!(right, right_before, "right buffer must be untouched when monitor is off");
        assert!(shared.output_level() > 0.0, "output meter still follows the final output");
        assert_eq!(shared.ring.len, 3, "captured samples stay queued while monitor is off");
    }

    #[test]
    fn monitor_mix_applies_output_gain_to_both_channels() {
        let mut shared = LineInShared::new(48_000);
        shared.prepare_input(48_000);
        shared.set_params(LineInParams {
            monitor_enabled: true,
            output_gain: 2.0,
            limiter_enabled: false,
            ..Default::default()
        });
        assert_eq!(shared.ring.len, 0, "enabling monitor clears stale audio");
        shared.process_input_mono(0.25);
        shared.process_input_mono(-0.5);
        let mut left = vec![0.1f32, 0.0];
        let mut right = vec![-0.1f32, 0.2];
        shared.finalize_output(&mut left, &mut right);
        assert!((left[0] - 0.6).abs() < 1e-6, "left0 {}", left[0]);
        assert!((right[0] - 0.4).abs() < 1e-6, "right0 {}", right[0]);
        assert!((left[1] + 1.0).abs() < 1e-6, "left1 {}", left[1]);
        assert!((right[1] + 0.8).abs() < 1e-6, "right1 {}", right[1]);
        assert!(shared.output_level() > 0.0);
        // Ring is now empty: further frames receive silence from line-in.
        let mut l = vec![0.0f32];
        let mut r = vec![0.0f32];
        shared.finalize_output(&mut l, &mut r);
        assert_eq!(l[0], 0.0);
        assert_eq!(r[0], 0.0);
    }

    #[test]
    fn monitor_limiter_scales_the_whole_output_block() {
        let mut shared = LineInShared::new(48_000);
        // Enabling monitor clears the ring; empty pops contribute zero here.
        shared.set_params(LineInParams { monitor_enabled: true, ..Default::default() });
        let mut left = [1.5f32, 0.0];
        let mut right = [0.0f32, 0.1];
        shared.finalize_output(&mut left, &mut right);
        assert!((left[0] - 0.95).abs() < 1e-6, "peak 1.5 is limited to 0.95, got {}", left[0]);
        assert!(right[0].abs() < 1e-9, "zero stays zero");
        assert!(left[1].abs() < 1e-9);
        let expected = 0.1 * 0.95 / 1.5;
        assert!((right[1] - expected).abs() < 1e-6, "non-peak sample is scaled by the same block gain: {}", right[1]);

        let mut quiet = LineInShared::new(48_000);
        quiet.set_params(LineInParams { monitor_enabled: true, ..Default::default() });
        let mut ql = [0.4f32, -0.2];
        let mut qr = [0.0f32, 0.3];
        let ql_before = ql;
        let qr_before = qr;
        quiet.finalize_output(&mut ql, &mut qr);
        assert_eq!(ql, ql_before, "low-level block passes unchanged");
        assert_eq!(qr, qr_before, "low-level block passes unchanged");
    }

    #[test]
    fn disabling_monitor_releases_queued_audio_and_restores_output() {
        let mut shared = LineInShared::new(48_000);
        shared.prepare_input(48_000);
        shared.set_params(LineInParams { monitor_enabled: true, limiter_enabled: false, ..Default::default() });
        shared.process_input_mono(0.5);
        shared.set_monitor(false);
        assert!(!shared.params().monitor_enabled);
        assert_eq!(shared.ring.len, 0, "turning monitor off clears queued input");
        let mut left = [0.25f32, 0.1];
        let mut right = [0.25f32, -0.1];
        let before_l = left;
        let before_r = right;
        shared.finalize_output(&mut left, &mut right);
        assert_eq!(left, before_l);
        assert_eq!(right, before_r);
    }

    #[test]
    fn routed_monitor_feeds_the_lane_once_and_never_doubles_into_finalize() {
        let mut shared = LineInShared::new(48_000);
        shared.prepare_input(48_000);
        shared.set_params(LineInParams {
            monitor_enabled: true,
            output_gain: 2.0,
            limiter_enabled: false,
            effect_track: Some(3),
            ..Default::default()
        });
        shared.process_input_mono(0.25);
        shared.process_input_mono(-0.5);
        let mut feed = [0.0f32; 2];
        assert_eq!(shared.read_monitor_block(&mut feed, |lane| lane == 3), Some(3));
        assert_eq!(feed, [0.5, -1.0], "monitor gain is applied once at the insert input");
        let mut left = vec![0.1f32, 0.0];
        let mut right = vec![-0.1f32, 0.2];
        shared.finalize_output(&mut left, &mut right);
        assert_eq!(left, vec![0.1, 0.0], "routed input is already inside the lane/master mix");
        assert_eq!(right, vec![-0.1, 0.2]);
        assert!(shared.output_level() > 0.0);
    }

    #[test]
    fn unavailable_effect_track_falls_back_to_direct_monitor_without_losing_samples() {
        let mut shared = LineInShared::new(48_000);
        shared.prepare_input(48_000);
        shared.set_params(LineInParams {
            monitor_enabled: true,
            output_gain: 2.0,
            limiter_enabled: false,
            effect_track: Some(99),
            ..Default::default()
        });
        shared.process_input_mono(0.25);
        let mut feed = [0.0f32; 1];
        assert_eq!(shared.read_monitor_block(&mut feed, |_| false), None);
        assert_eq!(feed, [0.0], "declined route leaves the ring untouched");
        let mut left = [0.0f32];
        let mut right = [0.1f32];
        shared.finalize_output(&mut left, &mut right);
        assert!((left[0] - 0.5).abs() < 1e-6, "fallback adds the captured sample once: {}", left[0]);
        assert!((right[0] - 0.6).abs() < 1e-6);
    }

    #[test]
    fn multi_channel_input_follows_a_single_active_jack_at_full_level_without_phase_cancellation() {
        // Guitar on input 2 while input 1 is idle: full guitar level survives.
        assert_eq!(stronger_input_sample(0.0, 0.42), 0.42);
        assert_eq!(stronger_input_sample(0.1, -0.42), -0.42);
        assert_eq!(stronger_input_sample(-0.3, 0.1), -0.3);
        // Equal opposite-phase signals on both inputs never cancel to zero.
        assert_eq!(stronger_input_sample(0.25, -0.25), 0.25);
        // NaN or infinity from a floating driver cannot poison the monitor.
        assert_eq!(stronger_input_sample(0.2, f32::NAN), 0.2);
        assert_eq!(stronger_input_sample(0.2, f32::NEG_INFINITY), 0.2);
        assert!(stronger_input_sample(0.0, f32::NAN).is_finite());
    }

    #[cfg(windows)]
    #[test]
    fn asio_defaults_never_pick_a_bridge_or_an_unknown_endpoint() {
        let list = ["ASIO · ASIO4ALL v2", "ASIO · KATANA", "ASIO · Donner USB Audio Device"].map(String::from);
        assert_eq!(preferred_asio(&list), Some(2));
        assert_eq!(preferred_asio(&list[..2]), Some(1));
        assert_eq!(preferred_asio(&list[..1]), None);
        assert_eq!(preferred_asio(&[]), None);
        let mut input = LineInInput::new();
        let devices = input.refresh_devices();
        for i in 0..devices.len() {
            assert!(input.selector_uses_asio(&LineInDevice::Index(i)));
        }
        assert!(input.resolve_source(LineInDevice::Name("Realtek Microphone".into())).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn only_the_donner_asio_alias_is_used_for_a_busy_livejack_shared_input() {
        let shared = "Line (4- Livejack Audio Interface)";
        assert!(shared_asio_alias(shared, "Donner USB Audio Device"));
        assert!(shared_asio_alias(shared, "donner usb audio device"));
        assert!(!shared_asio_alias(shared, "ASIO4ALL v2"));
        assert!(!shared_asio_alias(shared, "KATANA"));
        assert!(!shared_asio_alias("麦克风阵列 (Realtek(R) Audio)", "Donner USB Audio Device"));
    }

    #[test]
    #[ignore = "opens a real audio capture device; run explicitly for hardware validation"]
    fn hardware_shared_input_probe_lists_devices_and_opens_named_input() {
        let wanted = std::env::var("GP_PROBE_INPUT").unwrap_or_default();
        let mut input = LineInInput::new();
        let devices = input.refresh_devices();
        eprintln!("input devices: {devices:#?}");
        let Some(name) = devices.iter().find(|name| !wanted.is_empty() && name.to_lowercase().contains(&wanted.to_lowercase())).cloned() else {
            eprintln!("no input matched GP_PROBE_INPUT={wanted:?}; probe skipped");
            return;
        };
        let shared = Arc::new(Mutex::new(LineInShared::new(48_000)));
        let opened = input.start(&shared, LineInDevice::Name(name.clone()), None);
        eprintln!("start {name:?}: {opened:#?}");
        eprintln!("runtime={:?} error={:?}", input.runtime_info(), input.error());
        assert!(opened.is_ok(), "opening {name} failed: {opened:?}");
        std::thread::sleep(std::time::Duration::from_millis(350));
        let guard = shared.lock().unwrap();
        eprintln!("captured rate={} frames={} level={} error={:?}", guard.input_rate(), guard.queued_input_frames(), guard.input_level(), guard.stream_error());
        assert_eq!(guard.stream_error(), None);
        drop(guard);
        if std::env::var("GP_PROBE_OPEN_OUTPUT").is_ok() {
            let host = cpal::default_host();
            let out = host.default_output_device().expect("default output device");
            let supported = out.default_output_config().expect("default output config");
            let format = supported.sample_format();
            let config: StreamConfig = supported.into();
            eprintln!("default output: {:?} {format:?} {} Hz {} ch", device_name(&out), config.sample_rate, config.channels);
            let errors: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
            let report = Arc::clone(&errors);
            let built: Result<Stream, String> = match format {
                SampleFormat::F32 => out.build_output_stream(config.clone(), move |data: &mut [f32], _: &cpal::OutputCallbackInfo| data.fill(0.0), move |e| { if let Ok(mut slot) = report.lock() { *slot = Some(e.to_string()); } }, None).map_err(|e| e.to_string()),
                other => Err(format!("probe handles F32 only, default is {other:?}")),
            };
            match built {
                Ok(stream) => {
                    let played = stream.play();
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    let guard = shared.lock().unwrap();
                    eprintln!("output opened while input live: play={played:?} capture level={} error={:?}", guard.input_level(), guard.stream_error());
                    drop(guard);
                    drop(stream);
                }
                Err(error) => eprintln!("output open while input live FAILED: {error}"),
            }
        }
        input.stop(&shared);
    }
}
