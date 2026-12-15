//! RSE (Real Sound Engine) playback for GP Studio.
//!
//! Built on the `gp-rse` crate, which implements the behaviour recovered from
//! Guitar Pro's AMAudio.dll: `.gp7bank` reading, Vorbis decoding, `smpl` loop
//! and `cue ` parsing, the attack-then-loop Looper, SoundCorrection pitch/gain,
//! and semitone pitch shifting. This module is the bridge to the mixer:
//!
//! * [RseTrackRequest] tells the loader which bank, pickup and sounding pitches
//!   a MIDI channel needs. Samples are chosen and decoded on the caller's
//!   thread (never inside the audio callback).
//! * [RseEngine] keeps one [gp_rse::Voice] per sounding note and interprets
//!   the same MIDI messages the SoundFont path receives (note on/off, pitch
//!   bend, channel volume CC7, pan CC10, all-notes-off).
//! * [RseEngine::render] mixes rendered voices into the output buffers. The
//!   caller decides whether a channel is handled here or by RustySynth.
//!
//! Only normal sustained playing is mapped in this version: per-track RSE bank
//! and pickup come from the score's `<RSE>` block, a sustain group is selected,
//! and the velocity layers follow the `f`/… dynamic names found in the bank.
//! Techniques, effect chains and the GPRSE musician are not emulated.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gp_rse::{Bank, Group, Sample, SampleData, Voice, Wave};

use crate::rse_fx::{FxChain, FxSpec};

/// Pitch-bend range used by GP Studio's scheduler (matches main.rs).
pub const RSE_BEND_RANGE_SEMITONES: f32 = 12.0;

/// One MIDI channel that should be rendered from an RSE bank.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RseTrackRequest {
    pub channel: i32,
    /// Bank id as written in the score (`<RSE><Bank>`), e.g. `Strat-Guitar`.
    pub bank: String,
    /// Preferred pickup: neck / middle / bridge / none.
    pub pickup: Option<String>,
    /// Sounding MIDI pitches used by this track; every one is pre-mapped to a
    /// decoded sample so the audio thread never touches files or Vorbis.
    pub pitches: Vec<i32>,
}

/// Default retail soundbank directory. Override with `GP_SOUNDBANK_DIR`.
pub fn default_soundbank_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("GP_SOUNDBANK_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    PathBuf::from(r"C:\ProgramData\Arobas Music\Soundbanks\com.arobas-music.soundbank.standard\banks")
}

/// Dynamic layers from most to least preferred for a normal note.
const DYNAMIC_ORDER: &[&str] = &["f", "mf", "ff", "mp", "fff", "p", "pp", "ppp", "pppp"];

fn dynamic_rank(name: &str) -> usize {
    DYNAMIC_ORDER
        .iter()
        .position(|d| d.eq_ignore_ascii_case(name))
        .unwrap_or(DYNAMIC_ORDER.len())
}

/// Pick the group used for ordinary sustained notes.
///
/// Preference: a `sustain` group, `pick` over `finger` over `key`, down-stroke
/// over up-stroke. Harmonics, slap/pop and muted groups are skipped when any
/// other group exists; if the bank only has such groups the first non-empty one
/// is used.
pub fn choose_group(bank: &Bank) -> Option<&Group> {
    fn score(group: &Group) -> Option<i32> {
        if group.samples.is_empty() {
            return None;
        }
        let lower: Vec<String> = group.path.iter().map(|s| s.to_ascii_lowercase()).collect();
        let has = |needle: &str| lower.iter().any(|t| t == needle);
        if has("harmonic") || has("palm_mute") || has("mute") || has("slap") || has("pop") || has("dead") {
            return None;
        }
        let mut s = 0;
        if has("sustain") {
            s += 100;
        }
        match lower.first().map(String::as_str) {
            Some("pick") => s += 40,
            Some("finger") => s += 30,
            Some("key") => s += 20,
            _ => {}
        }
        match lower.last().map(String::as_str) {
            Some("down") => s += 10,
            Some("up") => s += 5,
            _ => {}
        }
        Some(s)
    }
    let mut best: Option<(&Group, i32)> = None;
    for group in &bank.groups {
        if let Some(s) = score(group) {
            if best.map(|(_, bs)| s > bs).unwrap_or(true) {
                best = Some((group, s));
            }
        }
    }
    best.map(|(g, _)| g)
        .or_else(|| bank.groups.iter().find(|g| !g.samples.is_empty()))
}

