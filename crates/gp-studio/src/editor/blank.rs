//! Start from the bundled GP8 container's engraving and instrument settings.
//! Replace the entire musical graph. The fixture itself contains example notes.
use super::*;
use anyhow::ensure;

pub(super) fn document() -> Result<LoadedDoc> {
    let template = include_bytes!("../../tests/fixtures/Empty.gp");
    let source = score::Draft::open(Arc::from(template.as_slice()))?;
    let mut xml = source.xml.clone();
    let index = gp_gpif::span::index(&xml)?;
    let mut bars = String::new();
    let mut voices = String::new();
    let mut beats = String::new();
    for bar in 0..4 {
        bars.push_str(&format!(
            r#"<Bar id="{bar}"><Clef>G2</Clef><Voices>{bar} -1 -1 -1</Voices></Bar>"#
        ));
        let ids = (bar * 4..bar * 4 + 4)
            .map(|i| {
                beats.push_str(&format!(
                    r#"<Beat id="{i}"><Dynamic>MF</Dynamic><Rhythm ref="0"/></Beat>"#
                ));
                i.to_string()
            })
            .collect::<Vec<_>>()
            .join(" ");
        voices.push_str(&format!(
            r#"<Voice id="{bar}"><Beats>{ids}</Beats></Voice>"#
        ));
    }
    let pools = [
        ("Bars", bars),
        ("Voices", voices),
        ("Beats", beats),
        ("Notes", String::new()),
        (
            "Rhythms",
            r#"<Rhythm id="0"><NoteValue>Quarter</NoteValue></Rhythm>"#.into(),
        ),
    ];
    let mut edits = Vec::new();
    for (pool, body) in pools {
        let (a, b) = index.container(pool).context("新谱模板缺少对象池")?;
        edits.push((a, b, format!("<{pool}>{body}</{pool}>")));
    }
    edits.sort_by_key(|e| std::cmp::Reverse(e.0));
    for (a, b, body) in edits {
        xml.splice(a..b, body.bytes());
    }
    let doc = score::from_draft(Path::new("未命名.gp"), source.revised(xml))?;
    ensure!(
        doc.info.bars == 4 && doc.tracks_audio.len() == 1 && doc.tracks_audio[0].notes.is_empty(),
        "新谱模板无效"
    );
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chord_visibility_preserves_annotations_in_dual_view() {
        use gp_render::{chords::Mode, Item, RenderOptions, StaffChoice};
        let t = Target::default();
        let marked = changed_doc(
            &document().unwrap(),
            t,
            Change::Beat(tab::BeatTool::Text("Intro".into())),
        )
        .unwrap();
        let shape = super::super::palette::chord_change(
            0,
            "C",
            [-1, 3, 2, 0, 1, 0],
            &[40, 45, 50, 55, 59, 64],
            12,
        );
        let doc = changed_doc(&marked, t, shape).unwrap();
        for (mode, count) in [(Mode::Written, 1), (Mode::Recognize, 1), (Mode::Off, 0)] {
            let opts = RenderOptions {
                chords: mode,
                staff: StaffChoice::Notation,
                paired_tab: true,
                only_system: Some(0),
                system_slices: Some(vec![(0, 4)]),
                ..Default::default()
            };
            let mut page = gp_render::render_grand_page(
                &doc.layout,
                &doc.score_model,
                &gp_layout::PageStyle::a4_10mm(),
                &opts,
            )
            .unwrap();
            let labels = page
                .items
                .iter()
                .filter(|i| matches!(i,Item::Text{class:"chord-name",text,..} if text=="C"))
                .count();
            assert_eq!(labels, count);
            let diagrams = crate::chord_diagram::collect(&mut page, &doc.score_model, 0, 0, 0);
            assert_eq!(diagrams.len(), count);
            assert!(page
                .items
                .iter()
                .any(|i| matches!(i,Item::Text{class:"annotation",text,..} if text=="Intro")));
        }
    }

    #[test]
    fn blank_is_silent_and_editable() {
        let doc = document().unwrap();
        for mb in 0..4 {
            assert_eq!(meter(&doc, mb, 0, 0), Some((4., 4., false)));
            let v = &doc.score_model.bar_of(mb, 0).unwrap().voices[0];
            assert_eq!(v.len(), 4);
            assert!(v.iter().all(|b| b.rest && b.notes.is_empty()));
        }
        let xml = gp_container::score_gpif(&doc.source.export().unwrap()).unwrap();
        gp_gpif::structure::check_consistency(&gp_gpif::GpifDocument::parse(&xml).unwrap(), "新谱")
            .unwrap();
        let edited = changed_doc(
            &doc,
            Target {
                measure: 3,
                beat: 3,
                string: 5,
                ..Default::default()
            },
            Change::Put {
                fret: 12,
                open: 64,
                written_offset: 12,
                fingers: Default::default(),
            },
        )
        .unwrap();
        assert_eq!(edited.tracks_audio[0].notes.len(), 1);
        assert_eq!(
            edited.score_model.bar_of(3, 0).unwrap().voices[0][3].notes[0].fret,
            Some(12)
        );
    }
}
