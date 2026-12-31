//! 事件分发：tick 域逐事件派发（CC/NoteOn/NoteOff）到合成后端/插件/DSP。

use std::cmp::Reverse;

use crate::audio_model::{ChannelAudioEvent, SortedCC};
use yinhe_core::YinModel;
use yinhe_core::tick_order::resolve_tick_order;
use yinhe_mixer::PluginEvent;

use crate::audio_model::ActiveNote;
use crate::engine::AudioEngine;
use crate::onsets::Onset;

/// 把一个通道事件路由到当前 CPU 后端（字段级展开，避免 `&mut self` 与
/// dispatch 循环持有的 `cc_events`/模型音符不可变借用冲突）：
/// - yinhe `CpuSynth` 存在 → 转 `yinhe_synth::SynthEvent` 投递（按 sample 生效）；
/// - 否则 → xsynth `ChannelSet`。
///
/// 事件 sample 取 `segment_start_sample`（每段渲染前由 render 循环更新）。
macro_rules! route_cpu_event {
    ($engine:ident, $dense:expr, $event:expr) => {{
        {
            let sample = $engine.playback.segment_start_sample;
            let cs = &mut $engine.synth.cpu_synth;
            let dense = $dense;
            match $event {
                $crate::audio_model::AudioEvent::Channel(
                    ChannelAudioEvent::NoteOn { key, vel },
                ) => {
                    // CPU 路径沿用显式 NoteOff（与 xsynth 同语义）；end_sample 不自行到期。
                    cs.send_event(yinhe_synth::SynthEvent::NoteOn {
                        track: 0,
                        sample,
                        channel: dense as u8,
                        key,
                        velocity: vel,
                        end_sample: u64::MAX,
                    });
                }
                $crate::audio_model::AudioEvent::Channel(
                    ChannelAudioEvent::NoteOff { .. },
                ) => {
                    // yinhe CPU：NoteOn 带精确 `end_sample`（音符自身 end_tick）到期
                    // 自释（含 damper 快照），显式 NoteOff 不再投递——它是 FIFO 语义
                    // （释放该 key 最老未释放 voice），被 enforce 杀掉的 voice 会让
                    // 后续 NoteOff 错位释放下一个音符（听感上音符被逐个截短）。
                }
                other => {
                    // 所有 RPN/NRPN 在后端边界统一拆成标准 CC 序列，
                    // yinhe-synth 只消费 Raw CC。
                    let evs = $crate::synth_events::to_backend_control_events(&other);
                    for &ev in evs.as_slice() {
                        cs.send_event(yinhe_synth::SynthEvent::Control {
                            sample,
                            channel: dense as u8,
                            event: ev,
                        });
                    }
                }
            }
        }
    }};
}

/// 有序 tick 预取出的已可听 NoteOn。
#[derive(Clone, Copy)]
struct DrainedNote {
    id: u32,
    key: u8,
    velocity: u8,
    end_tick: u32,
}

/// 稀疏有序 tick 派发复用的临时缓冲（音频线程不逐 tick 重新分配）。
#[derive(Default)]
pub(crate) struct OrderedTickScratch {
    by_track: Vec<Vec<DrainedNote>>,
    aux_positions: Vec<Vec<usize>>,
    emitted: Vec<usize>,
    id_sorted: Vec<(u32, usize)>,
    present_flags: Vec<bool>,
    consumed: Vec<bool>,
    slot_indices: Vec<Option<usize>>,
    note_order: Vec<usize>,
    reordered: Vec<DrainedNote>,
    ccs: Vec<SortedCC>,
}

use super::{MidiMessages, event_to_midi, raw_cc};

