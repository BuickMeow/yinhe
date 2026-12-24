//! 移动端自动保存：定时把脏文档备份到 `<files>/autosave/doc_<id>.yin`。
//!
//! - 触发与快照在 UI 线程，只做 Arc 克隆 + 元数据同步；
//! - 序列化/压缩/写盘全部在后台线程；
//! - 手工保存成功、打开其它文件、恢复后都会清掉备份；
//! - 启动时若发现残留备份，Dart 侧会异步把它当工程打开（不阻塞启动）。

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

/// 自动保存间隔（秒）。
const INTERVAL_SECS: u64 = 300;

struct Session {
    last_run: Option<Instant>,
    in_flight: bool,
    rx: Option<Receiver<Result<u64, String>>>,
    /// 当前 manifest 备份在**本次会话**中明确归属的文档。
    ///
    /// 启动时磁盘上的待恢复备份不属于任何在线文档（None）；只有本次会话
    /// 自动保存完成，或恢复加载明确接管该备份后，才允许因“文档已干净/
    /// 已替换”自动清理。`doc_id` 跨进程会从 1 重新分配，不能仅凭 id 判归属。
    owned_doc_id: Option<u64>,
}

fn session() -> &'static Mutex<Session> {
    static S: OnceLock<Mutex<Session>> = OnceLock::new();
    S.get_or_init(|| {
        Mutex::new(Session {
            // 启动后先等一个完整间隔，避免刚打开工程就写盘。
            last_run: Some(Instant::now()),
            in_flight: false,
            rx: None,
            owned_doc_id: None,
        })
    })
}

fn dir() -> Option<PathBuf> {
    crate::scene::files_dir().map(|d| Path::new(&d).join("autosave"))
}

fn manifest_path() -> Option<PathBuf> {
    dir().map(|d| d.join("manifest.json"))
}

/// 是否为自动保存备份路径。
pub fn is_autosave_path(path: &str) -> bool {
    dir().is_some_and(|d| Path::new(path).starts_with(d))
}

/// 删除全部自动保存文件与 manifest。
pub fn clear() {
    if let Ok(mut s) = session().lock() {
        s.owned_doc_id = None;
    }
    let Some(dir) = dir() else {
        return;
    };
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_file() {
                let _ = std::fs::remove_file(p);
            }
        }
    }
    let _ = std::fs::remove_dir(&dir);
}

fn read_manifest() -> Option<Value> {
    let text = std::fs::read_to_string(manifest_path()?).ok()?;
    serde_json::from_str(&text).ok()
}

/// 启动时检查残留备份：返回 `{"path","name"}` 或 `"{}"`。
pub fn pending_json() -> String {
    let Some(m) = read_manifest() else {
        return "{}".into();
    };
    let Some(file) = m.get("file").and_then(Value::as_str) else {
        return "{}".into();
    };
    if !Path::new(file).exists() {
        return "{}".into();
    }
    json!({
        "path": file,
        "name": m.get("name").and_then(Value::as_str).unwrap_or(""),
        "saved_at": m.get("saved_at").and_then(Value::as_u64).unwrap_or(0),
    })
    .to_string()
}

/// 备份文件对应的原工程名（恢复时告诉 Dart）。
pub fn name_for_path(path: &str) -> Option<String> {
    let m = read_manifest()?;
    (m.get("file").and_then(Value::as_str) == Some(path))
        .then(|| m.get("name").and_then(Value::as_str).map(str::to_string))
        .flatten()
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 手工保存已确认且文档干净：确认备份归属当前文档后，自动保存空闲时立即
/// 清理；写盘中的结果完成后再按文档实际状态决定（见 [`poll_result`]）。
pub fn on_saved_clean(doc_id: u64) {
    let should_clear = {
        let Ok(s) = session().lock() else {
            return;
        };
        // 备份可能属于其他/上一条待恢复工程：没有明确归属当前文档时不能清。
        if s.owned_doc_id != Some(doc_id) {
            return;
        }
        !s.in_flight && s.rx.is_none()
    };
    if should_clear {
        clear();
    }
}

/// 恢复加载成功：本次会话正式接管磁盘上的待恢复备份，归当前文档所有；
/// 之后只有正式保存干净或用户明确放弃才能清理。
pub fn adopt_restored(doc_id: u64) {
    if let Ok(mut s) = session().lock() {
        s.owned_doc_id = Some(doc_id);
    }
}

/// Dart 每约 1 秒调用一次：回收结果并按间隔触发。
pub fn tick() {
    poll_result();
    cleanup_if_document_clean();
    trigger();
}

/// 自动保存空闲且备份归属明确、当前文档不再需要备份时，清理残留备份。
///
/// - 启动占位/空白文档（备份从未在本会话归属它，或备份属于上一条待恢复
///   工程）：绝不清理；
/// - 文档被后台任务借走（`document == None`）：不能当作干净文档清理；
/// - 归属当前文档且当前干净，或归属文档已被另一文档替换：可清理。
fn cleanup_if_document_clean() {
    let (idle, owned) = session()
        .lock()
        .map(|s| (!s.in_flight && s.rx.is_none(), s.owned_doc_id))
        .unwrap_or((false, None));
    if !idle {
        return;
    }
    let Some(owned_id) = owned else {
        return;
    };
    let should_clear = crate::scene::scene()
        .lock()
        .ok()
        .and_then(|s| {
            s.document.as_ref().map(|d| {
                if d.doc_id == owned_id {
                    !d.is_dirty()
                } else {
                    // 本次会话写入的旧备份属于已替换文档，当前工程不再需要它。
                    true
                }
            })
        })
        .unwrap_or(false);
    if should_clear && dir().is_some_and(|d| d.exists()) {
        clear();
    }
}

fn poll_result() {
    let msg = {
        let Ok(s) = session().lock() else {
            return;
        };
        let Some(rx) = s.rx.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(r) => Some(r),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("自动保存线程异常退出".into())),
        }
    };
    let Some(result) = msg else {
        return;
    };
    if let Ok(mut s) = session().lock() {
        s.rx = None;
        s.in_flight = false;
    }
    let finished_doc_id = match result {
        Ok(doc_id) => doc_id,
        Err(e) => {
            log::warn!("[autosave] 失败: {e}");
            return;
        }
    };
    if let Ok(mut s) = session().lock() {
        // 本次会话刚写出的 manifest 现在明确归属该文档。
        s.owned_doc_id = Some(finished_doc_id);
    }
    // 任务借走文档（槽位空）时不能判定干净，保留备份等后续 tick 再查。
    // 自动保存完成后才确认：同一文档仍脏则保留（保存期间有新修改）；
    // 已换文档或确实干净则删除过期备份。
    let clear_backup = match crate::scene::scene().lock() {
        Ok(s) => should_clear_backup(s.document.as_ref(), finished_doc_id),
        Err(_) => false,
    };
    if clear_backup {
        clear();
    }
}

