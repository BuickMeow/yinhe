//! 实时 MIDI 输入直通（物理键盘/控制器）的**工程侧**职责。
//!
//! 通用实时合成/时间调度已拆到 `live_synth.rs`（`LiveInputPipeline` +
//! `LiveSynthCore` + 独立 `LiveSynth`）；本模块只保留：
//! - 当前写入轨道/通道目标；
//! - 目标位置工程自动化状态 chase 与独立合成实例初始化；
//! - 目标轨道挂插件时的 MIDI 透传（含 panic/切目标释放声明）；
//! - 把实时输出混入目标混音通道（走 mixer 通道条与 Master）。
//!
//! 引擎按需创建：没有选择 MIDI 输入/没有直通事件时不额外创建 `CpuSynth`。

use std::collections::HashMap;

use yinhe_mixer::PluginEvent;
use yinhe_types::SynthParams;

use crate::channel::{ChannelState, ChaseSkip};
use crate::engine::AudioEngine;
use crate::live_queue::MidiLiveReceiver;
use crate::live_synth::{LiveInputPipeline, LiveInputPoll, LiveSynthCore};
#[cfg(test)]
use crate::live_timeline::LiveScheduleStats;
use crate::live_timeline::{LiveBlockClock, LiveDueMessage};
use crate::midi_message::MidiInputMessage;

#[derive(Clone, Copy, Debug)]
struct MidiLiveTarget {
    track: u16,
    /// 工程全局通道（port << 4 | channel）。
    channel: u8,
    /// 目标通道在工程自动化上的初始采样点。
    target_tick: u32,
}

#[derive(Default)]
pub(crate) struct MidiLiveState {
    target: Option<MidiLiveTarget>,
    engine: Option<LiveSynthCore>,
    /// 已透传给插件、尚未 NoteOff 的键计数（dense, midi_channel, key）。
    plugin_held: HashMap<(usize, u8, u8), u32>,
    /// 当前目标插件是否已收到初始自动化状态。
    plugin_state_sent: bool,
    /// 输入队列 + 连续时间轴调度（与独立 LiveSynth 共用）。
    input: LiveInputPipeline,
    /// 当前块调度产出的事件（复用缓冲）。
    due_scratch: Vec<LiveDueMessage>,
}

impl MidiLiveState {
    pub(crate) fn needs_render(&self) -> bool {
        self.input.needs_render()
            || self
                .engine
                .as_ref()
                .is_some_and(LiveSynthCore::needs_render)
    }
}

impl AudioEngine {
    /// 目标轨道的工程级音源参数变化时同步到独立实时实例。
    pub(crate) fn apply_live_midi_synth_params(&mut self, channel: u8, params: SynthParams) {
        let matches = self.midi_live.target.is_some_and(|t| t.channel == channel);
        if !matches {
            return;
        }
        if let Some(engine) = self.midi_live.engine.as_mut() {
            engine.set_synth_params_all(params);
        }
    }

    /// 复音上限变化时同步到独立实时实例。
    pub(crate) fn apply_live_midi_polyphony(&mut self, limits: yinhe_types::PolyphonyLimits) {
        if let Some(engine) = self.midi_live.engine.as_mut() {
            engine.set_max_voices(limits.global_limit());
            engine.set_key_voice_limit(limits.per_key_limit());
        }
    }

    /// 设置实体 MIDI 直通目标（当前写入轨道）。切换目标时释放旧音并丢弃旧实例。
    pub(crate) fn set_midi_input_target(&mut self, track: u16, channel: u8, target_tick: u32) {
        let same = self.midi_live.target.as_ref().is_some_and(|t| {
            t.track == track && t.channel == channel && t.target_tick == target_tick
        });
        if same {
            return;
        }
        self.release_live_plugin_notes();
        // 丢弃旧实例 = 立即清掉旧声部与独立 channel state；下次事件按新目标重建。
        self.midi_live.engine = None;
        self.midi_live.plugin_state_sent = false;
        self.midi_live.input.clear_pending();
        self.midi_live.target = Some(MidiLiveTarget {
            track,
            channel,
            target_tick,
        });
    }

    /// 紧急释放全部实时 MIDI 直通音并复位状态。
    pub(crate) fn panic_midi_input(&mut self) {
        self.release_live_plugin_notes();
        self.midi_live.engine = None;
        self.midi_live.plugin_state_sent = false;
        self.midi_live.input.clear_pending();
    }

    /// 工程模型/音色库来源变化：丢弃实时实例，下一次输入按新工程状态重建。
    pub(crate) fn on_live_midi_source_changed(&mut self) {
        if self.midi_live.engine.is_some() || self.midi_live.plugin_state_sent {
            self.release_live_plugin_notes();
            self.midi_live.engine = None;
            self.midi_live.plugin_state_sent = false;
        }
        self.midi_live.input.clear_pending();
    }

