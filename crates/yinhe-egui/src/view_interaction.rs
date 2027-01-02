use eframe::egui;

use yinhe_types::TimeSigEvent;

use yinhe_editor_core::quantize::QuantizePreset;

use crate::tool::Tool;

pub(crate) mod modal_input;

pub use yinhe_editor_core::follow::{
    FOLLOW_PAGE_DURATION, FollowMode, compute_follow_scroll, follow_page_lerp, total_ticks_padded,
};

/// Extension trait adding egui-specific methods to [`FollowMode`].
pub(crate) trait FollowModeExt {
    fn icon(self) -> egui_material_icons::MaterialIcon;
    /// 档位名称的 i18n key（视图菜单与底部播放栏共用）。
    fn label_key(self) -> &'static str;
}

impl FollowModeExt for FollowMode {
    fn icon(self) -> egui_material_icons::MaterialIcon {
        use egui_material_icons::icons::*;
        match self {
            FollowMode::None => ICON_LOCATION_OFF,
            FollowMode::Centered => ICON_ALIGN_HORIZONTAL_CENTER,
            FollowMode::Page => ICON_AUTO_STORIES,
            FollowMode::Continuous => ICON_ALIGN_HORIZONTAL_LEFT,
        }
    }

    fn label_key(self) -> &'static str {
        match self {
            FollowMode::None => "follow.none",
            FollowMode::Centered => "follow.centered",
            FollowMode::Page => "follow.page",
            FollowMode::Continuous => "follow.continuous",
        }
    }
}

/// Trait unifying the zoom/pan/cursor interface of PianoRollView and ArrangementView.
pub(crate) trait ViewInteraction {
    fn scroll_x(&mut self) -> &mut f64;
    fn scroll_y(&mut self) -> &mut f64;
    fn dirty(&mut self) -> &mut bool;
    fn x_to_tick(&self, x: f32) -> f64;
    fn zoom_around_x(&mut self, pointer_x: f32, factor: f32);
    fn zoom_around_y(&mut self, pointer_y: f32, factor: f32, height: f32);

    /// PR 是否启用方形比例锁定（AR 恒 false）。
    fn square_lock_active(&self) -> bool {
        false
    }

    /// 方形锁定下的二维指针缩放：两轴一起缩放并锚定指针。
    fn zoom_square_around_pointer(&mut self, _pointer_x: f32, _pointer_y: f32, _factor: f32) {}

    /// 视图方向。AR 恒为横向；PR 纵向瀑布流覆写为 `Vertical`。
    /// 用于 handle_input 中滚轮/缩放/点击的轴语义分发。
    fn orientation(&self) -> yinhe_types::Orientation {
        yinhe_types::Orientation::Horizontal
    }

    /// 主轴像素 → tick（横向下等价 `x_to_tick`；PR 纵向下为沿 Y 的时间）。
    /// 点击设光标用：横向用 pointer_x，纵向用 pointer_y。
    fn main_px_to_tick(&self, px: f32) -> f64 {
        self.x_to_tick(px)
    }
}

impl ViewInteraction for yinhe_types::PianoRollView {
    fn scroll_x(&mut self) -> &mut f64 {
        &mut self.base.scroll_x
    }
    fn scroll_y(&mut self) -> &mut f64 {
        &mut self.base.scroll_y
    }
    fn dirty(&mut self) -> &mut bool {
        &mut self.base.dirty
    }
    fn x_to_tick(&self, x: f32) -> f64 {
        self.x_to_tick(x)
    }
    fn zoom_around_x(&mut self, pointer_x: f32, factor: f32) {
        self.zoom_around_x(pointer_x, factor);
    }
    fn zoom_around_y(&mut self, pointer_y: f32, factor: f32, height: f32) {
        self.zoom_around_y(pointer_y, factor, height);
    }
    fn square_lock_active(&self) -> bool {
        self.square_lock_active()
    }
    fn zoom_square_around_pointer(&mut self, pointer_x: f32, pointer_y: f32, factor: f32) {
        yinhe_types::PianoRollView::zoom_square_around_pointer(self, pointer_x, pointer_y, factor);
    }
    fn orientation(&self) -> yinhe_types::Orientation {
        self.orientation
    }
    fn main_px_to_tick(&self, px: f32) -> f64 {
        self.main_px_to_tick(px)
    }
}

