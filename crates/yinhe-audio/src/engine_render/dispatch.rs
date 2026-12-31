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
#[derive(Clone, Copy)]
enum TickAction {
    Cc(usize),
    SysEx(usize),
    Note { track: usize, idx: usize },
}

#[derive(Default)]
pub(crate) struct OrderedTickScratch {
    by_track: Vec<Vec<DrainedNote>>,
    aux_positions: Vec<Vec<usize>>,
    id_sorted: Vec<(u32, usize)>,
    present_flags: Vec<bool>,
    consumed: Vec<bool>,
    slot_indices: Vec<Option<usize>>,
    note_order: Vec<usize>,
    reordered: Vec<DrainedNote>,
    /// 当前 tick 的源轨/伪轨（0 = 通道默认，i+1 = track i）控制与 SysEx 索引。
    cc_slots: Vec<Vec<usize>>,
    sysex_slots: Vec<Vec<usize>>,
    /// 按源轨顺序与轨内秩序展平后的本 tick 动作序列。
    actions: Vec<TickAction>,
    /// 有序 tick 内 SysEx 是否已补发（复用缓冲，音频线程不分配）。
    sx_done: Vec<bool>,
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
        if let Some(&(event_tick, _, _, _)) = self
            .playback
            .model
            .as_ref()
            .and_then(|m| m.percussion_timeline.get(self.playback.percussion_cursor))
            && event_tick < end_exclusive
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
            let dense = if self.note_track_skipped(track) {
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
        self.dispatch_unified_tick(tick, block_end_tick)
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

    /// 统一 tick 派发：同 tick 的 SysEx/CC/PC/PB/RPN/音符按源轨顺序（通道默认最先）
    /// 与源轨内稀疏秩序逐条执行。普通 tick 与特殊交错 tick 共用此路径，不在
    /// 别轨出现交错音符时改变本通道的 Reset/CC 时机。
    fn dispatch_unified_tick(&mut self, tick: u32, block_end_tick: u32) -> Option<u32> {
        let model = self.playback.yin_model.clone()?;
        let mut next: Option<u32> = None;
        self.dispatch_percussion_until(tick);
        let track_count = model.tracks.len();
        let slots = track_count + 1;
        let mut scratch = std::mem::take(&mut self.playback.order_scratch);

        let cc_start = self.playback.cc_cursor;
        let cc_end = self
            .playback
            .cc_events
            .partition_point(|cc| cc.tick <= tick);
        let sx_start = self.playback.sysex_cursor;
        let sx_end = self
            .playback
            .sysex_events
            .partition_point(|e| e.tick <= tick);

        scratch.cc_slots.resize_with(slots, Vec::new);
        scratch.cc_slots.truncate(slots);
        scratch.sysex_slots.resize_with(slots, Vec::new);
        scratch.sysex_slots.truncate(slots);
        for slot in 0..slots {
            scratch.cc_slots[slot].clear();
            scratch.sysex_slots[slot].clear();
        }
        scratch.actions.clear();
        scratch.by_track.resize_with(track_count, Vec::new);
        scratch.by_track.truncate(track_count);
        scratch.aux_positions.resize_with(track_count, Vec::new);
        scratch.aux_positions.truncate(track_count);
        for t in 0..track_count {
            scratch.by_track[t].clear();
            scratch.aux_positions[t].clear();
        }

        let skip_track = &self.playback.skip_track;
        let am_lane_skip = &self.playback.am_lane_skip;
        for i in cc_start..cc_end {
            let cc = self.playback.cc_events[i];
            let track_skipped = cc.track != u16::MAX
                && skip_track
                    .get(usize::from(cc.track))
                    .copied()
                    .unwrap_or(false);
            let lane_skipped = cc.track != u16::MAX
                && am_lane_skip
                    .get(usize::from(cc.track))
                    .and_then(|v| v.get(usize::from(cc.lane)))
                    .copied()
                    .unwrap_or(false);
            if track_skipped || lane_skipped {
                continue;
            }
            let slot = if cc.track == u16::MAX {
                0usize
            } else if usize::from(cc.track) < track_count {
                usize::from(cc.track) + 1
            } else {
                continue;
            };
            scratch.cc_slots[slot].push(i);
        }
        for i in sx_start..sx_end {
            let e = &self.playback.sysex_events[i];
            if skip_track
                .get(usize::from(e.track))
                .copied()
                .unwrap_or(false)
            {
                continue;
            }
            let ti = usize::from(e.track);
            if ti < track_count {
                scratch.sysex_slots[ti + 1].push(i);
            }
        }

        // 取出当前 tick 的全部可听 NoteOn（按 key 升序、每轨各自保序）。
        self.drain_notes_at_tick(
            &model,
            tick,
            block_end_tick,
            &mut next,
            &mut scratch.by_track,
        );

        // 轨内有稀疏 TickOrder 时恢复 NoteOn 具体身份顺序与 aux 间音符位置。
        for ti in 0..track_count {
            let Some(order) = model.tracks[ti].tick_order_at(tick) else {
                continue;
            };
            let notes_len = scratch.by_track[ti].len();
            let mut ordered_ids = false;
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
                    if let Ok(pos) = scratch.id_sorted.binary_search_by_key(&id, |&(id, _)| id) {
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
                    ordered_ids = true;
                }
            }
            if !ordered_ids {
                let layout = resolve_tick_order(order, &scratch.present_flags, notes_len);
                scratch.aux_positions[ti].clear();
                scratch.aux_positions[ti].extend_from_slice(&layout.aux_notes_before);
            }
        }

        // 通道默认伪轨最先。
        for &ci in &scratch.cc_slots[0] {
            scratch.actions.push(TickAction::Cc(ci));
        }
        // 按源轨顺序生成每轨动作：有稀疏记录按 token 顺序穿插音符，
        // 否则默认规范 SysEx → CC/PB/RPN/PC → 音符。
        for ti in 0..track_count {
            let slot = ti + 1;
            let ccs = &scratch.cc_slots[slot];
            let sxs = &scratch.sysex_slots[slot];
            let notes_len = scratch.by_track[ti].len();
            if let Some(order) = model.tracks[ti].tick_order_at(tick) {
                let aux_pos = &scratch.aux_positions[ti];
                let mut note_emitted = 0usize;
                let mut cc_pos = 0usize;
                scratch.sx_done.clear();
                scratch.sx_done.resize(sxs.len(), false);
                for (j, _) in order.aux.iter().enumerate() {
                    let target = aux_pos.get(j).copied().unwrap_or(notes_len).min(notes_len);
                    while note_emitted < target {
                        scratch.actions.push(TickAction::Note {
                            track: ti,
                            idx: note_emitted,
                        });
                        note_emitted += 1;
                    }
                    let rank = j as u32 + 1;
                    while cc_pos < ccs.len() {
                        let ci = ccs[cc_pos];
                        let ev_rank = self.playback.cc_events[ci].order_rank;
                        if ev_rank == 0 || ev_rank > rank {
                            break;
                        }
                        if ev_rank == rank {
                            scratch.actions.push(TickAction::Cc(ci));
                        }
                        cc_pos += 1;
                    }
                    for (k, &si) in sxs.iter().enumerate() {
                        if !scratch.sx_done[k] && self.playback.sysex_events[si].order_rank == rank
                        {
                            scratch.sx_done[k] = true;
                            scratch.actions.push(TickAction::SysEx(si));
                        }
                    }
                }
                // 未记录的新增/未匹配 aux（rank=0）在剩余音符前按规范顺序补出。
                while cc_pos < ccs.len() {
                    let ci = ccs[cc_pos];
                    if self.playback.cc_events[ci].order_rank == 0 {
                        scratch.actions.push(TickAction::Cc(ci));
                    }
                    cc_pos += 1;
                }
                for (k, &si) in sxs.iter().enumerate() {
                    if !scratch.sx_done[k] {
                        scratch.actions.push(TickAction::SysEx(si));
                    }
                }
                while note_emitted < notes_len {
                    scratch.actions.push(TickAction::Note {
                        track: ti,
                        idx: note_emitted,
                    });
                    note_emitted += 1;
                }
            } else {
                for &si in sxs {
                    scratch.actions.push(TickAction::SysEx(si));
                }
                for &ci in ccs {
                    scratch.actions.push(TickAction::Cc(ci));
                }
                for idx in 0..notes_len {
                    scratch.actions.push(TickAction::Note { track: ti, idx });
                }
            }
        }

        self.playback.cc_cursor = cc_end;
        self.playback.sysex_cursor = sx_end;

        let limit = self.synth.voice_budget.onset_limit().filter(|_| {
            !self.export.export_mode
                && self.export.freeze_capture.is_none()
                && !self.synth.cpu_synth.has_keyswitches()
        });
        if let Some(limit) = limit {
            // Pass A：按统一动作顺序收集 CPU 候选（只选预算，不派发控制/SysEx）。
            for &action in &scratch.actions {
                if let TickAction::Note { track, idx } = action {
                    let n = scratch.by_track[track][idx];
                    if let Some(onset) =
                        self.resolve_cpu_onset(n.key, n.velocity, n.end_tick, track)
                    {
                        self.synth.onsets.push(onset, limit);
                    }
                }
            }
            let selected = self.synth.onsets.take_selected_serials(limit);
            let mut selected_pos = 0usize;
            let mut cpu_serial = 0usize;
            // Pass B：按原动作顺序派发控制/SysEx/选中音符。
            for &action in &scratch.actions {
                match action {
                    TickAction::Cc(i) => {
                        let cc = self.playback.cc_events[i];
                        self.dispatch_single_cc(cc);
                    }
                    TickAction::SysEx(i) => self.dispatch_single_sysex(i),
                    TickAction::Note { track, idx } => {
                        let n = scratch.by_track[track][idx];
                        if let Some(onset) =
                            self.resolve_cpu_onset(n.key, n.velocity, n.end_tick, track)
                        {
                            let serial = cpu_serial;
                            cpu_serial += 1;
                            if selected.get(selected_pos) == Some(&serial) {
                                selected_pos += 1;
                                self.start_cpu_note(onset);
                            }
                        } else {
                            self.dispatch_note_instance(
                                tick, n.key, n.velocity, n.end_tick, track, None,
                            );
                        }
                    }
                }
            }
            let rejected = self.synth.onsets.take_rejected();
            if rejected > 0 {
                self.synth.cpu_synth.add_rejected_onsets(rejected);
            }
        } else {
            for &action in &scratch.actions {
                match action {
                    TickAction::Cc(i) => {
                        let cc = self.playback.cc_events[i];
                        self.dispatch_single_cc(cc);
                    }
                    TickAction::SysEx(i) => self.dispatch_single_sysex(i),
                    TickAction::Note { track, idx } => {
                        let n = scratch.by_track[track][idx];
                        self.dispatch_note_instance(
                            tick, n.key, n.velocity, n.end_tick, track, None,
                        );
                    }
                }
            }
        }
        self.playback.order_scratch = scratch;

        self.dispatch_note_offs(tick, block_end_tick, &mut next);
        if self.playback.cc_cursor < self.playback.cc_events.len() {
            let cc_tick = self.playback.cc_events[self.playback.cc_cursor].tick;
            if cc_tick < block_end_tick {
                next = Some(next.map_or(cc_tick, |t| t.min(cc_tick)));
            }
        }
        if self.playback.sysex_cursor < self.playback.sysex_events.len() {
            let sx_tick = self.playback.sysex_events[self.playback.sysex_cursor].tick;
            if sx_tick < block_end_tick {
                next = Some(next.map_or(sx_tick, |t| t.min(sx_tick)));
            }
        }
        if let Some(&(event_tick, _, _, _)) = self
            .playback
            .model
            .as_ref()
            .and_then(|m| m.percussion_timeline.get(self.playback.percussion_cursor))
            && event_tick < block_end_tick
        {
            next = Some(next.map_or(event_tick, |t| t.min(event_tick)));
        }
        next
    }

