//! Per-score mixer and viewing preferences persisted between sessions.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TrackSettings {
    pub realistic: Option<bool>,
    pub staff: crate::score::StaffView,
    pub program: u8,
    pub instrument: String,
    pub mute: bool,
    pub solo: bool,
    pub volume: f32,
    pub pan: f32,
}

impl Default for TrackSettings {
    fn default() -> Self {
        Self { realistic: None, staff: Default::default(), program: 0, instrument: String::new(), mute: false, solo: false, volume: 0.8, pan: 0.5 }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ScoreSettings {
    pub tracks: BTreeMap<usize, TrackSettings>,
    pub active_track: Option<usize>,
    pub zoom: Option<f32>,
    pub voice: Option<usize>,
}

/// One pedal unit's saved state, keyed by pack DLL stem (e.g. `PlumesDSP`).
/// `controls` are normalized knob values in the module's declared order.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PedalSettings {
    pub enabled: bool,
    pub controls: Vec<f32>,
}

impl Default for PedalSettings {
    fn default() -> Self {
        Self { enabled: true, controls: Vec::new() }
    }
}

/// Global app settings (not per-score): the physical-modeling guitar
/// (SONFORM: Facet) on/off switch, master smart-mix processor and the
/// WT-Duskboard pedal chain state.
/// Lives next to `scores` in the same preferences file; old files without
/// these fields load with defaults (Facet on, chain defaults).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppSettings {
    pub show_chords: bool,
    pub chord_diagrams: bool,
    pub recognize_chords: bool,
    pub metro_volume: f32,
    /// Master switch for the vendored Facet physical-modeling engine.
    /// Off: every track, electric guitars included, plays through the
    /// SoundFont (the original behavior).
    pub facet_enabled: bool,
    /// Master bus smart-mix assistant (adaptive loudness, tonal balance and
    /// gentle bass focus). Defaults on for a controlled, clear first listen.
    pub auto_mix: bool,
    pub auto_mix_amount: f32,
    /// Midrange overtone richness on the guitar DI, 0..=1.
    /// Default 0.55 emphasizes existing partials without changing pitch/notation.
    pub overtone_amount: f32,
    /// Short plectrum/finger-contact noise on explicit guitar attacks, 0..=1.
    /// Default 0.4 adds a controlled click before pedals and cabinet.
    pub pick_noise_amount: f32,
    /// Bright steel-string upper partials on the guitar DI, 0..=1.
    /// Default 0.5: clearly more shimmer than the warm physical model, with
    /// headroom to darken completely (0) or push the hardness further.
    pub steel_string_amount: f32,
    /// Facet bus gain compensation (the DI signal is quieter than SF2).
    pub facet_gain_db: f32,
    /// Post-note-off fade time in milliseconds. The engine lets released
    /// strings ring out at their natural decay; this gate shortens the tail
    /// so notes follow the written durations. 0 = follow the engine.
    pub facet_release_ms: f32,
    /// Saved pedal-chain state by DLL stem.
    pub pedals: BTreeMap<String, PedalSettings>,
    /// Ordered DLL stems per track lane (signal order), keyed by track
    /// index as a string ("0", "1", …). Missing lane = factory default
    /// (gate -> drive -> delay -> reverb). Supersedes the old single
    /// `pedal_chain` list, which `load()` presents as lane "0".
    #[serde(default)]
    pub pedal_chains: BTreeMap<String, Vec<String>>,
    /// Legacy single-chain order (pre-per-lane saves). Read-only migration
    /// source: folded into `pedal_chains["0"]` by `Preferences::migrate`.
    #[serde(default)]
    pub pedal_chain: Vec<String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            metro_volume: 0.75,
            show_chords: true,
            chord_diagrams: true,
            recognize_chords: false,
            facet_enabled: true,
            auto_mix: true,
            auto_mix_amount: 0.75,
            overtone_amount: 0.55,
            pick_noise_amount: 0.4,
            steel_string_amount: 0.5,
            facet_gain_db: 0.0,
            facet_release_ms: 90.0,
            pedals: BTreeMap::new(),
            pedal_chains: BTreeMap::new(),
            pedal_chain: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct TrackPedals {
    #[serde(default)]
    pub geoff: bool,
    #[serde(default)]
    pub slots: Vec<PedalSettings>,
    #[serde(default)]
    pub cabinet: crate::cabinet::Settings,
    pub order: Vec<String>,
    pub settings: BTreeMap<String, PedalSettings>,
}

pub type ScorePedals = BTreeMap<usize, TrackPedals>;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Preferences {
    /// Height of the scrollable track list in logical points. None fits up to four rows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mixer_height: Option<f32>,
    // Independent of the bounded recent mixer/view history.
    pub score_pedals: BTreeMap<String, ScorePedals>,
    pub linein_board: Option<TrackPedals>,
    pub linein_driver: Option<String>,
    pub scores: BTreeMap<String, ScoreSettings>,
    pub app: AppSettings,
}

pub fn score_key(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\")
}

pub fn preferences_file() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|p| PathBuf::from(p).join("Library/Application Support/GPStudio").join("preferences.json"))
}

pub fn load() -> Preferences {
    let Some(path) = preferences_file() else { return Preferences::default(); };
    let Ok(text) = std::fs::read_to_string(path) else { return Preferences::default(); };
    let mut prefs: Preferences = serde_json::from_str(&text).unwrap_or_default();
    prefs.migrate();
    prefs
}

