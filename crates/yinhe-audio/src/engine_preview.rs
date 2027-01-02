//! 引擎的试听预览接线：会话隔离调度、内置/插件统一时钟、混音注入。
//!
//! 预览音频不单独叠加到主输出：内置预览合成器输出与插件乐器输出都写进
//! mixer 的 per-channel 缓冲，与播放共用通道 DSP / insert / 推子 / master。
//! 所有乐器音符共享同一 `preview_clock`，不同会话（PR 手势、MIDI 单键）
//! 互不干扰，结束会话只释放该会话自己的声音。

use crate::channel::ChaseSkip;
use crate::engine::AudioEngine;
use crate::engine_render::{MidiMessages, event_to_midi};
use crate::preview_engine::{PreviewEngine, PreviewNoteIn};
use crate::spawn::{PreviewNoteParams, PreviewSession};
use std::path::PathBuf;

/// 把清洗后的通道自动化状态展开成插件 MIDI 报文（用于 NoteOn 同刻发送）。
fn preview_state_midi_events(state: &crate::channel::ChannelState, channel: u8) -> Vec<[u8; 3]> {
    let midi_channel = channel & 0x0F;
    let skip = ChaseSkip::default();
    let mut out = Vec::new();
    for ev in state.events_to_send(channel as usize, &skip) {
        let mut msgs = MidiMessages::default();
        event_to_midi(&ev, midi_channel, &mut msgs);
        out.extend_from_slice(msgs.as_slice());
    }
    out
}

impl AudioEngine {
    /// 注入预览合成器（`init_engine` 创建后调用；测试可不设置）。
    pub(crate) fn set_preview_engine(&mut self, preview: PreviewEngine) {
        self.synth.preview = Some(preview);
    }

    /// 是否有预览音在响（含待触发、内置余音与待触发/已触发插件预览）。
    pub(crate) fn previewing(&self) -> bool {
        self.synth.preview.as_ref().is_some_and(|p| p.previewing())
            || !self.plugins.plugin_previews.is_empty()
            || self.live_midi_needs_render()
    }

