//! PR 渐进调度纯逻辑回归测试。

use super::*;
use crate::gpu_view::{
    ContentSignature, FrameOutput, PaintPlan, TexturePlacement, ViewParams, texture_placement,
};
use yinhe_wgpu::Uniforms;

use crate::test_support::{headless_render_state, read_rgba};

impl DisplayedFrame {
    fn active_horizontal_display(
        &self,
        uniforms: &Uniforms,
        actual: (u32, u32),
    ) -> Option<crate::gpu_view::HorizontalDisplay> {
        self.active_canvas()?.display(&self.scene, uniforms, actual)
    }
}

impl InFlight {
    pub(super) fn test_pending(done: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Self {
        Self {
            completion: GpuCompletion {
                done,
                done_at: Some(std::sync::Arc::new(std::sync::Mutex::new(None))),
            },
            started: std::time::Instant::now(),
            chunks: 1,
            update_budget: false,
            timing_id: None,
            waited_frames: 0,
        }
    }
}

impl ProgressiveState {
    /// 测试辅助：用实测每 chunk 耗时把本帧预算压到 1 chunk。
    fn force_tiny_budget(&mut self) {
        self.force_chunk_budget(1);
    }

    pub(crate) fn perf_snapshot(&self) -> ProgressivePerfSnapshot {
        self.metrics.snapshot()
    }

    pub(crate) fn current_display_exact(
        &self,
        version: ContentVersion,
        uniforms: &Uniforms,
        actual: (u32, u32),
    ) -> bool {
        let in_flight_done = self
            .in_flight
            .as_ref()
            .is_none_or(|f| f.completion.is_done());
        if !in_flight_done || self.task.is_some() {
            return false;
        }
        let Some(front) = self.front.as_ref() else {
            return false;
        };
        let scene = ViewParams::from_uniforms(uniforms);
        if !matches!(front.quality, RenderedQuality::Raw) || !front.matches(version, &scene) {
            return false;
        }
        if front.active_horizontal_pending(uniforms, actual) {
            return false;
        }
        true
    }

    pub(crate) fn reset_perf_window(&mut self) {
        self.metrics = PrMetrics::default();
        self.diag.reset_window(&self.metrics);
        self.last_submit_at = None;
        self.last_frame_had_pending = false;
        self.front_changed_at = Some(Instant::now());
    }

    pub(crate) fn has_task_for_test(&self) -> bool {
        self.task.is_some()
    }

    pub(crate) fn partial_refresh_stats(&self) -> (u64, u64, u64, u64) {
        (
            self.metrics.partial_refreshes,
            self.metrics.partial_refresh_rects,
            self.metrics.partial_refresh_chunks,
            self.metrics.partial_refresh_skipped,
        )
    }

    pub(crate) fn horizontal_diag_stats(
        &self,
    ) -> (
        u64,
        [u64; horizontal::SEED_REJECT_COUNT],
        [u64; horizontal::INVALIDATE_REASON_COUNT],
    ) {
        (
            self.metrics.horizontal_seed_ok,
            self.metrics.horizontal_seed_rejects,
            self.metrics.horizontal_invalidations,
        )
    }

    pub(crate) fn force_chunk_budget(&mut self, chunks: u64) {
        self.forced_budget_chunks = Some(chunks.max(1));
        self.gpu_ms_per_chunk = 0.0;
    }

    pub(crate) fn test_set_in_flight_stub(
        &mut self,
        done: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        self.in_flight = Some(InFlight::test_pending(done));
    }

    pub(crate) fn test_clear_in_flight(&mut self) {
        self.in_flight = None;
    }

    pub(super) fn horizontal_test_status(&self) -> Option<(i64, bool)> {
        self.horizontal()
            .map(|c| (c.covered_floor, c.has_pending()))
    }

    pub(super) fn horizontal_test_status_2d(&self) -> Option<(i64, i64, bool)> {
        self.horizontal()
            .map(|c| (c.covered_floor, c.covered_y_floor, c.has_pending()))
    }

    pub(super) fn horizontal_test_shift_floor(
        &self,
        uniforms: &Uniforms,
        actual: (u32, u32),
    ) -> Option<i64> {
        let front = self.front.as_ref()?;
        front
            .active_canvas()?
            .shift(&front.scene, uniforms, actual)
            .map(|s| s.floor() as i64)
    }

