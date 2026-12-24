//! 文档后台任务的结果标记与文档替换竞态回归。
//!
//! 全局场景/doc_job 槽只有一份：本文件单独作为测试进程，用例串行执行。

use std::sync::Mutex;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::Value;
use yinhe_mobile_core::doc_job::{self, Reload};
use yinhe_mobile_core::scene;

static LOCK: Mutex<()> = Mutex::new(());

fn wait_done() -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let raw = doc_job::status_json();
        let st: Value = serde_json::from_str(&raw).expect("doc_job status json");
        if matches!(st["state"].as_u64(), Some(2) | Some(3)) {
            return st;
        }
        assert!(Instant::now() < deadline, "等待任务超时: {raw}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn job_reports_applied_flag_from_closure() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(scene::new_project(), 1);

    assert_eq!(
        doc_job::try_start("noop", Reload::Notes, |_doc, _job| false, None::<fn()>,),
        1
    );
    let st = wait_done();
    assert_eq!(st["state"], 2, "无变化不是异常失败: {st}");
    assert_eq!(st["applied"], false, "闭包返回 false 必须保留");

    assert_eq!(
        doc_job::try_start(
            "changed",
            Reload::Notes,
            |doc, _job| {
                doc.data.work_time_secs = 7;
                true
            },
            None::<fn()>,
        ),
        1
    );
    let st = wait_done();
    assert_eq!(st["state"], 2);
    assert_eq!(st["applied"], true);
    let s = scene::scene().lock().expect("scene");
    assert_eq!(
        s.document.as_ref().expect("doc").data.work_time_secs,
        7,
        "正常任务应把文档放回"
    );
}

#[test]
fn replaced_document_is_not_overwritten_by_running_job() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(scene::new_project(), 1);
    assert_eq!(scene::set_track_name(1, "old".into()), 1);

    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    assert_eq!(
        doc_job::try_start(
            "blocked",
            Reload::Notes,
            move |doc, _job| {
                doc.data.work_time_secs = 99;
                started_tx.send(()).expect("signal started");
                release_rx.recv().expect("wait release");
                true
            },
            None::<fn()>,
        ),
        1
    );
    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("worker started");

    // 任务运行期间新建并改名当前文档（模拟打开/新建替换）。
    assert_eq!(scene::new_project(), 1);
    assert_eq!(scene::set_track_name(1, "new".into()), 1);
    release_tx.send(()).expect("release worker");

    let st = wait_done();
    assert_eq!(st["state"], 3, "旧文档任务应被丢弃: {st}");
    assert_eq!(st["applied"], false);
    let s = scene::scene().lock().expect("scene");
    let doc = s.document.as_ref().expect("doc");
    let name = doc.data.model.tracks[1].name.to_string();
    assert_eq!(name, "new", "新文档不得被旧任务覆盖");
    assert_ne!(doc.data.work_time_secs, 99);
}
