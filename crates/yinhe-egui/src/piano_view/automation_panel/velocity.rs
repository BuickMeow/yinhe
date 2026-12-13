//! automation 面板 velocity 模式的铅笔笔划交互。
//!
//! 笔迹扫过的力度条（按 noteon / start_tick 判定）被设为笔迹在该处的插值高度。
//! 与钢琴卷帘铅笔工具一致：只作用于 `active_track`（write_track 且可见且非 Conductor）。
//! 拖拽中只画 egui 预览，松开时一次性提交（一笔 = 一个 undo entry）。

use std::collections::HashMap;

use eframe::egui;

use yinhe_core::Selection;
use yinhe_types::{AutomationPanelView, NoteSource, VelocityEdit};
use yinhe_wgpu::VelocityBarInstance;

use super::types::VelocityHoverNote;

/// 笔划命中的像素容差（pt）：单击时也会命中 start 在 ±HIT_PX 内的力度条。
const HIT_PX: f32 = 2.0;
type VelocityEdits = Vec<(VelocityEdit, u32)>;
type MarkerInteractionOut = (
    VelocityEdits,
    Option<VelocityPreview>,
    Option<VelocityHover>,
    Option<VelocityHoverNote>,
);

/// 笔划中被触及的力度条（预览 + 提交用）。
#[derive(Clone, Copy, Debug)]
struct TouchedBar {
    id: u32,
    key: u8,
    start_tick: u32,
    length: u32,
    new_velocity: u8,
}

#[derive(Clone, Copy)]
struct VelocitySelection<'a> {
    pr_sel_rect: &'a yinhe_editor_core::edit_state::SelRectState,
    pr_track_selected: &'a std::collections::HashSet<u16>,
    selected: &'a Selection,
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
pub(crate) struct VelocityMarkerPreview {
    pub center: egui::Pos2,
    pub radius: f32,
    /// gate 横线终点；短音符为 None（只剩圆点）。
    pub line_to: Option<egui::Pos2>,
    pub selected: bool,
}

