//! Host for WT-Duskboard "Pedal Pack" native DSP modules.
//!
//! A pedal pack is a Windows DLL exporting `pedal_native_get_api(abi)`
//! (ABI v1/v2, see the vendored spec in `cxx/`-adjacent docs and WTdusk's
//! `Source/PedalNativeAbi.h`): `create(sample_rate, max_frames)` returns an
//! opaque instance; `process(inst, inputs, outputs, frames, controls,
//! enabled)` runs one stereo block. Controls are normalized 0..=1 floats in
//! the order declared by the module's `control_roles` (matching `pack.json`).
//!
//! GP Studio applies one chain after the Facet guitar engine and before the
//! final mix: Facet emits a clean DI signal, so a drive -> delay -> reverb
//! chain is what makes it sound like a recorded guitar. Loading is lazy and
//! failure-tolerant: a missing/broken pack degrades to dry, never to silence.

use std::ffi::{c_char, c_float, c_int, c_uint, c_void};
use std::path::{Path, PathBuf};

/// ABI v1 function table (v2 appends `process_v2`/`read_display`).
#[repr(C)]
struct PedalApiV1 {
    abi_version: u32,
    control_count: u32,
    control_roles: *const *const c_char,
    tail_seconds: f64,
    create: unsafe extern "C" fn(f64, u32) -> *mut c_void,
    destroy: unsafe extern "C" fn(*mut c_void),
    process: unsafe extern "C" fn(
        *mut c_void,
        *const *const c_float,
        *mut *mut c_float,
        u32,
        *const c_float,
        u32,
    ),
}

#[repr(C)]
struct PedalApiV2 {
    base: PedalApiV1,
    process_v2: unsafe extern "C" fn(
        *mut c_void,
        *const *const c_float,
        *mut *mut c_float,
        u32,
        *const c_float,
        u32,
        *const PedalHostContext,
    ),
    read_display: unsafe extern "C" fn(*mut c_void, *mut PedalDisplayState) -> u32,
}

#[repr(C)]
pub(crate) struct PedalHostContext {
    size: u32,
    bpm: f64,
    time_sig_num: i32,
    time_sig_den: i32,
    is_playing: u32,
    is_recording: u32,
    ppq_position: f64,
    bar_start_ppq: f64,
}

#[repr(C)]
struct PedalDisplayState {
    size: u32,
    mode: u32,
    flags: u32,
    value_primary: f32,
    value_secondary: f32,
    reference_hz: f32,
    midi_note: i32,
    text: [u8; 32],
    subtext: [u8; 32],
}

type GetApiFn = unsafe extern "C" fn(u32) -> *const PedalApiV1;

/// One loaded pedal-pack instance in a chain.
pub struct PedalUnit {
    _library: libloading::Library,
    api: *const PedalApiV1,
    api_v2: Option<*const PedalApiV2>,
    instance: *mut c_void,
    /// Realtime gain-staged replacement for the few native circuit solvers
    /// that are too slow for 128-frame live monitoring. The native ABI is still
    /// queried for role names so the editor/preset format stays identical.
    fast: Option<crate::fast_pedal::BuiltinDirt>,
    controls: Vec<f32>,
    roles: Vec<String>,
    enabled: bool,
    name: String,
    /// Module-declared ringing time after silence (seconds), used to decide
    /// how long to flush a chain before suspending it while idle.
    tail_seconds: f32,
}

// The engine instance is only touched from the audio thread that owns the
// chain; the struct must be movable into AudioState like any SoundSource.
unsafe impl Send for PedalUnit {}

