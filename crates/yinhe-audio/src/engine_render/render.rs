//! 渲染主路径：每块从合成后端写 planar 通道缓冲 → 插件/通道处理段/音频轨 → 混音输出。

use crate::engine::{AudioEngine, MixerState};

use super::STEREO_CHANNELS;

/// 对一段缓冲应用 [start, end) 的淡入/淡出包络；越界自动裁剪。
fn apply_fade_range(buf: &mut [f32], start: usize, end: usize, fade_in: bool) {
    let end = end.min(buf.len());
    let start = start.min(end);
    let len = (end - start) as f32;
    if len <= 0.0 {
        return;
    }
    for (k, s) in buf[start..end].iter_mut().enumerate() {
        let g = if fade_in {
            (k + 1) as f32 / len
        } else {
            1.0 - (k + 1) as f32 / (len + 1.0)
        };
        *s *= g.clamp(0.0, 1.0);
    }
}

/// 把 mixer 的 master 立体声输出交错写入输出缓冲，并在最终出口（限幅器
/// 之前）执行安全防线：发现非有限值/溢出级异常采样即整块静音。
fn write_master(
    output: &mut [f32],
    master_l: &[f32],
    master_r: &[f32],
) -> crate::output_guard::OutputFault {
    for i in 0..output.len() / STEREO_CHANNELS {
        output[i * STEREO_CHANNELS] = master_l[i];
        output[i * STEREO_CHANNELS + 1] = master_r[i];
    }
    crate::output_guard::guard_output_block(output)
}

