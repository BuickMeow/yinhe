//! 程序内部模态弹窗统一外壳。
//!
//! 统一负责：三段式布局（固定居中标题、可滚动正文、固定底部操作区）、
//! 按父窗口可用宽高夹紧、岛式底色/圆角/轻阴影、遮罩颜色（暗色 35% /
//! 亮色 25%，不做模糊）、Esc / 点击背景关闭策略、AlertDialog 语义，
//! 以及在弹窗打开（及关闭当帧）期间广播输入封锁，防止快捷键与点击穿透到底层。
//! 可拖动模态由 `ModalOptions::draggable` 显式开启，仅允许拖动固定标题区。
//!
//! 具体弹窗只负责内容、草稿与动作；不在这里集中管理业务状态或猜测屏幕高度。

use std::collections::BTreeMap;

use eframe::egui;

use crate::ui_kit::controls;
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

/// 弹窗关闭方式。不同场景按语义选择，而不是由外壳统一假设。
/// 普通模态不绘制标题栏关闭按钮，统一依赖底栏取消 / Esc / 点击遮罩。
#[derive(Clone, Copy, Debug)]
pub(crate) struct ModalDismiss {
    /// Esc 关闭（等价取消）。
    pub escape: bool,
    /// 点击遮罩关闭（等价取消）。
    pub backdrop: bool,
}

