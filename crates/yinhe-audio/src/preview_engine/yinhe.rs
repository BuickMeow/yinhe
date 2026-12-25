//! yinhe CPU 预览合成器：独立 `CpuSynth` 实例，音色与主引擎共享 key map。
//!
//! 语义：按试听会话隔离、替换式提交、块内精确触发与到期、余音自然衰减。
//! 合成后端是 yinhe-synth 的 `CpuSynth`，音色走进程级 key map 缓存
//! （与主引擎共享同一份 `Arc`，不重复解析）。

use std::borrow::BorrowMut;
use std::cmp::Reverse;
use std::collections::HashMap;

use yinhe_mixer::ChannelBuffers;
use yinhe_synth::{CpuSynth, SynthEvent};

use super::PreviewNoteIn;
use crate::channel::{ChannelState, ChaseSkip};
use crate::channel_layout::ChannelLayout;
use crate::spawn::PreviewSession;

/// 预览合成器：独立 CpuSynth + 会话隔离的活跃/待触发音符。
///
/// 预览时钟由 `AudioEngine` 统一推进，渲染时显式传入当前块起点；
/// 内置音源与插件共享同一时钟，保证混合乐器的相对时序一致。
pub(crate) struct YinhePreview {
    synth: CpuSynth,
    /// 源通道 → dense（与主引擎同一布局）。
    dense_map: [u32; 256],
    /// planar 渲染缓冲（每 dense 一个；仅用前 compacted 个）。
    buffers: Vec<ChannelBuffers>,
    /// 活跃预览音。
    voices: Vec<Voice>,
    /// 待触发预览音（按统一预览时钟排序）。
    pending: Vec<Pending>,
    /// 会话结束时因同键仍有其他会话在响而被延迟的 NoteOff 数量（按 channel,key）。
    /// 最后一个持有该键的活动会话结束时统一释放，避免 FIFO NoteOff 误杀别的会话。
    deferred_offs: HashMap<(u8, u8), u32>,
}

struct Pending {
    session: PreviewSession,
    channel: u8,
    track: u16,
    key: u8,
    velocity: u8,
    duration: Option<u64>,
    state: ChannelState,
    trigger_at: u64,
}

struct Voice {
    session: PreviewSession,
    channel: u8,
    key: u8,
    duration: Option<u64>,
    start_position: u64,
}

impl YinhePreview {
    #[cfg(test)]
    pub(crate) fn new(layout: &ChannelLayout, sample_rate: u32, interpolation: u32) -> Self {
        Self::new_with_pool(layout, sample_rate, interpolation, None)
    }

    pub(crate) fn new_with_pool(
        layout: &ChannelLayout,
        sample_rate: u32,
        interpolation: u32,
        pool: Option<std::sync::Arc<rayon::ThreadPool>>,
    ) -> Self {
        let mut synth = CpuSynth::new_with_pool(sample_rate, pool);
        synth.set_interpolation(interpolation);
        let buffers = (0..layout.compacted_channels() as usize)
            .map(|_| ChannelBuffers {
                left: Vec::new(),
                right: Vec::new(),
            })
            .collect();
        Self {
            synth,
            dense_map: std::array::from_fn(|ch| layout.dense_for(ch)),
            buffers,
            voices: Vec::new(),
            pending: Vec::new(),
            deferred_offs: HashMap::new(),
        }
    }

    /// 跟随用户设置的全局/每键复音上限（与主引擎同口径）。
    pub(crate) fn set_max_voices(&mut self, max: usize) {
        self.synth.set_max_voices(max);
    }

    pub(crate) fn set_key_voice_limit(&mut self, limit: Option<usize>) {
        self.synth.set_key_voice_limit(limit);
    }

    /// 与主引擎同步每轨 LC 输出路由（OwnLc 预览跟随实际通道链）。
    pub(crate) fn set_track_output_dense(&mut self, map: Vec<u32>) {
        self.synth.set_track_output_dense(map);
    }

    /// 按 dense 槽位加载 key map（走进程级缓存，与主引擎共享）。
    pub(crate) fn load_soundfonts(
        &mut self,
        denses: &[u32],
        paths: &[std::path::PathBuf],
    ) -> Result<(), String> {
        self.synth.load_dense_soundfonts_many(denses, paths)
    }

