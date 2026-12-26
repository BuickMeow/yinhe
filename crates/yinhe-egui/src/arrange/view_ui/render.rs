use eframe::egui;

use yinhe_types::{ArRowLayout, ArrangementView, HiddenFilter, HiddenNotes};
use yinhe_wgpu::{
    InstanceRenderer, SUMMARY_BLOCK_TICKS, build_ghost_notes, layer_cache_key, plan_arr_window,
    select_summary_level,
};

use super::types::GhostNote;

/// 绘制轨道条纹背景。
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_track_lanes(
    painter: &egui::Painter,
    rect: egui::Rect,
    view: &ArrangementView,
    row_layout: &ArRowLayout,
    track_visible: &[bool],
    first_row: usize,
    last_row: usize,
    lh: f32,
    scroll_y: f64,
) {
    painter.rect_filled(rect, 0.0, crate::theme::canvas_bg());
    let lb_w = view.base.left_panel_width;
    let w = rect.width();
    for row in first_row..last_row {
        let Some(hit) = row_layout.row_hit(row) else {
            continue;
        };
        let track = hit.track();
        if !track_visible.get(track).copied().unwrap_or(true) {
            continue;
        }
        if row % 2 != 0 {
            continue;
        }
        let row_h = row_layout.row_height(row, lh);
        if row_h <= 0.0 {
            continue;
        }
        let y = (f64::from(rect.min.y) + f64::from(row_layout.row_y(row, lh)) - scroll_y) as f32;
        let col = crate::theme::canvas_stripe();
        painter.rect_filled(
            egui::Rect::from_min_size(
                egui::pos2(rect.min.x + lb_w, y),
                egui::vec2(w - lb_w, row_h),
            ),
            0.0,
            col,
        );
    }
}

/// 绘制网格线（egui 层，替代原 wgpu grid layer）。
pub(crate) fn draw_grid(
    painter: &egui::Painter,
    rect: egui::Rect,
    view: &ArrangementView,
    row_layout: &ArRowLayout,
    data: &crate::arrange::ArrangeData<'_>,
) {
    let Some(midi) = data.midi else {
        return;
    };
    let Some(tpb) = midi.ticks_per_beat() else {
        return;
    };
    let (def_num, def_den) = midi.time_sig_default();
    let sig_events = midi.time_sig_events();
    let grid_rect = egui::Rect::from_min_max(
        egui::pos2(rect.min.x + view.base.left_panel_width, rect.min.y),
        rect.max,
    );
    // 避免未使用警告：row_layout 仅用于保持签名一致，实际网格与行无关
    let _ = row_layout;
    crate::widgets::grid_lines::paint_grid_lines(
        painter,
        grid_rect,
        &view.base,
        tpb,
        def_num,
        def_den,
        sig_events,
        &crate::widgets::grid_lines::GridColors::from_theme(),
        yinhe_types::Orientation::Horizontal,
    );
}

const EMPTY_GHOST_LAYER_KEY: u64 = 0x4E57_0000_0000_0002;

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ArNoteLayerPrep {
    pub rebuilt: bool,
    /// 整个 upload_note_layers（窗口规划 + 构建 + GPU 写入）。
    pub total_ms: f64,
    /// 仅实例构建闭包墙钟耗时（含并行构建）。
    pub build_ms: f64,
    pub build: yinhe_wgpu::ArrNoteBuildStats,
}

/// AR 音符层的真实构建参数缓存键：只编码实际影响实例输出的
/// 摘要档位、合并间距、窗口边界、轨道范围与数据版本，不再直接放入
/// 原始 ppu 浮点值，避免同一输出参数下的微小倍率抖动触发整层重建。
fn arr_note_layer_key(
    view: &ArrangementView,
    hidden_notes: &HiddenNotes,
    win_lo: f64,
    win_hi: f64,
    track_range: (usize, usize),
    tv_hash: u64,
    revision: u64,
) -> u64 {
    let ppu = view.base.pixels_per_tick as f32;
    let summary_block = if hidden_notes.is_empty_hidden() {
        select_summary_level(ppu)
            .map(|level| u64::from(SUMMARY_BLOCK_TICKS[level]))
            .unwrap_or(0)
    } else {
        0
    };
    let merge_gap_ticks = u64::from((1.0 / ppu).ceil() as u32);
    layer_cache_key(&[
        win_lo.to_bits(),
        win_hi.to_bits(),
        summary_block,
        merge_gap_ticks,
        track_range.0 as u64,
        track_range.1 as u64,
        tv_hash,
        revision,
        hidden_notes.hidden_count(),
    ])
}

