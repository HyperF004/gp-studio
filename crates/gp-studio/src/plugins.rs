//! Plugin panel state for GP Studio.
//!
//! The sidebar's plugin section is driven entirely by this module: it finds the
//! `plugins/` directories, keeps one `PluginHost` per root, merges the results
//! into a single de-duplicated list, and remembers the report that the last
//! command produced so the floating window is not rebuilt every frame.

use std::path::PathBuf;

use gp_plugin_api::{DocumentInfo, Report, TrackInfo};
use gp_plugin_host::PluginHost;

use crate::score::{LoadedDoc, TrackAudio};

/// One plugin as shown in the sidebar, plus where the host can find it.
pub struct PluginEntry {
    /// Index into [`PluginPanel::hosts`].
    host: usize,
    pub id: String,
    pub name: String,
    pub version: String,
    pub state: String,
    pub ready: bool,
    pub commands: Vec<String>,
}

/// A report captured from a plugin, kept until the user closes the window.
pub struct PluginReport {
    pub title: String,
    pub subtitle: String,
    pub sections: Vec<(String, Vec<String>)>,
}

impl PluginReport {
    pub fn new(plugin: &str, command: &str, report: Report) -> Self {
        let subtitle = format!("{plugin} · {}", command_label(command));
        let title = if report.title.trim().is_empty() { subtitle.clone() } else { report.title };
        Self {
            title,
            subtitle,
            sections: report.sections.into_iter().map(|s| (s.heading, s.lines)).collect(),
        }
    }
}

/// Display name for a plugin command.
pub fn command_label(command: &str) -> &str {
    match command {
        "analyze" => "分析",
        other => other,
    }
}

/// Candidate plugin directories: next to the executable first, then the
/// current working directory. Duplicates (and the same directory reached
/// twice) are dropped so a plugin is never loaded from the same path twice.
pub fn plugin_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            roots.push(dir.join("plugins"));
        }
    }
    roots.push(PathBuf::from("plugins"));
    dedupe_roots(roots)
}

fn dedupe_roots(roots: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut out: Vec<PathBuf> = Vec::new();
    for root in roots {
        let key = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        out.push(root);
    }
    out
}

/// Sidebar plugin state: hosts, merged entries and the last report.
pub struct PluginPanel {
    hosts: Vec<PluginHost>,
    pub entries: Vec<PluginEntry>,
    /// Last invocation failure, rendered in red under the plugin list.
    pub error: Option<String>,
    pub report: Option<PluginReport>,
    pub report_open: bool,
    /// In-flight background scan. `PluginHost::scan` calls into each DLL's
    /// `abi_version`/`manifest` handshake synchronously with no timeout, so
    /// a hung plugin would otherwise freeze startup (first frame) and every
    /// manual rescan. The scan now runs on a worker; `poll_scan` installs
    /// the result. `true` while a scan is pending.
    scanning: bool,
    scan_rx: Option<std::sync::mpsc::Receiver<Vec<PluginHost>>>,
}

impl PluginPanel {
    pub fn new() -> Self {
        let mut panel = Self::blank();
        panel.reload();
        panel
    }

    fn blank() -> Self {
        Self {
            hosts: Vec::new(),
            entries: Vec::new(),
            error: None,
            report: None,
            report_open: false,
            scanning: false,
            scan_rx: None,
        }
    }

    /// Whether a background scan is currently running (panel shows a busy
    /// state and disables rescan).
    pub fn is_scanning(&self) -> bool {
        self.scanning
    }

    /// Rescan every candidate root *on a worker thread*. Missing directories
    /// are simply skipped, so a machine without plugins shows an empty panel
    /// instead of an error. A scan already in flight is not duplicated.
    pub fn reload(&mut self) {
        if self.scanning {
            return;
        }
        let roots = plugin_roots();
        let (tx, rx) = std::sync::mpsc::channel::<Vec<PluginHost>>();
        std::thread::Builder::new()
            .name("gp-plugin-scan".into())
            .spawn(move || {
                let mut hosts = Vec::new();
                for root in &roots {
                    if root.is_dir() {
                        hosts.push(PluginHost::scan(root));
                    }
                }
                let _ = tx.send(hosts);
            })
            .expect("spawn plugin scan");
        self.scan_rx = Some(rx);
        self.scanning = true;
        self.error = None;
    }

