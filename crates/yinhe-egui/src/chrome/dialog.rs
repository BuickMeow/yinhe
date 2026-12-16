use eframe::egui;
#[cfg(not(target_os = "macos"))]
use egui_material_icons::icons::*;
#[cfg(not(target_os = "macos"))]
use rust_i18n::t;

/// Bring a child viewport to the front if it already exists.
///
/// 统一约定（所有弹窗打开动作都必须遵守）：
/// - egui 不会在用户通过主窗口 UI 再次「打开」一个已存在的子窗口时自动把它
///   带到前台（直接点击子窗口本身会，那是 OS 行为）。
/// - 因此每个「打开窗口」的动作入口（菜单项 / 按钮 / 右键菜单 / 快捷键）
///   都要调用本函数一次：窗口已存在则 `Visible(true)` + `Focus` 拉回前台；
///   尚不存在时命令排队，窗口创建后自然显示在前台，无副作用。
/// - 不要在每帧渲染处调用——那会让子窗口永久抢焦点，用户无法操作主窗口。
///
/// 已有的统一收敛点示例：`App::set_float_panel`（音轨属性/工程设置浮窗）、
/// `App::open_tap_tempo_dialog`、`App::open_filter_dialog`。
pub(crate) fn raise_viewport(ctx: &egui::Context, id: egui::ViewportId) {
    ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Visible(true));
    ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Focus);
}

/// Build a `ViewportBuilder` for a dialog window, matching the main window's
/// custom chrome style (no native title bar).
/// viewport 首帧（上次未打开）时拉到前台。
///
/// `show_viewport_immediate` 只在"打开"的帧声明窗口，停止调用即销毁原生
/// 窗口。因此用**上一帧是否还在声明**来判定重新打开：记录上次声明的帧号，
/// 若与当前帧不连续（隔了至少一帧）或从未声明过，就拉一次前台。
///
/// 不能只在 `ctx.data` 里记一个永不复位的 bool：那样第二次打开时
/// 窗口会留在后台（用户点"打开"看起来毫无反应）。
pub(crate) fn raise_on_open(ctx: &egui::Context, id: egui::ViewportId) {
    let key = egui::Id::unique(("viewport_was_open", id));
    let now = ctx.cumulative_frame_nr();
    let reopened = was_reopened(ctx.data(|d| d.get_temp::<u64>(key)), now);
    if reopened {
        raise_viewport(ctx, id);
    }
    ctx.data_mut(|d| d.insert_temp(key, now));
}

/// 上次声明的帧号 → 本次是否算"重新打开"。
///
/// 连续帧（`now == last + 1`）说明窗口一直声明着，不能抢焦点；隔帧或
/// 从未声明过（`None` / `u64::MAX` 关闭标记）都视为重新打开。
fn was_reopened(last: Option<u64>, now: u64) -> bool {
    // `u64::MAX` 是关闭标记：`checked_add` 溢出成 None，直接判为重新打开。
    match last.and_then(|last| last.checked_add(1)) {
        Some(next) => now > next,
        None => true,
    }
}

/// 复位"上帧已打开"标记（窗口关闭时调用）。
pub(crate) fn mark_viewport_closed(ctx: &egui::Context, id: egui::ViewportId) {
    // 写入一个不可能与下一帧连续的帧号：下次声明必然被判定为重新打开。
    ctx.data_mut(|d| {
        d.insert_temp(egui::Id::unique(("viewport_was_open", id)), u64::MAX);
    });
}

/// 关闭一个子窗口视口：发 `Visible(false)` 并复位"上帧已打开"标记。
/// 浮动面板与弹窗的统一关闭路径（下次打开时 `raise_viewport` 重新拉前台）。
pub(crate) fn close_viewport(ctx: &egui::Context, id: egui::ViewportId) {
    ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Visible(false));
    mark_viewport_closed(ctx, id);
}

/// 以主窗口中心为锚点创建对话框窗口（首次打开时居中于主窗口）。
///
/// 浮动面板有自己持久化的位置，仍用 [`viewport_builder`] + `with_position`；
/// 各类模态/工具对话框统一走这里，避免操作系统把新窗口甩到屏幕角落。
pub(crate) fn centered_viewport_builder(
    ctx: &egui::Context,
    title: &str,
    size: [f32; 2],
    resizable: bool,
) -> egui::ViewportBuilder {
    let mut size = size;
    if resizable
        && let Some(screen) = ctx.input(|i| i.viewport().monitor_size)
        && screen.x > 0.
        && screen.y > 0.
    {
        // 保留标题栏操作空间，使用最终尺寸居中。副屏坐标可能为负。
        size[0] = size[0].min((screen.x - 2. * EDGE as f32).max(1.));
        size[1] = size[1].min((screen.y - 2. * crate::theme::TITLE_BAR_H).max(1.));
    }
    let mut vb = viewport_builder(title, size, resizable);
    if let Some(parent) = ctx.input(|i| i.viewport().outer_rect.or(i.viewport().inner_rect)) {
        let pos = parent.center() - egui::vec2(size[0], size[1]) * 0.5;
        vb = vb.with_position(pos);
    }
    vb
}

