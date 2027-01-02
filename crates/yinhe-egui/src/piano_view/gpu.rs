//! GPU 上传与准备（从 `piano_view.rs` 430-568 行抽取）。
//!
//! 覆盖：`gpu_upload::upload`、cull_ready 分支的 `upload_uniforms`、
//! `render_thread` 分支的 `build_render_job`/`cache_key`、即时 Ghost/擦除/悬停
//! 叠加层构建与 `perf probe`。

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use yinhe_core::YinModel;
use yinhe_types::{HiddenFilter, KEY_COUNT, PianoRollView};

use super::ghost_handoff::{GhostHandoff, GhostHandoffChoice, GhostHandoffFacts};
use super::gpu_upload;
use super::gpu_upload::CpuDisplayedFrame;
use super::progressive::{DirtyKeyRange, FrameRequest, ProgressiveState};
use crate::gpu_view::{
    ContentSignature, CoverageInput, PaintPlan, PresentedContent, SourcePresence,
    classify_coverage, displayed_matches_data, fixed_placement, source_presence,
};

/// GPU 准备阶段的输出：含覆盖层本帧的绘制计划。
pub(crate) struct GpuPrepared {
    #[cfg_attr(not(test), allow(dead_code))]
    pub cull_ready: bool,
    pub theme: yinhe_theme::GpuTheme,
    pub paint: PaintPlan,
    pub repaint: bool,
    /// 最终合成阶段即时叠加的 Ghost/擦除/悬停快照（与底图缓存解耦）。
    pub ghost_overlay: Option<yinhe_wgpu::ImmediateNoteOverlay>,
    /// 本帧底图内容版本（仅 GPU cull 路径生成；供基准/回归校验精确显示）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub version: Option<crate::piano_view::progressive::ContentVersion>,
}

/// 构建 PR ghost 层实例：拖拽/铅笔预览 + 右键擦除预览 + 力度悬停高亮。
///
/// GPU cull 与 CPU/异步渲染两条路径共用，避免 ghost 组装逻辑分叉。
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_pr_ghost_layer(
    out: &mut Vec<yinhe_wgpu::NoteInstance>,
    view: &PianoRollView,
    ghost_notes: &[(u32, u32, u8, u16, u8)],
    ghost_selected: bool,
    erase_preview: &[(u32, u32, u8, u16)],
    velocity_hover: Option<crate::piano_view::automation_panel::VelocityHoverNote>,
) {
    for &(start_tick, end_tick, key, track, velocity) in ghost_notes {
        if !view.layout.is_visible_key(u16::from(key)) {
            continue;
        }
        yinhe_wgpu::build_ghost_note(
            out,
            start_tick,
            end_tick,
            key,
            track,
            velocity,
            ghost_selected,
        );
    }
    // 右键擦除深色预览：始终按选中态叠加。
    for &(start_tick, end_tick, key, track) in erase_preview {
        if !view.layout.is_visible_key(u16::from(key)) {
            continue;
        }
        yinhe_wgpu::build_ghost_note(out, start_tick, end_tick, key, track, 127, true);
    }
    if let Some(h) = velocity_hover
        && view.layout.is_visible_key(u16::from(h.key))
    {
        yinhe_wgpu::build_hover_note(out, h.start_tick, h.end_tick, h.key, h.track);
    }
}

/// 选区高亮可能影响的 key 集合（矩形键域 ∪ 排除表键）。
///
/// 局部样式刷新只需按 key 行重绘：选区矩形/筛选/成员变化只可能改变落在
/// 选区矩形内的音符，以及排除表列出的成员态修正音符；取新旧并集后按整行
/// 重绘可覆盖长音符跨越选框边界的情况，且无需扫描模型音符。
fn selection_highlight_key_mask(
    selected: &yinhe_core::Selection,
    exclude_table: &[[u32; 2]],
) -> [u64; KEY_COUNT / 64] {
    let mut mask = [0u64; KEY_COUNT / 64];
    let mut set = |key: u16| {
        if (key as usize) < KEY_COUNT {
            mask[key as usize / 64] |= 1u64 << (key as usize % 64);
        }
    };
    for &(_, _, kl, kh, _, _) in &selected.rects {
        for key in u16::from(kl)..=u16::from(kh) {
            set(key);
        }
    }
    for &[lo, _] in exclude_table {
        if lo != u32::MAX {
            set((lo & 0x1FF) as u16);
        }
    }
    mask
}

/// 选中轨集合中是否至少有一条可见、可绘制且有音符的音轨。
fn selected_tracks_have_notes(
    midi_arc: Option<&Arc<YinModel>>,
    z_selected: &HashSet<u16>,
    track_visible: &[bool],
) -> bool {
    midi_arc.is_some_and(|model| {
        z_selected.iter().any(|&t| {
            track_visible.get(t as usize).copied().unwrap_or(false)
                && model
                    .tracks
                    .get(t as usize)
                    .is_some_and(|tr| tr.kind == yinhe_core::TrackKind::Midi)
                && model.track_note_count.get(t as usize).copied().unwrap_or(0) > 0
        })
    })
}

/// 一帧 PR 底图样式事实：GPU 用于渐进局部样式刷新，CPU/GPU 都用完整
/// `style_sig` 写入实际发布内容，避免展示/覆盖判定漏掉样式变化。
struct PrStyleFacts {
    selection_sig: u64,
    nonlocal_style_sig: u64,
    style_sig: u64,
}

