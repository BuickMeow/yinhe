// 构建期与打包期共用的最小 Git 元数据读取（仅标准库）。
//
// 由 `crates/yinhe-egui/build.rs` 与 `xtask/src/version.rs` 通过 `include!`
// 引入，避免两处各自维护一份 Git 命令与回退规则；Version 直接使用 Cargo 注入的
// `CARGO_PKG_VERSION`（两个包均 `version.workspace = true`），不再重复解析根清单。

use std::path::Path;
use std::process::Command;

/// 执行 `git -C root <args>`，成功时返回去除首尾空白的非空输出。
pub fn git_output(root: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// 把 `git rev-list --count HEAD` 的输出规范成十进制 Build；无 Git/异常回退 `0`。
pub fn normalize_build(raw: Option<&str>) -> String {
    raw.map(str::trim)
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
        .map(str::to_string)
        .unwrap_or_else(|| "0".to_string())
}

/// 把短哈希规范成非空 Commit；无 Git/异常回退 `unknown`。
pub fn normalize_commit(raw: Option<&str>) -> String {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "unknown".to_string())
}

/// 当前提交总数（Build）。
pub fn git_build(root: &Path) -> String {
    let raw = git_output(root, &["rev-list", "--count", "HEAD"]);
    normalize_build(raw.as_deref())
}

/// 当前短哈希（Commit）。
pub fn git_short_commit(root: &Path) -> String {
    let raw = git_output(root, &["rev-parse", "--short", "HEAD"]);
    normalize_commit(raw.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_and_commit_normalization_handles_missing_git() {
        assert_eq!(normalize_build(Some("3894\n")), "3894");
        assert_eq!(normalize_build(Some("12a")), "0");
        assert_eq!(normalize_build(Some("")), "0");
        assert_eq!(normalize_build(None), "0");
        assert_eq!(normalize_commit(Some("4968eda6\n")), "4968eda6");
        assert_eq!(normalize_commit(Some("   ")), "unknown");
        assert_eq!(normalize_commit(None), "unknown");
    }

    #[test]
    fn missing_git_directory_falls_back_without_panicking() {
        let dir = std::env::temp_dir().join(format!(
            "yinhe-version-shared-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(git_build(&dir), "0");
        assert_eq!(git_short_commit(&dir), "unknown");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
