//! A 工单：summary / query 与区间起点前控制状态。

use std::collections::{BTreeMap, BinaryHeap, HashMap};

use serde_json::{Value, json};
use yinhe_core::{TrackData, YinModel};
use yinhe_types::{AutomationEvent, AutomationLane, AutomationTarget, SegmentShape};

use crate::error::{CliError, CliResult};
use crate::midi_scan;
use crate::selection::{
    EventKind, QueryFilter, any_solo, is_track_playable, lane_event_kind, note_matches_clip,
    resolve_track_mask,
};
use crate::source::{LoadedProject, SourceFormat};
use crate::util;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct DetailKey {
    tick: u32,
    track: u64,
    kind: u8,
    target: u32,
    id: u32,
    ordinal: u32,
}

struct DetailEntry {
    key: DetailKey,
    seq: u64,
    value: Value,
}

impl PartialEq for DetailEntry {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key && self.seq == other.seq
    }
}
impl Eq for DetailEntry {}
impl PartialOrd for DetailEntry {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for DetailEntry {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.key.cmp(&other.key).then(self.seq.cmp(&other.seq))
    }
}

struct DetailCollector {
    cap: usize,
    next_seq: u64,
    heap: BinaryHeap<DetailEntry>,
}

impl DetailCollector {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            next_seq: 0,
            heap: BinaryHeap::new(),
        }
    }

    fn push(&mut self, key: DetailKey, value: Value) {
        if self.cap == 0 {
            return;
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        if self.heap.len() < self.cap {
            self.heap.push(DetailEntry { key, seq, value });
        } else if let Some(worst) = self.heap.peek()
            && key < worst.key
        {
            self.heap.pop();
            self.heap.push(DetailEntry { key, seq, value });
        }
    }

    fn into_sorted(self) -> Vec<(DetailKey, Value)> {
        let mut v: Vec<(DetailKey, Value)> =
            self.heap.into_iter().map(|e| (e.key, e.value)).collect();
        v.sort_by_key(|a| a.0);
        v
    }
}

#[derive(Default)]
struct TrackCounts {
    notes: u64,
    control_events: u64,
    program_changes: u64,
    cc_events: u64,
    pitch_bend_events: u64,
}

#[derive(Default)]
struct CcAccum {
    count: u64,
    min_raw: u16,
    max_raw: u16,
    min_norm: f32,
    max_norm: f32,
    seen: bool,
}

impl CcAccum {
    fn push(&mut self, raw: u16, norm: f32) {
        if !self.seen {
            self.min_raw = raw;
            self.max_raw = raw;
            self.min_norm = norm;
            self.max_norm = norm;
            self.seen = true;
        } else {
            self.min_raw = self.min_raw.min(raw);
            self.max_raw = self.max_raw.max(raw);
            self.min_norm = self.min_norm.min(norm);
            self.max_norm = self.max_norm.max(norm);
        }
        self.count += 1;
    }
}

#[derive(Default)]
struct PbAccum {
    count: u64,
    min_raw: u16,
    max_raw: u16,
    min_norm: f32,
    max_norm: f32,
    seen: bool,
}

impl PbAccum {
    fn push(&mut self, raw: u16, norm: f32) {
        if !self.seen {
            self.min_raw = raw;
            self.max_raw = raw;
            self.min_norm = norm;
            self.max_norm = norm;
            self.seen = true;
        } else {
            self.min_raw = self.min_raw.min(raw);
            self.max_raw = self.max_raw.max(raw);
            self.min_norm = self.min_norm.min(norm);
            self.max_norm = self.max_norm.max(norm);
        }
        self.count += 1;
    }
}

struct BinAccum {
    from: u32,
    to: u32,
    notes: u64,
    controls: u64,
    cc: u64,
    pitch_bend: u64,
    program_change: u64,
}

impl BinAccum {
    fn to_json(&self, index: usize) -> Value {
        json!({
            "index": index,
            "from_tick": self.from,
            "to_tick": self.to,
            "notes": self.notes,
            "control_events": self.controls,
            "cc_events": self.cc,
            "pitch_bend_events": self.pitch_bend,
            "program_changes": self.program_change,
        })
    }
}

pub struct QueryOptions {
    pub filter: QueryFilter,
    pub bin_ticks: Option<u32>,
    pub limit: u64,
    pub offset: u64,
    pub include_control_state: bool,
}

fn note_detail(track: &TrackData, track_idx: usize, key: u8, n: &yinhe_types::Note) -> Value {
    let clip = track.clips.iter().find(|c| c.contains_tick(n.start_tick));
    json!({
        "kind": "note",
        "event": "note",
        "track": track.uuid,
        "track_name": track.name,
        "track_index": track_idx,
        "port": track.port,
        "channel": track.channel,
        "source_channel": track.channel,
        "global_channel": track.global_channel(),
        "event_id": n.id,
        "id": n.id,
        "location_key": format!("note:{}:{}", track.uuid, n.id),
        "tick": n.start_tick,
        "start_tick": n.start_tick,
        "end_tick": n.end_tick,
        "key": key,
        "gate": n.end_tick.saturating_sub(n.start_tick),
        "velocity": n.velocity,
        "clip_id": clip.map(|c| c.id),
        "clip_name": clip.map(|c| c.name.clone()),
    })
}

#[allow(clippy::too_many_arguments)]
fn lane_detail(
    track: &TrackData,
    track_idx: usize,
    lane_idx: usize,
    lane: &AutomationLane,
    event: &AutomationEvent,
    ev_idx: usize,
    kind: EventKind,
    controller: Option<u8>,
) -> Value {
    let mut value = json!({
        "kind": kind.as_str(),
        "event": kind.as_str(),
        "origin": "raw_event",
        "track": track.uuid,
        "track_name": track.name,
        "track_index": track_idx,
        "port": track.port,
        "channel": track.channel,
        "source_channel": track.channel,
        "global_channel": track.global_channel(),
        "event_id": event.id,
        "location_key": format!("lane:{}:{:?}:{}:{}", track.uuid, lane.target, ev_idx, event.tick),
        "lane_index": lane_idx,
        "tick": event.tick,
        "target": format!("{:?}", lane.target),
        "shape": format!("{:?}", event.shape),
        "value_normalized": event.value,
    });
    if let Some(controller) = controller {
        value["controller"] = json!(controller);
        value["cc"] = json!(controller);
        value["value_raw"] = json!(util::raw_cc_value(event.value));
        value["value"] = json!(util::raw_cc_value(event.value));
    } else if kind == EventKind::PitchBend {
        value["value_raw"] = json!(util::raw_pb_value(event.value));
        value["value"] = json!(util::raw_pb_value(event.value));
    } else if kind == EventKind::Rpn {
        if let AutomationTarget::Rpn { parameter } = &lane.target {
            value["parameter"] = json!(parameter);
            value["value_raw"] = json!(util::raw_rpn_value(event.value, *parameter));
        }
    } else if kind == EventKind::Nrpn {
        if let AutomationTarget::Nrpn { parameter } = &lane.target {
            value["parameter"] = json!(parameter);
            value["value_raw"] = json!(util::raw_rpn_value(event.value, 0));
        }
    } else {
        value["value_raw"] = json!(util::raw_pb_value(event.value));
    }
    value
}

