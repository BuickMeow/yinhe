//! 快捷键配置数据模型（serde 持久化到设置文件）。
//!
//! 这里只定义数据与默认值；egui 侧的键名解析/匹配/显示在
//! `yinhe-egui::shortcuts` 中实现。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// 单个快捷键组合。
///
/// `command` 是跨平台"主修饰键"：macOS 为 ⌘（Command），Windows/Linux 为 Ctrl，
/// 与 egui 的 `Modifiers::command` 语义一致，因此同一份配置在两端语义相同。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyCombo {
    pub command: bool,
    pub shift: bool,
    pub alt: bool,
    /// 键名（如 "N"、"Space"、"Comma"、"Delete"、"ArrowUp"），
    /// 由 egui 侧提供 `str ↔ egui::Key` 映射表。
    pub key: String,
}

// ── 动作 id（快捷键表的 key）──

pub const ACTION_NEW_PROJECT: &str = "new_project";
pub const ACTION_OPEN: &str = "open";
pub const ACTION_IMPORT_AUDIO: &str = "import_audio";
pub const ACTION_SAVE: &str = "save";
pub const ACTION_SAVE_AS: &str = "save_as";
pub const ACTION_CLOSE_DOCUMENT: &str = "close_document";
pub const ACTION_EXPORT_AUDIO: &str = "export_audio";
pub const ACTION_EXPORT_MIDI: &str = "export_midi";
pub const ACTION_SETTINGS: &str = "settings";
pub const ACTION_PROJECT_SETTINGS: &str = "project_settings";
pub const ACTION_EXIT: &str = "exit";

pub const ACTION_UNDO: &str = "undo";
pub const ACTION_REDO: &str = "redo";
pub const ACTION_CUT: &str = "cut";
pub const ACTION_COPY: &str = "copy";
pub const ACTION_PASTE: &str = "paste";
pub const ACTION_PASTE_AT_ORIGINAL: &str = "paste_at_original";
pub const ACTION_PASTE_FLIPPED: &str = "paste_flipped";
pub const ACTION_SELECT_ALL: &str = "select_all";
/// 取消选择（默认 Esc；分层 Esc 也复用同一清除逻辑）。
pub const ACTION_DESELECT: &str = "deselect";
pub const ACTION_SELECT_NOTES_ONLY: &str = "select_notes_only";
pub const ACTION_FILTER_SELECTION: &str = "filter_selection";
pub const ACTION_DUPLICATE: &str = "duplicate";
pub const ACTION_DELETE: &str = "delete";
pub const ACTION_TRANSPOSE_UP: &str = "transpose_up";
pub const ACTION_TRANSPOSE_DOWN: &str = "transpose_down";
/// 音符去重（OR）：全曲分析弹窗。
pub const ACTION_OVERLAP_REMOVER: &str = "overlap_remover";
/// 人性化：给选中音符注入随机偏差（时间/力度/时值）。
pub const ACTION_HUMANIZE: &str = "humanize";
/// 填缝：把框选内音符的终点贴合到同轨道「下一个不同的起点」。
pub const ACTION_FILL_GAPS: &str = "fill_gaps";
/// 合并：把框选内首尾严格相接的同 key 音符合并成一个。
pub const ACTION_MERGE_NOTES: &str = "merge_notes";
/// 变速：选中音符时值 ×2。
pub const ACTION_LENGTH_DOUBLE: &str = "length_double";
/// 变速：选中音符时值 ÷2。
pub const ACTION_LENGTH_HALF: &str = "length_half";
/// 水平翻转选中音符（时间轴镜像）。
pub const ACTION_FLIP_HORIZONTAL: &str = "flip_horizontal";
/// 垂直翻转选中音符（音高轴镜像）。
pub const ACTION_FLIP_VERTICAL: &str = "flip_vertical";
/// 网格切割：按当前量化切分选框内音符。
pub const ACTION_GRID_SPLIT: &str = "grid_split";
/// Riff 精确重复任务。
pub const ACTION_RIFF_TASK: &str = "riff_task";
/// 时间渐变精确任务。
pub const ACTION_WARP_TASK: &str = "warp_task";
/// 量化选中音符任务。
pub const ACTION_QUANTIZE_NOTES: &str = "quantize_notes";
/// 参数化切分任务。
pub const ACTION_SPLIT_NOTES: &str = "split_notes";
/// 栅格化：把选中 MIRINAE 区域转换为普通音符。
pub const ACTION_RASTERIZE_REGIONS: &str = "rasterize_regions";
/// 镜像复制：水平镜像生成副本。
pub const ACTION_MIRROR_COPY_HORIZONTAL: &str = "mirror_copy_horizontal";
/// 镜像复制：垂直镜像生成副本。
pub const ACTION_MIRROR_COPY_VERTICAL: &str = "mirror_copy_vertical";