impl PedalUnit {
    /// Load `dll` and create an instance at `sample_rate`. `controls` are
    /// normalized values in `control_roles` order; missing entries default
    /// to 0.5, values are clamped to 0..=1.
    pub fn load(dll: &Path, sample_rate: u32, max_frames: u32, controls: &[f32]) -> Result<Self, String> {
        let library = unsafe { libloading::Library::new(dll) }
            .map_err(|e| format!("加载踏板 DLL {} 失败：{e}", dll.display()))?;
        let get_api: libloading::Symbol<GetApiFn> = unsafe { library.get(b"pedal_native_get_api") }
            .map_err(|e| format!("{} 未导出 pedal_native_get_api：{e}", dll.display()))?;
        let mut api = unsafe { get_api(2) };
        if api.is_null() {
            api = unsafe { get_api(1) };
        }
        if api.is_null() {
            return Err(format!("{} 未返回 ABI≤2 的 API 表", dll.display()));
        }
        let (abi_version, control_count, tail_seconds) = unsafe {
            ((*api).abi_version, (*api).control_count, (*api).tail_seconds)
        };
        if !(1..=2).contains(&abi_version) || control_count == 0 || control_count > 32 || !tail_seconds.is_finite() {
            return Err(format!(
                "{} 的 API 表无效（abi={abi_version}, controls={control_count}, tail={tail_seconds}）",
                dll.display()
            ));
        }
        let role_ptrs = unsafe { std::slice::from_raw_parts((*api).control_roles, control_count as usize) };
        let mut roles = Vec::with_capacity(control_count as usize);
        for &p in role_ptrs {
            if p.is_null() {
                return Err(format!("{} 的 control_roles[{ }]] 为空", dll.display(), roles.len()));
            }
            roles.push(unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned());
        }
        let instance = unsafe { ((*api).create)(sample_rate as f64, max_frames) };
        if instance.is_null() {
            return Err(format!("{} 的 create() 返回空实例", dll.display()));
        }
        let mut normalized = vec![0.5f32; control_count as usize];
        for (i, &v) in controls.iter().enumerate() {
            if i < normalized.len() {
                normalized[i] = v.clamp(0.0, 1.0);
            }
        }
        let api_v2 = (abi_version == 2).then_some(api as *const PedalApiV2);
        let name = dll.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "pedal".into());
        let fast = crate::fast_pedal::DirtKind::for_stem(&name)
            .map(|kind| crate::fast_pedal::BuiltinDirt::new(kind, sample_rate as f32));
        Ok(Self { _library: library, api, api_v2, instance, fast, controls: normalized, roles, enabled: true, name, tail_seconds: tail_seconds.max(0.0) as f32 })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn tail_seconds(&self) -> f32 {
        self.tail_seconds
    }

    /// True when this unit processes with the gain-staged realtime model.
    pub fn realtime_optimized(&self) -> bool {
        self.fast.is_some()
    }

    pub fn roles(&self) -> &[String] {
        &self.roles
    }

    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Set a normalized control by role name (e.g. "gain"). Unknown roles are
    /// ignored — the host tolerates per-pack schemas.
    pub fn set_control(&mut self, role: &str, normalized: f32) {
        if let Some(i) = self.roles.iter().position(|r| r == role) {
            self.controls[i] = normalized.clamp(0.0, 1.0);
        }
    }

    /// Current normalized control values, in `roles()` order.
    pub fn controls(&self) -> &[f32] {
        &self.controls
    }

    /// Read an ABI-v2 pedal's display (currently used by the Chromatic Tuner).
    /// The driver publishes its display through atomics, so polling this from
    /// the UI thread is safe while the audio worker processes the instance.
    pub fn read_display(&self) -> Option<PedalDisplayInfo> {
        let v2 = self.api_v2?;
        let mut raw = PedalDisplayState {
            size: std::mem::size_of::<PedalDisplayState>() as u32,
            mode: 0, flags: 0, value_primary: 0.0, value_secondary: 0.0,
            reference_hz: 0.0, midi_note: -1, text: [0; 32], subtext: [0; 32],
        };
        let ok = unsafe { ((*v2).read_display)(self.instance, &mut raw) };
        if ok == 0 { return None; }
        let decode = |bytes: &[u8; 32]| {
            let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
            String::from_utf8_lossy(&bytes[..end]).trim().to_string()
        };
        Some(PedalDisplayInfo {
            valid: raw.flags & 1 != 0,
            muted: raw.flags & 2 != 0,
            in_tune: raw.flags & 4 != 0,
            cents: raw.value_primary,
            hz: raw.value_secondary,
            reference_hz: raw.reference_hz,
            midi_note: raw.midi_note,
            text: decode(&raw.text),
            subtext: decode(&raw.subtext),
        })
    }

    /// Set a control by index (clamped). Out-of-range indices are ignored.
    pub fn set_control_at(&mut self, index: usize, normalized: f32) {
        if let Some(slot) = self.controls.get_mut(index) {
            *slot = normalized.clamp(0.0, 1.0);
        }
    }

