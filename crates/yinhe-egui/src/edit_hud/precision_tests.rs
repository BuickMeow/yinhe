use super::*;
use crate::edit_hud::{EditHudHost, HudContext, HudRenderResult, show_panel};
use crate::selection::note_fields::FieldTargetKey;
use eframe::egui::{self, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use yinhe_core::NoteEvent;
use yinhe_editor_core::audio_settings::layout::EditHudPreferences;
use yinhe_editor_core::history::UndoAction;
use yinhe_editor_core::quantize::QuantizePreset;

fn make_doc() -> Document {
    let mut doc = Document::empty();
    let n = doc.data.model.tracks.len().max(16);
    doc.edit.track_pianoroll_visible = vec![true; n];
    doc.edit.track_visible = vec![true; n];
    doc.edit.track_locked = vec![false; n];
    doc.edit.track_selected = [1u16].into_iter().collect();
    doc.edit.quantize_pianoroll = QuantizePreset::Absolute(120);
    doc.mark_saved();
    doc
}

fn add_note(doc: &mut Document, track: u16, start: u32, end: u32, key: u8, velocity: u8) -> u32 {
    doc.add_note(
        track,
        NoteEvent {
            id: 0,
            start_tick: start,
            end_tick: end,
            key,
            velocity,
        },
    )
    .expect("add note");
    doc.data.model.notes[key as usize]
        .range(start, start.saturating_add(1))
        .find(|n| n.start_tick == start && n.velocity == velocity)
        .expect("new note")
        .id
}

fn select_rect(doc: &mut Document, t0: u32, t1: u32, k0: u8, k1: u8, tr0: u16, tr1: u16) {
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(t0, t1, k0, k1, tr0, tr1);
    doc.edit.sel_rect.rects = vec![(f64::from(t0), f64::from(t1), k0, k1)];
}

fn notes_on(doc: &Document, key: u8) -> Vec<(u32, u32, u8, u16, u32)> {
    let mut out: Vec<_> = doc.data.model.notes[key as usize]
        .iter()
        .map(|n| (n.start_tick, n.end_tick, n.velocity, n.track, n.id))
        .collect();
    out.sort_by_key(|n| (n.0, n.4));
    out
}

struct TaskState {
    doc: Document,
    prefs: EditHudPreferences,
    host: EditHudHost,
    view: egui::Rect,
    actions: Vec<PrecisionTaskAction>,
}

fn task_harness(mut doc: Document, task: PrecisionTask) -> Harness<'static, TaskState> {
    doc.edit.region_draft = None;
    let host = EditHudHost {
        precision_task: Some(task),
        ..Default::default()
    };
    Harness::builder()
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
        })
        .allow_missing_glyphs()
        .with_size(egui::vec2(800.0, 600.0))
        .build_ui_state(
            move |ui, st: &mut TaskState| {
                let context = if let Some(task) = st.host.precision_task.as_ref() {
                    HudContext::Precision {
                        kind: task.kind(),
                        target_count: task.target_count(),
                    }
                } else {
                    crate::edit_hud::resolve_context(ui.ctx(), &st.doc, crate::tool::Tool::Select)
                };
                let target = FieldTargetKey::from_doc(&st.doc);
                let r: HudRenderResult = show_panel(
                    ui.ctx(),
                    st.view,
                    &context,
                    Some(target),
                    &mut st.prefs,
                    &mut st.host,
                );
                if let Some(action) = r.precision_action {
                    st.actions.push(action);
                }
                // 模拟 App 收尾：参数变化/待计算后立即刷新纯预览。
                if r.precision_changed
                    && let Some(task) = st.host.precision_task.as_mut()
                {
                    task.refresh_preview(&st.doc);
                }
                if let Some(task) = st.host.precision_task.as_mut()
                    && task.preview_dirty()
                {
                    task.refresh_preview(&st.doc);
                }
            },
            TaskState {
                doc,
                prefs: EditHudPreferences::default(),
                host,
                view: egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 600.0)),
                actions: Vec::new(),
            },
        )
}

