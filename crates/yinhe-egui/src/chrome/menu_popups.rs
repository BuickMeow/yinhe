use crate::audio_settings::AudioSettings;
use crate::file_loader::FileLoader;
use crate::widgets::action_menu::{ActionMenuExtra, MenuGroup, show_action_menu};
use eframe::egui;

use super::menu_actions::{
    EDIT_GROUPS, FILE_GROUPS, FileAction, OPERATION_GROUPS, PlayActions, PlayMenuAction,
};
use super::recent_files::{recent_files_section, recent_parent_width};
use crate::edit_action::EditAction;
use crate::view_interaction::FollowMode;
use yinhe_editor_core::profile::{Cap, Profile};
use yinhe_types::Orientation;

const RECENT_SUBMENU_OPEN_ID: &str = "recent_files_submenu_open";

pub fn show_file_menu(
    button: &egui::Response,
    file_loader: &FileLoader,
    has_active: bool,
    settings: &mut AudioSettings,
    pending_action: &mut Option<FileAction>,
    pending_open_path: &mut Option<String>,
) {
    let keybindings = &settings.keybindings;
    let top_bar = &mut settings.top_bar;
    let recent = &settings.recent_files;
    let recent_times = &settings.recent_file_times;

    let mut render = |ui: &mut egui::Ui, any_row_hovered: bool| {
        recent_files_section(ui, recent, recent_times, any_row_hovered, pending_open_path);
    };
    let has_recent = !recent.is_empty();
    // 黑乐谱工作区：隐藏“导入音频”而不是留下一个点了报错的入口。
    let mut project_items: Vec<FileAction> = Vec::with_capacity(3);
    project_items.push(FileAction::NewProject);
    project_items.push(FileAction::Open);
    if settings.profile.has(Cap::AudioTrack) {
        project_items.push(FileAction::ImportAudio);
    }
    let mut groups: Vec<MenuGroup<'_, FileAction>> = Vec::with_capacity(FILE_GROUPS.len());
    groups.push(MenuGroup::titled("menu.file.group.project", &project_items));
    groups.extend(FILE_GROUPS[1..].iter().map(|g| MenuGroup {
        title: g.title,
        items: g.items,
    }));
    let outcome = show_action_menu(
        button,
        &groups,
        has_active,
        false,
        file_loader.is_loading(),
        keybindings,
        Some(top_bar),
        pending_action,
        has_recent.then(|| ActionMenuExtra {
            after_group: 0,
            min_width: recent_parent_width(&button.ctx),
            render: &mut render,
        }),
    );
    if !outcome.popup_open {
        button
            .ctx
            .data_mut(|d| d.remove::<bool>(egui::Id::unique(RECENT_SUBMENU_OPEN_ID)));
    }
    if outcome.pinned_changed && !settings.ui_session.show_top_bar_customize {
        settings.save();
    }
}

pub fn show_edit_menu(
    button: &egui::Response,
    has_active: bool,
    selection_available: bool,
    settings: &mut AudioSettings,
    pending_action: &mut Option<EditAction>,
) {
    let keybindings = &settings.keybindings;
    let top_bar = &mut settings.top_bar;
    if show_action_menu(
        button,
        &EDIT_GROUPS,
        has_active,
        selection_available,
        false,
        keybindings,
        Some(top_bar),
        pending_action,
        None,
    )
    .pinned_changed
        && !settings.ui_session.show_top_bar_customize
    {
        settings.save();
    }
}

/// 操作菜单：框选后可批量执行的修改动作（删除/复制/移调/变速/翻转/清理/去重）。
pub fn show_operation_menu(
    button: &egui::Response,
    has_active: bool,
    selection_available: bool,
    settings: &mut AudioSettings,
    pending_action: &mut Option<EditAction>,
) {
    let outcome = {
        let keybindings = &settings.keybindings;
        let top_bar = &mut settings.top_bar;
        show_action_menu(
            button,
            &OPERATION_GROUPS,
            has_active,
            selection_available,
            false,
            keybindings,
            Some(top_bar),
            pending_action,
            None,
        )
    };
    if outcome.pinned_changed && !settings.ui_session.show_top_bar_customize {
        settings.save();
    }
}

