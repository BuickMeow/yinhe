//! 槽位布局层：父容器一次解析每列矩形与行高并登记给父级，子控件只在所属槽位内绘制。
//!
//! 单位约定：
//! - 设计基准尺寸（design unit）：设计稿里的 CSS px 基准值（如 24/32/74）；
//! - egui 逻辑点（egui point）：`Tokens::px` 把设计基准乘字体缩放因子后的值，本层所有入参、返回矩形都用它；
//! - 物理像素（physical pixel）：窗口 `pixels_per_point` 之后的值，只由渲染后端处理，本层不接触。
//!
//! 本层只承诺几何：无论容器多窄，解析出的槽位都不会越出容器矩形，且不重叠、顺序稳定。

use eframe::egui::{self, Align, Layout, Rect, Sense, Ui, UiBuilder};

mod titlebar;

#[cfg(test)]
pub(crate) use titlebar::TRAFFIC_LIGHT_INSET;
pub(crate) use titlebar::{
    ControlSide, DialogTitleBarLayout, TITLE_CONTROL_GAP, TitleBarInsets, main_right_controls,
};

/// 盒模型内边距，单位为 egui 逻辑点（调用方用 `Tokens::px` 从设计基准换算）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Padding {
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
}

impl Padding {
    #[cfg(test)]
    pub(crate) fn symmetric(x: f32, y: f32) -> Self {
        Self {
            left: x,
            right: x,
            top: y,
            bottom: y,
        }
    }
}

fn ambient_clip_id() -> egui::Id {
    egui::Id::unique("yinhe_slot_row_ambient_clip")
}

/// 当前 UI 所在容器在槽位裁剪之前的可见裁剪矩形。
///
/// 槽位子 UI 会把 `clip_rect` 收紧到自己的槽位，避免子控件越界污染邻槽；但弹窗
/// （如下拉框）判断上下展开方向时应看父容器/窗口的可见区域，而不是一行高的槽位。
/// 进入槽位子 UI 前记录外层裁剪区，子 UI 内通过本函数取回，嵌套槽位也保持最外层可见区域。
pub(crate) fn ambient_clip_rect(ui: &Ui) -> Rect {
    ui.ctx()
        .data(|d| d.get_temp::<Rect>(ambient_clip_id()))
        .unwrap_or_else(|| ui.clip_rect())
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
/// 规则（从高到低，任何情况下各列 + 间距之和都不超过 `usable`）：
/// - 空间足够时固定列按原宽，内容列按测量值，弹性列分剩余空间（权重 <= 0 视为 0 宽）；
/// - 剩余空间不足时内容列按比例收缩，固定列保持原宽；
/// - 固定列本身超出可用宽度时全体固定列按比例收缩到可用宽度，内容/弹性列为 0；
/// - 间距同样收在容器内：列多到间距都放不下时按 `usable / (n - 1)` 均分。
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
    let usable = usable.max(0.0);
    let gap = gap.max(0.0);
    let effective_gap = if n > 1 {
        gap.min(usable / (n - 1) as f32)
    } else {
        0.0
    };
    let available = (usable - effective_gap * (n - 1) as f32).max(0.0);
    let fixed_sum: f32 = tracks
        .iter()
        .filter_map(|t| match t {
            SlotTrack::Fixed(w) => Some(w.max(0.0)),
            _ => None,
        })
        .sum();
    if fixed_sum > available {
        // 固定列都放不下：只按比例压缩固定列，保证不越界（内容/弹性列为 0）。
        let scale = if fixed_sum > 0.0 {
            available / fixed_sum
        } else {
            0.0
        };
        return tracks
            .iter()
            .map(|t| match t {
                SlotTrack::Fixed(w) => w.max(0.0) * scale,
                SlotTrack::Content | SlotTrack::Fraction(_) => 0.0,
            })
            .collect();
    }
    let remaining = available - fixed_sum;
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
    #[cfg(test)]
    height: f32,
}

impl ResolvedRow {
    #[cfg(test)]
    pub(crate) fn slots(&self) -> &[Rect] {
        &self.slots
    }