    /// Process one stereo block in place. When disabled the module is told
    /// `enabled=0` (its contract: return dry plus continuing tails).
    pub fn process_block(&mut self, left: &mut [f32], right: &mut [f32], host: Option<&PedalHostContext>) {
        let frames = left.len().min(right.len());
        if frames == 0 || self.instance.is_null() {
            return;
        }
        if let Some(fast) = self.fast.as_mut() {
            fast.process_block(&mut left[..frames], &mut right[..frames], &self.roles, &self.controls, self.enabled);
            return;
        }
        // Native drives require distinct input/output and short DSP blocks.
        for (l, r) in left[..frames].chunks_mut(128).zip(right[..frames].chunks_mut(128)) {
            self.process_quantum(l, r, host);
        }
    }

    fn process_quantum(&mut self, left: &mut [f32], right: &mut [f32], host: Option<&PedalHostContext>) {
        let frames = left.len();
        let mut input = [[0.0f32; 128]; 2];
        input[0][..frames].copy_from_slice(left);
        input[1][..frames].copy_from_slice(right);
        let inputs: [*const c_float; 2] = [input[0].as_ptr(), input[1].as_ptr()];
        let mut outputs: [*mut c_float; 2] = [left.as_mut_ptr(), right.as_mut_ptr()];
        let enabled = self.enabled as u32;
        unsafe {
            if let (Some(v2), Some(ctx)) = (self.api_v2, host) {
                ((*v2).process_v2)(
                    self.instance,
                    inputs.as_ptr(),
                    outputs.as_mut_ptr(),
                    frames as u32,
                    self.controls.as_ptr(),
                    enabled,
                    ctx,
                );
            } else {
                ((*self.api).process)(
                    self.instance,
                    inputs.as_ptr(),
                    outputs.as_mut_ptr(),
                    frames as u32,
                    self.controls.as_ptr(),
                    enabled,
                );
            }
        }
        let _ = &mut outputs;
    }
}

impl Drop for PedalUnit {
    fn drop(&mut self) {
        unsafe {
            if !self.instance.is_null() {
                ((*self.api).destroy)(self.instance);
                self.instance = std::ptr::null_mut();
            }
        }
    }
}

/// UI-facing snapshot of one pedal unit.
#[derive(Clone, Debug)]
pub struct PedalDisplayInfo {
    pub valid: bool,
    pub muted: bool,
    pub in_tune: bool,
    pub cents: f32,
    pub hz: f32,
    pub reference_hz: f32,
    pub midi_note: i32,
    pub text: String,
    pub subtext: String,
}

pub struct PedalUiState {
    pub name: String,
    pub enabled: bool,
    /// True when this drive uses the gain-staged realtime DSP instead of the
    /// native circuit-solver timing path.
    pub realtime_optimized: bool,
    pub roles: Vec<String>,
    pub controls: Vec<f32>,
    /// Live device display for ABI-v2 pedals such as the Chromatic Tuner.
    pub display: Option<PedalDisplayInfo>,
}

/// A serial pedal chain applied to the Facet guitar bus.
pub struct PedalChain {
    units: Vec<PedalUnit>,
}

impl PedalChain {
    pub fn new() -> Self {
        Self { units: Vec::new() }
    }

    pub fn is_empty(&self) -> bool {
        self.units.is_empty()
    }

    pub fn len(&self) -> usize {
        self.units.len()
    }

    pub fn units(&self) -> &[PedalUnit] {
        &self.units
    }

    /// Load a chain from DLL paths (controls default 0.5). Bad entries are
    /// skipped with a warning to stderr; the chain degrades gracefully.
    pub fn from_dlls(dlls: &[PathBuf], sample_rate: u32, max_frames: u32) -> Self {
        let mut chain = Self::new();
        for dll in dlls {
            match PedalUnit::load(dll, sample_rate, max_frames, &[]) {
                Ok(unit) => {
                    eprintln!("[pedalhost] loaded {} (controls: {})", unit.name(), unit.roles().join(", "));
                    chain.units.push(unit);
                }
                Err(e) => eprintln!("[pedalhost] skip {}: {e}", dll.display()),
            }
        }
        chain
    }

