use yinhe_types::PitchShift;

/// 选框拖拽时拖动哪条边
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeSide {
    Left,
    Right,
}

/// 选框矩形状态：可视选框的单一真相来源
/// 替代原先分散在 egui 持久化中的 sel_rect_persist 等
#[derive(Clone, Default)]
pub struct SelRectState {
    /// 已提交的选框：(t_start, t_end, key_lo, key_hi)，shift+框选时追加
    pub rects: Vec<(f64, f64, u8, u8)>,
    /// 与 rects 平行的标记：是否为框选空白区自动生成的全键选框
    pub auto_vertical: Vec<bool>,
    drag_origins: Vec<(f64, f64, u8, u8)>,
    drag_delta: Option<(i64, PitchShift)>,
    resize_origins: Vec<(f64, f64, u8, u8)>,
    resize_side: Option<ResizeSide>,
    resize_dt: Option<i64>,
    /// 临时预览选框（Riff 拖动中的“原选区 + 重复范围”）。
    /// 只覆盖 `effective_rects()`，不写 `rects`；松手提交前 `rects` 仍是
    /// 原始选区，提交后才能把预览范围落成正式选区。
    preview_rects: Option<Vec<(f64, f64, u8, u8)>>,
    /// 上一次 `end_drag` / `end_resize` 之前的已提交选框。
    /// 组件在松手帧就把 `rects` 更新到目标位置，而 undo 快照需要拖动前的
    /// 位置；暂存一帧供 App 取走修正快照。
    before_last_commit: Option<Vec<(f64, f64, u8, u8)>>,
}

impl SelRectState {
    fn offset_rect(rect: (f64, f64, u8, u8), dt: i64, pitch: &PitchShift) -> (f64, f64, u8, u8) {
        let (t0, t1, kl, kh) = rect;
        let (new_kl, new_kh) = pitch.offset_key_range(kl, kh);
        (
            (t0 + dt as f64).max(0.0),
            (t1 + dt as f64).max(0.0),
            new_kl,
            new_kh,
        )
    }

    fn resize_rect(rect: (f64, f64, u8, u8), side: ResizeSide, dt: i64) -> (f64, f64, u8, u8) {
        let (t0, t1, kl, kh) = rect;
        match side {
            ResizeSide::Left => {
                let new_t0 = (t0 + dt as f64).max(0.0).min(t1 - 1.0);
                (new_t0, t1, kl, kh)
            }
            ResizeSide::Right => {
                let new_t1 = (t1 + dt as f64).max(t0 + 1.0);
                (t0, new_t1, kl, kh)
            }
        }
    }

    /// 已提交选框是否覆盖 `(tick, key)`：tick 半开区间 `[start, end)`。
    ///
    /// 只看 `rects`（不含拖拽预览）；PR/AM 的成员判定与力度笔划共用这一份，
    /// 避免各处手写 f64 区间比较导致边界不一致。
    pub fn contains(&self, tick: u32, key: u8) -> bool {
        let t = f64::from(tick);
        self.rects
            .iter()
            .any(|&(ts, te, kl, kh)| t >= ts && t < te && key >= kl && key <= kh)
    }

    /// 有效选框：预览 > 拖拽/缩放 origins+delta > 已提交 rects。
    pub fn effective_rects(&self) -> Vec<(f64, f64, u8, u8)> {
        if let Some(preview) = &self.preview_rects {
            preview.clone()
        } else if let Some((dt, pitch)) = &self.drag_delta {
            self.drag_origins
                .iter()
                .map(|&r| Self::offset_rect(r, *dt, pitch))
                .collect()
        } else if let (Some(side), Some(dt)) = (self.resize_side, self.resize_dt) {
            self.resize_origins
                .iter()
                .map(|&r| Self::resize_rect(r, side, dt))
                .collect()
        } else {
            self.rects.clone()
        }
    }

    pub fn is_resizing(&self) -> bool {
        self.resize_side.is_some()
    }

    pub fn is_empty(&self) -> bool {
        self.rects.is_empty() && self.preview_rects.is_none()
    }

    pub fn clear(&mut self) {
        self.rects.clear();
        self.auto_vertical.clear();
        self.preview_rects = None;
    }

    /// 批量对象移动后让已提交选框跟随同一个实际位移。
    pub fn offset_by(&mut self, dt: i64, dk: i32) {
        let pitch = PitchShift::Semitones(dk);
        for r in &mut self.rects {
            *r = Self::offset_rect(*r, dt, &pitch);
        }
        self.preview_rects = None;
    }

    pub fn push_rect(&mut self, rect: (f64, f64, u8, u8), auto_vertical: bool) {
        self.rects.push(rect);
        self.auto_vertical.push(auto_vertical);
        self.preview_rects = None;
    }

    /// 临时预览一组选框（不写 `rects`）。Riff 拖动中调用。
    pub fn set_preview_rects(&mut self, rects: Vec<(f64, f64, u8, u8)>) {
        self.preview_rects = Some(rects);
    }

    /// 结束预览，回到已提交 `rects`。
    pub fn clear_preview_rects(&mut self) {
        self.preview_rects = None;
    }

    pub fn has_preview_rects(&self) -> bool {
        self.preview_rects.is_some()
    }

    pub fn has_auto_vertical(&self) -> bool {
        self.auto_vertical.iter().any(|&b| b)
    }

