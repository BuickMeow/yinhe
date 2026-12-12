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

/// 88/128/256 键数必须跨会话保留：写进 settings.txt，重载后恢复。
///
/// 回归：移动端打开工程时 `apply_document` 会重建 PR 视口，旧实现把键数
/// 一起重置成 128，顶栏与实际琴键各说各话。
#[test]
fn pr_key_count_survives_settings_reload() {
    let dir = std::env::temp_dir().join(format!("yinhe-pr-keys-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("创建临时目录");
    super::set_files_dir(dir.to_string_lossy().into_owned());

    assert_eq!(super::set_pr_key_count(256), 1);
    assert_eq!(crate::audio::pr_key_count(), 256);

    // 模拟进程重启：内存值回到默认，再从同一目录加载。
    crate::audio::set_pr_key_count(128);
    super::load_settings();
    assert_eq!(crate::audio::pr_key_count(), 256);

    // 非法值直接拒绝，且不破坏已保存的值。
    assert_eq!(super::set_pr_key_count(100), 0);
    assert_eq!(crate::audio::pr_key_count(), 256);

    let _ = std::fs::remove_dir_all(&dir);
}
