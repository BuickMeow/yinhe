use rayon::prelude::*;
use yinhe_types::AutomationPanelView;
use yinhe_types::NoteSource;

use crate::vertex::VelocityBarInstance;

/// Stack red zone threshold for stacker.
const STACK_RED_ZONE: usize = 32 * 1024;
/// New stack segment size for stacker.
const STACK_SIZE: usize = 1024 * 1024;

/// Build velocity marker instances from NoteSource (automation panel, velocity mode).
///
/// Outputs `VelocityBarInstance` (16B) — semantic data only (tick, length, track,
/// velocity, key). All pixel positions and colors are computed on the GPU in
/// `vs_main_velocity` from uniforms + track_colors storage buffer.
///
/// 每个实例画一个圆点 + 一条 gate 横线。按 (tick ASC, velocity DESC, track ASC)
/// 排序后直接绘制（rayon 并行收集顺序不确定，此排序保证逐帧确定性）。同 tick
/// 的响音先画（被覆盖）、弱音后画（顶层可见）。
///
/// Uses `stacker::maybe_grow` to prevent stack overflow when processing
/// many notes at very low zoom levels.
/// 本帧力度实例的数据来源（上层只决策一次，构建与上传共同遵循）。
pub(crate) enum VelocityDrawSource<'a> {
    Raw,
    Summary {
        snapshot: &'a crate::automation::VelocitySnapshot,
        level: usize,
    },
    Retained,
    Empty,
}

pub fn build_velocity_bars(
    out: &mut Vec<VelocityBarInstance>,
    w: f32,
    midi: &dyn NoteSource,
    view: &AutomationPanelView,
    track_visible: &[bool],
    track_selected: &std::collections::HashSet<u16>,
    source: VelocityDrawSource<'_>,
) {
    let (tick_start, tick_end) = view.base.visible_tick_range(w);
    build_velocity_bars_in_range(
        out,
        midi,
        track_visible,
        track_selected,
        source,
        tick_start,
        tick_end,
    );
}

/// 与 [`build_velocity_bars`] 相同，但 Raw 路径按给定 tick 窗口构建
/// （窗口可大于当前可见范围，供滚动/缩放时复用已上传世界坐标实例）。
#[allow(clippy::too_many_arguments)]
pub fn build_velocity_bars_in_range(
    out: &mut Vec<VelocityBarInstance>,
    midi: &dyn NoteSource,
    track_visible: &[bool],
    track_selected: &std::collections::HashSet<u16>,
    source: VelocityDrawSource<'_>,
    tick_start: f64,
    tick_end: f64,
) {
    let summary_and_level = match source {
        VelocityDrawSource::Raw => None,
        VelocityDrawSource::Summary { snapshot, level } => Some((snapshot.summary(), level)),
        VelocityDrawSource::Retained | VelocityDrawSource::Empty => return,
    };
    if let Some((summary, level)) = summary_and_level {
        // 圆点来自圆点摘要档；横线来自独立的精确覆盖并集（不随圆点摘要丢区间）。
        let dots: Vec<VelocityBarInstance> = summary
            .level(level)
            .iter()
            .map(|b| VelocityBarInstance {
                tick: b.start_tick,
                length: b.end_tick.saturating_sub(b.start_tick),
                packed: VelocityBarInstance::pack(b.track, b.velocity, b.key),
                reserved: 0,
            })
            .collect();
        let intervals: Vec<LineInterval> = summary
            .lines()
            .iter()
            .map(|l| LineInterval {
                start: l.start_tick,
                end: l.end_tick,
                velocity: l.velocity,
                track: l.track,
                overlay: 0,
            })
            .collect();
        emit_velocity_layers(out, dots, intervals, track_selected);
        return;
    }

    let pad_start = tick_start.max(0.0) as u32;
    let pad_end = tick_end.max(0.0) as u32;

    let bars: Vec<VelocityBarInstance> = (0u8..=yinhe_types::MAX_KEY)
        .into_par_iter()
        .flat_map_iter(|key| {
            stacker::maybe_grow(STACK_RED_ZONE, STACK_SIZE, || {
                let notes = midi.key_notes_all_in_range(key, pad_start, pad_end);
                let mut local: Vec<VelocityBarInstance> = Vec::new();
                for note in notes {
                    if note.start_tick as f64 > pad_end as f64 {
                        break;
                    }
                    if (note.end_tick as f64) < pad_start as f64 {
                        continue;
                    }
                    let trk_idx = note.track as usize;
                    if !track_visible.get(trk_idx).copied().unwrap_or(true) {
                        continue;
                    }
                    local.push(VelocityBarInstance {
                        tick: note.start_tick,
                        length: note.end_tick - note.start_tick,
                        packed: VelocityBarInstance::pack(note.track, note.velocity, key),
                        reserved: 0,
                    });
                }
                local
            })
        })
        .collect();

    // 最普通排列：按 (tick ASC, velocity DESC, track ASC) 排序后直接绘制。
    // rayon 并行收集顺序不确定，此排序保证逐帧确定性；同 tick 响音先画
    // （被覆盖），弱音后画（顶层可见）。
    emit_velocity_layers(out, bars, Vec::new(), track_selected);
}