impl AudioEngine {
    pub(crate) fn render(&mut self, output: &mut [f32]) {
        #[cfg(feature = "tracy")]
        let _span = tracy_client::span!("Audio::Render");
        let frames = output.len() / STEREO_CHANNELS;
        if frames == 0 {
            output.fill(0.0);
            return;
        }
        // 未播放：主引擎不推进走带，只把试听预览混进同一 mixer + 通道 DSP 输出。
        if !self.playback.playing {
            self.render_preview_only(output, frames);
            return;
        }

        // 块长变化（导出用 1024、实时 512）：mixer 缓冲与通道暂存按实际块长
        // 重建一次。循环拆块只改**输出内偏移**，不改 mixer 块长。
        self.ensure_block_buffers(frames);
        // 实时 MIDI 队列在块首 drain：插件事件带块内时间偏移投递，内置音源进
        // 独立实例的带时间戳 pending（导出模式内丢弃，不污染离线结果）。
        self.drain_live_midi_queue(frames);
        // 每轨峰值按输出块统计（块内按事件分段，段间取最大）。
        self.synth.cpu_synth.reset_track_peaks();
        // 音频轨来源峰值同样按输出块统计（本块所有 span 取最大）。
        self.meter.audio_track_peaks.clear();
        self.meter.audio_track_peaks.resize(
            self.playback
                .model
                .as_ref()
                .map_or(0, |m| m.track_channels.len()),
            (0.0, 0.0),
        );
        // 音频轨缓冲是覆盖写；整块只清一次，之后各 span 按 offset 写入。
        self.clear_audio_buffers(frames);
        self.playback.loop_wrap_offsets.clear();
        // 本输出块内预览调度时钟的起点（块内按输出偏移推进，块末注入预览时统一前进）。
        let preview_block_start = self.preview_clock;

        let mut done = 0usize;
        while done < frames {
            let (span, wrapped) = self.next_loop_span(frames - done);
            if span == 0 {
                self.rewind_to_loop_start();
                continue;
            }
            self.render_span(done, span, preview_block_start + done as u64);
            done += span;
            if wrapped {
                self.playback.loop_wrap_offsets.push(done);
                self.rewind_to_loop_start();
            }
        }

        // 循环回绕点做极短淡出/淡入（去咔哒）；跨块时把剩余淡入带到下一块。
        self.apply_loop_declick(frames);
        // 试听预览与走带无关：整块混入一次。
        let preview_active = self.inject_preview(frames);
        // 本块有信号的通道（混音台空闲 strip 跳过）。复用引擎里的掩码
        // 缓冲，避免音频线程每块分配。
        let mut active = std::mem::take(&mut self.meter.channel_active);
        self.channel_activity(&mut active);
        if preview_active {
            // 预览可能落在任意通道：保守全开。
            active.fill(true);
        }
        // 内置音源通道处理段（CC7/10/11/71/74）在混音台 insert 链之前生效。
        #[cfg(feature = "tracy")]
        let _dsp_span = tracy_client::span!("Audio::ChannelDsp");
        self.render_channel_dsp(frames, &active);
        #[cfg(feature = "tracy")]
        drop(_dsp_span);
        // 暂停/停止的淡出作用在**干声输入**（insert 链之前）：效果器尾音
        // 不会被一起淡掉，之后可继续自然衰减。
        self.apply_pause_fade_out(frames);

        // 冻结捕获取 pre-LC 干声（通道 DSP 之后、LC gain/insert/send 之前）。
        if self.export.freeze_capture.is_some() {
            let (dense, active_channel) = match self.export.freeze_capture.as_ref() {
                Some(cap) => (cap.dense, active.get(cap.dense).copied().unwrap_or(false)),
                None => (0, false),
            };
            let source = if active_channel {
                self.mix
                    .mixer
                    .channel_buffers(dense)
                    .map(|cb| (&cb.left, &cb.right))
            } else {
                None
            };
            if let Some(cap) = self.export.freeze_capture.as_mut() {
                match source {
                    Some((left, right)) => {
                        let n = frames.min(left.len()).min(right.len());
                        cap.left.extend_from_slice(&left[..n]);
                        cap.right.extend_from_slice(&right[..n]);
                    }
                    None => {
                        cap.left.resize(cap.left.len() + frames, 0.0);
                        cap.right.resize(cap.right.len() + frames, 0.0);
                    }
                }
            }
        }

        // 实时 MIDI 直通混在通道 DSP 之后：独立通道处理段已处理其 CC7/10/11，
        // 不被工程通道状态/暂停淡出/冻结捕获影响；导出模式内 `inject` 返回 None。
        if let Some(dense) = self.inject_live_midi(frames)
            && dense < active.len()
        {
            active[dense] = true;
        }

        #[cfg(feature = "tracy")]
        let _mixer_span = tracy_client::span!("Audio::Mixer");
        let (master_l, master_r) = self.mix.mixer.process_with_active(Some(&active));
        #[cfg(feature = "tracy")]
        drop(_mixer_span);
        self.meter.channel_active = active;
        let fault = write_master(output, master_l, master_r);
        self.record_output_fault(fault);
    }

    fn ensure_block_buffers(&mut self, frames: usize) {
        if self.mix.mixer.frames() != frames {
            let strips = self.dense_strip_params();
            let count = self.mix.mixer.channel_count();
            self.mix.mixer.resize(count, frames, &strips);
        }
    }

