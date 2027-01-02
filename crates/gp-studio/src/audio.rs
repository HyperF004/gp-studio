//! Native multi-timbral MIDI output for GP Studio.
//!
//! A single pure-Rust RustySynth engine is fed the embedded GeneralUser GS
//! SoundFont and scheduled MIDI messages (note on/off, program change, channel
//! volume and pan). cpal pulls PCM directly from that engine. This replaces the
//! old single-voice additive synth and gives every GP track its own program,
//! volume and pan.

mod realtime;
use realtime::Realtime;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, Stream, StreamConfig};
use gp_sound::{
    AudioBuffer, MidiEvent, MidiMessage, PrepareConfig, ProcessContext, SoundSource,
};

use crate::linein::{LineInDevice, LineInInput, LineInParams, LineInRuntimeInfo, LineInShared};
use crate::soundfont::SoundFontSource;
use crate::auto_mix::AutoMix;

/// Editor/monitor route reserved for the live-only board, outside all score indices.
pub const LIVE_BOARD: usize = usize::MAX;

pub(crate) struct BoardPreview {
    pub lane: usize,
    pub pedals: Vec<(String, bool)>,
    pub cabinet: crate::cabinet::Settings,
}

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
    /// Facet lane (track index) this event belongs to, or `LANE_NONE` for
    /// ordinary SoundFont-routed events. Electric-guitar tracks each own a
    /// lane with its own Facet instance + pedal chain.
    pub lane: u16,
}

/// Sentinel lane meaning "no Facet lane — route to the SoundFont".
pub const LANE_NONE: u16 = u16::MAX;

/// Anonymous ids (used by the convenience `.midi()` API) live far above the
/// monotonically increasing ids the transport assigns to score notes.
const ANON_ID_BASE: u64 = 1 << 63;

pub struct AudioEngine {
    pub(crate) meter_lanes: Vec<bool>,
    // Mirror source choices on the control thread. Painting the mixer must
    // never wait for a lane worker to finish rendering a pedal chain.
    sampled_lanes: Vec<bool>,
    live_board: Option<Arc<Mutex<crate::facet::LaneEngine>>>,
    state: Arc<Mutex<AudioState>>,
    /// cpal is the normal playback seat. It is temporarily released while an
    /// ASIO driver owns the full-duplex hardware clock, then rebuilt on stop.
    _stream: Mutex<Option<Stream>>,
    /// DSP state shared with the output callback (monitor mix, limiter, meters).
    linein: Arc<Mutex<LineInShared>>,
    rt: Arc<Realtime>,
    pub(crate) meters: Arc<[StereoPeak]>,
    /// Owns the optional cpal input stream. Never locked by audio callbacks.
    linein_input: Mutex<LineInInput>,
    /// Friendly name of the Windows default playback endpoint currently owned
    /// by the shared output stream. Shown next to LINE-IN so it is clear where
    /// monitored audio leaves the application when no ASIO driver is active.
    shared_output_name: Mutex<String>,
    /// Lock-free mirrors of the transport clock. The callback advances these
    /// while rendering; the UI reads the playhead from them every frame
    /// instead of locking `AudioState` (which it would otherwise contend
    /// with the callback on each repaint).
    clock_rendered: Arc<AtomicU64>,
    clock_epoch: Arc<AtomicU64>,
    clock_rate: u32,
    /// Live Facet parameters + per-track lanes shared with the callback.
    /// Cloned out of `AudioState` at startup so UI setters never take the
    /// AudioState lock.
    facet_params: Arc<Mutex<crate::facet::FacetParams>>,
    lanes: Arc<Mutex<Vec<Option<Arc<Mutex<crate::facet::LaneEngine>>>>>>,
    pedal_packs: Arc<Mutex<Vec<crate::pedalhost::PackDef>>>,
    pedal_sample_rate: u32,
    pub status: String,
    pub running: bool,
}

/// Non-negative IEEE floats have the same ordering as their unsigned bits.
/// Keep transients across callbacks until the display consumes them.
#[derive(Default)]
pub(crate) struct StereoPeak([std::sync::atomic::AtomicU32; 2]);

impl StereoPeak {
    fn publish(&self, left: &[f32], right: &[f32]) {
        for (dst, samples) in self.0.iter().zip([left, right]) {
            let peak = samples.iter().fold(0.0_f32, |p, s| p.max(s.abs()));
            if peak > 0.0 {
                dst.fetch_max(peak.to_bits(), Ordering::Relaxed);
            }
        }
    }

    pub fn take(&self) -> [f32; 2] {
        self.0.each_ref().map(|v| f32::from_bits(v.swap(0, Ordering::Relaxed)))
    }
}

#[test]
fn stereo_peak_retains_each_channel_until_consumed() {
    let meter = StereoPeak::default();
    meter.publish(&[-0.9, 0.3], &[0.1, 0.5]);
    meter.publish(&[0.2], &[-1.2]);
    assert_eq!(meter.take(), [0.9, 1.2]);
    assert_eq!(meter.take(), [0.0; 2]);
}

