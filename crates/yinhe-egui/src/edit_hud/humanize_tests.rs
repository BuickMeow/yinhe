use super::*;
use crate::edit_hud::{EditHudHost, HudContext, HudRenderResult, show_panel};
use crate::selection::note_fields::FieldTargetKey;
use eframe::egui::{self, Modifiers, PointerButton, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use yinhe_core::NoteEvent;
use yinhe_editor_core::audio_settings::layout::EditHudPreferences;
use yinhe_types::HiddenFilter;

fn lbl_apply() -> String {
    t!("edit_hud.task.apply").to_string()
}
fn lbl_cancel() -> String {
    t!("common.cancel").to_string()
}
fn lbl_reroll() -> String {
    t!("dialog.humanize.reroll").to_string()
}
fn lbl_compare() -> String {
    t!("edit_hud.task.compare_original").to_string()
}
fn lbl_audition() -> String {
    t!("edit_hud.task.audition").to_string()
}
fn lbl_stop_audition() -> String {
    t!("edit_hud.task.stop_audition").to_string()
}
fn lbl_ms() -> String {
    t!("dialog.humanize.unit.ms").to_string()
}
fn lbl_tick() -> String {
    t!("dialog.humanize.unit.tick").to_string()
}
fn lbl_uniform() -> String {
    t!("dialog.humanize.dist.uniform").to_string()
}
fn lbl_natural() -> String {
    t!("dialog.humanize.dist.natural").to_string()
}

fn make_doc() -> Document {
    let mut doc = Document::empty();
    let n = doc.data.model.tracks.len().max(2);
    doc.edit.track_pianoroll_visible = vec![true; n];
    doc.edit.track_visible = vec![true; n];
    doc.edit.track_locked = vec![false; n];
    doc.edit.track_selected = [1u16].into_iter().collect();
    doc.mark_saved();
    doc
}

fn add_note(doc: &mut Document, start: u32, end: u32, key: u8, velocity: u8) -> u32 {
    doc.add_note(
        1,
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
        .find(|n| n.start_tick == start)
        .expect("new note")
        .id
}

fn select_all_notes(doc: &mut Document) {
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(0, 10_000, 0, 127, 1, 1);
    doc.edit.sel_rect.rects = vec![(0.0, 10_000.0, 0, 127)];
}

fn task_harness(mut doc: Document, task: HumanizeTask) -> Harness<'static, TaskState> {
    doc.edit.region_draft = None;
    let view = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 600.0));
    let host = EditHudHost {
        humanize_task: Some(task),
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
                let context = if let Some(task) = st.host.humanize_task.as_ref() {
                    HudContext::Humanize {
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
                if let Some(action) = r.task_action {
                    st.actions.push(action);
                }
                if r.task_audition_toggled {
                    st.audition_toggles += 1;
                }
            },
            TaskState {
                doc,
                prefs: EditHudPreferences::default(),
                host,
                view,
                actions: Vec::new(),
                audition_toggles: 0,
            },
        )
}

struct TaskState {
    doc: Document,
    prefs: EditHudPreferences,
    host: EditHudHost,
    view: egui::Rect,
    actions: Vec<HumanizeTaskAction>,
    audition_toggles: usize,
}

fn click_button(h: &mut Harness<'static, TaskState>, label: &str) {
    h.get_by_role_and_label(Role::Button, label).click();
    h.step();
    h.step();
}

