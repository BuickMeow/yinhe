use std::path::PathBuf;

use super::{AudioSettings, RECENT_FILES_LIMIT};

fn config_path() -> PathBuf {
    crate::paths::app_config_file()
}

/// 布局迁移：旧配置没有 `show_arrange`（视图改成独立开关之前保存的）时，
/// `show_mixer_panel = true` 只是旧 MIX 模式的默认值（ARRANGE 下不生效），
/// 不是用户显式打开的混音台；升级后两者都会生效，这里按「未打开」处理，
/// 保持升级前后的默认布局一致。
fn migrate_legacy_view_switches(json: &str, s: &mut AudioSettings) {
    if !json.contains("\"show_arrange\"") {
        s.layout.show_mixer_panel = false;
    }
}

/// 旧配置没有 `theme_mode`：从旧 `theme_config.lightness` 或 `theme_base.bg`
/// 的 WCAG 极性恢复当前明暗模式；新配置已有字段时返回 `None`，不覆盖用户选择。
fn legacy_theme_mode(raw: &serde_json::Value) -> Option<yinhe_theme::ThemeMode> {
    use yinhe_theme::ThemeMode;

    if raw.get("theme_mode").is_some() {
        return None;
    }
    if let Some(cfg) = raw.get("theme_config")
        && let Some(lightness) = cfg.get("lightness").and_then(serde_json::Value::as_f64)
    {
        return Some(ThemeMode::from_legacy_lightness(lightness as f32));
    }
    let bg = raw.get("theme_base")?.get("bg")?;
    let channel = |key: &str| {
        bg.get(key)
            .and_then(serde_json::Value::as_u64)
            .and_then(|v| u8::try_from(v).ok())
    };
    let color = yinhe_theme::base::Rgba::new(
        channel("r")?,
        channel("g")?,
        channel("b")?,
        channel("a").unwrap_or(255),
    );
    Some(ThemeMode::from_legacy_bg(color))
}

