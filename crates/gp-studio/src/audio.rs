//! Native audio output for GP Studio.
//!
//! The score engine produces events (pitch + duration). This module turns them
//! into sound with cpal: a compact additive pluck for notes and a short
//! synthesized transient for the metronome. No samples, no RSE, no browser
//! AudioContext.

use std::f32::consts::TAU;
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, Stream, StreamConfig};

pub struct AudioEngine {
    mixer: Arc<Mutex<Mixer>>,
    _stream: Option<Stream>,
    pub status: String,
    pub running: bool,
}

impl AudioEngine {
    pub fn new() -> Self {
        let mixer = Arc::new(Mutex::new(Mixer::new(48_000.0)));
        match start_output(Arc::clone(&mixer)) {
            Ok((stream, sample_rate)) => {
                if let Ok(mut m) = mixer.lock() {
                    m.sample_rate = sample_rate as f32;
                }
                Self {
                    mixer,
                    _stream: Some(stream),
                    status: "音频设备已连接".to_string(),
                    running: true,
                }
            }
            Err(e) => Self {
                mixer,
                _stream: None,
                status: format!("音频设备不可用：{e}"),
                running: false,
            },
        }
    }

    pub fn note(&self, midi: i32, delay_secs: f32, dur_secs: f32, amp: f32) {
        if let Ok(mut m) = self.mixer.lock() {
            m.add_note(midi, delay_secs, dur_secs, amp);
        }
    }

    pub fn click(&self, kind: u8, delay_secs: f32, amp: f32) {
        if let Ok(mut m) = self.mixer.lock() {
            m.add_click(kind, delay_secs, amp);
        }
    }

    pub fn clear(&self) {
        if let Ok(mut m) = self.mixer.lock() {
            m.clear();
        }
    }
}

