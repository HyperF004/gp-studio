//! End-to-end tests for the plugin host.
//!
//! These load the real example plugins from their release artifacts and drive
//! them through the public API, so the whole chain is covered: `plugin.json`
//! parsing, `dlopen`, the four C symbols, JSON in both directions and the
//! report sanitizer.
//!
//! Build the artifacts first:
//!
//! ```text
//! cargo build --release --offline -p gp-plugin-note-counter -p gp-plugin-practice-plan
//! ```
//!
//! When the artifacts are missing the tests print a skip notice instead of
//! failing, so a debug-only CI run cannot report a false regression.

use std::path::{Path, PathBuf};

use gp_plugin_api::{DocumentInfo, Report, TrackInfo, ABI_VERSION, MANIFEST_FILE};
use gp_plugin_host::{PluginHost, PluginState};

/// `target/release` of the workspace, found from this crate directory.
fn release_dir() -> Option<PathBuf> {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = crate_dir.parent()?.parent()?;
    let dir = workspace.join("target").join("release");
    dir.is_dir().then_some(dir)
}

fn artifact(file: &str) -> Option<PathBuf> {
    let path = release_dir()?.join(file);
    path.is_file().then_some(path)
}

/// Fresh temporary plugins root. `std::env::temp_dir()` keeps the test out of
/// the repository and out of the workspace target directory.
fn fixtures_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gp-plugin-it-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("创建临时插件目录");
    dir
}

fn install(root: &Path, dir_name: &str, dll: &Path, manifest: &str) {
    let dir = root.join(dir_name);
    std::fs::create_dir_all(&dir).expect("创建插件目录");
    let file_name = dll.file_name().expect("插件库文件名").to_os_string();
    std::fs::copy(dll, dir.join(file_name)).expect("复制插件库");
    std::fs::write(dir.join(MANIFEST_FILE), manifest).expect("写入 plugin.json");
}

fn manifest_json(id: &str, name: &str, library: &str) -> String {
    serde_json::json!({
        "id": id,
        "name": name,
        "version": "0.1.0",
        "api": ABI_VERSION,
        "library": library,
        "commands": ["analyze"],
    })
    .to_string()
}

fn fixture_document() -> DocumentInfo {
    DocumentInfo {
        title: "Fixture Song".into(),
        artist: "GP Studio".into(),
        format: "GPX".into(),
        path: "fixture.gpx".into(),
        bars: 8,
        tracks: vec![
            TrackInfo {
                name: "Lead Guitar".into(),
                instrument: "Distortion Guitar".into(),
                program: Some(30),
                drum: false,
                note_count: 64,
                pitch_min: Some(40),
                pitch_max: Some(81),
                bend_count: 3,
                palm_mute_count: 2,
                hopo_count: 5,
                tap_count: 1,
                let_ring_count: 4,
            },
            TrackInfo {
                name: "Drums".into(),
                instrument: "Drums".into(),
                program: None,
                drum: true,
                note_count: 96,
                pitch_min: Some(35),
                pitch_max: Some(51),
                bend_count: 0,
                palm_mute_count: 0,
                hopo_count: 0,
                tap_count: 0,
                let_ring_count: 0,
            },
        ],
        duration_sec: 128.0,
        tempo_changes: 1,
    }
}

fn report_text(report: &Report) -> String {
    let mut text = report.title.clone();
    for section in &report.sections {
        text.push('\n');
        text.push_str(&section.heading);
        for line in &section.lines {
            text.push('\n');
            text.push_str(line);
        }
    }
    text
}

#[test]
fn note_counter_reports_every_track_from_the_real_library() {
    let Some(dll) = artifact("gp_note_counter.dll") else {
        eprintln!(
            "跳过 note-counter 集成测试：缺少 target/release/gp_note_counter.dll，先运行 cargo build --release --offline -p gp-plugin-note-counter"
        );
        return;
    };
    let root = fixtures_root("note-counter");
    install(
        &root,
        "note-counter",
        &dll,
        &manifest_json("studio.gp.note-counter", "音符统计", "gp_note_counter.dll"),
    );

    let mut host = PluginHost::scan(&root);
    assert_eq!(host.plugins().len(), 1);
    assert!(
        host.plugins()[0].state.is_ready(),
        "插件应就绪，实际 {:?}",
        host.plugins()[0].state
    );

    let report = host
        .invoke(
            "studio.gp.note-counter",
            "analyze",
            Some(fixture_document()),
            serde_json::Value::Null,
        )
        .expect("调用 analyze 失败");
    assert!(!report.sections.is_empty(), "报告不该为空：{report:?}");
    let text = report_text(&report);
    assert!(text.contains("Lead Guitar"), "报告缺少轨道名：{text}");
    assert!(text.contains("Drums"), "报告缺少轨道名：{text}");
    assert!(text.contains("音符统计"), "报告缺少标题：{text}");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn practice_plan_suggests_a_plan_from_the_real_library() {
    let Some(dll) = artifact("gp_practice_plan.dll") else {
        eprintln!(
            "跳过 practice-plan 集成测试：缺少 target/release/gp_practice_plan.dll，先运行 cargo build --release --offline -p gp-plugin-practice-plan"
        );
        return;
    };
    let root = fixtures_root("practice-plan");
    install(
        &root,
        "practice-plan",
        &dll,
        &manifest_json("studio.gp.practice-plan", "练习建议", "gp_practice_plan.dll"),
    );

    let mut host = PluginHost::scan(&root);
    assert_eq!(host.plugins().len(), 1);
    assert!(host.plugins()[0].state.is_ready(), "{:?}", host.plugins()[0].state);

    let report = host
        .invoke(
            "studio.gp.practice-plan",
            "analyze",
            Some(fixture_document()),
            serde_json::Value::Null,
        )
        .expect("调用 analyze 失败");
    assert!(!report.sections.is_empty(), "报告不该为空：{report:?}");
    let text = report_text(&report);
    assert!(text.contains("Lead Guitar"), "报告缺少轨道名：{text}");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_library_that_disagrees_with_its_plugin_json_is_never_called() {
    let Some(dll) = artifact("gp_note_counter.dll") else {
        eprintln!(
            "跳过 manifest 校验集成测试：缺少 target/release/gp_note_counter.dll，先运行 cargo build --release --offline -p gp-plugin-note-counter"
        );
        return;
    };
    let root = fixtures_root("mismatch");
    install(
        &root,
        "note-counter",
        &dll,
        &manifest_json("studio.gp.not-what-the-library-says", "音符统计", "gp_note_counter.dll"),
    );

    let mut host = PluginHost::scan(&root);
    assert_eq!(host.plugins().len(), 1);
    assert!(
        matches!(host.plugins()[0].state, PluginState::Invalid(_)),
        "应为 Invalid，实际 {:?}",
        host.plugins()[0].state
    );
    let err = host
        .invoke(
            "studio.gp.not-what-the-library-says",
            "analyze",
            Some(fixture_document()),
            serde_json::Value::Null,
        )
        .unwrap_err();
    assert!(err.contains("不一致"), "错误应说明不一致：{err}");

    let _ = std::fs::remove_dir_all(&root);
}
