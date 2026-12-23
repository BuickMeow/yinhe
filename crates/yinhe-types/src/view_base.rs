/// 时间轴缩放下限（px/tick）。0.001 → 0.00001：同样屏宽能看 100 倍长度；
/// 网格/LOD 已按此下限同步扩容。
pub const PIXELS_PER_TICK_MIN: f64 = 0.00001;
/// 时间轴缩放上限（px/tick）。
pub const PIXELS_PER_TICK_MAX: f64 = 10.0;

/// 把 f64 时间滚动像素拆成「整数视口原点 tick + 局部相对滚动像素 (f32)」。
///
/// GPU 只接受 f32：直接上传 `tick*ppu - scroll` 在长工程高倍率下会丢精度，
/// 因此 shader 用整数 tick 差值再乘缩放，滚动只保留视口内的相对像素。
#[inline]
pub fn split_time_scroll(scroll_px: f64, pixels_per_tick: f64) -> (u32, f32) {
    if !scroll_px.is_finite() || !pixels_per_tick.is_finite() || pixels_per_tick <= 0.0 {
        return (0, 0.0);
    }
    let ticks = scroll_px / pixels_per_tick;
    let origin = if ticks > 0.0 {
        ticks.floor().min(f64::from(u32::MAX)) as u32
    } else {
        0
    };
    let rel = (scroll_px - f64::from(origin) * pixels_per_tick) as f32;
    (origin, rel)
}

/// Shared horizontal timeline state used by both PianoRollView and ArrangementView.
///
/// Encapsulates the fields and methods that are identical between the two views:
/// horizontal zoom, horizontal scroll, left-panel width, and coordinate transforms.
#[derive(Clone, Debug)]
pub struct TimelineViewBase {
    /// Pixels per MIDI tick (horizontal zoom level).
    ///
    /// 时间坐标使用 f64：高倍率下工程后半段仍需保持亚像素编辑精度。
    pub pixels_per_tick: f64,
    /// Horizontal scroll offset in pixels (f64).
    pub scroll_x: f64,
    /// Vertical scroll offset in pixels (f64).
    pub scroll_y: f64,
    /// Width of the left-side fixed panel (keyboard for pianoroll, labels for arrangement).
    pub left_panel_width: f32,
    /// Whether view state has changed since last render.
    pub dirty: bool,
    /// Row height for the track panel (synced with lane_height in arrangement).
    pub track_panel_row_height: f32,
    /// Vertical scroll offset for the track panel.
    pub track_panel_scroll_y: f32,
    /// 跟随播放的插值目标 scroll_x：Some = 正在向该位置平滑滚动。
    /// 由跟随逻辑（editor-core follow）维护：触发跟随后锁定目标，
    /// 每帧指数插值靠近，到达（或被 clamp 卡住）后清回 None。
    pub follow_target: Option<f64>,
    /// 翻页动画起点（仅 Page 模式使用，配合固定时长缓动）。
    pub follow_anim_start: f64,
    /// 翻页动画已流逝时间（秒）。
    pub follow_anim_elapsed: f32,
}

impl TimelineViewBase {
    /// 当前视口时间原点（f64，tick）。GPU 用整数原点把绝对 tick 转成局部坐标。
    #[inline]
    pub fn visible_origin_tick(&self) -> u32 {
        split_time_scroll(self.scroll_x, self.pixels_per_tick).0
    }

    /// Convert a MIDI tick to screen x coordinate.
    ///
    /// 全程 f64 计算，最后才转局部屏幕坐标 f32，避免长工程后半段丢精度。
    #[inline]
    pub fn tick_to_x(&self, tick: f64) -> f32 {
        let left = f64::from(self.left_panel_width);
        (left + tick * self.pixels_per_tick - self.scroll_x) as f32
    }

    /// Convert screen x to MIDI tick.
    #[inline]
    pub fn x_to_tick(&self, x: f32) -> f64 {
        self.x_to_tick_f64(f64::from(x))
    }

    /// f64 屏幕 x → tick：供高精度局部坐标路径避免提前截断到 f32。
    #[inline]
    pub fn x_to_tick_f64(&self, x: f64) -> f64 {
        (x - f64::from(self.left_panel_width) + self.scroll_x) / self.pixels_per_tick
    }

    /// The tick range visible on screen.
    ///
    /// 不变式 `start <= end`：窗口窄于 `left_panel_width`（combo 列等）时
    /// `width - left_panel_width < 0`，`end` 会算出负数；clamp 到 `start`
    /// 返回空范围，否则下游二分切片 `lo > hi` 直接 panic。
    pub fn visible_tick_range(&self, width: f32) -> (f64, f64) {
        let start = self.x_to_tick(self.left_panel_width).max(0.0);
        let end = self.x_to_tick(width).max(start);
        (start, end)
    }

