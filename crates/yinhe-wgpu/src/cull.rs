//! GPU compute cull（D 局部候选工作区）：全曲原始音符与五档摘要常驻，
//! 每帧只为可见视口相交的候选 chunk 分配可见索引/draw args 工作区。
//!
//! 模块拆分（无 mod.rs 的现代写法）：
//! - `bucket.rs`：KeyBucketIndex —— CPU tick 桶索引（每帧只 dispatch 可见 chunk）。
//! - `workspace.rs`：WorkspacePool —— 在途槽位、容量对齐、切片与回收统计。
//! - `shared.rs`：SharedGpu/CullShared —— 布局、掩码、dispatch args、预算、uniform。
//! - `raw.rs`：RawLayer —— 原始层每键常驻数据与上传/编辑替换。
//! - `summary.rs`：SummaryLevel —— 五档摘要每键资源与块补丁规则。
//! - `state.rs` 及 `state/{dispatch,draw,edit}.rs`：协调、派发/绘制编码、增量编辑规划/应用。
//! - `tests.rs`：集成测试（headless wgpu device）。

mod bucket;
mod progressive;
mod raw;
mod shared;
mod state;
mod summary;
mod workspace;

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
mod bench;

pub(crate) use bucket::KeyBucketIndex;
pub use progressive::{
    KeyChunkRange, ProgressiveCursor, ProgressiveLayer, ProgressivePhase, ProgressiveWork,
};
pub(crate) use state::CullState;
pub use state::{GpuEditStats, IncrementalKeyEdit};

#[cfg(test)]
pub(crate) use state::visible_tick_range;
