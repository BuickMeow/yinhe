#![allow(unused_imports)]
use crate::app::App;
use crate::app::floating;
use crate::arrange;
use crate::piano_view;
use crate::right_panel::automation_undo::push_automation_actions;
use crate::right_panel::info_panel::selection::selected_am_events;
use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::audio_settings::LayoutSettings;
use yinhe_editor_core::batch_ops::summarize_selected;
use yinhe_editor_core::profile::Cap;
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_types::time_format::{format_tick_bar_beat_with_time_sig, measure_ticks};
use yinhe_types::{AnchorSelRect, NoteSource, VelocityEdit};

use super::{LayoutInfo, sel_hint::SelHintInfo};

mod interaction;
mod views;

use interaction::*;
use views::*;

impl App {
    /// Show the main content area: arrangement view, pianoroll, and note drag handling.
    pub(in crate::app) fn show_main_content(&mut self, ui: &mut egui::Ui, layout: &LayoutInfo) {
        use crate::chrome::mode_bar::ViewMode;
        let is_mix = self.view_mode == ViewMode::Mix && self.cap(Cap::MixerView);
        let has_mixer = self.cap(Cap::MixerView)
            && self.show_mixer_panel
            && matches!(self.view_mode, ViewMode::Arrange | ViewMode::Mix);
        let has_piano = self
            .view_mode
            .show_pianoroll(self.show_pianoroll_in_arrange)
            && !has_mixer;

        // 工作区底色 + 岛表面。标题栏/走带栏/Mode Bar 不参与，只有主内容区。
        ui.painter()
            .rect_filled(layout.workspace_rect, 0.0, crate::theme::workspace_bg());
        if layout.arr_h > 0.0 {
            let ar_rect = egui::Rect::from_min_max(
                layout.remaining.min,
                egui::pos2(
                    layout.remaining.max.x,
                    layout.remaining.min.y + layout.arr_h,
                ),
            );
            // 直角铺底：圆角交给内容画完后的四角遮罩，避免直边抗锯齿出现细线。
            ui.painter()
                .rect_filled(ar_rect, 0.0, crate::theme::island_bg());
        }
        if has_piano {
            let pr_rect = egui::Rect::from_min_max(
                egui::pos2(layout.remaining.min.x, layout.bottom_y),
                layout.remaining.max,
            );
            ui.painter()
                .rect_filled(pr_rect, 0.0, crate::theme::island_bg());
        }

        // MIX 无工程：只铺背景（原行为）。
        // 主区域绝不能是全透明（clear_color 为全透明，透明模式下会露出桌面）。
        if is_mix && self.workspace.active_doc.is_none() {
            return;
        }
        // EDIT 之外一定有一个主视图（轨道 AR / 通道 AR / 全屏 PR）。
        let has_view = self.view_mode.show_transport() || has_piano || is_mix;
        if !has_view {
            return;
        }
        let Some(idx) = self.workspace.active_doc else {
            // 有视图控件（AR/PR 模式）但未打开工程：显示欢迎内容而非透明。
            self.show_welcome_content(ui, layout);
            return;
        };
        // 滚动条密度预览：预算内增量重扫脏 key（跟随 track_visible 显隐）。
        self.workspace.documents[idx].sync_density(yinhe_editor_core::density::SYNC_BUDGET);
        // 三视图选框互斥：先于任何渲染执行，保证同一时刻只有一个视图拥有选框。
        self.enforce_sel_rect_exclusivity(idx);
        // 聚焦视图（指针悬停决定；Ctrl+A 等快捷键按它路由）。
        self.update_view_focus(ui, layout);

        let is_playing = self
            .audio_state
            .handle
            .as_ref()
            .map(|a| a.handle.is_playing())
            .unwrap_or(false);
        let mut follow_mode = self.follow_mode;

        // 讲解行选框统计（存在选框时 Some；PR/AR/AM 互斥，单一来源）
        let sel_hint = Self::compute_sel_hint(&self.workspace.documents[idx]);

        // Arrangement view（工程走带；浮动窗口打开时主窗口让位）
        if self.view_mode.show_transport() {
            if self.float_arrange {
                Self::paint_float_yielded(
                    ui,
                    egui::Rect::from_min_max(
                        layout.remaining.min,
                        egui::pos2(
                            layout.remaining.max.x,
                            layout.remaining.min.y + layout.arr_h,
                        ),
                    ),
                );
            } else {
                self.show_arrange_view(ui, layout.remaining, layout.arr_h, &mut follow_mode, false);
            }
        }

        // ── MIX 主区域 ──
        // 通道 AR 已删除（用户决策：与轨道 AR 两套维护成本太高，后续会补
        // 统一的新方案）。MIX 的主区域交给底部面板（混音台/钢琴卷帘/设备链）
        // 占满；底部面板都关着时铺背景，避免透明窗口露出桌面。
        if is_mix && !has_piano && !has_mixer {
            ui.painter()
                .rect_filled(layout.remaining, 0.0, crate::theme::track_bg());
        }
        // 方案 A：音轨结构变化、AR 橡皮擦、AR 拖动、自动化通知、
        // 参数自动化选择窗口等 AR 事件落地，全部在 `show_arrange_view` 内处理
        // （guard 释放后执行，见该方法）。

        // ── 上方主视图与底部面板（钢琴卷帘/混音台）之间的分割条 ──
        // ARRANGE：AR/PR（arr_split）；MIX：通道 AR/底部面板（mix_height）。
        if layout.arr_h > 0.0 && (has_piano || has_mixer) {
            let h_split_rect = egui::Rect::from_min_max(
                egui::pos2(
                    layout.remaining.min.x,
                    layout.remaining.min.y + layout.arr_h,
                ),
                egui::pos2(
                    layout.remaining.max.x,
                    layout.remaining.min.y + layout.arr_h + crate::theme::ISLAND_GAP,
                ),
            );
            // 岛间隙本身就是拖拽区域：不画分割条控件，鼠标悬停时给 resize 光标。
            // 可视线只有 2px；命中区上下各扩 2px，保证好拖。
            let h_split_resp = ui.interact(
                h_split_rect.expand2(egui::vec2(0.0, 2.0)),
                ui.scope_id().with("__h_split_island__"),
                egui::Sense::drag(),
            );
            if h_split_resp.hovered() || h_split_resp.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
            }
            crate::widgets::hint::hover(ui.ctx(), &h_split_resp, t!("hint.pr.auto_split"));
            if h_split_resp.dragged() {
                let total_y = layout.remaining.size().y;
                let delta = h_split_resp.drag_delta().y;
                if has_mixer {
                    // 底部混音台高度（px）：向上拖（delta < 0）变高；拖拽后转为手动高度。
                    self.mix_height_auto = false;
                    let max_h = (total_y - crate::theme::MIN_ARR_HEIGHT - crate::theme::ISLAND_GAP)
                        .max(crate::theme::MIN_ARR_HEIGHT);
                    self.mix_height = (total_y - (layout.arr_h + delta) - crate::theme::ISLAND_GAP)
                        .clamp(crate::theme::MIN_ARR_HEIGHT, max_h);
                } else {
                    let ratio = ((layout.arr_h + delta) / total_y)
                        .clamp(crate::theme::SPLIT_CLAMP_MIN, crate::theme::SPLIT_CLAMP_MAX);
                    self.arr_split = ratio;
                }
            }
            if h_split_resp.double_clicked() {
                // 双击岛间隙 → 还原默认分割
                if has_mixer {
                    // 混音台恢复「随通道数自动高度」。
                    self.mix_height_auto = true;
                } else {
                    self.arr_split = LayoutSettings::default().arr_split;
                }
            }
            if h_split_resp.drag_stopped() || h_split_resp.double_clicked() {
                self.layout_needs_save = true;
            }
        }