impl Preferences {
    /// Fold the legacy single pedal chain into lane "0" (per-track chains
    /// supersede it). Idempotent; also keeps the serialized file slim by
    /// clearing the legacy field after migration.
    pub fn migrate(&mut self) {
        if self.app.pedal_chains.is_empty() && !self.app.pedal_chain.is_empty() {
            let old = std::mem::take(&mut self.app.pedal_chain);
            self.app.pedal_chains.insert("0".to_string(), old);
        }
    }
}

/// Upper bound on remembered scores. The file is rewritten wholesale on
/// every debounced save, so an unbounded history makes each save grow
/// without limit; 64 recent scores is far beyond any real working set.
pub const MAX_REMEMBERED_SCORES: usize = 64;

pub fn save(prefs: &Preferences) {
    let Some(path) = preferences_file() else { return; };
    if let Some(dir) = path.parent() { let _ = std::fs::create_dir_all(dir); }
    // Compact JSON: this file is machine-read only, and it is written whole
    // on every save, so pretty-printing is pure size/latency.
    if let Ok(text) = serde_json::to_string(prefs) {
        // Write to a sibling then replace, so a crash mid-save never truncates
        // the user's remembered mixer state.
        let temp = path.with_extension("json.tmp");
        if std::fs::write(&temp, text).is_ok() {
            let _ = std::fs::rename(&temp, &path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn score_settings_roundtrip_keeps_mixer_and_view_state() {
        let mut prefs = Preferences::default();
        let mut score = ScoreSettings { active_track: Some(2), zoom: Some(1.25), voice: Some(0), ..Default::default() };
        score.tracks.insert(2, TrackSettings { realistic: Some(false), staff: crate::score::StaffView::Dual, program: 30, instrument: "Distortion Guitar".into(), mute: true, solo: false, volume: 0.63, pan: 0.42 });
        prefs.scores.insert(score_key(Path::new(r"F:\tabs\demo.gp")), score.clone());
        let json = serde_json::to_string(&prefs).unwrap();
        let back: Preferences = serde_json::from_str(&json).unwrap();
        assert_eq!(back, prefs);
        let saved = &back.scores[&score_key(Path::new(r"F:\tabs\demo.gp"))];
        assert_eq!(saved.tracks[&2].program, 30);
        assert!(saved.tracks[&2].mute);
        // Multi-track visibility is session-only and always starts off; old
        // files carrying visible_tracks/visible still deserialize cleanly.
        assert_eq!(saved.active_track, Some(2));
    }

    #[test]
    fn app_settings_roundtrip_and_old_files_default() {
        // New shape: facet switch + pedal chain state survive a round-trip.
        let mut prefs = Preferences::default();
        prefs.app.metro_volume = 0.32;
        prefs.app.facet_enabled = false;
        prefs.linein_driver = Some("ASIO · KATANA".into());
        prefs.app.auto_mix = false;
        prefs.app.auto_mix_amount = 0.38;
        prefs.app.overtone_amount = 0.8;
        prefs.app.pick_noise_amount = 0.25;
        prefs.app.steel_string_amount = 0.65;
        prefs.app.facet_gain_db = 3.5;
        prefs.app.facet_release_ms = 40.0;
        prefs.app.pedals.insert(
            "PlumesDSP".into(),
            PedalSettings { enabled: false, controls: vec![0.7, 0.4, 0.0, 1.0] },
        );
        let json = serde_json::to_string(&prefs).unwrap();
        let back: Preferences = serde_json::from_str(&json).unwrap();
        assert_eq!(back, prefs);
        // Old files (no `app` field) load with Facet enabled and defaults.
        let old: Preferences = serde_json::from_str(r#"{"scores":{}}"#).unwrap();
        assert_eq!(old.app.metro_volume, 0.75);
        let legacy: ScoreSettings = serde_json::from_str(r#"{"staff":1,"tracks":{"0":{"program":0}}}"#).unwrap();
        assert_eq!(legacy.tracks[&0].staff, crate::score::StaffView::Auto);
        assert!(old.app.facet_enabled);
        assert_eq!(old.app.auto_mix_amount, 0.75);
        assert!(old.app.auto_mix, "smart mix defaults on for legacy preferences");
        assert!((old.app.overtone_amount - 0.55).abs() < 1e-6, "legacy preferences get the default overtone richness");
        assert!((old.app.pick_noise_amount - 0.4).abs() < 1e-6, "legacy preferences get the default pick noise");
        assert!((old.app.steel_string_amount - 0.5).abs() < 1e-6, "legacy preferences get the default steel-string sheen");
        assert_eq!(old.app.facet_release_ms, 90.0);
        assert!(old.app.pedals.is_empty());
    }

    #[test]
    fn older_or_partial_files_load_with_defaults() {
        let prefs: Preferences = serde_json::from_str(r#"{"scores":{"x":{"active_track":1,"visible_tracks":[1,2],"tracks":{"1":{"visible":true}}}}}"#).unwrap();
        let s = &prefs.scores["x"];
        assert_eq!(s.active_track, Some(1));
        assert_eq!(s.tracks.len(), 1, "legacy per-track settings still load");
        assert_eq!(s.tracks[&1].volume, 0.8, "missing fields use mixer defaults");
        assert_eq!(s.zoom, None);
    }
}
