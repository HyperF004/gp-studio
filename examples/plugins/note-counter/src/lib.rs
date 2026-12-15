//! Example GP Studio plugin.
//!
//! Shows the full shape of a plugin: manifest, one command, a structured
//! report, and the `export_plugin!` macro that emits the C ABI.

use gp_plugin_sdk::{
    export_plugin, fallible, InvokeRequest, InvokeResponse, Plugin, PluginManifest, Report,
    ABI_VERSION,
};

struct NoteCounter;

impl NoteCounter {
    fn analyze(&self, request: &InvokeRequest) -> Result<Report, String> {
        let doc = request
            .document
            .as_ref()
            .ok_or_else(|| "请先打开一个乐谱".to_string())?;

        let mut total_notes = 0usize;
        let mut total_bend = 0usize;
        let mut total_mute = 0usize;
        let mut total_hopo = 0usize;
        let mut total_tap = 0usize;

        let mut tracks: Vec<(String, Vec<String>)> = Vec::new();
        for track in &doc.tracks {
            total_notes += track.note_count;
            total_bend += track.bend_count;
            total_mute += track.palm_mute_count;
            total_hopo += track.hopo_count;
            total_tap += track.tap_count;

            let range = match (track.pitch_min, track.pitch_max) {
                (Some(lo), Some(hi)) => format!("{lo}–{hi}"),
                _ => "未知".to_string(),
            };
            let mut lines = vec![
                format!("音符：{}", track.note_count),
                format!("音域：{range}"),
                format!("音色：{}", track.instrument),
            ];
            let arts: Vec<String> = [
                (track.bend_count, "推弦"),
                (track.palm_mute_count, "闷音"),
                (track.hopo_count, "击勾弦"),
                (track.tap_count, "点弦"),
                (track.let_ring_count, "延音"),
            ]
            .into_iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, label)| format!("{label} {n}"))
            .collect();
            if !arts.is_empty() {
                lines.push(format!("技巧：{}", arts.join(" · ")));
            }
            tracks.push((track.name.clone(), lines));
        }

        let mut report = Report::new(format!("{} · 音符统计", doc.title));
        report = report.section(
            "概览",
            [
                format!("{} · {}", doc.artist, doc.format),
                format!("{} 小节 · {} 轨 · 共 {} 个音符", doc.bars, doc.tracks.len(), total_notes),
                format!(
                    "技巧合计：推弦 {total_bend} · 闷音 {total_mute} · 击勾弦 {total_hopo} · 点弦 {total_tap}"
                ),
            ],
        );
        for (name, lines) in tracks {
            report = report.section(name, lines);
        }
        Ok(report)
    }
}

impl Plugin for NoteCounter {
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            id: "studio.gp.note-counter".into(),
            name: "音符统计".into(),
            version: "0.1.0".into(),
            api: ABI_VERSION,
            library: "gp_note_counter.dll".into(),
            description: "统计每条音轨的音符、音域与技巧数量".into(),
            author: "GP Studio".into(),
            commands: vec!["analyze".into()],
        }
    }

    fn invoke(&self, request: &InvokeRequest) -> InvokeResponse {
        match request.command.as_str() {
            "analyze" => fallible(self.analyze(request)),
            other => InvokeResponse::failure(format!("未知命令 {other}")),
        }
    }
}

export_plugin!(|| -> Box<dyn Plugin> { Box::new(NoteCounter) });
