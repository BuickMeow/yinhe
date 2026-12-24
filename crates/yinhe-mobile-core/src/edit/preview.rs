use super::*;

/// 遍历 `[tick_lo, tick_hi]` 源范围内被选区选中的音符。
///
/// 只扫与范围相交的 `NoteBucket` 块；选区判定走 `Selection::accepts_note`
/// （矩形态 O(rects)，成员态 O(log pages)）。拖动预览不再预先物化 by_key。
pub(super) fn for_each_selected_in_range(
    s: &RenderScene,
    selection: &Selection,
    tick_lo: f64,
    tick_hi: f64,
    key_lo: u8,
    key_hi: u8,
    mut f: impl FnMut(&yinhe_types::Note, u8),
) {
    let Some(doc) = s.document.as_ref() else {
        return;
    };
    if key_lo > key_hi || !tick_hi.is_finite() || !tick_lo.is_finite() {
        return;
    }
    let lo = tick_lo.max(0.0).floor().min(f64::from(u32::MAX)) as u32;
    let hi = tick_hi.max(0.0).ceil().min(f64::from(u32::MAX)) as u32;
    if hi <= lo {
        return;
    }
    for key in key_lo..=key_hi {
        for note in doc.data.model.key_notes_in_range(key, lo, hi) {
            if selection.accepts_note(note, key) {
                f(note, key);
            }
        }
    }
}

/// 选区整体移动的当前增量：PR 返回 `(tick 差, dk, 0)`，AR 返回 `(tick 差, 0, dtr)`。
///
/// tick 差保留未取整值（选框矩形预览用），ghost/提交再 round；已按选框
/// 左边界 clamp 到 >= 0。预览、提交、顶部栏读数共用这一份换算，避免漂移。
/// 拖动位移按整格量化：指针越过一条网格线才走一格。
///
/// 不能用 round：按在半格附近时，指针只动一点就会因为四舍五入跨到下一格，
/// 在 DAW 里会表现为“刚拖就跳一格”。向右取 floor、向左取 ceil，保持迟滞。
pub fn drag_delta_ticks(
    s: &RenderScene,
    q: QuantizePreset,
    anchor_raw: f64,
    current_raw: f64,
) -> f64 {
    let interval = f64::from(q.tick_interval(s.ppq).max(1));
    let delta = current_raw - anchor_raw;
    if delta >= 0.0 {
        (delta / interval).floor() * interval
    } else {
        (delta / interval).ceil() * interval
    }
}

/// 选区整体移动的 delta：锚定选区起点，而不是手指按下点。
///
/// 起点不在量化格上时（例如导入 MIDI 落在工程末尾的非整格处），第一次
/// 拖动把起点吸到拖动方向的下一条量化线；起点已在格上时保持旧的整格移动。
pub fn selection_move_delta(
    s: &RenderScene,
    q: QuantizePreset,
    sel_start: f64,
    anchor_raw: f64,
    current_raw: f64,
) -> f64 {
    let interval = f64::from(q.tick_interval(s.ppq).max(1));
    let ratio = sel_start / interval;
    if (ratio - ratio.round()).abs() < 1e-6 {
        return drag_delta_ticks(s, q, anchor_raw, current_raw);
    }
    let raw = current_raw - anchor_raw;
    if raw.abs() < 1e-9 {
        return 0.0;
    }
    let target = sel_start + raw;
    let snap = scene::SnapCtx::new(s);
    let snapped = if raw > 0.0 {
        snap.ceil(q, target)
    } else {
        snap.floor(q, target)
    };
    snapped - sel_start
}

/// 单音符拖动的绝对坐标吸附：按“手指 - 抓取偏移”算出音符新起点，再吸附到
/// 绝对网格，而不是用相对位移累加。这样重拍/切分音等非整格起点也能跟随
/// 指针落到它所在的绝对格位。
pub fn note_move_start_abs(s: &RenderScene, q: QuantizePreset, d: &DragState, x: f32) -> u32 {
    let geom = PrGeom::new(&s.pr_view);
    let grab_offset = d.anchor_tick_raw - f64::from(d.start_tick);
    let target = geom.x_to_tick(x) - grab_offset;
    scene::SnapCtx::new(s)
        .round(q, target)
        .max(0.0)
        .min(f64::from(u32::MAX))
        .round() as u32
}

/// AR 选区整体移动时允许的轨道增量闭区间。
///
/// 选框本身就是“可移动范围”的来源：
/// - 没框住 Conductor（r0 > 0）时，上缘最多贴到第 1 轨，手指继续上移也不会
///   把 ghost/选框挪到 Conductor 上；视觉上等于拉到头。
/// - 已框住 Conductor（r0 == 0）的选框不能再向上（Conductor 不承载音符）。
/// - 下缘按轨道总数夹住。
///
/// ghost、提交、顶部栏读数都走 `move_box_delta`，因此三者使用同一份夹取结果。
pub(super) fn ar_track_delta_bounds(s: &RenderScene, d: &DragState) -> (i32, i32) {
    let Some((_, _, r0, r1)) = d.box_rows else {
        return (0, 0);
    };
    let last = s.num_tracks.saturating_sub(1) as i32;
    let conductor_at_top = s
        .document
        .as_ref()
        .and_then(|doc| doc.data.model.tracks.first())
        .is_some_and(|t| t.kind == TrackKind::Master);
    let min = if conductor_at_top && r0 > 0 {
        1 - r0 as i32
    } else {
        -(r0 as i32)
    };
    let max = (last - r1 as i32).max(min);
    (min, max)
}

