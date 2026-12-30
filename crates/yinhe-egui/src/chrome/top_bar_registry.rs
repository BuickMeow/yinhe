//! 顶部操作栏统一动作注册表：ID ↔ 菜单动作、图标、文案与岛分组。
//!
//! 菜单图钉、顶部栏按钮和自定义顶部栏弹窗都从这里解析同一份 ID 列表。

use egui_material_icons::MaterialIcon;
use yinhe_editor_core::audio_settings::top_bar::{
    EDIT_PIN_IDS, FILE_PIN_IDS, INSERT_PIN_IDS, PLAY_PIN_IDS, TopBarIsland,
};
use yinhe_editor_core::profile::Cap;

use super::menu_actions::{FileAction, PlayMenuAction};
use crate::audio_settings::AudioSettings;
use crate::edit_action::EditAction;
use crate::insert_action::InsertAction;
use crate::widgets::action_menu::PopupRow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TopBarAction {
    File(FileAction),
    Edit(EditAction),
    Insert(InsertAction),
    Play(PlayMenuAction),
}

/// 播放动作的静态占位状态（仅用于注册表图标/文案展示与默认解析）。
pub fn static_play_actions() -> [PlayMenuAction; 8] {
    [
        PlayMenuAction::PlayPause { playing: false },
        PlayMenuAction::Stop,
        PlayMenuAction::Record { recording: false },
        PlayMenuAction::StepInput { active: false },
        PlayMenuAction::TapTempo,
        PlayMenuAction::AutomationWrite { enabled: false },
        PlayMenuAction::Loop { enabled: false },
        PlayMenuAction::LoopSelection,
    ]
}

impl TopBarAction {
    pub fn top_bar_id(self) -> &'static str {
        match self {
            Self::File(a) => a.top_bar_id(),
            Self::Edit(a) => a.top_bar_id(),
            Self::Insert(a) => a.top_bar_id(),
            Self::Play(a) => a.top_bar_id(),
        }
    }

    pub fn island(self) -> TopBarIsland {
        TopBarIsland::of_id(self.top_bar_id()).unwrap_or(TopBarIsland::Operation)
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::File(a) => PopupRow::label_key(a),
            Self::Edit(a) => PopupRow::label_key(a),
            Self::Insert(a) => PopupRow::label_key(a),
            Self::Play(a) => PopupRow::label_key(a),
        }
    }

    pub fn label(self) -> String {
        rust_i18n::t!(self.label_key()).to_string()
    }

    pub fn icon(self) -> MaterialIcon {
        match self {
            Self::File(a) => PopupRow::icon(a),
            Self::Edit(a) => PopupRow::icon(a),
            Self::Insert(a) => PopupRow::icon(a),
            Self::Play(a) => PopupRow::icon(a),
        }
    }

    pub fn icon_rotation(self) -> f32 {
        match self {
            Self::File(a) => PopupRow::icon_rotation(a),
            Self::Edit(a) => PopupRow::icon_rotation(a),
            Self::Insert(a) => PopupRow::icon_rotation(a),
            Self::Play(a) => PopupRow::icon_rotation(a),
        }
    }

    pub fn action_id(self) -> &'static str {
        match self {
            Self::File(a) => PopupRow::action_id(a),
            Self::Edit(a) => PopupRow::action_id(a),
            Self::Insert(a) => PopupRow::action_id(a),
            Self::Play(a) => PopupRow::action_id(a),
        }
    }

    pub fn needs_selection(self) -> bool {
        match self {
            Self::File(a) => PopupRow::needs_selection(a),
            Self::Edit(a) => PopupRow::needs_selection(a),
            Self::Insert(a) => PopupRow::needs_selection(a),
            Self::Play(a) => PopupRow::needs_selection(a),
        }
    }

    pub fn is_enabled(self, has_active: bool, loading: bool) -> bool {
        match self {
            Self::File(a) => PopupRow::is_enabled(a, has_active, loading),
            Self::Edit(a) => PopupRow::is_enabled(a, has_active, loading),
            Self::Insert(a) => PopupRow::is_enabled(a, has_active, loading),
            Self::Play(a) => PopupRow::is_enabled(a, has_active, loading),
        }
    }

    pub fn icon_accent(self) -> Option<egui::Color32> {
        match self {
            Self::Play(a) => PopupRow::icon_accent(a),
            _ => None,
        }
    }

    pub fn is_selected(self) -> bool {
        match self {
            Self::Play(a) => PopupRow::is_selected(a),
            _ => false,
        }
    }

    pub fn is_recording_only(self) -> bool {
        match self {
            Self::Play(a) => a.recording_only(),
            _ => false,
        }
    }
}