fn click_button(h: &mut Harness<'static, TaskState>, label: &str) {
    h.get_by_role_and_label(Role::Button, label).click();
    h.step();
    h.step();
}

fn apply_disabled(h: &Harness<'static, TaskState>) -> bool {
    h.get_by_role_and_label(Role::Button, t!("edit_hud.task.apply").as_ref())
        .accesskit_node()
        .is_disabled()
}

#[test]
fn riff_task_counts_preview_commit_mixed_region_and_undo() {
    use yinhe_types::Region;
    let mut doc = make_doc();
    add_note(&mut doc, 1, 100, 200, 60, 100);
    let (rid, _) = doc
        .create_region(
            1,
            Region::swept_line((100.0, 60.0), (200.0, 60.0), 60.0),
            Vec::new(),
            90,
        )
        .unwrap();
    let ppq = doc.data.model.meta.ppq;
    let source_generated = doc.region(rid).unwrap().generated_stats(ppq).0;
    select_rect(&mut doc, 100, 200, 60, 60, 1, 1);
    doc.edit.selected.set_region_members([rid]);
    let task = RiffTask::start(
        &doc,
        egui::ViewportId::ROOT,
        &doc.edit.selected,
        doc.edit.sel_rect.clone(),
    )
    .expect("riff task start");
    assert_eq!(task.target_count(), 2, "普通音符 + 区域分别是作用子集");
    let mut task = PrecisionTask::Riff(task);
    assert!(!task.apply_allowed(), "0 延伸无变化禁用应用");
    match &mut task {
        PrecisionTask::Riff(riff) => {
            riff.extent_ticks = 200;
            riff.preview_dirty = true;
            riff.refresh(&doc);
        }
    }
    assert!(task.apply_allowed());
    let stats = match &task {
        PrecisionTask::Riff(riff) => riff.stats.unwrap(),
    };
    assert_eq!(stats.added_notes, 2);
    assert_eq!(stats.added_regions, 2);
    assert_eq!(stats.added_region_generated, source_generated * 2);
    let ghosts = task.ghost_notes_in_window(60, 60, 0, 500, Some(&doc.data.model));
    assert_eq!(ghosts.len(), 2);
    let notes_before = notes_on(&doc, 60);
    let regions_before = doc.data.model.regions.len();
    let rev = doc.data.revision;
    let before = doc.capture_snapshot();
    let action = doc
        .with_selection_override(
            task.base().selection.clone(),
            task.base().sel_rect.clone(),
            |doc| task.apply_with_current_selection(doc),
        )
        .expect("riff apply action");
    assert!(matches!(action, UndoAction::Composite(_)));
    assert!(doc.data.revision > rev);
    assert_eq!(notes_on(&doc, 60).len(), 3);
    assert_eq!(doc.data.model.regions.len(), 3);
    doc.push_undo(action, "riff", before);
    assert!(doc.undo());
    assert_eq!(notes_on(&doc, 60), notes_before);
    assert_eq!(doc.data.model.regions.len(), regions_before);
    assert!(doc.redo());
    assert_eq!(notes_on(&doc, 60).len(), 3);
}