fn program_change_detail(
    track: &TrackData,
    track_idx: usize,
    pc: &yinhe_types::PcEvent,
    idx: usize,
) -> Value {
    json!({
        "kind": "program_change",
        "event": "program_change",
        "origin": "raw_event",
        "track": track.uuid,
        "track_name": track.name,
        "track_index": track_idx,
        "port": track.port,
        "channel": track.channel,
        "source_channel": track.channel,
        "global_channel": track.global_channel(),
        "event_id": Value::Null,
        "location_key": format!("pc:{}:{}:{}", track.uuid, pc.tick, idx),
        "tick": pc.tick,
        "program": pc.program,
        "bank_msb": if pc.bank_msb == 0xFF { Value::Null } else { json!(pc.bank_msb) },
        "bank_lsb": if pc.bank_lsb == 0xFF { Value::Null } else { json!(pc.bank_lsb) },
    })
}

fn in_range(tick: u32, from: u32, to: u32) -> bool {
    tick >= from && tick < to
}

pub fn run_query(loaded: &LoadedProject, opts: &QueryOptions) -> CliResult<Value> {
    let model = &loaded.model;
    let filter = &opts.filter;
    filter.validate()?;
    let track_mask = resolve_track_mask(model, filter)?;
    let include_note = filter.includes_note();
    let include_conductor_tempo = filter.includes_kind(EventKind::Tempo);
    let include_conductor_timesig = filter.includes_kind(EventKind::TimeSig);
    let collect_details = opts.limit > 0;
    let cap64 = opts.offset.saturating_add(opts.limit);
    let cap = usize::try_from(cap64).unwrap_or(usize::MAX);
    let mut details = if collect_details {
        Some(DetailCollector::new(cap))
    } else {
        None
    };

    let mut per_track: Vec<TrackCounts> = (0..model.tracks.len())
        .map(|_| TrackCounts::default())
        .collect();
    let mut notes_matched: u64 = 0;
    let mut controls_matched: u64 = 0;
    let mut tempo_matched: u64 = 0;
    let mut timesig_matched: u64 = 0;
    let mut pitch_min: Option<u8> = None;
    let mut pitch_max: Option<u8> = None;
    let mut distinct_pitch = [false; 128];
    let mut velocity_hist = [0u64; 128];
    let mut velocity_sum: u64 = 0;
    let mut onset_counts: HashMap<u32, u64> = HashMap::new();
    let mut cc_stats: BTreeMap<u8, CcAccum> = BTreeMap::new();
    let mut pb_stats = PbAccum::default();
    let mut program_changes_total = 0u64;
    let mut cc_events_total = 0u64;
    let mut pb_events_total = 0u64;

    // 时间分箱
    let mut bins: Option<Vec<BinAccum>> = if let Some(bin) = opts.bin_ticks {
        if bin == 0 {
            return Err(CliError::argument("时间段宽度 --bin 必须大于 0"));
        }
        if filter.from < filter.to {
            let count = u64::from(filter.to - filter.from).div_ceil(u64::from(bin));
            let count = usize::try_from(count)
                .map_err(|_| CliError::argument("时间段数量超出可用内存范围，请增大 --bin"))?;
            let mut v = Vec::with_capacity(count);
            for i in 0..count {
                let start = filter
                    .from
                    .saturating_add(u32::try_from(i as u64 * u64::from(bin)).unwrap_or(u32::MAX));
                let end = start.saturating_add(bin).min(filter.to);
                v.push(BinAccum {
                    from: start,
                    to: end,
                    notes: 0,
                    controls: 0,
                    cc: 0,
                    pitch_bend: 0,
                    program_change: 0,
                });
            }
            Some(v)
        } else {
            Some(Vec::new())
        }
    } else {
        None
    };
    let bin_of = |tick: u32| -> Option<usize> {
        let bin = opts.bin_ticks?;
        if filter.from >= filter.to || tick < filter.from || tick >= filter.to {
            return None;
        }
        Some(((tick - filter.from) / bin) as usize)
    };

    if include_note {
        for key in filter.key_min..=filter.key_max {
            let bucket = &model.notes[key as usize];
            if filter.overlap {
                for n in bucket.range_including_long(filter.from, filter.to) {
                    if !(n.start_tick < filter.to
                        && (n.end_tick > filter.from || n.start_tick >= filter.from))
                    {
                        continue;
                    }
                    process_note(
                        model,
                        &track_mask,
                        filter,
                        key,
                        &n,
                        &mut notes_matched,
                        &mut per_track,
                        &mut pitch_min,
                        &mut pitch_max,
                        &mut distinct_pitch,
                        &mut velocity_hist,
                        &mut velocity_sum,
                        &mut onset_counts,
                        &mut bins,
                        &bin_of,
                        &mut details,
                    );
                }
            } else {
                for n in bucket.range(filter.from, filter.to) {
                    process_note(
                        model,
                        &track_mask,
                        filter,
                        key,
                        &n,
                        &mut notes_matched,
                        &mut per_track,
                        &mut pitch_min,
                        &mut pitch_max,
                        &mut distinct_pitch,
                        &mut velocity_hist,
                        &mut velocity_sum,
                        &mut onset_counts,
                        &mut bins,
                        &bin_of,
                        &mut details,
                    );
                }
            }
        }
    }

    // Program Change
    if filter.includes_kind(EventKind::ProgramChange) {
        for (track_idx, track) in model.tracks.iter().enumerate() {
            if !track_mask[track_idx] {
                continue;
            }
            for (idx, pc) in track.program_change.iter().enumerate() {
                if !in_range(pc.tick, filter.from, filter.to) {
                    continue;
                }
                program_changes_total += 1;
                controls_matched += 1;
                per_track[track_idx].program_changes += 1;
                per_track[track_idx].control_events += 1;
                if let Some(bins) = bins.as_mut()
                    && let Some(bidx) = bin_of(pc.tick)
                {
                    bins[bidx].controls += 1;
                    bins[bidx].program_change += 1;
                }
                if let Some(details) = details.as_mut() {
                    let key = DetailKey {
                        tick: pc.tick,
                        track: track_idx as u64,
                        kind: EventKind::ProgramChange.sort_order(),
                        target: u32::from(pc.program),
                        id: 0,
                        ordinal: idx as u32,
                    };
                    details.push(key, program_change_detail(track, track_idx, pc, idx));
                }
            }
        }
    }

    // 轨道自动化
    for (track_idx, track) in model.tracks.iter().enumerate() {
        if !track_mask[track_idx] {
            continue;
        }
        for (lane_idx, lane) in track.automation_lanes.iter().enumerate() {
            let Some((kind, controller)) = lane_event_kind(lane) else {
                continue;
            };
            if !filter.includes_kind(kind) {
                continue;
            }
            if kind == EventKind::Cc
                && let Some(cc_filter) = &filter.cc
                && !controller.is_some_and(|c| cc_filter.contains(&c))
            {
                continue;
            }
            let Some(events) = lane.events_in_range(filter.from, filter.to).split_first() else {
                continue;
            };
            let _ = events;
            for (ev_idx, ev) in lane
                .events
                .iter()
                .enumerate()
                .skip_while(|(_, e)| e.tick < filter.from)
                .take_while(|(_, e)| e.tick < filter.to)
            {
                controls_matched += 1;
                per_track[track_idx].control_events += 1;
                match kind {
                    EventKind::Cc => {
                        cc_events_total += 1;
                        per_track[track_idx].cc_events += 1;
                        if let Some(c) = controller {
                            let raw = util::raw_cc_value(ev.value);
                            cc_stats.entry(c).or_default().push(raw, ev.value);
                        }
                    }
                    EventKind::PitchBend => {
                        pb_events_total += 1;
                        per_track[track_idx].pitch_bend_events += 1;
                        let raw = util::raw_pb_value(ev.value);
                        pb_stats.push(raw, ev.value);
                    }
                    _ => {}
                }
                if let Some(bins) = bins.as_mut()
                    && let Some(bidx) = bin_of(ev.tick)
                {
                    bins[bidx].controls += 1;
                    if kind == EventKind::Cc {
                        bins[bidx].cc += 1;
                    } else if kind == EventKind::PitchBend {
                        bins[bidx].pitch_bend += 1;
                    }
                }
                if let Some(details) = details.as_mut() {
                    let target_key = controller.map(u32::from).unwrap_or(0);
                    let key = DetailKey {
                        tick: ev.tick,
                        track: track_idx as u64,
                        kind: kind.sort_order(),
                        target: target_key,
                        id: ev.id,
                        ordinal: ((lane_idx as u32) << 16) | ev_idx as u32,
                    };
                    details.push(
                        key,
                        lane_detail(
                            track, track_idx, lane_idx, lane, ev, ev_idx, kind, controller,
                        ),
                    );
                }
            }
        }
    }

    // 全局 conductor 事件
    let conductor_selected = filter.tracks.is_empty()
        && filter.ports.is_empty()
        && filter.channels.is_empty()
        && !filter.playable_only;
    if conductor_selected && include_conductor_tempo {
        for (idx, ev) in model.conductor.tempo.events.iter().enumerate() {
            if !in_range(ev.tick, filter.from, filter.to) {
                continue;
            }
            tempo_matched += 1;
            if let Some(details) = details.as_mut() {
                let key = DetailKey {
                    tick: ev.tick,
                    track: u64::MAX,
                    kind: EventKind::Tempo.sort_order(),
                    target: 0,
                    id: ev.id,
                    ordinal: idx as u32,
                };
                details.push(
                    key,
                    json!({
                        "kind": "tempo",
                        "event": "tempo",
                        "origin": "raw_event",
                        "track": Value::Null,
                        "event_id": ev.id,
                        "location_key": format!("conductor:tempo:{}:{}", ev.tick, idx),
                        "tick": ev.tick,
                        "bpm": ev.value,
                    }),
                );
            }
        }
    }
    if conductor_selected && include_conductor_timesig {
        for (idx, ev) in model.conductor.time_sig.iter().enumerate() {
            if !in_range(ev.tick, filter.from, filter.to) {
                continue;
            }
            timesig_matched += 1;
            if let Some(details) = details.as_mut() {
                let key = DetailKey {
                    tick: ev.tick,
                    track: u64::MAX,
                    kind: EventKind::TimeSig.sort_order(),
                    target: 0,
                    id: 0,
                    ordinal: idx as u32,
                };
                details.push(
                    key,
                    json!({
                        "kind": "time_sig",
                        "event": "time_sig",
                        "origin": "raw_event",
                        "track": Value::Null,
                        "location_key": format!("conductor:time_sig:{}:{}", ev.tick, idx),
                        "tick": ev.tick,
                        "numerator": ev.numerator,
                        "denominator": ev.denominator,
                    }),
                );
            }
        }
    }

    let total_details = notes_matched + controls_matched + tempo_matched + timesig_matched;
    let (returned_details, truncated, next_offset) = if let Some(collector) = details {
        let sorted = collector.into_sorted();
        let offset = usize::try_from(opts.offset).unwrap_or(usize::MAX);
        let limit = usize::try_from(opts.limit).unwrap_or(usize::MAX);
        let page: Vec<Value> = sorted
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|(_, v)| v)
            .collect();
        let returned = page.len() as u64;
        let next = opts.offset.saturating_add(returned);
        let truncated = opts.limit > 0 && next < total_details;
        (page, truncated, if truncated { Some(next) } else { None })
    } else {
        (Vec::new(), false, None)
    };

    // onset peak
    let mut onset_peak_count = 0u64;
    let mut onset_peak_first: Option<u32> = None;
    for (&tick, &count) in &onset_counts {
        if count > onset_peak_count
            || (count == onset_peak_count
                && count > 0
                && onset_peak_first.is_some_and(|f| tick < f))
        {
            onset_peak_count = count;
            onset_peak_first = Some(tick);
        }
    }
    let distinct_count: usize = distinct_pitch.iter().filter(|v| **v).count();
    let velocity_min_actual = (0..128).find(|&i| velocity_hist[i] > 0);
    let velocity_max_actual = (0..128).rev().find(|&i| velocity_hist[i] > 0);
    let velocity_mean = if notes_matched > 0 {
        Some(velocity_sum as f64 / notes_matched as f64)
    } else {
        None
    };
    let velocity_histogram: Vec<u64> = velocity_hist.to_vec();

    let per_track_json: Vec<Value> = model
        .tracks
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let c = &per_track[i];
            json!({
                "track": t.uuid,
                "uuid": t.uuid,
                "name": t.name,
                "index": i,
                "port": t.port,
                "channel": t.channel,
                "source_channel": t.channel,
                "global_channel": t.global_channel(),
                "selected": track_mask[i],
                "notes": c.notes,
                "control_events": c.control_events,
                "program_changes": c.program_changes,
                "cc_events": c.cc_events,
                "pitch_bend_events": c.pitch_bend_events,
                "total": c.notes + c.control_events,
            })
        })
        .collect();

    let cc_json: Vec<Value> = cc_stats
        .iter()
        .map(|(controller, a)| {
            json!({
                "controller": controller,
                "cc": controller,
                "count": a.count,
                "min_raw": a.min_raw,
                "max_raw": a.max_raw,
                "min": a.min_norm,
                "max": a.max_norm,
                "value_range_raw": [a.min_raw, a.max_raw],
                "value_range_normalized": [a.min_norm, a.max_norm],
            })
        })
        .collect();

    let pb_json = if pb_stats.seen {
        json!({
            "count": pb_stats.count,
            "min_raw": pb_stats.min_raw,
            "max_raw": pb_stats.max_raw,
            "min_normalized": pb_stats.min_norm,
            "max_normalized": pb_stats.max_norm,
            "min": pb_stats.min_norm,
            "max": pb_stats.max_norm,
            "value_range_raw": [pb_stats.min_raw, pb_stats.max_raw],
            "value_range_normalized": [pb_stats.min_norm, pb_stats.max_norm],
        })
    } else {
        json!({
            "count": 0,
            "min_raw": Value::Null,
            "max_raw": Value::Null,
            "min_normalized": Value::Null,
            "max_normalized": Value::Null,
            "min": Value::Null,
            "max": Value::Null,
            "value_range_raw": Value::Null,
            "value_range_normalized": Value::Null,
        })
    };

    let control_state = if opts.include_control_state {
        Some(control_state_at_from(
            model,
            filter,
            &track_mask,
            filter.from,
        ))
    } else {
        None
    };

    let end_tick = util::content_end_tick(model).max(filter.to.min(util::content_end_tick(model)));
    let _ = end_tick;

    let mut result = json!({
        "source": loaded.load_json(),
        "range": {
            "from": filter.from,
            "to": filter.to,
            "from_seconds": util::tick_seconds(model, filter.from),
            "to_seconds": util::tick_seconds(model, filter.to),
            "mode": if filter.overlap { "overlap" } else { "onset" },
            "unit": "project_absolute_tick",
            "interval": "[from, to)",
        },
        "filters": filter.filter_json(),
        "counts": {
            "notes": notes_matched,
            "control_events": controls_matched,
            "program_changes": program_changes_total,
            "cc_events": cc_events_total,
            "pitch_bend_events": pb_events_total,
            "tempo_events": tempo_matched,
            "time_sig_events": timesig_matched,
            "details_total": total_details,
            "details_returned": returned_details.len(),
            "notes_unit": "matched stored notes (onset mode: start_tick in [from,to); overlap mode: includes notes crossing left boundary)",
            "control_unit": "raw automation events and program changes; note velocity filter does not apply to controls",
        },
        "stats": {
            "pitch": {
                "min": pitch_min,
                "max": pitch_max,
                "distinct": distinct_count,
                "distinct_count": distinct_count,
            },
            "velocity": {
                "min": velocity_min_actual,
                "max": velocity_max_actual,
                "mean": velocity_mean,
                "distinct": velocity_hist.iter().filter(|v| **v > 0).count(),
                "histogram": velocity_histogram,
                "histogram_unit": "counts per velocity 0..127",
            },
            "per_track": per_track_json,
            "by_track": per_track_json,
            "onset_peak": {
                "count": onset_peak_count,
                "max_onsets_same_tick": onset_peak_count,
                "first_tick": onset_peak_first,
                "tick": onset_peak_first,
                "unit": "onsets matching note filters grouped by start_tick",
            },
            "onsets_same_tick": {
                "peak_count": onset_peak_count,
                "first_tick": onset_peak_first,
                "first_position": onset_peak_first,
            },
            "cc": cc_json,
            "cc_by_controller": cc_json,
            "pitch_bend": pb_json,
            "pitch_bend_range": pb_json,
            "time_bins": bins.map(|bins| bins.iter().enumerate().map(|(i, b)| b.to_json(i)).collect::<Vec<_>>()),
        },
        "details": returned_details,
        "pagination": {
            "limit": opts.limit,
            "offset": opts.offset,
            "total": total_details,
            "returned": returned_details.len(),
            "truncated": truncated,
            "next_offset": next_offset,
            "omitted_by_limit": total_details.saturating_sub(returned_details.len() as u64),
        },
        "semantics": {
            "tick": "project absolute tick; interval is [from, to)",
            "gate": "raw note key duration in ticks (end_tick - start_tick); sustain pedal does not modify stored gate",
            "zero_length_notes": "included in onset mode when start_tick is in range; overlap mode includes zero-length notes whose start_tick is in range but excludes notes ending exactly at from",
            "pitch_velocity_bounds": "key_min/key_max and velocity_min/velocity_max are inclusive",
            "velocities": "notes: 1..127 (0 allowed if stored); controls report raw integer values (CC 0..127, Pitch Bend 0..16383) plus normalized 0..1",
            "control_state_cutoff": "control_state_at_from uses events with tick < from_tick (strictly before range start)",
            "raw_vs_curves": "details with origin=raw_event are stored automation events; control_state values with curve_sampled=true are interpolated automation curve samples, not raw events",
            "tracks": "tracks are referenced by UUID; port/channel are zero-based source channel numbers, global_channel = port * 16 + channel through effective routing",
        },
    });
    if let Some(state) = control_state {
        result["control_state_at_from"] = state;
    }
    if let Some(bin) = opts.bin_ticks {
        result["stats"]["time_bin_ticks"] = json!(bin);
    }
    Ok(result)
}

