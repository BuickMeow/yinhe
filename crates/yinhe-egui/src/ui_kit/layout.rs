//! 语义化布局容器：每个容器显式拥有自己的 gap / padding，不继承外层列间距。

use eframe::egui::{self, Align, Layout, Margin, Rect, Sense, Ui, UiBuilder};

/// 盒模型内边距，单位是 CSS 逻辑像素（调用方负责乘以 Tokens 的缩放）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Padding {
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
}

impl Padding {
    pub(crate) fn all(value: f32) -> Self {
        Self {
            left: value,
            right: value,
            top: value,
            bottom: value,
        }
    }

    pub(crate) fn symmetric(x: f32, y: f32) -> Self {
        Self {
            left: x,
            right: x,
            top: y,
            bottom: y,
        }
    }

    fn margin(self) -> Margin {
        Margin {
            left: self.left.round() as i8,
            right: self.right.round() as i8,
            top: self.top.round() as i8,
            bottom: self.bottom.round() as i8,
        }
    }

    fn scaled(self, factor: f32) -> Self {
        Self {
            left: self.left * factor,
            right: self.right * factor,
            top: self.top * factor,
            bottom: self.bottom * factor,
        }
    }
}

/// 纵向容器。
#[derive(Clone, Copy, Debug)]
pub(crate) struct Column {
    gap: f32,
    padding: Padding,
    align_center: bool,
    width: Option<f32>,
}

impl Column {
    pub(crate) fn new() -> Self {
        Self {
            gap: 0.0,
            padding: Padding::default(),
            align_center: false,
            width: None,
        }
    }

    pub(crate) fn gap(mut self, gap: f32) -> Self {
        self.gap = gap;
        self
    }

    pub(crate) fn padding(mut self, padding: f32) -> Self {
        self.padding = Padding::all(padding);
        self
    }

    pub(crate) fn padding_xy(mut self, x: f32, y: f32) -> Self {
        self.padding = Padding::symmetric(x, y);
        self
    }

    pub(crate) fn align_center(mut self) -> Self {
        self.align_center = true;
        self
    }

    pub(crate) fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    pub(crate) fn show<R>(
        self,
        ui: &mut Ui,
        factor: f32,
        add: impl FnOnce(&mut Ui) -> R,
    ) -> egui::InnerResponse<R> {
        let frame = egui::Frame::new().inner_margin(self.padding.scaled(factor).margin());
        frame.show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(0.0, self.gap * factor);
            let width = self
                .width
                .map(|w| w * factor)
                .unwrap_or_else(|| ui.available_width().max(1.0));
            ui.set_width(width);
            let layout = Layout::top_down(if self.align_center {
                Align::Center
            } else {
                Align::Min
            });
            ui.with_layout(layout, add).inner
        })
    }
}

/// 横向容器；给定 height 时按 CSS `box-sizing: border-box` 占用固定高度。
#[derive(Clone, Copy, Debug)]
pub(crate) struct Row {
    height: Option<f32>,
    gap: f32,
    padding: Padding,
    align_center: bool,
    width: Option<f32>,
}

impl Row {
    pub(crate) fn new() -> Self {
        Self {
            height: None,
            gap: 0.0,
            padding: Padding::default(),
            align_center: false,
            width: None,
        }
    }

    pub(crate) fn height(mut self, height: f32) -> Self {
        self.height = Some(height);
        self
    }

    pub(crate) fn gap(mut self, gap: f32) -> Self {
        self.gap = gap;
        self
    }

    pub(crate) fn padding(mut self, padding: f32) -> Self {
        self.padding = Padding::all(padding);
        self
    }

    pub(crate) fn padding_xy(mut self, x: f32, y: f32) -> Self {
        self.padding = Padding::symmetric(x, y);
        self
    }

    pub(crate) fn align_center(mut self) -> Self {
        self.align_center = true;
        self
    }