/// 上传音符层与 ghost 层，并返回 AR CPU 准备耗时分解。
#[allow(clippy::too_many_arguments)]
pub(crate) fn upload_note_layers(
    renderer: &mut InstanceRenderer,
    view: &ArrangementView,
    row_layout: &ArRowLayout,
    data: &crate::arrange::ArrangeData<'_>,
    hidden_notes: &HiddenNotes,
    ghost_notes: &mut [GhostNote],
    w: f32,
    h: f32,
    tv_hash: u64,
    revision: u64,
    track_range: (usize, usize),
) -> ArNoteLayerPrep {
    let _ = h;
    let _ = row_layout;
    let total_start = std::time::Instant::now();
    // 音符实例是 tick 空间数据：缓存键用对齐并留半屏余量的稳定预取窗口，
    // 不再把随亚像素滚动抖动的可见 tick 边界放进键里。窗口内滚动只改
    // uniforms，不重建整层；跨窗口才重新扫描并上传。
    let (win_lo, win_hi) = plan_arr_window(view, w);
    let notes_key = arr_note_layer_key(
        view,
        hidden_notes,
        win_lo,
        win_hi,
        track_range,
        tv_hash,
        revision,
    );
    let mut build = yinhe_wgpu::ArrNoteBuildStats::default();
    let mut build_ms = 0.0;
    #[cfg(feature = "tracy")]
    let note_upload_started = std::time::Instant::now();
    let rebuilt = renderer.upload_note_layer(0, notes_key, |out| {
        #[cfg(feature = "tracy")]
        let _build_span = tracy_client::span!("AR::NoteBuild");
        if let Some(midi) = data.midi {
            let t = std::time::Instant::now();
            build = yinhe_wgpu::build_arr_notes_culled_in_window_timed(
                out,
                midi,
                view,
                win_lo,
                win_hi,
                track_range,
                data.track_visible,
                hidden_notes,
            );
            build_ms = t.elapsed().as_secs_f64() * 1000.0;
        }
    });
    // ghost 非空时每帧重建（拖动预览变化快）；为空时用稳定非零键跳过空层
    // 重复上传，同时在从非空变为空的当帧仍会覆盖清零旧 ghost。
    let ghost_key = if ghost_notes.is_empty() {
        crate::arrange::view_ui::render::EMPTY_GHOST_LAYER_KEY
    } else {
        0
    };
    #[cfg(feature = "tracy")]
    let note_upload_call_ms = note_upload_started.elapsed().as_secs_f64() * 1000.0;
    #[cfg(feature = "tracy")]
    let ghost_upload_started = std::time::Instant::now();
    renderer.upload_note_layer(1, ghost_key, |out| {
        build_ghost_notes(out, ghost_notes, w, view, track_range, data.track_visible);
    });
    #[cfg(feature = "tracy")]
    let ghost_upload_ms = ghost_upload_started.elapsed().as_secs_f64() * 1000.0;
    let total_ms = total_start.elapsed().as_secs_f64() * 1000.0;
    #[cfg(feature = "tracy")]
    {
        tracy_client::plot!("AR note build wall ms", build_ms);
        tracy_client::plot!(
            "AR note upload ms",
            (note_upload_call_ms - build_ms).max(0.0)
        );
        tracy_client::plot!("AR note rebuilt", f64::from(rebuilt));
        tracy_client::plot!("AR ghost upload ms", ghost_upload_ms);
        tracy_client::plot!("AR note layer total ms", total_ms);
    }
    ArNoteLayerPrep {
        rebuilt,
        total_ms,
        build_ms,
        build,
    }
}

/// MIDI Clip 标题栏高度（px）。绘制与命中测试共用。
pub(crate) const MIDI_CLIP_HEADER_H: f32 = 10.0;