pub(crate) const EDGE: i8 = 12;

/// 短弹窗按真实段落、控件行及可见列表项确定初始尺寸。列表调用方负责滚动。
pub(crate) fn content_size(
    ctx: &egui::Context,
    width: f32,
    paragraphs: &[&str],
    rows: usize,
) -> [f32; 2] {
    content_size_impl(
        ctx,
        width,
        paragraphs,
        rows,
        super::dialog_buttons::btn_zone_h(ctx),
    )
}

/// 无底部确认区的常驻工具窗口尺寸：内容撑高，不预留按钮区。
pub(crate) fn content_size_without_buttons(
    ctx: &egui::Context,
    width: f32,
    paragraphs: &[&str],
    rows: usize,
) -> [f32; 2] {
    content_size_impl(ctx, width, paragraphs, rows, 0.0)
}

fn content_size_impl(
    ctx: &egui::Context,
    width: f32,
    paragraphs: &[&str],
    rows: usize,
    bottom_zone: f32,
) -> [f32; 2] {
    let scale = |n| crate::scaling::scaled_font(ctx, n);
    let width = width.max(scale(width));
    let style = ctx.global_style();
    let font = egui::TextStyle::Body.resolve(&style);
    let gap = style.spacing.item_spacing.y;
    let text: f32 = ctx.fonts_mut(|fonts| {
        paragraphs
            .iter()
            .map(|p| {
                fonts
                    .layout(
                        (*p).to_owned(),
                        font.clone(),
                        egui::Color32::WHITE,
                        width - 2. * EDGE as f32,
                    )
                    .size()
                    .y
                    + gap
            })
            .sum()
    });
    let body = text
        + rows as f32
            * (crate::scaling::scaled_font(ctx, crate::ui_kit::tokens::density::DIALOG_CONTROL_H)
                + gap
                + crate::theme::GAP_TIGHT);
    let height =
        crate::theme::TITLE_BAR_H + gap + 2. * crate::theme::GAP + body + bottom_zone + EDGE as f32;
    [width.ceil(), height.ceil()]
}

/// 标准弹窗内容边距：左右/下 12px，顶部由 title_bar 自身占位。
pub(crate) fn body_frame() -> egui::Frame {
    egui::Frame::new().inner_margin(egui::Margin {
        left: EDGE,
        right: EDGE,
        top: 0,
        bottom: EDGE,
    })
}

pub(crate) fn viewport_builder(
    title: &str,
    size: [f32; 2],
    resizable: bool,
) -> egui::ViewportBuilder {
    let mut vb = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(size)
        .with_resizable(resizable);

    #[cfg(target_os = "macos")]
    {
        vb = vb
            .with_transparent(true)
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false);
    }

    #[cfg(not(target_os = "macos"))]
    {
        vb = vb.with_decorations(false);
    }

    vb
}

/// 对话框内容区标准布局：主体内容占满按钮行以上的空间，按钮行贴底。
///
/// `btn_zone_h` 是底部按钮区预留高度（按钮行 + 上方间距）。
///
/// **几何显式给出**，不依赖 `bottom_up` 的隐式落位：曾经用
/// `allocate_ui_with_layout(bottom_up)` 时，按钮行被顶到预留区的顶部，
/// 于是右边距 0、下边距却多出一大截（未保存弹窗的按钮"贴右不贴下"）。
/// 这里把按钮行的 rect 直接算出来：底部与内容区底缘对齐、宽度占满，
/// 右/下留白因此都由调用方的内边距统一决定，天然相等。
pub(crate) fn content_with_bottom_buttons(
    ui: &mut egui::Ui,
    btn_zone_h: f32,
    content: impl FnOnce(&mut egui::Ui),
    buttons: impl FnOnce(&mut egui::Ui),
) {
    let avail = ui.available_rect_before_wrap();
    if avail.width() <= 0.0 || avail.height() <= 0.0 {
        return;
    }
    let btn_h = crate::scaling::scaled_font(ui.ctx(), crate::chrome::dialog_buttons::BTN_H)
        .min(avail.height());
    let zone_h = btn_zone_h.min(avail.height());

    // 按钮行贴在预留区的最底部：行底 = 内容区底缘。
    let row_top = (avail.max.y - btn_h).max(avail.min.y);
    let content_bottom = (avail.max.y - zone_h).max(avail.min.y);
    let content_rect = egui::Rect::from_min_max(avail.min, egui::pos2(avail.max.x, content_bottom));
    let row_rect = egui::Rect::from_min_max(
        egui::pos2(avail.min.x, row_top),
        egui::pos2(avail.max.x, avail.max.y),
    );

    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(content_rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        move |ui| crate::widgets::control::roomy_scope(ui, content),
    );
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(row_rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
        move |ui| crate::widgets::control::roomy_scope(ui, buttons),
    );
    // 让父容器知道这段高度已被消费。
    ui.advance_cursor_after_rect(avail);
}