    /// 设置/替换一个试听会话的音符组。
    ///
    /// 同会话旧音符先结束；所有音符按统一预览时钟与整组最早目标 tick 对齐，
    /// 内置音源与乐器插件共享同一个时间原点；目标位置自动化状态逐个跟随后
    /// 清洗掉 CC64（避免编辑试听被延音踏板 hold 住）。
    pub(crate) fn apply_preview_notes(
        &mut self,
        session: PreviewSession,
        notes: Vec<PreviewNoteParams>,
    ) {
        // 先结束本会话旧声音（替换语义；不误伤其他会话）。
        self.end_preview_session(session);
        if notes.is_empty() {
            return;
        }

        // 按通道分组做增量 chase；每个音符对应其目标位置的通道状态。
        let mut states: Vec<Option<crate::channel::ChannelState>> = vec![None; notes.len()];
        let mut groups: Vec<(u32, Vec<usize>)> = Vec::new();
        for (idx, n) in notes.iter().enumerate() {
            let ch = u32::from(n.channel);
            match groups.iter_mut().find(|(c, _)| *c == ch) {
                Some((_, list)) => list.push(idx),
                None => groups.push((ch, vec![idx])),
            }
        }
        let cc_events = self.playback.cc_events.clone();
        for (ch, mut indices) in groups {
            indices.sort_by_key(|&i| notes[i].target_tick);
            let targets: Vec<u32> = indices.iter().map(|&i| notes[i].target_tick).collect();
            let chased = crate::preview_engine::chase_channel_states(&cc_events, ch, &targets);
            for (idx, mut state) in indices.into_iter().zip(chased) {
                // 编辑试听忽略工程 CC64 踏板（发送 CC64=0），其余状态照常跟随。
                state.sanitize_for_preview();
                states[idx] = Some(state);
            }
        }

        let target_samples: Vec<u64> = notes
            .iter()
            .map(|n| self.tick_to_sample(n.target_tick))
            .collect();
        let min_target_sample = target_samples.iter().min().copied().unwrap_or(0);
        let base = self.preview_clock;

        let mut builtin_inputs = Vec::new();
        let mut plugin_notes = Vec::new();
        for (i, n) in notes.into_iter().enumerate() {
            let dense = self.channel_layout.dense_for(n.channel as usize);
            if dense == u32::MAX {
                continue;
            }
            let channel_dense = dense;
            let target_sample = target_samples[i];
            let trigger_at = base.saturating_add(target_sample.saturating_sub(min_target_sample));
            let duration = if n.duration_ticks > 0 {
                let end = self.tick_to_sample(n.target_tick.saturating_add(n.duration_ticks));
                Some(end.saturating_sub(target_sample))
            } else {
                None
            };
            let state = states[i].take().unwrap_or_default();

            let own_lc_dense = self.channel_layout.track_lc_dense(n.track as usize);
            let host_dense = if own_lc_dense != u32::MAX {
                own_lc_dense
            } else {
                channel_dense
            };
            let has_plugin = self
                .plugins
                .instruments
                .get(host_dense as usize)
                .is_some_and(|s| s.is_some());
            if has_plugin {
                let midi_channel = n.channel & 0x0F;
                plugin_notes.push(crate::engine::PluginPreviewNote {
                    session,
                    dense: host_dense as usize,
                    midi_channel,
                    key: n.key,
                    velocity: n.velocity,
                    on_sample: trigger_at,
                    off_sample: duration.map(|d| trigger_at.saturating_add(d)),
                    state_events: preview_state_midi_events(&state, n.channel),
                    triggered: false,
                });
            } else {
                let synth_params = self
                    .playback
                    .yin_model
                    .as_ref()
                    .map(|m| m.synth_params_at(n.channel as usize))
                    .unwrap_or_default();
                builtin_inputs.push(PreviewNoteIn {
                    session,
                    channel: n.channel,
                    track: n.track,
                    key: n.key,
                    velocity: n.velocity,
                    duration,
                    state,
                    synth_params,
                    trigger_at,
                });
            }
        }

        if !plugin_notes.is_empty() {
            self.plugins.plugin_previews.extend(plugin_notes);
        }
        if !builtin_inputs.is_empty()
            && let Some(preview) = self.synth.preview.as_mut()
        {
            preview.preview_notes(builtin_inputs);
        }
    }

    /// 结束单个试听会话（未触发取消，已触发正常 NoteOff/释放）。
    pub(crate) fn end_preview_session(&mut self, session: PreviewSession) {
        let now = self.preview_clock;
        if let Some(preview) = self.synth.preview.as_mut() {
            preview.end_session(session, now);
        }
        self.stop_plugin_preview_session(session);
    }

    /// 结束全部试听会话（内置 + 插件）。
    pub(crate) fn stop_preview_all(&mut self) {
        let now = self.preview_clock;
        if let Some(preview) = self.synth.preview.as_mut() {
            preview.stop_all(now);
        }
        self.stop_all_plugin_previews();
    }

    /// 预览音色加载（yinhe 后端，按 dense 槽位；与主引擎共享 key map）。
    pub(crate) fn load_preview_yinhe_soundfonts(
        &mut self,
        denses: &[u32],
        paths: &[PathBuf],
    ) -> Result<(), String> {
        match self.synth.preview.as_mut() {
            Some(p) => p.load_yinhe_soundfonts(denses, paths),
            None => Ok(()),
        }
    }

