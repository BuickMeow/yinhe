//! CPU/GPU 双裁剪路径共享的呈现、失效与空结果语义回归。

use super::super::*;
use crate::gpu_view::PaintPlan;
use crate::piano_view::ghost_handoff::GhostHandoff;
use crate::piano_view::gpu::{GpuPrepared, upload_and_prepare};
use crate::piano_view::gpu_upload::UploadSyncState;
use crate::render_context::{RenderContext, UiWake};
use crate::test_support::{headless_render_state, read_rgba};
use std::collections::HashSet;
use std::sync::Arc;
use yinhe_test_helpers::MockMidi;
use yinhe_types::{HiddenNotes, KEY_COUNT, PianoRollView, TimelineViewBase};

const VIEW_W: u32 = 320;
const VIEW_H: u32 = 200;

fn test_view(viewport: (u32, u32), ppu: f64) -> PianoRollView {
    PianoRollView {
        key_height: 10.0,
        viewport_h: viewport.1 as f32,
        base: TimelineViewBase {
            pixels_per_tick: ppu,
            scroll_x: 0.0,
            scroll_y: 620.0,
            left_panel_width: 60.0,
            dirty: true,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        },
        ..Default::default()
    }
}

fn note_red_count(pixels: &[[u8; 4]]) -> usize {
    pixels
        .iter()
        .filter(|p| p[0] > 70 && p[0] > p[1].saturating_add(20) && p[0] > p[2].saturating_add(20))
        .count()
}

struct DualPathState {
    wgpu_state: Arc<eframe::egui_wgpu::RenderState>,
    renderer: yinhe_wgpu::InstanceRenderer,
    render_ctx: RenderContext,
    progressive: ProgressiveState,
    note_cache: yinhe_wgpu::NoteLayerCache,
    upload_sync: UploadSyncState,
    ghost_handoff: GhostHandoff,
    view: PianoRollView,
    track_visible: Vec<bool>,
    track_selected: HashSet<u16>,
    track_colors: Vec<[f32; 4]>,
    hidden: HiddenNotes,
    revs: [u64; KEY_COUNT],
    revision: u64,
    viewport: (u32, u32),
}

impl DualPathState {
    fn new(viewport: (u32, u32), ppu: f64) -> Option<Self> {
        let wgpu_state = headless_render_state()?;
        let renderer = yinhe_wgpu::InstanceRenderer::new(
            wgpu_state.device.clone(),
            wgpu_state.queue.clone(),
            wgpu_state.target_format,
        );
        if !renderer.supports_progressive_batches() {
            eprintln!("GUARD_SKIP: headless GPU 不支持 progressive batches");
            return None;
        }
        let render_ctx =
            RenderContext::from_render_state(Arc::clone(&wgpu_state), viewport.0, viewport.1);
        Some(Self {
            wgpu_state,
            renderer,
            render_ctx,
            progressive: ProgressiveState::default(),
            note_cache: yinhe_wgpu::NoteLayerCache::new(1),
            upload_sync: UploadSyncState::default(),
            ghost_handoff: GhostHandoff::default(),
            view: test_view(viewport, ppu),
            track_visible: vec![true, true],
            track_selected: HashSet::new(),
            track_colors: vec![[0.85, 0.25, 0.2, 1.0], [0.25, 0.75, 0.35, 1.0]],
            hidden: HiddenNotes::default(),
            revs: [0; KEY_COUNT],
            revision: 1,
            viewport,
        })
    }

    fn prepare(
        &mut self,
        midi: Option<&dyn yinhe_types::NoteSource>,
        render_thread: Option<&yinhe_wgpu::RenderThreadHandle>,
        use_gpu_cull: bool,
        lod_enabled: bool,
    ) -> GpuPrepared {
        let mut pending = Vec::new();
        let mut t_prepare_end = None;
        let note_sig = yinhe_core::note_geometry_signature(&self.revs, None);
        let tv_hash = yinhe_wgpu::hash_bools(&self.track_visible);
        let doc_id = 1u64;
        upload_and_prepare(
            &mut self.renderer,
            &mut self.note_cache,
            &mut self.render_ctx,
            &mut self.progressive,
            &mut self.ghost_handoff,
            render_thread,
            &self.view,
            midi,
            None,
            &yinhe_core::Selection::default(),
            &self.track_visible,
            &self.track_selected,
            None,
            &self.hidden,
            &self.track_colors,
            self.revision,
            doc_id,
            note_sig,
            tv_hash,
            0,
            &self.revs,
            &mut pending,
            &mut self.upload_sync,
            Vec::new(),
            false,
            &[],
            None,
            &[],
            0,
            0,
            self.viewport.0,
            self.viewport.1,
            self.viewport.0,
            self.viewport.1,
            (0, 0),
            self.viewport,
            0.0,
            false,
            0,
            0.75,
            use_gpu_cull,
            lod_enabled,
            false,
            None,
            false,
            &UiWake::default(),
            &mut t_prepare_end,
        )
    }

    /// 经公共 `present_paint_plan` 呈现并通过 egui 画布核查同步路径。
    fn present_and_read(&mut self, paint: &PaintPlan) -> Vec<[u8; 4]> {
        let (w, h) = self.viewport;
        let ctx = egui::Context::default();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w as f32, h as f32));
        let mut presented = false;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            crate::gpu_view::present_paint_plan(
                paint,
                &mut self.renderer,
                &mut self.render_ctx,
                (w, h),
                "dual_path_test",
                ui.painter(),
                rect,
            );
            presented = true;
        });
        output.textures_delta.clear();
        assert!(presented);
        let _ = self
            .wgpu_state
            .device
            .poll(wgpu::PollType::wait_indefinitely());
        read_rgba(
            &self.wgpu_state.device,
            &self.wgpu_state.queue,
            self.render_ctx.front_texture(),
            w,
            h,
        )
    }

    fn read_front_polled(&self) -> Vec<[u8; 4]> {
        let (w, h) = self.viewport;
        let _ = self
            .wgpu_state
            .device
            .poll(wgpu::PollType::wait_indefinitely());
        read_rgba(
            &self.wgpu_state.device,
            &self.wgpu_state.queue,
            self.render_ctx.front_texture(),
            w,
            h,
        )
    }
}

