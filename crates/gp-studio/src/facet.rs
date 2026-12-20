//! Rust wrapper over the vendored sonform-facet physical-modeling guitar
//! engine (see `cxx/facet_shim.{h,cpp}` and `cxx/facet/`).
//!
//! The engine models one six-string guitar: notes are assigned to strings by
//! channel (1-based in the Facet API) or addressed to an explicit string when
//! the score's string/fret is known. Rendering is mono; the host copies the
//! DI signal into both output channels (the routing layer in `audio.rs`
//! decides which channels feed this source, electric-guitar GM programs).
//!
//! AGPL note: the engine sources under `cxx/facet/` are AGPL-3.0-only.
//! Linking them into this binary makes the shipped binary subject to the
//! AGPL; see `cxx/facet/LICENSE.md`.

use gp_sound::{
    AudioBuffer, MidiEvent, MidiMessage, PrepareConfig, ProcessContext, SoundSource,
    SoundSourceError, SourceDescriptor,
};

#[cfg(facet_linked)]
mod ffi {
    use std::os::raw::{c_float, c_int};

    pub enum FacetHandle {}

    extern "C" {
        pub fn facet_create(sample_rate: f64) -> *mut FacetHandle;
        pub fn facet_set_tuning(h: *mut FacetHandle, string_index: c_int, open_midi: c_int);
        pub fn facet_set_legacy_sustain(h: *mut FacetHandle, enabled: c_int);
        pub fn facet_set_bend_range(h: *mut FacetHandle, semitones: c_int);
        pub fn facet_on(
            h: *mut FacetHandle,
            channel: c_int,
            note: c_int,
            velocity: c_float,
            target: c_int,
        ) -> c_int;
        pub fn facet_off(h: *mut FacetHandle, channel: c_int, note: c_int, release_velocity: c_float);
        pub fn facet_pitch_wheel(h: *mut FacetHandle, channel: c_int, value: c_int);
        pub fn facet_silence(h: *mut FacetHandle, channel: c_int);
        pub fn facet_render(h: *mut FacetHandle, out: *mut c_float, frames: c_int);
        pub fn facet_destroy(h: *mut FacetHandle);
    }
}

/// GP electric-guitar GM programs routed to Facet (clean / muted / overdrive /
/// distortion). Nylon, steel, jazz and harmonics keep the SoundFont, whose
/// sampled voices suit them better than a Tele DI model.
pub fn is_electric_guitar_program(program: u8) -> bool {
    matches!(program, 27..=30)
}

/// One Facet engine. Owns the C++ handle; `Send` so it can live on the audio
/// callback thread (the shim itself is not thread-safe, like any synth).
pub struct FacetSource {
    #[cfg(facet_linked)]
    handle: *mut ffi::FacetHandle,
    sample_rate: u32,
    /// Open-string MIDI notes per string (0 = lowest). Standard tuning by
    /// default; scores with alternate tunings override per track via
    /// [`FacetSource::set_tuning`] before playback.
    tuning: [i32; 6],
}

/// Standard tuning E2 A2 D3 G3 B3 E4.
pub const STANDARD_TUNING: [i32; 6] = [40, 45, 50, 55, 59, 64];

impl FacetSource {
    pub fn new(sample_rate: u32) -> Result<Self, SoundSourceError> {
        #[cfg(facet_linked)]
        {
            let handle = unsafe { ffi::facet_create(sample_rate as f64) };
            if handle.is_null() {
                return Err(SoundSourceError::new("facet_create failed (out of memory?)"));
            }
            // The score scheduler maps GPIF bends assuming ±12 semitones
            // (RPN 0 = 12); the engine ships defaulting to ±2, so match it.
            // Without this every bend comes out 1/6 as deep as written.
            unsafe {
                ffi::facet_set_bend_range(handle, crate::BEND_RANGE_SEMITONES.round() as i32);
            }
            Ok(Self { handle, sample_rate, tuning: STANDARD_TUNING })
        }
        #[cfg(not(facet_linked))]
        {
            let _ = sample_rate;
            Err(SoundSourceError::new("facet engine not linked (no C++ compiler at build time)"))
        }
    }

