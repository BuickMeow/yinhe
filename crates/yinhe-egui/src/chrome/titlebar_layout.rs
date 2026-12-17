//! 标题栏平台分配：macOS 系统红绿灯在左，Windows/Linux 自绘按钮在右。
//!
//! 这里只给几何分配，不负责绘制。主标题栏（`chrome::title_bar`）、旧式弹窗标题栏
//! （`chrome::dialog`）与 UI Kit 弹窗标题栏（`ui_kit::components`）共用同一套规则，
//! 标题始终在整条标题栏居中，左右按控制区对称避让。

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
    pub settings: egui::Rect,
    pub pin: egui::Rect,
    pub minimize: Option<egui::Rect>,
    pub maximize: Option<egui::Rect>,
    pub close: Option<egui::Rect>,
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
    pub(crate) fn window_buttons(&self) -> Option<(egui::Rect, egui::Rect, egui::Rect)> {
        Some((self.close?, self.maximize?, self.minimize?))
    }
}

/// 按平台排布主标题栏右侧按钮（贴右缘，等宽命中区，高为标题栏高）。
///
/// - 非 macOS 自右向左：关闭、最大化、最小化、图钉、设置；
/// - macOS 自左向右：图钉、设置。
pub(crate) fn main_right_controls(bar_rect: egui::Rect, side: ControlSide) -> MainRightControls {
    let rect_from_right = |w: f32, idx: usize| {
        let max_x = bar_rect.max.x - w * idx as f32;
        let min_x = max_x - w;
        egui::Rect::from_min_max(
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
/// 标题栏菜单文字按钮高度（保证金高不突破 32px）。
pub(crate) const MENU_BUTTON_H: f32 = 26.0;
/// 菜单文字按钮左右内边距。
pub(crate) const MENU_BUTTON_PAD_X: f32 = 8.0;
/// 菜单按钮间距。
pub(crate) const MENU_BUTTON_GAP: f32 = 2.0;
/// 标题栏左侧常驻菜单按钮数量（文件/编辑/操作/视图/插入/播放）。
pub(crate) const MENU_COUNT: usize = 6;
/// 菜单条与左侧控制区/内边距之间的留白。
pub(crate) const MENU_EDGE_PAD: f32 = 4.0;

/// 标题栏菜单文字字体（随全局字体缩放）。
pub(crate) fn menu_text_font(ctx: &egui::Context) -> egui::FontId {
    egui::FontId::proportional(crate::scaling::scaled_font(
        ctx,
        crate::theme::SUB_TITLE_FONT,
    ))
}

/// 单个菜单文字按钮宽度：按当前语言实测文字宽 + 左右内边距。
/// 菜单渲染与标题避让共用该测量结果，避免两边宽度漂移。
pub(crate) fn menu_button_width(ctx: &egui::Context, text: &str) -> f32 {
    // 先取字体再进 fonts_mut 锁：menu_text_font 会读 ctx.style，锁内重入会死锁。
    let font = menu_text_font(ctx);
    let width = ctx.fonts_mut(|fonts| {
        fonts
            .layout(
                text.to_owned(),
                font,
                egui::Color32::PLACEHOLDER,
                f32::INFINITY,
            )
            .size()
            .x
    });
    width + MENU_BUTTON_PAD_X * 2.0
}

/// 菜单条总宽度：各按钮宽度之和 + 按钮间距（不含左侧控制区与 `MENU_EDGE_PAD`）。
pub(crate) fn menu_strip_width(button_widths: &[f32]) -> f32 {
    button_widths.iter().sum::<f32>()
        + MENU_BUTTON_GAP * button_widths.len().saturating_sub(1) as f32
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
        let bar = egui::Rect::from_min_size(egui::pos2(100.0, 10.0), egui::vec2(1000.0, 32.0));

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
        let strip_w = menu_strip_width(&[42.0; MENU_COUNT]);
        for (side, widths) in [
            (ControlSide::Left, [900.0, 1200.0]),
            (ControlSide::Right, [680.0, 1200.0]),
        ] {
            for width in widths {
                let insets = TitleBarInsets::main(side, false);
                let left_occupied = insets.left + MENU_EDGE_PAD + strip_w;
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
        let strip_w = menu_strip_width(&[42.0; MENU_COUNT]);
        for side in [ControlSide::Left, ControlSide::Right] {
            let insets = TitleBarInsets::main(side, false);
            let left_occupied = insets.left + MENU_EDGE_PAD + strip_w;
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
}
