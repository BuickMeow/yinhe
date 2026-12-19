use crate::widgets::toast::model::toast_text;

use super::*;
use yinhe_editor_core::profile::Cap;

impl App {
    /// 活跃文档的机架（不存在则补默认——机架与 documents 平行，正常路径必然同长）。
    pub(crate) fn mixer_rack_mut(&mut self, idx: usize) -> &mut MixerRack {
        if idx >= self.mix_host.mixer_racks.len() {
            self.mix_host
                .mixer_racks
                .resize_with(idx + 1, MixerRack::default);
        }
        &mut self.mix_host.mixer_racks[idx]
    }

    /// 记录混音台编辑的 undo 起点（若尚无暂存）。
    ///
    /// 高频路径（推子/旋钮拖动）每帧调用；只在首次变更时 clone 一份
    /// `MixerParams` 起点快照，指针空闲后由
    /// [`App::commit_pending_mixer_undo`] 合并提交。
    pub(crate) fn note_mixer_edit(&mut self, label: &str) {
        if self.mixer_undo_pending.is_none()
            && let Some(idx) = self.docs.workspace_mut().active_doc
        {
            let doc = &self.docs.workspace_mut().documents[idx];
            let before = Box::new(doc.mixer.clone());
            self.note_mixer_edit_before(label, before);
        }
    }

    /// 记录混音编辑的 undo 起点（使用调用方在改动前抓取的快照）。
    pub(crate) fn note_mixer_edit_before(
        &mut self,
        label: &str,
        before: Box<yinhe_mixer::MixerParams>,
    ) {
        if self.mixer_undo_pending.is_some() {
            return;
        }
        if let Some(idx) = self.docs.workspace_mut().active_doc {
            let doc = &self.docs.workspace_mut().documents[idx];
            self.mixer_undo_pending = Some((doc.doc_id, before, label.to_string()));
        }
    }

    /// 指针空闲（未按住任何鼠标键）时，把暂存的混音台编辑提交为一条 undo。
    /// 无实际变化（如点了 M/S 又点回来）时不产生 undo。
    pub(crate) fn commit_pending_mixer_undo(&mut self, ctx: &egui::Context) {
        let Some((doc_id, before, label)) = self.mixer_undo_pending.take() else {
            return;
        };
        if ctx.input(|i| i.pointer.any_down()) {
            self.mixer_undo_pending = Some((doc_id, before, label));
            return;
        }
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let doc = &mut self.docs.workspace_mut().documents[idx];
        // 拖动期间用户切换过文档（极少数场景）：暂存与当前文档不符则丢弃。
        if doc.doc_id != doc_id {
            return;
        }
        if *before == doc.mixer {
            return;
        }
        let after = Box::new(doc.mixer.clone());
        let snapshot = doc.capture_snapshot();
        doc.push_undo(
            yinhe_editor_core::history::UndoAction::MixerParams { before, after },
            &label,
            snapshot,
        );
        doc.mark_mixer_dirty();
    }

    /// 更新任意混音节点的 strip：写持久化层 + 推引擎（高频路径）。
    pub(crate) fn apply_node_strip(
        &mut self,
        idx: usize,
        node: yinhe_types::ChannelId,
        params: StripParams,
    ) {
        let doc = &mut self.docs.workspace_mut().documents[idx];
        if doc.mixer.node_strip(node) == params {
            return;
        }
        doc.mixer_mut().set_node_strip(node, params);
        doc.mark_mixer_dirty();
        if let Some(audio) = &self.audio.state.handle {
            audio
                .handle
                .send(yinhe_audio::AudioCommand::SetNodeStrip { node, params });
        }
    }

    pub(crate) fn apply_master(&mut self, idx: usize, params: MasterParams) {
        let master = &mut self.docs.workspace_mut().documents[idx]
            .mixer_mut()
            .master
            .strip;
        master.gain = params.gain;
        master.pan = params.pan;
        if let Some(audio) = &self.audio.state.handle {
            audio
                .handle
                .send(yinhe_audio::AudioCommand::SetMasterParams { params });
        }
    }

