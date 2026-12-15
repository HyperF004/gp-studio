//! Stable, language-neutral data contract for GP Studio plugins.
//!
//! A plugin is a native shared library exposing four C symbols
//! (`gp_plugin_abi_version`, `gp_plugin_manifest`, `gp_plugin_invoke`,
//! `gp_plugin_free_string`). Everything crossing the boundary is UTF-8 JSON
//! described by the types in this crate, so plugins can be written in Rust,
//! C, C++, Zig, Python (via ctypes) or anything else that can export symbols
//! and build a JSON string.
//!
//! The host never trusts plugin output blindly: [crate] callers validate the
//! ABI version, deserialize responses, and cap text sizes before display.

use serde::{Deserialize, Serialize};

/// Version of the plugin ABI. Bumped whenever the C symbol set or the JSON
/// contract changes in a breaking way. The host refuses plugins whose declared
/// version differs.
pub const ABI_VERSION: u32 = 1;

/// Name of the manifest file inside a plugin directory.
pub const MANIFEST_FILE: &str = "plugin.json";

/// C symbol names, in one place so host and SDKs cannot drift.
pub mod symbols {
    pub const ABI_VERSION: &[u8] = b"gp_plugin_abi_version\0";
    pub const MANIFEST: &[u8] = b"gp_plugin_manifest\0";
    pub const INVOKE: &[u8] = b"gp_plugin_invoke\0";
    pub const FREE_STRING: &[u8] = b"gp_plugin_free_string\0";
}

/// One installed plugin, as declared in `plugin.json`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginManifest {
    /// Stable reverse-DNS style id, e.g. `studio.gp.tuner`.
    pub id: String,
    pub name: String,
    pub version: String,
    /// ABI version the plugin was built against.
    pub api: u32,
    /// Shared library file name inside the plugin directory.
    pub library: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    /// Commands the plugin accepts. The host only offers these.
    #[serde(default)]
    pub commands: Vec<String>,
}

impl PluginManifest {
    /// Validate ids and library paths before the host touches the filesystem.
    pub fn validate(&self) -> Result<(), String> {
        if self.id.is_empty() || self.id.len() > 96 {
            return Err("id 不能为空且不超过 96 个字符".into());
        }
        if !self
            .id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        {
            return Err(format!("id 只能包含字母、数字、'.' '-' '_'：{}", self.id));
        }
        if self.api != ABI_VERSION {
            return Err(format!("插件 ABI {} 与宿主 {ABI_VERSION} 不一致", self.api));
        }
        if self.library.is_empty() || self.library.contains("..") || self.library.contains('/') {
            return Err("library 必须是插件目录内的单个文件名".into());
        }
        if self.commands.is_empty() {
            return Err("插件至少需要声明一个 command".into());
        }
        Ok(())
    }
}

/// Everything the host knows about the currently open score, handed to plugins.
///
/// This is a deliberately small, stable projection: plugins get statistics and
/// metadata, not the entire internal model, so the contract survives renderer
/// refactors.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct DocumentInfo {
    pub title: String,
    pub artist: String,
    pub format: String,
    pub path: String,
    pub bars: usize,
    pub tracks: Vec<TrackInfo>,
    /// Total playing time in seconds, when the host knows it.
    #[serde(default)]
    pub duration_sec: f64,
    /// Metronome stops / tempo changes.
    #[serde(default)]
    pub tempo_changes: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TrackInfo {
    pub name: String,
    pub instrument: String,
    /// General MIDI program number (0-127), if known.
    #[serde(default)]
    pub program: Option<i32>,
    pub drum: bool,
    pub note_count: usize,
    pub pitch_min: Option<i32>,
    pub pitch_max: Option<i32>,
    /// Count of notes carrying each articulation.
    #[serde(default)]
    pub bend_count: usize,
    #[serde(default)]
    pub palm_mute_count: usize,
    #[serde(default)]
    pub hopo_count: usize,
    #[serde(default)]
    pub tap_count: usize,
    #[serde(default)]
    pub let_ring_count: usize,
}

/// Request payload for `gp_plugin_invoke`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InvokeRequest {
    pub api: u32,
    pub command: String,
    #[serde(default)]
    pub document: Option<DocumentInfo>,
    /// Opaque per-invocation options supplied by the user (free form JSON).
    #[serde(default)]
    pub options: serde_json::Value,
}

