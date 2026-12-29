use eframe::egui;
use rust_i18n::t;

use crate::app::App;
use crate::chrome::title_bar;

use crate::chrome::action_bar;
use crate::chrome::playback_bar;
use crate::chrome::status_bar;
use yinhe_editor_core::profile::Cap;

/// 会改动文档选择或内容的编辑/选区类原生菜单命令。
/// 文本输入框聚焦时这些命令必须让位给文本编辑（例如 macOS 的 ⌘A/⌘C/⌘V）。
fn is_editor_menu_action(action: &crate::platform::MenuAction) -> bool {
    use crate::platform::MenuAction as M;
    matches!(
        action,
        M::Undo
            | M::Redo
            | M::Cut
            | M::Copy
            | M::Paste
            | M::PasteAtOriginal
            | M::PasteFlipped
            | M::SelectAll
            | M::Deselect
            | M::SelectNotesOnly
            | M::FilterSelection
            | M::Duplicate
            | M::Delete
            | M::TransposeUp
            | M::TransposeDown
            | M::OverlapRemover
            | M::Humanize
            | M::FillGaps
            | M::MergeNotes
            | M::LengthDouble
            | M::LengthHalf
            | M::FlipHorizontal
            | M::FlipVertical
            | M::GridSplit
            | M::RasterizeRegions
            | M::MirrorCopyHorizontal
            | M::MirrorCopyVertical
            | M::TrackGroup
            | M::Insert(_)
    )
}

impl eframe::App for App {
    /// 正常退出：清理自动保存备份（异常退出时保留，供下次启动恢复）。
    ///
    /// 只有用户已授权退出（确认框选择不保存，或全部脏文档保存完成），或所有文档
    /// 本来就没有未保存修改，才清理备份。未经确认的终止路径（包括未接管的系统
    /// 终止）必须保留备份，交给下次启动的恢复询问处理。
    /// device lost 自动重启例外：备份要留给新进程恢复，绝不能删。
    fn on_exit(&mut self) {
        let clear = crate::app::exit::should_clear_autosave_on_exit(
            self.jobs.exit_authorized,
            self.has_dirty_documents(),
            self.jobs.autosave.lost_started,
            self.jobs.autosave.recovery.is_some(),
        );
        if clear {
            self.clear_autosave();
        }
        self.soft_synth.shutdown();
    }

