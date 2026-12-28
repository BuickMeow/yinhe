//! 应用级 Yinhe Synth 服务的生命周期与设置同步。
//!
//! `SoftSynthHost` 独立于文档/工程音频引擎：只跟随全局设置与显式 Panic/重试请求，
//! 新建/切换/关闭工程不会触碰这里，因此外部 MIDI 播放不会因工程操作中断。

use std::path::PathBuf;
use std::time::Duration;

use eframe::egui;
use yinhe_audio::{SoftSynthConfig, SoftSynthService, SoftSynthState, SoftSynthStatus};
use yinhe_editor_core::audio_settings::AudioSettings;
use yinhe_editor_core::audio_settings::ui_session::{SoftSynthStatusState, SoftSynthStatusView};

/// 软音源运行时控制接口（生产实现为 `SoftSynthService`；测试可注入假实现）。
pub(crate) trait SoftSynthRuntime: Send {
    fn status(&self) -> SoftSynthStatus;
    fn set_master_volume(&self, volume: f32);
    fn set_polyphony(&self, max_voices: usize, key_voice_limit: Option<usize>);
    fn set_adaptive_budget(&self, enabled: bool);
    fn set_soundfont_paths(&self, paths: Vec<PathBuf>);
    fn panic(&self);
    fn stop(&mut self);
}

impl SoftSynthRuntime for SoftSynthService {
    fn status(&self) -> SoftSynthStatus {
        SoftSynthService::status(self)
    }

    fn set_master_volume(&self, volume: f32) {
        SoftSynthService::set_master_volume(self, volume);
    }

    fn set_polyphony(&self, max_voices: usize, key_voice_limit: Option<usize>) {
        SoftSynthService::set_polyphony(self, max_voices, key_voice_limit);
    }

    fn set_adaptive_budget(&self, enabled: bool) {
        SoftSynthService::set_adaptive_budget(self, enabled);
    }

    fn set_soundfont_paths(&self, paths: Vec<PathBuf>) {
        SoftSynthService::set_soundfont_paths(self, paths);
    }

    fn panic(&self) {
        SoftSynthService::panic(self);
    }

    fn stop(&mut self) {
        SoftSynthService::stop(self);
    }
}

pub(crate) type SoftSynthStarter =
    Box<dyn FnMut(SoftSynthConfig) -> Result<Box<dyn SoftSynthRuntime>, String>>;

#[derive(Clone, Debug, PartialEq, Eq)]
struct LaunchKey {
    port_name: String,
    interpolation: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RuntimeKey {
    volume_bits: u32,
    max_voices: usize,
    key_voice_limit: Option<usize>,
    adaptive_budget: bool,
    soundfont_paths: Vec<String>,
}

pub(crate) struct SoftSynthHost {
    runtime: Option<Box<dyn SoftSynthRuntime>>,
    launch_key: Option<LaunchKey>,
    failed_launch_key: Option<LaunchKey>,
    runtime_key: Option<RuntimeKey>,
    starter: SoftSynthStarter,
}

impl Default for SoftSynthHost {
    fn default() -> Self {
        Self::new_with_starter(Box::new(|config| {
            SoftSynthService::start(config).map(|s| Box::new(s) as Box<dyn SoftSynthRuntime>)
        }))
    }
}

impl SoftSynthHost {
    pub(crate) fn new_with_starter(starter: SoftSynthStarter) -> Self {
        Self {
            runtime: None,
            launch_key: None,
            failed_launch_key: None,
            runtime_key: None,
            starter,
        }
    }

    fn stop_runtime(&mut self) {
        if let Some(mut runtime) = self.runtime.take() {
            runtime.stop();
        }
        self.launch_key = None;
        self.runtime_key = None;
    }

