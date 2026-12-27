//! 世界曲线几何构建：展开/折叠、LOD 压缩、曲线采样与控制点。

use yinhe_types::SegmentShape;

use super::build::{enqueue_selected, push_anchor, rel_tick, stream_events};
use super::input::{AutomationCurveEvent, AutomationCurveInput, AutomationCurveLaneInput};
use super::plan::{AutomationCurveWindow, MAX_CURVE_SAMPLES};
use crate::automation::data_lines;
use crate::vertex::CurveInstance;

pub(super) fn build_expanded_raw(
    out: &mut Vec<CurveInstance>,
    selected_anchors: &mut Vec<CurveInstance>,
    lane: &AutomationCurveLaneInput,
    input: &AutomationCurveInput,
    inv_max: f32,
    first: usize,
    end: usize,
) {
    let window = input.window;
    let line_color = [
        lane.color[0],
        lane.color[1],
        lane.color[2],
        data_lines::LINE_ALPHA,
    ];
    let stream = stream_events(lane, window, first, end);
    for pair in stream.windows(2) {
        emit_segment(out, pair[0], pair[1], inv_max, line_color, lane, window);
    }
    if lane.show_anchors {
        for ev in &lane.events[first..end] {
            if ev.selected {
                enqueue_selected(selected_anchors, lane, ev, inv_max, input);
            } else {
                push_anchor(
                    out,
                    lane,
                    ev,
                    inv_max,
                    input.anchor_scale,
                    [lane.color[0], lane.color[1], lane.color[2], 1.0],
                    window.tick_lo,
                );
            }
        }
        for j in first..end {
            if j == 0 {
                continue;
            }
            let prev = &lane.events[j - 1];
            let ev = &lane.events[j];
            push_curve_controls(out, prev, ev, lane, inv_max, window.tick_lo);
        }
    }
}

pub(super) fn build_expanded_lod(
    out: &mut Vec<CurveInstance>,
    selected_anchors: &mut Vec<CurveInstance>,
    lane: &AutomationCurveLaneInput,
    input: &AutomationCurveInput,
    inv_max: f32,
    first: usize,
    end: usize,
) {
    let window = input.window;
    let block = window.lod_block.max(1);
    let line_color = [
        lane.color[0],
        lane.color[1],
        lane.color[2],
        data_lines::LINE_ALPHA,
    ];
    if first == end {
        // 窗口内无事件：保持与 raw 一致的 chase/曲线段。
        let stream = stream_events(lane, window, first, end);
        for pair in stream.windows(2) {
            emit_segment(out, pair[0], pair[1], inv_max, line_color, lane, window);
        }
        return;
    }
    // 按 tick 桶压缩密集事件：单事件桶原样保留（稀疏处与 raw 完全一致，
    // Step/线性/贝塞尔形状不丢）；多事件桶保留 first/last/min/max 代表，
    // 继续复用 raw 的段构建器，避免跨空桶连成错误斜线。
    let mut reduced: Vec<AutomationCurveEvent> = Vec::new();
    let mut i = first;
    while i < end {
        let bucket_id = lane.events[i].tick / block;
        let mut j = i + 1;
        while j < end && lane.events[j].tick / block == bucket_id {
            j += 1;
        }
        if j - i == 1 {
            reduced.push(lane.events[i]);
        } else {
            let mut reps = [
                lane.events[i],
                lane.events[j - 1],
                lane.events[i],
                lane.events[i],
            ];
            for ev in &lane.events[i..j] {
                if ev.value < reps[2].value {
                    reps[2] = *ev;
                }
                if ev.value > reps[3].value {
                    reps[3] = *ev;
                }
            }
            reps.sort_unstable_by_key(|e| (e.tick, e.value.to_bits()));
            for k in 0..reps.len() {
                if k == 0
                    || reps[k].tick != reps[k - 1].tick
                    || reps[k].value.to_bits() != reps[k - 1].value.to_bits()
                {
                    reduced.push(reps[k]);
                }
            }
        }
        i = j;
    }
    let prev = first.checked_sub(1).map(|idx| lane.events[idx]);
    let next = lane.events.get(end).copied();
    let mut stream: Vec<AutomationCurveEvent> = Vec::with_capacity(reduced.len() + 2);
    if let Some(prev) = prev {
        stream.push(prev);
    } else {
        stream.push(AutomationCurveEvent {
            tick: window.tick_lo,
            value: 0.0,
            shape: SegmentShape::Step,
            selected: false,
        });
    }
    stream.extend_from_slice(&reduced);
    if let Some(next) = next {
        stream.push(next);
    } else {
        stream.push(AutomationCurveEvent {
            tick: window.tick_hi,
            value: lane.events[end - 1].value,
            shape: SegmentShape::Step,
            selected: false,
        });
    }
    for pair in stream.windows(2) {
        emit_segment(out, pair[0], pair[1], inv_max, line_color, lane, window);
    }
    if lane.show_anchors {
        let mut prev_ev = prev;
        for ev in &reduced {
            if !ev.selected {
                push_anchor(
                    out,
                    lane,
                    ev,
                    inv_max,
                    input.anchor_scale,
                    [lane.color[0], lane.color[1], lane.color[2], 1.0],
                    window.tick_lo,
                );
            }
            if let Some(p) = prev_ev {
                push_curve_controls(out, &p, ev, lane, inv_max, window.tick_lo);
            }
            prev_ev = Some(*ev);
        }
    }
    // 被选中的事件即使不在代表集合里也要精确高亮（全窗口只入一次）。
    for ev in &lane.events[first..end] {
        if ev.selected {
            enqueue_selected(selected_anchors, lane, ev, inv_max, input);
        }
    }
}

