//! 主内容区各视图：工程走带、欢迎页、钢琴卷帘分屏。

use super::*;

/// PR 内被阻止编辑时的中央横幅：展示 3 秒自动消失，不写标题栏通知。
#[derive(Clone)]
struct PrBlockedBanner {
    doc_id: u64,
    text: String,
    deadline: std::time::Instant,
}

fn pr_blocked_banner_id() -> egui::Id {
    egui::Id::unique("yinhe_pr_blocked_banner")
}

fn set_pr_blocked_banner(ctx: &egui::Context, doc_id: u64, text: String) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    ctx.data_mut(|d| {
        d.insert_temp(
            pr_blocked_banner_id(),
            PrBlockedBanner {
                doc_id,
                text,
                deadline,
            },
        )
    });
    ctx.request_repaint_after(std::time::Duration::from_secs(3));
}

/// 统一发布 PR 被阻止编辑的中央横幅（工具交互与全选命令共用同一文案）。
pub(crate) fn show_pr_blocked_hint(
    ctx: &egui::Context,
    doc_id: u64,
    reason: piano_view::PrEditBlock,
    tool: crate::tool::Tool,
) {
    let tool = rust_i18n::t!(tool.label_key()).to_string();
    let msg = match reason {
        piano_view::PrEditBlock::NoSelection => {
            rust_i18n::t!("toast.pr_blocked_no_track", tool = tool).to_string()
        }
        piano_view::PrEditBlock::Master => {
            rust_i18n::t!("toast.pr_blocked_master", tool = tool).to_string()
        }
        piano_view::PrEditBlock::Hidden => {
            rust_i18n::t!("toast.pr_blocked_hidden", tool = tool).to_string()
        }
        piano_view::PrEditBlock::Locked => {
            rust_i18n::t!("toast.pr_blocked_locked", tool = tool).to_string()
        }
        piano_view::PrEditBlock::Unsupported => {
            rust_i18n::t!("toast.pr_blocked_unsupported", tool = tool).to_string()
        }
    };
    let title = rust_i18n::t!("toast.pr_blocked_title");
    set_pr_blocked_banner(ctx, doc_id, format!("{title}: {msg}"));
}

fn paint_pr_blocked_banner(ui: &egui::Ui, rect: egui::Rect, doc_id: u64) {
    let id = pr_blocked_banner_id();
    let Some(banner) = ui.ctx().data(|d| d.get_temp::<PrBlockedBanner>(id)) else {
        return;
    };
    if banner.doc_id != doc_id || std::time::Instant::now() >= banner.deadline {
        ui.ctx().data_mut(|d| d.remove::<PrBlockedBanner>(id));
        return;
    }
    let ctx = ui.ctx();
    let pad_x = crate::scaling::scaled_font(ctx, 18.0);
    let pad_y = crate::scaling::scaled_font(ctx, 8.0);
    let max_w = (rect.width() - crate::scaling::scaled_font(ctx, 48.0)).max(120.0);
    let font =
        egui::FontId::proportional(crate::scaling::scaled_font(ctx, crate::theme::BODY_FONT));
    let painter = ui.painter().with_clip_rect(rect);
    let galley = painter.layout(
        banner.text.clone(),
        font,
        crate::theme::text_bright(),
        max_w,
    );
    let size = galley.size() + egui::vec2(pad_x * 2.0, pad_y * 2.0);
    let banner_rect = egui::Rect::from_center_size(rect.center(), size);
    painter.rect_filled(
        banner_rect,
        crate::scaling::scaled_font(ctx, 10.0),
        crate::theme::btn_bg(),
    );
    painter.galley(
        banner_rect.min + egui::vec2(pad_x, pad_y),
        galley,
        crate::theme::warning_text(),
    );
}