    /// 稀疏鼓组声明时间线：按 tick 推进当前 tick 及之前的 Bank/PC 鼓模式声明，
    /// 跳过手动静音源轨，不预读未来声明。
    fn dispatch_percussion_until(&mut self, tick: u32) {
        loop {
            let next = self
                .playback
                .model
                .as_ref()
                .and_then(|m| m.percussion_timeline.get(self.playback.percussion_cursor))
                .copied();
            let Some((event_tick, track, global_ch, on)) = next else {
                break;
            };
            if event_tick > tick {
                break;
            }
            self.playback.percussion_cursor += 1;
            if self.control_track_skipped(usize::from(track)) {
                continue;
            }
            // GS 模式由 SysEx Rhythm Part 表决定鼓/旋律，轨内 Bank 只选鼓组库；
            // 裸 GM 模式才用轨内 Bank 阈值声明鼓/旋律（避免覆盖 GS Map1/2/Off）。
            let port = ((global_ch >> 4) & 0x0F) as u8;
            if self.playback.device_state.mode(port) != yinhe_types::midi_interpret::DeviceMode::Gm
            {
                continue;
            }
            let dense = self.channel_layout.dense_for(usize::from(global_ch));
            if dense != u32::MAX {
                let sample = self.playback.segment_start_sample;
                self.synth
                    .cpu_synth
                    .send_event(yinhe_synth::SynthEvent::Control {
                        sample,
                        channel: dense as u8,
                        event: yinhe_synth::ControlEvent::PercussionMode(on),
                    });
            }
        }
    }

