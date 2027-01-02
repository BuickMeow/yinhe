use std::sync::Arc;

use super::*;
use crate::edit_hud::{EditHudHost, HudContext, HudRenderResult, show_panel};
use crate::selection::note_fields::FieldTargetKey;
use eframe::egui::{self, Modifiers, PointerButton, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use yinhe_core::{NoteEvent, TempoSegment};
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

fn task_harness(doc: Document, task: HumanizeTask) -> Harness<'static, TaskState> {
    task_harness_sized(
        doc,
        task,
        egui::vec2(800.0, 600.0),
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 600.0)),
    )
}

fn task_harness_sized(
    mut doc: Document,
    task: HumanizeTask,
    size: egui::Vec2,
    view: egui::Rect,
) -> Harness<'static, TaskState> {
    doc.edit.region_draft = None;
    let host = EditHudHost {
        humanize_task: Some(task),
        ..Default::default()
    };
    Harness::builder()
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
        })
        .allow_missing_glyphs()
        .with_size(size)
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
    task.refresh_preview();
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
    task.refresh_preview();
    let preview = task.preview_notes();
    assert!(task.has_changes);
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
    task.refresh_preview();
    let hidden = task.hidden_originals();
    assert_eq!(hidden.len(), 2);
    assert!(hidden.is_hidden(&doc.data.model.notes[60][0], 60));
    assert!(hidden.is_hidden(&doc.data.model.notes[61][0], 61));

    let window = task.ghost_notes_in_window(60, 60, 0, 500);
    let preview = task.preview_notes();
    let expected: Vec<_> = preview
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
    let preview_notes = task.preview_notes();
    let preview_reqs = task.audition_requests(false);
    assert_eq!(preview_reqs.len(), 2);
    let PreviewReq::Note(first) = &preview_reqs[0] else {
        panic!("应生成音符试听请求");
    };
    assert_eq!(first.track, 1);
    assert_eq!(first.key, 60);
    assert_eq!(first.velocity, Some(preview_notes[0].0.velocity));
    assert_eq!(first.target_tick, preview_notes[0].0.start_tick);
    assert!(first.duration_ticks > 0);
    let original_reqs = task.audition_requests(true);
    let PreviewReq::Note(orig) = &original_reqs[0] else {
        panic!("应生成原始试听请求");
    };
    assert_eq!(orig.target_tick, 100);
    assert_eq!(orig.velocity, Some(100));
}

#[test]
fn slider_value_format_units_are_explicit_and_ms_never_shows_percent() {
    assert_eq!(SliderValueFormat::Signed.format(8), "± 8");
    assert_eq!(SliderValueFormat::SignedPercent.format(5), "± 5%");
    assert_eq!(SliderValueFormat::Percent.format(80), "80%");
    let ms = SliderValueFormat::SignedMilliseconds.format(8);
    assert!(ms.starts_with("± 8 "), "毫秒值应带符号与数值: {ms}");
    assert!(
        ms.ends_with(t!("dialog.humanize.unit.ms").as_ref()),
        "毫秒值应带本地化毫秒单位: {ms}"
    );
    assert!(!ms.contains('%'), "毫秒起始时间不能误显示为百分比: {ms}");
    let ticks = SliderValueFormat::SignedTicks.format(12);
    assert!(ticks.starts_with("± 12 "), "tick 值应带符号与数值: {ticks}");
    assert!(
        ticks.ends_with(t!("dialog.humanize.unit.tick").as_ref()),
        "tick 值应带单位: {ticks}"
    );
}