/// Select the sample (recorded pitch) and wave (pickup) for one sounding note.
/// Returns the recorded MIDI pitch of the chosen sample and the wave to play.
pub fn choose_wave(group: &Group, pitch: i32, pickup: Option<&str>) -> Option<(i32, Wave)> {
    let mut base: Vec<&Sample> = group.samples.iter().collect();
    if base.iter().any(|s| s.option.eq_ignore_ascii_case("none")) {
        base.retain(|s| s.option.eq_ignore_ascii_case("none"));
    }
    let best_rank = base.iter().map(|s| dynamic_rank(&s.dynamic)).min()?;
    let mut layer: Vec<&Sample> = base.iter().copied().filter(|s| dynamic_rank(&s.dynamic) == best_rank).collect();
    layer.sort_by_key(|s| {
        let dist = if s.midi < 0 || pitch < 0 { 0i64 } else { (s.midi - pitch).abs() as i64 };
        (dist, if s.string < 0 { i64::MAX / 2 } else { s.string as i64 }, s.midi)
    });
    let wanted = pickup.map(|p| p.to_ascii_lowercase());
    for sample in layer {
        if let Some(w) = wanted
            .as_deref()
            .and_then(|w| sample.waves.iter().find(|wv| wv.pickup.eq_ignore_ascii_case(w)))
        {
            return Some((sample.midi, w.clone()));
        }
        if let Some(w) = sample.waves.iter().find(|wv| wv.pickup.eq_ignore_ascii_case("none")) {
            return Some((sample.midi, w.clone()));
        }
        if let Some(w) = sample.waves.first() {
            return Some((sample.midi, w.clone()));
        }
    }
    None
}

#[derive(Clone)]
struct ChannelSample {
    sample_midi: i32,
    wave: Wave,
    data: Arc<SampleData>,
}

struct RseChannel {
    samples: HashMap<i32, ChannelSample>,
    bend_semitones: f32,
    volume: f32,
    pan: f32,
    /// Per-channel effect chain (user-customisable / imported from GPIF).
    fx: FxChain,
}

struct RseVoice {
    /// Identity of the attack that created this voice. `note_off` releases only
    /// this id, so the release of a repeated note can never silence its successor.
    id: u64,
    channel: i32,
    note: i32,
    base_semitones: f32,
    voice: Voice,
}

/// Multi-channel RSE sample player. Owned by the audio state; all methods are
/// cheap after construction and safe to call from the cpal callback.
pub struct RseEngine {
    channels: HashMap<i32, RseChannel>,
    voices: Vec<RseVoice>,
    sample_rate: u32,
    master_gain: f32,
    scratch_l: Vec<f32>,
    scratch_r: Vec<f32>,
    /// Per-channel dry bus (summed voices), processed by `fx` before mixing.
    bus_l: Vec<f32>,
    bus_r: Vec<f32>,
    /// Stereo mix bus for one block; the master soft limiter runs on the
    /// summed tracks rather than on each track in isolation.
    mix_l: Vec<f32>,
    mix_r: Vec<f32>,
    /// Effect specs currently applied per channel; used to rebuild clean chains
    /// (and reset delay/reverb tails) on clear().
    fx_specs: HashMap<i32, Vec<FxSpec>>,
    /// Number of distinct decoded samples held in memory.
    pub decoded_samples: usize,
    /// Number of mapped MIDI channels.
    pub mapped_channels: usize,
    /// Human-readable notes about skipped banks/samples.
    pub notes: Vec<String>,
    /// Attack/release pairing for the legacy id-less `midi()` entry point.
    anon_notes: HashMap<(i32, i32), VecDeque<u64>>,
    next_anon_id: u64,
}

const ANON_ID_BASE: u64 = 1 << 63;

impl RseEngine {
    /// An engine with no mapped channels.
    pub fn empty(sample_rate: u32) -> Self {
        Self {
            channels: HashMap::new(),
            voices: Vec::new(),
            sample_rate,
            master_gain: 1.0,
            scratch_l: Vec::new(),
            scratch_r: Vec::new(),
            bus_l: Vec::new(),
            bus_r: Vec::new(),
            mix_l: Vec::new(),
            mix_r: Vec::new(),
            fx_specs: HashMap::new(),
            decoded_samples: 0,
            mapped_channels: 0,
            notes: Vec::new(),
            anon_notes: HashMap::new(),
            next_anon_id: ANON_ID_BASE,
        }
    }