    pub(super) fn horizontal_test_shift_y_floor(&self, uniforms: &Uniforms) -> Option<i64> {
        self.horizontal()?
            .vertical_shift(uniforms)
            .map(|s| s.floor() as i64)
    }
}

pub(crate) fn view_transform_compatible(old: &Uniforms, new: &Uniforms) -> bool {
    ViewParams::from_uniforms(old).transform_compatible(&ViewParams::from_uniforms(new))
}

fn uniforms(
    orientation: u32,
    ppu: f32,
    scroll_x: f32,
    scroll_y: f32,
    key_height: f32,
    tick_origin: u32,
) -> Uniforms {
    Uniforms {
        width: 800.0,
        height: 600.0,
        scroll_x,
        scroll_y,
        pixels_per_tick: ppu,
        key_height,
        keyboard_width: 60.0,
        tick_origin,
        orientation,
        mode: 1,
        key_count: 128,
        key_offset: 0,
        row_count: 128,
        ..Default::default()
    }
}

fn placement(old: &Uniforms, new: &Uniforms) -> TexturePlacement {
    texture_placement(
        &ViewParams::from_uniforms(old),
        &ViewParams::from_uniforms(new),
        (1.0, 1.0),
    )
    .expect("compatible layout")
}

#[test]
fn identity_view_maps_texture_to_itself() {
    let u = uniforms(0, 0.1, 0.0, 120.0, 12.0, 0);
    let p = placement(&u, &u);
    assert!((p.min_x).abs() < 1e-4);
    assert!((p.min_y).abs() < 1e-4);
    assert!((p.size_x - 800.0).abs() < 1e-3);
    assert!((p.size_y - 600.0).abs() < 1e-3);
}

fn piece_bounds(p: &TexturePlacement) -> (f32, f32, f32, f32) {
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
    let pieces = p.pieces(rect);
    let min_x = pieces
        .iter()
        .map(|(d, _)| d.min.x)
        .fold(f32::INFINITY, f32::min);
    let max_x = pieces
        .iter()
        .map(|(d, _)| d.max.x)
        .fold(f32::NEG_INFINITY, f32::max);
    let min_y = pieces
        .iter()
        .map(|(d, _)| d.min.y)
        .fold(f32::INFINITY, f32::min);
    let max_y = pieces
        .iter()
        .map(|(d, _)| d.max.y)
        .fold(f32::NEG_INFINITY, f32::max);
    (min_x, max_x, min_y, max_y)
}

#[test]
fn horizontal_pan_shifts_texture_without_rescaling() {
    let old = uniforms(0, 0.1, 10.0, 120.0, 12.0, 0);
    let new = uniforms(0, 0.1, 60.0, 120.0, 12.0, 0);
    let p = placement(&old, &new);
    // 视口右移 50px：旧内容向左贴 50px。
    assert!((p.min_x + 50.0).abs() < 1e-3);
    assert!((p.min_y).abs() < 1e-3);
    assert!((p.size_x - 800.0).abs() < 1e-3);
    assert!((p.size_y - 600.0).abs() < 1e-3);
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
    let pieces = p.pieces(rect);
    // 只铺音乐内容区：左侧 60px 键盘列不参与，右侧缺失区按最后一列音乐内容 Clamp。
    let (min_x, max_x, min_y, max_y) = piece_bounds(&p);
    assert!((min_x - 60.0).abs() < 0.2, "min_x={min_x}");
    assert!((max_x - 800.0).abs() < 0.2);
    assert!((min_y - 0.0).abs() < 0.2);
    assert!((max_y - 600.0).abs() < 0.2);
    let right_clamp = pieces
        .iter()
        .find(|(d, uv)| d.max.x > 799.0 && uv.width().abs() < 1e-5)
        .expect("右侧应钳制到末列有效音乐像素");
    assert!((right_clamp.1.min.x - 1.0).abs() < 1e-4);
    for (_, uv) in &pieces {
        assert!(uv.min.x >= -1e-5 && uv.max.x <= 1.0 + 1e-5);
        assert!(uv.min.y >= -1e-5 && uv.max.y <= 1.0 + 1e-5);
    }
}

#[test]
fn pan_left_and_vertical_pan_extend_clamped_edges() {
    let old = uniforms(0, 0.1, 60.0, 120.0, 12.0, 0);
    let new = uniforms(0, 0.1, 10.0, 170.0, 12.0, 0);
    let p = placement(&old, &new);
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
    let pieces = p.pieces(rect);
    let left_clamp = pieces
        .iter()
        .find(|(d, uv)| d.min.x < 61.0 && uv.width().abs() < 1e-5)
        .expect("左侧空白进入音乐区时应钳制到首列有效音乐内容");
    assert!((left_clamp.1.min.x - 60.0 / 800.0).abs() < 1e-4);
    let bottom_clamp = pieces
        .iter()
        .find(|(d, uv)| d.max.y > 599.0 && uv.height().abs() < 1e-5)
        .expect("底部应钳制到末行有效音乐内容");
    assert!((bottom_clamp.1.min.y - 1.0).abs() < 1e-4);
    let (min_x, max_x, min_y, max_y) = piece_bounds(&p);
    assert!((min_x - 60.0).abs() < 0.2);
    assert!((max_x - 800.0).abs() < 0.2);
    assert!((min_y - 0.0).abs() < 0.2);
    assert!((max_y - 600.0).abs() < 0.2);
    for (_, uv) in &pieces {
        assert!(uv.min.x >= -1e-5 && uv.max.x <= 1.0 + 1e-5);
        assert!(uv.min.y >= -1e-5 && uv.max.y <= 1.0 + 1e-5);
    }
}

#[test]
fn pieces_clamp_within_uv_max_without_sampling_outside_capture() {
    let old = uniforms(0, 0.1, 10.0, 120.0, 12.0, 0);
    let new = uniforms(0, 0.1, 60.0, 120.0, 12.0, 0);
    let mut p = placement(&old, &new);
    p.uv_max_x = 0.75;
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
    let pieces = p.pieces(rect);
    assert!(!pieces.is_empty());
    for (_, uv) in &pieces {
        assert!(uv.min.x >= -1e-5 && uv.max.x <= 0.75 + 1e-5);
        assert!(uv.min.y >= -1e-5 && uv.max.y <= 1.0 + 1e-5);
    }
    let right_clamp = pieces
        .iter()
        .find(|(d, uv)| d.max.x > 799.0 && uv.width().abs() < 1e-5)
        .expect("右侧边缘钳制片段");
    assert!((right_clamp.1.min.x - 0.75).abs() < 1e-4);
}

#[test]
fn horizontal_zoom_scales_around_anchor_with_origin_switch() {
    // 模拟 split_time_scroll 切换整数原点：old 0.1ppu/scroll 0 → new 0.2ppu/scroll 100
    // 即新视口原点 tick=500、相对滚动 0，tick=0 的屏幕位置从 60 变到 -40。
    let old = uniforms(0, 0.1, 0.0, 0.0, 12.0, 0);
    let new = uniforms(0, 0.2, 0.0, 0.0, 12.0, 500);
    let p = placement(&old, &new);
    assert!((p.min_x - (-60.0 - 100.0)).abs() < 1e-2);
    assert!((p.size_x - 1600.0).abs() < 1e-2);
    // 新旧 y 映射均无偏移。
    assert!(p.min_y.abs() < 1e-3);
}

#[test]
fn clamp_ratio_identity_and_clamped_pan() {
    let u = uniforms(0, 0.1, 10.0, 120.0, 12.0, 0);
    let p = placement(&u, &u);
    assert!(p.clamp_ratio() < 1e-4, "identity clamp={}", p.clamp_ratio());
    let moved = uniforms(0, 0.1, 810.0, 120.0, 12.0, 0);
    let p = placement(&u, &moved);
    assert!(
        p.clamp_ratio() > 0.5,
        "大幅平移应产生明显 Clamp: {}",
        p.clamp_ratio()
    );
}

#[test]
fn vertical_axes_swap_roles() {
    let old = uniforms(1, 0.1, 20.0, 30.0, 12.0, 0);
    let new = uniforms(1, 0.2, 44.0, 30.0, 18.0, 100);
    let p = placement(&old, &new);
    // pitch x：old.x = row*12-20；new.x = row*18-44 = 1.5*old.x + 1.5*20 - 44
    assert!((p.min_x - (30.0 - 44.0)).abs() < 1e-3);
    assert!((p.size_x - 1200.0).abs() < 1e-3);
    // time y：old.y = tick*0.1 - 30；new.y = (tick-100)*0.2 - 30 = 2*old.y + 2*30 - 20 - 30
    assert!((p.min_y - (60.0 - 20.0 - 30.0)).abs() < 1.0);
    assert!((p.size_y - 1200.0).abs() < 1e-2);
}

#[test]
fn ar_vertical_lane_height_zoom_reprojects_with_scroll_anchor() {
    let old = Uniforms {
        width: 800.0,
        height: 600.0,
        scroll_x: 0.0,
        scroll_y: 40.0,
        pixels_per_tick: 0.1,
        keyboard_width: 60.0,
        mode: 2,
        lane_height: 40.0,
        key_count: 128,
        row_count: 128,
        layout_hash: 0,
        ..Default::default()
    };
    let mut zoom_in = old;
    zoom_in.lane_height = 80.0;
    zoom_in.scroll_y = 80.0;
    let p = placement(&old, &zoom_in);
    // 局部坐标 ay = 80/40 = 2；by = 旧 scroll_y*ay - 新 scroll_y = 40*2 - 80 = 0。
    assert!((p.min_y - 0.0).abs() < 1e-3, "min_y={}", p.min_y);
    assert!((p.size_y - 1200.0).abs() < 1e-2, "size_y={}", p.size_y);
    // 旧局部 y=40（第 2 行顶部在旧 scroll=40 时）映射到新局部 80。
    assert!((40.0 * 2.0 + p.min_y - 80.0).abs() < 1e-3);

    // 缩小 + 非零滚动：ay=0.5，by=旧 scroll*ay - 新 scroll。
    let mut zoom_out = old;
    zoom_out.lane_height = 20.0;
    zoom_out.scroll_y = 15.0;
    let p2 = placement(&old, &zoom_out);
    assert!((p2.min_y - (40.0 * 0.5 - 15.0)).abs() < 1e-3);
    assert!((p2.size_y - 300.0).abs() < 1e-2);

    // 非等比/无效行高、行重排（layout_hash 变化）继续失效。
    let mut bad = zoom_in;
    bad.lane_height = 0.0;
    assert!(
        texture_placement(
            &ViewParams::from_uniforms(&old),
            &ViewParams::from_uniforms(&bad),
            (1.0, 1.0),
        )
        .is_none()
    );
    let mut reordered = zoom_in;
    reordered.layout_hash ^= 1;
    assert!(
        texture_placement(
            &ViewParams::from_uniforms(&old),
            &ViewParams::from_uniforms(&reordered),
            (1.0, 1.0),
        )
        .is_none()
    );
}

#[test]
fn incompatible_layout_or_orientation_is_rejected() {
    let old = uniforms(0, 0.1, 0.0, 0.0, 12.0, 0);
    let mut vertical = old;
    vertical.orientation = 1;
    assert!(
        texture_placement(
            &ViewParams::from_uniforms(&old),
            &ViewParams::from_uniforms(&vertical),
            (1.0, 1.0)
        )
        .is_none()
    );
    let mut folded = old;
    folded.layout_hash ^= 1;
    assert!(
        texture_placement(
            &ViewParams::from_uniforms(&old),
            &ViewParams::from_uniforms(&folded),
            (1.0, 1.0)
        )
        .is_none()
    );
    let mut bad_ppu = old;
    bad_ppu.pixels_per_tick = 0.0;
    assert!(
        texture_placement(
            &ViewParams::from_uniforms(&old),
            &ViewParams::from_uniforms(&bad_ppu),
            (1.0, 1.0)
        )
        .is_none()
    );
}

#[test]
fn tick_window_overlap_cancels_only_when_old_job_left_screen() {
    let old = uniforms(0, 0.1, 0.0, 0.0, 12.0, 0);
    let mut moved = old;
    moved.scroll_x = 100.0;
    assert!(tick_spans_overlap(&old, &moved), "小幅平移仍应保留锚定任务");
    let mut far = old;
    far.scroll_x = 100_000.0; // 10 万 tick 之外，窗口无交集
    assert!(!tick_spans_overlap(&old, &far), "旧视口完全离开屏幕应取消");
    let mut vertical_old = uniforms(1, 0.1, 0.0, 0.0, 12.0, 0);
    vertical_old.height = 600.0;
    let mut vertical_new = vertical_old;
    vertical_new.scroll_y = 120.0;
    assert!(tick_spans_overlap(&vertical_old, &vertical_new));
    vertical_new.scroll_y = 1_000_000.0;
    assert!(!tick_spans_overlap(&vertical_old, &vertical_new));
}

#[test]
fn frame_status_separates_continue_use_from_pixel_exactness() {
    let old = uniforms(0, 0.1, 0.0, 0.0, 12.0, 0);
    let job = RenderJob {
        version: ContentVersion::new(1, 1),
        scene: ViewParams::from_uniforms(&old),
        uniforms: old,
        uv_max: (1.0, 1.0),
        requested: (800, 600),
        layer: yinhe_wgpu::ProgressiveLayer::Raw,
        doc_id: 1,
        target_generation: 1,
    };
    let version = ContentVersion::new(1, 1);
    let mut panned = old;
    panned.scroll_x = 100.0;
    let status = job.status(version, &panned);
    assert!(status.can_continue(), "纯平移且时间窗相交仍可继续使用");
    assert!(!status.view_stale_only());

    let mut zoomed = old;
    zoomed.pixels_per_tick = 0.2;
    let status = job.status(version, &zoomed);
    assert!(!status.can_continue());
    assert!(status.view_stale_only());

    let mut far = old;
    far.scroll_x = 100_000.0;
    let status = job.status(version, &far);
    assert!(!status.overlaps_view, "时间窗无交集");
    assert!(!status.can_continue());
    assert!(status.view_stale_only());

    let status = job.status(ContentVersion::new(2, 1), &panned);
    assert!(!status.can_continue() && !status.view_stale_only());

    let mut vertical = old;
    vertical.orientation = 1;
    let status = job.status(version, &vertical);
    assert!(!status.transform, "布局不可重投影");
    assert!(!status.can_continue() && !status.view_stale_only());
}

#[test]
fn content_signature_changes_when_appearance_changes_but_not_on_pan() {
    let base = uniforms(0, 0.1, 0.0, 100.0, 12.0, 0);
    let mut a = ContentSignature::new();
    a.uniforms_content(&base);
    let mut b = ContentSignature::new();
    let mut panned = base;
    panned.scroll_x = 55.0;
    panned.scroll_y = 210.0;
    panned.pixels_per_tick = 0.25;
    panned.tick_origin = 777;
    b.uniforms_content(&panned);
    let base_hash = a.finish();
    assert_eq!(base_hash, b.finish(), "纯视口平移/缩放不改变内容指纹");

    let mut c = ContentSignature::new();
    let mut changed = base;
    changed.note_outline = 1 - base.note_outline;
    c.uniforms_content(&changed);
    let mut d = ContentSignature::new();
    d.uniforms_content(&base);
    assert_ne!(d.finish(), c.finish());
}

#[test]
fn signature_accumulates_extra_content_fields() {
    let mut a = ContentSignature::new();
    a.u64(7);
    a.f32_slice(&[1.0, 2.0, 3.0]);
    let mut b = ContentSignature::new();
    b.u64(7);
    b.f32_slice(&[1.0, 2.0, 4.0]);
    assert_ne!(a.finish(), b.finish());
}

#[test]
fn view_compatibility_ignores_window_size_but_keeps_layout_identity() {
    let old = uniforms(0, 0.1, 0.0, 0.0, 12.0, 0);
    let mut resized = old;
    resized.width = 1024.0;
    resized.height = 700.0;
    assert!(view_transform_compatible(&old, &resized));
    let mut swapped = old;
    swapped.orientation = 1;
    assert!(!view_transform_compatible(&old, &swapped));
}

struct SingleTextureFixture {
    wgpu_state: std::sync::Arc<eframe::egui_wgpu::RenderState>,
    renderer: yinhe_wgpu::InstanceRenderer,
    render_ctx: crate::render_context::RenderContext,
    base: Uniforms,
}

fn single_texture_fixture(viewport: (u32, u32)) -> Option<SingleTextureFixture> {
    use yinhe_wgpu::{InstanceRenderer, NoteInstance};
    let wgpu_state = headless_render_state()?;
    let mut renderer = InstanceRenderer::new(
        wgpu_state.device.clone(),
        wgpu_state.queue.clone(),
        wgpu_state.target_format,
    );
    if !renderer.supports_progressive_batches() {
        eprintln!("GUARD_SKIP: headless GPU 不支持 progressive batches");
        return None;
    }
    renderer.begin_streaming_cull_upload();
    let notes: Vec<NoteInstance> = (0..700u32)
        .map(|i| NoteInstance {
            start_tick: i,
            end_tick: i + 1,
            packed: NoteInstance::pack(60, 0, 100),
        })
        .collect();
    assert!(renderer.stream_upload_key_raw(60, &notes, 1));
    renderer.upload_track_colors(&[[0.8, 0.2, 0.2, 1.0]]);
    renderer.upload_track_mask(&[true]);
    renderer.upload_track_selected(&std::collections::HashSet::new());
    renderer.upload_selection(&yinhe_wgpu::build_selection_uniform(
        &yinhe_core::Selection::default(),
    ));
    let render_ctx = crate::render_context::RenderContext::from_render_state(
        std::sync::Arc::clone(&wgpu_state),
        viewport.0,
        viewport.1,
    );
    let base = uniforms(0, 0.1, 0.0, 620.0, 10.0, 0);
    Some(SingleTextureFixture {
        wgpu_state,
        renderer,
        render_ctx,
        base,
    })
}

fn run_progressive_frame(
    state: &mut ProgressiveState,
    renderer: &mut yinhe_wgpu::InstanceRenderer,
    render_ctx: &mut crate::render_context::RenderContext,
    budget: &mut crate::paint_budget::SharedFrameBudget,
    uniforms: &Uniforms,
    viewport: (u32, u32),
) -> FrameOutput {
    budget.begin_frame();
    renderer.upload_uniforms(*uniforms);
    state.frame(FrameRequest {
        render_ctx,
        renderer,
        uniforms,
        version: ContentVersion::new(1, 1),
        doc_id: 1,
        dirty_ranges: None,
        style_dirty_ranges: None,
        requested_physical: viewport,
        lod_enabled: false,
        selected_has_notes: false,
    })
}

#[allow(clippy::too_many_arguments)]
fn run_progressive_frame_sig(
    state: &mut ProgressiveState,
    renderer: &mut yinhe_wgpu::InstanceRenderer,
    render_ctx: &mut crate::render_context::RenderContext,
    budget: &mut crate::paint_budget::SharedFrameBudget,
    uniforms: &Uniforms,
    viewport: (u32, u32),
    content_sig: u64,
    data_sig: u64,
    selected_has_notes: bool,
) -> FrameOutput {
    budget.begin_frame();
    renderer.upload_uniforms(*uniforms);
    state.frame(FrameRequest {
        render_ctx,
        renderer,
        uniforms,
        version: ContentVersion::new(data_sig, content_sig),
        doc_id: 1,
        dirty_ranges: None,
        style_dirty_ranges: None,
        requested_physical: viewport,
        lod_enabled: false,
        selected_has_notes,
    })
}

struct RichFixture {
    wgpu_state: std::sync::Arc<eframe::egui_wgpu::RenderState>,
    renderer: yinhe_wgpu::InstanceRenderer,
    render_ctx: crate::render_context::RenderContext,
    base: Uniforms,
}

fn rich_fixture(viewport: (u32, u32)) -> Option<RichFixture> {
    use yinhe_wgpu::{InstanceRenderer, NoteInstance};
    let wgpu_state = headless_render_state()?;
    let mut renderer = InstanceRenderer::new(
        wgpu_state.device.clone(),
        wgpu_state.queue.clone(),
        wgpu_state.target_format,
    );
    if !renderer.supports_progressive_batches() {
        eprintln!("GUARD_SKIP: headless GPU 不支持 progressive batches");
        return None;
    }
    renderer.begin_streaming_cull_upload();
    for (idx, key) in [48u8, 52, 56].into_iter().enumerate() {
        let mut notes = Vec::new();
        // 跨多屏的长音符：覆盖切片接缝、最小宽度与稳定像素。
        notes.push(NoteInstance {
            start_tick: 0,
            end_tick: 900,
            packed: NoteInstance::pack(key, 0, 84),
        });
        let mut t = 11 + idx as u32 * 7;
        while t < 850 {
            let len = if (t / 31).is_multiple_of(3) {
                1
            } else {
                9 + (t % 7)
            };
            let track = ((t / 31) % 3) as u16;
            notes.push(NoteInstance {
                start_tick: t,
                end_tick: t + len,
                packed: NoteInstance::pack(key, track, 40 + (t % 80) as u8),
            });
            t += 31;
        }
        notes.sort_by_key(|n| n.start_tick);
        assert!(renderer.stream_upload_key_raw(key, &notes, 1));
    }
    renderer.upload_track_colors(&[
        [0.85, 0.25, 0.2, 1.0],
        [0.25, 0.75, 0.35, 1.0],
        [0.3, 0.45, 0.9, 1.0],
    ]);
    renderer.upload_track_mask(&[true, true, true]);
    renderer.upload_track_selected(&[1u16].into_iter().collect());
    renderer.upload_selection(&yinhe_wgpu::build_selection_uniform(
        &yinhe_core::Selection::default(),
    ));
    let render_ctx = crate::render_context::RenderContext::from_render_state(
        std::sync::Arc::clone(&wgpu_state),
        viewport.0,
        viewport.1,
    );
    let mut base = uniforms(0, 2.0, 200.0, 620.0, 10.0, 0);
    base.note_outline = 1;
    Some(RichFixture {
        wgpu_state,
        renderer,
        render_ctx,
        base,
    })
}

fn render_full_reference(
    wgpu_state: &eframe::egui_wgpu::RenderState,
    renderer: &mut yinhe_wgpu::InstanceRenderer,
    viewport: (u32, u32),
    uniforms: &Uniforms,
) -> Vec<[u8; 4]> {
    renderer.upload_uniforms(*uniforms);
    let texture = wgpu_state.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("horizontal_reference"),
        size: wgpu::Extent3d {
            width: viewport.0,
            height: viewport.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu_state.target_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    let mut enc = wgpu_state
        .device
        .create_command_encoder(&Default::default());
    renderer.draw(&mut enc, &view, viewport.0, viewport.1);
    wgpu_state.queue.submit([enc.finish()]);
    let _ = wgpu_state.device.poll(wgpu::PollType::wait_indefinitely());
    read_rgba(
        &wgpu_state.device,
        &wgpu_state.queue,
        &texture,
        viewport.0,
        viewport.1,
    )
}

/// 按 egui nearest 采样规则，把 HorizontalDisplay 逻辑片段映射回物理像素。
fn sample_horizontal_display(
    display: &crate::gpu_view::HorizontalDisplay,
    uniforms: &Uniforms,
    viewport: (u32, u32),
    texture_pixels: &[[u8; 4]],
) -> (Vec<[u8; 4]>, usize) {
    let content_rect = egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(uniforms.width, uniforms.height),
    );
    let pieces = display.pieces(content_rect);
    assert!(!pieces.is_empty(), "显示片段不应为空");
    let sx = f64::from(viewport.0) / f64::from(uniforms.width);
    let sy = f64::from(viewport.1) / f64::from(uniforms.height);
    let px0 = (f64::from(uniforms.keyboard_width) * sx).ceil() as u32;
    let mut out = vec![[0u8; 4]; (viewport.0 * viewport.1) as usize];
    let mut uncovered = 0usize;
    for py in 0..viewport.1 {
        for px in px0..viewport.0 {
            let logical = egui::pos2(
                ((f64::from(px) + 0.5) / sx) as f32,
                ((f64::from(py) + 0.5) / sy) as f32,
            );
            let mut found = false;
            for (dest, uv) in &pieces {
                if dest.contains(logical) {
                    let fx = (logical.x - dest.min.x) / dest.width();
                    let fy = (logical.y - dest.min.y) / dest.height();
                    let u = uv.min.x + fx * uv.width();
                    let v = uv.min.y + fy * uv.height();
                    let rx = ((u * viewport.0 as f32).floor() as i64)
                        .clamp(0, i64::from(viewport.0) - 1) as u32;
                    let ry = ((v * viewport.1 as f32).floor() as i64)
                        .clamp(0, i64::from(viewport.1) - 1) as u32;
                    out[(py * viewport.0 + px) as usize] =
                        texture_pixels[(ry * viewport.0 + rx) as usize];
                    found = true;
                    break;
                }
            }
            if !found {
                uncovered += 1;
            }
        }
    }
    (out, uncovered)
}

fn physical_keyboard_px(base: &Uniforms, viewport: (u32, u32)) -> i64 {
    let sx = f64::from(viewport.0) / f64::from(base.width);
    (f64::from(base.keyboard_width) * sx).round() as i64
}

/// 两个覆盖区规范区间的交集对应的物理纹理列（必须保持原像素不变）。
fn overlap_physical_columns(
    old_covered: i64,
    new_covered: i64,
    content_len: i64,
    kb_phys: i64,
    texture_w: u32,
) -> Vec<u32> {
    let lo = old_covered.max(new_covered);
    let hi = (old_covered + content_len).min(new_covered + content_len);
    let mut out = Vec::new();
    let p = i64::from(texture_w);
    for c in lo..hi {
        out.push((c + kb_phys).rem_euclid(p) as u32);
    }
    out
}

fn assert_columns_unchanged(
    before: &[[u8; 4]],
    after: &[[u8; 4]],
    columns: &[u32],
    viewport: (u32, u32),
    context: &str,
) {
    let w = viewport.0 as usize;
    let h = viewport.1 as usize;
    for &col in columns {
        let x = col as usize;
        for y in 0..h {
            let idx = y * w + x;
            assert_eq!(
                before[idx], after[idx],
                "{context}: 重叠物理列 {col} 行 {y} 被改写"
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn drain_horizontal(
    state: &mut ProgressiveState,
    renderer: &mut yinhe_wgpu::InstanceRenderer,
    render_ctx: &mut crate::render_context::RenderContext,
    budget: &mut crate::paint_budget::SharedFrameBudget,
    device: &wgpu::Device,
    uniforms: &Uniforms,
    viewport: (u32, u32),
    content_sig: u64,
    data_sig: u64,
    selected_has_notes: bool,
) -> FrameOutput {
    let expected_covered = state
        .horizontal_test_shift_floor(uniforms, viewport)
        .expect("横向状态应可计算平移目标");
    for _ in 0..2000 {
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let out = run_progressive_frame_sig(
            state,
            renderer,
            render_ctx,
            budget,
            uniforms,
            viewport,
            content_sig,
            data_sig,
            selected_has_notes,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let status = state.horizontal_test_status().expect("横向状态应保持");
        if status.0 == expected_covered && !status.1 && state.in_flight.is_none() {
            return out;
        }
    }
    panic!(
        "横向补画未在有限帧内收敛: status={:?}",
        state.horizontal_test_status()
    );
}

/// 单纹理原地渐进期间视口移动时，批处理仍必须按任务锚定视口绘制，
/// 否则会把锚定坐标的批次画成当前视口，重投影后错位。
#[test]
fn detail_batches_keep_anchor_uniforms_when_view_moves() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (320u32, 200u32);
    let Some(fx) = single_texture_fixture(viewport) else {
        return;
    };
    let SingleTextureFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
        ..
    } = fx;
    let device = wgpu_state.device.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    // 把 chunk 预算压到 1，并强制整帧预测超预算，确保 3 个可见 chunk 分多帧补全。
    state.force_tiny_budget();

    let mut panned = base;
    let _ = run_progressive_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
    );
    assert!(state.detail().is_some(), "超预算应进入原地渐进分批");
    assert_eq!(
        state.front.as_ref().expect("front").quality,
        RenderedQuality::Partial
    );

    let anchor_scene = ViewParams::from_uniforms(&base);
    let mut finished = false;
    for step in 1..=12 {
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        panned.scroll_x = step as f32 * 3.0;
        let was_detailing = state.detail().is_some();
        let _ = run_progressive_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &panned,
            viewport,
        );
        if was_detailing {
            assert!(
                renderer.current_uniforms() == Some(base),
                "渐进批次必须使用锚定视口 uniforms，而不是当前移动后的视口"
            );
            let _ = &budget;
            let _ = renderer.poll_gpu_timing();
        }
        if state.detail().is_none() {
            finished = true;
            break;
        }
    }
    assert!(finished, "预算 1 下有限批次应最终补完");
    let front = state.front.as_ref().expect("front");
    assert_eq!(front.quality, RenderedQuality::Raw);
    assert!(
        front.scene.bits_eq(&anchor_scene),
        "补完画面仍锚定首个视口，由重投影贴合当前视口"
    );
}

/// 单纹理在移动 + 大幅缩放过程中始终原子地原地补全；最终停稳画面必须与
/// 同视口一次完整 GPU 绘制逐像素一致，且不会长期停留在错误/残留画面。
#[test]
fn single_texture_progressive_matches_full_draw_after_pan_and_zoom() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (320u32, 200u32);
    let Some(fx) = single_texture_fixture(viewport) else {
        return;
    };
    let SingleTextureFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
        ..
    } = fx;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();