#[test]
fn task_hud_buttons_compare_audition_and_apply_cancel() {
    let (doc, mut task) = fresh_task();
    task.velocity = 0;
    task.gate_percent = 0;
    task.timing_ms = 0;
    task.refresh_preview();
    assert!(!task.has_changes);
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
        let task = h.state_mut().host.humanize_task.as_mut().unwrap();
        task.velocity = 12;
        task.refresh_preview();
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
        plan_task_audio(true, false, false, true, false, false),
        TaskAudioEffect {
            stop: false,
            pause_transport: false,
            play_original: Some(false)
        }
    );
    assert_eq!(
        plan_task_audio(true, false, false, false, false, false),
        TaskAudioEffect::default()
    );
    assert_eq!(
        plan_task_audio(true, false, true, false, false, false).play_original,
        Some(false)
    );
    assert_eq!(
        plan_task_audio(true, true, false, false, true, false).play_original,
        Some(true)
    );
    assert_eq!(
        plan_task_audio(true, true, false, false, false, false).play_original,
        Some(false)
    );
    assert_eq!(
        plan_task_audio(false, true, false, true, false, false),
        TaskAudioEffect {
            stop: true,
            pause_transport: false,
            play_original: None
        }
    );
    assert_eq!(
        plan_task_audio(false, true, false, false, true, false),
        TaskAudioEffect::default()
    );
    // 走带播放中开启试听/重随机：先暂停走带再发预览，不能与走带原音符叠响。
    let during_playback = plan_task_audio(true, false, false, true, false, true);
    assert_eq!(during_playback.play_original, Some(false));
    assert!(during_playback.pause_transport, "走带活动时必须先暂停走带");
    let refreshed_during_playback = plan_task_audio(true, false, true, false, false, true);
    assert_eq!(refreshed_during_playback.play_original, Some(false));
    assert!(refreshed_during_playback.pause_transport);
    // 没有音频请求（仅视觉/原始对比未试听）时不得打断走带。
    let visual_only = plan_task_audio(false, true, false, true, false, true);
    assert!(visual_only.stop);
    assert!(!visual_only.pause_transport);
    assert_eq!(visual_only.play_original, None);
    let compare_without_audio = plan_task_audio(false, true, false, false, true, true);
    assert_eq!(compare_without_audio, TaskAudioEffect::default());
    assert!(!compare_without_audio.pause_transport);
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

fn roll_view(pixels_per_tick: f64, scroll_x: f64) -> yinhe_types::PianoRollView {
    yinhe_types::PianoRollView {
        base: yinhe_types::TimelineViewBase {
            pixels_per_tick,
            scroll_x,
            scroll_y: 0.0,
            left_panel_width: 0.0,
            dirty: false,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        },
        key_height: 10.0,
        viewport_h: 600.0,
        main_size: 800.0,
        orientation: yinhe_types::Orientation::Horizontal,
        layout: yinhe_types::PitchLayout::default(),
        scope_ticks: None,
        scope_viewport_w: 0.0,
        square_lock_ticks: None,
    }
}

fn preview_in_window(
    task: &HumanizeTask,
    view: &yinhe_types::PianoRollView,
    rect: egui::Rect,
) -> Vec<(u32, u32, u8, u16, u8)> {
    let (key_lo, key_hi) =
        view.visible_cross_range(view.cross_axis_len(rect.width(), rect.height()));
    let (tlo_f, thi_f) = view.visible_main_range(view.main_axis_len(rect.width(), rect.height()));
    let tlo = tlo_f.max(0.0).floor().min(f64::from(u32::MAX)) as u32;
    let thi = thi_f.max(0.0).ceil().min(f64::from(u32::MAX)) as u32;
    let preview = task.preview_notes();
    preview
        .iter()
        .filter(|(note, key)| {
            *key >= key_lo && *key <= key_hi && note.end_tick > tlo && note.start_tick < thi
        })
        .map(|(note, key)| {
            (
                note.start_tick,
                note.end_tick,
                *key,
                note.track,
                note.velocity,
            )
        })
        .collect()
}

