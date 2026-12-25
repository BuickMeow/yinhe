//! MIDI 输入管理：连接状态对齐 + 实时直通 + 实时录音 + 步进输入。
//!
//! 每帧由 main_loop 调用 [App::poll_midi_input]：
//! - 设置未选设备 → 断开连接并释放实时直通；选中设备 → 打开连接（设备名变化时重连）；
//! - 当前写入轨道/通道变化 → 向音频引擎下发实时直通目标与初始自动化采样点；
//! - 连接存活 → 按时间戳消费缓冲里的事件：
//!   - 直通：全部通道消息直接发给独立实时 MIDI 引擎/目标插件，不经过试听会话，
//!     支持踏板/弯音/音色/重音/多通道；
//!   - 录音：用事件时间戳（不再用 UI 取消息的时刻）落点，按 `(通道, 音高)` FIFO
//!     配对 NoteOn/NoteOff，支持同键重音；
//!   - 步进输入：NoteOn 在当前光标处写入默认长度音符并前进一步。

use std::collections::{HashMap, VecDeque};
use std::time::Instant;

use rust_i18n::t;

use crate::app::App;
use yinhe_audio::{MidiInputMessage, TimedLiveMidiMessage};
use yinhe_editor_core::history::UndoAction;
use yinhe_midi_io::{MidiEvent, TimedMidiEvent};

/// 实时 MIDI 队列容量：按 2M msg/s 与 256 帧（5.33ms）块估算约 10.7k 条/块，
/// 留约 6 块缓冲余量；队列满时丢弃并触发引擎 panic 复位，防止卡音。
const MIDI_LIVE_QUEUE_CAPACITY: usize = 65_536;

/// 录音状态（App::midi_recording 存活期间有效）。
pub(crate) struct RecordingState {
    /// 录音开始墙钟时刻（tick 由 tempo map 从它换算）。
    pub started_at: Instant,
    /// 录音起点对应歌曲时间（秒），tempo map 换算基准。
    pub start_secs: f64,
    /// `(输入通道, 音高)` → 当前按住的音符 FIFO（NoteOff 闭合最早未闭合的那个）。
    pub pending: HashMap<(u8, u8), VecDeque<PendingRecordingNote>>,
    /// 录音期间全部编辑动作（停止时合并为 Composite 一次提交 undo）。
    pub undo_actions: Vec<UndoAction>,
    /// 录音开始时的编辑快照（undo 恢复用）。
    pub before_snapshot: yinhe_editor_core::history::EditSnapshot,
}

/// 录音中按住的音符（待 NoteOff 闭合 gate）。
#[derive(Clone, Copy, Debug)]
pub(crate) struct PendingRecordingNote {
    pub key: u8,
    pub start_tick: u32,
    pub track: u16,
    pub note_id: u32,
}

/// MIDI 解析事件 → 音频实时直通消息（系统消息暂不透传）。
fn midi_to_live_message(ev: &MidiEvent) -> Option<MidiInputMessage> {
    Some(match *ev {
        MidiEvent::NoteOn {
            channel,
            key,
            velocity,
        } => MidiInputMessage::NoteOn {
            channel,
            key,
            velocity,
        },
        MidiEvent::NoteOff { channel, key } => MidiInputMessage::NoteOff { channel, key },
        MidiEvent::ControlChange {
            channel,
            controller,
            value,
        } => MidiInputMessage::ControlChange {
            channel,
            controller,
            value,
        },
        MidiEvent::ProgramChange { channel, program } => {
            MidiInputMessage::ProgramChange { channel, program }
        }
        MidiEvent::ChannelPressure { channel, value } => {
            MidiInputMessage::ChannelPressure { channel, value }
        }
        MidiEvent::PolyphonicPressure {
            channel,
            key,
            value,
        } => MidiInputMessage::PolyphonicPressure {
            channel,
            key,
            value,
        },
        MidiEvent::PitchBend { channel, value } => MidiInputMessage::PitchBend { channel, value },
        MidiEvent::System { .. } => return None,
    })
}

