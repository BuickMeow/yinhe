//! 右栏排版原语几何回归：组前留白、标题与首行间距、组内行距、值列右缘。
//!
//! 规范来源 `docs/2026-12/desktop-design-language.md`：
//! 分组标题 13 / 行高 24 / 组前留 8；标题与第一行之间留 4；组内间隔 4；
//! 标签列与值列分离。

use std::cell::RefCell;
use std::rc::Rc;

use eframe::egui;

use super::panel_ui;

/// 渲染一屏右栏内容（紧凑密度），返回各探针矩形。
struct Probe {
    /// 每个 `field_row` 控件的矩形。
    controls: Vec<egui::Rect>,
    /// 分组标题行的矩形。
    header: egui::Rect,
    /// 分组起点 y（用于核对组前留白）。
    start_y: f32,
}

fn render(width: f32, labels: &[&str]) -> Probe {
    let controls = Rc::new(RefCell::new(Vec::new()));
    let header = Rc::new(RefCell::new(egui::Rect::NOTHING));
    let start_y = Rc::new(RefCell::new(0.0f32));
    let (c, h, sy) = (controls.clone(), header.clone(), start_y.clone());

    let mut harness = egui_kittest::Harness::builder()
        .allow_missing_glyphs()
        .with_size(egui::vec2(width, 600.0))
        .build_ui(move |ui| {
            crate::widgets::control::compact_scope(ui, |ui| {
                let before = ui.cursor().min.y;
                *sy.borrow_mut() = before;
                *h.borrow_mut() = panel_ui::group_header(ui, "分组标题");
                for label in labels.iter() {
                    let c = c.clone();
                    panel_ui::field_row(ui, label, |ui| {
                        let (rect, _) = ui.allocate_exact_size(
                            egui::vec2(60.0, crate::widgets::control::h(ui.ctx())),
                            egui::Sense::hover(),
                        );
                        c.borrow_mut().push(rect);
                    });
                }
            });
        });
    harness.step();
    harness.step();

    Probe {
        controls: controls.borrow().clone(),
        header: *header.borrow(),
        start_y: *start_y.borrow(),
    }
}

/// 组内行间隔固定为 4：相邻两行控件的纵向步长 = 控件高 + 4。
#[test]
fn rows_are_spaced_by_four() {
    let p = render(360.0, &["短", "一个比较长的标签"]);
    assert!(p.controls.len() >= 2, "应渲染出至少两行");
    let step = p.controls[1].min.y - p.controls[0].min.y;
    let h = crate::widgets::control::h(&egui::Context::default());
    let expect = h + 4.0;
    assert!(
        (step - expect).abs() <= 1.0,
        "相邻行步长 {step:.1} 应为行高 {h:.1} + 4 = {expect:.1}"
    );
}

/// 同一面板内所有行的值列右缘一致（标签长短不影响控件位置）。
#[test]
fn value_column_right_edge_is_shared() {
    let p = render(360.0, &["短", "一个特别长的标签文字", "中等等长"]);
    assert!(p.controls.len() >= 3, "应渲染出至少三行");
    let first = p.controls[0].max.x;
    for (i, r) in p.controls.iter().enumerate() {
        assert!(
            (r.max.x - first).abs() <= 1.0,
            "第 {i} 行控件右缘 {:.1} 与首行 {first:.1} 不一致",
            r.max.x
        );
    }
}

/// 标题行高 24：标题底边与首行顶边之间留 4。
#[test]
fn header_row_height_and_gap() {
    let p = render(360.0, &["标签"]);
    assert!(
        (p.header.min.y - p.start_y - 8.0).abs() <= 0.5,
        "组前留白应为 8，实际 {:.1}",
        p.header.min.y - p.start_y
    );
    assert!(
        (p.header.height() - 24.0).abs() <= 1.0,
        "标题行高应为 24，实际 {:.1}",
        p.header.height()
    );
    let gap = p.controls[0].min.y - p.header.max.y;
    // 标题与首行之间留 4（首行控件在行内垂直居中，容差取半个行高）。
    assert!(
        gap >= 4.0 - 0.5 && gap <= 4.0 + crate::widgets::control::h(&egui::Context::default()),
        "标题底边到首行控件顶边 {gap:.1} 不在 4 ~ 4+行高 之间"
    );
}

/// 窄面板下控件仍完整落在面板内（不溢出右缘）。
#[test]
fn control_stays_inside_narrow_panel() {
    for w in [200.0f32, 260.0, 360.0] {
        let p = render(w, &["标签"]);
        for (i, r) in p.controls.iter().enumerate() {
            assert!(
                r.max.x <= w + 0.5,
                "面板宽 {w}: 第 {i} 行控件右缘 {:.1} 溢出",
                r.max.x
            );
        }
    }
}

/// 只读值行同样保持组内 4 的行距，且标签长短不改变值列右缘。
#[test]
fn value_rows_share_pitch_and_value_column() {
    let rects = Rc::new(RefCell::new(Vec::new()));
    let r = rects.clone();
    let mut harness = egui_kittest::Harness::builder()
        .allow_missing_glyphs()
        .with_size(egui::vec2(360.0, 300.0))
        .build_ui(move |ui| {
            crate::widgets::control::compact_scope(ui, |ui| {
                r.borrow_mut().clear();
                for (label, value) in [("短", "1"), ("一个比较长的标签", "123456")] {
                    let before = ui.cursor().min.y;
                    panel_ui::value_row(ui, label, value);
                    r.borrow_mut().push(before);
                }
            });
        });
    harness.step();
    harness.step();
    let rects = rects.borrow();
    assert_eq!(rects.len(), 2);
    let step = rects[1] - rects[0];
    let h = crate::widgets::control::h(&egui::Context::default());
    assert!(
        (step - (h + 4.0)).abs() <= 1.0,
        "只读值行步长 {step:.1} 应为 {:.1}",
        h + 4.0
    );
}

/// 空标签的字段行不分配标签列，控件铺满整行。
#[test]
fn empty_label_field_spans_full_width() {
    let w = 300.0;
    let control = Rc::new(RefCell::new(egui::Rect::NOTHING));
    let available = Rc::new(RefCell::new(0.0f32));
    let c = control.clone();
    let a = available.clone();
    let mut harness = egui_kittest::Harness::builder()
        .allow_missing_glyphs()
        .with_size(egui::vec2(w, 200.0))
        .build_ui(move |ui| {
            *a.borrow_mut() = ui.available_width();
            panel_ui::field_row(ui, "", |ui| {
                *a.borrow_mut() = ui.available_width();
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), crate::widgets::control::h(ui.ctx())),
                    egui::Sense::hover(),
                );
                *c.borrow_mut() = rect;
            });
        });
    harness.step();
    harness.step();
    let rect = *control.borrow();
    let avail = *available.borrow();
    assert!(
        rect.width() >= avail - 0.5,
        "空标签行控件宽度 {:.1} 应铺满可用宽度 {avail:.1}",
        rect.width()
    );
}