impl ViewInteraction for yinhe_types::ArrangementView {
    fn scroll_x(&mut self) -> &mut f64 {
        &mut self.base.scroll_x
    }
    fn scroll_y(&mut self) -> &mut f64 {
        &mut self.base.scroll_y
    }
    fn dirty(&mut self) -> &mut bool {
        &mut self.base.dirty
    }
    fn x_to_tick(&self, x: f32) -> f64 {
        self.x_to_tick(x)
    }
    fn zoom_around_x(&mut self, pointer_x: f32, factor: f32) {
        self.zoom_around_x(pointer_x, factor);
    }
    fn zoom_around_y(&mut self, pointer_y: f32, factor: f32, _height: f32) {
        self.zoom_lane_height(pointer_y, factor);
    }
}

// ── Input handling ──

/// Handle zoom/pan/cursor input for a view that implements ViewInteraction.
///
/// A dedicated `click_and_drag` interact is created internally（id = `hit_rect`
/// 作用域下的 `__content_drag__`）。调用方必须用 `push_id` 为 AR/PR 各自隔离
/// 该 id，否则两者同帧渲染时 id 相同会被 egui 合并成一个 widget。
///
/// `left_zone_width`: pixels from the left edge where vertical zoom is
///   allowed (piano_view uses `keyboard_width`, arrangement uses `0.0`).
///   左区内：pinch/滚轮/cmd+scroll 均做垂直缩放；右区：pinch 水平缩放，
///   cmd+scroll.y 水平缩放，纯滚轮平移。
/// `rect` 必须是包含左区的完整 content rect（piano_view 传 content_rect，
///   arrangement 传 rect），因为 `x_to_tick` 内部会减 `left_panel_width`。
/// If `quantize` is provided, cursor placement snaps to the grid.
/// `bar_line_data: (ticks_per_beat, default_num, default_den, &[TimeSigEvent])`
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub(crate) fn handle_input(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    view: &mut impl ViewInteraction,
    cursor_tick: &mut Option<f64>,
    left_zone_width: f32,
    quantize: Option<(QuantizePreset, u32)>,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    // 命中区域（鼠标 containment / 自建 interact 的范围），None = rect。
    // AR 全宽纹理下 rect 含左列（轨道面板），交互必须限制在音乐区。
    hit_rect: Option<egui::Rect>,
    is_playing: bool,
    follow_mode: &mut FollowMode,
    active_tool: &Tool,
) {
    let hit_rect = hit_rect.unwrap_or(rect);
    let vertical = view.orientation() == yinhe_types::Orientation::Vertical;
    let content_resp = ui.interact(
        hit_rect,
        ui.scope_id().with("__content_drag__"),
        egui::Sense::click_and_drag(),
    );
    let content_resp = &content_resp;

    // Hover, zoom, and scroll use a raw pointer-in-rect check instead of
    // content_resp.hovered().  The enclosing allocate_painter(Sense::hover())
    // blocks egui-level hover for child interacts, so we test containment
    // directly.  Drag/click/double-click go through content_resp and are
    // unaffected.
    // popup/菜单（Foreground 层）挡在画布上时不响应底层交互，防滚动/点击透传。
    let pointer_in_rect = pointer_hits(ui, hit_rect);

    if pointer_in_rect {
        let pointer_pos = ui.input(|i| i.pointer.hover_pos().unwrap_or_default());
        let pointer_x = pointer_pos.x - rect.min.x;
        let pointer_y = pointer_pos.y - rect.min.y;

        // Trackpad pinch gesture → 横向：右区水平缩放（时间），左区垂直缩放（音高）；
        // 纵向：默认沿 Y 缩放时间（键盘在底部，无左区）。
        let square_lock = view.square_lock_active();
        let zoom_delta = ui.input(|i| i.zoom_delta());
        if (zoom_delta - 1.0).abs() > 0.001 {
            if square_lock {
                view.zoom_square_around_pointer(pointer_x, pointer_y, zoom_delta);
            } else if vertical || pointer_x < left_zone_width {
                view.zoom_around_y(pointer_y, zoom_delta, rect.height());
            } else {
                view.zoom_around_x(pointer_x, zoom_delta);
            }
            ui.ctx().request_repaint();
        }

        // Scroll handling:
        // - 左区（left_zone_width > 0，如钢琴键盘）：滚轮做垂直缩放（合并原 kb_zoom 语义）
        // - 右区 cmd+scroll.y: 水平缩放
        // - 右区纯滚轮: 平移
        let cmd = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
        let scroll = ui.input(|i| i.smooth_scroll_delta);

        if scroll != egui::Vec2::ZERO {
            let in_left_zone = !vertical && pointer_x < left_zone_width;
            if in_left_zone {
                // 左区：滚轮垂直缩放（与原 kb_zoom 一致，cmd 不改变语义）
                // 方向：上滚 = 放大，下滚 = 缩小（与滚动条缩放一致）
                if scroll.y.abs() > 0.5 {
                    let factor = if scroll.y > 0.0 { 1.0 / 1.1 } else { 1.1 };
                    if square_lock {
                        view.zoom_square_around_pointer(pointer_x, pointer_y, factor);
                    } else {
                        view.zoom_around_y(pointer_y, factor, rect.height());
                    }
                }
            } else if cmd {
                // cmd+scroll.y: 沿主轴缩放（上滚 = 放大，下滚 = 缩小）
                // 横向 = X（时间）；纵向 = Y（时间）
                if scroll.y.abs() > 0.5 {
                    let factor = if scroll.y > 0.0 { 1.0 / 1.1 } else { 1.1 };
                    if square_lock {
                        view.zoom_square_around_pointer(pointer_x, pointer_y, factor);
                    } else if vertical {
                        view.zoom_around_y(pointer_y, factor, rect.height());
                    } else {
                        view.zoom_around_x(pointer_x, factor);
                    }
                }
            } else {
                // 右区纯滚轮: 平移。字段语义随方向成立：横向滚轮 x→时间/y→音高；
                // 纵向滚轮 y→时间（scroll_y）/x→音高（scroll_x）。
                // 纵向时间轴已镜像（tick0 在底部），时间平移方向随之取反。
                let main_scroll = if vertical {
                    // 纵向：x/y 同时存在时只取主方向。音高轴（X）与时间轴（Y）
                    // 各自绑定自己的滚动量，GPU 着色器也按方向取对应的音高滚动。
                    if scroll.y.abs() >= scroll.x.abs() {
                        *view.scroll_y() += f64::from(scroll.y);
                        f64::from(scroll.y)
                    } else {
                        *view.scroll_x() -= f64::from(scroll.x);
                        0.0
                    }
                } else {
                    *view.scroll_x() -= f64::from(scroll.x);
                    *view.scroll_y() -= f64::from(scroll.y);
                    f64::from(scroll.x)
                };
                *view.dirty() = true;
                // Manual horizontal scroll during playback escapes follow mode.
                // Pure vertical scroll does not break follow.
                // 纵向时间轴是 Y，主轴位移取实际应用的时间轴滚动量。
                if is_playing && *follow_mode != FollowMode::None && main_scroll.abs() > 0.5 {
                    *follow_mode = FollowMode::None;
                }
            }
            ui.ctx().request_repaint();
        }
    }

    // Click to set cursor — pointer release + small drag distance.
    // Hover check here also uses raw rect containment for the same reason.
    // Skip in Select/SelectVertical/Pencil/Pan modes — those tools manage
    // their own clicks in drag.rs / pencil.rs.
    // 注意：Select 工具的 cursor 设置由 drag.rs 的 sel_drag_frame 处理，
    // 此处若也处理会导致坐标计算不一致（handle_input 收到 music_rect，
    // 而 x_to_tick 预期 widget-relative x，多减一次 kb_w 造成偏移）。
    let released = ui.input(|i| i.pointer.primary_released());
    let drag_dist = content_resp.drag_delta().length();
    if released
        && pointer_in_rect
        && drag_dist < 3.0
        && !canvas_pointer_blocked(ui.ctx())
        && !active_tool.is_selection_tool()
        && *active_tool != Tool::Pencil
        && *active_tool != Tool::Pan
        && *active_tool != Tool::Scissors
        && *active_tool != Tool::Line
        && *active_tool != Tool::Brush
        && let Some(pos) = content_resp.interact_pointer_pos()
    {
        let pointer_x = pos.x - rect.min.x;
        let pointer_y = pos.y - rect.min.y;
        if vertical || pointer_x >= left_zone_width {
            let pointer_main = if vertical { pointer_y } else { pointer_x };
            let tick = view.main_px_to_tick(pointer_main);
            let snapped = if let Some((q, ppq)) = &quantize {
                let bar_ref = bar_line_data.as_ref().map(|(t, n, d, e)| (*t, *n, *d, *e));
                snap_tick(tick, *q, *ppq, bar_ref)
            } else {
                tick
            };
            *cursor_tick = Some(snapped.max(0.0));
            *view.dirty() = true;
            ui.ctx().request_repaint();
        }
    }

    // Middle-button drag → pan (always, regardless of tool)
    if pointer_in_rect && ui.input(|i| i.pointer.middle_down()) {
        let delta = ui.input(|i| i.pointer.delta());
        *view.scroll_x() -= f64::from(delta.x);
        if vertical {
            *view.scroll_y() += f64::from(delta.y);
        } else {
            *view.scroll_y() -= f64::from(delta.y);
        }
        *view.dirty() = true;
        if is_playing && *follow_mode != FollowMode::None {
            *follow_mode = FollowMode::None;
        }
        ui.ctx().request_repaint();
    }

    // Left-button drag → pan (Pan tool only)
    if *active_tool == Tool::Pan && content_resp.dragged() {
        let delta = content_resp.drag_delta();
        *view.scroll_x() -= f64::from(delta.x);
        if vertical {
            *view.scroll_y() += f64::from(delta.y);
        } else {
            *view.scroll_y() -= f64::from(delta.y);
        }
        *view.dirty() = true;
        // Manual drag during playback escapes follow mode.
        if is_playing && *follow_mode != FollowMode::None {
            *follow_mode = FollowMode::None;
        }
        ui.ctx().request_repaint();
    }
}

