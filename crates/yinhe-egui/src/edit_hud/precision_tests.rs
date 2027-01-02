use std::sync::Arc;

use super::*;
use crate::edit_hud::{EditHudHost, HudContext, HudRenderResult, show_panel};
use crate::selection::note_fields::FieldTargetKey;
use eframe::egui::{self, Modifiers, PointerButton, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use yinhe_core::NoteEvent;
use yinhe_editor_core::audio_settings::layout::EditHudPreferences;
use yinhe_editor_core::history::UndoAction;
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_editor_core::time_warp::{FULL_BEND, warp_note};
use yinhe_editor_core::{
    QuantizeGridContext, QuantizeNotesParams, SplitMode, SplitNotesParams, SplitParamError,
    quantize_note_with_context, split_note_pieces,
};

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
    if let PrecisionTask::Riff(riff) = &mut task {
        riff.extent_ticks = 200;
        riff.preview_dirty = true;
        riff.refresh(&doc);
    }
    assert!(task.apply_allowed());
    let stats = match &task {
        PrecisionTask::Riff(riff) => riff.stats.unwrap(),
        _ => unreachable!(),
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
    if let PrecisionTask::Riff(riff) = &mut task {
        riff.extent_ticks = 100;
        riff.refresh(&doc);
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
    if let PrecisionTask::Riff(riff) = &mut task2 {
        riff.extent_ticks = 100;
        riff.refresh(&doc2);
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
    if let PrecisionTask::Riff(r) = &mut task {
        r.extent_ticks = 200;
        r.refresh(&doc);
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

#[test]
fn warp_task_preview_matches_commit_duplicates_extremes_and_reset() {
    let mut doc = make_doc();
    add_note(&mut doc, 1, 100, 150, 60, 100);
    add_note(&mut doc, 1, 200, 250, 60, 90);
    add_note(&mut doc, 1, 200, 250, 60, 80); // 同 tick 重音
    add_note(&mut doc, 1, 300, 350, 64, 70);
    select_rect(&mut doc, 100, 400, 60, 64, 1, 1);
    let task = WarpTask::start(
        &doc,
        egui::ViewportId::ROOT,
        &doc.edit.selected,
        doc.edit.sel_rect.clone(),
    )
    .unwrap();
    assert_eq!((task.t0, task.t1), (100.0, 400.0));
    let mut task = PrecisionTask::Warp(task);
    assert!(!task.base().original_compare);
    assert!(!task.hidden_originals().is_empty(), "预览隐藏原件");
    // 中性：无变化，ghost 保持原件占位。
    let neutral_ghosts = task.ghost_notes_in_window(60, 64, 0, 500, None);
    assert_eq!(neutral_ghosts.len(), 4);
    assert!(
        neutral_ghosts.iter().any(|g| g.0 == 200 && g.4 == 90)
            && neutral_ghosts.iter().any(|g| g.0 == 200 && g.4 == 80)
    );
    assert!(!task.apply_allowed());
    {
        let rev = doc.data.revision;
        let notes_before = notes_on(&doc, 60);
        assert!(
            doc.with_selection_override(
                task.base().selection.clone(),
                task.base().sel_rect.clone(),
                |doc| task.apply_with_current_selection(doc)
            )
            .is_none(),
            "中性任务即使通过校验也不写历史"
        );
        assert_eq!(doc.data.revision, rev);
        assert_eq!(notes_on(&doc, 60), notes_before);
    }
    // 正/反弯曲全范围与预览/提交等价。
    for (idx, bend) in [8.0f32, -8.0, FULL_BEND, -FULL_BEND]
        .into_iter()
        .enumerate()
    {
        if let PrecisionTask::Warp(w) = &mut task {
            w.bend = bend;
            w.preview_dirty = true;
            w.refresh();
        }
        assert!(task.has_changes());
        let originals = task.base().originals.clone();
        let expected: Vec<(u32, u32, u8, u16, u8)> = originals
            .iter()
            .map(|(n, k)| {
                let (s, e) = warp_note(100.0, 400.0, bend, n.start_tick, n.end_tick);
                (s, e, *k, n.track, n.velocity)
            })
            .collect();
        let mut ghosts = task.ghost_notes_in_window(0, 127, 0, 1000, None);
        ghosts.sort();
        let mut expected_sorted = expected.clone();
        expected_sorted.sort();
        assert_eq!(ghosts, expected_sorted, "bend={bend}");
        if idx == 0 {
            // 提交逐项对照映射结果，再撤销恢复原件。
            let before = doc.capture_snapshot();
            let action = doc
                .with_selection_override(
                    task.base().selection.clone(),
                    task.base().sel_rect.clone(),
                    |doc| task.apply_with_current_selection(doc),
                )
                .expect("warp commit");
            let after = match &action {
                UndoAction::Notes(delta) => delta.after.clone(),
                other => panic!("期望 Notes，实际 {other:?}"),
            };
            let mut after_sorted: Vec<_> = after
                .iter()
                .map(|(n, k)| (n.start_tick, n.end_tick, *k, n.track, n.velocity))
                .collect();
            after_sorted.sort();
            assert_eq!(after_sorted, expected_sorted, "提交与预览逐字段一致");
            assert_eq!(
                after.iter().filter(|(_, k)| *k == 60).count(),
                3,
                "同 tick 重音按身份分别保留"
            );
            assert!(after.iter().any(|(n, k)| *k == 60 && n.velocity == 90));
            assert!(after.iter().any(|(n, k)| *k == 60 && n.velocity == 80));
            doc.push_undo(action, "warp", before);
            assert!(doc.undo());
            assert_eq!(notes_on(&doc, 60).len(), 3);
            assert_eq!(notes_on(&doc, 64).len(), 1);
        }
    }
    // 端点越界：无效区间不写，ghost 回原样，可安全重置。
    if let PrecisionTask::Warp(w) = &mut task {
        w.t0 = 400.0;
        w.t1 = 100.0;
        w.bend = 5.0;
        w.refresh();
    }
    assert!(!task.has_changes());
    assert!(!task.apply_allowed());
    if let PrecisionTask::Warp(w) = &mut task {
        assert!(w.invalid_range);
        w.reset();
        w.refresh();
    }
    if let PrecisionTask::Warp(w) = &task {
        assert_eq!((w.t0, w.t1, w.bend), (w.origin_t0, w.origin_t1, 0.0));
    }
    assert!(!task.has_changes());
    // 重置后仍禁用应用，不再写历史。
    assert!(!task.apply_allowed());
}

#[test]
fn warp_task_editable_endpoints_compare_hold_and_collapse_preserve_params() {
    let mut doc = make_doc();
    add_note(&mut doc, 1, 50, 100, 60, 100);
    add_note(&mut doc, 1, 200, 250, 64, 90);
    select_rect(&mut doc, 50, 300, 60, 64, 1, 1);
    let mut task = PrecisionTask::Warp(
        WarpTask::start(
            &doc,
            egui::ViewportId::ROOT,
            &doc.edit.selected,
            doc.edit.sel_rect.clone(),
        )
        .unwrap(),
    );
    if let PrecisionTask::Warp(w) = &mut task {
        w.t0 = 100.0;
        w.t1 = 250.0;
        w.bend = 6.0;
        w.preview_dirty = true;
        w.refresh();
    }
    let expected: Vec<(u32, u32, u8, u16, u8)> = task
        .base()
        .originals
        .iter()
        .map(|(n, k)| {
            let (s, e) = warp_note(100.0, 250.0, 6.0, n.start_tick, n.end_tick);
            (s, e, *k, n.track, n.velocity)
        })
        .collect();
    let mut ghosts = task.ghost_notes_in_window(0, 127, 0, 1000, None);
    ghosts.sort();
    let mut expected_sorted = expected.clone();
    expected_sorted.sort();
    assert_eq!(ghosts, expected_sorted, "编辑端点后的预览使用新端点");
    let before = doc.capture_snapshot();
    let action = doc
        .with_selection_override(
            task.base().selection.clone(),
            task.base().sel_rect.clone(),
            |doc| task.apply_with_current_selection(doc),
        )
        .expect("自定义端点提交");
    let after = match &action {
        UndoAction::Notes(delta) => delta.after.clone(),
        other => panic!("期望 Notes，实际 {other:?}"),
    };
    let mut after_sorted: Vec<_> = after
        .iter()
        .map(|(n, k)| (n.start_tick, n.end_tick, *k, n.track, n.velocity))
        .collect();
    after_sorted.sort();
    assert_eq!(after_sorted, expected_sorted);
    doc.push_undo(action, "warp", before);
    assert!(doc.undo());

    // Harness：原始对比按住/松开 + 收起保留参数，不写盘不取消任务。
    let mut doc = make_doc();
    add_note(&mut doc, 1, 50, 100, 60, 100);
    add_note(&mut doc, 1, 200, 250, 64, 90);
    select_rect(&mut doc, 50, 300, 60, 64, 1, 1);
    let mut wtask = PrecisionTask::Warp(
        WarpTask::start(
            &doc,
            egui::ViewportId::ROOT,
            &doc.edit.selected,
            doc.edit.sel_rect.clone(),
        )
        .unwrap(),
    );
    if let PrecisionTask::Warp(w) = &mut wtask {
        w.t0 = 100.0;
        w.t1 = 250.0;
        w.bend = 6.0;
        w.refresh();
    }
    let mut h = task_harness(doc, wtask);
    h.run();
    h.run();
    let compare_label = t!("edit_hud.task.compare_original").to_string();
    let pos = h
        .get_by_role_and_label(Role::Button, &compare_label)
        .rect()
        .center();
    h.event(egui::Event::PointerMoved(pos));
    h.event(egui::Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    h.step();
    h.step();
    assert!(
        matches!(
            h.state().host.precision_task.as_ref().unwrap(),
            PrecisionTask::Warp(w) if w.base.original_compare && !w.base.shows_preview()
        ),
        "按住期间显示原始对比、隐藏预览 ghost"
    );
    h.event(egui::Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    h.step();
    h.step();
    assert!(
        matches!(
            h.state().host.precision_task.as_ref().unwrap(),
            PrecisionTask::Warp(w) if !w.base.original_compare && w.base.shows_preview()
        ),
        "松开恢复预览"
    );
    // 收起/展开动画：任务、端点与弯曲参数保持，渲染恢复后仍可应用。
    click_button(&mut h, t!("edit_hud.action.collapse").as_ref());
    for _ in 0..12 {
        h.step();
    }
    assert!(h.state().prefs.collapsed);
    assert!(matches!(
        h.state().host.precision_task.as_ref().unwrap(),
        PrecisionTask::Warp(w) if (w.t0 - 100.0).abs() < 1e-9
            && (w.t1 - 250.0).abs() < 1e-9
            && (w.bend - 6.0).abs() < 1e-6
            && !w.base.original_compare
    ));
    click_button(&mut h, t!("edit_hud.action.expand").as_ref());
    for _ in 0..12 {
        h.step();
    }
    assert!(!h.state().prefs.collapsed);
    assert!(!apply_disabled(&h));
    assert_eq!(h.state().doc.undo_past_len(), 0, "收起与对比不写历史");
}

#[test]
fn warp_task_panel_reset_restores_original_endpoints_and_neutral_bend() {
    let mut doc = make_doc();
    add_note(&mut doc, 1, 100, 150, 60, 100);
    select_rect(&mut doc, 100, 400, 60, 60, 1, 1);
    let mut wtask = PrecisionTask::Warp(
        WarpTask::start(
            &doc,
            egui::ViewportId::ROOT,
            &doc.edit.selected,
            doc.edit.sel_rect.clone(),
        )
        .unwrap(),
    );
    if let PrecisionTask::Warp(w) = &mut wtask {
        w.bend = 12.0;
        w.t0 = 120.0;
        w.refresh();
    }
    let mut h = task_harness(doc, wtask);
    h.run();
    h.run();
    click_button(&mut h, t!("edit_hud.task.reset").as_ref());
    let task = h.state().host.precision_task.as_ref().unwrap();
    match task {
        PrecisionTask::Warp(w) => {
            assert_eq!(w.bend, 0.0);
            assert_eq!((w.t0, w.t1), (w.origin_t0, w.origin_t1));
        }
        _ => panic!("warp task"),
    }
    assert!(apply_disabled(&h), "重置为中性后应用禁用");
    assert_eq!(h.state().doc.undo_past_len(), 0);
}

#[test]
fn warp_live_drag_feedback_becomes_transient_hud_context_for_current_frame_only() {
    use crate::piano_view::drag::{WarpDragFeedback, set_warp};
    let ctx = egui::Context::default();
    ctx.run_ui(Default::default(), |_ui| {
        set_warp(
            &ctx,
            WarpDragFeedback {
                t0: 0.0,
                t1: 480.0,
                bend: 10.0,
                front_percent: 41,
                back_percent: 91,
            },
        );
        match super::super::live_drag_context(&ctx) {
            Some(HudContext::WarpDrag { feedback }) => {
                assert!((feedback.bend - 10.0).abs() < 1e-6);
                assert_eq!((feedback.front_percent, feedback.back_percent), (41, 91));
            }
            _ => panic!("应为时间渐变实时 HUD 上下文"),
        }
    })
    .drop_without_applying_deltas();
    ctx.run_ui(Default::default(), |_ui| {
        assert!(super::super::live_drag_context(&ctx).is_none());
    })
    .drop_without_applying_deltas();
}

#[test]
fn quantize_task_defaults_grid_preview_commit_and_disabled_rules() {
    let mut doc = make_doc();
    add_note(&mut doc, 1, 110, 170, 60, 100);
    add_note(&mut doc, 1, 245, 305, 64, 90);
    add_note(&mut doc, 1, 370, 430, 60, 70);
    select_rect(&mut doc, 0, 1000, 0, 127, 1, 1);
    assert_eq!(doc.edit.quantize_pianoroll, QuantizePreset::Absolute(120));
    let task = QuantizeTask::start(
        &doc,
        egui::ViewportId::ROOT,
        &doc.edit.selected,
        doc.edit.sel_rect.clone(),
    )
    .unwrap();
    assert_eq!(task.interval, 120, "网格默认当前量化档");
    assert!(task.quantize_start && !task.quantize_length && task.strength == 100);
    let mut task = PrecisionTask::Quantize(task);
    assert!(task.has_changes());
    let grid = match &task {
        PrecisionTask::Quantize(q) => q.grid.clone(),
        _ => unreachable!(),
    };
    let params = QuantizeNotesParams {
        interval: 120,
        quantize_start: true,
        quantize_length: false,
        strength: 100,
    };
    let expected: Vec<(u32, u32, u8, u16, u8)> = task
        .base()
        .originals
        .iter()
        .map(|(n, k)| {
            let after = quantize_note_with_context(*n, &params, &grid);
            (
                after.start_tick,
                after.end_tick,
                *k,
                after.track,
                after.velocity,
            )
        })
        .collect();
    let mut ghosts = task.ghost_notes_in_window(0, 127, 0, 1000, None);
    ghosts.sort();
    let mut expected_sorted = expected.clone();
    expected_sorted.sort();
    assert_eq!(ghosts, expected_sorted);
    // 显式检查 100% 表：110→120、245→240、370→360。
    let starts: Vec<u32> = expected_sorted.iter().map(|g| g.0).collect();
    assert_eq!(starts, vec![120, 240, 360]);
    let before = doc.capture_snapshot();
    let action = doc
        .with_selection_override(
            task.base().selection.clone(),
            task.base().sel_rect.clone(),
            |doc| task.apply_with_current_selection(doc),
        )
        .expect("quantize commit");
    doc.push_undo(action, "quantize", before);
    let after = notes_on(&doc, 60);
    assert_eq!(
        after.iter().map(|n| n.0).collect::<Vec<_>>(),
        vec![120, 360]
    );
    assert_eq!(after[0].1 - after[0].0, 60, "起点单改保持原 gate");
    assert_eq!(after[0].2, 100);
    assert_eq!(after[1].2, 70);
    assert!(doc.undo());
    assert_eq!(
        notes_on(&doc, 60).iter().map(|n| n.0).collect::<Vec<_>>(),
        vec![110, 370]
    );
    assert!(doc.redo());
    // 两项都关/强度 0/网格不可用：不置脏、不写历史、禁用应用。
    if let PrecisionTask::Quantize(q) = &mut task {
        q.quantize_start = false;
        q.quantize_length = false;
        q.refresh();
        assert!(!q.has_changes);
        q.quantize_start = true;
        q.strength = 0;
        q.refresh();
        assert!(!q.has_changes);
        q.strength = 100;
        q.interval = 0;
        q.refresh();
        assert!(!q.has_changes);
    }
    assert!(!task.apply_allowed());
    let rev = doc.data.revision;
    let notes_before = notes_on(&doc, 60);
    assert!(
        doc.with_selection_override(
            task.base().selection.clone(),
            task.base().sel_rect.clone(),
            |doc| { task.apply_with_current_selection(doc) }
        )
        .is_none()
    );
    assert_eq!(doc.data.revision, rev);
    assert_eq!(notes_on(&doc, 60), notes_before);
}

#[test]
fn quantize_task_resolves_bar_origin_and_mixed_filter() {
    // 3/4 拍号 + 512 tick 网格：小节起点 1440 是新小节网格原点（不是全局 512 倍数）。
    let mut doc = make_doc();
    let model = Arc::make_mut(&mut doc.data.model);
    Arc::make_mut(&mut model.conductor).time_sig = vec![yinhe_types::TimeSigEvent {
        tick: 0,
        numerator: 3,
        denominator: 2,
    }];
    add_note(&mut doc, 1, 1450, 1510, 60, 100); // 小节 2 起点 1440，最近网格 1440
    add_note(&mut doc, 1, 1990, 2050, 62, 90); // 下一小节 2880 前最近网格 1952?
    select_rect(&mut doc, 0, 3000, 0, 127, 1, 1);
    let task = QuantizeTask::start(
        &doc,
        egui::ViewportId::ROOT,
        &doc.edit.selected,
        doc.edit.sel_rect.clone(),
    )
    .unwrap();
    let grid = verification_grid(&doc);
    let params = QuantizeNotesParams {
        interval: 512,
        quantize_start: true,
        quantize_length: false,
        strength: 100,
    };
    assert_eq!(
        quantize_note_with_context(task.base.originals[0].0, &params, &grid).start_tick,
        1440,
        "小节 2 的网格原点为 1440，1450 吸附回 1440"
    );
    // 1450 距 1440 为 10，距 1952 为 502 → 1440；绝对网格取整会落到 1536。
    // 1990 在小节 1440..2880 内：网格点 1440,1952,2464 + 小节终点 2880；距 1952 为 38。
    assert_eq!(
        quantize_note_with_context(task.base.originals[1].0, &params, &grid).start_tick,
        1952
    );

    // 混合选择：锁定轨音符与区域不参与，明确计数忽略子集。
    let mut doc2 = make_doc();
    add_note(&mut doc2, 1, 110, 170, 60, 100);
    doc2.edit.track_locked[2] = true;
    let locked_id = add_note(&mut doc2, 2, 110, 170, 62, 90);
    let (rid, _) = doc2
        .create_region(
            1,
            yinhe_types::Region::swept_line((110.0, 60.0), (170.0, 60.0), 60.0),
            Vec::new(),
            90,
        )
        .unwrap();
    select_rect(&mut doc2, 0, 300, 0, 127, 1, 2);
    doc2.edit.selected.set_region_members([rid]);
    let qtask = QuantizeTask::start(
        &doc2,
        egui::ViewportId::ROOT,
        &doc2.edit.selected,
        doc2.edit.sel_rect.clone(),
    )
    .unwrap();
    assert_eq!(qtask.base.originals.len(), 1);
    assert_eq!(qtask.ignored_notes, 1);
    assert_eq!(qtask.ignored_regions, 1);
    let task = PrecisionTask::Quantize(qtask);
    let before_locked = notes_on(&doc2, 62);
    let action = doc2
        .with_selection_override(
            task.base().selection.clone(),
            task.base().sel_rect.clone(),
            |doc| task.apply_with_current_selection(doc),
        )
        .expect("量化只处理可编辑普通音符");
    assert!(matches!(action, UndoAction::Notes(_)));
    assert_eq!(notes_on(&doc2, 62), before_locked, "锁定轨音符不动");
    assert_eq!(doc2.data.model.regions.len(), 1, "区域不栅格化");
    assert_eq!(notes_on(&doc2, 60)[0].0, 120);
    assert!(
        notes_on(&doc2, 62)
            .iter()
            .any(|n| n.4 == locked_id && n.0 == 110)
    );
}

fn verification_grid(doc: &Document) -> QuantizeGridContext {
    QuantizeGridContext::from_model(&doc.data.model)
}

#[test]
fn quantize_ghost_window_is_viewport_local_but_commit_uses_full_targets() {
    let mut doc = make_doc();
    add_note(&mut doc, 1, 110, 170, 60, 100);
    add_note(&mut doc, 1, 1010, 1070, 64, 90);
    select_rect(&mut doc, 0, 2000, 0, 127, 1, 1);
    let task = PrecisionTask::Quantize(
        QuantizeTask::start(
            &doc,
            egui::ViewportId::ROOT,
            &doc.edit.selected,
            doc.edit.sel_rect.clone(),
        )
        .unwrap(),
    );
    assert_eq!(task.base().originals.len(), 2, "完整目标不随视口改变");
    let left = task.ghost_notes_in_window(0, 127, 0, 500, None);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].0, 120);
    let right = task.ghost_notes_in_window(0, 127, 900, 1300, None);
    assert_eq!(right.len(), 1);
    assert_eq!(right[0].0, 960);
    let action = doc
        .with_selection_override(
            task.base().selection.clone(),
            task.base().sel_rect.clone(),
            |doc| task.apply_with_current_selection(doc),
        )
        .unwrap();
    match action {
        UndoAction::Notes(delta) => assert_eq!(delta.after.len(), 2, "提交覆盖全选区"),
        other => panic!("期望 Notes，实际 {other:?}"),
    }
}

#[test]
fn quantize_task_panel_disables_apply_when_both_fields_off() {
    let mut doc = make_doc();
    add_note(&mut doc, 1, 110, 170, 60, 100);
    select_rect(&mut doc, 0, 300, 0, 127, 1, 1);
    let qtask = PrecisionTask::Quantize(
        QuantizeTask::start(
            &doc,
            egui::ViewportId::ROOT,
            &doc.edit.selected,
            doc.edit.sel_rect.clone(),
        )
        .unwrap(),
    );
    let mut h = task_harness(doc, qtask);
    h.run();
    h.run();
    assert!(!apply_disabled(&h));
    let start_label = t!("edit_hud.task.quantize.start").to_string();
    let length_label = t!("edit_hud.task.quantize.length").to_string();
    h.get_by_role_and_label(Role::CheckBox, &start_label)
        .click();
    h.step();
    h.step();
    assert!(apply_disabled(&h), "都关禁止应用");
    h.get_by_role_and_label(Role::CheckBox, &length_label)
        .click();
    h.step();
    h.step();
    assert!(!apply_disabled(&h), "仅长度可应用");
    let task = h.state().host.precision_task.as_ref().unwrap();
    match task {
        PrecisionTask::Quantize(q) => {
            assert!(!q.quantize_start && q.quantize_length);
        }
        _ => panic!("quantize task"),
    }
}

#[test]
fn quantize_task_targets_passed_selection_not_current_doc_selection() {
    let mut doc = make_doc();
    add_note(&mut doc, 1, 110, 170, 60, 100);
    let target_id = add_note(&mut doc, 1, 290, 350, 64, 90);
    select_rect(&mut doc, 100, 200, 60, 60, 1, 1);
    let mut target_selection = yinhe_core::Selection::default();
    target_selection.add_rect_track(290, 350, 64, 64, 1, 1);
    target_selection.set_members([target_id]);
    let mut target_sel_rect = SelRectState::default();
    target_sel_rect.push_rect((290.0, 350.0, 64, 64), false);
    let qtask = QuantizeTask::start(
        &doc,
        egui::ViewportId::ROOT,
        &target_selection,
        target_sel_rect,
    )
    .unwrap();
    assert_eq!(qtask.base.originals.len(), 1);
    assert_eq!(qtask.base.originals[0].0.id, target_id);
    let qtask = PrecisionTask::Quantize(qtask);
    let before60 = notes_on(&doc, 60);
    let action = doc
        .with_selection_override(
            qtask.base().selection.clone(),
            qtask.base().sel_rect.clone(),
            |doc| qtask.apply_with_current_selection(doc),
        )
        .unwrap();
    assert!(matches!(action, UndoAction::Notes(_)));
    assert_eq!(notes_on(&doc, 60), before60, "未在目标子集的音符不动");
    assert_eq!(notes_on(&doc, 64)[0].0, 240, "目标音符被量化到最近网格");
}

#[test]
fn split_task_grid_equal_duty_counts_preview_commit_errors_and_bystanders() {
    let mut doc = make_doc();
    doc.edit.quantize_pianoroll = QuantizePreset::Absolute(100);
    let id_long = add_note(&mut doc, 1, 50, 250, 60, 88);
    let id_short = add_note(&mut doc, 1, 300, 310, 60, 77);
    let bystander = add_note(&mut doc, 1, 500, 600, 64, 55);
    select_rect(&mut doc, 0, 700, 60, 64, 1, 1);
    // 只选目标两颗；旁观音符不动。
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(0, 400, 60, 60, 1, 1);
    doc.edit.sel_rect.rects = vec![(0.0, 400.0, 60, 60)];
    let task = SplitTask::start(
        &doc,
        egui::ViewportId::ROOT,
        &doc.edit.selected,
        doc.edit.sel_rect.clone(),
    )
    .unwrap();
    assert_eq!(task.mode, SplitMode::Grid);
    assert_eq!(task.interval, 100);
    assert_eq!(task.duty_percent, 100);
    assert_eq!(
        task.result_count, 4,
        "长音按 100 网格 3 段 + 10 tick 短音 1 段"
    );
    let mut task = PrecisionTask::Split(task);
    let bystander_notes = notes_on(&doc, 64);
    let orig_long = doc.data.model.notes[60]
        .iter()
        .find(|n| n.id == id_long)
        .copied()
        .unwrap();
    let orig_short = doc.data.model.notes[60]
        .iter()
        .find(|n| n.id == id_short)
        .copied()
        .unwrap();
    // 预览逐字段与 split_note_pieces 一致。
    let params = SplitNotesParams {
        mode: SplitMode::Grid,
        interval: 100,
        parts: 2,
        duty_percent: 100,
    };
    let mut expected = Vec::new();
    for (note, key) in &task.base().originals {
        for (s, e) in split_note_pieces(*note, &params).unwrap() {
            expected.push((s, e, *key, note.track, note.velocity));
        }
    }
    let mut ghosts = task.ghost_notes_in_window(60, 60, 0, 700, None);
    ghosts.sort();
    expected.sort();
    assert_eq!(ghosts, expected);
    let before = doc.capture_snapshot();
    let action = doc
        .with_selection_override(
            task.base().selection.clone(),
            task.base().sel_rect.clone(),
            |doc| task.apply_with_current_selection(doc),
        )
        .expect("split commit");
    doc.push_undo(action, "split", before);
    let after60 = notes_on(&doc, 60);
    assert_eq!(after60.len(), 4);
    assert!(after60.iter().all(|n| n.2 == 88 || n.2 == 77));
    let pieces_long: Vec<_> = after60.iter().filter(|n| n.2 == 88).collect();
    assert_eq!(pieces_long.len(), 3);
    assert!(after60.iter().any(|n| n.4 == id_long), "首段保留原 id");
    assert_eq!(pieces_long.iter().map(|n| n.0).min().unwrap(), 50);
    assert_eq!(pieces_long.iter().map(|n| n.1).max().unwrap(), 250);
    assert_eq!(notes_on(&doc, 64), bystander_notes, "旁观者不动");
    assert!(doc.undo());
    assert_eq!(notes_on(&doc, 64), bystander_notes);
    assert!(doc.data.model.notes[60].iter().any(|n| *n == orig_long));
    assert!(doc.data.model.notes[60].iter().any(|n| *n == orig_short));
    assert!(!doc.data.model.notes[60].iter().any(|n| n.id == bystander));

    // 等分 10 tick / 3 + 50% 占空比 + 同一任务切长音。
    if let PrecisionTask::Split(s) = &mut task {
        s.mode = SplitMode::Equal;
        s.parts = 3;
        s.duty_percent = 100;
        s.refresh();
    }
    assert!(matches!(&task, PrecisionTask::Split(s) if s.result_count == 6));
    let mut doc2 = make_doc();
    doc2.edit.quantize_pianoroll = QuantizePreset::Absolute(100);
    add_note(&mut doc2, 1, 300, 310, 60, 77);
    select_rect(&mut doc2, 300, 310, 60, 60, 1, 1);
    let seg_task = SplitTask::start(
        &doc2,
        egui::ViewportId::ROOT,
        &doc2.edit.selected,
        doc2.edit.sel_rect.clone(),
    )
    .unwrap();
    let mut seg_task = PrecisionTask::Split(seg_task);
    if let PrecisionTask::Split(s) = &mut seg_task {
        s.mode = SplitMode::Equal;
        s.parts = 3;
        s.duty_percent = 100;
        s.refresh();
    }
    let pieces = split_note_pieces(
        Note {
            id: 1,
            start_tick: 300,
            end_tick: 310,
            velocity: 77,
            track: 1,
        },
        &SplitNotesParams {
            mode: SplitMode::Equal,
            interval: 100,
            parts: 3,
            duty_percent: 100,
        },
    )
    .unwrap();
    assert_eq!(pieces, vec![(300, 303), (303, 306), (306, 310)]);
    assert_eq!(pieces.last().unwrap().1, 310, "10 tick 等分 3 段完整覆盖");
    let ghosts = seg_task.ghost_notes_in_window(60, 60, 290, 320, None);
    assert_eq!(ghosts.len(), 3);
    // 50% 占空比：每段从自身起点缩短，至少 1 tick，不超段尾。
    if let PrecisionTask::Split(s) = &mut seg_task {
        s.duty_percent = 50;
        s.refresh();
        assert_eq!(s.result_count, 3);
        assert!(s.has_changes);
    }
    let params50 = SplitNotesParams {
        mode: SplitMode::Equal,
        interval: 100,
        parts: 3,
        duty_percent: 50,
    };
    let pieces50 = split_note_pieces(
        Note {
            id: 1,
            start_tick: 300,
            end_tick: 310,
            velocity: 77,
            track: 1,
        },
        &params50,
    )
    .unwrap();
    assert_eq!(pieces50[0].0, 300);
    assert_eq!(pieces50[1].0, 303);
    assert_eq!(pieces50[2].0, 306);
    assert!(pieces50.iter().all(|(s, e)| e > s && e - s <= 4));
    assert!(pieces50[0].1 < 303 && pieces50[1].1 < 306 && pieces50[2].1 < 310);

    // 1 段 100% 无变化：结果数量等于原件数但应用禁用。
    if let PrecisionTask::Split(s) = &mut seg_task {
        s.parts = 1;
        s.duty_percent = 100;
        s.refresh();
        assert_eq!(s.result_count, 1);
        assert!(!s.has_changes);
        assert!(s.error.is_none());
    }
    assert!(!seg_task.apply_allowed());

    // 非法输入：整体拒绝、禁用应用、ghost 保持原件、不改文档。
    let orig_doc_notes = notes_on(&doc2, 60);
    let rev = doc2.data.revision;
    for (params, expected_err) in [
        (
            SplitNotesParams {
                mode: SplitMode::Equal,
                interval: 100,
                parts: 0,
                duty_percent: 100,
            },
            SplitParamError::ZeroParts,
        ),
        (
            SplitNotesParams {
                mode: SplitMode::Equal,
                interval: 100,
                parts: 11,
                duty_percent: 100,
            },
            SplitParamError::PartsExceedLength,
        ),
        (
            SplitNotesParams {
                mode: SplitMode::Grid,
                interval: 0,
                parts: 1,
                duty_percent: 100,
            },
            SplitParamError::NoGrid,
        ),
        (
            SplitNotesParams {
                mode: SplitMode::Equal,
                interval: 100,
                parts: 2,
                duty_percent: 0,
            },
            SplitParamError::InvalidDuty,
        ),
    ] {
        if let PrecisionTask::Split(s) = &mut seg_task {
            s.mode = params.mode;
            s.interval = params.interval;
            s.parts = params.parts;
            s.duty_percent = params.duty_percent;
            s.refresh();
            assert_eq!(s.error, Some(expected_err));
            assert!(!s.has_changes);
        }
        assert!(!seg_task.apply_allowed());
        let ghosts = seg_task.ghost_notes_in_window(60, 60, 0, 1000, None);
        assert_eq!(ghosts.len(), 1);
        assert_eq!(ghosts[0].0, 300);
        assert!(
            doc2.with_selection_override(
                seg_task.base().selection.clone(),
                seg_task.base().sel_rect.clone(),
                |doc| seg_task.apply_with_current_selection(doc)
            )
            .is_none()
        );
        assert_eq!(notes_on(&doc2, 60), orig_doc_notes);
        assert_eq!(doc2.data.revision, rev);
    }

    // 混合/锁定/区域过滤与旁观区域。
    let mut doc3 = make_doc();
    doc3.edit.quantize_pianoroll = QuantizePreset::Absolute(10);
    add_note(&mut doc3, 1, 100, 130, 60, 100);
    doc3.edit.track_locked[2] = true;
    add_note(&mut doc3, 2, 100, 130, 62, 90);
    let (rid, _) = doc3
        .create_region(
            1,
            yinhe_types::Region::swept_line((100.0, 60.0), (130.0, 60.0), 60.0),
            Vec::new(),
            90,
        )
        .unwrap();
    select_rect(&mut doc3, 0, 200, 0, 127, 1, 2);
    doc3.edit.selected.set_region_members([rid]);
    let stask = SplitTask::start(
        &doc3,
        egui::ViewportId::ROOT,
        &doc3.edit.selected,
        doc3.edit.sel_rect.clone(),
    )
    .unwrap();
    assert_eq!(stask.base.originals.len(), 1);
    assert_eq!(stask.ignored_notes, 1);
    assert_eq!(stask.ignored_regions, 1);
    let mut stask = PrecisionTask::Split(stask);
    if let PrecisionTask::Split(s) = &mut stask {
        s.mode = SplitMode::Equal;
        s.parts = 3;
        s.duty_percent = 100;
        s.refresh();
    }
    let locked_before = notes_on(&doc3, 62);
    let regions_before = doc3.data.model.regions.len();
    let action = doc3
        .with_selection_override(
            stask.base().selection.clone(),
            stask.base().sel_rect.clone(),
            |doc| stask.apply_with_current_selection(doc),
        )
        .unwrap();
    assert!(matches!(action, UndoAction::Notes(_)));
    assert_eq!(notes_on(&doc3, 62), locked_before);
    assert_eq!(doc3.data.model.regions.len(), regions_before);
    assert_eq!(notes_on(&doc3, 60).iter().filter(|n| n.2 == 100).count(), 3);
}

#[test]
fn split_task_panel_disables_apply_for_invalid_input_and_reenables_after_fix() {
    let mut doc = make_doc();
    doc.edit.quantize_pianoroll = QuantizePreset::Absolute(100);
    add_note(&mut doc, 1, 100, 110, 60, 100);
    select_rect(&mut doc, 100, 110, 60, 60, 1, 1);
    let mut stask = PrecisionTask::Split(
        SplitTask::start(
            &doc,
            egui::ViewportId::ROOT,
            &doc.edit.selected,
            doc.edit.sel_rect.clone(),
        )
        .unwrap(),
    );
    if let PrecisionTask::Split(s) = &mut stask {
        s.mode = SplitMode::Equal;
        s.parts = 0;
        s.refresh();
    }
    let mut h = task_harness(doc, stask);
    h.run();
    h.run();
    assert!(apply_disabled(&h));
    assert_eq!(
        match h.state().host.precision_task.as_ref().unwrap() {
            PrecisionTask::Split(s) => s.error,
            _ => None,
        },
        Some(SplitParamError::ZeroParts)
    );
    if let Some(PrecisionTask::Split(s)) = h.state_mut().host.precision_task.as_mut() {
        s.parts = 2;
        s.refresh();
    }
    h.step();
    h.step();
    assert!(!apply_disabled(&h));
}

#[test]
fn split_task_targets_passed_selection_not_current_doc_selection() {
    let mut doc = make_doc();
    doc.edit.quantize_pianoroll = QuantizePreset::Absolute(100);
    add_note(&mut doc, 1, 50, 150, 60, 100);
    let target_id = add_note(&mut doc, 1, 250, 350, 64, 90);
    select_rect(&mut doc, 0, 200, 60, 60, 1, 1);
    let mut target_selection = yinhe_core::Selection::default();
    target_selection.add_rect_track(250, 350, 64, 64, 1, 1);
    target_selection.set_members([target_id]);
    let mut target_sel_rect = SelRectState::default();
    target_sel_rect.push_rect((250.0, 350.0, 64, 64), false);
    let stask = SplitTask::start(
        &doc,
        egui::ViewportId::ROOT,
        &target_selection,
        target_sel_rect,
    )
    .unwrap();
    assert_eq!(stask.base.originals.len(), 1);
    assert_eq!(stask.base.originals[0].0.id, target_id);
    assert_eq!(
        stask.result_count, 2,
        "50 tick 长音按 100 网格在内部切点 300 切成两段"
    );
    let stask = PrecisionTask::Split(stask);
    let before60 = notes_on(&doc, 60);
    let action = doc
        .with_selection_override(
            stask.base().selection.clone(),
            stask.base().sel_rect.clone(),
            |doc| stask.apply_with_current_selection(doc),
        )
        .unwrap();
    assert!(matches!(action, UndoAction::Notes(_)));
    assert_eq!(notes_on(&doc, 60), before60, "未在目标子集的音符不动");
    assert_eq!(notes_on(&doc, 64).len(), 2);
}