    /// Install a finished background scan. Called once per frame.
    pub fn poll_scan(&mut self) {
        if !self.scanning {
            return;
        }
        let done = self
            .scan_rx
            .as_ref()
            .and_then(|rx| rx.try_recv().ok());
        if let Some(hosts) = done {
            self.hosts = hosts;
            self.rebuild_entries();
            self.scanning = false;
            self.scan_rx = None;
        }
    }

    #[allow(dead_code)] // synchronous path retained for tests; UI scans run on a worker
    fn scan(&mut self, roots: &[PathBuf]) {
        self.hosts.clear();
        for root in roots {
            if !root.is_dir() {
                continue;
            }
            self.hosts.push(PluginHost::scan(root));
        }
        self.rebuild_entries();
    }

    /// Flatten the per-root hosts into one list, first id wins.
    fn rebuild_entries(&mut self) {
        self.entries.clear();
        let mut seen: Vec<String> = Vec::new();
        for (host_index, host) in self.hosts.iter().enumerate() {
            for plugin in host.plugins() {
                let id = plugin.id().to_string();
                if seen.iter().any(|s| *s == id) {
                    continue;
                }
                seen.push(id.clone());
                self.entries.push(PluginEntry {
                    host: host_index,
                    id,
                    name: plugin.manifest.name.clone(),
                    version: plugin.manifest.version.clone(),
                    state: plugin.state.label().to_string(),
                    ready: plugin.state.is_ready(),
                    commands: plugin.manifest.commands.clone(),
                });
            }
        }
    }

    /// Call one command on the plugin at `entry`. Errors are normal values: a
    /// broken plugin must never take the UI down with it.
    pub fn invoke(&mut self, entry: usize, command: &str, document: Option<DocumentInfo>) -> Result<Report, String> {
        let (host_index, id) = match self.entries.get(entry) {
            Some(e) => (e.host, e.id.clone()),
            None => return Err("插件已不在列表中".to_string()),
        };
        let host = match self.hosts.get_mut(host_index) {
            Some(h) => h,
            None => return Err("插件宿主不可用".to_string()),
        };
        let result = host.invoke(&id, command, document, serde_json::Value::Null);
        // A failed call may have faulted the plugin; refresh the badge text.
        self.rebuild_entries();
        result
    }
}

/// Project the open score into the stable plugin contract.
pub fn document_info(doc: &LoadedDoc, track_names: &[String]) -> DocumentInfo {
    let tracks = doc
        .tracks_audio
        .iter()
        .enumerate()
        .map(|(i, audio)| {
            let name = track_names
                .get(i)
                .or_else(|| doc.info.tracks.get(i))
                .cloned()
                .unwrap_or_else(|| format!("轨道 {}", i + 1));
            track_info(&name, audio)
        })
        .collect();
    DocumentInfo {
        title: doc.info.title.clone(),
        artist: doc.info.artist.clone(),
        format: doc.info.format.clone(),
        path: doc.info.path.display().to_string(),
        bars: doc.info.bars,
        tracks,
        duration_sec: doc.timeline.total_sec,
        tempo_changes: doc.timeline.stops.len(),
    }
}