    // 初始进入原地渐进。
    state.force_tiny_budget();
    let _ = run_progressive_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
    );
    assert!(state.detail().is_some());

    // 连续平移 + 大幅缩放，模拟真实交互。
    for step in 1..=20u32 {
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let mut moved = base;
        moved.pixels_per_tick = 0.1 + (step % 5) as f32 * 0.02;
        moved.scroll_x = step as f32 * 17.0;
        moved.scroll_y = 620.0 + (step % 3) as f32 * 5.0;
        let _ = run_progressive_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &moved,
            viewport,
        );
    }

    let mut final_u = base;
    final_u.pixels_per_tick = 0.07;
    final_u.scroll_x = 5.0;
    final_u.scroll_y = 620.0;
    // 让共享时间片被其他画布占满，迫使最终视口走原地渐进而非快速整帧。
    budget.record_gpu(crate::paint_budget::CanvasKind::Ar, 12.66);
    // 二维环画布现在可跨 scroll_y 变化复用；本用例专门覆盖最终缩放进入
    // 原地渐进分批的路径，因此显式丢弃旧环画布，避免被缩放整帧快速路径吸收。
    state.clear_horizontal();
    let final_scene = ViewParams::from_uniforms(&final_u);
    let mut saw_final_detail = false;
    let mut settled = false;
    for _ in 0..80 {
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let out = run_progressive_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &final_u,
            viewport,
        );
        if state.detail().is_some() {
            saw_final_detail = true;
        }
        if state.detail().is_none()
            && state
                .front
                .as_ref()
                .is_some_and(|f| f.quality == RenderedQuality::Raw && f.scene.bits_eq(&final_scene))
            && !out.repaint
        {
            settled = true;
            break;
        }
    }
    assert!(saw_final_detail, "最终视口应走原地渐进分批");
    assert!(settled, "移动 + 缩放后必须停稳在精确当前视口");
    let _ = device.poll(wgpu::PollType::wait_indefinitely());

    let got = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );

    let reference = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("single_texture_reference"),
        size: wgpu::Extent3d {
            width: viewport.0,
            height: viewport.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu_state.target_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let ref_view = reference.create_view(&Default::default());
    renderer.upload_uniforms(final_u);
    let mut enc = device.create_command_encoder(&Default::default());
    renderer.draw(&mut enc, &ref_view, viewport.0, viewport.1);
    queue.submit([enc.finish()]);
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let want = read_rgba(&device, &queue, &reference, viewport.0, viewport.1);
    assert_eq!(got.len(), want.len());
    let diff = got.iter().zip(want.iter()).filter(|(a, b)| a != b).count();
    assert_eq!(diff, 0, "单纹理渐进最终画面必须与完整绘制逐像素一致");
}

