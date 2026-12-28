//! GPU 上传与准备（从 `piano_view.rs` 430-568 行抽取）。
//!
//! 覆盖：`gpu_upload::upload`、cull_ready 分支的 `upload_uniforms`/`ghost`、
//! `render_thread` 分支的 `build_render_job`/`cache_key`、`perf probe`。

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use yinhe_core::YinModel;
use yinhe_types::{HiddenFilter, KEY_COUNT, PianoRollView};

use super::gpu_upload;
use super::progressive::{
    ContentSignature, DirtyKeyRange, FrameRequest, PaintPlan, ProgressiveState,
};

/// GPU 准备阶段的输出：含覆盖层本帧的绘制计划。
pub(crate) struct GpuPrepared {
    pub cull_ready: bool,
    pub theme: yinhe_theme::GpuTheme,
    pub paint: PaintPlan,
    pub repaint: bool,
}

/// 构建 PR ghost 层实例：拖拽/铅笔预览 + 右键擦除预览 + 力度悬停高亮。
///
/// GPU cull 与 CPU/异步渲染两条路径共用，避免 ghost 组装逻辑分叉。
#[allow(clippy::too_many_arguments)]
fn build_pr_ghost_layer(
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
    note_revisions: &[u64; KEY_COUNT],
    pending_note_deltas: &mut Vec<yinhe_editor_core::history::NoteDelta>,
    upload_sync: &mut gpu_upload::UploadSyncState,
    ghost_notes: &[(u32, u32, u8, u16, u8)],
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
    min_border_width: f32,
    note_outline: bool,
    velocity_fill_mode: u32,
    note_unfilled_factor: f32,
    use_gpu_cull: bool,
    lod_enabled: bool,
    need_velocity_summary: bool,
    note_label_atlas: Option<Arc<yinhe_wgpu::NoteLabelAtlas>>,
    perf_on: bool,
    t_prepare_end: &mut Option<Instant>,
) -> GpuPrepared {
    // 当前编辑轨必须置顶：track_selected 可能为空（例如只切了主音轨），
    // 渲染排序用集合额外并入主音轨，不改文档里的真实选择集。
    let mut z_selected = track_selected.clone();
    if let Some(t) = z_order_track {
        z_selected.insert(t);
    }

    // LOD 开关同步到主 renderer（决定 GPU cull 路径是否选摘要层）。
    let lod_changed = pianoroll.lod_enabled() != lod_enabled;
    pianoroll.set_lod_enabled(lod_enabled);
    // ── AM 力度条 LOD 摘要：编辑/切轨后后台防抖重建 ──
    // 与 GPU cull 无关（AM 面板无论哪条路径都可能走摘要），放在 cull 分支外。
    // track_visible hash 每帧只算一次，AM 摘要与下方 GPU 上传共用。
    let tv_hash = yinhe_wgpu::hash_bools(track_visible);
    let hidden_hash = yinhe_wgpu::hash_hidden(hidden_notes);
    // 音符几何内容指纹：不随轨道名/颜色/混音等非音符编辑变化，供 PR/AM/AR
    // 数据层缓存失效判断。
    let note_sig = yinhe_core::note_geometry_signature(
        note_revisions,
        midi.and_then(|src| src.region_revisions()),
    );
    if need_velocity_summary && midi_arc.is_some() {
        let ppu = view.base.pixels_per_tick;
        let (tick_lo, tick_hi) = view.visible_tick_range(w as f32);
        let tick_lo = tick_lo.max(0.0).floor().min(f64::from(u32::MAX)) as u32;
        let tick_hi = tick_hi.max(0.0).ceil().min(f64::from(u32::MAX)) as u32;
        let tick_hi = tick_hi.max(tick_lo.saturating_add(1));
        if let Some(window) = yinhe_wgpu::VelocitySummary::view_window(ppu as f32, tick_lo, tick_hi)
        {
            let data_key = note_sig ^ tv_hash.rotate_left(32);
            pianoroll.poll_velocity_summary(midi_arc, track_visible, data_key, window);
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
    // 这里用与 GPU 路径同一档位公式回写；无条件写（含 None）防止切回 GPU 路径前残留旧档位。
    if !cull_ready {
        let block = if lod_enabled {
            yinhe_wgpu::select_summary_level(view.base.pixels_per_tick as f32)
                .map(|level| yinhe_wgpu::SUMMARY_BLOCK_TICKS[level])
        } else {
            None
        };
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
        && !(lod_enabled
            && yinhe_wgpu::select_summary_level(view.base.pixels_per_tick as f32).is_some());

    let mut paint = PaintPlan::LegacyDraw;
    let mut repaint = false;
    if cull_ready {
        // GPU cull path: upload ghost layer (GPU cull handles notes)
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
        pianoroll.upload_uniforms(job.uniforms);
        pianoroll.upload_track_colors(&job.track_colors);
        pianoroll.upload_selection(&job.selection);
        // cull 路径（桌面默认）必须显式上传排除表：此前只在异步路径的
        // render_thread 里上传，导致桌面高亮一直按空表（矩形近似）判定。
        // 直接用调用方共享的表与指纹：不每帧复制 Vec，也不逐项比较整表。
        pianoroll.upload_selection_exclude_hashed(exclude_table, exclude_hash);
        pianoroll.ensure_layers(1);
        pianoroll.upload_note_layer(0, 0, |out| {
            build_pr_ghost_layer(
                out,
                view,
                ghost_notes,
                ghost_selected,
                erase_preview,
                velocity_hover,
            );
        });

        // 数据层指纹：只包含会改变音符几何/显隐的数据；幽灵预览、选区高亮、
        // 轨道配色等样式变化只进完整指纹，不使旧几何立即失效。文档全局
        // revision 还随轨道名/混音等变化，不应让音符几何失效；音符与区域
        // 内容变化已经由 note_revisions/region_revisions 完整覆盖。
        let mut data = ContentSignature::new();
        data.u64(doc_id);
        data.u64(note_sig);
        data.u64(tv_hash);
        data.u64(hidden_hash);
        data.bool(lod_enabled);
        let data_sig = data.finish();

        // 样式指纹：除音符几何/显隐数据外，一切会改变纹理像素的输入。
        // 与数据指纹分离后，局部音符编辑可以确认「样式未变」，只重绘受影响
        // 矩形而不必整帧重画选区/配色/幽灵层。
        let mut style = ContentSignature::new();
        style.u64(selected.state_hash());
        let mut z_sorted: Vec<u16> = z_selected.iter().copied().collect();
        z_sorted.sort_unstable();
        style.u64(z_sorted.len() as u64);
        for &t in &z_sorted {
            style.u32(u32::from(t));
        }
        style.u64(track_colors.len() as u64);
        for color in track_colors {
            for &c in color {
                style.f32(c);
            }
        }
        style.u32(exclude_mask);
        style.u64(exclude_table.len() as u64);
        style.u64(exclude_hash);
        for rect in &job.selection.rects {
            for &v in rect {
                style.u32(v);
            }
        }
        style.uniforms_content(&job.uniforms);
        style.u64(
            note_label_atlas
                .as_ref()
                .map(|a| Arc::as_ptr(a) as usize as u64)
                .unwrap_or(0),
        );
        style.u64(ghost_notes.len() as u64);
        for &(s, e, k, t, v) in ghost_notes {
            style.u32(s);
            style.u32(e);
            style.u32(u32::from(k));
            style.u32(u32::from(t));
            style.u32(u32::from(v));
        }
        style.bool(ghost_selected);
        style.u64(erase_preview.len() as u64);
        for &(s, e, k, t) in erase_preview {
            style.u32(s);
            style.u32(e);
            style.u32(u32::from(k));
            style.u32(u32::from(t));
        }
        if let Some(h) = velocity_hover {
            style.bool(true);
            style.u32(h.id);
            style.u32(u32::from(h.track));
            style.u32(u32::from(h.key));
            style.u32(h.start_tick);
            style.u32(h.end_tick);
            style.u32(u32::from(h.velocity));
        } else {
            style.bool(false);
        }
        let style_sig = style.finish();
        // 选区样式子指纹：只含影响高亮判定的输入（矩形/键限制/属性筛选/
        // 成员位图/排除表），与轨道配色一起判断能否做 key 行局部刷新。
        let mut sel_style = ContentSignature::new();
        sel_style.u64(selected.state_hash());
        sel_style.u32(exclude_mask);
        sel_style.u64(exclude_table.len() as u64);
        sel_style.u64(exclude_hash);
        for rect in &job.selection.rects {
            for &v in rect {
                sel_style.u32(v);
            }
        }
        let selection_sig = sel_style.finish();
        let selection_keys = selection_highlight_key_mask(selected, exclude_table);
        // 非局部样式子指纹：除选区高亮与轨道配色以外的全部样式输入
        // （主题/描边/轨道置顶/幽灵预览/力度悬停等），变化时回退整帧渐进。
        let mut nonlocal = ContentSignature::new();
        nonlocal.u64(z_sorted.len() as u64);
        for &t in &z_sorted {
            nonlocal.u32(u32::from(t));
        }
        nonlocal.uniforms_style_nonlocal(&job.uniforms);
        nonlocal.u64(
            note_label_atlas
                .as_ref()
                .map(|a| Arc::as_ptr(a) as usize as u64)
                .unwrap_or(0),
        );
        nonlocal.u64(ghost_notes.len() as u64);
        for &(s, e, k, t, v) in ghost_notes {
            nonlocal.u32(s);
            nonlocal.u32(e);
            nonlocal.u32(u32::from(k));
            nonlocal.u32(u32::from(t));
            nonlocal.u32(u32::from(v));
        }
        nonlocal.bool(ghost_selected);
        nonlocal.u64(erase_preview.len() as u64);
        for &(s, e, k, t) in erase_preview {
            nonlocal.u32(s);
            nonlocal.u32(e);
            nonlocal.u32(u32::from(k));
            nonlocal.u32(u32::from(t));
        }
        if let Some(h) = velocity_hover {
            nonlocal.bool(true);
            nonlocal.u32(h.id);
            nonlocal.u32(u32::from(h.track));
            nonlocal.u32(u32::from(h.key));
            nonlocal.u32(h.start_tick);
            nonlocal.u32(h.end_tick);
            nonlocal.u32(u32::from(h.velocity));
        } else {
            nonlocal.bool(false);
        }
        let nonlocal_style_sig = nonlocal.finish();
        let style_dirty = progressive.plan_style_dirty(
            midi_arc,
            selection_sig,
            selection_keys,
            track_colors,
            nonlocal_style_sig,
        );
        // 完整内容指纹 = 数据指纹 ⊕ 样式指纹。
        let mut sig = ContentSignature::new();
        sig.u64(data_sig);
        sig.u64(style_sig);
        let content_sig = sig.finish();
        let note_edit_dirty = upload_outcome.partial_eligible && !lod_changed;
        let dirty_ranges: Option<&[DirtyKeyRange]> = if note_edit_dirty {
            Some(upload_outcome.note_edits.as_slice())
        } else {
            style_dirty.as_deref()
        };
        let selected_has_notes = selected_tracks_have_notes(midi_arc, &z_selected, track_visible);
        let out = progressive.frame(FrameRequest {
            render_ctx,
            renderer: pianoroll,
            uniforms: &job.uniforms,
            content_sig,
            data_sig,
            style_sig,
            doc_id,
            dirty_ranges,
            requested_physical: (pw, ph),
            lod_enabled,
            selected_has_notes,
        });
        paint = out.paint;
        repaint = out.repaint;
    } else {
        render_ctx.release_back();
        progressive.invalidate_texture();
    }

    if !cull_ready && let Some(rt) = render_thread {
        // Async path (no cull): build instances on this thread, send to render thread
        let (aw, ah) = render_ctx.actual_size();
        rt.update_target(render_ctx.preview_view().clone(), aw, ah);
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
        job.exclude_table = exclude_table.to_vec();
        let mut notes_instances = Vec::new();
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
            note_cache.cache_key()
        } else {
            1
        };
        let mut ghost_instances = Vec::new();
        build_pr_ghost_layer(
            &mut ghost_instances,
            view,
            ghost_notes,
            ghost_selected,
            erase_preview,
            velocity_hover,
        );
        let note_layers = vec![
            yinhe_wgpu::NoteLayerData {
                instances: notes_instances,
                cache_key: notes_cache_key,
                force: false,
            },
            yinhe_wgpu::NoteLayerData {
                instances: ghost_instances,
                cache_key: 0,
                force: true,
            },
        ];
        rt.send_job(yinhe_wgpu::RenderJob {
            width: job.width,
            height: job.height,
            uniforms: job.uniforms,
            track_colors: job.track_colors,
            selection: job.selection,
            exclude_table: job.exclude_table,
            note_layers,
            note_label_atlas: if note_labels_enabled {
                note_label_atlas
            } else {
                None
            },
        });
    }

    // ── Perf probe (only when YIN_PERF=1) ──
    *t_prepare_end = if perf_on { Some(Instant::now()) } else { None };

    GpuPrepared {
        cull_ready,
        theme,
        paint,
        repaint,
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
