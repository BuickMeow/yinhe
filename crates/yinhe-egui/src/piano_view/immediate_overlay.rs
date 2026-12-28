//! 最终合成阶段的即时叠加层（Ghost / 擦除预览 / 力度悬停）。
//!
//! 通过 egui 自定义 `PaintCallback` 在基础纹理绘制之后、键盘/选框/播放头等
//! UI 覆盖层之前，复用 WGPU Note 管线直接画到最终屏幕目标。叠加层不写底图
//! 纹理、不参与渐进缓存指纹，也不与后台渐进批次争用 uniforms。

use eframe::egui;
use eframe::egui_wgpu::{CallbackResources, CallbackTrait};
use yinhe_wgpu::ImmediateNoteOverlay;

struct ImmediateOverlayCallback {
    overlay: ImmediateNoteOverlay,
}

impl CallbackTrait for ImmediateOverlayCallback {
    fn paint(
        &self,
        _info: egui::epaint::PaintCallbackInfo,
        render_pass: &mut eframe::egui_wgpu::wgpu::RenderPass<'static>,
        _callback_resources: &CallbackResources,
    ) {
        self.overlay.paint(render_pass);
    }
}

/// 在 egui painter 的 `rect` 区域追加即时叠加绘制回调。
pub(crate) fn paint(painter: &egui::Painter, rect: egui::Rect, overlay: &ImmediateNoteOverlay) {
    if overlay.is_empty() {
        return;
    }
    let callback = ImmediateOverlayCallback {
        overlay: overlay.clone(),
    };
    painter.add(egui::Shape::Callback(
        eframe::egui_wgpu::Callback::new_paint_callback(rect, callback),
    ));
}