#[test]
fn preview_reclips_on_scroll_zoom_and_survives_selection_changes() {
    let mut doc = make_doc();
    add_note(&mut doc, 100, 200, 80, 100);
    add_note(&mut doc, 1200, 1300, 90, 90);
    add_note(&mut doc, 2100, 2200, 100, 80);
    select_all_notes(&mut doc);
    let mut task = HumanizeTask::start(
        &doc,
        egui::ViewportId::ROOT,
        doc.edit.selected.clone(),
        doc.edit.sel_rect.clone(),
    )
    .expect("task");
    task.seed = 0xDEAD_BEEF_1234_5678;
    task.timing_ms = 0;
    task.timing_unit = HumanizeTimingUnit::Ticks;
    task.timing_ticks = 8;
    task.velocity = 16;
    task.gate_percent = 0;
    task.refresh_preview();
    let preview_before = task.preview_notes();
    assert_eq!(preview_before.len(), 3);
    let hidden_count = task.hidden_originals().len();
    assert_eq!(hidden_count, 3);
    let revision_before = doc.data.revision;
    let snapshot_before = doc.capture_snapshot().selected.state_hash();

    // 选区变化不迁移目标任务，预览与隐藏原件保持不变。
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(1200, 1301, 90, 90, 1, 1);
    doc.edit.sel_rect.rects = vec![(1200.0, 1301.0, 90, 90)];
    assert_eq!(doc.data.revision, revision_before, "选区变化不推进数据修订");
    assert_eq!(doc.capture_snapshot().selected.state_hash(), {
        let mut s = yinhe_core::Selection::default();
        s.add_rect_track(1200, 1301, 90, 90, 1, 1);
        s.state_hash()
    });
    assert_ne!(
        snapshot_before,
        doc.capture_snapshot().selected.state_hash()
    );
    assert!(task_valid_for(
        &task,
        Some(&doc),
        true,
        egui::ViewportId::ROOT
    ));
    assert!(task.verify_targets(&doc));
    assert_eq!(task.target_count(), 3);
    assert_eq!(task.preview_notes(), preview_before);
    assert_eq!(task.hidden_originals().len(), hidden_count);
    assert!(task.shows_preview());

    // 滚动/缩放逐帧按新窗口重算 ghost，不残留旧窗口音符。
    let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
    let overlay = crate::piano_view::TaskPreviewOverlay::humanize(&task);
    for (ppt, scroll) in [
        (1.0, 0.0),
        (1.0, 1000.0),
        (0.5, 0.0),
        (4.0, 0.0),
        (1.0, 2000.0),
        (1.0, 5000.0),
    ] {
        let view = roll_view(ppt, scroll);
        let got = overlay.visible_ghosts(&view, rect);
        let want = preview_in_window(&task, &view, rect);
        assert_eq!(got, want, "ppt={ppt} scroll={scroll} 应逐窗口一致");
        let (key_lo, key_hi) =
            view.visible_cross_range(view.cross_axis_len(rect.width(), rect.height()));
        let (tlo_f, thi_f) =
            view.visible_main_range(view.main_axis_len(rect.width(), rect.height()));
        let tlo = tlo_f.max(0.0).floor() as u32;
        let thi = thi_f.max(0.0).ceil().max(f64::from(tlo.saturating_add(1))) as u32;
        assert!(
            got.iter()
                .all(|g| g.2 >= key_lo && g.2 <= key_hi && g.1 > tlo && g.0 < thi),
            "窗口外 ghost 不得残留"
        );
    }
    let at_start = overlay.visible_ghosts(&roll_view(1.0, 0.0), rect);
    let scrolled = overlay.visible_ghosts(&roll_view(1.0, 1000.0), rect);
    assert!(!at_start.is_empty() && !scrolled.is_empty());
    assert_ne!(at_start, scrolled);
    assert!(
        scrolled.iter().all(|g| g.2 == 90),
        "滚动到 1000..1800 后只显示第二颗音符"
    );
    let zoomed_out = overlay.visible_ghosts(&roll_view(0.5, 0.0), rect);
    let zoomed_in = overlay.visible_ghosts(&roll_view(4.0, 0.0), rect);
    assert!(zoomed_out.len() >= zoomed_in.len());
    assert!(!zoomed_out.is_empty() && !zoomed_in.is_empty());
    // 预览刷新/窗口查询不改变任务预览、文档修订与选区；预览不进快照/保存。
    assert_eq!(task.preview_notes(), preview_before);
    assert_eq!(task.hidden_originals().len(), hidden_count);
    assert_eq!(doc.data.revision, revision_before);
    assert_eq!(doc.undo_past_len(), 0);

    // 原始对比只隐藏 ghost，不改任务和预览。
    task.original_compare = true;
    assert!(!task.shows_preview());
    assert_eq!(task.preview_notes(), preview_before);
    task.original_compare = false;
    assert!(task.shows_preview());

    // 其他手势接管试听时任务让出音频与对比状态，后续不产生重复通知。
    task.audio_live = true;
    task.original_compare = true;
    task.audio_compare_state = true;
    task.yield_audio_to_other_preview();
    assert!(!task.audio_live && !task.original_compare && !task.audio_compare_state);
    assert_eq!(
        plan_task_audio(task.audio_live, true, false, false, false, false),
        TaskAudioEffect::default()
    );
}