    pub(crate) fn live_midi_needs_render(&self) -> bool {
        self.midi_live.needs_render()
    }

    /// 设置本渲染块在输出时间轴上的位置（由输出渲染线程每块调用）。
    pub(crate) fn set_live_block_clock(&mut self, clock: LiveBlockClock) {
        self.midi_live.input.set_block_clock(clock);
    }

    /// 实时 MIDI 调度统计（迟到/待调度/峰值），供基准与诊断读取。
    #[cfg(test)]
    pub fn live_midi_schedule_stats(&self) -> LiveScheduleStats {
        self.midi_live.input.schedule_stats()
    }

    /// 固定输入→输出延迟补偿（帧）：由渲染线程按当前预渲染目标/设备延迟设置。
    pub(crate) fn set_live_input_latency_frames(&mut self, frames: u32) {
        self.midi_live.input.set_input_latency_frames(frames);
    }

    /// 挂接 CoreMIDI 回调 → 音频线程的实时队列。
    pub(crate) fn attach_live_midi_queue(&mut self, rx: MidiLiveReceiver) {
        self.midi_live.input.attach_queue(rx);
    }

    /// 在每个渲染块开头 drain 实时队列并统一调度：
    /// 到期事件得到块内帧偏移，分别送往内置实时合成器或目标插件；
    /// 未来事件留在调度器等待后续块；队列溢出则触发 panic 复位。
    pub(crate) fn drain_live_midi_queue(&mut self, frames: usize) {
        if self.export.export_mode {
            self.midi_live.input.discard_queue_and_clear();
            return;
        }
        if self.midi_live.target.is_none() {
            self.midi_live.input.discard_queue_and_clear();
            return;
        }
        let mut due = std::mem::take(&mut self.midi_live.due_scratch);
        let outcome = self
            .midi_live
            .input
            .poll_block(self.sample_rate, frames, &mut due);
        match outcome {
            LiveInputPoll::Overflow => {
                tracing::warn!("实时 MIDI 队列溢出，释放当前直通音并复位控制器状态");
                // 溢出批次已丢弃、调度器已清空：复位直通实例，避免卡音。
                self.panic_midi_input();
                due.clear();
                self.midi_live.due_scratch = due;
                return;
            }
            LiveInputPoll::NoQueue => {
                self.midi_live.due_scratch = due;
                return;
            }
            LiveInputPoll::Scheduled => {}
        }
        if due.is_empty() {
            self.midi_live.due_scratch = due;
            return;
        }
        let target = self
            .midi_live
            .target
            .expect("target checked before poll_block");
        let plugin_dense = self.midi_plugin_dense(target.track, target.channel);
        if let Some(dense) = plugin_dense {
            if !self.midi_live.plugin_state_sent {
                self.send_live_plugin_initial_state(target, dense);
                self.midi_live.plugin_state_sent = true;
            }
            for item in due.drain(..) {
                self.route_live_plugin_message(
                    dense,
                    target.channel,
                    item.message,
                    item.offset_frames as u32,
                );
            }
        } else {
            self.ensure_live_midi_engine();
            if let Some(engine) = self.midi_live.engine.as_mut() {
                for item in due.drain(..) {
                    engine.push_block(item.offset_frames, item.message);
                }
            }
        }
        self.midi_live.due_scratch = due;
    }

    /// 处理一批实时输入消息（顺序即到达顺序）。
    pub(crate) fn handle_midi_input_messages(&mut self, messages: Vec<MidiInputMessage>) {
        if messages.is_empty() || self.export.export_mode {
            return;
        }
        let Some(target) = self.midi_live.target else {
            return;
        };
        let plugin_dense = self.midi_plugin_dense(target.track, target.channel);
        for msg in messages {
            if let Some(dense) = plugin_dense {
                if !self.midi_live.plugin_state_sent {
                    self.send_live_plugin_initial_state(target, dense);
                    self.midi_live.plugin_state_sent = true;
                }
                self.route_live_plugin_message(dense, target.channel, msg, 0);
            } else {
                self.ensure_live_midi_engine();
                if let Some(engine) = self.midi_live.engine.as_mut() {
                    engine.push_event(msg);
                }
            }
        }
    }

    /// 目标轨道的插件宿主 dense（OwnLc home LC 或共享源通道）；无插件返回 None。
    fn midi_plugin_dense(&self, track: u16, channel: u8) -> Option<usize> {
        let own = self.channel_layout.track_lc_dense(track as usize);
        let dense = if own != u32::MAX {
            own
        } else {
            self.channel_layout.dense_for(channel as usize)
        };
        if dense == u32::MAX {
            return None;
        }
        let dense = dense as usize;
        self.plugins
            .instruments
            .get(dense)
            .is_some_and(|slot| slot.is_some())
            .then_some(dense)
    }

