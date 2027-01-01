pub mod arrangement;
pub mod automation;
mod cull;
mod gpu_timer;
pub mod layer;
pub mod note_buffer_key;
pub mod note_cache;
mod note_label;
pub mod pianoroll;
pub mod pipeline;
pub mod render_thread;
mod renderer;
pub mod resource;
mod util;
pub mod vertex;

#[cfg(test)]
mod render_pixel_tests;
#[cfg(test)]
mod shader_tests;

pub use cull::{
    KeyChunkRange, ProgressiveCursor, ProgressiveLayer, ProgressivePhase, ProgressiveWork,
};
pub use gpu_timer::{GpuPassTiming, GpuTimingPoll};
pub use layer::{LayerSlot, LayerUploadStats, layer_cache_key};
pub use note_buffer_key::{NoteBufferKey, hash_hidden};
pub use note_cache::{NoteCacheParams, NoteLayerCache, NoteWindow, plan_window};
pub use note_label::{NOTE_LABEL_ATLAS_KEYS, NOTE_LABEL_METRIC_VECS, NoteLabelAtlas};
pub use render_thread::{NoteLayerData, RenderJob, RenderThreadHandle};
pub use renderer::{
    CullWorkspaceStats, GpuCaps, GpuEditStats, GpuUploadStats, ImmediateNoteOverlay,
    IncrementalKeyEdit, InstanceRenderer, PrepareTimings, ProgressiveRectBatch,
};
pub use util::{hash_bools, hash_f32s, hash_f64s, hash_time_sigs};
pub use vertex::{
    DrawInstance, MAX_TRACKS, NoteInstance, Uniforms, VelocityBarInstance, VelocityGhostInstance,
    pack_props, pack_rgba,
};
pub use yinhe_theme::GpuTheme;

// Re-export types that were previously provided by the separate crates
pub use arrangement::{
    ArrNoteBuildStats, build_channel_ghost_notes, build_channel_notes, build_ghost_notes,
    build_notes as build_arr_notes, build_notes_culled as build_arr_notes_culled,
    build_notes_culled_in_window as build_arr_notes_culled_in_window,
    build_notes_culled_in_window_for_key as build_arr_notes_culled_in_window_for_key,
    build_notes_culled_in_window_for_keys as build_arr_notes_culled_in_window_for_keys,
    build_notes_culled_in_window_timed as build_arr_notes_culled_in_window_timed,
    build_notes_culled_in_window_timed_cancellable as build_arr_notes_culled_in_window_timed_cancellable,
    plan_arr_window,
};
pub use automation::{
    ANCHOR_SCALE_DESKTOP, ANCHOR_SCALE_TOUCH, AUTOMATION_LOD_BLOCKS, AUTOMATION_LOD_MAX_PX,
    ArrAutomationLane, AutomationCurveBuildStats, AutomationCurveEvent, AutomationCurveInput,
    AutomationCurveLaneInput, AutomationCurveManager, AutomationCurvePlan, AutomationCurveSnapshot,
    AutomationCurveUpdate, AutomationCurveWake, AutomationCurveWindow, AutomationGhost,
    AutomationGhostPatch, AutomationPrepStats, VelocityBlock, VelocityLine, VelocityRequest,
    VelocitySnapshot, VelocitySummary, VelocitySummaryManager, VelocityViewWindow,
    build_selected_velocity_bars, prepare_arr_automation, prepare_arr_automation_with_stats,
    prepare_arr_automation_with_stats_and_wake, prepare_automation, prepare_automation_with_stats,
    prepare_automation_with_stats_and_wake, prepare_folded_automation,
    prepare_folded_automation_ghost, velocity_data_key, visit_selected_velocity_notes,
};
pub use pianoroll::{
    PianorollRenderJob, SUMMARY_BLOCK_TICKS, SUMMARY_LEVEL_COUNT, SUMMARY_MAX_PX, build_all_notes,
    build_ghost_note, build_hover_note, build_key_notes, build_key_notes_cull,
    build_key_notes_in_range, build_key_summaries_from_source, build_key_summary,
    build_key_summary_from_source, build_key_summary_in_range, build_notes, build_render_job,
    build_selection_uniform, build_summaries, build_summaries_from_source, build_summary,
    build_summary_from_source, build_summary_notes, compact_identical_geometry,
    fill_selection_filter, lod_summary_block, select_lod_summary_level, select_summary_level,
    select_summary_level_in,
};
