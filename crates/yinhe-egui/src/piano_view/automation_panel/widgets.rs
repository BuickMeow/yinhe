use eframe::egui;
use egui_material_icons::icons::*;
use rust_i18n::t;

use yinhe_types::automation::{
    EASING_DIRECTIONS, EASING_FAMILIES, EASING_PRESETS, EasingDirection, EasingFamily,
    EasingPreset, SegmentShape,
};
use yinhe_types::{AutomationLane, AutomationPanelView, AutomationTarget};

use crate::theme;
use crate::ui_kit::layout::SlotRow;
use crate::ui_kit::tokens::Tokens;
use crate::widgets::param_picker::{
    ParamPickerAction, ParamPickerConfig, ParamPickerState, show_param_picker,
};

use super::constants::automation_targets;

use yinhe_theme::AutomationTargetLabel;

/// 分割条拖拽：调整面板高度。写入下一帧生效，避免帧内布局抖动。
pub(crate) fn handle_split_drag(
    ui: &mut egui::Ui,
    panel: &mut AutomationPanelView,
    handle_rect: egui::Rect,
    index: usize,
) {
    let reset_id = egui::Id::unique(("am_panel_height_reset", index));
    let before = panel.panel_height;
    let finished =
        crate::ui_kit::animation::step_reset_anim(ui.ctx(), reset_id, &mut panel.panel_height);
    if finished || (panel.panel_height - before).abs() > f32::EPSILON {
        panel.dirty = true;
        ui.ctx().request_repaint();
    }
    let handle_resp =
        crate::widgets::split_handle::horizontal(ui, format!("auto_handle_{}", index), handle_rect);
    crate::widgets::hint::hover(ui.ctx(), &handle_resp, t!("hint.pr.auto_split"));
    let press_on_handle = ui
        .input(|i| i.pointer.press_origin())
        .is_some_and(|p| handle_rect.contains(p));
    if press_on_handle && handle_resp.dragged() {
        crate::ui_kit::animation::cancel_reset_anim(ui.ctx(), reset_id);
        let delta = handle_resp.drag_delta().y;
        panel.panel_height = (panel.panel_height - delta).clamp(
            yinhe_types::automation_panel_view::MIN_PANEL_HEIGHT,
            yinhe_types::automation_panel_view::MAX_PANEL_HEIGHT,
        );
        panel.dirty = true;
        ui.ctx().request_repaint();
    }
    if handle_resp.double_clicked() {
        let immediate = crate::ui_kit::animation::start_reset_anim(
            ui.ctx(),
            reset_id,
            &mut panel.panel_height,
            yinhe_types::automation_panel_view::DEFAULT_PANEL_HEIGHT,
            crate::ui_kit::animation::duration::PANEL,
        );
        if immediate {
            panel.panel_height = yinhe_types::automation_panel_view::DEFAULT_PANEL_HEIGHT;
            panel.dirty = true;
            ui.ctx().request_repaint();
        }
    }
}

/// combo 列通用的「图标按钮 + 下挂弹出菜单」外壳。
///
/// `content` 返回 `Some(v)` 表示已选择：关闭菜单并把 `v` 返回给调用方。
/// 宽度由调用方按内容测量传入，弹层统一按视口夹紧、限制高度并复用 egui
/// 弹层的定位/关闭生命周期。
fn combo_menu<T>(
    ui: &mut egui::Ui,
    icon: egui_material_icons::MaterialIcon,
    tooltip: &str,
    width: f32,
    content: impl FnOnce(&mut egui::Ui, egui::Id) -> Option<T>,
) -> Option<T> {
    let resp = crate::widgets::hover::hover_button(
        ui,
        icon.codepoint,
        egui::FontId::new(crate::theme::ICON_FONT, icon.font_family()),
        crate::theme::text_label(),
        false,
        tooltip,
    );
    crate::widgets::hint::hover(ui.ctx(), &resp, tooltip);
    let width = crate::ui_kit::popup::clamp_width(ui.ctx(), width);
    let mut chosen = None;
    let _ = egui::Popup::from_toggle_button_response(&resp)
        .align(egui::RectAlign::BOTTOM_START)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .width(width)
        .show(|ui| {
            crate::ui_kit::popup::fit_width(ui, width);
            chosen = crate::widgets::menu::popup_scroll(ui, ("auto_combo_scroll", resp.id), |ui| {
                content(ui, resp.id)
            });
            if chosen.is_some() {
                ui.close();
            }
        });
    chosen
}

