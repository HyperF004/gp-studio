//! Pluggable MIDI sound-source interface for GP Studio.
//!
//! This crate is deliberately small and has no GP-specific or DSP-specific
//! dependencies. A sound source is an instrument that accepts standard MIDI
//! events inside an audio block and writes stereo floating-point audio.
//! The model follows the host/plugin split used by CLAP, VST 3 and LV2:
//! the host prepares a sample rate and maximum block size, then calls
//! [`SoundSource::process`] once per audio block with a time-stamped event list.
//!
//! The built-in GeneralUser GS SoundFont source is the reference
//! implementation. A future CLAP, VST 3 or SFZ bridge only needs to implement
//! [`SoundSource`]; the transport, scheduler, mixer and audio callback stay
//! unchanged. See `docs/sound-source-interface.md` in the repository for the
//! mapping from these types to the standards.

use std::fmt;

/// Human-readable identity of a sound source, analogous to a CLAP plugin
/// descriptor or a VST 3 class registration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceDescriptor {
    /// Stable, reverse-DNS-like identifier, e.g. `builtin.soundfont.generaluser`.
    pub id: &'static str,
    /// Display name shown to the user.
    pub name: &'static str,
    /// Author or instrument vendor.
    pub vendor: &'static str,
    /// Bank / plugin version.
    pub version: &'static str,
}

/// Format negotiated once before audio starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrepareConfig {
    /// Output sample rate in hertz. Must be greater than zero.
    pub sample_rate: u32,
    /// Largest number of frames a single [`SoundSource::process`] call may carry.
    pub max_block_frames: usize,
}

/// Per-block transport information. Instrument plugins commonly use this for
/// tempo-synced LFOs, arpeggiators or latency reporting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProcessContext {
    /// Output sample rate in hertz.
    pub sample_rate: u32,
    /// Seconds since the host's transport epoch (restart/seek).
    pub transport_secs: f64,
    /// Whether the transport is currently advancing.
    pub playing: bool,
}

/// Stereo float output buffers for one process block. Both slices must be at
/// least the requested block length; the engine allocates them and never asks
/// a source to allocate memory on the audio thread.
pub struct AudioBuffer<'a> {
    pub left: &'a mut [f32],
    pub right: &'a mut [f32],
}

impl AudioBuffer<'_> {
    /// Number of stereo frames available. `process` must write exactly this
    /// many samples (or leave the host's cleared block as silence).
    pub fn frames(&self) -> usize {
        self.left.len().min(self.right.len())
    }
}

/// Channel-independent MIDI-style message. Pitch bend uses the standard MIDI
/// 14-bit range (0 = lowest, 8192 = centre, 16383 = highest).
#[derive(Clone, Debug, PartialEq)]
pub enum MidiMessage {
    /// Note-on. A velocity of zero is treated as note-off. `note_id` lets an
    /// instrument distinguish overlapping attacks on the same key (the same
    /// concept as CLAP's `note_id` and VST 3's `noteId`).
    NoteOn { channel: u8, key: u8, velocity: u8, note_id: Option<u64> },
    /// Note-off. When `note_id` is present only that attack is released.
    NoteOff { channel: u8, key: u8, velocity: u8, note_id: Option<u64> },
    /// Polyphonic key pressure (aftertouch).
    KeyPressure { channel: u8, key: u8, pressure: u8 },
    /// Control change, including CC64 sustain and CC120/123 all-notes-off.
    ControlChange { channel: u8, controller: u8, value: u8 },
    /// Program change; the bank layout is source-specific (General MIDI by default).
    ProgramChange { channel: u8, program: u8 },
    /// Channel pressure (monophonic aftertouch).
    ChannelPressure { channel: u8, pressure: u8 },
    /// 14-bit pitch bend, centre 8192.
    PitchBend { channel: u8, value: u16 },
}

