//! 工作区配置档切换（DAW / 黑乐谱）。
//!
//! 切换分两段：
//! 1. 同步所有插件的 state → 关原生窗口 → 拆音频引擎；
//! 2. 等 teardown 把全部处理器退回后，按新工作区重建机架并钳制 UI。
//!
//! 这样不会在渲染线程还持有处理器时 drop 插件实例，也不会丢未保存的
//! 插件参数（自动保存跳过插件 state 同步，不能靠存盘兜底）。

use crate::widgets::toast::model::toast_text;
use eframe::egui;
use yinhe_editor_core::profile::{Cap, Profile};

use crate::app::App;

impl App {
    /// 当前工作区。
    pub(crate) fn profile(&self) -> Profile {
        self.settings.audio().profile
    }

    /// 当前工作区是否开放某个能力。
    pub(crate) fn cap(&self, cap: Cap) -> bool {
        self.settings.audio().profile.has(cap)
    }

    /// 黑乐谱工作区：自动化只保留纯 MIDI target。
    pub(crate) fn midi_only_automation(&self) -> bool {
        !self.cap(Cap::MixerAutomation) && !self.cap(Cap::PluginInstrument)
    }

    /// 切换工作区。
    ///
    /// 不拆音频引擎：只收回插件处理器（实例留在内存），推新的混音参数，
    /// 音色库 key map / 采样 / 管线全部复用。切回 DAW 时重新激活实例即可。
    pub(crate) fn switch_profile(&mut self, profile: Profile, ctx: &egui::Context) {
        if self.profile() == profile {
            return;
        }
        // 加载中/待激活切换会与 bring-up 抢机架，等音频就绪再说。
        if self.jobs.file_loader.is_loading() || self.audio.state.pending_doc_activate.is_some() {
            return;
        }
        // 切到不开放录音的工作区：先结束进行中的 MIDI / 音频录音。
        crate::widgets::relative_drag::cancel_all(ctx);
        if !profile.has(Cap::Recording) {
            self.stop_recording();
            self.stop_audio_recording();
        }
        self.sync_all_plugin_states();
        {
            let Self {
                audio, mix_host, ..
            } = self;
            let (mixer_racks, instrument_racks) =
                (&mut mix_host.mixer_racks, &mut mix_host.instrument_racks);
            if let Some(audio) = audio.state.handle.as_ref() {
                audio.handle.send(yinhe_audio::AudioCommand::Stop);
                // 收回处理器但保留实例：不拆引擎，音色库/采样/管线不重载。
                for rack in mixer_racks.iter_mut() {
                    rack.deactivate_all(&audio.handle);
                }
                for rack in instrument_racks.iter_mut() {
                    rack.deactivate_all(&audio.handle);
                }
            }
        }
        self.close_all_plugin_gui();

        // 每个工作区独立布局：先快照旧布局，再载入目标工作区布局。
        let old_profile = self.settings.audio_mut().profile;
        self.sync_layout_settings();
        let old_layout = self.settings.audio_mut().layout.clone();
        match old_profile {
            Profile::Daw => self.settings.audio_mut().daw_layout = Some(old_layout.clone()),
            Profile::BlackMidi => {
                self.settings.audio_mut().black_midi_layout = Some(old_layout.clone())
            }
        }
        let next_layout = match profile {
            Profile::Daw => self.settings.audio_mut().daw_layout.clone(),
            Profile::BlackMidi => self.settings.audio_mut().black_midi_layout.clone(),
        };
        self.settings.audio_mut().layout = next_layout.unwrap_or_else(|| {
            let mut layout = old_layout;
            if profile == Profile::BlackMidi {
                layout.show_mixer_panel = false;
                layout.show_bottom_dock = false;
                layout.show_meter_panel = false;
                layout.float_mixer.floating = false;
                layout.float_bottom_dock.floating = false;
                layout.float_meter.floating = false;
            }
            if !layout.show_arrange && !layout.show_pianoroll_in_arrange && !layout.show_mixer_panel
            {
                layout.show_arrange = true;
            }
            layout
        });
        self.apply_layout_settings();

        // 先切 profile：restore/cap 都按新工作区判断。
        self.settings.audio_mut().profile = profile;
        self.settings.audio_mut().save();
        self.clamp_profile_ui(ctx);
        let midi_only = self.midi_only_automation();
        if let Some(audio) = self.audio.state.handle.as_ref() {
            audio
                .handle
                .send(yinhe_audio::AudioCommand::SetMidiOnlyAutomation { midi_only });
        }

        if let Some(idx) = self.docs.workspace_mut().active_doc {
            // 黑乐谱下加载过的文档机架为空；切回 DAW 时在这里补实例。
            self.ensure_active_profile_racks(idx);
            // 发中性化/原始混音参数；DAW 下 ensure_all_sent 重新激活实例。
            self.push_mixer_state_to_engine(idx);
        }
    }

