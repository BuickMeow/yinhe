use crate::widgets::toast::ToastKind;
use crate::widgets::toast::model::toast_text;
use eframe::egui;

use crate::app::App;
use rust_i18n::t;
use yinhe_editor_core::profile::Cap;

use yinhe_theme::AutomationTargetLabel;

impl App {
    /// 每帧渲染内部模态与少数保留的独立窗口弹窗（主窗口视口）。
    pub(in crate::app) fn show_dialogs(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();

        // ── GPU device-lost 处理 ──
        // 全局标志：所有 RenderContext（含自动化面板）共享同一回调，
        // 不再依赖 OR 多个实例的结果。见 `render_context::device_lost_global`。
        let device_lost = crate::render_context::device_lost_global();

        // ── spawn 失败 ──
        // `poll_audio_spawn` 失败时已发一条常驻通知（带「重置音频」按钮），
        // 这里不再强制弹设备切换对话框：失败可能只是暂时性的（设备占用/
        // 采样率之争），用户点通知上的重试即可，成功 spawn 后状态自动清掉。
        // `spawn_error` 仍然保留（`rebuild_audio_if_needed` 据此不自动重试，
        // 避免每秒刷屏），由重试/切设备/切文档清除。

        // ── 音频设备切换检测 ──
        // 两种触发场景，都走同一个"音频设备切换"对话框：
        //
        // 1. cpal `stream_error`（设备热拔/驱动崩溃，流已死）→ 必须切换，不显示"保持当前"按钮
        // 2. 设备列表变更（插拔耳机，流还活着）→ 可选切换，显示"保持当前"按钮
        //
        // 为什么用轮询而不是 cpal 的 error callback：
        // cpal 的 `Output` 模式（绑定具体设备）只有 `DisconnectManager`，
        // 监听 `kAudioDevicePropertyDeviceIsAlive`（设备是否活着），不监听默认设备变更。
        // 插耳机时扬声器仍活着，所以 `stream_error` 不会触发。
        // 只有用 `DefaultOutput` 模式才会有 `DefaultOutputMonitor`，但那会自动 reroute，
        // 不符合"弹对话框手动选"的期望。所以这里自己轮询设备列表。
        let audio_dead = self
            .audio
            .state
            .handle
            .as_ref()
            .map(|h| h.handle.stream_error())
            .unwrap_or(false);
        // 用户选择的是"系统默认/自动"设备（None）：设备变更时直接重连到新的默认
        // 设备，不弹切换对话框。
        let using_default_device = self.settings.audio_mut().output_device_name.is_none();
        if audio_dead && !self.audio.state.device_switch_pending {
            if using_default_device {
                self.respawn_audio();
            } else {
                // 场景 1：流已死，必须切换
                self.audio.state.device_switch_pending = true;
                self.audio.state.device_switch_required = true;
                self.audio.state.device_switch_error = None;
            }
        } else if !self.audio.state.device_switch_pending {
            // 场景 2：轮询设备列表变更（每秒一次，避免每帧调 cpal 枚举）
            let now = std::time::Instant::now();
            let should_poll = self
                .audio
                .state
                .last_device_poll
                .map(|t| now.duration_since(t) >= std::time::Duration::from_secs(1))
                .unwrap_or(true);
            if should_poll {
                let devices = yinhe_audio::list_output_devices();
                // 首次轮询只记录，不触发（last_known_devices 为空表示还没初始化）
                if !self.audio.state.last_known_devices.is_empty()
                    && devices != self.audio.state.last_known_devices
                {
                    if using_default_device {
                        // 跟随系统默认：静默重连到新的默认设备
                        self.respawn_audio();
                    } else {
                        // 检测到设备变更 —— 暂停播放
                        if let Some(audio) = &self.audio.state.handle {
                            audio.handle.send(yinhe_audio::AudioCommand::Pause);
                        }
                        self.audio.state.device_switch_pending = true;
                        self.audio.state.device_switch_required = false;
                        self.audio.state.device_switch_error = None;
                    }
                }
                self.audio.state.last_known_devices = devices.clone();
                self.settings.audio_mut().ui_session.available_devices = devices;
                self.audio.state.last_device_poll = Some(now);
                ctx.request_repaint_after(std::time::Duration::from_secs(1));
            } else {
                ctx.request_repaint_after(std::time::Duration::from_secs(1));
            }
        }

        if self.audio.state.device_switch_pending {
            use crate::dialogs::audio_device_switch::AudioDeviceSwitchAction;
            match crate::dialogs::audio_device_switch::show_viewport(
                &ctx,
                &self.settings.audio_mut().ui_session.available_devices,
                self.audio.state.device_switch_error.as_deref(),
                !self.audio.state.device_switch_required,
            ) {
                AudioDeviceSwitchAction::None => {}
                AudioDeviceSwitchAction::Switch(name) => {
                    self.switch_audio_device(name);
                }
                AudioDeviceSwitchAction::Refresh => {
                    let devices = yinhe_audio::list_output_devices();
                    self.audio.state.last_known_devices = devices.clone();
                    self.settings.audio_mut().ui_session.available_devices = devices;
                }
                AudioDeviceSwitchAction::KeepCurrent => {
                    // 用户选择保持当前设备：关闭对话框，更新 last_known_devices
                    // 避免下帧轮询又触发
                    self.audio.state.device_switch_pending = false;
                    self.audio.state.device_switch_error = None;
                    self.audio.state.last_known_devices = self
                        .settings
                        .audio_mut()
                        .ui_session
                        .available_devices
                        .clone();
                }
                AudioDeviceSwitchAction::Exit => {
                    // 走统一退出流程：有未保存修改时先弹确认，不能直接关窗。
                    self.request_exit();
                }
            }
        }

        if device_lost {
            // 自动保全 + 重启恢复；失败时内部回退到手动重启弹窗
            self.handle_device_lost(&ctx);
        }

        // ── 自动保存恢复询问 ──
        if self.jobs.autosave.show_recovery_dialog {
            let entries = self.jobs.autosave.recovery.clone().unwrap_or_default();
            match crate::dialogs::autosave_recovery::show_viewport(
                &ctx,
                &entries,
                &mut self.jobs.autosave.show_recovery_dialog,
            ) {
                crate::dialogs::autosave_recovery::RecoveryAction::Restore => {
                    if self.jobs.autosave.demo_recovery {
                        self.jobs.autosave.recovery = None;
                        self.jobs.autosave.demo_recovery = false;
                    } else {
                        self.restore_autosave_entries(entries);
                    }
                }
                crate::dialogs::autosave_recovery::RecoveryAction::Discard => {
                    if self.jobs.autosave.demo_recovery {
                        self.jobs.autosave.recovery = None;
                        self.jobs.autosave.demo_recovery = false;
                    } else {
                        self.discard_recovery(&entries);
                    }
                }
                crate::dialogs::autosave_recovery::RecoveryAction::None => {}
            }
            if !self.jobs.autosave.show_recovery_dialog {
                self.jobs.autosave.demo_recovery = false;
            }
        }

        // ── MIRINAE 区域段损坏恢复 ──
        let active_doc_id = self
            .docs
            .workspace()
            .active_doc
            .and_then(|idx| self.docs.workspace().documents.get(idx))
            .map(|doc| doc.doc_id);
        if let Some(notice) = self.dialogs.mirinae_recovery.clone()
            && Some(notice.doc_id) == active_doc_id
        {
            use crate::dialogs::mirinae_recovery::MirinaeRecoveryAction;
            match crate::dialogs::mirinae_recovery::show_modal(&ctx, &notice) {
                MirinaeRecoveryAction::None => {}
                MirinaeRecoveryAction::CloseProject => {
                    self.dialogs.mirinae_recovery = None;
                    self.close_document_by_id(notice.doc_id);
                }
                MirinaeRecoveryAction::Continue => {
                    self.dialogs.mirinae_recovery = None;
                }
                MirinaeRecoveryAction::SaveRecoveryCopy => {
                    self.dialogs.mirinae_recovery = None;
                    self.save_recovery_copy_dialog_for(notice.doc_id);
                }
            }
        }

        // ── About window ──
        crate::dialogs::about::show_modal(&ctx, &mut self.show_about);

        // ── Settings dialog ──
        let prev_allow = self.settings.audio_mut().file_tasks.allow_overlapping_notes;
        let prev_behavior = self
            .settings
            .audio_mut()
            .file_tasks
            .overlap_blocked_behavior;
        // show_viewport 的返回值语义是「设置窗口已关闭」（dialogs/settings.rs
        // 末尾 `!settings.show_settings`）。关闭时必须让设置落地：spawn 输入
        // （采样率/缓冲/设备/后端/插值）与引擎创建快照比对，不一致则 teardown
        // 重建；全局音色库在活引擎上在线替换；力度阈值等参数发命令应用。
        // 注意：不能拿"关闭帧开始时的设置"做 diff——设置值在窗口打开期间就已
        // 改好，关闭帧的 prev 已经是新值，diff 恒等 → 永远不重建（曾经的
        // 「改设置必须重启 App」根因）。
        let (settings_closed, settings_changed) = crate::dialogs::settings::show_viewport(
            &ctx,
            self.settings.audio_mut(),
            &self.audio.state.handle,
        );
        if settings_closed {
            self.apply_settings_on_close();
        } else if settings_changed {
            // 设置窗口开着时改音色库：即时应用（切换即生效，不必等关窗）。
            self.sync_soundfonts_online();
        }
        if let Some(dialog) = crate::dialogs::demo::take_request(&ctx) {
            self.open_demo_dialog(&ctx, dialog);
        }
        if self.settings.audio_mut().file_tasks.allow_overlapping_notes != prev_allow
            || self
                .settings
                .audio_mut()
                .file_tasks
                .overlap_blocked_behavior
                != prev_behavior
        {
            for doc in &mut self.docs.workspace_mut().documents {
                doc.edit.allow_overlapping_notes =
                    self.settings.audio_mut().file_tasks.allow_overlapping_notes;
                doc.edit.overlap_blocked_behavior = self
                    .settings
                    .audio_mut()
                    .file_tasks
                    .overlap_blocked_behavior;
            }
        }

        // ── Memory breakdown ──
        #[cfg(target_os = "macos")]
        let metal_size = {
            // 所有 RenderContext 共用 eframe 的同一个 wgpu Device，
            // MTLDevice.currentAllocatedSize() 是整设备统计；对多个上下文求和
            // 会把同一份显存重复累加（之前 2230MiB 显示成 4634MiB 的原因）。
            self.gpu.pr_ctx.metal_allocated_size().unwrap_or(0)
        };
        #[cfg(not(target_os = "macos"))]
        let metal_size = 0u64;
        crate::dialogs::memory_breakdown::show_modal(
            &ctx,
            &mut self.show_mem_breakdown,
            self.sys_monitor.mem_mb,
            metal_size,
        );

        // ── Loading toast（替代 loading_overlay viewport）──
        // 文件加载阶段的 progress 用 toast；archive picker / password 走内部模态
        // 若 toast 正在离开（用户点了 X/取消），不再 upsert，避免复活
        if self
            .platform
            .notifications
            .is_dismissed(crate::widgets::toast::LOADING_PROGRESS_ID)
        {
            // 检测取消：toast 的 stop 按钮置位 cancel flag 则真正取消加载
            if let Some(flag) = self
                .platform
                .notifications
                .get_cancel_flag(crate::widgets::toast::LOADING_PROGRESS_ID)
                && flag.load(std::sync::atomic::Ordering::Relaxed)
            {
                self.jobs.file_loader.cancel_loading();
                self.platform
                    .notifications
                    .dismiss(crate::widgets::toast::LOADING_PROGRESS_ID);
            }
        } else if self.jobs.file_loader.is_loading() {
            // 检测 toast 侧取消（用户点 stop 按钮置位 cancel flag；X 只收起不取消）
            if let Some(flag) = self
                .platform
                .notifications
                .get_cancel_flag(crate::widgets::toast::LOADING_PROGRESS_ID)
                && flag.load(std::sync::atomic::Ordering::Relaxed)
            {
                self.jobs.file_loader.cancel_loading();
                self.platform
                    .notifications
                    .dismiss(crate::widgets::toast::LOADING_PROGRESS_ID);
            } else if self.jobs.file_loader.progress_visible() {
                // 卡片只建一次，进度文案渲染时 pull，不再每帧拷贝
                let src = std::sync::Arc::new(self.jobs.file_loader.toast_source());
                self.platform.notifications.ensure_progress(
                    crate::widgets::toast::LOADING_PROGRESS_ID,
                    crate::widgets::toast::ToastKind::Info,
                    src,
                );
            }
        }

        // ── 保存进度 toast（替代 save_overlay viewport）──
        // “准备中…”由 source 在状态缺失时自行返回，卡片只建一次，进度渲染时 pull
        if self
            .platform
            .notifications
            .is_dismissed(crate::widgets::toast::SAVE_PROGRESS_ID)
        {
        } else if self.jobs.is_saving() {
            let src = std::sync::Arc::new(crate::dialogs::save_overlay::SaveToastSource {
                state: self.jobs.save_progress.clone(),
                pause: self.jobs.save_pause.clone(),
            });
            self.platform.notifications.ensure_progress(
                crate::widgets::toast::SAVE_PROGRESS_ID,
                crate::widgets::toast::ToastKind::Info,
                src,
            );
        }

        // ── Archive picker ──
        let picker_action = crate::dialogs::archive_picker::show_modal(
            &ctx,
            &mut self.jobs.file_loader.archive_picker,
        );
        use crate::dialogs::archive_picker::ArchivePickerAction;
        let picker_handled = !matches!(picker_action, ArchivePickerAction::None);
        match picker_action {
            ArchivePickerAction::LoadFile { archive, entry } => {
                self.jobs
                    .file_loader
                    .start_load_from_archive(archive, entry);
                self.jobs.file_loader.archive_picker = None;
            }
            ArchivePickerAction::Cancel => {
                self.jobs.file_loader.archive_picker = None;
            }
            ArchivePickerAction::Error(ref msg) => {
                self.show_error(toast_text!("toast.open_failed"), msg.to_string());
                self.jobs.file_loader.archive_picker = None;
            }
            ArchivePickerAction::None => {}
        }
        if picker_handled {
            ctx.request_repaint();
        }

        // ── Archive password prompt ──
        let pwd_action = crate::dialogs::archive_picker::show_password_prompt_modal(
            &ctx,
            &mut self.jobs.file_loader.password_prompt,
        );
        use crate::dialogs::archive_picker::PasswordPromptAction;
        let pwd_handled = !matches!(pwd_action, PasswordPromptAction::None);
        match pwd_action {
            PasswordPromptAction::Confirm { path, password } => {
                yinhe_editor_core::progress::set_visible(
                    self.jobs.file_loader.load_progress(),
                    true,
                );
                let encoding = self.settings.audio().file_tasks.midi_import_encoding;
                self.jobs
                    .file_loader
                    .start_archive(path, Some(password), encoding);
                self.jobs.file_loader.password_prompt = None;
            }
            PasswordPromptAction::Cancel => {
                self.jobs.file_loader.password_prompt = None;
            }
            PasswordPromptAction::None => {}
        }
        if pwd_handled {
            ctx.request_repaint();
        }

        // ── MIDI export progress toast（后台线程，与音频播放互不影响）──
        if self
            .platform
            .notifications
            .is_dismissed(crate::widgets::toast::MIDI_EXPORT_PROGRESS_ID)
        {
            // 用户收起卡片只翻可见性，任务继续跑；完成后 poll 会转完成卡。
        } else if self.jobs.is_midi_exporting() {
            let src = std::sync::Arc::new(crate::app::export_state::MidiExportToastSource {
                live: std::sync::Arc::clone(&self.jobs.midi_export.live),
                pause: self.jobs.midi_export.pause.clone(),
            });
            self.platform.notifications.ensure_progress(
                crate::widgets::toast::MIDI_EXPORT_PROGRESS_ID,
                crate::widgets::toast::ToastKind::Info,
                src,
            );
        }

        // ── Export progress toast（替代 export_progress viewport）──
        if self
            .platform
            .notifications
            .is_dismissed(crate::widgets::toast::EXPORT_PROGRESS_ID)
        {
            // 用户点了 X（»）只是收起卡片，不置 cancel 标志，任务继续后台跑；
            // 只有 stop 按钮才会置位 cancel flag（下一帧 poll 线程退出）。
        } else if self.jobs.is_exporting() {
            // 若 toast 侧点了取消，已置位则不再建卡，直接让线程退出
            let cancelled = self
                .platform
                .notifications
                .get_cancel_flag(crate::widgets::toast::EXPORT_PROGRESS_ID)
                .is_some_and(|f| f.load(std::sync::atomic::Ordering::Relaxed));
            if !cancelled {
                let src = std::sync::Arc::new(crate::app::export_state::ExportToastSource {
                    progress: self.jobs.export.progress.clone(),
                    cancel: self.jobs.export.cancel.clone(),
                    pause: self.jobs.export.pause.clone(),
                });
                self.platform.notifications.ensure_progress(
                    crate::widgets::toast::EXPORT_PROGRESS_ID,
                    crate::widgets::toast::ToastKind::Info,
                    src,
                );
            }
        }

        // ── LC 冻结进度 toast ──
        if self
            .platform
            .notifications
            .is_dismissed(crate::widgets::toast::FREEZE_PROGRESS_ID)
        {
        } else if self.jobs.is_freezing() {
            let cancelled = self
                .platform
                .notifications
                .get_cancel_flag(crate::widgets::toast::FREEZE_PROGRESS_ID)
                .is_some_and(|f| f.load(std::sync::atomic::Ordering::Relaxed));
            if !cancelled {
                let src = std::sync::Arc::new(crate::app::export_state::FreezeToastSource {
                    progress: self.jobs.freeze.progress.clone(),
                    cancel: self.jobs.freeze.cancel.clone(),
                });
                self.platform.notifications.ensure_progress(
                    crate::widgets::toast::FREEZE_PROGRESS_ID,
                    crate::widgets::toast::ToastKind::Info,
                    src,
                );
            }
        }

        // ── PPQ rescale progress toast（替代 rescale_overlay viewport）──
        if self
            .platform
            .notifications
            .is_dismissed(crate::widgets::toast::RESCALE_PROGRESS_ID)
        {
        } else if self.jobs.is_rescaling() {
            let cancelled = self
                .platform
                .notifications
                .get_cancel_flag(crate::widgets::toast::RESCALE_PROGRESS_ID)
                .is_some_and(|f| f.load(std::sync::atomic::Ordering::Relaxed));
            if !cancelled {
                let src = std::sync::Arc::new(crate::app::rescale_state::RescaleToastSource {
                    progress: self.jobs.rescale.progress.clone(),
                    cancel: self.jobs.rescale.cancel.clone(),
                    pause: self.jobs.rescale.pause.clone(),
                });
                self.platform.notifications.ensure_progress(
                    crate::widgets::toast::RESCALE_PROGRESS_ID,
                    crate::widgets::toast::ToastKind::Info,
                    src,
                );
            }
        }

        // ── 批处理弹窗 ──
        if self.dialogs.batch_open {
            let idx = self.docs.workspace_mut().active_doc;
            let doc = idx.and_then(|idx| self.docs.workspace_mut().documents.get_mut(idx));
            crate::dialogs::batch::show_viewport(&ctx, &mut self.dialogs.batch_open, doc);
        }

        // ── 类人化参数弹窗 ──
        self.show_humanize_dialog(&ctx);

        // ── 音符去重（OR）弹窗 ──
        self.show_overlap_remover_dialog(&ctx);

        // ── 新建音轨对话框 ──
        self.show_new_track_dialog(&ctx);

        // ── 敲击测速对话框 ──
        self.show_tap_tempo_dialog(&ctx);

        // ── 选择筛选对话框 ──
        self.show_filter_dialog(&ctx);

        // ── 调式（音阶）对话框 ──
        self.show_scale_dialog(&ctx);

        // ── 插入参数窗口（BPM / 拍号 / 音色）──
        self.show_insert_dialogs(&ctx);

        // ── 插件参数自动化选择窗口 ──
        self.show_automation_picker(&ctx);

        // ── 内置合成器配置（保留独立窗口）──
        self.show_float_panels(&ctx);

        // ── 工程设置（内部模态）──
        self.show_project_settings_dialog(&ctx);

        // ── Export settings ──
        if self.jobs.export.show_bit_depth {
            let owner_ok = self.jobs.export.dialog_owner == ctx.viewport_id();
            let doc_ok = self
                .jobs
                .export
                .dialog_doc_id
                .is_some_and(|id| self.docs.workspace().index_of_doc(id).is_some());
            let active_ok = match (
                self.jobs.export.dialog_doc_id,
                self.docs.workspace().active_doc,
            ) {
                (Some(id), Some(idx)) => self
                    .docs
                    .workspace()
                    .documents
                    .get(idx)
                    .is_some_and(|doc| doc.doc_id == id),
                _ => false,
            };
            if !doc_ok || !active_ok {
                // 绑定文档关闭/切换：取消旧导出设置，不把设置应用到新文档。
                self.jobs.export.show_bit_depth = false;
            } else if owner_ok
                && crate::dialogs::export::show_settings_modal(
                    &ctx,
                    &mut self.jobs.export.show_bit_depth,
                    self.settings.audio_mut().sample_rate,
                    &mut self.jobs.export.bit_depth,
                    &mut self.jobs.export.sample_rate,
                    &mut self.jobs.export.write_metadata,
                    self.jobs.export.dialog_doc_id,
                )
            {
                self.start_export();
            }
        }
    }