fn push_pending(
    pending: &mut HashMap<(u8, u8), VecDeque<PendingRecordingNote>>,
    channel: u8,
    key: u8,
    note: PendingRecordingNote,
) {
    pending.entry((channel, key)).or_default().push_back(note);
}

fn pop_pending(
    pending: &mut HashMap<(u8, u8), VecDeque<PendingRecordingNote>>,
    channel: u8,
    key: u8,
) -> Option<PendingRecordingNote> {
    let queue = pending.get_mut(&(channel, key))?;
    let note = queue.pop_front();
    if queue.is_empty() {
        pending.remove(&(channel, key));
    }
    note
}

fn held_note_on(held: &mut HashMap<u8, u8>, key: u8) {
    let count = held.entry(key).or_insert(0);
    *count = count.saturating_add(1);
}

fn held_note_off(held: &mut HashMap<u8, u8>, key: u8) {
    let remove = held.get(&key).is_some_and(|&count| count <= 1);
    if remove {
        held.remove(&key);
    } else if let Some(count) = held.get_mut(&key) {
        *count -= 1;
    }
}

impl App {
    /// 每帧调用：对齐 MIDI 输入连接/直通目标并消费事件。
    pub(crate) fn poll_midi_input(&mut self) {
        self.sync_midi_connection();
        self.sync_midi_target();
        self.consume_midi_events();
    }

    /// 按设备选择对齐连接：未选 → 断开；设备名变化 → 重连。
    fn sync_midi_connection(&mut self) {
        let device = self.settings.audio_mut().midi_input_device.clone();
        if device.is_none() {
            if self.audio.midi_input.take().is_some() {
                self.stop_midi_input_monitoring();
                self.audio.midi_connected_device = None;
            }
            return;
        }
        let Some(name) = device else {
            return;
        };
        if self.audio.midi_connected_device.as_deref() != Some(name.as_str()) {
            let was_connected =
                self.audio.midi_input.is_some() || self.audio.midi_live_target_sent.is_some();
            if was_connected {
                self.stop_midi_input_monitoring();
            }
            self.audio.midi_input = None;
            // 音频引擎存在时同时挂一条 CoreMIDI 回调 → 音频线程的独立无锁队列；
            // UI 队列只服务录音/和弦显示，不再参与发声调度。
            let opened = if self.audio.state.handle.is_some() {
                let (mut sender, rx) = yinhe_audio::midi_live_queue(MIDI_LIVE_QUEUE_CAPACITY);
                let result = yinhe_midi_io::MidiInputStream::open_with(
                    &name,
                    Some(move |item: &yinhe_midi_io::TimedMidiEvent| {
                        if let Some(message) = midi_to_live_message(&item.event) {
                            sender.send(TimedLiveMidiMessage {
                                at: item.instant,
                                message,
                            });
                        }
                    }),
                );
                if result.is_ok()
                    && let Some(audio) = self.audio.state.handle.as_ref()
                {
                    audio
                        .handle
                        .send(yinhe_audio::AudioCommand::MidiLiveQueue { rx });
                }
                result.ok()
            } else {
                yinhe_midi_io::MidiInputStream::open(&name).ok()
            };
            self.audio.midi_input = opened;
            self.audio.midi_connected_device = if self.audio.midi_input.is_some() {
                Some(name)
            } else {
                None // 打开失败（设备刚拔出），下帧重试
            };
        }
    }

    /// 向音频引擎发送实时 MIDI 紧急释放并清空本地直通状态。
    fn stop_midi_input_monitoring(&mut self) {
        self.send_audio_midi_panic();
        self.audio.midi_live_target_sent = None;
        self.audio.midi_thru_keys.clear();
    }

    fn send_audio_midi_panic(&self) {
        if let Some(audio) = self.audio.state.handle.as_ref() {
            audio.handle.send(yinhe_audio::AudioCommand::MidiInputPanic);
        }
    }

    /// 当前写入轨道及其初始自动化采样点（无 MIDI 轨返回 None）。
    fn current_midi_target(&self) -> Option<(u16, u8, u32)> {
        let idx = self.docs.workspace().active_doc?;
        let doc = self.docs.workspace().documents.get(idx)?;
        let track_idx = self.current_write_track();
        let track = doc.data.model.tracks.get(track_idx as usize)?;
        if track.kind != yinhe_core::TrackKind::Midi {
            return None;
        }
        Some((
            track_idx,
            track.global_channel(),
            self.current_preview_tick(),
        ))
    }

