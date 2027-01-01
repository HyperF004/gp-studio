//! Measure operations are anchored to the right-click, independent of the playhead.
use super::{score, Change, Editor, GpStudio, LoadedDoc, Op, Target};
use crate::ui_theme::studio::*;
use egui::{Button, Popup, PopupCloseBehavior, Response, RichText, Ui};
use gp_gpif::tab::MAX_INSERT_BARS;

pub(super) struct BarMenu {
    measure: usize,
    count: String,
    last: usize,
    passes: u8,
}

impl Editor {
    pub(crate) fn measure_menu(
        &mut self,
        response: &Response,
        hit: Option<usize>,
        doc: &LoadedDoc,
        ready: bool,
        selection: Option<(usize, usize)>,
    ) -> Option<(usize, Change)> {
        let popup =
            Popup::context_menu(response).close_behavior(PopupCloseBehavior::CloseOnClickOutside);
        if response.secondary_clicked() {
            self.bar_menu = hit.filter(|&m| m < doc.info.bars).map(|m| {
                let (measure, last) = selection
                    .filter(|&(a, b)| a <= m && m <= b && b < doc.info.bars)
                    .unwrap_or((m, m));
                let passes = doc.layout.master_bars[last]
                    .repeat_count
                    .unwrap_or(2)
                    .clamp(2, 16) as u8;
                BarMenu {
                    measure,
                    last,
                    passes,
                    count: (last - measure + 1).to_string(),
                }
            });
        }
        if !ready || self.busy() || self.bar_menu.is_none() {
            self.bar_menu = None;
            if popup.is_open() {
                Popup::close_id(&response.ctx, popup.get_id());
            }
            return None;
        }
        let menu = self.bar_menu.as_mut()?;
        let mut result = None;
        let shown = popup.show(|ui| {
            if !matches!(score::extension_of(&doc.info.path).as_str(), "gp" | "gpif") {
                ui.label("请先将乐谱另存为 GP8 格式");
            } else if let Some(change) = menu.show(ui, doc, &mut self.clipboard) {
                result = Some((menu.measure, change));
                ui.close();
            }
        });
        if shown.is_none() || result.is_some() {
            self.bar_menu = None;
        }
        result
    }
}

impl BarMenu {
    fn show(
        &mut self,
        ui: &mut Ui,
        doc: &LoadedDoc,
        clipboard: &mut Option<gp_gpif::tab::BarClip>,
    ) -> Option<Change> {
        let total = doc.info.bars;
        let first = self.measure + 1;
        let max_delete = (total - self.measure).min(total - 1);
        ui.set_width(220.);
        ui.spacing_mut().item_spacing.y = 5.;
        ui.spacing_mut().interact_size.y = 26.;
        ui.horizontal(|ui| {
            ui.strong(if self.last == self.measure {
                format!("第 {first} 小节")
            } else {
                format!("第 {first} 至 {} 小节", self.last + 1)
            });
            ui.label(RichText::new("全部音轨").small().color(MUTED));
        });
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("小节数");
            let n = self.count.parse::<usize>().unwrap_or(0);
            if ui.add_enabled(n > 1, Button::new("−")).clicked() {
                self.count = (n - 1).to_string();
            }
            ui.add(
                egui::TextEdit::singleline(&mut self.count)
                    .char_limit(6)
                    .desired_width(52.)
                    .horizontal_align(egui::Align::Center),
            );
            if ui
                .add_enabled(n < MAX_INSERT_BARS.max(max_delete), Button::new("+"))
                .clicked()
            {
                self.count = (n + 1).to_string();
            }
        });
        let count = self.count.parse::<usize>().unwrap_or(0);
        let insert = (1..=MAX_INSERT_BARS).contains(&count);
        let valid = count > 0 && count <= total - self.measure;
        if ui
            .add_enabled(valid && insert, Button::new("复制小节"))
            .clicked()
        {
            *clipboard = Some(gp_gpif::tab::BarClip {
                xml: doc.source.clone(),
                start: self.measure,
                count,
            });
            ui.close();
            return None;
        }
        if let Some(clip) = clipboard {
            for (before, where_) in [(true, "前"), (false, "后")] {
                if ui
                    .button(format!("在选区{where_}粘贴（{} 小节）", clip.count))
                    .clicked()
                {
                    if !before {
                        self.measure = self.last
                    }
                    return Some(Change::PasteBars {
                        before,
                        clip: clip.clone(),
                    });
                }
            }
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("演奏遍数");
            ui.add(egui::DragValue::new(&mut self.passes).range(2..=16));
        });
        if ui.add_enabled(valid, Button::new("设置反复")).clicked() {
            return Some(Change::RepeatRange {
                count,
                passes: self.passes,
            });
        }
        if valid
            && (doc.layout.master_bars[self.measure].repeat_start
                && doc.layout.master_bars[self.measure + count - 1].repeat_end)
            && ui.button("清除反复").clicked()
        {
            return Some(Change::RepeatRange { count, passes: 1 });
        }
        ui.separator();
        for (before, label) in [(true, "在当前小节前插入"), (false, "在当前小节后插入")]
        {
            if ui.add_enabled(insert, Button::new(label)).clicked() {
                if !before {
                    self.measure = self.last
                }
                return Some(Change::InsertBars { before, count });
            }
        }
        ui.separator();
        let can_delete = count > 0 && count <= max_delete;
        let label = if can_delete && count > 1 {
            format!("删除第 {first} 至 {} 小节", self.measure + count)
        } else {
            "删除当前小节".into()
        };
        if ui
            .add_enabled(can_delete, Button::new(RichText::new(label).color(RED)))
            .clicked()
        {
            return Some(Change::RemoveBars(count));
        }
        if count == 0 {
            ui.colored_label(MUTED, "请输入正整数");
        } else if !insert {
            ui.colored_label(MUTED, format!("每次最多插入 {MAX_INSERT_BARS} 小节"));
        } else if !can_delete {
            let msg = if max_delete == 0 {
                "至少保留一个小节".into()
            } else {
                format!("从这里最多可删除 {max_delete} 小节")
            };
            ui.colored_label(MUTED, msg);
        }
        None
    }
}

