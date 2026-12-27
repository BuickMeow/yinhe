use thiserror::Error;

#[derive(Debug, Error)]
pub enum MidiError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("SMF parse error: {0}")]
    Parse(String),
    #[error("MIDI 轨数超限：共 {total} 条 MTrk，超过文件头上限 {max}")]
    TooManyTracks { total: usize, max: usize },
    #[error("MIDI 导出已取消")]
    Cancelled,
}

impl From<crate::smf::SmfError> for MidiError {
    fn from(err: crate::smf::SmfError) -> Self {
        Self::Parse(err.to_string())
    }
}

impl MidiError {
    /// 写盘失败是否由磁盘空间不足导致。
    pub fn is_storage_full(&self) -> bool {
        match self {
            MidiError::Io(err) => yinhe_core::io_util::is_storage_full_error(err),
            _ => false,
        }
    }
}
