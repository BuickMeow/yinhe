//! 传输与位置：暂停/恢复/seek、轨道掩码切换。

use yinhe_mixer::PluginEvent;

use crate::channel::ChaseSkip;
use crate::engine::AudioEngine;

impl AudioEngine {
    /// 暂停：传输停止 + 停掉乐器插件的挂音。
    ///
    /// 插件在停止状态仍被空闲渲染持续 process（GUI 键盘/尾音语义），
    /// 不杀挂音就会在暂停时一直响（连续音色如三角波尤其明显）。
    /// tick 未推进 → 音符未结束，恢复时按跨点音符重启。
    pub(crate) fn pause(&mut self) {
        self.playback.playing = false;
        // 丢掉尚未触发的插件 NoteOn，避免暂停/停止后它们又冒出来；
        // 已经发声的音符在下面补 NoteOff，让 release 尾音正常收尾。
        for inst in self.plugins.instruments.iter_mut().flatten() {
            inst.events.clear();
        }
        let all = std::mem::take(&mut self.playback.active_notes);
        let mut remaining = std::collections::BinaryHeap::new();
        for std::cmp::Reverse(an) in all.into_iter() {
            if an.is_instrument {
                if let Some(Some(slot)) = self.plugins.instruments.get_mut(an.dense as usize) {
                    slot.events.push(PluginEvent::NoteOff {
                        time: 0,
                        channel: an.clap_channel,
                        key: an.key,
                        velocity: 0.0,
                    });
                }
            } else {
                remaining.push(std::cmp::Reverse(an));
            }
        }
        self.playback.active_notes = remaining;
        // 试听音同样停掉（暂停不该有预览在响）。
        self.stop_preview_all();
    }

    /// 停止（Stop）：先按暂停语义释放挂音，再回到 0；**不重置 insert /
    /// 通道 DSP / 乐器处理器**，让 delay/reverb 尾音继续自然衰减。
    pub(crate) fn stop_transport(&mut self) {
        self.pause();
        self.relocate(0, RelocateMode::Stop);
    }

    /// 恢复（Pause 后）：重启 pause 期间被杀掉的**乐器**跨点音符。
    /// 内置合成器音符不受影响（暂停不杀 voice，恢复自然续响）。
    pub(crate) fn resume(&mut self) {
        self.playback.playing = true;
        self.restart_crossing_instrument_notes();
    }

    /// 兼容旧入口：同一份掩码同时作用于控制与音符。
    #[cfg(test)]
    pub(crate) fn apply_skip_mask(&mut self, old: &[bool], new: &[bool]) {
        self.apply_track_masks(old, old, new, new);
    }

    /// 应用分离的轨道控制掩码与音符/音频掩码：
    /// - 控制掩码变化：按差量恢复受影响通道/插件控制状态，推进 chase 代次；
    /// - 音符隔离变化：新隔离轨立即停音，新放开轨等控制恢复后重启跨点音符；
    /// - 独奏只改音符掩码，不触碰其他轨仍在执行的控制时间线。
    pub(crate) fn apply_track_masks(
        &mut self,
        old_control: &[bool],
        old_notes: &[bool],
        new_control: &[bool],
        new_notes: &[bool],
    ) {
        #[cfg(feature = "tracy")]
        let _span = tracy_client::span!("Audio::ApplyTrackMasks");
        let control_changed = old_control != new_control;
        let notes_changed = old_notes != new_notes;
        if !control_changed && !notes_changed {
            return;
        }
        let old_lane_skip = self.playback.am_lane_skip.clone();
        self.playback.skip_track = new_control.to_vec();
        self.playback.skip_notes = new_notes.to_vec();
        let n = old_notes.len().max(new_notes.len());
        if notes_changed {
            for i in 0..n {
                let was = old_notes.get(i).copied().unwrap_or(false);
                let is = new_notes.get(i).copied().unwrap_or(false);
                if is && !was {
                    self.kill_track_notes(i as u16);
                }
            }
        }
        if control_changed {
            let new_lane_skip = self.playback.am_lane_skip.clone();
            self.restore_after_bypass(old_control, new_control, &old_lane_skip, &new_lane_skip);
        }
        if notes_changed {
            // 新放开：控制状态已先恢复，再重启跨点音符，避免插件的旧旁通值起音。
            for i in 0..n {
                let was = old_notes.get(i).copied().unwrap_or(false);
                let is = new_notes.get(i).copied().unwrap_or(false);
                if was && !is {
                    self.restart_track_crossing_notes(i as u16);
                }
            }
        }
        if control_changed {
            self.bump_bypass_generation();
        }
    }

    /// 旁通掩码变化后作废旧异步 chase 结果；同步修补过的 loop_chase
    /// 继承新代次，循环回绕可立即使用新状态。
    pub(crate) fn bump_bypass_generation(&mut self) {
        self.playback.chase_generation = self.playback.chase_generation.wrapping_add(1);
        if let Some(loop_chase) = self.playback.loop_chase.as_mut() {
            loop_chase.generation = self.playback.chase_generation;
        }
    }