    /// 对齐音频引擎的实时直通目标：轨道/通道变化或引擎重建后重发目标。
    fn sync_midi_target(&mut self) {
        if self.audio.state.handle.is_none() {
            // 引擎尚未创建/已销毁：清空标记，新引擎就绪后上一帧的 target 会重发。
            self.audio.midi_live_target_sent = None;
            return;
        }
        if self.audio.midi_input.is_none() {
            return;
        }
        let target = self.current_midi_target();
        let key = target.map(|(track, channel, _)| (track, channel));
        let sent = self.audio.midi_live_target_sent;
        if sent == key {
            return;
        }
        if sent.is_some() {
            self.send_audio_midi_panic();
            self.audio.midi_thru_keys.clear();
        }
        self.audio.midi_live_target_sent = key;
        if let Some((track, channel, target_tick)) = target
            && let Some(audio) = self.audio.state.handle.as_ref()
        {
            audio
                .handle
                .send(yinhe_audio::AudioCommand::MidiInputTarget {
                    track,
                    channel,
                    target_tick,
                });
        }
    }

    /// 开始 MIDI 录音：记录起点（光标 tick + tempo map 时间），清空 pending。
    pub(crate) fn start_recording(&mut self) {
        if self.audio.midi_recording.is_some() {
            return;
        }
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let start_tick = self.last_cursor_tick.unwrap_or(0.0).max(0.0) as u32;
        let tempo_map = &self.docs.workspace_mut().documents[idx]
            .data
            .model
            .tempo_map;
        let start_secs = tempo_map.tick_to_seconds(start_tick as u64);
        let before_snapshot = self.docs.workspace_mut().documents[idx].capture_snapshot();
        self.audio.midi_recording = Some(RecordingState {
            started_at: Instant::now(),
            start_secs,
            pending: HashMap::new(),
            undo_actions: Vec::new(),
            before_snapshot,
        });
    }

    /// 停止 MIDI 录音：闭合残留音符、合并 undo、刷新视图。
    pub(crate) fn stop_recording(&mut self) {
        let Some(state) = self.audio.midi_recording.take() else {
            return;
        };
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let mut undo_actions = state.undo_actions;

        // 残留未松开的键：用停止时刻闭合 gate
        let end_secs = state.start_secs + state.started_at.elapsed().as_secs_f64();
        let end_tick = self.tick_at_secs(end_secs, idx);
        for p in state.pending.values().flatten() {
            if let Some(a) = self.docs.workspace_mut().documents[idx].set_note_end_tick(
                p.key,
                p.start_tick,
                p.track,
                p.note_id,
                end_tick,
            ) {
                undo_actions.push(a);
            }
        }

        if undo_actions.is_empty() {
            return;
        }
        let doc = &mut self.docs.workspace_mut().documents[idx];
        doc.push_undo(
            UndoAction::Composite(undo_actions),
            t!("undo.record").as_ref(),
            state.before_snapshot,
        );
        doc.data.bump_revision();
        doc.edit.pianoroll_view.base.dirty = true;
        doc.edit.arrange_view.base.dirty = true;
        self.notify_notes_changed();
    }

    /// 消费连接缓冲中的带时间戳事件：直通音频 + 录音 + 步进输入。
    fn consume_midi_events(&mut self) {
        let events = match self.audio.midi_input.as_mut() {
            Some(stream) => stream.drain(),
            None => return,
        };
        if events.is_empty() {
            return;
        }
        for TimedMidiEvent { instant, event, .. } in events {
            match event {
                MidiEvent::NoteOn {
                    channel,
                    key,
                    velocity,
                } => {
                    held_note_on(&mut self.audio.midi_thru_keys, key);
                    if self.audio.midi_recording.is_some() {
                        self.handle_recording_note_on(channel, key, velocity, instant);
                    } else if self.audio.step_input {
                        self.handle_step_input_note_on(key, velocity);
                    }
                }
                MidiEvent::NoteOff { channel, key } => {
                    held_note_off(&mut self.audio.midi_thru_keys, key);
                    if self.audio.midi_recording.is_some() {
                        self.handle_recording_note_off(channel, key, instant);
                    }
                }
                _ => {}
            }
        }
    }

