//! 插入菜单：动作定义、分组（带副标题）与 popup 渲染。
//!
//! 插入位置规则（详见 `app::insert`）：
//! - 全局事件（标签/BPM/拍号/调号/歌词/和弦）只取播放指示线 tick；
//! - 音轨事件（PC/自动化/轨内歌词/和弦）取「选中音轨 × 指示线」，
//!   多选音轨时每条轨各插一个；无选中回退到最后一条普通轨；
//! - 歌词/和弦自动分流：选中普通轨 → 轨内版；否则（含仅选中 Conductor）→ 全局版。

use crate::audio_settings::AudioSettings;
use crate::insert_action::InsertAction;
use crate::widgets::action_menu::{MenuGroup, PopupRow, show_action_menu};
use yinhe_editor_core::audio_settings::top_bar::INSERT_PIN_IDS;

impl PopupRow for InsertAction {
    fn pinned_index(self) -> usize {
        self.pinned_index()
    }

    fn top_bar_id(self) -> &'static str {
        INSERT_PIN_IDS[self.pinned_index()]
    }

    fn has_pin(self) -> bool {
        true
    }

    fn action_id(self) -> &'static str {
        ""
    }

    fn icon(self) -> egui_material_icons::MaterialIcon {
        InsertAction::icon(self)
    }
    fn label_key(self) -> &'static str {
        InsertAction::label_key(self)
    }

    fn is_enabled(self, has_active: bool, _loading: bool) -> bool {
        has_active
    }
}

/// 插入菜单分组：音轨（结构）｜全局事件｜音轨事件。
/// 桌面 popup 显示小标题；macOS 原生菜单只用分组间的分割线。
pub const INSERT_GROUPS: [MenuGroup<'static, InsertAction>; 3] = [
    MenuGroup::titled("menu.insert.group.structure", &[InsertAction::Track]),
    MenuGroup::titled(
        "menu.insert.group.global",
        &[
            InsertAction::Marker,
            InsertAction::Bpm,
            InsertAction::TimeSig,
            InsertAction::KeySig,
            InsertAction::Lyrics,
            InsertAction::Chord,
        ],
    ),
    MenuGroup::titled(
        "menu.insert.group.track_events",
        &[InsertAction::ProgramChange, InsertAction::Automation],
    ),
];

/// 渲染插入菜单（按钮 toggle popup）。返回本帧被点击的动作。
pub fn show_insert_menu(
    button: &egui::Response,
    has_active: bool,
    settings: &mut AudioSettings,
) -> Option<InsertAction> {
    let mut pending = None;
    let outcome = {
        let keybindings = &settings.keybindings;
        let top_bar = &mut settings.top_bar;
        show_action_menu(
            button,
            &INSERT_GROUPS,
            has_active,
            // 插入不需要既有选择：无选中时音轨类项回退到最后一条普通轨。
            false,
            false,
            keybindings,
            Some(top_bar),
            &mut pending,
            None,
        )
    };
    if outcome.pinned_changed && !settings.ui_session.show_top_bar_customize {
        settings.save();
    }
    pending
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 菜单项文案 key 不重复（防复制粘贴时漏改）。
    #[test]
    fn insert_labels_are_unique() {
        let all = [
            InsertAction::Track,
            InsertAction::Marker,
            InsertAction::Bpm,
            InsertAction::TimeSig,
            InsertAction::KeySig,
            InsertAction::Lyrics,
            InsertAction::Chord,
            InsertAction::ProgramChange,
            InsertAction::Automation,
        ];
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(a.label_key(), b.label_key(), "文案 key 重复: {a:?}");
            }
        }
    }
}