// ── Shared helpers ──

/// 滚动/缩放的统一命中判断：指针在 rect 内且未被上层 popup/菜单（Foreground
/// 层）遮挡。各处自读 `smooth_scroll_delta` 的滚动/缩放处理都应走这里——
/// 只做矩形包含判断会被盖在上方的 popup 透传（popup 内滚动时底层跟着滚）。
pub(crate) fn pointer_hits(ui: &egui::Ui, rect: egui::Rect) -> bool {
    ui.input(|i| i.pointer.hover_pos().is_some_and(|p| rect.contains(p)))
        && !pointer_over_popup(ui.ctx())
}

fn popup_open_snapshot_id() -> egui::Id {
    egui::Id::unique("yinhe_popup_open_last_frame")
}

/// 帧末记录本帧结束时是否有弹层打开，供下一帧底层视图屏蔽指针与快捷键。
///
/// 弹层可能在本帧被点外部/菜单项关闭：只查 `Popup::is_any_open` 会因标题栏
/// 早于内容渲染而在关闭帧漏拦一次点击；保留上一帧快照即可让「关闭弹层的
/// 那一次点击」不穿透到下层绘制/删除。
pub(crate) fn record_popup_state(ctx: &egui::Context) {
    let open = egui::Popup::is_any_open(ctx);
    ctx.data_mut(|d| d.insert_temp(popup_open_snapshot_id(), open));
}

