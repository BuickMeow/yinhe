use eframe::egui;

use crate::app::App;
use crate::input_focus::ViewFocus;
use yinhe_editor_core::profile::Cap;

pub mod chord;
pub mod content;
#[cfg(test)]
mod sel_hint;

/// `Panel::right` 占位：扣出右栏区域并返回其矩形（含岛间 gap 与右缘 8px 留白）。
/// 必须在 dock 之前调用，保证右栏占整条、dock 只在左区（见回归测试）。
pub(in crate::app) fn show_right_panel_placeholder(ui: &mut egui::Ui, total_w: f32) -> egui::Rect {
    egui::Panel::right("right_panel_area")
        .exact_size(total_w)
        .resizable(false)
        .show_separator_line(false)
        .frame(egui::Frame::NONE)
        .show(ui, |_| {})
        .response
        .rect
}

/// `Panel::left` 占位：扣出左栏区域并返回其矩形（含左缘 8px 留白与岛间 gap）。
pub(in crate::app) fn show_left_panel_placeholder(ui: &mut egui::Ui, total_w: f32) -> egui::Rect {
    egui::Panel::left("left_panel_area")
        .exact_size(total_w)
        .resizable(false)
        .show_separator_line(false)
        .frame(egui::Frame::NONE)
        .show(ui, |_| {})
        .response
        .rect
}

/// 主内容区（AR/PR/MIX 岛）矩形：左右外缘留白 8px；左/右栏打开时对应外缘直接接到栏 gap。
pub(in crate::app) fn main_remaining_rect(
    workspace: egui::Rect,
    left_panel_open: bool,
    right_panel_open: bool,
) -> egui::Rect {
    let pad = crate::theme::WINDOW_EDGE_PAD;
    let left = if left_panel_open {
        workspace.min.x
    } else {
        workspace.min.x + pad
    };
    let right = if right_panel_open {
        workspace.max.x
    } else {
        workspace.max.x - pad
    };
    egui::Rect::from_min_max(
        egui::pos2(left, workspace.min.y),
        egui::pos2(right, workspace.max.y),
    )
}

/// Layout geometry computed once per frame, shared by arrangement and pianoroll.
pub(in crate::app) struct LayoutInfo {
    /// 中央内容区减去岛间距后的可绘制矩形（AR/PR/MIX 岛的内缘）。
    pub remaining: egui::Rect,
    /// 岛间距外的完整工作区（含 AR/PR 与右栏之间的 gap）。
    pub workspace_rect: egui::Rect,
    /// 各视图岛的矩形；不可见时为 [`egui::Rect::NOTHING`]。
    pub arr_rect: egui::Rect,
    pub piano_rect: egui::Rect,
    pub mixer_rect: egui::Rect,
    /// 右栏完整矩形（含左侧岛间 gap 与右缘留白；从快捷操作栏下沿到底栏上沿，dock 不截断它）。
    /// 右栏未打开时为 [`egui::Rect::NOTHING`]。
    pub right_panel_rect: egui::Rect,
    /// 左栏完整矩形（含左缘留白与右侧岛间 gap）。左栏未打开时为 [`egui::Rect::NOTHING`]。
    pub left_panel_rect: egui::Rect,
    /// 岛内容布局矩形：显示/收起滑动时保持完整内容高度，由对应槽位裁切，
    /// 避免内部底栏随高度收缩移出边界；稳定状态等于对应岛矩形。
    pub arr_content_rect: egui::Rect,
    pub piano_content_rect: egui::Rect,
    pub mixer_content_rect: egui::Rect,
    /// 动画期间可达的最大内容矩形（用于 PR 纹理容量一次准备、避免逐帧重建）。
    pub piano_capacity_rect: egui::Rect,
}

/// AR/PR/MIX 岛显示切换（展开/收回）的过渡状态 key。
const ISLAND_LAYOUT_ANIM_ID: &str = "main_island_layout_anim";

#[derive(Clone, Copy)]
struct IslandLayoutAnim {
    flags: (bool, bool, bool),
    heights: [f32; 3],
    gaps: [f32; 2],
    from_heights: [f32; 3],
    from_gaps: [f32; 2],
    from_present: [bool; 3],
    /// 各岛内容布局高度：自身显示/收起时保持完整高度，稳定态跟随槽位高度。
    content_heights: [f32; 3],
    start: f64,
    active: bool,
}

#[cfg(test)]
pub(crate) struct TestIslandFrame {
    pub piano_content_rect: egui::Rect,
    pub capacity_rect: egui::Rect,
    pub heights: [f32; 3],
    pub gaps: [f32; 2],
}

#[cfg(test)]
pub(crate) fn test_island_target_heights(
    total_h: f32,
    flags: (bool, bool, bool),
    arr_split: f32,
    mixer: f32,
) -> ([f32; 3], [f32; 2]) {
    let h = stack_heights(total_h, flags.0, flags.1, flags.2, arr_split, mixer);
    let gap = crate::theme::ISLAND_GAP;
    let gaps = [
        if flags.0 && (flags.1 || flags.2) {
            gap
        } else {
            0.0
        },
        if flags.1 && flags.2 { gap } else { 0.0 },
    ];
    ([h.arr, h.piano, h.mixer], gaps)
}

