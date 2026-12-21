//! 程序内部模态弹窗统一外壳。
//!
//! 统一负责：居中、视口宽度夹紧、遮罩颜色（暗色 35% / 亮色 25%，不做模糊）、
//! 标题与关闭按钮、浮层底色与阴影、Esc / 点击背景关闭策略、AlertDialog 语义，
//! 以及在弹窗打开（及关闭当帧）期间广播输入封锁，防止快捷键与点击穿透到底层。
//!
//! 具体弹窗只负责内容、草稿与动作；不在这里集中管理业务状态。

use eframe::egui;
use rust_i18n::t;

use crate::ui_kit::controls;
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

/// 弹窗关闭方式。不同场景按语义选择，而不是由外壳统一假设。
#[derive(Clone, Copy, Debug)]
pub(crate) struct ModalDismiss {
    /// Esc 关闭（等价取消）。
    pub escape: bool,
    /// 点击遮罩关闭（等价取消）。
    pub backdrop: bool,
    /// 标题栏右上角显示关闭按钮。
    pub close_button: bool,
}

impl ModalDismiss {
    /// 普通可取消弹窗：Esc、点击背景、关闭按钮都按取消处理。
    pub const CANCEL: Self = Self {
        escape: true,
        backdrop: true,
        close_button: true,
    };
    /// 只能 Esc/关闭按钮退出，点击背景不关闭（错误提示等）。
    pub const ESC_ONLY: Self = Self {
        escape: true,
        backdrop: false,
        close_button: true,
    };
    /// 不可取消（执行过程 / 必须处理的故障）。
    pub const NONE: Self = Self {
        escape: false,
        backdrop: false,
        close_button: false,
    };
}

pub(crate) struct ModalOptions<'a> {
    pub id: egui::Id,
    pub title: &'a str,
    /// 逻辑像素宽度（会按视口夹紧，并随字体缩放）。
    pub width: f32,
    pub dismiss: ModalDismiss,
    /// 以 AlertDialog 语义和 assertive live region 暴露给读屏。
    pub alert: bool,
}

pub(crate) struct ModalOutcome<R> {
    pub inner: R,
    /// 本帧是否由 Esc / 点击背景 / 关闭按钮退出（不含内容区按钮动作）。
    pub dismissed: bool,
}

fn open_frame_id() -> egui::Id {
    egui::Id::unique("yinhe_internal_modal_open_frame")
}

/// 内部模态弹窗是否在本帧或上一帧打开（用于屏蔽底层指针与全局快捷键）。
///
/// 保留上一帧快照：点击遮罩关闭弹窗的那次点击不能穿透到底下的 PR/AR。
pub(crate) fn blocks_input(ctx: &egui::Context) -> bool {
    let now = ctx.cumulative_frame_nr();
    ctx.data(|d| {
        d.get_temp::<u64>(open_frame_id())
            .is_some_and(|frame| now <= frame.saturating_add(1))
    })
}

/// 遮罩颜色：暗色 35% / 亮色 25% 黑，保持层次但不过度压暗，不做背景模糊。
pub(crate) fn backdrop_color(dark: bool) -> egui::Color32 {
    egui::Color32::from_black_alpha(if dark { 89 } else { 64 })
}

