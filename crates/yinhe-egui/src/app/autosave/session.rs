//! 每个桌面进程独占一个备份目录。锁随进程退出释放，崩溃后无需清理锁文件。
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub(super) struct Session {
    pub dir: PathBuf,
    pub slot: u32,
    _lock: Option<File>,
}

fn directory(root: &Path, slot: u32) -> PathBuf {
    if slot == 0 {
        root.to_owned()
    } else {
        root.join(format!("session-{slot}"))
    }
}

fn claim(root: &Path, slot: u32) -> io::Result<Option<Session>> {
    let dir = directory(root, slot);
    fs::create_dir_all(&dir)?;
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("session.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(Session {
            dir,
            slot,
            _lock: Some(file),
        })),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
}

fn acquire(root: &Path, restart: Option<u32>) -> io::Result<Session> {
    fs::create_dir_all(root)?;
    // GPU 重启时父进程在 spawn 后才退出。只等待明确标记自动恢复的目录，
    // 避免后续拖出标签继承环境变量后等待仍运行的窗口。
    if let Some(slot) = restart {
        let path = directory(root, slot).join("manifest.json");
        let start = std::time::Instant::now();
        while fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<super::Manifest>(&b).ok())
            .is_some_and(|m| m.auto_recover)
        {
            if let Some(session) = claim(root, slot)? {
                return Ok(session);
            }
            if start.elapsed() >= std::time::Duration::from_secs(5) {
                tracing::warn!("自动恢复等待旧进程退出超时，保留原备份");
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    // 优先拾取未被占用的崩溃残留，即使默认目录空闲也不能漏掉其他窗口。
    let mut slots = vec![0];
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_dir()
            && let Some(slot) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.strip_prefix("session-"))
                .and_then(|s| s.parse::<u32>().ok())
        {
            slots.push(slot);
        }
    }
    slots.sort_unstable();
    for slot in slots {
        if directory(root, slot).join("manifest.json").is_file()
            && let Some(session) = claim(root, slot)?
        {
            return Ok(session);
        }
    }
    for slot in 0..=u32::MAX {
        if let Some(session) = claim(root, slot)? {
            return Ok(session);
        }
    }
    Err(io::Error::other("无可用自动保存目录"))
}

pub(super) fn current() -> &'static Session {
    static SESSION: OnceLock<Session> = OnceLock::new();
    SESSION.get_or_init(|| {
        let root = yinhe_editor_core::paths::app_config_dir().join("autosave");
        let restart = std::env::var(super::RECOVER_ENV)
            .ok()
            .and_then(|s| s.parse().ok());
        acquire(&root, restart).unwrap_or_else(|e| {
            // 文件系统不支持锁时，仍隔离写入，绝不使用另一个实例的默认目录。
            let slot = std::process::id();
            let dir = root.join(format!("unlocked-{slot}-{}", super::now_secs()));
            tracing::error!("无法锁定自动保存目录，需手动恢复 {dir:?}: {e}");
            Session {
                dir,
                slot,
                _lock: None,
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_windows_keep_separate_backups_and_recover_orphans() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!(
            "yinhe-session-test-{}-{}",
            std::process::id(),
            super::super::now_secs()
        ));
        fs::create_dir(&root)?;
        {
            let first = acquire(&root, None)?;
            assert_eq!(first.dir, root);
            fs::write(first.dir.join("manifest.json"), b"first")?;
            let second = acquire(&root, None)?;
            assert_ne!(second.dir, first.dir);
            fs::write(second.dir.join("manifest.json"), b"second")?;
            fs::remove_file(first.dir.join("manifest.json"))?;
            drop(first);
            let third = acquire(&root, None)?;
            assert_eq!(third.dir, root);
            assert_eq!(fs::read(second.dir.join("manifest.json"))?, b"second");
            drop(third);
            let orphan = second.dir.clone();
            drop(second);
            assert_eq!(acquire(&root, None)?.dir, orphan);
            // 默认目录也有残留时，GPU 重启优先接回自己的目录。
            fs::write(root.join("manifest.json"), b"first")?;
            fs::write(orphan.join("manifest.json"), br#"{"auto_recover":true}"#)?;
            assert_eq!(acquire(&root, Some(1))?.dir, orphan);
        }
        fs::remove_dir_all(root)
    }
}
