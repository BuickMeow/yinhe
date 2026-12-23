//! 侧栏多栏选项卡停靠布局的渲染与交互（左右侧栏共用组件池）。
//!
//! 布局：若干栏垂直堆叠，每栏 = 选项卡头（横向）+ 内容区，栏间是可拖拽的
//! 分割线。拖动选项卡可在栏内重排 / 并入其它栏 / 分裂新栏，也可以跨左右
//! 侧栏拖动（左右两侧面板不重复）。

use eframe::egui;
use egui_material_icons::icons::{
    ICON_ACCOUNT_TREE, ICON_CHECKLIST, ICON_CHEVRON_LEFT, ICON_CHEVRON_RIGHT, ICON_DASHBOARD,
    ICON_EVENT_NOTE, ICON_HISTORY, ICON_LAYERS, ICON_LIBRARY_MUSIC, ICON_MUSIC_NOTE,
    ICON_QUERY_STATS, ICON_SELECT_ALL, ICON_TUNE,
};
use rust_i18n::t;

use yinhe_editor_core::profile::Profile;
use yinhe_editor_core::right_panel_layout::{PanelColumn, PanelKind, RightPanelLayout};

use crate::theme;
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

/// 选项卡栏高度：与 PR 顶部工具栏一致（30px）。
const TAB_BAR_H: f32 = theme::PR_TOOL_BAR_H;
/// 选项卡按钮边长：与 PR 工具栏按钮一致（28px 方形图标按钮）。
const TAB_H: f32 = theme::PR_TOOL_BTN_SIZE;
/// 选项卡按钮字号（Material 图标）。
const TAB_ICON_FONT: f32 = theme::PR_TOOL_BTN_FONT;
/// 相邻选项卡按钮的间距（与 PR 工具栏一致）。
const TAB_GAP: f32 = 2.0;
/// 选中标签展开后图标与标题文字之间的间距。
const TAB_TITLE_GAP: f32 = 4.0;
/// 选中标签展开/收起的动画时长（秒）。
const TAB_ANIM_TIME: f32 = crate::ui_kit::animation::duration::MOVE;
/// 拖放落位后标签短暂高亮的时长（秒）。
const DROP_PULSE_TIME: f32 = 0.2;
/// 拖放落位高亮状态：记录落位侧、目标栏与标签，绘制时按时间淡出。
const DROP_PULSE_ID: &str = "yinhe_side_dock_drop_pulse";

#[derive(Clone, Copy, Debug)]
struct DropPulse {
    side: DockSide,
    column: usize,
    kind: PanelKind,
    start: f64,
}
/// 标签栏溢出时左右滚动按钮的宽高。
const SCROLL_BTN_W: f32 = 22.0;
const SCROLL_BTN_H: f32 = 24.0;
/// 点击滚动按钮时每次移动可见标签区宽度的比例。
const SCROLL_STEP_RATIO: f32 = 0.6;
/// 栏间分割线厚度（与项目其它分割线一致）。
const SPLIT_H: f32 = theme::SPLIT_GAP;
/// 判定「分裂出新栏」的边界命中带（上一行底端附近）。
const SPLIT_ZONE: f32 = 12.0;
/// 标签栏 / 内容区与栏边缘的水平边距（分割线不缩进）。
const PAD_X: f32 = theme::PAD_X;
/// 内容区上下边距。
const PAD_Y: f32 = theme::PAD_Y;
/// 每栏内容区最小高度（分配高度时的下限）。
const COL_MIN_H: f32 = 60.0;
/// 跨左右侧栏共用的拖动状态 Id（两侧 dock 读写同一个 Id）。
const DRAG_MEM_ID: &str = "yinhe_side_dock_drag";

/// 侧栏归属。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum DockSide {
    Left,
    Right,
}

/// 拖动中的选项卡状态（持久化到 egui memory）。
#[derive(Clone, Copy, Debug)]
struct DragTab {
    kind: PanelKind,
    /// 拖动起点所在侧栏；落点在对侧时走跨侧栏移动。
    origin: DockSide,
}

/// 拖动落点。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DropTarget {
    /// 并入第 `column` 栏、插到第 `insert` 个选项卡处（0..=tabs.len()）。
    Merge { column: usize, insert: usize },
    /// 在第 `at` 处分裂出新栏（插到该栏上方；`at == columns.len()` 插到末尾）。
    Split(usize),
}

/// 第 `at` 处分裂线的 y 坐标：上一行底端；`at == 0` 取侧栏外顶部。
fn boundary_y(geoms: &[ColumnGeom], content_rect: egui::Rect, at: usize) -> f32 {
    if at == 0 {
        content_rect.min.y
    } else {
        geoms[at - 1].rect.max.y
    }
}

/// 一栏的布局几何。
struct ColumnGeom {
    /// 栏整体矩形（含选项卡头）。
    rect: egui::Rect,
    /// 选项卡头矩形。
    header: egui::Rect,
    /// 内容区矩形（含边距）。
    content: egui::Rect,
    /// 内容区实际可用矩形（已扣左右/上下边距）。
    content_inner: egui::Rect,
}

/// 按权重把 `rect` 垂直分配给各栏（栏间预留分割线）。
fn compute_geoms(rect: egui::Rect, n: usize, weights: &[f32]) -> Vec<ColumnGeom> {
    if n == 0 {
        return Vec::new();
    }
    let total_h = rect.height() - SPLIT_H * (n.saturating_sub(1)) as f32;
    let total_h = total_h.max(COL_MIN_H * n as f32);
    let wsum: f32 = weights.iter().copied().filter(|w| *w > 0.0).sum::<f32>();
    let wsum = if wsum <= 0.0 { n as f32 } else { wsum };
    let mut geoms = Vec::with_capacity(n);
    let mut y = rect.min.y;
    for i in 0..n {
        let w = weights.get(i).copied().unwrap_or(1.0).max(0.0);
        let h = (total_h * w / wsum).max(COL_MIN_H);
        let col_rect =
            egui::Rect::from_min_size(egui::pos2(rect.min.x, y), egui::vec2(rect.width(), h));
        let header =
            egui::Rect::from_min_size(col_rect.min, egui::vec2(col_rect.width(), TAB_BAR_H));
        let content = egui::Rect::from_min_max(
            egui::pos2(col_rect.min.x, col_rect.min.y + TAB_BAR_H),
            col_rect.max,
        );
        let content_inner = content.shrink2(egui::vec2(PAD_X, PAD_Y));
        geoms.push(ColumnGeom {
            rect: col_rect,
            header,
            content,
            content_inner,
        });
        y = col_rect.max.y + SPLIT_H;
    }
    geoms
}