    /// 把预览音频累加进 mixer 通道缓冲，并推进统一预览时钟。
    ///
    /// 返回 true 表示本块写了内置预览音频（调用方据此保守地把混音台通道
    /// 置为活跃，避免空闲通道跳过误伤预览）；插件预览在 `render_idle`/
    /// `render_span` 中已直接写通道，不需要这里标记。
    pub(crate) fn inject_preview(&mut self, frames: usize) -> bool {
        let start = self.preview_clock;
        let active = if let Some(preview) = self.synth.preview.as_mut()
            && preview.previewing()
        {
            preview.render_add(self.mix.mixer.buffers_mut(), frames, start);
            true
        } else {
            false
        };
        self.preview_clock = start.saturating_add(frames as u64);
        active
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use yinhe_core::{ConductorData, ProjectMeta, TrackData, YinModel};
    use yinhe_mixer::{InstrumentProcessor, PluginEvent};
    use yinhe_types::{AutomationEvent, AutomationLane, AutomationTarget, SegmentShape};

    struct CaptureInstrument {
        seen: Arc<Mutex<Vec<PluginEvent>>>,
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

    fn install_capture(engine: &mut AudioEngine, dense: usize, seen: Arc<Mutex<Vec<PluginEvent>>>) {
        let mut source = crate::instrument::InstrumentSource::new();
        source.chain.push(crate::instrument::InstrumentProc {
            slot_id: 1,
            params: Vec::new(),
            processor: Box::new(CaptureInstrument { seen }),
        });
        engine.plugins.instruments[dense] = Some(source);
    }

    fn make_model() -> YinModel {
        let conductor = ConductorData {
            tempo: AutomationLane {
                target: AutomationTarget::Tempo,
                track: 0,
                events: vec![AutomationEvent {
                    id: 0,
                    tick: 0,
                    value: 120.0,
                    shape: SegmentShape::Step,
                }],
            },
            time_sig: Vec::new(),
            key_sig: Vec::new(),
            markers: Vec::new(),
            lyrics: Vec::new(),
            chord: Vec::new(),
        };
        let mut t0 = TrackData::new(0, 0);
        t0.automation_lanes = vec![AutomationLane {
            target: AutomationTarget::CC { controller: 64 },
            track: 0,
            events: vec![AutomationEvent {
                id: 0,
                tick: 0,
                value: 1.0,
                shape: SegmentShape::Step,
            }],
        }];
        let t1 = TrackData::new(1, 1);
        let mut model = YinModel {
            conductor: Arc::new(conductor),
            tracks: vec![Arc::new(t0), Arc::new(t1)],
            meta: ProjectMeta {
                ppq: 480,
                ..ProjectMeta::default()
            },
            ..Default::default()
        };
        model.rebuild();
        model
    }

    /// 回归：同一试听会话里内置音源与插件共享整组最早 tick 的时间原点；
    /// 插件在 NoteOn 同刻收到目标自动化状态，但 CC64 被清洗为 0（不继承踏板）。
    #[test]
    fn preview_session_shares_time_origin_and_strips_sustain_for_plugin() {
        let layout = crate::channel_layout::ChannelLayout::from_mask(vec![true; 16]);
        let mut engine = AudioEngine::new(48_000, layout.clone());
        engine.set_preview_engine(PreviewEngine::new(&layout, 48_000, 0));
        engine.load_model(&Arc::new(make_model()));
        let seen = Arc::new(Mutex::new(Vec::new()));
        install_capture(&mut engine, 0, Arc::clone(&seen));
        engine.preview_clock = 1000;
        engine.apply_preview_notes(
            7,
            vec![
                PreviewNoteParams {
                    track: 0,
                    channel: 0,
                    key: 60,
                    velocity: 100,
                    target_tick: 0,
                    duration_ticks: 0,
                },
                PreviewNoteParams {
                    track: 1,
                    channel: 1,
                    key: 64,
                    velocity: 100,
                    target_tick: 240,
                    duration_ticks: 0,
                },
            ],
        );
        assert_eq!(engine.plugins.plugin_previews.len(), 1);
        assert_eq!(
            engine.plugins.plugin_previews[0].on_sample, 1000,
            "插件音符以整组最早 tick 为原点"
        );
        let builtin = engine.synth.preview.as_ref().unwrap();
        assert_eq!(
            builtin.pending_triggers(),
            vec![1000 + 12_000],
            "内置音符在同一时钟上按与最早 tick 的差错开（240 tick @120bpm/48k = 12000 sample）"
        );

        // 渲染一块触发插件 NoteOn，检查同刻控制状态。
        let mut out = vec![0.0f32; 512 * 2];
        engine.render_idle(&mut out);
        let events = seen.lock().unwrap().clone();
        assert!(
            events.iter().any(|e| matches!(
                e,
                PluginEvent::Midi {
                    time: 0,
                    data: [0xB0, 64, 0]
                }
            )),
            "插件试听必须发送 CC64=0，不能继承工程的 127 踏板：{events:?}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, PluginEvent::NoteOn { key: 60, .. }))
        );
        assert!(!events.iter().any(|e| matches!(
            e,
            PluginEvent::Midi {
                data: [0xB0, 64, 127],
                ..
            }
        )));

        // 结束会话：插件已触发音符收到 NoteOff，内置待触发音符取消。
        engine.end_preview_session(7);
        assert!(engine.plugins.plugin_previews.is_empty());
        let builtin = engine.synth.preview.as_ref().unwrap();
        assert!(builtin.pending_triggers().is_empty());
        engine.render_idle(&mut out);
        let events = seen.lock().unwrap().clone();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, PluginEvent::NoteOff { key: 60, .. })),
            "结束会话应对已触发插件音符发 NoteOff：{events:?}"
        );
    }

    /// 结束一个会话只清除该会话的插件预览，不影响其他会话。
    #[test]
    fn preview_end_session_isolates_plugin_sessions() {
        let layout = crate::channel_layout::ChannelLayout::from_mask(vec![true; 16]);
        let mut engine = AudioEngine::new(48_000, layout.clone());
        engine.set_preview_engine(PreviewEngine::new(&layout, 48_000, 0));
        engine.load_model(&Arc::new(make_model()));
        let seen = Arc::new(Mutex::new(Vec::new()));
        install_capture(&mut engine, 0, Arc::clone(&seen));
        let note = |key| PreviewNoteParams {
            track: 0,
            channel: 0,
            key,
            velocity: 100,
            target_tick: 0,
            duration_ticks: 0,
        };
        engine.apply_preview_notes(11, vec![note(60)]);
        engine.apply_preview_notes(12, vec![note(64)]);
        assert_eq!(engine.plugins.plugin_previews.len(), 2);
        engine.end_preview_session(11);
        assert_eq!(engine.plugins.plugin_previews.len(), 1);
        assert_eq!(engine.plugins.plugin_previews[0].key, 64);
        assert_eq!(engine.plugins.plugin_previews[0].session, 12);
        engine.stop_preview_all();
        assert!(engine.plugins.plugin_previews.is_empty());
    }

    /// 同类人化替换/重随机：同一会话提交新组时必须结束旧组待触发与已响音符，
    /// 新组只保留自己的触发；走带暂停会清理全部试听音。
    #[test]
    fn same_session_replacement_drops_old_pending_and_releases_old_voices() {
        let layout = crate::channel_layout::ChannelLayout::from_mask(vec![true; 16]);
        let mut engine = AudioEngine::new(48_000, layout.clone());
        engine.set_preview_engine(PreviewEngine::new(&layout, 48_000, 0));
        engine.load_model(&Arc::new(make_model()));
        let seen = Arc::new(Mutex::new(Vec::new()));
        install_capture(&mut engine, 0, Arc::clone(&seen));
        engine.preview_clock = 2000;
        let old = vec![
            PreviewNoteParams {
                track: 0,
                channel: 0,
                key: 60,
                velocity: 100,
                target_tick: 0,
                duration_ticks: 0,
            },
            PreviewNoteParams {
                track: 1,
                channel: 1,
                key: 64,
                velocity: 100,
                target_tick: 240,
                duration_ticks: 0,
            },
        ];
        engine.apply_preview_notes(77, old);
        let builtin = engine.synth.preview.as_ref().unwrap();
        assert_eq!(builtin.pending_triggers(), vec![2000 + 12_000]);
        let mut out = vec![0.0f32; 512 * 2];
        engine.render_idle(&mut out);
        let events = seen.lock().unwrap().clone();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, PluginEvent::NoteOn { key: 60, .. })),
            "旧组插件音符应先触发：{events:?}"
        );
        seen.lock().unwrap().clear();
        let base = engine.preview_clock;

        // 同一会话重随机/调参：替换为新组。
        engine.apply_preview_notes(
            77,
            vec![
                PreviewNoteParams {
                    track: 0,
                    channel: 0,
                    key: 67,
                    velocity: 90,
                    target_tick: 0,
                    duration_ticks: 0,
                },
                PreviewNoteParams {
                    track: 1,
                    channel: 1,
                    key: 72,
                    velocity: 90,
                    target_tick: 0,
                    duration_ticks: 0,
                },
            ],
        );
        let builtin = engine.synth.preview.as_ref().unwrap();
        assert_eq!(
            builtin.pending_triggers(),
            vec![base],
            "旧组待触发 key64 必须被清除，只保留新组 key72"
        );
        assert_eq!(engine.plugins.plugin_previews.len(), 1);
        assert_eq!(engine.plugins.plugin_previews[0].key, 67);
        engine.render_idle(&mut out);
        let events = seen.lock().unwrap().clone();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, PluginEvent::NoteOff { key: 60, .. })),
            "替换同一会话必须给旧插件音符发 NoteOff：{events:?}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, PluginEvent::NoteOn { key: 67, .. })),
            "新组插件音符应触发：{events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, PluginEvent::NoteOn { key: 64, .. })),
            "旧组待触发音符不得晚到：{events:?}"
        );

        // 走带暂停/开始路径调用 stop_preview_all：待触发与插件预览全部清空。
        engine.apply_preview_notes(
            78,
            vec![PreviewNoteParams {
                track: 1,
                channel: 1,
                key: 76,
                velocity: 100,
                target_tick: 240,
                duration_ticks: 0,
            }],
        );
        engine.pause();
        assert!(engine.plugins.plugin_previews.is_empty());
        assert!(
            engine
                .synth
                .preview
                .as_ref()
                .unwrap()
                .pending_triggers()
                .is_empty()
        );
    }

    /// 同键被两个会话同时试听时，结束一个会话不得发出掐掉另一个会话的 NoteOff。
    #[test]
    fn ending_one_plugin_session_keeps_same_key_owner() {
        let layout = crate::channel_layout::ChannelLayout::from_mask(vec![true; 16]);
        let mut engine = AudioEngine::new(48_000, layout.clone());
        engine.set_preview_engine(PreviewEngine::new(&layout, 48_000, 0));
        engine.load_model(&Arc::new(make_model()));
        let seen = Arc::new(Mutex::new(Vec::new()));
        install_capture(&mut engine, 0, Arc::clone(&seen));
        let note = PreviewNoteParams {
            track: 0,
            channel: 0,
            key: 60,
            velocity: 100,
            target_tick: 0,
            duration_ticks: 0,
        };
        engine.apply_preview_notes(21, vec![note.clone()]);
        engine.apply_preview_notes(22, vec![note]);
        let mut out = vec![0.0f32; 512 * 2];
        engine.render_idle(&mut out);
        seen.lock().unwrap().clear();
        engine.end_preview_session(21);
        engine.render_idle(&mut out);
        assert!(
            !seen
                .lock()
                .unwrap()
                .iter()
                .any(|e| matches!(e, PluginEvent::NoteOff { key: 60, .. })),
            "会话 22 还持有同键，结束 21 不得发 NoteOff"
        );
        engine.end_preview_session(22);
        engine.render_idle(&mut out);
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .any(|e| matches!(e, PluginEvent::NoteOff { key: 60, .. })),
            "最后持有者结束时必须释放该键"
        );
    }
}
