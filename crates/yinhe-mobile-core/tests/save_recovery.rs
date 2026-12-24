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

/// 发起保存并等到临时文件写好，返回绑定本次请求的 token。
fn start_save_ready(path: &str) -> u64 {
    assert_eq!(scene::save_project_start(path.to_string()), 1);
    wait_save_state(2);
    let token = scene::save_request_token();
    assert_ne!(token, 0, "临时文件就绪后应有待确认请求 token");
    token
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
    let token = start_save_ready(&out_str);
    // 临时文件写好但平台尚未确认：文档仍脏，路径未确认。
    assert_eq!(scene::doc_state()[2], 1, "平台确认前不能变干净");

    // 保存期间的新修改。
    assert_eq!(scene::set_track_name(1, "after".into()), 1);
    assert_eq!(
        scene::mark_saved_for(token),
        2,
        "快照确认成功，但当前文档仍有保存期间的新修改"
    );
    assert_eq!(
        scene::doc_state()[2],
        1,
        "保存期间的新编辑不能被旧快照标为已保存"
    );
    let loaded = yinhe_yin::load_yin(&out).expect("读回临时文件");
    assert_eq!(loaded.tracks[1].name, "before", "磁盘仍是发起保存时的快照");
    assert_eq!(track_name(1), "after", "内存保持新修改");

    // 重新保存最新版本，确认后应变干净。
    let token2 = start_save_ready(&out_str);
    assert_eq!(scene::mark_saved_for(token2), 1);
    assert_eq!(scene::doc_state()[2], 0, "保存最新版本后应为干净");
    let loaded = yinhe_yin::load_yin(&out).expect("读回临时文件");
    assert_eq!(loaded.tracks[1].name, "after");

    // 重复回调不能确认之后的新编辑。
    assert_eq!(scene::set_track_name(1, "third".into()), 1);
    assert_eq!(scene::doc_state()[2], 1);
    assert_eq!(scene::mark_saved_for(token2), 0, "重复回调应被拒绝");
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
    let token = start_save_ready(&out.to_string_lossy());
    assert_eq!(scene::new_project(), 1);
    assert_eq!(scene::set_track_name(1, "other".into()), 1);
    assert_eq!(scene::doc_state()[2], 1);
    assert_eq!(
        scene::mark_saved_for(token),
        0,
        "切文档后的迟到回调应被拒绝"
    );
    assert_eq!(scene::doc_state()[2], 1, "新文档不能被旧保存标干净");

    // 2) 撤销后同深度新分支：状态 id 不同，不能用旧 marker 标干净。
    assert_eq!(scene::new_project(), 1);
    assert_eq!(scene::set_track_name(1, "b".into()), 1);
    assert_eq!(scene::set_track_name(1, "c".into()), 1);
    let out2 = dir.path().join("b.yin");
    let token = start_save_ready(&out2.to_string_lossy());
    {
        let mut s = scene::scene().lock().expect("scene");
        let doc = s.document.as_mut().expect("文档");
        assert!(doc.undo(), "撤销最近的改名");
    }
    assert_eq!(scene::set_track_name(1, "branch".into()), 1);
    assert_eq!(
        scene::mark_saved_for(token),
        2,
        "同一文档的快照已确认，但当前分支仍脏"
    );
    assert_eq!(
        scene::doc_state()[2],
        1,
        "撤销后的新分支不能被旧保存标记为已保存"
    );
}

