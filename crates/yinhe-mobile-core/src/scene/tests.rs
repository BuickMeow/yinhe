use yinhe_core::TrackData;
use yinhe_types::automation::{AutomationLane, AutomationTarget};

use super::automation::visible_lane;

fn lane(target: AutomationTarget) -> AutomationLane {
    AutomationLane {
        target,
        track: 0,
        events: Vec::new(),
    }
}

/// 拖动选框控制点期间不能丢掉 sel_target，否则 overlay 会退回旧矩形来回抖。
#[test]
fn sel_target_survives_while_drag_active() {
    let mut s = super::RenderScene::default();
    s.set_sel_target([0.0, 0.0, 100.0, 40.0]);
    s.sel_drag_active = true;
    s.sel_anim = [0.0; 4];
    s.tick_preview_anim();
    assert!(s.sel_target.is_some(), "拖动期间 sel_target 必须保留");
    s.sel_drag_active = false;
    s.tick_preview_anim();
    assert!(s.sel_target.is_none(), "松手后预览应回到已提交矩形");
}

/// `panel.lane` 与渲染层一致使用 0 基下标：0 = 第一条可绘制自动化 lane。
#[test]
fn visible_lane_is_zero_based() {
    let mut track = TrackData::new(0, 0);
    track.automation_lanes = vec![
        lane(AutomationTarget::CC { controller: 7 }),
        lane(AutomationTarget::CC { controller: 10 }),
    ];
    assert_eq!(visible_lane(&track, 0).map(|v| v.0), Some(0));
    assert_eq!(visible_lane(&track, 1).map(|v| v.0), Some(1));
    assert!(visible_lane(&track, 2).is_none());
}

/// 88/128/256 键数与事件行开关必须跨会话保留：写进 settings.txt，重载后恢复。
///
/// 回归：移动端打开工程时 `apply_document` 会重建 PR 视口，旧实现把键数
/// 一起重置成 128；事件行默认写死 METER，用户关掉后重开又冒出来。
#[test]
fn user_view_settings_survive_settings_reload() {
    let dir = std::env::temp_dir().join(format!("yinhe-pr-keys-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("创建临时目录");
    super::set_files_dir(dir.to_string_lossy().into_owned());

    assert_eq!(super::set_pr_key_count(256), 1);
    super::set_event_rows_mask(0, 1 << 5); // AR 只开 TEMPO（bit5）
    super::set_event_rows_mask(1, 0); // PR 全关
    assert_eq!(crate::audio::pr_key_count(), 256);

    // 模拟进程重启：内存值回到默认，再从同一目录加载。
    crate::audio::set_pr_key_count(128);
    crate::audio::set_event_rows_mask(0, 1 << 1);
    crate::audio::set_event_rows_mask(1, 1 << 1);
    super::load_settings();
    assert_eq!(crate::audio::pr_key_count(), 256);
    assert_eq!(crate::audio::event_rows_mask(0), 1 << 5);
    assert_eq!(crate::audio::event_rows_mask(1), 0);

    // 非法值直接拒绝，且不破坏已保存的值。
    assert_eq!(super::set_pr_key_count(100), 0);
    assert_eq!(crate::audio::pr_key_count(), 256);

    let _ = std::fs::remove_dir_all(&dir);
}

/// 事件行默认全关：不再强制显示 METER。
#[test]
fn default_event_rows_are_empty() {
    let settings = crate::audio::AudioSettings::default();
    assert_eq!(settings.event_rows_ar, 0);
    assert_eq!(settings.event_rows_pr, 0);
    assert_eq!(yinhe_types::EventRowsState::default().visible_count(), 0);
}

/// 移动端曲线分割插点与原始力度音符命中：共享桌面规则，一次 undo。
#[test]
fn mobile_curve_insert_and_raw_velocity_hit_share_desktop_rules() {
    use yinhe_types::AutomationLane;
    use yinhe_types::automation::{AutomationEvent, SegmentShape};

    let curve = SegmentShape::from_css_bezier(0.42, 0.0, 0.58, 1.0);
    let mut doc = yinhe_editor_core::Document::empty();
    for (tick, value) in [(0u32, 120.0f32), (480, 600.0)] {
        doc.add_automation_event(
            0,
            AutomationTarget::Tempo,
            AutomationEvent {
                id: 0,
                tick,
                value,
                shape: curve,
            },
        )
        .expect("添加 Tempo 事件");
    }
    doc.add_note(
        1,
        yinhe_core::NoteEvent {
            id: 0,
            key: 60,
            start_tick: 100,
            end_tick: 200,
            velocity: 100,
        },
    );
    let events = doc.data.model.conductor.tempo.events.clone();
    let ins = AutomationLane::line_insertion_in(&events, 240).expect("线段内插点");
    let note_id = doc.data.model.notes[60]
        .range(100, 101)
        .next()
        .expect("音符")
        .id;

    let mut s = super::scene().lock().expect("scene");
    s.document = Some(doc);
    s.pr_track_visible = vec![true; s.document.as_ref().unwrap().data.model.tracks.len()];
    drop(s);

    let ok = super::automation::insert_automation_point(0, 0, 240.0, 0, f64::from(ins.value), 1.0);
    assert_eq!(ok, 1, "命中曲线线段应插点");
    {
        let s = super::scene().lock().expect("scene");
        let doc = s.document.as_ref().expect("doc");
        let ev = &doc.data.model.conductor.tempo.events;
        assert_eq!(ev.len(), 3);
        let inserted = ev.iter().find(|e| e.tick == 240).expect("新锚点");
        assert_eq!(inserted.shape, ins.right_shape);
        assert_eq!(inserted.value, ins.value);
        assert_eq!(ev[0].shape, ins.left_shape);
        assert!(doc.history.can_undo(), "应有一笔 undo");
        drop(s);
    }

    let hit = {
        let s = super::scene().lock().expect("scene");
        let doc = s.document.as_ref().expect("doc");
        super::edit::hit_velocity_note_for_doc(doc, &[true], 1, 100.0, 100.0, 1.0, 126.0, 3.0)
    }
    .expect("命中原始力度音符");
    assert_eq!(hit.id, note_id);
    assert_eq!(hit.velocity, 100);

    assert_eq!(
        super::edit::set_velocity_note_by_id(note_id, 60, 100.0, 1, 70.0),
        1
    );
    {
        let s = super::scene().lock().expect("scene");
        let doc = s.document.as_ref().expect("doc");
        let note = doc.data.model.notes[60]
            .range(100, 101)
            .next()
            .expect("音符");
        assert_eq!(note.velocity, 70);
        assert!(doc.history.can_undo());
        drop(s);
    }
    let mut s = super::scene().lock().expect("scene");
    s.document = None;
    s.pr_track_visible.clear();
    drop(s);
}

/// 移动端力度 1 也能按与 shader 一致的留白坐标命中。
#[test]
fn mobile_velocity_one_hit_uses_padded_axis() {
    let mut doc = yinhe_editor_core::Document::empty();
    doc.add_note(
        1,
        yinhe_core::NoteEvent {
            id: 0,
            key: 60,
            start_tick: 100,
            end_tick: 200,
            velocity: 1,
        },
    );
    let hit = super::edit::hit_velocity_note_for_doc(&doc, &[true], 1, 100.0, 1.0, 1.0, 80.0, 3.0)
        .expect("vel=1 应命中");
    assert_eq!(hit.velocity, 1);
    assert!(
        super::edit::hit_velocity_note_for_doc(&doc, &[true], 1, 100.0, 1.0, 1.0, 80.0, 3.0)
            .is_some()
    );
}