    /// Load banks and pre-decode every sample needed by `requests`. Runs on the
    /// caller's thread (UI/config thread), not on the audio thread.
    pub fn load(requests: &[RseTrackRequest], sample_rate: u32, soundbank_dir: &Path) -> Self {
        let mut engine = Self::empty(sample_rate);
        let mut banks: HashMap<String, Option<Bank>> = HashMap::new();
        let mut decoded: HashMap<(String, String), Option<Arc<SampleData>>> = HashMap::new();

        for req in requests {
            if engine.channels.contains_key(&req.channel) {
                continue;
            }
            let bad_name = req.bank.is_empty()
                || req.bank.contains('/')
                || req.bank.contains('\\')
                || req.bank.contains("..")
                || req.bank.contains(':');
            if bad_name {
                engine.notes.push(format!("无效的音色库名：{}", req.bank));
                continue;
            }
            let bank = banks.entry(req.bank.clone()).or_insert_with(|| {
                let path = soundbank_dir.join(format!("{}.gp7bank", req.bank));
                match Bank::open(&path) {
                    Ok(b) => Some(b),
                    Err(e) => {
                        engine.notes.push(format!("无法加载 {}：{e}", path.display()));
                        None
                    }
                }
            });
            let Some(bank) = bank.as_ref() else { continue };
            let Some(group) = choose_group(bank) else {
                engine.notes.push(format!("{}：没有可用的采样分组", req.bank));
                continue;
            };
            let mut channels_samples: HashMap<i32, ChannelSample> = HashMap::new();
            let mut pitches = req.pitches.clone();
            pitches.sort_unstable();
            pitches.dedup();
            for pitch in pitches {
                let Some((sample_midi, wave)) = choose_wave(group, pitch, req.pickup.as_deref()) else {
                    continue;
                };
                let key = (req.bank.clone(), wave.file.clone());
                let data = decoded.entry(key).or_insert_with(|| match bank.sample_data(&wave.file) {
                    Ok(d) => Some(Arc::new(d)),
                    Err(e) => {
                        engine.notes.push(format!("解码 {} 失败：{e}", wave.file));
                        None
                    }
                });
                if let Some(data) = data {
                    channels_samples.insert(
                        pitch,
                        ChannelSample { sample_midi, wave: wave.clone(), data: Arc::clone(data) },
                    );
                }
            }
            if channels_samples.is_empty() {
                engine.notes.push(format!("{}：没有为任何音高找到采样", req.bank));
                continue;
            }
            engine.mapped_channels += 1;
            engine.channels.insert(
                req.channel,
                RseChannel { samples: channels_samples, bend_semitones: 0.0, volume: 1.0, pan: 0.5, fx: FxChain::empty(sample_rate) },
            );
        }
        engine.decoded_samples = decoded.values().filter(|d| d.is_some()).count();
        engine
    }

    pub fn has_channel(&self, channel: i32) -> bool {
        self.channels.contains_key(&channel)
    }

    #[cfg(test)]
    pub fn active_voices(&self) -> usize {
        self.voices.iter().filter(|v| !v.voice.is_finished()).count()
    }

    pub fn set_master_gain(&mut self, gain: f32) {
        self.master_gain = gain.clamp(0.0, 1.0);
    }

    /// Replace the effect chain of one mapped MIDI channel. The chain starts
    /// with clean filter/delay state; voices already sounding keep ringing
    /// through the new chain.
    pub fn set_channel_fx(&mut self, channel: i32, specs: &[FxSpec]) {
        if self.channels.contains_key(&channel) {
            if let Some(ch) = self.channels.get_mut(&channel) {
                ch.fx = FxChain::new(specs, self.sample_rate);
            }
            self.fx_specs.insert(channel, specs.to_vec());
        }
    }

    /// Apply the same newly-built chain to all listed channels.
    pub fn set_fx_for_channels(&mut self, channels: &[i32], specs: &[FxSpec]) {
        for &channel in channels {
            self.set_channel_fx(channel, specs);
        }
    }

    /// Stop every voice immediately and flush effect tails (used on
    /// pause/seek/track reload).
    pub fn clear(&mut self) {
        self.voices.clear();
        self.anon_notes.clear();
        let rate = self.sample_rate;
        for (&channel, specs) in &self.fx_specs {
            if let Some(ch) = self.channels.get_mut(&channel) {
                ch.fx = FxChain::new(specs, rate);
            }
        }
    }

    /// Interpret one MIDI message. Returns `true` when the channel is mapped to
    /// RSE (the message has been consumed and must not reach RustySynth).
    #[allow(dead_code)] // id-less convenience API; the audio path calls `midi_with_id`
    pub fn midi(&mut self, channel: i32, command: i32, data1: i32, data2: i32) -> bool {
        self.midi_with_id(channel, command, data1, data2, 0)
    }

    /// Identity-aware entry point used by the audio callback. `note_id` is the
    /// same value on a note-on and its matching note-off; 0 means "anonymous"
    /// (the legacy API pairs attacks and releases per channel/pitch in FIFO order).
    pub fn midi_with_id(&mut self, channel: i32, command: i32, data1: i32, data2: i32, note_id: u64) -> bool {
        if !self.has_channel(channel) {
            return false;
        }
        match command & 0xF0 {
            0x90 if data2 > 0 => {
                let id = if note_id != 0 {
                    note_id
                } else {
                    if self.next_anon_id == 0 { self.next_anon_id = ANON_ID_BASE; }
                    let id = self.next_anon_id;
                    self.next_anon_id = self.next_anon_id.wrapping_add(1);
                    self.anon_notes.entry((channel, data1)).or_default().push_back(id);
                    id
                };
                self.note_on(channel, data1, id);
            }
            0x80 | 0x90 => {
                let id = if note_id != 0 {
                    note_id
                } else {
                    match self.anon_notes.get_mut(&(channel, data1)).and_then(|q| q.pop_front()) {
                        Some(id) => id,
                        None => return true,
                    }
                };
                self.note_off(channel, data1, id);
            }
            0xE0 => {
                let raw = (data1 & 0x7F) | ((data2 & 0x7F) << 7);
                let semis = (raw as f32 - 8192.0) / 8192.0 * RSE_BEND_RANGE_SEMITONES;
                if let Some(ch) = self.channels.get_mut(&channel) {
                    ch.bend_semitones = semis;
                }
                for v in self.voices.iter_mut().filter(|v| v.channel == channel) {
                    v.voice.set_pitch_semitones(v.base_semitones + semis);
                }
            }
            0xB0 => match data1 {
                7 => {
                    if let Some(ch) = self.channels.get_mut(&channel) {
                        ch.volume = (data2.clamp(0, 127) as f32) / 127.0;
                    }
                }
                10 => {
                    if let Some(ch) = self.channels.get_mut(&channel) {
                        ch.pan = (data2.clamp(0, 127) as f32) / 127.0;
                    }
                }
                120 | 123 => {
                    for v in self.voices.iter_mut().filter(|v| v.channel == channel) {
                        v.voice.release();
                    }
                    let keys: Vec<(i32, i32)> = self.anon_notes.keys().filter(|(ch, _)| *ch == channel).copied().collect();
                    for key in keys { self.anon_notes.remove(&key); }
                }
                _ => {}
            },
            _ => {}
        }
        true
    }

