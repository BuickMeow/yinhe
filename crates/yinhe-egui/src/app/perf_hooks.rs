//! 帧级性能探针钩子与合成输入；仅在显式 perf 环境变量开启时触发。
//!
//! 与主循环展示逻辑分离，避免把基准注入细节混入 UI 流程。

use crate::app::App;
use eframe::egui;

impl App {
    /// 运行 perf 自动开播/跳转/试听/编辑注入与前台工作时间统计。
    pub(crate) fn run_perf_auto_actions(&mut self, ui: &egui::Ui, perf_on: bool) {
        if perf_on && let Some(audio) = self.audio.state.handle.as_ref() {
            // 欠载累计（cpal 回调补零样本数），随 perf 汇总行输出。
            yinhe_memtrace::perf_probe::set_audio_underruns(audio.handle.underrun_samples());
            // 测试用自动开播：YIN_PERF_AUTOPLAY=1 时，音频就绪后播放一次。
            static AUTOPLAY: std::sync::OnceLock<()> = std::sync::OnceLock::new();
            // 跳转压测：YIN_PERF_JUMP=1 时每 2 s 发一次 Seek（验证跳转下的欠载）。
            if std::env::var("YIN_PERF_JUMP").as_deref() == Ok("1") && audio.handle.is_playing() {
                static NEXT_JUMP: std::sync::Mutex<Option<std::time::Instant>> =
                    std::sync::Mutex::new(None);
                static JUMP_SEQ: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(0);
                if let Ok(mut next) = NEXT_JUMP.lock() {
                    let due = next.is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(2));
                    if due {
                        *next = Some(std::time::Instant::now());
                        let seq = JUMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let sample = (seq % 3 + 1) * 10 * u64::from(audio.sample_rate);
                        audio
                            .handle
                            .send(yinhe_audio::AudioCommand::Seek { sample });
                    }
                }
            }
            if std::env::var("YIN_PERF_AUTOPLAY").as_deref() == Ok("1")
                && audio.handle.audio_ready()
                && AUTOPLAY.set(()).is_ok()
            {
                self.handle_playback(true, false, false);
            }
        }
        // 测试用自动试听：YIN_PERF_PREVIEW=1 时，音频就绪后试听一次首轨音符。
        if perf_on
            && std::env::var("YIN_PERF_PREVIEW").as_deref() == Ok("1")
            && let Some(audio) = self.audio.state.handle.as_ref()
            && audio.handle.audio_ready()
        {
            static PREVIEW: std::sync::OnceLock<()> = std::sync::OnceLock::new();
            if PREVIEW.set(()).is_ok()
                && let Some(idx) = self.docs.workspace().active_doc
            {
                let doc = &self.docs.workspace().documents[idx];
                let target = doc.data.model.tracks.iter().enumerate().find(|(i, t)| {
                    t.kind == yinhe_core::TrackKind::Midi
                        && doc
                            .data
                            .model
                            .track_note_count
                            .get(*i)
                            .copied()
                            .unwrap_or(0)
                            > 0
                });
                if let Some((track_idx, track)) = target {
                    let channel = track.global_channel();
                    eprintln!("[yin_perf] auto preview track={track_idx} channel={channel} key=60");
                    audio.handle.send(yinhe_audio::AudioCommand::PreviewNotes {
                        session: u64::MAX - 1,
                        notes: vec![yinhe_audio::PreviewNoteParams {
                            track: track_idx as u16,
                            channel,
                            key: 60,
                            velocity: 100,
                            target_tick: 0,
                            duration_ticks: doc.data.model.meta.ppq.max(1),
                        }],
                    });
                }
            }
        }

        // ── 前台工作时间：窗口失焦即暂停 ──
        self.tick_work_time(ui.ctx());

        // 编辑延迟压测：YIN_PERF_EDIT=1 时每 500 ms 注入一次真实编辑
        // （走 add_note_with_undo 的完整提交路径），用于测「输入→提交→呈现」。
        // 这是应用内合成输入，不含 OS 事件队列之前的延迟，见探针字段说明。
        if perf_on && std::env::var("YIN_PERF_EDIT").as_deref() == Ok("1") {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT_EDIT: std::sync::Mutex<Option<std::time::Instant>> =
                std::sync::Mutex::new(None);
            static EDIT_SEQ: AtomicU64 = AtomicU64::new(0);
            let due = NEXT_EDIT.lock().ok().is_some_and(|mut next| {
                if next.is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(500)) {
                    *next = Some(std::time::Instant::now());
                    true
                } else {
                    false
                }
            });
            if due
                && !self.jobs.file_loader.is_loading()
                && self.docs.workspace_mut().active_doc.is_some()
            {
                let seq = EDIT_SEQ.fetch_add(1, Ordering::Relaxed);
                let start_tick = 100_000 + (seq as u32 % 64) * 1_000;
                yinhe_memtrace::perf_probe::begin_episode("edit");
                self.add_note_with_undo(
                    1,
                    yinhe_core::NoteEvent {
                        id: 0,
                        start_tick,
                        end_tick: start_tick + 120,
                        key: 120,
                        velocity: 100,
                    },
                );
            }
        }
    }

    /// 累计当前工程的前台工作时间；不触发模型 revision/渲染。
    fn tick_work_time(&mut self, ctx: &egui::Context) {
        let focused = ctx.input(|i| i.raw.focused);
        if !focused || self.docs.workspace_mut().active_doc.is_none() {
            self.work_time_accum = 0.0;
            return;
        }
        // 不用 stable_dt：egui 在 reactive 模式下会把「上一帧没有立即重绘」
        // 的间隔替换成 predicted_dt（约 1/60s），而本计时器正是每 0.5s
        // 主动唤醒一次，用 stable_dt 会漏计绝大部分时间。
        let dt = ctx.input(|i| i.unstable_dt).clamp(0.0, 1.0);
        self.work_time_accum += dt;
        if self.work_time_accum >= 1.0 {
            let secs = self.work_time_accum.floor() as u64;
            self.work_time_accum -= secs as f32;
            if let Some(idx) = self.docs.workspace_mut().active_doc {
                let doc = &mut self.docs.workspace_mut().documents[idx];
                doc.data.work_time_secs = doc.data.work_time_secs.saturating_add(secs);
            }
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(500));
    }
}