/// 当前 Unix 时间（秒）；时钟异常时返回 0。
fn now_unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl AudioSettings {
    pub fn load() -> Self {
        let path = config_path();
        if path.exists() {
            match std::fs::read_to_string(&path) {
                Ok(json) => match serde_json::from_str::<AudioSettings>(&json) {
                    Ok(mut s) => {
                        let legacy_mode = serde_json::from_str::<serde_json::Value>(&json)
                            .ok()
                            .and_then(|raw| legacy_theme_mode(&raw));
                        if !s.default_sf2_path.is_empty() && s.global_sf_config.entries.is_empty() {
                            s.global_sf_config = std::mem::take(&mut s.global_sf_config)
                                .with_fallback_path(&s.default_sf2_path);
                        }
                        s.ui_scale = s.ui_scale.clamp(0.75, 2.0);
                        s.font_scale = s.font_scale.clamp(0.75, 2.0);
                        if s.pinned_file_actions.len() < super::PINNED_FILE_ACTIONS_LEN {
                            s.pinned_file_actions
                                .resize(super::PINNED_FILE_ACTIONS_LEN, false);
                        }
                        if s.pinned_edit_actions.len() < super::PINNED_EDIT_ACTIONS_LEN {
                            s.pinned_edit_actions
                                .resize(super::PINNED_EDIT_ACTIONS_LEN, false);
                        }
                        if s.pinned_insert_actions.len() < super::PINNED_INSERT_ACTIONS_LEN {
                            s.pinned_insert_actions
                                .resize(super::PINNED_INSERT_ACTIONS_LEN, false);
                        }
                        if s.pinned_operation_actions.len() < super::PINNED_OPERATION_ACTIONS_LEN {
                            s.pinned_operation_actions
                                .resize(super::PINNED_OPERATION_ACTIONS_LEN, false);
                        }
                        let before_len = s.recent_files.len();
                        s.recent_files
                            .retain(|p| std::path::Path::new(p).is_absolute());
                        if s.recent_files.len() != before_len {
                            tracing::info!(
                                "清理 recent_files 残留相对路径 {} 条",
                                before_len - s.recent_files.len()
                            );
                        }
                        s.theme_base.danger = yinhe_theme::base::FIXED_DANGER;
                        s.theme_base.warning = yinhe_theme::base::FIXED_WARNING;
                        super::migrate_legacy_theme(&mut s, legacy_mode);
                        migrate_legacy_view_switches(&json, &mut s);
                        return s;
                    }
                    Err(e) => {
                        tracing::warn!("Failed to parse settings: {}", e);
                    }
                },
                Err(e) => {
                    tracing::warn!("Failed to read settings file: {}", e);
                }
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        let path = config_path();
        match serde_json::to_string_pretty(self) {
            Ok(json) => {
                // 原子写：设置文件损坏会回退默认值，丢掉最近文件/音色库/设备配置。
                if let Err(e) = yinhe_yin::write_file_atomic(&path, json.as_bytes()) {
                    tracing::error!("Failed to save settings: {}", e);
                }
            }
            Err(e) => {
                tracing::error!("Failed to serialize settings: {}", e);
            }
        }
    }

    pub fn push_recent_file(&mut self, path: &str) -> bool {
        let before = self.recent_files.clone();
        self.recent_files.retain(|p| p != path);
        self.recent_files.insert(0, path.to_string());
        self.recent_files.truncate(RECENT_FILES_LIMIT);
        self.recent_file_times
            .insert(path.to_string(), now_unix_secs());
        // 清理已被截断路径的时间记录，避免 map 无限增长。
        let keep: std::collections::HashSet<String> = self.recent_files.iter().cloned().collect();
        self.recent_file_times.retain(|p, _| keep.contains(p));
        self.recent_files != before
    }

    pub fn remove_recent_file(&mut self, path: &str) {
        self.recent_files.retain(|p| p != path);
        self.recent_file_times.remove(path);
    }

    pub fn available_devices(&self) -> &[String] {
        &self.ui_session.available_devices
    }

    pub fn available_sample_rates(&self) -> &[u32] {
        &self.ui_session.available_sample_rates
    }

    /// 刷新设备/采样率列表：**绝不修改用户设置**。此前当前采样率不在新设备
    /// 支持列表时会静默改成默认值，导致「只是刷新设备/拔插耳机」也触发引擎
    /// 全量重建。采样率是否被设备支持由 spawn 阶段处理或用户显式选择。
    pub fn refresh_devices(&mut self, devices: Vec<String>, rates: Vec<u32>) {
        self.ui_session.available_devices = devices;
        self.ui_session.available_sample_rates = rates;
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::{legacy_theme_mode, migrate_legacy_view_switches};

    #[test]
    fn recent_files_dedup_cap_and_remove() {
        let mut s = AudioSettings::default();
        for i in 0..12 {
            assert!(s.push_recent_file(&format!("/tmp/{i}.yin")));
        }
        assert_eq!(s.recent_files.len(), RECENT_FILES_LIMIT);
        assert_eq!(s.recent_files[0], "/tmp/11.yin");
        assert!(s.push_recent_file("/tmp/5.yin"));
        assert_eq!(s.recent_files[0], "/tmp/5.yin");
        assert_eq!(
            s.recent_files.iter().filter(|p| *p == "/tmp/5.yin").count(),
            1
        );
        assert!(!s.push_recent_file("/tmp/5.yin"));
        s.remove_recent_file("/tmp/5.yin");
        assert!(!s.recent_files.iter().any(|p| p == "/tmp/5.yin"));
    }

    /// 旧配置（没有 show_arrange 字段）的 show_mixer_panel 不算显式打开；
    /// 新配置（有该字段）原样保留。
    #[test]
    fn legacy_view_switch_migration() {
        let mut legacy = AudioSettings::default();
        legacy.layout.show_mixer_panel = true;
        let legacy_json = serde_json::to_string(&legacy)
            .unwrap()
            .replace("\"show_arrange\"", "\"show_arrange_removed\"");
        migrate_legacy_view_switches(&legacy_json, &mut legacy);
        assert!(
            !legacy.layout.show_mixer_panel,
            "旧配置的混音台不算显式打开"
        );

        let mut current = AudioSettings::default();
        current.layout.show_mixer_panel = true;
        let current_json = serde_json::to_string(&current).unwrap();
        migrate_legacy_view_switches(&current_json, &mut current);
        assert!(current.layout.show_mixer_panel, "新配置应原样保留");
    }

    #[test]
    fn refresh_devices_never_mutates_settings() {
        let mut s = AudioSettings {
            sample_rate: 48_000,
            ..AudioSettings::default()
        };
        // 新设备列表不支持当前采样率：也不得静默改写（零改动触发全量重建的根因）
        s.refresh_devices(vec!["dev".into()], vec![44_100]);
        assert_eq!(s.sample_rate, 48_000, "刷新设备不得静默改写采样率");
        assert_eq!(s.ui_session.available_sample_rates, vec![44_100]);
    }

    #[test]
    fn legacy_theme_mode_reads_old_config_or_base_and_skips_new_field() {
        use yinhe_theme::ThemeMode;

        let old_light = serde_json::json!({
            "theme_config": {
                "lightness": 0.925,
                "canvas_lightness": 0.925
            }
        });
        assert_eq!(legacy_theme_mode(&old_light), Some(ThemeMode::Light));

        let old_dark = serde_json::json!({
            "theme_config": { "lightness": 0.2, "canvas_lightness": 0.2 }
        });
        assert_eq!(legacy_theme_mode(&old_dark), Some(ThemeMode::Dark));

        let old_without_config = serde_json::json!({
            "theme_base": { "bg": { "r": 240, "g": 240, "b": 240, "a": 255 } }
        });
        assert_eq!(
            legacy_theme_mode(&old_without_config),
            Some(ThemeMode::Light)
        );

        let new_save = serde_json::json!({
            "theme_mode": "light",
            "theme_config": { "lightness": 0.2 }
        });
        assert_eq!(legacy_theme_mode(&new_save), None, "新配置不得被旧字段覆盖");
    }
}