    fn note_on(&mut self, channel: i32, note: i32, id: u64) {
        let Some(ch) = self.channels.get(&channel) else { return };
        // Exact match first; otherwise the nearest pre-loaded pitch.
        let entry = ch.samples.get(&note).or_else(|| {
            ch.samples.iter().min_by_key(|(pitch, _)| ((*pitch - note).abs(), **pitch)).map(|(_, e)| e)
        });
        let Some(entry) = entry else { return };
        let Ok(mut voice) = Voice::from_wave(&entry.data, self.sample_rate, &entry.wave) else {
            return;
        };
        let base = (note - entry.sample_midi) as f32;
        voice.set_pitch_semitones(base + ch.bend_semitones);
        // A new attack on the same string/pitch replaces the vibration that is
        // still ringing: fade the older voice out instead of layering it under
        // the new pick attack. The old voice keeps its own id; its later
        // note-off finds an already-releasing/finished voice and changes nothing.
        for v in self.voices.iter_mut() {
            if v.channel == channel && v.note == note && !v.voice.is_finished() {
                v.voice.release();
            }
        }
        self.voices.push(RseVoice { id, channel, note, base_semitones: base, voice });
    }

    fn note_off(&mut self, channel: i32, note: i32, id: u64) {
        for v in self.voices.iter_mut().rev() {
            if v.id == id && v.channel == channel && v.note == note && !v.voice.is_finished() {
                v.voice.release();
                break;
            }
        }
    }

    /// Render all active voices into their channel buses, run each channel's
    /// effect chain (GP order: voices -> effects; volume/pan/master gain are
    /// applied afterwards), and add the result into `left`/`right`.
    pub fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        let n = left.len().min(right.len());
        let any_fx = self.channels.values().any(|c| !c.fx.is_empty());
        if n == 0 || (self.voices.is_empty() && !any_fx) {
            return;
        }
        self.scratch_l.resize(n, 0.0);
        self.scratch_r.resize(n, 0.0);
        self.bus_l.resize(n, 0.0);
        self.bus_r.resize(n, 0.0);
        self.mix_l.resize(n, 0.0);
        self.mix_r.resize(n, 0.0);
        self.mix_l[..n].fill(0.0);
        self.mix_r[..n].fill(0.0);
        // Process every channel that has voices or a non-empty effect chain
        // (the latter keeps reverb/delay tails ringing after the last note-off).
        let mut active_channels: Vec<i32> = self
            .voices
            .iter()
            .filter(|v| !v.voice.is_finished())
            .map(|v| v.channel)
            .collect();
        active_channels.extend(self.channels.iter().filter(|(_, c)| !c.fx.is_empty()).map(|(ch, _)| *ch));
        active_channels.sort_unstable();
        active_channels.dedup();
        for channel in active_channels {
            self.bus_l[..n].fill(0.0);
            self.bus_r[..n].fill(0.0);
            for v in self.voices.iter_mut() {
                if v.channel != channel || v.voice.is_finished() {
                    continue;
                }
                self.scratch_l[..n].fill(0.0);
                self.scratch_r[..n].fill(0.0);
                v.voice.render_stereo(&mut self.scratch_l[..n], &mut self.scratch_r[..n]);
                for i in 0..n {
                    self.bus_l[i] += self.scratch_l[i];
                    self.bus_r[i] += self.scratch_r[i];
                }
            }
            let Some(ch) = self.channels.get_mut(&channel) else { continue };
            ch.fx.process(&mut self.bus_l[..n], &mut self.bus_r[..n]);
            // Per-channel fader/pan feed the stereo mix bus. Master gain and
            // peak management happen once after all tracks are summed.
            let gain = ch.volume;
            let pan = ch.pan.clamp(0.0, 1.0);
            let gl = gain * if pan <= 0.5 { 1.0 } else { 2.0 * (1.0 - pan) };
            let gr = gain * if pan >= 0.5 { 1.0 } else { 2.0 * pan };
            for i in 0..n {
                self.mix_l[i] += self.bus_l[i] * gl;
                self.mix_r[i] += self.bus_r[i] * gr;
            }
        }
        // Transparent below the knee; a C1 soft limiter instead of hard digital
        // clipping when many hot tracks happen to align on a transient.
        let master = self.master_gain;
        for i in 0..n {
            left[i] += crate::rse_fx::soft_limit_sample(self.mix_l[i] * master);
            right[i] += crate::rse_fx::soft_limit_sample(self.mix_r[i] * master);
        }
        self.voices.retain(|v| !v.voice.is_finished());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn real_bank(name: &str) -> Option<Bank> {
        let path = default_soundbank_dir().join(format!("{name}.gp7bank"));
        match Bank::open(&path) {
            Ok(b) => Some(b),
            Err(_) => {
                eprintln!("跳过：缺少真实音色库 {}", path.display());
                None
            }
        }
    }

