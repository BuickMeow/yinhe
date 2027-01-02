//! 编辑菜单动作定义：动作标识、图标与名称映射（菜单/快捷键/原生菜单共用）。

use egui_material_icons::icons::*;
use yinhe_editor_core::shortcuts;

/// 编辑菜单动作
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EditAction {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    PasteAtOriginal,
    PasteFlipped,
    SelectAll,
    /// 取消选择（清除当前编辑器全部选区，Esc）。
    Deselect,
    SelectNotesOnly,
    FilterSelection,
    Duplicate,
    Delete,
    TransposeUp,
    TransposeDown,
    /// 音符去重（OR）：全曲分析弹窗。
    OverlapRemover,
    /// 人性化：给选中音符注入随机偏差（时间/力度/时值）。
    Humanize,
    /// 填缝：把框选内音符终点贴合到同轨道下一个不同起点（消除断续与叠音）。
    FillGaps,
    /// 合并：把框选内首尾严格相接的同 key 音符合并成一个。
    MergeNotes,
    /// 变速：选中音符时值 ×2。
    LengthDouble,
    /// 变速：选中音符时值 ÷2。
    LengthHalf,
    /// 水平翻转选中音符（时间轴镜像）。
    FlipHorizontal,
    /// 垂直翻转选中音符（音高轴镜像）。
    FlipVertical,
    /// 网格切割：按当前量化切分选框内音符（清空选框）。
    GridSplit,
    /// Riff 精确重复任务（双轴延伸量与新增次数）。
    RiffTask,
    /// 时间渐变精确任务。
    WarpTask,
    /// 量化选中普通音符任务。
    QuantizeNotes,
    /// 参数化切分任务。
    SplitNotes,
    /// 栅格化：把选中区域转换为普通音符。
    RasterizeRegions,
    /// 水平镜像复制选中对象。
    MirrorCopyHorizontal,
    /// 垂直镜像复制选中对象。
    MirrorCopyVertical,
}

impl EditAction {
    pub const ALL: [EditAction; 31] = [
        EditAction::Undo,
        EditAction::Redo,
        EditAction::Cut,
        EditAction::Copy,
        EditAction::Paste,
        EditAction::PasteAtOriginal,
        EditAction::PasteFlipped,
        EditAction::SelectAll,
        EditAction::Deselect,
        EditAction::SelectNotesOnly,
        EditAction::FilterSelection,
        EditAction::Duplicate,
        EditAction::Delete,
        EditAction::TransposeUp,
        EditAction::TransposeDown,
        EditAction::OverlapRemover,
        EditAction::Humanize,
        EditAction::FillGaps,
        EditAction::MergeNotes,
        EditAction::LengthDouble,
        EditAction::LengthHalf,
        EditAction::FlipHorizontal,
        EditAction::FlipVertical,
        EditAction::GridSplit,
        EditAction::RasterizeRegions,
        EditAction::MirrorCopyHorizontal,
        EditAction::MirrorCopyVertical,
        EditAction::RiffTask,
        EditAction::WarpTask,
        EditAction::QuantizeNotes,
        EditAction::SplitNotes,
    ];

    pub const fn pinned_index(self) -> usize {
        match self {
            EditAction::Undo => 0,
            EditAction::Redo => 1,
            EditAction::Cut => 2,
            EditAction::Copy => 3,
            EditAction::Paste => 4,
            EditAction::PasteAtOriginal => 5,
            EditAction::PasteFlipped => 6,
            EditAction::SelectAll => 7,
            EditAction::SelectNotesOnly => 8,
            EditAction::FilterSelection => 9,
            EditAction::Duplicate => 10,
            EditAction::Delete => 11,
            EditAction::TransposeUp => 12,
            EditAction::TransposeDown => 13,
            EditAction::OverlapRemover => 14,
            EditAction::Humanize => 15,
            EditAction::FillGaps => 16,
            EditAction::MergeNotes => 17,
            EditAction::LengthDouble => 18,
            EditAction::LengthHalf => 19,
            EditAction::FlipHorizontal => 20,
            EditAction::FlipVertical => 21,
            EditAction::GridSplit => 22,
            // 新增项追加在末尾，保证旧 pin 持久化数据不错位。
            EditAction::Deselect => 23,
            EditAction::RasterizeRegions => 24,
            EditAction::MirrorCopyHorizontal => 25,
            EditAction::MirrorCopyVertical => 26,
            EditAction::RiffTask => 27,
            EditAction::WarpTask => 28,
            EditAction::QuantizeNotes => 29,
            EditAction::SplitNotes => 30,
        }
    }

