//! Per-score mixer and viewing preferences persisted between sessions.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TrackSettings {
    pub program: u8,
    pub instrument: String,
    pub mute: bool,
    pub solo: bool,
    pub volume: f32,
    pub pan: f32,
}

impl Default for TrackSettings {
    fn default() -> Self {
        Self { program: 0, instrument: String::new(), mute: false, solo: false, volume: 0.8, pan: 0.5 }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ScoreSettings {
    pub tracks: BTreeMap<usize, TrackSettings>,
    pub active_track: Option<usize>,
    pub zoom: Option<f32>,
    /// 0 auto, 1 tab, 2 notation.
    pub staff: Option<usize>,
    pub voice: Option<usize>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Preferences {
    pub scores: BTreeMap<String, ScoreSettings>,
}

pub fn score_key(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\")
}

pub fn preferences_file() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("GPStudio").join("preferences.json"))
}

pub fn load() -> Preferences {
    let Some(path) = preferences_file() else { return Preferences::default(); };
    let Ok(text) = std::fs::read_to_string(path) else { return Preferences::default(); };
    serde_json::from_str::<Preferences>(&text).unwrap_or_default()
}

pub fn save(prefs: &Preferences) {
    let Some(path) = preferences_file() else { return; };
    if let Some(dir) = path.parent() { let _ = std::fs::create_dir_all(dir); }
    if let Ok(text) = serde_json::to_string_pretty(prefs) {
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
        let mut score = ScoreSettings { active_track: Some(2), zoom: Some(1.25), staff: Some(1), voice: Some(0), ..Default::default() };
        score.tracks.insert(2, TrackSettings { program: 30, instrument: "Distortion Guitar".into(), mute: true, solo: false, volume: 0.63, pan: 0.42 });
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
    fn older_or_partial_files_load_with_defaults() {
        let prefs: Preferences = serde_json::from_str(r#"{"scores":{"x":{"active_track":1,"visible_tracks":[1,2],"tracks":{"1":{"visible":true}}}}}"#).unwrap();
        let s = &prefs.scores["x"];
        assert_eq!(s.active_track, Some(1));
        assert_eq!(s.tracks.len(), 1, "legacy per-track settings still load");
        assert_eq!(s.tracks[&1].volume, 0.8, "missing fields use mixer defaults");
        assert_eq!(s.zoom, None);
    }
}