    /// 工程加载后：按 MixerParams 的 InsertRef 重建机架。
    /// 实例只加载不激活——引擎此时尚未重建，spawn 完成后由
    /// `push_mixer_state_to_engine` → `ensure_all_sent` 统一激活补发。
    /// 返回加载失败的插件名（工程要保留原引用，不能静默丢掉）。
    pub(crate) fn restore_mixer_rack(&mut self, idx: usize) -> Vec<String> {
        self.migrate_builtin_inserts(idx);
        let mixer = self.docs.workspace_mut().documents[idx].mixer.clone();
        let mut rack = MixerRack::default();
        let mut failed = Vec::new();
        for node in mixer.nodes() {
            for r in &node.inserts {
                if rack
                    .load_plugin(
                        node.id,
                        r.format,
                        &r.plugin_path,
                        &r.plugin_id,
                        &r.name,
                        r.state.as_deref(),
                        r.bypassed,
                    )
                    .is_err()
                {
                    failed.push(r.name.clone());
                }
            }
        }
        for r in &mixer.master.inserts {
            if rack
                .load_plugin(
                    InsertTarget::Master,
                    r.format,
                    &r.plugin_path,
                    &r.plugin_id,
                    &r.name,
                    r.state.as_deref(),
                    r.bypassed,
                )
                .is_err()
            {
                failed.push(r.name.clone());
            }
        }
        if idx >= self.mix_host.mixer_racks.len() {
            self.mix_host
                .mixer_racks
                .resize_with(idx + 1, MixerRack::default);
        }
        self.mix_host.mixer_racks[idx] = rack;
        failed
    }

    /// 迁移：移除旧工程残留的内置效果器（ChannelGain/Pan/Filter）insert。
    /// 通道处理已内置到音源的通道处理段（yinhe-audio `ChannelDspChain`），
    /// 保留会双重处理 CC7/10/11/71/74；确有移除时标脏以便保存清理结果。
    fn migrate_builtin_inserts(&mut self, idx: usize) {
        let doc = &mut self.docs.workspace_mut().documents[idx];
        if strip_builtin_inserts(&mut doc.mixer) {
            doc.mark_mixer_dirty();
        }
    }

    /// 工程加载后：按 MixerParams.instruments 重建乐器机架。
    /// 与 restore_mixer_rack 同理——只加载不激活，引擎重建后由
    /// push_mixer_state_to_engine → ensure_all_sent 统一激活补发。
    pub(crate) fn restore_instrument_rack(&mut self, idx: usize) -> Vec<String> {
        let mixer = self.docs.workspace_mut().documents[idx].mixer.clone();
        let mut rack = InstrumentRack::default();
        let mut failed = Vec::new();
        let doc = &self.docs.workspace_mut().documents[idx];
        for (ch, rack_params) in mixer.racks.iter().enumerate() {
            let hosts = doc.instrument_hosts(ch as u8);
            for r in &rack_params.instruments {
                for lc in &hosts {
                    if rack
                        .add(
                            ch as u8,
                            *lc,
                            r.uid,
                            r.format,
                            &r.plugin_path,
                            &r.plugin_id,
                            &r.name,
                            r.state.as_deref(),
                        )
                        .is_err()
                    {
                        failed.push(r.name.clone());
                    }
                }
            }
        }
        if idx >= self.mix_host.instrument_racks.len() {
            self.mix_host
                .instrument_racks
                .resize_with(idx + 1, InstrumentRack::default);
        }
        self.mix_host.instrument_racks[idx] = rack;
        failed
    }

    /// 同步每轨 LC 的机架链：删除已失效的，补齐新增的。
    pub(crate) fn sync_track_lc_racks(&mut self, idx: usize) {
        let Some(doc) = self.docs.workspace_mut().documents.get(idx) else {
            return;
        };
        let mixer = doc.mixer.clone();
        let handle = self.audio.state.handle.as_ref().map(|a| &a.handle);
        if idx < self.mix_host.mixer_racks.len() {
            let valid_nodes: std::collections::HashSet<yinhe_types::ChannelId> = mixer
                .nodes()
                .map(|node| node.id)
                .chain(std::iter::once(yinhe_types::ChannelId::Master))
                .collect();
            self.mix_host.mixer_racks[idx].retain_channels(&valid_nodes, handle);
            self.mix_host.mixer_racks[idx].ensure_track_lc_chains(&mixer);
        }
    }

