//! 显示轨过滤切换时的选区保留策略回归。
//!
//! 全局场景只有一份：本文件单独作为测试进程，用例串行执行。

use std::sync::Mutex;

use yinhe_mobile_core::scene;

static LOCK: Mutex<()> = Mutex::new(());

#[test]
fn narrowing_display_track_clears_selection_but_showing_all_preserves_it() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(scene::new_project(), 1);

    // 收窄到 track 1 会隐藏其它轨，必须清选区。
    {
        let mut s = scene::scene().lock().expect("scene");
        let doc = s.document.as_mut().expect("doc");
        doc.edit.selected.clear();
        doc.edit.selected.add_rect_track(0, 100, 60, 60, 1, 1);
    }
    assert_eq!(scene::set_display_track(1), 1);
    {
        let s = scene::scene().lock().expect("scene");
        assert!(
            s.document.as_ref().expect("doc").edit.selected.is_empty(),
            "收窄显示轨应清空旧选区"
        );
    }

    // 在单轨视图中重新选择，再切回全轨：不能丢失当前选区。
    {
        let mut s = scene::scene().lock().expect("scene");
        let doc = s.document.as_mut().expect("doc");
        doc.edit.selected.clear();
        doc.edit.selected.add_rect_track(0, 100, 60, 60, 1, 1);
    }
    assert_eq!(scene::set_display_track(-1), 1);
    {
        let s = scene::scene().lock().expect("scene");
        let doc = s.document.as_ref().expect("doc");
        assert_eq!(
            doc.edit.selected.rects,
            vec![(0, 100, 60, 60, 1, 1)],
            "切回全部轨道应保留当前选区"
        );
    }
}