impl AudioEngine {
    /// 纯 CPU、无控制事件、无 region 的整 span 音符派发快速路径。
    ///
    /// 旧路径按 tick 逐个事件调用 `dispatch_note_ons`，每个 tick 都重扫
    /// 128 个键的 `peek_merged`；这里把 span 内各键的下一音符作 k 路归并，
    /// 保持原来的 `(start_tick, key, 桶内顺序)`，直接投递到 CpuSynth 的
    /// 事件队列（sample 使用精确 tick 映射）。有不满足条件的片段返回 false，
    /// 调用方继续走通用 tick 循环。
    pub(super) fn try_dispatch_cpu_span(
        &mut self,
        block_start_sample: u64,
        block_end_sample: u64,
        end_exclusive: u32,
    ) -> bool {
        use std::cmp::Reverse;
        use std::collections::BinaryHeap;

        let Some(model) = self.playback.yin_model.clone() else {
            return false;
        };
        if !model.regions.is_empty() {
            return false;
        }
        if self.plugins.instruments.iter().any(|s| s.is_some()) {
            return false;
        }
        if self.playback.sysex_cursor < self.playback.sysex_events.len() {
            return false;
        }
        let min_tick = self.playback.current_tick;
        if let Some(cc) = self.playback.cc_events.get(self.playback.cc_cursor)
            && (cc.tick < end_exclusive || cc.tick <= min_tick)
        {
            return false;
        }
        let limit = self.synth.voice_budget.onset_limit().filter(|_| {
            !self.export.export_mode
                && self.export.freeze_capture.is_none()
                && !self.synth.cpu_synth.has_keyswitches()
        });
        if limit.is_some() {
            return false;
        }

        // 每轨路由在本 span 固定：先算一次 dense 表（含 mute 跳过），
        // 逐 NoteOn 只做一次 Vec 查表，避免 nested Option/track_channel/dense_for 重复查询。
        let track_count = self
            .playback
            .model
            .as_ref()
            .map_or(0, |m| m.track_channels.len())
            .max(self.playback.skip_track.len());
        let mut track_dense = std::mem::take(&mut self.playback.dispatch_track_dense);
        track_dense.clear();
        for track in 0..track_count {
            let dense = if self
                .playback
                .skip_track
                .get(track)
                .copied()
                .unwrap_or(false)
            {
                u32::MAX
            } else {
                self.playback
                    .model
                    .as_ref()
                    .and_then(|m| m.track_channel(track))
                    .map_or(u32::MAX, |ch| self.channel_layout.dense_for(ch as usize))
            };
            track_dense.push(dense);
        }

        let ignore_velocity = self.synth.ignore_velocity;
        let skip_playable = !model.tempo_map.skip_ranges.is_empty();
        let audible = |start: u32, end: u32, velocity: u8| -> Option<u32> {
            if velocity <= ignore_velocity {
                return None;
            }
            if skip_playable {
                model.tempo_map.playable_note_end(start, end)
            } else {
                Some(end.max(start.saturating_add(1)))
            }
        };
        let in_span = |tick: u32| tick < end_exclusive || tick <= min_tick;
        let mut heap: BinaryHeap<Reverse<(u32, u8)>> = BinaryHeap::new();
        for key_idx in 0..yinhe_types::KEY_COUNT {
            let key = key_idx as u8;
            let bucket = &model.notes[key_idx];
            loop {
                let cursor = self.playback.note_cursor[key_idx].raw;
                let Some((norm, note_ref)) = bucket.peek(cursor) else {
                    break;
                };
                let note = *note_ref;
                if !in_span(note.start_tick) {
                    break;
                }
                self.playback.note_cursor[key_idx].raw = norm;
                if audible(note.start_tick, note.end_tick, note.velocity).is_none() {
                    bucket.advance(&mut self.playback.note_cursor[key_idx].raw);
                    continue;
                }
                heap.push(Reverse((note.start_tick, key)));
                break;
            }
        }

        self.playback.segment_start_sample = block_start_sample;
        let max_sample = block_end_sample.saturating_sub(1);
        while let Some(Reverse((tick, key))) = heap.pop() {
            let bucket = &model.notes[key as usize];
            // 一次堆弹出内 start_tick 相同：sample 换算只做一次；end_tick
            // 连续相同时同理记忆最近一次换算。
            let tick_sample = self
                .tick_to_sample(tick)
                .clamp(block_start_sample, max_sample);
            let mut last_end: Option<(u32, u64)> = None;
            loop {
                let cursor = self.playback.note_cursor[key as usize].raw;
                let Some((norm, note_ref)) = bucket.peek(cursor) else {
                    break;
                };
                let note = *note_ref;
                if note.start_tick > tick {
                    break;
                }
                self.playback.note_cursor[key as usize].raw = norm;
                bucket.advance(&mut self.playback.note_cursor[key as usize].raw);
                let Some(end_tick) = audible(note.start_tick, note.end_tick, note.velocity) else {
                    continue;
                };
                let track = note.track as usize;
                let dense = track_dense.get(track).copied().unwrap_or(u32::MAX);
                if dense == u32::MAX {
                    continue;
                }
                if last_end.is_none_or(|(t, _)| t != end_tick) {
                    last_end = Some((end_tick, self.tick_to_sample(end_tick)));
                }
                let end_sample = last_end.map_or(0, |(_, sample)| sample);
                let sample = if note.start_tick == tick {
                    tick_sample
                } else {
                    self.tick_to_sample(note.start_tick)
                        .clamp(block_start_sample, max_sample)
                };
                // 本 span 内就结束的音符不会跨越到后续块，不进入块间
                // active_notes 记账（原实现先 push 后在函数末尾全部 pop）。
                let keep_active = end_tick >= end_exclusive;
                self.send_cpu_note_event_resolved(
                    key,
                    note.velocity,
                    track as u16,
                    dense,
                    end_tick,
                    end_sample,
                    sample,
                    keep_active,
                );
            }
            // 当前键在本 tick 的音符已消费完；预取下一颗可听音符（同一 span 内）。
            loop {
                let cursor = self.playback.note_cursor[key as usize].raw;
                let Some((norm, note_ref)) = bucket.peek(cursor) else {
                    break;
                };
                let note = *note_ref;
                if !in_span(note.start_tick) {
                    break;
                }
                self.playback.note_cursor[key as usize].raw = norm;
                if audible(note.start_tick, note.end_tick, note.velocity).is_none() {
                    bucket.advance(&mut self.playback.note_cursor[key as usize].raw);
                    continue;
                }
                heap.push(Reverse((note.start_tick, key)));
                break;
            }
        }
        self.playback.dispatch_track_dense = track_dense;

        // 纯 CPU 音符的 NoteOff 在合成器里由 end_sample 触发；这里只维护
        // active_notes 记账，供块间 mute/seek/pause 使用。
        let ended_before = end_exclusive;
        if self
            .playback
            .active_notes
            .peek()
            .is_some_and(|Reverse(an)| an.end_tick < ended_before)
        {
            // 清理成本随本 span 实际结束数 k 而变：逐项 pop 为 O(k·log V)，
            // 一次过滤+堆化为 O(V)。先逐项 pop，当累计 pop 成本
            // （约 2·log2(V)/次）接近一次 O(V) 扫描仍未清理完时切换批量过滤；
            // 只结束少数音符时不付全堆扫描，同刻海量结束时仍走批量路径。
            // 两种路径结果相同（只保留 end_tick ≥ ended_before）。
            let heap_len = self.playback.active_notes.len();
            let log2 = (usize::BITS - heap_len.leading_zeros()) as usize;
            let mut popped = 0usize;
            while popped.saturating_mul(log2).saturating_mul(2) < heap_len
                && self
                    .playback
                    .active_notes
                    .peek()
                    .is_some_and(|Reverse(an)| an.end_tick < ended_before)
            {
                self.playback.active_notes.pop();
                popped += 1;
            }
            if self
                .playback
                .active_notes
                .peek()
                .is_some_and(|Reverse(an)| an.end_tick < ended_before)
            {
                let heap = std::mem::take(&mut self.playback.active_notes);
                let mut kept = heap.into_vec();
                kept.retain(|Reverse(an)| an.end_tick >= ended_before);
                self.playback.active_notes = BinaryHeap::from(kept);
            }
        }
        true
    }

