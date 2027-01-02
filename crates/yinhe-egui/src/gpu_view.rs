//! 桌面 GPU 视图公共层：纹理映射、内容指纹、呈现计划与即时叠加。
//!
//! 这里只承载 PR / AR / AM 共用的渲染机制；各视图的几何、手势、数据失效
//! 规则和调度策略留在各自模块，避免公共层反向依赖具体视图。

mod display;
mod placement;
mod plan;
mod presentation;

pub(crate) use display::HorizontalDisplay;
#[cfg(test)]
pub(crate) use placement::texture_placement;
pub(crate) use placement::{ContentSignature, TexturePlacement, ViewParams, content_insets_parts};
pub(crate) use plan::{FrameOutput, PaintPlan, present_paint_plan};
pub(crate) use presentation::{
    AdoptionFacts, CoverageInput, CoverageState, PresentedContent, PresentedTexture,
    SourcePresence, classify_coverage, decide_adoption, displayed_matches_data, fixed_placement,
    source_presence,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render_context::UiWake;
    use yinhe_wgpu::Uniforms;

    fn uniforms(orientation: u32) -> Uniforms {
        Uniforms {
            width: 320.0,
            height: 200.0,
            pixels_per_tick: 0.1,
            key_height: 10.0,
            keyboard_width: 40.0,
            orientation,
            mode: 1,
            key_count: 128,
            row_count: 128,
            ..Default::default()
        }
    }

    /// 公共放置实现：同视口恒等、平移后按旧纹理坐标映射、布局不兼容拒绝。
    #[test]
    fn placement_to_reuses_identity_transform_and_rejects_layout_change() {
        let base = uniforms(0);
        let scene = ViewParams::from_uniforms(&base);
        let same = scene
            .placement_to(&scene, (1.0, 1.0))
            .expect("同视口应恒等放置");
        assert!(same.min_x.abs() < 1e-4 && same.min_y.abs() < 1e-4);
        assert!((same.size_x - 320.0).abs() < 1e-3);
        assert!((same.size_y - 200.0).abs() < 1e-3);

        let mut panned = base;
        panned.scroll_x = 20.0;
        let shifted = scene
            .placement_to(&ViewParams::from_uniforms(&panned), (1.0, 1.0))
            .expect("同布局平移应可重投影");
        assert!(
            (shifted.min_x + 20.0).abs() < 1e-3,
            "min_x={}",
            shifted.min_x
        );

        let swapped = ViewParams::from_uniforms(&uniforms(1));
        assert!(scene.placement_to(&swapped, (1.0, 1.0)).is_none());
    }

    #[test]
    fn ui_wake_distinguishes_missing_and_present_context() {
        let none = UiWake::default();
        assert!(!none.is_some());
        none.notify();
        assert!(none.automation_wake().is_none());

        let ctx = eframe::egui::Context::default();
        let wake = UiWake::from_ctx(&ctx);
        assert!(wake.is_some());
        wake.notify();
        assert!(wake.automation_wake().is_some());
        assert!(wake.context().is_some());
    }
}
