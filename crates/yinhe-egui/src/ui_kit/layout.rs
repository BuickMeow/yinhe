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
        let usable = (width - padding.left - padding.right).max(0.0)
            - column_gap * self.tracks.len().saturating_sub(1) as f32;
        let fixed_sum: f32 = self
            .tracks
            .iter()
            .filter_map(|t| match t {
                Track::Fixed(v) => Some(*v * factor),
                Track::Fraction(_) => None,
            })
            .sum();
        let fraction_sum: f32 = self
            .tracks
            .iter()
            .filter_map(|t| match t {
                Track::Fraction(v) => Some(*v),
                Track::Fixed(_) => None,
            })
            .sum();
        let remainder = (usable - fixed_sum).max(0.0);
        let widths: Vec<f32> = self
            .tracks
            .iter()
            .map(|t| match t {
                Track::Fixed(v) => *v * factor,
                Track::Fraction(w) => {
                    if fraction_sum > 0.0 {
                        remainder * (*w / fraction_sum)
                    } else {
                        0.0
                    }
                }
            })
            .collect();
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
