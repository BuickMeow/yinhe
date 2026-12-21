//! GPU 上传与准备（从 `piano_view.rs` 430-568 行抽取）。
//!
//! 覆盖：`gpu_upload::upload`、cull_ready 分支的 `upload_uniforms`/`ghost`、
//! `render_thread` 分支的 `build_render_job`/`cache_key`、`perf probe`。

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use yinhe_core::YinModel;
use yinhe_types::{KEY_COUNT, PianoRollView};

use super::gpu_upload;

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
    // 兼容任务要求的 `render_ctx` 形参（本段不直接使用，仅透传占位）。
    _render_ctx: &mut crate::render_context::RenderContext,
    render_thread: Option<&yinhe_wgpu::RenderThreadHandle>,
    view: &PianoRollView,
    midi: Option<&dyn yinhe_types::NoteSource>,
    midi_arc: Option<&Arc<YinModel>>,
    selected: &yinhe_core::Selection,
    track_visible: &[bool],
    track_selected: &HashSet<u16>,
    z_order_track: Option<u16>,
    hidden_notes: &HashSet<(u16, u32, u8)>,
    track_colors: &[[f32; 4]],
    revision: u64,
    note_revisions: &[u64; KEY_COUNT],
    pending_note_deltas: &mut Vec<yinhe_editor_core::history::NoteDelta>,
    upload_sync: &mut gpu_upload::UploadSyncState,
    ghost_notes: &[(u32, u32, u8, u16)],
    ghost_selected: bool,
    // 右键擦除拖拽中的深色预览音符 `(start_tick, end_tick, key, track)`：
    // 以选中态深色叠加在音符原位（ghost 层最顶），提示哪些会被删。
    erase_preview: &[(u32, u32, u8, u16)],
    // AM 力度 marker 悬停命中的 PR 音符（GPU 音符层末尾高亮，不用 egui 外框）。
    velocity_hover: Option<crate::piano_view::automation_panel::VelocityHoverNote>,
    // 选中高亮排除表（成员态「矩形内非成员」键，空 = 禁用）。
    exclude_table: &[[u32; 2]],
    exclude_mask: u32,
    w: u32,
    h: u32,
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
) -> (bool, yinhe_theme::GpuTheme) {
    // 当前编辑轨必须置顶：track_selected 可能为空（例如只切了主音轨），
    // 渲染排序用集合额外并入主音轨，不改文档里的真实选择集。
    let mut z_selected = track_selected.clone();
    if let Some(t) = z_order_track {
        z_selected.insert(t);
    }

    // LOD 开关同步到主 renderer（决定 GPU cull 路径是否选摘要层）。
    pianoroll.set_lod_enabled(lod_enabled);
    // ── AM 力度条 LOD 摘要：编辑/切轨后后台防抖重建 ──
    // 与 GPU cull 无关（AM 面板无论哪条路径都可能走摘要），放在 cull 分支外。
    // track_visible hash 每帧只算一次，AM 摘要与下方 GPU 上传共用。
    let tv_hash = yinhe_wgpu::hash_bools(track_visible);
    if need_velocity_summary && midi_arc.is_some() {
        let ppu = view.base.pixels_per_tick;
        let (tick_lo, tick_hi) = view.visible_tick_range(w as f32);
        let tick_lo = tick_lo.max(0.0).floor().min(f64::from(u32::MAX)) as u32;
        let tick_hi = tick_hi.max(0.0).ceil().min(f64::from(u32::MAX)) as u32;
        let tick_hi = tick_hi.max(tick_lo.saturating_add(1));
        if let Some(window) = yinhe_wgpu::VelocitySummary::view_window(ppu, tick_lo, tick_hi) {
            let data_key = revision ^ tv_hash.rotate_left(32);
            let vs_key = data_key ^ window.cache_key().rotate_left(17);
            pianoroll.poll_velocity_summary(
                midi_arc,
                track_visible,
                vs_key,
                data_key,
                ppu,
                tick_lo,
                tick_hi,
            );
        }
        // 高倍率原始层期间保留上一份摘要：放大后再缩小时可立即作为兜底，
        // 不必等后台重建，避免缩放阈值处力度层闪空。
    } else if pianoroll.velocity_summary().is_some() {
        // AM 收起或只有 CC 曲线时不保留/构建力度摘要。
        pianoroll.clear_velocity_summary();
    }

    // ── Upload all notes to GPU cull buffer ──
    if use_gpu_cull {
        gpu_upload::upload(gpu_upload::GpuUploadState {
            pianoroll,
            midi,
            revision,
            note_revisions,
            lod_enabled,
            track_visible,
            track_selected: &z_selected,
            hidden_notes,
            tv_hash,
            hidden_hash: yinhe_wgpu::hash_hidden(hidden_notes),
            sync: upload_sync,
            cancel: None,
            pending_note_deltas: Some(pending_note_deltas),
        });
    } else {
        // CPU 渲染路径整窗重建，不需要 GPU 增量日志；清掉避免跨帧累积。
        pending_note_deltas.clear();
    }

    // Prepare GPU data (ghost notes are handled separately as a transient overlay)
    let theme = pianoroll.theme().clone();
    let cull_ready = use_gpu_cull && pianoroll.cull_ready();
    // CPU 渲染路径主 renderer 不执行 draw()，LOD 状态无人写入（状态栏恒显示 0）。
    // 这里用与 GPU 路径同一档位公式回写；无条件写（含 None）防止切回 GPU 路径前残留旧档位。
    if !cull_ready {
        let block = if lod_enabled {
            yinhe_wgpu::select_summary_level(view.base.pixels_per_tick)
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
    let note_labels_enabled = !view.is_vertical()
        && pianoroll.has_note_label_atlas()
        && !(lod_enabled && yinhe_wgpu::select_summary_level(view.base.pixels_per_tick).is_some());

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
        job.exclude_table = exclude_table.to_vec();
        pianoroll.upload_uniforms(job.uniforms);
        pianoroll.upload_track_colors(&job.track_colors);
        pianoroll.upload_selection(&job.selection);
        // cull 路径（桌面默认）必须显式上传排除表：此前只在异步路径的
        // render_thread 里上传，导致桌面高亮一直按空表（矩形近似）判定。
        pianoroll.upload_selection_exclude(&job.exclude_table);
        pianoroll.ensure_layers(1);
        pianoroll.upload_note_layer(0, 0, |out| {
            for &(start_tick, end_tick, key, track) in ghost_notes {
                if !view.layout.is_visible_key(u16::from(key)) {
                    continue;
                }
                yinhe_wgpu::build_ghost_note(
                    out,
                    start_tick,
                    end_tick,
                    key,
                    track,
                    ghost_selected,
                    &theme,
                );
            }
            // 右键擦除深色预览：始终按选中态叠加。
            for &(start_tick, end_tick, key, track) in erase_preview {
                if !view.layout.is_visible_key(u16::from(key)) {
                    continue;
                }
                yinhe_wgpu::build_ghost_note(out, start_tick, end_tick, key, track, true, &theme);
            }
            if let Some(h) = velocity_hover
                && view.layout.is_visible_key(u16::from(h.key))
            {
                yinhe_wgpu::build_hover_note(out, h.start_tick, h.end_tick, h.key, h.track);
            }
        });
    } else if let Some(rt) = render_thread {
        // Async path (no cull): build instances on this thread, send to render thread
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
                hidden_hash: yinhe_wgpu::hash_hidden(hidden_notes),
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
        for &(start_tick, end_tick, key, track) in ghost_notes {
            if !view.layout.is_visible_key(u16::from(key)) {
                continue;
            }
            yinhe_wgpu::build_ghost_note(
                &mut ghost_instances,
                start_tick,
                end_tick,
                key,
                track,
                ghost_selected,
                &theme,
            );
        }
        // 右键擦除深色预览：始终按选中态叠加。
        for &(start_tick, end_tick, key, track) in erase_preview {
            if !view.layout.is_visible_key(u16::from(key)) {
                continue;
            }
            yinhe_wgpu::build_ghost_note(
                &mut ghost_instances,
                start_tick,
                end_tick,
                key,
                track,
                true,
                &theme,
            );
        }
        if let Some(h) = velocity_hover
            && view.layout.is_visible_key(u16::from(h.key))
        {
            yinhe_wgpu::build_hover_note(
                &mut ghost_instances,
                h.start_tick,
                h.end_tick,
                h.key,
                h.track,
            );
        }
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

    (cull_ready, theme)
}
