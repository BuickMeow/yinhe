//! automation 面板 velocity 模式的铅笔笔划交互。
//!
//! 笔迹扫过的力度条（按 noteon / start_tick 判定）被设为笔迹在该处的插值高度。
//! 与钢琴卷帘铅笔工具一致：只作用于 `active_track`（write_track 且可见且非 Conductor）。
//! 拖拽中只画 egui 预览，松开时一次性提交（一笔 = 一个 undo entry）。

use std::collections::HashMap;

use eframe::egui;

use yinhe_core::Selection;
use yinhe_editor_core::document::note_pencil::{VelocitySelection, collect_velocity_targets};
use yinhe_types::{AutomationPanelView, NoteSource, VelocityEdit};
use yinhe_wgpu::VelocityBarInstance;

use super::types::VelocityHoverNote;
use crate::tool::Tool;

/// 笔划命中的像素容差（pt）：单击时也会命中 start 在 ±HIT_PX 内的力度条。
const HIT_PX: f32 = 2.0;
/// 桌面力度 marker 基础半径与命中半径（逻辑点）。
/// 视觉圆点放大到 3pt，命中范围暂时保持 6.5pt 不变，避免扩大误触。
const MARKER_RADIUS: f32 = yinhe_types::VELOCITY_MARKER_RADIUS_DESKTOP;
const MARKER_HIT_RADIUS: f32 = 6.5;
type VelocityEdits = Vec<(VelocityEdit, u32)>;
type MarkerInteractionOut = (
    VelocityEdits,
    Option<VelocityPreview>,
    Option<VelocityHover>,
    Option<VelocityHoverNote>,
    Option<egui::Rect>,
    f32,
);

fn hover_note_from_pair(note: yinhe_types::Note, key: u8) -> VelocityHoverNote {
    VelocityHoverNote {
        id: note.id,
        track: note.track,
        key,
        start_tick: note.start_tick,
        end_tick: note.end_tick,
        velocity: note.velocity,
    }
}

/// 笔划中被触及的力度条（预览 + 提交用）。
#[derive(Clone, Copy, Debug)]
struct TouchedBar {
    id: u32,
    key: u8,
    start_tick: u32,
    length: u32,
    new_velocity: u8,
}

/// 笔划状态：存在 egui data 中，跨帧保持。
#[derive(Clone)]
struct VelocityStroke {
    /// 锁定的音轨：按下瞬间的 active_track，整笔不随外部切换。
    track: u16,
    /// 上一个采样点 (tick, value)，与当前鼠标位置构成线段。
    last: (f64, f32),
    /// 已触及的力度条：同一条反复经过时后经过的值覆盖前值。
    touched: HashMap<u32, TouchedBar>,
}

/// 单个力度 marker 的预览几何（屏幕坐标）。
#[derive(Clone, Copy, Debug)]
pub(crate) struct VelocityMarkerPreview {
    pub center: egui::Pos2,
    pub radius: f32,
    /// gate 横线终点；短音符为 None（只剩圆点）。
    pub line_to: Option<egui::Pos2>,
    pub selected: bool,
}

/// 预览 marker 的世界坐标描述（不随面板滚动/缩放失效，供松手后保留交接）。
#[derive(Clone, Copy, Debug)]
pub(crate) struct VelocityWorldMarker {
    pub start_tick: u32,
    pub length: u32,
    pub velocity: u8,
    pub selected: bool,
}

/// 预览几何（屏幕坐标），由 show_panels 在 wgpu 纹理之后绘制。
pub(crate) struct VelocityPreview {
    pub markers: Vec<VelocityMarkerPreview>,
    /// 仅提交帧填充：松手后底图异步追平前按当前视口重建预览。
    pub world: Vec<VelocityWorldMarker>,
    pub color: egui::Color32,
}

/// 将世界坐标预览按当前面板/视口投影回屏幕几何。
///
/// `panel_rect` 是整块面板矩形（含左侧目标下拉列）；与底图 shader 一致，
/// 内容区左原点需再加 `left_panel_width`，否则松手交接预览会左移一个下拉列宽。
pub(crate) fn preview_from_world(
    panel: &AutomationPanelView,
    panel_rect: egui::Rect,
    color: egui::Color32,
    world: &[VelocityWorldMarker],
) -> VelocityPreview {
    let ppu = panel.base.pixels_per_tick;
    let scroll_x = panel.base.scroll_x;
    let x_offset = f64::from(panel_rect.min.x) + f64::from(panel.left_panel_width());
    let markers = world
        .iter()
        .map(|m| {
            let x = (x_offset + f64::from(m.start_tick) * ppu - scroll_x) as f32;
            let gate_w = (f64::from(m.length) * ppu) as f32;
            let y = panel_rect.min.y + panel.velocity_to_y(MARKER_RADIUS, f32::from(m.velocity));
            VelocityMarkerPreview {
                center: egui::pos2(x, y),
                radius: yinhe_types::velocity_marker_radius(MARKER_RADIUS, m.selected),
                line_to: (gate_w > 0.5).then_some(egui::pos2(x + gate_w, y)),
                selected: m.selected,
            }
        })
        .collect();
    VelocityPreview {
        markers,
        world: Vec::new(),
        color,
    }
}

/// 把线段 (t0,v0)→(t1,v1) 扫过的、属于 track 的力度条写入 `touched`。
///
/// 命中只看 noteon：start_tick 落在线段 tick 窗口（±`hit_ticks`）内即被笔迹经过；
/// 新 velocity 取线段在该 start_tick 处的插值，clamp 到 1..=127。
/// 若 `pr_sel_rect` 非空，仅允许落入选框且轨道在 `pr_track_selected` 内的音符
/// （空 `pr_track_selected` 表示全部轨道）。
/// 复杂度 O(log n + 命中数)：按 start_tick 二分定位窗口，与 1 亿音符场景兼容。
fn collect_segment(
    midi: &dyn NoteSource,
    track: u16,
    seg: ((f64, f32), (f64, f32)),
    hit_ticks: f64,
    touched: &mut HashMap<u32, TouchedBar>,
    selection: VelocitySelection<'_>,
) {
    // 与移动端共用同一份「线段 → 目标音符」实现，避免两端判定分叉。
    for target in collect_velocity_targets(midi, track, seg, hit_ticks, selection) {
        touched.insert(
            target.id,
            TouchedBar {
                id: target.id,
                key: target.key,
                start_tick: target.start_tick,
                length: target.length,
                new_velocity: target.velocity,
            },
        );
    }
}

/// 由笔划已触及的力度条构建预览矩形（屏幕坐标）。
/// 宽度与 GPU 力度条一致（音符长度，最短 2pt），高度为新 velocity。
fn build_preview(
    stroke: &VelocityStroke,
    grid_area: egui::Rect,
    panel_rect: egui::Rect,
    panel: &AutomationPanelView,
    color: egui::Color32,
    _ppp: f32,
    include_world: bool,
) -> VelocityPreview {
    let ppu = panel.base.pixels_per_tick;
    let scroll_x = panel.base.scroll_x;
    // egui 坐标是逻辑点；桌面 marker 基础半径 3pt，选中 1.25 倍。
    let radius = yinhe_types::velocity_marker_radius(MARKER_RADIUS, false);
    let markers = stroke
        .touched
        .values()
        .map(|b| {
            let x = (f64::from(grid_area.min.x) + f64::from(b.start_tick) * ppu - scroll_x) as f32;
            let gate_w = (f64::from(b.length) * ppu) as f32;
            // 与 shader 共用 1..=127 力度轴（上下按 marker 半径留白）。
            let y =
                panel_rect.min.y + panel.velocity_to_y(MARKER_RADIUS, f32::from(b.new_velocity));
            VelocityMarkerPreview {
                center: egui::pos2(x, y),
                radius,
                line_to: (gate_w > 0.5).then_some(egui::pos2(x + gate_w, y)),
                selected: false,
            }
        })
        .collect();
    let world = if include_world {
        stroke
            .touched
            .values()
            .map(|b| VelocityWorldMarker {
                start_tick: b.start_tick,
                length: b.length,
                velocity: b.new_velocity,
                selected: false,
            })
            .collect()
    } else {
        Vec::new()
    };
    VelocityPreview {
        markers,
        world,
        color,
    }
}

/// 拖拽中跟随鼠标显示的 (tick, value, 屏幕位置)。
pub(crate) type VelocityHover = (u32, f32, egui::Pos2);

/// 处理 velocity 面板上的铅笔笔划。
///
/// 返回 `(edits, preview, tooltip)`：
/// - `edits`：松开时一次性提交的批量修改（拖拽中为空）；
/// - `preview`：拖拽中及松开当帧的预览几何（松开当帧仍画，防止模型重渲染前旧条闪现）；
/// - `tooltip`：拖拽中跟随鼠标显示 (tick, value)。
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn handle_velocity_interaction(
    ui: &mut egui::Ui,
    grid_area: egui::Rect,
    panel_rect: egui::Rect,
    panel: &AutomationPanelView,
    midi: &dyn NoteSource,
    track_visible: &[bool],
    track: u16,
    track_color: [f32; 4],
    panel_index: usize,
    pr_sel_rect: &yinhe_editor_core::edit_state::SelRectState,
    pr_track_selected: &std::collections::HashSet<u16>,
    selected: &Selection,
) -> (
    Vec<(VelocityEdit, u32)>,
    Option<VelocityPreview>,
    Option<VelocityHover>,
    Option<VelocityHoverNote>,
) {
    let stroke_id = ui.scope_id().with("velocity_stroke").with(panel_index);

    let pos = ui.input(|i| i.pointer.hover_pos());
    let pressed = ui.input(|i| i.pointer.primary_pressed());
    let down = ui.input(|i| i.pointer.primary_down());
    let released = ui.input(|i| i.pointer.primary_released());

    // 鼠标位置 → (tick, velocity)。y clamp 在面板内（与 automation 铅笔一致）。
    let ppu = panel.base.pixels_per_tick;
    let mouse = pos.map(|p| {
        let tick = ((f64::from(p.x - grid_area.min.x) + panel.base.scroll_x) / ppu).max(0.0);
        let y = (p.y - panel_rect.min.y).clamp(0.0, panel_rect.height());
        let value = panel.velocity_from_y(MARKER_RADIUS, y).clamp(1.0, 127.0);
        (p, tick, value)
    });
    let in_grid = pos.is_some_and(|p| grid_area.contains(p));

    let cancel_requested = crate::escape::gesture_cancel_requested(ui.ctx());
    let hit_ticks = f64::from(HIT_PX) / ppu;
    let selection = VelocitySelection {
        pr_sel_rect,
        pr_track_selected,
        selected,
    };

    let color = crate::theme::rgba_to_color32((
        track_color[0],
        track_color[1],
        track_color[2],
        track_color[3],
    ));

    let hover_note = if !down {
        pos.filter(|p| grid_area.contains(*p)).and_then(|p| {
            let candidates =
                hit_test_original_dots(Some(midi), track_visible, p, grid_area, panel_rect, panel);
            let chosen = candidates
                .iter()
                .copied()
                .find(|(note, key)| {
                    marker_in_selection(note, *key, selected, pr_sel_rect, pr_track_selected)
                })
                .or_else(|| candidates.first().copied());
            chosen.map(|(note, key)| hover_note_from_pair(note, key))
        })
    } else {
        None
    };

    let ppp = ui.ctx().pixels_per_point();
    let (edits, preview, cancelled) = ui.ctx().data_mut(|d| {
        let slot = d.get_temp_mut_or_default::<Option<VelocityStroke>>(stroke_id);
        if cancel_requested && slot.is_some() {
            *slot = None;
            return (Vec::new(), None, true);
        }
        if pressed && in_grid {
            if let Some((_, tick, value)) = mouse {
                // 单击也要命中：零长线段 + 容差收集一次
                let mut touched = HashMap::new();
                collect_segment(
                    midi,
                    track,
                    ((tick, value), (tick, value)),
                    hit_ticks,
                    &mut touched,
                    selection,
                );
                *slot = Some(VelocityStroke {
                    track,
                    last: (tick, value),
                    touched,
                });
            }
        } else if down && let (Some(s), Some((_, tick, value))) = (slot.as_mut(), mouse) {
            let last = s.last;
            collect_segment(
                midi,
                s.track,
                (last, (tick, value)),
                hit_ticks,
                &mut s.touched,
                selection,
            );
            s.last = (tick, value);
        }

        if released {
            if let Some(s) = slot.take() {
                let edits = s
                    .touched
                    .values()
                    .map(|b| {
                        (
                            VelocityEdit {
                                track: s.track,
                                start_tick: b.start_tick,
                                key: b.key,
                                velocity: b.new_velocity,
                            },
                            b.id,
                        )
                    })
                    .collect();
                let preview = Some(build_preview(
                    &s, grid_area, panel_rect, panel, color, ppp, true,
                ));
                (edits, preview, false)
            } else {
                (Vec::new(), None, false)
            }
        } else {
            let preview = slot
                .as_ref()
                .map(|s| build_preview(s, grid_area, panel_rect, panel, color, ppp, false));
            (Vec::new(), preview, false)
        }
    });
    if cancelled {
        crate::escape::mark_gesture_cancelled(ui.ctx());
        return (Vec::new(), None, None, None);
    }
    let tooltip = if !released && preview.is_some() {
        mouse.map(|(p, tick, value)| (tick as u32, value, p))
    } else {
        None
    };

    (edits, preview, tooltip, hover_note)
}

// 只记录选区描述，成员位图用已有版本号，避免按音符数复制。
#[derive(Debug)]
struct MarkerSelection {
    hash: u64,
    rects: Vec<(f64, f64, u8, u8)>,
    tracks: std::collections::HashSet<u16>,
    empty_rect: bool,
}

impl MarkerSelection {
    fn capture(selection: VelocitySelection<'_>) -> Self {
        Self {
            hash: selection.selected.state_hash(),
            rects: selection.pr_sel_rect.rects.clone(),
            tracks: selection.pr_track_selected.clone(),
            empty_rect: selection.pr_sel_rect.is_empty(),
        }
    }

    fn matches(&self, selection: VelocitySelection<'_>) -> bool {
        self.hash == selection.selected.state_hash()
            && self.empty_rect == selection.pr_sel_rect.is_empty()
            && self.rects == selection.pr_sel_rect.rects
            && self.tracks == *selection.pr_track_selected
    }
}

/// 拖动中的力度 marker。
///
/// 按下时命中音若属于当前选区，则整组一起改（`group = true`），选区保持不变；
/// 否则沿用 P0 行为：把选区塌缩成命中音，只改这一个。
#[derive(Clone, Debug)]
struct MarkerDrag {
    selection: std::sync::Arc<MarkerSelection>,
    id: u32,
    track: u16,
    key: u8,
    start_tick: u32,
    end_tick: u32,
    start_y: f32,
    start_velocity: u8,
    current_velocity: u8,
    moved: bool,
    /// 命中音是否在按下时的选区内：为真时松手按整组提交。
    group: bool,
    /// 发起拖动时的文档数据版本；版本变化（切文档、撤销等）即取消。
    revision: u64,
}

/// 命中音：marker 不带 id，只有在原位置、原力度、原 gate 唯一对应一个音符时才可编辑。
fn resolve_marker_note(
    midi: Option<&dyn NoteSource>,
    marker: VelocityBarInstance,
) -> Option<yinhe_types::Note> {
    let notes = midi?
        .key_notes(marker.key())
        .range(marker.tick, marker.tick.saturating_add(1));
    let mut matches = notes.filter(|note| {
        note.track == marker.track()
            && note.start_tick == marker.tick
            && note.end_tick.saturating_sub(note.start_tick) == marker.length
            && note.velocity == marker.velocity()
    });
    let note = *matches.next()?;
    matches.next().is_none().then_some(note)
}

fn velocity_after_drag(
    panel: &AutomationPanelView,
    panel_rect: egui::Rect,
    drag: &MarkerDrag,
    y: f32,
) -> u8 {
    let start_y = (drag.start_y - panel_rect.min.y).clamp(0.0, panel_rect.height());
    let current_y = (y - panel_rect.min.y).clamp(0.0, panel_rect.height());
    let start_value = panel.velocity_from_y(MARKER_RADIUS, start_y);
    let current_value = panel.velocity_from_y(MARKER_RADIUS, current_y);
    (f32::from(drag.start_velocity) + current_value - start_value)
        .round()
        .clamp(1.0, 127.0) as u8
}

/// 命中音是否属于当前选区（与提交路径共用同一套资格判断）。
fn marker_in_selection(
    hit: &yinhe_types::Note,
    key: u8,
    selected: &Selection,
    pr_sel_rect: &yinhe_editor_core::edit_state::SelRectState,
    pr_track_selected: &std::collections::HashSet<u16>,
) -> bool {
    if selected.is_empty() && pr_sel_rect.is_empty() {
        return false;
    }
    VelocitySelection {
        pr_sel_rect,
        pr_track_selected,
        selected,
    }
    .accepts(hit, key)
}

/// 选区覆盖的候选区间（按 key）：成员态/矩形态用 `Selection`，旧式 PR 选框单独展开。
fn candidate_ranges(
    selected: &Selection,
    pr_sel_rect: &yinhe_editor_core::edit_state::SelRectState,
) -> [Vec<(u32, u32)>; yinhe_types::KEY_COUNT] {
    if !selected.is_empty() {
        return selected.merged_tick_ranges_by_key();
    }
    let mut by_key: [Vec<(u32, u32)>; yinhe_types::KEY_COUNT] = std::array::from_fn(|_| Vec::new());
    for &(ts, te, kl, kh) in &pr_sel_rect.rects {
        let lo = ts.max(0.0) as u32;
        let hi = te.max(0.0).ceil() as u32;
        if hi <= lo {
            continue;
        }
        for key in kl..=kh {
            by_key[key as usize].push((lo, hi));
        }
    }
    by_key
}

/// 松手时物化整组编辑：按按下时的选区扫描，逐音加同一位移。
///
/// 成员判定沿用 `VelocitySelection`，因此未选中的同框音符不会被改；
/// 筛选边界在修改前按原力度求值，越界后不会在拖动中掉队。
fn collect_group_edits(
    midi: &dyn NoteSource,
    track: u16,
    selected: &Selection,
    pr_sel_rect: &yinhe_editor_core::edit_state::SelRectState,
    pr_track_selected: &std::collections::HashSet<u16>,
    delta: i32,
) -> Vec<(VelocityEdit, u32)> {
    let selection = VelocitySelection {
        pr_sel_rect,
        pr_track_selected,
        selected,
    };
    let ranges = candidate_ranges(selected, pr_sel_rect);
    let snap = |velocity: u8| (i32::from(velocity) + delta).clamp(1, 127) as u8;
    let mut edits = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (key, list) in ranges.iter().enumerate() {
        let key = key as u8;
        for &(lo, hi) in list {
            for note in midi.key_notes(key).range(lo, hi) {
                if note.track != track || note.id == 0 || !seen.insert(note.id) {
                    continue;
                }
                if !selection.accepts(note, key) {
                    continue;
                }
                let velocity = snap(note.velocity);
                if velocity == note.velocity {
                    continue;
                }
                edits.push((
                    VelocityEdit {
                        track: note.track,
                        start_tick: note.start_tick,
                        key,
                        velocity,
                    },
                    note.id,
                ));
            }
        }
    }
    edits
}