#[derive(Clone, Copy)]
struct LineInterval {
    start: u32,
    end: u32,
    velocity: u8,
    track: u16,
    overlay: u32,
}

/// 遍历可见窗口内选区的原始力度目标（底图选中层与拖动 Ghost 共用同一份查询）。
///
/// 只扫描可见 tick 范围内的选区矩形与原始音符（含区域派生音符）；按真实音符
/// 身份输出，`track_filter = Some(track)` 时提前过滤目标轨道，避免生成随后
/// 被丢弃的其他轨道实例。历史选中层会对完全重合（track/start/key/end/vel
/// 相同、身份不同）的音符只输出一个实例，这里沿用同一去重语义。
pub fn visit_selected_velocity_notes(
    midi: &dyn NoteSource,
    view: &AutomationPanelView,
    w: f32,
    track_visible: &[bool],
    selection: &yinhe_core::Selection,
    track_filter: Option<u16>,
    visit: impl FnMut(u8, &yinhe_types::Note),
) {
    let (tick_start, tick_end) = view.base.visible_tick_range(w);
    visit_selected_velocity_notes_in_range(
        midi,
        track_visible,
        selection,
        track_filter,
        tick_start,
        tick_end,
        visit,
    );
}

/// 与 [`visit_selected_velocity_notes`] 相同，但 tick 窗口由调用方给定
/// （原始力度底图用世界坐标窗口，避免滚动/缩放重建选中层）。
fn visit_selected_velocity_notes_in_range(
    midi: &dyn NoteSource,
    track_visible: &[bool],
    selection: &yinhe_core::Selection,
    track_filter: Option<u16>,
    tick_start: f64,
    tick_end: f64,
    mut visit: impl FnMut(u8, &yinhe_types::Note),
) {
    if tick_end <= tick_start || selection.rects.is_empty() {
        return;
    }
    let vis_start = tick_start.max(0.0).floor().min(f64::from(u32::MAX)) as u32;
    let vis_end = (tick_end.max(0.0).ceil() + 1.0).min(f64::from(u32::MAX)) as u32;
    let max_len = midi.max_note_len();
    let mut seen: std::collections::HashSet<(u16, u32, u8, u32, u8)> =
        std::collections::HashSet::new();
    for key in 0u8..=yinhe_types::MAX_KEY {
        let mut intervals: Vec<(u32, u32)> = Vec::new();
        for (idx, &(ts, te, kl, kh, tl, th)) in selection.rects.iter().enumerate() {
            if let Some(track) = track_filter
                && (track < tl || track > th)
            {
                continue;
            }
            if key < kl || key > kh || !selection.key_allowed(idx, key) {
                continue;
            }
            if te <= vis_start || ts >= vis_end {
                continue;
            }
            let lo = ts.max(vis_start.saturating_sub(max_len));
            let hi = te.min(vis_end);
            if hi > lo {
                intervals.push((lo, hi));
            }
        }
        if intervals.is_empty() {
            continue;
        }
        intervals.sort_unstable();
        let mut merged: Vec<(u32, u32)> = Vec::with_capacity(intervals.len());
        for (lo, hi) in intervals {
            match merged.last_mut() {
                Some(last) if lo <= last.1 => last.1 = last.1.max(hi),
                _ => merged.push((lo, hi)),
            }
        }
        for (lo, hi) in merged {
            for note in midi.key_notes_all_start_range(key, lo, hi) {
                if f64::from(note.end_tick) <= tick_start || f64::from(note.start_tick) >= tick_end
                {
                    continue;
                }
                if let Some(track) = track_filter
                    && note.track != track
                {
                    continue;
                }
                if !track_visible
                    .get(note.track as usize)
                    .copied()
                    .unwrap_or(true)
                {
                    continue;
                }
                if !selection.accepts_note(&note, key) {
                    continue;
                }
                if !seen.insert((
                    note.track,
                    note.start_tick,
                    key,
                    note.end_tick,
                    note.velocity,
                )) {
                    continue;
                }
                visit(key, &note);
            }
        }
    }
}