        // Pianoroll area（MIX 下与混音台/设备链三选一显示）。
        if has_piano {
            if self.view_mode == ViewMode::Edit && self.float_pianoroll {
                // EDIT 主视图 = 全屏 PR：浮动窗口打开时主窗口让位（GPU 视图单实例）。
                Self::paint_float_yielded(
                    ui,
                    egui::Rect::from_min_max(
                        egui::pos2(layout.remaining.min.x, layout.bottom_y),
                        layout.remaining.max,
                    ),
                );
            } else {
                self.show_pianoroll_split(
                    ui,
                    layout,
                    idx,
                    is_playing,
                    &mut follow_mode,
                    sel_hint.as_ref(),
                );
            }
        }

        // MIX 混音台面板（底部；与钢琴卷帘/设备链三选一，默认打开）。
        if has_mixer {
            let rect = egui::Rect::from_min_max(
                egui::pos2(layout.remaining.min.x, layout.bottom_y),
                layout.remaining.max,
            );
            crate::mix::show(self, ui, rect);
        }

        self.follow_mode = follow_mode;

        // 子控件（网格/轨道区）会铺满矩形；内容画完后把外轮廓角切成圆角。
        // 共享接缝（AR/PR、PR/属性栏、岛/上下栏）的角保持直角，否则两个圆角
        // 夹着 gap 会在接缝处向外张开成喇叭口。
        let has_inspector = layout.right_panel_rect.width() > 1.0;
        if layout.arr_h > 0.0 {
            let ar_rect = egui::Rect::from_min_max(
                layout.remaining.min,
                egui::pos2(
                    layout.remaining.max.x,
                    layout.remaining.min.y + layout.arr_h,
                ),
            );
            super::paint_island_corners(
                ui.painter(),
                ar_rect,
                crate::theme::ISLAND_RADIUS,
                super::IslandCorners {
                    tl: true,
                    tr: !has_inspector,
                    br: !has_piano && !has_inspector,
                    bl: !has_piano,
                },
            );
        }
        if has_piano {
            let pr_rect = egui::Rect::from_min_max(
                egui::pos2(layout.remaining.min.x, layout.bottom_y),
                layout.remaining.max,
            );
            super::paint_island_corners(
                ui.painter(),
                pr_rect,
                crate::theme::ISLAND_RADIUS,
                super::IslandCorners {
                    tl: layout.arr_h <= 0.0,
                    tr: !has_inspector,
                    br: !has_inspector,
                    bl: true,
                },
            );
        }
    }

    /// 主视图已浮动为独立窗口时的占位提示（视图让位）。
    fn paint_float_yielded(ui: &egui::Ui, rect: egui::Rect) {
        ui.painter()
            .rect_filled(rect, 0.0, crate::theme::track_bg());
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            t!("float.yielded"),
            egui::FontId::proportional(crate::theme::BODY_FONT),
            crate::theme::text_muted(),
        );
    }

    /// Show right panel, and request repaint if playing.
    pub(in crate::app) fn show_panels_and_overlays(
        &mut self,
        ui: &mut egui::Ui,
        layout: &LayoutInfo,
    ) {
        // Right panel（rect 来自 Panel::right 占位：整条，dock 不截断）
        if self.right_tab.is_some() {
            let full = layout.right_panel_rect;
            let gap = crate::theme::ISLAND_GAP;
            // 岛间间隙：直接拖这条 4px 工作区缝，不再画分割条控件。
            let gap_rect = egui::Rect::from_min_max(
                egui::pos2(layout.remaining.max.x, layout.remaining.min.y),
                egui::pos2(full.min.x, layout.remaining.max.y),
            );
            let gap_resp = ui.interact(
                gap_rect.expand2(egui::vec2(2.0, 0.0)),
                ui.scope_id().with("__right_island_gap__"),
                egui::Sense::drag(),
            );
            if gap_resp.hovered() || gap_resp.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
            crate::widgets::hint::hover(ui.ctx(), &gap_resp, t!("hint.panel.right_split"));
            if gap_resp.dragged() {
                let max_w = (ui.ctx().viewport_rect().width() - 60.0)
                    .max(crate::theme::RIGHT_PANEL_MIN_WIDTH);
                self.right_panel_width = (self.right_panel_width - gap_resp.drag_delta().x)
                    .clamp(crate::theme::RIGHT_PANEL_MIN_WIDTH, max_w);
            }
            if gap_resp.drag_stopped() || gap_resp.double_clicked() {
                if gap_resp.double_clicked() {
                    self.right_panel_width = LayoutSettings::default().right_panel_width;
                }
                self.layout_needs_save = true;
            }

            // 属性栏岛：上/下各留 4px，右缘留 4px；左侧的 4px 就是上面拖拽的 gap。
            let right_rect = egui::Rect::from_min_max(
                egui::pos2(full.min.x, full.min.y),
                egui::pos2(full.max.x - gap, full.max.y),
            );
            ui.painter()
                .rect_filled(right_rect, 0.0, crate::theme::island_bg());
            let profile = self.profile();
            let doc = self
                .workspace
                .active_doc
                .and_then(|idx| self.workspace.documents.get_mut(idx));
            let (
                changed,
                jump_request,
                history_jump,
                width_drag_ended,
                mixer_changed,
                routing_changed,
                synth_config,
            ) = crate::right_panel::show(
                ui,
                right_rect,
                &mut self.right_panel_width,
                &mut self.right_tab,
                &mut self.right_panel_layout,
                self.view_mode == crate::chrome::mode_bar::ViewMode::Mix,
                profile,
                doc,
                self.audio_state.handle.as_ref(),
                &mut self.event_browser_state,
                &mut self.info_content,
                self.automation_drag_ghost,
            );
            if let Some(ch) = synth_config {
                self.mix.synth_config_for = Some(ch);
                crate::chrome::dialog::raise_viewport(
                    ui.ctx(),
                    crate::dialogs::synth_config::viewport_id(ch),
                );
            }
            if routing_changed {
                // 音频目标（LC / AP / ---）改变：ChannelLayout 可能新增/删除
                // LC 通道，必须强制重建引擎；随后全量推混音参数。
                self.teardown_audio();
                if let Some(idx) = self.workspace.active_doc {
                    self.sync_track_lc_racks(idx);
                    self.push_mixer_state_to_engine(idx);
                }
            }
            if changed {
                // 右栏改动（改 port/channel、图层拖动排序）→ 统一走 notify：
                // 通道集合真的变了才 teardown 重建，重排等只 reload_notes。
                self.notify_audio_model_changed();
                // 通道归属/主输出变化在通道集合不变时只走 notify，
                // 这里补一次混音全量推送，保证引擎输出路由同步。
                if let Some(idx) = self.workspace.active_doc {
                    self.sync_track_lc_racks(idx);
                    self.push_mixer_state_to_engine(idx);
                }
            }
            if mixer_changed {
                // 通道属性面板：推子/声像/M/S/主输出等只改混音参数，
                // 不需要重建音频模型（与混音台 apply_strip 同一 undo 合并路径）。
                if let Some(idx) = self.workspace.active_doc {
                    self.note_mixer_edit(t!("undo.mix_param").as_ref());
                    self.workspace.documents[idx].mark_mixer_dirty();
                    if !changed {
                        self.push_mixer_state_to_engine(idx);
                    }
                }
            }
            if width_drag_ended {
                self.layout_needs_save = true;
            }
            if let Some(req) = jump_request {
                self.handle_jump_request(req, layout);
            }
            if let Some(target) = history_jump {
                self.jump_history_to(target);
            }
            super::paint_island_corners(
                ui.painter(),
                right_rect,
                crate::theme::ISLAND_RADIUS,
                super::IslandCorners {
                    tr: true,
                    br: true,
                    ..Default::default()
                },
            );
        }

        // Request repaint during playback (or while waiting for audio thread to start)
        let is_audio_playing = self
            .audio_state
            .handle
            .as_ref()
            .map(|a| a.handle.is_playing())
            .unwrap_or(false);
        // macOS: 播放时阻止 App Nap（防止系统降低定时器精度导致播放卡顿），
        // 仅在播放状态翻转时调用平台 API。
        let playing = is_audio_playing || self.audio_state.pending_playback;
        if playing != self.app_nap_active {
            self.app_nap_active = playing;
            crate::platform::set_app_nap_enabled(playing);
        }
        // macOS: 窗口被完全遮挡时暂停动画重绘省 CPU/电（音频在独立线程继续播）。
        // 恢复可见时 Occluded(false) 事件会触发一次重绘，playhead 按 anchor+Instant 重算，不会跳帧丢位置。
        let occluded = ui.ctx().input(|i| i.viewport().occluded == Some(true));
        if playing && !occluded {
            ui.ctx().request_repaint();
        }
    }

    /// 帧末：把当前布局值同步进设置（内存），拖拽结束/切换帧写盘一次。
    /// 拖拽过程中值每帧变化但不置标志，避免拖拽时每帧刷盘。
    pub(in crate::app) fn sync_layout_settings(&mut self) {
        let l = &mut self.audio_settings.layout;
        l.right_panel_width = self.right_panel_width;
        l.arr_split = self.arr_split;
        l.transport_panel_width = self.transport_panel_width;
        l.show_pianoroll_in_arrange = self.show_pianoroll_in_arrange;
        l.show_bottom_dock = self.show_bottom_dock;
        l.bottom_dock_height = self.bottom_dock_height;
        l.show_mixer_panel = self.show_mixer_panel;
        l.mix_height = self.mix_height;
        l.show_meter_panel = self.show_meter_panel;
        l.meter_height = self.meter_height;
        l.meter_modules = self.meter_panel.layout().to_vec();
        l.mix_height_auto = self.mix_height_auto;
        l.float_pianoroll = yinhe_editor_core::audio_settings::FloatPanelState {
            floating: self.float_pianoroll,
            rect: self.float_pianoroll_rect.map(floating::rect_to_arr),
        };
        l.float_bottom_dock = yinhe_editor_core::audio_settings::FloatPanelState {
            floating: self.float_bottom_dock,
            rect: self.float_bottom_dock_rect.map(floating::rect_to_arr),
        };
        l.float_mixer = yinhe_editor_core::audio_settings::FloatPanelState {
            floating: self.float_mixer,
            rect: self.float_mixer_rect.map(floating::rect_to_arr),
        };
        l.float_arrange = yinhe_editor_core::audio_settings::FloatPanelState {
            floating: self.float_arrange,
            rect: self.float_arrange_rect.map(floating::rect_to_arr),
        };
        l.float_meter = yinhe_editor_core::audio_settings::FloatPanelState {
            floating: self.float_meter,
            rect: self.float_meter_rect.map(floating::rect_to_arr),
        };
        l.right_panel_layout = self.right_panel_layout.clone();
        if self.layout_needs_save {
            self.audio_settings.save();
            self.layout_needs_save = false;
        }
    }

    /// 把设置里的布局应用到 App 字段（切工作区恢复该工作区的布局）。
    pub(in crate::app) fn apply_layout_settings(&mut self) {
        let l = self.audio_settings.layout.clone();
        self.right_panel_width = l.right_panel_width;
        self.arr_split = l.arr_split;
        self.transport_panel_width = l.transport_panel_width;
        self.show_pianoroll_in_arrange = l.show_pianoroll_in_arrange;
        self.show_bottom_dock = l.show_bottom_dock;
        self.bottom_dock_height = l.bottom_dock_height;
        self.show_mixer_panel = l.show_mixer_panel;
        self.mix_height = l.mix_height;
        self.show_meter_panel = l.show_meter_panel;
        self.meter_height = l.meter_height;
        self.mix_height_auto = l.mix_height_auto;
        self.meter_panel.load_layout(&l.meter_modules);
        self.float_pianoroll = l.float_pianoroll.floating;
        self.float_bottom_dock = l.float_bottom_dock.floating;
        self.float_mixer = l.float_mixer.floating;
        self.float_arrange = l.float_arrange.floating;
        self.float_meter = l.float_meter.floating;
        self.float_pianoroll_rect = l.float_pianoroll.rect.map(floating::arr_to_rect);
        self.float_bottom_dock_rect = l.float_bottom_dock.rect.map(floating::arr_to_rect);
        self.float_mixer_rect = l.float_mixer.rect.map(floating::arr_to_rect);
        self.float_arrange_rect = l.float_arrange.rect.map(floating::arr_to_rect);
        self.float_meter_rect = l.float_meter.rect.map(floating::arr_to_rect);
        self.right_panel_layout = l.right_panel_layout;
    }
}