pub fn move_box_delta(s: &RenderScene, d: &DragState, x: f32, y: f32) -> Option<(f64, i32, i32)> {
    let q = quantize_of(s);
    match s.view_mode {
        ViewMode::Pianoroll => {
            let (t0, _, _, _) = d.box_ticks?;
            let geom = PrGeom::new(&s.pr_view);
            let mut dt = selection_move_delta(s, q, t0, d.anchor_tick_raw, geom.x_to_tick(x));
            if t0 + dt < 0.0 {
                dt = -t0;
            }
            let dk = i32::from(geom.y_to_key(y)) - i32::from(d.anchor_key);
            Some((dt, dk, 0))
        }
        ViewMode::Arrangement => {
            let (t0, _, _, _) = d.box_rows?;
            let geom = ArGeom::new(&s.arr_view);
            let mut dt = selection_move_delta(s, q, t0, d.anchor_tick_raw, geom.x_to_tick(x));
            if t0 + dt < 0.0 {
                dt = -t0;
            }
            let (min_dtr, max_dtr) = ar_track_delta_bounds(s, d);
            let dtr = (geom.y_to_row(y) as i32 - d.anchor_row as i32).clamp(min_dtr, max_dtr);
            Some((dt, 0, dtr))
        }
    }
}

/// 橡皮框命中预览：不隐藏原音符，只把将被删除的音符用选中态叠加。
pub fn build_erase_preview(s: &mut RenderScene, d: &DragState, x: f32, y: f32) {
    let Some(doc) = s.document.as_ref() else {
        s.preview.clear();
        return;
    };
    // PR 橡皮只允许擦当前写入轨；Conductor/无写入目标时不能退化为全轨。
    let write = write_track(s);
    if s.view_mode == ViewMode::Pianoroll && write.is_none() {
        s.preview.clear();
        return;
    }
    let mut ghost: Vec<(u32, u32, u8, u16)> = Vec::new();
    match s.view_mode {
        ViewMode::Pianoroll => {
            let (ta, tb, klo, khi) = erase_bounds_pr(s, d, x, y);
            for key in klo..=khi {
                for n in doc.data.model.key_notes_in_range(key, ta, tb) {
                    if n.start_tick < ta || n.start_tick >= tb {
                        continue;
                    }
                    if let Some(w) = write
                        && n.track as usize != w
                    {
                        continue;
                    }
                    ghost.push((n.start_tick, n.end_tick, key, n.track));
                }
            }
        }
        ViewMode::Arrangement => {
            let (ta, tb, rlo, rhi) = erase_bounds_ar(s, d, x, y);
            let max_row = s.num_tracks.saturating_sub(1);
            let (rlo, rhi) = (rlo.min(rhi).min(max_row), rlo.max(rhi).min(max_row));
            for key in 0..=yinhe_types::MAX_KEY {
                for n in doc.data.model.key_notes_in_range(key, ta, tb) {
                    if n.start_tick < ta || n.start_tick >= tb {
                        continue;
                    }
                    let row = n.track as usize;
                    if row < rlo || row > rhi {
                        continue;
                    }
                    ghost.push((n.start_tick, n.end_tick, key, n.track));
                }
            }
        }
    }
    apply_preview(s, d, ghost, true);
}

/// 播放单个音符预览（`duration=0` = 持续到 stop）。
pub fn preview_note(
    s: &RenderScene,
    track: u16,
    key: u8,
    velocity: u8,
    target_tick: u32,
    duration_ticks: u32,
) {
    let Some(doc) = s.document.as_ref() else {
        return;
    };
    let Some(t) = doc.data.model.tracks.get(track as usize) else {
        return;
    };
    crate::audio::preview_notes(
        vec![yinhe_audio::PreviewNoteParams {
            track,
            channel: t.global_channel(),
            key,
            velocity,
            target_tick,
            duration_ticks,
        }],
        true,
    );
}

/// 按 id 读取音符力度；同轨同起点同音高的重叠音不能按三元组取首条。
pub fn note_velocity_by_id(
    s: &RenderScene,
    track: u16,
    start_tick: u32,
    key: u8,
    id: u32,
) -> Option<u8> {
    let doc = s.document.as_ref()?;
    doc.data
        .model
        .key_notes_in_range(key, start_tick, start_tick.saturating_add(1))
        .find(|n| n.track == track && n.start_tick == start_tick && n.id == id)
        .map(|n| n.velocity)
}

/// 按稳定 id 把单个音符设为唯一选中：选区矩形覆盖该音符，成员位图只含它。
///
/// 成员位图保证同起点重叠音符不会被一起带走；按 id 定位也避免同边界双音选错。
pub fn select_note_by_id(
    s: &mut RenderScene,
    track: u16,
    start_tick: u32,
    end_tick: u32,
    key: u8,
    id: u32,
) {
    let Some(doc) = s.document.as_mut() else {
        return;
    };
    let exists = doc.data.model.notes[key as usize]
        .range(start_tick, start_tick.saturating_add(1))
        .any(|n| n.track == track && n.start_tick == start_tick && n.id == id);
    if !exists {
        return;
    }
    let end = end_tick.max(start_tick.saturating_add(1));
    doc.edit.selected.clear();
    doc.edit.sel_rect.clear();
    doc.edit
        .sel_rect
        .push_rect((f64::from(start_tick), f64::from(end), key, key), false);
    doc.edit
        .selected
        .add_rect_track(start_tick, end, key, key, track, track);
    doc.edit.selected.set_members([id]);
}

/// 把移动后的音符转成试听参数（预览与拖动扫描共用同一规则）。
fn preview_param_for_moved(
    model: &yinhe_core::YinModel,
    note: &yinhe_types::Note,
    new_key: u8,
    new_start: u32,
    len: u32,
) -> Option<yinhe_audio::PreviewNoteParams> {
    let track = model.tracks.get(note.track as usize)?;
    Some(yinhe_audio::PreviewNoteParams {
        track: note.track,
        channel: track.global_channel(),
        key: new_key,
        velocity: note.velocity,
        target_tick: new_start,
        duration_ticks: len,
    })
}

