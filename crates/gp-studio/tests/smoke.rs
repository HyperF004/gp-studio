use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}

#[test]
fn reads_gp_and_gpx_with_the_first_party_engine() {
    for name in ["Empty.gp", "Empty.gpx"] {
        let path = fixture(name);
        let (layout, model) = gp_render::model::load(&path)
            .unwrap_or_else(|e| panic!("load {name}: {e:#}"));
        assert!(!layout.master_bars.is_empty(), "{name}: no bars");
        assert!(!model.tracks.is_empty(), "{name}: no tracks");
    }
}

#[test]
fn builds_a_self_contained_player_for_empty_scores() {
    for name in ["Empty.gp", "Empty.gpx"] {
        let mut opts = gp_render::RenderOptions::default();
        opts.stretch = gp_render::PLAYER_DEFAULT_STRETCH;
        let task = gp_render::PlayerTask {
            input: fixture(name),
            output: PathBuf::new(),
            opts,
        };
        let (html, pages, stops) = gp_render::render_player_html(&task)
            .unwrap_or_else(|e| panic!("player {name}: {e:#}"));
        assert!(pages > 0, "{name}: no pages");
        assert!(stops > 0, "{name}: no stops");
        assert!(html.contains("const STOPS"), "{name}: missing timeline");
        assert!(html.contains("\"p\":["), "{name}: missing note pitches");
        assert!(html.contains("<svg"), "{name}: missing score svg");
    }
}
