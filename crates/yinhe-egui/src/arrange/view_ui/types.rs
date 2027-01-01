use std::collections::HashSet;

use eframe::egui;

use yinhe_core::Selection;
use yinhe_types::{ArRow, ArRowLayout, ArrangementView, HiddenNotes, MAX_KEY, NoteSource};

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
        let lo_y = (scroll_y as f32 + sy).max(0.0);
        let hi_y = (scroll_y as f32 + ey).max(0.0);
        let hit_lo = row_layout.hit_at_music_y(lo_y, lh)?;
        let track_lo = hit_lo.track();
        let track_hi = row_layout
            .hit_at_music_y(hi_y, lh)
            .and_then(ArRow::track_opt)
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

/// 按视口反向查询当前选中的可见音符：AR 拖动只原子化当前窗口，不缓存全选区。
fn query_selected_in_window(
    selected: &Selection,
    midi: Option<&dyn NoteSource>,
    track_visible: &[bool],
    tick_lo_f: f64,
    tick_hi_f: f64,
) -> Vec<crate::selection::drag::CollectedNote> {
    if midi.is_none() {
        return Vec::new();
    }
    let lo_f = tick_lo_f.max(0.0);
    let hi_f = tick_hi_f.max(lo_f);
    if hi_f <= lo_f {
        return Vec::new();
    }
    let lo = lo_f.floor().min(f64::from(u32::MAX)) as u32;
    let hi = hi_f.ceil().min(f64::from(u32::MAX)) as u32;
    if lo >= hi {
        return Vec::new();
    }
    crate::selection::drag::collect_selected_notes_in_rect_range(
        selected,
        midi,
        track_visible,
        &HashSet::new(),
        &[],
        lo,
        hi,
        0,
        MAX_KEY,
    )
}

fn collect_visible_hidden(
    view: &ArrangementView,
    view_width: f32,
    selected: &Selection,
    midi: Option<&dyn NoteSource>,
    track_visible: &[bool],
) -> (HiddenNotes, (f64, f64)) {
    let (tick_lo, tick_hi) = view.visible_tick_range(view_width);
    let tick_lo = tick_lo.max(0.0);
    let tick_hi = tick_hi.max(tick_lo);
    let mut hidden = HiddenNotes::default();
    for info in query_selected_in_window(selected, midi, track_visible, tick_lo, tick_hi) {
        if f64::from(info.start_tick) < tick_hi && f64::from(info.end_tick) > tick_lo {
            hidden.insert(info.id, info.key);
        }
    }
    (hidden, (tick_lo, tick_hi))
}

/// 选框整体移动：按目标视口反推源窗口生成 ghost，原位置可见音符按 id 隐藏。
///
/// 只在当前可见窗口内查询，不再于拖拽启动时物化全选区、也不每帧遍历 K 个成员。
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_ghosts_for_move_selected(
    view: &ArrangementView,
    view_width: f32,
    dt: i64,
    dtr: i32,
    alt: bool,
    selected: &Selection,
    midi: Option<&dyn NoteSource>,
    track_visible: &[bool],
    num_tracks: u16,
) -> (Vec<GhostNote>, HiddenNotes) {
    let mut ghosts = Vec::new();
    let mut hidden = HiddenNotes::default();
    if dt == 0 && dtr == 0 {
        return (ghosts, hidden);
    }
    let max_track = (num_tracks as i32 - 1).max(0) as u16;
    let (tick_lo, tick_hi) = view.visible_tick_range(view_width);
    let tick_lo = tick_lo.max(0.0);
    let tick_hi = tick_hi.max(tick_lo);
    if !alt {
        hidden = collect_visible_hidden(view, view_width, selected, midi, track_visible).0;
    }
    // 目标可见窗口按 -dt 反推源起点窗口；长音符左侧由 NoteSource 的
    // max_note_len 保守外扩，下面仍按映射后的实际区间精确裁剪。
    let source_lo = (tick_lo - dt as f64).max(0.0);
    let source_hi = (tick_hi - dt as f64).max(0.0);
    for note in query_selected_in_window(selected, midi, track_visible, source_lo, source_hi) {
        let new_tick = (i64::from(note.start_tick) + dt).max(0) as u32;
        let len = note.end_tick - note.start_tick;
        let new_end = new_tick + len;
        let new_track = (i32::from(note.track) + dtr).clamp(0, i32::from(max_track)) as u16;
        if f64::from(new_tick) < tick_hi && f64::from(new_end) > tick_lo {
            ghosts.push((new_tick, new_end, note.key, new_track));
        }
    }
    (ghosts, hidden)
}

