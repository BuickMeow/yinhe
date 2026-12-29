//! 标题栏音频实时状态格式化：只读取音频引擎统计与已有进度状态。

use crate::app::App;
use crate::widgets::toast::kind::ToastKind;
use crate::widgets::toast::model::TitleBarLiveStatus;
use rust_i18n::t;

impl App {
    /// 每帧推进音频实时诊断状态机（欠载/限声/主输出过载）。
    /// 状态推进与标题栏展示分离：展示只消费本帧已取得的快照，不改变后台进度。
    pub(crate) fn poll_audio_live_status(&mut self) {
        use std::time::Instant;

        let now = Instant::now();
        let total = self
            .audio
            .state
            .handle
            .as_ref()
            .map(|h| h.handle.underrun_samples());
        let voice_diagnostics = self
            .audio
            .state
            .handle
            .as_ref()
            .map(|h| h.handle.voice_diagnostics());
        let master_peak = self
            .audio
            .state
            .handle
            .as_ref()
            .map(|h| h.handle.master_meter_read())
            .unwrap_or((0.0, 0.0));
        let engine_playing = self
            .audio
            .state
            .handle
            .as_ref()
            .is_some_and(|h| h.handle.is_playing());
        let stream_error = self
            .audio
            .state
            .handle
            .as_ref()
            .is_some_and(|h| h.handle.stream_error());
        let handle_present = self.audio.state.handle.is_some();
        let underrun = self.audio.state.refresh_underrun(
            now,
            total,
            engine_playing,
            stream_error,
            handle_present,
        );
        // 限声只认真实计数：每键/全局淘汰与提前过滤起音任一新增才算“正在限声”。
        let healthy = handle_present && !stream_error && engine_playing;
        let voice_limited = self
            .audio
            .state
            .observe_voice_evictions(voice_diagnostics, healthy);
        let master_overload = healthy && (master_peak.0 > 1.0 || master_peak.1 > 1.0);
        self.audio.state.live_underrun = underrun;
        self.audio.state.live_voice_limited = voice_limited;
        self.audio.state.live_master_overload = master_overload;
    }

    /// 生成标题栏实时状态：没有事件通知时显示，音频实时异常可临时压过进行中任务。
    /// 只读取已有音频引擎统计与本帧诊断快照，不遍历工程数据，也不推进后台状态机。
    pub(crate) fn title_bar_live_status(&self) -> Option<TitleBarLiveStatus> {
        let engine_playing = self
            .audio
            .state
            .handle
            .as_ref()
            .is_some_and(|h| h.handle.is_playing());
        let stream_error = self
            .audio
            .state
            .handle
            .as_ref()
            .is_some_and(|h| h.handle.stream_error());
        let audio_ready = self
            .audio
            .state
            .handle
            .as_ref()
            .is_some_and(|h| h.handle.audio_ready());
        let handle_present = self.audio.state.handle.is_some();
        let underrun = self.audio.state.live_underrun;
        let voice_limited = self.audio.state.live_voice_limited;
        let master_overload = self.audio.state.live_master_overload;

        let status = |text: String, hint: String, kind: ToastKind, alert: bool| {
            Some(TitleBarLiveStatus {
                text,
                hint,
                kind,
                alert,
            })
        };
        if self.audio.state.spawn_error.is_some() || stream_error {
            return status(
                t!("status.audio_unavailable").to_string(),
                t!("hint.status.audio_unavailable").to_string(),
                ToastKind::Warning,
                true,
            );
        }
        if underrun == crate::app::audio_state::UnderrunStatus::Alert {
            return status(
                t!("status.audio_underrun").to_string(),
                t!("hint.status.audio_underrun").to_string(),
                ToastKind::Warning,
                true,
            );
        }
        if voice_limited {
            return status(
                t!("status.voice_limit").to_string(),
                t!("hint.status.voice_limit").to_string(),
                ToastKind::Warning,
                true,
            );
        }
        if master_overload {
            return status(
                t!("status.master_overload").to_string(),
                t!("hint.status.master_overload").to_string(),
                ToastKind::Warning,
                true,
            );
        }
        if underrun == crate::app::audio_state::UnderrunStatus::Recovered {
            return status(
                t!("status.audio_recovered").to_string(),
                t!("hint.status.audio_recovered").to_string(),
                ToastKind::Info,
                false,
            );
        }
        if !handle_present && self.audio.state.spawn_rx.is_some() {
            return status(
                t!("status.audio_init").to_string(),
                t!("hint.title_bar.notification").to_string(),
                ToastKind::Info,
                false,
            );
        }
        if self.audio.state.engine_toast.is_some() {
            return status(
                t!("status.audio_rebuild").to_string(),
                t!("hint.title_bar.notification").to_string(),
                ToastKind::Info,
                false,
            );
        }
        if handle_present && !audio_ready {
            if self.audio.state.sf_pending {
                return status(
                    t!("status.loading_soundfont").to_string(),
                    t!("hint.title_bar.notification").to_string(),
                    ToastKind::Info,
                    false,
                );
            }
            return status(
                t!("status.audio_init").to_string(),
                t!("hint.title_bar.notification").to_string(),
                ToastKind::Info,
                false,
            );
        }
        if self.audio.state.sf_pending {
            return status(
                t!("status.loading_soundfont").to_string(),
                t!("hint.title_bar.notification").to_string(),
                ToastKind::Info,
                false,
            );
        }

        let playing = engine_playing || self.audio.state.pending_playback;
        if playing {
            let loop_on = self
                .docs
                .workspace()
                .active_doc
                .and_then(|idx| self.docs.workspace().documents.get(idx))
                .is_some_and(|doc| doc.edit.playback.loop_enabled());
            if loop_on {
                status(
                    t!("status.loop_playing").to_string(),
                    t!("hint.status.loop_playing").to_string(),
                    ToastKind::Info,
                    false,
                )
            } else {
                status(
                    t!("status.playing").to_string(),
                    t!("hint.status.playing").to_string(),
                    ToastKind::Info,
                    false,
                )
            }
        } else if self.audio.state.paused {
            status(
                t!("status.paused").to_string(),
                t!("hint.status.paused").to_string(),
                ToastKind::Info,
                false,
            )
        } else if self.audio.state.ended {
            status(
                t!("status.ended").to_string(),
                t!("hint.status.ended").to_string(),
                ToastKind::Info,
                false,
            )
        } else {
            None
        }
    }
}