/// 超预算启动渐进时，清空必须在同一提交中绘制首批音符，不能出现纯空白帧。
#[test]
fn incremental_start_draws_first_batch_without_blank_frame() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (320u32, 200u32);
    let Some(fx) = single_texture_fixture(viewport) else {
        return;
    };
    let SingleTextureFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
        ..
    } = fx;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    state.force_tiny_budget();

    let _ = run_progressive_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
    );
    assert!(state.detail().is_some(), "预算 1 应停在中途渐进状态");
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let pixels = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let bright = pixels
        .iter()
        .filter(|px| px[0] > 8 || px[1] > 8 || px[2] > 8)
        .count();
    assert!(
        bright > 0,
        "启动渐进的当帧必须已绘制首批音符，而不是只清空纹理留下空白帧"
    );
}

#[test]
fn full_render_fits_uses_unified_chunk_budget() {
    let mut state = ProgressiveState::default();
    // 无 GPU 样本时使用默认 chunk 预算（256）。
    assert!(state.full_render_fits(256));
    assert!(!state.full_render_fits(257));
    // 真实 GPU 样本直接决定预算，预算边界随实测耗时变化。
    state.record_gpu_ms_per_chunk(5.0, 100);
    let budget = state.budget_chunks();
    assert!(budget > 1 && budget < 256, "budget={budget}");
    assert!(state.full_render_fits(budget));
    assert!(!state.full_render_fits(budget + 1));
    // 单个慢样本按 EWMA 平滑，不会让预算永久锁死；后续快样本可恢复。
    let before = state.budget_chunks();
    state.record_gpu_ms_per_chunk(50.0, 100);
    let after_slow = state.budget_chunks();
    assert!(after_slow < before);
    for _ in 0..12 {
        state.record_gpu_ms_per_chunk(5.0, 100);
    }
    assert!(state.budget_chunks() > after_slow);
    // 强迫预算对整帧路径同样生效。
    state.force_chunk_budget(10);
    assert!(state.full_render_fits(10));
    assert!(!state.full_render_fits(11));
}