/// 选区整体移动的听觉预览：只取当前视口内目标音符，避免超大选区全量送进音频线程。
pub fn preview_group(s: &RenderScene, d: &DragState, dt: i64, dk: i32) {
    if s.view_mode != ViewMode::Pianoroll {
        return;
    }
    let (lw, lh) = crate::logical_size();
    let (tick_lo, tick_hi) = s
        .pr_view
        .visible_main_range(s.pr_view.main_axis_len(lw, lh));
    let (key_lo, key_hi) = s
        .pr_view
        .visible_cross_range(s.pr_view.cross_axis_len(lw, lh));
    let Some(doc) = s.document.as_ref() else {
        return;
    };
    let Some(selection) = d.drag.as_ref() else {
        return;
    };
    let src_lo = (i32::from(key_lo) - dk).clamp(0, 255) as u8;
    let src_hi = (i32::from(key_hi) - dk).clamp(0, 255) as u8;
    let mut notes = Vec::new();
    for_each_selected_in_range(
        s,
        selection,
        tick_lo - dt as f64,
        tick_hi - dt as f64,
        src_lo,
        src_hi,
        |note, src_key| {
            let new_key = (i32::from(src_key) + dk).clamp(0, 255) as u8;
            if new_key < key_lo || new_key > key_hi {
                return;
            }
            let len = note.end_tick.saturating_sub(note.start_tick);
            let new_start = (i64::from(note.start_tick) + dt).max(0) as u32;
            let new_end = new_start.saturating_add(len);
            if f64::from(new_start) >= tick_hi || f64::from(new_end) <= tick_lo {
                return;
            }
            let Some(param) =
                preview_param_for_moved(&doc.data.model, note, new_key, new_start, len)
            else {
                return;
            };
            notes.push(param);
        },
    );
    crate::audio::preview_notes(notes, true);
}

pub fn apply_preview(
    s: &mut RenderScene,
    d: &DragState,
    ghost: Vec<(u32, u32, u8, u16)>,
    selected: bool,
) {
    if let Some(selection) = &d.drag {
        s.preview
            .set_hidden_selection(std::sync::Arc::clone(selection));
    } else if let Some(hidden) = &d.drag_hidden {
        s.preview.set_hidden_arc(std::sync::Arc::clone(hidden));
    } else {
        s.preview.clear_hidden();
    }
    s.preview.set_ghost(ghost, selected);
}

pub fn view_tick_at(s: &RenderScene, x: f32) -> f64 {
    let q = quantize_of(s);
    let snap = scene::SnapCtx::new(s);
    match s.view_mode {
        ViewMode::Pianoroll => {
            let geom = PrGeom::new(&s.pr_view);
            snap.round(q, geom.x_to_tick(x)).max(0.0)
        }
        ViewMode::Arrangement => {
            let geom = ArGeom::new(&s.arr_view);
            snap.round(q, geom.x_to_tick(x)).max(0.0)
        }
    }
}

pub fn riff_extent_x(d: &DragState, s: &RenderScene, x: f32) -> i64 {
    let Some((t0, t1, _, _)) = d.box_ticks else {
        return 0;
    };
    let cur = view_tick_at(s, x);
    if cur > t1 {
        (cur - t1).round() as i64
    } else if cur < t0 {
        // 左侧不能越过 tick 0；裁到选区起点即可。
        (-((t0 - cur).round() as i64)).max(-(t0.round() as i64))
    } else {
        0
    }
}

/// 纵向步数（轴坐标）：PR 正 = key 增大（屏幕向上），AR 正 = track 增大（屏幕向下）。
///
/// 按 key/轨道边界夹住，避免在完全越界的方向上生成预览/复制步。
pub fn riff_extent_y(d: &DragState, s: &RenderScene, y: f32) -> i64 {
    match s.view_mode {
        ViewMode::Pianoroll => {
            let Some((_, _, k0, k1)) = d.box_ticks else {
                return 0;
            };
            let cur = i64::from(PrGeom::new(&s.pr_view).y_to_key(y));
            if cur < i64::from(k0) {
                cur - i64::from(k0)
            } else if cur > i64::from(k1) {
                cur - i64::from(k1)
            } else {
                0
            }
        }
        ViewMode::Arrangement => {
            let Some((t0, t1, _, _)) = d.box_ticks else {
                return 0;
            };
            let (_, _, r0, r1) = d.box_rows.unwrap_or((t0, t1, 0, 0));
            let cur = ArGeom::new(&s.arr_view).y_to_row(y) as i64;
            if cur > r1 as i64 {
                cur - r1 as i64
            } else if cur < r0 as i64 {
                cur - r0 as i64
            } else {
                0
            }
        }
    }
}

pub fn riff_steps(d: &DragState, s: &RenderScene, x: f32, y: f32) -> RiffSteps {
    RiffSteps {
        extent_x: riff_extent_x(d, s, x),
        extent_y: riff_extent_y(d, s, y),
    }
}