/// 构建选中音符的力度 marker（LOD 摘要省略的选中音符也不丢失显示）。
///
/// 只在可见 tick 范围内的选区矩形里扫描原始音符，按真实音符身份输出；
/// 输出顺序复用 `sort_velocity_bars`，与未选中层绘制顺序一致。
#[allow(clippy::too_many_arguments)]
pub fn build_selected_velocity_bars(
    out: &mut Vec<VelocityBarInstance>,
    w: f32,
    midi: &dyn NoteSource,
    view: &AutomationPanelView,
    track_visible: &[bool],
    selection: &yinhe_core::Selection,
) {
    let (tick_start, tick_end) = view.base.visible_tick_range(w);
    build_selected_velocity_bars_in_range(
        out,
        midi,
        track_visible,
        selection,
        tick_start,
        tick_end,
    );
}

/// 与 [`build_selected_velocity_bars`] 相同，但扫描窗口由调用方给定
/// （原始力度底图与底图共用世界坐标窗口，滚动/缩放在窗口内只换 uniforms）。
pub fn build_selected_velocity_bars_in_range(
    out: &mut Vec<VelocityBarInstance>,
    midi: &dyn NoteSource,
    track_visible: &[bool],
    selection: &yinhe_core::Selection,
    tick_start: f64,
    tick_end: f64,
) {
    {
        #[cfg(feature = "tracy")]
        let _span = tracy_client::span!("AM::VelSelQuery");
        visit_selected_velocity_notes_in_range(
            midi,
            track_visible,
            selection,
            None,
            tick_start,
            tick_end,
            |key, note| {
                out.push(VelocityBarInstance {
                    tick: note.start_tick,
                    length: note.end_tick.saturating_sub(note.start_tick),
                    packed: VelocityBarInstance::pack(note.track, note.velocity, key),
                    reserved: 1,
                });
            },
        );
    }
    let bars = std::mem::take(out);
    #[cfg(feature = "tracy")]
    let _span = tracy_client::span!("AM::VelSelEmit");
    emit_velocity_layers(out, bars, Vec::new(), &std::collections::HashSet::new());
}

/// 从已合并区间中减去更高优先级轨道已经覆盖的部分（两个区间表均按升序）。
fn subtract_intervals(ranges: &[(u32, u32)], covered: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let mut j = 0usize;
    for &(s, e) in ranges {
        while j < covered.len() && covered[j].1 <= s {
            j += 1;
        }
        let mut cur = s;
        let mut k = j;
        while cur < e && k < covered.len() && covered[k].0 < e {
            let (cs, ce) = covered[k];
            if cs > cur {
                out.push((cur, cs.min(e)));
            }
            if ce > cur {
                cur = ce;
            }
            k += 1;
        }
        if cur < e {
            out.push((cur, e));
        }
    }
    out
}

fn union_sorted(a: &[(u32, u32)], b: &[(u32, u32)]) -> Vec<(u32, u32)> {
    if a.is_empty() {
        return b.to_vec();
    }
    if b.is_empty() {
        return a.to_vec();
    }
    let mut out = Vec::with_capacity(a.len() + b.len());
    let (mut i, mut j) = (0usize, 0usize);
    let mut cur: Option<(u32, u32)> = None;
    while i < a.len() || j < b.len() {
        let next = if j >= b.len() || (i < a.len() && a[i].0 <= b[j].0) {
            let v = a[i];
            i += 1;
            v
        } else {
            let v = b[j];
            j += 1;
            v
        };
        match cur.as_mut() {
            Some(c) if next.0 <= c.1 => c.1 = c.1.max(next.1),
            Some(c) => {
                out.push(*c);
                *c = next;
            }
            None => cur = Some(next),
        }
    }
    if let Some(c) = cur {
        out.push(c);
    }
    out
}

const TRACK_MASK_WORDS: usize = (u16::MAX as usize + 1) / 64;

#[inline]
fn track_is_selected(mask: &[u64; TRACK_MASK_WORDS], track: u16) -> bool {
    let idx = track as usize;
    (mask[idx >> 6] & (1u64 << (idx & 63))) != 0
}

fn selected_track_mask(track_selected: &std::collections::HashSet<u16>) -> [u64; TRACK_MASK_WORDS] {
    let mut mask = [0u64; TRACK_MASK_WORDS];
    for &track in track_selected {
        let idx = track as usize;
        mask[idx >> 6] |= 1u64 << (idx & 63);
    }
    mask
}

