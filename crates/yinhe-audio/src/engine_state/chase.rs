//! Chase（控制状态快照）应用：seek 后恢复 CC/PitchBend/RPN 与插件参数状态。

use std::sync::Arc;

use yinhe_mixer::PluginEvent;

use crate::audio_model::AudioEvent;
use crate::channel::{ChannelState, ChaseSkip};
use crate::engine::AudioEngine;
use crate::engine_render::{MidiMessages, event_to_midi, raw_cc};

impl AudioEngine {
    /// 方案 B：应用 worker 线程异步算好的 256 通道状态快照。
    /// 在 `seek_to` 之后由 renderer 收到 `ChaseResult` 时调用，恢复各通道的
    /// volume / pan / program / pitch bend / RPN 等控制器值。
    ///
    /// chase 是异步的：结果到达时渲染器可能已经 dispatch 了 seek 点之后的
    /// 实时事件（包括 seek 点同 sample 的事件）。若整体覆盖，这些新值会被
    /// 打回 seek 前的旧值（从中间小节开始播放时 PBS/PitchBend 被覆盖的根因）。
    /// 因此对 `[chase_cc_base, cc_cursor)` 区间内已 dispatch 的控制器跳过，
    /// 只补齐尚未被实时事件覆盖的状态。
    /// 构建 chase 跳过掩码：`dispatched_skip` 中自 seek 以来实际发送的控制器。
    /// dispatch 在发送每个 CC/PB/RPN/PC 事件时打点，`seek_to` 清零；
    /// 与旧实现（按 `[chase_cc_base, cc_cursor)` 区间扫描）不同，mute 期间
    /// 被越过但未发送的事件不会被误标——unmute 后 chase 能恢复这些控制器。
    pub(crate) fn chase_skip(&self) -> ChaseSkip {
        self.playback.dispatched_skip.clone()
    }

    pub(crate) fn apply_chase_result(
        &mut self,
        states: &[Option<ChannelState>; 256],
        plugin_params: &[(u8, u64, u32, f32)],
    ) {
        #[cfg(feature = "tracy")]
        let _span = tracy_client::span!("Audio::ApplyChase");
        let skip = self.chase_skip();
        for ch in 0..256u32 {
            let dense = self.channel_layout.dense_for(ch as usize);
            if dense == u32::MAX {
                continue;
            }
            // 有音轨但当前无来源的通道得到 Some(default)；真正无音轨的通道
            // 仍是 None，不触碰。
            let Some(state) = &states[ch as usize] else {
                continue;
            };
            let events = state.events_to_send(ch as usize, &skip);
            self.apply_control_events_to_channel(ch as u8, &events);
            // 任意位置起播/循环回绕时，即使模型未写过 CC7/10/11，也要把
            // 通道 DSP 同步到快照的有效值（seek 已复位为默认，snapshot 可
            // 保留 Volume 等状态）。
            self.sync_channel_dsp_state(ch as u8, state);
        }
        // 插件参数 chase：seek 后插件已 reset（值丢失），把目标位置的
        // lane 值写回**对应 uid 的**乐器实例（归一化值，下一块 process 生效）。
        for &(ch, uid, param_id, value) in plugin_params {
            let dense = self.channel_layout.dense_for(ch as usize);
            if dense == u32::MAX {
                continue;
            }
            if let Some(Some(src)) = self.plugins.instruments.get_mut(dense as usize)
                && let Some(p) = src.chain.iter_mut().find(|p| p.slot_id == uid)
            {
                p.params.push(PluginEvent::ParamValue {
                    time: 0,
                    param_id,
                    value: f64::from(value),
                });
            }
        }
    }

    /// 将通道 DSP 的 CC7/10/11 同步到通道快照（仅在无插件乐器的内置
    /// 音源通道生效）。
    fn sync_channel_dsp_state(&mut self, channel: u8, state: &ChannelState) {
        let dense = self.channel_layout.dense_for(channel as usize);
        if dense == u32::MAX
            || (dense as usize) >= self.channel_layout.midi_compacted() as usize
            || self
                .plugins
                .instruments
                .get(dense as usize)
                .is_some_and(|s| s.is_some())
        {
            return;
        }
        if let Some(chain) = self.mix.channel_dsp.get_mut(dense as usize) {
            for cc in yinhe_dsp::cc::DSP_CHANNEL_CCS {
                chain.apply_cc(*cc, f32::from(state.dsp_cc_value(*cc)));
            }
        }
    }

