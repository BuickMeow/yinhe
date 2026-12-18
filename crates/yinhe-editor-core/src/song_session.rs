//! 曲目会话：在应用内把多份独立 `.yin` 实时拼接成同一首曲目。
//!
//! 这里不新增工程格式，也不往 `.yin` 写跨文件引用。会话来源记录只存在于
//! 当前运行期和 `AudioSettings` 的本地历史记录字段里，可随设置持久化。
//! 每份 `.yin` 仍是完整、可独立打开的工程；卸载分区只清除运行期文档与
//! 历史，不删除文件，也不从会话/历史记录里移除来源。

use std::collections::HashMap;
use std::error::Error;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use yinhe_core::YinModel;
use yinhe_types::{AutomationLane, AutomationTarget, KeySigEvent, TimeSigEvent};

/// 本地历史记录里最多保留的曲目会话条目数。
pub const SONG_SESSION_HISTORY_LIMIT: usize = 20;

/// 会话来源类型。首版主要读取 `.yin`，MIDI 可先记录为未知摘要来源。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SongSourceKind {
    #[default]
    Yin,
    Midi,
}

/// 轻量来源摘要；缺失/未知字段为 `None`，不得为填数字解压音符。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SongSourceSummary {
    #[serde(default)]
    pub track_count: Option<u32>,
    #[serde(default)]
    pub note_count: Option<u64>,
    #[serde(default)]
    pub duration_ticks: Option<u64>,
    #[serde(default)]
    pub ppq: Option<u32>,
}

/// 会话里的一个来源实例。路径和显示名不能充当 ID；`instance_id` 稳定标识实例。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SongSourceRecord {
    pub instance_id: String,
    pub path: String,
    pub display_name: String,
    #[serde(default)]
    pub kind: SongSourceKind,
    /// 在统一曲目时间轴上的对齐起点（tick）。首版默认 0。
    #[serde(default)]
    pub alignment_origin: u32,
    /// 创建/保存记录时的来源文件元数据，用于发现源变化，不做哈希。
    #[serde(default)]
    pub expected_modified_unix: Option<u64>,
    #[serde(default)]
    pub expected_size_bytes: Option<u64>,
    #[serde(default)]
    pub summary: SongSourceSummary,
}

/// 会话统一时间基准快照（来自选定基准工程；不传播回普通分区）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SongTimelineSnapshot {
    pub ppq: u32,
    pub tempo: AutomationLane,
    #[serde(default)]
    pub time_sig: Vec<TimeSigEvent>,
    #[serde(default)]
    pub key_sig: Vec<KeySigEvent>,
}

impl Default for SongTimelineSnapshot {
    fn default() -> Self {
        Self {
            ppq: 480,
            tempo: AutomationLane {
                target: AutomationTarget::Tempo,
                track: 0,
                events: Vec::new(),
            },
            time_sig: Vec::new(),
            key_sig: Vec::new(),
        }
    }
}

impl SongTimelineSnapshot {
    /// 从基准工程模型复制指挥与时间基准，作为会话独立快照。
    pub fn from_model(model: &YinModel) -> Self {
        Self {
            ppq: model.meta.ppq,
            tempo: model.conductor.tempo.clone(),
            time_sig: model.conductor.time_sig.clone(),
            key_sig: model.conductor.key_sig.clone(),
        }
    }
}

/// 历史记录里的曲目会话条目：仅本地应用数据，不是可交付的工程文件。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SongSessionRecord {
    pub session_id: String,
    pub name: String,
    #[serde(default)]
    pub timeline: SongTimelineSnapshot,
    #[serde(default)]
    pub sources: Vec<SongSourceRecord>,
    #[serde(default)]
    pub active_instance_id: Option<String>,
    #[serde(default)]
    pub opened_at_unix: i64,
}

