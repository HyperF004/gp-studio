//! Native multi-timbral MIDI output for GP Studio.
//!
//! A single pure-Rust RustySynth engine is fed the embedded GeneralUser GS
//! SoundFont and scheduled MIDI messages (note on/off, program change, channel
//! volume and pan). cpal pulls PCM directly from that engine. This replaces the
//! old single-voice additive synth and gives every GP track its own program,
//! volume and pan.

use std::io::Cursor;
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, Stream, StreamConfig};
use rustysynth::{SoundFont, Synthesizer, SynthesizerSettings};

/// GeneralUser GS 2.0.3 by S. Christian Collins. See
/// assets/GeneralUser-GS-LICENSE.txt for its free software redistribution terms.
const SOUNDFONT_BYTES: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/GeneralUser-GS.sf2"));

/// One MIDI message to be applied after a delay (seconds). Batches let the
/// transport hand a whole frame's worth of notes to the audio thread under a
/// single lock instead of locking once per event.
#[derive(Clone, Copy, Debug)]
pub struct MidiBatchEvent {
    pub channel: i32,
    pub command: i32,
    pub data1: i32,
    pub data2: i32,
    pub delay_secs: f32,
}

pub struct AudioEngine {
    state: Arc<Mutex<AudioState>>,
    _stream: Option<Stream>,
    pub status: String,
    pub running: bool,
}

