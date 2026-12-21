//! 程序内部模态弹窗统一外壳。
//!
//! 统一负责：居中、视口宽度夹紧、遮罩颜色（暗色 35% / 亮色 25%，不做模糊）、
//! 标题与关闭按钮、浮层底色与阴影、Esc / 点击背景关闭策略、AlertDialog 语义，
//! 以及在弹窗打开（及关闭当帧）期间广播输入封锁，防止快捷键与点击穿透到底层。
//!
//! 具体弹窗只负责内容、草稿与动作；不在这里集中管理业务状态。

use std::collections::BTreeMap;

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

/// 模态封锁范围。
///
/// - `Viewport`：只封锁所属窗口（例如浮动 AR 的新建音轨弹窗不会拦住主窗口）；
/// - `Application`：全局错误 / 未保存确认等必须跨所有窗口封锁输入。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ModalScope {
    Viewport,
    Application,
}

pub(crate) struct ModalOptions<'a> {
    pub id: egui::Id,
    pub title: &'a str,
    /// 逻辑像素宽度（会按视口夹紧，并随字体缩放）。
    pub width: f32,
    pub dismiss: ModalDismiss,
    /// 以 AlertDialog 语义和 assertive live region 暴露给读屏。
    pub alert: bool,
    /// 默认 `Viewport`；全局错误、未保存确认使用 `Application`。
    pub scope: ModalScope,
    /// 绑定的文档身份（None = 不绑定文档，供应用级弹窗或纯工具弹窗使用）。
    pub doc_id: Option<u64>,
}

pub(crate) struct ModalOutcome<R> {
    pub inner: R,
    /// 本帧是否由 Esc / 点击背景 / 关闭按钮退出（不含内容区按钮动作）。
    pub dismissed: bool,
}

#[derive(Clone, Debug)]
struct ModalSlot {
    id: egui::Id,
    frame: u64,
    doc_id: Option<u64>,
}

#[derive(Clone, Default)]
struct ModalRegistry {
    /// 每个视口当前的主模态；同一窗口同一时间只允许一个。
    slots: BTreeMap<egui::ViewportId, ModalSlot>,
    /// 应用级封锁（错误弹窗、未保存确认等）；即使显示在另一视口也锁住全部窗口。
    global_locks: BTreeMap<u64, u64>,
}

fn registry_id() -> egui::Id {
    egui::Id::unique("yinhe_internal_modal_registry")
}

fn slot_live(frame: u64, now: u64) -> bool {
    now <= frame.saturating_add(1)
}

fn cleanup_registry(reg: &mut ModalRegistry, now: u64) {
    reg.slots.retain(|_, slot| slot_live(slot.frame, now));
    reg.global_locks.retain(|_, frame| slot_live(*frame, now));
}

fn has_live_application_lock(reg: &ModalRegistry, now: u64) -> bool {
    reg.global_locks
        .values()
        .any(|&frame| slot_live(frame, now))
}

/// 为应用级窗口（如独立的未保存确认 viewport）登记封锁。
/// 需在窗口显示期间每帧调用；不调用后最多保留 1 帧以吞掉关闭点击。
pub(crate) fn lock_application(ctx: &egui::Context, id: egui::Id) {
    let now = ctx.cumulative_frame_nr();
    ctx.data_mut(|d| {
        let reg = d.get_temp_mut_or_default::<ModalRegistry>(registry_id());
        cleanup_registry(reg, now);
        reg.global_locks.insert(id.value(), now);
    });
}

/// 任一视口当前是否有内部模态打开（用于暂停 macOS 原生菜单加速键）。
pub(crate) fn any_modal_open(ctx: &egui::Context) -> bool {
    let now = ctx.cumulative_frame_nr();
    ctx.data(|d| {
        d.get_temp::<ModalRegistry>(registry_id())
            .is_some_and(|reg| {
                has_live_application_lock(&reg, now)
                    || reg.slots.values().any(|slot| slot_live(slot.frame, now))
            })
    })
}