    /// Override one string's open note (0 = lowest). Applies to subsequent
    /// notes; already-ringing voices keep sounding (matching Facet's own
    /// `setStringTuning` behaviour, which retunes live voices).
    pub fn set_tuning(&mut self, string_index: usize, open_midi: i32) {
        if string_index >= 6 {
            return;
        }
        self.tuning[string_index] = open_midi;
        #[cfg(facet_linked)]
        unsafe {
            ffi::facet_set_tuning(self.handle, string_index as i32, open_midi);
        }
    }

    pub fn tuning(&self) -> [i32; 6] {
        self.tuning
    }
}

impl Drop for FacetSource {
    fn drop(&mut self) {
        #[cfg(facet_linked)]
        unsafe {
            if !self.handle.is_null() {
                ffi::facet_destroy(self.handle);
                self.handle = std::ptr::null_mut();
            }
        }
    }
}

// The engine is only ever touched from the owning thread (the audio
// callback), never shared; Send is required by the SoundSource contract.
unsafe impl Send for FacetSource {}

impl SoundSource for FacetSource {
    fn descriptor(&self) -> SourceDescriptor {
        SourceDescriptor {
            id: "external.sonform.facet",
            name: "SONFORM: Facet (physical modeling guitar)",
            vendor: "WTdusk",
            version: "0.4.6+vendored",
        }
    }

    fn prepare(&mut self, config: PrepareConfig) -> Result<(), SoundSourceError> {
        if config.sample_rate == 0 {
            return Err(SoundSourceError::new("bad sample rate"));
        }
        if config.sample_rate != self.sample_rate {
            return Err(SoundSourceError::new(format!(
                "facet engine was built for {} Hz, host requested {} Hz",
                self.sample_rate, config.sample_rate
            )));
        }
        Ok(())
    }

    fn reset(&mut self) {
        #[cfg(facet_linked)]
        unsafe {
            for ch in 1..=16 {
                ffi::facet_silence(self.handle, ch);
            }
        }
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
        #[cfg(facet_linked)]
        {
            // Render into the left half, then mirror to the right: Facet is a
            // mono pickup signal, stereo width comes from the host mix.
            let mut cursor = 0usize;
            for event in events {
                let offset = (event.sample_offset as usize).min(frames);
                if offset > cursor {
                    unsafe {
                        ffi::facet_render(self.handle, left[cursor..offset].as_mut_ptr(), (offset - cursor) as i32);
                    }
                    cursor = offset;
                }
                self.dispatch(&event.message);
            }
            if cursor < frames {
                unsafe {
                    ffi::facet_render(self.handle, left[cursor..frames].as_mut_ptr(), (frames - cursor) as i32);
                }
            }
            right.copy_from_slice(left);
        }
        #[cfg(not(facet_linked))]
        {
            let _ = events;
        }
        Ok(())
    }

    fn latency_frames(&self) -> u32 {
        0
    }
}

impl FacetSource {
    #[cfg(facet_linked)]
    fn dispatch(&mut self, message: &MidiMessage) {
        // Facet channels are 1-based; gp-sound channels are 0-based.
        unsafe {
            match *message {
                MidiMessage::NoteOn { channel, key, velocity, .. } => {
                    if velocity == 0 {
                        ffi::facet_off(self.handle, channel as i32 + 1, key as i32, 0.0);
                    } else {
                        ffi::facet_on(self.handle, channel as i32 + 1, key as i32, velocity as f32 / 127.0, -1);
                    }
                }
                MidiMessage::NoteOff { channel, key, velocity, .. } => {
                    ffi::facet_off(self.handle, channel as i32 + 1, key as i32, velocity as f32 / 127.0);
                }
                MidiMessage::PitchBend { channel, value } => {
                    ffi::facet_pitch_wheel(self.handle, channel as i32 + 1, value as i32);
                }
                MidiMessage::ControlChange { channel, controller: 123, .. } => {
                    ffi::facet_silence(self.handle, channel as i32 + 1);
                }
                _ => {}
            }
        }
    }

