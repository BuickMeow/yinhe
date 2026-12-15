//! 主题化复选框：egui 0.36 无独立 checkbox 视觉字段，对勾颜色 = widgets 三态
//! `fg_stroke`。`main_loop` 已全局覆盖为主题主文字色，此处再用 `Ui::scope`
//! 局部覆盖确保 1.5 宽更清晰（并处理 disabled 态），作用域外不受影响。

/// 主题复选框（普通场景）。
pub(crate) fn checkbox(
    ui: &mut egui::Ui,
    checked: &mut bool,
    text: impl Into<egui::WidgetText>,
) -> egui::Response {
    check_scope(ui, |ui| ui.checkbox(checked, text)).inner
}

/// 支持混合态的复选框：多选对象部分勾选时显示横杠（egui 原生 indeterminate），
/// 点击行为与普通复选框一致，仍翻转 `checked`。
#[cfg_attr(not(test), allow(dead_code))] // 共享 API：当前页面尚无部分勾选入口
pub(crate) fn checkbox_mixed(
    ui: &mut egui::Ui,
    checked: &mut bool,
    mixed: bool,
    text: impl Into<egui::WidgetText>,
) -> egui::Response {
    check_scope(ui, |ui| {
        ui.add(egui::Checkbox::new(checked, text).indeterminate(mixed))
    })
    .inner
}

/// 从多选值集合归纳复选框状态：空 = 未选，全 = 已选，介于两者之间 = 混合态。
/// `all` 为空时返回未选，避免空集合被误判为全选。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn mixed_state(checked_count: usize, total: usize) -> (bool, bool) {
    if total == 0 {
        return (false, false);
    }
    (
        checked_count == total,
        checked_count > 0 && checked_count < total,
    )
}

/// 对勾颜色作用域：覆盖 widgets 三态 fg_stroke 为主题主文字色（宽 1.5 更清晰），
/// 作用域结束后恢复。`ui.put` 场景（如音源列表行内 checkbox）也用这个。
pub(crate) fn check_scope<R>(
    ui: &mut egui::Ui,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    ui.scope(|ui| {
        let check = crate::theme::text_primary();
        let vs = ui.visuals_mut();
        vs.widgets.inactive.fg_stroke = egui::Stroke::new(1.5, check);
        vs.widgets.hovered.fg_stroke = egui::Stroke::new(1.5, check);
        vs.widgets.active.fg_stroke = egui::Stroke::new(1.5, check);
        // 禁用态（disabled/不可交互）也覆盖：编辑中轨道等场景为 disabled 但仍需可见
        vs.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.5, crate::theme::text_disabled());
        add(ui)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable as _;

    #[test]
    fn mixed_state_distinguishes_empty_partial_and_full() {
        assert_eq!(mixed_state(0, 0), (false, false));
        assert_eq!(mixed_state(0, 3), (false, false));
        assert_eq!(mixed_state(2, 3), (false, true));
        assert_eq!(mixed_state(3, 3), (true, false));
    }

    #[test]
    fn mixed_checkbox_click_toggles_once() {
        let mut first = true;
        let mut harness = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(240.0, 80.0))
            .build_ui_state(
                move |ui, checked: &mut bool| {
                    if std::mem::take(&mut first) {
                        return;
                    }
                    checkbox_mixed(ui, checked, true, "部分");
                },
                false,
            );
        harness.step();
        harness.step();
        let node = harness.get_by_role(egui::Role::CheckBox);
        node.click();
        harness.step();
        assert!(*harness.state(), "点击混合态复选框应只翻转一次");
    }
}
