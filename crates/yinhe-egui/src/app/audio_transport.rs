//! 播放控制、光标插值与 PR 试听会话映射。

use crate::app::App;
use crate::app::audio::playback_starts;

/// 播放中用户改播放头的 seek 判定（纯函数，供回归断言最终是否发出 Seek）。
/// 光标与上一帧播放头一致（含 HUD/滚动条误点击未改变光标）时不发 Seek。
pub(crate) fn playback_user_seek_sample(
    last_playback_tick: Option<f64>,
    cursor_tick: Option<f64>,
    model: &yinhe_core::YinModel,
    sample_rate: u32,
) -> Option<u64> {
    let last = last_playback_tick?;
    let user_tick = cursor_tick?;
    if (user_tick - last).abs() <= 1e-6 {
        return None;
    }
    let sample =
        (model.tempo_map.tick_to_seconds(user_tick.max(0.0) as u64) * sample_rate as f64) as u64;
    Some(sample)
}
use crate::widgets::toast::model::toast_text;

impl App {
    /// 走带当前是否正在播放，或 Play 已发出但音频线程尚未确认。
    pub(crate) fn transport_active(&self) -> bool {
        self.audio
            .state
            .handle
            .as_ref()
            .is_some_and(|audio| audio.handle.is_playing())
            || self.audio.state.pending_playback
    }