/// Per-track statistics handed to plugins. `TrackPitch` carries only the bend
/// articulation (palm mute, HOPO, tap and let-ring are folded into velocity and
/// duration while the audio is built), so those counts stay at zero.
pub fn track_info(name: &str, audio: &TrackAudio) -> TrackInfo {
    let mut note_count = 0usize;
    let mut bend_count = 0usize;
    let mut pitch_min: Option<i32> = None;
    let mut pitch_max: Option<i32> = None;
    for note in audio.notes.iter() {
        for pitch in &note.pitches {
            note_count += 1;
            pitch_min = Some(pitch_min.map_or(pitch.midi, |m: i32| m.min(pitch.midi)));
            pitch_max = Some(pitch_max.map_or(pitch.midi, |m: i32| m.max(pitch.midi)));
            if pitch.bend.is_some() {
                bend_count += 1;
            }
        }
    }
    TrackInfo {
        name: name.to_string(),
        instrument: audio.instrument.clone(),
        program: Some(audio.program as i32),
        drum: audio.drum,
        note_count,
        pitch_min,
        pitch_max,
        bend_count,
        palm_mute_count: 0,
        hopo_count: 0,
        tap_count: 0,
        let_ring_count: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    use crate::score::{TrackNote, TrackPitch};

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gp-studio-plugins-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_plugin(root: &Path, dir: &str, id: &str) {
        let d = root.join(dir);
        std::fs::create_dir_all(&d).unwrap();
        let body = format!(
            r#"{{"id":"{id}","name":"Demo","version":"1.2.3","api":1,"library":"missing.dll","commands":["analyze"]}}"#
        );
        std::fs::write(d.join("plugin.json"), body).unwrap();
    }

    #[test]
    fn empty_or_missing_plugin_directories_are_not_errors() {
        let root = temp_root("empty");
        let mut panel = PluginPanel::blank();
        panel.scan(&[root.clone(), root.join("absent")]);
        assert!(panel.entries.is_empty());
        assert!(panel.error.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn scanning_merges_roots_and_dedupes_by_manifest_id() {
        let primary = temp_root("primary");
        let fallback = temp_root("fallback");
        write_plugin(&primary, "demo", "studio.gp.demo");
        write_plugin(&fallback, "demo", "studio.gp.demo");
        write_plugin(&fallback, "extra", "studio.gp.extra");
        let mut panel = PluginPanel::blank();
        panel.scan(&[primary.clone(), fallback.clone()]);
        let ids: Vec<&str> = panel.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, vec!["studio.gp.demo", "studio.gp.extra"]);
        // The library file is missing, so both entries are reported as unusable
        // instead of being called.
        assert!(panel.entries.iter().all(|e| !e.ready));
        assert_eq!(panel.entries[0].state, "不可用");
        assert_eq!(panel.entries[0].version, "1.2.3");
        assert_eq!(panel.entries[0].commands, vec!["analyze".to_string()]);
        let err = panel.invoke(0, "analyze", None).unwrap_err();
        assert!(err.contains("不可用"), "unexpected error: {err}");
        assert!(panel.invoke(9, "analyze", None).is_err());
        let _ = std::fs::remove_dir_all(&primary);
        let _ = std::fs::remove_dir_all(&fallback);
    }

    #[test]
    fn roots_are_unique_even_when_listed_twice() {
        let cwd = std::env::current_dir().unwrap();
        let roots = dedupe_roots(vec![cwd.clone(), cwd.clone(), cwd.join("plugins")]);
        assert_eq!(roots.len(), 2);
    }

    #[test]
    fn command_labels_translate_known_commands() {
        assert_eq!(command_label("analyze"), "分析");
        assert_eq!(command_label("practice"), "practice");
    }

    fn pitch(midi: i32, bend: Option<gp_render::model::BendData>) -> TrackPitch {
        TrackPitch {expression:Default::default(), guitar: Default::default(), midi, velocity: 1.0, bend, beat_sec: 0.5, dead: false, vibrato: Default::default(), trill: None, tremolo: None, arpeggio: None, pick_stroke: None }
    }

    #[test]
    fn track_info_counts_pitches_and_bends() {
        let bend = gp_render::model::BendData {
            origin: 0.0,
            middle: 100.0,
            dest: 100.0,
            origin_offset: 0.0,
            middle_offset1: 25.0,
            middle_offset2: 25.0,
            dest_offset: 100.0,
        };
        let audio = TrackAudio {
            notes: vec![
                TrackNote { start: 0.0, dur: 0.5, pitches: vec![pitch(40, None), pitch(52, None)] },
                TrackNote { start: 0.5, dur: 0.5, pitches: vec![pitch(76, Some(bend))] },
            ].into(),
            program: 30,
            drum: false,
            instrument: "Distortion Guitar".to_string(),
        };
        let info = track_info("Lead", &audio);
        assert_eq!(info.name, "Lead");
        assert_eq!(info.note_count, 3);
        assert_eq!(info.pitch_min, Some(40));
        assert_eq!(info.pitch_max, Some(76));
        assert_eq!(info.bend_count, 1);
        assert_eq!(info.palm_mute_count, 0);
        assert_eq!(info.hopo_count, 0);
        assert_eq!(info.tap_count, 0);
        assert_eq!(info.let_ring_count, 0);
        assert_eq!(info.program, Some(30));
        assert!(!info.drum);
        assert_eq!(info.instrument, "Distortion Guitar");
    }

    #[test]
    fn empty_track_reports_no_pitch_range() {
        let audio = TrackAudio { notes: Default::default(), program: 0, drum: true, instrument: "Drum Kit".into() };
        let info = track_info("Kit", &audio);
        assert_eq!(info.note_count, 0);
        assert_eq!(info.pitch_min, None);
        assert_eq!(info.pitch_max, None);
        assert!(info.drum);
    }
}
