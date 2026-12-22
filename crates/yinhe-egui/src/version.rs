//! 应用版本与构建标识。
//!
//! - Version：根 `Cargo.toml` 的 `[workspace.package] version`（语义版本，如 `0.1.0`）；
//! - Build：`git rev-list --count HEAD`（跨版本持续累加，不清零）；
//! - Commit：Git 短哈希；
//! - 用户可见名：`Yinhe <Version> Build <Build>`；
//! - 崩溃/反馈标识：`Yinhe <Version> Build <Build> (<Commit>)`。
//!
//! 三个字段由 `build.rs` 在编译期读取并注入，测试版/正式版只由发布渠道
//! （GitHub Pre-release 等）区分，不把 beta 字符串写入版本号或数字字段。

/// 语义版本号（取自根 Cargo.toml）。
pub(crate) fn version() -> &'static str {
    env!("YINHE_VERSION")
}

/// 构建序号（git 提交总数）。
pub(crate) fn build() -> &'static str {
    env!("YINHE_BUILD")
}

/// Git 短哈希。
pub(crate) fn commit() -> &'static str {
    env!("YINHE_COMMIT")
}

/// 用户可见完整版本名：`Yinhe 0.1.0 Build 3894`。
pub(crate) fn display_name() -> String {
    format!("Yinhe {} Build {}", version(), build())
}

/// 崩溃报告/问题反馈标识：`Yinhe 0.1.0 Build 3894 (4968eda6)`。
#[allow(dead_code)]
pub(crate) fn crash_report_version() -> String {
    format!("{} ({})", display_name(), commit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_metadata_matches_workspace_and_git() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(std::path::Path::parent)
            .expect("workspace root");
        let cargo = std::fs::read_to_string(root.join("Cargo.toml")).expect("root Cargo.toml");
        let expected_version = cargo
            .lines()
            .skip_while(|l| l.trim() != "[workspace.package]")
            .skip(1)
            .take_while(|l| !l.trim_start().starts_with('['))
            .find_map(|l| {
                let (k, v) = l.split_once('=')?;
                (k.trim() == "version").then(|| v.trim().trim_matches('"').to_string())
            })
            .expect("workspace version");
        assert_eq!(version(), expected_version);
        assert!(
            build().chars().all(|c| c.is_ascii_digit()) && !build().is_empty(),
            "Build 必须是十进制数字，实际 {:?}",
            build()
        );
        assert!(!commit().is_empty());
        if let Ok(out) = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["rev-list", "--count", "HEAD"])
            .output()
            && out.status.success()
        {
            assert_eq!(
                build(),
                String::from_utf8_lossy(&out.stdout).trim(),
                "Build 必须取 git rev-list --count HEAD"
            );
        }
        assert_eq!(
            display_name(),
            format!("Yinhe {} Build {}", version(), build())
        );
        assert_eq!(
            crash_report_version(),
            format!("Yinhe {} Build {} ({})", version(), build(), commit())
        );
    }
}