    /// Handle playback toggle/pause/stop and cursor sync.
    pub(crate) fn handle_playback(
        &mut self,
        toggle_play: bool,
        pause_return: bool,
        stop_play: bool,
    ) {
        // 新一轮播放必须以引擎当前累计为基线，先复制再借用 handle。
        let starting_playback = toggle_play
            && self.audio.state.handle.as_ref().is_some_and(|audio| {
                playback_starts(audio.handle.is_playing(), self.audio.state.natural_end)
            });
        if starting_playback || stop_play {
            // 走带开始/恢复/停止与任务试听互斥；Resume 不会自动清理全部预览，
            // 这里显式结束 PR 试听会话并同步任务开关。
            self.suspend_humanize_audition_for_transport();
        }
        if starting_playback {
            let total = self
                .audio
                .state
                .handle
                .as_ref()
                .map(|a| a.handle.underrun_samples())
                .unwrap_or(0);
            let diagnostics = self
                .audio
                .state
                .handle
                .as_ref()
                .map(|a| a.handle.voice_diagnostics())
                .unwrap_or_default();
            self.audio.state.rebase_underrun(total, diagnostics);
        }
        let (idx, audio) = match (
            self.docs.workspace_mut().active_doc,
            &self.audio.state.handle,
        ) {
            (Some(idx), Some(audio)) => (idx, audio),
            _ => return,
        };

        let handle = &audio.handle;
        let return_to_start = self.settings.audio().pause_return_to_start;
        let play_start_tick = self.audio.state.play_start_tick;
        let natural_end = self.audio.state.natural_end;
        let was_playing = handle.is_playing() || self.audio.state.pending_playback;
        let doc = &mut self.docs.workspace_mut().documents[idx];
        let starting = toggle_play && playback_starts(handle.is_playing(), natural_end);

        if starting {
            // 重新播放：丢弃还没落地的「暂停回起点」，光标与实际续播位置保持一致。
            self.audio.state.natural_end = false;
            self.audio.state.paused = false;
            self.audio.state.ended = false;
            self.audio.state.pending_return_tick = None;
            if !handle.audio_ready() {
                // 音频引擎尚未就绪（音色库/采样/管线准备中）：直接告知用户，
                // 不发送会排队等待的 Play 命令（否则 UI 只能转圈等确认，
                // 1s 后才报"未被音频线程确认"）。
                self.platform
                    .notifications
                    .error(toast_text!("toast.audio_not_ready"), String::new());
            } else {
                let mut tick = doc.edit.cursor_tick.unwrap_or(0.0);
                // 循环开启且光标在区间外：从循环起点开始（DAW 常规行为）。
                if doc.edit.playback.loop_enabled() {
                    let (ls, le) = doc.edit.playback.loop_range();
                    if tick < ls as f64 || tick >= le as f64 {
                        tick = ls as f64;
                        doc.edit.cursor_tick = Some(tick);
                    }
                }
                // 上次播放停在了工程末尾：再按播放从头开始（常规播放器行为）。
                let end_tick = doc.data.model.content_end_tick() as f64;
                if tick >= end_tick {
                    tick = 0.0;
                    doc.edit.cursor_tick = Some(0.0);
                }
                let cursor_sample = (doc.data.model.tempo_map.tick_to_seconds(tick as u64)
                    * audio.sample_rate as f64) as u64;
                let engine_sample = handle.sample_position();
                // If cursor is at the engine's position, just resume (no seek)
                if cursor_sample.abs_diff(engine_sample) < (audio.sample_rate as u64 / 10) {
                    handle.send(yinhe_audio::AudioCommand::Resume);
                } else {
                    yinhe_audio::log_playing_midi(&doc.file_name);
                    handle.send(yinhe_audio::AudioCommand::Play {
                        from_sample: cursor_sample,
                    });
                }
                // 记下本次播放起点：「暂停回到起点」开关用。
                self.audio.state.play_start_tick = Some(tick);
                self.audio.state.pending_playback = true;
                self.audio.state.pending_playback_since = Some(std::time::Instant::now());
                doc.edit.playback.toggle_play(tick, &doc.data.model);
            }
        }
        // 暂停：播放中再按播放/暂停，或显式暂停动作（播放菜单 / 底部播放栏 / 快捷键）。
        // 自然到达末尾后的第一次播放走 starting 分支，不能被当成暂停。
        if pause_return || (toggle_play && handle.is_playing() && !starting) {
            handle.send(yinhe_audio::AudioCommand::Pause);
            self.audio.state.natural_end = false;
            self.audio.state.pending_playback = false;
            self.audio.state.paused = was_playing;
            self.audio.state.underrun_alert_at = None;
            self.audio.state.underrun_recovered_at = None;
            if was_playing {
                self.audio.state.ended = false;
            }
            if was_playing
                && return_to_start
                && let Some(start) = play_start_tick
            {
                // 光标挪回起点要等引擎确认停下再做（Pause 发出后音频线程下一次
                // 回调才把 is_playing 置假，这期间插值还在推进光标，立刻写会被覆盖）。
                self.audio.state.pending_return_tick = Some(start);
            } else {
                // 暂停位置取当前显示的光标（上一帧插值/钳制结果），不再用引擎
                // 消费位置回写：音频回调可能落后一帧，回写会让竖线往回跳。
                doc.edit.cursor_tick.get_or_insert(0.0);
            }
            doc.edit.playback.stop();
        }
        if stop_play {
            handle.send(yinhe_audio::AudioCommand::StopTransport);
            self.audio.state.natural_end = false;
            self.audio.state.pending_playback = false;
            self.audio.state.paused = false;
            self.audio.state.ended = false;
            self.audio.state.underrun_alert_at = None;
            self.audio.state.underrun_recovered_at = None;
            doc.edit.cursor_tick = Some(0.0);
            // 停止 = 回开头：AR/PR 视角一并归位（否则光标在 0 但视图还停在原处）。
            doc.edit.reset_views_to_start();
            self.audio.state.play_start_tick = None;
            self.audio.state.pending_return_tick = None;
            doc.edit.playback.stop();
        }

        // 光标推进交给 interpolate_playback_cursor 独占处理～
        // 这里千万不要每帧重置 playback_clock，否则连续时钟会被反复重新锚定。
    }