/// 输出力度层：圆点独立保留；横线按 (图层位, 力度, 轨道) 先同轨并集，
/// 再按绘制优先级做跨轨遮挡剔除（不同力度永不互相剔除/合并）。
///
/// 原始输出顺序由 `sort_velocity_bars` 定义，与未选中层绘制顺序一致。
/// 横线区间先按 `(overlay, velocity, 选中优先+轨道, start)` 编码排序再线性合并，
/// 避免每个圆点都插入 HashMap<组, Vec> 的逐条分配和再次分组。
fn emit_velocity_layers(
    out: &mut Vec<VelocityBarInstance>,
    mut dots: Vec<VelocityBarInstance>,
    intervals_input: Vec<LineInterval>,
    track_selected: &std::collections::HashSet<u16>,
) {
    let mask = selected_track_mask(track_selected);
    let track_order = |track: u16| -> u32 {
        if track_is_selected(&mask, track) {
            u32::from(track)
        } else {
            65536 + u32::from(track)
        }
    };
    // group = overlay(1) << 25 | velocity(7) << 17 | track_order(17)
    let group_of = |overlay: u32, velocity: u8, track: u16| -> u64 {
        (u64::from(overlay & 1) << 25) | (u64::from(velocity) << 17) | u64::from(track_order(track))
    };
    let mut intervals: Vec<(u64, u32)> = Vec::with_capacity(dots.len() + intervals_input.len());
    for bar in &mut dots {
        let overlay = bar.reserved & 1;
        let start = bar.tick;
        let end = start.saturating_add(bar.length);
        if end > start {
            intervals.push((
                (group_of(overlay, bar.velocity(), bar.track()) << 32) | u64::from(start),
                end,
            ));
        }
        bar.reserved = 4 | overlay;
    }
    for line in intervals_input {
        if line.end > line.start {
            intervals.push((
                (group_of(line.overlay & 1, line.velocity, line.track) << 32)
                    | u64::from(line.start),
                line.end,
            ));
        }
    }
    intervals.par_sort_unstable_by_key(|&(key, _)| key);

    let mut lines: Vec<VelocityBarInstance> = Vec::new();
    let mut covered: Vec<(u32, u32)> = Vec::new();
    let mut merged: Vec<(u32, u32)> = Vec::new();
    let mut cur_group: Option<(u32, u8)> = None;
    let mut cur_track: Option<u16> = None;
    let mut i = 0usize;
    while i < intervals.len() {
        let (key, end) = intervals[i];
        i += 1;
        let group = key >> 32;
        let start = key as u32;
        let overlay = ((group >> 25) & 1) as u32;
        let velocity = ((group >> 17) & 0x7F) as u8;
        let track_ord = (group & 0x1FFFF) as u32;
        let track = if track_ord < 65536 {
            track_ord as u16
        } else {
            (track_ord - 65536) as u16
        };
        if cur_group != Some((overlay, velocity)) {
            cur_group = Some((overlay, velocity));
            covered.clear();
            cur_track = None;
        }
        if cur_track != Some(track) {
            cur_track = Some(track);
            merged.clear();
        }
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
        // 判断下一个区间是否即将切换分组/轨道；循环末尾统一 flush。
        let next_same_group = i < intervals.len() && {
            let ng = intervals[i].0 >> 32;
            let no = ((ng >> 25) & 1) as u32;
            let nv = ((ng >> 17) & 0x7F) as u8;
            no == overlay && nv == velocity
        };
        let next_same_track = next_same_group && {
            let ng = intervals[i].0 >> 32;
            let no = (ng & 0x1FFFF) as u32;
            let nt = if no < 65536 {
                no as u16
            } else {
                (no - 65536) as u16
            };
            nt == track
        };
        if !next_same_track {
            // flush 当前轨道并集到 covered/lines
            let visible = if covered.is_empty() {
                merged.clone()
            } else {
                subtract_intervals(&merged, &covered)
            };
            for (s, e) in visible {
                lines.push(VelocityBarInstance {
                    tick: s,
                    length: e.saturating_sub(s),
                    packed: VelocityBarInstance::pack(track, velocity, 0),
                    reserved: 2 | overlay,
                });
            }
            if covered.is_empty() {
                covered = merged.clone();
            } else {
                covered = union_sorted(&covered, &merged);
            }
        }
    }

    // 按绘制顺序分组输出：未选中横线 → 未选中圆点 → 选中横线 → 选中圆点。
    sort_velocity_bars_masked(&mut lines, &mask);
    sort_velocity_bars_masked(&mut dots, &mask);
    out.clear();
    out.reserve(lines.len() + dots.len());
    let line_split = lines
        .iter()
        .position(|b| track_is_selected(&mask, b.track()))
        .unwrap_or(lines.len());
    let dot_split = dots
        .iter()
        .position(|b| track_is_selected(&mask, b.track()))
        .unwrap_or(dots.len());
    out.extend_from_slice(&lines[..line_split]);
    out.extend_from_slice(&dots[..dot_split]);
    out.extend_from_slice(&lines[line_split..]);
    out.extend_from_slice(&dots[dot_split..]);
}