#[test]
fn apply_undo_redo_and_followup_edit_never_resurrect_stale_task() {
    let mut doc = make_doc();
    let a = add_note(&mut doc, 100, 200, 60, 100);
    let _b = add_note(&mut doc, 300, 400, 64, 80);
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(100, 101, 60, 60, 1, 1);
    doc.edit.sel_rect.rects = vec![(100.0, 101.0, 60, 60)];
    let mut task = HumanizeTask::start(
        &doc,
        egui::ViewportId::ROOT,
        doc.edit.selected.clone(),
        doc.edit.sel_rect.clone(),
    )
    .expect("task");
    task.seed = 0x1234_5678_9ABC_DEF0;
    task.timing_ms = 0;
    task.timing_unit = HumanizeTimingUnit::Ticks;
    task.timing_ticks = 12;
    task.velocity = 16;
    task.gate_percent = 10;
    task.refresh_preview();
    let preview_after = task.preview_notes()[0].0;
    assert_eq!(preview_after.id, a);

    // 应用后旧任务随修订变化失效。
    let before = doc.capture_snapshot();
    let action = doc
        .with_selection_override(task.selection().clone(), task.sel_rect().clone(), |doc| {
            assert!(task.verify_targets(doc));
            doc.humanize_selected_with_seed(task.params(), task.seed)
        })
        .expect("apply action");
    doc.push_undo(action, "humanize", before);
    doc.finish_history_change();
    assert_eq!(doc.data.model.notes[60][0], preview_after);
    assert_eq!(doc.undo_past_len(), 1);
    assert!(!task_valid_for(
        &task,
        Some(&doc),
        true,
        egui::ViewportId::ROOT
    ));
    assert!(!task.verify_targets(&doc));

    // 撤销恢复原音符，但撤销推进修订，旧任务不得复活。
    assert!(doc.undo());
    assert_eq!(doc.data.model.notes[60][0].id, a);
    assert_eq!(doc.data.model.notes[60][0].velocity, 100);
    assert_eq!(doc.data.model.notes[60][0].start_tick, 100);
    assert!(!task_valid_for(
        &task,
        Some(&doc),
        true,
        egui::ViewportId::ROOT
    ));
    assert!(!task.verify_targets(&doc));

    // 重做恢复编辑结果，旧任务仍失效。
    assert!(doc.redo());
    assert_eq!(doc.data.model.notes[60][0], preview_after);
    assert!(!task_valid_for(
        &task,
        Some(&doc),
        true,
        egui::ViewportId::ROOT
    ));
    assert!(!task.matches_revision(&doc));

    // 重做后的连续普通编辑正常累计历史，不受旧任务影响。
    let current = doc.data.model.notes[60][0];
    doc.edit.selected.clear();
    doc.edit
        .selected
        .add_rect_track(current.start_tick, current.start_tick + 1, 60, 60, 1, 1);
    doc.edit.sel_rect.rects = vec![(
        current.start_tick as f64,
        current.start_tick as f64 + 1.0,
        60,
        60,
    )];
    let before_follow = doc.capture_snapshot();
    let follow = doc
        .apply_note_field_edit(
            yinhe_editor_core::document::note_edit::NoteField::Velocity,
            &yinhe_editor_core::num_expr::parse_num_expr("+5").unwrap(),
        )
        .expect("follow-up edit");
    doc.push_undo(follow, "follow", before_follow);
    doc.finish_history_change();
    assert_eq!(
        doc.data.model.notes[60][0].velocity,
        preview_after.velocity.saturating_add(5).min(127)
    );
    assert_eq!(doc.undo_past_len(), 2);
    assert!(!task_valid_for(
        &task,
        Some(&doc),
        true,
        egui::ViewportId::ROOT
    ));

    // 之后仍可启动新任务并正常预览，不残留旧目标。
    let new_task = HumanizeTask::start(
        &doc,
        egui::ViewportId::ROOT,
        doc.edit.selected.clone(),
        doc.edit.sel_rect.clone(),
    )
    .expect("new task");
    assert!(task_valid_for(
        &new_task,
        Some(&doc),
        true,
        egui::ViewportId::ROOT
    ));
    assert_eq!(new_task.target_count(), 1);
    assert_eq!(new_task.preview_notes()[0].0.id, a);
    assert!(new_task.shows_preview());
}

