//! Native multi-timbral MIDI output for GP Studio.
//!
//! A single pure-Rust RustySynth engine is fed the embedded GeneralUser GS
//! SoundFont and scheduled MIDI messages (note on/off, program change, channel
//! volume and pan). cpal pulls PCM directly from that engine. This replaces the
//! old single-voice additive synth and gives every GP track its own program,
//! volume and pan.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, Stream, StreamConfig};
use gp_sound::{
    AudioBuffer, MidiEvent, MidiMessage, PrepareConfig, ProcessContext, SoundSource,
};

use crate::linein::{LineInDevice, LineInInput, LineInParams, LineInShared};
use crate::soundfont::SoundFontSource;

/// One MIDI message placed on the audio engine's transport timeline. Batches let
/// the transport hand a whole frame's worth of notes to the audio thread under a
/// single lock instead of locking once per event.
///
/// `at_secs` is measured from the start of the current transport epoch (the last
/// [`AudioEngine::clear`]); all events in an epoch share one anchor in rendered
/// audio frames, so cross-frame scheduling is sample accurate and independent of
/// how often the UI repaints. `note_id` uniquely identifies every note attack
/// together with its matching release; a release for an older attack can never
/// end a newer voice on the same pitch, even when both overlap.
#[derive(Clone, Copy, Debug)]
pub struct MidiBatchEvent {
    pub channel: i32,
    pub command: i32,
    pub data1: i32,
    pub data2: i32,
    pub at_secs: f64,
    pub note_id: u64,
}

/// Anonymous ids (used by the convenience `.midi()` API) live far above the
/// monotonically increasing ids the transport assigns to score notes.
const ANON_ID_BASE: u64 = 1 << 63;

pub struct AudioEngine {
    state: Arc<Mutex<AudioState>>,
    _stream: Option<Stream>,
    /// DSP state shared with the output callback (monitor mix, limiter, meters).
    linein: Arc<Mutex<LineInShared>>,
    /// Owns the optional cpal input stream. Never locked by audio callbacks.
    linein_input: Mutex<LineInInput>,
    pub status: String,
    pub running: bool,
}

impl AudioEngine {
    pub fn new() -> Self {
        match start_output() {
            Ok((stream, state, linein)) => Self {
                state,
                _stream: Some(stream),
                linein,
                linein_input: Mutex::new(LineInInput::new()),
                status: "GeneralUser GS · MIDI 音源已就绪".to_string(),
                running: true,
            },
            Err(e) => {
                let state = Arc::new(Mutex::new(AudioState::empty()));
                let linein = match state.lock() {
                    Ok(guard) => Arc::clone(&guard.linein),
                    Err(_) => Arc::new(Mutex::new(LineInShared::new(48_000))),
                };
                Self {
                    state,
                    _stream: None,
                    linein,
                    linein_input: Mutex::new(LineInInput::new()),
                    status: format!("音频设备不可用：{e}"),
                    running: false,
                }
            }
        }
    }

    fn with_state(&self, f: impl FnOnce(&mut AudioState)) {
        if let Ok(mut s) = self.state.lock() {
            f(&mut s);
        }
    }

    /// Apply a MIDI message immediately.
    pub fn midi(&self, channel: i32, command: i32, data1: i32, data2: i32) {
        self.with_state(|s| s.schedule_midi(0.0, channel, command, data1, data2));
    }

    /// Queue many MIDI events in one lock. The queue is sorted once, keeping the
    /// original order for events on the same frame (so an old note-off still
    /// precedes the next attack on the same pitch).
    pub fn midi_batch(&self, events: &[MidiBatchEvent]) {
        if events.is_empty() { return; }
        self.with_state(|s| s.schedule_batch(events));
    }

    pub fn set_master_volume(&self, volume: f32) {
        self.with_state(|s| {
            let volume = volume.clamp(0.0, 1.0);
            s.master_volume = volume;
        });
    }

    /// Stop all sounding and queued notes immediately.
    pub fn clear(&self) {
        self.with_state(|s| s.clear());
    }

    /// Seconds elapsed on the audio clock since the last transport reset. The UI
    /// advances its playhead from this clock so note scheduling and the audio
    /// callback share one timebase (wall-clock jitter cannot move notes against
    /// each other).
    pub fn transport_secs(&self) -> f64 {
        match self.state.lock() {
            Ok(s) => s.transport_secs(),
            Err(_) => 0.0,
        }
    }

    // ------------------------------------------------------------- LINE-IN

    fn with_linein(&self, f: impl FnOnce(&mut LineInShared)) {
        if let Ok(mut shared) = self.linein.lock() {
            f(&mut shared);
        }
    }

    /// Input device names from the default host. The list is cached and
    /// enumerated on first use; call `linein_refresh` to rescan.
    pub fn linein_devices(&self) -> Vec<String> {
        match self.linein_input.lock() {
            Ok(mut input) => input.devices(),
            Err(_) => Vec::new(),
        }
    }

    /// Index of the host default input device inside `linein_devices()`.
    pub fn linein_default_device(&self) -> Option<usize> {
        self.linein_input.lock().ok().and_then(|input| input.default_device())
    }

    /// Re-enumerate input devices and return the refreshed names.
    pub fn linein_refresh(&self) -> Vec<String> {
        match self.linein_input.lock() {
            Ok(mut input) => input.refresh_devices(),
            Err(_) => Vec::new(),
        }
    }

    /// Open and start the capture stream for the selected input device.
    /// Accepts a device index, a device name or `LineInDevice::Default`.
    /// Missing devices or missing default configs are returned as errors.
    pub fn linein_start(&self, device: impl Into<LineInDevice>) -> Result<(), String> {
        let mut input = self
            .linein_input
            .lock()
            .map_err(|_| "LINE-IN 输入管理锁不可用".to_string())?;
        input.start(&self.linein, device.into())
    }