    /// 循环回绕点的去咔哒包络：回绕前 1ms 淡出、回绕后 1ms 淡入。
    ///
    /// 回绕会清空 voice（保持各后端语义一致），硬切在持续音上会产生 click。
    /// 这里在通道输入侧做极短包络，insert/发送的尾音仍按原样继续。
    fn apply_loop_declick(&mut self, frames: usize) {
        let n = (self.sample_rate as usize / 1000).max(1);
        let pending = std::mem::take(&mut self.playback.loop_fade_in_pending);
        // 取出并复用 Vec，避免每块在音频线程分配。
        let mut offsets = std::mem::take(&mut self.playback.loop_wrap_offsets);
        if pending == 0 && offsets.is_empty() {
            self.playback.loop_wrap_offsets = offsets;
            return;
        }
        if let Some(&last) = offsets.last() {
            self.playback.loop_fade_in_pending = (last + n).saturating_sub(frames);
        }
        for chain in self.mix.mixer.buffers_mut() {
            let buffers: &mut yinhe_mixer::ChannelBuffers = &mut *chain;
            for buf in [&mut buffers.left, &mut buffers.right] {
                if pending > 0 {
                    apply_fade_range(buf, 0, pending.min(frames), true);
                }
                for &at in &offsets {
                    apply_fade_range(buf, at.saturating_sub(n), at, false);
                    apply_fade_range(buf, at, (at + n).min(frames), true);
                }
            }
        }
        offsets.clear();
        self.playback.loop_wrap_offsets = offsets;
        // 极短块（帧数小于淡入长度）时把未用完的淡入带到下一块。
        if pending > frames {
            self.playback.loop_fade_in_pending =
                self.playback.loop_fade_in_pending.max(pending - frames);
        }
    }

    /// 本块还能连续渲染多少帧，以及该 span 是否正好撞到 loop end。
    fn next_loop_span(&self, remaining: usize) -> (usize, bool) {
        if !self.playback.loop_enabled || self.export.export_mode {
            return (remaining, false);
        }
        let end = self.loop_end_sample();
        let pos = self.playback.sample_position;
        // 循环区间映射到零 sample（0 BPM 剪切段或极短区间）时，回绕无法让
        // 位置前进；继续 `rewind → span==0` 会让音频线程死循环。按普通播放处理。
        if end <= self.loop_start_sample() {
            return (remaining, false);
        }
        if pos >= end {
            return (0, true);
        }
        let span = (remaining as u64).min(end - pos) as usize;
        let wrapped = pos + span as u64 >= end;
        (span.max(1), wrapped)
    }

    /// 渲染一个连续 span 到输出缓冲的 `offset..offset+frames`。
    /// `preview_span_start` 为统一预览时钟在本段起点的绝对采样位置。
    fn render_span(&mut self, offset: usize, frames: usize, preview_span_start: u64) {
        if frames == 0 {
            return;
        }
        #[cfg(feature = "tracy")]
        let _span = tracy_client::span!("Audio::RenderSpan");
        let block_start_sample = self.playback.sample_position;
        let block_end_sample = block_start_sample + frames as u64;
        let block_end_tick = self.sample_to_tick(block_end_sample);
        self.block_start_sample = block_start_sample;
        // 混音自动化按本段起始 tick 求值（与 MIDI 事件分段同粒度）。
        self.apply_mixer_automation(self.playback.current_tick);

        // sample_to_tick 向下取整。派发区间必须包含最后一个实际采样点，
        // 否则块尾不足一 tick 的事件会推迟到下一块，短块甚至完全不派发。
        let end_exclusive = self.sample_to_tick(block_end_sample - 1).saturating_add(1);
        #[cfg(feature = "tracy")]
        let _dispatch_span = tracy_client::span!("Audio::Dispatch");
        if !self.try_dispatch_cpu_span(block_start_sample, block_end_sample, end_exclusive) {
            let mut sample = block_start_sample;
            let mut tick = self.playback.current_tick;
            while sample < block_end_sample {
                self.playback.segment_start_sample = sample;
                let next = self.dispatch_and_find_next(tick, end_exclusive);
                let next_sample = match next {
                    Some(t) if t < end_exclusive => {
                        self.tick_to_sample(t).clamp(sample, block_end_sample)
                    }
                    _ => block_end_sample,
                };
                // 多个 tick 可映射到同一采样点；只推进事件游标，不渲染空段。
                // 事件先按 tick 顺序排入 CpuSynth，整段（整个 span）统一渲染一次：
                // CpuSynth 自己按事件 sample 处理块内起点/延迟释放/控制事件，
                // 避免每个 tick 都 O(V) 重扫并派发一次 Rayon 任务。
                if next_sample > sample {
                    sample = next_sample;
                }
                let Some(next_tick) = next else { break };
                tick = next_tick;
            }
        }
        #[cfg(feature = "tracy")]
        drop(_dispatch_span);
        self.render_cpu_segment(offset, frames);

        // 乐器插件：把本 span 累积的事件喂给各自实例，输出写进对应乐器 dense 通道。
        // 插件试听使用统一预览时钟调度，与内置预览共享时间原点。
        self.dispatch_plugin_previews(preview_span_start, frames);
        self.render_instruments(block_start_sample, offset, frames);
        // 音频片段回放：按绝对时间混进对应音频 dense 通道（无状态）。
        self.render_audio_tracks(block_start_sample, offset, frames);
        // 冻结 LC：用离线渲染音频覆盖该 dense 通道，跳过实时音源输出。
        self.render_frozen_lcs(block_start_sample, offset, frames);

        self.playback.sample_position = block_end_sample;
        self.playback.current_tick = block_end_tick;
    }

