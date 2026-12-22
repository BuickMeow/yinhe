//! 走带/卷帘事件行显示矩阵：低频的全局配置入口，一次看到两个视图各自显示了哪些事件。
//!
//! 每一行两列复选框相互独立：左列只改走带视图的行可见性，右列只改卷帘视图的
//! 行可见性。布局几何全部由父级 [`SlotRow`] 一次性分好，标签与表头不再靠
//! 嵌套 `horizontal` 自行累加宽度。

use eframe::egui;
use rust_i18n::t;

use yinhe_types::{EventRowKind, EventRowsState};

use crate::ui_kit::layout::{Padding, SlotRow};

#[derive(Default)]
pub(crate) struct EventMatrixOutcome {
    pub event_rows_ar: Option<EventRowsState>,
    pub event_rows_pr: Option<EventRowsState>,
}

/// 在图标按钮下方展开事件显示矩阵。`ar` / `pr` 来自当前文档只读状态；
/// 变更通过返回值交给主循环写回文档。
pub(crate) fn show_menu(
    ui: &mut egui::Ui,
    button: &egui::Response,
    ar: &EventRowsState,
    pr: &EventRowsState,
) -> EventMatrixOutcome {
    let tokens = crate::ui_kit::tokens::Tokens::active(ui.ctx());
    let width = crate::widgets::popup::clamp_width(ui.ctx(), 236.0 * tokens.factor);
    let row_h = crate::widgets::control::h(ui.ctx());
    let col_w = tokens.px(58.0);
    let gap = tokens.px(8.0);
    let pad_x = tokens.px(10.0);
    let title_ar = t!("sel.pos_ar").to_string();
    let title_pr = t!("sel.pos_pr").to_string();
    let row = SlotRow::new()
        .fraction(1.0)
        .fixed(col_w)
        .fixed(col_w)
        .gap(gap)
        .height(row_h)
        .padding(Padding {
            left: pad_x,
            right: pad_x,
            top: 0.0,
            bottom: 0.0,
        });
    let centered = egui::Layout::centered_and_justified(egui::Direction::LeftToRight);
    let mut outcome = EventMatrixOutcome::default();
    let mut new_ar = ar.clone();
    let mut new_pr = pr.clone();
    let mut ar_changed = false;
    let mut pr_changed = false;

    egui::Popup::from_toggle_button_response(button)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .width(width)
        .show(|ui| {
            crate::widgets::popup::fit_width(ui, width);
            crate::widgets::menu::popup_scroll(ui, ("event_matrix_scroll", button.id), |ui| {
                let inner_w = (width - tokens.px(16.0)).max(1.0);
                ui.set_width(inner_w);
                // 表头与数据行共用同一份 SlotRow 列几何，列中心严格对齐。
                row.show(ui, &[], |cells| {
                    cells.child(1, centered, |ui| {
                        ui.label(
                            egui::RichText::new(&title_ar)
                                .size(crate::theme::SMALL_LABEL_FONT)
                                .color(crate::theme::text_secondary()),
                        );
                    });
                    cells.child(2, centered, |ui| {
                        ui.label(
                            egui::RichText::new(&title_pr)
                                .size(crate::theme::SMALL_LABEL_FONT)
                                .color(crate::theme::text_secondary()),
                        );
                    });
                });
                for kind in EventRowKind::ALL {
                    row.show(ui, &[], |cells| {
                        cells.child_centered(0, |ui| {
                            ui.label(kind.label());
                        });
                        for (slot, is_pr, changed, state) in [
                            (1usize, false, &mut ar_changed, &mut new_ar),
                            (2usize, true, &mut pr_changed, &mut new_pr),
                        ] {
                            cells.child(slot, centered, |ui| {
                                let mut visible = state.is_visible(kind);
                                let was = visible;
                                let resp = crate::ui_kit::controls::checkbox(
                                    ui,
                                    &tokens,
                                    &mut visible,
                                    "",
                                    true,
                                );
                                crate::widgets::a11y::name_checkbox(
                                    &resp,
                                    format!(
                                        "{} {}",
                                        kind.label(),
                                        if is_pr { &title_pr } else { &title_ar }
                                    ),
                                    visible,
                                );
                                if visible != was {
                                    state.set_visible(kind, visible);
                                    *changed = true;
                                }
                            });
                        }
                    });
                }
            });
        });

    if ar_changed {
        outcome.event_rows_ar = Some(new_ar);
    }
    if pr_changed {
        outcome.event_rows_pr = Some(new_pr);
    }
    outcome
}
