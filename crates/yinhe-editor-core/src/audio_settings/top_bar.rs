//! 顶部操作栏的统一图钉布局：所有菜单动作共用这一份有序可见列表。
//!
//! 菜单弹层里的图钉、顶部栏按钮、自定义顶部栏弹窗和顶部栏右键都读写同一份
//! [`TopBarLayout`]。旧配置里的 `pinned_*` 数组只在加载时迁移一次。

use serde::{Deserialize, Serialize};

/// 顶部栏的物品来源岛分组（同一岛的可见项在顶部栏内连续渲染）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TopBarIsland {
    File,
    Edit,
    Operation,
    Insert,
    Play,
}

impl TopBarIsland {
    pub const ALL: [Self; 5] = [
        Self::File,
        Self::Edit,
        Self::Operation,
        Self::Insert,
        Self::Play,
    ];

    /// 分组标题的 i18n key（与标题栏菜单同名）。
    pub const fn title_key(self) -> &'static str {
        match self {
            Self::File => "menu.file",
            Self::Edit => "menu.edit",
            Self::Operation => "menu.operation",
            Self::Insert => "menu.insert",
            Self::Play => "menu.playback",
        }
    }

    pub fn of_id(id: &str) -> Option<Self> {
        if id.starts_with("file.") {
            Some(Self::File)
        } else if id.starts_with("edit.") {
            Some(Self::Edit)
        } else if id.starts_with("op.") {
            Some(Self::Operation)
        } else if id.starts_with("insert.") {
            Some(Self::Insert)
        } else if id.starts_with("play.") {
            Some(Self::Play)
        } else {
            None
        }
    }
}

/// 文件菜单按 `FileAction::pinned_index()` 排列的稳定 ID。
pub const FILE_PIN_IDS: [&str; 17] = [
    "file.new_project",
    "file.open",
    "file.import_audio",
    "file.save",
    "file.save_as",
    "file.close_document",
    "file.export_audio",
    "file.export_midi",
    "file.project_settings",
    "file.settings",
    "file.exit",
    "file.welcome",
    "file.about",
    "file.import_midi",
    "file.export_midi_7z",
    "file.export_midi_merge",
    "file.export_flp",
];

/// 编辑/操作菜单按 `EditAction::pinned_index()` 排列的稳定 ID。
pub const EDIT_PIN_IDS: [&str; 31] = [
    "edit.undo",
    "edit.redo",
    "edit.cut",
    "edit.copy",
    "edit.paste",
    "edit.paste_at_original",
    "edit.paste_flipped",
    "edit.select_all",
    "edit.select_notes_only",
    "edit.filter_selection",
    "op.duplicate",
    "op.delete",
    "op.transpose_up",
    "op.transpose_down",
    "op.overlap_remover",
    "op.humanize",
    "op.fill_gaps",
    "op.merge_notes",
    "op.length_double",
    "op.length_half",
    "op.flip_horizontal",
    "op.flip_vertical",
    "op.grid_split",
    "edit.deselect",
    "op.rasterize_regions",
    "op.mirror_copy_horizontal",
    "op.mirror_copy_vertical",
    "op.riff_task",
    "op.warp_task",
    "op.quantize_notes",
    "op.split_notes",
];

/// 插入菜单按 `InsertAction::pinned_index()` 排列的稳定 ID。
pub const INSERT_PIN_IDS: [&str; 9] = [
    "insert.track",
    "insert.marker",
    "insert.bpm",
    "insert.timesig",
    "insert.keysig",
    "insert.lyrics",
    "insert.chord",
    "insert.program_change",
    "insert.automation",
];

/// 播放菜单按 `PlayMenuAction::pinned_index()` 排列的稳定 ID。
pub const PLAY_PIN_IDS: [&str; 8] = [
    "play.play_pause",
    "play.stop",
    "play.record",
    "play.step_input",
    "play.tap_tempo",
    "play.automation_write",
    "play.loop",
    "play.loop_selection",
];

/// 默认钉住的 12 个选区操作（与原快捷操作栏一致，不含去重两项）。
pub const DEFAULT_TOP_BAR_ITEMS: &[&str] = &[
    "op.delete",
    "op.duplicate",
    "op.transpose_up",
    "op.transpose_down",
    "op.length_half",
    "op.length_double",
    "op.flip_horizontal",
    "op.flip_vertical",
    "op.humanize",
    "op.fill_gaps",
    "op.merge_notes",
    "op.grid_split",
];

