//! PR 音乐区与 AM 自动化面板的右键菜单。
//!
//! PR 按命中目标拆成空白 / 单个未选音符 / 已选音符三套菜单；命令在打开时绑定
//! 文档身份与目标音符 id，执行前复核，避免跨帧状态变化后误改其它对象。

use std::collections::HashSet;

use eframe::egui;
use rust_i18n::t;

use yinhe_editor_core::audio_settings::QuickDeleteMode;
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_types::{AutomationPanelView, PianoRollView, TimeSigEvent};

use crate::arrange::context_menu::{
    self, AmInsertPoint, TimelineCommand, TimelineMenuAction, TimelineMenuCtx,
};
use crate::chrome::action_bar::EditAction;
use crate::chrome::insert_actions::InsertAction;
use crate::context_menu_target::{MenuDocIdentity, NoteTarget, active_doc_identity};
use crate::selection::drag::main_cross_x_y;
use crate::widgets::action_menu::PopupRow;

/// PR 菜单的命中目标类别。
#[derive(Clone, Copy)]
pub(crate) enum PrMenuKind {
    /// 空白处（或选框外）：提供新建音符、粘贴、插入、播放位置等背景命令。
    Background,
    /// 已选音符或选框内：作用于整个有效选区。
    Selection,
    /// 未选中的单个音符：按 id 精确作用于该音符，不改动旁观选区。
    Note(NoteTarget),
}

#[derive(Clone)]
pub(crate) struct PrMenuCtx {
    pub(crate) doc: MenuDocIdentity,
    pub(crate) tick: f64,
    pub(crate) key: u8,
    pub(crate) track: Option<u16>,
    pub(crate) write_track: Option<u16>,
    pub(crate) gate: u32,
    pub(crate) has_selection: bool,
    pub(crate) kind: PrMenuKind,
    pub(crate) grid_step: u32,
}

fn item_icon(action: EditAction) -> egui_material_icons::MaterialIcon {
    action.icon()
}

fn selection_edit(
    doc: MenuDocIdentity,
    label: impl Into<String>,
    action: EditAction,
    tick: f64,
) -> crate::widgets::context_menu::MenuItem<TimelineMenuAction> {
    crate::widgets::context_menu::MenuItem::new(
        label,
        TimelineMenuAction::new(doc, TimelineCommand::PrEditSelection { action, tick }),
    )
    .action_id(action.action_id())
    .icon(item_icon(action))
    .icon_rotation(action.icon_rotation())
}

fn note_edit(
    doc: MenuDocIdentity,
    label: impl Into<String>,
    action: EditAction,
    tick: f64,
    target: NoteTarget,
) -> crate::widgets::context_menu::MenuItem<TimelineMenuAction> {
    crate::widgets::context_menu::MenuItem::new(
        label,
        TimelineMenuAction::new(
            doc,
            TimelineCommand::PrEditNote {
                target,
                action,
                tick,
            },
        ),
    )
    .action_id(action.action_id())
    .icon(item_icon(action))
    .icon_rotation(action.icon_rotation())
    .enabled(target.id != 0)
}

fn push_region_generation(
    menu: &mut crate::widgets::context_menu::Menu<TimelineMenuAction>,
    doc: MenuDocIdentity,
    grid_step: u32,
    tick: f64,
) {
    use crate::widgets::context_menu::{Menu, MenuItem, Submenu};
    use yinhe_editor_core::document::mirinae_edit::RegionVelocityPreset;
    use yinhe_types::{RegionGrid, RegionGridAlign};
    let step = grid_step.max(1);
    let mut region = Menu::new();
    region.item(MenuItem::new(
        t!("menu.region.grid_none"),
        TimelineMenuAction::new(doc, TimelineCommand::RegionSetGrid { grid: None }),
    ));
    region.separator();
    region.item(MenuItem::new(
        t!("menu.region.grid_global"),
        TimelineMenuAction::new(
            doc,
            TimelineCommand::RegionSetGrid {
                grid: Some(RegionGrid::new(step, RegionGridAlign::Grid, 1.0)),
            },
        ),
    ));
    region.item(MenuItem::new(
        t!("menu.region.grid_row"),
        TimelineMenuAction::new(
            doc,
            TimelineCommand::RegionSetGrid {
                grid: Some(RegionGrid::new(step, RegionGridAlign::RowStart, 1.0)),
            },
        ),
    ));
    region.item(MenuItem::new(
        t!("menu.region.grid_global_half"),
        TimelineMenuAction::new(
            doc,
            TimelineCommand::RegionSetGrid {
                grid: Some(RegionGrid::new(step, RegionGridAlign::Grid, 0.5)),
            },
        ),
    ));
    region.item(MenuItem::new(
        t!("menu.region.grid_row_half"),
        TimelineMenuAction::new(
            doc,
            TimelineCommand::RegionSetGrid {
                grid: Some(RegionGrid::new(step, RegionGridAlign::RowStart, 0.5)),
            },
        ),
    ));
    region.separator();
    for (label, preset) in [
        ("menu.region.velocity_fixed", RegionVelocityPreset::Fixed),
        ("menu.region.velocity_linear", RegionVelocityPreset::Linear),
        ("menu.region.velocity_row", RegionVelocityPreset::Row),
    ] {
        region.item(MenuItem::new(
            t!(label),
            TimelineMenuAction::new(doc, TimelineCommand::RegionSetVelocityPreset { preset }),
        ));
    }
    let _ = tick;
    menu.submenu(Submenu::new(t!("menu.region.group").as_ref(), region));
}