    /// 取消归属指定窗口的普通编辑弹窗（窗口关闭/收回时）。
    pub(in crate::app) fn cancel_owned_modals(
        &mut self,
        ctx: &egui::Context,
        owner: egui::ViewportId,
    ) {
        self.dialogs.cancel_owned_by(owner);
        if self.jobs.export.show_bit_depth && self.jobs.export.dialog_owner == owner {
            self.jobs.export.show_bit_depth = false;
        }
        if self.mix_host.ui.picker_owner == owner {
            self.mix_host.ui.picker_for = None;
            self.mix_host.ui.instrument_picker_for = None;
            self.mix_host.ui.relocate_picker_for = None;
            crate::mix::cancel_clear_instruments_confirm(ctx);
        }
        crate::modal::release_viewport(ctx, owner);
    }

    /// 活动文档切换/关闭：取消绑定旧文档的编辑弹窗与导出设置。
    pub(in crate::app) fn cancel_doc_bound_modals(&mut self, ctx: &egui::Context) {
        self.dialogs.cancel_doc_bound();
        self.jobs.export.show_bit_depth = false;
        self.jobs.midi_import.cancel_pending_confirm();
        self.dialogs.pending_ppq_paste = None;
        self.mix_host.ui.picker_for = None;
        self.mix_host.ui.instrument_picker_for = None;
        self.mix_host.ui.relocate_picker_for = None;
        crate::mix::cancel_clear_instruments_confirm(ctx);
        self.platform
            .notifications
            .clear_sticky_key("toast.plugin_missing_title");
        // 模态元数据仍绑定旧文档时释放当前视口模态槽，避免残留封锁。
        let active_id = self
            .docs
            .workspace()
            .active_doc
            .and_then(|idx| self.docs.workspace().documents.get(idx))
            .map(|doc| doc.doc_id);
        if crate::view_interaction::modal_input::active_modal_doc(ctx)
            .is_some_and(|bound| Some(bound) != active_id)
        {
            crate::modal::release_current(ctx);
        }
    }

