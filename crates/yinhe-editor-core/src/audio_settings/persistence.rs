use std::path::{Path, PathBuf};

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

/// 旧配置迁移：把分散的 `pinned_*` 数组/布尔字段合成统一 `TopBarLayout`。
/// 新配置已有 `top_bar` 时只做 normalize。
fn migrate_legacy_top_bar(json: &str, s: &mut AudioSettings) {
    use super::top_bar::{EDIT_PIN_IDS, FILE_PIN_IDS, INSERT_PIN_IDS, PLAY_PIN_IDS, TopBarLayout};
    let Ok(raw) = serde_json::from_str::<serde_json::Value>(json) else {
        s.top_bar.normalize();
        return;
    };
    if raw.get("top_bar").is_none() {
        let push_from_array = |items: &mut Vec<String>, key: &str, ids: &[&str]| {
            if let Some(arr) = raw.get(key).and_then(serde_json::Value::as_array) {
                for (i, v) in arr.iter().enumerate() {
                    if v.as_bool() == Some(true)
                        && let Some(id) = ids.get(i)
                        && !items.iter().any(|x| x == id)
                    {
                        items.push((*id).to_string());
                    }
                }
            }
        };
        let has_legacy = raw.get("pinned_file_actions").is_some()
            || raw.get("pinned_edit_actions").is_some()
            || raw.get("pinned_operation_actions").is_some()
            || raw.get("pinned_insert_actions").is_some()
            || raw.get("pinned_play_pause").is_some();
        if has_legacy {
            let mut items = Vec::new();
            push_from_array(&mut items, "pinned_file_actions", &FILE_PIN_IDS);
            push_from_array(&mut items, "pinned_edit_actions", &EDIT_PIN_IDS);
            push_from_array(&mut items, "pinned_operation_actions", &EDIT_PIN_IDS);
            push_from_array(&mut items, "pinned_insert_actions", &INSERT_PIN_IDS);
            let play_keys = [
                "pinned_play_pause",
                "pinned_stop",
                "pinned_record",
                "pinned_step_input",
                "pinned_tap_tempo",
                "pinned_automation_write",
                "pinned_loop",
                "pinned_loop_selection",
            ];
            for (id, key) in PLAY_PIN_IDS.iter().zip(play_keys) {
                if raw.get(key).and_then(serde_json::Value::as_bool) == Some(true)
                    && !items.iter().any(|x| x == id)
                {
                    items.push((*id).to_string());
                }
            }
            s.top_bar = TopBarLayout { items };
        }
    }
    s.top_bar.normalize();
}

impl AudioSettings {
    pub fn load() -> Self {
        Self::load_from(&config_path())
    }