    pub(crate) fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    pub(crate) fn show<R>(
        self,
        ui: &mut Ui,
        factor: f32,
        add: impl FnOnce(&mut Ui) -> R,
    ) -> egui::InnerResponse<R> {
        let frame = egui::Frame::new().inner_margin(self.padding.scaled(factor).margin());
        frame.show(ui, |ui| {
            let width = self
                .width
                .map(|w| w * factor)
                .unwrap_or_else(|| ui.available_width().max(1.0));
            ui.spacing_mut().item_spacing = egui::vec2(self.gap * factor, 0.0);
            let inner_height = self
                .height
                .map(|h| ((h - self.padding.top - self.padding.bottom) * factor).max(0.0));
            let layout = Layout::left_to_right(if self.align_center {
                Align::Center
            } else {
                Align::Min
            });
            match inner_height {
                Some(height) => {
                    ui.allocate_ui_with_layout(egui::vec2(width, height), layout, add)
                        .inner
                }
                None => {
                    ui.allocate_ui_with_layout(egui::vec2(width, 0.0), layout, |ui| {
                        ui.with_layout(layout, add).inner
                    })
                    .inner
                }
            }
        })
    }
}

/// 网格列轨道。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Track {
    Fixed(f32),
    Fraction(f32),
}

/// CSS Grid 风格容器：列宽由 Fixed / Fraction 计算。
#[derive(Clone, Debug)]
pub(crate) struct Grid {
    tracks: Vec<Track>,
    column_gap: f32,
    row_gap: f32,
    padding: Padding,
}

impl Grid {
    pub(crate) fn new() -> Self {
        Self {
            tracks: Vec::new(),
            column_gap: 0.0,
            row_gap: 0.0,
            padding: Padding::default(),
        }
    }

    pub(crate) fn columns<const N: usize>(mut self, tracks: [Track; N]) -> Self {
        self.tracks = tracks.to_vec();
        self
    }

    pub(crate) fn column_gap(mut self, gap: f32) -> Self {
        self.column_gap = gap;
        self
    }

    pub(crate) fn row_gap(mut self, gap: f32) -> Self {
        self.row_gap = gap;
        self
    }

    pub(crate) fn padding(mut self, padding: f32) -> Self {
        self.padding = Padding::all(padding);
        self
    }

    pub(crate) fn show<R>(
        self,
        ui: &mut Ui,
        factor: f32,
        add: impl FnOnce(&mut GridScope<'_>) -> R,
    ) -> R {
        let width = ui.available_width().max(1.0);
        let start = ui.next_widget_position();
        let padding = self.padding.scaled(factor);
        let column_gap = self.column_gap * factor;
        let row_gap = self.row_gap * factor;
        let slot_tracks: Vec<SlotTrack> = self
            .tracks
            .iter()
            .map(|t| match t {
                Track::Fixed(v) => SlotTrack::Fixed(*v * factor),
                Track::Fraction(v) => SlotTrack::Fraction(*v),
            })
            .collect();
        let widths = resolve_widths(
            (width - padding.left - padding.right).max(0.0),
            &slot_tracks,
            column_gap,
            &[],
        );
        let mut scope = GridScope {
            ui,
            widths,
            x_origin: start.x + padding.left,
            y_origin: start.y + padding.top,
            y_cursor: start.y + padding.top,
            column_gap,
            row_gap,
            has_row: false,
            total_width: width,
            max_bottom: start.y + padding.top,
            padding_bottom: padding.bottom,
        };
        let result = add(&mut scope);
        let total_height = (scope.max_bottom - start.y) + padding.bottom;
        let rect = Rect::from_min_size(start, egui::vec2(width, total_height.max(1.0)));
        // 绘制用的是绝对定位子 UI；最后在父布局里占住同样高度。
        ui.allocate_rect(rect, Sense::hover());
        result
    }
}

pub(crate) struct GridScope<'a> {
    ui: &'a mut Ui,
    widths: Vec<f32>,
    x_origin: f32,
    y_origin: f32,
    y_cursor: f32,
    column_gap: f32,
    row_gap: f32,
    has_row: bool,
    total_width: f32,
    max_bottom: f32,
    padding_bottom: f32,
}