/// 选框整体变速：左端 `t0` 固定，按目标视口逆映射回源窗口查选中音符。
///
/// 只在 `new_t1` 实际变化时生成；隐藏原位置按当前可见窗口按 id 查询。
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_ghosts_for_scale_selected(
    view: &ArrangementView,
    view_width: f32,
    t0: f64,
    old_t1: f64,
    new_t1: f64,
    selected: &Selection,
    midi: Option<&dyn NoteSource>,
    track_visible: &[bool],
) -> (Vec<GhostNote>, HiddenNotes) {
    let mut ghosts = Vec::new();
    let mut hidden = HiddenNotes::default();
    let old_span = old_t1 - t0;
    if old_span <= 0.0 || (new_t1 - old_t1).abs() < 1e-9 {
        return (ghosts, hidden);
    }
    let factor = (new_t1 - t0) / old_span;
    let (hidden_notes, (tick_lo, tick_hi)) =
        collect_visible_hidden(view, view_width, selected, midi, track_visible);
    hidden = hidden_notes;
    // 目标窗口反向映射回源 tick 窗口。
    let src_a = t0 + (tick_lo - t0) / factor;
    let src_b = t0 + (tick_hi - t0) / factor;
    let src_lo = src_a.min(src_b).max(0.0);
    let src_hi = src_a.max(src_b).max(0.0);
    for note in query_selected_in_window(selected, midi, track_visible, src_lo, src_hi) {
        let new_start = (t0 + (f64::from(note.start_tick) - t0) * factor)
            .round()
            .max(t0) as u32;
        let new_end = (t0 + (f64::from(note.end_tick) - t0) * factor)
            .round()
            .max(f64::from(new_start + 1)) as u32;
        if f64::from(new_start) < tick_hi && f64::from(new_end) > tick_lo {
            ghosts.push((new_start, new_end, note.key, note.track));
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
    use yinhe_types::HiddenFilter;

    fn make_view(ppu: f64) -> ArrangementView {
        let mut view = ArrangementView::default();
        view.base.pixels_per_tick = ppu;
        view.base.scroll_x = 0.0;
        view.base.scroll_y = 0.0;
        view.base.left_panel_width = 0.0;
        view
    }

    /// ghost 按新位置做视口裁剪并叠加位移；hidden 按原位置裁剪。
    #[test]
    fn build_ghosts_culls_outside_tick_range_and_offsets() {
        let view = make_view(1.0);
        let midi =
            yinhe_test_helpers::make_midi(vec![(60, 100, 200, 0, 100), (61, 5000, 5100, 0, 100)]);
        let mut selected = Selection::default();
        selected.add_rect(0, 6000, 0, MAX_KEY);
        let (ghosts, hidden) = build_ghosts_for_move_selected(
            &view,
            1000.0,
            50,
            0,
            false,
            &selected,
            Some(&midi),
            &[true; 4],
            4,
        );
        assert_eq!(ghosts, vec![(150, 250, 60, 0)]);
        assert_eq!(hidden.hidden_count(), 1, "只有视口内的原音符产生 hidden");
        let inside = yinhe_types::Note {
            id: 1,
            start_tick: 100,
            end_tick: 200,
            track: 0,
            velocity: 100,
        };
        let outside = yinhe_types::Note {
            id: 2,
            start_tick: 5000,
            end_tick: 5100,
            track: 0,
            velocity: 100,
        };
        assert!(HiddenFilter::is_hidden(&hidden, &inside, 60));
        assert!(!HiddenFilter::is_hidden(&hidden, &outside, 61));
    }

    /// alt（复制）模式不产生 hidden；零位移无 ghost/hidden。
    #[test]
    fn build_ghosts_alt_keeps_originals_and_zero_delta_is_empty() {
        let view = make_view(1.0);
        let midi = yinhe_test_helpers::make_midi(vec![(60, 100, 200, 0, 100)]);
        let mut selected = Selection::default();
        selected.add_rect(0, 1000, 0, MAX_KEY);
        let (ghosts, hidden) = build_ghosts_for_move_selected(
            &view,
            1000.0,
            10,
            0,
            true,
            &selected,
            Some(&midi),
            &[true; 4],
            4,
        );
        assert_eq!(ghosts.len(), 1);
        assert!(hidden.is_empty(), "alt 模式不隐藏原音符");
        let (g0, h0) = build_ghosts_for_move_selected(
            &view,
            1000.0,
            0,
            0,
            false,
            &selected,
            Some(&midi),
            &[true; 4],
            4,
        );
        assert!(g0.is_empty() && h0.is_empty(), "零位移无 ghost/hidden");
    }

    /// 变速 ghost：t0 固定，右端拉伸 factor 倍；零变化不出 ghost。
    #[test]
    fn build_ghosts_for_scale_stretches_notes() {
        let view = make_view(1.0);
        let midi =
            yinhe_test_helpers::make_midi(vec![(60, 100, 200, 0, 100), (61, 900, 1000, 1, 100)]);
        let mut selected = Selection::default();
        selected.add_rect_track(0, 5000, 0, MAX_KEY, 0, 3);
        let (ghosts, hidden) = build_ghosts_for_scale_selected(
            &view,
            5000.0,
            100.0,
            1000.0,
            1900.0,
            &selected,
            Some(&midi),
            &[true; 4],
        );
        assert_eq!(
            ghosts,
            vec![(100, 300, 60, 0), (1700, 1900, 61, 1)],
            "左端固定，内部/右端按 factor=2 拉伸"
        );
        assert_eq!(hidden.hidden_count(), 2, "原音符应隐藏");
        let (none, hidden_none) = build_ghosts_for_scale_selected(
            &view,
            5000.0,
            100.0,
            1000.0,
            1000.0,
            &selected,
            Some(&midi),
            &[true; 4],
        );
        assert!(
            none.is_empty() && hidden_none.is_empty(),
            "零变化不产生 ghost/hidden"
        );
    }

    /// 轨道位移 clamp 到 [0, num_tracks-1]。
    #[test]
    fn build_ghosts_clamps_track_delta() {
        let view = make_view(1.0);
        let midi =
            yinhe_test_helpers::make_midi(vec![(60, 100, 200, 0, 100), (61, 100, 200, 3, 100)]);
        let mut selected = Selection::default();
        selected.add_rect_track(0, 1000, 0, MAX_KEY, 0, 3);
        let (down, _) = build_ghosts_for_move_selected(
            &view,
            1000.0,
            0,
            -5,
            false,
            &selected,
            Some(&midi),
            &[true; 4],
            4,
        );
        assert_eq!(down[0].3, 0, "下移越界 clamp 到 0");
        let (up, _) = build_ghosts_for_move_selected(
            &view,
            1000.0,
            0,
            5,
            false,
            &selected,
            Some(&midi),
            &[true; 4],
            4,
        );
        assert_eq!(up[1].3, 3, "上移越界 clamp 到 num_tracks-1");
    }

    /// 全选区只覆盖当前视口：远离视口的选中音符不参与 ghost/hidden。
    #[test]
    fn viewport_query_skips_selected_notes_outside_window() {
        let view = make_view(1.0);
        let midi = yinhe_test_helpers::make_midi(vec![
            (60, 100, 200, 0, 100),
            (60, 900_000, 900_100, 0, 100),
        ]);
        let mut selected = Selection::default();
        selected.add_rect_track(0, 1_000_000, 0, MAX_KEY, 0, 1);
        let (ghosts, hidden) = build_ghosts_for_move_selected(
            &view,
            1000.0,
            50,
            0,
            false,
            &selected,
            Some(&midi),
            &[true; 2],
            2,
        );
        assert_eq!(ghosts, vec![(150, 250, 60, 0)]);
        assert_eq!(hidden.hidden_count(), 1, "只隐藏视口内原音符");
    }

    /// AR 隐藏同样按 id，同位置另一条未选中重音保持可见。
    #[test]
    fn viewport_query_hidden_uses_note_id() {
        let view = make_view(1.0);
        let midi =
            yinhe_test_helpers::make_midi(vec![(60, 100, 200, 0, 100), (60, 100, 200, 0, 70)]);
        let target = *midi.key_notes(60).iter().next().unwrap();
        let mut selected = Selection::default();
        selected.add_rect_track(0, 1000, 0, MAX_KEY, 0, 1);
        selected.set_members([target.id]);
        let (_, hidden) = build_ghosts_for_move_selected(
            &view,
            1000.0,
            10,
            0,
            false,
            &selected,
            Some(&midi),
            &[true; 2],
            2,
        );
        assert_eq!(hidden.hidden_count(), 1);
        let other = *midi.key_notes(60).iter().nth(1).unwrap();
        assert!(HiddenFilter::is_hidden(&hidden, &target, 60));
        assert!(!HiddenFilter::is_hidden(&hidden, &other, 60));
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
    /// AM 力度框选写入的显式成员选区（扫描矩形覆盖全部键，但只有部分成员）
    /// 被 AR 拖动/隐藏完整消费：非成员音符既不生成 ghost，也不被误隐藏。
    #[test]
    fn ar_move_uses_explicit_members_of_am_velocity_selection() {
        let view = make_view(1.0);
        let midi = yinhe_test_helpers::make_midi(vec![
            (60, 100, 200, 0, 30),
            (64, 100, 200, 0, 100),
            (70, 100, 200, 0, 30),
        ]);
        let id_of = |key: u8| -> u32 {
            midi.notes[key as usize]
                .range(100, 101)
                .next()
                .expect("音符")
                .id
        };
        let (a, b, c) = (id_of(60), id_of(64), id_of(70));
        let mut selected = Selection::default();
        // 与 AM 力度框选相同的扫描矩形形态：tick × 全键 × 目标轨。
        selected.add_rect_track(0, 1000, 0, MAX_KEY, 0, 0);
        selected.set_members([a, c]);
        assert!(!selected.members_contains(b));
        let (ghosts, hidden) = build_ghosts_for_move_selected(
            &view,
            1000.0,
            50,
            0,
            false,
            &selected,
            Some(&midi),
            &[true; 4],
            4,
        );
        let keys: Vec<u8> = ghosts.iter().map(|g| g.2).collect();
        assert_eq!(keys, vec![60, 70], "AR 只移动两个显式成员");
        assert!(ghosts.iter().all(|g| g.0 == 150 && g.1 == 250));
        assert_eq!(hidden.hidden_count(), 2, "只隐藏已移动的两个成员");
        let inside_b = yinhe_types::Note {
            id: b,
            start_tick: 100,
            end_tick: 200,
            track: 0,
            velocity: 100,
        };
        assert!(
            !HiddenFilter::is_hidden(&hidden, &inside_b, 64),
            "同扫描矩形内的非成员 B 不得被 AR 隐藏"
        );
    }
}
