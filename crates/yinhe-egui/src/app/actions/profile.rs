//! 工作区配置档切换（DAW / 黑乐谱）。
//!
//! 切换分两段：
//! 1. 同步所有插件的 state → 关原生窗口 → 拆音频引擎；
//! 2. 等 teardown 把全部处理器退回后，按新工作区重建机架并钳制 UI。
//!
//! 这样不会在渲染线程还持有处理器时 drop 插件实例，也不会丢未保存的
//! 插件参数（自动保存跳过插件 state 同步，不能靠存盘兜底）。

use eframe::egui;
use yinhe_editor_core::profile::{Cap, Profile};

use crate::app::App;
use crate::chrome::mode_bar::ViewMode;

impl App {
    /// 当前工作区。
    pub(crate) fn profile(&self) -> Profile {
        self.audio_settings.profile
    }

    /// 当前工作区是否开放某个能力。
    pub(crate) fn cap(&self, cap: Cap) -> bool {
        self.audio_settings.profile.has(cap)
    }

    /// 切换工作区。
    pub(crate) fn switch_profile(&mut self, profile: Profile, ctx: &egui::Context) {
        if self.profile() == profile || self.pending_profile.is_some() {
            return;
        }
        // 加载中/待激活切换会与 bring-up 抢机架，等音频就绪再说。
        if self.file_loader.is_loading() || self.audio_state.pending_doc_activate.is_some() {
            return;
        }
        self.sync_all_plugin_states();
        {
            let Self {
                audio_state,
                mixer_racks,
                instrument_racks,
                ..
            } = self;
            if let Some(audio) = audio_state.handle.as_ref() {
                audio.handle.send(yinhe_audio::AudioCommand::Stop);
                // 先主动收回处理器，让插件尽早停止发声；随后的 teardown 会
                // 兜底收齐尚未处理的槽位。
                for rack in mixer_racks.iter_mut() {
                    rack.deactivate_all(&audio.handle);
                }
                for rack in instrument_racks.iter_mut() {
                    rack.deactivate_all(&audio.handle);
                }
            }
        }
        self.close_all_plugin_gui();
        self.pending_profile = Some(profile);
        self.teardown_audio();
        // 没有引擎（或没有绑定文档）时不会产生待回收批次，直接落地。
        if self.audio_state.pending_teardown_returns.is_none() {
            self.finish_pending_profile_switch(ctx);
        }
    }

    /// 按当前工作区从工程配置重建某文档的插件机架。
    pub(crate) fn restore_profile_racks(&mut self, idx: usize) {
        if self.cap(Cap::PluginEffect) {
            self.restore_mixer_rack(idx);
        }
        if self.cap(Cap::PluginInstrument) {
            self.restore_instrument_rack(idx);
        }
    }

    /// 切到某文档时补齐插件机架。
    ///
    /// 只补当前文档：切工作区时若批量实例化所有打开的工程，插件多的会话
    /// 会卡住 UI。其它文档等真正切过去时再补。
    pub(crate) fn ensure_active_profile_racks(&mut self, idx: usize) {
        if !self.cap(Cap::PluginEffect) && !self.cap(Cap::PluginInstrument) {
            return;
        }
        let Some(has_config) = self.workspace.documents.get(idx).map(doc_has_plugin_config) else {
            return;
        };
        if !has_config {
            return;
        }
        if self.cap(Cap::PluginEffect)
            && self
                .mixer_racks
                .get(idx)
                .is_none_or(|rack| rack.is_plugin_free())
        {
            self.restore_mixer_rack(idx);
        }
        if self.cap(Cap::PluginInstrument)
            && self
                .instrument_racks
                .get(idx)
                .is_none_or(|rack| rack.is_plugin_free())
        {
            self.restore_instrument_rack(idx);
        }
    }

    /// 把所有文档的插件实例状态写回 `doc.mixer`（不标脏）。
    pub(crate) fn sync_all_plugin_states(&mut self) {
        let Self {
            workspace,
            mixer_racks,
            instrument_racks,
            ..
        } = self;
        for idx in 0..workspace.documents.len() {
            let mixer = &mut workspace.documents[idx].mixer;
            if let Some(rack) = mixer_racks.get_mut(idx) {
                rack.sync_states_to(mixer);
            }
            if let Some(rack) = instrument_racks.get_mut(idx) {
                rack.sync_states_to(mixer);
            }
        }
    }

    /// 关闭所有插件原生窗口。
    pub(crate) fn close_all_plugin_gui(&mut self) {
        for rack in &mut self.mixer_racks {
            rack.close_all_gui();
        }
        for rack in &mut self.instrument_racks {
            rack.close_all_gui();
        }
    }

    /// teardown 收回全部处理器后落地工作区切换。
    ///
    /// 旧机架里的实例已经不在渲染线程（处理器由 `on_returns` 收回），
    /// 可以直接 drop。切回 DAW 时从 `doc.mixer` 重新加载配置。
    pub(crate) fn finish_pending_profile_switch(&mut self, ctx: &egui::Context) {
        let Some(profile) = self.pending_profile.take() else {
            return;
        };

        // 先切 profile：restore_profile_racks 按 `cap()` 决定是否加载。
        self.audio_settings.profile = profile;
        for idx in 0..self.workspace.documents.len() {
            if idx < self.mixer_racks.len() {
                self.mixer_racks[idx] = crate::mix::MixerRack::default();
            }
            if idx < self.instrument_racks.len() {
                self.instrument_racks[idx] = crate::mix::InstrumentRack::default();
            }
        }
        // 只恢复活动文档；其它文档切过去时由 ensure_active_profile_racks 补。
        if let Some(idx) = self.workspace.active_doc {
            self.restore_profile_racks(idx);
        }

        self.audio_settings.save();
        self.clamp_profile_ui(ctx);
    }

    /// 把当前工作区不开放的视图/浮窗/选择器收起。
    pub(crate) fn clamp_profile_ui(&mut self, ctx: &egui::Context) {
        if !self.cap(Cap::MixerView) {
            if self.view_mode == ViewMode::Mix {
                self.view_mode = ViewMode::Arrange;
            }
            if matches!(
                self.info_content,
                Some(crate::right_panel::InfoContent::Channel(
                    yinhe_types::ChannelId::Master
                ))
            ) {
                self.info_content = None;
            }
            self.show_mixer_panel = false;
            self.show_bottom_dock = false;
            if self.float_mixer {
                self.float_mixer = false;
                crate::chrome::dialog::close_viewport(ctx, crate::app::floating::mixer_id());
            }
            if self.float_bottom_dock {
                self.float_bottom_dock = false;
                crate::chrome::dialog::close_viewport(ctx, crate::app::floating::dock_id());
            }
        }
        if !self.cap(Cap::MeterPanel) {
            self.show_meter_panel = false;
            if self.float_meter {
                self.float_meter = false;
                crate::chrome::dialog::close_viewport(ctx, crate::app::floating::meter_id());
            }
        }
        if !self.cap(Cap::PluginInstrument) {
            self.mix.instrument_picker_for = None;
        }
        if !self.cap(Cap::PluginEffect) {
            self.mix.picker_for = None;
            self.mix.param_panel = None;
        }
        if !self.cap(Cap::MixerSend) {
            self.mix.send_source = None;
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