/// 预览几何（屏幕坐标），由 show_panels 在 wgpu 纹理之后绘制。
pub(crate) struct VelocityPreview {
    pub markers: Vec<VelocityMarkerPreview>,
    pub color: egui::Color32,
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
    let ((t0, v0), (t1, v1)) = seg;
    let lo = (t0.min(t1) - hit_ticks).max(0.0);
    let hi = t0.max(t1) + hit_ticks;
    for key in 0u8..128 {
        // u32 边界保守外扩（floor/ceil），range 是 [lo, hi) 右开，hi+1 保持闭区间语义。
        let lo_u = lo.floor() as u32;
        let hi_u = hi.ceil() as u32;
        for note in midi.key_notes(key).range(lo_u, hi_u.saturating_add(1)) {
            if note.track != track {
                continue;
            }
            // 选框过滤：存在选框时仅允许选框内且在选定轨道内的音符
            if !selection.pr_sel_rect.is_empty() {
                if !selection.pr_track_selected.is_empty()
                    && !selection.pr_track_selected.contains(&note.track)
                {
                    continue;
                }
                let in_sel = selection.pr_sel_rect.rects.iter().any(|&(ts, te, kl, kh)| {
                    let st = note.start_tick as f64;
                    st >= ts && st < te && key >= kl && key <= kh
                });
                if !in_sel {
                    continue;
                }
            }
            if !selection.selected.is_empty() && !selection.selected.accepts_note(note, key) {
                continue;
            }
            let t = if (t1 - t0).abs() < f64::EPSILON {
                0.0
            } else {
                ((note.start_tick as f64 - t0) / (t1 - t0)) as f32
            };
            let new_velocity = (v0 + (v1 - v0) * t).round().clamp(1.0, 127.0) as u8;
            touched.insert(
                note.id,
                TouchedBar {
                    id: note.id,
                    key,
                    start_tick: note.start_tick,
                    length: note.end_tick - note.start_tick,
                    new_velocity,
                },
            );
        }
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
) -> VelocityPreview {
    let ppu = panel.base.pixels_per_tick;
    let scroll_x = panel.base.scroll_x;
    // egui 坐标是逻辑点；桌面 marker 直径 4pt。
    let radius = 2.0;
    let markers = stroke
        .touched
        .values()
        .map(|b| {
            let x = grid_area.min.x + b.start_tick as f32 * ppu - scroll_x;
            let gate_w = b.length as f32 * ppu;
            // 126 级映射（与 shader 一致）：vel 2..=127 → 高度 1..=126 单位。
            let y = panel_rect.min.y + panel.value_to_y((b.new_velocity - 1) as f32, 126.0);
            VelocityMarkerPreview {
                center: egui::pos2(x, y),
                radius,
                line_to: (gate_w > 0.5).then_some(egui::pos2(x + gate_w, y)),
                selected: false,
            }
        })
        .collect();
    VelocityPreview { markers, color }
}

/// 拖拽中跟随鼠标显示的 (tick, value, 屏幕位置)。
pub(crate) type VelocityHover = (u32, f32, egui::Pos2);

/// 处理 velocity 面板上的铅笔笔划。
///
/// 返回 `(edits, preview, tooltip)`：
/// - `edits`：松开时一次性提交的批量修改（拖拽中为空）；
/// - `preview`：拖拽中及松开当帧的预览几何（松开当帧仍画，防止模型重渲染前旧条闪现）；
/// - `tooltip`：拖拽中跟随鼠标显示 (tick, value)。
#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_velocity_interaction(
    ui: &mut egui::Ui,
    grid_area: egui::Rect,
    panel_rect: egui::Rect,
    panel: &AutomationPanelView,
    midi: &dyn NoteSource,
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
) {
    let stroke_id = ui.scope_id().with("velocity_stroke").with(panel_index);

    let pos = ui.input(|i| i.pointer.hover_pos());
    let pressed = ui.input(|i| i.pointer.primary_pressed());
    let down = ui.input(|i| i.pointer.primary_down());
    let released = ui.input(|i| i.pointer.primary_released());

    // 鼠标位置 → (tick, velocity)。y clamp 在面板内（与 automation 铅笔一致）。
    let ppu = panel.base.pixels_per_tick;
    let mouse = pos.map(|p| {
        let tick = (((p.x - grid_area.min.x + panel.base.scroll_x) / ppu) as f64).max(0.0);
        let y = (p.y - panel_rect.min.y).clamp(0.0, panel_rect.height());
        // 126 级映射（与 shader 一致）：y → vel = y_to_value(y, 126) + 1。
        let value = (panel.y_to_value(y, 126.0) + 1.0).clamp(1.0, 127.0);
        (p, tick, value)
    });
    let in_grid = pos.is_some_and(|p| grid_area.contains(p));

    let mut stroke: Option<VelocityStroke> = ui.ctx().data(|d| d.get_temp(stroke_id));
    let hit_ticks = (HIT_PX / ppu) as f64;
    let selection = VelocitySelection {
        pr_sel_rect,
        pr_track_selected,
        selected,
    };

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
            stroke = Some(VelocityStroke {
                track,
                last: (tick, value),
                touched,
            });
        }
    } else if down && let (Some(s), Some((_, tick, value))) = (stroke.as_mut(), mouse) {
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

    let color = crate::theme::rgba_to_color32((
        track_color[0],
        track_color[1],
        track_color[2],
        track_color[3],
    ));

    let mut edits = Vec::new();
    let mut preview = None;
    let mut tooltip = None;
    if released {
        if let Some(s) = stroke.take() {
            edits = s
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
            preview = Some(build_preview(
                &s,
                grid_area,
                panel_rect,
                panel,
                color,
                ui.ctx().pixels_per_point(),
            ));
        }
        ui.ctx().data_mut(|d| d.remove::<VelocityStroke>(stroke_id));
    } else {
        if let Some(s) = &stroke {
            preview = Some(build_preview(
                s,
                grid_area,
                panel_rect,
                panel,
                color,
                ui.ctx().pixels_per_point(),
            ));
            tooltip = mouse.map(|(p, tick, value)| (tick as u32, value, p));
        }
        match stroke {
            Some(s) => {
                ui.ctx().data_mut(|d| d.insert_temp(stroke_id, s));
            }
            None => ui.ctx().data_mut(|d| d.remove::<VelocityStroke>(stroke_id)),
        }
    }

    (edits, preview, tooltip)
}

