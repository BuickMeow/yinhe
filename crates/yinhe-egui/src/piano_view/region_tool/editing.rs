//! MIRINAE 区域工具主交互帧：状态分发、键盘、指针手势与草稿历史。

use std::mem;

use eframe::egui;
use yinhe_core::YinModel;
use yinhe_editor_core::edit_state::{RegionCreateDefaults, RegionEditorState};
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_editor_core::region::{Anchor, Contour, Region};
use yinhe_editor_core::region_draft::RegionDraft;
use yinhe_editor_core::region_edit::{EdgeLink, insert_anchor_linked};
use yinhe_types::{HiddenNoteEntry, PianoRollView, RegionId, TimeSigEvent};

use crate::piano_view::drag;
use crate::piano_view::types::PianoViewEvent;

use super::CLOSE_HIT_PX;
use super::geometry::{free_point, point_px, snapped_point};
use super::gesture::{finalize_release, update_drag};
use super::hit::{convert_anchor, hit_test};
use super::link::{
    emit_region_create, emit_region_update, find_permanent_region, fixed_target_valid,
    reconcile_anchor_edit, reconcile_segment_edit, valid_write_track,
};
use super::preview::preview_ghosts;
use super::state::{
    ActiveDrag, HoverKind, RegionDrag, RegionHit, RegionMemory, load_mem, save_mem,
};

fn quick_gate_ticks(quantize: QuantizePreset, ppq: u32) -> f64 {
    let interval = quantize.tick_interval(ppq);
    let gate = if interval > 0 {
        interval
    } else {
        (ppq.max(1) / 4).max(1)
    };
    f64::from(gate)
}

fn region_step(ppq: u32) -> f64 {
    (f64::from(ppq.max(1)) / 16.0).max(0.5)
}

fn anchor_count(region: &Option<Region>) -> usize {
    region
        .as_ref()
        .and_then(Region::primary_contour)
        .map_or(0, |c| c.anchors.len())
}

fn validate_mem(mem: &mut RegionMemory, region: &Option<Region>, drawing: bool) {
    let n = anchor_count(region);
    if !drawing && n == 0 {
        if !matches!(
            mem.drag.as_ref().map(|d| &d.kind),
            Some(RegionDrag::Quick { .. })
        ) {
            mem.drag = None;
        }
        mem.selected_anchor = None;
        mem.active_edge = None;
        mem.hover = None;
        return;
    }
    if mem.selected_anchor.is_some_and(|i| i >= n) {
        mem.selected_anchor = None;
    }
    if mem.active_edge.is_some_and(|e| n < 2 || e >= n) {
        mem.active_edge = None;
    }
}

fn draft_target_valid(
    draft: &RegionDraft,
    doc_id: u64,
    ppq: u32,
    model: Option<&YinModel>,
    track_visible: &[bool],
    track_locked: &[bool],
) -> bool {
    fixed_target_valid(
        draft.doc_id,
        doc_id,
        draft.track,
        draft.ppq,
        ppq,
        model,
        track_visible,
        track_locked,
    )
}

/// 尝试把有效草稿闭合提交为永久区域。提交成功前不清空草稿/绘制状态；
/// 由 App 的 RegionCreate 成功路径清除草稿，失败时草稿仍可继续编辑。
#[allow(clippy::too_many_arguments)]
fn try_submit_draft(
    draft: &mut Option<RegionDraft>,
    doc_id: u64,
    ppq: u32,
    model: Option<&YinModel>,
    track_visible: &[bool],
    track_locked: &[bool],
    out_event: &mut Option<PianoViewEvent>,
) -> bool {
    let Some(d) = draft.as_mut() else {
        return false;
    };
    if !draft_target_valid(d, doc_id, ppq, model, track_visible, track_locked) {
        return false;
    }
    let Some(closed) = d.closed_geometry() else {
        return false;
    };
    let links = d.links().to_vec();
    emit_region_create(out_event, d.track, d.velocity, &closed, &links);
    // 立即闭合预览；提交失败时 App 会 reopen，成功则清除草稿。
    d.set_preview(closed, links);
    true
}

