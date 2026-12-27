//! 世界坐标自动化曲线快照：tick/value 实例 + 分页预取 + 密集 CC 的 LOD。
//!
//! 与旧像素坐标 `CurveInstance` 不同，世界路径把相对快照窗口原点的 tick
//! 和归一化值交给顶点着色器，由 uniforms 变换到屏幕像素，因此平移/缩放只需
//! 更新 uniforms；只有数据、布局、选区、工具或分页窗口变化时才重建实例。
//! 快照原点 `window.tick_lo` 通过 `Uniforms::automation_tick_origin` 与视口
//! 原点做整数差，覆盖完整 u32 tick 范围且保持亚 tick 精度。
//!
//! 引擎分页按 256px 目标宽度量化成 2 的幂 tick 页：快照覆盖当前可见页
//! 左右各 2 页的预取窗口。连续滚动/缩放时旧快照仍覆盖当前视口就继续用，
//! 后台只构建新分页；跨页期间保持旧快照，避免逐帧重建和整层闪烁。
//!
//! LOD：按 ppu 选择最粗的 ≤2px tick 桶（`[4096,1024,256,64,16,4,2]`），
//! 每桶保留 first/last/min/max 包络；折叠预览把一桶内所有事件竖线合并为
//! 一条 `base → [min,max]` 并集竖线，保持旧折叠预览的视觉并集语义。

mod build;
mod input;
mod manager;
mod paths;
mod plan;
mod worker;

pub use build::{AutomationCurveBuildStats, AutomationCurveSnapshot, build_snapshot};
pub use input::{
    AutomationCurveEvent, AutomationCurveInput, AutomationCurveLaneInput, empty_input,
};
pub use manager::{AutomationCurveManager, AutomationCurveUpdate, AutomationCurveWake};
pub use plan::{
    AUTOMATION_LOD_BLOCKS, AUTOMATION_LOD_MAX_PX, AutomationCurvePlan, AutomationCurveWindow,
};
pub use worker::CurveWorkerStats;

/// 世界曲线后台 worker 累计统计（观测/测试用）。
pub fn curve_worker_stats() -> CurveWorkerStats {
    worker::curve_worker_stats()
}

#[cfg(test)]
mod tests;