#[test]
fn small_view_clamps_task_panel_and_keeps_footer_reachable() {
    let (doc, task) = fresh_task();
    let size = egui::vec2(300.0, 260.0);
    let view = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), size);
    let mut h = task_harness_sized(doc, task, size, view);
    h.run();
    h.run();
    h.step();
    h.step();
    let panel = h.state().host.last_rect;
    assert!(panel.is_positive());
    assert!(
        panel.min.x >= -0.5 && panel.max.x <= size.x + 0.5,
        "面板宽度夹到窄视口内: {panel:?}"
    );
    assert!(
        panel.min.y >= -0.5 && panel.max.y <= size.y + 0.5,
        "面板高度夹到矮视口内: {panel:?}"
    );
    let cancel_rect = h.get_by_role_and_label(Role::Button, &lbl_cancel()).rect();
    assert!(
        cancel_rect.min.y >= panel.min.y && cancel_rect.max.y <= panel.max.y,
        "取消按钮应留在可见面板内: {cancel_rect:?} panel={panel:?}"
    );
    click_button(&mut h, &lbl_cancel());
    assert_eq!(h.state().actions.last(), Some(&HumanizeTaskAction::Cancel));
}

#[test]
fn collapse_preserves_humanize_task_seed_params_and_preview() {
    let (doc, mut task) = fresh_task();
    task.seed = 0xCAFE_BABE_1234_5678;
    task.velocity = 12;
    task.refresh_preview();
    let preview = task.preview_notes();
    task.audio_live = true;
    let mut h = task_harness(doc, task);
    h.run();
    h.run();
    click_button(&mut h, t!("edit_hud.action.collapse").as_ref());
    for _ in 0..12 {
        h.step();
    }
    assert!(h.state().prefs.collapsed);
    let task = h
        .state()
        .host
        .humanize_task
        .as_ref()
        .expect("收起不得取消任务");
    assert_eq!(task.seed, 0xCAFE_BABE_1234_5678);
    assert_eq!(task.velocity, 12);
    assert_eq!(task.target_count(), 2);
    assert_eq!(task.preview_notes(), preview);
    assert!(task.audio_live, "收起不改类人化试听策略");
    assert!(!task.original_compare, "收起释放按住对比");
    assert_eq!(h.state().doc.undo_past_len(), 0);
    // 展开后恢复原任务控件。
    click_button(&mut h, t!("edit_hud.action.expand").as_ref());
    for _ in 0..12 {
        h.step();
    }
    assert!(!h.state().prefs.collapsed);
    assert!(h.state().host.humanize_task.is_some());
    assert!(
        h.query_all_by_role_and_label(Role::Button, &lbl_apply())
            .next()
            .is_some(),
        "展开后应恢复任务底栏"
    );
}