#[allow(clippy::too_many_arguments)]
fn process_note(
    model: &YinModel,
    track_mask: &[bool],
    filter: &QueryFilter,
    key: u8,
    n: &yinhe_types::Note,
    notes_matched: &mut u64,
    per_track: &mut [TrackCounts],
    pitch_min: &mut Option<u8>,
    pitch_max: &mut Option<u8>,
    distinct_pitch: &mut [bool; 128],
    velocity_hist: &mut [u64; 128],
    velocity_sum: &mut u64,
    onset_counts: &mut HashMap<u32, u64>,
    bins: &mut Option<Vec<BinAccum>>,
    bin_of: &dyn Fn(u32) -> Option<usize>,
    details: &mut Option<DetailCollector>,
) {
    let track_idx = n.track as usize;
    if track_idx >= model.tracks.len() || !track_mask.get(track_idx).copied().unwrap_or(false) {
        return;
    }
    if n.velocity < filter.velocity_min || n.velocity > filter.velocity_max {
        return;
    }
    if !note_matches_clip(&model.tracks[track_idx], filter.clip_id, n.start_tick) {
        return;
    }
    *notes_matched += 1;
    per_track[track_idx].notes += 1;
    *pitch_min = Some(pitch_min.map_or(key, |v| v.min(key)));
    *pitch_max = Some(pitch_max.map_or(key, |v| v.max(key)));
    distinct_pitch[key as usize] = true;
    velocity_hist[n.velocity as usize] += 1;
    *velocity_sum += u64::from(n.velocity);
    *onset_counts.entry(n.start_tick).or_default() += 1;
    if let Some(bins) = bins.as_mut() {
        if let Some(bidx) = bin_of(n.start_tick) {
            if let Some(bin) = bins.get_mut(bidx) {
                bin.notes += 1;
            }
        } else if filter.overlap && filter.from < filter.to && !bins.is_empty() {
            // 跨左边界持续音归入第一个分箱
            bins[0].notes += 1;
        }
    }
    if let Some(details) = details.as_mut() {
        let key_order = DetailKey {
            tick: n.start_tick,
            track: track_idx as u64,
            kind: EventKind::Note.sort_order(),
            target: u32::from(key),
            id: n.id,
            ordinal: n.end_tick,
        };
        details.push(
            key_order,
            note_detail(&model.tracks[track_idx], track_idx, key, n),
        );
    }
}