    /// Process one stereo block through every unit in order.
    pub fn process_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        // Refresh the (optional) v2 host context each block; pedals that
        // need BPM/transport get playing=true, 120 BPM fallback.
        let ctx = PedalHostContext {
            size: std::mem::size_of::<PedalHostContext>() as u32,
            bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            is_playing: 1,
            is_recording: 0,
            ppq_position: 0.0,
            bar_start_ppq: 0.0,
        };
        let ctx_ref = &ctx;
        for unit in &mut self.units {
            unit.process_block(left, right, Some(ctx_ref));
        }
    }

    /// Names of loaded units (for UI/debug).
    pub fn names(&self) -> Vec<String> {
        self.units.iter().map(|u| u.name().to_string()).collect()
    }

    /// Upper bound on how long the chain can keep ringing after its input
    /// stops: the sum of the modules' declared tails, capped at 12 s.
    pub fn tail_seconds(&self) -> f32 {
        let sum: f32 = self.units.iter().map(|u| u.tail_seconds()).sum();
        sum.clamp(0.0, 12.0)
    }

    /// Snapshot the chain as UI/persistence state: (DLL stem, enabled,
    /// normalized controls) per unit.
    pub fn snapshot(&self) -> Vec<(String, bool, Vec<f32>)> {
        self.units
            .iter()
            .map(|u| (u.name().to_string(), u.is_enabled(), u.controls().to_vec()))
            .collect()
    }

    /// Apply saved state: for each unit, `settings[name]` (if present) sets
    /// enabled + controls (role order from the module wins; short saved
    /// vectors leave later knobs at their current values).
    pub fn apply_settings(&mut self, settings: &std::collections::BTreeMap<String, crate::preferences::PedalSettings>) {
        for unit in &mut self.units {
            if let Some(saved) = settings.get(unit.name()) {
                unit.set_enabled(saved.enabled);
                for (i, &v) in saved.controls.iter().enumerate() {
                    unit.set_control_at(i, v);
                }
            }
        }
    }

    /// Mutable unit access for the editor UI (index must be < len).
    pub fn unit_mut(&mut self, index: usize) -> Option<&mut PedalUnit> {
        self.units.get_mut(index)
    }

    /// Seed every unit's knobs/switches from its pack.json declared
    /// defaults (matching by DLL stem). Units not found are left alone.
    pub fn apply_pack_defaults(&mut self, packs: &[PackDef]) {
        for i in 0..self.units.len() {
            let name = self.units[i].name().to_string();
            if let Some(def) = packs.iter().find(|p| p.stem == name) {
                for (ci, c) in def.controls.iter().enumerate() {
                    self.units[i].set_control_at(ci, c.default_norm);
                }
            }
        }
    }

    /// Append a freshly loaded unit at the chain tail.
    pub fn push_unit(&mut self, unit: PedalUnit) {
        self.units.push(unit);
    }

    /// Remove the unit at `index` (destroying it). Returns false if absent.
    pub fn remove_unit(&mut self, index: usize) -> bool {
        if index < self.units.len() {
            self.units.remove(index);
            true
        } else {
            false
        }
    }

    /// Move the live instance without rebuilding its DSP state.
    pub fn move_unit(&mut self, index: usize, to: usize) -> bool {
        let n = self.units.len();
        if index >= n || to >= n || index == to {
            return false;
        }
        let unit = self.units.remove(index);
        self.units.insert(to, unit);
        true
    }

    /// DLL stems in chain order (persistence key for the ordered chain).
    pub fn stems(&self) -> Vec<String> {
        self.units.iter().map(|u| u.name().to_string()).collect()
    }

    /// UI snapshot (names/roles/values), cheap enough for a per-frame editor.
    pub fn ui_snapshot(&self) -> Vec<PedalUiState> {
        self.units
            .iter()
            .map(|u| PedalUiState {
                name: u.name().to_string(),
                enabled: u.is_enabled(),
                realtime_optimized: u.realtime_optimized(),
                roles: u.roles().to_vec(),
                controls: u.controls().to_vec(),
                display: u.read_display(),
            })
            .collect()
    }
}

