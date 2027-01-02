//! 桌面编辑 HUD：PR 有效绘图区内的常驻浮岛。
//!
//! 容器只管位置、显隐、折叠、焦点占用和密度；后续普通音符/区域/专项任务
//! 内容与编辑命令独立拆分子模块。当前阶段实现宿主与静息/选区数量。

use eframe::egui;
use egui_material_icons::icons::{
    ICON_EXPAND_LESS, ICON_EXPAND_MORE, ICON_PUSH_PIN, ICON_VISIBILITY_OFF,
};
use rust_i18n::t;
use yinhe_editor_core::audio_settings::layout::{EditHudCorner, EditHudPreferences};
use yinhe_editor_core::batch_ops::SelectedNoteSummary;
use yinhe_editor_core::document::Document;
use yinhe_editor_core::edit_state::RegionCreateDefaults;
use yinhe_types::{RegionGrid, RegionGridAlign, RegionId, VelocityGradient};

mod humanize;
mod region;

use crate::tool::Tool;
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};
pub(crate) use humanize::HumanizeTask;
use humanize::HumanizeTaskAction;
use region::{RegionEditRequest, RegionPanelInput, RegionParamSummary};

/// 浮岛与有效绘图区边缘留白（逻辑点，经 Tokens 缩放）。
const HUD_MARGIN: f32 = 8.0;
/// 标题行高度（逻辑点）。
const HEADER_H: f32 = 26.0;
/// 面板内边距（逻辑点）。
const PAD: f32 = 8.0;
/// 静息背景不透明度（交互/选中时提高，文字保持清晰）。
const RESTING_ALPHA: f32 = 0.72;
const ACTIVE_ALPHA: f32 = 0.88;
/// 标题控件尺寸（逻辑点）。
const BTN_SIZE: f32 = 22.0;

/// HUD 运行期状态：临时手势与最近矩形，不写工程、不跨启动恢复。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MixedSubset {
    Notes,
    Regions,
}

pub(crate) struct EditHudHost {
    /// 最近绘制该 HUD 的视口（主窗或分离 PR 窗）。
    pub(crate) owner: Option<egui::ViewportId>,
    /// 最近一帧实际面板矩形（用于分隔窗/吸附判定与测试）。
    pub(crate) last_rect: egui::Rect,
    /// 标题拖动会话：指针起手位置；释放时按最近角落吸附。
    pub(crate) drag: Option<PanelDrag>,
    /// 混合选择子集的绑定身份（文档 + 选区指纹，不含修订号）。
    pub(crate) mixed_key: Option<(u64, u64)>,
    /// 用户显式选择的混合子集；未选择时不写入。
    pub(crate) mixed_subset: Option<MixedSubset>,
    /// 上一帧正文内容的自然高度（点）；滚动区据此在内容切换后扩张而不被
    /// Area 上一帧尺寸卡住，也不把正常高度写成固定高度。
    pub(crate) body_height: f32,
    /// 进行中的非模态专项任务（当前只有类人化）；不落盘、不跨启动恢复。
    pub(crate) humanize_task: Option<HumanizeTask>,
}

