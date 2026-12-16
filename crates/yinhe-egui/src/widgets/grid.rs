//! 纵向分段（内容 + 底栏）与测试对照用的旧横向网格辅助。
//!
//! 生产横向列布局已统一到 [`crate::ui_kit::layout::SlotRow`]；本模块只保留：
//! - `content_footer`：纵向「剩余内容 + 底部固定高」分段（SlotRow 只做横向行，不重复）；
//! - 其余横向辅助仅在测试/布局对照试验中作为旧几何参照编译，生产构建不包含。

use eframe::egui;
use egui_extras::{Size, StripBuilder};

/// 顺时针填充的格子集合：按布局方向依次调用 [`Self::cell`]。
pub(crate) struct Cells<'a, 'b> {
    strip: egui_extras::Strip<'a, 'b>,
}

impl Cells<'_, '_> {
    pub fn cell(&mut self, add_contents: impl FnOnce(&mut egui::Ui)) {
        self.strip.cell(add_contents);
    }
}

/// 横向列布局：`sizes` 定义每列宽度，回调里按顺序填 cell。
///
/// `StripBuilder` 的 `to_lengths` 已经把 `item_spacing` 计入总量
/// （`sum_non_remainder` 里含 `spacing * (len - 1)`），所以这里**不能**
/// 再自己扣一遍间距——多扣会把整排压窄，所有列布局一起变形。
#[cfg(test)]
fn horizontal(
    ui: &mut egui::Ui,
    gap: f32,
    sizes: &[Size],
    add: impl for<'a, 'b> FnOnce(&mut Cells<'a, 'b>),
) {
    let prev = ui.spacing().item_spacing.x;
    ui.spacing_mut().item_spacing.x = gap;
    let mut builder = StripBuilder::new(ui).cell_layout(egui::Layout::top_down(egui::Align::Min));
    for &size in sizes {
        builder = builder.size(size);
    }
    builder.horizontal(|strip| add(&mut Cells { strip }));
    ui.spacing_mut().item_spacing.x = prev;
}

/// 纵向行布局：`sizes` 定义每行高度，回调里按顺序填 cell。
fn vertical(
    ui: &mut egui::Ui,
    gap: f32,
    sizes: &[Size],
    add: impl for<'a, 'b> FnOnce(&mut Cells<'a, 'b>),
) {
    let prev = ui.spacing().item_spacing.y;
    ui.spacing_mut().item_spacing.y = gap;
    let mut builder = StripBuilder::new(ui).cell_layout(egui::Layout::top_down(egui::Align::Min));
    for &size in sizes {
        builder = builder.size(size);
    }
    builder.vertical(|strip| add(&mut Cells { strip }));
    ui.spacing_mut().item_spacing.y = prev;
}

/// 两列：左列固定宽，右列吃掉剩余宽度（仅测试／对照试验使用）。
#[cfg(test)]
pub(crate) fn two_columns(
    ui: &mut egui::Ui,
    gap: f32,
    left_w: f32,
    add: impl for<'a, 'b> FnOnce(&mut Cells<'a, 'b>),
) {
    horizontal(ui, gap, &[Size::exact(left_w), Size::remainder()], add);
}

/// 固定行高的任意列：`sizes` 定义每列宽度（仅测试／对照试验使用）。
#[cfg(test)]
pub(crate) fn fixed_columns(
    ui: &mut egui::Ui,
    gap: f32,
    h: f32,
    sizes: &[Size],
    add: impl for<'a, 'b> FnOnce(&mut Cells<'a, 'b>),
) {
    let total = ui.available_width().max(1.0);
    ui.allocate_ui_with_layout(
        egui::vec2(total, h),
        egui::Layout::left_to_right(egui::Align::Center),
        // Strip 的列 ID 基于 scope_id 和列序号。兄弟行必须拥有各自的作用域。
        |ui| {
            ui.push_id(ui.next_auto_id(), |ui| horizontal(ui, gap, sizes, add));
        },
    );
}

/// 三列：左固定、中间剩余、右固定；仅布局对照测试使用。
#[cfg(test)]
pub(crate) fn three_columns(
    ui: &mut egui::Ui,
    gap: f32,
    left_w: f32,
    right_w: f32,
    add: impl for<'a, 'b> FnOnce(&mut Cells<'a, 'b>),
) {
    horizontal(
        ui,
        gap,
        &[Size::exact(left_w), Size::remainder(), Size::exact(right_w)],
        add,
    );
}

/// 内容 + 底栏：内容占剩余高度，底栏固定高。
pub(crate) fn content_footer(
    ui: &mut egui::Ui,
    gap: f32,
    footer_h: f32,
    add: impl for<'a, 'b> FnOnce(&mut Cells<'a, 'b>),
) {
    vertical(ui, gap, &[Size::remainder(), Size::exact(footer_h)], add);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 记录两列的 `(左列右缘, 右列右缘, 父可用右缘)`。
    fn measure(size: egui::Vec2, gap: f32, left_w: f32) -> (f32, f32, f32) {
        let out = std::rc::Rc::new(std::cell::RefCell::new((0.0f32, 0.0f32, 0.0f32)));
        let o = out.clone();
        let mut harness = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(size)
            .build_ui(move |ui| {
                let avail_right = ui.max_rect().min.x + ui.available_width();
                let mut l = 0.0;
                let mut r = 0.0;
                two_columns(ui, gap, left_w, |cells| {
                    cells.cell(|ui| l = ui.max_rect().max.x);
                    cells.cell(|ui| r = ui.max_rect().max.x);
                });
                *o.borrow_mut() = (l, r, avail_right);
            });
        harness.step();
        *out.borrow()
    }

    /// 两列不能超出父 ui 可用宽度。
    #[test]
    fn two_columns_do_not_overflow() {
        for w in [760.0f32, 1200.0, 1750.0] {
            let (_, r, limit) = measure(egui::vec2(w, 600.0), 8.0, 164.0);
            assert!(
                r <= limit + 0.5,
                "w={w}: 右列右缘 {r:.1} 超出可用末端 {limit:.1}"
            );
        }
    }

    /// 右列必须真正吃满剩余宽度（不能变窄）。
    #[test]
    fn right_column_fills_remainder() {
        let (l, r, limit) = measure(egui::vec2(760.0, 600.0), 8.0, 164.0);
        let remaining = limit - l - 8.0;
        let actual = r - l - 8.0;
        assert!(
            (actual - remaining).abs() <= 1.0,
            "右列宽 {actual:.1} 与应有剩余 {remaining:.1} 不符"
        );
    }
}

#[test]
fn adjacent_rows_have_distinct_cell_ids() {
    let ctx = egui::Context::default();
    ctx.run_ui(Default::default(), |ui| {
        let mut ids = std::collections::HashSet::new();
        for _ in 0..3 {
            fixed_columns(
                ui,
                4.,
                24.,
                &[Size::exact(72.), Size::remainder()],
                |cells| {
                    for _ in 0..2 {
                        cells.cell(|ui| assert!(ids.insert(ui.scope_id())));
                    }
                },
            );
        }
    })
    .drop_without_applying_deltas();
}
