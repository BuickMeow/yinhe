//! 模型与音色库应用：LoadModel/UpdateNotes 结果落引擎、鼓组模式、音色库挂载。

use std::sync::Arc;

use yinhe_core::YinModel;

use crate::audio_model::{AudioModel, PreparedModel, flatten_automation_to_cc_events_filtered};
use crate::channel::ChaseSkip;
use crate::engine::AudioEngine;

impl AudioEngine {
    /// 安装预构建的 SysEx 时间线并重置播放游标与设备状态（后续由
    /// seek_to/relocate 按位置重放前缀）。音频线程只替换 Arc 指针。
    fn install_sysex_timeline(&mut self, timeline: Arc<Vec<crate::midi_device::PlaySysex>>) {
        self.playback.sysex_events = timeline;
        self.playback.sysex_cursor = 0;
        self.playback.percussion_cursor = 0;
        self.playback.device_state = crate::midi_device::DeviceState::default();
    }

    pub(crate) fn load_model(&mut self, model: &Arc<YinModel>) {
        let audio_model = AudioModel::from_model(model);
        // 先落定新模型的默认 skip，再按新 skip 计算 tick0 鼓组状态。
        self.playback.skip_track = model
            .tracks
            .iter()
            .map(|t| t.kind == yinhe_core::TrackKind::Audio && t.audio_clips.is_empty())
            .collect();
        self.playback.skip_notes = self.playback.skip_track.clone();
        self.setup_percussion(&audio_model);

        self.playback.cc_events = flatten_automation_to_cc_events_filtered(
            model,
            self.playback.automation_density,
            self.playback.midi_only_automation,
        );
        self.playback.chase_generation = self.playback.chase_generation.wrapping_add(1);
        self.playback.loop_chase = None;
        self.playback.cc_cursor = 0;
        let timeline = crate::midi_device::build_sysex_timeline(model);
        self.install_sysex_timeline(timeline);
        self.playback.device_state = crate::midi_device::model_device_state(model);
        self.playback.dispatched_skip = ChaseSkip::default();
        self.playback.active_notes.clear();

        // 用当前 AM M/S 旁通集重建 lane 跳过掩码（模型已是新结构）。
        self.playback.am_lane_skip =
            crate::audio_model::build_am_lane_skip(model, &self.playback.am_ms);

        self.playback.duration_samples =
            (crate::prepare_model::model_duration_seconds(model) * self.sample_rate as f64) as u64;

        // skip 的唯一来源：音频轨没有片段（无可听内容，note_count 恒为 0，
        // 不能按音符数判定）。空轨的音符本来就不会被 dispatch（没有音符），
        // 而自动化（CC/PB/RPN）必须照常发送——此前用 audible_count==0 过滤会
        // 误杀挂在无音符轨上的全部自动化事件（cyber-night 的根因）。
        self.playback.note_cursor =
            core::array::from_fn(|_| crate::playback_cursor::PlaybackNoteCursor::default());
        self.playback.current_tick = 0;
        self.playback.loop_wrap_offset = 0;
        self.playback.yin_model = Some(Arc::clone(model));
        self.playback.model = Some(audio_model);
        self.apply_all_synth_params(model);
        self.sync_track_lc_routing();
        self.on_live_midi_source_changed();
    }

    /// 应用某全局通道的工程级音源参数（含默认值，确保换工程时清空旧覆盖）。
    pub(crate) fn apply_synth_params(&mut self, channel: u8, params: yinhe_types::SynthParams) {
        let dense = self.channel_layout.dense_for(channel as usize);
        if dense == u32::MAX {
            return;
        }
        self.synth.cpu_synth.set_synth_params(dense, params);
        self.apply_live_midi_synth_params(channel, params);
    }

    /// 全量应用工程里的音源参数（加载/切歌后调用）。
    pub(crate) fn apply_all_synth_params(&mut self, model: &YinModel) {
        for (ch, &params) in model.synth_params.iter().enumerate().take(256) {
            self.apply_synth_params(ch as u8, params);
        }
    }