pub fn show_play_menu(
    button: &egui::Response,
    ctx: &mut super::menu_actions::ActionBarContext<'_>,
    is_playing: bool,
    actions: &mut PlayActions,
) {
    let has_active = ctx.doc.is_some();
    let loop_enabled = ctx
        .doc
        .map(|d| d.edit.playback.loop_enabled())
        .unwrap_or(false);
    // 录音 / 写入自动化是 DAW 工作区独占（黑乐谱不提供）。
    let show_recording = ctx.settings.profile.has(Cap::Recording);
    let settings = &mut ctx.settings;
    let play_items_all = [
        PlayMenuAction::PlayPause {
            playing: is_playing,
        },
        PlayMenuAction::Stop,
        PlayMenuAction::Record {
            recording: ctx.is_recording,
        },
        PlayMenuAction::StepInput {
            active: ctx.step_input,
        },
        PlayMenuAction::TapTempo,
        PlayMenuAction::AutomationWrite {
            enabled: settings.automation_write,
        },
        PlayMenuAction::Loop {
            enabled: loop_enabled,
        },
        PlayMenuAction::LoopSelection,
    ];
    let play_items: Vec<PlayMenuAction> = play_items_all
        .into_iter()
        .filter(|a| show_recording || !a.recording_only())
        .collect();
    let groups = [MenuGroup::titled("menu.play.group.control", &play_items)];
    let mut pending = None;
    let pinned_changed = {
        let keybindings = &settings.keybindings;
        let top_bar = &mut settings.top_bar;
        show_action_menu(
            button,
            &groups,
            has_active,
            false,
            false,
            keybindings,
            Some(top_bar),
            &mut pending,
            None,
        )
        .pinned_changed
    };
    if pinned_changed && !settings.ui_session.show_top_bar_customize {
        settings.save();
    }
    if let Some(action) = pending {
        match action {
            PlayMenuAction::PlayPause { playing } => {
                if playing {
                    actions.pause_return = true;
                } else {
                    actions.toggle_play = true;
                }
            }
            PlayMenuAction::Stop => actions.stop_play = true,
            PlayMenuAction::Record { .. } => actions.record = true,
            PlayMenuAction::StepInput { .. } => actions.step = true,
            PlayMenuAction::TapTempo => actions.tap_tempo = true,
            PlayMenuAction::AutomationWrite { enabled } => {
                actions.set_automation_write = Some(!enabled);
            }
            PlayMenuAction::Loop { enabled } => actions.set_loop = Some(!enabled),
            PlayMenuAction::LoopSelection => actions.loop_selection = true,
        }
    }
}

/// 视图菜单：跟随档（单选）｜钢琴卷帘方向（单选）｜自动化面板显隐。
/// 点击结果：跟随直接写 `ctx.follow_mode`；方向与面板开关经 out 参数
/// 交回 `action_bar::show` 打包进 `ActionBarResponse`。
pub fn show_view_menu(
    button: &egui::Response,
    ctx: &mut super::menu_actions::ActionBarContext<'_>,
    out: &mut super::menu_actions::ActionBarResponse,
) {
    use super::menu_actions::{ViewAction, ViewAction as V};
    let has_active = ctx.doc.is_some();
    let loading = ctx.file_loader.is_loading();
    let vertical = ctx.orientation_vertical;
    let profile = ctx.settings.profile;
    // 自动化面板当前状态（无文档 = 关）与可用性（纵向瀑布流不提供 AM 视图）。
    let panels = ctx.doc.map(|d| d.edit.show_controller_panels);
    let panels_enabled = has_active && !vertical;
    let (edit_hud_visible, edit_hud_resting) = {
        let hud = &ctx.settings.layout.edit_hud;
        (!hud.hidden, hud.show_resting)
    };
    let follow_mode = &mut ctx.follow_mode;
    let settings = &mut ctx.settings;

    let workspace_items: Vec<ViewAction> = if Profile::Daw.available() {
        vec![
            V::Profile(Profile::Daw, profile == Profile::Daw),
            V::Profile(Profile::BlackMidi, profile == Profile::BlackMidi),
        ]
    } else {
        Vec::new()
    };
    let follow_items = [
        V::Follow(FollowMode::None, **follow_mode == FollowMode::None),
        V::Follow(FollowMode::Centered, **follow_mode == FollowMode::Centered),
        V::Follow(FollowMode::Page, **follow_mode == FollowMode::Page),
        V::Follow(
            FollowMode::Continuous,
            **follow_mode == FollowMode::Continuous,
        ),
    ];
    let control_items = [
        V::Orientation(Orientation::Horizontal, !vertical),
        V::Orientation(Orientation::Vertical, vertical),
        V::AutomationPanels {
            show: panels.unwrap_or(false),
            enabled: panels_enabled,
        },
        V::EditHud {
            show: edit_hud_visible,
        },
        V::EditHudRestingLine {
            show: edit_hud_resting,
        },
        V::CustomizeTopBar,
        V::CustomizePanels,
    ];
    let mut groups: Vec<MenuGroup<'_, ViewAction>> = Vec::with_capacity(3);
    if !workspace_items.is_empty() {
        groups.push(MenuGroup::titled(
            "menu.view.group.workspace",
            &workspace_items,
        ));
    }
    groups.push(MenuGroup::titled("menu.view.group.follow", &follow_items));
    groups.push(MenuGroup::titled("menu.view.group.display", &control_items));

    let mut pending: Option<ViewAction> = None;
    show_action_menu(
        button,
        &groups,
        has_active,
        false,
        loading,
        &settings.keybindings,
        None,
        &mut pending,
        None,
    );
    if let Some(action) = pending {
        match action {
            V::Profile(profile, _) => out.set_profile = Some(profile),
            V::Follow(mode, _) => **follow_mode = mode,
            V::Orientation(orientation, _) => out.set_orientation = Some(orientation),
            V::AutomationPanels { show, .. } => out.set_automation_panels = Some(!show),
            V::EditHud { show } => out.set_edit_hud_visible = Some(!show),
            V::EditHudRestingLine { show } => out.set_edit_hud_resting = Some(!show),
            V::CustomizeTopBar => out.customize_top_bar = true,
            V::CustomizePanels => out.customize_panels = true,
        }
    }
}
