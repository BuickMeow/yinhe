use eframe::egui;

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

/// 应用级会话置顶状态：仅当前进程会话有效，不写工程/设置。
fn pinned_id() -> egui::Id {
    egui::Id::unique("yinhe.window_pinned")
}

/// 当前是否处于应用级置顶（子窗口 builder 继承该层级）。
pub(crate) fn window_pinned(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(pinned_id()))
        .unwrap_or(false)
}

/// 同步应用级置顶：主窗口立即发 `WindowLevel`，子窗口由各自 builder
/// 每帧读取同一状态自动跟进（egui 对 builder 变更下发命令）。
pub(crate) fn sync_window_pinned(ctx: &egui::Context, pinned: bool) {
    let changed = ctx.data_mut(|d| {
        let prev = d.get_temp::<bool>(pinned_id()).unwrap_or(false);
        if prev != pinned {
            d.insert_temp(pinned_id(), pinned);
            true
        } else {
            false
        }
    });
    if changed {
        let level = if pinned {
            egui::WindowLevel::AlwaysOnTop
        } else {
            egui::WindowLevel::Normal
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(level));
    }
}

fn inherited_window_level(ctx: &egui::Context) -> egui::WindowLevel {
    if window_pinned(ctx) {
        egui::WindowLevel::AlwaysOnTop
    } else {
        egui::WindowLevel::Normal
    }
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
    let mut vb = viewport_builder(ctx, title, size, resizable);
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
#[cfg(test)]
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

/// 统一子窗口 builder：无边框自定义标题栏样式 + 继承应用级置顶层级。
pub(crate) fn viewport_builder(
    ctx: &egui::Context,
    title: &str,
    size: [f32; 2],
    resizable: bool,
) -> egui::ViewportBuilder {
    let mut vb = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(size)
        .with_resizable(resizable)
        .with_window_level(inherited_window_level(ctx));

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

/// 旧式弹窗标题栏的平台布局结果（标题居中，左右按控制区避让）。
struct LegacyTitleLayout {
    title_center: egui::Pos2,
    title_max_width: f32,
    close_rect: Option<egui::Rect>,
    drag_rect: egui::Rect,
}

fn legacy_title_layout(
    bar_rect: egui::Rect,
    side: crate::chrome::titlebar_layout::ControlSide,
    fullscreen: bool,
) -> LegacyTitleLayout {
    use crate::chrome::titlebar_layout::{ControlSide, TITLE_CONTROL_GAP, TitleBarInsets};
    let height = crate::theme::TITLE_BAR_H;
    // 调用方传入的 Ui::max_rect() 可能是整个面板（CentralPanel 内容之后绘制），
    // 标题条只占顶部 32 高，不能把整个 max_rect 当标题栏。
    let bar_rect = egui::Rect::from_min_size(bar_rect.min, egui::vec2(bar_rect.width(), height));
    let left = TitleBarInsets::dialog(side, fullscreen, 1.0).left;
    let close_rect = match side {
        ControlSide::Right => Some(egui::Rect::from_min_size(
            egui::pos2(bar_rect.max.x - height, bar_rect.min.y),
            egui::vec2(height, height),
        )),
        ControlSide::Left => None,
    };
    let right_zone = match side {
        ControlSide::Right => height,
        ControlSide::Left => 0.0,
    };
    let drag_left = (bar_rect.min.x + left).min(bar_rect.max.x);
    let drag_rect = egui::Rect::from_min_max(
        egui::pos2(drag_left, bar_rect.min.y),
        egui::pos2((bar_rect.max.x - right_zone).max(drag_left), bar_rect.max.y),
    );
    let insets = TitleBarInsets {
        left,
        right: right_zone,
    };
    LegacyTitleLayout {
        title_center: bar_rect.center(),
        title_max_width: insets.centered_title_max_width(bar_rect.width(), TITLE_CONTROL_GAP),
        close_rect,
        drag_rect,
    }
}

/// 单行居中标题，超出可用宽度时从末尾截断并加省略号。
fn legacy_title_galley(ui: &egui::Ui, title: &str, max_width: f32) -> std::sync::Arc<egui::Galley> {
    let font = egui::FontId::proportional(crate::scaling::scaled_font(
        ui.ctx(),
        crate::theme::SUB_TITLE_FONT,
    ));
    let color = crate::theme::text_bright();
    let full = ui
        .painter()
        .layout_no_wrap(title.to_owned(), font.clone(), color);
    if full.size().x <= max_width || title.is_empty() {
        return full;
    }
    let chars: Vec<char> = title.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let mut candidate: String = chars[..mid].iter().collect();
        candidate.push('…');
        let g = ui.painter().layout_no_wrap(candidate, font.clone(), color);
        if g.size().x <= max_width {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut out: String = chars[..lo].iter().collect();
    out.push('…');
    ui.painter().layout_no_wrap(out, font, color)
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
    title_bar_for_side(
        ui,
        title,
        close,
        allow_maximize,
        crate::chrome::titlebar_layout::ControlSide::current(),
    );
}

fn title_bar_for_side(
    ui: &mut egui::Ui,
    title: &str,
    close: &mut bool,
    allow_maximize: bool,
    side: crate::chrome::titlebar_layout::ControlSide,
) {
    let height = crate::theme::TITLE_BAR_H;
    let full_rect = ui.max_rect();
    let bar_rect = egui::Rect::from_min_size(full_rect.min, egui::vec2(full_rect.width(), height));
    let fullscreen = ui.input(|i| i.viewport().fullscreen).unwrap_or(false);
    let layout = legacy_title_layout(bar_rect, side, fullscreen);
    crate::widgets::a11y::node(
        ui,
        ui.scope_id().with("a11y_title_bar"),
        egui::Role::TitleBar,
        title,
        bar_rect,
    );

    // 不画背景条：弹窗的 CentralPanel frame 已铺满 app_bg（叠两层是 bug）。

    // ── Close button (right side, non-macOS only) ──
    if let Some(close_rect) = layout.close_rect {
        let close_resp = ui.interact(
            close_rect,
            ui.scope_id().with("dialog_close"),
            egui::Sense::click(),
        );
        crate::widgets::a11y::name_button(&close_resp, rust_i18n::t!("hint.title_bar.close"));
        paint_close_button(
            ui.painter(),
            close_rect,
            close_resp.hovered(),
            close_resp.is_pointer_button_down_on(),
        );
        if close_resp.clicked() {
            *close = true;
        }
    }

    // ── Title (centered, clears both control zones) ──
    let galley = legacy_title_galley(ui, title, layout.title_max_width);
    ui.painter().galley(
        egui::pos2(
            layout.title_center.x - galley.size().x * 0.5,
            layout.title_center.y - galley.size().y * 0.5,
        ),
        galley,
        crate::theme::text_bright(),
    );

    // ── Drag region (both platforms) ──
    // 用固定 Id（非 next_auto_id），否则双击跨帧 Id 变化导致 double_clicked 永远为 false。
    // 非 macOS 的关闭按钮区域必须从拖拽矩形里扣掉：egui 命中测试对重叠控件取
    // 最后注册的那个，若拖拽区盖住关闭按钮，X 会悬停有反馈但点击被拖拽吞掉。
    // macOS 的左侧红绿灯同样不参与我们的拖拽。
    let drag_resp = ui.interact(
        layout.drag_rect,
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
    use super::{legacy_title_layout, was_reopened};
    use crate::chrome::titlebar_layout::{ControlSide, TRAFFIC_LIGHT_INSET};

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
        let other = legacy_title_layout(bar, ControlSide::Right, false);
        let close = other.close_rect.expect("非 macOS 应绘制自绘关闭按钮");
        assert!(
            other.drag_rect.max.x <= close.min.x && other.drag_rect.intersect(close).area() == 0.0,
            "自绘关闭按钮与拖拽区域重叠: drag={:?}, close={close:?}",
            other.drag_rect
        );
        assert_eq!(other.drag_rect.max.x, bar.max.x - h);
        assert_eq!(other.title_center.x, bar.center().x);

        // macOS 原生红绿灯占左侧，拖拽区域从红绿灯右侧开始且不画自绘关闭按钮。
        let mac = legacy_title_layout(bar, ControlSide::Left, false);
        assert!(mac.close_rect.is_none());
        assert_eq!(mac.title_center.x, bar.center().x);
        assert_eq!(mac.drag_rect.min.x, bar.min.x + TRAFFIC_LIGHT_INSET);
        assert_eq!(mac.drag_rect.max.x, bar.max.x);
        assert!(
            mac.title_max_width <= bar.width() - 2.0 * TRAFFIC_LIGHT_INSET,
            "居中标题必须在红绿灯与右侧留白内：{}",
            mac.title_max_width
        );
    }

    /// `title_bar` 在 CentralPanel 内容之后调用，此时 `ui.max_rect()` 是整个
    /// 窗口内容区，而不是 32 高标题条。标题、拖动区和关闭按钮都必须落在
    /// 顶部 32 高条带内，否则整个窗口会被当成标题栏（标题跑到正中间、
    /// 拖动区吞掉全部点击，欢迎页按钮全部失效）。
    #[test]
    fn legacy_title_layout_stays_in_top_strip_of_tall_panel() {
        let h = crate::theme::TITLE_BAR_H;
        let panel = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(620.0, 560.0));
        for side in [ControlSide::Left, ControlSide::Right] {
            let layout = legacy_title_layout(panel, side, false);
            assert_eq!(layout.drag_rect.min.y, panel.min.y);
            assert_eq!(layout.drag_rect.max.y, panel.min.y + h);
            assert_eq!(layout.title_center.y, panel.min.y + h * 0.5);
            if let Some(close) = layout.close_rect {
                assert_eq!(close.min.y, panel.min.y);
                assert_eq!(close.max.y, panel.min.y + h);
            }
        }
    }

    /// 标题栏后面的内容按钮必须能用真实指针点击：标题栏拖动层只覆盖
    /// 顶部 32 高，不能像整窗遮罩那样吞掉内容区点击。
    #[test]
    fn legacy_title_bar_keeps_content_pointer_clickable() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable as _;

        #[derive(Default)]
        struct St {
            clicks: usize,
            closed: bool,
        }

        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(620.0, 560.0))
            .build_ui_state(
                |ui, st: &mut St| {
                    ui.add_space(80.0);
                    if ui.button("Action").clicked() {
                        st.clicks += 1;
                    }
                    crate::chrome::dialog::title_bar(ui, "Yinhe", &mut st.closed, false);
                },
                St::default(),
            );
        h.run();
        let button = h.get_by_label("Action").rect();
        crate::test_support::click_at(&mut h, button.center());
        assert_eq!(h.state().clicks, 1, "标题栏不能吞掉内容区按钮的指针点击");

        let bar = h.get_by_role_and_label(egui::Role::TitleBar, "Yinhe");
        let bar_rect = bar.rect();
        assert!(
            (bar_rect.height() - crate::theme::TITLE_BAR_H).abs() < 0.5,
            "TitleBar 语义节点只覆盖顶部 32 高：{bar_rect:?}"
        );
        assert!(
            bar_rect.width() > 0.0,
            "TitleBar 语义节点应覆盖整条：{bar_rect:?}"
        );
    }

    /// 应用级置顶：子窗口 builder 继承 AlwaysOnTop，取消后回 Normal。
    #[test]
    fn viewport_builder_inherits_window_pin_level() {
        let ctx = egui::Context::default();
        assert!(!super::window_pinned(&ctx));
        assert_eq!(
            super::viewport_builder(&ctx, "t", [200.0, 100.0], false).window_level,
            Some(egui::WindowLevel::Normal)
        );
        super::sync_window_pinned(&ctx, true);
        assert!(super::window_pinned(&ctx));
        assert_eq!(
            super::viewport_builder(&ctx, "t", [200.0, 100.0], false).window_level,
            Some(egui::WindowLevel::AlwaysOnTop)
        );
        assert_eq!(
            super::centered_viewport_builder(&ctx, "t", [200.0, 100.0], false).window_level,
            Some(egui::WindowLevel::AlwaysOnTop)
        );
        super::sync_window_pinned(&ctx, false);
        assert_eq!(
            super::viewport_builder(&ctx, "t", [200.0, 100.0], false).window_level,
            Some(egui::WindowLevel::Normal)
        );
    }
}