/// 拖动中的单个力度 marker（P0 只支持单个；多选拖动在 P1 扩展）。
#[derive(Clone, Copy, Debug)]
struct MarkerDrag {
    id: u32,
    track: u16,
    key: u8,
    start_tick: u32,
    end_tick: u32,
    start_y: f32,
    start_velocity: u8,
    current_velocity: u8,
    moved: bool,
}

/// Marker 不携带 id；仅在原位置、原力度、原 gate 唯一对应一个音符时允许编辑。
fn resolve_marker_note_id(
    midi: Option<&dyn NoteSource>,
    marker: VelocityBarInstance,
) -> Option<u32> {
    let notes = midi?
        .key_notes(marker.key())
        .range(marker.tick, marker.tick.saturating_add(1));
    let mut matches = notes.filter(|note| {
        note.track == marker.track()
            && note.start_tick == marker.tick
            && note.end_tick.saturating_sub(note.start_tick) == marker.length
            && note.velocity == marker.velocity()
    });
    let id = matches.next()?.id;
    matches.next().is_none().then_some(id)
}

fn velocity_after_drag(
    panel: &AutomationPanelView,
    panel_rect: egui::Rect,
    drag: MarkerDrag,
    y: f32,
) -> u8 {
    let start_y = (drag.start_y - panel_rect.min.y).clamp(0.0, panel_rect.height());
    let current_y = (y - panel_rect.min.y).clamp(0.0, panel_rect.height());
    let start_value = panel.y_to_value(start_y, 126.0);
    let current_value = panel.y_to_value(current_y, 126.0);
    (f32::from(drag.start_velocity) + current_value - start_value)
        .round()
        .clamp(1.0, 127.0) as u8
}

/// 在已构建的可见 marker 上做屏幕空间命中：圆点优先，其次 gate 横线。
/// 从后往前找（build_velocity_bars 的输出末尾是绘制最上层）。
fn hit_test_velocity_marker(
    markers: &[VelocityBarInstance],
    pos: egui::Pos2,
    grid_area: egui::Rect,
    panel_rect: egui::Rect,
    panel: &AutomationPanelView,
    _ppp: f32,
) -> Option<VelocityBarInstance> {
    let ppu = panel.base.pixels_per_tick;
    let x_offset = grid_area.min.x - panel.base.scroll_x;
    // 与 shader 的 4px 直径对应到 egui 逻辑点：半径 2pt，再给 4pt 容差。
    let circle_slop = 2.0 + 4.0;
    let circle_slop_sq = circle_slop * circle_slop;
    let line_slop = 3.0;

    for m in markers.iter().rev() {
        let cx = x_offset + m.tick as f32 * ppu;
        let cy = panel_rect.min.y + panel.value_to_y((m.velocity().max(2) - 1) as f32, 126.0);
        let dx = pos.x - cx;
        let dy = pos.y - cy;
        if dx * dx + dy * dy <= circle_slop_sq {
            return Some(*m);
        }
        let gate_px = m.length as f32 * ppu;
        if dy.abs() <= line_slop && pos.x >= cx && pos.x <= cx + gate_px {
            return Some(*m);
        }
    }
    None
}