pub fn update_riff_fill(d: &mut DragState, s: &mut RenderScene, x: f32, y: f32) {
    let steps = riff_steps(d, s, x, y);
    if steps.is_zero() {
        d.drag_hidden = Some(std::sync::Arc::new(yinhe_types::HiddenNotes::default()));
        s.riff_preview = false;
        s.overlay_cells.clear();
        s.preview.clear();
        s.clear_box_preview();
        bump(s);
        return;
    }
    let Some((t0, t1, k0, k1)) = d.box_ticks else {
        return;
    };
    let rect = match s.view_mode {
        ViewMode::Pianoroll => {
            let geom = PrGeom::new(&s.pr_view);
            let (new_t0, new_t1, new_k0, new_k1) =
                yinhe_editor_core::selection_handle::riff_expanded_rect(
                    t0,
                    t1,
                    k0,
                    k1,
                    steps.extent_x,
                    steps.extent_y,
                );
            [
                geom.tick_to_x(new_t0),
                geom.key_to_y(new_k1),
                geom.tick_to_x(new_t1),
                geom.key_to_y(new_k0) + geom.kh,
            ]
        }
        ViewMode::Arrangement => {
            let geom = ArGeom::new(&s.arr_view);
            let (_, _, r0, r1) = d.box_rows.unwrap_or((t0, t1, 0, 0));
            let last = s.num_tracks.saturating_sub(1) as i64;
            let new_t0 = (t0 + steps.extent_x.min(0) as f64).max(0.0);
            let new_t1 = t1 + steps.extent_x.max(0) as f64;
            let mut new_r0 = (r0 as i64 + steps.extent_y.min(0)).clamp(0, last) as usize;
            let new_r1 = (r1 as i64 + steps.extent_y.max(0)).clamp(0, last) as usize;
            let conductor = s.document.as_ref().is_some_and(|d| {
                d.data
                    .model
                    .tracks
                    .first()
                    .is_some_and(|t| t.kind == yinhe_core::TrackKind::Master)
            });
            if conductor && new_r1 > 0 {
                new_r0 = new_r0.max(1);
            }
            [
                geom.tick_to_x(new_t0),
                geom.row_to_y(new_r0),
                geom.tick_to_x(new_t1),
                geom.row_to_y(new_r1 + 1),
            ]
        }
    };
    // 重复段不再逐段画框：整个“原选区 + 重复范围”只保留一个选框。
    s.overlay_cells.clear();
    s.riff_preview = true;
    s.set_box_target(rect);
    s.preview.clear();
    bump(s);
}

/// AR ghost 目标轨道：`dtr` 已在 [`move_box_delta`] 按选框范围夹住，
/// 这里只做最终边界保护，不再向反方向弹跳。
fn ghost_track(src: u16, delta: i32, num_tracks: i32) -> u16 {
    (i32::from(src) + delta).clamp(0, num_tracks.max(1) - 1) as u16
}

/// 构建 AR 自动化竖线 ghost：选中锚点按 `(dt, dtr)` 移动后的副本。
pub fn build_ar_auto_ghost(s: &RenderScene, dt: i64, dtr: i32) -> Vec<scene::AutoGhostLane> {
    let Some(doc) = s.document.as_ref() else {
        return Vec::new();
    };
    let num_tracks = s.num_tracks as i32;
    if num_tracks <= 0 {
        return Vec::new();
    }

    let tracks = &doc.data.model.tracks;
    if tracks.is_empty() {
        return Vec::new();
    }

    // 先按选区矩形收集每轨的 tick 区间（裁剪到实际轨道数）：扫描只访问
    // 与区间相交的事件，不再遍历 lane 内全部屏外事件。
    let last_track = tracks.len() - 1;
    let mut track_ranges: HashMap<usize, Vec<(u32, u32)>> = HashMap::new();
    for &(t0, t1, _k0, _k1, tl, th) in &doc.edit.selected.rects {
        if t1 <= t0 {
            continue;
        }
        let lo = tl as usize;
        if lo > last_track {
            continue;
        }
        let hi = (th as usize).min(last_track);
        for ti in lo..=hi {
            track_ranges.entry(ti).or_default().push((t0, t1));
        }
    }

    // key 含源轨：跨轨移动被夹到同一目标轨时仍能分别隐藏各自的原竖线。
    let mut by_lane: HashMap<(u16, AutomationTarget, u16), AutoGhostBucket> = HashMap::new();
    for (ti, mut ranges) in track_ranges {
        let Some(track) = tracks.get(ti) else {
            continue;
        };
        if track.kind == TrackKind::Master {
            continue;
        }
        if !doc.edit.track_visible.get(ti).copied().unwrap_or(true) {
            continue;
        }
        // 合并重叠区间：同一事件不能因为选框重叠被收集两次。
        ranges.sort_unstable();
        let mut merged: Vec<(u32, u32)> = Vec::with_capacity(ranges.len());
        for (t0, t1) in ranges {
            match merged.last_mut() {
                Some(last) if t0 <= last.1 => last.1 = last.1.max(t1),
                _ => merged.push((t0, t1)),
            }
        }
        for lane in &track.automation_lanes {
            let mut events = Vec::new();
            let mut src_ticks = Vec::new();
            for &(t0, t1) in &merged {
                for ev in lane.events_in_range(t0, t1) {
                    if !doc
                        .edit
                        .selected
                        .accepts_automation_event(ti as u16, &lane.target, ev)
                    {
                        continue;
                    }
                    let tick = (i64::from(ev.tick) + dt).max(0) as u32;
                    events.push(AutomationEvent { tick, ..*ev });
                    src_ticks.push(ev.tick);
                }
            }
            if events.is_empty() {
                continue;
            }
            let new_track = ghost_track(ti as u16, dtr, num_tracks);
            let max_val = if lane.target == AutomationTarget::Tempo {
                lane.events
                    .iter()
                    .map(|e| e.value)
                    .fold(0.0_f32, f32::max)
                    .max(1.0)
            } else {
                1.0
            };
            by_lane
                .entry((new_track, lane.target.clone(), ti as u16))
                .or_insert((max_val, Vec::new(), Vec::new()))
                .1
                .extend(events);
            by_lane
                .get_mut(&(new_track, lane.target.clone(), ti as u16))
                .expect("entry inserted above")
                .2
                .extend(src_ticks);
        }
    }

    by_lane
        .into_iter()
        .map(
            |((track, target, src_track), (max_val, events, mut src_ticks))| {
                src_ticks.sort_unstable();
                scene::AutoGhostLane {
                    track,
                    target,
                    max_val,
                    events,
                    src_track,
                    src_ticks,
                }
            },
        )
        .collect()
}

