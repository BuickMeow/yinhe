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
    selected: yinhe_core::Selection,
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
            selected: yinhe_core::Selection::default(),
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
            &self.selected,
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

/// 一次真实 GPU→CPU 切换释放 cull 专属资源（Raw/摘要/工作区/绑定）与上传
/// 同步记录，但保留力度摘要/自动化曲线；稳定帧不重复清理；重复互切无持续增长。
#[test]
fn pr_mode_switch_releases_gpu_resources_once_and_preserves_non_cull_state() {
    use yinhe_wgpu::{
        AutomationCurveInput, AutomationCurvePlan, VelocitySnapshot, VelocitySummary,
        VelocityViewWindow,
    };

    let Some(mut state) = DualPathState::new((VIEW_W, VIEW_H), 2.0) else {
        return;
    };
    let midi = red_note_midi();
    let gpu = state.prepare(Some(&midi), None, true, false);
    assert!(gpu.cull_ready, "GPU 首帧应完成全量上传");
    assert_eq!(state.upload_sync.render_mode, Some(true));
    let _ = state
        .wgpu_state
        .device
        .poll(wgpu::PollType::wait_indefinitely());
    let _ = state.prepare(Some(&midi), None, true, false);
    let _ = state
        .wgpu_state
        .device
        .poll(wgpu::PollType::wait_indefinitely());

    // 放入非 cull 状态（力度摘要/自动化曲线）与局部工作区分配。
    let window: VelocityViewWindow = VelocitySummary::view_window(0.1, 0, 100).expect("力度摘要档");
    let snapshot = VelocitySnapshot::new(
        42,
        window,
        VelocitySummary::build(&midi, &state.track_visible),
    );
    state
        .renderer
        .set_velocity_summary_shared(Some(Arc::new(snapshot)));
    let plan = AutomationCurvePlan::new(7, 0, 100, 2.0);
    let curve_gen = {
        let update = state.renderer.update_automation_curves(
            plan,
            |window| AutomationCurveInput {
                window,
                anchor_scale: 1.0,
                dark_mode: false,
                lanes: Vec::new(),
            },
            None,
        );
        assert!(update.sync_built, "自动化曲线应同步建立快照");
        state.renderer.automation_curve_generation()
    };
    assert!(curve_gen > 0);
    let workspace_before = state.renderer.cull_workspace_stats();
    assert!(
        workspace_before.resident_bytes > 0,
        "GPU 帧应分配局部工作区，实际 {workspace_before:?}"
    );
    let gen0 = state.render_ctx.target_generation();

    // GPU → CPU：清理一次（直接走模式切换助手，避免测试桩 midi_arc=None
    // 触发力度摘要管理器的既有 AM 收起清理）。
    crate::piano_view::gpu::ensure_pr_render_mode(
        &mut state.renderer,
        &mut state.render_ctx,
        &mut state.progressive,
        &mut state.ghost_handoff,
        &mut state.upload_sync,
        None,
        1,
        false,
    );
    assert_eq!(state.upload_sync.render_mode, Some(false));
    assert_eq!(state.render_ctx.target_generation(), gen0 + 1);
    assert!(!state.renderer.cull_ready(), "离开 GPU 应释放 Raw 资源");
    assert!(!state.renderer.summary_ready(), "离开 GPU 应释放摘要资源");
    let workspace_after = state.renderer.cull_workspace_stats();
    assert_eq!(workspace_after.allocations, 0, "工作区逻辑分配应释放");
    assert_eq!(workspace_after.resident_bytes, 0, "工作区常驻应清零");
    assert_eq!(workspace_after.in_flight_slots, 0);
    assert!(
        !state.render_ctx.back_buffer_stats().0,
        "离开 GPU 应释放渐进后缓冲"
    );
    assert_eq!(state.upload_sync.done_key, 0);
    assert_eq!(state.upload_sync.done_revision, 0);
    assert_eq!(state.upload_sync.done_hidden_keys, [0; KEY_COUNT / 64]);
    assert!(
        state.renderer.velocity_snapshot().is_some(),
        "释放 cull 不得清掉力度摘要"
    );
    assert_eq!(
        state.renderer.automation_curve_generation(),
        curve_gen,
        "释放 cull 不得重置自动化曲线"
    );

    // 稳定 CPU 帧不得重复清理同步记录或目标代次。
    state.upload_sync.done_key = 0xDEAD;
    state.upload_sync.done_revision = 77;
    let gen1 = state.render_ctx.target_generation();
    let cpu = state.prepare(Some(&midi), None, false, false);
    assert_eq!(cpu.paint, PaintPlan::LegacyDraw);
    let _ = state.prepare(Some(&midi), None, false, false);
    assert_eq!(state.upload_sync.done_key, 0xDEAD);
    assert_eq!(state.upload_sync.done_revision, 77);
    assert_eq!(state.render_ctx.target_generation(), gen1);

    // 重复往返：每次 GPU 重新就绪、每次 CPU 清理到零常驻，不累积。
    for round in 0..4 {
        let gpu = state.prepare(Some(&midi), None, true, false);
        assert!(gpu.cull_ready, "第 {round} 轮 GPU 资源应重新就绪");
        assert_eq!(state.upload_sync.render_mode, Some(true));
        let _ = state
            .wgpu_state
            .device
            .poll(wgpu::PollType::wait_indefinitely());
        let _ = state.prepare(Some(&midi), None, true, false);
        let _ = state
            .wgpu_state
            .device
            .poll(wgpu::PollType::wait_indefinitely());
        assert!(
            state.renderer.cull_workspace_stats().resident_bytes > 0,
            "第 {round} 轮 GPU 应重新分配工作区"
        );
        let _ = state.prepare(Some(&midi), None, false, false);
        let stats = state.renderer.cull_workspace_stats();
        assert_eq!(stats.resident_bytes, 0, "第 {round} 轮 CPU 应释放工作区");
        assert_eq!(stats.allocations, 0);
        assert!(!state.renderer.cull_ready());
        assert_eq!(state.renderer.automation_curve_generation(), curve_gen);
    }
}

