use eframe::egui;

use yinhe_types::{AutomationLane, TimeSigEvent};

use crate::tool::Tool;
pub use yinhe_editor_core::ResizeSide;
use yinhe_editor_core::audio_settings::QuickDeleteMode;
use yinhe_editor_core::quantize::QuantizePreset;
pub use yinhe_types::PencilNoteDrag;

mod anchor_line;
mod aspect;
pub mod automation_panel;
mod bg;
mod brush;
pub(crate) mod context_menu;
pub(crate) mod drag;
mod follow;
pub(crate) mod ghost_handoff;
pub(crate) mod gpu;
pub(crate) mod gpu_upload;
mod interaction;
pub(crate) mod keyboard;
mod layout;
mod marquee;
mod note_labels;
pub(crate) mod note_popup;
mod overlay;
mod panels;
mod pencil;
mod perf;
pub(crate) mod progressive;
mod quick_erase;
mod region_objects;
mod region_tool;
mod scrollbar;
mod status;
mod tool;
pub(crate) mod transform_handle;
mod types;
pub(crate) use follow::update_follow;
pub(crate) use layout::{Layout, compute_layout};
#[allow(unused_imports)]
pub(crate) use tool::effective_tool;
pub use types::*;
pub(crate) use types::{NotePreview, PreviewReq};

/// PR 工作调式/显示模式的同步目标（由视图每帧传入）。
pub struct ScaleTarget<'a> {
    pub working: yinhe_types::WorkingScale,
    pub mode: yinhe_types::ScaleViewMode,
    pub base_mode: yinhe_types::ScaleViewMode,
    pub expand_restore: &'a mut Option<yinhe_editor_core::edit_state::ScaleExpandRestore>,
}

/// 同一时刻只显示一份预览：PR 交互已产生手势 ghost/hidden 时让位给交互预览。
fn task_preview_allowed(has_interaction_ghost: bool, has_interaction_hidden: bool) -> bool {
    !has_interaction_ghost && !has_interaction_hidden
}