#[cfg(test)]
pub(crate) fn test_island_transition_frame(
    remaining: egui::Rect,
    from_heights: [f32; 3],
    from_gaps: [f32; 2],
    to_flags: (bool, bool, bool),
    arr_split: f32,
    mixer: f32,
    t: f32,
) -> TestIslandFrame {
    let (to_heights, to_gaps) =
        test_island_target_heights(remaining.height(), to_flags, arr_split, mixer);
    let eased = egui::emath::easing::cubic_out(t.clamp(0.0, 1.0));
    let heights = [
        egui::lerp(from_heights[0]..=to_heights[0], eased),
        egui::lerp(from_heights[1]..=to_heights[1], eased),
        egui::lerp(from_heights[2]..=to_heights[2], eased),
    ];
    let gaps = [
        egui::lerp(from_gaps[0]..=to_gaps[0], eased),
        egui::lerp(from_gaps[1]..=to_gaps[1], eased),
    ];
    let current_slots = island_rects(remaining, heights, gaps);
    let content_rects = island_content_rects(current_slots, heights, [false; 3]);
    let target_slots = island_rects(remaining, to_heights, to_gaps);
    let target_content = island_content_rects(target_slots, to_heights, [false; 3]);
    let from_piano_slot = island_rects(remaining, from_heights, from_gaps)[1];
    let active = t < 1.0;
    let capacity_rect = union_positive_rects(
        [
            Some(content_rects[1]),
            Some(target_content[1]),
            (active && from_piano_slot.is_positive()).then_some(from_piano_slot),
        ]
        .into_iter()
        .flatten(),
    );
    TestIslandFrame {
        piano_content_rect: content_rects[1],
        capacity_rect,
        heights,
        gaps,
    }
}

fn lerp_f32_slice<const N: usize>(from: [f32; N], to: [f32; N], t: f32) -> [f32; N] {
    std::array::from_fn(|i| egui::lerp(from[i]..=to[i], t))
}

/// 按 [AR, PR, MIX] 高度与两个间隙（AR 后、PR 后）堆叠出岛矩形。
/// 高度为 0 的岛不占矩形（返回 `Rect::NOTHING`），空闲高度留在下方与旧布局一致。
fn island_rects(remaining: egui::Rect, heights: [f32; 3], gaps: [f32; 2]) -> [egui::Rect; 3] {
    let x0 = remaining.min.x;
    let x1 = remaining.max.x;
    let mut y = remaining.min.y;
    let mut out = [egui::Rect::NOTHING; 3];
    for (i, &h) in heights.iter().enumerate() {
        if h > 0.0 {
            let top = y.min(remaining.max.y);
            let bottom = (y + h).min(remaining.max.y).max(top);
            if bottom > top {
                out[i] = egui::Rect::from_min_max(egui::pos2(x0, top), egui::pos2(x1, bottom));
            }
        }
        y += h;
        if let Some(&gap) = gaps.get(i) {
            y += gap;
        }
    }
    out
}

/// 计算岛内容布局矩形：自身显示/收起时内容保持完整高度，只由槽位裁剪。
/// AR 顶部对齐窗口顶边，按底边滑动；PR/MIX 顶部对齐槽位顶边。
fn island_content_rects(
    slots: [egui::Rect; 3],
    content_heights: [f32; 3],
    sliding: [bool; 3],
) -> [egui::Rect; 3] {
    std::array::from_fn(|i| {
        let slot = slots[i];
        if !slot.is_positive() {
            return egui::Rect::NOTHING;
        }
        if sliding[i] && content_heights[i] > 0.0 {
            let h = content_heights[i];
            let y = if i == 0 { slot.max.y - h } else { slot.min.y };
            egui::Rect::from_min_size(egui::pos2(slot.min.x, y), egui::vec2(slot.width(), h))
        } else {
            slot
        }
    })
}

/// 动画容量矩形：合并当前、目标与起始槽位（只取有效矩形）。
/// 高度/间隙线性插值时当前槽位始终位于起始与目标矩形凸包内，因此合并
/// 起始与目标即可覆盖整个动画，只在动画开始/结束后各准备一次容量。
fn union_positive_rects(rects: impl IntoIterator<Item = egui::Rect>) -> egui::Rect {
    let mut out = egui::Rect::NOTHING;
    for rect in rects {
        if rect.is_positive() {
            out = if out.is_positive() {
                out.union(rect)
            } else {
                rect
            };
        }
    }
    out
}

/// 取消岛显示/收回过渡（手动拖拽分割线时立即交给跟手布局）。
pub(in crate::app) fn cancel_island_show_anim(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove::<IslandLayoutAnim>(egui::Id::unique(ISLAND_LAYOUT_ANIM_ID)));
}