/// 显示统一内部模态弹窗。
pub(crate) fn show<R>(
    ctx: &egui::Context,
    opts: ModalOptions<'_>,
    add_contents: impl FnOnce(&mut egui::Ui, &Tokens) -> R,
) -> ModalOutcome<R> {
    let now = ctx.cumulative_frame_nr();
    ctx.data_mut(|d| d.insert_temp(open_frame_id(), now));

    let dark = crate::theme::dark_mode();
    let tokens = Tokens::new(ctx, dark);
    let screen = ctx.input(|i| i.content_rect().size());
    let width = tokens
        .px(opts.width)
        .min((screen.x - tokens.px(96.0)).max(tokens.px(240.0)));
    let frame = egui::Frame::new()
        .fill(tokens.palette.surface)
        .corner_radius(egui::CornerRadius::same(tokens.px(14.0).round() as u8))
        .inner_margin(egui::Margin::same(tokens.px(20.0).round() as i8))
        .shadow(egui::Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: egui::Color32::from_black_alpha(if dark { 88 } else { 48 }),
        });

    let mut close_button_clicked = false;
    let modal = egui::Modal::new(opts.id.with("modal"))
        .backdrop_color(backdrop_color(dark))
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.allocate_ui_with_layout(
                egui::vec2(width, tokens.px(28.0)),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    let _ = typography::text_colored(
                        ui,
                        &tokens,
                        TypeStyle::InspectorTitle,
                        tokens.palette.text,
                        opts.title,
                    );
                    if opts.dismiss.close_button {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let name = t!("common.close").to_string();
                            let resp = controls::icon_button_sized(
                                ui,
                                &tokens,
                                egui_material_icons::icons::ICON_CLOSE,
                                &name,
                                false,
                                true,
                                24.0,
                            );
                            if resp.clicked() {
                                close_button_clicked = true;
                            }
                        });
                    }
                },
            );
            ui.add_space(tokens.px(10.0));
            add_contents(ui, &tokens)
        });

    let escape = modal.is_top_modal
        && !modal.any_popup_open
        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    let backdrop = modal.backdrop_response.clicked();
    let dismissed = (opts.dismiss.escape && escape)
        || (opts.dismiss.backdrop && backdrop)
        || (opts.dismiss.close_button && close_button_clicked);

    if opts.alert {
        modal.response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::AlertDialog, true, opts.title.to_owned())
        });
        ctx.accesskit_node_builder(modal.response.id, |node| {
            node.set_live(egui::accesskit::Live::Assertive);
        });
    }

    ModalOutcome {
        inner: modal.inner,
        dismissed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;

    #[derive(Default)]
    struct State {
        open: bool,
        dismissed: bool,
        backdrop_closed: bool,
        background_clicks: usize,
    }

    #[test]
    fn backdrop_click_closes_cancel_modal_and_does_not_pass_through() {
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(640.0, 420.0))
            .build_ui_state(
                |ui, st: &mut State| {
                    // 底层按钮铺满窗口：若模态点击穿透，它会被点中。
                    let bg = ui.allocate_response(ui.available_size(), egui::Sense::click());
                    if bg.clicked() {
                        st.background_clicks += 1;
                    }
                    if st.open {
                        let out = show(
                            ui.ctx(),
                            ModalOptions {
                                id: egui::Id::unique("modal_backdrop_test"),
                                title: "确认",
                                width: 360.0,
                                dismiss: ModalDismiss::CANCEL,
                                alert: true,
                            },
                            |ui, tokens| {
                                controls::button(
                                    ui,
                                    tokens,
                                    "确定",
                                    controls::ButtonKind::Primary,
                                    true,
                                );
                            },
                        );
                        if out.dismissed {
                            st.dismissed = true;
                            st.open = false;
                            st.backdrop_closed = true;
                        }
                    }
                },
                State {
                    open: true,
                    ..Default::default()
                },
            );
        h.run();
        h.run();
        h.get_by_role(egui::Role::AlertDialog);
        assert!(blocks_input(&h.ctx));
        // 点击左上角遮罩区域（弹窗居中，左上一定在外部）。
        crate::test_support::click_at(&mut h, egui::pos2(20.0, 20.0));
        h.step();
        assert!(h.state().dismissed, "点击背景应取消关闭");
        assert!(h.state().backdrop_closed);
        assert_eq!(h.state().background_clicks, 0, "点击背景不得穿透到底层");
        h.run();
        assert!(!blocks_input(&h.ctx), "弹窗关闭两帧后不再封锁输入");
    }

    #[test]
    fn escape_only_modal_ignores_backdrop_but_closes_on_escape() {
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(640.0, 420.0))
            .build_ui_state(
                |ui, st: &mut State| {
                    if st.open {
                        let out = show(
                            ui.ctx(),
                            ModalOptions {
                                id: egui::Id::unique("modal_escape_test"),
                                title: "错误",
                                width: 360.0,
                                dismiss: ModalDismiss::ESC_ONLY,
                                alert: true,
                            },
                            |ui, tokens| {
                                controls::button(
                                    ui,
                                    tokens,
                                    "确定",
                                    controls::ButtonKind::Primary,
                                    true,
                                );
                            },
                        );
                        if out.dismissed {
                            st.dismissed = true;
                            st.open = false;
                        }
                    }
                },
                State {
                    open: true,
                    ..Default::default()
                },
            );
        h.run();
        h.run();
        crate::test_support::click_at(&mut h, egui::pos2(20.0, 20.0));
        h.step();
        assert!(!h.state().dismissed, "ESC_ONLY 不允许点击背景关闭");
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(h.state().dismissed, "Esc 应关闭 ESC_ONLY 弹窗");
    }
}
