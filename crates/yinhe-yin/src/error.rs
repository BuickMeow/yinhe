use thiserror::Error;

#[derive(Debug, Error)]
pub enum YinError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid magic bytes (expected b\"YINH\")")]
    BadMagic,
    #[error("unsupported version: got {0}, expected {expected}", expected = crate::VERSION)]
    BadVersion(u16),
    #[error("truncated file: needed {needed} bytes, only {available} remain")]
    Truncated { needed: usize, available: usize },
    #[error("json parse error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("postcard error: {0}")]
    Postcard(#[from] postcard::Error),
    #[error("MIRINAE 区域数据损坏或版本不受支持，已阻止保存以保护原工程: {0}")]
    CorruptMirinaeSection(String),
}

impl YinError {
    /// 写盘失败是否由磁盘空间不足导致（保留原始 io 错误分类）。
    pub fn is_storage_full(&self) -> bool {
        match self {
            YinError::Io(err) => yinhe_core::io_util::is_storage_full_error(err),
            _ => false,
        }
    }
}

/// 构造 InvalidData 错误（损坏的段数据统一入口）。
pub(crate) fn invalid_data(msg: impl Into<String>) -> YinError {
    YinError::Io(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        msg.into(),
    ))
}