    /// 派发单条 SysEx（统一时序路径）。
    fn dispatch_single_sysex(&mut self, index: usize) {
        let (track, port, status, data) = {
            let e = &self.playback.sysex_events[index];
            (e.track, e.port, e.status, std::sync::Arc::clone(&e.data))
        };
        if self
            .playback
            .skip_track
            .get(usize::from(track))
            .copied()
            .unwrap_or(false)
        {
            return;
        }
        let sample = self.playback.segment_start_sample;
        let effects = self
            .playback
            .device_state
            .handle_sysex_event(port, status, &data);
        self.apply_device_effects(effects, sample);
    }

    /// 测试用：检查稀疏有序 tick 临时缓冲是否复用（地址/容量不随 tick 重分配）。
    #[cfg(test)]
    pub(crate) fn debug_order_scratch_signature(
        &self,
    ) -> (usize, usize, usize, usize, usize, usize) {
        let s = &self.playback.order_scratch;
        (
            s.by_track.iter().map(Vec::capacity).sum(),
            s.aux_positions.iter().map(Vec::capacity).sum(),
            s.id_sorted.capacity(),
            s.actions.capacity(),
            s.cc_slots.iter().map(Vec::capacity).sum(),
            s.sysex_slots.iter().map(Vec::capacity).sum(),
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
        if self.note_track_skipped(track) {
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
        if self.note_track_skipped(track) {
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