impl Default for EditHudHost {
    fn default() -> Self {
        Self {
            owner: None,
            last_rect: egui::Rect::NOTHING,
            drag: None,
            mixed_key: None,
            mixed_subset: None,
            body_height: 0.0,
            humanize_task: None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PanelDrag {
    pub(crate) pointer_start: egui::Pos2,
}

/// HUD 当前上下文（显示优先级由 resolve 统一决定）。
#[derive(Clone, Debug)]
pub(crate) enum HudContext {
    /// 无目标：一行工程普通音符 + 已提交区域生成量。
    Resting { project_notes: u64 },
    /// 普通音符选区。
    Notes { summary: SelectedNoteSummary },
    /// 区域工具空闲：后续新建区域的默认参数（不改旧对象）。
    RegionDefaults {
        defaults: RegionCreateDefaults,
        effective_velocity: u8,
        fallback_grid: RegionGrid,
    },
    /// 未闭合区域草稿。
    Draft {
        velocity: u8,
        grid: Option<RegionGrid>,
        gradient: VelocityGradient,
        generated: Option<u64>,
        writable: bool,
        fallback_grid: RegionGrid,
    },
    /// 永久区域（选中的区域或区域工具激活的对象）。
    Regions {
        ids: Vec<RegionId>,
        summary: RegionParamSummary,
        writable: bool,
        fallback_grid: RegionGrid,
    },
    /// 普通音符与区域混合选择：分列计数，显式切换子集后才写单类属性。
    Mixed {
        selection_key: (u64, u64),
        note_summary: SelectedNoteSummary,
        region_ids: Vec<RegionId>,
        region_summary: RegionParamSummary,
        region_writable: bool,
        fallback_grid: RegionGrid,
    },
    /// 目标失效/激活区域与选区冲突：禁止写入。
    Invalid {
        note_count: usize,
        region_count: usize,
    },
    /// 专项任务：锁定启动目标，面板参数直接修改 host 中的任务状态。
    Humanize { target_count: usize },
}

impl HudContext {
    pub(crate) fn is_resting(&self) -> bool {
        matches!(self, Self::Resting { .. })
    }
}

/// 一帧 HUD 渲染结果；App 据此持久化偏好、登记指针占用并执行字段提交。
pub(crate) struct HudRenderResult {
    pub(crate) rect: egui::Rect,
    pub(crate) prefs_changed: bool,
    pub(crate) hidden_now: bool,
    pub(crate) edit: Option<crate::selection::note_fields::NoteFieldEditRequest>,
    pub(crate) region_edit: Option<RegionEditRequest>,
    pub(crate) region_ids: Vec<RegionId>,
    pub(crate) task_action: Option<HumanizeTaskAction>,
    pub(crate) task_audition_toggled: bool,
}

/// 当前 PR 可写轨（与区域工具一致：主轨可见、未锁、MIDI）。
fn pr_write_track(doc: &Document) -> Option<u16> {
    let main = doc.edit.main_track()?;
    let visible = doc
        .edit
        .track_pianoroll_visible
        .get(main as usize)
        .copied()
        .unwrap_or(false);
    let locked = doc
        .edit
        .track_locked
        .get(main as usize)
        .copied()
        .unwrap_or(false);
    let midi = doc
        .data
        .model
        .tracks
        .get(main as usize)
        .is_some_and(|t| t.kind == yinhe_core::TrackKind::Midi);
    (visible && !locked && midi).then_some(main)
}

/// 网格默认步长：当前 PR 量化解析出的 tick；关闭/无效时退回 ppq/4。
fn fallback_grid(doc: &Document) -> RegionGrid {
    let ppq = doc.data.model.meta.ppq.max(1);
    let (sig_num, sig_den) = doc.data.model.tempo_map.time_sig_default;
    let quantize = doc.edit.quantize_pianoroll.resolved_with_time_sig(
        doc.edit.pianoroll_view.base.pixels_per_tick as f32,
        ppq,
        sig_num,
        sig_den,
        true,
    );
    let step = quantize.tick_interval(ppq);
    let step = if step == 0 { (ppq / 4).max(1) } else { step };
    RegionGrid::new(step, RegionGridAlign::Grid, 1.0)
}

fn region_target_writable(
    regions: &[&yinhe_types::MirinaeRegion],
    ids: &[RegionId],
    doc: &Document,
) -> (bool, usize) {
    let editable = regions
        .iter()
        .filter(|r| {
            !doc.edit
                .track_locked
                .get(r.track as usize)
                .copied()
                .unwrap_or(false)
        })
        .count();
    let all_exist = ids.iter().all(|id| doc.region(*id).is_some());
    let all_unlocked = editable == ids.len();
    (all_exist && all_unlocked && !ids.is_empty(), editable)
}

/// 解析 HUD 当前上下文（只读文档，不写历史、不物化音符）。
pub(crate) fn resolve_context(
    ctx: &egui::Context,
    doc: &Document,
    active_tool: Tool,
) -> HudContext {
    let ppq = doc.data.model.meta.ppq;
    let fallback = fallback_grid(doc);
    let note_summary = crate::selection::panel::summarize_selected_cached(ctx, doc);
    let note_count = note_summary.count as usize;
    let notes_present =
        !doc.edit.sel_rect.effective_rects().is_empty() || !doc.edit.selected.rects.is_empty();

    // 1) 未闭合草稿优先于普通选区（沿用局部历史；失效草稿禁止写入）。
    if let Some(draft) = doc.edit.region_draft.as_ref() {
        if draft.doc_id != doc.doc_id || draft.ppq != ppq {
            return HudContext::Invalid {
                note_count,
                region_count: 0,
            };
        }
        let track_ok = doc
            .data
            .model
            .tracks
            .get(draft.track as usize)
            .is_some_and(|t| t.kind == yinhe_core::TrackKind::Midi)
            && doc
                .edit
                .track_pianoroll_visible
                .get(draft.track as usize)
                .copied()
                .unwrap_or(true)
            && !doc
                .edit
                .track_locked
                .get(draft.track as usize)
                .copied()
                .unwrap_or(false);
        let anchors = draft
            .geometry()
            .primary_contour()
            .map_or(0, |c| c.anchors.len());
        let generated = if anchors >= 2 {
            let temp = draft.resolved_region();
            Some(temp.generated_stats(ppq).0)
        } else {
            None
        };
        return HudContext::Draft {
            velocity: draft.velocity,
            grid: draft.grid(),
            gradient: draft.velocity_gradient().clone(),
            generated,
            writable: track_ok,
            fallback_grid: fallback,
        };
    }

    // 2) 区域目标：显式选中区域；区域工具激活的已有对象（与选区冲突则禁写）。
    let selected_region_ids: Vec<RegionId> =
        doc.edit.selected.region_members().iter().copied().collect();
    let active_region_id = (active_tool == Tool::Line)
        .then_some(doc.edit.region_id)
        .flatten();
    let active_exists = active_region_id.is_some_and(|id| doc.region(id).is_some());
    let region_ids: Vec<RegionId> =
        if let Some(active_id) = active_region_id.filter(|_| active_exists) {
            if selected_region_ids.is_empty() || selected_region_ids.contains(&active_id) {
                if selected_region_ids.is_empty() {
                    vec![active_id]
                } else {
                    selected_region_ids
                }
            } else {
                return HudContext::Invalid {
                    note_count,
                    region_count: selected_region_ids.len().max(1),
                };
            }
        } else {
            selected_region_ids
        };
    let region_refs: Vec<&yinhe_types::MirinaeRegion> =
        region_ids.iter().filter_map(|id| doc.region(*id)).collect();
    if !region_ids.is_empty() && region_refs.is_empty() {
        return HudContext::Invalid {
            note_count,
            region_count: region_ids.len(),
        };
    }
    let region_summary = if region_ids.is_empty() {
        None
    } else {
        let (writable, editable) = region_target_writable(&region_refs, &region_ids, doc);
        Some((
            RegionParamSummary::from_regions(&region_refs, ppq, editable),
            writable,
        ))
    };

    if note_count > 0 {
        if let Some((summary, region_writable)) = region_summary {
            return HudContext::Mixed {
                selection_key: (doc.doc_id, doc.edit.selected.state_hash()),
                note_summary,
                region_ids,
                region_summary: summary,
                region_writable,
                fallback_grid: fallback,
            };
        }
        return HudContext::Notes {
            summary: note_summary,
        };
    }
    if let Some((summary, writable)) = region_summary {
        return HudContext::Regions {
            ids: region_ids,
            summary,
            writable,
            fallback_grid: fallback,
        };
    }

    // 3) 区域工具空闲：仅在没有选区/显式空集时显示新建默认值。
    let has_any_selection = notes_present
        || !doc.edit.sel_rect.effective_rects().is_empty()
        || !doc.edit.selected.rects.is_empty()
        || !doc.edit.arr_sel_rect.is_empty()
        || !doc.edit.chan_ar_sel.is_empty();
    if active_tool == Tool::Line && !has_any_selection {
        let effective_velocity = pr_write_track(doc)
            .map(|t| doc.edit.effective_region_velocity(t))
            .unwrap_or(100);
        return HudContext::RegionDefaults {
            defaults: doc.edit.region_create_defaults.clone(),
            effective_velocity,
            fallback_grid: fallback,
        };
    }

    HudContext::Resting {
        project_notes: doc.data.model.view_note_count(),
    }
}

/// 角落锚点（有效绘图区内侧留白后的面板角点）。
pub(crate) fn corner_anchor(
    view_rect: egui::Rect,
    corner: EditHudCorner,
    margin: f32,
) -> egui::Pos2 {
    let left = view_rect.min.x + margin;
    let right = (view_rect.max.x - margin).max(left);
    let top = view_rect.min.y + margin;
    let bottom = (view_rect.max.y - margin).max(top);
    match corner {
        EditHudCorner::TopLeft => egui::pos2(left, top),
        EditHudCorner::TopRight => egui::pos2(right, top),
        EditHudCorner::BottomLeft => egui::pos2(left, bottom),
        EditHudCorner::BottomRight => egui::pos2(right, bottom),
    }
}

pub(crate) fn corner_pivot(corner: EditHudCorner) -> egui::Align2 {
    match corner {
        EditHudCorner::TopLeft => egui::Align2::LEFT_TOP,
        EditHudCorner::TopRight => egui::Align2::RIGHT_TOP,
        EditHudCorner::BottomLeft => egui::Align2::LEFT_BOTTOM,
        EditHudCorner::BottomRight => egui::Align2::RIGHT_BOTTOM,
    }
}

/// 松手吸附：按面板中心相对有效区中心落在哪个象限选择最近角落。
pub(crate) fn snap_corner(panel: egui::Rect, view_rect: egui::Rect) -> EditHudCorner {
    let left = panel.center().x < view_rect.center().x;
    let top = panel.center().y < view_rect.center().y;
    match (left, top) {
        (true, true) => EditHudCorner::TopLeft,
        (false, true) => EditHudCorner::TopRight,
        (true, false) => EditHudCorner::BottomLeft,
        (false, false) => EditHudCorner::BottomRight,
    }
}

/// 按内容类型给期望宽度并夹紧到有效区可用宽度。
pub(crate) fn desired_width(ctx: &HudContext, tokens: &Tokens, view_rect: egui::Rect) -> f32 {
    let base = match ctx {
        HudContext::Resting { .. } | HudContext::Invalid { .. } => 160.0,
        HudContext::Notes { .. } => 236.0,
        HudContext::RegionDefaults { .. }
        | HudContext::Draft { .. }
        | HudContext::Regions { .. }
        | HudContext::Mixed { .. } => 252.0,
        HudContext::Humanize { .. } => 288.0,
    };
    let margin = tokens.px(HUD_MARGIN * 2.0);
    let max_w = (view_rect.width() - margin).max(tokens.px(96.0));
    tokens.px(base).min(max_w)
}

/// 半透明主题岛表面：主题底色的 alpha 变体，不写死色号。
pub(crate) fn island_fill(alpha: f32) -> egui::Color32 {
    let c = crate::theme::island_bg();
    egui::Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (alpha * 255.0).round() as u8)
}

/// 无目标且关闭静息行时 HUD 完全不占位。
pub(crate) fn should_render(ctx: &HudContext, prefs: &EditHudPreferences) -> bool {
    !prefs.hidden && !(ctx.is_resting() && !prefs.show_resting)
}

/// 纯渲染入口：不读写文档与全局设置，供主窗/分离窗与无头测试共用。
pub(crate) fn show_panel(
    ctx: &egui::Context,
    view_rect: egui::Rect,
    context: &HudContext,
    field_target: Option<crate::selection::note_fields::FieldTargetKey>,
    prefs: &mut EditHudPreferences,
    host: &mut EditHudHost,
) -> HudRenderResult {
    let tokens = Tokens::active(ctx);
    let margin = tokens.px(HUD_MARGIN);
    let width = desired_width(context, &tokens, view_rect);
    let inner_w = (width - tokens.px(PAD) * 2.0).max(1.0);
    let max_h = (view_rect.height() - margin * 2.0).max(tokens.px(HEADER_H));
    let is_task = matches!(context, HudContext::Humanize { .. });
    let footer_h = if is_task {
        crate::ui_kit::control::h(ctx) + tokens.px(4.0)
    } else {
        0.0
    };
    let max_body_h = (max_h - tokens.px(HEADER_H + PAD * 2.0 + 4.0)).max(1.0);
    let scroll_max_h = (max_body_h - footer_h).max(tokens.px(1.0));

    let viewport = ctx.viewport_id();
    let hud_id = egui::Id::unique("yinhe_edit_hud").with(viewport);

    if let HudContext::Mixed { selection_key, .. } = context
        && host.mixed_key != Some(*selection_key)
    {
        host.mixed_key = Some(*selection_key);
        host.mixed_subset = None;
    }

    // 拖动手势生命周期：失去捕获时安全取消（不吸附、不移动）。
    let pointer = ctx.input(|i| i.pointer.clone());
    if host.drag.is_some() && !pointer.any_down() && !pointer.primary_released() {
        host.drag = None;
    }
    if prefs.fixed && host.drag.is_some() {
        host.drag = None;
    }
    let drag_offset = host
        .drag
        .as_ref()
        .and_then(|drag| {
            pointer
                .interact_pos()
                .or_else(|| pointer.hover_pos())
                .map(|pos| pos - drag.pointer_start)
        })
        .unwrap_or(egui::Vec2::ZERO);
    let anchor_raw = corner_anchor(view_rect, prefs.corner, margin) + drag_offset;
    let anchor = egui::pos2(
        anchor_raw.x.clamp(view_rect.min.x, view_rect.max.x),
        anchor_raw.y.clamp(view_rect.min.y, view_rect.max.y),
    );

    let mut new_drag = host.drag;
    let mut clicked_collapse = false;
    let mut clicked_pin = false;
    let mut clicked_hide = false;
    let mut drag_started = false;
    let mut drag_stopped = false;
    let mut field_edit = None;
    let mut region_edit: Option<RegionEditRequest> = None;
    let mut region_ids: Vec<RegionId> = Vec::new();
    let mut task_action: Option<HumanizeTaskAction> = None;
    let mut task_audition_toggled = false;

    let pivot = corner_pivot(prefs.corner);
    let fill = island_fill(if context.is_resting() {
        RESTING_ALPHA
    } else {
        ACTIVE_ALPHA
    });
    let radius = tokens.px(crate::theme::ISLAND_RADIUS).round().max(0.0) as u8;
    let frame = egui::Frame::new()
        .fill(fill)
        .corner_radius(egui::CornerRadius::same(radius))
        .inner_margin(egui::Margin::same(tokens.px(PAD).round() as i8))
        .shadow(ctx.global_style().visuals.popup_shadow);

    let area = egui::Area::new(hud_id)
        .order(egui::Order::Middle)
        .movable(false)
        .interactable(true)
        .sense(egui::Sense::click_and_drag())
        .constrain_to(view_rect)
        .pivot(pivot)
        .fixed_pos(anchor);
    let area_out = area.show(ctx, |ui| {
        frame
            .show(ui, |ui| {
                ui.set_width(inner_w);
                ui.spacing_mut().item_spacing = egui::vec2(tokens.px(4.0), tokens.px(4.0));

                let mixed_subset = if matches!(context, HudContext::Mixed { .. }) {
                    host.mixed_subset
                } else {
                    None
                };
                let title = match (context, mixed_subset) {
                    (HudContext::Resting { .. }, _) => t!("edit_hud.title.project"),
                    (HudContext::Notes { .. }, _) => t!("edit_hud.title.notes"),
                    (HudContext::RegionDefaults { .. }, _) => {
                        t!("edit_hud.title.region_defaults")
                    }
                    (HudContext::Draft { .. }, _) => t!("edit_hud.title.region_draft"),
                    (HudContext::Regions { .. }, _) => t!("edit_hud.title.regions"),
                    (HudContext::Mixed { .. }, Some(MixedSubset::Notes)) => {
                        t!("edit_hud.title.notes")
                    }
                    (HudContext::Mixed { .. }, Some(MixedSubset::Regions)) => {
                        t!("edit_hud.title.regions")
                    }
                    (HudContext::Mixed { .. }, None) => t!("edit_hud.title.mixed"),
                    (HudContext::Invalid { .. }, _) => t!("edit_hud.title.edit"),
                    (HudContext::Humanize { .. }, _) => t!("dialog.humanize.title"),
                };
                let count_text = match context {
                    HudContext::Resting { project_notes } => Some(project_notes.to_string()),
                    HudContext::Notes { summary } => Some(summary.count.to_string()),
                    HudContext::RegionDefaults { .. } => None,
                    HudContext::Draft { .. } => Some("1".to_string()),
                    HudContext::Regions { summary, .. } => Some(summary.object_count.to_string()),
                    HudContext::Mixed {
                        note_summary,
                        region_ids,
                        ..
                    } => Some(match mixed_subset {
                        Some(MixedSubset::Notes) => note_summary.count.to_string(),
                        Some(MixedSubset::Regions) => region_ids.len().to_string(),
                        None => format!("{} / {}", note_summary.count, region_ids.len()),
                    }),
                    HudContext::Invalid { .. } => None,
                    HudContext::Humanize { target_count } => Some(target_count.to_string()),
                };
                let controls_w = tokens.px(BTN_SIZE) * 3.0 + tokens.px(2.0) * 2.0;
                let title_w = (ui.available_width() - controls_w - tokens.px(4.0)).max(1.0);
                let header_h = tokens.px(HEADER_H);
                let mut title_resp = None;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = tokens.px(2.0);
                    let (title_rect, _) =
                        ui.allocate_exact_size(egui::vec2(title_w, header_h), egui::Sense::hover());
                    let title_sense = if prefs.fixed {
                        egui::Sense::click()
                    } else {
                        egui::Sense::click_and_drag()
                    };
                    let resp = ui.interact(title_rect, hud_id.with("title_drag"), title_sense);
                    let show_count = prefs.collapsed
                        || (!context.is_resting()
                            && !matches!(context, HudContext::RegionDefaults { .. }));
                    let header_text = if show_count {
                        match &count_text {
                            Some(count) => format!("{title} · {count}"),
                            None => title.to_string(),
                        }
                    } else {
                        title.to_string()
                    };
                    let color = tokens.palette.text;
                    let galley = typography::layout_truncated(
                        ui.painter(),
                        &tokens,
                        TypeStyle::Body,
                        color,
                        &header_text,
                        title_rect.width(),
                    );
                    ui.painter().galley(
                        egui::pos2(
                            title_rect.min.x,
                            title_rect.center().y - galley.size().y * 0.5,
                        ),
                        galley,
                        color,
                    );
                    title_resp = Some(resp);

                    let collapse_name = if prefs.collapsed {
                        t!("edit_hud.action.expand")
                    } else {
                        t!("edit_hud.action.collapse")
                    };
                    let collapse_icon = if prefs.collapsed {
                        ICON_EXPAND_MORE
                    } else {
                        ICON_EXPAND_LESS
                    };
                    if crate::ui_kit::controls::icon_button_sized(
                        ui,
                        &tokens,
                        collapse_icon,
                        collapse_name.as_ref(),
                        false,
                        true,
                        BTN_SIZE,
                    )
                    .clicked()
                    {
                        clicked_collapse = true;
                    }
                    if crate::ui_kit::controls::icon_button_sized(
                        ui,
                        &tokens,
                        ICON_PUSH_PIN,
                        t!("edit_hud.action.pin").as_ref(),
                        prefs.fixed,
                        true,
                        BTN_SIZE,
                    )
                    .clicked()
                    {
                        clicked_pin = true;
                    }
                    if crate::ui_kit::controls::icon_button_sized(
                        ui,
                        &tokens,
                        ICON_VISIBILITY_OFF,
                        t!("edit_hud.action.hide").as_ref(),
                        false,
                        true,
                        BTN_SIZE,
                    )
                    .clicked()
                    {
                        clicked_hide = true;
                    }
                });
                if let Some(resp) = title_resp {
                    if resp.drag_started() && !prefs.fixed {
                        drag_started = true;
                    }
                    if resp.drag_stopped() && !prefs.fixed {
                        drag_stopped = true;
                    }
                }

                if !prefs.collapsed {
                    ui.add_space(tokens.px(2.0));
                    let min_body = host.body_height.min(scroll_max_h);
                    let scroll_out = egui::ScrollArea::vertical()
                        .id_salt(hud_id.with("body_scroll"))
                        .max_height(scroll_max_h)
                        .min_scrolled_height(min_body)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.set_width(inner_w);
                            let region_target = field_target.unwrap_or(
                                crate::selection::note_fields::FieldTargetKey {
                                    doc_id: 0,
                                    revision: 0,
                                    selection_hash: 0,
                                },
                            );
                            match context {
                                HudContext::Resting { project_notes } => {
                                    let text = t!("edit_hud.project_notes", n = project_notes);
                                    let _ = typography::text_wrapped(
                                        ui,
                                        &tokens,
                                        TypeStyle::Body,
                                        tokens.palette.text,
                                        text.as_ref(),
                                        inner_w,
                                    );
                                }
                                HudContext::Notes { summary } => {
                                    if let Some(target) = field_target {
                                        field_edit =
                                            crate::selection::note_fields::show_note_fields(
                                                ui, &tokens, summary, target, true,
                                            );
                                    } else {
                                        let text = t!("edit_hud.notes_count", n = summary.count);
                                        let _ = typography::text_wrapped(
                                            ui,
                                            &tokens,
                                            TypeStyle::Body,
                                            tokens.palette.text,
                                            text.as_ref(),
                                            inner_w,
                                        );
                                    }
                                }
                                HudContext::RegionDefaults {
                                    defaults,
                                    effective_velocity,
                                    fallback_grid,
                                } => {
                                    region_edit = region::show_region_panel(
                                        ui,
                                        &tokens,
                                        region_target,
                                        RegionPanelInput::Defaults {
                                            defaults: defaults.clone(),
                                            effective_velocity: *effective_velocity,
                                            fallback_grid: *fallback_grid,
                                        },
                                    );
                                }
                                HudContext::Draft {
                                    velocity,
                                    grid,
                                    gradient,
                                    generated,
                                    writable,
                                    fallback_grid,
                                } => {
                                    region_edit = region::show_region_panel(
                                        ui,
                                        &tokens,
                                        region_target,
                                        RegionPanelInput::Draft {
                                            velocity: *velocity,
                                            grid: *grid,
                                            gradient: gradient.clone(),
                                            generated: *generated,
                                            writable: *writable,
                                            fallback_grid: *fallback_grid,
                                        },
                                    );
                                }
                                HudContext::Regions {
                                    ids,
                                    summary,
                                    writable,
                                    fallback_grid,
                                } => {
                                    region_ids = ids.clone();
                                    region_edit = region::show_region_panel(
                                        ui,
                                        &tokens,
                                        region_target,
                                        RegionPanelInput::Permanent {
                                            summary: summary.clone(),
                                            writable: *writable,
                                            fallback_grid: *fallback_grid,
                                        },
                                    );
                                }
                                HudContext::Mixed {
                                    note_summary,
                                    region_ids: mixed_ids,
                                    region_summary,
                                    region_writable,
                                    fallback_grid,
                                    ..
                                } => {
                                    let note_label = format!(
                                        "{} {}",
                                        t!("edit_hud.title.notes"),
                                        note_summary.count
                                    );
                                    let region_label = format!(
                                        "{} {}",
                                        t!("edit_hud.title.regions"),
                                        mixed_ids.len()
                                    );
                                    let options = [note_label, region_label];
                                    let refs: Vec<&str> =
                                        options.iter().map(|s| s.as_str()).collect();
                                    let mut active = host.mixed_subset.map(|s| match s {
                                        MixedSubset::Notes => 0usize,
                                        MixedSubset::Regions => 1usize,
                                    });
                                    if crate::ui_kit::controls::segmented_control_optional(
                                        ui,
                                        &tokens,
                                        &refs,
                                        &mut active,
                                        &format!(
                                            "hud_mixed_subset_{}_{}",
                                            region_target.doc_id, region_target.revision
                                        ),
                                        true,
                                    ) {
                                        host.mixed_subset = active.map(|i| {
                                            if i == 0 {
                                                MixedSubset::Notes
                                            } else {
                                                MixedSubset::Regions
                                            }
                                        });
                                    }
                                    match host.mixed_subset {
                                        Some(MixedSubset::Notes) => {
                                            if let Some(target) = field_target {
                                                field_edit =
                                                    crate::selection::note_fields::show_note_fields(
                                                        ui,
                                                        &tokens,
                                                        note_summary,
                                                        target,
                                                        true,
                                                    );
                                            }
                                        }
                                        Some(MixedSubset::Regions) => {
                                            region_ids = mixed_ids.clone();
                                            ui.add_space(tokens.px(2.0));
                                            region_edit = region::show_region_panel(
                                                ui,
                                                &tokens,
                                                region_target,
                                                RegionPanelInput::Permanent {
                                                    summary: region_summary.clone(),
                                                    writable: *region_writable,
                                                    fallback_grid: *fallback_grid,
                                                },
                                            );
                                        }
                                        None => {}
                                    }
                                }
                                HudContext::Humanize { .. } => {
                                    if let Some(task) = host.humanize_task.as_mut() {
                                        let (_, toggled) =
                                            humanize::show_task_body(ui, &tokens, task);
                                        task_audition_toggled |= toggled;
                                    }
                                }
                                HudContext::Invalid {
                                    note_count,
                                    region_count,
                                } => {
                                    let text = t!("edit_hud.target.invalid");
                                    let _ = typography::text_wrapped(
                                        ui,
                                        &tokens,
                                        TypeStyle::Body,
                                        tokens.palette.text_2,
                                        text.as_ref(),
                                        inner_w,
                                    );
                                    let counts = t!(
                                        "edit_hud.target.invalid_counts",
                                        notes = note_count,
                                        regions = region_count
                                    );
                                    let _ = typography::text_wrapped(
                                        ui,
                                        &tokens,
                                        TypeStyle::Caption,
                                        tokens.palette.text_3,
                                        counts.as_ref(),
                                        inner_w,
                                    );
                                }
                            }
                        });
                    if (scroll_out.content_size.y - host.body_height).abs() > 0.5 {
                        host.body_height = scroll_out.content_size.y;
                        ctx.request_repaint();
                    }
                    if is_task
                        && let Some(task) = host.humanize_task.as_ref()
                        && let Some(action) = humanize::show_task_footer(ui, &tokens, task)
                    {
                        task_action = Some(action);
                    }
                }
            })
            .response
            .rect
    });
    let panel_rect = area_out.inner;

    if drag_started {
        let start = ctx.input(|i| {
            i.pointer
                .press_origin()
                .or_else(|| i.pointer.interact_pos())
                .unwrap_or_default()
        });
        new_drag = Some(PanelDrag {
            pointer_start: start,
        });
    }
    if drag_stopped {
        new_drag = None;
    }

    let mut prefs_changed = false;
    if drag_stopped {
        let snapped = snap_corner(panel_rect, view_rect);
        if snapped != prefs.corner {
            prefs.corner = snapped;
            prefs_changed = true;
        }
    }
    if clicked_collapse {
        prefs.collapsed = !prefs.collapsed;
        prefs_changed = true;
    }
    if clicked_pin {
        prefs.fixed = !prefs.fixed;
        prefs_changed = true;
    }
    if clicked_hide {
        if is_task {
            // 隐藏活动任务等同取消预览，不改写用户的隐藏偏好。
            task_action = Some(HumanizeTaskAction::Cancel);
        } else {
            prefs.hidden = true;
            prefs_changed = true;
            new_drag = None;
        }
    }

    host.owner = Some(viewport);
    host.last_rect = panel_rect;
    host.drag = new_drag;

    HudRenderResult {
        rect: panel_rect,
        prefs_changed,
        hidden_now: prefs.hidden && !is_task,
        edit: field_edit,
        region_edit,
        region_ids,
        task_action,
        task_audition_toggled,
    }
}