    /// 设置走带循环。区间无效（`end <= start`）时等价于关闭。
    ///
    /// 播放中且播放头落在区间外 → 立即 seek 到起点（只发生一次，不是每轮回绕）。
    pub(crate) fn set_loop(&mut self, enabled: bool, start_tick: u32, end_tick: u32) {
        self.playback.loop_chase = None;
        if !enabled || end_tick <= start_tick {
            self.playback.loop_enabled = false;
            self.playback.loop_start_tick = 0;
            self.playback.loop_end_tick = 0;
            return;
        }
        self.playback.loop_enabled = true;
        self.playback.loop_start_tick = start_tick;
        self.playback.loop_end_tick = end_tick;
        if self.playback.playing {
            let start = self.tick_to_sample(start_tick);
            let end = self.tick_to_sample(end_tick);
            let pos = self.playback.sample_position;
            if pos < start || pos >= end {
                self.seek_to(start);
            }
        }
    }

    /// 循环起点的绝对 sample。
    pub(crate) fn loop_start_sample(&self) -> u64 {
        self.tick_to_sample(self.playback.loop_start_tick)
    }

    /// 循环终点的绝对 sample。
    pub(crate) fn loop_end_sample(&self) -> u64 {
        self.tick_to_sample(self.playback.loop_end_tick)
    }

    /// 回绕到循环起点。
    ///
    /// 与用户 seek 不同：保留 insert / 通道 DSP / 乐器处理器的内部状态
    ///（delay 尾音、滤波器历史），只清 voice、回退游标，并应用 loop 起点
    /// 的 chase 快照。GPU 只 seek 不重建事件表。
    pub(crate) fn rewind_to_loop_start(&mut self) {
        let start = self.loop_start_sample();
        let end = self.loop_end_sample();
        // 绝对位置保持连续：逻辑位置从 end 跳回 start，偏移量累加一圈长度。
        // cpal 回调据此把“已消费绝对样本”换算成逻辑播放位置。
        if end > start {
            self.playback.loop_wrap_offset =
                self.playback.loop_wrap_offset.saturating_add(end - start);
        }
        self.relocate(start, RelocateMode::Loop);
    }

    pub(crate) fn seek_to(&mut self, sample: u64) {
        self.relocate(sample, RelocateMode::Seek);
    }

