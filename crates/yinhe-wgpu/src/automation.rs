pub(crate) mod data_lines;
pub(crate) mod ghost;
mod prepare;
pub(crate) mod velocity_bars;
pub(crate) mod velocity_manager;
pub(crate) mod velocity_summary;

pub use data_lines::{ANCHOR_SCALE_DESKTOP, ANCHOR_SCALE_TOUCH};
pub use ghost::{
    build_lane_multi_copy, build_lane_multi_move, build_lane_override, build_lane_shape_override,
};
pub use prepare::{
    ArrAutomationLane, AutomationGhost, prepare as prepare_automation, prepare_arr_automation,
    prepare_folded_automation, prepare_folded_automation_ghost,
};
pub use velocity_bars::build_selected_velocity_bars;
pub use velocity_manager::{VelocityRequest, VelocitySnapshot, VelocitySummaryManager};
pub use velocity_summary::{VelocityBlock, VelocityLine, VelocitySummary, VelocityViewWindow};
