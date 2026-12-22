//! 版本与构建标识：Version 取根 Cargo.toml，Build 取 git 提交总数，Commit 取短哈希。
//!
//! 与 `crates/yinhe-egui/build.rs` 使用同一来源，保证本地打包、CI 产物与界面显示一致。

use std::fs;
use std::path::Path;
use std::process::Command;

#[derive(Clone, Debug)]
pub(crate) struct VersionInfo {
    pub version: String,
    pub build: String,
    pub commit: String,
}

impl VersionInfo {
    /// 用户可见版本名：`Yinhe 0.1.0 Build 3894`。
    pub(crate) fn display_name(&self) -> String {
        format!("Yinhe {} Build {}", self.version, self.build)
    }

    /// 崩溃报告/反馈标识：`Yinhe 0.1.0 Build 3894 (4968eda6)`。
    pub(crate) fn crash_report_version(&self) -> String {
        format!("{} ({})", self.display_name(), self.commit)
    }

    /// 安装包统一前缀：`Yinhe-0.1.0-Build-3894`。
    pub(crate) fn package_stem(&self) -> String {
        format!("Yinhe-{}-Build-{}", self.version, self.build)
    }
}

pub(crate) fn version_info() -> VersionInfo {
    let root = crate::cmd::workspace_root();
    VersionInfo {
        version: workspace_version(&root).unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string()),
        build: git(&root, &["rev-list", "--count", "HEAD"])
            .filter(|s| s.chars().all(|c| c.is_ascii_digit()))
            .unwrap_or_else(|| "0".to_string()),
        commit: git(&root, &["rev-parse", "--short", "HEAD"])
            .unwrap_or_else(|| "unknown".to_string()),
    }
}

fn workspace_version(root: &Path) -> Option<String> {
    let text = fs::read_to_string(root.join("Cargo.toml")).ok()?;
    let mut in_workspace_package = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            in_workspace_package = line == "[workspace.package]";
            continue;
        }
        if !in_workspace_package {
            continue;
        }
        if let Some((key, value)) = line.split_once('=')
            && key.trim() == "version"
        {
            let version = value.trim().trim_matches('"').to_string();
            if !version.is_empty() {
                return Some(version);
            }
        }
    }
    None
}

fn git(root: &Path, args: &[&str]) -> Option<String> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_info_formats_expected_names() {
        let info = VersionInfo {
            version: "0.1.0".into(),
            build: "3894".into(),
            commit: "4968eda6".into(),
        };
        assert_eq!(info.display_name(), "Yinhe 0.1.0 Build 3894");
        assert_eq!(
            info.crash_report_version(),
            "Yinhe 0.1.0 Build 3894 (4968eda6)"
        );
        assert_eq!(info.package_stem(), "Yinhe-0.1.0-Build-3894");
    }

    #[test]
    fn live_metadata_uses_root_version_and_numeric_build() {
        let info = version_info();
        assert!(!info.version.is_empty());
        assert!(info.build.chars().all(|c| c.is_ascii_digit()));
        assert!(!info.commit.is_empty());
    }
}