impl crate::app::App {
    /// 在 PR 有效绘图区绘制编辑 HUD；主窗与分离 PR 窗共用。
    pub(crate) fn show_edit_hud(&mut self, ui: &mut egui::Ui, idx: usize, view_rect: egui::Rect) {
        let ctx = ui.ctx().clone();
        if !view_rect.is_positive() {
            crate::view_interaction::clear_hud_rect(&ctx);
            return;
        }
        let viewport = ctx.viewport_id();
        let task_info = {
            let Some(doc) = self.docs.workspace().documents.get(idx) else {
                crate::view_interaction::clear_hud_rect(&ctx);
                return;
            };
            match self.layout.edit_hud.humanize_task.as_ref() {
                Some(task) => {
                    if task.owner == viewport
                        && task.doc_id == doc.doc_id
                        && task.matches_revision(doc)
                    {
                        Some(Some(task.target_count()))
                    } else {
                        Some(None)
                    }
                }
                None => None,
            }
        };
        if matches!(task_info, Some(None)) {
            self.cancel_humanize_task(&ctx);
        }
        let Some(doc) = self.docs.workspace().documents.get(idx) else {
            crate::view_interaction::clear_hud_rect(&ctx);
            return;
        };
        let task_count = task_info.flatten();
        let task_active = task_count.is_some();
        let context = if let Some(target_count) = task_count {
            HudContext::Humanize { target_count }
        } else {
            resolve_context(&ctx, doc, self.active_tool)
        };
        let field_target = Some(crate::selection::note_fields::FieldTargetKey::from_doc(doc));
        let mut prefs = self.settings.audio().layout.edit_hud.clone();
        if !task_active && !should_render(&context, &prefs) {
            self.layout.edit_hud.drag = None;
            crate::view_interaction::clear_hud_rect(&ctx);
            return;
        }
        let result = show_panel(
            &ctx,
            view_rect,
            &context,
            field_target,
            &mut prefs,
            &mut self.layout.edit_hud,
        );
        if result.prefs_changed {
            self.settings.audio_mut().layout.edit_hud = prefs;
            self.settings.audio_mut().save();
        }
        if result.hidden_now {
            crate::view_interaction::clear_hud_rect(&ctx);
        } else if result.rect.is_positive() {
            crate::view_interaction::register_hud_rect(&ctx, result.rect);
        }
        if task_active {
            self.handle_humanize_task_result(
                &ctx,
                result.task_action,
                result.task_audition_toggled,
            );
            return;
        }
        if let Some(edit) = result.edit {
            let label = t!("undo.batch_edit");
            let _ = self.with_undo_result(label.as_ref(), |doc| {
                crate::selection::note_fields::apply_request_to_doc(doc, &edit).map(|a| (a, ()))
            });
        }
        if let Some(edit) = result.region_edit
            && let Some(target) = field_target
        {
            self.apply_hud_region_edit(edit, result.region_ids, target);
        }
    }