    /// 阻塞式错误窗口（队列逐条确认）。应用级模态，会抢占业务弹窗但保留其状态。
    pub(in crate::app) fn show_blocking_error_modal(&mut self, ctx: &egui::Context) {
        if let Some(err) = self.platform.notifications.front_error().cloned() {
            if crate::dialogs::error_modal::show(ctx, &err) {
                self.platform.notifications.pop_error();
            }
            // 错误仍在队列前端（或刚关上等待下一帧刷新）：封锁所有窗口输入。
            if self.platform.notifications.front_error().is_some() {
                crate::view_interaction::modal_input::lock_application(
                    ctx,
                    egui::Id::unique("yinhe_blocking_error_lock"),
                );
            }
        }
    }

    /// 显示未保存确认内部模态（应用级，封锁全部窗口）。
    pub(in crate::app) fn show_unsaved_dialog(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();

        // ── Unsaved changes confirmation ──
        let action = crate::dialogs::unsaved::show_modal(
            &ctx,
            &self.jobs.pending_unsaved,
            self.jobs.is_saving(),
        );
        match action {
            crate::dialogs::unsaved::Action::Save => {
                // 保存**确认弹窗的目标文档**（关非 active 标签页时此前会保存
                // 错文档并把目标直接关掉）；无目标信息时回退 active。
                let idx = match &self.jobs.pending_unsaved {
                    Some(crate::app::PendingFileAction::CloseDocument(id)) => {
                        self.docs.workspace_mut().index_of_doc(*id)
                    }
                    _ => self.docs.workspace_mut().active_doc,
                };
                let Some(idx) = idx else { return };
                if let Some(path) = self
                    .docs
                    .workspace_mut()
                    .documents
                    .get(idx)
                    .and_then(|d| d.file_path.clone())
                {
                    self.save_project_async(idx, path);
                } else {
                    // 另存为走异步对话框；取消时保留 pending_unsaved，确认弹窗继续显示。
                    self.save_as_dialog_for(idx);
                }
            }
            crate::dialogs::unsaved::Action::Discard => {
                // 用户明确选择不保存：直接执行关闭/退出，不能走会保存其他
                // 文档的 execute 路径。
                self.discard_pending_file_action();
            }
            crate::dialogs::unsaved::Action::Cancel => {
                self.jobs.pending_unsaved = None;
                // 若本次退出由系统终止请求（Dock 退出等）触发，必须明确拒绝。
                self.cancel_exit();
            }
            crate::dialogs::unsaved::Action::None => {}
        }
    }

