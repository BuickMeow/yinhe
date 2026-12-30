//! PR 音符/选区右键编辑弹层：上方属性字段，下方沿用原有命令菜单。
//!
//! 与 anchor_popup 共用 `object_popup::show_shell` 的弹层外壳与关闭生命周期；
//! 单击音符按 id 精确编辑，选区按当前选区批量相对编辑，不改变用户选区。

use eframe::egui;
use rust_i18n::t;

use yinhe_editor_core::document::Document;
use yinhe_editor_core::document::note_edit::NoteField;
use yinhe_editor_core::num_expr::NumOp;
use yinhe_types::{NOTE_NAMES, Note, NoteSource};

use super::context_menu::{PrMenuCtx, PrMenuKind, build_menu};
use crate::arrange::context_menu::TimelineMenuAction;
use crate::context_menu_target::{MenuDocIdentity, NoteTarget};

#[derive(Clone)]
pub(crate) struct NotePopupRequest {
    pub doc_id: u64,
    pub pos: egui::Pos2,
    pub opened_frame: u64,
    pub ctx: PrMenuCtx,
    pub count: Option<usize>,
    pub group_inputs: [String; 4],
    pub single_fields: [String; 4],
    pub single_init: bool,
}

impl NotePopupRequest {
    pub(crate) fn new(
        doc_id: u64,
        pos: egui::Pos2,
        opened_frame: u64,
        ctx: PrMenuCtx,
        count: Option<usize>,
    ) -> Self {
        Self {
            doc_id,
            pos,
            opened_frame,
            ctx,
            count,
            group_inputs: Default::default(),
            single_fields: Default::default(),
            single_init: false,
        }
    }
}

#[derive(Default)]
pub(crate) struct NotePopupOutcome {
    pub changed: bool,
    pub action: Option<TimelineMenuAction>,
}

fn request_id() -> egui::Id {
    egui::Id::unique("yinhe_note_edit_popup")
}

pub(crate) fn request(ctx: &egui::Context, req: NotePopupRequest) {
    ctx.data_mut(|d| d.insert_temp(request_id(), req));
}

fn find_note(doc: &Document, target: &NoteTarget) -> Option<Note> {
    (*doc.data.model)
        .key_notes_in_range(
            target.key,
            target.start_tick,
            target.start_tick.saturating_add(1),
        )
        .find(|n| {
            n.id == target.id
                && n.track == target.track
                && n.start_tick == target.start_tick
                && n.end_tick == target.end_tick
        })
        .copied()
}

/// 同一键/轨、覆盖当前目标起点的所有候选音符（用于切换完全重叠候选）。
fn stacked_note_candidates(doc: &Document, target: &NoteTarget) -> Vec<Note> {
    let start = target.start_tick;
    (*doc.data.model)
        .key_notes_in_range(target.key, start, start.saturating_add(1))
        .filter(|n| n.track == target.track && n.start_tick <= start && n.end_tick > start)
        .copied()
        .collect()
}

fn target_selection(
    target: &NoteTarget,
) -> (
    yinhe_core::Selection,
    yinhe_editor_core::edit_state::SelRectState,
) {
    let end_tick = target.end_tick.max(target.start_tick.saturating_add(1));
    let mut selection = yinhe_core::Selection::default();
    selection.add_rect_track(
        target.start_tick,
        end_tick,
        target.key,
        target.key,
        target.track,
        target.track,
    );
    selection.set_members([target.id]);
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    sel_rect.push_rect(
        (
            target.start_tick as f64,
            end_tick as f64,
            target.key,
            target.key,
        ),
        false,
    );
    (selection, sel_rect)
}

fn apply_single_field(
    doc: &mut Document,
    target: &NoteTarget,
    field: NoteField,
    value: f64,
    label: &str,
) -> bool {
    if find_note(doc, target).is_none() {
        return false;
    }
    let (selection, sel_rect) = target_selection(target);
    let before = doc.capture_snapshot();
    let result = doc.with_selection_override(selection, sel_rect, |d| {
        d.apply_note_field_edit(field, &[NumOp::Set(value)])
    });
    if let Some(action) = result {
        doc.push_undo(action, label, before);
        doc.data.bump_revision();
        doc.edit.pianoroll_view.base.dirty = true;
        doc.edit.arrange_view.base.dirty = true;
        true
    } else {
        false
    }
}