    #[test]
    fn group_and_wave_selection_prefers_sustain_picked_bridge() {
        let Some(bank) = real_bank("Strat-Guitar") else { return };
        let group = choose_group(&bank).expect("sustain group");
        assert!(group.path.iter().any(|t| t == "sustain"), "picked {:?}", group.path);
        let (sample_midi, wave) = choose_wave(group, 64, Some("bridge")).expect("sample");
        assert_eq!(sample_midi, 64, "exact recorded pitch should exist");
        assert_eq!(wave.pickup, "bridge");
        assert!(!wave.file.is_empty());
    }

    #[test]
    fn loaded_engine_routes_notes_bends_and_volume() {
        let Some(_bank) = real_bank("Strat-Guitar") else { return };
        let requests = vec![RseTrackRequest {
            channel: 0,
            bank: "Strat-Guitar".into(),
            pickup: Some("bridge".into()),
            pitches: vec![64],
        }];
        let mut engine = RseEngine::load(&requests, 48_000, &default_soundbank_dir());
        assert_eq!(engine.mapped_channels, 1, "notes: {:?}", engine.notes);
        assert!(engine.decoded_samples >= 1);
        assert!(engine.midi(0, 0x90, 64, 100));
        assert!(!engine.midi(1, 0x90, 64, 100), "unmapped channel falls through");
        let mut left = vec![0.0f32; 2048];
        let mut right = vec![0.0f32; 2048];
        engine.render(&mut left, &mut right);
        assert!(left.iter().any(|s| s.abs() > 1e-4), "RSE note should produce audio");
        assert!(engine.active_voices() >= 1);
        // Bend +2 semitones (wheel 8192 + 8192*2/12 = 9557).
        let raw = 9557i32;
        engine.midi(0, 0xE0, raw & 0x7F, (raw >> 7) & 0x7F);
        let v = engine.voices.last().unwrap();
        assert!((v.voice.pitch_semitones() - 2.0).abs() < 0.01, "bend applied");
        // CC7 volume 0 silences output; all-notes-off releases voices.
        engine.midi(0, 0xB0, 7, 0);
        left.fill(0.0);
        right.fill(0.0);
        engine.render(&mut left, &mut right);
        assert!(left.iter().all(|s| s.abs() < 1e-6), "CC7=0 mutes RSE channel");
        engine.midi(0, 0xB0, 7, 127);
        engine.midi(0, 0xB0, 123, 0);
        for _ in 0..2000 {
            let mut l = vec![0.0f32; 1024];
            let mut r = vec![0.0f32; 1024];
            engine.render(&mut l, &mut r);
            if engine.active_voices() == 0 {
                break;
            }
        }
        assert_eq!(engine.active_voices(), 0, "release fade completes");
    }

    #[test]
    fn missing_bank_is_reported_without_panicking() {
        let requests = vec![RseTrackRequest {
            channel: 0,
            bank: "Definitely-Not-A-Bank".into(),
            pickup: None,
            pitches: vec![60],
        }];
        let mut engine = RseEngine::load(&requests, 48_000, &default_soundbank_dir());
        assert_eq!(engine.mapped_channels, 0);
        assert!(!engine.notes.is_empty());
        assert!(!engine.midi(0, 0x90, 60, 100));
    }