    /// 只渲染归属于当前（浮动）窗口的普通编辑模态；由浮动窗口内容绘制后调用。
    /// 主窗口仍走 `show_dialogs`（含独立保留窗口），这里避免所有弹窗集中到主窗口。
    pub(in crate::app) fn show_viewport_owned_modals(&mut self, ctx: &egui::Context) {
        self.show_new_track_dialog(ctx);
        self.show_insert_dialogs(ctx);
        self.show_humanize_dialog(ctx);
        self.show_overlap_remover_dialog(ctx);
        self.show_automation_picker(ctx);
        self.show_scale_dialog(ctx);
        self.show_project_settings_dialog(ctx);
        crate::mix::show_picker_modal(self, ctx);
    }

    /// 音符去重（OR）弹窗：后台分析、选项重算与确认应用。
    fn show_overlap_remover_dialog(&mut self, ctx: &egui::Context) {
        use crate::dialogs::overlap_remover::OverlapRemoverAction;
        if !self.dialogs.overlap_remover.open {
            return;
        }
        let doc_id = self.dialogs.overlap_remover.doc_id();
        let Some(idx) = self.docs.workspace().index_of_doc(doc_id) else {
            self.dialogs.overlap_remover.close();
            return;
        };
        if self.docs.workspace().active_doc != Some(idx) {
            self.dialogs.overlap_remover.close();
            return;
        }
        let (model, revision) = {
            let doc = &self.docs.workspace().documents[idx];
            (doc.data.model.clone(), doc.data.revision)
        };
        match self
            .dialogs
            .overlap_remover
            .show_modal(ctx, &model, revision)
        {
            OverlapRemoverAction::Apply {
                doc_id,
                options,
                revision,
            } => self.apply_overlap_remover_dialog(doc_id, options, revision),
            OverlapRemoverAction::Cancel => self.dialogs.overlap_remover.close(),
            OverlapRemoverAction::None => {}
        }
    }