#[test]
fn stale_save_callback_cannot_confirm_or_cancel_newer_request() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = TempDir::new("stale-token");
    scene::set_files_dir(dir.path().to_string_lossy().into_owned());
    assert_eq!(scene::new_project(), 1);
    assert_eq!(scene::set_track_name(1, "v1".into()), 1);
    let out_a = dir.path().join("a.yin");
    let token_a = start_save_ready(&out_a.to_string_lossy());

    // 保存 A 尚未确认时继续编辑并保存 B（覆盖同一待确认槽）。
    assert_eq!(scene::set_track_name(1, "v2".into()), 1);
    let out_b = dir.path().join("b.yin");
    let token_b = start_save_ready(&out_b.to_string_lossy());
    assert_ne!(token_a, token_b);

    assert_eq!(
        scene::mark_saved_for(token_a),
        0,
        "A 的迟到成功回调不能确认 B"
    );
    assert_eq!(scene::doc_state()[2], 1, "B 尚未确认，文档必须仍脏");
    assert_eq!(
        scene::save_request_token(),
        token_b,
        "旧回调不得消费 B 的待确认请求"
    );
    assert_eq!(scene::mark_saved_for(token_b), 1, "B 自己的回调正常确认");
    assert_eq!(scene::doc_state()[2], 0);
    let loaded = yinhe_yin::load_yin(&out_b).expect("读回 B 临时文件");
    assert_eq!(loaded.tracks[1].name, "v2");

    // 旧请求的取消/失败也不能取消新请求。
    assert_eq!(scene::new_project(), 1);
    assert_eq!(scene::set_track_name(1, "c".into()), 1);
    let out_c = dir.path().join("c.yin");
    let token_c = start_save_ready(&out_c.to_string_lossy());
    assert_eq!(scene::set_track_name(1, "d".into()), 1);
    let out_d = dir.path().join("d.yin");
    let token_d = start_save_ready(&out_d.to_string_lossy());
    assert_eq!(
        scene::save_project_abort_for(token_c),
        0,
        "旧请求的取消不能清掉新请求"
    );
    assert_eq!(scene::save_request_token(), token_d);
    assert_eq!(scene::mark_saved_for(token_d), 1);
    assert_eq!(scene::doc_state()[2], 0);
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
    let token = start_save_ready(&produced.to_string_lossy());
    assert_eq!(scene::mark_saved_for(token), 1);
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
    let token = start_save_ready(&out_str);
    assert_eq!(scene::save_project_abort_for(token), 1);
    assert_eq!(scene::mark_saved_for(token), 0, "取消后的迟到回调应被拒绝");
    assert_eq!(scene::doc_state()[2], 1, "取消另存后仍待保存");
    assert!(backup.exists(), "取消另存后备份仍可恢复");

    // 正式保存成功后才清理恢复副本。
    let token = start_save_ready(&out_str);
    assert_eq!(scene::mark_saved_for(token), 1);
    assert_eq!(scene::doc_state()[2], 0, "正式保存成功后应为干净");
    assert!(!backup.exists(), "正式保存成功后清理备份");
    assert_eq!(yinhe_mobile_core::autosave::pending_json(), "{}");
}

/// P0-1 回归：启动占位文档即使干净且 doc_id 与旧文件碰撞，也不能删掉
/// 本次会话尚未接管的待恢复备份；恢复接管后正式保存才允许清理。
#[test]
fn startup_placeholder_cannot_delete_pending_autosave_backup() {
    use yinhe_mobile_core::autosave;
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = TempDir::new("placeholder");
    scene::set_files_dir(dir.path().to_string_lossy().into_owned());
    autosave::clear();

    // 制作一个有效的待恢复工程文件。
    assert_eq!(scene::new_project(), 1);
    assert_eq!(scene::set_track_name(1, "awaiting".into()), 1);
    let produced = dir.path().join("produced.yin");
    let token = start_save_ready(&produced.to_string_lossy());
    assert_eq!(scene::mark_saved_for(token), 1);

    let auto_dir = dir.path().join("autosave");
    std::fs::create_dir_all(&auto_dir).expect("autosave dir");
    let backup = auto_dir.join("doc_1.yin");
    std::fs::copy(&produced, &backup).expect("复制备份");

    // 模拟启动：清空场景后创建干净的空白占位文档（不经过用户放弃）。
    {
        let mut s = scene::scene().lock().expect("scene");
        s.document = None;
    }
    assert_eq!(scene::ensure_starter_document(), 1);
    let placeholder_id = {
        let s = scene::scene().lock().expect("scene");
        s.document.as_ref().expect("占位文档").doc_id
    };
    assert_eq!(scene::doc_state()[2], 0, "占位文档是干净的");
    // 故意让 manifest 的 doc_id 与占位文档相同（跨进程 id 碰撞场景）。
    let manifest = serde_json::json!({
        "doc_id": placeholder_id,
        "file": backup.to_string_lossy(),
        "original": null,
        "name": "awaiting.yin",
        "saved_at": 1,
    });
    std::fs::write(auto_dir.join("manifest.json"), manifest.to_string()).expect("写 manifest");

    // 多次 tick：占位文档干净，但备份尚未归属它，绝不能清理。
    for _ in 0..5 {
        autosave::tick();
    }
    assert!(backup.exists(), "启动占位文档不能删除待恢复备份");
    assert!(auto_dir.join("manifest.json").exists());
    assert_ne!(autosave::pending_json(), "{}");

    // 恢复加载明确接管备份后，恢复文档为脏，tick 仍保留备份。
    scene::open_midi(backup.to_string_lossy().into_owned());
    wait_load_done();
    assert_eq!(scene::doc_state()[2], 1);
    autosave::tick();
    assert!(backup.exists(), "恢复文档仍脏时保留备份");

    // 正式保存成功后，归属当前文档的备份才被清理。
    let final_out = dir.path().join("final.yin");
    let token = start_save_ready(&final_out.to_string_lossy());
    assert_eq!(scene::mark_saved_for(token), 1);
    assert_eq!(scene::doc_state()[2], 0);
    assert!(!backup.exists(), "正式保存成功后清理已接管备份");
    assert_eq!(autosave::pending_json(), "{}");
}