#[test]
fn replacing_task_slot_returns_old_task_and_new_preview_has_no_old_target_residue() {
    let mut doc = make_doc();
    add_note(&mut doc, 100, 200, 60, 100);
    add_note(&mut doc, 300, 400, 64, 80);
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(100, 101, 60, 60, 1, 1);
    doc.edit.sel_rect.rects = vec![(100.0, 101.0, 60, 60)];
    let mut old_task = HumanizeTask::start(
        &doc,
        egui::ViewportId::ROOT,
        doc.edit.selected.clone(),
        doc.edit.sel_rect.clone(),
    )
    .expect("old task");
    old_task.audio_live = true;
    old_task.original_compare = true;
    old_task.audio_compare_state = true;
    assert!(old_task.ghost_notes_in_window(60, 60, 0, 1000).len() == 1);

    // 切换任务：槽位替换返回旧任务；新任务只锁定新目标，旧目标不在新预览/隐藏表中残留。
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(300, 301, 64, 64, 1, 1);
    doc.edit.sel_rect.rects = vec![(300.0, 301.0, 64, 64)];
    let new_task = HumanizeTask::start(
        &doc,
        egui::ViewportId::ROOT,
        doc.edit.selected.clone(),
        doc.edit.sel_rect.clone(),
    )
    .expect("new task");
    let mut host = EditHudHost {
        humanize_task: Some(old_task),
        ..Default::default()
    };
    let replaced = replace_humanize_task(&mut host, new_task).expect("应返回旧任务");
    assert_eq!(replaced.target_count(), 1);
    assert!(replaced.audio_live && replaced.original_compare);
    let active = host.humanize_task.as_ref().expect("新任务已装入");
    assert_eq!(active.target_count(), 1);
    assert_eq!(active.preview_notes()[0].1, 64);
    assert!(active.ghost_notes_in_window(64, 64, 0, 1000).len() == 1);
    assert!(active.ghost_notes_in_window(60, 60, 0, 1000).is_empty());
    assert_eq!(active.hidden_originals().len(), 1);
    let original60 = doc.data.model.notes[60][0];
    let original64 = doc.data.model.notes[64][0];
    assert!(!active.hidden_originals().is_hidden(&original60, 60));
    assert!(active.hidden_originals().is_hidden(&original64, 64));
    assert!(!active.audio_live && !active.original_compare);
}

const WINDOW_EQUIV_WINDOWS: &[(u8, u8, u32, u32)] = &[
    (0, 127, 0, 1),
    (0, 127, 0, 2),
    (0, 127, 0, u32::MAX),
    (48, 48, 0, 50),
    (48, 52, 0, 1),
    (48, 60, 99, 101),
    (48, 64, 198, 206),
    (0, 127, 199, 201),
    (0, 127, 799, 801),
    (36, 36, 0, 1000),
    (60, 64, 104, 106),
    (0, 127, 500, 502),
    (48, 52, 0, 1),
    (70, 72, 0, 1000),
    (90, 100, 0, 1000),
    (120, 130, 0, 1000),
    (70, 60, 0, 1000),
];

fn assert_window_preview_matches_full(task: &HumanizeTask) {
    let full = task.preview_notes();
    for &(key_lo, key_hi, tick_lo, tick_hi) in WINDOW_EQUIV_WINDOWS {
        if tick_lo >= tick_hi || key_lo > key_hi {
            continue;
        }
        let want: Vec<_> = full
            .iter()
            .filter(|(note, key)| {
                *key >= key_lo
                    && *key <= key_hi
                    && note.start_tick < tick_hi
                    && note.end_tick > tick_lo
            })
            .map(|(note, key)| {
                (
                    note.start_tick,
                    note.end_tick,
                    *key,
                    note.track,
                    note.velocity,
                )
            })
            .collect();
        let got = task.ghost_notes_in_window(key_lo, key_hi, tick_lo, tick_hi);
        assert_eq!(
            got, want,
            "窗口 ({key_lo},{key_hi},{tick_lo},{tick_hi}) 必须只包含全量预览中相交音符"
        );
    }
    // 零宽/反向键窗口不产生 ghost，也不 panic。
    assert!(task.ghost_notes_in_window(60, 60, 100, 100).is_empty());
    assert!(task.ghost_notes_in_window(70, 60, 0, 1000).is_empty());
}

