//! 轨道分析人工类别更正的本地持久化。
//!
//! 覆盖按工程身份（已保存工程的规范路径 + 源文件指纹；未保存工程仅当前会话
//! 内存）与轨道 UUID 保存到应用本地设置，不写入 `.yin`。源文件指纹变化、
//! 轨道删除或记录失效时在调用方核对时清理并回退到分析建议。

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::track_analysis::TrackCategory;

/// 本地设置最多保留多少个工程的轨道分类覆盖记录（最近更新在前）。
pub const TRACK_ANALYSIS_OVERRIDE_PROJECT_LIMIT: usize = 64;

/// 未保存工程的会话内身份前缀；持久化设置中出现即清理。
const EPHEMERAL_PROJECT_PREFIX: &str = "session:";

/// 人工类别覆盖条目：跟随持久化轨道 UUID，不依赖会移位的轨号。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackAnalysisOverrideEntry {
    pub track_uuid: String,
    pub category: TrackCategory,
}

/// 工程源文件指纹（本地设置使用，不写回 `.yin`）。
///
/// 以修改时间（秒 + 纳秒）与文件字节数判断源是否被改动或替换；不读取文件内容、
/// 不扫描音符。`modified_unix_secs` 与 `size_bytes` 缺失时视为失效记录。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackAnalysisSourceStamp {
    #[serde(default)]
    pub modified_unix_secs: Option<u64>,
    #[serde(default)]
    pub modified_nanos: u32,
    #[serde(default)]
    pub size_bytes: Option<u64>,
}

impl TrackAnalysisSourceStamp {
    /// 读取磁盘文件元数据生成指纹；文件不存在/非普通文件或时间不可用时返回 `None`。
    pub fn read(path: &str) -> Option<Self> {
        let meta = std::fs::metadata(Path::new(path)).ok()?;
        if !meta.is_file() {
            return None;
        }
        let (modified_unix_secs, modified_nanos) = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| (Some(d.as_secs()), d.subsec_nanos()))
            .unwrap_or((None, 0));
        let stamp = Self {
            modified_unix_secs,
            modified_nanos,
            size_bytes: Some(meta.len()),
        };
        stamp.is_complete().then_some(stamp)
    }

    pub fn is_complete(&self) -> bool {
        self.modified_unix_secs.is_some() && self.size_bytes.is_some()
    }
}

/// 工程身份：已保存工程使用规范路径 + 源指纹；未保存工程仅会话内 `doc_id` 键。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackAnalysisProjectIdentity {
    pub key: String,
    pub source: Option<TrackAnalysisSourceStamp>,
    pub persistent: bool,
}

impl TrackAnalysisProjectIdentity {
    /// 按工程身份生成覆盖存储键。未保存工程不进入本地设置（`persistent == false`）。
    pub fn for_document(doc_id: u64, file_path: Option<&str>) -> Self {
        match file_path.filter(|p| !p.trim().is_empty()) {
            Some(path) => {
                let key = canonical_project_path(path);
                let source = TrackAnalysisSourceStamp::read(&key);
                Self {
                    key,
                    source,
                    persistent: true,
                }
            }
            None => Self {
                key: format!("{EPHEMERAL_PROJECT_PREFIX}{doc_id}"),
                source: None,
                persistent: false,
            },
        }
    }
}

/// 规范化工程路径：优先 `canonicalize`；文件已缺失时仍规范化父目录再拼回文件名，
/// 保证删除源文件后身份键与存在时一致，从而能定位并清理失效覆盖。
pub fn canonical_project_path(path: &str) -> String {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical.to_string_lossy().into_owned();
    }
    let path = Path::new(path);
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && let Ok(canonical_parent) = std::fs::canonicalize(parent)
    {
        return canonical_parent.join(name).to_string_lossy().into_owned();
    }
    path.to_string_lossy().into_owned()
}

/// 单个工程在本地设置里的覆盖记录。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackAnalysisOverrideRecord {
    pub project_key: String,
    /// 记录所属源文件指纹；缺省或与当前源不一致时整条记录失效清理。
    #[serde(default)]
    pub source: Option<TrackAnalysisSourceStamp>,
    #[serde(default)]
    pub overrides: Vec<TrackAnalysisOverrideEntry>,
}