/// Default prototype chain: the factory drive + delay + reverb packs that
/// give the Facet DI a recorded-guitar sound. Located by walking up from the
/// repo root looking for `Pedal Pack/<Name>/runtime/windows-x64/*.dll`.
pub fn default_chain_dir() -> Option<PathBuf> {
    // GP_STUDIO_PEDAL_DIR wins (explicit user install of WT-Duskboard).
    if let Ok(d) = std::env::var("GP_STUDIO_PEDAL_DIR") {
        let p = PathBuf::from(d);
        if p.is_dir() {
            return Some(p);
        }
    }
    // Prototyping checkout used while developing this integration.
    let proto = PathBuf::from("E:/facet-proto/WT-Duskboard/Pedal Pack");
    if proto.is_dir() {
        return Some(proto);
    }
    None
}

const DEFAULT_CHAIN: &[&str] = &["Noise Gate", "Snow Pile OD", "Tidelight Delay", "Shoreveil Reverb Pack"];

/// DLL stems of the factory default chain, resolved from a pack scan
/// (folder names in `DEFAULT_CHAIN` → their DLL stems).
pub fn default_chain_stems(packs: &[PackDef]) -> Vec<String> {
    // Map by display/folder: PackDef has no folder field, so match on the
    // known DLL stems of the four default packs directly.
    //
    // The drive slot is Snow Pile OD (DunesDSP) rather than Airflow OD
    // (PlumesDSP): both are EQD-style multi-voice overdrives, but the Plumes
    // circuit model costs ~2.7 ms per 10 ms audio block in CPU alone (27% of
    // a core *per lane*), so a multi-guitar score with the old default chain
    // starved the audio callback and stuttered. Dunes measures ~0.16 ms.
    const STEMS: &[&str] = &["NoiseGateDSP", "DunesDSP", "TidelightDSP", "ShoreveilDSP"];
    STEMS
        .iter()
        .filter(|s| packs.iter().any(|p| &p.stem == *s))
        .map(|s| s.to_string())
        .collect()
}

/// One knob/switch declared in `pack.json`'s `native.controls`.
#[derive(Clone, Debug)]
pub struct ControlDef {
    /// Role id matching the DLL's `control_roles` order.
    pub id: String,
    /// Human label ("Gain", "Level", "Mode"…).
    pub name: String,
    /// `knob` or `switch`.
    pub kind: String,
    /// Switch choices (mode labels), empty for knobs.
    pub choices: Vec<String>,
    /// `default` from `pack.json` normalized to 0..1 (knob: linear in
    /// min..max; switch: default index over choices-1). Used to seed new
    /// chains instead of a flat 0.5, so e.g. Noise Gate starts at its
    /// declared -50 dB rather than -45 dB and delay/reverb at their
    /// declared mix levels.
    pub default_norm: f32,
}

/// One hardware point from `visual/visual.json`'s `hardware` array: a knob,
/// toggle or switch drawn at normalized `(x, y)` on the panel artwork.
#[derive(Clone, Debug)]
pub struct HardwarePoint {
    /// Control id this point drives (matches `ControlDef::id`).
    pub id: String,
    /// Normalized panel coordinates (0..1 across width/height).
    pub x: f32,
    pub y: f32,
    /// Diameter as a fraction of panel width.
    pub size: f32,
    /// `default` knob, `toggle3` three-way switch, `led`, `footswitch`…
    pub style: String,
}

/// One discoverable pedal pack in the WT-Duskboard install.
#[derive(Clone, Debug)]
pub struct PackDef {
    /// DLL file stem (e.g. `PlumesDSP`) — the persistence key. For packs
    /// without a DLL this is the folder name.
    pub stem: String,
    /// Display name from `pack.json`.
    pub display_name: String,
    /// `pack.json` `id`.
    pub id: String,
    /// Effect categories (`effect_types`).
    pub effect_types: Vec<String>,
    /// `\"native\"` DLL, when the pack ships one (IR/NAM loaders are
    /// host-builtins in WT-Duskboard and report `None` here).
    pub dll: Option<PathBuf>,
    /// Panel artwork PNG (`thumbnail.png`), when shipped.
    pub thumbnail: Option<PathBuf>,
    /// Declared controls in DLL role order.
    pub controls: Vec<ControlDef>,
    /// Panel hardware geometry (knob/toggle positions), when shipped.
    pub hardware: Vec<HardwarePoint>,
    pub visual: std::sync::Arc<serde_json::Value>,
    pub artwork: PathBuf,
}