pub(super) fn build_folded_raw(
    out: &mut Vec<CurveInstance>,
    lane: &AutomationCurveLaneInput,
    window_lo: u32,
    inv_max: f32,
    first: usize,
    end: usize,
) {
    let base = lane.base_value;
    let color = [
        lane.color[0],
        lane.color[1],
        lane.color[2],
        data_lines::FOLDED_ALPHA,
    ];
    for ev in &lane.events[first..end] {
        if !lane.skip_ticks.is_empty() && lane.skip_ticks.binary_search(&ev.tick).is_ok() {
            continue;
        }
        if (ev.value - base) * inv_max * lane.height.abs() < 0.5 {
            continue;
        }
        let q = rel_tick(window_lo, ev.tick, 0.0);
        out.push(CurveInstance::world_line(
            q,
            base * inv_max,
            q,
            ev.value * inv_max,
            data_lines::LINE_THICKNESS,
            color,
            lane.y_offset,
            lane.height,
        ));
    }
}

pub(super) fn build_folded_lod(
    out: &mut Vec<CurveInstance>,
    lane: &AutomationCurveLaneInput,
    window: AutomationCurveWindow,
    inv_max: f32,
    first: usize,
    end: usize,
) {
    let block = window.lod_block.max(1);
    let base = lane.base_value;
    let color = [
        lane.color[0],
        lane.color[1],
        lane.color[2],
        data_lines::FOLDED_ALPHA,
    ];
    let mut buckets: Vec<(u32, f32, f32)> = Vec::new(); // (id, min, max)
    for ev in &lane.events[first..end] {
        if !lane.skip_ticks.is_empty() && lane.skip_ticks.binary_search(&ev.tick).is_ok() {
            continue;
        }
        let id = ev.tick / block;
        if let Some(last) = buckets.last_mut()
            && last.0 == id
        {
            last.1 = last.1.min(ev.value);
            last.2 = last.2.max(ev.value);
        } else {
            buckets.push((id, ev.value, ev.value));
        }
    }
    let max_center = window.tick_hi.saturating_sub(1).max(window.tick_lo);
    for (id, min_v, max_v) in buckets {
        let lo = base.min(min_v);
        let hi = base.max(max_v);
        if (hi - lo) * inv_max * lane.height.abs() < 0.5 {
            continue;
        }
        let center_tick = id
            .saturating_mul(block)
            .saturating_add(block / 2)
            .clamp(window.tick_lo, max_center);
        let q = rel_tick(window.tick_lo, center_tick, 0.5);
        out.push(CurveInstance::world_line(
            q,
            lo * inv_max,
            q,
            hi * inv_max,
            data_lines::LINE_THICKNESS,
            color,
            lane.y_offset,
            lane.height,
        ));
    }
}

