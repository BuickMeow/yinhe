use crate::pitch_layout::{PitchLayout, ScaleViewMode, WorkingScale};
use crate::{PIXELS_PER_TICK_MAX, PIXELS_PER_TICK_MIN, TimelineViewBase};

/// PR 纵向缩放的离散档：8px 一档，最大 64px。
/// 最小档不是固定像素，而是「一屏 128 键」（`cross_size / 128`），
/// 否则 iPad 这类视口较矮的设备缩不到全键可见。
/// 与 AR 行高缩放同思路：累积到 1.1 倍才跳一档，避免触控板/捏合微动连跳。
pub const KEY_HEIGHT_ZOOM_RATIO: f32 = 1.2;
pub const KEY_HEIGHT_MAX: f32 = 64.0;
pub const KEY_ZOOM_STEP_RATIO: f32 = 1.1;

/// 钢琴卷帘时间轴方向（横向 / 纵向瀑布流，二选一）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Orientation {
    /// 横向：时间轴 = 屏幕 X（左→右），音高 = 屏幕 Y（高音在上）。
    #[default]
    Horizontal,
    /// 纵向瀑布流：时间轴 = 屏幕 Y（上→下），音高 = 屏幕 X（低音在左）。
    Vertical,
}

impl Orientation {
    /// 切换为另一个方向。
    pub fn toggled(self) -> Self {
        match self {
            Orientation::Horizontal => Orientation::Vertical,
            Orientation::Vertical => Orientation::Horizontal,
        }
    }
}

/// Piano roll view state: manages coordinate transforms between
/// tick/key space and screen pixel space.
///
/// 方向语义（orientation）统一描述为「主轴 / 副轴」：
/// - 主轴（main）始终是**时间轴**（tick），屏幕方向随 orientation 变化：
///   横向 = X（左→右，起点在键盘列右侧），纵向 = Y（上→下，起点在内容区顶部）。
/// - 副轴（cross）始终是**音高轴**（key）：横向 = Y（高音在上），纵向 = X（低音在左）。
///
/// 交互/绘制代码应优先使用 `*_main_*` / `*_cross_*` 语义访问器，而非直接的
/// `tick_to_x` / `key_to_y`（后者是横向假设的薄封装，仅供横向专用代码使用）。
#[derive(Clone, Debug)]
pub struct PianoRollView {
    /// Shared horizontal timeline state.
    pub base: TimelineViewBase,
    /// 时间轴方向（横向 / 纵向瀑布流）。
    pub orientation: Orientation,
    /// Pixels per MIDI key (vertical zoom).
    pub key_height: f32,
    /// 上次记录的**副轴视口尺寸**（横向 = 视口高度；纵向 = 音乐区宽度）。
    /// 音高缩放是相对的：副轴视口尺寸变化（如窗口最大化）时按比例换算
    /// key_height/副轴 scroll，保持屏幕上显示的键数不变。
    /// 0.0 表示尚未初始化（首次渲染时默认显示 64 键并居中）。
    pub viewport_h: f32,
    /// 上次记录的**主轴视口尺寸**（横向 = 音乐区宽度；纵向 = 音乐区高度）。
    /// 纵向瀑布流下主轴（时间）屏幕坐标为「越大越靠上」（tick 0 在底部、
    /// 音符自上而下落，键盘在底部 = 当前时刻），换算需要视口高度。
    /// `clamp_scroll` 每帧写入。
    pub main_size: f32,
    /// 音高轴布局：键数（88/128/256）、起始键、工作调式与显示模式。
    pub layout: PitchLayout,
    /// CLIP 模式的时间范围 `(start_tick, end_tick)`；None = SONG 模式。
    pub scope_ticks: Option<(f64, f64)>,
    /// 设置 scope 时的 PR 视口宽度（含键盘列），用于立即夹紧缩放/滚动。
    pub scope_viewport_w: f32,
    /// PR「方形比例锁定」的基准时值（tick）；None = 关闭。
    ///
    /// 由 App 每帧按设置同步，仅用于交互缩放时把两轴比例锁在同一可行范围内，
    /// 不改 GPU 数据（uniform/实例仍只读 pixels_per_tick 与 key_height）。
    pub square_lock_ticks: Option<u32>,
}

impl Default for PianoRollView {
    fn default() -> Self {
        Self {
            base: TimelineViewBase {
                pixels_per_tick: 0.15,
                scroll_x: 0.0,
                scroll_y: 0.0,
                left_panel_width: 60.0,
                dirty: true,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            key_height: 12.0,
            viewport_h: 0.0,
            main_size: 0.0,
            orientation: Orientation::Horizontal,
            layout: PitchLayout::default(),
            scope_ticks: None,
            scope_viewport_w: 0.0,
            square_lock_ticks: None,
        }
    }
}

impl PianoRollView {
    // ── 方向 ────────────────────────────────────────────────────────────────

    /// 当前时间轴方向。
    #[inline]
    pub fn orientation(&self) -> Orientation {
        self.orientation
    }

    #[inline]
    pub fn is_vertical(&self) -> bool {
        self.orientation == Orientation::Vertical
    }

    /// 切换方向。保留用户的缩放（`pixels_per_tick`/`key_height`）与视角位置：
    /// - 交换 `scroll_x`/`scroll_y`（横向 time=scroll_x/key=scroll_y；纵向相反）；
    /// - 不重置 `viewport_h`，让下一帧 `clamp_scroll` 按新副轴尺寸等比换算
    ///   `key_height`，从而保持屏幕上显示的键数不变。
    pub fn set_orientation(&mut self, o: Orientation) {
        if self.orientation == o {
            return;
        }
        std::mem::swap(&mut self.base.scroll_x, &mut self.base.scroll_y);
        self.orientation = o;
        self.base.dirty = true;
    }

    // ── 旧横向语义 accessor（仅横向假设代码使用）────────────────────────────

    /// Convenience alias for the keyboard width.
    #[inline]
    pub fn keyboard_width(&self) -> f32 {
        self.base.left_panel_width
    }

    /// Total height of all keys (folding-aware) in pixels.
    pub fn total_key_height(&self) -> f32 {
        self.layout.total_units() * self.key_height
    }

    /// Convert a MIDI tick to screen x coordinate（横向语义：相对内容区左缘）。
    #[inline]
    pub fn tick_to_x(&self, tick: f64) -> f32 {
        self.base.tick_to_x(tick)
    }

    /// Convert a MIDI key (0-127) to screen y coordinate（横向语义）。
    /// Key 127 (G9) is at the top, key 0 (C-1) is at the bottom.
    pub fn key_to_y(&self, key: u8) -> f32 {
        self.layout
            .key_to_y(key as u16, self.key_height, self.base.scroll_y as f32)
    }

    /// Convert screen x to MIDI tick（横向语义：相对内容区左缘）。
    #[inline]
    pub fn x_to_tick(&self, x: f32) -> f64 {
        self.base.x_to_tick(x)
    }

    /// Convert screen y to MIDI key（横向语义）。
    pub fn y_to_key(&self, y: f32) -> u8 {
        self.layout
            .y_to_key(y, self.key_height, self.base.scroll_y as f32) as u8
    }

    /// The tick range visible on screen（横向语义，需音乐区宽度）。
    #[inline]
    pub fn visible_tick_range(&self, width: f32) -> (f64, f64) {
        self.base.visible_tick_range(width)
    }

    // ── 主轴（时间轴）语义访问器 ────────────────────────────────────────────

    /// 主轴视口长度：横向 = 音乐区宽度；纵向 = 内容区高度。
    #[inline]
    pub fn main_axis_len(&self, w: f32, h: f32) -> f32 {
        match self.orientation {
            Orientation::Horizontal => (w - self.keyboard_width()).max(0.0),
            Orientation::Vertical => h,
        }
    }

    /// tick → 主轴像素。
    ///
    /// 横向：√相对音乐区左缘，0 = 时间轴起点（左）。
    /// 纵向瀑布流：相对内容区**底部**，tick 越大越靠上（键盘在底部 = 当前时刻，
    /// 音符自上而下落）；因此为 `main_size - (tick*ppt - scroll)`。
    #[inline]
    pub fn tick_to_main_px(&self, tick: f64) -> f32 {
        let base = (tick * self.base.pixels_per_tick - self.main_scroll_val()) as f32;
        if self.is_vertical() {
            self.main_size - base
        } else {
            base
        }
    }

