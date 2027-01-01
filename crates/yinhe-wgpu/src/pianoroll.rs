pub(crate) mod instances;
mod prepare;
pub mod summary;

pub use instances::{
    build_all_notes, build_ghost_note, build_hover_note, build_key_notes, build_key_notes_cull,
    build_key_notes_in_range, build_notes, build_summary_notes, compact_identical_geometry,
};
pub use prepare::{
    PianorollRenderJob, build_render_job, build_selection_uniform, fill_selection_filter,
};
pub use summary::{
    SUMMARY_BLOCK_TICKS, SUMMARY_LEVEL_COUNT, SUMMARY_MAX_PX, build_key_summaries_from_source,
    build_key_summary, build_key_summary_from_source, build_key_summary_in_range, build_summaries,
    build_summaries_from_source, build_summary, build_summary_from_source, lod_summary_block,
    select_lod_summary_level, select_summary_level, select_summary_level_in,
};