/// CPU 期间真实编辑/隐藏/轨道显隐/选区变化（且增量日志被清空）后回 GPU：
/// 必须从当前文档与修订完整重建，画面反映最新状态而非旧 cull 缓存。
#[test]
fn cpu_to_gpu_resumes_from_current_edited_document() {
    let Some(mut state) = DualPathState::new((VIEW_W, VIEW_H), 2.0) else {
        return;
    };
    let midi_old = red_note_midi();
    let gpu = state.prepare(Some(&midi_old), None, true, false);
    assert!(gpu.cull_ready);
    let mut pixels = state.read_front_polled();
    assert!(note_red_count(&pixels) > 0, "初始 GPU 帧应有音符");

    // 切到 CPU，期间编辑音符位置、隐藏/恢复、切轨并清空增量日志。
    let _ = state.prepare(Some(&midi_old), None, false, false);
    assert_eq!(state.upload_sync.render_mode, Some(false));
    let midi_new = yinhe_test_helpers::make_midi(vec![(60, 120, 160, 0, 100)]);
    state.revision += 1;
    state.revs[60] += 1;
    let _ = state.prepare(Some(&midi_new), None, false, false);
    // 模拟 CPU 分支已清空且未产出 GPU 增量日志：回 GPU 不得复用旧 key 缓存。
    state.upload_sync.done_revision = 999;
    state.upload_sync.done_key = 0x1111;

    // 隐藏音符 + 换选区 + 轨道显隐写入后回 GPU，画面须与当前状态一致。
    let mut hidden = HiddenNotes::default();
    let note = midi_new.notes[60].first().copied().expect("moved note");
    hidden.insert_entry(yinhe_types::HiddenNoteEntry::from_note(
        note.id,
        60,
        note.start_tick,
        note.end_tick,
        note.track,
        note.velocity,
    ));
    state.hidden = hidden;
    state.selected.add_rect(100, 200, 48, 72);
    let gpu_hidden = state.prepare(Some(&midi_new), None, true, false);
    assert!(gpu_hidden.cull_ready, "隐藏后回 GPU 仍应完成当前版本上传");
    let _ = state
        .wgpu_state
        .device
        .poll(wgpu::PollType::wait_indefinitely());
    let _ = state.prepare(Some(&midi_new), None, true, false);
    let _ = state
        .wgpu_state
        .device
        .poll(wgpu::PollType::wait_indefinitely());
    pixels = state.read_front_polled();
    assert_eq!(
        note_red_count(&pixels),
        0,
        "回 GPU 后必须反映 CPU 期间的隐藏编辑，不得画旧缓存"
    );

    // 恢复隐藏并切到 CPU 再切回 GPU：恢复位置正确（旧位置不得残留，新位置出现）。
    let _ = state.prepare(Some(&midi_new), None, false, false);
    state.hidden = HiddenNotes::default();
    state.revision += 1;
    state.revs[60] += 1;
    let _ = state.prepare(Some(&midi_new), None, false, false);
    let restored = state.prepare(Some(&midi_new), None, true, false);
    assert!(restored.cull_ready);
    let _ = state
        .wgpu_state
        .device
        .poll(wgpu::PollType::wait_indefinitely());
    let _ = state.prepare(Some(&midi_new), None, true, false);
    let _ = state
        .wgpu_state
        .device
        .poll(wgpu::PollType::wait_indefinitely());
    pixels = state.read_front_polled();
    assert!(note_red_count(&pixels) > 0, "恢复隐藏后音符应重新出现");

    // 轨道显隐变化（切轨）：隐藏轨后回 GPU 不再显示，恢复后显示。
    let _ = state.prepare(Some(&midi_new), None, false, false);
    state.track_visible[0] = false;
    let hidden_track = state.prepare(Some(&midi_new), None, true, false);
    pixels = if hidden_track.paint == PaintPlan::LegacyDraw {
        state.present_and_read(&hidden_track.paint)
    } else {
        let _ = state
            .wgpu_state
            .device
            .poll(wgpu::PollType::wait_indefinitely());
        let _ = state.prepare(Some(&midi_new), None, true, false);
        let _ = state
            .wgpu_state
            .device
            .poll(wgpu::PollType::wait_indefinitely());
        state.read_front_polled()
    };
    assert_eq!(
        note_red_count(&pixels),
        0,
        "隐藏轨道后回 GPU 不得显示该轨音符"
    );
    let _ = state.prepare(Some(&midi_new), None, false, false);
    state.track_visible[0] = true;
    let shown_track = state.prepare(Some(&midi_new), None, true, false);
    assert!(shown_track.cull_ready);
    let _ = state
        .wgpu_state
        .device
        .poll(wgpu::PollType::wait_indefinitely());
    let _ = state.prepare(Some(&midi_new), None, true, false);
    let _ = state
        .wgpu_state
        .device
        .poll(wgpu::PollType::wait_indefinitely());
    pixels = state.read_front_polled();
    assert!(note_red_count(&pixels) > 0, "恢复轨道后回 GPU 应显示音符");

    // 撤销分支（模型回到旧位置但修订继续前进）后空工程：及时清空。
    let _ = state.prepare(Some(&midi_new), None, false, false);
    state.revision += 1;
    state.revs[60] += 1;
    let _ = state.prepare(Some(&midi_old), None, false, false);
    let undone = state.prepare(Some(&midi_old), None, true, false);
    assert!(undone.cull_ready);
    let _ = state
        .wgpu_state
        .device
        .poll(wgpu::PollType::wait_indefinitely());
    let _ = state.prepare(Some(&midi_old), None, true, false);
    let _ = state
        .wgpu_state
        .device
        .poll(wgpu::PollType::wait_indefinitely());
    pixels = state.read_front_polled();
    assert!(note_red_count(&pixels) > 0, "撤销后旧位置音符应显示");

    let _ = state.prepare(Some(&midi_old), None, false, false);
    let empty = yinhe_test_helpers::make_midi(Vec::new());
    state.revision += 1;
    state.revs[60] += 1;
    let cleared = state.prepare(Some(&empty), None, true, false);
    let pixels = if cleared.paint == PaintPlan::LegacyDraw {
        state.present_and_read(&cleared.paint)
    } else {
        state.read_front_polled()
    };
    assert_eq!(
        note_red_count(&pixels),
        0,
        "CPU 期间清空工程后回 GPU 必须清空"
    );
}