/// 当前帧是否应屏蔽底层视图的指针/快捷键：任一弹层正在打开，或本帧开始时
/// 还有上一帧的弹层打开。
pub(crate) fn popup_blocks_pointer(ctx: &egui::Context) -> bool {
    egui::Popup::is_any_open(ctx)
        || modal_input::blocks_input(ctx)
        || ctx
            .data(|d| d.get_temp::<bool>(popup_open_snapshot_id()))
            .unwrap_or(false)
}

/// Returns true if the pointer interaction is currently blocked by a popup/menu
/// or the pointer is over a popup/menu or toast.
/// When true, lower layers must not process pointer events to avoid click-through.
pub(crate) fn pointer_over_popup(ctx: &egui::Context) -> bool {
    if popup_blocks_pointer(ctx) || hud_blocks_pointer(ctx) {
        return true;
    }
    let pos = ctx.input(|i| i.pointer.hover_pos());
    pos.is_some_and(|pos| overlay_at(ctx, pos))
}

/// 一次按下决定整次指针手势的归属，直到释放或取消；释放帧不复用
/// egui 已清空的 `press_origin`，也不把松手位置重新解释为画布点击。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PointerGestureOwner {
    Hud,
    Canvas,
    Other,
}

#[derive(Clone, Copy, Debug)]
struct PointerGesture {
    viewport: egui::ViewportId,
    doc_id: u64,
    owner: PointerGestureOwner,
    press_pos: egui::Pos2,
}

fn pointer_gesture_id() -> egui::Id {
    egui::Id::unique("yinhe_pr_pointer_gesture")
}

fn pointer_gesture(ctx: &egui::Context) -> Option<PointerGesture> {
    let vp = ctx.viewport_id();
    ctx.data(|d| {
        d.get_temp::<PointerGesture>(pointer_gesture_id())
            .filter(|g| g.viewport == vp)
    })
}

