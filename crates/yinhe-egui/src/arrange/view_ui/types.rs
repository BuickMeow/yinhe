use eframe::egui;

use yinhe_types::{ArRow, ArRowLayout, ArrangementView, HiddenNotes};

/// 走带视图拖拽预览：(start_tick, end_tick, key, track)。
/// 走带音符不参与 PR 力度填充，不需要力度字段。
pub(crate) type GhostNote = (u32, u32, u8, u16);

/// 吸附后的选框边界：view 局部坐标 + tick/track 范围。
pub(crate) struct ArrSnappedBounds {
    pub view_sx: f32,
    pub view_ex: f32,
    pub view_sy: f32,
    pub view_ey: f32,
    pub t_start: f64,
    pub t_end: f64,
    pub track_lo: usize,
    pub track_hi: usize,
}

/// Compute snapped selection bounds for arrangement.
/// 行号（均匀行空间）→ 音轨索引用 ArRowLayout 换算：AM 子行归到所属音轨。
pub(crate) fn arrange_snapped_bounds(
    start: egui::Pos2,
    end: egui::Pos2,
    view: &ArrangementView,
    row_layout: &ArRowLayout,
    data: &crate::arrange::ArrangeData<'_>,
    vertical: bool,
) -> Option<ArrSnappedBounds> {
    let sx = start.x.min(end.x);
    let ex = start.x.max(end.x);
    let tick_s = view.x_to_tick(sx);
    let tick_e = view.x_to_tick(ex);
    let snapped_s =
        crate::view_interaction::snap_tick(tick_s, data.quantize, data.ppq, data.bar_line_data);
    let snapped_e =
        crate::view_interaction::snap_tick(tick_e, data.quantize, data.ppq, data.bar_line_data);
    let t_start = snapped_s.min(snapped_e);
    let mut t_end = snapped_s.max(snapped_e);
    let interval = data.quantize.tick_interval(data.ppq) as f64;
    if t_end <= t_start {
        t_end =
            yinhe_editor_core::quantize::selection_min_end(t_start, interval, data.bar_line_data);
    }
    if data.num_tracks == 0 {
        return None;
    }
    let lh = view.lane_height();
    let scroll_y = view.base.scroll_y;
    let (track_lo, track_hi, view_sy, view_ey) = if vertical {
        let th = data.num_tracks - 1;
        (
            0,
            th,
            0.0,
            (f64::from(data.num_tracks as f32 * lh) - scroll_y) as f32,
        )
    } else {
        let sy = start.y.min(end.y);
        let ey = start.y.max(end.y);
        let row_lo = ((scroll_y + f64::from(sy)) / f64::from(lh))
            .floor()
            .max(0.0) as usize;
        let row_hi = ((scroll_y + f64::from(ey)) / f64::from(lh))
            .floor()
            .max(0.0) as usize;
        if row_lo >= row_layout.total_rows() {
            return None;
        }
        let track_lo = row_layout
            .row_hit(row_lo)
            .and_then(|h| h.track_opt())
            .unwrap_or_else(|| data.num_tracks.saturating_sub(1));
        let track_hi = row_layout
            .row_hit(row_hi.min(row_layout.total_rows().saturating_sub(1)))
            .and_then(|h| h.track_opt())
            .unwrap_or_else(|| data.num_tracks.saturating_sub(1));
        let view_sy = (f64::from(row_layout.track_y(track_lo, lh)) - scroll_y) as f32;
        let view_ey = (f64::from(row_layout.track_y(track_hi, lh))
            + f64::from(row_layout.track_height(track_hi, lh))
            - scroll_y) as f32;
        (track_lo, track_hi, view_sy, view_ey)
    };
    let view_sx = view.tick_to_x(t_start);
    let view_ex = view.tick_to_x(t_end);
    Some(ArrSnappedBounds {
        view_sx,
        view_ex,
        view_sy,
        view_ey,
        t_start,
        t_end,
        track_lo,
        track_hi,
    })
}

pub(crate) fn is_inside_sel_rect(
    arr_sel_rect: &[(f64, f64, usize, usize)],
    hover_pos: Option<egui::Pos2>,
    content_rect: egui::Rect,
    view: &ArrangementView,
    row_layout: &ArRowLayout,
) -> bool {
    arr_sel_rect
        .iter()
        .any(|&(t_start, t_end, track_lo, track_hi)| {
            hover_pos.is_some_and(|pos| {
                let local = egui::pos2(pos.x - content_rect.min.x, pos.y - content_rect.min.y);
                let lh = view.lane_height();
                let scroll_y = view.base.scroll_y;
                let sy = (f64::from(row_layout.track_y(track_lo, lh)) - scroll_y) as f32;
                let ey = (f64::from(row_layout.track_y(track_hi, lh))
                    + f64::from(row_layout.track_height(track_hi, lh))
                    - scroll_y) as f32;
                let sx = view.tick_to_x(t_start);
                let ex = view.tick_to_x(t_end);
                let rect = egui::Rect::from_min_max(
                    egui::pos2(sx.min(ex), sy.min(ey)),
                    egui::pos2(sx.max(ex), sy.max(ey)),
                );
                rect.contains(local)
            })
        })
}