/// Display the pianoroll texture with zoom/pan interaction.
///
/// When `auto_*` parameters are `Some`, automation panels are rendered between
/// the pianoroll content and the horizontal scrollbar. The AUTO toggle and
/// +/- buttons live inside the scrollbar's left blank area (same width as the
/// piano keyboard).
///
/// Returns an optional event for the caller to handle (selection action or
/// note-add request).
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut egui::Ui,
    available: egui::Vec2,
    capacity_available: egui::Vec2,
    pianoroll: &mut yinhe_wgpu::InstanceRenderer,
    note_cache: &mut yinhe_wgpu::NoteLayerCache,
    render_ctx: &mut super::render_context::RenderContext,
    paint_budget: &mut crate::paint_budget::SharedFrameBudget,
    render_thread: Option<&yinhe_wgpu::RenderThreadHandle>,
    view: &mut yinhe_types::PianoRollView,
    event_rows: &mut yinhe_types::EventRowsState,
    playback: &mut yinhe_editor_core::PlaybackState,
    clip_mode: bool,
    upload_sync: &mut crate::piano_view::gpu_upload::UploadSyncState,
    progressive: &mut progressive::ProgressiveState,
    ghost_handoff: &mut ghost_handoff::GhostHandoff,
    midi: Option<&dyn yinhe_types::NoteSource>,
    midi_arc: Option<&std::sync::Arc<yinhe_core::YinModel>>,
    selected: &mut yinhe_core::Selection,
    track_visible: &[bool],
    // 滚动条密度预览（计数 + 轨道配色；由 Document 每帧增量维护）。
    density_preview: Option<&crate::widgets::scrollbar::DensityPreview<'_>>,
    track_locked: &[bool],
    track_colors: &[[f32; 4]],
    cursor_tick: &mut Option<f64>,
    is_playing: bool,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    last_cursor_tick: &mut Option<f64>,
    follow_mode: &mut super::view_interaction::FollowMode,
    active_tool: &Tool,
    // Automation panel data (all-or-nothing)
    mut auto_ctx: Option<AutomationPanelsCtx<'_>>,
    min_border_width: f32,
    content_opacity: f32,
    note_outline: bool,
    // 是否显示音名标签（关闭后跳过图集上传与绘制）。
    show_note_labels: bool,
    // 力度显示方式（`VelocityFillMode::shader_code`）。
    velocity_fill_mode: u32,
    // PR 力度未填充背景亮度系数（0..=1）。
    note_unfilled_factor: f32,
    use_gpu_cull: bool,
    lod_enabled: bool,
    tempo_lane: &AutomationLane,
    sel_rect: &mut yinhe_editor_core::edit_state::SelRectState,
    region: &mut Option<yinhe_editor_core::region::Region>,
    region_links: &mut Vec<yinhe_types::EdgeLink>,
    region_id: &mut Option<yinhe_types::RegionId>,
    region_draft: &mut Option<yinhe_editor_core::region_draft::RegionDraft>,
    scissors_line: &mut Option<yinhe_editor_core::edit_state::AnchorLine>,
    track_selected: &std::collections::HashSet<u16>,
    conductor_idx: Option<u16>,
    // 写入目标轨 = 主音轨或回退轨（无选中时第一个非 Conductor 轨），由 layout 计算。
    write_track: Option<u16>,
    write_velocity: u8,
    doc_id: u64,
    revision: u64,
    note_revisions: &[u64; yinhe_types::KEY_COUNT],
    pending_note_deltas: &mut Vec<yinhe_editor_core::history::NoteDelta>,
    feedback: &mut PianoViewFeedback<'_>,
    sel_hint: Option<&yinhe_editor_core::sel_hint::SelHintInfo>,
    quick_delete_mode: QuickDeleteMode,
    default_gate: Option<u32>,
    // 方形比例锁定的基准时值（tick）；None = 关闭。
    square_lock_ticks: Option<u32>,
    // 方形锁定上一帧的 (pixels_per_tick, key_height)（调用方按文档保存）。
    square_prev: &mut Option<(f64, f32)>,
    // PR 工作调式/显示模式同步目标。
    scale_target: Option<ScaleTarget<'_>>,
) -> Option<PianoViewEvent> {
    // Sense::hover() — no drag ownership. All drag is handled by dedicated
    // ui.interact calls below, each inside its own push_id scope.
    let (resp, painter) = ui.allocate_painter(available, egui::Sense::hover());
    let rect = resp.rect;

    // 纵向瀑布流不提供自动化（AM）视图：忽略 auto_ctx（不渲染面板、不画 AUTO 开关）。
    if view.is_vertical() {
        auto_ctx = None;
    }

    // Compute automation panel natural total height.
    // First panel has no leading handle; subsequent panels have SPLIT_H above them.
    let panels_anim_id = ui.scope_id().with("pr_am_panels_anim");
    let panels_last_id = panels_anim_id.with("last_full_h");
    let panels_has_content = auto_ctx.as_ref().is_some_and(|ctx| !ctx.panels.is_empty());
    let panels_raw_h: f32 = match &auto_ctx {
        Some(ctx) if !ctx.panels.is_empty() => {
            ctx.panels.iter().map(|p| p.panel_height).sum::<f32>()
                + (ctx.panels.len() as f32 * automation_panel::SPLIT_H)
        }
        _ => 0.0,
    };
    let panels_open_target = auto_ctx
        .as_ref()
        .is_some_and(|ctx| *ctx.show && !ctx.panels.is_empty());
    // 纵向瀑布流不提供 AM 面板，直接按关闭处理。
    let panels_open = if view.is_vertical() {
        0.0
    } else {
        crate::ui_kit::animation::animate_f32(
            ui.ctx(),
            panels_anim_id.with("open"),
            if panels_open_target { 1.0 } else { 0.0 },
            crate::ui_kit::animation::duration::MOVE,
            true,
        )
    };
    let panels_natural_h = if panels_has_content {
        panels_raw_h
    } else if panels_open > 0.0 {
        ui.ctx()
            .data(|d| d.get_temp::<f32>(panels_last_id))
            .unwrap_or(0.0)
    } else {
        0.0
    };

    let total_ticks = super::view_interaction::total_ticks_padded(
        midi.and_then(|m| m.tick_length()).unwrap_or(0),
        ppq,
    );
    let clip_row = midi_arc.and_then(|m| {
        let track = write_track?;
        let tr = m.tracks.get(track as usize)?;
        let tick = cursor_tick.map(|t| t.max(0.0) as u32).unwrap_or(0);
        let clip = yinhe_core::clip_at(&tr.clips, tick)
            .or_else(|| tr.clips.first())?
            .clone();
        let color = track_colors
            .get(track as usize)
            .copied()
            .unwrap_or(yinhe_core::DEFAULT_TRACK_COLOR);
        Some(super::piano_view::types::ClipRowView { track, clip, color })
    });
    // 把方形比例锁定基准同步给视图：各缩放入口（内容滚轮/捏合、滚动条、标尺）
    // 都按同一可行范围夹紧并锚定指针，避免缩到边界后继续滚把视角推走。
    view.set_square_lock_ticks(square_lock_ticks);
    view.scope_ticks = if clip_mode {
        clip_row
            .as_ref()
            .map(|r| (r.clip.start_tick as f64, r.clip.end_tick as f64))
    } else {
        None
    };
    view.scope_viewport_w = (rect.width() - crate::widgets::scrollbar::SCROLLBAR_W).max(1.0);
    let layout: Layout = compute_layout(
        view,
        rect,
        panels_natural_h,
        panels_open,
        if view.is_vertical() || midi_arc.is_none() {
            0.0
        } else {
            (if clip_mode {
                crate::theme::CLIP_ROW_H
            } else {
                0.0
            }) + event_rows.visible_height()
        },
        ui.ctx().pixels_per_point(),
        total_ticks,
    )?;
    let content_rect = layout.content_rect;
    let music_rect = layout.music_rect;
    *feedback.view_rect = music_rect;
    crate::view_interaction::begin_pr_pointer_frame(ui.ctx(), doc_id, music_rect);
    let event_rows_rect = layout.event_rows_rect;
    let content_y = layout.content_y;
    let content_bottom = layout.content_bottom;
    let w = layout.w;
    let h = layout.h;
    let pw = layout.pw;
    let ph = layout.ph;
    let total_ticks = layout.total_ticks;
    // 事件行输入先于 GPU 准备：与 AR 一样，绘制期间不再改视口，
    // 标尺、事件行和主体共用同一份夹紧后的 scroll/zoom。
    let event_clip_h = if clip_mode {
        crate::theme::CLIP_ROW_H.min(event_rows_rect.height())
    } else {
        0.0
    };
    let event_rest_rect = egui::Rect::from_min_max(
        egui::pos2(event_rows_rect.min.x, event_rows_rect.min.y + event_clip_h),
        event_rows_rect.max,
    );
    if event_rest_rect.height() > 0.0
        && midi_arc.is_some()
        && midi.and_then(|m| m.ticks_per_beat()).is_some()
    {
        crate::widgets::event_rows::handle_input(ui, event_rest_rect, view);
        view.clamp_scroll(w as f32, h as f32, total_ticks);
    }
    let panels_total_h = layout.panels_total_h;
    if !view.is_vertical() {
        if layout.panels_full_h > 0.0 && (panels_has_content || panels_open > 0.0) {
            ui.ctx()
                .data_mut(|d| d.insert_temp(panels_last_id, layout.panels_full_h));
        } else if !panels_has_content && panels_open <= 0.0 {
            ui.ctx().data_mut(|d| d.remove::<f32>(panels_last_id));
        }
    }
    // ── 工作调式/显示模式同步（手势期间冻结，布局变化后重夹滚动） ──
    if let Some(target) = scale_target {
        apply_scale_target(ui, view, content_rect, target);
        view.clamp_scroll(w as f32, h as f32, total_ticks);
    }
    // 当前视图可编辑键集合同步给选区（键域 ∩ 音阶可见键）；
    // 操作前再与它取交集，隐藏音/隐藏成员不参与任何编辑。
    selected.set_editable_keys(Some(view.layout.editable_keys()));
    // 兼容旧局部变量命名，保持后续代码无需大改。
    let kb_w = view.keyboard_width();
    let content_h = (content_bottom - content_y).max(0.0);
    let _ = content_h;
    let _ruler_band_y = rect.min.y;
    // CLIP 模式：缩放/滚动限制在 Active Clip 的左右边界内。
    // ppu 下限同时留给方形锁定收口（否则锁定会把它拉回 Clip 外再被夹回来，来回跳）。
    let mut ppu_min = yinhe_types::PIXELS_PER_TICK_MIN;
    if clip_mode
        && !view.is_vertical()
        && let Some(row) = clip_row.as_ref()
    {
        let viewport_w = f64::from((w as f32 - kb_w).max(1.0));
        let clip_len = f64::from(row.clip.end_tick.saturating_sub(row.clip.start_tick).max(1));
        let min_ppu = viewport_w / clip_len;
        ppu_min = ppu_min.max(min_ppu);
        if view.base.pixels_per_tick < min_ppu {
            view.base.pixels_per_tick = min_ppu;
        }
        let ppu = view.base.pixels_per_tick;
        let min_scroll = f64::from(row.clip.start_tick) * ppu;
        let max_scroll = (f64::from(row.clip.end_tick) * ppu - viewport_w).max(min_scroll);
        view.base.scroll_x = view.base.scroll_x.clamp(min_scroll, max_scroll);
    }

    // ── Perf probe (only when YIN_PERF=1) ──
    let perf_on = yinhe_memtrace::perf_probe::enabled();
    let t_show_start = if perf_on {
        Some(std::time::Instant::now())
    } else {
        None
    };

    // 逻辑视口随布局/面板变化，物理纹理容量允许覆盖动画目标尺寸：
    // 容量未变化时不重建目标，旧有效区域按 placement 重投影，底图继续补齐。
    let extra_w = (capacity_available.x - available.x).max(0.0);
    let extra_h = (capacity_available.y - available.y).max(0.0);
    // 容量按未截断的逻辑内容尺寸加额外高度计算：视口 h 是 `as u32` 截断值，
    // 动画中分数高度变化时若用截断 ph + 额外高度会令容量每帧 ±1 像素抖动，
    // 触发无意义的纹理重建。容量只随真实容量矩形变化。
    let ppp = ui.ctx().pixels_per_point();
    let cap_pw = ((layout.content_rect.width() + extra_w).max(0.0) * ppp).ceil() as u32;
    let cap_ph = ((layout.content_rect.height() + extra_h).max(0.0) * ppp).ceil() as u32;
    render_ctx.ensure_capacity((pw, ph), (cap_pw.max(pw), cap_ph.max(ph)));

    #[cfg(feature = "tracy")]
    let ui_input_span = tracy_client::span!("UI::Input");
    update_follow(view, *cursor_tick, is_playing, follow_mode, ui, &layout);

    let mut interaction_out = interaction::dispatch(
        ui,
        view,
        rect,
        content_rect,
        music_rect,
        midi,
        selected,
        track_visible,
        track_locked,
        track_colors,
        cursor_tick,
        quantize,
        ppq,
        bar_line_data,
        total_ticks,
        sel_rect,
        region,
        region_links,
        region_id,
        region_draft,
        midi_arc.map(|m| m.as_ref()),
        write_velocity,
        doc_id,
        scissors_line,
        track_selected,
        write_track,
        conductor_idx,
        active_tool,
        quick_delete_mode,
        feedback,
        default_gate,
    );
    // 专项任务预览：仅在当前没有其他拖动手势预览时叠加，避免两份预览并存；
    // ghost 只按视口窗口生成，原件通过按身份隐藏表替换。
    let mut task_hidden: Option<&yinhe_types::HiddenNotes> = None;
    if let Some(preview) = feedback.task_preview.as_ref() {
        let (key_lo, key_hi, tick_lo, tick_hi) = preview.record_visible_window(view, content_rect);
        if preview.task.shows_preview()
            && task_preview_allowed(
                !interaction_out.ghost_notes.is_empty(),
                !interaction_out.hidden_notes.is_empty(),
            )
        {
            interaction_out.ghost_notes = preview.ghost_notes_in_window(
                key_lo,
                key_hi,
                tick_lo,
                tick_hi,
                midi_arc.map(|m| m.as_ref()),
            );
            interaction_out.ghost_selected = true;
            task_hidden = Some(preview.task.hidden_originals());
        }
    }
    let interaction::InteractionOutput {
        effective_tool,
        ghost_notes,
        ghost_selected,
        hidden_notes,
        pencil_event,
        eraser_event,
        quick_delete_event,
        quick_erase_event,
        erase_preview,
        brush_event,
        region_event,
    } = interaction_out;
    let hidden_filter: &dyn yinhe_types::HiddenFilter = task_hidden
        .map_or(&hidden_notes as &dyn yinhe_types::HiddenFilter, |hidden| {
            hidden
        });

    interaction::update_hover_cursor(
        ui,
        view,
        content_rect,
        music_rect,
        midi,
        track_visible,
        track_selected,
        track_locked,
        sel_rect,
        write_track,
        conductor_idx,
        effective_tool,
    );

    // ── Content interaction (zoom/pan/cursor/drag/reset) ──
    let left_zone = if view.is_vertical() { 0.0 } else { kb_w };
    // push_id 隔离 PR 内容交互的内部 id（`__content_drag__`）：AR 与 PR 同帧
    // 渲染，若共用同一 id，egui 的 WidgetRects 会把两者合并成一个 widget，
    // 导致抓手拖动互相干扰（只能拖 PR，且拖 PR 会带着 AR 视角一起动）。
    ui.push_id("pr_content_interaction", |ui| {
        crate::view_interaction::handle_input(
            ui,
            content_rect,
            view,
            cursor_tick,
            left_zone,
            Some((quantize, ppq)),
            bar_line_data,
            None,
            is_playing,
            follow_mode,
            active_tool,
        );
    });

    // 键盘宽度固定，不再提供左右拖拽缩放（handle_kb_resize 已移除）
    // ── Clamp scroll after all interactions ──
    let total_ticks = super::view_interaction::total_ticks_padded(
        midi.map(|m| m.tick_length().unwrap_or(0)).unwrap_or(0),
        ppq,
    );
    view.clamp_scroll(w as f32, h as f32, total_ticks);

    // ── 方形比例锁定：在 clamp_scroll 之后、GPU 上传之前收口 ──
    // 只在两个缩放值上做文章（shader 里音符宽 = 时值 tick × ppu，行高 =
    // key_height × 行单位数），GPU uniform / 实例数据 / cull 全都不动。
    match square_lock_ticks {
        Some(ticks) => aspect::apply_square_lock(view, square_prev, ticks, ppu_min),
        None => *square_prev = None,
    }

    // ── Dirty detection ──
    // cursor_tick no longer affects rendering at all — the cursor is drawn
    // by egui directly on top of the wgpu texture, outside the cache.
    // app_eframe already calls request_repaint while audio is playing.
    *last_cursor_tick = *cursor_tick;
    #[cfg(feature = "tracy")]
    drop(ui_input_span);

    // Perf probe: capture input phase duration (everything up to prepare).
    let t_input_end = if perf_on {
        Some(std::time::Instant::now())
    } else {
        None
    };

    // 音符几何内容指纹与可见轨哈希本帧只算一次：选中排除表、力度摘要生产端
    // 与 AM 消费端共用同一个数据键（显隐哈希只混入一次）。
    let note_sig = yinhe_core::note_geometry_signature(
        note_revisions,
        midi.and_then(|source| source.region_revisions()),
    );
    let tv_hash = yinhe_wgpu::hash_bools(track_visible);
    let velocity_data_key = yinhe_wgpu::velocity_data_key(doc_id, note_sig, tv_hash);
    // 选中高亮排除表（成员态精确高亮）：按 (音符几何指纹, 选区指纹) 缓存，
    // 非音符编辑（轨道名/颜色/混音参数）不再触发重算；拖动中选区不变 →
    // 命中缓存，不重复遍历。表本体用 Arc 共享，命中时只增引用计数，
    // 不再逐帧复制整张 GPU 表；内容指纹一并缓存供内容签名与 GPU 上传去重。
    let (exclude_table, exclude_mask, exclude_hash) = {
        let cache_id = ui.scope_id().with("sel_exclude_cache");
        let cached = ui.data_mut(|d| {
            d.get_persisted::<(u64, u64, std::sync::Arc<Vec<[u32; 2]>>, u32, u64)>(cache_id)
        });
        let sel_hash = selected.state_hash();
        match cached {
            Some((r, h, table, mask, hash)) if r == note_sig && h == sel_hash => {
                (table, mask, hash)
            }
            _ => {
                let set = midi
                    .map(|m| yinhe_core::build_selection_exclude_set(m, selected))
                    .unwrap_or_default();
                let (table, mask) = yinhe_core::build_exclude_table_gpu(&set);
                let hash = yinhe_core::exclude_table_signature(&table);
                let table = std::sync::Arc::new(table);
                ui.data_mut(|d| {
                    d.insert_persisted(cache_id, (note_sig, sel_hash, table.clone(), mask, hash))
                });
                (table, mask, hash)
            }
        }
    };

    // 音名标签图集只在横向原始层（无 LOD 摘要）才需要；进入原始层前懒上传一次。
    // 默认缩放走 16 tick 摘要时不触碰字体栈；纵向/移动端不走这里。
    let want_note_labels = show_note_labels
        && !view.is_vertical()
        && !(lod_enabled
            && yinhe_wgpu::select_summary_level(view.base.pixels_per_tick as f32).is_some());
    let note_label_atlas = if want_note_labels {
        note_labels::ensure_atlas(ui.ctx(), pianoroll)
    } else {
        None
    };

    // 读取上一帧 AM 命中（本帧由下方 AM 面板更新并在变化时请求重绘），
    // 用独立 GPU 音符实例复用原渲染几何/裁剪/行高，替代 egui 外框。
    let need_velocity_summary = auto_ctx
        .as_ref()
        .is_some_and(|ctx| *ctx.show && ctx.panels.iter().any(|p| p.show_velocity));
    let velocity_hover = ui
        .ctx()
        .data(|d| {
            d.get_temp::<Option<crate::piano_view::automation_panel::VelocityHoverNote>>(
                egui::Id::unique("yinhe_am_velocity_hover"),
            )
        })
        .flatten();
    let mut t_prepare_end = None;
    let velocity_summary_gen_before = pianoroll.velocity_summary_gen();
    let wake = crate::render_context::UiWake::from_ctx(ui.ctx());
    let ppp = ui.ctx().pixels_per_point();
    let (overlay_viewport_origin_px, overlay_viewport_px) =
        crate::immediate_overlay::callback_viewport(content_rect, ppp);
    let prepared = {
        #[cfg(feature = "tracy")]
        let _prepare_span = tracy_client::span!("PR::Prepare");
        gpu::upload_and_prepare(
            pianoroll,
            note_cache,
            render_ctx,
            progressive,
            ghost_handoff,
            render_thread,
            view,
            midi,
            midi_arc,
            &*selected,
            track_visible,
            track_selected,
            write_track,
            hidden_filter,
            track_colors,
            revision,
            doc_id,
            note_sig,
            tv_hash,
            velocity_data_key,
            note_revisions,
            pending_note_deltas,
            upload_sync,
            ghost_notes,
            ghost_selected,
            &erase_preview,
            velocity_hover,
            &exclude_table,
            exclude_mask,
            exclude_hash,
            w,
            h,
            pw,
            ph,
            overlay_viewport_origin_px,
            overlay_viewport_px,
            min_border_width,
            note_outline,
            velocity_fill_mode,
            note_unfilled_factor,
            use_gpu_cull,
            lod_enabled,
            need_velocity_summary,
            note_label_atlas,
            perf_on,
            &wake,
            &mut t_prepare_end,
        )
    };
    let theme = prepared.theme;
    if prepared.repaint {
        ui.ctx().request_repaint();
    }

    if pianoroll.velocity_summary_gen() != velocity_summary_gen_before {
        // 后台摘要完成后主动刷新，避免静止时 AM 等不到下一帧。
        ui.ctx().request_repaint();
    }

    // Static cache was removed — every frame rebuilds + uploads, so always paint.
    view.base.dirty = false;

    let kh = view.key_height;
    let kb_w = view.keyboard_width();
    let tpb = midi.and_then(|m| m.ticks_per_beat());
    let grid_rect = if view.is_vertical() {
        content_rect
    } else {
        egui::Rect::from_min_max(
            egui::pos2(content_rect.min.x + kb_w, content_rect.min.y),
            content_rect.max,
        )
    };
    // 正在演奏的键：播放时按播放头位置点亮键盘（只扫描可见音高与可见轨）。
    let playing_keys = match (is_playing, midi, *cursor_tick) {
        (true, Some(m), Some(tick)) => keyboard::playing_keys_at(
            m,
            tick,
            track_visible,
            view.visible_cross_range(view.cross_axis_len(w as f32, h as f32)),
        ),
        _ => [None; yinhe_types::KEY_COUNT],
    };
    let conductor = midi_arc.map(|m| m.conductor.as_ref());
    // PR 区域对象悬停：指向首锚点外环或实际派生音符时高亮所属区域。
    let hovered_region = if effective_tool.is_selection_tool()
        && !crate::view_interaction::pointer_over_popup(ui.ctx())
        && let Some(model) = midi_arc.map(|m| m.as_ref())
        && let Some(pos) = ui.input(|i| i.pointer.hover_pos())
        && music_rect.contains(pos)
    {
        let local = egui::pos2(pos.x - content_rect.min.x, pos.y - content_rect.min.y);
        region_objects::hit_region(
            model,
            view,
            content_rect,
            local,
            ppq,
            track_visible,
            track_locked,
            track_selected,
        )
    } else {
        None
    };
    #[cfg(feature = "tracy")]
    let overlay_span = tracy_client::span!("UI::Overlay");
    let (sel_action, event_row_edit, clip_resize, key_select_req) = overlay::draw_overlays(
        ui,
        &painter,
        content_rect,
        music_rect,
        rect,
        view,
        event_rows,
        playback,
        is_playing,
        event_rows_rect,
        conductor,
        clip_row.as_ref(),
        clip_mode,
        kh,
        kb_w,
        content_opacity,
        midi,
        tpb,
        grid_rect,
        render_ctx,
        pianoroll,
        pw,
        ph,
        &prepared.paint,
        prepared.ghost_overlay.as_ref(),
        &playing_keys,
        track_colors,
        feedback.velocity_ghost_notes,
        velocity_fill_mode,
        note_unfilled_factor,
        note_outline,
        cursor_tick,
        effective_tool,
        sel_rect,
        quantize,
        ppq,
        bar_line_data,
        selected,
        region.as_ref(),
        midi_arc.map(|m| m.as_ref()),
        *region_id,
        *feedback.region_drag_preview,
        hovered_region,
        track_visible,
        scissors_line.as_ref(),
        write_track,
    );
    #[cfg(feature = "tracy")]
    drop(overlay_span);
    let t_paint_end = if perf_on {
        Some(std::time::Instant::now())
    } else {
        None
    };

    // Ruler 的边缘自动滚动在 overlay 中直接改了 view.scroll（此时 PR 网格已在
    // 同一帧绘制完成，AM 尚未绘制）。若 scroll 被推到负值，AM 的 grid/GPU 会
    // 在本帧透传负值而右移，下一帧才被 compute_layout clamp 回来，形成分层抖动。
    // 这里在 AM 同步前补一次 clamp，保证 PR/AR/AM 三层同帧同值。
    view.clamp_scroll(w as f32, h as f32, total_ticks);

    // ── AM 力度条摘要共享 ──
    // AM 面板用每个面板独立的 renderer；摘要由主 renderer 后台构建，
    // 这里把 Arc 共享给各 AM renderer（只读，不触发重建）。
    if let Some(ctx) = auto_ctx.as_mut() {
        let summary = pianoroll.velocity_snapshot();
        for (renderer, _) in ctx.renderers.iter_mut() {
            renderer.set_velocity_summary_shared(summary.clone());
        }
    }

    // ── Automation panels ──
    let panels_y = content_rect.max.y;
    // 当前编辑目标轨的设备通道：自动化下拉生成设备参数目标用。
    let write_channel = write_track.and_then(|t| {
        midi_arc
            .and_then(|m| m.tracks.get(t as usize))
            .map(|tr| tr.global_channel())
    });
    #[cfg(feature = "tracy")]
    let panels_span = tracy_client::span!("UI::Panels");
    let panels_status_hint = panels::show_panels(
        ui,
        view,
        rect,
        content_rect,
        panels_y,
        panels_total_h,
        auto_ctx.as_mut(),
        paint_budget,
        midi,
        track_visible,
        track_locked,
        track_colors,
        tempo_lane,
        sel_rect,
        track_selected,
        active_tool,
        write_track,
        write_channel,
        conductor_idx,
        quantize,
        ppq,
        bar_line_data,
        sel_hint,
        min_border_width,
        revision,
        doc_id,
        velocity_data_key,
        feedback,
        &theme,
        selected,
        &exclude_table,
        exclude_mask,
        cursor_tick,
    );
    #[cfg(feature = "tracy")]
    drop(panels_span);

    let pr_orientation = view.orientation();
    let auto_buttons = auto_ctx.as_mut().map(|ctx| {
        (
            &mut *ctx.show as &mut bool,
            &mut *ctx.panels as &mut Vec<yinhe_types::AutomationPanelView>,
        )
    });
    #[cfg(feature = "tracy")]
    let scrollbars_span = tracy_client::span!("UI::Scrollbars");
    scrollbar::show_scrollbars(
        ui,
        view,
        rect,
        content_rect,
        content_bottom,
        content_y,
        w,
        h,
        total_ticks,
        density_preview,
        *cursor_tick,
        pr_orientation,
        auto_buttons,
    );
    #[cfg(feature = "tracy")]
    drop(scrollbars_span);

    #[cfg(feature = "tracy")]
    let hover_span = tracy_client::span!("UI::HoverHit");
    let hover_note_hint = ui.input(|i| i.pointer.hover_pos()).and_then(|pos| {
        if crate::view_interaction::pointer_over_popup(ui.ctx()) || !music_rect.contains(pos) {
            return None;
        }
        let local = egui::pos2(pos.x - content_rect.min.x, pos.y - content_rect.min.y);
        let empty_tracks = std::collections::HashSet::new();
        drag::hit_test_note_detail(midi, view, local, track_visible, &empty_tracks, &[]).map(
            |hit| {
                status::format_note_hover(
                    hit.key,
                    hit.note.end_tick.saturating_sub(hit.note.start_tick),
                    hit.note.velocity,
                    hit.note.id,
                )
            },
        )
    });
    #[cfg(feature = "tracy")]
    drop(hover_span);

    // ── Perf probe + 状态栏讲解行 ──
    #[cfg(feature = "tracy")]
    let status_span = tracy_client::span!("UI::Status");
    status::update_status(
        ui,
        rect,
        music_rect,
        content_rect,
        view,
        midi,
        follow_mode,
        t_show_start,
        t_input_end,
        t_prepare_end,
        t_paint_end,
        w as f32,
        panels_status_hint,
        hover_note_hint,
        sel_hint,
        sel_rect,
        bar_line_data,
    );
    #[cfg(feature = "tracy")]
    drop(status_span);

    let key_event = match key_select_req {
        Some(overlay::KeySelectReq::Clear) => Some(PianoViewEvent::ClearKeySelection),
        Some(overlay::KeySelectReq::Select(lo, hi)) => match write_track {
            Some(track) => Some(PianoViewEvent::SelectKeys {
                track,
                key_lo: lo,
                key_hi: hi,
            }),
            None => {
                if let Some(reason) = PrEditBlock::detect(
                    track_selected,
                    track_visible,
                    track_locked,
                    conductor_idx,
                    write_track,
                ) {
                    *feedback.blocked_edit = Some(PrBlockedEdit {
                        reason,
                        tool: Tool::Select,
                    });
                }
                None
            }
        },
        None => None,
    };

    // ── PR 音乐区右键/选框右键菜单 ──
    context_menu::show_pr_context_menu(
        ui,
        content_rect,
        music_rect,
        view,
        midi,
        midi_arc.map(|m| m.as_ref()),
        selected,
        sel_rect,
        track_visible,
        track_selected,
        track_locked,
        write_track,
        quantize,
        ppq,
        bar_line_data,
        default_gate,
        quick_delete_mode,
        cursor_tick,
    );

    key_event
        .or(clip_resize.map(
            |(track, clip_id, start_tick, end_tick)| PianoViewEvent::ClipResize {
                track,
                clip_id,
                start_tick,
                end_tick,
            },
        ))
        .or(event_row_edit.map(PianoViewEvent::EventRowsEdit))
        .or(sel_action.map(PianoViewEvent::SelectionAction))
        .or(quick_delete_event)
        .or(quick_erase_event)
        .or(pencil_event)
        .or(eraser_event)
        .or(brush_event)
        .or(region_event)
}