/// Scan `root` (the `Pedal Pack` directory) for installable packs.
pub fn scan_packs(root: &Path) -> Vec<PackDef> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else { return out };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let meta = std::fs::read_to_string(dir.join("pack.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
        let get_str = |key: &str| -> String {
            meta.as_ref()
                .and_then(|m| m.get(key))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        };
        let effect_types: Vec<String> = meta
            .as_ref()
            .and_then(|m| m.get("effect_types"))
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        let dll = std::fs::read_dir(dir.join("runtime/windows-x64"))
            .ok()
            .and_then(|mut it| {
                it.find_map(|e| e.ok().map(|e| e.path()).filter(|p| p.extension().map(|x| x == "dll").unwrap_or(false)))
            });
        let folder = dir.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let stem = dll
            .as_ref()
            .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
            .unwrap_or_else(|| folder.clone());
        let display_name = {
            let n = get_str("name");
            if n.is_empty() { folder.clone() } else { n }
        };
        // Panel artwork + declared controls (pack.json) and hardware
        // geometry (visual/visual.json) drive the pedalboard editor.
        let thumbnail = {
            let p = meta.as_ref().and_then(|m| m.get("image")).and_then(|v| v.as_str());
            match p {
                Some(rel) if !rel.is_empty() => {
                    let full = dir.join(rel);
                    full.exists().then_some(full)
                }
                _ => {
                    let full = dir.join("thumbnail.png");
                    full.exists().then_some(full)
                }
            }
        };
        let controls: Vec<ControlDef> = meta
            .as_ref()
            .and_then(|m| m.get("native"))
            .and_then(|n| n.get("controls"))
            .and_then(|c| c.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|c| {
                        let id = c.get("id").and_then(|v| v.as_str())?.to_string();
                        let kind = c.get("type").and_then(|v| v.as_str()).unwrap_or("knob").to_string();
                        let choices: Vec<String> = c
                            .get("choices")
                            .and_then(|v| v.as_array())
                            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                            .unwrap_or_default();
                        let default_norm = if kind == "knob" {
                            let lo = c.get("min").and_then(|v| v.as_f64());
                            let hi = c.get("max").and_then(|v| v.as_f64());
                            let def = c.get("default").and_then(|v| v.as_f64());
                            match (lo, hi, def) {
                                (Some(lo), Some(hi), Some(d)) if hi > lo => {
                                    (((d - lo) / (hi - lo)) as f32).clamp(0.0, 1.0)
                                }
                                _ => 0.5,
                            }
                        } else {
                            // Switch: default is a choice index.
                            let def = c.get("default").and_then(|v| v.as_f64()).unwrap_or(0.0);
                            let steps = (choices.len().saturating_sub(1)).max(1) as f64;
                            ((def / steps) as f32).clamp(0.0, 1.0)
                        };
                        let name = c.get("name").and_then(|v| v.as_str()).unwrap_or(&id).to_string();
                        // Seed from the Pack's declared default. In particular,
                        // Level/Volume/Output are already expressed in the
                        // Pack's normalized range; overriding them with a
                        // blanket 30% silently buried drives, fuzzes and boosts.
                        Some(ControlDef {
                            name,
                            kind,
                            choices,
                            default_norm,
                            id,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let visual: serde_json::Value = std::fs::read_to_string(dir.join("visual/visual.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .unwrap_or_default();
        let artwork = dir.join("visual/artwork.svg");
        let hardware: Vec<HardwarePoint> = visual.get("hardware").cloned()
            .and_then(|h| h.as_array().cloned())
            .map(|arr| {
                arr.iter()
                    .filter_map(|h| {
                        let id = h.get("id").and_then(|v| v.as_str())?.to_string();
                        let pos = h.get("position")?.as_array()?;
                        let x = pos.first()?.as_f64()? as f32;
                        let y = pos.get(1)?.as_f64()? as f32;
                        Some(HardwarePoint {
                            size: h.get("size").and_then(|v| v.as_f64()).unwrap_or(0.25) as f32,
                            style: h.get("style").and_then(|v| v.as_str()).unwrap_or("default").to_string(),
                            id,
                            x,
                            y,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.push(PackDef { stem, display_name, id: get_str("id"), effect_types, dll, thumbnail, controls, hardware, visual: visual.into(), artwork });
    }
    out.sort_by(|a, b| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()));
    out
}

/// Build the chain from the pack directory: `order` lists DLL stems in
/// signal order (the persisted user chain); `None` falls back to the
/// prototype default (gate -> drive -> delay -> reverb). Unknown stems are
/// skipped. Returns an empty chain when no packs are found.
pub fn load_chain(sample_rate: u32, max_frames: u32, order: Option<&[String]>) -> (PedalChain, Vec<PackDef>) {
    let Some(root) = default_chain_dir() else {
        eprintln!("[pedalhost] no pedal pack directory found; Facet plays dry");
        return (PedalChain::new(), Vec::new());
    };
    let packs = scan_packs(&root);
    let by_stem: std::collections::HashMap<&str, &PackDef> = packs.iter().map(|p| (p.stem.as_str(), p)).collect();
    let stems: Vec<String> = match order {
        Some(existing) if !existing.is_empty() => existing.to_vec(),
        _ => DEFAULT_CHAIN
            .iter()
            .filter_map(|folder| {
                let dir = root.join(folder).join("runtime/windows-x64");
                std::fs::read_dir(&dir).ok().and_then(|mut it| {
                    it.find_map(|e| e.ok().map(|e| e.path()).filter(|p| p.extension().map(|x| x == "dll").unwrap_or(false)))
                })
            })
            .filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
            .collect(),
    };
    let mut dlls = Vec::new();
    for stem in &stems {
        if let Some(def) = by_stem.get(stem.as_str()) {
            if let Some(dll) = &def.dll {
                dlls.push(dll.clone());
            } else {
                eprintln!("[pedalhost] skip {stem}: pack has no native DLL (host builtin)");
            }
        } else {
            eprintln!("[pedalhost] skip {stem}: not found in {root:?}");
        }
    }
    (PedalChain::from_dlls(&dlls, sample_rate, max_frames), packs)
}

/// Backwards-compatible wrapper: default prototype chain, packs discarded.
pub fn load_default_chain(sample_rate: u32, max_frames: u32) -> PedalChain {
    load_chain(sample_rate, max_frames, None).0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack_root() -> Option<PathBuf> {
        default_chain_dir()
    }

    #[test]
    fn load_airflow_and_process_a_block() {
        let Some(root) = pack_root() else {
            eprintln!("skipping pedalhost test: no pack dir");
            return;
        };
        let dll = root.join("Airflow OD/runtime/windows-x64/PlumesDSP.dll");
        if !dll.exists() {
            eprintln!("skipping pedalhost test: {dll:?} missing");
            return;
        }
        let mut unit = PedalUnit::load(&dll, 48_000, 512, &[0.5, 0.5, 0.5, 0.0]).expect("load PlumesDSP");
        assert!(!unit.roles().is_empty());
        let mut l = vec![0.0f32; 512];
        let mut r = vec![0.0f32; 512];
        for (i, v) in l.iter_mut().enumerate() {
            let s = ((i as f32) * 0.014).sin() * 0.5;
            *v = s;
        }
        r.copy_from_slice(&l);
        unit.process_block(&mut l, &mut r, None);
        assert!(l.iter().all(|v| v.is_finite()), "pedal output must stay finite");
        assert!(l.iter().any(|v| v.abs() > 1e-6), "pedal must pass audio");
    }

    #[test]
    fn missing_dll_is_an_error_not_a_panic() {
        let err = PedalUnit::load(Path::new("Z:/definitely/not/here.dll"), 48_000, 64, &[]);
        assert!(err.is_err());
    }
}



#[cfg(test)]
mod probe_tmp {
    use super::*;
    use gp_sound::SoundSource;
    use crate::facet::FacetSource;
    use gp_sound::{AudioBuffer, MidiEvent, MidiMessage, PrepareConfig, ProcessContext};

    fn facet_signal(n: usize) -> Vec<f32> {
        let sr = 48_000u32;
        let mut f = FacetSource::new(sr).unwrap();
        f.prepare(PrepareConfig { sample_rate: sr, max_block_frames: 4096 }).unwrap();
        let mut l = vec![0.0f32; n];
        let mut r = vec![0.0f32; n];
        let off_at = (n as u32).saturating_sub(4800);
        let ev = vec![
            MidiEvent::new(0, MidiMessage::NoteOn { channel: 0, key: 52, velocity: 100, note_id: Some(1) }),
            MidiEvent::new(off_at, MidiMessage::NoteOff { channel: 0, key: 52, velocity: 0, note_id: Some(1) }),
        ];
        let ctx = ProcessContext { sample_rate: sr, transport_secs: 0.0, playing: true };
        f.process(&ev, &mut AudioBuffer { left: &mut l, right: &mut r }, &ctx).unwrap();
        l
    }

    fn run(dll: &Path, defaults: &[f32], input: &[f32], chunk: usize, in_place: bool) -> Vec<f32> {
        let mut u = PedalUnit::load(dll, 48_000, 16_384, defaults).expect("load");
        let mut out = Vec::with_capacity(input.len());
        let mut i = 0usize;
        while i < input.len() {
            let n = chunk.min(input.len() - i);
            let mut l = vec![0.0f32; n];
            let mut r = vec![0.0f32; n];
            if in_place {
                l.copy_from_slice(&input[i..i + n]);
                r.copy_from_slice(&input[i..i + n]);
                let inputs: [*const f32; 2] = [l.as_ptr(), r.as_ptr()];
                let mut outputs: [*mut f32; 2] = [l.as_mut_ptr(), r.as_mut_ptr()];
                unsafe {
                    ((*u.api).process)(u.instance, inputs.as_ptr(), outputs.as_mut_ptr(), n as u32, u.controls.as_ptr(), 1);
                }
            } else {
                let src = vec![0.0f32; n]; // zero input placeholder, overwritten below
                drop(src);
                let inp = &input[i..i + n];
                let inputs: [*const f32; 2] = [inp.as_ptr(), inp.as_ptr()];
                let mut outputs: [*mut f32; 2] = [l.as_mut_ptr(), r.as_mut_ptr()];
                unsafe {
                    ((*u.api).process)(u.instance, inputs.as_ptr(), outputs.as_mut_ptr(), n as u32, u.controls.as_ptr(), 1);
                }
            }
            out.extend_from_slice(&l);
            i += n;
        }
        out
    }

    fn maxdiff(a: &[f32], b: &[f32]) -> f32 {
        a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max)
    }

    #[test]
    fn probe_pedal_block_and_inplace() {
        let root = default_chain_dir().expect("pack dir");
        let packs = scan_packs(&root);
        let input: Vec<f32> = facet_signal(12_000).iter().map(|x| x * 0.25).collect();
        let stems = ["PlumesDSP", "Ts808DSP", "CentaurDSP", "DunesDSP", "BluesDriverDSP", "PalisadesDSP", "JanRayDSP", "MuffDSP", "OdrDSP", "RatDSP", "Od3DSP", "Sd1DSP", "Tr2DSP", "ArrowsDSP"];
        for stem in stems {
            let Some(def) = packs.iter().find(|p| p.stem == stem) else { continue };
            let Some(dll) = &def.dll else { continue };
            let defaults: Vec<f32> = def.controls.iter().map(|c| c.default_norm).collect();
            let inplace480 = run(dll, &defaults, &input, 480, true);
            let oop480 = run(dll, &defaults, &input, 480, false);
            let oop128 = run(dll, &defaults, &input, 128, false);
            let inplace128 = run(dll, &defaults, &input, 128, true);
            // Zero-input self-noise
            let zeros = vec![0.0f32; 24_000];
            let noise = run(dll, &defaults, &zeros, 480, false);
            let n_peak = noise.iter().fold(0.0f32, |a, &s| a.max(s.abs()));
            let n_rms = (noise.iter().map(|&s| (s as f64) * (s as f64)).sum::<f64>() / noise.len() as f64).sqrt();
            let n_dc: f64 = noise.iter().map(|&s| s as f64).sum::<f64>() / noise.len() as f64;
            let sig_peak = oop480.iter().fold(0.0f32, |a, &s| a.max(s.abs()));
            let sig_rms = (oop480.iter().map(|&s| (s as f64) * (s as f64)).sum::<f64>() / oop480.len() as f64).sqrt();
            eprintln!(
                "{stem:16} diff(inplace480, oop480)={:.2e} diff(oop480,oop128)={:.2e} diff(inplace128,oop128)={:.2e} | zero-noise peak={n_peak:.4} rms={n_rms:.5} dc={n_dc:.5} | signal peak={sig_peak:.3} rms={sig_rms:.3}",
                maxdiff(&inplace480, &oop480),
                maxdiff(&oop480, &oop128),
                maxdiff(&inplace128, &oop128),
            );
        }
    }
}
