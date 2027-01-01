mod audition;
mod bars;
mod blank;
mod chart;
mod instant;
mod navigation;
mod palette;
mod remote;
mod tracks;
use palette::{icon, Input};

use crate::{
    score::{self, LoadedDoc},
    ui_theme::studio::*,
    GpStudio,
};
use anyhow::{Context, Result};
use egui::{self, Key, Ui};
use gp_gpif::tab::{self, Change, Fingers, Target};
use std::{io::Write, path::Path, sync::Arc};

type Snapshot = Arc<score::Draft>;
pub(crate) fn meter(
    doc: &LoadedDoc,
    mb: usize,
    slot: usize,
    voice: usize,
) -> Option<(f64, f64, bool)> {
    let info = doc.layout.master_bars.get(mb)?;
    let capacity = crate::view::time_quarters(
        doc.layout.master_bars[..=mb]
            .iter()
            .rev()
            .find_map(|m| m.time.as_deref()),
    );
    let bar = doc.score_model.performed_bar(mb, slot)?;
    let beats = match bar.voices.get(voice) {
        Some(beats) => beats.as_slice(),
        None if voice == 0 => &[],
        None => return None,
    };
    let sum = beats.iter().map(|b| b.duration.to_f64()).sum::<f64>();
    let bad =
        !info.free_time && (sum > capacity + 1e-7 || (!info.anacrusis && sum < capacity - 1e-7));
    Some((sum, capacity, bad))
}
#[derive(Default)]
struct Tab {
    pending: Option<std::sync::mpsc::Receiver<instant::Finished>>,
    save_after: bool,
    typing: bool,
    tail: Option<navigation::Tail>,
    advance: bool,
    extending: Option<Target>,
    reveal_bar: Option<usize>,
    reveal_track: Option<usize>,
    cells: Vec<instant::Cell>,
    digits: Vec<i32>,
    delete_note: bool,
    prefix: Option<(Target, i32, f64)>,
    queued: std::collections::VecDeque<Op>,
    unsaved: bool,
    fresh: bool,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    saved: Option<Snapshot>,
    target: Option<Target>,
    string: Option<usize>,
    fret: i32,
    fingers: Fingers,
    input: Option<Input>,
    status: String,
}
#[derive(Default)]
pub(crate) struct Editor {
    pub open: bool,
    taiwan: bool,
    read_only: bool,
    tab: Tab,
    bar_menu: Option<bars::BarMenu>,
    clipboard: Option<tab::BarClip>,
    new_track: Option<tracks::NewTrack>,
    chart: chart::Chart,
}
pub fn chart_file(p: &Path) -> bool {
    matches!(score::extension_of(p).as_str(), "cho" | "chordpro")
}
fn confirm(msg: &str) -> bool {
    rfd::MessageDialog::new()
        .set_title("GP Studio · 未保存的编辑")
        .set_description(msg)
        .set_buttons(rfd::MessageButtons::OkCancel)
        .show()
        == rfd::MessageDialogResult::Ok
}
fn new_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = std::fs::File::create_new(path).context("请换一个新文件名，不会覆盖已有文件")?;
    if let Err(err) = file.write_all(bytes).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(err.into());
    }
    Ok(())
}
impl Editor {
    pub(crate) fn is_new_score(&self) -> bool {
        self.tab.fresh
    }
    pub fn editing_tab(&self) -> bool {
        self.open && !self.taiwan
    }
    pub fn selected_string(&self) -> Option<usize> {
        self.open.then_some(self.tab.target?).map(|t| t.string)
    }
    pub fn select_string(&mut self, string: usize) {
        self.tab.prefix = None;
        self.tab.string = Some(string);
    }
    pub fn reset_tab(&mut self) {
        self.tab = Tab::default();
        self.bar_menu = None;
        self.clipboard = None;
        self.new_track = None;
        self.taiwan = false;
        self.read_only = false;
    }
    pub fn chart_visible(&self) -> bool {
        self.open && self.taiwan
    }
    pub fn preview(&mut self, ui: &mut Ui) {
        if self.read_only {
            ui.horizontal(|ui| {
                ui.add_space(20.);
                if ui.button("返回编辑   Esc").clicked() {
                    self.read_only = false;
                }
            });
        }
        self.chart.preview(ui)
    }
    pub fn dirty(&self) -> bool {
        self.tab.pending.is_some() || self.tab.changed() || self.chart.dirty()
    }
}
#[cfg(test)]
fn changed_doc(doc: &LoadedDoc, target: Target, action: Change) -> Result<LoadedDoc> {
    revise(&doc.info.path, &doc.source, target, action)
}
fn revise(path: &Path, source: &score::Draft, target: Target, action: Change) -> Result<LoadedDoc> {
    score::from_draft(path, patch(source, target, action)?)
}
fn patch(source: &score::Draft, target: Target, action: Change) -> Result<Snapshot> {
    let revised = tab::edit(&source.xml, target, action)?;
    #[cfg(test)]
    gp_gpif::structure::check_consistency(&gp_gpif::GpifDocument::parse(&revised)?, "编辑验证")?;
    Ok(source.revised(revised))
}
enum Op {
    Edit(Target, Change),
    Fret(Target, Change, bool),
    Undo,
    Redo,
    Save,
    Voice(usize),
    Seek(f64),
}
impl GpStudio {
    pub(crate) fn rename_track(&mut self, ctx: &egui::Context, track: usize, name: String, save: bool) {
        if name != self.mix[track].name {
            self.submit_edit(ctx, Op::Edit(Target::default(), Change::RenameTrack { track, name }));
        }
        if save {
            self.submit_edit(ctx, Op::Save);
        }
    }