/// 选项卡标题文案（本地化；用作可访问名与展开后的标签标题）。
///
/// 黑乐谱工作区的 `Channel` 标签实际承载 MIDI 源通道面板（一页批量配置），
/// 与 DAW 的单通道属性不同，因此标题用「通道」而非「通道属性」。
fn tab_label(kind: PanelKind, profile: Profile) -> String {
    let key = match (kind, profile) {
        (PanelKind::Channel, Profile::BlackMidi) => "panel.section.channels",
        _ => kind.label_key(),
    };
    rust_i18n::t!(key).to_string()
}

/// 每种面板的 Material 图标。
fn panel_icon(kind: PanelKind) -> egui_material_icons::MaterialIcon {
    match kind {
        PanelKind::Track => ICON_TUNE,
        PanelKind::Channel => ICON_DASHBOARD,
        PanelKind::Batch => ICON_CHECKLIST,
        PanelKind::Layers => ICON_LAYERS,
        PanelKind::Soundfont => ICON_LIBRARY_MUSIC,
        PanelKind::ProjectTree => ICON_ACCOUNT_TREE,
        PanelKind::EventBrowser => ICON_EVENT_NOTE,
        PanelKind::History => ICON_HISTORY,
        PanelKind::Summary => ICON_QUERY_STATS,
        PanelKind::Song => ICON_MUSIC_NOTE,
        PanelKind::Selection => ICON_SELECT_ALL,
    }
}

/// 一个标签的渲染计划（宽度含展开动画）。
struct TabPlan {
    kind: PanelKind,
    label: String,
    icon: egui_material_icons::MaterialIcon,
    selected: bool,
    galley: std::sync::Arc<egui::Galley>,
    /// 展开完成后的目标宽度（溢出判定与自动滚动使用，避免动画中途抖动）。
    target_w: f32,
    /// 选中/展开进度 0..=1（与宽度、底色、图标色和文字显隐共用同一缓动）。
    progress: f32,
    width: f32,
    rect: egui::Rect,
}

/// 栏间分割线双击重置：把分割线两侧的栏高权重恢复默认（1.0）。
fn reset_column_split(layout: &mut RightPanelLayout, split: usize) -> bool {
    if split + 1 >= layout.columns.len() {
        return false;
    }
    let mut changed = false;
    for idx in [split, split + 1] {
        if (layout.columns[idx].height_weight - 1.0).abs() > f32::EPSILON {
            layout.columns[idx].height_weight = 1.0;
            changed = true;
        }
    }
    changed
}

/// 渲染多栏布局。`render_content` 负责按选项卡类型渲染内容区。
///
/// `layout` 是本侧布局，`other` 是对侧布局（跨侧栏拖动时把标签从对侧移入本侧）。
/// 返回是否有布局变化（用于触发持久化保存）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn show(
    ui: &mut egui::Ui,
    content_rect: egui::Rect,
    side: DockSide,
    layout: &mut RightPanelLayout,
    other: &mut RightPanelLayout,
    profile: Profile,
    mut render_content: impl FnMut(&mut egui::Ui, PanelKind, egui::Rect),
) -> bool {
    let mut changed = false;
    let n = layout.columns.len();
    let weights: Vec<f32> = layout.columns.iter().map(|c| c.height_weight).collect();
    let geoms = compute_geoms(content_rect, n, &weights);

    // 拖动状态（左右侧栏共用同一个 Id，跨侧栏拖动才看得见彼此）。
    let drag_id = egui::Id::unique(DRAG_MEM_ID);
    let mut drag: Option<DragTab> = ui.data_mut(|d| d.get_persisted(drag_id)).unwrap_or(None);
    let pointer = ui.input(|i| i.pointer.clone());
    let pointer_pos = pointer.hover_pos();

    // 各栏选项卡 chip 矩形（本帧绘制时收集，供落点判定/插入线使用）。
    let mut tab_rects: Vec<Vec<egui::Rect>> = vec![Vec::new(); n];

    // ── 各栏：选项卡头 + 内容 ──
    for (ci, col) in layout.columns.iter_mut().enumerate() {
        let g = &geoms[ci];

        // 内容区（先画，头覆盖其上无妨）。边距留给标签卡/内容，分割线不缩进。
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(g.content_inner)
                .id_salt(("rpanel_column", side, ci)),
            |ui| {
                ui.set_clip_rect(g.content);
                if let Some(kind) = col.active_kind() {
                    render_content(ui, kind, g.content_inner);
                }
            },
        );

        // 选项卡头。
        paint_header(
            ui,
            g,
            col,
            ci,
            side,
            profile,
            &mut drag,
            &mut changed,
            &mut tab_rects[ci],
        );
    }

    // ── 栏间分割线（拖动改权重，双击还原） ──
    for (i, g) in geoms.iter().enumerate().take(n.saturating_sub(1)) {
        let handle_rect = egui::Rect::from_min_size(
            egui::pos2(content_rect.min.x, g.rect.max.y),
            egui::vec2(content_rect.width(), SPLIT_H),
        );
        let resp =
            crate::widgets::split_handle::horizontal(ui, ("rpanel_split", side, i), handle_rect);
        crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.panel.column_split"));
        if resp.dragged() {
            let dy = resp.drag_delta().y;
            // 把高度从下一栏挪给上一栏。
            let (a, b) = (
                layout.columns[i].height_weight,
                layout.columns[i + 1].height_weight,
            );
            // 权重增量需按「两栏像素总高」换算：单栏高度会让位移被放大。
            let pair_h = g.rect.height() + geoms[i + 1].rect.height();
            let total = (a + b).max(0.001);
            let unit = total / pair_h.max(1.0);
            layout.columns[i].height_weight = (a + dy * unit).max(0.05);
            layout.columns[i + 1].height_weight = (b - dy * unit).max(0.05);
            changed = true;
        }
        if resp.double_clicked() && reset_column_split(layout, i) {
            changed = true;
        }
    }

    // ── 拖动落点预览与释放 ──
    if let Some(d) = drag {
        let in_self = pointer_pos.filter(|p| content_rect.contains(*p));
        let drop = in_self.and_then(|pos| compute_drop(&geoms, content_rect, &tab_rects, pos));
        if let Some(target) = drop {
            paint_drop_preview(ui, &geoms, content_rect, &tab_rects, target);
        }
        // 只有指针在本侧释放才由本侧处理落点；否则留给对侧 dock。
        if pointer.any_released()
            && in_self.is_some()
            && let Some(target) = drop
        {
            let kind = d.kind;
            if d.origin == side {
                match target {
                    DropTarget::Merge { column, insert } => {
                        layout.move_tab(kind, column, insert);
                    }
                    DropTarget::Split(at) => layout.split_new_column(kind, at),
                }
            } else {
                match target {
                    DropTarget::Merge { column, insert } => {
                        layout.move_tab_from(other, kind, column, insert);
                    }
                    DropTarget::Split(at) => layout.split_new_column_from(other, kind, at),
                }
            }
            let column = match target {
                DropTarget::Merge { column, .. } => column,
                DropTarget::Split(at) => at,
            };
            let start = ui.input(|i| i.time);
            ui.data_mut(|d| {
                d.insert_temp(
                    egui::Id::unique(DROP_PULSE_ID),
                    DropPulse {
                        side,
                        column,
                        kind,
                        start,
                    },
                )
            });
            ui.ctx().request_repaint();
            changed = true;
            drag = None;
        }
    }
    // 失焦 / 丢弃清理（释放帧留给接收侧处理，下一帧再清）。
    if drag.is_some() && !pointer.any_down() && !pointer.any_released() {
        drag = None;
    }
    ui.data_mut(|d| d.insert_persisted(drag_id, drag));

    changed
}