    /// 目标轨道的混音输出 dense（OwnLc 用 home LC，否则用源通道 dense）。
    fn midi_output_dense(&self, target: MidiLiveTarget) -> u32 {
        let own = self.channel_layout.track_lc_dense(target.track as usize);
        if own != u32::MAX {
            own
        } else {
            self.channel_layout.dense_for(target.channel as usize)
        }
    }

    /// 目标通道在 `target_tick` 处的自动化初始状态（与试听 chase 同口径）。
    fn live_midi_initial_state(&self, target: MidiLiveTarget) -> ChannelState {
        crate::preview_engine::chase_channel_states(
            &self.playback.cc_events,
            u32::from(target.channel),
            &[target.target_tick],
        )
        .pop()
        .unwrap_or_default()
    }

    fn is_live_drum_channel(&self, channel: u8) -> bool {
        self.playback.model.as_ref().is_some_and(|m| {
            m.percussion_declarations()
                .iter()
                .any(|&(ch, on)| ch == u16::from(channel) && on)
        })
    }

    fn ensure_live_midi_engine(&mut self) {
        if self.midi_live.engine.is_some() {
            return;
        }
        let Some(target) = self.midi_live.target else {
            return;
        };
        let source_dense = self.channel_layout.dense_for(target.channel as usize);
        let key_map = (source_dense != u32::MAX)
            .then(|| self.synth.cpu_synth.dense_key_map(source_dense))
            .flatten();
        let params = if source_dense != u32::MAX {
            self.synth.cpu_synth.synth_params(source_dense)
        } else {
            SynthParams::default()
        };
        let state = self.live_midi_initial_state(target);
        let drum = self.is_live_drum_channel(target.channel);
        let mut engine = LiveSynthCore::new(
            self.sample_rate,
            self.synth.interpolation.code(),
            self.synth.render_pool.clone(),
        );
        engine.set_max_voices(self.synth.max_voices);
        engine.set_key_voice_limit(self.synth.cpu_synth.key_voice_limit());
        engine.configure(key_map, params, &state, target.channel, drum);
        self.midi_live.engine = Some(engine);
    }

    /// 把目标位置自动化状态发给目标插件（与试听路径同一转换口径）。
    fn send_live_plugin_initial_state(&mut self, target: MidiLiveTarget, plugin_dense: usize) {
        let mut state = self.live_midi_initial_state(target);
        state.sanitize_for_preview();
        let midi_channel = target.channel & 0x0F;
        let mut out: Vec<[u8; 3]> = Vec::new();
        for ev in state.events_to_send(target.channel as usize, &ChaseSkip::default()) {
            let mut msgs = crate::engine_render::MidiMessages::default();
            crate::engine_render::event_to_midi(&ev, midi_channel, &mut msgs);
            out.extend_from_slice(msgs.as_slice());
        }
        let Some(slot) = self
            .plugins
            .instruments
            .get_mut(plugin_dense)
            .and_then(|s| s.as_mut())
        else {
            return;
        };
        for data in out {
            slot.events.push(PluginEvent::Midi { time: 0, data });
        }
    }

