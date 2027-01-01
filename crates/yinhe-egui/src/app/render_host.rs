//! 各视图共享的 GPU 渲染资源。
//!
//! 从 `App` 归拢而来：PR / AR / 浮动 AR / 自动化面板的渲染器与上下文，
//! 以及 PR 的可见窗口缓存和 cull 跟踪键。这些字段只被绘制路径读写，
//! 与文档、音频、对话框状态无关；归组后 `App` 不再逐个暴露 wgpu 句柄。
//!
//! 注意：AR 与通道 AR 共享主渲染器（同帧只允许一个 AR 系视图渲染）；
//! 浮动 AR 必须独立，否则与主窗口互相覆盖纹理。

use std::sync::Arc;

use yinhe_wgpu::{InstanceRenderer, NoteLayerCache, RenderThreadHandle};

use crate::arrange::ArrScheduler;

use crate::piano_view::gpu_upload::UploadSyncState;
use crate::piano_view::progressive::{PrPumpHandle, PrRender};
use crate::render_context::RenderContext;

pub(crate) struct RenderHost {
    // ── PR ──
    pub pr_ctx: RenderContext,
    /// PR 渲染器 + 渐进调度状态（UI 帧与后台推进器共用锁）。
    pub pr_render: Arc<std::sync::Mutex<PrRender>>,
    /// 后台音符渲染推进器句柄。
    pub pr_pump: PrPumpHandle,
    /// PR 可见窗口 + key 分桶缓存（与 Flutter 共用 NoteLayerCache）。
    pub pr_cache: NoteLayerCache,
    pub render_thread: Option<RenderThreadHandle>,
    /// 上传同步状态：已写入 mask 与已完成版本分开记录。
    pub upload_sync: UploadSyncState,

    // ── AR ──
    pub arr_ctx: RenderContext,
    pub arr_renderer: InstanceRenderer,
    pub float_arr_ctx: RenderContext,
    pub float_arr_renderer: InstanceRenderer,
    /// 普通 AR / 浮动 AR 共用的单纹理重投影调度状态。
    pub arr_scheduler: ArrScheduler,
    pub float_arr_scheduler: ArrScheduler,
    /// PR / AR / AM 共享帧预算协调器。
    pub paint_budget: crate::paint_budget::SharedFrameBudget,

    // ── Automation panel（每文档、每面板）──
    pub controller: Vec<Vec<(InstanceRenderer, RenderContext)>>,
}

impl RenderHost {
    /// 清空 cull buffer 并重置跟踪键，让下一次渲染走 full-upload。
    ///
    /// 文档切换 / 关闭 / 替换时调用，防止前一个文档的音符残留到下一个文档首帧；
    /// 同时丢弃进行中的后台重建（后台线程 send 失败会自行退出）。
    pub fn invalidate_cull_state(&mut self) {
        {
            let mut pr = match self.pr_render.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            pr.renderer.clear_cull();
            pr.progressive.reset();
            pr.ghost_handoff.clear();
        }
        self.arr_renderer.clear_cull();
        self.float_arr_renderer.clear_cull();
        self.pr_cache = NoteLayerCache::new(2);
        self.upload_sync = UploadSyncState::default();
        self.arr_scheduler.reset();
        self.float_arr_scheduler.reset();
    }

    /// 同步 PR 裁剪模式选择：只在真实切换的那一帧做一次清理，稳定帧直接返回。
    /// 初始绑定与文档切换后的首次绑定只记录模式（文档切换已由
    /// `invalidate_cull_state` 清理）。
    pub fn sync_pr_render_mode(&mut self, use_gpu_cull: bool) {
        match self.upload_sync.render_mode {
            Some(prev) if prev == use_gpu_cull => return,
            None => {
                self.upload_sync.render_mode = Some(use_gpu_cull);
                return;
            }
            Some(_) => {}
        }
        let pr_render = Arc::clone(&self.pr_render);
        let mut pr = match pr_render.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let PrRender {
            renderer,
            progressive,
            ghost_handoff,
        } = &mut *pr;
        let doc_id = self.pr_ctx.document_id().unwrap_or(0);
        crate::piano_view::gpu::ensure_pr_render_mode(
            renderer,
            &mut self.pr_ctx,
            progressive,
            ghost_handoff,
            &mut self.upload_sync,
            self.render_thread.as_ref(),
            doc_id,
            use_gpu_cull,
        );
    }