fn classify_pr_target(
    hit: Option<&super::drag::NoteHit>,
    selected: &yinhe_core::Selection,
    in_sel_rect: bool,
    has_selection: bool,
) -> PrMenuKind {
    if let Some(hit) = hit {
        if selected.accepts_note(&hit.note, hit.key) {
            PrMenuKind::Selection
        } else {
            PrMenuKind::Note(NoteTarget::new(&hit.note, hit.key))
        }
    } else if in_sel_rect && has_selection {
        PrMenuKind::Selection
    } else {
        PrMenuKind::Background
    }
}

pub(crate) fn build_menu(
    ctx: &PrMenuCtx,
) -> crate::widgets::context_menu::Menu<TimelineMenuAction> {
    use crate::widgets::context_menu::{Menu, MenuItem, Submenu};
    let doc = ctx.doc;
    let tick = ctx.tick;
    let mut menu = Menu::new();
    match ctx.kind {
        PrMenuKind::Background => {
            if let Some(track) = ctx.write_track {
                menu.item(
                    MenuItem::new(
                        t!("menu.insert_note_here"),
                        TimelineMenuAction::new(
                            doc,
                            TimelineCommand::PrInsertNote {
                                track,
                                tick,
                                key: ctx.key,
                                gate: ctx.gate,
                            },
                        ),
                    )
                    .icon(egui_material_icons::icons::ICON_ADD),
                );
            }
            menu.item(selection_edit(
                doc,
                t!("menu.paste"),
                EditAction::Paste,
                tick,
            ));
            menu.item(selection_edit(
                doc,
                t!("menu.paste_at_original"),
                EditAction::PasteAtOriginal,
                tick,
            ));
            menu.separator();
            let mut insert = Menu::new();
            for action in InsertAction::ALL {
                insert.item(
                    MenuItem::new(
                        t!(action.label_key()).as_ref(),
                        TimelineMenuAction::new(doc, TimelineCommand::Insert { action, tick }),
                    )
                    .icon(action.icon()),
                );
            }
            menu.submenu(Submenu::new(t!("menu.insert").as_ref(), insert));
            if let Some(track) = ctx.track {
                menu.item(
                    MenuItem::new(
                        t!("arrange.add_automation"),
                        TimelineMenuAction::new(doc, TimelineCommand::PrAddAutomation { track }),
                    )
                    .action_id(yinhe_editor_core::shortcuts::ACTION_ADD_AUTOMATION),
                );
            }
            menu.separator();
            menu.item(selection_edit(
                doc,
                t!("menu.select_all"),
                EditAction::SelectAll,
                tick,
            ));
            if ctx.has_selection {
                menu.separator();
                menu.item(
                    MenuItem::new(
                        t!("menu.select_none"),
                        TimelineMenuAction::new(doc, TimelineCommand::Deselect),
                    )
                    .action_id(yinhe_editor_core::shortcuts::ACTION_DESELECT),
                );
            }
        }
        PrMenuKind::Selection => {
            menu.item(selection_edit(doc, t!("menu.cut"), EditAction::Cut, tick));
            menu.item(selection_edit(doc, t!("menu.copy"), EditAction::Copy, tick));
            menu.item(selection_edit(
                doc,
                t!("menu.paste"),
                EditAction::Paste,
                tick,
            ));
            menu.item(selection_edit(
                doc,
                t!("menu.paste_at_original"),
                EditAction::PasteAtOriginal,
                tick,
            ));
            menu.separator();
            menu.item(selection_edit(
                doc,
                t!("menu.delete"),
                EditAction::Delete,
                tick,
            ));
            menu.item(selection_edit(
                doc,
                t!("menu.duplicate"),
                EditAction::Duplicate,
                tick,
            ));
            menu.separator();
            let mut transform = Menu::new();
            for (label, action) in [
                ("menu.octave_up", EditAction::TransposeUp),
                ("menu.octave_down", EditAction::TransposeDown),
                ("menu.length_double", EditAction::LengthDouble),
                ("menu.length_half", EditAction::LengthHalf),
                ("sel.flip_horizontal", EditAction::FlipHorizontal),
                ("sel.flip_vertical", EditAction::FlipVertical),
                (
                    "sel.mirror_copy_horizontal",
                    EditAction::MirrorCopyHorizontal,
                ),
                ("sel.mirror_copy_vertical", EditAction::MirrorCopyVertical),
            ] {
                transform.item(selection_edit(doc, t!(label), action, tick));
            }
            menu.submenu(Submenu::new(
                t!("menu.operation.group.transform").as_ref(),
                transform,
            ));
            let mut cleanup = Menu::new();
            for (label, action) in [
                ("menu.humanize", EditAction::Humanize),
                ("menu.fill_gaps", EditAction::FillGaps),
                ("menu.merge_notes", EditAction::MergeNotes),
                ("menu.grid_split", EditAction::GridSplit),
                ("menu.rasterize_regions", EditAction::RasterizeRegions),
            ] {
                cleanup.item(selection_edit(doc, t!(label), action, tick));
            }
            menu.submenu(Submenu::new(
                t!("menu.operation.group.cleanup").as_ref(),
                cleanup,
            ));
            push_region_generation(&mut menu, doc, ctx.grid_step, tick);
            menu.separator();
            menu.item(MenuItem::new(
                t!("panel.tab.batch"),
                TimelineMenuAction::new(doc, TimelineCommand::Batch),
            ));
            menu.item(
                MenuItem::new(
                    t!("menu.select_none"),
                    TimelineMenuAction::new(doc, TimelineCommand::Deselect),
                )
                .action_id(yinhe_editor_core::shortcuts::ACTION_DESELECT),
            );
        }
        PrMenuKind::Note(target) => {
            menu.item(note_edit(
                doc,
                t!("menu.cut"),
                EditAction::Cut,
                tick,
                target,
            ));
            menu.item(note_edit(
                doc,
                t!("menu.copy"),
                EditAction::Copy,
                tick,
                target,
            ));
            menu.item(note_edit(
                doc,
                t!("menu.duplicate"),
                EditAction::Duplicate,
                tick,
                target,
            ));
            menu.item(note_edit(
                doc,
                t!("menu.delete"),
                EditAction::Delete,
                tick,
                target,
            ));
            menu.separator();
            let mut transform = Menu::new();
            for (label, action) in [
                ("menu.octave_up", EditAction::TransposeUp),
                ("menu.octave_down", EditAction::TransposeDown),
                ("menu.length_double", EditAction::LengthDouble),
                ("menu.length_half", EditAction::LengthHalf),
                ("sel.flip_horizontal", EditAction::FlipHorizontal),
                ("sel.flip_vertical", EditAction::FlipVertical),
            ] {
                transform.item(note_edit(doc, t!(label), action, tick, target));
            }
            menu.submenu(Submenu::new(
                t!("menu.operation.group.transform").as_ref(),
                transform,
            ));
            let mut cleanup = Menu::new();
            for (label, action) in [
                ("menu.humanize", EditAction::Humanize),
                ("menu.fill_gaps", EditAction::FillGaps),
                ("menu.merge_notes", EditAction::MergeNotes),
                ("menu.grid_split", EditAction::GridSplit),
            ] {
                cleanup.item(note_edit(doc, t!(label), action, tick, target));
            }
            menu.submenu(Submenu::new(
                t!("menu.operation.group.cleanup").as_ref(),
                cleanup,
            ));
        }
    }
    menu
}

