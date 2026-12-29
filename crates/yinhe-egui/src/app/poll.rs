use crate::app::App;
use crate::widgets::toast::model::toast_text;

impl App {
    /// Poll all async operations: file loading, save completion, export completion.
    pub(in crate::app) fn poll_async_operations(&mut self, ctx: &eframe::egui::Context) {
        self.poll_file_dialogs(ctx);
        // 插件输出拓扑：restart / I/O rescan 后重查一次。
        // 音频素材：后台解码轮询（无素材时开销可忽略）。
        self.poll_audio_library();
        // 录音：引擎丢失（切设备/关工程）时停止，避免输入流悬空。
        self.poll_audio_recording();

        self.poll_file_load_result();

        self.poll_save_completion();

        self.poll_midi_export_completion();

        // LC 冻结完成轮询：写回工程素材与节点 freeze。
        self.poll_lc_freeze();

        self.poll_audio_export_completion();

        // Poll async PPQ rescale completion
        self.poll_rescale_completion();
    }

    /// Sync `automation_event_density` to the audio engine when it changes.
    pub(in crate::app) fn sync_automation_density(&mut self) {
        let density = self.settings.audio_mut().automation_event_density;
        if density != self.last_automation_density {
            self.last_automation_density = density;
            if let Some(audio) = &self.audio.state.handle {
                audio
                    .handle
                    .send(yinhe_audio::AudioCommand::SetAutomationDensity { density });
            }
        }
    }

    /// Refresh system resource monitoring (CPU, memory) if enough time has elapsed.
    /// 音频就绪后激活"加载完成"的文档（延迟显示）：切换标签页 + 弹完成 toast。
    /// 音频初始化（GpuSynth/采样上传/管线预热）完成前，音符不显示、完成
    /// 提示不弹——保证用户看到音符时点播放能立即响应。
    pub(crate) fn poll_pending_doc_activate(&mut self) {
        let Some(pending) = self.audio.state.pending_doc_activate.take() else {
            return;
        };
        let ready = self
            .audio
            .state
            .handle
            .as_ref()
            .is_some_and(|a| a.handle.audio_ready());
        if !ready {
            // 未就绪：放回，下一帧再看（进度条仍在"初始化音频"）。
            self.audio.state.pending_doc_activate = Some(pending);
            return;
        }

        #[cfg(feature = "tracy")]
        let _activate_span = tracy_client::span!("Load::Activate");
        if pending.replace_untitled && pending.idx > 0 {
            // 替换初始 Untitled：删除 index 0，新文档前移一位。
            self.docs.workspace_mut().documents.remove(0);
            if !self.mix_host.mixer_racks.is_empty() {
                self.mix_host.mixer_racks.remove(0);
            }
            if !self.mix_host.instrument_racks.is_empty() {
                self.mix_host.instrument_racks.remove(0);
            }
            let new_idx = pending.idx - 1;
            self.docs.workspace_mut().active_doc = Some(new_idx);
            // 音频已绑定同一文档（rebuild_audio_if_needed 用的 pending idx），
            // 索引前移后同步，避免误判"文档切换"触发重建。
            self.audio.state.active_doc = Some(new_idx);
        } else {
            self.docs.workspace_mut().active_doc = Some(pending.idx);
        }
        // 替换路径下 active_doc 数值可能不变（0→0），main_loop 的 switch
        // 检测不到：主动清 cull，避免旧文档空 buffer 状态让新工程首帧走错。
        self.invalidate_cull_state();
        // 完成 toast 延迟到这里：真正可播放时才宣布"加载完成"。
        self.platform.notifications.finish_progress(
            crate::widgets::toast::LOADING_PROGRESS_ID,
            crate::widgets::toast::ProgressOutcome::Completed,
            toast_text!("toast.load_done"),
            pending.file_name,
            pending.detail,
        );
    }

    pub(crate) fn refresh_system_stats(&mut self) {
        self.sys_monitor.refresh_if_needed();
    }
}

/// 加载耗时文案：不足一分钟省略“分”，不足一秒省略“秒”。
/// 例：2分15秒321毫秒 / 15秒321毫秒 / 321毫秒。
pub(crate) fn format_load_duration(d: std::time::Duration) -> String {
    let total_ms = d.as_millis();
    let mins = total_ms / 60_000;
    let secs = (total_ms % 60_000) / 1_000;
    let ms = total_ms % 1_000;
    if mins > 0 {
        format!("加载时间：{}分{}秒{}毫秒", mins, secs, ms)
    } else if secs > 0 {
        format!("加载时间：{}秒{}毫秒", secs, ms)
    } else {
        format!("加载时间：{}毫秒", ms)
    }
}

/// 判断路径是否为「拖出新窗口」产生的 temp 工程
/// （命名约定见 `App::detach_tab_to_new_window`；uuid 后缀保证不会撞名）。
pub(super) fn is_detached_temp_path(path: &str) -> bool {
    std::path::Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("yinhe-detached-") && n.ends_with(".yin"))
}

#[cfg(test)]
mod tests {
    use super::format_load_duration;

    #[test]
    fn load_duration_omits_leading_units() {
        assert_eq!(
            format_load_duration(std::time::Duration::from_millis(135_321)),
            "加载时间：2分15秒321毫秒"
        );
        assert_eq!(
            format_load_duration(std::time::Duration::from_millis(15_321)),
            "加载时间：15秒321毫秒"
        );
        assert_eq!(
            format_load_duration(std::time::Duration::from_millis(321)),
            "加载时间：321毫秒"
        );
        assert_eq!(
            format_load_duration(std::time::Duration::from_millis(0)),
            "加载时间：0毫秒"
        );
    }
}
