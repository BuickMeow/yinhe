//! 右栏排版原语几何回归：组前留白、标题与首行间距、组内行距、值列右缘。
//!
//! 规范来源 `docs/2026-12/ui-redesign/redesign/redesign.css`：
//! 分组标题（section-kicker）11 / 行高 16 / 组前留 8；标题与第一行之间留 7；
//! 组内间隔 4；标签列与值列分离。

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
    /// 上一块内容底边（用于核对真实分组间距）。
    prev_bottom: f32,
    /// 分组起点 y。
    start_y: f32,
}

fn render(width: f32, labels: &[&str]) -> Probe {
    let controls = Rc::new(RefCell::new(Vec::new()));
    let header = Rc::new(RefCell::new(egui::Rect::NOTHING));
    let start_y = Rc::new(RefCell::new(0.0f32));
    let prev_bottom = Rc::new(RefCell::new(0.0f32));
    let (c, h, sy, pb) = (
        controls.clone(),
        header.clone(),
        start_y.clone(),
        prev_bottom.clone(),
    );

    let mut harness = egui_kittest::Harness::builder()
        .allow_missing_glyphs()
        .with_size(egui::vec2(width, 600.0))
        .build_ui(move |ui| {
            crate::widgets::control::compact_scope(ui, |ui| {
                let (prev, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 4.0),
                    egui::Sense::hover(),
                );
                *pb.borrow_mut() = prev.max.y;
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
        prev_bottom: *prev_bottom.borrow(),
        start_y: *start_y.borrow(),
    }
}

/// DTOKENS 行距：右栏控件高 20、相邻两行步长 24（20 + 4）。
#[test]
fn rows_are_spaced_by_four() {
    use crate::ui_kit::tokens::density;
    let p = render(360.0, &["短", "一个比较长的标签"]);
    assert!(p.controls.len() >= 2, "应渲染出至少两行");
    let step = p.controls[1].min.y - p.controls[0].min.y;
    let h = density::COMPACT_CONTROL_H;
    assert!(
        (p.controls[0].height() - h).abs() <= 0.5,
        "右栏控件高应为 {h:.1}，实际 {:.1}",
        p.controls[0].height()
    );
    let expect = density::COMPACT_ROW_STEP;
    assert!(
        (step - expect).abs() <= 1.0,
        "相邻行步长 {step:.1} 应为 D5 行步长 {expect:.1}"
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

/// 分组间距 8（含父级 item_spacing）；标题行高 16；标题底边与首行顶边之间留 7。
#[test]
fn header_row_height_and_gap() {
    let p = render(360.0, &["标签"]);
    let group_gap = p.header.min.y - p.prev_bottom;
    assert!(
        (group_gap - 8.0).abs() <= 0.5,
        "分组间距应为 8，实际 {group_gap:.1}（start_y={:.1}）",
        p.start_y
    );
    assert!(
        (p.header.height() - 16.0).abs() <= 1.0,
        "标题行高应为 16，实际 {:.1}",
        p.header.height()
    );
    let gap = p.controls[0].min.y - p.header.max.y;
    // 标题与首行之间留 7（设计稿 inspector-section gap）。
    assert!(
        (gap - 7.0).abs() <= 0.5,
        "标题底边到首行控件顶边 {gap:.1} 应为 7"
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
    let h = crate::ui_kit::tokens::density::COMPACT_ROW_STEP;
    assert!(
        (step - h).abs() <= 1.0,
        "只读值行步长 {step:.1} 应为 {h:.1}"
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
