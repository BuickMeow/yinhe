//! 自动化锚点信息面板。
//!
//! 显示选中锚点的 Tick / Value / Shape / X1 / Y1 / X2 / Y2 编辑器，
//! 并通过 `widgets::anchor_edit::LaneUndoGuard` 统一管理 DragValue 的 focus/before/after undo 模式。

use eframe::egui;

use yinhe_editor_core::document::Document;
use yinhe_types::{AutomationTarget, ChannelId, SegmentShape};

use rust_i18n::t;

use crate::widgets::anchor_edit::lane_guard;
use yinhe_editor_core::document::automation_edit::move_anchor_edit;

use crate::panel_state::InfoContent;

use yinhe_theme::AutomationTargetLabel;

/// 显示自动化锚点信息编辑器。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub(super) fn show_anchor_info(
    ui: &mut egui::Ui,
    doc: &mut Document,
    track_idx: u16,
    lane_idx: usize,
    _event_idx: usize,
    tick: u32,
    value: f32,
    shape: SegmentShape,
    target: &AutomationTarget,
    node: Option<ChannelId>,
    info_content: &mut Option<InfoContent>,
) {
    crate::widgets::hint::region_hint(ui, t!("hint.panel.anchor"));
    // 值编辑器在显示空间工作：上限按 target 换算（Tempo 用理论边界）。
    let max_val = target.display_max_or_bound();

    ui.add_space(4.0);

    // ── 目标、Tick、Value（同一字段卡片） ──
    crate::right_panel::panel_ui::row_card(ui, |ui| {
        crate::right_panel::panel_ui::value_row(ui, t!("anchor.target"), target.display_name());

        // ── Tick ──
        let guard = lane_guard(ui, "tick", node, track_idx, lane_idx, target);
        let mut edit_tick = tick as f64;
        crate::right_panel::panel_ui::field_row(ui, t!("anchor.tick").as_ref(), |ui| {
            let resp = ui.add(
                crate::ui_kit::compat::decimal_drag_value(&mut edit_tick)
                    .range(0..=u32::MAX as i64)
                    .speed(1.0),
            );
            crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.anchor.tick"));
            if resp.gained_focus() {
                guard.gained(ui.ctx(), doc);
            }
            if resp.changed() {
                let new_tick = edit_tick as u32;
                if new_tick != tick {
                    doc.apply_automation_edits(vec![move_anchor_edit(
                        node, track_idx, lane_idx, target, tick, new_tick, value,
                    )]);
                }
            }
            if resp.lost_focus() {
                guard.lost(ui.ctx(), doc, t!("undo.edit_anchor_tick").as_ref());
            }
        });

        // ── Value ──（原值可编辑；同行展示同源单位，不反算写回）
        let guard = lane_guard(ui, "val", node, track_idx, lane_idx, target);
        let mut edit_value = target.to_display_value(value) as f64;
        let value_display = yinhe_types::midi_value::format_target_value(target, value);
        crate::right_panel::panel_ui::field_row(ui, t!("anchor.value").as_ref(), |ui| {
            let resp = ui.add(
                crate::ui_kit::compat::decimal_drag_value(&mut edit_value)
                    .range(0.0..=max_val as f64)
                    .speed(1.0),
            );
            if let Some(detail) = &value_display.detail {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(detail).color(crate::theme::text_secondary()),
                    )
                    .truncate(),
                );
            }
            let hover = match &value_display.detail {
                Some(detail) => format!("{}\n{detail}", t!("hint.anchor.value")),
                None => t!("hint.anchor.value").to_string(),
            };
            crate::widgets::hint::hover(ui.ctx(), &resp, hover);
            if resp.gained_focus() {
                guard.gained(ui.ctx(), doc);
            }
            if resp.changed() {
                // 显示值 → 归一化值（写入换算唯一入口）。
                let new_value = target.from_display_value(edit_value as f32);
                if new_value != value {
                    doc.apply_automation_edits(vec![move_anchor_edit(
                        node, track_idx, lane_idx, target, tick, tick, new_value,
                    )]);
                }
            }
            if resp.lost_focus() {
                guard.lost(ui.ctx(), doc, t!("undo.edit_anchor_value").as_ref());
            }
        });
    });
    ui.add_space(crate::theme::GAP);

    // ── Shape（离散/曲线切换） ──
    crate::right_panel::panel_ui::row_card(ui, |ui| {
        crate::right_panel::panel_ui::field_row(ui, t!("anchor.shape").as_ref(), |ui| {
            let is_step = matches!(shape, SegmentShape::Step);
            let mut discrete = is_step;
            let resp =
                crate::ui_kit::compat::checkbox(ui, &mut discrete, t!("anchor.discrete").as_ref());
            crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.anchor.discrete"));
            if resp.changed() {
                let before = doc.capture_snapshot();
                let actions = doc.apply_automation_edits(vec![cycle_anchor_edit(
                    node, track_idx, lane_idx, target, tick,
                )]);
                doc.push_automation_actions(
                    actions,
                    t!("undo.toggle_anchor_shape").as_ref(),
                    before,
                );
            }
        });
    });

    // ── X1 / Y1 / X2 / Y2（仅 Curve 模式下显示） ──
    // 偏移量参数化（CSS handle 风格）：
    // - (x1, y1): P1 相对 P0 的偏移，内部 *4 得到实际参数
    // - (x2, y2): P2 相对 P3 的偏移，内部 *4 得到实际参数
    // 每个分量 ∈ [-0.5, 0.5]，0 = 直线（中性）。直线 = (0, 0, 0, 0)。
    if let SegmentShape::Curve { x1, y1, x2, y2 } = shape {
        ui.add_space(crate::theme::GAP);
        crate::right_panel::panel_ui::row_card(ui, |ui| {
            // X1
            let guard = lane_guard(ui, "x1", node, track_idx, lane_idx, target);
            let mut edit = x1;
            crate::right_panel::panel_ui::field_row(ui, t!("anchor.x1").as_ref(), |ui| {
                let resp = ui.add(
                    crate::ui_kit::compat::decimal_drag_value(&mut edit)
                        .range(0.0..=0.25)
                        .speed(0.01)
                        .fixed_decimals(2),
                );
                crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.anchor.x1"));
                if resp.gained_focus() {
                    guard.gained(ui.ctx(), doc);
                }
                if resp.changed() && edit != x1 {
                    set_anchor_shape(
                        doc,
                        node,
                        track_idx,
                        lane_idx,
                        target,
                        tick,
                        SegmentShape::Curve {
                            x1: edit,
                            y1,
                            x2,
                            y2,
                        },
                    );
                }
                if resp.lost_focus() {
                    guard.lost(ui.ctx(), doc, t!("undo.edit_anchor_x1").as_ref());
                }
            });

            // Y1
            let guard = lane_guard(ui, "y1", node, track_idx, lane_idx, target);
            let mut edit = y1;
            crate::right_panel::panel_ui::field_row(ui, t!("anchor.y1").as_ref(), |ui| {
                let resp = ui.add(
                    crate::ui_kit::compat::decimal_drag_value(&mut edit)
                        .range(-0.5..=0.5)
                        .speed(0.01)
                        .fixed_decimals(2),
                );
                crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.anchor.y1"));
                if resp.gained_focus() {
                    guard.gained(ui.ctx(), doc);
                }
                if resp.changed() && edit != y1 {
                    set_anchor_shape(
                        doc,
                        node,
                        track_idx,
                        lane_idx,
                        target,
                        tick,
                        SegmentShape::Curve {
                            x1,
                            y1: edit,
                            x2,
                            y2,
                        },
                    );
                }
                if resp.lost_focus() {
                    guard.lost(ui.ctx(), doc, t!("undo.edit_anchor_y1").as_ref());
                }
            });

            // X2
            let guard = lane_guard(ui, "x2", node, track_idx, lane_idx, target);
            let mut edit = x2;
            crate::right_panel::panel_ui::field_row(ui, t!("anchor.x2").as_ref(), |ui| {
                let resp = ui.add(
                    crate::ui_kit::compat::decimal_drag_value(&mut edit)
                        .range(-0.25..=0.0)
                        .speed(0.01)
                        .fixed_decimals(2),
                );
                crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.anchor.x2"));
                if resp.gained_focus() {
                    guard.gained(ui.ctx(), doc);
                }
                if resp.changed() && edit != x2 {
                    set_anchor_shape(
                        doc,
                        node,
                        track_idx,
                        lane_idx,
                        target,
                        tick,
                        SegmentShape::Curve {
                            x1,
                            y1,
                            x2: edit,
                            y2,
                        },
                    );
                }
                if resp.lost_focus() {
                    guard.lost(ui.ctx(), doc, t!("undo.edit_anchor_x2").as_ref());
                }
            });

            // Y2
            let guard = lane_guard(ui, "y2", node, track_idx, lane_idx, target);
            let mut edit = y2;
            crate::right_panel::panel_ui::field_row(ui, t!("anchor.y2").as_ref(), |ui| {
                let resp = ui.add(
                    crate::ui_kit::compat::decimal_drag_value(&mut edit)
                        .range(-0.5..=0.5)
                        .speed(0.01)
                        .fixed_decimals(2),
                );
                crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.anchor.y2"));
                if resp.gained_focus() {
                    guard.gained(ui.ctx(), doc);
                }
                if resp.changed() && edit != y2 {
                    set_anchor_shape(
                        doc,
                        node,
                        track_idx,
                        lane_idx,
                        target,
                        tick,
                        SegmentShape::Curve {
                            x1,
                            y1,
                            x2,
                            y2: edit,
                        },
                    );
                }
                if resp.lost_focus() {
                    guard.lost(ui.ctx(), doc, t!("undo.edit_anchor_y2").as_ref());
                }
            });
        });
    }

    let shape_desc = match shape {
        SegmentShape::Step => t!("anchor.shape_step_desc"),
        SegmentShape::Curve { .. } => {
            if shape.is_linear() {
                t!("anchor.shape_linear_desc")
            } else {
                t!("anchor.shape_bezier_desc")
            }
        }
    };
    ui.label(
        egui::RichText::new(shape_desc.as_ref())
            .size(crate::scaling::scaled_font(
                ui.ctx(),
                crate::theme::BODY_FONT,
            ))
            .color(crate::theme::text_secondary()),
    );

    ui.add_space(crate::theme::GAP);

    let clear_resp = crate::ui_kit::compat::flat_button(
        ui,
        egui::RichText::new(t!("common.clear_selection").as_ref()).size(
            crate::scaling::scaled_font(ui.ctx(), crate::theme::BODY_FONT),
        ),
    );
    crate::widgets::hint::hover(ui.ctx(), &clear_resp, t!("hint.anchor.clear"));
    if clear_resp.clicked() {
        *info_content = None;
    }
}

// ────────────────────────────────────────────────────────────────
// 工具函数
// ────────────────────────────────────────────────────────────────

fn cycle_anchor_edit(
    node: Option<ChannelId>,
    track_idx: u16,
    lane_idx: usize,
    target: &AutomationTarget,
    tick: u32,
) -> yinhe_types::AutomationEdit {
    match node {
        Some(node) => yinhe_types::AutomationEdit::NodeCycleShape {
            node,
            lane_idx,
            target: target.clone(),
            tick,
        },
        None => yinhe_types::AutomationEdit::CycleShape {
            track_idx,
            lane_idx,
            target: target.clone(),
            tick,
        },
    }
}

fn set_anchor_shape(
    doc: &mut Document,
    node: Option<ChannelId>,
    track_idx: u16,
    lane_idx: usize,
    target: &AutomationTarget,
    tick: u32,
    shape: SegmentShape,
) {
    match node {
        Some(node) => {
            doc.set_mixer_automation_shape(node, lane_idx, target, tick, shape);
        }
        None => {
            doc.set_automation_shape(track_idx as usize, lane_idx, target, tick, shape);
        }
    }
}
