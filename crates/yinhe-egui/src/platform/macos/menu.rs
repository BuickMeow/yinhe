use std::collections::HashMap;
use std::sync::{Mutex, OnceLock, mpsc};

use muda::{
    CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu,
    accelerator::{Accelerator, Code, Modifiers},
};
use rust_i18n::t;

use super::MenuAction;
use super::accelerator::combo_to_accelerator;
use super::window::{hide_app, hide_others, show_all_apps};
use yinhe_editor_core::follow::FollowMode;
use yinhe_editor_core::profile::{DAW_WORKSPACE_AVAILABLE, Profile};
use yinhe_editor_core::shortcuts::Keybindings;

static MENU_SENDER: Mutex<Option<mpsc::Sender<MenuAction>>> = Mutex::new(None);
static MENU_MAP: OnceLock<Mutex<HashMap<MenuId, MenuAction>>> = OnceLock::new();

thread_local! {
    pub(super) static NATIVE_MENU: OnceLock<NativeMenu> = const { OnceLock::new() };
}

pub(crate) trait MenuText: IsMenuItem {
    fn set_text(&self, text: &str);
    fn update_accelerator(&self, accelerator: Option<Accelerator>);
    fn set_enabled(&self, enabled: bool);
}

impl MenuText for MenuItem {
    fn set_text(&self, text: &str) {
        MenuItem::set_text(self, text);
    }
    fn update_accelerator(&self, accelerator: Option<Accelerator>) {
        if let Err(e) = MenuItem::set_accelerator(self, accelerator) {
            tracing::warn!("Failed to update menu accelerator: {e:?}");
        }
    }
    fn set_enabled(&self, enabled: bool) {
        MenuItem::set_enabled(self, enabled);
    }
}

impl MenuText for Submenu {
    fn set_text(&self, text: &str) {
        Submenu::set_text(self, text);
    }
    fn update_accelerator(&self, _accelerator: Option<Accelerator>) {}
    fn set_enabled(&self, enabled: bool) {
        Submenu::set_enabled(self, enabled);
    }
}

impl MenuText for PredefinedMenuItem {
    fn set_text(&self, _text: &str) {}
    fn update_accelerator(&self, _accelerator: Option<Accelerator>) {}
    fn set_enabled(&self, _enabled: bool) {}
}

impl MenuText for CheckMenuItem {
    fn set_text(&self, text: &str) {
        CheckMenuItem::set_text(self, text);
    }
    fn update_accelerator(&self, accelerator: Option<Accelerator>) {
        if let Err(e) = CheckMenuItem::set_accelerator(self, accelerator) {
            tracing::warn!("Failed to update menu accelerator: {e:?}");
        }
    }
    fn set_enabled(&self, enabled: bool) {
        CheckMenuItem::set_enabled(self, enabled);
    }
}