/// 绘制 MIDI Clip v1 的背景块（在 GPU 音符层之前，音符始终覆盖其上）。
///
/// 只画主音轨行；自动化子行不画 Clip 背景。拖动中的 Clip 用目标区间
/// 直接绘制（实时预览），不等到松手才刷新。
pub(crate) fn draw_midi_clips(
    painter: &egui::Painter,
    rect: egui::Rect,
    view: &ArrangementView,
    row_layout: &ArRowLayout,
    data: &crate::arrange::ArrangeData<'_>,
    preview: Option<super::midi_clip_edit::DragPreview>,
) {
    if !data.clip_enabled {
        return;
    }
    let lh = view.lane_height();
    let scroll_y = view.base.scroll_y;
    let (lo, hi) = view.visible_tick_range(rect.width());
    let lo = lo.max(0.0) as u32;
    let hi = hi.max(0.0) as u32;
    if lo >= hi {
        return;
    }
    for (track_idx, track) in data.tracks.iter().enumerate() {
        if track.kind != yinhe_core::TrackKind::Midi || track.clips.is_empty() {
            continue;
        }
        if !data.track_visible.get(track_idx).copied().unwrap_or(true) {
            continue;
        }
        let y_top = (f64::from(rect.min.y) + f64::from(row_layout.track_y(track_idx, lh))
            - scroll_y) as f32;
        if y_top >= rect.max.y || y_top + lh <= rect.min.y {
            continue;
        }
        let tc = data
            .track_colors
            .get(track_idx)
            .copied()
            .unwrap_or(yinhe_core::DEFAULT_TRACK_COLOR);
        let base = rgb(tc);
        let band = egui::Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 28);
        let header = egui::Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 96);
        let header_h = MIDI_CLIP_HEADER_H.min(lh - 2.0).max(0.0);
        let preview_here = preview.filter(|p| p.track as usize == track_idx);

        if let Some(p) = preview_here {
            // 预览期间遍历整轨：Clip 可能被移到当前可视区间之外。
            for clip in &track.clips {
                let (start, end) = if clip.id == p.id {
                    (p.start_tick, p.end_tick)
                } else {
                    (clip.start_tick, clip.end_tick)
                };
                draw_clip_block(
                    painter, rect, view, y_top, lh, header_h, band, header, clip, start, end,
                );
            }
        } else {
            for clip in yinhe_core::clips_in_range(&track.clips, lo, hi) {
                draw_clip_block(
                    painter,
                    rect,
                    view,
                    y_top,
                    lh,
                    header_h,
                    band,
                    header,
                    clip,
                    clip.start_tick,
                    clip.end_tick,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_clip_block(
    painter: &egui::Painter,
    rect: egui::Rect,
    view: &ArrangementView,
    y_top: f32,
    lh: f32,
    header_h: f32,
    band: egui::Color32,
    header: egui::Color32,
    clip: &yinhe_core::Clip,
    start_tick: u32,
    end_tick: u32,
) {
    let x0 = rect.min.x + view.tick_to_x(start_tick as f64);
    let x1 = rect.min.x + view.tick_to_x(end_tick as f64);
    let x0 = x0.clamp(rect.min.x, rect.max.x);
    let x1 = x1.clamp(rect.min.x, rect.max.x);
    if x1 - x0 < 2.0 {
        return;
    }
    // 贴满音轨行，不留上下缝（用户要求 Clip 与音轨边界贴合）。
    let body = egui::Rect::from_min_max(egui::pos2(x0, y_top), egui::pos2(x1, y_top + lh));
    painter.rect_filled(body, 2.0, band);
    if header_h > 0.0 {
        let head =
            egui::Rect::from_min_max(body.min, egui::pos2(body.max.x, body.min.y + header_h));
        painter.rect_filled(head, 2.0, header);
    }
    if body.width() > 40.0 && header_h >= 8.0 {
        painter.text(
            egui::pos2(body.min.x + 4.0, body.min.y + header_h * 0.5),
            egui::Align2::LEFT_CENTER,
            clip.display_name(),
            egui::FontId::proportional(crate::theme::SMALL_LABEL_FONT),
            crate::theme::contrast_fg(),
        );
    }
}

/// 绘制 AR 中的永久 MIRINAE 区域对象：按轨道行画占用范围带、首锚点标记与
/// 选中高亮；拖动中的区域按预览位移偏移（原对象仍保留投影）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_regions(
    painter: &egui::Painter,
    rect: egui::Rect,
    view: &ArrangementView,
    row_layout: &ArRowLayout,
    data: &crate::arrange::ArrangeData<'_>,
    selected: &yinhe_core::Selection,
    preview: Option<(i64, i32)>,
) {
    let Some(model) = data.model else {
        return;
    };
    let lh = view.lane_height();
    let scroll_y = view.base.scroll_y;
    let accent = crate::theme::accent();
    for region in model.regions.values() {
        let track_idx = region.track as usize;
        if model
            .tracks
            .get(track_idx)
            .is_none_or(|t| t.kind != yinhe_core::TrackKind::Midi)
            || !data.track_visible.get(track_idx).copied().unwrap_or(true)
        {
            continue;
        }
        let Some((min_t, max_t, _, _)) = region.geometry.rough_bounds() else {
            continue;
        };
        if !min_t.is_finite() || !max_t.is_finite() {
            continue;
        }
        let is_selected = selected.region_members_contains(region.id);
        let (dt, dtr) = if is_selected {
            preview.unwrap_or((0, 0))
        } else {
            (0, 0)
        };
        let target_track = (region.track as i64 + i64::from(dtr))
            .clamp(0, data.num_tracks.saturating_sub(1) as i64) as usize;
        let y_top = (f64::from(rect.min.y) + f64::from(row_layout.track_y(target_track, lh))
            - scroll_y) as f32;
        if y_top >= rect.max.y || y_top + lh <= rect.min.y {
            continue;
        }
        let x0 = rect.min.x + view.tick_to_x(min_t + dt as f64);
        let x1 = rect.min.x + view.tick_to_x(max_t + dt as f64);
        if x1 < rect.min.x || x0 > rect.max.x {
            continue;
        }
        let color = data
            .track_colors
            .get(track_idx)
            .copied()
            .map(rgb)
            .unwrap_or(accent);
        let fill_alpha = if is_selected { 64 } else { 28 };
        let r = egui::Rect::from_min_max(
            egui::pos2(x0, y_top + 2.0),
            egui::pos2(x1.max(x0 + 2.0), y_top + lh - 2.0),
        );
        let fill =
            egui::Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), fill_alpha);
        painter.rect_filled(r, 2.0, fill);
        let stroke = if is_selected {
            egui::Stroke::new(2.0, accent)
        } else {
            egui::Stroke::new(1.0, color.gamma_multiply(0.75))
        };
        painter.rect_stroke(r, 2.0, stroke, egui::StrokeKind::Inside);
        // 首锚点位置标记（AR 框选按起点 tick 判定，视觉提示起点）。
        if let Some((start_tick, _)) = region.geometry.start_point() {
            let sx = rect.min.x + view.tick_to_x(start_tick + dt as f64);
            if sx >= rect.min.x && sx <= rect.max.x {
                painter.line_segment(
                    [egui::pos2(sx, r.min.y), egui::pos2(sx, r.max.y)],
                    egui::Stroke::new(if is_selected { 2.0 } else { 1.0 }, stroke.color),
                );
            }
        }
    }
}

