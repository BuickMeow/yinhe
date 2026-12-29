//! 桌面 GPU 视图公共层：纹理映射、内容指纹、呈现计划与即时叠加。
//!
//! 这里只承载 PR / AR / AM 共用的渲染机制；各视图的几何、手势、数据失效
//! 规则和调度策略留在各自模块，避免公共层反向依赖具体视图。

mod display;
mod placement;
mod plan;
mod refresh;
mod wake;

pub(crate) use display::HorizontalDisplay;
#[cfg(test)]
pub(crate) use placement::texture_placement;
pub(crate) use placement::{ContentSignature, TexturePlacement, ViewParams, content_insets_parts};
pub(crate) use plan::{FrameOutput, PaintPlan, present_paint_plan};
pub(crate) use refresh::TargetEpoch;
pub(crate) use wake::UiWake;
