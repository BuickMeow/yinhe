//! AR/PR 事件行显示矩阵：低频的全局配置入口，一次看到两个视图各自显示了哪些事件。
//!
//! `LOOP` 的唯一数据源是走带循环开关，因此两列联动；其余行 AR/PR 各自独立。

use eframe::egui;

use yinhe_types::{EventRowKind, EventRowsState};

#[derive(Default)]
pub(crate) struct EventMatrixOutcome {
    pub event_rows_ar: Option<EventRowsState>,
    pub event_rows_pr: Option<EventRowsState>,
    pub loop_enabled: Option<bool>,
}

/// 在图标按钮下方展开事件显示矩阵。`ar` / `pr` 来自当前文档只读状态；
/// 变更通过返回值交给主循环写回文档。
pub(crate) fn show_menu(
    ui: &mut egui::Ui,
    button: &egui::Response,
    ar: &EventRowsState,
    pr: &EventRowsState,
    loop_enabled: bool,
) -> EventMatrixOutcome {
    let tokens = crate::ui_kit::tokens::Tokens::active(ui.ctx());
    let width = crate::widgets::popup::clamp_width(ui.ctx(), 208.0 * tokens.factor);
    let row_h = crate::widgets::control::h(ui.ctx());
    let label_w = 74.0 * tokens.factor;
    let col_w = 48.0 * tokens.factor;
    let mut outcome = EventMatrixOutcome::default();
    let mut new_ar = ar.clone();
    let mut new_pr = pr.clone();
    let mut new_loop = loop_enabled;
    let mut ar_changed = false;
    let mut pr_changed = false;
    let mut loop_changed = false;

    egui::Popup::from_toggle_button_response(button)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .width(width)
        .show(|ui| {
            crate::widgets::popup::fit_width(ui, width);
            crate::widgets::menu::popup_scroll(ui, ("event_matrix_scroll", button.id), |ui| {
                ui.set_width(width - 16.0);
                ui.horizontal(|ui| {
                    ui.add_space(4.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(label_w, row_h),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.label(egui::RichText::new("").size(crate::theme::SMALL_LABEL_FONT));
                        },
                    );
                    for title in ["AR", "PR"] {
                        ui.allocate_ui_with_layout(
                            egui::vec2(col_w, row_h),
                            egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                            |ui| {
                                ui.label(
                                    egui::RichText::new(title)
                                        .size(crate::theme::SMALL_LABEL_FONT)
                                        .color(crate::theme::text_secondary()),
                                );
                            },
                        );
                    }
                });
                for kind in EventRowKind::ALL {
                    ui.horizontal(|ui| {
                        ui.add_space(4.0);
                        ui.allocate_ui_with_layout(
                            egui::vec2(label_w, row_h),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.label(kind.label());
                            },
                        );
                        for (is_pr, changed, state) in [
                            (false, &mut ar_changed, &mut new_ar),
                            (true, &mut pr_changed, &mut new_pr),
                        ] {
                            ui.allocate_ui_with_layout(
                                egui::vec2(col_w, row_h),
                                egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                                |ui| {
                                    let mut visible = if kind == EventRowKind::Loop {
                                        new_loop
                                    } else {
                                        state.is_visible(kind)
                                    };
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
                                            if is_pr { "PR" } else { "AR" }
                                        ),
                                        visible,
                                    );
                                    if visible != was {
                                        if kind == EventRowKind::Loop {
                                            new_loop = visible;
                                            loop_changed = true;
                                        } else {
                                            state.set_visible(kind, visible);
                                            *changed = true;
                                        }
                                    }
                                },
                            );
                        }
                    });
                }
            });
        });

    if loop_changed {
        outcome.loop_enabled = Some(new_loop);
    }
    if ar_changed {
        outcome.event_rows_ar = Some(new_ar);
    }
    if pr_changed {
        outcome.event_rows_pr = Some(new_pr);
    }
    outcome
}
