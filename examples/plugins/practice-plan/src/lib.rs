//! Second example plugin: turn score statistics into practice suggestions.
//!
//! Demonstrates that plugins are independent: this one only reads the shared
//! `DocumentInfo` contract and never touches the host or the other plugin.

use gp_plugin_sdk::{
    export_plugin, fallible, InvokeRequest, InvokeResponse, Plugin, PluginManifest, Report,
    ABI_VERSION,
};

struct PracticePlan;

impl PracticePlan {
    fn plan(&self, request: &InvokeRequest) -> Result<Report, String> {
        let doc = request
            .document
            .as_ref()
            .ok_or_else(|| "请先打开一个乐谱".to_string())?;
        if doc.tracks.is_empty() {
            return Err("这个乐谱没有音轨".to_string());
        }

        let mut report = Report::new(format!("{} · 练习建议", doc.title));
        let mut suggestions: Vec<String> = Vec::new();

        let notes: usize = doc.tracks.iter().map(|t| t.note_count).sum();
        let hops: usize = doc.tracks.iter().map(|t| t.hopo_count).sum();
        let bends: usize = doc.tracks.iter().map(|t| t.bend_count).sum();
        let mutes: usize = doc.tracks.iter().map(|t| t.palm_mute_count).sum();
        let taps: usize = doc.tracks.iter().map(|t| t.tap_count).sum();

        if hops > 0 {
            suggestions.push(format!(
                "击勾弦 {hops} 处：先以 60% 速度练连贯性，确认每个连奏终点不重新起拨。"
            ));
        }
        if bends > 0 {
            suggestions.push(format!(
                "推弦 {bends} 处：单独慢速练习音准，推满后停住再回落，避免中途抖动。"
            ));
        }
        if mutes > 0 {
            suggestions.push(format!(
                "闷音 {mutes} 处：注意右手掌根位置稳定，让每个音短而均匀。"
            ));
        }
        if taps > 0 {
            suggestions.push(format!("点弦 {taps} 处：左右手同步是重点，先分手再合。"));
        }

        for track in &doc.tracks {
            if let (Some(lo), Some(hi)) = (track.pitch_min, track.pitch_max) {
                let span = hi - lo;
                if span > 24 {
                    suggestions.push(format!(
                        "「{}」音域跨 {} 个半音：先分把位练习，再做跨把位连接。",
                        track.name, span
                    ));
                }
            }
            if track.drum && track.note_count > doc.bars.max(1) * 8 {
                suggestions.push(format!(
                    "「{}」鼓点较密（{} 个音）：先用节拍器慢速稳住底鼓与军鼓。",
                    track.name, track.note_count
                ));
            }
        }

        if suggestions.is_empty() {
            suggestions.push(format!(
                "共 {notes} 个音符，没有检测到特殊技巧：按小节分段练习并逐步提速即可。"
            ));
        }

        report = report.section("建议", suggestions);
        report = report.section(
            "分段计划",
            [
                format!("第 1 遍：0–{} 小节，60% 速度，只求音准", (doc.bars / 2).max(1)),
                format!("第 2 遍：整曲 75% 速度，标记卡顿处"),
                format!("第 3 遍：整曲 100% 速度，跟节拍器"),
            ],
        );
        Ok(report)
    }
}

impl Plugin for PracticePlan {
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            id: "studio.gp.practice-plan".into(),
            name: "练习建议".into(),
            version: "0.1.0".into(),
            api: ABI_VERSION,
            library: "gp_practice_plan.dll".into(),
            description: "根据音域与技巧分布生成分段练习计划".into(),
            author: "GP Studio".into(),
            commands: vec!["analyze".into()],
        }
    }

    fn invoke(&self, request: &InvokeRequest) -> InvokeResponse {
        match request.command.as_str() {
            "analyze" => fallible(self.plan(request)),
            other => InvokeResponse::failure(format!("未知命令 {other}")),
        }
    }
}

export_plugin!(|| -> Box<dyn Plugin> { Box::new(PracticePlan) });