fn store_pointer_gesture(ctx: &egui::Context, gesture: Option<PointerGesture>) {
    ctx.data_mut(|d| {
        if let Some(g) = gesture {
            d.insert_temp(pointer_gesture_id(), g);
        } else {
            d.remove::<PointerGesture>(pointer_gesture_id());
        }
    });
}

/// PR 帧首：根据当前帧的原始按下事件确定并持久化整次手势归属。
///
/// 必须在任何画布/滚动条/HUD 处理之前调用。按下点落入已登记 HUD（上一帧
/// 可见矩形）、弹层或 `music_rect` 之外时，整次按压都归非画布；即使移动
/// 或释放落在画布上，画布也不得重新解释为点击/起手。切文档后仍按住的
/// 旧手势标记为 Other，直到松开，下一次正常按下立即按新位置重新归属。
pub(crate) fn begin_pr_pointer_frame(ctx: &egui::Context, doc_id: u64, music_rect: egui::Rect) {
    let vp = ctx.viewport_id();
    let (
        focused,
        primary_pressed,
        primary_released,
        any_down,
        press_origin,
        raw_press_pos,
        pointer_gone,
    ) = ctx.input(|i| {
        let raw_press_pos = i.events.iter().rev().find_map(|ev| match ev {
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                ..
            } => Some(*pos),
            _ => None,
        });
        let any_down = i.pointer.any_down();
        (
            i.focused,
            i.pointer.primary_pressed(),
            i.pointer.primary_released(),
            any_down,
            i.pointer.press_origin(),
            raw_press_pos,
            i.events
                .iter()
                .any(|ev| matches!(ev, egui::Event::PointerGone)),
        )
    });

    if !focused || pointer_gone {
        // 失焦/指针丢失时不能直接忘掉一次仍按住的非画布/画布手势：
        // 旧松手若之后到达，必须被拦到本次按压结束，下一次新按下再重新归属。
        if any_down || primary_released || pointer_gesture(ctx).is_some() {
            let press_pos = pointer_gesture(ctx)
                .map(|g| g.press_pos)
                .or(press_origin)
                .unwrap_or(egui::Pos2::ZERO);
            store_pointer_gesture(
                ctx,
                Some(PointerGesture {
                    viewport: vp,
                    doc_id,
                    owner: PointerGestureOwner::Other,
                    press_pos,
                }),
            );
        } else {
            store_pointer_gesture(ctx, None);
        }
        return;
    }

    // 同一帧按下又松开：press_origin 已被 egui 清空，取原始事件中的按下点。
    if let Some(pos) = raw_press_pos.or(if primary_pressed { press_origin } else { None }) {
        let hud_hit = hud_rect(ctx).is_some_and(|rect| rect.contains(pos));
        let foreground = ctx.layer_id_at(pos).is_some_and(|layer| {
            matches!(layer.order, egui::Order::Foreground | egui::Order::Tooltip)
        });
        let blocked_by_popup = popup_blocks_pointer(ctx);
        let owner = if hud_hit && !foreground && !blocked_by_popup {
            PointerGestureOwner::Hud
        } else if foreground || blocked_by_popup || !music_rect.contains(pos) {
            PointerGestureOwner::Other
        } else {
            PointerGestureOwner::Canvas
        };
        store_pointer_gesture(
            ctx,
            Some(PointerGesture {
                viewport: vp,
                doc_id,
                owner,
                press_pos: pos,
            }),
        );
        return;
    }

    if any_down || primary_released {
        if let Some(mut gesture) = pointer_gesture(ctx) {
            if gesture.doc_id != doc_id {
                // 旧文档仍按住的松手不得投到新文档视图。
                gesture.doc_id = doc_id;
                gesture.owner = PointerGestureOwner::Other;
                store_pointer_gesture(ctx, Some(gesture));
            }
            return;
        }
        // 没有看到本帧按下事件（例如 PR 视图刚出现时指针已按下）：
        // 保守归非画布，直到本次按压结束。
        let pos = press_origin.unwrap_or(egui::Pos2::ZERO);
        store_pointer_gesture(
            ctx,
            Some(PointerGesture {
                viewport: vp,
                doc_id,
                owner: PointerGestureOwner::Other,
                press_pos: pos,
            }),
        );
    } else {
        store_pointer_gesture(ctx, None);
    }
}

/// 当前指针手势是否由非画布对象（HUD/滚动条/标尺等）起手并独占。
pub(crate) fn canvas_pointer_blocked(ctx: &egui::Context) -> bool {
    let Some(gesture) = pointer_gesture(ctx) else {
        return false;
    };
    let active = ctx.input(|i| {
        i.pointer.any_down() || i.pointer.primary_released() || i.pointer.primary_pressed()
    });
    active && gesture.owner != PointerGestureOwner::Canvas
}