    /// 合并了原来 `next_event_sample`、`dispatch_cc_until`、`dispatch_notes_at`
    /// 三个函数的职责，KEY_COUNT 桶只扫描一次。所有比较都在 tick 域，无需转换。
    ///
    pub(crate) fn dispatch_and_find_next(&mut self, tick: u32, block_end_tick: u32) -> Option<u32> {
        if self
            .playback
            .model
            .as_ref()
            .is_some_and(|m| m.interleave_ticks.binary_search(&tick).is_ok())
        {
            return self.dispatch_ordered_interleave_tick(tick, block_end_tick);
        }
        let mut next = self.dispatch_cc_until(tick, block_end_tick);
        if let Some(sx_tick) = self.dispatch_sysex_until(tick, block_end_tick) {
            next = Some(next.map_or(sx_tick, |t| t.min(sx_tick)));
        }
        if self.dispatch_note_ons(tick, block_end_tick, &mut next) {
            self.dispatch_note_offs(tick, block_end_tick, &mut next);
        }
        next
    }

    /// 单条控制事件派发（VST3/CLAP 插件、内置 DSP、CPU 后端共用同一路径）。
    fn dispatch_single_cc(&mut self, cc: SortedCC) {
        if let Some(pp) = cc.plugin_param {
            // 插件参数自动化 → 按 uid 精确投给对应乐器实例（定向，不广播）。
            let dense = self.channel_layout.dense_for(pp.channel as usize);
            if dense != u32::MAX {
                let time = self
                    .tick_to_sample(cc.tick)
                    .saturating_sub(self.block_start_sample) as u32;
                if let Some(Some(src)) = self.plugins.instruments.get_mut(dense as usize)
                    && let Some(p) = src.chain.iter_mut().find(|p| p.slot_id == pp.uid)
                {
                    p.params.push(PluginEvent::ParamValue {
                        time,
                        param_id: pp.param_id,
                        value: f64::from(pp.value),
                    });
                }
            }
            return;
        }
        // 内置音源的通道处理段（CC7/10/11 与 CC121 重置）；挂插件乐器的通道跳过。
        if let Some((cc_num, cc_value)) = raw_cc(&cc.event) {
            let dense = self.channel_layout.dense_for(cc.channel as usize);
            if dense != u32::MAX
                && (dense as usize) < self.channel_layout.midi_compacted() as usize
                && self
                    .plugins
                    .instruments
                    .get(dense as usize)
                    .is_none_or(|s| s.is_none())
                && (yinhe_dsp::cc::DSP_CHANNEL_CCS.contains(&cc_num) || cc_num == 121)
                && let Some(chain) = self.mix.channel_dsp.get_mut(dense as usize)
            {
                if cc_num == 121 {
                    chain.reset_controllers();
                } else {
                    chain.apply_cc(cc_num, cc_value);
                }
                self.playback
                    .dispatched_skip
                    .mark(&cc.event, cc.channel as usize);
            }
        }
        if let Some(dense) = self.channel_plugin_dense(cc.channel as u8) {
            // 该 MIDI 通道挂了插件 → CC/PB/RPN/PC 转原始 MIDI 字节喂实例。
            let time = self
                .tick_to_sample(cc.tick)
                .saturating_sub(self.block_start_sample) as u32;
            let mut midi = MidiMessages::default();
            event_to_midi(&cc.event, cc.channel as u8, &mut midi);
            if !midi.is_empty()
                && let Some(Some(slot)) = self.plugins.instruments.get_mut(dense)
            {
                for data in midi.as_slice() {
                    slot.events.push(PluginEvent::Midi { time, data: *data });
                }
                self.playback
                    .dispatched_skip
                    .mark(&cc.event, cc.channel as usize);
            }
        } else {
            let dense = self.channel_layout.dense_for(cc.channel as usize);
            if dense != u32::MAX {
                route_cpu_event!(self, dense, cc.event);
                self.playback
                    .dispatched_skip
                    .mark(&cc.event, cc.channel as usize);
            }
        }
    }