    fn route_live_plugin_message(
        &mut self,
        plugin_dense: usize,
        target_channel: u8,
        msg: MidiInputMessage,
        time: u32,
    ) {
        let channel = target_channel & 0x0F;
        let (event, held_key) = match msg {
            MidiInputMessage::NoteOn { key, velocity, .. } => {
                if velocity == 0 {
                    (
                        PluginEvent::NoteOff {
                            time,
                            channel,
                            key,
                            velocity: 0.0,
                        },
                        Some((channel, key, false)),
                    )
                } else {
                    (
                        PluginEvent::NoteOn {
                            time,
                            channel,
                            key,
                            velocity: f64::from(velocity.min(127)) / 127.0,
                        },
                        Some((channel, key, true)),
                    )
                }
            }
            MidiInputMessage::NoteOff { key, .. } => (
                PluginEvent::NoteOff {
                    time,
                    channel,
                    key,
                    velocity: 0.0,
                },
                Some((channel, key, false)),
            ),
            MidiInputMessage::ControlChange {
                controller, value, ..
            } => (
                PluginEvent::Midi {
                    time,
                    data: [0xB0 | channel, controller & 0x7F, value & 0x7F],
                },
                None,
            ),
            MidiInputMessage::ProgramChange { program, .. } => (
                PluginEvent::Midi {
                    time,
                    data: [0xC0 | channel, program & 0x7F, 0],
                },
                None,
            ),
            MidiInputMessage::ChannelPressure { value, .. } => (
                PluginEvent::Midi {
                    time,
                    data: [0xD0 | channel, value & 0x7F, 0],
                },
                None,
            ),
            MidiInputMessage::PolyphonicPressure { key, value, .. } => (
                PluginEvent::Midi {
                    time,
                    data: [0xA0 | channel, key & 0x7F, value & 0x7F],
                },
                None,
            ),
            MidiInputMessage::PitchBend { value, .. } => {
                let value = value.min(16_383);
                (
                    PluginEvent::Midi {
                        time,
                        data: [
                            0xE0 | channel,
                            (value & 0x7F) as u8,
                            ((value >> 7) & 0x7F) as u8,
                        ],
                    },
                    None,
                )
            }
        };
        if let Some((held_ch, key, on)) = held_key {
            let slot = (plugin_dense, held_ch, key);
            if on {
                *self.midi_live.plugin_held.entry(slot).or_default() += 1;
            } else if let Some(count) = self.midi_live.plugin_held.get_mut(&slot) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    self.midi_live.plugin_held.remove(&slot);
                }
            }
        }
        if let Some(slot) = self
            .plugins
            .instruments
            .get_mut(plugin_dense)
            .and_then(|s| s.as_mut())
        {
            slot.events.push(event);
        }
    }

    /// 给仍在响的插件键补 NoteOff，并发送 All Notes Off / All Sound Off / Reset Controllers。
    fn release_live_plugin_notes(&mut self) {
        let held = std::mem::take(&mut self.midi_live.plugin_held);
        if held.is_empty() {
            self.midi_live.plugin_state_sent = false;
            return;
        }
        let mut channels: Vec<(usize, u8)> = Vec::new();
        for ((dense, channel, key), _) in held {
            if let Some(slot) = self
                .plugins
                .instruments
                .get_mut(dense)
                .and_then(|s| s.as_mut())
            {
                slot.events.push(PluginEvent::NoteOff {
                    time: 0,
                    channel,
                    key,
                    velocity: 0.0,
                });
            }
            let pair = (dense, channel);
            if !channels.contains(&pair) {
                channels.push(pair);
            }
        }
        for (dense, channel) in channels {
            if let Some(slot) = self
                .plugins
                .instruments
                .get_mut(dense)
                .and_then(|s| s.as_mut())
            {
                for cc in [123u8, 120, 121] {
                    slot.events.push(PluginEvent::Midi {
                        time: 0,
                        data: [0xB0 | channel, cc, 0],
                    });
                }
            }
        }
        self.midi_live.plugin_state_sent = false;
    }

    /// 把实时直通音频混入当前目标通道缓冲（必须在通道 DSP 之后、mixer.process 之前调用）。
    /// 返回被写入的 mixer dense，供调用方标记通道活跃。
    pub(crate) fn inject_live_midi(&mut self, frames: usize) -> Option<usize> {
        if self.export.export_mode {
            return None;
        }
        let target = self.midi_live.target?;
        let mix_dense = self.midi_output_dense(target);
        if mix_dense == u32::MAX {
            return None;
        }
        let mix_dense = mix_dense as usize;
        let Self { midi_live, mix, .. } = self;
        let engine = midi_live.engine.as_mut()?;
        if !engine.needs_render() {
            return None;
        }
        let out = mix.mixer.buffers_mut().get_mut(mix_dense)?;
        let out: &mut yinhe_mixer::ChannelBuffers = out;
        let yinhe_mixer::ChannelBuffers { left, right } = out;
        engine
            .render_mixed(frames, left, right)
            .then_some(mix_dense)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channel_layout::ChannelLayout;
    use crate::live_queue::TimedLiveMidiMessage;
    use std::path::Path;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use yinhe_mixer::InstrumentProcessor;

    fn write_tone(dir: &Path) -> std::path::PathBuf {
        let wav_path = dir.join("tone.wav");
        let sfz_path = dir.join("tone.sfz");
        let sr = 48_000u32;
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
        for i in 0..sr as usize {
            let s = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin() * 0.6;
            w.write_sample((s * i16::MAX as f32) as i16).unwrap();
        }
        w.finalize().unwrap();
        std::fs::write(&sfz_path, "<region>\nsample=tone.wav key=60\n").unwrap();
        sfz_path
    }

    fn setup(sfz: &Path) -> AudioEngine {
        let layout = ChannelLayout::from_mask(vec![true; 16]);
        let mut engine = AudioEngine::new(48_000, layout);
        engine
            .synth
            .cpu_synth
            .load_dense_soundfonts(0, &[sfz.to_path_buf()])
            .unwrap();
        engine.set_midi_input_target(0, 0, 0);
        // 混音台通道 0 需有 AP 节点并默认送到 Master，否则空闲通道会被跳过。
        engine.mix.mixer_params.ensure_ap(0);
        let params = engine.mix.mixer_params.clone();
        engine.set_mixer_params(params);
        engine
    }

    fn render(engine: &mut AudioEngine, blocks: usize) -> Vec<f32> {
        let mut out = Vec::with_capacity(blocks * 512 * 2);
        for _ in 0..blocks {
            let mut buf = vec![0.0f32; 512 * 2];
            engine.render_idle(&mut buf);
            out.extend_from_slice(&buf);
        }
        out
    }

    fn peak(samples: &[f32]) -> f32 {
        samples.iter().fold(0.0f32, |m, s| m.max(s.abs()))
    }

    fn live_voices(engine: &AudioEngine) -> usize {
        engine
            .midi_live
            .engine
            .as_ref()
            .map(|e| e.synth.voice_count())
            .unwrap_or(0)
    }

    fn note_on(channel: u8, key: u8, velocity: u8) -> MidiInputMessage {
        MidiInputMessage::NoteOn {
            channel,
            key,
            velocity,
        }
    }

    fn note_off(channel: u8, key: u8) -> MidiInputMessage {
        MidiInputMessage::NoteOff { channel, key }
    }

    #[test]
    fn repeated_same_key_retriggers_are_not_swallowed() {
        let dir = tempfile::tempdir().unwrap();
        let sfz = write_tone(dir.path());
        let mut engine = setup(&sfz);

        engine.handle_midi_input_messages(vec![note_on(0, 60, 100), note_on(0, 60, 100)]);
        let out = render(&mut engine, 1);
        assert!(peak(&out) > 0.01, "重音应发声");
        assert!(live_voices(&engine) > 0);

        // 第一次 NoteOff 只结束其中一个重音，另一个仍应发声。
        engine.handle_midi_input_messages(vec![note_off(0, 60)]);
        let out = render(&mut engine, 2);
        assert!(
            live_voices(&engine) > 0,
            "第一次 NoteOff 后应保留第二个重音"
        );
        assert!(peak(&out[512 * 2..]) > 0.001, "保留的重音应继续有输出");

        engine.handle_midi_input_messages(vec![note_off(0, 60)]);
        render(&mut engine, 30);
        assert_eq!(live_voices(&engine), 0, "第二次 NoteOff 后声部应释放完");
    }

    #[test]
    fn same_key_on_different_channels_releases_independently() {
        let dir = tempfile::tempdir().unwrap();
        let sfz = write_tone(dir.path());
        let mut engine = setup(&sfz);

        engine.handle_midi_input_messages(vec![note_on(0, 60, 100), note_on(1, 60, 100)]);
        render(&mut engine, 1);
        assert_eq!(live_voices(&engine), 2, "两个通道同音高应各自建立声部");

        engine.handle_midi_input_messages(vec![note_off(1, 60)]);
        render(&mut engine, 1);
        assert_eq!(live_voices(&engine), 1, "结束通道 1 不应释放通道 0 的声部");

        engine.handle_midi_input_messages(vec![note_off(0, 60)]);
        render(&mut engine, 30);
        assert_eq!(live_voices(&engine), 0);
    }

    #[test]
    fn sustain_pedal_holds_and_releases_live_notes() {
        let dir = tempfile::tempdir().unwrap();
        let sfz = write_tone(dir.path());
        let mut engine = setup(&sfz);

        engine.handle_midi_input_messages(vec![note_on(5, 60, 100)]);
        render(&mut engine, 1);
        engine.handle_midi_input_messages(vec![
            MidiInputMessage::ControlChange {
                channel: 5,
                controller: 64,
                value: 127,
            },
            note_off(5, 60),
        ]);
        render(&mut engine, 2);
        assert!(live_voices(&engine) > 0, "踏板踩下时 NoteOff 不应释放声部");

        engine.handle_midi_input_messages(vec![MidiInputMessage::ControlChange {
            channel: 5,
            controller: 64,
            value: 0,
        }]);
        render(&mut engine, 30);
        assert_eq!(live_voices(&engine), 0, "松开踏板后声部应释放");
    }

    #[test]
    fn channel_volume_cc_scales_live_output_only() {
        let dir = tempfile::tempdir().unwrap();
        let sfz = write_tone(dir.path());
        let mut engine = setup(&sfz);

        engine.handle_midi_input_messages(vec![note_on(2, 60, 100)]);
        assert!(peak(&render(&mut engine, 1)) > 0.01);

        engine.handle_midi_input_messages(vec![MidiInputMessage::ControlChange {
            channel: 2,
            controller: 7,
            value: 0,
        }]);
        let muted = render(&mut engine, 2);
        assert!(
            peak(&muted[512 * 2..]) < 1e-6,
            "CC7=0 后 live 输出应静音（ramp 完成后）"
        );
        assert!(live_voices(&engine) > 0, "CC7 不应停止声部本身");

        engine.handle_midi_input_messages(vec![MidiInputMessage::ControlChange {
            channel: 2,
            controller: 7,
            value: 127,
        }]);
        let restored = render(&mut engine, 2);
        assert!(peak(&restored[512 * 2..]) > 0.01, "CC7 恢复后应重新有输出");
    }

    #[test]
    fn pitch_bend_changes_live_pitch() {
        let dir = tempfile::tempdir().unwrap();
        let sfz = write_tone(dir.path());
        let mut engine = setup(&sfz);
        engine.handle_midi_input_messages(vec![note_on(0, 60, 100)]);
        render(&mut engine, 1);
        let base = render(&mut engine, 8);
        let base_crossings = zero_crossings(&base);

        engine.handle_midi_input_messages(vec![MidiInputMessage::PitchBend {
            channel: 0,
            value: 16_383,
        }]);
        render(&mut engine, 1);
        let bent = render(&mut engine, 8);
        let bent_crossings = zero_crossings(&bent);
        assert!(
            bent_crossings > base_crossings + 2,
            "上弯音后过零次数应增加：base={base_crossings}, bent={bent_crossings}"
        );
    }

    fn zero_crossings(samples: &[f32]) -> usize {
        let left: Vec<f32> = samples
            .chunks(2)
            .filter_map(|frame| frame.first().copied())
            .collect();
        left.windows(2)
            .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
            .count()
    }

    #[test]
    fn audio_commands_route_to_live_midi_engine() {
        let dir = tempfile::tempdir().unwrap();
        let sfz = write_tone(dir.path());
        let layout = ChannelLayout::from_mask(vec![true; 16]);
        let mut engine = AudioEngine::new(48_000, layout);
        engine
            .synth
            .cpu_synth
            .load_dense_soundfonts(0, &[sfz])
            .unwrap();
        engine.mix.mixer_params.ensure_ap(0);
        let params = engine.mix.mixer_params.clone();
        engine.set_mixer_params(params);

        engine.handle_command(crate::spawn::AudioCommand::MidiInputTarget {
            track: 0,
            channel: 0,
            target_tick: 0,
        });
        engine.handle_command(crate::spawn::AudioCommand::MidiInputMessages {
            messages: vec![note_on(0, 60, 100)],
        });
        assert!(engine.midi_live.engine.is_some());
        assert!(peak(&render(&mut engine, 1)) > 0.01);
        engine.handle_command(crate::spawn::AudioCommand::MidiInputPanic);
        assert!(engine.midi_live.engine.is_none());
        assert_eq!(peak(&render(&mut engine, 1)), 0.0);
    }

    #[test]
    fn panic_silences_live_voices_and_drops_instance() {
        let dir = tempfile::tempdir().unwrap();
        let sfz = write_tone(dir.path());
        let mut engine = setup(&sfz);
        engine.handle_midi_input_messages(vec![note_on(0, 60, 100)]);
        assert!(peak(&render(&mut engine, 1)) > 0.01);
        assert!(engine.midi_live.engine.is_some());

        engine.panic_midi_input();
        assert!(engine.midi_live.engine.is_none(), "panic 应丢弃实时实例");
        let out = render(&mut engine, 2);
        assert_eq!(peak(&out), 0.0, "panic 后不应再有输出");
    }

    struct CaptureInstrument {
        seen: Arc<std::sync::Mutex<Vec<PluginEvent>>>,
    }

    impl InstrumentProcessor for CaptureInstrument {
        fn process(
            &mut self,
            events: &[PluginEvent],
            _out_l: &mut [f32],
            _out_r: &mut [f32],
            _position_samples: u64,
        ) {
            self.seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend_from_slice(events);
        }

        fn into_any(self: Box<Self>) -> Box<dyn std::any::Any + Send> {
            self
        }
    }

    fn block_clock(
        base: Instant,
        block_frame: u64,
        frames: u32,
    ) -> crate::live_timeline::LiveBlockClock {
        crate::live_timeline::LiveBlockClock {
            anchor: crate::live_timeline::OutputClockAnchor {
                instant: base,
                frame: 0,
                sample_rate: 48_000,
            },
            block_frame,
            frames,
        }
    }

    #[test]
    fn live_queue_schedules_events_at_timestamp_offsets_within_block() {
        let dir = tempfile::tempdir().unwrap();
        let sfz = write_tone(dir.path());
        let mut engine = setup(&sfz);
        let (mut tx, rx) = crate::midi_live_queue(16);
        engine.attach_live_midi_queue(rx);
        let base = Instant::now();
        tx.send(TimedLiveMidiMessage {
            at: base,
            message: MidiInputMessage::ControlChange {
                channel: 0,
                controller: 1,
                value: 0,
            },
        });
        tx.send(TimedLiveMidiMessage {
            at: base + Duration::from_millis(4),
            message: note_on(0, 60, 100),
        });
        engine.set_live_block_clock(block_clock(base, 0, 512));
        let out = render(&mut engine, 1);
        // 4ms @48k = 192 帧：事件前必须静音，事件后才开始发声（不再压缩到块首）。
        let early = peak(&out[..(150 * 2)]);
        let late = peak(&out[(250 * 2)..]);
        assert_eq!(early, 0.0, "块首到 4ms 偏移前不应出声");
        assert!(late > 0.001, "4ms 偏移后应开始发声");
    }

    #[test]
    fn live_future_event_waits_for_next_block_instead_of_block_tail() {
        let dir = tempfile::tempdir().unwrap();
        let sfz = write_tone(dir.path());
        let mut engine = setup(&sfz);
        let (mut tx, rx) = crate::midi_live_queue(16);
        engine.attach_live_midi_queue(rx);
        let base = Instant::now();
        // 12ms @48k = 576 帧：落在块 0（512 帧）之后的块 1，偏移 64 帧。
        tx.send(TimedLiveMidiMessage {
            at: base + Duration::from_millis(12),
            message: note_on(0, 60, 100),
        });
        engine.set_live_block_clock(block_clock(base, 0, 512));
        let block0 = render(&mut engine, 1);
        assert_eq!(peak(&block0), 0.0, "未来事件不得在块 0 发声（不夹到块尾）");
        assert!(engine.live_midi_needs_render(), "未来事件应保持待渲染状态");

        engine.set_live_block_clock(block_clock(base, 512, 512));
        let block1 = render(&mut engine, 1);
        let early = peak(&block1[..(40 * 2)]);
        let late = peak(&block1[(100 * 2)..]);
        assert_eq!(early, 0.0, "块 1 在 64 帧偏移前应保持静音");
        assert!(late > 0.001, "块 1 偏移 64 帧后应开始发声");
        assert_eq!(engine.live_midi_schedule_stats().late_events, 0);
    }

    #[test]
    fn live_late_event_plays_at_block_start_and_counts_late() {
        let dir = tempfile::tempdir().unwrap();
        let sfz = write_tone(dir.path());
        let mut engine = setup(&sfz);
        let (mut tx, rx) = crate::midi_live_queue(16);
        engine.attach_live_midi_queue(rx);
        let base = Instant::now();
        tx.send(TimedLiveMidiMessage {
            at: base - Duration::from_millis(2),
            message: note_on(0, 60, 100),
        });
        engine.set_live_block_clock(block_clock(base, 0, 512));
        let out = render(&mut engine, 1);
        assert!(peak(&out[..(64 * 2)]) > 0.001, "迟到事件应立即在块首发声");
        let stats = engine.live_midi_schedule_stats();
        assert_eq!(stats.late_events, 1);
        assert_eq!(stats.late_max_frames, 96);
    }

    #[test]
    fn live_cc_offset_applies_at_scheduled_frame_only() {
        let dir = tempfile::tempdir().unwrap();
        let sfz = write_tone(dir.path());
        let mut engine = setup(&sfz);
        let (mut tx, rx) = crate::midi_live_queue(16);
        engine.attach_live_midi_queue(rx);
        let base = Instant::now();
        tx.send(TimedLiveMidiMessage {
            at: base,
            message: note_on(2, 60, 100),
        });
        // 4ms 处 CC7=0：前 192 帧应有声，之后静音（ramp 完成）。
        tx.send(TimedLiveMidiMessage {
            at: base + Duration::from_millis(4),
            message: MidiInputMessage::ControlChange {
                channel: 2,
                controller: 7,
                value: 0,
            },
        });
        engine.set_live_block_clock(block_clock(base, 0, 512));
        let out = render(&mut engine, 1);
        let before = peak(&out[..(150 * 2)]);
        assert!(before > 0.01, "CC7=0 生效前应有声");
        // CC7 斜坡 10ms（480 帧）从 192 帧开始，块 1 后半应已完全静音。
        engine.set_live_block_clock(block_clock(base, 512, 512));
        let block1 = render(&mut engine, 1);
        assert!(
            peak(&block1[(250 * 2)..]) < 1e-6,
            "CC7=0 应在 4ms 偏移处切换实时 DSP，斜坡结束（672 帧）后静音"
        );
        let stats = engine.live_midi_schedule_stats();
        assert_eq!(stats.late_events, 0);
        assert_eq!(stats.scheduled_events, 2);
    }

    #[test]
    fn live_queue_overflow_resets_state_and_discards_batch() {
        let dir = tempfile::tempdir().unwrap();
        let sfz = write_tone(dir.path());
        let mut engine = setup(&sfz);
        let (mut tx, rx) = crate::midi_live_queue(2);
        engine.attach_live_midi_queue(rx);
        engine.ensure_live_midi_engine();
        tx.send(TimedLiveMidiMessage {
            at: Instant::now(),
            message: note_on(0, 60, 100),
        });
        tx.send(TimedLiveMidiMessage {
            at: Instant::now(),
            message: note_on(0, 64, 100),
        });
        tx.send(TimedLiveMidiMessage {
            at: Instant::now(),
            message: note_on(0, 67, 100),
        });
        engine.drain_live_midi_queue(512);
        assert!(engine.midi_live.engine.is_none(), "溢出后应丢弃直通实例");
        let out = render(&mut engine, 2);
        assert_eq!(peak(&out), 0.0, "溢出批次不得残留发声");
    }

    #[test]
    fn live_queue_routes_plugin_events_with_block_offsets() {
        let layout = ChannelLayout::from_mask(vec![true; 16]);
        let mut engine = AudioEngine::new(48_000, layout);
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut source = crate::instrument::InstrumentSource::new();
        source.chain.push(crate::instrument::InstrumentProc {
            slot_id: 1,
            params: Vec::new(),
            processor: Box::new(CaptureInstrument {
                seen: Arc::clone(&seen),
            }),
        });
        engine.plugins.instruments[0] = Some(source);
        engine.set_midi_input_target(0, 0, 0);
        let (mut tx, rx) = crate::midi_live_queue(16);
        engine.attach_live_midi_queue(rx);
        let base = Instant::now();
        tx.send(TimedLiveMidiMessage {
            at: base,
            message: MidiInputMessage::ControlChange {
                channel: 0,
                controller: 7,
                value: 100,
            },
        });
        tx.send(TimedLiveMidiMessage {
            at: base + Duration::from_millis(4),
            message: note_on(0, 60, 100),
        });
        engine.set_live_block_clock(block_clock(base, 0, 512));
        engine.drain_live_midi_queue(512);
        render(&mut engine, 1);
        let events = seen.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let note_time = events
            .iter()
            .find_map(|e| match e {
                PluginEvent::NoteOn { key: 60, time, .. } => Some(*time),
                _ => None,
            })
            .expect("插件应收到 NoteOn");
        assert!(
            (180..=205).contains(&note_time),
            "4ms 偏移应约 192 帧，实际 {note_time}"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                PluginEvent::Midi {
                    data: [0xB0, 7, 100],
                    ..
                }
            )),
            "插件应收到 CC7"
        );
    }

    #[test]
    fn target_with_plugin_receives_live_midi_events_without_builtin_synth() {
        let layout = ChannelLayout::from_mask(vec![true; 16]);
        let mut engine = AudioEngine::new(48_000, layout);
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut source = crate::instrument::InstrumentSource::new();
        source.chain.push(crate::instrument::InstrumentProc {
            slot_id: 1,
            params: Vec::new(),
            processor: Box::new(CaptureInstrument {
                seen: Arc::clone(&seen),
            }),
        });
        engine.plugins.instruments[0] = Some(source);
        engine.set_midi_input_target(0, 0, 0);

        engine.handle_midi_input_messages(vec![
            note_on(3, 64, 100),
            MidiInputMessage::ControlChange {
                channel: 3,
                controller: 64,
                value: 127,
            },
            MidiInputMessage::PitchBend {
                channel: 3,
                value: 16_383,
            },
            note_off(3, 64),
        ]);
        render(&mut engine, 1);
        assert!(
            engine.midi_live.engine.is_none(),
            "插件目标不应创建内置实时合成实例"
        );
        let events = seen.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert!(events.iter().any(|e| matches!(
            e,
            PluginEvent::NoteOn { channel: 0, key: 64, velocity, .. }
            if (*velocity - 100.0 / 127.0).abs() < 1e-6
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            PluginEvent::Midi {
                data: [0xB0, 64, 127],
                ..
            }
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            PluginEvent::Midi {
                data: [0xE0, 0x7F, 0x7F],
                ..
            }
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            PluginEvent::NoteOff {
                channel: 0,
                key: 64,
                ..
            }
        )));

        // panic 对仍按住的键补 NoteOff 与 CC123/120/121。
        engine.handle_midi_input_messages(vec![note_on(3, 67, 90)]);
        engine.panic_midi_input();
        render(&mut engine, 1);
        let events = seen.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, PluginEvent::NoteOff { key: 67, .. }))
        );
        assert!(events.iter().any(|e| matches!(
            e,
            PluginEvent::Midi {
                data: [0xB0, 123, 0],
                ..
            }
        )));
    }
}
