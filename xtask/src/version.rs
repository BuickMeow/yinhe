//! 版本与构建标识：Version 取 Cargo 注入的 workspace 继承版本，
//! Build 取 git 提交总数，Commit 取短哈希。
//!
//! 与 `crates/yinhe-egui/build.rs` 共用 `version_shared.rs` 的 Git 读取与回退规则，
//! 保证本地打包、CI 产物与界面显示一致。

mod version_shared {
    include!("../../crates/yinhe-egui/version_shared.rs");
}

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
        version: env!("CARGO_PKG_VERSION").to_string(),
        build: version_shared::git_build(&root),
        commit: version_shared::git_short_commit(&root),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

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

    fn workspace_package_version_from_manifest(text: &str) -> Option<String> {
        let mut in_section = false;
        for raw in text.lines() {
            let line = raw.trim();
            if line.starts_with('[') {
                in_section = line == "[workspace.package]";
                continue;
            }
            if in_section
                && let Some((key, value)) = line.split_once('=')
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

    #[test]
    fn live_metadata_uses_root_version_and_numeric_build() {
        let info = version_info();
        let root = crate::cmd::workspace_root();
        let manifest = fs::read_to_string(root.join("Cargo.toml")).expect("root Cargo.toml");
        let expected =
            workspace_package_version_from_manifest(&manifest).expect("workspace version");
        assert_eq!(
            env!("CARGO_PKG_VERSION"),
            expected,
            "xtask 必须继承 workspace 版本"
        );
        assert_eq!(info.version, expected);
        assert!(info.build.chars().all(|c| c.is_ascii_digit()));
        assert!(!info.commit.is_empty());
    }

    #[test]
    fn shared_git_fallbacks_without_git_directory() {
        let dir = std::env::temp_dir().join(format!(
            "yinhe-xtask-version-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(version_shared::git_build(&dir), "0");
        assert_eq!(version_shared::git_short_commit(&dir), "unknown");
        assert_eq!(version_shared::normalize_build(Some("12a")), "0");
        let _ = fs::remove_dir_all(&dir);
    }
}