/// 指针在内容区时返回副轴相对像素（横 = y、纵 = x）；画布外返回 None（锚定视口中心）。
fn pointer_cross_anchor(
    ui: &egui::Ui,
    content_rect: egui::Rect,
    view: &yinhe_types::PianoRollView,
) -> Option<f32> {
    let pos = ui.input(|i| i.pointer.hover_pos())?;
    if !content_rect.contains(pos) {
        return None;
    }
    Some(if view.is_vertical() {
        pos.x - content_rect.min.x
    } else {
        pos.y - content_rect.min.y
    })
}

/// 应用工作调式/模式切换与临时展开锚点恢复。
fn apply_scale_target(
    ui: &egui::Ui,
    view: &mut yinhe_types::PianoRollView,
    content_rect: egui::Rect,
    target: ScaleTarget<'_>,
) {
    let gesture_active = ui.input(|i| i.pointer.primary_down() || i.pointer.primary_released());
    let layout_changed = view.layout.working != target.working || view.layout.mode != target.mode;
    // 拖动/手势期间冻结布局（按键释放或模式切换延迟到手势结束）。
    if gesture_active && layout_changed {
        return;
    }
    let is_temp_expand = target.base_mode == yinhe_types::ScaleViewMode::Scale
        && target.mode == yinhe_types::ScaleViewMode::Highlight;
    if is_temp_expand {
        if view.layout.mode == yinhe_types::ScaleViewMode::Scale {
            let before_kh = view.key_height;
            let before_scroll = view.cross_scroll_val();
            let anchor = pointer_cross_anchor(ui, content_rect, view);
            view.set_scale_layout(target.working, target.mode, anchor);
            *target.expand_restore = Some(yinhe_editor_core::edit_state::ScaleExpandRestore {
                before_key_height: before_kh,
                before_cross_scroll: before_scroll,
                expanded_key_height: view.key_height,
                expanded_cross_scroll: view.cross_scroll_val(),
            });
        } else if view.layout.working != target.working || view.layout.mode != target.mode {
            let anchor = pointer_cross_anchor(ui, content_rect, view);
            view.set_scale_layout(target.working, target.mode, anchor);
            if let Some(rest) = target.expand_restore.as_mut() {
                rest.expanded_key_height = view.key_height;
                rest.expanded_cross_scroll = view.cross_scroll_val();
            }
        }
        return;
    }
    // 只有回到音阶模式才算临时展开放松；若切去了其他基础模式，按普通模式切换锚定。
    if target.base_mode == yinhe_types::ScaleViewMode::Scale
        && target.mode == yinhe_types::ScaleViewMode::Scale
        && let Some(snap) = target.expand_restore.take()
    {
        if view.layout.working != target.working || view.layout.mode != target.mode {
            let unchanged = (view.key_height - snap.expanded_key_height).abs() < 0.001
                && (view.cross_scroll_val() - snap.expanded_cross_scroll).abs() < 0.001;
            if unchanged {
                let next =
                    yinhe_types::PitchLayout::new(view.layout.count, target.working, target.mode);
                view.apply_layout(next, None);
                view.key_height = snap.before_key_height;
                *view.cross_scroll() = snap.before_cross_scroll;
                view.clamp_cross_scroll(view.viewport_h);
            } else {
                let anchor = pointer_cross_anchor(ui, content_rect, view);
                view.set_scale_layout(target.working, target.mode, anchor);
            }
        }
        return;
    }
    target.expand_restore.take();
    if view.layout.working != target.working || view.layout.mode != target.mode {
        let anchor = pointer_cross_anchor(ui, content_rect, view);
        view.set_scale_layout(target.working, target.mode, anchor);
    }
}