/// 宽松解析 `AudioSettings::track_analysis_overrides`：单条记录/单项类别损坏
/// 只丢弃损坏部分，不让整份设置反序列化失败丢失其他配置。
pub fn deserialize_override_records<'de, D>(
    deserializer: D,
) -> Result<Vec<TrackAnalysisOverrideRecord>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = match serde_json::Value::deserialize(deserializer) {
        Ok(value) => value,
        Err(_) => return Ok(Vec::new()),
    };
    let Some(items) = value.as_array() else {
        return Ok(Vec::new());
    };
    let mut records = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(project_key) = obj.get("project_key").and_then(|v| v.as_str()) else {
            continue;
        };
        let source = obj
            .get("source")
            .and_then(|v| serde_json::from_value::<TrackAnalysisSourceStamp>(v.clone()).ok());
        let Some(raw_overrides) = obj.get("overrides").and_then(|v| v.as_array()) else {
            continue;
        };
        let overrides: Vec<TrackAnalysisOverrideEntry> = raw_overrides
            .iter()
            .filter_map(|entry| {
                serde_json::from_value::<TrackAnalysisOverrideEntry>(entry.clone()).ok()
            })
            .collect();
        if overrides.is_empty() {
            continue;
        }
        records.push(TrackAnalysisOverrideRecord {
            project_key: project_key.to_string(),
            source,
            overrides,
        });
    }
    sanitize_persisted_override_records(&mut records);
    Ok(records)
}

fn normalize_entries(entries: &mut Vec<TrackAnalysisOverrideEntry>) -> bool {
    let original = entries.clone();
    let mut normalized = Vec::with_capacity(entries.len());
    for entry in std::mem::take(entries) {
        if entry.track_uuid.trim().is_empty() {
            continue;
        }
        if let Some(pos) = normalized
            .iter()
            .position(|existing: &TrackAnalysisOverrideEntry| {
                existing.track_uuid == entry.track_uuid
            })
        {
            normalized.remove(pos);
        }
        normalized.push(entry);
    }
    *entries = normalized;
    *entries != original
}

/// 清理本地设置里的覆盖记录：空键、会话内身份、缺指纹、空覆盖、重复工程键。
/// 返回是否有改动（调用方据此决定是否保存设置）。
pub fn sanitize_persisted_override_records(records: &mut Vec<TrackAnalysisOverrideRecord>) -> bool {
    let original = records.clone();
    let mut cleaned = Vec::with_capacity(records.len());
    let mut seen_projects = HashSet::new();
    for mut record in std::mem::take(records) {
        let key = record.project_key.trim();
        if key.is_empty() || key.starts_with(EPHEMERAL_PROJECT_PREFIX) {
            continue;
        }
        if !record.source.is_some_and(|stamp| stamp.is_complete()) {
            continue;
        }
        let key = key.to_string();
        if !seen_projects.insert(key.clone()) {
            continue;
        }
        record.project_key = key;
        normalize_entries(&mut record.overrides);
        if record.overrides.is_empty() {
            continue;
        }
        cleaned.push(record);
    }
    cleaned.truncate(TRACK_ANALYSIS_OVERRIDE_PROJECT_LIMIT);
    *records = cleaned;
    *records != original
}

/// 启动加载本地设置时清理源文件已改动、缺失或指纹无效的工程记录。
/// 只读文件元数据（不读 `.yin` 内容），返回是否有改动。
pub fn purge_stale_override_sources(records: &mut Vec<TrackAnalysisOverrideRecord>) -> bool {
    let original = records.clone();
    records.retain(|record| {
        record.source.is_some_and(|stamp| stamp.is_complete())
            && TrackAnalysisSourceStamp::read(&record.project_key) == record.source
    });
    sanitize_persisted_override_records(records);
    *records != original
}

fn find_record_index(records: &[TrackAnalysisOverrideRecord], key: &str) -> Option<usize> {
    records.iter().position(|record| record.project_key == key)
}