/// 绘制音频轨道片段：块背景 + 波形 + 淡入淡出斜线 + 素材名 + 选中高亮。
///
/// 在 GPU 音符层贴图之后调用（音频轨没有音符，不与音符层冲突）。
pub(crate) fn draw_audio_clips(
    painter: &egui::Painter,
    rect: egui::Rect,
    view: &ArrangementView,
    row_layout: &ArRowLayout,
    data: &crate::arrange::ArrangeData<'_>,
    selected: &std::collections::HashSet<(u16, u32)>,
) {
    let lh = view.lane_height();
    let scroll_y = view.base.scroll_y;
    for (track_idx, track) in data.tracks.iter().enumerate() {
        if track.kind != yinhe_core::TrackKind::Audio || track.audio_clips.is_empty() {
            continue;
        }
        if !data.track_visible.get(track_idx).copied().unwrap_or(true) {
            continue;
        }
        let y_top = (f64::from(rect.min.y) + f64::from(row_layout.track_y(track_idx, lh))
            - scroll_y) as f32;
        let h = row_layout.track_height(track_idx, lh);
        if y_top >= rect.max.y || y_top + h <= rect.min.y {
            continue;
        }
        let tc = data
            .track_colors
            .get(track_idx)
            .copied()
            .unwrap_or(yinhe_core::DEFAULT_TRACK_COLOR);
        let track_color = rgb(tc);
        for (ci, clip) in track.audio_clips.iter().enumerate() {
            if clip.duration_seconds <= 0.0 {
                continue;
            }
            let start_tick = data.tempo_map.tick_at_time(clip.start_seconds.max(0.0));
            let end_tick = data.tempo_map.tick_at_time(clip.end_seconds().max(0.0));
            let x0 = rect.min.x + view.tick_to_x(start_tick);
            let x1 = rect.min.x + view.tick_to_x(end_tick);
            if x1 < rect.min.x || x0 > rect.max.x {
                continue;
            }
            // 最小 2px 可见宽度（极窄片段仍可点选）。
            let r = egui::Rect::from_min_max(
                egui::pos2(x0, y_top + 1.0),
                egui::pos2(x1.max(x0 + 2.0), y_top + h - 1.0),
            );
            let selected_this = selected.contains(&(track_idx as u16, clip.id));
            let fill = egui::Color32::from_rgba_unmultiplied(
                track_color.r(),
                track_color.g(),
                track_color.b(),
                if selected_this { 150 } else { 96 },
            );
            painter.rect_filled(r, 2.0, fill);
            let stroke = if selected_this {
                egui::Stroke::new(2.0, crate::theme::contrast_fg())
            } else {
                egui::Stroke::new(1.0, track_color.gamma_multiply(1.2))
            };
            painter.rect_stroke(r, 2.0, stroke, egui::StrokeKind::Inside);

            // 淡入淡出（自身 + 自动交叉淡化）先算好：波形与斜线共用同一份，
            // 波形幅度也按 clip_fade_gain 收缩，和引擎听到的一致。
            let (fade_in, fade_out) = yinhe_audio::effective_fades(&track.audio_clips, ci);

            // 波形（可见部分）。
            draw_clip_waveform(
                painter,
                rect,
                r,
                x0,
                x1,
                clip,
                data.audio_library,
                track_color,
                fade_in,
                fade_out,
            );
            let fade_stroke = egui::Stroke::new(1.0, track_color.gamma_multiply(1.6));
            if fade_in > 0.0 {
                let fx = r.min.x + (fade_in / clip.duration_seconds) as f32 * r.width();
                painter.line_segment(
                    [egui::pos2(r.min.x, r.max.y), egui::pos2(fx, r.min.y)],
                    fade_stroke,
                );
            }
            if fade_out > 0.0 {
                let fx = r.max.x - (fade_out / clip.duration_seconds) as f32 * r.width();
                painter.line_segment(
                    [egui::pos2(fx, r.min.y), egui::pos2(r.max.x, r.max.y)],
                    fade_stroke,
                );
            }

            // 素材名（宽度足够时）。
            if r.width() > 40.0 && r.height() > 14.0 {
                let name = data
                    .audio_sources
                    .iter()
                    .find(|s| s.uuid == clip.source)
                    .map(|s| s.name.as_str())
                    .unwrap_or("");
                let text_rect = r.shrink2(egui::vec2(4.0, 2.0));
                painter.text(
                    text_rect.min,
                    egui::Align2::LEFT_TOP,
                    name,
                    egui::FontId::new(
                        crate::theme::SMALL_FONT.min(r.height() - 4.0),
                        egui::FontFamily::Proportional,
                    ),
                    crate::theme::contrast_fg(),
                );
            }
            // 解码中占位。
            if data.audio_library.get(&clip.source).is_none()
                && r.width() > 40.0
                && data.audio_library.is_pending(&clip.source)
            {
                painter.text(
                    r.center(),
                    egui::Align2::CENTER_CENTER,
                    rust_i18n::t!("arrange.audio_decoding"),
                    egui::FontId::new(
                        crate::theme::SMALL_FONT.min(r.height() - 4.0),
                        egui::FontFamily::Proportional,
                    ),
                    crate::theme::text_muted(),
                );
            }
        }
    }
}

