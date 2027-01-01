use crate::{AutomationEvent, AutomationLane, AutomationTarget, NoteBitset, TimelineViewBase};

/// Default panel height in pixels.
pub const DEFAULT_PANEL_HEIGHT: f32 = 80.0;
/// Minimum panel height when dragging.
pub const MIN_PANEL_HEIGHT: f32 = 40.0;
/// Maximum panel height when dragging.
pub const MAX_PANEL_HEIGHT: f32 = 200.0;

/// 力度值范围：MIDI velocity 1..=127 全部可显示、可编辑（含静音力度 1）。
pub const VELOCITY_MIN: f32 = 1.0;
pub const VELOCITY_MAX: f32 = 127.0;
/// 1..=127 的步数跨度（126 个区间）。
pub const VELOCITY_SPAN: f32 = VELOCITY_MAX - VELOCITY_MIN;
/// 力度 marker 基础半径（逻辑像素，桌面 3pt / 移动端 6pt）。
pub const VELOCITY_MARKER_RADIUS_DESKTOP: f32 = 3.0;
pub const VELOCITY_MARKER_RADIUS_MOBILE: f32 = 6.0;
/// 选中 marker 的视觉放大倍数（3pt → 3.75pt）。
pub const VELOCITY_MARKER_SELECTED_SCALE: f32 = 1.25;

/// 力度 marker 视觉半径：选中略大，供 shader、预览与命中共用。
#[inline]
pub fn velocity_marker_radius(base_radius: f32, selected: bool) -> f32 {
    base_radius
        * if selected {
            VELOCITY_MARKER_SELECTED_SCALE
        } else {
            1.0
        }
}

/// 力度坐标的上下留白：按最大圆点半径留出空间，保证 velocity 1/127 完整可见。
/// 移动端 Flutter 绘制与命中共用此留白（无额外 Ghost 外环）。
#[inline]
pub fn velocity_marker_pad(base_radius: f32) -> f32 {
    velocity_marker_radius(base_radius, true)
}

/// 选中态力度 Ghost 的额外 margin：顶点 quad 为圆点向外预留的空间，
/// 同时覆盖「外环半径 r+1，描边 1.5px」的抗锯齿支撑（r+2.25）。
/// 与 `shader.wgsl` 的 `VELOCITY_GHOST_MARGIN` 保持一致。
pub const VELOCITY_GHOST_MARGIN: f32 = 2.5;

/// 桌面力度轴上下留白：除了最大圆点半径，还要容纳选中 Ghost 外环，
/// 避免 velocity=1/127 时外环被面板边界裁切。移动端不使用该函数。
#[inline]
pub fn velocity_axis_pad(base_radius: f32) -> f32 {
    velocity_marker_radius(base_radius, true) + VELOCITY_GHOST_MARGIN
}

/// 持久化的锚点选框（音乐坐标）。
///
/// 框选完成后存储在 `AutomationPanelView::anchor_sel_rect` 中，用于：
/// 1. 持续显示选框（视觉反馈，类似 PR/AR 的 sel_rect）
/// 2. 点击选框内时触发拖拽（而非新框选）
/// 3. 选中状态由锚点是否在此范围内决定
///
/// 存储音乐坐标而非屏幕坐标，这样滚动/缩放后选框位置仍然正确。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AnchorSelRect {
    /// 选框的 tick 范围（默认半开 `[start, end)`，与音符选框一致）
    pub tick_start: f64,
    pub tick_end: f64,
    /// 选框的 value 范围。
    /// `None` = 垂直全选（y 范围用整个面板高度，SelectVertical 工具）
    pub value_range: Option<(f32, f32)>,
    /// 是否包含 tick 右端点。
    ///
    /// 拖拽框选的语义与音符一致（半开，右端点不选）；单击锚点产生的零宽
    /// 选框必须包含该 tick，否则一个锚点都选不中。零宽选框即使未标记也按
    /// 含右端处理，兼容旧内存快照。
    pub include_tick_end: bool,
}

