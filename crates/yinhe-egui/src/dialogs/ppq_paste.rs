//! 跨 PPQ 粘贴提示弹窗。
//!
//! 剪贴板记录了复制时的源工程 PPQ；粘贴到不同 PPQ 的工程时，先解释直接粘贴的
//! 后果，默认不自动换算，用户可选择保持原 tick 粘贴或取消后手动处理。

use std::sync::Arc;

use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::clipboard::{
    ClipboardContent, ClipboardPasteKind, PasteMode, PpqPasteMismatch,
};

use crate::ui_kit::controls::{self, ButtonKind};
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

/// 待确认的跨 PPQ 粘贴请求（弹窗显示期间冻结剪贴板快照与落点）。
#[derive(Clone)]
pub(crate) struct PendingPpqPaste {
    pub doc_id: u64,
    pub revision: u64,
    pub mode: PasteMode,
    pub clipboard: Arc<ClipboardContent>,
    pub mismatch: PpqPasteMismatch,
    /// 触发粘贴时的原始光标 tick（连续粘贴链的键）。
    pub cursor: f64,
    /// 实际落点（含连续粘贴偏移）。
    pub effective_cursor: f64,
}

fn trim_decimal(value: f64, digits: usize) -> String {
    let rounded = (value * 10f64.powi(digits as i32)).round() / 10f64.powi(digits as i32);
    if (rounded - rounded.round()).abs() < 1e-9 {
        format!("{}", rounded.round() as i64)
    } else {
        format!("{rounded:.digits$}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

/// 显示跨 PPQ 提示；`Some(true)` = 按原 tick 粘贴，`Some(false)` = 取消。
pub(crate) fn show(ctx: &egui::Context, mismatch: &PpqPasteMismatch) -> Option<bool> {
    let tokens = Tokens::new(ctx, crate::theme::dark_mode());
    let screen = ctx.input(|i| i.content_rect().size());
    let width = tokens
        .px(480.0)
        .min((screen.x - tokens.px(96.0)).max(tokens.px(260.0)));
    let title = t!("dialog.ppq_paste.title").to_string();
    let summary = t!(
        "dialog.ppq_paste.summary",
        source = mismatch.source_ppq,
        target = mismatch.target_ppq
    )
    .to_string();
    let content = match mismatch.kind {
        ClipboardPasteKind::Notes => t!("dialog.ppq_paste.notes", n = mismatch.count).to_string(),
        ClipboardPasteKind::Automation => {
            t!("dialog.ppq_paste.automation", n = mismatch.count).to_string()
        }
    };
    let span = mismatch.span_ticks();
    let src_beats = f64::from(span) / f64::from(mismatch.source_ppq.max(1));
    let dst_beats = f64::from(span) / f64::from(mismatch.target_ppq.max(1));
    let detail = t!(
        "dialog.ppq_paste.detail",
        content = content,
        min = mismatch.min_tick,
        max = mismatch.max_tick,
        span = span,
        src = trim_decimal(src_beats, 3),
        dst = trim_decimal(dst_beats, 3)
    )
    .to_string();
    let ratio = f64::from(mismatch.target_ppq) / f64::from(mismatch.source_ppq.max(1));
    let behavior = t!("dialog.ppq_paste.behavior", ratio = trim_decimal(ratio, 3)).to_string();
    let confirm_label = t!("dialog.ppq_paste.confirm").to_string();
    let cancel_label = t!("common.cancel").to_string();

    let mut choice = None;
    let modal = egui::Modal::new(egui::Id::unique("yinhe_ppq_paste_modal"))
        .frame(
            egui::Frame::new()
                .fill(tokens.palette.surface)
                .corner_radius(egui::CornerRadius::same(tokens.px(14.0).round() as u8))
                .inner_margin(egui::Margin::same(tokens.px(20.0).round() as i8)),
        )
        .show(ctx, |ui| {
            ui.set_width(width);
            let _ = typography::text_wrapped(
                ui,
                &tokens,
                TypeStyle::InspectorTitle,
                tokens.palette.text,
                &title,
                width,
            );
            ui.add_space(tokens.px(8.0));
            let _ = typography::text_wrapped(
                ui,
                &tokens,
                TypeStyle::Body,
                tokens.palette.text,
                &summary,
                width,
            );
            ui.add_space(tokens.px(6.0));
            let _ = typography::text_wrapped(
                ui,
                &tokens,
                TypeStyle::Body,
                tokens.palette.text_2,
                &detail,
                width,
            );
            ui.add_space(tokens.px(6.0));
            let _ = typography::text_wrapped(
                ui,
                &tokens,
                TypeStyle::Body,
                tokens.palette.text_2,
                &behavior,
                width,
            );
            ui.add_space(tokens.px(20.0));
            ui.allocate_ui_with_layout(
                egui::vec2(width, crate::widgets::control::h(ctx)),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = tokens.px(8.0);
                    let confirm =
                        controls::button(ui, &tokens, &confirm_label, ButtonKind::Primary, true);
                    let cancel =
                        controls::button(ui, &tokens, &cancel_label, ButtonKind::Ghost, true);
                    if confirm.clicked() {
                        choice = Some(true);
                    }
                    if cancel.clicked() {
                        choice = Some(false);
                    }
                    // 默认行为不换算，但不应让 Enter 轻易把片段按错误 tick 粘入。
                    if !confirm.has_focus() && !cancel.has_focus() {
                        cancel.request_focus();
                    }
                },
            );
        });

    modal
        .response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::AlertDialog, true, title.clone()));
    ctx.accesskit_node_builder(modal.response.id, |node| {
        node.set_live(egui::accesskit::Live::Assertive);
    });

    choice.or_else(|| {
        (modal.should_close() || ctx.input(|i| i.key_pressed(egui::Key::Escape))).then_some(false)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;

    fn sample_mismatch() -> PpqPasteMismatch {
        PpqPasteMismatch {
            source_ppq: 480,
            target_ppq: 960,
            kind: ClipboardPasteKind::Notes,
            count: 3,
            min_tick: 480,
            max_tick: 1200,
            has_duration: true,
        }
    }

    fn harness() -> egui_kittest::Harness<'static, Option<bool>> {
        let mismatch = sample_mismatch();
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(900.0, 600.0))
            .build_ui_state(
                move |ui, result: &mut Option<bool>| {
                    if result.is_none()
                        && let Some(v) = show(ui.ctx(), &mismatch)
                    {
                        *result = Some(v);
                    }
                },
                None,
            );
        h.step();
        h.step();
        h
    }

    #[test]
    fn ppq_paste_modal_focuses_cancel_and_confirms_original_ticks() {
        let mut h = harness();
        h.get_by_role(egui::Role::AlertDialog);
        let cancel_label = t!("common.cancel").to_string();
        let cancel = h
            .query_by_label(cancel_label.as_str())
            .expect("应有取消按钮");
        assert!(
            cancel.is_focused(),
            "默认焦点应在取消，避免误按 Enter 原样粘贴"
        );
        let confirm_label = t!("dialog.ppq_paste.confirm").to_string();
        let confirm = h
            .query_by_label(confirm_label.as_str())
            .expect("应有保持原 tick 粘贴按钮")
            .rect()
            .center();
        crate::test_support::click_at(&mut h, confirm);
        h.step();
        assert_eq!(*h.state(), Some(true));
    }

    #[test]
    fn ppq_paste_modal_cancel_returns_false() {
        let mut h = harness();
        let cancel_label = t!("common.cancel").to_string();
        let cancel = h
            .query_by_label(cancel_label.as_str())
            .expect("应有取消按钮")
            .rect()
            .center();
        crate::test_support::click_at(&mut h, cancel);
        h.step();
        assert_eq!(*h.state(), Some(false));
    }
}