/// 底部面板自上而下的高度分配结果。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::app) struct IslandHeights {
    pub arr: f32,
    pub piano: f32,
    pub mixer: f32,
}

/// 按视图组合分配高度（纯函数，便于单测）。
///
/// `mixer` 是已经决定（自动或用户拖拽）的混音台高度，仍会在这里 clamp；
/// 顺序：先定混音台，再按 `arr_split`（AR 高度比例，沿用旧配置语义）定 AR，
/// 钢琴卷帘吃剩余空间。
pub(in crate::app) fn stack_heights(
    total_h: f32,
    has_arr: bool,
    has_piano: bool,
    has_mixer: bool,
    arr_split: f32,
    mixer: f32,
) -> IslandHeights {
    let gap = crate::theme::ISLAND_GAP;
    let min = crate::theme::MIN_ARR_HEIGHT;
    let bottom_gap = if has_piano && has_mixer { gap } else { 0.0 };
    let arr_gap = if has_arr && (has_piano || has_mixer) {
        gap
    } else {
        0.0
    };
    let panel_space = (total_h - bottom_gap - arr_gap).max(0.0);

    // 1. 混音台：至少 MIN_ARR_HEIGHT，且给其它面板留出最小高度。
    let mixer_h = if has_mixer {
        let other_min = if has_arr { min } else { 0.0 } + if has_piano { min } else { 0.0 };
        let max_mixer = (panel_space - other_min).max(min);
        mixer.clamp(min, max_mixer).min(panel_space.max(min))
    } else {
        0.0
    };

    // 2. AR：`arr_split` 是 AR 的高度比例（与旧配置一致：0.3 = AR 占 30%）。
    //    有钢琴卷帘时给它留出最小高度；没有钢琴卷帘时 AR 吃剩余空间。
    let after_mixer = (panel_space - mixer_h).max(0.0);
    let arr_h = if has_arr {
        if has_piano {
            let cap = (after_mixer - min).max(min);
            (total_h * arr_split).clamp(min, cap)
        } else {
            after_mixer.max(min)
        }
    } else {
        0.0
    };

    // 3. 钢琴卷帘吃剩余空间（没有 AR 时含 AR 那份）。
    let piano_h = if has_piano {
        (panel_space - mixer_h - arr_h).max(0.0)
    } else {
        0.0
    };

    IslandHeights {
        arr: arr_h,
        piano: piano_h,
        mixer: mixer_h,
    }
}

const LEFT_PANEL_ANIM_ID: &str = "left_panel_slide_anim";
const RIGHT_PANEL_ANIM_ID: &str = "right_panel_slide_anim";

/// 侧栏展开/收起进度（0..=1，180ms 可打断）。占位与内容绘制共用同一进度。
pub(in crate::app) fn panel_slide_progress(ctx: &egui::Context, anim_id: &str, open: bool) -> f32 {
    crate::ui_kit::animation::animate_f32(
        ctx,
        egui::Id::unique(anim_id),
        if open { 1.0 } else { 0.0 },
        crate::ui_kit::animation::duration::PANEL,
        true,
    )
}

/// 侧栏实际占用宽度：关闭态主内容外缘留白保持 8px，展开到全目标宽。
/// 只缩放占用宽度，不改 `*_panel_width`，手动拖分割条仍直接写目标宽。
pub(in crate::app) fn panel_slide_width(total: f32, t: f32) -> f32 {
    let edge = crate::theme::WINDOW_EDGE_PAD;
    edge + (total - edge).max(0.0) * t.clamp(0.0, 1.0)
}

impl App {
    /// 右栏总宽（= 属性栏岛宽 + 岛间 gap + 右缘留白）；始终按保存宽度计算，
    /// 打开/关闭动画只缩放实际占用宽度，不修改该值。
    ///
    /// 宽度 clamp 的唯一来源：布局（`right_panel_placeholder`）与右栏拖拽共用，
    /// 避免两处 clamp 基准不一致（Dock/主内容依赖这里扣出的宽度）。
    pub(in crate::app) fn right_panel_total_width(&mut self, avail_w: f32) -> f32 {
        // 占位宽 = 岛间 gap + 右栏岛宽 + 窗口右缘留白；岛本身保持 right_panel_width。
        let pad = crate::theme::ISLAND_GAP + crate::theme::WINDOW_EDGE_PAD;
        let min_total = crate::theme::RIGHT_PANEL_MIN_WIDTH + pad;
        let max_w = (avail_w - 60.0).max(min_total);
        let pw = (self.layout.right_panel_width + pad).clamp(min_total, max_w);
        self.layout.right_panel_width = (pw - pad).max(crate::theme::RIGHT_PANEL_MIN_WIDTH);
        pw
    }

