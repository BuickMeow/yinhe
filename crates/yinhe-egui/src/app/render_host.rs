//! 各视图共享的 GPU 渲染资源。
//!
//! 从 `App` 归拢而来：PR / AR / 浮动 AR / 自动化面板的渲染器与上下文，
//! 以及 PR 的可见窗口缓存和 cull 跟踪键。这些字段只被绘制路径读写，
//! 与文档、音频、对话框状态无关；归组后 `App` 不再逐个暴露 wgpu 句柄。
//!
//! 注意：AR 与通道 AR 共享主渲染器（同帧只允许一个 AR 系视图渲染）；
//! 浮动 AR 必须独立，否则与主窗口互相覆盖纹理。

use yinhe_wgpu::{InstanceRenderer, NoteLayerCache, RenderThreadHandle};

use crate::piano_view::gpu_upload::{CullRebuild, HiddenKeyMask};
use crate::render_context::RenderContext;

pub(crate) struct RenderHost {
    // ── PR ──
    pub pr_ctx: RenderContext,
    pub pr_renderer: InstanceRenderer,
    /// PR 可见窗口 + key 分桶缓存（与 Flutter 共用 NoteLayerCache）。
    pub pr_cache: NoteLayerCache,
    pub render_thread: Option<RenderThreadHandle>,
    /// revision ^ hidden_hash。
    pub last_cull_revision: u64,
    /// 上次 revision（增量检测）。
    pub last_cull_revision_only: u64,
    /// 上次 hidden_hash（增量检测）。
    pub last_hidden_hash: u64,
    /// 上次 track_visible hash（track_mask 变化检测）。
    pub last_tv_hash: u64,
    /// 上次上传时 hidden_notes 的 key 位图（hidden 增量重建的受影响 key 判定）。
    pub last_hidden_keys: HiddenKeyMask,
    /// Track 显隐后台重建状态机（见 gpu_upload::CullRebuild）。
    pub cull_rebuild: Option<CullRebuild>,

    // ── AR ──
    pub arr_ctx: RenderContext,
    pub arr_renderer: InstanceRenderer,
    pub float_arr_ctx: RenderContext,
    pub float_arr_renderer: InstanceRenderer,

    // ── Automation panel（每文档、每面板）──
    pub controller: Vec<Vec<(InstanceRenderer, RenderContext)>>,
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
        self.cull_rebuild = None;
        self.last_cull_revision = 0;
        self.last_cull_revision_only = 0;
        self.last_hidden_hash = 0;
        self.last_tv_hash = 0;
        self.last_hidden_keys = [0; yinhe_types::KEY_COUNT / 64];
    }
}
