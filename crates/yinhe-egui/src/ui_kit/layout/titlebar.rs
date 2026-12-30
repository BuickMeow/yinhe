//! 标题栏平台分配：macOS 系统红绿灯在左，Windows/Linux 自绘按钮在右。
//!
//! 这里只给几何分配，不负责绘制。主标题栏（`chrome::title_bar`）、旧式弹窗
//! 标题栏（`chrome::dialog`）与 UI Kit 弹窗标题栏（`ui_kit::components`）共用
//! 同一套规则，标题始终在整条标题栏居中，左右按控制区对称避让。

use eframe::egui::{self, Rect};

use super::super::tokens::density;

/// 窗口控制按钮所在侧。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ControlSide {
    /// macOS：系统红绿灯在左，不自绘关闭按钮。
    Left,
    /// Windows/Linux：自绘关闭等按钮在右，左侧无系统控制区。
    Right,
}

impl ControlSide {
    /// 当前编译目标平台的窗口控制按钮侧。
    pub(crate) const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Left
        } else {
            Self::Right
        }
    }
}

/// macOS 标题栏左侧留给系统红绿灯的宽度（逻辑点，原生控件不随字体缩放）。
pub(crate) const TRAFFIC_LIGHT_INSET: f32 = 80.0;
/// 没有系统按钮的一侧保留的基础边距。
pub(crate) const CONTENT_PAD: f32 = 10.0;
/// 弹窗自绘关闭按钮直径（CSS 逻辑像素，随 `Tokens::factor` 缩放）。
pub(crate) const DIALOG_CLOSE_SIZE: f32 = 28.0;
/// 弹窗自绘关闭按钮到右边缘的边距。
pub(crate) const DIALOG_CLOSE_MARGIN: f32 = 8.0;
/// 弹窗右侧关闭区总占位：按钮 + 右边距 + 与标题保留的间隔。
pub(crate) const DIALOG_CLOSE_ZONE: f32 = 44.0;
/// 标题与边缘控制区之间保留的间隔（CSS 逻辑像素）。
pub(crate) const TITLE_CONTROL_GAP: f32 = 8.0;
/// 主窗口非 macOS 单个自绘按钮宽。
pub(crate) const MAIN_BUTTON_W: f32 = 46.0;
/// 主窗口非 macOS 自绘按钮数量（关闭/最大化/最小化/图钉/设置）。
pub(crate) const MAIN_WINDOW_BUTTON_COUNT: usize = 5;
/// 主窗口非 macOS 五个自绘按钮总宽度。
pub(crate) const MAIN_WINDOW_BUTTONS_W: f32 = MAIN_BUTTON_W * MAIN_WINDOW_BUTTON_COUNT as f32;
/// macOS 右侧图标按钮（图钉/设置）单个命中区宽：与非 macOS 五个
/// 自绘按钮同宽（46），保证同为标题栏按钮时 hover 底块与命中区一致。
pub(crate) const MAIN_ICON_BUTTON_W: f32 = MAIN_BUTTON_W;
/// macOS 右侧图钉 + 设置两个图标按钮总宽度。
pub(crate) const MAIN_ICON_BUTTONS_W: f32 = MAIN_ICON_BUTTON_W * 2.0;

/// 主标题栏右侧按钮矩形（按命中区排布）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MainRightControls {
    pub settings: Rect,
    pub pin: Rect,
    pub minimize: Option<Rect>,
    pub maximize: Option<Rect>,
    pub close: Option<Rect>,
}

impl MainRightControls {
    /// 指针是否落在任一右侧按钮上（空白拖动区必须排除这些区域）。
    pub(crate) fn contains(&self, pos: egui::Pos2) -> bool {
        self.settings.contains(pos)
            || self.pin.contains(pos)
            || [self.minimize, self.maximize, self.close]
                .into_iter()
                .flatten()
                .any(|r| r.contains(pos))
    }

    /// 非 macOS 的三个窗口按钮（关闭/最大化/最小化）；macOS 为 `None`。
    #[cfg(any(not(target_os = "macos"), test))]
    pub(crate) fn window_buttons(&self) -> Option<(Rect, Rect, Rect)> {
        Some((self.close?, self.maximize?, self.minimize?))
    }
}

