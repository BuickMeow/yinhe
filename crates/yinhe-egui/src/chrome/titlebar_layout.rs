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
/// 主窗口非 macOS 三个自绘按钮（关闭/最大化/最小化）的总宽度。
pub(crate) const MAIN_WINDOW_BUTTONS_W: f32 = MAIN_BUTTON_W * 3.0;
/// 标题栏左侧菜单按钮尺寸（紧凑图标按钮，保证金高不突破 32px）。
pub(crate) const MENU_BUTTON_SIZE: f32 = 26.0;
/// 菜单按钮间距。
pub(crate) const MENU_BUTTON_GAP: f32 = 2.0;
/// 标题栏左侧常驻菜单按钮数量（文件/编辑/操作/视图/插入/播放）。
pub(crate) const MENU_BUTTON_COUNT: usize = 6;
/// 菜单条与左侧控制区/内边距之间的留白。
pub(crate) const MENU_EDGE_PAD: f32 = 4.0;
/// 标题栏左侧菜单条总宽度（不含左侧红绿灯内边距）。
pub(crate) const MENU_STRIP_W: f32 = MENU_BUTTON_SIZE * MENU_BUTTON_COUNT as f32
    + MENU_BUTTON_GAP * (MENU_BUTTON_COUNT as f32 - 1.0);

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
                right: 0.0,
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
        assert_eq!(mac.right, 0.0);

        let mac_full = TitleBarInsets::main(ControlSide::Left, true);
        assert_eq!(mac_full.left, CONTENT_PAD);
        assert_eq!(mac_full.right, 0.0);

        let other = TitleBarInsets::main(ControlSide::Right, false);
        assert_eq!(other.left, CONTENT_PAD);
        assert_eq!(other.right, MAIN_WINDOW_BUTTONS_W);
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
        for width in [680.0, 1200.0] {
            let insets = TitleBarInsets::main(ControlSide::Right, false);
            let left_occupied = insets.left + MENU_EDGE_PAD + MENU_STRIP_W;
            let max_w =
                (width - 2.0 * (left_occupied.max(insets.right) + TITLE_CONTROL_GAP)).max(1.0);
            let left = width * 0.5 - max_w * 0.5;
            let right = width * 0.5 + max_w * 0.5;
            assert!(
                left >= left_occupied + TITLE_CONTROL_GAP - 0.01,
                "width={width} 标题侵入左侧菜单条：left={left} max_w={max_w}"
            );
            assert!(
                right <= width - insets.right - TITLE_CONTROL_GAP + 0.01,
                "width={width} 标题侵入右侧窗口按钮：right={right} max_w={max_w}"
            );
        }
    }
}
