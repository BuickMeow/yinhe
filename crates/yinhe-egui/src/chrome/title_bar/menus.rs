//! 标题栏左侧常驻菜单条：文件 / 编辑 / 操作 / 视图 / 插入 / 播放（文字按钮）。
//!
//! 菜单按钮在 macOS 上也常驻显示（自定义 popup 提供菜单行图钉等交互），
//! macOS 原生菜单继续从同一份 `menu_actions` 动作定义构建。
//! 这里只产生 `ActionBarResponse` 动作集合，由主循环与快捷操作栏的
//! pinned/选区动作一起合并落地。

use eframe::egui;
use rust_i18n::t;

use super::super::action_bar::ActionBarContext;
use super::super::insert_actions::show_insert_menu;
use super::super::menu_actions::{ActionBarResponse, PlayActions};
use super::super::menu_popups::{
    show_edit_menu, show_file_menu, show_operation_menu, show_play_menu, show_view_menu,
};

/// 六个常驻菜单的文案 key（与标题栏显示顺序一致）。
const MENU_KEYS: [&str; crate::chrome::titlebar_layout::MENU_COUNT] = [
    "menu.file",
    "menu.edit",
    "menu.operation",
    "menu.view",
    "menu.insert",
    "menu.playback",
];

/// 按当前语言与字体缩放实测六个菜单文字按钮宽度。
pub(super) fn button_widths(ui: &egui::Ui) -> [f32; crate::chrome::titlebar_layout::MENU_COUNT] {
    MENU_KEYS
        .map(|key| crate::chrome::titlebar_layout::menu_button_width(ui.ctx(), t!(key).as_ref()))
}

/// 标题栏左侧菜单按钮与弹层。返回值与 `ActionBarResponse` 同构，
/// 供主循环与快捷操作栏响应合并。
pub(super) fn show(
    ui: &mut egui::Ui,
    menu_rect: egui::Rect,
    widths: &[f32; crate::chrome::titlebar_layout::MENU_COUNT],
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
        let btn_size =
            |idx: usize| egui::vec2(widths[idx], crate::chrome::titlebar_layout::MENU_BUTTON_H);

        let file_btn = menu_button(ui, "title_file_menu", t!("menu.file").as_ref(), btn_size(0));
        crate::widgets::a11y::set_command_id(&file_btn, "menu.file");
        if file_btn.hovered() {
            let m = crate::chrome::mod_key();
            hovered_hint = Some(format!("{} ({}N/{}O/{}S)", t!("hint.file_menu"), m, m, m));
        }

        let edit_btn = menu_button(ui, "title_edit_menu", t!("menu.edit").as_ref(), btn_size(1));
        crate::widgets::a11y::set_command_id(&edit_btn, "menu.edit");
        if edit_btn.hovered() {
            hovered_hint = Some(t!("hint.edit_menu").to_string());
        }

        let operation_btn = menu_button(
            ui,
            "title_operation_menu",
            t!("menu.operation").as_ref(),
            btn_size(2),
        );
        crate::widgets::a11y::set_command_id(&operation_btn, "menu.operation");
        if operation_btn.hovered() {
            hovered_hint = Some(t!("hint.operation_menu").to_string());
        }

        let view_btn = menu_button(ui, "title_view_menu", t!("menu.view").as_ref(), btn_size(3));
        crate::widgets::a11y::set_command_id(&view_btn, "menu.view");
        if view_btn.hovered() {
            hovered_hint = Some(t!("hint.view_menu").to_string());
        }

        let insert_btn = menu_button(
            ui,
            "title_insert_menu",
            t!("menu.insert").as_ref(),
            btn_size(4),
        );
        crate::widgets::a11y::set_command_id(&insert_btn, "menu.insert");
        if insert_btn.hovered() {
            hovered_hint = Some(t!("hint.insert_menu").to_string());
        }

        let is_playing = ctx
            .doc
            .map(|d| d.edit.playback.is_playing())
            .unwrap_or(false);
        let play_menu_btn = menu_button(
            ui,
            "title_play_menu",
            t!("menu.playback").as_ref(),
            btn_size(5),
        );
        crate::widgets::a11y::set_command_id(&play_menu_btn, "menu.play");
        if play_menu_btn.hovered() {
            hovered_hint = Some(t!("hint.play_menu").to_string());
        }

        // 菜单栏 hover 切换：任一菜单展开时，指针滑到其它菜单按钮就实时切换过去
        // （点击仍走各菜单自己的 toggle 逻辑，这里只处理纯悬停）。
        {
            let buttons = [
                &file_btn,
                &edit_btn,
                &operation_btn,
                &view_btn,
                &insert_btn,
                &play_menu_btn,
            ];
            let popup_ids = buttons.map(egui::Popup::default_response_id);
            let ctx_gui = ui.ctx();
            let any_open = popup_ids
                .iter()
                .any(|id| egui::Popup::is_id_open(ctx_gui, *id));
            if any_open
                && let Some(idx) = buttons.iter().position(|b| b.hovered() && !b.clicked())
                && !egui::Popup::is_id_open(ctx_gui, popup_ids[idx])
            {
                egui::Popup::open_id(ctx_gui, popup_ids[idx]);
            }
        }

        show_file_menu(
            &file_btn,
            ctx.file_loader,
            has_active,
            ctx.settings,
            &mut response.pending_file_action,
            &mut response.pending_open_path,
        );
        show_edit_menu(
            &edit_btn,
            has_active,
            selection_available,
            ctx.settings,
            &mut response.pending_edit_action,
        );
        show_operation_menu(
            &operation_btn,
            has_active,
            selection_available,
            ctx.settings,
            &mut response.pending_edit_action,
        );
        show_view_menu(
            &view_btn,
            ctx,
            &mut response.set_orientation,
            &mut response.set_automation_panels,
            &mut response.set_profile,
            &mut response.customize_top_bar,
        );
        if let Some(action) = show_insert_menu(&insert_btn, has_active, ctx.settings) {
            response.pending_insert_action = Some(action);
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

/// 标题栏菜单文字按钮：常态透明底（融进标题栏），仅悬停/按下给圆角底，不带下拉三角。
/// 宽度由调用方按当前语言实测传入，保证与标题避让使用的菜单条宽一致。
fn menu_button(ui: &mut egui::Ui, id: &str, label: &str, btn_size: egui::Vec2) -> egui::Response {
    ui.push_id(id, |ui| {
        crate::widgets::flat::flat_button_ghost_on(
            ui,
            egui::RichText::new(label)
                .font(crate::chrome::titlebar_layout::menu_text_font(ui.ctx()))
                .color(crate::theme::text_primary()),
            btn_size,
            crate::theme::workspace_bg(),
        )
    })
    .inner
}