    /// 录音 NoteOn：按事件时间戳写入当前轨（gate=1 占位），记录 id 待闭合。
    fn handle_recording_note_on(&mut self, channel: u8, key: u8, velocity: u8, instant: Instant) {
        let Some(started_at) = self
            .audio
            .midi_recording
            .as_ref()
            .map(|state| state.started_at)
        else {
            return;
        };
        if instant < started_at {
            // 录音开始前已经发生、只是晚被 UI 消费的事件不写入。
            return;
        }
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let track = self.current_write_track();
        let start_tick = self.recording_tick_at(instant, idx);
        let note = yinhe_core::NoteEvent {
            id: 0,
            start_tick,
            end_tick: start_tick + 1,
            key,
            velocity,
        };
        let action = self.docs.workspace_mut().documents[idx].add_note(track, note);
        let Some(action) = action else {
            return;
        };
        let (note_id, start_tick, track) = match &action {
            UndoAction::Notes(d) => {
                let n = &d.after[0].0;
                (n.id, n.start_tick, n.track)
            }
            _ => return,
        };
        let Some(state) = &mut self.audio.midi_recording else {
            return;
        };
        push_pending(
            &mut state.pending,
            channel,
            key,
            PendingRecordingNote {
                key,
                start_tick,
                track,
                note_id,
            },
        );
        state.undo_actions.push(action);
        let doc = &mut self.docs.workspace_mut().documents[idx];
        doc.data.bump_revision();
        doc.edit.pianoroll_view.base.dirty = true;
        doc.edit.arrange_view.base.dirty = true;
        self.notify_notes_changed();
    }

    /// 录音 NoteOff：按事件时间戳闭合该 `(channel, key)` 最早未闭合的音符。
    fn handle_recording_note_off(&mut self, channel: u8, key: u8, instant: Instant) {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let end_tick = self.recording_tick_at(instant, idx);
        let Some(p) = ({
            let Some(state) = &mut self.audio.midi_recording else {
                return;
            };
            pop_pending(&mut state.pending, channel, key)
        }) else {
            return;
        };
        let action = self.docs.workspace_mut().documents[idx].set_note_end_tick(
            p.key,
            p.start_tick,
            p.track,
            p.note_id,
            end_tick,
        );
        if let Some(a) = action
            && let Some(state) = &mut self.audio.midi_recording
        {
            state.undo_actions.push(a);
        }
        let doc = &mut self.docs.workspace_mut().documents[idx];
        doc.data.bump_revision();
        doc.edit.pianoroll_view.base.dirty = true;
        doc.edit.arrange_view.base.dirty = true;
        self.notify_notes_changed();
    }

    /// 步进输入 NoteOn：在光标处写入一个默认长度（四分音符）音符并前进一个步长。
    fn handle_step_input_note_on(&mut self, key: u8, velocity: u8) {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let Some(cursor) = self.docs.workspace_mut().documents[idx].edit.cursor_tick else {
            return;
        };
        let track = self.current_write_track();
        let step = self.docs.workspace_mut().documents[idx]
            .data
            .model
            .meta
            .ppq
            .max(1);
        let start = cursor.max(0.0) as u32;
        let note = yinhe_core::NoteEvent {
            id: 0,
            start_tick: start,
            end_tick: start + step,
            key,
            velocity,
        };
        self.add_note_with_undo(track, note);
        // 前进一个步长（光标与跨视图同步 tick）
        let next = (start + step) as f64;
        self.docs.workspace_mut().documents[idx].edit.cursor_tick = Some(next);
        self.last_cursor_tick = Some(next);
    }