impl AnchorSelRect {
    /// 判断锚点 (tick, value) 是否在选框范围内。
    pub fn contains(&self, tick: u32, value: f32) -> bool {
        let ts = self.tick_start.min(self.tick_end);
        let te = self.tick_start.max(self.tick_end);
        let t = f64::from(tick);
        let tick_in = if self.include_tick_end || te <= ts {
            t >= ts && t <= te
        } else {
            t >= ts && t < te
        };
        let value_in = match self.value_range {
            None => true,
            Some((vmin, vmax)) => value >= vmin && value <= vmax,
        };
        tick_in && value_in
    }
}

/// View state for a single automation panel in the controller area below the pianoroll.
#[derive(Clone, Debug)]
pub struct AutomationPanelView {
    /// Shared horizontal timeline state (scroll_x, pixels_per_tick, left_panel_width).
    /// These fields are synced from the pianoroll view each frame.
    pub base: TimelineViewBase,
    /// Current panel height in pixels.
    pub panel_height: f32,
    /// The automation target currently displayed in this panel.
    /// When `show_velocity` is true, this field is ignored for data rendering.
    /// `AutomationTarget::Tempo` 时显示 conductor.tempo lane。
    pub selected_target: AutomationTarget,
    /// When true, render velocity bars from note data instead of automation lanes.
    pub show_velocity: bool,
    /// Whether the panel content needs to be rebuilt.
    pub dirty: bool,
    /// 垂直缩放系数。1.0 = 满量程（0~max_val）映射到面板高度。
    /// > 1.0 = 放大（只显示部分值范围），< 1.0 = 缩小（显示更宽范围）。
    pub value_zoom: f32,
    /// 垂直滚动偏移（值空间单位，如 CC 的 0~127）。
    /// 面板顶部对应的值 = `value_scroll`。
    pub value_scroll: f32,
    /// 面板内容在宿主纹理中的 y 偏移（像素）。
    /// PR 的独立面板为 0；AR 的自动化 lane 画在共享走带纹理里，
    /// 用此字段把曲线平移到所属子行的顶部。
    pub y_offset: f32,
    /// 持久化的锚点选框列表（音乐坐标）。支持多选框：shift+框选时累加。
    /// 选中状态由锚点是否在任一选框范围内决定（类似 PR/AR 的 sel_rect）。
    /// 框选完成后追加，点击选框外或清空选区时清空全部。
    pub anchor_sel_rects: Vec<AnchorSelRect>,
    /// 锚点成员集（按 `AutomationEvent.id`）。框选/点选提交时物化。
    /// `Some` = 成员态：命中以位图为准，`anchor_sel_rects` 退化为扫描范围/
    /// 选框显示，拖动/复制到落点不会吸收其他锚点；`None` = 矩形态。
    pub anchor_members: Option<NoteBitset>,
    /// 已物化的 `anchor_sel_rects` 前缀长度（语义同 `Selection::materialized_rects`）。
    pub materialized_anchor_rects: usize,
}

