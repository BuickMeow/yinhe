#![allow(unused_imports)]
use crate::app::App;
use crate::app::floating;
use crate::arrange;
use crate::piano_view;
use crate::selection::panel::selected_am_events;
use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::audio_settings::LayoutSettings;
use yinhe_editor_core::batch_ops::summarize_selected;
use yinhe_editor_core::profile::Cap;
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_types::time_format::{format_tick_bar_beat_with_time_sig, measure_ticks};
use yinhe_types::{AnchorSelRect, NoteSource, VelocityEdit};

use super::LayoutInfo;
use yinhe_editor_core::sel_hint::SelHintInfo;

mod interaction;
mod views;

use interaction::*;
pub(crate) use views::show_pr_blocked_hint;
use views::*;

/// 双击岛分割线重置布局字段的过渡状态 key（egui temp data）。
const RESET_LEFT_WIDTH_ID: &str = "layout_reset_left_panel_width";
const RESET_RIGHT_WIDTH_ID: &str = "layout_reset_right_panel_width";
const RESET_ARR_SPLIT_ID: &str = "layout_reset_arr_split";
const RESET_MIX_HEIGHT_ID: &str = "layout_reset_mix_height";

/// 在受限裁剪区内执行绘制：岛显示/收起滑动时内容保持完整高度，
/// 仅由当前槽位裁剪，避免内部底栏/滚动条随收缩移出边界。
fn with_clip_rect(ui: &mut egui::Ui, clip: egui::Rect, f: impl FnOnce(&mut egui::Ui)) {
    let prev = ui.clip_rect();
    ui.set_clip_rect(prev.intersect(clip));
    f(ui);
    ui.set_clip_rect(prev);
}

impl App {
    /// 推进左右栏宽度、AR 分割比例、混音台高度的双击重置缓动。
    /// 必须在占位/布局计算之前调用；用户中途拖拽会取消对应过渡。
    pub(in crate::app) fn apply_layout_reset_animations(&mut self, ctx: &egui::Context) {
        use crate::ui_kit::animation;
        if animation::step_reset_anim(
            ctx,
            egui::Id::unique(RESET_LEFT_WIDTH_ID),
            &mut self.layout.left_panel_width,
        ) {
            self.layout_needs_save = true;
        }
        if animation::step_reset_anim(
            ctx,
            egui::Id::unique(RESET_RIGHT_WIDTH_ID),
            &mut self.layout.right_panel_width,
        ) {
            self.layout_needs_save = true;
        }
        if animation::step_reset_anim(
            ctx,
            egui::Id::unique(RESET_ARR_SPLIT_ID),
            &mut self.layout.arr_split,
        ) {
            self.layout_needs_save = true;
        }
        if animation::step_reset_anim(
            ctx,
            egui::Id::unique(RESET_MIX_HEIGHT_ID),
            &mut self.layout.mix_height,
        ) {
            self.layout.mix_height_auto = true;
            self.layout_needs_save = true;
        }
    }

    /// 双击混音台分割线：从当前高度缓出到随通道数自动高度。
    fn start_mix_height_reset(&mut self, ctx: &egui::Context, layout: &LayoutInfo) {
        use crate::ui_kit::animation;
        let auto = crate::mix::auto_panel_height();
        let heights = super::stack_heights(
            layout.remaining.height(),
            layout.arr_rect.is_positive(),
            layout.piano_rect.is_positive(),
            true,
            self.layout.arr_split,
            auto,
        );
        // 动画期间先保持手动标记，避免 compute_layout 立即覆盖为自动高度；
        // 到目标后恢复自动标记并保存最终值。
        self.layout.mix_height_auto = false;
        let immediate = animation::start_reset_anim(
            ctx,
            egui::Id::unique(RESET_MIX_HEIGHT_ID),
            &mut self.layout.mix_height,
            heights.mixer,
            animation::duration::PANEL,
        );
        if immediate {
            self.layout.mix_height_auto = true;
            self.layout_needs_save = true;
        }
    }