pub const ACTION_TOGGLE_PLAY: &str = "toggle_play";
pub const ACTION_STOP: &str = "stop";

pub const ACTION_TOOL_SELECT: &str = "tool_select";
pub const ACTION_TOOL_SELECT_VERTICAL: &str = "tool_select_vertical";
pub const ACTION_TOOL_PAN: &str = "tool_pan";
pub const ACTION_TOOL_PENCIL: &str = "tool_pencil";
pub const ACTION_TOOL_SCISSORS: &str = "tool_scissors";
pub const ACTION_TOOL_ERASER: &str = "tool_eraser";
pub const ACTION_TOOL_LINE: &str = "tool_line";
pub const ACTION_TOOL_BRUSH: &str = "tool_brush";
/// 自由变换工具：整体缩放选区的时间/音高。
pub const ACTION_TOOL_TRANSFORM: &str = "tool_transform";
/// Riff 工具：重复生成选中音符。
pub const ACTION_TOOL_RIFF: &str = "tool_riff";
/// PR 音阶模式：按住临时展开全部半音（松开恢复音阶）。
pub const ACTION_PR_SCALE_EXPAND: &str = "pr_scale_expand";

// ── 轨道操作（右键菜单，默认无快捷键，可分配）──
pub const ACTION_TRACK_ADD_BELOW: &str = "track_add_below";
pub const ACTION_TRACK_ADD_ABOVE: &str = "track_add_above";
pub const ACTION_TRACK_MOVE_UP: &str = "track_move_up";
pub const ACTION_TRACK_MOVE_DOWN: &str = "track_move_down";
pub const ACTION_TRACK_DELETE: &str = "track_delete";
pub const ACTION_TRACK_RENAME: &str = "track_rename";
pub const ACTION_TRACK_GROUP: &str = "track_group";
pub const ACTION_TRACK_PROPERTIES: &str = "track_properties";
pub const ACTION_ADD_AUTOMATION: &str = "add_automation";
pub const ACTION_DELETE_AUTOMATION: &str = "delete_automation";

// ── 音频片段操作（右键菜单，默认无快捷键，可分配）──
pub const ACTION_AUDIO_SPLIT: &str = "audio_split";
pub const ACTION_AUDIO_DUPLICATE: &str = "audio_duplicate";
pub const ACTION_AUDIO_REVERSE: &str = "audio_reverse";
pub const ACTION_AUDIO_NORMALIZE: &str = "audio_normalize";
pub const ACTION_AUDIO_GAIN_UP: &str = "audio_gain_up";
pub const ACTION_AUDIO_GAIN_DOWN: &str = "audio_gain_down";
pub const ACTION_AUDIO_GAIN_RESET: &str = "audio_gain_reset";
pub const ACTION_AUDIO_DELETE: &str = "audio_delete";

// ── 事件 / 标记（右键菜单，默认无快捷键，可分配）──
pub const ACTION_EVENT_INSERT_ABOVE: &str = "event_insert_above";
pub const ACTION_EVENT_INSERT_BELOW: &str = "event_insert_below";
pub const ACTION_DELETE_MARKER: &str = "delete_marker";
/// 在光标处插入标签（插入菜单项）。
pub const ACTION_INSERT_MARKER: &str = "insert_marker";