    /// 事件瞬时对应的歌曲 tick：录音起点 + 事件相对时间（tempo map 换算）。
    fn recording_tick_at(&self, instant: Instant, doc_idx: usize) -> u32 {
        let Some(state) = &self.audio.midi_recording else {
            return 0;
        };
        let elapsed = instant
            .saturating_duration_since(state.started_at)
            .as_secs_f64();
        self.tick_at_secs(state.start_secs + elapsed, doc_idx)
    }

    /// 歌曲时间（秒）→ tick（tempo map 换算）。
    fn tick_at_secs(&self, secs: f64, doc_idx: usize) -> u32 {
        let tempo_map = &self.docs.workspace().documents[doc_idx]
            .data
            .model
            .tempo_map;
        tempo_map.tick_at_time(secs).max(0.0) as u32
    }

    /// 当前写入目标轨（主音轨；无选中时回退第一个非 Conductor 轨；无文档时回退 0）。
    pub(crate) fn current_write_track(&self) -> u16 {
        self.docs
            .workspace()
            .active_doc
            .and_then(|i| self.docs.workspace().documents.get(i))
            .and_then(|d| d.edit.write_track())
            .unwrap_or(0)
    }

    /// 直通初始自动化采样点：当前光标 tick。
    fn current_preview_tick(&self) -> u32 {
        self.last_cursor_tick.unwrap_or(0.0).max(0.0) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(key: u32) -> PendingRecordingNote {
        PendingRecordingNote {
            key: key as u8,
            start_tick: key,
            track: 0,
            note_id: key,
        }
    }

    #[test]
    fn midi_to_live_covers_all_channel_messages_and_skips_system() {
        let messages = [
            MidiEvent::NoteOn {
                channel: 1,
                key: 60,
                velocity: 100,
            },
            MidiEvent::NoteOff {
                channel: 2,
                key: 61,
            },
            MidiEvent::ControlChange {
                channel: 3,
                controller: 64,
                value: 127,
            },
            MidiEvent::ProgramChange {
                channel: 4,
                program: 42,
            },
            MidiEvent::ChannelPressure {
                channel: 5,
                value: 90,
            },
            MidiEvent::PolyphonicPressure {
                channel: 6,
                key: 62,
                value: 70,
            },
            MidiEvent::PitchBend {
                channel: 7,
                value: 0x3000,
            },
        ];
        for ev in messages {
            assert!(
                midi_to_live_message(&ev).is_some(),
                "通道消息必须进入实时直通: {ev:?}"
            );
        }
        let sys = MidiEvent::System {
            status: 0xF0,
            data: vec![0xF0, 0xF7],
        };
        assert!(midi_to_live_message(&sys).is_none());
    }

    #[test]
    fn held_keys_union_channels_and_support_overlap() {
        let mut held = HashMap::new();
        held_note_on(&mut held, 60);
        held_note_on(&mut held, 60);
        held_note_on(&mut held, 64);
        assert_eq!(held.get(&60), Some(&2));
        assert_eq!(held.get(&64), Some(&1));

        held_note_off(&mut held, 60);
        assert_eq!(held.get(&60), Some(&1), "一个通道先松开时同键仍在按");
        held_note_off(&mut held, 60);
        assert!(!held.contains_key(&60));
        held_note_off(&mut held, 64);
        assert!(held.is_empty());
        held_note_off(&mut held, 64);
        assert!(held.is_empty(), "多余 NoteOff 不得下溢");
    }

    #[test]
    fn recording_pending_pairs_repeated_key_and_channels_fifo() {
        let mut pending: HashMap<(u8, u8), VecDeque<PendingRecordingNote>> = HashMap::new();
        push_pending(&mut pending, 0, 60, note(0));
        push_pending(&mut pending, 0, 60, note(1));
        push_pending(&mut pending, 1, 60, note(2));

        assert_eq!(pop_pending(&mut pending, 0, 60).map(|p| p.note_id), Some(0));
        assert_eq!(pop_pending(&mut pending, 0, 60).map(|p| p.note_id), Some(1));
        assert_eq!(pop_pending(&mut pending, 1, 60).map(|p| p.note_id), Some(2));
        assert!(pop_pending(&mut pending, 0, 60).is_none());
        assert!(pending.is_empty(), "弹出的空队列必须移除");
    }
}
