//! 插入菜单动作定义：动作枚举、图标与名称映射（菜单/原生菜单/工具栏共用）。

use egui_material_icons::icons::*;

/// 插入菜单动作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InsertAction {
    /// 新音轨：插在选中最后一条轨之后（无选中 = 最末）。
    Track,
    /// 标签（MIDI marker）：默认名直插，事后双击改名。
    Marker,
    /// BPM：弹窗输入数值。
    Bpm,
    /// 拍号：弹窗选分子/分母。
    TimeSig,
    /// 调号 / 调式：弹窗选主音/音阶。
    KeySig,
    /// 歌词：默认空文本直插；自动分流轨内/全局。
    Lyrics,
    /// 和弦：默认空文本直插；自动分流轨内/全局。
    Chord,
    /// 音色（PC）：弹窗输入音色号；插到选中音轨（多选批量）。
    ProgramChange,
    /// 自动化：弹窗选 target（CC/参数等）；插到选中音轨（多选批量）。
    Automation,
}

impl InsertAction {
    /// 图钉数组索引：与菜单顺序一致，新增项追加在末尾。
    pub const fn pinned_index(self) -> usize {
        match self {
            InsertAction::Track => 0,
            InsertAction::Marker => 1,
            InsertAction::Bpm => 2,
            InsertAction::TimeSig => 3,
            InsertAction::KeySig => 4,
            InsertAction::Lyrics => 5,
            InsertAction::Chord => 6,
            InsertAction::ProgramChange => 7,
            InsertAction::Automation => 8,
        }
    }

    pub const ALL: [InsertAction; 9] = [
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

    pub fn icon(self) -> egui_material_icons::MaterialIcon {
        match self {
            InsertAction::Track => ICON_QUEUE_MUSIC,
            InsertAction::Marker => ICON_BOOKMARK,
            InsertAction::Bpm => ICON_SPEED,
            InsertAction::TimeSig => ICON_SCHEDULE,
            InsertAction::KeySig => ICON_MUSIC_NOTE,
            InsertAction::Lyrics => ICON_LYRICS,
            InsertAction::Chord => ICON_PIANO,
            InsertAction::ProgramChange => ICON_PALETTE,
            InsertAction::Automation => ICON_SHOW_CHART,
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            InsertAction::Track => "menu.insert.track",
            // 复用既有「插入标签」文案（编辑菜单迁入）。
            InsertAction::Marker => "menu.insert_marker",
            InsertAction::Bpm => "menu.insert.bpm",
            InsertAction::TimeSig => "menu.insert.timesig",
            InsertAction::KeySig => "menu.insert.keysig",
            InsertAction::Lyrics => "menu.insert.lyrics",
            InsertAction::Chord => "menu.insert.chord",
            InsertAction::ProgramChange => "menu.insert.pc",
            InsertAction::Automation => "menu.insert.automation",
        }
    }
}