/// 上下文动作（右键菜单可达，默认不分配快捷键）。
///
/// 与 `ALL_ACTION_IDS` 的区别：这些动作作用对象是「当前选中的轨道 / 音频片段 /
/// 光标位置」，不是音符选区。默认留空（不与既有键位打架），但用户可以在设置页
/// 自行分配；`handle_keyboard_shortcuts` 也认这一组。
pub const CONTEXT_ACTION_IDS: &[&str] = &[
    ACTION_TRACK_ADD_BELOW,
    ACTION_TRACK_ADD_ABOVE,
    ACTION_TRACK_MOVE_UP,
    ACTION_TRACK_MOVE_DOWN,
    ACTION_TRACK_DELETE,
    ACTION_TRACK_RENAME,
    ACTION_TRACK_GROUP,
    ACTION_TRACK_PROPERTIES,
    ACTION_ADD_AUTOMATION,
    ACTION_DELETE_AUTOMATION,
    ACTION_AUDIO_SPLIT,
    ACTION_AUDIO_DUPLICATE,
    ACTION_AUDIO_REVERSE,
    ACTION_AUDIO_NORMALIZE,
    ACTION_AUDIO_GAIN_UP,
    ACTION_AUDIO_GAIN_DOWN,
    ACTION_AUDIO_GAIN_RESET,
    ACTION_AUDIO_DELETE,
    ACTION_EVENT_INSERT_ABOVE,
    ACTION_EVENT_INSERT_BELOW,
    ACTION_DELETE_MARKER,
    ACTION_INSERT_MARKER,
];

/// 全部可配置动作（设置页展示与默认值完整性检查共用）。
pub const ALL_ACTION_IDS: &[&str] = &[
    ACTION_NEW_PROJECT,
    ACTION_OPEN,
    ACTION_IMPORT_AUDIO,
    ACTION_SAVE,
    ACTION_SAVE_AS,
    ACTION_CLOSE_DOCUMENT,
    ACTION_EXPORT_AUDIO,
    ACTION_EXPORT_MIDI,
    ACTION_SETTINGS,
    ACTION_PROJECT_SETTINGS,
    ACTION_EXIT,
    ACTION_UNDO,
    ACTION_REDO,
    ACTION_CUT,
    ACTION_COPY,
    ACTION_PASTE,
    ACTION_PASTE_AT_ORIGINAL,
    ACTION_PASTE_FLIPPED,
    ACTION_SELECT_ALL,
    ACTION_DESELECT,
    ACTION_SELECT_NOTES_ONLY,
    ACTION_FILTER_SELECTION,
    ACTION_DUPLICATE,
    ACTION_DELETE,
    ACTION_TRANSPOSE_UP,
    ACTION_TRANSPOSE_DOWN,
    ACTION_OVERLAP_REMOVER,
    ACTION_HUMANIZE,
    ACTION_FILL_GAPS,
    ACTION_MERGE_NOTES,
    ACTION_LENGTH_DOUBLE,
    ACTION_LENGTH_HALF,
    ACTION_FLIP_HORIZONTAL,
    ACTION_FLIP_VERTICAL,
    ACTION_GRID_SPLIT,
    ACTION_RIFF_TASK,
    ACTION_WARP_TASK,
    ACTION_QUANTIZE_NOTES,
    ACTION_SPLIT_NOTES,
    ACTION_RASTERIZE_REGIONS,
    ACTION_MIRROR_COPY_HORIZONTAL,
    ACTION_MIRROR_COPY_VERTICAL,
    ACTION_TOGGLE_PLAY,
    ACTION_STOP,
    ACTION_TOOL_SELECT,
    ACTION_TOOL_SELECT_VERTICAL,
    ACTION_TOOL_PAN,
    ACTION_TOOL_PENCIL,
    ACTION_TOOL_SCISSORS,
    ACTION_TOOL_ERASER,
    ACTION_TOOL_LINE,
    ACTION_TOOL_BRUSH,
    ACTION_TOOL_TRANSFORM,
    ACTION_TOOL_RIFF,
    ACTION_PR_SCALE_EXPAND,
    // 轨道操作（菜单可达，默认无快捷键）
    ACTION_TRACK_ADD_BELOW,
    ACTION_TRACK_ADD_ABOVE,
    ACTION_TRACK_MOVE_UP,
    ACTION_TRACK_MOVE_DOWN,
    ACTION_TRACK_DELETE,
    ACTION_TRACK_RENAME,
    ACTION_TRACK_GROUP,
    ACTION_TRACK_PROPERTIES,
    ACTION_ADD_AUTOMATION,
    ACTION_DELETE_AUTOMATION,
    // 音频片段操作
    ACTION_AUDIO_SPLIT,
    ACTION_AUDIO_DUPLICATE,
    ACTION_AUDIO_REVERSE,
    ACTION_AUDIO_NORMALIZE,
    ACTION_AUDIO_GAIN_UP,
    ACTION_AUDIO_GAIN_DOWN,
    ACTION_AUDIO_GAIN_RESET,
    ACTION_AUDIO_DELETE,
    // 事件 / 标记
    ACTION_EVENT_INSERT_ABOVE,
    ACTION_EVENT_INSERT_BELOW,
    ACTION_DELETE_MARKER,
    ACTION_INSERT_MARKER,
];