    #[test]
    fn channel_fx_processes_rse_bus_and_reverb_tail_survives_note_off() {
        let Some(_bank) = real_bank("Strat-Guitar") else { return; };
        let requests = vec![RseTrackRequest {
            channel: 0,
            bank: "Strat-Guitar".into(),
            pickup: Some("bridge".into()),
            pitches: vec![64],
        }];
        let mut dry = RseEngine::load(&requests, 48_000, &default_soundbank_dir());
        let mut wet = RseEngine::load(&requests, 48_000, &default_soundbank_dir());
        let specs = vec![
            FxSpec::from_model("E03_OverdriveScreamer").expect("catalog drive model"),
            FxSpec::from_model("M04_StudioReverbRoomAmbience").expect("catalog reverb model"),
        ];
        wet.set_channel_fx(0, &specs);
        // Unmapped channels ignore the call.
        wet.set_channel_fx(5, &specs);
        assert!(dry.midi(0, 0x90, 64, 100));
        assert!(wet.midi(0, 0x90, 64, 100));
        let energy = |v: &[f32]| v.iter().map(|x| x * x).sum::<f32>();
        let mut dl = vec![0.0f32; 4096];
        let mut dr = vec![0.0f32; 4096];
        let mut wl = vec![0.0f32; 4096];
        let mut wr = vec![0.0f32; 4096];
        dry.render(&mut dl, &mut dr);
        wet.render(&mut wl, &mut wr);
        assert!(energy(&dl) > 0.0 && energy(&wl) > 0.0 && energy(&wr) > 0.0);
        let diff = wl.iter().zip(&dl).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(diff > 1e-3, "channel FX must alter the RSE bus output (dry/wet diff {diff})");
        assert!(wl.iter().chain(wr.iter()).all(|x| x.is_finite()), "FX output finite");
        // Release all notes on both engines and wait until both have no voices.
        dry.midi(0, 0xB0, 123, 0);
        wet.midi(0, 0xB0, 123, 0);
        let mut blocks = 0usize;
        while (dry.active_voices() > 0 || wet.active_voices() > 0) && blocks < 3000 {
            dl.fill(0.0);
            dr.fill(0.0);
            wl.fill(0.0);
            wr.fill(0.0);
            dry.render(&mut dl, &mut dr);
            wet.render(&mut wl, &mut wr);
            blocks += 1;
        }
        assert_eq!(dry.active_voices(), 0);
        assert_eq!(wet.active_voices(), 0);
        // No voices left: dry path is silent, wet path still has a reverb tail.
        let mut tails = Vec::new();
        for _ in 0..12 {
            dl.fill(0.0);
            dr.fill(0.0);
            wl.fill(0.0);
            wr.fill(0.0);
            dry.render(&mut dl, &mut dr);
            wet.render(&mut wl, &mut wr);
            assert!(energy(&dl) == 0.0, "dry engine must be silent without voices/FX");
            tails.push(energy(&wl).max(energy(&wr)));
        }
        assert!(tails[0] > 1e-7, "reverb tail should ring immediately after the last voice ended, energy {}", tails[0]);
        assert!(tails[11] < tails[0], "reverb tail should decay: {} -> {}", tails[0], tails[11]);
        assert!(wl.iter().chain(wr.iter()).all(|x| x.is_finite()));
        // clear() stops voices and flushes filter/delay memory, keeping specs for the next note.
        wet.clear();
        wl.fill(0.0);
        wr.fill(0.0);
        wet.render(&mut wl, &mut wr);
        assert!(energy(&wl) == 0.0 && energy(&wr) == 0.0, "clear resets FX state");
        assert!(wet.midi(0, 0x90, 64, 100));
        wl.fill(0.0);
        wr.fill(0.0);
        wet.render(&mut wl, &mut wr);
        assert!(energy(&wl) > 0.0, "chain still active after clear");
    }

    #[test]
    fn modern_gp_sound_preset_chain_changes_rse_output() {
        let path = Path::new(r"E:\re-guitarpro\out\export\MIDI\revalidate\dot_tuplet.gp");
        let Ok(data) = std::fs::read(path) else {
            eprintln!("跳过：缺少现代 .gp 样本");
            return;
        };
        let tracks = crate::score::extract_rse_tracks(&data);
        let Some(track) = tracks.get(2) else { return; };
        let Some(sound) = track.sounds.get(track.active_sound) else { return; };
        assert!(!sound.fx.is_empty(), "modern preset carries a chain");
        let Some(bank) = sound.bank.clone() else { return; };
        let dir = default_soundbank_dir();
        if !dir.join(format!("{bank}.gp7bank")).exists() {
            eprintln!("跳过：缺少真实音色库 {bank}");
            return;
        }
        let requests = vec![RseTrackRequest { channel: 0, bank, pickup: sound.pickup.clone(), pitches: vec![52, 55, 59, 64] }];
        let mut dry = RseEngine::load(&requests, 48_000, &dir);
        let mut wet = RseEngine::load(&requests, 48_000, &dir);
        wet.set_channel_fx(0, &sound.fx);
        assert!(dry.midi(0, 0x90, 64, 100));
        assert!(wet.midi(0, 0x90, 64, 100));
        let mut dl = vec![0.0f32; 4096];
        let mut dr = vec![0.0f32; 4096];
        let mut wl = vec![0.0f32; 4096];
        let mut wr = vec![0.0f32; 4096];
        dry.render(&mut dl, &mut dr);
        wet.render(&mut wl, &mut wr);
        let energy = |v: &[f32]| v.iter().map(|x| x * x).sum::<f32>();
        assert!(energy(&dl) > 0.0 && energy(&wl) > 0.0, "RSE bank should produce audio");
        let diff = wl.iter().zip(&dl).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(diff > 1e-3, "modern preset chain must change playback timbre (dry/wet diff {diff})");
        assert!(wl.iter().chain(wr.iter()).all(|x| x.is_finite()));
    }