/// Select 工具在力度区的 marker 交互：点选/拖动单个 marker。
///
/// 与 Pencil 的笔划分开：Select 不画笔划，只改选区 + 拖动命中的 marker。
/// 选择直接写入 PR 的 `Selection`，所以 PR 音符高亮会自动跟随。
#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_velocity_marker_interaction(
    ui: &mut egui::Ui,
    grid_area: egui::Rect,
    panel_rect: egui::Rect,
    panel: &mut AutomationPanelView,
    markers: &[VelocityBarInstance],
    midi: Option<&dyn NoteSource>,
    track_locked: &[bool],
    selected: &mut Selection,
    track_colors: &[[f32; 4]],
    panel_index: usize,
) -> MarkerInteractionOut {
    let drag_id = ui.scope_id().with("velocity_marker_drag").with(panel_index);
    let pos = ui.input(|i| i.pointer.hover_pos());
    let pressed = ui.input(|i| i.pointer.primary_pressed());
    let down = ui.input(|i| i.pointer.primary_down());
    let released = ui.input(|i| i.pointer.primary_released());
    let ppp = ui.ctx().pixels_per_point();
    let in_grid = pos.is_some_and(|p| grid_area.contains(p));

    let mut drag: Option<MarkerDrag> = ui.ctx().data(|d| d.get_temp(drag_id));
    let hit = if in_grid && drag.is_none() {
        pos.and_then(|p| hit_test_velocity_marker(markers, p, grid_area, panel_rect, panel, ppp))
    } else {
        None
    };

    let mut edits = Vec::new();
    let mut preview = None;
    let mut tooltip = None;

    if pressed && in_grid {
        if let Some(m) = hit {
            if !track_locked
                .get(m.track() as usize)
                .copied()
                .unwrap_or(false)
                && let Some(id) = resolve_marker_note_id(midi, m)
            {
                let start = m.tick;
                let end = m.tick.saturating_add(m.length.max(1));
                // 选中精确成员；同一矩形范围内的重叠音符不随之误选。
                selected.clear_rects();
                selected.add_rect_track(start, end, m.key(), m.key(), m.track(), m.track());
                selected.set_members([id]);
                let p = pos.unwrap_or(panel_rect.center());
                drag = Some(MarkerDrag {
                    id,
                    track: m.track(),
                    key: m.key(),
                    start_tick: start,
                    end_tick: end,
                    start_y: p.y,
                    start_velocity: m.velocity(),
                    current_velocity: m.velocity(),
                    moved: false,
                });
                panel.dirty = true;
            }
        } else {
            // 点空白清空选择；不开始拖动。
            selected.clear_rects();
            panel.dirty = true;
        }
    }

    if let Some(d) = drag.as_mut()
        && down
        && let Some(p) = pos
    {
        let v = velocity_after_drag(panel, panel_rect, *d, p.y);
        if v != d.current_velocity {
            d.current_velocity = v;
            d.moved = true;
        }
    }

    if let Some(d) = drag {
        let c = track_colors
            .get(d.track as usize)
            .copied()
            .unwrap_or([0.8, 0.8, 0.8, 1.0]);
        let color = crate::theme::rgba_to_color32((c[0], c[1], c[2], c[3]));
        let ppu = panel.base.pixels_per_tick;
        let x = grid_area.min.x + d.start_tick as f32 * ppu - panel.base.scroll_x;
        let y = panel_rect.min.y + panel.value_to_y((d.current_velocity.max(2) - 1) as f32, 126.0);
        let gate_w = (d.end_tick - d.start_tick) as f32 * ppu;
        preview = Some(VelocityPreview {
            markers: vec![VelocityMarkerPreview {
                center: egui::pos2(x, y),
                radius: 2.0,
                line_to: (gate_w > 0.5).then_some(egui::pos2(x + gate_w, y)),
                selected: true,
            }],
            color,
        });
        tooltip = pos.map(|p| (d.start_tick, d.current_velocity as f32, p));

        if released {
            if d.moved && d.current_velocity != d.start_velocity {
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
            drag = None;
        }
    }

    if let Some(d) = drag {
        ui.ctx().data_mut(|map| map.insert_temp(drag_id, d));
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    } else {
        ui.ctx().data_mut(|map| map.remove::<MarkerDrag>(drag_id));
        if hit.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
    }

    let hover_note = if drag.is_none() {
        hit.map(|m| VelocityHoverNote {
            track: m.track(),
            key: m.key(),
            start_tick: m.tick,
            end_tick: m.tick.saturating_add(m.length),
        })
    } else {
        None
    };

    (edits, preview, tooltip, hover_note)
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_core::Note;
    use yinhe_types::NoteBucket;

    struct MockSource {
        notes: NoteBucket,
    }

    impl NoteSource for MockSource {
        fn key_notes(&self, key: u8) -> &NoteBucket {
            // 测试音符都放在 key 60
            if key == 60 {
                &self.notes
            } else {
                static EMPTY: std::sync::LazyLock<NoteBucket> =
                    std::sync::LazyLock::new(NoteBucket::default);
                &EMPTY
            }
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
        let src = MockSource {
            notes: NoteBucket::from_sorted(vec![note(0, 100, 150, 64)]),
        };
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
        let mut output = ctx.run_ui(raw, |ui| {
            let _ = handle_velocity_marker_interaction(
                ui,
                grid,
                grid,
                &mut panel,
                &markers,
                Some(&src),
                &[],
                &mut selected,
                &[[0.8, 0.8, 0.8, 1.0]],
                0,
            );
        });
        output.textures_delta.clear();
        assert!(
            selected.contains(0, 100, 60),
            "点击力度 marker 应把对应音符写入 PR Selection"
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
            hit_test_velocity_marker(&markers, egui::pos2(100.0, 40.0), grid, grid, &panel, 1.0)
                .is_some(),
            "圆点应命中"
        );
        assert!(
            hit_test_velocity_marker(&markers, egui::pos2(125.0, 40.0), grid, grid, &panel, 1.0)
                .is_some(),
            "gate 横线应命中"
        );
        assert!(
            hit_test_velocity_marker(&markers, egui::pos2(100.0, 10.0), grid, grid, &panel, 1.0)
                .is_none(),
            "远离 marker 不应命中"
        );
        assert!(
            hit_test_velocity_marker(&markers, egui::pos2(200.0, 40.0), grid, grid, &panel, 1.0)
                .is_none(),
            "超出 gate 右端不应命中"
        );
    }

    #[test]
    fn marker_id_requires_unique_velocity_and_gate_match() {
        let ambiguous = MockSource {
            notes: NoteBucket::from_sorted(vec![
                note(0, 100, 150, 64),
                Note {
                    id: 999,
                    ..note(0, 100, 150, 64)
                },
            ]),
        };
        assert_eq!(
            resolve_marker_note_id(Some(&ambiguous), marker(100, 50, 64, 0, 60)),
            None
        );

        let unique = MockSource {
            notes: NoteBucket::from_sorted(vec![
                note(0, 100, 150, 64),
                Note {
                    id: 999,
                    ..note(0, 100, 151, 64)
                },
            ]),
        };
        assert_eq!(
            resolve_marker_note_id(Some(&unique), marker(100, 50, 64, 0, 60)),
            Some(100)
        );
    }

    #[test]
    fn marker_click_without_vertical_drag_keeps_original_velocity() {
        let panel = AutomationPanelView {
            panel_height: 80.0,
            ..Default::default()
        };
        let rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 80.0));
        let y = panel.value_to_y(63.0, 126.0);
        let drag = MarkerDrag {
            id: 1,
            track: 0,
            key: 60,
            start_tick: 100,
            end_tick: 150,
            start_y: y,
            start_velocity: 64,
            current_velocity: 64,
            moved: false,
        };
        assert_eq!(velocity_after_drag(&panel, rect, drag, y), 64);
    }

    #[test]
    fn segment_hits_only_active_track_and_interpolates() {
        let src = MockSource {
            notes: NoteBucket::from_sorted(vec![
                note(0, 100, 200, 64),
                note(1, 300, 400, 64), // 其他音轨：不命中
                note(0, 500, 600, 64),
            ]),
        };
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
        let src = MockSource {
            notes: NoteBucket::from_sorted(vec![note(0, 100, 200, 64), note(0, 110, 200, 64)]),
        };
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
        let src = MockSource {
            notes: NoteBucket::from_sorted(vec![note(0, 100, 200, 64), note(0, 110, 200, 64)]),
        };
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
        let src = MockSource {
            notes: NoteBucket::from_sorted(vec![note(0, 100, 200, 64)]),
        };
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
        let src = MockSource {
            notes: NoteBucket::from_sorted(vec![note(0, 0, 100, 64), note(0, 1000, 1100, 64)]),
        };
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
}