/// 快捷键表：动作 id → 快捷键列表（空列表 = 无快捷键）。
///
/// 一个动作可绑定多个快捷键；列表顺序即 UI 展示顺序。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Keybindings {
    #[serde(deserialize_with = "de_combo_list")]
    pub map: BTreeMap<String, Vec<KeyCombo>>,
}

/// 反序列化兼容：新格式为数组 [combo, ...]；旧配置为单个 combo 或 null。
fn de_combo_list<'de, D>(d: D) -> Result<BTreeMap<String, Vec<KeyCombo>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Combos {
        List(Vec<KeyCombo>),
        Single(Option<KeyCombo>),
    }
    use serde::Deserialize as _;
    let raw = BTreeMap::<String, Combos>::deserialize(d)?;
    Ok(raw
        .into_iter()
        .map(|(k, v)| {
            (
                k,
                match v {
                    Combos::List(list) => list,
                    Combos::Single(Some(c)) => vec![c],
                    Combos::Single(None) => Vec::new(),
                },
            )
        })
        .collect())
}

/// 某个动作的默认快捷键。`None` 表示该动作默认没有快捷键。
fn default_combo(action_id: &str) -> Option<KeyCombo> {
    let combo = |command: bool, shift: bool, alt: bool, key: &str| {
        Some(KeyCombo {
            command,
            shift,
            alt,
            key: key.to_string(),
        })
    };
    match action_id {
        ACTION_NEW_PROJECT => combo(true, false, false, "N"),
        ACTION_OPEN => combo(true, false, false, "O"),
        ACTION_IMPORT_AUDIO => combo(true, true, false, "I"),
        ACTION_SAVE => combo(true, false, false, "S"),
        ACTION_SAVE_AS => combo(true, true, false, "S"),
        ACTION_CLOSE_DOCUMENT => combo(true, false, false, "W"),
        ACTION_EXPORT_AUDIO => None,
        ACTION_EXPORT_MIDI => None,
        ACTION_SETTINGS => combo(true, false, false, "Comma"),
        ACTION_PROJECT_SETTINGS => None,
        ACTION_EXIT => combo(true, false, false, "Q"),
        ACTION_UNDO => combo(true, false, false, "Z"),
        ACTION_REDO => combo(true, true, false, "Z"),
        ACTION_CUT => combo(true, false, false, "X"),
        ACTION_COPY => combo(true, false, false, "C"),
        ACTION_PASTE => combo(true, false, false, "V"),
        ACTION_PASTE_AT_ORIGINAL => combo(true, true, false, "V"),
        ACTION_PASTE_FLIPPED => None,
        ACTION_SELECT_ALL => combo(true, false, false, "A"),
        ACTION_DESELECT => combo(false, false, false, "Escape"),
        ACTION_SELECT_NOTES_ONLY => None,
        ACTION_FILTER_SELECTION => None,
        ACTION_DUPLICATE => combo(true, false, false, "D"),
        ACTION_DELETE => combo(false, false, false, "Delete"),
        ACTION_TRANSPOSE_UP => combo(false, true, false, "ArrowUp"),
        ACTION_TRANSPOSE_DOWN => combo(false, true, false, "ArrowDown"),
        ACTION_HUMANIZE => None,
        ACTION_FILL_GAPS => None,
        ACTION_MERGE_NOTES => None,
        ACTION_RASTERIZE_REGIONS => combo(true, true, false, "R"),
        ACTION_MIRROR_COPY_HORIZONTAL => None,
        ACTION_MIRROR_COPY_VERTICAL => None,
        ACTION_TOGGLE_PLAY => combo(false, false, false, "Space"),
        // Esc 专用于分层取消（菜单/模态/文本/手势/取消选择）；停止不再默认占用 Esc。
        ACTION_STOP => None,
        ACTION_TRACK_GROUP => combo(true, false, false, "G"),
        // 工具切换默认用主键盘数字键 1-9、0（按工具栏显示顺序）。
        ACTION_TOOL_SELECT => combo(false, false, false, "1"),
        ACTION_TOOL_SELECT_VERTICAL => combo(false, false, false, "2"),
        ACTION_TOOL_PAN => combo(false, false, false, "3"),
        ACTION_TOOL_PENCIL => combo(false, false, false, "4"),
        ACTION_TOOL_SCISSORS => combo(false, false, false, "5"),
        ACTION_TOOL_ERASER => combo(false, false, false, "6"),
        ACTION_TOOL_LINE => combo(false, false, false, "7"),
        ACTION_TOOL_BRUSH => combo(false, false, false, "8"),
        ACTION_TOOL_TRANSFORM => combo(false, false, false, "9"),
        ACTION_TOOL_RIFF => combo(false, false, false, "0"),
        ACTION_PR_SCALE_EXPAND => combo(false, false, false, "Backslash"),
        _ => None,
    }
}