impl App {
    /// 工程走带（AR）视图渲染 + 事件落地：主窗口与浮动窗口共用同一路径。
    ///
    /// `floating` 选择渲染器/渲染上下文：AR 系视图共享主实例（预览纹理单张，
    /// 同帧只能渲染一个），浮动窗口必须走独立实例，否则与主窗口视图互相覆盖。
    pub(in crate::app) fn show_arrange_view(
        &mut self,
        ui: &mut egui::Ui,
        remaining: egui::Rect,
        arr_h: f32,
        follow_mode: &mut crate::view_interaction::FollowMode,
        floating: bool,
        sel_hint: Option<&SelHintInfo>,
    ) {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let is_playing = self
            .audio
            .state
            .handle
            .as_ref()
            .map(|a| a.handle.is_playing())
            .unwrap_or(false);
        let mut request_pianoroll = false;
        let mut arr_drag_delta: Option<crate::arrange::ArrDragDelta> = None;
        let mut arr_eraser_rect: Option<crate::arrange::ArrSelRect> = None;
        let mut arr_scale_span: Option<u64> = None;
        let mut arr_riff_steps: Option<(i64, i64)> = None;
        let mut automation_picker_req: Option<usize> = None;
        // 方案 A：音轨结构变化（add/remove track）→ drop 旧引擎。
        // ChannelLayout 在引擎创建时冻结，旧引擎无法 dispatch 新增通道。
        // 必须在 guard 被释放后调用 —— teardown_audio 借用 &mut self，
        // 与 ReplaceGuard 借用的 &mut self.docs.workspace_mut().documents[idx] 冲突。
        let mut needs_audio_rebuild = false;
        // AR 自动化 lane 增删/编辑 → notify_audio_model_changed（不重建引擎）。
        let mut needs_audio_notify = false;
        // 双击 Master 行 → 打开设备链。
        let mut dock_req: Option<crate::panel_state::DockContext> = None;
        // 音乐区右键菜单动作。
        let mut menu_actions: Vec<crate::timeline_menu::TimelineMenuAction> = Vec::new();
        let midi_only_automation =
            !self.cap(Cap::MixerAutomation) && !self.cap(Cap::PluginInstrument);
        let audio_edit_enabled = self.cap(Cap::AudioTrack);
        let clip_enabled = self.cap(Cap::Clip) && self.settings.audio().clip_enabled;
        {
            let Self {
                docs,
                settings,
                gpu,
                layout,
                last_cursor_tick,
                audio,
                track_selection_anchor,
                mix_host,
                layout_needs_save,
                ..
            } = self;
            let doc = &mut docs.workspace_mut().documents[idx];
            // 走带视图始终使用普通选框工具：工具选择只作用于钢琴卷帘。
            let arrange_tool = crate::tool::Tool::Select;
            let cfg = crate::arrange::ArrangeViewCfg {
                is_playing,
                follow_mode,
                active_tool: &arrange_tool,
                min_border_width: settings.audio_mut().min_border_width,
                revision: doc.data.revision,
                doc_id: doc.doc_id,
                clip_enabled,
                midi_only_automation,
                audio_edit_enabled,
                lod_enabled: settings.audio_mut().lod_enabled,
            };
            let (renderer, render_ctx, arr_scheduler) = if floating {
                (
                    &mut gpu.float_arr_renderer,
                    &mut gpu.float_arr_ctx,
                    &mut gpu.float_arr_scheduler,
                )
            } else {
                (
                    &mut gpu.arr_renderer,
                    &mut gpu.arr_ctx,
                    &mut gpu.arr_scheduler,
                )
            };
            arrange::show(
                ui,
                doc,
                crate::arrange::ArrangeLayout {
                    remaining,
                    arr_h,
                    transport_panel_width: &mut layout.transport_panel_width,
                    drag_ended: layout_needs_save,
                },
                renderer,
                render_ctx,
                arr_scheduler,
                &mut gpu.paint_budget,
                cfg,
                last_cursor_tick,
                audio.state.handle.as_ref(),
                &audio.library,
                &mut request_pianoroll,
                track_selection_anchor,
                &mut arr_drag_delta,
                &mut arr_eraser_rect,
                &mut arr_scale_span,
                &mut arr_riff_steps,
                &mut layout.info_content,
                &mut layout.right_tab,
                &mut needs_audio_rebuild,
                &mut needs_audio_notify,
                sel_hint,
                &mut automation_picker_req,
                &mix_host.ui.track_display,
                &mix_host.ui.master_display,
                &mut dock_req,
                &mut menu_actions,
            );
        }
        self.apply_timeline_menu_actions(ui.ctx(), menu_actions);
        if request_pianoroll {
            self.layout.show_pianoroll_in_arrange = true;
            self.layout_needs_save = true;
        }
        // 音轨结构变化 → drop 旧引擎（下一帧 rebuild_audio_if_needed 重建）。
        if needs_audio_rebuild {
            self.teardown_audio();
        }
        // 右键「添加插件参数自动化…」：打开参数选择窗口。
        if let Some(track_idx) = automation_picker_req {
            self.open_automation_picker(ui.ctx(), track_idx);
        }
        // 自动化内容变化（AR lane 增删）：通知音频引擎 model 已变。
        if needs_audio_notify {
            self.notify_audio_model_changed();
        }
        // 双击 Master 行：展开底部设备链并切换语境（仅 DAW 开放设备链）。
        if self.cap(Cap::MixerView)
            && let Some(context) = dock_req
        {
            self.layout.show_bottom_dock = true;
            self.layout_needs_save = true;
            let selected_track = self.docs.workspace_mut().documents[idx]
                .edit
                .track_selected
                .iter()
                .min()
                .copied();
            self.dock_track = selected_track;
            self.dock_context = Some(context);
            self.dock_selected = None;
        }
        // AR 橡皮擦（guard 已释放，可借 &mut self）。
        if let Some((t_start, t_end, track_lo, track_hi)) = arr_eraser_rect {
            let mut sel = yinhe_core::Selection::default();
            sel.add_rect_track(
                t_start as u32,
                t_end as u32,
                0,
                yinhe_types::MAX_KEY,
                track_lo as u16,
                track_hi as u16,
            );
            if let Some(idx) = self.docs.workspace_mut().active_doc {
                let doc = &mut self.docs.workspace_mut().documents[idx];
                let folder_visible = doc.data.model.folder_visible_mask();
                let effective_visible: Vec<bool> = doc
                    .edit
                    .track_visible
                    .iter()
                    .zip(folder_visible.iter())
                    .map(|(v, f)| *v && *f)
                    .collect();
                let region_ids = yinhe_editor_core::document::region_objects::regions_in_start_rect(
                    &doc.data.model,
                    t_start,
                    t_end,
                    0,
                    yinhe_types::MAX_KEY,
                    track_lo as u16,
                    track_hi as u16,
                    &effective_visible,
                    &doc.edit.track_locked,
                );
                sel.set_region_members(region_ids);
                doc.edit.selected = sel;
                self.with_undo(t!("undo.eraser_arrange").as_ref(), |doc| {
                    doc.delete_selected_objects()
                });
            }
        }
        // AR 拖动/复制（guard 已释放）。
        if let Some((delta_ticks, delta_tracks, alt)) = arr_drag_delta {
            self.handle_arr_drag(delta_ticks, delta_tracks, alt);
        }
        // AR 选区整体变速 / Riff 重复。
        self.handle_arr_selection_scale(arr_scale_span);
        self.handle_arr_riff_repeat(arr_riff_steps);
    }