/// 直线工具：起点 → 当前点。
///
/// 起点/终点 tick 已按当前量化吸附；中间按 **key 逐行** 线性插值，
/// 每个 key 都生成一个音符，中间 tick 只取整到 tick，不再吸附量化。
/// 同一 key 的水平线只生成一个普通音符；同一 tick 的垂直线为每个 key
/// 生成一个音符。gate 由调用方按当前量化间隔统一设置。
pub fn line_cells(d: &DragState, s: &RenderScene, x: f32, y: f32) -> Vec<(u32, u8)> {
    let geom = PrGeom::new(&s.pr_view);
    let q = quantize_of(s);
    let snap = scene::SnapCtx::new(s);
    let start_tick = d.anchor_tick.max(0.0).round() as u32;
    let end_tick = snap.round(q, geom.x_to_tick(x).max(0.0)).max(0.0).round() as u32;
    let end_key = geom.y_to_key(y);
    line_cells_between(start_tick, end_tick, d.anchor_key, end_key)
}

/// 纯函数版本，便于单测：按键逐行插值，端点 tick 由调用方先量化。
pub(super) fn line_cells_between(
    start_tick: u32,
    end_tick: u32,
    start_key: u8,
    end_key: u8,
) -> Vec<(u32, u8)> {
    // 同一 key：水平拖动只落一个普通音符。
    if start_key == end_key {
        return vec![(start_tick, start_key)];
    }
    let k0 = i32::from(start_key);
    let k1 = i32::from(end_key);
    let (lo, hi) = if k0 <= k1 { (k0, k1) } else { (k1, k0) };
    let span = f64::from(k1 - k0);
    let t0 = f64::from(start_tick);
    let t1 = f64::from(end_tick);
    let mut cells = Vec::with_capacity((hi - lo + 1) as usize);
    for key in lo..=hi {
        let tick = if key == k0 {
            start_tick
        } else if key == k1 {
            end_tick
        } else {
            let f = (f64::from(key) - f64::from(k0)) / span;
            (t0 + (t1 - t0) * f).round().max(0.0) as u32
        };
        cells.push((tick, key as u8));
    }
    cells
}

/// 把直线格子推给 ghost 层（gate = 一个量化间隔）。
pub fn preview_line(s: &mut RenderScene, d: &mut DragState) {
    let interval = quantize_of(s).tick_interval(s.ppq).max(1);
    if let Some(track) = write_track(s) {
        let ghost: Vec<(u32, u32, u8, u16)> = d
            .cells
            .iter()
            .map(|&(start, key)| (start, start.saturating_add(interval), key, track as u16))
            .collect();
        apply_preview(s, d, ghost, false);
    } else {
        s.preview.clear();
    }
}