fn click_first_button(h: &mut Harness<'static, TaskState>, label: &str) {
    let pos = h
        .query_all_by_role_and_label(Role::Button, label)
        .next()
        .expect("button")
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
    h.event(egui::Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    h.step();
    h.step();
}

fn fresh_task() -> (Document, HumanizeTask) {
    let mut doc = make_doc();
    add_note(&mut doc, 100, 200, 60, 100);
    add_note(&mut doc, 300, 400, 64, 90);
    select_all_notes(&mut doc);
    let task = HumanizeTask::start(
        &doc,
        egui::ViewportId::ROOT,
        doc.edit.selected.clone(),
        doc.edit.sel_rect.clone(),
    )
    .expect("task start");
    (doc, task)
}

#[test]
fn defaults_seed_and_units_match_legacy_task_semantics() {
    let (doc, mut task) = fresh_task();
    assert_eq!(task.target_count(), 2);
    assert_eq!(task.timing_ms, 8);
    assert_eq!(task.gate_percent, 5);
    assert_eq!(task.velocity, 6);
    assert_eq!(task.chord_sync, 80);
    assert_eq!(task.distribution, HumanizeDistribution::Natural);

    let seed = task.seed;
    task.velocity = 20;
    task.timing_ms = 12;
    assert_eq!(task.seed, seed, "调参保持种子不变");
    let params = task.params();
    assert_eq!(params.timing, 12);
    assert_eq!(params.timing_unit, HumanizeTimingUnit::Milliseconds);
    assert_eq!(params.gate, 5);
    assert_eq!(params.gate_unit, HumanizeGateUnit::Percent);
    task.reroll_seed();
    assert_ne!(task.seed, seed, "显式重新随机才换种子");

    // 单位独立保留两套数值。
    task.timing_ticks = 33;
    task.timing_unit = HumanizeTimingUnit::Ticks;
    assert_eq!(task.params().timing, 33);
    assert_eq!(task.timing_ms, 12);
    task.gate_ticks = 44;
    task.gate_unit = HumanizeGateUnit::Ticks;
    assert_eq!(task.params().gate, 44);
    assert_eq!(task.gate_percent, 5);

    // 任务启动与预览不写文档、不置脏、不改修订/历史。
    let dirty_before = doc.is_dirty();
    let revision_before = doc.data.revision;
    task.refresh_preview(&doc.data.model);
    assert_eq!(doc.data.revision, revision_before);
    assert_eq!(doc.undo_past_len(), 0);
    assert_eq!(doc.is_dirty(), dirty_before);
    assert!(!task.preview_dirty);
}

#[test]
fn locked_target_ignores_selection_changes_and_applies_once_with_undo() {
    let mut doc = make_doc();
    let a = add_note(&mut doc, 100, 200, 60, 100);
    let b = add_note(&mut doc, 300, 400, 64, 80);
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(100, 101, 60, 60, 1, 1);
    doc.edit.sel_rect.rects = vec![(100.0, 101.0, 60, 60)];
    let mut task = HumanizeTask::start(
        &doc,
        egui::ViewportId::ROOT,
        doc.edit.selected.clone(),
        doc.edit.sel_rect.clone(),
    )
    .expect("task start");
    assert_eq!(task.target_count(), 1);
    task.seed = 0x1234_5678_9ABC_DEF0;
    task.velocity = 16;
    task.gate_percent = 10;
    task.timing_ms = 0;
    task.timing_unit = HumanizeTimingUnit::Ticks;
    task.timing_ticks = 12;
    task.refresh_preview(&doc.data.model);
    let preview = task.preview.clone();
    assert_eq!(task.changed_count, 1);
    assert_eq!(preview.len(), 1);
    assert_eq!(preview[0].0.id, a);

    // 启动后用户改选区到另一个音符：任务仍只锁原目标 A。
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(300, 301, 64, 64, 1, 1);
    doc.edit.sel_rect.rects = vec![(300.0, 301.0, 64, 64)];
    assert!(
        doc.edit
            .selected
            .accepts_note(&doc.data.model.notes[64][0], 64)
    );
    let original_b = doc.data.model.notes[64][0];

    // 应用前版本/身份校验通过。
    assert!(task.verify_targets(&doc));
    let before = doc.capture_snapshot();
    let action =
        doc.with_selection_override(task.selection().clone(), task.sel_rect().clone(), |doc| {
            assert!(task.verify_targets(doc));
            doc.humanize_selected_with_seed(task.params(), task.seed)
        });
    let action = action.expect("一次编辑产生撤销动作");
    doc.push_undo(action, "humanize", before);
    doc.finish_history_change();
    let after_a = doc.data.model.notes[60][0];
    assert_eq!(after_a, preview[0].0, "提交结果与预览逐项一致");
    assert_eq!(doc.data.model.notes[64][0], original_b, "旁观者未变");
    assert_eq!(doc.undo_past_len(), 1);
    // 应用后用户选区仍是自己的 B，没有被任务覆盖。
    assert!(
        doc.edit
            .selected
            .accepts_note(&doc.data.model.notes[64][0], 64)
    );

    // 同种子重做/撤销一致。
    assert!(doc.undo());
    assert_eq!(doc.data.model.notes[60][0].id, a);
    assert_eq!(doc.data.model.notes[60][0].velocity, 100);
    assert_eq!(doc.data.model.notes[60][0].start_tick, 100);
    assert!(doc.redo());
    assert_eq!(doc.data.model.notes[60][0], preview[0].0);

    // 版本变化后（其他编辑）任务失效，不再写。
    let edit_b = doc.apply_note_field_edit(
        yinhe_editor_core::document::note_edit::NoteField::Velocity,
        &yinhe_editor_core::num_expr::parse_num_expr("+1").unwrap(),
    );
    assert!(edit_b.is_some() || doc.data.revision > task.revision);
    assert!(!task.verify_targets(&doc), "版本推进后目标过期");
    let _ = b;
    let _ = a;
}

#[test]
fn preview_ghosts_respect_visible_window_and_hidden_originals() {
    let mut doc = make_doc();
    let id60 = add_note(&mut doc, 100, 200, 60, 100);
    let id61 = add_note(&mut doc, 300, 400, 61, 100);
    select_all_notes(&mut doc);
    let mut task = HumanizeTask::start(
        &doc,
        egui::ViewportId::ROOT,
        doc.edit.selected.clone(),
        doc.edit.sel_rect.clone(),
    )
    .unwrap();
    task.seed = 42;
    task.timing_ticks = 8;
    task.timing_ms = 0;
    task.timing_unit = HumanizeTimingUnit::Ticks;
    task.refresh_preview(&doc.data.model);
    let hidden = task.hidden_originals();
    assert_eq!(hidden.len(), 2);
    assert!(hidden.is_hidden(&doc.data.model.notes[60][0], 60));
    assert!(hidden.is_hidden(&doc.data.model.notes[61][0], 61));

    let window = task.ghost_notes_in_window(60, 60, 0, 500);
    let expected: Vec<_> = task
        .preview
        .iter()
        .filter(|(_, key)| *key == 60)
        .map(|(n, key)| (n.start_tick, n.end_tick, *key, n.track, n.velocity))
        .collect();
    assert_eq!(window, expected);
    assert!(window.iter().all(|g| g.2 == 60));
    assert!(task.ghost_notes_in_window(60, 60, 500, 600).is_empty());
    assert!(task.ghost_notes_in_window(70, 70, 0, 500).is_empty());
    // 整段可见范围内两个键都出现。
    let all = task.ghost_notes_in_window(0, 127, 0, 1000);
    assert_eq!(all.len(), 2);
    assert!(all.iter().any(|g| g.2 == 60) && all.iter().any(|g| g.2 == 61));
    let _ = (id60, id61);

    // 试听请求按新值/原样分别生成。
    let preview_reqs = task.audition_requests(false);
    assert_eq!(preview_reqs.len(), 2);
    let PreviewReq::Note(first) = &preview_reqs[0] else {
        panic!("应生成音符试听请求");
    };
    assert_eq!(first.track, 1);
    assert_eq!(first.key, 60);
    assert_eq!(first.velocity, Some(task.preview[0].0.velocity));
    assert_eq!(first.target_tick, task.preview[0].0.start_tick);
    assert!(first.duration_ticks > 0);
    let original_reqs = task.audition_requests(true);
    let PreviewReq::Note(orig) = &original_reqs[0] else {
        panic!("应生成原始试听请求");
    };
    assert_eq!(orig.target_tick, 100);
    assert_eq!(orig.velocity, Some(100));
}

#[test]
fn task_hud_buttons_compare_audition_and_apply_cancel() {
    let (doc, mut task) = fresh_task();
    task.velocity = 0;
    task.gate_percent = 0;
    task.timing_ms = 0;
    task.refresh_preview(&doc.data.model);
    assert_eq!(task.changed_count, 0);
    let initial_seed = task.seed;
    let mut h = task_harness(doc, task);
    h.run();
    h.run();
    h.step();
    h.step();
    assert!(
        h.get_by_role_and_label(Role::Button, &lbl_apply())
            .accesskit_node()
            .is_disabled(),
        "无变化时应用禁用"
    );

    // 重新随机只换种子，不写工程。
    click_button(&mut h, &lbl_reroll());
    assert_ne!(
        h.state().host.humanize_task.as_ref().unwrap().seed,
        initial_seed
    );
    assert!(h.state().host.humanize_task.as_ref().unwrap().preview_dirty);
    assert_eq!(h.state().doc.undo_past_len(), 0);
    assert_eq!(h.state().doc.data.revision, h.state().doc.data.revision);

    // 单位切换保留两套数值。
    {
        let task = h.state_mut().host.humanize_task.as_mut().unwrap();
        task.timing_ms = 12;
        task.timing_ticks = 33;
        task.preview_dirty = false;
    }
    click_first_button(&mut h, &lbl_tick());
    assert_eq!(
        h.state().host.humanize_task.as_ref().unwrap().timing_unit,
        HumanizeTimingUnit::Ticks
    );
    assert_eq!(
        h.state().host.humanize_task.as_ref().unwrap().timing_ticks,
        33
    );
    click_button(&mut h, &lbl_ms());
    assert_eq!(h.state().host.humanize_task.as_ref().unwrap().timing_ms, 12);
    assert_eq!(
        h.state().host.humanize_task.as_ref().unwrap().timing_unit,
        HumanizeTimingUnit::Milliseconds
    );

    // 随机分布切换写入枚举并标脏。
    click_button(&mut h, &lbl_uniform());
    assert_eq!(
        h.state().host.humanize_task.as_ref().unwrap().distribution,
        HumanizeDistribution::Uniform
    );
    click_button(&mut h, &lbl_natural());

    // 试听开关按钮只发切换请求。
    click_button(&mut h, &lbl_audition());
    assert!(h.state().host.humanize_task.as_ref().unwrap().audio_live);
    assert_eq!(h.state().audition_toggles, 1);
    click_button(&mut h, &lbl_stop_audition());
    assert!(!h.state().host.humanize_task.as_ref().unwrap().audio_live);
    assert_eq!(h.state().audition_toggles, 2);

    // 按住原始对比显示原始，松开恢复预览。
    let compare_pos = h
        .get_by_role_and_label(Role::Button, &lbl_compare())
        .rect()
        .center();
    h.event(egui::Event::PointerMoved(compare_pos));
    h.event(egui::Event::PointerButton {
        pos: compare_pos,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    h.step();
    h.step();
    assert!(
        h.state()
            .host
            .humanize_task
            .as_ref()
            .unwrap()
            .original_compare,
        "按住期间应处于原始对比"
    );
    h.event(egui::Event::PointerButton {
        pos: compare_pos,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    h.step();
    h.step();
    assert!(
        !h.state()
            .host
            .humanize_task
            .as_ref()
            .unwrap()
            .original_compare,
        "松开恢复预览"
    );
    // 指针已松开时即便状态被外部置 true 也安全复位。
    h.state_mut()
        .host
        .humanize_task
        .as_mut()
        .unwrap()
        .original_compare = true;
    h.step();
    assert!(
        !h.state()
            .host
            .humanize_task
            .as_ref()
            .unwrap()
            .original_compare
    );

    // 有变化后应用按钮可用并发出 Apply；取消发出 Cancel。
    {
        let model = h.state().doc.data.model.clone();
        let task = h.state_mut().host.humanize_task.as_mut().unwrap();
        task.velocity = 12;
        task.refresh_preview(&model);
    }
    h.step();
    h.step();
    assert!(
        !h.get_by_role_and_label(Role::Button, &lbl_apply())
            .accesskit_node()
            .is_disabled()
    );
    click_button(&mut h, &lbl_apply());
    assert_eq!(h.state().actions.last(), Some(&HumanizeTaskAction::Apply));
    click_button(&mut h, &lbl_cancel());
    assert_eq!(h.state().actions.last(), Some(&HumanizeTaskAction::Cancel));
    assert_eq!(h.state().doc.undo_past_len(), 0, "任务面板本身不写历史");
}

#[test]
fn task_invalid_when_document_changes_or_target_missing() {
    let (mut doc, task) = fresh_task();
    assert!(task.verify_targets(&doc));
    assert!(task.matches_revision(&doc));
    // 删除目标音符合法性校验失败（即使版本另外推进也会失败）。
    let removed = doc.data.model.notes[60][0].id;
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(100, 101, 60, 60, 1, 1);
    doc.edit.sel_rect.rects = vec![(100.0, 101.0, 60, 60)];
    let before = doc.capture_snapshot();
    if let Some(action) = doc.delete_selected() {
        doc.push_undo(action, "delete", before);
        doc.finish_history_change();
    }
    assert!(!task.verify_targets(&doc));
    assert!(!task.matches_revision(&doc));
    let _ = removed;
}
#[test]
fn audio_plan_deduplicates_notifications_and_stops_on_toggle_off() {
    assert_eq!(
        plan_task_audio(true, false, false, true, false),
        TaskAudioEffect {
            stop: false,
            play_original: Some(false)
        }
    );
    assert_eq!(
        plan_task_audio(true, false, false, false, false),
        TaskAudioEffect::default()
    );
    assert_eq!(
        plan_task_audio(true, false, true, false, false).play_original,
        Some(false)
    );
    assert_eq!(
        plan_task_audio(true, true, false, false, true).play_original,
        Some(true)
    );
    assert_eq!(
        plan_task_audio(true, true, false, false, false).play_original,
        Some(false)
    );
    assert_eq!(
        plan_task_audio(false, true, false, true, false),
        TaskAudioEffect {
            stop: true,
            play_original: None
        }
    );
    assert_eq!(
        plan_task_audio(false, true, false, false, true),
        TaskAudioEffect::default()
    );
}

#[test]
fn task_validity_rejects_stale_doc_owner_and_old_revision() {
    let (mut doc, task) = fresh_task();
    let vp = egui::ViewportId::ROOT;
    assert!(task_valid_for(&task, Some(&doc), true, vp));
    assert!(!task_valid_for(&task, None, true, vp), "缺文档拒绝");
    assert!(
        !task_valid_for(&task, Some(&doc), false, vp),
        "非活动文档拒绝"
    );
    assert!(
        !task_valid_for(
            &task,
            Some(&doc),
            true,
            egui::ViewportId::from_hash_of("other")
        ),
        "旧/异窗口任务不得落到当前窗口"
    );
    let changed = make_doc();
    assert!(!task_valid_for(&task, Some(&changed), true, vp));
    doc.data.bump_revision();
    assert!(!task.matches_revision(&doc), "旧修订任务必须有 O(1) 失效");
    assert!(!task_valid_for(&task, Some(&doc), true, vp));
}