    /// Show the main content area: arrangement view, pianoroll, and note drag handling.
    pub(in crate::app) fn show_main_content(&mut self, ui: &mut egui::Ui, layout: &LayoutInfo) {
        let has_arr = layout.arr_rect.is_positive();
        let has_piano = layout.piano_rect.is_positive();
        let has_mixer = layout.mixer_rect.is_positive();

        // 主内容区背景和 Title/Transport/Mode Bar 统一用 workspace_bg。
        // 岛与岛之间的分隔不靠矩形填缝，而是靠每座岛向外 ISLAND_CORNER_MASK 的遮罩描边：
        // 描边与背景同色，只负责把贴边内容的方角裁成圆形。
        ui.painter()
            .rect_filled(layout.workspace_rect, 0.0, crate::theme::workspace_bg());

        if self.docs.workspace_mut().active_doc.is_none() {
            // 没有工程：欢迎页接管主区域（不能透明，否则露出桌面）。
            self.show_welcome_content(ui, layout);
            return;
        }
        // 没有任何视图（理论上被开关保护，保留兜底）：只铺背景。
        if !has_arr && !has_piano && !has_mixer {
            return;
        }
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        // 滚动条密度预览：预算内增量重扫脏 key（跟随 track_visible 显隐）。
        self.docs.workspace_mut().documents[idx]
            .sync_density(yinhe_editor_core::density::SYNC_BUDGET);
        // 三视图选框互斥：先于任何渲染执行，保证同一时刻只有一个视图拥有选框。
        self.enforce_sel_rect_exclusivity(idx);
        // 聚焦视图（指针悬停决定；Ctrl+A 等快捷键按它路由）。
        self.update_view_focus(ui, layout);

        let is_playing = self
            .audio
            .state
            .handle
            .as_ref()
            .map(|a| a.handle.is_playing())
            .unwrap_or(false);
        let mut follow_mode = self.follow_mode;

        // 讲解行选框统计（存在选框时 Some；PR/AR/AM 互斥，单一来源）
        let sel_hint = yinhe_editor_core::sel_hint::compute_sel_hint(
            &self.docs.workspace_mut().documents[idx],
        );

        // Arrangement view（工程走带；浮动窗口打开时主窗口让位）
        if has_arr {
            if self.layout.float_arrange {
                Self::paint_float_yielded(ui, layout.arr_rect);
            } else {
                with_clip_rect(ui, layout.arr_rect, |ui| {
                    self.show_arrange_view(
                        ui,
                        layout.arr_content_rect,
                        layout.arr_content_rect.height(),
                        &mut follow_mode,
                        false,
                        sel_hint.as_ref(),
                    );
                });
            }
        }

        // 方案 A：音轨结构变化、AR 橡皮擦、AR 拖动、自动化通知、
        // 参数自动化选择窗口等 AR 事件落地，全部在 `show_arrange_view` 内处理
        // （guard 释放后执行，见该方法）。

        // ── 岛间隙分割条：AR|底部、PR|MIX ──
        // 内容贴边，所以分隔带就是两座岛之间的 4px gap；
        // 不能再向上下扩命中区，否则会压到 AR 横向滚动条和 PR 工具栏。
        if has_arr && (has_piano || has_mixer) {
            let below_top = if has_piano {
                layout.piano_rect.min.y
            } else {
                layout.mixer_rect.min.y
            };
            let h_split_rect = egui::Rect::from_min_max(
                egui::pos2(layout.arr_rect.min.x, layout.arr_rect.max.y),
                egui::pos2(layout.arr_rect.max.x, below_top),
            );
            // 岛间隙本身就是拖拽区域：不画分割条控件，鼠标悬停时给 resize 光标。
            let h_split_resp =
                crate::widgets::split_handle::gap(ui, "__h_split_island__", h_split_rect);
            if h_split_resp.hovered() || h_split_resp.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
            }
            crate::widgets::hint::hover(ui.ctx(), &h_split_resp, t!("hint.pr.auto_split"));
            if h_split_resp.dragged() {
                super::cancel_island_show_anim(ui.ctx());
                let total_y = layout.remaining.size().y;
                let delta = h_split_resp.drag_delta().y;
                if has_piano {
                    crate::ui_kit::animation::cancel_reset_anim(
                        ui.ctx(),
                        egui::Id::unique(RESET_ARR_SPLIT_ID),
                    );
                    // arr_split 是 AR 的高度比例：向下拖（delta > 0）AR 变高、PR 变矮。
                    let ratio = ((layout.arr_rect.height() + delta) / total_y)
                        .clamp(crate::theme::SPLIT_CLAMP_MIN, crate::theme::SPLIT_CLAMP_MAX);
                    self.layout.arr_split = ratio;
                } else {
                    // 只有混音台：间隙在 AR 与混音台之间，拖拽改混音台高度。
                    crate::ui_kit::animation::cancel_reset_anim(
                        ui.ctx(),
                        egui::Id::unique(RESET_MIX_HEIGHT_ID),
                    );
                    self.drag_mixer_height(layout, delta);
                }
            }
            if h_split_resp.double_clicked() {
                if has_piano {
                    // 双击岛间隙 → 缓出还原默认分割
                    let immediate = crate::ui_kit::animation::start_reset_anim(
                        ui.ctx(),
                        egui::Id::unique(RESET_ARR_SPLIT_ID),
                        &mut self.layout.arr_split,
                        LayoutSettings::default().arr_split,
                        crate::ui_kit::animation::duration::PANEL,
                    );
                    if immediate {
                        self.layout_needs_save = true;
                    }
                } else {
                    // 混音台缓出恢复「随通道数自动高度」。
                    self.start_mix_height_reset(ui.ctx(), layout);
                }
            }
            if h_split_resp.drag_stopped() {
                self.layout_needs_save = true;
            }
        }
        // PR 与 MIX 之间的间隙：拖拽改混音台高度，双击恢复自动。
        if has_piano && has_mixer {
            let h_split_rect = egui::Rect::from_min_max(
                egui::pos2(layout.piano_rect.min.x, layout.piano_rect.max.y),
                egui::pos2(layout.piano_rect.max.x, layout.mixer_rect.min.y),
            );
            let resp =
                crate::widgets::split_handle::gap(ui, "__pr_mix_split_island__", h_split_rect);
            if resp.hovered() || resp.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
            }
            crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.pr.auto_split"));
            if resp.dragged() {
                super::cancel_island_show_anim(ui.ctx());
                crate::ui_kit::animation::cancel_reset_anim(
                    ui.ctx(),
                    egui::Id::unique(RESET_MIX_HEIGHT_ID),
                );
                self.drag_mixer_height(layout, resp.drag_delta().y);
            }
            if resp.double_clicked() {
                self.start_mix_height_reset(ui.ctx(), layout);
            }
            if resp.drag_stopped() {
                self.layout_needs_save = true;
            }
        }

        // Pianoroll area（可按开关与走带/混音台同时显示）。
        if has_piano {
            if self.layout.show_pianoroll_in_arrange
                && !self.layout.show_arrange
                && self.layout.float_pianoroll
            {
                // PR 是主视图：浮动窗口打开时主窗口让位（GPU 视图单实例）。
                crate::view_interaction::clear_hud_rect(ui.ctx());
                Self::paint_float_yielded(ui, layout.piano_rect);
            } else {
                with_clip_rect(ui, layout.piano_rect, |ui| {
                    self.show_pianoroll_split(
                        ui,
                        layout.piano_content_rect,
                        layout.piano_capacity_rect,
                        idx,
                        is_playing,
                        &mut follow_mode,
                        sel_hint.as_ref(),
                    );
                });
            }
        } else {
            crate::view_interaction::clear_hud_rect(ui.ctx());
        }

        // 混音台面板（底部；可单独或与钢琴卷帘/走带同开）。
        if has_mixer {
            with_clip_rect(ui, layout.mixer_rect, |ui| {
                crate::mix::show(self, ui, layout.mixer_content_rect);
            });
        }

        // 岛外圆角遮罩：内容贴边画完后沿圆角向外描 workspace_bg。
        // 宽度必须盖过圆角弧外的方形角（见 ISLAND_CORNER_MASK），否则方角会漏出内容色。
        for island in [layout.arr_rect, layout.piano_rect, layout.mixer_rect] {
            if island.is_positive() {
                ui.painter().rect_stroke(
                    island,
                    crate::theme::ISLAND_RADIUS,
                    egui::Stroke::new(
                        crate::theme::ISLAND_CORNER_MASK,
                        crate::theme::workspace_bg(),
                    ),
                    egui::StrokeKind::Outside,
                );
            }
        }

        self.follow_mode = follow_mode;
    }

    /// 拖拽分割条调整混音台高度（向上拖变高；拖后转为手动高度）。
    fn drag_mixer_height(&mut self, layout: &LayoutInfo, delta: f32) {
        self.layout.mix_height_auto = false;
        let total_y = layout.remaining.size().y;
        let max_h = (total_y
            - layout.arr_rect.height()
            - layout.piano_rect.height()
            - crate::theme::ISLAND_GAP)
            .max(crate::theme::MIN_ARR_HEIGHT);
        self.layout.mix_height =
            (self.layout.mix_height - delta).clamp(crate::theme::MIN_ARR_HEIGHT, max_h);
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
        // Left panel（rect 来自 Panel::left 占位：整条，dock 不截断）
        if layout.left_panel_rect.is_positive() {
            let full = layout.left_panel_rect;
            let gap = crate::theme::ISLAND_GAP;
            let edge = crate::theme::WINDOW_EDGE_PAD;
            let open = self.layout.left_panel_open;
            let slide = super::panel_slide_progress(ui.ctx(), super::LEFT_PANEL_ANIM_ID, open);
            if slide > 0.0 {
                // 岛保持完整目标宽度，随进度从左侧滑入/滑出；主内容区域由占位宽平滑变化。
                let island_w = self.layout.left_panel_width;
                let left_x = full.min.x + edge - (1.0 - slide) * (edge + island_w);
                let left_rect = egui::Rect::from_min_max(
                    egui::pos2(left_x, full.min.y),
                    egui::pos2(left_x + island_w, full.max.y),
                );
                let visible = left_rect.intersect(full);
                if open {
                    let gap_rect = egui::Rect::from_min_max(
                        egui::pos2(left_rect.max.x, layout.remaining.min.y),
                        egui::pos2(layout.remaining.min.x, layout.remaining.max.y),
                    );
                    let gap_resp =
                        crate::widgets::split_handle::gap(ui, "__left_island_gap__", gap_rect);
                    if gap_resp.hovered() || gap_resp.dragged() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                    }
                    crate::widgets::hint::hover(ui.ctx(), &gap_resp, t!("hint.panel.left_split"));
                    if gap_resp.dragged() {
                        crate::ui_kit::animation::cancel_reset_anim(
                            ui.ctx(),
                            egui::Id::unique(RESET_LEFT_WIDTH_ID),
                        );
                        let pad = gap + edge;
                        let max_w = ((ui.ctx().viewport_rect().width() * 0.45) - pad)
                            .max(crate::theme::RIGHT_PANEL_MIN_WIDTH);
                        self.layout.left_panel_width = (self.layout.left_panel_width
                            + gap_resp.drag_delta().x)
                            .clamp(crate::theme::RIGHT_PANEL_MIN_WIDTH, max_w);
                    }
                    if gap_resp.drag_stopped() {
                        self.layout_needs_save = true;
                    }
                    if gap_resp.double_clicked() {
                        let immediate = crate::ui_kit::animation::start_reset_anim(
                            ui.ctx(),
                            egui::Id::unique(RESET_LEFT_WIDTH_ID),
                            &mut self.layout.left_panel_width,
                            LayoutSettings::default().left_panel_width,
                            crate::ui_kit::animation::duration::PANEL,
                        );
                        if immediate {
                            self.layout_needs_save = true;
                        }
                    }
                }
                ui.painter()
                    .rect_filled(full, 0.0, crate::theme::workspace_bg());
                ui.painter()
                    .rect_filled(left_rect, 0.0, crate::theme::island_bg());
                let profile = self.profile();
                let is_mix = self.cap(Cap::MixerView) && self.layout.show_mixer_panel;
                let active_tool = self.active_tool;
                let temp_left = self.layout.sidebar_temp.and_then(|(side, kind)| {
                    (side == crate::right_panel::dock::DockSide::Left).then_some(kind)
                });
                let field_left = self.layout.sidebar_field_focus.and_then(|(side, field)| {
                    (side == crate::right_panel::dock::DockSide::Left).then_some(field)
                });
                let doc = self
                    .docs
                    .workspace_mut()
                    .active_doc
                    .and_then(|idx| self.docs.workspace_mut().documents.get_mut(idx));
                let out = ui
                    .push_id("left_panel_island", |ui| {
                        ui.set_clip_rect(visible.intersect(ui.clip_rect()));
                        crate::right_panel::show_left_system(
                            ui,
                            left_rect,
                            &mut self.layout.left_panel_layout,
                            &mut self.layout.right_panel_layout,
                            is_mix,
                            profile,
                            doc,
                            Some(self.settings.audio_mut()),
                            self.audio.state.handle.as_ref(),
                            &mut self.event_browser_state,
                            &mut self.layout.info_content,
                            self.automation_drag_ghost,
                            Some(&mut self.layout.edit_hud),
                            active_tool,
                            yinhe_editor_core::audio_settings::ui_session::PanelContainer::Left,
                            temp_left,
                            field_left,
                        )
                    })
                    .inner;
                ui.painter().with_clip_rect(full).rect_stroke(
                    left_rect,
                    crate::theme::ISLAND_RADIUS,
                    egui::Stroke::new(
                        crate::theme::ISLAND_CORNER_MASK,
                        crate::theme::workspace_bg(),
                    ),
                    egui::StrokeKind::Outside,
                );
                if out.changed {
                    self.notify_audio_model_changed();
                }
                if out.soundfont_changed {
                    self.settings.audio_mut().save();
                    self.sync_soundfonts_online();
                }
                if out.layout_changed {
                    self.layout_needs_save = true;
                }
                if let Some(kind) = out.temp_pin {
                    self.layout.sidebar_temp = None;
                    self.layout.right_panel_layout.remove_tab(kind);
                    self.layout.left_panel_layout.add_tab(kind, 0);
                    self.layout_needs_save = true;
                }
                if out.temp_close {
                    self.layout.sidebar_temp = None;
                }
                if out.field_focus_consumed {
                    self.layout.sidebar_field_focus = None;
                }
                if !out.requests.is_empty() {
                    self.handle_hud_requests(ui.ctx(), out.requests);
                }
                let sidebar_task_host = matches!(
                    self.layout.edit_hud.task_host,
                    yinhe_editor_core::audio_settings::ui_session::PanelContainer::Left
                        | yinhe_editor_core::audio_settings::ui_session::PanelContainer::Right
                );
                if sidebar_task_host {
                    if self.layout.edit_hud.humanize_task.is_some() || out.task_action.is_some() {
                        self.handle_humanize_task_result(
                            ui.ctx(),
                            out.task_action,
                            out.task_audition_toggled,
                        );
                    }
                    if self.layout.edit_hud.precision_task.is_some()
                        || out.precision_action.is_some()
                    {
                        self.handle_precision_task_result(
                            ui.ctx(),
                            out.precision_action,
                            out.precision_changed,
                        );
                    }
                }
                if let Some(track_idx) = out.automation_picker_req {
                    self.open_automation_picker(ui.ctx(), track_idx);
                }
                if self.cap(Cap::MixerView)
                    && let Some(context) = out.dock_req
                    && let Some(idx) = self.docs.workspace_mut().active_doc
                {
                    crate::mix::open_dock_context(self, idx, context);
                }
                if let Some(req) = out.jump_request {
                    self.handle_jump_request(req, layout);
                }
                if let Some(target) = out.history_jump {
                    self.jump_history_to(target);
                }
            }
        }

        // Right panel（rect 来自 Panel::right 占位：整条，dock 不截断）
        let right_open = self.layout.right_tab.is_some();
        if layout.right_panel_rect.is_positive() {
            let full = layout.right_panel_rect;
            let gap = crate::theme::ISLAND_GAP;
            let edge = crate::theme::WINDOW_EDGE_PAD;
            let slide =
                super::panel_slide_progress(ui.ctx(), super::RIGHT_PANEL_ANIM_ID, right_open);
            if slide > 0.0 {
                // 岛保持完整目标宽度，随进度从右侧滑入/滑出。
                let island_w = self.layout.right_panel_width;
                let shift = (1.0 - slide) * (edge + island_w);
                let right_x = full.max.x - edge - island_w + shift;
                let right_rect = egui::Rect::from_min_max(
                    egui::pos2(right_x, full.min.y),
                    egui::pos2(right_x + island_w, full.max.y),
                );
                let visible = right_rect.intersect(full);
                if right_open {
                    // 内容贴边，分隔带就是主内容岛与右栏岛之间的 4px gap；
                    // 不能再向两侧扩命中区，否则会压到 PR 垂直滚动条和右栏标签。
                    let gap_rect = egui::Rect::from_min_max(
                        egui::pos2(layout.remaining.max.x, layout.remaining.min.y),
                        egui::pos2(right_rect.min.x, layout.remaining.max.y),
                    );
                    let gap_resp =
                        crate::widgets::split_handle::gap(ui, "__right_island_gap__", gap_rect);
                    if gap_resp.hovered() || gap_resp.dragged() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                    }
                    crate::widgets::hint::hover(ui.ctx(), &gap_resp, t!("hint.panel.right_split"));
                    if gap_resp.dragged() {
                        crate::ui_kit::animation::cancel_reset_anim(
                            ui.ctx(),
                            egui::Id::unique(RESET_RIGHT_WIDTH_ID),
                        );
                        let pad = gap + edge;
                        let max_w = (ui.ctx().viewport_rect().width() - 60.0 - pad)
                            .max(crate::theme::RIGHT_PANEL_MIN_WIDTH);
                        self.layout.right_panel_width = (self.layout.right_panel_width
                            - gap_resp.drag_delta().x)
                            .clamp(crate::theme::RIGHT_PANEL_MIN_WIDTH, max_w);
                    }
                    if gap_resp.drag_stopped() {
                        self.layout_needs_save = true;
                    }
                    if gap_resp.double_clicked() {
                        let immediate = crate::ui_kit::animation::start_reset_anim(
                            ui.ctx(),
                            egui::Id::unique(RESET_RIGHT_WIDTH_ID),
                            &mut self.layout.right_panel_width,
                            LayoutSettings::default().right_panel_width,
                            crate::ui_kit::animation::duration::PANEL,
                        );
                        if immediate {
                            self.layout_needs_save = true;
                        }
                    }
                }

                // 属性栏岛：右缘留 8px（看齐 playback bar）；左侧的 4px 就是上面拖拽的 gap。
                // 和 AR/PR 一样，内容贴边，画完后再沿圆角向外描边。
                ui.painter()
                    .rect_filled(full, 0.0, crate::theme::workspace_bg());
                ui.painter()
                    .rect_filled(right_rect, 0.0, crate::theme::island_bg());
                let old_clip = ui.clip_rect();
                ui.set_clip_rect(visible.intersect(old_clip));
                let profile = self.profile();
                let is_mix = self.cap(Cap::MixerView) && self.layout.show_mixer_panel;
                let active_tool = self.active_tool;
                let temp_right = self.layout.sidebar_temp.and_then(|(side, kind)| {
                    (side == crate::right_panel::dock::DockSide::Right).then_some(kind)
                });
                let field_right = self.layout.sidebar_field_focus.and_then(|(side, field)| {
                    (side == crate::right_panel::dock::DockSide::Right).then_some(field)
                });
                let mut local_tab = self
                    .layout
                    .right_tab
                    .or(Some(crate::panel_state::RightTab::Info));
                let doc = self
                    .docs
                    .workspace_mut()
                    .active_doc
                    .and_then(|idx| self.docs.workspace_mut().documents.get_mut(idx));
                let out = crate::right_panel::show_system(
                    ui,
                    right_rect,
                    &mut self.layout.right_panel_width,
                    &mut local_tab,
                    &mut self.layout.right_panel_layout,
                    &mut self.layout.left_panel_layout,
                    is_mix,
                    profile,
                    doc,
                    Some(self.settings.audio_mut()),
                    self.audio.state.handle.as_ref(),
                    &mut self.event_browser_state,
                    &mut self.layout.info_content,
                    self.automation_drag_ghost,
                    Some(&mut self.layout.edit_hud),
                    active_tool,
                    yinhe_editor_core::audio_settings::ui_session::PanelContainer::Right,
                    temp_right,
                    field_right,
                );
                ui.set_clip_rect(old_clip);
                ui.painter().with_clip_rect(full).rect_stroke(
                    right_rect,
                    crate::theme::ISLAND_RADIUS,
                    egui::Stroke::new(
                        crate::theme::ISLAND_CORNER_MASK,
                        crate::theme::workspace_bg(),
                    ),
                    egui::StrokeKind::Outside,
                );
                if let Some(ch) = out.open_synth_config {
                    self.mix_host.ui.synth_config_for = Some(ch);
                    crate::dialog::raise_viewport(
                        ui.ctx(),
                        crate::dialogs::synth_config::viewport_id(ch),
                    );
                }
                if out.routing_changed {
                    self.teardown_audio();
                    if let Some(idx) = self.docs.workspace_mut().active_doc {
                        self.sync_track_lc_racks(idx);
                        self.push_mixer_state_to_engine(idx);
                    }
                }
                if out.changed {
                    self.notify_audio_model_changed();
                    if let Some(idx) = self.docs.workspace_mut().active_doc {
                        self.sync_track_lc_racks(idx);
                        self.push_mixer_state_to_engine(idx);
                    }
                }
                if out.soundfont_changed {
                    self.settings.audio_mut().save();
                    self.sync_soundfonts_online();
                }
                if out.mixer_changed {
                    let label = t!("undo.mix_param").to_string();
                    if let Some(idx) = self.docs.workspace_mut().active_doc {
                        if let Some(before) = out.mixer_before {
                            self.note_mixer_edit_before(&label, before);
                        } else {
                            self.note_mixer_edit(&label);
                        }
                        self.docs.workspace_mut().documents[idx].mark_mixer_dirty();
                        if !out.changed {
                            self.push_mixer_state_to_engine(idx);
                        }
                    }
                }
                if out.layout_changed {
                    self.layout_needs_save = true;
                }
                if let Some(kind) = out.temp_pin {
                    self.layout.sidebar_temp = None;
                    self.layout.left_panel_layout.remove_tab(kind);
                    self.layout.right_panel_layout.add_tab(kind, 0);
                    self.layout_needs_save = true;
                }
                if out.temp_close {
                    self.layout.sidebar_temp = None;
                }
                if out.field_focus_consumed {
                    self.layout.sidebar_field_focus = None;
                }
                if !out.requests.is_empty() {
                    self.handle_hud_requests(ui.ctx(), out.requests);
                }
                let sidebar_task_host = matches!(
                    self.layout.edit_hud.task_host,
                    yinhe_editor_core::audio_settings::ui_session::PanelContainer::Left
                        | yinhe_editor_core::audio_settings::ui_session::PanelContainer::Right
                );
                if sidebar_task_host {
                    if self.layout.edit_hud.humanize_task.is_some() || out.task_action.is_some() {
                        self.handle_humanize_task_result(
                            ui.ctx(),
                            out.task_action,
                            out.task_audition_toggled,
                        );
                    }
                    if self.layout.edit_hud.precision_task.is_some()
                        || out.precision_action.is_some()
                    {
                        self.handle_precision_task_result(
                            ui.ctx(),
                            out.precision_action,
                            out.precision_changed,
                        );
                    }
                }
                if let Some(track_idx) = out.automation_picker_req {
                    self.open_automation_picker(ui.ctx(), track_idx);
                }
                if self.cap(Cap::MixerView)
                    && let Some(context) = out.dock_req
                    && let Some(idx) = self.docs.workspace_mut().active_doc
                {
                    crate::mix::open_dock_context(self, idx, context);
                }
                if let Some(req) = out.jump_request {
                    self.handle_jump_request(req, layout);
                }
                if let Some(target) = out.history_jump {
                    self.jump_history_to(target);
                }
            }
        }

        // 音符/选区右键编辑弹层（属性字段 + 原命令菜单）。
        if let Some(idx) = self.docs.workspace_mut().active_doc {
            let outcome = self
                .docs
                .workspace_mut()
                .documents
                .get_mut(idx)
                .map(|doc| crate::piano_view::note_popup::show(ui.ctx(), doc))
                .unwrap_or_default();
            if outcome.changed {
                self.notify_audio_model_changed();
            }
            if let Some(action) = outcome.action {
                self.apply_timeline_menu_actions(ui.ctx(), vec![action]);
            }
        }

        // AR MIDI Clip / 音频片段右键编辑弹层（字段 + 原专用菜单）。
        if let Some(idx) = self.docs.workspace_mut().active_doc {
            let outcome = self
                .docs
                .workspace_mut()
                .documents
                .get_mut(idx)
                .map(|doc| crate::arrange::clip_popup::show(ui.ctx(), doc))
                .unwrap_or_default();
            if outcome.audio_changed {
                self.notify_audio_model_changed();
            }
            if let Some(action) = outcome.timeline_action {
                self.apply_timeline_menu_actions(ui.ctx(), vec![action]);
            }
            if let Some(cmd) = outcome.audio_command
                && let Some(doc) = self.docs.workspace_mut().documents.get_mut(idx)
            {
                crate::arrange::apply_audio_edit_commands(doc, &self.audio.library, vec![cmd]);
                self.notify_audio_model_changed();
            }
        }

        // 事件顶栏 / Loop 右键编辑弹层。
        if let Some(idx) = self.docs.workspace_mut().active_doc {
            let outcome = self
                .docs
                .workspace_mut()
                .documents
                .get_mut(idx)
                .map(|doc| crate::widgets::event_row_popup::show(ui.ctx(), doc))
                .unwrap_or_default();
            if outcome.audio_changed {
                self.notify_audio_model_changed();
            }
            if outcome.loop_changed {
                self.sync_loop_to_engine();
            }
        }

        // 自动化线段右键形状菜单。
        if let Some(idx) = self.docs.workspace_mut().active_doc {
            let changed = self
                .docs
                .workspace_mut()
                .documents
                .get_mut(idx)
                .map(|doc| crate::widgets::segment_popup::show(ui.ctx(), doc))
                .unwrap_or(false);
            if changed {
                self.notify_audio_model_changed();
            }
        }

        // 锚点右键 popup（编辑字段 + 原右键菜单，AR / AM 共用）：此处可安全拿到活动文档可变借用。
        if let Some(idx) = self.docs.workspace_mut().active_doc {
            let outcome = self
                .docs
                .workspace_mut()
                .documents
                .get_mut(idx)
                .map(|doc| crate::anchor_popup::show(ui.ctx(), doc))
                .unwrap_or_default();
            if outcome.changed {
                self.notify_audio_model_changed();
            }
            if let Some(action) = outcome.action {
                self.apply_timeline_menu_actions(ui.ctx(), vec![action]);
            }
        }

        // Request repaint during playback (or while waiting for audio thread to start)
        let is_audio_playing = self
            .audio
            .state
            .handle
            .as_ref()
            .map(|a| a.handle.is_playing())
            .unwrap_or(false);
        // macOS: 播放时阻止 App Nap（防止系统降低定时器精度导致播放卡顿），
        // 仅在播放状态翻转时调用平台 API。
        let playing = is_audio_playing || self.audio.state.pending_playback;
        if playing != self.platform.app_nap_active {
            self.platform.app_nap_active = playing;
            crate::platform::set_app_nap_enabled(playing);
        }
        // macOS: 窗口被完全遮挡时暂停动画重绘省 CPU/电（音频在独立线程继续播）。
        // 恢复可见时 Occluded(false) 事件会触发一次重绘，playhead 按 anchor+Instant 重算，不会跳帧丢位置。
        let occluded = ui.ctx().input(|i| i.viewport().occluded == Some(true));
        if playing && !occluded {
            ui.ctx().request_repaint();
        }
        // 暂停后电平表仍按弹道衰减：只要还有残留电平就约 30fps 重绘（归零即停）。
        // 否则只剩 500ms 兜底唤醒，底部时间码表与 MIX 表在停止后几乎不动。
        if !occluded {
            crate::mix::view::request_meter_repaint(self, ui);
        }
    }

    /// 帧末：把当前布局值同步进设置（内存），拖拽结束/切换帧写盘一次。
    /// 拖拽过程中值每帧变化但不置标志，避免拖拽时每帧刷盘。
    pub(in crate::app) fn sync_layout_settings(&mut self) {
        let customizing = self.settings.audio().ui_session.show_panel_customize;
        let l = &mut self.settings.audio_mut().layout;
        l.right_panel_width = self.layout.right_panel_width;
        l.arr_split = self.layout.arr_split;
        l.transport_panel_width = self.layout.transport_panel_width;
        l.show_pianoroll_in_arrange = self.layout.show_pianoroll_in_arrange;
        l.show_arrange = self.layout.show_arrange;
        l.show_bottom_dock = self.layout.show_bottom_dock;
        l.bottom_dock_height = self.layout.bottom_dock_height;
        l.show_mixer_panel = self.layout.show_mixer_panel;
        l.mix_height = self.layout.mix_height;
        l.show_meter_panel = self.layout.show_meter_panel;
        l.meter_height = self.layout.meter_height;
        l.meter_modules = self.layout.meter_panel.layout().to_vec();
        l.mix_height_auto = self.layout.mix_height_auto;
        l.float_pianoroll = yinhe_editor_core::audio_settings::FloatPanelState {
            floating: self.layout.float_pianoroll,
            rect: self.layout.float_rects.pianoroll.map(floating::rect_to_arr),
        };
        l.float_bottom_dock = yinhe_editor_core::audio_settings::FloatPanelState {
            floating: self.layout.float_bottom_dock,
            rect: self
                .layout
                .float_rects
                .bottom_dock
                .map(floating::rect_to_arr),
        };
        l.float_mixer = yinhe_editor_core::audio_settings::FloatPanelState {
            floating: self.layout.float_mixer,
            rect: self.layout.float_rects.mixer.map(floating::rect_to_arr),
        };
        l.float_arrange = yinhe_editor_core::audio_settings::FloatPanelState {
            floating: self.layout.float_arrange,
            rect: self.layout.float_rects.arrange.map(floating::rect_to_arr),
        };
        l.float_meter = yinhe_editor_core::audio_settings::FloatPanelState {
            floating: self.layout.float_meter,
            rect: self.layout.float_rects.meter.map(floating::rect_to_arr),
        };
        if !customizing {
            l.right_panel_layout = self.layout.right_panel_layout.clone();
            l.left_panel_width = self.layout.left_panel_width;
            l.left_panel_open = self.layout.left_panel_open;
            l.left_panel_layout = self.layout.left_panel_layout.clone();
            if self.layout_needs_save {
                self.settings.audio_mut().save();
                self.layout_needs_save = false;
            }
        }
    }

    /// 把设置里的布局应用到 App 字段（切工作区恢复该工作区的布局）。
    pub(in crate::app) fn apply_layout_settings(&mut self) {
        let l = self.settings.audio_mut().layout.clone();
        self.layout.right_panel_width = l.right_panel_width;
        self.layout.arr_split = l.arr_split;
        self.layout.transport_panel_width = l.transport_panel_width;
        self.layout.show_pianoroll_in_arrange = l.show_pianoroll_in_arrange;
        self.layout.show_arrange = l.show_arrange;
        self.layout.show_bottom_dock = l.show_bottom_dock;
        self.layout.bottom_dock_height = l.bottom_dock_height;
        self.layout.show_mixer_panel = l.show_mixer_panel;
        self.layout.mix_height = l.mix_height;
        self.layout.show_meter_panel = l.show_meter_panel;
        self.layout.meter_height = l.meter_height;
        self.layout.mix_height_auto = l.mix_height_auto;
        self.layout.meter_panel.load_layout(&l.meter_modules);
        self.layout.float_pianoroll = l.float_pianoroll.floating;
        self.layout.float_bottom_dock = l.float_bottom_dock.floating;
        self.layout.float_mixer = l.float_mixer.floating;
        self.layout.float_arrange = l.float_arrange.floating;
        self.layout.float_meter = l.float_meter.floating;
        self.layout.float_rects.pianoroll = l.float_pianoroll.rect.map(floating::arr_to_rect);
        self.layout.float_rects.bottom_dock = l.float_bottom_dock.rect.map(floating::arr_to_rect);
        self.layout.float_rects.mixer = l.float_mixer.rect.map(floating::arr_to_rect);
        self.layout.float_rects.arrange = l.float_arrange.rect.map(floating::arr_to_rect);
        self.layout.float_rects.meter = l.float_meter.rect.map(floating::arr_to_rect);
        self.layout.right_panel_layout = l.right_panel_layout;
        self.layout.left_panel_width = l.left_panel_width;
        self.layout.left_panel_open = l.left_panel_open;
        self.layout.left_panel_layout = l.left_panel_layout;
        // 布局恢复守卫：任何来源的配置都不能让主区域一个视图都没有。
        if !self.layout.any_view() {
            self.layout.show_arrange = true;
        }
    }
}