fn emit_segment(
    out: &mut Vec<CurveInstance>,
    a: AutomationCurveEvent,
    b: AutomationCurveEvent,
    inv_max: f32,
    color: [f32; 4],
    lane: &AutomationCurveLaneInput,
    window: AutomationCurveWindow,
) {
    let tile_ticks = window.tile_ticks;
    let window_lo = window.tick_lo;
    let qa = rel_tick(window_lo, a.tick, 0.0);
    let qb = rel_tick(window_lo, b.tick, 0.0);
    match a.shape {
        SegmentShape::Step => {
            if b.tick > a.tick {
                out.push(CurveInstance::world_line(
                    qa,
                    a.value * inv_max,
                    qb,
                    a.value * inv_max,
                    data_lines::LINE_THICKNESS,
                    color,
                    lane.y_offset,
                    lane.height,
                ));
            }
            if (b.value - a.value).abs() > f32::EPSILON {
                out.push(CurveInstance::world_line(
                    qb,
                    a.value * inv_max,
                    qb,
                    b.value * inv_max,
                    data_lines::LINE_THICKNESS,
                    color,
                    lane.y_offset,
                    lane.height,
                ));
            }
        }
        SegmentShape::Curve { .. } if a.shape.is_linear() => {
            if b.tick > a.tick {
                out.push(CurveInstance::world_line(
                    qa,
                    a.value * inv_max,
                    qb,
                    b.value * inv_max,
                    data_lines::LINE_THICKNESS,
                    color,
                    lane.y_offset,
                    lane.height,
                ));
            } else if (b.value - a.value).abs() > f32::EPSILON {
                out.push(CurveInstance::world_line(
                    qa,
                    a.value * inv_max,
                    qa,
                    b.value * inv_max,
                    data_lines::LINE_THICKNESS,
                    color,
                    lane.y_offset,
                    lane.height,
                ));
            }
        }
        SegmentShape::Curve { .. } => {
            if b.tick <= a.tick {
                if (b.value - a.value).abs() > f32::EPSILON {
                    out.push(CurveInstance::world_line(
                        qa,
                        a.value * inv_max,
                        qa,
                        b.value * inv_max,
                        data_lines::LINE_THICKNESS,
                        color,
                        lane.y_offset,
                        lane.height,
                    ));
                }
                return;
            }
            let span = u64::from(b.tick - a.tick);
            let desired = (span as f64 * 256.0 / f64::from(tile_ticks.max(1)) / 1.5).ceil();
            let n = (desired.max(2.0) as usize).min(MAX_CURVE_SAMPLES);
            let a_rel = i64::from(a.tick) - i64::from(window_lo);
            let tick_span = i64::from(b.tick) - i64::from(a.tick);
            let mut prev_rel = a_rel as f32;
            let mut prev_val = a.value;
            for i in 1..=n {
                let t = i as f32 / n as f32;
                let f = a.shape.interpolate(t);
                let val = a.value + (b.value - a.value) * f;
                let rel = (a_rel as f64 + tick_span as f64 * f64::from(t)) as f32;
                out.push(CurveInstance::world_line(
                    prev_rel,
                    prev_val * inv_max,
                    rel,
                    val * inv_max,
                    data_lines::LINE_THICKNESS,
                    color,
                    lane.y_offset,
                    lane.height,
                ));
                prev_rel = rel;
                prev_val = val;
            }
        }
    }
}

pub(super) fn push_curve_controls(
    out: &mut Vec<CurveInstance>,
    a: &AutomationCurveEvent,
    b: &AutomationCurveEvent,
    lane: &AutomationCurveLaneInput,
    inv_max: f32,
    window_lo: u32,
) {
    let SegmentShape::Curve { x1, y1, x2, y2 } = a.shape else {
        return;
    };
    if a.shape.is_linear() {
        return;
    }
    let handle_color = [
        lane.color[0],
        lane.color[1],
        lane.color[2],
        data_lines::CTRL_HANDLE_ALPHA,
    ];
    let ctrl_color = [lane.color[0], lane.color[1], lane.color[2], 1.0];
    let a_rel = (i64::from(a.tick) - i64::from(window_lo)) as f64;
    let tick_span = (i64::from(b.tick) - i64::from(a.tick)) as f64;
    let value_span = b.value - a.value;
    let ctrl = |dx: f32, dy: f32| -> (f32, f32) {
        let rel = (a_rel + tick_span * f64::from(dx)) as f32;
        (rel, a.value + value_span * dy)
    };
    let (q1, v1) = ctrl(x1 * SegmentShape::SCALE, y1 * SegmentShape::SCALE);
    let (q2, v2) = ctrl(
        1.0 + x2 * SegmentShape::SCALE,
        1.0 + y2 * SegmentShape::SCALE,
    );
    let qa = rel_tick(window_lo, a.tick, 0.0);
    let qb = rel_tick(window_lo, b.tick, 0.0);
    out.push(CurveInstance::world_line(
        qa,
        a.value * inv_max,
        q1,
        v1 * inv_max,
        data_lines::CTRL_HANDLE_THICKNESS,
        handle_color,
        lane.y_offset,
        lane.height,
    ));
    out.push(CurveInstance::world_line(
        qb,
        b.value * inv_max,
        q2,
        v2 * inv_max,
        data_lines::CTRL_HANDLE_THICKNESS,
        handle_color,
        lane.y_offset,
        lane.height,
    ));
    out.push(CurveInstance::world_anchor(
        3,
        q1,
        v1 * inv_max,
        data_lines::CTRL_POINT_RADIUS,
        ctrl_color,
        lane.y_offset,
        lane.height,
    ));
    out.push(CurveInstance::world_anchor(
        3,
        q2,
        v2 * inv_max,
        data_lines::CTRL_POINT_RADIUS,
        ctrl_color,
        lane.y_offset,
        lane.height,
    ));
}