impl SongSessionRecord {
    pub fn new(name: impl Into<String>, timeline: SongTimelineSnapshot) -> Self {
        Self {
            session_id: uuid::Uuid::new_v4().to_string(),
            name: name.into(),
            timeline,
            sources: Vec::new(),
            active_instance_id: None,
            opened_at_unix: now_unix_secs(),
        }
    }
}

/// 文件系统侧轻量状态（用于历史记录与来源列表状态列）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceDiskState {
    /// 未记录指纹或无法判断是否变化。
    Unknown,
    /// 路径存在且与记录指纹一致。
    Ready,
    /// 路径已不存在，可重新定位，不能当空工程。
    Missing,
    /// 路径存在但元数据与记录不一致，需核对后再接受更新。
    Changed,
}

/// 运行期来源状态（加载状态与磁盘状态分开）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SongSourceStatus {
    Loaded { doc_id: u64, disk: SourceDiskState },
    Unloaded { disk: SourceDiskState },
}

/// 会话操作错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SongSessionError {
    PathNotAbsolute,
    MissingPath(String),
    UnsupportedFormat(String),
    ReadFailed(String),
    UnknownSource(String),
    SourceNotLoaded(String),
    SourceAlreadyLoaded(String),
    DuplicateWriter(String),
    SourceLoaded(String),
    InvalidRecord(String),
}

impl fmt::Display for SongSessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PathNotAbsolute => write!(f, "来源路径必须是绝对路径"),
            Self::MissingPath(p) => write!(f, "来源文件不存在: {p}"),
            Self::UnsupportedFormat(p) => write!(f, "不支持的来源格式: {p}"),
            Self::ReadFailed(e) => write!(f, "读取来源元数据失败: {e}"),
            Self::UnknownSource(id) => write!(f, "会话中不存在来源实例: {id}"),
            Self::SourceNotLoaded(id) => write!(f, "来源尚未加载: {id}"),
            Self::SourceAlreadyLoaded(id) => write!(f, "来源实例已经加载: {id}"),
            Self::DuplicateWriter(p) => write!(f, "同一物理文件只允许一个写入者: {p}"),
            Self::SourceLoaded(id) => write!(f, "来源仍在加载，不能直接从会话移除: {id}"),
            Self::InvalidRecord(e) => write!(f, "会话记录无效: {e}"),
        }
    }
}

impl Error for SongSessionError {}

fn now_unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn file_fingerprint(path: &Path) -> Result<(Option<u64>, Option<u64>), SongSessionError> {
    let meta = std::fs::metadata(path)
        .map_err(|_| SongSessionError::MissingPath(path.to_string_lossy().into_owned()))?;
    if !meta.is_file() {
        return Err(SongSessionError::MissingPath(
            path.to_string_lossy().into_owned(),
        ));
    }
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs());
    Ok((modified, Some(meta.len())))
}