    /// 渲染一个 CPU 段到混音台通道缓冲（`offset_frames` 是输出块内偏移）。
    fn render_cpu_segment(&mut self, offset_frames: usize, frames: usize) {
        #[cfg(feature = "tracy")]
        let _span = tracy_client::span!("Audio::CpuSynth");
        let Self { synth, mix, .. } = self;
        synth
            .cpu_synth
            .render_range(mix.mixer.buffers_mut(), offset_frames, frames);
    }

    /// 冻结 LC：清空目标 dense 通道并用冻结 PCM 覆盖。
    ///
    /// 冻结源从工程 sample 0 开始，长度 = 整曲；`block_start_sample + offset`
    /// 是当前输出块的绝对采样位置。
    pub(crate) fn render_frozen_lcs(
        &mut self,
        block_start_sample: u64,
        offset: usize,
        frames: usize,
    ) {
        let frozen: Vec<(usize, String)> = self
            .mix
            .mixer_params
            .nodes()
            .filter_map(|node| {
                let freeze = node.freeze.as_ref()?;
                if self.export.freeze_capture.is_some() {
                    return None;
                }
                let dense = self.dense_for_channel_id(node.id).unwrap_or(u32::MAX);
                (dense != u32::MAX).then(|| (dense as usize, freeze.source.clone()))
            })
            .collect();

        for (dense, source_id) in frozen {
            // 素材尚未解码完成时保留实时输出，等 SetAudioSource 到达后再切换，
            // 避免打开工程瞬间冻结通道静音。
            let Some(source) = self.plugins.audio_sources.get(&source_id).cloned() else {
                continue;
            };
            let Some(cb) = self.mix.mixer.channel_buffers_mut(dense) else {
                continue;
            };
            let n = frames
                .min(cb.left.len().saturating_sub(offset))
                .min(cb.right.len().saturating_sub(offset));
            cb.left[offset..offset + n].fill(0.0);
            cb.right[offset..offset + n].fill(0.0);
            let start = block_start_sample as usize + offset;
            for i in 0..n {
                let idx = start + i;
                if idx >= source.frames || idx >= source.left.len() {
                    break;
                }
                cb.left[offset + i] = source.left[idx];
                cb.right[offset + i] = source.right[idx];
            }
        }
    }

    /// 音频通道缓冲是覆盖写（没有 xsynth/插件替它清零），整块清一次。
    fn clear_audio_buffers(&mut self, frames: usize) {
        for &ach in self.channel_layout.audio_channels() {
            let dense = self.channel_layout.audio_dense_for(ach) as usize;
            if let Some(cb) = self.mix.mixer.channel_buffers_mut(dense) {
                let n = frames.min(cb.left.len()).min(cb.right.len());
                cb.left[..n].fill(0.0);
                cb.right[..n].fill(0.0);
            }
        }
    }