#[allow(clippy::too_many_arguments)]
fn pr_style_facts(
    uniforms: &yinhe_wgpu::Uniforms,
    selection_rects: &[[u32; 4]],
    track_colors: &[[f32; 4]],
    selected: &yinhe_core::Selection,
    z_selected: &HashSet<u16>,
    exclude_mask: u32,
    exclude_table: &[[u32; 2]],
    exclude_hash: u64,
    note_label_atlas: Option<&Arc<yinhe_wgpu::NoteLabelAtlas>>,
) -> PrStyleFacts {
    let mut sel_style = ContentSignature::new();
    sel_style.u64(selected.state_hash());
    sel_style.u32(exclude_mask);
    sel_style.u64(exclude_table.len() as u64);
    sel_style.u64(exclude_hash);
    for rect in selection_rects {
        for &v in rect {
            sel_style.u32(v);
        }
    }
    let selection_sig = sel_style.finish();

    let mut z_sorted: Vec<u16> = z_selected.iter().copied().collect();
    z_sorted.sort_unstable();
    let mut nonlocal = ContentSignature::new();
    nonlocal.u64(z_sorted.len() as u64);
    for &t in &z_sorted {
        nonlocal.u32(u32::from(t));
    }
    nonlocal.uniforms_style_nonlocal(uniforms);
    nonlocal.u64(
        note_label_atlas
            .map(|a| Arc::as_ptr(a) as usize as u64)
            .unwrap_or(0),
    );
    let nonlocal_style_sig = nonlocal.finish();

    let mut color_style = ContentSignature::new();
    color_style.u64(track_colors.len() as u64);
    for color in track_colors {
        for &c in color {
            color_style.f32(c);
        }
    }
    let color_style_sig = color_style.finish();

    let mut style = ContentSignature::new();
    style.u64(selection_sig);
    style.u64(nonlocal_style_sig);
    style.u64(color_style_sig);
    PrStyleFacts {
        selection_sig,
        nonlocal_style_sig,
        style_sig: style.finish(),
    }
}

/// 处理一次真实裁剪模式切换（稳定帧与首次绑定不清理）：
/// - 目标身份换代，旧 CPU 线程任务/旧渐进结果不得写入或冒充新模式画面；
/// - 释放 GPU cull 专属资源（离开 GPU 时降低显存占用，回到 GPU 时按当前
///   文档与修订全量重建，不依赖 CPU 期间可能已清空的增量日志）；
/// - 清理渐进状态、后缓冲、Ghost 交接与上传同步记录，并同步渲染线程目标。
#[allow(clippy::too_many_arguments)]
pub(crate) fn ensure_pr_render_mode(
    renderer: &mut yinhe_wgpu::InstanceRenderer,
    render_ctx: &mut crate::render_context::RenderContext,
    progressive: &mut ProgressiveState,
    ghost_handoff: &mut GhostHandoff,
    upload_sync: &mut gpu_upload::UploadSyncState,
    render_thread: Option<&yinhe_wgpu::RenderThreadHandle>,
    doc_id: u64,
    use_gpu_cull: bool,
) {
    match upload_sync.render_mode {
        None => {
            upload_sync.render_mode = Some(use_gpu_cull);
        }
        Some(prev) if prev == use_gpu_cull => {}
        Some(_) => {
            upload_sync.reset_for_mode_switch(use_gpu_cull);
            render_ctx.begin_new_target_identity();
            render_ctx.release_back();
            progressive.invalidate_texture();
            ghost_handoff.clear();
            renderer.release_cull_resources();
            if let Some(rt) = render_thread {
                let (aw, ah) = render_ctx.actual_size();
                let generation = render_ctx.target_generation();
                rt.update_target(
                    render_ctx.preview_view().clone(),
                    aw,
                    ah,
                    generation,
                    doc_id,
                );
            }
        }
    }
}

/// 构建 PR 即时叠加层（Ghost/擦除/悬停共用唯一入口）。
#[allow(clippy::too_many_arguments)]
fn prepare_pr_overlay(
    renderer: &mut yinhe_wgpu::InstanceRenderer,
    uniforms: &yinhe_wgpu::Uniforms,
    viewport_px: (u32, u32),
    viewport_origin_px: (u32, u32),
    view: &PianoRollView,
    ghost_notes: &[(u32, u32, u8, u16, u8)],
    ghost_selected: bool,
    erase_preview: &[(u32, u32, u8, u16)],
    velocity_hover: Option<crate::piano_view::automation_panel::VelocityHoverNote>,
) -> Option<yinhe_wgpu::ImmediateNoteOverlay> {
    if ghost_notes.is_empty() && erase_preview.is_empty() && velocity_hover.is_none() {
        return None;
    }
    renderer.prepare_immediate_note_overlay(uniforms, viewport_px, viewport_origin_px, |out| {
        build_pr_ghost_layer(
            out,
            view,
            ghost_notes,
            ghost_selected,
            erase_preview,
            velocity_hover,
        );
    })
}

