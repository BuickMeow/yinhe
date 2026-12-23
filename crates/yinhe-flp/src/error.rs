use thiserror::Error;

/// FLP export error.
#[derive(Debug, Error)]
pub enum FlpError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("zip error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("工程没有可导出的 MIDI 音符")]
    Empty,
    #[error("FL Studio 12.3 工程最多支持 999 个 Pattern，当前有 {actual} 条有音符轨")]
    TooManyPatterns { actual: usize },
    #[error("Pattern「{name}」有 {notes} 个音符，超过 FL Studio 单 Pattern 事件上限 {max} 个")]
    PatternTooLarge {
        name: String,
        notes: usize,
        max: usize,
    },
    #[error("FLP 数据块大小 {bytes} 超过 4 GiB 上限 {max}")]
    ChunkTooLarge { bytes: u64, max: u64 },
    #[error("工程 PPQ {0} 无法写入 FLP 文件头（有效范围 1..=65535）")]
    InvalidPpq(u32),
    #[error("工程默认 BPM {0} 无效")]
    InvalidTempo(f32),
    #[error("工程拍号无法写入 FL Studio 12.3 文件：{0}")]
    InvalidTimeSignature(String),
}

impl FlpError {
    /// Whether a write failed because the destination disk is full.
    pub fn is_storage_full(&self) -> bool {
        match self {
            FlpError::Io(err) => yinhe_core::io_util::is_storage_full_error(err),
            FlpError::Zip(zip::result::ZipError::Io(err)) => {
                yinhe_core::io_util::is_storage_full_error(err)
            }
            _ => false,
        }
    }
}