    /// 主轴像素 → tick（与 [`Self::tick_to_main_px`] 互逆）。
    #[inline]
    pub fn main_px_to_tick(&self, px: f32) -> f64 {
        let base = if self.is_vertical() {
            f64::from(self.main_size) - f64::from(px)
        } else {
            f64::from(px)
        };
        (base + self.main_scroll_val()) / self.base.pixels_per_tick
    }

    /// 主轴滚动值（&mut）：横向 = scroll_x（tick 滚动），纵向 = scroll_y。
    pub fn main_scroll(&mut self) -> &mut f64 {
        match self.orientation {
            Orientation::Horizontal => &mut self.base.scroll_x,
            Orientation::Vertical => &mut self.base.scroll_y,
        }
    }

    #[inline]
    pub fn main_scroll_val(&self) -> f64 {
        match self.orientation {
            Orientation::Horizontal => self.base.scroll_x,
            Orientation::Vertical => self.base.scroll_y,
        }
    }

    /// 主轴可见 tick 范围（给定主轴视口长度）。
    pub fn visible_main_range(&self, main_size: f32) -> (f64, f64) {
        let a = self.main_px_to_tick(0.0);
        let b = self.main_px_to_tick(main_size);
        (a.min(b).max(0.0), a.max(b))
    }

    // ── 方形比例锁定：缩放时把两轴一起缩放并锚定指针 ─────────────────────

    /// 同步方形比例锁定基准（0 / None = 关闭）。
    pub fn set_square_lock_ticks(&mut self, ticks: Option<u32>) {
        self.square_lock_ticks = ticks.filter(|&t| t > 0);
    }

    /// 是否启用方形比例锁定。
    #[inline]
    pub fn square_lock_active(&self) -> bool {
        self.square_lock_ticks.is_some_and(|t| t > 0)
    }

    /// 锁定下 ppu 的可行范围：同时满足 ppu 常量范围与
    /// 行高 `[view/C, view/12]` 反推的范围，避免缩到边界后继续滚把视角推走。
    fn square_lock_ppu_range(&self, ticks: f64) -> Option<(f64, f64)> {
        let cross = self.viewport_h;
        if cross <= 0.0 || !self.key_height.is_finite() || !self.base.pixels_per_tick.is_finite() {
            return None;
        }
        let count = self.layout.row_count().max(1) as f64;
        let kh_lo = (f64::from(cross) / count).max(0.0);
        let kh_hi = (f64::from(cross) / 12.0).max(kh_lo);
        let lo = PIXELS_PER_TICK_MIN.max(kh_lo / ticks);
        let hi = PIXELS_PER_TICK_MAX.min(kh_hi / ticks);
        if lo <= hi {
            Some((lo, hi))
        } else {
            // 两轴硬范围无交集（极端基准时值）：只夹 ppu 绝对范围，
            // 剩余冲突交给每帧的方形收口按既有优先级处理，避免 clamp panic。
            Some((PIXELS_PER_TICK_MIN, PIXELS_PER_TICK_MAX))
        }
    }

    /// 锁定下按 factor 算新（ppu, key_height）；factor/输入非法返回 None。
    fn square_lock_scales(&self, factor: f32) -> Option<(f64, f32, f64, f32)> {
        let ticks = f64::from(self.square_lock_ticks.filter(|&t| t > 0)?);
        let old_ppu = self.base.pixels_per_tick;
        let old_kh = self.key_height;
        if !factor.is_finite()
            || factor <= 0.0
            || !old_ppu.is_finite()
            || !old_kh.is_finite()
            || old_ppu <= 0.0
            || old_kh <= 0.0
        {
            return None;
        }
        let (lo, hi) = self.square_lock_ppu_range(ticks)?;
        let new_ppu = (old_ppu * f64::from(factor)).clamp(lo, hi);
        let new_kh = (new_ppu * ticks) as f32;
        Some((old_ppu, old_kh, new_ppu, new_kh))
    }

    /// 保持指针下的 tick（横向时间轴）不动。
    fn anchor_time_x(&mut self, old_ppu: f64, new_ppu: f64, x: f32) {
        let b = f64::from(x) - f64::from(self.base.left_panel_width);
        let tick = (b + self.base.scroll_x) / old_ppu;
        self.base.scroll_x = tick * new_ppu - b;
    }

    /// 保持指针下的 tick（纵向时间轴，镜像）不动。
    fn anchor_time_y(&mut self, old_ppu: f64, new_ppu: f64, y: f32) {
        let y = f64::from(y);
        let main = f64::from(self.main_size);
        let tick = (main + self.base.scroll_y - y) / old_ppu;
        self.base.scroll_y = tick * new_ppu + y - main;
    }

    /// 保持指针下的音高位置（横向副轴 Y）不动。
    fn anchor_cross_y(&mut self, old_kh: f32, new_kh: f32, y: f32) {
        let y = f64::from(y);
        self.base.scroll_y = (self.base.scroll_y + y) / f64::from(old_kh) * f64::from(new_kh) - y;
    }

    /// 保持指针下的音高位置（纵向副轴 X）不动。
    fn anchor_cross_x(&mut self, old_kh: f32, new_kh: f32, x: f32) {
        let x = f64::from(x);
        self.base.scroll_x = (self.base.scroll_x + x) / f64::from(old_kh) * f64::from(new_kh) - x;
    }

    fn write_square_scales(&mut self, new_ppu: f64, new_kh: f32) {
        self.base.pixels_per_tick = new_ppu;
        self.key_height = new_kh;
        self.base.dirty = true;
    }

    /// 方形锁定下的二维指针缩放：两轴同比例缩放，并锚定指针下的时间与音高。
    ///
    /// 已到可行边界（缩放后两轴值不变）时直接返回，避免继续滚轮把 scroll 推走。
    pub fn zoom_square_around_pointer(&mut self, pointer_x: f32, pointer_y: f32, factor: f32) {
        let Some((old_ppu, old_kh, new_ppu, new_kh)) = self.square_lock_scales(factor) else {
            return;
        };
        if new_ppu == old_ppu && new_kh == old_kh {
            return;
        }
        let cross = self.viewport_h.max(0.0);
        let main = self.main_size.max(0.0);
        if self.is_vertical() {
            let ax = pointer_x.clamp(0.0, cross);
            let ay = pointer_y.clamp(0.0, main);
            self.anchor_cross_x(old_kh, new_kh, ax);
            self.anchor_time_y(old_ppu, new_ppu, ay);
        } else {
            let left = self.base.left_panel_width;
            let ax = pointer_x.clamp(left, left + main);
            let ay = pointer_y.clamp(0.0, cross);
            self.anchor_time_x(old_ppu, new_ppu, ax);
            self.anchor_cross_y(old_kh, new_kh, ay);
        }
        self.write_square_scales(new_ppu, new_kh);
    }

    /// 方形锁定下的单轴 `zoom_around_x`：锚定指针 x，另一轴锚定视口中心。
    fn zoom_square_around_x(&mut self, pointer_x: f32, factor: f32) {
        let Some((old_ppu, old_kh, new_ppu, new_kh)) = self.square_lock_scales(factor) else {
            return;
        };
        if new_ppu == old_ppu && new_kh == old_kh {
            return;
        }
        let cross = self.viewport_h.max(0.0);
        let main = self.main_size.max(0.0);
        if self.is_vertical() {
            let ax = pointer_x.clamp(0.0, cross);
            let cy = main * 0.5;
            self.anchor_cross_x(old_kh, new_kh, ax);
            self.anchor_time_y(old_ppu, new_ppu, cy);
        } else {
            let left = self.base.left_panel_width;
            let ax = pointer_x.clamp(left, left + main);
            let cy = cross * 0.5;
            self.anchor_time_x(old_ppu, new_ppu, ax);
            self.anchor_cross_y(old_kh, new_kh, cy);
        }
        self.write_square_scales(new_ppu, new_kh);
    }