impl AudioEngine {
    pub fn new() -> Self {
        match start_output() {
            Ok((stream, state)) => Self {
                state,
                _stream: Some(stream),
                status: "GeneralUser GS · MIDI 音源已就绪".to_string(),
                running: true,
            },
            Err(e) => Self {
                state: Arc::new(Mutex::new(AudioState::empty())),
                _stream: None,
                status: format!("音频设备不可用：{e}"),
                running: false,
            },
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
        self.with_state(|s| if let Some(synth) = &mut s.synth {
            synth.set_master_volume(volume.clamp(0.0, 1.0));
        });
    }

    /// Stop all sounding and queued notes immediately.
    pub fn clear(&self) {
        self.with_state(|s| s.clear());
    }
}

fn start_output() -> Result<(Stream, Arc<Mutex<AudioState>>), String> {
    let host = cpal::default_host();
    let device = host.default_output_device().ok_or("没有默认输出设备")?;
    let supported = device.default_output_config().map_err(|e| e.to_string())?;
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let sample_rate = config.sample_rate;
    let state = Arc::new(Mutex::new(AudioState::new(sample_rate)?));
    let stream = match sample_format {
        SampleFormat::F32 => build::<f32>(&device, &config, Arc::clone(&state)),
        SampleFormat::I16 => build::<i16>(&device, &config, Arc::clone(&state)),
        SampleFormat::U16 => build::<u16>(&device, &config, Arc::clone(&state)),
        SampleFormat::I32 => build::<i32>(&device, &config, Arc::clone(&state)),
        other => return Err(format!("未支持的输出样本格式 {other:?}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((stream, state))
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
    frames: u32,
    channel: i32,
    command: i32,
    data1: i32,
    data2: i32,
}

struct AudioState {
    synth: Option<Synthesizer>,
    queue: Vec<TimedMidi>,
    sample_rate: u32,
    scratch_left: Vec<f32>,
    scratch_right: Vec<f32>,
}

impl AudioState {
    fn empty() -> Self {
        Self { synth: None, queue: Vec::new(), sample_rate: 48_000, scratch_left: Vec::new(), scratch_right: Vec::new() }
    }

    fn new(sample_rate: u32) -> Result<Self, String> {
        let mut cursor = Cursor::new(SOUNDFONT_BYTES);
        let sound_font = SoundFont::new(&mut cursor).map_err(|e| format!("加载 GeneralUser GS 失败：{e}"))?;
        let mut settings = SynthesizerSettings::new(sample_rate as i32);
        // Dense strummed chords, long tied notes and a five-piece drum kit can
        // easily hold more than the default 64 voices per note (layered presets
        // use several voices each). Raising the cap stops RustySynth stealing
        // still-sounding notes in the middle of a strum.
        settings.maximum_polyphony = 256;
        let synth = Synthesizer::new(&Arc::new(sound_font), &settings)
            .map_err(|e| format!("初始化 MIDI 合成器失败：{e}"))?;
        let mut state = Self::empty();
        state.synth = Some(synth);
        state.sample_rate = sample_rate;
        Ok(state)
    }

    fn schedule_midi(&mut self, delay_secs: f32, channel: i32, command: i32, data1: i32, data2: i32) {
        if self.synth.is_none() {
            return;
        }
        let frames = (delay_secs.max(0.0) * self.sample_rate as f32).round() as u32;
        self.queue.push(TimedMidi { frames, channel, command, data1, data2 });
        // A score normally schedules events in increasing delay order. Keep the
        // invariant explicit so note-offs, clicks and track resyncs interleave correctly.
        self.queue.sort_by_key(|e| e.frames);
    }

    fn schedule_batch(&mut self, events: &[MidiBatchEvent]) {
        if self.synth.is_none() { return; }
        let sr = self.sample_rate as f32;
        self.queue.reserve(events.len());
        for e in events {
            let frames = (e.delay_secs.max(0.0) * sr).round() as u32;
            self.queue.push(TimedMidi { frames, channel: e.channel, command: e.command, data1: e.data1, data2: e.data2 });
        }
        self.queue.sort_by_key(|e| e.frames);
    }

    fn clear(&mut self) {
        self.queue.clear();
        if let Some(synth) = &mut self.synth {
            synth.reset();
        }
    }

    fn fill<T>(&mut self, data: &mut [T], channels: usize)
    where
        T: SizedSample + FromSample<f32>,
    {
        let total_frames = data.len() / channels;
        if total_frames == 0 {
            return;
        }
        let Some(_) = self.synth else {
            for sample in data.iter_mut() {
                *sample = T::from_sample(0.0);
            }
            return;
        };
        let mut pos = 0usize;
        while pos < total_frames {
            while self.queue.first().map(|e| e.frames == 0).unwrap_or(false) {
                let e = self.queue.remove(0);
                if let Some(synth) = &mut self.synth {
                    synth.process_midi_message(e.channel, e.command, e.data1, e.data2);
                }
            }
            let available = total_frames - pos;
            let chunk = self
                .queue
                .first()
                .map(|e| (e.frames as usize).min(available))
                .unwrap_or(available);
            if chunk == 0 {
                continue;
            }
            self.scratch_left.resize(chunk, 0.0);
            self.scratch_right.resize(chunk, 0.0);
            {
                let Some(synth) = &mut self.synth else { break; };
                synth.render(&mut self.scratch_left[..chunk], &mut self.scratch_right[..chunk]);
            }
            for i in 0..chunk {
                let frame = (pos + i) * channels;
                let l = self.scratch_left[i];
                let r = self.scratch_right[i];
                for c in 0..channels {
                    let v = if channels == 1 {
                        l
                    } else if c % 2 == 0 {
                        l
                    } else {
                        r
                    };
                    data[frame + c] = T::from_sample(v.clamp(-1.0, 1.0));
                }
            }
            for e in &mut self.queue {
                e.frames = e.frames.saturating_sub(chunk as u32);
            }
            pos += chunk;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_soundfont_loads_and_has_guitar_presets() {
        let mut cursor = Cursor::new(SOUNDFONT_BYTES);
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
        assert!(state.queue.windows(2).all(|w| w[0].frames <= w[1].frames));
        // Drive the exact queue/fill path used by the cpal callback.
        let mut pcm = vec![0.0f32; 2 * 24_000];
        state.fill(&mut pcm, 2);
        let peak = pcm.iter().fold(0.0f32, |a, s| a.max(s.abs()));
        assert!(peak > 0.005, "guitar note should produce audible PCM, peak={peak}");
        state.clear();
        assert!(state.queue.is_empty());
    }
}
