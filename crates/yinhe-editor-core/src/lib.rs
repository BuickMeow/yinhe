pub mod audio_settings;
pub mod batch_ops;
pub mod channel_alloc;
pub mod chord;
pub mod clipboard;
pub mod clipboard_file;
pub mod config;
pub mod cover;
pub mod density;
pub mod document;
pub mod domino_clipboard;
pub mod edit_state;
pub mod file_loading;
pub mod follow;
pub mod history;
pub mod midi_7z;
pub mod midi_import;
pub mod multi_project_midi;
pub mod num_expr;
pub mod paths;
pub mod playback;
pub mod profile;
pub mod progress;
pub mod project_data;
pub mod quantize;
pub mod region_draft;
pub use yinhe_types::{region, region_edit};
pub mod right_panel_layout;
pub mod sel_hint;
pub mod selection_handle;
pub mod shortcuts;
pub mod time_warp;
pub mod track_activity;
pub mod workspace;

pub use clipboard::{
    AutomationClip, AutomationClipboard, ClipboardContent, NotesClipboard, NotesClipboardData,
    PasteMode,
};
pub use config::{ProjectSfConfig, SfEntry};
pub use document::automation_edit::AnchorField;
pub use document::note_edit::{
    FlipAxis, HumanizeDistribution, HumanizeGateUnit, HumanizeParams, HumanizeTimingUnit,
    NoteField, QuantizeGridContext, QuantizeNotesParams, RepeatExtentParams, RiffExtentStats,
    SplitMode, SplitNotesParams, SplitParamError, count_split_result_notes, humanize_preview_note,
    humanize_preview_note_with_tempo, humanize_preview_notes, quantize_note,
    quantize_note_with_context, riff_ghost_notes_in_window, split_note_pieces, split_preview_notes,
};
pub use document::note_edit::{
    analyze_overlap_removal_on_model, analyze_overlap_removal_on_model_cancellable,
};
pub use document::track_ops::NewTrackSpec;
pub use document::{Document, TrackOverride};
pub use edit_state::{EditState, ResizeSide, SelRectState};
pub use file_loading::{FileLoader, LoadResult, LoadStageLabels};
pub use history::{EditSnapshot, PendingEdits, UndoAction, UndoEntry, UndoStack};
pub use playback::PlaybackState;
pub use profile::{Cap, Profile, engine_mixer_params};
pub use project_data::ProjectData;
pub use quantize::QuantizePreset;
pub use yinhe_core::Selection;
pub use yinhe_types::{AutomationEdit, PencilNoteDrag};