    pub const fn action_id(self) -> &'static str {
        match self {
            EditAction::Undo => shortcuts::ACTION_UNDO,
            EditAction::Redo => shortcuts::ACTION_REDO,
            EditAction::Cut => shortcuts::ACTION_CUT,
            EditAction::Copy => shortcuts::ACTION_COPY,
            EditAction::Paste => shortcuts::ACTION_PASTE,
            EditAction::PasteAtOriginal => shortcuts::ACTION_PASTE_AT_ORIGINAL,
            EditAction::PasteFlipped => shortcuts::ACTION_PASTE_FLIPPED,
            EditAction::SelectAll => shortcuts::ACTION_SELECT_ALL,
            EditAction::Deselect => shortcuts::ACTION_DESELECT,
            EditAction::SelectNotesOnly => shortcuts::ACTION_SELECT_NOTES_ONLY,
            EditAction::FilterSelection => shortcuts::ACTION_FILTER_SELECTION,
            EditAction::Duplicate => shortcuts::ACTION_DUPLICATE,
            EditAction::Delete => shortcuts::ACTION_DELETE,
            EditAction::TransposeUp => shortcuts::ACTION_TRANSPOSE_UP,
            EditAction::TransposeDown => shortcuts::ACTION_TRANSPOSE_DOWN,
            EditAction::OverlapRemover => shortcuts::ACTION_OVERLAP_REMOVER,
            EditAction::Humanize => shortcuts::ACTION_HUMANIZE,
            EditAction::FillGaps => shortcuts::ACTION_FILL_GAPS,
            EditAction::MergeNotes => shortcuts::ACTION_MERGE_NOTES,
            EditAction::LengthDouble => shortcuts::ACTION_LENGTH_DOUBLE,
            EditAction::LengthHalf => shortcuts::ACTION_LENGTH_HALF,
            EditAction::FlipHorizontal => shortcuts::ACTION_FLIP_HORIZONTAL,
            EditAction::FlipVertical => shortcuts::ACTION_FLIP_VERTICAL,
            EditAction::GridSplit => shortcuts::ACTION_GRID_SPLIT,
            EditAction::RiffTask => shortcuts::ACTION_RIFF_TASK,
            EditAction::WarpTask => shortcuts::ACTION_WARP_TASK,
            EditAction::QuantizeNotes => shortcuts::ACTION_QUANTIZE_NOTES,
            EditAction::SplitNotes => shortcuts::ACTION_SPLIT_NOTES,
            EditAction::RasterizeRegions => shortcuts::ACTION_RASTERIZE_REGIONS,
            EditAction::MirrorCopyHorizontal => shortcuts::ACTION_MIRROR_COPY_HORIZONTAL,
            EditAction::MirrorCopyVertical => shortcuts::ACTION_MIRROR_COPY_VERTICAL,
        }
    }

    pub const fn icon(self) -> egui_material_icons::MaterialIcon {
        match self {
            EditAction::Undo => ICON_UNDO,
            EditAction::Redo => ICON_REDO,
            EditAction::Cut => ICON_CONTENT_CUT,
            EditAction::Copy => ICON_CONTENT_COPY,
            EditAction::Paste => ICON_CONTENT_PASTE,
            EditAction::PasteAtOriginal => ICON_LOCATION_ON,
            EditAction::PasteFlipped => ICON_FLIP,
            EditAction::SelectAll => ICON_SELECT_ALL,
            EditAction::Deselect => ICON_HIGHLIGHT_OFF,
            EditAction::SelectNotesOnly => ICON_MUSIC_NOTE,
            EditAction::FilterSelection => ICON_FILTER_ALT,
            EditAction::Duplicate => ICON_CONTENT_COPY,
            EditAction::Delete => ICON_DELETE,
            EditAction::TransposeUp => ICON_DOWNLOAD,
            EditAction::TransposeDown => ICON_DOWNLOAD,
            EditAction::OverlapRemover => ICON_STACK_OFF,
            EditAction::Humanize => ICON_PERSON,
            EditAction::FillGaps => ICON_COMPARE_ARROWS,
            EditAction::MergeNotes => ICON_LINE_STYLE,
            EditAction::LengthDouble => ICON_UPLOAD,
            EditAction::LengthHalf => ICON_DOWNLOAD,
            EditAction::FlipHorizontal => ICON_FLIP,
            EditAction::FlipVertical => ICON_FLIP,
            EditAction::GridSplit => ICON_GRID_ON,
            EditAction::RiffTask => ICON_WEB_STORIES,
            EditAction::WarpTask => ICON_TIMELINE,
            EditAction::QuantizeNotes => ICON_STRAIGHTEN,
            EditAction::SplitNotes => ICON_CONTENT_CUT,
            EditAction::RasterizeRegions => ICON_GRID_ON,
            EditAction::MirrorCopyHorizontal => ICON_FLIP,
            EditAction::MirrorCopyVertical => ICON_FLIP,
        }
    }

    pub fn label_key(self) -> &'static str {
        crate::shortcuts::action_label_key(self.action_id())
    }

    pub(crate) fn is_enabled(self, has_active: bool) -> bool {
        has_active
    }

    /// 需要存在选区（PR 框选 / AR 框选 / 自动化锚点）才可执行；
    /// 菜单、顶部栏与首页目录共用这一条规则，避免多份手工勾兑。
    pub(crate) fn needs_selection(self) -> bool {
        matches!(
            self,
            EditAction::Cut
                | EditAction::Copy
                | EditAction::Duplicate
                | EditAction::Delete
                | EditAction::TransposeUp
                | EditAction::TransposeDown
                | EditAction::Humanize
                | EditAction::FillGaps
                | EditAction::MergeNotes
                | EditAction::LengthDouble
                | EditAction::LengthHalf
                | EditAction::FlipHorizontal
                | EditAction::FlipVertical
                | EditAction::GridSplit
                | EditAction::RiffTask
                | EditAction::WarpTask
                | EditAction::QuantizeNotes
                | EditAction::SplitNotes
                | EditAction::RasterizeRegions
                | EditAction::MirrorCopyHorizontal
                | EditAction::MirrorCopyVertical
        )
    }
}