    #[cfg(test)]
    pub(crate) fn height(&self) -> f32 {
        self.height
    }
}

/// 父到子槽位行：父容器一次算好每个子矩形，子控件只在自己的矩形里绘制和响应。
///
/// 入参尺寸为 egui 逻辑点（调用方用 `Tokens::px` 从设计基准换算得到），不是设备物理像素。
#[derive(Clone, Debug)]
pub(crate) struct SlotRow {
    tracks: Vec<SlotTrack>,
    height: f32,
    gap: f32,
    padding: Padding,
}

impl SlotRow {
    pub(crate) fn new() -> Self {
        Self {
            tracks: Vec::new(),
            height: 0.0,
            gap: 0.0,
            padding: Padding::default(),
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

    /// 在给定外矩形内解析每个槽位（`measures` 与轨道等长，非内容列忽略）。
    pub(crate) fn resolve_rect(&self, rect: Rect, measures: &[f32]) -> ResolvedRow {
        let inner = Rect::from_min_max(
            egui::pos2(
                rect.min.x + self.padding.left.max(0.0),
                rect.min.y + self.padding.top.max(0.0),
            ),
            egui::pos2(
                (rect.max.x - self.padding.right.max(0.0)).max(rect.min.x),
                (rect.max.y - self.padding.bottom.max(0.0)).max(rect.min.y),
            ),
        );
        let n = self.tracks.len();
        let usable = inner.width().max(0.0);
        let gap = self.gap.max(0.0);
        // 与 resolve_widths 保持同一间距压缩规则，保证最后一个槽位不会越出 inner。
        let effective_gap = if n > 1 {
            gap.min(usable / (n - 1) as f32)
        } else {
            0.0
        };
        let widths = resolve_widths(usable, &self.tracks, gap, measures);
        let mut slots = Vec::with_capacity(widths.len());
        let mut x = inner.min.x;
        for (i, w) in widths.into_iter().enumerate() {
            if i > 0 {
                x += effective_gap;
            }
            slots.push(Rect::from_min_size(
                egui::pos2(x, inner.min.y),
                egui::vec2(w, inner.height()),
            ));
            x += w;
        }
        ResolvedRow {
            slots,
            #[cfg(test)]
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
        let width = ui.available_width().max(1.0);
        // 通过 `allocate_ui_with_layout` 申请整行矩形，而不是由 `next_widget_position`
        // 推算起点：父级若是右到左/居中布局，游标位置不在左上角，直接构造外矩形会把整行
        // 推到父级之外。先按 LTR 申请子 UI，子 UI 的 max_rect 才是真正的整行矩形。
        ui.allocate_ui_with_layout(
            egui::vec2(width, self.height),
            Layout::left_to_right(Align::Min),
            |ui| {
                let outer = ui.max_rect();
                let resolved = self.resolve_rect(outer, measures);
                let response = ui.allocate_rect(outer, Sense::hover());
                let painter = ui.painter().clone();
                let mut cells = SlotCells {
                    ui,
                    slots: resolved.slots,
                    outer,
                    response: Some(response),
                    painter,
                };
                add(&mut cells)
            },
        )
        .inner
    }

    /// 在调用方已分配的矩形内解析槽位并渲染（用于整行可点击/自绘背景的列表行）。
    ///
    /// 不分配父级空间、不推进父级游标；整行矩形与点击响应由调用方管理。
    pub(crate) fn show_in_rect<R>(
        &self,
        ui: &mut Ui,
        outer: Rect,
        measures: &[f32],
        add: impl FnOnce(&mut SlotCells<'_>) -> R,
    ) -> R {
        let resolved = self.resolve_rect(outer, measures);
        let painter = ui.painter().with_clip_rect(outer.intersect(ui.clip_rect()));
        let mut cells = SlotCells {
            ui,
            slots: resolved.slots,
            outer,
            response: None,
            painter,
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
    outer: Rect,
    response: Option<egui::Response>,
    painter: egui::Painter,
}

impl SlotCells<'_> {
    #[cfg(test)]
    pub(crate) fn rect(&self, index: usize) -> Option<Rect> {
        self.slots.get(index).copied()
    }

    /// 指定槽位的矩形（布局结果，不随子控件内容变化）。
    pub(crate) fn slot_rect(&self, index: usize) -> Option<Rect> {
        self.slots.get(index).copied()
    }

    /// 整行外矩形（含内边距，已登记给父级）。
    pub(crate) fn row_rect(&self) -> Rect {
        self.outer
    }

    /// 整行占位响应（hover 感知，供行组件返回 `InnerResponse`）；
    /// `show_in_rect` 路径由调用方持有响应，因此为 `None`。
    pub(crate) fn row_response(&self) -> Option<egui::Response> {
        self.response.clone()
    }

    /// 与整行同层的 painter（`show_in_rect` 已裁剪到行矩形），用于行内文字/分隔线等直接绘制。
    pub(crate) fn painter(&self) -> egui::Painter {
        self.painter.clone()
    }

    /// 只读父级 Ui（用于只读查询、字体测量与 `interact`，不能用于创建子控件）。
    pub(crate) fn ui_ref(&self) -> &Ui {
        self.ui
    }

    /// 在指定槽位内创建子 UI 并渲染；子 UI 的实际占用不得超出所分配矩形。
    ///
    /// 隔离保证：
    /// - 用 `new_child` 而不是 `scope_builder`：后者会把子 UI 实际占用 `advance` 回父级游标，
    ///   子控件一旦越界就会推走父级后续行；槽位行的父级游标只由整行矩形决定；
    /// - 子 UI 的裁剪区收紧到槽位与父级裁剪区的交集，绘制与命中都不会溢到相邻槽位；
    /// - 开发构建仍用 `debug_assert!` 报出越界子控件便于定位，但不影响父级几何。
    pub(crate) fn child<R>(
        &mut self,
        index: usize,
        layout: Layout,
        add: impl FnOnce(&mut Ui) -> R,
    ) -> Option<R> {
        self.child_impl(index, layout, true, add)
    }

    fn child_impl<R>(
        &mut self,
        index: usize,
        layout: Layout,
        check_overflow: bool,
        add: impl FnOnce(&mut Ui) -> R,
    ) -> Option<R> {
        let slot = *self.slots.get(index)?;
        let mut child = self
            .ui
            .new_child(UiBuilder::new().max_rect(slot).layout(layout));
        child.set_clip_rect(slot.intersect(self.ui.clip_rect()));
        let prev_ambient = self
            .ui
            .ctx()
            .data(|d| d.get_temp::<Rect>(ambient_clip_id()));
        let ambient = prev_ambient.unwrap_or_else(|| self.ui.clip_rect());
        self.ui
            .ctx()
            .data_mut(|d| d.insert_temp(ambient_clip_id(), ambient));
        let out = add(&mut child);
        if let Some(prev) = prev_ambient {
            self.ui.ctx().data_mut(|d| {
                d.insert_temp(ambient_clip_id(), prev);
            });
        } else {
            self.ui.ctx().data_mut(|d| {
                d.remove::<Rect>(ambient_clip_id());
            });
        }
        let used = child.min_rect();
        if check_overflow {
            debug_assert!(
                used.min.x >= slot.min.x - 0.5
                    && used.min.y >= slot.min.y - 0.5
                    && used.max.x <= slot.max.x + 0.5
                    && used.max.y <= slot.max.y + 0.5,
                "SlotCells[{index}] 超出分配矩形：used={used:?} slot={slot:?}"
            );
        }
        Some(out)
    }

    /// 回归测试专用：允许模拟越界子控件（正常开发构建会被 `debug_assert!` 拦下）。
    #[cfg(test)]
    pub(crate) fn child_may_overflow<R>(
        &mut self,
        index: usize,
        layout: Layout,
        add: impl FnOnce(&mut Ui) -> R,
    ) -> Option<R> {
        self.child_impl(index, layout, false, add)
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

/// 菜单/弹窗行内文字的统一内边距：左=右=上=下≈(行高-正文字高)/2。
///
/// 行高固定、文字在行内垂直居中，因此左右取同一个值即可让文字到行边的
/// 上下左右间距一致（对称）。这是单行内部的纯几何计算，不依赖父容器
/// 先量再摆的两趟布局；所有菜单/弹窗行共用此公式即可保持风格一致。
pub(crate) fn item_pad(ctx: &egui::Context, row_h: f32) -> f32 {
    let scale = |v: f32| crate::scaling::scaled_font(ctx, v);
    ((row_h - scale(13.0)) * 0.5).clamp(scale(2.0), scale(8.0))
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

    #[test]
    fn narrow_container_never_overflows_and_keeps_slot_order() {
        let row = SlotRow::new()
            .fixed(170.0)
            .content()
            .fixed(60.0)
            .gap(8.0)
            .height(24.0);
        for usable in [0.0f32, 10.0, 40.0, 120.0, 200.0, 238.0, 246.0, 260.0, 400.0] {
            let rect = Rect::from_min_size(egui::pos2(12.0, 5.0), egui::vec2(usable, 24.0));
            let resolved = row.resolve_rect(rect, &[0.0, 80.0, 0.0]);
            let slots = resolved.slots();
            assert_eq!(slots.len(), 3, "usable={usable}");
            for (i, slot) in slots.iter().enumerate() {
                assert!(slot.width() >= -0.001, "usable={usable} slot{i}={slot:?}");
                assert!(
                    slot.min.x >= rect.min.x - 0.01 && slot.max.x <= rect.max.x + 0.01,
                    "槽位越界 usable={usable} slot{i}={slot:?} row={rect:?}"
                );
                if i > 0 {
                    assert!(
                        slot.min.x >= slots[i - 1].max.x - 0.01,
                        "槽位重叠 usable={usable} slots={slots:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn fixed_columns_shrink_proportionally_only_when_they_alone_do_not_fit() {
        let tracks = [
            SlotTrack::Fixed(170.0),
            SlotTrack::Content,
            SlotTrack::Fixed(60.0),
        ];
        // 可用 = 244 - 16 = 228 < 230：只剩固定列也放不下，按比例压缩，内容列为 0。
        let tight = resolve_widths(244.0, &tracks, 8.0, &[0.0, 50.0, 0.0]);
        assert!(
            approx(tight[0] + tight[1] + tight[2], 228.0),
            "widths={tight:?}"
        );
        assert!(
            approx(tight[0] / tight[2], 170.0 / 60.0),
            "widths={tight:?}"
        );
        assert!(approx(tight[1], 0.0));

        // 可用 = 262 - 16 = 246 >= 230：固定列原宽保留，内容列吃剩余 16。
        let ok = resolve_widths(262.0, &tracks, 8.0, &[0.0, 50.0, 0.0]);
        assert!(approx(ok[0], 170.0));
        assert!(approx(ok[2], 60.0));
        assert!(approx(ok[1], 16.0));

        // 极窄时连间距也一起收在容器内。
        let gap_only = resolve_widths(4.0, &tracks, 8.0, &[0.0, 50.0, 0.0]);
        let sum = gap_only.iter().sum::<f32>() + (4.0 / 3.0) * 2.0;
        assert!(sum <= 4.0 + 0.01, "widths={gap_only:?}");
    }

    #[test]
    fn resolved_row_stays_inside_container_for_any_usable_width() {
        let tracks = [
            SlotTrack::Fixed(52.0),
            SlotTrack::Content,
            SlotTrack::Fraction(1.0),
            SlotTrack::Fixed(24.0),
        ];
        let row = SlotRow::new()
            .fixed(52.0)
            .content()
            .fraction(1.0)
            .fixed(24.0)
            .gap(8.0)
            .height(22.0);
        for usable in (0..=360).map(|w| w as f32 * 0.5) {
            let rect = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(usable, 22.0));
            let resolved = row.resolve_rect(rect, &[0.0, 30.0, 0.0, 0.0]);
            let slots = resolved.slots();
            let mut expected_x = 0.0f32;
            let effective_gap = if usable > 0.0 {
                8.0f32.min(usable / 3.0)
            } else {
                0.0
            };
            for (i, slot) in slots.iter().enumerate() {
                if i > 0 {
                    expected_x += effective_gap;
                }
                assert!(
                    approx(slot.min.x, expected_x),
                    "usable={usable} slots={slots:?}"
                );
                assert!(slot.width() >= 0.0, "usable={usable} slots={slots:?}");
                expected_x += slot.width();
            }
            assert!(
                expected_x <= usable + 0.01,
                "usable={usable} 越界：已用 {expected_x} tracks={tracks:?} slots={slots:?}"
            );
        }
    }

    #[test]
    fn overflowing_child_is_clipped_and_never_moves_siblings_or_next_rows() {
        use std::cell::Cell;
        use std::rc::Rc;

        type SlotPairLog = Rc<std::cell::RefCell<Vec<(Rect, Option<Rect>)>>>;
        let slot_log: SlotPairLog = Default::default();
        let clicked = Rc::new(Cell::new(false));
        let log = slot_log.clone();
        let clicked_slot0 = clicked.clone();
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(300.0, 200.0))
            .build_ui(move |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                let row = SlotRow::new()
                    .fixed(40.0)
                    .fixed(40.0)
                    .fixed(20.0)
                    .gap(8.0)
                    .height(24.0);
                for _ in 0..2 {
                    row.show(ui, &[], |cells| {
                        let pair = (cells.rect(0), cells.rect(1));
                        if let Some(slot0) = pair.0 {
                            let mut out = log.borrow_mut();
                            if out.len() < 2 {
                                out.push((slot0, pair.1));
                            }
                        }
                        // 越界子控件：按钮占 200px 宽，远超 40px 槽位。
                        let c = clicked_slot0.clone();
                        cells.child_may_overflow(
                            0,
                            Layout::left_to_right(Align::Center),
                            move |ui| {
                                let (_, resp) =
                                    ui.allocate_exact_size(egui::vec2(200.0, 20.0), Sense::click());
                                if resp.clicked() {
                                    c.set(true);
                                }
                                ui.painter().rect_filled(
                                    ui.max_rect().expand(60.0),
                                    0.0,
                                    egui::Color32::from_rgb(255, 0, 0),
                                );
                            },
                        );
                        cells.child_centered(1, |ui| {
                            ui.label("next");
                        });
                    });
                }
            });
        harness.run();
        let slots = slot_log.borrow();
        assert_eq!(slots.len(), 2);
        let (row0_slot0, row0_slot1) = slots[0];
        let slot1 = row0_slot1.expect("slot 1");
        let row0_slot1 = slot1;
        let row1_slot0 = slots[1].0;
        let row_h = row0_slot0.height();
        // 第二行起点仍恰好是第一行高：越界子控件没有推进父级游标。
        assert!(
            approx(row1_slot0.min.y - row0_slot0.min.y, row_h),
            "行被越界子控件推开：first={row0_slot0:?} second={row1_slot0:?}"
        );
        // 槽位矩形本身不被越界子控件改写，相邻槽位起点与间距保持。
        assert!(approx(row0_slot0.width(), 40.0));
        assert!(approx(row0_slot1.width(), 40.0));
        assert!(approx(row0_slot1.min.x - row0_slot0.max.x, 8.0));

        drop(slots);

        // 越界绘制的矩形被裁剪到槽位内。
        let slot0 = row0_slot0;
        let mut found_paint = false;
        for clipped in &harness.output().shapes {
            if let egui::Shape::Rect(rect_shape) = &clipped.shape
                && rect_shape.fill == egui::Color32::from_rgb(255, 0, 0)
            {
                found_paint = true;
                assert!(
                    clipped.clip_rect.max.x <= slot0.max.x + 0.01,
                    "越界绘制未被裁剪：clip={:?} slot={slot0:?}",
                    clipped.clip_rect
                );
            }
        }
        assert!(found_paint, "未找到越界绘制的红块");

        // 点击落在相邻槽位 (x=60) 内：越界按钮不可命中。
        let pos = egui::pos2(60.0, slot0.center().y);
        harness.event(egui::Event::PointerMoved(pos));
        harness.run();
        harness.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        harness.run();
        harness.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        harness.run();
        assert!(
            !clicked.get(),
            "相邻槽位内的点击命中了越界子控件（裁剪未参与命中隔离）"
        );
    }

    /// 槽位行在右到左子容器里也必须占满自己的行矩形，不能按父级游标推算到右/外侧。
    #[test]
    fn slot_row_show_stays_inside_right_to_left_parent() {
        use std::cell::RefCell;
        use std::rc::Rc;

        type Log = Rc<RefCell<Vec<(Rect, Rect, Rect)>>>;
        let out: Log = Default::default();
        let out_c = out.clone();
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(240.0, 120.0))
            .build_ui(move |ui| {
                out_c.borrow_mut().clear();
                let row = SlotRow::new()
                    .fraction(1.0)
                    .fixed(60.0)
                    .gap(6.0)
                    .height(20.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(200.0, 20.0),
                    egui::Layout::right_to_left(Align::Center),
                    |ui| {
                        let parent = ui.max_rect();
                        row.show(ui, &[], |cells| {
                            let slot0 = cells.slot_rect(0).expect("slot 0");
                            let slot1 = cells.slot_rect(1).expect("slot 1");
                            out_c.borrow_mut().push((parent, slot0, slot1));
                            cells.child_centered(0, |ui| {
                                ui.label("port");
                            });
                            cells.child_centered(1, |ui| {
                                ui.label("ch");
                            });
                        });
                    },
                );
            });
        harness.run();
        let log = out.borrow();
        let (parent, slot0, slot1) = log.first().expect("记录槽位");
        for (i, slot) in [slot0, slot1].iter().enumerate() {
            assert!(
                slot.min.x >= parent.min.x - 0.5 && slot.max.x <= parent.max.x + 0.5,
                "槽位 {i} 越出右到左父容器：slot={slot:?} parent={parent:?}"
            );
            assert!(
                slot.min.y >= parent.min.y - 0.5 && slot.max.y <= parent.max.y + 0.5,
                "槽位 {i} 纵向越出父容器：slot={slot:?} parent={parent:?}"
            );
        }
        assert!(approx(slot0.width(), 134.0), "slot0={slot0:?}");
        assert!(approx(slot1.width(), 60.0), "slot1={slot1:?}");
    }

    /// 槽位子 UI 的裁剪区被收紧到槽位，但弹窗判断展开方向所需的外层可见区域
    /// 必须保持为进入槽位前的父容器裁剪区（嵌套槽位也保持最外层）。
    #[test]
    fn ambient_clip_rect_keeps_outer_visible_area_inside_slot_child() {
        use std::cell::{Cell, RefCell};
        use std::rc::Rc;

        let outer: Rc<Cell<Option<Rect>>> = Rc::new(Cell::new(None));
        let captured: Rc<RefCell<Vec<Rect>>> = Default::default();
        let outer_c = outer.clone();
        let captured_c = captured.clone();
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(300.0, 200.0))
            .build_ui(move |ui| {
                outer_c.set(Some(ui.clip_rect()));
                captured_c.borrow_mut().clear();
                let row = SlotRow::new().fraction(1.0).height(24.0);
                row.show(ui, &[], |cells| {
                    cells.child(0, egui::Layout::top_down(egui::Align::Min), |ui| {
                        captured_c.borrow_mut().push(ambient_clip_rect(ui));
                        let nested = SlotRow::new().fraction(1.0).height(16.0);
                        nested.show(ui, &[], |cells| {
                            cells.child_centered(0, |ui| {
                                captured_c.borrow_mut().push(ambient_clip_rect(ui));
                            });
                        });
                    });
                });
            });
        harness.run();
        let outer_clip = outer.get().expect("外层裁剪区");
        let clips = captured.borrow();
        assert_eq!(clips.len(), 2, "槽位子 UI 与嵌套槽位应各记录一次");
        for clip in clips.iter() {
            assert_eq!(
                *clip, outer_clip,
                "槽位内弹窗可见区域应保持进入槽位前的外层裁剪区"
            );
        }
    }
}