    /// Apply a `PreparedModel` computed on a worker thread.
    ///
    /// `anchor`：seek 目标采样位置。**必须是听音（消费）位置**而非渲染前沿，
    /// 否则非显式 reload（自动化编辑 / undo / M/S 掩码重建）会前跳播放位置。
    /// 用户显式 seek（Play/Seek/Stop）在命令层直接 seek，与本方法无关。
    pub(crate) fn apply_prepared_model(&mut self, prepared: PreparedModel, anchor: u64) {
        self.setup_percussion(&prepared.model);

        self.playback.cc_events = prepared.cc_events;
        // cc_events 变了，旧 generation 的 chase 结果必须丢弃
        self.playback.chase_generation = self.playback.chase_generation.wrapping_add(1);
        self.playback.loop_chase = None;
        self.playback.duration_samples = prepared.duration_samples;
        // Skip is ignored here — we keep whatever the user set via SkipTracks.
        let yin_model = prepared.yin_model;
        self.playback.model = Some(prepared.model);

        // 用当前 AM M/S 旁通集重建 lane 跳过掩码（模型可能是新结构）。
        self.playback.am_lane_skip =
            crate::audio_model::build_am_lane_skip(&yin_model, &self.playback.am_ms);
        self.playback.yin_model = Some(Arc::clone(&yin_model));
        self.install_sysex_timeline(prepared.sysex_timeline);
        self.playback.device_state = crate::midi_device::model_device_state(&yin_model);
        let model = self.playback.yin_model.clone();
        if let Some(model) = model {
            self.apply_all_synth_params(&model);
        }
        self.sync_track_lc_routing();

        // Seek to the audible position to avoid triggering all notes
        // before the current position (which would cause voice stealing).
        // 方案 B：seek_to 不再同步 chase —— renderer 在 apply_prepared_model 返回后
        // 发 PrepareChase 给 worker 异步计算 channel state。
        self.seek_to(anchor);

        // If Play arrived while loading, seek now
        if let Some(from_sample) = self.playback.pending_play_from_sample.take() {
            let t = std::time::Instant::now();
            self.seek_to(from_sample);
            self.playback.playing = true;
            crate::audio_renderer::play_log(&format!(
                "[play] 挂起的 Play 生效（seek={:?}）",
                t.elapsed()
            ));
        }
        self.on_live_midi_source_changed();
    }

    /// 方案 A：只应用音符更新（`UpdateNotes` 路径）。
    /// 不重建 cc_events，不 seek，不 chase —— 保持当前播放位置和 channel state。
    ///
    /// 音符本体就在 `YinModel.notes[key]` 里，直接换模型引用即可；游标按当前
    /// tick 重新定位（256 次二分，O(log N)），不需要 worker 预构建任何增量。
    pub(crate) fn apply_notes_only(
        &mut self,
        model: AudioModel,
        yin_model: Arc<YinModel>,
        duration_samples: u64,
    ) {
        self.setup_percussion(&model);
        self.playback.duration_samples = duration_samples;
        self.playback.model = Some(model);
        self.playback.yin_model = Some(yin_model);

        // 游标按「已派发范围」定位：渲染块派发 `start_tick < end_exclusive`，
        // 而 `end_exclusive = sample_to_tick(sample_position - 1) + 1`。块末若
        // 恰停在 tick 起点（如 Play 后首块渲染前异步 PreparedNotes 到达），
        // 该 tick 的音符尚未派发，必须用 `at` 保留；否则才跳过 `current_tick`。
        let next_tick = if self.playback.sample_position == 0 {
            0
        } else {
            self.sample_to_tick(self.playback.sample_position - 1)
                .saturating_add(1)
        };
        let model = self.playback.yin_model.clone();
        for (key, cursor) in self.playback.note_cursor.iter_mut().enumerate() {
            *cursor = match model.as_deref() {
                Some(yin_model) => {
                    crate::playback_cursor::PlaybackNoteCursor::at(yin_model, key as u8, next_tick)
                }
                None => crate::playback_cursor::PlaybackNoteCursor::default(),
            };
        }
        self.sync_track_lc_routing();
    }

    fn setup_percussion(&mut self, model: &AudioModel) {
        let skip = self.playback.skip_track.clone();
        let declarations = model.percussion_declarations_at(0, &skip);
        self.apply_percussion_declarations(&declarations);
    }

    /// 把鼓组/乐器模式声明注入当前后端。
    ///
    /// 必须在**每次状态复位之后**重新调用：`ChannelState::new` / xsynth 的
    /// `ResetControl` / `CpuSynth::seek` 都会把 bank 打回 0，只靠"模型加载时
    /// 注入一次"会让播放/seek 后鼓组失效（关鼓开关也因此看起来没反应）。
    fn apply_percussion_declarations(&mut self, declarations: &[(u16, bool)]) {
        // 方案 C：只有 YinheCpu，经 `PercussionMode` 控制事件直接生效。
        self.setup_percussion_cpu_synth(declarations);
    }