    /// Stop and drop the capture stream. Safe to call when not running.
    pub fn linein_stop(&self) {
        if let Ok(mut input) = self.linein_input.lock() {
            input.stop(&self.linein);
        }
    }

    /// Whether a capture stream is currently owned by the engine.
    pub fn linein_is_running(&self) -> bool {
        self.linein_input.lock().map(|input| input.is_running()).unwrap_or(false)
    }

    /// Last start failure or runtime stream error, for display in the panel.
    pub fn linein_error(&self) -> Option<String> {
        if let Some(error) = self.linein_input.lock().ok().and_then(|input| input.error().map(str::to_string)) {
            return Some(error);
        }
        self.linein.lock().ok().and_then(|shared| shared.stream_error().map(str::to_string))
    }

    /// Current LINE-IN parameters (gains are linear multipliers).
    pub fn linein_params(&self) -> LineInParams {
        self.linein.lock().map(|shared| shared.params()).unwrap_or_default()
    }

    /// Replace all LINE-IN parameters in one lock; values are range-checked.
    pub fn linein_set_params(&self, params: LineInParams) {
        self.with_linein(|shared| shared.set_params(params));
    }

    /// Toggle speaker monitoring. Off by default to avoid Larsen feedback.
    pub fn linein_set_monitor(&self, enabled: bool) {
        self.with_linein(|shared| shared.set_monitor(enabled));
    }

    /// Set the linear input gain (UI dB sliders convert with `db_to_linear`).
    pub fn linein_set_input_gain(&self, gain: f32) {
        self.with_linein(|shared| shared.set_input_gain(gain));
    }

    /// Set the linear monitor/output gain.
    pub fn linein_set_output_gain(&self, gain: f32) {
        self.with_linein(|shared| shared.set_output_gain(gain));
    }

    /// Enable/disable the noise gate and set its dBFS threshold.
    pub fn linein_set_gate(&self, enabled: bool, threshold_db: f32) {
        self.with_linein(|shared| shared.set_gate(enabled, threshold_db));
    }

    /// Enable/disable the block limiter and set its linear ceiling (default 0.95).
    pub fn linein_set_limiter(&self, enabled: bool, threshold: f32) {
        self.with_linein(|shared| shared.set_limiter(enabled, threshold));
    }

    /// Poll (input_level, output_level) envelope values for the UI meters.
    pub fn linein_levels(&self) -> (f32, f32) {
        self.linein
            .lock()
            .map(|shared| (shared.input_level(), shared.output_level()))
            .unwrap_or((0.0, 0.0))
    }
}