/// 锚点选中状态的渲染判定。
///
/// 桌面端按真实事件身份判定：
/// - `Members`：显式成员位图（复制/粘贴、Cmd 点选等），O(1) 查 id；
/// - `Rects`：几何选框（框选完成时的矩形态），按选框坐标判断；
/// - `Ticks`：仅移动端旧接口按 tick 高亮（桌面渲染不再使用）。
#[derive(Clone, Copy, Debug, Default)]
pub enum AnchorSelection<'a> {
    #[default]
    None,
    Members(&'a NoteBitset),
    Rects(&'a [AnchorSelRect]),
    Ticks(&'a [u32]),
}

impl AnchorSelection<'_> {
    pub fn is_selected(&self, ev: &AutomationEvent) -> bool {
        match self {
            AnchorSelection::None => false,
            AnchorSelection::Members(bits) => ev.id != 0 && bits.contains(ev.id),
            AnchorSelection::Rects(rects) => rects.iter().any(|r| r.contains(ev.tick, ev.value)),
            AnchorSelection::Ticks(ticks) => ticks.binary_search(&ev.tick).is_ok(),
        }
    }

    /// 渲染层缓存键：选中状态变化（成员位图版本或选框几何）必须使缓存失效。
    pub fn state_hash(&self) -> u64 {
        match self {
            AnchorSelection::None => 0,
            AnchorSelection::Members(bits) => bits.state_hash(),
            AnchorSelection::Rects(rects) => rects.iter().fold(1u64, |acc, r| {
                let mut h = acc.wrapping_mul(0x9e3779b97f4a7c15);
                for v in [
                    r.tick_start as f32,
                    r.tick_end as f32,
                    r.value_range.map(|(a, _)| a).unwrap_or(f32::NAN),
                    r.value_range.map(|(_, b)| b).unwrap_or(f32::NAN),
                ] {
                    h = h
                        .wrapping_mul(0x9e3779b97f4a7c15)
                        .wrapping_add(u64::from(v.to_bits()));
                }
                h.wrapping_add(u64::from(r.include_tick_end))
            }),
            AnchorSelection::Ticks(ticks) => ticks.iter().fold(17u64, |acc, &t| {
                acc.wrapping_mul(0x9e3779b97f4a7c15)
                    .wrapping_add(u64::from(t))
            }),
        }
    }
}

impl AutomationPanelView {
    /// 当前锚点选中状态（供渲染层按身份/选框统一判定）。
    pub fn anchor_selection(&self) -> AnchorSelection<'_> {
        if let Some(bits) = &self.anchor_members {
            if !bits.is_empty() {
                return AnchorSelection::Members(bits);
            }
            return AnchorSelection::None;
        }
        if !self.anchor_sel_rects.is_empty() {
            return AnchorSelection::Rects(&self.anchor_sel_rects);
        }
        AnchorSelection::None
    }
}

impl Default for AutomationPanelView {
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
            panel_height: DEFAULT_PANEL_HEIGHT,
            selected_target: AutomationTarget::CC { controller: 7 },
            show_velocity: true,
            dirty: true,
            value_zoom: 1.0,
            value_scroll: 0.0,
            y_offset: 0.0,
            anchor_sel_rects: Vec::new(),
            anchor_members: None,
            materialized_anchor_rects: 0,
        }
    }
}

impl AutomationPanelView {
    /// Sync horizontal scroll state from the pianoroll view.
    pub fn sync_from_pianoroll(
        &mut self,
        scroll_x: f64,
        pixels_per_tick: f64,
        left_panel_width: f32,
    ) {
        if self.base.scroll_x != scroll_x
            || self.base.pixels_per_tick != pixels_per_tick
            || self.base.left_panel_width != left_panel_width
        {
            self.base.scroll_x = scroll_x;
            self.base.pixels_per_tick = pixels_per_tick;
            self.base.left_panel_width = left_panel_width;
            self.dirty = true;
        }
    }

    /// Convenience: keyboard / left-panel width.
    #[inline]
    pub fn left_panel_width(&self) -> f32 {
        self.base.left_panel_width
    }

    /// Hash of all fields that affect GPU rendering output.
    /// Used as cache key for GPU layers (Layer 0 grid only depends on geometry).
    pub fn render_hash(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.base.pixels_per_tick.to_bits().hash(&mut h);
        self.base.scroll_x.to_bits().hash(&mut h);
        for v in [
            self.base.left_panel_width,
            self.panel_height,
            self.value_zoom,
            self.value_scroll,
            self.y_offset,
        ] {
            v.to_bits().hash(&mut h);
        }
        h.finish()
    }