/// 核对未持久化（未保存工程）内存覆盖条目：去重、删除空 UUID/不存在轨道，
/// 返回与 `track_uuids` 对齐的显示覆盖与是否清理过。
pub fn reconcile_override_entries(
    entries: &mut Vec<TrackAnalysisOverrideEntry>,
    track_uuids: &[String],
) -> (Vec<Option<TrackCategory>>, bool) {
    let mut changed = normalize_entries(entries);
    let mut uuid_to_row: HashMap<&str, usize> = HashMap::new();
    for (row, uuid) in track_uuids.iter().enumerate() {
        if !uuid.trim().is_empty() {
            uuid_to_row.entry(uuid.as_str()).or_insert(row);
        }
    }
    let before = entries.clone();
    entries.retain(|entry| uuid_to_row.contains_key(entry.track_uuid.as_str()));
    if *entries != before {
        changed = true;
    }
    let mut overrides = vec![None; track_uuids.len()];
    for entry in entries.iter() {
        if let Some(&row) = uuid_to_row.get(entry.track_uuid.as_str()) {
            overrides[row] = Some(entry.category);
        }
    }
    (overrides, changed)
}

/// 写入或清除单轨覆盖（`category == None` 回退到分析建议）；保留条目顺序。
pub fn set_override_entry(
    entries: &mut Vec<TrackAnalysisOverrideEntry>,
    track_uuid: &str,
    category: Option<TrackCategory>,
) -> bool {
    if track_uuid.trim().is_empty() {
        return false;
    }
    let before = entries.clone();
    entries.retain(|entry| entry.track_uuid != track_uuid);
    if let Some(category) = category {
        entries.push(TrackAnalysisOverrideEntry {
            track_uuid: track_uuid.to_string(),
            category,
        });
    }
    *entries != before
}

/// 打开分析结果时按工程身份恢复覆盖：
/// - 源指纹不一致/记录失效：删除该工程记录并返回全部 `None`（回退建议）；
/// - 轨道 UUID 不存在：删除对应覆盖；重复条目保留最后一项；
/// - 返回与 `track_uuids` 对齐的覆盖和是否改动了本地记录。
pub fn reconcile_project_overrides(
    records: &mut Vec<TrackAnalysisOverrideRecord>,
    identity: &TrackAnalysisProjectIdentity,
    track_uuids: &[String],
) -> (Vec<Option<TrackCategory>>, bool) {
    let mut changed = sanitize_persisted_override_records(records);
    let mut overrides = vec![None; track_uuids.len()];
    if !identity.persistent {
        return (overrides, changed);
    }
    let Some(idx) = find_record_index(records, &identity.key) else {
        return (overrides, changed);
    };
    if !identity.source.is_some_and(|stamp| stamp.is_complete())
        || records[idx].source != identity.source
    {
        records.remove(idx);
        return (overrides, true);
    }
    let mut entries = std::mem::take(&mut records[idx].overrides);
    let (restored, entries_changed) = reconcile_override_entries(&mut entries, track_uuids);
    overrides = restored;
    if entries_changed {
        changed = true;
    }
    if entries.is_empty() {
        records.remove(idx);
        changed = true;
    } else {
        records[idx].overrides = entries;
    }
    (overrides, changed)
}

/// 保存单轨人工更正到本地记录；`category == None` 表示清除该轨覆盖并回退建议。
/// 返回本地设置是否发生变化。失败（非持久工程/空轨道 UUID/无有效源指纹）不写入。
pub fn set_project_override(
    records: &mut Vec<TrackAnalysisOverrideRecord>,
    identity: &TrackAnalysisProjectIdentity,
    track_uuid: &str,
    category: Option<TrackCategory>,
) -> bool {
    if !identity.persistent || track_uuid.trim().is_empty() {
        return false;
    }
    let mut changed = sanitize_persisted_override_records(records);
    let Some(source) = identity.source.filter(|stamp| stamp.is_complete()) else {
        return changed;
    };
    let mut idx = find_record_index(records, &identity.key);
    if let Some(existing_idx) = idx
        && records[existing_idx].source != Some(source)
    {
        records.remove(existing_idx);
        changed = true;
        idx = None;
    }
    if category.is_none() {
        if let Some(existing_idx) = idx {
            let entries = &mut records[existing_idx].overrides;
            if set_override_entry(entries, track_uuid, None) {
                changed = true;
            }
            if entries.is_empty() {
                records.remove(existing_idx);
                changed = true;
            }
        }
        return changed;
    }
    let existing_idx = match idx {
        Some(existing_idx) => existing_idx,
        None => {
            records.insert(
                0,
                TrackAnalysisOverrideRecord {
                    project_key: identity.key.clone(),
                    source: Some(source),
                    overrides: Vec::new(),
                },
            );
            changed = true;
            0
        }
    };
    let entries = &mut records[existing_idx].overrides;
    let entry_changed = set_override_entry(entries, track_uuid, category);
    if entry_changed {
        changed = true;
    }
    if entry_changed && existing_idx > 0 {
        let record = records.remove(existing_idx);
        records.insert(0, record);
    }
    if records.len() > TRACK_ANALYSIS_OVERRIDE_PROJECT_LIMIT {
        records.truncate(TRACK_ANALYSIS_OVERRIDE_PROJECT_LIMIT);
        changed = true;
    }
    changed
}

