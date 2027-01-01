//! AM 力度模式框选：手势几何、原始音符查询与共享选区写入。
//!
//! 拖动阶段只维护轻量几何快照；释放时按原始音符桶查询 tick 范围，
//! 按真实 `(start_tick, velocity)` 判定后用显式成员位图写入共享 Selection。

use eframe::egui;

use yinhe_core::Selection;
use yinhe_types::{AutomationPanelView, NoteSource};

use super::MARKER_RADIUS;

/// 力度框选拖动状态：跨帧保存按下时的音乐坐标与手势身份。
///
/// 手势期间不物化选区，只在释放时一次性按原始音符分桶查询并写入共享
/// `Selection`；因此 Esc / 切文档 / 目标失效可直接丢弃状态，旧选区不受影响。
#[derive(Clone, Copy, Debug)]
pub(super) struct VelocityMarqueeDrag {
    pub(super) doc_id: u64,
    pub(super) revision: u64,
    pub(super) track: u16,
    pub(super) vertical: bool,
    pub(super) press_pos: egui::Pos2,
    pub(super) start_tick: f64,
    /// 按下时的力度值（未 clamp 到 1..127，保留上下留白区的真实几何）。
    pub(super) start_velocity: f32,
    pub(super) selection_hash: u64,
    /// 上一帧处理该手势的帧号：面板关闭/切页跳过若干帧后，重开首帧
    /// 必须取消旧手势，不能把迟到的松手当成有效框选提交。
    pub(super) last_frame: u64,
    /// 按下点附近原始音符候选（任意可见轨）是否非空：保留原有空白单击清空判定。
    pub(super) had_candidates: bool,
    pub(super) selection_active_at_press: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum VelocityMarqueeMode {
    Replace,
    Add,
    Subtract,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct VelocityMarqueeBounds {
    pub(super) rect: egui::Rect,
    pub(super) tick_lo: f64,
    pub(super) tick_hi: f64,
    /// `None` = SelectVertical：只按时间范围选，覆盖全部力度。
    pub(super) velocity: Option<(f32, f32)>,
}

/// 清理面板框选手势（工具切换、面板关闭等不再进入交互的场合）。
pub(crate) fn clear_marquee_gesture(ui: &egui::Ui, panel_index: usize) {
    let id = ui
        .scope_id()
        .with("velocity_marquee_drag")
        .with(panel_index);
    ui.ctx().data_mut(|d| {
        d.remove::<VelocityMarqueeDrag>(id);
    });
}

pub(super) fn velocity_marquee_tick(
    panel: &AutomationPanelView,
    grid_area: egui::Rect,
    x: f32,
) -> f64 {
    let ppu = panel.base.pixels_per_tick;
    if !ppu.is_finite() || ppu <= 0.0 {
        return 0.0;
    }
    let x_offset = f64::from(grid_area.min.x) - panel.base.scroll_x;
    ((f64::from(x) - x_offset) / ppu).max(0.0)
}

pub(super) fn velocity_marquee_value(
    panel: &AutomationPanelView,
    panel_rect: egui::Rect,
    y: f32,
) -> f32 {
    let local_y = (y - panel_rect.min.y).clamp(0.0, panel_rect.height());
    panel.velocity_from_y(MARKER_RADIUS, local_y)
}

pub(super) fn velocity_marquee_screen_y(
    panel: &AutomationPanelView,
    panel_rect: egui::Rect,
    value: f32,
) -> f32 {
    panel_rect.min.y + panel.velocity_to_y(MARKER_RADIUS, value)
}

/// 将当前指针（clamp 到内容区）映射成选框几何与世界坐标范围。
pub(super) fn velocity_marquee_bounds(
    panel: &AutomationPanelView,
    grid_area: egui::Rect,
    panel_rect: egui::Rect,
    drag: &VelocityMarqueeDrag,
    cur_pos: egui::Pos2,
) -> Option<VelocityMarqueeBounds> {
    let ppu = panel.base.pixels_per_tick;
    if !ppu.is_finite() || ppu <= 0.0 {
        return None;
    }
    let clamped = cur_pos.clamp(grid_area.min, grid_area.max);
    let cur_tick = velocity_marquee_tick(panel, grid_area, clamped.x);
    let start_x = (f64::from(grid_area.min.x) + drag.start_tick * ppu - panel.base.scroll_x) as f32;
    let x0 = start_x.min(clamped.x).max(grid_area.min.x);
    let x1 = start_x.max(clamped.x).min(grid_area.max.x);
    let tick_lo = drag.start_tick.min(cur_tick);
    let tick_hi = drag.start_tick.max(cur_tick);
    if drag.vertical {
        return Some(VelocityMarqueeBounds {
            rect: egui::Rect::from_min_max(
                egui::pos2(x0, grid_area.min.y),
                egui::pos2(x1.max(x0), grid_area.max.y),
            ),
            tick_lo,
            tick_hi,
            velocity: None,
        });
    }
    let start_y = velocity_marquee_screen_y(panel, panel_rect, drag.start_velocity);
    let y0 = start_y.min(clamped.y).max(grid_area.min.y);
    let y1 = start_y.max(clamped.y).min(grid_area.max.y);
    let cur_velocity = velocity_marquee_value(panel, panel_rect, clamped.y);
    let v0 = drag.start_velocity.min(cur_velocity);
    let v1 = drag.start_velocity.max(cur_velocity);
    Some(VelocityMarqueeBounds {
        rect: egui::Rect::from_min_max(egui::pos2(x0, y0), egui::pos2(x1.max(x0), y1.max(y0))),
        tick_lo,
        tick_hi,
        velocity: Some((v0, v1)),
    })
}

/// 遍历力度框选范围内满足条件的原始音符（按 key 桶区间查询，O(log n + V)）。
///
/// 判定依据是真实音符的 `(start_tick, velocity)` 中心点，不读渲染摘要或
/// 已合并 marker；完全重叠且 id 不同的音符全部返回。`key_allowed` 应用
/// PR 当前可编辑键限制，动态 `SelectionFilter` 不在此固化。
pub(super) fn visit_velocity_marquee_hits(
    midi: &dyn NoteSource,
    track: u16,
    tick_lo: f64,
    tick_hi: f64,
    velocity: Option<(f32, f32)>,
    key_allowed: impl Fn(u8) -> bool,
    mut visit: impl FnMut(u8, &yinhe_types::Note),
) {
    if !tick_lo.is_finite() || !tick_hi.is_finite() || tick_hi < tick_lo {
        return;
    }
    let lo_f = tick_lo.max(0.0);
    let hi_f = tick_hi.max(0.0);
    if lo_f > f64::from(u32::MAX) {
        return;
    }
    let lo_u = lo_f.floor().min(f64::from(u32::MAX)) as u32;
    let hi_inclusive = hi_f.floor().min(f64::from(u32::MAX)) as u32;
    let hi_u = hi_inclusive.saturating_add(1);
    for key in 0u8..=yinhe_types::MAX_KEY {
        if !key_allowed(key) {
            continue;
        }
        for note in midi.key_notes(key).range(lo_u, hi_u) {
            let start = f64::from(note.start_tick);
            if start > hi_f {
                break;
            }
            if start < lo_f || note.track != track || note.id == 0 {
                continue;
            }
            if let Some((v_lo, v_hi)) = velocity {
                let v = f32::from(note.velocity);
                if v < v_lo || v > v_hi {
                    continue;
                }
            }
            visit(key, note);
        }
    }
}

/// 把力度框选结果写入共享 `Selection`：成员始终按音符身份位图确定。
///
/// 选区矩形只作为后续批量扫描范围（tick 紧包围 × 全键 × 目标轨道），绝不把
/// 力度范围伪装成 PR 音高矩形；PR/AR/其他 AM 面板看到的都是同一份成员。
pub(super) fn apply_velocity_marquee_selection(
    midi: &dyn NoteSource,
    selected: &mut Selection,
    track: u16,
    tick_lo: f64,
    tick_hi: f64,
    velocity: Option<(f32, f32)>,
    mode: VelocityMarqueeMode,
) -> bool {
    let before = selected.state_hash();
    let mut hits = yinhe_types::NoteBitsetBuilder::new();
    let mut matched = 0u64;
    let mut min_tick = u32::MAX;
    let mut max_tick = 0u32;
    {
        let key_allowed = |key: u8| selected.key_editable(key);
        visit_velocity_marquee_hits(
            midi,
            track,
            tick_lo,
            tick_hi,
            velocity,
            key_allowed,
            |_, note| {
                if hits.insert(note.id) {
                    matched += 1;
                    min_tick = min_tick.min(note.start_tick);
                    max_tick = max_tick.max(note.start_tick);
                }
            },
        );
    }
    match mode {
        VelocityMarqueeMode::Replace => {
            selected.clear_rects();
            if matched > 0 {
                let end = max_tick.saturating_add(1).max(min_tick.saturating_add(1));
                if end > min_tick {
                    selected.add_rect_track(min_tick, end, 0, yinhe_types::MAX_KEY, track, track);
                }
            }
            selected.set_members_bitset(hits.build());
        }
        VelocityMarqueeMode::Add => {
            if matched == 0 {
                return false;
            }
            if !selected.has_explicit_members() {
                if selected.rects.is_empty() {
                    selected.set_members_bitset(yinhe_types::NoteBitset::default());
                } else {
                    selected.materialize_pending(midi);
                }
            }
            let end = max_tick.saturating_add(1).max(min_tick.saturating_add(1));
            if end > min_tick {
                selected.add_rect_track(min_tick, end, 0, yinhe_types::MAX_KEY, track, track);
            }
            selected.add_members_bitset(hits.build());
        }
        VelocityMarqueeMode::Subtract => {
            if matched == 0 {
                return false;
            }
            if !selected.has_explicit_members() {
                if selected.rects.is_empty() {
                    return false;
                }
                selected.materialize_pending(midi);
            }
            if !selected.remove_members_bitset(&hits.build()) {
                return false;
            }
            if selected.explicit_member_count() == Some(0) {
                selected.clear_rects();
                selected.set_members_bitset(yinhe_types::NoteBitset::default());
            }
        }
    }
    selected.state_hash() != before
}