/// 力度条绘制顺序（从下到上）：
/// 1. 选中轨道在后（置顶）；2. 同组 `tick` 升序；
/// 3. `velocity` 降序（响音先画/在下）；4. `track` 降序（轨道号小的在上）。
#[cfg(test)]
pub(crate) fn sort_velocity_bars(
    bars: &mut [VelocityBarInstance],
    track_selected: &std::collections::HashSet<u16>,
) {
    let mask = selected_track_mask(track_selected);
    sort_velocity_bars_masked(bars, &mask);
}

fn sort_velocity_bars_masked(bars: &mut [VelocityBarInstance], mask: &[u64; TRACK_MASK_WORDS]) {
    bars.par_sort_unstable_by(|a, b| {
        let sa = track_is_selected(mask, a.track());
        let sb = track_is_selected(mask, b.track());
        let la = (a.reserved & 2) != 0;
        let lb = (b.reserved & 2) != 0;
        sa.cmp(&sb)
            // 合并线先画（底层），圆点后画覆盖线端。
            .then(lb.cmp(&la))
            .then(a.tick.cmp(&b.tick))
            .then(b.velocity().cmp(&a.velocity()))
            .then(b.track().cmp(&a.track()))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_types::{Note, NoteBucket, NoteSource};

    /// 测试音符全部放在 key 60（velocity 面板不分 key）。
    struct MockSource {
        notes: NoteBucket, // 按 start_tick 升序
    }

    impl NoteSource for MockSource {
        fn key_notes(&self, key: u8) -> &NoteBucket {
            if key == 60 {
                &self.notes
            } else {
                static EMPTY: std::sync::LazyLock<NoteBucket> =
                    std::sync::LazyLock::new(NoteBucket::default);
                &EMPTY
            }
        }

        fn duration(&self) -> f64 {
            10.0
        }

        fn tick_length(&self) -> Option<u64> {
            Some(10_000)
        }
    }

    fn make_bar(tick: u32, gate: u32, vel: u8, track: u16) -> Note {
        Note {
            id: 0,
            start_tick: tick,
            end_tick: tick + gate,
            velocity: vel,
            track,
        }
    }

    fn build(notes: Vec<Note>) -> Vec<(u32, u32, u8, u16)> {
        let mut notes = notes;
        notes.sort_by_key(|n| n.start_tick);
        let src = MockSource {
            notes: NoteBucket::from_sorted(notes),
        };
        let view = AutomationPanelView::default();
        let tv = vec![true; 4];
        let mut out = Vec::new();
        build_velocity_bars(
            &mut out,
            800.0,
            &src,
            &view,
            &tv,
            &std::collections::HashSet::new(),
            VelocityDrawSource::Raw,
        );
        out.into_iter()
            // 只返回圆点实例供旧断言检查；合并线在专门测试覆盖。
            .filter(|b| b.reserved & 4 != 0)
            .map(|b| (b.tick, b.length, b.velocity(), b.track()))
            .collect()
    }

    #[test]
    fn keep_partially_covered_long_bar() {
        // 同 tick 部分重叠：不做去重，两条都画。
        let out = build(vec![make_bar(100, 50, 80, 0), make_bar(100, 10, 80, 1)]);
        assert_eq!(out.len(), 2, "重叠都要画: {out:?}");
    }

    /// 摘要路径同样保留同时间块的三个力度层（二维覆盖），不因「最长+最响」丢失中间层。
    #[test]
    fn lod_summary_keeps_vertical_velocity_layers() {
        let mut notes = vec![
            make_bar(100, 300, 30, 0),
            make_bar(100, 150, 70, 0),
            make_bar(100, 40, 110, 0),
        ];
        notes.sort_by_key(|n| n.start_tick);
        let src = MockSource {
            notes: NoteBucket::from_sorted(notes),
        };
        let summary = crate::automation::VelocitySummary::build(&src, &[true; 4]);
        let mut view = AutomationPanelView::default();
        view.base.pixels_per_tick = 0.005;
        let mut out = Vec::new();
        let level = summary.level_for_ppu(0.005).expect("摘要档");
        let window =
            crate::automation::VelocitySummary::view_window(0.005, 0, 10_000).expect("窗口");
        let snapshot = crate::automation::VelocitySnapshot::new(0, window, summary);
        build_velocity_bars(
            &mut out,
            400.0,
            &src,
            &view,
            &[true; 4],
            &std::collections::HashSet::new(),
            VelocityDrawSource::Summary {
                snapshot: &snapshot,
                level,
            },
        );
        let mut velocities: Vec<u8> = out
            .iter()
            .filter(|b| b.reserved & 4 != 0)
            .map(|b| b.velocity())
            .collect();
        velocities.sort_unstable();
        assert_eq!(velocities, vec![30, 70, 110], "摘要档也必须保留三个力度层");
    }

    /// 选中层直接从原始音符构建：被摘要区间包含而省略的选中音符仍会出现。
    #[test]
    fn selected_overlay_keeps_lod_omitted_selected_note() {
        let notes = vec![
            make_bar(10, 100, 80, 0),
            make_bar(20, 5, 80, 0), // 区间被上一条完整包含（摘要会省略）
        ];
        let src = MockSource {
            notes: NoteBucket::from_sorted(notes),
        };
        let mut view = AutomationPanelView::default();
        view.base.pixels_per_tick = 0.005;
        let mut sel = yinhe_core::Selection::default();
        sel.add_rect_track(0, 1000, 60, 60, 0, 0);
        let mut out = Vec::new();
        build_selected_velocity_bars(&mut out, 400.0, &src, &view, &[true; 4], &sel);
        let dots: Vec<_> = out.iter().filter(|m| m.reserved & 4 != 0).collect();
        assert_eq!(dots.len(), 2, "两个选中音符都应在置顶层保留圆点");
        assert!(out.iter().all(|m| m.reserved & 1 == 1));
        assert!(dots.iter().any(|m| m.tick == 20 && m.length == 5));
    }

    #[test]
    fn keep_different_velocity_bars() {
        // vel 不同（100 与 50）：两条都保留。
        let out = build(vec![make_bar(100, 10, 100, 0), make_bar(100, 20, 50, 1)]);
        assert_eq!(out.len(), 2, "不同 vel 全画: {out:?}");
    }

    #[test]
    fn keep_non_overlapping_bars() {
        let out = build(vec![make_bar(100, 10, 80, 0), make_bar(200, 10, 80, 1)]);
        assert_eq!(out.len(), 2);
    }

    /// 最普通排列：按 tick 升序；同 tick 响音先画（底层），弱音后画（顶层）。
    #[test]
    fn order_by_tick_then_velocity_desc() {
        let out = build(vec![
            make_bar(150, 10, 100, 1), // tick 靠后
            make_bar(100, 10, 20, 0),  // tick 靠前，弱音
            make_bar(100, 10, 90, 0),  // 同 tick，响音
        ]);
        // 输出顺序 = 绘制顺序：先 tick 靠前，再同 tick 响音→弱音。
        assert_eq!(out[0].0, 100);
        assert_eq!(out[1].0, 100);
        assert_eq!(out[2].0, 150);
        assert_eq!(out[0].2, 90, "同 tick 响音先画: {out:?}");
        assert_eq!(out[1].2, 20, "同 tick 弱音后画: {out:?}");
    }

    /// 进入摘要档但摘要尚未就绪：等待后台构建，不同步扫描原始音符。
    #[test]
    fn lod_missing_summary_waits_instead_of_raw_scan() {
        let notes = vec![make_bar(100, 10, 80, 0)];
        let src = MockSource {
            notes: NoteBucket::from_sorted(notes),
        };
        let mut view = AutomationPanelView::default();
        view.base.pixels_per_tick = 0.005; // 命中摘要档
        let mut out = Vec::new();
        build_velocity_bars(
            &mut out,
            800.0,
            &src,
            &view,
            &[true; 4],
            &std::collections::HashSet::new(),
            VelocityDrawSource::Empty,
        );
        assert!(out.is_empty(), "摘要缺失时应等待后台，不回落原始扫描");
        view.base.pixels_per_tick = 1.0; // 高倍率无摘要档，走原始路径
        build_velocity_bars(
            &mut out,
            800.0,
            &src,
            &view,
            &[true; 4],
            &std::collections::HashSet::new(),
            VelocityDrawSource::Raw,
        );
        let dots = out.iter().filter(|b| b.reserved & 4 != 0).count();
        let lines = out.iter().filter(|b| b.reserved & 2 != 0).count();
        assert_eq!((dots, lines), (1, 1), "高倍率仍应构建圆点与合并线");
    }

    /// 同轨同力度重叠 gate 合并为一条线，圆点全部保留且线在圆点下方。
    #[test]
    fn merged_lines_cover_same_track_velocity_once() {
        let notes = vec![
            make_bar(100, 10, 80, 0),
            make_bar(105, 20, 80, 0),
            make_bar(50, 10, 80, 0),
            make_bar(100, 20, 80, 1), // 不同轨不合并；被轨 0 完全覆盖时剔除
            make_bar(200, 20, 80, 1), // 轨 1 未被覆盖的段仍保留
            make_bar(100, 20, 40, 0), // 不同力度不合并
        ];
        let src = MockSource {
            notes: NoteBucket::from_sorted(notes),
        };
        let view = AutomationPanelView::default();
        let mut out = Vec::new();
        build_velocity_bars(
            &mut out,
            800.0,
            &src,
            &view,
            &[true; 4],
            &std::collections::HashSet::new(),
            VelocityDrawSource::Raw,
        );
        let dots: Vec<_> = out.iter().filter(|b| b.reserved & 4 != 0).collect();
        let lines: Vec<_> = out.iter().filter(|b| b.reserved & 2 != 0).collect();
        assert_eq!(dots.len(), 6, "每个真实音符保留圆点");
        let mut merged: Vec<(u32, u32, u8, u16)> = lines
            .iter()
            .filter(|b| b.track() == 0 && b.velocity() == 80)
            .map(|b| (b.tick, b.tick + b.length, b.velocity(), b.track()))
            .collect();
        merged.sort_unstable();
        assert_eq!(merged, vec![(50, 60, 80, 0), (100, 125, 80, 0)]);
        let track1: Vec<_> = lines
            .iter()
            .filter(|b| b.track() == 1 && b.velocity() == 80)
            .map(|b| (b.tick, b.tick + b.length))
            .collect();
        assert_eq!(
            track1,
            vec![(200, 220)],
            "被上层轨道覆盖的段应剔除，未覆盖段保留"
        );
        assert_eq!(
            lines
                .iter()
                .filter(|b| b.track() == 0 && b.velocity() == 40)
                .count(),
            1,
            "不同力度不合并"
        );
        let first_dot = out.iter().position(|b| b.reserved & 4 != 0).unwrap();
        let last_line = out.iter().rposition(|b| b.reserved & 2 != 0).unwrap();
        assert!(last_line < first_dot, "合并线应在圆点之前绘制");
    }

    /// 跨轨遮挡遵循绘制优先级：选中轨道置顶，其次轨道号小的在上。
    #[test]
    fn line_occlusion_follows_track_draw_priority() {
        let notes = vec![make_bar(100, 100, 80, 0), make_bar(100, 100, 80, 1)];
        let src = MockSource {
            notes: NoteBucket::from_sorted(notes),
        };
        let view = AutomationPanelView::default();
        let mut selected = std::collections::HashSet::new();
        selected.insert(1u16);
        let mut out = Vec::new();
        build_velocity_bars(
            &mut out,
            800.0,
            &src,
            &view,
            &[true; 4],
            &selected,
            VelocityDrawSource::Raw,
        );
        let lines: Vec<_> = out
            .iter()
            .filter(|b| b.reserved & 2 != 0)
            .map(|b| b.track())
            .collect();
        assert_eq!(lines, vec![1], "选中轨 1 在上，完全遮挡下层轨 0 的同力横线");
    }

    /// velocity=1 与其他力度一样显示（完整 1..=127 范围）。
    #[test]
    fn keep_velocity_one_bars() {
        let out = build(vec![make_bar(100, 10, 1, 0), make_bar(100, 10, 100, 1)]);
        assert_eq!(out.len(), 2, "vel=1 应显示: {out:?}");
        assert!(out.iter().any(|b| b.2 == 1));
        assert!(out.iter().any(|b| b.2 == 100));
    }

    /// 真实 MIDI 力度条构建成本：视口内音符数 vs 输出 bar 数。
    /// 运行：cargo test -p yinhe-wgpu --release -- --ignored --nocapture dedup_real_midi
    #[test]
    #[ignore]
    fn velocity_real_midi_stats() {
        let path = std::env::var("YIN_BENCH_MIDI")
            .unwrap_or_else(|_| "/Users/jieneng/Music/MIDIs/start.mid".to_string());
        let model = yinhe_midi::parse_path(&path).expect("parse 失败");
        // 全曲视口：ppu=0.01 → 31000px 覆盖 309 万 tick。
        let (ppu, w) = (0.01f32, 31000.0f32);
        let view = AutomationPanelView {
            base: yinhe_types::TimelineViewBase {
                pixels_per_tick: ppu as f64,
                scroll_x: 0.0,
                scroll_y: 0.0,
                left_panel_width: 0.0,
                dirty: true,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            ..Default::default()
        };
        let tv = vec![true; model.tracks.len()];
        let (ts, te) = view.base.visible_tick_range(w);
        let before: u64 = (0..128u8)
            .map(|k| model.key_notes_in_range(k, ts as u32, te as u32).count() as u64)
            .sum();
        let t0 = std::time::Instant::now();
        let mut out = Vec::new();
        build_velocity_bars(
            &mut out,
            w,
            &model,
            &view,
            &tv,
            &std::collections::HashSet::new(),
            VelocityDrawSource::Raw,
        );
        let ms = t0.elapsed().as_secs_f64() * 1e3;
        println!(
            "{}: 可见 bar={before} 输出={} 保留率={:.1}% 构建+排序耗时={ms:.0}ms",
            path.rsplit('/').next().unwrap_or(path.as_str()),
            out.len(),
            out.len() as f64 * 100.0 / before.max(1) as f64,
        );

        // 真实滚动视口（350 小节附近，ppu=0.026，宽 1376px）：
        // 滚动时 bars_key 失配，每帧重建。测每帧构建+排序成本。
        let (w2, ppu2) = (1376.0f32, 0.026372144f32);
        let kb = 60.0f32;
        let max_end = model.tick_length().unwrap_or(0).max(1) as f32;
        let scroll_x2 = (kb + max_end * ppu2 * 0.87 - w2 / 2.0).max(0.0);
        let view2 = AutomationPanelView {
            base: yinhe_types::TimelineViewBase {
                pixels_per_tick: ppu2 as f64,
                scroll_x: scroll_x2 as f64,
                scroll_y: 0.0,
                left_panel_width: kb,
                dirty: true,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            ..Default::default()
        };
        let mut out2 = Vec::new();
        // 暖机 1 次后取最优（3 次）。
        build_velocity_bars(
            &mut out2,
            w2,
            &model,
            &view2,
            &tv,
            &std::collections::HashSet::new(),
            VelocityDrawSource::Raw,
        );
        let mut frame_ms = f64::MAX;
        for _ in 0..3 {
            out2.clear();
            let t = std::time::Instant::now();
            build_velocity_bars(
                &mut out2,
                w2,
                &model,
                &view2,
                &tv,
                &std::collections::HashSet::new(),
                VelocityDrawSource::Raw,
            );
            frame_ms = frame_ms.min(t.elapsed().as_secs_f64() * 1e3);
        }
        println!(
            "真实视口(87%): 视口内 bar={} 输出={} 每帧构建+排序={frame_ms:.1}ms ≈ {:.0} FPS",
            before as f64 * (w2 / ppu2 / 3_092_040.0f32) as f64,
            out2.len(),
            1000.0 / frame_ms,
        );
    }

    /// 选中轨道置顶；选中组内轨道号小的在上。
    #[test]
    fn velocity_selected_tracks_on_top() {
        let bar = |track: u16| VelocityBarInstance {
            tick: 0,
            length: 10,
            packed: VelocityBarInstance::pack(track, 100, 60),
            reserved: 0,
        };
        let mut v = vec![bar(0), bar(1), bar(2)];
        let sel: std::collections::HashSet<u16> = [0u16, 2].into_iter().collect();
        sort_velocity_bars(&mut v, &sel);
        let tracks: Vec<u16> = v.iter().map(|b| b.track()).collect();
        assert_eq!(tracks, vec![1, 2, 0], "未选中在下；选中组轨道号小的在最上");
    }

    /// 共用选区查询：按目标轨道提前过滤、完全重合的同属性音符沿用单实例去重，
    /// 且与 build_selected_velocity_bars 的圆点集合一致。
    #[test]
    fn visit_selected_velocity_notes_filters_track_and_matches_selected_dots() {
        let mut notes = vec![
            make_bar(100, 10, 80, 0),
            Note {
                id: 99,
                ..make_bar(100, 10, 80, 0)
            },
            make_bar(100, 10, 80, 1),
        ];
        notes.sort_by_key(|n| n.start_tick);
        let src = MockSource {
            notes: NoteBucket::from_sorted(notes),
        };
        let view = AutomationPanelView::default();
        let mut sel = yinhe_core::Selection::default();
        sel.add_rect_track(0, 1000, 60, 60, 0, 1);

        let mut all: Vec<(u16, u32, u32, u8)> = Vec::new();
        visit_selected_velocity_notes(&src, &view, 400.0, &[true; 4], &sel, None, |_, n| {
            all.push((n.track, n.start_tick, n.end_tick - n.start_tick, n.velocity));
        });
        assert_eq!(
            all,
            vec![(0, 100, 10, 80), (1, 100, 10, 80)],
            "同属性重复音符只输出一个实例，不同轨道全部保留"
        );

        let mut bars = Vec::new();
        build_selected_velocity_bars(&mut bars, 400.0, &src, &view, &[true; 4], &sel);
        let mut dots: Vec<(u16, u32, u32, u8)> = bars
            .iter()
            .filter(|b| b.reserved & 4 != 0)
            .map(|b| (b.track(), b.tick, b.length, b.velocity()))
            .collect();
        dots.sort_unstable();
        let mut expected = all.clone();
        expected.sort_unstable();
        assert_eq!(dots, expected, "共用查询与选中层圆点集合一致");

        let mut track1: Vec<(u16, u32, u32, u8)> = Vec::new();
        visit_selected_velocity_notes(&src, &view, 400.0, &[true; 4], &sel, Some(1), |_, n| {
            track1.push((n.track, n.start_tick, n.end_tick - n.start_tick, n.velocity));
        });
        assert_eq!(track1, vec![(1, 100, 10, 80)], "Ghost 提前过滤其他轨道");
    }
}
