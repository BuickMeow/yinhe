//! AM 铅笔与选择工具共用的双击事务。
//!
//! 双击统一：立即结束按下态残留拖拽 → 命中锚点则删除 → 未命中控制点时
//! 在线段插点（保留原形状）或空白处新增默认形状锚点。工具特有的单击、拖动、
//! 释放与选区语义留在各自处理函数，不额外保存手势状态。

use super::InteractionCtx;
use super::drag::AutoDrag;
use super::hit_test::{hit_control_point_on_lane, hit_line_on_lane};
use super::push_line_insertion;
use yinhe_types::AutomationEdit;

/// 若当前帧是网格内双击，执行共享事务并返回 `true`（调用方应消费手势）。
pub(crate) fn handle_double_click(
    ctx: &mut InteractionCtx<'_>,
    edits: &mut Vec<AutomationEdit>,
) -> bool {
    if !(ctx.pointer_double_clicked && ctx.in_grid) {
        return false;
    }
    // 双击立即结束任何按下态残留拖拽，避免加点后线段仍粘在鼠标上。
    ctx.egui_ctx.data_mut(|d| {
        d.remove::<AutoDrag>(ctx.drag_id);
        d.remove::<(i64, f32)>(ctx.move_offset_id);
    });
    if let Some((_, tick)) = ctx.hit_anchor {
        if let Some(lidx) = ctx.lane_idx {
            edits.push(AutomationEdit::Delete {
                track_idx: ctx.track_idx,
                lane_idx: lidx,
                target: ctx.target.clone(),
                tick,
            });
        }
    } else if let Some((p, tick, mouse_value)) = ctx.mouse_info {
        // 双击帧可能带有第二次按下产生的控制柄拖拽状态，旧的预计算
        // hit_ctrl 因 drag_state 限制会漏判；清理后重新确认控制柄命中，
        // 避免双击控制柄误当成空白插点。
        let on_control = ctx.hit_ctrl.is_some()
            || ctx.lane.is_some_and(|l| {
                hit_control_point_on_lane(
                    l,
                    p,
                    ctx.ppu,
                    ctx.scroll_x,
                    ctx.grid_area,
                    ctx.panel_rect,
                    ctx.panel,
                    ctx.max_val,
                )
                .is_some()
            });
        if !on_control {
            let inserted = ctx
                .lane
                .filter(|l| {
                    hit_line_on_lane(
                        l,
                        tick,
                        mouse_value,
                        ctx.ppu,
                        ctx.scroll_x,
                        ctx.grid_area.min.x,
                        ctx.panel_rect.min.y,
                        ctx.panel,
                        ctx.max_val,
                    )
                })
                .and_then(|l| {
                    push_line_insertion(edits, ctx.lane_idx, ctx.track_idx, &ctx.target, l, tick)
                });
            if inserted.is_none() {
                edits.push(AutomationEdit::Add {
                    track_idx: ctx.track_idx,
                    target: ctx.target.clone(),
                    tick,
                    value: mouse_value.clamp(0.0, ctx.value_cap),
                    shape: ctx.target.default_shape(),
                });
            }
        }
    }
    true
}