fn apply_group_op(doc: &mut Document, field: NoteField, ops: &[NumOp], label: &str) -> bool {
    if doc.edit.selected.is_empty() {
        return false;
    }
    let before = doc.capture_snapshot();
    let result = doc.apply_note_field_edit(field, ops);
    if let Some(action) = result {
        doc.push_undo(action, label, before);
        doc.edit.pianoroll_view.base.dirty = true;
        doc.edit.arrange_view.base.dirty = true;
        true
    } else {
        false
    }
}

fn parse_value(text: &str, base: f64) -> Option<f64> {
    crate::widgets::numeric_input::decimal_parser_with_base(text, base)
}

fn field_row(ui: &mut egui::Ui, label: &str, width: f32, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [
                crate::scaling::scaled_font(ui.ctx(), 78.0),
                crate::widgets::control::h(ui.ctx()),
            ],
            egui::Label::new(label),
        );
        add(ui);
        let _ = width;
    });
}

pub(crate) fn show(ctx: &egui::Context, doc: &mut Document) -> NotePopupOutcome {
    let mut outcome = NotePopupOutcome::default();
    let Some(mut req) = ctx.data(|d| d.get_temp::<NotePopupRequest>(request_id())) else {
        return outcome;
    };
    if req.doc_id != doc.doc_id || req.ctx.doc.doc_id != doc.doc_id {
        ctx.data_mut(|d| d.remove::<NotePopupRequest>(request_id()));
        return outcome;
    }
    if req.ctx.doc.revision != doc.data.revision {
        // 外部编辑（撤销/别的操作）后仍按 id 目标重新校验；无效则关闭。
        if let PrMenuKind::Note(target) = &req.ctx.kind
            && find_note(doc, target).is_none()
        {
            ctx.data_mut(|d| d.remove::<NotePopupRequest>(request_id()));
            return outcome;
        }
        req.ctx.doc.revision = doc.data.revision;
    }
    if matches!(req.ctx.kind, PrMenuKind::Selection) && doc.edit.selected.is_empty() {
        ctx.data_mut(|d| d.remove::<NotePopupRequest>(request_id()));
        return outcome;
    }

    let field_w = crate::scaling::scaled_font(ctx, 112.0);
    let label_w = crate::scaling::scaled_font(ctx, 78.0);
    let base_width = label_w + field_w + crate::scaling::scaled_font(ctx, 36.0);
    let menu_width = build_menu(&req.ctx).content_width(ctx);
    let width = crate::widgets::popup::clamp_width(ctx, base_width.max(menu_width));

    let note = if let PrMenuKind::Note(target) = &req.ctx.kind {
        let Some(note) = find_note(doc, target) else {
            ctx.data_mut(|d| d.remove::<NotePopupRequest>(request_id()));
            return outcome;
        };
        if !req.single_init {
            req.single_fields = [
                note.start_tick.to_string(),
                target.key.to_string(),
                note.end_tick.saturating_sub(note.start_tick).to_string(),
                note.velocity.to_string(),
            ];
            req.single_init = true;
        }
        Some((note, *target))
    } else {
        None
    };

    let mut menu_action: Option<TimelineMenuAction> = None;
    let mut changed = false;
    let area_id = egui::Id::unique("yinhe_note_edit_popup_area");
    let close = crate::widgets::object_popup::show_shell(
        ctx,
        area_id,
        req.pos,
        req.opened_frame,
        width,
        |ui| {
            let body_top = ui.cursor().min.y;
            if let Some((current_note, target)) = note {
                let header = format!(
                    "{} {}",
                    NOTE_NAMES[(target.key % 12) as usize],
                    i32::from(target.key) / 12 - 1
                );
                ui.label(egui::RichText::new(header).color(crate::theme::text_secondary()));
                let candidates = stacked_note_candidates(doc, &target);
                let mut switched = false;
                if candidates.len() > 1 {
                    ui.add_space(crate::scaling::scaled_font(ui.ctx(), 4.0));
                    let idx = candidates
                        .iter()
                        .position(|n| n.id == current_note.id)
                        .unwrap_or(0);
                    ui.label(
                        egui::RichText::new(format!(
                            "{} {}/{} · {} {}",
                            t!("event_browser.filter.notes"),
                            idx + 1,
                            candidates.len(),
                            t!("event_browser.header.velocity"),
                            current_note.velocity
                        ))
                        .color(crate::theme::text_secondary()),
                    );
                    let row_h = crate::widgets::control::h(ui.ctx());
                    ui.horizontal_wrapped(|ui| {
                        for (i, cand) in candidates.iter().enumerate() {
                            let label = format!(
                                "#{} · {} {}",
                                i + 1,
                                t!("event_browser.header.velocity"),
                                cand.velocity
                            );
                            if ui
                                .add_sized(
                                    [ui.available_width().min(field_w), row_h],
                                    crate::widgets::menu::menu_item_button(
                                        ui,
                                        cand.id == current_note.id,
                                        &label,
                                    ),
                                )
                                .clicked()
                                && cand.id != current_note.id
                            {
                                let new_target = NoteTarget::new(cand, target.key);
                                req.ctx.kind = PrMenuKind::Note(new_target);
                                req.ctx.tick = f64::from(cand.start_tick);
                                req.ctx.key = target.key;
                                req.ctx.gate = cand.end_tick.saturating_sub(cand.start_tick);
                                req.ctx.track = Some(cand.track);
                                req.single_init = false;
                                switched = true;
                            }
                        }
                    });
                }
                ui.add_space(crate::scaling::scaled_font(ui.ctx(), 4.0));
                if switched {
                    ui.close();
                    return;
                }
                let labels = [
                    t!("event_browser.header.tick").to_string(),
                    t!("dialog.filter.key").to_string(),
                    t!("dialog.filter.gate").to_string(),
                    t!("dialog.filter.velocity").to_string(),
                ];
                let mut commits: Vec<(NoteField, f64, &'static str)> = Vec::new();
                for i in 0..4 {
                    field_row(ui, &labels[i], field_w, |ui| {
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut req.single_fields[i])
                                .desired_width(field_w),
                        );
                        let submit = resp.lost_focus()
                            || (resp.has_focus()
                                && ui.input(|inp| inp.key_pressed(egui::Key::Enter)));
                        if submit {
                            let cur = match i {
                                0 => f64::from(target.start_tick),
                                1 => f64::from(target.key),
                                2 => f64::from(target.end_tick - target.start_tick),
                                _ => f64::from(target.velocity),
                            };
                            if let Some(v) = parse_value(&req.single_fields[i], cur) {
                                let valid = match i {
                                    0 => (0.0..=f64::from(u32::MAX)).contains(&v),
                                    1 => (0.0..=f64::from(yinhe_types::MAX_KEY)).contains(&v),
                                    2 => (1.0..=f64::from(u32::MAX)).contains(&v),
                                    _ => (1.0..=127.0).contains(&v),
                                };
                                if valid {
                                    let (field, label) = match i {
                                        0 => (NoteField::Tick, "undo.move_note"),
                                        1 => (NoteField::Key, "undo.move_note"),
                                        2 => (NoteField::Gate, "undo.resize_note"),
                                        _ => (NoteField::Velocity, "undo.edit_velocity"),
                                    };
                                    commits.push((field, v, label));
                                }
                            }
                            req.single_fields[i].clear();
                            req.single_init = false;
                        }
                    });
                }
                for (field, v, label) in commits {
                    let before = target;
                    if apply_single_field(doc, &before, field, v, t!(label).as_ref()) {
                        changed = true;
                        if let PrMenuKind::Note(_) = &mut req.ctx.kind {
                            let mut t = before;
                            match field {
                                NoteField::Tick => {
                                    let gate = t.end_tick - t.start_tick;
                                    t.start_tick = v.round() as u32;
                                    t.end_tick = t.start_tick.saturating_add(gate);
                                }
                                NoteField::Key => t.key = v.round() as u8,
                                NoteField::Gate => {
                                    t.end_tick = t.start_tick.saturating_add(v.round() as u32)
                                }
                                NoteField::Velocity => t.velocity = v.round() as u8,
                            }
                            if let PrMenuKind::Note(slot) = &mut req.ctx.kind {
                                *slot = t;
                            }
                            req.ctx.tick = f64::from(t.start_tick);
                            req.ctx.key = t.key;
                            req.ctx.gate = t.end_tick.saturating_sub(t.start_tick);
                            req.ctx.track = Some(t.track);
                        }
                    }
                }
            } else {
                let count = req
                    .count
                    .map(|n| format!("{n} · {}", t!("event_browser.filter.notes")))
                    .unwrap_or_else(|| t!("event_browser.filter.notes").to_string());
                ui.label(egui::RichText::new(count).color(crate::theme::text_secondary()));
                ui.add_space(crate::scaling::scaled_font(ui.ctx(), 4.0));
                let labels = [
                    t!("event_browser.header.tick").to_string(),
                    t!("dialog.filter.key").to_string(),
                    t!("dialog.filter.gate").to_string(),
                    t!("dialog.filter.velocity").to_string(),
                ];
                let mut commits: Vec<(usize, String)> = Vec::new();
                for i in 0..4 {
                    field_row(ui, &labels[i], field_w, |ui| {
                        let hint = if i == 2 { "100" } else { "0" };
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut req.group_inputs[i])
                                .hint_text(hint)
                                .desired_width(field_w),
                        );
                        let submit = resp.lost_focus()
                            || (resp.has_focus()
                                && ui.input(|inp| inp.key_pressed(egui::Key::Enter)));
                        if submit && !req.group_inputs[i].trim().is_empty() {
                            commits.push((i, req.group_inputs[i].clone()));
                            req.group_inputs[i].clear();
                        }
                    });
                }
                for (i, text) in commits {
                    let Some(v) = parse_value(&text, 0.0) else {
                        continue;
                    };
                    let (field, ops, label) = match i {
                        0 => (
                            NoteField::Tick,
                            vec![NumOp::Add(v.round())],
                            "undo.move_notes",
                        ),
                        1 => (
                            NoteField::Key,
                            vec![NumOp::Add(v.round())],
                            "undo.move_notes",
                        ),
                        2 => (
                            NoteField::Gate,
                            vec![NumOp::Mul((v / 100.0).max(0.0))],
                            "undo.resize_notes",
                        ),
                        _ => (
                            NoteField::Velocity,
                            vec![NumOp::Add(v.round())],
                            "undo.edit_velocity",
                        ),
                    };
                    if apply_group_op(doc, field, &ops, t!(label).as_ref()) {
                        changed = true;
                    }
                }
            }
            ui.separator();
            req.ctx.doc = MenuDocIdentity {
                doc_id: doc.doc_id,
                revision: doc.data.revision,
            };
            let mut menu = build_menu(&req.ctx);
            menu_action = crate::widgets::menu::popup_scroll_remaining(
                ui,
                ("note_popup_menu_scroll", area_id),
                body_top,
                |ui| crate::widgets::context_menu::render_menu(ui, &mut menu),
            );
        },
    );

    if changed {
        req.ctx.doc.revision = doc.data.revision;
    }
    outcome.changed = changed;
    outcome.action = menu_action;
    if close || outcome.action.is_some() {
        ctx.data_mut(|d| d.remove::<NotePopupRequest>(request_id()));
    } else {
        // 更新单音目标与菜单上下文（字段编辑后 id 目标仍有效）。
        let target = match &req.ctx.kind {
            PrMenuKind::Note(target) => Some(*target),
            _ => None,
        };
        if let Some(target) = target
            && let Some(fresh) = find_note(doc, &target)
        {
            let mut updated = target;
            updated.start_tick = fresh.start_tick;
            updated.end_tick = fresh.end_tick;
            updated.track = fresh.track;
            updated.velocity = fresh.velocity;
            if let PrMenuKind::Note(slot) = &mut req.ctx.kind {
                *slot = updated;
            }
            req.ctx.tick = f64::from(fresh.start_tick);
            req.ctx.key = target.key;
            req.ctx.gate = fresh.end_tick.saturating_sub(fresh.start_tick);
        }
        ctx.data_mut(|d| d.insert_temp(request_id(), req));
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_note_field_edit_is_id_scoped_and_undoable() {
        let mut doc = yinhe_test_helpers::make_test_document();
        let mut found = None;
        for key in 0u8..=yinhe_types::MAX_KEY {
            if let Some(note) = doc.data.model.key_notes(key).iter().next() {
                found = Some((*note, key));
                break;
            }
        }
        let (note, key) = found.expect("测试工程应有音符");
        let target = NoteTarget::new(&note, key);
        assert!(apply_single_field(
            &mut doc,
            &target,
            NoteField::Velocity,
            77.0,
            "edit"
        ));
        assert_eq!(find_note(&doc, &target).unwrap().velocity, 77);
        assert!(doc.undo());
        assert_eq!(find_note(&doc, &target).unwrap().velocity, note.velocity);
        assert!(doc.redo());
        assert_eq!(find_note(&doc, &target).unwrap().velocity, 77);
    }

    #[test]
    fn group_offset_applies_relative_edit() {
        let mut doc = yinhe_test_helpers::make_test_document();
        let note = doc.data.model.key_notes(60).iter().next().copied();
        let Some(note) = note else {
            return;
        };
        let old_gate = note.end_tick - note.start_tick;
        doc.edit.selected.add_rect_track(
            note.start_tick,
            note.end_tick,
            60,
            60,
            note.track,
            note.track,
        );
        doc.edit.selected.set_members([note.id]);
        assert!(apply_group_op(
            &mut doc,
            NoteField::Velocity,
            &[NumOp::Add(10.0)],
            "edit"
        ));
        assert_eq!(
            doc.data
                .model
                .key_notes(60)
                .iter()
                .find(|n| n.id == note.id)
                .unwrap()
                .velocity,
            (note.velocity + 10).min(127)
        );
        let _ = old_gate;
    }

    #[test]
    fn stacked_candidates_include_fully_overlapping_notes() {
        let mut doc = Document::empty();
        for velocity in [70u8, 100, 45] {
            doc.add_note(
                1,
                yinhe_core::NoteEvent {
                    id: 0,
                    key: 60,
                    start_tick: 100,
                    end_tick: 200,
                    velocity,
                },
            );
        }
        doc.add_note(
            1,
            yinhe_core::NoteEvent {
                id: 0,
                key: 60,
                start_tick: 100,
                end_tick: 300,
                velocity: 90,
            },
        );
        let target = doc
            .data
            .model
            .key_notes_in_range(60, 100, 101)
            .next()
            .copied()
            .expect("音符");
        let target = NoteTarget::new(&target, 60);
        let candidates = stacked_note_candidates(&doc, &target);
        assert_eq!(candidates.len(), 4, "同点覆盖的候选都应可切换");
        assert!(candidates.iter().any(|n| n.velocity == 45));
    }

    #[test]
    fn note_popup_esc_cancel_closes_menu_without_history() {
        use egui_kittest::kittest::Queryable as _;
        struct St {
            doc: Document,
            changed: bool,
        }
        let doc = yinhe_test_helpers::make_test_document();
        let mut found = None;
        for key in 0u8..=yinhe_types::MAX_KEY {
            if let Some(note) = doc.data.model.key_notes(key).iter().next() {
                found = Some((*note, key));
                break;
            }
        }
        let (note, key) = found.expect("测试工程应有音符");
        let target = NoteTarget::new(&note, key);
        let ctx = PrMenuCtx {
            doc: MenuDocIdentity {
                doc_id: doc.doc_id,
                revision: doc.data.revision,
            },
            tick: f64::from(note.start_tick),
            key,
            track: Some(note.track),
            write_track: Some(note.track),
            gate: note.end_tick.saturating_sub(note.start_tick),
            has_selection: false,
            kind: PrMenuKind::Note(target),
            grid_step: 120,
        };
        let req = NotePopupRequest::new(doc.doc_id, egui::pos2(120.0, 120.0), 0, ctx, None);
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(520.0, 620.0))
            .build_ui_state(
                |ui, st: &mut St| {
                    let out = show(ui.ctx(), &mut st.doc);
                    st.changed |= out.changed;
                },
                St {
                    doc,
                    changed: false,
                },
            );
        request(&h.ctx, req);
        h.run();
        assert!(
            h.query_by_label(t!("menu.cut").as_ref()).is_some(),
            "弹层内应呈现已确定的右键菜单内容"
        );
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(!h.state().changed);
        assert_eq!(h.state().doc.undo_past_len(), 0, "取消不应写历史");
        assert_eq!(find_note(&h.state().doc, &target), Some(note));
        assert!(
            h.ctx
                .data(|d| d.get_temp::<NotePopupRequest>(request_id()))
                .is_none(),
            "Esc 应关闭音符弹层"
        );
    }
}