    #[cfg(not(facet_linked))]
    fn dispatch(&mut self, _message: &MidiMessage) {}
}

/// Match Facet Studio's -3 dB DI calibration before user input gain.
pub const FACET_DI_TRIM: f32 = 0.7079458;

/// Live-tunable Facet parameters, shared between the UI thread (settings /
/// editor writes) and the audio callback (reads each block). The callback
/// uses `try_lock` and keeps the last values when contended.
#[derive(Clone, Copy)]
pub struct FacetParams {
    pub enabled: bool,
    /// Input gain into the pedal chain (linear). Applied before the pedals
    /// along with [`FACET_DI_TRIM`], so raising it drives overdrive pedals
    /// harder instead of merely making the bus louder.
    pub gain_linear: f32,
    pub release_ms: f32,
}

impl Default for FacetParams {
    fn default() -> Self {
        Self { enabled: true, gain_linear: 1.0, release_ms: 90.0 }
    }
}

/// One Facet lane: a dedicated Facet engine instance plus its own pedal
/// chain, for one electric-guitar track. Lanes live behind
/// `Arc<Mutex<LaneEngine>>` in `AudioState`; the audio callback locks the
/// lane for the duration of its events' rendering and the UI locks it for
/// editor changes (load/add/remove/knobs). Contention is brief either way —
/// the callback `try_lock`s and skips the lane for one block if the UI is
/// mid-edit, which reads as a momentary dry patch, never a glitch train.
///
/// The release gate lives here: the physical engine lets a released string
/// ring at its natural decay, which reads as "the note outlasts its written
/// value", so once the lane's last held note releases the bus fades out
/// over the global `release_ms`; a fresh note-on cancels the fade.
pub struct LaneEngine {
    pub geoff: Option<crate::geoff::Player>,
    facet: FacetSource,
    pedals: crate::pedalhost::PedalChain,
    pub cabinet: crate::cabinet::Cabinet,
    /// Remaining fade samples once the release gate started; `u32::MAX`
    /// means "open" (a note is holding the gate open) and `0` means
    /// "closed" (silent until the next note-on). Starts closed so an idle
    /// lane passes no pedal dither or residue to the master bus.
    gate_left: u32,
    /// Lane notes currently held (note-on minus note-off, floored at 0).
    held_notes: i32,
    /// Track fader level from the mixer's CC7 (0..1, post-chain). The mixer
    /// card sends its volume this way; without it the fader did nothing to
    /// Facet tracks.
    volume: f32,
    /// Track pan from the mixer's CC10 (raw 0..127, 64 = exact centre,
    /// post-chain).
    pan_cc: f32,
    /// Zero-input blocks still to run through the chain after the gate
    /// closed, so delay/reverb tails decay to silence before the lane is
    /// suspended (otherwise a frozen tail would leak into the next note).
    flush_left: u32,
    mute_tail: bool,
    /// True while the lane is suspended: voices silenced, chain drained,
    /// output muted. Cleared by the next note event.
    idle: bool,
    /// Set by `reset()` (which has no sample rate): the next render silences
    /// the voices and starts the chain drain instead of playing audio.
    silence_pending: bool,
    /// Reused output scratch (no allocation on the audio thread).
    scratch_l: Vec<f32>,
    scratch_r: Vec<f32>,
    /// Small pre-drive cleanup used when a pedal chain is active.  Guitar
    /// DI low end makes nonlinear pedals generate muddy intermodulation on
    /// full strums, so trim it before the first pedal while leaving clean
    /// Facet/Geoff playback untouched.
    tighten_l: TightenFilter,
    tighten_r: TightenFilter,
    graphic_eq_l: GraphicEq,
    graphic_eq_r: GraphicEq,
}

#[derive(Clone, Copy, Default)]
struct TightenFilter {
    lp80: f32,
    lp120: f32,
    lp420: f32,
}

