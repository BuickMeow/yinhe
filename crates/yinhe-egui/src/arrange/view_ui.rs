pub(crate) mod audio_edit;
mod interaction;
mod midi_clip_edit;
pub(crate) mod render;
pub(crate) mod types;

/// 音频片段编辑命令（arrange.rs 应用 + undo 用）。
pub(crate) use audio_edit::AudioEditCmd;
pub(crate) use midi_clip_edit::ClipEditCmd;

use eframe::egui;

use yinhe_types::{ArRowLayout, ArrangementView};
use yinhe_wgpu::{InstanceRenderer, MAX_TRACKS, Uniforms};

use crate::render_context::RenderContext;
use crate::widgets::tools_panel::Tool;

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut egui::Ui,
    available: egui::Vec2,
    renderer: &mut InstanceRenderer,
    render_ctx: &mut RenderContext,
    scheduler: &mut super::ArrScheduler,
    paint_budget: &mut crate::paint_budget::SharedFrameBudget,
    view: &mut ArrangementView,
    row_layout: &ArRowLayout,
    data: super::ArrangeData<'_>,
    edit: &mut super::ArrangeEdit<'_>,
    cfg: &mut super::ArrangeViewCfg<'_>,
) {
    #[cfg(feature = "tracy")]
    let _ar_show_span = tracy_client::span!("AR::Show");
    let _arrange_total_start = if yinhe_memtrace::perf_probe::enabled() {
        Some(std::time::Instant::now())
    } else {
        None
    };
    let full_rect = ui.max_rect();
    let lp = view.base.left_panel_width;
    let music_rect = egui::Rect::from_min_max(
        egui::pos2(full_rect.min.x + lp, full_rect.min.y),
        full_rect.max,
    );
    ui.set_clip_rect(ui.clip_rect().intersect(music_rect));
    let (resp, painter) = ui.allocate_painter(available, egui::Sense::hover());
    let rect = resp.rect;
    let ppp = ui.ctx().pixels_per_point();
    let w = rect.width() as u32;
    let h = rect.height() as u32;
    let pw = (w as f32 * ppp) as u32;
    let ph = (h as f32 * ppp) as u32;
    if w == 0 || h == 0 {
        return;
    }
    render_ctx.ensure_size(pw, ph);
    view.clamp_scroll(
        w as f32,
        h as f32,
        data.total_ticks,
        row_layout.total_rows() + 1,
    );
    let follow_active =
        cfg.is_playing && *cfg.follow_mode != crate::view_interaction::FollowMode::None;
    if !follow_active {
        view.base.follow_target = None;
        view.base.follow_anim_elapsed = 0.0;
    } else if let Some(ct) = *edit.cursor_tick {
        let dt = ui.input(|i| i.stable_dt).max(1e-4);
        use crate::view_interaction::FollowMode;
        if *cfg.follow_mode == FollowMode::Centered || *cfg.follow_mode == FollowMode::Continuous {
            if let Some(t) = crate::view_interaction::compute_follow_scroll(
                ct,
                view.base.pixels_per_tick,
                f64::from(w),
                f64::from(lp),
                *cfg.follow_mode,
                0.0,
                view.base.scroll_x,
            ) {
                view.base.scroll_x = t;
                view.clamp_scroll(
                    w as f32,
                    h as f32,
                    data.total_ticks,
                    row_layout.total_rows() + 1,
                );
                view.base.follow_target = None;
                view.base.follow_anim_elapsed = 0.0;
            }
        } else if *cfg.follow_mode == FollowMode::Page {
            if let Some(t) = crate::view_interaction::compute_follow_scroll(
                ct,
                view.base.pixels_per_tick,
                f64::from(w),
                f64::from(lp),
                *cfg.follow_mode,
                0.0,
                view.base.scroll_x,
            ) {
                let need_restart = view.base.follow_target != Some(t);
                if need_restart {
                    view.base.follow_anim_start = view.base.scroll_x;
                    view.base.follow_anim_elapsed = 0.0;
                    view.base.follow_target = Some(t);
                }
            }
            if let Some(target) = view.base.follow_target {
                view.base.follow_anim_elapsed += dt;
                view.base.scroll_x = crate::view_interaction::follow_page_lerp(
                    view.base.follow_anim_start,
                    target,
                    f64::from(view.base.follow_anim_elapsed),
                    f64::from(crate::view_interaction::FOLLOW_PAGE_DURATION),
                );
                view.clamp_scroll(
                    w as f32,
                    h as f32,
                    data.total_ticks,
                    row_layout.total_rows() + 1,
                );
                let done = view.base.follow_anim_elapsed
                    >= crate::view_interaction::FOLLOW_PAGE_DURATION
                    || (target - view.base.scroll_x).abs() <= 1.0;
                if done {
                    view.base.scroll_x = target;
                    view.clamp_scroll(
                        w as f32,
                        h as f32,
                        data.total_ticks,
                        row_layout.total_rows() + 1,
                    );
                    view.base.follow_target = None;
                    view.base.follow_anim_elapsed = 0.0;
                }
            }
        }
    }
    let track_count = data.track_colors.len().min(MAX_TRACKS) as u32;
    let mut tc_colors: Vec<[f32; 4]> = data.track_colors.iter().take(MAX_TRACKS).copied().collect();
    // Conductor 颜色随主题明/暗切换，覆盖缓存的固定值
    if let Some(c_idx) = data.conductor_track_idx.map(|c| c as usize)
        && c_idx < tc_colors.len()
    {
        tc_colors[c_idx] = crate::theme::conductor_color_f32();
    }
    let (tick_origin, rel_scroll_x) =
        yinhe_types::split_time_scroll(view.base.scroll_x, view.base.pixels_per_tick);
    let uniforms = Uniforms {
        width: w as f32,
        height: h as f32,
        scroll_x: rel_scroll_x,
        scroll_y: view.base.scroll_y as f32,
        pixels_per_tick: view.base.pixels_per_tick as f32,
        tick_origin,
        key_height: 0.0,
        keyboard_width: view.base.left_panel_width,
        mode: 2,
        min_border_width: cfg.min_border_width,
        track_count,
        sel_rect_count: 0,
        // AR 音符不描边：填充即轨道原色（描边色 = 轨道色 × 0.4 会让音符整体偏暗，
        // 尤其亮色/窄音符时与轨道色块差异明显）。
        note_outline: 0,
        lane_height: view.lane_height(),
        value_zoom: 1.0,
        value_scroll: 0.0,
        automation_tick_origin: renderer.automation_curve_tick_origin(),
        orientation: 0,
        dark_theme: u32::from(yinhe_theme::current_gpu_theme().dark_mode),
        // AR lane 纵向音域：项目含扩展音域音符时 256，否则 128。
        key_count: data
            .midi
            .map(|m| m.display_key_count() as u32)
            .unwrap_or(128),
        ..Default::default()
    };
    view.base.dirty = false;
    renderer.upload_uniforms(uniforms);
    renderer.upload_track_colors(&tc_colors);
    renderer.ensure_layers(2);
    let mut ghost_notes;
    let hidden_notes;
    let drag_rect;
    // 片段交互优先：拖动/命中时消费指针，避免与框选冲突。
    let track_geom = audio_edit::ArTrackGeom {
        layout: row_layout,
        lane_height: view.lane_height(),
    };
    let clip_consumed = midi_clip_edit::frame(ui, rect, music_rect, view, &track_geom, &data, edit);
    let audio_consumed =
        !clip_consumed && audio_edit::frame(ui, rect, music_rect, view, &track_geom, &data, edit);
    if clip_consumed || audio_consumed {
        ghost_notes = Vec::new();
        hidden_notes = yinhe_types::HiddenNotes::default();
        drag_rect = None;
    } else if cfg.active_tool.is_selection_tool() {
        let vertical = *cfg.active_tool == Tool::SelectVertical;
        let drag_mode =
            crate::widgets::selection_actions::SelectionDragMode::for_tool(*cfg.active_tool, true)
                .unwrap_or_default();
        let (g, h, d) = interaction::sel_drag_frame_arrange(
            ui, rect, music_rect, view, row_layout, &data, edit, vertical, drag_mode,
        );
        ghost_notes = g;
        hidden_notes = h;
        drag_rect = d;
    } else {
        ghost_notes = Vec::new();
        hidden_notes = yinhe_types::HiddenNotes::default();
        drag_rect = None;
    }
    let vh = view.render_hash();
    let wh = {
        let mut hash: u64 = 0;
        hash = hash.wrapping_mul(0x9e3779b97f4a7c15).wrapping_add(w as u64);
        hash = hash.wrapping_mul(0x9e3779b97f4a7c15).wrapping_add(h as u64);
        hash
    };
    let tv_hash = {
        let mut h = 0u64;
        for &v in data.track_visible {
            h = h.wrapping_mul(0x9e3779b97f4a7c15).wrapping_add(v as u64);
        }
        h
    };
    let lh = view.lane_height();
    let scroll_y = view.base.scroll_y;
    let (first_row, last_row) = row_layout.visible_row_range(scroll_y as f32, h as f32, lh);
    let track_range = row_layout.prefetch_track_range(scroll_y as f32, h as f32, lh);
    let visible_track_range = row_layout.visible_track_range(scroll_y as f32, h as f32, lh);
    let track_offsets = row_layout.track_offsets(lh);
    renderer.upload_track_offsets(&track_offsets);
    // 轨道 AR 每行均为全行高：上传全 lane_height，shader 行为与 row_heights 引入前一致。
    renderer.upload_uniform_row_heights(row_layout.total_rows(), lh);
    let offsets_hash = track_offsets.iter().fold(0u64, |acc, &o| {
        acc.wrapping_mul(0x9e3779b97f4a7c15)
            .wrapping_add(o.to_bits() as u64)
    });
    #[cfg(feature = "tracy")]
    let _sig_data_span = tracy_client::span!("AR::Signatures");
    let hidden_hash = yinhe_types::HiddenFilter::hidden_hash(&hidden_notes);
    // 音符内容属于“候选窗口是否仍有效”，由调度器按候选自己的窗口重算
    // 校验；这里不把随窗口变化的指纹混进文档/布局身份，避免缩放时误清前纹理。
    let window_note_sig = data.model_arc.map_or(0, |model_arc| {
        super::note_build::arr_window_note_signature(model_arc, view, w as f32)
    });
    // 逻辑行布局身份与行高解耦：等比行高缩放可重投影旧纹理；
    // 折叠/重排/非等比展开动画会改变身份并触发失效。
    let layout_identity = row_layout.layout_identity();
    let mut data_sig = crate::piano_view::progressive::ContentSignature::new();
    // 文档身份用会话内稳定 doc_id；不再使用模型 Arc 指针或全局 revision，
    // 避免写时复制/样式/混音参数变化让 AR 音符层失效。
    data_sig.u64(cfg.doc_id);
    data_sig.u64(tv_hash);
    data_sig.u64(layout_identity);
    data_sig.u64(hidden_hash);
    data_sig.u64(yinhe_wgpu::hash_bools(data.track_visible));
    data_sig.u32(uniforms.mode);
    data_sig.u32(uniforms.key_count);
    data_sig.u32(uniforms.row_count);
    data_sig.u32(uniforms.layout_hash);
    let data_sig = data_sig.finish();

    let note_sync_started = std::time::Instant::now();
    {
        #[cfg(feature = "tracy")]
        let _span = tracy_client::span!("AR::NotePrep");
        render::upload_ghost_layer(
            renderer,
            view,
            &data,
            &mut ghost_notes,
            w as f32,
            track_range,
        );
    }
    let note_request = data.model_arc.map(|model_arc| {
        crate::arrange::note_build::plan_arr_note_build_request(
            std::sync::Arc::clone(model_arc),
            view,
            w as f32,
            track_range,
            visible_track_range,
            data.track_visible,
            &hidden_notes,
            tv_hash,
            cfg.doc_id,
            window_note_sig,
        )
    });
    let note_sync_ms = note_sync_started.elapsed().as_secs_f64() * 1000.0;
    let am_rows = super::am_lanes::visible_am_rows(
        row_layout,
        first_row,
        last_row,
        data.conductor_track_idx,
        data.tracks,
        data.track_mixer_lanes,
        view.lane_height(),
        cfg.midi_only_automation,
    );
    let mut am_ghost: Option<(yinhe_wgpu::AutomationGhost, f32, f32, f32)> = None;
    let mut am_marquee: Option<egui::Rect> = None;
    if !am_rows.is_empty() {
        let am_ctx = crate::piano_view::automation_panel::AutomationEditCtx {
            active_tool: *cfg.active_tool,
            active_track: None,
            can_edit_tempo: true,
            quantize: data.quantize,
            ppq: data.ppq,
            bar_line_data: data.bar_line_data,
        };
        let mut io = super::am_lanes::AmLanesIo {
            tracks: data.tracks,
            track_mixer_lanes: data.track_mixer_lanes,
            tempo_lane: data.tempo_lane,
            track_colors: data.track_colors,
            selected: &mut *edit.selected,
            info_content: &mut *edit.info_content,
            right_tab: &mut *edit.right_tab,
            am_views: &mut *edit.arr_am_views,
            edits: &mut *edit.am_edits,
        };
        let out =
            super::am_lanes::interact_all(ui, &am_rows, view, rect, music_rect, &am_ctx, &mut io);
        am_ghost = out.ghost;
        am_marquee = out.marquee;
        // 点击自动化 lane 空白（未命中锚点）→ 移动播放光标，与非自动化区域一致。
        if let Some(tick) = out.cursor_tick {
            *edit.cursor_tick = Some(tick as f64);
            view.base.dirty = true;
        }
    }
    let folded_start = std::time::Instant::now();
    let folded_previews = {
        #[cfg(feature = "tracy")]
        let _span = tracy_client::span!("AR::Folded");
        render::collect_folded_previews(row_layout, &data, scroll_y, h as f32, lh)
    };
    let folded_ms = folded_start.elapsed().as_secs_f64() * 1000.0;
    let had_am_ghost = am_ghost.is_some();
    let (automation_ms, am_stats) = {
        #[cfg(feature = "tracy")]
        let _span = tracy_client::span!("AR::AutomationPrep");
        let automation_start = std::time::Instant::now();
        let stats = render::prepare_automation(
            renderer,
            view,
            &data,
            edit,
            &am_rows,
            &folded_previews,
            am_ghost,
            w as f32,
            h as f32,
            vh,
            wh,
            tv_hash,
            offsets_hash,
            cfg.revision,
            *cfg.active_tool,
            Some(ui.ctx()),
        );
        (automation_start.elapsed().as_secs_f64() * 1000.0, stats)
    };
    render::draw_track_lanes(
        &painter,
        rect,
        view,
        row_layout,
        data.track_visible,
        first_row,
        last_row,
        lh,
        scroll_y,
    );
    render::draw_grid(&painter, rect, view, row_layout, &data);
    render::draw_midi_clips(
        &painter,
        rect,
        view,
        row_layout,
        &data,
        midi_clip_edit::preview(ui),
    );
    // AR 单纹理调度：保持一致时零 GPU 工作；移动/缩放先重投影旧画面，
    // 忙时复用，能整帧完成或停稳/旧画面将失去覆盖时再提交整帧。
    let mut csig = crate::piano_view::progressive::ContentSignature::new();
    csig.u64(data_sig);
    csig.uniforms_content(&uniforms);
    csig.u64(tc_colors.len() as u64);
    for color in &tc_colors {
        for &c in color {
            csig.f32(c);
        }
    }
    csig.u64(edit.selected.state_hash());
    let mut ts: Vec<u16> = edit.track_selected.iter().copied().collect();
    ts.sort_unstable();
    csig.u64(ts.len() as u64);
    for t in ts {
        csig.u32(u32::from(t));
    }
    let mut lane_sel = 0u64;
    for view in edit.arr_am_views.values() {
        lane_sel ^= view.anchor_selection().state_hash().rotate_left(17);
    }
    csig.u64(lane_sel);
    csig.u32(*cfg.active_tool as u32);
    csig.bool(cfg.midi_only_automation);
    csig.u64(ghost_notes.len() as u64);
    for &(s, e, k, t) in &ghost_notes {
        csig.u32(s);
        csig.u32(e);
        csig.u32(u32::from(k));
        csig.u32(u32::from(t));
    }
    csig.bool(had_am_ghost);
    csig.u64(renderer.automation_curve_generation());
    let content_sig = csig.finish();
    #[cfg(feature = "tracy")]
    {
        tracy_client::plot!("AR note sync ms", note_sync_ms);
        tracy_client::plot!("AR folded ms", folded_ms);
        tracy_client::plot!("AR automation ms", automation_ms);
        tracy_client::plot!("AR prep sum ms", note_sync_ms + folded_ms + automation_ms);
        tracy_client::plot!("AM AR prep ms", automation_ms);
        tracy_client::plot!("AM AR input ms", am_stats.input_ms);
        tracy_client::plot!("AM AR input events", am_stats.input_events as f64);
        tracy_client::plot!("AM AR build ms", am_stats.build_ms);
        tracy_client::plot!("AM AR upload ms", am_stats.upload_ms);
        tracy_client::plot!("AM AR lanes", am_stats.lanes as f64);
        tracy_client::plot!("AM AR visible events", am_stats.events as f64);
        tracy_client::plot!("AM AR instances", am_stats.instances as f64);
        tracy_client::plot!("AM AR overlay lanes", am_stats.overlay_lanes as f64);
        tracy_client::plot!("AM AR overlay events", am_stats.overlay_events as f64);
        tracy_client::plot!("AM AR overlay instances", am_stats.overlay_instances as f64);
        tracy_client::plot!("AM AR layers rebuilt", am_stats.layers_rebuilt as f64);
        tracy_client::plot!("AM AR upload bytes", am_stats.upload_bytes as f64);
        tracy_client::plot!("AM AR worker build ms", am_stats.worker_build_ms);
        tracy_client::plot!("AM AR sync build", f64::from(am_stats.sync_build));
        tracy_client::plot!(
            "AM AR prefetch accepted",
            f64::from(am_stats.prefetch_accepted)
        );
    }
    #[cfg(not(feature = "tracy"))]
    let _ = &am_stats;
    let transient = !ghost_notes.is_empty() || !hidden_notes.is_empty() || had_am_ghost;
    let prep = super::scheduler::ArrPrepSample {
        note_total_ms: note_sync_ms,
        folded_ms,
        automation_ms,
        ..super::scheduler::ArrPrepSample::default()
    };
    #[cfg(feature = "tracy")]
    let _sched_span = tracy_client::span!("AR::SchedulerCall");
    let out = scheduler.frame(super::scheduler::ArrFrameRequest {
        render_ctx,
        renderer,
        uniforms: &uniforms,
        content_sig,
        data_sig,
        force_redraw: transient,
        prep,
        requested_physical: (pw, ph),
        paint_budget,
        note_request,
        repaint_ctx: Some(ui.ctx().clone()),
    });
    match out.paint {
        crate::piano_view::progressive::PaintPlan::Preview(placement) => {
            placement.paint(render_ctx, &painter, rect);
        }
        crate::piano_view::progressive::PaintPlan::Blank => {}
        crate::piano_view::progressive::PaintPlan::LegacyDraw
        | crate::piano_view::progressive::PaintPlan::Horizontal(_) => {
            render_ctx.paint(renderer, pw, ph, "arrangement_frame", &painter, rect, true);
        }
    }
    if out.repaint {
        ui.ctx().request_repaint();
    }
    // 永久 MIRINAE 区域对象：按轨道行画占用范围带/选中高亮/拖动预览。
    render::draw_regions(
        &painter,
        rect,
        view,
        row_layout,
        &data,
        edit.selected,
        edit.region_preview.map(|(dt, dtr)| (dt, dtr)),
    );
    // 音频片段（波形/淡入淡出/素材名）画在 GPU 音符层之上、播放光标之下。
    render::draw_audio_clips(
        &painter,
        rect,
        view,
        row_layout,
        &data,
        edit.selected_audio_clips,
    );
    if let Some(ct) = *edit.cursor_tick {
        let lb_w = view.base.left_panel_width;
        let cx_local = view.tick_to_x(ct);
        if cx_local >= lb_w && cx_local <= w as f32 {
            let cx = rect.min.x + cx_local;
            // 暂停时只画选中音轨的一行；播放时全高，便于跟随时看整段。
            let (y0, y1) = if cfg.is_playing {
                (rect.min.y, rect.max.y)
            } else if let Some(track) = edit.track_selected.iter().min().copied() {
                let t = track as usize;
                let top = (f64::from(rect.min.y) + f64::from(row_layout.track_y(t, lh)) - scroll_y)
                    as f32;
                (top, (top + lh).min(rect.max.y))
            } else {
                (rect.min.y, rect.max.y)
            };
            painter.line_segment(
                [egui::pos2(cx, y0), egui::pos2(cx, y1)],
                egui::Stroke::new(crate::theme::CURSOR_WIDTH, crate::theme::accent()),
            );
        }
    }
    if let Some(dr) = drag_rect {
        crate::selection::draw::draw(
            ui.painter(),
            rect,
            dr,
            crate::theme::contrast_fg(),
            crate::theme::contrast_fg(),
        );
    }
    if *cfg.active_tool == Tool::Eraser {
        interaction::eraser_drag_frame_arrange(ui, rect, music_rect, view, row_layout, &data, edit);
    }
    for &(t_start, t_end, track_lo, track_hi) in edit.arr_sel_rect.iter() {
        let view_sy = (f64::from(row_layout.track_y(track_lo, lh)) - scroll_y) as f32;
        let view_ey = (f64::from(row_layout.track_y(track_hi, lh))
            + f64::from(row_layout.track_height(track_hi, lh))
            - scroll_y) as f32;
        let view_sx = view.tick_to_x(t_start);
        let view_ex = view.tick_to_x(t_end);
        let snapped = egui::Rect::from_min_max(
            egui::pos2(view_sx.min(view_ex), view_sy.min(view_ey)),
            egui::pos2(view_sx.max(view_ex), view_sy.max(view_ey)),
        );
        crate::selection::draw::draw(
            ui.painter(),
            rect,
            snapped,
            crate::theme::contrast_fg(),
            crate::theme::contrast_fg(),
        );
    }
    if *cfg.active_tool == Tool::Eraser {
        let drag_id = ui.scope_id().with("eraser_drag_arr");
        let drag: Option<((f64, f32), egui::Pos2)> =
            ui.data_mut(|d| d.get_persisted(drag_id)).unwrap_or(None);
        if let Some((start_music, end)) = drag {
            let start_pixel = egui::pos2(
                view.tick_to_x(start_music.0),
                (f64::from(start_music.1) * f64::from(view.lane_height()) - view.base.scroll_y)
                    as f32,
            );
            if (end - start_pixel).length() >= 3.0
                && let Some(b) =
                    types::arrange_snapped_bounds(start_pixel, end, view, row_layout, &data, false)
            {
                let snapped = egui::Rect::from_min_max(
                    egui::pos2(b.view_sx.min(b.view_ex), b.view_sy.min(b.view_ey)),
                    egui::pos2(b.view_sx.max(b.view_ex), b.view_sy.max(b.view_ey)),
                );
                crate::selection::draw::draw(
                    ui.painter(),
                    rect,
                    snapped,
                    crate::theme::danger(),
                    crate::theme::danger(),
                );
            }
        }
    }
    if let Some(mr) = am_marquee {
        let col = if *cfg.active_tool == Tool::Eraser {
            crate::theme::danger()
        } else {
            crate::theme::contrast_fg()
        };
        crate::selection::draw::draw(
            ui.painter(),
            rect,
            mr.translate(-rect.min.to_vec2()),
            col,
            col,
        );
    }
    // ── 音乐区右键菜单（音频片段有自己的菜单，命中时让位）──
    arrange_context_menu(ui, rect, music_rect, view, row_layout, &data, edit);

    // push_id 隔离 AR 内容交互的内部 id（`__content_drag__`）：AR 与 PR 同帧
    // 渲染，若共用同一 id，egui 的 WidgetRects 会把两者合并成一个 widget，
    // 导致抓手拖动互相干扰（只能拖 PR，且拖 PR 会带着 AR 视角一起动）。
    ui.push_id("arr_content_interaction", |ui| {
        crate::view_interaction::handle_input(
            ui,
            rect,
            view,
            edit.cursor_tick,
            0.0,
            Some((data.quantize, data.ppq)),
            data.bar_line_data,
            Some(music_rect),
            cfg.is_playing,
            cfg.follow_mode,
            cfg.active_tool,
        );
    });
    view.clamp_scroll(
        w as f32,
        h as f32,
        data.total_ticks,
        row_layout.total_rows() + 1,
    );
    if let Some(t0) = _arrange_total_start {
        yinhe_memtrace::perf_probe::record_arrange_total(t0.elapsed());
    }
}