    /// 类人化参数弹窗：每帧渲染并在确认时按打开时绑定的文档/目标执行。
    fn show_humanize_dialog(&mut self, ctx: &egui::Context) {
        use crate::dialogs::humanize::HumanizeDialogAction;
        if !self.dialogs.humanize.open {
            return;
        }
        let doc_id = self.dialogs.humanize.doc_id();
        if !self
            .docs
            .workspace()
            .documents
            .iter()
            .any(|doc| doc.doc_id == doc_id)
        {
            self.dialogs.humanize.close();
            return;
        }
        match self.dialogs.humanize.show_modal(ctx) {
            HumanizeDialogAction::Confirm {
                doc_id,
                target,
                params,
                seed,
            } => {
                self.apply_humanize_dialog(doc_id, target, params, seed);
            }
            HumanizeDialogAction::Cancel => self.dialogs.humanize.close(),
            HumanizeDialogAction::None => {}
        }
    }

    /// 新建音轨对话框（内部模态）：由 AR 走带面板「+」写入本窗口请求，
    /// 绑定当前文档；确认后批量创建音轨并重建音频引擎。
    fn show_new_track_dialog(&mut self, ctx: &egui::Context) {
        if crate::dialogs::new_track::take_open_request(ctx)
            && let Some(doc_id) = self
                .docs
                .workspace()
                .active_doc
                .and_then(|idx| self.docs.workspace().documents.get(idx))
                .map(|doc| doc.doc_id)
        {
            self.dialogs.new_track.open(ctx.viewport_id(), doc_id);
        }
        if !self.dialogs.new_track.open || self.dialogs.new_track.owner() != ctx.viewport_id() {
            return;
        }
        let doc_id = self.dialogs.new_track.doc_id();
        let Some(doc_idx) = self.docs.workspace().index_of_doc(doc_id) else {
            self.dialogs.new_track.open = false;
            return;
        };

        let plugins = self.mix_host.ui.scanned.clone().unwrap_or_default();
        let plugins_enabled = self.cap(Cap::PluginInstrument);
        let tracks = self.docs.workspace().documents[doc_idx]
            .data
            .model
            .tracks
            .clone();
        let action = crate::dialogs::new_track::show_modal(
            ctx,
            &mut self.dialogs.new_track,
            &tracks,
            &plugins,
            plugins_enabled,
        );
        let mut created = false;
        let mut created_specs: Vec<yinhe_editor_core::NewTrackSpec> = Vec::new();
        let mut instrument = None;
        match action {
            crate::dialogs::new_track::NewTrackAction::Confirm {
                specs,
                instrument: picked,
            } => {
                let doc = &mut self.docs.workspace_mut().documents[doc_idx];
                let before = doc.capture_snapshot();
                if let Some(a) = doc.add_tracks_batch(&specs) {
                    doc.push_undo(a, rust_i18n::t!("undo.add_track").as_ref(), before);
                    created = true;
                    created_specs = specs;
                    instrument = picked;
                }
                self.dialogs.new_track.open = false;
            }
            crate::dialogs::new_track::NewTrackAction::Cancel => {
                self.dialogs.new_track.open = false;
            }
            crate::dialogs::new_track::NewTrackAction::None => {}
        }
        if created {
            self.platform.notifications.push(
                ToastKind::Info,
                toast_text!("toast.tracks_created", n = created_specs.len()),
                "",
            );
            if let Some(plugin) = instrument {
                let mut seen = std::collections::HashSet::new();
                for spec in &created_specs {
                    if spec.kind == yinhe_core::TrackKind::Midi {
                        let ch = spec.port * 16 + spec.channel;
                        if seen.insert(ch) {
                            crate::mix::assign_instrument_plugin(self, doc_idx, ch, &plugin);
                        }
                    }
                }
            }
            if self.audio.state.active_doc == Some(doc_idx)
                || self.docs.workspace().active_doc == Some(doc_idx)
            {
                self.teardown_audio();
            }
        }
    }

    /// 打开敲击测速对话框（传输栏播放菜单 / macOS 原生菜单共用）。
    pub(crate) fn open_tap_tempo_dialog(&mut self, ctx: &egui::Context) {
        self.dialogs.tap_tempo.open();
        crate::dialog::raise_viewport(ctx, egui::ViewportId::from_hash_of("tap_tempo_dialog"));
    }

    /// 「添加自动化」窗口：按该轨的乐器设备（内置合成器 / 插件）收集条目并打开。
    ///
    /// 自动化属于设备：内置合成器设备列内置参数（CC/PB/RPN + 自定义 CC）；
    /// 插件设备列插件参数（数千个走窗口虚拟滚动）。
    pub(crate) fn open_automation_picker(&mut self, ctx: &egui::Context, track_idx: usize) {
        let Some(doc_id) = self
            .docs
            .workspace()
            .active_doc
            .and_then(|idx| self.docs.workspace().documents.get(idx))
            .map(|doc| doc.doc_id)
        else {
            return;
        };
        let Some((title, device_name, entries, _)) = self.automation_picker_entries(track_idx)
        else {
            return;
        };
        let select_tempo =
            entries.len() == 1 && entries[0].target == yinhe_types::AutomationTarget::Tempo;
        self.dialogs.automation_picker.open(
            ctx.viewport_id(),
            doc_id,
            track_idx,
            title,
            device_name,
            entries,
        );
        if select_tempo {
            self.dialogs.automation_picker.select_entry(0);
        }
    }