/// 当前视口主模态绑定的文档身份（没有则 None）。
pub(crate) fn active_modal_doc(ctx: &egui::Context) -> Option<u64> {
    let now = ctx.cumulative_frame_nr();
    let vp = ctx.viewport_id();
    ctx.data(|d| {
        d.get_temp::<ModalRegistry>(registry_id())
            .and_then(|reg| reg.slots.get(&vp).cloned())
            .filter(|slot| slot_live(slot.frame, now))
            .and_then(|slot| slot.doc_id)
    })
}

/// 内部模态弹窗是否封锁当前视口输入。
///
/// 普通业务弹窗只封锁所属视口；应用级封锁（错误/未保存确认）封锁所有视口。
/// 上一帧快照保留到下一帧，点击遮罩关闭弹窗的那次点击不会穿透到底层 PR/AR。
pub(crate) fn blocks_input(ctx: &egui::Context) -> bool {
    let now = ctx.cumulative_frame_nr();
    let vp = ctx.viewport_id();
    ctx.data(|d| {
        d.get_temp::<ModalRegistry>(registry_id())
            .is_some_and(|reg| {
                has_live_application_lock(&reg, now)
                    || reg
                        .slots
                        .get(&vp)
                        .is_some_and(|slot| slot_live(slot.frame, now))
            })
    })
}

fn claim_modal(ctx: &egui::Context, opts: &ModalOptions<'_>) -> bool {
    let now = ctx.cumulative_frame_nr();
    let vp = ctx.viewport_id();
    ctx.data_mut(|d| {
        let reg = d.get_temp_mut_or_default::<ModalRegistry>(registry_id());
        cleanup_registry(reg, now);
        if opts.scope == ModalScope::Viewport && has_live_application_lock(reg, now) {
            return false;
        }
        if opts.scope == ModalScope::Viewport
            && let Some(slot) = reg.slots.get(&vp)
            && slot.id != opts.id
        {
            return false;
        }
        reg.slots.insert(
            vp,
            ModalSlot {
                id: opts.id,
                frame: now,
                doc_id: opts.doc_id,
            },
        );
        if opts.scope == ModalScope::Application {
            reg.global_locks.insert(opts.id.value(), now);
        }
        true
    })
}

/// 释放当前视口的主模态（以及它注册的应用级封锁）。
/// 内容区按钮关闭弹窗时调用；Esc/遮罩关闭由 `show` 自动释放。
pub(crate) fn release_current(ctx: &egui::Context) {
    release_viewport(ctx, ctx.viewport_id());
}

/// 释放指定视口的主模态（浮动窗口关闭/收回时调用）。
pub(crate) fn release_viewport(ctx: &egui::Context, vp: egui::ViewportId) {
    ctx.data_mut(|d| {
        let reg = d.get_temp_mut_or_default::<ModalRegistry>(registry_id());
        if let Some(slot) = reg.slots.remove(&vp) {
            reg.global_locks.remove(&slot.id.value());
        }
    });
}

