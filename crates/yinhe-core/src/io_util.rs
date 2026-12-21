//! 共享 I/O 错误分类：优先依据真实 OS 错误，不做周期性磁盘探测。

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
}
