//! 程序内部模态弹窗统一外壳。
//!
//! 统一负责：三段式布局（固定居中标题、可滚动正文、固定底部操作区）、
//! 按父窗口可用宽高夹紧、岛式底色/圆角/轻阴影、遮罩颜色（暗色 35% /
//! 亮色 25%，不做模糊）、Esc / 点击背景关闭策略、AlertDialog 语义，
//! 以及在弹窗打开（及关闭当帧）期间广播输入封锁，防止快捷键与点击穿透到底层。
//!
//! 具体弹窗只负责内容、草稿与动作；不在这里集中管理业务状态或猜测屏幕高度。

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
    /// 本帧被点击的底栏按钮索引（按 `ModalFooter::buttons` 顺序）。
    pub footer_clicked: Option<usize>,
}

/// 模态底栏按钮描述：由外壳统一排版、换行与绘制，弹窗只传语义。
#[derive(Clone, Debug)]
pub(crate) struct ModalButton {
    pub label: String,
    pub kind: controls::ButtonKind,
    pub enabled: bool,
    /// 固定逻辑像素宽度；None 按文字自然宽度（最小 76）。
    pub width: Option<f32>,
}

impl ModalButton {
    pub(crate) fn new(label: impl Into<String>, kind: controls::ButtonKind) -> Self {
        Self {
            label: label.into(),
            kind,
            enabled: true,
            width: None,
        }
    }

    pub(crate) fn primary(label: impl Into<String>) -> Self {
        Self::new(label, controls::ButtonKind::Primary)
    }

    pub(crate) fn ghost(label: impl Into<String>) -> Self {
        Self::new(label, controls::ButtonKind::Ghost)
    }

    pub(crate) fn danger(label: impl Into<String>) -> Self {
        Self::new(label, controls::ButtonKind::Danger)
    }

    pub(crate) fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub(crate) fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }
}

/// 模态底栏操作区。按钮按从左到右的逻辑顺序给出；壳内贴右排版，
/// 宽度不足时按此顺序换行，每行仍贴右，主按钮保持在最右/最下。
#[derive(Clone, Debug)]
pub(crate) struct ModalFooter {
    pub buttons: Vec<ModalButton>,
    /// 若底栏按钮均无焦点时默认聚焦的按钮索引。
    pub default_focus: Option<usize>,
}

impl ModalFooter {
    pub(crate) fn new(buttons: Vec<ModalButton>) -> Self {
        Self {
            buttons,
            default_focus: None,
        }
    }

    /// 标准「取消 / 主操作」两键：左取消、右主动作。
    pub(crate) fn cancel_primary(
        cancel_label: impl Into<String>,
        primary_label: impl Into<String>,
        primary_enabled: bool,
    ) -> Self {
        Self::new(vec![
            ModalButton::ghost(cancel_label),
            ModalButton::primary(primary_label).enabled(primary_enabled),
        ])
    }

    pub(crate) fn focus(mut self, index: usize) -> Self {
        self.default_focus = Some(index);
        self
    }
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

/// 遮罩颜色：暗色 35% / 亮色 25% 黑，保持层次但不过度压暗，不做背景模糊。
pub(crate) fn backdrop_color(dark: bool) -> egui::Color32 {
    egui::Color32::from_black_alpha(if dark { 89 } else { 64 })
}

struct FooterLayout {
    rows: Vec<Vec<usize>>,
    widths: Vec<f32>,
    button_gap: f32,
    row_gap: f32,
    row_h: f32,
    height: f32,
}

impl FooterLayout {
    fn compute(ui: &egui::Ui, tokens: &Tokens, content_width: f32, footer: &ModalFooter) -> Self {
        let button_gap = tokens.px(8.0);
        let row_gap = tokens.px(8.0);
        let row_h = crate::widgets::control::h(ui.ctx());
        let widths: Vec<f32> = footer
            .buttons
            .iter()
            .map(|b| controls::normal_button_width(ui, tokens, &b.label, b.width))
            .collect();
        let mut rows: Vec<Vec<usize>> = Vec::new();
        let mut row: Vec<usize> = Vec::new();
        let mut row_w = 0.0f32;
        for (index, &w) in widths.iter().enumerate() {
            let extra = if row.is_empty() { w } else { button_gap + w };
            if !row.is_empty() && row_w + extra > content_width + 0.01 {
                rows.push(std::mem::take(&mut row));
                row_w = w;
            } else {
                row_w += extra;
            }
            row.push(index);
        }
        if !row.is_empty() {
            rows.push(row);
        }
        let height = if rows.is_empty() {
            0.0
        } else {
            rows.len() as f32 * row_h + (rows.len() - 1) as f32 * row_gap
        };
        Self {
            rows,
            widths,
            button_gap,
            row_gap,
            row_h,
            height,
        }
    }

