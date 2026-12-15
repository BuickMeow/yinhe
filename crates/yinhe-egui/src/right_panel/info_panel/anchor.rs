//! 自动化锚点信息面板。
//!
//! 显示选中锚点的 Tick / Value / Shape / X1 / Y1 / X2 / Y2 编辑器，
//! 并通过 [`LaneUndoGuard`] 统一管理 DragValue 的 focus/before/after undo 模式。

use eframe::egui;

use yinhe_editor_core::document::Document;
use yinhe_editor_core::history::EditSnapshot;
use yinhe_types::{AutomationEvent, AutomationTarget, ChannelId, SegmentShape};

use rust_i18n::t;

use crate::right_panel::automation_undo::{
    push_automation_actions, push_automation_undo, push_node_automation_undo, snapshot_lane_events,
    snapshot_node_lane_events,
};

use super::InfoContent;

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
    crate::right_panel::region_hint(ui, t!("hint.panel.anchor"));
    // 值编辑器在显示空间工作：上限按 target 换算（Tempo 用理论边界）。
    let max_val = crate::piano_view::automation_panel::display_max_or_bound(target);

    ui.add_space(4.0);

    // ── 目标、Tick、Value（同一字段卡片） ──
    crate::right_panel::panel_ui::row_card(ui, |ui| {
        crate::right_panel::panel_ui::value_row(ui, t!("anchor.target"), target.display_name());

        // ── Tick ──
        let guard = lane_guard(ui, "tick", node, track_idx, lane_idx, target);
        let mut edit_tick = tick as f64;
        crate::right_panel::panel_ui::field_row(ui, t!("anchor.tick").as_ref(), |ui| {
            let resp = ui.add(
                crate::widgets::numeric_input::decimal_drag_value(&mut edit_tick)
                    .range(0..=u32::MAX as i64)
                    .speed(1.0),
            );
            crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.anchor.tick"));
            if resp.gained_focus() {
                guard.gained(ui, doc);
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
                guard.lost(ui, doc, t!("undo.edit_anchor_tick").as_ref());
            }
        });

        // ── Value ──
        let guard = lane_guard(ui, "val", node, track_idx, lane_idx, target);
        let mut edit_value = target.to_display_value(value) as f64;
        crate::right_panel::panel_ui::field_row(ui, t!("anchor.value").as_ref(), |ui| {
            let resp = ui.add(
                crate::widgets::numeric_input::decimal_drag_value(&mut edit_value)
                    .range(0.0..=max_val as f64)
                    .speed(1.0),
            );
            crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.anchor.value"));
            if resp.gained_focus() {
                guard.gained(ui, doc);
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
                guard.lost(ui, doc, t!("undo.edit_anchor_value").as_ref());
            }
        });
    });
    ui.add_space(crate::theme::GAP);

    // ── Shape（离散/曲线切换） ──
    crate::right_panel::panel_ui::row_card(ui, |ui| {
        crate::right_panel::panel_ui::field_row(ui, t!("anchor.shape").as_ref(), |ui| {
            let is_step = matches!(shape, SegmentShape::Step);
            let mut discrete = is_step;
            let resp = crate::widgets::checkbox::checkbox(
                ui,
                &mut discrete,
                t!("anchor.discrete").as_ref(),
            );
            crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.anchor.discrete"));
            if resp.changed() {
                let before = doc.capture_snapshot();
                let actions = doc.apply_automation_edits(vec![cycle_anchor_edit(
                    node, track_idx, lane_idx, target, tick,
                )]);
                push_automation_actions(
                    doc,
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
                    crate::widgets::numeric_input::decimal_drag_value(&mut edit)
                        .range(0.0..=0.25)
                        .speed(0.01)
                        .fixed_decimals(2),
                );
                crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.anchor.x1"));
                if resp.gained_focus() {
                    guard.gained(ui, doc);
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
                    guard.lost(ui, doc, t!("undo.edit_anchor_x1").as_ref());
                }
            });

            // Y1
            let guard = lane_guard(ui, "y1", node, track_idx, lane_idx, target);
            let mut edit = y1;
            crate::right_panel::panel_ui::field_row(ui, t!("anchor.y1").as_ref(), |ui| {
                let resp = ui.add(
                    crate::widgets::numeric_input::decimal_drag_value(&mut edit)
                        .range(-0.5..=0.5)
                        .speed(0.01)
                        .fixed_decimals(2),
                );
                crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.anchor.y1"));
                if resp.gained_focus() {
                    guard.gained(ui, doc);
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
                    guard.lost(ui, doc, t!("undo.edit_anchor_y1").as_ref());
                }
            });

            // X2
            let guard = lane_guard(ui, "x2", node, track_idx, lane_idx, target);
            let mut edit = x2;
            crate::right_panel::panel_ui::field_row(ui, t!("anchor.x2").as_ref(), |ui| {
                let resp = ui.add(
                    crate::widgets::numeric_input::decimal_drag_value(&mut edit)
                        .range(-0.25..=0.0)
                        .speed(0.01)
                        .fixed_decimals(2),
                );
                crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.anchor.x2"));
                if resp.gained_focus() {
                    guard.gained(ui, doc);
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
                    guard.lost(ui, doc, t!("undo.edit_anchor_x2").as_ref());
                }
            });

            // Y2
            let guard = lane_guard(ui, "y2", node, track_idx, lane_idx, target);
            let mut edit = y2;
            crate::right_panel::panel_ui::field_row(ui, t!("anchor.y2").as_ref(), |ui| {
                let resp = ui.add(
                    crate::widgets::numeric_input::decimal_drag_value(&mut edit)
                        .range(-0.5..=0.5)
                        .speed(0.01)
                        .fixed_decimals(2),
                );
                crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.anchor.y2"));
                if resp.gained_focus() {
                    guard.gained(ui, doc);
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
                    guard.lost(ui, doc, t!("undo.edit_anchor_y2").as_ref());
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

    let clear_resp = crate::widgets::flat::flat_button(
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

fn lane_guard(
    ui: &egui::Ui,
    key: &str,
    node: Option<ChannelId>,
    track_idx: u16,
    lane_idx: usize,
    target: &AutomationTarget,
) -> LaneUndoGuard {
    LaneUndoGuard::new(ui, key, node, track_idx, lane_idx, target)
}

fn move_anchor_edit(
    node: Option<ChannelId>,
    track_idx: u16,
    lane_idx: usize,
    target: &AutomationTarget,
    old_tick: u32,
    new_tick: u32,
    new_value: f32,
) -> yinhe_types::AutomationEdit {
    match node {
        Some(node) => yinhe_types::AutomationEdit::NodeMove {
            node,
            lane_idx,
            target: target.clone(),
            old_tick,
            new_tick,
            new_value,
        },
        None => yinhe_types::AutomationEdit::Move {
            track_idx,
            lane_idx,
            target: target.clone(),
            old_tick,
            new_tick,
            new_value,
        },
    }
}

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

/// DragValue 的 lane undo guard。
///
/// 统一管理自动化锚点编辑器的 focus/before/after undo 模式：
/// - [`LaneUndoGuard::gained`] 在 `resp.gained_focus()` 时调用，记录 lane events 快照
///   + 界面状态快照（`EditSnapshot`）
/// - [`LaneUndoGuard::lost`] 在 `resp.lost_focus()` 时调用，比较 after 与 before，
///   差异时 push undo entry
///
/// 消除了 Tick / Value / X1 / Y1 / X2 / Y2 六处重复的 undo 样板代码。
struct LaneUndoGuard {
    focus_id: egui::Id,
    before_id: egui::Id,
    snapshot_id: egui::Id,
    track_idx: u16,
    lane_idx: usize,
    target: AutomationTarget,
    node: Option<ChannelId>,
}

impl LaneUndoGuard {
    fn new(
        ui: &egui::Ui,
        key: &str,
        node: Option<ChannelId>,
        track_idx: u16,
        lane_idx: usize,
        target: &AutomationTarget,
    ) -> Self {
        Self {
            focus_id: ui.scope_id().with(key).with("focus"),
            before_id: ui.scope_id().with(key).with("before"),
            snapshot_id: ui.scope_id().with(key).with("snap"),
            track_idx,
            lane_idx,
            target: target.clone(),
            node,
        }
    }

    /// 在 DragValue gained_focus 时调用：记录当前 lane events 快照 + 界面状态快照。
    fn gained(&self, ui: &egui::Ui, doc: &Document) {
        let before = match self.node {
            Some(node) => snapshot_node_lane_events(doc, node, self.lane_idx, &self.target),
            None => snapshot_lane_events(doc, self.track_idx, self.lane_idx, &self.target),
        };
        let snapshot = doc.capture_snapshot();
        ui.ctx().data_mut(|d| {
            d.insert_temp(self.before_id, before);
            d.insert_temp(self.snapshot_id, snapshot);
            d.insert_temp(self.focus_id, true);
        });
    }

    /// 在 DragValue lost_focus 时调用：比较 after 与 before，差异时 push undo。
    fn lost(&self, ui: &egui::Ui, doc: &mut Document, label: &str) {
        let before = ui
            .ctx()
            .data(|d| d.get_temp::<Vec<AutomationEvent>>(self.before_id));
        if let Some(before) = before {
            let snapshot = ui
                .ctx()
                .data(|d| d.get_temp::<EditSnapshot>(self.snapshot_id));
            if let Some(snapshot) = snapshot {
                if let Some(node) = self.node {
                    let after = snapshot_node_lane_events(doc, node, self.lane_idx, &self.target);
                    push_node_automation_undo(
                        doc,
                        node,
                        self.lane_idx,
                        &self.target,
                        before,
                        after,
                        label,
                        snapshot,
                    );
                } else {
                    let after =
                        snapshot_lane_events(doc, self.track_idx, self.lane_idx, &self.target);
                    push_automation_undo(
                        doc,
                        self.track_idx,
                        self.lane_idx,
                        &self.target,
                        before,
                        after,
                        label,
                        snapshot,
                    );
                }
            }
        }
        ui.ctx().data_mut(|d| {
            d.remove::<Vec<AutomationEvent>>(self.before_id);
            d.remove::<EditSnapshot>(self.snapshot_id);
            d.remove::<bool>(self.focus_id);
        });
    }
}