    /// 稀疏同 tick 秩序 tick 的派发：控制事件按 `order_rank` 排，两侧按
    /// `notes_before` 把该轨 NoteOn 穿插到控制事件之间；其余 tick 走原路径。
    fn dispatch_ordered_interleave_tick(&mut self, tick: u32, block_end_tick: u32) -> Option<u32> {
        use crate::audio_model::ordered_reps;
        let model = self.playback.yin_model.clone();
        let model = model?;
        let mut next: Option<u32> = None;
        let mut scratch = std::mem::take(&mut self.playback.order_scratch);

        // 1) 控制事件：先消费 tick 之前的残留，再处理当前 tick。
        let seg_start = self.playback.cc_cursor;
        let seg_end = self
            .playback
            .cc_events
            .partition_point(|cc| cc.tick <= tick);
        if seg_end > seg_start {
            let tick_start = seg_start
                + self.playback.cc_events[seg_start..seg_end].partition_point(|cc| cc.tick < tick);
            let skip_track = &self.playback.skip_track;
            let am_lane_skip = &self.playback.am_lane_skip;
            let filter = |cc: &SortedCC| {
                let track_skipped = skip_track.get(cc.track as usize).copied().unwrap_or(false);
                let lane_skipped = am_lane_skip
                    .get(cc.track as usize)
                    .and_then(|v| v.get(cc.lane as usize))
                    .copied()
                    .unwrap_or(false);
                !track_skipped && !lane_skipped
            };
            let earlier_reps = if tick_start > seg_start {
                ordered_reps(&self.playback.cc_events[seg_start..tick_start], filter)
            } else {
                Vec::new()
            };
            let ordered_reps = ordered_reps(&self.playback.cc_events[tick_start..seg_end], filter);
            scratch.ccs.clear();
            scratch.ccs.extend(
                ordered_reps
                    .iter()
                    .map(|&i| self.playback.cc_events[tick_start + i]),
            );
            self.playback.cc_cursor = seg_end;
            for &i in &earlier_reps {
                let cc = self.playback.cc_events[seg_start + i];
                self.dispatch_single_cc(cc);
            }

            // 2) 取出当前 tick 的全部可听 NoteOn（按 key 升序、每轨各自保序）。
            let track_count = model.tracks.len();
            scratch.by_track.resize_with(track_count, Vec::new);
            scratch.by_track.truncate(track_count);
            scratch.aux_positions.resize_with(track_count, Vec::new);
            scratch.aux_positions.truncate(track_count);
            for t in 0..track_count {
                scratch.by_track[t].clear();
                scratch.aux_positions[t].clear();
            }
            self.drain_notes_at_tick(
                &model,
                tick,
                block_end_tick,
                &mut next,
                &mut scratch.by_track,
            );

            // 对每个有稀疏记录的轨，按 note id 解析实际归属顺序；无身份记录
            // 的旧格式退化为按数量夹紧。
            for ti in 0..track_count {
                let Some(order) = model.tracks[ti].tick_order_at(tick) else {
                    continue;
                };
                let notes_len = scratch.by_track[ti].len();
                let mut ordered_ids = None;
                scratch.present_flags.clear();
                if !order.notes.is_empty() {
                    scratch.present_flags.resize(order.notes.len(), false);
                    scratch.id_sorted.clear();
                    for (idx, n) in scratch.by_track[ti].iter().enumerate() {
                        scratch.id_sorted.push((n.id, idx));
                    }
                    scratch.id_sorted.sort_unstable_by_key(|&(id, _)| id);
                    scratch.consumed.clear();
                    scratch.consumed.resize(notes_len, false);
                    scratch.slot_indices.clear();
                    scratch.slot_indices.resize(order.notes.len(), None);
                    for (slot, &id) in order.notes.iter().enumerate() {
                        if id == 0 {
                            continue;
                        }
                        if let Ok(pos) = scratch.id_sorted.binary_search_by_key(&id, |&(id, _)| id)
                        {
                            let local_idx = scratch.id_sorted[pos].1;
                            if !scratch.consumed[local_idx] {
                                scratch.consumed[local_idx] = true;
                                scratch.present_flags[slot] = true;
                                scratch.slot_indices[slot] = Some(local_idx);
                            }
                        }
                    }
                    let layout = resolve_tick_order(order, &scratch.present_flags, notes_len);
                    if layout.ordered_note_ids.is_some() {
                        scratch.note_order.clear();
                        for local in scratch.slot_indices.iter().flatten() {
                            scratch.note_order.push(*local);
                        }
                        for (idx, &used) in scratch.consumed.iter().enumerate() {
                            if !used {
                                scratch.note_order.push(idx);
                            }
                        }
                        scratch.reordered.clear();
                        for &idx in &scratch.note_order {
                            scratch.reordered.push(scratch.by_track[ti][idx]);
                        }
                        scratch.by_track[ti].clear();
                        scratch.by_track[ti].extend_from_slice(&scratch.reordered);
                        scratch.aux_positions[ti].clear();
                        scratch.aux_positions[ti].extend_from_slice(&layout.aux_notes_before);
                        ordered_ids = Some(());
                    }
                }
                if ordered_ids.is_none() {
                    let layout = resolve_tick_order(order, &scratch.present_flags, notes_len);
                    scratch.aux_positions[ti].clear();
                    scratch.aux_positions[ti].extend_from_slice(&layout.aux_notes_before);
                }
            }

            let limit = self.synth.voice_budget.onset_limit().filter(|_| {
                !self.export.export_mode
                    && self.export.freeze_capture.is_none()
                    && !self.synth.cpu_synth.has_keyswitches()
            });
            if let Some(limit) = limit {
                // 复音预算受限：先全局挑选保留的 Onset（保持原序列号），
                // 再按控制事件顺序把选中的 NoteOn 插回对应 PC/CC 之间。
                // 不能等所有 PC 派发后才统一 start，否则交错音符都会用
                // 最终 Program 起音。
                scratch.emitted.clear();
                scratch.emitted.resize(track_count, 0);
                // Pass A：按遍历顺序压入所有 CPU 候选（不派发控制/插件）。
                for cc_idx in 0..scratch.ccs.len() {
                    let cc = scratch.ccs[cc_idx];
                    let ti = cc.track as usize;
                    if ti < track_count
                        && cc.order_rank > 0
                        && let Some(&target) =
                            scratch.aux_positions[ti].get((cc.order_rank - 1) as usize)
                    {
                        let target = target.min(scratch.by_track[ti].len());
                        while scratch.emitted[ti] < target {
                            let n = scratch.by_track[ti][scratch.emitted[ti]];
                            scratch.emitted[ti] += 1;
                            if let Some(onset) =
                                self.resolve_cpu_onset(n.key, n.velocity, n.end_tick, ti)
                            {
                                self.synth.onsets.push(onset, limit);
                            }
                        }
                    }
                }
                for ti in 0..track_count {
                    while scratch.emitted[ti] < scratch.by_track[ti].len() {
                        let n = scratch.by_track[ti][scratch.emitted[ti]];
                        scratch.emitted[ti] += 1;
                        if let Some(onset) =
                            self.resolve_cpu_onset(n.key, n.velocity, n.end_tick, ti)
                        {
                            self.synth.onsets.push(onset, limit);
                        }
                    }
                }
                let selected = self.synth.onsets.take_selected_serials(limit);
                let mut selected_pos = 0usize;
                let mut cpu_serial = 0usize;
                scratch.emitted.clear();
                scratch.emitted.resize(track_count, 0);

                // Pass B：按原顺序交错派发选中的 NoteOn、插件音符与控制事件。
                for cc_idx in 0..scratch.ccs.len() {
                    let cc = scratch.ccs[cc_idx];
                    let ti = cc.track as usize;
                    if ti < track_count
                        && cc.order_rank > 0
                        && let Some(&target) =
                            scratch.aux_positions[ti].get((cc.order_rank - 1) as usize)
                    {
                        let target = target.min(scratch.by_track[ti].len());
                        while scratch.emitted[ti] < target {
                            let n = scratch.by_track[ti][scratch.emitted[ti]];
                            scratch.emitted[ti] += 1;
                            if let Some(onset) =
                                self.resolve_cpu_onset(n.key, n.velocity, n.end_tick, ti)
                            {
                                let serial = cpu_serial;
                                cpu_serial += 1;
                                if selected.get(selected_pos) == Some(&serial) {
                                    selected_pos += 1;
                                    self.start_cpu_note(onset);
                                }
                            } else {
                                self.dispatch_note_instance(
                                    tick, n.key, n.velocity, n.end_tick, ti, None,
                                );
                            }
                        }
                    }
                    self.dispatch_single_cc(cc);
                }
                for ti in 0..track_count {
                    while scratch.emitted[ti] < scratch.by_track[ti].len() {
                        let n = scratch.by_track[ti][scratch.emitted[ti]];
                        scratch.emitted[ti] += 1;
                        if let Some(onset) =
                            self.resolve_cpu_onset(n.key, n.velocity, n.end_tick, ti)
                        {
                            let serial = cpu_serial;
                            cpu_serial += 1;
                            if selected.get(selected_pos) == Some(&serial) {
                                selected_pos += 1;
                                self.start_cpu_note(onset);
                            }
                        } else {
                            self.dispatch_note_instance(
                                tick, n.key, n.velocity, n.end_tick, ti, None,
                            );
                        }
                    }
                }
            } else {
                scratch.emitted.clear();
                scratch.emitted.resize(track_count, 0);
                for cc_idx in 0..scratch.ccs.len() {
                    let cc = scratch.ccs[cc_idx];
                    let ti = cc.track as usize;
                    if ti < track_count
                        && cc.order_rank > 0
                        && let Some(&target) =
                            scratch.aux_positions[ti].get((cc.order_rank - 1) as usize)
                    {
                        let target = target.min(scratch.by_track[ti].len());
                        while scratch.emitted[ti] < target {
                            let n = scratch.by_track[ti][scratch.emitted[ti]];
                            scratch.emitted[ti] += 1;
                            self.dispatch_note_instance(
                                tick, n.key, n.velocity, n.end_tick, ti, None,
                            );
                        }
                    }
                    self.dispatch_single_cc(cc);
                }
                // 全部控制之后：剩余 NoteOn 按轨号升序（每轨内保持解析后的归属顺序）。
                for ti in 0..track_count {
                    while scratch.emitted[ti] < scratch.by_track[ti].len() {
                        let n = scratch.by_track[ti][scratch.emitted[ti]];
                        scratch.emitted[ti] += 1;
                        self.dispatch_note_instance(tick, n.key, n.velocity, n.end_tick, ti, None);
                    }
                }
            }
            let rejected = self.synth.onsets.take_rejected();
            if rejected > 0 {
                self.synth.cpu_synth.add_rejected_onsets(rejected);
            }
        }
        self.playback.order_scratch = scratch;

        // 3) SysEx（如该 tick 也有）；4) NoteOff 与下一块边界。
        if let Some(sx_tick) = self.dispatch_sysex_until(tick, block_end_tick) {
            next = Some(next.map_or(sx_tick, |t| t.min(sx_tick)));
        }
        self.dispatch_note_offs(tick, block_end_tick, &mut next);
        if self.playback.cc_cursor < self.playback.cc_events.len() {
            let cc_tick = self.playback.cc_events[self.playback.cc_cursor].tick;
            if cc_tick < block_end_tick {
                next = Some(next.map_or(cc_tick, |t| t.min(cc_tick)));
            }
        }
        next
    }