impl AudioEngine {
    pub fn new() -> Self {
        match start_output() {
            Ok((stream, state, linein, clock, facet_params, lanes, pedal_packs, pedal_rate)) => {
                let rt = state.lock().unwrap_or_else(|p| p.into_inner()).rt.clone();
                Self {
                state,
                _stream: Mutex::new(Some(stream)),
                linein,
                rt,
                meters: Arc::default(),
                meter_lanes: Vec::new(),
                sampled_lanes: Vec::new(),
                live_board: None,
                linein_input: Mutex::new(LineInInput::new()),
                shared_output_name: Mutex::new(default_shared_output_name()),
                clock_rendered: clock.rendered,
                clock_epoch: clock.epoch,
                clock_rate: clock.rate,
                facet_params,
                lanes,
                pedal_packs,
                pedal_sample_rate: pedal_rate,
                status: "GeneralUser GS".to_string(),
                running: true,
                }
            },
            Err(e) => {
                let state = Arc::new(Mutex::new(AudioState::empty()));
                let (linein, facet_params, lanes, pedal_packs) = match state.lock() {
                    Ok(guard) => (
                        Arc::clone(&guard.linein),
                        Arc::clone(&guard.facet_params),
                        Arc::clone(&guard.lanes),
                        Arc::clone(&guard.pedal_packs),
                    ),
                    Err(_) => (
                        Arc::new(Mutex::new(LineInShared::new(48_000))),
                        Arc::new(Mutex::new(crate::facet::FacetParams::default())),
                        Arc::new(Mutex::new(Vec::new())),
                        Arc::new(Mutex::new(Vec::new())),
                    ),
                };
                let rt = state.lock().unwrap_or_else(|p| p.into_inner()).rt.clone();
                Self {
                    state,
                    _stream: Mutex::new(None),
                    linein,
                    rt,
                    meters: Arc::default(),
                    meter_lanes: Vec::new(),
                sampled_lanes: Vec::new(),
                live_board: None,
                    linein_input: Mutex::new(LineInInput::new()),
                    shared_output_name: Mutex::new(default_shared_output_name()),
                    clock_rendered: Arc::new(AtomicU64::new(0)),
                    clock_epoch: Arc::new(AtomicU64::new(0)),
                    clock_rate: 48_000,
                    facet_params,
                    lanes,
                    pedal_packs,
                    pedal_sample_rate: 48_000,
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
    #[allow(dead_code)] // kept as the simple one-shot API; transport uses `midi_batch`
    pub fn midi(&self, channel: i32, command: i32, data1: i32, data2: i32) {
        self.with_state(|s| s.schedule_midi(0.0, channel, command, data1, data2));
    }

    pub fn audition(&self, mut events: Vec<MidiBatchEvent>) {
        self.with_state(|s| s.schedule_preview(&mut events));
    }

    /// Queue many MIDI events in one lock. The queue is sorted once, keeping the
    /// original order for events on the same frame (so an old note-off still
    /// precedes the next attack on the same pitch).
    pub fn midi_batch(&self, events: &[MidiBatchEvent]) {
        if events.is_empty() { return; }
        self.with_state(|s| s.schedule_batch(events));
    }

    pub fn set_master_volume(&self, volume: f32) {
        self.rt.volume.store(volume.clamp(0., 1.).to_bits(), Ordering::Relaxed);
    }

    /// Enable the real-time adaptive mix-bus processor.
    pub fn set_auto_mix(&self, enabled: bool) {
        self.rt.auto_mix.store(enabled, Ordering::Relaxed);
    }

    pub fn set_auto_mix_amount(&self, amount: f32) {
        self.rt.amount.store(amount.clamp(0., 1.).to_bits(), Ordering::Relaxed);
    }

    pub fn auto_mix_enabled(&self) -> bool {
        self.rt.auto_mix.load(Ordering::Relaxed)
    }

    /// Toggle the Facet physical-modeling engine. Off routes electric-guitar
    /// channels back to the SoundFont (applied on the next audio block).
    /// Writes go straight to the params the callback reads each block — no
    /// AudioState lock taken on the UI thread. Any toggle also resets the
    /// lanes: while off they stop receiving note-offs, so stale held-note
    /// counts or frozen voices must not leak into the next time they run.
    pub fn set_facet_enabled(&self, on: bool) {
        let changed = match self.facet_params.lock() {
            Ok(mut p) => {
                let prev = p.enabled;
                p.enabled = on;
                prev != on
            }
            Err(_) => false,
        };
        if changed {
            self.reset_lanes();
        }
    }

    /// Silence every lane (voices, held-note counts, release gate).
    fn reset_lanes(&self) {
        let lanes = self.lanes.lock().unwrap_or_else(|p| p.into_inner());
        for lane in lanes.iter().flatten() {
            if let Ok(mut engine) = lane.lock() {
                engine.reset();
            }
        }
    }

    pub fn facet_enabled(&self) -> bool {
        self.facet_params.lock().map(|p| p.enabled).unwrap_or(true)
    }

    /// Facet bus gain (linear) + release-gate length (ms).
    pub fn set_facet_params(&self, gain_linear: f32, release_ms: f32) {
        if let Ok(mut p) = self.facet_params.lock() {
            p.gain_linear = gain_linear;
            p.release_ms = release_ms.max(0.0);
        }
    }

    /// Live overtone-enrichment amount for guitar lanes, 0..=1 (0 = bypass).
    pub fn set_overtone_amount(&self, amount: f32) {
        if let Ok(mut p) = self.facet_params.lock() {
            p.overtone_amount = if amount.is_finite() { amount.clamp(0.0, 1.0) } else { 0.0 };
        }
    }

    /// Live pick-attack noise amount for guitar lanes, 0..=1 (0 = bypass).
    pub fn set_pick_noise_amount(&self, amount: f32) {
        if let Ok(mut p) = self.facet_params.lock() {
            p.pick_noise_amount = if amount.is_finite() { amount.clamp(0.0, 1.0) } else { 0.0 };
        }
    }

    /// Live steel-string high-partial enrichment for guitar lanes, 0..=1 (0 = bypass).
    pub fn set_steel_string_amount(&self, amount: f32) {
        if let Ok(mut p) = self.facet_params.lock() {
            p.steel_string_amount = if amount.is_finite() { amount.clamp(0.0, 1.0) } else { 0.0 };
        }
    }

    pub fn facet_params(&self) -> crate::facet::FacetParams {
        self.facet_params.lock().map(|p| *p).unwrap_or_default()
    }

    /// Build away from the render lock. Score changes must not tear down a live rig.
    pub fn ensure_live_board(&mut self, saved: Option<&crate::preferences::TrackPedals>) -> Result<(), String> {
        if self.live_board.is_some() { return Ok(()); }
        let source = crate::facet::FacetSource::new(self.pedal_sample_rate).map_err(|e| e.to_string())?;
        let board = Arc::new(Mutex::new(crate::facet::LaneEngine::new(source, crate::pedalhost::PedalChain::new())));
        let worker = LaneWorker::spawn(board.clone()).ok_or("无法启动 LINE-IN 处理线程")?;
        self.live_board = Some(board);
        if let Some(saved) = saved {
            if let Err(err) = self.install_preset(LIVE_BOARD, saved) {
                self.live_board = None;
                return Err(err);
            }
        }
        self.with_state(|state| state.live_worker = Some(worker));
        Ok(())
    }

    pub fn set_score_delay(&self, lane: usize, track: &gp_render::model::TrackModel,
                           timeline: &gp_render::timeline::Timeline, pos: f64, speed: f64) {
        if let Some(engine) = self.lane_arc(lane) {
            let plan = crate::score_delay::Delay::plan(track, timeline, pos, speed, self.pedal_sample_rate);
            engine.lock().unwrap_or_else(|p| p.into_inner()).score_delay = plan;
        }
    }

    fn lane_arc(&self, lane: usize) -> Option<Arc<Mutex<crate::facet::LaneEngine>>> {
        if lane == LIVE_BOARD { return self.live_board.clone(); }
        self.lanes.lock().ok().and_then(|v| v.get(lane).and_then(|slot| slot.clone()))
    }

    /// Read once per route/edit. Meter refreshes never need to lock the DSP.
    pub fn board_preview(&self, lane: usize) -> Option<BoardPreview> {
        let arc = self.lane_arc(lane)?;
        let engine = arc.try_lock().ok()?;
        let mut pedals: Vec<_> = engine.pedals().units().iter()
            .map(|unit| (unit.name().to_owned(), unit.is_enabled())).collect();
        let cabinet = engine.cabinet.settings.clone();
        drop(engine);
        if let Ok(packs) = self.pedal_packs.lock() {
            for (name, _) in &mut pedals {
                if let Some(pack) = packs.iter().find(|p| p.stem == *name) {
                    name.clone_from(&pack.display_name);
                }
            }
        }
        Some(BoardPreview { lane, pedals, cabinet })
    }

    /// Cabinet state for the editor UI.
    pub fn cabinet_settings(&self, lane: usize) -> Option<crate::cabinet::Settings> {
        Some(self.lane_arc(lane)?.lock().ok()?.cabinet.settings.clone())
    }

    pub fn set_cabinet(&self, lane: usize, settings: crate::cabinet::Settings) -> Result<(), String> {
        let arc = self.lane_arc(lane).ok_or("当前音轨没有 Facet 音源")?;
        let mut engine = arc.lock().unwrap_or_else(|p| p.into_inner());
        let old = &engine.cabinet.settings;
        if old.path == settings.path && old.preset == settings.preset {
            if old.enabled != settings.enabled { engine.cabinet.reset(); }
            engine.cabinet.settings = settings;
        } else {
            drop(engine);
            let new = crate::cabinet::Cabinet::new(self.pedal_sample_rate, settings)?;
            let mut engine = arc.lock().unwrap_or_else(|p| p.into_inner());
            let old = std::mem::replace(&mut engine.cabinet, new);
            drop(engine);
            drop(old);
        }
        Ok(())
    }

    pub fn pedal_snapshot(&self, lane: usize) -> Vec<crate::pedalhost::PedalUiState> {
        let Some(arc) = self.lane_arc(lane) else { return Vec::new() };
        let out = match arc.lock() {
            Ok(engine) => engine.pedals().ui_snapshot(),
            Err(poisoned) => poisoned.into_inner().pedals().ui_snapshot(),
        };
        out
    }

    /// Apply one pedal control change from the editor UI (lane + unit +
    /// control indices). Audible on the next audio block that takes the lock.
    pub fn pedal_set_control(&self, lane: usize, unit: usize, control: usize, value: f32) {
        if let Some(arc) = self.lane_arc(lane) {
            if let Ok(mut engine) = arc.lock() {
                if let Some(u) = engine.pedals_mut().unit_mut(unit) {
                    u.set_control_at(control, value);
                }
            }
        }
    }

    pub fn pedal_set_enabled(&self, lane: usize, unit: usize, on: bool) {
        if let Some(arc) = self.lane_arc(lane) {
            if let Ok(mut engine) = arc.lock() {
                if let Some(u) = engine.pedals_mut().unit_mut(unit) {
                    u.set_enabled(on);
                }
            }
        }
    }

    /// Apply persisted pedal state (enabled + knob values) to one lane.
    pub fn apply_pedal_settings(
        &self,
        lane: usize,
        settings: &std::collections::BTreeMap<String, crate::preferences::PedalSettings>,
    ) {
        if let Some(arc) = self.lane_arc(lane) {
            if let Ok(mut engine) = arc.lock() {
                engine.pedals_mut().apply_settings(settings);
            }
        }
    }

    /// All discoverable packs (editor library), cloned for the UI.
    pub fn pedal_packs(&self) -> Vec<crate::pedalhost::PackDef> {
        self.pedal_packs.lock().map(|p| p.clone()).unwrap_or_default()
    }

    /// DLL stems currently in one lane's chain, in signal order.
    pub fn pedal_chain_stems(&self, lane: usize) -> Vec<String> {
        let Some(arc) = self.lane_arc(lane) else { return Vec::new() };
        let out = match arc.lock() {
            Ok(engine) => engine.pedals().stems(),
            Err(poisoned) => poisoned.into_inner().pedals().stems(),
        };
        out
    }

    /// Load a pack by DLL stem and append it to a lane's chain. Returns an
    /// error string for the UI when the lane/stem is unknown or the DLL
    /// fails to load.
    pub fn pedal_add(&self, lane: usize, stem: &str) -> Result<usize, String> {
        let Some(arc) = self.lane_arc(lane) else {
            return Err(format!("没有第 {lane} 条 Facet 轨道（拟真音源不可用？）"));
        };
        let (dll, defaults) = {
            let packs = self.pedal_packs.lock().map_err(|_| "pedal library lock poisoned".to_string())?;
            let def = packs.iter().find(|p| p.stem == stem)
                .ok_or_else(|| format!("找不到效果器 {stem}（无原生 DLL）"))?;
            let dll = def.dll.clone().ok_or_else(|| format!("找不到效果器 {stem}（无原生 DLL）"))?;
            (dll, def.controls.iter().map(|c| c.default_norm).collect::<Vec<f32>>())
        };
        let unit = crate::pedalhost::PedalUnit::load(&dll, self.pedal_sample_rate, 16_384, &defaults)
            .map_err(|e| format!("加载 {stem} 失败：{e}"))?;
        let mut engine = arc.lock().map_err(|_| "lane lock poisoned".to_string())?;
        engine.pedals_mut().push_unit(unit);
        Ok(engine.pedals().len() - 1)
    }

    pub fn pedal_remove(&self, lane: usize, index: usize) {
        if let Some(arc) = self.lane_arc(lane) {
            if let Ok(mut engine) = arc.lock() {
                engine.pedals_mut().remove_unit(index);
            }
        }
    }

    pub fn pedal_move(&self, lane: usize, index: usize, to: usize) -> bool {
        let Some(arc) = self.lane_arc(lane) else { return false };
        let mut engine = arc.lock().unwrap_or_else(|p| p.into_inner());
        engine.pedals_mut().move_unit(index, to)
    }

    /// Rebuild one lane's whole chain in `order` (DLL stems). Used at
    /// startup / score open to apply the persisted per-track order.
    pub fn pedal_rebuild(
        &self,
        lane: usize,
        order: &[String],
        settings: &std::collections::BTreeMap<String, crate::preferences::PedalSettings>,
    ) {
        let Some(arc) = self.lane_arc(lane) else { return };
        let packs = self.pedal_packs.lock().map(|p| p.clone()).unwrap_or_default();
        let mut dlls = Vec::new();
        for stem in order {
            if let Some(def) = packs.iter().find(|p| &p.stem == stem) {
                if let Some(dll) = &def.dll {
                    dlls.push(dll.clone());
                }
            }
        }
        let mut chain = crate::pedalhost::PedalChain::from_dlls(&dlls, self.pedal_sample_rate, 16_384);
        chain.apply_pack_defaults(&packs);
        chain.apply_settings(settings);
        {
            let mut engine = arc.lock().unwrap_or_else(|p| p.into_inner());
            *engine.pedals_mut() = chain;
        }
    }

    /// Persisted pedal state for every loaded unit in one lane.
    pub fn uses_geoff(&self, lane: usize) -> bool {
        self.sampled_lanes.get(lane).copied().unwrap_or(false)
    }

    pub fn set_geoff(&mut self, lane: usize, on: bool) {
        if let Some(a) = self.lane_arc(lane) {
            if on { crate::geoff::prepare(); }
            let mut engine = a.lock().unwrap_or_else(|e| e.into_inner());
            engine.reset();
            engine.geoff = on.then(Default::default);
            self.sampled_lanes[lane] = on;
        }
    }

    pub fn install_preset(&mut self, lane: usize, board: &crate::preferences::TrackPedals) -> Result<(), String> {
        let arc = self.lane_arc(lane).ok_or("请选择电吉他音轨")?;
        let packs = self.pedal_packs();
        let mut chain = crate::pedalhost::PedalChain::new();
        for (stem, slot) in board.order.iter().zip(&board.slots) {
            let dll = packs.iter().find(|p| &p.stem == stem).and_then(|p| p.dll.as_ref())
                .ok_or_else(|| format!("本机缺少效果器 {stem}"))?;
            let mut unit = crate::pedalhost::PedalUnit::load(dll, self.pedal_sample_rate, 16_384, &slot.controls)
                .map_err(|e| format!("无法加载 {stem}：{e}"))?;
            if unit.controls().len() != slot.controls.len() {
                return Err(format!("{stem} 的旋钮数量与预设不一致"));
            }
            unit.set_enabled(slot.enabled);
            chain.push_unit(unit);
        }
        let mut cabinet = crate::cabinet::Cabinet::new(self.pedal_sample_rate, board.cabinet.clone())?;
        if board.geoff { crate::geoff::prepare(); }
        let mut engine = arc.lock().map_err(|_| "无法访问音轨")?;
        if engine.geoff.is_some() != board.geoff {
            engine.reset();
            engine.geoff = board.geoff.then(Default::default);
        }
        std::mem::swap(engine.pedals_mut(), &mut chain);
        std::mem::swap(&mut engine.cabinet, &mut cabinet);
        drop(engine);
        if lane != LIVE_BOARD { self.sampled_lanes[lane] = board.geoff; }
        Ok(())
    }

    pub fn pedal_slots(&self, lane: usize) -> Vec<crate::preferences::PedalSettings> {
        self.lane_arc(lane).map(|arc| {
            arc.lock().unwrap_or_else(|e| e.into_inner()).pedals().snapshot().into_iter()
                .map(|(_, enabled, controls)| crate::preferences::PedalSettings { enabled, controls }).collect()
        }).unwrap_or_default()
    }

    pub fn pedal_settings_snapshot(
        &self,
        lane: usize,
    ) -> std::collections::BTreeMap<String, crate::preferences::PedalSettings> {
        let mut out = std::collections::BTreeMap::new();
        if let Some(arc) = self.lane_arc(lane) {
            if let Ok(engine) = arc.lock() {
                for (name, enabled, controls) in engine.pedals().snapshot() {
                    out.insert(name, crate::preferences::PedalSettings { enabled, controls });
                }
            }
        }
        out
    }

    pub fn load_score_lanes(&mut self, slots: &[bool], saved: Option<&crate::preferences::ScorePedals>) {
        if saved.is_some_and(|boards| boards.values().any(|b| b.geoff)) { crate::geoff::prepare(); }
        // Track stems followed by the shared SoundFont bus and master.
        self.meters = (0..slots.len()+2).map(|_| StereoPeak::default()).collect();
        self.with_state(|s| {
            s.meters = Arc::clone(&self.meters);
            s.load_score_lanes(slots, saved);
        });
        self.sampled_lanes = (0..slots.len()).map(|i| {
            saved.and_then(|boards| boards.get(&i)).is_some_and(|board| board.geoff)
        }).collect();
        self.meter_lanes = (0..slots.len()).map(|i| self.lane_exists(i)).collect();
    }

    // Adding/undoing a track must not rebuild the other tracks' live pedal chains.
    pub fn resize_score_lanes(&mut self, slots: &[bool]) {
        let n = slots.len();
        self.meters = (0..n+2).map(|_| StereoPeak::default()).collect();
        self.with_state(|s| {
            s.clear();
            s.meters = Arc::clone(&self.meters);
            s.lane_workers.truncate(n);
            s.lanes.lock().unwrap_or_else(|p|p.into_inner()).truncate(n);
            s.ensure_lanes(slots, &|_| None);
        });
        self.sampled_lanes.resize(n, false);
        self.meter_lanes = (0..n).map(|i| self.lane_exists(i)).collect();
        if self.linein_params().effect_track.is_some_and(|i|i != LIVE_BOARD && i >= n) {
            self.linein_set_effect_track(None);
        }
    }

    /// Number of lane slots (one per track; empty slots for non-guitar tracks).
    pub fn lane_count(&self) -> usize {
        self.lanes.lock().map(|v| v.len()).unwrap_or(0)
    }

    /// Whether track index `lane` currently owns a built Facet lane.
    pub fn lane_exists(&self, lane: usize) -> bool {
        self.lane_arc(lane).is_some()
    }

    pub fn set_click_grid(&self, beats: Vec<(f64, &'static str)>) {
        let grid = beats.into_iter().map(|(t, kind)| {
            (t, match kind { "accent" => 0, "beat" => 1, _ => 2 })
        }).collect();
        self.with_state(|s| s.clicks.grid = grid);
    }

    pub fn set_click_end(&self, end: f64) {
        self.with_state(|s| {
            if let Some((_, _, stop)) = &mut s.clicks.transport { *stop = end; }
        });
    }

    pub fn set_click_level(&self, enabled: bool, volume: f32) {
        self.with_state(|s| {
            if enabled && !s.clicks.enabled {
                s.clicks.enabled_at = s.rendered_frames - s.epoch_frame;
            }
            s.clicks.enabled = enabled;
            s.clicks.volume = volume.clamp(0., 1.);
        });
    }

    pub fn restart_transport(&self, running: Option<(f64, f64, f64)>, enabled: bool, volume: f32) {
        self.with_state(|s| {
            s.clear();
            s.clicks.transport = running;
            s.clicks.enabled = enabled;
            s.clicks.volume = volume.clamp(0., 1.);
        });
    }

    /// Seconds elapsed on the audio clock since the last transport reset. The UI
    /// advances its playhead from this clock so note scheduling and the audio
    /// callback share one timebase (wall-clock jitter cannot move notes against
    /// each other).
    /// Lock-free: the callback publishes both counters atomically, so the UI
    /// can poll the playhead every frame without contending with rendering.
    /// Epoch is read first, rendered second (worst case the rendered read
    /// belongs to the previous epoch and the difference saturates to zero —
    /// a one-frame glitch at worst, never a lock wait).
    pub fn transport_secs(&self) -> f64 {
        let epoch = self.clock_epoch.load(Ordering::Relaxed);
        let rendered = self.clock_rendered.load(Ordering::Relaxed);
        rendered.saturating_sub(epoch) as f64 / self.clock_rate.max(1) as f64
    }

    // ------------------------------------------------------------- LINE-IN

    pub fn record_line_in(&self, recorder: &mut crate::recording::Recorder, path: std::path::PathBuf) -> std::io::Result<()> {
        if !self.linein_is_running() || self.linein_error().is_some() {
            return Err(std::io::Error::other("请先启用正常工作的输入设备"));
        }
        recorder.start(Arc::clone(&self.linein), path)
    }

    fn with_linein(&self, f: impl FnOnce(&mut LineInShared)) {
        if let Ok(mut shared) = self.linein.lock() {
            f(&mut shared);
        }
    }

    /// Input device names from the default host. The list is cached and
    /// enumerated on first use; call `linein_refresh` to rescan. Cheap to
    /// call every frame: an `Arc` snapshot, not a deep clone.
    pub fn linein_devices(&self) -> Arc<[String]> {
        match self.linein_input.lock() {
            Ok(mut input) => input.devices(),
            Err(_) => Arc::from(Vec::new().as_slice()),
        }
    }

    /// Preferred input index. None requires explicit driver selection.
    pub fn linein_default_device(&self) -> Option<usize> {
        self.linein_input.lock().ok().and_then(|input| input.default_device())
    }

    /// Re-enumerate input devices and return the refreshed names.
    pub fn linein_refresh(&self) -> Arc<[String]> {
        match self.linein_input.lock() {
            Ok(mut input) => input.refresh_devices(),
            Err(_) => Arc::from(Vec::new().as_slice()),
        }
    }

    /// Open and start the capture stream for the selected input device.
    /// Accepts a device index, a device name or `LineInDevice::Default`.
    /// Missing devices or missing default configs are returned as errors.
    pub fn linein_start(&self, device: impl Into<LineInDevice>) -> Result<(), String> {
        self.linein_start_inner(device.into(), true)
    }

    fn linein_start_inner(&self, selector: LineInDevice, allow_fallback: bool) -> Result<(), String> {
        let mut input = self
            .linein_input
            .lock()
            .map_err(|_| "LINE-IN 输入管理锁不可用".to_string())?;
        let uses_asio = input.selector_uses_asio(&selector);
        if uses_asio {
            // Native ASIO owns the interface clock (and usually its output
            // endpoints exclusively). Release the shared WASAPI seat first so
            // it cannot be invalidated underneath us. The ASIO callback then
            // pulls complete mixes from AudioState and fills its own outputs.
            if let Ok(mut slot) = self._stream.lock() {
                if let Some(old) = slot.take() {
                    let _ = old.pause();
                    drop(old);
                }
            }
        }
        #[cfg(windows)]
        let renderer: crate::asio_input::AsioRenderer = {
            let state = Arc::clone(&self.state);
            let rt = self.rt.clone();
            let rate = self.clock_rate;
            Arc::new(move |out: &mut [f32]| realtime::render(&state, &rt, out, 2, rate))
        };
        #[cfg(windows)]
        let result = input.start(&self.linein, selector.clone(), Some(Arc::clone(&renderer)));
        #[cfg(not(windows))]
        let result = input.start(&self.linein, selector.clone());
        // The Donner LiveJack does not accept a second shared-mode audio
        // client: while our playback owns the speaker endpoint, opening its
        // Line endpoint fails with WASAPI ERROR_BUSY. Its ASIO driver is full
        // duplex for the same hardware. On that exact failure hand playback
        // over to the native driver and retry once; any other input error is
        // returned unchanged.
        #[cfg(windows)]
        let fallback = if allow_fallback
            && !uses_asio
            && result.as_ref().err().is_some_and(|error| shared_input_is_busy(error))
        {
            input.full_duplex_fallback(&selector)
        } else {
            None
        };
        #[cfg(not(windows))]
        let fallback: Option<LineInDevice> = None;
        if let Some(alternative) = fallback {
            let original = result.err().unwrap_or_default();
            drop(input);
            return self.linein_start_inner(alternative, false).map_err(|native_error| {
                format!("共享输入被占用（{original}）；原生 ASIO 全双工重试失败：{native_error}")
            });
        }
        // Shared capture still uses cpal playback. A failed ASIO start also
        // needs its playback seat back; successful ASIO keeps rendering it.
        if !uses_asio || result.is_err() {
            drop(input);
            self.restore_shared_output();
        }
        result
    }

    /// Re-open the normal shared playback stream if ASIO handed it back.
    fn restore_shared_output(&self) {
        let Ok(mut slot) = self._stream.lock() else { return };
        if slot.is_some() {
            return;
        }
        match open_output_stream(Arc::clone(&self.state)) {
            Ok(stream) => {
                *slot = Some(stream);
                if let Ok(mut name) = self.shared_output_name.lock() {
                    *name = default_shared_output_name();
                }
            }
            Err(error) => eprintln!("audio output restore failed: {error}"),
        }
    }

    /// Stop and drop the capture stream. Safe to call when not running.
    pub fn linein_stop(&self) {
        #[cfg(windows)]
        let was_asio = self
            .linein_input
            .lock()
            .ok()
            .and_then(|input| input.runtime_info())
            .is_some_and(|info| info.is_asio);
        #[cfg(not(windows))]
        let was_asio = false;
        if let Ok(mut input) = self.linein_input.lock() {
            input.stop(&self.linein);
        }
        if was_asio {
            self.restore_shared_output();
        }
    }

    /// Whether a capture stream is currently owned by the engine.
    pub fn linein_is_running(&self) -> bool {
        self.linein_input.lock().map(|input| input.is_running()).unwrap_or(false)
    }

    /// Transport details for the running input (ASIO buffer/latency or shared endpoint).
    pub fn linein_runtime_info(&self) -> Option<LineInRuntimeInfo> {
        self.linein_input.lock().ok().and_then(|input| input.runtime_info())
    }

    /// Where the score and monitored input are currently being played. ASIO is
    /// full duplex through its own output pair; every other mode goes through
    /// the Windows default playback endpoint held by the CPAL output stream.
    pub fn linein_playback_target(&self) -> String {
        if let Some(info) = self.linein_runtime_info() {
            if info.is_asio {
                return format!("{} · ASIO 输出 1/2", info.driver.as_deref().unwrap_or("ASIO"));
            }
        }
        self.shared_output_name
            .lock()
            .map(|name| name.clone())
            .unwrap_or_else(|_| "Windows 默认播放设备".to_string())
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

    /// Send monitored input through a loaded track's effects/cabinet/fader.
    /// `None` restores the direct-to-master monitor.
    pub fn linein_set_effect_track(&self, lane: Option<usize>) {
        self.with_linein(|shared| shared.set_effect_track(lane));
    }

    /// Poll (input_level, output_level) envelope values for the UI meters.
    pub fn linein_levels(&self) -> (f32, f32) {
        self.linein
            .lock()
            .map(|shared| (shared.input_level(), shared.output_level()))
            .unwrap_or((0.0, 0.0))
    }
}

/// Lock-free transport-clock mirrors shared between the callback and the UI.
pub struct TransportClock {
    pub rendered: Arc<AtomicU64>,
    pub epoch: Arc<AtomicU64>,
    pub rate: u32,
}

/// The instruments, sampled banks, physical model and pedal chains target a
/// 48 kHz audio path. Some Windows endpoints advertise 96/192 kHz as their
/// shared-mode mix format; running the whole guitar rig at that rate burns four
/// times the CPU per second of sound and misses the real-time deadline once
/// Facet + pedals are enabled. Prefer 48 kHz (then 44.1 kHz) and let WASAPI's
/// shared-mode converter feed the endpoint's native mix rate.
fn default_shared_output_name() -> String {
    cpal::default_host()
        .default_output_device()
        .and_then(|device| device.description().ok())
        .map(|description| description.name().to_string())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "Windows 默认播放设备".to_string())
}

/// WASAPI reports `AUDCLNT_E_DEVICE_IN_USE` as HRESULT 0x800700AA (ERROR_BUSY)
/// wrapped in cpal's display text. Match the stable code rather than localised
/// wording so the native full-duplex fallback also works on other locales.
fn shared_input_is_busy(error: &str) -> bool {
    error.contains("-2147024726")
        || error.to_ascii_lowercase().contains("0x800700aa")
        || error.contains("请求的资源在使用中")
        || error.to_ascii_lowercase().contains("resource is in use")
}

fn preferred_output_config(device: &cpal::Device, default: cpal::SupportedStreamConfig) -> cpal::SupportedStreamConfig {
    const PREFERRED: u32 = 48_000;
    const FALLBACK: u32 = 44_100;
    if default.sample_rate() == PREFERRED {
        return default;
    }
    let Ok(ranges) = device.supported_output_configs() else {
        return default;
    };
    let mut fallback: Option<cpal::SupportedStreamConfig> = None;
    let mut any_format: Option<cpal::SupportedStreamConfig> = None;
    for range in ranges {
        if range.channels() != default.channels() {
            continue;
        }
        let Some(candidate) = range.try_with_standard_sample_rate() else {
            continue;
        };
        let same_format = candidate.sample_format() == default.sample_format();
        let rate = candidate.sample_rate();
        if same_format && rate == PREFERRED {
            return candidate;
        }
        if same_format && rate == FALLBACK && fallback.is_none() {
            fallback = Some(candidate);
        } else if rate == PREFERRED && any_format.is_none() {
            any_format = Some(candidate);
        }
    }
    fallback.or(any_format).unwrap_or(default)
}

/// Open the normal Windows shared playback stream for an already-created engine.
/// Used both at startup and when stopping an ASIO full-duplex session hands
/// playback back to cpal.
fn open_output_stream(state: Arc<Mutex<AudioState>>) -> Result<Stream, String> {
    let host = cpal::default_host();
    let device = host.default_output_device().ok_or("没有默认输出设备")?;
    let default = device.default_output_config().map_err(|e| e.to_string())?;
    let supported = preferred_output_config(&device, default);
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let expected_rate = state.lock().map(|s| s.sample_rate).unwrap_or(config.sample_rate);
    if config.sample_rate != expected_rate {
        return Err(format!(
            "系统输出采样率已变为 {} Hz，当前工程为 {} Hz；请重新打开应用",
            config.sample_rate, expected_rate
        ));
    }
    let stream = match sample_format {
        SampleFormat::F32 => build::<f32>(&device, &config, Arc::clone(&state)),
        SampleFormat::I16 => build::<i16>(&device, &config, Arc::clone(&state)),
        SampleFormat::U16 => build::<u16>(&device, &config, Arc::clone(&state)),
        SampleFormat::I32 => build::<i32>(&device, &config, Arc::clone(&state)),
        other => return Err(format!("未支持的输出样本格式 {other:?}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

fn start_output() -> Result<(Stream, Arc<Mutex<AudioState>>, Arc<Mutex<LineInShared>>, TransportClock, Arc<Mutex<crate::facet::FacetParams>>, Arc<Mutex<Vec<Option<Arc<Mutex<crate::facet::LaneEngine>>>>>>, Arc<Mutex<Vec<crate::pedalhost::PackDef>>>, u32), String> {
    let host = cpal::default_host();
    let device = host.default_output_device().ok_or("没有默认输出设备")?;
    let default = device.default_output_config().map_err(|e| e.to_string())?;
    let supported = preferred_output_config(&device, default);
    let config: StreamConfig = supported.into();
    let sample_rate = config.sample_rate;
    let state = Arc::new(Mutex::new(AudioState::new(sample_rate)?));
    let (linein, clock_rendered, clock_epoch, facet_params, lanes, pedal_packs, pedal_rate) = {
        let guard = state.lock().map_err(|_| "音频状态锁不可用".to_string())?;
        (
            Arc::clone(&guard.linein),
            Arc::clone(&guard.clock_rendered),
            Arc::clone(&guard.clock_epoch),
            Arc::clone(&guard.facet_params),
            Arc::clone(&guard.lanes),
            Arc::clone(&guard.pedal_packs),
            guard.pedal_sample_rate,
        )
    };
    let stream = open_output_stream(Arc::clone(&state))?;
    Ok((
        stream,
        state,
        linein,
        TransportClock { rendered: clock_rendered, epoch: clock_epoch, rate: sample_rate },
        facet_params,
        lanes,
        pedal_packs,
        pedal_rate,
    ))
}

fn build<T>(device: &cpal::Device, config: &StreamConfig, state: Arc<Mutex<AudioState>>) -> Result<Stream, String>
where
    T: SizedSample + FromSample<f32> + 'static,
{
    let channels = config.channels.max(1) as usize;
    let rate = config.sample_rate;
    let rt = state.lock().map_err(|_| "音频状态锁不可用")?.rt.clone();
    let stream = device
        .build_output_stream(
            config.clone(),
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                realtime::render(&state, &rt, data, channels, rate);
            },
            |err| eprintln!("audio stream error: {err}"),
            None,
        )
        .map_err(|e| e.to_string())?;
    Ok(stream)
}

/// Dedicated render thread for one Facet lane. The audio callback submits
/// each block to every active lane's worker and waits for the results
/// before mixing, so heavy pedal chains on several guitar tracks run
/// concurrently (wall time ≈ slowest lane) instead of serially (wall time =
/// sum of all lanes). The serial sum is what broke multi-guitar scores:
/// several WT-Duskboard circuit-model pedals each cost 0.5–2.7 ms per 10 ms
/// block, so three tracks could exceed the whole device deadline.
struct LaneWorker {
    shared: Arc<LaneWorkerShared>,
    handle: Option<std::thread::JoinHandle<()>>,
}

struct LaneWorkerShared {
    state: Mutex<LaneWorkerState>,
    cv: Condvar,
    /// Mirrors `LaneEngine::is_idle()` after the last job, so the callback
    /// can skip submitting blocks for a suspended lane entirely.
    idle: AtomicBool,
    /// True between `submit` and `mix_into` for the current block.
    pending: AtomicBool,
}

// Keep missed events ahead of the next block, including note-offs. Limit
// retained work during prolonged editor contention. Reset on overflow so
// discarding a release can never leave the lane holding a voice indefinitely.
struct LaneBatch {
    events: Vec<MidiEvent>,
    reset: bool,
}

impl Default for LaneBatch {
    fn default() -> Self {
        Self { events: Vec::with_capacity(256), reset: false }
    }
}

impl LaneBatch {
    fn clear(&mut self) {
        self.events.clear();
        self.reset = false;
    }

    fn defer(&mut self, stats: &realtime::Stats) {
        stats.lane_misses.fetch_add(1, Ordering::Relaxed);
        if self.events.len() > 4096 {
            self.events.clear();
            self.reset = true;
            stats.overflows.fetch_add(1, Ordering::Relaxed);
        }
        for event in &mut self.events {
            event.sample_offset = 0;
        }
    }
}

struct LaneWorkerState {
    consumed: bool,
    reset: bool,
    lane: Arc<Mutex<crate::facet::LaneEngine>>,
    seq: u64,
    done: bool,
    shutdown: bool,
    events: Vec<MidiEvent>,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
    frames: usize,
    /// Optional live LINE-IN insert for the target lane of this block.
    line: Vec<f32>,
    line_active: bool,
    params: crate::facet::FacetParams,
    gain: f32,
    context: ProcessContext,
}

fn lane_worker_main(shared: Arc<LaneWorkerShared>) {
    let mut seen = 0u64;
    let mut st = shared.state.lock().unwrap_or_else(|p| p.into_inner());
    loop {
        while st.seq == seen && !st.shutdown {
            st = shared.cv.wait(st).unwrap_or_else(|p| p.into_inner());
        }
        if st.shutdown {
            break;
        }
        seen = st.seq;
        let state: &mut LaneWorkerState = &mut st;
        let frames = state.frames;
        state.out_l.resize(frames, 0.0);
        state.out_r.resize(frames, 0.0);
        state.out_l[..frames].fill(0.0);
        state.out_r[..frames].fill(0.0);
        {
            let LaneWorkerState { lane, events, out_l, out_r, line, line_active, params, gain, context, .. } = state;
            let locked = lane.try_lock();
            if let Ok(mut engine) = locked {
                if state.reset { engine.reset(); }
                state.consumed = true;
                let live = line_active.then(|| &line[..line.len().min(frames)]);
                let _ = engine.render_with_line(
                    events,
                    &mut out_l[..frames],
                    &mut out_r[..frames],
                    live,
                    params,
                    *gain,
                    context,
                );
                shared.idle.store(engine.is_idle(), Ordering::Relaxed);
            }
        }
        st.done = true;
        shared.cv.notify_all();
    }
}

impl LaneWorker {
    fn spawn(lane: Arc<Mutex<crate::facet::LaneEngine>>) -> Option<Self> {
        let shared = Arc::new(LaneWorkerShared {
            state: Mutex::new(LaneWorkerState {
                lane,
                seq: 0,
                done: true,
                consumed: false,
                reset: false,
                shutdown: false,
                events: Vec::with_capacity(1024),
                out_l: Vec::new(),
                out_r: Vec::new(),
                frames: 0,
                line: Vec::new(),
                line_active: false,
                params: crate::facet::FacetParams::default(),
                gain: 1.0,
                context: ProcessContext { sample_rate: 48_000, transport_secs: 0.0, playing: true },
            }),
            cv: Condvar::new(),
            idle: AtomicBool::new(true),
            pending: AtomicBool::new(false),
        });
        let worker_shared = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("facet-lane".into())
            .spawn(move || lane_worker_main(worker_shared))
            .ok()?;
        Some(Self { shared, handle: Some(handle) })
    }

    fn is_idle(&self) -> bool {
        self.shared.idle.load(Ordering::Relaxed)
    }

    fn is_pending(&self) -> bool {
        self.shared.pending.load(Ordering::Relaxed)
    }

    /// Hand one block to this lane's render thread. The callback must pair
    /// this with `mix_into` before submitting the next block.
    #[allow(clippy::too_many_arguments)]
    fn submit(
        &self,
        batch: Option<&LaneBatch>,
        frames: usize,
        line_in: Option<&[f32]>,
        params: &crate::facet::FacetParams,
        gain: f32,
        context: &ProcessContext,
    ) {
        let sh = &self.shared;
        let mut st = sh.state.lock().unwrap_or_else(|p| p.into_inner());
        st.events.clear();
        st.consumed = false;
        st.reset = batch.is_some_and(|b| b.reset);
        if let Some(b) = batch {
            st.events.extend_from_slice(&b.events);
        }
        st.frames = frames;
        st.line.clear();
        if let Some(line) = line_in {
            st.line.extend_from_slice(&line[..frames.min(line.len())]);
        }
        st.line_active = line_in.is_some();
        st.params = *params;
        st.gain = gain;
        st.context = *context;
        st.done = false;
        st.seq = st.seq.wrapping_add(1);
        sh.pending.store(true, Ordering::Relaxed);
        sh.cv.notify_one();
    }

    /// Wait for the submitted block and add its stem into the mix buffers.
    fn mix_into(&self, out_l: &mut [f32], out_r: &mut [f32], meter: Option<&StereoPeak>) -> bool {
        let sh = &self.shared;
        let mut st = sh.state.lock().unwrap_or_else(|p| p.into_inner());
        while !st.done {
            st = sh.cv.wait(st).unwrap_or_else(|p| p.into_inner());
        }
        sh.pending.store(false, Ordering::Relaxed);
        if !st.consumed { return false; }
        let n = st.frames.min(out_l.len()).min(out_r.len()).min(st.out_l.len()).min(st.out_r.len());
        if let Some(meter) = meter {
            meter.publish(&st.out_l[..n], &st.out_r[..n]);
        }
        for i in 0..n {
            out_l[i] += st.out_l[i];
            out_r[i] += st.out_r[i];
        }
        true
    }
}

impl Drop for LaneWorker {
    fn drop(&mut self) {
        {
            let mut st = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            st.shutdown = true;
            self.shared.cv.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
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
    /// Facet lane (see `MidiBatchEvent::lane`).
    lane: u16,
}

struct AudioState {
    /// Pluggable instrument. GP Studio ships the open SoundFont source; a
    /// developer can provide any other implementation of `gp_sound::SoundSource`.
    source: Option<Box<dyn SoundSource>>,
    /// First processing error reported by a source, for diagnostics.
    source_error: Option<String>,
    queue: VecDeque<TimedMidi>,
    /// Reused block-event buffer for the source interface (no per-block alloc).
    event_scratch: Vec<MidiEvent>,
    sample_rate: u32,
    scratch_left: Vec<f32>,
    scratch_right: Vec<f32>,
    /// Full stereo output block for the current callback, before LINE-IN
    /// mixing/limiting and before conversion to the device sample type.
    out_left: Vec<f32>,
    limiter: MasterLimiter,
    auto_mix: AutoMix,
    rt: Arc<Realtime>,
    pub(crate) meters: Arc<[StereoPeak]>,
    out_right: Vec<f32>,
    /// LINE-IN DSP state. Lock order: AudioState (caller) then linein.
    linein: Arc<Mutex<LineInShared>>,
    clicks: ClickBus,
    /// Total frames rendered by the output callback since the engine started.
    rendered_frames: u64,
    /// `rendered_frames` at the last transport reset: timeline t = 0.
    epoch_frame: u64,
    /// Lock-free mirrors of the two counters above, published at the end of
    /// every callback block (rendered) and every epoch reset (epoch), so the
    /// UI reads the playhead without touching this mutex.
    clock_rendered: Arc<AtomicU64>,
    clock_epoch: Arc<AtomicU64>,
    /// Note-id pairing for the legacy `.midi()` entry point (no explicit id).
    anon_notes: HashMap<(i32, i32), VecDeque<u64>>,
    next_anon_id: u64,
    /// Live Facet parameters (enable/gain/release), shared with the audio
    /// callback through this Arc so UI setters never take the AudioState lock.
    facet_params: Arc<Mutex<crate::facet::FacetParams>>,
    cached_params: crate::facet::FacetParams,
    /// Per-track Facet lanes (one engine + pedal chain per electric-guitar
    /// track, indexed by track position — the same index the scheduler
    /// stamps as `lane`). Grown on demand when a score opens; a missing or
    /// failed lane falls back to the SoundFont for that track's events.
    /// The outer Vec is behind an Arc so the AudioEngine's pedal API can
    /// reach lanes without the AudioState lock.
    lanes: Arc<Mutex<Vec<Option<Arc<Mutex<crate::facet::LaneEngine>>>>>>,
    live_worker: Option<LaneWorker>,
    /// Routing snapshot, rebuilt by ensure_lanes off the audio thread.
    lane_cache: Vec<Option<Arc<Mutex<crate::facet::LaneEngine>>>>,
    /// Per-lane render threads, parallel with `lanes` (same track index).
    /// Created off the audio thread in `ensure_lanes`.
    lane_workers: Vec<Option<LaneWorker>>,
    /// Per-lane event buckets for the current chunk (no per-block alloc).
    lane_event_buckets: Vec<LaneBatch>,
    /// All discoverable packs from the last directory scan (editor library).
    pedal_packs: Arc<Mutex<Vec<crate::pedalhost::PackDef>>>,
    /// Output sample rate the pedal instances were created for (needed when
    /// the editor adds a unit later).
    pedal_sample_rate: u32,
    /// Per-block raw LINE-IN feed for the selected track's effects insert.
    linein_feed: Vec<f32>,
}

// Cache the existing bank's three percussion hits off the audio thread.
// Playback then has no shared MIDI owners or expiring note-off deadlines.
#[derive(Default)]
struct ClickBus {
    samples: [Vec<f32>; 3],
    grid: Vec<(f64, usize)>,
    transport: Option<(f64, f64, f64)>, // score origin, playback speed, exclusive end
    enabled: bool,
    enabled_at: u64,
    volume: f32,
}

impl ClickBus {
    fn prepare(source: &mut SoundFontSource, rate: u32) -> Result<Self, String> {
        let mut bus = Self::default();
        let frames = (rate as usize / 8).min(16384);
        let mut right = vec![0.; frames];
        let ctx = ProcessContext { sample_rate: rate, transport_secs: 0., playing: false };
        // Calibrate the quiet SF2 percussion once, before the click and master faders.
        // Keep the subdivision below the beat and leave room for the backing tracks.
        let hits = [(76, 118, 0.60_f32), (77, 94, 0.45), (37, 58, 0.30)];
        for (sample, (key, velocity, target_peak)) in bus.samples.iter_mut().zip(hits) {
            source.reset();
            sample.resize(frames, 0.);
            let events = [MidiEvent::new(0, MidiMessage::NoteOn {
                channel: 9, key, velocity, note_id: Some(1),
            })];
            source.process(&events, &mut AudioBuffer { left: sample, right: &mut right }, &ctx)
                .map_err(|e| e.to_string())?;
            let fade = (rate as usize / 100).max(1);
            for (i, (l, r)) in sample.iter_mut().zip(&right).enumerate() {
                *l = (*l + *r) * 0.5 * ((frames - i) as f32 / fade as f32).min(1.);
            }
            let peak = sample.iter().map(|v| v.abs()).fold(0.0_f32, f32::max);
            if peak > 1e-5 {
                let trim = target_peak / peak;
                for value in sample { *value *= trim; }
            }
        }
        source.reset();
        Ok(bus)
    }

    fn mix(&self, frame: u64, rate: u32, master: f32, left: &mut [f32], right: &mut [f32]) {
        let Some((origin, speed, end)) = self.transport else { return };
        if !self.enabled || self.volume <= 0. || master <= 0. { return; }
        let scale = rate as f64 / speed;
        let first = frame.saturating_sub(self.samples[0].len() as u64).max(self.enabled_at);
        let index = self.grid.partition_point(|&(t, _)| (t - origin) * scale < first as f64 - 0.5);
        for &(t, kind) in &self.grid[index..] {
            let onset = ((t - origin) * scale).round() as u64;
            if t >= end || onset >= frame + left.len() as u64 { break; }
            let offset = onset.saturating_sub(frame) as usize;
            let skip = frame.saturating_sub(onset) as usize;
            let gain = master * self.volume;
            for ((l, r), value) in left[offset..].iter_mut().zip(&mut right[offset..])
                .zip(self.samples[kind].iter().skip(skip)) {
                *l += gain * value;
                *r += gain * value;
            }
        }
    }
}

impl AudioState {
    fn empty() -> Self {
        Self {
            source: None,
            source_error: None,
            queue: VecDeque::new(),
            event_scratch: Vec::new(),
            sample_rate: 48_000,
            scratch_left: Vec::new(),
            scratch_right: Vec::new(),
            out_left: Vec::new(),
            limiter: MasterLimiter::new(48_000),
            auto_mix: AutoMix::new(48_000),
            rt: Arc::default(),
            meters: Arc::default(),
            out_right: Vec::new(),
            linein: Arc::new(Mutex::new(LineInShared::new(48_000))),
            clicks: ClickBus::default(),
            rendered_frames: 0,
            epoch_frame: 0,
            clock_rendered: Arc::new(AtomicU64::new(0)),
            clock_epoch: Arc::new(AtomicU64::new(0)),
            anon_notes: HashMap::new(),
            next_anon_id: ANON_ID_BASE,
            facet_params: Arc::new(Mutex::new(crate::facet::FacetParams::default())),
            cached_params: crate::facet::FacetParams::default(),
            lanes: Arc::new(Mutex::new(Vec::new())),
            live_worker: None,
            lane_cache: Vec::new(),
            lane_workers: Vec::new(),
            lane_event_buckets: Vec::new(),
            pedal_packs: Arc::new(Mutex::new(Vec::new())),
            pedal_sample_rate: 48_000,
            linein_feed: Vec::new(),
        }
    }

    fn new(sample_rate: u32) -> Result<Self, String> {
        const MAX_BLOCK: usize = 16_384;
        let mut soundfont = SoundFontSource::new(sample_rate).map_err(|e| format!("初始化 MIDI 音源失败：{e}"))?;
        soundfont
            .prepare(PrepareConfig { sample_rate, max_block_frames: MAX_BLOCK })
            .map_err(|e| format!("准备 MIDI 音源失败：{e}"))?;
        // Scan the pedal library once (editor + lane construction share it).
        // Lane engines themselves are built lazily per track
        // (`ensure_lanes`) when a score opens — a failed Facet construction
        // just leaves that lane absent and its events fall back to SF2.
        let (_, packs) = crate::pedalhost::load_chain(sample_rate, MAX_BLOCK as u32, None);
        let mut state = Self::empty();
        *state.pedal_packs.lock().unwrap_or_else(|p| p.into_inner()) = packs;
        state.pedal_sample_rate = sample_rate;
        state.clicks = ClickBus::prepare(&mut soundfont, sample_rate)?;
        state.source = Some(Box::new(soundfont));
        state.sample_rate = sample_rate;
        state.limiter = MasterLimiter::new(sample_rate);
        state.auto_mix = AutoMix::new(sample_rate);
        state.linein = Arc::new(Mutex::new(LineInShared::new(sample_rate)));
        // Pre-size the callback scratch buffers so the first blocks don't
        // allocate / page-fault on the real-time thread after `stream.play()`.
        state.event_scratch.reserve(256);
        state.scratch_left.reserve(MAX_BLOCK);
        state.scratch_right.reserve(MAX_BLOCK);
        state.out_left.reserve(MAX_BLOCK);
        state.out_right.reserve(MAX_BLOCK);
        state.linein_feed.reserve(MAX_BLOCK);
        // Warm the synth: first `process` lazily allocates voices (RustySynth
        // voice structs + owner map); do it here, off the RT thread.
        if let Some(source) = &mut state.source {
            let mut l = vec![0.0f32; 64];
            let mut r = vec![0.0f32; 64];
            let ctx = ProcessContext { sample_rate, transport_secs: 0.0, playing: false };
            let _ = source.process(
                &[],
                &mut AudioBuffer { left: &mut l, right: &mut r },
                &ctx,
            );
        }
        Ok(state)
    }

    fn load_score_lanes(&mut self, slots: &[bool], saved: Option<&crate::preferences::ScorePedals>) {
        self.clear();
        self.lane_workers.clear();
        self.lane_cache.clear();
        self.lane_event_buckets.clear();
        self.lanes.lock().unwrap_or_else(|p| p.into_inner()).clear();
        self.ensure_lanes(slots, &|idx| saved?.get(&idx).map(|b| b.order.clone()));
        if let Some(boards) = saved {
            for (&idx, board) in boards {
                if let Some(lane) = self.lane(idx) {
                    let mut engine = lane.lock().unwrap_or_else(|p| p.into_inner());
                    engine.pedals_mut().apply_settings(&board.settings);
                    engine.geoff = board.geoff.then(Default::default);
                    if engine.pedals().stems() == board.order {
                        for (i, slot) in board.slots.iter().enumerate() {
                            if let Some(unit) = engine.pedals_mut().unit_mut(i) {
                                unit.set_enabled(slot.enabled);
                                for (j, &v) in slot.controls.iter().enumerate() { unit.set_control_at(j, v); }
                            }
                        }
                    }
                    if board.cabinet != Default::default() {
                        match crate::cabinet::Cabinet::new(self.sample_rate, board.cabinet.clone()) {
                            Ok(cab) => engine.cabinet = cab,
                            Err(e) => eprintln!("IR: {e}, using default cabinet"),
                        }
                    }
                }
            }
        }
    }

    /// Grow the lane table to cover `slots.len()` track positions and build
    /// the lanes requested by `slots[i] == true` (electric-guitar tracks).
    /// Each new lane builds its own Facet engine + pedal chain from
    /// `chain_for(lane_index)` (DLL stems in signal order; `None` = factory
    /// default chain, `Some(vec![])` = user cleared the board → dry). A
    /// failed Facet construction leaves that slot empty; events for missing
    /// lanes fall back to the SoundFont. Called off the audio thread (score
    /// open / settings apply).
    fn ensure_lanes(&mut self, slots: &[bool], chain_for: &dyn Fn(usize) -> Option<Vec<String>>) {
        // Lock order: AudioState (held by caller) → lanes Vec → lane.
        let mut lanes = self.lanes.lock().unwrap_or_else(|p| p.into_inner());
        if lanes.len() < slots.len() {
            lanes.resize_with(slots.len(), || None);
        }
        if self.lane_workers.len() < lanes.len() {
            self.lane_workers.resize_with(lanes.len(), || None);
        }
        for idx in 0..slots.len() {
            if !slots[idx] || lanes[idx].is_some() {
                continue;
            }
            let facet = match crate::facet::FacetSource::new(self.sample_rate) {
                Ok(f) => f,
                Err(e) => {
                    eprintln!("[facet] lane {idx} unavailable: {e}");
                    continue;
                }
            };
            let packs = self.pedal_packs.lock().map(|p| p.clone()).unwrap_or_default();
            // No persisted chain for this lane yet: factory default chain.
            let stems: Vec<String> = match chain_for(idx) {
                Some(stems) => stems,
                None => crate::pedalhost::default_chain_stems(&packs),
            };
            let mut dlls = Vec::new();
            for stem in &stems {
                if let Some(def) = packs.iter().find(|p| &p.stem == stem) {
                    if let Some(dll) = &def.dll {
                        dlls.push(dll.clone());
                    }
                }
            }
            let mut chain = crate::pedalhost::PedalChain::from_dlls(&dlls, self.sample_rate, 16_384);
            // Seed knobs from pack.json defaults (not a flat 0.5): e.g.
            // Noise Gate starts at its declared threshold, reverbs at
            // their declared mix.
            chain.apply_pack_defaults(&packs);
            let arc = Arc::new(Mutex::new(crate::facet::LaneEngine::new(facet, chain)));
            if let Some(worker) = LaneWorker::spawn(Arc::clone(&arc)) {
                self.lane_workers[idx] = Some(worker);
            }
            lanes[idx] = Some(arc);
        }
        // Publish routing together with its workers, before the next callback.
        self.lane_cache.clone_from(&lanes);
        self.lane_event_buckets.resize_with(lanes.len(), LaneBatch::default);
    }

    fn lane(&self, index: usize) -> Option<Arc<Mutex<crate::facet::LaneEngine>>> {
        self.lanes
            .lock()
            .ok()
            .and_then(|v| v.get(index).and_then(|slot| slot.clone()))
    }

    fn lane_count(&self) -> usize {
        self.lanes.lock().map(|v| v.len()).unwrap_or(0)
    }

    /// Use the last complete parameter set while the editor is updating it.
    fn facet_params_now(&mut self) -> crate::facet::FacetParams {
        if let Ok(params) = self.facet_params.try_lock() {
            self.cached_params = *params;
        }
        self.cached_params
    }

    #[allow(dead_code)] // counterpart of `AudioEngine::midi`; exercised by tests
    fn schedule_midi(&mut self, delay_secs: f32, channel: i32, command: i32, data1: i32, data2: i32) {
        if self.source.is_none() {
            return;
        }
        let frames = (delay_secs.max(0.0) as f64 * self.sample_rate as f64).round() as u64;
        let event = self.assign_anon_id(TimedMidi {
            at_frame: self.rendered_frames.saturating_add(frames),
            channel,
            command,
            data1,
            data2,
            note_id: 0,
            lane: LANE_NONE,
        });
        // Insert behind existing events at the same deadline (stable order)
        // instead of re-sorting the whole queued song for one control change.
        let pos = self.queue.iter().position(|e| e.at_frame > event.at_frame).unwrap_or(self.queue.len());
        self.queue.insert(pos, event);
    }

    /// Queue events expressed in transport-epoch seconds. All deadlines are
    /// derived from the single epoch anchor, never from the current callback or
    /// wall-clock position, so an off and the next on of the same pitch keep
    /// their exact sample ordering no matter which UI frame queued them.
    // The transport can be paused for minutes while the output callback keeps advancing.
    fn schedule_preview(&mut self, events: &mut [MidiBatchEvent]) {
        let now = self.rendered_frames.saturating_sub(self.epoch_frame) as f64 / self.sample_rate.max(1) as f64;
        for event in events.iter_mut() { event.at_secs += now; }
        self.schedule_batch(events);
    }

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
        //
        // Linear form of the old quadratic scan: collect the (id, channel,
        // pitch) of already-elapsed releases in one pass, then decide in a
        // second pass. The old code rescanned the whole batch per expired
        // attack — on a whole-song queue after a UI stall that is O(N²)
        // *under the audio lock*.
        let mut elapsed_offs: HashSet<(u64, i32, i32)> = HashSet::new();
        for e in events {
            let kind = e.command & 0xF0;
            if e.note_id != 0
                && (kind == 0x80 || (kind == 0x90 && e.data2 == 0))
                && raw_deadline(e) <= now
            {
                elapsed_offs.insert((e.note_id, e.channel, e.data1));
            }
        }
        let mut missed: HashSet<u64> = HashSet::new();
        for e in events {
            let kind = e.command & 0xF0;
            if e.note_id != 0
                && kind == 0x90
                && e.data2 > 0
                && raw_deadline(e) <= now
                && elapsed_offs.contains(&(e.note_id, e.channel, e.data1))
            {
                missed.insert(e.note_id);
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
                lane: e.lane,
            });
        }
        // Stable: equal-deadline events keep their generation order. Ordering is
        // no longer load-bearing for note pairing thanks to note ids, but it
        // keeps bend resets ahead of the following curve on the same frame.
        // With windowed scheduling the queue holds ~hundreds of events, so
        // this sort under the lock is microseconds; the O(N²) filtering above
        // was the real lock-hold problem and is gone.
        self.queue.make_contiguous().sort_by_key(|e| e.at_frame);
    }

    /// Assign anonymous ids to legacy note messages without an explicit id.
    fn assign_anon_id(&mut self, mut m: TimedMidi) -> TimedMidi {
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
        m
    }

    fn push_timed(&mut self, m: TimedMidi) {
        let m = self.assign_anon_id(m);
        self.queue.push_back(m);
    }

    fn clear(&mut self) {
        self.queue.clear();
        for batch in &mut self.lane_event_buckets { batch.clear(); }
        self.clicks.transport = None;
        self.clicks.enabled_at = 0;
        self.limiter.reset();
        self.auto_mix.reset();
        if let Some(source) = &mut self.source {
            source.reset();
        }
        // Lanes reset too: voices silenced, held-note counters zeroed and the
        // release gate closed, so a seek/stop never leaves a ringing string,
        // a stale gate count or a frozen delay/reverb tail behind.
        {
            let lanes = self.lanes.lock().unwrap_or_else(|p| p.into_inner());
            for lane in lanes.iter().flatten() {
                if let Ok(mut engine) = lane.lock() {
                    engine.reset();
                }
            }
        }
        self.source_error = None;
        self.anon_notes.clear();
        // A new transport epoch starts at the current audio clock. The counter
        // itself is monotonic; only the anchor moves.
        self.epoch_frame = self.rendered_frames;
        self.clock_epoch.store(self.epoch_frame, Ordering::Relaxed);
    }

    #[allow(dead_code)] // UI reads the atomic clock; tests read this directly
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
            // Drain the monitor ring once per output block. When a loaded
            // effects lane is chosen, this raw feed is handed to that lane's
            // worker and enters before pedals/cabinet. If the target vanished
            // (score closed), nothing is drained and finalize_output falls
            // back to the original direct monitor.
            self.linein_feed.clear();
            self.linein_feed.resize(total_frames, 0.0);
            let mut line_route = None;
            if let Ok(mut line) = self.linein.lock() {
                let lane_cache = &self.lane_cache;
                let live_ready = self.live_worker.is_some();
                line_route = line.read_monitor_block(&mut self.linein_feed[..total_frames], |lane| {
                    if lane == LIVE_BOARD { live_ready } else { lane_cache.get(lane).is_some_and(|slot| slot.is_some()) }
                });
            }
            // Facet lane routing: events stamped with an active lane render
            // through that track's Facet+pedal lane, the rest through the
            // SoundFont. A disabled Facet (settings) or an empty/failed lane
            // slot sends its events to the SoundFont.
            let params = self.facet_params_now();
            let facets_on = params.enabled;
            if !facets_on {
                for batch in &mut self.lane_event_buckets { batch.clear(); }
            }
            // Stem meters and adaptive detectors see the pre-master bus.
            let gain = 1.0;
            let mut pos = 0usize;
            while pos < total_frames {
                let now_abs = block_start + pos as u64;
                let mut events = std::mem::take(&mut self.event_scratch);
                events.clear();
                while self.queue.front().map(|e| e.at_frame <= now_abs).unwrap_or(false) {
                    let e = self.queue.pop_front().expect("queue front checked");
                    let at_frame = e.at_frame;
                    let lane = e.lane;
                    if let Some(message) = Self::source_message(e) {
                        let lane_active = facets_on
                            && lane != LANE_NONE
                            && self
                                .lane_cache
                                .get(lane as usize)
                                .map(|slot| slot.is_some())
                                .unwrap_or(false);
                        if lane_active {
                            // Offset inside this callback block, so a lane
                            // renders once for the whole block with
                            // sample-accurate note timing.
                            let offset = at_frame
                                .saturating_sub(block_start)
                                .min(total_frames.saturating_sub(1) as u64) as u32;
                            self.lane_event_buckets[lane as usize].events.push(MidiEvent::new(offset, message));
                        } else {
                            events.push(MidiEvent::new(0, message));
                        }
                    }
                }
                let available = total_frames - pos;
                let chunk = self
                    .queue
                    .front()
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
                for i in 0..chunk {
                    self.out_left[pos + i] = self.scratch_left[i] * gain;
                    self.out_right[pos + i] = self.scratch_right[i] * gain;
                }
                pos += chunk;
            }
            if let [.., sf, _] = self.meters.as_ref() {
                sf.publish(&self.out_left[..total_frames], &self.out_right[..total_frames]);
            }
            // Facet lanes render ONCE per callback block over the full block,
            // with their events at sample-accurate offsets, added on top of
            // the SoundFont block filled above. This replaces per-event-chunk
            // lane rendering (which multiplied pedal-chain calls on dense
            // passages and skipped blocks with no events). Idle lanes suspend
            // themselves inside `render_into`, so only sounding tracks pay for
            // their engine and pedal chain.
            let live = self.live_worker.as_ref().filter(|w| line_route == Some(LIVE_BOARD) || !w.is_idle());
            if facets_on || line_route.is_some() || live.is_some() {
                let lane_ctx = ProcessContext {
                    sample_rate: self.sample_rate,
                    transport_secs: block_start.saturating_sub(self.epoch_frame) as f64
                        / self.sample_rate.max(1) as f64,
                    playing: true,
                };
                if let Some(worker) = live {
                    let input = (line_route == Some(LIVE_BOARD)).then_some(&self.linein_feed[..total_frames]);
                    worker.submit(None, total_frames, input, &params, gain, &lane_ctx);
                }
                // Submit every lane that can produce output this block:
                // suspended idle lanes with no events are skipped outright
                // (the worker's `is_idle` mirrors LaneEngine). Workers run
                // concurrently, so heavy pedal chains on several tracks cost
                // the slowest lane instead of the sum of all lanes.
                for li in 0..self.lane_cache.len() {
                    let Some(worker) = self.lane_workers.get(li).and_then(|w| w.as_ref()) else { continue };
                    let is_line_target = line_route == Some(li);
                    let batch = &self.lane_event_buckets[li];
                    if !is_line_target && worker.is_idle() && batch.events.is_empty() && !batch.reset {
                        continue;
                    }
                    let live = is_line_target.then(|| &self.linein_feed[..total_frames]);
                    worker.submit(Some(batch), total_frames, live, &params, gain, &lane_ctx);
                }
                if let Some(worker) = live {
                    if !worker.mix_into(&mut self.out_left, &mut self.out_right, None) {
                        self.rt.stats.lane_misses.fetch_add(1, Ordering::Relaxed);
                    }
                }
                // Wait for the workers in lane order and sum their stems.
                for li in 0..self.lane_cache.len() {
                    let batch = &mut self.lane_event_buckets[li];
                    let worker = self.lane_workers.get(li).and_then(|w| w.as_ref());
                    if let Some(worker) = worker {
                        if worker.is_pending() {
                            let out_l = &mut self.out_left[..total_frames];
                            let out_r = &mut self.out_right[..total_frames];
                            if worker.mix_into(out_l, out_r, self.meters.get(li)) {
                                batch.clear();
                            } else {
                                batch.defer(&self.rt.stats);
                            }
                        }
                    } else if let Some(arc) = self.lane_cache[li].clone() {
                        // Fallback if the worker thread could not be spawned.
                        let locked = arc.try_lock();
                        if let Ok(mut lane) = locked {
                            if batch.reset { lane.reset(); }
                            // Reuse the SoundFont scratch space after its mix is complete.
                            self.scratch_left.resize(total_frames, 0.);
                            self.scratch_right.resize(total_frames, 0.);
                            let (l, r) = (&mut self.scratch_left, &mut self.scratch_right);
                            l.fill(0.);
                            r.fill(0.);
                            let live = (line_route == Some(li)).then(|| &self.linein_feed[..total_frames]);
                            let _ = lane.render_with_line(
                                &batch.events, l, r, live, &params, gain, &lane_ctx,
                            );
                            if let Some(meter) = self.meters.get(li) {
                                meter.publish(l, r);
                            }
                            for frame in 0..total_frames {
                                self.out_left[frame] += l[frame];
                                self.out_right[frame] += r[frame];
                            }
                            batch.clear();
                        } else {
                            batch.defer(&self.rt.stats);
                        }
                    }
                }
            }
        }
        let master_volume = f32::from_bits(self.rt.volume.load(Ordering::Relaxed));
        self.auto_mix.enabled = self.rt.auto_mix.load(Ordering::Relaxed);
        self.auto_mix.amount = f32::from_bits(self.rt.amount.load(Ordering::Relaxed));
        self.auto_mix.process(&mut self.out_left, &mut self.out_right);
        // Keep clicks out of the music detector and the SoundFont meter.
        if self.source.is_some() {
            self.clicks.mix(block_start - self.epoch_frame, self.sample_rate, 1.0,
                &mut self.out_left, &mut self.out_right);
        }
        for (l, r) in self.out_left.iter_mut().zip(&mut self.out_right) {
            (*l, *r) = self.limiter.process(*l * master_volume, *r * master_volume);
        }
        // LINE-IN finalize: no-op on the audio buffers unless monitor_enabled;
        // otherwise adds the monitored signal, applies the optional block
        // limiter and clamps. The output envelope is refreshed either way.
        if let Ok(mut linein) = self.linein.lock() {
            linein.finalize_output(&mut self.out_left[..total_frames], &mut self.out_right[..total_frames]);
        }
        if let Some(master) = self.meters.last() {
            master.publish(&self.out_left[..total_frames], &self.out_right[..total_frames]);
        }
        // Never hard-clip a dense multi-track transient at the converter.
        // The guard is a per-frame function of the sample value, so evaluate
        // it once per frame (the old loop re-ran its tanh on every channel
        // and re-branched on the channel count for every sample).
        match channels {
            1 => {
                for (dst, &v) in data.iter_mut().zip(&self.out_left[..total_frames]) {
                    *dst = T::from_sample(output_guard(v));
                }
            }
            2 => {
                for (dst, (&l, &r)) in data
                    .chunks_exact_mut(2)
                    .zip(self.out_left[..total_frames].iter().zip(&self.out_right[..total_frames]))
                {
                    dst[0] = T::from_sample(output_guard(l));
                    dst[1] = T::from_sample(output_guard(r));
                }
            }
            _ => {
                for i in 0..total_frames {
                    let l = output_guard(self.out_left[i]);
                    let r = output_guard(self.out_right[i]);
                    let base = i * channels;
                    for c in 0..channels {
                        data[base + c] = T::from_sample(if c % 2 == 0 { l } else { r });
                    }
                }
            }
        }
        self.rendered_frames = block_start + total_frames as u64;
        // Publish for the UI's lock-free playhead read.
        self.clock_rendered.store(self.rendered_frames, Ordering::Relaxed);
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

/// Linked stereo sample-peak limiter. The moving average ramps gain down
/// over the lookahead, with a hold long enough to cover the delayed peak.
struct MasterLimiter {
    delay: Vec<(f32, f32, f32)>,
    index: usize,
    target: f32,
    peaks: VecDeque<(usize, f32)>,
    gain_sum: f64,
    release: f32,
}

impl MasterLimiter {
    const CEILING: f32 = 0.89;

    fn new(rate: u32) -> Self {
        let frames = (rate as usize / 500).max(1);
        Self {
            delay: vec![(0.0, 0.0, 1.0); frames],
            index: 0,
            target: 1.0,
            peaks: VecDeque::with_capacity(frames),
            gain_sum: frames as f64,
            release: 1.0 - (-1.0 / (0.15 * rate as f32)).exp(),
        }
    }

    fn reset(&mut self) {
        self.delay.fill((0.0, 0.0, 1.0));
        self.gain_sum = self.delay.len() as f64;
        self.target = 1.0;
        self.peaks.clear();
        self.index = 0;
    }

    fn process(&mut self, l: f32, r: f32) -> (f32, f32) {
        let l = if l.is_finite() { l } else { 0.0 };
        let r = if r.is_finite() { r } else { 0.0 };
        let peak = l.abs().max(r.abs());
        let required = Self::CEILING / peak.max(Self::CEILING);
        let len = self.delay.len();
        // Keep the smallest required gain in the last len frames at the front.
        if self.peaks.front().is_some_and(|p| p.0 == self.index) {
            self.peaks.pop_front();
        }
        while self.peaks.back().is_some_and(|p| p.1 >= required) {
            self.peaks.pop_back();
        }
        self.peaks.push_back((self.index, required));
        let limit = self.peaks[0].1;
        self.target = (self.target + (1.0 - self.target) * self.release).min(limit);
        if self.target > 0.99999 && limit == 1.0 {
            self.target = 1.0;
        }

        let (dl, dr, old) = self.delay[self.index];
        let gain = (self.gain_sum / len as f64) as f32;
        self.delay[self.index] = (l, r, self.target);
        self.index = (self.index + 1) % len;
        self.gain_sum += self.target as f64 - old as f64;
        (dl * gain, dr * gain)
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use rustysynth::SoundFont;

    #[test]
    fn metronome_survives_empty_midi_queue_and_tracks_audio_clock() {
        let mut s = AudioState::new(48_000).unwrap();
        s.rt.auto_mix.store(true, Ordering::Relaxed);
        s.clicks.grid = vec![(0., 0), (1., 1), (1.5, 2), (2., 0)];
        s.clicks.transport = Some((1., 2., 2.));
        s.clicks.enabled = true;
        s.clicks.volume = 1.;
        for (sample, target) in s.clicks.samples.iter().zip([0.60, 0.45, 0.30]) {
            let peak = sample.iter().map(|v| v.abs()).fold(0f32, f32::max);
            assert!((peak - target).abs() < 1e-5);
        }
        let mut out = vec![0f32; 30_000];
        for block in out.chunks_mut(257) { s.fill(block, 1); }
        let peak = |v: &[f32]| v.iter().map(|x| x.abs()).fold(0., f32::max);
        let mut silence = [0.0; 64];
        let mut right = silence;
        s.auto_mix.process(&mut silence, &mut right);
        assert_eq!(silence, [0.0; 64]);
        // The output limiter delays all sources by its lookahead.
        let delayed = &out[s.limiter.delay.len()..];
        assert!((peak(&delayed[..6000]) - 0.45).abs() < 1e-4);
        assert_eq!(peak(&delayed[6000..12000]), 0.);
        assert!((peak(&delayed[12000..18000]) - 0.30).abs() < 1e-4);
        assert_eq!(peak(&delayed[18000..]), 0.);
        let mut left = vec![0.; 6000];
        let mut right = left.clone();
        s.clicks.volume = 0.5;
        s.clicks.mix(0, 48_000, 1., &mut left, &mut right);
        assert!((peak(&left) - peak(&s.clicks.samples[1]) * 0.5).abs() < 1e-6);
        s.clicks.transport = Some((1., 2., 3.));
        left.fill(0.);
        right.fill(0.);
        s.clicks.mix(24000, 48_000, 1., &mut left, &mut right);
        assert!(peak(&left) > 0.001);
        s.clear();
        s.fill(&mut out, 1);
        assert_eq!(peak(&out), 0.);
    }

    #[test]
    fn embedded_soundfont_loads_and_has_guitar_presets() {
        let mut cursor = Cursor::new(crate::soundfont::SOUNDFONT_BYTES);
        let sf = SoundFont::new(&mut cursor).expect("GeneralUser GS must parse");
        let names: Vec<&str> = sf.get_presets().iter().map(|p| p.get_name()).collect();
        assert!(names.iter().any(|n| n.to_ascii_lowercase().contains("guitar")), "guitar presets present: {:?}", names.iter().filter(|n| n.to_ascii_lowercase().contains("guitar")).collect::<Vec<_>>());
    }

    #[test]
    fn only_wasapi_device_busy_triggers_native_full_duplex_fallback() {
        assert!(shared_input_is_busy("打开输入流失败：Failed to initialize audio client: 请求的资源在使用中。 (os error -2147024726)"));
        assert!(shared_input_is_busy("Failed to initialize audio client: The requested resource is in use. (os error -2147024726)"));
        assert!(shared_input_is_busy("WASAPI error 0x800700AA"));
        assert!(!shared_input_is_busy("找不到输入设备，请刷新设备列表"));
        assert!(!shared_input_is_busy("设备已被拔出"));
        assert!(!shared_input_is_busy("Failed to start capture: access denied"));
    }

    #[test]
    #[ignore = "opens the default real audio interface; run explicitly for LiveJack hardware validation"]
    fn hardware_livejack_defaults_to_asio_full_duplex() {
        let engine = AudioEngine::new();
        assert!(engine.running, "initial shared output must open: {}", engine.status);
        eprintln!("shared playback target before input: {}", engine.linein_playback_target());
        let devices = engine.linein_devices();
        eprintln!("input devices: {devices:?}");
        let started = engine.linein_start(LineInDevice::Default);
        eprintln!("start default input: {started:?}, error={:?}", engine.linein_error());
        assert!(started.is_ok(), "default input should open native ASIO: {started:?}");
        let info = engine.linein_runtime_info().expect("runtime input info");
        eprintln!("active runtime: {info:?}; playback target: {}", engine.linein_playback_target());
        assert!(info.is_asio, "LiveJack must use native ASIO full duplex");
        assert!(info.driver.as_deref().unwrap_or("").to_ascii_lowercase().contains("donner"), "actual vendor driver: {:?}", info.driver);
        assert!(engine.linein_playback_target().contains("ASIO 输出 1/2"));
        std::thread::sleep(std::time::Duration::from_millis(350));
        let (input_level, _) = engine.linein_levels();
        eprintln!("captured level from ASIO callback: {input_level}");
        assert!(input_level.is_finite() && input_level >= 0.0);
        engine.linein_stop();
        assert!(!engine.linein_is_running());
        eprintln!("playback target after stop: {}", engine.linein_playback_target());
        std::thread::sleep(std::time::Duration::from_millis(250));
        assert!(!engine.linein_playback_target().contains("ASIO 输出 1/2"), "stopping ASIO must restore shared output");
    }

    #[test]
    fn preview_sounds_after_long_pause_and_releases() {
        let mut state = AudioState::new(48_000).unwrap();
        state.rendered_frames = 48_000 * 120;
        state.schedule_preview(&mut [
            evt(0,0x90,64,96,0.,1),
            evt(0,0x80,64,0,0.38,1),
        ]);
        let mut pcm = vec![0.0f32; 48_000];
        state.fill(&mut pcm, 2);
        assert!(pcm.iter().any(|x| x.abs() > 0.005));
        assert!(state.queue.is_empty());
        assert!(state.clicks.transport.is_none());
    }

    #[test]
    fn midi_queue_is_sorted_and_channel_messages_render_audio() {
        let mut state = AudioState::new(48_000).expect("synth with embedded bank");
        state.schedule_midi(0.02, 0, 0x90, 60, 110);
        state.schedule_midi(0.0, 0, 0xC0, 27, 0);
        state.schedule_midi(0.08, 0, 0x80, 60, 0);
        assert!(state.queue.iter().zip(state.queue.iter().skip(1)).all(|(a, b)| a.at_frame <= b.at_frame));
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

    #[test]
    fn live_board_processes_input_without_any_score_lanes() {
        if !cfg!(facet_linked) { return; }
        let mut state = AudioState::new(48000).unwrap();
        let facet = crate::facet::FacetSource::new(48000).unwrap();
        let lane = crate::facet::LaneEngine::new(facet, crate::pedalhost::PedalChain::new());
        state.live_worker = LaneWorker::spawn(Arc::new(Mutex::new(lane)));
        assert_eq!(state.lane_count(),0);
        {
            let mut line = state.linein.lock().unwrap();
            line.prepare_input(48000);
            line.set_params(LineInParams {monitor_enabled: true, effect_track: Some(LIVE_BOARD), ..Default::default()});
            for i in 0..4096 { line.process_input_mono(0.1 * (i as f32 * 0.04).sin()); }
        }
        let mut out = vec![0f32;8192];
        state.fill(&mut out,2);
        assert!(out.iter().any(|x|x.abs()>0.001));
        assert!(!state.live_worker.as_ref().unwrap().is_idle());
        assert_eq!(state.linein.lock().unwrap().queued_input_frames(),0);
    }

    #[test]
    fn linein_monitor_can_play_live_input_through_the_selected_track_lane() {
        if !cfg!(facet_linked) { eprintln!("skipping lane test: facet shim not linked"); return; }
        let rate = 48_000u32;
        let frames = 4096usize;
        let mut state = AudioState::new(rate).expect("synth with embedded bank");
        state.clear();
        state.ensure_lanes(&[true], &|_| Some(Vec::new()));
        let linein = Arc::clone(&state.linein);
        let raw: Vec<f32> = (0..frames).map(|i| {
            let phase = std::f32::consts::TAU * 220.0 * i as f32 / rate as f32;
            0.10 * phase.sin() + 0.04 * (phase * 2.0).sin() + 0.025 * (phase * 3.0).sin()
        }).collect();
        {
            let mut shared = linein.lock().expect("linein lock");
            shared.prepare_input(rate);
            shared.set_params(LineInParams {
                monitor_enabled: true,
                limiter_enabled: false,
                effect_track: Some(0),
                ..Default::default()
            });
            for &sample in &raw { shared.process_input_mono(sample); }
            assert_eq!(shared.queued_input_frames(), frames);
        }
        let mut pcm = vec![0.0f32; frames * 2];
        state.fill(&mut pcm, 2);
        assert!(pcm.iter().all(|x| x.is_finite()));
        let out_l: Vec<f32> = pcm.chunks_exact(2).map(|s| s[0]).collect();
        let out_r: Vec<f32> = pcm.chunks_exact(2).map(|s| s[1]).collect();
        assert_eq!(out_l, out_r, "a centred lane keeps the live monitor mono-compatible");
        let rms = |x: &[f32]| (x.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>() / x.len() as f64).sqrt() as f32;
        assert!(rms(&out_l) > rms(&raw) * 0.02, "processed LINE-IN should appear at the device output");
        let difference: Vec<f32> = out_l.iter().zip(&raw).map(|(a, b)| a - b).collect();
        assert!(rms(&difference) > rms(&raw) * 0.05, "the selected track's cabinet/rig must process the monitor instead of raw passthrough");
        {
            let shared = linein.lock().expect("linein lock");
            assert_eq!(shared.queued_input_frames(), 0, "the callback consumed exactly one block for the lane");
            assert!(shared.input_level() > 0.0 && shared.output_level() > 0.0);
        }
        let worker = state.lane_workers[0].as_ref().expect("lane worker");
        assert!(!worker.is_idle(), "the insert keeps the track worker awake without any MIDI note");
    }

    fn evt(ch: i32, cmd: i32, d1: i32, d2: i32, at_secs: f64, note_id: u64) -> MidiBatchEvent {
        MidiBatchEvent { channel: ch, command: cmd, data1: d1, data2: d2, at_secs, note_id, lane: LANE_NONE }
    }

    fn evt_lane(lane: u16, ch: i32, cmd: i32, d1: i32, d2: i32, at_secs: f64, note_id: u64) -> MidiBatchEvent {
        MidiBatchEvent { channel: ch, command: cmd, data1: d1, data2: d2, at_secs, note_id, lane }
    }

    #[cfg(facet_linked)]
    #[test]
    fn score_boards_survive_roundtrip_and_lane_reuse() {
        use crate::preferences::{score_key, PedalSettings, Preferences, TrackPedals};
        use std::path::Path;
        let a = score_key(Path::new("A/song.gp"));
        let b = score_key(Path::new("B/song.gp"));
        let mut prefs = Preferences::default();
        let board = |value, enabled| TrackPedals {
            geoff: false,
            slots: Vec::new(),
            cabinet: Default::default(),
            order: vec!["DunesDSP".into()],
            settings: [("DunesDSP".into(), PedalSettings {
                enabled, controls: vec![value],
            })].into(),
        };
        prefs.score_pedals.insert(a.clone(), [(0,board(0.2,false)),(1,board(0.6,true))].into());
        prefs.score_pedals.insert(b.clone(), [(0,board(0.9,true)),(1,TrackPedals::default())].into());
        let saved = serde_json::to_vec(&prefs).unwrap();
        let prefs: Preferences = serde_json::from_slice(&saved).unwrap();
        let mut state = AudioState::new(48_000).unwrap();
        if !state.pedal_packs.lock().unwrap().iter().any(|d| d.stem == "DunesDSP") { return; }
        for key in [&a, &b, &a] {
            let boards = &prefs.score_pedals[key];
            state.load_score_lanes(&[true,true], Some(boards));
            for (&i, expected) in boards {
                let lane = state.lane(i).unwrap();
                let engine = lane.lock().unwrap();
                assert_eq!(engine.pedals().stems(), expected.order);
                for (name, enabled, values) in engine.pedals().snapshot() {
                    assert_eq!(enabled, expected.settings[&name].enabled);
                    assert_eq!(values[0], expected.settings[&name].controls[0]);
                }
            }
        }
        state.load_score_lanes(&[true], None);
        assert!(state.lane(1).is_none());
        assert_eq!(state.lane(0).unwrap().lock().unwrap().pedals().stems(),
            crate::pedalhost::default_chain_stems(&state.pedal_packs.lock().unwrap()));
    }

    #[cfg(facet_linked)]
    #[test]
    fn facet_eight_lane_chord_is_limited_and_stops() {
        let mut state = AudioState::new(48_000).unwrap();
        state.ensure_lanes(&[true; 8], &|_| None);
        assert_eq!(state.lane_count(), 8);
        let mut batch = Vec::new();
        for lane in 0..8u16 {
            for key in [40, 47, 52, 56, 59, 64] {
                let id = lane as u64 * 128 + key as u64;
                batch.push(evt_lane(lane, lane as i32, 0x90, key, 110, 0.0, id));
            }
        }
        state.schedule_batch(&batch);
        let mut pcm = [0f32; 960];
        let mut peak = 0f32;
        for _ in 0..50 {
            state.fill(&mut pcm, 2);
            for s in pcm {
                assert!(s.is_finite());
                peak = peak.max(s.abs());
            }
        }
        eprintln!("8-lane peak={peak}");
        assert!(peak > 0.01 && peak <= 0.89001);
        state.clear();
        state.fill(&mut pcm, 2);
        assert!(pcm.iter().all(|x| x.abs() < 1e-4));
    }

    /// Two Facet lanes must be independent: same note through lane 0 and
    /// lane 1, different pedal chains, audibly different output.
    #[test]
    fn facet_lanes_are_independent_per_track() {
        if !cfg!(facet_linked) {
            eprintln!("skipping lane test: facet shim not linked");
            return;
        }
        let sr = 48_000u32;
        let mut state = AudioState::new(sr).expect("synth with embedded bank");
        state.clear();
        // Lane 0: explicit empty chain (dry). Lane 1: factory default chain
        // (absent persisted chain → None).
        state.ensure_lanes(&[true, true], &|idx: usize| {
            if idx == 0 { Some(Vec::new()) } else { None }
        });
        // NOTE: an explicit empty chain stays dry; clear lane 0 defensively.
        if let Some(arc) = state.lane(0) {
            let mut engine = arc.lock().unwrap();
            while engine.pedals().len() > 0 {
                engine.pedals_mut().remove_unit(0);
            }
        }
        assert_eq!(state.lane_count(), 2, "both lanes built");
        // Lane-1 chain still has the factory units.
        let lane1_stems = state.lane(1).unwrap().lock().unwrap().pedals().stems();
        assert!(!lane1_stems.is_empty(), "lane 1 keeps its factory chain: {lane1_stems:?}");
        state.meters = (0..4).map(|_| StereoPeak::default()).collect();
        // Same E2 note on both lanes in ONE epoch (lane 0 at 0s, lane 1 at
        // 0.6s) so neither is treated as already-elapsed by schedule_batch.
        let mut batch = vec![
            evt_lane(0, 0, 0x90, 40, 100, 0.0, 1),
            evt_lane(0, 0, 0x80, 40, 0, 0.5, 1),
            evt_lane(1, 0, 0x90, 40, 100, 0.6, 2),
            evt_lane(1, 0, 0x80, 40, 0, 1.1, 2),
        ];
        let mut pcm = vec![0.0f32; 2 * 57_600];
        state.schedule_batch(&batch);
        batch.clear();
        state.fill(&mut pcm, 2);
        for index in [0, 1, 3] {
            assert!(state.meters[index].take().iter().any(|v| *v > 0.001));
        }
        assert_eq!(state.meters[2].take(), [0.; 2], "no bleed into SF2 meter");
        let r0 = rms_between(&pcm, sr, 0.05, 0.45);
        let r1 = rms_between(&pcm, sr, 0.70, 1.05);
        eprintln!("lane0 dry rms={r0:.5} lane1 chained rms={r1:.5}");
        assert!(r0 > 0.001, "lane 0 (dry Facet) must sound: {r0}");
        assert!(r1 > 0.001, "lane 1 (chained Facet) must sound: {r1}");
        assert!((r0 - r1).abs() > r0 * 0.05, "lanes must differ (independent chains): dry={r0} chained={r1}");
    }

    /// A lane event for a nonexistent lane falls back to the SoundFont
    /// instead of vanishing.
    #[test]
    fn missing_lane_falls_back_to_soundfont() {
        let sr = 48_000u32;
        let mut state = AudioState::new(sr).expect("synth with embedded bank");
        assert_eq!(state.lane_count(), 0);
        state.schedule_batch(&[
            evt(9, 0xC0, 27, 0, 0.0, 0),
            evt_lane(7, 0, 0x90, 60, 100, 0.0, 1),
            evt_lane(7, 0, 0x80, 60, 0, 0.4, 1),
        ]);
        let mut pcm = vec![0.0f32; 2 * 24_000];
        state.fill(&mut pcm, 2);
        let r = rms_between(&pcm, sr, 0.05, 0.35);
        assert!(r > 0.001, "lane-7 event must sound via SoundFont fallback: {r}");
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
        // Facet-routed program 27 + pedal dither sits far below audibility;
        // the contract is "no attack", not bit-exact zero.
        assert!(part.iter().all(|s| s.abs() < 1e-3), "nothing should sound before the scheduled attack");
        state.schedule_batch(&[evt(0, 0x90, 64, 100, 0.6, 8), evt(0, 0x80, 64, 0, 0.8, 8)]);
        let mapped_64 = state.queue.iter().find(|e| e.data1 == 64 && e.command == 0x90).unwrap();
        assert_eq!(mapped_64.at_frame, state.epoch_frame + (0.6 * sr as f64).round() as u64);
        // Render the rest of the first half second: must still be pure silence.
        let mut rest = vec![0.0f32; 2 * 14_399];
        state.fill(&mut rest, 2);
        assert!(rest.iter().all(|s| s.abs() < 1e-3), "no early attack allowed");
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
        for n in track.notes.iter() {
            if n.start < base - 1e-9 || n.start >= base + 1.0 { continue; }
            let at = n.start - base;
            for p in &n.pitches {
                if p.midi == 74 { e5_cells.push(at); }
                events.push(MidiBatchEvent { channel: 1, command: 0x90, data1: p.midi, data2: (100.0 * p.velocity).clamp(1.0, 127.0) as i32, at_secs: at, note_id: id, lane: LANE_NONE });
                events.push(MidiBatchEvent { channel: 1, command: 0x80, data1: p.midi, data2: 0, at_secs: at + n.dur, note_id: id, lane: LANE_NONE });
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
        state.rt.volume.store(1.0f32.to_bits(), Ordering::Relaxed);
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
        assert!(silence_before < 0.001, "hit starts on its scheduled frame");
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

#[cfg(test)]
mod lane_block_tests {
    use super::*;

    fn evt_lane(lane: u16, cmd: i32, key: i32, vel: i32, at: f64, id: u64) -> MidiBatchEvent {
        MidiBatchEvent { channel: 0, command: cmd, data1: key, data2: vel, at_secs: at, note_id: id, lane }
    }

    #[test]
    #[cfg(facet_linked)]
    fn contended_lane_retries_in_order_and_discards_pre_seek_events() {
        for threaded in [true, false] {
            let mut s = AudioState::new(48_000).unwrap();
            s.ensure_lanes(&[true], &|_| Some(vec![]));
            assert!(s.lane_workers[0].is_some());
            if !threaded { s.lane_workers[0] = None; }
            let lane = s.lane(0).unwrap();
            let mut pcm = [0f32; 960];
            s.schedule_batch(&[
                evt_lane(0, 0x90, 52, 110, 0.005, 1),
                evt_lane(0, 0x80, 52, 0, 0.025, 1),
                evt_lane(0, 0x90, 55, 110, 0.035, 2),
                evt_lane(0, 0x80, 55, 0, 0.045, 2),
            ]);
            {
                let _guard = lane.lock().unwrap();
                s.fill(&mut pcm, 2);
                assert_eq!(s.lane_event_buckets[0].events.len(), 1);
                assert_eq!(s.lane_event_buckets[0].events[0].sample_offset, 0);
            }
            s.fill(&mut pcm, 2);
            assert!(s.lane_event_buckets[0].events.is_empty());
            assert!(pcm.iter().any(|v| v.abs() > 1e-5));
            {
                let _guard = lane.lock().unwrap();
                s.fill(&mut pcm, 2);
                s.fill(&mut pcm, 2);
                let pending = &s.lane_event_buckets[0].events;
                assert_eq!(pending.len(), 2);
                assert!(matches!(pending[0].message, MidiMessage::NoteOff { .. }));
                assert!(matches!(pending[1].message, MidiMessage::NoteOn { .. }));
            }
            s.fill(&mut pcm, 2);
            assert!(s.lane_event_buckets[0].events.is_empty());
            assert_eq!(s.rt.stats.lane_misses.load(Ordering::Relaxed), 3);
            s.schedule_batch(&[evt_lane(0, 0x90, 59, 100, 0.055, 3)]);
            {
                let _guard = lane.lock().unwrap();
                s.fill(&mut pcm, 2);
                assert_eq!(s.lane_event_buckets[0].events.len(), 1);
            }
            s.clear();
            assert!(s.lane_event_buckets[0].events.is_empty());
            s.fill(&mut pcm, 2);
            assert!(pcm.iter().all(|v| v.abs() < 1e-6));
        }
    }

    #[test]
    fn editor_contention_keeps_last_complete_params_until_next_block() {
        let mut state = AudioState::new(48_000).unwrap();
        let params = state.facet_params.clone();
        params.lock().unwrap().gain_linear = 0.25;
        let mut pcm = [0f32; 256];
        state.fill(&mut pcm, 2);
        let mut editor = params.lock().unwrap();
        editor.gain_linear = 0.75;
        let lanes = state.lanes.clone();
        let _table = lanes.lock().unwrap();
        state.fill(&mut pcm, 2);
        assert_eq!(state.cached_params.gain_linear, 0.25);
        drop(editor);
        state.fill(&mut pcm, 2);
        assert_eq!(state.cached_params.gain_linear, 0.75);
        assert_eq!(state.rendered_frames, 384);
    }

    #[test]
    fn excessive_backlog_requests_a_voice_reset() {
        let stats = realtime::Stats::default();
        let mut batch = LaneBatch::default();
        let event = MidiEvent::new(5, MidiMessage::ControlChange { channel: 0, controller: 7, value: 100 });
        batch.events.resize(4097, event);
        batch.defer(&stats);
        assert!(batch.reset && batch.events.is_empty());
        assert_eq!(stats.overflows.load(Ordering::Relaxed), 1);
        batch.clear();
        assert!(!batch.reset);
    }

    /// Regression: real audio callbacks are ~10 ms blocks. A held note must
    /// sound through every block between its note-on and note-off, not only
    /// the block the event landed in (old bug: one 10 ms burst per event =
    /// 98% silence + crackle through the pedal chain).
    #[test]
    fn facet_lane_rings_across_small_callback_blocks() {
        if !cfg!(facet_linked) { eprintln!("skipping: facet shim not linked"); return; }
        let sr = 48_000u32;
        let mut state = AudioState::new(sr).expect("synth");
        state.clear();
        state.ensure_lanes(&[true], &|_| None);
        {
            let arc = state.lane(0).expect("lane 0");
            let mut e = arc.lock().unwrap();
            while !e.pedals().is_empty() { e.pedals_mut().remove_unit(0); }
        }
        state.schedule_batch(&[
            evt_lane(0, 0x90, 52, 100, 0.0, 1),
            evt_lane(0, 0x80, 52, 0, 0.5, 1),
        ]);
        let block = 480usize; // 10 ms at 48 kHz — typical device callback
        let mut sounding_blocks = 0usize;
        let mut quiet_blocks_while_held = 0usize;
        let mut buf = vec![0.0f32; block * 2];
        for b in 0..95 { // 0..950 ms
            buf.iter_mut().for_each(|x| *x = 0.0);
            state.fill(&mut buf, 2);
            let rms = (buf.iter().map(|&s| (s as f64) * (s as f64)).sum::<f64>() / buf.len() as f64).sqrt();
            if rms > 0.01 { sounding_blocks += 1; }
            // Blocks 5..45 cover 50..450 ms, well inside the held note.
            if (5..45).contains(&b) && rms <= 0.01 { quiet_blocks_while_held += 1; }
        }
        eprintln!("sounding_blocks={sounding_blocks} quiet_while_held={quiet_blocks_while_held}");
        assert!(sounding_blocks >= 45, "note must sound across its entire duration, got {sounding_blocks} sounding blocks of 95");
        assert_eq!(quiet_blocks_while_held, 0, "no silent gaps between note-on and note-off");
        // After the 90 ms release fade the lane must be silent again.
        buf.iter_mut().for_each(|x| *x = 0.0);
        state.fill(&mut buf, 2); // 950..970 ms (past the fade-out)
        buf.iter_mut().for_each(|x| *x = 0.0);
        state.fill(&mut buf, 2);
        let tail = buf.iter().fold(0.0f32, |a, &s| a.max(s.abs()));
        assert!(tail < 1e-4, "release gate must close after note-off, tail peak={tail}");
    }

    /// An idle lane (factory drive/delay/reverb chain, no notes) must add
    /// nothing to the bus: no pedal dither leak while the gate is closed.
    #[test]
    fn idle_lane_stays_silent_with_factory_chain() {
        if !cfg!(facet_linked) { return; }
        let sr = 48_000u32;
        let mut state = AudioState::new(sr).expect("synth");
        state.clear();
        state.ensure_lanes(&[true], &|_| None);
        let mut buf = vec![0.0f32; 480 * 2];
        for _ in 0..20 {
            buf.iter_mut().for_each(|x| *x = 0.0);
            state.fill(&mut buf, 2);
            let peak = buf.iter().fold(0.0f32, |a, &s| a.max(s.abs()));
            assert!(peak < 1e-6, "idle lane must be silent, peak={peak}");
        }
    }

    /// Only requested slots get a lane; non-guitar track positions stay empty.
    #[test]
    fn ensure_lanes_only_builds_requested_slots() {
        if !cfg!(facet_linked) { return; }
        let sr = 48_000u32;
        let mut state = AudioState::new(sr).expect("synth");
        state.ensure_lanes(&[true, false], &|_| None);
        assert!(state.lane(0).is_some(), "guitar slot built");
        assert!(state.lane(1).is_none(), "non-guitar slot left empty");
        assert_eq!(state.lane_count(), 2);
    }

    /// Persistence semantics: a lane whose saved chain is an explicit empty
    /// list ("清空链" saved) must stay dry at build time, while a missing
    /// entry still falls back to the factory default chain.
    #[test]
    fn explicit_empty_chain_stays_dry_absent_uses_factory_chain() {
        if !cfg!(facet_linked) { return; }
        let sr = 48_000u32;
        let mut state = AudioState::new(sr).expect("synth");
        state.ensure_lanes(&[true, true], &|idx| if idx == 0 { Some(Vec::new()) } else { None });
        let l0 = state.lane(0).expect("lane 0");
        assert!(l0.lock().unwrap().pedals().is_empty(), "explicit empty chain must stay dry");
        let l1 = state.lane(1).expect("lane 1");
        assert!(!l1.lock().unwrap().pedals().is_empty(), "absent chain uses factory default");
    }

    /// Mixer CC7 volume / CC10 pan reach Facet lanes: the fader scales the
    /// post-chain lane output and pan moves it between channels (before this
    /// the mixer card did nothing for Facet tracks).
    #[test]
    fn lane_honours_mixer_volume_and_pan() {
        if !cfg!(facet_linked) { return; }
        fn run(cc7: i32, cc10: i32) -> (f64, f64) {
            let sr = 48_000u32;
            let mut state = AudioState::new(sr).expect("synth");
            state.clear();
            state.rt.volume.store(0.5f32.to_bits(), Ordering::Relaxed);
            state.ensure_lanes(&[true], &|_| Some(Vec::new()));
            let ev = |cmd: i32, d1: i32, d2: i32, at: f64, id: u64| MidiBatchEvent {
                channel: 0, command: cmd, data1: d1, data2: d2, at_secs: at, note_id: id, lane: 0,
            };
            state.schedule_batch(&[
                ev(0xB0, 7, cc7, 0.0, 0),
                ev(0xB0, 10, cc10, 0.0, 0),
                ev(0x90, 52, 100, 0.0, 1),
                ev(0x80, 52, 0, 0.3, 1),
            ]);
            let mut buf = vec![0.0f32; 480 * 2];
            let (mut sl, mut sr2) = (0.0f64, 0.0f64);
            let mut n = 0usize;
            for _ in 0..40 {
                buf.iter_mut().for_each(|x| *x = 0.0);
                state.fill(&mut buf, 2);
                for i in 0..480 {
                    let l = buf[i * 2] as f64;
                    let r = buf[i * 2 + 1] as f64;
                    sl += l * l;
                    sr2 += r * r;
                    n += 1;
                }
            }
            ((sl / n as f64).sqrt(), (sr2 / n as f64).sqrt())
        }
        let (l_full, r_full) = run(127, 64);
        let (l_half, r_half) = run(64, 64);
        let (l_left, r_left) = run(127, 0);
        eprintln!("full=({l_full:.4},{r_full:.4}) half=({l_half:.4},{r_half:.4}) left=({l_left:.4},{r_left:.4})");
        assert!((l_full - r_full).abs() < l_full * 0.01, "centre pan is symmetric");
        assert!((l_half / l_full - 64.0 / 127.0).abs() < 0.05, "CC7 scales lane volume");
        assert!(l_left > l_full * 1.2 && r_left < r_full * 0.05, "CC10 pans left");
    }
}