pub(crate) fn is_on_am_row(
    hover_pos: Option<egui::Pos2>,
    hit_rect: egui::Rect,
    content_rect: egui::Rect,
    view: &ArrangementView,
    row_layout: &ArRowLayout,
    _conductor_track_idx: Option<u16>,
) -> bool {
    hover_pos.is_some_and(|pos| {
        hit_rect.contains(pos)
            && matches!(
                row_layout.hit_at_music_y(
                    (f64::from(pos.y - content_rect.min.y) + view.base.scroll_y) as f32,
                    view.lane_height(),
                ),
                Some(ArRow::Automation(..))
            )
    })
}

/// 用拖拽开始时缓存的选中音符构建 ghost/hidden（每帧只做视口裁剪）。
///
/// `notes` 由调用方在拖拽启动时用 `collect_selected_notes` 收集一次并缓存；
/// 全选拖拽时每帧从「全选区重扫 + GB 级构建」降到可见音符数。
/// `tick_range` 为当前可见 tick 范围（半开）。
pub(crate) fn build_ghosts_for_move(
    dt: i64,
    dtr: i32,
    alt: bool,
    notes: &[crate::selection::drag::CollectedNote],
    tick_range: (f64, f64),
    num_tracks: u16,
) -> (Vec<GhostNote>, HiddenNotes) {
    let mut ghosts = Vec::new();
    let mut hidden = HiddenNotes::default();
    if dt == 0 && dtr == 0 {
        return (ghosts, hidden);
    }
    let max_track = (num_tracks as i32 - 1).max(0) as u16;
    let (tick_lo, tick_hi) = tick_range;
    for note in notes {
        let new_tick = (note.start_tick as i64 + dt).max(0) as u32;
        let len = note.end_tick - note.start_tick;
        let new_end = new_tick + len;
        let new_track = (note.track as i32 + dtr).max(0).min(max_track as i32) as u16;
        // ghost 按新位置裁剪，hidden 按原位置裁剪（视口外不参与渲染）。
        if (new_tick as f64) < tick_hi && (new_end as f64) > tick_lo {
            ghosts.push((new_tick, new_end, note.key, new_track));
        }
        if !alt && (note.start_tick as f64) < tick_hi && (note.end_tick as f64) > tick_lo {
            hidden.insert(note.id, note.key);
        }
    }
    (ghosts, hidden)
}

/// 选框整体变速的 ghost：左端 `t0` 固定，`[t0, old_t1]` 按 `new_t1` 拉伸。
///
/// 只在 `new_t1` 实际变化时生成；量化 OFF 时每帧的原始 tick 都会让它变化，
/// 因此同样是连续预览，不需要静态位图。
pub(crate) fn build_ghosts_for_scale(
    t0: f64,
    old_t1: f64,
    new_t1: f64,
    notes: &[crate::selection::drag::CollectedNote],
    tick_range: (f64, f64),
) -> (Vec<GhostNote>, HiddenNotes) {
    let mut ghosts = Vec::new();
    let mut hidden = HiddenNotes::default();
    let old_span = old_t1 - t0;
    if old_span <= 0.0 || (new_t1 - old_t1).abs() < 1e-9 {
        return (ghosts, hidden);
    }
    let factor = (new_t1 - t0) / old_span;
    let (tick_lo, tick_hi) = tick_range;
    for note in notes {
        let new_start = (t0 + (f64::from(note.start_tick) - t0) * factor)
            .round()
            .max(t0) as u32;
        let new_end = (t0 + (f64::from(note.end_tick) - t0) * factor)
            .round()
            .max(f64::from(new_start + 1)) as u32;
        if f64::from(new_start) < tick_hi && f64::from(new_end) > tick_lo {
            ghosts.push((new_start, new_end, note.key, note.track));
        }
        if f64::from(note.start_tick) < tick_hi && f64::from(note.end_tick) > tick_lo {
            hidden.insert(note.id, note.key);
        }
    }
    (ghosts, hidden)
}

pub(crate) fn auto_scroll_arrange(
    ui: &mut egui::Ui,
    view: &mut ArrangementView,
    row_layout: &ArRowLayout,
    hit_rect: egui::Rect,
    content_rect: egui::Rect,
    pos: egui::Pos2,
    total_ticks: f64,
) {
    let lh = view.lane_height();
    let full_w = content_rect.width();
    crate::selection::drag::auto_scroll_on_drag(ui, &mut view.base, hit_rect, pos, |base, _, h| {
        base.clamp_scroll_x(full_w, total_ticks);
        let max_scroll_y = f64::from(((row_layout.total_rows() + 1) as f32 * lh - h).max(0.0));
        base.scroll_y = base.scroll_y.clamp(0.0, max_scroll_y);
    });
}