pub(super) struct NativeMenu {
    pub(super) _menu: Menu,
    pub(super) _items: Vec<(&'static str, Box<dyn MenuText>)>,
    pub(super) recent_submenu: Submenu,
    pub(super) recent_items: std::cell::RefCell<Vec<MenuItem>>,
    pub(super) follow_checks: Vec<(FollowMode, &'static str, CheckMenuItem)>,
    pub(super) profile_checks: Vec<(Profile, CheckMenuItem)>,
    pub(super) tool_checks: Vec<(crate::tool::Tool, CheckMenuItem)>,
    pub(super) orientation_checks: Vec<(yinhe_types::Orientation, &'static str, CheckMenuItem)>,
    pub(super) panels_check: CheckMenuItem,
    pub(super) edit_hud_check: CheckMenuItem,
    pub(super) edit_hud_resting_check: CheckMenuItem,
    pub(super) loop_check: CheckMenuItem,
}

pub(super) trait MenuActionFrom {
    fn to_menu_action(self) -> MenuAction;
}

impl MenuActionFrom for crate::chrome::action_bar::FileAction {
    fn to_menu_action(self) -> MenuAction {
        use crate::chrome::action_bar::FileAction;
        match self {
            FileAction::NewProject => MenuAction::NewProject,
            FileAction::Open => MenuAction::Open,
            FileAction::ImportAudio => MenuAction::ImportAudio,
            FileAction::ImportMidi => MenuAction::ImportMidi,
            FileAction::Welcome => MenuAction::Welcome,
            FileAction::Save => MenuAction::Save,
            FileAction::SaveAs => MenuAction::SaveAs,
            FileAction::CloseDocument => MenuAction::CloseDocument,
            FileAction::ExportAudio => MenuAction::ExportAudio,
            FileAction::ExportMidi => MenuAction::ExportMidi,
            FileAction::ExportMidi7z => MenuAction::ExportMidi7z,
            FileAction::ExportMidiMerge => MenuAction::ExportMidiMerge,
            FileAction::ExportFlp => MenuAction::ExportFlp,
            FileAction::ProjectSettings => MenuAction::ProjectSettings,
            FileAction::Settings => MenuAction::Settings,
            FileAction::Exit => MenuAction::Exit,
            FileAction::About => MenuAction::About,
        }
    }
}

impl MenuActionFrom for crate::edit_action::EditAction {
    fn to_menu_action(self) -> MenuAction {
        use crate::edit_action::EditAction;
        match self {
            EditAction::Undo => MenuAction::Undo,
            EditAction::Redo => MenuAction::Redo,
            EditAction::Cut => MenuAction::Cut,
            EditAction::Copy => MenuAction::Copy,
            EditAction::Paste => MenuAction::Paste,
            EditAction::PasteAtOriginal => MenuAction::PasteAtOriginal,
            EditAction::PasteFlipped => MenuAction::PasteFlipped,
            EditAction::SelectAll => MenuAction::SelectAll,
            EditAction::Deselect => MenuAction::Deselect,
            EditAction::SelectNotesOnly => MenuAction::SelectNotesOnly,
            EditAction::FilterSelection => MenuAction::FilterSelection,
            EditAction::Duplicate => MenuAction::Duplicate,
            EditAction::Delete => MenuAction::Delete,
            EditAction::TransposeUp => MenuAction::TransposeUp,
            EditAction::TransposeDown => MenuAction::TransposeDown,
            EditAction::OverlapRemover => MenuAction::OverlapRemover,
            EditAction::Humanize => MenuAction::Humanize,
            EditAction::FillGaps => MenuAction::FillGaps,
            EditAction::MergeNotes => MenuAction::MergeNotes,
            EditAction::LengthDouble => MenuAction::LengthDouble,
            EditAction::LengthHalf => MenuAction::LengthHalf,
            EditAction::FlipHorizontal => MenuAction::FlipHorizontal,
            EditAction::FlipVertical => MenuAction::FlipVertical,
            EditAction::GridSplit => MenuAction::GridSplit,
            EditAction::RiffTask => MenuAction::RiffTask,
            EditAction::WarpTask => MenuAction::WarpTask,
            EditAction::QuantizeNotes => MenuAction::QuantizeNotes,
            EditAction::SplitNotes => MenuAction::SplitNotes,
            EditAction::RasterizeRegions => MenuAction::RasterizeRegions,
            EditAction::MirrorCopyHorizontal => MenuAction::MirrorCopyHorizontal,
            EditAction::MirrorCopyVertical => MenuAction::MirrorCopyVertical,
        }
    }
}

impl MenuActionFrom for crate::insert_action::InsertAction {
    fn to_menu_action(self) -> MenuAction {
        MenuAction::Insert(self)
    }
}

pub(super) fn build_action_submenu<A>(
    map: &mut HashMap<muda::MenuId, MenuAction>,
    items: &mut Vec<(&'static str, Box<dyn MenuText>)>,
    title_key: &'static str,
    groups: &[crate::widgets::action_menu::MenuGroup<'_, A>],
    default_kb: &Keybindings,
) -> muda::Result<Submenu>
where
    A: Copy + MenuActionFrom + crate::chrome::action_bar::PopupRow,
{
    let mut rows: Vec<(&'static str, Box<dyn MenuText>)> = Vec::new();
    for (gi, group) in groups.iter().enumerate() {
        if gi > 0 {
            rows.push((title_key, Box::new(PredefinedMenuItem::separator())));
        }
        for &action in group.items {
            let accel = default_kb
                .get(action.action_id())
                .first()
                .and_then(combo_to_accelerator);
            let item = Box::new(MenuItem::new(t!(action.label_key()), true, accel));
            map.insert(item.id().clone(), action.to_menu_action());
            rows.push((action.label_key(), item));
        }
    }
    let refs: Vec<&dyn IsMenuItem> = rows
        .iter()
        .map(|(_, b)| b.as_ref() as &dyn IsMenuItem)
        .collect();
    let submenu = Submenu::with_items(t!(title_key), true, &refs)?;
    items.extend(rows);
    Ok(submenu)
}

pub(super) fn init_native_menu() -> muda::Result<()> {
    let mut map = HashMap::new();
    let mut items: Vec<(&'static str, Box<dyn MenuText>)> = Vec::new();
    let cmd = Modifiers::SUPER;
    let default_kb = Keybindings::default();

    let about_item = Box::new(MenuItem::new(t!("menu.about"), true, None));
    map.insert(about_item.id().clone(), MenuAction::About);
    let settings_item = Box::new(MenuItem::new(
        t!("menu.settings"),
        true,
        Some(Accelerator::new(Some(cmd), Code::Comma)),
    ));
    map.insert(settings_item.id().clone(), MenuAction::Settings);
    let hide_item = Box::new(MenuItem::new(
        t!("menu.hide"),
        true,
        Some(Accelerator::new(Some(cmd), Code::KeyH)),
    ));
    map.insert(hide_item.id().clone(), MenuAction::Hide);
    let hide_others_item = Box::new(MenuItem::new(
        t!("menu.hide_others"),
        true,
        Some(Accelerator::new(Some(cmd | Modifiers::SHIFT), Code::KeyH)),
    ));
    map.insert(hide_others_item.id().clone(), MenuAction::HideOthers);
    let show_all_item = Box::new(MenuItem::new(t!("menu.show_all"), true, None));
    map.insert(show_all_item.id().clone(), MenuAction::ShowAll);
    let quit_item = Box::new(MenuItem::new(
        t!("menu.quit"),
        true,
        Some(Accelerator::new(Some(cmd), Code::KeyQ)),
    ));
    map.insert(quit_item.id().clone(), MenuAction::Exit);
    let sep = PredefinedMenuItem::separator();
    let app_items: Vec<&dyn IsMenuItem> = vec![
        about_item.as_ref(),
        &sep,
        settings_item.as_ref(),
        &sep,
        hide_item.as_ref(),
        hide_others_item.as_ref(),
        show_all_item.as_ref(),
        &sep,
        quit_item.as_ref(),
    ];
    let app_menu = Submenu::with_items("Yinhe", true, &app_items)?;

    let file_menu = build_action_submenu(
        &mut map,
        &mut items,
        "menu.file",
        &crate::chrome::action_bar::FILE_GROUPS[..4],
        &default_kb,
    )?;
    let recent_submenu = Submenu::new(t!("menu.recent_files"), false);
    file_menu.insert(&recent_submenu, 2)?;

    let edit_menu = build_action_submenu(
        &mut map,
        &mut items,
        "menu.edit",
        &crate::chrome::action_bar::EDIT_GROUPS,
        &default_kb,
    )?;
    // 轨道编组不在 EditAction 里（它是上下文动作），单独挂到编辑菜单末尾。
    let group_item = Box::new(MenuItem::new(
        t!("arrange.group_tracks"),
        true,
        Some(Accelerator::new(Some(cmd), Code::KeyG)),
    ));
    map.insert(group_item.id().clone(), MenuAction::TrackGroup);
    let group_sep = Box::new(PredefinedMenuItem::separator());
    edit_menu.append(group_sep.as_ref())?;
    edit_menu.append(group_item.as_ref())?;
    items.push(("arrange.group_tracks", group_item));

    // 操作菜单：框选后的批量修改动作（从编辑菜单分离）。
    let operation_menu = build_action_submenu(
        &mut map,
        &mut items,
        "menu.operation",
        &crate::chrome::action_bar::OPERATION_GROUPS,
        &default_kb,
    )?;

    // 插入菜单（3 组：音轨 / 全局事件 / 音轨事件；无快捷键）。
    let insert_menu = build_action_submenu(
        &mut map,
        &mut items,
        "menu.insert",
        &crate::chrome::insert_actions::INSERT_GROUPS,
        &default_kb,
    )?;

    let play_item = Box::new(MenuItem::new(
        t!("shortcuts.play_toggle"),
        true,
        default_kb
            .get(yinhe_editor_core::shortcuts::ACTION_TOGGLE_PLAY)
            .first()
            .and_then(combo_to_accelerator),
    ));
    map.insert(play_item.id().clone(), MenuAction::TogglePlay);
    let stop_item = Box::new(MenuItem::new(
        t!("shortcuts.stop"),
        true,
        default_kb
            .get(yinhe_editor_core::shortcuts::ACTION_STOP)
            .first()
            .and_then(combo_to_accelerator),
    ));
    map.insert(stop_item.id().clone(), MenuAction::Stop);
    let record_item = Box::new(MenuItem::new(t!("menu.record"), true, None));
    map.insert(record_item.id().clone(), MenuAction::ToggleRecord);
    let step_item = Box::new(MenuItem::new(t!("menu.step_input"), true, None));
    map.insert(step_item.id().clone(), MenuAction::ToggleStepInput);
    let tap_item = Box::new(MenuItem::new(t!("menu.tap_tempo"), true, None));
    map.insert(tap_item.id().clone(), MenuAction::TapTempo);
    let loop_item = Box::new(CheckMenuItem::new(t!("menu.loop"), true, false, None));
    map.insert(loop_item.id().clone(), MenuAction::ToggleLoop);
    let loop_selection_item = Box::new(MenuItem::new(t!("menu.loop_selection"), true, None));
    map.insert(loop_selection_item.id().clone(), MenuAction::LoopSelection);

    const FOLLOW_MODES: [(FollowMode, &str); 4] = [
        (FollowMode::None, "follow.none"),
        (FollowMode::Centered, "follow.centered"),
        (FollowMode::Page, "follow.page"),
        (FollowMode::Continuous, "follow.continuous"),
    ];
    let mut follow_checks: Vec<(FollowMode, &'static str, CheckMenuItem)> = Vec::new();
    for (mode, key) in FOLLOW_MODES {
        let item = CheckMenuItem::new(t!(key), true, false, None);
        map.insert(item.id().clone(), MenuAction::SetFollowMode(mode));
        follow_checks.push((mode, key, item));
    }
    // 跟随已移入视图菜单（播放菜单只留走带控制）。
    let sep_play = PredefinedMenuItem::separator();
    let play_items: Vec<&dyn IsMenuItem> = vec![
        play_item.as_ref(),
        stop_item.as_ref(),
        &sep_play,
        record_item.as_ref(),
        step_item.as_ref(),
        tap_item.as_ref(),
        loop_item.as_ref(),
        loop_selection_item.as_ref(),
    ];
    let play_menu = Submenu::with_items(t!("menu.playback"), true, &play_items)?;

    // ── 视图子菜单：跟随档 / 钢琴卷帘方向 / 自动化面板显隐 ──
    const ORIENTATIONS: [(yinhe_types::Orientation, &str); 2] = [
        (
            yinhe_types::Orientation::Horizontal,
            "menu.orientation.horizontal",
        ),
        (
            yinhe_types::Orientation::Vertical,
            "menu.orientation.vertical",
        ),
    ];
    let mut orientation_checks: Vec<(yinhe_types::Orientation, &'static str, CheckMenuItem)> =
        Vec::new();
    for (orientation, key) in ORIENTATIONS {
        let item = CheckMenuItem::new(t!(key), true, false, None);
        map.insert(item.id().clone(), MenuAction::SetOrientation(orientation));
        items.push((key, Box::new(item.clone())));
        orientation_checks.push((orientation, key, item));
    }
    let panels_item = CheckMenuItem::new(t!("menu.automation_panels"), true, false, None);
    map.insert(panels_item.id().clone(), MenuAction::ToggleAutomationPanels);
    items.push(("menu.automation_panels", Box::new(panels_item.clone())));
    let edit_hud_item = CheckMenuItem::new(t!("menu.edit_hud"), true, false, None);
    map.insert(edit_hud_item.id().clone(), MenuAction::ToggleEditHud);
    items.push(("menu.edit_hud", Box::new(edit_hud_item.clone())));
    let edit_hud_resting_item =
        CheckMenuItem::new(t!("menu.edit_hud_resting_line"), true, false, None);
    map.insert(
        edit_hud_resting_item.id().clone(),
        MenuAction::ToggleEditHudRestingLine,
    );
    items.push((
        "menu.edit_hud_resting_line",
        Box::new(edit_hud_resting_item.clone()),
    ));
    let customize_panels_item = MenuItem::new(t!("menu.view.customize_panels"), true, None);
    map.insert(
        customize_panels_item.id().clone(),
        MenuAction::CustomizePanels,
    );
    items.push((
        "menu.view.customize_panels",
        Box::new(customize_panels_item.clone()),
    ));

    // 工作区子菜单：DAW / 黑乐谱（单选勾选）。DAW 暂隐藏时不生成该子菜单。
    const PROFILES: [(Profile, &str); 2] = [
        (Profile::Daw, "menu.workspace.daw"),
        (Profile::BlackMidi, "menu.workspace.black_midi"),
    ];
    let mut profile_checks: Vec<(Profile, CheckMenuItem)> = Vec::new();
    let mut profile_menu: Option<Submenu> = None;
    if DAW_WORKSPACE_AVAILABLE {
        for (profile, key) in PROFILES {
            let item = CheckMenuItem::new(t!(key), true, false, None);
            map.insert(item.id().clone(), MenuAction::SetProfile(profile));
            items.push((key, Box::new(item.clone())));
            profile_checks.push((profile, item));
        }
        let profile_refs: Vec<&dyn IsMenuItem> = profile_checks
            .iter()
            .map(|(_, item)| item as &dyn IsMenuItem)
            .collect();
        profile_menu = Some(Submenu::with_items(
            t!("menu.view.group.workspace"),
            true,
            &profile_refs,
        )?);
    }

    let sep_view = PredefinedMenuItem::separator();
    let mut view_items: Vec<&dyn IsMenuItem> = Vec::new();
    if let Some(menu) = &profile_menu {
        view_items.push(menu);
        view_items.push(&sep_view);
    }
    for (_, _, item) in &follow_checks {
        view_items.push(item);
    }
    view_items.push(&sep_view);
    for (_, _, item) in &orientation_checks {
        view_items.push(item);
    }
    view_items.push(&panels_item);
    view_items.push(&edit_hud_item);
    view_items.push(&edit_hud_resting_item);
    let view_menu = Submenu::with_items(t!("menu.view"), true, &view_items)?;
    if let Some(menu) = &profile_menu {
        items.push(("menu.view.group.workspace", Box::new(menu.clone())));
    }

    // ── 工具子菜单（单选勾选；与 transport bar 工具菜单保持一致）──
    let mut tool_checks: Vec<(crate::tool::Tool, CheckMenuItem)> = Vec::new();
    for tool in crate::tool::ALL_TOOLS {
        let accel = default_kb
            .get(tool.action_id())
            .first()
            .and_then(combo_to_accelerator);
        let item = CheckMenuItem::new(t!(tool.label_key()), true, false, accel);
        map.insert(item.id().clone(), MenuAction::SetTool(tool));
        items.push((tool.label_key(), Box::new(item.clone())));
        tool_checks.push((tool, item));
    }
    let tool_refs: Vec<&dyn IsMenuItem> = tool_checks
        .iter()
        .map(|(_, i)| i as &dyn IsMenuItem)
        .collect();
    let tools_menu = Submenu::with_items(t!("menu.tools"), true, &tool_refs)?;

    let menu_items: Vec<&dyn IsMenuItem> = vec![
        &app_menu,
        &file_menu,
        &edit_menu,
        &operation_menu,
        &view_menu,
        &insert_menu,
        &play_menu,
        &tools_menu,
    ];
    let menu = Menu::with_items(&menu_items)?;
    menu.init_for_nsapp();

    items.push(("shortcuts.play_toggle", play_item));
    items.push(("shortcuts.stop", stop_item));
    items.push(("menu.record", record_item));
    items.push(("menu.step_input", step_item));
    items.push(("menu.tap_tempo", tap_item));
    items.push(("menu.about", about_item));
    items.push(("menu.settings", settings_item));
    items.push(("menu.hide", hide_item));
    items.push(("menu.hide_others", hide_others_item));
    items.push(("menu.show_all", show_all_item));
    items.push(("menu.quit", quit_item));
    items.push(("menu.file", Box::new(file_menu)));
    items.push(("menu.edit", Box::new(edit_menu)));
    items.push(("menu.operation", Box::new(operation_menu)));
    items.push(("menu.view", Box::new(view_menu)));
    items.push(("menu.insert", Box::new(insert_menu)));
    items.push(("menu.playback", Box::new(play_menu)));
    items.push(("menu.tools", Box::new(tools_menu)));
    items.push(("menu.app", Box::new(app_menu)));

    let _ = MENU_MAP.set(Mutex::new(map));
    NATIVE_MENU.with(|cell| {
        let _ = cell.set(NativeMenu {
            _menu: menu,
            _items: items,
            recent_submenu,
            recent_items: std::cell::RefCell::new(Vec::new()),
            follow_checks,
            profile_checks,
            tool_checks,
            orientation_checks,
            panels_check: panels_item,
            edit_hud_check: edit_hud_item.clone(),
            edit_hud_resting_check: edit_hud_resting_item.clone(),
            loop_check: (*loop_item).clone(),
        });
    });

    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if let Some(map_lock) = MENU_MAP.get()
                && let Ok(map) = map_lock.lock()
                && let Some(action) = map.get(event.id())
            {
                match action {
                    MenuAction::Hide => hide_app(),
                    MenuAction::HideOthers => hide_others(),
                    MenuAction::ShowAll => show_all_apps(),
                    other => {
                        if let Ok(sender_guard) = MENU_SENDER.lock()
                            && let Some(tx) = sender_guard.as_ref()
                        {
                            let _ = tx.send(other.clone());
                        }
                    }
                }
            }
        }));
    }));
    Ok(())
}

pub(super) fn menu_sender() -> &'static Mutex<Option<mpsc::Sender<MenuAction>>> {
    &MENU_SENDER
}
pub(super) fn menu_map() -> &'static OnceLock<Mutex<HashMap<MenuId, MenuAction>>> {
    &MENU_MAP
}