/// 绘制统一的 "X" 关闭按钮（对话框标题栏与文档 tab 共用）：
/// hover 时红色底 + 图标变白，按下时按统一按下增益加深，其余灰色。
pub(crate) fn paint_close_button(
    painter: &egui::Painter,
    rect: egui::Rect,
    hovered: bool,
    pressed: bool,
) {
    if hovered {
        let bg = if pressed {
            crate::theme::pressed_color(crate::theme::danger_hover())
        } else {
            crate::theme::danger_hover()
        };
        painter.rect_filled(rect, 4.0, bg);
    }
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        egui_material_icons::icons::ICON_CLOSE.codepoint,
        egui::FontId::new(
            crate::theme::ICON_FONT_SM,
            egui_material_icons::icons::ICON_CLOSE.font_family(),
        ),
        if hovered {
            crate::theme::contrast_fg()
        } else {
            crate::theme::text_muted()
        },
    );
}

/// 标题栏可拖拽区域：非 macOS 自绘 X 按钮占右侧 `TITLE_BAR_H` 宽，
/// 拖拽/双击区域必须让出这块，否则后注册的拖拽 `interact` 会抢走关闭点击。
fn dialog_drag_rect(bar_rect: egui::Rect, has_custom_close: bool) -> egui::Rect {
    let max_x = if has_custom_close {
        (bar_rect.max.x - crate::theme::TITLE_BAR_H).max(bar_rect.min.x)
    } else {
        bar_rect.max.x
    };
    egui::Rect::from_min_max(
        egui::pos2(bar_rect.min.x, bar_rect.min.y),
        egui::pos2(max_x, bar_rect.min.y + crate::theme::TITLE_BAR_H),
    )
}

/// Draw a custom title bar for a dialog window.
///
/// - macOS: draws a background colour strip, centered title, and drag
///   region. The native traffic-light buttons remain visible and functional
///   (via `with_fullsize_content_view`).
/// - Other platforms: draws an X close button on the right, centered title,
///   and drag region.
///
/// `allow_maximize`：窗口是否允许双击标题栏最大化/还原。只有
/// `viewport_builder(..., resizable = true)` 的弹窗才应传 `true`，
/// 保证"可最大化"与 macOS zoom 动画在各弹窗间一致。
///
/// Sets `*close = true` when the close button is clicked.
pub(crate) fn title_bar(ui: &mut egui::Ui, title: &str, close: &mut bool, allow_maximize: bool) {
    title_bar_impl(ui, title, close, allow_maximize, false);
}

/// 新设计弹窗标题栏：左对齐标题，保持 32px 高度与关闭/拖拽语义。
pub(crate) fn title_bar_left(
    ui: &mut egui::Ui,
    title: &str,
    close: &mut bool,
    allow_maximize: bool,
) {
    title_bar_impl(ui, title, close, allow_maximize, true);
}