    /// Between audio callback updates, interpolate the cursor position
    /// using the last known anchor + elapsed wall-clock time.
    /// Call this every frame during playback for smooth cursor motion.
    pub(crate) fn interpolate_playback_cursor(&mut self) {
        let (idx, audio) = match (
            self.docs.workspace_mut().active_doc,
            &self.audio.state.handle,
        ) {
            (Some(idx), Some(audio)) => (idx, audio),
            _ => return,
        };
        let handle = &audio.handle;
        if !handle.is_playing() {
            self.audio.state.playback_clock = None;
            self.audio.state.last_playback_tick = None;
            self.audio.state.natural_end = false;
            if let Some(start) = self.audio.state.pending_return_tick.take() {
                // 「暂停回到起点」：引擎确认停下后才把光标挪回播放起点。
                if let Some(doc) = self.docs.workspace_mut().documents.get_mut(idx) {
                    doc.edit.cursor_tick = Some(start);
                }
            }
            // Clear pending flag once the audio thread has caught up
            if self.audio.state.pending_playback {
                // Audio thread hasn't processed the Play command yet.
                // Keep the flag set so request_repaint() keeps firing.
                // 诊断：1s 仍未确认 → 命令可能被通道丢弃（只报一次）。
                if let Some(t) = self.audio.state.pending_playback_since
                    && t.elapsed() > std::time::Duration::from_secs(1)
                {
                    tracing::warn!("[play] Play 命令 1s 未被音频线程确认（可能已被命令通道丢弃）");
                    // 放弃等待：否则 content 会永久每帧 request_repaint（空转耗电），
                    // 且走带图标与实际音频状态永久不一致。
                    self.audio.state.pending_playback = false;
                    self.audio.state.natural_end = false;
                    self.audio.state.pending_playback_since = None;
                    if let Some(doc) = self.docs.workspace_mut().documents.get_mut(idx) {
                        doc.edit.playback.stop();
                    }
                }
                return;
            }
            return;
        }
        // Audio is confirmed playing — clear the pending flag.
        self.audio.state.pending_playback = false;
        if let Some(t) = self.audio.state.pending_playback_since.take() {
            tracing::info!(
                "[play] UI 等待音频确认={:?} producer={} consumer={}",
                t.elapsed(),
                handle.producer_sample_position(),
                handle.sample_position()
            );
        }

        let sr = audio.sample_rate as f64;
        let doc = match self.docs.workspace_mut().documents.get_mut(idx) {
            Some(doc) => doc,
            None => return,
        };

        // 播放中用户改了播放头（点击标尺、输入时间码、点事件行）：向引擎发
        // Seek；否则下一帧插值会立刻把光标覆盖回原位置，操作看起来无效。
        // 录音推进光标是程序行为，不触发 seek。
        if self.audio.midi_recording.is_none()
            && let Some(sample) = playback_user_seek_sample(
                self.audio.state.last_playback_tick,
                doc.edit.cursor_tick,
                &doc.data.model,
                audio.sample_rate,
            )
        {
            let user_tick = doc.edit.cursor_tick.unwrap_or(0.0);
            handle.send(yinhe_audio::AudioCommand::Seek { sample });
            self.audio.state.playback_clock = None;
            self.audio.state.last_playback_tick = Some(user_tick);
            self.audio.state.natural_end = false;
            return;
        }

        let now = std::time::Instant::now();
        let engine_sample = handle.sample_position();

        // 连续时钟估计：音频消费位置作权威相位、单调墙钟做帧间推进，
        // 音频回调更新时平滑融合误差，避免按缓冲块边界一跳一跳。
        let interpolated_sample = {
            let clock = self
                .audio
                .state
                .playback_clock
                .get_or_insert_with(|| crate::app::playback_clock::PlaybackClock::new(sr));
            clock.update(engine_sample, now)
        };

        // 指示线不允许超过渲染器已产出的位置：Play/Seek 清空 ring 后，
        // 首个 chunk 渲染完成之前没有可听的音频（cpal 回调输出的是静音）。
        // 若此时继续按墙钟外推，指示线会在"准备播放"期间空跑，等声音真正
        // 响起时指示线已经领先一大截，开头听起来就像被吞掉了。
        // 钳制到 producer 位置后：音频没准备好，指示线就停在原地等。
        let produced = handle.producer_sample_position();
        let interpolated_sample = interpolated_sample.min(produced as f64);

        let time = interpolated_sample / sr;
        let mut tick = doc.data.model.tempo_map.tick_at_time(time);
        let loop_enabled = doc.edit.playback.loop_enabled();
        // 循环回绕后，消费位置换算成的逻辑位置会短暂小于循环起点（ring 里
        // 还有回绕前的旧音频）。钳在起点等待声音追上，避免播放头先跑到 0。
        if loop_enabled && handle.loop_wrap_offset() > 0 {
            let (loop_start, _) = doc.edit.playback.loop_range();
            if tick < loop_start as f64 {
                tick = loop_start as f64;
            }
        }
        // 工程末尾取「最后事件 / 循环终点 / 引擎真实时长（含音频轨）」的最大值：
        // 只看音符 tick_length 会在最后音符之后还有重置等事件时提前停止。
        let mut end_tick = doc.data.model.content_end_tick() as f64;
        let audio_end_tick = doc
            .data
            .model
            .tempo_map
            .tick_at_time(handle.duration_samples() as f64 / sr);
        end_tick = end_tick.max(audio_end_tick);
        if loop_enabled {
            end_tick = end_tick.max(doc.edit.playback.loop_range().1 as f64);
        }
        // 用严格大于：最后一个事件正好在 end_tick 时，必须让引擎渲染过该
        // tick 完成派发后再停，否则会吞掉末尾的重置/自动化事件。
        if !loop_enabled && (self.audio.state.natural_end || tick > end_tick) {
            // 到达末尾立即把 UI 置为停止态（natural_end = true），这样第一次按
            // 播放会直接从头开始，而不是被当成暂停。引擎可能还有最后一个音符的
            // release 尾音：继续渲染到 voice_count==0 再发 Pause，光标停在末尾。
            doc.edit.cursor_tick = Some(end_tick);
            self.audio.state.natural_end = true;
            self.audio.state.paused = false;
            self.audio.state.ended = true;
            self.audio.state.underrun_alert_at = None;
            self.audio.state.underrun_recovered_at = None;
            doc.edit.playback.stop();
            self.audio.state.playback_clock = None;
            if handle.voice_count() == 0 {
                handle.send(yinhe_audio::AudioCommand::Pause);
            }
        } else {
            doc.edit.cursor_tick = Some(tick.max(0.0));
        }
        // 记录本帧写出的播放头，供下一帧区分“用户改的位置”与“播放推进”。
        self.audio.state.last_playback_tick = doc.edit.cursor_tick;
    }