fn canonical_key(path: &Path) -> String {
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

/// 轻量浏览一个来源文件：只读元数据/`project.json`/`mapping.json`，不解压音符。
pub fn browse_source(path: &Path) -> Result<SongSourceRecord, SongSessionError> {
    if !path.is_absolute() {
        return Err(SongSessionError::PathNotAbsolute);
    }
    if !path.exists() {
        return Err(SongSessionError::MissingPath(
            path.to_string_lossy().into_owned(),
        ));
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    let kind = match ext.as_deref() {
        Some("yin") => SongSourceKind::Yin,
        Some("mid") | Some("midi") => SongSourceKind::Midi,
        _ => {
            return Err(SongSessionError::UnsupportedFormat(
                path.to_string_lossy().into_owned(),
            ));
        }
    };
    let (expected_modified_unix, expected_size_bytes) = file_fingerprint(path)?;
    let file_stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    let mut display_name = file_stem;
    let mut summary = SongSourceSummary::default();
    if kind == SongSourceKind::Yin {
        let project = yinhe_yin::read_project_file(path)
            .map_err(|e| SongSessionError::ReadFailed(e.to_string()))?;
        if !project.name.trim().is_empty() {
            display_name = project.name.clone();
        }
        let mapping = yinhe_yin::read_mapping_file(path)
            .map_err(|e| SongSessionError::ReadFailed(e.to_string()))?;
        let track_count: usize = mapping
            .ports
            .iter()
            .flat_map(|p| p.channels.iter())
            .map(|c| c.tracks.len())
            .sum();
        summary = SongSourceSummary {
            track_count: Some(track_count.min(u32::MAX as usize) as u32),
            note_count: None,
            duration_ticks: None,
            ppq: Some(project.ppq),
        };
    }
    Ok(SongSourceRecord {
        instance_id: uuid::Uuid::new_v4().to_string(),
        path: path.to_string_lossy().into_owned(),
        display_name,
        kind,
        alignment_origin: 0,
        expected_modified_unix,
        expected_size_bytes,
        summary,
    })
}

/// 一个来源在磁盘上的轻量状态。
pub fn source_disk_state(record: &SongSourceRecord) -> SourceDiskState {
    let path = Path::new(&record.path);
    let Ok((modified, size)) = file_fingerprint(path) else {
        return SourceDiskState::Missing;
    };
    if record.expected_modified_unix.is_none() && record.expected_size_bytes.is_none() {
        return SourceDiskState::Unknown;
    }
    let same_modified =
        record.expected_modified_unix.is_none() || record.expected_modified_unix == modified;
    let same_size = record.expected_size_bytes.is_none() || record.expected_size_bytes == size;
    if same_modified && same_size {
        SourceDiskState::Ready
    } else {
        SourceDiskState::Changed
    }
}

/// 曲目会话运行期状态。`loaded` 把来源实例映射到会话内文档 id。
pub struct SongSession {
    pub record: SongSessionRecord,
    loaded: HashMap<String, u64>,
}

impl SongSession {
    pub fn new(name: impl Into<String>, timeline: SongTimelineSnapshot) -> Self {
        Self {
            record: SongSessionRecord::new(name, timeline),
            loaded: HashMap::new(),
        }
    }

    /// 从历史记录恢复会话；加载状态从零开始（零加载浏览）。
    pub fn from_record(mut record: SongSessionRecord) -> Result<Self, SongSessionError> {
        if record.session_id.trim().is_empty() {
            return Err(SongSessionError::InvalidRecord(
                "session_id 为空".to_string(),
            ));
        }
        let mut seen = std::collections::HashSet::new();
        for source in &record.sources {
            if source.instance_id.trim().is_empty() {
                return Err(SongSessionError::InvalidRecord(
                    "来源 instance_id 为空".to_string(),
                ));
            }
            if !seen.insert(source.instance_id.clone()) {
                return Err(SongSessionError::InvalidRecord(format!(
                    "重复的来源实例 {}",
                    source.instance_id
                )));
            }
            if !Path::new(&source.path).is_absolute() {
                return Err(SongSessionError::InvalidRecord(format!(
                    "来源路径不是绝对路径: {}",
                    source.path
                )));
            }
        }
        // 重新打开历史记录时是零加载浏览：旧活动目标尚未挂接文档，
        // 不能直接沿用，避免把无效目标当可编辑。
        record.active_instance_id = None;
        Ok(Self {
            record,
            loaded: HashMap::new(),
        })
    }

    /// 浏览并添加一个来源实例（不加载音符，不自动切换活动编辑目标）。
    pub fn add_source(&mut self, path: &Path) -> Result<&SongSourceRecord, SongSessionError> {
        let source = browse_source(path)?;
        self.add_source_record(source)?;
        Ok(self.record.sources.last().expect("刚添加来源记录必然存在"))
    }

    pub fn add_source_record(&mut self, source: SongSourceRecord) -> Result<(), SongSessionError> {
        if source.instance_id.trim().is_empty() {
            return Err(SongSessionError::InvalidRecord(
                "来源 instance_id 为空".to_string(),
            ));
        }
        if self
            .record
            .sources
            .iter()
            .any(|s| s.instance_id == source.instance_id)
        {
            return Err(SongSessionError::InvalidRecord(format!(
                "重复的来源实例 {}",
                source.instance_id
            )));
        }
        self.record.sources.push(source);
        Ok(())
    }

    /// 用基准工程模型刷新会话统一时间快照。
    pub fn adopt_timeline_from_model(&mut self, model: &YinModel) {
        self.record.timeline = SongTimelineSnapshot::from_model(model);
    }

    pub fn sources(&self) -> &[SongSourceRecord] {
        &self.record.sources
    }

    pub fn source(&self, instance_id: &str) -> Option<&SongSourceRecord> {
        self.record
            .sources
            .iter()
            .find(|s| s.instance_id == instance_id)
    }

    pub fn loaded_doc_id(&self, instance_id: &str) -> Option<u64> {
        self.loaded.get(instance_id).copied()
    }

    pub fn loaded_count(&self) -> usize {
        self.loaded.len()
    }

    /// 按会话内文档 id 查找当前挂接的来源实例并卸载（正常关闭标签页用）。
    pub fn unload_by_doc_id(&mut self, doc_id: u64) -> Option<String> {
        let instance_id = self
            .loaded
            .iter()
            .find(|(_, id)| **id == doc_id)
            .map(|(k, _)| k.clone())?;
        self.loaded.remove(&instance_id);
        if self.record.active_instance_id.as_deref() == Some(instance_id.as_str()) {
            self.record.active_instance_id = None;
        }
        Some(instance_id)
    }

    pub fn active_instance_id(&self) -> Option<&str> {
        self.record.active_instance_id.as_deref()
    }

    /// 当前活动编辑目标对应的文档 id；目标未加载/无效时返回 `None`。
    pub fn active_doc_id(&self) -> Option<u64> {
        self.record
            .active_instance_id
            .as_deref()
            .and_then(|id| self.loaded.get(id).copied())
    }

    pub fn source_statuses(&self) -> Vec<(String, SongSourceStatus)> {
        self.record
            .sources
            .iter()
            .map(|source| {
                let disk = source_disk_state(source);
                let status = match self.loaded.get(&source.instance_id).copied() {
                    Some(doc_id) => SongSourceStatus::Loaded { doc_id, disk },
                    None => SongSourceStatus::Unloaded { disk },
                };
                (source.instance_id.clone(), status)
            })
            .collect()
    }

    pub fn source_status(&self, instance_id: &str) -> Option<SongSourceStatus> {
        let source = self.source(instance_id)?;
        let disk = source_disk_state(source);
        Some(match self.loaded.get(instance_id).copied() {
            Some(doc_id) => SongSourceStatus::Loaded { doc_id, disk },
            None => SongSourceStatus::Unloaded { disk },
        })
    }

    /// 验证实例存在且当前未加载（供后台加载发起前检查）。
    pub fn check_loadable(&self, instance_id: &str) -> Result<&SongSourceRecord, SongSessionError> {
        let source = self
            .source(instance_id)
            .ok_or_else(|| SongSessionError::UnknownSource(instance_id.to_string()))?;
        if self.loaded.contains_key(instance_id) {
            return Err(SongSessionError::SourceAlreadyLoaded(
                instance_id.to_string(),
            ));
        }
        let key = canonical_key(Path::new(&source.path));
        if let Some(other) = self.record.sources.iter().find(|s| {
            s.instance_id != instance_id
                && self.loaded.contains_key(&s.instance_id)
                && canonical_key(Path::new(&s.path)) == key
        }) {
            return Err(SongSessionError::DuplicateWriter(other.path.clone()));
        }
        Ok(source)
    }

    /// 后台加载成功后挂接来源实例；校验同一物理文件只有一个写入者。
    pub fn mark_loaded(&mut self, instance_id: &str, doc_id: u64) -> Result<(), SongSessionError> {
        let source = self
            .source(instance_id)
            .ok_or_else(|| SongSessionError::UnknownSource(instance_id.to_string()))?
            .clone();
        if self.loaded.contains_key(instance_id) {
            return Err(SongSessionError::SourceAlreadyLoaded(
                instance_id.to_string(),
            ));
        }
        let key = canonical_key(Path::new(&source.path));
        if let Some(other) = self.record.sources.iter().find(|s| {
            s.instance_id != instance_id
                && self.loaded.contains_key(&s.instance_id)
                && canonical_key(Path::new(&s.path)) == key
        }) {
            return Err(SongSessionError::DuplicateWriter(other.path.clone()));
        }
        self.loaded.insert(instance_id.to_string(), doc_id);
        Ok(())
    }

    /// 卸载来源实例：仅解除文档挂接，不删除文件，不移除来源记录。
    /// 若卸载的是当前活动目标，活动目标清空，不回退到其他分区。
    pub fn mark_unloaded(&mut self, instance_id: &str) -> Result<Option<u64>, SongSessionError> {
        let doc_id = self
            .loaded
            .remove(instance_id)
            .ok_or_else(|| SongSessionError::SourceNotLoaded(instance_id.to_string()))?;
        if self.record.active_instance_id.as_deref() == Some(instance_id) {
            self.record.active_instance_id = None;
        }
        Ok(Some(doc_id))
    }

    /// 选择活动编辑目标。只有已经加载的来源可以被激活，零加载时不回退。
    pub fn activate(&mut self, instance_id: &str) -> Result<(), SongSessionError> {
        if self.source(instance_id).is_none() {
            return Err(SongSessionError::UnknownSource(instance_id.to_string()));
        }
        if !self.loaded.contains_key(instance_id) {
            return Err(SongSessionError::SourceNotLoaded(instance_id.to_string()));
        }
        self.record.active_instance_id = Some(instance_id.to_string());
        Ok(())
    }

    pub fn clear_active(&mut self) {
        self.record.active_instance_id = None;
    }

    /// 显式从会话移除来源（必须未加载，避免默默丢弃未保存文档）。
    pub fn remove_source(
        &mut self,
        instance_id: &str,
    ) -> Result<SongSourceRecord, SongSessionError> {
        if self.loaded.contains_key(instance_id) {
            return Err(SongSessionError::SourceLoaded(instance_id.to_string()));
        }
        let pos = self
            .record
            .sources
            .iter()
            .position(|s| s.instance_id == instance_id)
            .ok_or_else(|| SongSessionError::UnknownSource(instance_id.to_string()))?;
        let removed = self.record.sources.remove(pos);
        if self.record.active_instance_id.as_deref() == Some(instance_id) {
            self.record.active_instance_id = None;
        }
        Ok(removed)
    }

    /// 来源被重新定位/核对后更新路径与指纹。
    pub fn relocate_source(
        &mut self,
        instance_id: &str,
        new_path: &Path,
    ) -> Result<(), SongSessionError> {
        let fresh = browse_source(new_path)?;
        let index = self
            .record
            .sources
            .iter()
            .position(|s| s.instance_id == instance_id)
            .ok_or_else(|| SongSessionError::UnknownSource(instance_id.to_string()))?;
        if self.loaded.contains_key(instance_id) {
            return Err(SongSessionError::SourceLoaded(instance_id.to_string()));
        }
        let old = &mut self.record.sources[index];
        old.path = fresh.path;
        old.display_name = fresh.display_name;
        old.kind = fresh.kind;
        old.expected_modified_unix = fresh.expected_modified_unix;
        old.expected_size_bytes = fresh.expected_size_bytes;
        old.summary = fresh.summary;
        Ok(())
    }

    /// 保存到历史记录前刷新打开时间并生成可序列化条目。
    pub fn snapshot_record(&mut self) -> SongSessionRecord {
        self.record.opened_at_unix = now_unix_secs();
        self.record.clone()
    }
}

/// 从历史记录恢复的会话条目是否仍有效（仅字段合法性，不要求源文件存在）。
pub fn validate_session_record(record: &SongSessionRecord) -> Result<(), SongSessionError> {
    SongSession::from_record(record.clone()).map(|_| ())
}

/// 将路径转为绝对路径（用于 UI 文件对话框结果与测试）。
pub fn absolute_path(path: &Path) -> Result<PathBuf, SongSessionError> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .map_err(|e| SongSessionError::ReadFailed(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yinhe-song-session-{tag}-{}-{}",
            std::process::id(),
            TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("创建临时目录");
        dir
    }

    fn write_minimal_yin(path: &Path, name: &str, track_count: usize) {
        let mut model = YinModel::new_empty_with_16_tracks();
        model.meta.name = name.to_string();
        model.meta.ppq = 480;
        model.tracks.truncate(track_count.max(1));
        yinhe_yin::save_yin_with_files(
            &model,
            path,
            &yinhe_yin::ProjectFile::from_meta(&model.meta),
            &yinhe_yin::MappingFile::from_tracks(&model.tracks),
            None,
        )
        .expect("写测试 .yin");
    }

    #[test]
    fn browse_source_reads_metadata_without_loading_notes() {
        let dir = temp_dir("browse");
        let path = dir.join("part-a.yin");
        write_minimal_yin(&path, "音符画 A", 3);
        let record = browse_source(&path).expect("浏览成功");
        assert_eq!(record.display_name, "音符画 A");
        assert_eq!(record.kind, SongSourceKind::Yin);
        assert_eq!(record.summary.track_count, Some(3));
        assert_eq!(record.summary.ppq, Some(480));
        assert_eq!(record.summary.note_count, None);
        assert!(record.instance_id.len() > 8);
        assert_eq!(source_disk_state(&record), SourceDiskState::Ready);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn browse_requires_absolute_existing_supported_path() {
        assert_eq!(
            browse_source(Path::new("relative.yin")),
            Err(SongSessionError::PathNotAbsolute)
        );
        let dir = temp_dir("missing");
        assert!(matches!(
            browse_source(&dir.join("missing.yin")),
            Err(SongSessionError::MissingPath(_))
        ));
        let txt = dir.join("a.txt");
        std::fs::write(&txt, b"x").unwrap();
        assert!(matches!(
            browse_source(&txt),
            Err(SongSessionError::UnsupportedFormat(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_zero_load_and_active_target_rules() {
        let dir = temp_dir("flow");
        let a_path = dir.join("a.yin");
        let b_path = dir.join("b.yin");
        write_minimal_yin(&a_path, "A", 2);
        write_minimal_yin(&b_path, "B", 2);
        let mut session = SongSession::new("作品", SongTimelineSnapshot::default());
        let a_id = session.add_source(&a_path).unwrap().instance_id.clone();
        let b_id = session.add_source(&b_path).unwrap().instance_id.clone();

        // 零加载：可以浏览来源，但不能激活或编辑。
        assert_eq!(session.active_doc_id(), None);
        assert_eq!(
            session.activate(&a_id),
            Err(SongSessionError::SourceNotLoaded(a_id.clone()))
        );
        assert_eq!(
            session.source_status(&a_id).unwrap(),
            SongSourceStatus::Unloaded {
                disk: SourceDiskState::Ready
            }
        );

        assert!(session.mark_loaded(&a_id, 10).is_ok());
        assert!(session.mark_loaded(&b_id, 20).is_ok());
        assert!(session.activate(&a_id).is_ok());
        assert_eq!(session.active_doc_id(), Some(10));

        // 卸载活动分区后不能回退到 B。
        assert_eq!(session.mark_unloaded(&a_id).unwrap(), Some(10));
        assert_eq!(session.active_doc_id(), None);
        assert_eq!(session.active_instance_id(), None);
        // 卸载不删除来源，重新加载需要新代次/后续重新标记。
        assert!(session.source(&a_id).is_some());
        assert_eq!(
            session.mark_unloaded(&a_id),
            Err(SongSessionError::SourceNotLoaded(a_id.clone()))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn same_physical_file_only_one_writer_and_loaded_source_cannot_be_removed() {
        let dir = temp_dir("writers");
        let path = dir.join("same.yin");
        write_minimal_yin(&path, "S", 1);
        let mut session = SongSession::new("作品", SongTimelineSnapshot::default());
        let first = session.add_source(&path).unwrap().instance_id.clone();
        let second = session.add_source(&path).unwrap().instance_id.clone();
        session.mark_loaded(&first, 1).unwrap();
        assert!(matches!(
            session.mark_loaded(&second, 2),
            Err(SongSessionError::DuplicateWriter(_))
        ));
        assert!(matches!(
            session.check_loadable(&second),
            Err(SongSessionError::DuplicateWriter(_))
        ));
        assert!(matches!(
            session.remove_source(&first),
            Err(SongSessionError::SourceLoaded(_))
        ));
        // 卸载后可以移除来源。
        session.mark_unloaded(&first).unwrap();
        assert!(session.remove_source(&first).is_ok());
        assert!(session.source(&first).is_none());
        assert!(session.source(&second).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_and_changed_sources_are_reported() {
        let dir = temp_dir("disk");
        let path = dir.join("part.yin");
        write_minimal_yin(&path, "P", 1);
        let mut session = SongSession::new("作品", SongTimelineSnapshot::default());
        let id = session.add_source(&path).unwrap().instance_id.clone();
        assert_eq!(
            session.source_status(&id),
            Some(SongSourceStatus::Unloaded {
                disk: SourceDiskState::Ready
            })
        );
        std::fs::write(&path, b"changed content").unwrap();
        assert_eq!(
            session.source_status(&id),
            Some(SongSourceStatus::Unloaded {
                disk: SourceDiskState::Changed
            })
        );
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            session.source_status(&id),
            Some(SongSourceStatus::Unloaded {
                disk: SourceDiskState::Missing
            })
        );
        // 缺失源仍保留在会话里，可重新定位。
        assert!(session.source(&id).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn from_record_rejects_bad_record_and_accepts_roundtrip_json() {
        let dir = temp_dir("record");
        let path = dir.join("p.yin");
        write_minimal_yin(&path, "P", 1);
        let mut session = SongSession::new("作品", SongTimelineSnapshot::default());
        session.add_source(&path).unwrap();
        let mut record = session.snapshot_record();
        // 历史里即使记了上次活动来源，重开也必须回到零加载、无活动目标。
        record.active_instance_id = record.sources.first().map(|s| s.instance_id.clone());
        let json = serde_json::to_string(&record).unwrap();
        let loaded: SongSessionRecord = serde_json::from_str(&json).unwrap();
        validate_session_record(&loaded).expect("合法历史记录");
        let restored = SongSession::from_record(loaded).unwrap();
        assert_eq!(restored.sources().len(), 1);
        assert_eq!(restored.active_doc_id(), None);
        assert_eq!(restored.active_instance_id(), None);

        let mut bad = record.clone();
        bad.sources[0].path = "relative.yin".to_string();
        assert!(matches!(
            SongSession::from_record(bad),
            Err(SongSessionError::InvalidRecord(_))
        ));
        let mut dup = record.clone();
        dup.sources.push(dup.sources[0].clone());
        assert!(matches!(
            SongSession::from_record(dup),
            Err(SongSessionError::InvalidRecord(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn timeline_snapshot_copies_but_does_not_share_source_model() {
        let dir = temp_dir("timeline");
        let path = dir.join("p.yin");
        write_minimal_yin(&path, "P", 1);
        let model = YinModel::new_empty_with_16_tracks();
        let mut session = SongSession::new("作品", SongTimelineSnapshot::default());
        session.adopt_timeline_from_model(&model);
        assert_eq!(session.record.timeline.ppq, model.meta.ppq);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
