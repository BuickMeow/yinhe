use muda::MenuItem;
use rust_i18n::t;

use super::menu::{NATIVE_MENU, menu_map};
use yinhe_editor_core::follow::FollowMode;
use yinhe_editor_core::profile::Cap;

pub(super) fn refresh_native_menu_texts() {
    NATIVE_MENU.with(|cell| {
        if let Some(native) = cell.get() {
            for (key, item) in &native._items {
                item.set_text(&t!(*key));
            }
            native.recent_submenu.set_text(&t!("menu.recent_files"));
            for (_, key, item) in &native.follow_checks {
                item.set_text(&t!(*key));
            }
        }
    });
}

pub(super) fn refresh_recent_submenu(files: &[String]) {
    NATIVE_MENU.with(|cell| {
        let Some(native) = cell.get() else { return };
        let mut items = native.recent_items.borrow_mut();
        for item in items.drain(..) {
            let _ = native.recent_submenu.remove(&item);
            if let Some(lock) = menu_map().get()
                && let Ok(mut map) = lock.lock()
            {
                map.remove(item.id());
            }
        }
        native.recent_submenu.set_enabled(!files.is_empty());
        for path in files {
            let item = MenuItem::new(
                crate::chrome::action_bar::recent_display_name(path),
                true,
                None,
            );
            if let Some(lock) = menu_map().get()
                && let Ok(mut map) = lock.lock()
            {
                map.insert(
                    item.id().clone(),
                    super::MenuAction::OpenRecent(path.clone()),
                );
            }
            let _ = native.recent_submenu.append(&item);
            items.push(item);
        }
    });
}

/// 视图相关勾选与可用性同步（跟随档 / 工具单选 / 卷帘方向 / 自动化面板）。
pub(super) fn refresh_view_checks(
    mode: FollowMode,
    active: crate::tool::Tool,
    view: crate::platform::ViewMenuState,
) {
    use yinhe_types::Orientation;
    NATIVE_MENU.with(|cell| {
        if let Some(native) = cell.get() {
            for (profile, item) in &native.profile_checks {
                item.set_checked(*profile == view.profile);
            }
            for (key, item) in &native._items {
                if *key == "file.import_audio" {
                    item.set_enabled(view.profile.has(Cap::AudioTrack));
                }
                if *key == "menu.record" {
                    item.set_enabled(view.profile.has(Cap::Recording));
                }
            }
            for (m, _, item) in &native.follow_checks {
                item.set_checked(*m == mode);
            }
            for (tool, item) in &native.tool_checks {
                item.set_checked(*tool == active);
            }
            let current = if view.pr_vertical {
                Orientation::Vertical
            } else {
                Orientation::Horizontal
            };
            for (orientation, _, item) in &native.orientation_checks {
                item.set_checked(*orientation == current);
                item.set_enabled(view.has_active_doc);
            }
            native.panels_check.set_checked(view.show_automation_panels);
            native
                .panels_check
                .set_enabled(view.has_active_doc && !view.pr_vertical);
            native.edit_hud_check.set_checked(view.show_edit_hud);
            native
                .edit_hud_resting_check
                .set_checked(view.show_edit_hud_resting_line);
            native.loop_check.set_checked(view.loop_enabled);
            native.loop_check.set_enabled(view.has_active_doc);
        }
    });
}