impl GridScope<'_> {
    pub(crate) fn row(&mut self, height: f32, add: impl FnOnce(&mut GridCells<'_>)) -> &mut Self {
        if self.has_row {
            self.y_cursor += self.row_gap;
        }
        let row_y = self.y_cursor;
        let mut cells = GridCells {
            ui: self.ui,
            widths: &self.widths,
            x_origin: self.x_origin,
            row_y,
            row_height: height,
            column_gap: self.column_gap,
        };
        add(&mut cells);
        self.y_cursor = row_y + height;
        self.max_bottom = self.max_bottom.max(self.y_cursor);
        self.has_row = true;
        self
    }

    pub(crate) fn total_width(&self) -> f32 {
        self.total_width
    }

    pub(crate) fn y_origin(&self) -> f32 {
        self.y_origin
    }
}

pub(crate) struct GridCells<'a> {
    ui: &'a mut Ui,
    widths: &'a [f32],
    x_origin: f32,
    row_y: f32,
    row_height: f32,
    column_gap: f32,
}

impl GridCells<'_> {
    pub(crate) fn cell(&mut self, index: usize, add: impl FnOnce(&mut Ui)) {
        let Some(&width) = self.widths.get(index) else {
            return;
        };
        let x = self.x_origin
            + self.widths[..index].iter().sum::<f32>()
            + self.column_gap * index as f32;
        let rect = Rect::from_min_size(
            egui::pos2(x, self.row_y),
            egui::vec2(width, self.row_height),
        );
        self.ui.scope_builder(
            UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::top_down(Align::Min)),
            add,
        );
    }
}

impl Default for Grid {
    fn default() -> Self {
        Self::new()
    }
}

/// 槽位列轨道：决定一行内某列的宽度来源。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SlotTrack {
    /// 固定宽度（已缩放的像素值）。
    Fixed(f32),
    /// 内容宽度，由调用方在排布前测好并通过 `measures` 传入。
    Content,
    /// 剩余空间按权重分配。
    Fraction(f32),
}

/// 纯函数：给定可用总宽、列轨道、列间距和内容列测量值，算出每列宽度。
///
/// 规则：
/// - 固定列永不收缩；
/// - 内容列超宽时按比例收缩到剩余空间，保证固定列与末尾列不越界；
/// - 弹性列分配剩余空间，权重 <= 0 视为 0 宽。
pub(crate) fn resolve_widths(
    usable: f32,
    tracks: &[SlotTrack],
    gap: f32,
    measures: &[f32],
) -> Vec<f32> {
    let n = tracks.len();
    if n == 0 {
        return Vec::new();
    }
    let gaps = gap * (n.saturating_sub(1)) as f32;
    let available = (usable - gaps).max(0.0);
    let fixed_sum: f32 = tracks
        .iter()
        .filter_map(|t| match t {
            SlotTrack::Fixed(w) => Some(w.max(0.0)),
            _ => None,
        })
        .sum();
    let remaining = (available - fixed_sum).max(0.0);
    let content_raw: Vec<Option<f32>> = tracks
        .iter()
        .enumerate()
        .map(|(i, t)| match t {
            SlotTrack::Content => Some(measures.get(i).copied().unwrap_or(0.0).max(0.0)),
            _ => None,
        })
        .collect();
    let content_total: f32 = content_raw.iter().flatten().sum();
    let content_scale = if content_total > remaining && content_total > 0.0 {
        remaining / content_total
    } else {
        1.0
    };
    let content_used: f32 = content_raw
        .iter()
        .flatten()
        .map(|w| w * content_scale)
        .sum();
    let free = (remaining - content_used).max(0.0);
    let frac_sum: f32 = tracks
        .iter()
        .filter_map(|t| match t {
            SlotTrack::Fraction(w) if *w > 0.0 => Some(*w),
            _ => None,
        })
        .sum();
    tracks
        .iter()
        .enumerate()
        .map(|(i, t)| match t {
            SlotTrack::Fixed(w) => w.max(0.0),
            SlotTrack::Content => content_raw[i].unwrap_or(0.0) * content_scale,
            SlotTrack::Fraction(w) => {
                if frac_sum > 0.0 && *w > 0.0 {
                    free * (*w / frac_sum)
                } else {
                    0.0
                }
            }
        })
        .collect()
}

