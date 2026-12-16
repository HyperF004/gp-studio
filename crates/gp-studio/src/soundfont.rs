//! Built-in MIDI instrument backed by an SF2 SoundFont.
//!
//! This is the reference implementation of [`gp_sound::SoundSource`]. The
//! embedded GeneralUser GS bank is an open-licensed SoundFont; no proprietary
//! sample engine or external soundbank is loaded here.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;

use gp_sound::{
    AudioBuffer, MidiEvent, MidiMessage, PrepareConfig, ProcessContext, SoundSource,
    SoundSourceError, SourceDescriptor,
};
use rustysynth::{SoundFont, Synthesizer, SynthesizerSettings};

/// GeneralUser GS 2.0.3 by S. Christian Collins. See
/// assets/GeneralUser-GS-LICENSE.txt for its redistribution terms.
pub(crate) const SOUNDFONT_BYTES: &[u8] =
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/GeneralUser-GS.sf2"));

/// Standard MIDI instrument rendered by RustySynth from the embedded SF2.
pub struct SoundFontSource {
    synth: Synthesizer,
    sample_rate: u32,
    /// SoundFont note currently owning each (channel, key). RustySynth's
    /// note-off ends every voice of that key, so releases are matched by note id.
    owners: HashMap<(u8, u8), u64>,
}

impl SoundFontSource {
    pub fn new(sample_rate: u32) -> Result<Self, SoundSourceError> {
        if sample_rate == 0 {
            return Err(SoundSourceError::new("sample rate must be greater than zero"));
        }
        let mut cursor = Cursor::new(SOUNDFONT_BYTES);
        let sound_font = SoundFont::new(&mut cursor)
            .map_err(|e| SoundSourceError::new(format!("GeneralUser GS: {e}")))?;
        let mut settings = SynthesizerSettings::new(sample_rate as i32);
        // Dense strummed chords, long tied notes and a five-piece drum kit can
        // hold more than the default 64 voices per note.
        settings.maximum_polyphony = 256;
        let synth = Synthesizer::new(&Arc::new(sound_font), &settings)
            .map_err(|e| SoundSourceError::new(format!("MIDI synthesizer: {e}")))?;
        Ok(Self { synth, sample_rate, owners: HashMap::new() })
    }

    fn s(channel: u8) -> i32 { channel.min(15) as i32 }

    fn release(&mut self, channel: u8, key: u8, velocity: u8) {
        self.synth.process_midi_message(Self::s(channel), 0x80, key as i32, velocity as i32);
    }

    fn dispatch(&mut self, message: &MidiMessage) {
        match *message {
            MidiMessage::NoteOn { channel, key, velocity, note_id } => {
                if velocity == 0 {
                    self.note_off(channel, key, 0, note_id);
                    return;
                }
                let owner = (channel, key);
                if self.owners.contains_key(&owner) {
                    // A new attack on the same key replaces the older voice.
                    self.release(channel, key, 0);
                }
                self.synth.process_midi_message(
                    Self::s(channel), 0x90, key as i32, velocity as i32,
                );
                if let Some(id) = note_id {
                    self.owners.insert(owner, id);
                } else {
                    self.owners.remove(&owner);
                }
            }
            MidiMessage::NoteOff { channel, key, velocity, note_id } => {
                self.note_off(channel, key, velocity, note_id);
            }
            MidiMessage::KeyPressure { channel, key, pressure } => {
                self.synth.process_midi_message(Self::s(channel), 0xA0, key as i32, pressure as i32);
            }
            MidiMessage::ControlChange { channel, controller, value } => {
                if controller == 120 || controller == 123 {
                    self.owners.retain(|(ch, _), _| *ch != channel);
                }
                self.synth.process_midi_message(
                    Self::s(channel), 0xB0, controller as i32, value as i32,
                );
            }
            MidiMessage::ProgramChange { channel, program } => {
                self.synth.process_midi_message(Self::s(channel), 0xC0, program as i32, 0);
            }
            MidiMessage::ChannelPressure { channel, pressure } => {
                self.synth.process_midi_message(Self::s(channel), 0xD0, pressure as i32, 0);
            }
            MidiMessage::PitchBend { channel, value } => {
                let value = value.min(0x3FFF);
                self.synth.process_midi_message(
                    Self::s(channel), 0xE0, (value & 0x7F) as i32, (value >> 7) as i32,
                );
            }
        }
    }

    fn note_off(&mut self, channel: u8, key: u8, velocity: u8, note_id: Option<u64>) {
        let owner = (channel, key);
        let release = match (note_id, self.owners.get(&owner).copied()) {
            (Some(id), Some(current)) => id == current,
            (Some(_), None) => false,
            (None, _) => true,
        };
        if release {
            self.release(channel, key, velocity);
            self.owners.remove(&owner);
        }
    }
}

impl SoundSource for SoundFontSource {
    fn descriptor(&self) -> SourceDescriptor {
        SourceDescriptor {
            id: "builtin.soundfont.generaluser",
            name: "GeneralUser GS SoundFont",
            vendor: "S. Christian Collins",
            version: "2.0.3",
        }
    }

    fn prepare(&mut self, config: PrepareConfig) -> Result<(), SoundSourceError> {
        if config.sample_rate != self.sample_rate {
            return Err(SoundSourceError::new(format!(
                "source was built for {} Hz, host requested {} Hz",
                self.sample_rate, config.sample_rate
            )));
        }
        if config.max_block_frames == 0 {
            return Err(SoundSourceError::new("max_block_frames must be greater than zero"));
        }
        Ok(())
    }

    fn reset(&mut self) {
        self.synth.reset();
        self.owners.clear();
    }

    fn process(
        &mut self,
        events: &[MidiEvent],
        output: &mut AudioBuffer<'_>,
        _context: &ProcessContext,
    ) -> Result<(), SoundSourceError> {
        let frames = output.frames();
        if frames == 0 {
            return Ok(());
        }
        let left = &mut output.left[..frames];
        let right = &mut output.right[..frames];
        left.fill(0.0);
        right.fill(0.0);
        let mut cursor = 0usize;
        for event in events {
            let offset = (event.sample_offset as usize).min(frames);
            if offset > cursor {
                self.synth.render(&mut left[cursor..offset], &mut right[cursor..offset]);
                cursor = offset;
            }
            self.dispatch(&event.message);
        }
        if cursor < frames {
            self.synth.render(&mut left[cursor..], &mut right[cursor..]);
        }
        Ok(())
    }
}