    #[test]
    fn real_overdrive_chain_is_gain_staged_and_keeps_dynamics() {
        let Some(_bank) = real_bank("Strat-Guitar") else { return; };
        let requests = vec![RseTrackRequest {
            channel: 0, bank: "Strat-Guitar".into(), pickup: Some("bridge".into()),
            pitches: vec![40, 45, 50, 55, 59, 64, 67, 71, 74, 76, 79, 83, 88],
        }];
        // The real Lead preset from 言って.gpx: Screamer -> Vintage -> G-EQ.
        let specs = vec![
            FxSpec::from_gp_effect("E03_OverdriveScreamer", &[0.84, 0.5, 0.84]).unwrap(),
            FxSpec::from_gp_effect("A05_StackBritishVintage", &[0.85, 0.67, 0.36, 0.66, 0.52]).unwrap(),
            FxSpec::from_gp_effect("E30_EqGEq", &[0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.342857]).unwrap(),
        ];
        let mut dry = RseEngine::load(&requests, 48_000, &default_soundbank_dir());
        let mut wet = RseEngine::load(&requests, 48_000, &default_soundbank_dir());
        assert!(dry.mapped_channels == 1 && wet.mapped_channels == 1);
        wet.set_channel_fx(0, &specs);
        let mut dry_all = Vec::new();
        let mut wet_all = Vec::new();
        let notes = [(40, 0usize), (45, 3000), (50, 6000), (55, 9000), (59, 12000), (64, 15000)];
        for step in 0..160 {
            for &(n, at) in &notes {
                if step * 1024 >= at && step * 1024 < at + 1024 {
                    dry.midi(0, 0x90, n, 100); wet.midi(0, 0x90, n, 100);
                }
            }
            let (mut l, mut r) = (vec![0.0f32; 1024], vec![0.0f32; 1024]);
            dry.render(&mut l, &mut r); dry_all.extend_from_slice(&l);
            let (mut l, mut r) = (vec![0.0f32; 1024], vec![0.0f32; 1024]);
            wet.render(&mut l, &mut r); wet_all.extend_from_slice(&l);
        }
        let statistics = |v: &[f32]| {
            let peak = v.iter().fold(0.0f32, |a, x| a.max(x.abs()));
            let rms = (v.iter().map(|x| x * x).sum::<f32>() / v.len().max(1) as f32).sqrt();
            (peak, rms)
        };
        let (dry_peak, dry_rms) = statistics(&dry_all);
        let (wet_peak, wet_rms) = statistics(&wet_all);
        assert!(dry_peak > 0.1 && dry_rms > 0.01, "real bank should produce a playing signal");
        assert!(wet_all.iter().all(|x| x.is_finite()));
        assert!(wet_peak <= 0.85, "preset chain must stay clear of full scale: peak {wet_peak}");
        // The original approximation delivered +23 dB RMS / +11 dB peak and squashed the
        // performance into near-clipping. The voiced model stays in a musical +3..+10 dB window.
        let rms_gain = wet_rms / dry_rms;
        assert!((1.15..4.0).contains(&rms_gain), "overdrive RMS gain should be musical, got {rms_gain:.2}x");
        assert!(wet_peak < dry_peak * 1.2, "wet peak must not explode over dry: dry {dry_peak} wet {wet_peak}");
        let crest_db = 20.0 * (wet_peak / wet_rms.max(1e-12)).log10();
        assert!(crest_db > 9.5, "transient shape must survive processing, crest {crest_db:.1} dB");
        eprintln!("real E03→A05→E30: dry peak/rms {dry_peak:.3}/{dry_rms:.4}; wet {wet_peak:.3}/{wet_rms:.4}; crest {crest_db:.1} dB");
    }