/// AR 音乐区右键菜单：右键落在音频片段上时由片段菜单接管，其余位置打开
/// 时间线菜单（粘贴 / 插入 / 选区编辑）。
fn arrange_context_menu(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    music_rect: egui::Rect,
    view: &yinhe_types::ArrangementView,
    row_layout: &yinhe_types::ArRowLayout,
    data: &super::ArrangeData<'_>,
    edit: &mut super::ArrangeEdit<'_>,
) {
    use super::context_menu::{self, TimelineMenuCtx};

    let id = ui.scope_id().with("arr_main_context_menu");
    let resp = ui.interact(music_rect, id, egui::Sense::hover());
    let cid = id.with("ctx");
    if resp.container_secondary_clicked()
        && let Some(pos) = ui.input(|i| i.pointer.hover_pos())
        && !crate::view_interaction::overlay_at(ui.ctx(), pos)
    {
        let track_geom = audio_edit::ArTrackGeom {
            layout: row_layout,
            lane_height: view.lane_height(),
        };
        let local = egui::pos2(pos.x - rect.min.x, pos.y - rect.min.y);
        let tick = view.x_to_tick(local.x);
        let tick =
            crate::view_interaction::snap_tick(tick, data.quantize, data.ppq, data.bar_line_data)
                .max(0.0);
        // 时间线右键菜单落点同步播放头，粘贴/插入后能直接看到精确位置。
        *edit.cursor_tick = Some(tick);
        // 音频片段右键有专用菜单（分割/增益等），通用菜单不抢。
        if audio_edit::hit_test(view, &track_geom, data, pos, rect).is_some() {
            ui.data_mut(|d| {
                d.remove::<TimelineMenuCtx>(cid);
            });
            return;
        }
        // MIDI Clip 右键有专属菜单（分割/合并/在 PR 中编辑）。
        if data.clip_enabled
            && let Some((clip_track, clip)) =
                midi_clip_edit::hit_test(view, &track_geom, data, pos, rect)
        {
            crate::widgets::clip_popup::request(
                ui.ctx(),
                crate::widgets::clip_popup::ClipPopupRequest::midi(
                    crate::context_menu_target::active_doc_identity(ui.ctx()).doc_id,
                    pos,
                    clip_track,
                    clip.id,
                    tick,
                ),
            );
            ui.data_mut(|d| d.remove::<TimelineMenuCtx>(cid));
            return;
        }
        let row = row_layout.hit_at_music_y(
            (f64::from(local.y) + view.base.scroll_y) as f32,
            view.lane_height(),
        );
        let track = row
            .and_then(|r| r.track_opt())
            .filter(|&t| Some(t as u16) != data.conductor_track_idx)
            .map(|t| t as u16);
        let can_new_clip = data.clip_enabled
            && track.is_some_and(|t| {
                data.tracks
                    .get(t as usize)
                    .is_some_and(|tr| tr.kind == yinhe_core::TrackKind::Midi)
            });
        let inside_selection = super::view_ui::types::is_inside_sel_rect(
            edit.arr_sel_rect,
            Some(pos),
            rect,
            view,
            row_layout,
        );
        // 非选区内右键：命中轨不在多选里才切换焦点（与左键空白一致）。
        if !inside_selection
            && let Some(t) = track
            && !edit.track_selected.contains(&t)
        {
            edit.track_selected.clear();
            edit.track_selected.insert(t);
            *edit.selection_anchor = Some(t);
            *edit.info_content = Some(crate::right_panel::InfoContent::Track);
        }
        let ctx = TimelineMenuCtx {
            doc: crate::context_menu_target::active_doc_identity(ui.ctx()),
            inside_selection,
            has_selection: edit.selected.has_any_object(),
            track,
            can_new_clip,
            tick,
            am_insert: None,
            grid_step: {
                let step = data.quantize.tick_interval(data.ppq);
                if step > 0 { step } else { data.ppq.max(1) / 4 }
            },
        };
        if crate::widgets::anchor_popup::opened_this_frame(ui.ctx()) {
            // 右键命中自动化锚点：编辑字段 popup 融合原时间线菜单，不另开第二个菜单。
            crate::widgets::anchor_popup::attach_menu(
                ui.ctx(),
                context_menu::AnchorMenuKind::Timeline,
                ctx,
            );
            ui.data_mut(|d| d.remove::<TimelineMenuCtx>(cid));
        } else {
            ui.data_mut(|d| d.insert_temp(cid, ctx));
        }
    }
    if let Some(ctx) = ui.data(|d| d.get_temp::<TimelineMenuCtx>(cid))
        && let Some(action) =
            crate::widgets::context_menu::show_for_container(&resp, || context_menu::build(&ctx))
    {
        edit.menu_actions.push(action);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};
    use std::sync::Arc;

    use eframe::egui;
    use egui_kittest::Harness;
    use yinhe_types::{ArrangementView, AutomationLane, AutomationTarget, TimelineViewBase};

    #[test]
    fn arrange_right_click_menu_syncs_playhead_to_snapped_tick() {
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(320.0, 240.0))
            .build_ui_state(
                |ui, cursor_tick: &mut Option<f64>| {
                    let screen =
                        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 240.0));
                    let view = ArrangementView::with_base(TimelineViewBase {
                        pixels_per_tick: 1.0,
                        scroll_x: 0.0,
                        scroll_y: 0.0,
                        left_panel_width: 0.0,
                        dirty: true,
                        track_panel_row_height: 40.0,
                        track_panel_scroll_y: 0.0,
                        follow_target: None,
                        follow_anim_start: 0.0,
                        follow_anim_elapsed: 0.0,
                    });
                    let tracks = [Arc::new(yinhe_core::TrackData::new(0, 0))];
                    let tempo_lane = AutomationLane {
                        target: AutomationTarget::Tempo,
                        track: 0,
                        events: Vec::new(),
                    };
                    let tempo_map = yinhe_core::TempoMap::default();
                    let audio_library = crate::app::audio_library::AudioLibrary::new();
                    let track_colors = [[0.8, 0.8, 0.8, 1.0]];
                    let track_visible = [true];
                    let track_info = [yinhe_core::TrackInfo {
                        index: 0,
                        name: "Track 1".into(),
                        note_count: 0,
                        event_count: 0,
                        port: 0,
                        channel: 0,
                    }];
                    let track_mixer_lanes: Vec<Vec<(yinhe_types::ChannelId, Vec<AutomationLane>)>> =
                        vec![Vec::new()];
                    let row_layout = yinhe_types::ArRowLayout::new([0u32]);
                    let data = super::super::ArrangeData {
                        midi: None,
                        model: None,
                        model_arc: None,
                        track_visible: &track_visible,
                        track_locked: &[],
                        track_colors: &track_colors,
                        track_info: &track_info,
                        quantize: yinhe_editor_core::quantize::QuantizePreset::Fraction(1, 16),
                        ppq: 480,
                        bar_line_data: None,
                        total_ticks: 1000.0,
                        num_tracks: 1,
                        tracks: &tracks,
                        tempo_lane: &tempo_lane,
                        track_mixer_lanes: &track_mixer_lanes,
                        conductor_track_idx: None,
                        tempo_map: &tempo_map,
                        audio_library: &audio_library,
                        audio_sources: &[],
                        clip_enabled: false,
                    };
                    let mut selected = yinhe_core::Selection::default();
                    let mut arr_sel_rect = Vec::new();
                    let mut arr_drag_delta = None;
                    let mut arr_eraser_rect = None;
                    let mut arr_scale_span = None;
                    let mut arr_riff_steps = None;
                    let mut track_selected = HashSet::new();
                    let mut selection_anchor = None;
                    let mut info_content = None;
                    let mut arr_am_views = HashMap::new();
                    let mut am_edits = Vec::new();
                    let mut right_tab = None;
                    let mut selected_audio_clips = HashSet::new();
                    let mut audio_commands = Vec::new();
                    let mut clip_commands = Vec::new();
                    let mut menu_actions = Vec::new();
                    let mut region_preview = None;
                    let mut edit = super::super::ArrangeEdit {
                        selected: &mut selected,
                        cursor_tick,
                        arr_sel_rect: &mut arr_sel_rect,
                        arr_drag_delta: &mut arr_drag_delta,
                        arr_eraser_rect: &mut arr_eraser_rect,
                        arr_scale_span: &mut arr_scale_span,
                        arr_riff_steps: &mut arr_riff_steps,
                        track_selected: &mut track_selected,
                        selection_anchor: &mut selection_anchor,
                        info_content: &mut info_content,
                        arr_am_views: &mut arr_am_views,
                        am_edits: &mut am_edits,
                        right_tab: &mut right_tab,
                        selected_audio_clips: &mut selected_audio_clips,
                        audio_commands: &mut audio_commands,
                        clip_commands: &mut clip_commands,
                        menu_actions: &mut menu_actions,
                        region_preview: &mut region_preview,
                    };
                    super::arrange_context_menu(
                        ui,
                        screen,
                        screen,
                        &view,
                        &row_layout,
                        &data,
                        &mut edit,
                    );
                },
                None,
            );
        h.run();
        crate::test_support::right_click_at(&mut h, egui::pos2(120.0, 20.0));
        assert_eq!(*h.state(), Some(120.0), "AR 右键菜单落点应同步播放头");
    }
}