/// PR 音乐区右键/选框右键菜单。
#[allow(clippy::too_many_arguments)]
pub(crate) fn show_pr_context_menu(
    ui: &mut egui::Ui,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
    view: &PianoRollView,
    midi: Option<&dyn yinhe_types::NoteSource>,
    model: Option<&yinhe_core::YinModel>,
    selected: &yinhe_core::Selection,
    sel_rect: &yinhe_editor_core::edit_state::SelRectState,
    track_visible: &[bool],
    track_selected: &HashSet<u16>,
    track_locked: &[bool],
    write_track: Option<u16>,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    default_gate: Option<u32>,
    quick_delete_mode: QuickDeleteMode,
    cursor_tick: &mut Option<f64>,
) {
    let menu_gesture = quick_delete_mode.right_click_opens_menu(ui.input(|i| i.modifiers.shift));
    let id = ui.scope_id().with("pr_context_menu");
    let resp = ui.interact(music_rect, id, egui::Sense::hover());
    let cid = id.with("ctx");
    if menu_gesture
        && resp.container_secondary_clicked()
        && let Some(pos) = ui.input(|i| i.pointer.hover_pos())
        && !crate::view_interaction::overlay_at(ui.ctx(), pos)
    {
        let local = egui::pos2(pos.x - content_rect.min.x, pos.y - content_rect.min.y);
        let hit = super::drag::hit_test_note_detail(
            midi,
            view,
            local,
            track_visible,
            track_selected,
            track_locked,
        );
        let in_sel_rect = sel_rect.effective_rects().iter().any(|&(t0, t1, k0, k1)| {
            crate::selection::drag::music_sel_to_pixel_rect(view, t0, t1, k0, k1).contains(local)
        });
        let has_selection = selected.has_any_object() || !sel_rect.is_empty();
        let region_hit = model.and_then(|model| {
            super::region_objects::hit_region(
                model,
                view,
                content_rect,
                local,
                ppq,
                track_visible,
                track_locked,
                track_selected,
            )
        });
        let selected_region_hit = model.is_some_and(|model| {
            selected.has_region_members()
                && (region_hit.is_some_and(|id| selected.region_members_contains(id))
                    || super::region_objects::selected_region_at_point(
                        model,
                        selected.region_members(),
                        view,
                        content_rect,
                        local,
                        ppq,
                        track_visible,
                        track_locked,
                        track_selected,
                    )
                    .is_some())
        });
        let kind = if selected_region_hit {
            PrMenuKind::Selection
        } else {
            classify_pr_target(hit.as_ref(), selected, in_sel_rect, has_selection)
        };
        let (_, cross_px) = main_cross_x_y(view, (local.x, local.y));
        let key = view.cross_px_to_key(cross_px);
        let raw_tick = if view.is_vertical() {
            view.main_px_to_tick(local.y)
        } else {
            view.x_to_tick(local.x)
        };
        let tick =
            crate::view_interaction::snap_tick(raw_tick, quantize, ppq, bar_line_data).max(0.0);
        // 右键菜单的时间落点同步到播放头，粘贴/插入后可直接看到精确位置。
        *cursor_tick = Some(tick);
        let gate = default_gate
            .unwrap_or_else(|| quantize.tick_interval(ppq))
            .max(1);
        let track = hit.as_ref().map(|h| h.note.track).or(write_track);
        let ctx = PrMenuCtx {
            doc: active_doc_identity(ui.ctx()),
            tick,
            key,
            track,
            write_track,
            gate,
            has_selection,
            kind,
            grid_step: quantize.tick_interval(ppq).max(1),
        };
        if matches!(kind, PrMenuKind::Note(_) | PrMenuKind::Selection) {
            let count = selected.explicit_member_count().map(|n| n as usize);
            crate::widgets::note_popup::request(
                ui.ctx(),
                crate::widgets::note_popup::NotePopupRequest::new(
                    ctx.doc.doc_id,
                    pos,
                    ui.ctx().cumulative_frame_nr(),
                    ctx,
                    count,
                ),
            );
            ui.data_mut(|d| d.remove::<PrMenuCtx>(cid));
            return;
        }
        ui.data_mut(|d| d.insert_temp(cid, ctx));
    }
    if let Some(ctx) = ui.data(|d| d.get_temp::<PrMenuCtx>(cid))
        && let Some(action) =
            crate::widgets::context_menu::show_for_container(&resp, || build_menu(&ctx))
    {
        context_menu::queue_actions(ui.ctx(), [action]);
    }
}

