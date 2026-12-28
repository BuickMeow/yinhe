use yinhe_editor_core::ResizeSide;
use yinhe_types::PencilNoteDrag;

use crate::piano_view::PreviewReq; // super::PreviewReq
use crate::selection::drag::CollectedNote;

/// Pre-computed info for each selected note during a selection drag.
/// Built once at drag start, reused every frame — eliminates O(N×M) midi lookups.
pub(crate) type SelDragNoteInfo = CollectedNote;

/// 拖拽预览的幽灵音符：(start_tick, end_tick, key, track, velocity)。
/// velocity 保留源音符力度，让 ghost 沿用当前力度显示样式。
pub(crate) type GhostNote = (u32, u32, u8, u16, u8);
/// 拖拽时隐藏的原音符：按 id 精确隐藏，同时携带几何供 GPU 原始层局部切换隐藏位。
pub(crate) type HiddenNote = yinhe_types::HiddenNoteEntry;

/// 单音符移动拖拽状态：
/// (track, orig_start, orig_key, orig_end, press_tick, last_dk, alt, note_id)。
pub(crate) type SelNoteMove = (u16, u32, u8, u32, f64, i32, bool, u32);

/// 双击写音符的提交：(note, track)。
pub(crate) type SelNoteEvent = Option<(yinhe_core::NoteEvent, u16)>;

/// 选择工具单音符边缘伸缩：(side, track, start_tick, end_tick, key)。
/// 与选框整体伸缩（sel_resize_state）互斥，音符边缘优先。
pub(crate) type SelNoteResize = (ResizeSide, u16, u32, u32, u8, u32);

/// 快速删除的提交：(track, start_tick, key)。
pub(crate) type QuickDeleteEvent = Option<(u16, u32, u8)>;

/// sel_drag_frame 的帧输出。
pub(crate) type SelFrameOut = (
    Vec<GhostNote>,
    Vec<HiddenNote>,
    Vec<PreviewReq>,
    SelNoteEvent,
    Option<PencilNoteDrag>,
    QuickDeleteEvent,
);
