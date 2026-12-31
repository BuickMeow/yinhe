pub(crate) mod data_lines;
pub(crate) mod ghost;
mod prepare;
pub(crate) mod velocity_bars;
pub(crate) mod velocity_manager;
pub(crate) mod velocity_summary;
pub mod world;

pub use data_lines::{ANCHOR_SCALE_DESKTOP, ANCHOR_SCALE_TOUCH};
pub use ghost::{AutomationGhost, AutomationGhostPatch};
pub(crate) use prepare::panel_uniforms as automation_panel_uniforms;
pub use prepare::{
    ArrAutomationLane, AutomationPrepStats, prepare as prepare_automation, prepare_arr_automation,
    prepare_arr_automation_with_stats, prepare_arr_automation_with_stats_and_wake,
    prepare_folded_automation, prepare_folded_automation_ghost,
    prepare_with_stats as prepare_automation_with_stats,
    prepare_with_stats_and_wake as prepare_automation_with_stats_and_wake,
};
pub use velocity_bars::{build_selected_velocity_bars, visit_selected_velocity_notes};
pub use velocity_manager::{
    VelocityRequest, VelocitySnapshot, VelocitySummaryManager, velocity_data_key,
};
pub use velocity_summary::{VelocityBlock, VelocityLine, VelocitySummary, VelocityViewWindow};
pub use world::{
    AUTOMATION_LOD_BLOCKS, AUTOMATION_LOD_MAX_PX, AutomationCurveBuildStats, AutomationCurveEvent,
    AutomationCurveInput, AutomationCurveLaneInput, AutomationCurveManager, AutomationCurvePlan,
    AutomationCurveSnapshot, AutomationCurveUpdate, AutomationCurveWake, AutomationCurveWindow,
};
