//! 历史记录面板：列出撤销/重做栈里的每一步操作。
//!
//! 直接读取 `UndoStack` 的标签（`undo_labels` / `redo_labels`），最新操作在
//! 最上方。点击任意行可跳到该步骤之后；future 保留，之后再编辑才覆盖。

use eframe::egui;

use yinhe_editor_core::document::Document;

/// 标签 key（如 "undo.add_note"）→ 本地化文案；已是纯文本则原样返回。
fn label_text(label: &str) -> String {
    let text = rust_i18n::t!(label).to_string();
    // rust_i18n 未命中时返回 key 本身；避免显示生僻 key。
    text
}

/// 显示历史记录列表。返回被点击行的目标撤销栈长度（None = 本帧未点击）。
///
/// 列表顺序：最上方 = 最远的 future，向下到当前状态，再向下到最早的 past。
/// 点击任意行会跳到“该步骤完成之后”的状态，future 保留，可继续点其它行。
pub(crate) fn show(ui: &mut egui::Ui, doc: &Document) -> Option<usize> {
    crate::widgets::hint::region_hint(ui, rust_i18n::t!("hint.panel.history"));
    let past = doc.undo_labels();
    let future = doc.redo_labels();
    let past_len = past.len();

    // 历史记录永远不为空：初始状态「开始」也是第 001 步。
    let step_label = |step: usize, text: &str| format!("{step:03} {text}");
    let mut target = None;
    let row_h = crate::right_panel::panel_ui::list_row_h(ui.ctx());
    crate::right_panel::panel_ui::row_card(ui, |ui| {
        crate::widgets::scroll::rows_scroll(ui, "history_scroll", row_h, None, |ui| {
            // future 栈索引 0 = 最远未来；越靠上越远。
            for (i, label) in future.iter().enumerate() {
                let row_target = past_len + (future.len() - i);
                if draw_row(
                    ui,
                    &step_label(row_target + 1, &label_text(label)),
                    true,
                    false,
                )
                .clicked()
                {
                    target = Some(row_target);
                }
            }
            // past 最新在最上方；当前状态 = past 的最后一项。
            for (i, label) in past.iter().enumerate().rev() {
                let is_current = i + 1 == past_len;
                if draw_row(
                    ui,
                    &step_label(i + 2, &label_text(label)),
                    false,
                    is_current,
                )
                .clicked()
                {
                    target = Some(i + 1);
                }
            }
            // 最早状态：可直接回到所有操作之前（永远显示，编号 001）。
            let start = step_label(1, rust_i18n::t!("history.start").as_ref());
            if draw_row(ui, &start, false, past.is_empty()).clicked() {
                target = Some(0);
            }
        });
    });
    target
}

fn draw_row(ui: &mut egui::Ui, text: &str, dimmed: bool, current: bool) -> egui::Response {
    let color = if current {
        crate::theme::text_bright()
    } else if dimmed {
        crate::theme::text_secondary()
    } else {
        crate::theme::text_primary()
    };
    let row_h = crate::right_panel::panel_ui::list_row_h(ui.ctx());
    crate::right_panel::panel_ui::selectable_row(ui, current, row_h, |ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if current {
                let pill_h = crate::scaling::scaled_font(ui.ctx(), 20.0);
                crate::right_panel::panel_ui::pill(
                    ui,
                    rust_i18n::t!("panel.history.current").as_ref(),
                    pill_h,
                );
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(text)
                            .size(crate::scaling::scaled_font(
                                ui.ctx(),
                                crate::theme::BODY_FONT,
                            ))
                            .color(color),
                    )
                    .truncate(),
                );
            });
        });
    })
    .on_hover_text(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;

    fn run_harness<'a>(doc: &'a Document) -> egui_kittest::Harness<'a, ()> {
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(340.0, 600.0))
            .build_ui(|ui| {
                show(ui, doc);
            });
        h.run();
        h
    }

    #[test]
    fn history_always_shows_numbered_start() {
        let mut doc = yinhe_test_helpers::make_test_document();
        let start = format!("001 {}", rust_i18n::t!("history.start"));
        let h = run_harness(&doc);
        assert!(
            h.query_all_by_label(&start).next().is_some(),
            "无历史时也应显示 001 开始"
        );
        drop(h);

        yinhe_editor_core::history::begin_edit(&mut doc.edit.pending_edits, 1, "old");
        yinhe_editor_core::history::commit_track_name(&mut doc, 1, 0, "renamed");
        let h = run_harness(&doc);
        assert!(
            h.query_all_by_label(&start).next().is_some(),
            "有历史时开始仍为 001"
        );
        assert!(
            h.query_all_by_label_contains("002 ").next().is_some(),
            "第一步操作应编号为 002"
        );
    }
}