fn lane_written_value(lane: &AutomationLane, at_tick: u32) -> Option<WrittenValue> {
    let idx = lane.events.partition_point(|e| e.tick < at_tick);
    if idx == 0 {
        return None;
    }
    let ev = &lane.events[idx - 1];
    let mut value = ev.value;
    let mut curve_sampled = false;
    if !matches!(ev.shape, SegmentShape::Step)
        && let Some(next) = lane.events.get(idx)
        && next.tick > ev.tick
        && at_tick <= next.tick
    {
        let frac = (at_tick - ev.tick) as f32 / (next.tick - ev.tick) as f32;
        let f = ev.shape.interpolate(frac.clamp(0.0, 1.0));
        value = ev.value + (next.value - ev.value) * f;
        curve_sampled = at_tick > ev.tick;
    }
    Some(WrittenValue {
        value,
        raw_event_value: ev.value,
        tick: ev.tick,
        curve_sampled,
        shape: ev.shape,
    })
}

struct WrittenValue {
    value: f32,
    raw_event_value: f32,
    tick: u32,
    curve_sampled: bool,
    shape: SegmentShape,
}

fn gm_default_cc(cc: u8) -> Option<u8> {
    Some(match cc {
        0 | 1 | 6 | 32 | 38 | 64 | 75 | 79 | 93 | 120..=127 => 0,
        7 => 100,
        10 => 64,
        11 => 127,
        71 | 72 | 73 | 74 | 76 | 77 | 78 => 64,
        91 => 40,
        _ => return None,
    })
}