/// 把隐藏源 key 位图映射为显示纹理物理行范围的透明清除+重画矩形。
/// 只覆盖发生变化且当前可见的 key 行，不触碰其他行/固定键盘区域。
fn legacy_patch_rects(
    u: &yinhe_wgpu::Uniforms,
    actual: (u32, u32),
    key_mask: &[u64; yinhe_types::KEY_COUNT / 64],
) -> Vec<(u32, u32, u32, u32)> {
    if u.row_count == 0
        || !u.key_height.is_finite()
        || u.key_height <= 0.0
        || actual.0 == 0
        || actual.1 == 0
        || u.height <= 0.0
        || !u.height.is_finite()
    {
        return Vec::new();
    }
    let sy = f64::from(actual.1) / f64::from(u.height);
    if !sy.is_finite() || sy <= 0.0 {
        return Vec::new();
    }
    let kh = f64::from(u.key_height);
    let total = f64::from(u.row_count) * kh;
    let mut rows: Vec<(u32, u32)> = Vec::new();
    for key in 0..yinhe_types::KEY_COUNT {
        let word = key_mask[key / 64] & (1u64 << (key % 64));
        if word == 0 || u.pr_key_hidden(key as u8) {
            continue;
        }
        let row = u.key_row(key as u8);
        if row == u32::MAX {
            continue;
        }
        let top = total - f64::from(u.scroll_y) - (f64::from(row) + 1.0) * kh;
        let bottom = top + kh;
        let y0 = (top * sy).floor().clamp(0.0, f64::from(actual.1)) as u32;
        let y1 = (bottom * sy).ceil().clamp(0.0, f64::from(actual.1)) as u32;
        if y1 > y0 {
            rows.push((y0, y1));
        }
    }
    rows.sort_unstable();
    let mut rects = Vec::new();
    let mut current: Option<(u32, u32)> = None;
    for (y0, y1) in rows {
        match current {
            Some((cy0, cy1)) if y0 <= cy1.saturating_add(1) => {
                current = Some((cy0, cy1.max(y1)));
            }
            Some((cy0, cy1)) => {
                rects.push((0, cy0, actual.0, cy1 - cy0));
                current = Some((y0, y1));
            }
            None => current = Some((y0, y1)),
        }
    }
    if let Some((y0, y1)) = current {
        rects.push((0, y0, actual.0, y1 - y0));
    }
    rects
}