/// 左侧 combo 列：上面是自动化目标，下面是锚点插值形状。
///
/// 返回需要应用的 `(tick, shape)`；有选中锚点时只改选中，否则改整条 lane。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub(crate) fn show_target_combo(
    ui: &mut egui::Ui,
    panel: &mut AutomationPanelView,
    combo_rect: egui::Rect,
    panels_area_rect: egui::Rect,
    editing_is_conductor: bool,
    channel: Option<u8>,
    lane: Option<&AutomationLane>,
) -> Option<Vec<(u32, SegmentShape)>> {
    let mut applied: Option<Vec<(u32, SegmentShape)>> = None;
    // Conductor 无设备通道：只列 Tempo（非 Tempo 编辑由 dispatch 层禁用）。
    let channel = if editing_is_conductor { None } else { channel };
    ui.painter().rect_filled(combo_rect, 0.0, theme::app_bg());
    let combo_inner = combo_rect.shrink(4.0);
    ui.scope_builder(egui::UiBuilder::new().max_rect(combo_inner), |ui| {
        let parent_clip = ui.clip_rect();
        ui.set_clip_rect(
            combo_inner
                .intersect(panels_area_rect)
                .intersect(parent_clip),
        );
        let layout = egui::Layout::top_down(egui::Align::Center);
        ui.with_layout(layout, |ui| {
            let targets = automation_targets(channel);
            let ctx = ui.ctx().clone();
            let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
            // 动态宽度：按最宽条目测量（原固定 140 会把长名截断）。
            let font = egui::TextStyle::Button.resolve(&ctx.global_style());
            let measure = |s: &str| {
                ctx.fonts_mut(|f| {
                    f.layout_no_wrap(s.to_owned(), font.clone(), egui::Color32::WHITE)
                        .size()
                        .x
                })
            };
            let mut content_w = measure(t!("automation.velocity").as_ref());
            for target in &targets {
                content_w = content_w.max(measure(&target.display_name()));
            }
            content_w = content_w.max(scale(340.0));
            let target_w = (content_w + scale(24.0)).clamp(scale(340.0), scale(420.0));
            combo_menu(
                ui,
                ICON_TIMELINE,
                t!("hint.pr.target_combo").as_ref(),
                target_w,
                |ui, combo_id| {
                    let mut picked = false;
                    // Conductor 与其他轨道显示范围一致（仅 Tempo 可编辑由 dispatch 层限制）
                    let vel_selected = panel.show_velocity;
                    if ui
                        .add(crate::widgets::menu::menu_item_button(
                            ui,
                            vel_selected,
                            t!("automation.velocity"),
                        ))
                        .clicked()
                    {
                        panel.show_velocity = true;
                        panel.dirty = true;
                        picked = true;
                    }
                    ui.separator();
                    for target in &targets {
                        let name = target.display_name();
                        let selected = !panel.show_velocity && panel.selected_target == *target;
                        if ui
                            .add(crate::widgets::menu::menu_item_button(ui, selected, name))
                            .clicked()
                        {
                            panel.selected_target = target.clone();
                            panel.show_velocity = false;
                            panel.dirty = true;
                            picked = true;
                        }
                    }
                    ui.separator();
                    // 统一 MIDI 参数选择器（编号/名称、十进制与 MSB:LSB、CC/RPN/NRPN）。
                    let picker_key = combo_id.with("am_param_picker_state");
                    let mut picker_state = ui
                        .ctx()
                        .data(|d| d.get_temp::<ParamPickerState>(picker_key))
                        .unwrap_or_else(|| {
                            let mut s = ParamPickerState::default();
                            if matches!(
                                panel.selected_target,
                                AutomationTarget::CC { .. }
                                    | AutomationTarget::Rpn { .. }
                                    | AutomationTarget::Nrpn { .. }
                            ) {
                                s.locate(Some(&panel.selected_target));
                            } else {
                                s.selected = None;
                            }
                            s
                        });
                    if picker_state.current != Some(panel.selected_target.clone()) {
                        if matches!(
                            panel.selected_target,
                            AutomationTarget::CC { .. }
                                | AutomationTarget::Rpn { .. }
                                | AutomationTarget::Nrpn { .. }
                        ) {
                            picker_state.locate(Some(&panel.selected_target));
                        } else {
                            picker_state.current = Some(panel.selected_target.clone());
                            picker_state.selected = None;
                            picker_state.query.clear();
                        }
                    }
                    let param_enabled = channel.is_some() && !editing_is_conductor;
                    match show_param_picker(
                        ui,
                        &Tokens::active(ui.ctx()),
                        &mut picker_state,
                        ParamPickerConfig {
                            id_salt: "am_inline_param_picker",
                            max_list_height: scale(150.0),
                            click_confirms: true,
                            enabled: param_enabled,
                        },
                    ) {
                        ParamPickerAction::None | ParamPickerAction::Selected(_) => {}
                        ParamPickerAction::Confirmed(target) => {
                            panel.selected_target = target;
                            panel.show_velocity = false;
                            panel.dirty = true;
                            picked = true;
                        }
                        ParamPickerAction::Cancelled => {
                            ui.close();
                        }
                    }
                    ui.ctx()
                        .data_mut(|d| d.insert_temp(picker_key, picker_state));
                    picked.then_some(())
                },
            );

            if let Some(lane) = lane.filter(|l| !l.events.is_empty()) {
                ui.add_space(2.0);
                let has_selection =
                    !panel.anchor_sel_rects.is_empty() || panel.anchor_members.is_some();
                // 有选中锚点时只改选中的；没有任何选中时改整条 lane。
                // 这里只需要数量与当前形状；不预先收集 tick 列表（菜单关闭时也
                // 每帧执行，全量 Vec 纯属浪费，实际 tick 列表在选中形状后生成）。
                let (anchor_count, current) = if has_selection {
                    let mut count = 0usize;
                    let mut first_shape = None;
                    for e in &lane.events {
                        if panel.accepts_anchor(e) {
                            count += 1;
                            if first_shape.is_none() {
                                first_shape = Some(e.shape);
                            }
                        }
                    }
                    let shape = first_shape
                        .or_else(|| lane.events.first().map(|e| e.shape))
                        .unwrap_or_else(|| lane.target.default_shape());
                    (count, shape)
                } else {
                    let shape = lane
                        .events
                        .first()
                        .map(|e| e.shape)
                        .unwrap_or_else(|| lane.target.default_shape());
                    (lane.events.len(), shape)
                };
                let step = t!("automation.step");
                let linear = t!("automation.linear");
                let selected_text = if has_selection {
                    t!("automation.shape_selected", n = anchor_count).to_string()
                } else {
                    t!("automation.shape_all", n = anchor_count).to_string()
                };
                let ctx = ui.ctx().clone();
                let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
                let text_w = [step.as_ref(), linear.as_ref(), selected_text.as_str()]
                    .into_iter()
                    .map(|label| crate::widgets::menu::measure_item_width(&ctx, label, None))
                    .fold(0.0, f32::max);
                let easing_w = scale(52.0) + scale(44.0) * 2.0 + scale(2.0) * 2.0;
                let shape_w = text_w.max(easing_w);
                if let Some(shape) = combo_menu(
                    ui,
                    ICON_SHOW_CHART,
                    t!("hint.pr.anchor_shape").as_ref(),
                    shape_w,
                    |ui, _combo_id| {
                        ui.label(selected_text.as_str());
                        ui.separator();
                        let curve_label = t!("automation.curve");
                        let mut chosen: Option<SegmentShape> = None;
                        if ui
                            .add(crate::widgets::menu::menu_item_button(
                                ui,
                                current == SegmentShape::Step,
                                step.as_ref(),
                            ))
                            .clicked()
                        {
                            chosen = Some(SegmentShape::Step);
                        }
                        if ui
                            .add(crate::widgets::menu::menu_item_button(
                                ui,
                                current.is_linear(),
                                linear.as_ref(),
                            ))
                            .clicked()
                        {
                            chosen = Some(SegmentShape::linear_curve());
                        }
                        ui.menu_button(curve_label.as_ref(), |ui| {
                            ui.set_min_width(crate::scaling::scaled_font(ui.ctx(), 230.0));
                            let mut row =
                                SlotRow::new().fixed(crate::scaling::scaled_font(ui.ctx(), 52.0));
                            for _ in EASING_DIRECTIONS {
                                row = row.fixed(crate::scaling::scaled_font(ui.ctx(), 44.0));
                            }
                            let row = row.gap(2.0).height(18.0);
                            for family in EASING_FAMILIES {
                                row.show(ui, &[], |cells| {
                                    cells.child(
                                        0,
                                        egui::Layout::top_down(egui::Align::Min),
                                        |ui| {
                                            ui.label(family.label());
                                        },
                                    );
                                    for (idx, direction) in EASING_DIRECTIONS.iter().enumerate() {
                                        cells.child(
                                            idx + 1,
                                            egui::Layout::top_down(egui::Align::Min),
                                            |ui| {
                                                let Some(preset) = preset_of(family, *direction)
                                                else {
                                                    return;
                                                };
                                                if ui
                                                    .add_sized(
                                                        [ui.available_width().max(1.0), 18.0],
                                                        egui::Button::new(direction.label())
                                                            .selected(current == preset.curve),
                                                    )
                                                    .clicked()
                                                {
                                                    chosen = Some(preset.curve);
                                                }
                                            },
                                        );
                                    }
                                });
                            }
                        });
                        chosen
                    },
                ) {
                    let ticks: Vec<(u32, SegmentShape)> = if has_selection {
                        lane.events
                            .iter()
                            .filter(|e| panel.accepts_anchor(e))
                            .map(|e| (e.tick, shape))
                            .collect()
                    } else {
                        lane.events.iter().map(|e| (e.tick, shape)).collect()
                    };
                    applied = Some(ticks);
                }
            }
            ui.add_space(4.0);
        });
    });
    applied
}