impl GpStudio {
    pub(crate) fn edit_measures(&mut self, ctx: &egui::Context, measure: usize, change: Change) {
        let editor = &mut self.shell.editor;
        editor.open = true;
        editor.taiwan = false;
        editor.tab.input = None;
        self.submit_edit(
            ctx,
            Op::Edit(
                Target {
                    measure,
                    ..Default::default()
                },
                change,
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::{blank, changed_doc};
    use egui::{Event, PointerButton, Pos2};
    use std::time::{Duration, Instant};

    #[test]
    fn popup_targets_right_clicked_measure_and_keeps_count() {
        let ctx = egui::Context::default();
        crate::ui_theme::setup_look(&ctx);
        let doc = blank::document().unwrap();
        let mut editor = Editor::default();
        let mut chosen = None;
        let mut frame = |events| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        Pos2::ZERO,
                        egui::vec2(800., 500.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    workspace_style(ui);
                    let (_, resp) = ui
                        .allocate_exact_size(egui::vec2(800., 480.), egui::Sense::click_and_drag());
                    let hit = resp
                        .interact_pointer_pos()
                        .map(|pos| (pos.x / 200.) as usize);
                    if let Some(change) = editor.measure_menu(&resp, hit, &doc, true, Some((2, 3)))
                    {
                        chosen = Some(change)
                    }
                },
            );
            out.textures_delta.clear();
            out.shapes
                .into_iter()
                .filter_map(|s| match s.shape {
                    egui::Shape::Text(t) => {
                        Some((t.galley.text().to_string(), t.pos + t.galley.size() * 0.5))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        frame(vec![]);
        let mut click = |pos, button| {
            for pressed in [true, false] {
                frame(vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button,
                        pressed,
                        modifiers: Default::default(),
                    },
                ]);
            }
            frame(vec![]);
            frame(vec![])
        };
        let button = |labels: &[(String, Pos2)], name: &str| {
            labels
                .iter()
                .find(|v| v.0 == name)
                .unwrap_or_else(|| panic!("missing {name} in {labels:?}"))
                .1
        };
        let labels = click(egui::pos2(620., 100.), PointerButton::Secondary);
        button(&labels, "第 3 至 4 小节");
        button(&labels, "设置反复");
        click(button(&labels, "复制小节"), PointerButton::Primary);
        let labels = click(egui::pos2(375., 100.), PointerButton::Secondary);
        button(&labels, "在选区后粘贴（2 小节）");
        button(&labels, "第 2 小节");
        let labels = click(button(&labels, "+"), PointerButton::Primary);
        button(&labels, "删除第 2 至 3 小节");
        click(button(&labels, "在当前小节前插入"), PointerButton::Primary);
        assert!(matches!(
            chosen,
            Some((
                1,
                Change::InsertBars {
                    before: true,
                    count: 2
                }
            ))
        ));
    }

    #[test]
    fn batch_changes_preserve_both_track_grids() {
        let blank = blank::document().unwrap();
        let xml = &blank.source.xml;
        let (xml, _) = gp_gpif::GpifDocument::parse(&xml)
            .unwrap()
            .insert_track(&xml, Some(0))
            .unwrap();
        let original = score::from_draft(&blank.info.path, blank.source.revised(xml)).unwrap();
        let t = Target {
            measure: 1,
            ..Default::default()
        };
        let expanded = changed_doc(
            &original,
            t,
            Change::InsertBars {
                before: true,
                count: 2,
            },
        )
        .unwrap();
        assert_eq!(expanded.info.bars, 6);
        assert_eq!(expanded.score_model.tracks.len(), 2);
        for slot in 0..2 {
            for mb in 0..6 {
                let bar = expanded.score_model.bar_of(mb, slot).unwrap();
                let id = expanded.score_model.master_bars[mb].bar_ids[slot];
                if (1..=2).contains(&mb) {
                    assert!(bar.voices.is_empty());
                    assert!(!original
                        .score_model
                        .master_bars
                        .iter()
                        .any(|b| b.bar_ids.contains(&id)));
                } else {
                    let previous = if mb == 0 { 0 } else { mb - 2 };
                    assert_eq!(id, original.score_model.master_bars[previous].bar_ids[slot]);
                }
            }
        }
        let restored = changed_doc(&expanded, t, Change::RemoveBars(2)).unwrap();
        assert_eq!(restored.info.bars, 4);
        for mb in 0..4 {
            assert_eq!(
                restored.score_model.master_bars[mb].bar_ids,
                original.score_model.master_bars[mb].bar_ids
            );
        }
    }

    #[test]
    fn range_edits_anchor_at_edges_and_undo_in_one_step() {
        let ctx = egui::Context::default();
        let mut app = crate::bend_tests::scheduling_fixture();
        app.new_score(&ctx);
        let original = app.current.as_ref().unwrap().source.clone();
        let wait = |app: &mut GpStudio| {
            let start = Instant::now();
            while app.shell.editor.busy() {
                assert!(start.elapsed() < Duration::from_secs(10));
                app.poll_edit(&ctx);
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(
                app.shell.editor.tab.status.is_empty(),
                "{}",
                app.shell.editor.tab.status
            );
        };
        for (measure, edit, bars, focus) in [
            (
                0,
                Change::InsertBars {
                    before: true,
                    count: 3,
                },
                7,
                0,
            ),
            (
                3,
                Change::InsertBars {
                    before: false,
                    count: 2,
                },
                6,
                4,
            ),
            (1, Change::RemoveBars(3), 1, 0),
        ] {
            app.edit_measures(&ctx, measure, edit);
            wait(&mut app);
            let doc = app.current.as_ref().unwrap();
            assert_eq!(doc.info.bars, bars);
            assert_eq!(
                app.pos,
                doc.timeline
                    .bars
                    .iter()
                    .find(|b| b.mb == focus)
                    .unwrap()
                    .start_sec
            );
            assert_eq!(app.shell.editor.tab.undo.len(), 1);
            if bars > 4 {
                let populated = |m| !doc.score_model.bar_of(m, 0).unwrap().voices.is_empty();
                assert!(!populated(focus));
                assert!(populated(3));
            }
            app.submit_edit(&ctx, Op::Undo);
            wait(&mut app);
            assert_eq!(app.current.as_ref().unwrap().source, original);
        }
        let doc = app.current.as_ref().unwrap();
        for (measure, count) in [(0, 0), (0, 4), (3, 2)] {
            assert!(changed_doc(
                doc,
                Target {
                    measure,
                    ..Default::default()
                },
                Change::RemoveBars(count)
            )
            .is_err());
        }
    }

    #[test]
    fn repeat_selection_updates_performed_order_and_clears() {
        let doc = blank::document().unwrap();
        let target = Target {
            measure: 1,
            ..Default::default()
        };
        for count in [1, 2] {
            let edit = |d: &LoadedDoc, passes| {
                changed_doc(d, target, Change::RepeatRange { count, passes }).unwrap()
            };
            let repeated = edit(&doc, 3);
            let order = |d: &LoadedDoc| d.timeline.bars.iter().map(|b| b.mb).collect::<Vec<_>>();
            if count == 1 {
                assert_eq!(order(&repeated), [0, 1, 1, 1, 2, 3]);
            } else {
                assert_eq!(order(&repeated), [0, 1, 2, 1, 2, 1, 2, 3]);
            }
            assert_eq!(order(&edit(&repeated, 2)).len(), 4 + count);
            assert_eq!(order(&edit(&repeated, 1)), [0, 1, 2, 3]);
        }
    }
    #[test]
    fn clipboard_survives_source_removal_and_paste_is_independent() {
        let doc = blank::document().unwrap();
        let xml = &doc.source.xml;
        let (xml, _) = gp_gpif::GpifDocument::parse(xml)
            .unwrap()
            .insert_track(xml, Some(0))
            .unwrap();
        let doc = score::from_draft(&doc.info.path, doc.source.revised(xml)).unwrap();
        let t = Target::default();
        let put = |fret| Change::Put {
            fret,
            open: 40,
            written_offset: 12,
            fingers: Default::default(),
        };
        let doc = changed_doc(&doc, t, put(7)).unwrap();
        let clip = gp_gpif::tab::BarClip {
            xml: doc.source.clone(),
            start: 0,
            count: 2,
        };
        let cut = changed_doc(&doc, t, Change::RemoveBars(2)).unwrap();
        let paste = |d: &LoadedDoc, before| {
            changed_doc(
                d,
                t,
                Change::PasteBars {
                    clip: clip.clone(),
                    before,
                },
            )
            .unwrap()
        };
        let restored = paste(&cut, true);
        let copied = paste(&restored, false);
        let edited = changed_doc(&copied, t, put(12)).unwrap();
        assert_eq!(edited.info.bars, 6);
        for m in 0..6 {
            for slot in 0..2 {
                assert!(edited.score_model.bar_of(m, slot).is_some());
            }
        }
        let fret = |m| edited.score_model.bar_of(m, 0).unwrap().voices[0][0].notes[0].fret;
        assert_eq!(fret(0), Some(12));
        assert_eq!(fret(1), Some(7));
    }
}