    pub(crate) fn new_score(&mut self, ctx: &egui::Context) {
        if !self.confirm_tab_discard() {
            return;
        }
        match blank::document() {
            Ok(doc) => {
                self.pause();
                self.opening = None;
                self.error = None;
                self.settings_open = false;
                self.track = 0;
                self.voice = 0;
                self.zoom = 1.3;
                self.shell.linein_open = false;
                self.shell.editor.reset_tab();
                self.shell.editor.open = true;
                self.shell.editor.tab.fresh = true;
                let slots = doc
                    .tracks_audio
                    .iter()
                    .map(|a| !a.drum && crate::facet::is_electric_guitar_program(a.program))
                    .collect::<Vec<_>>();
                self.audio.load_score_lanes(&slots, None);
                if self.audio.linein_params().effect_track != Some(crate::audio::LIVE_BOARD) {
                    self.audio.linein_set_effect_track(None);
                }
                self.install_doc(ctx, doc);
            }
            Err(e) => self.error = Some(format!("无法新建乐谱 · {e:#}")),
        }
    }
    pub(crate) fn confirm_tab_discard(&self) -> bool {
        (!self.shell.editor.tab.changed() && self.shell.editor.tab.pending.is_none())
            || confirm("TAB 有未另存的修改，继续将放弃这些修改。")
    }
    pub(crate) fn confirm_editor_close(&self) -> bool {
        !self.shell.editor.dirty() || confirm("有未另存的谱面，确定放弃修改并退出吗？")
    }
    pub(crate) fn toggle_editor(&mut self) {
        let ed = &mut self.shell.editor;
        ed.tab.prefix = None;
        ed.open = !ed.open;
        if ed.open {
            if self.current.is_none() {
                ed.taiwan = true;
            }
            self.shell.linein_open = false;
            self.pause();
        }
    }
    pub(crate) fn open_chart(&mut self, path: &Path) {
        self.opening = None;
        self.pause();
        self.shell.linein_open = false;
        let ed = &mut self.shell.editor;
        ed.open = true;
        ed.taiwan = true;
        ed.read_only = false;
        ed.chart.load(path);
    }
    pub(crate) fn editor_keys(&mut self, ctx: &egui::Context) -> bool {
        if self.shell.editor.new_track.is_some() {
            return true;
        }
        // Numeric input in the popup must never reach the TAB fret shortcuts.
        if self.shell.editor.bar_menu.is_some() && egui::Popup::is_any_open(ctx) {
            return true;
        }
        let cmd = |k| ctx.input(|i| i.modifiers.command && i.key_pressed(k));
        if self.shell.editor.read_only
            && self.shell.editor.chart_visible()
            && (cmd(Key::E) || ctx.input(|i| i.key_pressed(Key::Escape)))
        {
            self.shell.editor.read_only = false;
            return true;
        }
        if cmd(Key::N) && !ctx.text_edit_focused() {
            self.new_score(ctx);
            return true;
        }
        if cmd(Key::E) {
            self.toggle_editor();
            return true;
        }
        // The card must commit its text before Ctrl+S exports the draft.
        if self.shell.track_popup.is_some() && ctx.text_edit_focused() && cmd(Key::S) {
            return true;
        }
        if !self.shell.editor.open && cmd(Key::S)
            && (self.shell.editor.is_new_score() || self.shell.editor.tab.changed() || self.shell.editor.busy())
        {
            self.submit_edit(ctx, Op::Save);
            return true;
        }
        if !self.shell.editor.open || self.settings_open {
            return false;
        }
        if cmd(Key::S) {
            if self.shell.editor.taiwan {
                self.shell.editor.chart.save()
            } else {
                self.submit_edit(ctx, Op::Save)
            }
            return true;
        }
        if self.shell.editor.tab.input.is_some() && !self.shell.editor.taiwan {
            return true;
        }
        if self.shell.editor.taiwan || ctx.text_edit_focused() {
            return false;
        }
        let tab = &mut self.shell.editor.tab;
        if ctx.input(|i| {
            i.pointer.any_pressed()
                || i.events.iter().any(|e| {
                    matches!(
                        e,
                        egui::Event::Key {
                            key: Key::ArrowUp
                                | Key::ArrowDown
                                | Key::ArrowLeft
                                | Key::ArrowRight
                                | Key::Home
                                | Key::End
                                | Key::Escape,
                            pressed: true,
                            ..
                        }
                    )
                })
        }) {
            tab.prefix = None;
        }
        if tab.tail.is_some()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowLeft))
        {
            tab.tail = None;
            tab.advance = false;
            return true;
        }
        if self.opening.is_none()
            && !self.playing
            && !ctx.egui_wants_keyboard_input()
            && self.current.as_ref().is_some_and(|d| {
                matches!(score::extension_of(&d.info.path).as_str(), "gp" | "gpif")
                    && d.score_model
                        .tracks
                        .get(self.track)
                        .is_some_and(|t| !t.percussion && !t.tuning.is_empty())
            })
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowRight))
        {
            tab.advance = true;
            return true;
        }
        if self.opening.is_none()
            && (tab.pending.is_none() || tab.typing || tab.extending.is_some())
        {
            if !ctx.egui_wants_keyboard_input()
                && ctx.input(|i| {
                    i.events.iter().any(|event| {
                        matches!(event, egui::Event::Key {
                    key: Key::Backspace | Key::Delete, pressed: true, repeat: false, modifiers, ..
                } if modifiers.is_none())
                    })
                })
            {
                tab.delete_note = true;
                tab.prefix = None;
                return true;
            }
            ctx.input_mut(|i| {
                i.events.retain(|e| {
                    if let egui::Event::Key {
                        key,
                        pressed: true,
                        repeat,
                        modifiers,
                        ..
                    } = e
                    {
                        // egui normalizes DigitN and NumpadN to the same key.
                        if let Ok(digit) = key.name().parse::<i32>() {
                            if !modifiers.is_none() {
                                return true;
                            }
                            if !repeat {
                                tab.digits.push(digit);
                            }
                            return false;
                        }
                    }
                    true
                })
            });
            if !tab.digits.is_empty() {
                return true;
            }
        }
        if let Some(count) = self
            .current
            .as_ref()
            .and_then(|d| d.score_model.tracks.get(self.track))
            .map(|tr| tr.tuning.len())
        {
            let tab = &mut self.shell.editor.tab;
            if let Some(t) = tab.target.filter(|t| count > 0 && t.string < count) {
                for (key, string) in [
                    (Key::ArrowUp, (t.string + 1).min(count - 1)),
                    (Key::ArrowDown, t.string.saturating_sub(1)),
                ] {
                    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key)) {
                        tab.string = Some(string);
                        return true;
                    }
                }
            }
        }
        if ctx.egui_wants_keyboard_input() {
            return false;
        }
        if cmd(Key::Y) || (cmd(Key::Z) && ctx.input(|i| i.modifiers.shift)) {
            self.submit_edit(ctx, Op::Redo);
            return true;
        }
        if cmd(Key::Z) {
            self.submit_edit(ctx, Op::Undo);
            return true;
        }
        false
    }
    pub(crate) fn edit_panel(&mut self, ui: &mut Ui) {
        if self.shell.editor.chart_visible() && self.shell.editor.read_only {
            return;
        }
        if !self.shell.editor.open {
            return;
        }
        let mut action = None;
        let ed = &mut self.shell.editor;
        egui::Panel::right("score-editor")
            .exact_size(if ed.taiwan { 366. } else { 324. })
            .resizable(false)
            .frame(egui::Frame::NONE.fill(TRANSPORT_BG).inner_margin(14))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6., 8.);
                ui.horizontal(|ui| {
                    if self.current.is_some() {
                        if !ed.taiwan && icon(ui, "+", "新建音轨", false, !ed.busy()) {
                            ed.new_track = Some(Default::default());
                        }
                        if icon(ui, 2, "音符编辑", !ed.taiwan, true) {
                            ed.taiwan = false
                        }
                    }
                    if icon(ui, "C/G", "台湾谱", ed.taiwan, true) {
                        ed.taiwan = true
                    }
                    if ed.tab.pending.is_some() {
                        ui.spinner();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icon(ui, "×", "收起编辑器", false, true) {
                            ed.open = false
                        }
                    });
                });
                ui.separator();
                if ed.taiwan {
                    ed.chart.controls(ui, &mut ed.read_only);
                } else if let Some(doc) = &self.current {
                    ui.add_enabled_ui(self.opening.is_none() && ed.new_track.is_none(), |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("note-inspector")
                            .show(ui, |ui| {
                                action = ed.tab.panel(ui, doc, self.track, self.voice, self.pos);
                            });
                    });
                }
            });
        ed.tab.delete_note = false;
        ed.tab.digits.clear();
        if let Some(a) = action {
            if let Op::Edit(t, Change::ExtendBar) = &a {
                ed.tab.extending = Some(Target {
                    measure: t.measure + 1,
                    beat: 0,
                    ..*t
                });
                ed.tab.prefix = None;
            }
            self.audition(&a);
            let a = self.shell.editor.tab.wrap_tail(a);
            self.submit_edit(ui.ctx(), a)
        }
    }
    fn submit_edit(&mut self, ctx: &egui::Context, action: Op) {
        if self.opening.is_some() {
            return;
        }
        let tab = &mut self.shell.editor.tab;
        if !matches!(action, Op::Fret(..) | Op::Edit(_, Change::ExtendBar)) {
            tab.prefix = None;
        }
        if tab.pending.is_some() {
            if matches!(action, Op::Save) {
                tab.save_after = true;
            } else if matches!(action, Op::Undo | Op::Redo)
                || tab.typing
                || (tab.extending.is_some() && matches!(action, Op::Fret(..)))
            {
                if matches!(action, Op::Seek(_) | Op::Voice(_)) {
                    return self.tab_op(action);
                }
                tab.typing &= action.is_cell();
                tab.preview(&action);
                tab.queued.push_back(action);
                ctx.request_repaint();
            }
            return;
        }
        let Some(current) = self.current.as_ref() else {
            return;
        };
        let source = match &action {
            Op::Edit(..) | Op::Fret(..) => current.source.clone(),
            Op::Undo => {
                if let Some(data) = tab.undo.last() {
                    data.clone()
                } else {
                    return;
                }
            }
            Op::Redo => {
                if let Some(data) = tab.redo.last() {
                    data.clone()
                } else {
                    return;
                }
            }
            Op::Save => {
                let fresh = tab.fresh;
                self.tab_op(action);
                if fresh && !self.shell.editor.is_new_score() {
                    if let Some(doc) = &self.current {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!(
                            "{} - GP Studio",
                            doc.info.title
                        )));
                    }
                }
                return;
            }
            _ => return self.tab_op(action),
        };
        let path = current.info.path.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let tail: Vec<_> = if action.is_cell() {
            let max = (16 * 1024 * 1024 / source.xml.len().max(1)).min(8);
            tab.queued
                .iter()
                .take(max)
                .take_while(|v| v.is_cell())
                .filter_map(Op::patch)
                .collect()
        } else {
            Vec::new()
        };
        let reuse = if let Some(cell) = action.cell().filter(|_| current.tracks_audio.len() > 1) {
            let mut touched = vec![cell.target.slot];
            touched.extend(tail.iter().map(|(t, _, _)| t.slot));
            Some(score::AudioReuse {
                clock: current.timeline.bars.clone(),
                tracks: current.tracks_audio.clone(),
                touched,
            })
        } else {
            None
        };
        tab.typing = action.is_cell() && tab.queued.iter().all(Op::is_cell);
        if tab.queued.is_empty() {
            tab.preview(&action);
        }
        ctx.request_repaint();
        tab.pending = Some(rx);
        self.pause();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(instant::build(&path, source, action, tail, reuse));
            ctx.request_repaint();
        });
    }
    pub(crate) fn poll_edit(&mut self, ctx: &egui::Context) {
        self.drain_edit(ctx, |app| app.submit_edit(ctx, Op::Save));
    }

    fn drain_edit(&mut self, ctx: &egui::Context, save: impl FnOnce(&mut Self)) {
        let tab = &mut self.shell.editor.tab;
        let Some(rx) = tab.pending.as_ref() else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(v) => Some(v),
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(40));
                return;
            }
            Err(_) => None,
        };
        tab.pending = None;
        tab.typing = false;
        if !matches!(&result, Some(instant::Finished { result: Ok(_), .. })) {
            tab.prefix = None;
            tab.queued.clear();
            tab.extending = None;
            tab.advance = false;
            tab.cells.clear();
            tab.target = None;
            tab.save_after = false;
        }
        let Some(instant::Finished {
            action,
            result,
            undo,
            consumed,
        }) = result
        else {
            tab.status = "编辑任务已中断".into();
            self.finish_mcp_edit(Some("编辑任务已中断".into()));
            return;
        };
        let error = result.as_ref().err().map(|e| format!("{e:#}"));
        if result.is_ok() {
            tab.queued.drain(..consumed);
        }
        self.apply_edit(action, result, undo);
        self.finish_mcp_edit(error);
        while let Some(next) = self.shell.editor.tab.queued.pop_front() {
            self.submit_edit(ctx, next);
            if self.shell.editor.tab.pending.is_some() {
                return;
            }
        }
        if std::mem::take(&mut self.shell.editor.tab.save_after) {
            save(self)
        }
    }
    fn tab_op(&mut self, action: Op) {
        if self.opening.is_some() {
            return;
        }
        if let Op::Voice(v) = action {
            self.voice = v;
            self.shell.reload = true;
            self.shell.editor.tab.target = None;
            return;
        }
        if let Op::Seek(t) = action {
            self.pause();
            self.seek_to(t);
            return;
        }
        let Some(current) = self.current.as_ref() else {
            return;
        };
        let tab = &mut self.shell.editor.tab;

        let result = match &action {
            Op::Save => {
                let ext = score::extension_of(&current.info.path);
                let stem = current
                    .info
                    .path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy();
                let Some(mut path) = rfd::FileDialog::new()
                    .set_title(if tab.fresh {
                        "保存新建 GP8 乐谱"
                    } else {
                        "另存乐谱副本"
                    })
                    .add_filter("乐谱", &[&ext])
                    .set_file_name(if tab.fresh {
                        format!("{stem}.gp")
                    } else {
                        format!("{stem} - 编辑.{ext}")
                    })
                    .save_file()
                else {
                    return;
                };
                path.set_extension(ext);
                match current
                    .source
                    .export()
                    .and_then(|data| new_file(&path, &data))
                {
                    Ok(()) => {
                        tab.saved = Some(current.source.clone());
                        tab.unsaved = false;
                        tab.status = format!("已保存 · {}", path.display());
                        if tab.fresh {
                            tab.fresh = false;
                            let doc = self.current.as_mut().unwrap();
                            doc.info.name = path
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned();
                            doc.info.title = path
                                .file_stem()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned();
                            doc.info.path = path;
                            let info = doc.info.clone();
                            self.info_upsert(&info);
                        }
                    }
                    Err(e) => tab.status = format!("{e:#}"),
                }
                return;
            }
            Op::Edit(t, c) | Op::Fret(t, c, _) => {
                revise(&current.info.path, &current.source, *t, c.clone())
            }
            Op::Undo | Op::Redo => {
                let Some(bytes) = (if matches!(action, Op::Undo) {
                    tab.undo.last()
                } else {
                    tab.redo.last()
                }) else {
                    return;
                };
                score::from_draft(&current.info.path, bytes.clone())
            }
            Op::Voice(_) | Op::Seek(_) => return,
        };
        self.apply_edit(action, result, Vec::new())
    }
    fn apply_edit(&mut self, action: Op, result: Result<LoadedDoc>, undo: Vec<Snapshot>) {
        let Some(current) = self.current.as_mut() else {
            return;
        };
        let tab = &mut self.shell.editor.tab;
        if matches!(action, Op::Undo | Op::Redo) {
            tab.cells.clear();
        }
        let mut doc = match result {
            Ok(v) => v,
            Err(e) => {
                tab.status = format!("无法应用 · {e:#}");
                if matches!(action, Op::Edit(_, Change::RenameTrack { .. })) {
                    self.error = Some(tab.status.clone());
                }
                return;
            }
        };
        // Reuse the current hit regions during the short interval before the new atlas arrives.
        let index = current.timeline.index_at(self.pos);
        doc.timeline.stops = std::mem::take(&mut current.timeline.stops);
        doc.timeline.stops.retain(|s| s.mb < doc.info.bars);
        if doc.info.bars > current.info.bars
            && matches!(action, Op::Edit(_, Change::ExtendBar) | Op::Redo)
        {
            navigation::preview_last_bar(&mut doc);
        }
        let index = tab.restore_tail(&mut doc, index, self.pos, self.track, self.voice, &action);
        if let Op::Edit(target, _) | Op::Fret(target, _, _) = &action {
            if target.slot == doc.layout.staff_slot_of_track(self.track)
                && target.voice == self.voice
            {
                navigation::refresh_times(current, &mut doc, *target);
            }
        }
        let cursor = doc.timeline.stops.get(index);
        let mut new_pos = self.pos;
        if let Some(cursor) = cursor.filter(|_| tab.tail.is_none()) {
            if let Some(clock) = doc
                .timeline
                .bars
                .iter()
                .find(|b| b.mb == cursor.mb && b.pass == cursor.pass)
            {
                let slot = doc.layout.staff_slot_of_track(self.track);
                if let Some(v) = doc
                    .score_model
                    .bar_of(cursor.mb, slot)
                    .and_then(|bar| bar.voices.get(self.voice))
                {
                    let onset = v
                        .iter()
                        .take(cursor.beat.min(v.len().saturating_sub(1)))
                        .map(|b| b.duration.to_f64())
                        .sum();
                    new_pos = clock.start_sec + clock.offset(onset);
                }
            }
        }
        if let Op::Edit(t, change) = &action {
            let focus = match change {
                Change::ExtendBar => {
                    tab.extending = None;
                    tab.reveal_bar = Some(t.measure + 1);
                    Some(t.measure + 1)
                }
                Change::PasteBars { before, .. } => Some(t.measure + usize::from(!before)),
                Change::RepeatRange { .. } => Some(t.measure),
                Change::InsertBars { before, .. } => Some(t.measure + usize::from(!before)),
                Change::RemoveBars(_) => Some(t.measure.min(doc.info.bars.saturating_sub(1))),
                _ => None,
            };
            if let Some(mb) = focus {
                if let Some(clock) = doc.timeline.bars.iter().find(|b| b.mb == mb) {
                    new_pos = clock.start_sec;
                }
            }
        }
        if let Op::Edit(_, Change::Move { string, .. }) = &action {
            tab.string = Some(*string);
        }
        let tracks_changed = current.info.tracks.len() != doc.info.tracks.len();
        if tracks_changed {
            doc.timeline.stops.clear();
            tab.tail = None;
            tab.advance = false;
            tab.string = None;
            tab.cells.clear();
            tab.prefix = None;
            tab.input = None;
            let anchor = doc
                .timeline
                .bars
                .iter()
                .rev()
                .find(|v| v.start_sec <= self.pos);
            tab.reveal_bar = anchor.map(|b| b.mb);
            new_pos = anchor.map_or(0., |v| v.start_sec);
        }
        let old = current.source.clone();
        tab.saved.get_or_insert_with(|| old.clone());
        match action {
            Op::Undo => {
                tab.undo.pop();
                tab.redo.push(old);
            }
            Op::Redo => {
                tab.redo.pop();
                tab.undo.push(old);
            }
            Op::Fret(_, _, true) if !tab.undo.is_empty() => tab.redo.clear(),
            _ => {
                tab.undo.push(old);
                tab.redo.clear();
            }
        }
        tab.undo.extend(undo);
        while tab.undo.len() > 1
            && (tab.undo.len() > 40
                || tab.undo.iter().map(|s| s.xml.len()).sum::<usize>() > 96 * 1024 * 1024)
        {
            tab.undo.remove(0);
        }
        tab.unsaved = tab
            .saved
            .as_ref()
            .is_some_and(|s| !Arc::ptr_eq(s, &doc.source));
        tab.target = None;
        tab.status.clear();
        self.pause();
        if tracks_changed {
            self.sync_track_count(&doc);
        }
        for ((m, a), name) in self.mix.iter_mut().zip(&doc.tracks_audio).zip(&doc.info.tracks) {
            m.name.clone_from(name);
            m.notes = a.notes.clone();
        }
        crate::assign_bend_channels(&mut self.mix);
        self.mcp.revision += 1;
        self.current = Some(doc);
        self.clear_loop();
        self.render.cancel_current();
        self.retire_building();
        // Keep the previous paper visible while the new revision renders.
        self.requested_layout = None;
        self.synced_view = self.prepared.as_ref().map(|v| (v.id, self.track));
        self.plan_cache = None;
        self.layout_changed_at = None;
        if (action.is_cell() || matches!(action, Op::Edit(_, Change::Chord { .. })))
            && !self.playing
        {
            // Rebuilding a paused draft must not flush a still ringing preview.
            self.pos = new_pos.clamp(0., self.total());
            self.reset_note_cursors();
            self.follow_key = None;
        } else {
            let advance = self.shell.editor.tab.advance;
            self.seek_to(new_pos);
            self.shell.editor.tab.advance = advance;
        }
        self.rebuild_clicks();
    }
}