impl ModalDismiss {
    /// 普通可取消弹窗：Esc、点击背景都按取消处理。
    pub const CANCEL: Self = Self {
        escape: true,
        backdrop: true,
    };
    /// 只能 Esc 退出，点击背景不关闭（错误提示等）。
    pub const ESC_ONLY: Self = Self {
        escape: true,
        backdrop: false,
    };
    /// 不可取消（执行过程 / 必须处理的故障）。
    pub const NONE: Self = Self {
        escape: false,
        backdrop: false,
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
    /// 是否允许拖动固定标题区移动弹窗（仅内容较多的表单/选择器开启）。
    pub draggable: bool,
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

fn release_slot(ctx: &egui::Context, vp: egui::ViewportId) -> Option<ModalSlot> {
    ctx.data_mut(|d| {
        let reg = d.get_temp_mut_or_default::<ModalRegistry>(registry_id());
        let slot = reg.slots.remove(&vp)?;
        reg.global_locks.remove(&slot.id.value());
        Some(slot)
    })
}

/// 释放当前视口的主模态（以及它注册的应用级封锁）。
/// 内容区按钮关闭弹窗时调用；Esc/遮罩关闭由 `show` 自动释放。
pub(crate) fn release_current(ctx: &egui::Context) {
    release_viewport(ctx, ctx.viewport_id());
}

/// 释放指定视口的主模态（浮动窗口关闭/收回时调用）。
pub(crate) fn release_viewport(ctx: &egui::Context, vp: egui::ViewportId) {
    let Some(slot) = release_slot(ctx, vp) else {
        return;
    };
    let entry_key = entry_start_key(slot.id);
    let modal_id = slot.id.with("modal");
    let last_center = ctx.data_mut(|d| {
        let state = d.get_temp::<ModalDragState>(drag_state_key(modal_id));
        d.remove::<ModalDragState>(drag_state_key(modal_id));
        state.and_then(|state| state.last_center)
    });
    ctx.data_mut(|d| {
        d.remove::<f64>(entry_key);
    });
    if vp == ctx.viewport_id() {
        let layer_id = egui::LayerId::new(egui::Order::Foreground, slot.id.with("modal"));
        capture_exit_snapshot(
            ctx,
            layer_id,
            last_center.unwrap_or_else(|| ctx.content_rect().center()),
            entry_key,
        );
    }
}

/// 遮罩颜色：暗色 35% / 亮色 25% 黑，保持层次但不过度压暗，不做背景模糊。
pub(crate) fn backdrop_color(dark: bool) -> egui::Color32 {
    egui::Color32::from_black_alpha(if dark { 89 } else { 64 })
}

/// 模态入场、退场时长（秒）。后续统一收敛到动效时长档位。
use crate::ui_kit::animation::duration::{MODAL_IN, MODAL_OUT};
/// 入场/退场时弹窗内容的起止缩放。
const MODAL_SCALE_FROM: f32 = 0.97;

#[derive(Clone, Default)]
struct ModalAnimState {
    exits: Vec<ModalExit>,
}

/// 关闭帧捕获的模态层快照：下一帧起即使调用方不再调用 `show`，也能继续播放退场。
#[derive(Clone)]
struct ModalExit {
    viewport: egui::ViewportId,
    layer_id: egui::LayerId,
    close_frame: u64,
    start: f64,
    center: egui::Pos2,
    entry_key: egui::Id,
    /// 整屏遮罩，只淡出、不参与内容缩放。
    backdrop: egui::epaint::ClippedShape,
    content: Vec<egui::epaint::ClippedShape>,
}

fn modal_anim_state_id() -> egui::Id {
    egui::Id::unique("yinhe_internal_modal_animation")
}

fn entry_start_key(modal_id: egui::Id) -> egui::Id {
    modal_id.with("modal_entry_start")
}

fn drag_state_key(modal_id: egui::Id) -> egui::Id {
    modal_id.with("modal_drag_state")
}

/// 可拖动模态的会话内位置状态：只在本次打开期间保留，关闭重开回中。
#[derive(Clone, Copy, Default)]
struct ModalDragState {
    offset: egui::Vec2,
    header_rect: Option<egui::Rect>,
    frame_size: egui::Vec2,
    last_center: Option<egui::Pos2>,
    dragging: bool,
}

fn ensure_animation_hook(ctx: &egui::Context) {
    let installed_id = egui::Id::unique("yinhe_internal_modal_animation_hook");
    let installed = ctx.data_mut(|data| {
        if data.get_temp::<bool>(installed_id).is_some() {
            true
        } else {
            data.insert_temp(installed_id, true);
            false
        }
    });
    if !installed {
        let callback: egui::plugin::ContextCallback =
            std::sync::Arc::new(|ui| paint_exit_animations(ui.ctx()));
        ctx.on_end_pass("yinhe_internal_modal_animation", callback);
    }
}

fn scale_transform(center: egui::Pos2, scale: f32) -> egui::emath::TSTransform {
    egui::emath::TSTransform::new(center.to_vec2() * (1.0 - scale), scale)
}

fn multiply_shape_opacity(shape: &mut egui::Shape, opacity: f32) {
    let opacity = opacity.clamp(0.0, 1.0);
    if opacity >= 1.0 {
        return;
    }
    egui::epaint::shape_transform::adjust_colors(shape, move |color| {
        if *color != egui::Color32::PLACEHOLDER {
            *color = color.gamma_multiply(opacity);
        }
    });
}

fn push_clipped_shape(list: &mut egui::layers::PaintList, clipped: egui::epaint::ClippedShape) {
    let egui::epaint::ClippedShape {
        clip_rect,
        shape,
        transform_after_tessellation,
    } = clipped;
    let index = list.add(clip_rect, shape);
    list.mutate_shape(index, |stored| {
        stored.transform_after_tessellation = transform_after_tessellation;
    });
}

fn capture_exit_snapshot(
    ctx: &egui::Context,
    layer_id: egui::LayerId,
    center: egui::Pos2,
    entry_key: egui::Id,
) {
    let viewport = ctx.viewport_id();
    let frame = ctx.cumulative_frame_nr();
    let already_captured = ctx.data_mut(|data| {
        let state = data.get_temp_mut_or_default::<ModalAnimState>(modal_anim_state_id());
        state.exits.iter().any(|exit| {
            exit.viewport == viewport && exit.layer_id == layer_id && exit.close_frame == frame
        })
    });
    if already_captured {
        return;
    }
    let shapes: Vec<egui::epaint::ClippedShape> = ctx.graphics(|graphics| {
        graphics
            .get(layer_id)
            .map(|list| list.all_entries().cloned().collect())
            .unwrap_or_default()
    });
    let mut shapes = shapes.into_iter();
    // `Modal::show` 先绘制整屏遮罩，再绘制岛式弹窗内容，因此本层第 0 项是遮罩。
    let Some(backdrop) = shapes.next() else {
        return;
    };
    let content: Vec<egui::epaint::ClippedShape> = shapes.collect();
    let exit = ModalExit {
        viewport,
        layer_id,
        close_frame: frame,
        start: ctx.input(|input| input.time),
        center,
        entry_key,
        backdrop,
        content,
    };
    ctx.data_mut(|data| {
        let state = data.get_temp_mut_or_default::<ModalAnimState>(modal_anim_state_id());
        state
            .exits
            .retain(|existing| !(existing.viewport == viewport && existing.layer_id == layer_id));
        state.exits.push(exit);
    });
    ensure_animation_hook(ctx);
    ctx.request_repaint();
}

fn draw_exit_shapes(
    list: &mut egui::layers::PaintList,
    exit: &ModalExit,
    fade: f32,
    transform: egui::emath::TSTransform,
) {
    let mut backdrop = exit.backdrop.clone();
    multiply_shape_opacity(&mut backdrop.shape, fade);
    push_clipped_shape(list, backdrop);
    for clipped in &exit.content {
        let mut clipped = clipped.clone();
        multiply_shape_opacity(&mut clipped.shape, fade);
        clipped.clip_rect = transform.mul_rect(clipped.clip_rect);
        clipped.transform_after_tessellation = transform * clipped.transform_after_tessellation;
        push_clipped_shape(list, clipped);
    }
}

fn paint_exit_animations(ctx: &egui::Context) {
    let viewport = ctx.viewport_id();
    let now = ctx.input(|input| input.time);
    let frame = ctx.cumulative_frame_nr();
    let exits = ctx.data_mut(|data| {
        let state = data.get_temp_mut_or_default::<ModalAnimState>(modal_anim_state_id());
        std::mem::take(&mut state.exits)
    });
    if exits.is_empty() {
        return;
    }
    let mut kept = Vec::new();
    let mut needs_repaint = false;
    for exit in exits {
        if exit.viewport != viewport {
            kept.push(exit);
            continue;
        }
        if frame <= exit.close_frame {
            kept.push(exit);
            needs_repaint = true;
            continue;
        }
        ctx.data_mut(|data| {
            data.remove::<f64>(exit.entry_key);
        });
        let progress = ((now - exit.start) as f32 / MODAL_OUT).clamp(0.0, 1.0);
        if progress >= 1.0 {
            continue;
        }
        let fade = 1.0 - progress;
        let scale = MODAL_SCALE_FROM + (1.0 - MODAL_SCALE_FROM) * fade;
        let transform = scale_transform(exit.center, scale);
        ctx.graphics_mut(|graphics| {
            let list = graphics.entry(exit.layer_id);
            draw_exit_shapes(list, &exit, fade, transform);
        });
        needs_repaint = true;
        kept.push(exit);
    }
    ctx.data_mut(|data| {
        let state = data.get_temp_mut_or_default::<ModalAnimState>(modal_anim_state_id());
        state.exits.extend(kept);
    });
    if needs_repaint {
        ctx.request_repaint();
    }
}

/// 新模态出现时丢弃该视口残留的退场快照；不同模态层的旧入场计时一并清理。
fn discard_viewport_exits(
    ctx: &egui::Context,
    viewport: egui::ViewportId,
    keep_layer: egui::LayerId,
) {
    let stale_keys: Vec<egui::Id> = ctx.data_mut(|data| {
        let state = data.get_temp_mut_or_default::<ModalAnimState>(modal_anim_state_id());
        let mut stale = Vec::new();
        state.exits.retain(|exit| {
            if exit.viewport != viewport {
                return true;
            }
            if exit.layer_id != keep_layer {
                stale.push(exit.entry_key);
            }
            false
        });
        stale
    });
    for key in stale_keys {
        ctx.data_mut(|data| {
            data.remove::<f64>(key);
        });
    }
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
    let viewport = ctx.viewport_id();
    let modal_id = opts.id.with("modal");
    let entry_key = entry_start_key(opts.id);
    let now = ctx.input(|input| input.time);
    let entry_start = ctx.data_mut(|data| {
        if let Some(start) = data.get_temp::<f64>(entry_key) {
            start
        } else {
            data.insert_temp(entry_key, now);
            data.remove::<ModalDragState>(drag_state_key(modal_id));
            now
        }
    });
    let entry_progress = ((now - entry_start) as f32 / MODAL_IN).clamp(0.0, 1.0);
    let entry_ease = egui::emath::easing::cubic_out(entry_progress);

    let dark = crate::theme::dark_mode();
    let tokens = Tokens::new(ctx, dark);
    let content_rect = ctx.content_rect();
    let screen = content_rect.size();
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

    // 可拖动模态的位置只在本次打开期间记录；拖动通过原始指针位移更新并在
    // 父窗口安全边距内夹紧，正文控件、底栏按钮和遮罩不参与拖动。
    let mut drag_state = if opts.draggable {
        ctx.data(|data| data.get_temp::<ModalDragState>(drag_state_key(modal_id)))
            .unwrap_or_default()
    } else {
        ModalDragState::default()
    };
    if opts.draggable {
        let popup_open = egui::Popup::is_any_open(ctx);
        let (primary_down, any_pressed, press_origin, pointer_delta) = ctx.input(|input| {
            (
                input.pointer.primary_down(),
                input.pointer.any_pressed(),
                input.pointer.press_origin(),
                input.pointer.delta(),
            )
        });
        let started_now = !drag_state.dragging
            && primary_down
            && any_pressed
            && !popup_open
            && press_origin.is_some_and(|origin| {
                drag_state
                    .header_rect
                    .is_some_and(|rect| rect.contains(origin))
            });
        if started_now {
            drag_state.dragging = true;
        } else if drag_state.dragging {
            drag_state.offset += pointer_delta;
        }
        if !primary_down {
            drag_state.dragging = false;
        }
        if drag_state.frame_size.x > 0.0 && drag_state.frame_size.y > 0.0 {
            let max_dx = ((screen_w - drag_state.frame_size.x) * 0.5 - outer_margin).max(0.0);
            let max_dy = ((screen_h - drag_state.frame_size.y) * 0.5 - outer_margin).max(0.0);
            drag_state.offset.x = drag_state.offset.x.clamp(-max_dx, max_dx);
            drag_state.offset.y = drag_state.offset.y.clamp(-max_dy, max_dy);
        } else {
            drag_state.offset = egui::Vec2::ZERO;
        }
    }

    let frame = egui::Frame::new()
        .fill(crate::theme::island_bg())
        .corner_radius(egui::CornerRadius::same(
            tokens
                .px(crate::theme::MODAL_RADIUS)
                .round()
                .clamp(0.0, 255.0) as u8,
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

    let backdrop = crate::ui_kit::animation::lerp_color(
        egui::Color32::TRANSPARENT,
        backdrop_color(dark),
        entry_ease,
    );
    let area = egui::Modal::default_area(modal_id)
        // 弹窗自身的淡入由外壳统一控制，避免 egui 默认 Area 淡入叠加成双份曲线。
        .fade_in(false)
        .anchor(
            egui::Align2::CENTER_CENTER,
            if opts.draggable {
                drag_state.offset
            } else {
                egui::Vec2::ZERO
            },
        );
    let mut drag_header_rect = None;
    let modal = egui::Modal::new(modal_id)
        .area(area)
        .backdrop_color(backdrop)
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
                let title_galley = typography::layout_truncated(
                    ui.painter(),
                    &tokens,
                    TypeStyle::InspectorTitle,
                    tokens.palette.text,
                    opts.title,
                    content_width,
                );
                let (header_rect, _) = ui.allocate_exact_size(
                    egui::vec2(content_width, header_h.max(0.0)),
                    egui::Sense::hover(),
                );
                if header_h > 0.0 {
                    if opts.draggable {
                        drag_header_rect = Some(header_rect);
                    }
                    ui.painter().galley(
                        egui::pos2(
                            header_rect.center().x - title_galley.size().x * 0.5,
                            header_rect.center().y - title_galley.size().y * 0.5,
                        ),
                        title_galley,
                        tokens.palette.text,
                    );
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

    let layer_id = modal.response.layer_id;
    let modal_center = modal.response.rect.center();
    if opts.draggable {
        drag_state.header_rect = drag_header_rect;
        drag_state.frame_size = modal.response.rect.size();
        drag_state.last_center = Some(modal_center);
        ctx.data_mut(|data| {
            data.insert_temp(drag_state_key(modal_id), drag_state);
        });
    }
    if entry_progress < 1.0 {
        let scale = MODAL_SCALE_FROM + (1.0 - MODAL_SCALE_FROM) * entry_ease;
        let transform = scale_transform(modal_center, scale);
        ctx.graphics_mut(|graphics| {
            let Some(list) = graphics.get_mut(layer_id) else {
                return;
            };
            let end = list.next_idx().0;
            // 第 0 项是整屏遮罩（已按进度单独插值颜色），只淡入并缩放后续内容形状。
            if end <= 1 {
                return;
            }
            if entry_ease < 1.0 {
                for index in 1..end {
                    list.mutate_shape(egui::layers::ShapeIdx(index), |clipped| {
                        multiply_shape_opacity(&mut clipped.shape, entry_ease);
                    });
                }
            }
            list.transform_after_rounding_range(
                egui::layers::ShapeIdx(1),
                egui::layers::ShapeIdx(end),
                transform,
            );
        });
        ctx.request_repaint();
    }
    discard_viewport_exits(ctx, viewport, layer_id);

    let (inner, footer_clicked) = modal.inner;
    let escape = modal.is_top_modal
        && !modal.any_popup_open
        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    let backdrop_clicked = modal.backdrop_response.clicked();
    let dismissed = (opts.dismiss.escape && escape) || (opts.dismiss.backdrop && backdrop_clicked);

    if opts.alert {
        modal.response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::AlertDialog, true, opts.title.to_owned())
        });
        ctx.accesskit_node_builder(modal.response.id, |node| {
            node.set_live(egui::accesskit::Live::Assertive);
        });
    }

    if dismissed || footer_clicked.is_some() {
        // 底栏点击不一定真的关闭（例如错误弹窗的“复制”）：先抓关闭帧快照；
        // 若下一帧仍调用 show，会在开头丢弃快照并保持入场状态，不会重播动画。
        capture_exit_snapshot(ctx, layer_id, modal_center, entry_key);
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
                                draggable: false,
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
    fn ordinary_cancel_modal_has_no_close_button() {
        let mut h = footer_harness(
            egui::vec2(640.0, 420.0),
            "确认",
            360.0,
            20.0,
            ModalFooter::cancel_primary("取消", "保存", true),
        );
        h.run();
        h.run();
        let close_label = rust_i18n::t!("common.close").to_string();
        assert!(
            h.query_by_label(close_label.as_str()).is_none(),
            "普通模态不得绘制标题栏关闭按钮"
        );
        // 取消仍可通过底栏、Esc 与点击遮罩关闭。
        assert!(h.get_by_label("取消").rect().width() > 0.0);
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
                                draggable: false,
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
            draggable: false,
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
    fn application_lock_blocks_independent_viewport() {
        let ctx = egui::Context::default();
        let floating = egui::ViewportId::from_hash_of("float_application_lock_test");
        let lock_id = egui::Id::unique("external_application_lock");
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
                                draggable: false,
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
                                draggable: false,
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
                            draggable: false,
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
                            draggable: false,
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
            egui::CornerRadius::same(crate::theme::MODAL_RADIUS.round() as u8)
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

    fn collect_rect_shapes(
        shape: &egui::Shape,
        transform: egui::emath::TSTransform,
        out: &mut Vec<(
            egui::Rect,
            egui::CornerRadius,
            egui::Color32,
            egui::emath::TSTransform,
        )>,
    ) {
        match shape {
            egui::Shape::Rect(rect) => {
                out.push((rect.rect, rect.corner_radius, rect.fill, transform));
            }
            egui::Shape::Vec(items) => {
                for item in items {
                    collect_rect_shapes(item, transform, out);
                }
            }
            _ => {}
        }
    }

    fn output_rects<State>(
        h: &Harness<'_, State>,
    ) -> Vec<(
        egui::Rect,
        egui::CornerRadius,
        egui::Color32,
        egui::emath::TSTransform,
    )> {
        let mut out = Vec::new();
        for clipped in &h.output().shapes {
            collect_rect_shapes(
                &clipped.shape,
                clipped.transform_after_tessellation,
                &mut out,
            );
        }
        out
    }

    fn modal_frame_visual<State>(
        h: &Harness<'_, State>,
    ) -> Option<(egui::Rect, egui::Color32, egui::emath::TSTransform)> {
        let radius = egui::CornerRadius::same(crate::theme::MODAL_RADIUS.round() as u8);
        output_rects(h)
            .into_iter()
            .filter(|(_, corner, _, _)| *corner == radius)
            .max_by(|a, b| (a.0.width() * a.0.height()).total_cmp(&(b.0.width() * b.0.height())))
            .map(|(rect, _, fill, transform)| (rect, fill, transform))
    }

    fn backdrop_alpha<State>(h: &Harness<'_, State>) -> Option<u8> {
        let screen = h.ctx.content_rect();
        output_rects(h)
            .into_iter()
            .find(|(rect, _, fill, _)| {
                (rect.width() - screen.width()).abs() < 0.5
                    && (rect.height() - screen.height()).abs() < 0.5
                    && fill.r() == 0
                    && fill.g() == 0
                    && fill.b() == 0
            })
            .map(|(_, _, fill, _)| fill.a())
    }

    #[derive(Default)]
    struct AnimState {
        open: bool,
        background_clicks: usize,
        footer_click: Option<usize>,
        copy_clicks: usize,
    }

    fn anim_harness(keep_open_on_copy: bool) -> Harness<'static, AnimState> {
        Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(640.0, 420.0))
            .with_step_dt(1.0 / 60.0)
            .with_max_steps(60)
            .build_ui_state(
                move |ui, st: &mut AnimState| {
                    let background =
                        ui.allocate_response(ui.available_size(), egui::Sense::click());
                    if background.clicked() {
                        st.background_clicks += 1;
                    }
                    if !st.open {
                        return;
                    }
                    let footer = if keep_open_on_copy {
                        ModalFooter::new(vec![
                            ModalButton::ghost("复制"),
                            ModalButton::ghost("取消"),
                            ModalButton::primary("保存"),
                        ])
                    } else {
                        ModalFooter::cancel_primary("取消", "保存", true)
                    };
                    let outcome = show_with_footer(
                        ui.ctx(),
                        ModalOptions {
                            id: egui::Id::unique("modal_anim_test"),
                            title: "动画测试",
                            width: 360.0,
                            dismiss: ModalDismiss::CANCEL,
                            alert: false,
                            scope: ModalScope::Viewport,
                            doc_id: None,
                            draggable: false,
                        },
                        |ui, tokens| {
                            controls::button(
                                ui,
                                tokens,
                                "正文",
                                controls::ButtonKind::Secondary,
                                true,
                            );
                        },
                        footer,
                    );
                    let Some(outcome) = outcome else {
                        return;
                    };
                    if outcome.dismissed {
                        st.open = false;
                    }
                    if let Some(index) = outcome.footer_clicked {
                        if keep_open_on_copy && index == 0 {
                            st.copy_clicks += 1;
                        } else {
                            st.footer_click = Some(index);
                            st.open = false;
                        }
                    }
                },
                AnimState::default(),
            )
    }

    fn click_at_one_frame<State>(h: &mut Harness<'_, State>, pos: egui::Pos2) {
        h.input_mut().events.extend([
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
    }

    #[test]
    fn modal_entry_scales_fades_in_and_lands_on_final_appearance() {
        let mut h = anim_harness(false);
        h.state_mut().open = true;
        // 首帧是 Area 的尺寸测量帧，第二帧起可见并处于入场中段。
        h.step();
        h.step();
        let (_, frame_fill, frame_transform) =
            modal_frame_visual(&h).expect("入场中应已绘制岛式外框");
        assert!(
            frame_fill.a() > 0 && frame_fill.a() < 255,
            "入场内容应从透明淡入：{frame_fill:?}"
        );
        assert!(
            frame_transform.scaling >= MODAL_SCALE_FROM && frame_transform.scaling < 1.0,
            "入场应从 97% 缩放向 100%：{}",
            frame_transform.scaling
        );
        let final_backdrop_alpha = backdrop_color(crate::theme::dark_mode()).a();
        let entry_backdrop_alpha = backdrop_alpha(&h).expect("入场中应绘制遮罩");
        assert!(
            entry_backdrop_alpha > 0 && entry_backdrop_alpha < final_backdrop_alpha,
            "遮罩应从透明淡入到最终透明度：{entry_backdrop_alpha} / {final_backdrop_alpha}"
        );

        for _ in 0..12 {
            h.step();
        }
        let (_, frame_fill, frame_transform) =
            modal_frame_visual(&h).expect("入场结束后应保留岛式外框");
        assert_eq!(
            frame_fill,
            crate::theme::island_bg(),
            "入场结束内容应恢复原色"
        );
        assert_eq!(
            frame_transform,
            egui::emath::TSTransform::IDENTITY,
            "入场结束缩放应回到 100%"
        );
        assert_eq!(
            backdrop_alpha(&h),
            Some(final_backdrop_alpha),
            "入场结束遮罩应落到主题最终色"
        );
    }

    #[test]
    fn modal_footer_close_plays_exit_snapshot_without_reshow() {
        let mut h = anim_harness(false);
        h.state_mut().open = true;
        for _ in 0..12 {
            h.step();
        }
        let final_backdrop_alpha = backdrop_color(crate::theme::dark_mode()).a();
        assert_eq!(
            modal_frame_visual(&h).map(|(_, fill, _)| fill),
            Some(crate::theme::island_bg())
        );
        assert_eq!(backdrop_alpha(&h), Some(final_backdrop_alpha));

        let cancel = h.get_by_label("取消").rect();
        click_at_one_frame(&mut h, cancel.center());
        h.step();
        assert_eq!(h.state().footer_click, Some(0), "底栏按钮点击应返回索引");
        assert!(!h.state().open, "调用方在底栏按钮点击后立即关闭");
        assert_eq!(
            modal_frame_visual(&h).map(|(_, fill, _)| fill),
            Some(crate::theme::island_bg()),
            "关闭帧仍按原样绘制完整模态"
        );

        // 下一帧调用方不再调用 show，外壳用关闭帧快照继续播放退场。
        h.step();
        let (frame_rect, frame_fill, frame_transform) =
            modal_frame_visual(&h).expect("关闭后仍应绘制退场快照");
        assert!(
            frame_fill.a() > 0 && frame_fill.a() < 255,
            "退场内容应淡出：{frame_fill:?}"
        );
        assert!(
            frame_transform.scaling >= MODAL_SCALE_FROM && frame_transform.scaling < 1.0,
            "退场应从 100% 缩放到 97%：{}",
            frame_transform.scaling
        );
        let exit_backdrop_alpha = backdrop_alpha(&h).expect("退场应绘制遮罩");
        assert!(
            exit_backdrop_alpha < final_backdrop_alpha,
            "退场遮罩应淡出：{exit_backdrop_alpha} / {final_backdrop_alpha}"
        );
        assert!(!blocks_input(&h.ctx), "退场快照不延长输入封锁");

        // 退场快照没有交互控件：点击弹窗原位置应落到背景，不被幽灵层拦截。
        let before = h.state().background_clicks;
        click_at_one_frame(&mut h, frame_rect.center());
        h.step();
        assert_eq!(
            h.state().background_clicks,
            before + 1,
            "退场期间不应产生幽灵点击拦截"
        );

        // 超过 100ms 后快照结束并移除。
        for _ in 0..8 {
            h.step();
        }
        assert!(
            modal_frame_visual(&h).is_none(),
            "退场结束后不再绘制弹窗内容"
        );
        assert!(backdrop_alpha(&h).is_none(), "退场结束后不再绘制遮罩");
    }

    #[derive(Default)]
    struct DragModalState {
        open: bool,
    }

    fn drag_modal_harness(draggable: bool) -> Harness<'static, DragModalState> {
        Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(640.0, 420.0))
            .with_step_dt(1.0 / 60.0)
            .build_ui_state(
                move |ui, st: &mut DragModalState| {
                    if !st.open {
                        return;
                    }
                    let outcome = show_with_footer(
                        ui.ctx(),
                        ModalOptions {
                            id: egui::Id::unique("modal_drag_test"),
                            title: "可拖动",
                            width: 320.0,
                            dismiss: ModalDismiss::CANCEL,
                            alert: false,
                            scope: ModalScope::Viewport,
                            doc_id: None,
                            draggable,
                        },
                        |ui, tokens| {
                            controls::button(
                                ui,
                                tokens,
                                "正文按钮",
                                controls::ButtonKind::Secondary,
                                true,
                            );
                        },
                        ModalFooter::cancel_primary("取消", "确定", true),
                    );
                    if outcome.is_some_and(|outcome| outcome.dismissed) {
                        st.open = false;
                    }
                },
                DragModalState { open: true },
            )
    }

    fn press_at<State>(h: &mut Harness<'_, State>, pos: egui::Pos2) {
        h.event(egui::Event::PointerMoved(pos));
        h.step();
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
    }

    fn move_pointer<State>(h: &mut Harness<'_, State>, pos: egui::Pos2) {
        h.event(egui::Event::PointerMoved(pos));
        h.step();
    }

    fn release_at<State>(h: &mut Harness<'_, State>, pos: egui::Pos2) {
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
    }

    /// 开启拖动的模态只能从固定标题区拖动，且被夹在父窗口安全边距内。
    #[test]
    fn draggable_modal_moves_by_title_area_and_clamps_to_viewport() {
        let mut h = drag_modal_harness(true);
        for _ in 0..12 {
            h.step();
        }
        let (before, ..) = modal_frame_shape(&h);

        // 正文按钮区域按下拖动不移动弹窗。
        let body = h.get_by_label("正文按钮").rect().center();
        press_at(&mut h, body);
        move_pointer(&mut h, body + egui::vec2(60.0, 20.0));
        release_at(&mut h, body + egui::vec2(60.0, 20.0));
        let (after_body, ..) = modal_frame_shape(&h);
        assert!(
            (after_body.min - before.min).length() < 0.1,
            "正文区域拖动不应移动弹窗: {before:?} -> {after_body:?}"
        );

        // 标题区拖动：弹窗跟随指针位移。
        let title = painted_text_center(&h, "可拖动").expect("应绘制标题");
        assert!(after_body.contains(title));
        press_at(&mut h, title);
        move_pointer(&mut h, title + egui::vec2(60.0, 30.0));
        release_at(&mut h, title + egui::vec2(60.0, 30.0));
        let (moved, ..) = modal_frame_shape(&h);
        assert!(
            (moved.min.x - after_body.min.x - 60.0).abs() < 0.6
                && (moved.min.y - after_body.min.y - 30.0).abs() < 0.6,
            "标题区拖动应平移弹窗: before={after_body:?} after={moved:?}"
        );

        // 继续拖动远超窗口边界：应被夹在父窗口（保留 24px 安全边距）。
        let title = painted_text_center(&h, "可拖动").expect("应绘制标题");
        press_at(&mut h, title);
        move_pointer(&mut h, title + egui::vec2(2000.0, 2000.0));
        release_at(&mut h, title + egui::vec2(2000.0, 2000.0));
        let (clamped, ..) = modal_frame_shape(&h);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 420.0));
        assert!(
            screen.contains_rect(clamped),
            "拖动后仍在父窗口内: {clamped:?}"
        );
        assert!(
            clamped.max.x <= screen.max.x - 24.0 + 0.6
                && clamped.max.y <= screen.max.y - 24.0 + 0.6,
            "拖动后应保留安全边距: {clamped:?}"
        );
    }

    #[test]
    fn non_draggable_modal_ignores_title_drag() {
        let mut h = drag_modal_harness(false);
        for _ in 0..12 {
            h.step();
        }
        let (before, ..) = modal_frame_shape(&h);
        let title = painted_text_center(&h, "可拖动").expect("应绘制标题");
        press_at(&mut h, title);
        move_pointer(&mut h, title + egui::vec2(120.0, 60.0));
        release_at(&mut h, title + egui::vec2(120.0, 60.0));
        let (after, ..) = modal_frame_shape(&h);
        assert!(
            (after.min - before.min).length() < 0.1,
            "未开启拖动的模态必须保持居中: {before:?} -> {after:?}"
        );
    }

    #[test]
    fn reopened_draggable_modal_returns_centered() {
        let mut h = drag_modal_harness(true);
        for _ in 0..12 {
            h.step();
        }
        let (initial, ..) = modal_frame_shape(&h);
        let title = painted_text_center(&h, "可拖动").expect("应绘制标题");
        press_at(&mut h, title);
        move_pointer(&mut h, title + egui::vec2(80.0, 40.0));
        release_at(&mut h, title + egui::vec2(80.0, 40.0));
        let (moved, ..) = modal_frame_shape(&h);
        assert!(
            (moved.min - initial.min).length() > 40.0,
            "拖动后弹窗应确实移动: {initial:?} -> {moved:?}"
        );
        h.key_press(egui::Key::Escape);
        h.step();
        assert!(!h.state().open, "Esc 应关闭弹窗");
        h.state_mut().open = true;
        for _ in 0..12 {
            h.step();
        }
        let (reopened, ..) = modal_frame_shape(&h);
        assert!(
            (reopened.min - initial.min).length() < 0.6,
            "关闭重开后应回到父窗口居中: initial={initial:?} reopened={reopened:?}"
        );
    }

    #[test]
    fn modal_footer_click_that_keeps_modal_open_does_not_replay_entry() {
        let mut h = anim_harness(true);
        h.state_mut().open = true;
        for _ in 0..12 {
            h.step();
        }
        let copy = h.get_by_label("复制").rect();
        click_at_one_frame(&mut h, copy.center());
        h.step();
        assert_eq!(h.state().copy_clicks, 1);
        assert!(h.state().open, "复制按钮不关闭模态");
        h.step();
        let (_, frame_fill, frame_transform) = modal_frame_visual(&h).expect("弹窗仍显示");
        assert_eq!(
            frame_fill,
            crate::theme::island_bg(),
            "非关闭底栏点击不得触发表层淡出或重播入场"
        );
        assert_eq!(frame_transform, egui::emath::TSTransform::IDENTITY);
        assert_eq!(
            backdrop_alpha(&h),
            Some(backdrop_color(crate::theme::dark_mode()).a())
        );
    }
}
