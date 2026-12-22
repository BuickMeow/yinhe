//! 自由变换工具的 8 个缩放手柄几何与命中判定。
//!
//! 手柄固定指屏幕像素包围盒的四角与四边中点；拖动时再按当前视图方向
//! 把像素边映射回时间轴（tick）或音高轴（key）。

use eframe::egui;

/// 手柄边长（逻辑像素）。
pub(crate) const HANDLE_SIZE: f32 = 7.0;
/// 手柄命中半径（逻辑像素）。
pub(crate) const HANDLE_HIT_RADIUS: f32 = 9.0;

/// 8 个缩放手柄。Top/Bottom/Left/Right 指屏幕像素方向，不指数据轴。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TransformHandle {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
}

impl TransformHandle {
    /// 角手柄优先，重叠时先命中角。
    pub(crate) const ALL: [Self; 8] = [
        Self::TopLeft,
        Self::TopRight,
        Self::BottomRight,
        Self::BottomLeft,
        Self::Top,
        Self::Right,
        Self::Bottom,
        Self::Left,
    ];

    /// 手柄中心（content-local 像素坐标）。
    pub(crate) fn center(self, rect: egui::Rect) -> egui::Pos2 {
        let (x, y) = match self {
            Self::TopLeft => (rect.min.x, rect.min.y),
            Self::Top => (rect.center().x, rect.min.y),
            Self::TopRight => (rect.max.x, rect.min.y),
            Self::Right => (rect.max.x, rect.center().y),
            Self::BottomRight => (rect.max.x, rect.max.y),
            Self::Bottom => (rect.center().x, rect.max.y),
            Self::BottomLeft => (rect.min.x, rect.max.y),
            Self::Left => (rect.min.x, rect.center().y),
        };
        egui::pos2(x, y)
    }

    /// 是否拖拽像素 X 方向（左/右边界）。
    pub(crate) fn affects_x(self) -> bool {
        matches!(
            self,
            Self::TopLeft
                | Self::TopRight
                | Self::Right
                | Self::BottomRight
                | Self::BottomLeft
                | Self::Left
        )
    }

    /// 是否拖拽像素 Y 方向（上/下边界）。
    pub(crate) fn affects_y(self) -> bool {
        matches!(
            self,
            Self::TopLeft
                | Self::Top
                | Self::TopRight
                | Self::BottomRight
                | Self::Bottom
                | Self::BottomLeft
        )
    }

    /// 是否命中像素右边（否则为左边）。
    pub(crate) fn x_high(self) -> bool {
        matches!(self, Self::TopRight | Self::Right | Self::BottomRight)
    }

    /// 是否命中像素下边（否则为上边）。
    pub(crate) fn y_high(self) -> bool {
        matches!(self, Self::BottomRight | Self::Bottom | Self::BottomLeft)
    }

    pub(crate) fn cursor_icon(self) -> egui::CursorIcon {
        match self {
            Self::TopLeft | Self::BottomRight => egui::CursorIcon::ResizeNwSe,
            Self::TopRight | Self::BottomLeft => egui::CursorIcon::ResizeNeSw,
            Self::Left | Self::Right => egui::CursorIcon::ResizeHorizontal,
            Self::Top | Self::Bottom => egui::CursorIcon::ResizeVertical,
        }
    }
}

/// 8 个手柄中心；与 [`TransformHandle::ALL`] 顺序一致。
pub(crate) fn centers(rect: egui::Rect) -> [(TransformHandle, egui::Pos2); 8] {
    TransformHandle::ALL.map(|h| (h, h.center(rect)))
}

/// 多选框的并集包围盒：`(t0, t1, key_lo, key_hi)`。
pub(crate) fn union_bounds(rects: &[(f64, f64, u8, u8)]) -> Option<(f64, f64, u8, u8)> {
    let mut iter = rects.iter().copied();
    let first = iter.next()?;
    let mut out = first;
    for r in iter {
        out.0 = out.0.min(r.0);
        out.1 = out.1.max(r.1);
        out.2 = out.2.min(r.2);
        out.3 = out.3.max(r.3);
    }
    Some(out)
}

