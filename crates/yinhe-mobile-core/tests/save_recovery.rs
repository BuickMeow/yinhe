//! 移动端保存确认、恢复保留与文档版本绑定回归。
//!
//! 全局场景/保存槽只有一个：测试串行执行，每个用例用独立临时目录。

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;
use yinhe_mobile_core::scene;

static LOCK: Mutex<()> = Mutex::new(());

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yinhe-save-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("创建测试目录");
        Self(dir)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn wait_save_state(expected: u64) -> Value {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let raw = scene::save_status_json();
        let st: Value = serde_json::from_str(&raw).expect("save status json");
        if st["state"].as_u64() == Some(expected) {
            return st;
        }
        if st["state"].as_u64() == Some(3) {
            panic!("保存失败: {raw}");
        }
        assert!(
            std::time::Instant::now() < deadline,
            "等待保存状态超时: {raw}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_load_done() {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let raw = scene::load_status_json();
        let st: Value = serde_json::from_str(&raw).expect("load status json");
        match st["state"].as_u64() {
            Some(2) => return,
            Some(3) => panic!("加载失败: {raw}"),
            _ => {}
        }
        assert!(
            std::time::Instant::now() < deadline,
            "等待加载完成超时: {raw}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn track_name(index: usize) -> String {
    let s = scene::scene().lock().expect("scene");
    s.document
        .as_ref()
        .expect("文档")
        .data
        .model
        .tracks
        .get(index)
        .map(|t| t.name.to_string())
        .unwrap_or_default()
}

#[test]
fn save_confirm_keeps_edits_made_during_save_and_ignores_duplicates() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = TempDir::new("confirm");
    scene::set_files_dir(dir.path().to_string_lossy().into_owned());
    assert_eq!(scene::new_project(), 1);
    assert_eq!(scene::set_track_name(1, "before".into()), 1);

    let out = dir.path().join("out.yin");
    let out_str = out.to_string_lossy().into_owned();
    assert_eq!(scene::save_project_start(out_str.clone()), 1);
    wait_save_state(2);
    // 临时文件写好但平台尚未确认：文档仍脏，路径未确认。
    assert_eq!(scene::doc_state()[2], 1, "平台确认前不能变干净");

    // 保存期间的新修改。
    assert_eq!(scene::set_track_name(1, "after".into()), 1);
    assert_eq!(scene::mark_saved(), 1, "平台成功回调应确认绑定请求");
    assert_eq!(
        scene::doc_state()[2],
        1,
        "保存期间的新编辑不能被旧快照标为已保存"
    );
    let loaded = yinhe_yin::load_yin(&out).expect("读回临时文件");
    assert_eq!(loaded.tracks[1].name, "before", "磁盘仍是发起保存时的快照");
    assert_eq!(track_name(1), "after", "内存保持新修改");

    // 重新保存最新版本，确认后应变干净。
    assert_eq!(scene::save_project_start(out_str.clone()), 1);
    wait_save_state(2);
    assert_eq!(scene::mark_saved(), 1);
    assert_eq!(scene::doc_state()[2], 0, "保存最新版本后应为干净");
    let loaded = yinhe_yin::load_yin(&out).expect("读回临时文件");
    assert_eq!(loaded.tracks[1].name, "after");

    // 重复回调不能确认之后的新编辑。
    assert_eq!(scene::set_track_name(1, "third".into()), 1);
    assert_eq!(scene::doc_state()[2], 1);
    assert_eq!(scene::mark_saved(), 0, "重复回调应被拒绝");
    assert_eq!(scene::doc_state()[2], 1, "新编辑保持未保存");
}

#[test]
fn save_confirm_rejects_switched_document_and_same_depth_branch() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = TempDir::new("switch");
    scene::set_files_dir(dir.path().to_string_lossy().into_owned());

    // 1) 保存期间切换文档：旧回调不能把新文档标为干净。
    assert_eq!(scene::new_project(), 1);
    assert_eq!(scene::set_track_name(1, "a".into()), 1);
    let out = dir.path().join("a.yin");
    assert_eq!(
        scene::save_project_start(out.to_string_lossy().into_owned()),
        1
    );
    wait_save_state(2);
    assert_eq!(scene::new_project(), 1);
    assert_eq!(scene::set_track_name(1, "other".into()), 1);
    assert_eq!(scene::doc_state()[2], 1);
    assert_eq!(scene::mark_saved(), 0, "切文档后的迟到回调应被拒绝");
    assert_eq!(scene::doc_state()[2], 1, "新文档不能被旧保存标干净");

    // 2) 撤销后同深度新分支：状态 id 不同，不能用旧 marker 标干净。
    assert_eq!(scene::new_project(), 1);
    assert_eq!(scene::set_track_name(1, "b".into()), 1);
    assert_eq!(scene::set_track_name(1, "c".into()), 1);
    let out2 = dir.path().join("b.yin");
    assert_eq!(
        scene::save_project_start(out2.to_string_lossy().into_owned()),
        1
    );
    wait_save_state(2);
    {
        let mut s = scene::scene().lock().expect("scene");
        let doc = s.document.as_mut().expect("文档");
        assert!(doc.undo(), "撤销最近的改名");
    }
    assert_eq!(scene::set_track_name(1, "branch".into()), 1);
    assert_eq!(scene::mark_saved(), 1, "同一文档的确认仍应返回成功");
    assert_eq!(
        scene::doc_state()[2],
        1,
        "撤销后的新分支不能被旧保存标记为已保存"
    );
}