    /// 欢迎内容（无工程占位；与启动欢迎窗口同一实现）。
    /// 主区域必须有画面控件——clear_color 为全透明，没有工程时会露出桌面。
    pub(super) fn show_welcome_content(&mut self, ui: &mut egui::Ui, layout: &LayoutInfo) {
        let area = layout.remaining;
        // 主区域铺底（clear_color 为全透明）+ 欢迎内容。
        ui.painter()
            .rect_filled(area, 0.0, crate::theme::island_bg());
        // 无工程占位也是一座岛：沿圆角向外描 workspace_bg，与主界面 AR/PR 岛一致。
        ui.painter().rect_stroke(
            area,
            crate::theme::ISLAND_RADIUS,
            egui::Stroke::new(
                crate::theme::ISLAND_CORNER_MASK,
                crate::theme::workspace_bg(),
            ),
            egui::StrokeKind::Outside,
        );
        let action = {
            let recent = &self.settings.audio().recent_files;
            let times = &self.settings.audio().recent_file_times;
            ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
                crate::chrome::welcome::welcome_content(ui, recent, times)
            })
            .inner
        };
        if let Some(action) = action {
            self.handle_welcome_action(action, ui.ctx());
        }
    }

    /// Show the pianoroll split area, including the split handle and pianoroll view.
    /// 浮动窗口形态由 `app::floating` 以合成布局复用本函数。
    #[allow(clippy::too_many_arguments)]
    pub(in crate::app) fn show_pianoroll_split(
        &mut self,
        ui: &mut egui::Ui,
        pr_rect: egui::Rect,
        pr_capacity_rect: egui::Rect,
        idx: usize,
        is_playing: bool,
        follow_mode: &mut crate::view_interaction::FollowMode,
        sel_hint: Option<&SelHintInfo>,
    ) {
        // 任务预览每帧入口先做 O(1) 归属/版本校验，失效任务立即取消并清理试听。
        self.sync_humanize_task_before_pr(ui.ctx(), idx);
        self.sync_precision_task_before_pr(ui.ctx(), idx);
        // ── 顶部工具栏（仅 PR 带内）──
        // 工具横向常驻在钢琴卷帘顶部，不再占用左侧竖条。
        let tool_rect = egui::Rect::from_min_max(
            egui::pos2(pr_rect.min.x, pr_rect.min.y),
            egui::pos2(
                pr_rect.max.x,
                (pr_rect.min.y + crate::theme::PR_TOOL_BAR_H).min(pr_rect.max.y),
            ),
        );
        let pr_content_rect =
            egui::Rect::from_min_max(egui::pos2(pr_rect.min.x, tool_rect.max.y), pr_rect.max);
        let capacity_content_size = if pr_capacity_rect.is_positive() {
            egui::vec2(
                pr_capacity_rect.width(),
                (pr_capacity_rect.height() - crate::theme::PR_TOOL_BAR_H).max(0.0),
            )
        } else {
            pr_content_rect.size()
        };
        // Pianoroll GPU view
        let auto_wgpu_state = self.gpu.pr_ctx.wgpu_state().clone();
        while self.gpu.controller.len() <= idx {
            self.gpu.controller.push(Vec::new());
        }

        let mut auto_edit_events: Vec<crate::piano_view::automation_panel::AutomationEdit> =
            Vec::new();
        let mut velocity_edits: Vec<(yinhe_types::VelocityEdit, u32)> = Vec::new();

        // 和弦指示器依赖文档只读状态，在拿到可变 guard 之前算好，
        // 避免和后面的 `ReplaceGuard` 借用冲突。
        let chord = {
            let doc = &self.docs.workspace_mut().documents[idx];
            let source = (doc.doc_id, doc.edit.main_track());
            let analyze = || {
                crate::app::layout::chord::chord_indicator_text(
                    &self.audio.midi_thru_keys,
                    is_playing,
                    doc.edit.cursor_tick,
                    Some(&*doc.data.model),
                    doc.edit.main_track(),
                    &doc.edit.pr_visible(),
                    &doc.edit.track_overrides,
                    doc.edit.track_cache.conductor_idx,
                )
            };
            if is_playing
                && self.audio.midi_thru_keys.is_empty()
                && let Some(tick) = doc.edit.cursor_tick
            {
                if self.audio.chord_source != Some(source) {
                    self.audio.chord_readout.reset();
                    self.audio.chord_source = Some(source);
                }
                let seconds = doc.data.model.tempo_map.tick_to_seconds(tick as u64);
                self.audio.chord_readout.sample(seconds, analyze)
            } else {
                self.audio.chord_source = None;
                self.audio.chord_readout.reset();
                analyze()
            }
        };
        let mut blocked_edit: Option<piano_view::PrBlockedEdit> = None;
        let (
            piano_event,
            note_drag_delta,
            pencil_note_drag,
            note_resize_delta,
            selection_scale_delta,
            transform_delta,
            riff_repeat,
            selection_warp,
            selection_velocity_delta,
            preview_reqs,
            view_rect,
        ) = {
            let Self {
                docs,
                settings,
                gpu,
                layout,
                automation_drag_ghost,
                piano_square_prev,
                piano_square_doc,
                piano_last_cursor_tick,
                active_tool,
                ..
            } = self;
            let task_preview_source = {
                let doc_ref = &docs.workspace().documents[idx];
                let humanize = layout.edit_hud.humanize_task.as_ref().filter(|task| {
                    task.doc_id == doc_ref.doc_id
                        && task.revision == doc_ref.data.revision
                        && task.owner == ui.ctx().viewport_id()
                });
                if let Some(task) = humanize {
                    Some(piano_view::TaskPreviewSource::Humanize(task))
                } else {
                    layout
                        .edit_hud
                        .precision_task
                        .as_ref()
                        .filter(|task| {
                            task.base().doc_id == doc_ref.doc_id
                                && task.base().revision == doc_ref.data.revision
                                && task.base().owner == ui.ctx().viewport_id()
                        })
                        .map(piano_view::TaskPreviewSource::Precision)
                }
            };
            let doc = &mut docs.workspace_mut().documents[idx];
            let piano_rect = pr_content_rect;

            let mut event = None;
            let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
            let mut pencil_note_drag: Option<crate::piano_view::PencilNoteDrag> = None;
            let mut note_resize_delta: Option<(crate::piano_view::ResizeSide, i64)> = None;
            let mut selection_scale_delta: Option<u64> = None;
            let mut transform_delta: Option<piano_view::TransformDelta> = None;
            let mut riff_repeat: Option<(i64, i64)> = None;
            let mut selection_warp: Option<(f64, f64, f32)> = None;
            let mut selection_velocity_delta: Option<i16> = None;
            let mut velocity_ghost_notes: Vec<crate::piano_view::VelocityGhostNote> = Vec::new();
            let mut region_drag_preview: Option<(f64, f64)> = None;
            let mut preview_reqs: Vec<crate::piano_view::PreviewReq> = Vec::new();
            let mut view_rect = egui::Rect::NOTHING;
            // 顶部工具栏（工作调式/显示模式 + 视图状态）。
            let project_tuple = crate::widgets::timecode::project_key_sig(doc);
            let project_key = yinhe_types::WorkingScale {
                root: project_tuple.0 % 12,
                scale: project_tuple.1,
            };
            // 未手选/未采样时（全部模式）跟随当前光标工程调号；
            // 首次进入高亮/音阶时采样并固定，此后不自动换轴。
            let expand_allowed = !ui.ctx().text_edit_focused()
                && !settings.audio().ui_session.show_settings
                && !settings.audio().ui_session.shortcut_recording;
            let focused = ui.input(|i| i.focused);
            let expand_held = if !focused || !expand_allowed {
                false
            } else {
                let kb = &settings.audio().keybindings;
                let combos = kb.get(yinhe_editor_core::shortcuts::ACTION_PR_SCALE_EXPAND);
                ui.input(|i| combos.iter().any(|c| crate::shortcuts::combo_down(c, i)))
            };
            doc.edit.scale_expand_held = focused && expand_held;
            if !focused {
                doc.edit.scale_expand_latched = false;
            }
            let clip_enabled =
                settings.audio().profile.has(Cap::Clip) && settings.audio().clip_enabled;
            crate::chrome::pr_toolbar::show(
                ui,
                tool_rect,
                &mut doc.edit.pianoroll_view,
                &mut doc.edit.scale_view_mode,
                &mut doc.edit.scale_expand_latched,
                expand_held,
                &mut doc.edit.pr_clip_mode,
                clip_enabled,
                chord.as_deref(),
                is_playing,
                doc.data.model.meta.ppq,
                settings.audio_mut(),
            );
            if doc.edit.scale_view_mode != yinhe_types::ScaleViewMode::Chromatic
                && doc.edit.working_scale.is_none()
            {
                doc.edit.working_scale = Some((project_key.root, project_key.scale));
            }
            let base_mode = doc.edit.scale_view_mode;
            let effective_mode = if base_mode == yinhe_types::ScaleViewMode::Scale
                && (expand_held || doc.edit.scale_expand_latched)
            {
                yinhe_types::ScaleViewMode::Highlight
            } else {
                base_mode
            };
            ui.scope_builder(egui::UiBuilder::new().max_rect(piano_rect), |ui| {
                let _piano_total_start = if yinhe_memtrace::perf_probe::enabled() {
                    Some(std::time::Instant::now())
                } else {
                    None
                };
                // PR 显示 = PR 显示音轨勾选集合（track_pianoroll_visible），
                // 选中音轨不再强制显示。与 AR 显隐（track_visible）分离，互不影响。
                // 同一规则由 EditState::pr_visible 提供（密度预览共用）。
                let pr_visible: Vec<bool> = doc.edit.pr_visible();
                let main = doc.edit.main_track();
                // PR 编辑目标轨 = 主音轨（= 选中集合最小者）。无选中 / 隐藏 /
                // 锁定 / Master 等 = None：铅笔/选框/自动化一律不响应操作，
                // 并在工具交互时给出非阻塞提示。
                let write_track = main.filter(|&t| {
                    pr_visible.get(t as usize).copied().unwrap_or(false)
                        && !doc
                            .edit
                            .track_locked
                            .get(t as usize)
                            .copied()
                            .unwrap_or(false)
                        && doc
                            .data
                            .model
                            .tracks
                            .get(t as usize)
                            .is_some_and(|tr| tr.kind == yinhe_core::TrackKind::Midi)
                });
                // CLIP 模式：时间窗由 piano_view 夹到 Active Clip，其他轨灰显并锁定；
                // 这样只有当前 Clip 所在轨可编辑，其他轨点击/框选直接被忽略。
                let clip_mode = doc.edit.pr_clip_mode;
                // PR 其他轨道去色：普通模式保留用户勾选轨；CLIP 模式只保留当前轨。
                let gray_others = settings.audio_mut().gray_other_tracks || clip_mode;
                let pr_colors = if gray_others {
                    let keep: Vec<bool> = (0..doc.edit.track_cache.colors.len())
                        .map(|i| {
                            if clip_mode {
                                // CLIP 模式统一灰度；只有当前轨可编辑，其他轨锁定。
                                false
                            } else {
                                doc.edit.track_selected.contains(&(i as u16))
                            }
                        })
                        .collect();
                    yinhe_editor_core::document::gray_other_track_colors(
                        &doc.edit.track_cache.colors,
                        &keep,
                    )
                } else {
                    doc.edit.track_cache.colors.clone()
                };
                // 锁定掩码：CLIP 模式下除当前轨外全部只读。
                let pr_locked: Vec<bool> = (0..doc.data.model.tracks.len())
                    .map(|i| {
                        (clip_mode && Some(i as u16) != write_track)
                            || doc.edit.track_locked.get(i).copied().unwrap_or(false)
                    })
                    .collect();
                let tpb = doc.data.model.meta.ppq;
                let ts_num = doc
                    .data
                    .model
                    .conductor
                    .time_sig
                    .first()
                    .map(|t| t.numerator)
                    .unwrap_or(4);
                let ts_den = doc
                    .data
                    .model
                    .conductor
                    .time_sig
                    .first()
                    .map(|t| t.denominator)
                    .unwrap_or(2);
                let ts_events: Vec<yinhe_types::TimeSigEvent> = doc
                    .data
                    .model
                    .conductor
                    .time_sig
                    .iter()
                    .map(|t| yinhe_types::TimeSigEvent {
                        tick: t.tick,
                        numerator: t.numerator,
                        denominator: t.denominator,
                    })
                    .collect();
                // Get automation lanes：以主音轨为唯一编辑目标。
                // Conductor 的 Tempo 由单独的 tempo_lane 传入，此处 lanes 仍按主音轨的
                // automation_lanes 提供（与其它轨道一致，Conductor 也可显示其 CC lanes）。
                let automation_lanes: Vec<yinhe_types::AutomationLane> = {
                    let edit_trk = doc
                        .edit
                        .main_track()
                        .filter(|&t| pr_visible.get(t as usize).copied().unwrap_or(false));
                    match edit_trk {
                        Some(trk_idx) => doc
                            .data
                            .model
                            .tracks
                            .get(trk_idx as usize)
                            .map(|t| t.automation_lanes.clone())
                            .unwrap_or_default(),
                        None => Vec::new(),
                    }
                };
                // 渲染 lanes：所有 PR 可见音轨的 lanes（引用，零拷贝）。
                // 与音符显示逻辑一致（track_pianoroll_visible）。
                let automation_render_lanes: Vec<&yinhe_types::AutomationLane> = doc
                    .data
                    .model
                    .tracks
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| pr_visible.get(*i).copied().unwrap_or(false))
                    .flat_map(|(_, t)| t.automation_lanes.iter())
                    .collect();
                // 新建音符默认长度：该轨 gate 记忆，无记忆回退量化间隔。
                // 量化档位先解析：Auto（自适应）按当前 PR 缩放出具体网格；
                // Off（关闭吸附）没有网格，默认长度回退 1/16 音符间隔。
                let (sig_num, sig_den) = doc.data.model.tempo_map.time_sig_default;
                let pr_quantize = doc.edit.quantize_pianoroll.resolved_with_time_sig(
                    doc.edit.pianoroll_view.base.pixels_per_tick as f32,
                    tpb,
                    sig_num,
                    sig_den,
                    true,
                );
                let default_gate = write_track.map(|t| {
                    let fallback = if pr_quantize == QuantizePreset::Off {
                        QuantizePreset::Fraction(1, 16).tick_interval(tpb)
                    } else {
                        pr_quantize.tick_interval(tpb)
                    };
                    doc.edit.default_gate(t, fallback)
                });
                let write_velocity = write_track
                    .map(|t| doc.edit.effective_region_velocity(t))
                    .unwrap_or(100);
                let region_create_defaults = doc.edit.region_create_defaults.clone();
                let auto_ctx = Some(piano_view::AutomationPanelsCtx {
                    panels: &mut doc.edit.controller_panels,
                    renderers: &mut gpu.controller[idx],
                    lanes: &automation_lanes,
                    render_lanes: &automation_render_lanes,
                    show: &mut doc.edit.show_controller_panels,
                    wgpu_state: &auto_wgpu_state,
                });
                let mut feedback = piano_view::PianoViewFeedback {
                    auto_edit_events: &mut auto_edit_events,
                    info_content: &mut layout.info_content,
                    right_tab: &mut layout.right_tab,
                    automation_drag_ghost,
                    note_drag_delta: &mut note_drag_delta,
                    pencil_note_drag: &mut pencil_note_drag,
                    note_resize_delta: &mut note_resize_delta,
                    selection_scale_delta: &mut selection_scale_delta,
                    transform_delta: &mut transform_delta,
                    riff_repeat: &mut riff_repeat,
                    selection_warp: &mut selection_warp,
                    selection_velocity_delta: &mut selection_velocity_delta,
                    velocity_ghost_notes: &mut velocity_ghost_notes,
                    region_drag_preview: &mut region_drag_preview,
                    velocity_edits: &mut velocity_edits,
                    preview_reqs: &mut preview_reqs,
                    blocked_edit: &mut blocked_edit,
                    view_rect: &mut view_rect,
                    region_create_defaults,
                    task_preview: task_preview_source
                        .map(piano_view::TaskPreviewOverlay::from_source),
                };
                // PR 滚动条预览跟随 PR 专属显隐（track_pianoroll_visible），
                // 与 PR 画布一致；AR/通道 AR 用 doc.density（track_visible）。
                let density_preview = crate::widgets::scrollbar::DensityPreview {
                    density: doc.density_pr.view(),
                    track_colors: &pr_colors,
                    overview: false,
                };
                // 方形比例锁定：把基准时值折算成本帧的 tick 数（关闭/无效时 None）。
                let square_lock_ticks = {
                    let audio = settings.audio();
                    let ticks = audio.square_note_base.tick_interval(tpb);
                    (audio.square_note_lock && ticks > 0).then_some(ticks)
                };
                // 上一帧两轴缩放按文档保存：切换文档时重置基准，不跨文档套用。
                if *piano_square_doc != Some(doc.doc_id) {
                    *piano_square_prev = None;
                    *piano_square_doc = Some(doc.doc_id);
                }
                let show_note_labels = settings.audio().show_note_labels;
                let working = match doc.edit.working_scale {
                    Some((root, scale)) => yinhe_types::WorkingScale {
                        root: root % 12,
                        scale,
                    },
                    None => project_key,
                };
                let pr_render = std::sync::Arc::clone(&gpu.pr_render);
                #[cfg(feature = "tracy")]
                let pr_wait_lock_span = tracy_client::span!("PR::WaitLock");
                let mut pr_guard = match pr_render.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                #[cfg(feature = "tracy")]
                drop(pr_wait_lock_span);
                #[cfg(feature = "tracy")]
                let pr_hold_lock_span = tracy_client::span!("PR::HoldLock");
                let crate::piano_view::progressive::PrRender {
                    renderer,
                    progressive,
                    ghost_handoff,
                } = &mut *pr_guard;
                event = piano_view::show(
                    ui,
                    ui.available_size(),
                    capacity_content_size,
                    renderer,
                    &mut gpu.pr_cache,
                    &mut gpu.pr_ctx,
                    &mut gpu.paint_budget,
                    gpu.render_thread.as_ref(),
                    &mut doc.edit.pianoroll_view,
                    &mut doc.edit.event_rows_pr,
                    &mut doc.edit.playback,
                    doc.edit.pr_clip_mode,
                    &mut gpu.upload_sync,
                    progressive,
                    ghost_handoff,
                    Some(doc.data.model.as_ref()),
                    Some(&doc.data.model),
                    &mut doc.edit.selected,
                    &pr_visible,
                    Some(&density_preview),
                    &pr_locked,
                    &pr_colors,
                    &mut doc.edit.cursor_tick,
                    is_playing,
                    pr_quantize,
                    tpb,
                    Some((tpb, ts_num, ts_den, &ts_events)),
                    piano_last_cursor_tick,
                    follow_mode,
                    active_tool,
                    auto_ctx,
                    settings.audio_mut().min_border_width,
                    crate::theme::CONTENT_OPACITY,
                    settings.audio_mut().note_outline,
                    show_note_labels,
                    settings.audio_mut().velocity_fill_mode.shader_code(),
                    settings.audio_mut().note_unfilled_factor,
                    settings.audio_mut().use_gpu_cull,
                    settings.audio_mut().lod_enabled,
                    &doc.data.model.conductor.tempo,
                    &mut doc.edit.sel_rect,
                    &mut doc.edit.region,
                    &mut doc.edit.region_links,
                    &mut doc.edit.region_id,
                    &mut doc.edit.region_draft,
                    &mut doc.edit.scissors_line,
                    &doc.edit.track_selected,
                    doc.edit.track_cache.conductor_idx,
                    write_track,
                    write_velocity,
                    doc.doc_id,
                    doc.data.revision,
                    &doc.data.model.note_revisions,
                    &mut doc.data.pending_gpu_note_deltas,
                    &mut feedback,
                    sel_hint,
                    settings.audio_mut().quick_delete_mode,
                    default_gate,
                    square_lock_ticks,
                    piano_square_prev,
                    Some(piano_view::ScaleTarget {
                        working,
                        mode: effective_mode,
                        base_mode,
                        expand_restore: &mut doc.edit.scale_expand_restore,
                    }),
                );
                drop(pr_guard);
                #[cfg(feature = "tracy")]
                drop(pr_hold_lock_span);
                // 后台推进器在 GPU 完成提交后、下一 UI 帧前继续利用剩余时间片。
                gpu.pr_pump.notify();
                if let Some(t0) = _piano_total_start {
                    yinhe_memtrace::perf_probe::record_piano_total(t0.elapsed());
                }
            });
            (
                event,
                note_drag_delta,
                pencil_note_drag,
                note_resize_delta,
                selection_scale_delta,
                transform_delta,
                riff_repeat,
                selection_warp,
                selection_velocity_delta,
                preview_reqs,
                view_rect,
            )
        };

        let queued_menu = crate::timeline_menu::take_queued_actions(ui.ctx());
        if !queued_menu.is_empty() {
            self.apply_timeline_menu_actions(ui.ctx(), queued_menu);
        }

        // 音符听觉预览（铅笔新建/拖拽、选框拖拽触发）。
        // PR 拖动/铅笔：替换式预览（拖动时不叠加，只响当前组）。
        if !preview_reqs.is_empty()
            && let Some(task) = self.layout.edit_hud.humanize_task.as_mut()
            && task.audio_live
        {
            // 其他手势接管了 PR 试听会话：任务试听开关关闭，避免两个预览叠加。
            task.yield_audio_to_other_preview();
        }
        self.send_note_previews(&preview_reqs);

        // Handle piano-view events
        if let Some(event) = piano_event {
            use crate::piano_view::PianoViewEvent;
            match event {
                PianoViewEvent::ClipResize {
                    track,
                    clip_id,
                    start_tick,
                    end_tick,
                } => {
                    if let Some(idx) = self.docs.workspace_mut().active_doc {
                        let doc = &mut self.docs.workspace_mut().documents[idx];
                        let before = doc.capture_snapshot();
                        if let Some(action) = doc.resize_clip(track, clip_id, start_tick, end_tick)
                        {
                            doc.push_undo(action, "undo.move_notes", before);
                        }
                    }
                }
                PianoViewEvent::SelectionAction(action) => {
                    self.handle_selection_action(action, ui.ctx());
                }
                PianoViewEvent::SelectKeys {
                    track,
                    key_lo,
                    key_hi,
                } => {
                    if let Some(idx) = self.docs.workspace_mut().active_doc {
                        self.docs.workspace_mut().documents[idx]
                            .select_key_range_pr(track, key_lo, key_hi);
                    }
                }
                PianoViewEvent::ClearKeySelection => {
                    if let Some(idx) = self.docs.workspace_mut().active_doc {
                        let doc = &mut self.docs.workspace_mut().documents[idx];
                        doc.edit.selected.clear();
                        doc.edit.sel_rect.clear();
                    }
                }
                PianoViewEvent::AddNote { track, note } => {
                    // 新音符默认力度 = 该音轨最近一次 velocity 修改值（无记录 100）。
                    let mut note = note;
                    if let Some(idx) = self.docs.workspace_mut().active_doc {
                        note.velocity = self.docs.workspace_mut().documents[idx]
                            .edit
                            .default_velocity(track);
                    }
                    self.add_note_with_undo(track, note);
                }
                PianoViewEvent::EraserDelete {
                    t_start,
                    t_end,
                    key_lo,
                    key_hi,
                    track_lo,
                    track_hi,
                } => {
                    let Some(idx) = self.docs.workspace_mut().active_doc else {
                        return;
                    };
                    let mut sel = yinhe_core::Selection::default();
                    let fixed = {
                        let layout = &self.docs.workspace_mut().documents[idx]
                            .edit
                            .pianoroll_view
                            .layout;
                        Some(layout.editable_keys())
                    };
                    sel.add_rect_track_keys(
                        t_start, t_end, key_lo, key_hi, track_lo, track_hi, fixed,
                    );
                    self.docs.workspace_mut().documents[idx].edit.selected = sel;
                    self.with_undo(t!("undo.eraser_delete").as_ref(), |doc| {
                        doc.delete_selected()
                    });
                }
                PianoViewEvent::QuickDelete {
                    track,
                    start_tick,
                    key,
                } => {
                    let Some(idx) = self.docs.workspace_mut().active_doc else {
                        return;
                    };
                    // 快速删除：按 (track, start_tick, key) 定位单个音符；
                    // 命中端使用 pr_visible，这里只允许可见轨上的操作。
                    let edit = &self.docs.workspace_mut().documents[idx].edit;
                    let visible = edit
                        .track_pianoroll_visible
                        .get(track as usize)
                        .copied()
                        .unwrap_or(true);
                    if !visible {
                        return;
                    }
                    if !edit.track_selected.is_empty() && !edit.track_selected.contains(&track) {
                        return;
                    }
                    self.with_undo(t!("undo.delete_notes").as_ref(), |doc| {
                        doc.delete_single_note(track, start_tick, key)
                    });
                }
                PianoViewEvent::QuickErase { notes } => {
                    self.quick_erase_notes(notes);
                }
                PianoViewEvent::AddNotes { track, notes } => {
                    self.add_notes_with_undo(track, notes);
                }
                PianoViewEvent::RegionCreate {
                    track,
                    velocity,
                    geometry,
                    links,
                } => {
                    let _ = self.with_undo_result(t!("undo.region_create").as_ref(), |doc| {
                        let doc_id = doc.doc_id;
                        // 草稿提交沿用草稿自己的生成参数；快速拖拽创建读取新建默认值。
                        let (grid, velocity_gradient) =
                            if let Some(draft) = doc.edit.region_draft.as_ref() {
                                (draft.grid(), draft.velocity_gradient().clone())
                            } else {
                                (
                                    doc.edit.region_create_defaults.grid,
                                    doc.edit.region_create_defaults.velocity_gradient.clone(),
                                )
                            };
                        let Some((id, action)) = doc.create_region_with_properties(
                            track,
                            geometry.clone(),
                            links.clone(),
                            velocity,
                            grid,
                            velocity_gradient,
                        ) else {
                            // 提交失败恢复可编辑状态，不留下僵死草稿。
                            if let Some(draft) = doc.edit.region_draft.as_mut() {
                                draft.reopen();
                                doc.edit.sync_region_draft_working_copy();
                            } else {
                                let mut open = geometry.clone();
                                if let Some(c) = open.primary_contour_mut() {
                                    c.closed = false;
                                }
                                if !doc.start_region_draft_from_geometry(
                                    doc_id,
                                    track,
                                    velocity,
                                    open,
                                    links.clone(),
                                ) {
                                    // 目标轨道已失效：完整清理，不允许误写其他轨道。
                                    doc.cancel_region_draft();
                                }
                            }
                            return None;
                        };
                        // 事件处理完后工作副本就是已提交对象。
                        doc.finish_region_draft();
                        doc.edit.region_id = Some(id);
                        doc.edit.region = Some(geometry);
                        doc.edit.region_links = links;
                        Some((action, id))
                    });
                }
                PianoViewEvent::RegionUpdate {
                    id,
                    geometry,
                    links,
                } => {
                    let _ = self.with_undo_result(t!("undo.region_edit").as_ref(), |doc| {
                        let action =
                            doc.update_region_geometry(id, geometry.clone(), links.clone())?;
                        doc.edit.region_id = Some(id);
                        doc.edit.region = Some(geometry);
                        doc.edit.region_links = links;
                        Some((action, ()))
                    });
                }
                PianoViewEvent::RegionDelete { id } => {
                    let _ = self.with_undo_result(t!("undo.region_delete").as_ref(), |doc| {
                        let action = doc.remove_region(id)?;
                        if doc.edit.region_id == Some(id) {
                            doc.edit.region_id = None;
                            doc.edit.region = None;
                            doc.edit.region_links.clear();
                        }
                        Some((action, ()))
                    });
                }
                PianoViewEvent::EventRowsEdit(edit) => {
                    if let Some(idx) = self.docs.workspace_mut().active_doc
                        && crate::widgets::event_rows_edit::apply_event_row_edit(
                            &mut self.docs.workspace_mut().documents[idx],
                            edit,
                        )
                    {
                        self.notify_audio_model_changed();
                    }
                }
            }
        }

        // PR 工具在无有效编辑目标（未选轨 / Master / 隐藏 / 锁定）时
        // 在 PR 中央横向提示几秒，不打断用户、不占标题栏状态。
        if let Some(blocked) = blocked_edit.take() {
            let doc_id = self
                .docs
                .workspace()
                .documents
                .get(idx)
                .map(|d| d.doc_id)
                .unwrap_or(0);
            show_pr_blocked_hint(ui.ctx(), doc_id, blocked.reason, blocked.tool);
        }

        // Handle note drag
        self.handle_note_drag(note_drag_delta);

        // Handle note resize (selection edge drag)
        self.handle_note_resize(note_resize_delta);

        // Handle selection overall time stretch / Riff repeat.
        self.handle_selection_scale(selection_scale_delta);
        self.handle_transform(transform_delta);
        self.handle_riff_repeat(riff_repeat);

        // Handle time warp / batch velocity from selection edges.
        self.handle_selection_warp(selection_warp);
        self.handle_selection_velocity_drag(selection_velocity_delta);

        // Handle pencil note drag
        self.handle_pencil_note_drag(pencil_note_drag);

        // Handle automation edits
        if !auto_edit_events.is_empty() {
            self.handle_automation_edits(auto_edit_events);
        }

        // Handle velocity stroke edits
        if !velocity_edits.is_empty() {
            self.handle_velocity_edits(&velocity_edits);
        }

        let doc_id = self
            .docs
            .workspace()
            .documents
            .get(idx)
            .map(|d| d.doc_id)
            .unwrap_or(0);
        paint_pr_blocked_banner(ui, pr_content_rect, doc_id);
        self.show_edit_hud(ui, idx, view_rect);
    }
}