#[test]
fn moving_never_idles_gpu_when_over_budget() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (320u32, 200u32);
    let Some(fx) = single_texture_fixture(viewport) else {
        return;
    };
    let SingleTextureFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
        ..
    } = fx;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    state.gpu_ms_per_chunk = 0.001;

    let _ = run_progressive_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let mut prev_shown: Option<Vec<[u8; 4]>> = None;
    let mut last_scene = base;
    for step in 1..=4u32 {
        last_scene.scroll_x = step as f32 * 3.0;
        let out = run_progressive_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &last_scene,
            viewport,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        assert!(state.detail().is_none(), "预算内连续移动应直接整帧更新");
        let front = state.front.as_ref().expect("front");
        assert_eq!(front.quality, RenderedQuality::Raw);
        assert!(front.scene.bits_eq(&ViewParams::from_uniforms(&last_scene)));
        let pixels = read_rgba(
            &device,
            &queue,
            render_ctx.front_texture(),
            viewport.0,
            viewport.1,
        );
        let shown = match out.paint {
            PaintPlan::Horizontal(display) => {
                let (shown, uncovered) =
                    sample_horizontal_display(&display, &last_scene, viewport, &pixels);
                assert_eq!(uncovered, 0, "横向移动中间帧不得留下未覆盖空白");
                assert!(
                    shown.iter().any(|px| px[3] > 0),
                    "横向移动中间帧必须保留可见旧画面"
                );
                shown
            }
            _ => pixels,
        };
        if let Some(prev) = prev_shown.take() {
            assert_ne!(
                shown, prev,
                "连续移动的中间帧必须实际更新画面，而不是停留在旧帧"
            );
        }
        prev_shown = Some(shown);
    }

    for _ in 0..16 {
        if matches!(
            renderer.poll_gpu_timing(),
            yinhe_wgpu::GpuTimingPoll::Pending
        ) {
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
        } else {
            break;
        }
    }
    state.force_chunk_budget(1);
    let mut moving_view = last_scene;
    moving_view.scroll_x += 3.0;
    let updates_before = state.perf_snapshot().texture_updates;
    let out = run_progressive_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &moving_view,
        viewport,
    );
    assert!(matches!(
        out.paint,
        PaintPlan::Preview(_) | PaintPlan::Horizontal(_)
    ));
    let progressed = state.perf_snapshot().texture_updates > updates_before
        || state.detail().is_some()
        || state.horizontal().is_some();
    assert!(
        progressed,
        "GPU 空闲且超预算时必须立即推进绘制，不能只重投影旧画面"
    );
    let _ = ViewParams::from_uniforms(&moving_view);
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let first_batch = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    assert!(
        first_batch
            .iter()
            .any(|px| px[0] > 8 || px[1] > 8 || px[2] > 8),
        "超预算移动启动的首批必须绘制可见内容，不能留下空白帧"
    );
}

#[test]
fn gpu_per_chunk_estimate_is_smoothed_against_single_outlier() {
    let mut state = ProgressiveState::default();
    state.record_gpu_ms_per_chunk(10.0, 1000);
    assert!((state.gpu_ms_per_chunk - 0.01).abs() < 1e-9);
    // 单个慢样本只按 0.5 权重注入，不能把整帧预测直接翻倍卡死。
    state.record_gpu_ms_per_chunk(30.0, 1000);
    assert!((state.gpu_ms_per_chunk - 0.02).abs() < 1e-9);
    // 后续恢复正常样本后预测继续下降。
    state.record_gpu_ms_per_chunk(10.0, 1000);
    assert!((state.gpu_ms_per_chunk - 0.015).abs() < 1e-9);
}

#[test]
fn zero_or_invalid_timing_samples_do_not_shrink_budget() {
    let mut state = ProgressiveState::default();
    state.record_gpu_ms_per_chunk(10.0, 1000);
    let base = state.gpu_ms_per_chunk;
    state.record_gpu_ms_per_chunk(0.0, 1000);
    state.record_gpu_ms_per_chunk(-1.0, 1000);
    state.record_gpu_ms_per_chunk(f64::NAN, 1000);
    state.record_gpu_ms_per_chunk(10.0, 0);
    assert_eq!(state.gpu_ms_per_chunk, base);
}

/// 异常慢样本把预算压低后，后续满批的真实完成耗时（含固定同步开销）
/// 必须逐批把预算拉回；固定开销在小批次被摊大也不能让预算永久锁死。
#[test]
fn slow_sample_budget_recovers_through_full_batches() {
    let mut state = ProgressiveState::default();
    state.record_gpu_ms_per_chunk(5.0, 100);
    let normal_budget = state.budget_chunks();
    assert!(normal_budget > 10);
    // 一次提交混入 500ms 的异常耗时。
    state.record_gpu_ms_per_chunk(500.0, normal_budget);
    let collapsed = state.budget_chunks();
    assert!(collapsed < normal_budget);
    let mut batch = collapsed;
    let mut steps = 0;
    // 固定 0.5ms 完成开销会让稳态预算略低于无开销的理论值，但不阻止恢复。
    let recovered = normal_budget * 4 / 5;
    while state.budget_chunks() < recovered && steps < 32 {
        // 满批真实完成时间 = 0.5ms 固定完成开销 + 正常每 chunk 5/100ms。
        let sample_total_ms = 0.5 + batch as f64 * (5.0 / 100.0);
        assert!(batch >= state.budget_chunks(), "只有满批才参与校准");
        state.record_gpu_ms_per_chunk(sample_total_ms, batch);
        batch = state.budget_chunks();
        steps += 1;
    }
    assert!(
        steps > 0 && steps < 32,
        "预算应在有限满批内恢复，实际 {steps}"
    );
    assert!(
        state.budget_chunks() >= recovered,
        "慢样本后预算应恢复到接近正常水平，实际 {} / {}",
        state.budget_chunks(),
        normal_budget
    );
}

/// 横向纯平移：只补新增列，最终合成必须与同视口完整绘制逐像素一致。
#[test]
fn horizontal_pan_matches_full_render_pixel_exact() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (320u32, 200u32);
    let Some(fx) = rich_fixture(viewport) else {
        return;
    };
    let RichFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
    } = fx;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();

    let first = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        7,
        7,
        true,
    );
    assert!(
        state.horizontal().is_some(),
        "完整 Raw 帧应建立横向循环状态（paint={:?}）",
        first.paint
    );
    state.force_chunk_budget(2);

    let sx = f64::from(viewport.0) / f64::from(base.width);
    let px0 = (f64::from(base.keyboard_width) * sx).ceil() as u32;
    let mut u = base;
    for step_px in [1.0f64, 8.0, 32.0] {
        u.scroll_x += (step_px / sx) as f32;
        let out = drain_horizontal(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &device,
            &u,
            viewport,
            7,
            7,
            true,
        );
        let PaintPlan::Horizontal(display) = out.paint else {
            panic!("横向平移应保持单纹理循环合成: {:?}", out.paint);
        };
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let tex = read_rgba(
            &device,
            &queue,
            render_ctx.front_texture(),
            viewport.0,
            viewport.1,
        );
        let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &u);
        let (sampled, uncovered) = sample_horizontal_display(&display, &u, viewport, &tex);
        assert_eq!(uncovered, 0, "step={step_px}: 音乐内容区不应有未覆盖像素");
        let mut mismatches = 0usize;
        let mut compared = 0usize;
        for py in 0..viewport.1 {
            for px in px0..viewport.0 {
                let idx = (py * viewport.0 + px) as usize;
                compared += 1;
                if sampled[idx] != reference[idx] {
                    mismatches += 1;
                }
            }
        }
        assert!(compared > 0);
        assert_eq!(
            mismatches, 0,
            "step={step_px}px: 横向补画合成与完整绘制存在 {mismatches}/{compared} 像素差"
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn drain_vertical_or_diagonal(
    state: &mut ProgressiveState,
    renderer: &mut yinhe_wgpu::InstanceRenderer,
    render_ctx: &mut crate::render_context::RenderContext,
    budget: &mut crate::paint_budget::SharedFrameBudget,
    device: &wgpu::Device,
    uniforms: &Uniforms,
    viewport: (u32, u32),
    content_sig: u64,
    data_sig: u64,
    selected_has_notes: bool,
) -> FrameOutput {
    let expected_x = state
        .horizontal_test_shift_floor(uniforms, viewport)
        .expect("环画布应可计算横向目标");
    let expected_y = state
        .horizontal_test_shift_y_floor(uniforms)
        .expect("环画布应可计算纵向目标");
    for _ in 0..120 {
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let out = run_progressive_frame_sig(
            state,
            renderer,
            render_ctx,
            budget,
            uniforms,
            viewport,
            content_sig,
            data_sig,
            selected_has_notes,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let status = state
            .horizontal_test_status_2d()
            .expect("纵向/斜向平移应保持二维环画布");
        if status == (expected_x, expected_y, false) && state.in_flight.is_none() {
            return out;
        }
    }
    panic!(
        "二维环补画未在有限帧内收敛: status={:?}",
        state.horizontal_test_status_2d()
    );
}

/// 纯纵向平移与斜向平移进入二维环复用：只补写新进入的规范行/列，最终合成
/// 必须与同视口完整绘制逐像素一致。
#[test]
fn vertical_and_diagonal_pan_matches_full_render_pixel_exact() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (320u32, 200u32);
    let Some(fx) = rich_fixture(viewport) else {
        return;
    };
    let RichFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
    } = fx;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    let first = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        7,
        7,
        true,
    );
    assert!(
        state.horizontal().is_some(),
        "完整 Raw 帧应建立环画布（paint={:?}）",
        first.paint
    );
    state.force_chunk_budget(4096);
    let sx = f64::from(viewport.0) / f64::from(base.width);
    let sy = f64::from(viewport.1) / f64::from(base.height);
    let px0 = (f64::from(base.keyboard_width) * sx).ceil() as u32;
    let mut u = base;
    let steps: [(f64, f64); 5] = [
        (0.0, 3.0),
        (0.0, -2.0),
        (4.0, 2.0),
        (-3.0, 5.0),
        (6.0, -4.0),
    ];
    for (dx_px, dy_px) in steps {
        u.scroll_x += (dx_px / sx) as f32;
        u.scroll_y += (dy_px / sy) as f32;
        let out = drain_vertical_or_diagonal(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &device,
            &u,
            viewport,
            7,
            7,
            true,
        );
        assert!(state.horizontal().is_some(), "平移后应保留二维环画布");
        let PaintPlan::Horizontal(display) = out.paint else {
            panic!("纵向/斜向平移应使用环合成: {:?}", out.paint);
        };
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let tex = read_rgba(
            &device,
            &queue,
            render_ctx.front_texture(),
            viewport.0,
            viewport.1,
        );
        let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &u);
        let (sampled, uncovered) = sample_horizontal_display(&display, &u, viewport, &tex);
        assert_eq!(
            uncovered, 0,
            "step=({dx_px},{dy_px}): 音乐内容区不应有未覆盖像素"
        );
        let mut mismatches = 0usize;
        let mut compared = 0usize;
        for py in 0..viewport.1 {
            for px in px0..viewport.0 {
                let idx = (py * viewport.0 + px) as usize;
                compared += 1;
                if sampled[idx] != reference[idx] {
                    mismatches += 1;
                }
            }
        }
        assert!(compared > 0);
        assert_eq!(
            mismatches, 0,
            "step=({dx_px},{dy_px}): 纵向/斜向环合成与完整绘制存在 {mismatches}/{compared} 像素差"
        );
    }
}