    /// 暂停/停止前把干声输入线性淡出（效果器状态保留，尾音继续）。
    fn apply_pause_fade_out(&mut self, frames: usize) {
        if self.playback.pause_fade_remaining == 0 {
            return;
        }
        let total = self.playback.pause_fade_total.max(1) as f32;
        let mut remaining = self.playback.pause_fade_remaining;
        for ch in 0..self.mix.mixer.channel_count() {
            let Some(cb) = self.mix.mixer.channel_buffers_mut(ch) else {
                continue;
            };
            let n = frames.min(cb.left.len()).min(cb.right.len());
            for f in 0..n {
                let g = if remaining > 0 {
                    remaining -= 1;
                    remaining as f32 / total
                } else {
                    0.0
                };
                cb.left[f] *= g;
                cb.right[f] *= g;
            }
        }
        self.playback.pause_fade_remaining = remaining;
    }

    /// 停止/暂停后的尾音渲染：不推进走带、不派发音符/音频，只让混音台
    /// （通道 DSP / insert / send / bus / master）把已有状态自然衰减完。
    pub(crate) fn render_tail(&mut self, output: &mut [f32]) {
        let frames = output.len() / STEREO_CHANNELS;
        if frames == 0 {
            output.fill(0.0);
            return;
        }
        if self.mix.mixer.frames() != frames {
            let strips = self.dense_strip_params();
            let count = self.mix.mixer.channel_count();
            self.mix.mixer.resize(count, frames, &strips);
        }
        self.block_start_sample = self.playback.sample_position;
        self.mix.mixer.clear_channel_buffers();
        // 通道 DSP 的滤波历史在空输入下继续衰减；insert/bus/master 尾音同理。
        self.render_channel_dsp(frames, &[]);
        let (master_l, master_r) = self.mix.mixer.process();
        let fault = write_master(output, master_l, master_r);
        self.record_output_fault(fault);
        self.publish_track_levels();
    }

    pub(crate) fn render_idle(&mut self, output: &mut [f32]) {
        let frames = output.len() / STEREO_CHANNELS;
        if frames == 0 {
            output.fill(0.0);
            return;
        }
        // 块长变化（导出用 1024、实时 512）：与 render 同一逻辑。
        if self.mix.mixer.frames() != frames {
            let strips = self.dense_strip_params();
            let count = self.mix.mixer.channel_count();
            self.mix.mixer.resize(count, frames, &strips);
        }
        let block_start = self.playback.sample_position;
        self.block_start_sample = block_start;
        let preview_start = self.preview_clock;
        self.drain_live_midi_queue(frames);
        self.mix.mixer.clear_channel_buffers();
        self.dispatch_plugin_previews(preview_start, frames);
        self.render_instruments(block_start, 0, frames);
        self.inject_preview(frames);
        // 内置预览同样经过通道 DSP（CC7/10/11/71/74），与播放和纯预览路径一致。
        self.render_channel_dsp(frames, &[]);
        self.inject_live_midi(frames);
        let (master_l, master_r) = self.mix.mixer.process();
        let fault = write_master(output, master_l, master_r);
        self.record_output_fault(fault);
    }

    /// 未播放时的纯预览渲染：清空 mixer 通道缓冲后写入预览音频，再走与播放
    /// 完全相同的通道 DSP + 混音台链路输出（推子/master/insert/mute-solo 全生效）。
    fn render_preview_only(&mut self, output: &mut [f32], frames: usize) {
        self.playback.loop_wrap_offsets.clear();
        self.playback.loop_fade_in_pending = 0;
        self.drain_live_midi_queue(frames);
        if !self.previewing() {
            output.fill(0.0);
            return;
        }
        // 块长变化（实时 512 / GPU 4096 / 导出 1024）：与播放路径同一逻辑。
        if self.mix.mixer.frames() != frames {
            let strips = self.dense_strip_params();
            let count = self.mix.mixer.channel_count();
            self.mix.mixer.resize(count, frames, &strips);
        }
        self.mix.mixer.clear_channel_buffers();
        self.inject_preview(frames);
        self.render_channel_dsp(frames, &[]);
        self.inject_live_midi(frames);
        let (master_l, master_r) = self.mix.mixer.process();
        let fault = write_master(output, master_l, master_r);
        self.record_output_fault(fault);
    }