/// 命中最靠近指针的手柄（`local` 与包围盒像素坐标同为 content-local）。
pub(crate) fn hit_test(
    view: &yinhe_types::PianoRollView,
    rects: &[(f64, f64, u8, u8)],
    local: egui::Pos2,
    radius: f32,
) -> Option<TransformHandle> {
    let bounds = union_bounds(rects)?;
    let rect = crate::selection::drag::music_sel_to_pixel_rect(
        view, bounds.0, bounds.1, bounds.2, bounds.3,
    );
    let r2 = radius * radius;
    let mut best: Option<(TransformHandle, f32)> = None;
    for (handle, center) in centers(rect) {
        let d2 = (local.x - center.x).powi(2) + (local.y - center.y).powi(2);
        if d2 <= r2 && best.is_none_or(|(_, bd)| d2 < bd) {
            best = Some((handle, d2));
        }
    }
    best.map(|(h, _)| h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> yinhe_types::PianoRollView {
        let mut v = yinhe_types::PianoRollView {
            base: yinhe_types::TimelineViewBase {
                pixels_per_tick: 1.0,
                scroll_x: 0.0,
                scroll_y: 0.0,
                left_panel_width: 0.0,
                dirty: false,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            key_height: 10.0,
            viewport_h: 600.0,
            main_size: 600.0,
            orientation: yinhe_types::Orientation::Horizontal,
            layout: yinhe_types::PitchLayout::default(),
            scope_ticks: None,
            scope_viewport_w: 0.0,
            square_lock_ticks: None,
        };
        v.base.scroll_y = 0.0;
        v
    }

    #[test]
    fn centers_cover_four_corners_and_four_midpoints() {
        let rect = egui::Rect::from_min_max(egui::pos2(10.0, 20.0), egui::pos2(110.0, 80.0));
        assert_eq!(
            TransformHandle::TopLeft.center(rect),
            egui::pos2(10.0, 20.0)
        );
        assert_eq!(TransformHandle::Top.center(rect), egui::pos2(60.0, 20.0));
        assert_eq!(
            TransformHandle::TopRight.center(rect),
            egui::pos2(110.0, 20.0)
        );
        assert_eq!(TransformHandle::Right.center(rect), egui::pos2(110.0, 50.0));
        assert_eq!(
            TransformHandle::BottomRight.center(rect),
            egui::pos2(110.0, 80.0)
        );
        assert_eq!(TransformHandle::Bottom.center(rect), egui::pos2(60.0, 80.0));
        assert_eq!(
            TransformHandle::BottomLeft.center(rect),
            egui::pos2(10.0, 80.0)
        );
        assert_eq!(TransformHandle::Left.center(rect), egui::pos2(10.0, 50.0));
    }

    #[test]
    fn union_bounds_and_hit_test_use_union_box() {
        let rects = [(10.0, 20.0, 60, 64), (30.0, 50.0, 55, 70)];
        assert_eq!(union_bounds(&rects), Some((10.0, 50.0, 55, 70)));
        assert_eq!(union_bounds(&[]), None);
        let v = view();
        let bounds = union_bounds(&rects).unwrap();
        let pixel = crate::selection::drag::music_sel_to_pixel_rect(
            &v, bounds.0, bounds.1, bounds.2, bounds.3,
        );
        let hit = hit_test(
            &v,
            &rects,
            TransformHandle::TopRight.center(pixel),
            HANDLE_HIT_RADIUS,
        );
        assert_eq!(hit, Some(TransformHandle::TopRight));
        assert_eq!(
            hit_test(&v, &rects, pixel.center(), HANDLE_HIT_RADIUS),
            None,
            "选框内部不应命中手柄"
        );
    }
}