/// 跨越物理行接缝的纵向平移：新进入的 key 行从纹理底部回绕写入已滚出
/// 覆盖区的物理行，合成仍必须与完整绘制逐像素一致。
#[test]
fn vertical_wrap_pan_matches_full_render_pixel_exact() {
    use crate::paint_budget::SharedFrameBudget;
    use yinhe_wgpu::{InstanceRenderer, NoteInstance};

    let viewport = (320u32, 200u32);
    let Some(wgpu_state) = headless_render_state() else {
        return;
    };
    let mut renderer = InstanceRenderer::new(
        wgpu_state.device.clone(),
        wgpu_state.queue.clone(),
        wgpu_state.target_format,
    );
    if !renderer.supports_progressive_batches() {
        eprintln!("GUARD_SKIP: headless GPU 不支持 progressive batches");
        return;
    }
    renderer.begin_streaming_cull_upload();
    for (idx, key) in [0u8, 4, 8, 48, 52, 56].into_iter().enumerate() {
        let mut notes = Vec::new();
        notes.push(NoteInstance {
            start_tick: 0,
            end_tick: 160,
            packed: NoteInstance::pack(key, 0, 96),
        });
        let mut t = 17 + idx as u32 * 5;
        while t < 220 {
            let len = 4 + (t % 13);
            let track = ((t / 17) % 3) as u16;
            notes.push(NoteInstance {
                start_tick: t,
                end_tick: t + len,
                packed: NoteInstance::pack(key, track, 50 + (t % 60) as u8),
            });
            t += 23;
        }
        notes.sort_by_key(|n| n.start_tick);
        assert!(renderer.stream_upload_key_raw(key, &notes, 1));
    }
    renderer.upload_track_colors(&[
        [0.85, 0.25, 0.2, 1.0],
        [0.25, 0.75, 0.35, 1.0],
        [0.3, 0.45, 0.9, 1.0],
    ]);
    renderer.upload_track_mask(&[true, true, true]);
    renderer.upload_track_selected(&[1u16].into_iter().collect());
    renderer.upload_selection(&yinhe_wgpu::build_selection_uniform(
        &yinhe_core::Selection::default(),
    ));
    let mut render_ctx = crate::render_context::RenderContext::from_render_state(
        std::sync::Arc::clone(&wgpu_state),
        viewport.0,
        viewport.1,
    );
    let mut base = uniforms(0, 2.0, 200.0, 620.0, 10.0, 0);
    base.width = viewport.0 as f32;
    base.height = viewport.1 as f32;
    base.keyboard_width = 24.0;
    base.note_outline = 1;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    let first = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        7,
        7,
        true,
    );
    assert!(
        state.horizontal().is_some(),
        "初始整帧应建立环画布: {:?}",
        first.paint
    );
    state.force_chunk_budget(4096);
    let sx = f64::from(viewport.0) / f64::from(base.width);
    let sy = f64::from(viewport.1) / f64::from(base.height);
    let px0 = (f64::from(base.keyboard_width) * sx).ceil() as u32;
    // 初始可见 key 48/52/56；向下平移 190px 后 key 0/4/8 从底部回绕进入。
    let mut u = base;
    for (dx_px, dy_px) in [(0.0, 190.0), (5.0, 0.0), (0.0, -190.0), (-4.0, 0.0)] {
        u.scroll_x += (dx_px / sx) as f32;
        u.scroll_y += (dy_px / sy) as f32;
        let out = drain_vertical_or_diagonal(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &device,
            &u,
            viewport,
            7,
            7,
            true,
        );
        assert!(state.horizontal().is_some());
        let PaintPlan::Horizontal(display) = out.paint else {
            panic!("跨接缝纵向平移应使用环合成: {:?}", out.paint);
        };
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let tex = read_rgba(
            &device,
            &queue,
            render_ctx.front_texture(),
            viewport.0,
            viewport.1,
        );
        let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &u);
        let (sampled, uncovered) = sample_horizontal_display(&display, &u, viewport, &tex);
        assert_eq!(uncovered, 0, "step=({dx_px},{dy_px}) 应有完整覆盖");
        let mut mismatches = 0usize;
        for py in 0..viewport.1 {
            for px in px0..viewport.0 {
                let idx = (py * viewport.0 + px) as usize;
                if sampled[idx] != reference[idx] {
                    mismatches += 1;
                }
            }
        }
        assert_eq!(
            mismatches, 0,
            "step=({dx_px},{dy_px}): 跨接缝纵向环合成存在像素差"
        );
    }
}

/// 二维环增量超出单帧预算时必须放弃复用并按预算走渐进回退，最终仍与
/// 完整绘制逐像素一致（不能绕过预算强行整帧）。
#[test]
fn diagonal_pan_over_budget_falls_back_and_converges_pixel_exact() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (320u32, 200u32);
    let Some(fx) = rich_fixture(viewport) else {
        return;
    };
    let RichFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
    } = fx;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    state.force_chunk_budget(4096);
    let first = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        7,
        7,
        true,
    );
    assert!(
        state.horizontal().is_some(),
        "初始整帧应建立环画布: {:?}",
        first.paint
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    state.force_chunk_budget(1);
    let sx = f64::from(viewport.0) / f64::from(base.width);
    let sy = f64::from(viewport.1) / f64::from(base.height);
    let mut u = base;
    u.scroll_x += (120.0 / sx) as f32;
    u.scroll_y += (20.0 / sy) as f32;
    let _ = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &u,
        viewport,
        7,
        7,
        true,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(
        state.horizontal().is_none(),
        "超预算二维环增量应回退，不得绕过预算"
    );
    let mut settled = false;
    for _ in 0..500 {
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let out = run_progressive_frame_sig(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &u,
            viewport,
            7,
            7,
            true,
        );
        if state.detail().is_none() && state.in_flight.is_none() && !out.repaint {
            settled = true;
            break;
        }
    }
    assert!(settled, "回退后的渐进重建应在有限帧内完成");
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let got = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &u);
    let sx_scale = f64::from(viewport.0) / f64::from(u.width);
    let px0 = (f64::from(u.keyboard_width) * sx_scale).ceil() as u32;
    let mut mismatches = 0usize;
    for py in 0..viewport.1 {
        for px in px0..viewport.0 {
            let idx = (py * viewport.0 + px) as usize;
            if got[idx] != reference[idx] {
                mismatches += 1;
            }
        }
    }
    assert_eq!(mismatches, 0, "预算回退后的最终画面必须逐像素一致");
}