fn find_lane(
    track: &TrackData,
    predicate: impl Fn(&AutomationTarget) -> bool,
) -> Option<&AutomationLane> {
    track.automation_lanes.iter().find(|l| predicate(&l.target))
}

fn cc_state_entry(track: &TrackData, cc: u8, at_tick: u32) -> Value {
    let lane = find_lane(
        track,
        |t| matches!(t, AutomationTarget::CC { controller } if *controller == cc),
    );
    if let Some(lane) = lane
        && let Some(v) = lane_written_value(lane, at_tick)
    {
        let raw = util::raw_cc_value(v.value);
        return json!({
            "controller": cc,
            "value_raw": raw,
            "value": raw,
            "value_normalized": v.value,
            "raw_event_value_normalized": v.raw_event_value,
            "event_tick": v.tick,
            "source": if v.curve_sampled { "automation_curve_sample" } else { "written" },
            "written": !v.curve_sampled,
            "curve_sampled": v.curve_sampled,
            "shape": format!("{:?}", v.shape),
        });
    }
    match gm_default_cc(cc) {
        Some(raw) => json!({
            "controller": cc,
            "value_raw": raw,
            "value": raw,
            "value_normalized": f32::from(raw) / 127.0,
            "event_tick": Value::Null,
            "source": "default",
            "written": false,
            "curve_sampled": false,
        }),
        None => json!({
            "controller": cc,
            "value_raw": Value::Null,
            "value": Value::Null,
            "value_normalized": Value::Null,
            "event_tick": Value::Null,
            "source": "unknown",
            "written": false,
            "curve_sampled": false,
        }),
    }
}