    /// 方形锁定下的单轴 `zoom_around_y`：锚定指针 y，另一轴锚定视口中心。
    fn zoom_square_around_y(&mut self, pointer_y: f32, factor: f32) {
        let Some((old_ppu, old_kh, new_ppu, new_kh)) = self.square_lock_scales(factor) else {
            return;
        };
        if new_ppu == old_ppu && new_kh == old_kh {
            return;
        }
        let cross = self.viewport_h.max(0.0);
        let main = self.main_size.max(0.0);
        if self.is_vertical() {
            let cx = cross * 0.5;
            let ay = pointer_y.clamp(0.0, main);
            self.anchor_time_y(old_ppu, new_ppu, ay);
            self.anchor_cross_x(old_kh, new_kh, cx);
        } else {
            let left = self.base.left_panel_width;
            let cx = left + main * 0.5;
            let ay = pointer_y.clamp(0.0, cross);
            self.anchor_time_x(old_ppu, new_ppu, cx);
            self.anchor_cross_y(old_kh, new_kh, ay);
        }
        self.write_square_scales(new_ppu, new_kh);
    }

    /// 主轴上绝对值缩放：目标 `new_ppu` 由手势起点的 ppu × 总倍率得出，
    /// 不按每帧增量累乘，避免触摸采样次数影响最终缩放。
    pub fn set_main_zoom_around(&mut self, px: f32, new_ppu: f64) {
        let old = self.base.pixels_per_tick;
        let new = new_ppu.clamp(PIXELS_PER_TICK_MIN, PIXELS_PER_TICK_MAX);
        if (new - old).abs() <= f64::EPSILON {
            return;
        }
        // 锚点对应的「未滚动」主轴坐标：纵向镜像后取 main_size - px。
        let base = if self.is_vertical() {
            f64::from(self.main_size) - f64::from(px)
        } else {
            f64::from(px)
        };
        let tick = (base + self.main_scroll_val()) / old;
        self.base.pixels_per_tick = new;
        *self.main_scroll() = tick * new - base;
        self.base.dirty = true;
    }

    /// 主轴增量缩放（桌面滚轮等非捏合入口）。
    pub fn zoom_main_around(&mut self, px: f32, factor: f32) {
        let old = self.base.pixels_per_tick;
        self.base.pixels_per_tick = (self.base.pixels_per_tick * f64::from(factor))
            .clamp(PIXELS_PER_TICK_MIN, PIXELS_PER_TICK_MAX);
        // 锚点对应的「未滚动」主轴坐标：纵向镜像后取 main_size - px。
        let base = if self.is_vertical() {
            f64::from(self.main_size) - f64::from(px)
        } else {
            f64::from(px)
        };
        // Keep the tick under the pointer stationary
        let tick = (base + self.main_scroll_val()) / old;
        *self.main_scroll() = tick * self.base.pixels_per_tick - base;
        self.base.dirty = true;
    }

    /// Clamp 主轴滚动到 [0, max]（总 tick 域）。
    pub fn clamp_main_scroll(&mut self, main_size: f32, total_ticks: f64) {
        let max_scroll = (total_ticks * self.base.pixels_per_tick - f64::from(main_size)).max(0.0);
        let s = self.main_scroll();
        *s = s.clamp(0.0, max_scroll);
    }

    // ── 副轴（音高轴）语义访问器 ────────────────────────────────────────────

    /// 副轴视口长度：横向 = 内容区高度；纵向 = 内容区宽度。
    ///
    /// 纵向瀑布流下键盘在底部，音高轴（X）铺满整个内容宽度，**不扣键盘列宽**
    /// （`w` 已是不含标尺/滚动条的内容区宽度）。
    #[inline]
    pub fn cross_axis_len(&self, w: f32, h: f32) -> f32 {
        match self.orientation {
            Orientation::Horizontal => h,
            Orientation::Vertical => w.max(0.0),
        }
    }

    /// key 闭区间在副轴上的完整像素跨度（包含两端整行）。
    ///
    /// 横向高音在上：key_lo 的底缘才是区间下界，key_hi 的顶缘是上界；
    /// 不能拿 `key_to_cross_px(key_lo)` 直接当底缘，否则 41..=60 会画成
    /// 42..=59。统一取两个键整行的 min/max，横向/纵向都不会少边界行。
    pub fn keys_to_cross_span(&self, key_lo: u8, key_hi: u8) -> (f32, f32) {
        let (k0, k1) = (key_lo.min(key_hi), key_lo.max(key_hi));
        let mut visible = self.layout.visible_keys_in(k0, k1);
        let Some(first) = visible.next() else {
            return (0.0, 0.0);
        };
        let last = visible.next_back().unwrap_or(first);
        let kh = self.key_height;
        let a0 = self.key_to_cross_px(first as u8);
        let a1 = a0 + kh;
        let b0 = self.key_to_cross_px(last as u8);
        let b1 = b0 + kh;
        (a0.min(a1).min(b0).min(b1), a0.max(a1).max(b0).max(b1))
    }

    /// key → 副轴像素。
    /// 横向：y（顶部 = 最高键）；纵向：x（左缘 = 起始键）。
    #[inline]
    pub fn key_to_cross_px(&self, key: u8) -> f32 {
        match self.orientation {
            Orientation::Horizontal => self.key_to_y(key),
            Orientation::Vertical => {
                self.layout
                    .key_to_x(key as u16, self.key_height, self.base.scroll_x as f32)
            }
        }
    }

    /// 副轴像素 → key。
    #[inline]
    pub fn cross_px_to_key(&self, px: f32) -> u8 {
        match self.orientation {
            Orientation::Horizontal => {
                self.layout
                    .y_to_key(px, self.key_height, self.base.scroll_y as f32) as u8
            }
            Orientation::Vertical => {
                self.layout
                    .x_to_key(px, self.key_height, self.base.scroll_x as f32) as u8
            }
        }
    }

    /// 副轴滚动值（&mut）：横向 = scroll_y（key 滚动），纵向 = scroll_x。
    pub fn cross_scroll(&mut self) -> &mut f64 {
        match self.orientation {
            Orientation::Horizontal => &mut self.base.scroll_y,
            Orientation::Vertical => &mut self.base.scroll_x,
        }
    }

    #[inline]
    pub fn cross_scroll_val(&self) -> f64 {
        match self.orientation {
            Orientation::Horizontal => self.base.scroll_y,
            Orientation::Vertical => self.base.scroll_x,
        }
    }

    /// 副轴可见 key 范围（含 1 键 padding，用于粗剔除）。
    pub fn visible_cross_range(&self, cross_size: f32) -> (u8, u8) {
        let rows = self.layout.row_count();
        if rows == 0 {
            return (0, 0);
        }
        let last = rows - 1;
        let kh = self.key_height.max(f32::EPSILON);
        let (lo_row, hi_row) = match self.orientation {
            Orientation::Horizontal => {
                let top = self.layout.y_to_key(0.0, kh, self.base.scroll_y as f32);
                let bottom = self
                    .layout
                    .y_to_key(cross_size, kh, self.base.scroll_y as f32);
                let r0 = self.layout.key_to_row(top).unwrap_or(0);
                let r1 = self.layout.key_to_row(bottom).unwrap_or(last);
                let (a, b) = (r0.min(r1), r0.max(r1));
                (a.saturating_sub(1), (b + 1).min(last))
            }
            Orientation::Vertical => {
                // 纵向按行单位换算（每行等高），与键盘/背景共享同一几何。
                let scroll = self.base.scroll_x;
                let lo_units = scroll / f64::from(kh);
                let hi_units = (scroll + f64::from(cross_size)) / f64::from(kh);
                let a = ((lo_units.floor() as i64) - 1).clamp(0, last as i64) as u16;
                let b = (hi_units.ceil() as i64).clamp(0, last as i64) as u16;
                (a.min(b), a.max(b))
            }
        };
        let lo = self.layout.row_to_key(lo_row).unwrap_or(self.layout.start);
        let hi = self.layout.row_to_key(hi_row).unwrap_or(self.layout.start);
        ((lo as u8), (hi as u8))
    }

    /// 首次进入时的纵向缩放：让副轴一屏显示 `keys` 个键并居中。
    ///
    /// 同时写入 `viewport_h`，后续 `clamp_scroll` 会认为视口已初始化，
    /// 不会再用默认 64 键覆盖；窗口尺寸变化时按键数等比保持。
    pub fn set_initial_cross_zoom(&mut self, cross_size: f32, keys: f32) {
        if cross_size <= 0.0 || keys <= 0.0 {
            return;
        }
        self.viewport_h = cross_size;
        self.key_height = cross_size / keys;
        *self.cross_scroll() = f64::from((self.total_key_height() - cross_size).max(0.0)) / 2.0;
        self.base.dirty = true;
    }