    pub fn start_drag(&mut self) {
        self.preview_rects = None;
        self.drag_origins = self.rects.clone();
        self.drag_delta = None;
        self.before_last_commit = None;
    }

    pub fn update_drag(&mut self, dt: i64, dk: i32) {
        self.drag_delta = Some((dt, PitchShift::Semitones(dk)));
    }

    /// 按音高变换（半音或音阶行）更新拖动预览。
    pub fn update_drag_pitch(&mut self, dt: i64, pitch: &PitchShift) {
        self.drag_delta = Some((dt, pitch.clone()));
    }

    pub fn end_drag(&mut self) {
        if let Some((dt, pitch)) = self.drag_delta.take() {
            self.before_last_commit = Some(self.rects.clone());
            self.rects = self
                .drag_origins
                .iter()
                .map(|&r| Self::offset_rect(r, dt, &pitch))
                .collect();
        }
        self.drag_origins.clear();
        self.drag_delta = None;
        self.preview_rects = None;
    }

    /// 取走上一次拖动/缩放前的选框（undo 快照修正用，一次消费）。
    pub fn take_before_last_commit(&mut self) -> Option<Vec<(f64, f64, u8, u8)>> {
        self.before_last_commit.take()
    }

    pub fn cancel_drag(&mut self) {
        self.drag_origins.clear();
        self.drag_delta = None;
        self.preview_rects = None;
        self.before_last_commit = None;
    }

    pub fn start_resize(&mut self, side: ResizeSide) {
        self.preview_rects = None;
        self.resize_origins = self.rects.clone();
        self.resize_side = Some(side);
        self.resize_dt = None;
        self.before_last_commit = None;
    }

    pub fn update_resize(&mut self, dt: i64) {
        self.resize_dt = Some(dt);
    }

    pub fn end_resize(&mut self) {
        if let (Some(side), Some(dt)) = (self.resize_side, self.resize_dt) {
            self.before_last_commit = Some(self.rects.clone());
            self.rects = self
                .resize_origins
                .iter()
                .map(|&r| Self::resize_rect(r, side, dt))
                .collect();
        }
        self.resize_origins.clear();
        self.resize_side = None;
        self.resize_dt = None;
        self.preview_rects = None;
    }

    pub fn cancel_resize(&mut self) {
        self.resize_origins.clear();
        self.resize_side = None;
        self.resize_dt = None;
        self.preview_rects = None;
        self.before_last_commit = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_rects_override_committed_rects_and_clear() {
        let mut state = SelRectState::default();
        state.push_rect((100.0, 200.0, 60, 72), false);
        state.set_preview_rects(vec![(100.0, 320.0, 54, 72)]);
        assert!(state.has_preview_rects());
        assert_eq!(state.effective_rects(), vec![(100.0, 320.0, 54, 72)]);
        assert_eq!(state.rects, vec![(100.0, 200.0, 60, 72)]);

        state.clear_preview_rects();
        assert_eq!(state.effective_rects(), vec![(100.0, 200.0, 60, 72)]);
    }

    #[test]
    fn contains_uses_half_open_tick_range() {
        let mut state = SelRectState::default();
        state.push_rect((100.0, 200.0, 60, 72), false);
        assert!(state.contains(100, 60), "左端点包含");
        assert!(state.contains(199, 72), "右端点前一个 tick 包含");
        assert!(!state.contains(200, 60), "右端点本身不包含");
        assert!(!state.contains(100, 59), "key 下界外");
        assert!(!state.contains(100, 73), "key 上界外");
    }

    #[test]
    fn preview_rects_cleared_by_commit_and_start_drag() {
        let mut state = SelRectState::default();
        state.push_rect((100.0, 200.0, 60, 72), false);
        state.set_preview_rects(vec![(100.0, 320.0, 54, 72)]);
        state.push_rect((100.0, 320.0, 54, 72), false);
        assert!(!state.has_preview_rects());
        assert_eq!(state.rects.len(), 2);

        state.set_preview_rects(vec![(0.0, 1.0, 0, 1)]);
        state.start_drag();
        assert!(!state.has_preview_rects());
    }

    #[test]
    fn drag_exposes_pre_drag_rects_once() {
        let mut state = SelRectState::default();
        state.push_rect((100.0, 200.0, 60, 72), false);
        state.start_drag();
        state.update_drag(50, 3);
        state.end_drag();

        assert_eq!(state.rects, vec![(150.0, 250.0, 63, 75)]);
        assert_eq!(
            state.take_before_last_commit(),
            Some(vec![(100.0, 200.0, 60, 72)])
        );
        assert_eq!(state.take_before_last_commit(), None, "只消费一次");
    }

    #[test]
    fn resize_exposes_pre_resize_rects_once() {
        let mut state = SelRectState::default();
        state.push_rect((100.0, 200.0, 60, 72), false);
        state.start_resize(ResizeSide::Right);
        state.update_resize(40);
        state.end_resize();

        assert_eq!(state.rects, vec![(100.0, 240.0, 60, 72)]);
        assert_eq!(
            state.take_before_last_commit(),
            Some(vec![(100.0, 200.0, 60, 72)])
        );
    }

    #[test]
    fn cancelled_drag_discards_pending_before_rects() {
        let mut state = SelRectState::default();
        state.push_rect((100.0, 200.0, 60, 72), false);
        state.start_drag();
        state.update_drag(50, 3);
        state.cancel_drag();
        assert_eq!(state.take_before_last_commit(), None);
    }
}