    /// 右栏布局占位：只做可用区扣减（不绘制内容），必须在 dock 之前调用。
    /// `Panel::right` 占满右侧整条，之后 show 的底栏只能占左区，主内容也在左区；
    /// 内容仍由 `right_panel::show` 按返回的同一 rect 手绘（拖拽/持久化不变）。
    pub(in crate::app) fn right_panel_placeholder(&mut self, ui: &mut egui::Ui) -> egui::Rect {
        let open = self.layout.right_tab.is_some();
        let total_w = self.right_panel_total_width(ui.available_width());
        let t = panel_slide_progress(ui.ctx(), RIGHT_PANEL_ANIM_ID, open);
        if !open && t <= 0.0 {
            return egui::Rect::NOTHING;
        }
        show_right_panel_placeholder(ui, panel_slide_width(total_w, t))
    }

    /// 左栏总宽（= 左栏岛宽 + 岛间 gap + 左缘留白）；始终按保存宽度计算。
    pub(in crate::app) fn left_panel_total_width(&mut self, avail_w: f32) -> f32 {
        let pad = crate::theme::ISLAND_GAP + crate::theme::WINDOW_EDGE_PAD;
        let min_total = crate::theme::RIGHT_PANEL_MIN_WIDTH + pad;
        let max_w = (avail_w * 0.45).max(min_total);
        let pw = (self.layout.left_panel_width + pad).clamp(min_total, max_w);
        self.layout.left_panel_width = (pw - pad).max(crate::theme::RIGHT_PANEL_MIN_WIDTH);
        pw
    }

    /// 左栏布局占位：只做可用区扣减（不绘制内容），必须在 dock 之前调用。
    pub(in crate::app) fn left_panel_placeholder(&mut self, ui: &mut egui::Ui) -> egui::Rect {
        let open = self.layout.left_panel_open;
        let total_w = self.left_panel_total_width(ui.available_width());
        let t = panel_slide_progress(ui.ctx(), LEFT_PANEL_ANIM_ID, open);
        if !open && t <= 0.0 {
            return egui::Rect::NOTHING;
        }
        show_left_panel_placeholder(ui, panel_slide_width(total_w, t))
    }

