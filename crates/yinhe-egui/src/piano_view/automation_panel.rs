use eframe::egui;
use rust_i18n::t;

pub use yinhe_types::AutomationEdit;
use yinhe_types::AutomationTarget;
use yinhe_types::time_format::format_tick_bar_beat_with_time_sig;

use crate::tool::Tool;

#[cfg(test)]
use crate::panel_state::{InfoContent, RightTab};
#[cfg(test)]
use yinhe_types::AutomationPanelView;

#[cfg(test)]
mod bench;
pub(crate) mod interaction;
pub(crate) mod velocity;

mod constants;
mod dispatch;
mod layout;
mod render;
mod scroll_zoom;
mod types;
mod value;
mod widgets;

pub(crate) use dispatch::dispatch_edit_interaction;

pub use constants::*;
pub use types::*;
use value::{min_value_zoom, panel_max_val, value_upper_bound};

/// Render all automation panels between the pianoroll content and the scrollbar.
///
/// The first panel sits flush against the content above. Each subsequent panel
/// has a `SPLIT_H` drag handle at its top edge.
///
/// Returns the total height consumed by all panels (including split handles
/// between them, but no leading handle for the first panel).
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub fn show_panels(
    ui: &mut egui::Ui,
    state: &mut PanelsState<'_>,
    data: &PanelsData<'_>,
    lay: PanelsLayout,
    cfg: PanelsCfg<'_>,
    edit: &mut PanelsEdit<'_>,
    edit_ctx: Option<&AutomationEditCtx<'_>>,
    pr_sel_rect: &yinhe_editor_core::edit_state::SelRectState,
    pr_track_selected: &std::collections::HashSet<u16>,
    paint_budget: &mut crate::paint_budget::SharedFrameBudget,
) -> PanelsOutput {
    let mut edits = Vec::new();
    let mut velocity_edits = Vec::new();
    let mut feedback = PanelPianorollFeedback::default();
    let mut all_drag_info: Option<(u32, f32)> = None;
    // 关闭动画期间 panels_visible_h 仍为正，继续绘制做高度过渡；
    // 高度归零（或没有面板）才真正跳过。
    if lay.panels_visible_h <= 0.0 || state.panels.is_empty() {
        publish_velocity_hover(ui.ctx(), None);
        return (0.0, edits, velocity_edits, feedback, None);
    }

    let active_tool = edit_ctx.map(|c| c.active_tool).unwrap_or(Tool::Select);
    let show_anchors = matches!(
        active_tool,
        Tool::Pencil | Tool::Select | Tool::SelectVertical
    );

    for panel in state.panels.iter_mut() {
        panel.sync_from_pianoroll(cfg.pianoroll_scroll_x, cfg.pianoroll_ppt, lay.combo_width);
    }

    // 底部中央的关闭按钮命中的面板索引（遍历结束后移除，避免边遍历边改）。
    let mut remove_panel: Option<usize> = None;

    layout::sync_renderer_count(state.renderers, state.panels, state.wgpu_state, 640, 200);

    let frame = layout::begin_frame(ui, state.panels, lay);
    let orig_heights = frame.orig_heights;
    let max_scroll = frame.max_scroll;
    let panels_area_rect = frame.panels_area_rect;
    let old_clip = frame.old_clip;
    let mut y_offset = frame.y_offset;
    let visible_top = frame.visible_top;
    let visible_bottom = frame.visible_bottom;

    for (i, panel) in state.panels.iter_mut().enumerate() {
        let handle_rect = egui::Rect::from_min_max(
            egui::pos2(lay.content_left, y_offset),
            egui::pos2(lay.content_rect_right, y_offset + SPLIT_H),
        );
        widgets::handle_split_drag(ui, panel, handle_rect, i);
        y_offset += SPLIT_H;

        let panel_h = orig_heights[i];
        let panel_top = y_offset;
        let panel_bottom = y_offset + panel_h;
        let panel_right = lay.content_rect_right - crate::widgets::scrollbar::SCROLLBAR_W;
        let panel_rect = egui::Rect::from_min_max(
            egui::pos2(lay.content_left, panel_top),
            egui::pos2(panel_right, panel_bottom),
        );

        let is_visible = panel_bottom >= visible_top && panel_top <= visible_bottom;
        if !is_visible {
            y_offset += panel_h;
            continue;
        }

        let grid_rect = egui::Rect::from_min_max(panel_rect.min, panel_rect.max);

        let ppp = ui.ctx().pixels_per_point();
        let gw = grid_rect.width() as u32;
        let gh = grid_rect.height() as u32;
        let gpw = (gw as f32 * ppp) as u32;
        let gph = (gh as f32 * ppp) as u32;

        let grid_area = egui::Rect::from_min_max(
            egui::pos2(panel_rect.min.x + lay.combo_width, panel_rect.min.y),
            egui::pos2(panel_rect.max.x, panel_rect.max.y),
        );
        let combo_area = egui::Rect::from_min_max(
            panel_rect.min,
            egui::pos2(panel_rect.min.x + lay.combo_width, panel_rect.max.y),
        );
        let upper_bound = value_upper_bound(panel);
        let mut max_val_f = panel_max_val(panel, data.tempo_lane);
        let zoom_min = min_value_zoom(max_val_f, upper_bound);

        if let Some(pos) = ui.input(|i| i.pointer.hover_pos()) {
            if grid_area.contains(pos) {
                let x_in_grid = f64::from(pos.x - grid_area.min.x);
                let raw_tick =
                    ((x_in_grid + panel.base.scroll_x) / panel.base.pixels_per_tick).max(0.0);
                let y_in_panel = (pos.y - panel_rect.min.y).clamp(0.0, panel_rect.height());
                let value = panel
                    .y_to_value(y_in_panel, max_val_f)
                    .clamp(0.0, max_val_f);
                let pos_str = match cfg.bar_line_data {
                    Some((ppq, num, den, events)) => {
                        format_tick_bar_beat_with_time_sig(raw_tick, ppq, events, num, den)
                    }
                    None => format!("{}", raw_tick as u32),
                };
                let val_str = if panel.show_velocity {
                    format!("{}", value.round() as i32)
                } else if panel.selected_target == AutomationTarget::Tempo {
                    format!("{:.2} BPM", value)
                } else {
                    yinhe_types::midi_value::format_target_value(&panel.selected_target, value)
                        .text()
                };
                let sel_text = if !panel.anchor_sel_rects.is_empty()
                    && let Some(sh) = cfg.sel_hint
                {
                    Some(t!("hint.sel_events", n = sh.count, span = &sh.span).to_string())
                } else {
                    None
                };
                feedback.status_hint = Some(if let Some(s) = sel_text {
                    s
                } else {
                    let value_info = format!("{} {}", pos_str, val_str);
                    format!("{} · {}", t!("hint.panel.pr_automation"), value_info)
                });
            } else if combo_area.contains(pos) {
                feedback.status_hint = Some(t!("hint.panel.pr_auto_combo").to_string());
            } else if panel_rect.contains(pos) {
                feedback.status_hint = None;
            }
        }
        scroll_zoom::handle_panel_scroll_zoom(
            ui,
            panel,
            grid_area,
            combo_area,
            panel_rect,
            max_val_f,
            zoom_min,
            max_scroll,
            &mut feedback,
        );

        if ui.input(|i| i.pointer.primary_pressed())
            && ui
                .input(|i| i.pointer.hover_pos())
                .is_some_and(|pos| panel_rect.contains(pos))
            && !crate::view_interaction::pointer_over_popup(ui.ctx())
        {
            crate::input_focus::request_editor_focus(
                ui.ctx(),
                crate::input_focus::ViewFocus::Automation,
                Some(crate::input_focus::AutomationFocus::Pr {
                    index: i,
                    target: panel.selected_target.clone(),
                }),
            );
        }
        let markers = state
            .renderers
            .get(i)
            .map(|(r, _)| r.velocity_markers())
            .unwrap_or(&[]);
        if !matches!(active_tool, Tool::Select | Tool::SelectVertical) {
            velocity::clear_marquee_gesture(ui, i);
        }
        let out = dispatch_edit_interaction(
            ui,
            grid_area,
            panel_rect,
            panel,
            max_val_f,
            data.automation_lanes,
            data.tempo_lane,
            data.midi,
            data.track_visible,
            edit_ctx,
            i,
            data.track_colors,
            edit.info_content,
            edit.right_tab,
            pr_sel_rect,
            pr_track_selected,
            data.track_locked,
            edit.selected,
            markers,
            cfg.revision,
            cfg.doc_id,
            edit.cursor_tick,
        );
        feedback.scroll_x_delta += out.auto_scroll_x;
        let velocity_commit = !out.velocity_edits.is_empty();
        edits.extend(out.automation_edits);
        velocity_edits.extend(out.velocity_edits);
        feedback.velocity_hover = out.velocity_hover;
        if let Some(note) = out.velocity_hover {
            feedback.status_hint = Some(super::status::format_note_hover(
                note.key,
                note.end_tick.saturating_sub(note.start_tick),
                note.velocity,
                note.id,
            ));
        }
        if out.anchor_drag.is_some() {
            all_drag_info = out.anchor_drag;
        }
        if let Some((_, v)) = out.anchor_drag {
            max_val_f = max_val_f.max(v);
        }
        let panel_ghost = out.ghost;
        let velocity_preview = out.preview;
        let marquee_rect = out.marquee_rect;
        if let Some(op) = out.sel_op {
            use interaction::{SelOp, apply_sel_rect_op, panel_lane};
            match op {
                SelOp::Set(rect_op) => {
                    let lane = if panel.show_velocity {
                        None
                    } else {
                        panel_lane(panel, data.automation_lanes, Some(data.tempo_lane))
                    };
                    apply_sel_rect_op(panel, rect_op, lane);
                }
                SelOp::ToggleMember(id) | SelOp::AddMember(id) => {
                    let lane = if panel.show_velocity {
                        None
                    } else {
                        panel_lane(panel, data.automation_lanes, Some(data.tempo_lane))
                    };
                    interaction::apply_member_op(
                        panel,
                        lane,
                        id,
                        matches!(op, SelOp::AddMember(_)),
                    );
                }
                SelOp::Clear => {
                    panel.clear_anchor_selection();
                    panel.dirty = true;
                }
                SelOp::ClearNoteSelection => {
                    edit.selected.clear_rects();
                }
            }
        }

        if gw > 0
            && gh > 0
            && let Some((renderer, render_ctx)) = state.renderers.get_mut(i)
        {
            render::render_panel_content(
                ui,
                renderer,
                render_ctx,
                panel,
                grid_rect,
                gpw,
                gph,
                data.render_lanes,
                data.tempo_lane,
                data.midi,
                data.track_visible,
                pr_track_selected,
                data.track_colors,
                cfg.min_border_width,
                show_anchors,
                max_val_f,
                panel_ghost,
                cfg.revision,
                cfg.doc_id,
                cfg.velocity_data_key,
                i,
                lay.combo_width,
                Some(&*edit.selected),
                cfg.exclude_table,
                cfg.exclude_mask,
                paint_budget,
                velocity_preview.as_ref(),
                velocity_commit,
            );
            render::draw_panel_overlay(
                ui,
                panel,
                panel_rect,
                grid_area,
                max_val_f,
                i,
                &PanelOverlayData { marquee_rect },
            );
        }

        let vsb_rect = egui::Rect::from_min_max(
            egui::pos2(panel_right, panel_top),
            egui::pos2(lay.content_rect_right, panel_bottom),
        );
        ui.push_id(format!("auto_vscroll_{}", i), |ui| {
            crate::widgets::scrollbar::show_vertical_value(
                ui,
                vsb_rect,
                panel.panel_height,
                &mut panel.value_scroll,
                &mut panel.value_zoom,
                upper_bound,
                zoom_min,
                8.0,
                &mut panel.dirty,
            );
        });
        if crate::view_interaction::pointer_hits(ui, vsb_rect) {
            crate::widgets::hint::set(ui.ctx(), t!("hint.pr.auto_vscroll"));
        }

        let combo_rect = egui::Rect::from_min_max(
            panel_rect.min,
            egui::pos2(panel_rect.min.x + lay.combo_width, panel_rect.max.y),
        );
        // combo 列第二个按钮：锚点插值形状（Step / 线性 / 缓动预设）。
        // 有选中锚点时只改选中，否则改整条 lane。
        // 面板寻址只认 (active_track, target)：lane 增删后索引会漂移，
        // 不能沿用上一帧缓存的 lane_index。
        let lane_pos = if panel.show_velocity
            || panel.selected_target == yinhe_types::AutomationTarget::Tempo
        {
            None
        } else {
            yinhe_types::AutomationLane::index_by_target(
                data.automation_lanes,
                &panel.selected_target,
            )
        };
        let lane = if panel.show_velocity {
            None
        } else if panel.selected_target == yinhe_types::AutomationTarget::Tempo {
            Some(data.tempo_lane)
        } else {
            lane_pos.and_then(|i| data.automation_lanes.get(i))
        };
        if let Some(shape_edits) = widgets::show_target_combo(
            ui,
            panel,
            combo_rect,
            panels_area_rect,
            cfg.editing_is_conductor,
            data.write_channel,
            lane,
        ) {
            let is_tempo = panel.selected_target == yinhe_types::AutomationTarget::Tempo;
            let track_idx = if is_tempo {
                0
            } else {
                edit_ctx.and_then(|c| c.active_track).unwrap_or(0)
            };
            let lane_idx = if is_tempo { Some(0) } else { lane_pos };
            // 找不到 lane（刚被删除）时不再写编辑，避免落到过期下标。
            if let Some(lane_idx) = lane_idx {
                for (tick, shape) in shape_edits {
                    edits.push(AutomationEdit::SetShape {
                        track_idx,
                        lane_idx,
                        target: panel.selected_target.clone(),
                        tick,
                        shape,
                    });
                }
            }
        }

        render::draw_value_labels(ui, panel, panel_rect, lay.combo_width, max_val_f);

        if widgets::show_panel_close(ui, combo_rect, i) {
            remove_panel = Some(i);
        }

        y_offset += panel_h;
    }

    if let Some(remove_i) = remove_panel {
        remove_panel_and_sync(state.panels, state.show_panels, remove_i);
    }

    ui.set_clip_rect(old_clip);

    // AM 命中暂存到 ctx：PR 的 GPU 高亮层下一帧读取（命中变化时主动请求重绘，
    // 帧内保持同一份命中，不让悬停高亮肉眼可见地滞后）。
    publish_velocity_hover(ui.ctx(), feedback.velocity_hover);

    (
        lay.panels_visible_h,
        edits,
        velocity_edits,
        feedback,
        all_drag_info,
    )
}