/// 横向缩放（仅 ppu 变化）：GPU 忙时拉伸旧画面，空闲时整帧原子重绘；
/// 不出现半清空扫描带，最终与完整绘制 0 像素差。
#[test]
fn horizontal_zoom_redraws_full_frame_atomically_and_matches_full_render() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (320u32, 200u32);
    let Some(fx) = rich_fixture(viewport) else {
        return;
    };
    let RichFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
    } = fx;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut budget = SharedFrameBudget::default();
    let mut state = ProgressiveState::default();
    let _ = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        9,
        9,
        true,
    );
    assert!(state.horizontal().is_some(), "完整帧后应处于横向单纹理状态");
    state.force_chunk_budget(1);

    let mut zoomed = base;
    zoomed.pixels_per_tick = 3.0;
    let sx = f64::from(viewport.0) / f64::from(zoomed.width);
    let px0 = (f64::from(zoomed.keyboard_width) * sx).ceil() as u32;
    let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &zoomed);
    let mut done = false;
    for frame in 0..20 {
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let out = run_progressive_frame_sig(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &zoomed,
            viewport,
            9,
            9,
            true,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        match &out.paint {
            PaintPlan::Horizontal(display) => {
                let raw = read_rgba(
                    &device,
                    &queue,
                    render_ctx.front_texture(),
                    viewport.0,
                    viewport.1,
                );
                let (shown, uncovered) =
                    sample_horizontal_display(display, &zoomed, viewport, &raw);
                assert_eq!(uncovered, 0, "第 {frame} 帧旧画面拉伸不得留空洞");
                assert!(shown.iter().any(|px| px[3] > 0));
            }
            PaintPlan::Preview(_) => {
                let raw = read_rgba(
                    &device,
                    &queue,
                    render_ctx.front_texture(),
                    viewport.0,
                    viewport.1,
                );
                let mut mismatches = 0usize;
                for py in 0..viewport.1 {
                    for px in px0..viewport.0 {
                        let idx = (py * viewport.0 + px) as usize;
                        if raw[idx] != reference[idx] {
                            mismatches += 1;
                        }
                    }
                }
                assert_eq!(mismatches, 0, "整帧重绘后应与完整绘制一致");
                done = true;
                break;
            }
            other => panic!("缩放过渡不应回退整屏清空或分带: {other:?}"),
        }
    }
    assert!(done, "GPU 空闲后缩放应整帧完成");
}

/// 强制预算 1/4/16 chunks、1/8/32px 左右移动：重叠物理像素保持、最终逐像素一致。
#[test]
fn horizontal_pan_budgets_preserve_overlap_and_match_full_render() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (320u32, 200u32);
    let Some(fx) = rich_fixture(viewport) else {
        return;
    };
    let RichFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
    } = fx;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let sx = f64::from(viewport.0) / f64::from(base.width);
    let kb_phys = physical_keyboard_px(&base, viewport);
    let texture_w = viewport.0;
    let content_len = i64::from(texture_w) - kb_phys;
    let px0 = kb_phys as u32;

    for budget_chunks in [1u64, 2] {
        let mut state = ProgressiveState::default();
        let mut budget = SharedFrameBudget::default();
        let _ = run_progressive_frame_sig(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &base,
            viewport,
            13,
            13,
            true,
        );
        assert!(state.horizontal().is_some(), "初始完整帧应建立横向状态");
        state.force_chunk_budget(budget_chunks);
        let mut u = base;
        for (step_idx, step_px) in [1.0f64, 8.0, 32.0, -32.0, -8.0, -1.0]
            .into_iter()
            .enumerate()
        {
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            let before_covered = state.horizontal_test_status().expect("横向状态").0;
            let before = read_rgba(
                &device,
                &queue,
                render_ctx.front_texture(),
                viewport.0,
                viewport.1,
            );
            u.scroll_x += (step_px / sx) as f32;
            let out = drain_horizontal(
                &mut state,
                &mut renderer,
                &mut render_ctx,
                &mut budget,
                &device,
                &u,
                viewport,
                13,
                13,
                true,
            );
            assert!(matches!(out.paint, PaintPlan::Horizontal(_)));
            let after_covered = state.horizontal_test_status().expect("横向状态").0;
            let after = read_rgba(
                &device,
                &queue,
                render_ctx.front_texture(),
                viewport.0,
                viewport.1,
            );
            let cols = overlap_physical_columns(
                before_covered,
                after_covered,
                content_len,
                kb_phys,
                texture_w,
            );
            assert!(!cols.is_empty(), "小幅移动应保留重叠覆盖区");
            assert_columns_unchanged(
                &before,
                &after,
                &cols,
                viewport,
                &format!("budget={budget_chunks} step#{step_idx} {step_px}px"),
            );
            let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &u);
            let (sampled, uncovered) = match out.paint {
                PaintPlan::Horizontal(display) => {
                    sample_horizontal_display(&display, &u, viewport, &after)
                }
                _ => unreachable!(),
            };
            assert_eq!(uncovered, 0);
            let mut mismatches = 0usize;
            for py in 0..viewport.1 {
                for px in px0..viewport.0 {
                    let idx = (py * viewport.0 + px) as usize;
                    if sampled[idx] != reference[idx] {
                        mismatches += 1;
                    }
                }
            }
            assert_eq!(
                mismatches, 0,
                "budget={budget_chunks} step#{step_idx} {step_px}px 最终画面应与完整绘制一致"
            );
        }
        let perf = state.perf_snapshot();
        assert!(perf.active_canvas_mask & 4 != 0, "应标记横向单纹理画布活跃");
        assert!(perf.clamp_left_px >= 0.0 && perf.clamp_right_px >= 0.0);
        assert!(perf.gpu_submit_interval_avg_ms >= 0.0);
        assert!(perf.content_age_ms_max >= 0.0);
    }
}

/// 连续逐帧移动（不中途等待收敛）：中间帧不空白、最终重叠物理列不变、停稳后逐像素一致。
#[test]
fn horizontal_continuous_movement_keeps_old_pixels_and_final_matches() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (320u32, 200u32);
    let Some(fx) = rich_fixture(viewport) else {
        return;
    };
    let RichFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
    } = fx;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let sx = f64::from(viewport.0) / f64::from(base.width);
    let kb_phys = physical_keyboard_px(&base, viewport);
    let texture_w = viewport.0;
    let content_len = i64::from(texture_w) - kb_phys;
    let px0 = kb_phys as u32;

    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    let _ = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        17,
        17,
        true,
    );
    state.force_chunk_budget(1);
    let initial = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let mut u = base;
    let steps = [1.0f64, 1.0, 8.0, 1.0, 32.0, 8.0, 1.0, 32.0, 32.0, 8.0];
    let total_shift: f64 = steps.iter().sum();
    let final_target = total_shift.floor() as i64;
    let overlay_cols = overlap_physical_columns(0, final_target, content_len, kb_phys, texture_w);
    for (i, step_px) in steps.into_iter().enumerate() {
        u.scroll_x += (step_px / sx) as f32;
        let out = run_progressive_frame_sig(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &u,
            viewport,
            17,
            17,
            true,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let raw = read_rgba(
            &device,
            &queue,
            render_ctx.front_texture(),
            viewport.0,
            viewport.1,
        );
        assert_columns_unchanged(
            &initial,
            &raw,
            &overlay_cols,
            viewport,
            &format!("移动帧#{i}"),
        );
        match out.paint {
            PaintPlan::Horizontal(display) => {
                let (shown, uncovered) = sample_horizontal_display(&display, &u, viewport, &raw);
                assert_eq!(uncovered, 0, "连续移动第 {i} 帧不得出现覆盖空洞");
                assert!(
                    shown.iter().any(|px| px[3] > 0),
                    "连续移动第 {i} 帧旧画面不得整体闪白"
                );
            }
            other => panic!("连续移动第 {i} 帧不应回退常规清屏路径: {other:?}"),
        }
    }
    // 停止：继续推进直到追平，再与完整绘制逐像素比对。
    let out = drain_horizontal(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &device,
        &u,
        viewport,
        17,
        17,
        true,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let raw = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    assert_columns_unchanged(&initial, &raw, &overlay_cols, viewport, "停稳后");
    let (sampled, uncovered) = match out.paint {
        PaintPlan::Horizontal(display) => sample_horizontal_display(&display, &u, viewport, &raw),
        other => panic!("停稳后应保持横向单纹理输出: {other:?}"),
    };
    assert_eq!(uncovered, 0);
    let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &u);
    let mut mismatches = 0usize;
    for py in 0..viewport.1 {
        for px in px0..viewport.0 {
            let idx = (py * viewport.0 + px) as usize;
            if sampled[idx] != reference[idx] {
                mismatches += 1;
            }
        }
    }
    assert_eq!(mismatches, 0, "连续移动停止后必须与完整绘制逐像素一致");
}

/// 缩放后立即平移：中间帧不得空白，停稳后逐像素一致。
#[test]
fn horizontal_zoom_then_immediate_pan_keeps_display_and_matches() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (320u32, 200u32);
    let Some(fx) = rich_fixture(viewport) else {
        return;
    };
    let RichFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
    } = fx;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let sx = f64::from(viewport.0) / f64::from(base.width);
    let px0 = (f64::from(base.keyboard_width) * sx).ceil() as u32;

    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    let _ = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        19,
        19,
        true,
    );
    assert!(state.horizontal().is_some());
    state.force_chunk_budget(1);
    let mut zoomed = base;
    zoomed.pixels_per_tick = 2.6;
    let first = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &zoomed,
        viewport,
        19,
        19,
        true,
    );
    assert!(matches!(
        first.paint,
        PaintPlan::Horizontal(_) | PaintPlan::Preview(_)
    ));
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let mut panned = zoomed;
    panned.scroll_x += (8.0 / sx) as f32;
    let mut completed = false;
    for i in 0..200 {
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let out = run_progressive_frame_sig(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &panned,
            viewport,
            19,
            19,
            true,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        match &out.paint {
            PaintPlan::Horizontal(display) => {
                let raw = read_rgba(
                    &device,
                    &queue,
                    render_ctx.front_texture(),
                    viewport.0,
                    viewport.1,
                );
                let (shown, uncovered) =
                    sample_horizontal_display(display, &panned, viewport, &raw);
                assert_eq!(uncovered, 0, "过渡第 {i} 帧不得留空洞");
                assert!(shown.iter().any(|px| px[3] > 0), "过渡第 {i} 帧不得空白");
                if state.in_flight.is_none() {
                    let (covered, pending) = state.horizontal_test_status().expect("横向状态");
                    let target = state
                        .horizontal_test_shift_floor(&panned, viewport)
                        .expect("横向目标");
                    if covered == target && !pending {
                        completed = true;
                        break;
                    }
                }
            }
            PaintPlan::Preview(_) => {
                if state.in_flight.is_none() {
                    completed = true;
                    break;
                }
            }
            other => panic!("缩放/平移过渡不应回退整屏清空: {other:?}"),
        }
    }
    assert!(completed, "缩放后立即平移应在有限帧内收敛");
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let raw = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &panned);
    let mut mismatches = 0usize;
    for py in 0..viewport.1 {
        for px in px0..viewport.0 {
            let idx = (py * viewport.0 + px) as usize;
            if raw[idx] != reference[idx] {
                mismatches += 1;
            }
        }
    }
    assert_eq!(mismatches, 0, "缩放后立即平移停稳画面应与完整绘制一致");
}