    /// 追加一组已按统一时钟排好触发位置的预览音符（同会话旧音符由调用方先结束）。
    pub(crate) fn preview_notes(&mut self, notes: Vec<PreviewNoteIn>) {
        if notes.is_empty() {
            return;
        }
        // 先同步工程级音源参数（旋钮调完立即试听也要生效）。
        for n in &notes {
            if let Some(&dense) = self.dense_map.get(n.channel as usize)
                && dense != u32::MAX
            {
                self.synth.set_synth_params(dense, n.synth_params);
            }
        }
        self.pending.extend(notes.into_iter().map(|n| Pending {
            session: n.session,
            channel: n.channel,
            track: n.track,
            key: n.key,
            velocity: n.velocity,
            duration: n.duration,
            state: n.state,
            trigger_at: n.trigger_at,
        }));
        // 降序：trigger_at 最小的在末尾，pop() O(1) 弹出。
        self.pending.sort_by_key(|p| Reverse(p.trigger_at));
    }

    /// 渲染一块到混音台 planar 通道缓冲（**累加**，每 dense 一个）。
    ///
    /// `start_position` 是统一预览时钟的块起点。与主引擎合成器共享同一次混音：
    /// 预览音频叠加在对应 dense 通道上，随后由 `AudioEngine::render_channel_dsp`
    /// + mixer 统一处理。
    pub(crate) fn render_add<B: BorrowMut<ChannelBuffers>>(
        &mut self,
        targets: &mut [B],
        frames: usize,
        start_position: u64,
    ) {
        if frames == 0 || self.buffers.is_empty() {
            return;
        }
        if self.voices.is_empty() && self.pending.is_empty() && self.synth.voice_count() == 0 {
            return;
        }
        // 预览引擎空闲过若干块（例如只有插件试听在响）后重新有内置预览时，
        // 把独立 CpuSynth 的时钟对齐到统一预览时钟；无 voice 时清空旧队列安全。
        if self.synth.sample_position() != start_position
            && self.voices.is_empty()
            && self.synth.voice_count() == 0
        {
            self.synth.seek(start_position);
        }
        debug_assert_eq!(
            self.synth.sample_position(),
            start_position,
            "预览合成器时钟必须与统一预览时钟对齐"
        );
        for b in &mut self.buffers {
            if b.left.len() < frames {
                b.left.resize(frames, 0.0);
                b.right.resize(frames, 0.0);
            }
        }
        let block_end = start_position + frames as u64;
        let mut offset_frames = 0usize;
        let mut cursor = start_position;

        while cursor < block_end {
            self.flush_pending_at(cursor);
            self.expire_voices_at(cursor);
            let next = self.next_event_boundary(block_end);
            let seg_frames = (next - cursor) as usize;
            self.render_segment_add(targets, offset_frames, seg_frames);
            offset_frames += seg_frames;
            cursor = next;
        }
    }

    pub(crate) fn previewing(&self) -> bool {
        !self.voices.is_empty()
            || !self.pending.is_empty()
            || !self.deferred_offs.is_empty()
            || self.synth.voice_count() > 0
    }

    #[cfg(test)]
    pub(crate) fn pending_triggers(&self) -> Vec<u64> {
        self.pending.iter().map(|p| p.trigger_at).collect()
    }

    /// 结束一个试听会话：未触发取消，已触发进入正常释放。
    ///
    /// 同 channel/key 若还有其他会话在响：CpuSynth 的 NoteOff 是 FIFO 语义，
    /// 直接发送会释放别的会话音符。此时延迟连续音 NoteOff 到最后一个持有者
    /// 结束；有限时长音依靠 NoteOn 自带的 end_sample 到期释放。
    pub(crate) fn end_session(&mut self, session: PreviewSession, now: u64) {
        self.pending.retain(|p| p.session != session);
        let mut keys: Vec<(u8, u8)> = self
            .voices
            .iter()
            .filter(|v| v.session == session)
            .map(|v| (v.channel, v.key))
            .collect();
        keys.sort_unstable();
        keys.dedup();
        for (channel, key) in keys {
            let mut ended = 0u32;
            let mut ended_continuous = 0u32;
            self.voices.retain(|v| {
                if v.session == session && v.channel == channel && v.key == key {
                    ended += 1;
                    if v.duration.is_none() {
                        ended_continuous += 1;
                    }
                    false
                } else {
                    true
                }
            });
            let has_other_owner = self
                .voices
                .iter()
                .any(|v| v.channel == channel && v.key == key);
            if has_other_owner {
                if ended_continuous > 0 {
                    *self.deferred_offs.entry((channel, key)).or_default() += ended_continuous;
                }
            } else {
                let deferred = self.deferred_offs.remove(&(channel, key)).unwrap_or(0);
                for _ in 0..ended.saturating_add(deferred) {
                    self.note_off_at(channel, key, now);
                }
            }
        }
    }

    pub(crate) fn stop_all(&mut self, now: u64) {
        self.pending.clear();
        let mut counts: HashMap<(u8, u8), u32> = std::mem::take(&mut self.deferred_offs);
        for v in self.voices.drain(..) {
            *counts.entry((v.channel, v.key)).or_default() += 1;
        }
        for ((channel, key), count) in counts {
            for _ in 0..count {
                self.note_off_at(channel, key, now);
            }
        }
    }

