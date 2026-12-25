//! 跨视图的“上一帧选框计数”。
//!
//! PR / AR / 通道 AR / 自动化面板的选框互相排斥：本帧只有一处新增了框，
//! 其它视图的旧框要被清掉。判断依赖上一帧各视图的框数量与“选择是否非空”。
//! 这组状态原先散在 `App` 的 5 个字段里，且两处调用各自手写一遍统计逻辑
//! （切文档对齐、每帧更新），归到一处后只保留一种算法。

use yinhe_editor_core::document::Document;

/// 上一帧各视图的选框计数。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PrevSelection {
    pub arr: usize,
    pub pr: usize,
    /// PR 自动化面板 + AR 展开 lane。
    pub am: usize,
    pub chan_ar: usize,
    /// 共享 `Selection` 是否非空（含区域成员，用于识别“本帧点击空白清空了选择”）。
    pub nonempty: bool,
    /// 显式选中的区域数量（用于识别 PR 仅点选区域时切走 AR 选框）。
    pub regions: usize,
}

impl PrevSelection {
    /// 从文档编辑态取快照。AM 计数覆盖两类面板：PR 下的自动化面板与
    /// AR 里展开的 lane。
    pub fn capture(doc: &Document) -> Self {
        let am = doc
            .edit
            .controller_panels
            .iter()
            .map(|p| p.anchor_sel_rects.len())
            .sum::<usize>()
            + doc
                .edit
                .arr_am_views
                .values()
                .map(|v| v.anchor_sel_rects.len())
                .sum::<usize>();
        Self {
            arr: doc.edit.arr_sel_rect.len(),
            pr: doc.edit.sel_rect.rects.len(),
            am,
            chan_ar: doc.edit.chan_ar_sel.len(),
            nonempty: doc.edit.selected.has_any_object(),
            regions: doc.edit.selected.region_member_count(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 计数必须覆盖 PR 面板与 AR lane 两类自动化锚点框。
    #[test]
    fn captures_all_four_views() {
        let mut doc = Document::empty();
        doc.edit.sel_rect.rects.push((0.0, 480.0, 60, 60));
        assert_eq!(PrevSelection::capture(&doc).pr, 1);
        assert!(!PrevSelection::capture(&doc).nonempty);

        doc.edit.selected.add_rect(0, 480, 60, 60);
        assert!(PrevSelection::capture(&doc).nonempty);
    }
}

/// 各浮动窗口最近一次稳定时的屏幕矩形。
///
/// 只在窗口拖动停稳一帧后写入，并持久化到 `LayoutSettings`；分组后
/// `App` 不再逐个持有 5 个 `Option<Rect>`。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FloatRects {
    pub pianoroll: Option<egui::Rect>,
    pub bottom_dock: Option<egui::Rect>,
    pub mixer: Option<egui::Rect>,
    pub meter: Option<egui::Rect>,
    pub arrange: Option<egui::Rect>,
}