/// 在已构建的可见 marker 上做屏幕空间命中。
///
/// 顺序与绘制层级一致：
/// 1. 先找圆点（圆点永远优先于 gate 横线，避免长音符横线盖住别的圆点）；
/// 2. 同类候选中，选中音符（GPU overlay 层置顶绘制）先于未选中；
/// 3. 同层从后往前（build 输出末尾 = 绘制最上层）。
///
/// 尺寸与 shader 使用同一逻辑坐标：基础半径 2pt、选中 1.25 倍，再加命中容差；
/// 不随 ppp 变化（egui 指针坐标也是逻辑点）。
#[allow(clippy::too_many_arguments)]
fn hit_test_velocity_marker(
    markers: &[VelocityBarInstance],
    pos: egui::Pos2,
    grid_area: egui::Rect,
    panel_rect: egui::Rect,
    panel: &AutomationPanelView,
    midi: Option<&dyn NoteSource>,
    selected: &Selection,
    pr_sel_rect: &yinhe_editor_core::edit_state::SelRectState,
    pr_track_selected: &std::collections::HashSet<u16>,
) -> Option<VelocityBarInstance> {
    let ppu = panel.base.pixels_per_tick;
    let x_offset = f64::from(grid_area.min.x) - panel.base.scroll_x;
    let circle_slop = MARKER_HIT_RADIUS;
    let circle_slop_sq = circle_slop * circle_slop;
    let line_slop = 3.0;

    let selection_active = VelocitySelection {
        pr_sel_rect,
        pr_track_selected,
        selected,
    }
    .is_active();
    // 单遍从绘制最上层向下扫：圆点优先于横线（横线先记 fallback），
    // 存在选区时只命中选区成员；合并线实例不参与命中。
    let mut line_fallback: Option<VelocityBarInstance> = None;
    for m in markers.iter().rev() {
        if (m.reserved & 2) != 0 {
            continue;
        }
        let cy = panel_rect.min.y + panel.velocity_to_y(MARKER_RADIUS, f32::from(m.velocity()));
        let dy = (pos.y - cy).abs();
        if dy > circle_slop && dy > line_slop {
            continue;
        }
        if selection_active
            && !resolve_marker_note(midi, *m).is_some_and(|note| {
                marker_in_selection(&note, m.key(), selected, pr_sel_rect, pr_track_selected)
            })
        {
            continue;
        }
        let cx = (x_offset + f64::from(m.tick) * ppu) as f32;
        let dx = pos.x - cx;
        if dy <= circle_slop && dx * dx + dy * dy <= circle_slop_sq {
            return Some(*m);
        }
        if line_fallback.is_none() && dy <= line_slop {
            let gate_px = (f64::from(m.length) * ppu) as f32;
            if pos.x >= cx && pos.x <= cx + gate_px {
                line_fallback = Some(*m);
            }
        }
    }
    line_fallback
}

/// 从原始音符分桶查找鼠标附近的圆点候选（不依赖 LOD 摘要是否保留该音符）。
///
/// 只在局部 tick 窗口内按 key 做二分区间查询；选中的音符层优先，随后与
/// GPU 绘制顺序一致（tick 大、力度小、轨道小的在上）。圆点几何与 shader 共用：
/// 逻辑半径 2pt、选中 1.25 倍，命中容差 4pt。
#[allow(clippy::too_many_arguments)]
fn hit_test_original_dots(
    midi: Option<&dyn NoteSource>,
    track_visible: &[bool],
    pos: egui::Pos2,
    grid_area: egui::Rect,
    panel_rect: egui::Rect,
    panel: &AutomationPanelView,
) -> Vec<(yinhe_types::Note, u8)> {
    let Some(midi) = midi else {
        return Vec::new();
    };
    let ppu = panel.base.pixels_per_tick;
    if !ppu.is_finite() || ppu <= 0.0 {
        return Vec::new();
    }
    let x_offset = f64::from(grid_area.min.x) - panel.base.scroll_x;
    let circle_slop = MARKER_HIT_RADIUS;
    let tick_radius = (f64::from(circle_slop) / ppu).max(1.0);
    let center_tick = ((f64::from(pos.x) - x_offset) / ppu).max(0.0);
    let lo_f = (center_tick - tick_radius).max(0.0);
    let hi_f = (center_tick + tick_radius).max(0.0);
    let lo = lo_f.floor().min(f64::from(u32::MAX)) as u32;
    let hi = (hi_f.ceil() + 1.0)
        .min(f64::from(u32::MAX))
        .max(f64::from(lo)) as u32;
    let slop_sq = circle_slop * circle_slop;
    // 稳定绘制顺序（不含选中态）：同点的完全重叠候选切换按这个顺序循环，
    // 避免“切换后选中态改变顺序”导致只在两个候选间来回跳。
    type DotStableOrder = (u32, u8, u16, u32);
    let mut found: Vec<(DotStableOrder, yinhe_types::Note, u8)> = Vec::new();
    for key in 0u8..=yinhe_types::MAX_KEY {
        for note in midi.key_notes(key).range(lo, hi) {
            if !track_visible
                .get(note.track as usize)
                .copied()
                .unwrap_or(true)
            {
                continue;
            }
            let cx = (x_offset + f64::from(note.start_tick) * ppu) as f32;
            let cy =
                panel_rect.min.y + panel.velocity_to_y(MARKER_RADIUS, f32::from(note.velocity));
            let dx = pos.x - cx;
            let dy = pos.y - cy;
            if dx * dx + dy * dy > slop_sq {
                continue;
            }
            let order = (
                note.start_tick,
                127u8.saturating_sub(note.velocity),
                u16::MAX.saturating_sub(note.track),
                note.id,
            );
            found.push((order, *note, key));
        }
    }
    found.sort_by_key(|a| std::cmp::Reverse(a.0));
    found
        .into_iter()
        .map(|(_, note, key)| (note, key))
        .collect()
}

/// 力度框选拖动状态：跨帧保存按下时的音乐坐标与手势身份。
///
/// 手势期间不物化选区，只在释放时一次性按原始音符分桶查询并写入共享
/// `Selection`；因此 Esc / 切文档 / 目标失效可直接丢弃状态，旧选区不受影响。
#[derive(Clone, Copy, Debug)]
struct VelocityMarqueeDrag {
    doc_id: u64,
    revision: u64,
    track: u16,
    vertical: bool,
    press_pos: egui::Pos2,
    start_tick: f64,
    /// 按下时的力度值（未 clamp 到 1..127，保留上下留白区的真实几何）。
    start_velocity: f32,
    selection_hash: u64,
    /// 上一帧处理该手势的帧号：面板关闭/切页跳过若干帧后，重开首帧
    /// 必须取消旧手势，不能把迟到的松手当成有效框选提交。
    last_frame: u64,
    /// 按下点附近原始音符候选（任意可见轨）是否非空：保留原有空白单击清空判定。
    had_candidates: bool,
    selection_active_at_press: bool,
}

#[derive(Clone, Copy, Debug)]
enum VelocityMarqueeMode {
    Replace,
    Add,
    Subtract,
}