    /// 主内容区几何。`left_panel_rect` / `right_panel_rect` 由占位函数返回，
    /// `ui` 的可用区已扣除左右栏与 dock，因此这里不再重复扣减。
    pub(in crate::app) fn compute_layout(
        &mut self,
        ui: &mut egui::Ui,
        left_panel_rect: egui::Rect,
        right_panel_rect: egui::Rect,
    ) -> LayoutInfo {
        let workspace_rect = ui.available_rect_before_wrap();
        // 顶部/底部与 Transport Bar / Mode Bar 贴齐；左右外缘留白看齐 playback bar
        // （WINDOW_EDGE_PAD）。右栏打开时，Panel::right 已扣掉「gap + 岛宽 + 右缘留白」，
        // workspace 右缘就是右栏岛左侧 gap 的起点，所以主视图直接吃满到 workspace 右缘。
        let left_open = left_panel_rect.is_positive();
        let right_open = right_panel_rect.is_positive();
        let remaining = main_remaining_rect(workspace_rect, left_open, right_open);

        let has_doc = self.docs.workspace_mut().active_doc.is_some();
        // 三个视图各自独立开关；底部面板自上而下：钢琴卷帘、混音台。
        let has_arr = has_doc && self.layout.show_arrange;
        let has_piano = has_doc && self.layout.show_pianoroll_in_arrange;
        let has_mixer = has_doc && self.cap(Cap::MixerView) && self.layout.show_mixer_panel;

        // 混音台高度：默认随通道数自动扩展（可拖拽转为手动）。
        if has_mixer && self.layout.mix_height_auto {
            self.layout.mix_height = crate::mix::auto_panel_height();
        }

        let heights = stack_heights(
            remaining.height(),
            has_arr,
            has_piano,
            has_mixer,
            self.layout.arr_split,
            self.layout.mix_height,
        );
        // 回写 clamp 后的混音台高度，保证下一帧拖拽基准一致。
        if has_mixer {
            self.layout.mix_height = heights.mixer;
        }

        let gap = crate::theme::ISLAND_GAP;
        let target_heights = [heights.arr, heights.piano, heights.mixer];
        let target_gaps = [
            if has_arr && (has_piano || has_mixer) {
                gap
            } else {
                0.0
            },
            if has_piano && has_mixer { gap } else { 0.0 },
        ];
        let target_flags = (has_arr, has_piano, has_mixer);
        let target_present = [has_arr, has_piano, has_mixer];
        let state_id = egui::Id::unique(ISLAND_LAYOUT_ANIM_ID);
        let now = ui.ctx().input(|i| i.time);
        let pred = ui.ctx().input(|i| i.predicted_dt) as f64 * 0.5;
        let now_eff = now + pred;
        let duration = crate::ui_kit::animation::duration::PANEL as f64;
        let (display_heights, display_gaps, content_heights, sliding, animating, from_piano_slot) =
            ui.ctx().data_mut(|d| {
                let mut state =
                    d.get_temp::<IslandLayoutAnim>(state_id)
                        .unwrap_or(IslandLayoutAnim {
                            flags: target_flags,
                            heights: target_heights,
                            gaps: target_gaps,
                            from_heights: target_heights,
                            from_gaps: target_gaps,
                            from_present: target_present,
                            content_heights: target_heights,
                            start: now_eff,
                            active: false,
                        });
                if state.flags != target_flags {
                    let prev_present = [state.flags.0, state.flags.1, state.flags.2];
                    state.from_heights = state.heights;
                    state.from_gaps = state.gaps;
                    state.from_present = prev_present;
                    state.flags = target_flags;
                    state.start = now_eff;
                    state.active = true;
                    for i in 0..3 {
                        if prev_present[i] != target_present[i] {
                            if target_present[i] {
                                if state.content_heights[i] <= 0.0 {
                                    state.content_heights[i] = target_heights[i];
                                }
                            } else if state.content_heights[i] <= 0.0 {
                                state.content_heights[i] = state.from_heights[i];
                            }
                        }
                    }
                }
                if state.active {
                    let t = ((now_eff - state.start) / duration).clamp(0.0, 1.0) as f32;
                    let eased = egui::emath::easing::cubic_out(t);
                    state.heights = lerp_f32_slice(state.from_heights, target_heights, eased);
                    state.gaps = lerp_f32_slice(state.from_gaps, target_gaps, eased);
                    if t >= 1.0 {
                        state.heights = target_heights;
                        state.gaps = target_gaps;
                        state.active = false;
                    }
                } else {
                    state.heights = target_heights;
                    state.gaps = target_gaps;
                }
                let mut sliding = [false; 3];
                let mut content_heights = [0.0f32; 3];
                for i in 0..3 {
                    sliding[i] = state.active && state.from_present[i] != target_present[i];
                    if sliding[i] {
                        if state.content_heights[i] <= 0.0 {
                            state.content_heights[i] = state.heights[i];
                        }
                        content_heights[i] = state.content_heights[i];
                    } else {
                        state.content_heights[i] = state.heights[i];
                        content_heights[i] = state.heights[i];
                    }
                }
                if !state.active {
                    state.from_present = target_present;
                }
                let from_piano_slot = state
                    .active
                    .then(|| island_rects(remaining, state.from_heights, state.from_gaps)[1]);
                let out = (
                    state.heights,
                    state.gaps,
                    content_heights,
                    sliding,
                    state.active,
                    from_piano_slot,
                );
                d.insert_temp(state_id, state);
                out
            });
        if animating {
            ui.ctx().request_repaint();
        }
        let [arr_rect, piano_rect, mixer_rect] =
            island_rects(remaining, display_heights, display_gaps);
        let slots = [arr_rect, piano_rect, mixer_rect];
        let content_rects = island_content_rects(slots, content_heights, sliding);
        let target_slots = island_rects(remaining, target_heights, target_gaps);
        let target_content = island_content_rects(target_slots, target_heights, [false; 3]);
        // 动画中同时覆盖当前、起始槽位与目标槽位：AR 收起与反向展开都只在
        // 动画开始和结束后各准备一次容量，不逐帧重建目标。
        let piano_capacity_rect = union_positive_rects(
            [
                Some(content_rects[1]),
                Some(target_content[1]),
                from_piano_slot,
            ]
            .into_iter()
            .flatten(),
        );

        LayoutInfo {
            remaining,
            workspace_rect,
            arr_rect,
            piano_rect,
            mixer_rect,
            right_panel_rect,
            left_panel_rect,
            arr_content_rect: content_rects[0],
            piano_content_rect: content_rects[1],
            mixer_content_rect: content_rects[2],
            piano_capacity_rect,
        }
    }