/// 自动保存完成后的备份清理判定。
///
/// - 文档被后台任务借走（`None`）：无法判定，保留备份等后续 tick；
/// - 仍是同一文档且脏：保留（保存期间有新修改）；
/// - 同一文档已干净，或已换成另一文档：删除过期备份。
fn should_clear_backup(
    document: Option<&yinhe_editor_core::Document>,
    finished_doc_id: u64,
) -> bool {
    match document {
        Some(doc) => doc.doc_id != finished_doc_id || !doc.is_dirty(),
        None => false,
    }
}

fn trigger() {
    if !crate::audio::settings().auto_save_enabled {
        return;
    }
    {
        let Ok(s) = session().lock() else {
            return;
        };
        if s.in_flight
            || s.last_run
                .is_some_and(|t| t.elapsed() < Duration::from_secs(INTERVAL_SECS))
        {
            return;
        }
    }
    let snapshot = {
        let Ok(mut s) = crate::scene::scene().lock() else {
            return;
        };
        let Some(doc) = s.document.as_mut() else {
            return;
        };
        if !doc.is_dirty() {
            return;
        }
        // 与手工保存相同的持久化同步（只动元数据，不复制音符）。
        doc.sync_overrides_to_model();
        doc.data.sync_project_file();
        doc.data.sync_mapping_file();
        doc.sync_sf_overrides_to_project_file();
        Some((
            doc.doc_id,
            doc.file_path.clone(),
            doc.file_name.clone(),
            Arc::clone(&doc.data.model),
            doc.data.project_file.clone(),
            doc.data.mapping_file.clone(),
            doc.mixer.clone(),
        ))
    };
    let Some((doc_id, original, name, model, project_file, mapping_file, mixer)) = snapshot else {
        return;
    };
    let Some(dir) = dir() else {
        return;
    };
    let path = dir.join(format!("doc_{doc_id}.yin"));
    let tmp = dir.join(format!("doc_{doc_id}.yin.tmp"));

    {
        let Ok(mut s) = session().lock() else {
            return;
        };
        s.in_flight = true;
        s.last_run = Some(Instant::now());
    }
    let (tx, rx) = mpsc::channel();
    let spawn = std::thread::Builder::new()
        .name("yinhe-autosave".into())
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            let result = (|| -> Result<u64, String> {
                std::fs::create_dir_all(&dir).map_err(|e| format!("创建目录失败: {e}"))?;
                let path_str = tmp.to_string_lossy().to_string();
                yinhe_yin::save_yin_with_files_progress(
                    &model,
                    &path_str,
                    &project_file,
                    &mapping_file,
                    Some(&mixer),
                    |_| {},
                )
                .map_err(|e| e.to_string())?;
                std::fs::rename(&tmp, &path).map_err(|e| format!("重命名失败: {e}"))?;
                let manifest = json!({
                    "doc_id": doc_id,
                    "file": path.to_string_lossy(),
                    "original": original,
                    "name": name,
                    "saved_at": now_secs(),
                });
                let mp = manifest_path().ok_or("无私有目录")?;
                std::fs::write(&mp, manifest.to_string())
                    .map_err(|e| format!("写 manifest 失败: {e}"))?;
                Ok(doc_id)
            })();
            let _ = tx.send(result);
        });
    if spawn.is_err() {
        if let Ok(mut s) = session().lock() {
            s.in_flight = false;
        }
        return;
    }
    if let Ok(mut s) = session().lock() {
        s.rx = Some(rx);
    }
}

#[cfg(test)]
mod tests {
    use super::should_clear_backup;
    use yinhe_editor_core::Document;

    /// 自动保存完成时：文档被后台任务借走（None）不能误删备份；仍脏保留，
    /// 干净或已换文档才清理。
    #[test]
    fn autosave_cleanup_respects_borrowed_dirty_and_switched_documents() {
        let mut doc = Document::empty_new_project();
        let doc_id = doc.doc_id;
        assert!(
            !should_clear_backup(None, doc_id),
            "文档被后台任务借走时不能按干净处理删备份"
        );

        doc.mark_loaded();
        assert!(doc.is_dirty());
        assert!(
            !should_clear_backup(Some(&doc), doc_id),
            "保存期间仍有修改时应保留备份"
        );
        assert!(
            should_clear_backup(Some(&doc), doc_id.wrapping_add(1)),
            "自动保存属于已替换的旧文档时应清理过期备份"
        );

        doc.mark_saved();
        assert!(!doc.is_dirty());
        assert!(
            should_clear_backup(Some(&doc), doc_id),
            "同一文档保存干净后应清理备份"
        );
    }
}
