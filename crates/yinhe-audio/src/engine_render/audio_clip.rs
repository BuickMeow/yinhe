//! 音频片段渲染（M0 从 `render.rs` 拆出；M1 接入 warp / 4 点插值）。
//!
//! 完全按块内绝对时间渲染，无跨块状态：seek / 暂停 / 导出天然正确。
//! 音频通道是覆盖写；PDC 由混音台统一补偿。

use std::collections::HashMap;
use std::sync::Arc;

use crate::audio_model::AudioModel;
use crate::audio_source::DecodedAudio;
use crate::channel_layout::ChannelLayout;
use yinhe_core::{TrackKind, YinModel};
use yinhe_mixer::MixerGraph;

/// 一帧立体声素材的 4 点 Catmull-Rom 插值。
///
/// `pos` 是素材内采样位置（可带小数）；越界按首尾样本 clamp，避免读越界。
fn cubic_sample(buffer: &[f32], pos: f64) -> f32 {
    if buffer.is_empty() {
        return 0.0;
    }
    let last = buffer.len() - 1;
    let base = pos.floor();
    let frac = pos - base;
    let i = base as isize;
    let idx = |k: isize| k.clamp(0, last as isize) as usize;
    let y0 = buffer[idx(i - 1)];
    let y1 = buffer[idx(i)];
    let y2 = buffer[idx(i + 1)];
    let y3 = buffer[idx(i + 2)];
    let t = frac as f32;
    let a = -0.5 * y0 + 1.5 * y1 - 1.5 * y2 + 0.5 * y3;
    let b = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c = -0.5 * y0 + 0.5 * y2;
    ((a * t + b) * t + c) * t + y1
}

/// 音频片段渲染器：一条音频轨的所有 clip 混进对应音频通道。
pub(super) struct AudioClipRenderer<'a> {
    pub model: &'a YinModel,
    pub audio_model: &'a AudioModel,
    pub sources: &'a HashMap<String, Arc<DecodedAudio>>,
    pub mixer: &'a mut MixerGraph,
    pub layout: &'a ChannelLayout,
    pub skip_track: &'a [bool],
    pub sample_rate: f64,
    /// 每轨来源峰值累计（调用方按输出块清零；仅音频轨写入）。
    pub track_peaks: &'a mut [(f32, f32)],
}