/// 拖动落点预览：并入目标栏时描边标签栏 + 插入竖线；分裂时画横线。
fn paint_drop_preview(
    ui: &egui::Ui,
    geoms: &[ColumnGeom],
    content_rect: egui::Rect,
    tab_rects: &[Vec<egui::Rect>],
    target: DropTarget,
) {
    let tokens = Tokens::active(ui.ctx());
    match target {
        DropTarget::Merge { column, insert } => {
            let Some(g) = geoms.get(column) else {
                return;
            };
            ui.painter().rect_stroke(
                g.header,
                tokens.px(3.0),
                egui::Stroke::new(tokens.px(1.0), tokens.palette.accent),
                egui::StrokeKind::Inside,
            );
            let x = insert_x(&g.header, &tab_rects[column], insert);
            let cy = g.header.center().y;
            ui.painter().line_segment(
                [
                    egui::pos2(x, cy - TAB_H * 0.5),
                    egui::pos2(x, cy + TAB_H * 0.5),
                ],
                egui::Stroke::new(tokens.px(2.0), tokens.palette.accent),
            );
        }
        DropTarget::Split(at) => {
            let y = boundary_y(geoms, content_rect, at);
            ui.painter().line_segment(
                [
                    egui::pos2(content_rect.min.x, y),
                    egui::pos2(content_rect.max.x, y),
                ],
                egui::Stroke::new(tokens.px(3.0), tokens.palette.accent),
            );
        }
    }
}

