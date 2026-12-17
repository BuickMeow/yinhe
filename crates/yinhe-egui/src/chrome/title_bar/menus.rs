//! 标题栏左侧常驻菜单条：文件 / 编辑 / 操作 / 视图 / 插入 / 播放。
//!
//! 菜单按钮在 macOS 上也常驻显示（自定义 popup 提供菜单行图钉等交互），
//! macOS 原生菜单继续从同一份 `menu_actions` 动作定义构建。
//! 这里只产生 `ActionBarResponse` 动作集合，由主循环与快捷操作栏的
//! pinned/选区动作一起合并落地。

use eframe::egui;
use egui_material_icons::icons::*;
use rust_i18n::t;

use super::super::action_bar::ActionBarContext;
use super::super::insert_actions::show_insert_menu;
use super::super::menu_actions::{ActionBarResponse, PlayActions};
use super::super::menu_popups::{
    show_edit_menu, show_file_menu, show_operation_menu, show_play_menu, show_view_menu,
};

/// 标题栏左侧菜单按钮与弹层。返回值与 `ActionBarResponse` 同构，
/// 供主循环与快捷操作栏响应合并。
pub(super) fn show(
    ui: &mut egui::Ui,
    menu_rect: egui::Rect,
    ctx: &mut ActionBarContext<'_>,
) -> ActionBarResponse {
    let mut response = ActionBarResponse::default();
    let has_active = ctx.doc.is_some();
    let selection_available = ctx.selection_available;
    let mut play_actions = PlayActions::default();
    let mut hovered_hint: Option<String> = None;

    // 固定矩形内绘制，不向父 Ui 分配空间（否则顶栏面板会被逐帧撑高）。
    let mut strip_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(menu_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let ui = &mut strip_ui;
    {
        ui.spacing_mut().item_spacing.x = crate::chrome::titlebar_layout::MENU_BUTTON_GAP;
        let btn_size = egui::vec2(
            crate::chrome::titlebar_layout::MENU_BUTTON_SIZE,
            crate::chrome::titlebar_layout::MENU_BUTTON_SIZE,
        );

        let file_btn = menu_button(ui, "title_file_menu", ICON_DESCRIPTION, btn_size)
            .accessible_name(t!("hint.file_menu"));
        crate::widgets::a11y::set_command_id(&file_btn, "menu.file");
        if file_btn.hovered() {
            let m = crate::chrome::mod_key();
            hovered_hint = Some(format!("{} ({}N/{}O/{}S)", t!("hint.file_menu"), m, m, m));
        }
        show_file_menu(
            &file_btn,
            ctx.file_loader,
            has_active,
            ctx.settings,
            &mut response.pending_file_action,
            &mut response.pending_open_path,
        );

        let edit_btn = menu_button(ui, "title_edit_menu", ICON_EDIT_SQUARE, btn_size)
            .accessible_name(t!("hint.edit_menu"));
        crate::widgets::a11y::set_command_id(&edit_btn, "menu.edit");
        if edit_btn.hovered() {
            hovered_hint = Some(t!("hint.edit_menu").to_string());
        }
        show_edit_menu(
            &edit_btn,
            has_active,
            selection_available,
            ctx.settings,
            &mut response.pending_edit_action,
        );

        let operation_btn = menu_button(ui, "title_operation_menu", ICON_AUTO_FIX_HIGH, btn_size)
            .accessible_name(t!("hint.operation_menu"));
        crate::widgets::a11y::set_command_id(&operation_btn, "menu.operation");
        if operation_btn.hovered() {
            hovered_hint = Some(t!("hint.operation_menu").to_string());
        }
        show_operation_menu(
            &operation_btn,
            has_active,
            selection_available,
            ctx.settings,
            &mut response.pending_edit_action,
        );

        let view_btn = menu_button(ui, "title_view_menu", ICON_VISIBILITY, btn_size)
            .accessible_name(t!("hint.view_menu"));
        crate::widgets::a11y::set_command_id(&view_btn, "menu.view");
        if view_btn.hovered() {
            hovered_hint = Some(t!("hint.view_menu").to_string());
        }
        show_view_menu(
            &view_btn,
            ctx,
            &mut response.set_orientation,
            &mut response.set_automation_panels,
            &mut response.set_profile,
        );

        let insert_btn = menu_button(ui, "title_insert_menu", ICON_ADD_CIRCLE, btn_size)
            .accessible_name(t!("hint.insert_menu"));
        crate::widgets::a11y::set_command_id(&insert_btn, "menu.insert");
        if insert_btn.hovered() {
            hovered_hint = Some(t!("hint.insert_menu").to_string());
        }
        if let Some(action) = show_insert_menu(&insert_btn, has_active, ctx.settings) {
            response.pending_insert_action = Some(action);
        }

        let is_playing = ctx
            .doc
            .map(|d| d.edit.playback.is_playing())
            .unwrap_or(false);
        let play_menu_btn = menu_button(ui, "title_play_menu", ICON_PLAY_CIRCLE, btn_size)
            .accessible_name(t!("hint.play_menu"));
        crate::widgets::a11y::set_command_id(&play_menu_btn, "menu.play");
        if play_menu_btn.hovered() {
            hovered_hint = Some(t!("hint.play_menu").to_string());
        }
        show_play_menu(&play_menu_btn, ctx, is_playing, &mut play_actions);
    }

    // 「写入自动化」开关：直接落 settings（无需经 response 往返）。
    if let Some(enabled) = play_actions.set_automation_write {
        ctx.settings.automation_write = enabled;
        ctx.settings.save();
    }
    response.toggle_play = play_actions.toggle_play;
    response.pause_return = play_actions.pause_return;
    response.stop_play = play_actions.stop_play;
    response.record_toggle = play_actions.record;
    response.step_toggle = play_actions.step;
    response.tap_tempo = play_actions.tap_tempo;
    response.set_loop = play_actions.set_loop;
    response.loop_selection = play_actions.loop_selection;

    if let Some(hint) = hovered_hint {
        crate::widgets::hint::set(ui.ctx(), hint);
    }
    response
}

/// 在按钮右下角画一个朝下的实心小三角（菜单标识）。
/// 边长随控件缩放；不接触 rect 填充，仅叠加前景。
fn draw_corner_triangle(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let s = (rect.height() * 0.16).clamp(3.0, 6.0);
    let pad = s * 0.6;
    let br = egui::pos2(rect.max.x - pad, rect.max.y - pad);
    let p = [
        egui::pos2(br.x - s, br.y),
        egui::pos2(br.x, br.y),
        egui::pos2(br.x, br.y - s),
    ];
    painter.add(egui::Shape::convex_polygon(
        p.to_vec(),
        color,
        egui::Stroke::NONE,
    ));
}

fn menu_button(
    ui: &mut egui::Ui,
    id: &str,
    icon: egui_material_icons::MaterialIcon,
    btn_size: egui::Vec2,
) -> egui::Response {
    let resp = ui
        .push_id(id, |ui| {
            crate::widgets::flat::flat_button_filled(
                ui,
                icon.rich_text()
                    .size(crate::theme::TRANSPORT_BTN_FONT)
                    .color(crate::theme::text_primary()),
                btn_size,
                None,
                true,
            )
        })
        .inner;
    // 右下角三角：颜色取按钮此刻的图标色（hover/按下与图标一致），提示这是下拉菜单。
    let tri_color =
        crate::widgets::hover::hover_button_color(&resp, crate::theme::text_primary(), false);
    draw_corner_triangle(ui.painter(), resp.rect, tri_color);
    resp
}