impl AudioClipRenderer<'_> {
    pub(super) fn render_block(
        &mut self,
        block_start_sample: u64,
        offset_frames: usize,
        frames: usize,
    ) {
        if self.layout.audio_channels().is_empty() {
            return;
        }
        let sr = self.sample_rate;
        let block_start = block_start_sample as i64;
        let block_end = block_start + frames as i64;
        for (track_idx, track) in self.model.tracks.iter().enumerate() {
            if track.kind != TrackKind::Audio || track.audio_clips.is_empty() {
                continue;
            }
            if self.skip_track.get(track_idx).copied().unwrap_or(false) {
                continue;
            }
            let Some(ach) = track.audio_target_channel() else {
                continue;
            };
            let dense = self.layout.audio_dense_for(ach);
            if dense == u32::MAX {
                continue;
            }
            let dense = dense as usize;
            for (ci, clip) in track.audio_clips.iter().enumerate() {
                let Some(pcm) = self.sources.get(&clip.source) else {
                    continue;
                };
                if pcm.frames == 0 || clip.duration_seconds <= 0.0 {
                    continue;
                }
                // 0 BPM 剪切：片段起点在剪切内 → 丢弃；跨剪切起点 → 截断；
                // 剪切之后的片段整体左移，与 tick/音符使用同一时间轴。
                let Some((adj_start, adj_end)) = self
                    .model
                    .tempo_map
                    .cut_clip_times(clip.start_seconds, clip.end_seconds())
                else {
                    continue;
                };
                let adj_duration = adj_end - adj_start;
                if adj_duration <= 0.0 {
                    continue;
                }
                let clip_start = (adj_start * sr).round() as i64;
                let clip_end = (adj_end * sr).round() as i64;
                let from = clip_start.max(block_start);
                let to = clip_end.min(block_end);
                if to <= from {
                    continue;
                }
                // 预计算的 (淡入, 淡出)：索引与 audio_clips 对齐，O(1) 无扫描。
                let Some(&(fade_in, fade_out)) = self
                    .audio_model
                    .clip_fades
                    .get(track_idx)
                    .and_then(|f| f.get(ci))
                else {
                    continue;
                };
                let Some(cb) = self.mixer.channel_buffers_mut(dense) else {
                    continue;
                };
                let out_end = offset_frames + frames;
                let mut peak_l = 0.0f32;
                let mut peak_r = 0.0f32;
                for g in from..to {
                    let n = offset_frames + (g - block_start) as usize;
                    if n >= out_end {
                        break;
                    }
                    // 片段内已播时长（秒）；淡入淡出与素材偏移都以它为准。
                    let p = g as f64 / sr - adj_start;
                    let gain =
                        clip.gain * yinhe_core::clip_fade_gain(p, adj_duration, fade_in, fade_out);
                    // 旧工程（无 warp）：素材按原速 1:1 播放。
                    let legacy_src = if clip.reversed {
                        clip.offset_seconds + (adj_duration - p)
                    } else {
                        clip.offset_seconds + p
                    };
                    let src_sec = clip
                        .source_seconds_at_progress(p / adj_duration, clip.reversed)
                        .unwrap_or(legacy_src);
                    if src_sec < 0.0 {
                        continue;
                    }
                    let src_pos = src_sec * sr;
                    if src_pos >= pcm.frames as f64 {
                        continue;
                    }
                    let left = cubic_sample(&pcm.left, src_pos) * gain;
                    let right = cubic_sample(&pcm.right, src_pos) * gain;
                    cb.left[n] += left;
                    cb.right[n] += right;
                    peak_l = peak_l.max(left.abs());
                    peak_r = peak_r.max(right.abs());
                }
                if let Some(slot) = self.track_peaks.get_mut(track_idx) {
                    slot.0 = slot.0.max(peak_l);
                    slot.1 = slot.1.max(peak_r);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cubic_hits_integer_positions_exactly() {
        let buf = [0.0f32, 1.0, 4.0, 9.0];
        for (i, &want) in buf.iter().enumerate() {
            assert!((cubic_sample(&buf, i as f64) - want).abs() < 1e-5);
        }
    }

    #[test]
    fn cubic_interpolates_between_samples() {
        let buf = [0.0f32, 0.0, 1.0, 1.0];
        let mid = cubic_sample(&buf, 1.5);
        assert!(mid > 0.0 && mid < 1.0, "mid={mid}");
    }

    #[test]
    fn cubic_clamps_out_of_range() {
        let buf = [0.0f32, 0.5, 1.0];
        assert!((cubic_sample(&buf, -10.0) - 0.0).abs() < 1e-5);
        assert!((cubic_sample(&buf, 99.0) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn tempo_change_stretches_clip_end() {
        use std::collections::HashMap;
        use yinhe_core::{AudioClip, TrackData, TrackKind, YinModel};
        use yinhe_mixer::MixerGraph;

        let sr = 48_000u32;
        let source_frames = (sr as usize) * 2;
        let left: Arc<[f32]> = Arc::from(vec![1.0f32; source_frames]);
        let right = Arc::clone(&left);
        let decoded = Arc::new(DecodedAudio {
            sample_rate: sr,
            frames: source_frames,
            left: Arc::clone(&left),
            right,
            peaks: crate::audio_source::WavePeaks::build(&left, &left),
        });
        let sources = HashMap::from([("s".to_string(), decoded)]);

        let mut model = YinModel::default();
        let mut track = TrackData::new(0, 0);
        track.kind = TrackKind::Audio;
        track.audio_channel = Some(0);
        track.audio_clips.push(AudioClip {
            id: 1,
            source: "s".into(),
            start_seconds: 0.0,
            offset_seconds: 0.0,
            duration_seconds: 2.0,
            gain: 1.0,
            fade_in_seconds: 0.0,
            fade_out_seconds: 0.0,
            reversed: false,
            start_beat: None,
            warp: None,
        });
        model.tracks.push(Arc::new(track));
        model.rebuild_tempo_map(); // 120 BPM：2s = 4 beats

        // 240 BPM：clip 缩成 1s。
        Arc::make_mut(&mut model.conductor)
            .tempo
            .events
            .push(yinhe_types::AutomationEvent {
                id: 0,
                tick: 0,
                value: 240.0,
                shape: yinhe_types::SegmentShape::Step,
            });
        model.rebuild_tempo_map();
        assert!((model.tracks[0].audio_clips[0].duration_seconds - 1.0).abs() < 1e-6);

        let layout = ChannelLayout::from_model(&model);
        let audio_model = AudioModel {
            track_channels: vec![None],
            track_banks: vec![Vec::new()],
            clip_fades: vec![vec![(0.0, 0.0)]],
            channel_percussion: vec![None; yinhe_types::MIDI_CHANNEL_COUNT],
            percussion_timeline: Vec::new(),
        };
        let mut mixer = MixerGraph::new(64);
        mixer.resize(layout.compacted_channels() as usize, 64, &[]);
        let mut renderer = AudioClipRenderer {
            model: &model,
            audio_model: &audio_model,
            sources: &sources,
            mixer: &mut mixer,
            layout: &layout,
            skip_track: &[],
            sample_rate: sr as f64,
            track_peaks: &mut [],
        };
        // 在 1.0s 处：240 BPM 下 clip 已结束，不应再出声。
        renderer.render_block(sr as u64, 0, 64);
        let buf = mixer.channel_buffers_mut(0).unwrap();
        let peak = buf.left.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak < 1e-6, "clip 结束后不应继续输出，peak={peak}");
    }

    #[test]
    fn audio_track_peaks_follow_own_clip_signal_and_skip() {
        use std::collections::HashMap;
        use yinhe_core::{AudioClip, TrackData, TrackKind, YinModel};
        use yinhe_mixer::MixerGraph;

        let sr = 48_000u32;
        let frames = 128usize;
        let left: Arc<[f32]> = Arc::from(vec![0.4f32; frames]);
        let right = Arc::clone(&left);
        let decoded = Arc::new(DecodedAudio {
            sample_rate: sr,
            frames,
            left: Arc::clone(&left),
            right,
            peaks: crate::audio_source::WavePeaks::build(&left, &left),
        });
        let sources = HashMap::from([("s".to_string(), decoded)]);
        let mut model = YinModel::default();
        let mut active = TrackData::new(0, 0);
        active.kind = TrackKind::Audio;
        active.audio_channel = Some(0);
        active.audio_clips.push(AudioClip {
            id: 1,
            source: "s".into(),
            start_seconds: 0.0,
            offset_seconds: 0.0,
            duration_seconds: 1.0,
            gain: 0.5,
            fade_in_seconds: 0.0,
            fade_out_seconds: 0.0,
            reversed: false,
            start_beat: None,
            warp: None,
        });
        let mut silent = TrackData::new(0, 0);
        silent.kind = TrackKind::Audio;
        silent.audio_channel = Some(0);
        model.tracks.push(Arc::new(active));
        model.tracks.push(Arc::new(silent));
        model.rebuild_tempo_map();
        let layout = ChannelLayout::from_model(&model);
        let audio_model = AudioModel {
            track_channels: vec![None; 2],
            track_banks: vec![Vec::new(); 2],
            clip_fades: vec![vec![(0.0, 0.0)], Vec::new()],
            channel_percussion: vec![None; yinhe_types::MIDI_CHANNEL_COUNT],
            percussion_timeline: Vec::new(),
        };
        let mut mixer = MixerGraph::new(64);
        mixer.resize(layout.compacted_channels() as usize, 64, &[]);
        let mut peaks = vec![(0.0f32, 0.0f32); 2];
        let mut renderer = AudioClipRenderer {
            model: &model,
            audio_model: &audio_model,
            sources: &sources,
            mixer: &mut mixer,
            layout: &layout,
            skip_track: &[],
            sample_rate: sr as f64,
            track_peaks: &mut peaks,
        };
        renderer.render_block(0, 0, 64);
        assert!(
            peaks[0].0 > 0.15 && peaks[0].1 > 0.15,
            "本轨片段应有效: {peaks:?}"
        );
        assert_eq!(peaks[1], (0.0, 0.0), "同通道空音频轨不亮");
        // 跳过被隔离的音频轨后不再记录其峰值。
        peaks.fill((0.0, 0.0));
        let mut renderer = AudioClipRenderer {
            model: &model,
            audio_model: &audio_model,
            sources: &sources,
            mixer: &mut mixer,
            layout: &layout,
            skip_track: &[true, false],
            sample_rate: sr as f64,
            track_peaks: &mut peaks,
        };
        renderer.render_block(0, 0, 64);
        assert_eq!(peaks, vec![(0.0, 0.0), (0.0, 0.0)]);
    }
}