/// 标签标题显隐：展开进度约一半后开始淡入，避免胶囊刚展开就整段跳出。
fn tab_label_alpha(progress: f32) -> f32 {
    let t = ((progress - 0.45) / (0.90 - 0.45)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 画一栏的选项卡头并处理点击/拖动；`chips` 收集本栏选项卡矩形。
///
/// 样式对齐 PR 顶部工具栏：island 底 + 方形图标按钮；选中标签展开成
/// 「图标 + 标题」的胶囊（宽度动画），未选中仅显示图标；标签过多时在
/// 右侧出现左右滚动按钮。
#[allow(clippy::too_many_arguments)]
fn paint_header(
    ui: &mut egui::Ui,
    g: &ColumnGeom,
    col: &mut PanelColumn,
    ci: usize,
    side: DockSide,
    profile: Profile,
    drag: &mut Option<DragTab>,
    changed: &mut bool,
    chips: &mut Vec<egui::Rect>,
) {
    let tokens = Tokens::active(ui.ctx());
    ui.painter().rect_filled(g.header, 0.0, theme::island_bg());

    if ui.rect_contains_pointer(g.header) {
        crate::widgets::hint::set_region(ui.ctx(), t!("hint.panel.tab_bar"));
    }

    let pad_x = tokens.px(PAD_X);
    let tab_size = tokens.px(TAB_H);
    let icon_size = tokens.px(TAB_ICON_FONT);
    let icon_pad = (tab_size - icon_size) * 0.5;
    let gap = tokens.px(TAB_GAP);
    let title_gap = tokens.px(TAB_TITLE_GAP);
    let label_offset = icon_pad + icon_size + title_gap;
    let chip_y = g.header.center().y - tab_size * 0.5;

    // 1) 先度量每个标签的展开宽度并取动画后的实际宽度。
    let mut plans: Vec<TabPlan> = Vec::with_capacity(col.tabs.len());
    for (ti, &kind) in col.tabs.iter().enumerate() {
        let selected = ti == col.active;
        let label = tab_label(kind, profile);
        let galley = typography::layout_no_wrap(
            ui.painter(),
            &tokens,
            TypeStyle::Label,
            egui::Color32::PLACEHOLDER,
            &label,
        );
        // 展开宽度与选中状态无关：旧标签收起时目标宽度仍是它在展开态的宽度，
        // 否则切走后会立刻缩成方形而不是按进度收回。
        let expanded_w = tab_size + title_gap + galley.size().x;
        let target_w = if selected { expanded_w } else { tab_size };
        let progress = crate::ui_kit::animation::animate_f32(
            ui.ctx(),
            egui::Id::unique(("rpanel_tab_select", side, ci, kind)),
            if selected { 1.0 } else { 0.0 },
            TAB_ANIM_TIME,
            true,
        );
        let width = tab_size + (expanded_w - tab_size).max(0.0) * progress.clamp(0.0, 1.0);
        plans.push(TabPlan {
            kind,
            label,
            icon: panel_icon(kind),
            selected,
            galley,
            target_w,
            progress,
            width,
            rect: egui::Rect::ZERO,
        });
    }

    // 2) 溢出判定与滚动状态。
    let inner_left = g.header.min.x + pad_x;
    let inner_right = g.header.max.x - pad_x;
    let avail_w = (inner_right - inner_left).max(0.0);
    let total_w =
        plans.iter().map(|p| p.target_w).sum::<f32>() + gap * plans.len().saturating_sub(1) as f32;
    let overflow = total_w > avail_w + 0.5;
    let arrows_reserve = if overflow {
        tokens.px(SCROLL_BTN_W) * 2.0 + tokens.px(2.0)
    } else {
        0.0
    };
    let tabs_right = inner_right - arrows_reserve;
    let clip_w = (tabs_right - inner_left).max(0.0);

    let scroll_id = egui::Id::unique(("rpanel_tab_scroll", side, ci, col.tabs.first().copied()));
    let mut scroll_x: f32 = ui.data(|d| d.get_temp(scroll_id)).unwrap_or(0.0);
    let max_scroll = (total_w - clip_w).max(0.0);
    scroll_x = scroll_x.clamp(0.0, max_scroll);

    // 选中标签变化时才自动滚到可见范围，避免和用户手动滚动打架。
    let active_mem_id = scroll_id.with("active");
    let last_active: Option<usize> = ui.data(|d| d.get_temp(active_mem_id));
    if last_active != Some(col.active) {
        if let Some(sel_idx) = plans.iter().position(|p| p.selected) {
            let before: f32 = plans[..sel_idx].iter().map(|p| p.target_w + gap).sum();
            let sel_left = before;
            let sel_right = sel_left + plans[sel_idx].target_w;
            if sel_left < scroll_x {
                scroll_x = sel_left;
            } else if sel_right > scroll_x + clip_w {
                scroll_x = (sel_right - clip_w).min(max_scroll);
            }
        }
        ui.data_mut(|d| d.insert_temp(active_mem_id, col.active));
    }
    scroll_x = scroll_x.clamp(0.0, max_scroll);

    // 3) 计算矩形。
    let mut x = inner_left - scroll_x;
    for plan in &mut plans {
        plan.rect =
            egui::Rect::from_min_size(egui::pos2(x, chip_y), egui::vec2(plan.width, tab_size));
        x += plan.width + gap;
    }

    let tabs_clip = egui::Rect::from_min_max(
        egui::pos2(inner_left, g.header.min.y),
        egui::pos2(tabs_right.max(inner_left), g.header.max.y),
    );
    let clip_painter = ui.painter().with_clip_rect(tabs_clip);

    // 4) 绘制并交互每个标签。
    for (ti, plan) in plans.iter().enumerate() {
        chips.push(plan.rect);
        let visible = plan.rect.intersect(tabs_clip);
        if !visible.is_positive() {
            continue;
        }
        let resp = ui.interact(
            visible,
            ui.scope_id().with(("rpanel_tab", side, ci, ti)),
            egui::Sense::click_and_drag(),
        );
        crate::widgets::a11y::name_tab(&resp, plan.label.clone(), plan.selected);
        crate::widgets::a11y::set_command_id(&resp, &format!("panel.{}", plan.kind.label_key()));
        let hovered = resp.hovered();
        let select_t = plan.progress;
        let hover_t = crate::ui_kit::animation::animate_f32(
            ui.ctx(),
            egui::Id::unique(("rpanel_tab_hover", side, ci, plan.kind)),
            if hovered && !plan.selected { 1.0 } else { 0.0 },
            crate::ui_kit::animation::duration::HOVER,
            true,
        );
        let color = crate::ui_kit::animation::lerp_color(
            theme::text_primary(),
            theme::accent_text(),
            select_t,
        );

        let radius = tokens.px(4.0);
        let hover_bg = crate::ui_kit::animation::lerp_color(
            egui::Color32::TRANSPARENT,
            theme::hover_color(theme::island_bg()),
            hover_t,
        );
        let bg = crate::ui_kit::animation::lerp_color(hover_bg, theme::accent_soft(), select_t);
        if bg.a() > 0 {
            clip_painter.rect_filled(plan.rect, radius, bg);
        }
        // 拖放落位后短暂高亮该标签，200ms 内淡出。
        let pulse = ui.data(|d| d.get_temp::<DropPulse>(egui::Id::unique(DROP_PULSE_ID)));
        if let Some(pulse) = pulse
            && pulse.side == side
            && pulse.column == ci
            && pulse.kind == plan.kind
        {
            let now = ui.input(|i| i.time);
            let elapsed = (now - pulse.start) as f32 / DROP_PULSE_TIME;
            if elapsed < 1.0 {
                let alpha = 1.0 - egui::emath::easing::cubic_out(elapsed.clamp(0.0, 1.0));
                let pulse_bg = crate::ui_kit::animation::lerp_color(
                    egui::Color32::TRANSPARENT,
                    theme::accent_soft(),
                    alpha,
                );
                clip_painter.rect_filled(plan.rect, radius, pulse_bg);
                ui.ctx().request_repaint();
            } else if elapsed >= 1.0 {
                ui.data_mut(|d| d.remove::<DropPulse>(egui::Id::unique(DROP_PULSE_ID)));
            }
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
        // 文字先让胶囊打开一段再淡入；收起时先淡出再收胶囊。裁剪到标签自身，
        // 避免动画中间文字溢出到相邻标签。
        let text_alpha = tab_label_alpha(plan.progress);
        if text_alpha > 0.0 {
            let pos = egui::pos2(
                plan.rect.min.x + label_offset,
                plan.rect.center().y - plan.galley.size().y * 0.5,
            );
            let text_clip = plan.rect.intersect(tabs_clip);
            let text_painter = ui.painter().with_clip_rect(text_clip);
            text_painter.galley(pos, plan.galley.clone(), color.gamma_multiply(text_alpha));
        }
        if hovered {
            crate::widgets::hint::set(ui.ctx(), plan.label.clone());
        }
        if resp.has_focus() {
            ui.painter().rect_stroke(
                plan.rect.expand(tokens.px(2.0)),
                radius + tokens.px(2.0),
                egui::Stroke::new(tokens.px(1.5), tokens.palette.accent_border),
                egui::StrokeKind::Inside,
            );
        }
        if resp.clicked() && col.active != ti {
            col.active = ti;
            *changed = true;
        }
        if resp.drag_started() {
            *drag = Some(DragTab {
                kind: plan.kind,
                origin: side,
            });
        }
    }

    // 5) 溢出时显示左右滚动按钮。
    if overflow {
        let btn_w = tokens.px(SCROLL_BTN_W);
        let btn_h = tokens.px(SCROLL_BTN_H);
        let y = g.header.center().y - btn_h * 0.5;
        let right_rect =
            egui::Rect::from_min_size(egui::pos2(inner_right - btn_w, y), egui::vec2(btn_w, btn_h));
        let left_rect = egui::Rect::from_min_size(
            egui::pos2(right_rect.min.x - btn_w, y),
            egui::vec2(btn_w, btn_h),
        );
        let step = (clip_w * SCROLL_STEP_RATIO).max(tokens.px(28.0));
        let left_label = t!("hint.panel.tab_scroll_left").to_string();
        let right_label = t!("hint.panel.tab_scroll_right").to_string();
        let can_left = scroll_x > 0.5;
        let can_right = scroll_x < max_scroll - 0.5;
        let left_click = scroll_button(
            ui,
            &tokens,
            left_rect,
            ("rpanel_tab_scroll_left", side, ci),
            ICON_CHEVRON_LEFT,
            can_left,
            &left_label,
        );
        let right_click = scroll_button(
            ui,
            &tokens,
            right_rect,
            ("rpanel_tab_scroll_right", side, ci),
            ICON_CHEVRON_RIGHT,
            can_right,
            &right_label,
        );
        if left_click {
            scroll_x = (scroll_x - step).max(0.0);
            ui.ctx().request_repaint();
        }
        if right_click {
            scroll_x = (scroll_x + step).min(max_scroll);
            ui.ctx().request_repaint();
        }
    }
    ui.data_mut(|d| d.insert_temp(scroll_id, scroll_x));
}

/// 标签栏溢出时的左右滚动按钮；返回是否被点击。
#[allow(clippy::too_many_arguments)]
fn scroll_button(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    rect: egui::Rect,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    icon: egui_material_icons::MaterialIcon,
    enabled: bool,
    label: &str,
) -> bool {
    let resp = ui.interact(
        rect,
        ui.scope_id().with(id_salt),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label.to_owned()));
    if ui.is_rect_visible(rect) {
        if enabled && resp.hovered() {
            ui.painter()
                .rect_filled(rect, tokens.px(4.0), theme::hover_color(theme::island_bg()));
        }
        let color = if !enabled {
            theme::text_muted()
        } else if resp.hovered() {
            theme::text_primary()
        } else {
            theme::text_secondary()
        };
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            icon.codepoint,
            egui::FontId::new(tokens.px(TAB_ICON_FONT), icon.font_family()),
            color,
        );
    }
    if enabled && resp.hovered() {
        crate::widgets::hint::set(ui.ctx(), label);
    }
    enabled && resp.clicked()
}

/// 插入位置竖线的 x：按 `insert` 落在相邻两 chip 之间（或首尾）。
fn insert_x(header: &egui::Rect, chips: &[egui::Rect], insert: usize) -> f32 {
    if chips.is_empty() {
        return header.min.x + PAD_X;
    }
    if insert == 0 {
        chips[0].left() - 1.0
    } else if insert >= chips.len() {
        chips[chips.len() - 1].right() + 1.0
    } else {
        (chips[insert - 1].right() + chips[insert].left()) * 0.5
    }
}

/// 根据指针位置计算落点：
/// - 空侧栏：任意位置都按分裂到顶部处理（可以接收跨侧栏拖入的标签）；
/// - 指针停在某栏标签栏 → 并入该栏，并按 chip 中点求插入位置（优先）；
/// - 否则落在「上一行底端」附近（第一行取侧栏外顶部）→ 分裂出新栏；
/// - 兜底：落在某栏内容区 → 追加到该栏末尾。
fn compute_drop(
    geoms: &[ColumnGeom],
    content_rect: egui::Rect,
    tab_rects: &[Vec<egui::Rect>],
    pos: egui::Pos2,
) -> Option<DropTarget> {
    if geoms.is_empty() {
        return content_rect.contains(pos).then_some(DropTarget::Split(0));
    }
    // 1. 标签栏优先：移动到该栏并找插入位置。
    for (ci, g) in geoms.iter().enumerate() {
        if g.header.contains(pos) {
            let insert = tab_rects[ci]
                .iter()
                .filter(|r| r.center().x < pos.x)
                .count();
            return Some(DropTarget::Merge { column: ci, insert });
        }
    }

    // 2. 两栏中间：拖出标签栏后，落在上一行底端（第一行按侧栏外顶部）。
    let mut best: Option<(usize, f32)> = None;
    for at in 0..=geoms.len() {
        let d = (pos.y - boundary_y(geoms, content_rect, at)).abs();
        if best.is_none_or(|(_, bd)| d < bd) {
            best = Some((at, d));
        }
    }
    if let Some((at, d)) = best
        && d <= SPLIT_ZONE
    {
        return Some(DropTarget::Split(at));
    }

    // 3. 兜底：内容区追加到该栏末尾。
    for (ci, g) in geoms.iter().enumerate() {
        if g.content.contains(pos) {
            return Some(DropTarget::Merge {
                column: ci,
                insert: tab_rects[ci].len(),
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 标签栏对齐 PR 工具栏：30 高、28px 方形图标按钮，上下各 1px，间距 2；
    /// 选中的标签展开显示标题，未选中保持 28px 方形。
    #[test]
    fn tab_bar_is_compact_and_tabs_are_centered() {
        use egui_kittest::kittest::Queryable as _;

        assert_eq!(
            (TAB_BAR_H, TAB_H),
            (theme::PR_TOOL_BAR_H, theme::PR_TOOL_BTN_SIZE)
        );
        let mut layout = RightPanelLayout {
            columns: vec![PanelColumn {
                tabs: vec![PanelKind::Track, PanelKind::Channel],
                active: 0,
                height_weight: 1.0,
            }],
        };
        let mut other = RightPanelLayout::default();
        let origin = std::rc::Rc::new(std::cell::Cell::new(egui::Pos2::ZERO));
        let origin_in = origin.clone();
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(340.0, 300.0))
            .build_ui(move |ui| {
                let rect = ui.max_rect();
                origin_in.set(rect.min);
                show(
                    ui,
                    rect,
                    DockSide::Right,
                    &mut layout,
                    &mut other,
                    Profile::Daw,
                    |_ui, _kind, _rect| {},
                );
            });
        h.run();
        let origin = origin.get();
        let tabs: Vec<egui::Rect> = h
            .query_all_by_role(egui::Role::Tab)
            .map(|n| n.rect().translate(-origin.to_vec2()))
            .collect();
        assert_eq!(tabs.len(), 2, "应渲染两个标签: {tabs:?}");
        for (i, r) in tabs.iter().enumerate() {
            assert!(
                (r.height() - TAB_H).abs() <= 0.5,
                "第 {i} 个标签高应为 {TAB_H}，实际 {r:?}"
            );
            let expected_top = (TAB_BAR_H - TAB_H) * 0.5;
            assert!(
                (r.min.y - expected_top).abs() <= 0.5,
                "第 {i} 个标签应垂直居中（顶边 {expected_top}），实际 {r:?}"
            );
        }
        assert!(
            tabs[0].width() > TAB_H + 4.0,
            "选中标签应展开显示标题：{:?}",
            tabs[0]
        );
        assert!(
            (tabs[1].width() - TAB_H).abs() <= 0.5,
            "未选中标签应保持方形：{:?}",
            tabs[1]
        );
        assert!(
            (tabs[0].min.x - PAD_X).abs() <= 0.5,
            "首标签距左缘应为 {PAD_X}，实际 {:?}",
            tabs[0]
        );
        let gap = tabs[1].min.x - tabs[0].max.x;
        assert!(
            (gap - TAB_GAP).abs() <= 0.5,
            "标签间距应为 {TAB_GAP}，实际 {gap:.1}"
        );
    }

    /// 点击其它标签：旧标签收缩、新标签展开，且宽度变化带动画。
    #[test]
    fn selected_tab_expands_with_animation() {
        use egui_kittest::kittest::Queryable as _;

        let origin = std::rc::Rc::new(std::cell::Cell::new(egui::Pos2::ZERO));
        let origin_in = origin.clone();
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_step_dt(1.0 / 60.0)
            .with_size(egui::vec2(340.0, 300.0))
            .build_ui_state(
                move |ui, layout: &mut RightPanelLayout| {
                    let rect = ui.max_rect();
                    origin_in.set(rect.min);
                    let mut other = RightPanelLayout::default();
                    show(
                        ui,
                        rect,
                        DockSide::Right,
                        layout,
                        &mut other,
                        Profile::Daw,
                        |_ui, _kind, _rect| {},
                    );
                },
                RightPanelLayout {
                    columns: vec![PanelColumn {
                        tabs: vec![PanelKind::Track, PanelKind::Channel],
                        active: 0,
                        height_weight: 1.0,
                    }],
                },
            );
        h.run();
        let origin = origin.get();
        let tabs = |h: &egui_kittest::Harness<'_, RightPanelLayout>| -> Vec<egui::Rect> {
            h.query_all_by_role(egui::Role::Tab)
                .map(|n| n.rect().translate(-origin.to_vec2()))
                .collect()
        };
        let before = tabs(&h);
        assert!(before[0].width() > TAB_H + 4.0, "初始首标签展开");
        assert!((before[1].width() - TAB_H).abs() <= 0.5, "初始次标签方形");

        let pos = before[1].center();
        h.event(egui::Event::PointerMoved(pos));
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        h.step();
        h.step();
        let mid = tabs(&h);
        assert!(
            mid[1].width() > TAB_H + 0.1 && mid[1].width() < before[0].width() - 0.5,
            "切换后首帧应在展开动画途中：{mid:?} active={}",
            h.state().columns[0].active
        );
        assert!(
            mid[0].width() > TAB_H + 0.1 && mid[0].width() < before[0].width() - 0.5,
            "旧标签应同时在收起动画途中，而不是瞬间缩成方形：{mid:?}"
        );
        for _ in 0..40 {
            h.step();
        }
        let after = tabs(&h);
        assert!(
            (after[0].width() - TAB_H).abs() <= 0.5,
            "旧选中标签应收起为方形：{:?}",
            after[0]
        );
        assert!(
            after[1].width() > TAB_H + 4.0,
            "新选中标签应展开：{:?}",
            after[1]
        );
    }

    #[test]
    fn tab_label_reveal_starts_after_capsule_opens() {
        assert_eq!(tab_label_alpha(0.0), 0.0);
        assert_eq!(tab_label_alpha(0.44), 0.0);
        assert_eq!(tab_label_alpha(0.45), 0.0);
        let mid = tab_label_alpha(0.675);
        assert!(mid > 0.0 && mid < 1.0, "文字应在中段淡入：{mid}");
        assert_eq!(tab_label_alpha(0.90), 1.0);
        assert_eq!(tab_label_alpha(1.0), 1.0);
    }

    fn find_text_shapes(shape: &egui::Shape, out: &mut Vec<(String, egui::Color32, egui::Pos2)>) {
        match shape {
            egui::Shape::Text(text) => {
                out.push((text.galley.text().to_owned(), text.fallback_color, text.pos))
            }
            egui::Shape::Vec(items) => {
                for item in items {
                    find_text_shapes(item, out);
                }
            }
            _ => {}
        }
    }

    /// 展开动画中段：新标签文字透明度处于中间值，且裁剪在标签自身矩形内，
    /// 不再在宽度刚超过方形按钮时整段瞬间出现。
    #[test]
    fn tab_label_fades_in_clipped_to_its_own_rect() {
        use egui_kittest::kittest::Queryable as _;

        let origin = std::rc::Rc::new(std::cell::Cell::new(egui::Pos2::ZERO));
        let origin_in = origin.clone();
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_step_dt(1.0 / 60.0)
            .with_size(egui::vec2(340.0, 300.0))
            .build_ui_state(
                move |ui, layout: &mut RightPanelLayout| {
                    let rect = ui.max_rect();
                    origin_in.set(rect.min);
                    let mut other = RightPanelLayout::default();
                    show(
                        ui,
                        rect,
                        DockSide::Right,
                        layout,
                        &mut other,
                        Profile::Daw,
                        |_ui, _kind, _rect| {},
                    );
                },
                RightPanelLayout {
                    columns: vec![PanelColumn {
                        tabs: vec![PanelKind::Track, PanelKind::Channel],
                        active: 0,
                        height_weight: 1.0,
                    }],
                },
            );
        h.run();
        let origin = origin.get();
        let tab_rects = |h: &egui_kittest::Harness<'_, RightPanelLayout>| -> Vec<egui::Rect> {
            h.query_all_by_role(egui::Role::Tab)
                .map(|n| n.rect().translate(-origin.to_vec2()))
                .collect()
        };
        let before = tab_rects(&h);
        let pos = before[1].center();
        h.event(egui::Event::PointerMoved(pos));
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        // 等展开动画走到文字淡入区间。
        for _ in 0..5 {
            h.step();
        }
        let tabs = tab_rects(&h);
        let label = tab_label(PanelKind::Channel, Profile::Daw);
        let mut shapes = Vec::new();
        for clipped in &h.output().shapes {
            find_text_shapes(&clipped.shape, &mut shapes);
        }
        let (_, color, text_pos) = shapes
            .iter()
            .find(|(text, _, pos)| text == &label && pos.x >= origin.x + tabs[1].min.x - 1.0)
            .expect("展开中段应绘制新标签标题");
        assert!(
            color.a() > 0 && color.a() < 255,
            "标题应在中段渐显而不是瞬间全亮：{color:?}"
        );
        assert!(
            text_pos.y >= origin.y + tabs[1].min.y && text_pos.y <= origin.y + tabs[1].max.y,
            "标题应在标签垂直范围内：pos={text_pos:?} tab={:?}",
            tabs[1]
        );
        // 文字裁剪矩形不能超出标签自身右边界（仅允许亚像素误差）。
        let label_clip = h
            .output()
            .shapes
            .iter()
            .find_map(|clipped| {
                let mut tmp = Vec::new();
                find_text_shapes(&clipped.shape, &mut tmp);
                tmp.iter()
                    .any(|(text, _, _)| text == &label)
                    .then_some(clipped.clip_rect)
            })
            .expect("应有裁剪后的标题形状");
        assert!(
            label_clip.max.x <= origin.x + tabs[1].max.x + 0.5,
            "标题裁剪不得溢出标签：clip={label_clip:?} tab={:?}",
            tabs[1]
        );
    }

    /// 标签过多时出现左右滚动按钮，点击可移动可见范围。
    #[test]
    fn overflowing_tab_bar_shows_scroll_buttons() {
        use egui_kittest::kittest::Queryable as _;

        let layout = RightPanelLayout {
            columns: vec![PanelColumn {
                tabs: vec![
                    PanelKind::Track,
                    PanelKind::Channel,
                    PanelKind::Summary,
                    PanelKind::Song,
                    PanelKind::Selection,
                    PanelKind::Layers,
                ],
                active: 0,
                height_weight: 1.0,
            }],
        };
        let mut layout = layout;
        let mut other = RightPanelLayout::default();
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(220.0, 300.0))
            .build_ui(move |ui| {
                show(
                    ui,
                    ui.max_rect(),
                    DockSide::Right,
                    &mut layout,
                    &mut other,
                    Profile::Daw,
                    |_ui, _kind, _rect| {},
                );
            });
        h.run();
        let right_label = t!("hint.panel.tab_scroll_right").to_string();
        let left_label = t!("hint.panel.tab_scroll_left").to_string();
        let tab_rects = |h: &egui_kittest::Harness<'_, ()>| -> Vec<egui::Rect> {
            h.query_all_by_role(egui::Role::Tab)
                .map(|n| n.rect())
                .collect()
        };
        let before = tab_rects(&h);
        let right_btn = h
            .query_all_by_role_and_label(egui::Role::Button, &right_label)
            .next()
            .expect("溢出时应出现右滚动按钮");
        let pos = right_btn.rect().center();
        h.event(egui::Event::PointerMoved(pos));
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        h.step();
        let after = tab_rects(&h);
        assert_ne!(
            before, after,
            "点击右滚动按钮后标签位置应改变：{before:?} -> {after:?}"
        );
        // 左滚动按钮存在且再次点击可往回移动。
        assert!(
            h.query_all_by_role_and_label(egui::Role::Button, &left_label)
                .next()
                .is_some(),
            "应有关联的左滚动按钮"
        );
    }

    /// 同一面板类型出现在多栏时，各栏滚动状态必须相互独立。
    #[test]
    fn identical_panel_kinds_keep_independent_scroll_state() {
        let layout = RightPanelLayout {
            columns: (0..3)
                .map(|_| PanelColumn::single(PanelKind::Track))
                .collect(),
        };
        let mut layout = layout;
        let mut other = RightPanelLayout::default();
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(340.0, 600.0))
            .build_ui(move |ui| {
                show(
                    ui,
                    ui.max_rect(),
                    DockSide::Right,
                    &mut layout,
                    &mut other,
                    Profile::Daw,
                    |ui, _kind, _rect| {
                        egui::ScrollArea::vertical()
                            .id_salt("dock_test_scroll")
                            .auto_shrink([false; 2])
                            .show(ui, |ui| {
                                for _ in 0..20 {
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(ui.available_width(), 24.0),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.label("单元格");
                                        },
                                    );
                                }
                            });
                    },
                );
            });
        h.run();

        let rows = |h: &egui_kittest::Harness<'_, ()>| -> Vec<(f32, f32)> {
            let mut out: Vec<(f32, f32)> = h
                .output()
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == "单元格" => {
                        Some((s.clip_rect.center().y, t.pos.y))
                    }
                    _ => None,
                })
                .collect();
            out.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
            out
        };
        // 每栏取最上方可见行作为该栏滚动位置探针。
        let first_rows = |pairs: Vec<(f32, f32)>| -> Vec<f32> {
            let mut columns: Vec<(f32, f32)> = Vec::new();
            for (cy, y) in pairs {
                if let Some(last) = columns.last_mut()
                    && (last.0 - cy).abs() < 1.0
                {
                    last.1 = last.1.min(y);
                } else {
                    columns.push((cy, y));
                }
            }
            columns.into_iter().map(|(_, y)| y).collect()
        };

        let before = first_rows(rows(&h));
        assert_eq!(before.len(), 3, "三栏应各渲染内容");

        h.hover_at(egui::pos2(170.0, 300.0));
        h.step();
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -240.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
        });
        for _ in 0..8 {
            h.step();
        }

        let after = first_rows(rows(&h));
        assert_eq!(after.len(), 3);
        let moved: Vec<f32> = before
            .iter()
            .zip(after.iter())
            .map(|(b, a)| b - a)
            .collect();
        assert!(moved[1] > 10.0, "中栏应滚动，实际位移 {moved:?}");
        assert!(
            moved[0].abs() < 0.5 && moved[2].abs() < 0.5,
            "邻栏不应随中栏滚动，位移 {moved:?}"
        );
    }

    /// 共用组件池：把左栏标签拖到右栏后左栏移除、右栏接管，双方不重复。
    #[test]
    fn tab_can_be_dragged_across_side_panels() {
        use egui_kittest::kittest::Queryable as _;

        struct SideState {
            left: RightPanelLayout,
            right: RightPanelLayout,
        }
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_step_dt(1.0 / 60.0)
            .with_size(egui::vec2(440.0, 240.0))
            .build_ui_state(
                |ui, st: &mut SideState| {
                    let left_rect =
                        egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(190.0, 230.0));
                    let right_rect =
                        egui::Rect::from_min_size(egui::pos2(240.0, 0.0), egui::vec2(190.0, 230.0));
                    show(
                        ui,
                        left_rect,
                        DockSide::Left,
                        &mut st.left,
                        &mut st.right,
                        Profile::Daw,
                        |_ui, _kind, _rect| {},
                    );
                    show(
                        ui,
                        right_rect,
                        DockSide::Right,
                        &mut st.right,
                        &mut st.left,
                        Profile::Daw,
                        |_ui, _kind, _rect| {},
                    );
                },
                SideState {
                    left: yinhe_editor_core::right_panel_layout::default_left_layout(),
                    right: RightPanelLayout::default(),
                },
            );
        h.run();
        let label = rust_i18n::t!(PanelKind::Layers.label_key()).to_string();
        let start = h
            .query_all_by_role_and_label(egui::Role::Tab, &label)
            .next()
            .expect("左栏应有图层面板标签")
            .rect()
            .center();
        let target = egui::pos2(300.0, 15.0);
        h.event(egui::Event::PointerMoved(start));
        h.event(egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        for i in 1..=8 {
            let t = i as f32 / 8.0;
            let pos = start + (target - start) * t;
            h.event(egui::Event::PointerMoved(pos));
            h.step();
        }
        h.event(egui::Event::PointerButton {
            pos: target,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        h.step();
        assert!(
            !h.state().left.contains(PanelKind::Layers),
            "拖走后左栏不应保留图层：{:?}",
            h.state().left
        );
        assert!(
            h.state().right.contains(PanelKind::Layers),
            "右栏应接管图层：{:?}",
            h.state().right
        );
        for kind in PanelKind::ALL {
            let n = usize::from(h.state().left.contains(kind))
                + usize::from(h.state().right.contains(kind));
            assert_eq!(n, 1, "面板 {kind:?} 应恰好出现一次");
        }

        // 再拖回左栏：应回到左栏，右栏移除，仍然不重复。
        h.step();
        let back_start = h
            .query_all_by_role_and_label(egui::Role::Tab, &label)
            .next()
            .expect("右栏应有拖动过去的图层标签")
            .rect()
            .center();
        let back_target = egui::pos2(60.0, 15.0);
        h.event(egui::Event::PointerMoved(back_start));
        h.event(egui::Event::PointerButton {
            pos: back_start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        for i in 1..=8 {
            let t = i as f32 / 8.0;
            let pos = back_start + (back_target - back_start) * t;
            h.event(egui::Event::PointerMoved(pos));
            h.step();
        }
        h.event(egui::Event::PointerButton {
            pos: back_target,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        h.step();
        assert!(
            h.state().left.contains(PanelKind::Layers),
            "拖回后左栏应有图层：{:?}",
            h.state().left
        );
        assert!(
            !h.state().right.contains(PanelKind::Layers),
            "拖回后右栏不应保留图层：{:?}",
            h.state().right
        );
        for kind in PanelKind::ALL {
            let n = usize::from(h.state().left.contains(kind))
                + usize::from(h.state().right.contains(kind));
            assert_eq!(n, 1, "来回拖后面板 {kind:?} 应恰好出现一次");
        }
    }

    #[test]
    fn reset_column_split_restores_default_weights() {
        let mut layout = RightPanelLayout {
            columns: vec![
                PanelColumn {
                    tabs: vec![PanelKind::Track],
                    active: 0,
                    height_weight: 2.5,
                },
                PanelColumn {
                    tabs: vec![PanelKind::Channel],
                    active: 0,
                    height_weight: 0.6,
                },
                PanelColumn::single(PanelKind::Summary),
            ],
        };
        assert!(reset_column_split(&mut layout, 0));
        assert_eq!(layout.columns[0].height_weight, 1.0);
        assert_eq!(layout.columns[1].height_weight, 1.0);
        assert_eq!(layout.columns[2].height_weight, 1.0);
        assert!(!reset_column_split(&mut layout, 0));
    }
}
