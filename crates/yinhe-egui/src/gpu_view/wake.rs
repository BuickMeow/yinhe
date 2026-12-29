//! 视图共享的 UI 唤醒句柄。

use eframe::egui;

/// 可选 UI 上下文：有上下文时在后台结果/提交完成后请求重绘，
/// 无上下文（基准、无头测试）时保持无操作。
#[derive(Clone, Default)]
pub(crate) struct UiWake(Option<egui::Context>);

impl UiWake {
    pub(crate) fn from_ctx(ctx: &egui::Context) -> Self {
        Self(Some(ctx.clone()))
    }

    #[cfg(test)]
    pub(crate) fn new(ctx: Option<egui::Context>) -> Self {
        Self(ctx)
    }

    pub(crate) fn is_some(&self) -> bool {
        self.0.is_some()
    }

    pub(crate) fn notify(&self) {
        if let Some(ctx) = &self.0 {
            ctx.request_repaint();
        }
    }

    pub(crate) fn automation_wake(&self) -> Option<yinhe_wgpu::AutomationCurveWake> {
        let ctx = self.0.clone()?;
        Some(Box::new(move || ctx.request_repaint()))
    }

    pub(crate) fn context(&self) -> Option<&egui::Context> {
        self.0.as_ref()
    }
}