fn record_draft_change(
    draft: &mut Option<RegionDraft>,
    region: &Option<Region>,
    links: &[EdgeLink],
) {
    if let Some(d) = draft.as_mut() {
        d.apply_change(region.clone().unwrap_or_default(), links.to_vec());
    }
}

fn sync_from_draft(
    draft: &Option<RegionDraft>,
    region: &mut Option<Region>,
    links: &mut Vec<EdgeLink>,
) {
    if let Some(d) = draft.as_ref() {
        *region = Some(d.geometry().clone());
        *links = d.links().to_vec();
    }
}

fn active_track_velocity(
    draft: &Option<RegionDraft>,
    active_region_id: Option<RegionId>,
    model: Option<&YinModel>,
    write_velocity: u8,
) -> (u16, u8) {
    if let Some(d) = draft.as_ref() {
        return (d.track, d.velocity);
    }
    if let Some(r) = active_region_id.and_then(|id| model.and_then(|m| m.region(id))) {
        return (r.track, r.velocity);
    }
    (0, write_velocity)
}

/// 每帧交互：编辑 `region`（None 表示无区域）。兼容旧调用，新建参数用默认值。
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn frame(
    ui: &mut egui::Ui,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
    view: &mut PianoRollView,
    region: &mut Option<Region>,
    region_links: &mut Vec<EdgeLink>,
    active_region_id: &mut Option<RegionId>,
    draft: &mut Option<RegionDraft>,
    model: Option<&YinModel>,
    track_visible: &[bool],
    track_locked: &[bool],
    write_velocity: u8,
    doc_id: u64,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    total_ticks: f64,
    write_track: Option<u16>,
    out_event: &mut Option<PianoViewEvent>,
) -> (Vec<(u32, u32, u8, u16, u8)>, Vec<HiddenNoteEntry>) {
    frame_with_defaults(
        ui,
        content_rect,
        music_rect,
        view,
        region,
        region_links,
        active_region_id,
        draft,
        model,
        track_visible,
        track_locked,
        write_velocity,
        doc_id,
        quantize,
        ppq,
        bar_line_data,
        total_ticks,
        write_track,
        &RegionCreateDefaults::default(),
        out_event,
    )
}