impl Default for Keybindings {
    fn default() -> Self {
        Self {
            map: ALL_ACTION_IDS
                .iter()
                .map(|&id| (id.to_string(), default_combo(id).into_iter().collect()))
                .collect(),
        }
    }
}

impl Keybindings {
    /// 查询动作的快捷键列表。表中有显式条目（含空列表）用条目值；
    /// 缺失（如旧配置升级）回退到该动作的默认值。
    pub fn get(&self, action_id: &str) -> Vec<KeyCombo> {
        match self.map.get(action_id) {
            Some(combos) => combos.clone(),
            None => default_combo(action_id).into_iter().collect(),
        }
    }

    /// 设置动作的快捷键列表（空列表 = 禁用该动作的快捷键）。
    pub fn set(&mut self, action_id: &str, combos: Vec<KeyCombo>) {
        self.map.insert(action_id.to_string(), combos);
    }

    /// 追加一个快捷键（若该动作已有相同组合则忽略）。
    pub fn add(&mut self, action_id: &str, combo: KeyCombo) {
        let combos = self.get(action_id);
        if combos.contains(&combo) {
            return;
        }
        let mut combos = combos;
        combos.push(combo);
        self.set(action_id, combos);
    }

    /// 移除指定快捷键；列表清空等价于禁用。
    pub fn remove(&mut self, action_id: &str, combo: &KeyCombo) {
        let combos = self.get(action_id);
        let combos: Vec<_> = combos.into_iter().filter(|c| c != combo).collect();
        self.set(action_id, combos);
    }