    fn relocate(&mut self, sample: u64, mode: RelocateMode) {
        #[cfg(feature = "tracy")]
        let _span = tracy_client::span!("Audio::Seek");
        let is_seek = matches!(mode, RelocateMode::Seek);
        let is_loop = matches!(mode, RelocateMode::Loop);
        let is_stop = matches!(mode, RelocateMode::Stop);
        if is_seek || is_stop {
            // 用户 seek / Stop：消费位置被重新对齐到逻辑位置，偏移归零。
            self.playback.loop_wrap_offset = 0;
            // 旧位置算出的 chase 结果不得应用到新位置（否则可能带回
            // 旧位置的 CC7/Program 状态，听起来像"没声音/音色不对"）。
            self.playback.chase_generation = self.playback.chase_generation.wrapping_add(1);
        }
        // yinhe CPU 后端：清 voice/通道状态 + cursor 定位到 seek 点
        {
            self.synth.cpu_synth.seek(sample);
            self.playback.segment_start_sample = sample;
        }
        // 先落定新位置，再补鼓组声明：`reapply_percussion` 会往 CpuSynth
        // 事件队列里按 `sample_position` 投 PercussionMode。若仍用旧位置，
        // 向后 seek 时这些"未来"事件会排在跨点 NoteOn 前面，事件游标被
        // 第一个未来事件卡住 → 新位置一直不发声，直到播放头追上旧位置。
        self.playback.sample_position = sample;
        self.playback.current_tick = self.sample_to_tick(sample);
        self.playback.sysex_cursor = self
            .playback
            .sysex_events
            .partition_point(|e| e.tick < self.playback.current_tick);
        if !self.playback.sysex_events.is_empty() {
            self.playback.device_state = match self.playback.yin_model.as_deref() {
                Some(model) => crate::midi_device::model_device_state(model),
                None => crate::midi_device::DeviceState::default(),
            };
            let skip_track = &self.playback.skip_track;
            let events = &self.playback.sysex_events[..self.playback.sysex_cursor];
            for e in events {
                if skip_track
                    .get(usize::from(e.track))
                    .copied()
                    .unwrap_or(false)
                {
                    continue;
                }
                self.playback
                    .device_state
                    .handle_sysex_event(e.port, e.status, &e.data);
            }
        }
        // 复位会把每通道 bank 打回 0：重新声明鼓组/旋律模式，
        // 否则 seek/循环回绕后鼓通道变回钢琴（「鼓通道开关无效」的表象之一）。
        self.reapply_percussion();
        // SysEx 声明的 Rhythm Part（GS Map 1/Map 2/Off）优先于默认 GM CH10 鼓组声明，
        // 必须先于 apply_program_state_at 下发，保证随后的 bank/CC0 与 PC 作用于正确鼓组/旋律库。
        if !self.playback.sysex_events.is_empty() {
            self.apply_device_rhythm_state(self.playback.sample_position);
        }
        // 音色选择必须同步于第一批音符：异步 chase 只补 CC/RPN，
        // program/bank 若也等它，seek 后开头会先响默认钢琴。
        self.apply_program_state_at(self.playback.current_tick);
        if is_seek {
            // insert 效果器（delay 尾音/envelope 等）随用户 seek 清空内部状态。
            self.mix.mixer.reset_inserts();
            // 内置音源通道处理段随 seek 清空内部状态（filter 历史等）。
            for chain in &mut self.mix.channel_dsp {
                chain.reset();
            }
            // 乐器实例随 seek 清空内部状态（尾音/envelope/挂音）与事件累积。
            for inst in self.plugins.instruments.iter_mut().flatten() {
                for p in &mut inst.chain {
                    p.processor.reset();
                    p.params.clear();
                }
                inst.events.clear();
            }
            // 插件预览的 NoteOff 调度随 seek 作废（reset 已清插件挂音）。
            self.plugins.plugin_previews.clear();
        } else if is_loop {
            // Loop wrap：只给插件乐器发 NoteOff，不 reset 处理器（保留尾音），
            // 并丢弃回绕前尚未处理的插件事件。
            let all = std::mem::take(&mut self.playback.active_notes);
            for std::cmp::Reverse(an) in all {
                if an.is_instrument
                    && let Some(Some(slot)) = self.plugins.instruments.get_mut(an.dense as usize)
                {
                    slot.events.push(PluginEvent::NoteOff {
                        time: 0,
                        channel: an.clap_channel,
                        key: an.key,
                        velocity: 0.0,
                    });
                }
            }
            // 插件预览的挂音同样要释放，否则回绕后 NoteOn 被丢、NoteOff 永远不来。
            for p in &self.plugins.plugin_previews {
                if p.triggered
                    && let Some(Some(slot)) = self.plugins.instruments.get_mut(p.dense)
                {
                    slot.events.push(PluginEvent::NoteOff {
                        time: 0,
                        channel: p.midi_channel,
                        key: p.key,
                        velocity: 0.0,
                    });
                }
            }
            self.plugins.plugin_previews.clear();
            for inst in self.plugins.instruments.iter_mut().flatten() {
                inst.events.clear();
                for p in &mut inst.chain {
                    p.params.clear();
                }
            }
        }

        self.playback.note_cursor =
            core::array::from_fn(|_| crate::playback_cursor::PlaybackNoteCursor::default());
        self.playback.cc_cursor = 0;
        self.playback.active_notes.clear();

        self.playback.cc_cursor = self
            .playback
            .cc_events
            .partition_point(|cc| cc.tick < self.playback.current_tick);
        // 自 seek 点起重新打点：之前 dispatch 的控制器全部作废，chase 恢复全量生效
        //（跳过掩码为空，应用 chase 时不跳过任何控制器）。
        self.playback.dispatched_skip = ChaseSkip::default();

        // 游标直接定位到模型桶里第一个 start_tick >= 当前位置的音符。
        let tick = self.playback.current_tick;
        if let Some(model) = self.playback.yin_model.clone() {
            for (key, cursor) in self.playback.note_cursor.iter_mut().enumerate() {
                *cursor = crate::playback_cursor::PlaybackNoteCursor::at(&*model, key as u8, tick);
            }
        } else {
            self.playback.note_cursor =
                core::array::from_fn(|_| crate::playback_cursor::PlaybackNoteCursor::default());
        }

        // 用户 seek：扫描 seek 点之前开始、seek 点之后才结束的音符，全部重启。
        // Loop wrap 不重启跨点音符（循环区间内的长音在小节线处切断）。
        if is_seek {
            let crossings = self.crossing_notes(tick);
            crate::audio_renderer::play_log(&format!(
                "[play] seek tick={tick} crossing={}",
                crossings.len()
            ));
            for (key, n, end_tick) in crossings {
                self.restart_note(key, &n, end_tick);
            }
        }

        // 方案 B：chase（恢复 CC/PitchBend/RPN 等控制器值）移到 worker 线程异步计算。
        // renderer 在 seek_to 返回后发 PrepareChase，worker 算完回传 ChaseResult，
        // 由 apply_chase_result 应用。期间 channel state 是 ResetControl 后的初始值，
        // 渲染短暂静音 —— 比 renderer 线程同步阻塞几十万次 ChannelState::apply 更好。

        if !(is_seek || is_stop) {
            // Loop wrap：应用预计算的循环起点控制状态（CC/PB/PC/RPN/插件参数）。
            let chase = self.playback.loop_chase.take();
            if let Some(c) = chase {
                if c.generation == self.playback.chase_generation
                    && c.start_tick == self.playback.loop_start_tick
                {
                    self.apply_chase_result(&c.states, &c.plugin_params);
                }
                self.playback.loop_chase = Some(c);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum RelocateMode {
    Seek,
    Loop,
    Stop,
}