    /// 内置音源通道处理段：合成器输出之后、`mixer.process()` 之前，
    /// 对所有内置音源 MIDI 通道应用 CC7/10/11/71/74 的当前值。
    /// 插件乐器通道跳过（CC 已透传插件，插件自行处理）。
    pub(super) fn render_channel_dsp(&mut self, frames: usize, active: &[bool]) {
        let midi_count = self.channel_layout.midi_compacted() as usize;
        // 字段级借用拆分：mixer 缓冲 / 处理段 / 乐器表互不相交。
        let Self { mix, plugins, .. } = self;
        let MixerState {
            mixer, channel_dsp, ..
        } = mix;
        let instruments = &mut plugins.instruments;
        for (dense, chain) in mixer.buffers_mut().iter_mut().enumerate().take(midi_count) {
            if !active.get(dense).copied().unwrap_or(true) {
                // 空闲通道：缓冲全零，DSP 无输入可处理（恢复时平滑段会补上）。
                continue;
            }
            if instruments.get(dense).is_some_and(|s| s.is_some()) {
                continue;
            }
            if let Some(dsp) = channel_dsp.get_mut(dense) {
                let buf = &mut **chain;
                let f = frames.min(buf.left.len()).min(buf.right.len());
                dsp.process(&mut buf.left[..f], &mut buf.right[..f]);
            }
        }
    }

    /// 音频轨片段回放：按块内**绝对时间**把每条音频轨的片段混进对应音频
    /// dense 通道缓冲。实现见 `audio_clip::AudioClipRenderer`（M0 拆分）。
    pub(super) fn render_audio_tracks(
        &mut self,
        block_start_sample: u64,
        offset_frames: usize,
        frames: usize,
    ) {
        let Some(yin_model) = self.playback.yin_model.clone() else {
            return;
        };
        let Some(audio_model) = self.playback.model.as_ref() else {
            return;
        };
        let mut renderer = super::audio_clip::AudioClipRenderer {
            model: &yin_model,
            audio_model,
            sources: &self.plugins.audio_sources,
            mixer: &mut self.mix.mixer,
            layout: &self.channel_layout,
            skip_track: if self.playback.skip_notes.is_empty() {
                &self.playback.skip_track
            } else {
                &self.playback.skip_notes
            },
            sample_rate: self.sample_rate as f64,
            track_peaks: &mut self.meter.audio_track_peaks,
        };
        renderer.render_block(block_start_sample, offset_frames, frames);
    }
}

#[cfg(test)]
mod tests {
    use super::apply_fade_range;

    /// 回绕点：淡出末样本接近 0、淡入首样本接近 0，中间单调恢复。
    #[test]
    fn loop_declick_ramps_are_monotonic() {
        let mut buf = vec![1.0f32; 96];
        apply_fade_range(&mut buf, 48, 48 + 48, true);
        assert!(buf[48] < 0.05, "淡入首样本应接近 0: {}", buf[48]);
        assert!(buf[95] > 0.95, "淡入末样本应接近 1: {}", buf[95]);
        assert!(
            buf[48..].windows(2).all(|w| w[0] <= w[1] + 1e-6),
            "淡入必须单调"
        );

        let mut buf = vec![1.0f32; 96];
        apply_fade_range(&mut buf, 0, 48, false);
        assert!(buf[47] < 0.05, "淡出末样本应接近 0: {}", buf[47]);
        assert!(
            buf[..48].windows(2).all(|w| w[0] >= w[1] - 1e-6),
            "淡出必须单调"
        );
    }
}