fn title_bar_impl(
    ui: &mut egui::Ui,
    title: &str,
    close: &mut bool,
    allow_maximize: bool,
    align_left: bool,
) {
    #[cfg(target_os = "macos")]
    let _ = close;

    let height = crate::theme::TITLE_BAR_H;
    let bar_rect = ui.max_rect();

    // 不画背景条：弹窗的 CentralPanel frame 已铺满 app_bg（叠两层是 bug）。

    // ── Close button (right side, non-macOS only) ──
    #[cfg(not(target_os = "macos"))]
    {
        let close_rect = egui::Rect::from_min_size(
            egui::pos2(bar_rect.max.x - height, bar_rect.min.y),
            egui::vec2(height, height),
        );
        let close_resp = ui.interact(
            close_rect,
            ui.scope_id().with("dialog_close"),
            egui::Sense::click(),
        );
        crate::widgets::a11y::name_button(&close_resp, t!("hint.title_bar.close"));
        paint_close_button(
            &ui.painter(),
            close_rect,
            close_resp.hovered(),
            close_resp.is_pointer_button_down_on(),
        );
        if close_resp.clicked() {
            *close = true;
        }
    }

    // ── Title (centered for settings/tools, left-aligned for dialogs) ──
    if align_left {
        ui.painter().text(
            egui::pos2(bar_rect.min.x + 20.0, bar_rect.min.y + height / 2.0),
            egui::Align2::LEFT_CENTER,
            title,
            egui::FontId::proportional(crate::scaling::scaled_font(
                ui.ctx(),
                crate::theme::SUB_TITLE_FONT + 1.0,
            )),
            crate::theme::text_primary(),
        );
    } else {
        ui.painter().text(
            egui::pos2(bar_rect.center().x, bar_rect.min.y + height / 2.0),
            egui::Align2::CENTER_CENTER,
            title,
            egui::FontId::proportional(crate::scaling::scaled_font(
                ui.ctx(),
                crate::theme::SUB_TITLE_FONT,
            )),
            crate::theme::text_bright(),
        );
    }

    // ── Drag region (both platforms) ──
    // 用固定 Id（非 next_auto_id），否则双击跨帧 Id 变化导致 double_clicked 永远为 false。
    // 非 macOS 的关闭按钮区域必须从拖拽矩形里扣掉：egui 命中测试对重叠控件取
    // 最后注册的那个，若拖拽区盖住关闭按钮，X 会悬停有反馈但点击被拖拽吞掉。
    let drag_rect = dialog_drag_rect(bar_rect, cfg!(not(target_os = "macos")));
    let drag_resp = ui.interact(
        drag_rect,
        ui.scope_id().with("dialog_title_drag"),
        egui::Sense::click_and_drag(),
    );
    if drag_resp.dragged_by(egui::PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }
    // 双击标题栏切换最大化/还原（仅允许最大化的窗口；400ms 内两次单击空白区）
    const DOUBLE_CLICK_MS: f64 = 400.0;
    let dbl_id = ui.scope_id().with("dialog_title_dbl_click");
    if allow_maximize && drag_resp.clicked_by(egui::PointerButton::Primary) {
        let now = ui.input(|i| i.time);
        let last: f64 = ui.data_mut(|d| d.get_persisted(dbl_id)).unwrap_or(0.0);
        if now - last < DOUBLE_CLICK_MS / 1000.0 {
            let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
            ui.data_mut(|d| d.insert_persisted(dbl_id, 0.0));
        } else {
            ui.data_mut(|d| d.insert_persisted(dbl_id, now));
        }
    }

    // Reserve space
    ui.allocate_space(egui::vec2(0.0, height));
}

#[cfg(test)]
mod raise_tests {
    use super::{dialog_drag_rect, was_reopened};

    /// 连续声明 = 窗口仍开着，不能每帧抢焦点。
    #[test]
    fn consecutive_frames_do_not_raise() {
        assert!(!was_reopened(Some(10), 11));
        assert!(!was_reopened(Some(10), 10));
    }

    /// 中间断帧 = 原生窗口已销毁；再次声明必须拉回前台。
    #[test]
    fn gap_means_reopened() {
        assert!(was_reopened(Some(10), 12));
        assert!(was_reopened(None, 12));
        // 关闭标记
        assert!(was_reopened(Some(u64::MAX), 12));
    }

    /// 非 macOS 自绘关闭按钮区域不能被拖拽矩形覆盖，否则 egui 命中测试
    /// 会把点击交给后注册的 drag_resp，弹窗右上角 X 永远点不动。
    #[test]
    fn dialog_drag_rect_excludes_custom_close_button() {
        let h = crate::theme::TITLE_BAR_H;
        let bar = egui::Rect::from_min_size(egui::pos2(100.0, 20.0), egui::vec2(500.0, h));
        let close =
            egui::Rect::from_min_size(egui::pos2(bar.max.x - h, bar.min.y), egui::vec2(h, h));
        let custom = dialog_drag_rect(bar, true);
        assert!(
            custom.max.x <= close.min.x && custom.intersect(close).area() == 0.0,
            "自绘关闭按钮与拖拽区域重叠: custom={custom:?}, close={close:?}"
        );
        assert_eq!(custom.max.x, bar.max.x - h);

        // macOS 原生红绿灯不占用我们注册的关闭按钮，拖拽区域仍覆盖整条标题栏。
        assert_eq!(
            dialog_drag_rect(bar, false),
            egui::Rect::from_min_max(bar.min, egui::pos2(bar.max.x, bar.min.y + h))
        );
    }
}