    /// 测试用：检查稀疏有序 tick 临时缓冲是否复用（地址/容量不随 tick 重分配）。
    #[cfg(test)]
    pub(crate) fn debug_order_scratch_signature(&self) -> (usize, usize, usize, usize, usize) {
        let s = &self.playback.order_scratch;
        (
            s.ccs.as_ptr() as usize,
            s.by_track.iter().map(Vec::capacity).sum(),
            s.aux_positions.iter().map(Vec::capacity).sum(),
            s.emitted.capacity(),
            s.id_sorted.capacity(),
        )
    }

    /// 取出当前 tick 的可听 NoteOn（不立即派发），保持每 key 升序与原有
    /// 游标/下一边界推进；返回结果按轨道分组供秩序穿插。
    fn drain_notes_at_tick(
        &mut self,
        model: &YinModel,
        tick: u32,
        block_end_tick: u32,
        next: &mut Option<u32>,
        by_track: &mut [Vec<DrainedNote>],
    ) {
        for key in 0..yinhe_types::KEY_COUNT {
            let mut cursor = std::mem::take(&mut self.playback.note_cursor[key]);
            while let Some((note, side)) = crate::playback_cursor::peek_merged(
                model,
                key as u8,
                &mut cursor,
                tick,
                block_end_tick,
            ) {
                let audible =
                    crate::prepare_model::audible_end(model, &note, self.synth.ignore_velocity);
                if note.start_tick > tick {
                    if audible.is_none() {
                        if note.start_tick >= block_end_tick {
                            break;
                        }
                        crate::playback_cursor::advance_merged(model, key as u8, &mut cursor, side);
                        continue;
                    }
                    if note.start_tick < block_end_tick {
                        *next = Some((*next).map_or(note.start_tick, |t| t.min(note.start_tick)));
                    }
                    break;
                }
                let Some(end_tick) = audible else {
                    crate::playback_cursor::advance_merged(model, key as u8, &mut cursor, side);
                    continue;
                };
                let track = note.track as usize;
                if self
                    .playback
                    .model
                    .as_ref()
                    .and_then(|m| m.track_channel(track))
                    .is_none()
                {
                    crate::playback_cursor::advance_merged(model, key as u8, &mut cursor, side);
                    continue;
                }
                if track < by_track.len() {
                    by_track[track].push(DrainedNote {
                        id: note.id,
                        key: key as u8,
                        velocity: note.velocity,
                        end_tick,
                    });
                }
                crate::playback_cursor::advance_merged(model, key as u8, &mut cursor, side);
            }
            self.playback.note_cursor[key] = cursor;
        }
    }