/// 收尾回归：另存为切换当前工程身份与最近列表，但旧路径仍指向旧工程内容。
#[test]
fn save_as_switches_identity_and_keeps_old_path_addressable() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = TempDir::new("save-as-identity");
    scene::set_files_dir(dir.path().to_string_lossy().into_owned());
    yinhe_mobile_core::autosave::clear();
    assert_eq!(scene::new_project(), 1);
    assert_eq!(scene::set_track_name(1, "A".into()), 1);

    // 第一次保存 A，建立其稳定私有身份与最近项。
    let out_a = dir.path().join("out_a.yin");
    let token = start_save_ready(&out_a.to_string_lossy());
    let path_a = dir.path().join("imports_a/A.yin");
    std::fs::create_dir_all(path_a.parent().expect("parent")).expect("mkdir a");
    std::fs::copy(&out_a, &path_a).expect("copy a");
    let path_a_str = path_a.to_string_lossy().into_owned();
    assert_eq!(
        scene::mark_saved_for_path(token, Some(path_a_str.clone())),
        1
    );
    assert_eq!(scene::current_path(), path_a_str);
    assert!(
        yinhe_mobile_core::scene::recent_json().contains(&path_a_str),
        "保存后应进入最近列表"
    );

    // 另存为 B：当前身份切到 B，最近列表保留 A 且新增 B。
    assert_eq!(scene::set_track_name(1, "B".into()), 1);
    let out_b = dir.path().join("out_b.yin");
    let token = start_save_ready(&out_b.to_string_lossy());
    let path_b = dir.path().join("imports_b/B.yin");
    std::fs::create_dir_all(path_b.parent().expect("parent")).expect("mkdir b");
    std::fs::copy(&out_b, &path_b).expect("copy b");
    let path_b_str = path_b.to_string_lossy().into_owned();
    assert_eq!(
        scene::mark_saved_for_path(token, Some(path_b_str.clone())),
        1
    );
    assert_eq!(scene::current_path(), path_b_str, "另存为后身份切到 B");
    let recent = yinhe_mobile_core::scene::recent_json();
    assert!(recent.contains(&path_a_str), "旧工程 A 最近项应保留");
    assert!(recent.contains(&path_b_str), "新工程 B 应进入最近列表");

    // 重新打开 A：身份回到 A 且内容仍是原 A，而不是 B。
    scene::open_midi(path_a_str.clone());
    wait_load_done();
    assert_eq!(scene::current_path(), path_a_str);
    assert_eq!(track_name(1), "A");
    assert_eq!(scene::doc_state()[2], 0, "打开既有工程应为已保存状态");

    // 修改并保存 A（平台把保存目标指回 A）：身份保持 A，B 文件不受影响。
    assert_eq!(scene::set_track_name(1, "A2".into()), 1);
    let out_a2 = dir.path().join("out_a2.yin");
    let token = start_save_ready(&out_a2.to_string_lossy());
    assert_eq!(
        scene::mark_saved_for_path(token, Some(path_a_str.clone())),
        1
    );
    assert_eq!(scene::current_path(), path_a_str);
    let loaded_a = yinhe_yin::load_yin(&path_a).expect("读回 A");
    assert_eq!(loaded_a.tracks[1].name, "A");
    let loaded_b = yinhe_yin::load_yin(&path_b).expect("读回 B");
    assert_eq!(loaded_b.tracks[1].name, "B", "保存 A 不得改写 B");
}
