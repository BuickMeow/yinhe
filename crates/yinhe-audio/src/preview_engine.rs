//! 预览合成器后端：独立 Yinhe CPU 预览合成器与试听会话调度。
//!
//! `chase_channel_states` 计算目标位置的自动化状态，供 PR/MIDI 预览组装音符。
//! `PreviewEngine` 包裹 `YinhePreview`，与主引擎共享 key map 音色。

use std::borrow::BorrowMut;
use std::sync::Arc;

use yinhe_mixer::ChannelBuffers;

use crate::audio_model::SortedCC;
use crate::channel::ChannelState;
use crate::channel_layout::ChannelLayout;

mod yinhe;

/// 为同一 channel 的一组目标位置增量 chase：`targets` 必须升序，只扫一遍 cc_events。
/// 返回与 `targets` 一一对应的状态快照（用于预览整组音符的目标位置自动化）。
/// 事件比较在 tick 域（cc_events 已按 tick 排序）。
///
/// 同 tick 同通道同目标走统一聚合策略（PB/调音取最后，其余取 max）；
/// 跨 tick 的同目标事件仍按事件流顺序后写覆盖。
///
/// 边界说明（Bug 8）：预览路径没有播放那样的 dispatch 兜底（seek 后 target 处事件
/// 由 dispatch 补发），因此 `tick == target` 的自动化跳变事件必须包含进来（含等号），
/// 否则恰好在音符起点的跳变永远到不了预览通道，预听听到的会是跳变前的旧值。
pub(crate) fn chase_channel_states(
    cc_events: &[SortedCC],
    channel: u32,
    targets: &[u32],
) -> Vec<ChannelState> {
    let mut states = Vec::with_capacity(targets.len());
    let mut state = ChannelState::default();
    let mut cursor = 0usize;
    for &target in targets {
        let start = cursor;
        while cursor < cc_events.len() && cc_events[cursor].tick <= target {
            cursor += 1;
        }
        // 同 tick 同通道同目标取 max（与播放 dispatch 的聚合一致）；
        // 插件参数事件不是通道事件（占位），跳过避免污染预览 chase。
        let seg = &cc_events[start..cursor];
        for &i in &crate::audio_model::aggregate_max_reps(seg, |cc| {
            cc.plugin_param.is_none() && cc.channel == channel
        }) {
            state.apply(&seg[i].event);
        }
        states.push(state.clone());
    }
    states
}

/// 预览组中的一个音符（引擎统一路由后提交给内置预览合成器）。
pub(crate) struct PreviewNoteIn {
    pub(crate) session: crate::spawn::PreviewSession,
    /// 全局 MIDI 通道（port<<4 | channel）。
    pub(crate) channel: u8,
    /// 音轨索引（OwnLc 输出路由）。
    pub(crate) track: u16,
    pub(crate) key: u8,
    pub(crate) velocity: u8,
    pub(crate) duration: Option<u64>,
    /// 目标位置自动化状态（已清洗掉 CC64 踏板）。
    pub(crate) state: ChannelState,
    /// 工程级内置音源参数（预览也跟随旋钮）。
    pub(crate) synth_params: yinhe_types::SynthParams,
    /// 在统一预览时钟上的绝对触发位置（所有乐器共享同一时间原点）。
    pub(crate) trigger_at: u64,
}

/// 预览合成器后端：只用 yinhe CPU（与主引擎同族，共享 key map 音色）。
pub(crate) enum PreviewEngine {
    Yinhe(Box<yinhe::YinhePreview>),
}

impl PreviewEngine {
    #[cfg(test)]
    pub(crate) fn new(layout: &ChannelLayout, sample_rate: u32, interpolation: u32) -> Self {
        Self::new_with_pool(layout, sample_rate, interpolation, None)
    }

    pub(crate) fn new_with_pool(
        layout: &ChannelLayout,
        sample_rate: u32,
        interpolation: u32,
        pool: Option<Arc<rayon::ThreadPool>>,
    ) -> Self {
        PreviewEngine::Yinhe(Box::new(yinhe::YinhePreview::new_with_pool(
            layout,
            sample_rate,
            interpolation,
            pool,
        )))
    }

    /// 跟随用户设置的全局/每键复音上限。
    pub(crate) fn set_max_voices(&mut self, max: usize) {
        match self {
            PreviewEngine::Yinhe(p) => p.set_max_voices(max),
        }
    }

    pub(crate) fn set_key_voice_limit(&mut self, limit: Option<usize>) {
        match self {
            PreviewEngine::Yinhe(p) => p.set_key_voice_limit(limit),
        }
    }

    /// yinhe 后端：按 dense 槽位加载 key map（进程级缓存，与主引擎共享）。
    pub(crate) fn load_yinhe_soundfonts(
        &mut self,
        denses: &[u32],
        paths: &[std::path::PathBuf],
    ) -> Result<(), String> {
        match self {
            PreviewEngine::Yinhe(p) => p.load_soundfonts(denses, paths),
        }
    }

    pub(crate) fn preview_notes(&mut self, notes: Vec<PreviewNoteIn>) {
        match self {
            PreviewEngine::Yinhe(p) => p.preview_notes(notes),
        }
    }

    pub(crate) fn end_session(&mut self, session: crate::spawn::PreviewSession, now: u64) {
        match self {
            PreviewEngine::Yinhe(p) => p.end_session(session, now),
        }
    }

    pub(crate) fn render_add<B: BorrowMut<ChannelBuffers>>(
        &mut self,
        targets: &mut [B],
        frames: usize,
        start_position: u64,
    ) {
        match self {
            PreviewEngine::Yinhe(p) => p.render_add(targets, frames, start_position),
        }
    }

    pub(crate) fn previewing(&self) -> bool {
        match self {
            PreviewEngine::Yinhe(p) => p.previewing(),
        }
    }

    pub(crate) fn stop_all(&mut self, now: u64) {
        match self {
            PreviewEngine::Yinhe(p) => p.stop_all(now),
        }
    }

    pub(crate) fn set_track_output_dense(&mut self, map: Vec<u32>) {
        match self {
            PreviewEngine::Yinhe(p) => p.set_track_output_dense(map),
        }
    }

    #[cfg(test)]
    pub(crate) fn pending_triggers(&self) -> Vec<u64> {
        match self {
            PreviewEngine::Yinhe(p) => p.pending_triggers(),
        }
    }
}