    /// 应用 HUD 区域参数请求：默认值只改文档会话默认，草稿进入局部历史，
    /// 永久区域走一次工程撤销/通知；目标版本过期时拒绝写入。
    fn apply_hud_region_edit(
        &mut self,
        edit: RegionEditRequest,
        region_ids: Vec<RegionId>,
        target: crate::selection::note_fields::FieldTargetKey,
    ) {
        if matches!(edit, RegionEditRequest::Permanent(_)) {
            let label = t!("undo.region_edit");
            let _ = self.with_undo_result(label.as_ref(), |doc| {
                apply_region_request_to_doc(doc, &edit, &region_ids, target).map(|a| (a, ()))
            });
        } else if let Some(idx) = self.docs.workspace().active_doc
            && let Some(doc) = self.docs.workspace_mut().documents.get_mut(idx)
        {
            let _ = apply_region_request_to_doc(doc, &edit, &region_ids, target);
        }
    }
}

/// 把已通过目标版本校验的 HUD 区域请求写入文档。
///
/// 默认值/草稿不产生工程撤销（草稿走局部历史），永久区域返回待入栈动作；
/// 调用方负责 `push_undo`/通知。
pub(crate) fn apply_region_request_to_doc(
    doc: &mut Document,
    edit: &RegionEditRequest,
    region_ids: &[RegionId],
    target: crate::selection::note_fields::FieldTargetKey,
) -> Option<yinhe_editor_core::history::UndoAction> {
    if crate::selection::note_fields::FieldTargetKey::from_doc(doc) != target {
        return None;
    }
    match edit {
        RegionEditRequest::Defaults(defaults) => {
            if doc.edit.region_create_defaults == *defaults {
                return None;
            }
            doc.edit.region_create_defaults = defaults.clone();
            None
        }
        RegionEditRequest::Draft {
            velocity,
            grid,
            gradient,
        } => {
            doc.update_region_draft_generation(*velocity, *grid, gradient.clone());
            None
        }
        RegionEditRequest::Permanent(op) => doc.apply_region_edit(region_ids, op.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Event, Modifiers, PointerButton, Pos2};

    fn rect() -> egui::Rect {
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(600.0, 400.0))
    }

    fn context() -> HudContext {
        HudContext::Resting { project_notes: 7 }
    }

    fn tokens() -> Tokens {
        Tokens {
            palette: crate::ui_kit::tokens::Palette::dark(),
            factor: 1.0,
        }
    }

    #[test]
    fn corners_anchor_inside_effective_rect_with_margin() {
        let r = rect();
        assert_eq!(
            corner_anchor(r, EditHudCorner::TopLeft, 8.0),
            egui::pos2(8.0, 8.0)
        );
        assert_eq!(
            corner_anchor(r, EditHudCorner::TopRight, 8.0),
            egui::pos2(592.0, 8.0)
        );
        assert_eq!(
            corner_anchor(r, EditHudCorner::BottomLeft, 8.0),
            egui::pos2(8.0, 392.0)
        );
        assert_eq!(
            corner_anchor(r, EditHudCorner::BottomRight, 8.0),
            egui::pos2(592.0, 392.0)
        );
        let tiny = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(4.0, 4.0));
        assert_eq!(
            corner_anchor(tiny, EditHudCorner::BottomRight, 8.0),
            egui::pos2(8.0, 8.0)
        );
    }

    #[test]
    fn snap_corner_picks_nearest_quadrant() {
        let view = rect();
        let panel =
            |x: f32, y: f32| egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(120.0, 60.0));
        assert_eq!(snap_corner(panel(10.0, 10.0), view), EditHudCorner::TopLeft);
        assert_eq!(
            snap_corner(panel(430.0, 10.0), view),
            EditHudCorner::TopRight
        );
        assert_eq!(
            snap_corner(panel(10.0, 300.0), view),
            EditHudCorner::BottomLeft
        );
        assert_eq!(
            snap_corner(panel(430.0, 300.0), view),
            EditHudCorner::BottomRight
        );
    }

    #[test]
    fn desired_width_clamps_to_narrow_view_rect() {
        let ctx = context();
        let tokens = tokens();
        let wide = rect();
        assert_eq!(desired_width(&ctx, &tokens, wide), 160.0);
        let narrow = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(120.0, 200.0));
        assert_eq!(desired_width(&ctx, &tokens, narrow), 104.0);
    }

    #[test]
    fn resting_line_hidden_when_preference_off_but_selection_still_shows() {
        let mut prefs = EditHudPreferences::default();
        let resting = context();
        let notes = HudContext::Notes {
            summary: SelectedNoteSummary {
                count: 1,
                ..Default::default()
            },
        };
        assert!(should_render(&resting, &prefs));
        prefs.show_resting = false;
        assert!(!should_render(&resting, &prefs));
        assert!(should_render(&notes, &prefs));
        prefs.hidden = true;
        assert!(!should_render(&notes, &prefs));
    }

    struct HarnessState {
        prefs: EditHudPreferences,
        host: EditHudHost,
        view: egui::Rect,
        rect: egui::Rect,
    }

    fn run_frame(ctx: &egui::Context, state: &mut HarnessState, events: Vec<Event>) {
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            events,
            ..Default::default()
        };
        // 连续帧时间推进，避免点击/拖动被当作同一帧。
        raw.time = Some(ctx.input(|i| i.time) + 0.05);
        let out = ctx.run_ui(raw, |ui| {
            let ctx = context();
            let r = show_panel(
                ui.ctx(),
                state.view,
                &ctx,
                None,
                &mut state.prefs,
                &mut state.host,
            );
            state.rect = r.rect;
            if r.hidden_now {
                crate::view_interaction::clear_hud_rect(ui.ctx());
            } else if r.rect.is_positive() {
                crate::view_interaction::register_hud_rect(ui.ctx(), r.rect);
            }
        });
        out.drop_without_applying_deltas();
    }

    fn click_event(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    fn click_at(ctx: &egui::Context, state: &mut HarnessState, pos: Pos2) {
        run_frame(ctx, state, vec![Event::PointerMoved(pos)]);
        run_frame(ctx, state, vec![click_event(pos, true)]);
        run_frame(ctx, state, vec![click_event(pos, false)]);
        run_frame(ctx, state, vec![]);
    }

    /// 按面板矩形推算标题栏从右向左第 `index` 个按钮中心（隐藏=0，固定=1，折叠=2）。
    fn header_button_pos(state: &HarnessState, index: usize) -> Pos2 {
        let r = state.rect;
        let pad = PAD;
        let btn = BTN_SIZE;
        let gap = 2.0;
        let right = r.max.x - pad;
        let center_x = right - btn * 0.5 - index as f32 * (btn + gap);
        egui::pos2(center_x, r.min.y + pad + HEADER_H * 0.5)
    }

    fn title_center(state: &HarnessState) -> Pos2 {
        let r = state.rect;
        egui::pos2(r.min.x + PAD + 40.0, r.min.y + PAD + HEADER_H * 0.5)
    }

    #[test]
    fn panel_renders_collapses_pins_hides_and_restores() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
        let mut state = HarnessState {
            prefs: EditHudPreferences::default(),
            host: EditHudHost::default(),
            view: rect(),
            rect: egui::Rect::NOTHING,
        };
        run_frame(&ctx, &mut state, vec![]);
        run_frame(&ctx, &mut state, vec![]);
        assert!(state.rect.is_positive());
        let expanded_h = state.rect.height();
        // 默认吸附右上角，位于有效绘图区内。
        assert!(state.rect.max.x <= 600.0 && state.rect.min.y >= 0.0);
        assert!((state.rect.max.x - 592.0).abs() < 1.5);

        // 折叠后只剩标题，且标题仍保留目标名与数量（文字形状存在）。
        let collapse = header_button_pos(&state, 2);
        click_at(&ctx, &mut state, collapse);
        assert!(state.prefs.collapsed, "点击折叠按钮应写入偏好");
        let collapsed_h = state.rect.height();
        assert!(collapsed_h < expanded_h, "折叠后高度应缩小");
        let pos = header_button_pos(&state, 2);
        click_at(&ctx, &mut state, pos);
        assert!(!state.prefs.collapsed);

        // 固定位置后标题不可拖走。
        let pos = header_button_pos(&state, 1);
        click_at(&ctx, &mut state, pos);
        assert!(state.prefs.fixed);
        let before = state.rect;
        let start = title_center(&state);
        run_frame(&ctx, &mut state, vec![Event::PointerMoved(start)]);
        run_frame(&ctx, &mut state, vec![click_event(start, true)]);
        run_frame(
            &ctx,
            &mut state,
            vec![Event::PointerMoved(egui::pos2(80.0, 320.0))],
        );
        run_frame(
            &ctx,
            &mut state,
            vec![click_event(egui::pos2(80.0, 320.0), false)],
        );
        run_frame(&ctx, &mut state, vec![]);
        assert_eq!(state.rect, before, "固定位置后标题拖动不得移动浮岛");
        assert_eq!(state.prefs.corner, EditHudCorner::TopRight);
        // 解除固定。
        let pos = header_button_pos(&state, 1);
        click_at(&ctx, &mut state, pos);
        assert!(!state.prefs.fixed);

        // 隐藏后可恢复。
        let pos = header_button_pos(&state, 0);
        click_at(&ctx, &mut state, pos);
        assert!(state.prefs.hidden);
        state.prefs.hidden = false;
        run_frame(&ctx, &mut state, vec![]);
        run_frame(&ctx, &mut state, vec![]);
        assert!(state.rect.is_positive(), "偏好恢复后浮岛重新出现");
    }

    #[test]
    fn title_drag_snaps_to_nearest_corner_and_stays_inside_view() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
        let mut state = HarnessState {
            prefs: EditHudPreferences::default(),
            host: EditHudHost::default(),
            view: rect(),
            rect: egui::Rect::NOTHING,
        };
        run_frame(&ctx, &mut state, vec![]);
        run_frame(&ctx, &mut state, vec![]);
        let start = title_center(&state);
        let end = egui::pos2(80.0, 320.0);
        run_frame(&ctx, &mut state, vec![Event::PointerMoved(start)]);
        run_frame(&ctx, &mut state, vec![click_event(start, true)]);
        run_frame(
            &ctx,
            &mut state,
            vec![Event::PointerMoved(egui::pos2(260.0, 180.0))],
        );
        run_frame(&ctx, &mut state, vec![Event::PointerMoved(end)]);
        run_frame(&ctx, &mut state, vec![click_event(end, false)]);
        run_frame(&ctx, &mut state, vec![]);
        run_frame(&ctx, &mut state, vec![]);
        assert_eq!(state.prefs.corner, EditHudCorner::BottomLeft);
        assert!(state.rect.min.x >= 0.0 && state.rect.max.x <= 600.0);
        assert!(state.rect.min.y >= 0.0 && state.rect.max.y <= 400.0);
        assert!((state.rect.min.x - 8.0).abs() < 1.5);
        assert!((state.rect.max.y - 392.0).abs() < 1.5);
    }

    fn doc_with_two_notes() -> Document {
        use yinhe_core::NoteEvent;
        let mut doc = Document::empty();
        let track = 1u16; // 0 号是 Master，音轨从 1 开始
        let n = doc.data.model.tracks.len();
        doc.edit.track_pianoroll_visible = vec![true; n];
        doc.edit.track_visible = vec![true; n];
        doc.edit.track_locked = vec![false; n];
        doc.edit.track_selected = [track].into_iter().collect();
        for (start, vel) in [(0u32, 40u8), (100u32, 80u8)] {
            doc.add_note(
                track,
                NoteEvent {
                    id: 0,
                    start_tick: start,
                    end_tick: start + 100,
                    key: 60,
                    velocity: vel,
                },
            )
            .expect("add note");
        }
        doc.edit.selected.clear();
        doc.edit
            .selected
            .add_rect_track(0, 300, 60, 60, track, track);
        doc.edit.sel_rect.rects = vec![(0.0, 300.0, 60, 60)];
        doc
    }

    struct FieldTestState {
        doc: Document,
        prefs: EditHudPreferences,
        host: EditHudHost,
        view: egui::Rect,
        changes: usize,
        applied: Vec<crate::selection::note_fields::NoteFieldEditRequest>,
    }

    fn field_harness(doc: Document) -> egui_kittest::Harness<'static, FieldTestState> {
        use eframe::egui::Role;
        use egui_kittest::Harness;
        let view = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 600.0));
        Harness::builder()
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
            })
            .allow_missing_glyphs()
            .with_size(egui::vec2(800.0, 600.0))
            .build_ui_state(
                move |ui, st: &mut FieldTestState| {
                    let context = resolve_context(ui.ctx(), &st.doc, Tool::Select);
                    let target = matches!(context, HudContext::Notes { .. })
                        .then(|| crate::selection::note_fields::FieldTargetKey::from_doc(&st.doc));
                    let r = show_panel(
                        ui.ctx(),
                        st.view,
                        &context,
                        target,
                        &mut st.prefs,
                        &mut st.host,
                    );
                    if let Some(req) = r.edit {
                        st.applied.push(req);
                        if crate::selection::note_fields::commit_request_to_doc(
                            &mut st.doc,
                            st.applied.last().expect("just pushed"),
                            "batch",
                        ) {
                            st.changes += 1;
                        }
                    }
                    let _ = Role::TextInput;
                },
                FieldTestState {
                    doc,
                    prefs: EditHudPreferences::default(),
                    host: EditHudHost::default(),
                    view,
                    changes: 0,
                    applied: Vec::new(),
                },
            )
    }

    fn velocities(doc: &Document) -> Vec<u8> {
        doc.data.model.notes[60]
            .iter()
            .map(|n| n.velocity)
            .collect()
    }

    #[test]
    fn hud_velocity_expressions_use_shared_parser_and_one_undo() {
        use eframe::egui::Key;
        use eframe::egui::Role;
        use egui_kittest::kittest::Queryable as _;
        let label = crate::selection::note_fields::field_label(
            yinhe_editor_core::document::note_edit::NoteField::Velocity,
        )
        .to_string();
        for (expr, expected) in [
            ("+10", vec![50u8, 90u8]),
            ("x0.8", vec![32u8, 64u8]),
            ("100", vec![100u8, 100u8]),
        ] {
            let mut h = field_harness(doc_with_two_notes());
            h.run();
            let input = h.get_by_role_and_label(Role::TextInput, &label);
            input.click();
            h.step();
            h.event(egui::Event::Text(expr.into()));
            h.key_press(Key::Enter);
            h.step();
            h.step();
            assert_eq!(velocities(&h.state().doc), expected, "expr {expr}");
            assert_eq!(h.state().changes, 1, "一次确认只提交一次: {expr}");
            assert_eq!(h.state().doc.undo_past_len(), 1, "一次有效编辑一次撤销");
            let doc = &mut h.state_mut().doc;
            assert!(doc.undo());
            assert_eq!(velocities(doc), vec![40, 80]);
            assert!(doc.redo());
            assert_eq!(velocities(doc), expected);
        }
    }

    #[test]
    fn hud_noop_expression_and_relative_drag_commit_once() {
        use eframe::egui::Key;
        use eframe::egui::Role;
        use egui_kittest::kittest::Queryable as _;
        let label = crate::selection::note_fields::field_label(
            yinhe_editor_core::document::note_edit::NoteField::Velocity,
        )
        .to_string();

        let mut h = field_harness(doc_with_two_notes());
        h.run();
        h.get_by_role_and_label(Role::TextInput, &label).click();
        h.step();
        h.event(egui::Event::Text("+0".into()));
        h.key_press(Key::Enter);
        h.step();
        h.step();
        assert_eq!(h.state().changes, 0, "无变化表达式不得提交");
        assert_eq!(h.state().doc.undo_past_len(), 0);

        let mut h = field_harness(doc_with_two_notes());
        h.run();
        let from = h.get_by_role_and_label(Role::Label, &label).rect().center();
        // 相对拖动 10 档（每档 4px）：40/80 → 50/90。
        crate::test_support::drag(&mut h, from, from + egui::vec2(40.0, 0.0), 4);
        h.step();
        assert_eq!(velocities(&h.state().doc), vec![50, 90]);
        assert_eq!(h.state().changes, 1);
        assert_eq!(h.state().doc.undo_past_len(), 1);
        let req = &h.state().applied[0];
        assert!(req.drag_delta != 0, "拖动请求应标记相对拖动");
    }

    #[test]
    fn hud_invalid_expression_and_esc_cancel_write_nothing() {
        use eframe::egui::{Key, Role};
        use egui_kittest::kittest::Queryable as _;
        let label = crate::selection::note_fields::field_label(
            yinhe_editor_core::document::note_edit::NoteField::Velocity,
        )
        .to_string();

        // 无效表达式不写入，缓冲清空后下一有效输入仍可提交。
        let mut h = field_harness(doc_with_two_notes());
        h.run();
        h.get_by_role_and_label(Role::TextInput, &label).click();
        h.step();
        h.event(egui::Event::Text("abc".into()));
        h.key_press(Key::Enter);
        h.step();
        h.step();
        assert_eq!(velocities(&h.state().doc), vec![40, 80]);
        assert_eq!(h.state().changes, 0);
        assert_eq!(h.state().doc.undo_past_len(), 0);
        h.get_by_role_and_label(Role::TextInput, &label).click();
        h.step();
        h.event(egui::Event::Text("+10".into()));
        h.key_press(Key::Enter);
        h.step();
        h.step();
        assert_eq!(velocities(&h.state().doc), vec![50, 90]);

        // Esc 取消最内层编辑，不提交、不清选区。
        let mut h = field_harness(doc_with_two_notes());
        h.run();
        h.get_by_role_and_label(Role::TextInput, &label).click();
        h.step();
        h.event(egui::Event::Text("+10".into()));
        h.key_press(Key::Escape);
        h.step();
        h.step();
        assert_eq!(velocities(&h.state().doc), vec![40, 80]);
        assert_eq!(h.state().changes, 0);
        assert_eq!(h.state().doc.undo_past_len(), 0);
        let context = resolve_context(&h.ctx, &h.state().doc, Tool::Select);
        assert!(matches!(context, HudContext::Notes { summary } if summary.count == 2));
    }

    #[test]
    fn hud_mixed_values_show_range_in_each_theme() {
        use crate::ui_kit::tokens::Palette;
        let summary = SelectedNoteSummary {
            count: 2,
            velocity: None,
            gate: Some(100),
            key: None,
            tick: None,
            velocity_range: Some((40, 80)),
            gate_range: Some((100, 100)),
            key_range: Some((60, 64)),
            tick_range: Some((0, 100)),
        };
        assert_eq!(
            crate::selection::note_fields::field_display(
                yinhe_editor_core::document::note_edit::NoteField::Velocity,
                &summary,
                0
            )
            .1,
            "40–80"
        );
        // 深浅主题下浮岛填充跟随主题底色并保持半透明，而不是写死色号。
        let dark = Palette::dark();
        let light = Palette::light();
        assert_ne!(dark.bg, light.bg);
        // 静息更透、交互更实：两档都由同一主题底色派生。
        let base = crate::theme::island_bg();
        let dark_resting = island_fill(RESTING_ALPHA);
        let dark_active = island_fill(ACTIVE_ALPHA);
        assert!(dark_resting.a() < dark_active.a());
        assert_eq!(dark_resting.a(), (RESTING_ALPHA * 255.0).round() as u8);
        let premultiplied = egui::Color32::from_rgba_unmultiplied(
            base.r(),
            base.g(),
            base.b(),
            (RESTING_ALPHA * 255.0).round() as u8,
        );
        assert_eq!(dark_resting, premultiplied);
        assert_eq!(light.bg.r(), crate::ui_kit::tokens::Palette::light().bg.r());
    }

    #[test]
    fn stale_field_request_never_writes_after_target_changes() {
        use yinhe_editor_core::num_expr::parse_num_expr;
        let mut doc = doc_with_two_notes();
        let target = crate::selection::note_fields::FieldTargetKey::from_doc(&doc);
        let req = crate::selection::note_fields::NoteFieldEditRequest {
            target,
            field: yinhe_editor_core::document::note_edit::NoteField::Velocity,
            ops: parse_num_expr("+10").unwrap(),
            drag_delta: 0,
        };
        // 目标版本变化（另一编辑）后拒绝旧请求。
        let ops = parse_num_expr("+1").unwrap();
        doc.apply_note_field_edit(
            yinhe_editor_core::document::note_edit::NoteField::Velocity,
            &ops,
        )
        .unwrap();
        let before = velocities(&doc);
        assert!(!crate::selection::note_fields::commit_request_to_doc(
            &mut doc, &req, "batch"
        ));
        assert_eq!(velocities(&doc), before);
        assert_eq!(doc.undo_past_len(), 0);
    }

    #[test]
    fn hud_and_sidebar_share_cached_selection_summary() {
        use crate::selection::panel::{
            compute_cached, reset_summary_cache_misses_for_test, summary_cache_misses_for_test,
        };
        let ctx = egui::Context::default();
        let mut doc = doc_with_two_notes();
        reset_summary_cache_misses_for_test();
        let context = resolve_context(&ctx, &doc, Tool::Select);
        assert!(matches!(context, HudContext::Notes { summary } if summary.count == 2));
        // 侧栏与批处理同帧/连续帧读取同一份摘要。
        let side = compute_cached(&ctx, &doc).expect("selection");
        let _batch = compute_cached(&ctx, &doc).expect("selection");
        assert_eq!(side.summary.unwrap().count, 2);
        assert_eq!(summary_cache_misses_for_test(), 1, "同一版本只扫描一次");

        // 编辑推进修订号后缓存失效并重算。
        let ops = yinhe_editor_core::num_expr::parse_num_expr("+5").unwrap();
        doc.apply_note_field_edit(
            yinhe_editor_core::document::note_edit::NoteField::Velocity,
            &ops,
        )
        .unwrap();
        let context = resolve_context(&ctx, &doc, Tool::Select);
        assert!(
            matches!(context, HudContext::Notes { summary } if summary.velocity_range == Some((45, 85)))
        );
        assert_eq!(summary_cache_misses_for_test(), 2);
    }

    /// 用生产 PR 音符 GPU 管线离屏渲染密集彩色音符背景（透明底，真实 shader 输出）。
    fn render_dense_canvas_image(dark: bool, width: u32, height: u32) -> Option<egui::ColorImage> {
        use yinhe_wgpu::{InstanceRenderer, NoteInstance, Uniforms};
        let wgpu_state = crate::test_support::headless_render_state()?;
        let mut renderer = InstanceRenderer::new(
            wgpu_state.device.clone(),
            wgpu_state.queue.clone(),
            wgpu_state.target_format,
        );
        if !renderer.supports_progressive_batches() {
            eprintln!("GUARD_SKIP: 无头 GPU 不支持 progressive batches，跳过密集背景截图");
            return None;
        }
        renderer.begin_streaming_cull_upload();
        let track_count = 8usize;
        for key in 40..=92u8 {
            let mut notes = Vec::new();
            for col in 0..90u32 {
                let start = col * 9 + (u32::from(key) % 3) * 2;
                let end = start + 7;
                let track = ((col + u32::from(key)) % track_count as u32) as u16;
                let velocity = 40 + ((col * 11 + u32::from(key) * 7) % 85) as u8;
                notes.push(NoteInstance {
                    start_tick: start,
                    end_tick: end,
                    packed: NoteInstance::pack(key, track, velocity),
                });
            }
            notes.sort_by_key(|n| n.start_tick);
            if !renderer.stream_upload_key_raw(key, &notes, 1) {
                return None;
            }
        }
        let colors: Vec<[f32; 4]> = yinhe_types::TRACK_PALETTE
            .iter()
            .take(track_count)
            .map(|c| [c[0], c[1], c[2], 1.0])
            .collect();
        renderer.upload_track_colors(&colors);
        renderer.upload_track_mask(&vec![true; track_count]);
        renderer.upload_track_selected(&std::collections::HashSet::new());
        renderer.upload_selection(&yinhe_wgpu::build_selection_uniform(
            &yinhe_core::Selection::default(),
        ));
        let mut render_ctx = crate::render_context::RenderContext::from_render_state(
            std::sync::Arc::clone(&wgpu_state),
            width,
            height,
        );
        let uniforms = Uniforms {
            width: width as f32,
            height: height as f32,
            scroll_x: 0.0,
            scroll_y: 470.0,
            pixels_per_tick: 1.0,
            key_height: 10.0,
            keyboard_width: 0.0,
            mode: 1,
            key_count: 128,
            key_offset: 0,
            row_count: 128,
            dark_theme: u32::from(dark),
            note_outline: 1,
            track_count: track_count as u32,
            ..Default::default()
        };
        let mut state = crate::piano_view::progressive::ProgressiveState::default();
        let mut budget = crate::paint_budget::SharedFrameBudget::default();
        let version = crate::piano_view::progressive::ContentVersion::new(1, 1);
        for _ in 0..2 {
            budget.begin_frame();
            renderer.upload_uniforms(uniforms);
            let _ = state.frame(crate::piano_view::progressive::FrameRequest {
                render_ctx: &mut render_ctx,
                renderer: &mut renderer,
                uniforms: &uniforms,
                version,
                doc_id: 1,
                dirty_ranges: None,
                style_dirty_ranges: None,
                requested_physical: (width, height),
                lod_enabled: false,
                selected_has_notes: false,
            });
            let _ = wgpu_state.device.poll(wgpu::PollType::wait_indefinitely());
        }
        let pixels = crate::test_support::read_rgba(
            &wgpu_state.device,
            &wgpu_state.queue,
            render_ctx.front_texture(),
            width,
            height,
        );
        let bytes: Vec<u8> = pixels.into_iter().flatten().collect();
        Some(egui::ColorImage::from_rgba_unmultiplied(
            [width as usize, height as usize],
            &bytes,
        ))
    }

    /// 离屏同状态截图（深/浅主题 + 音符属性 + 密集真实画布背景），默认忽略，按需手动生成。
    #[test]
    #[ignore = "需要 wgpu 设备，手动生成 HUD 验收截图"]
    fn render_hud_screenshots_dark_light_and_notes() {
        use egui_kittest::Harness;
        use yinhe_theme::base::BaseColors;
        let out_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("workspace root")
            .join("target/edit-hud");
        let _ = std::fs::create_dir_all(&out_dir);
        let view = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 420.0));
        let task_doc = doc_with_two_notes();
        let mut task = HumanizeTask::start(
            &task_doc,
            egui::ViewportId::ROOT,
            task_doc.edit.selected.clone(),
            task_doc.edit.sel_rect.clone(),
        )
        .expect("humanize task");
        task.velocity = 12;
        task.refresh_preview();

        struct ShotState {
            prefs: EditHudPreferences,
            host: EditHudHost,
            context: HudContext,
            target: Option<crate::selection::note_fields::FieldTargetKey>,
            view: egui::Rect,
            dense_bg: Option<egui::ColorImage>,
            dense_tex: Option<egui::TextureHandle>,
        }

        let shoot = |name: &str,
                     base: BaseColors,
                     context: HudContext,
                     target: Option<crate::selection::note_fields::FieldTargetKey>,
                     task: Option<HumanizeTask>,
                     dense_bg: Option<egui::ColorImage>| {
            let mut h = Harness::builder()
                .wgpu()
                .with_context_setup(move |ctx| {
                    crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
                    crate::theme::set_theme(base);
                    crate::theme::apply_to_ctx(ctx);
                })
                .with_size(egui::vec2(800.0, 420.0))
                .build_ui_state(
                    |ui, st: &mut ShotState| {
                        ui.painter()
                            .rect_filled(ui.max_rect(), 0.0, crate::theme::workspace_bg());
                        let canvas_rect = egui::Rect::from_min_max(
                            egui::pos2(0.0, 20.0),
                            egui::pos2(800.0, 420.0),
                        );
                        ui.painter()
                            .rect_filled(canvas_rect, 0.0, crate::theme::canvas_bg());
                        if let Some(image) = st.dense_bg.as_ref() {
                            if st.dense_tex.is_none() {
                                st.dense_tex = Some(ui.ctx().load_texture(
                                    "hud_dense_real_canvas",
                                    image.clone(),
                                    egui::TextureOptions::NEAREST,
                                ));
                            }
                            if let Some(tex) = st.dense_tex.as_ref() {
                                ui.painter().image(
                                    tex.id(),
                                    canvas_rect,
                                    egui::Rect::from_min_max(
                                        egui::pos2(0.0, 0.0),
                                        egui::pos2(1.0, 1.0),
                                    ),
                                    egui::Color32::WHITE,
                                );
                            }
                        }
                        let _ = show_panel(
                            ui.ctx(),
                            st.view,
                            &st.context,
                            st.target,
                            &mut st.prefs,
                            &mut st.host,
                        );
                    },
                    ShotState {
                        prefs: EditHudPreferences::default(),
                        host: EditHudHost {
                            humanize_task: task,
                            ..Default::default()
                        },
                        context,
                        target,
                        view,
                        dense_bg,
                        dense_tex: None,
                    },
                );
            h.run();
            h.run();
            let image = h.render().expect("render HUD screenshot");
            image
                .save(out_dir.join(format!("{name}.png")))
                .expect("save screenshot");
        };

        let target = Some(crate::selection::note_fields::FieldTargetKey {
            doc_id: 1,
            revision: 1,
            selection_hash: 1,
        });
        let notes_context = || HudContext::Notes {
            summary: SelectedNoteSummary {
                count: 2,
                velocity: None,
                gate: Some(120),
                key: None,
                tick: None,
                velocity_range: Some((40, 100)),
                gate_range: Some((120, 120)),
                key_range: Some((60, 64)),
                tick_range: Some((0, 480)),
            },
        };
        let regions_context = || HudContext::Regions {
            ids: vec![RegionId(1), RegionId(2)],
            summary: {
                let mut s = RegionParamSummary::from_single(
                    90,
                    Some(RegionGrid::new(60, RegionGridAlign::RowStart, 0.5)),
                    &VelocityGradient::Linear {
                        start_velocity: 32,
                        end_velocity: 127,
                        start_tick: 0.0,
                        start_key: 61.0,
                        end_tick: 480.0,
                        end_key: 61.0,
                    },
                );
                s.object_count = 2;
                s.editable_count = 1;
                s.generated_count = Some(240);
                s.generated_estimate = false;
                s
            },
            writable: true,
            fallback_grid: RegionGrid::new(120, RegionGridAlign::Grid, 1.0),
        };
        let make_task = || {
            let task_doc = doc_with_two_notes();
            let mut t = HumanizeTask::start(
                &task_doc,
                egui::ViewportId::ROOT,
                task_doc.edit.selected.clone(),
                task_doc.edit.sel_rect.clone(),
            )
            .expect("humanize task");
            t.velocity = 12;
            t.refresh_preview();
            t
        };

        shoot(
            "h1-hud-resting-dark",
            BaseColors::DARK,
            HudContext::Resting {
                project_notes: 123456,
            },
            None,
            None,
            None,
        );
        shoot(
            "h1-hud-notes-light",
            BaseColors::LIGHT,
            notes_context(),
            target,
            None,
            None,
        );
        shoot(
            "h2-hud-region-defaults-dark",
            BaseColors::DARK,
            HudContext::RegionDefaults {
                defaults: RegionCreateDefaults {
                    velocity: Some(90),
                    grid: Some(RegionGrid::new(60, RegionGridAlign::RowStart, 0.5)),
                    velocity_gradient: VelocityGradient::Row {
                        start_velocity: 30,
                        end_velocity: 120,
                    },
                },
                effective_velocity: 90,
                fallback_grid: RegionGrid::new(120, RegionGridAlign::Grid, 1.0),
            },
            target,
            None,
            None,
        );
        shoot(
            "h2-hud-regions-light",
            BaseColors::LIGHT,
            regions_context(),
            target,
            None,
            None,
        );
        shoot(
            "h3-hud-humanize-dark",
            BaseColors::DARK,
            HudContext::Humanize { target_count: 2 },
            None,
            Some(task),
            None,
        );

        // 真实 GPU 音符渲染密集背景：深/浅主题下复核浮岛半透明底色与文字可读性。
        let dark_bg = render_dense_canvas_image(true, 800, 400);
        let light_bg = render_dense_canvas_image(false, 800, 400);
        if let Some(dark_bg) = dark_bg {
            shoot(
                "h2-hud-regions-dense-dark",
                BaseColors::DARK,
                regions_context(),
                target,
                None,
                Some(dark_bg.clone()),
            );
            shoot(
                "h3-hud-humanize-dense-dark",
                BaseColors::DARK,
                HudContext::Humanize { target_count: 2 },
                None,
                Some(make_task()),
                Some(dark_bg),
            );
        }
        if let Some(light_bg) = light_bg {
            shoot(
                "h1-hud-notes-dense-light",
                BaseColors::LIGHT,
                notes_context(),
                target,
                None,
                Some(light_bg.clone()),
            );
            shoot(
                "h3-hud-humanize-dense-light",
                BaseColors::LIGHT,
                HudContext::Humanize { target_count: 2 },
                None,
                Some(make_task()),
                Some(light_bg),
            );
        }
    }
    #[test]
    fn hud_blocks_hover_and_hud_started_drag_but_lets_canvas_drag_cross() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
        let mut state = HarnessState {
            prefs: EditHudPreferences::default(),
            host: EditHudHost::default(),
            view: rect(),
            rect: egui::Rect::NOTHING,
        };
        run_frame(&ctx, &mut state, vec![]);
        run_frame(&ctx, &mut state, vec![]);
        let hud = state.rect;
        let inside = hud.center();
        let outside = egui::pos2(80.0, 320.0);

        run_frame(&ctx, &mut state, vec![Event::PointerMoved(inside)]);
        assert!(
            crate::view_interaction::hud_blocks_pointer(&ctx),
            "悬停 HUD 应阻止画布输入"
        );
        run_frame(&ctx, &mut state, vec![Event::PointerMoved(outside)]);
        assert!(
            !crate::view_interaction::hud_blocks_pointer(&ctx),
            "画布上悬停仍可缩放/交互"
        );

        // HUD 起手拖动移到画布外：整个手势期间仍归 HUD。
        run_frame(&ctx, &mut state, vec![Event::PointerMoved(inside)]);
        run_frame(&ctx, &mut state, vec![click_event(inside, true)]);
        run_frame(&ctx, &mut state, vec![Event::PointerMoved(outside)]);
        assert!(
            crate::view_interaction::hud_blocks_pointer(&ctx),
            "HUD 起手拖出面板仍应占用指针"
        );
        run_frame(&ctx, &mut state, vec![click_event(outside, false)]);
        run_frame(&ctx, &mut state, vec![Event::PointerMoved(outside)]);

        // 画布起手拖动穿越 HUD：不阻止画布继续收到移动/松手。
        run_frame(&ctx, &mut state, vec![Event::PointerMoved(outside)]);
        run_frame(&ctx, &mut state, vec![click_event(outside, true)]);
        run_frame(&ctx, &mut state, vec![Event::PointerMoved(inside)]);
        assert!(
            !crate::view_interaction::hud_blocks_pointer(&ctx),
            "画布起手穿越 HUD 不得被截断"
        );
        run_frame(&ctx, &mut state, vec![click_event(inside, false)]);
    }
}