    /// 维护聚焦视图：记录最近一次鼠标按下（"最近点过哪里"）所在的视图；
    /// 焦点视图不可见时切到可见的那个；没有任何可见编辑器时为 `None`。
    /// 键盘、原生菜单、工具栏与右键菜单共用该目标。
    pub(in crate::app) fn update_view_focus(&mut self, ui: &egui::Ui, layout: &LayoutInfo) {
        let has_doc = self.docs.workspace_mut().active_doc.is_some();
        let has_arr = has_doc && self.layout.show_arrange;
        let has_piano = has_doc && self.layout.show_pianoroll_in_arrange;
        if !has_doc {
            self.view_focus = ViewFocus::None;
            self.automation_focus = None;
            return;
        }
        // 仅在按下的那一帧读取按下位置：指针移动/拖拽不会漂移焦点。
        let press_pos = ui.input(|i| {
            if i.pointer.any_pressed() {
                i.pointer.press_origin()
            } else {
                None
            }
        });
        // 按下落在弹窗/浮层（Foreground/Tooltip）上时不算"点击了落点视图"：
        // 该点击由浮层消费。若仍按坐标切换焦点，下拉菜单（通常覆盖在 AR 上方）
        // 里的选择会误把焦点切到 AR（如量化档位写进错误视图）。
        let press_pos =
            press_pos.filter(|&pos| !crate::view_interaction::overlay_at(ui.ctx(), pos));
        let press_pos =
            press_pos.filter(|_| !crate::view_interaction::popup_blocks_pointer(ui.ctx()));
        if let Some(pos) = press_pos {
            if has_piano && layout.piano_rect.contains(pos) {
                self.view_focus = ViewFocus::Pianoroll;
                self.automation_focus = None;
            } else if has_arr && layout.arr_rect.contains(pos) {
                self.view_focus = ViewFocus::Arrange;
                self.automation_focus = None;
            }
            // 按下工具栏/播放栏/菜单等区域不改变编辑器焦点，保留现有选区与目标。
        }
        match self.view_focus {
            ViewFocus::Automation => {
                let host_visible = match &self.automation_focus {
                    Some(crate::input_focus::AutomationFocus::Pr { .. }) => has_piano,
                    Some(crate::input_focus::AutomationFocus::Ar { .. }) => has_arr,
                    None => false,
                };
                if !host_visible {
                    self.view_focus = if has_piano {
                        ViewFocus::Pianoroll
                    } else if has_arr {
                        ViewFocus::Arrange
                    } else {
                        ViewFocus::None
                    };
                    self.automation_focus = None;
                }
            }
            focus => {
                self.view_focus = resolve_view_focus(
                    focus,
                    None,
                    layout.arr_rect,
                    layout.piano_rect,
                    has_arr,
                    has_piano,
                );
                if self.view_focus != focus {
                    self.automation_focus = None;
                }
            }
        }
    }
}