fn start_output() -> Result<(Stream, Arc<Mutex<AudioState>>, Arc<Mutex<LineInShared>>), String> {
    let host = cpal::default_host();
    let device = host.default_output_device().ok_or("没有默认输出设备")?;
    let supported = device.default_output_config().map_err(|e| e.to_string())?;
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let sample_rate = config.sample_rate;
    let state = Arc::new(Mutex::new(AudioState::new(sample_rate)?));
    let linein = {
        let guard = state.lock().map_err(|_| "音频状态锁不可用".to_string())?;
        Arc::clone(&guard.linein)
    };
    let stream = match sample_format {
        SampleFormat::F32 => build::<f32>(&device, &config, Arc::clone(&state)),
        SampleFormat::I16 => build::<i16>(&device, &config, Arc::clone(&state)),
        SampleFormat::U16 => build::<u16>(&device, &config, Arc::clone(&state)),
        SampleFormat::I32 => build::<i32>(&device, &config, Arc::clone(&state)),
        other => return Err(format!("未支持的输出样本格式 {other:?}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((stream, state, linein))
}

fn build<T>(device: &cpal::Device, config: &StreamConfig, state: Arc<Mutex<AudioState>>) -> Result<Stream, String>
where
    T: SizedSample + FromSample<f32> + 'static,
{
    let channels = config.channels.max(1) as usize;
    let stream = device
        .build_output_stream(
            config.clone(),
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                let Ok(mut s) = state.lock() else { return; };
                s.fill(data, channels);
            },
            |err| eprintln!("audio stream error: {err}"),
            None,
        )
        .map_err(|e| e.to_string())?;
    Ok(stream)
}

struct TimedMidi {
    /// Absolute rendered-frame deadline inside the engine's monotonic counter.
    at_frame: u64,
    channel: i32,
    command: i32,
    data1: i32,
    data2: i32,
    /// Unique per note attack; never reused while the engine is alive.
    note_id: u64,
}

struct AudioState {
    /// Pluggable instrument. GP Studio ships the open SoundFont source; a
    /// developer can provide any other implementation of `gp_sound::SoundSource`.
    source: Option<Box<dyn SoundSource>>,
    /// First processing error reported by a source, for diagnostics.
    source_error: Option<String>,
    queue: Vec<TimedMidi>,
    /// Reused block-event buffer for the source interface (no per-block alloc).
    event_scratch: Vec<MidiEvent>,
    sample_rate: u32,
    scratch_left: Vec<f32>,
    scratch_right: Vec<f32>,
    /// Full stereo output block for the current callback, before LINE-IN
    /// mixing/limiting and before conversion to the device sample type.
    out_left: Vec<f32>,
    out_right: Vec<f32>,
    /// LINE-IN DSP state. Lock order: AudioState (caller) then linein.
    linein: Arc<Mutex<LineInShared>>,
    master_volume: f32,
    /// Total frames rendered by the output callback since the engine started.
    rendered_frames: u64,
    /// `rendered_frames` at the last transport reset: timeline t = 0.
    epoch_frame: u64,
    /// Note-id pairing for the legacy `.midi()` entry point (no explicit id).
    anon_notes: HashMap<(i32, i32), VecDeque<u64>>,
    next_anon_id: u64,
}

impl AudioState {
    fn empty() -> Self {
        Self {
            source: None,
            source_error: None,
            queue: Vec::new(),
            event_scratch: Vec::new(),
            sample_rate: 48_000,
            scratch_left: Vec::new(),
            scratch_right: Vec::new(),
            out_left: Vec::new(),
            out_right: Vec::new(),
            linein: Arc::new(Mutex::new(LineInShared::new(48_000))),
            master_volume: 1.0,
            rendered_frames: 0,
            epoch_frame: 0,
            anon_notes: HashMap::new(),
            next_anon_id: ANON_ID_BASE,
        }
    }

    fn new(sample_rate: u32) -> Result<Self, String> {
        let mut source = SoundFontSource::new(sample_rate).map_err(|e| format!("初始化 MIDI 音源失败：{e}"))?;
        source
            .prepare(PrepareConfig { sample_rate, max_block_frames: 16_384 })
            .map_err(|e| format!("准备 MIDI 音源失败：{e}"))?;
        let mut state = Self::empty();
        state.source = Some(Box::new(source));
        state.sample_rate = sample_rate;
        state.linein = Arc::new(Mutex::new(LineInShared::new(sample_rate)));
        Ok(state)
    }

    fn schedule_midi(&mut self, delay_secs: f32, channel: i32, command: i32, data1: i32, data2: i32) {
        if self.source.is_none() {
            return;
        }
        let frames = (delay_secs.max(0.0) as f64 * self.sample_rate as f64).round() as u64;
        self.push_timed(TimedMidi {
            at_frame: self.rendered_frames.saturating_add(frames),
            channel,
            command,
            data1,
            data2,
            note_id: 0,
        });
        self.queue.sort_by_key(|e| e.at_frame);
    }

    /// Queue events expressed in transport-epoch seconds. All deadlines are
    /// derived from the single epoch anchor, never from the current callback or
    /// wall-clock position, so an off and the next on of the same pitch keep
    /// their exact sample ordering no matter which UI frame queued them.
    fn schedule_batch(&mut self, events: &[MidiBatchEvent]) {
        if self.source.is_none() { return; }
        let sr = self.sample_rate as f64;
        let now = self.rendered_frames;
        let raw_deadline = |e: &MidiBatchEvent| {
            self.epoch_frame.saturating_add((e.at_secs.max(0.0) * sr).round() as u64)
        };
        // A note whose attack and release are both already in the past must not
        // be flattened into two events at "now": that produced a zero-length
        // voice and sounded as a dropped note (especially short Voice notes
        // after a UI stall). Drop the whole pair; partially elapsed notes keep
        // their future release and play their remaining tail.
        let mut missed: HashSet<u64> = HashSet::new();
        for e in events {
            let kind = e.command & 0xF0;
            if e.note_id != 0 && kind == 0x90 && e.data2 > 0 && raw_deadline(e) <= now {
                let expired = events.iter().any(|off| {
                    let off_kind = off.command & 0xF0;
                    off.note_id == e.note_id
                        && off.channel == e.channel
                        && off.data1 == e.data1
                        && (off_kind == 0x80 || (off_kind == 0x90 && off.data2 == 0))
                        && raw_deadline(off) <= now
                });
                if expired {
                    missed.insert(e.note_id);
                }
            }
        }
        self.queue.reserve(events.len().saturating_sub(missed.len() * 2));
        for e in events {
            if e.note_id != 0 && missed.contains(&e.note_id) {
                continue;
            }
            let frames = (e.at_secs.max(0.0) * sr).round() as u64;
            // A late-queued event (or one due at the epoch origin while a
            // callback already ran) plays as soon as possible, never before
            // control messages that were queued ahead of it at "now".
            let deadline = self.epoch_frame.saturating_add(frames).max(now);
            self.push_timed(TimedMidi {
                at_frame: deadline,
                channel: e.channel,
                command: e.command,
                data1: e.data1,
                data2: e.data2,
                note_id: e.note_id,
            });
        }
        // Stable: equal-deadline events keep their generation order. Ordering is
        // no longer load-bearing for note pairing thanks to note ids, but it
        // keeps bend resets ahead of the following curve on the same frame.
        self.queue.sort_by_key(|e| e.at_frame);
    }

    /// Assign anonymous ids to legacy note messages without an explicit id and
    /// append to the timeline queue.
    fn push_timed(&mut self, mut m: TimedMidi) {
        let kind = m.command & 0xF0;
        if kind == 0x90 && m.data2 > 0 {
            if m.note_id == 0 {
                if self.next_anon_id == 0 { self.next_anon_id = ANON_ID_BASE; }
                m.note_id = self.next_anon_id;
                self.next_anon_id = self.next_anon_id.wrapping_add(1);
                self.anon_notes.entry((m.channel, m.data1)).or_default().push_back(m.note_id);
            }
        } else if kind == 0x80 || kind == 0x90 {
            if m.note_id == 0 {
                if let Some(q) = self.anon_notes.get_mut(&(m.channel, m.data1)) {
                    m.note_id = q.pop_front().unwrap_or(0);
                }
            }
        }
        self.queue.push(m);
    }

    fn clear(&mut self) {
        self.queue.clear();
        if let Some(source) = &mut self.source {
            source.reset();
        }
        self.source_error = None;
        self.anon_notes.clear();
        // A new transport epoch starts at the current audio clock. The counter
        // itself is monotonic; only the anchor moves.
        self.epoch_frame = self.rendered_frames;
    }

    fn transport_secs(&self) -> f64 {
        self.rendered_frames.saturating_sub(self.epoch_frame) as f64 / self.sample_rate.max(1) as f64
    }

    /// Convert one raw scheduled MIDI message into the public, channel-explicit
    /// source interface. Note attacks keep their unique id so overlapping
    /// repeated pitches can be released safely by every SoundSource.
    fn source_message(e: TimedMidi) -> Option<MidiMessage> {
        if !(0..=15).contains(&e.channel) {
            return None;
        }
        let channel = e.channel as u8;
        let key = e.data1.clamp(0, 127) as u8;
        let velocity = e.data2.clamp(0, 127) as u8;
        let note_id = (e.note_id != 0).then_some(e.note_id);
        match e.command & 0xF0 {
            0x90 if e.data2 > 0 => Some(MidiMessage::NoteOn { channel, key, velocity, note_id }),
            0x80 | 0x90 => Some(MidiMessage::NoteOff { channel, key, velocity, note_id }),
            0xA0 => Some(MidiMessage::KeyPressure { channel, key, pressure: velocity }),
            0xB0 => Some(MidiMessage::ControlChange { channel, controller: key, value: velocity }),
            0xC0 => Some(MidiMessage::ProgramChange { channel, program: key }),
            0xD0 => Some(MidiMessage::ChannelPressure { channel, pressure: key }),
            0xE0 => Some(MidiMessage::PitchBend {
                channel,
                value: ((e.data2.clamp(0, 127) as u16) << 7) | (e.data1.clamp(0, 127) as u16),
            }),
            _ => None,
        }
    }

    fn fill<T>(&mut self, data: &mut [T], channels: usize)
    where
        T: SizedSample + FromSample<f32>,
    {
        let channels = channels.max(1);
        let total_frames = data.len() / channels;
        if total_frames == 0 {
            return;
        }
        self.out_left.clear();
        self.out_left.resize(total_frames, 0.0);
        self.out_right.clear();
        self.out_right.resize(total_frames, 0.0);
        let block_start = self.rendered_frames;
        if self.source.is_some() {
            let mut pos = 0usize;
            while pos < total_frames {
                let now_abs = block_start + pos as u64;
                let mut events = std::mem::take(&mut self.event_scratch);
                events.clear();
                while self.queue.first().map(|e| e.at_frame <= now_abs).unwrap_or(false) {
                    let e = self.queue.remove(0);
                    if let Some(message) = Self::source_message(e) {
                        events.push(MidiEvent::new(0, message));
                    }
                }
                let available = total_frames - pos;
                let chunk = self
                    .queue
                    .first()
                    .map(|e| (e.at_frame.saturating_sub(now_abs) as usize).min(available))
                    .unwrap_or(available);
                if chunk == 0 {
                    self.event_scratch = events;
                    continue;
                }
                self.scratch_left.resize(chunk, 0.0);
                self.scratch_right.resize(chunk, 0.0);
                self.scratch_left[..chunk].fill(0.0);
                self.scratch_right[..chunk].fill(0.0);
                let context = ProcessContext {
                    sample_rate: self.sample_rate,
                    transport_secs: now_abs.saturating_sub(self.epoch_frame) as f64 / self.sample_rate.max(1) as f64,
                    playing: true,
                };
                if let Some(source) = &mut self.source {
                    let mut output = AudioBuffer {
                        left: &mut self.scratch_left[..chunk],
                        right: &mut self.scratch_right[..chunk],
                    };
                    if let Err(err) = source.process(&events, &mut output, &context) {
                        if self.source_error.is_none() {
                            eprintln!("sound source error: {err}");
                        }
                        self.source_error = Some(err.to_string());
                        self.scratch_left[..chunk].fill(0.0);
                        self.scratch_right[..chunk].fill(0.0);
                    }
                }
                self.event_scratch = events;
                let gain = self.master_volume;
                for i in 0..chunk {
                    self.out_left[pos + i] = self.scratch_left[i] * gain;
                    self.out_right[pos + i] = self.scratch_right[i] * gain;
                }
                pos += chunk;
            }
        }
        // LINE-IN finalize: no-op on the audio buffers unless monitor_enabled;
        // otherwise adds the monitored signal, applies the optional block
        // limiter and clamps. The output envelope is refreshed either way.
        if let Ok(mut linein) = self.linein.lock() {
            linein.finalize_output(&mut self.out_left[..total_frames], &mut self.out_right[..total_frames]);
        }
        for i in 0..total_frames {
            let l = self.out_left[i];
            let r = self.out_right[i];
            let base = i * channels;
            for c in 0..channels {
                let v = if channels == 1 {
                    l
                } else if c % 2 == 0 {
                    l
                } else {
                    r
                };
                // Never hard-clip a dense multi-track transient at the converter.
                data[base + c] = T::from_sample(output_guard(v));
            }
        }
        self.rendered_frames = block_start + total_frames as u64;
    }
}

/// Last-resort converter guard: transparent below -0.18 dBFS and smoothly
/// bounded below full scale for dense multi-track transients.
#[inline]
pub fn output_guard(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    const KNEE: f32 = 0.98;
    const CEILING: f32 = 0.999;
    let a = x.abs();
    if a <= KNEE {
        return x;
    }
    let y = KNEE + (CEILING - KNEE) * ((a - KNEE) / (CEILING - KNEE)).tanh();
    if x.is_sign_negative() { -y } else { y }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use rustysynth::SoundFont;

    #[test]
    fn embedded_soundfont_loads_and_has_guitar_presets() {
        let mut cursor = Cursor::new(crate::soundfont::SOUNDFONT_BYTES);
        let sf = SoundFont::new(&mut cursor).expect("GeneralUser GS must parse");
        let names: Vec<&str> = sf.get_presets().iter().map(|p| p.get_name()).collect();
        assert!(names.iter().any(|n| n.to_ascii_lowercase().contains("guitar")), "guitar presets present: {:?}", names.iter().filter(|n| n.to_ascii_lowercase().contains("guitar")).collect::<Vec<_>>());
    }

    #[test]
    fn midi_queue_is_sorted_and_channel_messages_render_audio() {
        let mut state = AudioState::new(48_000).expect("synth with embedded bank");
        state.schedule_midi(0.02, 0, 0x90, 60, 110);
        state.schedule_midi(0.0, 0, 0xC0, 27, 0);
        state.schedule_midi(0.08, 0, 0x80, 60, 0);
        assert!(state.queue.windows(2).all(|w| w[0].at_frame <= w[1].at_frame));
        // Drive the exact queue/fill path used by the cpal callback.
        let mut pcm = vec![0.0f32; 2 * 24_000];
        state.fill(&mut pcm, 2);
        let peak = pcm.iter().fold(0.0f32, |a, s| a.max(s.abs()));
        assert!(peak > 0.005, "guitar note should produce audible PCM, peak={peak}");
        state.clear();
        assert!(state.queue.is_empty());
    }

    #[test]
    fn linein_monitor_mixes_into_silence_without_synth_and_monitor_off_keeps_legacy_silence() {
        let mut state = AudioState::empty();
        assert!(state.source.is_none());
        // Monitor off (default): the no-synth path still yields pure silence.
        let mut silent = vec![0.75f32; 8];
        state.fill(&mut silent, 2);
        assert!(silent.iter().all(|&sample| sample == 0.0), "synth None must stay silent with monitor off");

        let linein = Arc::clone(&state.linein);
        {
            let mut shared = linein.lock().expect("linein lock");
            shared.prepare_input(48_000);
            shared.set_params(LineInParams { monitor_enabled: true, limiter_enabled: false, ..Default::default() });
            shared.process_input_mono(0.25);
            shared.process_input_mono(-0.5);
        }
        let mut pcm = vec![0.0f32; 2 * 4];
        state.fill(&mut pcm, 2);
        assert!((pcm[0] - 0.25).abs() < 1e-6, "frame0 left {}", pcm[0]);
        assert!((pcm[1] - 0.25).abs() < 1e-6, "frame0 right {}", pcm[1]);
        assert!((pcm[2] + 0.5).abs() < 1e-6, "frame1 left {}", pcm[2]);
        assert!((pcm[3] + 0.5).abs() < 1e-6, "frame1 right {}", pcm[3]);
        assert!(pcm[4..].iter().all(|&sample| sample == 0.0), "ring underrun contributes silence");
        let (input_level, output_level) = {
            let shared = linein.lock().expect("linein lock");
            (shared.input_level(), shared.output_level())
        };
        assert!(input_level > 0.0, "input envelope should register captured samples");
        assert!(output_level > 0.0, "output envelope should register the monitored output");
    }

    fn evt(ch: i32, cmd: i32, d1: i32, d2: i32, at_secs: f64, note_id: u64) -> MidiBatchEvent {
        MidiBatchEvent { channel: ch, command: cmd, data1: d1, data2: d2, at_secs, note_id }
    }

    fn rms_between(pcm: &[f32], sr: u32, from: f64, to: f64) -> f64 {
        let a = (from * sr as f64).round() as usize;
        let b = (to * sr as f64).round() as usize;
        let lo = (a * 2).min(pcm.len());
        let hi = (b * 2).min(pcm.len());
        if hi <= lo { return 0.0; }
        let e: f64 = pcm[lo..hi].iter().map(|x| f64::from(*x) * f64::from(*x)).sum();
        (e / (hi - lo) as f64).sqrt()
    }

    /// Regression: SoundFont playback of consecutive identical pitches.
    /// RustySynth's note-off ends every voice of that channel+key. The previous
    /// code let a late release of note A land on top of the freshly started
    /// note B, extinguishing B within a few milliseconds. With per-attack ids
    /// only the current owner of a key can end it.
    #[test]
    fn soundfont_stale_release_of_repeated_pitch_never_kills_the_new_note() {
        let sr = 48_000u32;
        let mut state = AudioState::new(sr).expect("synth with embedded bank");
        // Clean electric guitar, so a surviving note has obvious sustained energy.
        state.schedule_batch(&[evt(0, 0xC0, 27, 0, 0.0, 0)]);
        // Note A: 0 .. 0.200 s. Its release drifts slightly late (0.2005 s), after
        // note B's attack at 0.200 s: onB -> offA(different id) must be ignored.
        state.schedule_batch(&[evt(0, 0x90, 60, 100, 0.0, 1), evt(0, 0x80, 60, 0, 0.2005, 1)]);
        // Render part of the first note so B is queued in a later audio block.
        let mut first = vec![0.0f32; 2 * 4800];
        state.fill(&mut first, 2);
        state.schedule_batch(&[evt(0, 0x90, 60, 100, 0.200, 2), evt(0, 0x80, 60, 0, 0.70, 2)]);
        let mut rest = vec![0.0f32; 2 * (sr as usize - 4800)];
        state.fill(&mut rest, 2);
        let mut pcm = first;
        pcm.extend_from_slice(&rest);
        let rms_a = rms_between(&pcm, sr, 0.04, 0.18);
        let rms_b = rms_between(&pcm, sr, 0.25, 0.65);
        assert!(rms_a > 0.003, "first attack must be audible, rms={rms_a:.5}");
        assert!(rms_b > 0.003, "second identical note must survive the stale release, rms={rms_b:.5}");
        // Once B's own release arrives the key is released (energy decays).
        let mut tail = vec![0.0f32; 2 * 12_000];
        state.fill(&mut tail, 2);
        let late = rms_between(&tail, sr, 0.15, 0.24);
        assert!(late < rms_b * 0.35, "the matching release must still stop the note: body {rms_b:.5}, tail {late:.5}");
    }

    /// Overlapping repeated pick: B starts while A is still held. A is replaced
    /// by B at B's attack, A's later release is stale and ignored, and B keeps
    /// sounding until its own release.
    #[test]
    fn soundfont_overlapping_repeated_notes_keep_the_latest_attack_alive() {
        let sr = 48_000u32;
        let mut state = AudioState::new(sr).expect("synth with embedded bank");
        state.schedule_batch(&[
            evt(0, 0xC0, 27, 0, 0.0, 0),
            evt(0, 0x90, 64, 100, 0.0, 11),
            evt(0, 0x90, 64, 100, 0.10, 12),
            evt(0, 0x80, 64, 0, 0.30, 11),
            evt(0, 0x80, 64, 0, 0.40, 12),
        ]);
        let mut pcm = vec![0.0f32; 2 * sr as usize];
        state.fill(&mut pcm, 2);
        let rms_b = rms_between(&pcm, sr, 0.32, 0.39);
        assert!(rms_b > 0.003, "latest attack must outlive the stale release of the first, rms={rms_b:.5}");
    }

    /// Exact-boundary back-to-back notes (off A then on B on one frame, the
    /// dominant pattern for repeated pitches in real scores).
    #[test]
    fn soundfont_back_to_back_identical_notes_each_sound_in_full() {
        let sr = 48_000u32;
        let mut state = AudioState::new(sr).expect("synth with embedded bank");
        state.schedule_batch(&[
            evt(0, 0xC0, 27, 0, 0.0, 0),
            evt(0, 0x90, 67, 104, 0.0, 21),
            evt(0, 0x80, 67, 0, 0.15, 21),
            evt(0, 0x90, 67, 104, 0.15, 22),
            evt(0, 0x80, 67, 0, 0.30, 22),
            evt(0, 0x90, 67, 104, 0.30, 23),
            evt(0, 0x80, 67, 0, 0.45, 23),
        ]);
        let mut pcm = vec![0.0f32; 2 * sr as usize];
        state.fill(&mut pcm, 2);
        let a = rms_between(&pcm, sr, 0.03, 0.14);
        let b = rms_between(&pcm, sr, 0.16, 0.29);
        let c = rms_between(&pcm, sr, 0.31, 0.44);
        assert!(a > 0.003 && b > 0.003 && c > 0.003, "three touching notes must each produce energy: {a:.5} {b:.5} {c:.5}");
        assert!((a - b).abs() < a * 0.6 && (a - c).abs() < a * 0.6, "successive attacks should have comparable levels: {a:.5} {b:.5} {c:.5}");
        let tail = rms_between(&pcm, sr, 0.60, 0.95);
        assert!(tail < a * 0.5, "all three notes end at their own releases: body {a:.5}, tail {tail:.5}");
    }

    /// Events are placed on one audio-clock timeline anchored at the transport
    /// reset: callbacks of arbitrary size and batch arrival order cannot move
    /// deadlines. The first sound appears at the exact scheduled frame.
    #[test]
    fn timeline_deadlines_are_sample_accurate_and_shared_across_batches() {
        let sr = 48_000u32;
        let mut state = AudioState::new(sr).expect("synth with embedded bank");
        state.clear(); // explicit epoch start
        state.schedule_batch(&[evt(0, 0xC0, 27, 0, 0.0, 0), evt(0, 0x90, 60, 100, 0.5, 7), evt(0, 0x80, 60, 0, 0.75, 7)]);
        let expected = state.epoch_frame + (0.5 * sr as f64).round() as u64;
        assert_eq!(state.queue[1].at_frame, expected, "absolute deadline uses the epoch anchor");
        // Consume 0.2 s in an odd-sized callback; a later batch must still map
        // onto the same epoch anchor (not onto the current callback clock).
        let mut part = vec![0.0f32; 2 * 9_600];
        state.fill(&mut part, 2);
        assert!(part.iter().all(|s| *s == 0.0), "nothing should sound before the scheduled attack");
        state.schedule_batch(&[evt(0, 0x90, 64, 100, 0.6, 8), evt(0, 0x80, 64, 0, 0.8, 8)]);
        let mapped_64 = state.queue.iter().find(|e| e.data1 == 64 && e.command == 0x90).unwrap();
        assert_eq!(mapped_64.at_frame, state.epoch_frame + (0.6 * sr as f64).round() as u64);
        // Render the rest of the first half second: must still be pure silence.
        let mut rest = vec![0.0f32; 2 * 14_399];
        state.fill(&mut rest, 2);
        assert!(rest.iter().all(|s| *s == 0.0), "no early attack allowed");
        let mut on_frame = vec![0.0f32; 2 * 4096];
        state.fill(&mut on_frame, 2);
        assert!(on_frame.iter().any(|s| s.abs() > 1e-5), "attack starts right after frame 24000");
        assert_eq!(state.transport_secs(), (9_600 + 14_399 + 4_096) as f64 / sr as f64);
        // clear() starts a new epoch at the current audio clock.
        let rendered = state.rendered_frames;
        state.clear();
        assert_eq!(state.epoch_frame, rendered);
        state.schedule_batch(&[evt(0, 0x90, 60, 100, 0.1, 9)]);
        assert_eq!(state.queue[0].at_frame, rendered + 4_800);
    }

    /// End-to-end with the real fixture: the three consecutive E5 (MIDI 74)
    /// eighth notes of the clean guitar in 《言って》 must each sound through the
    /// standard MIDI / SoundFont path.
    /// engine renders the exact note-on/off timeline of the score section.
    #[test]
    fn real_score_consecutive_identical_e5_notes_each_have_audible_energy() {
        let path = std::path::Path::new(r"E:\re-guitarpro\samples\言って.gpx");
        if !path.exists() { eprintln!("跳过：缺少真实样本 {}", path.display()); return; }
        let ctx = egui::Context::default();
        let doc = match crate::score::load_document(&ctx, path, 1, 0, crate::score::StaffView::Auto) { Ok(d) => d, Err(e) => { eprintln!("跳过：{e}"); return; } };
        let track = &doc.tracks_audio[1];
        let mut state = AudioState::new(48_000).expect("SoundFont source");
        state.schedule_batch(&[evt(1, 0xC0, track.program as i32, 0, 0.0, 0)]);
        // Timeline window 2.8 .. 3.8 s of the score, rendered by the built-in SoundFont source.
        let base = 2.8;
        let sr = 48_000u32;
        let mut events = Vec::new();
        let mut id = 1u64;
        let mut e5_cells = Vec::new();
        for n in &track.notes {
            if n.start < base - 1e-9 || n.start >= base + 1.0 { continue; }
            let at = n.start - base;
            for p in &n.pitches {
                if p.midi == 74 { e5_cells.push(at); }
                events.push(MidiBatchEvent { channel: 1, command: 0x90, data1: p.midi, data2: (100.0 * p.velocity).clamp(1.0, 127.0) as i32, at_secs: at, note_id: id });
                events.push(MidiBatchEvent { channel: 1, command: 0x80, data1: p.midi, data2: 0, at_secs: at + n.dur, note_id: id });
                id += 1;
            }
        }
        assert!(e5_cells.len() >= 3, "fixture should contain consecutive E5 cells, got {e5_cells:?}");
        state.schedule_batch(&events);
        let mut pcm = vec![0.0f32; 2 * sr as usize];
        state.fill(&mut pcm, 2);
        let mut levels = Vec::new();
        for &at in e5_cells.iter().filter(|&&t| (0.15..0.60).contains(&t)) {
            let level = rms_between(&pcm, sr, at + 0.01, at + 0.13);
            levels.push((at, level));
        }
        assert!(levels.len() >= 3, "three consecutive E5 cells expected in the window: {levels:?}");
        for &(at, level) in &levels {
            assert!(level > 0.001, "E5 cell at score {:.4}s is silent after its attack (rms {level:.5}), levels {levels:?}", base + at);
        }
        let max = levels.iter().map(|x| x.1).fold(0.0f64, f64::max);
        let min = levels.iter().map(|x| x.1).fold(f64::MAX, f64::min);
        assert!(min > max * 0.08, "consecutive identical attacks must all have comparable life, levels {levels:?}");
        eprintln!("real 《言って》 E5 cells RMS: {levels:?}");
    }

    #[test]
    fn late_short_notes_never_collapse_into_zero_length_voices() {
        let mut state = AudioState::new(48_000).expect("SoundFont source");
        // Advance the audio clock to 200 ms before a delayed UI frame queues
        // events for an earlier 167 ms Voice note.
        let mut warm = vec![0.0f32; 2 * 9_600];
        state.fill(&mut warm, 2);
        state.schedule_batch(&[
            evt(0, 0x90, 72, 100, 0.05, 77),
            evt(0, 0x80, 72, 0, 0.10, 77),
        ]);
        assert!(state.queue.is_empty(), "an entirely elapsed note must not become on/off at the same frame");
        // The next note already started at 150 ms but still has 200 ms left.
        state.schedule_batch(&[
            evt(0, 0x90, 72, 100, 0.15, 78),
            evt(0, 0x80, 72, 0, 0.35, 78),
        ]);
        assert_eq!(state.queue.len(), 2);
        assert_eq!(state.queue[0].at_frame, 9_600, "attack starts at now, not in the past");
        assert!(state.queue[1].at_frame > 9_600, "its future release must stay in the future");
        let mut tail = vec![0.0f32; 2 * 4_800];
        state.fill(&mut tail, 2);
        let peak = tail.iter().fold(0.0f32, |a, s| a.max(s.abs()));
        assert!(peak > 0.005, "the elapsed prefix is shortened, not the whole note: peak={peak}");
    }

    #[test]
    fn gm_muted_guitar_channel_makes_a_short_dead_note_audible() {
        let mut state = AudioState::new(48_000).expect("SoundFont source");
        state.master_volume = 1.0;
        state.schedule_batch(&[
            evt(15, 0xC0, 28, 0, 0.0, 0), // GM Muted Guitar
            evt(15, 0xB0, 7, 127, 0.0, 0),
            evt(15, 0xB0, 10, 64, 0.0, 0),
            evt(15, 0x90, 45, 78, 0.02, 91),
            evt(15, 0x80, 45, 0, 0.16, 91),
        ]);
        let sr = 48_000u32;
        let mut pcm = vec![0.0f32; 2 * 24_000];
        state.fill(&mut pcm, 2);
        let attack = rms_between(&pcm, sr, 0.025, 0.15);
        let silence_before = rms_between(&pcm, sr, 0.0, 0.015);
        let tail = rms_between(&pcm, sr, 0.32, 0.48);
        assert!(attack > 0.01, "damped hit must be clearly audible, rms={attack:.5}");
        assert!(silence_before < 0.0001, "hit starts on its scheduled frame");
        assert!(tail < attack * 0.25, "dead note is a short damped attack, not a ringing note: {tail:.5} vs {attack:.5}");
    }

    #[test]
    fn real_guitar_dead_notes_are_kept_as_playable_events() {
        let path = std::path::Path::new(r"E:/re-guitarpro/samples/言って.gpx");
        if !path.exists() { return; }
        let ctx = egui::Context::default();
        let doc = crate::score::load_document(&ctx, path, 0, 0, crate::score::StaffView::Auto).unwrap();
        let dead: Vec<&crate::score::TrackPitch> = doc.tracks_audio.iter()
            .flat_map(|t| t.notes.iter())
            .flat_map(|n| n.pitches.iter())
            .filter(|p| p.dead)
            .collect();
        assert!(dead.len() >= 100, "real guitar score has dead/muted attacks, got {}", dead.len());
        for p in &dead {
            assert!(p.velocity > 0.5 && p.velocity < 0.9, "dead hit dynamic: {}", p.velocity);
            assert!(p.bend.is_none(), "a dead note is unpitched and never bends");
            assert!((0..=127).contains(&p.midi));
        }
        // The old pipeline discarded these events entirely; the lead guitar's
        // first dead strokes are at 57.17, 57.67 and 58.17 seconds in the fixture.
        let lead_dead = doc.tracks_audio[1].notes.iter().flat_map(|n| n.pitches.iter()).filter(|p| p.dead).count();
        assert!(lead_dead >= 3);
        assert!(doc.tracks_audio[0].notes.iter().flat_map(|n| n.pitches.iter()).all(|p| !p.dead));
    }

    #[test]
    fn real_voice_track_resolves_notes_with_omitted_tone_property() {
        let path = std::path::Path::new(r"E:/re-guitarpro/samples/言って.gpx");
        if !path.exists() { return; }
        let ctx = egui::Context::default();
        let doc = crate::score::load_document(&ctx, path, 0, 0, crate::score::StaffView::Auto).unwrap();
        let notes = &doc.tracks_audio[0].notes;
        let at = |time: f64, midi: i32| notes.iter().any(|n| (n.start - time).abs() < 1e-3 && n.pitches.iter().any(|p| p.midi == midi));
        // Bar 2 has B4 at 2.000 s followed by C5 at 2.333 s. GPX omits the Tone
        // property for that C5; before normalization the second note vanished.
        assert!(at(2.0, 71), "B4 in bar 2");
        assert!(at(2.3333333333, 72), "omitted-Tone C5 in bar 2 must reach audio");
        // Omitted Tone + Accidental Sharp is C#, not C natural.
        assert!(notes.iter().any(|n| n.pitches.iter().any(|p| p.midi == 61 && !p.dead)), "missing-Tone C#4");
        // C6 from the same encoding must be present too.
        assert!(notes.iter().any(|n| n.pitches.iter().any(|p| p.midi == 84)), "missing-Tone C6");
        // Five missing raw definitions (C5, C6, two tied C#5 notes, C#4)
        // expand across the song's repeated sections: 290 -> 370 performed
        // Voice events. The two tied C#5 halves become one sustained event.
        assert_eq!(notes.len(), 370, "all Voice notes including omitted-Tone C pitches must be extracted");
        assert!(notes.iter().all(|n| !n.pitches.is_empty()));
    }

    #[test]
    fn real_simile_and_slashed_passages_keep_their_performed_notes() {
        let ctx = egui::Context::default();
        // Figure 1: Guitar3 bars 82/83 are Simple similes of bar 81. They have
        // no voices in GPIF, so audio must resolve the repeated source bar.
        let hana = std::path::Path::new(r"F:/guitar tab/Hana to Mizuame,Saishuu Densha.gp");
        if hana.exists() {
            let doc = crate::score::load_document(&ctx, hana, 0, 0, crate::score::StaffView::Auto).unwrap();
            let track = &doc.tracks_audio[3];
            let count_at = |mb: usize| {
                doc.timeline.bars.iter().filter(|c| c.mb == mb).map(|c| {
                    track.notes.iter().filter(|n| n.start >= c.start_sec - 1e-6 && n.start < c.start_sec + c.seconds - 1e-6).count()
                }).sum::<usize>()
            };
            let source = count_at(80);
            assert!(source > 0, "bar 81 has the written riff");
            assert_eq!(count_at(81), source, "bar 82 (Simple) repeats bar 81 in performed audio");
            assert_eq!(count_at(82), source, "bar 83 chains the simile and also repeats bar 81");
        }
        // Figure 2: Guitar2 bar 41 is entirely <Slashed/>: one repeated chord
        // per eighth note, with the real notes still stored behind each slash.
        let rolling = std::path::Path::new(r"F:/guitar tab/Guitar Pro File/転がる岩、君に朝が降る.gp");
        if rolling.exists() {
            let doc = crate::score::load_document(&ctx, rolling, 0, 0, crate::score::StaffView::Auto).unwrap();
            let clock = doc.timeline.bars.iter().find(|c| c.mb == 40).expect("bar 41 clock");
            let track = &doc.tracks_audio[2];
            let bar: Vec<_> = track.notes.iter().filter(|n| n.start >= clock.start_sec - 1e-6 && n.start < clock.start_sec + clock.seconds - 1e-6).collect();
            assert_eq!(bar.len(), 8, "eight sounding chord attacks behind eight rhythm slashes");
            for chord in &bar {
                let pitches: Vec<i32> = chord.pitches.iter().map(|p| p.midi).collect();
                assert_eq!(pitches, vec![69, 74, 79], "slash shorthand keeps the real chord pitches");
                assert!(chord.pitches.iter().all(|p| !p.dead && p.bend.is_none()));
            }
        }
    }
}