/// 片段波形：按可见像素逐列取峰值金字塔的 (min, max) 画竖线。
#[allow(clippy::too_many_arguments)] // 绘制上下文透传
pub(crate) fn draw_clip_waveform(
    painter: &egui::Painter,
    rect: egui::Rect,
    r: egui::Rect,
    x0: f32,
    x1: f32,
    clip: &yinhe_core::AudioClip,
    library: &crate::app::audio_library::AudioLibrary,
    color: egui::Color32,
    fade_in: f64,
    fade_out: f64,
) {
    let Some(decoded) = library.get(&clip.source) else {
        return;
    };
    if decoded.frames == 0 || x1 <= x0 {
        return;
    }
    let sr = decoded.sample_rate as f64;
    if sr <= 0.0 {
        return;
    }
    let vis_x0 = r.min.x.max(rect.min.x);
    let vis_x1 = r.max.x.min(rect.max.x);
    if vis_x1 <= vis_x0 {
        return;
    }
    let mid = r.center().y;
    let amp = (r.height() * 0.5 - 2.0).max(1.0);
    let frames_per_px = (clip.source_span_seconds() * sr) / (x1 - x0) as f64;
    let level = decoded.peaks.level_for(frames_per_px);
    let bucket_frames = decoded.peaks.bucket_frames(level).max(1) as f64;
    let stroke = egui::Stroke::new(1.0, color.gamma_multiply(1.8));
    let mut shapes: Vec<egui::Shape> =
        Vec::with_capacity(((vis_x1 - vis_x0) as usize).saturating_add(2));
    let mut px = vis_x0.floor();
    while px <= vis_x1 {
        // 该像素列在片段内的归一化位置 → 素材内秒（考虑 offset/反向）。
        let frac = ((px - x0) / (x1 - x0)).clamp(0.0, 1.0) as f64;
        let t_in_clip = frac * clip.duration_seconds;
        let legacy_src = if clip.reversed {
            clip.offset_seconds + (clip.duration_seconds - t_in_clip)
        } else {
            clip.offset_seconds + t_in_clip
        };
        let src_t = clip
            .source_seconds_at_progress(frac, clip.reversed)
            .unwrap_or(legacy_src);
        let gain = yinhe_core::clip_fade_gain(t_in_clip, clip.duration_seconds, fade_in, fade_out);
        let frame = (src_t * sr).max(0.0);
        let bucket = (frame / bucket_frames) as usize;
        let (mn, mx) = decoded.peaks.bucket(level, bucket);
        let y0 = mid - mx.clamp(-1.0, 1.0) * gain * amp;
        let y1 = mid - mn.clamp(-1.0, 1.0) * gain * amp;
        shapes.push(egui::Shape::line_segment(
            [egui::pos2(px, y0), egui::pos2(px, y1)],
            stroke,
        ));
        px += 1.0;
    }
    painter.extend(shapes);
}

