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
                        let before_sessions = s.song_sessions.len();
                        s.song_sessions.retain(|record| {
                            crate::song_session::validate_session_record(record).is_ok()
                        });
                        if s.song_sessions.len() != before_sessions {
                            tracing::info!(
                                "清理 song_sessions 无效记录 {} 条",
                                before_sessions - s.song_sessions.len()
                            );
                        }
                        let before_overrides = s.track_analysis_overrides.len();
                        if crate::track_analysis_overrides::purge_stale_override_sources(
                            &mut s.track_analysis_overrides,
                        ) {
                            tracing::info!(
                                "清理 track_analysis_overrides 失效记录（{} -> {}）",
                                before_overrides,
                                s.track_analysis_overrides.len()
                            );
                        }
                        s.theme_base.danger = yinhe_theme::base::FIXED_DANGER;
                        s.theme_base.warning = yinhe_theme::base::FIXED_WARNING;
                        super::migrate_legacy_theme(&mut s);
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

    /// 把曲目会话条目放入本地历史记录（按 session_id 去重，最近在前）。
    /// 只改应用本地设置，不写入任何 `.yin`。
    pub fn remember_song_session(
        &mut self,
        record: crate::song_session::SongSessionRecord,
    ) -> bool {
        self.song_sessions
            .retain(|s| s.session_id != record.session_id);
        self.song_sessions.insert(0, record);
        self.song_sessions
            .truncate(crate::song_session::SONG_SESSION_HISTORY_LIMIT);
        true
    }

    pub fn remove_song_session(&mut self, session_id: &str) {
        self.song_sessions.retain(|s| s.session_id != session_id);
    }

    pub fn song_session(
        &self,
        session_id: &str,
    ) -> Option<&crate::song_session::SongSessionRecord> {
        self.song_sessions
            .iter()
            .find(|s| s.session_id == session_id)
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
    use super::migrate_legacy_view_switches;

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

    /// 曲目会话历史：按 session_id 去重、最近在前、截断上限、可移除；
    /// 空来源/有效来源记录都能原样 JSON 序列化（不含工程文件格式）。
    #[test]
    fn song_sessions_history_dedup_cap_and_remove() {
        use crate::song_session::{
            SONG_SESSION_HISTORY_LIMIT, SongSessionRecord, SongTimelineSnapshot,
        };
        let mut s = AudioSettings::default();
        let mut first_id = String::new();
        for i in 0..(SONG_SESSION_HISTORY_LIMIT + 3) {
            let mut record =
                SongSessionRecord::new(format!("曲目 {i}"), SongTimelineSnapshot::default());
            record.session_id = format!("session-{i}");
            if i == 0 {
                first_id = record.session_id.clone();
            }
            assert!(s.remember_song_session(record));
        }
        assert_eq!(s.song_sessions.len(), SONG_SESSION_HISTORY_LIMIT);
        assert_eq!(s.song_sessions[0].session_id, "session-22");
        assert!(s.song_session(&first_id).is_none());
        // 重复 session_id 只更新并提到最前，不产生重复条目。
        let mut updated = SongSessionRecord::new("曲目 22 改名", SongTimelineSnapshot::default());
        updated.session_id = "session-22".into();
        assert!(s.remember_song_session(updated));
        assert_eq!(
            s.song_sessions
                .iter()
                .filter(|r| r.session_id == "session-22")
                .count(),
            1
        );
        assert_eq!(s.song_sessions[0].name, "曲目 22 改名");
        s.remove_song_session("session-22");
        assert!(s.song_session("session-22").is_none());
        let _ = serde_json::to_string(&s).expect("设置可序列化");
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
}