    /// 派发单个已取出的 NoteOn（与 `dispatch_note_ons` 同路由/插件/onset 语义）。
    /// 解析一个可听音符是否落在无插件乐器的内置 CPU 通道；是则返回待
    /// 派发 Onset，插件/静音/无效轨道返回 None。供复音预算受限的有序
    /// tick 两阶段派发复用，保证与 `dispatch_note_instance` 同判定。
    fn resolve_cpu_onset(
        &self,
        key: u8,
        velocity: u8,
        end_tick: u32,
        track: usize,
    ) -> Option<Onset> {
        let ch = self
            .playback
            .model
            .as_ref()
            .and_then(|m| m.track_channel(track))?;
        if self
            .playback
            .skip_track
            .get(track)
            .copied()
            .unwrap_or(false)
        {
            return None;
        }
        let dense = self.channel_layout.dense_for(ch as usize);
        if dense == u32::MAX {
            return None;
        }
        let own_lc_dense = self.channel_layout.track_lc_dense(track);
        let plugin_dense = if own_lc_dense != u32::MAX {
            own_lc_dense
        } else {
            dense
        };
        if self
            .plugins
            .instruments
            .get(plugin_dense as usize)
            .is_some_and(|s| s.is_some())
        {
            return None;
        }
        Some(Onset::new(velocity, end_tick, key, dense, track as u16))
    }

    fn dispatch_note_instance(
        &mut self,
        start_tick: u32,
        key: u8,
        velocity: u8,
        end_tick: u32,
        track: usize,
        limit: Option<usize>,
    ) {
        let Some(ch) = self
            .playback
            .model
            .as_ref()
            .and_then(|m| m.track_channel(track))
        else {
            return;
        };
        if self
            .playback
            .skip_track
            .get(track)
            .copied()
            .unwrap_or(false)
        {
            return;
        }
        let dense = self.channel_layout.dense_for(ch as usize);
        if dense == u32::MAX {
            return;
        }
        let own_lc_dense = self.channel_layout.track_lc_dense(track);
        let plugin_dense = if own_lc_dense != u32::MAX {
            own_lc_dense
        } else {
            dense
        };
        let has_plugin = self
            .plugins
            .instruments
            .get(plugin_dense as usize)
            .is_some_and(|s| s.is_some());
        if has_plugin {
            let time = self
                .tick_to_sample(start_tick)
                .saturating_sub(self.block_start_sample) as u32;
            let clap_ch = ch & 0x0F;
            if let Some(Some(slot)) = self.plugins.instruments.get_mut(plugin_dense as usize) {
                slot.events.push(PluginEvent::NoteOn {
                    time,
                    channel: clap_ch,
                    key,
                    velocity: velocity as f64 / 127.0,
                });
                self.playback.active_notes.push(Reverse(ActiveNote {
                    key,
                    dense: plugin_dense,
                    clap_channel: clap_ch,
                    is_instrument: true,
                    end_tick,
                    track: track as u16,
                }));
            }
        } else {
            let note = Onset::new(velocity, end_tick, key, dense, track as u16);
            if let Some(limit) = limit {
                self.synth.onsets.push(note, limit);
            } else {
                self.start_cpu_note(note);
            }
        }
    }

    /// 按 tick 顺序消费 `<current` 段内游标处的 SysEx（`tick <= tick`），返回下一个
    /// `< block_end_tick` 的 SysEx tick 作为分段边界。无 SysEx 的工程直接 O(1) 返回。
    fn dispatch_sysex_until(&mut self, tick: u32, block_end_tick: u32) -> Option<u32> {
        if self.playback.sysex_events.is_empty() {
            return None;
        }
        let seg_start = self.playback.sysex_cursor;
        let seg_end = self
            .playback
            .sysex_events
            .partition_point(|e| e.tick <= tick);
        for i in seg_start..seg_end {
            let (track, port) = {
                let e = &self.playback.sysex_events[i];
                (e.track, e.port)
            };
            if self
                .playback
                .skip_track
                .get(usize::from(track))
                .copied()
                .unwrap_or(false)
            {
                continue;
            }
            let sample = self.playback.segment_start_sample;
            let status = self.playback.sysex_events[i].status;
            let effects = self.playback.device_state.handle_sysex_event(
                port,
                status,
                &self.playback.sysex_events[i].data,
            );
            self.apply_device_effects(effects, sample);
        }
        self.playback.sysex_cursor = seg_end;
        if self.playback.sysex_cursor < self.playback.sysex_events.len() {
            let next_tick = self.playback.sysex_events[self.playback.sysex_cursor].tick;
            if next_tick < block_end_tick {
                return Some(next_tick);
            }
        }
        None
    }

