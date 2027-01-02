//! 当前激活工具类型：PR/AR 共用的工具状态、图标、快捷键与菜单名称映射。

use egui_material_icons::icons::*;

#[derive(PartialEq, Eq, Hash, Clone, Copy, Debug)]
pub enum Tool {
    Select,
    SelectVertical,
    Pan,
    Pencil,
    Scissors,
    Eraser,
    Line,
    Brush,
    /// 自由变换：整体缩放选区时间/音高与间距。
    Transform,
    /// Riff：把选中音符按拖动幅度重复生成。
    Riff,
}

/// All currently available tools — shown in the PR tool island.
pub const ALL_TOOLS: [Tool; 10] = [
    Tool::Select,
    Tool::SelectVertical,
    Tool::Pan,
    Tool::Pencil,
    Tool::Scissors,
    Tool::Eraser,
    Tool::Line,
    Tool::Brush,
    Tool::Transform,
    Tool::Riff,
];

impl Tool {
    /// 该工具是否参与 PR/AR 选区交互（框选、移动、选区边缘拖动）。
    pub fn is_selection_tool(self) -> bool {
        matches!(
            self,
            Tool::Select | Tool::SelectVertical | Tool::Transform | Tool::Riff
        )
    }

    pub fn icon(self) -> egui_material_icons::MaterialIcon {
        match self {
            Tool::Select => ICON_SELECT,
            Tool::SelectVertical => ICON_TEXT_SELECT_START,
            Tool::Pan => ICON_PAN_TOOL,
            Tool::Pencil => ICON_EDIT,
            Tool::Scissors => ICON_CONTENT_CUT,
            Tool::Eraser => ICON_INK_ERASER,
            Tool::Line => ICON_PENTAGON,
            Tool::Brush => ICON_BRUSH,
            Tool::Transform => ICON_RESIZE,
            Tool::Riff => ICON_WEB_STORIES,
        }
    }

    /// 工具切换快捷键的动作 id（与 `shortcuts::ACTION_TOOL_*` 对应）。
    pub fn action_id(self) -> &'static str {
        use yinhe_editor_core::shortcuts as sc;
        match self {
            Tool::Select => sc::ACTION_TOOL_SELECT,
            Tool::SelectVertical => sc::ACTION_TOOL_SELECT_VERTICAL,
            Tool::Pan => sc::ACTION_TOOL_PAN,
            Tool::Pencil => sc::ACTION_TOOL_PENCIL,
            Tool::Scissors => sc::ACTION_TOOL_SCISSORS,
            Tool::Eraser => sc::ACTION_TOOL_ERASER,
            Tool::Line => sc::ACTION_TOOL_LINE,
            Tool::Brush => sc::ACTION_TOOL_BRUSH,
            Tool::Transform => sc::ACTION_TOOL_TRANSFORM,
            Tool::Riff => sc::ACTION_TOOL_RIFF,
        }
    }

    /// 在 [`ALL_TOOLS`] 中的下标（图钉等按固定下标存储）。
    pub fn pin_index(self) -> usize {
        ALL_TOOLS.iter().position(|&t| t == self).unwrap_or(0)
    }

    /// 工具在工具菜单/提示里显示的名称 i18n key。
    pub fn label_key(self) -> &'static str {
        match self {
            Tool::Select => "tool.select",
            Tool::SelectVertical => "tool.select_vertical",
            Tool::Pan => "tool.pan",
            Tool::Pencil => "tool.pencil",
            Tool::Scissors => "tool.scissors",
            Tool::Eraser => "tool.eraser",
            Tool::Line => "tool.line",
            Tool::Brush => "tool.brush",
            Tool::Transform => "tool.transform",
            Tool::Riff => "tool.riff",
        }
    }
}
