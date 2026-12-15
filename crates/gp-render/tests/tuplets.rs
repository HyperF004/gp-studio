//! Rendering evidence for real GP8 tuplets: the digit appears once per group
//! and the printed length follows the written note value, not the shortened
//! tuplet duration.

use std::path::Path;

use gp_render::layout::{Item, RenderOptions, StaffChoice};

#[test]
fn real_gp8_triplet_groups_render_tuplet_digits() {
    // Machine-local GP8 fixture (the file used for the reverse-engineering
    // MIDI alignment); other checkouts skip this evidence test.
    let path = Path::new(r"E:\re-guitarpro\out\export\MIDI\revalidate\dot_tuplet.gp");
    if !path.exists() {
        eprintln!("跳过：缺少 {}", path.display());
        return;
    }
    let (layout, model) = gp_render::model::load(path).expect("GP8 fixture loads");
    let mut opts = RenderOptions::default();
    opts.stretch = gp_render::PLAYER_DEFAULT_STRETCH;
    opts.track = 2; // Ele. Guitar 2: carries the quarter-triplet bars and the 16th triplet HOPO
    opts.voice = 0;
    opts.staff = StaffChoice::Auto;
    let style = gp_layout::PageStyle::a4_10mm();
    let mut digits: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for page in 0..60usize {
        let mut po = opts.clone();
        po.page = page;
        po.all_pages = false;
        po.only_system = None;
        let p = gp_render::render_page(&layout, &model, &style, &po).expect("page renders");
        if p.systems.is_empty() {
            break;
        }
        for item in &p.items {
            if let Item::Text { class, text, data, .. } = item {
                if *class == "tuplet" {
                    digits.push((text.clone(), data.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()));
                }
            }
        }
    }
    let summary: Vec<(String, Vec<String>)> = digits
        .iter()
        .map(|(t, d)| {
            let mb = d.iter().find(|(k, _)| k == "mb").map(|(_, v)| v.clone()).unwrap_or_default();
            let beat = d.iter().find(|(k, _)| k == "beat").map(|(_, v)| v.clone()).unwrap_or_default();
            let num = d.iter().find(|(k, _)| k == "num").map(|(_, v)| v.clone()).unwrap_or_default();
            let den = d.iter().find(|(k, _)| k == "den").map(|(_, v)| v.clone()).unwrap_or_default();
            (format!("{t} ({num}:{den}) mb={mb} beat={beat}"), vec![])
        })
        .collect();
    println!("tuplet digits rendered: {:?}", summary.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>());
    // Expected groups on this track: MB5 1, MB36 2, MB44 2, MB45 1, MB60 1 = 7.
    assert_eq!(digits.len(), 7, "one '3' per triplet group, got {:?}", summary);
    assert!(digits.iter().all(|(t, _)| t == "3"));
    // The 16th-note triplet at master bar 60 (the 66-68-66 HOPO run) carries a digit.
    assert!(digits.iter().any(|(t, d)| t == "3" && d.iter().any(|(k, v)| k == "mb" && v == "60")), "16th triplet at MB60 should be labelled: {:?}", summary);
}
