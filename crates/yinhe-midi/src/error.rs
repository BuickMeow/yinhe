use thiserror::Error;

#[derive(Debug, Error)]
pub enum MidiError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("midly parse error: {0}")]
    Parse(#[from] midly::Error),
    #[error("MIDI 轨数超限：共 {total} 条 MTrk，超过文件头上限 {max}")]
    TooManyTracks { total: usize, max: usize },
    #[error("输出文件已存在: {path}")]
    OutputExists { path: String },
    #[error("MIDI 轨选择数量不匹配：期望 {expected} 条，收到 {actual} 条")]
    InvalidTrackSelection { expected: usize, actual: usize },
    #[error("MIDI 扫描已取消")]
    Cancelled,
}