#[test]
fn window_preview_matches_full_preview_across_units_tempo_and_boundaries() {
    let mut doc = make_doc();
    doc.edit.allow_overlapping_notes = true;
    add_note(&mut doc, 0, 40, 48, 30);
    add_note(&mut doc, 0, 1, 50, 70);
    add_note(&mut doc, 0, 0, 52, 90);
    add_note(&mut doc, 97, 105, 60, 64);
    add_note(&mut doc, 105, 140, 60, 64);
    add_note(&mut doc, 198, 205, 64, 10);
    add_note(&mut doc, 205, 260, 64, 127);
    add_note(&mut doc, 500, 503, 72, 100);
    add_note(&mut doc, 900, 950, 36, 0);
    select_all_notes(&mut doc);

    // 多段速度：120/300/60 BPM；毫秒偏移必须按最大 BPM 保守外扩。
    let mut model = (*doc.data.model).clone();
    let mut tempo = (*model.tempo_map).clone();
    tempo.ticks_per_beat = 480;
    tempo.tempo_segments = vec![
        TempoSegment {
            start_tick: 0,
            start_time: 0.0,
            micros_per_quarter: 500_000,
        },
        TempoSegment {
            start_tick: 200,
            start_time: 0.25,
            micros_per_quarter: 200_000,
        },
        TempoSegment {
            start_tick: 800,
            start_time: 1.0,
            micros_per_quarter: 1_000_000,
        },
    ];
    model.tempo_map = Arc::new(tempo);
    doc.data.model = Arc::new(model);

    let mut task = HumanizeTask::start(
        &doc,
        egui::ViewportId::ROOT,
        doc.edit.selected.clone(),
        doc.edit.sel_rect.clone(),
    )
    .expect("task start");
    assert_eq!(task.target_count(), 9);

    // 默认单位组合：毫秒 + 百分比长度 + 80% 和弦同步。
    task.seed = 0x0123_4567_89AB_CDEF;
    task.timing_ms = 12;
    task.timing_unit = HumanizeTimingUnit::Milliseconds;
    task.gate_percent = 25;
    task.gate_unit = HumanizeGateUnit::Percent;
    task.velocity = 20;
    task.chord_sync = 80;
    task.distribution = HumanizeDistribution::Natural;
    task.refresh_preview();
    assert_window_preview_matches_full(&task);

    // tick 单位 + 独立随机 + 不同分布。
    task.seed = 0xDEAD_BEEF_CAFE_BABE;
    task.timing_ticks = 40;
    task.timing_unit = HumanizeTimingUnit::Ticks;
    task.gate_ticks = 7;
    task.gate_unit = HumanizeGateUnit::Ticks;
    task.velocity = 0;
    task.chord_sync = 0;
    task.distribution = HumanizeDistribution::Uniform;
    task.refresh_preview();
    assert_window_preview_matches_full(&task);

    // 大毫秒偏移（跨 300 BPM 段）+ 50% 长度 + 100% 同步 + 力度极值。
    task.seed = 0x1111_2222_3333_4444;
    task.timing_ms = 30;
    task.timing_unit = HumanizeTimingUnit::Milliseconds;
    task.gate_percent = 50;
    task.gate_unit = HumanizeGateUnit::Percent;
    task.velocity = 127;
    task.chord_sync = 100;
    task.distribution = HumanizeDistribution::Natural;
    task.refresh_preview();
    assert!(task.has_changes);
    assert_window_preview_matches_full(&task);

    // 全零参数：无变化、无探测，窗口仍是原始音符。
    task.timing_ms = 0;
    task.timing_ticks = 0;
    task.velocity = 0;
    task.gate_percent = 0;
    task.gate_ticks = 0;
    task.refresh_preview();
    assert!(!task.has_changes);
    assert_window_preview_matches_full(&task);
}

#[test]
fn zero_length_target_gate_expansion_is_included_in_window_candidates() {
    let mut doc = make_doc();
    doc.edit.allow_overlapping_notes = true;
    add_note(&mut doc, 500, 500, 60, 80);
    add_note(&mut doc, 800, 800, 60, 80);
    select_all_notes(&mut doc);
    let mut task = HumanizeTask::start(
        &doc,
        egui::ViewportId::ROOT,
        doc.edit.selected.clone(),
        doc.edit.sel_rect.clone(),
    )
    .expect("task start");
    task.timing_ms = 0;
    task.timing_ticks = 0;
    task.timing_unit = HumanizeTimingUnit::Ticks;
    task.velocity = 0;
    task.gate_percent = 50;
    task.gate_unit = HumanizeGateUnit::Percent;
    task.chord_sync = 0;
    // 找一个让零长度音符被 gate 扩到 2 tick 的种子，构造窗口 [501,502)。
    let mut found = None;
    for seed in 0..256u64 {
        task.seed = seed;
        task.refresh_preview();
        let full = task.preview_notes();
        if let Some((note, _)) = full
            .iter()
            .find(|(note, _)| note.start_tick == 500 && note.end_tick > 501)
        {
            found = Some((seed, note.end_tick));
            break;
        }
    }
    let (seed, end_tick) = found.expect("应存在把零长度音符扩到 2 tick 的种子");
    task.seed = seed;
    task.refresh_preview();
    assert_eq!(end_tick, 502);
    let full = task.preview_notes();
    let want: Vec<_> = full
        .iter()
        .filter(|(note, _)| note.start_tick < 502 && note.end_tick > 501)
        .map(|(note, key)| {
            (
                note.start_tick,
                note.end_tick,
                *key,
                note.track,
                note.velocity,
            )
        })
        .collect();
    assert!(!want.is_empty(), "种子 {seed} 的预览必须落入窗口");
    assert_eq!(task.ghost_notes_in_window(60, 60, 501, 502), want);
}