impl Tab {
    fn typed_fret(&mut self, target: Target, time: f64) -> Option<bool> {
        if self.digits.is_empty() {
            return None;
        }
        let mut merge = false;
        for (i, digit) in self.digits.drain(..).enumerate() {
            if let Some((t, first, at)) = self.prefix.take() {
                let fret = first * 10 + digit;
                if t == target && (0.0..=0.8).contains(&(time - at)) && fret <= 36 {
                    self.fret = fret;
                    merge = i == 0;
                    continue;
                }
            }
            merge = false;
            self.fret = digit;
            if (1..=3).contains(&digit) {
                self.prefix = Some((target, digit, time))
            }
        }
        self.fingers.muted = false;
        Some(merge)
    }
    fn changed(&self) -> bool {
        self.saved.is_some() && self.unsaved
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> LoadedDoc {
        score::from_bytes(
            Path::new("fixture.gp"),
            Arc::from(include_bytes!("../tests/fixtures/Empty.gp").as_slice()),
        )
        .unwrap()
    }
    fn put(fret: i32) -> Change {
        Change::Put {
            fret,
            open: 50,
            written_offset: 12,
            fingers: Fingers {
                left: "I".into(),
                right: "M".into(),
                tap: true,
                palm: true,
                short: true,
                ..Default::default()
            },
        }
    }
    #[test]
    fn history_reloads_audio_and_invalidates_redo_after_branching() {
        let mut app = crate::bend_tests::scheduling_fixture();
        app.playing = false;
        let orig = sample();
        let data = orig.source.clone();
        app.current = Some(orig);
        let t = Target {
            string: 2,
            ..Default::default()
        };
        app.tab_op(Op::Edit(t, put(8)));
        assert!(app.shell.editor.dirty());
        let edited = app.current.as_ref().unwrap().source.clone();
        app.tab_op(Op::Undo);
        assert_eq!(app.current.as_ref().unwrap().source, data);
        assert!(!app.shell.editor.dirty());
        app.tab_op(Op::Redo);
        assert_eq!(app.current.as_ref().unwrap().source, edited);
        app.tab_op(Op::Undo);
        app.tab_op(Op::Edit(t, put(10)));
        assert!(app.shell.editor.tab.redo.is_empty());
    }
    #[test]
    fn changing_one_fret_leaves_shared_chords_intact() {
        let orig = sample();
        let t = Target {
            string: 2,
            ..Default::default()
        };
        let doc = changed_doc(&orig, t, put(8)).unwrap();
        let next = changed_doc(&doc, t, put(9)).unwrap();
        let counts = |d: &LoadedDoc| {
            let xml = &d.source.xml;
            let gp = gp_gpif::GpifDocument::parse(&xml).unwrap();
            (
                gp.bars.len(),
                gp.voices.len(),
                gp.beats.len(),
                gp.notes.len(),
            )
        };
        assert_eq!(counts(&doc), counts(&next));
        let beats = &doc.score_model.bar_of(0, 0).unwrap().voices[0];
        let n = &beats[0].notes[0];
        assert_eq!((n.fret, n.midi), (Some(8), Some(58)));
        assert!(n.tapped && n.palm_muted && n.accent.is_staccato());
        assert_eq!((&*n.left_finger, &*n.right_finger), ("I", "M"));
        assert_eq!(beats[1].notes[0].fret, Some(7));
        assert_eq!(beats[0].notes.len(), 3);
        assert_ne!(
            doc.tracks_audio[0].notes[0]
                .pitches
                .iter()
                .map(|p| p.midi)
                .collect::<Vec<_>>(),
            orig.tracks_audio[0].notes[0]
                .pitches
                .iter()
                .map(|p| p.midi)
                .collect::<Vec<_>>()
        );
        let before = gp_container::members(&orig.source.export().unwrap()).unwrap();
        let after = gp_container::members(&doc.source.export().unwrap()).unwrap();
        for (name, data) in before {
            if !name.ends_with("score.gpif") {
                assert!(after[&name] == data);
            }
        }
    }
    #[test]
    fn rest_insert_add_remove_and_dotted_duration() {
        let doc = changed_doc(&sample(), Target::default(), Change::InsertRest).unwrap();
        let t = Target {
            string: 2,
            beat: 1,
            ..Default::default()
        };
        let doc = changed_doc(&doc, t, put(3)).unwrap();
        let doc = changed_doc(
            &doc,
            t,
            Change::Duration {
                value: 3,
                dotted: true,
            },
        )
        .unwrap();
        let beats = &doc.score_model.bar_of(0, 0).unwrap().voices[0];
        assert_eq!(beats.len(), 9);
        assert_eq!(beats[1].duration.to_f64(), 0.75);
        assert_eq!(beats[1].notes[0].midi, Some(53));
        let doc = changed_doc(&doc, t, Change::Delete).unwrap();
        assert!(doc.score_model.bar_of(0, 0).unwrap().voices[0][1].rest);
        let doc = changed_doc(&doc, t, Change::RemoveBeat).unwrap();
        assert_eq!(doc.score_model.bar_of(0, 0).unwrap().voices[0].len(), 8);
    }
    #[test]
    fn palette_changes_roundtrip() {
        use tab::{BeatTool as B, Mark as N, Measure as M};
        let t = Target {
            string: 2,
            ..Default::default()
        };
        let mut d = changed_doc(&sample(), t, put(8)).unwrap();
        for c in [
            Change::Rhythm {
                value: 3,
                dots: 2,
                tuplet: Some((3, 2)),
            },
            Change::Note(N::Ghost),
            Change::Note(N::Accent(8)),
            Change::Note(N::Bend(100)),
            Change::Note(N::Harmonic("Natural")),
            Change::Note(N::Slide(16)),
            Change::Note(N::Vibrato("Wide")),
            Change::Beat(B::Dynamic("FF")),
            Change::Beat(B::Lyrics("你&我".into())),
            Change::Beat(B::Text("A < B".into())),
            Change::Measure(M::Section("A".into())),
            Change::Measure(M::Time(3, 4)),
            Change::Measure(M::Key(-2)),
            Change::Measure(M::Fermata("0/1".into())),
        ] {
            d = changed_doc(&d, t, c).unwrap()
        }
        let bar = d.score_model.bar_of(0, 0).unwrap();
        let b = &bar.voices[0][0];
        let n = b.notes.iter().find(|n| n.string == 2).unwrap();
        assert!(
            n.ghost
                && n.accent.is_accent()
                && n.bend.is_some()
                && n.harmonic.is_some()
                && n.slide.unwrap().into_from_below
        );
        assert_eq!(n.vibrato, gp_render::model::Vibrato::Wide);
        assert_eq!(b.dots, 2);
        assert_eq!(b.tuplet, Some((3, 2)));
        assert_eq!(b.dynamic.as_deref(), Some("FF"));
        assert_eq!(b.lyric, "你&我");
        assert_eq!(b.text, "A < B");
        let m = &d.score_model.master_bars[0];
        assert_eq!(m.section, "A");
        assert_eq!(m.time.as_deref(), Some("3/4"));
        assert_eq!(m.accidentals, -2);
        assert_eq!(m.fermatas, [gp_layout::Rat::ZERO]);
    }
    #[test]
    fn links_and_voices() {
        let t = Target {
            string: 2,
            ..Default::default()
        };
        let dest = Target { beat: 1, ..t };
        let d = changed_doc(&sample(), t, put(8)).unwrap();
        let mut d = changed_doc(&d, dest, put(8)).unwrap();
        for on in [true, false] {
            d = changed_doc(
                &d,
                t,
                Change::Pair(
                    Box::new(Change::Note(tab::Mark::Tie(true, on))),
                    dest,
                    Box::new(Change::Note(tab::Mark::Tie(false, on))),
                ),
            )
            .unwrap();
            let beats = &d.score_model.bar_of(0, 0).unwrap().voices[0];
            assert_eq!(
                beats[0]
                    .notes
                    .iter()
                    .find(|n| n.string == 2)
                    .unwrap()
                    .tie_origin,
                on
            );
            assert_eq!(
                beats[1]
                    .notes
                    .iter()
                    .find(|n| n.string == 2)
                    .unwrap()
                    .tie_destination,
                on
            );
        }
        for voice in 1..4 {
            d = changed_doc(&d, Target { voice, ..t }, put(voice as i32)).unwrap();
            assert_eq!(
                d.score_model.bar_of(0, 0).unwrap().voices[voice][0].notes[0].fret,
                Some(voice as i32)
            );
        }
    }
    #[test]
    fn chord_replaces_single_position() {
        let t = Target::default();
        let c = palette::chord_change(0, "C", [-1, 3, 2, 0, 1, 0], &[40, 45, 50, 55, 59, 64], 12);
        let d = changed_doc(&sample(), t, c).unwrap();
        let b = &d.score_model.bar_of(0, 0).unwrap().voices[0][0];
        assert_eq!(
            b.notes.iter().map(|n| n.fret.unwrap()).collect::<Vec<_>>(),
            vec![3, 2, 0, 1, 0]
        );
        let track = &d.score_model.tracks[0];
        assert_eq!(
            gp_render::chords::name(b, track, 0, gp_render::chords::Mode::Written, false)
                .as_deref(),
            Some("C")
        );
        assert_eq!(
            gp_render::chords::name(b, track, 0, gp_render::chords::Mode::Off, false),
            None
        );
        assert!(b.text.is_empty());
    }
    #[test]
    fn direct_digit_entry_queues_and_undoes_as_one_fret() {
        let mut app = crate::bend_tests::scheduling_fixture();
        let mut doc = sample();
        doc.timeline.stops = vec![gp_render::timeline::Stop {
            t_sec: 0.,
            dur_sec: 0.5,
            mb: 0,
            beat: 0,
            pass: 1,
            page: 0,
            system: 0,
            x_mm: 0.,
            x_end_mm: 1.,
            center: true,
            y_top_mm: 0.,
            y_bottom_mm: 1.,
            rest: false,
            pitches: vec![],
        }];
        let original = doc.source.clone();
        app.current = Some(doc);
        app.track = 0;
        app.voice = 0;
        app.pos = 0.;
        app.playing = false;
        app.shell.editor.open = true;
        app.shell.editor.select_string(2);
        let ctx = egui::Context::default();
        for (time, key) in [(1.0, "Digit1"), (1.19, "Numpad2")] {
            let key = Key::from_name(key).unwrap();
            let mut input = egui::RawInput {
                time: Some(time),
                ..Default::default()
            };
            input.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
            input.events.push(egui::Event::Text(key.name().into()));
            let _ = ctx
                .run_ui(input, |ui| {
                    app.editor_keys(ui.ctx());
                    app.edit_panel(ui);
                })
                .textures_delta
                .clear();
            assert!(app.shell.editor.tab.pending.is_some());
            let cell = app
                .shell
                .editor
                .tab
                .cells
                .first()
                .expect("same-frame fret preview");
            assert_eq!(cell.label(), if time == 1.0 { "1" } else { "12" });
            assert_eq!(app.current.as_ref().unwrap().source, original);
        }
        let started = std::time::Instant::now();
        while app.shell.editor.tab.pending.is_some() {
            assert!(started.elapsed().as_secs() < 8);
            app.poll_edit(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let b = &app
            .current
            .as_ref()
            .unwrap()
            .score_model
            .bar_of(0, 0)
            .unwrap()
            .voices[0][0];
        assert_eq!(
            b.notes.iter().find(|n| n.string == 2).unwrap().fret,
            Some(12)
        );
        assert_eq!(app.shell.editor.tab.undo.len(), 1);
        for key in [Key::Backspace, Key::Delete] {
            let mut input = egui::RawInput::default();
            input.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
            ctx.run_ui(input, |ui| {
                app.editor_keys(ui.ctx());
                app.edit_panel(ui);
            })
            .textures_delta
            .clear();
            assert!(app.shell.editor.tab.pending.is_some());
            while app.shell.editor.tab.pending.is_some() {
                assert!(started.elapsed().as_secs() < 8);
                app.poll_edit(&ctx);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            let beat = &app
                .current
                .as_ref()
                .unwrap()
                .score_model
                .bar_of(0, 0)
                .unwrap()
                .voices[0][0];
            assert!(!beat.notes.iter().any(|n| n.string == 2));
            app.tab_op(Op::Undo);
        }
        app.tab_op(Op::Undo);
        assert_eq!(app.current.as_ref().unwrap().source, original);
        app.submit_edit(
            &ctx,
            Op::Fret(
                Target {
                    string: 2,
                    ..Default::default()
                },
                put(5),
                false,
            ),
        );
        for editing_text in [true, false] {
            let ctx = egui::Context::default();
            let mut input = egui::RawInput::default();
            input.events.push(egui::Event::Key {
                key: Key::Backspace,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
            ctx.run_ui(input, |ui| {
                if editing_text {
                    let mut text = String::from("abc");
                    ui.text_edit_singleline(&mut text).request_focus();
                }
                app.editor_keys(ui.ctx());
                app.edit_panel(ui);
                ui.ctx().memory_mut(|m| m.stop_text_input());
            })
            .textures_delta
            .clear();
            assert_eq!(
                app.shell.editor.tab.queued.len(),
                usize::from(!editing_text)
            );
        }
        while app.shell.editor.tab.pending.is_some() {
            assert!(started.elapsed().as_secs() < 8);
            app.poll_edit(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let beat = &app
            .current
            .as_ref()
            .unwrap()
            .score_model
            .bar_of(0, 0)
            .unwrap()
            .voices[0][0];
        assert!(!beat.notes.iter().any(|n| n.string == 2));
    }
    #[test]
    fn fret_input_respects_target_timeout_and_range() {
        let mut tab = Tab::default();
        let mut type_at = |time, string, digit| {
            tab.digits.push(digit);
            tab.typed_fret(
                Target {
                    string,
                    ..Default::default()
                },
                time,
            );
            tab.fret
        };
        assert_eq!(type_at(0., 0, 1), 1);
        assert_eq!(type_at(0.1, 1, 2), 2);
        assert_eq!(type_at(1.1, 1, 3), 3);
        assert_eq!(type_at(1.2, 1, 7), 7);
        assert_eq!(type_at(1.3, 1, 0), 0);
        assert_eq!(type_at(1.4, 1, 3), 3);
        assert_eq!(type_at(1.5, 1, 6), 36);
    }
    #[test]
    fn arrows_follow_tab_order() {
        let mut app = crate::bend_tests::scheduling_fixture();
        app.current = Some(sample());
        app.track = 0;
        app.shell.editor.open = true;
        let ctx = egui::Context::default();
        for (string, key, want) in [
            (2, Key::ArrowUp, 3),
            (2, Key::ArrowDown, 1),
            (0, Key::ArrowDown, 0),
            (5, Key::ArrowUp, 5),
        ] {
            app.shell.editor.tab.target = Some(Target {
                string,
                ..Default::default()
            });
            let mut input = egui::RawInput::default();
            input.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
            let mut output = ctx.run_ui(input, |ui| {
                assert!(app.editor_keys(ui.ctx()));
            });
            output.textures_delta.clear();
            assert_eq!(app.shell.editor.tab.string, Some(want));
        }
    }
    #[test]
    fn meter_counts_voice_and_dots_and_flags_both_directions() {
        let d = sample();
        let t = Target::default();
        assert_eq!(meter(&d, 0, 0, 0), Some((4., 4., false)));
        let short = changed_doc(&d, t, Change::RemoveBeat).unwrap();
        assert_eq!(meter(&short, 0, 0, 0), Some((3.5, 4., true)));
        let long = changed_doc(
            &d,
            t,
            Change::Rhythm {
                value: 3,
                dots: 1,
                tuplet: None,
            },
        )
        .unwrap();
        assert_eq!(meter(&long, 0, 0, 0), Some((4.25, 4., true)));
        let free = changed_doc(&long, t, Change::Measure(tab::Measure::Free)).unwrap();
        assert_eq!(meter(&free, 0, 0, 0), Some((4.25, 4., false)));
    }
    #[test]
    fn performance_changes_reach_events() {
        use tab::{BeatTool as B, Mark as N, Measure as M};
        let t = Target {
            string: 2,
            ..Default::default()
        };
        let d = changed_doc(&sample(), t, put(7)).unwrap();
        let a = |d: &LoadedDoc| {
            d.tracks_audio[0]
                .notes
                .iter()
                .map(|n| n.pitches.len())
                .sum::<usize>()
        };
        let left = changed_doc(&d, t, Change::Note(N::Tap(Some(true)))).unwrap();
        let right = changed_doc(&left, t, Change::Note(N::Tap(Some(false)))).unwrap();
        let level = |doc: &LoadedDoc| {
            doc.tracks_audio[0]
                .notes
                .iter()
                .filter(|n| n.start == 0.)
                .flat_map(|n| &n.pitches)
                .map(|p| p.velocity)
                .sum::<f32>()
        };
        assert!(level(&left) < level(&right));
        let turn = changed_doc(&d, t, Change::Note(N::Ornament("Turn"))).unwrap();
        assert_eq!(a(&turn), a(&d) + 3);
        let strum = changed_doc(&d, t, Change::Beat(B::Rasgueado)).unwrap();
        assert_eq!(a(&strum), a(&d) + 6);
        let dip = changed_doc(&d, t, Change::Beat(B::Dip)).unwrap();
        assert!(dip.tracks_audio[0].notes[0]
            .pitches
            .iter()
            .any(|p| p.bend.is_some_and(|v| v.middle < 0.)));
        let fade = changed_doc(&d, t, Change::Beat(B::Fade("FadeIn"))).unwrap();
        let mut batch = vec![];
        for p in fade.tracks_audio[0]
            .notes
            .iter()
            .filter(|n| n.start == 0.)
            .flat_map(|n| &n.pitches)
        {
            p.expression.schedule(&mut batch, 0, 0, 0., 0.5)
        }
        assert!(batch.len() > 3);
        assert_eq!(batch.first().unwrap().data2, 0);
        assert_eq!(batch.last().unwrap().data2, 127);
        let swing = changed_doc(&d, t, Change::Measure(M::Swing)).unwrap();
        let bar = &swing.timeline.bars[0];
        assert!((bar.offset(0.5) - 40. / bar.bpm).abs() < 1e-6);
        assert!((swing.timeline.clicks(2)[1].0 - bar.offset(0.5)).abs() < 1e-6);
        let hold = changed_doc(&d, t, Change::Measure(M::Fermata("0/1".into()))).unwrap();
        assert!(hold.timeline.bars[0].seconds > d.timeline.bars[0].seconds);
        assert!(hold.tracks_audio[0].notes[0].dur > d.tracks_audio[0].notes[0].dur);
        let pedal = changed_doc(
            &d,
            t,
            Change::Pedal {
                track: 0,
                position: 0.,
                down: true,
            },
        )
        .unwrap();
        let pedal = changed_doc(
            &pedal,
            t,
            Change::Pedal {
                track: 0,
                position: 0.5,
                down: false,
            },
        )
        .unwrap();
        assert!(
            (pedal.tracks_audio[0].notes[0].dur - pedal.timeline.bars[0].seconds * 0.5).abs()
                < 1e-6
        );
        let moved = changed_doc(&d, t, Change::Move { string: 3, fret: 2 }).unwrap();
        let n = moved.score_model.bar_of(0, 0).unwrap().voices[0][0]
            .notes
            .iter()
            .find(|n| n.string == 3)
            .unwrap();
        assert_eq!((n.fret, n.midi), (Some(2), Some(57)));
    }
    #[test]
    fn edit_worker_refreshes_and_undo_restores_source() {
        let mut app = crate::bend_tests::scheduling_fixture();
        let ctx = egui::Context::default();
        app.playing = false;
        app.current = Some(sample());
        let orig = app.current.as_ref().unwrap().source.clone();
        for action in [Op::Edit(Target::default(), Change::InsertRest), Op::Undo] {
            app.submit_edit(&ctx, action);
            assert!(app.shell.editor.tab.pending.is_some());
            let started = std::time::Instant::now();
            while app.shell.editor.tab.pending.is_some() {
                assert!(started.elapsed().as_secs() < 8);
                app.poll_edit(&ctx);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            assert!(app.shell.editor.tab.status.is_empty());
            if app.shell.editor.tab.changed() {
                assert_ne!(app.current.as_ref().unwrap().source, orig);
            }
        }
        assert_eq!(app.current.as_ref().unwrap().source, orig);
        assert!(!app.shell.editor.tab.redo.is_empty());
    }
    #[test]
    fn tempo_bar_and_repeat_edits() {
        let t = Target::default();
        let original = sample();
        let d = changed_doc(&original, t, Change::Tempo(Some(103))).unwrap();
        assert_eq!(d.timeline.bpm_at(0), 103.);
        let d = changed_doc(
            &d,
            t,
            Change::InsertBars {
                before: false,
                count: 1,
            },
        )
        .unwrap();
        assert_eq!(d.info.bars, original.info.bars + 1);
        assert!(meter(&d, 1, 0, 0).unwrap().2);
        let d = changed_doc(&d, Target { measure: 1, ..t }, Change::RemoveBars(1)).unwrap();
        assert_eq!(d.info.bars, original.info.bars);
        let d = changed_doc(&d, t, Change::Measure(tab::Measure::Repeat(true))).unwrap();
        let d = changed_doc(
            &d,
            Target { measure: 1, ..t },
            Change::Measure(tab::Measure::RepeatCount(3)),
        )
        .unwrap();
        assert_eq!(d.timeline.order.iter().filter(|b| b.mb == 0).count(), 3);
    }
}