/// 发布 AM 力度 marker 命中的 PR 音符（变化时请求下一帧重绘以刷新 GPU 高亮层）。
fn publish_velocity_hover(ctx: &egui::Context, hover: Option<VelocityHoverNote>) {
    let id = egui::Id::unique("yinhe_am_velocity_hover");
    let changed = ctx.data_mut(|d| {
        let old = d.get_temp::<Option<VelocityHoverNote>>(id);
        if old != Some(hover) {
            d.insert_temp(id, hover);
            true
        } else {
            false
        }
    });
    if changed {
        ctx.request_repaint();
    }
}

/// 移除被叉掉的面板；最后一个面板消失时自动把整个自动化区视为关闭，
/// 下次打开时由 `set_automation_panels(true)` 补全新默认面板。
fn remove_panel_and_sync(
    panels: &mut Vec<yinhe_types::AutomationPanelView>,
    show_panels: &mut bool,
    index: usize,
) {
    if index < panels.len() {
        panels.remove(index);
    }
    if panels.is_empty() {
        *show_panels = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_editor_core::quantize::QuantizePreset;
    use yinhe_types::{AutomationEvent, AutomationLane, AutomationTarget, SegmentShape};

    /// 测试用面板：Tempo target、1px/tick、面板高 80px、无滚动、无缩放。
    fn tempo_panel() -> AutomationPanelView {
        AutomationPanelView {
            selected_target: AutomationTarget::Tempo,
            show_velocity: false,
            panel_height: 80.0,
            value_zoom: 1.0,
            value_scroll: 0.0,
            base: yinhe_types::TimelineViewBase {
                pixels_per_tick: 1.0,
                scroll_x: 0.0,
                scroll_y: 0.0,
                left_panel_width: 0.0,
                dirty: true,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            ..Default::default()
        }
    }

    fn tempo_lane(events: Vec<(u32, f32)>) -> AutomationLane {
        AutomationLane {
            target: AutomationTarget::Tempo,
            track: 0,
            events: events
                .into_iter()
                .map(|(tick, value)| AutomationEvent {
                    id: 0,
                    tick,
                    value,
                    shape: SegmentShape::Step,
                })
                .collect(),
        }
    }

    fn panel_rect() -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 80.0))
    }

    fn press_event(pos: egui::Pos2) -> egui::RawInput {
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::PointerMoved(pos));
        raw.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        });
        raw
    }

    fn drag_event(pos: egui::Pos2) -> egui::RawInput {
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::PointerMoved(pos));
        raw
    }

    fn release_event(pos: egui::Pos2) -> egui::RawInput {
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::PointerMoved(pos));
        raw.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        });
        raw
    }

    /// 跑一帧 dispatch_edit_interaction（Tempo 面板），返回 automation_edits。
    fn run_dispatch(
        ctx: &egui::Context,
        raw: egui::RawInput,
        panel: &mut AutomationPanelView,
        lane: &AutomationLane,
        active_track: Option<u16>,
        can_edit_tempo: bool,
    ) -> Vec<AutomationEdit> {
        let mut edits = Vec::new();
        ctx.run_ui(raw, |ui| {
            let edit_ctx = AutomationEditCtx {
                active_tool: Tool::Pencil,
                active_track,
                can_edit_tempo,
                // 1/16 音符网格：interval = 480*4/16 = 120 tick。
                quantize: QuantizePreset::Fraction(1, 16),
                ppq: 480,
                bar_line_data: None,
            };
            let mut info: Option<InfoContent> = None;
            let mut right_tab: Option<RightTab> = None;
            let pr_sel = yinhe_editor_core::edit_state::SelRectState::default();
            let pr_tracks = std::collections::HashSet::new();
            let mut selected = yinhe_core::Selection::default();
            let mut cursor_tick = None;
            edits = dispatch_edit_interaction(
                ui,
                panel_rect(),
                panel_rect(),
                panel,
                panel_max_val(panel, lane),
                &[],
                lane,
                None,
                &[true],
                Some(&edit_ctx),
                0,
                &[[0.8, 0.8, 0.8, 1.0]],
                &mut info,
                &mut right_tab,
                &pr_sel,
                &pr_tracks,
                &[],
                &mut selected,
                &[],
                0,
                0,
                &mut cursor_tick,
            )
            .automation_edits;
        })
        .textures_delta
        .clear();
        edits
    }

    /// 无音轨选择时 AM 只读：Tempo 也不得拖拽提交；选中可编辑主轨后 Tempo 可编辑。
    #[test]
    fn tempo_requires_track_selection_but_master_track_allows_tempo() {
        let ctx = egui::Context::default();
        let mut panel = tempo_panel();
        let lane = tempo_lane(vec![(0, 120.0)]);
        // 锚点 (tick=0, value=120) 位于面板顶部。
        let anchor = egui::pos2(0.0, 0.0);
        // 拖到面板上方 20px、tick 120（1/16 音符量化点）。
        let above = egui::pos2(120.0, -20.0);

        let _ = run_dispatch(&ctx, press_event(anchor), &mut panel, &lane, None, false);
        let _ = run_dispatch(&ctx, drag_event(above), &mut panel, &lane, None, false);
        let edits = run_dispatch(&ctx, release_event(above), &mut panel, &lane, None, false);
        assert!(edits.is_empty(), "未选择音轨时 AM 应只读");

        // Master 选中：没有 active_track，但允许 Tempo。
        let _ = run_dispatch(&ctx, press_event(anchor), &mut panel, &lane, None, true);
        let _ = run_dispatch(&ctx, drag_event(above), &mut panel, &lane, None, true);
        let edits = run_dispatch(&ctx, release_event(above), &mut panel, &lane, None, true);
        let move_edit = edits
            .iter()
            .find(|e| matches!(e, AutomationEdit::Move { .. }))
            .expect("Master 选中时 Tempo 应提交 Move");
        match move_edit {
            AutomationEdit::Move { new_value, .. } => {
                assert_eq!(*new_value, 150.0, "BPM 应突破显示上限 120");
            }
            _ => unreachable!(),
        }
    }
    /// 最后一个面板被叉掉后自动视为关闭；再次打开由调用方补新默认面板。
    #[test]
    fn closing_last_panel_turns_automation_area_off() {
        let mut panels = vec![AutomationPanelView::default()];
        let mut show = true;
        remove_panel_and_sync(&mut panels, &mut show, 0);
        assert!(panels.is_empty());
        assert!(!show, "最后一个面板关闭后 show_panels 应自动为 false");
    }
    /// 真实 dispatch 链路集成：AM 空白拖动框选经过 dispatch_edit_interaction、
    /// 力度交互、共享 Selection 更新，并产出可被渲染层消费的选中圆点/排除表。
    #[test]
    fn velocity_marquee_dispatch_updates_shared_selection_and_render_inputs() {
        use std::sync::Arc;
        use yinhe_core::{NoteEvent, TrackData, YinModel};
        let ctx = egui::Context::default();
        let mut panel = tempo_panel();
        panel.show_velocity = true;
        let mut model = YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        model.load_track_notes(vec![vec![
            NoteEvent {
                id: 0,
                start_tick: 100,
                end_tick: 150,
                key: 60,
                velocity: 30,
            },
            NoteEvent {
                id: 0,
                start_tick: 100,
                end_tick: 150,
                key: 70,
                velocity: 30,
            },
        ]]);
        model.rebuild();
        let ids = [model.notes[60][0].id, model.notes[70][0].id];
        let lane = tempo_lane(vec![]);
        let grid = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 80.0));
        let start = egui::pos2(80.0, 40.0);
        let end = egui::pos2(120.0, 60.0);
        let mut selected = yinhe_core::Selection::default();
        let pr_sel = yinhe_editor_core::edit_state::SelRectState::default();
        let pr_tracks = std::collections::HashSet::new();
        let mut cursor = None;
        let mut run = |events: Vec<egui::Event>,
                       panel: &mut AutomationPanelView,
                       selected: &mut yinhe_core::Selection| {
            let raw = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut out = None;
            let mut ui_out = ctx.run_ui(raw, |ui| {
                let edit_ctx = AutomationEditCtx {
                    active_tool: Tool::Select,
                    active_track: Some(0),
                    can_edit_tempo: false,
                    quantize: QuantizePreset::Fraction(1, 16),
                    ppq: 480,
                    bar_line_data: None,
                };
                let mut info: Option<InfoContent> = None;
                let mut right_tab: Option<RightTab> = None;
                out = Some(dispatch_edit_interaction(
                    ui,
                    grid,
                    grid,
                    panel,
                    127.0,
                    &[],
                    &lane,
                    Some(&model),
                    &[true; 4],
                    Some(&edit_ctx),
                    0,
                    &[[0.8, 0.8, 0.8, 1.0]],
                    &mut info,
                    &mut right_tab,
                    &pr_sel,
                    &pr_tracks,
                    &[],
                    selected,
                    &[],
                    7,
                    17,
                    &mut cursor,
                ));
            });
            ui_out.textures_delta.clear();
            out.unwrap()
        };
        let press = vec![
            egui::Event::PointerMoved(start),
            egui::Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
        ];
        let press_out = run(press, &mut panel, &mut selected);
        assert!(!selected.has_explicit_members());
        assert!(press_out.marquee_rect.is_none());
        let drag_out = run(
            vec![egui::Event::PointerMoved(end)],
            &mut panel,
            &mut selected,
        );
        let marquee = drag_out.marquee_rect.expect("真实 dispatch 应输出实时选框");
        assert_eq!(marquee.min.x, 80.0);
        assert_eq!(marquee.max.x, 120.0);
        assert!(!selected.has_explicit_members(), "手势中不物化成员");
        let release_out = run(
            vec![
                egui::Event::PointerMoved(end),
                egui::Event::PointerButton {
                    pos: end,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                },
            ],
            &mut panel,
            &mut selected,
        );
        assert!(
            release_out.velocity_edits.is_empty(),
            "框选不得修改 MIDI 力度"
        );
        assert!(release_out.automation_edits.is_empty());
        assert_eq!(selected.explicit_member_count(), Some(2));
        assert!(selected.members_contains(ids[0]));
        assert!(selected.members_contains(ids[1]));
        // 渲染反馈：排除表不含成员、选中层能产出两个选中圆点。
        let exclude = yinhe_core::build_selection_exclude_set(&model, &selected);
        assert!(exclude.is_empty());
        let mut bars = Vec::new();
        yinhe_wgpu::build_selected_velocity_bars(
            &mut bars, 800.0, &model, &panel, &[true; 4], &selected,
        );
        let dots: Vec<_> = bars
            .iter()
            .filter(|b| b.reserved & 4 != 0 && b.key() != 0)
            .collect();
        assert_eq!(dots.len(), 2);
        assert!(dots.iter().any(|b| b.key() == 60));
        assert!(dots.iter().any(|b| b.key() == 70));
    }
}