pub fn refresh_preview(d: &mut DragState, s: &mut RenderScene) {
    let (x, y) = (d.px, d.py);
    let (lw, lh) = crate::logical_size();
    let snap = scene::SnapCtx::new(s);
    match d.kind {
        kind::MARQUEE | kind::ERASE => {
            let b = match s.view_mode {
                ViewMode::Pianoroll => {
                    let geom = PrGeom::new(&s.pr_view);
                    let q = quantize_of(s);
                    let interval = f64::from(q.tick_interval(s.ppq).max(1));
                    let cur = snap.round(q, geom.x_to_tick(x));
                    let ta = d.anchor_tick.min(cur).max(0.0);
                    let mut tb = d.anchor_tick.max(cur).max(0.0);
                    if tb <= ta {
                        tb = snap.min_selection_end(ta, interval);
                    }
                    let k_cur = geom.y_to_key(y);
                    let (klo, khi) = (d.anchor_key.min(k_cur), d.anchor_key.max(k_cur));
                    [
                        geom.tick_to_x(ta).max(geom.kbw),
                        geom.key_to_y(khi),
                        geom.tick_to_x(tb),
                        geom.key_to_y(klo) + geom.kh,
                    ]
                }
                ViewMode::Arrangement => {
                    let geom = ArGeom::new(&s.arr_view);
                    let q = quantize_of(s);
                    let interval = f64::from(q.tick_interval(s.ppq).max(1));
                    let cur = snap.round(q, geom.x_to_tick(x));
                    let ta = d.anchor_tick.min(cur).max(0.0);
                    let mut tb = d.anchor_tick.max(cur).max(0.0);
                    if tb <= ta {
                        tb = snap.min_selection_end(ta, interval);
                    }
                    let r_cur = geom.y_to_row(y);
                    let (rlo, rhi) = (d.anchor_row.min(r_cur), d.anchor_row.max(r_cur));
                    [
                        geom.tick_to_x(ta).max(geom.panel_w),
                        geom.row_to_y(rlo),
                        geom.tick_to_x(tb),
                        geom.row_to_y(rhi + 1),
                    ]
                }
            };
            s.set_box_target(b);
            // 新建选框：起手那条边固定，只让另一端跟随手指（可越过起点翻转）。
            if d.kind == kind::MARQUEE {
                let (cur_tick, y_edge) = match s.view_mode {
                    ViewMode::Pianoroll => {
                        let geom = PrGeom::new(&s.pr_view);
                        let q = quantize_of(s);
                        let snap = scene::SnapCtx::new(s);
                        let k_cur = geom.y_to_key(y);
                        (
                            snap.round(q, geom.x_to_tick(x)),
                            if d.anchor_key >= k_cur { 1 } else { 3 },
                        )
                    }
                    ViewMode::Arrangement => {
                        let geom = ArGeom::new(&s.arr_view);
                        let q = quantize_of(s);
                        let snap = scene::SnapCtx::new(s);
                        let r_cur = geom.y_to_row(y);
                        (
                            snap.round(q, geom.x_to_tick(x)),
                            if r_cur >= d.anchor_row { 1 } else { 3 },
                        )
                    }
                };
                let x_edge = if cur_tick >= d.anchor_tick { 0 } else { 2 };
                s.hold_box_edge(x_edge);
                s.hold_box_edge(y_edge);
            }
            if d.kind == kind::ERASE {
                build_erase_preview(s, d, x, y);
            } else {
                s.preview.clear();
            }
            bump(s);
        }
        kind::MOVE_BOX => {
            let Some((dt_f, dk, dtr)) = move_box_delta(s, d, x, y) else {
                return;
            };
            let dt = dt_f.round() as i64;
            match s.view_mode {
                ViewMode::Pianoroll => {
                    let Some((t0, t1, klo, khi)) = d.box_ticks else {
                        return;
                    };
                    let geom = PrGeom::new(&s.pr_view);
                    let klo2 = (i32::from(klo) + dk).clamp(0, 255) as u8;
                    let khi2 = (i32::from(khi) + dk).clamp(0, 255) as u8;
                    s.set_box_target([
                        geom.tick_to_x(t0 + dt_f).max(geom.kbw),
                        geom.key_to_y(khi2),
                        geom.tick_to_x(t1 + dt_f),
                        geom.key_to_y(klo2) + geom.kh,
                    ]);
                    let stamp = (dt, dk, s.pr_view.render_hash());
                    if d.last_ghost != Some(stamp) {
                        if let Some((old_dt, old_dk, old_hash)) = d.last_ghost
                            && old_hash == stamp.2
                        {
                            s.nudge_ghost(
                                ((old_dt - dt) as f64 * geom.ppu) as f32,
                                // PR 的 key 越大 y 越小，这里要取反，否则动画会从下一格倒着回来。
                                (dk - old_dk) as f32 * geom.kh,
                            );
                        }
                        d.last_ghost = Some(stamp);
                        let (tick_lo, tick_hi) = s
                            .pr_view
                            .visible_main_range(s.pr_view.main_axis_len(lw, lh));
                        let (key_lo, key_hi) = s
                            .pr_view
                            .visible_cross_range(s.pr_view.cross_axis_len(lw, lh));
                        let mut ghost = Vec::new();
                        let src_lo = (i32::from(key_lo) - dk).clamp(0, 255) as u8;
                        let src_hi = (i32::from(key_hi) - dk).clamp(0, 255) as u8;
                        // 跨键变化才需要重发试听；与 ghost 共享同一遍视口候选扫描。
                        let audio_due = dk != d.preview_last_dk;
                        let mut audio_notes = Vec::new();
                        if let Some(selection) = d.drag.as_ref() {
                            for_each_selected_in_range(
                                s,
                                selection,
                                tick_lo - dt as f64,
                                tick_hi - dt as f64,
                                src_lo,
                                src_hi,
                                |note, src_key| {
                                    let new_key = (i32::from(src_key) + dk).clamp(0, 255) as u8;
                                    let len = note.end_tick.saturating_sub(note.start_tick);
                                    let new_start = (i64::from(note.start_tick) + dt).max(0) as u32;
                                    let new_end = new_start.saturating_add(len);
                                    if f64::from(new_start) < tick_hi
                                        && f64::from(new_end) > tick_lo
                                    {
                                        ghost.push((new_start, new_end, new_key, note.track));
                                        if audio_due
                                            && new_key >= key_lo
                                            && new_key <= key_hi
                                            && let Some(doc) = s.document.as_ref()
                                            && let Some(param) = preview_param_for_moved(
                                                &doc.data.model,
                                                note,
                                                new_key,
                                                new_start,
                                                len,
                                            )
                                        {
                                            audio_notes.push(param);
                                        }
                                    }
                                },
                            );
                        }
                        apply_preview(s, d, std::mem::take(&mut ghost), true);
                        if audio_due {
                            d.preview_last_dk = dk;
                            // 与旧 preview_group 一致：即使为空也发送以结束旧试听会话。
                            crate::audio::preview_notes(audio_notes, true);
                        }
                    }
                }
                ViewMode::Arrangement => {
                    let Some((t0, t1, rlo, rhi)) = d.box_rows else {
                        return;
                    };
                    let geom = ArGeom::new(&s.arr_view);
                    let max_row = s.num_tracks.saturating_sub(1) as i32;
                    let rlo2 = (rlo as i32 + dtr).clamp(0, max_row) as usize;
                    let rhi2 = (rhi as i32 + dtr).clamp(0, max_row) as usize;
                    s.set_box_target([
                        geom.tick_to_x(t0 + dt_f).max(geom.panel_w),
                        geom.row_to_y(rlo2),
                        geom.tick_to_x(t1 + dt_f),
                        geom.row_to_y(rhi2 + 1),
                    ]);
                    let stamp = (dt, dtr, s.arr_view.render_hash());
                    if d.last_ghost != Some(stamp) {
                        if let Some((old_dt, old_dtr, old_hash)) = d.last_ghost
                            && old_hash == stamp.2
                        {
                            s.nudge_ghost(
                                ((old_dt - dt) as f64 * s.arr_view.base.pixels_per_tick) as f32,
                                (old_dtr - dtr) as f32 * s.arr_view.lane_height(),
                            );
                        }
                        d.last_ghost = Some(stamp);
                        let (tick_lo, tick_hi) = s.arr_view.visible_tick_range(lw);
                        let (first_row, last_row) =
                            yinhe_types::ArrangementView::visible_track_range_static(
                                s.arr_view.base.scroll_y as f32,
                                lh,
                                s.arr_view.lane_height(),
                                s.num_tracks,
                            );
                        let mut ghost = Vec::new();
                        if let Some(selection) = d.drag.as_ref() {
                            for_each_selected_in_range(
                                s,
                                selection,
                                tick_lo - dt as f64,
                                tick_hi - dt as f64,
                                0,
                                yinhe_types::MAX_KEY,
                                |note, key| {
                                    let new_start = (i64::from(note.start_tick) + dt).max(0) as u32;
                                    let new_end = new_start.saturating_add(
                                        note.end_tick.saturating_sub(note.start_tick),
                                    );
                                    let new_track =
                                        (i32::from(note.track) + dtr).clamp(0, max_row) as u16;
                                    let row = new_track as usize;
                                    if row >= first_row
                                        && row < last_row
                                        && f64::from(new_start) < tick_hi
                                        && f64::from(new_end) > tick_lo
                                    {
                                        ghost.push((new_start, new_end, key, new_track));
                                    }
                                },
                            );
                        }
                        apply_preview(s, d, std::mem::take(&mut ghost), false);
                        let auto_ghost = build_ar_auto_ghost(s, dt, dtr);
                        s.preview.set_auto_ghost(auto_ghost);
                    }
                }
            }
            bump(s);
        }
        kind::PENCIL => {
            let geom = PrGeom::new(&s.pr_view);
            let q = quantize_of(s);
            let end = snap.ceil(q, geom.x_to_tick(x).max(0.0));
            let gate = f64::from(q.tick_interval(s.ppq).max(1));
            d.cur_end = end.max(d.start_f + gate);
            pencil_box(s, d, &geom);
            let start = d.start_f.round().max(0.0) as u32;
            let end = d.cur_end.round().max(d.start_f + gate).max(1.0) as u32;
            if let Some(track) = write_track(s) {
                apply_preview(s, d, vec![(start, end, d.key, track as u16)], false);
            } else {
                s.preview.clear();
            }
        }
        kind::PENCIL_PICK => {
            let geom = PrGeom::new(&s.pr_view);
            if let Some((track, start, end, key, _, id)) = hit_note(s, &geom, x, y) {
                let changed =
                    d.track != track || d.start_tick != start || d.end_tick != end || d.key != key;
                if changed {
                    d.track = track;
                    d.start_tick = start;
                    d.end_tick = end;
                    d.key = key;
                    d.drag_hidden = Some(std::sync::Arc::new(yinhe_types::HiddenNotes::single(
                        id, key,
                    )));
                    if let Some(velocity) = note_velocity_by_id(s, track, start, key, id) {
                        preview_note(s, track, key, velocity, start, end.saturating_sub(start));
                    }
                }
                apply_preview(s, d, vec![(start, end, key, track)], true);
            } else {
                // 只有真正压在音符上才算候选；空白处不吸附到最近行。
                d.drag_hidden = Some(std::sync::Arc::new(yinhe_types::HiddenNotes::default()));
                s.preview.clear();
            }
        }
        kind::LINE => {
            d.cells = line_cells(d, s, x, y);
            preview_line(s, d);
        }
        kind::BRUSH => {
            let geom = PrGeom::new(&s.pr_view);
            let q = quantize_of(s);
            let interval = u64::from(q.tick_interval(s.ppq).max(1));
            let tick = snap.round(q, geom.x_to_tick(x).max(0.0)).max(0.0);
            let cell = ((tick as u64 / interval) as u32, geom.y_to_key(y));
            if cell != d.last_cell {
                let last = d.last_cell;
                let mut add: Vec<(u32, u8)> = Vec::new();
                walk_line(last, cell, &mut |cx, cy| add.push((cx, cy)));
                for c in add {
                    // HashSet 去重：路径重叠不反复扫整份 cells。
                    if d.cell_set.insert(c) {
                        d.cells.push(c);
                    }
                }
                d.last_cell = cell;
            }
            let interval = interval as u32;
            let view_hash = s.pr_view.render_hash();
            if d.brush_view_hash != Some(view_hash) {
                // 滚动/缩放/布局变化：已有格子的屏幕矩形需要按新视口重算。
                s.overlay_cells.clear();
                for &(idx, key) in &d.cells {
                    s.overlay_cells
                        .push(brush_cell_rect(&geom, idx, key, interval));
                }
                d.brush_view_hash = Some(view_hash);
                d.brush_overlay_len = d.cells.len();
                bump(s);
            } else if d.brush_overlay_len < d.cells.len() {
                for &(idx, key) in &d.cells[d.brush_overlay_len..] {
                    s.overlay_cells
                        .push(brush_cell_rect(&geom, idx, key, interval));
                }
                d.brush_overlay_len = d.cells.len();
                bump(s);
            }
            if let Some(track) = write_track(s) {
                if let Some(hidden) = &d.drag_hidden {
                    s.preview.set_hidden_arc(std::sync::Arc::clone(hidden));
                }
                // ghost 只追加本次新增格子：不与视口/覆盖层重建耦合。
                let start = d.brush_ghost_len;
                let new_ghost: Vec<(u32, u32, u8, u16)> = d.cells[start..]
                    .iter()
                    .map(|&(idx, key)| {
                        let t0 = idx.saturating_mul(interval);
                        (t0, t0.saturating_add(interval), key, track as u16)
                    })
                    .collect();
                if !new_ghost.is_empty() {
                    s.preview.append_ghost(new_ghost, false);
                    d.brush_ghost_len = d.cells.len();
                } else if s.preview.selected {
                    s.preview.append_ghost(Vec::new(), false);
                }
            } else {
                s.preview.clear();
                d.brush_ghost_len = 0;
            }
        }
        kind::SEL_GATE => {
            let Some((t0, t1, k0, k1)) = d.box_ticks else {
                return;
            };
            let dt = selection_gate_dt(s, d, x).round() as i64;
            let min_gate = quantize_of(s).tick_interval(s.ppq).max(1);
            let stamp = (
                dt,
                0,
                match s.view_mode {
                    ViewMode::Pianoroll => s.pr_view.render_hash(),
                    ViewMode::Arrangement => s.arr_view.render_hash(),
                },
            );
            match s.view_mode {
                ViewMode::Pianoroll => {
                    let geom = PrGeom::new(&s.pr_view);
                    s.set_sel_target([
                        geom.tick_to_x(t0),
                        geom.key_to_y(k1),
                        geom.tick_to_x(t1 + dt as f64),
                        geom.key_to_y(k0) + geom.kh,
                    ]);
                    s.hold_sel_edge(0);
                    s.hold_sel_edge(1);
                    s.hold_sel_edge(3);
                    if d.last_ghost != Some(stamp) {
                        d.last_ghost = Some(stamp);
                        let (tick_lo, tick_hi) = s
                            .pr_view
                            .visible_main_range(s.pr_view.main_axis_len(lw, lh));
                        let (key_lo, key_hi) = s
                            .pr_view
                            .visible_cross_range(s.pr_view.cross_axis_len(lw, lh));
                        let mut ghost = Vec::new();
                        if let Some(selection) = d.drag.as_ref() {
                            for_each_selected_in_range(
                                s,
                                selection,
                                tick_lo,
                                tick_hi,
                                key_lo,
                                key_hi,
                                |note, key| {
                                    let new_end = clamp_gate_end(
                                        note.start_tick,
                                        note.end_tick,
                                        dt,
                                        min_gate,
                                    );
                                    if f64::from(note.start_tick) < tick_hi
                                        && f64::from(new_end) > tick_lo
                                    {
                                        ghost.push((note.start_tick, new_end, key, note.track));
                                    }
                                },
                            );
                        }
                        apply_preview(s, d, std::mem::take(&mut ghost), true);
                    }
                }
                ViewMode::Arrangement => {
                    let Some((_, _, r0, r1)) = d.box_rows else {
                        return;
                    };
                    let geom = ArGeom::new(&s.arr_view);
                    s.set_sel_target([
                        geom.tick_to_x(t0),
                        geom.row_to_y(r0),
                        geom.tick_to_x(t1 + dt as f64),
                        geom.row_to_y(r1 + 1),
                    ]);
                    s.hold_sel_edge(0);
                    s.hold_sel_edge(1);
                    s.hold_sel_edge(3);
                    if d.last_ghost != Some(stamp) {
                        d.last_ghost = Some(stamp);
                        let (tick_lo, tick_hi) = s.arr_view.visible_tick_range(lw);
                        let mut ghost = Vec::new();
                        if let Some(selection) = d.drag.as_ref() {
                            for_each_selected_in_range(
                                s,
                                selection,
                                tick_lo,
                                tick_hi,
                                0,
                                yinhe_types::MAX_KEY,
                                |note, key| {
                                    let new_end = clamp_gate_end(
                                        note.start_tick,
                                        note.end_tick,
                                        dt,
                                        min_gate,
                                    );
                                    if f64::from(note.start_tick) < tick_hi
                                        && f64::from(new_end) > tick_lo
                                    {
                                        ghost.push((note.start_tick, new_end, key, note.track));
                                    }
                                },
                            );
                        }
                        apply_preview(s, d, std::mem::take(&mut ghost), true);
                    }
                }
            }
            bump(s);
        }
        kind::NOTE_MOVE => {
            let geom = PrGeom::new(&s.pr_view);
            let q = quantize_of(s);
            let new_start = note_move_start_abs(s, q, d, x);
            let dt = i64::from(new_start) - i64::from(d.start_tick);
            let dk = i32::from(geom.y_to_key(y)) - i32::from(d.anchor_key);
            let new_key = (i32::from(d.key) + dk).clamp(0, 255) as u8;
            let len = d.end_tick.saturating_sub(d.start_tick);
            let stamp = (dt, dk, s.pr_view.render_hash());
            if d.last_ghost != Some(stamp) {
                // 首次移动从音符原位置（dt=0）开始缓动，而不是直接跳到第一格。
                let (old_dt, old_dk, same_view) = match d.last_ghost {
                    Some((odt, odk, hash)) => (odt, odk, hash == stamp.2),
                    None => (0, 0, true),
                };
                if same_view {
                    s.nudge_ghost(
                        ((old_dt - dt) as f64 * geom.ppu) as f32,
                        // 同上：key 增长方向与屏幕 y 相反。
                        (dk - old_dk) as f32 * geom.kh,
                    );
                }
                d.last_ghost = Some(stamp);
                apply_preview(
                    s,
                    d,
                    vec![(new_start, new_start.saturating_add(len), new_key, d.track)],
                    true,
                );
            }
            if dk != d.preview_last_dk {
                d.preview_last_dk = dk;
                if let Some(velocity) =
                    note_velocity_by_id(s, d.track, d.start_tick, d.key, d.note_id)
                {
                    preview_note(s, d.track, new_key, velocity, new_start, len);
                }
            }
        }
        kind::NOTE_RESIZE => {
            let geom = PrGeom::new(&s.pr_view);
            let q = quantize_of(s);
            let ghost = if d.side == 1 {
                let new_start = snap.floor(q, geom.x_to_tick(x)).max(0.0) as u32;
                (new_start, d.end_tick, d.key, d.track)
            } else {
                let new_end = snap.ceil(q, geom.x_to_tick(x)).max(1.0) as u32;
                (d.start_tick, new_end, d.key, d.track)
            };
            apply_preview(s, d, vec![ghost], true);
        }
        kind::SEL_SCALE => update_sel_scale(d, s, x),
        kind::RIFF_FILL => update_riff_fill(d, s, x, y),
        _ => {
            s.preview.clear();
        }
    }
}
