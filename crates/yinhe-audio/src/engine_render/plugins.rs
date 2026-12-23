//! 插件集成：乐器实例的渲染、预览调度、空闲驱动与参数 flush。

use yinhe_mixer::PluginEvent;

use crate::engine::AudioEngine;

impl AudioEngine {
    /// MIDI 通道 `channel` 上已挂载插件乐器时的 dense 索引；
    /// 通道未激活或使用内置合成器（未挂插件）时返回 None。
    pub(crate) fn channel_plugin_dense(&self, channel: u8) -> Option<usize> {
        let dense = self.channel_layout.dense_for(channel as usize);
        if dense == u32::MAX {
            return None;
        }
        self.plugins
            .instruments
            .get(dense as usize)
            .is_some_and(|s| s.is_some())
            .then_some(dense as usize)
    }

    /// 是否存在已安装的乐器处理器（渲染器判据：停止状态也需要空闲渲染）。
    pub(crate) fn has_instruments(&self) -> bool {
        self.plugins.instruments.iter().any(|s| s.is_some())
    }

    /// 停止某试听会话的插件预览：清除待触发音符，对已触发音符发 NoteOff。
    pub(crate) fn stop_plugin_preview_session(&mut self, session: crate::spawn::PreviewSession) {
        let mut triggered_keys = Vec::new();
        let mut i = 0;
        while i < self.plugins.plugin_previews.len() {
            if self.plugins.plugin_previews[i].session != session {
                i += 1;
                continue;
            }
            let p = self.plugins.plugin_previews.swap_remove(i);
            if p.triggered {
                triggered_keys.push((p.dense, p.midi_channel, p.key));
            }
        }
        triggered_keys.sort_unstable();
        triggered_keys.dedup();
        for (dense, midi_channel, key) in triggered_keys {
            // 同键仍有其他会话的已触发预览在响：插件 NoteOff 会掐掉同键所有
            // 发声，延迟到最后一个持有该键的会话结束再发，不误伤其他会话。
            let still_owned = self.plugins.plugin_previews.iter().any(|o| {
                o.triggered && o.dense == dense && o.midi_channel == midi_channel && o.key == key
            });
            if still_owned {
                continue;
            }
            if let Some(slot) = self
                .plugins
                .instruments
                .get_mut(dense)
                .and_then(|s| s.as_mut())
            {
                slot.events.push(PluginEvent::NoteOff {
                    time: 0,
                    channel: midi_channel,
                    key,
                    velocity: 0.0,
                });
            }
        }
    }

    /// 停止全部插件预览（走带/切文档安全兜底）。
    pub(crate) fn stop_all_plugin_previews(&mut self) {
        let notes = std::mem::take(&mut self.plugins.plugin_previews);
        let mut keys: Vec<(usize, u8, u8)> = notes
            .iter()
            .filter(|p| p.triggered)
            .map(|p| (p.dense, p.midi_channel, p.key))
            .collect();
        keys.sort_unstable();
        keys.dedup();
        for (dense, midi_channel, key) in keys {
            if let Some(slot) = self
                .plugins
                .instruments
                .get_mut(dense)
                .and_then(|s| s.as_mut())
            {
                slot.events.push(PluginEvent::NoteOff {
                    time: 0,
                    channel: midi_channel,
                    key,
                    velocity: 0.0,
                });
            }
        }
    }

    /// 每块调度插件预览的 NoteOn/NoteOff（在 `render_instruments` 之前调用）。
    ///
    /// `block_start` 是统一预览时钟的块/段起点；`frames` 为本段帧数。
    pub(super) fn dispatch_plugin_previews(&mut self, block_start: u64, frames: usize) {
        if frames == 0 || self.plugins.plugin_previews.is_empty() {
            return;
        }
        let block_end = block_start.saturating_add(frames as u64);
        let max_time = frames.saturating_sub(1) as u64;
        let mut i = 0;
        while i < self.plugins.plugin_previews.len() {
            let (dense, midi_channel, key, velocity, on_sample, off_sample, triggered) = {
                let p = &self.plugins.plugin_previews[i];
                (
                    p.dense,
                    p.midi_channel,
                    p.key,
                    p.velocity,
                    p.on_sample,
                    p.off_sample,
                    p.triggered,
                )
            };
            if !triggered {
                if on_sample >= block_end {
                    i += 1;
                    continue;
                }
                let time = on_sample.saturating_sub(block_start).min(max_time) as u32;
                if let Some(slot) = self
                    .plugins
                    .instruments
                    .get_mut(dense)
                    .and_then(|s| s.as_mut())
                {
                    for data in &self.plugins.plugin_previews[i].state_events {
                        slot.events.push(PluginEvent::Midi { time, data: *data });
                    }
                    slot.events.push(PluginEvent::NoteOn {
                        time,
                        channel: midi_channel,
                        key,
                        velocity: f64::from(velocity.min(127)) / 127.0,
                    });
                }
                self.plugins.plugin_previews[i].triggered = true;
            }
            // 已触发音符到期（同一段内可触发并结束短音符）。
            if let Some(off) = off_sample
                && (off < block_end || off <= block_start)
            {
                let time = off.saturating_sub(block_start).min(max_time) as u32;
                // 同键还有其他会话在响：本次到期不发 NoteOff（避免掐掉别的会话），
                // 等最后一个持有者结束/到期时统一释放。
                let still_owned = self
                    .plugins
                    .plugin_previews
                    .iter()
                    .enumerate()
                    .any(|(j, o)| {
                        j != i
                            && o.triggered
                            && o.dense == dense
                            && o.midi_channel == midi_channel
                            && o.key == key
                    });
                if !still_owned
                    && let Some(slot) = self
                        .plugins
                        .instruments
                        .get_mut(dense)
                        .and_then(|s| s.as_mut())
                {
                    slot.events.push(PluginEvent::NoteOff {
                        time,
                        channel: midi_channel,
                        key,
                        velocity: 0.0,
                    });
                }
                self.plugins.plugin_previews.swap_remove(i);
            } else {
                i += 1;
            }
        }
    }