    /// 状态栏读取当前 PR LOD 档位。
    pub fn pr_lod_block(&self) -> Option<u32> {
        let pr = match self.pr_render.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        pr.renderer.lod_block()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::piano_view::ghost_handoff::GhostHandoff;
    use crate::piano_view::gpu_upload::{GpuUploadState, UploadSyncState};
    use crate::piano_view::progressive::ProgressiveState;
    use crate::test_support::headless_render_state;
    use std::collections::HashSet;
    use yinhe_types::{HiddenNotes, KEY_COUNT};
    use yinhe_wgpu::{AutomationCurveInput, AutomationCurvePlan};
    use yinhe_wgpu::{CullWorkspaceStats, InstanceRenderer, NoteLayerCache};

    fn test_host() -> Option<RenderHost> {
        let state = headless_render_state()?;
        let ctx = || RenderContext::from_render_state(Arc::clone(&state), 320, 200);
        let renderer = || {
            InstanceRenderer::new(
                state.device.clone(),
                state.queue.clone(),
                state.target_format,
            )
        };
        let pr_render = Arc::new(std::sync::Mutex::new(PrRender {
            renderer: renderer(),
            progressive: ProgressiveState::default(),
            ghost_handoff: GhostHandoff::default(),
        }));
        let pr_pump = PrPumpHandle::spawn(&pr_render, eframe::egui::Context::default());
        Some(RenderHost {
            pr_ctx: ctx(),
            pr_render,
            pr_pump,
            pr_cache: NoteLayerCache::new(2),
            render_thread: None,
            upload_sync: UploadSyncState::default(),
            arr_ctx: ctx(),
            arr_renderer: renderer(),
            float_arr_ctx: ctx(),
            float_arr_renderer: renderer(),
            arr_scheduler: Default::default(),
            float_arr_scheduler: Default::default(),
            paint_budget: Default::default(),
            controller: Vec::new(),
        })
    }

    /// 真实模式切换由 RenderHost 触发一次：释放 GPU cull 资源与上传记录、
    /// 换代目标身份；稳定帧不重复清理；文档与历史状态不被触碰。
    #[test]
    fn sync_pr_render_mode_cleans_once_and_keeps_document_state() {
        let Some(mut host) = test_host() else {
            return;
        };
        // 文档状态独立于渲染宿主，切换不得改变内容、修订、历史或脏标记。
        let mut doc = yinhe_editor_core::Document::empty();
        let before = doc.capture_snapshot();
        let action = doc
            .add_note(
                1,
                yinhe_core::NoteEvent {
                    id: 0,
                    key: 60,
                    start_tick: 10,
                    end_tick: 40,
                    velocity: 100,
                },
            )
            .expect("add note");
        doc.push_undo(action, "add", before);
        let revision_before = doc.data.revision;
        let past_before = doc.undo_past_len();
        let dirty_before = doc.is_dirty();
        let notes_before = doc.data.model.note_count;

        // 初始绑定：只记录模式，不清理不换代。
        let gen_initial = host.pr_ctx.target_generation();
        host.sync_pr_render_mode(true);
        assert_eq!(host.upload_sync.render_mode, Some(true));
        assert_eq!(host.pr_ctx.target_generation(), gen_initial);

        // 让 GPU 侧有真实 cull 原始层/摘要与工作区。
        let midi = yinhe_test_helpers::make_midi(vec![(60, 10, 40, 0, 100)]);
        let revisions = [0u64; KEY_COUNT];
        let visible = [true, true];
        let selected = HashSet::new();
        let hidden = HiddenNotes::default();
        let tv_hash = yinhe_wgpu::hash_bools(&visible);
        let hidden_hash = yinhe_wgpu::hash_hidden(&hidden);
        {
            let pr_render = Arc::clone(&host.pr_render);
            let mut pr = pr_render.lock().unwrap();
            let outcome = crate::piano_view::gpu_upload::upload(GpuUploadState {
                pianoroll: &mut pr.renderer,
                midi: Some(&midi),
                revision: 1,
                note_revisions: &revisions,
                lod_enabled: true,
                track_visible: &visible,
                track_selected: &selected,
                hidden_notes: &hidden,
                tv_hash,
                hidden_hash,
                sync: &mut host.upload_sync,
                cancel: None,
                pending_note_deltas: None,
            });
            assert_ne!(outcome.action_code(), 0);
            assert!(pr.renderer.cull_ready(), "GPU cull 原始层已就绪");
            assert!(pr.renderer.summary_ready(), "GPU cull 摘要层已就绪");
            // 放入自动化曲线，验证 cull 释放不误清非 cull 状态。
            let plan = AutomationCurvePlan::new(11, 0, 100, 2.0);
            let update = pr.renderer.update_automation_curves(
                plan,
                |window| AutomationCurveInput {
                    window,
                    anchor_scale: 1.0,
                    dark_mode: false,
                    lanes: Vec::new(),
                },
                None,
            );
            assert!(update.sync_built);
        }
        let curve_gen = {
            let pr = host.pr_render.lock().unwrap();
            pr.renderer.automation_curve_generation()
        };
        host.upload_sync.render_mode = Some(true);

        // GPU → CPU：一次清理。
        host.sync_pr_render_mode(false);
        assert_eq!(host.upload_sync.render_mode, Some(false));
        assert_eq!(host.pr_ctx.target_generation(), gen_initial + 1);
        assert_eq!(host.upload_sync.done_key, 0);
        assert_eq!(host.upload_sync.done_revision, 0);
        {
            let pr = host.pr_render.lock().unwrap();
            assert!(!pr.renderer.cull_ready(), "Raw 已释放");
            assert!(!pr.renderer.summary_ready(), "摘要已释放");
            let stats: CullWorkspaceStats = pr.renderer.cull_workspace_stats();
            assert_eq!(stats.allocations, 0);
            assert_eq!(stats.resident_bytes, 0);
            assert_eq!(stats.in_flight_slots, 0);
            assert_eq!(pr.renderer.lod_block(), None);
            assert_eq!(
                pr.renderer.automation_curve_generation(),
                curve_gen,
                "不得调用 full clear_cull 误清自动化曲线"
            );
        }

        // 稳定 CPU 帧：不重复清理、不换代。
        host.upload_sync.done_key = 0xDEAD;
        host.sync_pr_render_mode(false);
        host.sync_pr_render_mode(false);
        assert_eq!(host.upload_sync.done_key, 0xDEAD);
        assert_eq!(host.pr_ctx.target_generation(), gen_initial + 1);

        // CPU → GPU：换代、清上传记录，不碰文档。
        host.sync_pr_render_mode(true);
        assert_eq!(host.upload_sync.render_mode, Some(true));
        assert_eq!(host.upload_sync.done_key, 0);
        assert_eq!(host.pr_ctx.target_generation(), gen_initial + 2);

        assert_eq!(doc.data.model.note_count, notes_before);
        assert_eq!(doc.data.revision, revision_before);
        assert_eq!(doc.undo_past_len(), past_before);
        assert_eq!(doc.is_dirty(), dirty_before);
    }
}