    /// 将一组通道控制事件按实际后端路由到插件乐器 / 内置音源 / 通道 DSP。
    /// 实时 dispatch、seek chase 与旁通恢复共用同一规则，避免三条路径恢复不一致。
    pub(crate) fn apply_control_events_to_channel(&mut self, channel: u8, events: &[AudioEvent]) {
        if events.is_empty() {
            return;
        }
        let dense = self.channel_layout.dense_for(channel as usize);
        if dense == u32::MAX {
            return;
        }
        let plugin_dense = self.channel_plugin_dense(channel);
        if let Some(pdense) = plugin_dense {
            for ev in events {
                let mut midi = MidiMessages::default();
                event_to_midi(ev, channel, &mut midi);
                if midi.is_empty() {
                    continue;
                }
                if let Some(Some(slot)) = self.plugins.instruments.get_mut(pdense) {
                    for data in midi.as_slice() {
                        slot.events.push(PluginEvent::Midi {
                            time: 0,
                            data: *data,
                        });
                    }
                }
            }
            return;
        }
        // 内置音源通道处理段（CC7/10/11）。
        if (dense as usize) < self.channel_layout.midi_compacted() as usize
            && self
                .plugins
                .instruments
                .get(dense as usize)
                .is_none_or(|s| s.is_none())
            && let Some(chain) = self.mix.channel_dsp.get_mut(dense as usize)
        {
            for ev in events {
                if let Some((cc, value)) = raw_cc(ev) {
                    if cc == 121 {
                        chain.reset_controllers();
                    } else if yinhe_dsp::cc::DSP_CHANNEL_CCS.contains(&cc) {
                        chain.apply_cc(cc, value);
                    }
                }
            }
        }
        let mut backend = Vec::new();
        for ev in events {
            backend
                .extend_from_slice(crate::synth_events::to_backend_control_events(ev).as_slice());
        }
        if !backend.is_empty() {
            self.synth.cpu_synth.apply_chase(dense, &backend);
        }
    }