    /// 暂停/停止时把待发插件参数送达（静音块）。renderer 每轮轮询调用；
    /// 无参数变化时开销可忽略（每个处理器一次空队列检查）。
    pub(crate) fn flush_pending_plugin_params(&mut self) {
        let position = self.playback.sample_position;
        for src in self.plugins.instruments.iter_mut().flatten() {
            for p in &mut src.chain {
                p.processor.flush_pending_params(position);
            }
        }
        self.mix.mixer.flush_pending_insert_params(position);
        for chain in &mut self.mix.channel_dsp {
            chain.flush_pending_params(position);
        }
    }

    /// 把本块累积的通道事件广播给链内各乐器实例，输出**求和**写进该通道缓冲。
    /// 在内置合成器段渲染之后、mixer.process() 之前调用。
    /// 第一个乐器直接覆盖写入通道缓冲（该通道内置合成器此时静音），后续乐器写入
    /// scratch 再累加。
    pub(crate) fn render_instruments(
        &mut self,
        block_start_sample: u64,
        offset_frames: usize,
        frames: usize,
    ) {
        let n = self.plugins.instruments.len();
        for dense in 0..n {
            let mut events = {
                let Some(src) = self.plugins.instruments[dense].as_mut() else {
                    continue;
                };
                if src.chain.is_empty() {
                    continue;
                }
                std::mem::take(&mut src.events)
            };
            // 方案 C：插件链建在宿主 dense 上（OwnLc = home LC，
            // AP = 共享 MIDI 源），输出直接写链所在 dense。
            if let Some(cb) = self.mix.mixer.channel_buffers_mut(dense) {
                let f = frames
                    .min(cb.left.len().saturating_sub(offset_frames))
                    .min(cb.right.len().saturating_sub(offset_frames));
                if f > 0 {
                    if self.mix.scratch_l.len() < f {
                        self.mix.scratch_l.resize(f, 0.0);
                    }
                    if self.mix.scratch_r.len() < f {
                        self.mix.scratch_r.resize(f, 0.0);
                    }
                    // 链在上一段刚确认存在；这里防御性跳过而非 panic
                    // （音频线程任何 panic 都会让整条输出静音）。
                    if let Some(src) = self.plugins.instruments[dense].as_mut() {
                        process_instrument_chain(
                            &mut src.chain,
                            &events,
                            &mut cb.left[offset_frames..offset_frames + f],
                            &mut cb.right[offset_frames..offset_frames + f],
                            &mut self.mix.scratch_l,
                            &mut self.mix.scratch_r,
                            &mut self.mix.event_scratch,
                            block_start_sample,
                        );
                    }
                }
            }
            events.clear();
            if let Some(src) = self.plugins.instruments[dense].as_mut() {
                src.events = events;
            }
        }
    }
}

/// 处理一条乐器链：广播事件 + 各乐器定向参数，输出求和写回通道。
#[allow(clippy::too_many_arguments)] // 音频渲染上下文透传
fn process_instrument_chain(
    chain: &mut [crate::instrument::InstrumentProc],
    broadcast: &[PluginEvent],
    left: &mut [f32],
    right: &mut [f32],
    scratch_l: &mut [f32],
    scratch_r: &mut [f32],
    event_scratch: &mut Vec<PluginEvent>,
    block_start_sample: u64,
) {
    let f = left.len().min(right.len());
    for (idx, proc) in chain.iter_mut().enumerate() {
        // 乐器不做隐式分段（携带事件与时间戳）：引擎块长必须 ≤
        // 插件激活能力（见 MAX_ENGINE_BLOCK_FRAMES 契约），越界是宿主 bug。
        debug_assert!(
            f <= proc.processor.max_block_frames(),
            "乐器块长 {f} 超过插件能力 {}",
            proc.processor.max_block_frames()
        );
        // 广播事件（音符/CC/PB/RPN）+ 本乐器定向参数事件合并。
        let ev: &[PluginEvent] = if proc.params.is_empty() {
            broadcast
        } else {
            event_scratch.clear();
            event_scratch.extend_from_slice(broadcast);
            event_scratch.extend_from_slice(&proc.params);
            event_scratch
        };
        if idx == 0 {
            proc.processor
                .process(ev, &mut left[..f], &mut right[..f], block_start_sample);
        } else {
            scratch_l[..f].fill(0.0);
            scratch_r[..f].fill(0.0);
            proc.processor.process(
                ev,
                &mut scratch_l[..f],
                &mut scratch_r[..f],
                block_start_sample,
            );
            for i in 0..f {
                left[i] += scratch_l[i];
                right[i] += scratch_r[i];
            }
        }
        proc.params.clear();
    }
}
