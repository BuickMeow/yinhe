//! Selection-tool drag logic: move + edge-resize.
//!
//! 选框工具的 press → drag → release 状态机。marquee 框选逻辑在 `marquee.rs`.

#![allow(unused_imports)]

mod edge_gesture;
mod feedback;
mod frame;
mod free_quant;
mod group_move;
mod group_resize;
mod group_scale;
mod hit;
mod interact;
mod press;
mod single_move;
mod single_resize;
mod state;
mod transform;
mod types;

pub(crate) use edge_gesture::edge_gesture_frame;
pub(crate) use feedback::{
    RiffDragFeedback, WarpDragFeedback, current as drag_feedback, riff_extent_breakdown, set_riff,
    set_warp,
};
pub(crate) use frame::sel_drag_frame;
pub(crate) use group_move::note_drag_frame;
pub(crate) use group_resize::sel_resize_frame;
pub(crate) use group_scale::{sel_riff_frame, sel_scale_frame};
pub(crate) use hit::{
    NoteHit, double_click_note, hit_test_note, hit_test_note_detail,
    hit_test_note_detail_with_preferred, rect_has_notes, stacked_note_candidates_at,
};
pub(crate) use interact::{clamped_local, cursor_tick_from_click, drag_scroll_and_clamp};
pub(crate) use press::sel_press;
pub(crate) use single_move::single_note_move_frame;
pub(crate) use single_resize::single_note_resize_frame;
pub(crate) use state::{SelDragFrameState, sel_drag_in_progress};
pub(crate) use transform::transform_frame;
pub(crate) use types::*;

// 通用逻辑已抽取到 crate::selection::drag：
pub(crate) use crate::selection::drag::{
    collect_selected_notes, compute_resize_dt, main_cross_x_y, main_px_to_tick_dir, orient_rect,
    tick_to_main_px_dir,
};

#[cfg(test)]
#[path = "drag_tests.rs"]
mod tests;