    #[test]
    fn summed_hot_tracks_are_kept_below_soft_ceiling() {
        let Some(_bank) = real_bank("Strat-Guitar") else { return; };
        let requests: Vec<RseTrackRequest> = (0..12).map(|ch| RseTrackRequest {
            channel: ch, bank: "Strat-Guitar".into(), pickup: Some("bridge".into()), pitches: vec![64],
        }).collect();
        let mut engine = RseEngine::load(&requests, 48_000, &default_soundbank_dir());
        assert_eq!(engine.mapped_channels, 12);
        for ch in 0..12 { assert!(engine.midi(ch, 0x90, 64, 127)); }
        let mut peak = 0.0f32;
        for _ in 0..24 {
            let mut l = vec![0.0f32; 1024]; let mut r = vec![0.0f32; 1024];
            engine.render(&mut l, &mut r);
            for x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                assert!(x.abs() <= 0.9751, "summed tracks must be soft-limited below full scale, got {x}");
                peak = peak.max(x.abs());
            }
        }
        assert!(peak > 0.9, "the hot unison tracks should actually exercise the limiter (peak {peak})");
    }

    /// Regression for dropped consecutive identical pitches: the release of the
    /// previous attack used to release the *newest* voice of that pitch, which
    /// is exactly the note that just started. A late/stale release must only
    /// affect its own (already superseded) voice.
    #[test]
    fn stale_release_of_a_repeated_pitch_keeps_the_new_attack_sounding() {
        let Some(_bank) = real_bank("Strat-Guitar") else { return; };
        let requests = vec![RseTrackRequest {
            channel: 0,
            bank: "Strat-Guitar".into(),
            pickup: Some("bridge".into()),
            pitches: vec![64],
        }];
        let mut engine = RseEngine::load(&requests, 48_000, &default_soundbank_dir());
        assert_eq!(engine.mapped_channels, 1, "notes: {:?}", engine.notes);
        let mut left = vec![0.0f32; 1024];
        let mut right = vec![0.0f32; 1024];
        // First attack rings, then the same string is plucked again while the
        // first wave is still alive. The first note's release lands AFTER the
        // second note-on (the ordering jitter that used to drop notes).
        assert!(engine.midi_with_id(0, 0x90, 64, 100, 101));
        for _ in 0..8 { left.fill(0.0); right.fill(0.0); engine.render(&mut left, &mut right); }
        assert!(engine.midi_with_id(0, 0x90, 64, 100, 102));
        assert!(engine.midi_with_id(0, 0x80, 64, 0, 101), "stale release is consumed silently");
        // Let the old voice's 8 ms fade finish. Only attack 102 may remain.
        for _ in 0..8 { left.fill(0.0); right.fill(0.0); engine.render(&mut left, &mut right); }
        let alive: Vec<u64> = engine.voices.iter().filter(|v| !v.voice.is_finished()).map(|v| v.id).collect();
        assert_eq!(alive, vec![102], "the stale release must not end the new attack (alive ids {alive:?})");
        // Render a further 150 ms after the stale release: the new note must
        // still be sounding at normal level, not just present as a dead object.
        let mut energy = 0.0f64;
        let mut frames = 0usize;
        for _ in 0..14 {
            left.fill(0.0);
            right.fill(0.0);
            engine.render(&mut left, &mut right);
            for x in left.iter().chain(right.iter()) { energy += f64::from(*x) * f64::from(*x); }
            frames += 2 * left.len();
        }
        let rms = (energy / frames as f64).sqrt();
        assert!(rms > 0.005, "new repeated attack should stay audible after the stale off, rms={rms:.5}");
        // Its own release still works and fades the voice out.
        assert!(engine.midi_with_id(0, 0x80, 64, 0, 102));
        for _ in 0..16 { left.fill(0.0); right.fill(0.0); engine.render(&mut left, &mut right); }
        assert_eq!(engine.active_voices(), 0, "the matching release ends the new voice");
    }

    /// Exact-boundary consecutive notes: off(A) then on(B) on the same frame.
    /// The successor must survive, and its own off must end it.
    #[test]
    fn touching_repeated_notes_each_get_an_audible_life() {
        let Some(_bank) = real_bank("Strat-Guitar") else { return; };
        let requests = vec![RseTrackRequest {
            channel: 0,
            bank: "Strat-Guitar".into(),
            pickup: Some("bridge".into()),
            pitches: vec![64],
        }];
        let mut engine = RseEngine::load(&requests, 48_000, &default_soundbank_dir());
        let render_ms = |engine: &mut RseEngine, ms: usize| -> (usize, f32, f64) {
            let n = 48 * ms;
            let mut l = vec![0.0f32; n];
            let mut r = vec![0.0f32; n];
            engine.render(&mut l, &mut r);
            let peak = l.iter().chain(r.iter()).fold(0.0f32, |a, x| a.max(x.abs()));
            let energy: f64 = l.iter().chain(r.iter()).map(|x| f64::from(*x) * f64::from(*x)).sum();
            (engine.active_voices(), peak, (energy / (2 * n) as f64).sqrt())
        };
        // Note A: 180 ms, then note B starts on the exact release frame.
        assert!(engine.midi_with_id(0, 0x90, 64, 100, 201));
        let (_, peak_a, rms_a) = render_ms(&mut engine, 180);
        assert!(engine.midi_with_id(0, 0x80, 64, 0, 201));
        assert!(engine.midi_with_id(0, 0x90, 64, 100, 202));
        let (alive, peak_b, rms_b) = render_ms(&mut engine, 140);
        assert_eq!(alive, 1, "only the second note should be sounding");
        assert!(peak_a > 0.02 && peak_b > 0.02, "both attacks must be audible: A {peak_a} B {peak_b}");
        assert!(rms_a > 0.004 && rms_b > 0.004, "both notes must have real energy: A {rms_a:.4} B {rms_b:.4}");
        // A third identical note and its own release.
        assert!(engine.midi_with_id(0, 0x80, 64, 0, 202));
        assert!(engine.midi_with_id(0, 0x90, 64, 100, 203));
        let (alive, peak_c, rms_c) = render_ms(&mut engine, 140);
        assert_eq!(alive, 1);
        assert!(peak_c > 0.02 && rms_c > 0.004, "third attack audible: peak {peak_c} rms {rms_c:.4}");
        assert!(engine.midi_with_id(0, 0x80, 64, 0, 203));
        let (alive, _, _) = render_ms(&mut engine, 30);
        assert_eq!(alive, 0, "final release fades the last voice");
    }
}
