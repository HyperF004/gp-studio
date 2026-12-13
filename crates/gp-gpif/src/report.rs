//! The oracle-compatible JSON report.
//!
//! `analysis/tools/gpif_oracle.py` + `tools/compare_oracle.py` are the acceptance
//! gate, so this module reproduces the oracle's output *shape* key for key:
//!
//! * a key is emitted only when the oracle would emit it (`revision` only when
//!   `<GPRevision>` exists; `score` keeps only the `<Score>` children present),
//! * an element that exists but is empty reports `""`, an absent one `null`
//!   (`child_text` returns `c.text or ""`, and `None` when the child is missing),
//! * container sizes count *elements* in the container, so they come straight
//!   from the DOM rather than from the id-keyed maps,
//! * dictionaries that the oracle sorts get built in sorted order (a `BTreeMap`
//!   keyed by `usize` sorts numerically, which is what `sort_keys=True` does to
//!   the oracle's integer keys once JSON stringifies them: `"9"` before `"10"`).
//!
//! Everything the walk needs is taken from the typed model; the DOM is used for
//! the census keys, which is exactly how the oracle computes them.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use crate::model::{ints, GpifDocument};
use crate::xml::count_cdata_sections;

/// Build the oracle-compatible report for a parsed document.
///
/// `file_name` is echoed verbatim into `"file"`; `xml` must be the same raw
/// bytes that were passed to [`GpifDocument::parse`] (it supplies `xml_bytes`
/// and `cdata_sections`).
pub fn build(doc: &GpifDocument, file_name: &str, xml: &[u8]) -> Value {
    let mut out = Map::new();

    out.insert("file".to_string(), json!(file_name));
    out.insert("root_tag".to_string(), json!(doc.root_tag));
    out.insert("gp_version".to_string(), json!(doc.gp_version));
    out.insert(
        "encoding".to_string(),
        json!(doc.encoding.as_ref().and_then(|e| e.description.clone())),
    );
    out.insert(
        "cdata_sections".to_string(),
        json!(count_cdata_sections(xml)),
    );
    out.insert("xml_bytes".to_string(), json!(xml.len()));

    if let Some(rev) = &doc.revision {
        out.insert(
            "revision".to_string(),
            json!({
                "value": rev.value,
                "required": rev.required,
                "recommended": rev.recommended,
            }),
        );
    }

    let mut score = Map::new();
    for (tag, value) in doc.score.iter_present() {
        score.insert(tag.to_string(), json!(value));
    }
    out.insert("score".to_string(), Value::Object(score));

    out.insert(
        "gpif_children".to_string(),
        json!(doc.top_level_tags()),
    );

    // ---- master track ------------------------------------------------------
    out.insert(
        "master_track".to_string(),
        json!({
            "tracks": doc.master_track.track_ids,
            "automation_count": doc.master_track.automation_count(),
        }),
    );

    // ---- tracks ------------------------------------------------------------
    let per_track = doc.track_bar_ids();
    let mut tracks = Vec::with_capacity(doc.tracks.len());
    for track in &doc.tracks {
        // The oracle counts bars with `track_bar_ids.get(tid)` where the table is
        // keyed by track *position*, not by track id. GP8 always numbers tracks
        // 0..n-1 so the two coincide; reproduce the lookup literally anyway.
        let bar_ids = usize::try_from(track.id)
            .ok()
            .and_then(|idx| per_track.get(idx))
            .map(Vec::as_slice)
            .unwrap_or_default();
        tracks.push(json!({
            "id": track.id,
            "name": track.name,
            "short_name": track.short_name,
            "color": track.color,
            "icon_id": track.icon_id,
            "playing_style": track.playing_style,
            "audio_engine_state": track.audio_engine_state,
            "staff_count": track.staff_count(),
            "staff_count_source": track.staff_count_source(),
            "automation_count": track.automation_count(),
            "bar_count": bar_ids.len(),
            // First five bar ids, as the oracle reports them.
            "first_bar_ids": &bar_ids[..bar_ids.len().min(5)],
        }));
    }
    out.insert("tracks".to_string(), Value::Array(tracks));

    // ---- staff bookkeeping -------------------------------------------------
    // <MasterBar><Bars> is one id per STAFF, not per track, so the number of
    // staves decides how a master bar's id list is sliced per track.
    out.insert(
        "staff_counts".to_string(),
        json!(doc.staff_counts()),
    );
    out.insert(
        "staff_count_source".to_string(),
        json!(doc
            .tracks
            .iter()
            .map(|t| t.staff_count_source())
            .collect::<Vec<_>>()),
    );
    out.insert("total_staves".to_string(), json!(doc.total_staves()));

    // ---- global census -----------------------------------------------------
    let master_bars = doc.container_children("MasterBars");
    out.insert("master_bar_count".to_string(), json!(master_bars.len()));

    let mut widths: BTreeMap<usize, usize> = BTreeMap::new();
    for mb in master_bars {
        let width = ints(&mb.child_text("Bars").unwrap_or_default()).len();
        *widths.entry(width).or_default() += 1;
    }
    out.insert(
        "master_bar_bars_widths".to_string(),
        Value::Array(
            widths
                .iter()
                .map(|(width, count)| json!([width, count]))
                .collect(),
        ),
    );
    out.insert(
        "master_bar_width_mismatches".to_string(),
        Value::Array(
            doc.master_bar_width_mismatches()
                .into_iter()
                .map(|(index, width, total)| json!([index, width, total]))
                .collect(),
        ),
    );

    let bars = doc.container_children("Bars");
    out.insert(
        "counts".to_string(),
        json!({
            "bars": bars.len(),
            "voices": doc.container_children("Voices").len(),
            "beats": doc.container_children("Beats").len(),
            "notes": doc.container_children("Notes").len(),
            "rhythms": doc.container_children("Rhythms").len(),
            "score_views": doc.container_children("ScoreViews").len(),
            // Bars that *have* an <Automations> element, empty or not.
            "bar_automations": bars
                .iter()
                .filter(|b| b.child("Automations").is_some())
                .count(),
        }),
    );

    // ---- expanded graph ----------------------------------------------------
    let stats = doc.graph_stats();
    let (live_voice_refs, voice_beat_refs, beat_note_refs) = stats.refs();
    out.insert(
        "refs".to_string(),
        json!({
            "live_voice_refs": live_voice_refs,
            "voice_beat_refs": voice_beat_refs,
            "beat_note_refs": beat_note_refs,
        }),
    );
    out.insert(
        "expanded".to_string(),
        json!({
            "bar_instances": stats.bar_instances,
            "voice_instances": stats.voice_instances,
            "beat_instances": stats.beat_instances,
            "note_instances": stats.note_instances,
        }),
    );
    out.insert(
        "beats_per_voice".to_string(),
        count_map(stats.beats_per_voice.iter().map(|(k, v)| (*k, *v))),
    );
    out.insert(
        "notes_per_beat".to_string(),
        count_map(stats.notes_per_beat.iter().map(|(k, v)| (*k, *v))),
    );
    out.insert(
        "dangling".to_string(),
        Value::Object(
            stats
                .dangling()
                .into_iter()
                .map(|(kind, count)| (kind.to_string(), json!(count)))
                .collect(),
        ),
    );

    // ---- beat property census ---------------------------------------------
    let mut property_names: BTreeMap<String, usize> = BTreeMap::new();
    for beat in doc.container_children("Beats") {
        let Some(properties) = beat.child("Properties") else {
            continue;
        };
        for property in &properties.children {
            // `p.get("name") or p.tag`
            let name = property
                .attr("name")
                .map(str::to_string)
                .unwrap_or_else(|| property.name.clone());
            *property_names.entry(name).or_default() += 1;
        }
    }
    out.insert(
        "beat_property_names".to_string(),
        Value::Object(
            property_names
                .into_iter()
                .map(|(name, count)| (name, json!(count)))
                .collect(),
        ),
    );

    Value::Object(out)
}

/// `{<key>: <count>}` with the integer keys stringified, sorted numerically.
fn count_map(entries: impl Iterator<Item = (usize, usize)>) -> Value {
    let mut map = Map::new();
    for (key, count) in entries {
        map.insert(key.to_string(), json!(count));
    }
    Value::Object(map)
}

impl GpifDocument {
    /// The oracle-compatible report: one view of the parsed model.
    pub fn report_json(&self, file_name: &str, xml: &[u8]) -> Value {
        build(self, file_name, xml)
    }
}