    /// 按当前工作区从工程配置重建某文档的插件机架。
    pub(crate) fn restore_profile_racks(&mut self, idx: usize) {
        let mut failed = Vec::new();
        if self.cap(Cap::PluginEffect) {
            failed.extend(self.restore_mixer_rack(idx));
        }
        if self.cap(Cap::PluginInstrument) {
            failed.extend(self.restore_instrument_rack(idx));
        }
        self.report_missing_plugins(&failed);
    }

    /// 缺失插件只报告，不用默认值覆盖工程里的原引用：用户装回插件后
    /// 重新打开工程即可恢复。名称按去重后的数量给出。
    pub(crate) fn report_missing_plugins(&mut self, failed: &[String]) {
        if failed.is_empty() {
            return;
        }
        let mut unique: Vec<&str> = failed.iter().map(String::as_str).collect();
        unique.sort_unstable();
        unique.dedup();
        let shown = unique
            .iter()
            .take(3)
            .copied()
            .collect::<Vec<_>>()
            .join(", ");
        let more = unique.len().saturating_sub(3);
        tracing::warn!("[plugin] 加载失败 {} 个：{shown}", unique.len());
        let list = if more > 0 {
            format!("{shown} (+{})", unique.len())
        } else {
            shown
        };
        self.platform.notifications.push_sticky(
            crate::widgets::toast::ToastKind::Warning,
            toast_text!("toast.plugin_missing_title"),
            toast_text!("toast.plugin_missing", plugins = list),
        );
    }

    /// 切到某文档时补齐插件机架。
    ///
    /// 只补当前文档：切工作区时若批量实例化所有打开的工程，插件多的会话
    /// 会卡住 UI。其它文档等真正切过去时再补。
    pub(crate) fn ensure_active_profile_racks(&mut self, idx: usize) {
        if !self.cap(Cap::PluginEffect) && !self.cap(Cap::PluginInstrument) {
            return;
        }
        let Some(has_config) = self
            .docs
            .workspace_mut()
            .documents
            .get(idx)
            .map(doc_has_plugin_config)
        else {
            return;
        };
        if !has_config {
            return;
        }
        if self.cap(Cap::PluginEffect)
            && self
                .mix_host
                .mixer_racks
                .get(idx)
                .is_none_or(|rack| rack.is_plugin_free())
        {
            let _ = self.restore_mixer_rack(idx);
        }
        if self.cap(Cap::PluginInstrument)
            && self
                .mix_host
                .instrument_racks
                .get(idx)
                .is_none_or(|rack| rack.is_plugin_free())
        {
            let _ = self.restore_instrument_rack(idx);
        }
    }

    /// 把所有文档的插件实例状态写回 `doc.mixer`（不标脏）。
    pub(crate) fn sync_all_plugin_states(&mut self) {
        let Self { docs, mix_host, .. } = self;
        let workspace = docs.workspace_mut();
        for idx in 0..workspace.documents.len() {
            let mixer = &mut workspace.documents[idx].mixer;
            if let Some(rack) = mix_host.mixer_racks.get_mut(idx) {
                rack.sync_states_to(mixer);
            }
            if let Some(rack) = mix_host.instrument_racks.get_mut(idx) {
                rack.sync_states_to(mixer);
            }
        }
    }