/// 应用成功保存工程后更新该工程覆盖的源指纹（`Save As` 时迁移到新路径），
/// 避免应用自己的保存被误判为外部源变更。返回本地设置是否变化。
pub fn restamp_project_overrides_after_save(
    records: &mut Vec<TrackAnalysisOverrideRecord>,
    old_path: Option<&str>,
    new_path: &str,
) -> bool {
    let original = records.clone();
    sanitize_persisted_override_records(records);
    let new_key = canonical_project_path(new_path);
    let Some(new_source) = TrackAnalysisSourceStamp::read(&new_key) else {
        return *records != original;
    };
    let old_key = old_path
        .filter(|path| !path.trim().is_empty())
        .map(canonical_project_path);
    let old_record = old_key
        .as_deref()
        .and_then(|key| find_record_index(records, key))
        .map(|idx| records.remove(idx));
    let mut record = if let Some(record) = old_record {
        record
    } else if let Some(idx) = find_record_index(records, &new_key) {
        records.remove(idx)
    } else {
        return *records != original;
    };
    // 新旧路径都存在记录（Save As 到已有记录路径）：以迁移中的当前工程记录为准。
    if let Some(idx) = find_record_index(records, &new_key) {
        records.remove(idx);
    }
    record.project_key = new_key;
    record.source = Some(new_source);
    records.insert(0, record);
    records.truncate(TRACK_ANALYSIS_OVERRIDE_PROJECT_LIMIT);
    *records != original
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp_dir(name: &str) -> std::path::PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "yinhe-track-analysis-{name}-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn prose_file(dir: &Path, name: &str, content: &str) -> String {
        let path = dir.join(name);
        std::fs::write(&path, content).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn track_uuids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn override_restores_after_reopen_and_tracks_uuid_survive_delete() {
        let dir = unique_temp_dir("restore");
        let path = prose_file(&dir, "song.yin", "fake-yin-bytes-v1");
        let before = std::fs::read(&path).unwrap();
        let before_stamp = TrackAnalysisSourceStamp::read(&path).unwrap();
        let identity = TrackAnalysisProjectIdentity::for_document(7, Some(&path));
        assert!(identity.persistent);
        assert_eq!(identity.source, Some(before_stamp));

        let uuids = track_uuids(&["track-a", "track-b", "track-c"]);
        let mut records = Vec::new();
        let (restored, changed) = reconcile_project_overrides(&mut records, &identity, &uuids);
        assert_eq!(restored, vec![None, None, None]);
        assert!(!changed);

        assert!(set_project_override(
            &mut records,
            &identity,
            "track-b",
            Some(TrackCategory::HeavyFx)
        ));
        // 再次设置同一类别不重复写入/不产生变化。
        assert!(!set_project_override(
            &mut records,
            &identity,
            "track-b",
            Some(TrackCategory::HeavyFx)
        ));
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].project_key, identity.key);
        assert_eq!(records[0].overrides.len(), 1);
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "覆盖保存不得修改 .yin"
        );
        assert_eq!(
            TrackAnalysisSourceStamp::read(&path),
            Some(before_stamp),
            "覆盖保存不得改变源文件元数据"
        );

        // 重开结果窗口：按同一工程身份与 UUID 恢复人工更正。
        let (restored, changed) = reconcile_project_overrides(&mut records, &identity, &uuids);
        assert_eq!(restored, vec![None, Some(TrackCategory::HeavyFx), None]);
        assert!(!changed);
        assert_eq!(records.len(), 1);

        // 删除 track-b 后重新分析：对应 UUID 缺失，覆盖被清理并回退建议。
        let (restored, changed) = reconcile_project_overrides(
            &mut records,
            &identity,
            &track_uuids(&["track-a", "track-c"]),
        );
        assert_eq!(restored, vec![None, None]);
        assert!(changed);
        assert!(records.is_empty(), "删轨后工程记录应被清理");
    }

    #[test]
    fn source_change_or_missing_source_clears_overrides_and_falls_back() {
        let dir = unique_temp_dir("source-change");
        let path = prose_file(&dir, "song.yin", "version-one");
        let identity = TrackAnalysisProjectIdentity::for_document(1, Some(&path));
        let uuids = track_uuids(&["u1"]);
        let mut records = Vec::new();
        assert!(set_project_override(
            &mut records,
            &identity,
            "u1",
            Some(TrackCategory::NoteArt)
        ));
        let (restored, _) = reconcile_project_overrides(&mut records, &identity, &uuids);
        assert_eq!(restored, vec![Some(TrackCategory::NoteArt)]);

        // 外部改写源文件（大小变化）：旧指纹失效，覆盖清理并回退默认建议。
        std::fs::write(&path, "version-two-longer").unwrap();
        let changed_identity = TrackAnalysisProjectIdentity::for_document(1, Some(&path));
        assert_ne!(identity.source, changed_identity.source);
        let (restored, changed) =
            reconcile_project_overrides(&mut records, &changed_identity, &uuids);
        assert_eq!(restored, vec![None], "源变更后应回退到分析建议");
        assert!(changed);
        assert!(records.is_empty());

        // 记下新覆盖后源文件被删：无有效源指纹也应清理回退。
        assert!(set_project_override(
            &mut records,
            &changed_identity,
            "u1",
            Some(TrackCategory::Mixed)
        ));
        std::fs::remove_file(&path).unwrap();
        let missing_identity = TrackAnalysisProjectIdentity::for_document(1, Some(&path));
        assert!(missing_identity.persistent);
        assert!(missing_identity.source.is_none());
        let (restored, changed) =
            reconcile_project_overrides(&mut records, &missing_identity, &uuids);
        assert_eq!(restored, vec![None]);
        assert!(changed);
        assert!(records.is_empty());
    }

    #[test]
    fn invalid_and_duplicate_records_are_cleaned_without_breaking_settings_json() {
        let valid_key = "/tmp/valid.yin";
        let json = format!(
            r#"{{
                "track_analysis_overrides": [
                    {{
                        "project_key": "{valid_key}",
                        "source": {{"modified_unix_secs": 100, "modified_nanos": 5, "size_bytes": 42}},
                        "overrides": [
                            {{"track_uuid": "u1", "category": "heavy_fx"}},
                            {{"track_uuid": "u1", "category": "music"}},
                            {{"track_uuid": "u2", "category": "not_a_category"}},
                            {{"track_uuid": "", "category": "music"}}
                        ]
                    }},
                    {{
                        "project_key": "",
                        "source": {{"modified_unix_secs": 1, "size_bytes": 2}},
                        "overrides": [{{"track_uuid": "u3", "category": "music"}}]
                    }},
                    {{
                        "project_key": "/tmp/missing-stamp.yin",
                        "source": {{"modified_nanos": 0}},
                        "overrides": [{{"track_uuid": "u4", "category": "music"}}]
                    }},
                    {{
                        "project_key": "{valid_key}",
                        "source": {{"modified_unix_secs": 100, "modified_nanos": 5, "size_bytes": 42}},
                        "overrides": [{{"track_uuid": "u5", "category": "mixed"}}]
                    }}
                ],
                "sample_rate": 44100
            }}"#
        );
        let settings: crate::audio_settings::AudioSettings =
            serde_json::from_str(&json).expect("无效覆盖项不能拖垮整份设置");
        assert_eq!(settings.sample_rate, 44_100, "其他设置仍应正常加载");
        assert_eq!(settings.track_analysis_overrides.len(), 1);
        let record = &settings.track_analysis_overrides[0];
        assert_eq!(record.project_key, valid_key);
        assert_eq!(
            record.overrides,
            vec![TrackAnalysisOverrideEntry {
                track_uuid: "u1".to_string(),
                category: TrackCategory::Music,
            }],
            "重复 UUID 取最后合法项；未知类别/空 UUID 被丢弃"
        );

        // 字段完全不是数组也不应使整份设置解析失败。
        let bad_field: crate::audio_settings::AudioSettings = serde_json::from_str(
            r#"{"track_analysis_overrides": "corrupt", "sample_rate": 44100}"#,
        )
        .expect("损坏字段应回退空表");
        assert!(bad_field.track_analysis_overrides.is_empty());
        assert_eq!(bad_field.sample_rate, 44_100);
    }

    #[test]
    fn reconcile_removes_only_deleted_track_entries_and_dedups() {
        let mut entries = vec![
            TrackAnalysisOverrideEntry {
                track_uuid: "a".into(),
                category: TrackCategory::Music,
            },
            TrackAnalysisOverrideEntry {
                track_uuid: "b".into(),
                category: TrackCategory::Mixed,
            },
            TrackAnalysisOverrideEntry {
                track_uuid: "a".into(),
                category: TrackCategory::NoteArt,
            },
            TrackAnalysisOverrideEntry {
                track_uuid: "".into(),
                category: TrackCategory::Unknown,
            },
        ];
        let (overrides, changed) =
            reconcile_override_entries(&mut entries, &track_uuids(&["a", "c"]));
        assert!(changed);
        assert_eq!(overrides, vec![Some(TrackCategory::NoteArt), None]);
        assert_eq!(
            entries,
            vec![TrackAnalysisOverrideEntry {
                track_uuid: "a".into(),
                category: TrackCategory::NoteArt,
            }],
            "删轨与空 UUID 清理，重复项保留最后类别"
        );
    }

    #[test]
    fn save_restamp_preserves_source_and_save_as_migrates_identity() {
        let dir = unique_temp_dir("restamp");
        let old_path = prose_file(&dir, "old.yin", "old-v1");
        let identity = TrackAnalysisProjectIdentity::for_document(1, Some(&old_path));
        let mut records = Vec::new();
        assert!(set_project_override(
            &mut records,
            &identity,
            "u1",
            Some(TrackCategory::HeavyFx)
        ));
        // 应用内保存改写源文件元数据：通过保存成功钩子刷新指纹后仍能恢复覆盖。
        std::fs::write(&old_path, "old-v2-saved-by-app-longer").unwrap();
        assert!(restamp_project_overrides_after_save(
            &mut records,
            Some(&old_path),
            &old_path
        ));
        let saved_identity = TrackAnalysisProjectIdentity::for_document(1, Some(&old_path));
        let (restored, changed) =
            reconcile_project_overrides(&mut records, &saved_identity, &track_uuids(&["u1"]));
        assert_eq!(restored, vec![Some(TrackCategory::HeavyFx)]);
        assert!(!changed);

        // 另存为新路径：记录迁到新路径并绑定新指纹，旧路径不再命中。
        let new_path = prose_file(&dir, "new.yin", "new-save-bytes");
        assert!(restamp_project_overrides_after_save(
            &mut records,
            Some(&old_path),
            &new_path
        ));
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].project_key, canonical_project_path(&new_path));
        let new_identity = TrackAnalysisProjectIdentity::for_document(1, Some(&new_path));
        let (restored, _) =
            reconcile_project_overrides(&mut records, &new_identity, &track_uuids(&["u1"]));
        assert_eq!(restored, vec![Some(TrackCategory::HeavyFx)]);
        let old_identity = TrackAnalysisProjectIdentity::for_document(1, Some(&old_path));
        let (old_restored, old_changed) =
            reconcile_project_overrides(&mut records, &old_identity, &track_uuids(&["u1"]));
        assert_eq!(old_restored, vec![None]);
        assert!(!old_changed, "迁移后已无旧路径记录");
    }

    #[test]
    fn non_persistent_identity_never_writes_settings_records() {
        let identity = TrackAnalysisProjectIdentity::for_document(9, None);
        assert!(!identity.persistent);
        let mut records = Vec::new();
        assert!(!set_project_override(
            &mut records,
            &identity,
            "u1",
            Some(TrackCategory::Music)
        ));
        assert!(records.is_empty());
        let mut entries = Vec::new();
        assert!(set_override_entry(
            &mut entries,
            "u1",
            Some(TrackCategory::Music)
        ));
        let (overrides, changed) = reconcile_override_entries(&mut entries, &track_uuids(&["u1"]));
        assert_eq!(overrides, vec![Some(TrackCategory::Music)]);
        assert!(!changed);
        assert!(set_override_entry(&mut entries, "u1", None));
        assert!(entries.is_empty(), "选择建议类别可清除人工覆盖");
    }

    #[test]
    fn load_purge_removes_source_changed_or_missing_project_records() {
        let dir = unique_temp_dir("purge");
        let changed_path = prose_file(&dir, "changed.yin", "before-change");
        let missing_path = prose_file(&dir, "missing.yin", "will-be-deleted");
        let kept_path = prose_file(&dir, "kept.yin", "kept-content");
        let changed_identity = TrackAnalysisProjectIdentity::for_document(1, Some(&changed_path));
        let missing_identity = TrackAnalysisProjectIdentity::for_document(2, Some(&missing_path));
        let kept_identity = TrackAnalysisProjectIdentity::for_document(3, Some(&kept_path));
        let mut records = Vec::new();
        assert!(set_project_override(
            &mut records,
            &changed_identity,
            "u1",
            Some(TrackCategory::Music)
        ));
        assert!(set_project_override(
            &mut records,
            &missing_identity,
            "u2",
            Some(TrackCategory::HeavyFx)
        ));
        assert!(set_project_override(
            &mut records,
            &kept_identity,
            "u3",
            Some(TrackCategory::NoteArt)
        ));
        assert_eq!(records.len(), 3);
        assert!(!purge_stale_override_sources(&mut records));
        assert_eq!(records.len(), 3);

        std::fs::write(&changed_path, "changed-content-longer").unwrap();
        std::fs::remove_file(&missing_path).unwrap();
        assert!(purge_stale_override_sources(&mut records));
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].project_key, kept_identity.key);
        assert_eq!(records[0].overrides.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn override_persistence_does_not_mutate_real_yin_file() {
        let dir = unique_temp_dir("real-yin");
        let path = dir.join("song.yin");
        let mut model = yinhe_core::YinModel::new_empty_with_16_tracks();
        model.rebuild();
        yinhe_yin::save_yin(&model, &path).expect("保存测试工程");
        let before_bytes = std::fs::read(&path).unwrap();
        let before_stamp = TrackAnalysisSourceStamp::read(&path.to_string_lossy()).unwrap();
        let identity = TrackAnalysisProjectIdentity::for_document(5, Some(&path.to_string_lossy()));
        let track_uuids: Vec<String> = model.tracks.iter().map(|t| t.uuid.clone()).collect();
        let mut records = Vec::new();
        assert!(set_project_override(
            &mut records,
            &identity,
            &track_uuids[1],
            Some(TrackCategory::NoteArt)
        ));
        let (restored, changed) =
            reconcile_project_overrides(&mut records, &identity, &track_uuids);
        assert_eq!(restored[1], Some(TrackCategory::NoteArt));
        assert!(!changed);
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before_bytes,
            ".yin 字节不得变化"
        );
        assert_eq!(
            TrackAnalysisSourceStamp::read(&path.to_string_lossy()),
            Some(before_stamp),
            ".yin 修改时间/大小不得变化"
        );
        // 本地记录可以正常 JSON 往返，工程文件本身仍保持原样。
        let settings = crate::audio_settings::AudioSettings {
            track_analysis_overrides: records.clone(),
            ..Default::default()
        };
        let json = serde_json::to_string(&settings).unwrap();
        let back: crate::audio_settings::AudioSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.track_analysis_overrides, records);
        assert_eq!(std::fs::read(&path).unwrap(), before_bytes);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