/// 单个密集音高行超预算缩放：仍以整帧原子重绘完成，不出现扫描带/空白帧。
#[test]
fn dense_single_pitch_row_zoom_does_not_blank_whole_screen() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (320u32, 200u32);
    let Some(fx) = single_texture_fixture(viewport) else {
        return;
    };
    let SingleTextureFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
    } = fx;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    let _ = run_progressive_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(state.horizontal().is_some(), "初始帧应建立横向单纹理状态");
    state.force_chunk_budget(1);

    let mut zoomed = base;
    zoomed.pixels_per_tick = 0.05;
    let out = run_progressive_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &zoomed,
        viewport,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(
        matches!(out.paint, PaintPlan::Preview(_)),
        "缩放应由整帧原子重绘完成，而不是局部清空: {:?}",
        out.paint
    );
    let raw = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &zoomed);
    let sx = f64::from(viewport.0) / f64::from(zoomed.width);
    let px0 = (f64::from(zoomed.keyboard_width) * sx).ceil() as u32;
    let mut mismatches = 0usize;
    for py in 0..viewport.1 {
        for px in px0..viewport.0 {
            let idx = (py * viewport.0 + px) as usize;
            if raw[idx] != reference[idx] {
                mismatches += 1;
            }
        }
    }
    assert_eq!(mismatches, 0, "超预算缩放完成后应与完整绘制逐像素一致");
}

/// 后台推进器无需等待下一次 UI 帧：GPU 完成后在剩余时间窗继续推进待补切片；
/// 接近下一帧呈现窗口时停止，避免挤占呈现。
#[test]
fn worker_pump_advances_pending_pan_without_ui_frame() {
    use crate::paint_budget::SharedFrameBudget;
    use std::time::{Duration, Instant};

    let viewport = (320u32, 200u32);
    let Some(fx) = rich_fixture(viewport) else {
        return;
    };
    let RichFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
    } = fx;
    if !renderer.supports_gpu_timestamps() {
        return;
    }
    let device = wgpu_state.device.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    let _ = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        51,
        51,
        true,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(state.horizontal().is_some());
    state.force_chunk_budget(1);
    let sx = f64::from(viewport.0) / f64::from(base.width);
    let mut panned = base;
    panned.scroll_x += (16.0 / sx) as f32;
    let out = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &panned,
        viewport,
        51,
        51,
        true,
    );
    assert!(matches!(out.paint, PaintPlan::Horizontal(_)));
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(
        state.in_flight.is_some(),
        "首帧只提交部分切片，应留有在途提交"
    );
    let upd_before = state.perf_snapshot().texture_updates;

    // 后台推进器在 GPU 完成后直接续批，不调用 frame()。
    let now = Instant::now();
    state.gpu_ms_per_chunk = 0.01;
    state.last_frame_at = Some(now);
    assert!(
        state.pump_worker(&mut renderer, now + Duration::from_millis(1)),
        "GPU 完成后后台推进器应继续提交待补切片"
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(
        state.perf_snapshot().texture_updates > upd_before,
        "后台续批应实际写入纹理"
    );

    // 剩余时间不足以安全提交时停止，避免挤占下一帧呈现。
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    state.gpu_ms_per_chunk = 0.01;
    let upd_settled = state.perf_snapshot().texture_updates;
    let late = Instant::now();
    state.last_frame_at = Some(late - Duration::from_millis(20));
    assert!(
        !state.pump_worker(&mut renderer, late),
        "已超出本帧时间窗时不应再提交"
    );
    assert_eq!(state.perf_snapshot().texture_updates, upd_settled);
}

/// 后台推进线程真实启动：UI 帧提交部分平移切片后释放锁并通知，线程在 GPU
/// 完成后无需新 UI 帧即可继续写纹理。
#[test]
fn pump_thread_advances_pending_work_between_ui_frames() {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    let viewport = (320u32, 200u32);
    let Some(fx) = rich_fixture(viewport) else {
        return;
    };
    let RichFixture {
        wgpu_state,
        renderer,
        mut render_ctx,
        base,
    } = fx;
    if !renderer.supports_gpu_timestamps() {
        return;
    }
    let device = wgpu_state.device.clone();
    let pr = Arc::new(Mutex::new(PrRender {
        renderer,
        progressive: ProgressiveState::default(),
        ghost_handoff: Default::default(),
    }));
    let pump = PrPumpHandle::spawn(&pr, eframe::egui::Context::default());
    {
        let mut guard = match pr.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let PrRender {
            renderer,
            progressive,
            ghost_handoff: _,
        } = &mut *guard;
        renderer.upload_uniforms(base);
        let _ = progressive.frame(FrameRequest {
            render_ctx: &mut render_ctx,
            renderer,
            uniforms: &base,
            version: ContentVersion::new(61, 61),
            doc_id: 1,
            dirty_ranges: None,
            style_dirty_ranges: None,
            requested_physical: viewport,
            lod_enabled: false,
            selected_has_notes: true,
        });
    }
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let sx = f64::from(viewport.0) / f64::from(base.width);
    let mut panned = base;
    panned.scroll_x += (16.0 / sx) as f32;
    let updates_before;
    {
        let mut guard = match pr.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let PrRender {
            renderer,
            progressive,
            ghost_handoff: _,
        } = &mut *guard;
        assert!(progressive.horizontal().is_some());
        progressive.force_chunk_budget(1);
        progressive.gpu_ms_per_chunk = 0.01;
        renderer.upload_uniforms(panned);
        let out = progressive.frame(FrameRequest {
            render_ctx: &mut render_ctx,
            renderer,
            uniforms: &panned,
            version: ContentVersion::new(61, 61),
            doc_id: 1,
            dirty_ranges: None,
            style_dirty_ranges: None,
            requested_physical: viewport,
            lod_enabled: false,
            selected_has_notes: true,
        });
        assert!(matches!(out.paint, PaintPlan::Horizontal(_)));
        updates_before = progressive.perf_snapshot().texture_updates;
    }
    pump.notify();
    let mut progressed = false;
    for _ in 0..200 {
        std::thread::sleep(Duration::from_millis(2));
        let guard = match pr.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if guard.progressive.perf_snapshot().texture_updates > updates_before {
            progressed = true;
            break;
        }
    }
    assert!(progressed, "后台推进线程应在无新 UI 帧时继续推进待补切片");
    drop(pump);
}

mod cpu_render_thread;
mod dual_path;
mod immediate_ghost;
mod latest_request;
mod low_load;
mod partial_refresh;
mod visual_continuity;
mod zoom_scheduling;

/// 队列里先前的 GPU 工作（例如编辑上传）不得混进本批渐进补全的预算样本：
/// 预算必须采用 GPU Timestamp Query 的纯执行耗时，而不是队列完成延迟。
#[test]
fn queued_gpu_work_before_batch_does_not_contaminate_budget() {
    let Some(fx) = rich_fixture((320u32, 200u32)) else {
        return;
    };
    let RichFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
    } = fx;
    if !renderer.supports_gpu_timestamps() {
        return;
    }
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = crate::paint_budget::SharedFrameBudget::default();
    state.force_chunk_budget(1);
    let _ = run_progressive_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        (320, 200),
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(state.detail().is_some(), "预算 1 应进入分批补全");

    // 在下一批渐进提交之前塞入大量队列工作，模拟编辑/上传尚未完成。
    let size = 64 * 1024 * 1024u64;
    let src = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("probe_src"),
        size,
        usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let dst = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("probe_dst"),
        size,
        usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    for _ in 0..200 {
        enc.copy_buffer_to_buffer(&src, 0, &dst, 0, size);
    }
    queue.submit([enc.finish()]);
    let _ = run_progressive_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        (320, 200),
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    for _ in 0..4 {
        let _ = run_progressive_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &base,
            (320, 200),
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        if state.metrics.gpu_ready > 0 {
            break;
        }
    }
    assert!(
        state.metrics.gpu_ready > 0,
        "应读回本批 GPU 时间戳，实际 {}",
        state.metrics.gpu_ready
    );
    assert!(
        state.gpu_ms_per_chunk > 0.0 && state.gpu_ms_per_chunk < 5.0,
        "预算样本应只反映单 chunk GPU 执行耗时，不得包含队列中大量拷贝，实际 {}ms",
        state.gpu_ms_per_chunk
    );
    let _ = src;
}