impl InvokeRequest {
    pub fn new(command: impl Into<String>, document: Option<DocumentInfo>) -> Self {
        Self {
            api: ABI_VERSION,
            command: command.into(),
            document,
            options: serde_json::Value::Null,
        }
    }
}

/// Response payload for `gp_plugin_invoke`.
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct InvokeResponse {
    pub ok: bool,
    #[serde(default)]
    pub error: Option<String>,
    /// Human-readable report; the host renders this in the plugin panel.
    #[serde(default)]
    pub report: Option<Report>,
    /// Optional machine-readable result for future host features.
    #[serde(default)]
    pub data: serde_json::Value,
}

impl InvokeResponse {
    pub fn failure(message: impl Into<String>) -> Self {
        Self { ok: false, error: Some(message.into()), report: None, data: serde_json::Value::Null }
    }

    pub fn report(report: Report) -> Self {
        Self { ok: true, error: None, report: Some(report), data: serde_json::Value::Null }
    }
}

/// A simple, structured, plain-text report.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Report {
    pub title: String,
    #[serde(default)]
    pub sections: Vec<Section>,
}

impl Report {
    pub fn new(title: impl Into<String>) -> Self {
        Self { title: title.into(), sections: Vec::new() }
    }

    pub fn section(mut self, heading: impl Into<String>, lines: impl IntoIterator<Item = String>) -> Self {
        self.sections.push(Section { heading: heading.into(), lines: lines.into_iter().collect() });
        self
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Section {
    pub heading: String,
    #[serde(default)]
    pub lines: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> PluginManifest {
        PluginManifest {
            id: "studio.gp.example".into(),
            name: "Example".into(),
            version: "0.1.0".into(),
            api: ABI_VERSION,
            library: "gp_example.dll".into(),
            description: String::new(),
            author: String::new(),
            commands: vec!["analyze".into()],
        }
    }

    #[test]
    fn manifest_validation_rejects_bad_ids_versions_and_paths() {
        assert!(manifest().validate().is_ok());

        let mut bad_id = manifest();
        bad_id.id = "studio gp".into();
        assert!(bad_id.validate().is_err());

        let mut bad_api = manifest();
        bad_api.api = ABI_VERSION + 1;
        assert!(bad_api.validate().unwrap_err().contains("ABI"));

        let mut traversal = manifest();
        traversal.library = "../evil.dll".into();
        assert!(traversal.validate().is_err());

        let mut no_commands = manifest();
        no_commands.commands.clear();
        assert!(no_commands.validate().is_err());
    }

    #[test]
    fn request_and_response_round_trip_as_json() {
        let doc = DocumentInfo {
            title: "Song".into(),
            artist: "Artist".into(),
            format: "GPX".into(),
            path: "song.gpx".into(),
            bars: 12,
            tracks: vec![TrackInfo {
                name: "Lead".into(),
                instrument: "Clean Guitar".into(),
                program: Some(27),
                drum: false,
                note_count: 42,
                pitch_min: Some(40),
                pitch_max: Some(76),
                bend_count: 2,
                palm_mute_count: 1,
                hopo_count: 3,
                tap_count: 0,
                let_ring_count: 1,
            }],
            duration_sec: 61.5,
            tempo_changes: 1,
        };
        let req = InvokeRequest::new("analyze", Some(doc));
        let json = serde_json::to_string(&req).unwrap();
        let back: InvokeRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(back.command, "analyze");
        assert_eq!(back.document.unwrap().tracks[0].note_count, 42);

        let report = Report::new("Stats").section("Overview", ["notes: 42".to_string()]);
        let resp = InvokeResponse::report(report);
        let json = serde_json::to_string(&resp).unwrap();
        let back: InvokeResponse = serde_json::from_str(&json).unwrap();
        assert!(back.ok);
        assert_eq!(back.report.unwrap().sections[0].lines[0], "notes: 42");

        let err = InvokeResponse::failure("boom");
        assert!(!serde_json::from_str::<InvokeResponse>(&serde_json::to_string(&err).unwrap()).unwrap().ok);
    }

    #[test]
    fn manifest_json_tolerates_missing_optional_fields() {
        let m: PluginManifest = serde_json::from_str(
            r#"{"id":"a.b","name":"A","version":"1","api":1,"library":"a.dll","commands":["x"]}"#,
        )
        .unwrap();
        assert_eq!(m.description, "");
        assert_eq!(m.commands, vec!["x".to_string()]);
    }
}