pub(crate) fn snapped_delta(
    origin_tick: f64,
    current_tick: f64,
    quantize: yinhe_editor_core::quantize::QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[yinhe_types::TimeSigEvent])>,
) -> i64 {
    let a = crate::view_interaction::snap_tick(origin_tick, quantize, ppq, bar_line_data);
    let b = crate::view_interaction::snap_tick(current_tick, quantize, ppq, bar_line_data);
    (b - a).round() as i64
}

/// 选区整体移动的 snab delta（锚定选区起点，而不是鼠标按下点）。
///
/// 选区起点不在量化格上时（例如导入 MIDI 恰好落在工程末尾的非整格处），
/// 第一次拖动会把起点吸到拖动方向的下一条量化线，之后按格移动；起点已在
/// 格上时保持旧的“两端各自吸附再取差”行为，不会产生额外跳动。
pub(crate) fn snapped_selection_delta(
    sel_start: f64,
    origin_tick: f64,
    current_tick: f64,
    quantize: yinhe_editor_core::quantize::QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[yinhe_types::TimeSigEvent])>,
) -> i64 {
    let interval = quantize.tick_interval(ppq) as f64;
    if interval <= 0.0 {
        return (current_tick - origin_tick).round() as i64;
    }
    let ratio = sel_start / interval;
    if (ratio - ratio.round()).abs() < 1e-6 {
        return snapped_delta(origin_tick, current_tick, quantize, ppq, bar_line_data);
    }
    let raw = current_tick - origin_tick;
    if raw.abs() < 1e-9 {
        return 0;
    }
    let target = sel_start + raw;
    let snapped = if raw > 0.0 {
        crate::view_interaction::snap_tick_ceil(target, quantize, ppq, bar_line_data)
    } else {
        crate::view_interaction::snap_tick_floor(target, quantize, ppq, bar_line_data)
    };
    (snapped - sel_start).round() as i64
}

pub(crate) fn delta_tracks(origin_tr: f32, current_tr: f32, vertical: bool) -> i32 {
    if vertical {
        0
    } else {
        (current_tr - origin_tr).round() as i32
    }
}