    /// 从指定配置文件加载（测试用隔离配置与 `load` 共用完整迁移/回退链路）。
    pub(crate) fn load_from(path: &Path) -> Self {
        if path.exists() {
            match std::fs::read_to_string(path) {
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
                        migrate_legacy_top_bar(&json, &mut s);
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
        if let Err(e) = self.try_save() {
            tracing::error!("Failed to save settings: {}", e);
        }
    }

    /// 写盘并返回错误（自定义面板窗口完成提交失败时保留事务与用户可恢复状态）。
    pub fn try_save(&self) -> Result<(), String> {
        self.try_save_to(&config_path())
    }

    pub(crate) fn try_save_to(&self, path: &Path) -> Result<(), String> {
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize settings: {e}"))?;
        // 原子写：设置文件损坏会回退默认值，丢掉最近文件/音色库/设备配置。
        yinhe_yin::write_file_atomic(path, json.as_bytes())
            .map_err(|e| format!("Failed to save settings: {e}"))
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
    use super::{legacy_theme_mode, migrate_legacy_top_bar, migrate_legacy_view_switches};
    use crate::right_panel_layout::PanelKind;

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
    fn legacy_pin_arrays_migrate_to_unified_top_bar_layout() {
        let mut file = vec![false; 16];
        file[3] = true; // file.save
        let mut edit = vec![false; 25];
        edit[0] = true; // edit.undo
        let mut op = vec![false; 25];
        op[11] = true; // op.delete
        let mut insert = vec![false; 9];
        insert[1] = true; // insert.marker
        let raw = serde_json::json!({
            "pinned_file_actions": file,
            "pinned_edit_actions": edit,
            "pinned_operation_actions": op,
            "pinned_insert_actions": insert,
            "pinned_play_pause": true,
            "pinned_loop": true,
        });
        let mut s = AudioSettings::default();
        migrate_legacy_top_bar(&raw.to_string(), &mut s);
        assert!(s.top_bar.contains("file.save"));
        assert!(s.top_bar.contains("edit.undo"));
        assert!(s.top_bar.contains("op.delete"));
        assert!(s.top_bar.contains("insert.marker"));
        assert!(s.top_bar.contains("play.play_pause"));
        assert!(s.top_bar.contains("play.loop"));

        // 新配置已有 top_bar：不会被旧字段覆盖，只做 normalize。
        let raw_new = serde_json::json!({
            "top_bar": { "items": ["edit.redo", "bogus", "edit.redo"] },
            "pinned_file_actions": [true, true],
        });
        let mut fresh: AudioSettings = serde_json::from_value(raw_new.clone()).unwrap();
        migrate_legacy_top_bar(&raw_new.to_string(), &mut fresh);
        assert_eq!(fresh.top_bar.items, vec!["edit.redo"]);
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
    /// 隔离配置全链路：新建默认 GPU、缺字段默认 GPU、显式 true/false 保存重启
    /// 原样保持一致，不触碰真实用户配置。
    #[test]
    fn use_gpu_cull_isolated_config_new_old_save_restart_chain() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "yinhe-pr-cull-settings-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("temp config dir");
        let path = dir.join("yinhe_settings.json");

        // 新建（尚无配置文件）：默认 GPU。
        let fresh = AudioSettings::load_from(&path);
        assert!(fresh.use_gpu_cull, "新配置默认 GPU 裁剪");
        fresh.try_save_to(&path).unwrap();
        let reloaded = AudioSettings::load_from(&path);
        assert!(reloaded.use_gpu_cull, "新配置保存重启仍为 GPU");

        // 缺字段旧配置：默认 GPU，保存后补齐 true 且重启一致。
        let mut value =
            serde_json::to_value(AudioSettings::default()).expect("serialize default settings");
        value
            .as_object_mut()
            .expect("settings object")
            .remove("use_gpu_cull");
        std::fs::write(&path, serde_json::to_string_pretty(&value).expect("json"))
            .expect("write old config");
        let old_missing = AudioSettings::load_from(&path);
        assert!(old_missing.use_gpu_cull, "旧配置缺字段默认 GPU");
        old_missing.try_save_to(&path).unwrap();
        assert!(AudioSettings::load_from(&path).use_gpu_cull);

        // 显式 false 与显式 true 保存重启均原样保留。
        for explicit in [false, true] {
            let settings = AudioSettings {
                use_gpu_cull: explicit,
                ..Default::default()
            };
            settings.try_save_to(&path).unwrap();
            let back = AudioSettings::load_from(&path);
            assert_eq!(
                back.use_gpu_cull, explicit,
                "显式 {explicit} 保存重启不得被默认值覆盖"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn try_save_returns_error_and_keeps_original_file_when_target_unwritable() {
        let dir =
            std::env::temp_dir().join(format!("yinhe_settings_write_fail_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("yinhe_settings.json");
        let mut settings = AudioSettings::default();
        settings.try_save_to(&path).expect("初始保存成功");
        let original = std::fs::read_to_string(&path).expect("读取原配置");
        // 目标路径被替换成目录：原子写必然失败，原配置文件必须保持可读不受损。
        let blocked = dir.join("blocked.json");
        std::fs::create_dir_all(&blocked).expect("目录占位");
        settings
            .layout
            .edit_hud
            .groups
            .add_tab(PanelKind::Summary, 0);
        assert!(
            settings.try_save_to(&blocked).is_err(),
            "写盘失败必须返回 Err 供调用方保留事务"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