#[test]
fn autosave_recovery_stays_dirty_and_keeps_backup_until_saved() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = TempDir::new("recovery");
    scene::set_files_dir(dir.path().to_string_lossy().into_owned());

    // 制作一个零音符、仅改了轨名的工程文件（调研复现用的最小样例）。
    assert_eq!(scene::new_project(), 1);
    assert_eq!(scene::set_track_name(1, "before".into()), 1);
    let produced = dir.path().join("produced.yin");
    assert_eq!(
        scene::save_project_start(produced.to_string_lossy().into_owned()),
        1
    );
    wait_save_state(2);
    assert_eq!(scene::mark_saved(), 1);
    assert_eq!(scene::doc_state()[2], 0);

    // 模拟崩溃后残留的自动保存副本 + manifest。
    let auto_dir = dir.path().join("autosave");
    std::fs::create_dir_all(&auto_dir).expect("autosave dir");
    let backup = auto_dir.join("doc_1.yin");
    std::fs::copy(&produced, &backup).expect("复制备份");
    let manifest = serde_json::json!({
        "doc_id": 1,
        "file": backup.to_string_lossy(),
        "original": null,
        "name": "recovered.yin",
        "saved_at": 1,
    });
    std::fs::write(auto_dir.join("manifest.json"), manifest.to_string()).expect("写 manifest");

    scene::open_midi(backup.to_string_lossy().into_owned());
    wait_load_done();
    assert_eq!(
        scene::doc_state()[2],
        1,
        "恢复的零音符工程应显式待保存，不能显示干净"
    );
    assert_eq!(track_name(1), "before");
    assert!(backup.exists(), "恢复后应保留原备份");
    assert!(
        auto_dir.join("manifest.json").exists(),
        "恢复后 manifest 不能删除"
    );
    assert_eq!(scene::current_path(), "", "恢复不能把备份路径当来源");

    // 模拟另存取消：文档仍脏、备份保留、旧回调失效。
    let out = dir.path().join("resaved.yin");
    let out_str = out.to_string_lossy().into_owned();
    assert_eq!(scene::save_project_start(out_str.clone()), 1);
    wait_save_state(2);
    assert_eq!(scene::save_project_abort(), 1);
    assert_eq!(scene::mark_saved(), 0, "取消后的迟到回调应被拒绝");
    assert_eq!(scene::doc_state()[2], 1, "取消另存后仍待保存");
    assert!(backup.exists(), "取消另存后备份仍可恢复");

    // 正式保存成功后才清理恢复副本。
    assert_eq!(scene::save_project_start(out_str), 1);
    wait_save_state(2);
    assert_eq!(scene::mark_saved(), 1);
    assert_eq!(scene::doc_state()[2], 0, "正式保存成功后应为干净");
    assert!(!backup.exists(), "正式保存成功后清理备份");
    assert_eq!(yinhe_mobile_core::autosave::pending_json(), "{}");
}