/// 解析后的槽位矩形。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ResolvedRow {
    slots: Vec<Rect>,
    height: f32,
}

impl ResolvedRow {
    pub(crate) fn slots(&self) -> &[Rect] {
        &self.slots
    }

    pub(crate) fn height(&self) -> f32 {
        self.height
    }
}

/// 父到子槽位行：父容器一次算好每个子矩形，子控件只在自己的矩形里绘制和响应。
///
/// 所有尺寸均为已缩放的物理像素（调用方用 `Tokens::px` 得到）。
#[derive(Clone, Debug)]
pub(crate) struct SlotRow {
    tracks: Vec<SlotTrack>,
    height: f32,
    gap: f32,
    padding: Padding,
    width: Option<f32>,
}

impl SlotRow {
    pub(crate) fn new() -> Self {
        Self {
            tracks: Vec::new(),
            height: 0.0,
            gap: 0.0,
            padding: Padding::default(),
            width: None,
        }
    }

    pub(crate) fn fixed(mut self, width: f32) -> Self {
        self.tracks.push(SlotTrack::Fixed(width));
        self
    }

    pub(crate) fn content(mut self) -> Self {
        self.tracks.push(SlotTrack::Content);
        self
    }

    pub(crate) fn fraction(mut self, weight: f32) -> Self {
        self.tracks.push(SlotTrack::Fraction(weight));
        self
    }

    pub(crate) fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }

    pub(crate) fn gap(mut self, gap: f32) -> Self {
        self.gap = gap;
        self
    }

    pub(crate) fn padding(mut self, padding: Padding) -> Self {
        self.padding = padding;
        self
    }

    pub(crate) fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    /// 在给定外矩形内解析每个槽位（`measures` 与轨道等长，非内容列忽略）。
    pub(crate) fn resolve_rect(&self, rect: Rect, measures: &[f32]) -> ResolvedRow {
        let inner = Rect::from_min_max(
            egui::pos2(
                rect.min.x + self.padding.left,
                rect.min.y + self.padding.top,
            ),
            egui::pos2(
                (rect.max.x - self.padding.right).max(rect.min.x),
                (rect.max.y - self.padding.bottom).max(rect.min.y),
            ),
        );
        let widths = resolve_widths(inner.width(), &self.tracks, self.gap, measures);
        let mut slots = Vec::with_capacity(widths.len());
        let mut x = inner.min.x;
        for (i, w) in widths.into_iter().enumerate() {
            if i > 0 {
                x += self.gap;
            }
            slots.push(Rect::from_min_size(
                egui::pos2(x, inner.min.y),
                egui::vec2(w, inner.height()),
            ));
            x += w;
        }
        ResolvedRow {
            slots,
            height: rect.height(),
        }
    }

    /// 在当前布局游标处占用一行，并把每个槽位交给回调渲染。
    ///
    /// 整行高度在回调前一次性登记给父级（含 ScrollArea），子控件不能反过来撑开它。
    pub(crate) fn show<R>(
        &self,
        ui: &mut Ui,
        measures: &[f32],
        add: impl FnOnce(&mut SlotCells<'_>) -> R,
    ) -> R {
        let start = ui.next_widget_position();
        let width = self.width.unwrap_or_else(|| ui.available_width().max(1.0));
        let outer = Rect::from_min_size(start, egui::vec2(width, self.height));
        let resolved = self.resolve_rect(outer, measures);
        ui.allocate_rect(outer, Sense::hover());
        let mut cells = SlotCells {
            ui,
            slots: resolved.slots,
        };
        add(&mut cells)
    }
}