    fn render(
        &self,
        ui: &mut egui::Ui,
        tokens: &Tokens,
        content_width: f32,
        footer: &ModalFooter,
    ) -> Option<usize> {
        let mut responses: Vec<Option<egui::Response>> =
            (0..footer.buttons.len()).map(|_| None).collect();
        let mut clicked = None;
        for (row_index, row) in self.rows.iter().enumerate() {
            if row_index > 0 {
                ui.add_space(self.row_gap);
            }
            ui.allocate_ui_with_layout(
                egui::vec2(content_width, self.row_h),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = self.button_gap;
                    // 右到左布局：先放逻辑顺序最右的按钮，保持「主操作在最右」。
                    for &index in row.iter().rev() {
                        let button = &footer.buttons[index];
                        let width = self.widths.get(index).copied();
                        let resp = ui
                            .push_id(("modal_footer_button", index), |ui| {
                                controls::button_ex(
                                    ui,
                                    tokens,
                                    &button.label,
                                    button.kind,
                                    controls::ButtonSize::Normal,
                                    // 已按同一公式量好宽度，避免字体缩放差异造成换行错位。
                                    width.map(|w| w / tokens.factor),
                                    button.enabled,
                                )
                            })
                            .inner;
                        if resp.clicked() {
                            clicked = Some(index);
                        }
                        if let Some(slot) = responses.get_mut(index) {
                            *slot = Some(resp);
                        }
                    }
                },
            );
        }
        if let Some(focus_index) = footer.default_focus
            && let Some(resp) = responses.get(focus_index).and_then(Option::as_ref)
            && !responses
                .iter()
                .flatten()
                .any(|response| response.has_focus())
            && !resp.has_focus()
        {
            resp.request_focus();
        }
        clicked
    }
}

/// 显示统一内部模态弹窗（无底栏操作区）。
pub(crate) fn show<R>(
    ctx: &egui::Context,
    opts: ModalOptions<'_>,
    add_body: impl FnOnce(&mut egui::Ui, &Tokens) -> R,
) -> Option<ModalOutcome<R>> {
    show_inner(ctx, opts, None, add_body)
}

/// 显示统一内部模态弹窗：固定居中标题 + 可滚动正文 + 固定底部操作区。
pub(crate) fn show_with_footer<R>(
    ctx: &egui::Context,
    opts: ModalOptions<'_>,
    add_body: impl FnOnce(&mut egui::Ui, &Tokens) -> R,
    footer: ModalFooter,
) -> Option<ModalOutcome<R>> {
    if footer.buttons.is_empty() {
        return show_inner(ctx, opts, None, add_body);
    }
    show_inner(ctx, opts, Some(footer), add_body)
}