    /// 恢复全部动作到平台默认值。
    pub fn reset_to_defaults(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn combo(command: bool, shift: bool, key: &str) -> KeyCombo {
        KeyCombo {
            command,
            shift,
            alt: false,
            key: key.to_string(),
        }
    }

    #[test]
    fn serde_roundtrip() {
        let kb = Keybindings::default();
        let json = serde_json::to_string(&kb).unwrap();
        let back: Keybindings = serde_json::from_str(&json).unwrap();
        assert_eq!(kb, back);
    }

    #[test]
    fn serde_reads_old_single_combo_config() {
        // 旧格式：单个 combo 对象（非数组）
        let json = r#"{"map":{"save":{"command":true,"shift":false,"alt":false,"key":"S"}}}"#;
        let kb: Keybindings = serde_json::from_str(json).unwrap();
        assert_eq!(kb.get(ACTION_SAVE), vec![combo(true, false, "S")]);

        // 旧格式：null = 禁用
        let json = r#"{"map":{"save":null}}"#;
        let kb: Keybindings = serde_json::from_str(json).unwrap();
        assert_eq!(kb.get(ACTION_SAVE), Vec::<KeyCombo>::new());
    }

    #[test]
    fn defaults_cover_all_actions() {
        // 每个动作要么有默认快捷键、要么显式默认禁用；
        // 缺失的 id 必须能从 default_combo 回退。
        for &id in ALL_ACTION_IDS {
            let kb = Keybindings::default();
            assert!(kb.map.contains_key(id), "默认表缺少动作 {id}");
            assert_eq!(
                kb.get(id),
                default_combo(id).into_iter().collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn deselect_defaults_to_escape_and_stop_does_not_conflict() {
        let kb = Keybindings::default();
        assert_eq!(kb.get(ACTION_DESELECT), vec![combo(false, false, "Escape")]);
        assert!(
            kb.get(ACTION_STOP).is_empty(),
            "停止不得默认占用 Esc，否则 Esc 分层取消会与停止冲突"
        );
    }

    #[test]
    fn get_falls_back_for_missing_id() {
        let kb = Keybindings::default();
        assert_eq!(
            kb.get(ACTION_SAVE),
            default_combo(ACTION_SAVE).into_iter().collect::<Vec<_>>()
        );
        // 从 map 删除后仍回退默认
        let mut kb2 = kb.clone();
        kb2.map.remove(ACTION_SAVE);
        assert_eq!(
            kb2.get(ACTION_SAVE),
            default_combo(ACTION_SAVE).into_iter().collect::<Vec<_>>()
        );
    }

    #[test]
    fn empty_list_disables_shortcut() {
        let mut kb = Keybindings::default();
        kb.set(ACTION_SAVE, Vec::new());
        assert!(kb.get(ACTION_SAVE).is_empty());
    }

    #[test]
    fn multiple_combos_per_action() {
        let mut kb = Keybindings::default();
        kb.add(ACTION_SAVE, combo(true, false, "S"));
        kb.add(ACTION_SAVE, combo(false, true, "F2"));
        assert_eq!(
            kb.get(ACTION_SAVE),
            vec![combo(true, false, "S"), combo(false, true, "F2")]
        );

        // 重复添加被忽略
        kb.add(ACTION_SAVE, combo(true, false, "S"));
        assert_eq!(kb.get(ACTION_SAVE).len(), 2);

        // 移除其中一个，另一个保留
        kb.remove(ACTION_SAVE, &combo(true, false, "S"));
        assert_eq!(kb.get(ACTION_SAVE), vec![combo(false, true, "F2")]);
    }

    /// 上下文动作（轨道/片段/事件）默认不分配快捷键：
    /// 它们菜单可达，用户可自行分配，但强塞默认键会和现有键位打架。
    #[test]
    fn context_actions_have_no_default_combo() {
        let kb = Keybindings::default();
        for &id in CONTEXT_ACTION_IDS {
            if id == ACTION_TRACK_GROUP {
                // 唯一例外：编组是高频操作，默认 Cmd/Ctrl+G。
                assert_eq!(kb.get(id).len(), 1, "编组应有默认快捷键");
                continue;
            }
            assert!(
                kb.get(id).is_empty(),
                "上下文动作 {id} 不应有默认快捷键（菜单可达，留给用户分配）"
            );
        }
        // 但必须能正常分配 / 撤销。
        let mut kb = Keybindings::default();
        let combo = KeyCombo {
            command: true,
            shift: true,
            alt: false,
            key: "T".to_string(),
        };
        kb.set(ACTION_TRACK_DELETE, vec![combo.clone()]);
        assert_eq!(kb.get(ACTION_TRACK_DELETE), vec![combo]);
    }

    /// 上下文动作必须是 `ALL_ACTION_IDS` 的子集：设置页列得出来，
    /// `publish_shortcut_text` 才会给菜单提供快捷键文本。
    #[test]
    fn context_actions_subset_of_all() {
        for &id in CONTEXT_ACTION_IDS {
            assert!(
                ALL_ACTION_IDS.contains(&id),
                "{id} 必须在 ALL_ACTION_IDS 里，否则设置页看不到"
            );
        }
    }
}
