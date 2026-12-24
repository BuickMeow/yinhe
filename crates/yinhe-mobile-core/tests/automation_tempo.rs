//! Conductor Tempo 的 AM 批量处理/删除 FFI 回归。
//!
//! 全局场景与 doc_job 槽只有一份：本文件单独作为测试进程，用例串行执行。

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

use yinhe_mobile_core::doc_job;
use yinhe_mobile_core::scene;

static LOCK: Mutex<()> = Mutex::new(());

fn wait_job_done() {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let raw = doc_job::status_json();
        let st: Value = serde_json::from_str(&raw).expect("doc_job status json");
        match st["state"].as_u64() {
            Some(2) => return,
            Some(3) => panic!("doc job failed: {raw}"),
            _ => {}
        }
        assert!(Instant::now() < deadline, "等待文档任务超时: {raw}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn tempo_am_batch_and_delete_apply_to_conductor() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(scene::new_project(), 1);
    assert_eq!(scene::insert_automation(0, 0, 100.0, 0, 120.0), 1);
    assert_eq!(scene::insert_automation(0, 0, 300.0, 0, 180.0), 1);

    scene::set_automation_panel(320.0, 120.0, true, 0, None, true);
    scene::set_automation_selection(&[100, 300]);

    // 批量 +20 BPM：Tempo 以 BPM 展示值计算，而不是 0..1 归一化。
    assert_eq!(scene::automation_batch_edit("+20", ""), 1);
    wait_job_done();
    {
        let s = scene::scene().lock().expect("scene");
        let doc = s.document.as_ref().expect("doc");
        let events = &doc.data.model.conductor.tempo.events;
        assert_eq!(
            events.iter().map(|e| (e.tick, e.value)).collect::<Vec<_>>(),
            vec![(100, 140.0), (300, 200.0)]
        );
    }

    // 选区删除也走同一 conductor target，不再静默返回 0。
    assert_eq!(scene::delete_automation_anchors(0, 0, &[100]), 1);
    {
        let s = scene::scene().lock().expect("scene");
        let doc = s.document.as_ref().expect("doc");
        let events = &doc.data.model.conductor.tempo.events;
        assert_eq!(
            events.iter().map(|e| (e.tick, e.value)).collect::<Vec<_>>(),
            vec![(300, 200.0)]
        );
    }

    // undo 恢复被删锚点及批量处理后的值。
    assert_eq!(scene::undo(), 1);
    wait_job_done();
    let s = scene::scene().lock().expect("scene");
    let doc = s.document.as_ref().expect("doc");
    let events = &doc.data.model.conductor.tempo.events;
    assert_eq!(
        events.iter().map(|e| (e.tick, e.value)).collect::<Vec<_>>(),
        vec![(100, 140.0), (300, 200.0)]
    );
}

#[test]
fn automation_selection_drops_ticks_missing_from_current_lane() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(scene::new_project(), 1);
    assert_eq!(scene::insert_automation(0, 0, 100.0, 0, 120.0), 1);
    scene::set_automation_panel(320.0, 120.0, true, 0, None, true);
    scene::set_automation_selection(&[100, 999]);
    let s = scene::scene().lock().expect("scene");
    assert_eq!(s.automation_panel.selected_ticks, vec![100]);
}