#[cfg(test)]
mod banner_tests {
    use super::*;

    fn has_text(output: &egui::FullOutput, needle: &str) -> bool {
        output.shapes.iter().any(|cs| match &cs.shape {
            egui::Shape::Text(t) => t.galley.text().contains(needle),
            _ => false,
        })
    }

    #[test]
    fn pr_blocked_banner_paints_and_expires() {
        let ctx = egui::Context::default();
        crate::theme::apply_to_ctx(&ctx);
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 300.0));
        let raw = egui::RawInput {
            screen_rect: Some(rect),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw.clone(), |ui| {
            set_pr_blocked_banner(ui.ctx(), 7, "无法编辑: 测试".into());
            paint_pr_blocked_banner(ui, rect, 7);
        });
        assert!(has_text(&out, "测试"), "横幅应绘制在 PR 中央");
        out.textures_delta.clear();

        // 文档身份不匹配时不画且清除旧横幅。
        let mut other = ctx.run_ui(raw.clone(), |ui| {
            paint_pr_blocked_banner(ui, rect, 8);
        });
        assert!(!has_text(&other, "测试"));
        other.textures_delta.clear();
        assert!(ctx.data(|d| {
            d.get_temp::<PrBlockedBanner>(pr_blocked_banner_id())
                .is_none()
        }));

        // 过期后自动消失。
        let mut out = ctx.run_ui(raw.clone(), |ui| {
            set_pr_blocked_banner(ui.ctx(), 7, "无法编辑: 过期".into());
            paint_pr_blocked_banner(ui, rect, 7);
        });
        out.textures_delta.clear();
        let id = pr_blocked_banner_id();
        ctx.data_mut(|d| {
            let mut b = d.get_temp::<PrBlockedBanner>(id).expect("banner state");
            b.deadline = std::time::Instant::now() - std::time::Duration::from_secs(1);
            d.insert_temp(id, b);
        });
        let mut expired = ctx.run_ui(raw, |ui| {
            paint_pr_blocked_banner(ui, rect, 7);
        });
        assert!(!has_text(&expired, "过期"), "过期后横幅不应继续显示");
        expired.textures_delta.clear();
    }
}
