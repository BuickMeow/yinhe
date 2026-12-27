pub(crate) mod data_lines;
pub(crate) mod ghost;
mod prepare;
pub(crate) mod velocity_bars;
pub(crate) mod velocity_manager;
pub(crate) mod velocity_summary;

pub use data_lines::{ANCHOR_SCALE_DESKTOP, ANCHOR_SCALE_TOUCH};
pub use ghost::{AutomationGhost, AutomationGhostPatch};
pub use prepare::{
    ArrAutomationLane, AutomationPrepStats, prepare as prepare_automation, prepare_arr_automation,
    prepare_arr_automation_with_stats, prepare_folded_automation, prepare_folded_automation_ghost,
    prepare_with_stats as prepare_automation_with_stats,
};
pub use velocity_bars::build_selected_velocity_bars;
pub use velocity_manager::{VelocityRequest, VelocitySnapshot, VelocitySummaryManager};
pub use velocity_summary::{VelocityBlock, VelocityLine, VelocitySummary, VelocityViewWindow};