    /// CC / 插件参数事件：聚合后按轨道与 lane 旁通过滤，返回下一个 CC 边界。
    fn dispatch_cc_until(&mut self, tick: u32, block_end_tick: u32) -> Option<u32> {
        let mut next: Option<u32> = None;
        // ── CC 事件 ──
        // 本段包含全部 tick' <= tick 的待处理事件（cursor 之后的全在此段）。
        // 先过滤（mute 轨 / AM M/S 旁通 lane），保持原始顺序逐条派发：
        // 同 tick 多次写入不得取 max 或去重替代控制器顺序。
        let seg_start = self.playback.cc_cursor;
        let seg_end = self
            .playback
            .cc_events
            .partition_point(|cc| cc.tick <= tick);
        if seg_end > seg_start {
            let reps = {
                let events = &self.playback.cc_events[seg_start..seg_end];
                let skip_track = &self.playback.skip_track;
                let am_lane_skip = &self.playback.am_lane_skip;
                crate::audio_model::ordered_reps(events, |cc| {
                    let track_skipped = skip_track.get(cc.track as usize).copied().unwrap_or(false);
                    let lane_skipped = am_lane_skip
                        .get(cc.track as usize)
                        .and_then(|v| v.get(cc.lane as usize))
                        .copied()
                        .unwrap_or(false);
                    !track_skipped && !lane_skipped
                })
            };
            for &i in &reps {
                self.dispatch_single_cc(self.playback.cc_events[seg_start + i]);
            }
            self.playback.cc_cursor = seg_end;
        }
        if self.playback.cc_cursor < self.playback.cc_events.len() {
            let cc_tick = self.playback.cc_events[self.playback.cc_cursor].tick;
            if cc_tick < block_end_tick {
                next = Some(next.map_or(cc_tick, |t| t.min(cc_tick)));
            }
        }

        next
    }

    /// NoteOn 派发 + 扫描每 key 桶的下一个可听边界；`false` = 模型未加载。
    fn dispatch_note_ons(
        &mut self,
        tick: u32,
        block_end_tick: u32,
        next: &mut Option<u32>,
    ) -> bool {
        // ── NoteOn + 找下一个 NoteOn 边界（单次 KEY_COUNT 桶扫描）──
        // 直接读模型桶：游标单调前进，整曲每个音符只碰一次；力度阈值与
        // 0 BPM 剪切在这里逐音符现算，不再维护 `audible_notes` 副本。
        let Some(model) = self.playback.yin_model.clone() else {
            return false;
        };
        let limit = self.synth.voice_budget.onset_limit().filter(|_| {
            !self.export.export_mode
                && self.export.freeze_capture.is_none()
                && !self.synth.cpu_synth.has_keyswitches()
        });
        for key in 0..yinhe_types::KEY_COUNT {
            let mut cursor = std::mem::take(&mut self.playback.note_cursor[key]);

            while let Some((note, side)) = crate::playback_cursor::peek_merged(
                &*model,
                key as u8,
                &mut cursor,
                tick,
                block_end_tick,
            ) {
                // 先做可听性判断：被力度阈值过滤的音符不是事件边界，
                // 否则每个哑音都会多触发一次 dispatch（每次都要扫 256 个 key）。
                let audible =
                    crate::prepare_model::audible_end(&model, &note, self.synth.ignore_velocity);
                if note.start_tick > tick {
                    if audible.is_none() {
                        // 哑音不是边界：本块内直接越过；到块尾就停，
                        // 留给下一块继续（避免一次调用一路扫到曲尾）。
                        if note.start_tick >= block_end_tick {
                            break;
                        }
                        crate::playback_cursor::advance_merged(
                            &*model,
                            key as u8,
                            &mut cursor,
                            side,
                        );
                        continue;
                    }
                    // 该桶下一个待处理**可听**音符 → 记录为边界候选
                    if note.start_tick < block_end_tick {
                        *next = Some((*next).map_or(note.start_tick, |t| t.min(note.start_tick)));
                    }
                    break;
                }
                // start_tick ≤ tick 且可听 → dispatch NoteOn；被过滤则前进。
                let Some(end_tick) = audible else {
                    crate::playback_cursor::advance_merged(&*model, key as u8, &mut cursor, side);
                    continue;
                };
                let track = note.track as usize;
                let Some(ch) = self
                    .playback
                    .model
                    .as_ref()
                    .and_then(|m| m.track_channel(track))
                else {
                    crate::playback_cursor::advance_merged(&*model, key as u8, &mut cursor, side);
                    continue;
                };
                if !self
                    .playback
                    .skip_track
                    .get(track)
                    .copied()
                    .unwrap_or(false)
                {
                    let dense = self.channel_layout.dense_for(ch as usize);
                    if dense != u32::MAX {
                        // 方案 C：OwnLc 轨的乐器链落在该轨 home LC 的 dense
                        // （每轨实例）；AP 轨没有 home LC，共享 MIDI 源 dense。
                        let own_lc_dense = self.channel_layout.track_lc_dense(track);
                        let plugin_dense = if own_lc_dense != u32::MAX {
                            own_lc_dense
                        } else {
                            dense
                        };
                        let has_plugin = self
                            .plugins
                            .instruments
                            .get(plugin_dense as usize)
                            .is_some_and(|s| s.is_some());
                        if has_plugin {
                            // 该宿主挂了插件乐器：音符喂实例（插件通道 = MIDI 通道低 4 位）。
                            // 先算 frame offset 与 CLAP 通道（只读），再取可变实例引用。
                            let time = self
                                .tick_to_sample(note.start_tick)
                                .saturating_sub(self.block_start_sample)
                                as u32;
                            let clap_ch = ch & 0x0F;
                            if let Some(Some(slot)) =
                                self.plugins.instruments.get_mut(plugin_dense as usize)
                            {
                                slot.events.push(PluginEvent::NoteOn {
                                    time,
                                    channel: clap_ch,
                                    key: key as u8,
                                    velocity: note.velocity as f64 / 127.0,
                                });
                                self.playback.active_notes.push(Reverse(ActiveNote {
                                    key: key as u8,
                                    dense: plugin_dense,
                                    clap_channel: clap_ch,
                                    is_instrument: true,
                                    end_tick,
                                    track: track as u16,
                                }));
                            }
                        } else {
                            let note =
                                Onset::new(note.velocity, end_tick, key as u8, dense, track as u16);
                            if let Some(limit) = limit {
                                self.synth.onsets.push(note, limit);
                            } else {
                                self.start_cpu_note(note);
                            }
                        }
                    }
                }
                crate::playback_cursor::advance_merged(&*model, key as u8, &mut cursor, side);
            }
            self.playback.note_cursor[key] = cursor;
        }

        if let Some(limit) = limit {
            let mut batch = std::mem::take(&mut self.synth.onsets);
            for note in batch.take_batch(limit) {
                self.start_cpu_note(note);
            }
            self.synth.onsets = batch;
        }
        // 起音筛选丢掉的音符不进合成器；统一并入 VoiceStats 诊断计数。
        let rejected = self.synth.onsets.take_rejected();
        if rejected > 0 {
            self.synth.cpu_synth.add_rejected_onsets(rejected);
        }
        true
    }

