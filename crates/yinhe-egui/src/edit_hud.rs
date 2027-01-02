//! 桌面编辑 HUD：PR 有效绘图区内的常驻浮岛。
//!
//! 容器只管位置、显隐、折叠、焦点占用和密度；后续普通音符/区域/专项任务
//! 内容与编辑命令独立拆分子模块。当前阶段实现宿主与静息/选区数量。

use eframe::egui;
use egui_material_icons::icons::{
    ICON_ADD, ICON_CHEVRON_LEFT, ICON_CHEVRON_RIGHT, ICON_CLOSE, ICON_EXPAND_LESS,
    ICON_EXPAND_MORE, ICON_HOME, ICON_KEEP, ICON_PUSH_PIN, ICON_TIMELINE,
};
use rust_i18n::t;
use yinhe_editor_core::audio_settings::layout::{EditHudCorner, EditHudPreferences};
use yinhe_editor_core::batch_ops::SelectedNoteSummary;
use yinhe_editor_core::document::Document;
use yinhe_editor_core::edit_state::RegionCreateDefaults;
use yinhe_editor_core::right_panel_layout::PanelKind;
use yinhe_types::{RegionGrid, RegionGridAlign, RegionId, VelocityGradient};

mod humanize;
pub(crate) mod nav;
#[cfg(test)]
mod nav_tests;
pub(crate) mod precision;
mod region;
#[cfg(test)]
mod task_host_tests;

use crate::menu_model::{Menu, MenuItem};
use crate::theme;
use crate::tool::Tool;
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};
pub(crate) use humanize::HumanizeTask;
pub(crate) use humanize::HumanizeTaskAction;
pub(crate) use precision::{PrecisionKind, PrecisionTask, PrecisionTaskAction};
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
/// 内容标题行高度（逻辑点）。
const TITLE_ROW_H: f32 = 22.0;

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
    /// 进行中的非模态专项任务（类人化）；不落盘、不跨启动恢复。
    pub(crate) humanize_task: Option<HumanizeTask>,
    /// 进行中的精确编辑任务（Riff/时间渐变/量化/参数化切分）；与类人化任务互斥。
    pub(crate) precision_task: Option<PrecisionTask>,
    /// 上一帧 HUD 是否实际渲染（首帧/从隐藏或任务唤出时直接落目标，不播展开动画）。
    pub(crate) visible_last_frame: bool,
    /// HUD 多组导航/首页/临时页运行期状态（不落盘）。
    pub(crate) nav: nav::HudNav,
    /// 当前活动任务正文实际宿主容器（只绘制一次可交互正文）。
    pub(crate) task_host: yinhe_editor_core::audio_settings::ui_session::PanelContainer,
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
            precision_task: None,
            visible_last_frame: false,
            nav: nav::HudNav::default(),
            task_host: yinhe_editor_core::audio_settings::ui_session::PanelContainer::Hud,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PanelDrag {
    pub(crate) pointer_start: egui::Pos2,
}

/// HUD 当前上下文（显示优先级由 resolve 统一决定）。
#[allow(dead_code)]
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
    /// 精确编辑任务：锁定目标与参数，预览/统计/应用共用规则。
    Precision {
        kind: PrecisionKind,
        target_count: usize,
    },
    /// 拖动中的 Riff 实时延伸反馈（松手仍走原提交流程）。
    RiffDrag {
        feedback: crate::piano_view::drag::RiffDragFeedback,
    },
    /// 拖动中的时间渐变实时弯曲/曲线反馈。
    WarpDrag {
        feedback: crate::piano_view::drag::WarpDragFeedback,
    },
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
    pub(crate) precision_action: Option<PrecisionTaskAction>,
    pub(crate) precision_changed: bool,
    pub(crate) requests: Vec<nav::HudRequest>,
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
        HudContext::Resting { .. } | HudContext::Invalid { .. } => 300.0,
        HudContext::Notes { .. } => 320.0,
        HudContext::RegionDefaults { .. }
        | HudContext::Draft { .. }
        | HudContext::Regions { .. }
        | HudContext::Mixed { .. } => 330.0,
        HudContext::Humanize { .. } => 330.0,
        HudContext::Precision { kind, .. } => kind.width().max(300.0),
        HudContext::RiffDrag { .. } | HudContext::WarpDrag { .. } => 320.0,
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

/// 无目标且关闭静息行时 HUD 完全不占位；主动收起的小按钮始终保留，
/// 不被静息显示偏好吞掉；菜单主动隐藏 hidden 仍完全隐藏。
#[allow(dead_code)]
pub(crate) fn should_render(ctx: &HudContext, prefs: &EditHudPreferences) -> bool {
    !prefs.hidden && (prefs.collapsed || !(ctx.is_resting() && !prefs.show_resting))
}

/// 带多组导航的渲染判定：关闭静息只抑制空闲智能内容，不隐藏主动打开的
/// 首页/变换/添加、临时页、手动页、任务或已收起的小按钮。
pub(crate) fn should_render_host(
    ctx: &HudContext,
    prefs: &EditHudPreferences,
    host: &EditHudHost,
) -> bool {
    if prefs.hidden {
        return false;
    }
    if prefs.collapsed
        || host.nav.overlay != nav::HudOverlay::None
        || host.nav.temp_page.is_some()
        || host.humanize_task.is_some()
        || host.precision_task.is_some()
    {
        return true;
    }
    let manual_page = prefs
        .groups
        .columns
        .iter()
        .find_map(|c| c.active_kind())
        .is_some_and(|k| k != PanelKind::Smart);
    if manual_page {
        return true;
    }
    !(ctx.is_resting() && !prefs.show_resting)
}

fn corner_on_right(corner: EditHudCorner) -> bool {
    matches!(corner, EditHudCorner::TopRight | EditHudCorner::BottomRight)
}

fn corner_on_bottom(corner: EditHudCorner) -> bool {
    matches!(
        corner,
        EditHudCorner::BottomLeft | EditHudCorner::BottomRight
    )
}

fn collapse_toggle_button(ui: &mut egui::Ui, tokens: &Tokens, collapsed: bool) -> egui::Response {
    let name = if collapsed {
        t!("edit_hud.action.expand")
    } else {
        t!("edit_hud.action.collapse")
    };
    let icon = if collapsed {
        ICON_EXPAND_MORE
    } else {
        ICON_EXPAND_LESS
    };
    let resp = crate::ui_kit::controls::icon_button_sized(
        ui,
        tokens,
        icon,
        name.as_ref(),
        false,
        true,
        BTN_SIZE,
    );
    crate::widgets::hint::hover(ui.ctx(), &resp, name.as_ref());
    resp
}

#[derive(Default)]
struct HudBodyOut {
    field_edit: Option<crate::selection::note_fields::NoteFieldEditRequest>,
    region_edit: Option<RegionEditRequest>,
    region_ids: Vec<RegionId>,
    task_action: Option<HumanizeTaskAction>,
    task_audition_toggled: bool,
    precision_action: Option<PrecisionTaskAction>,
    precision_changed: bool,
    request: Option<nav::HudRequest>,
}

impl HudBodyOut {
    fn merge(&mut self, other: HudBodyOut) {
        if self.field_edit.is_none() {
            self.field_edit = other.field_edit;
        }
        if self.region_edit.is_none() {
            self.region_edit = other.region_edit;
            self.region_ids = other.region_ids;
        }
        if self.task_action.is_none() {
            self.task_action = other.task_action;
        }
        self.task_audition_toggled |= other.task_audition_toggled;
        if self.precision_action.is_none() {
            self.precision_action = other.precision_action;
        }
        self.precision_changed |= other.precision_changed;
        if self.request.is_none() {
            self.request = other.request;
        }
    }
}

fn mixed_subset_selector(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    host: &mut EditHudHost,
    note_count: usize,
    region_count: usize,
    target: crate::selection::note_fields::FieldTargetKey,
) -> bool {
    let note_label = format!("{} {}", t!("edit_hud.title.notes"), note_count);
    let region_label = format!("{} {}", t!("edit_hud.title.regions"), region_count);
    let options = [note_label, region_label];
    let refs: Vec<&str> = options.iter().map(|s| s.as_str()).collect();
    let mut active = host.mixed_subset.map(|s| match s {
        MixedSubset::Notes => 0usize,
        MixedSubset::Regions => 1usize,
    });
    let changed = ui
        .push_id(("hud_mixed_subset", target.doc_id, target.revision), |ui| {
            crate::ui_kit::controls::segmented_control_optional(
                ui,
                tokens,
                &refs,
                &mut active,
                "hud_mixed_subset",
                true,
            )
        })
        .inner;
    if changed {
        host.mixed_subset = active.map(|i| {
            if i == 0 {
                MixedSubset::Notes
            } else {
                MixedSubset::Regions
            }
        });
    }
    changed
}

fn context_title_count(context: &HudContext, host: &EditHudHost) -> (String, Option<String>) {
    let mixed_subset = if matches!(context, HudContext::Mixed { .. }) {
        host.mixed_subset
    } else {
        None
    };
    let title = match (context, mixed_subset) {
        (HudContext::Resting { .. }, _) => t!("edit_hud.title.project"),
        (HudContext::Notes { .. }, _) => t!("edit_hud.title.notes"),
        (HudContext::RegionDefaults { .. }, _) => t!("edit_hud.title.region_defaults"),
        (HudContext::Draft { .. }, _) => t!("edit_hud.title.region_draft"),
        (HudContext::Regions { .. }, _) => t!("edit_hud.title.regions"),
        (HudContext::Mixed { .. }, Some(MixedSubset::Notes)) => t!("edit_hud.title.notes"),
        (HudContext::Mixed { .. }, Some(MixedSubset::Regions)) => t!("edit_hud.title.regions"),
        (HudContext::Mixed { .. }, None) => t!("edit_hud.title.mixed"),
        (HudContext::Invalid { .. }, _) => t!("edit_hud.title.edit"),
        (HudContext::Humanize { .. }, _) => t!("dialog.humanize.title"),
        (HudContext::Precision { kind, .. }, _) => {
            let key = kind.title_key();
            t!(key)
        }
        (HudContext::RiffDrag { .. }, _) => t!("edit_hud.title.riff_drag"),
        (HudContext::WarpDrag { .. }, _) => t!("edit_hud.title.warp_drag"),
    }
    .to_string();
    let count = match context {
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
        HudContext::Humanize { target_count } | HudContext::Precision { target_count, .. } => {
            Some(target_count.to_string())
        }
        HudContext::RiffDrag { .. } | HudContext::WarpDrag { .. } => None,
    };
    (title, count)
}