/// 每帧交互（带新建区域默认参数；草稿首笔固定默认网格与力度渐变）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn frame_with_defaults(
    ui: &mut egui::Ui,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
    view: &mut PianoRollView,
    region: &mut Option<Region>,
    region_links: &mut Vec<EdgeLink>,
    active_region_id: &mut Option<RegionId>,
    draft: &mut Option<RegionDraft>,
    model: Option<&YinModel>,
    track_visible: &[bool],
    track_locked: &[bool],
    write_velocity: u8,
    doc_id: u64,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    total_ticks: f64,
    write_track: Option<u16>,
    region_create_defaults: &RegionCreateDefaults,
    out_event: &mut Option<PianoViewEvent>,
) -> (Vec<(u32, u32, u8, u16, u8)>, Vec<HiddenNoteEntry>) {
    let mut mem = load_mem(ui);
    if mem.doc_id != doc_id {
        // 切换文档：丢弃瞬态拖动，但每文档草稿保存在 draft 中继续可用。
        mem = RegionMemory {
            doc_id,
            ..Default::default()
        };
    }
    // 文档/PPQ 不匹配的草稿绝不允许写入当前文档。
    if let Some(d) = draft.as_ref()
        && (d.doc_id != doc_id || d.ppq != ppq)
    {
        *draft = None;
        *region = None;
        region_links.clear();
    }
    if draft.is_some() {
        *active_region_id = None;
        if mem.drag.is_none() {
            sync_from_draft(draft, region, region_links);
        }
    }
    let drawing = draft.is_some();
    mem.drawing = drawing;
    mem.doc_id = doc_id;
    validate_mem(&mut mem, region, drawing);

    if crate::view_interaction::pointer_over_popup(ui.ctx()) {
        save_mem(ui, &mem);
        return (Vec::new(), Vec::new());
    }
    let pointer = ui.input(|i| i.pointer.clone());
    let alt = ui.input(|i| i.modifiers.alt);

    // 指针抬起事件丢失时取消瞬态拖动并恢复 origin。
    if let Some(active) = mem.drag.as_ref()
        && !pointer.primary_down()
        && !pointer.primary_released()
    {
        if let Some((origin, links)) = active.kind.origin() {
            *region = Some(origin.clone());
            *region_links = links.clone();
        } else if matches!(active.kind, RegionDrag::Quick { .. }) {
            *region = None;
            region_links.clear();
        }
        mem.drag = None;
    }

    // 未拖动/未绘制时，把永久对象的真相同步到当前激活工作副本。
    if mem.drag.is_none()
        && draft.is_none()
        && let Some(active_id) = *active_region_id
    {
        match model.and_then(|m| m.region(active_id)).cloned() {
            Some(pr) => {
                if region.as_ref() != Some(&pr.geometry) {
                    *region = Some(pr.geometry);
                }
                if *region_links != pr.links {
                    *region_links = pr.links;
                }
            }
            None => {
                *active_region_id = None;
                *region = None;
                region_links.clear();
                mem.selected_anchor = None;
                mem.active_edge = None;
            }
        }
        if let Some(pr) = active_region_id.and_then(|rid| model.and_then(|m| m.region(rid)))
            && !super::link::track_editable(pr.track, track_visible, track_locked)
        {
            *active_region_id = None;
            *region = None;
            region_links.clear();
            mem.selected_anchor = None;
            mem.active_edge = None;
            mem.hover = None;
        }
    }
    if region.is_none() && draft.is_none() {
        region_links.clear();
    }
    validate_mem(&mut mem, region, drawing);
    let editor_state = if draft.is_some() {
        RegionEditorState::Drawing
    } else if let Some(rid) = *active_region_id {
        RegionEditorState::Editing(rid)
    } else {
        RegionEditorState::Idle
    };

    // Enter：草稿完整可提交才尝试闭合；单锚点/目标失效保持绘制状态。
    if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        match editor_state {
            RegionEditorState::Drawing => {
                if try_submit_draft(
                    draft,
                    doc_id,
                    ppq,
                    model,
                    track_visible,
                    track_locked,
                    out_event,
                ) {
                    ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
                }
            }
            RegionEditorState::Editing(_) => {
                *active_region_id = None;
                *region = None;
                region_links.clear();
                mem.selected_anchor = None;
                mem.active_edge = None;
                ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            }
            RegionEditorState::Idle => {}
        }
    }

    // Esc：拖动中恢复拖动前状态；否则取消草稿/解除激活（不得只清一半状态）。
    if crate::escape::cancel_gesture_if_requested(
        ui.ctx(),
        mem.drag.is_some() || draft.is_some() || active_region_id.is_some() || region.is_some(),
    ) {
        if let Some(active) = mem.drag.clone() {
            if let Some((origin, links)) = active.kind.origin() {
                *region = Some(origin.clone());
                *region_links = links.clone();
            } else if matches!(active.kind, RegionDrag::Quick { .. }) {
                *region = None;
                region_links.clear();
            }
            mem.drag = None;
            mem.hover = None;
            save_mem(ui, &mem);
        } else {
            mem.drawing = false;
            mem.drag = None;
            mem.selected_anchor = None;
            mem.active_edge = None;
            mem.hover = None;
            if draft.is_some() {
                *draft = None;
            }
            region_links.clear();
            *active_region_id = None;
            *region = None;
            save_mem(ui, &mem);
            return (Vec::new(), Vec::new());
        }
    }

    // Delete / Backspace：只删除选中的锚点；没有选中时不吞键。
    let delete_key =
        ui.input(|i| i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace));
    if delete_key
        && mem.drag.is_none()
        && let Some(index) = mem.selected_anchor
    {
        ui.input_mut(|i| {
            i.consume_key(egui::Modifiers::NONE, egui::Key::Delete);
            i.consume_key(egui::Modifiers::NONE, egui::Key::Backspace);
        });
        let mut deleted = false;
        if let Some(c) = primary_contour_mut(region)
            && index < c.anchors.len()
        {
            c.anchors.remove(index);
            region_links.clear();
            mem.selected_anchor = None;
            if c.anchors.len() < 2 {
                mem.active_edge = None;
            }
            deleted = true;
        }
        if deleted {
            if draft.is_some() {
                // 草稿删除锚点进入草稿历史；撤销到零锚点仍保持 Drawing 和重做。
                let geom = region.clone().unwrap_or_default();
                record_draft_change(draft, &Some(geom), region_links);
                sync_from_draft(draft, region, region_links);
                mem.selected_anchor = None;
                mem.active_edge = None;
                mem.drawing = true;
            } else if let Some(rid) = *active_region_id {
                let empty = region.as_ref().is_none_or(Region::is_empty);
                if empty {
                    *out_event = Some(PianoViewEvent::RegionDelete { id: rid });
                    *active_region_id = None;
                    *region = None;
                    region_links.clear();
                    mem.drawing = false;
                    mem.active_edge = None;
                } else {
                    emit_region_update(out_event, Some(rid), region, region_links);
                }
            }
        }
    }

    // 双击轮廓：De Casteljau 插点保持曲线；联动边同步分割。
    if pointer.button_double_clicked(egui::PointerButton::Primary)
        && let Some(pos) = pointer.hover_pos()
        && music_rect.contains(pos)
    {
        let local = local_of(content_rect, pos);
        let hit = primary_contour(region).and_then(|c| hit_test(view, c, &mem, local));
        if let Some(RegionHit::Segment(seg, t)) = hit {
            mem.drag = None;
            let new_idx = if let Some(c) = primary_contour_mut(region) {
                let mut links = mem::take(region_links);
                let idx = insert_anchor_linked(c, &mut links, seg, t);
                *region_links = links;
                idx
            } else {
                None
            };
            if let Some(idx) = new_idx {
                mem.selected_anchor = Some(idx);
                mem.active_edge = Some(seg);
                if draft.is_some() {
                    let geom = region.clone().unwrap_or_default();
                    record_draft_change(draft, &Some(geom), region_links);
                    sync_from_draft(draft, region, region_links);
                } else {
                    emit_region_update(out_event, *active_region_id, region, region_links);
                }
            }
            save_mem(ui, &mem);
            return preview_ghosts(
                region,
                region_links,
                *active_region_id,
                draft.as_ref(),
                model,
                draft.as_ref().map(|d| (d.track, d.velocity)),
                write_track,
                write_velocity,
                region_create_defaults,
                view,
                content_rect,
                ppq,
                draft.is_some(),
            );
        }
    }

    let gate = quick_gate_ticks(quantize, ppq);
    let step = region_step(ppq);
    let drawing = draft.is_some();

    if pointer.primary_pressed()
        && let Some(pos) = pointer.hover_pos()
        && music_rect.contains(pos)
    {
        let local = local_of(content_rect, pos);
        // 绘制中点击首锚点附近 → 尝试闭合草稿（失败时保持绘制，不丢状态）。
        let close_hit = drawing
            && primary_contour(region).is_some_and(|c| {
                c.anchors.len() >= 2
                    && local.distance(point_px(view, c.anchors[0].tick, c.anchors[0].key))
                        <= CLOSE_HIT_PX
            });
        if close_hit {
            let _ = try_submit_draft(
                draft,
                doc_id,
                ppq,
                model,
                track_visible,
                track_locked,
                out_event,
            );
        } else {
            let hit = primary_contour(region).and_then(|c| hit_test(view, c, &mem, local));
            let press_free = free_point(view, content_rect, pos);
            match hit {
                Some(RegionHit::Anchor(index)) => {
                    if alt {
                        if let Some(c) = primary_contour_mut(region) {
                            convert_anchor(&mut c.anchors, index, c.closed);
                            reconcile_anchor_edit(c, region_links, index);
                        }
                        mem.selected_anchor = Some(index);
                        mem.active_edge = primary_contour(region)
                            .and_then(|c| c.edge_anchors(index).map(|(s, _)| s));
                        if draft.is_some() {
                            let geom = region.clone().unwrap_or_default();
                            record_draft_change(draft, &Some(geom), region_links);
                            sync_from_draft(draft, region, region_links);
                        } else {
                            emit_region_update(out_event, *active_region_id, region, region_links);
                        }
                    } else if let Some(origin) = region.clone() {
                        mem.selected_anchor = Some(index);
                        let (track, velocity) =
                            active_track_velocity(draft, *active_region_id, model, write_velocity);
                        mem.drag = Some(ActiveDrag {
                            doc_id,
                            region_id: if draft.is_some() {
                                None
                            } else {
                                *active_region_id
                            },
                            track,
                            velocity,
                            ppq,
                            kind: RegionDrag::Anchor {
                                index,
                                start_mouse: (pos.x, pos.y),
                                origin,
                                links: region_links.clone(),
                            },
                        });
                    }
                }
                Some(RegionHit::Handle(index, side)) => {
                    if let Some(origin) = region.clone() {
                        mem.selected_anchor = Some(index);
                        let (track, velocity) =
                            active_track_velocity(draft, *active_region_id, model, write_velocity);
                        mem.drag = Some(ActiveDrag {
                            doc_id,
                            region_id: if draft.is_some() {
                                None
                            } else {
                                *active_region_id
                            },
                            track,
                            velocity,
                            ppq,
                            kind: RegionDrag::Handle {
                                index,
                                side,
                                start_mouse: (pos.x, pos.y),
                                press_free,
                                origin,
                                links: region_links.clone(),
                            },
                        });
                    }
                }
                Some(RegionHit::Segment(seg, t)) => {
                    if alt {
                        if let Some(c) = primary_contour_mut(region) {
                            c.clear_segment_handles(seg);
                            reconcile_segment_edit(c, region_links, seg);
                        }
                        mem.active_edge = Some(seg);
                        mem.selected_anchor = None;
                        if draft.is_some() {
                            let geom = region.clone().unwrap_or_default();
                            record_draft_change(draft, &Some(geom), region_links);
                            sync_from_draft(draft, region, region_links);
                        } else {
                            emit_region_update(out_event, *active_region_id, region, region_links);
                        }
                    } else if let Some(origin) = region.clone() {
                        mem.active_edge = Some(seg);
                        mem.selected_anchor = None;
                        let (track, velocity) =
                            active_track_velocity(draft, *active_region_id, model, write_velocity);
                        mem.drag = Some(ActiveDrag {
                            doc_id,
                            region_id: if draft.is_some() {
                                None
                            } else {
                                *active_region_id
                            },
                            track,
                            velocity,
                            ppq,
                            kind: RegionDrag::Segment {
                                seg,
                                t,
                                start_mouse: (pos.x, pos.y),
                                press_free,
                                origin,
                                links: region_links.clone(),
                            },
                        });
                    }
                }
                None => {
                    if drawing {
                        // 绘制中点击空白：固定目标仍有效才添加锚点。
                        let valid = draft.as_ref().is_some_and(|d| {
                            draft_target_valid(d, doc_id, ppq, model, track_visible, track_locked)
                        });
                        if valid {
                            let before = draft
                                .as_ref()
                                .map(RegionDraft::snapshot)
                                .unwrap_or_default();
                            let p = snapped_point(
                                view,
                                content_rect,
                                quantize,
                                ppq,
                                bar_line_data,
                                pos,
                            );
                            let c = region
                                .get_or_insert_with(Region::default)
                                .ensure_primary_contour_mut();
                            c.anchors.push(Anchor::new(p.0, p.1));
                            let index = c.anchors.len() - 1;
                            mem.selected_anchor = Some(index);
                            let (track, velocity) = draft
                                .as_ref()
                                .map_or((0, write_velocity), |d| (d.track, d.velocity));
                            let draft_ppq = draft.as_ref().map_or(ppq, |d| d.ppq);
                            mem.drag = Some(ActiveDrag {
                                doc_id,
                                region_id: None,
                                track,
                                velocity,
                                ppq: draft_ppq,
                                kind: RegionDrag::NewAnchor {
                                    index,
                                    start_mouse: (pos.x, pos.y),
                                    press_free,
                                    before,
                                },
                            });
                        }
                    } else if let Some(r) = region.as_ref() {
                        if r.contains_point(press_free, step) {
                            // 点击激活区域内部：整体移动。
                            mem.selected_anchor = None;
                            mem.hover = Some(HoverKind::Interior);
                            let (track, velocity) = active_track_velocity(
                                draft,
                                *active_region_id,
                                model,
                                write_velocity,
                            );
                            mem.drag = Some(ActiveDrag {
                                doc_id,
                                region_id: *active_region_id,
                                track,
                                velocity,
                                ppq,
                                kind: RegionDrag::MoveRegion {
                                    start_mouse: (pos.x, pos.y),
                                    press_free,
                                    origin: r.clone(),
                                    links: region_links.clone(),
                                },
                            });
                        } else if active_region_id.is_some() {
                            if let Some((rid, geometry, links)) = find_permanent_region(
                                model,
                                press_free,
                                step,
                                track_visible,
                                track_locked,
                            ) {
                                *active_region_id = Some(rid);
                                *region = Some(geometry);
                                *region_links = links;
                                mem.active_edge = Some(0);
                                mem.selected_anchor = None;
                            } else if let Some(target_track) =
                                valid_write_track(write_track, model, track_visible, track_locked)
                            {
                                // 连续绘制：在空白处开始下一条；目标轨在按下时固定。
                                *active_region_id = None;
                                *region = None;
                                region_links.clear();
                                mem.active_edge = None;
                                mem.selected_anchor = None;
                                let p = snapped_point(
                                    view,
                                    content_rect,
                                    quantize,
                                    ppq,
                                    bar_line_data,
                                    pos,
                                );
                                mem.drag = Some(ActiveDrag {
                                    doc_id,
                                    region_id: None,
                                    track: target_track,
                                    velocity: write_velocity,
                                    ppq,
                                    kind: RegionDrag::Quick {
                                        start: p,
                                        start_mouse: (pos.x, pos.y),
                                        active: false,
                                    },
                                });
                            }
                        } else {
                            // 不应存在的无草稿非提交工作副本：清掉后按空白处理。
                            *region = None;
                            region_links.clear();
                        }
                    } else if let Some((rid, geometry, links)) =
                        find_permanent_region(model, press_free, step, track_visible, track_locked)
                    {
                        *active_region_id = Some(rid);
                        *region = Some(geometry);
                        *region_links = links;
                        mem.active_edge = Some(0);
                        mem.selected_anchor = None;
                    } else if let Some(target_track) =
                        valid_write_track(write_track, model, track_visible, track_locked)
                    {
                        // 空白且有效目标：按下即固定文档/轨道/力度/PPQ，拖动创建或单击起草稿。
                        let p =
                            snapped_point(view, content_rect, quantize, ppq, bar_line_data, pos);
                        mem.drag = Some(ActiveDrag {
                            doc_id,
                            region_id: None,
                            track: target_track,
                            velocity: write_velocity,
                            ppq,
                            kind: RegionDrag::Quick {
                                start: p,
                                start_mouse: (pos.x, pos.y),
                                active: false,
                            },
                        });
                    }
                    // 无有效写入目标：不创建草稿/拖动/ghost，光标 NotAllowed。
                }
            }
        }
        save_mem(ui, &mem);
    }

    // 拖动更新（按下移动帧与松手帧都根据最终指针位置重新计算）。
    if let Some(mut active) = mem.drag.clone() {
        if active.doc_id != doc_id {
            mem.drag = None;
        } else {
            let release = pointer.primary_released();
            let dragging = pointer.primary_down() && !pointer.primary_pressed();
            if (dragging || release)
                && let Some(pos) = pointer.hover_pos()
            {
                if dragging {
                    drag::drag_scroll_and_clamp(
                        ui,
                        view,
                        content_rect,
                        music_rect,
                        total_ticks,
                        pos,
                    );
                }
                let clamped = pos.clamp(music_rect.min, music_rect.max);
                update_drag(
                    &mut active,
                    clamped,
                    &mut mem,
                    region,
                    region_links,
                    view,
                    content_rect,
                    quantize,
                    ppq,
                    bar_line_data,
                    gate,
                    alt,
                );
                mem.drag = Some(active.clone());
                if let Some(d) = draft.as_mut()
                    && active.region_id.is_none()
                {
                    d.set_preview(region.clone().unwrap_or_default(), region_links.clone());
                }
            }
            if release {
                finalize_release(
                    &active,
                    pointer.hover_pos(),
                    &mut mem,
                    region,
                    region_links,
                    draft,
                    *active_region_id,
                    doc_id,
                    ppq,
                    model,
                    track_visible,
                    track_locked,
                    region_create_defaults,
                    out_event,
                );
                mem.drag = None;
                sync_from_draft(draft, region, region_links);
            }
        }
    }

    let drawing = draft.is_some();
    mem.drawing = drawing;

    // 更新悬停目标与光标。
    if let Some(pos) = pointer.hover_pos()
        && music_rect.contains(pos)
        && !crate::view_interaction::pointer_over_popup(ui.ctx())
    {
        let local = local_of(content_rect, pos);
        let contour = primary_contour(region);
        let mut hover = HoverKind::Blank;
        if let Some(c) = contour {
            if let Some(hit) = hit_test(view, c, &mem, local) {
                hover = match hit {
                    RegionHit::Anchor(i) => HoverKind::Anchor(i),
                    RegionHit::Handle(i, s) => HoverKind::Handle(i, s),
                    RegionHit::Segment(seg, _) => HoverKind::Edge(seg),
                };
            } else if !drawing
                && region
                    .as_ref()
                    .is_some_and(|r| r.contains_point(free_point(view, content_rect, pos), step))
            {
                hover = HoverKind::Interior;
            }
        }
        if mem.drag.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else {
            let icon = match hover {
                HoverKind::Anchor(_) | HoverKind::Handle(_, _) | HoverKind::Edge(_) => {
                    egui::CursorIcon::Grab
                }
                HoverKind::Interior => egui::CursorIcon::Move,
                HoverKind::Blank => {
                    let can_new =
                        valid_write_track(write_track, model, track_visible, track_locked)
                            .is_some();
                    let over_existing = find_permanent_region(
                        model,
                        free_point(view, content_rect, pos),
                        step,
                        track_visible,
                        track_locked,
                    )
                    .is_some();
                    if drawing {
                        if draft.as_ref().is_some_and(|d| {
                            draft_target_valid(d, doc_id, ppq, model, track_visible, track_locked)
                        }) {
                            egui::CursorIcon::Crosshair
                        } else {
                            egui::CursorIcon::NotAllowed
                        }
                    } else if over_existing {
                        egui::CursorIcon::Grab
                    } else if can_new {
                        egui::CursorIcon::Crosshair
                    } else {
                        egui::CursorIcon::NotAllowed
                    }
                }
            };
            ui.ctx().set_cursor_icon(icon);
        }
        mem.hover = Some(hover);
    } else {
        mem.hover = None;
    }

    if draft.is_some() && mem.drag.is_none() {
        sync_from_draft(draft, region, region_links);
    }
    mem.drawing = draft.is_some();
    save_mem(ui, &mem);
    let fixed_target = draft.as_ref().map(|d| (d.track, d.velocity)).or_else(|| {
        mem.drag.as_ref().and_then(|a| match a.kind {
            RegionDrag::Quick { .. } => Some((a.track, a.velocity)),
            _ => None,
        })
    });
    preview_ghosts(
        region,
        region_links,
        *active_region_id,
        draft.as_ref(),
        model,
        fixed_target,
        write_track,
        write_velocity,
        region_create_defaults,
        view,
        content_rect,
        ppq,
        draft.is_some(),
    )
}