    /// 把 PR 框架产生的试听请求映射到当前 PR 手势会话。
    ///
    /// - 同一连续手势内的多个 Note 复用同一会话（替换当前组，不叠加）；
    /// - `Stop` 只结束 PR 会话，不影响 MIDI 键盘会话；
    /// - 力度筛选统一走设置（`ignore_velocity`），所有试听入口共用同一规则。
    pub(crate) fn send_note_previews(&mut self, reqs: &[crate::piano_view::PreviewReq]) {
        if reqs.is_empty() {
            return;
        }
        let ignore_velocity = self.settings.audio().ignore_velocity;
        let active_doc = self.docs.workspace().active_doc;
        let mut notes: Vec<yinhe_audio::PreviewNoteParams> = Vec::new();
        let mut had_note_req = false;
        let mut stop = false;
        if let Some(idx) = active_doc {
            let doc = &self.docs.workspace().documents[idx];
            for req in reqs {
                match req {
                    crate::piano_view::PreviewReq::Note(p) => {
                        had_note_req = true;
                        let Some(track) = doc.data.model.tracks.get(p.track as usize) else {
                            continue;
                        };
                        let velocity = p
                            .velocity
                            .unwrap_or_else(|| doc.edit.default_velocity(p.track));
                        if velocity <= ignore_velocity {
                            continue;
                        }
                        notes.push(yinhe_audio::PreviewNoteParams {
                            track: p.track,
                            channel: track.global_channel(),
                            key: p.key,
                            velocity,
                            target_tick: p.target_tick,
                            duration_ticks: p.duration_ticks,
                        });
                    }
                    crate::piano_view::PreviewReq::Stop => stop = true,
                }
            }
        }

        // Stop 与 Note 分别映射到 PR 会话的结束/替换；每个命令都走可靠保序通道。
        let end_session = if stop {
            self.audio.previews.end_pr()
        } else if notes.is_empty() && had_note_req {
            // 当前组全部被力度筛选过滤：结束旧组，避免上一帧声音残留。
            self.audio.previews.end_pr()
        } else {
            None
        };
        let new_session = if notes.is_empty() {
            None
        } else {
            Some(self.audio.previews.pr_session())
        };
        let Some(audio) = self.audio.state.handle.as_ref() else {
            return;
        };
        if let Some(session) = end_session {
            audio
                .handle
                .send(yinhe_audio::AudioCommand::PreviewEnd { session });
        }
        if let Some(session) = new_session {
            audio
                .handle
                .send(yinhe_audio::AudioCommand::PreviewNotes { session, notes });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_seek_sample_only_when_playhead_actually_changed() {
        let model = yinhe_test_helpers::make_test_model();
        assert_eq!(
            playback_user_seek_sample(Some(480.0), Some(480.0), &model, 48_000),
            None,
            "HUD/滚动条松手未改变播放头时不得发出 Seek"
        );
        assert!(playback_user_seek_sample(Some(480.0), Some(960.0), &model, 48_000).is_some());
        assert!(playback_user_seek_sample(Some(480.0), None, &model, 48_000).is_none());
        let expected = (model.tempo_map.tick_to_seconds(960) * 48_000.0) as u64;
        assert_eq!(
            playback_user_seek_sample(Some(480.0), Some(960.0), &model, 48_000),
            Some(expected)
        );
    }
}