#[test]
fn preview_window_and_audition_work_only_on_visible_slice() {
    let mut doc = make_doc();
    for round in 0..120u32 {
        for key in 48..72u8 {
            add_note(&mut doc, round * 120, round * 120 + 60, key, 64);
        }
    }
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(0, 20_000, 0, 127, 1, 1);
    doc.edit.sel_rect.rects = vec![(0.0, 20_000.0, 0, 127)];
    let total = 120 * 24;
    let mut task = HumanizeTask::start(
        &doc,
        egui::ViewportId::ROOT,
        doc.edit.selected.clone(),
        doc.edit.sel_rect.clone(),
    )
    .expect("task start");
    assert_eq!(task.target_count(), total);
    task.seed = 0x5555_AAAA_1234_9876;
    task.timing_ms = 0;
    task.timing_ticks = 5;
    task.timing_unit = HumanizeTimingUnit::Ticks;
    task.velocity = 10;
    task.gate_percent = 10;
    task.gate_unit = HumanizeGateUnit::Percent;
    task.chord_sync = 0;
    task.refresh_preview();

    // 窄窗口：4 个键 × 约 5 轮，只应触碰视口候选，不触发全量刷新。
    task.reset_probe_counts();
    let ghosts = task.ghost_notes_in_window(60, 63, 4800, 5400);
    let (probe, candidates) = task.probe_counts();
    assert!(!ghosts.is_empty());
    assert_eq!(probe, 0, "窗口查询不得调用 refresh 全量探测");
    assert!(
        candidates > 0 && candidates < total / 4,
        "候选数 {candidates} / {total}"
    );
    let full = task.preview_notes();
    let want: Vec<_> = full
        .iter()
        .filter(|(note, key)| {
            (60..=63).contains(key) && note.start_tick < 5400 && note.end_tick > 4800
        })
        .map(|(note, key)| {
            (
                note.start_tick,
                note.end_tick,
                *key,
                note.track,
                note.velocity,
            )
        })
        .collect();
    assert_eq!(ghosts, want);

    // 试听复用同一视口窗口：预览与原始对比都不再构造全选事件。
    task.record_visible_window((60, 63, 4800, 5400));
    task.reset_probe_counts();
    let preview_reqs = task.audition_requests(false);
    let preview_probe = task.probe_counts();
    assert_eq!(preview_reqs.len(), ghosts.len());
    assert!(preview_reqs.len() < total / 4);
    assert_eq!(preview_probe.0, 0);
    assert!(preview_probe.1 > 0 && preview_probe.1 < total / 4);
    let original_reqs = task.audition_requests(true);
    assert!(!original_reqs.is_empty() && original_reqs.len() < total / 4);

    // 无窗口 fallback 仍保持完整语义（用于未渲染视口的 API/测试路径）。
    task.clear_visible_window();
    assert_eq!(task.audition_requests(true).len(), total);
    assert_eq!(task.audition_requests(false).len(), total);

    // 有变化的调参在第一处变化即停；无变化参数不做全量探测。
    task.reset_probe_counts();
    task.velocity = 20;
    task.refresh_preview();
    assert!(task.has_changes);
    let (refresh_probe, _) = task.probe_counts();
    assert!(
        refresh_probe > 0 && refresh_probe < total,
        "refresh 应早停而非全量探测：{refresh_probe}/{total}"
    );
    task.reset_probe_counts();
    task.velocity = 0;
    task.timing_ticks = 0;
    task.gate_percent = 0;
    task.refresh_preview();
    assert!(!task.has_changes);
    assert_eq!(task.probe_counts(), (0, 0));
}