/// 全部可图钉菜单动作的默认展示顺序（按菜单内分组顺序）。
pub const TOP_BAR_ITEM_ORDER: &[&str] = &[
    // 文件
    "file.new_project",
    "file.open",
    "file.import_audio",
    "file.import_midi",
    "file.welcome",
    "file.save",
    "file.save_as",
    "file.close_document",
    "file.export_audio",
    "file.export_midi",
    "file.export_midi_7z",
    "file.export_midi_merge",
    "file.export_flp",
    "file.project_settings",
    "file.settings",
    "file.exit",
    "file.about",
    // 编辑
    "edit.undo",
    "edit.redo",
    "edit.cut",
    "edit.copy",
    "edit.paste",
    "edit.paste_at_original",
    "edit.paste_flipped",
    "edit.select_all",
    "edit.deselect",
    "edit.select_notes_only",
    "edit.filter_selection",
    // 操作
    "op.delete",
    "op.duplicate",
    "op.transpose_up",
    "op.transpose_down",
    "op.length_half",
    "op.length_double",
    "op.flip_horizontal",
    "op.flip_vertical",
    "op.humanize",
    "op.fill_gaps",
    "op.merge_notes",
    "op.grid_split",
    "op.rasterize_regions",
    "op.mirror_copy_horizontal",
    "op.mirror_copy_vertical",
    "op.overlap_remover",
    "op.riff_task",
    "op.warp_task",
    "op.quantize_notes",
    "op.split_notes",
    // 插入
    "insert.track",
    "insert.marker",
    "insert.bpm",
    "insert.timesig",
    "insert.keysig",
    "insert.lyrics",
    "insert.chord",
    "insert.program_change",
    "insert.automation",
    // 播放
    "play.play_pause",
    "play.stop",
    "play.record",
    "play.step_input",
    "play.tap_tempo",
    "play.automation_write",
    "play.loop",
    "play.loop_selection",
];

/// 是否是当前已知的顶部栏动作 ID。
pub fn is_known_top_bar_id(id: &str) -> bool {
    TOP_BAR_ITEM_ORDER.contains(&id)
}

/// 用户顶部栏布局：`items` 只保存**可见**项，顺序即显示顺序。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TopBarLayout {
    pub items: Vec<String>,
}

impl Default for TopBarLayout {
    fn default() -> Self {
        Self {
            items: DEFAULT_TOP_BAR_ITEMS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        }
    }
}

impl TopBarLayout {
    pub fn contains(&self, id: &str) -> bool {
        self.items.iter().any(|x| x == id)
    }

    /// 去重并剔除未知 ID；保留用户已调整的顺序。
    pub fn normalize(&mut self) {
        let mut seen = std::collections::HashSet::new();
        self.items
            .retain(|id| is_known_top_bar_id(id) && seen.insert(id.clone()));
    }

    /// 图钉开/关：关闭直接移除；打开按默认菜单顺序插到相邻项之间。
    pub fn toggle(&mut self, id: &str) {
        if !is_known_top_bar_id(id) {
            return;
        }
        if self.remove(id) {
            return;
        }
        let Some(target_order) = TOP_BAR_ITEM_ORDER.iter().position(|x| *x == id) else {
            return;
        };
        let pos = self
            .items
            .iter()
            .position(|cur| {
                TOP_BAR_ITEM_ORDER
                    .iter()
                    .position(|x| x == cur)
                    .is_some_and(|i| i > target_order)
            })
            .unwrap_or(self.items.len());
        self.items.insert(pos, id.to_string());
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|x| x != id);
        self.items.len() != before
    }

    /// 移动已有项到 `to`（按移除后的目标索引，越界夹到末尾）。
    pub fn move_item(&mut self, id: &str, to: usize) {
        let Some(from) = self.items.iter().position(|x| x == id) else {
            return;
        };
        let item = self.items.remove(from);
        let to = to.min(self.items.len());
        self.items.insert(to, item);
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_layout_matches_legacy_twelve_operations() {
        let layout = TopBarLayout::default();
        assert_eq!(layout.items.len(), 12);
        assert_eq!(
            layout.items.iter().map(String::as_str).collect::<Vec<_>>(),
            DEFAULT_TOP_BAR_ITEMS
        );
        assert!(
            layout
                .items
                .iter()
                .all(|id| TopBarIsland::of_id(id) == Some(TopBarIsland::Operation))
        );
    }

    #[test]
    fn toggle_places_item_in_menu_order_and_removes_on_second_click() {
        let mut layout = TopBarLayout::default();
        layout.toggle("file.save");
        let save_pos = layout.items.iter().position(|x| x == "file.save").unwrap();
        assert_eq!(
            TopBarIsland::of_id(&layout.items[save_pos]),
            Some(TopBarIsland::File)
        );
        layout.toggle("op.overlap_remover");
        let dedup_pos = layout
            .items
            .iter()
            .position(|x| x == "op.overlap_remover")
            .unwrap();
        assert_eq!(
            layout.items[dedup_pos - 1],
            "op.grid_split",
            "操作项应按默认菜单顺序插在同岛末尾"
        );
        layout.toggle("file.save");
        assert!(!layout.contains("file.save"));
    }

    #[test]
    fn move_item_reorders_within_and_across_islands() {
        let mut layout = TopBarLayout::default();
        layout.toggle("file.save");
        layout.toggle("edit.undo");
        layout.move_item("op.delete", 0);
        assert_eq!(layout.items[0], "op.delete");
        layout.move_item("op.delete", 5);
        assert_eq!(layout.items[5], "op.delete");
    }

    #[test]
    fn normalize_drops_unknown_and_duplicates() {
        let mut layout = TopBarLayout {
            items: vec![
                "file.save".into(),
                "unknown".into(),
                "file.save".into(),
                "op.delete".into(),
            ],
        };
        layout.normalize();
        assert_eq!(layout.items, vec!["file.save", "op.delete"]);
    }
}
