//! Translate validated requests into the same operations as the editor palette.
use super::{Change, Editor, Fingers, GpStudio, Op, Target};
use crate::{mcp::index, score};
use anyhow::{bail, ensure, Context, Result};
use gp_gpif::tab::{BeatTool, Mark};
use serde_json::Value as V;
impl Editor {
    pub(crate) fn busy(&self) -> bool {
        self.tab.pending.is_some()
    }
}
impl GpStudio {
    pub(crate) fn remote_edit(&mut self, ctx: &egui::Context, name: &str, a: &V) -> Result<bool> {
        let d = self.current.as_ref().context("No score")?;
        ensure!(!self.shell.editor.chart_visible(), "请先切回音符编辑");
        ensure!(
            matches!(score::extension_of(&d.info.path).as_str(), "gp" | "gpif"),
            "仅支持 GP8 .gp 和 .gpif"
        );
        let op = match name {
            "save_copy" => {
                self.shell.editor.tab.status.clear();
                self.submit_edit(ctx, Op::Save);
                let s = &self.shell.editor.tab.status;
                ensure!(!s.is_empty(), "已取消保存");
                ensure!(s.starts_with("已保存"), "{s}");
                return Ok(false);
            }
            "history" => {
                if a["action"] == "undo" {
                    Op::Undo
                } else {
                    Op::Redo
                }
            }
            "edit_tab" => operation(d, a)?,
            _ => bail!("Unsupported command"),
        };
        self.submit_edit(ctx, op);
        ensure!(self.shell.editor.busy(), "没有可用的历史记录");
        Ok(true)
    }
}
fn operation(d: &score::LoadedDoc, a: &V) -> Result<Op> {
    let ti = index(a, "track");
    let tr = d.score_model.tracks.get(ti).context("Unknown track")?;
    ensure!(
        !tr.percussion && !tr.tuning.is_empty(),
        "请选择有调弦信息的弦乐轨"
    );
    let slot = *gp_render::staff_slots_of_track(&d.layout, ti)
        .first()
        .context("No staff")?;
    let measure = index(a, "measure");
    ensure!(measure < d.info.bars, "Unknown measure");
    let action = a["action"].as_str().unwrap_or("");
    let fields: &[&str] = match action {
        "put" => &[
            "string", "fret", "left", "right", "muted", "palm", "ring", "tap", "vibrato", "short",
        ],
        "delete" | "bend_half" | "bend_full" => &["string"],
        "duration" => &["denominator", "dots"],
        "tempo" => &["bpm"],
        "lyrics" | "text" => &["text"],
        _ => &[],
    };
    for k in a.as_object().unwrap().keys() {
        ensure!(
            matches!(
                k.as_str(),
                "track" | "voice" | "measure" | "beat" | "revision" | "action"
            ) || fields.contains(&k.as_str()),
            "Unexpected field {k} for {action}"
        )
    }
    if !matches!(action, "insert_bar" | "remove_bar" | "tempo") {
        ensure!(a.get("beat").is_some(), "Missing beat")
    }
    if fields.contains(&"string") {
        ensure!(a.get("string").is_some(), "Missing string")
    }
    let string = tr
        .tuning
        .len()
        .checked_sub(index(a, "string") + 1)
        .context("Unknown string")?;
    let t = Target {
        measure,
        slot,
        voice: index(a, "voice"),
        beat: index(a, "beat"),
        string,
    };
    let c = match action {
        "put" => {
            let old = d
                .score_model
                .bar_of(measure, slot)
                .and_then(|b| b.voices.get(t.voice))
                .and_then(|v| v.get(t.beat))
                .and_then(|b| b.notes.iter().find(|n| n.string == string as i32));
            let fingers = Fingers {
                left: a["left"]
                    .as_str()
                    .or_else(|| old.map(|n| n.left_finger.as_str()))
                    .unwrap_or("")
                    .into(),
                right: a["right"]
                    .as_str()
                    .or_else(|| old.map(|n| n.right_finger.as_str()))
                    .unwrap_or("")
                    .into(),
                muted: a["muted"].as_bool().unwrap_or(old.is_some_and(|n| n.dead)),
                palm: a["palm"]
                    .as_bool()
                    .unwrap_or(old.is_some_and(|n| n.palm_muted)),
                ring: a["ring"]
                    .as_bool()
                    .unwrap_or(old.is_some_and(|n| n.let_ring)),
                tap: a["tap"].as_bool().unwrap_or(old.is_some_and(|n| n.tapped)),
                hopo: old.is_some_and(|n| n.hopo_origin),
                vibrato: a["vibrato"]
                    .as_bool()
                    .unwrap_or(old.is_some_and(|n| n.vibrato != gp_render::model::Vibrato::None)),
                short: a["short"]
                    .as_bool()
                    .unwrap_or(old.is_some_and(|n| n.accent.is_staccato())),
            };
            Change::Put {
                fret: a["fret"].as_u64().context("Missing fret")? as i32,
                open: tr.tuning[string].saturating_add(tr.capo),
                written_offset: if tr.transposition != 0 {
                    -tr.transposition.clamp(-48, 48)
                } else {
                    12
                },
                fingers,
            }
        }
        "delete" => Change::Delete,
        "rest" => Change::Rest,
        "duration" => Change::Rhythm {
            value: a["denominator"]
                .as_u64()
                .context("Missing denominator")?
                .trailing_zeros() as usize,
            dots: a["dots"].as_u64().unwrap_or(0) as u8,
            tuplet: None,
        },
        "insert_rest" => Change::InsertRest,
        "remove_beat" => Change::RemoveBeat,
        "insert_bar" => Change::InsertBars { before: false, count: 1 },
        "remove_bar" => Change::RemoveBars(1),
        "tempo" => Change::Tempo(Some(a["bpm"].as_u64().context("Missing bpm")? as u16)),
        "bend_half" => Change::Note(Mark::Bend(50)),
        "bend_full" => Change::Note(Mark::Bend(100)),
        "lyrics" | "text" => {
            let text = a["text"].as_str().context("Missing text")?.to_owned();
            Change::Beat(if action == "lyrics" {
                BeatTool::Lyrics(text)
            } else {
                BeatTool::Text(text)
            })
        }
        _ => bail!("Unknown action"),
    };
    Ok(Op::Edit(t, c))
}
