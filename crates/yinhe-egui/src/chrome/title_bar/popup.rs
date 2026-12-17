//! 标题栏统一面板：点击标题按钮弹出，上半部列出「已打开的歌曲」，
//! 其余以欢迎页内容（工作区、新建/打开/设置、最近文件）为底。
//!
//! - 是否打开存 egui temp data（[`PopupState`]），外部点击、Esc、拖拽由
//!   父模块判定关闭。
//! - 行高固定（`control::h`），悬停时右侧显示「在新窗口打开 / 关闭」两个图标。

use std::collections::HashMap;

use eframe::egui;
use rust_i18n::t;

use yinhe_editor_core::document::Document;
use yinhe_editor_core::profile::Profile;

use super::paint::BarMetrics;
use crate::welcome::{self, ListRowSpec, WelcomeAction};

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
    let row_h = crate::widgets::control::h(ui.ctx());
    if !documents.is_empty() {
        section_header(ui, row_h, &t!("title_bar.this_window"));
        for (idx, doc) in documents.iter().enumerate() {
            let hint = doc
                .file_path
                .clone()
                .unwrap_or_else(|| doc.file_name.clone());
            let out = welcome::list_row(
                ui,
                row_h,
                ("doc", idx),
                ListRowSpec {
                    icon: crate::chrome::recent_files::recent_file_icon(&doc.file_name),
                    label: &doc.file_name,
                    hint: &hint,
                    remove_hint: &t!("hint.title_bar.close"),
                    check_mark: active_doc == Some(idx),
                },
            );
            if out.clicked {
                *action = Some(WelcomeAction::SwitchDocument(idx));
                *close = true;
            } else if out.open_new {
                *action = Some(WelcomeAction::DetachDocument(idx));
                *close = true;
            } else if out.remove {
                *action = Some(WelcomeAction::CloseDocument(idx));
                *close = true;
            }
        }
        crate::widgets::menu::separator(ui);
        ui.add_space(crate::scaling::scaled_font(ui.ctx(), 8.0));
    }

    let body_h = welcome::welcome_body_height(ui.ctx(), recent.len());
    let body = ui
        .allocate_ui_with_layout(
            egui::vec2(ui.available_width(), body_h),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                let rect = ui.max_rect();
                welcome::welcome_body(ui, rect, recent, recent_times, profile)
            },
        )
        .inner;
    if let Some(a) = body {
        *action = Some(a);
        *close = true;
    }
}

/// 小节标题行（固定行高，与行同拍）。
fn section_header(ui: &mut egui::Ui, row_h: f32, text: &str) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), row_h),
        egui::Sense::hover(),
    );
    let h_pad = crate::widgets::menu::item_pad(ui.ctx(), row_h);
    let row = crate::ui_kit::layout::SlotRow::new()
        .fraction(1.0)
        .height(row_h)
        .padding(crate::ui_kit::layout::Padding {
            left: h_pad,
            right: h_pad,
            ..crate::ui_kit::layout::Padding::default()
        });
    row.show_in_rect(ui, rect, &[], |cells| {
        let Some(text_rect) = cells.slot_rect(0) else {
            return;
        };
        cells.painter().text(
            egui::pos2(text_rect.min.x, text_rect.center().y),
            egui::Align2::LEFT_CENTER,
            text,
            egui::FontId::proportional(crate::scaling::scaled_font(
                cells.ui_ref().ctx(),
                crate::theme::SMALL_FONT,
            )),
            crate::theme::text_label(),
        );
    });
}