fn show_inner<R>(
    ctx: &egui::Context,
    opts: ModalOptions<'_>,
    footer: Option<ModalFooter>,
    add_body: impl FnOnce(&mut egui::Ui, &Tokens) -> R,
) -> Option<ModalOutcome<R>> {
    if !claim_modal(ctx, &opts) {
        return None;
    }
    let dark = crate::theme::dark_mode();
    let tokens = Tokens::new(ctx, dark);
    let screen = ctx.content_rect().size();
    let screen_w = screen.x.max(1.0);
    let screen_h = screen.y.max(1.0);
    // 整体按父窗口可用宽高夹紧；极小窗口下边距/内边距按比例收缩，
    // 但标题与底栏始终优先保留。
    let outer_margin = tokens
        .px(24.0)
        .min(screen_w * 0.08)
        .min(screen_h * 0.08)
        .max(0.0);
    let max_outer_w = (screen_w - outer_margin * 2.0).max(1.0);
    let max_outer_h = (screen_h - outer_margin * 2.0).max(1.0);
    let pad_x = tokens.px(20.0).min((max_outer_w * 0.08).max(0.0));
    let pad_y = tokens.px(16.0).min((max_outer_h * 0.05).max(0.0));
    let content_max_w = (max_outer_w - pad_x * 2.0).max(1.0);
    let content_max_h = (max_outer_h - pad_y * 2.0).max(1.0);
    let content_width = tokens.px(opts.width).min(content_max_w).max(1.0);

    let frame = egui::Frame::new()
        .fill(crate::theme::island_bg())
        .corner_radius(egui::CornerRadius::same(
            crate::theme::ISLAND_RADIUS.round() as u8,
        ))
        .inner_margin(egui::Margin::symmetric(
            pad_x.round().clamp(0.0, 127.0) as i8,
            pad_y.round().clamp(0.0, 127.0) as i8,
        ))
        .stroke(egui::Stroke::NONE)
        .shadow(egui::Shadow {
            offset: [0, 6],
            blur: 18,
            spread: 0,
            color: egui::Color32::from_black_alpha(if dark { 72 } else { 36 }),
        });

    let mut close_button_clicked = false;
    let modal = egui::Modal::new(opts.id.with("modal"))
        .backdrop_color(backdrop_color(dark))
        .frame(frame)
        .show(ctx, |ui| {
            crate::widgets::control::roomy_scope(ui, |ui| {
                ui.set_width(content_width);
                let body_spacing = ui.spacing().item_spacing;
                // 外壳三段用显式间距，避免继承正文的行距导致标题/底栏偏移。
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);

                let footer_layout = footer
                    .as_ref()
                    .map(|footer| FooterLayout::compute(ui, &tokens, content_width, footer));
                let footer_h = footer_layout.as_ref().map_or(0.0, |l| l.height);
                let mut header_h = tokens.px(28.0);
                let mut body_gap = tokens.px(12.0);
                let mut footer_gap = if footer_layout.is_some() {
                    tokens.px(16.0)
                } else {
                    0.0
                };
                let normal_fixed = header_h + body_gap + footer_gap + footer_h;
                if normal_fixed > content_max_h {
                    let mut over = normal_fixed - content_max_h;
                    let gaps = body_gap + footer_gap;
                    let cut = over.min(gaps);
                    if gaps > 0.0 {
                        let keep = (gaps - cut) / gaps;
                        body_gap *= keep;
                        footer_gap *= keep;
                    }
                    over -= cut;
                    if over > 0.0 {
                        header_h = (header_h - over).max(0.0);
                    }
                }
                let body_max_h =
                    (content_max_h - header_h - body_gap - footer_gap - footer_h).max(0.0);

                // ── 固定标题区：标题以弹窗内容几何中心对齐，不单独铺色、不加分隔线 ──
                let close_reserve = if opts.dismiss.close_button {
                    tokens.px(24.0) + tokens.px(8.0)
                } else {
                    0.0
                };
                let title_max_w = (content_width - close_reserve * 2.0).max(1.0);
                let title_galley = typography::layout_truncated(
                    ui.painter(),
                    &tokens,
                    TypeStyle::InspectorTitle,
                    tokens.palette.text,
                    opts.title,
                    title_max_w,
                );
                let (header_rect, _) = ui.allocate_exact_size(
                    egui::vec2(content_width, header_h.max(0.0)),
                    egui::Sense::hover(),
                );
                if header_h > 0.0 {
                    ui.painter().galley(
                        egui::pos2(
                            header_rect.center().x - title_galley.size().x * 0.5,
                            header_rect.center().y - title_galley.size().y * 0.5,
                        ),
                        title_galley,
                        tokens.palette.text,
                    );
                    if opts.dismiss.close_button && header_h >= tokens.px(24.0) {
                        ui.scope_builder(
                            egui::UiBuilder::new()
                                .max_rect(header_rect)
                                .layout(egui::Layout::right_to_left(egui::Align::Center)),
                            |ui| {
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
                            },
                        );
                    }
                }

                // ── 固定标题与正文间距 ──
                if body_gap > 0.0 {
                    ui.add_space(body_gap);
                }

                // ── 可滚动正文：高度只由外壳扣除标题与底栏后的剩余空间决定 ──
                let body = egui::ScrollArea::vertical()
                    .id_salt(opts.id.with("body_scroll"))
                    .max_height(body_max_h)
                    .min_scrolled_height(0.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = body_spacing;
                        ui.set_width(ui.available_width().max(1.0));
                        add_body(ui, &tokens)
                    })
                    .inner;

                // ── 固定底部操作区：按钮贴右，宽度不足时按逻辑顺序换行 ──
                let mut footer_clicked = None;
                if let (Some(layout), Some(footer)) = (footer_layout.as_ref(), footer.as_ref()) {
                    if footer_gap > 0.0 {
                        ui.add_space(footer_gap);
                    }
                    footer_clicked = layout.render(ui, &tokens, content_width, footer);
                }
                (body, footer_clicked)
            })
        });

    let (inner, footer_clicked) = modal.inner;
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
        inner,
        dismissed,
        footer_clicked,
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

    fn collect_rects(
        shape: &egui::Shape,
        out: &mut Vec<(egui::Rect, egui::CornerRadius, egui::Stroke, egui::Color32)>,
    ) {
        match shape {
            egui::Shape::Rect(r) => out.push((r.rect, r.corner_radius, r.stroke, r.fill)),
            egui::Shape::Vec(items) => {
                for item in items {
                    collect_rects(item, out);
                }
            }
            _ => {}
        }
    }

    fn modal_frame_shape<State>(
        h: &Harness<'_, State>,
    ) -> (egui::Rect, egui::CornerRadius, egui::Stroke) {
        let mut rects = Vec::new();
        for cs in &h.output().shapes {
            collect_rects(&cs.shape, &mut rects);
        }
        let mut frames: Vec<_> = rects
            .into_iter()
            .filter(|(_, _, _, fill)| *fill == crate::theme::island_bg())
            .map(|(rect, corner, stroke, _)| (rect, corner, stroke))
            .collect();
        frames
            .sort_by(|a, b| (b.0.width() * b.0.height()).total_cmp(&(a.0.width() * a.0.height())));
        frames.first().copied().expect("应绘制岛式模态外框")
    }

    fn painted_text_center<State>(h: &Harness<'_, State>, text: &str) -> Option<egui::Pos2> {
        fn find(shape: &egui::Shape, text: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == text => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                egui::Shape::Vec(items) => items.iter().find_map(|s| find(s, text)),
                _ => None,
            }
        }
        h.output()
            .shapes
            .iter()
            .find_map(|cs| find(&cs.shape, text))
    }

    struct FooterState {
        open: bool,
        clicked: Option<usize>,
    }

    impl Default for FooterState {
        fn default() -> Self {
            Self {
                open: true,
                clicked: None,
            }
        }
    }

    fn footer_harness(
        size: egui::Vec2,
        title: &'static str,
        width: f32,
        body_h: f32,
        footer: ModalFooter,
    ) -> Harness<'static, FooterState> {
        Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(size)
            .build_ui_state(
                move |ui, st: &mut FooterState| {
                    if !st.open {
                        return;
                    }
                    let out = show_with_footer(
                        ui.ctx(),
                        ModalOptions {
                            id: egui::Id::unique("modal_footer_geom_test"),
                            title,
                            width,
                            dismiss: ModalDismiss::CANCEL,
                            alert: false,
                            scope: ModalScope::Viewport,
                            doc_id: None,
                        },
                        |ui, tokens| {
                            ui.add_space(body_h);
                            controls::button(
                                ui,
                                tokens,
                                "正文末尾",
                                controls::ButtonKind::Secondary,
                                true,
                            );
                        },
                        footer.clone(),
                    );
                    if let Some(out) = out {
                        if out.dismissed {
                            st.open = false;
                        }
                        if let Some(index) = out.footer_clicked {
                            st.clicked = Some(index);
                            st.open = false;
                            release_current(ui.ctx());
                        }
                    }
                },
                FooterState::default(),
            )
    }

    fn scroll_harness(
        size: egui::Vec2,
        title: &'static str,
        width: f32,
        footer: ModalFooter,
    ) -> Harness<'static, FooterState> {
        Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(size)
            .build_ui_state(
                move |ui, st: &mut FooterState| {
                    if !st.open {
                        return;
                    }
                    let out = show_with_footer(
                        ui.ctx(),
                        ModalOptions {
                            id: egui::Id::unique("modal_scroll_geom_test"),
                            title,
                            width,
                            dismiss: ModalDismiss::CANCEL,
                            alert: false,
                            scope: ModalScope::Viewport,
                            doc_id: None,
                        },
                        |ui, tokens| {
                            for index in 0..30 {
                                let _ = controls::button(
                                    ui,
                                    tokens,
                                    &format!("正文行 {index}"),
                                    controls::ButtonKind::Secondary,
                                    true,
                                );
                            }
                        },
                        footer.clone(),
                    );
                    if let Some(out) = out {
                        if out.dismissed {
                            st.open = false;
                        }
                        if let Some(index) = out.footer_clicked {
                            st.clicked = Some(index);
                            st.open = false;
                            release_current(ui.ctx());
                        }
                    }
                },
                FooterState::default(),
            )
    }

    #[test]
    fn modal_clamps_height_scrolls_body_and_keeps_title_footer_fixed() {
        let mut h = scroll_harness(
            egui::vec2(420.0, 240.0),
            "布局测试",
            360.0,
            ModalFooter::cancel_primary("取消", "保存", true),
        );
        h.run();
        h.run();
        let (modal, corner, stroke) = modal_frame_shape(&h);
        assert_eq!(
            corner,
            egui::CornerRadius::same(crate::theme::ISLAND_RADIUS as u8)
        );
        assert_eq!(stroke, egui::Stroke::NONE, "模态外框不得加边框");
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(420.0, 240.0));
        assert!(screen.contains_rect(modal), "模态应夹在父窗口内：{modal:?}");
        assert!(modal.height() <= 240.0 - 2.0 * 8.0);

        let title = painted_text_center(&h, "布局测试").expect("应绘制标题");
        assert!(
            (title.x - modal.center().x).abs() <= 0.75,
            "标题应以弹窗几何中心对齐：title={title:?} modal={modal:?}"
        );

        let save_rect = h.get_by_label("保存").rect();
        let cancel_rect = h.get_by_label("取消").rect();
        assert!(modal.contains_rect(save_rect));
        assert!(modal.contains_rect(cancel_rect));
        assert!(
            (modal.max.y - save_rect.max.y).abs() <= 24.0,
            "底栏应固定在弹窗底部：modal={modal:?} save={save_rect:?}"
        );
        assert!(save_rect.center().x > cancel_rect.center().x);

        let before_first = painted_text_center(&h, "正文行 0").expect("首行正文应可见");
        assert!(
            painted_text_center(&h, "正文行 29").is_none(),
            "超长正文的末行初始应被滚动区裁掉"
        );
        // 指针移到正文区域滚动滚轮：正文行移动，标题与底栏不动。
        let body_center = egui::pos2(modal.center().x, modal.center().y);
        h.hover_at(body_center);
        h.step();
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -2000.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
        });
        for _ in 0..8 {
            h.step();
        }
        let after_last = painted_text_center(&h, "正文行 29").expect("滚动后末行应可见");
        assert!(
            painted_text_center(&h, "正文行 0").is_none()
                || painted_text_center(&h, "正文行 0")
                    .is_some_and(|p| p.y < before_first.y - 100.0),
            "滚轮应滚动正文"
        );
        assert!(after_last.y <= modal.max.y, "末行应滚入可视区域");
        assert_eq!(
            painted_text_center(&h, "布局测试"),
            Some(title),
            "正文滚动时标题必须固定"
        );
        assert_eq!(
            h.get_by_label("保存").rect(),
            save_rect,
            "正文滚动时底栏必须固定"
        );

        crate::test_support::click_at(&mut h, save_rect.center());
        assert_eq!(h.state().clicked, Some(1));
    }

    #[test]
    fn modal_footer_wraps_in_narrow_window_and_all_actions_remain_reachable() {
        let footer = ModalFooter::new(vec![
            ModalButton::ghost("不保存"),
            ModalButton::ghost("取消"),
            ModalButton::primary("保存"),
        ]);
        let mut h = footer_harness(egui::vec2(260.0, 320.0), "窄窗确认", 360.0, 20.0, footer);
        h.run();
        h.run();
        let (modal, ..) = modal_frame_shape(&h);
        let discard = h.get_by_label("不保存").rect();
        let cancel = h.get_by_label("取消").rect();
        let save = h.get_by_label("保存").rect();
        for (name, rect) in [("不保存", discard), ("取消", cancel), ("保存", save)] {
            assert!(
                modal.contains_rect(rect),
                "{name} 按钮不得被窄窗裁掉：rect={rect:?} modal={modal:?}"
            );
        }
        assert!(
            save.center().y > cancel.center().y + 4.0,
            "放不下时应换行：cancel={cancel:?} save={save:?}"
        );
        assert!((discard.center().y - cancel.center().y).abs() <= 0.5);
        assert!(
            (save.max.x - cancel.max.x).abs() <= 0.5,
            "换行后的按钮仍应贴右排列：cancel={cancel:?} save={save:?}"
        );
        assert!(
            discard.center().x < cancel.center().x,
            "同一行按逻辑顺序从左到右：discard={discard:?} cancel={cancel:?}"
        );
        crate::test_support::click_at(&mut h, save.center());
        assert_eq!(h.state().clicked, Some(2));
    }

    #[test]
    fn modal_in_tiny_window_still_exposes_footer_actions() {
        let mut h = footer_harness(
            egui::vec2(320.0, 100.0),
            "极小窗口",
            400.0,
            500.0,
            ModalFooter::cancel_primary("取消", "确定", true),
        );
        h.run();
        h.run();
        let (modal, ..) = modal_frame_shape(&h);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 100.0));
        assert!(
            screen.contains_rect(modal),
            "极小窗口模态仍应完整可见：{modal:?}"
        );
        let cancel = h.get_by_label("取消").rect();
        let ok = h.get_by_label("确定").rect();
        assert!(modal.contains_rect(cancel));
        assert!(modal.contains_rect(ok));
        assert!(screen.contains_rect(ok));
        crate::test_support::click_at(&mut h, ok.center());
        assert_eq!(h.state().clicked, Some(1));
    }
}