    /// 同步恢复目标 tick 的 program/bank 状态（seek / play 起点）。
    ///
    /// chase 的完整 CC/RPN 状态由 worker 异步回填，但 program/bank 决定音色；
    /// 若等异步结果，seek 后第一批音符会先用默认 program 0（钢琴）发声，
    /// 鼓通道也会暂时变回钢琴。这里在清音/重定位后同步应用最后一次
    /// bank+program，保证第一批音符就是正确音色。完整 CC 仍由异步 chase 补齐。
    pub(crate) fn apply_program_state_at(&mut self, tick: u32) {
        let Some(model) = self.playback.yin_model.as_ref() else {
            return;
        };

        #[derive(Clone, Copy)]
        struct PcAt {
            tick: u32,
            bank_msb: Option<u8>,
            bank_lsb: Option<u8>,
            program: u8,
        }

        let mut events: Vec<Vec<PcAt>> = (0..256).map(|_| Vec::new()).collect();
        for (ch, inst) in model.channel_instruments.iter().enumerate() {
            if let Some(inst) = inst {
                events[ch].push(PcAt {
                    tick: 0,
                    // 鼓通道的 bank 由 PercussionMode 固定为 128，不重复下发。
                    bank_msb: (!model.channel_drum_default(ch).unwrap_or(inst.is_drum))
                        .then_some(inst.bank_msb),
                    bank_lsb: (!model.channel_drum_default(ch).unwrap_or(inst.is_drum))
                        .then_some(inst.bank_lsb),
                    program: inst.program,
                });
            }
        }
        for (track_idx, track) in model.tracks.iter().enumerate() {
            if self
                .playback
                .skip_track
                .get(track_idx)
                .copied()
                .unwrap_or(false)
            {
                continue;
            }
            let Some(ch) = track.midi_target_channel() else {
                continue;
            };
            for pc in &track.program_change {
                events[ch as usize].push(PcAt {
                    tick: pc.tick,
                    bank_msb: (pc.bank_msb != 0xFF).then_some(pc.bank_msb),
                    bank_lsb: (pc.bank_lsb != 0xFF).then_some(pc.bank_lsb),
                    program: pc.program,
                });
            }
        }

        let sample = self.playback.sample_position;
        for (ch, list) in events.iter_mut().enumerate() {
            list.sort_by_key(|e| e.tick);
            let mut bank_msb = None;
            let mut bank_lsb = None;
            let mut program = None;
            for e in list.iter() {
                if e.tick > tick {
                    break;
                }
                if let Some(v) = e.bank_msb {
                    bank_msb = Some(v);
                }
                if let Some(v) = e.bank_lsb {
                    bank_lsb = Some(v);
                }
                program = Some(e.program);
            }
            let Some(program) = program else {
                continue;
            };
            let dense = self.channel_layout.dense_for(ch);
            if dense == u32::MAX {
                continue;
            }
            {
                let cs = &mut self.synth.cpu_synth;
                if let Some(value) = bank_msb {
                    cs.send_event(yinhe_synth::SynthEvent::Control {
                        sample,
                        channel: dense as u8,
                        event: yinhe_synth::ControlEvent::Raw(0, f32::from(value)),
                    });
                }
                if let Some(value) = bank_lsb {
                    cs.send_event(yinhe_synth::SynthEvent::Control {
                        sample,
                        channel: dense as u8,
                        event: yinhe_synth::ControlEvent::Raw(32, f32::from(value)),
                    });
                }
                cs.send_event(yinhe_synth::SynthEvent::Control {
                    sample,
                    channel: dense as u8,
                    event: yinhe_synth::ControlEvent::ProgramChange(program),
                });
            }
        }
    }

    /// 复位后重新声明鼓组模式（seek / stop / loop 回绕调用）。
    pub(crate) fn reapply_percussion(&mut self) {
        let tick = self.playback.current_tick;
        let skip = self.playback.skip_track.clone();
        let (declarations, cursor) = match self.playback.model.as_ref() {
            Some(model) => (
                model.percussion_declarations_at(tick, &skip),
                model
                    .percussion_timeline
                    .partition_point(|&(event_tick, _, _, _)| event_tick <= tick),
            ),
            None => return,
        };
        self.playback.percussion_cursor = cursor;
        self.apply_percussion_declarations(&declarations);
    }

    /// yinhe CPU 后端的鼓组/乐器模式注入（与 ChannelSet 路径同一份声明表）。
    fn setup_percussion_cpu_synth(&mut self, declarations: &[(u16, bool)]) {
        let sample = self.playback.sample_position;
        let mut events: Vec<(u32, bool)> = Vec::new();
        for &(src_ch, on) in declarations {
            let dense = self.channel_layout.dense_for(src_ch as usize);
            if dense != u32::MAX {
                events.push((dense, on));
            }
        }
        for (dense, on) in events {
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