    fn start_cpu_note(&mut self, note: Onset) {
        let sample = self.playback.segment_start_sample;
        self.send_cpu_note_event(
            note.key,
            note.velocity,
            note.track,
            note.dense,
            note.end_tick,
            sample,
        );
    }

    #[allow(clippy::too_many_arguments)] // 已解析的事件字段透传
    fn send_cpu_note_event_resolved(
        &mut self,
        key: u8,
        velocity: u8,
        track: u16,
        dense: u32,
        end_tick: u32,
        end_sample: u64,
        sample: u64,
        keep_active: bool,
    ) {
        self.synth
            .cpu_synth
            .send_event(yinhe_synth::SynthEvent::NoteOn {
                track,
                sample,
                channel: dense as u8,
                key,
                velocity,
                end_sample,
            });
        if keep_active {
            self.playback.active_notes.push(Reverse(ActiveNote {
                key,
                dense,
                clap_channel: 0,
                is_instrument: false,
                end_tick,
                track,
            }));
        }
    }

    #[allow(clippy::too_many_arguments)] // 通用逐 tick 路径保持原签名
    fn send_cpu_note_event(
        &mut self,
        key: u8,
        velocity: u8,
        track: u16,
        dense: u32,
        end_tick: u32,
        sample: u64,
    ) {
        let end_sample = self.tick_to_sample(end_tick);
        self.send_cpu_note_event_resolved(
            key, velocity, track, dense, end_tick, end_sample, sample, true,
        );
    }

    /// NoteOff 派发（min-heap 逐个 pop）+ 下一个 NoteOff 边界。
    fn dispatch_note_offs(&mut self, tick: u32, block_end_tick: u32, next: &mut Option<u32>) {
        // ── NoteOff + 找下一个 NoteOff 边界（min-heap 逐个 pop）──
        // 堆顶 = end_tick 最小的活跃音符。
        // ended 个音符每个 O(log V) pop，未结束的堆顶 O(1) peek 得下一边界。
        // 之前是 Vec::retain 全扫 O(V_active)，高密度段 V 大时被多次调用形成 O(k×V) 正反馈。
        self.playback.ended_notes.clear();
        while let Some(Reverse(an)) = self.playback.active_notes.peek() {
            if an.end_tick > tick {
                break;
            }
            self.playback.ended_notes.push(*an);
            self.playback.active_notes.pop();
        }
        // peek 堆顶（最早结束的未结束音符）作为下一 NoteOff 边界候选
        if let Some(Reverse(an)) = self.playback.active_notes.peek()
            && an.end_tick < block_end_tick
        {
            *next = Some((*next).map_or(an.end_tick, |t| t.min(an.end_tick)));
        }
        for an in &self.playback.ended_notes {
            if an.is_instrument {
                // 乐器音符 NoteOff → 喂乐器实例（含挂音恢复）。
                let time = self
                    .tick_to_sample(an.end_tick)
                    .saturating_sub(self.block_start_sample) as u32;
                if let Some(Some(slot)) = self.plugins.instruments.get_mut(an.dense as usize) {
                    slot.events.push(PluginEvent::NoteOff {
                        time,
                        channel: an.clap_channel,
                        key: an.key,
                        velocity: 0.0,
                    });
                }
            } else {
                let dense = an.dense;
                if dense != u32::MAX {
                    route_cpu_event!(
                        self,
                        dense,
                        crate::audio_model::AudioEvent::Channel(ChannelAudioEvent::NoteOff {
                            key: an.key
                        })
                    );
                }
            }
        }
    }
}