    /// 收集自动化选择窗口的条目（按该轨的乐器设备）。
    /// 返回 `(轨道名, 设备名, 条目, 通道)`；无活动文档 / 无该轨 = None。
    pub(in crate::app) fn automation_picker_entries(
        &mut self,
        track_idx: usize,
    ) -> Option<(
        String,
        String,
        Vec<crate::dialogs::automation_picker::AutomationEntry>,
        u8,
    )> {
        use crate::dialogs::automation_picker::AutomationEntry;
        let idx = self.docs.workspace_mut().active_doc?;
        // Master / Conductor 只有 Tempo 自动化。
        let master_title = {
            let doc = &self.docs.workspace_mut().documents[idx];
            let track = doc.data.model.tracks.get(track_idx)?;
            (doc.edit.track_cache.conductor_idx == Some(track_idx as u16)
                || track.kind == yinhe_core::TrackKind::Master)
                .then(|| yinhe_core::track_display_name(&track.name, track_idx))
        };
        if let Some(title) = master_title {
            let target = yinhe_types::AutomationTarget::Tempo;
            let entries = vec![AutomationEntry {
                label: crate::arrange::lane_label(&target),
                target,
            }];
            return Some((title, "Tempo".to_string(), entries, 0));
        }
        // 黑乐谱工作区：只允许纯 MIDI target，忽略工程里可能残留的插件乐器。
        let midi_only = !self.cap(Cap::PluginInstrument) && !self.cap(Cap::MixerAutomation);
        let (title, device_name, mut entries, channel) = {
            let doc = &self.docs.workspace_mut().documents[idx];
            let track = doc.data.model.tracks.get(track_idx)?;
            let track_name = yinhe_core::track_display_name(&track.name, track_idx);
            let ch = track.global_channel();
            // 该通道的乐器链（可多个）：空 = 内置合成器。
            let instruments: Vec<(u64, String)> = doc
                .mixer
                .racks
                .get(ch as usize)
                .map(|rack| {
                    rack.instruments
                        .iter()
                        .map(|r| (r.uid, r.name.clone()))
                        .collect()
                })
                .unwrap_or_default();
            if midi_only || instruments.is_empty() {
                // 内置合成器设备：内置参数（音源 + 通道 DSP；跳过 Tempo，那是工程级）。
                // Pitch Bend 单独提到列表首位（见下方统一插入），这里先排除。
                let pb = pitch_bend_target(ch);
                let entries = crate::piano_view::automation_panel::automation_targets(Some(ch))
                    .into_iter()
                    .filter(|t| !matches!(t, yinhe_types::AutomationTarget::Tempo) && *t != pb)
                    .map(|t| AutomationEntry {
                        label: crate::arrange::lane_label(&t),
                        target: t,
                    })
                    .collect();
                (
                    track_name,
                    t!("dock.builtin_synth").to_string(),
                    entries,
                    ch,
                )
            } else {
                // 插件设备：**按乐器分组**——逐乐器列出其参数；多乐器时标签前缀乐器名。
                let multi = instruments.len() > 1;
                let device_name = if multi {
                    format!("{} 个乐器", instruments.len())
                } else {
                    instruments[0].1.clone()
                };
                let mut entries: Vec<AutomationEntry> = Vec::new();
                for (uid, name) in &instruments {
                    let params = self
                        .mix_host
                        .instrument_racks
                        .get_mut(idx)
                        .and_then(|rack| rack.instance_mut_by_uid(*uid))
                        .map(|instance| instance.param_list())
                        .unwrap_or_default();
                    for p in params {
                        let base = if p.module.is_empty() {
                            p.name.clone()
                        } else {
                            format!("{}/{}", p.module, p.name)
                        };
                        let label = if multi {
                            format!("{name} · {base}")
                        } else {
                            base
                        };
                        entries.push(AutomationEntry {
                            label,
                            target: yinhe_types::AutomationTarget::Param {
                                device: yinhe_types::automation::ParamDevice::PluginInstrument {
                                    channel: ch,
                                    uid: *uid,
                                },
                                id: p.id,
                                name: p.name,
                            },
                        });
                    }
                }
                (track_name, device_name, entries, ch)
            }
        };
        // 每个设备（内置合成器 / 插件）必备的 Pitch Bend，固定放列表首位。
        if midi_only {
            entries.retain(|e| e.target.is_midi_native());
        }
        let pb = pitch_bend_target(channel);
        entries.insert(
            0,
            AutomationEntry {
                label: pb.display_name(),
                target: pb,
            },
        );
        Some((title, device_name, entries, channel))
    }

    /// 「添加自动化」窗口：内部模态；点条目添加/插入 AM lane 或事件。
    fn show_automation_picker(&mut self, ctx: &egui::Context) {
        if !self.dialogs.automation_picker.open {
            return;
        }
        if self.dialogs.automation_picker.owner() != ctx.viewport_id() {
            return;
        }
        let doc_id = self.dialogs.automation_picker.doc_id();
        if self.docs.workspace().index_of_doc(doc_id).is_none() {
            self.dialogs.automation_picker.open = false;
            return;
        }
        use crate::dialogs::automation_picker::AutomationPickerAction as A;
        match crate::dialogs::automation_picker::show_modal(
            ctx,
            &mut self.dialogs.automation_picker,
        ) {
            A::None => {}
            A::Toggle {
                doc_id,
                track_idx,
                target,
                add,
            } => {
                if let Some(idx) = self.docs.workspace_mut().index_of_doc(doc_id) {
                    let _ = self.apply_automation_toggle(idx, track_idx, &target, add);
                }
            }
            A::Insert {
                doc_id,
                tick,
                tracks,
                target,
            } => self.apply_automation_insert(doc_id, tick, &tracks, &target),
            A::Close => self.dialogs.automation_picker.open = false,
        }
    }

    /// 敲击测速对话框：每帧渲染，用户关闭窗口后清状态。
    fn show_tap_tempo_dialog(&mut self, ctx: &egui::Context) {
        if !self.dialogs.tap_tempo.open {
            return;
        }
        if crate::dialogs::tap_tempo::show_viewport(ctx, &mut self.dialogs.tap_tempo) {
            self.dialogs.tap_tempo.open = false;
        }
    }