impl TightenFilter {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn process(&mut self, sample: f32, rate: f32) -> f32 {
        // One-pole low-pass sections keep this allocation-free and stable at
        // every supported sample rate.  The 120-420 Hz band is only reduced
        // by 1.1 dB, preserving the body while making picked attacks clearer.
        let a = |hz: f32| (-std::f32::consts::TAU * hz / rate).exp();
        self.lp80 = a(80.0) * self.lp80 + (1.0 - a(80.0)) * sample;
        self.lp120 = a(120.0) * self.lp120 + (1.0 - a(120.0)) * sample;
        self.lp420 = a(420.0) * self.lp420 + (1.0 - a(420.0)) * sample;
        sample - self.lp80 - 0.12 * (self.lp420 - self.lp120)
    }
}

/// Mild post-pedal power-amp compression.  A pedal chain by itself still
/// sounds like a processed DI because it has no power-stage response.  This
/// preserves low-level pick detail while rounding only the loudest attacks.
fn power_amp_sample(sample: f32) -> f32 {
    const DRIVE: f32 = 1.8;
    const MIX: f32 = 0.42;
    let saturated = (DRIVE * sample).tanh() / DRIVE;
    (sample * (1.0 - MIX) + saturated * MIX) * 1.045
}

const GRAPHIC_EQ_HZ: [f32; 7] = [80., 160., 315., 630., 1250., 2500., 5000.];

#[derive(Clone, Copy, Default)]
struct EqBand { b0: f32, b1: f32, b2: f32, a1: f32, a2: f32, z1: f32, z2: f32 }

impl EqBand {
    fn set(&mut self, hz: f32, db: f32, rate: f32) {
        let a = 10f32.powf(db / 40.);
        let w = std::f32::consts::TAU * hz / rate;
        let alpha = w.sin() / 2.;
        let c = w.cos();
        let d = 1. + alpha / a;
        self.b0 = (1. + alpha * a) / d;
        self.b1 = -2. * c / d;
        self.b2 = (1. - alpha * a) / d;
        self.a1 = -2. * c / d;
        self.a2 = (1. - alpha / a) / d;
    }
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

#[derive(Clone, Copy)]
struct GraphicEq { bands: [EqBand; 7], last: [f32; 7], rate: f32 }

impl Default for GraphicEq {
    fn default() -> Self { Self { bands: [EqBand::default(); 7], last: [f32::NAN; 7], rate: 0. } }
}

impl GraphicEq {
    fn process(&mut self, mut x: f32, gains: &[f32; 7], rate: f32) -> f32 {
        if self.rate != rate || self.last != *gains {
            self.rate = rate;
            self.last = *gains;
            for i in 0..7 { self.bands[i].set(GRAPHIC_EQ_HZ[i], gains[i].clamp(-12., 12.), rate); }
        }
        for band in &mut self.bands { x = band.process(x); }
        x
    }
    fn reset(&mut self) { for band in &mut self.bands { band.z1 = 0.; band.z2 = 0.; } }
}

impl LaneEngine {
    pub fn new(facet: FacetSource, pedals: crate::pedalhost::PedalChain) -> Self {
        Self {
            cabinet: crate::cabinet::Cabinet::new(facet.sample_rate, Default::default())
                .expect("built-in cabinet"),
            geoff: None,
            facet,
            pedals,
            gate_left: 0,
            held_notes: 0,
            volume: 1.0,
            pan_cc: 64.0,
            flush_left: 0,
            mute_tail: false,
            idle: true,
            silence_pending: false,
            scratch_l: Vec::with_capacity(16_384),
            scratch_r: Vec::with_capacity(16_384),
            tighten_l: TightenFilter::default(),
            tighten_r: TightenFilter::default(),
            graphic_eq_l: GraphicEq::default(),
            graphic_eq_r: GraphicEq::default(),
        }
    }

    pub fn pedals(&self) -> &crate::pedalhost::PedalChain {
        &self.pedals
    }

    pub fn pedals_mut(&mut self) -> &mut crate::pedalhost::PedalChain {
        &mut self.pedals
    }

    pub fn facet_mut(&mut self) -> &mut FacetSource {
        &mut self.facet
    }