    /// 关闭所有插件原生窗口。
    pub(crate) fn close_all_plugin_gui(&mut self) {
        for rack in &mut self.mix_host.mixer_racks {
            rack.close_all_gui();
        }
        for rack in &mut self.mix_host.instrument_racks {
            rack.close_all_gui();
        }
    }

    /// 把当前工作区不开放的视图/浮窗/选择器收起。
    pub(crate) fn clamp_profile_ui(&mut self, ctx: &egui::Context) {
        if !self.cap(Cap::MixerView) {
            if matches!(
                self.layout.info_content,
                Some(crate::right_panel::InfoContent::Channel(
                    yinhe_types::ChannelId::Master
                ))
            ) {
                self.layout.info_content = None;
            }
            self.layout.show_mixer_panel = false;
            self.layout.show_bottom_dock = false;
            if self.layout.float_mixer {
                self.layout.float_mixer = false;
                crate::chrome::dialog::close_viewport(ctx, crate::app::floating::mixer_id());
            }
            if self.layout.float_bottom_dock {
                self.layout.float_bottom_dock = false;
                crate::chrome::dialog::close_viewport(ctx, crate::app::floating::dock_id());
            }
        }
        if !self.cap(Cap::MeterPanel) {
            self.layout.show_meter_panel = false;
            if self.layout.float_meter {
                self.layout.float_meter = false;
                crate::chrome::dialog::close_viewport(ctx, crate::app::floating::meter_id());
            }
        }
        if !self.cap(Cap::PluginInstrument) {
            self.mix_host.ui.instrument_picker_for = None;
        }
        if !self.cap(Cap::PluginEffect) {
            self.mix_host.ui.picker_for = None;
            self.mix_host.ui.param_panel = None;
        }
        if !self.cap(Cap::MixerSend) {
            self.mix_host.ui.send_source = None;
        }
        // 黑乐谱：PR 自动化面板不能停留在 DAW 专属 target 上。
        if !self.cap(Cap::MixerAutomation) && !self.cap(Cap::PluginInstrument) {
            for doc in &mut self.docs.workspace_mut().documents {
                for panel in &mut doc.edit.controller_panels {
                    if !panel.selected_target.is_midi_native() {
                        panel.selected_target = yinhe_types::AutomationTarget::CC { controller: 7 };
                    }
                }
                for view in doc.edit.arr_am_views.values_mut() {
                    if !view.selected_target.is_midi_native() {
                        view.selected_target = yinhe_types::AutomationTarget::CC { controller: 7 };
                    }
                }
            }
        }
        // Clip 是 DAW 专属能力：切到黑乐谱后退出 CLIP 模式，避免残留状态。
        if !self.cap(Cap::Clip) {
            for doc in &mut self.docs.workspace_mut().documents {
                doc.edit.pr_clip_mode = false;
            }
        }
        // 录音 / 写入自动化是 DAW 专属能力。
        if !self.cap(Cap::Recording) {
            self.settings.audio_mut().automation_write = false;
        }
        // 视图开关守卫：能力裁剪后至少留一个视图，避免主区域空白。
        if !self.layout.any_view() {
            self.layout.show_arrange = true;
            self.layout_needs_save = true;
        }
    }
}

/// 工程里是否有任何插件配置（乐器或效果器）。
///
/// 只用来决定「切到该文档时要不要恢复机架」；空工程不应触发 256 个 Rack
/// 的实例化。
fn doc_has_plugin_config(doc: &yinhe_editor_core::document::Document) -> bool {
    doc.mixer
        .racks
        .iter()
        .any(|rack| !rack.instruments.is_empty())
        || !doc.mixer.master.inserts.is_empty()
        || doc.mixer.nodes().any(|node| !node.inserts.is_empty())
}