/// 模态弹窗底部标准按钮行：右对齐主按钮 + 取消按钮（无额外底色，贴合浮层表面）。
/// 返回 `(cancel_clicked, primary_clicked)`。
pub(crate) fn footer_buttons(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    primary_label: &str,
    cancel_label: &str,
    primary_enabled: bool,
) -> (bool, bool) {
    let width = ui.available_width().max(1.0);
    let mut cancel_clicked = false;
    let mut primary_clicked = false;
    ui.add_space(tokens.px(14.0));
    ui.allocate_ui_with_layout(
        egui::vec2(width, tokens.px(32.0)),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = tokens.px(8.0);
            let primary = controls::button(
                ui,
                tokens,
                primary_label,
                controls::ButtonKind::Primary,
                primary_enabled,
            );
            let cancel =
                controls::button(ui, tokens, cancel_label, controls::ButtonKind::Ghost, true);
            primary_clicked = primary.clicked();
            cancel_clicked = cancel.clicked();
        },
    );
    (cancel_clicked, primary_clicked)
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
) -> Option<ModalOutcome<R>> {
    if !claim_modal(ctx, &opts) {
        return None;
    }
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
            let header_h = tokens.px(28.0);
            ui.allocate_ui_with_layout(
                egui::vec2(width, header_h),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    // 长翻译标题按可用宽度截断，保证不挤压/覆盖关闭按钮。
                    let gap = ui.spacing().item_spacing.x;
                    let close_space = if opts.dismiss.close_button {
                        tokens.px(24.0) + gap
                    } else {
                        0.0
                    };
                    let title_w = (width - close_space).max(1.0);
                    let galley = typography::layout_truncated(
                        ui.painter(),
                        &tokens,
                        TypeStyle::InspectorTitle,
                        tokens.palette.text,
                        opts.title,
                        title_w,
                    );
                    let (title_rect, _) =
                        ui.allocate_exact_size(egui::vec2(title_w, header_h), egui::Sense::hover());
                    ui.painter().galley(
                        egui::pos2(
                            title_rect.min.x,
                            title_rect.center().y - galley.size().y * 0.5,
                        ),
                        galley,
                        tokens.palette.text,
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

    if dismissed {
        release_current(ctx);
    }
    Some(ModalOutcome {
        inner: modal.inner,
        dismissed,
    })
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
                                scope: ModalScope::Viewport,
                                doc_id: None,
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
                        if out.is_some_and(|out| out.dismissed) {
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
                                scope: ModalScope::Viewport,
                                doc_id: None,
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
                        if out.is_some_and(|out| out.dismissed) {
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
    fn viewport_input(vp: egui::ViewportId) -> egui::RawInput {
        let mut raw = egui::RawInput {
            viewport_id: vp,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(640.0, 420.0),
            )),
            ..Default::default()
        };
        let info = egui::ViewportInfo {
            native_pixels_per_point: Some(1.0),
            inner_rect: raw.screen_rect,
            ..Default::default()
        };
        raw.viewports.insert(vp, info);
        raw
    }

    fn opts(id: &'static str, scope: ModalScope, doc_id: Option<u64>) -> ModalOptions<'static> {
        ModalOptions {
            id: egui::Id::unique(id),
            title: "标题",
            width: 320.0,
            dismiss: ModalDismiss::CANCEL,
            alert: false,
            scope,
            doc_id,
        }
    }

    #[test]
    fn one_main_modal_per_viewport_and_doc_identity_is_recorded() {
        let ctx = egui::Context::default();
        let out = ctx.run_ui(viewport_input(egui::ViewportId::ROOT), |ui| {
            assert!(
                show(
                    ui.ctx(),
                    opts("main_modal_a", ModalScope::Viewport, Some(42)),
                    |_, _| {}
                )
                .is_some()
            );
            assert!(active_modal_doc(ui.ctx()) == Some(42));
            assert!(
                show(
                    ui.ctx(),
                    opts("main_modal_b", ModalScope::Viewport, Some(42)),
                    |_, _| {}
                )
                .is_none(),
                "同一窗口同一时间只渲染一个主要模态"
            );
            assert!(blocks_input(ui.ctx()));
            // 关闭业务模态后，下一帧可正常打开另一模态。
            release_current(ui.ctx());
        });
        out.drop_without_applying_deltas();
        let out = ctx.run_ui(viewport_input(egui::ViewportId::ROOT), |ui| {
            assert!(!blocks_input(ui.ctx()));
            assert!(
                show(
                    ui.ctx(),
                    opts("main_modal_b", ModalScope::Viewport, None),
                    |_, _| {}
                )
                .is_some()
            );
        });
        out.drop_without_applying_deltas();
    }

    #[test]
    fn viewport_modal_does_not_block_other_viewport_but_application_modal_does() {
        let ctx = egui::Context::default();
        let floating = egui::ViewportId::from_hash_of("float_test_viewport");
        let out = ctx.run_ui(viewport_input(egui::ViewportId::ROOT), |ui| {
            assert!(
                show(
                    ui.ctx(),
                    opts("root_only_modal", ModalScope::Viewport, None),
                    |_, _| {}
                )
                .is_some()
            );
        });
        out.drop_without_applying_deltas();
        let out = ctx.run_ui(viewport_input(floating), |ui| {
            assert!(
                !blocks_input(ui.ctx()),
                "普通业务模态只封锁所属窗口，不封锁其他浮动窗口"
            );
            assert!(
                show(
                    ui.ctx(),
                    opts("floating_modal", ModalScope::Viewport, None),
                    |_, _| {}
                )
                .is_some(),
                "另一窗口可拥有自己的主要模态"
            );
        });
        out.drop_without_applying_deltas();

        // 应用级错误模态抢占并封锁所有窗口。
        let out = ctx.run_ui(viewport_input(egui::ViewportId::ROOT), |ui| {
            assert!(
                show(
                    ui.ctx(),
                    opts("global_error_modal", ModalScope::Application, None),
                    |_, _| {}
                )
                .is_some()
            );
        });
        out.drop_without_applying_deltas();
        let out = ctx.run_ui(viewport_input(floating), |ui| {
            assert!(blocks_input(ui.ctx()), "应用级封锁必须覆盖浮动窗口");
            assert!(
                show(
                    ui.ctx(),
                    opts("floating_modal_2", ModalScope::Viewport, None),
                    |_, _| {}
                )
                .is_none(),
                "应用级封锁期间业务弹窗保持挂起、不得渲染"
            );
        });
        out.drop_without_applying_deltas();
    }

    #[test]
    fn unsaved_dialog_registers_application_lock_for_independent_viewport() {
        let ctx = egui::Context::default();
        let floating = egui::ViewportId::from_hash_of("float_unsaved_test");
        let lock_id = egui::Id::unique("unsaved_external_lock");
        let out = ctx.run_ui(viewport_input(egui::ViewportId::ROOT), |ui| {
            lock_application(ui.ctx(), lock_id);
            assert!(blocks_input(ui.ctx()));
        });
        out.drop_without_applying_deltas();
        let out = ctx.run_ui(viewport_input(floating), |ui| {
            assert!(blocks_input(ui.ctx()));
            assert!(
                show(
                    ui.ctx(),
                    opts("unsaved_blocked_modal", ModalScope::Viewport, None),
                    |_, _| {}
                )
                .is_none()
            );
        });
        out.drop_without_applying_deltas();
    }
    struct PreemptState {
        business_open: bool,
        error_open: bool,
        draft: i32,
        business_renders: usize,
    }

    #[test]
    fn application_error_preempts_business_modal_and_restores_draft() {
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(640.0, 420.0))
            .build_ui_state(
                |ui, st: &mut PreemptState| {
                    if st.error_open
                        && show(
                            ui.ctx(),
                            ModalOptions {
                                id: egui::Id::unique("preempt_error"),
                                title: "错误",
                                width: 360.0,
                                dismiss: ModalDismiss::CANCEL,
                                alert: true,
                                scope: ModalScope::Application,
                                doc_id: None,
                            },
                            |_, _| {},
                        )
                        .is_none()
                    {
                        return;
                    }
                    if st.business_open
                        && let Some(_out) = show(
                            ui.ctx(),
                            ModalOptions {
                                id: egui::Id::unique("preempt_business"),
                                title: "业务弹窗",
                                width: 360.0,
                                dismiss: ModalDismiss::CANCEL,
                                alert: false,
                                scope: ModalScope::Viewport,
                                doc_id: Some(7),
                            },
                            |_, _| {
                                st.business_renders += 1;
                            },
                        )
                    {
                        // 草稿保留在状态对象里，模态只读不改。
                    }
                },
                PreemptState {
                    business_open: true,
                    error_open: false,
                    draft: 9,
                    business_renders: 0,
                },
            );
        h.run();
        assert!(h.state().business_renders > 0);
        let before = h.state().business_renders;
        assert_eq!(h.state().draft, 9);

        // 异步错误抢占：业务弹窗本帧不渲染，草稿仍在原状态对象中。
        h.state_mut().error_open = true;
        h.run();
        h.run();
        assert_eq!(h.state().business_renders, before, "错误打开时业务模态挂起");
        assert_eq!(h.state().draft, 9, "草稿不得被错误弹窗清掉");

        // 错误关闭后，业务弹窗恢复渲染。
        h.state_mut().error_open = false;
        h.run();
        h.run();
        h.run();
        assert!(
            h.state().business_renders > before,
            "错误关闭后业务模态应恢复渲染"
        );
        assert_eq!(h.state().draft, 9);
    }
}
