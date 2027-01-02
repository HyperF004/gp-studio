//! Small, optimistic TAB layer over the last completely engraved frame.
//! No layout, container IO or audio rebuild is needed on the input frame.
use super::{Change, Editor, Fingers, Op, Tab, Target};
use egui::{Align2, Color32, FontId, Painter, Rect};
use gp_render::timeline::Timeline;

#[derive(Clone)]
pub(super) struct Cell {
    pub target: Target,
    pub note: Option<(i32, Fingers)>,
}
impl Cell {
    pub fn label(&self) -> String {
        match &self.note {
            Some((_, f)) if f.muted => "×".into(),
            Some((fret, _)) => fret.to_string(),
            None => "–".into(),
        }
    }
}
impl Op {
    pub(super) fn cell(&self) -> Option<Cell> {
        let (target, change) = match self {
            Self::Fret(t, c, _) | Self::Edit(t, c) => (*t, c),
            _ => return None,
        };
        let note = match change {
            Change::Append { change, .. } => change.as_ref(),
            other => other,
        };
        let note = match note {
            Change::Put { fret, fingers, .. } => Some((*fret, fingers.clone())),
            Change::Delete => None,
            _ => return None,
        };
        Some(Cell { target, note })
    }
}
impl Tab {
    pub(super) fn cell(&self, t: Target) -> Option<&Cell> {
        self.cells.iter().find(|c| c.target == t)
    }
    pub(super) fn preview(&mut self, op: &Op) {
        if let Some(cell) = op.cell() {
            self.cells.retain(|c| c.target != cell.target);
            self.cells.push(cell);
        } else if matches!(op, Op::Undo | Op::Redo | Op::Edit(..)) {
            self.cells.clear();
        }
    }
}
impl Editor {
    pub(crate) fn retire_preview(&mut self) {
        if !self.busy() {
            self.tab.cells.clear();
        }
    }
    pub(crate) fn paint_preview(
        &self,
        painter: &Painter,
        timeline: &Timeline,
        slot: usize,
        voice: usize,
        strip: Rect,
        row: usize,
        scale: f32,
    ) {
        if self.tab.cells.is_empty() || !strip.intersects(painter.clip_rect()) {
            return;
        }
        let h = crate::view::TAB_SPACE_MM as f32 * scale;
        for c in &self.tab.cells {
            let t = c.target;
            if t.slot != slot || t.voice != voice {
                continue;
            }
            let Some(stop) = timeline
                .stops
                .iter()
                .find(|s| s.page == row && s.mb == t.measure && s.beat == t.beat)
                .or_else(|| {
                    self.tab
                        .tail
                        .as_ref()
                        .map(|v| &v.stop)
                        .filter(|s| s.page == row && s.mb == t.measure && s.beat == t.beat)
                })
            else {
                continue;
            };
            let x = if stop.center {
                (stop.x_mm + stop.x_end_mm) * 0.5
            } else {
                stop.x_mm
            };
            let y = stop.y_bottom_mm - t.string as f64 * crate::view::TAB_SPACE_MM;
            let pos = strip.left_top() + egui::vec2(x as f32, y as f32) * scale;
            let area = Rect::from_center_size(pos, egui::vec2(h * 1.58, h * 0.98));
            painter.rect_filled(area, 1., Color32::WHITE);
            if c.note.is_some() {
                painter.text(
                    pos,
                    Align2::CENTER_CENTER,
                    c.label(),
                    FontId::proportional(h * 1.12),
                    Color32::BLACK,
                );
            } else {
                painter.hline(area.x_range(), pos.y, egui::Stroke::new(1., Color32::GRAY));
            }
        }
    }
}

// Fold queued fret edits into one model/audio rebuild. Keep the intermediate
// drafts for undo. Stop at a failed operation and let it run alone so the
// editor can surface the error without discarding the preceding valid edits.
pub(super) struct Finished {
    pub action: Op,
    pub result: anyhow::Result<super::LoadedDoc>,
    pub undo: Vec<super::Snapshot>,
    pub consumed: usize,
}

impl Op {
    pub(super) fn is_cell(&self) -> bool {
        self.cell().is_some()
    }
    pub(super) fn patch(&self) -> Option<(Target, Change, bool)> {
        match self {
            Self::Fret(t, c, merge) => Some((*t, c.clone(), *merge)),
            Self::Edit(t, c) => Some((*t, c.clone(), false)),
            _ => None,
        }
    }
}