    /// macOS: 把 Ctrl+左键改写为右键（系统惯例，Finder/多数原生应用如此）。
    /// 改写发生在 egui 处理输入之前，因此 `secondary_clicked()` 等会正确触发；
    /// 同时清除 ctrl 修饰符，避免 PR 视图把它误判为"加选/快捷键"。
    #[cfg(target_os = "macos")]
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        use egui::{Event, PointerButton};
        for event in &mut raw_input.events {
            match event {
                Event::PointerButton {
                    button,
                    pressed: true,
                    modifiers,
                    ..
                } if *button == PointerButton::Primary && modifiers.ctrl => {
                    *button = PointerButton::Secondary;
                    modifiers.ctrl = false;
                    self.platform.ctrl_click_active = true;
                }
                Event::PointerButton {
                    button,
                    pressed: false,
                    modifiers,
                    ..
                } if *button == PointerButton::Primary && self.platform.ctrl_click_active => {
                    // 拖拽途中松开 Ctrl 也能正确结束右键拖拽
                    *button = PointerButton::Secondary;
                    modifiers.ctrl = false;
                    self.platform.ctrl_click_active = false;
                }
                Event::PointerGone => {
                    self.platform.ctrl_click_active = false;
                }
                _ => {}
            }
        }
    }

    /// 背景清除色。eframe 默认清成半透明深灰 rgba(12,12,12,180)，会盖住透明窗口；
    /// 这里统一清成全透明：全视口背景由各控件自行绘制，控件覆盖不到的地方
    /// （正常模式下 app_bg 填充已覆盖，透明模式下露出桌面）都是清除色。
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // 窗口不可见（最小化/被完全遮挡）时 eframe 只跑 logic 不跑 ui：
        // 清空帧率窗口，避免恢复可见时把隐藏时长算成一帧。
        if ctx.input(|i| i.viewport().visible()) == Some(false) {
            self.frame_rate.pause();
        }
        // 软音源生命周期只跟随全局设置，不依赖活动文档；欢迎页/无工程时也运行。
        self.soft_synth.sync(ctx, self.settings.audio_mut());
    }

    fn output_hook(&mut self, ctx: &egui::Context, _output: &mut egui::FullOutput) {
        // eframe 只对 ROOT viewport 调 output_hook，子窗口/多窗口不重复计数；
        // 探针在 UI pass 结束、提交绘制前，以单调时钟统计主窗口连续呈现节奏。
        if ctx.input(|i| i.viewport().visible()) == Some(false) {
            self.frame_rate.pause();
            return;
        }
        self.frame_rate
            .record_frame(std::time::Instant::now(), ctx.requested_repaint_last_pass());
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.ensure_ui_wake(ui.ctx(), frame);
        #[cfg(feature = "tracy")]
        let _ui_frame_span = tracy_client::span!("UI::Frame");
        self.gpu.paint_budget.begin_frame();
        // ── 启动阶段：主窗口隐藏，独立启动页显示进度 ──
        // 音频引擎 + 插件扫描就绪后才渲染主界面（见 app/startup.rs）。
        if self.startup.pending {
            self.startup_ui(ui);
            return;
        }

        // ── 欢迎阶段：无工程可打开时先显示独立欢迎窗口 ──
        if self.startup.welcome {
            self.welcome_ui(ui);
            return;
        }

        // 主窗口最小尺寸：保证主流屏幕半屏/四分之一屏可放下，同时给最窄的
        // 多栏布局留出可操作空间。随字体缩放等比放大（逻辑点），不受 UI zoom
        // 影响（zoom 由 pixels_per_point 在窗口系统层处理）。只在进入主界面时设一次。
        let min_key = egui::Id::unique("main_window_min_inner_size_set");
        if !ui
            .ctx()
            .data(|d| d.get_temp::<bool>(min_key).unwrap_or(false))
        {
            let f = crate::scaling::scaled_font(ui.ctx(), 1.0).clamp(1.0, 2.0);
            let min_size = [680.0 * f, 400.0 * f];
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::MinInnerSize(min_size.into()));
            ui.ctx().data_mut(|d| d.insert_temp(min_key, true));
        }

        #[cfg(feature = "tracy")]
        let ui_pre_main = tracy_client::span!("UI::PreMain");
        let perf_on = yinhe_memtrace::perf_probe::enabled();
        let _ui_total_start = if perf_on {
            Some(std::time::Instant::now())
        } else {
            None
        };
        if perf_on {
            let has_input = ui.ctx().input(|i| !i.raw.events.is_empty());
            yinhe_memtrace::perf_probe::begin_frame(has_input);
        }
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

        // ── MIDI 输入（直通试听/录音），每帧消费 ──
        self.poll_midi_input();

        // ── 系统级终止请求（macOS Dock 右键退出 / 活动监视器 / 注销关机）──
        // 走统一退出流程：有未保存修改时弹确认，用户取消则拒绝系统终止。
        if crate::platform::take_terminate_request() {
            self.request_exit();
        }

        // ── Close interception ──
        let close_requested = ui.ctx().input(|i| i.viewport().close_requested());
        if close_requested && !self.jobs.should_exit {
            if self.has_dirty_documents() {
                // Cancel the close and show the unsaved dialog instead
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.request_exit();
            } else {
                // 无未保存修改：允许关闭，并授权 on_exit 清理自动备份。
                self.jobs.exit_authorized = true;
                crate::platform::reply_terminate(true);
            }
            // If no dirty documents, let the close proceed normally
        }

        // ── macOS: update document-edited dot in traffic light ──
        let any_dirty = self
            .docs
            .workspace_mut()
            .documents
            .iter()
            .any(|d| d.is_dirty());
        if any_dirty != self.platform.last_dirty_state {
            self.platform.last_dirty_state = any_dirty;
            crate::platform::set_document_edited(frame, any_dirty);
        }
        // macOS：禁用系统标题栏区域的背景拖动（否则拖文档标签会变成系统级拖窗口）
        crate::platform::disable_background_window_drag(frame);

        // ── macOS: poll native menu bar actions ──
        // 输入焦点与编辑命令目标统一判定：
        // - 文本输入（含独立设置窗口）、快捷键录制、模态弹窗期间暂停原生菜单加速键；
        // - 已到达的菜单事件也按同一目标过滤：
        //   · 录制器/模态：除退出外全部忽略（命令属于弹窗/录制器内部）；
        //   · 文本输入框：编辑/选区类命令让位给文本编辑（全选/复制/粘贴文本）；
        //   · 没有有效编辑器目标：编辑命令由 dispatch 直接 no-op，绝不默认落到 AR/PR。
        let command_target = self.command_target(ui.ctx());
        let suspend_menu_accels = command_target.blocks_application_commands();
        // 播放菜单触发的播放/暂停/停止（与键盘、transport bar 合并处理）
        let mut menu_toggle_play = false;
        let mut menu_pause_return = false;
        let mut menu_stop = false;
        let mut menu_record = false;
        let mut menu_step = false;
        let mut menu_toggle_loop = false;
        let mut menu_loop_selection = false;
        // 视图菜单（macOS 原生）同步：卷帘方向、自动化面板显隐、有无活动文档。
        let (pr_vertical, show_automation_panels, loop_enabled) = self
            .docs
            .workspace_mut()
            .active_doc
            .and_then(|idx| self.docs.workspace_mut().documents.get(idx))
            .map(|d| {
                (
                    d.edit.pianoroll_view.is_vertical(),
                    d.edit.show_controller_panels,
                    d.edit.playback.loop_enabled(),
                )
            })
            .unwrap_or((false, false, false));
        let has_active_doc = self.docs.workspace_mut().active_doc.is_some();
        let view_menu_state = crate::platform::ViewMenuState {
            profile: self.settings.audio_mut().profile,
            pr_vertical,
            show_automation_panels,
            has_active_doc,
            loop_enabled,
        };
        for action in self.platform.menu_bar.poll(
            &self.settings.audio().keybindings,
            suspend_menu_accels,
            &self.settings.audio().recent_files,
            self.follow_mode,
            self.active_tool,
            view_menu_state,
        ) {
            use crate::platform::MenuAction;
            // 录制器/模态除退出外全部拦截；文本输入框聚焦时编辑/选区类动作
            // 让位给文本编辑。双保险：加速键暂停依据上一帧焦点状态，菜单事件
            // 仍可能本帧到达。
            if !crate::app::input_target::allow_native_menu_action(
                command_target,
                is_editor_menu_action(&action),
                matches!(action, MenuAction::Exit),
            ) {
                continue;
            }
            let ui_ctx = ui.ctx();
            let file_action = match action {
                MenuAction::NewProject => action_bar::FileAction::NewProject,
                MenuAction::Open => action_bar::FileAction::Open,
                MenuAction::ImportAudio => action_bar::FileAction::ImportAudio,
                MenuAction::ImportMidi => action_bar::FileAction::ImportMidi,
                MenuAction::Welcome => action_bar::FileAction::Welcome,
                MenuAction::Save => action_bar::FileAction::Save,
                MenuAction::SaveAs => action_bar::FileAction::SaveAs,
                MenuAction::CloseDocument => action_bar::FileAction::CloseDocument,
                MenuAction::ExportAudio => action_bar::FileAction::ExportAudio,
                MenuAction::ExportMidi => action_bar::FileAction::ExportMidi,
                MenuAction::ExportMidi7z => action_bar::FileAction::ExportMidi7z,
                MenuAction::ExportMidiMerge => action_bar::FileAction::ExportMidiMerge,
                MenuAction::ExportFlp => action_bar::FileAction::ExportFlp,
                MenuAction::ProjectSettings => action_bar::FileAction::ProjectSettings,
                MenuAction::Undo => {
                    self.handle_edit_action(action_bar::EditAction::Undo, ui_ctx);
                    continue;
                }
                MenuAction::Redo => {
                    self.handle_edit_action(action_bar::EditAction::Redo, ui_ctx);
                    continue;
                }
                MenuAction::Cut => {
                    self.handle_edit_action(action_bar::EditAction::Cut, ui_ctx);
                    continue;
                }
                MenuAction::Copy => {
                    self.handle_edit_action(action_bar::EditAction::Copy, ui_ctx);
                    continue;
                }
                MenuAction::Paste => {
                    self.handle_edit_action(action_bar::EditAction::Paste, ui_ctx);
                    continue;
                }
                MenuAction::PasteAtOriginal => {
                    self.handle_edit_action(action_bar::EditAction::PasteAtOriginal, ui_ctx);
                    continue;
                }
                MenuAction::PasteFlipped => {
                    self.handle_edit_action(action_bar::EditAction::PasteFlipped, ui_ctx);
                    continue;
                }
                MenuAction::SelectAll => {
                    self.handle_edit_action(action_bar::EditAction::SelectAll, ui_ctx);
                    continue;
                }
                MenuAction::Deselect => {
                    self.handle_edit_action(action_bar::EditAction::Deselect, ui_ctx);
                    continue;
                }
                MenuAction::SelectNotesOnly => {
                    self.handle_edit_action(action_bar::EditAction::SelectNotesOnly, ui_ctx);
                    continue;
                }
                MenuAction::FilterSelection => {
                    self.handle_edit_action(action_bar::EditAction::FilterSelection, ui_ctx);
                    continue;
                }
                MenuAction::Duplicate => {
                    self.handle_edit_action(action_bar::EditAction::Duplicate, ui_ctx);
                    continue;
                }
                MenuAction::Delete => {
                    self.handle_edit_action(action_bar::EditAction::Delete, ui_ctx);
                    continue;
                }
                MenuAction::TransposeUp => {
                    self.handle_edit_action(action_bar::EditAction::TransposeUp, ui_ctx);
                    continue;
                }
                MenuAction::TransposeDown => {
                    self.handle_edit_action(action_bar::EditAction::TransposeDown, ui_ctx);
                    continue;
                }
                MenuAction::OverlapRemover => {
                    self.handle_edit_action(action_bar::EditAction::OverlapRemover, ui_ctx);
                    continue;
                }
                MenuAction::Humanize => {
                    self.handle_edit_action(action_bar::EditAction::Humanize, ui_ctx);
                    continue;
                }
                MenuAction::FillGaps => {
                    self.handle_edit_action(action_bar::EditAction::FillGaps, ui_ctx);
                    continue;
                }
                MenuAction::MergeNotes => {
                    self.handle_edit_action(action_bar::EditAction::MergeNotes, ui_ctx);
                    continue;
                }
                MenuAction::LengthDouble => {
                    self.handle_edit_action(action_bar::EditAction::LengthDouble, ui_ctx);
                    continue;
                }
                MenuAction::LengthHalf => {
                    self.handle_edit_action(action_bar::EditAction::LengthHalf, ui_ctx);
                    continue;
                }
                MenuAction::FlipHorizontal => {
                    self.handle_edit_action(action_bar::EditAction::FlipHorizontal, ui_ctx);
                    continue;
                }
                MenuAction::FlipVertical => {
                    self.handle_edit_action(action_bar::EditAction::FlipVertical, ui_ctx);
                    continue;
                }
                MenuAction::GridSplit => {
                    self.handle_edit_action(action_bar::EditAction::GridSplit, ui_ctx);
                    continue;
                }
                MenuAction::RasterizeRegions => {
                    self.handle_edit_action(action_bar::EditAction::RasterizeRegions, ui_ctx);
                    continue;
                }
                MenuAction::MirrorCopyHorizontal => {
                    self.handle_edit_action(action_bar::EditAction::MirrorCopyHorizontal, ui_ctx);
                    continue;
                }
                MenuAction::MirrorCopyVertical => {
                    self.handle_edit_action(action_bar::EditAction::MirrorCopyVertical, ui_ctx);
                    continue;
                }
                MenuAction::TrackGroup => {
                    self.handle_context_action(
                        yinhe_editor_core::shortcuts::ACTION_TRACK_GROUP,
                        ui_ctx,
                    );
                    continue;
                }
                MenuAction::Insert(action) => {
                    self.handle_insert_action(action, ui.ctx());
                    continue;
                }
                MenuAction::TogglePlay => {
                    let is_playing = self
                        .audio
                        .state
                        .handle
                        .as_ref()
                        .map(|a| a.handle.is_playing())
                        .unwrap_or(false);
                    if is_playing {
                        menu_pause_return = true;
                    } else {
                        menu_toggle_play = true;
                    }
                    continue;
                }
                MenuAction::Stop => {
                    menu_stop = true;
                    continue;
                }
                MenuAction::ToggleRecord => {
                    menu_record = true;
                    continue;
                }
                MenuAction::ToggleStepInput => {
                    menu_step = true;
                    continue;
                }
                MenuAction::TapTempo => {
                    self.open_tap_tempo_dialog(ui.ctx());
                    continue;
                }
                MenuAction::ToggleLoop => {
                    menu_toggle_loop = true;
                    continue;
                }
                MenuAction::LoopSelection => {
                    menu_loop_selection = true;
                    continue;
                }
                MenuAction::SetFollowMode(mode) => {
                    self.follow_mode = mode;
                    continue;
                }
                MenuAction::SetOrientation(orientation) => {
                    self.set_pr_orientation(orientation);
                    continue;
                }
                MenuAction::ToggleAutomationPanels => {
                    // 与工具栏开关同款切换语义（本帧初值取反）。
                    self.set_automation_panels(!show_automation_panels);
                    continue;
                }
                MenuAction::SetTool(tool) => {
                    self.active_tool = tool;
                    continue;
                }
                MenuAction::SetProfile(profile) => {
                    self.switch_profile(profile, ui.ctx());
                    continue;
                }
                MenuAction::OpenRecent(path) => {
                    self.open_recent_file(&path);
                    continue;
                }
                MenuAction::Settings => {
                    self.settings.audio_mut().ui_session.show_settings = true;
                    crate::chrome::dialog::raise_viewport(
                        ui.ctx(),
                        egui::ViewportId::from_hash_of("settings_dialog"),
                    );
                    continue;
                }
                MenuAction::About => {
                    // 自定义关于窗口（替代 macOS 系统标准关于面板）。
                    self.handle_file_action(action_bar::FileAction::About, ui.ctx());
                    continue;
                }
                MenuAction::Exit => action_bar::FileAction::Exit,
                // 系统级动作（Hide 等）已在平台层就地处理，不会到达这里
                MenuAction::Hide | MenuAction::HideOthers | MenuAction::ShowAll => continue,
            };
            self.handle_file_action(file_action, ui.ctx());
        }

        // ── macOS: Finder/桌面双击或"打开方式"传入的文件（Apple Events）──
        let dropped_files: Vec<String> = ui.ctx().input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_string_lossy().into_owned())
                .collect()
        });
        let open_paths = self
            .platform
            .menu_bar
            .poll_open_files()
            .into_iter()
            .chain(dropped_files);
        for path in open_paths {
            if self.jobs.file_loader.is_loading() {
                break;
            }
            tracing::info!("Opening file from Finder / drop: {}", path);
            self.jobs.file_loader.load_path(
                path,
                self.settings.audio_mut().file_tasks.midi_import_encoding,
            );
        }

        // ── Detect document switch → invalidate GPU caches ──
        if self.docs.workspace().active_doc != self.docs.workspace().prev_active_doc {
            let prev_doc = self.docs.workspace().prev_active_doc;
            if let Some(prev) = prev_doc
                && let Some(doc) = self.docs.workspace_mut().documents.get_mut(prev)
            {
                doc.cancel_region_gesture();
            }
            if let Some(doc) = self.docs.workspace_mut().active_doc_mut() {
                doc.cancel_region_gesture();
                doc.edit.arrange_view.base.dirty = true;
                doc.edit.pianoroll_view.base.dirty = true;
            }
            // 筛选弹窗绑定当前文档的选区，切换文档时关闭避免作用错对象。
            self.dialogs.filter.open = false;
            // 拖动中的相对手势绑定旧文档，切换后异常结束，不把指针拉回。
            crate::widgets::relative_drag::cancel_all(ui.ctx());
            // 文档绑定的编辑弹窗全部取消；旧草稿不得写入新文档。
            self.cancel_doc_bound_modals(ui.ctx());
            // 旧文档上打开的弹层/右键菜单立即关闭，避免点击执行到新文档。
            egui::Popup::close_all(ui.ctx());
            // 全局 GPU cull buffer 是跨文档共享的，切换后必须清空 + 重置跟踪键，
            // 否则下一个文档首帧可能因 revision/track_visible 巧合相等而跳过
            // upload，渲染出上一个文档的音符（见 close_document 同根修复）。
            self.invalidate_cull_state();
            self.docs.workspace_mut().prev_active_doc = self.docs.workspace_mut().active_doc;
            // 编辑器焦点绑定上一份文档：切文档后不能沿用旧目标把命令落到新文档。
            self.view_focus = crate::app::ViewFocus::None;
            self.automation_focus = None;
            // 三视图选框互斥：切换文档后把 prev 计数对齐到新文档当前状态，
            // 避免把"已有选框"误判为"新创建的选框"而清除其他视图。
            // 选框本身都存于 doc.edit，切文档后状态自然随文档走。
            self.prev_sel = match self.docs.workspace_mut().active_doc {
                Some(i) => crate::app::view_state::PrevSelection::capture(
                    &self.docs.workspace_mut().documents[i],
                ),
                None => Default::default(),
            };
            // 切到某文档时，若该文档在其它工作区被加载过而机架为空，
            // 从工程配置补齐（只补当前文档，避免切换时批量实例化插件）。
            if let Some(i) = self.docs.workspace_mut().active_doc {
                self.ensure_active_profile_racks(i);
            }
        }

        // ── Conductor 颜色随主文字切换 + 刷新 AM 曲线 GPU（烘焙色需重建）──
        let cur_conductor = crate::theme::conductor_color_f32();
        if cur_conductor != self.last_conductor_color {
            self.last_conductor_color = cur_conductor;
            for doc in &mut self.docs.workspace_mut().documents {
                doc.sync_track_caches_with_conductor_color(cur_conductor);
                for p in &mut doc.edit.controller_panels {
                    p.dirty = true;
                }
                for v in doc.edit.arr_am_views.values_mut() {
                    v.dirty = true;
                }
            }
        }

        // ── 统一主题色：Visuals 基底跟随主题明/暗 + 窗口 NSAppearance 同步使 IME 候选窗深浅跟随 ──
        crate::theme::apply_to_ctx(ui.ctx());

        // ── Custom title bar（含左侧常驻菜单条）──
        self.poll_audio_live_status();
        let live_status = self.title_bar_live_status();
        let title_outcome = {
            let workspace = self.docs.workspace();
            let active_doc_for_title = workspace
                .active_doc
                .and_then(|idx| workspace.documents.get(idx));
            let selection_available = active_doc_for_title.is_some_and(|d| {
                !d.edit.sel_rect.effective_rects().is_empty()
                    || !d.edit.arr_sel_rect.is_empty()
                    || !d.edit.chan_ar_sel.is_empty()
            }) || self.has_selected_automation_anchors()
                || self.has_selected_ar_automation();
            let mut menu_ctx = action_bar::ActionBarContext {
                file_loader: &mut self.jobs.file_loader,
                doc: active_doc_for_title,
                follow_mode: &mut self.follow_mode,
                settings: self.settings.audio_mut(),
                is_recording: self.audio.midi_recording.is_some() || self.audio.recorder.is_some(),
                step_input: self.audio.step_input,
                orientation_vertical: active_doc_for_title
                    .is_some_and(|d| d.edit.pianoroll_view.is_vertical()),
                selection_available,
            };
            title_bar::show(
                ui,
                &workspace.documents,
                workspace.active_doc,
                &mut menu_ctx,
                self.window_pinned,
                &mut self.platform.notifications,
                live_status.as_ref(),
            )
        };
        let title_menu_response = title_outcome.menu;
        match title_outcome.action {
            Some(title_bar::TitleBarAction::Welcome(action)) => {
                self.handle_welcome_action(action, ui.ctx());
            }
            Some(title_bar::TitleBarAction::ResetAudio) => {
                // 音频失败通知上的「重置音频」：设备已消失则回退默认设备并重连
                self.reset_audio_output_and_retry();
            }
            Some(title_bar::TitleBarAction::ToggleWindowPin) => {
                self.toggle_window_pinned(ui.ctx());
            }
            Some(title_bar::TitleBarAction::OpenSettings) => {
                self.handle_file_action(action_bar::FileAction::Settings, ui.ctx());
            }
            None => {}
        }

        // ── Defensive: ensure active_doc is always in bounds ──
        if let Some(idx) = self.docs.workspace_mut().active_doc
            && idx >= self.docs.workspace_mut().documents.len()
        {
            self.docs.workspace_mut().active_doc = if self.docs.workspace_mut().documents.is_empty()
            {
                None
            } else {
                Some(self.docs.workspace_mut().documents.len() - 1)
            };
        }

        // ── Keyboard shortcuts ──
        // 先把快捷键显示文本发布到 egui 临时数据：右键菜单/Popup 按需查，
        // 避免把 App 一路透传到深层菜单调用点。设置页改键位后自动跟上。
        crate::shortcuts::publish_shortcut_text(ui.ctx(), &self.settings.audio().keybindings);
        let kb = self.handle_keyboard_shortcuts(ui);
        // 编辑动作用与顶栏菜单 / macOS 原生菜单同一条分发路径。
        // 命令目标（文本/录制/模态/PR/AR/AM/无）统一在 dispatch 内判定。
        if let Some(action) = kb.edit_action {
            self.handle_edit_action(action, ui.ctx());
        }
        if let Some(action_id) = kb.context_action {
            self.handle_context_action(action_id, ui.ctx());
        }
        // 上下文动作请求了自动化参数选择器：这里才有 `ui.ctx()`。
        if let Some(track_idx) = self.dialogs.pending_automation_picker.take() {
            self.open_automation_picker(ui.ctx(), track_idx);
        }
        if let Some(tool) = kb.tool_to_activate {
            self.active_tool = tool;
        }

        // ── System resource monitoring ──
        self.refresh_system_stats();

        // ── Poll async operations ──
        // 先检测是否有 rescale 请求待启动（由 project_info 弹框确认后写入），
        // 再 poll 现有异步操作（包括 rescale 完成检测）。
        self.start_rescale_if_requested(ui.ctx());
        self.poll_async_operations(ui.ctx());
        // 阻塞式错误窗口（队列逐条确认；取消/中止不属于错误）：
        // 先于底层内容与浮动窗口渲染，应用级封锁抢占业务模态草稿，关闭后自动恢复。
        self.show_blocking_error_modal(ui.ctx());
        self.poll_clipboard_sync();
        // ── 自动保存（间隔到期时后台备份脏文档）──
        self.poll_autosave();

        // ── Handle deferred exit ──
        // 不重置 should_exit：保持 true 直到窗口真正关闭，
        // 这样下一帧 close_requested 为 true 时，
        // 守卫 !self.jobs.should_exit 为 false，不会重新拦截并弹窗。
        if self.jobs.should_exit {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }

        // ── Ensure audio engine is loaded for the active document ──
        self.rebuild_audio_if_needed();

        // ── 后台 spawn 结果收取（引擎初始化 stage 完成）──
        self.poll_audio_spawn();

        // ── 音色库异步加载进度（完成计数驱动 stage 2）──
        self.poll_audio_progress();
        self.poll_teardown_returns(ui.ctx());
        self.poll_pending_doc_activate();

        // ── 混音台 insert：回收退回处理器 + 插件反向请求（restart 等）──
        self.poll_mixer_plugins();

        // ── 插件参数 GUI 录制（performEdit → AM lane 写入）──
        self.poll_plugin_param_automation();

        // ── Transport bar ──
        // 总输出电平：每帧更新一次（底部播放栏时间码电平表 + 混音台 master 条共用）。
        let meter_dt = ui.ctx().input(|i| i.stable_dt).min(0.1);
        let master_meter = crate::mix::update_master_meter(self, meter_dt);
        crate::mix::update_track_meters(self, meter_dt);
        let action_doc = self
            .docs
            .workspace()
            .active_doc
            .and_then(|idx| self.docs.workspace().documents.get(idx));
        // 选择动作按钮可用性：PR 框选 / AR 框选 / 通道 AR 框选 / 自动化锚点选中。
        let selection_available = action_doc.is_some_and(|d| {
            !d.edit.sel_rect.effective_rects().is_empty()
                || !d.edit.arr_sel_rect.is_empty()
                || !d.edit.chan_ar_sel.is_empty()
        }) || self.has_selected_automation_anchors()
            || self.has_selected_ar_automation();
        let customizing_top_bar = self.settings.audio().ui_session.show_top_bar_customize;
        let top_state = action_doc
            .map(|doc| {
                let ppq = doc.data.model.meta.ppq;
                let (sig_num, sig_den) = doc.data.model.tempo_map.time_sig_default;
                let ar_auto = doc.edit.quantize_arrange.resolved_with_time_sig(
                    doc.edit.arrange_view.base.pixels_per_tick as f32,
                    ppq,
                    sig_num,
                    sig_den,
                    false,
                );
                let pr_auto = doc.edit.quantize_pianoroll.resolved_with_time_sig(
                    doc.edit.pianoroll_view.base.pixels_per_tick as f32,
                    ppq,
                    sig_num,
                    sig_den,
                    true,
                );
                crate::chrome::top_toolbar::TopToolbarState {
                    has_doc: true,
                    active_tool: self.active_tool,
                    quantize_arrange: doc.edit.quantize_arrange,
                    quantize_arrange_last: doc.edit.quantize_arrange_last,
                    quantize_pianoroll: doc.edit.quantize_pianoroll,
                    quantize_pianoroll_last: doc.edit.quantize_pianoroll_last,
                    ppq,
                    ar_auto,
                    pr_auto,
                }
            })
            .or_else(|| {
                customizing_top_bar.then(|| {
                    let compile_default =
                        yinhe_editor_core::quantize::QuantizePreset::Fraction(1, 16);
                    crate::chrome::top_toolbar::TopToolbarState {
                        has_doc: false,
                        active_tool: self.active_tool,
                        quantize_arrange: yinhe_editor_core::quantize::QuantizePreset::Fraction(
                            1, 4,
                        ),
                        quantize_arrange_last:
                            yinhe_editor_core::quantize::QuantizePreset::Fraction(1, 4),
                        quantize_pianoroll: compile_default,
                        quantize_pianoroll_last: compile_default,
                        ppq: 480,
                        ar_auto: compile_default,
                        pr_auto: compile_default,
                    }
                })
            });
        let mut transport_response = action_bar::show_with_top(
            ui,
            &mut action_bar::ActionBarContext {
                file_loader: &mut self.jobs.file_loader,
                doc: action_doc,
                follow_mode: &mut self.follow_mode,
                settings: self.settings.audio_mut(),
                is_recording: self.audio.midi_recording.is_some() || self.audio.recorder.is_some(),
                step_input: self.audio.step_input,
                orientation_vertical: action_doc
                    .is_some_and(|d| d.edit.pianoroll_view.is_vertical()),
                selection_available,
            },
            top_state.as_ref(),
        );
        // 标题栏菜单与快捷操作栏 pinned/选区动作同帧合并落地。
        transport_response.merge(title_menu_response);
        if let Some(tool) = transport_response.set_tool {
            self.active_tool = tool;
        }
        if let Some(idx) = self.docs.workspace().active_doc
            && let Some(doc) = self.docs.workspace_mut().documents.get_mut(idx)
        {
            if let Some(q) = transport_response.set_quantize_arrange {
                doc.edit.quantize_arrange = q;
            }
            if let Some(q) = transport_response.set_quantize_arrange_last {
                doc.edit.quantize_arrange_last = q;
            }
            if let Some(q) = transport_response.set_quantize_pianoroll {
                doc.edit.quantize_pianoroll = q;
            }
            if let Some(q) = transport_response.set_quantize_pianoroll_last {
                doc.edit.quantize_pianoroll_last = q;
            }
        }
        if transport_response.customize_top_bar {
            crate::chrome::top_bar_customize::open(self.settings.audio_mut());
        }

        // status_bar 的 MEM 数字：memtrace 开启时用分类追踪的堆内存，
        // 关闭时用系统 RSS（sys_monitor）。
        let mem_mb = if yinhe_memtrace::enabled() {
            yinhe_memtrace::Snapshot::capture().total_mb()
        } else {
            self.sys_monitor.mem_mb
        };

        // ── 底部两栏（egui 的 bottom Panel：先画的贴最底）──
        // 状态栏在最底，播放控制栏在它上方、岛外；两栏都先画完，
        // 下面的动作块才能把快捷操作栏 / 播放栏 / 标题栏菜单 / 快捷键 / 原生菜单的点击一次合并落地。
        status_bar::show(
            ui,
            self.sys_monitor.cpu_usage,
            mem_mb,
            self.frame_rate.fps(),
            self.gpu.pr_lod_block(),
            &mut self.show_mem_breakdown,
        );
        // 视图开关 / 右栏信息 / 浮动泊出：本帧由播放栏统一产生，落地后写盘。
        if self.layout.show_arrange != self.settings.audio_mut().layout.show_arrange {
            self.layout_needs_save = true;
        }
        // PR/dock/mixer 显示切换 → 布局设置写盘（帧末 sync_layout_settings 统一落盘）
        if self.layout.show_pianoroll_in_arrange
            != self.settings.audio_mut().layout.show_pianoroll_in_arrange
        {
            self.layout_needs_save = true;
        }
        if self.layout.show_bottom_dock != self.settings.audio_mut().layout.show_bottom_dock {
            self.layout_needs_save = true;
        }
        if self.layout.show_mixer_panel != self.settings.audio_mut().layout.show_mixer_panel {
            self.layout_needs_save = true;
        }
        if self.layout.show_meter_panel != self.settings.audio_mut().layout.show_meter_panel {
            self.layout_needs_save = true;
        }
        // 浮动形态切换（气泡泊出/收回、窗口关闭）→ 同样需要写盘。
        if self.layout.float_pianoroll != self.settings.audio_mut().layout.float_pianoroll.floating
        {
            self.layout_needs_save = true;
        }
        if self.layout.float_bottom_dock
            != self.settings.audio_mut().layout.float_bottom_dock.floating
        {
            self.layout_needs_save = true;
        }
        if self.layout.float_mixer != self.settings.audio_mut().layout.float_mixer.floating {
            self.layout_needs_save = true;
        }
        if self.layout.float_meter != self.settings.audio_mut().layout.float_meter.floating {
            self.layout_needs_save = true;
        }
        if self.layout.float_arrange != self.settings.audio_mut().layout.float_arrange.floating {
            self.layout_needs_save = true;
        }

        // ── 底部播放控制栏（常驻；时间码已从顶部快捷操作栏迁到这里）──
        let playback_view = playback_bar::PlaybackViewState {
            show_arrange: self.layout.show_arrange,
            show_pianoroll: self.layout.show_pianoroll_in_arrange,
            show_mixer: self.layout.show_mixer_panel,
            show_dock: self.layout.show_bottom_dock,
            show_meter: self.layout.show_meter_panel,
            float_arrange: self.layout.float_arrange,
            float_pianoroll: self.layout.float_pianoroll,
            float_mixer: self.layout.float_mixer,
            float_dock: self.layout.float_bottom_dock,
            float_meter: self.layout.float_meter,
        };
        let active_doc = self
            .docs
            .workspace()
            .active_doc
            .and_then(|idx| self.docs.workspace().documents.get(idx));
        let playback_response = playback_bar::show(
            ui,
            &playback_bar::PlaybackBarContext {
                doc: active_doc,
                // 引擎已确认播放，或 Play 已发出、音频线程尚未确认。
                is_playing: self
                    .audio
                    .state
                    .handle
                    .as_ref()
                    .is_some_and(|a| a.handle.is_playing())
                    || self.audio.state.pending_playback,
                is_recording: self.audio.midi_recording.is_some() || self.audio.recorder.is_some(),
                follow_mode: self.follow_mode,
                settings: self.settings.audio(),
                master_meter,
                view: &playback_view,
                profile: self.profile(),
                left_panel_open: self.layout.left_panel_open,
                right_tab: self.layout.right_tab,
            },
        );
        if let Some((switch, on)) = playback_response.set_view
            && self.set_view_switch(switch, on)
        {
            crate::widgets::relative_drag::cancel_all(ui.ctx());
        }
        if let Some((switch, float)) = playback_response.float_request {
            self.apply_float_request(ui.ctx(), switch, float);
        }
        if let Some(count) = playback_response.set_key_count {
            self.set_pr_key_count(count);
        }
        if playback_response.toggle_left_panel {
            self.layout.left_panel_open = !self.layout.left_panel_open;
            self.layout_needs_save = true;
        }
        if playback_response.toggle_right_panel {
            self.layout.right_tab =
                if self.layout.right_tab == Some(crate::right_panel::RightTab::Info) {
                    None
                } else {
                    Some(crate::right_panel::RightTab::Info)
                };
            self.layout_needs_save = true;
        }
        if let Some(enabled) = playback_response.set_automation_write
            && self.cap(Cap::Recording)
        {
            self.settings.audio_mut().automation_write = enabled;
            self.settings.audio_mut().save();
        }
        if let Some(enabled) = playback_response.set_pause_return_to_start {
            self.settings.audio_mut().pause_return_to_start = enabled;
            self.settings.audio_mut().save();
        }
        if let Some(mode) = playback_response.set_follow_mode {
            self.follow_mode = mode;
        }
        if let Some(scale) = playback_response.set_working_scale
            && let Some(idx) = self.docs.workspace().active_doc
            && let Some(doc) = self.docs.workspace_mut().documents.get_mut(idx)
        {
            doc.edit.working_scale = Some((scale.root, scale.scale));
        }
        if let Some(rows) = playback_response.set_event_rows_ar
            && let Some(idx) = self.docs.workspace().active_doc
            && let Some(doc) = self.docs.workspace_mut().documents.get_mut(idx)
        {
            doc.edit.event_rows_ar = rows;
        }
        if let Some(rows) = playback_response.set_event_rows_pr
            && let Some(idx) = self.docs.workspace().active_doc
            && let Some(doc) = self.docs.workspace_mut().documents.get_mut(idx)
        {
            doc.edit.event_rows_pr = rows;
        }
        if let Some(show) = playback_response.set_show_note_labels {
            let settings = self.settings.audio_mut();
            settings.show_note_labels = show;
            settings.save();
        }

        // ── 循环：菜单 / 走带按钮 / LOOP 行拖拽统一落到文档状态 ──
        if menu_toggle_loop {
            self.toggle_loop();
        }
        if let Some(enabled) = transport_response.set_loop {
            self.set_loop_enabled(enabled);
        }
        if let Some(enabled) = playback_response.set_loop {
            self.set_loop_enabled(enabled);
        }
        if transport_response.loop_selection || menu_loop_selection {
            self.loop_to_selection();
        }
        // 拖拽 LOOP 行会直接改 `doc.edit.playback`：每帧对比后推引擎。
        self.sync_loop_to_engine();

        // ── Handle playback actions ──
        self.handle_playback(
            kb.toggle_play
                || transport_response.toggle_play
                || menu_toggle_play
                || playback_response.toggle_play,
            kb.pause_return
                || transport_response.pause_return
                || menu_pause_return
                || playback_response.pause,
            kb.stop_play
                || transport_response.stop_play
                || menu_stop
                || playback_response.stop_play,
        );

        // ── 步进输入模式切换 ──
        if transport_response.step_toggle || menu_step {
            self.audio.step_input = !self.audio.step_input;
        }

        // ── 敲击测速弹窗（播放菜单）──
        if transport_response.tap_tempo {
            self.open_tap_tempo_dialog(ui.ctx());
        }

        // ── 钢琴卷帘方向切换（单按钮切换 / 视图菜单）──
        if let Some(orientation) = transport_response.set_orientation {
            crate::widgets::relative_drag::cancel_all(ui.ctx());
            self.set_pr_orientation(orientation);
        }

        // ── 自动化面板显隐（视图菜单开关）──
        if let Some(show) = transport_response.set_automation_panels {
            crate::widgets::relative_drag::cancel_all(ui.ctx());
            self.set_automation_panels(show);
        }

        // ── 工作区切换（视图菜单单选）──
        if let Some(profile) = transport_response.set_profile {
            self.switch_profile(profile, ui.ctx());
        }

        // ── 时间码编辑事件（BPM/拍号/PPQ/位置/秒数；来自底部播放栏）──
        if !playback_response.timecode_events.is_empty() {
            let ctx = ui.ctx().clone();
            self.apply_timecode_events(&ctx, playback_response.timecode_events);
        }

        // ── MIDI/音频录音切换（REC 按钮 / macOS 播放菜单；DAW 专属）──
        if self.cap(Cap::Recording)
            && (transport_response.record_toggle || menu_record || playback_response.record)
        {
            if self.audio.midi_recording.is_some() || self.audio.recorder.is_some() {
                self.stop_recording();
                self.stop_audio_recording();
            } else {
                self.start_recording();
                self.start_audio_recording();
                // 录音与播放对齐：未播放则从光标开始播放。
                let playing = self
                    .audio
                    .state
                    .handle
                    .as_ref()
                    .is_some_and(|a| a.handle.is_playing());
                if !playing {
                    self.handle_playback(true, false, false);
                }
            }
        }

        // 停止播放时同步结束录音，避免音频缓冲无限增长。
        if transport_response.stop_play || kb.stop_play || menu_stop || playback_response.stop_play
        {
            if self.audio.midi_recording.is_some() {
                self.stop_recording();
            }
            if self.audio.recorder.is_some() {
                self.stop_audio_recording();
            }
        }

        // ── Smooth cursor interpolation between audio callback updates ──
        self.interpolate_playback_cursor();

        // ── Handle edit menu actions（传输栏编辑 popup / 图钉）──
        if let Some(action) = transport_response.pending_edit_action {
            self.handle_edit_action(action, ui.ctx());
        }

        // ── Handle 插入菜单（传输栏插入 popup / macOS 原生菜单）──
        if let Some(action) = transport_response.pending_insert_action {
            self.handle_insert_action(action, ui.ctx());
        }

        // ── Handle file menu actions ──
        // 键盘触发的文件动作（非 macOS）与传输栏菜单触发的合并处理
        if let Some(action) = kb.file_action {
            self.handle_file_action(action, ui.ctx());
        }
        if let Some(action) = transport_response.pending_file_action {
            self.handle_file_action(action, ui.ctx());
        }
        // 文件菜单「最近修改的文件」子菜单点击
        if let Some(path) = transport_response.pending_open_path {
            self.open_recent_file(&path);
        }

        // ── MIDI encoding change ──
        let new_enc = self.settings.audio_mut().file_tasks.midi_import_encoding;
        if new_enc != self.last_midi_encoding {
            self.last_midi_encoding = new_enc;
            if self.docs.workspace_mut().active_doc.is_some() {
                self.with_undo(t!("undo.recode_track_names").as_ref(), |doc| {
                    doc.recode_track_names(new_enc);
                    None::<yinhe_editor_core::history::UndoAction>
                });
            }
        }

        // ── 插件扫描（后台线程；首次启动、每帧轮询结果）──
        if self.cap(Cap::PluginScan)
            && self.mix_host.ui.scanned.is_none()
            && !self.mix_host.ui.scan_in_progress
        {
            crate::mix::start_plugin_scan(self);
        }
        if self.cap(Cap::PluginScan) {
            crate::mix::poll_plugin_scan(self);
        }

        // 岛屿化后，主内容区的 gap、未铺满的边缘都必须有不透明底色。
        // 窗口 clear_color 是透明，不能依赖默认背景，否则会直接看到后面的桌面/窗口。
        // 背景与 Title/Transport/Mode Bar 统一用 workspace_bg。
        ui.painter().rect_filled(
            ui.available_rect_before_wrap(),
            0.0,
            crate::theme::workspace_bg(),
        );

        // 双击岛分割线/侧栏边缘重置默认布局的缓动先于占位计算。
        self.apply_layout_reset_animations(ui.ctx());

        // ── 左右栏布局占位（必须先于 dock）──
        // 侧栏优先级高于 dock：占满对应侧整条（快捷操作栏下沿→底栏上沿），
        // dock 只能在两侧栏之间展开（与 PR 同规则）。
        let left_panel_rect = self.left_panel_placeholder(ui);
        let right_panel_rect = self.right_panel_placeholder(ui);

        // ── Bottom device dock（三视图通用；Panel::bottom 自动扣减可用区）──
        if self.cap(Cap::MixerView) {
            crate::chrome::device_chain::show(self, ui);
        }
        // ── 主输出表（同样用 Panel::bottom，自动扣减可用区）──
        if self.cap(Cap::MeterPanel) {
            crate::chrome::meter_panel::show(self, ui);
        }

        // ── Main content area ──
        let layout = self.compute_layout(ui, left_panel_rect, right_panel_rect);
        // 发布当前文档身份，供本帧内容区的右键菜单绑定目标与版本。
        let menu_doc_identity = self.docs.workspace().active_doc.and_then(|idx| {
            self.docs.workspace().documents.get(idx).map(|doc| {
                crate::context_menu_target::MenuDocIdentity {
                    doc_id: doc.doc_id,
                    revision: doc.data.revision,
                }
            })
        });
        crate::context_menu_target::publish_active_doc(ui.ctx(), menu_doc_identity);
        #[cfg(feature = "tracy")]
        drop(ui_pre_main);
        #[cfg(feature = "tracy")]
        let ui_main = tracy_client::span!("UI::MainContent");
        self.show_main_content(ui, &layout);
        #[cfg(feature = "tracy")]
        drop(ui_main);
        // 内容交互层（自动化面板等）登记的编辑器焦点在本帧渲染后生效，
        // 下一帧的键盘/原生菜单/工具栏命令按新目标路由。
        self.apply_pending_editor_focus(ui.ctx());
        // 分层 Esc：若本帧没有活动手势被取消，则清除当前编辑器选区；
        // 手势取消、菜单/模态/文本三层已在各自入口消费 Esc。
        if crate::escape::finish_frame(ui.ctx()) {
            self.cancel_selection();
        }
        #[cfg(feature = "tracy")]
        let ui_panels = tracy_client::span!("UI::PanelsOverlays");
        self.show_panels_and_overlays(ui, &layout);
        #[cfg(feature = "tracy")]
        drop(ui_panels);
        #[cfg(feature = "tracy")]
        let ui_post = tracy_client::span!("UI::PostMain");
        // ── 浮动面板窗口（PR / 设备链 / 混音台泊出）──
        self.show_floating_panels(ui.ctx());
        crate::mix::show_global_overlays(self, ui.ctx());
        self.poll_midi_import(ui.ctx());
        self.show_midi_import_ui(ui.ctx());
        self.poll_midi7z(ui.ctx());
        self.show_midi7z_ui(ui.ctx());
        self.poll_flp_export(ui.ctx());
        crate::chrome::top_bar_customize::show(ui.ctx(), self.settings.audio_mut());
        self.show_unsaved_dialog(ui);
        self.show_dialogs(ui);
        self.show_pending_ppq_paste(ui.ctx());

        // ── 帧末提交统一悬停提示（写入值快照给下一帧状态栏渲染）──
        crate::widgets::hint::commit(ui.ctx());

        // ── 记录本帧结束时的弹层打开状态，供下一帧屏蔽底层指针/快捷键 ──
        crate::view_interaction::record_popup_state(ui.ctx());

        // ── 混音台编辑 undo 合并提交（指针空闲时；拖动全程一条 undo）──
        self.commit_pending_mixer_undo(ui.ctx());

        // ── 布局设置持久化（拖拽结束帧才写盘）──
        self.sync_layout_settings();
        self.sync_automation_density();

        // 帧末登记主视口文本输入焦点：Esc 在 pass 开始时先清焦点，
        // 下一帧判定分层 Esc ③ 需要上一帧的焦点快照。
        crate::chrome::input_focus::publish_viewport_text_focus(ui.ctx());

        #[cfg(feature = "tracy")]
        drop(ui_post);
        if let Some(t0) = _ui_total_start {
            yinhe_memtrace::perf_probe::record_ui_total(t0.elapsed());
            yinhe_memtrace::perf_probe::record_ui_end();
        }
    }
}

impl App {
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
