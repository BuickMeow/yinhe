//! 共享 I/O：错误分类与同目录临时文件的安全替换。
//!
//! 错误分类优先依据真实 OS 错误，不做周期性磁盘探测。

use std::io;
use std::path::Path;

/// 是否为真实的“磁盘空间不足 / 配额用尽”写盘错误。
///
/// `ErrorKind::StorageFull` 在 Unix/Windows 上由标准库映射；再补 Windows
/// `ERROR_DISK_FULL` / `ERROR_HANDLE_DISK_FULL` 的原始码兜底。
pub fn is_storage_full_error(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::StorageFull {
        return true;
    }
    #[cfg(unix)]
    if err.raw_os_error() == Some(28) {
        return true;
    }
    #[cfg(windows)]
    if matches!(err.raw_os_error(), Some(112) | Some(39)) {
        return true;
    }
    false
}

/// 用已写完并关闭的临时文件替换目标文件。
///
/// Unix `rename` 与 Windows `std::fs::rename`（`MoveFileExW` +
/// `MOVEFILE_REPLACE_EXISTING`）都能原子替换已有文件；失败时直接返回错误，
/// 保留原目标文件，调用方只负责清理临时文件。绝不能在失败后先删除目标再重试，
/// 否则第二次替换失败会丢失原文件。
pub fn replace_file(tmp: &Path, target: &Path) -> io::Result<()> {
    replace_file_with(tmp, target, |t, d| std::fs::rename(t, d))
}

fn replace_file_with(
    tmp: &Path,
    target: &Path,
    rename: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    rename(tmp, target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_storage_full_kind_and_os_error() {
        let err = std::io::Error::new(std::io::ErrorKind::StorageFull, "full");
        assert!(is_storage_full_error(&err));
        assert!(!is_storage_full_error(&std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "no"
        )));
        #[cfg(unix)]
        assert!(is_storage_full_error(&std::io::Error::from_raw_os_error(
            28
        )));
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yinhe-io-util-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn replace_file_failure_preserves_existing_target() {
        let dir = temp_dir("replace-fail");
        let target = dir.join("song.mid");
        let tmp = dir.join(".song.mid.tmp");
        std::fs::write(&target, b"old").unwrap();
        std::fs::write(&tmp, b"new").unwrap();
        let err = replace_file_with(&tmp, &target, |_, _| {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "injected replace failure",
            ))
        })
        .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
        assert!(tmp.exists(), "临时文件由调用方清理，helper 不应误删");

        replace_file(&tmp, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert!(!tmp.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replace_file_replaces_existing_target() {
        let dir = temp_dir("replace-ok");
        let target = dir.join("song.mid");
        let tmp = dir.join(".song.mid.tmp");
        std::fs::write(&target, b"old").unwrap();
        std::fs::write(&tmp, b"new").unwrap();
        replace_file(&tmp, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert!(!tmp.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