/// RGBA f32（0..1）→ Color32（不透明）。
pub(crate) fn rgb(c: [f32; 4]) -> egui::Color32 {
    egui::Color32::from_rgb(
        (c[0].clamp(0.0, 1.0) * 255.0) as u8,
        (c[1].clamp(0.0, 1.0) * 255.0) as u8,
        (c[2].clamp(0.0, 1.0) * 255.0) as u8,
    )
}

/// 轨道 AR 折叠音轨的自动化预览收集：未展开音轨把该轨每条 lane 以全行高、
/// 无锚点、半透明叠加（curve 层先于 note 层绘制，音符始终覆盖其上，不喧宾夺主）。
/// 多条 lane 共享同一 y_top 互相重叠。纯展示，交互只在展开时可用。
pub(crate) fn collect_folded_previews<'a>(
    row_layout: &ArRowLayout,
    data: &crate::arrange::ArrangeData<'a>,
    scroll_y: f64,
    h: f32,
    lh: f32,
) -> Vec<yinhe_wgpu::ArrAutomationLane<'a>> {
    let mut folded = Vec::new();
    let (first_track, last_track) = row_layout.visible_track_range(scroll_y as f32, h, lh);
    let conductor = data.conductor_track_idx;
    for track in first_track..last_track.min(data.tracks.len()) {
        if row_layout.lane_count(track) != 0
            || !data.track_visible.get(track).copied().unwrap_or(true)
        {
            continue;
        }
        let y_top = (f64::from(row_layout.track_y(track, lh)) - scroll_y) as f32;
        if conductor == Some(track as u16) {
            // Master 主行折叠时显示 Tempo 自动化的半透明竖线；
            // 垂直最大值与展开 lane 一致（本工程 tempo 事件最大 BPM）。
            if data.tempo_lane.events.is_empty() {
                continue;
            }
            folded.push(yinhe_wgpu::ArrAutomationLane {
                lane: data.tempo_lane,
                y_top,
                height: lh,
                max_val: crate::arrange::am_lanes::lane_max_val(data.tempo_lane),
                selection: yinhe_types::AnchorSelection::None,
                skip_ticks: &[],
                show_anchors: false,
                translucent: true,
            });
            continue;
        }
        let Some(tr) = data.tracks.get(track) else {
            continue;
        };
        if tr.automation_lanes.is_empty() {
            continue;
        }
        for lane in &tr.automation_lanes {
            folded.push(yinhe_wgpu::ArrAutomationLane {
                lane,
                y_top,
                height: lh,
                max_val: crate::arrange::am_lanes::lane_max_val(lane),
                selection: yinhe_types::AnchorSelection::None,
                skip_ticks: &[],
                show_anchors: false,
                translucent: true,
            });
        }
    }
    folded
}