/// 测试用生产布局动画适配：由视图层持有对 `app::layout` 测试夹具的委托，
/// 避免共享渐进模块的测试直接引用业务布局模块（架构边界）。
#[cfg(test)]
pub(crate) mod production_ar_test {
    pub(crate) struct Frame {
        pub piano_content_rect: egui::Rect,
        pub capacity_rect: egui::Rect,
        pub heights: [f32; 3],
        pub gaps: [f32; 2],
    }

    pub(crate) fn target_heights(
        total_h: f32,
        flags: (bool, bool, bool),
        arr_split: f32,
        mixer: f32,
    ) -> ([f32; 3], [f32; 2]) {
        crate::app::layout::test_island_target_heights(total_h, flags, arr_split, mixer)
    }

    pub(crate) fn transition_frame(
        remaining: egui::Rect,
        from_heights: [f32; 3],
        from_gaps: [f32; 2],
        to_flags: (bool, bool, bool),
        arr_split: f32,
        mixer: f32,
        t: f32,
    ) -> Frame {
        let frame = crate::app::layout::test_island_transition_frame(
            remaining,
            from_heights,
            from_gaps,
            to_flags,
            arr_split,
            mixer,
            t,
        );
        Frame {
            piano_content_rect: frame.piano_content_rect,
            capacity_rect: frame.capacity_rect,
            heights: frame.heights,
            gaps: frame.gaps,
        }
    }
}

#[cfg(test)]
mod task_preview_gate_tests {
    use super::task_preview_allowed;

    #[test]
    fn task_preview_yields_to_any_interaction_preview() {
        assert!(task_preview_allowed(false, false));
        assert!(!task_preview_allowed(true, false), "手势 ghost 优先");
        assert!(!task_preview_allowed(false, true), "手势隐藏原件时优先");
        assert!(!task_preview_allowed(true, true));
    }
}