/// AM 自动化面板右键菜单：面板内选框/背景右键，复用时间线菜单。
#[allow(clippy::too_many_arguments)]
pub(crate) fn show_am_context_menu(
    ui: &mut egui::Ui,
    panel: &AutomationPanelView,
    grid_area: egui::Rect,
    panel_rect: egui::Rect,
    max_val: f32,
    track_idx: u16,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    cursor_tick: &mut Option<f64>,
) {
    if crate::widgets::segment_popup::opened_this_frame(ui.ctx()) {
        return;
    }
    let id = ui.scope_id().with("am_context_menu");
    let resp = ui.interact(grid_area, id, egui::Sense::hover());
    let cid = id.with("ctx");
    if resp.container_secondary_clicked()
        && let Some(pos) = ui.input(|i| i.pointer.hover_pos())
        && !crate::view_interaction::overlay_at(ui.ctx(), pos)
    {
        let ppu = panel.base.pixels_per_tick.max(f64::EPSILON);
        let raw_tick = ((f64::from(pos.x - grid_area.min.x) + panel.base.scroll_x) / ppu).max(0.0);
        let tick =
            crate::view_interaction::snap_tick(raw_tick, quantize, ppq, bar_line_data).max(0.0);
        // 右键落点同步播放头，与菜单创建锚点/粘贴共享同一吸附 tick。
        *cursor_tick = Some(tick);
        let value = panel
            .y_to_value(pos.y - panel_rect.min.y, max_val.max(f32::EPSILON))
            .clamp(0.0, max_val.max(0.0));
        let inside_selection = panel
            .anchor_sel_rects
            .iter()
            .any(|r| r.contains(tick as u32, value));
        let has_selection = !panel.anchor_sel_rects.is_empty() || panel.anchor_members.is_some();
        let hit_anchor = crate::widgets::anchor_popup::opened_this_frame(ui.ctx());
        let ctx = TimelineMenuCtx {
            doc: active_doc_identity(ui.ctx()),
            inside_selection,
            has_selection,
            track: Some(track_idx),
            can_new_clip: false,
            tick,
            am_insert: (!hit_anchor && !panel.show_velocity).then(|| AmInsertPoint {
                track: track_idx,
                target: panel.selected_target.clone(),
                tick: tick.max(0.0) as u32,
                value,
            }),
            grid_step: quantize.tick_interval(ppq).max(1),
        };
        if hit_anchor {
            // 右键命中锚点：原 AM 菜单并入锚点编辑 popup。
            crate::widgets::anchor_popup::attach_menu(
                ui.ctx(),
                context_menu::AnchorMenuKind::Automation,
                ctx,
            );
            ui.data_mut(|d| d.remove::<TimelineMenuCtx>(cid));
        } else {
            ui.data_mut(|d| d.insert_temp(cid, ctx));
        }
    }
    if let Some(ctx) = ui.data(|d| d.get_temp::<TimelineMenuCtx>(cid))
        && let Some(action) =
            crate::widgets::context_menu::show_for_container(&resp, || context_menu::build_am(&ctx))
    {
        context_menu::queue_actions(ui.ctx(), [action]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::action_bar::EditAction;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;

    /// 多帧指针回归：PR 右键菜单打开后，指针位于菜单上时不能把菜单自己挡掉，
    /// 并且仍可点击菜单项产出命令。
    #[test]
    fn pr_context_menu_stays_open_while_pointer_moves_over_it() {
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(320.0, 240.0))
            .build_ui_state(
                |ui, cursor_tick: &mut Option<f64>| {
                    let screen =
                        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 240.0));
                    let view = yinhe_types::PianoRollView::default();
                    let selected = yinhe_core::Selection::default();
                    let sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
                    let track_selected = HashSet::new();
                    show_pr_context_menu(
                        ui,
                        screen,
                        screen,
                        &view,
                        None,
                        None,
                        &selected,
                        &sel_rect,
                        &[],
                        &track_selected,
                        &[],
                        None,
                        QuantizePreset::Fraction(1, 4),
                        480,
                        None,
                        None,
                        QuickDeleteMode::Off,
                        cursor_tick,
                    );
                },
                None,
            );
        h.run();
        crate::test_support::right_click_at(&mut h, egui::pos2(160.0, 120.0));
        assert_eq!(*h.state(), Some(480.0), "右键菜单落点应同步播放头");
        let label = rust_i18n::t!("menu.paste");
        assert!(
            h.query_by_label(label.as_ref()).is_some(),
            "右键应打开 PR 菜单"
        );
        let item = h.get_by_label(label.as_ref()).rect();
        crate::test_support::hover_at(&mut h, item.center());
        assert!(
            h.query_by_label(label.as_ref()).is_some(),
            "指针移到菜单上后菜单仍应保持显示"
        );
        let hovered_rect = h.get_by_label(label.as_ref()).rect();
        assert!(
            (hovered_rect.min - item.min).length() < 0.5
                && (hovered_rect.max - item.max).length() < 0.5,
            "菜单项位置应稳定，不能在翻转时跳动: {item:?} -> {hovered_rect:?}"
        );
        crate::test_support::click_at(&mut h, item.center());
        let queued = context_menu::take_queued_actions(&h.ctx);
        assert!(
            queued.iter().any(|a| matches!(
                a.command,
                TimelineCommand::PrEditSelection {
                    action: EditAction::Paste,
                    ..
                }
            )),
            "点击菜单项应产出命令"
        );
    }

    /// AM 空白处右键应提供「插入新点」，且动作携带当前面板显示 target/轨/点击值。
    #[test]
    fn am_context_menu_insert_point_uses_current_panel_target() {
        let target = yinhe_types::AutomationTarget::CC { controller: 74 };
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(480.0, 360.0))
            .build_ui_state(
                |ui, cursor_tick: &mut Option<f64>| {
                    let panel = AutomationPanelView {
                        selected_target: target.clone(),
                        show_velocity: false,
                        panel_height: 300.0,
                        value_zoom: 1.0,
                        value_scroll: 0.0,
                        y_offset: 0.0,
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
                    };
                    let grid =
                        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(480.0, 300.0));
                    show_am_context_menu(
                        ui,
                        &panel,
                        grid,
                        grid,
                        1.0,
                        2,
                        QuantizePreset::Fraction(1, 16),
                        480,
                        None,
                        cursor_tick,
                    );
                },
                None,
            );
        h.run();
        crate::test_support::right_click_at(&mut h, egui::pos2(240.0, 150.0));
        assert_eq!(*h.state(), Some(240.0), "AM 右键落点应同步播放头");
        let label = t!("automation.insert_point");
        let item = h.get_by_label(label.as_ref()).rect();
        assert!(item.bottom() <= 360.0, "插入新点菜单项应在视口内: {item:?}");
        crate::test_support::click_at(&mut h, item.center());
        let queued = context_menu::take_queued_actions(&h.ctx);
        let Some(action) = queued.last() else {
            panic!("点击插入新点应产出命令");
        };
        match &action.command {
            TimelineCommand::AmInsertPoint {
                track,
                target: got,
                tick,
                value,
            } => {
                assert_eq!(*track, 2);
                assert_eq!(*got, target);
                assert_eq!(*tick, 240, "tick 应吸附到 1/16 网格");
                assert!((*value - 0.5).abs() < 1e-3, "value 应取右键落点: {value}");
            }
            _ => panic!("期望 AmInsertPoint 命令"),
        }
    }

    /// 快速擦除模式（右键 = 擦除）下，只有 Shift+右键打开 PR 菜单。
    #[test]
    fn pr_context_menu_uses_shift_in_quick_erase_mode() {
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(320.0, 240.0))
            .build_ui_state(
                |ui, cursor_tick: &mut Option<f64>| {
                    let screen =
                        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 240.0));
                    let view = yinhe_types::PianoRollView::default();
                    let selected = yinhe_core::Selection::default();
                    let sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
                    let track_selected = HashSet::new();
                    show_pr_context_menu(
                        ui,
                        screen,
                        screen,
                        &view,
                        None,
                        None,
                        &selected,
                        &sel_rect,
                        &[],
                        &track_selected,
                        &[],
                        None,
                        QuantizePreset::Fraction(1, 4),
                        480,
                        None,
                        None,
                        QuickDeleteMode::Both,
                        cursor_tick,
                    );
                },
                None,
            );
        h.run();
        let pos = egui::pos2(160.0, 120.0);
        let label = rust_i18n::t!("menu.paste");
        crate::test_support::right_click_at(&mut h, pos);
        assert!(
            h.query_by_label(label.as_ref()).is_none(),
            "快速擦除模式下普通右键不应打开菜单"
        );
        assert_eq!(*h.state(), None, "快速擦除的右键不应跳播放头");

        h.input_mut()
            .events
            .push(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
        let events = &mut h.input_mut().events;
        events.push(egui::Event::PointerMoved(pos));
        for pressed in [true, false] {
            events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: egui::Modifiers::SHIFT,
            });
        }
        h.run();
        assert!(
            h.query_by_label(label.as_ref()).is_some(),
            "Shift+右键应打开 PR 菜单"
        );
        assert_eq!(*h.state(), Some(480.0), "Shift+右键打开菜单应同步播放头");
    }

    fn test_note(id: u32) -> yinhe_types::Note {
        yinhe_types::Note {
            id,
            start_tick: 120,
            end_tick: 240,
            velocity: 100,
            track: 0,
        }
    }

    fn test_hit(id: u32) -> super::super::drag::NoteHit {
        super::super::drag::NoteHit {
            mode: super::super::pencil::HitMode::Move,
            note: test_note(id),
            key: 60,
        }
    }

    /// 未选成员即使几何上位于原点/旧框，也按命中 id 判为单音符菜单；
    /// 已选成员或框内空白才进入选区菜单。
    #[test]
    fn pr_menu_classifies_note_selection_and_background_by_membership() {
        let hit = test_hit(7);

        // 显式成员只选了另一个重叠音符 → 命中的 7 是未选单音。
        let mut selected = yinhe_core::Selection::default();
        selected.add_rect_track(120, 240, 60, 60, 0, 0);
        selected.set_members([8]);
        assert!(matches!(
            classify_pr_target(Some(&hit), &selected, true, true),
            PrMenuKind::Note(t) if t.id == 7
        ));

        // 成员位图包含命中 id → 选区菜单。
        selected.set_members([7]);
        assert!(matches!(
            classify_pr_target(Some(&hit), &selected, true, true),
            PrMenuKind::Selection
        ));

        // 空白：框内且有选区走选区，否则背景。
        let empty = yinhe_core::Selection::default();
        assert!(matches!(
            classify_pr_target(None, &empty, false, false),
            PrMenuKind::Background
        ));
        assert!(matches!(
            classify_pr_target(None, &selected, true, true),
            PrMenuKind::Selection
        ));
    }

    /// 三种菜单内容互不串项：背景有新建/粘贴/插入，单音没有粘贴/插入，选区有批处理/取消。
    #[test]
    fn pr_menu_kinds_have_distinct_entries() {
        fn labels(menu: &crate::widgets::context_menu::Menu<TimelineMenuAction>) -> Vec<String> {
            menu.item_labels().into_iter().map(str::to_owned).collect()
        }

        let base = PrMenuCtx {
            doc: MenuDocIdentity::default(),
            tick: 120.0,
            key: 60,
            track: Some(0),
            write_track: Some(0),
            gate: 120,
            has_selection: true,
            kind: PrMenuKind::Background,
            grid_step: 120,
        };
        let bg = labels(&build_menu(&base));
        assert!(
            bg.iter()
                .any(|s| s == &t!("menu.insert_note_here").to_string())
        );

        let note_ctx = PrMenuCtx {
            kind: PrMenuKind::Note(NoteTarget::new(&test_note(7), 60)),
            ..base.clone()
        };
        let note_labels = labels(&build_menu(&note_ctx));
        assert!(
            note_labels
                .iter()
                .any(|s| s == &t!("menu.delete").to_string())
        );
        assert!(
            !note_labels
                .iter()
                .any(|s| s == &t!("menu.paste").to_string())
        );
        assert!(
            !note_labels
                .iter()
                .any(|s| s == &t!("menu.insert_note_here").to_string())
        );

        let sel_ctx = PrMenuCtx {
            kind: PrMenuKind::Selection,
            ..base
        };
        let sel_labels = labels(&build_menu(&sel_ctx));
        assert!(sel_labels.iter().any(|s| s == &t!("menu.cut").to_string()));
        assert!(
            sel_labels
                .iter()
                .any(|s| s == &t!("menu.select_none").to_string())
        );
    }
}