impl Default for SlotRow {
    fn default() -> Self {
        Self::new()
    }
}

/// 槽位回调：只能按索引拿到派发好的矩形，子控件在其中创建子 UI。
pub(crate) struct SlotCells<'a> {
    ui: &'a mut Ui,
    slots: Vec<Rect>,
}

impl SlotCells<'_> {
    pub(crate) fn rect(&self, index: usize) -> Option<Rect> {
        self.slots.get(index).copied()
    }

    /// 在指定槽位内创建子 UI 并渲染；子 UI 的实际占用不得超出所分配矩形。
    pub(crate) fn child<R>(
        &mut self,
        index: usize,
        layout: Layout,
        add: impl FnOnce(&mut Ui) -> R,
    ) -> Option<R> {
        let slot = *self.slots.get(index)?;
        let resp = self
            .ui
            .scope_builder(UiBuilder::new().max_rect(slot).layout(layout), add);
        let used = resp.response.rect;
        debug_assert!(
            used.min.x >= slot.min.x - 0.5
                && used.min.y >= slot.min.y - 0.5
                && used.max.x <= slot.max.x + 0.5
                && used.max.y <= slot.max.y + 0.5,
            "SlotCells[{index}] 超出分配矩形：used={used:?} slot={slot:?}"
        );
        Some(resp.inner)
    }

    /// 左对齐、垂直居中的子 UI（标签/输入/下拉常用）。
    pub(crate) fn child_centered<R>(
        &mut self,
        index: usize,
        add: impl FnOnce(&mut Ui) -> R,
    ) -> Option<R> {
        self.child(index, Layout::left_to_right(Align::Center), add)
    }

    /// 右对齐、垂直居中的子 UI（数值/按钮常用）。
    pub(crate) fn child_end<R>(
        &mut self,
        index: usize,
        add: impl FnOnce(&mut Ui) -> R,
    ) -> Option<R> {
        self.child(index, Layout::right_to_left(Align::Center), add)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    #[test]
    fn resolve_fixed_content_fraction_with_padding_and_gap() {
        let rect = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(300.0, 30.0));
        let row = SlotRow::new()
            .fixed(60.0)
            .content()
            .fraction(1.0)
            .gap(8.0)
            .padding(Padding::symmetric(10.0, 5.0))
            .height(30.0);
        let resolved = row.resolve_rect(rect, &[0.0, 40.0, 0.0]);
        let slots = resolved.slots();
        assert_eq!(slots.len(), 3);
        // 内宽 280，gap 16，可用 264 = 60 + 40 + 164
        assert!(approx(slots[0].width(), 60.0));
        assert!(approx(slots[1].width(), 40.0));
        assert!(approx(slots[2].width(), 164.0));
        assert!(approx(slots[0].min.x, 10.0));
        assert!(approx(slots[1].min.x, 78.0));
        assert!(approx(slots[2].min.x, 126.0));
        assert!(approx(slots[2].max.x, 290.0));
        for s in slots {
            assert!(approx(s.min.y, 5.0));
            assert!(approx(s.height(), 20.0));
        }
        assert!(approx(resolved.height(), 30.0));
    }

    #[test]
    fn content_sample_change_never_moves_fixed_slots_or_right_edge() {
        let rect = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(320.0, 24.0));
        let row = SlotRow::new()
            .fraction(1.0)
            .content()
            .fixed(52.0)
            .gap(8.0)
            .height(24.0);
        let a = row.resolve_rect(rect, &[0.0, 24.0, 0.0]);
        let b = row.resolve_rect(rect, &[0.0, 61.0, 0.0]);
        // 左弹性槽起点、右侧固定槽（重置按钮）矩形在任何内容样本下都不变。
        assert_eq!(a.slots()[0].min.x, b.slots()[0].min.x);
        assert_eq!(a.slots()[2], b.slots()[2]);
        // 弹性槽右缘跟随内容列变化，但整体仍贴合行右边界。
        assert!(approx(b.slots()[0].max.x, b.slots()[1].min.x - 8.0));
        assert!(approx(b.slots()[1].max.x, b.slots()[2].min.x - 8.0));
        assert!(approx(a.slots()[2].max.x, 320.0));
    }

    #[test]
    fn oversized_content_shrinks_content_but_keeps_fixed_columns() {
        let rect = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(100.0, 24.0));
        let row = SlotRow::new()
            .fixed(30.0)
            .content()
            .fixed(20.0)
            .gap(4.0)
            .height(24.0);
        let resolved = row.resolve_rect(rect, &[0.0, 200.0, 0.0]);
        let slots = resolved.slots();
        // 可用 100 - 8 = 92，固定 50，内容列收缩到 42，末尾固定列不越界。
        assert!(approx(slots[0].width(), 30.0));
        assert!(approx(slots[1].width(), 42.0));
        assert!(approx(slots[2].width(), 20.0));
        assert!(approx(slots[2].max.x, 100.0));
    }

    #[test]
    fn fraction_weights_split_remainder_proportionally() {
        let rect = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(310.0, 24.0));
        let row = SlotRow::new()
            .fixed(100.0)
            .fraction(1.0)
            .fraction(2.0)
            .gap(5.0)
            .height(24.0);
        let resolved = row.resolve_rect(rect, &[]);
        let slots = resolved.slots();
        // 可用 310 - 10 = 300，固定 100，剩余 200 -> 200/3 与 400/3
        assert!(approx(slots[1].width(), 200.0 / 3.0));
        assert!(approx(slots[2].width(), 400.0 / 3.0));
        assert!(approx(slots[2].max.x, 310.0));
    }

    #[test]
    fn show_registers_exact_row_height_for_following_rows() {
        let rects: std::rc::Rc<std::cell::RefCell<Vec<Rect>>> = Default::default();
        let captured = rects.clone();
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(300.0, 200.0))
            .build_ui(move |ui| {
                // 行距由容器拥有：父级显式设 0，行本身不再被 egui 默认间距加宽。
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                let row = SlotRow::new()
                    .fixed(80.0)
                    .fraction(1.0)
                    .gap(8.0)
                    .height(30.0);
                for _ in 0..3 {
                    row.show(ui, &[], |cells| {
                        let first = cells.rect(0).expect("slot 0");
                        let second = cells.rect(1).expect("slot 1");
                        let mut out = captured.borrow_mut();
                        if out.len() < 6 {
                            out.push(first);
                            out.push(second);
                        }
                        cells.child_centered(0, |ui| {
                            ui.label("label");
                        });
                        cells.child_centered(1, |ui| {
                            ui.label("value");
                        });
                    });
                }
            });
        harness.run();
        let rows = rects.borrow();
        assert_eq!(rows.len(), 6);
        // 每行高 30，无额外间距：相邻行起点恰好相差 30。
        let y0 = rows[0].min.y;
        assert!(approx(rows[2].min.y - y0, 30.0), "rows={rows:?}");
        assert!(approx(rows[4].min.y - y0, 60.0));
        // 两列：80 固定 + 8 间距 + 剩余弹性（284 - 80 - 8 = 196），右缘贴合可用宽度。
        assert!(approx(rows[0].width(), 80.0));
        assert!(approx(rows[1].width(), 196.0));
        assert!(approx(rows[1].min.x - rows[0].max.x, 8.0));
    }
}