    /// 副轴上围绕 `px` 缩放（音高缩放）。`cross_size` 为副轴视口长度。
    pub fn zoom_cross_around(&mut self, px: f32, factor: f32, cross_size: f32) {
        // 相对缩放：最小 = 全部键一屏（缩小极限），最大 = 12 键一屏（放大极限）。
        let min_kh = (cross_size / self.layout.row_count().max(1) as f32).max(0.0);
        let max_kh = (cross_size / 12.0).max(min_kh);
        let old = self.key_height;
        self.key_height = (self.key_height * factor).clamp(min_kh, max_kh);
        let old = f64::from(old);
        let px = f64::from(px);
        let new_scroll = (*self.cross_scroll() + px) / old * f64::from(self.key_height) - px;
        *self.cross_scroll() = new_scroll;
        self.base.dirty = true;
    }

    /// 副轴离散缩放（移动端捏合）：目标档位由手势起点高度 × 绝对总倍率决定，
    /// 与帧采样次数无关。
    pub fn set_cross_zoom_from_total(
        &mut self,
        px: f32,
        base_height: f32,
        total_scale: f32,
        cross_size: f32,
    ) {
        if !base_height.is_finite()
            || base_height <= 0.0
            || !total_scale.is_finite()
            || total_scale <= 0.0
        {
            return;
        }
        let min_h = (cross_size / self.layout.row_count().max(1) as f32).max(0.001);
        let max_h = KEY_HEIGHT_MAX.max(min_h);
        let Some(grid) = crate::log_zoom::LogZoomGrid::new(min_h, max_h, KEY_HEIGHT_ZOOM_RATIO)
        else {
            return;
        };
        let steps = crate::log_zoom::zoom_steps_for_total(total_scale, KEY_ZOOM_STEP_RATIO);
        let target = grid.height(grid.index(base_height) + steps);
        self.apply_cross_height_around(px, target, cross_size);
    }

    fn apply_cross_height_around(&mut self, px: f32, new_h: f32, cross_size: f32) -> bool {
        let old = self.key_height;
        if (new_h - old).abs() < 0.001 {
            return false;
        }
        self.key_height = new_h;
        let old = f64::from(old);
        let px = f64::from(px);
        *self.cross_scroll() = (*self.cross_scroll() + px) / old * f64::from(new_h) - px;
        self.clamp_cross_scroll(cross_size);
        self.base.dirty = true;
        true
    }

    /// 副轴离散缩放（移动端 PR 音高）：按档位跳变，输入先累积。
    ///
    /// `accum` 由调用方持有（移动端放在场景里），1.0 = 无累积。
    pub fn zoom_cross_discrete(&mut self, px: f32, factor: f32, cross_size: f32, accum: &mut f32) {
        if factor <= 0.0 || factor == 1.0 {
            return;
        }
        *accum *= factor;
        let dir = if *accum >= KEY_ZOOM_STEP_RATIO {
            1.0
        } else if *accum <= 1.0 / KEY_ZOOM_STEP_RATIO {
            -1.0
        } else {
            return;
        };
        *accum = 1.0;
        // 最小档 = 一屏全部键（随视口变化）；最大档仍是固定 64px。
        // 每一档乘/除固定比例（几何级数），缩放手感在对数尺度上均匀。
        let min_h = (cross_size / self.layout.row_count().max(1) as f32).max(0.001);
        let max_h = KEY_HEIGHT_MAX.max(min_h);
        let old = self.key_height;
        let Some(grid) = crate::log_zoom::LogZoomGrid::new(min_h, max_h, KEY_HEIGHT_ZOOM_RATIO)
        else {
            return;
        };
        let new_h = grid.step(old, dir as i32);
        self.apply_cross_height_around(px, new_h, cross_size);
    }

    /// Clamp 副轴滚动到 [0, max]（128 键域）。
    pub fn clamp_cross_scroll(&mut self, cross_size: f32) {
        let max_scroll = f64::from((self.total_key_height() - cross_size).max(0.0));
        let s = self.cross_scroll();
        *s = s.clamp(0.0, max_scroll);
    }

    // ── 通用 —— 相对视口尺寸的处理 ─────────────────────────────────────────

    /// Hash of all fields that affect GPU rendering output.
    /// Used as cache key for GPU layers.  Includes only fields that
    /// change the visual output — adding a new field here is mandatory
    /// when it affects rendering.
    pub fn render_hash(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.base.pixels_per_tick.to_bits().hash(&mut h);
        self.base.scroll_x.to_bits().hash(&mut h);
        self.base.scroll_y.to_bits().hash(&mut h);
        for v in [
            self.base.left_panel_width,
            self.key_height,
            self.orientation as u8 as f32,
        ] {
            v.to_bits().hash(&mut h);
        }
        self.layout.geometry_hash().hash(&mut h);
        h.finish()
    }

    /// Clamp scroll so the view doesn't go out of bounds.
    /// 内部按 orientation 拆分为主轴（时间）与副轴（音高）两个方向的 clamp。
    pub fn clamp_scroll(&mut self, width: f32, height: f32, total_ticks: f64) {
        let old_main = self.main_scroll_val();
        let old_cross = self.cross_scroll_val();
        let old_kh = self.key_height;

        let main_size = self.main_axis_len(width, height);
        let cross_size = self.cross_axis_len(width, height);
        self.main_size = main_size;

        // 主轴（时间）
        self.clamp_main_scroll(main_size, total_ticks);

        // 副轴（音高）：缩放是相对的：视口尺寸变化（如窗口最大化）时按比例
        // 换算 key_height/scroll，保持显示的键数不变（居中位置也自动保持）。
        if cross_size > 0.0 {
            if self.viewport_h > 0.0 && cross_size != self.viewport_h {
                let ratio = cross_size / self.viewport_h;
                self.key_height = (self.key_height * ratio).clamp(
                    cross_size / self.layout.row_count().max(1) as f32,
                    cross_size / 12.0,
                );
                let s = self.cross_scroll();
                *s *= f64::from(ratio);
            } else if self.viewport_h == 0.0 {
                // 首次初始化：默认显示 64 键，视口居中。
                self.key_height = cross_size / 64.0;
                *self.cross_scroll() =
                    f64::from((self.total_key_height() - cross_size).max(0.0)) / 2.0;
            }
        }
        self.viewport_h = cross_size;

        // 全部键总高未超过副轴视口（含略超几像素的浮点误差）时吸附填满。
        let total = self.total_key_height();
        let units = self.layout.total_units().max(1.0);
        if cross_size > 0.0 && total < cross_size + 5.0 {
            self.key_height = cross_size / units;
        }

        // 副轴（音高）clamp
        self.clamp_cross_scroll(cross_size);

        if old_main != self.main_scroll_val()
            || old_cross != self.cross_scroll_val()
            || old_kh != self.key_height
        {
            self.base.dirty = true;
        }
        self.clamp_scope();
    }

    /// Zoom around a pointer position on the horizontal axis (屏幕 X 轴)。
    /// 横向 = 时间缩放（沿 X）；纵向 = 音高缩放（沿 X，副轴尺寸用视口值）。
    #[inline]
    pub fn zoom_around_x(&mut self, pointer_x: f32, zoom_factor: f32) {
        if self.square_lock_active() {
            self.zoom_square_around_x(pointer_x, zoom_factor);
            return;
        }
        if self.is_vertical() {
            let cross_size = if self.viewport_h > 0.0 {
                self.viewport_h
            } else {
                self.key_height * 64.0
            };
            self.zoom_cross_around(pointer_x, zoom_factor, cross_size);
        } else {
            self.base.zoom_around_x(pointer_x, zoom_factor);
            self.clamp_scope();
        }
    }