/// 读取当前视口手势归属（测试/诊断）。
#[cfg(test)]
pub(crate) fn pointer_gesture_owner(ctx: &egui::Context) -> Option<PointerGestureOwner> {
    pointer_gesture(ctx).map(|g| g.owner)
}

fn hud_rects_id() -> egui::Id {
    egui::Id::unique("yinhe_edit_hud_pointer_rects")
}

/// 登记当前视口编辑 HUD 的实际矩形，供画布输入层判断遮挡/手势归属。
///
/// HUD 自己不进入 `egui::Popup::is_any_open`，避免常驻浮岛永久屏蔽全局快捷键。
pub(crate) fn register_hud_rect(ctx: &egui::Context, rect: egui::Rect) {
    let vp = ctx.viewport_id();
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<std::collections::BTreeMap<egui::ViewportId, egui::Rect>>(
            hud_rects_id(),
        )
        .insert(vp, rect);
    });
}

/// 清除当前视口的 HUD 指针占用（HUD 隐藏或 PR 未渲染时）。
pub(crate) fn clear_hud_rect(ctx: &egui::Context) {
    let vp = ctx.viewport_id();
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<std::collections::BTreeMap<egui::ViewportId, egui::Rect>>(
            hud_rects_id(),
        )
        .remove(&vp);
    });
}

fn hud_rect(ctx: &egui::Context) -> Option<egui::Rect> {
    let vp = ctx.viewport_id();
    ctx.data(|d| {
        d.get_temp::<std::collections::BTreeMap<egui::ViewportId, egui::Rect>>(hud_rects_id())
            .and_then(|m| m.get(&vp).copied())
    })
}

/// HUD 是否占用当前指针输入：
/// - 指针悬停在 HUD 上：阻止画布滚动/点击穿过；
/// - 手势起手于 HUD（按下原点在 HUD 内）：整个拖动/抬起期间都归 HUD，拖出面板也不落音符；
/// - 手势起手于画布并穿越 HUD：仍由画布收到移动和松手（不阻止）。
pub(crate) fn hud_blocks_pointer(ctx: &egui::Context) -> bool {
    let pointer = ctx.input(|i| i.pointer.clone());
    let active = pointer.any_down() || pointer.primary_released() || pointer.primary_pressed();
    if active {
        // 优先使用跨帧保存的按下归属：egui 在 release 帧已清空 press_origin，
        // 不能用松手位置或 None 重新解释归属。
        if let Some(gesture) = pointer_gesture(ctx) {
            return gesture.owner == PointerGestureOwner::Hud;
        }
        let Some(rect) = hud_rect(ctx) else {
            return false;
        };
        return pointer
            .press_origin()
            .is_some_and(|origin| rect.contains(origin));
    }
    hud_rect(ctx).is_some_and(|rect| pointer.hover_pos().is_some_and(|pos| rect.contains(pos)))
}

/// 位置 `pos` 处是否有弹窗/浮层（Foreground/Tooltip）或常驻 HUD 覆盖。
///
/// 该类浮层消费指针交互；视图交互与焦点判定用它排除"被遮挡的落点"
/// （如点击下拉菜单项时，坐标仍在菜单下方的视图矩形内）。
pub(crate) fn overlay_at(ctx: &egui::Context, pos: egui::Pos2) -> bool {
    if hud_blocks_pointer(ctx) && hud_rect(ctx).is_some_and(|rect| rect.contains(pos)) {
        return true;
    }
    ctx.layer_id_at(pos)
        .is_some_and(|layer| matches!(layer.order, egui::Order::Foreground | egui::Order::Tooltip))
}

// 已下沉至 yinhe-editor-core::quantize，薄壳 re-export 保持调用方不变
pub use yinhe_editor_core::quantize::{snap_tick, snap_tick_ceil, snap_tick_floor};

// ── Hover tooltip ──