#[test]
fn riff_task_locks_members_and_invalidates_on_revision() {
    let mut doc = make_doc();
    add_note(&mut doc, 1, 100, 200, 60, 100);
    add_note(&mut doc, 1, 500, 600, 64, 90);
    select_rect(&mut doc, 100, 200, 60, 60, 1, 1);
    let task = RiffTask::start(
        &doc,
        egui::ViewportId::ROOT,
        &doc.edit.selected,
        doc.edit.sel_rect.clone(),
    )
    .unwrap();
    let mut task = PrecisionTask::Riff(task);
    match &mut task {
        PrecisionTask::Riff(riff) => {
            riff.extent_ticks = 100;
            riff.refresh(&doc);
        }
    }
    // 用户改选区为另一颗音符：应用仍按启动时锁定成员，绝不回退到新选区。
    select_rect(&mut doc, 500, 600, 64, 64, 1, 1);
    let before_k64 = notes_on(&doc, 64);
    let action = doc.with_selection_override(
        task.base().selection.clone(),
        task.base().sel_rect.clone(),
        |doc| task.apply_with_current_selection(doc),
    );
    assert!(action.is_some());
    assert_eq!(notes_on(&doc, 64), before_k64, "旁观新选区不得被 Riff");
    assert_eq!(notes_on(&doc, 60).len(), 2, "原锁定成员生成副本");
    // 新编辑推进修订号后任务失效、验证失败，应用被拒绝。
    let mut doc2 = make_doc();
    add_note(&mut doc2, 1, 100, 200, 60, 100);
    select_rect(&mut doc2, 100, 200, 60, 60, 1, 1);
    let task2 = RiffTask::start(
        &doc2,
        egui::ViewportId::ROOT,
        &doc2.edit.selected,
        doc2.edit.sel_rect.clone(),
    )
    .unwrap();
    let mut task2 = PrecisionTask::Riff(task2);
    match &mut task2 {
        PrecisionTask::Riff(riff) => {
            riff.extent_ticks = 100;
            riff.refresh(&doc2);
        }
    }
    add_note(&mut doc2, 1, 300, 400, 62, 80);
    assert!(!task2.matches_revision(&doc2));
    assert!(!task2.verify_targets(&doc2));
    assert!(task2.apply_with_current_selection(&mut doc2).is_none());
}

#[test]
fn riff_task_panel_applies_and_cancels_without_mutating_doc() {
    let mut doc = make_doc();
    add_note(&mut doc, 1, 100, 200, 60, 100);
    select_rect(&mut doc, 100, 200, 60, 60, 1, 1);
    let mut task = PrecisionTask::Riff(
        RiffTask::start(
            &doc,
            egui::ViewportId::ROOT,
            &doc.edit.selected,
            doc.edit.sel_rect.clone(),
        )
        .unwrap(),
    );
    match &mut task {
        PrecisionTask::Riff(r) => {
            r.extent_ticks = 200;
            r.refresh(&doc);
        }
    }
    let rev = doc.data.revision;
    let undo_len = doc.undo_past_len();
    let mut h = task_harness(doc, task);
    h.run();
    h.run();
    assert!(!apply_disabled(&h));
    click_button(&mut h, t!("common.cancel").as_ref());
    assert_eq!(h.state().actions.last(), Some(&PrecisionTaskAction::Cancel));
    click_button(&mut h, t!("edit_hud.task.apply").as_ref());
    assert_eq!(h.state().actions.last(), Some(&PrecisionTaskAction::Apply));
    assert_eq!(h.state().doc.data.revision, rev);
    assert_eq!(h.state().doc.undo_past_len(), undo_len);
    assert!(h.state().host.precision_task.is_some());
}

#[test]
fn riff_live_drag_feedback_becomes_transient_hud_context_for_current_frame_only() {
    use crate::piano_view::drag::{RiffDragFeedback, set_riff};
    let ctx = egui::Context::default();
    ctx.run_ui(Default::default(), |_ui| {
        assert!(super::super::live_drag_context(&ctx).is_none());
        set_riff(
            &ctx,
            RiffDragFeedback {
                extent_ticks: 240,
                extent_keys: -1,
                period_ticks: 480,
                period_keys: 5,
            },
        );
        match super::super::live_drag_context(&ctx) {
            Some(HudContext::RiffDrag { feedback }) => {
                assert_eq!((feedback.extent_ticks, feedback.extent_keys), (240, -1));
                assert_eq!((feedback.period_ticks, feedback.period_keys), (480, 5));
            }
            _ => panic!("应为 Riff 实时 HUD 上下文"),
        }
    })
    .drop_without_applying_deltas();
    ctx.run_ui(Default::default(), |_ui| {
        assert!(
            super::super::live_drag_context(&ctx).is_none(),
            "下一帧反馈自动失效"
        );
    })
    .drop_without_applying_deltas();
}