fn control_state_at_from(
    model: &YinModel,
    filter: &QueryFilter,
    track_mask: &[bool],
    at_tick: u32,
) -> Value {
    let mut tracks = Vec::new();
    let mut watch_ccs: Vec<u8> = vec![0, 1, 6, 7, 10, 11, 32, 38, 64, 71, 72, 73, 74, 91, 93];
    if let Some(ccs) = &filter.cc {
        for c in ccs {
            if !watch_ccs.contains(c) {
                watch_ccs.push(*c);
            }
        }
    }
    watch_ccs.sort_unstable();
    watch_ccs.dedup();

    for (track_idx, track) in model.tracks.iter().enumerate() {
        if !track_mask.get(track_idx).copied().unwrap_or(false) {
            continue;
        }
        let global_ch = track.global_channel();

        let mut written_cc: BTreeMap<u8, Value> = BTreeMap::new();
        for lane in &track.automation_lanes {
            if let AutomationTarget::CC { controller } = &lane.target
                && let Some(v) = lane_written_value(lane, at_tick)
            {
                let raw = util::raw_cc_value(v.value);
                written_cc.insert(
                    *controller,
                    json!({
                        "controller": controller,
                        "value_raw": raw,
                        "value": raw,
                        "value_normalized": v.value,
                        "raw_event_value_normalized": v.raw_event_value,
                        "event_tick": v.tick,
                        "source": if v.curve_sampled { "automation_curve_sample" } else { "written" },
                        "written": !v.curve_sampled,
                        "curve_sampled": v.curve_sampled,
                        "shape": format!("{:?}", v.shape),
                    }),
                );
            }
        }
        let mut cc_map: serde_json::Map<String, Value> = serde_json::Map::new();
        for (cc, entry) in &written_cc {
            cc_map.insert(cc.to_string(), entry.clone());
        }
        for &cc in &watch_ccs {
            if !written_cc.contains_key(&cc) {
                cc_map.insert(cc.to_string(), cc_state_entry(track, cc, at_tick));
            }
        }
        let sustain_entry = written_cc
            .get(&64)
            .cloned()
            .unwrap_or_else(|| cc_state_entry(track, 64, at_tick));
        let sustain_raw = sustain_entry["value_raw"].as_u64().unwrap_or(0);
        let sustain_source = sustain_entry["source"].clone();

        // program change state
        let last_pc = track
            .program_change
            .iter()
            .rev()
            .find(|pc| pc.tick < at_tick);
        let program_state = if let Some(pc) = last_pc {
            json!({
                "program": pc.program,
                "bank_msb": if pc.bank_msb == 0xFF { Value::Null } else { json!(pc.bank_msb) },
                "bank_lsb": if pc.bank_lsb == 0xFF { Value::Null } else { json!(pc.bank_lsb) },
                "tick": pc.tick,
                "source": "written",
                "bank_source": if pc.bank_msb == 0xFF && pc.bank_lsb == 0xFF { "default" } else { "written" },
            })
        } else if let Some(inst) = model
            .channel_instruments
            .get(global_ch as usize)
            .and_then(|x| *x)
        {
            json!({
                "program": inst.program,
                "bank_msb": if inst.is_drum { Value::Null } else { json!(inst.bank_msb) },
                "bank_lsb": if inst.is_drum { Value::Null } else { json!(inst.bank_lsb) },
                "is_drum": inst.is_drum,
                "tick": 0,
                "source": "configured_default",
            })
        } else {
            json!({
                "program": 0,
                "bank_msb": 0,
                "bank_lsb": 0,
                "tick": Value::Null,
                "source": "default",
            })
        };

        // bank select state: combine CC0/32 lanes and folded PC bank values
        let bank_side = |cc: u8, folded: fn(&yinhe_types::PcEvent) -> u8| -> Value {
            let lane_tick = find_lane(
                track,
                |t| matches!(t, AutomationTarget::CC { controller } if *controller == cc),
            )
            .and_then(|lane| lane_written_value(lane, at_tick).map(|v| (v, lane)))
            .map(|(v, _)| v);
            let pc_folded = last_pc.and_then(|pc| {
                let val = folded(pc);
                (val != 0xFF).then_some((u32::from(val), pc.tick))
            });
            match (lane_tick, pc_folded) {
                (Some(v), Some((val, tick))) if tick >= v.tick => json!({
                    "value_raw": val,
                    "value_normalized": val as f32 / 127.0,
                    "tick": tick,
                    "source": "written_program_change_bank_select",
                }),
                (Some(v), _) => json!({
                    "value_raw": util::raw_cc_value(v.value),
                    "value_normalized": v.value,
                    "tick": v.tick,
                    "source": if v.curve_sampled { "automation_curve_sample" } else { "written" },
                    "curve_sampled": v.curve_sampled,
                }),
                (None, Some((val, tick))) => json!({
                    "value_raw": val,
                    "value_normalized": val as f32 / 127.0,
                    "tick": tick,
                    "source": "written_program_change_bank_select",
                }),
                (None, None) => json!({
                    "value_raw": 0,
                    "value_normalized": 0.0,
                    "tick": Value::Null,
                    "source": "default",
                }),
            }
        };

        // pitch bend
        let pb_lane = find_lane(track, |t| matches!(t, AutomationTarget::PitchBend));
        let pb_state = if let Some(lane) = pb_lane
            && let Some(v) = lane_written_value(lane, at_tick)
        {
            let raw = util::raw_pb_value(v.value);
            json!({
                "value_raw": raw,
                "value_normalized": v.value,
                "raw_event_value_normalized": v.raw_event_value,
                "event_tick": v.tick,
                "source": if v.curve_sampled { "automation_curve_sample" } else { "written" },
                "curve_sampled": v.curve_sampled,
            })
        } else {
            json!({
                "value_raw": 8192,
                "value_normalized": 8192.0 / 16383.0,
                "event_tick": Value::Null,
                "source": "default",
                "curve_sampled": false,
            })
        };

        let rpn_state = |parameter: u16| -> Value {
            let lane = find_lane(
                track,
                |t| matches!(t, AutomationTarget::Rpn { parameter: p } if *p == parameter),
            );
            if let Some(lane) = lane
                && let Some(v) = lane_written_value(lane, at_tick)
            {
                let raw = util::raw_rpn_value(v.value, parameter);
                let mut out = json!({
                    "parameter": parameter,
                    "value_raw": raw,
                    "value_normalized": v.value,
                    "raw_event_value_normalized": v.raw_event_value,
                    "event_tick": v.tick,
                    "source": if v.curve_sampled { "automation_curve_sample" } else { "written" },
                    "curve_sampled": v.curve_sampled,
                });
                decorate_rpn(&mut out, parameter, raw, v.value);
                out
            } else {
                let default_norm: f32 = match parameter {
                    0 => 256.0 / 16383.0,
                    1 => 8192.0 / 16383.0,
                    2 => 64.0 / 127.0,
                    _ => 0.0,
                };
                let raw = util::raw_rpn_value(default_norm, parameter);
                let mut out = json!({
                    "parameter": parameter,
                    "value_raw": raw,
                    "value_normalized": default_norm,
                    "event_tick": Value::Null,
                    "source": "default",
                    "curve_sampled": false,
                });
                decorate_rpn(&mut out, parameter, raw, default_norm);
                out
            }
        };

        let mut state = json!({
            "track": track.uuid,
            "uuid": track.uuid,
            "name": track.name,
            "track_index": track_idx,
            "kind": util::track_kind_str(track.kind),
            "port": track.port,
            "channel": track.channel,
            "source_channel": track.channel,
            "global_channel": global_ch,
            "route": {
                "port": track.port,
                "channel": track.channel,
                "global_channel": global_ch,
                "channel_prefix": track.channel_prefix,
            },
            "program_change": program_state,
            "program": program_state,
            "bank_select": {
                "msb": bank_side(0, |pc| pc.bank_msb),
                "lsb": bank_side(32, |pc| pc.bank_lsb),
            },
            "cc": cc_map,
            "controllers": cc_map,
            "sustain": {
                "controller": 64,
                "value_raw": sustain_raw,
                "value_normalized": f32::from(sustain_raw as u16) / 127.0,
                "down": sustain_raw >= 64,
                "source": if sustain_source.as_str().is_some_and(|s| s == "written") { "written" } else { "default" },
                "detail": sustain_entry,
            },
            "pedal": {
                "controller": 64,
                "down": sustain_raw >= 64,
                "value_raw": sustain_raw,
            },
            "pitch_bend": pb_state,
            "rpn": {
                "pitch_bend_sensitivity": rpn_state(0),
                "pitch_bend_range": rpn_state(0),
                "fine_tune": rpn_state(1),
                "coarse_tune": rpn_state(2),
            },
        });
        state["bank_selection"] = state["bank_select"].clone();
        tracks.push(state);
    }

    let tempo_state = if let Some(tempo_lane) = Some(&model.conductor.tempo) {
        if let Some(v) = lane_written_value(tempo_lane, at_tick) {
            json!({
                "bpm": v.value,
                "event_tick": v.tick,
                "source": if v.curve_sampled { "automation_curve_sample" } else { "written" },
                "curve_sampled": v.curve_sampled,
            })
        } else {
            json!({
                "bpm": model.meta.default_bpm,
                "event_tick": Value::Null,
                "source": "default",
                "curve_sampled": false,
            })
        }
    } else {
        json!({ "bpm": model.meta.default_bpm, "source": "unknown" })
    };

    json!({
        "at_tick": at_tick,
        "cutoff": "events with tick < at_tick only",
        "tempo": tempo_state,
        "tracks": tracks,
        "semantics": {
            "source_values": ["written", "automation_curve_sample", "configured_default", "default", "unknown"],
            "written": "last stored event strictly before at_tick (or interpolated automation curve sample marked curve_sampled=true)",
            "default": "no event before at_tick; value is MIDI/GM or project default",
            "unknown": "no known default or event available",
            "raw_vs_sample": "raw_event_value_normalized is the stored event; value_normalized may be a curve sample when curve_sampled=true",
        },
    })
}