    /// 每帧（`App::logic`）同步设置与软音源服务；与文档/工程无关。
    pub(crate) fn sync(&mut self, ctx: &egui::Context, settings: &mut AudioSettings) {
        if settings.ui_session.soft_synth_retry_request {
            settings.ui_session.soft_synth_retry_request = false;
            self.stop_runtime();
            self.failed_launch_key = None;
        }
        let soft = settings.soft_synth.clone();
        if !soft.enabled {
            self.stop_runtime();
            self.failed_launch_key = None;
            settings.ui_session.soft_synth_panic_request = false;
            settings.ui_session.soft_synth_status = SoftSynthStatusView::default();
            return;
        }

        let limits = soft.polyphony_limits();
        // 跟随全局音色库列表（启用状态/顺序/优先级/内置回退）；不读取工程覆盖。
        let soundfont_paths = settings.global_sf_config.resolved_paths();
        let runtime_key = RuntimeKey {
            volume_bits: soft.effective_volume().to_bits(),
            max_voices: limits.global_limit(),
            key_voice_limit: limits.per_key_limit(),
            adaptive_budget: soft.adaptive_budget,
            soundfont_paths: soundfont_paths.clone(),
        };
        let launch_key = LaunchKey {
            port_name: soft.effective_port_name(),
            interpolation: settings.interpolation.code(),
        };
        let need_start =
            self.runtime.is_none() && self.failed_launch_key.as_ref() != Some(&launch_key);
        if (need_start || self.runtime.is_some()) && self.launch_key.as_ref() != Some(&launch_key) {
            self.stop_runtime();
            self.failed_launch_key = None;
            let config = SoftSynthConfig {
                port_name: launch_key.port_name.clone(),
                soundfont_paths: soundfont_paths.iter().map(PathBuf::from).collect(),
                master_volume: soft.effective_volume(),
                max_voices: limits.global_limit(),
                key_voice_limit: limits.per_key_limit(),
                adaptive_budget: soft.adaptive_budget,
                interpolation: launch_key.interpolation,
            };
            match (self.starter)(config) {
                Ok(runtime) => {
                    self.runtime = Some(runtime);
                    self.launch_key = Some(launch_key);
                    self.runtime_key = Some(runtime_key.clone());
                }
                Err(e) => {
                    self.failed_launch_key = Some(launch_key);
                    settings.ui_session.soft_synth_status = SoftSynthStatusView {
                        state: SoftSynthStatusState::Error,
                        error: Some(e),
                        ..Default::default()
                    };
                }
            }
        }

        if let Some(runtime) = self.runtime.as_ref() {
            if self.runtime_key.as_ref() != Some(&runtime_key) {
                let prev = self.runtime_key.as_ref();
                if prev.is_none_or(|p| p.volume_bits != runtime_key.volume_bits) {
                    runtime.set_master_volume(soft.effective_volume());
                }
                if prev.is_none_or(|p| {
                    p.max_voices != runtime_key.max_voices
                        || p.key_voice_limit != runtime_key.key_voice_limit
                }) {
                    runtime.set_polyphony(limits.global_limit(), limits.per_key_limit());
                }
                if prev.is_none_or(|p| p.adaptive_budget != runtime_key.adaptive_budget) {
                    runtime.set_adaptive_budget(soft.adaptive_budget);
                }
                if prev.is_none_or(|p| p.soundfont_paths != runtime_key.soundfont_paths) {
                    runtime
                        .set_soundfont_paths(soundfont_paths.iter().map(PathBuf::from).collect());
                }
                self.runtime_key = Some(runtime_key);
            }
            if settings.ui_session.soft_synth_panic_request {
                settings.ui_session.soft_synth_panic_request = false;
                runtime.panic();
            }
            let status = runtime.status();
            settings.ui_session.soft_synth_status = status_view(&status);
        }

        if settings.ui_session.show_settings {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    /// 应用退出：停止线程并释放虚拟 MIDI 端口与输出流。
    pub(crate) fn shutdown(&mut self) {
        self.stop_runtime();
    }

    #[cfg(test)]
    fn has_runtime(&self) -> bool {
        self.runtime.is_some()
    }
}

fn status_view(status: &SoftSynthStatus) -> SoftSynthStatusView {
    let state = match status.state {
        SoftSynthState::Stopped => SoftSynthStatusState::Stopped,
        SoftSynthState::Starting => SoftSynthStatusState::Starting,
        SoftSynthState::Running => SoftSynthStatusState::Running,
        SoftSynthState::Error => SoftSynthStatusState::Error,
    };
    SoftSynthStatusView {
        state,
        error: status.error.clone(),
        sample_rate: status.sample_rate,
        active_voices: status.active_voices,
        fading_voices: status.fading_voices,
        effective_voice_budget: status.effective_voice_budget,
        queue_capacity: status.queue_capacity,
        queue_occupancy: status.queue_occupancy,
        queue_peak: status.queue_peak,
        dropped_total: status.dropped_total,
        overflow_count: status.overflow_count,
        panic_count: status.panic_count,
        received_events: status.received_events,
        late_events: status.late_events,
        late_max_frames: status.late_max_frames,
        output_peak: status.output_peak,
        output_peak_max: status.output_peak_max,
        underrun_frames: status.underrun_frames,
        underrun_callbacks: status.underrun_callbacks,
        output_muted_blocks: status.output_safety.total_muted_blocks(),
        output_non_finite_samples: status
            .output_safety
            .non_finite_samples
            .saturating_add(status.output_safety.device_non_finite_samples),
        output_abnormal_samples: status
            .output_safety
            .abnormal_samples
            .saturating_add(status.output_safety.device_abnormal_samples),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct FakeCounters {
        started: AtomicUsize,
        stopped: AtomicUsize,
        panics: AtomicUsize,
        started_configs: Mutex<Vec<SoftSynthConfig>>,
        soundfonts: Mutex<Vec<Vec<PathBuf>>>,
        volumes: Mutex<Vec<f32>>,
        polyphony: Mutex<Vec<(usize, Option<usize>)>>,
        adaptive: Mutex<Vec<bool>>,
    }

    struct FakeRuntime {
        counters: Arc<FakeCounters>,
        status: SoftSynthStatus,
    }

    impl SoftSynthRuntime for FakeRuntime {
        fn status(&self) -> SoftSynthStatus {
            self.status.clone()
        }
        fn set_master_volume(&self, volume: f32) {
            self.counters
                .volumes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(volume);
        }
        fn set_polyphony(&self, max_voices: usize, key_voice_limit: Option<usize>) {
            self.counters
                .polyphony
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((max_voices, key_voice_limit));
        }
        fn set_adaptive_budget(&self, enabled: bool) {
            self.counters
                .adaptive
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(enabled);
        }
        fn set_soundfont_paths(&self, paths: Vec<PathBuf>) {
            self.counters
                .soundfonts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(paths);
        }
        fn panic(&self) {
            self.counters.panics.fetch_add(1, Ordering::Relaxed);
        }
        fn stop(&mut self) {
            self.counters.stopped.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn running_status() -> SoftSynthStatus {
        SoftSynthStatus {
            state: SoftSynthState::Running,
            port_name: "Yinhe Synth".into(),
            sample_rate: 48_000,
            error: None,
            active_voices: 3,
            fading_voices: 0,
            effective_voice_budget: 14336,
            queue_capacity: 65536,
            queue_occupancy: 0,
            queue_peak: 2,
            dropped_total: 0,
            overflow_count: 0,
            panic_count: 0,
            scheduled_events: 4,
            late_events: 0,
            late_max_frames: 0,
            pending_peak: 1,
            received_events: 4,
            rendered_blocks: 10,
            input_latency_frames: 1536,
            output_callback_frames: 256,
            output_playback_delay_frames: 256,
            soundfont_generation: 0,
            output_peak: 0.25,
            output_peak_max: 0.5,
            underrun_frames: 0,
            underrun_callbacks: 0,
            output_safety: Default::default(),
        }
    }

    fn enabled_settings() -> AudioSettings {
        use yinhe_editor_core::config::{GlobalSfConfig, SfEntry};
        let mut settings = AudioSettings::default();
        settings.soft_synth.enabled = true;
        settings.global_sf_config = GlobalSfConfig {
            entries: vec![
                SfEntry {
                    path: "/global/a.sfz".into(),
                    name: "A".into(),
                    enabled: true,
                },
                SfEntry {
                    path: "/global/disabled.sfz".into(),
                    name: "Disabled".into(),
                    enabled: false,
                },
                SfEntry {
                    path: "/global/b.sf2".into(),
                    name: "B".into(),
                    enabled: true,
                },
            ],
        };
        settings
    }

    #[test]
    fn host_starts_once_and_stops_on_disable() {
        let counters = Arc::new(FakeCounters::default());
        let counters_cb = Arc::clone(&counters);
        let host_starter: SoftSynthStarter = Box::new(move |cfg| {
            counters_cb.started.fetch_add(1, Ordering::Relaxed);
            counters_cb
                .started_configs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(cfg);
            Ok(Box::new(FakeRuntime {
                counters: Arc::clone(&counters_cb),
                status: running_status(),
            }))
        });
        let mut host = SoftSynthHost::new_with_starter(host_starter);
        let mut settings = enabled_settings();
        let ctx = egui::Context::default();

        host.sync(&ctx, &mut settings);
        assert_eq!(counters.started.load(Ordering::Relaxed), 1);
        assert_eq!(
            settings.ui_session.soft_synth_status.state,
            SoftSynthStatusState::Running
        );
        assert_eq!(host.runtime_key.as_ref().map(|k| k.max_voices), Some(14336));

        // 同配置重复同步不得重启。
        host.sync(&ctx, &mut settings);
        assert_eq!(counters.started.load(Ordering::Relaxed), 1);
        assert_eq!(counters.stopped.load(Ordering::Relaxed), 0);

        // 运行参数变化走命令，不重启。
        settings.soft_synth.master_volume = 0.35;
        settings.soft_synth.adaptive_budget = false;
        settings.soft_synth.max_voices = 512;
        host.sync(&ctx, &mut settings);
        assert_eq!(counters.started.load(Ordering::Relaxed), 1);
        assert_eq!(
            counters
                .volumes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .last()
                .copied(),
            Some(0.35)
        );
        assert_eq!(
            counters
                .adaptive
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .last()
                .copied(),
            Some(false)
        );
        assert!(
            counters
                .soundfonts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty(),
            "仅音量/复音/自适应变化不应重载音色库"
        );

        // Panic 请求被消费且只在运行态调用。
        settings.ui_session.soft_synth_panic_request = true;
        host.sync(&ctx, &mut settings);
        assert!(!settings.ui_session.soft_synth_panic_request);
        assert_eq!(counters.panics.load(Ordering::Relaxed), 1);

        // 禁用释放。
        settings.soft_synth.enabled = false;
        host.sync(&ctx, &mut settings);
        assert_eq!(counters.stopped.load(Ordering::Relaxed), 1);
        assert!(!host.has_runtime());
        assert_eq!(
            settings.ui_session.soft_synth_status.state,
            SoftSynthStatusState::Stopped
        );
    }

    #[test]
    fn host_restarts_on_port_or_interpolation_change_and_retry() {
        let counters = Arc::new(FakeCounters::default());
        let counters_cb = Arc::clone(&counters);
        let host_starter: SoftSynthStarter = Box::new(move |cfg| {
            counters_cb.started.fetch_add(1, Ordering::Relaxed);
            counters_cb
                .started_configs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(cfg);
            Ok(Box::new(FakeRuntime {
                counters: Arc::clone(&counters_cb),
                status: running_status(),
            }))
        });
        let mut host = SoftSynthHost::new_with_starter(host_starter);
        let mut settings = enabled_settings();
        let ctx = egui::Context::default();
        host.sync(&ctx, &mut settings);
        assert_eq!(counters.started.load(Ordering::Relaxed), 1);
        assert_eq!(
            counters.started_configs.lock().unwrap()[0].soundfont_paths,
            vec![
                PathBuf::from("/global/a.sfz"),
                PathBuf::from("/global/b.sf2")
            ],
            "初始启动应使用全局音色库启用条目顺序"
        );

        // 全局音色库变化走在线更新，端口/服务不重建。
        settings.global_sf_config.entries[0].enabled = false;
        settings.global_sf_config.entries[1].enabled = true;
        host.sync(&ctx, &mut settings);
        assert_eq!(counters.started.load(Ordering::Relaxed), 1);
        assert_eq!(counters.stopped.load(Ordering::Relaxed), 0);
        assert_eq!(
            counters
                .soundfonts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .last()
                .cloned(),
            Some(vec![
                PathBuf::from("/global/disabled.sfz"),
                PathBuf::from("/global/b.sf2")
            ]),
            "启停与顺序变化应在线下发"
        );

        settings.soft_synth.port_name = "Custom Synth".into();
        host.sync(&ctx, &mut settings);
        assert_eq!(counters.started.load(Ordering::Relaxed), 2);
        assert_eq!(counters.stopped.load(Ordering::Relaxed), 1);

        settings.interpolation = yinhe_types::Interpolation::Nearest;
        host.sync(&ctx, &mut settings);
        assert_eq!(counters.started.load(Ordering::Relaxed), 3);
        assert_eq!(counters.stopped.load(Ordering::Relaxed), 2);

        settings.ui_session.soft_synth_retry_request = true;
        host.sync(&ctx, &mut settings);
        assert!(!settings.ui_session.soft_synth_retry_request);
        assert_eq!(counters.started.load(Ordering::Relaxed), 4);
        assert_eq!(counters.stopped.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn host_survives_document_lifecycle_operations() {
        let counters = Arc::new(FakeCounters::default());
        let counters_cb = Arc::clone(&counters);
        let host_starter: SoftSynthStarter = Box::new(move |_cfg| {
            counters_cb.started.fetch_add(1, Ordering::Relaxed);
            Ok(Box::new(FakeRuntime {
                counters: Arc::clone(&counters_cb),
                status: running_status(),
            }))
        });
        let mut host = SoftSynthHost::new_with_starter(host_starter);
        let mut settings = enabled_settings();
        let ctx = egui::Context::default();
        host.sync(&ctx, &mut settings);
        let started = counters.started.load(Ordering::Relaxed);

        // 模拟新建/切换/关闭工程：仅修改文档工作区，不能触碰软音源宿主。
        let mut ws = yinhe_editor_core::workspace::Workspace::empty();
        ws.new_project();
        ws.new_project();
        let _ = ws.close_document(0);
        host.sync(&ctx, &mut settings);

        assert_eq!(counters.started.load(Ordering::Relaxed), started);
        assert_eq!(counters.stopped.load(Ordering::Relaxed), 0);
        assert!(host.has_runtime());
    }

    #[test]
    fn host_reports_starter_error_and_retries() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_cb = Arc::clone(&attempts);
        let host_starter: SoftSynthStarter = Box::new(move |_cfg| {
            if attempts_cb.fetch_add(1, Ordering::Relaxed) == 0 {
                Err("启动失败".into())
            } else {
                let counters = Arc::new(FakeCounters::default());
                Ok(Box::new(FakeRuntime {
                    counters,
                    status: running_status(),
                }))
            }
        });
        let mut host = SoftSynthHost::new_with_starter(host_starter);
        let mut settings = enabled_settings();
        let ctx = egui::Context::default();
        host.sync(&ctx, &mut settings);
        assert_eq!(
            settings.ui_session.soft_synth_status.state,
            SoftSynthStatusState::Error
        );
        assert_eq!(
            settings.ui_session.soft_synth_status.error.as_deref(),
            Some("启动失败")
        );
        settings.ui_session.soft_synth_retry_request = true;
        host.sync(&ctx, &mut settings);
        assert_eq!(
            settings.ui_session.soft_synth_status.state,
            SoftSynthStatusState::Running
        );
        assert_eq!(attempts.load(Ordering::Relaxed), 2);
    }
}