/// One event placed inside the current audio block. `sample_offset` is counted
/// from the first frame of that block; events must be ordered by offset.
#[derive(Clone, Debug, PartialEq)]
pub struct MidiEvent {
    pub sample_offset: u32,
    pub message: MidiMessage,
}

impl MidiEvent {
    pub fn new(sample_offset: u32, message: MidiMessage) -> Self {
        Self { sample_offset, message }
    }
}

/// Errors reported by a sound source during preparation or processing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SoundSourceError {
    pub message: String,
}

impl SoundSourceError {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }
}

impl fmt::Display for SoundSourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SoundSourceError {}

/// A MIDI instrument: the only integration point a new sound source needs.
///
/// Threading: the host creates and prepares the source, then owns it on the
/// audio callback thread. `process` and `reset` are real-time methods and must
/// not block, allocate or perform I/O. `Send` is required so the source can be
/// moved into the audio thread.
pub trait SoundSource: Send {
    /// Identity used by selection UIs and logs.
    fn descriptor(&self) -> SourceDescriptor;

    /// Negotiate sample rate / block size. Called before the first `process`.
    fn prepare(&mut self, config: PrepareConfig) -> Result<(), SoundSourceError>;

    /// Drop all sounding voices and pending state without changing the source.
    fn reset(&mut self);

    /// Render one block. Every frame must be written to `output`; the host has
    /// already zeroed it, so a source may leave silent passages untouched.
    /// Events carry block-relative frame offsets and are sorted by offset.
    fn process(
        &mut self,
        events: &[MidiEvent],
        output: &mut AudioBuffer<'_>,
        context: &ProcessContext,
    ) -> Result<(), SoundSourceError>;

    /// Output latency in frames, used by hosts for playhead alignment.
    fn latency_frames(&self) -> u32 {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Recorder {
        seen: Vec<MidiMessage>,
    }

    impl SoundSource for Recorder {
        fn descriptor(&self) -> SourceDescriptor {
            SourceDescriptor { id: "test.recorder", name: "Recorder", vendor: "test", version: "1" }
        }
        fn prepare(&mut self, config: PrepareConfig) -> Result<(), SoundSourceError> {
            if config.sample_rate == 0 { return Err(SoundSourceError::new("bad rate")); }
            Ok(())
        }
        fn reset(&mut self) { self.seen.clear(); }
        fn process(&mut self, events: &[MidiEvent], output: &mut AudioBuffer<'_>, _context: &ProcessContext) -> Result<(), SoundSourceError> {
            self.seen.extend(events.iter().map(|e| e.message.clone()));
            output.left.fill(0.25);
            output.right.fill(-0.25);
            Ok(())
        }
    }

    #[test]
    fn interface_is_object_safe_and_carries_sample_accurate_midi() {
        let mut source: Box<dyn SoundSource> = Box::new(Recorder { seen: Vec::new() });
        assert_eq!(source.descriptor().id, "test.recorder");
        assert!(source.prepare(PrepareConfig { sample_rate: 0, max_block_frames: 64 }).is_err());
        source.prepare(PrepareConfig { sample_rate: 48_000, max_block_frames: 64 }).unwrap();
        let events = [
            MidiEvent::new(0, MidiMessage::NoteOn { channel: 0, key: 60, velocity: 100, note_id: Some(7) }),
            MidiEvent::new(32, MidiMessage::NoteOff { channel: 0, key: 60, velocity: 0, note_id: Some(7) }),
        ];
        let mut left = [0.0f32; 64];
        let mut right = [0.0f32; 64];
        let mut buffer = AudioBuffer { left: &mut left, right: &mut right };
        source.process(&events, &mut buffer, &ProcessContext { sample_rate: 48_000, transport_secs: 0.0, playing: true }).unwrap();
        assert_eq!(buffer.frames(), 64);
        assert_eq!(left[0], 0.25);
        assert_eq!(right[63], -0.25);
        source.reset();
        assert_eq!(source.latency_frames(), 0);
    }
}