    /// 选择筛选对话框：每帧渲染；应用/清除/取消后同步选择状态。
    fn show_filter_dialog(&mut self, ctx: &egui::Context) {
        if !self.dialogs.filter.open {
            return;
        }
        if self.dialogs.filter.just_opened {
            self.dialogs.filter.just_opened = false;
            crate::dialog::raise_viewport(
                ctx,
                egui::ViewportId::from_hash_of("selection_filter_dialog"),
            );
        }
        let num_tracks = self
            .docs
            .workspace_mut()
            .active_doc
            .and_then(|i| self.docs.workspace_mut().documents.get(i))
            .map(|d| d.data.model.tracks.len())
            .unwrap_or(0);
        use crate::dialogs::filter::FilterDialogAction as A;
        match crate::dialogs::filter::show_viewport(ctx, &mut self.dialogs.filter, num_tracks) {
            A::None => {}
            A::Apply => self.apply_filter_dialog(),
            A::Confirm => {
                self.apply_filter_dialog();
                self.dialogs.filter.open = false;
            }
            A::Clear => {
                self.clear_filter();
                // 弹窗输入状态同步复位（从清空后的 filter 重新初始化）
                self.open_filter_dialog();
            }
            A::Cancel => self.dialogs.filter.open = false,
        }
    }

    /// 「调式（音阶）」系统级对话框：确认后把选择写回 `edit`（覆盖 / 工程事件）。
    fn show_scale_dialog(&mut self, ctx: &egui::Context) {
        use crate::dialogs::scale::ScaleAction;
        if !self.dialogs.scale.open {
            return;
        }
        if self.dialogs.scale.owner() != ctx.viewport_id() {
            return;
        }
        if self.dialogs.scale.is_insert_mode() {
            let doc_id = self.dialogs.scale.doc_id();
            if self.docs.workspace().index_of_doc(doc_id).is_none() {
                self.dialogs.scale.close();
                return;
            }
            if let ScaleAction::InsertEvent {
                doc_id,
                tick,
                root,
                scale,
            } = self.dialogs.scale.show_insert_modal(ctx)
            {
                self.confirm_insert_key_sig(doc_id, tick, root, scale);
            }
            return;
        }
        if self.dialogs.scale.just_opened {
            self.dialogs.scale.just_opened = false;
            crate::dialog::raise_viewport(
                ctx,
                egui::ViewportId::from_hash_of(crate::dialogs::scale::VIEWPORT_ID),
            );
        }
        let action = self.dialogs.scale.show_viewport(ctx);
        match action {
            ScaleAction::InsertEvent {
                doc_id,
                tick,
                root,
                scale,
            } => {
                self.confirm_insert_key_sig(doc_id, tick, root, scale);
            }
            ScaleAction::Confirm {
                doc_id,
                root,
                scale,
            } => {
                let Some(idx) = self.docs.workspace_mut().index_of_doc(doc_id) else {
                    return;
                };
                let edit = &mut self.docs.workspace_mut().documents[idx].edit;
                edit.working_scale = Some((root, scale));
            }
            ScaleAction::None | ScaleAction::Cancel => {}
        }
    }

    /// 插入菜单参数窗口（BPM / 拍号 / 音色）：每帧渲染与落地。
    fn show_insert_dialogs(&mut self, ctx: &egui::Context) {
        use crate::dialogs::insert_event::{
            EditPcAction, InsertBpmAction, InsertPcAction, InsertTimeSigAction,
        };
        // 绑定文档已关闭时自动取消，不回退到其他活动文档。
        let doc_exists = |doc_id: u64| {
            self.docs
                .workspace()
                .documents
                .iter()
                .any(|doc| doc.doc_id == doc_id)
        };
        if self.dialogs.insert_bpm.open && !doc_exists(self.dialogs.insert_bpm.doc_id()) {
            self.dialogs.insert_bpm.open = false;
        }
        if self.dialogs.insert_timesig.open && !doc_exists(self.dialogs.insert_timesig.doc_id()) {
            self.dialogs.insert_timesig.open = false;
        }
        if self.dialogs.insert_pc.open && !doc_exists(self.dialogs.insert_pc.doc_id()) {
            self.dialogs.insert_pc.open = false;
        }
        if self.dialogs.edit_pc.open
            && !self
                .docs
                .workspace()
                .documents
                .iter()
                .any(|doc| doc.doc_id == self.dialogs.edit_pc.doc_id())
        {
            self.dialogs.edit_pc.open = false;
        }
        if self.dialogs.sysex_editor.open && !doc_exists(self.dialogs.sysex_editor.doc_id()) {
            self.dialogs.sysex_editor.open = false;
        }
        if self.dialogs.sysex_editor.open {
            use crate::dialogs::sysex_editor::SysexEditorAction;
            match self.dialogs.sysex_editor.show(ctx) {
                SysexEditorAction::Confirm {
                    doc_id,
                    id,
                    tick,
                    track,
                    status,
                    data,
                } => {
                    self.dialogs.sysex_editor.open = false;
                    self.confirm_sysex_editor(doc_id, id, tick, track, status, data);
                }
                SysexEditorAction::Cancel => self.dialogs.sysex_editor.open = false,
                SysexEditorAction::None => {}
            }
        }
        if self.dialogs.edit_pc.open {
            match self.dialogs.edit_pc.show(ctx) {
                EditPcAction::Confirm {
                    doc_id,
                    track,
                    old_tick,
                    occurrence,
                    event,
                } => {
                    self.dialogs.edit_pc.open = false;
                    self.confirm_edit_pc(doc_id, track, old_tick, occurrence, event);
                }
                EditPcAction::Cancel => self.dialogs.edit_pc.open = false,
                EditPcAction::None => {}
            }
        }
        if self.dialogs.insert_bpm.open {
            match self.dialogs.insert_bpm.show(ctx) {
                InsertBpmAction::Confirm { doc_id, tick, bpm } => {
                    self.dialogs.insert_bpm.open = false;
                    self.confirm_insert_bpm(doc_id, tick, bpm);
                }
                InsertBpmAction::Cancel => self.dialogs.insert_bpm.open = false,
                InsertBpmAction::None => {}
            }
        }
        if self.dialogs.insert_timesig.open {
            match self.dialogs.insert_timesig.show(ctx) {
                InsertTimeSigAction::Confirm {
                    doc_id,
                    tick,
                    numerator,
                    denominator,
                } => {
                    self.dialogs.insert_timesig.open = false;
                    self.confirm_insert_timesig(doc_id, tick, numerator, denominator);
                }
                InsertTimeSigAction::Cancel => self.dialogs.insert_timesig.open = false,
                InsertTimeSigAction::None => {}
            }
        }
        if self.dialogs.insert_pc.open {
            match self.dialogs.insert_pc.show(ctx) {
                InsertPcAction::Confirm { doc_id, event } => {
                    self.dialogs.insert_pc.open = false;
                    self.confirm_insert_pc(doc_id, event);
                }
                InsertPcAction::Cancel => self.dialogs.insert_pc.open = false,
                InsertPcAction::None => {}
            }
        }
    }