/// 把拖拽 delta 截断到"内容最左 tick 不越过 0"。
///
/// `min_tick` = 选区内容（音符/选框/自动化事件）的最左 tick；`INFINITY`
/// 表示无约束。用于 AR 拖动选区：拖动到 tick 0 后再往前拖应停住，而不是把
/// 选区压扁到 0。
pub(crate) fn clamp_delta_to_zero(dt: i64, min_tick: f64) -> i64 {
    if min_tick.is_finite() {
        dt.max(-(min_tick.max(0.0).floor() as i64))
    } else {
        dt
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::selection::drag::CollectedNote;
    use yinhe_types::HiddenFilter;

    fn note(track: u16, start: u32, end: u32, key: u8) -> CollectedNote {
        CollectedNote {
            id: start + 1,
            track,
            start_tick: start,
            end_tick: end,
            key,
            velocity: 100,
        }
    }

    /// ghost 按新位置做视口裁剪并叠加位移；hidden 按原位置裁剪。
    #[test]
    fn build_ghosts_culls_outside_tick_range_and_offsets() {
        let notes = vec![note(0, 100, 200, 60), note(0, 5000, 5100, 61)];
        let (ghosts, hidden) = build_ghosts_for_move(50, 0, false, &notes, (0.0, 1000.0), 4);
        assert_eq!(ghosts, vec![(150, 250, 60, 0)]);
        assert_eq!(hidden.hidden_count(), 1, "只有视口内的原音符产生 hidden");
        let inside = yinhe_types::Note {
            id: 101,
            start_tick: 100,
            end_tick: 200,
            track: 0,
            velocity: 100,
        };
        let outside = yinhe_types::Note {
            id: 5001,
            start_tick: 5000,
            end_tick: 5100,
            track: 0,
            velocity: 100,
        };
        assert!(yinhe_types::HiddenFilter::is_hidden(&hidden, &inside, 60));
        assert!(!yinhe_types::HiddenFilter::is_hidden(&hidden, &outside, 61));
    }

    /// alt（复制）模式不产生 hidden；零位移无 ghost/hidden。
    #[test]
    fn build_ghosts_alt_keeps_originals_and_zero_delta_is_empty() {
        let notes = vec![note(0, 100, 200, 60)];
        let (ghosts, hidden) = build_ghosts_for_move(10, 0, true, &notes, (0.0, 1000.0), 4);
        assert_eq!(ghosts.len(), 1);
        assert!(hidden.is_empty(), "alt 模式不隐藏原音符");
        let (g0, h0) = build_ghosts_for_move(0, 0, false, &notes, (0.0, 1000.0), 4);
        assert!(g0.is_empty() && h0.is_empty(), "零位移无 ghost/hidden");
    }

    /// 变速 ghost：t0 固定，右端拉伸 factor 倍；零变化不出 ghost。
    #[test]
    fn build_ghosts_for_scale_stretches_notes() {
        let notes = vec![note(0, 100, 200, 60), note(1, 900, 1000, 61)];
        let (ghosts, hidden) = build_ghosts_for_scale(100.0, 1000.0, 1900.0, &notes, (0.0, 5000.0));
        assert_eq!(
            ghosts,
            vec![(100, 300, 60, 0), (1700, 1900, 61, 1)],
            "左端固定，内部/右端按 factor=2 拉伸"
        );
        assert_eq!(hidden.hidden_count(), 2, "原音符应隐藏");
        let (none, hidden_none) =
            build_ghosts_for_scale(100.0, 1000.0, 1000.0, &notes, (0.0, 5000.0));
        assert!(
            none.is_empty() && hidden_none.is_empty(),
            "零变化不产生 ghost/hidden"
        );
    }

    /// 轨道位移 clamp 到 [0, num_tracks-1]。
    #[test]
    fn build_ghosts_clamps_track_delta() {
        let notes = vec![note(0, 100, 200, 60), note(3, 100, 200, 61)];
        let (down, _) = build_ghosts_for_move(0, -5, false, &notes, (0.0, 1000.0), 4);
        assert_eq!(down[0].3, 0, "下移越界 clamp 到 0");
        let (up, _) = build_ghosts_for_move(0, 5, false, &notes, (0.0, 1000.0), 4);
        assert_eq!(up[1].3, 3, "上移越界 clamp 到 num_tracks-1");
    }

    /// snapped_delta 对 origin 与 current 分别吸附后再取差（1/16 = 120 tick）。
    #[test]
    fn snapped_delta_quantizes_both_ends() {
        use yinhe_editor_core::quantize::QuantizePreset;

        let d = snapped_delta(130.0, 370.0, QuantizePreset::Fraction(1, 16), 480, None);
        assert_eq!(d, 240, "130→120、370→360，delta=240");
        let d = snapped_delta(130.0, 130.0, QuantizePreset::Fraction(1, 16), 480, None);
        assert_eq!(d, 0, "同一位置吸附后 delta=0");
    }

    /// 选区起点不在格上时，第一次拖动吸到下一条量化线。
    #[test]
    fn snapped_selection_delta_snaps_off_grid_start() {
        use yinhe_editor_core::quantize::QuantizePreset;

        // 起点 100（1/16 = 120 的格上为 0/120），向右拖 10 →
        // 目标 110 应吸到 120，delta = 20 而不是 0。
        let d = snapped_selection_delta(
            100.0,
            500.0,
            510.0,
            QuantizePreset::Fraction(1, 16),
            480,
            None,
        );
        assert_eq!(d, 20);
        // 起点已在格上：保持旧的整格移动。
        let d = snapped_selection_delta(
            120.0,
            500.0,
            610.0,
            QuantizePreset::Fraction(1, 16),
            480,
            None,
        );
        assert_eq!(d, 120);
    }

    /// delta_tracks：纵向视图恒 0（无轨道轴）；横向按行号差四舍五入。
    #[test]
    fn delta_tracks_is_zero_when_vertical() {
        assert_eq!(delta_tracks(1.0, 3.0, true), 0, "纵向无轨道位移");
        assert_eq!(delta_tracks(1.0, 3.4, false), 2, "横向向上移动 2 行");
        assert_eq!(delta_tracks(3.0, 1.0, false), -2, "横向向下移动 2 行");
    }

    /// AR 拖拽：内容最左 tick 撞 0 后 delta 截断，不能继续往左。
    #[test]
    fn clamp_delta_does_not_cross_zero() {
        // 选区最左 tick=480，往左拖 -2000，只能到 -480（左端落在 0）。
        assert_eq!(clamp_delta_to_zero(-2000, 480.0), -480);
        // 不超过边界时原样返回。
        assert_eq!(clamp_delta_to_zero(-100, 480.0), -100);
        // 往右拖不受影响。
        assert_eq!(clamp_delta_to_zero(300, 480.0), 300);
        // 无约束（INFINITY）不截断。
        assert_eq!(clamp_delta_to_zero(-2000, f64::INFINITY), -2000);
        // 已经贴着 0 时不能再往左。
        assert_eq!(clamp_delta_to_zero(-50, 0.0), 0);
    }
}