fn red_note_midi() -> MockMidi {
    yinhe_test_helpers::make_midi(vec![(60, 10, 40, 0, 100)])
}

/// 渲染线程不可用时 CPU 路径必须同步绘制（LegacyDraw），无数据/空结果及时
/// 清空旧底图；LOD 关闭时状态栏档位必须为 None。
#[test]
fn cpu_without_render_thread_draws_sync_and_clears_legal_empty() {
    let Some(mut state) = DualPathState::new((VIEW_W, VIEW_H), 2.0) else {
        return;
    };
    let midi = red_note_midi();
    let prepared = state.prepare(Some(&midi), None, false, false);
    assert_eq!(prepared.paint, PaintPlan::LegacyDraw);
    let pixels = state.present_and_read(&prepared.paint);
    assert!(
        note_red_count(&pixels) > 0,
        "渲染线程不可用时应同步画出窗口音符"
    );
    assert!(state.render_ctx.has_displayable_frame());

    // 真实空模型（删除最后一个音符，修订号变化）：必须清空旧底图。
    let empty_model = yinhe_test_helpers::make_midi(Vec::new());
    state.revision += 1;
    state.revs[60] += 1;
    let removed = state.prepare(Some(&empty_model), None, false, false);
    assert_eq!(removed.paint, PaintPlan::LegacyDraw);
    let pixels = state.present_and_read(&removed.paint);
    assert_eq!(note_red_count(&pixels), 0, "删除最后音符必须清空底图");

    // 恢复音符（修订号再次变化）后重新出现；随后无数据（midi None）也清空。
    state.revision += 1;
    state.revs[60] += 1;
    let restored = state.prepare(Some(&midi), None, false, false);
    let pixels = state.present_and_read(&restored.paint);
    assert!(note_red_count(&pixels) > 0, "恢复音符应重新绘制");
    let empty = state.prepare(None, None, false, false);
    assert_eq!(empty.paint, PaintPlan::LegacyDraw);
    let pixels = state.present_and_read(&empty.paint);
    assert_eq!(note_red_count(&pixels), 0, "无数据必须及时清空旧底图");
    assert!(state.render_ctx.has_displayable_frame());

    // LOD 状态栏与选择规则：开启时报告对应档位，关闭后恒为 None。
    state.view.base.pixels_per_tick = 0.1;
    let _ = state.prepare(Some(&midi), None, false, true);
    assert_eq!(state.renderer.lod_block(), Some(16));
    let _ = state.prepare(Some(&midi), None, false, false);
    assert_eq!(
        state.renderer.lod_block(),
        None,
        "关闭 LOD 后不得继续降精度或保留旧档位"
    );
}

/// GPU 未就绪/无数据时走 CPU 兜底但不改变使用 GPU 的选择；数据到达后
/// GPU 上传就绪接管；删除最后音符后 GPU 路径同样清空。
#[test]
fn gpu_not_ready_falls_back_without_switching_mode_then_clears_empty() {
    let Some(mut state) = DualPathState::new((VIEW_W, VIEW_H), 2.0) else {
        return;
    };
    // 无数据导致 cull 未就绪：CPU 兜底清空，cull_ready 仍为 false（选择未被改写）。
    let pending = state.prepare(None, None, true, false);
    assert!(!pending.cull_ready, "无数据时 GPU cull 尚不就绪");
    assert_eq!(pending.paint, PaintPlan::LegacyDraw);
    let pixels = state.present_and_read(&pending.paint);
    assert_eq!(note_red_count(&pixels), 0);

    // 数据到达：同一 use_gpu_cull=true 下一帧完成 GPU 上传并接管绘制。
    let midi = red_note_midi();
    let gpu = state.prepare(Some(&midi), None, true, false);
    assert!(gpu.cull_ready, "数据到达后 GPU cull 应完成上传并就绪");
    assert_ne!(
        gpu.paint,
        PaintPlan::LegacyDraw,
        "GPU 就绪后应走渐进绘制计划"
    );
    let pixels = state.read_front_polled();
    assert!(note_red_count(&pixels) > 0, "GPU 路径应画出音符");

    // 删除最后音符：空工程没有可驻留 key 时 cull 回到未就绪是资源事实，
    // 不是切回 CPU 模式；两条路径都必须及时清空旧底图。
    let empty_model = yinhe_test_helpers::make_midi(Vec::new());
    state.revision += 1;
    state.revs[60] += 1;
    let cleared = state.prepare(Some(&empty_model), None, true, false);
    let pixels = if cleared.paint == PaintPlan::LegacyDraw {
        state.present_and_read(&cleared.paint)
    } else {
        state.read_front_polled()
    };
    assert_eq!(note_red_count(&pixels), 0, "GPU 路径空结果必须清空旧音符");

    // 再次有音符时仍按 use_gpu_cull=true 上传并接管，证明未静默切换模式。
    state.revision += 1;
    state.revs[60] += 1;
    let restored = state.prepare(Some(&midi), None, true, false);
    assert!(restored.cull_ready, "恢复音符后 GPU 资源应重新就绪");
    assert_ne!(restored.paint, PaintPlan::LegacyDraw);
    let pixels = state.read_front_polled();
    assert!(note_red_count(&pixels) > 0, "恢复音符应重新由 GPU 路径绘制");
}