/// 在 24 个预设里按族/方向查一条（表很小，线性扫描即可）。
fn preset_of(family: EasingFamily, direction: EasingDirection) -> Option<&'static EasingPreset> {
    EASING_PRESETS
        .iter()
        .find(|p| p.family == family && p.direction == direction)
}

/// 面板左侧目标图标（combo 列）底部的关闭按钮：点谁删谁。
///
/// 位置在目标选择图标正下方（同一列），返回是否被点击
/// （调用方在遍历结束后从面板列表移除该索引）。
pub(crate) fn show_panel_close(ui: &mut egui::Ui, combo_rect: egui::Rect, index: usize) -> bool {
    const BTN: f32 = 18.0;
    let center = egui::pos2(combo_rect.center().x, combo_rect.max.y - BTN * 0.5 - 2.0);
    let btn_rect = egui::Rect::from_center_size(center, egui::vec2(BTN, BTN));
    let resp = ui.interact(
        btn_rect,
        ui.scope_id().with(("auto_panel_close", index)),
        egui::Sense::click(),
    );
    let color = crate::widgets::hover::hover_button_color(&resp, theme::text_label(), false);
    ui.painter().text(
        btn_rect.center(),
        egui::Align2::CENTER_CENTER,
        ICON_CLOSE.codepoint,
        egui::FontId::new(crate::theme::ICON_FONT, ICON_CLOSE.font_family()),
        color,
    );
    crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.pr.auto_remove"));
    resp.clicked()
}