    /// True while the lane is suspended (gate closed, chain drained):
    /// `render_into` with no new note events does no DSP work at all.
    pub fn is_idle(&self) -> bool {
        self.idle
    }

    fn tail_frames(&self, rate: f32) -> u32 {
        // 150 ms minimum lets nonlinear circuit states settle even when a
        // module declares a zero tail; the declared tail covers delay/reverb.
        let pedals = if self.pedals.is_empty() { 0. } else { self.pedals.tail_seconds().max(0.15) };
        ((pedals + self.cabinet.tail()) * rate.max(1.0)).ceil() as u32
    }

    /// Render one audio block for this lane, run the pedal chain, apply the
    /// release gate and add the result into `left`/`right`. `events` offsets
    /// are block-relative, sorted ascending; an idle lane whose gate is
    /// closed and whose pedal tail has drained returns immediately without
    /// touching the engine or the chain (the expensive path — one circuit
    /// model can cost several ms per 10 ms block).
    pub fn render_into(
        &mut self,
        events: &[MidiEvent],
        left: &mut [f32],
        right: &mut [f32],
        params: &FacetParams,
        master_gain: f32,
        context: &ProcessContext,
    ) -> Result<(), SoundSourceError> {
        let frames = left.len().min(right.len());
        if frames == 0 {
            return Ok(());
        }
        let has_note_event = events.iter().any(|e| {
            matches!(e.message, MidiMessage::NoteOn { velocity, .. } if velocity > 0)
                || matches!(e.message, MidiMessage::NoteOff { .. })
        });
        // Idle fast path: suspended lane, nothing but maybe fader/pan moves.
        if self.idle {
            if !has_note_event {
                for event in events {
                    match event.message {
                        MidiMessage::ControlChange { controller: 7, value, .. } => {
                            self.volume = (value as f32 / 127.0).clamp(0.0, 1.0);
                        }
                        MidiMessage::ControlChange { controller: 10, value, .. } => {
                            self.pan_cc = (value as f32).clamp(0.0, 127.0);
                        }
                        _ => {}
                    }
                }
                return Ok(());
            }
            self.idle = false;
            self.silence_pending = false;
            self.flush_left = 0;
        }
        let rate = context.sample_rate.max(1) as f32;
        // After a transport reset / disable: silence the strings (so their
        // frozen decay can never resume later) and prepare to drain the chain.
        if self.silence_pending {
            self.facet.reset();
            self.silence_pending = false;
            self.flush_left = if has_note_event { 0 } else { self.tail_frames(rate) };
        }
        if has_note_event {
            self.mute_tail = false;
        }
        // Mixer fader / pan changes apply to the whole block.
        for event in events {
            match event.message {
                MidiMessage::ControlChange { controller: 7, value, .. } => {
                    self.volume = (value as f32 / 127.0).clamp(0.0, 1.0);
                }
                MidiMessage::ControlChange { controller: 10, value, .. } => {
                    self.pan_cc = (value as f32).clamp(0.0, 127.0);
                }
                _ => {}
            }
        }
        // Closed gate with no notes this block: either drain the chain with
        // silent input, or (once drained) suspend the lane entirely.
        if self.gate_left == 0 && !has_note_event {
            if self.flush_left > 0 {
                let remaining = self.flush_left;
                self.flush_left = self.flush_left.saturating_sub(frames as u32);
                self.scratch_l.resize(frames, 0.0);
                self.scratch_r.resize(frames, 0.0);
                self.scratch_l[..frames].fill(0.0);
                self.scratch_r[..frames].fill(0.0);
                self.pedals.process_block(&mut self.scratch_l[..frames], &mut self.scratch_r[..frames]);
                self.cabinet.process(&mut self.scratch_l[..frames], &mut self.scratch_r[..frames]);
                if !self.mute_tail {
                    for i in 0..frames {
                        let fade = (remaining.saturating_sub(i as u32) as f32 / (rate * 0.02)).min(1.0);
                        self.scratch_l[i] *= fade;
                        self.scratch_r[i] *= fade;
                    }
                    self.mix(left, right, master_gain);
                }
            } else {
                self.flush_left = 0;
            }
            if self.flush_left == 0 && !self.idle {
                self.facet.reset();
                if let Some(player) = &mut self.geoff { *player = Default::default(); }
                self.idle = true;
            }
            return Ok(());
        }
        if has_note_event {
            self.flush_left = 0;
        }
        self.scratch_l.resize(frames, 0.0);
        self.scratch_r.resize(frames, 0.0);
        self.scratch_l[..frames].fill(0.0);
        self.scratch_r[..frames].fill(0.0);
        if let Some(player) = &mut self.geoff {
            player.process(events, &mut self.scratch_l[..frames], &mut self.scratch_r[..frames], rate);
        } else {
            self.facet.process(
                events,
                &mut AudioBuffer { left: &mut self.scratch_l[..frames], right: &mut self.scratch_r[..frames] },
                context,
            )?;
        }
        if !self.pedals.is_empty() {
            for i in 0..frames {
                self.scratch_l[i] = self.tighten_l.process(self.scratch_l[i], rate);
                self.scratch_r[i] = self.tighten_r.process(self.scratch_r[i], rate);
            }
        }
        // Instrument-level input into the pedal chain: calibrated DI trim
        // times the Facet gain setting (input trim, not output volume).
        let in_gain = FACET_DI_TRIM * params.gain_linear;
        for i in 0..frames {
            self.scratch_l[i] *= in_gain;
            self.scratch_r[i] *= in_gain;
        }
        // Release gate, sample-accurate against the note events' offsets:
        // note-on opens the gate at its offset; the last note-off starts the
        // linear fade at its offset; everything after the fade is zeroed.
        if self.gate_left != u32::MAX || has_note_event {
            let total = (params.release_ms / 1000.0 * rate).max(1.0);
            let mut ev_i = 0usize;
            let mut i = 0usize;
            while i < frames {
                while ev_i < events.len() && (events[ev_i].sample_offset as usize) <= i {
                    match events[ev_i].message {
                        MidiMessage::NoteOn { velocity, .. } if velocity > 0 => {
                            self.held_notes += 1;
                            self.gate_left = u32::MAX;
                        }
                        MidiMessage::NoteOff { .. } => {
                            self.held_notes = (self.held_notes - 1).max(0);
                            if self.held_notes == 0 && params.release_ms > 0.0 {
                                self.gate_left = ((params.release_ms / 1000.0 * rate) as u32).max(1);
                            }
                        }
                        _ => {}
                    }
                    ev_i += 1;
                }
                if self.gate_left != u32::MAX {
                    if self.gate_left == 0 {
                        self.scratch_l[i] = 0.0;
                        self.scratch_r[i] = 0.0;
                    } else {
                        let gain = self.gate_left as f32 / total;
                        self.scratch_l[i] *= gain;
                        self.scratch_r[i] *= gain;
                        self.gate_left -= 1;
                    }
                }
                i += 1;
            }
            // Defensive: events with offsets past the block still count.
            while ev_i < events.len() {
                match events[ev_i].message {
                    MidiMessage::NoteOn { velocity, .. } if velocity > 0 => {
                        self.held_notes += 1;
                        self.gate_left = u32::MAX;
                    }
                    MidiMessage::NoteOff { .. } => {
                        self.held_notes = (self.held_notes - 1).max(0);
                        if self.held_notes == 0 && params.release_ms > 0.0 {
                            self.gate_left = ((params.release_ms / 1000.0 * rate) as u32).max(1);
                        }
                    }
                    _ => {}
                }
                ev_i += 1;
            }
        }
        self.pedals.process_block(&mut self.scratch_l[..frames], &mut self.scratch_r[..frames]);
        if !self.pedals.is_empty() || self.cabinet.settings.eq.iter().any(|v| *v != 0.) {
            for i in 0..frames {
                let gains = &self.cabinet.settings.eq;
                self.scratch_l[i] = self.graphic_eq_l.process(self.scratch_l[i], gains, rate);
                self.scratch_r[i] = self.graphic_eq_r.process(self.scratch_r[i], gains, rate);
                if !self.pedals.is_empty() {
                    self.scratch_l[i] = power_amp_sample(self.scratch_l[i]);
                    self.scratch_r[i] = power_amp_sample(self.scratch_r[i]);
                }
            }
        }
        self.cabinet.process(&mut self.scratch_l[..frames], &mut self.scratch_r[..frames]);
        // The gate closed during this block: stop the strings now and start
        // draining the chain so the lane can suspend once it is silent.
        if self.gate_left == 0 && self.held_notes == 0 {
            self.facet.reset();
            self.flush_left = self.tail_frames(rate);
            if let Some(player) = &mut self.geoff { *player = Default::default(); }
            if self.flush_left == 0 {
                self.idle = true;
            }
        }
        self.mix(left, right, master_gain);
        Ok(())
    }

