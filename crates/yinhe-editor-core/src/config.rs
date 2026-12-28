use serde::{Deserialize, Serialize};

/// A single SoundFont entry — one .sf2/.sfz file.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SfEntry {
    pub path: String,
    pub name: String,
    pub enabled: bool,
}

/// 工程内音色库覆盖：某**源通道**（`TrackData::global_channel`，0..256）
/// 单独配置的音色库列表。未在此列出的通道使用全局音色库（设置页配置）。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ProjectSfConfig {
    /// 源通道 → 该通道的 SF 条目。
    pub overrides: Vec<(u8, Vec<SfEntry>)>,
}

/// Name of the built-in GeneralUser GS SoundFont file.
pub const BUILTIN_SF_NAME: &str = "GeneralUser GS v1.472.sf2";

/// Try to locate the built-in SoundFont.
///
/// In release builds it should live next to the executable under `assets/`.
/// In development we fall back to `crates/yinhe-egui/../assets/` via
/// `CARGO_MANIFEST_DIR`.
pub fn builtin_soundfont_path() -> Option<std::path::PathBuf> {
    let candidates = [
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|p| p.join("assets").join(BUILTIN_SF_NAME))),
        std::env::current_exe().ok().and_then(|exe| {
            exe.parent()
                .map(|p| p.join("../assets").join(BUILTIN_SF_NAME))
        }),
        Some(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../assets")
                .join(BUILTIN_SF_NAME),
        ),
    ];

    candidates.into_iter().flatten().find(|path| path.exists())
}

/// 从音色库条目列表提取**已启用**路径，保持原有顺序（同 bank/preset 先加载者优先）。
pub fn enabled_soundfont_paths(entries: &[SfEntry]) -> Vec<String> {
    entries
        .iter()
        .filter(|e| e.enabled)
        .map(|e| e.path.clone())
        .collect()
}

/// 空列表/全部禁用时的内置回退（存在则返回一条路径）。
pub fn builtin_soundfont_paths() -> Vec<String> {
    builtin_soundfont_path()
        .map(|p| p.to_string_lossy().to_string())
        .into_iter()
        .collect()
}

/// 全局音色库（应用级默认）— 持久化到 `yinhe_settings.json`。
///
/// 语义：所有未在工程内单独配置的源通道都使用此列表。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GlobalSfConfig {
    /// 全局 SF 条目列表。
    #[serde(default)]
    pub entries: Vec<SfEntry>,
}

impl GlobalSfConfig {
    /// 默认配置：内置 GeneralUser GS。
    pub fn builtin_default() -> Self {
        let mut entries = Vec::new();
        if let Some(builtin) = builtin_soundfont_path() {
            entries.push(SfEntry {
                path: builtin.to_string_lossy().to_string(),
                name: "GeneralUser GS".into(),
                enabled: true,
            });
        }
        Self { entries }
    }

    /// 启用条目路径（按列表顺序）；不包含内置回退。
    pub fn enabled_paths(&self) -> Vec<String> {
        enabled_soundfont_paths(&self.entries)
    }

    /// 生效路径：启用条目按顺序；若为空则回退内置 GeneralUser GS（存在时）。
    pub fn resolved_paths(&self) -> Vec<String> {
        let paths = self.enabled_paths();
        if paths.is_empty() {
            builtin_soundfont_paths()
        } else {
            paths
        }
    }

    /// 旧格式迁移：把旧的单路径默认值搬进条目列表（列表为空时）。
    pub fn with_fallback_path(mut self, old_path: &str) -> Self {
        if !old_path.is_empty() && self.entries.is_empty() {
            let name = std::path::Path::new(old_path)
                .file_stem()
                .and_then(|n| n.to_str())
                .unwrap_or("SoundFont")
                .to_string();
            self.entries = vec![SfEntry {
                path: old_path.to_string(),
                name,
                enabled: true,
            }];
        }
        self
    }
}

impl Default for GlobalSfConfig {
    fn default() -> Self {
        Self::builtin_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soundfont_resolution_follows_enable_order_and_builtin_fallback() {
        let cfg = GlobalSfConfig {
            entries: vec![
                SfEntry {
                    path: "/a.sfz".into(),
                    name: "A".into(),
                    enabled: true,
                },
                SfEntry {
                    path: "/off.sf2".into(),
                    name: "Off".into(),
                    enabled: false,
                },
                SfEntry {
                    path: "/b.sf2".into(),
                    name: "B".into(),
                    enabled: true,
                },
            ],
        };
        assert_eq!(cfg.enabled_paths(), vec!["/a.sfz", "/b.sf2"]);
        assert_eq!(cfg.resolved_paths(), vec!["/a.sfz", "/b.sf2"]);

        let empty = GlobalSfConfig {
            entries: vec![SfEntry {
                path: "/off.sf2".into(),
                name: "Off".into(),
                enabled: false,
            }],
        };
        assert!(empty.enabled_paths().is_empty());
        assert_eq!(
            empty.resolved_paths(),
            builtin_soundfont_paths(),
            "全部禁用/空列表遵循与工程相同的内置回退规则"
        );
    }
}