/// 按平台排布主标题栏右侧按钮（贴右缘，等宽命中区，高为标题栏高）。
///
/// - 非 macOS 自右向左：关闭、最大化、最小化、图钉、设置；
/// - macOS 自左向右：图钉、设置。
pub(crate) fn main_right_controls(bar_rect: Rect, side: ControlSide) -> MainRightControls {
    let rect_from_right = |w: f32, idx: usize| {
        let max_x = bar_rect.max.x - w * idx as f32;
        let min_x = max_x - w;
        Rect::from_min_max(
            egui::pos2(min_x, bar_rect.min.y),
            egui::pos2(max_x, bar_rect.max.y),
        )
    };
    match side {
        ControlSide::Left => MainRightControls {
            pin: rect_from_right(MAIN_ICON_BUTTON_W, 1),
            settings: rect_from_right(MAIN_ICON_BUTTON_W, 0),
            minimize: None,
            maximize: None,
            close: None,
        },
        ControlSide::Right => MainRightControls {
            close: Some(rect_from_right(MAIN_BUTTON_W, 0)),
            maximize: Some(rect_from_right(MAIN_BUTTON_W, 1)),
            minimize: Some(rect_from_right(MAIN_BUTTON_W, 2)),
            pin: rect_from_right(MAIN_BUTTON_W, 3),
            settings: rect_from_right(MAIN_BUTTON_W, 4),
        },
    }
}

/// 标题栏左右需要让给窗口控制区的宽度。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TitleBarInsets {
    pub left: f32,
    pub right: f32,
}

impl TitleBarInsets {
    /// 主标题栏（逻辑点）：macOS 左侧给红绿灯，其它平台右侧给三个窗口按钮。
    pub(crate) fn main(side: ControlSide, fullscreen: bool) -> Self {
        match side {
            ControlSide::Left => Self {
                left: if fullscreen {
                    CONTENT_PAD
                } else {
                    TRAFFIC_LIGHT_INSET
                },
                right: MAIN_ICON_BUTTONS_W,
            },
            ControlSide::Right => Self {
                left: CONTENT_PAD,
                right: MAIN_WINDOW_BUTTONS_W,
            },
        }
    }

    /// 弹窗标题栏：`scale` 只缩放自绘区域的 CSS 像素；macOS 红绿灯是原生固定宽度。
    pub(crate) fn dialog(side: ControlSide, fullscreen: bool, scale: f32) -> Self {
        match side {
            ControlSide::Left => Self {
                left: if fullscreen {
                    CONTENT_PAD * scale
                } else {
                    TRAFFIC_LIGHT_INSET
                },
                right: 0.0,
            },
            ControlSide::Right => Self {
                left: CONTENT_PAD * scale,
                right: DIALOG_CLOSE_ZONE * scale,
            },
        }
    }

    /// 居中标题在对称避让两侧控制区后的最大可用宽度。
    pub(crate) fn centered_title_max_width(&self, bar_width: f32, gap: f32) -> f32 {
        (bar_width - 2.0 * (self.left.max(self.right) + gap)).max(1.0)
    }
}

/// 弹窗标题栏的平台布局结果（绘制与几何测试共用）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DialogTitleBarLayout {
    pub title_center: egui::Pos2,
    pub title_max_width: f32,
    pub close_rect: Option<Rect>,
    pub drag_rect: Rect,
}

/// 弹窗关闭按钮与标题避让的度量差异。
struct DialogMetrics {
    close_size: f32,
    close_margin: f32,
    close_drag_gap: f32,
    right_inset: f32,
    title_gap: f32,
}

impl DialogTitleBarLayout {
    /// 旧式弹窗标题栏：关闭按钮贴右缘、占满标题栏高度，内容不随字体缩放。
    pub(crate) fn legacy_dialog(panel_rect: Rect, side: ControlSide, fullscreen: bool) -> Self {
        let height = density::TITLE_BAR_H;
        // 调用方传入的 Ui::max_rect() 可能是整个面板（CentralPanel 内容之后绘制），
        // 标题条只占顶部 32 高，不能把整个 max_rect 当标题栏。
        let rect = Rect::from_min_size(panel_rect.min, egui::vec2(panel_rect.width(), height));
        Self::dialog(
            rect,
            side,
            fullscreen,
            1.0,
            DialogMetrics {
                close_size: height,
                close_margin: 0.0,
                close_drag_gap: 0.0,
                right_inset: height,
                title_gap: TITLE_CONTROL_GAP,
            },
        )
    }