    /// 将自动化值转换为宿主纹理 Y 坐标（像素，含 y_offset）。
    /// `max_val` = 当前 target 的最大值（如 CC 的 127）。
    #[inline]
    pub fn value_to_y(&self, value: f32, max_val: f32) -> f32 {
        let visible_range = max_val / self.value_zoom;
        if visible_range <= 0.0 {
            return self.y_offset;
        }
        let h = self.panel_height;
        self.y_offset + h - ((value - self.value_scroll) / visible_range) * h
    }

    /// 将宿主纹理 Y 坐标（像素，含 y_offset）转换回自动化值。
    /// `max_val` = 当前 target 的最大值。
    #[inline]
    pub fn y_to_value(&self, y: f32, max_val: f32) -> f32 {
        let visible_range = max_val / self.value_zoom;
        if visible_range <= 0.0 {
            return 0.0;
        }
        let h = self.panel_height;
        self.value_scroll + (1.0 - (y - self.y_offset) / h) * visible_range
    }

    /// 根据 max_val 限制 value_scroll 的范围，防止滚出有效区间。
    pub fn clamp_value_scroll(&mut self, max_val: f32) {
        let visible_range = max_val / self.value_zoom;
        let max_scroll = (max_val - visible_range).max(0.0);
        self.value_scroll = self.value_scroll.clamp(0.0, max_scroll);
    }

    /// 力度值（1..=127）→ 面板局部 Y（含 `y_offset`）。
    ///
    /// 与 `shader.wgsl` 的力度 marker 顶点映射保持同一公式：上下各留出
    /// 最大 marker 半径，内部走 `value_zoom`/`value_scroll` 的力度轴。
    #[inline]
    pub fn velocity_to_y(&self, base_radius: f32, velocity: f32) -> f32 {
        let pad = velocity_axis_pad(base_radius);
        let usable = (self.panel_height - pad * 2.0).max(0.0);
        let t = (velocity - VELOCITY_MIN - self.value_scroll) * self.value_zoom / VELOCITY_SPAN;
        self.y_offset + pad + (1.0 - t) * usable
    }

    /// 面板局部 Y → 力度值（1..=127，未 clamp 由调用方决定）。
    #[inline]
    pub fn velocity_from_y(&self, base_radius: f32, y: f32) -> f32 {
        let pad = velocity_axis_pad(base_radius);
        let usable = (self.panel_height - pad * 2.0).max(0.0);
        if usable <= 0.0 {
            return VELOCITY_MIN;
        }
        let t = 1.0 - (y - self.y_offset - pad) / usable;
        VELOCITY_MIN + self.value_scroll + t * VELOCITY_SPAN / self.value_zoom
    }

    /// 锚点成员数量（矩形态返回 `None`）。
    pub fn anchor_member_count(&self) -> Option<u64> {
        self.anchor_members.as_ref().map(NoteBitset::count)
    }

    /// 把尚未物化的选框（`anchor_sel_rects[materialized_anchor_rects..]`）
    /// 采样为该 lane 的锚点成员（AM 框选/点选提交时调用）。
    /// id=0（未分配）的锚点跳过；属性筛选不在此应用（保持动态谓词）。
    pub fn materialize_anchor_pending(&mut self, lane: &AutomationLane) {
        if self.materialized_anchor_rects >= self.anchor_sel_rects.len() {
            return;
        }
        let pending: Vec<AnchorSelRect> =
            self.anchor_sel_rects[self.materialized_anchor_rects..].to_vec();
        let bits = self.anchor_members.get_or_insert_with(NoteBitset::default);
        for rect in pending {
            // 先按 tick 范围二分缩小扫描窗口；选框默认半开 [start, end)，
            // 右端 +1 让扫描窗口成为超集，最终由 `rect.contains` 精确判定。
            let ts = rect.tick_start.min(rect.tick_end).max(0.0);
            let te = rect.tick_start.max(rect.tick_end).max(0.0);
            let lo = ts as u32;
            let hi = (te.ceil() as u64 + 1).min(u32::MAX as u64) as u32;
            for evt in lane.events_in_range(lo, hi) {
                if evt.id != 0 && rect.contains(evt.tick, evt.value) {
                    bits.insert(evt.id);
                }
            }
        }
        self.materialized_anchor_rects = self.anchor_sel_rects.len();
    }