    /// 引擎 spawn 完成后：全量同步混音台（参数 + 各 insert 处理器补发 + 乐器安装）。
    pub(crate) fn push_mixer_state_to_engine(&mut self, idx: usize) {
        let Self {
            audio,
            docs,
            mix_host,
            settings,
            ..
        } = self;
        let workspace = docs.workspace_mut();
        let audio_settings = settings.audio_mut();
        let mixer_racks = &mut mix_host.mixer_racks;
        let instrument_racks = &mut mix_host.instrument_racks;
        let Some(audio) = audio.state.handle.as_ref() else {
            return;
        };
        // 失效冻结保留在工程里（UI 可显示/重新冻结），但推给引擎的副本剔除，
        // 播放回退到实时输出。黑乐谱工作区再额外中性化混音参数。
        let mut params = yinhe_editor_core::engine_mixer_params(
            &workspace.documents[idx].mixer,
            audio_settings.profile,
        );
        params.strip_stale_freezes(workspace.documents[idx].data.revision);
        audio
            .handle
            .send(yinhe_audio::AudioCommand::SetMixerParams {
                params: Box::new(params),
            });
        if idx >= mixer_racks.len() {
            mixer_racks.resize_with(idx + 1, MixerRack::default);
        }
        if audio_settings.profile.has(Cap::PluginEffect) {
            mixer_racks[idx].ensure_all_sent(&audio.handle, audio.sample_rate);
        }
        if idx >= instrument_racks.len() {
            instrument_racks.resize_with(idx + 1, InstrumentRack::default);
        }
        if audio_settings.profile.has(Cap::PluginInstrument) {
            instrument_racks[idx].ensure_all_sent(&audio.handle, audio.sample_rate);
        }
    }

    /// 每帧：回收渲染线程退回的 insert 处理器 + 轮询插件反向请求。
    /// restart/移除退回的槽位在同一帧由 ensure_all_sent 补发（幂等，只补
    /// sent=false 的槽位）。
    pub(crate) fn poll_mixer_plugins(&mut self) {
        let Self {
            audio,
            mix_host,
            settings,
            platform,
            ..
        } = self;
        let audio_settings = settings.audio_mut();
        let mixer_racks = &mut mix_host.mixer_racks;
        let instrument_racks = &mut mix_host.instrument_racks;
        let active_doc = audio.state.active_doc;
        let Some(audio) = audio.state.handle.as_ref() else {
            return;
        };
        let returned = audio.handle.drain_insert_returns();
        let instrument_returned = audio.handle.drain_instrument_returns();
        let Some(idx) = active_doc else {
            if !returned.is_empty() {
                tracing::warn!(
                    "引擎退回 {} 个 insert 处理器，但无绑定文档可回收",
                    returned.len()
                );
            }
            if !instrument_returned.is_empty() {
                tracing::warn!(
                    "引擎退回 {} 个乐器处理器，但无绑定文档可回收",
                    instrument_returned.len()
                );
            }
            return;
        };
        if idx >= mixer_racks.len() {
            mixer_racks.resize_with(idx + 1, MixerRack::default);
        }
        if idx >= instrument_racks.len() {
            instrument_racks.resize_with(idx + 1, InstrumentRack::default);
        }
        let rack = &mut mixer_racks[idx];
        if !returned.is_empty() {
            rack.on_returns(returned);
        }
        let irack = &mut instrument_racks[idx];
        if !instrument_returned.is_empty() {
            irack.on_returns(instrument_returned);
        }
        rack.poll_requests(Some(&audio.handle));
        irack.poll_requests(&audio.handle);
        if audio_settings.profile.has(Cap::PluginEffect) {
            rack.ensure_all_sent(&audio.handle, audio.sample_rate);
        }
        if audio_settings.profile.has(Cap::PluginInstrument) {
            irack.ensure_all_sent(&audio.handle, audio.sample_rate);
        }
        // 运行期插件超时：只旁通，不杀引擎、不动工程引用。
        // 隔离宿主：超时/崩溃只旁通，槽位与工程引用保留。
        let isolated = rack.poll_isolated(std::time::Duration::from_millis(100));
        let timeouts = rack.poll_plugin_timeouts() + isolated;
        if timeouts > 0 {
            platform.notifications.push(
                crate::widgets::toast::ToastKind::Warning,
                toast_text!("toast.plugin_timeout_title"),
                toast_text!("toast.plugin_timeout", n = timeouts),
            );
        }
    }
}