/// 上传并准备 GPU 数据（原 `piano_view.rs` 241-376 段）。
///
/// 参数覆盖任务要求的全集：`pianoroll, render_ctx, render_thread, view, midi,
/// midi_arc, selected, track_visible, hidden_notes, track_colors, revision,
/// note_revisions, last_cull_revision..., ghost_notes, w, h,
/// min_border_width, note_outline, velocity_fill_mode, use_gpu_cull, perf_on`。
#[allow(clippy::too_many_arguments)]
pub(crate) fn upload_and_prepare(
    pianoroll: &mut yinhe_wgpu::InstanceRenderer,
    note_cache: &mut yinhe_wgpu::NoteLayerCache,
    render_ctx: &mut crate::render_context::RenderContext,
    progressive: &mut ProgressiveState,
    ghost_handoff: &mut GhostHandoff,
    render_thread: Option<&yinhe_wgpu::RenderThreadHandle>,
    view: &PianoRollView,
    midi: Option<&dyn yinhe_types::NoteSource>,
    midi_arc: Option<&Arc<YinModel>>,
    selected: &yinhe_core::Selection,
    track_visible: &[bool],
    track_selected: &HashSet<u16>,
    z_order_track: Option<u16>,
    hidden_notes: &dyn HiddenFilter,
    track_colors: &[[f32; 4]],
    revision: u64,
    doc_id: u64,
    note_sig: u64,
    tv_hash: u64,
    velocity_data_key: u64,
    note_revisions: &[u64; KEY_COUNT],
    pending_note_deltas: &mut Vec<yinhe_editor_core::history::NoteDelta>,
    upload_sync: &mut gpu_upload::UploadSyncState,
    ghost_notes: Vec<(u32, u32, u8, u16, u8)>,
    ghost_selected: bool,
    // 右键擦除拖拽中的深色预览音符 `(start_tick, end_tick, key, track)`：
    // 以选中态深色叠加在音符原位（ghost 层最顶），提示哪些会被删。
    erase_preview: &[(u32, u32, u8, u16)],
    // AM 力度 marker 悬停命中的 PR 音符（GPU 音符层末尾高亮，不用 egui 外框）。
    velocity_hover: Option<crate::piano_view::automation_panel::VelocityHoverNote>,
    // 选中高亮排除表（成员态「矩形内非成员」键，空 = 禁用）。
    exclude_table: &[[u32; 2]],
    exclude_mask: u32,
    // 调用方缓存的排除表内容指纹（避免每帧逐项哈希）。
    exclude_hash: u64,
    w: u32,
    h: u32,
    pw: u32,
    ph: u32,
    overlay_viewport_origin_px: (u32, u32),
    overlay_viewport_px: (u32, u32),
    min_border_width: f32,
    note_outline: bool,
    velocity_fill_mode: u32,
    note_unfilled_factor: f32,
    use_gpu_cull: bool,
    lod_enabled: bool,
    need_velocity_summary: bool,
    note_label_atlas: Option<Arc<yinhe_wgpu::NoteLabelAtlas>>,
    perf_on: bool,
    wake: &crate::render_context::UiWake,
    t_prepare_end: &mut Option<Instant>,
) -> GpuPrepared {
    // 当前编辑轨必须置顶：track_selected 可能为空（例如只切了主音轨），
    // 渲染排序用集合额外并入主音轨，不改文档里的真实选择集。
    let mut z_selected = track_selected.clone();
    if let Some(t) = z_order_track {
        z_selected.insert(t);
    }

    // 切文档立即阻断旧文档纹理展示，等待新文档首帧提交。
    if render_ctx.sync_document(doc_id) {
        upload_sync.clear_cpu_presentation();
    }
    // CPU/GPU 真实切换只清理一次：必须在读取 cull 状态与上传之前完成，
    // 隔离目标身份并释放 cull/渐进/Ghost/上传同步记录。
    ensure_pr_render_mode(
        pianoroll,
        render_ctx,
        progressive,
        ghost_handoff,
        upload_sync,
        render_thread,
        doc_id,
        use_gpu_cull,
    );
    // LOD 开关同步到主 renderer（决定 GPU cull 路径是否选摘要层）。
    let lod_changed = pianoroll.lod_enabled() != lod_enabled;
    pianoroll.set_lod_enabled(lod_enabled);
    // ── AM 力度条 LOD 摘要：编辑/切轨后后台防抖重建 ──
    // 与 GPU cull 无关（AM 面板无论哪条路径都可能走摘要），放在 cull 分支外。
    // tv_hash 与力度数据键在 PR 同帧入口统一计算，生产端与 AM 消费端共用，
    // 不能在两侧各自拼一套输入。
    let hidden_hash = yinhe_wgpu::hash_hidden(hidden_notes);
    let hidden_empty = hidden_notes.is_empty_hidden();
    let hidden_keys = gpu_upload::hidden_key_mask(hidden_notes);
    let mut data_sig_builder = ContentSignature::new();
    data_sig_builder.u64(doc_id);
    data_sig_builder.u64(note_sig);
    data_sig_builder.u64(tv_hash);
    data_sig_builder.u64(hidden_hash);
    data_sig_builder.bool(lod_enabled);
    let data_sig = data_sig_builder.finish();
    if need_velocity_summary && midi_arc.is_some() {
        let ppu = view.base.pixels_per_tick;
        let (tick_lo, tick_hi) = view.visible_tick_range(w as f32);
        let tick_lo = tick_lo.max(0.0).floor().min(f64::from(u32::MAX)) as u32;
        let tick_hi = tick_hi.max(0.0).ceil().min(f64::from(u32::MAX)) as u32;
        let tick_hi = tick_hi.max(tick_lo.saturating_add(1));
        if let Some(window) = yinhe_wgpu::VelocitySummary::view_window(ppu as f32, tick_lo, tick_hi)
        {
            pianoroll.poll_velocity_summary_with_wake(
                midi_arc,
                track_visible,
                velocity_data_key,
                window,
                wake.automation_wake(),
            );
        }
        // 高倍率原始层期间保留上一份摘要：放大后再缩小时可立即作为兜底，
        // 不必等后台重建，避免缩放阈值处力度层闪空。
    } else if pianoroll.velocity_snapshot().is_some() {
        // AM 收起或只有 CC 曲线时不保留/构建力度摘要。
        pianoroll.clear_velocity_summary();
    }

    // ── Upload all notes to GPU cull buffer ──
    let mut upload_outcome = gpu_upload::UploadOutcome::default();
    if use_gpu_cull {
        #[cfg(feature = "tracy")]
        let _upload_span = tracy_client::span!("PR::Upload");
        upload_outcome = gpu_upload::upload(gpu_upload::GpuUploadState {
            pianoroll,
            midi,
            revision,
            note_revisions,
            lod_enabled,
            track_visible,
            track_selected: &z_selected,
            hidden_notes,
            tv_hash,
            hidden_hash,
            sync: upload_sync,
            cancel: None,
            pending_note_deltas: Some(pending_note_deltas),
        });
    } else {
        // CPU 渲染路径整窗重建，不需要 GPU 增量日志；清掉避免跨帧累积。
        pending_note_deltas.clear();
    }

    // 上传决策原因与回退次数可视化（Tracy 时间线）。
    #[cfg(feature = "tracy")]
    if use_gpu_cull {
        tracy_client::plot!("PR upload action", upload_outcome.action_code() as f64);
        tracy_client::plot!(
            "PR upload hidden changed",
            f64::from(upload_outcome.hidden_changed)
        );
        tracy_client::plot!("PR upload tv changed", f64::from(upload_outcome.tv_changed));
        tracy_client::plot!(
            "PR upload region changed",
            f64::from(upload_outcome.region_changed)
        );
        tracy_client::plot!(
            "PR upload incremental fallback",
            f64::from(upload_outcome.incremental_fallback)
        );
        tracy_client::plot!(
            "PR upload partial eligible",
            f64::from(upload_outcome.partial_eligible)
        );
    }

    // Prepare GPU data (ghost notes are handled separately as a transient overlay)
    let theme = pianoroll.theme().clone();
    let cull_ready = use_gpu_cull && pianoroll.cull_ready();
    // CPU 渲染路径主 renderer 不执行 draw()，LOD 状态无人写入（状态栏恒显示 0）。
    // 用两条路径共用的档位规则回写（LOD 关闭恒 None，不降精度）；
    // 无条件写（含 None）防止切回 GPU 路径前残留旧档位。
    if !cull_ready {
        let block = yinhe_wgpu::lod_summary_block(lod_enabled, view.base.pixels_per_tick as f32);
        pianoroll.set_lod_block(block);
    }
    tracing::debug!(
        "[cull-frame] cull_ready={cull_ready} scroll_x={} scroll_y={} ppu={} kh={} w={w} h={h}",
        view.base.scroll_x,
        view.base.scroll_y,
        view.base.pixels_per_tick,
        view.key_height,
    );
    // 音名标签只在横向 PR 原始层显示：有 LOD 摘要 / 纵向 / 未上传图集时关闭。
    // 桌面 egui 在进入原始层前已上传图集；移动端永不置位。
    let note_labels_enabled = note_label_atlas.is_some()
        && !view.is_vertical()
        && yinhe_wgpu::select_lod_summary_level(lod_enabled, view.base.pixels_per_tick as f32)
            .is_none();

    let paint;
    let mut repaint = false;
    let mut version = None;
    let presented_facts: (bool, bool, SourcePresence);
    let mut job = yinhe_wgpu::build_render_job(
        w,
        h,
        view,
        selected,
        track_colors,
        min_border_width,
        note_outline,
        velocity_fill_mode,
    );
    job.uniforms.note_label_enabled = u32::from(note_labels_enabled);
    job.uniforms.unfilled_factor = note_unfilled_factor.clamp(0.0, 1.0);
    job.uniforms.exclude_mask = exclude_mask;
    let overlay_uniforms = job.uniforms;
    // 底图与最终合成叠加层共用样式资源；排除表用调用方指纹去重上传。
    pianoroll.upload_track_colors(&job.track_colors);
    pianoroll.upload_selection(&job.selection);
    pianoroll.upload_selection_exclude_hashed(exclude_table, exclude_hash);
    let style_facts = pr_style_facts(
        &job.uniforms,
        &job.selection.rects,
        track_colors,
        selected,
        &z_selected,
        exclude_mask,
        exclude_table,
        exclude_hash,
        note_label_atlas.as_ref(),
    );
    let style_sig = style_facts.style_sig;
    // 同帧模型存在性只算一次，供隐藏补画判断与 Ghost 交接共同复用。
    let retained_in_model = ghost_notes.is_empty() && ghost_handoff.retained_still_in_model(midi);

    if cull_ready {
        pianoroll.upload_uniforms(job.uniforms);

        #[cfg(feature = "tracy")]
        let _style_hash_span = tracy_client::span!("PR::StyleHash");
        // 数据层指纹：只包含会改变音符几何/显隐的数据；幽灵预览、选区高亮、
        // 轨道配色等样式变化只进完整样式指纹，不使旧几何立即失效。
        let selection_keys = progressive
            .selection_style_changed(style_facts.selection_sig)
            .then(|| selection_highlight_key_mask(selected, exclude_table));
        let style_dirty = progressive.plan_style_dirty(
            midi_arc,
            style_facts.selection_sig,
            selection_keys,
            track_colors,
            style_facts.nonlocal_style_sig,
        );
        #[cfg(feature = "tracy")]
        drop(_style_hash_span);
        let note_edit_dirty = upload_outcome.partial_eligible && !lod_changed;
        let dirty_ranges: Option<&[DirtyKeyRange]> = if note_edit_dirty {
            Some(upload_outcome.note_edits.as_slice())
        } else {
            None
        };
        let style_dirty_ranges: Option<&[DirtyKeyRange]> = style_dirty.as_deref();
        let selected_has_notes = selected_tracks_have_notes(midi_arc, &z_selected, track_visible);
        version = Some(
            crate::piano_view::progressive::ContentVersion::new(data_sig, style_sig)
                .with_hidden(hidden_hash, hidden_empty),
        );
        let out = progressive.frame(FrameRequest {
            render_ctx,
            renderer: pianoroll,
            uniforms: &job.uniforms,
            version: version.unwrap_or_default(),
            doc_id,
            dirty_ranges,
            style_dirty_ranges,
            requested_physical: (pw, ph),
            lod_enabled,
            selected_has_notes,
        });
        paint = out.paint;
        repaint = out.repaint;
        let current_content = version.unwrap_or_default().presented(doc_id, true);
        let displayed = progressive.presented_texture();
        let display_active = matches!(
            paint,
            PaintPlan::Preview(_) | PaintPlan::Horizontal(_) | PaintPlan::LegacyDraw
        );
        let front_shows = displayed_matches_data(displayed.as_ref(), &current_content);
        let presence = source_presence(displayed.as_ref(), &current_content);
        presented_facts = (display_active, front_shows, presence);
    } else {
        // CPU 路径只构建当前窗口实例，不触发 GPU 全曲驻留上传/扫描。
        // 有渲染线程时交给它异步上传绘制到后缓冲；线程不可用时同一份任务同步上传
        // 交给 present_paint_plan(LegacyDraw) 本帧绘制，不能假装切换了模式。
        job.exclude_table = exclude_table.to_vec();
        let current_content =
            PresentedContent::new(doc_id, data_sig, style_sig, hidden_hash, hidden_empty, true);
        let current_scene = crate::gpu_view::ViewParams::from_uniforms(&job.uniforms);
        let cpu_lod_block =
            yinhe_wgpu::lod_summary_block(lod_enabled, view.base.pixels_per_tick as f32);
        let target_generation = render_ctx.target_generation();
        let frame_info = render_ctx.frame_info((pw, ph));
        let cpu_viewport = frame_info.actual;
        let cpu_capacity = frame_info.capacity;
        let uv_max = frame_info.uv_max;
        let mut notes_instances = Vec::new();
        let mut payload_attached = true;
        let mut recovery_payload_deferred = false;
        let notes_cache_key = if let Some(midi) = midi {
            let source_tag = midi_arc
                .map(|a| std::sync::Arc::as_ptr(a) as usize as u64)
                .unwrap_or(0);
            let changed = note_cache.update(&yinhe_wgpu::NoteCacheParams {
                midi,
                view,
                width: w as f32,
                height: h as f32,
                track_visible,
                track_selected: &z_selected,
                hidden_notes,
                hidden_hash,
                selection: Some(selected),
                note_revisions,
                lod_enabled,
                source_tag,
            });
            if changed {
                notes_instances = note_cache.take_instances();
            }
            let cache_key = note_cache.cache_key();
            let layer_present = render_thread.is_none_or(|rt| rt.note_layer_uploaded(0, cache_key));
            if changed {
                payload_attached = true;
            } else if !layer_present {
                // 上一任务可能被模式/尺寸换代丢弃或上传途中被拒；延迟到确定
                // 确实要发送新任务时再从分键桶恢复载荷，避免同键在途期间每帧
                // 整窗复制后又因任务已在途/已追平被丢弃。
                payload_attached = false;
                recovery_payload_deferred = true;
            } else {
                // 渲染线程已真实持有同键层：本任务可省略完整载荷，由线程侧在
                // 真正执行时核对自身层键，不匹配则丢弃并请求重发。
                payload_attached = false;
            }
            cache_key
        } else {
            1
        };
        let note_layers = vec![yinhe_wgpu::NoteLayerData {
            instances: notes_instances,
            cache_key: notes_cache_key,
            force: false,
            payload_attached,
        }];
        if let Some(rt) = render_thread {
            // 1) 准备当前可写目标；token/代次/文档变化才换代 epoch，避免每帧清空提交事实。
            let mut staging_token = None;
            if let Some((view_handle, token)) = render_ctx.ensure_staging_target() {
                staging_token = Some(token);
                let key = (token, target_generation, doc_id);
                if upload_sync.cpu_staging_target != Some(key) {
                    rt.update_target_with_capacity(
                        view_handle,
                        cpu_viewport,
                        cpu_capacity,
                        target_generation,
                        doc_id,
                        token,
                    );
                    upload_sync.cpu_staging_target = Some(key);
                }
            }
            // 2) 同一临界区内核验最新提交、撤销旧写权并交接下一可写目标；
            //    仅当真实提交事实属于当前请求且带来新画面时才封存交换。
            if let Some(expected_token) = staging_token {
                #[cfg(test)]
                rt.run_test_before_seal_hook();
                let current_display_key = upload_sync.cpu_display.as_ref().and_then(|d| {
                    (d.content.doc_id == doc_id
                        && d.target_generation == target_generation
                        && !render_ctx.has_retired())
                    .then_some(d.content_key)
                });
                let missing = current_display_key.is_none();
                let sealed = rt.seal_and_handover(
                    target_generation,
                    doc_id,
                    expected_token,
                    |meta| {
                        let content_current = meta.generation == target_generation
                            && meta.doc_id == doc_id
                            && meta.data_sig == data_sig
                            && meta.hidden_hash == hidden_hash
                            && meta.hidden_empty == hidden_empty;
                        content_current
                            && (missing || current_display_key != Some(meta.content_key))
                    },
                    || render_ctx.swap_staging_target(expected_token),
                );
                if let Some(meta) = sealed {
                    let scene = crate::gpu_view::ViewParams::from_uniforms(&meta.uniforms);
                    upload_sync.cpu_display = Some(CpuDisplayedFrame {
                        content: PresentedContent::new(
                            meta.doc_id,
                            meta.data_sig,
                            meta.style_sig,
                            meta.hidden_hash,
                            meta.hidden_empty,
                            true,
                        ),
                        scene,
                        viewport: meta.viewport,
                        uv_max: meta.uv_max,
                        target_generation: meta.generation,
                        hidden_keys: meta.hidden_keys,
                        lod_block: meta.lod_block,
                        content_key: meta.content_key,
                        target_token: meta.target_token,
                        target_epoch: meta.target_epoch,
                    });
                    #[cfg(test)]
                    rt.run_test_after_seal_hook();
                }
            }
            // 交换后暂存目标是旧前缓冲，重新绑定写入目标。
            if let Some((view_handle, token)) = render_ctx.ensure_staging_target() {
                let key = (token, target_generation, doc_id);
                if upload_sync.cpu_staging_target != Some(key) {
                    rt.update_target_with_capacity(
                        view_handle,
                        cpu_viewport,
                        cpu_capacity,
                        target_generation,
                        doc_id,
                        token,
                    );
                    upload_sync.cpu_staging_target = Some(key);
                }
            }
            // 3) 先按真实候选/预览事实决定一次目标接管；随后行补画只作用于
            //    该决定后真正显示的纹理。
            {
                let displayed_frame = upload_sync
                    .cpu_display
                    .as_ref()
                    .map(|d| d.presented(target_generation));
                let candidate =
                    displayed_frame.filter(|d| d.current_target && d.content.doc_id == doc_id);
                let preview = displayed_frame.filter(|d| !d.current_target);
                render_ctx.apply_presentation(crate::gpu_view::decide_adoption(
                    &crate::gpu_view::AdoptionFacts {
                        requested_doc_id: doc_id,
                        current_scene,
                        candidate,
                        preview,
                    },
                ));
            }
            // 4) 隐藏源变化当帧同步补画受影响的 key 行到当前显示纹理，保证随后
            //    Ghost 与底图来自同一份隐藏事实，不靠抑制 Ghost 等待整窗追平。
            //    仅当显示纹理就是当前目标且旧场景与当前窗口一致时，note_cache
            //    的分键桶才覆盖该纹理的可见范围；跨窗口/尺寸交接不冒险局部写。
            if let Some(mut displayed) = upload_sync.cpu_display {
                let hidden_changed = displayed.content.hidden_hash != hidden_hash
                    || displayed.content.hidden_empty != hidden_empty;
                // 松手提交时旧底图已在前一帧隐藏源，保留目标 Ghost 补位即可；
                // 不再把新模型目标同时补画进旧底图，避免底图与 Ghost 同位置双画。
                let commit_pending = hidden_empty && retained_in_model;
                let displayed_orientation_ok = displayed.scene.orientation == 0;
                if hidden_changed
                    && displayed.content.doc_id == doc_id
                    && displayed.target_generation == target_generation
                    && displayed_orientation_ok
                    && displayed.lod_block == cpu_lod_block
                    && !commit_pending
                {
                    let mut affected = [0u64; yinhe_types::KEY_COUNT / 64];
                    for (i, slot) in affected.iter_mut().enumerate() {
                        *slot = displayed.hidden_keys[i] | hidden_keys[i];
                    }
                    let all_dirty = note_cache.dirty_keys();
                    let covered_all_dirty = all_dirty.iter().all(|&key| {
                        let idx = key as usize;
                        idx < yinhe_types::KEY_COUNT
                            && (affected[idx / 64] & (1u64 << (idx % 64))) != 0
                    });
                    let mut patch_u = overlay_uniforms;
                    displayed.scene.apply_to_uniforms(&mut patch_u);
                    let source_tag = midi_arc
                        .map(|a| std::sync::Arc::as_ptr(a) as usize as u64)
                        .unwrap_or(0);
                    let patch_instances = midi.and_then(|midi| {
                        let params = yinhe_wgpu::NoteCacheParams {
                            midi,
                            view,
                            width: w as f32,
                            height: h as f32,
                            track_visible,
                            track_selected: &z_selected,
                            hidden_notes,
                            hidden_hash,
                            selection: Some(selected),
                            note_revisions,
                            lod_enabled,
                            source_tag,
                        };
                        let (lo_f, hi_f) = super::progressive::visible_tick_span(&patch_u)?;
                        if !lo_f.is_finite() || !hi_f.is_finite() || hi_f <= lo_f {
                            return None;
                        }
                        let tick_lo = lo_f.max(0.0).floor().min(f64::from(u32::MAX)) as u32;
                        let tick_hi = hi_f
                            .max(0.0)
                            .ceil()
                            .min(f64::from(u32::MAX))
                            .max(f64::from(tick_lo.saturating_add(1)))
                            as u32;
                        note_cache.patch_instances_for_scene(&params, &affected, tick_lo, tick_hi)
                    });
                    let mut patched = false;
                    if let Some(patch_instances) = patch_instances {
                        let display_capacity = render_ctx.display_size();
                        let rects = legacy_patch_rects(&patch_u, displayed.viewport, &affected);
                        if rects.is_empty() {
                            // 受影响键不在当前显示纹理的可见行内。
                            patched = true;
                        } else {
                            let display_view = render_ctx.display_view().clone();
                            pianoroll.ensure_layers(1);
                            pianoroll.upload_owned_notes(0, 0, patch_instances);
                            pianoroll.set_target_capacity(display_capacity.0, display_capacity.1);
                            patched = pianoroll.render_legacy_note_rects(
                                &display_view,
                                displayed.viewport,
                                &patch_u,
                                0,
                                &rects,
                            );
                        }
                    }
                    if patched {
                        if covered_all_dirty {
                            displayed.content = current_content;
                        } else {
                            displayed.content.hidden_hash = hidden_hash;
                            displayed.content.hidden_empty = hidden_empty;
                        }
                        displayed.hidden_keys = hidden_keys;
                        upload_sync.cpu_display = Some(displayed);
                    }
                }
            }
            // 5) 用实际发布事实 + 真实覆盖/差额判定决定呈现与是否仍需任务；
            //    去重只用于判断“同一任务已在途/已处理”，不再代替覆盖结论。
            let mut render_job = yinhe_wgpu::RenderJob {
                width: job.width,
                height: job.height,
                uniforms: overlay_uniforms,
                track_colors: job.track_colors,
                selection: job.selection,
                exclude_table: job.exclude_table,
                note_layers,
                note_label_atlas: if note_labels_enabled {
                    note_label_atlas
                } else {
                    None
                },
                target_generation,
                doc_id,
                data_sig,
                style_sig,
                hidden_hash,
                hidden_empty,
                hidden_keys,
                viewport: cpu_viewport,
                uv_max,
                lod_block: cpu_lod_block,
                target_epoch: 0,
            };
            let content_key = render_job.fingerprint();
            let displayed = upload_sync
                .cpu_display
                .as_ref()
                .map(|d| d.presented(target_generation));
            let placement = displayed
                .as_ref()
                .and_then(|d| fixed_placement(d, &current_scene));
            let coverage = classify_coverage(&CoverageInput {
                has_frame: displayed.is_some(),
                complete: displayed.as_ref().is_some_and(|d| d.content.complete),
                doc_matches: displayed
                    .as_ref()
                    .is_some_and(|d| d.content.doc_id == doc_id),
                target_matches: displayed.as_ref().is_some_and(|d| d.current_target),
                data_matches: displayed
                    .as_ref()
                    .is_some_and(|d| d.content.data == data_sig),
                style_matches: displayed
                    .as_ref()
                    .is_some_and(|d| d.content.style == style_sig),
                hidden_matches: displayed.as_ref().is_some_and(|d| {
                    d.content.hidden_hash == hidden_hash && d.content.hidden_empty == hidden_empty
                }),
                layer_matches: true,
                scene_matches: displayed
                    .as_ref()
                    .is_some_and(|d| d.scene.bits_eq(&current_scene)),
                valid_overlap: placement.as_ref().is_some_and(|p| p.has_valid_overlap()),
                fully_covered: placement.as_ref().is_some_and(|p| p.covers_valid_area()),
            });
            let display_legal =
                coverage.displayable() && placement.is_some() && render_ctx.has_displayable_frame();
            paint = if display_legal {
                placement
                    .map(PaintPlan::Preview)
                    .unwrap_or(PaintPlan::Blank)
            } else {
                PaintPlan::Blank
            };
            if coverage.needs_work() && !rt.is_job_tracked(target_generation, content_key) {
                if recovery_payload_deferred && let Some(layer) = render_job.note_layers.first_mut()
                {
                    layer.instances = note_cache.cached_instances(&z_selected);
                    layer.payload_attached = true;
                }
                rt.send_job(render_job);
            }
            let front_shows = displayed_matches_data(displayed.as_ref(), &current_content);
            let presence = source_presence(displayed.as_ref(), &current_content);
            presented_facts = (display_legal, front_shows, presence);
        } else {
            // 同步兜底沿用主 renderer 的 legacy 绘制：上传本帧 uniforms/实例层，
            // 呈现仍走公共 PaintPlan（LegacyDraw 在本帧同步绘制并完成 Ready）。
            pianoroll.upload_uniforms(overlay_uniforms);
            pianoroll.ensure_layers(note_layers.len());
            for (index, layer) in note_layers.into_iter().enumerate() {
                let key = if layer.force { 0 } else { layer.cache_key };
                pianoroll.upload_owned_notes(index, key, layer.instances);
            }
            if let Some(atlas) = note_label_atlas.as_ref() {
                pianoroll.upload_note_label_atlas(atlas);
            }
            paint = PaintPlan::LegacyDraw;
            presented_facts = (true, true, SourcePresence::Current);
        }
    }

    // 松手交接：当前帧没有音符 Ghost 时，若上一帧预览内容已被模型接受、
    // 源音符在底图隐藏且底图尚未追平当前数据版本，则沿用最后一份 Ghost；
    // 底图一旦完整呈现当前数据版本立即撤掉，取消/拒绝/切页立即失效。
    let _ = cull_ready;
    let (display_active, front_shows_data, source_presence_state) = presented_facts;
    let ghost_facts = GhostHandoffFacts {
        doc_id,
        display_active,
        hidden_empty,
        source_presence: source_presence_state,
        front_shows_data,
        retained_in_model,
    };
    if !hidden_empty {
        ghost_handoff.remember_hidden_sources(hidden_notes);
    }
    let non_ghost_overlay = !erase_preview.is_empty() || velocity_hover.is_some();
    let choice = ghost_handoff.update(ghost_facts, ghost_notes, ghost_selected, midi);
    let empty_ghosts: [(u32, u32, u8, u16, u8); 0] = [];
    let (overlay_notes, overlay_selected, clear_retained_on_empty) = match choice {
        GhostHandoffChoice::Current => match ghost_handoff.retained() {
            Some((notes, selected)) => (notes, selected, false),
            None => (&empty_ghosts[..], ghost_selected, false),
        },
        GhostHandoffChoice::CoveredByBase => (&empty_ghosts[..], ghost_selected, false),
        GhostHandoffChoice::Retained => match ghost_handoff.retained() {
            Some((notes, selected)) => (notes, selected, true),
            None => (&empty_ghosts[..], ghost_selected, true),
        },
        GhostHandoffChoice::SourcePreview => match ghost_handoff.source_preview(midi) {
            Some(sources) => (sources, false, false),
            None => (&empty_ghosts[..], false, false),
        },
        GhostHandoffChoice::None => (&empty_ghosts[..], ghost_selected, false),
    };
    let ghost_overlay = if !overlay_notes.is_empty() || non_ghost_overlay {
        prepare_pr_overlay(
            pianoroll,
            &overlay_uniforms,
            overlay_viewport_px,
            overlay_viewport_origin_px,
            view,
            overlay_notes,
            overlay_selected,
            erase_preview,
            velocity_hover,
        )
    } else {
        None
    };
    if clear_retained_on_empty && ghost_overlay.is_none() {
        ghost_handoff.clear();
    }

    // GPU 渐进路径的显示事实在分支内已经写入 version；CPU 分支无需额外填充。
    let _ = &version;

    // ── Perf probe (only when YIN_PERF=1) ──
    *t_prepare_end = if perf_on { Some(Instant::now()) } else { None };

    GpuPrepared {
        cull_ready,
        theme,
        paint,
        repaint,
        ghost_overlay,
        version,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_core::TrackData;

    fn model_with_counts(counts: &[u32]) -> Arc<YinModel> {
        let tracks = counts
            .iter()
            .enumerate()
            .map(|(i, _)| Arc::new(TrackData::new(i as u8, i as u8)))
            .collect();
        Arc::new(YinModel {
            tracks,
            track_note_count: counts.to_vec(),
            ..Default::default()
        })
    }

    #[test]
    fn empty_selected_track_skips_selected_phase() {
        // Master 轨存在但无音符：选中它不应触发第二轮 SelectedOnly 裁剪。
        let model = model_with_counts(&[0, 120]);
        let mut selected = HashSet::new();
        selected.insert(0);
        assert!(!selected_tracks_have_notes(
            Some(&model),
            &selected,
            &[true, true]
        ));
        selected.insert(1);
        assert!(selected_tracks_have_notes(
            Some(&model),
            &selected,
            &[true, true]
        ));
        // 隐藏轨也不触发选中置顶阶段。
        assert!(!selected_tracks_have_notes(
            Some(&model),
            &[1].into_iter().collect(),
            &[true, false]
        ));
        assert!(!selected_tracks_have_notes(None, &selected, &[true, true]));
    }

    #[test]
    fn ghost_layer_builds_drag_erase_and_hover_in_one_overlay() {
        let view = yinhe_types::PianoRollView::default();
        let mut out = Vec::new();
        let velocity_hover = crate::piano_view::automation_panel::VelocityHoverNote {
            id: 9,
            track: 1,
            key: 64,
            start_tick: 300,
            end_tick: 400,
            velocity: 90,
        };
        build_pr_ghost_layer(
            &mut out,
            &view,
            &[(100, 200, 60, 0, 88)],
            true,
            &[(300, 400, 64, 1)],
            Some(velocity_hover),
        );
        assert_eq!(out.len(), 3);
        assert!(
            out[0].is_ghost() && out[0].is_selected(),
            "选择拖动 ghost 保留选中态"
        );
        assert_eq!((out[0].start_tick(), out[0].end_tick()), (100, 200));
        assert_eq!(out[0].velocity(), 88, "保留源音符力度");
        assert!(
            out[1].is_ghost() && out[1].is_selected() && out[1].velocity() == 127,
            "擦除预览按选中深色叠加"
        );
        assert!(
            !out[2].is_ghost() && out[2].is_selected(),
            "力度悬停复用几何但不参与 ghost 动画/隐藏标签"
        );
        assert_eq!((out[2].start_tick(), out[2].end_tick()), (300, 400));
    }

    #[test]
    fn selection_key_mask_unions_rects_and_exclude_entries() {
        let mut sel = yinhe_core::Selection::default();
        sel.add_rect(0, 100, 60, 62);
        let table = [[(64u32) | (3 << 9), 50], [u32::MAX, u32::MAX]];
        let mask = selection_highlight_key_mask(&sel, &table);
        let keys: Vec<usize> = (0..KEY_COUNT)
            .filter(|&k| mask[k / 64] & (1u64 << (k % 64)) != 0)
            .collect();
        assert_eq!(keys, vec![60, 61, 62, 64]);
    }
}