fn decorate_rpn(out: &mut Value, parameter: u16, raw: u16, normalized: f32) {
    match parameter {
        0 => {
            let semis = f32::from(raw >> 7) + f32::from(raw & 0x7F) / 100.0;
            out["semitones"] = json!(semis);
            out["msb_semitones"] = json!(raw >> 7);
            out["lsb_cents"] = json!(raw & 0x7F);
        }
        1 => {
            out["fine_tune_cents"] = json!((normalized - 0.5) * 200.0);
        }
        2 => {
            out["coarse_tune_semitones"] = json!(normalized * 127.0 - 64.0);
        }
        _ => {}
    }
}

// =========================================================
// summary
// =========================================================

pub fn run_summary(loaded: &LoadedProject) -> CliResult<Value> {
    let model = &loaded.model;
    let end_tick = util::content_end_tick(model);
    let duration = util::duration_seconds(model, end_tick);
    let audio_end = model.audio_end_seconds();
    let duration_s = duration.max(audio_end);
    let ppq = model.meta.ppq;

    let mut raw_smf: Option<midi_scan::RawSmfStats> = None;
    if loaded.format == SourceFormat::Midi {
        raw_smf = Some(midi_scan::scan_smf_path(&loaded.path)?);
    }

    let mut track_rows = Vec::new();
    let mut port_map: BTreeMap<u8, (usize, usize)> = BTreeMap::new();
    let mut clip_total = 0usize;
    let mut audio_clip_total = 0usize;
    let mut automation_lanes_total = 0usize;
    let mut control_events_total = 0u64;
    let mut program_change_total = 0u64;
    let mut program_change_by_track = Vec::new();
    let mut unresolved_audio_refs = 0usize;
    for track in &model.tracks {
        for clip in &track.audio_clips {
            if !model.audio_sources.iter().any(|s| s.uuid == clip.source) {
                unresolved_audio_refs += 1;
            }
        }
    }
    let mut track_mute_count = 0usize;
    let mut track_solo_count = 0usize;
    let mut midi_track_count = 0usize;
    let mut audio_track_count = 0usize;
    let mut folder_track_count = 0usize;

    for (idx, t) in model.tracks.iter().enumerate() {
        let notes = model.track_note_count.get(idx).copied().unwrap_or(0);
        let lane_events: u64 = t
            .automation_lanes
            .iter()
            .map(|l| l.events.len() as u64)
            .sum();
        let pc_count = t.program_change.len() as u64;
        control_events_total += lane_events + pc_count;
        program_change_total += pc_count;
        automation_lanes_total += t.automation_lanes.len();
        clip_total += t.clips.len();
        audio_clip_total += t.audio_clips.len();
        if t.muted {
            track_mute_count += 1;
        }
        if t.soloed {
            track_solo_count += 1;
        }
        match t.kind {
            yinhe_core::TrackKind::Midi => midi_track_count += 1,
            yinhe_core::TrackKind::Audio => audio_track_count += 1,
            yinhe_core::TrackKind::Folder => folder_track_count += 1,
            yinhe_core::TrackKind::Master => {}
        }
        let entry = port_map.entry(t.port).or_insert((0, 0));
        entry.0 += 1;
        entry.1 += notes as usize;
        let lane_summaries: Vec<Value> = t
            .automation_lanes
            .iter()
            .map(|l| {
                json!({
                    "target": format!("{:?}", l.target),
                    "events": l.events.len(),
                })
            })
            .collect();
        let row = json!({
            "index": idx,
            "uuid": t.uuid,
            "name": t.name,
            "kind": util::track_kind_str(t.kind),
            "port": t.port,
            "channel": t.channel,
            "source_channel": t.channel,
            "global_channel": t.global_channel(),
            "channel_prefix": t.channel_prefix,
            "route": {
                "port": t.port,
                "channel": t.channel,
                "global_channel": t.global_channel(),
                "source_channel": t.channel,
                "midi_target_channel": t.midi_target_channel(),
                "audio_target_channel": t.audio_target_channel(),
                "channel_prefix": t.channel_prefix,
            },
            "muted": t.muted,
            "soloed": t.soloed,
            "folder_depth": t.folder_depth,
            "collapsed": t.collapsed,
            "notes": notes,
            "note_count": notes,
            "control_events": lane_events + pc_count,
            "automation_events": lane_events,
            "program_changes": pc_count,
            "automation_lanes": lane_summaries,
            "clips": t.clips.len(),
            "clip_count": t.clips.len(),
            "audio_clips": t.audio_clips.len(),
            "audio_clip_count": t.audio_clips.len(),
        });
        track_rows.push(row);
        program_change_by_track.push(json!({
            "track": t.uuid,
            "program_changes": pc_count,
        }));
    }

    let ports: Vec<Value> = port_map
        .iter()
        .map(|(port, (tracks, notes))| {
            json!({
                "port": port,
                "zero_based": true,
                "tracks": tracks,
                "notes": notes,
            })
        })
        .collect();

    let tempo_events = model.conductor.tempo.events.len();
    let time_sig_events = model.conductor.time_sig.len();
    let tempo_initial = model
        .conductor
        .tempo
        .events
        .first()
        .map(|e| e.value)
        .unwrap_or(model.meta.default_bpm);
    let tempo_min = model
        .conductor
        .tempo
        .events
        .iter()
        .map(|e| e.value)
        .filter(|v| *v > 0.0)
        .fold(f64::INFINITY, |a, b| a.min(f64::from(b)));
    let tempo_max = model
        .conductor
        .tempo
        .events
        .iter()
        .map(|e| e.value)
        .filter(|v| *v > 0.0)
        .fold(0.0f64, |a, b| a.max(f64::from(b)));

    // clip ownership stats (notes whose start falls in a clip vs outside)
    let mut notes_in_clips = 0u64;
    let mut notes_outside_clips = 0u64;
    let mut note_end_tick = 0u32;
    let mut zero_length_notes = 0u64;
    let mut audible_velocity_notes = 0u64;
    let mut playable_onsets = 0u64;
    let base_mask = vec![true; model.tracks.len()];
    let solo_any = any_solo(&model.tracks, &base_mask);
    let playable_mask: Vec<bool> = (0..model.tracks.len())
        .map(|i| is_track_playable(&model.tracks, i, solo_any))
        .collect();
    for bucket in model.notes.iter() {
        for n in bucket.iter() {
            note_end_tick = note_end_tick.max(n.end_tick);
            if n.end_tick <= n.start_tick {
                zero_length_notes += 1;
            }
            if n.velocity > 1 {
                audible_velocity_notes += 1;
            }
            if let Some(track) = model.tracks.get(n.track as usize) {
                let in_clip = track.clips.iter().any(|c| c.contains_tick(n.start_tick));
                if in_clip {
                    notes_in_clips += 1;
                } else {
                    notes_outside_clips += 1;
                }
                if playable_mask
                    .get(n.track as usize)
                    .copied()
                    .unwrap_or(false)
                    && n.velocity > 1
                    && model
                        .tempo_map
                        .playable_note_end(n.start_tick, n.end_tick)
                        .is_some()
                {
                    playable_onsets += 1;
                }
            }
        }
    }

    let raw_smf_json = raw_smf.as_ref().map(|s| s.to_json());
    let raw_positive = raw_smf.as_ref().map(|s| s.positive_note_on);
    let mut metric_definitions = serde_json::Map::new();
    metric_definitions.insert(
        "raw_smf_positive_note_on".into(),
        json!("原始 SMF 中力度 > 0 的 NoteOn 事件数；仅 .mid 源可扫描，.yin 源为未知(null)"),
    );
    metric_definitions.insert(
        "stored_notes".into(),
        json!("工程模型存储的音符数（含静音轨、零长度音、任意力度）"),
    );
    metric_definitions.insert(
        "playable_onsets".into(),
        json!("可播放 MIDI 轨（按 mute/solo 解析）上力度 > 1 且不在 0 BPM 剪切区的音符起音数；片段是时间区间元数据，不复制音符"),
    );
    metric_definitions.insert(
        "audible_velocity_notes".into(),
        json!("工程存储音符中力度 > 1 的数量（未按 mute/solo 过滤）"),
    );

    let mut warnings = loaded.warnings.clone();
    if loaded.format == SourceFormat::Yin {
        warnings.push("raw_smf_positive_note_on 对 .yin 源不可用，标记为 null；stored_notes 与 playable_onsets 可用".to_string());
    }

    Ok(json!({
        "source": loaded.load_json(),
        "load": {
            "method": loaded.load_json()["method"],
            "elapsed_ms": loaded.load_json()["elapsed_ms"],
            "full_load": true,
            "note": "首版完整加载；统计只扫描一次音符桶，不额外物化全曲音符副本",
        },
        "project": {
            "name": model.meta.name,
            "artist": model.meta.artist,
            "description": model.meta.description,
            "ppq": ppq,
            "end_tick": end_tick,
            "note_end_tick": note_end_tick,
            "duration_seconds": duration_s,
            "midi_duration_seconds": duration,
            "audio_end_seconds": audio_end,
            "default_bpm": model.meta.default_bpm,
            "default_time_sig": {
                "numerator": model.meta.default_time_sig.0,
                "denominator_power": model.meta.default_time_sig.1,
            },
            "tempo_event_count": tempo_events,
            "tempo_changes": tempo_events,
            "time_sig_event_count": time_sig_events,
            "time_sig_changes": time_sig_events,
            "tempo_initial_bpm": tempo_initial,
            "tempo_min_bpm": if tempo_min.is_finite() { json!(tempo_min) } else { Value::Null },
            "tempo_max_bpm": if tempo_max > 0.0 { json!(tempo_max) } else { Value::Null },
            "time_sig_events": model.conductor.time_sig.iter().map(|e| json!({
                "tick": e.tick,
                "numerator": e.numerator,
                "denominator_power": e.denominator,
            })).collect::<Vec<_>>(),
            "tempo_events": model.conductor.tempo.events.iter().map(|e| json!({
                "tick": e.tick,
                "bpm": e.value,
            })).collect::<Vec<_>>(),
            "key_sig_events": model.conductor.key_sig.len(),
            "marker_events": model.conductor.markers.len(),
            "lyric_events": model.conductor.lyrics.len(),
            "chord_events": model.conductor.chord.len(),
        },
        "overview": {
            "tracks": model.tracks.len(),
            "midi_tracks": midi_track_count,
            "audio_tracks": audio_track_count,
            "folder_tracks": folder_track_count,
            "muted_tracks": track_mute_count,
            "soloed_tracks": track_solo_count,
            "ports": ports.len(),
            "clips": clip_total,
            "audio_clips": audio_clip_total,
            "notes_in_clips": notes_in_clips,
            "notes_outside_clips": notes_outside_clips,
            "automation_lanes": automation_lanes_total,
            "program_changes": program_change_total,
            "audio_sources": model.audio_sources.len(),
            "sf_override_channels": loaded.sf.overrides.len(),
            "unresolved_audio_refs": unresolved_audio_refs,
        },
        "notes": {
            "raw_smf_positive_note_on": raw_positive,
            "stored_notes": model.note_count,
            "stored": model.note_count,
            "playable_onsets": playable_onsets,
            "audible_velocity_notes": audible_velocity_notes,
            "zero_length_notes": zero_length_notes,
            "note_end_tick": note_end_tick,
            "clip_expanded_onsets": model.note_count,
            "definitions": metric_definitions,
        },
        "control_events": {
            "total": control_events_total,
            "automation_events": control_events_total.saturating_sub(program_change_total),
            "program_changes": program_change_total,
            "by_track": program_change_by_track,
            "automation_lanes": automation_lanes_total,
        },
        "mapping": {
            "port_count": ports.len(),
            "channel_instrument_overrides": model.channel_instruments.iter().filter(|x| x.is_some()).count(),
            "synth_param_overrides": model.synth_params.iter().filter(|p| !p.is_default()).count(),
            "mute_solo_respected": false,
        },
        "tracks": track_rows,
        "ports": ports,
        "raw_smf": raw_smf_json,
        "warnings": warnings,
    }))
}