fn start_output(mixer: Arc<Mutex<Mixer>>) -> Result<(Stream, u32), String> {
    let host = cpal::default_host();
    let device = host.default_output_device().ok_or("没有默认输出设备")?;
    let supported = device.default_output_config().map_err(|e| e.to_string())?;
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let sample_rate = config.sample_rate;
    let stream = match sample_format {
        SampleFormat::F32 => build::<f32>(&device, &config, mixer),
        SampleFormat::I16 => build::<i16>(&device, &config, mixer),
        SampleFormat::U16 => build::<u16>(&device, &config, mixer),
        SampleFormat::I32 => build::<i32>(&device, &config, mixer),
        other => return Err(format!("未支持的输出样本格式 {other:?}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((stream, sample_rate))
}

fn build<T>(device: &cpal::Device, config: &StreamConfig, mixer: Arc<Mutex<Mixer>>) -> Result<Stream, String>
where
    T: SizedSample + FromSample<f32> + 'static,
{
    let channels = config.channels.max(1) as usize;
    let stream = device.build_output_stream(
        config.clone(),
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            let Ok(mut m) = mixer.lock() else { return; };
            for frame in data.chunks_mut(channels) {
                let (l, r) = m.next_sample();
                for (i, sample) in frame.iter_mut().enumerate() {
                    let v = if channels == 1 || i % 2 == 0 { l } else { r };
                    *sample = T::from_sample(v);
                }
            }
        },
        |err| eprintln!("audio stream error: {err}"),
        None,
    ).map_err(|e| e.to_string())?;
    Ok(stream)
}

struct Voice {
    freq: f32,
    phase: f32,
    phase_saw: f32,
    t: f32,
    dur: f32,
    amp: f32,
    delay: u32,
    alive: bool,
}

struct Click {
    t: f32,
    freq: f32,
    amp: f32,
    delay: u32,
    alive: bool,
}

struct Mixer {
    sample_rate: f32,
    voices: Vec<Voice>,
    clicks: Vec<Click>,
    rng: u32,
}

impl Mixer {
    fn new(sample_rate: f32) -> Self {
        Self { sample_rate, voices: Vec::new(), clicks: Vec::new(), rng: 0x1234_5678 }
    }

    fn delay_frames(&self, secs: f32) -> u32 {
        (secs.max(0.0) * self.sample_rate) as u32
    }

    fn clear(&mut self) {
        self.voices.clear();
        self.clicks.clear();
    }

    fn add_note(&mut self, midi: i32, delay_secs: f32, dur_secs: f32, amp: f32) {
        let freq = 440.0 * 2f32.powf((midi as f32 - 69.0) / 12.0);
        if !freq.is_finite() || !(25.0..5000.0).contains(&freq) {
            return;
        }
        self.voices.push(Voice {
            freq,
            phase: 0.0,
            phase_saw: 0.0,
            t: 0.0,
            dur: dur_secs.clamp(0.08, 4.0),
            amp: amp.clamp(0.0, 0.8),
            delay: self.delay_frames(delay_secs),
            alive: true,
        });
    }

    fn add_click(&mut self, kind: u8, delay_secs: f32, amp: f32) {
        let freq = match kind {
            0 => 1500.0,
            1 => 1000.0,
            _ => 760.0,
        };
        self.clicks.push(Click {
            t: 0.0,
            freq,
            amp: amp.clamp(0.0, 0.9),
            delay: self.delay_frames(delay_secs),
            alive: true,
        });
    }

    fn next_sample(&mut self) -> (f32, f32) {
        let sr = self.sample_rate;
        let dt = 1.0 / sr;
        let mut left = 0.0f32;
        let mut right = 0.0f32;

        for voice in &mut self.voices {
            if !voice.alive {
                continue;
            }
            if voice.delay > 0 {
                voice.delay -= 1;
                continue;
            }
            if voice.t > voice.dur + 0.35 {
                voice.alive = false;
                continue;
            }
            let attack = (voice.t / 0.006).clamp(0.0, 1.0);
            let decay = (-voice.t * 1.35).exp();
            let release = if voice.t > voice.dur {
                ((voice.dur + 0.35 - voice.t) / 0.35).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let body = voice.phase.sin() * 0.68;
            let edge = (voice.phase_saw / std::f32::consts::PI - 1.0) * 0.16;
            let s = (body + edge) * attack * decay * release * voice.amp;
            left += s * 0.92;
            right += s * 1.0;
            voice.phase = (voice.phase + TAU * voice.freq * dt).rem_euclid(TAU);
            voice.phase_saw = (voice.phase_saw + TAU * voice.freq * 1.003 * dt).rem_euclid(TAU);
            voice.t += dt;
        }
        self.voices.retain(|v| v.alive);

        let mut rng = self.rng;
        for click in &mut self.clicks {
            if !click.alive {
                continue;
            }
            if click.delay > 0 {
                click.delay -= 1;
                continue;
            }
            if click.t > 0.12 {
                click.alive = false;
                continue;
            }
            let env = (-click.t * 48.0).exp();
            let body = (TAU * click.freq * click.t).sin() * 0.7;
            let noise = if click.t < 0.018 {
                let mut x = rng;
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                rng = x;
                ((x as f32 / u32::MAX as f32) * 2.0 - 1.0) * 0.3 * (1.0 - click.t / 0.018)
            } else {
                0.0
            };
            let s = (body + noise) * env * click.amp;
            left += s * 0.82;
            right += s * 0.82;
            click.t += dt;
        }
        self.rng = rng;
        self.clicks.retain(|c| c.alive);
        (left.clamp(-1.0, 1.0), right.clamp(-1.0, 1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixer_produces_sound_for_a_note_and_then_becomes_silent() {
        let mut m = Mixer::new(48_000.0);
        m.add_note(69, 0.0, 0.2, 0.4);
        let mut peak = 0.0f32;
        for _ in 0..9000 {
            let (l, _) = m.next_sample();
            peak = peak.max(l.abs());
        }
        assert!(peak > 0.05, "note should be audible");
        // Run well past the note's lifetime; the mixer must release it.
        for _ in 0..40_000 {
            let _ = m.next_sample();
        }
        assert!(m.voices.is_empty(), "finished voices are pruned");
    }

    #[test]
    fn clear_stops_queued_audio_immediately() {
        let mut m = Mixer::new(48_000.0);
        m.add_note(60, 0.25, 1.0, 0.4);
        m.add_click(0, 0.1, 0.4);
        m.clear();
        assert!(m.voices.is_empty() && m.clicks.is_empty());
        assert_eq!(m.next_sample(), (0.0, 0.0));
    }
}