/// 格式化带符号的数值：正用 `+`，负用 `-`。
pub(crate) fn format_signed(label: &str, v: i64) -> String {
    let sign = if v >= 0 { "+" } else { "-" };
    format!("{} {} {}", sign, v.abs(), label)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 回归：纵向 PR 的纯垂直滚动只移动时间轴，音高轴（X）必须保持不动。
    #[test]
    fn vertical_pr_wheel_only_moves_time_axis() {
        let ctx = egui::Context::default();
        let mut view = yinhe_types::PianoRollView::default();
        view.set_orientation(yinhe_types::Orientation::Vertical);
        let mut cursor_tick: Option<f64> = None;
        let mut follow = FollowMode::None;
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));

        let wheel = |dx: f32, dy: f32, phase: egui::TouchPhase| egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(dx, dy),
            phase,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::NONE,
        };

        let mut run = |events: Vec<egui::Event>, view: &mut yinhe_types::PianoRollView| {
            let raw = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let out = ctx.run_ui(raw, |ui| {
                let rect = ui.max_rect();
                crate::view_interaction::handle_input(
                    ui,
                    rect,
                    view,
                    &mut cursor_tick,
                    0.0,
                    None,
                    None,
                    Some(rect),
                    false,
                    &mut follow,
                    &Tool::Select,
                );
            });
            out.drop_without_applying_deltas();
        };

        run(vec![egui::Event::PointerMoved(screen.center())], &mut view);
        view.clamp_scroll(800.0, 600.0, 10_000_000.0);
        let initial_cross = view.base.scroll_x;

        // 纯垂直分量：时间轴滚动，音高轴不能跟着动。
        run(
            vec![
                wheel(0.0, 80.0, egui::TouchPhase::Start),
                wheel(0.0, 80.0, egui::TouchPhase::Move),
            ],
            &mut view,
        );
        view.clamp_scroll(800.0, 600.0, 10_000_000.0);
        assert!(
            view.base.scroll_y != 0.0,
            "纵向滚动应移动时间轴 scroll_y，实际 {:.3}",
            view.base.scroll_y
        );
        assert_eq!(
            view.base.scroll_x, initial_cross,
            "时间滚动不得带动音高轴（否则音符斜 45°）"
        );
    }

    /// 回归：垂直/水平滚轮经 handle_input 应平移视图 scroll（AR 与通道 AR 共用路径）。
    #[test]
    fn handle_input_wheel_pans_view() {
        let ctx = egui::Context::default();
        let mut view = yinhe_types::ArrangementView::default();
        let mut cursor_tick: Option<f64> = None;
        let mut follow = FollowMode::None;
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));

        let mut run = |events: Vec<egui::Event>, view: &mut yinhe_types::ArrangementView| {
            let raw = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let out = ctx.run_ui(raw, |ui| {
                let rect = ui.max_rect();
                crate::view_interaction::handle_input(
                    ui,
                    rect,
                    view,
                    &mut cursor_tick,
                    0.0,
                    None,
                    None,
                    Some(rect),
                    false,
                    &mut follow,
                    &Tool::Select,
                );
            });
            out.drop_without_applying_deltas();
        };

        // 指针先进入区域（建立 hover）。
        run(vec![egui::Event::PointerMoved(screen.center())], &mut view);
        // 垂直滚轮（向下滚 = delta.y 负）：scroll_y 应增加。
        run(
            vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -120.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut view,
        );
        assert!(
            view.base.scroll_y > 0.0,
            "垂直滚轮应更新 scroll_y，实际 {:.3}",
            view.base.scroll_y
        );
        // 水平滚轮（内容右移语义）：scroll_x 应减少。
        run(
            vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(120.0, 0.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut view,
        );
        assert!(
            view.base.scroll_x < 0.0,
            "水平滚轮应更新 scroll_x（内容右移 = 视口左移），实际 {:.3}",
            view.base.scroll_x
        );
    }

    #[test]
    fn snap_tick_no_bar_line() {
        let result = snap_tick(500.0, QuantizePreset::Fraction(1, 4), 480, None);
        assert_eq!(result, 480.0);
    }

    #[test]
    fn snap_tick_at_bar_start() {
        let result = snap_tick(0.0, QuantizePreset::Fraction(1, 4), 480, None);
        assert_eq!(result, 0.0);
    }

    #[test]
    fn snap_tick_sixteenth_quantize() {
        let result = snap_tick(130.0, QuantizePreset::Fraction(1, 16), 480, None);
        assert_eq!(result, 120.0);
    }

    #[test]
    fn snap_tick_with_bar_line_data() {
        let events = [];
        let result = snap_tick(
            500.0,
            QuantizePreset::Fraction(1, 4),
            480,
            Some((480, 4, 2, &events)),
        );
        // In 4/4 at 480tpb, bar 1 spans 0..1920
        // tick 500 → offset from bar_start=0 is 500, snapped to 480
        assert_eq!(result, 480.0);
    }

    #[test]
    fn snap_tick_near_next_bar() {
        let events = [];
        // tick 1910 is very close to next bar at 1920
        let result = snap_tick(
            1910.0,
            QuantizePreset::Fraction(1, 4),
            480,
            Some((480, 4, 2, &events)),
        );
        // 1910 - 0 = 1910 offset, snapped to 1920 (4*480), but distance to next_bar(1920) = 10
        // distance to grid_tick(1920) = 0, so grid_tick wins
        assert_eq!(result, 1920.0);
    }

    #[test]
    fn snap_tick_inside_bar_with_3_4() {
        let events = [];
        // 3/4 at 480tpb → ticks_per_bar = 1440
        let result = snap_tick(
            500.0,
            QuantizePreset::Fraction(1, 4),
            480,
            Some((480, 3, 2, &events)),
        );
        // offset = 500, snapped to 480
        assert_eq!(result, 480.0);
    }

    #[test]
    fn snap_tick_zero_ppq() {
        // ppq=0 → interval=0 → returns tick unchanged
        let result = snap_tick(100.0, QuantizePreset::Fraction(1, 4), 0, None);
        assert_eq!(result, 100.0);
    }

    #[test]
    fn snap_tick_large_tick() {
        // 100000 / 480 = 208.33 → round to 208 → 208*480 = 99840
        let result = snap_tick(100000.0, QuantizePreset::Fraction(1, 4), 480, None);
        assert_eq!(result, 99840.0);
    }

    /// 浮层判定回归：Foreground 层（下拉菜单/弹窗所在层）覆盖的坐标应被
    /// 识别为 overlay；普通背景区域不是。修复"点击量化弹窗项误切聚焦视图"
    /// 依赖该判定。
    #[test]
    fn overlay_at_detects_foreground_layer() {
        let ctx = egui::Context::default();
        let inside = egui::pos2(150.0, 130.0);
        let outside = egui::pos2(10.0, 10.0);
        // 前两帧：在 Foreground 层注册一块"弹窗"区域（层矩形与可见性下一帧生效）。
        for _ in 0..2 {
            ctx.run_ui(Default::default(), |ui| {
                egui::Area::new(egui::Id::unique("overlay_test_popup"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(egui::pos2(100.0, 100.0))
                    .show(ui.ctx(), |ui| {
                        ui.add_sized([100.0, 60.0], egui::Label::new("popup"));
                    });
            })
            .drop_without_applying_deltas();
        }
        // 第三帧：判定。
        ctx.run_ui(Default::default(), |_ui| {
            assert!(overlay_at(&ctx, inside), "弹窗区域应识别为浮层");
            assert!(!overlay_at(&ctx, outside), "空白区域不应识别为浮层");
        })
        .drop_without_applying_deltas();
    }

    /// 回归：弹层打开期间点击外部关闭的那一次点击不得穿透到底层视图；
    /// 下一帧弹层已关闭，底层点击才恢复。
    #[test]
    fn outside_click_closing_popup_does_not_passthrough() {
        use egui_kittest::Harness;

        #[derive(Default)]
        struct St {
            target_clicks: usize,
        }

        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(260.0, 220.0))
            .build_ui_state(
                |ui, st: &mut St| {
                    let top =
                        egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(80.0, 24.0));
                    let btn = ui.interact(
                        top,
                        egui::Id::unique("popup_parent_button"),
                        egui::Sense::click(),
                    );
                    egui::Popup::from_toggle_button_response(&btn)
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .show(|ui| {
                            ui.label("popup item");
                        });
                    let target =
                        egui::Rect::from_min_size(egui::pos2(20.0, 120.0), egui::vec2(180.0, 60.0));
                    let resp = ui.interact(
                        target,
                        egui::Id::unique("popup_underlying_target"),
                        egui::Sense::click(),
                    );
                    if resp.clicked() && pointer_hits(ui, target) {
                        st.target_clicks += 1;
                    }
                    record_popup_state(ui.ctx());
                },
                St::default(),
            );
        h.run();
        crate::test_support::click_at(&mut h, egui::pos2(60.0, 32.0));
        assert!(egui::Popup::is_any_open(&h.ctx), "点击按钮应打开弹层");
        crate::test_support::click_at(&mut h, egui::pos2(100.0, 150.0));
        assert_eq!(h.state().target_clicks, 0, "关闭弹层的点击不得穿透到底层");
        crate::test_support::click_at(&mut h, egui::pos2(100.0, 150.0));
        assert_eq!(h.state().target_clicks, 1, "弹层关闭后的点击应正常到达底层");
    }
}