/// 聚焦视图决策（纯函数，便于测试）：
/// 最近一次按下在可见视图内 → 该视图；否则保持当前焦点；焦点视图不可见 → 切到可见视图，
/// 都不可见则 `None`（绝不默认落到另一个视图）。
pub(in crate::app) fn resolve_view_focus(
    current: ViewFocus,
    press_pos: Option<egui::Pos2>,
    arr_rect: egui::Rect,
    pr_rect: egui::Rect,
    has_arr: bool,
    has_piano: bool,
) -> ViewFocus {
    if let Some(pos) = press_pos {
        if has_piano && pr_rect.contains(pos) {
            return ViewFocus::Pianoroll;
        }
        if has_arr && arr_rect.contains(pos) {
            return ViewFocus::Arrange;
        }
    }
    match current {
        ViewFocus::Arrange if !has_arr => {
            if has_piano {
                ViewFocus::Pianoroll
            } else {
                ViewFocus::None
            }
        }
        ViewFocus::Pianoroll if !has_piano => {
            if has_arr {
                ViewFocus::Arrange
            } else {
                ViewFocus::None
            }
        }
        _ => current,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 聚焦视图决策：最近按下所在视图优先；焦点不可见时自动切换；MIX 下保持。
    #[test]
    fn view_focus_resolution() {
        let arr = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 300.0));
        let pr = egui::Rect::from_min_max(egui::pos2(0.0, 300.0), egui::pos2(800.0, 600.0));
        let in_arr = Some(egui::pos2(400.0, 150.0));
        let in_pr = Some(egui::pos2(400.0, 450.0));
        let outside = Some(egui::pos2(900.0, 100.0));

        // 指针在 PR / AR 内 → 对应视图
        assert_eq!(
            resolve_view_focus(ViewFocus::Arrange, in_pr, arr, pr, true, true),
            ViewFocus::Pianoroll
        );
        assert_eq!(
            resolve_view_focus(ViewFocus::Pianoroll, in_arr, arr, pr, true, true),
            ViewFocus::Arrange
        );
        // 指针在外 / 无指针 → 保持
        assert_eq!(
            resolve_view_focus(ViewFocus::Arrange, outside, arr, pr, true, true),
            ViewFocus::Arrange
        );
        assert_eq!(
            resolve_view_focus(ViewFocus::Pianoroll, None, arr, pr, true, true),
            ViewFocus::Pianoroll
        );
        // 焦点视图不可见 → 切到可见视图
        assert_eq!(
            resolve_view_focus(ViewFocus::Arrange, None, arr, pr, false, true),
            ViewFocus::Pianoroll
        );
        assert_eq!(
            resolve_view_focus(ViewFocus::Pianoroll, None, arr, pr, true, false),
            ViewFocus::Arrange
        );
        // 都不可见（仅 MIX / 无编辑器）→ 无有效目标，不默认回落
        assert_eq!(
            resolve_view_focus(ViewFocus::Pianoroll, in_pr, arr, pr, false, false),
            ViewFocus::None
        );
        assert_eq!(
            resolve_view_focus(ViewFocus::None, None, arr, pr, true, true),
            ViewFocus::None,
            "从未点击过编辑器时不得默认落到 AR/PR"
        );
        // 指针落在不可见视图区域内 → 忽略，保持原有焦点
        assert_eq!(
            resolve_view_focus(ViewFocus::Arrange, in_pr, arr, pr, true, false),
            ViewFocus::Arrange
        );
        // 按下可见视图 → 切到该视图
        assert_eq!(
            resolve_view_focus(ViewFocus::None, in_pr, arr, pr, true, true),
            ViewFocus::Pianoroll
        );
        assert_eq!(
            resolve_view_focus(ViewFocus::None, in_arr, arr, pr, true, true),
            ViewFocus::Arrange
        );
    }

    /// 回归：右栏占位（Panel::right）先于 dock（Panel::bottom）时，
    /// 右栏占整条高度、dock 只占右栏左侧（与 PR 同规则）。
    #[test]
    fn right_panel_priority_over_bottom_dock() {
        let ctx = egui::Context::default();
        let mut right_rect = egui::Rect::NOTHING;
        let mut dock_rect = egui::Rect::NOTHING;
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 700.0),
                )),
                ..Default::default()
            },
            |ui| {
                right_rect = show_right_panel_placeholder(ui, 300.0);
                dock_rect = egui::Panel::bottom("bottom_dock")
                    .exact_size(150.0)
                    .show(ui, |_| {})
                    .response
                    .rect;
            },
        );
        output.drop_without_applying_deltas();
        assert!(
            dock_rect.max.x <= right_rect.min.x + 0.5,
            "dock 应止于右栏左缘: dock={dock_rect:?} right={right_rect:?}"
        );
        assert!(
            right_rect.height() >= 690.0,
            "右栏应占整条高度（dock 不截断）: right={right_rect:?}"
        );
    }

    /// 主视图/右栏岛的外缘留白必须与 playback bar 一致（8px），
    /// 主视图与右栏岛之间仍是 4px gap。
    #[test]
    fn main_and_right_panel_outer_padding_matches_playback_bar() {
        let edge = crate::theme::WINDOW_EDGE_PAD;
        let gap = crate::theme::ISLAND_GAP;
        let w = 1200.0;
        let full = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, 700.0));

        // 无右栏：主视图左右各 8px。
        let no_panel = main_remaining_rect(full, false, false);
        assert!((no_panel.min.x - edge).abs() < 0.01);
        assert!((full.max.x - no_panel.max.x - edge).abs() < 0.01);

        // 有右栏：Panel::right 扣掉 gap + 岛宽 + 右缘留白；岛左右外缘都是 8px。
        let right_island_w = 300.0;
        let panel_total = right_island_w + gap + edge;
        let workspace_after_panel =
            egui::Rect::from_min_max(full.min, egui::pos2(w - panel_total, full.max.y));
        let main = main_remaining_rect(workspace_after_panel, false, true);
        let panel_full =
            egui::Rect::from_min_max(egui::pos2(w - panel_total, 0.0), egui::pos2(w, 700.0));
        let right_island = egui::Rect::from_min_max(
            egui::pos2(panel_full.min.x + gap, panel_full.min.y),
            egui::pos2(panel_full.max.x - edge, panel_full.max.y),
        );
        assert!(
            (main.min.x - edge).abs() < 0.01,
            "主视图左缘应留 8px: {main:?}"
        );
        assert!(
            (right_island.min.x - main.max.x - gap).abs() < 0.01,
            "主视图与右栏岛之间应是 4px gap: main={main:?} right={right_island:?}"
        );
        assert!(
            (panel_full.max.x - right_island.max.x - edge).abs() < 0.01,
            "右栏岛右缘应留 8px: {right_island:?}"
        );
        assert!(
            (right_island.width() - right_island_w).abs() < 0.01,
            "右栏岛宽应保持 right_panel_width: {right_island:?}"
        );
    }

    /// 岛显示切换的堆叠布局：AR/PR 高度与间隙插值后总和不变，不互相重叠。
    #[test]
    fn island_rects_interpolate_without_overlap() {
        let remaining = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let full = island_rects(remaining, [180.0, 262.0, 150.0], [4.0, 4.0]);
        assert_eq!(full[0].max.y, 180.0);
        assert_eq!(full[1].min.y, 184.0);
        assert_eq!(full[1].max.y, 446.0);
        assert_eq!(full[2].min.y, 450.0);
        assert_eq!(full[2].max.y, 600.0);
        // PR 收起到 0（AR 吃掉空间）过程中的中间帧：矩形不重叠且贴底不变。
        let mid = island_rects(remaining, [313.0, 131.0, 150.0], [4.0, 2.0]);
        assert!(!mid[0].intersects(mid[1]));
        assert!(!mid[1].intersects(mid[2]));
        assert_eq!(mid[2].max.y, 600.0);
        let hidden = island_rects(remaining, [446.0, 0.0, 150.0], [4.0, 0.0]);
        assert!(!hidden[1].is_positive());
        assert_eq!(hidden[2].min.y, 450.0);
    }

    /// AR 收起时内容保持完整高度、底栏贴住动画槽位底边并被裁剪，不得越界后突失。
    #[test]
    fn collapsing_ar_content_stays_inside_slot() {
        let remaining = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let slots = island_rects(remaining, [100.0, 316.0, 176.0], [4.0, 4.0]);
        let content = island_content_rects(slots, [200.0, 316.0, 176.0], [true, false, false]);
        assert_eq!(content[0].height(), 200.0);
        assert_eq!(content[0].max.y, slots[0].max.y);
        assert!(content[0].min.y < slots[0].min.y);
        let tiny = island_rects(remaining, [4.0, 412.0, 176.0], [4.0, 4.0]);
        let content_tiny = island_content_rects(tiny, [200.0, 412.0, 176.0], [true, false, false]);
        assert_eq!(content_tiny[0].height(), 200.0);
        assert_eq!(content_tiny[0].max.y, tiny[0].max.y);
    }

    /// 侧栏展开动画占用宽度：关闭态保持主视图外缘 8px 留白，展开态吃满目标宽。
    #[test]
    fn panel_slide_width_matches_closed_and_open_geometry() {
        let total = 312.0;
        let edge = crate::theme::WINDOW_EDGE_PAD;
        assert!((panel_slide_width(total, 0.0) - edge).abs() < 0.01);
        assert!((panel_slide_width(total, 1.0) - total).abs() < 0.01);
        let mid = panel_slide_width(total, 0.5);
        assert!(mid > edge && mid < total);
        assert!((mid - (edge + (total - edge) * 0.5)).abs() < 0.01);
    }

    /// 三块视图全开：矩形互不重叠、高度为正，AR 不低于 MIN_ARR_HEIGHT。
    /// `arr_split` 仍是 AR 的高度比例（0.3 → AR 占 30%）。
    #[test]
    fn three_views_stack_without_overlap() {
        let h = stack_heights(600.0, true, true, true, 0.3, 200.0);
        assert!((h.arr - 180.0).abs() < 0.01, "AR 应占 30%: {h:?}");
        assert!(h.arr >= crate::theme::MIN_ARR_HEIGHT, "AR 太矮: {h:?}");
        assert!(h.piano > 0.0, "钢琴卷帘应可见: {h:?}");
        assert!(h.mixer > 0.0, "混音台应可见: {h:?}");

        let gap = crate::theme::ISLAND_GAP;
        let arr = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, h.arr));
        let pr =
            egui::Rect::from_min_size(egui::pos2(0.0, arr.max.y + gap), egui::vec2(800.0, h.piano));
        let mix =
            egui::Rect::from_min_size(egui::pos2(0.0, pr.max.y + gap), egui::vec2(800.0, h.mixer));
        assert!(!arr.intersects(pr), "AR 与 PR 重叠: {arr:?} / {pr:?}");
        assert!(!pr.intersects(mix), "PR 与 MIX 重叠: {pr:?} / {mix:?}");
        assert!((mix.max.y - 600.0).abs() < 0.01, "底部应吃满整高: {mix:?}");
    }

    /// 只有 AR：吃满整高；只有 PR + MIX：AR 为 0，PR 在上、MIX 在下。
    #[test]
    fn single_and_bottom_only_stacks() {
        let h = stack_heights(600.0, true, false, false, 0.3, 200.0);
        assert_eq!(h.arr, 600.0);
        assert_eq!(h.piano, 0.0);
        assert_eq!(h.mixer, 0.0);

        let h = stack_heights(600.0, false, true, true, 0.3, 200.0);
        assert_eq!(h.arr, 0.0);
        assert!(h.piano > 0.0 && h.mixer > 0.0);
        assert!(
            (h.piano + h.mixer + crate::theme::ISLAND_GAP - 600.0).abs() < 0.01,
            "PR + MIX + gap 应吃满整高: {h:?}"
        );
    }
    /// 动画容量矩形：AR 收起/反向展开期间合并起始与目标槽位，整段动画尺寸稳定。
    #[test]
    fn piano_capacity_rect_covers_collapse_and_expand_animation() {
        let remaining = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 300.0));
        let expanded = island_rects(remaining, [90.0, 206.0, 0.0], [4.0, 0.0])[1];
        let collapsed = island_rects(remaining, [0.0, 300.0, 0.0], [0.0, 0.0])[1];
        // 收起：从展开槽位到收起槽位，容量并集始终等于较大的收起槽位。
        let cap = union_positive_rects([expanded, collapsed]);
        assert!((cap.min.y - 0.0).abs() < 0.01);
        assert!((cap.max.y - 300.0).abs() < 0.01);
        // 中途任意插值槽位都落在该容量内部。
        let mid = island_rects(remaining, [40.0, 256.0, 0.0], [1.0, 0.0])[1];
        assert!(cap.contains_rect(mid));
        // 反向展开：从收起槽位到展开槽位，同一个并集覆盖整段动画。
        let cap_expand = union_positive_rects([collapsed, expanded, mid]);
        assert!((cap_expand.height() - 300.0).abs() < 0.01);
    }
}