    fn mix(&self, left: &mut [f32], right: &mut [f32], master_gain: f32) {
        let frames = left.len().min(right.len());
        // Post-chain mixer fader + equal-power pan (unity at centre 64),
        // then the master volume.
        let p = ((self.pan_cc - 64.0) / 64.0).clamp(-1.0, 1.0);
        let angle = (p + 1.0) * std::f32::consts::FRAC_PI_4;
        let root2 = std::f32::consts::SQRT_2;
        let bus = master_gain * self.volume;
        let gl = bus * angle.cos() * root2;
        let gr = bus * angle.sin() * root2;
        for i in 0..frames {
            left[i] += self.scratch_l[i] * gl;
            right[i] += self.scratch_r[i] * gr;
        }
    }

    /// Silence every voice and close the gate (transport reset / disable).
    /// The next render drains the pedal chain while muted and then suspends
    /// the lane, so nothing stale can leak into the next note.
    pub fn reset(&mut self) {
        self.facet.reset();
        if let Some(player) = &mut self.geoff { *player = Default::default(); }
        self.cabinet.reset();
        self.tighten_l.reset();
        self.tighten_r.reset();
        self.graphic_eq_l.reset();
        self.graphic_eq_r.reset();
        self.held_notes = 0;
        self.gate_left = 0;
        self.flush_left = 0;
        self.idle = false;
        self.silence_pending = true;
        self.mute_tail = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn electric_programs_are_the_gm_guitar_subset() {
        for p in [27u8, 28, 29, 30] {
            assert!(is_electric_guitar_program(p), "GM {p} is electric guitar");
        }
        for p in [24u8, 25, 26, 31, 32, 0, 9] {
            assert!(!is_electric_guitar_program(p), "GM {p} stays on the SoundFont");
        }
    }

    #[cfg(facet_linked)]
    #[test]
    fn facet_renders_audible_finite_audio_for_an_open_string() {
        let mut src = FacetSource::new(48_000).expect("facet engine");
        src.prepare(PrepareConfig { sample_rate: 48_000, max_block_frames: 1024 }).unwrap();
        let mut left = [0.0f32; 1024];
        let mut right = [0.0f32; 1024];
        let ctx = ProcessContext { sample_rate: 48_000, transport_secs: 0.0, playing: true };
        {
            let mut out = AudioBuffer { left: &mut left, right: &mut right };
            src.process(
                &[MidiEvent::new(0, MidiMessage::NoteOn { channel: 0, key: 40, velocity: 100, note_id: Some(1) })],
                &mut out,
                &ctx,
            )
            .unwrap();
        }
        assert!(left.iter().all(|v| v.is_finite()), "no NaN/Inf in facet output");
        assert!(left.iter().any(|v| v.abs() > 1e-4), "open E2 must be audible");
        {
            let mut out = AudioBuffer { left: &mut left, right: &mut right };
            src.process(
                &[MidiEvent::new(0, MidiMessage::NoteOff { channel: 0, key: 40, velocity: 0, note_id: Some(1) })],
                &mut out,
                &ctx,
            )
            .unwrap();
        }
    }
}

