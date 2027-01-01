//! 视图无关的绘制计划与最终呈现入口。

use eframe::egui;
use yinhe_wgpu::InstanceRenderer;

use super::{HorizontalDisplay, TexturePlacement};
use crate::render_context::RenderContext;

/// 当前帧由渲染调度返回给呈现层的绘制计划。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PaintPlan {
    /// 沿用旧路径：由呈现层同步绘制并显示。
    LegacyDraw,
    /// 异步/外部渲染器已提交纹理：只采样展示当前 `RenderContext` 画面，
    /// 本帧不再同步绘制（CPU `render_thread` 与 GPU 渐进已提交共用的呈现入口）。
    Present,
    /// 当前纹理按 placement 重投影显示，缺失区域由 ClampToEdge 自动补齐。
    Preview(TexturePlacement),
    /// 横向纯平移：单纹理循环寻址合成，只补画新增列。
    Horizontal(HorizontalDisplay),
    /// 没有有效内容（切换文档/数据失效且 GPU 仍忙）：本帧不画旧内容。
    Blank,
}

/// 每帧调度结果：本帧呈现计划与是否还需要下一帧推进。
pub(crate) struct FrameOutput {
    pub paint: PaintPlan,
    pub repaint: bool,
}

/// 统一呈现层入口：PR、AR 等视图只提供本帧计划和矩形，不再各自复制
/// `PaintPlan` 分派、裁剪与重投影绘制。
#[allow(clippy::too_many_arguments)]
pub(crate) fn present_paint_plan(
    paint: &PaintPlan,
    renderer: &mut InstanceRenderer,
    render_ctx: &mut RenderContext,
    requested: (u32, u32),
    label: &str,
    painter: &egui::Painter,
    rect: egui::Rect,
) {
    match paint {
        PaintPlan::LegacyDraw => render_ctx.paint(
            renderer,
            requested.0,
            requested.1,
            label,
            painter,
            rect,
            true,
        ),
        PaintPlan::Present => {
            render_ctx.paint_texture_only(requested.0, requested.1, painter, rect);
        }
        PaintPlan::Preview(placement) => placement.paint(render_ctx, painter, rect),
        PaintPlan::Horizontal(display) => display.paint(render_ctx, painter, rect),
        PaintPlan::Blank => {}
    }
}
