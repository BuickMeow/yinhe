/// Stage of an FLP export.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlpExportStage {
    /// Scanning notes and building per-track compact references.
    Indexing,
    /// Sorting each track's notes by start tick.
    Sorting,
    /// Streaming FLP header/events/notes/tracks to the output.
    Writing,
    /// Compressing a raw FLP into a ZIP project.
    Compressing,
}

/// Progress snapshot; `fraction` is monotonic 0..=1 for the whole operation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlpExportProgress {
    pub stage: FlpExportStage,
    pub fraction: f32,
    pub notes_done: u64,
    pub notes_total: u64,
}

impl FlpExportProgress {
    pub fn fraction(self) -> f32 {
        self.fraction.clamp(0.0, 1.0)
    }
}

pub(crate) fn remap_fraction(progress: FlpExportProgress, scale: f32) -> FlpExportProgress {
    FlpExportProgress {
        fraction: progress.fraction() * scale,
        ..progress
    }
}