    /// 「插入 BPM」确认：只写入打开时绑定的文档，目标失效则取消。
    fn confirm_insert_bpm(&mut self, doc_id: u64, tick: u32, bpm: f64) {
        let Some(doc_idx) = self.docs.workspace_mut().index_of_doc(doc_id) else {
            return;
        };
        let doc = &mut self.docs.workspace_mut().documents[doc_idx];
        let before = doc.capture_snapshot();
        let event = yinhe_types::AutomationEvent {
            id: 0,
            tick,
            value: bpm as f32,
            shape: yinhe_types::AutomationTarget::Tempo.default_shape(),
        };
        if let Some((_, _, action)) =
            doc.add_automation_event(0, yinhe_types::AutomationTarget::Tempo, event)
        {
            doc.push_undo(action, "undo.insert_bpm", before);
        }
    }

    /// 「插入拍号」确认：只写入打开时绑定的文档，目标失效则取消。
    fn confirm_insert_timesig(&mut self, doc_id: u64, tick: u32, numerator: u8, denominator: u8) {
        let Some(doc_idx) = self.docs.workspace_mut().index_of_doc(doc_id) else {
            return;
        };
        let doc = &mut self.docs.workspace_mut().documents[doc_idx];
        doc.event_list_edit_with_undo(
            yinhe_editor_core::history::EventListTarget::TimeSig,
            "undo.insert_timesig_event",
            |d| d.insert_time_sig_event(tick, numerator, denominator),
        );
    }

    /// 「插入音色（PC）」确认：只写入绑定文档，目标轨道已失效时过滤；
    /// 文档关闭或切换后不回退到其他活动文档。
    fn confirm_insert_pc(&mut self, doc_id: u64, event: yinhe_types::PcEvent) {
        let tracks = std::mem::take(&mut self.dialogs.insert_pc.tracks);
        if tracks.is_empty() {
            return;
        }
        let Some(doc_idx) = self.docs.workspace_mut().index_of_doc(doc_id) else {
            return;
        };
        let tracks: Vec<u16> = tracks
            .into_iter()
            .filter(|&t| {
                self.docs
                    .workspace()
                    .documents
                    .get(doc_idx)
                    .is_some_and(|doc| {
                        (t as usize) < doc.data.model.tracks.len()
                            && Some(t) != doc.edit.track_cache.conductor_idx
                    })
            })
            .collect();
        if tracks.is_empty() {
            return;
        }
        let doc = &mut self.docs.workspace_mut().documents[doc_idx];
        doc.track_events_batch_with_undo(
            &tracks,
            "undo.insert_pc_event",
            move |d, t| d.insert_program_change_event_full(t, event),
            |t| yinhe_editor_core::history::EventListTarget::ProgramChange { track: t },
        );
    }

    /// 编辑已有时间线 PC：按 (track, old_tick, occurrence) 显式身份更新，写入一条 undo。
    fn confirm_edit_pc(
        &mut self,
        doc_id: u64,
        track: u16,
        old_tick: u32,
        occurrence: u16,
        event: yinhe_types::PcEvent,
    ) {
        let Some(doc_idx) = self.docs.workspace_mut().index_of_doc(doc_id) else {
            return;
        };
        let changed = {
            let doc = &mut self.docs.workspace_mut().documents[doc_idx];
            doc.event_list_edit_with_undo(
                yinhe_editor_core::history::EventListTarget::ProgramChange { track },
                t!("undo.edit_pc").as_ref(),
                |d| {
                    d.replace_program_change_event(track, old_tick, occurrence, event);
                },
            )
        };
        if changed {
            self.notify_audio_model_changed();
        }
    }

    /// 渲染音轨属性 / 工程设置浮动面板（独立视口子窗口）。
    /// 音轨属性与右侧栏 Info 内容互斥：弹窗打开时右侧栏已收起（set_float_panel
    /// 关闭），用户点 X 只关闭弹窗，点「停靠到侧栏」则把内容搬回右侧栏 Info tab。
    /// 工程设置只在浮窗显示（无停靠入口），点 X 即关闭。
    fn show_float_panels(&mut self, ctx: &egui::Context) {
        // 内置合成器配置窗口（独立系统窗口，暂时保留）。
        if crate::dialogs::synth_config::show_viewport(self, ctx) {
            self.teardown_audio();
        }
    }

    /// 工程设置：内部模态，绑定打开时的文档；确认时复核目标文档再提交草稿。
    fn show_project_settings_dialog(&mut self, ctx: &egui::Context) {
        use crate::dialogs::prop_panels::ProjectSettingsAction;
        if !self.dialogs.project_settings.is_open_for(ctx.viewport_id()) {
            return;
        }
        let doc_id = self.dialogs.project_settings.doc_id();
        let Some(doc_idx) = self.docs.workspace().index_of_doc(doc_id) else {
            self.dialogs.project_settings.cancel();
            return;
        };
        let cover_dir = self
            .settings
            .audio_mut()
            .dialog_dir(yinhe_editor_core::audio_settings::FileDialogKind::CoverImage)
            .map(str::to_owned);
        let work_time = self.docs.workspace().documents[doc_idx].data.work_time_secs;
        let action = crate::dialogs::prop_panels::show_project_settings_modal(
            ctx,
            &mut self.dialogs.project_settings,
            work_time,
            cover_dir.as_deref(),
        );
        match action {
            ProjectSettingsAction::Save => {
                let Some(draft) = self.dialogs.project_settings.take_draft() else {
                    return;
                };
                if let Some(idx) = self.docs.workspace().index_of_doc(doc_id) {
                    let doc = &mut self.docs.workspace_mut().documents[idx];
                    let save_id = egui::Id::unique("project_settings_save").value();
                    crate::dialogs::project_info::commit_draft(ctx, doc, &draft, save_id);
                }
                self.dialogs.project_settings.cancel();
            }
            ProjectSettingsAction::Cancel => {
                self.dialogs.project_settings.cancel();
            }
            ProjectSettingsAction::None => {}
        }
    }
}

/// Pitch Bend 自动化目标（通道级，每个设备都必备）。
fn pitch_bend_target(channel: u8) -> yinhe_types::AutomationTarget {
    yinhe_types::AutomationTarget::Param {
        device: yinhe_types::automation::ParamDevice::ChannelInstrument { channel },
        id: yinhe_types::automation::builtin_synth_param::PITCH_BEND,
        name: String::new(),
    }
}