impl PopupRow for TopBarAction {
    fn pinned_index(self) -> usize {
        match self {
            Self::File(a) => a.pinned_index(),
            Self::Edit(a) => a.pinned_index(),
            Self::Insert(a) => a.pinned_index(),
            Self::Play(a) => a.pinned_index(),
        }
    }

    fn top_bar_id(self) -> &'static str {
        TopBarAction::top_bar_id(self)
    }

    fn action_id(self) -> &'static str {
        TopBarAction::action_id(self)
    }

    fn icon(self) -> MaterialIcon {
        TopBarAction::icon(self)
    }

    fn icon_rotation(self) -> f32 {
        TopBarAction::icon_rotation(self)
    }

    fn label_key(self) -> &'static str {
        TopBarAction::label_key(self)
    }

    fn is_enabled(self, has_active: bool, loading: bool) -> bool {
        TopBarAction::is_enabled(self, has_active, loading)
    }

    fn needs_selection(self) -> bool {
        TopBarAction::needs_selection(self)
    }

    fn icon_accent(self) -> Option<egui::Color32> {
        TopBarAction::icon_accent(self)
    }

    fn is_selected(self) -> bool {
        TopBarAction::is_selected(self)
    }
}

fn action_for_id(id: &str, play_actions: &[PlayMenuAction; 8]) -> Option<TopBarAction> {
    if let Some(i) = FILE_PIN_IDS.iter().position(|x| *x == id) {
        return FileAction::ALL
            .iter()
            .find(|a| a.pinned_index() == i)
            .copied()
            .map(TopBarAction::File);
    }
    if let Some(i) = EDIT_PIN_IDS.iter().position(|x| *x == id) {
        return EditAction::ALL
            .iter()
            .find(|a| a.pinned_index() == i)
            .copied()
            .map(TopBarAction::Edit);
    }
    if let Some(i) = INSERT_PIN_IDS.iter().position(|x| *x == id) {
        return InsertAction::ALL
            .iter()
            .find(|a| a.pinned_index() == i)
            .copied()
            .map(TopBarAction::Insert);
    }
    if let Some(i) = PLAY_PIN_IDS.iter().position(|x| *x == id) {
        return Some(TopBarAction::Play(play_actions[i]));
    }
    None
}

/// 按当前布局与工作区能力，解析出按岛分组顺序排列的可见顶部栏动作。
pub fn visible_items(
    settings: &AudioSettings,
    play_actions: &[PlayMenuAction; 8],
) -> Vec<(TopBarIsland, TopBarAction)> {
    let show_recording = settings.profile.has(Cap::Recording);
    let mut out = Vec::new();
    for island in TopBarIsland::ALL {
        for id in &settings.top_bar.items {
            if TopBarIsland::of_id(id) != Some(island) {
                continue;
            }
            let Some(action) = action_for_id(id, play_actions) else {
                continue;
            };
            if action.is_recording_only() && !show_recording {
                continue;
            }
            out.push((island, action));
        }
    }
    out
}

/// 是否至少有一个会渲染出来的钉住动作（按当前工作区能力过滤录音项）。
pub fn has_any_pinned(settings: &AudioSettings) -> bool {
    !visible_items(settings, &static_play_actions()).is_empty()
}

/// 自定义弹窗用：按默认菜单顺序列出全部可图钉动作。
pub fn all_registry_items() -> Vec<TopBarAction> {
    let play = static_play_actions();
    yinhe_editor_core::audio_settings::top_bar::TOP_BAR_ITEM_ORDER
        .iter()
        .filter_map(|id| action_for_id(id, &play))
        .collect()
}