#[derive(Clone, Copy, Debug)]
struct VelocityMarqueeBounds {
    rect: egui::Rect,
    tick_lo: f64,
    tick_hi: f64,
    /// `None` = SelectVertical：只按时间范围选，覆盖全部力度。
    velocity: Option<(f32, f32)>,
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

fn velocity_marquee_tick(panel: &AutomationPanelView, grid_area: egui::Rect, x: f32) -> f64 {
    let ppu = panel.base.pixels_per_tick;
    if !ppu.is_finite() || ppu <= 0.0 {
        return 0.0;
    }
    let x_offset = f64::from(grid_area.min.x) - panel.base.scroll_x;
    ((f64::from(x) - x_offset) / ppu).max(0.0)
}

fn velocity_marquee_value(panel: &AutomationPanelView, panel_rect: egui::Rect, y: f32) -> f32 {
    let local_y = (y - panel_rect.min.y).clamp(0.0, panel_rect.height());
    panel.velocity_from_y(MARKER_RADIUS, local_y)
}

fn velocity_marquee_screen_y(
    panel: &AutomationPanelView,
    panel_rect: egui::Rect,
    value: f32,
) -> f32 {
    panel_rect.min.y + panel.velocity_to_y(MARKER_RADIUS, value)
}

/// 将当前指针（clamp 到内容区）映射成选框几何与世界坐标范围。
fn velocity_marquee_bounds(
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
fn visit_velocity_marquee_hits(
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
fn apply_velocity_marquee_selection(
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

/// Select 工具在力度区的 marker 交互：点选/拖动 marker。
///
/// 与 Pencil 的笔划分开：Select 不画笔划，只改选区 + 拖动命中的 marker。
/// 命中音已在选区内时保留整组选区、松手整组相对位移；否则塌缩成命中音。
/// 选择直接写入 PR 的 `Selection`，所以 PR 音符高亮会自动跟随。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub(crate) fn handle_velocity_marker_interaction(
    ui: &mut egui::Ui,
    grid_area: egui::Rect,
    panel_rect: egui::Rect,
    panel: &mut AutomationPanelView,
    markers: &[VelocityBarInstance],
    midi: Option<&dyn NoteSource>,
    track_visible: &[bool],
    track_locked: &[bool],
    active_track: Option<u16>,
    active_tool: Tool,
    selected: &mut Selection,
    track_colors: &[[f32; 4]],
    panel_index: usize,
    pr_sel_rect: &yinhe_editor_core::edit_state::SelRectState,
    pr_track_selected: &std::collections::HashSet<u16>,
    doc_id: u64,
    revision: u64,
) -> MarkerInteractionOut {
    let drag_id = ui.scope_id().with("velocity_marker_drag").with(panel_index);
    let restore_id = drag_id.with("restore_selection");
    let marquee_id = ui
        .scope_id()
        .with("velocity_marquee_drag")
        .with(panel_index);
    let pos = ui.input(|i| i.pointer.hover_pos());
    let pressed = ui.input(|i| i.pointer.primary_pressed());
    let down = ui.input(|i| i.pointer.primary_down());
    let released = ui.input(|i| i.pointer.primary_released());
    let in_grid = pos.is_some_and(|p| grid_area.contains(p));
    let focused = ui.input(|i| i.focused);
    let vertical = matches!(active_tool, Tool::SelectVertical);
    let frame_nr = ui.ctx().cumulative_frame_nr();

    let mut drag: Option<MarkerDrag> = ui.ctx().data(|d| d.get_temp(drag_id));
    // 错过松手事件后，下一次按下必须重新命中。
    if drag.is_some() && (pressed || (!down && !released)) {
        drag = None;
        ui.ctx().data_mut(|map| map.remove::<Selection>(restore_id));
        panel.dirty = true;
    }
    let mut marquee: Option<VelocityMarqueeDrag> = ui.ctx().data(|d| d.get_temp(marquee_id));
    let missed_frames = marquee.is_some_and(|m| frame_nr > m.last_frame.saturating_add(1));
    if marquee.is_some() && (pressed || !focused || (!down && !released) || missed_frames) {
        marquee = None;
        ui.ctx().data_mut(|map| {
            map.remove::<VelocityMarqueeDrag>(marquee_id);
        });
    }
    if let Some(m) = &marquee {
        let still_valid = m.doc_id == doc_id
            && m.revision == revision
            && m.vertical == vertical
            && active_track == Some(m.track)
            && track_visible.get(m.track as usize).copied().unwrap_or(true)
            && !track_locked.get(m.track as usize).copied().unwrap_or(false)
            && midi.is_some()
            && m.selection_hash == selected.state_hash();
        if !still_valid {
            marquee = None;
            ui.ctx().data_mut(|map| {
                map.remove::<VelocityMarqueeDrag>(marquee_id);
            });
        }
    }
    if let Some(mut m) = marquee {
        // 本帧仍由交互层处理：记录帧号，供下帧检测中间是否被隐藏/切页跳过。
        m.last_frame = frame_nr;
        ui.ctx().data_mut(|map| {
            map.insert_temp(marquee_id, m);
        });
        marquee = Some(m);
    }
    let mut marquee_cancelled = false;
    if marquee.is_some() && crate::escape::cancel_gesture_if_requested(ui.ctx(), true) {
        marquee = None;
        ui.ctx().data_mut(|map| {
            map.remove::<VelocityMarqueeDrag>(marquee_id);
        });
        marquee_cancelled = true;
        panel.dirty = true;
        ui.ctx().request_repaint();
    }
    // 命中优先查原始音符圆点（不依赖摘要是否保留该音），再回退到可见 marker
    // 的 gate 横线；这样 LOD 只改变视觉表达，不改变可编辑对象。
    let gesture_active = drag.is_some() || marquee.is_some();
    let raw_candidates_all: Vec<(yinhe_types::Note, u8)> = if in_grid && !gesture_active {
        pos.map(|p| hit_test_original_dots(midi, track_visible, p, grid_area, panel_rect, panel))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    // 编辑命中与 PR 可编辑音轨权限一致：只允许当前主编辑轨（active_track）。
    let raw_candidates: Vec<(yinhe_types::Note, u8)> = match active_track {
        Some(track) => raw_candidates_all
            .iter()
            .copied()
            .filter(|(note, _)| note.track == track)
            .collect(),
        None => Vec::new(),
    };
    let can_edit = active_track.is_some() && midi.is_some();
    let can_marquee = active_track.is_some_and(|track| {
        track_visible.get(track as usize).copied().unwrap_or(true)
            && !track_locked.get(track as usize).copied().unwrap_or(false)
    });
    let selection_active = VelocitySelection {
        pr_sel_rect,
        pr_track_selected,
        selected,
    }
    .is_active();
    let hit: Option<(yinhe_types::Note, u8)> = if can_edit && in_grid && !gesture_active {
        let raw_hit = if selection_active {
            // 已有选区：只认选区成员；未选中的重叠候选不能抢走目标或塌缩选区。
            raw_candidates.iter().copied().find(|(note, key)| {
                marker_in_selection(note, *key, selected, pr_sel_rect, pr_track_selected)
            })
        } else {
            raw_candidates.first().copied()
        };
        pos.and_then(|p| {
            raw_hit.or_else(|| {
                hit_test_velocity_marker(
                    markers,
                    p,
                    grid_area,
                    panel_rect,
                    panel,
                    midi,
                    selected,
                    pr_sel_rect,
                    pr_track_selected,
                )
                .and_then(|m| resolve_marker_note(midi, m).map(|note| (note, m.key())))
                .filter(|(note, _)| active_track == Some(note.track))
            })
        })
    } else {
        None
    };

    let mut edits = Vec::new();
    let mut preview = None;
    let mut tooltip = None;
    let mut marquee_rect = None;
    let mut auto_scroll_x = 0.0f32;

    if pressed && in_grid && can_edit && !marquee_cancelled {
        let cycle_modifier = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
        let cycled = if cycle_modifier && raw_candidates.len() > 1 {
            let current_idx = raw_candidates.iter().position(|(note, key)| {
                selected.members_contains(note.id)
                    || marker_in_selection(note, *key, selected, pr_sel_rect, pr_track_selected)
            });
            let next_idx = current_idx
                .map(|i| (i + 1) % raw_candidates.len())
                .unwrap_or(0);
            let (next_note, next_key) = raw_candidates[next_idx];
            let locked = track_locked
                .get(next_note.track as usize)
                .copied()
                .unwrap_or(false);
            if !locked && next_note.id != 0 {
                selected.clear_rects();
                selected.add_rect_track(
                    next_note.start_tick,
                    next_note
                        .start_tick
                        .saturating_add((next_note.end_tick - next_note.start_tick).max(1)),
                    next_key,
                    next_key,
                    next_note.track,
                    next_note.track,
                );
                selected.set_members([next_note.id]);
                panel.dirty = true;
                crate::widgets::hint::set(
                    ui.ctx(),
                    format!(
                        "{} {}/{} · {} {}",
                        rust_i18n::t!("event_browser.filter.notes"),
                        next_idx + 1,
                        raw_candidates.len(),
                        rust_i18n::t!("event_browser.header.velocity"),
                        next_note.velocity
                    ),
                );
                true
            } else {
                false
            }
        } else {
            false
        };
        if cycled {
            // Cmd/Ctrl 点击只在重叠候选间切换，不开始拖动。
        } else if let Some((hit_note, hit_key)) = hit {
            if !track_locked
                .get(hit_note.track as usize)
                .copied()
                .unwrap_or(false)
            {
                let group = marker_in_selection(
                    &hit_note,
                    hit_key,
                    selected,
                    pr_sel_rect,
                    pr_track_selected,
                );
                if !group {
                    // 取消时恢复旧选区：单击命中未选成员只塌缩选区，不写模型。
                    if !selected.is_empty() {
                        let old = selected.clone();
                        ui.ctx().data_mut(|d| d.insert_temp(restore_id, old));
                    }
                    // 选中精确成员；同一矩形范围内的重叠音符不随之误选。
                    selected.clear_rects();
                    selected.add_rect_track(
                        hit_note.start_tick,
                        hit_note
                            .start_tick
                            .saturating_add((hit_note.end_tick - hit_note.start_tick).max(1)),
                        hit_key,
                        hit_key,
                        hit_note.track,
                        hit_note.track,
                    );
                    selected.set_members([hit_note.id]);
                }
                let p = pos.unwrap_or(panel_rect.center());
                drag = Some(MarkerDrag {
                    selection: std::sync::Arc::new(MarkerSelection::capture(VelocitySelection {
                        selected,
                        pr_sel_rect,
                        pr_track_selected,
                    })),
                    id: hit_note.id,
                    track: hit_note.track,
                    key: hit_key,
                    start_tick: hit_note.start_tick,
                    end_tick: hit_note.end_tick,
                    start_y: p.y,
                    start_velocity: hit_note.velocity,
                    current_velocity: hit_note.velocity,
                    moved: false,
                    group,
                    revision,
                });
                panel.dirty = true;
            }
        } else if can_marquee {
            // 按在可操作圆点或 gate 横线上（即使未选中/被选区过滤）：保留原
            // 选区，不启动框选也不塌缩；只有真正空白处才开始框选。
            let on_active_marker = !raw_candidates.is_empty() || {
                let empty_selected = Selection::default();
                let empty_rect = yinhe_editor_core::edit_state::SelRectState::default();
                let empty_tracks = std::collections::HashSet::new();
                pos.is_some_and(|p| {
                    hit_test_velocity_marker(
                        markers,
                        p,
                        grid_area,
                        panel_rect,
                        panel,
                        midi,
                        &empty_selected,
                        &empty_rect,
                        &empty_tracks,
                    )
                    .and_then(|m| resolve_marker_note(midi, m))
                    .is_some_and(|n| Some(n.track) == active_track)
                })
            };
            if !on_active_marker {
                // 空白处按下：记录手势起点，拖动框选；单击在松手时按原语义清空。
                // 手势期间不改 Selection，Esc/切文档/目标失效可直接丢弃状态。
                if let Some(track) = active_track {
                    let p = pos.unwrap_or(panel_rect.center());
                    let start_tick = velocity_marquee_tick(panel, grid_area, p.x);
                    let start_velocity = velocity_marquee_value(panel, panel_rect, p.y);
                    let selection = VelocitySelection {
                        pr_sel_rect,
                        pr_track_selected,
                        selected,
                    };
                    marquee = Some(VelocityMarqueeDrag {
                        doc_id,
                        revision,
                        track,
                        vertical,
                        press_pos: p,
                        start_tick,
                        start_velocity,
                        selection_hash: selected.state_hash(),
                        last_frame: frame_nr,
                        had_candidates: !raw_candidates_all.is_empty(),
                        selection_active_at_press: selection.is_active(),
                    });
                    if let Some(m) = marquee {
                        ui.ctx().data_mut(|map| {
                            map.insert_temp(marquee_id, m);
                        });
                    }
                }
            }
        } else if !selection_active || raw_candidates_all.is_empty() {
            // 目标轨锁定/隐藏等不可框选时保留原有空白单击清空语义。
            selected.clear_rects();
            panel.dirty = true;
        }
    }

    // 框选手势：拖动期间只算选框几何与自动滚动，释放时一次性按原始音符
    // 采用/追加/减选共享 Selection；不逐帧扫描模型，也不在 Esc 时回滚数据。
    if let Some(m) = marquee {
        let mut end_marquee = false;
        if let Some(p) = pos {
            if down && !pressed {
                let (dx, _dy) = crate::widgets::auto_scroll::delta(ui, grid_area, p);
                if dx.is_finite() && dx != 0.0 {
                    // panels 侧把 scroll_x_delta 从 scroll_x 中减去；取反向
                    // 使拖到右缘时时间轴向右滚动（scroll_x 增大）。
                    auto_scroll_x = -dx;
                    ui.ctx().request_repaint();
                }
            }
            let clamped = p.clamp(grid_area.min, grid_area.max);
            let is_drag = (clamped - m.press_pos).length() >= super::constants::MARQUEE_THRESHOLD;
            let bounds = velocity_marquee_bounds(panel, grid_area, panel_rect, &m, p);
            if let Some(bounds) = bounds {
                if is_drag {
                    marquee_rect = Some(bounds.rect);
                }
                if released {
                    if is_drag {
                        let (cmd, shift) = ui.input(|i| {
                            (i.modifiers.command || i.modifiers.ctrl, i.modifiers.shift)
                        });
                        let subtract = shift && cmd;
                        let additive = !subtract && (shift || cmd);
                        let mode = if subtract {
                            VelocityMarqueeMode::Subtract
                        } else if additive {
                            VelocityMarqueeMode::Add
                        } else {
                            VelocityMarqueeMode::Replace
                        };
                        if let Some(midi_src) = midi {
                            let changed = apply_velocity_marquee_selection(
                                midi_src,
                                selected,
                                m.track,
                                bounds.tick_lo,
                                bounds.tick_hi,
                                bounds.velocity,
                                mode,
                            );
                            if changed {
                                panel.dirty = true;
                                ui.ctx().request_repaint();
                            }
                        }
                    } else {
                        // 空白单击：保留原有清空语义（带 Shift/Cmd 修饰时
                        // 遵循 PR/AM 框选规范，不误清空选区）。
                        let (cmd, shift) = ui.input(|i| {
                            (i.modifiers.command || i.modifiers.ctrl, i.modifiers.shift)
                        });
                        if !cmd && !shift && (!m.selection_active_at_press || !m.had_candidates) {
                            selected.clear_rects();
                            panel.dirty = true;
                            ui.ctx().request_repaint();
                        }
                    }
                    end_marquee = true;
                }
            } else if released {
                end_marquee = true;
            }
        } else if released {
            end_marquee = true;
        }
        if end_marquee {
            marquee_rect = None;
            ui.ctx().data_mut(|map| {
                map.remove::<VelocityMarqueeDrag>(marquee_id);
            });
            marquee = None;
        }
    }

    // 仅在结束手势时核对选区。版本或选区已变时不能恢复旧选区覆盖新状态。
    let escape_cancel =
        drag.is_some() && crate::escape::cancel_gesture_if_requested(ui.ctx(), true);
    if let Some(d) = &drag {
        let stale = d.revision != revision
            || ((released || escape_cancel)
                && !d.selection.matches(VelocitySelection {
                    selected,
                    pr_sel_rect,
                    pr_track_selected,
                }));
        if stale || escape_cancel {
            drag = None;
            let old = ui
                .ctx()
                .data_mut(|map| map.remove_temp::<Selection>(restore_id));
            if !stale && let Some(old) = old {
                *selected = old;
            }
            panel.dirty = true;
        }
    }

    if let Some(d) = drag.as_mut()
        && down
        && let Some(p) = pos
    {
        let v = velocity_after_drag(panel, panel_rect, d, p.y);
        if v != d.current_velocity {
            d.current_velocity = v;
            d.moved = true;
        }
    }

    if let Some(d) = &drag {
        let c = track_colors
            .get(d.track as usize)
            .copied()
            .unwrap_or([0.8, 0.8, 0.8, 1.0]);
        let color = crate::theme::rgba_to_color32((c[0], c[1], c[2], c[3]));
        let ppu = panel.base.pixels_per_tick;
        let x_offset = f64::from(grid_area.min.x) - panel.base.scroll_x;
        let preview_marker = |start_tick: u32, length: u32, velocity: u8| {
            let x = (x_offset + f64::from(start_tick) * ppu) as f32;
            let y = panel_rect.min.y + panel.velocity_to_y(MARKER_RADIUS, f32::from(velocity));
            let gate_w = (f64::from(length) * ppu) as f32;
            VelocityMarkerPreview {
                center: egui::pos2(x, y),
                radius: yinhe_types::velocity_marker_radius(MARKER_RADIUS, true),
                line_to: (gate_w > 0.5).then_some(egui::pos2(x + gate_w, y)),
                selected: true,
            }
        };
        let to_world = |start_tick: u32, length: u32, velocity: u8| VelocityWorldMarker {
            start_tick,
            length,
            velocity,
            selected: true,
        };
        let (markers, world) = if d.group {
            // 组拖动直接消费选区圆点与原始 gate，不再先构建底图完整绘制层
            // （合并线/跨轨遮挡/多类型排序）再过滤，只扫描被拖动轨道。
            let delta = i32::from(d.current_velocity) - i32::from(d.start_velocity);
            let mut dots: Vec<(u32, u32, u8)> = Vec::new();
            {
                #[cfg(feature = "tracy")]
                let _span = tracy_client::span!("AM::VelGhostVisit");
                if let Some(midi_src) = midi {
                    // `visible_tick_range(width)` 会自行扣除 left_panel_width，
                    // 必须传整块面板宽度；传 grid_area.width() 会扣两次下拉列宽，
                    // 漏掉内容区右侧的选区成员。
                    yinhe_wgpu::visit_selected_velocity_notes(
                        midi_src,
                        panel,
                        panel_rect.width(),
                        track_visible,
                        selected,
                        Some(d.track),
                        |_key, note| {
                            let length = note.end_tick.saturating_sub(note.start_tick);
                            let v = (i32::from(note.velocity) + delta).clamp(1, 127) as u8;
                            dots.push((note.start_tick, length, v));
                        },
                    );
                }
            }
            {
                #[cfg(feature = "tracy")]
                let _span = tracy_client::span!("AM::VelGhostSort");
                // 与底图选中层保持同一绘制顺序（tick 升序、同 tick 力度降序）：
                // Ghost 圆点带对比色外环，顺序变化会改变重叠处外环/填充的覆盖。
                dots.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| b.2.cmp(&a.2)));
            }
            if released {
                let mut markers = Vec::with_capacity(dots.len());
                let mut world = Vec::with_capacity(dots.len());
                for (tick, length, v) in dots {
                    markers.push(preview_marker(tick, length, v));
                    world.push(to_world(tick, length, v));
                }
                (markers, world)
            } else {
                let markers = dots
                    .into_iter()
                    .map(|(tick, length, v)| preview_marker(tick, length, v))
                    .collect();
                (markers, Vec::new())
            }
        } else {
            let length = d.end_tick.saturating_sub(d.start_tick);
            let markers = vec![preview_marker(d.start_tick, length, d.current_velocity)];
            let world = if released {
                vec![to_world(d.start_tick, length, d.current_velocity)]
            } else {
                Vec::new()
            };
            (markers, world)
        };
        preview = (!markers.is_empty()).then_some(VelocityPreview {
            markers,
            world,
            color,
        });
        tooltip = pos.map(|p| (d.start_tick, d.current_velocity as f32, p));

        if released {
            if d.moved && d.current_velocity != d.start_velocity {
                let delta = i32::from(d.current_velocity) - i32::from(d.start_velocity);
                if d.group {
                    if let Some(midi_src) = midi {
                        edits = collect_group_edits(
                            midi_src,
                            d.track,
                            selected,
                            pr_sel_rect,
                            pr_track_selected,
                            delta,
                        );
                    }
                    // 组编辑只提交实际扫描到的选区成员；目标失效时取消，
                    // 绝不回退去改命中的单音。
                } else {
                    edits.push((
                        VelocityEdit {
                            track: d.track,
                            start_tick: d.start_tick,
                            key: d.key,
                            velocity: d.current_velocity,
                        },
                        d.id,
                    ));
                }
            }
            drag = None;
            ui.ctx().data_mut(|map| map.remove::<Selection>(restore_id));
        }
    }

    let dragging = drag.is_some();
    let gesture_running = dragging || marquee.is_some();
    if let Some(d) = drag {
        ui.ctx().data_mut(|map| map.insert_temp(drag_id, d));
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    } else {
        ui.ctx().data_mut(|map| map.remove::<MarkerDrag>(drag_id));
        if hit.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
    }

    let hover_note = if !gesture_running {
        let hover_pair = raw_candidates_all
            .iter()
            .copied()
            .find(|(note, key)| {
                marker_in_selection(note, *key, selected, pr_sel_rect, pr_track_selected)
            })
            .or_else(|| raw_candidates_all.first().copied())
            .or(hit)
            .or_else(|| {
                // 悬停 gate 横线：只读/其他工具下也给出音符信息，不改变编辑权限。
                let empty_selected = Selection::default();
                let empty_rect = yinhe_editor_core::edit_state::SelRectState::default();
                let empty_tracks = std::collections::HashSet::new();
                pos.and_then(|p| {
                    hit_test_velocity_marker(
                        markers,
                        p,
                        grid_area,
                        panel_rect,
                        panel,
                        midi,
                        &empty_selected,
                        &empty_rect,
                        &empty_tracks,
                    )
                    .and_then(|m| resolve_marker_note(midi, m).map(|note| (note, m.key())))
                })
            });
        hover_pair.map(|(note, key)| hover_note_from_pair(note, key))
    } else {
        None
    };

    (
        edits,
        preview,
        tooltip,
        hover_note,
        marquee_rect,
        auto_scroll_x,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_core::Note;
    use yinhe_types::NoteBucket;

    struct MockSource {
        buckets: std::collections::HashMap<u8, NoteBucket>,
    }

    impl MockSource {
        fn key60(notes: Vec<Note>) -> Self {
            Self::new([(60, notes)])
        }

        fn new(groups: impl IntoIterator<Item = (u8, Vec<Note>)>) -> Self {
            Self {
                buckets: groups
                    .into_iter()
                    .map(|(key, notes)| (key, NoteBucket::from_sorted(notes)))
                    .collect(),
            }
        }
    }

    impl NoteSource for MockSource {
        fn key_notes(&self, key: u8) -> &NoteBucket {
            static EMPTY: std::sync::LazyLock<NoteBucket> =
                std::sync::LazyLock::new(NoteBucket::default);
            self.buckets.get(&key).unwrap_or(&EMPTY)
        }

        fn duration(&self) -> f64 {
            0.0
        }
    }

    fn note(track: u16, start: u32, end: u32, velocity: u8) -> Note {
        Note {
            id: start.saturating_add(u32::from(track)),
            start_tick: start,
            end_tick: end,
            velocity,
            track,
        }
    }

    fn empty_sel() -> yinhe_editor_core::edit_state::SelRectState {
        yinhe_editor_core::edit_state::SelRectState::default()
    }

    fn marker(tick: u32, length: u32, velocity: u8, track: u16, key: u8) -> VelocityBarInstance {
        VelocityBarInstance {
            tick,
            length,
            packed: VelocityBarInstance::pack(track, velocity, key),
            reserved: 0,
        }
    }

    #[test]
    fn select_press_writes_pr_selection() {
        let ctx = egui::Context::default();
        let mut panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        panel.base.pixels_per_tick = 1.0;
        let grid = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 80.0));
        let markers = vec![marker(100, 50, 64, 0, 60)];
        let src = MockSource::key60(vec![note(0, 100, 150, 64)]);
        let mut raw = egui::RawInput::default();
        raw.events
            .push(egui::Event::PointerMoved(egui::pos2(100.0, 40.0)));
        raw.events.push(egui::Event::PointerButton {
            pos: egui::pos2(100.0, 40.0),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        });
        let mut selected = Selection::default();
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let mut output = ctx.run_ui(raw, |ui| {
            let _ = handle_velocity_marker_interaction(
                ui,
                grid,
                grid,
                &mut panel,
                &markers,
                Some(&src),
                &[true; 4],
                &[],
                Some(0),
                Tool::Select,
                &mut selected,
                &[[0.8, 0.8, 0.8, 1.0]],
                0,
                &pr_sel,
                &tracks,
                0,
                0,
            );
        });
        output.textures_delta.clear();
        assert!(
            selected.contains(0, 100, 60),
            "点击力度 marker 应把对应音符写入 PR Selection"
        );
    }

    /// LOD 摘要没有保留某个音符时，圆点命中仍从原始音符分桶找到并编辑它。
    #[test]
    fn lod_omitted_marker_click_hits_original_note() {
        let ctx = egui::Context::default();
        let mut panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        panel.base.pixels_per_tick = 1.0;
        let src = MockSource::key60(vec![note(0, 100, 150, 64)]);
        let mut selected = Selection::default();
        let y = panel.velocity_to_y(MARKER_RADIUS, 64.0);
        let _ = marker_frame(
            &ctx,
            pointer_press(egui::pos2(100.0, y)),
            &mut panel,
            &[],
            &src,
            &mut selected,
            &empty_sel(),
            &Default::default(),
        );
        assert!(
            selected.contains(0, 100, 60),
            "摘要 marker 为空时也应命中原始音符圆点"
        );
    }

    #[test]
    fn marker_hit_prefers_circle_then_gate_line() {
        let mut panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        panel.base.pixels_per_tick = 1.0;
        let grid = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 80.0));
        let markers = vec![marker(100, 50, 64, 0, 60)];
        // 126 级映射：vel=64 → y=40。
        assert!(
            hit_test_velocity_marker(
                &markers,
                egui::pos2(100.0, 40.0),
                grid,
                grid,
                &panel,
                None,
                &Selection::default(),
                &empty_sel(),
                &std::collections::HashSet::new()
            )
            .is_some(),
            "圆点应命中"
        );
        assert!(
            hit_test_velocity_marker(
                &markers,
                egui::pos2(125.0, 40.0),
                grid,
                grid,
                &panel,
                None,
                &Selection::default(),
                &empty_sel(),
                &std::collections::HashSet::new()
            )
            .is_some(),
            "gate 横线应命中"
        );
        assert!(
            hit_test_velocity_marker(
                &markers,
                egui::pos2(100.0, 10.0),
                grid,
                grid,
                &panel,
                None,
                &Selection::default(),
                &empty_sel(),
                &std::collections::HashSet::new()
            )
            .is_none(),
            "远离 marker 不应命中"
        );
        assert!(
            hit_test_velocity_marker(
                &markers,
                egui::pos2(200.0, 40.0),
                grid,
                grid,
                &panel,
                None,
                &Selection::default(),
                &empty_sel(),
                &std::collections::HashSet::new()
            )
            .is_none(),
            "超出 gate 右端不应命中"
        );
    }

    #[test]
    fn circle_priority_beats_gate_line_and_selected_layer_wins() {
        let mut panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        panel.base.pixels_per_tick = 1.0;
        let grid = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(400.0, 80.0));
        // 后绘制的长音符 B 横线穿过 A 的圆心；命中圆心必须返回 A。
        let markers = vec![marker(100, 20, 64, 0, 60), marker(40, 200, 64, 1, 60)];
        let hit = hit_test_velocity_marker(
            &markers,
            egui::pos2(100.0, 40.0),
            grid,
            grid,
            &panel,
            None,
            &Selection::default(),
            &empty_sel(),
            &std::collections::HashSet::new(),
        )
        .expect("圆心应命中");
        assert_eq!(hit.tick, 100, "圆点优先于其他 marker 的 gate 横线");
    }

    #[test]
    fn marker_id_requires_unique_velocity_and_gate_match() {
        let ambiguous = MockSource::key60(vec![
            note(0, 100, 150, 64),
            Note {
                id: 999,
                ..note(0, 100, 150, 64)
            },
        ]);
        assert_eq!(
            resolve_marker_note(Some(&ambiguous), marker(100, 50, 64, 0, 60)).map(|n| n.id),
            None
        );

        let unique = MockSource::key60(vec![
            note(0, 100, 150, 64),
            Note {
                id: 999,
                ..note(0, 100, 151, 64)
            },
        ]);
        assert_eq!(
            resolve_marker_note(Some(&unique), marker(100, 50, 64, 0, 60)).map(|n| n.id),
            Some(100)
        );
    }

    #[test]
    fn marker_drag_cancels_when_members_change_before_release() {
        let ctx = egui::Context::default();
        let mut panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        panel.base.pixels_per_tick = 1.0;
        let src = MockSource::key60(vec![note(0, 100, 340, 40), note(0, 480, 720, 80)]);
        let markers = [marker(100, 240, 40, 0, 60)];
        let mut selected = Selection::default();
        selected.add_rect_track(100, 721, 60, 60, 0, 0);
        selected.set_members([100]);
        let start = egui::pos2(100.0, panel.velocity_to_y(MARKER_RADIUS, 40.0));
        let end = egui::pos2(100.0, panel.velocity_to_y(MARKER_RADIUS, 60.0));
        let mut frame = |events, selection: &mut Selection| {
            marker_frame(
                &ctx,
                events,
                &mut panel,
                &markers,
                &src,
                selection,
                &empty_sel(),
                &Default::default(),
            )
        };
        frame(pointer_press(start), &mut selected);
        frame(vec![egui::Event::PointerMoved(end)], &mut selected);
        selected.set_members([480]);
        assert!(frame(pointer_release(end), &mut selected).is_empty());
        assert!(selected.members_contains(480));
        assert!(!selected.members_contains(100));
    }

    #[test]
    fn marker_click_without_vertical_drag_keeps_original_velocity() {
        let panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        let rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 80.0));
        let y = panel.velocity_to_y(MARKER_RADIUS, 64.0);
        let drag = MarkerDrag {
            selection: std::sync::Arc::new(MarkerSelection::capture(VelocitySelection {
                selected: &Selection::default(),
                pr_sel_rect: &empty_sel(),
                pr_track_selected: &Default::default(),
            })),
            id: 1,
            track: 0,
            key: 60,
            start_tick: 100,
            end_tick: 150,
            start_y: y,
            start_velocity: 64,
            current_velocity: 64,
            moved: false,
            group: false,
            revision: 0,
        };
        assert_eq!(velocity_after_drag(&panel, rect, &drag, y), 64);
    }

    #[test]
    fn segment_hits_only_active_track_and_interpolates() {
        let src = MockSource::key60(vec![
            note(0, 100, 200, 64),
            note(1, 300, 400, 64), // 其他音轨：不命中
            note(0, 500, 600, 64),
        ]);
        let mut touched = HashMap::new();
        // 线段 tick 0 → 1000，value 0 → 100
        let sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let selected = Selection::default();
        collect_segment(
            &src,
            0,
            ((0.0, 0.0), (1000.0, 100.0)),
            0.0,
            &mut touched,
            VelocitySelection {
                pr_sel_rect: &sel,
                pr_track_selected: &tracks,
                selected: &selected,
            },
        );
        assert_eq!(touched.len(), 2);
        assert_eq!(touched[&100].new_velocity, 10);
        assert_eq!(touched[&500].new_velocity, 50);
    }

    #[test]
    fn zero_length_segment_uses_tolerance_and_start_value() {
        let src = MockSource::key60(vec![note(0, 100, 200, 64), note(0, 110, 200, 64)]);
        let mut touched = HashMap::new();
        // 单击 tick 105，容差 ±5：两条都命中，值都取单击值 80
        let sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let selected = Selection::default();
        collect_segment(
            &src,
            0,
            ((105.0, 80.0), (105.0, 80.0)),
            5.0,
            &mut touched,
            VelocitySelection {
                pr_sel_rect: &sel,
                pr_track_selected: &tracks,
                selected: &selected,
            },
        );
        assert_eq!(touched.len(), 2);
        assert_eq!(touched[&100].new_velocity, 80);
        assert_eq!(touched[&110].new_velocity, 80);
    }

    #[test]
    fn pencil_respects_explicit_selection_members() {
        let src = MockSource::key60(vec![note(0, 100, 200, 64), note(0, 110, 200, 64)]);
        let mut touched = HashMap::new();
        let pr_rect = empty_sel();
        let tracks = std::collections::HashSet::new();
        let mut selected = Selection::default();
        selected.add_rect_track(100, 201, 60, 60, 0, 0);
        selected.set_members([100]);
        collect_segment(
            &src,
            0,
            ((90.0, 80.0), (120.0, 80.0)),
            0.0,
            &mut touched,
            VelocitySelection {
                pr_sel_rect: &pr_rect,
                pr_track_selected: &tracks,
                selected: &selected,
            },
        );
        assert_eq!(touched.keys().copied().collect::<Vec<_>>(), vec![100]);
    }

    #[test]
    fn later_segment_overwrites_earlier() {
        let src = MockSource::key60(vec![note(0, 100, 200, 64)]);
        let mut touched = HashMap::new();
        let sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let selected = Selection::default();
        collect_segment(
            &src,
            0,
            ((0.0, 30.0), (200.0, 30.0)),
            0.0,
            &mut touched,
            VelocitySelection {
                pr_sel_rect: &sel,
                pr_track_selected: &tracks,
                selected: &selected,
            },
        );
        collect_segment(
            &src,
            0,
            ((200.0, 90.0), (0.0, 90.0)),
            0.0,
            &mut touched,
            VelocitySelection {
                pr_sel_rect: &sel,
                pr_track_selected: &tracks,
                selected: &selected,
            },
        );
        assert_eq!(touched[&100].new_velocity, 90, "回扫时后经过的值应覆盖前值");
    }

    #[test]
    fn velocity_clamped_to_valid_range() {
        let src = MockSource::key60(vec![note(0, 0, 100, 64), note(0, 1000, 1100, 64)]);
        let mut touched = HashMap::new();
        let sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let selected = Selection::default();
        collect_segment(
            &src,
            0,
            ((0.0, -50.0), (1000.0, 500.0)),
            0.0,
            &mut touched,
            VelocitySelection {
                pr_sel_rect: &sel,
                pr_track_selected: &tracks,
                selected: &selected,
            },
        );
        assert_eq!(touched[&0].new_velocity, 1);
        assert_eq!(touched[&1000].new_velocity, 127);
    }

    /// 跑一帧 marker 交互，返回本帧提交的编辑。
    #[allow(clippy::too_many_arguments)]
    fn marker_frame_full(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        panel: &mut AutomationPanelView,
        markers: &[VelocityBarInstance],
        src: &dyn NoteSource,
        selected: &mut Selection,
        pr_sel: &yinhe_editor_core::edit_state::SelRectState,
        tracks: &std::collections::HashSet<u16>,
    ) -> (Vec<(VelocityEdit, u32)>, Option<VelocityPreview>) {
        let grid = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 80.0));
        let raw = egui::RawInput {
            events,
            ..Default::default()
        };
        let mut edits = Vec::new();
        let mut preview = None;
        let mut output = ctx.run_ui(raw, |ui| {
            let (frame_edits, frame_preview, _, _, _, _) = handle_velocity_marker_interaction(
                ui,
                grid,
                grid,
                panel,
                markers,
                Some(src),
                &[true; 4],
                &[],
                Some(0),
                Tool::Select,
                selected,
                &[[0.8, 0.8, 0.8, 1.0]],
                0,
                pr_sel,
                tracks,
                0,
                0,
            );
            edits = frame_edits;
            preview = frame_preview;
        });
        output.textures_delta.clear();
        (edits, preview)
    }

    #[allow(clippy::too_many_arguments)]
    fn marker_frame(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        panel: &mut AutomationPanelView,
        markers: &[VelocityBarInstance],
        src: &dyn NoteSource,
        selected: &mut Selection,
        pr_sel: &yinhe_editor_core::edit_state::SelRectState,
        tracks: &std::collections::HashSet<u16>,
    ) -> Vec<(VelocityEdit, u32)> {
        marker_frame_full(ctx, events, panel, markers, src, selected, pr_sel, tracks).0
    }

    fn pointer_press(pos: egui::Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
        ]
    }

    fn pointer_release(pos: egui::Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            },
        ]
    }

    /// A07：框选 a、b 后拖 a 的圆点，整组相对位移，未选中的 c 不动。
    #[test]
    fn marker_drag_moves_selected_group_only() {
        let ctx = egui::Context::default();
        let mut panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        panel.base.pixels_per_tick = 1.0;
        let a = note(0, 100, 340, 40);
        let b = note(0, 480, 720, 120);
        // 同起点的 c 换成不同 id：note() 默认 id=start+track，会与 a 撞号。
        let c = Note {
            id: 700,
            ..note(0, 100, 340, 70)
        };
        let src = MockSource::new([(60, vec![a]), (62, vec![c]), (64, vec![b])]);
        let markers = vec![marker(100, 240, 40, 0, 60), marker(480, 240, 120, 0, 64)];
        let mut selected = Selection::default();
        selected.add_rect_track(100, 721, 60, 64, 0, 0);
        selected.set_members([a.id, b.id]);
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let y0 = panel.velocity_to_y(MARKER_RADIUS, 40.0);
        let y1 = panel.velocity_to_y(MARKER_RADIUS, 60.0);

        let press = pointer_press(egui::pos2(100.0, y0));
        let edits = marker_frame(
            &ctx,
            press,
            &mut panel,
            &markers,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        assert!(edits.is_empty(), "按下当帧不提交");
        assert!(
            selected.members_contains(b.id),
            "命中已选成员时不得清掉其他成员"
        );

        let moved = vec![egui::Event::PointerMoved(egui::pos2(100.0, y1))];
        let edits = marker_frame(
            &ctx,
            moved,
            &mut panel,
            &markers,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        assert!(edits.is_empty(), "拖动中不提交");

        let release = pointer_release(egui::pos2(100.0, y1));
        let edits = marker_frame(
            &ctx,
            release,
            &mut panel,
            &markers,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let by_id: HashMap<u32, u8> = edits
            .iter()
            .map(|(edit, id)| (*id, edit.velocity))
            .collect();
        assert_eq!(by_id.get(&a.id), Some(&60), "+20 → 40+20");
        assert_eq!(by_id.get(&b.id), Some(&127), "整组同位移，120+20 夹到 127");
        assert!(!by_id.contains_key(&c.id), "同框但未选中的 c 不得被改");
        assert_eq!(edits.len(), 2, "只提交组内两个目标");
    }

    /// 框选组拖动时预览整个选中组，而不只画命中的单个圆点。
    #[test]
    fn marker_drag_preview_includes_selected_group() {
        let ctx = egui::Context::default();
        let mut panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        panel.base.pixels_per_tick = 1.0;
        let a = note(0, 100, 340, 40);
        let b = note(0, 480, 720, 120);
        let src = MockSource::new([(60, vec![a]), (64, vec![b])]);
        let markers = vec![marker(100, 240, 40, 0, 60), marker(480, 240, 120, 0, 64)];
        let mut selected = Selection::default();
        selected.add_rect_track(100, 721, 60, 64, 0, 0);
        selected.set_members([a.id, b.id]);
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let y0 = panel.velocity_to_y(MARKER_RADIUS, 40.0);
        let y1 = panel.velocity_to_y(MARKER_RADIUS, 60.0);
        let _ = marker_frame_full(
            &ctx,
            pointer_press(egui::pos2(100.0, y0)),
            &mut panel,
            &markers,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let (_, preview) = marker_frame_full(
            &ctx,
            vec![egui::Event::PointerMoved(egui::pos2(100.0, y1))],
            &mut panel,
            &markers,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let preview = preview.expect("拖动中应有预览");
        assert_eq!(preview.markers.len(), 2, "组内两个成员都应预览");
        assert!(preview.markers.iter().all(|m| m.selected));
    }

    /// 组拖预览的可见范围按整块面板宽度求：left_panel_width 只扣一次，
    /// 内容区右边缘的选区成员不能被漏掉。
    #[test]
    fn marker_drag_preview_group_uses_full_panel_width() {
        let ctx = egui::Context::default();
        let mut panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        panel.base.pixels_per_tick = 1.0;
        panel.base.left_panel_width = 80.0;
        let a = note(0, 100, 340, 40);
        // 圆点在 x = 80 + 700 = 780，位于内容区右侧。
        let b = note(0, 700, 760, 120);
        let src = MockSource::new([(60, vec![a]), (64, vec![b])]);
        let markers = vec![marker(100, 240, 40, 0, 60), marker(700, 60, 120, 0, 64)];
        let mut selected = Selection::default();
        selected.add_rect_track(100, 761, 60, 64, 0, 0);
        selected.set_members([a.id, b.id]);
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let panel_rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 80.0));
        let grid_area = egui::Rect::from_min_max(egui::pos2(80.0, 0.0), egui::pos2(800.0, 80.0));
        let y0 = panel.velocity_to_y(MARKER_RADIUS, 40.0);
        let y1 = panel.velocity_to_y(MARKER_RADIUS, 60.0);
        let run = |events: Vec<egui::Event>,
                   panel: &mut AutomationPanelView,
                   selected: &mut Selection| {
            let raw = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut preview = None;
            let mut output = ctx.run_ui(raw, |ui| {
                let (_, frame_preview, _, _, _, _) = handle_velocity_marker_interaction(
                    ui,
                    grid_area,
                    panel_rect,
                    panel,
                    &markers,
                    Some(&src),
                    &[true; 4],
                    &[],
                    Some(0),
                    Tool::Select,
                    selected,
                    &[[0.8, 0.8, 0.8, 1.0]],
                    0,
                    &pr_sel,
                    &tracks,
                    0,
                    0,
                );
                preview = frame_preview;
            });
            output.textures_delta.clear();
            preview
        };
        let _ = run(
            pointer_press(egui::pos2(180.0, y0)),
            &mut panel,
            &mut selected,
        );
        let preview = run(
            vec![egui::Event::PointerMoved(egui::pos2(180.0, y1))],
            &mut panel,
            &mut selected,
        )
        .expect("拖动中应有预览");
        assert_eq!(preview.markers.len(), 2, "右边缘选区成员也必须进入组拖预览");
    }

    /// 松手交接预览与底图共用内容区原点：整块面板矩形 + left_panel_width。
    #[test]
    fn preview_from_world_respects_left_panel_width() {
        let mut panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        panel.base.pixels_per_tick = 0.5;
        panel.base.scroll_x = 20.0;
        panel.base.left_panel_width = 80.0;
        let panel_rect = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(800.0, 80.0));
        let preview = preview_from_world(
            &panel,
            panel_rect,
            egui::Color32::WHITE,
            &[VelocityWorldMarker {
                start_tick: 200,
                length: 100,
                velocity: 64,
                selected: false,
            }],
        );
        let center = preview.markers[0].center;
        assert_eq!(
            center.x,
            panel_rect.min.x + panel.left_panel_width() + 200.0 * 0.5 - 20.0,
            "松手交接预览必须包含内容区左偏移"
        );
        assert_eq!(
            center.y,
            panel_rect.min.y + panel.velocity_to_y(MARKER_RADIUS, 64.0)
        );
    }

    /// 同轨、不同键、同起点、同力度的重叠圆点：选中 A 后拖圆点只改 A。
    #[test]
    fn marker_drag_selected_overlap_ignores_other_key() {
        let ctx = egui::Context::default();
        let mut panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        panel.base.pixels_per_tick = 1.0;
        let a = note(0, 100, 200, 64);
        let b = note(0, 100, 200, 64);
        // 同起点/轨道会被 note() 分配同 id；显式指定不同 id。
        let b = Note { id: 777, ..b };
        let src = MockSource::new([(60, vec![a]), (62, vec![b])]);
        let markers = vec![marker(100, 100, 64, 0, 60), marker(100, 100, 64, 0, 62)];
        let mut selected = Selection::default();
        selected.add_rect_track(100, 201, 62, 62, 0, 0);
        selected.set_members([b.id]);
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let y0 = panel.velocity_to_y(MARKER_RADIUS, 64.0);
        let y1 = panel.velocity_to_y(MARKER_RADIUS, 84.0);
        let _ = marker_frame(
            &ctx,
            pointer_press(egui::pos2(100.0, y0)),
            &mut panel,
            &markers,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let _ = marker_frame(
            &ctx,
            vec![egui::Event::PointerMoved(egui::pos2(100.0, y1))],
            &mut panel,
            &markers,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let edits = marker_frame(
            &ctx,
            pointer_release(egui::pos2(100.0, y1)),
            &mut panel,
            &markers,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let by_id: HashMap<u32, u8> = edits
            .iter()
            .map(|(edit, id)| (*id, edit.velocity))
            .collect();
        assert_eq!(by_id.len(), 1, "只提交选中的 B: {edits:?}");
        assert_eq!(by_id.get(&b.id), Some(&84));
        assert!(!by_id.contains_key(&a.id), "未选中的 A 不得被改");
        assert!(selected.members_contains(b.id));
    }

    /// 单选 A 时拖动未选中的 B：不修改 B，也不把选区塌缩成 B。
    #[test]
    fn marker_drag_active_selection_ignores_unselected_note() {
        let ctx = egui::Context::default();
        let mut panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        panel.base.pixels_per_tick = 1.0;
        let a = note(0, 100, 200, 64);
        let b = Note {
            id: 778,
            ..note(0, 300, 400, 64)
        };
        let src = MockSource::new([(60, vec![a]), (62, vec![b])]);
        let markers = vec![marker(100, 100, 64, 0, 60), marker(300, 100, 64, 0, 62)];
        let mut selected = Selection::default();
        selected.add_rect_track(100, 201, 60, 60, 0, 0);
        selected.set_members([a.id]);
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let y0 = panel.velocity_to_y(MARKER_RADIUS, 64.0);
        let y1 = panel.velocity_to_y(MARKER_RADIUS, 84.0);
        let _ = marker_frame(
            &ctx,
            pointer_press(egui::pos2(300.0, y0)),
            &mut panel,
            &markers,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let _ = marker_frame(
            &ctx,
            vec![egui::Event::PointerMoved(egui::pos2(300.0, y1))],
            &mut panel,
            &markers,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let edits = marker_frame(
            &ctx,
            pointer_release(egui::pos2(300.0, y1)),
            &mut panel,
            &markers,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        assert!(edits.is_empty(), "选区外音符不得被修改: {edits:?}");
    }

    /// 显式空成员集：任何力度拖动都不修改音符。
    #[test]
    fn marker_edit_rejects_explicit_empty_members() {
        let ctx = egui::Context::default();
        let mut panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        panel.base.pixels_per_tick = 1.0;
        let b = note(0, 100, 200, 64);
        let src = MockSource::key60(vec![b]);
        let markers = vec![marker(100, 100, 64, 0, 60)];
        let mut selected = Selection::default();
        selected.add_rect_track(100, 201, 60, 60, 0, 0);
        selected.set_members([]);
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let y0 = panel.velocity_to_y(MARKER_RADIUS, 64.0);
        let y1 = panel.velocity_to_y(MARKER_RADIUS, 84.0);
        let _ = marker_frame(
            &ctx,
            pointer_press(egui::pos2(100.0, y0)),
            &mut panel,
            &markers,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let _ = marker_frame(
            &ctx,
            vec![egui::Event::PointerMoved(egui::pos2(100.0, y1))],
            &mut panel,
            &markers,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let edits = marker_frame(
            &ctx,
            pointer_release(egui::pos2(100.0, y1)),
            &mut panel,
            &markers,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        assert!(edits.is_empty());
    }

    /// 合并线实例不参与命中，圆点与原始长度 gate 仍由实际 marker 命中。
    #[test]
    fn merged_line_instance_does_not_steal_hit() {
        let mut panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        panel.base.pixels_per_tick = 1.0;
        let grid = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 80.0));
        let mut line = marker(50, 100, 64, 0, 0);
        line.reserved = 2;
        let mut dot = marker(100, 50, 64, 0, 60);
        dot.reserved = 4;
        let markers = [line, dot];
        let y = panel.velocity_to_y(MARKER_RADIUS, 64.0);
        let hit = hit_test_velocity_marker(
            &markers,
            egui::pos2(100.0, y),
            grid,
            grid,
            &panel,
            None,
            &Selection::default(),
            &empty_sel(),
            &std::collections::HashSet::new(),
        )
        .expect("圆点应命中");
        assert_eq!(hit.reserved & 4, 4, "应返回真实圆点而非合并线");
        let line_hit = hit_test_velocity_marker(
            &markers,
            egui::pos2(125.0, y),
            grid,
            grid,
            &panel,
            None,
            &Selection::default(),
            &empty_sel(),
            &std::collections::HashSet::new(),
        )
        .expect("gate 横线应命中");
        assert_eq!(line_hit.tick, 100);
    }

    /// 无主编辑轨（未选音轨 / Master / 隐藏 / 锁定）时 AM 力度只读：不写选区、不提交编辑。
    #[test]
    fn marker_without_active_track_is_readonly() {
        let ctx = egui::Context::default();
        let mut panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        panel.base.pixels_per_tick = 1.0;
        let grid = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 80.0));
        let a = note(0, 100, 200, 64);
        let src = MockSource::key60(vec![a]);
        let markers = vec![marker(100, 100, 64, 0, 60)];
        let mut selected = Selection::default();
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let y0 = panel.velocity_to_y(MARKER_RADIUS, 64.0);
        let y1 = panel.velocity_to_y(MARKER_RADIUS, 84.0);
        let mut run = |events| {
            let raw = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut edits = Vec::new();
            let mut hover_note = None;
            let mut out = ctx.run_ui(raw, |ui| {
                let (e, _, _, hover, _, _) = handle_velocity_marker_interaction(
                    ui,
                    grid,
                    grid,
                    &mut panel,
                    &markers,
                    Some(&src),
                    &[true; 4],
                    &[],
                    None,
                    Tool::Select,
                    &mut selected,
                    &[[0.8, 0.8, 0.8, 1.0]],
                    0,
                    &pr_sel,
                    &tracks,
                    0,
                    0,
                );
                edits = e;
                hover_note = hover;
            });
            out.textures_delta.clear();
            (edits, hover_note)
        };
        let (_, hover) = run(pointer_press(egui::pos2(100.0, y0)));
        assert!(hover.is_some(), "只读时仍可悬停显示音符信息");
        run(vec![egui::Event::PointerMoved(egui::pos2(100.0, y1))]);
        let (edits, _) = run(pointer_release(egui::pos2(100.0, y1)));
        assert!(edits.is_empty(), "无主轨时不得提交力度编辑");
        assert!(selected.is_empty(), "只读不得改写 PR 选区");
    }

    /// 当前主编辑轨为 0 时，命中其他可见轨道的力度 marker 不得编辑或选中它。
    #[test]
    fn marker_ignores_other_track_when_active_track_selected() {
        let ctx = egui::Context::default();
        let mut panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        panel.base.pixels_per_tick = 1.0;
        let grid = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 80.0));
        let b = note(1, 100, 200, 64);
        let src = MockSource::new([(62, vec![b])]);
        let markers = vec![marker(100, 100, 64, 1, 62)];
        let mut selected = Selection::default();
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let y0 = panel.velocity_to_y(MARKER_RADIUS, 64.0);
        let y1 = panel.velocity_to_y(MARKER_RADIUS, 84.0);
        let mut run = |events| {
            let raw = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut edits = Vec::new();
            let mut out = ctx.run_ui(raw, |ui| {
                let (e, _, _, _, _, _) = handle_velocity_marker_interaction(
                    ui,
                    grid,
                    grid,
                    &mut panel,
                    &markers,
                    Some(&src),
                    &[true; 4],
                    &[],
                    Some(0),
                    Tool::Select,
                    &mut selected,
                    &[[0.8, 0.8, 0.8, 1.0]],
                    0,
                    &pr_sel,
                    &tracks,
                    0,
                    0,
                );
                edits = e;
            });
            out.textures_delta.clear();
            edits
        };
        run(pointer_press(egui::pos2(100.0, y0)));
        run(vec![egui::Event::PointerMoved(egui::pos2(100.0, y1))]);
        let edits = run(pointer_release(egui::pos2(100.0, y1)));
        assert!(edits.is_empty(), "不能编辑其他音轨的力度");
        assert!(!selected.contains(1, 100, 62), "不能选中其他音轨音符");
    }

    /// 渲染 marker 命中：选中层优先于后绘制的未选中层，横线亦同。
    #[test]
    fn marker_hit_selected_layer_wins_over_drawn_order() {
        let mut panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        panel.base.pixels_per_tick = 1.0;
        let grid = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 80.0));
        let a = marker(100, 50, 64, 0, 60);
        let b = marker(100, 50, 64, 1, 62);
        let markers = [a, b];
        let note_a = note(0, 100, 150, 64);
        let note_b = Note {
            id: 222,
            ..note(1, 100, 150, 64)
        };
        let src = MockSource::new([(60, vec![note_a]), (62, vec![note_b])]);
        let mut sel = Selection::default();
        sel.add_rect_track(100, 151, 60, 60, 0, 0);
        sel.set_members([note_a.id]);
        let hit = hit_test_velocity_marker(
            &markers,
            egui::pos2(100.0, panel.velocity_to_y(MARKER_RADIUS, 64.0)),
            grid,
            grid,
            &panel,
            Some(&src),
            &sel,
            &empty_sel(),
            &std::collections::HashSet::new(),
        )
        .expect("应命中");
        assert_eq!(hit.track(), 0, "选中的 A 优先，即使 B 后绘制");
    }

    /// 力度 1 现在可见、可命中、可编辑，且 1/127 都落在留白内。
    #[test]
    fn velocity_one_is_editable_and_edges_leave_marker_pad() {
        let mut panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        panel.base.pixels_per_tick = 1.0;
        let grid = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 80.0));
        for velocity in [1u8, 127] {
            let markers = vec![marker(100, 50, velocity, 0, 60)];
            let y = panel.velocity_to_y(MARKER_RADIUS, f32::from(velocity));
            assert!(y >= yinhe_types::velocity_marker_pad(MARKER_RADIUS));
            assert!(y <= 80.0 - yinhe_types::velocity_marker_pad(MARKER_RADIUS) + 0.01);
            assert!(
                hit_test_velocity_marker(
                    &markers,
                    egui::pos2(100.0, y),
                    grid,
                    grid,
                    &panel,
                    None,
                    &Selection::default(),
                    &empty_sel(),
                    &std::collections::HashSet::new()
                )
                .is_some(),
                "vel={velocity} 的圆点应可命中"
            );
        }
    }

    /// 力度筛选跨越边界：提交按按下时的原值判定，不因新值越界而掉队。
    #[test]
    fn marker_drag_keeps_members_crossing_velocity_filter() {
        let ctx = egui::Context::default();
        let mut panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        panel.base.pixels_per_tick = 1.0;
        let a = note(0, 100, 340, 40);
        let src = MockSource::new([(60, vec![a])]);
        let markers = vec![marker(100, 240, 40, 0, 60)];
        let mut selected = Selection::default();
        selected.add_rect_track(100, 341, 60, 60, 0, 0);
        selected.set_members([a.id]);
        selected.filter.velocity = Some((1, 50));
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let y0 = panel.velocity_to_y(MARKER_RADIUS, 40.0);
        let y1 = panel.velocity_to_y(MARKER_RADIUS, 60.0);

        marker_frame(
            &ctx,
            pointer_press(egui::pos2(100.0, y0)),
            &mut panel,
            &markers,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        marker_frame(
            &ctx,
            vec![egui::Event::PointerMoved(egui::pos2(100.0, y1))],
            &mut panel,
            &markers,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let edits = marker_frame(
            &ctx,
            pointer_release(egui::pos2(100.0, y1)),
            &mut panel,
            &markers,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].0.velocity, 60, "40→60 越过筛选上界仍应提交");
    }

    /// Esc 取消：不提交、不写历史，并恢复按下时被塌缩的旧选区。
    #[test]
    fn unselected_marker_drag_keeps_selection_and_cancels() {
        let ctx = egui::Context::default();
        let mut panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        panel.base.pixels_per_tick = 1.0;
        let a = note(0, 100, 340, 40);
        let b = note(0, 480, 720, 120);
        let src = MockSource::new([(60, vec![a]), (64, vec![b])]);
        let markers = vec![marker(100, 240, 40, 0, 60)];
        let mut selected = Selection::default();
        selected.add_rect_track(480, 721, 64, 64, 0, 0);
        selected.set_members([b.id]);
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let y0 = panel.velocity_to_y(MARKER_RADIUS, 40.0);
        let y1 = panel.velocity_to_y(MARKER_RADIUS, 60.0);

        marker_frame(
            &ctx,
            pointer_press(egui::pos2(100.0, y0)),
            &mut panel,
            &markers,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        assert!(
            selected.members_contains(b.id) && !selected.members_contains(a.id),
            "已有选区时按未选中的 marker 不塌缩选区，也不开始拖动"
        );
        marker_frame(
            &ctx,
            vec![egui::Event::PointerMoved(egui::pos2(100.0, y1))],
            &mut panel,
            &markers,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        marker_frame(
            &ctx,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            }],
            &mut panel,
            &markers,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let edits = marker_frame(
            &ctx,
            pointer_release(egui::pos2(100.0, y1)),
            &mut panel,
            &markers,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        assert!(edits.is_empty(), "未选中 marker 不进入拖动，也不提交");
        assert!(
            selected.members_contains(b.id) && !selected.members_contains(a.id),
            "原选区保持不变"
        );
    }

    /// 组拖 Ghost 提前按目标轨道过滤：多轨选区只预览被拖动轨道，
    /// 松手帧 world 与拖动 markers 同序同值；提交编辑仍只针对目标轨道成员。
    #[test]
    fn marker_drag_preview_group_filters_other_tracks_and_matches_world() {
        let ctx = egui::Context::default();
        let mut panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        panel.base.pixels_per_tick = 1.0;
        panel.base.left_panel_width = 80.0;
        let a = note(0, 100, 340, 40);
        let b = note(1, 700, 760, 120);
        let src = MockSource::new([(60, vec![a]), (64, vec![b])]);
        let markers = vec![marker(100, 240, 40, 0, 60), marker(700, 60, 120, 1, 64)];
        let mut selected = Selection::default();
        selected.add_rect_track(100, 761, 60, 64, 0, 1);
        selected.set_members([a.id, b.id]);
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let panel_rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 80.0));
        let grid_area = egui::Rect::from_min_max(egui::pos2(80.0, 0.0), egui::pos2(800.0, 80.0));
        let y0 = panel.velocity_to_y(MARKER_RADIUS, 40.0);
        let y1 = panel.velocity_to_y(MARKER_RADIUS, 60.0);
        let run = |events: Vec<egui::Event>,
                   panel: &mut AutomationPanelView,
                   selected: &mut Selection| {
            let raw = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut out = (Vec::new(), None);
            let mut output = ctx.run_ui(raw, |ui| {
                let (edits, preview, _, _, _, _) = handle_velocity_marker_interaction(
                    ui,
                    grid_area,
                    panel_rect,
                    panel,
                    &markers,
                    Some(&src),
                    &[true; 4],
                    &[],
                    Some(0),
                    Tool::Select,
                    selected,
                    &[[0.8, 0.8, 0.8, 1.0]],
                    0,
                    &pr_sel,
                    &tracks,
                    0,
                    0,
                );
                out = (edits, preview);
            });
            output.textures_delta.clear();
            out
        };
        let _ = run(
            pointer_press(egui::pos2(180.0, y0)),
            &mut panel,
            &mut selected,
        );
        let (_, preview) = run(
            vec![egui::Event::PointerMoved(egui::pos2(180.0, y1))],
            &mut panel,
            &mut selected,
        );
        let preview = preview.expect("拖动中应有预览");
        assert_eq!(preview.markers.len(), 1, "仅目标轨道成员进入组拖 Ghost");
        assert!(preview.world.is_empty(), "拖动中不构建松手 world");

        let (edits, release) = run(
            pointer_release(egui::pos2(180.0, y1)),
            &mut panel,
            &mut selected,
        );
        let release = release.expect("松手帧保留预览");
        assert_eq!(release.markers.len(), 1);
        assert_eq!(release.world.len(), 1);
        assert_eq!(release.world[0].start_tick, a.start_tick);
        assert_eq!(release.world[0].length, a.end_tick - a.start_tick);
        assert_eq!(release.world[0].velocity, 60);
        assert_eq!(edits.len(), 1, "只提交目标轨道成员");
        assert_eq!(edits[0].0.track, 0);
    }

    /// 两个完全重合、身份不同的选中音符：预览沿用历史单实例去重，
    /// 松手提交仍按身份分别产生编辑，不改变编辑成员语义。
    #[test]
    fn marker_drag_identical_overlap_preview_dedups_but_submits_both_ids() {
        let ctx = egui::Context::default();
        let mut panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        panel.base.pixels_per_tick = 1.0;
        let a = Note {
            id: 100,
            ..note(0, 500, 700, 40)
        };
        let b = Note {
            id: 101,
            ..note(0, 500, 700, 40)
        };
        let src = MockSource::new([(60, vec![a, b])]);
        let markers = vec![marker(500, 200, 40, 0, 60)];
        let mut selected = Selection::default();
        selected.add_rect_track(500, 701, 60, 60, 0, 0);
        selected.set_members([100, 101]);
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let grid = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 80.0));
        let y0 = panel.velocity_to_y(MARKER_RADIUS, 40.0);
        let y1 = panel.velocity_to_y(MARKER_RADIUS, 60.0);
        let run = |events: Vec<egui::Event>,
                   panel: &mut AutomationPanelView,
                   selected: &mut Selection| {
            let raw = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut out = (Vec::new(), None);
            let mut output = ctx.run_ui(raw, |ui| {
                let (edits, preview, _, _, _, _) = handle_velocity_marker_interaction(
                    ui,
                    grid,
                    grid,
                    panel,
                    &markers,
                    Some(&src),
                    &[true; 4],
                    &[],
                    Some(0),
                    Tool::Select,
                    selected,
                    &[[0.8, 0.8, 0.8, 1.0]],
                    0,
                    &pr_sel,
                    &tracks,
                    0,
                    0,
                );
                out = (edits, preview);
            });
            output.textures_delta.clear();
            out
        };
        let _ = run(
            pointer_press(egui::pos2(500.0, y0)),
            &mut panel,
            &mut selected,
        );
        let (_, preview) = run(
            vec![egui::Event::PointerMoved(egui::pos2(500.0, y1))],
            &mut panel,
            &mut selected,
        );
        assert_eq!(
            preview.expect("拖动中应有预览").markers.len(),
            1,
            "完全重合的同属性音符只生成一个预览实例"
        );
        let (edits, _) = run(
            pointer_release(egui::pos2(500.0, y1)),
            &mut panel,
            &mut selected,
        );
        let ids: std::collections::HashSet<u32> = edits.iter().map(|(_, id)| *id).collect();
        assert_eq!(ids.len(), 2, "提交仍按两个音符身份各产生一次编辑");
        assert!(ids.contains(&100) && ids.contains(&101));
    }

    /// 组拖 Ghost 保持底图选中层绘制顺序：tick 升序，同 tick 力度降序
    /// （力度越大 y 越小，绘制在后/在上），避免重叠外环与填充覆盖变化。
    #[test]
    fn marker_drag_preview_group_keeps_base_draw_order() {
        let ctx = egui::Context::default();
        let mut panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        panel.base.pixels_per_tick = 1.0;
        let a = note(0, 500, 700, 40);
        let b = note(0, 500, 620, 100);
        let c = note(0, 600, 800, 90);
        let src = MockSource::new([(60, vec![a]), (62, vec![b]), (64, vec![c])]);
        let markers = vec![
            marker(500, 200, 40, 0, 60),
            marker(500, 120, 100, 0, 62),
            marker(600, 200, 90, 0, 64),
        ];
        let mut selected = Selection::default();
        selected.add_rect_track(500, 801, 60, 64, 0, 0);
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let grid = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 80.0));
        let y0 = panel.velocity_to_y(MARKER_RADIUS, 40.0);
        let y1 = panel.velocity_to_y(MARKER_RADIUS, 60.0);
        let run = |events: Vec<egui::Event>,
                   panel: &mut AutomationPanelView,
                   selected: &mut Selection| {
            let raw = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut preview = None;
            let mut output = ctx.run_ui(raw, |ui| {
                let (_, p, _, _, _, _) = handle_velocity_marker_interaction(
                    ui,
                    grid,
                    grid,
                    panel,
                    &markers,
                    Some(&src),
                    &[true; 4],
                    &[],
                    Some(0),
                    Tool::Select,
                    selected,
                    &[[0.8, 0.8, 0.8, 1.0]],
                    0,
                    &pr_sel,
                    &tracks,
                    0,
                    0,
                );
                preview = p;
            });
            output.textures_delta.clear();
            preview
        };
        let _ = run(
            pointer_press(egui::pos2(500.0, y0)),
            &mut panel,
            &mut selected,
        );
        let preview = run(
            vec![egui::Event::PointerMoved(egui::pos2(500.0, y1))],
            &mut panel,
            &mut selected,
        )
        .expect("拖动中应有预览");
        assert_eq!(preview.markers.len(), 3);
        let m = &preview.markers;
        assert_eq!(m[0].center.x, m[1].center.x, "同 tick 两个圆点同 x");
        assert!(
            m[0].center.y < m[1].center.y,
            "同 tick 力度大（y 小）的先画在底层：{m:?}"
        );
        assert!(m[2].center.x > m[0].center.x, "tick 升序排列");
    }
    // ── AM 力度框选测试基础设施 ────────────────────────────────────────────

    #[derive(Default)]
    struct MarqueeOut {
        edits: Vec<(VelocityEdit, u32)>,
        preview: Option<VelocityPreview>,
        marquee_rect: Option<egui::Rect>,
        auto_scroll_x: f32,
        hover: Option<VelocityHoverNote>,
    }

    fn velocity_panel(
        height: f32,
        ppu: f64,
        left_panel_width: f32,
        scroll_x: f64,
        value_zoom: f32,
        value_scroll: f32,
    ) -> AutomationPanelView {
        let mut panel = AutomationPanelView {
            panel_height: height,
            show_velocity: true,
            value_zoom,
            value_scroll,
            ..Default::default()
        };
        panel.base.pixels_per_tick = ppu;
        panel.base.left_panel_width = left_panel_width;
        panel.base.scroll_x = scroll_x;
        panel
    }

    fn panel_rect_for(panel: &AutomationPanelView) -> egui::Rect {
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, panel.panel_height))
    }

    fn grid_area_for(panel: &AutomationPanelView) -> egui::Rect {
        let panel_rect = panel_rect_for(panel);
        egui::Rect::from_min_max(
            egui::pos2(
                panel_rect.min.x + panel.left_panel_width(),
                panel_rect.min.y,
            ),
            panel_rect.max,
        )
    }

    fn tick_screen_x(panel: &AutomationPanelView, tick: f64) -> f32 {
        (f64::from(grid_area_for(panel).min.x) + tick * panel.base.pixels_per_tick
            - panel.base.scroll_x) as f32
    }

    fn velocity_screen_y(panel: &AutomationPanelView, velocity: f32) -> f32 {
        panel_rect_for(panel).min.y + panel.velocity_to_y(MARKER_RADIUS, velocity)
    }

    fn press_mods(pos: egui::Pos2, mods: egui::Modifiers) -> Vec<egui::Event> {
        vec![
            egui::Event::ModifiersChanged(mods),
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: mods,
            },
        ]
    }

    fn release_mods(pos: egui::Pos2, mods: egui::Modifiers) -> Vec<egui::Event> {
        vec![
            egui::Event::ModifiersChanged(mods),
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: mods,
            },
        ]
    }

    #[allow(clippy::too_many_arguments)]
    fn run_marquee_full(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        panel: &mut AutomationPanelView,
        markers: &[VelocityBarInstance],
        src: Option<&dyn NoteSource>,
        track_visible: &[bool],
        track_locked: &[bool],
        active_track: Option<u16>,
        tool: Tool,
        selected: &mut Selection,
        pr_sel: &yinhe_editor_core::edit_state::SelRectState,
        tracks: &std::collections::HashSet<u16>,
        doc_id: u64,
        revision: u64,
        panel_index: usize,
    ) -> MarqueeOut {
        let grid = grid_area_for(panel);
        let panel_rect = panel_rect_for(panel);
        let raw = egui::RawInput {
            events,
            ..Default::default()
        };
        let mut out = MarqueeOut::default();
        let mut ui_out = ctx.run_ui(raw, |ui| {
            let (edits, preview, _, hover, marquee_rect, auto_scroll_x) =
                handle_velocity_marker_interaction(
                    ui,
                    grid,
                    panel_rect,
                    panel,
                    markers,
                    src,
                    track_visible,
                    track_locked,
                    active_track,
                    tool,
                    selected,
                    &[[0.8, 0.8, 0.8, 1.0]],
                    panel_index,
                    pr_sel,
                    tracks,
                    doc_id,
                    revision,
                );
            out = MarqueeOut {
                edits,
                preview,
                marquee_rect,
                auto_scroll_x,
                hover,
            };
        });
        ui_out.textures_delta.clear();
        out
    }

    fn run_marquee(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        panel: &mut AutomationPanelView,
        src: &dyn NoteSource,
        selected: &mut Selection,
        pr_sel: &yinhe_editor_core::edit_state::SelRectState,
        tracks: &std::collections::HashSet<u16>,
    ) -> MarqueeOut {
        run_marquee_full(
            ctx,
            events,
            panel,
            &[],
            Some(src),
            &[true; 4],
            &[],
            Some(0),
            Tool::Select,
            selected,
            pr_sel,
            tracks,
            0,
            0,
            0,
        )
    }

    #[test]
    fn marquee_selects_exact_velocity_members_not_pr_key_rect() {
        let ctx = egui::Context::default();
        let mut panel = velocity_panel(80.0, 1.0, 60.0, 0.0, 1.0, 0.0);
        // A/重叠 A2/B 同 tick、同 key、同轨；C 同 tick/力度不同 key；D 长 gate
        // 穿过选框但圆点在选框左侧；E 在隐藏轨。
        let a = Note {
            id: 10,
            start_tick: 100,
            end_tick: 150,
            velocity: 30,
            track: 0,
        };
        let b = Note {
            id: 11,
            start_tick: 100,
            end_tick: 150,
            velocity: 100,
            track: 0,
        };
        let a2 = Note {
            id: 12,
            start_tick: 100,
            end_tick: 150,
            velocity: 30,
            track: 0,
        };
        let c = Note {
            id: 13,
            start_tick: 100,
            end_tick: 150,
            velocity: 30,
            track: 0,
        };
        let long_gate = Note {
            id: 14,
            start_tick: 20,
            end_tick: 220,
            velocity: 30,
            track: 0,
        };
        let hidden = Note {
            id: 15,
            start_tick: 100,
            end_tick: 150,
            velocity: 30,
            track: 1,
        };
        let src = MockSource::new([
            (60, vec![a, b, a2]),
            (66, vec![long_gate]),
            (70, vec![c]),
            (72, vec![hidden]),
        ]);
        let mut selected = Selection::default();
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let start = egui::pos2(tick_screen_x(&panel, 80.0), velocity_screen_y(&panel, 45.0));
        let end = egui::pos2(
            tick_screen_x(&panel, 120.0),
            velocity_screen_y(&panel, 18.0),
        );
        let _ = run_marquee(
            &ctx,
            pointer_press(start),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let drag = run_marquee(
            &ctx,
            vec![egui::Event::PointerMoved(end)],
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        assert!(drag.marquee_rect.is_some(), "拖动中应显示实时选框");
        assert!(drag.hover.is_none(), "框选拖动中不显示音符悬停高亮");
        assert!(!selected.has_explicit_members(), "拖动中不物化选区");
        let _ = run_marquee(
            &ctx,
            pointer_release(end),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        assert_eq!(selected.explicit_member_count(), Some(3));
        assert!(selected.members_contains(10), "A 应选中");
        assert!(
            selected.members_contains(12),
            "完全重叠但不同 id 的 A2 也应选中"
        );
        assert!(selected.members_contains(13), "同力度不同 key 的 C 应选中");
        assert!(
            !selected.members_contains(11),
            "同 tick/key 不同力度 B 不得选中"
        );
        assert!(
            !selected.members_contains(14),
            "长 gate 穿过选框但圆点在外的 D 不得选中"
        );
        assert!(!selected.members_contains(15), "隐藏轨 E 不得选中");
        assert!(selected.has_explicit_members());
        let (_, _, kl, kh, tl, th) = selected.rects[0];
        assert_eq!((kl, kh, tl, th), (0, yinhe_types::MAX_KEY, 0, 0));
        assert!(!(kl == 60 && kh == 60), "不得把力度框选伪装成 PR key 矩形");
        // PR 高亮排除表：同扫描范围但非成员的 B 必须被排除，成员 A/A2/C 不被排除。
        let exclude = yinhe_core::build_selection_exclude_set(&src, &selected);
        let has_ex = |track: u16, key: u8, tick: u32| {
            exclude.contains(&yinhe_core::exclude_key(track, key, tick))
        };
        assert!(has_ex(0, 60, 100), "B 应进入 PR 高亮排除表");
        assert!(!has_ex(0, 70, 100), "成员 C 不应被排除");
        assert!(selected.accepts_note(&a, 60));
        assert!(selected.accepts_note(&c, 70));
        assert!(
            !selected.accepts_note(&b, 60),
            "非成员 B 不得被 PR 接受为选中"
        );
    }

    /// Raw 与 LOD 只影响渲染 marker；框选成员始终按原始音符身份一致。
    #[test]
    fn marquee_members_match_with_empty_lod_markers_and_raw_markers() {
        let ctx = egui::Context::default();
        let mut panel = velocity_panel(80.0, 1.0, 60.0, 0.0, 1.0, 0.0);
        let a = Note {
            id: 21,
            start_tick: 100,
            end_tick: 150,
            velocity: 30,
            track: 0,
        };
        let b = Note {
            id: 22,
            start_tick: 100,
            end_tick: 150,
            velocity: 30,
            track: 0,
        };
        let src = MockSource::key60(vec![a, b]);
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let start = egui::pos2(tick_screen_x(&panel, 80.0), velocity_screen_y(&panel, 45.0));
        let end = egui::pos2(
            tick_screen_x(&panel, 120.0),
            velocity_screen_y(&panel, 18.0),
        );
        let markers = [marker(100, 50, 30, 0, 60)];
        for markers_override in [&[][..], &markers[..]] {
            let mut selected = Selection::default();
            let mut run = |events: Vec<egui::Event>, selected: &mut Selection| {
                run_marquee_full(
                    &ctx,
                    events,
                    &mut panel,
                    markers_override,
                    Some(&src),
                    &[true; 4],
                    &[],
                    Some(0),
                    Tool::Select,
                    selected,
                    &pr_sel,
                    &tracks,
                    0,
                    0,
                    0,
                )
            };
            let _ = run(pointer_press(start), &mut selected);
            let _ = run(vec![egui::Event::PointerMoved(end)], &mut selected);
            let _ = run(pointer_release(end), &mut selected);
            assert_eq!(selected.explicit_member_count(), Some(2));
            assert!(selected.members_contains(21) && selected.members_contains(22));
        }
    }

    #[test]
    fn marquee_reverse_drag_and_select_vertical() {
        let ctx = egui::Context::default();
        let mut panel = velocity_panel(80.0, 1.0, 60.0, 0.0, 1.0, 0.0);
        let a = Note {
            id: 51,
            start_tick: 100,
            end_tick: 150,
            velocity: 30,
            track: 0,
        };
        let b = Note {
            id: 52,
            start_tick: 200,
            end_tick: 250,
            velocity: 100,
            track: 0,
        };
        let c = Note {
            id: 53,
            start_tick: 200,
            end_tick: 250,
            velocity: 60,
            track: 0,
        };
        let src = MockSource::new([(60, vec![a, b]), (64, vec![c])]);
        let mut selected = Selection::default();
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let start = egui::pos2(
            tick_screen_x(&panel, 220.0),
            velocity_screen_y(&panel, 70.0),
        );
        let end = egui::pos2(
            tick_screen_x(&panel, 150.0),
            velocity_screen_y(&panel, 120.0),
        );
        let _ = run_marquee(
            &ctx,
            press_mods(start, Default::default()),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let _ = run_marquee(
            &ctx,
            vec![egui::Event::PointerMoved(end)],
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let _ = run_marquee(
            &ctx,
            release_mods(end, Default::default()),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        assert_eq!(
            selected.explicit_member_count(),
            Some(1),
            "反向矩形只选中 B"
        );
        assert!(selected.members_contains(52));
        assert!(!selected.members_contains(51) && !selected.members_contains(53));

        // SelectVertical：只按时间范围选，覆盖全部力度，选框贯穿面板高度。
        let mut selected = Selection::default();
        let start = egui::pos2(
            tick_screen_x(&panel, 220.0),
            velocity_screen_y(&panel, 70.0),
        );
        let end = egui::pos2(
            tick_screen_x(&panel, 150.0),
            velocity_screen_y(&panel, 20.0),
        );
        let mut run = |events: Vec<egui::Event>, selected: &mut Selection| {
            run_marquee_full(
                &ctx,
                events,
                &mut panel,
                &[],
                Some(&src),
                &[true; 4],
                &[],
                Some(0),
                Tool::SelectVertical,
                selected,
                &pr_sel,
                &tracks,
                0,
                0,
                0,
            )
        };
        let _ = run(press_mods(start, Default::default()), &mut selected);
        let drag = run(vec![egui::Event::PointerMoved(end)], &mut selected);
        let rect = drag.marquee_rect.expect("SelectVertical 应显示选框");
        assert_eq!((rect.min.y, rect.max.y), (0.0, 80.0));
        let _ = run(release_mods(end, Default::default()), &mut selected);
        assert_eq!(selected.explicit_member_count(), Some(2));
        assert!(selected.members_contains(52) && selected.members_contains(53));
        assert!(!selected.members_contains(51));
    }

    #[test]
    fn marquee_blank_click_clears_and_modified_click_keeps() {
        let ctx = egui::Context::default();
        let mut panel = velocity_panel(80.0, 1.0, 60.0, 0.0, 1.0, 0.0);
        let a = Note {
            id: 61,
            start_tick: 100,
            end_tick: 150,
            velocity: 40,
            track: 0,
        };
        let src = MockSource::key60(vec![a]);
        let mut selected = Selection::default();
        selected.add_rect_track(100, 151, 60, 60, 0, 0);
        selected.set_members([61]);
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let blank = egui::pos2(
            tick_screen_x(&panel, 400.0),
            velocity_screen_y(&panel, 64.0),
        );
        // 修饰键点击空白不清空
        let _ = run_marquee(
            &ctx,
            press_mods(blank, egui::Modifiers::SHIFT),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let _ = run_marquee(
            &ctx,
            release_mods(blank, egui::Modifiers::SHIFT),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        assert!(selected.members_contains(61), "Shift 点击空白不清空选区");
        let _ = run_marquee(
            &ctx,
            press_mods(blank, egui::Modifiers::COMMAND),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let _ = run_marquee(
            &ctx,
            release_mods(blank, egui::Modifiers::COMMAND),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        assert!(selected.members_contains(61), "Cmd 点击空白不清空选区");
        // 普通空白单击清空
        let _ = run_marquee(
            &ctx,
            press_mods(blank, Default::default()),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let out = run_marquee(
            &ctx,
            release_mods(blank, Default::default()),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        assert_eq!(out.marquee_rect, None, "单击不显示选框");
        assert!(selected.rects.is_empty() && !selected.has_explicit_members());

        // 空白拖动框选没有命中任何音符：写入显式空成员集，不能退回“未指定成员”。
        let empty_start = egui::pos2(
            tick_screen_x(&panel, 350.0),
            velocity_screen_y(&panel, 70.0),
        );
        let empty_end = egui::pos2(
            tick_screen_x(&panel, 450.0),
            velocity_screen_y(&panel, 55.0),
        );
        let _ = run_marquee(
            &ctx,
            press_mods(empty_start, Default::default()),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let _ = run_marquee(
            &ctx,
            vec![egui::Event::PointerMoved(empty_end)],
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let _ = run_marquee(
            &ctx,
            release_mods(empty_end, Default::default()),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        assert_eq!(selected.explicit_member_count(), Some(0));
        assert!(selected.has_explicit_members());
        assert!(selected.rects.is_empty());
    }

    #[test]
    fn marquee_modifiers_add_cmd_add_and_shift_cmd_subtract() {
        let ctx = egui::Context::default();
        let mut panel = velocity_panel(80.0, 1.0, 60.0, 0.0, 1.0, 0.0);
        let a = Note {
            id: 71,
            start_tick: 100,
            end_tick: 150,
            velocity: 40,
            track: 0,
        };
        let b = Note {
            id: 72,
            start_tick: 300,
            end_tick: 350,
            velocity: 40,
            track: 0,
        };
        let c = Note {
            id: 73,
            start_tick: 300,
            end_tick: 350,
            velocity: 100,
            track: 0,
        };
        let src = MockSource::key60(vec![a, b, c]);
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let a_start = egui::pos2(tick_screen_x(&panel, 80.0), velocity_screen_y(&panel, 45.0));
        let a_end = egui::pos2(
            tick_screen_x(&panel, 120.0),
            velocity_screen_y(&panel, 35.0),
        );
        let b_start = egui::pos2(
            tick_screen_x(&panel, 280.0),
            velocity_screen_y(&panel, 45.0),
        );
        let b_end = egui::pos2(
            tick_screen_x(&panel, 320.0),
            velocity_screen_y(&panel, 35.0),
        );
        let c_start = egui::pos2(
            tick_screen_x(&panel, 280.0),
            velocity_screen_y(&panel, 105.0),
        );
        let c_end = egui::pos2(
            tick_screen_x(&panel, 320.0),
            velocity_screen_y(&panel, 95.0),
        );
        let all_start = egui::pos2(
            tick_screen_x(&panel, 50.0),
            velocity_screen_y(&panel, 120.0),
        );
        let all_end = egui::pos2(
            tick_screen_x(&panel, 400.0),
            velocity_screen_y(&panel, 20.0),
        );
        let mut selected = Selection::default();
        let mut drag_marquee = |selected: &mut Selection,
                                start: egui::Pos2,
                                end: egui::Pos2,
                                mods: egui::Modifiers| {
            let _ = run_marquee(
                &ctx,
                press_mods(start, mods),
                &mut panel,
                &src,
                selected,
                &pr_sel,
                &tracks,
            );
            let _ = run_marquee(
                &ctx,
                vec![egui::Event::PointerMoved(end)],
                &mut panel,
                &src,
                selected,
                &pr_sel,
                &tracks,
            );
            let _ = run_marquee(
                &ctx,
                release_mods(end, mods),
                &mut panel,
                &src,
                selected,
                &pr_sel,
                &tracks,
            );
        };
        drag_marquee(&mut selected, a_start, a_end, Default::default());
        assert_eq!(selected.explicit_member_count(), Some(1));
        assert!(selected.members_contains(71));

        drag_marquee(&mut selected, b_start, b_end, egui::Modifiers::SHIFT);
        assert_eq!(selected.explicit_member_count(), Some(2));
        assert!(selected.members_contains(71) && selected.members_contains(72));

        drag_marquee(&mut selected, c_start, c_end, egui::Modifiers::COMMAND);
        assert_eq!(selected.explicit_member_count(), Some(3));
        assert!(selected.members_contains(73));

        let subtract = egui::Modifiers {
            shift: true,
            command: true,
            ..Default::default()
        };
        drag_marquee(&mut selected, b_start, b_end, subtract);
        assert_eq!(selected.explicit_member_count(), Some(2));
        assert!(!selected.members_contains(72));
        assert!(selected.members_contains(71) && selected.members_contains(73));

        // 全减空：区分“显式空成员集”与未指定成员。
        drag_marquee(&mut selected, all_start, all_end, subtract);
        assert_eq!(selected.explicit_member_count(), Some(0));
        assert!(selected.has_explicit_members());
        assert!(selected.rects.is_empty(), "减空后不保留宽扫描矩形");
    }

    #[test]
    fn marquee_respects_scroll_zoom_and_velocity_axis_extremes() {
        let ctx = egui::Context::default();
        // ppu=2、水平 scroll=200；value_zoom=2、value_scroll=30。
        let mut panel = velocity_panel(100.0, 2.0, 60.0, 200.0, 2.0, 30.0);
        let a = Note {
            id: 81,
            start_tick: 400,
            end_tick: 450,
            velocity: 60,
            track: 0,
        };
        let b = Note {
            id: 82,
            start_tick: 300,
            end_tick: 350,
            velocity: 60,
            track: 0,
        };
        let c = Note {
            id: 83,
            start_tick: 400,
            end_tick: 450,
            velocity: 50,
            track: 0,
        };
        let src = MockSource::new([(60, vec![b, a]), (64, vec![c])]);
        let mut selected = Selection::default();
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let start = egui::pos2(
            tick_screen_x(&panel, 380.0),
            velocity_screen_y(&panel, 65.0),
        );
        let end = egui::pos2(
            tick_screen_x(&panel, 420.0),
            velocity_screen_y(&panel, 55.0),
        );
        assert!((start.x - (60.0 + 380.0 * 2.0 - 200.0)).abs() < 0.01);
        let _ = run_marquee(
            &ctx,
            press_mods(start, Default::default()),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let _ = run_marquee(
            &ctx,
            vec![egui::Event::PointerMoved(end)],
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let _ = run_marquee(
            &ctx,
            release_mods(end, Default::default()),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        assert_eq!(selected.explicit_member_count(), Some(1));
        assert!(selected.members_contains(81), "滚动缩放后只选中 A");

        // 力度 1/127：分别在其真实圆点位置框选。
        let mut panel = velocity_panel(80.0, 1.0, 0.0, 0.0, 1.0, 0.0);
        let low = Note {
            id: 84,
            start_tick: 100,
            end_tick: 150,
            velocity: 1,
            track: 0,
        };
        let high = Note {
            id: 85,
            start_tick: 100,
            end_tick: 150,
            velocity: 127,
            track: 0,
        };
        let ext_src = MockSource::new([(60, vec![low]), (64, vec![high])]);
        let mut selected = Selection::default();
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let start = egui::pos2(tick_screen_x(&panel, 80.0), velocity_screen_y(&panel, 10.0));
        let end = egui::pos2(tick_screen_x(&panel, 120.0), 79.5);
        let _ = run_marquee(
            &ctx,
            press_mods(start, Default::default()),
            &mut panel,
            &ext_src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let _ = run_marquee(
            &ctx,
            vec![egui::Event::PointerMoved(end)],
            &mut panel,
            &ext_src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let _ = run_marquee(
            &ctx,
            release_mods(end, Default::default()),
            &mut panel,
            &ext_src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        assert_eq!(selected.explicit_member_count(), Some(1));
        assert!(selected.members_contains(84), "应选中 velocity=1");
        let mut selected = Selection::default();
        let start = egui::pos2(tick_screen_x(&panel, 80.0), 0.5);
        let end = egui::pos2(
            tick_screen_x(&panel, 120.0),
            velocity_screen_y(&panel, 110.0),
        );
        let _ = run_marquee(
            &ctx,
            press_mods(start, Default::default()),
            &mut panel,
            &ext_src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let _ = run_marquee(
            &ctx,
            vec![egui::Event::PointerMoved(end)],
            &mut panel,
            &ext_src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let _ = run_marquee(
            &ctx,
            release_mods(end, Default::default()),
            &mut panel,
            &ext_src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        assert_eq!(selected.explicit_member_count(), Some(1));
        assert!(selected.members_contains(85), "应选中 velocity=127");
    }

    #[test]
    fn marquee_respects_active_track_lock_visibility_and_key_range() {
        let ctx = egui::Context::default();
        let mut panel = velocity_panel(80.0, 1.0, 60.0, 0.0, 1.0, 0.0);
        let a = Note {
            id: 91,
            start_tick: 100,
            end_tick: 150,
            velocity: 40,
            track: 0,
        };
        let b = Note {
            id: 92,
            start_tick: 100,
            end_tick: 150,
            velocity: 40,
            track: 1,
        };
        let k60 = Note {
            id: 93,
            start_tick: 100,
            end_tick: 150,
            velocity: 40,
            track: 0,
        };
        let k64 = Note {
            id: 94,
            start_tick: 100,
            end_tick: 150,
            velocity: 40,
            track: 0,
        };
        let src = MockSource::new([(60, vec![a, k60]), (64, vec![k64]), (70, vec![b])]);
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let start = egui::pos2(tick_screen_x(&panel, 80.0), velocity_screen_y(&panel, 45.0));
        let end = egui::pos2(
            tick_screen_x(&panel, 120.0),
            velocity_screen_y(&panel, 35.0),
        );
        let mut run_track =
            |selected: &mut Selection, visible: &[bool], locked: &[bool], active: Option<u16>| {
                let _ = run_marquee_full(
                    &ctx,
                    press_mods(start, Default::default()),
                    &mut panel,
                    &[],
                    Some(&src),
                    visible,
                    locked,
                    active,
                    Tool::Select,
                    selected,
                    &pr_sel,
                    &tracks,
                    0,
                    0,
                    0,
                );
                let _ = run_marquee_full(
                    &ctx,
                    vec![egui::Event::PointerMoved(end)],
                    &mut panel,
                    &[],
                    Some(&src),
                    visible,
                    locked,
                    active,
                    Tool::Select,
                    selected,
                    &pr_sel,
                    &tracks,
                    0,
                    0,
                    0,
                );
                run_marquee_full(
                    &ctx,
                    release_mods(end, Default::default()),
                    &mut panel,
                    &[],
                    Some(&src),
                    visible,
                    locked,
                    active,
                    Tool::Select,
                    selected,
                    &pr_sel,
                    &tracks,
                    0,
                    0,
                    0,
                )
            };
        // 活动轨 1：只选中轨 1 的 B，不误伤轨 0。
        let mut selected = Selection::default();
        let _ = run_track(&mut selected, &[true, true], &[], Some(1));
        assert_eq!(selected.explicit_member_count(), Some(1));
        assert!(selected.members_contains(92));
        // 锁定轨：不产生选区。
        let mut selected = Selection::default();
        let _ = run_track(&mut selected, &[true, true], &[false, true], Some(1));
        assert!(!selected.has_explicit_members() && selected.rects.is_empty());
        // 隐藏活动轨：不产生选区。
        let mut selected = Selection::default();
        let _ = run_track(&mut selected, &[true, false], &[], Some(1));
        assert!(!selected.has_explicit_members() && selected.rects.is_empty());
        // 无可编辑目标：不产生选区。
        let mut selected = Selection::default();
        let _ = run_track(&mut selected, &[true, true], &[], None);
        assert!(!selected.has_explicit_members() && selected.rects.is_empty());
        // 可编辑键限制：只允许 key60，key64 不入选。
        let mut min_model_sel = Selection::default();
        let mut keys = yinhe_types::KeySet::EMPTY;
        keys.insert(60);
        min_model_sel.set_editable_keys(Some(keys));
        let mut selected = min_model_sel;
        let _ = run_track(&mut selected, &[true; 4], &[], Some(0));
        assert!(selected.members_contains(91));
        assert!(selected.members_contains(93));
        assert!(!selected.members_contains(94), "隐藏键不应进入选区");
    }

    #[test]
    fn pr_selection_to_am_and_multiple_panels_share_same_members() {
        let ctx = egui::Context::default();
        let panel0 = velocity_panel(80.0, 1.0, 0.0, 0.0, 1.0, 0.0);
        let mut panel1 = velocity_panel(80.0, 1.0, 0.0, 0.0, 1.0, 0.0);
        let a = Note {
            id: 111,
            start_tick: 100,
            end_tick: 150,
            velocity: 40,
            track: 0,
        };
        let c = Note {
            id: 112,
            start_tick: 100,
            end_tick: 150,
            velocity: 40,
            track: 0,
        };
        let src = MockSource::new([(60, vec![a]), (64, vec![c])]);
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        // PR 仅按 key60 选框 -> 物化 A；AM 面板高亮也只应包含 A。
        let mut selected = Selection::default();
        selected.add_rect_track(0, 201, 60, 60, 0, 0);
        selected.materialize_pending(&src);
        let mut bars = Vec::new();
        yinhe_wgpu::build_selected_velocity_bars(
            &mut bars, 800.0, &src, &panel0, &[true; 4], &selected,
        );
        let dots: Vec<_> = bars
            .iter()
            .filter(|b| b.reserved & 4 != 0 && b.key() != 0)
            .collect();
        assert_eq!(dots.len(), 1);
        assert_eq!(dots[0].key(), 60);

        // 面板 1 加选 C：共享同一 Selection，面板 0 也能渲染两个选中圆点。
        let start = egui::pos2(
            tick_screen_x(&panel1, 80.0),
            velocity_screen_y(&panel1, 50.0),
        );
        let end = egui::pos2(
            tick_screen_x(&panel1, 120.0),
            velocity_screen_y(&panel1, 30.0),
        );
        let _ = run_marquee_full(
            &ctx,
            press_mods(start, egui::Modifiers::SHIFT),
            &mut panel1,
            &[],
            Some(&src),
            &[true; 4],
            &[],
            Some(0),
            Tool::Select,
            &mut selected,
            &pr_sel,
            &tracks,
            0,
            0,
            1,
        );
        let _ = run_marquee_full(
            &ctx,
            vec![egui::Event::PointerMoved(end)],
            &mut panel1,
            &[],
            Some(&src),
            &[true; 4],
            &[],
            Some(0),
            Tool::Select,
            &mut selected,
            &pr_sel,
            &tracks,
            0,
            0,
            1,
        );
        let _ = run_marquee_full(
            &ctx,
            release_mods(end, egui::Modifiers::SHIFT),
            &mut panel1,
            &[],
            Some(&src),
            &[true; 4],
            &[],
            Some(0),
            Tool::Select,
            &mut selected,
            &pr_sel,
            &tracks,
            0,
            0,
            1,
        );
        assert_eq!(selected.explicit_member_count(), Some(2));
        assert!(selected.members_contains(111) && selected.members_contains(112));
        let mut bars0 = Vec::new();
        yinhe_wgpu::build_selected_velocity_bars(
            &mut bars0, 800.0, &src, &panel0, &[true; 4], &selected,
        );
        let mut bars1 = Vec::new();
        yinhe_wgpu::build_selected_velocity_bars(
            &mut bars1, 800.0, &src, &panel1, &[true; 4], &selected,
        );
        let dots = |bars: &[VelocityBarInstance]| {
            bars.iter()
                .filter(|b| b.reserved & 4 != 0 && b.key() != 0)
                .count()
        };
        assert_eq!(dots(&bars0), 2, "面板 0 应同步显示面板 1 加选的成员");
        assert_eq!(dots(&bars1), 2);
    }

    #[test]
    fn marquee_then_group_drag_modifies_only_selected_target_track() {
        let ctx = egui::Context::default();
        let mut panel = velocity_panel(80.0, 1.0, 0.0, 0.0, 1.0, 0.0);
        let a = Note {
            id: 121,
            start_tick: 100,
            end_tick: 150,
            velocity: 40,
            track: 0,
        };
        let c = Note {
            id: 122,
            start_tick: 300,
            end_tick: 380,
            velocity: 40,
            track: 0,
        };
        let bystander = Note {
            id: 123,
            start_tick: 700,
            end_tick: 750,
            velocity: 40,
            track: 0,
        };
        let other_vel = Note {
            id: 124,
            start_tick: 100,
            end_tick: 150,
            velocity: 100,
            track: 0,
        };
        let other_track = Note {
            id: 125,
            start_tick: 100,
            end_tick: 150,
            velocity: 40,
            track: 1,
        };
        let mut notes60 = vec![a, other_track, other_vel, bystander];
        notes60.sort_by_key(|n| n.start_tick);
        let src = MockSource::new([(60, notes60), (64, vec![c])]);
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let mut selected = Selection::default();
        let start = egui::pos2(tick_screen_x(&panel, 80.0), velocity_screen_y(&panel, 50.0));
        let end = egui::pos2(
            tick_screen_x(&panel, 340.0),
            velocity_screen_y(&panel, 30.0),
        );
        let _ = run_marquee(
            &ctx,
            press_mods(start, Default::default()),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let _ = run_marquee(
            &ctx,
            vec![egui::Event::PointerMoved(end)],
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let _ = run_marquee(
            &ctx,
            release_mods(end, Default::default()),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        assert_eq!(selected.explicit_member_count(), Some(2));
        assert!(selected.members_contains(121) && selected.members_contains(122));
        assert!(!selected.members_contains(125), "跨轨对象不入选");

        let press_pos = egui::pos2(
            tick_screen_x(&panel, 100.0),
            velocity_screen_y(&panel, 40.0),
        );
        let drag_pos = egui::pos2(press_pos.x, velocity_screen_y(&panel, 60.0));
        let _ = run_marquee(
            &ctx,
            press_mods(press_pos, Default::default()),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let drag = run_marquee(
            &ctx,
            vec![egui::Event::PointerMoved(drag_pos)],
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        assert_eq!(drag.marquee_rect, None, "按在可操作圆点上不启动框选");
        let preview = drag.preview.expect("组拖应有预览");
        assert_eq!(preview.markers.len(), 2, "预览只含选中目标轨成员");
        assert!(preview.world.is_empty());
        let release = run_marquee(
            &ctx,
            release_mods(drag_pos, Default::default()),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let release_preview = release.preview.expect("松手帧保留提交预览");
        assert_eq!(release_preview.markers.len(), 2);
        assert_eq!(release_preview.world.len(), 2);
        assert_eq!(release.edits.len(), 2);
        let ids: std::collections::HashSet<u32> = release.edits.iter().map(|(_, id)| *id).collect();
        assert_eq!(ids, [121u32, 122].into_iter().collect());
        for (edit, _) in &release.edits {
            assert_eq!(edit.track, 0);
            assert_eq!(edit.velocity, 60);
        }
    }

    #[test]
    fn marquee_selection_survives_undo_redo_and_scroll_zoom() {
        use std::sync::Arc;
        use yinhe_core::{NoteEvent, TrackData, YinModel};
        use yinhe_editor_core::document::Document;

        let ctx = egui::Context::default();
        let mut panel = velocity_panel(80.0, 1.0, 0.0, 0.0, 1.0, 0.0);
        let mut model = YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        model.load_track_notes(vec![vec![
            NoteEvent {
                id: 0,
                start_tick: 100,
                end_tick: 150,
                key: 60,
                velocity: 40,
            },
            NoteEvent {
                id: 0,
                start_tick: 300,
                end_tick: 380,
                key: 64,
                velocity: 40,
            },
            NoteEvent {
                id: 0,
                start_tick: 700,
                end_tick: 750,
                key: 60,
                velocity: 40,
            },
        ]]);
        model.rebuild();
        let mut doc = Document::empty();
        doc.data.model = Arc::new(model);
        let model_arc = doc.data.model.clone();
        let id_at = |model: &YinModel, key: u8, tick: u32| -> u32 {
            model.notes[key as usize]
                .range(tick, tick + 1)
                .next()
                .expect("音符")
                .id
        };
        let ids = (
            id_at(&model_arc, 60, 100),
            id_at(&model_arc, 64, 300),
            id_at(&model_arc, 60, 700),
        );
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let start = egui::pos2(tick_screen_x(&panel, 80.0), velocity_screen_y(&panel, 50.0));
        let end = egui::pos2(
            tick_screen_x(&panel, 340.0),
            velocity_screen_y(&panel, 30.0),
        );
        let _ = run_marquee_full(
            &ctx,
            press_mods(start, Default::default()),
            &mut panel,
            &[],
            Some(model_arc.as_ref()),
            &[true; 4],
            &[],
            Some(0),
            Tool::Select,
            &mut doc.edit.selected,
            &pr_sel,
            &tracks,
            0,
            0,
            0,
        );
        let _ = run_marquee_full(
            &ctx,
            vec![egui::Event::PointerMoved(end)],
            &mut panel,
            &[],
            Some(model_arc.as_ref()),
            &[true; 4],
            &[],
            Some(0),
            Tool::Select,
            &mut doc.edit.selected,
            &pr_sel,
            &tracks,
            0,
            0,
            0,
        );
        let _ = run_marquee_full(
            &ctx,
            release_mods(end, Default::default()),
            &mut panel,
            &[],
            Some(model_arc.as_ref()),
            &[true; 4],
            &[],
            Some(0),
            Tool::Select,
            &mut doc.edit.selected,
            &pr_sel,
            &tracks,
            0,
            0,
            0,
        );
        assert_eq!(doc.edit.selected.explicit_member_count(), Some(2));
        assert!(doc.edit.selected.members_contains(ids.0));
        assert!(doc.edit.selected.members_contains(ids.1));
        assert!(!doc.edit.selected.members_contains(ids.2));

        // 框选后直接组拖 + 文档 undo/redo。
        let press_pos = egui::pos2(
            tick_screen_x(&panel, 100.0),
            velocity_screen_y(&panel, 40.0),
        );
        let drag_pos = egui::pos2(press_pos.x, velocity_screen_y(&panel, 60.0));
        let touch = model_arc.clone();
        let _ = run_marquee_full(
            &ctx,
            press_mods(press_pos, Default::default()),
            &mut panel,
            &[],
            Some(touch.as_ref()),
            &[true; 4],
            &[],
            Some(0),
            Tool::Select,
            &mut doc.edit.selected,
            &pr_sel,
            &tracks,
            0,
            0,
            0,
        );
        let _ = run_marquee_full(
            &ctx,
            vec![egui::Event::PointerMoved(drag_pos)],
            &mut panel,
            &[],
            Some(touch.as_ref()),
            &[true; 4],
            &[],
            Some(0),
            Tool::Select,
            &mut doc.edit.selected,
            &pr_sel,
            &tracks,
            0,
            0,
            0,
        );
        let release = run_marquee_full(
            &ctx,
            release_mods(drag_pos, Default::default()),
            &mut panel,
            &[],
            Some(touch.as_ref()),
            &[true; 4],
            &[],
            Some(0),
            Tool::Select,
            &mut doc.edit.selected,
            &pr_sel,
            &tracks,
            0,
            0,
            0,
        );
        assert_eq!(release.edits.len(), 2);
        let before = doc.capture_snapshot();
        let action = doc
            .set_notes_velocity_by_id(&release.edits)
            .expect("组拖应产生一次历史");
        doc.push_undo(action, "力度", before);
        let vel = |doc: &Document, key: u8, tick: u32| {
            doc.data.model.notes[key as usize]
                .range(tick, tick + 1)
                .next()
                .expect("音符")
                .velocity
        };
        assert_eq!(vel(&doc, 60, 100), 60);
        assert_eq!(vel(&doc, 64, 300), 60);
        assert_eq!(vel(&doc, 60, 700), 40, "旁观者不变");
        assert!(doc.undo(), "undo 应恢复原力度");
        assert_eq!(vel(&doc, 60, 100), 40);
        assert_eq!(vel(&doc, 64, 300), 40);
        assert_eq!(doc.edit.selected.explicit_member_count(), Some(2));
        assert!(doc.edit.selected.members_contains(ids.0));
        assert!(doc.edit.selected.members_contains(ids.1));
        assert!(doc.redo(), "redo 应重放新力度");
        assert_eq!(vel(&doc, 60, 100), 60);
        assert_eq!(vel(&doc, 64, 300), 60);
        assert_eq!(doc.edit.selected.explicit_member_count(), Some(2));

        // Undo/Redo 后连续滚动、缩放，选区与当前力度仍一致，不出现旧层残留。
        for (scroll_x, zoom, scroll_y) in [(0.0f64, 1.0f32, 0.0f32), (80.0, 2.0, 30.0)] {
            panel.base.scroll_x = scroll_x;
            panel.value_zoom = zoom;
            panel.value_scroll = scroll_y;
            let _ = run_marquee_full(
                &ctx,
                Vec::new(),
                &mut panel,
                &[],
                Some(model_arc.as_ref()),
                &[true; 4],
                &[],
                Some(0),
                Tool::Select,
                &mut doc.edit.selected,
                &pr_sel,
                &tracks,
                0,
                0,
                0,
            );
            assert_eq!(doc.edit.selected.explicit_member_count(), Some(2));
            let mut bars = Vec::new();
            yinhe_wgpu::build_selected_velocity_bars(
                &mut bars,
                800.0,
                doc.data.model.as_ref(),
                &panel,
                &[true; 4],
                &doc.edit.selected,
            );
            let dots: Vec<_> = bars
                .iter()
                .filter(|b| b.reserved & 4 != 0 && b.key() != 0)
                .collect();
            assert_eq!(dots.len(), 2, "两个选中圆点；横线不重复计数");
            assert!(dots.iter().all(|b| b.velocity() == 60));
        }
    }

    #[test]
    fn marquee_cancels_on_escape_doc_revision_tool_and_target_change() {
        let ctx = egui::Context::default();
        let mut panel = velocity_panel(80.0, 1.0, 0.0, 0.0, 1.0, 0.0);
        let old = Note {
            id: 131,
            start_tick: 400,
            end_tick: 450,
            velocity: 64,
            track: 0,
        };
        let a = Note {
            id: 132,
            start_tick: 100,
            end_tick: 150,
            velocity: 40,
            track: 0,
        };
        let src = MockSource::new([(60, vec![a]), (64, vec![old])]);
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let start = egui::pos2(tick_screen_x(&panel, 80.0), velocity_screen_y(&panel, 50.0));
        let end = egui::pos2(
            tick_screen_x(&panel, 120.0),
            velocity_screen_y(&panel, 30.0),
        );
        let run = |events: Vec<egui::Event>,
                   selected: &mut Selection,
                   doc_id: u64,
                   revision: u64,
                   locked: &[bool],
                   active: Option<u16>| {
            run_marquee_full(
                &ctx,
                events,
                &mut panel,
                &[],
                Some(&src),
                &[true; 4],
                locked,
                active,
                Tool::Select,
                selected,
                &pr_sel,
                &tracks,
                doc_id,
                revision,
                0,
            )
        };
        let seed = |selected: &mut Selection| {
            selected.add_rect_track(400, 451, 64, 64, 0, 0);
            selected.set_members([131]);
        };

        // Esc：不提交，旧选区原样保留。
        let mut selected = Selection::default();
        seed(&mut selected);
        let old_hash = selected.state_hash();
        let mut run = run;
        let _ = run(
            press_mods(start, Default::default()),
            &mut selected,
            0,
            0,
            &[],
            Some(0),
        );
        let _ = run(
            vec![egui::Event::PointerMoved(end)],
            &mut selected,
            0,
            0,
            &[],
            Some(0),
        );
        crate::escape::request(&ctx);
        let cancelled = run(
            vec![egui::Event::PointerMoved(end)],
            &mut selected,
            0,
            0,
            &[],
            Some(0),
        );
        assert_eq!(cancelled.marquee_rect, None);
        assert_eq!(selected.state_hash(), old_hash, "Esc 后旧选区恢复");
        let _ = run(
            release_mods(end, Default::default()),
            &mut selected,
            0,
            0,
            &[],
            Some(0),
        );
        assert_eq!(selected.state_hash(), old_hash);

        // 文档切换：旧手势不得写入新文档。
        let mut selected = Selection::default();
        seed(&mut selected);
        let old_hash = selected.state_hash();
        let _ = run(
            press_mods(start, Default::default()),
            &mut selected,
            0,
            0,
            &[],
            Some(0),
        );
        let _ = run(
            vec![egui::Event::PointerMoved(end)],
            &mut selected,
            0,
            0,
            &[],
            Some(0),
        );
        let switched = run(
            vec![egui::Event::PointerMoved(end)],
            &mut selected,
            1,
            0,
            &[],
            Some(0),
        );
        assert_eq!(switched.marquee_rect, None);
        let _ = run(
            release_mods(end, Default::default()),
            &mut selected,
            1,
            0,
            &[],
            Some(0),
        );
        assert_eq!(selected.state_hash(), old_hash);

        // 文档 revision 变化（Undo/重载等）：取消旧手势。
        let mut selected = Selection::default();
        seed(&mut selected);
        let old_hash = selected.state_hash();
        let _ = run(
            press_mods(start, Default::default()),
            &mut selected,
            0,
            0,
            &[],
            Some(0),
        );
        let _ = run(
            vec![egui::Event::PointerMoved(end)],
            &mut selected,
            0,
            0,
            &[],
            Some(0),
        );
        let changed = run(
            vec![egui::Event::PointerMoved(end)],
            &mut selected,
            0,
            7,
            &[],
            Some(0),
        );
        assert_eq!(changed.marquee_rect, None);
        let _ = run(
            release_mods(end, Default::default()),
            &mut selected,
            0,
            7,
            &[],
            Some(0),
        );
        assert_eq!(selected.state_hash(), old_hash);

        // 拖拽中目标轨锁定：取消，不写入。
        let mut selected = Selection::default();
        seed(&mut selected);
        let old_hash = selected.state_hash();
        let _ = run(
            press_mods(start, Default::default()),
            &mut selected,
            0,
            0,
            &[],
            Some(0),
        );
        let _ = run(
            vec![egui::Event::PointerMoved(end)],
            &mut selected,
            0,
            0,
            &[],
            Some(0),
        );
        let locked = run(
            vec![egui::Event::PointerMoved(end)],
            &mut selected,
            0,
            0,
            &[true],
            Some(0),
        );
        assert_eq!(locked.marquee_rect, None);
        let _ = run(
            release_mods(end, Default::default()),
            &mut selected,
            0,
            0,
            &[true],
            Some(0),
        );
        assert_eq!(selected.state_hash(), old_hash);

        // 工具切换（show_panels 清理手势）：松手也不写入。
        let mut selected = Selection::default();
        seed(&mut selected);
        let old_hash = selected.state_hash();
        let _ = run(
            press_mods(start, Default::default()),
            &mut selected,
            0,
            0,
            &[],
            Some(0),
        );
        let _ = run(
            vec![egui::Event::PointerMoved(end)],
            &mut selected,
            0,
            0,
            &[],
            Some(0),
        );
        {
            let raw = egui::RawInput::default();
            let _ = ctx.run_ui(raw, |ui| clear_marquee_gesture(ui, 0));
        }
        let _ = run(
            release_mods(end, Default::default()),
            &mut selected,
            0,
            0,
            &[],
            Some(0),
        );
        assert_eq!(selected.state_hash(), old_hash);

        // 面板关闭/切页跳过若干帧后重开：迟到的松手不得提交旧手势。
        let mut selected = Selection::default();
        seed(&mut selected);
        let old_hash = selected.state_hash();
        let _ = run(
            press_mods(start, Default::default()),
            &mut selected,
            0,
            0,
            &[],
            Some(0),
        );
        let _ = run(
            vec![egui::Event::PointerMoved(end)],
            &mut selected,
            0,
            0,
            &[],
            Some(0),
        );
        {
            let raw = egui::RawInput::default();
            let _ = ctx.run_ui(raw, |_ui| {});
        }
        let _ = run(
            release_mods(end, Default::default()),
            &mut selected,
            0,
            0,
            &[],
            Some(0),
        );
        assert_eq!(selected.state_hash(), old_hash);
    }

    #[test]
    fn marquee_auto_scrolls_time_axis_at_edges() {
        let ctx = egui::Context::default();
        let mut panel = velocity_panel(80.0, 1.0, 0.0, 0.0, 1.0, 0.0);
        let a = Note {
            id: 141,
            start_tick: 100,
            end_tick: 150,
            velocity: 40,
            track: 0,
        };
        let src = MockSource::key60(vec![a]);
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let mut selected = Selection::default();
        let press = egui::pos2(300.0, velocity_screen_y(&panel, 64.0));
        let near_right = egui::pos2(796.0, press.y);
        let _ = run_marquee(
            &ctx,
            press_mods(press, Default::default()),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let out = run_marquee(
            &ctx,
            vec![egui::Event::PointerMoved(near_right)],
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        assert!(
            out.auto_scroll_x < 0.0,
            "拖到右缘应输出负 delta（panels 侧会增大 scroll_x 前进时间），实际 {}",
            out.auto_scroll_x
        );
        assert!(out.marquee_rect.is_some());
        let _ = run_marquee(
            &ctx,
            release_mods(near_right, Default::default()),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );

        let ctx = egui::Context::default();
        let mut selected = Selection::default();
        let near_left = egui::pos2(2.0, press.y);
        let _ = run_marquee(
            &ctx,
            press_mods(press, Default::default()),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let out = run_marquee(
            &ctx,
            vec![egui::Event::PointerMoved(near_left)],
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        assert!(
            out.auto_scroll_x > 0.0,
            "拖到左缘应输出正 delta（scroll_x 减小），实际 {}",
            out.auto_scroll_x
        );
        let _ = run_marquee(
            &ctx,
            release_mods(near_left, Default::default()),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
    }

    /// 大选区：拖动期间不扫描全曲、不物化成员，松手一次性按身份构建位图。
    #[test]
    fn marquee_large_selection_drag_and_commit_workload() {
        use std::time::Instant;
        let ctx = egui::Context::default();
        let mut panel = velocity_panel(80.0, 1.0, 0.0, 0.0, 1.0, 0.0);
        const KEYS: usize = 100;
        const PER_KEY: usize = 1000;
        let mut buckets = Vec::with_capacity(KEYS);
        for key in 0..KEYS {
            let mut notes = Vec::with_capacity(PER_KEY);
            for i in 0..PER_KEY {
                let tick = i as u32;
                notes.push(Note {
                    id: key as u32 * 10_000 + i as u32 + 1,
                    start_tick: tick,
                    end_tick: tick + 40,
                    velocity: 30 + ((i % 3) as u8) * 30,
                    track: 0,
                });
            }
            buckets.push((key as u8, notes));
        }
        let src = MockSource::new(buckets);
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let mut selected = Selection::default();
        let press = egui::pos2(99.0, velocity_screen_y(&panel, 110.0));
        let release = egui::pos2(601.0, velocity_screen_y(&panel, 20.0));
        let t = Instant::now();
        let _ = run_marquee(
            &ctx,
            press_mods(press, Default::default()),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let t_press = t.elapsed().as_secs_f64() * 1000.0;
        let frames = 30usize;
        let mut max_drag_ms = 0.0f64;
        let mut drag_total_ms = 0.0f64;
        for f in 1..=frames {
            let x = press.x + (release.x - press.x) * f as f32 / frames as f32;
            let p = egui::pos2(
                x,
                press.y + (release.y - press.y) * f as f32 / frames as f32,
            );
            let t = Instant::now();
            let out = run_marquee(
                &ctx,
                vec![egui::Event::PointerMoved(p)],
                &mut panel,
                &src,
                &mut selected,
                &pr_sel,
                &tracks,
            );
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            max_drag_ms = max_drag_ms.max(ms);
            drag_total_ms += ms;
            assert!(out.marquee_rect.is_some());
            assert!(!selected.has_explicit_members(), "拖动帧不得物化大选区");
            assert!(selected.rects.is_empty(), "拖动帧不得构建选区矩形");
        }
        let t = Instant::now();
        let _ = run_marquee(
            &ctx,
            release_mods(release, Default::default()),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let release_ms = t.elapsed().as_secs_f64() * 1000.0;
        // x ∈ [99, 601] 映射 tick 同区间（包含两端整数 tick）。
        let expected = KEYS as u64 * 503;
        assert_eq!(selected.explicit_member_count(), Some(expected));
        let approx_bitset_bytes = expected.div_ceil(8);
        println!(
            "[velocity_marquee_large] notes={} selected={} press_ms={t_press:.3} \
             drag_avg_ms={:.3} drag_max_ms={max_drag_ms:.3} release_ms={release_ms:.3} \
             bitset_bytes~={approx_bitset_bytes}",
            KEYS * PER_KEY,
            expected,
            drag_total_ms / frames as f64
        );
        // 松手后一次连续滚动/缩放帧不重复物化，选区成员保持。
        let hash = selected.state_hash();
        panel.base.scroll_x = 50.0;
        panel.value_zoom = 1.5;
        let out = run_marquee(
            &ctx,
            Vec::new(),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        assert!(out.marquee_rect.is_none());
        assert_eq!(selected.state_hash(), hash);
        assert_eq!(selected.explicit_member_count(), Some(expected));
    }

    #[test]
    fn marquee_cancels_on_focus_loss() {
        let ctx = egui::Context::default();
        let mut panel = velocity_panel(80.0, 1.0, 0.0, 0.0, 1.0, 0.0);
        let old = Note {
            id: 135,
            start_tick: 400,
            end_tick: 450,
            velocity: 64,
            track: 0,
        };
        let a = Note {
            id: 136,
            start_tick: 100,
            end_tick: 150,
            velocity: 40,
            track: 0,
        };
        let src = MockSource::new([(60, vec![a]), (64, vec![old])]);
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let mut selected = Selection::default();
        selected.add_rect_track(400, 451, 64, 64, 0, 0);
        selected.set_members([135]);
        let old_hash = selected.state_hash();
        let start = egui::pos2(tick_screen_x(&panel, 80.0), velocity_screen_y(&panel, 50.0));
        let end = egui::pos2(
            tick_screen_x(&panel, 120.0),
            velocity_screen_y(&panel, 30.0),
        );
        let _ = run_marquee(
            &ctx,
            press_mods(start, Default::default()),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let _ = run_marquee(
            &ctx,
            vec![egui::Event::PointerMoved(end)],
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let grid = grid_area_for(&panel);
        let panel_rect = panel_rect_for(&panel);
        let raw = egui::RawInput {
            focused: false,
            events: vec![egui::Event::PointerMoved(end)],
            ..Default::default()
        };
        let mut ui_out = ctx.run_ui(raw, |ui| {
            let _ = handle_velocity_marker_interaction(
                ui,
                grid,
                panel_rect,
                &mut panel,
                &[],
                Some(&src),
                &[true; 4],
                &[],
                Some(0),
                Tool::Select,
                &mut selected,
                &[[0.8, 0.8, 0.8, 1.0]],
                0,
                &pr_sel,
                &tracks,
                0,
                0,
            );
        });
        ui_out.textures_delta.clear();
        let _ = run_marquee(
            &ctx,
            release_mods(end, Default::default()),
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        assert_eq!(selected.state_hash(), old_hash);
    }
    #[test]
    fn marquee_add_subtract_materializes_rect_form_selection() {
        let ctx = egui::Context::default();
        let mut panel = velocity_panel(80.0, 1.0, 0.0, 0.0, 1.0, 0.0);
        let a = Note {
            id: 151,
            start_tick: 100,
            end_tick: 150,
            velocity: 40,
            track: 0,
        };
        let c = Note {
            id: 152,
            start_tick: 100,
            end_tick: 150,
            velocity: 40,
            track: 0,
        };
        let src = MockSource::new([(60, vec![a]), (64, vec![c])]);
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let start = egui::pos2(tick_screen_x(&panel, 80.0), velocity_screen_y(&panel, 50.0));
        let end = egui::pos2(
            tick_screen_x(&panel, 120.0),
            velocity_screen_y(&panel, 30.0),
        );
        // PR 矩形态（如全选）：key60 已有选区，成员尚未物化。
        let mut selected = Selection::default();
        selected.add_rect_track(0, 201, 60, 60, 0, 0);
        assert!(!selected.has_explicit_members());
        let mut run = |mods: egui::Modifiers, selected: &mut Selection| {
            let _ = run_marquee(
                &ctx,
                press_mods(start, mods),
                &mut panel,
                &src,
                selected,
                &pr_sel,
                &tracks,
            );
            let _ = run_marquee(
                &ctx,
                vec![egui::Event::PointerMoved(end)],
                &mut panel,
                &src,
                selected,
                &pr_sel,
                &tracks,
            );
            let _ = run_marquee(
                &ctx,
                release_mods(end, mods),
                &mut panel,
                &src,
                selected,
                &pr_sel,
                &tracks,
            );
        };
        run(egui::Modifiers::SHIFT, &mut selected);
        assert!(selected.has_explicit_members());
        assert_eq!(selected.explicit_member_count(), Some(2));
        assert!(selected.members_contains(151), "原 PR 矩形成员 A 保留");
        assert!(selected.members_contains(152), "新加选 C");
        // 减选：从矩形态出发也会先物化再精确移除 C，A 保留。
        let mut selected = Selection::default();
        selected.add_rect_track(0, 201, 60, 64, 0, 0);
        let subtract = egui::Modifiers {
            shift: true,
            command: true,
            ..Default::default()
        };
        // 从矩形态选区出发对整个区域减选：必须先物化旧选区，再移除全部成员。
        run(subtract, &mut selected);
        assert_eq!(selected.explicit_member_count(), Some(0));
        assert!(selected.has_explicit_members());
    }

    #[test]
    fn marquee_does_not_start_on_unselected_gate_line() {
        let ctx = egui::Context::default();
        let mut panel = velocity_panel(80.0, 1.0, 0.0, 0.0, 1.0, 0.0);
        let a = Note {
            id: 161,
            start_tick: 100,
            end_tick: 300,
            velocity: 40,
            track: 0,
        };
        let b = Note {
            id: 162,
            start_tick: 500,
            end_tick: 550,
            velocity: 80,
            track: 0,
        };
        let src = MockSource::new([(60, vec![a]), (64, vec![b])]);
        let markers = vec![marker(100, 200, 40, 0, 60)];
        let mut selected = Selection::default();
        selected.add_rect_track(500, 551, 64, 64, 0, 0);
        selected.set_members([162]);
        let old_hash = selected.state_hash();
        let pr_sel = empty_sel();
        let tracks = std::collections::HashSet::new();
        let press = egui::pos2(
            tick_screen_x(&panel, 250.0),
            velocity_screen_y(&panel, 40.0),
        );
        let drag = egui::pos2(press.x, velocity_screen_y(&panel, 60.0));
        let mut run = |events: Vec<egui::Event>, selected: &mut Selection| {
            run_marquee_full(
                &ctx,
                events,
                &mut panel,
                &markers,
                Some(&src),
                &[true; 4],
                &[],
                Some(0),
                Tool::Select,
                selected,
                &pr_sel,
                &tracks,
                0,
                0,
                0,
            )
        };
        let _ = run(press_mods(press, Default::default()), &mut selected);
        let out = run(vec![egui::Event::PointerMoved(drag)], &mut selected);
        assert_eq!(out.marquee_rect, None, "按在未选中 gate 横线上不得启动框选");
        let _ = run(release_mods(drag, Default::default()), &mut selected);
        assert_eq!(selected.state_hash(), old_hash, "原选区保持不变");
    }
}
