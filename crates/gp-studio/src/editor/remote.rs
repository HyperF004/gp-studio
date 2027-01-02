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
            "batch_edit" | "replace_measures" => Op::Bulk(a.clone()),
            "history" => {
                if a["action"] == "undo" {
                    Op::Undo
                } else {
                    Op::Redo
                }
            }
            "edit_tab" | "set_track" => operation(d, a)?,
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
    if let Some(tuning) = a.get("tuning") {
        ensure!(
            a.as_object().unwrap().len() == 3,
            "调弦请单独提交，不能同时修改混音或显示"
        );
        let pitches: Vec<i32> = serde_json::from_value(tuning.clone())?;
        ensure!(
            pitches.len() == tr.tuning.len(),
            "调弦需要 {} 个空弦音高",
            tr.tuning.len()
        );
        ensure!(pitches != tr.tuning, "调弦未变化");
        ensure!(
            pitches
                .iter()
                .all(|n| (0..=127).contains(&n.saturating_add(tr.capo))),
            "变调夹后超出 MIDI 音域"
        );
        return Ok(Op::Edit(
            Target {
                slot,
                ..Default::default()
            },
            Change::Retune { track: ti, pitches },
        ));
    }
    let measure = index(a, "measure");
    ensure!(measure < d.info.bars, "Unknown measure");
    let action = a["action"].as_str().unwrap_or("");
    let fields: &[&str] = match action {
        "put" => &[
            "string", "fret", "left", "right", "muted", "palm", "ring", "tap", "vibrato", "short",
        ],
        "delete" | "tie" | "untie" | "bend_half" | "bend_full" => &["string"],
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
        "tie" | "untie" => {
            let voice_at = |m| d.score_model.bar_of(m, slot)?.voices.get(t.voice);
            let beats = voice_at(measure).context("找不到声部")?;
            let first = beats.get(t.beat).context("找不到起始节拍")?;
            let next = if t.beat + 1 < beats.len() {
                Target {
                    beat: t.beat + 1,
                    ..t
                }
            } else {
                Target {
                    measure: measure + 1,
                    beat: 0,
                    ..t
                }
            };
            let second = voice_at(next.measure)
                .and_then(|v| v.get(next.beat))
                .context("没有下一拍")?;
            let a = first
                .notes
                .iter()
                .find(|n| n.string == string as i32)
                .context("起始弦位没有音符")?;
            let b = second
                .notes
                .iter()
                .find(|n| n.string == string as i32)
                .context("下一拍同弦没有音符")?;
            let on = action == "tie";
            if on {
                ensure!(
                    !first.rest
                        && !second.rest
                        && !a.dead
                        && !b.dead
                        && a.fret == b.fret
                        && a.midi.zip(b.midi).is_none_or(|(x, y)| x == y),
                    "延音线需要相邻的同弦同音高音符"
                );
                ensure!(!a.tie_origin && !b.tie_destination, "音符已连接延音线");
            } else {
                ensure!(
                    a.tie_origin && b.tie_destination,
                    "这两个音符之间没有延音线"
                );
            }
            Change::Pair(
                Box::new(Change::Note(Mark::Tie(true, on))),
                next,
                Box::new(Change::Note(Mark::Tie(false, on))),
            )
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
        "insert_bar" => Change::InsertBars {
            before: false,
            count: 1,
        },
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

use super::{tab, LoadedDoc, Snapshot};
use std::path::Path;
use tab::bulk;

fn number(v: &V, k: &str, default: u64) -> u64 {
    v[k].as_u64().unwrap_or(default)
}
fn string(v: &V, k: &str) -> String {
    v[k].as_str().unwrap_or_default().into()
}

// The shared protocol validator checks primitive types, ranges and required fields.
fn write_range(d: &LoadedDoc, source: &Snapshot, a: &V, track: usize) -> Result<Snapshot> {
    let tr = d.score_model.tracks.get(track).context("Unknown track")?;
    ensure!(
        !tr.percussion && !tr.tuning.is_empty(),
        "Expected string track"
    );
    let slot = *gp_render::staff_slots_of_track(&d.layout, track)
        .first()
        .context("No staff")?;
    let target = Target {
        slot,
        measure: index(a, "measure"),
        voice: index(a, "voice"),
        ..Default::default()
    };
    let measures = a["measures"].as_array().context("Expected measures")?;
    let end = target.measure + measures.len();
    ensure!(end <= d.info.bars, "Range exceeds score");
    for (i, incoming) in [(target.measure, true), (end - 1, false)] {
        if let Some(v) = d
            .score_model
            .bar_of(i, slot)
            .and_then(|b| b.voices.get(target.voice))
        {
            let event = if incoming { v.first() } else { v.last() };
            ensure!(
                !event.is_some_and(|e| e.notes.iter().any(|n| if incoming {
                    n.tie_destination
                } else {
                    n.tie_origin
                })),
                "Include both ends of existing ties"
            );
        }
    }
    let mut dynamic = "MF".to_owned();
    let mut bars = Vec::new();
    let mut total = 0;
    for m in measures {
        let mut beats = vec![];
        for b in m["beats"].as_array().unwrap() {
            if let Some(v) = b["dynamic"].as_str() {
                dynamic = v.into();
            }
            total += b["notes"].as_array().unwrap().len().max(1);
            ensure!(total <= 32768, "Maximum 32768 notes/rests");
            let mut notes = vec![];
            for n in b["notes"].as_array().unwrap() {
                let on = |k: &str| n[k] == true;
                let fingers = Fingers {
                    left: string(n, "left"),
                    right: string(n, "right"),
                    muted: on("muted"),
                    palm: on("palm"),
                    ring: on("ring"),
                    tap: on("tap"),
                    hopo: on("hopo"),
                    vibrato: on("vibrato"),
                    short: on("short"),
                };
                notes.push(bulk::Note {
                    string: tr
                        .tuning
                        .len()
                        .checked_sub(number(n, "string", 1) as usize)
                        .context("Unknown string")?,
                    fret: number(n, "fret", 0) as i32,
                    fingers,
                    slide: number(n, "slide", 0) as u8,
                    bend: n
                        .get("bend")
                        .map(|b| serde_json::from_value(b.clone()))
                        .transpose()?,
                    tie: on("tie"),
                });
            }
            beats.push(bulk::Beat {
                notes,
                value: number(b, "denominator", 4).trailing_zeros() as usize,
                dots: number(b, "dots", 0) as u8,
                tuplet: b
                    .get("tuplet")
                    .map(|v| serde_json::from_value(v.clone()))
                    .transpose()?,
                dynamic: dynamic.clone(),
                text: string(b, "text"),
                lyrics: string(b, "lyrics"),
            });
        }
        bars.push(beats);
    }
    let opens = tr
        .tuning
        .iter()
        .map(|p| p.saturating_add(tr.capo))
        .collect::<Vec<_>>();
    let offset = if tr.transposition != 0 {
        -tr.transposition.clamp(-48, 48)
    } else {
        12
    };
    let xml = bulk::replace(&source.xml, target, &opens, offset, bars)?;
    Ok(source.revised(xml))
}

pub(super) fn bulk_edit(path: &Path, source: Snapshot, args: &V) -> Result<LoadedDoc> {
    let mut d = score::from_draft(path, source)?;
    let start = std::time::Instant::now();
    if let Some(ops) = args["operations"].as_array() {
        for (i, a) in ops.iter().enumerate() {
            ensure!(
                start.elapsed().as_secs() < 150,
                "Batch timed out. Use replace_measures"
            );
            let apply = || {
                let Op::Edit(t, c) = operation(&d, a)? else {
                    bail!("Expected edit")
                };
                super::revise(path, &d.source, t, c)
            };
            d = apply().with_context(|| format!("Operation {}", i + 1))?;
        }
        Ok(d)
    } else {
        score::from_draft(
            path,
            write_range(&d, &d.source, args, index(args, "track"))?,
        )
    }
}

fn import(a: &V) -> Result<LoadedDoc> {
    let tracks = a["tracks"].as_array().context("Expected tracks")?;
    let count = tracks[0]["measures"].as_array().unwrap().len();
    let mut total = 0;
    for tr in tracks {
        let ms = tr["measures"].as_array().unwrap();
        ensure!(ms.len() == count, "Tracks must have equal measure counts");
        for m in ms {
            for b in m["beats"].as_array().unwrap() {
                total += b["notes"].as_array().unwrap().len().max(1);
            }
        }
    }
    ensure!(total <= 32768, "Maximum 32768 notes/rests");
    let template = super::blank::document()?;
    let mut source = template.source;
    let time = (
        number(a, "numerator", 4) as u8,
        number(a, "denominator", 4) as u8,
    );
    for (i, tr) in tracks.iter().enumerate() {
        let tuning = tr["tuning"].as_array();
        let program = number(
            tr,
            "program",
            if tuning.is_some_and(|t| t.len() < 6) {
                33
            } else if tuning.is_some_and(|t| t.len() == 7) {
                27
            } else {
                25
            },
        ) as u8;
        let strings = tuning.map_or(if program >= 32 { 4 } else { 6 }, Vec::len);
        let instrument = tab::TrackSource::Strings { program, strings };
        ensure!(
            instrument.tuning().is_some(),
            "Unsupported program/string count on track {}",
            i + 1
        );
        let name = string(tr, "name");
        if i == 0 {
            source = source.revised(bulk::prepare(
                &source.xml,
                &string(a, "title"),
                &name,
                instrument,
                count,
                time,
            )?);
        } else {
            source = super::patch(
                &source,
                Target::default(),
                Change::AddTrack { name, instrument },
            )?;
        }
        if let Some(t) = tuning {
            source = super::patch(
                &source,
                Target {
                    slot: i,
                    ..Default::default()
                },
                Change::Retune {
                    track: i,
                    pitches: serde_json::from_value(V::Array(t.clone()))?,
                },
            )?;
        }
    }
    source = super::patch(
        &source,
        Target::default(),
        Change::Tempo(Some(number(a, "bpm", 120) as u16)),
    )?;
    let path = Path::new("未命名.gp");
    let d = score::from_draft(path, source.clone())?;
    for (i, tr) in tracks.iter().enumerate() {
        source = write_range(&d, &source, tr, i)
            .map_err(|e| anyhow::anyhow!("Track {}: {e:#}", i + 1))?;
    }
    score::from_draft(path, source)
}

fn score_path(a: &V) -> Result<&Path> {
    let raw = a["path"].as_str().context("Expected path")?;
    let path = Path::new(raw);
    ensure!(
        path.is_absolute() && matches!(score::extension_of(path).as_str(), "gp" | "gpif"),
        "Use an absolute .gp or .gpif path"
    );
    #[cfg(windows)]
    ensure!(
        matches!(path.components().next(),Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_)))
            && !raw[2..].contains(':'),
        "Expected drive path"
    );
    Ok(path)
}
impl GpStudio {
    pub(crate) fn prepare_document(importing: bool, a: &V) -> Result<LoadedDoc> {
        if importing {
            return import(a);
        }
        let path = score_path(a)?;
        ensure!(path.is_file(), "Score file not found");
        score::load_score_for_app(path)
    }
    pub(crate) fn accept_document(&mut self, ctx: &egui::Context, importing: bool, doc: LoadedDoc) {
        if importing {
            self.install_new(ctx, doc);
            self.shell.editor.tab.imported = true;
            self.shell.editor.tab.unsaved = true;
        } else {
            self.pause();
            self.error = None;
            self.track = 0;
            self.voice = 0;
            self.zoom = 1.;
            self.settings_open = false;
            self.shell.editor.reset_tab();
            self.install_doc(ctx, doc);
            self.restore_score_preferences();
        }
    }
    pub(crate) fn remote_save(&mut self, a: &V) -> Result<()> {
        let path = score_path(a)?;
        ensure!(!self.shell.editor.chart_visible(), "Switch to score first");
        let doc = self.current.as_mut().context("No score")?;
        ensure!(
            score::extension_of(&doc.info.path) == score::extension_of(path),
            "Keep original extension"
        );
        super::new_file(path, &doc.source.export()?)?;
        let tab = &mut self.shell.editor.tab;
        tab.saved = Some(doc.source.clone());
        tab.unsaved = false;
        tab.status = format!("已保存 · {}", path.display());
        if tab.fresh {
            tab.fresh = false;
            doc.info.path = path.to_owned();
            doc.info.name = path.file_name().unwrap().to_string_lossy().into_owned();
            let info = doc.info.clone();
            self.info_upsert(&info);
        }
        Ok(())
    }
}