/// 渐进绘制在途时切到 CPU：离开 GPU 丢弃未完成渐进/在途槽位与工作区，
/// 旧批次结果不得覆盖 CPU 当前画面或残留到后续帧。
#[test]
fn gpu_to_cpu_during_inflight_progressive_discards_stale_work() {
    let Some(mut state) = DualPathState::new((VIEW_W, VIEW_H), 2.0) else {
        return;
    };
    // 构造足够多可见音符并强制 1 chunk 预算，使首帧进入渐进分批/在途。
    let notes: Vec<(u8, u32, u32, u16, u8)> = (0..240u32)
        .map(|i| {
            let key = 48 + (i % 24) as u8;
            let start = 4 + (i / 24) * 8;
            (key, start, start + 6, 0, 80 + (i % 40) as u8)
        })
        .collect();
    let midi = yinhe_test_helpers::make_midi(notes);
    state.progressive.force_chunk_budget(1);
    let gpu = state.prepare(Some(&midi), None, true, false);
    assert!(gpu.cull_ready, "GPU 首帧应就绪");
    assert!(
        state.progressive.has_in_flight() || state.progressive.has_task_for_test(),
        "强制小预算应产生在途渐进任务"
    );
    let gen_before = state.render_ctx.target_generation();

    // 未等这批 GPU 工作完成就切回 CPU。
    let cpu = state.prepare(Some(&midi), None, false, false);
    assert_eq!(cpu.paint, PaintPlan::LegacyDraw);
    assert_eq!(state.render_ctx.target_generation(), gen_before + 1);
    assert_eq!(state.upload_sync.render_mode, Some(false));
    assert!(
        !state.progressive.has_in_flight(),
        "离开 GPU 必须丢弃渐进在途引用"
    );
    assert!(!state.renderer.cull_ready());
    assert_eq!(state.renderer.cull_workspace_stats().resident_bytes, 0);
    // CPU 当前帧同步绘制；随后等待旧 GPU 队列自然结束，画面不得被旧结果改写。
    let pixels = state.present_and_read(&cpu.paint);
    assert!(note_red_count(&pixels) > 0, "CPU 当前文档应正常呈现");
    let _ = state
        .wgpu_state
        .device
        .poll(wgpu::PollType::wait_indefinitely());
    let after = state.present_and_read(&cpu.paint);
    assert!(
        note_red_count(&after) > 0,
        "旧 GPU 结果不得清空/覆盖当前画面"
    );
    assert_eq!(
        state.renderer.cull_workspace_stats().resident_bytes,
        0,
        "在途结束后工作区仍应为零常驻"
    );
}