pub(super) fn build(
    path: &std::path::Path,
    mut source: super::Snapshot,
    action: Op,
    tail: Vec<(Target, Change, bool)>,
    reuse: Option<super::score::AudioReuse>,
) -> Finished {
    let mut undo = Vec::new();
    let mut consumed = 0;
    let result = (|| {
        if let Op::Bulk(args) = &action { return super::remote::bulk_edit(path, source, args); }
        if let Some((target, change, _)) = action.patch() {
            source = super::patch(&source, target, change)?;
            for (target, change, merge) in tail {
                let Ok(next) = super::patch(&source, target, change) else {
                    break;
                };
                if !merge {
                    undo.push(source);
                }
                source = next;
                consumed += 1;
            }
        }
        super::score::from_revision(path, source, reuse)
    })();
    Finished {
        action,
        result,
        undo,
        consumed,
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use std::time::{Duration, Instant};

    fn digit(string: usize, fret: i32, merge: bool) -> Op {
        let target = Target {
            string,
            ..Default::default()
        };
        Op::Fret(
            target,
            Change::Put {
                fret,
                open: [40, 45, 50, 55, 59, 64][string],
                written_offset: 12,
                fingers: Default::default(),
            },
            merge,
        )
    }

    #[test]
    fn immediate_preview_then_one_save_after_queued_chord() {
        let ctx = egui::Context::default();
        let mut app = crate::bend_tests::scheduling_fixture();
        app.new_score(&ctx);
        let initial = app.current.as_ref().unwrap().source.clone();
        for op in [
            digit(0, 1, false),
            digit(0, 12, true),
            digit(1, 7, false),
            digit(2, 8, false),
        ] {
            app.submit_edit(&ctx, op);
        }
        assert_eq!(
            app.shell
                .editor
                .tab
                .cells
                .iter()
                .map(|c| c.label())
                .collect::<Vec<_>>(),
            ["12", "7", "8"]
        );
        assert!(Arc::ptr_eq(&initial, &app.current.as_ref().unwrap().source));
        app.submit_edit(&ctx, Op::Save);
        assert!(app.shell.editor.tab.save_after);
        let mut saved = Vec::new();
        let start = Instant::now();
        while app.shell.editor.busy() {
            assert!(start.elapsed() < Duration::from_secs(10));
            app.drain_edit(&ctx, |app| {
                assert!(app.shell.editor.tab.queued.is_empty());
                let d = app.current.as_ref().unwrap();
                saved.push(d.source.export().unwrap().into_owned());
            });
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(saved.len(), 1);
        let check = score::from_bytes(Path::new("copy.gp"), saved.pop().unwrap().into()).unwrap();
        let notes = &check.score_model.bar_of(0, 0).unwrap().voices[0][0].notes;
        assert_eq!(notes.len(), 3);
        for (string, fret) in [(0, 12), (1, 7), (2, 8)] {
            assert!(notes
                .iter()
                .any(|n| n.string == string && n.fret == Some(fret)));
        }
        assert_eq!(app.shell.editor.tab.undo.len(), 3);
        app.shell.editor.retire_preview();
        assert!(app.shell.editor.tab.cells.is_empty());
        for n in [2, 1, 0] {
            app.tab_op(Op::Undo);
            let notes = &app
                .current
                .as_ref()
                .unwrap()
                .score_model
                .bar_of(0, 0)
                .unwrap()
                .voices[0][0]
                .notes;
            assert_eq!(notes.len(), n);
            if n > 0 {
                assert_eq!(notes[0].fret, Some(12));
            }
        }
        assert!(Arc::ptr_eq(&initial, &app.current.as_ref().unwrap().source));
    }

    #[test]
    fn reuse_only_unaffected_tracks_with_the_same_clock() {
        let d = blank::document().unwrap();
        let (xml, _) = gp_gpif::GpifDocument::parse(&d.source.xml)
            .unwrap()
            .insert_track(&d.source.xml, Some(0))
            .unwrap();
        let d = score::from_draft(&d.info.path, d.source.revised(xml)).unwrap();
        let reuse = || score::AudioReuse {
            clock: d.timeline.bars.clone(),
            tracks: d.tracks_audio.clone(),
            touched: vec![0],
        };
        let next = super::build(
            &d.info.path,
            d.source.clone(),
            digit(0, 5, false),
            vec![],
            Some(reuse()),
        )
        .result
        .unwrap();
        assert!(!next.tracks_audio[0].notes.is_empty());
        assert!(Arc::ptr_eq(
            &next.tracks_audio[1].notes,
            &d.tracks_audio[1].notes
        ));
        let mut shifted = reuse();
        shifted.clock[0].seconds += 0.5;
        let rebuilt =
            score::from_revision(&next.info.path, next.source.clone(), Some(shifted)).unwrap();
        assert!(!Arc::ptr_eq(
            &rebuilt.tracks_audio[1].notes,
            &d.tracks_audio[1].notes
        ));
    }

    #[test]
    fn invalid_preview_rolls_back_and_cancels_save() {
        let ctx = egui::Context::default();
        let mut app = crate::bend_tests::scheduling_fixture();
        app.new_score(&ctx);
        let old = app.current.as_ref().unwrap().source.clone();
        app.submit_edit(&ctx, digit(1, 37, false));
        app.submit_edit(&ctx, Op::Save);
        let start = Instant::now();
        while app.shell.editor.busy() {
            assert!(start.elapsed() < Duration::from_secs(10));
            app.drain_edit(&ctx, |_| panic!("failed draft should not be saved"));
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(app.shell.editor.tab.cells.is_empty());
        assert!(!app.shell.editor.tab.status.is_empty());
        assert!(!app.shell.editor.tab.save_after);
        assert!(Arc::ptr_eq(&old, &app.current.as_ref().unwrap().source));
    }
}