fn primary_contour(region: &Option<Region>) -> Option<&Contour> {
    region.as_ref().and_then(Region::primary_contour)
}

fn primary_contour_mut(region: &mut Option<Region>) -> Option<&mut Contour> {
    region.as_mut().and_then(Region::primary_contour_mut)
}

fn local_of(content_rect: egui::Rect, pos: egui::Pos2) -> egui::Pos2 {
    egui::pos2(pos.x - content_rect.min.x, pos.y - content_rect.min.y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_types::{RegionGrid, RegionGridAlign, VelocityGradient};

    fn test_view() -> PianoRollView {
        PianoRollView {
            base: yinhe_types::TimelineViewBase {
                pixels_per_tick: 1.0,
                scroll_x: 0.0,
                scroll_y: 0.0,
                left_panel_width: 0.0,
                dirty: false,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            key_height: 10.0,
            viewport_h: 600.0,
            main_size: 800.0,
            orientation: yinhe_types::Orientation::Horizontal,
            layout: yinhe_types::PitchLayout::default(),
            scope_ticks: None,
            scope_viewport_w: 0.0,
            square_lock_ticks: None,
        }
    }

    fn pointer_raw(pos: egui::Pos2, pressed: Option<bool>) -> egui::RawInput {
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::PointerMoved(pos));
        if let Some(pressed) = pressed {
            raw.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        raw
    }

    #[test]
    fn blank_click_starts_draft_with_create_defaults() {
        let ctx = egui::Context::default();
        let content = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let mut view = test_view();
        let mut region = None;
        let mut links: Vec<EdgeLink> = Vec::new();
        let mut active: Option<RegionId> = None;
        let mut draft: Option<RegionDraft> = None;
        let mut event: Option<PianoViewEvent> = None;
        let defaults = RegionCreateDefaults {
            velocity: Some(77),
            grid: Some(RegionGrid::new(20, RegionGridAlign::RowStart, 0.5)),
            velocity_gradient: VelocityGradient::Row {
                start_velocity: 30,
                end_velocity: 110,
            },
        };
        let mut run = |raw| {
            let mut ghosts = Vec::new();
            ctx.run_ui(raw, |ui| {
                (ghosts, _) = frame_with_defaults(
                    ui,
                    content,
                    content,
                    &mut view,
                    &mut region,
                    &mut links,
                    &mut active,
                    &mut draft,
                    None,
                    &[true],
                    &[false],
                    77,
                    1,
                    QuantizePreset::Fraction(1, 16),
                    480,
                    None,
                    10_000.0,
                    Some(0),
                    &defaults,
                    &mut event,
                );
            })
            .textures_delta
            .clear();
            ghosts
        };

        let pos = egui::pos2(240.0, 295.0);
        let _ = run(pointer_raw(pos, Some(true)));
        let ghosts = run(pointer_raw(pos, Some(false)));
        let draft = draft.as_ref().expect("单击空白应创建草稿");
        assert_eq!(
            draft.grid(),
            Some(RegionGrid::new(20, RegionGridAlign::RowStart, 0.5)),
            "新草稿继承新建默认网格"
        );
        assert_eq!(
            draft.velocity_gradient(),
            &VelocityGradient::Row {
                start_velocity: 30,
                end_velocity: 110
            }
        );
        assert!(event.is_none(), "单击不立即闭合提交");
        // 单锚点草稿尚无有效生成结果。
        assert!(ghosts.is_empty());
    }
}
