//! MIRINAE 区域工具：闭合轮廓的绘制与编辑。
//!
//! 交互：
//! - 空白拖拽：按当前量化/gate 快速扫出区域；无有效写入目标时禁止新建。
//! - 单击空白：在有效写入目标上新建未闭合草稿首锚点；绘制中继续单击加角点。
//! - 未闭合草稿拥有独立局部撤销/重做历史（不触碰工程历史）。
//! - 单击锚点只选择，拖动锚点移动；Delete 删除选中锚点；Enter 闭合并提交有效轮廓。
//! - 双击轮廓插入锚点并保持原曲线；拖动轮廓捏弯。
//! - Alt 单击锚点切换平滑/角点；Alt 单击线段转直线。
//! - 拖动区域内部移动整个区域；激活已有区域编辑走工程历史。

mod editing;
pub(crate) mod geometry;
mod gesture;
mod hit;
mod link;
mod overlay;
mod preview;
mod state;

#[cfg(test)]
pub(crate) use editing::frame;
pub(crate) use editing::frame_with_defaults;
pub(crate) use overlay::paint;
pub(crate) use state::is_drawing;

/// 锚点 / 手柄命中半径（px）。
const HIT_PX: f32 = 7.0;
/// 绘制中首锚点闭合命中半径（px）。
const CLOSE_HIT_PX: f32 = 11.0;
/// 单击判定：位移小于此值视为单击/未拖动。
const CLICK_PX: f32 = 4.0;