    /// UI Kit 弹窗标题栏：关闭按钮内缩，关闭区与间距随 `scale` 缩放。
    pub(crate) fn ui_kit_dialog(
        rect: Rect,
        side: ControlSide,
        fullscreen: bool,
        scale: f32,
    ) -> Self {
        Self::dialog(
            rect,
            side,
            fullscreen,
            scale,
            DialogMetrics {
                close_size: DIALOG_CLOSE_SIZE * scale,
                close_margin: DIALOG_CLOSE_MARGIN * scale,
                close_drag_gap: 2.0 * scale,
                right_inset: DIALOG_CLOSE_ZONE * scale,
                title_gap: TITLE_CONTROL_GAP * scale,
            },
        )
    }

    fn dialog(
        rect: Rect,
        side: ControlSide,
        fullscreen: bool,
        scale: f32,
        metrics: DialogMetrics,
    ) -> Self {
        let platform = TitleBarInsets::dialog(side, fullscreen, scale);
        let insets = TitleBarInsets {
            left: platform.left,
            right: match side {
                ControlSide::Left => 0.0,
                ControlSide::Right => metrics.right_inset,
            },
        };
        let close_rect = match side {
            ControlSide::Right => Some(Rect::from_min_size(
                egui::pos2(
                    rect.max.x - metrics.close_margin - metrics.close_size,
                    rect.min.y + (rect.height() - metrics.close_size) * 0.5,
                ),
                egui::vec2(metrics.close_size, metrics.close_size),
            )),
            ControlSide::Left => None,
        };
        let drag_min_x = rect.min.x + insets.left;
        let drag_max_x = match close_rect {
            Some(close) => close.min.x - metrics.close_drag_gap,
            None => rect.max.x,
        };
        let drag_rect = Rect::from_min_max(
            egui::pos2(drag_min_x.min(rect.max.x), rect.min.y),
            egui::pos2(drag_max_x.max(drag_min_x), rect.max.y),
        );
        Self {
            title_center: rect.center(),
            title_max_width: insets.centered_title_max_width(rect.width(), metrics.title_gap),
            close_rect,
            drag_rect,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_insets_follow_platform_side() {
        let mac = TitleBarInsets::main(ControlSide::Left, false);
        assert_eq!(mac.left, TRAFFIC_LIGHT_INSET);
        assert_eq!(mac.right, MAIN_ICON_BUTTONS_W);

        let mac_full = TitleBarInsets::main(ControlSide::Left, true);
        assert_eq!(mac_full.left, CONTENT_PAD);
        assert_eq!(mac_full.right, MAIN_ICON_BUTTONS_W);

        let other = TitleBarInsets::main(ControlSide::Right, false);
        assert_eq!(other.left, CONTENT_PAD);
        assert_eq!(other.right, MAIN_WINDOW_BUTTONS_W);
    }

    #[test]
    fn main_right_controls_follow_platform_order_and_tile_to_edge() {
        let bar = Rect::from_min_size(egui::pos2(100.0, 10.0), egui::vec2(1000.0, 32.0));

        // 非 macOS 自左向右：设置、图钉、最小化、最大化、关闭。
        let right = main_right_controls(bar, ControlSide::Right);
        let (close, maximize, minimize) = right.window_buttons().expect("非 macOS 有窗口按钮");
        assert!(right.close.is_some() && right.maximize.is_some() && right.minimize.is_some());
        assert_eq!(close.max.x, bar.max.x);
        assert_eq!(close.width(), MAIN_BUTTON_W);
        assert_eq!(maximize.max.x, close.min.x);
        assert_eq!(minimize.max.x, maximize.min.x);
        assert_eq!(right.pin.max.x, minimize.min.x);
        assert_eq!(right.settings.max.x, right.pin.min.x);
        assert_eq!(right.settings.min.x, bar.max.x - MAIN_WINDOW_BUTTONS_W);
        // 图钉/设置与关闭/最大化/最小化五个按钮命中区完全同宽同高（46×标题栏高）。
        for r in [right.settings, right.pin, minimize, maximize, close] {
            assert_eq!(r.min.y, bar.min.y);
            assert_eq!(r.max.y, bar.max.y);
            assert_eq!(r.width(), MAIN_BUTTON_W, "五个按钮命中区宽度应一致");
            assert_eq!(r.height(), bar.height());
        }

        // macOS 自左向右：图钉、设置，两个图标命中区与非 macOS 窗口按钮同宽并贴右缘。
        let mac = main_right_controls(bar, ControlSide::Left);
        assert!(mac.window_buttons().is_none());
        assert_eq!(mac.settings.max.x, bar.max.x);
        assert_eq!(mac.pin.max.x, mac.settings.min.x);
        assert_eq!(mac.pin.min.x, bar.max.x - MAIN_ICON_BUTTONS_W);
        assert_eq!(mac.pin.width(), MAIN_ICON_BUTTON_W);
        assert_eq!(mac.settings.width(), MAIN_ICON_BUTTON_W);
        assert_eq!(
            MAIN_ICON_BUTTON_W, MAIN_BUTTON_W,
            "macOS 图标按钮应与窗口按钮同宽"
        );
        assert_eq!(mac.settings.height(), bar.height());
        assert!(mac.contains(mac.pin.center()) && mac.contains(mac.settings.center()));
        assert!(!mac.contains(egui::pos2(mac.pin.min.x - 1.0, bar.center().y)));
    }

    #[test]
    fn dialog_insets_follow_platform_side() {
        let mac = TitleBarInsets::dialog(ControlSide::Left, false, 1.0);
        assert_eq!(mac.left, TRAFFIC_LIGHT_INSET);
        assert_eq!(mac.right, 0.0);

        let mac_full = TitleBarInsets::dialog(ControlSide::Left, true, 1.25);
        assert!((mac_full.left - CONTENT_PAD * 1.25).abs() < 0.01);

        let other = TitleBarInsets::dialog(ControlSide::Right, false, 1.0);
        assert_eq!(other.left, CONTENT_PAD);
        assert_eq!(other.right, DIALOG_CLOSE_ZONE);

        let scaled = TitleBarInsets::dialog(ControlSide::Right, false, 1.5);
        assert_eq!(scaled.right, DIALOG_CLOSE_ZONE * 1.5);
    }

    #[test]
    fn centered_title_clears_both_control_zones() {
        for (side, width) in [
            (ControlSide::Left, 360.0),
            (ControlSide::Right, 360.0),
            (ControlSide::Left, 320.0),
            (ControlSide::Right, 320.0),
            (ControlSide::Left, 840.0),
            (ControlSide::Right, 840.0),
        ] {
            let insets = TitleBarInsets::dialog(side, false, 1.0);
            let max_w = insets.centered_title_max_width(width, TITLE_CONTROL_GAP);
            let half = max_w * 0.5;
            let center = width * 0.5;
            assert!(
                center - half >= insets.left + TITLE_CONTROL_GAP - 0.01,
                "{side:?} 标题左缘侵入控制区：max_w={max_w} insets={insets:?}"
            );
            assert!(
                center + half <= width - insets.right - TITLE_CONTROL_GAP + 0.01,
                "{side:?} 标题右缘侵入控制区：max_w={max_w} insets={insets:?}"
            );
        }
    }

    #[test]
    fn main_title_clears_menu_strip_and_window_buttons() {
        let strip_w = 42.0 * 6.0 + 2.0 * 5.0;
        for (side, widths) in [
            (ControlSide::Left, [900.0, 1200.0]),
            (ControlSide::Right, [680.0, 1200.0]),
        ] {
            for width in widths {
                let insets = TitleBarInsets::main(side, false);
                let left_occupied = insets.left + 4.0 + strip_w;
                let max_w =
                    (width - 2.0 * (left_occupied.max(insets.right) + TITLE_CONTROL_GAP)).max(1.0);
                assert!(
                    max_w > 100.0,
                    "{side:?} width={width} 标题保留宽度过窄：max_w={max_w}"
                );
                let left = width * 0.5 - max_w * 0.5;
                let right = width * 0.5 + max_w * 0.5;
                assert!(
                    left >= left_occupied + TITLE_CONTROL_GAP - 0.01,
                    "{side:?} width={width} 标题侵入左侧菜单条：left={left} max_w={max_w}"
                );
                assert!(
                    right <= width - insets.right - TITLE_CONTROL_GAP + 0.01,
                    "{side:?} width={width} 标题侵入右侧按钮区：right={right} max_w={max_w}"
                );
            }
        }
    }

    /// 极窄窗口优先保留完整菜单条，标题被压缩到 1px，菜单条不压到右侧按钮区。
    #[test]
    fn narrow_title_yields_to_menu_strip() {
        let width = 680.0;
        let strip_w = 42.0 * 6.0 + 2.0 * 5.0;
        for side in [ControlSide::Left, ControlSide::Right] {
            let insets = TitleBarInsets::main(side, false);
            let left_occupied = insets.left + 4.0 + strip_w;
            assert!(
                left_occupied + TITLE_CONTROL_GAP <= width - insets.right,
                "{side:?} 菜单条侵入右侧按钮区：left_occupied={left_occupied} right={}",
                width - insets.right
            );
            let max_w =
                (width - 2.0 * (left_occupied.max(insets.right) + TITLE_CONTROL_GAP)).max(1.0);
            if side == ControlSide::Left {
                assert_eq!(max_w, 1.0, "macOS 680 宽时应由菜单条优先，标题压缩");
            }
        }
    }

    /// 旧式弹窗：关闭按钮贴右缘，拖动区避开按钮；macOS 不绘制关闭按钮并避开红绿灯。
    #[test]
    fn legacy_dialog_preserves_flush_close_and_drag_zone() {
        let h = density::TITLE_BAR_H;
        let bar = Rect::from_min_size(egui::pos2(100.0, 20.0), egui::vec2(500.0, h));
        let other = DialogTitleBarLayout::legacy_dialog(bar, ControlSide::Right, false);
        let close = other.close_rect.expect("非 macOS 应绘制自绘关闭按钮");
        assert_eq!(close.max.x, bar.max.x);
        assert_eq!(close.width(), h);
        assert_eq!(close.height(), h);
        assert!(other.drag_rect.max.x <= close.min.x);
        assert_eq!(other.drag_rect.max.x, bar.max.x - h);
        assert_eq!(other.title_center.x, bar.center().x);

        let mac = DialogTitleBarLayout::legacy_dialog(bar, ControlSide::Left, false);
        assert!(mac.close_rect.is_none());
        assert_eq!(mac.title_center.x, bar.center().x);
        assert_eq!(mac.drag_rect.min.x, bar.min.x + TRAFFIC_LIGHT_INSET);
        assert_eq!(mac.drag_rect.max.x, bar.max.x);
        assert!(mac.title_max_width <= bar.width() - 2.0 * TRAFFIC_LIGHT_INSET);
    }

    /// UI Kit 弹窗：关闭按钮内缩并随缩放变化，左右侧都保留居中标题与可拖动区。
    #[test]
    fn ui_kit_dialog_preserves_inset_close_and_scaling() {
        for scale in [1.0, 1.25, 1.5] {
            let bar = Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(360.0 * scale, density::TITLE_BAR_H * scale),
            );
            let right = DialogTitleBarLayout::ui_kit_dialog(bar, ControlSide::Right, false, scale);
            let close = right.close_rect.expect("右侧平台有自绘关闭按钮");
            assert_eq!(close.width(), DIALOG_CLOSE_SIZE * scale);
            assert_eq!(close.height(), DIALOG_CLOSE_SIZE * scale);
            assert_eq!(bar.max.x - close.max.x, DIALOG_CLOSE_MARGIN * scale);
            assert_eq!(right.title_center.x, bar.center().x);
            assert!(right.title_center.x + right.title_max_width * 0.5 <= close.min.x + 0.01);
            assert!(right.drag_rect.max.x <= close.min.x);

            let mac = DialogTitleBarLayout::ui_kit_dialog(bar, ControlSide::Left, false, scale);
            assert!(mac.close_rect.is_none());
            assert_eq!(mac.title_center.x, bar.center().x);
            assert_eq!(mac.drag_rect.min.x, bar.min.x + TRAFFIC_LIGHT_INSET);
            assert_eq!(mac.drag_rect.max.x, bar.max.x);
            assert!(mac.title_max_width <= bar.width() - 2.0 * TRAFFIC_LIGHT_INSET);
        }
    }
}