    /// 旁通（整轨 M/S 或单 lane M/S）掩码变化后的同步恢复：
    /// - 只重算受影响通道在当前 tick 的有效状态（旧掩码 vs 新掩码）；
    /// - 仅对发生变化/失效的参数发送恢复事件，失效来源恢复有效初始值；
    /// - 清理受影响通道旧 dispatched_skip 标记，保留其他通道的异步保护；
    /// - 同步修补已有 loop_chase 中受影响通道，避免循环回绕吃旧状态。
    pub(crate) fn restore_after_bypass(
        &mut self,
        old_skip_track: &[bool],
        new_skip_track: &[bool],
        old_lane_skip: &[Vec<bool>],
        new_lane_skip: &[Vec<bool>],
    ) {
        #[cfg(feature = "tracy")]
        let _span = tracy_client::span!("Audio::BypassRestore");
        let Some(model) = self.playback.yin_model.clone() else {
            return;
        };
        let mut affected: Vec<u16> = Vec::new();
        let mut sysex_port_changed = false;
        for (i, track) in model.tracks.iter().enumerate() {
            let track_changed = old_skip_track.get(i).copied().unwrap_or(false)
                != new_skip_track.get(i).copied().unwrap_or(false);
            let lane_changed = old_lane_skip.get(i) != new_lane_skip.get(i);
            if !(track_changed || lane_changed) {
                continue;
            }
            if let Some(ch) = track.midi_target_channel() {
                let ch = u16::from(ch);
                if !affected.contains(&ch) {
                    affected.push(ch);
                }
            }
            // 纯 SysEx/Setup 轨可能没有指向通道，但它的端口重置/GS Bank/Program
            // 影响该端口全部 16 个通道；按端口重算，不误伤其他端口。
            if track_changed && model.sysex_events.iter().any(|e| e.track == i as u16) {
                sysex_port_changed = true;
                let base = u16::from(track.port) * 16;
                for c in 0..16u16 {
                    let ch = base.saturating_add(c);
                    if ch < 256 && !affected.contains(&ch) {
                        affected.push(ch);
                    }
                }
            }
        }
        if affected.is_empty() {
            return;
        }
        let tick = self.playback.current_tick;
        let midi_only = self.playback.midi_only_automation;
        let (old_states, old_plugin) = crate::spawn::compute_chase_states_masked(
            &model,
            tick,
            old_skip_track,
            old_lane_skip,
            midi_only,
            Some(&affected),
        );
        let (new_states, new_plugin) = crate::spawn::compute_chase_states_masked(
            &model,
            tick,
            new_skip_track,
            new_lane_skip,
            midi_only,
            Some(&affected),
        );
        for &ch in &affected {
            let ch_idx = ch as usize;
            let events = ChannelState::bypass_restore_events(
                old_states[ch_idx].as_ref(),
                new_states[ch_idx].as_ref(),
            );
            if !events.is_empty() {
                self.apply_control_events_to_channel(ch as u8, &events);
            }
            self.playback.dispatched_skip.clear_channel(ch_idx);
        }
        // 设备状态按端口重算（Setup 轨被静音/恢复时）：只改受影响端口的
        // Rhythm Map/模式，并即时重设该端口鼓组模式；不触碰其他端口。
        if sysex_port_changed {
            let new_device =
                crate::midi_device::replay_device_state_at(&model, tick, new_skip_track);
            let old_map = self.playback.device_state.rhythm_map;
            let mut changed: Vec<(u8, bool)> = Vec::new();
            for g in 0..256usize {
                if old_map[g] != new_device.rhythm_map[g] {
                    changed.push((g as u8, new_device.rhythm_map[g] != 0));
                }
            }
            self.playback.device_state = new_device;
            let sample = self.playback.sample_position;
            for (g, on) in changed {
                let dense = self.channel_layout.dense_for(usize::from(g));
                if dense != u32::MAX {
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

        if old_skip_track != new_skip_track {
            self.reapply_percussion();
            if !self.playback.sysex_events.is_empty() {
                let sample = self.playback.sample_position;
                self.apply_device_rhythm_state(sample);
            }
        }

        // 插件参数自动化 lane 同步恢复：新来源值变化/新增时立即下发；
        // 被旁通且无剩余来源的插件参数没有宿主基值，保持插件当前值
        // （与异步 chase 原本行为一致）。
        for &(ch, uid, param_id, value) in &new_plugin {
            let old = old_plugin
                .iter()
                .find(|p| p.0 == ch && p.1 == uid && p.2 == param_id)
                .map(|p| p.3);
            if old.is_none_or(|ov| (ov - value).abs() > 1e-6) {
                let dense = self.channel_layout.dense_for(ch as usize);
                if dense == u32::MAX {
                    continue;
                }
                if let Some(Some(src)) = self.plugins.instruments.get_mut(dense as usize)
                    && let Some(p) = src.chain.iter_mut().find(|p| p.slot_id == uid)
                {
                    p.params.push(PluginEvent::ParamValue {
                        time: 0,
                        param_id,
                        value: f64::from(value),
                    });
                }
            }
        }
        if self.playback.loop_enabled
            && self.playback.loop_chase.is_some()
            && let Ok((loop_states, loop_plugin)) = {
                let start = self.playback.loop_start_tick;
                Ok::<_, ()>(crate::spawn::compute_chase_states_masked(
                    &model,
                    start,
                    new_skip_track,
                    new_lane_skip,
                    midi_only,
                    Some(&affected),
                ))
            }
            && let Some(loop_chase) = self.playback.loop_chase.as_mut()
        {
            for &ch in &affected {
                loop_chase.states[ch as usize] = loop_states[ch as usize].clone();
            }
            loop_chase
                .plugin_params
                .retain(|p| !affected.contains(&u16::from(p.0)));
            loop_chase.plugin_params.extend(loop_plugin);
        }
    }

    /// 更新 AM lane M/S 旁通并同步恢复受影响通道；返回掩码是否实际变化。
    pub(crate) fn set_am_ms(&mut self, am_ms: Arc<crate::spawn::AmMuteMap>) -> bool {
        let old_lane_skip = self.playback.am_lane_skip.clone();
        let new_lane_skip = self
            .playback
            .yin_model
            .as_ref()
            .map(|model| crate::audio_model::build_am_lane_skip(model, &am_ms))
            .unwrap_or_default();
        let changed = old_lane_skip != new_lane_skip;
        self.playback.am_ms = am_ms;
        self.playback.am_lane_skip = new_lane_skip.clone();
        if changed {
            let skip = self.playback.skip_track.clone();
            self.restore_after_bypass(&skip, &skip, &old_lane_skip, &new_lane_skip);
            self.bump_bypass_generation();
        }
        changed
    }
}
