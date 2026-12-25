//! 各视图共享的 GPU 渲染资源。
//!
//! 从 `App` 归拢而来：PR / AR / 浮动 AR / 自动化面板的渲染器与上下文，
//! 以及 PR 的可见窗口缓存和 cull 跟踪键。这些字段只被绘制路径读写，
//! 与文档、音频、对话框状态无关；归组后 `App` 不再逐个暴露 wgpu 句柄。
//!
//! 注意：AR 与通道 AR 共享主渲染器（同帧只允许一个 AR 系视图渲染）；
//! 浮动 AR 必须独立，否则与主窗口互相覆盖纹理。

use yinhe_wgpu::{InstanceRenderer, NoteLayerCache, RenderThreadHandle};

use crate::arrange::ArrIncremental;
use crate::piano_view::gpu_upload::UploadSyncState;
use crate::piano_view::progressive::ProgressiveState;
use crate::render_context::RenderContext;

pub(crate) struct RenderHost {
    // ── PR ──
    pub pr_ctx: RenderContext,
    pub pr_renderer: InstanceRenderer,
    /// PR 可见窗口 + key 分桶缓存（与 Flutter 共用 NoteLayerCache）。
    pub pr_cache: NoteLayerCache,
    pub render_thread: Option<RenderThreadHandle>,
    /// 上传同步状态：已写入 mask 与已完成版本分开记录。
    pub upload_sync: UploadSyncState,
    /// GPU Cull 渐进式渲染调度（双缓冲纹理 + 分批补全 + 帧预算）。
    pub pr_progressive: ProgressiveState,

    // ── AR ──
    pub arr_ctx: RenderContext,
    pub arr_renderer: InstanceRenderer,
    pub float_arr_ctx: RenderContext,
    pub float_arr_renderer: InstanceRenderer,
    /// PR / AR / AM 共享帧预算协调器。
    pub paint_budget: crate::paint_budget::SharedFrameBudget,
    /// AR / 浮动 AR 环形增量状态（各自独立纹理与视图）。
    pub arr_incremental: ArrIncremental,
    pub float_arr_incremental: ArrIncremental,

    // ── Automation panel（每文档、每面板）──
    pub controller: Vec<
        Vec<(
            InstanceRenderer,
            RenderContext,
            crate::ring_canvas::CanvasIncremental,
        )>,
    >,
}

impl RenderHost {
    /// 清空 cull buffer 并重置跟踪键，让下一次渲染走 full-upload。
    ///
    /// 文档切换 / 关闭 / 替换时调用，防止前一个文档的音符残留到下一个文档首帧；
    /// 同时丢弃进行中的后台重建（后台线程 send 失败会自行退出）。
    pub fn invalidate_cull_state(&mut self) {
        self.pr_renderer.clear_cull();
        self.arr_renderer.clear_cull();
        self.float_arr_renderer.clear_cull();
        self.pr_cache = NoteLayerCache::new(2);
        self.upload_sync = UploadSyncState::default();
        self.pr_progressive.reset();
        self.arr_incremental.invalidate_texture();
        self.float_arr_incremental.invalidate_texture();
    }
}