    /// 把时间缩放/滚动立即夹紧到 CLIP 范围。
    ///
    /// 在 zoom/scroll 内部调用，避免越界后下一帧才跳回。
    pub fn clamp_scope(&mut self) {
        let Some((start, end)) = self.scope_ticks else {
            return;
        };
        if self.is_vertical() || self.scope_viewport_w <= 0.0 {
            return;
        }
        let len = (end - start).max(1.0);
        let viewport = f64::from((self.scope_viewport_w - self.base.left_panel_width).max(1.0));
        let min_ppu = viewport / len;
        if self.base.pixels_per_tick < min_ppu {
            self.base.pixels_per_tick = min_ppu;
        }
        let ppu = self.base.pixels_per_tick;
        let min_scroll = (start * ppu).max(0.0);
        let max_scroll = (end * ppu - viewport).max(min_scroll);
        self.base.scroll_x = self.base.scroll_x.clamp(min_scroll, max_scroll);
    }

    /// Zoom around a pointer position on the vertical axis (屏幕 Y 轴)。
    /// 横向 = 音高缩放（沿 Y）；纵向 = 时间缩放（沿 Y）。
    /// 因此这两个方法在任意方向下都按「屏幕轴」语义工作。
    pub fn zoom_around_y(&mut self, pointer_y: f32, zoom_factor: f32, viewport_height: f32) {
        if self.square_lock_active() {
            self.zoom_square_around_y(pointer_y, zoom_factor);
            return;
        }
        if self.is_vertical() {
            self.zoom_main_around(pointer_y, zoom_factor);
        } else {
            self.zoom_cross_around(pointer_y, zoom_factor, viewport_height);
        }
    }

    /// 时间轴 fit：让全曲 tick 范围铺满主轴视口。
    pub fn fit_time(&mut self, main_size: f32, total_ticks: f64) {
        if total_ticks > 0.0 && main_size > 0.0 {
            self.base.pixels_per_tick = (f64::from(main_size) / total_ticks)
                .clamp(PIXELS_PER_TICK_MIN, PIXELS_PER_TICK_MAX);
            *self.main_scroll() = 0.0;
            self.base.dirty = true;
        }
    }

    /// 音高轴 fit：让全部音高行铺满副轴视口。
    pub fn fit_pitch(&mut self, cross_size: f32) {
        if cross_size > 0.0 {
            self.key_height = cross_size / self.layout.total_units().max(1.0);
            *self.cross_scroll() = 0.0;
            self.base.dirty = true;
        }
    }

    /// 切换键数（88/128/256），保留工作调式与显示模式，按视口中心锚定。
    pub fn set_key_count(&mut self, count: u16) {
        if self.layout.count == count {
            return;
        }
        let next = PitchLayout::new(count, self.layout.working, self.layout.mode);
        self.apply_layout(next, None);
    }

    /// 切换工作调式 / 显示模式，构造新布局并按锚点保持行高与指针音高。
    /// `anchor_cross_px` 是副轴内容区像素位置（None = 视口中心）。
    /// 返回是否发生了布局变化。
    pub fn set_scale_layout(
        &mut self,
        working: WorkingScale,
        mode: ScaleViewMode,
        anchor_cross_px: Option<f32>,
    ) -> bool {
        if self.layout.working == working && self.layout.mode == mode {
            return false;
        }
        let next = PitchLayout::new(self.layout.count, working, mode);
        self.apply_layout(next, anchor_cross_px);
        true
    }