/// 准备自动化曲线渲染层（layer 2 数据 + layer 3 ghost）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_automation(
    renderer: &mut InstanceRenderer,
    view: &ArrangementView,
    data: &crate::arrange::ArrangeData<'_>,
    edit: &crate::arrange::ArrangeEdit<'_>,
    am_rows: &[crate::arrange::am_lanes::AmRowRef],
    folded: &[yinhe_wgpu::ArrAutomationLane<'_>],
    am_ghost: Option<(yinhe_wgpu::AutomationGhost, f32, f32, f32)>,
    w: f32,
    h: f32,
    vh: u64,
    wh: u64,
    tv_hash: u64,
    offsets_hash: u64,
    revision: u64,
    active_tool: crate::widgets::tools_panel::Tool,
) {
    use crate::widgets::tools_panel::Tool;
    let show_anchors = matches!(
        active_tool,
        Tool::Pencil | Tool::Select | Tool::SelectVertical
    );
    let scroll_y = view.base.scroll_y;
    let mut am_render: Vec<yinhe_wgpu::ArrAutomationLane<'_>> = Vec::new();
    for r in am_rows {
        let (lane, track) = match r.sub {
            Some(sub) => match data
                .tracks
                .get(r.track)
                .and_then(|t| t.automation_lanes.get(sub))
            {
                Some(l) => (l, r.track as u16),
                None => continue,
            },
            None => (data.tempo_lane, r.track as u16),
        };
        let key = (track, lane.target.clone());
        let selection = edit
            .arr_am_views
            .get(&key)
            .map(|v| v.anchor_selection())
            .unwrap_or(yinhe_types::AnchorSelection::None);
        am_render.push(yinhe_wgpu::ArrAutomationLane {
            lane,
            y_top: (f64::from(r.y_top) - scroll_y) as f32,
            height: r.height,
            max_val: crate::arrange::am_lanes::lane_max_val(lane),
            selection,
            skip_ticks: &[],
            show_anchors,
            translucent: false,
        });
    }
    // 折叠预览（调用方收集：轨道 AR 按轨、通道 AR 按通道）。
    am_render.extend(folded.iter().copied());
    let am_key = layer_cache_key(&[vh, wh, tv_hash, offsets_hash, show_anchors as u64, revision]);
    yinhe_wgpu::prepare_arr_automation(
        renderer,
        w,
        h,
        &view.base,
        &am_render,
        data.track_visible,
        data.track_colors,
        show_anchors,
        yinhe_wgpu::ANCHOR_SCALE_DESKTOP,
        am_ghost,
        am_key,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_types::NoteSource;

    #[test]
    fn master_folded_preview_draws_tempo_stems_with_max_bpm() {
        let doc = yinhe_test_helpers::make_test_document();
        let model = &doc.data.model;
        let num_tracks = model.tracks.len();
        let quantize = yinhe_editor_core::quantize::QuantizePreset::Fraction(1, 4);
        let library = crate::app::audio_library::AudioLibrary::default();
        let (def_num, def_den) = model.tempo_map.time_sig_default;
        let data = crate::arrange::ArrangeData {
            midi: Some(&**model as &dyn NoteSource),
            model: Some(model),
            track_visible: &doc.edit.track_visible,
            track_locked: &doc.edit.track_locked,
            track_colors: &doc.edit.track_cache.colors,
            track_info: &doc.edit.track_cache.info,
            quantize,
            ppq: model.meta.ppq,
            bar_line_data: None,
            total_ticks: 10000.0,
            num_tracks,
            tracks: &model.tracks,
            tempo_lane: &model.conductor.tempo,
            track_mixer_lanes: &[],
            conductor_track_idx: doc.edit.track_cache.conductor_idx,
            tempo_map: &model.tempo_map,
            audio_library: &library,
            audio_sources: &model.audio_sources,
            clip_enabled: false,
        };
        let _ = (def_num, def_den);

        // 折叠：Master 主行显示一条半透明 Tempo 竖线预览，最大值取工程最大 BPM 140。
        let collapsed = ArRowLayout::new(vec![0u32; num_tracks]);
        let folded = collect_folded_previews(&collapsed, &data, 0.0, 800.0, 40.0);
        let tempo = folded
            .iter()
            .find(|l| l.lane.target == yinhe_types::AutomationTarget::Tempo)
            .expect("折叠的 Master 主行应有 Tempo 半透明预览");
        assert!(tempo.translucent);
        assert!(
            (tempo.max_val - 140.0).abs() < 1e-3,
            "max={}",
            tempo.max_val
        );

        // 展开：子行自己画完整曲线，不在主行叠加折叠预览。
        let mut counts = vec![0u32; num_tracks];
        counts[0] = 1;
        let expanded = ArRowLayout::new(counts);
        let folded = collect_folded_previews(&expanded, &data, 0.0, 800.0, 40.0);
        assert!(
            folded
                .iter()
                .all(|l| l.lane.target != yinhe_types::AutomationTarget::Tempo),
            "展开后不应再有 Master 折叠 Tempo 预览"
        );
    }
    #[test]
    fn arr_note_layer_key_uses_builder_params_not_raw_ppu_bits() {
        let view = ArrangementView::default();
        let hidden = HiddenNotes::default();
        let key =
            |v: &ArrangementView| arr_note_layer_key(v, &hidden, 0.0, 100_000.0, (2, 30), 17, 9);
        let base_key = key(&view);
        let mut jitter = view.clone();
        // 微小 ppu 抖动不改变 LOD block 与 ceil(1/ppu)，不得改变缓存键。
        jitter.base.pixels_per_tick *= 1.000_001;
        assert_eq!(key(&jitter), base_key);

        let mut gap_changed = view.clone();
        gap_changed.base.pixels_per_tick = 0.076; // ceil(1/0.08)=13 → ceil(1/0.076)=14
        assert_ne!(key(&gap_changed), base_key);

        let mut lod_changed = view.clone();
        lod_changed.base.pixels_per_tick = 0.06; // 摘要档 16 → 64 ticks
        assert_ne!(key(&lod_changed), base_key);

        let mut no_hidden = view.clone();
        let mut hidden_notes = HiddenNotes::default();
        hidden_notes.insert(1, 60);
        assert_ne!(
            arr_note_layer_key(&no_hidden, &hidden_notes, 0.0, 100_000.0, (2, 30), 17, 9),
            base_key
        );
        no_hidden.base.pixels_per_tick = 0.010_03;
        let mut jitter_hidden = no_hidden.clone();
        jitter_hidden.base.pixels_per_tick *= 1.000_001;
        assert_eq!(
            arr_note_layer_key(
                &jitter_hidden,
                &hidden_notes,
                0.0,
                100_000.0,
                (2, 30),
                17,
                9
            ),
            arr_note_layer_key(&no_hidden, &hidden_notes, 0.0, 100_000.0, (2, 30), 17, 9)
        );
    }
}
