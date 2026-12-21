//! 自绘数字框：统一外框（`widgets::control` 的高度/圆角/配色），
//! 内部复用 `egui::DragValue` 的拖动 + 点击编辑行为。
//!
//! 另外保留中文句号「。」→「.」的折算 parser（用户中文输入法下常误触句号）。

use std::ops::RangeInclusive;

use eframe::egui;

use super::control;

/// 把当前 `Ui` 的样式改成「无框 DragValue」：关掉 DragValue 内部（含编辑态 TextEdit）
/// 的底与描边，同时保留可读的选中文字色。数字框与步进框共用。
pub(crate) fn apply_frameless_drag_visuals(ui: &mut egui::Ui) {
    let visuals = &mut ui.style_mut().visuals;
    visuals.extreme_bg_color = egui::Color32::TRANSPARENT;
    visuals.text_edit_bg_color = Some(egui::Color32::TRANSPARENT);
    // 编辑态 TextEdit 聚焦时用 selection.stroke 画内框。宽度设 0 关掉内框，
    // 但颜色仍用于「选中文字」着色，必须给可读色（否则选中文字透明不可见）。
    visuals.selection.stroke = egui::Stroke::new(0.0, crate::theme::text_primary());
    let widgets = &mut visuals.widgets;
    for v in [
        &mut widgets.noninteractive,
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
    ] {
        v.bg_fill = egui::Color32::TRANSPARENT;
        v.weak_bg_fill = egui::Color32::TRANSPARENT;
        v.bg_stroke = egui::Stroke::NONE;
    }
}

/// 带中文句号折算的严格数值/表达式 parser，用于 `DragValue::custom_parser`。
///
/// 不再删除无法识别的字符（旧实现会把 `1/2` 误读成 `12`）：
/// - 普通数字（含 `+2` / `-2` / `1.5`）按字面量解析，保留有符号字段直接输入负数的习惯；
/// - 其余输入走批量表达式解析器（`=v*2`、`*1.5`、`150%`、`1/2` 等），以 `base` 作为 `v`。
/// - 非法字符、除零、无实数或非有限结果返回 `None`，控件保留原值。
pub fn decimal_parser_with_base(s: &str, base: f64) -> Option<f64> {
    let s: String = s.trim().replace('。', ".");
    if s.is_empty() {
        return None;
    }
    if let Ok(v) = s.parse::<f64>() {
        return v.is_finite().then_some(v);
    }
    let ops = yinhe_editor_core::num_expr::parse_num_expr(&s)?;
    let v = yinhe_editor_core::num_expr::apply_ops(&ops, base);
    v.is_finite().then_some(v)
}

/// 自绘数字框（拖动改值 + 点击进入文本编辑）。用法与 `egui::DragValue` 一致：
/// `ui.add(decimal_drag_value(&mut x).range(0..=100).speed(1.0))`。
pub fn decimal_drag_value<'a, Num: egui::emath::Numeric>(
    value: &'a mut Num,
) -> ControlDragValue<'a, Num> {
    ControlDragValue {
        value,
        range: None,
        speed: None,
        suffix: None,
        fixed_decimals: None,
        width: None,
    }
}

/// 自绘数字框 builder（实现 [`egui::Widget`]）。
pub struct ControlDragValue<'a, Num: egui::emath::Numeric> {
    value: &'a mut Num,
    range: Option<(f64, f64)>,
    speed: Option<f64>,
    suffix: Option<String>,
    fixed_decimals: Option<usize>,
    width: Option<f32>,
}

impl<Num: egui::emath::Numeric> ControlDragValue<'_, Num> {
    /// 值域范围（与 `DragValue::range` 一样接受任意 `Numeric`，内部折算为 f64）。
    pub fn range<Num2: egui::emath::Numeric>(mut self, range: RangeInclusive<Num2>) -> Self {
        self.range = Some((range.start().to_f64(), range.end().to_f64()));
        self
    }
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn speed(mut self, speed: impl Into<f64>) -> Self {
        self.speed = Some(speed.into());
        self
    }
    pub fn suffix(mut self, suffix: impl Into<String>) -> Self {
        self.suffix = Some(suffix.into());
        self
    }
    /// 控件总宽（含内边距）；仅旧布局测试使用。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }
}

