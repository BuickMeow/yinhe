//! 标题栏统一面板：点击标题按钮弹出，以欢迎页内容（工作区、新建/打开/设置、
//! 最近文件）为底；当前窗口已打开文档列在右栏「最近修改的文件」上方。
//!
//! - 是否打开存 egui temp data（[`PopupState`]），外部点击、Esc、拖拽由
//!   父模块判定关闭。
//! - 行高固定（`control::h`），悬停时右侧显示「在新窗口打开 / 关闭」两个图标。

use std::collections::HashMap;

use eframe::egui;

use yinhe_editor_core::document::Document;
use yinhe_editor_core::profile::Profile;

use super::paint::BarMetrics;
use crate::welcome::{self, WelcomeAction};

/// popup 开关（跨帧，存 egui temp data）。
#[derive(Clone, Copy, Default)]
pub(super) struct PopupState {
    pub open: bool,
}

/// popup 状态在 egui data 中的固定 Id（主窗口标题栏唯一）。
pub(super) fn state_id() -> egui::Id {
    egui::Id::unique("title_bar_launcher_popup")
}

/// 统一面板逻辑宽度。
const POPUP_W: f32 = 600.0;

/// popup 一帧的渲染结果。
pub(super) struct PopupOutcome {
    /// popup 矩形（外部点击关闭判定用）。
    pub rect: egui::Rect,
    /// 触发的统一动作。
    pub action: Option<WelcomeAction>,
    /// 有动作/关闭意图 → 调用方关闭 popup。
    pub close: bool,
}

/// 显示统一面板（调用方保证已处于打开态）。
#[allow(clippy::too_many_arguments)]
pub(super) fn show(
    ui: &mut egui::Ui,
    m: &BarMetrics,
    title_rect: egui::Rect,
    documents: &[Document],
    active_doc: Option<usize>,
    recent: &[String],
    recent_times: &HashMap<String, i64>,
    profile: Profile,
) -> PopupOutcome {
    let mut action = None;
    let mut close = false;
    let screen = ui.ctx().content_rect();
    let width = crate::scaling::scaled_font(ui.ctx(), POPUP_W).min(screen.width() - 16.0);
    let max_h = (screen.max.y - m.bar_rect.max.y - 20.0).max(120.0);
    let x = (title_rect.center().x - width * 0.5).clamp(
        screen.min.x + 8.0,
        (screen.max.x - width - 8.0).max(screen.min.x + 8.0),
    );
    let area = egui::Area::new(state_id().with("area"))
        .order(egui::Order::Foreground)
        .fixed_pos(egui::pos2(x, m.bar_rect.max.y + 4.0))
        .default_size(egui::vec2(width + 32.0, max_h + 32.0))
        .constrain(true)
        .show(ui.ctx(), |ui| {
            egui::Frame::menu(ui.style()).show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(4.0, 2.0);
                ui.set_width(width);
                egui::ScrollArea::vertical()
                    .id_salt("title_bar_launcher_scroll")
                    .max_height(max_h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        populate(
                            ui,
                            documents,
                            active_doc,
                            recent,
                            recent_times,
                            profile,
                            &mut action,
                            &mut close,
                        );
                    });
            });
        });
    PopupOutcome {
        rect: area.response.rect,
        action,
        close,
    }
}

#[allow(clippy::too_many_arguments)]
fn populate(
    ui: &mut egui::Ui,
    documents: &[Document],
    active_doc: Option<usize>,
    recent: &[String],
    recent_times: &HashMap<String, i64>,
    profile: Profile,
    action: &mut Option<WelcomeAction>,
    close: &mut bool,
) {
    let body_h = welcome::welcome_body_height(ui.ctx(), recent.len(), documents.len());
    let body = ui
        .allocate_ui_with_layout(
            egui::vec2(ui.available_width(), body_h),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                let rect = ui.max_rect();
                welcome::welcome_body_with_documents(
                    ui,
                    rect,
                    recent,
                    recent_times,
                    profile,
                    documents,
                    active_doc,
                )
            },
        )
        .inner;
    if let Some(a) = body {
        *action = Some(a);
        *close = true;
    }
}
