//! Dialog-Filter.html 的外层表单列。仅验证单行，不替换产品布局。
use super::{drag_u32, egui};

/// 逻辑点计算：标签列固定 82、间距 12、数值列吃剩余宽度，行高 32。
fn flex_slots(width: f32) -> [egui::Rect; 2] {
    const LABEL_W: f32 = 82.0;
    const GAP: f32 = 12.0;
    const ROW_H: f32 = 32.0;
    let range_x = LABEL_W + GAP;
    let range_w = (width - range_x).max(0.0);
    [
        egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(LABEL_W, ROW_H)),
        egui::Rect::from_min_size(egui::pos2(range_x, 0.0), egui::vec2(range_w, ROW_H)),
    ]
}

fn paint(ui: &mut egui::Ui, label: bool, enabled: &mut bool) -> egui::Rect {
    let rect = ui.max_rect();
    if label {
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            crate::ui_kit::compat::checkbox(ui, enabled, "Pitch");
        });
    } else {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_enabled_ui(*enabled, |ui| {
                ui.spacing_mut().item_spacing.x = 6.;
                ui.name_inputs("Upper", |ui| drag_u32(ui, &mut 127, 127));
                ui.label("~");
                ui.name_inputs("Lower", |ui| drag_u32(ui, &mut 0, 127));
            });
        });
    }
    assert!(
        rect.expand(1.).contains_rect(ui.min_rect()),
        "{rect:?} {:?}",
        ui.min_rect()
    );
    rect
}

#[test]
fn filter_layout_trial() {
    use egui_kittest::kittest::Queryable as _;
    for scale in [1., 1.25, 1.5, 2.] {
        for width in [320., 440., 553.5] {
            let checked = std::cell::Cell::new(false);
            let mut harness = egui_kittest::Harness::builder()
                // 复选框对勾用 Material Icons 字体；本试验只验证布局几何，不比较字形。
                .allow_missing_glyphs()
                .with_pixels_per_point(scale)
                .with_size(egui::vec2(width + 40., 180.))
                .build_ui(|ui| {
                    let (row, _) =
                        ui.allocate_exact_size(egui::vec2(width, 32.), egui::Sense::hover());
                    let mut enabled = checked.get();
                    let slots = flex_slots(row.width());
                    for (index, slot) in slots.iter().enumerate() {
                        let mut child = ui.new_child(
                            egui::UiBuilder::new().max_rect(slot.translate(row.min.to_vec2())),
                        );
                        paint(&mut child, index == 0, &mut enabled);
                    }
                    checked.set(enabled);
                    let mut other = false;
                    ui.allocate_ui(egui::vec2(width, 32.), |ui| {
                        let origin = ui.next_widget_position();
                        crate::widgets::grid::fixed_columns(
                            ui,
                            12.,
                            32.,
                            &[
                                egui_extras::Size::exact(82.),
                                egui_extras::Size::remainder(),
                            ],
                            |cells| {
                                for (index, expected) in slots.iter().enumerate() {
                                    cells.cell(|ui| {
                                        let actual = paint(ui, index == 0, &mut other)
                                            .translate(-origin.to_vec2());
                                        for delta in
                                            [actual.min - expected.min, actual.max - expected.max]
                                        {
                                            assert!(
                                                delta.abs().max_elem() * scale <= 1.01,
                                                "{scale} {actual:?} {expected:?}"
                                            );
                                        }
                                    });
                                }
                            },
                        );
                    });
                    assert_eq!(slots[0].width(), 82.);
                    assert_eq!(slots[1].left(), 94.);
                    assert_eq!(slots[1].right(), row.width());
                });
            harness.step();
            harness
                .get_all_by_role(egui::Role::CheckBox)
                .next()
                .expect("音高")
                .click();
            harness.step();
            assert!(checked.get());
        }
    }
}