    /// 锚点是否被选中：成员态查位图，矩形态查选框几何。
    pub fn accepts_anchor(&self, ev: &AutomationEvent) -> bool {
        match &self.anchor_members {
            Some(bits) => bits.contains(ev.id),
            None => self
                .anchor_sel_rects
                .iter()
                .any(|r| r.contains(ev.tick, ev.value)),
        }
    }

    /// 用给定 id 重建锚点成员集（复制/粘贴后让选择跟随副本）。
    pub fn set_anchor_members(&mut self, ids: impl IntoIterator<Item = u32>) {
        let mut bits = NoteBitset::default();
        for id in ids {
            if id != 0 {
                bits.insert(id);
            }
        }
        self.anchor_members = Some(bits);
        self.materialized_anchor_rects = self.anchor_sel_rects.len();
    }

    /// 清空锚点选择（选框 + 成员）。
    pub fn clear_anchor_selection(&mut self) {
        self.anchor_sel_rects.clear();
        self.anchor_members = None;
        self.materialized_anchor_rects = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_values() {
        let view = AutomationPanelView::default();
        assert_eq!(view.panel_height, DEFAULT_PANEL_HEIGHT);
        assert!(view.show_velocity);
        assert!(view.dirty);
        assert_eq!(view.base.pixels_per_tick, 0.15);
        assert_eq!(view.base.scroll_x, 0.0);
        assert_eq!(view.base.left_panel_width, 60.0);
    }

    #[test]
    fn test_sync_from_pianoroll_updates_values() {
        let mut view = AutomationPanelView {
            dirty: false,
            ..Default::default()
        };

        view.sync_from_pianoroll(100.0, 0.5, 80.0);

        assert_eq!(view.base.scroll_x, 100.0);
        assert_eq!(view.base.pixels_per_tick, 0.5);
        assert_eq!(view.base.left_panel_width, 80.0);
        assert!(view.dirty);
    }

    #[test]
    fn test_sync_from_pianoroll_no_change_skips_dirty() {
        let mut view = AutomationPanelView {
            dirty: false,
            ..Default::default()
        };

        view.sync_from_pianoroll(0.0, 0.15, 60.0);

        assert!(
            !view.dirty,
            "dirty should remain false when values unchanged"
        );
    }

    #[test]
    fn test_sync_from_pianoroll_partial_update_triggers_dirty() {
        let mut view = AutomationPanelView {
            dirty: false,
            ..Default::default()
        };

        // Only change scroll_x
        view.sync_from_pianoroll(50.0, 0.15, 60.0);

        assert!(view.dirty);
        assert_eq!(view.base.scroll_x, 50.0);
        assert_eq!(view.base.pixels_per_tick, 0.15);
        assert_eq!(view.base.left_panel_width, 60.0);
    }

    #[test]
    fn test_left_panel_width_returns_base_value() {
        let view = AutomationPanelView::default();
        assert_eq!(view.left_panel_width(), view.base.left_panel_width);
    }

    #[test]
    fn test_panel_height_constants() {
        assert_eq!(DEFAULT_PANEL_HEIGHT, 80.0);
        assert_eq!(MIN_PANEL_HEIGHT, 40.0);
        assert_eq!(MAX_PANEL_HEIGHT, 200.0);
    }
}

#[cfg(test)]
mod anchor_rect_tests {
    use super::AnchorSelRect;

    fn rect(start: f64, end: f64) -> AnchorSelRect {
        AnchorSelRect {
            tick_start: start,
            tick_end: end,
            value_range: None,
            include_tick_end: false,
        }
    }

    /// 拖拽框选与音符一致：右端点不选。
    #[test]
    fn marquee_is_half_open() {
        let r = rect(100.0, 200.0);
        assert!(r.contains(100, 0.0));
        assert!(r.contains(199, 0.0));
        assert!(!r.contains(200, 0.0), "右端点属于下一段");
    }