fn context_count_for_launch(context: &HudContext) -> Option<String> {
    match context {
        HudContext::Notes { summary } => Some(summary.count.to_string()),
        HudContext::Regions { summary, .. } => Some(summary.object_count.to_string()),
        HudContext::Mixed {
            note_summary,
            region_ids,
            ..
        } => Some(format!("{} / {}", note_summary.count, region_ids.len())),
        HudContext::Resting { project_notes } => Some(project_notes.to_string()),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn show_context_body(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    inner_w: f32,
    context: &HudContext,
    field_target: Option<crate::selection::note_fields::FieldTargetKey>,
    host: &mut EditHudHost,
) -> HudBodyOut {
    let mut out = HudBodyOut::default();
    let region_target = field_target.unwrap_or(crate::selection::note_fields::FieldTargetKey {
        doc_id: 0,
        revision: 0,
        selection_hash: 0,
    });
    match context {
        HudContext::Resting { project_notes } => {
            let text = t!("edit_hud.project_notes", n = project_notes);
            let _ = typography::text_wrapped(
                ui,
                tokens,
                TypeStyle::Body,
                tokens.palette.text,
                text.as_ref(),
                inner_w,
            );
        }
        HudContext::Notes { summary } => {
            if let Some(target) = field_target {
                out.field_edit = crate::selection::note_fields::show_note_fields(
                    ui, tokens, summary, target, true,
                );
            } else {
                let text = t!("edit_hud.notes_count", n = summary.count);
                let _ = typography::text_wrapped(
                    ui,
                    tokens,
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
            out.region_edit = region::show_region_panel(
                ui,
                tokens,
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
            out.region_edit = region::show_region_panel(
                ui,
                tokens,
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
            out.region_ids = ids.clone();
            out.region_edit = region::show_region_panel(
                ui,
                tokens,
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
            mixed_subset_selector(
                ui,
                tokens,
                host,
                note_summary.count as usize,
                mixed_ids.len(),
                region_target,
            );
            match host.mixed_subset {
                Some(MixedSubset::Notes) => {
                    if let Some(target) = field_target {
                        out.field_edit = crate::selection::note_fields::show_note_fields(
                            ui,
                            tokens,
                            note_summary,
                            target,
                            true,
                        );
                    }
                }
                Some(MixedSubset::Regions) => {
                    out.region_ids = mixed_ids.clone();
                    ui.add_space(tokens.px(2.0));
                    out.region_edit = region::show_region_panel(
                        ui,
                        tokens,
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
                let (_, toggled) = humanize::show_task_body(ui, tokens, task);
                out.task_audition_toggled |= toggled;
            }
        }
        HudContext::Precision { .. } => {
            if let Some(task) = host.precision_task.as_mut() {
                out.precision_changed = task.show_body(ui, tokens) || out.precision_changed;
            }
        }
        HudContext::RiffDrag { feedback } => {
            let (full_x, tail_x) = crate::piano_view::drag::riff_extent_breakdown(
                feedback.extent_ticks,
                feedback.period_ticks,
            );
            let (full_y, tail_y) = crate::piano_view::drag::riff_extent_breakdown(
                feedback.extent_keys,
                feedback.period_keys,
            );
            let step = t!(
                "edit_hud.task.riff.step",
                ticks = feedback.period_ticks,
                keys = feedback.period_keys
            );
            let line_x = t!(
                "edit_hud.task.riff.live_x",
                extent = format!("{:+}", feedback.extent_ticks),
                full = full_x,
                tail = tail_x
            );
            let line_y = t!(
                "edit_hud.task.riff.live_y",
                extent = format!("{:+}", feedback.extent_keys),
                full = full_y,
                tail = tail_y
            );
            for line in [step, line_x, line_y] {
                precision::body_text(ui, tokens, line.as_ref());
            }
        }
        HudContext::WarpDrag { feedback } => {
            let line = t!(
                "edit_hud.task.warp.live",
                bend = format!("{:+.2}", feedback.bend),
                front = feedback.front_percent,
                back = feedback.back_percent
            );
            precision::body_text(ui, tokens, line.as_ref());
            let chart_w = ui.available_width().max(tokens.px(80.0));
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(chart_w, tokens.px(108.0)), egui::Sense::hover());
            crate::widgets::warp_curve::paint_warp_curve(ui, tokens, rect, feedback.bend);
        }
        HudContext::Invalid {
            note_count,
            region_count,
        } => {
            let text = t!("edit_hud.target.invalid");
            let _ = typography::text_wrapped(
                ui,
                tokens,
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
                tokens,
                TypeStyle::Caption,
                tokens.palette.text_3,
                counts.as_ref(),
                inner_w,
            );
        }
    }
    out
}

fn show_manual_notes_body(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    inner_w: f32,
    context: &HudContext,
    field_target: Option<crate::selection::note_fields::FieldTargetKey>,
    host: &mut EditHudHost,
) -> HudBodyOut {
    let mut out = HudBodyOut::default();
    let region_target = field_target.unwrap_or(crate::selection::note_fields::FieldTargetKey {
        doc_id: 0,
        revision: 0,
        selection_hash: 0,
    });
    match context {
        HudContext::Notes { summary } => {
            if let Some(target) = field_target {
                out.field_edit = crate::selection::note_fields::show_note_fields(
                    ui, tokens, summary, target, true,
                );
            } else {
                let text = t!("edit_hud.notes_count", n = summary.count);
                let _ = typography::text_wrapped(
                    ui,
                    tokens,
                    TypeStyle::Body,
                    tokens.palette.text,
                    text.as_ref(),
                    inner_w,
                );
            }
        }
        HudContext::Mixed {
            note_summary,
            region_ids,
            ..
        } => {
            mixed_subset_selector(
                ui,
                tokens,
                host,
                note_summary.count as usize,
                region_ids.len(),
                region_target,
            );
            match host.mixed_subset {
                Some(MixedSubset::Notes) => {
                    if let Some(target) = field_target {
                        out.field_edit = crate::selection::note_fields::show_note_fields(
                            ui,
                            tokens,
                            note_summary,
                            target,
                            true,
                        );
                    }
                }
                _ => {
                    let text = t!("edit_hud.page.no_note_target");
                    let _ = typography::text_wrapped(
                        ui,
                        tokens,
                        TypeStyle::Body,
                        tokens.palette.text_3,
                        text.as_ref(),
                        inner_w,
                    );
                }
            }
        }
        _ => {
            let text = t!("edit_hud.page.no_note_target");
            let _ = typography::text_wrapped(
                ui,
                tokens,
                TypeStyle::Body,
                tokens.palette.text_3,
                text.as_ref(),
                inner_w,
            );
        }
    }
    out
}

fn show_manual_mirinae_body(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    inner_w: f32,
    context: &HudContext,
    field_target: Option<crate::selection::note_fields::FieldTargetKey>,
    host: &mut EditHudHost,
) -> HudBodyOut {
    let mut out = HudBodyOut::default();
    let region_target = field_target.unwrap_or(crate::selection::note_fields::FieldTargetKey {
        doc_id: 0,
        revision: 0,
        selection_hash: 0,
    });
    match context {
        HudContext::RegionDefaults {
            defaults,
            effective_velocity,
            fallback_grid,
        } => {
            out.region_edit = region::show_region_panel(
                ui,
                tokens,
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
            out.region_edit = region::show_region_panel(
                ui,
                tokens,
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
            out.region_ids = ids.clone();
            out.region_edit = region::show_region_panel(
                ui,
                tokens,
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
            region_ids,
            region_summary,
            region_writable,
            fallback_grid,
            ..
        } => {
            mixed_subset_selector(
                ui,
                tokens,
                host,
                note_summary.count as usize,
                region_ids.len(),
                region_target,
            );
            if host.mixed_subset == Some(MixedSubset::Regions) {
                out.region_ids = region_ids.clone();
                out.region_edit = region::show_region_panel(
                    ui,
                    tokens,
                    region_target,
                    RegionPanelInput::Permanent {
                        summary: region_summary.clone(),
                        writable: *region_writable,
                        fallback_grid: *fallback_grid,
                    },
                );
            } else if host.mixed_subset == Some(MixedSubset::Notes) {
                let text = t!("edit_hud.page.no_region_target");
                let _ = typography::text_wrapped(
                    ui,
                    tokens,
                    TypeStyle::Body,
                    tokens.palette.text_3,
                    text.as_ref(),
                    inner_w,
                );
            }
        }
        _ => {
            let text = t!("edit_hud.page.no_region_target");
            let _ = typography::text_wrapped(
                ui,
                tokens,
                TypeStyle::Body,
                tokens.palette.text_3,
                text.as_ref(),
                inner_w,
            );
            ui.add_space(tokens.px(4.0));
            let label = t!("edit_hud.page.enter_region_tool").to_string();
            if crate::ui_kit::controls::button_ex(
                ui,
                tokens,
                &label,
                crate::ui_kit::controls::ButtonKind::Secondary,
                crate::ui_kit::controls::ButtonSize::Small,
                None,
                true,
            )
            .clicked()
            {
                out.request = Some(nav::HudRequest::ActivateCatalog {
                    id: crate::panel_catalog::CatalogId::Tool(Tool::Line),
                    from_recent: false,
                });
            }
        }
    }
    out
}

fn compact_row(ui: &mut egui::Ui, label: &str, value: String) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.label(
            egui::RichText::new(label.to_string())
                .size(crate::theme::BODY_FONT)
                .color(crate::theme::text_secondary()),
        );
        ui.label(
            egui::RichText::new(value)
                .size(crate::theme::BODY_FONT)
                .color(crate::theme::text_primary()),
        );
    });
}

fn show_compact_stats_body(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    kind: PanelKind,
    context: &HudContext,
    doc: Option<&Document>,
    host: &EditHudHost,
) -> HudBodyOut {
    let out = HudBodyOut::default();
    match kind {
        PanelKind::Summary => {
            let project_notes = doc
                .map(|d| d.data.model.view_note_count())
                .or(match context {
                    HudContext::Resting { project_notes } => Some(*project_notes),
                    _ => None,
                })
                .unwrap_or(0);
            compact_row(
                ui,
                t!("edit_hud.page.project_notes").as_ref(),
                project_notes.to_string(),
            );
            if let Some(doc) = doc {
                compact_row(
                    ui,
                    t!("edit_hud.page.track_count").as_ref(),
                    doc.data.model.tracks.len().to_string(),
                );
                if let Some(track) = doc
                    .edit
                    .track_selected
                    .iter()
                    .next()
                    .copied()
                    .map(|i| i as usize)
                    .filter(|i| *i < doc.data.model.tracks.len())
                {
                    compact_row(
                        ui,
                        t!("edit_hud.page.selected_track").as_ref(),
                        doc.data.model.tracks[track].name.clone(),
                    );
                    if let Some(info) = doc.edit.track_cache.info.get(track) {
                        compact_row(
                            ui,
                            t!("edit_hud.page.track_notes").as_ref(),
                            info.note_count.to_string(),
                        );
                        compact_row(
                            ui,
                            t!("edit_hud.page.track_events").as_ref(),
                            info.event_count.to_string(),
                        );
                    }
                }
            } else {
                let (_, count) = context_title_count(context, host);
                if let Some(count) = count {
                    compact_row(ui, t!("edit_hud.title.notes").as_ref(), count);
                }
            }
        }
        PanelKind::Song => {
            if let Some(doc) = doc {
                let meta = &doc.data.model.meta;
                compact_row(
                    ui,
                    t!("edit_hud.page.project_name").as_ref(),
                    meta.name.clone(),
                );
                compact_row(ui, t!("edit_hud.page.ppq").as_ref(), meta.ppq.to_string());
                compact_row(
                    ui,
                    t!("edit_hud.page.track_count").as_ref(),
                    doc.data.model.tracks.len().to_string(),
                );
                compact_row(
                    ui,
                    t!("edit_hud.page.project_notes").as_ref(),
                    doc.data.model.view_note_count().to_string(),
                );
            } else if let HudContext::Resting { project_notes } = context {
                compact_row(
                    ui,
                    t!("edit_hud.page.project_notes").as_ref(),
                    project_notes.to_string(),
                );
            } else {
                let text = t!("edit_hud.page.no_document");
                let _ = typography::text_wrapped(
                    ui,
                    tokens,
                    TypeStyle::Body,
                    tokens.palette.text_3,
                    text.as_ref(),
                    ui.available_width(),
                );
            }
        }
        PanelKind::Selection => {
            if let Some(doc) = doc {
                if let Some(data) = crate::selection::panel::compute_cached(ui.ctx(), doc) {
                    compact_row(
                        ui,
                        t!("edit_hud.page.selection_rects").as_ref(),
                        match data.view {
                            crate::selection::panel::SelView::Pr => data.pr_rects.len(),
                            crate::selection::panel::SelView::Ar => data.ar_rects.len(),
                            crate::selection::panel::SelView::Am => {
                                data.am_rects.iter().map(|(_, rs)| rs.len()).sum()
                            }
                        }
                        .to_string(),
                    );
                    compact_row(
                        ui,
                        t!("edit_hud.page.selection_notes").as_ref(),
                        data.summary
                            .as_ref()
                            .map(|s| s.count.to_string())
                            .unwrap_or_else(|| "0".to_string()),
                    );
                    compact_row(
                        ui,
                        t!("edit_hud.page.tick_span").as_ref(),
                        format!(
                            "{} – {}",
                            crate::selection::panel::fmt_tick(data.t0),
                            crate::selection::panel::fmt_tick(data.t1)
                        ),
                    );
                } else {
                    let text = t!("edit_hud.page.no_selection");
                    let _ = typography::text_wrapped(
                        ui,
                        tokens,
                        TypeStyle::Body,
                        tokens.palette.text_3,
                        text.as_ref(),
                        ui.available_width(),
                    );
                }
            } else {
                let (_, count) = context_title_count(context, host);
                if let Some(count) = count {
                    compact_row(ui, t!("edit_hud.page.selection_notes").as_ref(), count);
                }
            }
        }
        PanelKind::Track => {
            if let Some(doc) = doc {
                if let Some(track) = doc
                    .edit
                    .track_selected
                    .iter()
                    .next()
                    .copied()
                    .map(|i| i as usize)
                    .filter(|i| *i < doc.data.model.tracks.len())
                {
                    let t = &doc.data.model.tracks[track];
                    compact_row(
                        ui,
                        t!("edit_hud.page.selected_track").as_ref(),
                        t.name.clone(),
                    );
                    compact_row(
                        ui,
                        t!("edit_hud.page.channel").as_ref(),
                        t.channel.to_string(),
                    );
                    if let Some(info) = doc.edit.track_cache.info.get(track) {
                        compact_row(
                            ui,
                            t!("edit_hud.page.track_notes").as_ref(),
                            info.note_count.to_string(),
                        );
                        compact_row(
                            ui,
                            t!("edit_hud.page.track_events").as_ref(),
                            info.event_count.to_string(),
                        );
                    }
                } else {
                    let text = t!("edit_hud.page.no_track");
                    let _ = typography::text_wrapped(
                        ui,
                        tokens,
                        TypeStyle::Body,
                        tokens.palette.text_3,
                        text.as_ref(),
                        ui.available_width(),
                    );
                }
            } else {
                let text = t!("edit_hud.page.no_track");
                let _ = typography::text_wrapped(
                    ui,
                    tokens,
                    TypeStyle::Body,
                    tokens.palette.text_3,
                    text.as_ref(),
                    ui.available_width(),
                );
            }
        }
        _ => {}
    }
    out
}

pub(crate) fn active_task_panel_kind(host: &EditHudHost) -> Option<PanelKind> {
    if host.humanize_task.is_some() {
        return Some(PanelKind::Humanize);
    }
    host.precision_task.as_ref().map(|task| match task.kind() {
        PrecisionKind::Riff => PanelKind::RiffTask,
        PrecisionKind::Warp => PanelKind::WarpTask,
        PrecisionKind::Quantize => PanelKind::QuantizeTask,
        PrecisionKind::Split => PanelKind::SplitTask,
    })
}

fn task_panel_kind_for_precision(kind: PrecisionKind) -> PanelKind {
    match kind {
        PrecisionKind::Riff => PanelKind::RiffTask,
        PrecisionKind::Warp => PanelKind::WarpTask,
        PrecisionKind::Quantize => PanelKind::QuantizeTask,
        PrecisionKind::Split => PanelKind::SplitTask,
    }
}

fn active_task_kind_for_context(context: &HudContext) -> Option<PanelKind> {
    match context {
        HudContext::Humanize { .. } => Some(PanelKind::Humanize),
        HudContext::Precision { kind, .. } => Some(task_panel_kind_for_precision(*kind)),
        _ => None,
    }
}

/// 当前帧 HUD 是否正在显示活动任务正文（返回任务页面类型）。
fn hud_showing_task_kind(
    context: &HudContext,
    prefs: &EditHudPreferences,
    host: &EditHudHost,
) -> Option<PanelKind> {
    if let Some(kind) = active_task_kind_for_context(context) {
        return Some(kind);
    }
    let active = active_task_panel_kind(host)?;
    if host.task_host != yinhe_editor_core::audio_settings::ui_session::PanelContainer::Hud {
        return None;
    }
    if host.nav.temp_task_active {
        return Some(active);
    }
    if host.nav.overlay == nav::HudOverlay::None && host.nav.temp_page.is_none() {
        for col in &prefs.groups.columns {
            if col.active_kind() == Some(active) && !col.collapsed {
                return Some(active);
            }
        }
    }
    None
}

fn show_task_launch_body(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    inner_w: f32,
    kind: PanelKind,
    host: &EditHudHost,
    surface: yinhe_editor_core::audio_settings::ui_session::PanelContainer,
) -> HudBodyOut {
    let mut out = HudBodyOut::default();
    let active = active_task_panel_kind(host);
    if let Some(active_kind) = active
        && active_kind != kind
    {
        let text = t!("edit_hud.task.active_other");
        let _ = typography::text_wrapped(
            ui,
            tokens,
            TypeStyle::Body,
            tokens.palette.text_2,
            text.as_ref(),
            inner_w,
        );
        ui.add_space(tokens.px(4.0));
        let label = t!("edit_hud.task.return").to_string();
        if crate::ui_kit::controls::button_ex(
            ui,
            tokens,
            &label,
            crate::ui_kit::controls::ButtonKind::Secondary,
            crate::ui_kit::controls::ButtonSize::Small,
            None,
            true,
        )
        .clicked()
        {
            out.request = Some(nav::HudRequest::FocusTaskHost);
        }
        return out;
    }
    let entry = crate::panel_catalog::entry_for_id(crate::panel_catalog::CatalogId::Panel(kind));
    let avail = entry
        .as_ref()
        .map(|e| crate::panel_catalog::availability(e, host.nav.catalog_input))
        .unwrap_or(crate::panel_catalog::CatalogAvailability {
            enabled: false,
            reason: Some(t!("catalog.reason.no_document")),
        });
    let label = t!("edit_hud.task.start").to_string();
    let resp = crate::ui_kit::controls::button_ex(
        ui,
        tokens,
        &label,
        crate::ui_kit::controls::ButtonKind::Primary,
        crate::ui_kit::controls::ButtonSize::Small,
        None,
        avail.enabled,
    );
    if let Some(reason) = avail.reason.as_deref() {
        let _ = resp.clone().on_hover_text(reason);
        if resp.has_focus() {
            let _ = egui::Tooltip::always_open(
                ui.ctx().clone(),
                resp.layer_id,
                resp.id,
                egui::PopupAnchor::ParentRect(resp.rect),
            )
            .show(|ui| {
                ui.label(reason);
            });
        }
        crate::widgets::hint::hover(ui.ctx(), &resp, reason);
    }
    if avail.enabled && resp.clicked() {
        out.request = Some(
            if surface == yinhe_editor_core::audio_settings::ui_session::PanelContainer::Hud {
                nav::HudRequest::StartTask { kind }
            } else {
                nav::HudRequest::StartTaskOn {
                    kind,
                    host: surface,
                }
            },
        );
    }
    out
}

fn show_task_page_body(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    inner_w: f32,
    kind: PanelKind,
    context: &HudContext,
    host: &mut EditHudHost,
    surface: yinhe_editor_core::audio_settings::ui_session::PanelContainer,
) -> HudBodyOut {
    let active = active_task_panel_kind(host);
    if active != Some(kind) {
        return show_task_launch_body(ui, tokens, inner_w, kind, host, surface);
    }
    if host.task_host != surface {
        let mut out = HudBodyOut::default();
        let text = t!("edit_hud.task.active_elsewhere");
        let _ = typography::text_wrapped(
            ui,
            tokens,
            TypeStyle::Body,
            tokens.palette.text_2,
            text.as_ref(),
            inner_w,
        );
        ui.add_space(tokens.px(4.0));
        let label = t!("edit_hud.task.return").to_string();
        if crate::ui_kit::controls::button_ex(
            ui,
            tokens,
            &label,
            crate::ui_kit::controls::ButtonKind::Secondary,
            crate::ui_kit::controls::ButtonSize::Small,
            None,
            true,
        )
        .clicked()
        {
            out.request = Some(nav::HudRequest::FocusTaskHost);
        }
        return out;
    }
    let mut out = HudBodyOut::default();
    match kind {
        PanelKind::Humanize => {
            if let Some(task) = host.humanize_task.as_mut() {
                let (_, toggled) = humanize::show_task_body(ui, tokens, task);
                out.task_audition_toggled |= toggled;
            }
        }
        PanelKind::RiffTask
        | PanelKind::WarpTask
        | PanelKind::QuantizeTask
        | PanelKind::SplitTask => {
            if let Some(task) = host.precision_task.as_mut() {
                out.precision_changed = task.show_body(ui, tokens) || out.precision_changed;
            }
        }
        _ => {}
    }
    let _ = context;
    out
}

fn page_title_count(
    kind: PanelKind,
    context: &HudContext,
    doc: Option<&Document>,
    host: &EditHudHost,
) -> (String, Option<String>) {
    match kind {
        PanelKind::Smart => context_title_count(context, host),
        PanelKind::Notes => (
            t!("panel.tab.notes").to_string(),
            match context {
                HudContext::Notes { summary } => Some(summary.count.to_string()),
                HudContext::Mixed { note_summary, .. } => Some(note_summary.count.to_string()),
                _ => None,
            },
        ),
        PanelKind::Mirinae => (
            t!("panel.tab.mirinae").to_string(),
            match context {
                HudContext::Regions { summary, .. } => Some(summary.object_count.to_string()),
                HudContext::Mixed { region_ids, .. } => Some(region_ids.len().to_string()),
                HudContext::Draft { .. } => Some("1".to_string()),
                _ => None,
            },
        ),
        PanelKind::Summary | PanelKind::Song | PanelKind::Track | PanelKind::Selection => {
            let count = match kind {
                PanelKind::Summary | PanelKind::Song => doc
                    .map(|d| d.data.model.view_note_count())
                    .or(match context {
                        HudContext::Resting { project_notes } => Some(*project_notes),
                        _ => None,
                    }),
                PanelKind::Selection => match context {
                    HudContext::Notes { summary } => Some(summary.count as u64),
                    HudContext::Regions { summary, .. } => Some(summary.object_count as u64),
                    HudContext::Mixed {
                        note_summary,
                        region_ids,
                        ..
                    } => Some(note_summary.count as u64 + region_ids.len() as u64),
                    _ => None,
                },
                _ => None,
            };
            let key = kind.label_key();
            (t!(key).to_string(), count.map(|c| c.to_string()))
        }
        kind if kind.is_task() => {
            let count = if active_task_panel_kind(host) == Some(kind) {
                host.humanize_task
                    .as_ref()
                    .map(|t| t.target_count())
                    .or_else(|| host.precision_task.as_ref().map(|t| t.target_count()))
                    .map(|n| n.to_string())
            } else {
                context_count_for_launch(context)
            };
            let key = kind.label_key();
            (t!(key).to_string(), count)
        }
        _ => {
            let key = kind.label_key();
            (t!(key).to_string(), None)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn show_page_body(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    inner_w: f32,
    kind: PanelKind,
    context: &HudContext,
    field_target: Option<crate::selection::note_fields::FieldTargetKey>,
    doc: Option<&Document>,
    host: &mut EditHudHost,
    surface: yinhe_editor_core::audio_settings::ui_session::PanelContainer,
) -> HudBodyOut {
    match kind {
        PanelKind::Smart => show_context_body(ui, tokens, inner_w, context, field_target, host),
        PanelKind::Notes => {
            show_manual_notes_body(ui, tokens, inner_w, context, field_target, host)
        }
        PanelKind::Mirinae => {
            show_manual_mirinae_body(ui, tokens, inner_w, context, field_target, host)
        }
        PanelKind::Summary | PanelKind::Song | PanelKind::Selection | PanelKind::Track => {
            show_compact_stats_body(ui, tokens, kind, context, doc, host)
        }
        kind if kind.is_task() => {
            show_task_page_body(ui, tokens, inner_w, kind, context, host, surface)
        }
        _ => show_compact_stats_body(ui, tokens, kind, context, doc, host),
    }
}

#[derive(Clone, Copy, Debug)]
enum HudTabMenuAction {
    Remove(PanelKind),
    MoveToGroup { kind: PanelKind, column: usize },
    MoveNewGroup { kind: PanelKind, at: usize },
    Customize,
}

fn build_hud_tab_menu(
    kind: PanelKind,
    gi: usize,
    prefs: &EditHudPreferences,
    host: &EditHudHost,
) -> Menu<HudTabMenuAction> {
    let locked = active_task_panel_kind(host) == Some(kind);
    let mut menu = Menu::new();
    let mut groups = Menu::new();
    for (idx, col) in prefs.groups.columns.iter().enumerate() {
        if idx == gi {
            continue;
        }
        let label = match col.tabs.first() {
            Some(first) => {
                let first_key = first.label_key();
                format!(
                    "{} · {}",
                    t!("panel.menu.group_n", n = idx + 1),
                    t!(first_key)
                )
            }
            None => t!("panel.menu.group_n", n = idx + 1).to_string(),
        };
        groups.item(
            MenuItem::new(label, HudTabMenuAction::MoveToGroup { kind, column: idx })
                .enabled(!locked),
        );
    }
    groups.item(
        MenuItem::new(
            t!("panel.menu.new_group"),
            HudTabMenuAction::MoveNewGroup { kind, at: gi + 1 },
        )
        .enabled(!locked),
    );
    menu.submenu(crate::menu_model::Submenu::new(
        t!("panel.menu.move_to_group"),
        groups,
    ));
    menu.separator();
    menu.item(
        MenuItem::new(t!("panel.menu.customize"), HudTabMenuAction::Customize)
            .icon(egui_material_icons::icons::ICON_TUNE),
    );
    menu.separator();
    menu.item(
        MenuItem::new(t!("panel.menu.unpin_hud"), HudTabMenuAction::Remove(kind))
            .icon(ICON_KEEP)
            .enabled(!locked),
    );
    menu.item(
        MenuItem::new(t!("panel.menu.remove_tab"), HudTabMenuAction::Remove(kind))
            .icon(ICON_CLOSE)
            .enabled(!locked),
    );
    let _ = host;
    menu
}

#[derive(Clone, Copy, Debug)]
enum HudGroupMenuAction {
    AddPanel,
    AddGroup(PanelKind),
    ToggleCollapse(usize),
    CollapseOthers(usize),
    CollapseAll,
    ExpandAll,
    MoveUp(usize),
    MoveDown(usize),
    Customize,
    ResetHud,
}

fn build_hud_group_menu(
    gi: usize,
    collapsed: bool,
    prefs: &EditHudPreferences,
) -> Menu<HudGroupMenuAction> {
    let mut menu = Menu::new();
    menu.item(MenuItem::new(
        t!("panel.menu.add_panel"),
        HudGroupMenuAction::AddPanel,
    ));
    let mut child = Menu::new();
    for kind in PanelKind::ALL.into_iter().filter(|k| k.allows_hud()) {
        let key = kind.label_key();
        child.item(
            MenuItem::new(t!(key), HudGroupMenuAction::AddGroup(kind))
                .icon(crate::panel_catalog::panel_icon(kind)),
        );
    }
    let _ = &mut child;
    menu.submenu(crate::menu_model::Submenu::new(
        t!("panel.menu.add_group"),
        child,
    ));
    menu.separator();
    menu.item(MenuItem::new(
        if collapsed {
            t!("panel.menu.expand_group").to_string()
        } else {
            t!("panel.menu.collapse_group").to_string()
        },
        HudGroupMenuAction::ToggleCollapse(gi),
    ));
    menu.item(MenuItem::new(
        t!("panel.menu.collapse_others").to_string(),
        HudGroupMenuAction::CollapseOthers(gi),
    ));
    menu.item(MenuItem::new(
        t!("panel.menu.collapse_all").to_string(),
        HudGroupMenuAction::CollapseAll,
    ));
    menu.item(MenuItem::new(
        t!("panel.menu.expand_all").to_string(),
        HudGroupMenuAction::ExpandAll,
    ));
    if prefs.groups.columns.len() > 1 {
        menu.separator();
        menu.item(
            MenuItem::new(
                t!("panel.menu.move_group_up"),
                HudGroupMenuAction::MoveUp(gi),
            )
            .enabled(gi > 0),
        );
        menu.item(
            MenuItem::new(
                t!("panel.menu.move_group_down"),
                HudGroupMenuAction::MoveDown(gi),
            )
            .enabled(gi + 1 < prefs.groups.columns.len()),
        );
    }
    menu.separator();
    menu.item(
        MenuItem::new(t!("panel.menu.customize"), HudGroupMenuAction::Customize)
            .icon(egui_material_icons::icons::ICON_TUNE),
    );
    menu.item(MenuItem::new(
        t!("panel.menu.reset_hud"),
        HudGroupMenuAction::ResetHud,
    ));
    menu
}

fn apply_hud_group_action(
    action: HudGroupMenuAction,
    prefs: &mut EditHudPreferences,
    host: &mut EditHudHost,
    requests: &mut Vec<nav::HudRequest>,
) -> bool {
    let mut changed = false;
    match action {
        HudGroupMenuAction::AddPanel => {
            let active_group = prefs
                .groups
                .columns
                .iter()
                .position(|c| c.active_kind().is_some())
                .unwrap_or(0);
            host.nav.overlay = nav::HudOverlay::Add;
            host.nav.temp_page = None;
            host.nav.temp_task_active = false;
            host.nav.add_query.clear();
            host.nav.focus_search = true;
            let _ = active_group;
        }
        HudGroupMenuAction::AddGroup(kind) => {
            if active_task_panel_kind(host) == Some(kind) && prefs.groups.contains(kind) {
                return false;
            }
            let at = prefs.groups.columns.len();
            changed |= prefs.groups.add_group_with(kind, at).is_some();
        }
        HudGroupMenuAction::ToggleCollapse(gi) => {
            if let Some(col) = prefs.groups.columns.get_mut(gi) {
                col.collapsed = !col.collapsed;
                changed = true;
            }
        }
        HudGroupMenuAction::CollapseOthers(gi) => {
            for (i, col) in prefs.groups.columns.iter_mut().enumerate() {
                let target = i != gi;
                if col.collapsed != target {
                    col.collapsed = target;
                    changed = true;
                }
            }
        }
        HudGroupMenuAction::CollapseAll => {
            changed |= prefs.groups.set_all_collapsed(true);
        }
        HudGroupMenuAction::ExpandAll => {
            changed |= prefs.groups.set_all_collapsed(false);
        }
        HudGroupMenuAction::MoveUp(gi) => {
            changed |= prefs.groups.move_column(gi, gi.saturating_sub(1));
        }
        HudGroupMenuAction::MoveDown(gi) => {
            changed |= prefs.groups.move_column(
                gi,
                (gi + 1).min(prefs.groups.columns.len().saturating_sub(1)),
            );
        }
        HudGroupMenuAction::Customize => {
            requests.push(nav::HudRequest::OpenCustomize(
                yinhe_editor_core::audio_settings::ui_session::PanelContainer::Hud,
            ));
        }
        HudGroupMenuAction::ResetHud => {
            if active_task_panel_kind(host).is_some() {
                return false;
            }
            let reset = yinhe_editor_core::right_panel_layout::default_hud_layout();
            if prefs.groups != reset {
                prefs.groups = reset;
                changed = true;
            }
            host.nav.exit_overlay();
        }
    }
    changed
}

#[derive(Clone, Copy, Debug)]
enum HudTitleMenuAction {
    TogglePin,
    AddContent,
    CollapseGroups,
    ExpandGroups,
    Customize,
}

fn apply_hud_title_action(
    action: HudTitleMenuAction,
    prefs: &mut EditHudPreferences,
    host: &mut EditHudHost,
    requests: &mut Vec<nav::HudRequest>,
) -> bool {
    match action {
        HudTitleMenuAction::TogglePin => {
            prefs.fixed = !prefs.fixed;
            true
        }
        HudTitleMenuAction::AddContent => {
            host.nav.overlay = nav::HudOverlay::Add;
            host.nav.temp_page = None;
            host.nav.temp_task_active = false;
            host.nav.add_query.clear();
            host.nav.focus_search = true;
            false
        }
        HudTitleMenuAction::CollapseGroups => {
            if prefs.groups.columns.len() <= 1 {
                if prefs.collapsed {
                    return false;
                }
                prefs.collapsed = true;
                true
            } else {
                prefs.groups.set_all_collapsed(true)
            }
        }
        HudTitleMenuAction::ExpandGroups => {
            if prefs.groups.columns.len() <= 1 {
                if !prefs.collapsed {
                    return false;
                }
                prefs.collapsed = false;
                true
            } else {
                prefs.groups.set_all_collapsed(false)
            }
        }
        HudTitleMenuAction::Customize => {
            requests.push(nav::HudRequest::OpenCustomize(
                yinhe_editor_core::audio_settings::ui_session::PanelContainer::Hud,
            ));
            false
        }
    }
}

fn hud_title_menu(prefs: &EditHudPreferences) -> Menu<HudTitleMenuAction> {
    let mut menu = Menu::new();
    menu.item(
        MenuItem::new(t!("edit_hud.action.pin"), HudTitleMenuAction::TogglePin)
            .icon(ICON_PUSH_PIN)
            .selected(prefs.fixed),
    );
    menu.item(MenuItem::new(
        t!("panel.menu.add_content"),
        HudTitleMenuAction::AddContent,
    ));
    menu.separator();
    menu.item(MenuItem::new(
        t!("panel.menu.collapse_all"),
        HudTitleMenuAction::CollapseGroups,
    ));
    menu.item(MenuItem::new(
        t!("panel.menu.expand_all"),
        HudTitleMenuAction::ExpandGroups,
    ));
    menu.separator();
    menu.item(
        MenuItem::new(t!("panel.menu.customize"), HudTitleMenuAction::Customize)
            .icon(egui_material_icons::icons::ICON_TUNE),
    );
    menu
}

#[allow(clippy::too_many_arguments)]
fn paint_hud_title_row(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    inner_w: f32,
    title: &str,
    count: Option<&str>,
    prefs: &mut EditHudPreferences,
    host: &mut EditHudHost,
    requests: &mut Vec<nav::HudRequest>,
    id_salt: impl std::hash::Hash + std::fmt::Debug + Copy,
    can_pin_temp: Option<PanelKind>,
) -> (bool, bool, bool) {
    let row_h = tokens.px(TITLE_ROW_H);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(inner_w, row_h), egui::Sense::hover());
    let sense = if prefs.fixed {
        egui::Sense::click()
    } else {
        egui::Sense::click_and_drag()
    };
    let resp = ui.interact(rect, ui.scope_id().with(("hud_title", id_salt)), sense);
    let mut changed = false;
    let mut pin_clicked = false;
    let mut pin_content = false;
    let mut text_right = rect.max.x;
    if can_pin_temp.is_some() {
        let btn_rect = egui::Rect::from_center_size(
            egui::pos2(rect.max.x - tokens.px(11.0), rect.center().y),
            egui::vec2(tokens.px(20.0), tokens.px(20.0)),
        );
        let btn = ui.interact(
            btn_rect,
            ui.scope_id().with(("hud_title_pin_content", id_salt)),
            egui::Sense::click(),
        );
        crate::ui_kit::a11y::name_button(&btn, t!("panel.menu.pin_current_group").to_string());
        if btn.hovered() {
            ui.painter().rect_filled(
                btn_rect,
                tokens.px(4.0),
                crate::theme::hover_color(crate::theme::island_bg()),
            );
        }
        ui.painter().text(
            btn_rect.center(),
            egui::Align2::CENTER_CENTER,
            ICON_KEEP.codepoint,
            egui::FontId::new(tokens.px(14.0), ICON_KEEP.font_family()),
            tokens.palette.text_2,
        );
        crate::widgets::hint::hover(ui.ctx(), &btn, t!("panel.menu.pin_current_group"));
        if btn.clicked() {
            pin_content = true;
        }
        text_right = btn_rect.min.x - tokens.px(4.0);
    }
    let text = match count {
        Some(c) => format!("{title} · {c}"),
        None => title.to_string(),
    };
    let color = tokens.palette.text;
    let galley = typography::layout_truncated(
        ui.painter(),
        tokens,
        TypeStyle::Body,
        color,
        &text,
        (text_right - rect.min.x).max(1.0),
    );
    ui.painter().galley(
        egui::pos2(rect.min.x, rect.center().y - galley.size().y * 0.5),
        galley,
        color,
    );
    if let Some(action) =
        crate::widgets::context_menu::show_for_response(&resp, || hud_title_menu(prefs))
    {
        changed |= apply_hud_title_action(action, prefs, host, requests);
        if matches!(action, HudTitleMenuAction::TogglePin) {
            pin_clicked = true;
        }
    }
    if pin_content && let Some(kind) = can_pin_temp {
        let gi = prefs
            .groups
            .columns
            .iter()
            .position(|c| c.active_kind().is_some())
            .unwrap_or(0);
        changed |= nav::pin_to_group(prefs, kind, gi, false);
        changed |= nav::activate_existing_tab(prefs, &mut host.nav, kind);
        host.nav.temp_page = None;
    }
    let drag_started = resp.drag_started() && !prefs.fixed;
    let drag_stopped = resp.drag_stopped() && !prefs.fixed;
    let _ = pin_clicked;
    (drag_started, drag_stopped, changed)
}

/// 绘制一个组的标签条；返回 (布局变化, 每个标签矩形, 请求)。
#[allow(clippy::too_many_arguments)]
fn paint_hud_tab_strip(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    rect: egui::Rect,
    gi: usize,
    prefs: &mut EditHudPreferences,
    host: &mut EditHudHost,
    requests: &mut Vec<nav::HudRequest>,
) -> (bool, Vec<egui::Rect>, bool) {
    let mut changed = false;
    let mut chips = Vec::new();
    let mut clicked_nav = false;
    if gi >= prefs.groups.columns.len() {
        return (false, chips, false);
    }
    let tabs = prefs.groups.columns[gi].tabs.clone();
    let active = prefs.groups.columns[gi].active;
    let tab_size = tokens.px(BTN_SIZE);
    let gap = tokens.px(2.0);
    let title_gap = tokens.px(3.0);
    let icon_size = tokens.px(15.0);
    let icon_pad = (tab_size - icon_size) * 0.5;
    let label_offset = icon_pad + icon_size + title_gap;
    let avail_w = rect.width().max(0.0);
    let clip_rect = rect.intersect(ui.clip_rect());

    // 溢出时预留左右滚动按钮。
    let arrows_reserve = if tabs.len() > 1 {
        tokens.px(16.0) * 2.0 + tokens.px(2.0)
    } else {
        0.0
    };
    let mut scroll_x: f32 = ui
        .data(|d| {
            d.get_temp(egui::Id::unique((
                "hud_tab_scroll",
                gi,
                tabs.first().copied(),
            )))
        })
        .unwrap_or(0.0);

    struct HudTabPlan {
        kind: PanelKind,
        label: String,
        galley: std::sync::Arc<egui::Galley>,
        icon: egui_material_icons::MaterialIcon,
        selected: bool,
        target_w: f32,
        progress: f32,
        width: f32,
        rect: egui::Rect,
    }
    let build_plans = |max_label_w: f32, ui: &egui::Ui| -> Vec<HudTabPlan> {
        tabs.iter()
            .enumerate()
            .map(|(ti, &kind)| {
                let selected = ti == active;
                let key = kind.label_key();
                let label = t!(key).to_string();
                let galley = typography::layout_truncated(
                    ui.painter(),
                    tokens,
                    TypeStyle::Label,
                    egui::Color32::PLACEHOLDER,
                    &label,
                    max_label_w.max(0.0),
                );
                let expanded_w = tab_size + title_gap + galley.size().x;
                let target_w = if selected { expanded_w } else { tab_size };
                let progress = crate::ui_kit::animation::animate_f32(
                    ui.ctx(),
                    egui::Id::unique(("hud_tab_select", gi, kind)),
                    if selected { 1.0 } else { 0.0 },
                    crate::ui_kit::animation::duration::MOVE,
                    true,
                );
                let width = tab_size + (expanded_w - tab_size).max(0.0) * progress.clamp(0.0, 1.0);
                HudTabPlan {
                    kind,
                    label,
                    galley,
                    icon: crate::panel_catalog::panel_icon(kind),
                    selected,
                    target_w,
                    progress,
                    width,
                    rect: egui::Rect::ZERO,
                }
            })
            .collect()
    };

    let full_plans = build_plans((avail_w - tab_size - title_gap).max(0.0), ui);
    let full_total = full_plans.iter().map(|p| p.target_w).sum::<f32>()
        + gap * full_plans.len().saturating_sub(1) as f32;
    let overflow = full_total > avail_w + 0.5 && avail_w > 0.0;
    let tabs_right = if overflow {
        (rect.max.x - arrows_reserve).max(rect.min.x)
    } else {
        rect.max.x
    };
    let clip_w = (tabs_right - rect.min.x).max(0.0);
    let mut plans = if overflow {
        build_plans((clip_w - tab_size - title_gap).max(0.0), ui)
    } else {
        full_plans
    };
    // 选中标题优先缩短，仍放不下再横向滚动。
    let total_w =
        plans.iter().map(|p| p.target_w).sum::<f32>() + gap * plans.len().saturating_sub(1) as f32;
    let max_scroll = (total_w - clip_w).max(0.0);
    scroll_x = scroll_x.clamp(0.0, max_scroll);
    let scroll_id = egui::Id::unique(("hud_tab_scroll", gi, tabs.first().copied()));
    let active_id = scroll_id.with("active");
    let last_active: Option<usize> = ui.data(|d| d.get_temp(active_id));
    if last_active != Some(active) {
        if let Some(sel_idx) = plans.iter().position(|p| p.selected) {
            let before: f32 = plans[..sel_idx].iter().map(|p| p.target_w + gap).sum();
            let sel_right = before + plans[sel_idx].target_w;
            if before < scroll_x {
                scroll_x = before;
            } else if sel_right > scroll_x + clip_w {
                scroll_x = (sel_right - clip_w).min(max_scroll);
            }
        }
        ui.data_mut(|d| d.insert_temp(active_id, active));
    }
    scroll_x = scroll_x.clamp(0.0, max_scroll);
    let mut x = rect.min.x - scroll_x;
    let chip_y = rect.center().y - tab_size * 0.5;
    for plan in &mut plans {
        plan.rect =
            egui::Rect::from_min_size(egui::pos2(x, chip_y), egui::vec2(plan.width, tab_size));
        x += plan.width + gap;
    }
    let tabs_clip = egui::Rect::from_min_max(
        egui::pos2(rect.min.x, rect.min.y),
        egui::pos2(tabs_right.max(rect.min.x), rect.max.y),
    )
    .intersect(clip_rect);
    let clip_painter = ui.painter().with_clip_rect(tabs_clip);
    let mut menu_action: Option<HudTabMenuAction> = None;
    for (ti, plan) in plans.iter().enumerate() {
        chips.push(plan.rect);
        let visible = plan.rect.intersect(tabs_clip);
        if !visible.is_positive() {
            continue;
        }
        let resp = ui.interact(
            visible,
            ui.scope_id().with(("hud_tab", gi, ti, plan.kind)),
            egui::Sense::click_and_drag(),
        );
        crate::ui_kit::a11y::name_tab(&resp, plan.label.clone(), plan.selected);
        crate::ui_kit::a11y::set_command_id(
            &resp,
            &format!("panel.{}", crate::panel_catalog::panel_id(plan.kind)),
        );
        let hovered = resp.hovered();
        let hover_t = crate::ui_kit::animation::animate_f32(
            ui.ctx(),
            egui::Id::unique(("hud_tab_hover", gi, plan.kind)),
            if hovered && !plan.selected { 1.0 } else { 0.0 },
            crate::ui_kit::animation::duration::HOVER,
            true,
        );
        let color = crate::ui_kit::animation::lerp_color(
            theme::text_primary(),
            theme::accent_text(),
            plan.progress,
        );
        let radius = tokens.px(4.0);
        let hover_bg = crate::ui_kit::animation::lerp_color(
            egui::Color32::TRANSPARENT,
            theme::hover_color(theme::island_bg()),
            hover_t,
        );
        let bg =
            crate::ui_kit::animation::lerp_color(hover_bg, theme::accent_soft(), plan.progress);
        if bg.a() > 0 {
            clip_painter.rect_filled(plan.rect, radius, bg);
        }
        let icon_center = egui::pos2(
            plan.rect.min.x + icon_pad + icon_size * 0.5,
            plan.rect.center().y,
        );
        clip_painter.text(
            icon_center,
            egui::Align2::CENTER_CENTER,
            plan.icon.codepoint,
            egui::FontId::new(icon_size, plan.icon.font_family()),
            color,
        );
        let text_alpha = ((plan.progress - 0.4) / 0.5).clamp(0.0, 1.0);
        if text_alpha > 0.0 {
            let pos = egui::pos2(
                plan.rect.min.x + label_offset,
                plan.rect.center().y - plan.galley.size().y * 0.5,
            );
            let text_clip = plan.rect.intersect(tabs_clip);
            ui.painter().with_clip_rect(text_clip).galley(
                pos,
                plan.galley.clone(),
                color.gamma_multiply(text_alpha),
            );
        }
        if resp.has_focus() {
            ui.painter().rect_stroke(
                plan.rect.expand(tokens.px(1.5)),
                radius + tokens.px(1.5),
                egui::Stroke::new(tokens.px(1.5), tokens.palette.accent_border),
                egui::StrokeKind::Inside,
            );
        }
        let hint = match crate::panel_catalog::entry_for_id(crate::panel_catalog::CatalogId::Panel(
            plan.kind,
        ))
        .and_then(|e| {
            if e.action_id.is_empty() {
                None
            } else {
                crate::shortcuts::shortcut_text_for(ui.ctx(), e.action_id)
            }
        }) {
            Some(sc) => format!("{} · {}", plan.label, sc),
            None => plan.label.clone(),
        };
        crate::widgets::hint::hover(ui.ctx(), &resp, hint);
        if resp.clicked() {
            let mut layout_changed = false;
            if let Some(col) = prefs.groups.columns.get_mut(gi) {
                if col.active != ti {
                    col.active = ti;
                    layout_changed = true;
                }
                if col.collapsed {
                    col.collapsed = false;
                    layout_changed = true;
                }
            }
            host.nav.exit_overlay();
            host.nav.temp_page = None;
            host.nav.temp_task_active = false;
            changed |= layout_changed;
            clicked_nav = true;
        }
        if resp.drag_started() && active_task_panel_kind(host) != Some(plan.kind) {
            host.nav.tab_drag = Some(nav::HudTabDrag {
                kind: plan.kind,
                started: true,
            });
        }
        if let Some(action) = crate::widgets::context_menu::show_for_response(&resp, || {
            build_hud_tab_menu(plan.kind, gi, prefs, host)
        }) {
            menu_action = Some(action);
        }
    }
    if let Some(action) = menu_action {
        let protected = active_task_panel_kind(host);
        match action {
            HudTabMenuAction::Remove(kind) => {
                if protected != Some(kind) {
                    changed |= prefs.groups.remove_tab(kind);
                }
            }
            HudTabMenuAction::MoveToGroup { kind, column } => {
                if protected != Some(kind) {
                    prefs.groups.move_tab(kind, column, usize::MAX);
                    if let Some(col) = prefs.groups.columns.get_mut(column) {
                        col.collapsed = false;
                    }
                    changed = true;
                }
            }
            HudTabMenuAction::MoveNewGroup { kind, at } => {
                if protected != Some(kind) {
                    changed |= prefs.groups.add_group_with(kind, at).is_some();
                }
            }
            HudTabMenuAction::Customize => {
                requests.push(nav::HudRequest::OpenCustomize(
                    yinhe_editor_core::audio_settings::ui_session::PanelContainer::Hud,
                ));
            }
        }
    }
    if overflow && avail_w > 0.0 {
        let btn = tokens.px(16.0);
        let y = rect.center().y - btn * 0.5;
        let right_rect =
            egui::Rect::from_min_size(egui::pos2(rect.max.x - btn, y), egui::vec2(btn, btn));
        let left_rect =
            egui::Rect::from_min_size(egui::pos2(right_rect.min.x - btn, y), egui::vec2(btn, btn));
        let step = (clip_w * 0.6).max(tokens.px(24.0));
        for (rect, id, icon, enabled, delta) in [
            (
                left_rect,
                "hud_tab_scroll_left",
                ICON_CHEVRON_LEFT,
                scroll_x > 0.5,
                -step,
            ),
            (
                right_rect,
                "hud_tab_scroll_right",
                ICON_CHEVRON_RIGHT,
                scroll_x < max_scroll - 0.5,
                step,
            ),
        ] {
            let resp = ui.interact(
                rect,
                ui.scope_id().with((id, gi)),
                if enabled {
                    egui::Sense::click()
                } else {
                    egui::Sense::hover()
                },
            );
            let scroll_key = if delta < 0.0 {
                "hint.panel.tab_scroll_left"
            } else {
                "hint.panel.tab_scroll_right"
            };
            crate::ui_kit::a11y::name_button(&resp, t!(scroll_key).to_string());
            if enabled && resp.hovered() {
                ui.painter().rect_filled(
                    rect,
                    tokens.px(4.0),
                    theme::hover_color(theme::island_bg()),
                );
            }
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                icon.codepoint,
                egui::FontId::new(tokens.px(14.0), icon.font_family()),
                if enabled {
                    theme::text_secondary()
                } else {
                    theme::text_disabled()
                },
            );
            if enabled && resp.clicked() {
                scroll_x = (scroll_x + delta).clamp(0.0, max_scroll);
                ui.ctx().request_repaint();
            }
        }
    }
    ui.data_mut(|d| d.insert_temp(scroll_id, scroll_x));
    (changed, chips, clicked_nav)
}

fn resolve_hud_tab_drag(
    ctx: &egui::Context,
    prefs: &mut EditHudPreferences,
    host: &mut EditHudHost,
    header_rects: &[egui::Rect],
    chip_rects: &[Vec<egui::Rect>],
) -> bool {
    let Some(drag) = host.nav.tab_drag else {
        return false;
    };
    let pointer = ctx.input(|i| i.pointer.clone());
    if crate::escape::cancel_gesture_if_requested(ctx, drag.started) {
        host.nav.tab_drag = None;
        return false;
    }
    if !pointer.any_down() && !pointer.any_released() {
        host.nav.tab_drag = None;
        return false;
    }
    if !pointer.any_released() {
        return false;
    }
    let pos = pointer.interact_pos().or_else(|| pointer.hover_pos());
    host.nav.tab_drag = None;
    let Some(pos) = pos else {
        return false;
    };
    if active_task_panel_kind(host) == Some(drag.kind) {
        return false;
    }
    let Some((gi, _)) = header_rects
        .iter()
        .enumerate()
        .find(|(_, r)| r.contains(pos))
    else {
        return false;
    };
    if gi >= prefs.groups.columns.len() {
        return false;
    }
    let insert = chip_rects
        .get(gi)
        .map(|chips| chips.iter().filter(|r| r.center().x < pos.x).count())
        .unwrap_or(0);
    let before = prefs.groups.clone();
    prefs.groups.move_tab(drag.kind, gi, insert);
    if let Some(col) = prefs.groups.columns.get_mut(gi) {
        col.collapsed = false;
    }
    prefs.groups != before
}

pub(crate) struct SidebarPanelOut {
    pub(crate) doc_changed: bool,
    pub(crate) requests: Vec<nav::HudRequest>,
    pub(crate) task_action: Option<HumanizeTaskAction>,
    pub(crate) task_audition_toggled: bool,
    pub(crate) precision_action: Option<PrecisionTaskAction>,
    pub(crate) precision_changed: bool,
}

fn catalog_input_for(
    doc: &Document,
    host: &EditHudHost,
) -> crate::panel_catalog::CatalogAvailabilityInput {
    let selection_available = !doc.edit.sel_rect.effective_rects().is_empty()
        || !doc.edit.arr_sel_rect.is_empty()
        || !doc.edit.chan_ar_sel.is_empty()
        || !doc.edit.selected.is_empty();
    crate::panel_catalog::CatalogAvailabilityInput {
        has_doc: true,
        selection_available,
        active_task: active_task_panel_kind(host),
        commands_blocked: false,
    }
}

/// 侧栏共享面板/任务页面渲染入口：与 HUD 共用同一份字段、区域、任务 UI 与写入规则。
pub(crate) fn show_sidebar_panel(
    ui: &mut egui::Ui,
    kind: PanelKind,
    doc: &mut Document,
    active_tool: Tool,
    host: &mut EditHudHost,
    surface: yinhe_editor_core::audio_settings::ui_session::PanelContainer,
) -> SidebarPanelOut {
    let tokens = Tokens::active(ui.ctx());
    let inner_w = ui.available_width().max(1.0);
    host.nav.catalog_input = catalog_input_for(doc, host);
    let context = resolve_context(ui.ctx(), doc, active_tool);
    let field_target = crate::selection::note_fields::FieldTargetKey::from_doc(doc);
    let mut out = if kind.is_task() {
        show_task_page_body(ui, &tokens, inner_w, kind, &context, host, surface)
    } else {
        show_page_body(
            ui,
            &tokens,
            inner_w,
            kind,
            &context,
            Some(field_target),
            Some(&*doc),
            host,
            surface,
        )
    };
    let active = active_task_panel_kind(host);
    if kind.is_task() && active == Some(kind) && host.task_host == surface {
        ui.add_space(tokens.px(2.0));
        match kind {
            PanelKind::Humanize => {
                if let Some(task) = host.humanize_task.as_ref()
                    && let Some(action) = humanize::show_task_footer(ui, &tokens, task)
                {
                    out.task_action = Some(action);
                }
            }
            PanelKind::RiffTask
            | PanelKind::WarpTask
            | PanelKind::QuantizeTask
            | PanelKind::SplitTask => {
                if let Some(task) = host.precision_task.as_ref()
                    && let Some(action) = precision::show_task_footer(ui, &tokens, task)
                {
                    out.precision_action = Some(action);
                }
            }
            _ => {}
        }
    }
    let mut doc_changed = false;
    if let Some(edit) = out.field_edit.take() {
        let label = t!("undo.batch_edit");
        if crate::selection::note_fields::commit_request_to_doc(doc, &edit, label.as_ref()) {
            doc_changed = true;
        }
    }
    if let Some(edit) = out.region_edit.take() {
        if matches!(edit, RegionEditRequest::Permanent(_)) {
            let before = doc.capture_snapshot();
            if let Some(action) =
                apply_region_request_to_doc(doc, &edit, &out.region_ids, field_target)
            {
                let label = t!("undo.region_edit");
                doc.push_undo(action, label.as_ref(), before);
                doc.finish_history_change();
                doc_changed = true;
            }
        } else {
            let _ = apply_region_request_to_doc(doc, &edit, &out.region_ids, field_target);
        }
    }
    SidebarPanelOut {
        doc_changed,
        requests: out.request.into_iter().collect(),
        task_action: out.task_action,
        task_audition_toggled: out.task_audition_toggled,
        precision_action: out.precision_action,
        precision_changed: out.precision_changed,
    }
}

/// 分离 PR 窗口发起侧栏定位时，把实际承载侧栏的主窗口拉到前台。
fn raise_sidebar_window_from(ctx: &egui::Context, viewport: egui::ViewportId) {
    if viewport != egui::ViewportId::ROOT {
        crate::dialog::raise_viewport(ctx, egui::ViewportId::ROOT);
    }
}

fn raise_sidebar_window(ctx: &egui::Context) {
    raise_sidebar_window_from(ctx, ctx.viewport_id());
}

fn scroll_hud_field(ui: &egui::Ui, field: crate::panel_catalog::FieldId) -> bool {
    let Some(rect) = crate::panel_catalog::field_rect(ui.ctx(), field) else {
        return false;
    };
    ui.scroll_to_rect(rect, Some(egui::Align::Center));
    true
}

/// 纯渲染入口（测试/无文档）：不读写文档与全局设置。
#[allow(dead_code)]
pub(crate) fn show_panel(
    ctx: &egui::Context,
    view_rect: egui::Rect,
    context: &HudContext,
    field_target: Option<crate::selection::note_fields::FieldTargetKey>,
    prefs: &mut EditHudPreferences,
    host: &mut EditHudHost,
) -> HudRenderResult {
    show_panel_with_doc(ctx, view_rect, context, field_target, prefs, host, None)
}

/// 带文档只读快照的渲染入口（App 主窗/分离窗用；用于统计页复用数据口径）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn show_panel_with_doc(
    ctx: &egui::Context,
    view_rect: egui::Rect,
    context: &HudContext,
    field_target: Option<crate::selection::note_fields::FieldTargetKey>,
    prefs: &mut EditHudPreferences,
    host: &mut EditHudHost,
    doc: Option<&Document>,
) -> HudRenderResult {
    let tokens = Tokens::active(ctx);
    let margin = tokens.px(HUD_MARGIN);
    let width = desired_width(context, &tokens, view_rect);
    let inner_w = (width - tokens.px(PAD) * 2.0).max(1.0);
    let max_h = (view_rect.height() - margin * 2.0).max(tokens.px(HEADER_H));
    let legacy_task = active_task_kind_for_context(context);
    let pending_field_focus = host.nav.field_focus;
    let showing_task_kind = hud_showing_task_kind(context, prefs, host);
    let is_task = legacy_task.is_some() || showing_task_kind.is_some();
    let footer_h = if showing_task_kind.is_some() {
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

    // 单组不再维护第二套组收起状态：整体收起由 prefs.collapsed 表达。
    if prefs.groups.columns.len() == 1 && prefs.groups.columns[0].collapsed {
        prefs.groups.columns[0].collapsed = false;
    }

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
    let mut drag_started = false;
    let mut drag_stopped = false;
    let mut prefs_changed = false;
    let mut body_out = HudBodyOut::default();
    let mut requests: Vec<nav::HudRequest> = Vec::new();
    let mut suppress_edits = false;
    let mut header_rects: Vec<egui::Rect> = Vec::new();
    let mut chip_rects: Vec<Vec<egui::Rect>> = Vec::new();

    let pivot = corner_pivot(prefs.corner);
    let fill = island_fill(
        if context.is_resting() && host.nav.overlay == nav::HudOverlay::None {
            RESTING_ALPHA
        } else {
            ACTIVE_ALPHA
        },
    );
    let radius = tokens.px(crate::theme::ISLAND_RADIUS).round().max(0.0) as u8;

    let body_est = if host.nav.overlay != nav::HudOverlay::None {
        tokens.px(TITLE_ROW_H + 260.0)
    } else if showing_task_kind.is_some()
        || host.nav.temp_page.is_some()
        || prefs.groups.columns.len() == 1
    {
        host.body_height.max(tokens.px(30.0))
    } else if prefs.groups.columns.is_empty() {
        tokens.px(28.0)
    } else {
        prefs
            .groups
            .columns
            .iter()
            .enumerate()
            .map(|(gi, col)| {
                tokens.px(HEADER_H)
                    + if col.collapsed {
                        0.0
                    } else {
                        host.nav
                            .group_heights
                            .get(gi)
                            .copied()
                            .unwrap_or(tokens.px(40.0))
                            .max(tokens.px(30.0))
                    }
            })
            .sum()
    };
    let expanded_h =
        (tokens.px(PAD) * 2.0 + tokens.px(HEADER_H) + tokens.px(2.0) + body_est + footer_h)
            .clamp(tokens.px(HEADER_H + PAD * 2.0), max_h);
    let collapsed_w = tokens.px(PAD * 2.0 + BTN_SIZE);
    let collapsed_h = tokens.px(PAD * 2.0 + HEADER_H);
    let collapse_open = crate::ui_kit::animation::animate_f32(
        ctx,
        hud_id.with("collapse_open"),
        if prefs.collapsed { 0.0 } else { 1.0 },
        crate::ui_kit::animation::duration::PANEL,
        host.visible_last_frame,
    );
    let anim_w = egui::lerp(collapsed_w..=width, collapse_open);
    let anim_h = egui::lerp(collapsed_h..=expanded_h, collapse_open);
    let focused_before = ctx.memory(|m| m.focused());

    let frame = egui::Frame::new()
        .fill(fill)
        .corner_radius(egui::CornerRadius::same(radius))
        .inner_margin(egui::Margin::ZERO)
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
                ui.set_min_size(egui::vec2(anim_w, anim_h));
                ui.set_max_size(egui::vec2(anim_w, anim_h));
                let (panel_rect, _) =
                    ui.allocate_exact_size(egui::vec2(anim_w, anim_h), egui::Sense::hover());
                if collapse_open > 0.001 {
                    let dx = if corner_on_right(prefs.corner) {
                        anim_w - width
                    } else {
                        0.0
                    };
                    let dy = if corner_on_bottom(prefs.corner) {
                        anim_h - expanded_h
                    } else {
                        0.0
                    };
                    let content_rect = egui::Rect::from_min_size(
                        panel_rect.min + egui::vec2(dx, dy),
                        egui::vec2(width, expanded_h),
                    );
                    let inner_rect = content_rect.shrink(tokens.px(PAD));
                    let clip = panel_rect.intersect(ui.clip_rect());
                    let mut content_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(inner_rect)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                    );
                    content_ui.set_clip_rect(clip);
                    content_ui.multiply_opacity(collapse_open.clamp(0.0, 1.0));
                    {
                        let ui = &mut content_ui;
                        ui.set_width(inner_w);
                        ui.spacing_mut().item_spacing = egui::vec2(tokens.px(4.0), tokens.px(2.0));

                        let active_task = active_task_panel_kind(host);
                        let showing_task_on_hud = showing_task_kind.is_some();
                        let show_marker = active_task.is_some() && !showing_task_on_hud;
                        let btn_size = tokens.px(BTN_SIZE);
                        let gap = tokens.px(2.0);
                        let row_h = tokens.px(HEADER_H);
                        let single = prefs.groups.columns.len() == 1;

                        // ── 顶部导航行：首页 + 标签/拖动区 + 变换 + 添加 + 任务标记 + 整体收起 ──
                        let include_transform = inner_w >= btn_size * 4.0 + gap * 3.0;
                        let include_marker = show_marker && inner_w >= btn_size * 5.0 + gap * 4.0;
                        let buttons = 3.0
                            + f32::from(include_transform)
                            + f32::from(include_marker);
                        let mid_w =
                            (inner_w - buttons * btn_size - buttons * gap).max(0.0);
                        let mut clicked_home = false;
                        let mut clicked_transform = false;
                        let mut clicked_add = false;
                        let mut clicked_marker = false;
                        ui.allocate_ui_with_layout(
                            egui::vec2(inner_w, row_h),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.spacing_mut().item_spacing.x = gap;
                                let home_label = t!("edit_hud.nav.home").to_string();
                                let home = crate::ui_kit::controls::icon_button_sized(
                                    ui,
                                    &tokens,
                                    ICON_HOME,
                                    &home_label,
                                    host.nav.overlay == nav::HudOverlay::Home,
                                    true,
                                    BTN_SIZE,
                                );
                                crate::widgets::hint::hover(ui.ctx(), &home, &home_label);
                                clicked_home = home.clicked();
                                if mid_w > 0.0 {
                                    let (mid_rect, _) = ui.allocate_exact_size(
                                        egui::vec2(mid_w, row_h),
                                        egui::Sense::hover(),
                                    );
                                    if single {
                                        let (changed, chips, nav_clicked) =
                                            paint_hud_tab_strip(
                                                ui,
                                                &tokens,
                                                mid_rect,
                                                0,
                                                prefs,
                                                host,
                                                &mut requests,
                                            );
                                        prefs_changed |= changed;
                                        header_rects = vec![mid_rect];
                                        chip_rects = vec![chips];
                                        if nav_clicked {
                                            drag_started = false;
                                        }
                                    } else {
                                        let title = t!("edit_hud.title.edit").to_string();
                                        let resp = ui.interact(
                                            mid_rect,
                                            ui.scope_id().with("hud_multi_toolbar_drag"),
                                            if prefs.fixed {
                                                egui::Sense::click()
                                            } else {
                                                egui::Sense::click_and_drag()
                                            },
                                        );
                                        let g = typography::layout_truncated(
                                            ui.painter(),
                                            &tokens,
                                            TypeStyle::Label,
                                            tokens.palette.text_2,
                                            &title,
                                            mid_rect.width(),
                                        );
                                        ui.painter().galley(
                                            egui::pos2(
                                                mid_rect.min.x,
                                                mid_rect.center().y - g.size().y * 0.5,
                                            ),
                                            g,
                                            tokens.palette.text_2,
                                        );
                                        if let Some(action) =
                                            crate::widgets::context_menu::show_for_response(
                                                &resp,
                                                || hud_title_menu(prefs),
                                            )
                                        {
                                            prefs_changed |= apply_hud_title_action(
                                                action,
                                                prefs,
                                                host,
                                                &mut requests,
                                            );
                                        }
                                        drag_started |= resp.drag_started() && !prefs.fixed;
                                        drag_stopped |= resp.drag_stopped() && !prefs.fixed;
                                    }
                                }
                                if include_transform {
                                    let transform_label =
                                        t!("panel.category.transform").to_string();
                                    let transform = crate::ui_kit::controls::icon_button_sized(
                                        ui,
                                        &tokens,
                                        ICON_TIMELINE,
                                        &transform_label,
                                        host.nav.overlay == nav::HudOverlay::Transform,
                                        true,
                                        BTN_SIZE,
                                    );
                                    crate::widgets::hint::hover(
                                        ui.ctx(),
                                        &transform,
                                        &transform_label,
                                    );
                                    clicked_transform = transform.clicked();
                                }
                                let add_label = t!("edit_hud.nav.add").to_string();
                                let add = crate::ui_kit::controls::icon_button_sized(
                                    ui,
                                    &tokens,
                                    ICON_ADD,
                                    &add_label,
                                    host.nav.overlay == nav::HudOverlay::Add,
                                    true,
                                    BTN_SIZE,
                                );
                                crate::widgets::hint::hover(ui.ctx(), &add, &add_label);
                                clicked_add = add.clicked();
                                if include_marker
                                    && let Some(kind) = active_task
                                {
                                    let marker_key = kind.label_key();
                                    let marker_label = format!(
                                        "{} · {}",
                                        t!("edit_hud.task.return"),
                                        t!(marker_key)
                                    );
                                    let icon = crate::panel_catalog::panel_icon(kind);
                                    let marker = crate::ui_kit::controls::icon_button_sized(
                                        ui,
                                        &tokens,
                                        icon,
                                        &marker_label,
                                        false,
                                        true,
                                        BTN_SIZE,
                                    );
                                    crate::widgets::hint::hover(ui.ctx(), &marker, &marker_label);
                                    clicked_marker = marker.clicked();
                                }
                                if collapse_toggle_button(ui, &tokens, prefs.collapsed).clicked() {
                                    clicked_collapse = true;
                                }
                            },
                        );
                        if clicked_home {
                            if host.nav.overlay == nav::HudOverlay::Home {
                                host.nav.exit_overlay();
                            } else {
                                host.nav.overlay = nav::HudOverlay::Home;
                                host.nav.temp_page = None;
                                host.nav.temp_task_active = false;
                                host.nav.focus_search = true;
                                host.nav.selected_result = 0;
                            }
                            ui.ctx().request_repaint();
                        }
                        if clicked_transform {
                            if host.nav.overlay == nav::HudOverlay::Transform {
                                host.nav.exit_overlay();
                            } else {
                                host.nav.overlay = nav::HudOverlay::Transform;
                                host.nav.temp_page = None;
                                host.nav.temp_task_active = false;
                                host.nav.selected_result = 0;
                            }
                            ui.ctx().request_repaint();
                        }
                        if clicked_add {
                            if host.nav.overlay == nav::HudOverlay::Add {
                                host.nav.exit_overlay();
                            } else {
                                host.nav.overlay = nav::HudOverlay::Add;
                                host.nav.temp_page = None;
                                host.nav.temp_task_active = false;
                                host.nav.add_query.clear();
                                host.nav.focus_search = true;
                                host.nav.selected_result = 0;
                            }
                            ui.ctx().request_repaint();
                        }
                        if clicked_marker {
                            if let Some(kind) = active_task {
                                if host.task_host
                                    == yinhe_editor_core::audio_settings::ui_session::PanelContainer::Hud
                                {
                                    if let Some((ci, ti)) = prefs.groups.find_tab(kind) {
                                        prefs.groups.columns[ci].active = ti;
                                        prefs.groups.columns[ci].collapsed = false;
                                        prefs_changed = true;
                                    }
                                    host.nav.temp_task_active = true;
                                } else {
                                    requests.push(nav::HudRequest::FocusTaskHost);
                                }
                            } else {
                                requests.push(nav::HudRequest::FocusTaskHost);
                            }
                            ui.ctx().request_repaint();
                        }
                        if clicked_collapse && !prefs.collapsed {
                            suppress_edits = true;
                            if let Some(fid) = focused_before
                                && ctx.read_response(fid).is_some_and(|r| {
                                    host.last_rect.is_positive()
                                        && host.last_rect.contains(r.rect.center())
                                })
                            {
                                ctx.memory_mut(|m| m.surrender_focus(fid));
                                ctx.data_mut(|d| {
                                    d.remove::<String>(fid.with("buf"));
                                });
                            }
                            if let Some(task) = host.humanize_task.as_mut() {
                                task.original_compare = false;
                            }
                            if let Some(task) = host.precision_task.as_mut() {
                                task.base_mut().original_compare = false;
                            }
                        }
                        ui.add_space(tokens.px(2.0));

                        // ── 正文：覆盖页 / 任务 / 临时页 / 多组 ──
                        let body_max_h = scroll_max_h;
                        if host.nav.overlay != nav::HudOverlay::None && !showing_task_on_hud {
                            let overlay_key = host
                                .nav
                                .overlay
                                .title_key()
                                .unwrap_or("edit_hud.nav.home");
                            let title = t!(overlay_key).to_string();
                            let (ds, dst, ch) = paint_hud_title_row(
                                ui,
                                &tokens,
                                inner_w,
                                &title,
                                None,
                                prefs,
                                host,
                                &mut requests,
                                ("overlay", host.nav.overlay),
                                None,
                            );
                            drag_started |= ds;
                            drag_stopped |= dst;
                            prefs_changed |= ch;
                            let out = nav::show_catalog_page(
                                ui,
                                &tokens,
                                inner_w,
                                prefs,
                                host,
                                width,
                            );
                            prefs_changed |= out.changed;
                            if let Some(req) = out.request {
                                requests.push(req);
                            }
                        } else if showing_task_on_hud {
                            let kind = showing_task_kind.unwrap_or(PanelKind::Humanize);
                            let (title, count) = if let Some(k) = legacy_task {
                                if k == PanelKind::Humanize {
                                    (t!("dialog.humanize.title").to_string(), context_count_for_launch(context))
                                } else {
                                    context_title_count(context, host)
                                }
                            } else {
                                page_title_count(kind, context, doc, host)
                            };
                            let scroll_out = egui::ScrollArea::vertical()
                                .id_salt(("hud_task_body_scroll", kind))
                                .max_height(body_max_h)
                                .min_scrolled_height(host.body_height.min(body_max_h))
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    ui.set_width(inner_w);
                                    let (ds, dst, ch) = paint_hud_title_row(
                                        ui,
                                        &tokens,
                                        inner_w,
                                        &title,
                                        count.as_deref(),
                                        prefs,
                                        host,
                                        &mut requests,
                                        ("task_title", kind),
                                        None,
                                    );
                                    drag_started |= ds;
                                    drag_stopped |= dst;
                                    prefs_changed |= ch;
                                    let out = if legacy_task.is_some() {
                                        show_context_body(
                                            ui,
                                            &tokens,
                                            inner_w,
                                            context,
                                            field_target,
                                            host,
                                        )
                                    } else {
                                        show_task_page_body(
                                            ui,
                                            &tokens,
                                            inner_w,
                                            kind,
                                            context,
                                            host,
                                            yinhe_editor_core::audio_settings::ui_session::PanelContainer::Hud,
                                        )
                                    };
                                    body_out.merge(out);
                                    if let Some(focus) = pending_field_focus
                                        && focus.panel == kind
                                    {
                                        let _ = scroll_hud_field(ui, focus.field);
                                        host.nav.field_focus = None;
                                    }
                                });
                            if (scroll_out.content_size.y - host.body_height).abs() > 0.5 {
                                host.body_height = scroll_out.content_size.y;
                                ctx.request_repaint();
                            }
                        } else if let Some(kind) = host.nav.temp_page {
                            let (title, count) = page_title_count(kind, context, doc, host);
                            let scroll_out = egui::ScrollArea::vertical()
                                .id_salt(("hud_temp_page_scroll", kind))
                                .max_height(body_max_h)
                                .min_scrolled_height(host.body_height.min(body_max_h))
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    ui.set_width(inner_w);
                                    let (ds, dst, ch) = paint_hud_title_row(
                                        ui,
                                        &tokens,
                                        inner_w,
                                        &title,
                                        count.as_deref(),
                                        prefs,
                                        host,
                                        &mut requests,
                                        ("temp_title", kind),
                                        kind.allows_hud().then_some(kind),
                                    );
                                    drag_started |= ds;
                                    drag_stopped |= dst;
                                    prefs_changed |= ch;
                                    ui.push_id(("hud_temp_page", kind), |ui| {
                                        let out = show_page_body(
                                            ui,
                                            &tokens,
                                            inner_w,
                                            kind,
                                            context,
                                            field_target,
                                            doc,
                                            host,
                                            yinhe_editor_core::audio_settings::ui_session::PanelContainer::Hud,
                                        );
                                        body_out.merge(out);
                                        if let Some(focus) = pending_field_focus
                                            && focus.panel == kind
                                        {
                                            let _ = scroll_hud_field(ui, focus.field);
                                            host.nav.field_focus = None;
                                        }
                                    });
                                });
                            if (scroll_out.content_size.y - host.body_height).abs() > 0.5 {
                                host.body_height = scroll_out.content_size.y;
                                ctx.request_repaint();
                            }
                        } else if prefs.groups.columns.is_empty() {
                            let text = t!("panel.empty.hud");
                            let _ = typography::text_wrapped(
                                ui,
                                &tokens,
                                TypeStyle::Body,
                                tokens.palette.text_3,
                                text.as_ref(),
                                inner_w,
                            );
                        } else {
                            // 多组/单组正文。外层滚动约束总高度；每组内层滚动保留独立位置。
                            let multi = prefs.groups.columns.len() > 1;
                            if header_rects.len() < prefs.groups.columns.len() {
                                header_rects.resize(prefs.groups.columns.len(), egui::Rect::NOTHING);
                            }
                            if chip_rects.len() < prefs.groups.columns.len() {
                                chip_rects.resize(prefs.groups.columns.len(), Vec::new());
                            }
                            if host.nav.group_heights.len() != prefs.groups.columns.len() {
                                host.nav
                                    .group_heights
                                    .resize(prefs.groups.columns.len(), 0.0);
                            }
                            let outer = egui::ScrollArea::vertical()
                                .id_salt("hud_groups_outer")
                                .max_height(body_max_h)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    ui.set_width(inner_w);
                                    ui.spacing_mut().item_spacing.y = tokens.px(2.0);
                                    let mut single_height = 0.0f32;
                                    for gi in 0..prefs.groups.columns.len() {
                                        let col_kind = prefs.groups.columns[gi].active_kind();
                                        let progress = if multi {
                                            crate::ui_kit::animation::animate_f32(
                                                ui.ctx(),
                                                egui::Id::unique((
                                                    "hud_group_open",
                                                    gi,
                                                    prefs.groups.columns[gi]
                                                        .tabs
                                                        .first()
                                                        .copied(),
                                                )),
                                                if prefs.groups.columns[gi].collapsed {
                                                    0.0
                                                } else {
                                                    1.0
                                                },
                                                crate::ui_kit::animation::duration::PANEL,
                                                true,
                                            )
                                            .clamp(0.0, 1.0)
                                        } else {
                                            1.0
                                        };
                                        if multi {
                                            let (row_rect, _) = ui.allocate_exact_size(
                                                egui::vec2(inner_w, row_h),
                                                egui::Sense::hover(),
                                            );
                                            header_rects[gi] = row_rect;
                                            let collapse_w = btn_size + gap;
                                            let tabs_rect = egui::Rect::from_min_max(
                                                row_rect.min,
                                                egui::pos2(
                                                    (row_rect.max.x - collapse_w).max(row_rect.min.x),
                                                    row_rect.max.y,
                                                ),
                                            );
                                            let bg_resp = ui.interact(
                                                tabs_rect,
                                                ui.scope_id().with(("hud_group_header", gi)),
                                                egui::Sense::click_and_drag(),
                                            );
                                            if bg_resp.drag_started() {
                                                host.nav.group_drag = Some(nav::HudGroupDrag {
                                                    from_group: gi,
                                                    started: true,
                                                });
                                            }
                                            if let Some(action) =
                                                crate::widgets::context_menu::show_for_response(
                                                    &bg_resp,
                                                    || {
                                                        build_hud_group_menu(
                                                            gi,
                                                            prefs.groups.columns[gi].collapsed,
                                                            prefs,
                                                        )
                                                    },
                                                )
                                            {
                                                prefs_changed |= apply_hud_group_action(
                                                    action,
                                                    prefs,
                                                    host,
                                                    &mut requests,
                                                );
                                            }
                                            let (changed, chips, _) = paint_hud_tab_strip(
                                                ui,
                                                &tokens,
                                                tabs_rect,
                                                gi,
                                                prefs,
                                                host,
                                                &mut requests,
                                            );
                                            prefs_changed |= changed;
                                            chip_rects[gi] = chips;
                                            let collapsed =
                                                prefs.groups.columns[gi].collapsed;
                                            let arrow_label = if collapsed {
                                                t!("panel.menu.expand_group").to_string()
                                            } else {
                                                t!("panel.menu.collapse_group").to_string()
                                            };
                                            let arrow_rect = egui::Rect::from_center_size(
                                                egui::pos2(
                                                    row_rect.max.x - btn_size * 0.5,
                                                    row_rect.center().y,
                                                ),
                                                egui::vec2(btn_size, btn_size),
                                            );
                                            let arrow = ui.interact(
                                                arrow_rect,
                                                ui.scope_id().with(("hud_group_collapse", gi)),
                                                egui::Sense::click(),
                                            );
                                            crate::ui_kit::a11y::name_button(&arrow, &arrow_label);
                                            let icon = if collapsed {
                                                ICON_EXPAND_MORE
                                            } else {
                                                ICON_EXPAND_LESS
                                            };
                                            if arrow.hovered() {
                                                ui.painter().rect_filled(
                                                    arrow_rect,
                                                    tokens.px(4.0),
                                                    crate::theme::hover_color(
                                                        crate::theme::island_bg(),
                                                    ),
                                                );
                                            }
                                            ui.painter().text(
                                                arrow_rect.center(),
                                                egui::Align2::CENTER_CENTER,
                                                icon.codepoint,
                                                egui::FontId::new(
                                                    tokens.px(16.0),
                                                    icon.font_family(),
                                                ),
                                                if arrow.hovered() {
                                                    tokens.palette.text
                                                } else {
                                                    tokens.palette.text_2
                                                },
                                            );
                                            crate::widgets::hint::hover(
                                                ui.ctx(),
                                                &arrow,
                                                &arrow_label,
                                            );
                                            if arrow.clicked() {
                                                prefs.groups.columns[gi].collapsed = !collapsed;
                                                prefs_changed = true;
                                            }
                                            if let Some(action) =
                                                crate::widgets::context_menu::show_for_response(
                                                    &arrow,
                                                    || {
                                                        build_hud_group_menu(
                                                            gi,
                                                            prefs.groups.columns[gi].collapsed,
                                                            prefs,
                                                        )
                                                    },
                                                )
                                            {
                                                prefs_changed |= apply_hud_group_action(
                                                    action,
                                                    prefs,
                                                    host,
                                                    &mut requests,
                                                );
                                            }
                                        }
                                        if multi && progress <= 0.001 {
                                            continue;
                                        }
                                        let Some(kind) = col_kind else { continue };
                                        let (title, count) =
                                            page_title_count(kind, context, doc, host);
                                        let inner_max_h = if multi {
                                            let stored = host
                                                .nav
                                                .group_heights
                                                .get(gi)
                                                .copied()
                                                .unwrap_or(tokens.px(40.0))
                                                .max(tokens.px(48.0));
                                            (stored * progress)
                                                .clamp(tokens.px(1.0), body_max_h.min(tokens.px(240.0)))
                                        } else {
                                            body_max_h
                                        };
                                        let group_top = ui.cursor().min.y;
                                        let mut field_scrolled = false;
                                        let scroll_out = egui::ScrollArea::vertical()
                                            .id_salt(("hud_group_scroll", gi))
                                            .max_height(inner_max_h)
                                            .min_scrolled_height(
                                                if multi {
                                                    0.0
                                                } else {
                                                    host.body_height.min(body_max_h)
                                                },
                                            )
                                            .auto_shrink([false, true])
                                            .show(ui, |ui| {
                                                ui.set_width(inner_w);
                                                ui.multiply_opacity(progress.clamp(0.0, 1.0));
                                                let (ds, dst, ch) = paint_hud_title_row(
                                                    ui,
                                                    &tokens,
                                                    inner_w,
                                                    &title,
                                                    count.as_deref(),
                                                    prefs,
                                                    host,
                                                    &mut requests,
                                                    ("group_title", gi),
                                                    None,
                                                );
                                                drag_started |= ds;
                                                drag_stopped |= dst;
                                                prefs_changed |= ch;
                                                ui.push_id(("hud_group_page", gi), |ui| {
                                                    let out = show_page_body(
                                                        ui,
                                                        &tokens,
                                                        inner_w,
                                                        kind,
                                                        context,
                                                        field_target,
                                                        doc,
                                                        host,
                                                        yinhe_editor_core::audio_settings::ui_session::PanelContainer::Hud,
                                                    );
                                                    body_out.merge(out);
                                                    if let Some(focus) = pending_field_focus
                                                        && focus.panel == kind
                                                    {
                                                        field_scrolled =
                                                            scroll_hud_field(ui, focus.field);
                                                    }
                                                });
                                            });
                                        if let Some(focus) = pending_field_focus
                                            && focus.panel == kind
                                        {
                                            if multi && field_scrolled {
                                                // 内层 ScrollArea 已将字段滚入组内；再让整个组在外层可见。
                                                let group_bottom =
                                                    ui.cursor().min.y.max(group_top + 1.0);
                                                let group_rect = egui::Rect::from_min_max(
                                                    egui::pos2(ui.max_rect().left(), group_top),
                                                    egui::pos2(ui.max_rect().right(), group_bottom),
                                                );
                                                ui.scroll_to_rect(
                                                    group_rect,
                                                    Some(egui::Align::Center),
                                                );
                                            }
                                            host.nav.field_focus = None;
                                        }
                                        if !multi {
                                            single_height = scroll_out.content_size.y;
                                            if (scroll_out.content_size.y - host.body_height).abs()
                                                > 0.5
                                            {
                                                host.body_height = scroll_out.content_size.y;
                                                ctx.request_repaint();
                                            }
                                        } else if progress >= 0.99
                                            && !prefs.groups.columns[gi].collapsed
                                        {
                                            let stored =
                                                host.nav.group_heights.get(gi).copied().unwrap_or(0.0);
                                            if (scroll_out.content_size.y - stored).abs() > 0.5 {
                                                host.nav.group_heights[gi] =
                                                    scroll_out.content_size.y;
                                                ctx.request_repaint();
                                            }
                                        }
                                    }
                                    let _ = single_height;
                                });
                            let _ = outer;
                        }

                        if showing_task_on_hud {
                            let kind = showing_task_kind.unwrap_or(PanelKind::Humanize);
                            ui.add_space(tokens.px(2.0));
                            match kind {
                                PanelKind::Humanize => {
                                    if let Some(task) = host.humanize_task.as_ref()
                                        && let Some(action) =
                                            humanize::show_task_footer(ui, &tokens, task)
                                    {
                                        body_out.task_action = Some(action);
                                    }
                                }
                                PanelKind::RiffTask
                                | PanelKind::WarpTask
                                | PanelKind::QuantizeTask
                                | PanelKind::SplitTask => {
                                    if let Some(task) = host.precision_task.as_ref()
                                        && let Some(action) =
                                            precision::show_task_footer(ui, &tokens, task)
                                    {
                                        body_out.precision_action = Some(action);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                if collapse_open <= 0.5 {
                    let size = tokens.px(BTN_SIZE);
                    let center = egui::pos2(
                        if corner_on_right(prefs.corner) {
                            panel_rect.max.x - tokens.px(PAD) - size * 0.5
                        } else {
                            panel_rect.min.x + tokens.px(PAD) + size * 0.5
                        },
                        panel_rect.min.y + tokens.px(PAD) + tokens.px(HEADER_H) * 0.5,
                    );
                    let button_rect = egui::Rect::from_center_size(center, egui::vec2(size, size));
                    let mut button_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(button_rect)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                    );
                    if collapse_toggle_button(&mut button_ui, &tokens, prefs.collapsed).clicked() {
                        clicked_collapse = true;
                    }
                }
                panel_rect
            })
            .inner
    });
    let panel_rect = area_out.inner;

    // 拖放落点处理（标签跨组排序 / 首页结果拖到 HUD 页签）。
    if host.nav.tab_drag.is_some() {
        prefs_changed |= resolve_hud_tab_drag(ctx, prefs, host, &header_rects, &chip_rects);
    }
    if let Some(drag) = host.nav.group_drag {
        let pointer = ctx.input(|i| i.pointer.clone());
        if crate::escape::cancel_gesture_if_requested(ctx, drag.started)
            || (!pointer.any_down() && !pointer.any_released())
        {
            host.nav.group_drag = None;
        } else if pointer.any_released() {
            host.nav.group_drag = None;
            if let Some(pos) = pointer.interact_pos().or_else(|| pointer.hover_pos())
                && let Some(to) = header_rects.iter().position(|r| r.contains(pos))
                && drag.from_group != to
                && to < prefs.groups.columns.len()
                && drag.from_group < prefs.groups.columns.len()
            {
                prefs_changed |= prefs.groups.move_column(drag.from_group, to);
            }
        }
    }
    if host.nav.catalog_drag.is_some() {
        host.nav.tab_bar_rects = header_rects.clone();
        prefs_changed |= nav::resolve_catalog_drop(ctx, prefs, &mut host.nav);
    }

    if suppress_edits {
        body_out.field_edit = None;
        body_out.region_edit = None;
        body_out.task_action = None;
        body_out.precision_action = None;
        body_out.precision_changed = false;
        body_out.task_audition_toggled = false;
    }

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
    if prefs.collapsed {
        if let Some(task) = host.humanize_task.as_mut() {
            task.original_compare = false;
        }
        if let Some(task) = host.precision_task.as_mut() {
            task.base_mut().original_compare = false;
        }
    }
    if body_out.request.is_none()
        && let Some(req) = requests.into_iter().next()
    {
        body_out.request = Some(req);
    }
    let requests = body_out.request.into_iter().collect();

    host.owner = Some(viewport);
    host.last_rect = panel_rect;
    host.drag = new_drag;
    host.visible_last_frame = true;

    HudRenderResult {
        rect: panel_rect,
        prefs_changed,
        hidden_now: prefs.hidden && !is_task,
        edit: body_out.field_edit,
        region_edit: body_out.region_edit,
        region_ids: body_out.region_ids,
        task_action: body_out.task_action,
        task_audition_toggled: body_out.task_audition_toggled,
        precision_action: body_out.precision_action,
        precision_changed: body_out.precision_changed,
        requests,
    }
}

/// 当前帧真实拖动反馈（HUD 临时上下文）：拖动/松手当帧有效，下一帧自动消失。
fn live_drag_context(ctx: &egui::Context) -> Option<HudContext> {
    let drag = crate::piano_view::drag::drag_feedback(ctx);
    if let Some(feedback) = drag.riff {
        Some(HudContext::RiffDrag { feedback })
    } else {
        drag.warp.map(|feedback| HudContext::WarpDrag { feedback })
    }
}

impl crate::app::App {
    /// 显式启动专项任务时唤出 HUD 控件：取消主动隐藏与收起并直接展开，不播入场动画。
    pub(crate) fn reveal_edit_hud_for_task(&mut self) {
        let save = {
            let hud = &mut self.settings.audio_mut().layout.edit_hud;
            let changed = hud.hidden || hud.collapsed;
            hud.reveal_for_task();
            changed
        };
        if save {
            self.settings.audio_mut().save();
        }
        self.layout.edit_hud.visible_last_frame = false;
        self.layout.edit_hud.drag = None;
    }

    /// 当前目录可用性输入（与菜单/快捷键共用原目标规则）。
    fn catalog_availability_input(
        &self,
        doc: &Document,
    ) -> crate::panel_catalog::CatalogAvailabilityInput {
        let selection_available = !doc.edit.sel_rect.effective_rects().is_empty()
            || !doc.edit.arr_sel_rect.is_empty()
            || !doc.edit.chan_ar_sel.is_empty()
            || !doc.edit.selected.is_empty();
        crate::panel_catalog::CatalogAvailabilityInput {
            has_doc: true,
            selection_available,
            active_task: active_task_panel_kind(&self.layout.edit_hud),
            commands_blocked: false,
        }
    }

    fn surrender_text_focus(&self, ctx: &egui::Context) {
        if let Some(fid) = ctx.memory(|m| m.focused()) {
            ctx.memory_mut(|m| m.surrender_focus(fid));
        }
    }

    fn push_catalog_recent(&mut self, id: crate::panel_catalog::CatalogId) {
        let stable = id.stable_id();
        let changed = crate::panel_catalog::push_recent(
            &mut self.settings.audio_mut().layout.edit_hud.recent_items,
            &stable,
        );
        if changed {
            self.settings.audio_mut().save();
        }
    }

    fn open_panel_in_sidebar(&mut self, kind: PanelKind) -> bool {
        if let Some((ci, ti)) = self.layout.left_panel_layout.find_tab(kind) {
            self.layout.left_panel_layout.columns[ci].active = ti;
            self.layout.left_panel_layout.columns[ci].collapsed = false;
            self.layout.left_panel_open = true;
            self.layout.sidebar_temp = None;
            self.layout_needs_save = true;
            return true;
        }
        if let Some((ci, ti)) = self.layout.right_panel_layout.find_tab(kind) {
            self.layout.right_panel_layout.columns[ci].active = ti;
            self.layout.right_panel_layout.columns[ci].collapsed = false;
            self.layout.right_tab = Some(crate::panel_state::RightTab::Info);
            self.layout.sidebar_temp = None;
            self.layout_needs_save = true;
            return true;
        }
        // 未放置：在合适侧栏以临时页打开，不写用户布局；提供固定入口。
        let side = match kind {
            PanelKind::Layers
            | PanelKind::Soundfont
            | PanelKind::EventBrowser
            | PanelKind::History => crate::right_panel::dock::DockSide::Left,
            _ => crate::right_panel::dock::DockSide::Right,
        };
        self.layout.sidebar_temp = Some((side, kind));
        match side {
            crate::right_panel::dock::DockSide::Left => self.layout.left_panel_open = true,
            crate::right_panel::dock::DockSide::Right => {
                self.layout.right_tab = Some(crate::panel_state::RightTab::Info)
            }
        }
        false
    }

    fn start_task_from_catalog(&mut self, ctx: &egui::Context, kind: PanelKind) -> bool {
        if self.layout.edit_hud.task_host
            == yinhe_editor_core::audio_settings::ui_session::PanelContainer::Hud
        {
            // 保持当前宿主（由 on-host 入口提前设置）；直接目录/HUD 入口默认 Hud。
        }
        if self.layout.edit_hud.humanize_task.is_some()
            || self.layout.edit_hud.precision_task.is_some()
        {
            return false;
        }
        let Some(idx) = self.docs.workspace().active_doc else {
            return false;
        };
        let doc = &self.docs.workspace().documents[idx];
        let input = self.catalog_availability_input(doc);
        let entry =
            crate::panel_catalog::entry_for_id(crate::panel_catalog::CatalogId::Panel(kind));
        if let Some(entry) = entry
            && !crate::panel_catalog::availability(&entry, input).enabled
        {
            self.layout.edit_hud.nav.temp_task_active = false;
            return false;
        }
        let selection = doc.edit.selected.clone();
        let sel_rect = doc.edit.sel_rect.clone();
        match kind {
            PanelKind::Humanize => {
                if !yinhe_editor_core::batch_ops::any_selected(&doc.data.model, &doc.edit.selected)
                {
                    self.layout.edit_hud.nav.temp_task_active = false;
                    return false;
                }
                self.start_humanize_task_with_selection_current_host(ctx, selection, sel_rect);
            }
            PanelKind::RiffTask => self.start_precision_task_with_selection_current_host(
                ctx,
                PrecisionKind::Riff,
                selection,
                sel_rect,
            ),
            PanelKind::WarpTask => self.start_precision_task_with_selection_current_host(
                ctx,
                PrecisionKind::Warp,
                selection,
                sel_rect,
            ),
            PanelKind::QuantizeTask => self.start_precision_task_with_selection_current_host(
                ctx,
                PrecisionKind::Quantize,
                selection,
                sel_rect,
            ),
            PanelKind::SplitTask => self.start_precision_task_with_selection_current_host(
                ctx,
                PrecisionKind::Split,
                selection,
                sel_rect,
            ),
            _ => return false,
        }
        let started = self.layout.edit_hud.humanize_task.is_some()
            || self.layout.edit_hud.precision_task.is_some();
        if started {
            self.layout.edit_hud.nav.temp_task_active = true;
            self.push_catalog_recent(crate::panel_catalog::CatalogId::Panel(kind));
        } else {
            self.layout.edit_hud.nav.temp_task_active = false;
        }
        started
    }

    fn start_task_from_catalog_on(
        &mut self,
        ctx: &egui::Context,
        kind: PanelKind,
        host: yinhe_editor_core::audio_settings::ui_session::PanelContainer,
    ) -> bool {
        self.layout.edit_hud.task_host = host;
        let started = self.start_task_from_catalog(ctx, kind);
        if started {
            self.layout.edit_hud.task_host = host;
            if host != yinhe_editor_core::audio_settings::ui_session::PanelContainer::Hud {
                self.layout.edit_hud.nav.temp_task_active = false;
            }
        }
        started
    }

    fn focus_sidebar_field(
        &mut self,
        side: crate::right_panel::dock::DockSide,
        field: crate::panel_catalog::FieldId,
    ) {
        use crate::right_panel::dock::DockSide;
        let panel = field.panel();
        let in_layout = match side {
            DockSide::Left => self.layout.left_panel_layout.find_tab(panel),
            DockSide::Right => self.layout.right_panel_layout.find_tab(panel),
        };
        if let Some((ci, ti)) = in_layout {
            match side {
                DockSide::Left => {
                    self.layout.left_panel_layout.columns[ci].active = ti;
                    self.layout.left_panel_layout.columns[ci].collapsed = false;
                    self.layout.left_panel_open = true;
                }
                DockSide::Right => {
                    self.layout.right_panel_layout.columns[ci].active = ti;
                    self.layout.right_panel_layout.columns[ci].collapsed = false;
                    self.layout.right_tab = Some(crate::panel_state::RightTab::Info);
                }
            }
            self.layout.sidebar_temp = None;
            self.layout_needs_save = true;
        } else {
            self.layout.sidebar_temp = Some((side, panel));
            match side {
                DockSide::Left => self.layout.left_panel_open = true,
                DockSide::Right => self.layout.right_tab = Some(crate::panel_state::RightTab::Info),
            }
        }
        self.layout.sidebar_field_focus = Some((side, field));
    }

    fn focus_catalog_field(&mut self, ctx: &egui::Context, field: crate::panel_catalog::FieldId) {
        use yinhe_editor_core::audio_settings::ui_session::PanelContainer;
        let panel = field.panel();
        let id = crate::panel_catalog::CatalogId::Field(field);
        let active_task = active_task_panel_kind(&self.layout.edit_hud);
        let task_host = self.layout.edit_hud.task_host;
        self.layout.edit_hud.nav.field_focus = None;
        self.layout.sidebar_field_focus = None;
        self.layout.edit_hud.nav.exit_overlay();
        self.layout.edit_hud.nav.temp_task_active = false;

        // 活动任务字段优先定位实际承载任务的面板，而不是另一个同源展示。
        if active_task == Some(panel) {
            match task_host {
                PanelContainer::Hud => {
                    if self.settings.audio().layout.edit_hud.groups.contains(panel) {
                        let mut prefs = self.settings.audio().layout.edit_hud.clone();
                        let mut nav = std::mem::take(&mut self.layout.edit_hud.nav);
                        let changed = nav::focus_field_in_hud(&mut prefs, &mut nav, field);
                        self.layout.edit_hud.nav = nav;
                        self.settings.audio_mut().layout.edit_hud = prefs;
                        if changed {
                            self.settings.audio_mut().save();
                        }
                    } else {
                        let hud = &mut self.settings.audio_mut().layout.edit_hud;
                        let changed = hud.collapsed || hud.hidden;
                        hud.collapsed = false;
                        hud.hidden = false;
                        if changed {
                            self.settings.audio_mut().save();
                        }
                        self.layout.edit_hud.nav.temp_task_active = true;
                        self.layout.edit_hud.nav.field_focus =
                            Some(crate::panel_catalog::FieldFocus { panel, field });
                    }
                    self.push_catalog_recent(id);
                    ctx.request_repaint();
                    return;
                }
                PanelContainer::Left | PanelContainer::Right => {
                    let side = if task_host == PanelContainer::Left {
                        crate::right_panel::dock::DockSide::Left
                    } else {
                        crate::right_panel::dock::DockSide::Right
                    };
                    self.focus_sidebar_field(side, field);
                    raise_sidebar_window(ctx);
                    self.push_catalog_recent(id);
                    ctx.request_repaint();
                    return;
                }
            }
        }

        // 已在 HUD 固定：展开对应组和标签，保留其它组。
        if self.settings.audio().layout.edit_hud.groups.contains(panel) {
            let mut prefs = self.settings.audio().layout.edit_hud.clone();
            let mut nav = std::mem::take(&mut self.layout.edit_hud.nav);
            let changed = nav::focus_field_in_hud(&mut prefs, &mut nav, field);
            self.layout.edit_hud.nav = nav;
            self.settings.audio_mut().layout.edit_hud = prefs;
            if changed {
                self.settings.audio_mut().save();
            }
            self.push_catalog_recent(id);
            ctx.request_repaint();
            return;
        }
        // 已在左右侧栏固定：展开对应分组并滚到字段。
        if self.layout.left_panel_layout.find_tab(panel).is_some() {
            self.focus_sidebar_field(crate::right_panel::dock::DockSide::Left, field);
            raise_sidebar_window(ctx);
            self.push_catalog_recent(id);
            ctx.request_repaint();
            return;
        }
        if self.layout.right_panel_layout.find_tab(panel).is_some() {
            self.focus_sidebar_field(crate::right_panel::dock::DockSide::Right, field);
            raise_sidebar_window(ctx);
            self.push_catalog_recent(id);
            ctx.request_repaint();
            return;
        }
        if panel.allows_hud() {
            // 未固定：HUD 临时查看并滚到字段，不写用户布局。
            self.layout.edit_hud.nav.temp_page = Some(panel);
            self.layout.edit_hud.nav.field_focus =
                Some(crate::panel_catalog::FieldFocus { panel, field });
            self.layout.edit_hud.visible_last_frame = true;
        } else {
            // 侧栏专属面板：在合适侧栏临时打开并滚到字段，不写用户布局。
            let side = match panel {
                PanelKind::Layers
                | PanelKind::Soundfont
                | PanelKind::EventBrowser
                | PanelKind::History => crate::right_panel::dock::DockSide::Left,
                _ => crate::right_panel::dock::DockSide::Right,
            };
            self.focus_sidebar_field(side, field);
            raise_sidebar_window(ctx);
        }
        self.push_catalog_recent(id);
        ctx.request_repaint();
    }

    fn handle_catalog_activate(
        &mut self,
        ctx: &egui::Context,
        id: crate::panel_catalog::CatalogId,
    ) {
        let Some(entry) = crate::panel_catalog::entry_for_id(id) else {
            return;
        };
        let Some(idx) = self.docs.workspace().active_doc else {
            return;
        };
        let input = {
            let doc = &self.docs.workspace().documents[idx];
            self.catalog_availability_input(doc)
        };
        if !crate::panel_catalog::availability(&entry, input).enabled {
            return;
        }
        match id {
            crate::panel_catalog::CatalogId::Panel(kind) => {
                if kind.is_task() {
                    self.start_task_from_catalog(ctx, kind);
                } else if !kind.allows_hud() {
                    let _ = self.open_panel_in_sidebar(kind);
                    raise_sidebar_window(ctx);
                    self.push_catalog_recent(id);
                    self.layout.edit_hud.nav.exit_overlay();
                    self.layout.edit_hud.nav.temp_task_active = false;
                } else {
                    // 共享页面的本地导航通常已在 UI 内完成；这里兜底临时查看。
                    self.layout.edit_hud.nav.exit_overlay();
                    self.layout.edit_hud.nav.temp_page = Some(kind);
                    self.layout.edit_hud.nav.temp_task_active = false;
                    self.push_catalog_recent(id);
                }
            }
            crate::panel_catalog::CatalogId::Field(field) => {
                self.focus_catalog_field(ctx, field);
            }
            crate::panel_catalog::CatalogId::Tool(tool) => {
                self.active_tool = tool;
                self.layout.edit_hud.nav.exit_overlay();
                self.layout.edit_hud.nav.temp_task_active = false;
                self.push_catalog_recent(id);
                ctx.request_repaint();
            }
            crate::panel_catalog::CatalogId::Action(action) => {
                self.surrender_text_focus(ctx);
                if action == crate::edit_action::EditAction::OverlapRemover {
                    self.open_overlap_remover_dialog(ctx);
                } else {
                    self.handle_edit_action(action, ctx);
                }
                self.layout.edit_hud.nav.exit_overlay();
                self.layout.edit_hud.nav.temp_task_active = false;
                self.push_catalog_recent(id);
                ctx.request_repaint();
            }
            crate::panel_catalog::CatalogId::BatchDialog => {
                self.dialogs.batch_open = true;
                self.layout.edit_hud.nav.exit_overlay();
                self.layout.edit_hud.nav.temp_task_active = false;
                self.push_catalog_recent(id);
            }
        }
    }

    fn handle_catalog_execute(&mut self, ctx: &egui::Context, id: crate::panel_catalog::CatalogId) {
        let Some(entry) = crate::panel_catalog::entry_for_id(id) else {
            return;
        };
        let Some(idx) = self.docs.workspace().active_doc else {
            return;
        };
        let input = {
            let doc = &self.docs.workspace().documents[idx];
            self.catalog_availability_input(doc)
        };
        if !crate::panel_catalog::availability(&entry, input).enabled {
            return;
        }
        if let crate::panel_catalog::CatalogId::Action(action) = id {
            self.surrender_text_focus(ctx);
            if action == crate::edit_action::EditAction::OverlapRemover {
                self.open_overlap_remover_dialog(ctx);
            } else {
                self.handle_edit_action(action, ctx);
            }
            self.layout.edit_hud.nav.exit_overlay();
            self.layout.edit_hud.nav.temp_task_active = false;
            ctx.request_repaint();
        }
    }

    pub(crate) fn focus_active_task_host(&mut self, ctx: &egui::Context) {
        let Some(kind) = active_task_panel_kind(&self.layout.edit_hud) else {
            return;
        };
        let host = self.layout.edit_hud.task_host;
        if host != yinhe_editor_core::audio_settings::ui_session::PanelContainer::Hud {
            let side = match host {
                yinhe_editor_core::audio_settings::ui_session::PanelContainer::Left => {
                    crate::right_panel::dock::DockSide::Left
                }
                _ => crate::right_panel::dock::DockSide::Right,
            };
            let (layout, other) = match side {
                crate::right_panel::dock::DockSide::Left => (
                    &mut self.layout.left_panel_layout,
                    &mut self.layout.right_panel_layout,
                ),
                crate::right_panel::dock::DockSide::Right => (
                    &mut self.layout.right_panel_layout,
                    &mut self.layout.left_panel_layout,
                ),
            };
            if let Some((ci, ti)) = layout.find_tab(kind) {
                layout.columns[ci].active = ti;
                layout.columns[ci].collapsed = false;
                let _ = other;
                match side {
                    crate::right_panel::dock::DockSide::Left => self.layout.left_panel_open = true,
                    crate::right_panel::dock::DockSide::Right => {
                        self.layout.right_tab = Some(crate::panel_state::RightTab::Info)
                    }
                }
                self.layout.sidebar_temp = None;
                self.layout_needs_save = true;
            } else {
                self.layout.sidebar_temp = Some((side, kind));
                match side {
                    crate::right_panel::dock::DockSide::Left => self.layout.left_panel_open = true,
                    crate::right_panel::dock::DockSide::Right => {
                        self.layout.right_tab = Some(crate::panel_state::RightTab::Info)
                    }
                }
            }
            self.layout.edit_hud.nav.temp_task_active = false;
            raise_sidebar_window(ctx);
            ctx.request_repaint();
            return;
        }
        // 优先激活 HUD 上已有的任务承载标签；否则展开临时任务界面。
        let groups = &mut self.settings.audio_mut().layout.edit_hud.groups;
        if let Some((ci, ti)) = groups.find_tab(kind) {
            groups.columns[ci].active = ti;
            groups.columns[ci].collapsed = false;
            self.settings.audio_mut().save();
            self.layout.edit_hud.nav.temp_task_active = false;
        } else {
            self.layout.edit_hud.nav.temp_task_active = true;
        }
        ctx.request_repaint();
    }

    pub(crate) fn handle_hud_requests(
        &mut self,
        ctx: &egui::Context,
        requests: Vec<nav::HudRequest>,
    ) {
        for request in requests {
            match request {
                nav::HudRequest::StartTask { kind } => {
                    self.layout.edit_hud.task_host =
                        yinhe_editor_core::audio_settings::ui_session::PanelContainer::Hud;
                    let _ = self.start_task_from_catalog(ctx, kind);
                }
                nav::HudRequest::StartTaskOn { kind, host } => {
                    let _ = self.start_task_from_catalog_on(ctx, kind, host);
                }
                nav::HudRequest::ActivateCatalog { id, from_recent: _ } => {
                    self.handle_catalog_activate(ctx, id);
                }
                nav::HudRequest::ExecuteCatalog(id) => {
                    self.handle_catalog_execute(ctx, id);
                }
                nav::HudRequest::OpenSidebar(kind) => {
                    let opened = self.open_panel_in_sidebar(kind);
                    let _ = opened;
                    raise_sidebar_window(ctx);
                    self.push_catalog_recent(crate::panel_catalog::CatalogId::Panel(kind));
                    self.layout.edit_hud.nav.exit_overlay();
                    self.layout.edit_hud.nav.temp_task_active = false;
                }
                nav::HudRequest::OpenCustomize(source) => {
                    if ctx.viewport_id() != egui::ViewportId::ROOT {
                        crate::dialog::raise_viewport(ctx, egui::ViewportId::ROOT);
                    }
                    crate::panel_customize::open(self.settings.audio_mut(), source);
                }
                nav::HudRequest::FocusTaskHost => {
                    self.focus_active_task_host(ctx);
                }
            }
        }
    }

    /// 在 PR 有效绘图区绘制编辑 HUD；主窗与分离 PR 窗共用。
    pub(crate) fn show_edit_hud(&mut self, ui: &mut egui::Ui, idx: usize, view_rect: egui::Rect) {
        let ctx = ui.ctx().clone();
        if !view_rect.is_positive() {
            self.layout.edit_hud.visible_last_frame = false;
            crate::view_interaction::clear_hud_rect(&ctx);
            return;
        }
        let viewport = ctx.viewport_id();
        let (cancel_humanize, humanize_count, cancel_precision, mut precision_info) = {
            let Some(doc) = self.docs.workspace().documents.get(idx) else {
                self.layout.edit_hud.visible_last_frame = false;
                crate::view_interaction::clear_hud_rect(&ctx);
                return;
            };
            let mut cancel_humanize = false;
            let mut humanize_count = None;
            if let Some(task) = self.layout.edit_hud.humanize_task.as_ref() {
                if task.owner == viewport && task.doc_id == doc.doc_id && task.matches_revision(doc)
                {
                    humanize_count = Some(task.target_count());
                } else {
                    cancel_humanize = true;
                }
            }
            let mut cancel_precision = false;
            let mut precision_info = None;
            if let Some(task) = self.layout.edit_hud.precision_task.as_ref() {
                let base = task.base();
                if base.owner == viewport && base.doc_id == doc.doc_id && task.matches_revision(doc)
                {
                    precision_info = Some((task.kind(), task.target_count()));
                } else {
                    cancel_precision = true;
                }
            }
            (
                cancel_humanize,
                humanize_count,
                cancel_precision,
                precision_info,
            )
        };
        if cancel_humanize {
            self.cancel_humanize_task(&ctx);
        }
        if cancel_precision {
            self.cancel_precision_task(&ctx);
        }
        if humanize_count.is_some() && precision_info.is_some() {
            self.cancel_precision_task(&ctx);
            precision_info = None;
        }
        let task_active = humanize_count.is_some() || precision_info.is_some();
        if !task_active {
            self.layout.edit_hud.nav.temp_task_active = false;
            self.layout.edit_hud.task_host =
                yinhe_editor_core::audio_settings::ui_session::PanelContainer::Hud;
        }
        let Some(doc) = self.docs.workspace().documents.get(idx) else {
            self.layout.edit_hud.visible_last_frame = false;
            crate::view_interaction::clear_hud_rect(&ctx);
            return;
        };
        let context =
            live_drag_context(&ctx).unwrap_or_else(|| resolve_context(&ctx, doc, self.active_tool));
        let field_target = Some(crate::selection::note_fields::FieldTargetKey::from_doc(doc));
        let mut prefs = self.settings.audio().layout.edit_hud.clone();
        self.layout.edit_hud.nav.catalog_input = self.catalog_availability_input(doc);
        if !should_render_host(&context, &prefs, &self.layout.edit_hud) {
            self.layout.edit_hud.drag = None;
            self.layout.edit_hud.visible_last_frame = false;
            crate::view_interaction::clear_hud_rect(&ctx);
            return;
        }
        let result = {
            let host = &mut self.layout.edit_hud;
            show_panel_with_doc(
                &ctx,
                view_rect,
                &context,
                field_target,
                &mut prefs,
                host,
                Some(doc),
            )
        };
        if result.prefs_changed {
            self.settings.audio_mut().layout.edit_hud = prefs;
            self.settings.audio_mut().save();
        }
        if result.hidden_now {
            crate::view_interaction::clear_hud_rect(&ctx);
        } else if result.rect.is_positive() {
            crate::view_interaction::register_hud_rect(&ctx, result.rect);
        }
        if !result.requests.is_empty() {
            self.handle_hud_requests(&ctx, result.requests);
        }
        if humanize_count.is_some() {
            self.handle_humanize_task_result(
                &ctx,
                result.task_action,
                result.task_audition_toggled,
            );
            return;
        }
        if precision_info.is_some() {
            self.handle_precision_task_result(
                &ctx,
                result.precision_action,
                result.precision_changed,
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
        assert_eq!(desired_width(&ctx, &tokens, wide), 300.0);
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

    /// 标题栏唯一的收起/展开按钮中心（默认右上角；收起为同角小按钮）。
    fn header_button_pos(state: &HarnessState, index: usize) -> Pos2 {
        assert_eq!(index, 0, "标题只保留一个收起按钮");
        let r = state.rect;
        let pad = PAD;
        let btn = BTN_SIZE;
        let right = r.max.x - pad;
        let center_x = right - btn * 0.5;
        egui::pos2(center_x, r.min.y + pad + HEADER_H * 0.5)
    }

    fn title_center(state: &HarnessState) -> Pos2 {
        let r = state.rect;
        egui::pos2(
            r.min.x + PAD + 40.0,
            r.min.y + PAD + HEADER_H + 2.0 + TITLE_ROW_H * 0.5,
        )
    }

    #[test]
    fn panel_renders_collapses_and_restores_without_eye() {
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
        let expanded = state.rect;
        // 默认吸附右上角，位于有效绘图区内。
        assert!(expanded.max.x <= 600.0 && expanded.min.y >= 0.0);
        assert!((expanded.max.x - 592.0).abs() < 1.5);

        // 点击唯一收起按钮 -> 动画收为角落小按钮。
        let collapse = header_button_pos(&state, 0);
        click_at(&ctx, &mut state, collapse);
        for _ in 0..8 {
            run_frame(&ctx, &mut state, vec![]);
        }
        assert!(state.prefs.collapsed, "点击收起按钮应写入偏好");
        assert!(
            state.rect.width() < expanded.width() && state.rect.height() < expanded.height(),
            "收起后只剩小按钮: {:?}",
            state.rect
        );
        assert!(
            (state.rect.width() - 38.0).abs() < 1.5 && (state.rect.height() - 42.0).abs() < 1.5,
            "收起尺寸应为单按钮岛: {:?}",
            state.rect
        );

        // 原位点击展开并等待动画回稳。
        let pos = header_button_pos(&state, 0);
        click_at(&ctx, &mut state, pos);
        for _ in 0..8 {
            run_frame(&ctx, &mut state, vec![]);
        }
        assert!(!state.prefs.collapsed);
        assert!(
            state.rect.height() > 60.0,
            "展开后恢复完整面板高度: {:?}",
            state.rect
        );

        // 菜单主动隐藏偏好仍独立：hidden=true 不渲染；恢复直接展开。
        state.prefs.hidden = true;
        run_frame(&ctx, &mut state, vec![]);
        assert!(!should_render(&context(), &state.prefs));
        state.prefs.hidden = false;
        state.prefs.collapsed = false;
        for _ in 0..3 {
            run_frame(&ctx, &mut state, vec![]);
        }
        assert!(state.rect.is_positive(), "菜单恢复后浮岛重新出现");
    }

    #[test]
    fn collapse_animation_reverses_from_progress_and_hit_follows_visible_rect() {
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
        let expanded = state.rect;
        let button = header_button_pos(&state, 0);
        let old_area = egui::pos2(expanded.max.x - 30.0, expanded.max.y - 20.0);

        // 起手收起：不等待动画结束，逐帧采样中间高度。
        run_frame(&ctx, &mut state, vec![Event::PointerMoved(button)]);
        run_frame(&ctx, &mut state, vec![click_event(button, true)]);
        run_frame(&ctx, &mut state, vec![click_event(button, false)]);
        assert!(state.prefs.collapsed);
        let mut heights = Vec::new();
        let mut mid_rect = expanded;
        for _ in 0..8 {
            run_frame(&ctx, &mut state, vec![]);
            heights.push(state.rect.height());
            if state.rect.height() < expanded.height() - 1.0 && state.rect.height() > 43.0 {
                mid_rect = state.rect;
            }
        }
        assert!(
            mid_rect.height() < expanded.height() - 1.0 && mid_rect.height() > 43.0,
            "应捕获动画中间帧: {heights:?}"
        );
        // 命中只跟随当前可见矩形：空出的原面板右/下区域不再拦截。
        run_frame(&ctx, &mut state, vec![Event::PointerMoved(old_area)]);
        assert!(!crate::view_interaction::hud_blocks_pointer(&ctx));
        let collapsed_center = state.rect.center();
        run_frame(
            &ctx,
            &mut state,
            vec![Event::PointerMoved(collapsed_center)],
        );
        assert!(crate::view_interaction::hud_blocks_pointer(&ctx));

        // 收到中途后快速反向展开：从当前进度连续增大，不瞬移回退。
        run_frame(&ctx, &mut state, vec![Event::PointerMoved(button)]);
        run_frame(&ctx, &mut state, vec![click_event(button, true)]);
        run_frame(&ctx, &mut state, vec![click_event(button, false)]);
        let mid_h = state.rect.height();
        let mut next_heights = Vec::new();
        for _ in 0..8 {
            run_frame(&ctx, &mut state, vec![]);
            next_heights.push(state.rect.height());
        }
        assert!(!state.prefs.collapsed);
        assert!(
            next_heights.iter().all(|h| *h >= mid_h - 0.5),
            "反向展开不得瞬移回更小尺寸: mid={mid_h} next={next_heights:?}"
        );
        assert!(
            *next_heights.last().unwrap() > mid_h + 1.0,
            "反向展开应推进到完整尺寸: {next_heights:?}"
        );
        assert!(
            next_heights.windows(2).skip(1).all(|w| w[1] >= w[0] - 0.5),
            "反向展开高度应单调增加: {next_heights:?}"
        );
        let collapsed_back_button = egui::pos2(
            expanded.max.x - PAD - BTN_SIZE * 0.5,
            expanded.min.y + PAD + HEADER_H * 0.5,
        );
        assert!(
            (collapsed_back_button.x - button.x).abs() < 0.1
                && (collapsed_back_button.y - button.y).abs() < 0.1,
            "四角锚定的收起按钮位置固定"
        );
    }

    #[test]
    fn resting_preference_does_not_swallow_collapsed_button() {
        let resting = context();
        let mut prefs = EditHudPreferences {
            show_resting: false,
            ..Default::default()
        };
        assert!(!should_render(&resting, &prefs));
        prefs.collapsed = true;
        assert!(
            should_render(&resting, &prefs),
            "静息偏好关闭时，主动收起的小按钮仍要显示"
        );
        prefs.hidden = true;
        assert!(!should_render(&resting, &prefs), "菜单主动隐藏仍完全隐藏");
    }

    #[test]
    fn title_context_menu_toggles_pin_without_eye_or_header_pin() {
        use eframe::egui::Role;
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable as _;
        struct PinState {
            prefs: EditHudPreferences,
            host: EditHudHost,
            view: egui::Rect,
        }
        let mut h = Harness::builder()
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
                crate::theme::apply_to_ctx(ctx);
            })
            .allow_missing_glyphs()
            .with_size(egui::vec2(600.0, 400.0))
            .build_ui_state(
                |ui, st: &mut PinState| {
                    let ctx = HudContext::Resting { project_notes: 7 };
                    let r = show_panel(ui.ctx(), st.view, &ctx, None, &mut st.prefs, &mut st.host);
                    if r.rect.is_positive() {
                        crate::view_interaction::register_hud_rect(ui.ctx(), r.rect);
                    }
                },
                PinState {
                    prefs: EditHudPreferences::default(),
                    host: EditHudHost::default(),
                    view: rect(),
                },
            );
        h.run();
        h.run();
        let r = h.state().host.last_rect;
        assert!(r.is_positive());
        // 标题只留收起按钮：固定与隐藏不再是标题按钮。
        assert!(
            h.query_all_by_role_and_label(Role::Button, t!("edit_hud.action.pin").as_ref())
                .next()
                .is_none(),
            "标题不再有固定按钮"
        );
        assert!(
            h.query_all_by_role_and_label(Role::Button, t!("edit_hud.action.hide").as_ref())
                .next()
                .is_none(),
            "已移除眼睛隐藏按钮"
        );
        let title_pos = egui::pos2(
            r.min.x + PAD + 40.0,
            r.min.y + PAD + HEADER_H + 2.0 + TITLE_ROW_H * 0.5,
        );
        crate::test_support::right_click_at(&mut h, title_pos);
        h.run();
        let pin_label = t!("edit_hud.action.pin").to_string();
        let item = h.get_by_role_and_label(Role::Button, &pin_label);
        item.click();
        h.run();
        h.run();
        assert!(h.state().prefs.fixed, "标题菜单固定位置应写入偏好");
        // 固定后标题仍显示同一菜单可解除。
        let r = h.state().host.last_rect;
        let title_pos = egui::pos2(
            r.min.x + PAD + 40.0,
            r.min.y + PAD + HEADER_H + 2.0 + TITLE_ROW_H * 0.5,
        );
        crate::test_support::right_click_at(&mut h, title_pos);
        h.run();
        h.get_by_role_and_label(Role::Button, &pin_label).click();
        h.run();
        h.run();
        assert!(!h.state().prefs.fixed, "再次菜单点击解除固定");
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

    #[test]
    fn collapsing_hud_cancels_half_typed_field_without_implicit_commit() {
        use eframe::egui::Key;
        use eframe::egui::Role;
        use egui_kittest::kittest::Queryable as _;
        let label = crate::selection::note_fields::field_label(
            yinhe_editor_core::document::note_edit::NoteField::Velocity,
        )
        .to_string();
        let mut h = field_harness(doc_with_two_notes());
        h.run();
        let input = h.get_by_role_and_label(Role::TextInput, &label);
        input.click();
        h.step();
        h.event(egui::Event::Text("+5".into()));
        h.step();
        // 未 Enter，直接点击收起按钮：不得隐式提交半输入文本。
        let collapse = t!("edit_hud.action.collapse").to_string();
        h.get_by_role_and_label(Role::Button, &collapse).click();
        for _ in 0..10 {
            h.step();
        }
        assert!(h.state().prefs.collapsed);
        assert_eq!(velocities(&h.state().doc), vec![40, 80]);
        assert_eq!(h.state().changes, 0);
        assert_eq!(h.state().doc.undo_past_len(), 0);
        // 展开后正常输入仍从原值提交，半输入缓冲不能残留成字段值。
        let expand = t!("edit_hud.action.expand").to_string();
        h.get_by_role_and_label(Role::Button, &expand).click();
        for _ in 0..10 {
            h.step();
        }
        assert!(!h.state().prefs.collapsed);
        let input = h.get_by_role_and_label(Role::TextInput, &label);
        input.click();
        h.step();
        h.event(egui::Event::Text("+10".into()));
        h.key_press(Key::Enter);
        h.step();
        h.step();
        assert_eq!(velocities(&h.state().doc), vec![50, 90]);
        assert_eq!(h.state().changes, 1);
    }

    #[test]
    fn detached_viewport_sidebar_jump_raises_main_window_only_outside_root() {
        let ctx = egui::Context::default();
        let child = crate::app::floating::pianoroll_id();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| {
                raise_sidebar_window_from(ctx, child);
            },
        );
        let cmds = out
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|v| v.commands.clone())
            .unwrap_or_default();
        assert!(
            cmds.contains(&egui::ViewportCommand::Visible(true))
                && cmds.contains(&egui::ViewportCommand::Focus),
            "分离视口侧栏跳转应拉起主窗: {cmds:?}"
        );
        out.textures_delta.clear();

        // 主窗自身发起跳转不应重复抢焦点。
        let ctx2 = egui::Context::default();
        let mut out2 = ctx2.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| {
                raise_sidebar_window_from(ctx, egui::ViewportId::ROOT);
            },
        );
        let cmds2 = out2
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|v| v.commands.clone())
            .unwrap_or_default();
        out2.textures_delta.clear();
        assert!(
            !cmds2.iter().any(|c| matches!(
                c,
                egui::ViewportCommand::Visible(_) | egui::ViewportCommand::Focus
            )),
            "主窗内跳转不应发送抢焦点命令: {cmds2:?}"
        );
    }

    #[test]
    fn detached_pianoroll_viewport_renders_hud_and_locates_field_independently() {
        let child = crate::app::floating::pianoroll_id();
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
        crate::theme::apply_to_ctx(&ctx);
        let doc = doc_with_two_notes();
        let summary = SelectedNoteSummary {
            count: 2,
            ..Default::default()
        };
        let context = HudContext::Notes { summary };
        let target = crate::selection::note_fields::FieldTargetKey::from_doc(&doc);
        let mut prefs = EditHudPreferences::default();
        let mut host = EditHudHost::default();
        host.nav.catalog_input = crate::panel_catalog::CatalogAvailabilityInput {
            has_doc: true,
            selection_available: true,
            ..Default::default()
        };
        let view = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(640.0, 420.0));
        let raw = egui::RawInput {
            viewport_id: child,
            viewports: std::iter::once((child, egui::ViewportInfo::default())).collect(),
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(640.0, 420.0),
            )),
            ..Default::default()
        };
        let mut rendered_rect = egui::Rect::NOTHING;
        let mut field_rect = None;
        let mut out = ctx.run_ui(raw, |ui| {
            assert_eq!(ui.ctx().viewport_id(), child, "回调应在分离 PR 视口");
            let r = show_panel_with_doc(
                ui.ctx(),
                view,
                &context,
                Some(target),
                &mut prefs,
                &mut host,
                Some(&doc),
            );
            rendered_rect = r.rect;
            field_rect = crate::panel_catalog::field_rect(
                ui.ctx(),
                crate::panel_catalog::FieldId::NoteVelocity,
            );
        });
        out.textures_delta.clear();
        assert!(rendered_rect.is_positive(), "分离 PR 视口应绘制 HUD");
        assert_eq!(host.owner, Some(child), "HUD 记录实际承载视口");
        assert!(field_rect.is_some(), "分离 PR 视口应登记字段矩形");
        assert_eq!(
            prefs.groups.columns[0].active_kind(),
            Some(PanelKind::Smart)
        );
    }

    /// 面板系统新页面离屏截图（首页/多组/自定义窗口；深浅主题/极窄窗/长翻译）。
    #[test]
    #[ignore = "需要 wgpu 设备，手动生成面板系统验收截图"]
    fn render_panel_system_screenshots() {
        use egui_kittest::Harness;
        use yinhe_theme::base::BaseColors;
        let out_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("workspace root")
            .join("target/panel-system/screenshots");
        let _ = std::fs::create_dir_all(&out_dir);
        let dense_dark = render_dense_canvas_image(true, 800, 400);
        let dense_light = render_dense_canvas_image(false, 800, 400);

        struct HudShot {
            prefs: EditHudPreferences,
            host: EditHudHost,
            context: HudContext,
            doc: Document,
            target: crate::selection::note_fields::FieldTargetKey,
            view: egui::Rect,
            dense: Option<egui::ColorImage>,
            tex: Option<egui::TextureHandle>,
        }
        let draw_bg = |ui: &mut egui::Ui, st: &mut HudShot| {
            ui.painter()
                .rect_filled(ui.max_rect(), 0.0, crate::theme::workspace_bg());
            let canvas = egui::Rect::from_min_max(egui::pos2(0.0, 20.0), st.view.max);
            ui.painter()
                .rect_filled(canvas, 0.0, crate::theme::canvas_bg());
            if let Some(image) = st.dense.as_ref() {
                if st.tex.is_none() {
                    st.tex = Some(ui.ctx().load_texture(
                        "panel_system_dense_canvas",
                        image.clone(),
                        egui::TextureOptions::NEAREST,
                    ));
                }
                if let Some(tex) = st.tex.as_ref() {
                    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                    ui.painter()
                        .image(tex.id(), canvas, uv, egui::Color32::WHITE);
                }
            }
        };
        let notes_ctx = || HudContext::Notes {
            summary: SelectedNoteSummary {
                count: 2,
                velocity_range: Some((40, 80)),
                gate_range: Some((100, 100)),
                key_range: Some((60, 60)),
                tick_range: Some((0, 200)),
                ..Default::default()
            },
        };
        let make_hud = |base: BaseColors,
                        locale: &'static str,
                        size: egui::Vec2,
                        prefs: EditHudPreferences,
                        host: EditHudHost,
                        context: HudContext,
                        dense: Option<egui::ColorImage>| {
            rust_i18n::set_locale(locale);
            crate::theme::set_theme(base);
            let view = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            let doc = doc_with_two_notes();
            let target = crate::selection::note_fields::FieldTargetKey::from_doc(&doc);
            Harness::builder()
                .wgpu()
                .with_context_setup(move |ctx| {
                    crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, locale);
                    crate::theme::apply_to_ctx(ctx);
                })
                .with_size(size)
                .build_ui_state(
                    move |ui, st: &mut HudShot| {
                        draw_bg(ui, st);
                        let _ = show_panel_with_doc(
                            ui.ctx(),
                            st.view,
                            &st.context,
                            Some(st.target),
                            &mut st.prefs,
                            &mut st.host,
                            Some(&st.doc),
                        );
                    },
                    HudShot {
                        prefs,
                        host: EditHudHost {
                            visible_last_frame: true,
                            ..host
                        },
                        context,
                        doc,
                        target,
                        view,
                        dense,
                        tex: None,
                    },
                )
        };
        let save_hud = |h: &mut Harness<'static, HudShot>, name: &str| {
            let image = h.render().expect("render panel-system screenshot");
            image
                .save(out_dir.join(format!("{name}.png")))
                .expect("save panel-system screenshot");
        };

        // 1) 首页搜索（深色/中文）。
        let mut host = EditHudHost::default();
        host.nav.overlay = nav::HudOverlay::Home;
        host.nav.home_query = "量化".into();
        host.nav.catalog_input = crate::panel_catalog::CatalogAvailabilityInput {
            has_doc: true,
            selection_available: true,
            active_task: None,
            commands_blocked: false,
        };
        let mut h = make_hud(
            BaseColors::DARK,
            "zh-CN",
            egui::vec2(800.0, 420.0),
            EditHudPreferences::default(),
            host,
            notes_ctx(),
            dense_dark.clone(),
        );
        h.run();
        h.run();
        save_hud(&mut h, "panel-home-query-dark-zh");

        // 2) 首页 + 极窄窗 + 长翻译（浅色/德语）。
        let mut host = EditHudHost::default();
        host.nav.overlay = nav::HudOverlay::Home;
        host.nav.catalog_input = crate::panel_catalog::CatalogAvailabilityInput {
            has_doc: true,
            selection_available: true,
            active_task: None,
            commands_blocked: false,
        };
        let mut h = make_hud(
            BaseColors::LIGHT,
            "de-DE",
            egui::vec2(320.0, 220.0),
            EditHudPreferences::default(),
            host,
            notes_ctx(),
            dense_light,
        );
        h.run();
        h.run();
        save_hud(&mut h, "panel-home-narrow-light-de");

        // 3) HUD 多组（深色/一组收起）。
        let prefs = EditHudPreferences {
            groups: yinhe_editor_core::right_panel_layout::RightPanelLayout {
                columns: vec![
                    yinhe_editor_core::right_panel_layout::PanelColumn {
                        tabs: vec![PanelKind::Summary],
                        active: 0,
                        height_weight: 2.0,
                        collapsed: false,
                    },
                    yinhe_editor_core::right_panel_layout::PanelColumn {
                        tabs: vec![PanelKind::Notes, PanelKind::Mirinae],
                        active: 0,
                        height_weight: 1.0,
                        collapsed: true,
                    },
                ],
            },
            ..Default::default()
        };
        let mut h = make_hud(
            BaseColors::DARK,
            "zh-CN",
            egui::vec2(800.0, 420.0),
            prefs,
            EditHudHost::default(),
            notes_ctx(),
            dense_dark,
        );
        h.run();
        h.run();
        save_hud(&mut h, "panel-multi-groups-dark-zh");

        // 4) 统一自定义窗口：深色中文 / 浅色极窄长翻译。
        struct ModalShot {
            settings: crate::audio_settings::AudioSettings,
        }
        let make_modal = |base: BaseColors, locale: &'static str, size: egui::Vec2, source| {
            rust_i18n::set_locale(locale);
            crate::theme::set_theme(base);
            let mut settings = crate::audio_settings::AudioSettings::default();
            crate::panel_customize::open(&mut settings, source);
            Harness::builder()
                .wgpu()
                .with_context_setup(move |ctx| {
                    crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, locale);
                    crate::theme::apply_to_ctx(ctx);
                })
                .with_size(size)
                .build_ui_state(
                    |ui, st: &mut ModalShot| {
                        ui.painter()
                            .rect_filled(ui.max_rect(), 0.0, crate::theme::canvas_bg());
                        let _ = crate::panel_customize::show(ui.ctx(), &mut st.settings, None);
                    },
                    ModalShot { settings },
                )
        };
        let save_modal = |h: &mut Harness<'static, ModalShot>, name: &str| {
            let image = h.render().expect("render customize screenshot");
            image
                .save(out_dir.join(format!("{name}.png")))
                .expect("save customize screenshot");
        };
        let mut h = make_modal(
            BaseColors::DARK,
            "zh-CN",
            egui::vec2(920.0, 720.0),
            yinhe_editor_core::audio_settings::ui_session::PanelContainer::Right,
        );
        h.run();
        h.run();
        save_modal(&mut h, "panel-customize-dark-zh");
        let mut h = make_modal(
            BaseColors::LIGHT,
            "de-DE",
            egui::vec2(340.0, 240.0),
            yinhe_editor_core::audio_settings::ui_session::PanelContainer::Hud,
        );
        h.run();
        h.run();
        save_modal(&mut h, "panel-customize-narrow-light-de");

        // 5) 侧栏多组（深色中文 / 浅色德语窄窗）。
        struct SideShot {
            doc: Document,
            settings: crate::audio_settings::AudioSettings,
            host: EditHudHost,
            layout: yinhe_editor_core::right_panel_layout::RightPanelLayout,
            other: yinhe_editor_core::right_panel_layout::RightPanelLayout,
            browser: crate::right_panel::event_browser::EventBrowserState,
            info: Option<crate::panel_state::InfoContent>,
        }
        let make_side = |base: BaseColors, locale: &'static str, size: egui::Vec2| {
            rust_i18n::set_locale(locale);
            crate::theme::set_theme(base);
            let layout = yinhe_editor_core::right_panel_layout::RightPanelLayout {
                columns: vec![
                    yinhe_editor_core::right_panel_layout::PanelColumn {
                        tabs: vec![PanelKind::Summary, PanelKind::Notes],
                        active: 1,
                        height_weight: 2.0,
                        collapsed: false,
                    },
                    yinhe_editor_core::right_panel_layout::PanelColumn {
                        tabs: vec![PanelKind::Mirinae],
                        active: 0,
                        height_weight: 1.0,
                        collapsed: true,
                    },
                ],
            };
            let mut settings = crate::audio_settings::AudioSettings::default();
            settings.layout.right_panel_layout = layout.clone();
            Harness::builder()
                .wgpu()
                .with_context_setup(move |ctx| {
                    crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, locale);
                    crate::theme::apply_to_ctx(ctx);
                })
                .with_size(size)
                .build_ui_state(
                    move |ui, st: &mut SideShot| {
                        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
                        ui.painter()
                            .rect_filled(rect, 0.0, crate::theme::canvas_bg());
                        let mut width = size.x;
                        let mut tab = Some(crate::panel_state::RightTab::Info);
                        let _ = crate::right_panel::show_system(
                            ui,
                            rect,
                            &mut width,
                            &mut tab,
                            &mut st.layout,
                            &mut st.other,
                            false,
                            yinhe_editor_core::profile::Profile::Daw,
                            Some(&mut st.doc),
                            Some(&mut st.settings),
                            None,
                            &mut st.browser,
                            &mut st.info,
                            None,
                            Some(&mut st.host),
                            crate::tool::Tool::Select,
                            yinhe_editor_core::audio_settings::ui_session::PanelContainer::Right,
                            None,
                            None,
                        );
                    },
                    SideShot {
                        doc: doc_with_two_notes(),
                        host: EditHudHost::default(),
                        browser: crate::right_panel::event_browser::EventBrowserState::default(),
                        settings,
                        layout,
                        other: yinhe_editor_core::right_panel_layout::RightPanelLayout::default(),
                        info: None,
                    },
                )
        };
        let save_side = |h: &mut Harness<'static, SideShot>, name: &str| {
            let image = h.render().expect("render sidebar screenshot");
            image
                .save(out_dir.join(format!("{name}.png")))
                .expect("save sidebar screenshot");
        };
        let mut h = make_side(BaseColors::DARK, "zh-CN", egui::vec2(380.0, 520.0));
        h.run();
        for _ in 0..20 {
            h.step();
        }
        save_side(&mut h, "panel-sidebar-groups-dark-zh");
        let mut h = make_side(BaseColors::LIGHT, "de-DE", egui::vec2(300.0, 420.0));
        h.run();
        for _ in 0..20 {
            h.step();
        }
        save_side(&mut h, "panel-sidebar-groups-light-de-narrow");

        rust_i18n::set_locale("zh-CN");
        crate::theme::set_theme(BaseColors::DARK);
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
        let inside = egui::pos2(hud.center().x, hud.max.y - 10.0);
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

    #[test]
    #[ignore = "需要 wgpu 设备，手动生成第二轮 HUD 验收截图"]
    fn render_followup_hud_screenshots() {
        use egui_kittest::Harness;
        use yinhe_theme::base::BaseColors;
        let out_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("workspace root")
            .join("target/edit-hud");
        let _ = std::fs::create_dir_all(&out_dir);
        rust_i18n::set_locale("zh-CN");
        let dense_dark = render_dense_canvas_image(true, 800, 400);
        let dense_light = render_dense_canvas_image(false, 800, 400);

        struct ShotState {
            prefs: EditHudPreferences,
            host: EditHudHost,
            context: HudContext,
            target: Option<crate::selection::note_fields::FieldTargetKey>,
            view: egui::Rect,
            dense_bg: Option<egui::ColorImage>,
            dense_tex: Option<egui::TextureHandle>,
        }

        let draw_bg = |ui: &mut egui::Ui, st: &mut ShotState| {
            ui.painter()
                .rect_filled(ui.max_rect(), 0.0, crate::theme::workspace_bg());
            let canvas_rect = egui::Rect::from_min_max(egui::pos2(0.0, 20.0), st.view.max);
            ui.painter()
                .rect_filled(canvas_rect, 0.0, crate::theme::canvas_bg());
            if let Some(image) = st.dense_bg.as_ref() {
                if st.dense_tex.is_none() {
                    st.dense_tex = Some(ui.ctx().load_texture(
                        "hud_followup_dense_canvas",
                        image.clone(),
                        egui::TextureOptions::NEAREST,
                    ));
                }
                if let Some(tex) = st.dense_tex.as_ref() {
                    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                    ui.painter()
                        .image(tex.id(), canvas_rect, uv, egui::Color32::WHITE);
                }
            }
        };

        let make_harness = |base: BaseColors,
                            context: HudContext,
                            host: EditHudHost,
                            dense_bg: Option<egui::ColorImage>,
                            locale: &'static str,
                            size: egui::Vec2,
                            collapsed: bool| {
            let view = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            rust_i18n::set_locale(locale);
            let prefs = EditHudPreferences {
                collapsed,
                ..Default::default()
            };
            Harness::builder()
                .wgpu()
                .with_context_setup(move |ctx| {
                    crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, locale);
                    crate::theme::set_theme(base);
                    crate::theme::apply_to_ctx(ctx);
                })
                .with_size(size)
                .build_ui_state(
                    move |ui, st: &mut ShotState| {
                        draw_bg(ui, st);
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
                        prefs,
                        host: EditHudHost {
                            visible_last_frame: true,
                            ..host
                        },
                        context,
                        target: None,
                        view,
                        dense_bg,
                        dense_tex: None,
                    },
                )
        };

        let notes_summary = || SelectedNoteSummary {
            count: 2,
            velocity: None,
            gate: Some(100),
            key: None,
            tick: None,
            velocity_range: Some((40, 80)),
            gate_range: Some((100, 100)),
            key_range: Some((60, 60)),
            tick_range: Some((0, 200)),
        };
        let notes_ctx = || HudContext::Notes {
            summary: notes_summary(),
        };
        let save = |h: &mut Harness<'static, ShotState>, name: &str| {
            let image = h.render().expect("render followup screenshot");
            image
                .save(out_dir.join(format!("{name}.png")))
                .expect("save followup screenshot");
        };

        // 收起态：深/浅主题、密集音符背景、窄窗长翻译（德语）。
        for (name, base, bg, locale, size) in [
            (
                "followup-collapsed-dense-dark",
                BaseColors::DARK,
                dense_dark.clone(),
                "zh-CN",
                egui::vec2(800.0, 420.0),
            ),
            (
                "followup-collapsed-dense-light",
                BaseColors::LIGHT,
                dense_light.clone(),
                "zh-CN",
                egui::vec2(800.0, 420.0),
            ),
            (
                "followup-collapsed-narrow-de",
                BaseColors::DARK,
                None,
                "de-DE",
                egui::vec2(320.0, 220.0),
            ),
        ] {
            let mut h = make_harness(
                base,
                notes_ctx(),
                EditHudHost::default(),
                bg,
                locale,
                size,
                true,
            );
            h.run();
            h.run();
            save(&mut h, name);
        }

        // 收起动画：起点、中间帧、终点、快速反向中间帧与恢复终点（普通 notes 内容）。
        let mut h = make_harness(
            BaseColors::DARK,
            notes_ctx(),
            EditHudHost::default(),
            dense_dark.clone(),
            "zh-CN",
            egui::vec2(800.0, 420.0),
            false,
        );
        h.run();
        h.run();
        save(&mut h, "followup-collapse-start");
        h.state_mut().prefs.collapsed = true;
        for _ in 0..3 {
            h.step();
        }
        save(&mut h, "followup-collapse-mid");
        for _ in 0..15 {
            h.step();
        }
        save(&mut h, "followup-collapse-end");
        h.state_mut().prefs.collapsed = false;
        for _ in 0..3 {
            h.step();
        }
        save(&mut h, "followup-collapse-reverse-mid");
        for _ in 0..15 {
            h.step();
        }
        save(&mut h, "followup-collapse-reverse-end");

        // 四类精确任务面板（深浅主题）。
        let viewport = egui::ViewportId::ROOT;
        let riff_doc = doc_with_two_notes();
        let mut riff = precision::RiffTask::start(
            &riff_doc,
            viewport,
            &riff_doc.edit.selected,
            riff_doc.edit.sel_rect.clone(),
        )
        .expect("riff task");
        riff.extent_ticks = 100;
        riff.extent_keys = 2;
        riff.refresh(&riff_doc);
        let riff_ctx = HudContext::Precision {
            kind: PrecisionKind::Riff,
            target_count: riff.target_count(),
        };
        let mut h = make_harness(
            BaseColors::DARK,
            riff_ctx,
            EditHudHost {
                precision_task: Some(PrecisionTask::Riff(riff)),
                ..Default::default()
            },
            dense_dark.clone(),
            "zh-CN",
            egui::vec2(800.0, 420.0),
            false,
        );
        h.run();
        h.run();
        save(&mut h, "followup-task-riff-dark");

        let warp_doc = doc_with_two_notes();
        let mut warp = precision::WarpTask::start(
            &warp_doc,
            viewport,
            &warp_doc.edit.selected,
            warp_doc.edit.sel_rect.clone(),
        )
        .expect("warp task");
        warp.t0 = 0.0;
        warp.t1 = 300.0;
        warp.bend = 14.0;
        warp.refresh();
        let warp_ctx = HudContext::Precision {
            kind: PrecisionKind::Warp,
            target_count: 2,
        };
        let mut h = make_harness(
            BaseColors::LIGHT,
            warp_ctx,
            EditHudHost {
                precision_task: Some(PrecisionTask::Warp(warp)),
                ..Default::default()
            },
            dense_light.clone(),
            "zh-CN",
            egui::vec2(800.0, 420.0),
            false,
        );
        h.run();
        h.run();
        save(&mut h, "followup-task-warp-light");

        let quant_doc = doc_with_two_notes();
        let mut quant = precision::QuantizeTask::start(
            &quant_doc,
            viewport,
            &quant_doc.edit.selected,
            quant_doc.edit.sel_rect.clone(),
        )
        .expect("quantize task");
        quant.quantize_length = true;
        quant.strength = 75;
        quant.refresh();
        let quant_ctx = HudContext::Precision {
            kind: PrecisionKind::Quantize,
            target_count: 2,
        };
        let mut h = make_harness(
            BaseColors::DARK,
            quant_ctx,
            EditHudHost {
                precision_task: Some(PrecisionTask::Quantize(quant)),
                ..Default::default()
            },
            dense_dark.clone(),
            "zh-CN",
            egui::vec2(800.0, 420.0),
            false,
        );
        h.run();
        h.run();
        save(&mut h, "followup-task-quantize-dark");

        let split_doc = doc_with_two_notes();
        let mut split = precision::SplitTask::start(
            &split_doc,
            viewport,
            &split_doc.edit.selected,
            split_doc.edit.sel_rect.clone(),
        )
        .expect("split task");
        split.mode = yinhe_editor_core::SplitMode::Equal;
        split.parts = 3;
        split.duty_percent = 70;
        split.refresh();
        let split_ctx = HudContext::Precision {
            kind: PrecisionKind::Split,
            target_count: 2,
        };
        let mut h = make_harness(
            BaseColors::LIGHT,
            split_ctx,
            EditHudHost {
                precision_task: Some(PrecisionTask::Split(split)),
                ..Default::default()
            },
            dense_light,
            "zh-CN",
            egui::vec2(800.0, 420.0),
            false,
        );
        h.run();
        h.run();
        save(&mut h, "followup-task-split-light");

        rust_i18n::set_locale("zh-CN");
    }
}