    /// 应用一个新布局：保持行高与时间轴，按锚点像素保留指针下音高及行内位置；
    /// 锚点音在目标布局隐藏时取最近可见键（等距取低音），最后约束副轴滚动。
    pub fn apply_layout(&mut self, new_layout: PitchLayout, anchor_cross_px: Option<f32>) {
        if self.layout == new_layout {
            return;
        }
        let old = std::mem::replace(&mut self.layout, new_layout);
        self.base.dirty = true;
        if old.same_geometry(&self.layout) {
            return;
        }
        let cross_size = self.viewport_h;
        let kh = self.key_height;
        if cross_size <= 0.0 || kh <= 0.0 {
            return;
        }
        let px = anchor_cross_px
            .unwrap_or(cross_size * 0.5)
            .clamp(0.0, cross_size);
        let (anchor_key, frac) = match self.orientation {
            Orientation::Horizontal => {
                let rows = old.row_count();
                if rows == 0 {
                    return;
                }
                let u = (f64::from(rows as f32 * kh) - self.base.scroll_y - f64::from(px))
                    / f64::from(kh);
                let (row, frac) = if u <= 0.0 {
                    (0u16, 0.0f64)
                } else if u >= rows as f64 {
                    (rows - 1, 1.0)
                } else {
                    let r = u.floor() as u16;
                    (r, u - f64::from(r))
                };
                (old.row_to_key(row).unwrap_or(old.start), frac)
            }
            Orientation::Vertical => {
                let rows = old.row_count();
                if rows == 0 {
                    return;
                }
                let u = (f64::from(px) + self.base.scroll_x) / f64::from(kh);
                let (row, frac) = if u <= 0.0 {
                    (0u16, 1.0f64 * 0.0)
                } else if u >= rows as f64 {
                    (rows - 1, 1.0)
                } else {
                    let r = u.floor() as u16;
                    (r, u - f64::from(r))
                };
                (old.row_to_key(row).unwrap_or(old.start), frac)
            }
        };
        let target_key = if self.layout.is_visible_key(anchor_key) {
            anchor_key
        } else {
            self.layout.nearest_visible_key(anchor_key)
        };
        let Some(new_row) = self.layout.key_to_row(target_key) else {
            return;
        };
        match self.orientation {
            Orientation::Horizontal => {
                let u_new = new_row as f64 + frac;
                self.base.scroll_y =
                    (self.layout.row_count() as f64 - u_new) * f64::from(kh) - f64::from(px);
            }
            Orientation::Vertical => {
                self.base.scroll_x = (new_row as f64 + frac) * f64::from(kh) - f64::from(px);
            }
        }
        self.clamp_cross_scroll(cross_size);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_view() -> PianoRollView {
        PianoRollView {
            base: TimelineViewBase {
                pixels_per_tick: 0.15,
                scroll_x: 0.0,
                scroll_y: 0.0,
                left_panel_width: 60.0,
                dirty: false,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            key_height: 12.0,
            viewport_h: 0.0,
            main_size: 0.0,
            orientation: Orientation::Horizontal,
            layout: PitchLayout::default(),
            scope_ticks: None,
            scope_viewport_w: 0.0,
            square_lock_ticks: None,
        }
    }

    fn make_vertical() -> PianoRollView {
        let mut v = make_view();
        v.orientation = Orientation::Vertical;
        v
    }

    // ── 音阶布局锚点/可见范围回归 ──

    #[test]
    fn apply_layout_preserves_pointer_anchor_horizontal() {
        let mut v = PianoRollView {
            key_height: 10.0,
            viewport_h: 600.0,
            ..Default::default()
        };
        // 指针停在 key 60 行中心 y=300（key_to_y(60)=295）。
        v.base.scroll_y = 670.0 - 295.0;
        assert_eq!(v.key_to_y(60), 295.0);
        let scale = PitchLayout::new(128, WorkingScale::C_MAJOR, ScaleViewMode::Scale);
        v.apply_layout(scale, Some(300.0));
        assert_eq!(v.layout.mode, ScaleViewMode::Scale);
        assert_eq!(v.key_height, 10.0, "保持行高");
        assert!((v.key_to_y(60) - 295.0).abs() < 0.01, "C4 光标行内位置保持");
        assert!((v.key_to_y(60) + 5.0 - 300.0).abs() < 0.01);
        assert_eq!(v.y_to_key(300.0), 60);
    }

    #[test]
    fn apply_layout_anchors_hidden_key_to_nearest_lower_tie() {
        let mut v = PianoRollView {
            key_height: 10.0,
            viewport_h: 300.0,
            ..Default::default()
        };
        // 指针停在 C#4(61) 行中心 y=200。
        v.base.scroll_y = (128.0 - 1.0 - 61.0) * 10.0 - (200.0 - 5.0);
        assert!((v.key_to_y(61) + 5.0 - 200.0).abs() < 0.01);
        let scale = PitchLayout::new(128, WorkingScale::C_MAJOR, ScaleViewMode::Scale);
        v.apply_layout(scale, Some(200.0));
        // C#4 等距 C4/D4 -> 取低音 C4，保持行内位置（行中心仍在 200）。
        assert!((v.key_to_y(60) + 5.0 - 200.0).abs() < 0.01);
    }

    #[test]
    fn apply_layout_preserves_pointer_anchor_vertical() {
        let mut v = PianoRollView {
            key_height: 10.0,
            viewport_h: 300.0,
            orientation: Orientation::Vertical,
            ..Default::default()
        };
        v.base.scroll_x = 500.0;
        assert!((v.key_to_cross_px(60) + 5.0 - 105.0).abs() < 0.01);
        let scale = PitchLayout::new(128, WorkingScale::C_MAJOR, ScaleViewMode::Scale);
        v.apply_layout(scale, Some(105.0));
        assert!((v.key_to_cross_px(60) + 5.0 - 105.0).abs() < 0.01);
        assert_eq!(v.cross_px_to_key(105.0), 60);
    }

    #[test]
    fn same_geometry_switch_keeps_scroll_exactly() {
        let mut v = PianoRollView {
            key_height: 10.0,
            viewport_h: 600.0,
            ..Default::default()
        };
        v.base.scroll_y = 123.0;
        let before = v.base.scroll_y;
        let highlight = PitchLayout::new(
            128,
            WorkingScale {
                root: 9,
                scale: crate::ScaleType::NaturalMinor,
            },
            ScaleViewMode::Highlight,
        );
        v.apply_layout(highlight, Some(300.0));
        assert_eq!(v.base.scroll_y, before, "同几何换调式/高亮不挪视口");
        assert_eq!(v.layout.working.root, 9);
    }

    #[test]
    fn set_key_count_keeps_scale_mode_and_working() {
        let mut v = PianoRollView {
            viewport_h: 500.0,
            key_height: 12.0,
            ..Default::default()
        };
        let working = WorkingScale {
            root: 2,
            scale: crate::ScaleType::Major,
        };
        v.set_scale_layout(working, ScaleViewMode::Scale, None);
        v.set_key_count(88);
        assert_eq!(v.layout.count, 88);
        assert_eq!(v.layout.start, crate::PIANO88_START);
        assert_eq!(v.layout.mode, ScaleViewMode::Scale);
        assert_eq!(v.layout.working, working);
        assert!(v.layout.is_visible_key(62));
        assert!(!v.layout.is_visible_key(63)); // D#4 不在 D 大调
        assert!(
            v.cross_scroll_val()
                <= f64::from((v.total_key_height() - v.viewport_h).max(0.0)) + 0.01
        );
    }

    #[test]
    fn visible_cross_range_returns_real_visible_keys_not_rows() {
        let mut v = PianoRollView {
            key_height: 10.0,
            orientation: Orientation::Vertical,
            layout: PitchLayout::new(128, WorkingScale::C_MAJOR, ScaleViewMode::Scale),
            ..Default::default()
        };
        v.base.scroll_x = 0.0;
        let (lo, hi) = v.visible_cross_range(120.0);
        assert_eq!(lo, 0, "可见首键是真实 key 0");
        // 第 12 行（0 起）是 A0=21，不是行号 12。
        assert_eq!(hi, 21);
        assert!(v.layout.is_visible_key(u16::from(hi)));
        assert!(!v.layout.is_visible_key(u16::from(hi) - 1));
    }

    #[test]
    fn pitch_shift_rows_maps_c_major_chord() {
        let layout = PitchLayout::new(128, WorkingScale::C_MAJOR, ScaleViewMode::Scale);
        let shift = |rows| crate::PitchShift::Rows {
            layout: layout.clone(),
            delta_rows: rows,
        };
        let map = |s: &crate::PitchShift, keys: [u8; 3]| keys.map(|k| s.map_key(k));
        assert_eq!(map(&shift(0), [60, 64, 67]), [60, 64, 67]);
        assert_eq!(map(&shift(1), [60, 64, 67]), [62, 65, 69]); // D F A
        assert_eq!(map(&shift(2), [60, 64, 67]), [64, 67, 71]); // E G B
        assert_eq!(map(&shift(3), [60, 64, 67]), [65, 69, 72]); // F A C
        assert_eq!(map(&shift(6), [60, 64, 67]), [71, 74, 77]); // B D F
        assert_eq!(shift(1).offset_key_range(60, 67), (62, 69));
        assert_eq!(shift(-1).offset_key_range(60, 67), (59, 65));
        // 隐藏键不参与行映射，is_exact 为 false。
        assert!(!shift(1).is_exact(61));
        assert!(shift(1).is_exact(60));
    }

    #[test]
    fn test_orientation_toggle() {
        assert_eq!(Orientation::Horizontal.toggled(), Orientation::Vertical);
        assert_eq!(Orientation::Vertical.toggled(), Orientation::Horizontal);
        assert_eq!(Orientation::default(), Orientation::Horizontal);
    }

    #[test]
    fn test_default_values() {
        let v = PianoRollView::default();
        assert_eq!(v.key_height, 12.0);
        assert_eq!(v.base.pixels_per_tick, 0.15);
        assert_eq!(v.base.left_panel_width, 60.0);
        assert_eq!(v.viewport_h, 0.0);
        assert_eq!(v.orientation, Orientation::Horizontal);
        assert!(v.base.dirty);
    }

    #[test]
    fn test_keyboard_width() {
        let v = make_view();
        assert_eq!(v.keyboard_width(), 60.0);
    }

    #[test]
    fn test_total_key_height() {
        let v = make_view();
        assert_eq!(v.total_key_height(), 128.0 * 12.0);
    }

    // ── 横向：主轴 = X，副轴 = Y（与原实现一致的回归） ──

    #[test]
    fn test_tick_to_x_origin() {
        let v = make_view();
        let x = v.tick_to_x(0.0);
        assert!((x - 60.0).abs() < 0.01);
    }

    #[test]
    fn test_key_to_y_key_60() {
        let v = make_view();
        let y = v.key_to_y(60);
        assert!((y - 804.0).abs() < 0.01);
    }

    #[test]
    fn test_y_to_key_roundtrip() {
        let v = make_view();
        for key in [0, 12, 36, 60, 72, 127] {
            let y = v.key_to_y(key);
            let back = v.y_to_key(y + 6.0);
            assert_eq!(back, key, "key {} roundtrip failed", key);
        }
    }

    #[test]
    fn test_axis_lens_horizontal() {
        let v = make_view();
        assert!((v.main_axis_len(1100.0, 500.0) - 1040.0).abs() < 0.01);
        assert!((v.cross_axis_len(1100.0, 500.0) - 500.0).abs() < 0.01);
        let (lo, hi) = v.visible_cross_range(500.0);
        assert!(lo < hi && hi <= 127);
    }

    // ── 纵向：主轴 = Y，副轴 = X ──

    #[test]
    fn test_axis_lens_vertical() {
        let v = make_vertical();
        assert!((v.main_axis_len(1100.0, 500.0) - 500.0).abs() < 0.01);
        // 纵向音高轴铺满内容宽度，不扣键盘列宽。
        assert!((v.cross_axis_len(1100.0, 500.0) - 1100.0).abs() < 0.01);
    }

    #[test]
    fn test_vertical_main_px_roundtrip() {
        let mut v = make_vertical();
        v.base.pixels_per_tick = 0.15;
        v.base.scroll_y = 100.0;
        v.main_size = 500.0;
        for tick in [0.0, 480.0, 960.0, 12345.0] {
            let px = v.tick_to_main_px(tick);
            let back = v.main_px_to_tick(px);
            assert!((back - tick).abs() < 0.1, "tick {tick} roundtrip: {back}");
        }
    }

    #[test]
    fn test_vertical_tick0_at_bottom() {
        let mut v = make_vertical();
        v.main_size = 500.0;
        v.base.pixels_per_tick = 0.15;
        // 纵向瀑布流：tick 0 在底部（y 最大），tick 增大朝上（y 减小）。
        let px0 = v.tick_to_main_px(0.0);
        let px1 = v.tick_to_main_px(480.0);
        assert!((px0 - 500.0).abs() < 0.01);
        assert!((px1 - (500.0 - 480.0 * 0.15)).abs() < 0.01);
        assert!(px1 < px0);
    }

    #[test]
    fn test_vertical_key_to_cross_px() {
        let v = make_vertical();
        // 纵向：key 0（低音）在左，key 127（高音）在右。
        let x0 = v.key_to_cross_px(0);
        let x127 = v.key_to_cross_px(127);
        assert!((x0 - 0.0).abs() < 0.01);
        assert!((x127 - 127.0 * 12.0).abs() < 0.01);
        assert!(x127 > x0);
    }

    #[test]
    fn keys_span_includes_boundary_rows_horizontal() {
        let v = PianoRollView {
            key_height: 10.0,
            ..PianoRollView::default()
        };
        let (lo, hi) = v.keys_to_cross_span(41, 60);
        let top = v.key_to_cross_px(60);
        let bottom = v.key_to_cross_px(41) + 10.0;
        assert!((lo - top).abs() < 0.01, "上界应是 key 60 的顶缘");
        assert!((hi - bottom).abs() < 0.01, "下界应是 key 41 的底缘");
        assert!((hi - lo - 20.0 * 10.0).abs() < 0.01, "41..=60 应覆盖 20 行");
    }

    #[test]
    fn keys_span_includes_boundary_rows_vertical() {
        let v = make_vertical();
        let (lo, hi) = v.keys_to_cross_span(41, 60);
        assert!((lo - v.key_to_cross_px(41)).abs() < 0.01);
        assert!(
            (hi - (v.key_to_cross_px(60) + v.key_height)).abs() < 0.01,
            "纵向右界应是 key 60 整行的右缘"
        );
        assert!((hi - lo - 20.0 * v.key_height).abs() < 0.01);
    }

    #[test]
    fn test_vertical_cross_px_to_key_roundtrip() {
        let mut v = make_vertical();
        v.base.scroll_x = 12.0;
        for key in [0u8, 12, 36, 60, 72, 127] {
            let x = v.key_to_cross_px(key);
            let back = v.cross_px_to_key(x + v.key_height * 0.5);
            assert_eq!(back, key, "key {key} roundtrip failed");
        }
    }

    #[test]
    fn test_vertical_visible_main_range() {
        let mut v = make_vertical();
        v.main_size = 500.0;
        v.base.pixels_per_tick = 0.15;
        v.base.scroll_y = 150.0;
        let (start, end) = v.visible_main_range(500.0);
        assert!((start - 1000.0).abs() < 1.0);
        assert!((end - (1000.0 + 3333.33)).abs() < 1.0);
    }

    #[test]
    fn test_vertical_visible_cross_range() {
        let mut v = make_vertical();
        v.base.scroll_x = 0.0;
        v.key_height = 12.0;
        let (lo, hi) = v.visible_cross_range(1200.0);
        assert_eq!(lo, 0);
        assert_eq!(hi, 100);
    }

    #[test]
    fn test_zoom_main_preserves_pointer() {
        let mut v = make_vertical();
        v.base.pixels_per_tick = 0.15;
        v.base.scroll_y = 150.0;
        let px = 300.0;
        let tick_before = v.main_px_to_tick(px);
        v.zoom_main_around(px, 2.0);
        let tick_after = v.main_px_to_tick(px);
        assert!((tick_before - tick_after).abs() < 1.0);
    }

    #[test]
    fn test_zoom_cross_around_horizontal_equals_zoom_around_y() {
        // 横向：zoom_cross_around == 旧 zoom_around_y（回归）。
        let mut a = make_view();
        let mut b = make_view();
        let py = 200.0;
        a.zoom_around_y(py, 2.0, 500.0);
        b.zoom_cross_around(py, 2.0, 500.0);
        assert!((a.key_height - b.key_height).abs() < 0.001);
        assert!((a.base.scroll_y - b.base.scroll_y).abs() < 0.001);
    }

    #[test]
    fn test_zoom_cross_preserves_pointer() {
        let mut v = make_vertical();
        v.key_height = 12.0;
        v.base.scroll_x = 60.0;
        let px = 200.0;
        let key_before = v.cross_px_to_key(px);
        v.zoom_cross_around(px, 2.0, 1040.0);
        let key_after = v.cross_px_to_key(px);
        assert_eq!(key_before, key_after);
    }

    #[test]
    fn test_key_height_discrete_zoom_steps() {
        let mut v = make_view();
        let mut acc = 1.0;
        let cross = 800.0;
        let min_h = cross / 128.0;
        // 下限：缩到底不再变小，反向放大一档再缩回必须回到下限。
        v.key_height = min_h;
        v.zoom_cross_discrete(200.0, 0.8, cross, &mut acc);
        assert!((v.key_height - min_h).abs() < 0.01, "下限不能继续缩");
        acc = 1.0;
        v.zoom_cross_discrete(200.0, 1.2, cross, &mut acc);
        let up = v.key_height;
        assert!(up > min_h, "从下限放大一档");
        acc = 1.0;
        v.zoom_cross_discrete(200.0, 0.8, cross, &mut acc);
        assert!((v.key_height - min_h).abs() < 0.01, "反向一档必须回到下限");

        // 上限：120 附近的边界不能被 clamp 吃掉档位。
        v.key_height = KEY_HEIGHT_MAX;
        acc = 1.0;
        v.zoom_cross_discrete(200.0, 1.2, cross, &mut acc);
        assert!(
            (v.key_height - KEY_HEIGHT_MAX).abs() < 0.01,
            "上限不能继续放大"
        );
        acc = 1.0;
        v.zoom_cross_discrete(200.0, 0.8, cross, &mut acc);
        let down = v.key_height;
        assert!(down < KEY_HEIGHT_MAX, "从上限缩一档");
        acc = 1.0;
        v.zoom_cross_discrete(200.0, 1.2, cross, &mut acc);
        assert!(
            (v.key_height - KEY_HEIGHT_MAX).abs() < 0.01,
            "反向一档必须回到上限"
        );

        // 小于跳档比例的微动不跳。
        let before = v.key_height;
        v.zoom_cross_discrete(200.0, 1.05, cross, &mut acc);
        assert_eq!(v.key_height, before);
    }

    #[test]
    fn test_discrete_zoom_out_reaches_fit_128_keys() {
        let mut v = make_view();
        let mut acc = 1.0;
        v.key_height = 16.0;
        let cross_size = 758.0;
        // 一路缩小，最终档位必须是一屏 128 键（iPad 等矮视口）。
        for _ in 0..8 {
            v.zoom_cross_discrete(200.0, 0.8, cross_size, &mut acc);
        }
        assert!((v.key_height - cross_size / 128.0).abs() < 0.01);
    }

    #[test]
    fn test_initial_cross_zoom_keeps_key_count() {
        let mut v = make_view();
        v.set_initial_cross_zoom(800.0, 32.0);
        assert!((v.key_height - 25.0).abs() < 0.01);
        // 同尺寸再 clamp 不应回退到默认 64 键。
        v.clamp_scroll(1280.0, 800.0, 10000.0);
        assert!((v.key_height - 25.0).abs() < 0.01);
        // 视口变大时按键数等比换算（仍是 32 键/屏）。
        v.clamp_scroll(1280.0, 1600.0, 10000.0);
        assert!((v.key_height - 50.0).abs() < 0.01);
    }

    #[test]
    fn test_clamp_scroll_vertical() {
        let mut v = make_vertical();
        v.base.pixels_per_tick = 0.15;
        v.base.scroll_y = 99999.0;
        v.base.scroll_x = 99999.0;
        v.clamp_scroll(1100.0, 500.0, 10000.0);
        // 主轴（scroll_y）clamp 到总 tick 域
        assert!(v.base.scroll_y <= 10000.0 * 0.15 - 500.0 + 0.01);
        // 副轴（scroll_x）首次初始化为 64 键居中（纵向音高轴铺满内容宽度，不扣键盘列宽）
        let cross_size = 1100.0;
        assert!((v.key_height - cross_size / 64.0).abs() < 0.01);
        assert!(v.base.scroll_x <= f64::from((128.0 * v.key_height - cross_size) / 2.0) + 0.01);
    }

    #[test]
    fn test_set_orientation_swaps_scrolls_and_keeps_viewport() {
        let mut v = make_view();
        v.viewport_h = 800.0;
        v.base.scroll_x = 123.0;
        v.base.scroll_y = 456.0;
        v.set_orientation(Orientation::Vertical);
        assert_eq!(v.orientation, Orientation::Vertical);
        // 主/副轴滚动值互换（保持时间/音高位置连续）
        assert_eq!(v.base.scroll_x, 456.0);
        assert_eq!(v.base.scroll_y, 123.0);
        // 不重置副轴视口：下一帧 clamp_scroll 据此等比换算，保持缩放
        assert_eq!(v.viewport_h, 800.0);
        assert!(v.base.dirty);
        // set 相同方向不变
        let dirty = v.base.dirty;
        v.set_orientation(Orientation::Vertical);
        assert_eq!(v.base.scroll_x, 456.0);
        assert_eq!(v.base.dirty, dirty);
    }

    // ── 方形比例锁定缩放：二维锚定指针 + 到边界不漂移 ──

    fn make_locked_horizontal(ticks: u32) -> PianoRollView {
        let mut v = make_view();
        v.set_square_lock_ticks(Some(ticks));
        v.key_height = (v.base.pixels_per_tick * f64::from(ticks)) as f32;
        v.viewport_h = 800.0; // 避免 clamp_scroll 按首次初始化把 key_height 改成 800/64
        v.base.scroll_x = 800.0;
        v.base.scroll_y = 200.0;
        v.clamp_scroll(1200.0, 800.0, 100000.0);
        v
    }

    fn make_locked_vertical(ticks: u32) -> PianoRollView {
        let mut v = make_vertical();
        v.set_square_lock_ticks(Some(ticks));
        v.base.pixels_per_tick = 0.1;
        v.key_height = (v.base.pixels_per_tick * f64::from(ticks)) as f32;
        v.viewport_h = 1100.0; // 纵向副轴视口宽，避免首次初始化覆盖 key_height
        v.base.scroll_x = 80.0;
        v.base.scroll_y = 100.0;
        v.clamp_scroll(1100.0, 500.0, 100000.0);
        v
    }

    /// 横向：锁定后缩放锚定鼠标 x/y 两轴（tick 与音高都不动），比例保持方形。
    #[test]
    fn test_square_lock_zoom_anchors_pointer_both_axes_horizontal() {
        let ticks = 120u32;
        let mut v = make_locked_horizontal(ticks);
        let (px, py) = (420.0, 230.0);
        let tick_before = v.x_to_tick(px);
        let cross_before = (v.base.scroll_y + f64::from(py)) / f64::from(v.key_height);
        let ppu_before = v.base.pixels_per_tick;
        let kh_before = v.key_height;

        v.zoom_square_around_pointer(px, py, 1.25);
        assert!((v.base.pixels_per_tick - ppu_before * 1.25).abs() < 1e-5);
        assert!((v.key_height - kh_before * 1.25).abs() < 1e-4);
        assert!(
            (v.x_to_tick(px) - tick_before).abs() < 0.5,
            "横轴缩放后指针下 tick 应不动"
        );
        let cross_after = (v.base.scroll_y + f64::from(py)) / f64::from(v.key_height);
        assert!(
            (cross_after - cross_before).abs() < 1e-4,
            "锁定缩放也应锚定鼠标 y 轴: {cross_before} -> {cross_after}"
        );
        assert!((v.base.pixels_per_tick * f64::from(ticks) - f64::from(v.key_height)).abs() < 1e-4);
    }

    /// 纵向：锁定后缩放锚定鼠标 x/y 两轴（音高位置与时间 tick 都不动）。
    #[test]
    fn test_square_lock_zoom_anchors_pointer_both_axes_vertical() {
        let ticks = 120u32;
        let mut v = make_locked_vertical(ticks);
        let (px, py) = (310.0, 220.0);
        let tick_before = v.main_px_to_tick(py);
        let cross_before = (v.base.scroll_x + f64::from(px)) / f64::from(v.key_height);
        let ppu_before = v.base.pixels_per_tick;
        let kh_before = v.key_height;

        v.zoom_square_around_pointer(px, py, 0.8);
        assert!((v.base.pixels_per_tick - ppu_before * 0.8).abs() < 1e-5);
        assert!((v.key_height - kh_before * 0.8).abs() < 1e-4);
        assert!((v.main_px_to_tick(py) - tick_before).abs() < 0.5);
        let cross_after = (v.base.scroll_x + f64::from(px)) / f64::from(v.key_height);
        assert!(
            (cross_after - cross_before).abs() < 1e-4,
            "纵向锁定缩放应锚定指针 x 轴: {cross_before} -> {cross_after}"
        );
    }

    /// 回归：缩到最小后继续缩小，视角不能朝歌曲开头快速漂移（scroll 必须保持不动）。
    #[test]
    fn test_square_lock_zoom_out_at_min_does_not_drift_scroll() {
        let ticks = 120u32;
        let mut v = make_locked_horizontal(ticks);
        // 一路缩小到锁定可行下限（行高 = 视口/128）。
        for _ in 0..80 {
            v.zoom_square_around_pointer(420.0, 230.0, 0.8);
        }
        let min_ppu = (800.0 / 128.0) / f64::from(ticks);
        // 模拟每帧 clamp_scroll：缩小时 scroll 可能被左界 0 夹住，但不能越过。
        for _ in 0..80 {
            v.zoom_square_around_pointer(420.0, 230.0, 0.8);
            v.clamp_scroll(1200.0, 800.0, 100000.0);
        }
        assert!(
            (v.base.pixels_per_tick - min_ppu).abs() < 1e-5,
            "应缩到锁定最小 ppu={min_ppu}，实际 {}",
            v.base.pixels_per_tick
        );
        let snap = (
            v.base.pixels_per_tick,
            v.key_height,
            v.base.scroll_x,
            v.base.scroll_y,
        );
        // 继续缩小：滚轮/捏合多次，所有状态都不应变化（尤其 scroll_x 不能朝 0 走）。
        for _ in 0..20 {
            v.zoom_square_around_pointer(420.0, 230.0, 0.8);
            v.zoom_around_x(420.0, 0.8);
            v.zoom_around_y(230.0, 0.8, 800.0);
            v.clamp_scroll(1200.0, 800.0, 100000.0);
        }
        assert_eq!(
            (
                v.base.pixels_per_tick,
                v.key_height,
                v.base.scroll_x,
                v.base.scroll_y
            ),
            snap,
            "到达锁定最小缩放后继续缩小不得推动视角"
        );
        assert!(v.base.scroll_x > 0.0, "视角不应被推到歌曲开头");
    }

    /// 单轴缩放入口（滚动条/标尺）在锁定下也按同一可行范围夹紧并同步另一轴。
    #[test]
    fn test_square_lock_single_axis_zoom_clamps_and_keeps_ratio() {
        let ticks = 120u32;
        let mut v = make_locked_horizontal(ticks);
        let min_ppu = (800.0 / 128.0) / f64::from(ticks);
        for _ in 0..80 {
            v.zoom_around_x(400.0, 0.8);
        }
        assert!((v.base.pixels_per_tick - min_ppu).abs() < 1e-5);
        assert!((v.base.pixels_per_tick * f64::from(ticks) - f64::from(v.key_height)).abs() < 1e-4);
        let sx = v.base.scroll_x;
        v.zoom_around_x(400.0, 0.8);
        assert_eq!(v.base.scroll_x, sx, "单轴缩到下限后继续缩不能推走 scroll_x");
    }

    /// 绝对总倍率离散缩放与采样次数无关：同一总倍率拆成多帧仍到同一档位。
    #[test]
    fn absolute_cross_zoom_is_sample_count_independent() {
        let mut base = PianoRollView::default();
        base.clamp_scroll(1000.0, 800.0, 100_000.0);
        base.key_height = 24.0;
        let mut one = base.clone();
        one.set_cross_zoom_from_total(300.0, 24.0, 1.21, 800.0);
        let mut many = base.clone();
        many.set_cross_zoom_from_total(300.0, 24.0, 1.1, 800.0);
        many.set_cross_zoom_from_total(300.0, 24.0, 1.21, 800.0);
        assert!((one.key_height - many.key_height).abs() < 1e-4);
        assert!((one.base.scroll_y - many.base.scroll_y).abs() < 1e-3);
        assert!(one.key_height > 24.0);
    }

    /// 切换方向后 clamp_scroll 能重新初始化（不 panic、键数正常）。
    #[test]
    fn test_clamp_scroll_after_switching_orientation() {
        let mut v = make_view();
        v.clamp_scroll(1100.0, 600.0, 10000.0);
        v.set_orientation(Orientation::Vertical);
        v.clamp_scroll(1100.0, 600.0, 10000.0);
        let cross_size = 1100.0;
        assert!((v.key_height - cross_size / 64.0).abs() < 0.01);
        assert!(v.base.scroll_x >= 0.0);
    }
}