    /// 单击锚点的零宽选框仍要选中该 tick，显式标记与零宽兜底两条路径。
    #[test]
    fn point_rect_includes_its_tick() {
        let mut r = rect(150.0, 150.0);
        assert!(r.contains(150, 0.0), "零宽选框按含右端处理");
        r.tick_end = 200.0;
        assert!(!r.contains(200, 0.0));
        r.include_tick_end = true;
        assert!(r.contains(200, 0.0), "显式含右端");
    }

    #[test]
    fn anchor_selection_uses_members_before_rects_and_identity() {
        use crate::automation::AutomationTarget;
        use crate::automation_panel_view::AutomationPanelView;
        use crate::{AnchorSelection, AutomationEvent, SegmentShape};

        let ev1 = AutomationEvent {
            id: 1,
            tick: 480,
            value: 0.5,
            shape: SegmentShape::Step,
        };
        let ev2 = AutomationEvent {
            id: 2,
            tick: 480,
            value: 0.5,
            shape: SegmentShape::Step,
        };
        let mut bits = crate::NoteBitset::default();
        bits.insert(2);
        let view = AutomationPanelView {
            anchor_sel_rects: vec![rect(0.0, 1000.0)],
            anchor_members: Some(bits),
            ..Default::default()
        };
        let sel = view.anchor_selection();
        assert!(matches!(sel, AnchorSelection::Members(_)));
        assert!(!sel.is_selected(&ev1), "同 tick 的其他锚点不能被误选");
        assert!(sel.is_selected(&ev2));
        assert!(view.accepts_anchor(&ev2));
        let _ = AutomationTarget::Tempo;
    }

    #[test]
    fn anchor_selection_rect_fallback_and_hash_changes() {
        use crate::AnchorSelection;
        use crate::NoteBitset;
        use crate::automation_panel_view::AutomationPanelView;

        let rects = vec![rect(100.0, 200.0)];
        let view = AutomationPanelView {
            anchor_sel_rects: rects.clone(),
            ..Default::default()
        };
        assert!(matches!(view.anchor_selection(), AnchorSelection::Rects(_)));
        let mut bits = NoteBitset::default();
        bits.insert(7);
        let before = AnchorSelection::Members(&bits).state_hash();
        bits.insert(8);
        let after = AnchorSelection::Members(&bits).state_hash();
        assert_ne!(before, after);
        assert_eq!(
            AnchorSelection::Rects(&rects).state_hash(),
            AnchorSelection::Rects(&rects).state_hash()
        );
    }
    #[test]
    fn velocity_axis_round_trips_full_range_with_pad() {
        use super::{AutomationPanelView, VELOCITY_MARKER_RADIUS_DESKTOP, velocity_axis_pad};
        let panel = AutomationPanelView {
            panel_height: 80.0,
            value_zoom: 1.0,
            value_scroll: 0.0,
            ..Default::default()
        };
        let pad = velocity_axis_pad(VELOCITY_MARKER_RADIUS_DESKTOP);
        for velocity in 1u8..=127 {
            let y = panel.velocity_to_y(VELOCITY_MARKER_RADIUS_DESKTOP, f32::from(velocity));
            assert!(y >= pad - 0.01 && y <= 80.0 - pad + 0.01);
            let back = panel.velocity_from_y(VELOCITY_MARKER_RADIUS_DESKTOP, y);
            assert!((back - f32::from(velocity)).abs() < 0.01);
        }
        let top = panel.velocity_to_y(VELOCITY_MARKER_RADIUS_DESKTOP, 127.0);
        let bottom = panel.velocity_to_y(VELOCITY_MARKER_RADIUS_DESKTOP, 1.0);
        assert!((top - pad).abs() < 0.01);
        assert!((bottom - (80.0 - pad)).abs() < 0.01);
    }
}