    /// 渲染 `frames` 帧到内部 planar buffers，再累加进目标混音台缓冲。
    fn render_segment_add<B: BorrowMut<ChannelBuffers>>(
        &mut self,
        targets: &mut [B],
        frame_offset: usize,
        frames: usize,
    ) {
        if frames == 0 {
            return;
        }
        self.synth.render_range(&mut self.buffers, 0, frames);
        let n = self.buffers.len().min(targets.len());
        for (src, dst) in self.buffers.iter().zip(targets.iter_mut()).take(n) {
            let dst = dst.borrow_mut();
            let count = frames
                .min(src.left.len())
                .min(dst.left.len().saturating_sub(frame_offset));
            for k in 0..count {
                dst.left[frame_offset + k] += src.left[k];
                dst.right[frame_offset + k] += src.right[k];
            }
        }
    }

    fn flush_pending_at(&mut self, pos: u64) {
        while self.pending.last().is_some_and(|p| p.trigger_at <= pos) {
            if let Some(p) = self.pending.pop() {
                self.note_on_at(
                    p.session, p.channel, p.track, p.key, p.velocity, p.duration, &p.state, pos,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn note_on_at(
        &mut self,
        session: PreviewSession,
        channel: u8,
        track: u16,
        key: u8,
        velocity: u8,
        duration: Option<u64>,
        state: &ChannelState,
        start_position: u64,
    ) {
        let Some(&dense) = self.dense_map.get(channel as usize) else {
            return;
        };
        if dense == u32::MAX {
            return;
        }
        let sample = start_position;
        // 目标位置自动化状态：ChannelState → yinhe 控制事件（含 Program/CC；
        // RPN/NRPN 在此展开为标准 CC 序列）。调用方已清洗 CC64 踏板。
        let skip = ChaseSkip::default();
        for ev in state.events_to_send(channel as usize, &skip) {
            let evs = crate::synth_events::to_backend_control_events(&ev);
            for &ce in evs.as_slice() {
                self.synth.send_event(SynthEvent::Control {
                    sample,
                    channel: dense as u8,
                    event: ce,
                });
            }
        }
        let end_sample = duration
            .map(|d| sample.saturating_add(d))
            .unwrap_or(u64::MAX);
        self.synth.send_event(SynthEvent::NoteOn {
            track,
            sample,
            channel: dense as u8,
            key,
            velocity,
            end_sample,
        });
        self.voices.push(Voice {
            session,
            channel,
            key,
            duration,
            start_position,
        });
    }

    fn note_off_at(&mut self, channel: u8, key: u8, sample: u64) {
        let Some(&dense) = self.dense_map.get(channel as usize) else {
            return;
        };
        if dense != u32::MAX {
            self.synth.send_event(SynthEvent::NoteOff {
                sample,
                channel: dense as u8,
                key,
            });
        }
    }

    fn next_event_boundary(&self, block_end: u64) -> u64 {
        let mut next = block_end;
        if let Some(p) = self.pending.last() {
            next = next.min(p.trigger_at);
        }
        for v in &self.voices {
            if let Some(d) = v.duration {
                next = next.min(v.start_position.saturating_add(d));
            }
        }
        next
    }

    fn expire_voices_at(&mut self, pos: u64) {
        let mut due_keys: Vec<(u8, u8)> = Vec::new();
        let mut counts: HashMap<(u8, u8), u32> = HashMap::new();
        // 到期音本身已被 NoteOn 的 end_sample 安排自动释放；这里仅做计数与
        // 同键其他持有者结束时的统一下发，避免 FIFO NoteOff 误伤在响会话。
        self.voices.retain(|v| {
            let due = v
                .duration
                .is_some_and(|d| pos.saturating_sub(v.start_position) >= d);
            if due {
                due_keys.push((v.channel, v.key));
                *counts.entry((v.channel, v.key)).or_default() += 1;
                false
            } else {
                true
            }
        });
        due_keys.sort_unstable();
        due_keys.dedup();
        for key @ (channel, key_num) in due_keys {
            let has_other_owner = self
                .voices
                .iter()
                .any(|v| v.channel == channel && v.key == key_num);
            if has_other_owner {
                continue;
            }
            let deferred = self.deferred_offs.remove(&key).unwrap_or(0);
            let count = counts.remove(&key).unwrap_or(0).saturating_add(deferred);
            for _ in 0..count {
                self.note_off_at(channel, key_num, pos);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// 写一个 48kHz 单声道正弦 wav + 引用它的 sfz，返回 sfz 路径。
    fn write_tone(dir: &std::path::Path) -> PathBuf {
        let wav_path = dir.join("tone.wav");
        let sfz_path = dir.join("tone.sfz");
        let sr = 48_000u32;
        let len = 48_000usize;
        let mut w = hound::WavWriter::create(
            &wav_path,
            hound::WavSpec {
                channels: 1,
                sample_rate: sr,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for i in 0..len {
            let s = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin() * 0.6;
            w.write_sample((s * i16::MAX as f32) as i16).unwrap();
        }
        w.finalize().unwrap();
        std::fs::write(&sfz_path, "<region>\nsample=tone.wav key=60\n").unwrap();
        sfz_path
    }

    #[test]
    fn ending_one_session_keeps_other_session_same_key_sounding() {
        let layout = ChannelLayout::from_mask(vec![true; 16]);
        let mut p = YinhePreview::new(&layout, 48_000, 0);
        let state = ChannelState::default();
        p.note_on_at(1, 0, 0, 60, 100, None, &state, 0);
        p.note_on_at(2, 0, 0, 60, 100, None, &state, 0);
        p.end_session(1, 10);
        assert_eq!(p.voices.len(), 1, "会话 2 同键音仍在");
        assert_eq!(p.voices[0].session, 2);
        assert_eq!(
            p.deferred_offs.get(&(0, 60)).copied(),
            Some(1),
            "会话 1 的 NoteOff 延迟到最后一个持有者结束"
        );
        p.end_session(2, 20);
        assert!(p.voices.is_empty());
        assert!(p.deferred_offs.is_empty(), "最后持有者结束统一释放");
    }

    #[test]
    fn preview_sessions_are_isolated_and_ending_one_keeps_others() {
        let layout = ChannelLayout::from_mask(vec![true; 16]);
        let mut p = YinhePreview::new(&layout, 48_000, 0);
        let mk = |session, key| PreviewNoteIn {
            session,
            channel: 0,
            track: 0,
            key,
            velocity: 100,
            duration: None,
            state: ChannelState::default(),
            synth_params: Default::default(),
            trigger_at: 0,
        };
        p.preview_notes(vec![mk(1, 60)]);
        p.preview_notes(vec![mk(2, 64)]);
        assert_eq!(p.pending.len(), 2, "不同会话的待触发音符共存");
        p.end_session(1, 0);
        assert_eq!(p.pending.len(), 1, "结束会话 1 不影响会话 2");
        assert_eq!(p.pending[0].session, 2);
        assert_eq!(p.pending[0].key, 64);
        p.stop_all(0);
        assert!(p.pending.is_empty());
    }

    #[test]
    fn preview_follows_user_voice_limits() {
        let layout = ChannelLayout::from_mask(vec![true; 16]);
        let mut p = YinhePreview::new(&layout, 48_000, 0);
        p.set_max_voices(321);
        p.set_key_voice_limit(Some(2));
        assert_eq!(p.synth.max_voices(), 321);
        assert_eq!(p.synth.key_voice_limit(), Some(2));
        p.set_key_voice_limit(None);
        assert_eq!(p.synth.key_voice_limit(), None);
    }

    #[test]
    fn yinhe_preview_produces_audio() {
        let dir = tempfile::tempdir().unwrap();
        let sfz = write_tone(dir.path());

        let layout = ChannelLayout::from_mask(vec![true; 16]);
        let mut p = YinhePreview::new(&layout, 48_000, 0);
        p.load_soundfonts(&[0], &[sfz]).unwrap();
        p.preview_notes(vec![PreviewNoteIn {
            session: 1,
            channel: 0,
            track: 0,
            key: 60,
            velocity: 100,
            duration: None,
            state: ChannelState::default(),
            synth_params: Default::default(),
            trigger_at: 0,
        }]);
        assert!(p.previewing(), "NoteOn 后应立即视为预览中");

        let mut out: Vec<ChannelBuffers> = (0..16)
            .map(|_| ChannelBuffers {
                left: vec![0.0; 512],
                right: vec![0.0; 512],
            })
            .collect();
        let mut peak = 0.0f32;
        let mut clock = 0u64;
        for _ in 0..30 {
            for b in &mut out {
                b.left.fill(0.0);
                b.right.fill(0.0);
            }
            p.render_add(&mut out, 512, clock);
            clock += 512;
            for b in &out {
                for v in b.left.iter().chain(b.right.iter()) {
                    peak = peak.max(v.abs());
                }
            }
        }
        assert!(peak > 0.0, "yinhe 预览应产出可听信号（peak={peak}）");

        p.stop_all(clock);
        assert!(p.voices.is_empty(), "stop_all 清空活跃音");
        assert!(p.pending.is_empty(), "stop_all 清空待触发音");
    }
}