impl<Num: egui::emath::Numeric> egui::Widget for ControlDragValue<'_, Num> {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        let base = self.value.to_f64();
        let mut dv = egui::DragValue::new(self.value)
            .custom_parser(move |s| decimal_parser_with_base(s, base))
            // 公式以进入编辑前的原值为 v；关闭逐键提交，避免 `=v*2` 被连续应用。
            .update_while_editing(false);
        if let Some((lo, hi)) = self.range {
            dv = dv.range(lo..=hi);
        }
        if let Some(s) = self.speed {
            dv = dv.speed(s);
        }
        if let Some(s) = self.suffix {
            dv = dv.suffix(s);
        }
        if let Some(f) = self.fixed_decimals {
            dv = dv.fixed_decimals(f);
        }

        // 外框自绘；内部 DragValue 关掉自带底/描边，避免双层。
        let ctx = ui.ctx().clone();
        let radius = control::radius(&ctx);
        let pad_x = crate::scaling::scaled_font(&ctx, 6.0).round() as i8;
        // 注意：不要给 Frame 设 stroke——egui 的 Frame 会把 `2 * stroke.width` 计入总尺寸
        // （frame.rs 文档），会让数字框比其它控件高 2px。描边改在下面自绘。
        let frame = egui::Frame::new()
            .fill(control::field_bg(&ctx))
            .corner_radius(radius)
            .inner_margin(egui::Margin::symmetric(pad_x, 0));
        let target_w = self.width;
        let inner = frame.show(ui, |ui| {
            // 在 `right_to_left(Align::Center)` 等布局里，`Frame` 会把内容撑满
            // 父容器的可用高度（实测行高 35），必须显式锁死最大高度，才能与
            // 其它 `allocate_exact_size(control::h)` 的控件等高。
            ui.set_max_height(control::h(ui.ctx()));
            if let Some(w) = target_w {
                let inner_w = (w - 2.0 * pad_x as f32).max(1.0);
                ui.set_min_width(inner_w);
                ui.set_max_width(inner_w);
            }
            ui.spacing_mut().interact_size.y = control::h(ui.ctx());
            ui.scope(|ui| {
                apply_frameless_drag_visuals(ui);
                ui.add(dv)
            })
            .inner
        });
        let resp = inner.inner;
        // 自绘外框描边（宽度不计入布局，保证总高 = control::h）。
        let focused = resp.has_focus();
        ui.painter().rect_stroke(
            inner.response.rect,
            radius,
            control::control_stroke(ui.ctx(), ui.is_enabled(), focused),
            egui::StrokeKind::Inside,
        );
        resp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_parser_rejects_trailing_garbage_instead_of_stripping() {
        assert_eq!(decimal_parser_with_base("12abc", 0.0), None);
        assert_eq!(decimal_parser_with_base("1..2", 0.0), None);
        assert_eq!(decimal_parser_with_base("", 0.0), None);
        assert_eq!(decimal_parser_with_base("abc", 0.0), None);
    }

    #[test]
    fn parser_keeps_literal_negative_and_accepts_formulas() {
        assert_eq!(decimal_parser_with_base("-2", 10.0), Some(-2.0));
        assert_eq!(decimal_parser_with_base("=-2", 10.0), Some(-2.0));
        assert_eq!(decimal_parser_with_base("=v-2", 10.0), Some(8.0));
        assert_eq!(decimal_parser_with_base("=2+3*4", 10.0), Some(14.0));
        assert_eq!(decimal_parser_with_base("=|v-64|", 30.0), Some(34.0));
        assert_eq!(decimal_parser_with_base("=sqrt(v)", 81.0), Some(9.0));
        assert_eq!(decimal_parser_with_base("=√(v)", 81.0), Some(9.0));
        assert_eq!(decimal_parser_with_base("=v^(1/3)", 27.0), Some(3.0));
        assert_eq!(decimal_parser_with_base("1/2", 0.0), Some(0.5));
        assert_eq!(decimal_parser_with_base("150%", 10.0), Some(15.0));
        assert_eq!(decimal_parser_with_base("*1。5", 10.0), Some(15.0));
    }

    #[test]
    fn parser_preserves_original_on_invalid_formula_result() {
        assert_eq!(decimal_parser_with_base("=sqrt(-1)", 10.0), None);
        assert_eq!(decimal_parser_with_base("=1/0", 10.0), None);
        assert_eq!(decimal_parser_with_base("=1/(v-v)", 10.0), Some(10.0));
    }
}