    /// Zoom around a pointer position (horizontal).
    pub fn zoom_around_x(&mut self, pointer_x: f32, zoom_factor: f32) {
        let old = self.pixels_per_tick;
        self.pixels_per_tick = (self.pixels_per_tick * f64::from(zoom_factor))
            .clamp(PIXELS_PER_TICK_MIN, PIXELS_PER_TICK_MAX);

        // Keep the tick under the pointer stationary
        let b = f64::from(pointer_x) - f64::from(self.left_panel_width);
        let tick = (b + self.scroll_x) / old;
        self.scroll_x = tick * self.pixels_per_tick - b;
        self.dirty = true;
    }

    /// Clamp horizontal scroll so the view doesn't go out of bounds.
    pub fn clamp_scroll_x(&mut self, width: f32, total_ticks: f64) {
        let max_scroll_x = (total_ticks * self.pixels_per_tick
            - (f64::from(width) - f64::from(self.left_panel_width)))
        .max(0.0);
        self.scroll_x = self.scroll_x.clamp(0.0, max_scroll_x);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_base() -> TimelineViewBase {
        TimelineViewBase {
            pixels_per_tick: 0.1,
            scroll_x: 0.0,
            scroll_y: 0.0,
            left_panel_width: 100.0,
            dirty: false,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        }
    }

    #[test]
    fn test_tick_to_x_origin() {
        let b = make_base();
        // tick=0 at left_panel_width
        assert!((b.tick_to_x(0.0) - 100.0).abs() < 0.01);
    }

    #[test]
    fn test_tick_to_x_with_scroll() {
        let mut b = make_base();
        b.scroll_x = 50.0;
        // tick=0 → 100 + 0 - 50 = 50
        assert!((b.tick_to_x(0.0) - 50.0).abs() < 0.01);
    }

    #[test]
    fn test_x_to_tick_roundtrip() {
        let b = make_base();
        let tick = 480.0f64;
        let x = b.tick_to_x(tick);
        let back = b.x_to_tick(x);
        assert!((back - tick).abs() < 0.1);
    }

    #[test]
    fn test_visible_tick_range() {
        let b = make_base();
        let (start, end) = b.visible_tick_range(1100.0);
        // start = x_to_tick(100) = 0, end = x_to_tick(1100) = 10000
        assert!((start - 0.0).abs() < 1.0);
        assert!((end - 10000.0).abs() < 1.0);
    }

    /// 窗口窄于 left_panel_width 时 end 会算出负数，必须 clamp 到 start
    /// 返回空范围——否则 events_in_range 二分切片 lo > hi 直接 panic。
    #[test]
    fn test_visible_tick_range_width_below_left_panel() {
        let mut b = make_base();
        b.scroll_x = 500.0; // ppu=0.1 → start = 500/0.1 = 5000
        let (start, end) = b.visible_tick_range(50.0); // 50 < left_panel_width=100
        assert!((start - 5000.0).abs() < 1.0);
        assert_eq!(end, start);
    }

    #[test]
    fn test_zoom_around_x_preserves_tick() {
        let mut b = make_base();
        let pointer_x = 300.0;
        let tick_before = b.x_to_tick(pointer_x);
        b.zoom_around_x(pointer_x, 2.0);
        let tick_after = b.x_to_tick(pointer_x);
        assert!((tick_before - tick_after).abs() < 1.0);
    }

    #[test]
    fn high_tick_coordinates_keep_subtick_precision() {
        let mut b = make_base();
        b.pixels_per_tick = 10.0;
        let tick = 100_000_000.1_f64;
        b.scroll_x = 100_000_000.0 * 10.0;
        let x = b.tick_to_x(tick);
        let back = b.x_to_tick(x);
        assert!(
            (back - tick).abs() < 1e-3,
            "高倍率长工程后半段仍应保留亚 tick 精度: tick={tick} x={x} back={back}"
        );
        let (origin, rel) = split_time_scroll(b.scroll_x, b.pixels_per_tick);
        assert_eq!(origin, 100_000_000);
        assert_eq!(rel, 0.0);
    }

    #[test]
    fn test_clamp_scroll_x() {
        let mut b = make_base();
        b.scroll_x = 99999.0;
        b.clamp_scroll_x(1000.0, 10000.0);
        // max = 10000*0.1 - (1000-100) = 1000 - 900 = 100
        assert!(b.scroll_x <= 100.0 + 0.01);
    }
}
