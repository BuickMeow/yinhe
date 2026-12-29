use crate::widgets::toast::model::toast_text;

pub(crate) mod actions;
pub(crate) mod audio;
pub(crate) mod audio_host;
pub(crate) mod audio_import;
pub(crate) mod audio_library;
pub(crate) mod audio_recording;
pub(crate) mod audio_state;
mod audio_status;
mod audio_transport;
pub(crate) mod automation_actions;
pub(crate) mod autosave;
pub(crate) mod clipboard_sync;
pub(crate) mod dialog_dispatch;
pub(crate) mod dialog_state;
mod document_switch;
pub(crate) mod exit;
pub(crate) mod export_state;
pub(crate) mod floating;
pub(crate) mod flp_export;
mod frame_rate;
mod freeze;
pub(crate) mod hosts;
pub(crate) mod input_target;
pub(crate) mod insert;
pub(crate) mod jobs;
pub(crate) mod layout;
pub(crate) mod layout_state;
pub(crate) mod loop_actions;
pub(crate) mod main_loop;
pub(crate) mod midi7z;
pub(crate) mod midi_import;
pub(crate) mod midi_input;
pub(crate) mod mix_host;
mod native_menu;
mod perf_hooks;
pub(crate) mod platform_state;
pub(crate) mod playback_clock;
pub(crate) mod plugin_automation;
pub(crate) mod poll;
mod poll_export;
mod poll_load;
mod poll_save;
pub(crate) mod render_host;
pub(crate) mod rescale_state;
pub(crate) mod soft_synth;
pub(crate) mod splash;
pub(crate) mod startup;
pub(crate) mod ui_wake;
pub(crate) mod view_state;
pub(crate) mod view_toggles;

use crate::dialogs::system_monitor::SystemMonitor;
use crate::render_context::RenderContext;
use yinhe_editor_core::document::Document;

/// A file action that was deferred because the current document has unsaved changes.
#[derive(Clone, Debug)]
pub(crate) enum PendingFileAction {
    NewProject,
    /// 关闭指定文档：存 `doc_id` 而不是下标，保存期间关闭别的页不会错位。
    CloseDocument(u64),
    Exit,
}

impl PendingFileAction {
    /// 保存完成时是否应推进这个延迟动作。
    ///
    /// 关闭请求必须对应刚刚保存且没有新编辑的文档；新建/退出与具体文档无关。
    /// 保存 A 期间用户请求关闭 B 时返回 false，等 B 自己的保存/确认流程。
    pub(crate) fn follows_saved_doc(&self, doc_id: u64, saved_clean: bool) -> bool {
        match self {
            Self::CloseDocument(id) => *id == doc_id && saved_clean,
            Self::NewProject | Self::Exit => true,
        }
    }

    /// 保存结果回来后是否推进延迟动作：保存失败时任何待办都不推进，
    /// 保留 pending 让确认框重新出现，避免失败后继续关闭/退出丢数据。
    pub(crate) fn advance_on_save_result(
        &self,
        save_succeeded: bool,
        doc_id: u64,
        saved_clean: bool,
    ) -> bool {
        save_succeeded && self.follows_saved_doc(doc_id, saved_clean)
    }
}

/// 当前聚焦的编辑视图：最近一次点击落在哪个视图，编辑命令就作用于哪个。
/// `None` 表示尚未点击任何编辑器，命令不会默认落到 AR 或 PR。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ViewFocus {
    None,
    Arrange,
    Pianoroll,
    Automation,
}

/// 自动化焦点：PR 底部控制器面板或 AR 展开的自动化 lane。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AutomationFocus {
    Pr {
        index: usize,
        target: yinhe_types::AutomationTarget,
    },
    Ar {
        track: u16,
        target: yinhe_types::AutomationTarget,
    },
}

pub struct App {
    // ── 各视图共享 GPU 资源（PR/AR/浮动 AR/自动化面板 + cull 跟踪）──
    pub(crate) gpu: render_host::RenderHost,
    /// 面板显隐/尺寸/右栏/浮动窗口矩形（可持久化到 LayoutSettings）。
    pub(crate) layout: layout_state::LayoutHost,

    // ── 文档栈（多文档、选区、历史、保存版本）──
    pub(crate) docs: hosts::DocsHost,

    // ── MIX 混音台 ──
    /// MIX 界面 UI + 每文档机架（与 workspace.documents 平行）。
    pub(crate) mix_host: mix_host::MixHost,

    // ── Shared state ──
    /// 前台工作时间累加器（秒的小数部分）。
    pub(crate) work_time_accum: f32,
    /// 异步任务运行时状态（保存 / 加载 / 导出 / 重采样 / 自动保存 /
    /// 导入 MIDI / 归档导出 / 未保存确认）。
    pub(crate) jobs: jobs::JobCenter,

    // ── View focus ──
    /// 当前聚焦的编辑视图（最近点击所在视图；Ctrl+A 等快捷键按它路由）。
    /// 由 `update_view_focus` 与交互层焦点登记维护。
    pub(crate) view_focus: ViewFocus,
    /// `view_focus == Automation` 时指向的具体面板 / lane。
    pub(crate) automation_focus: Option<AutomationFocus>,

    /// 拖拽锚点时的 ghost 值（tick, value），供信息面板实时显示
    pub(crate) automation_drag_ghost: Option<(u32, f32)>,

    // ── Tool palette ──
    pub(crate) active_tool: crate::widgets::tools_panel::Tool,

    /// 混音台编辑的 undo 暂存：首次变更记录 (文档 id, 起点快照, 标签)，
    /// 指针空闲后合并提交为一条 undo（一次拖动/一组连续操作 = 一条撤销）。
    pub(crate) mixer_undo_pending: Option<(u64, Box<yinhe_mixer::MixerParams>, String)>,
    /// dock 参数区当前选中的设备（不持久化）。
    pub(crate) dock_selected: Option<crate::chrome::device_chain::DockDevice>,
    /// dock 当前通道语境（MIDI / 乐器 / 音频三套命名空间；不持久化）。
    pub(crate) dock_context: Option<crate::chrome::device_chain::DockContext>,
    /// dock 上次跟随的选中轨（切换轨道时 dock 通道跟随）。
    pub(crate) dock_track: Option<u16>,
    /// dock 旋钮拖动会话（一次拖动 = 一条 undo，不持久化）。
    pub(crate) knob_drag: Option<crate::chrome::device_chain::KnobDrag>,
    /// dock 参数区搜索词（不持久化）。
    pub(crate) dock_param_search: String,

    /// Anchor for shift-click range selection in the track panel.
    /// Set on every non-shift click; consumed on shift-click.
    pub(crate) track_selection_anchor: Option<u16>,

    // ── Cursor tick tracking for cross-view sync ──
    pub(crate) last_cursor_tick: Option<f64>,
    pub(crate) piano_last_cursor_tick: Option<f64>,

    /// PR 方形比例锁定上一帧的 `(pixels_per_tick, key_height)` 与所属文档 id。
    /// 切换文档时清空，避免把另一个文档的缩放当成本帧的两轴变化。
    pub(crate) piano_square_prev: Option<(f64, f32)>,
    pub(crate) piano_square_doc: Option<u64>,

    // ── PR/AR/AM 三视图选框互斥 ──
    // 只保留上一帧的计数快照；统计算法见 `view_state::PrevSelection::capture`。
    pub(crate) prev_sel: view_state::PrevSelection,

    // ── Cursor-follow mode (shared across arrangement & piano roll) ──
    pub(crate) follow_mode: crate::view_interaction::FollowMode,

    // ── 音频引擎 / 素材 / 录音 / MIDI 输入 ──
    pub(crate) audio: audio_host::AudioHost,

    // ── 全局设置 ──
    pub(crate) settings: hosts::SettingsHost,
    /// 应用级 Yinhe Synth 软音源服务（独立于工程音频引擎）。
    pub(crate) soft_synth: soft_synth::SoftSynthHost,
    /// 布局拖拽结束帧置位，帧末统一写盘（拖拽中不写，避免每帧刷盘）。
    pub(crate) layout_needs_save: bool,
    /// 应用级窗口置顶（会话级，不写工程/设置；子窗口继承同一层级）。
    pub(crate) window_pinned: bool,
    /// Tracks the last applied MIDI encoding to detect changes.
    pub(crate) last_midi_encoding: yinhe_midi::MidiImportEncoding,
    /// Tracks the last applied automation density to detect changes.
    pub(crate) last_automation_density: u32,
    /// 后台加载/音频就绪后的 UI 唤醒句柄；首次 ui() 装入具体实现。
    pub(crate) wake: yinhe_core::WakeNotifier,
    wake_installed: bool,
    pub(crate) last_conductor_color: [f32; 4],

    // ── System resource monitoring ──
    pub(crate) sys_monitor: SystemMonitor,
    /// 主窗口连续呈现帧率（单调时钟窗口统计，见 `app::frame_rate`）。
    pub(crate) frame_rate: frame_rate::FrameRateMeter,

    // ── Memory breakdown popup state ──
    pub(crate) show_mem_breakdown: bool,

    // ── 欢迎页面 / 关于窗口 ──
    /// 关于窗口是否打开。
    pub(crate) show_about: bool,

    // ── Event browser ──
    pub(crate) event_browser_state: crate::right_panel::event_browser::EventBrowserState,

    // ── 启动阶段（主窗口隐藏 + 独立启动页；音频/插件就绪后进主界面）──
    pub(crate) startup: startup::StartupState,

    // ── 编辑对话框状态（新建音轨/自动化选择/测速/筛选/音阶/插入事件）──
    pub(crate) dialogs: dialog_state::DialogState,

    // ── 平台状态（菜单栏/标题栏已编辑标记/Ctrl+左键/App Nap）──
    pub(crate) platform: platform_state::PlatformHost,

    clipboard: clipboard_sync::EditorClipboard,
}

impl App {
    /// 弹出阻塞式错误窗口（无进度卡的错误场景；有进度卡的由 finish_progress 收尾）。
    /// `title` 按场景给（打开失败/文件不存在/…），`message` 为具体错误描述，
    /// 两者都应为已翻译文案。
    pub(crate) fn show_error(
        &mut self,
        title: impl Into<crate::widgets::toast::model::LocalizedText>,
        message: impl Into<crate::widgets::toast::model::LocalizedText>,
    ) {
        self.platform.notifications.report_error(title, message);
    }

    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        // 清理跨实例剪贴板的过期临时文件（可能仍被其他实例引用，只清 7 天前的）。
        yinhe_editor_core::clipboard_file::cleanup_stale(std::time::Duration::from_secs(
            7 * 24 * 3600,
        ));
        // 先读设置（含界面语言），再按语言注入系统字体（不再内嵌字体）。
        let audio_settings = crate::audio_settings::load_audio_settings();
        let mut app = Self::with_settings(cc, audio_settings);
        // 命令行传入的文件路径（Windows 文件关联双击、各平台终端启动）。
        // 取第一个真实存在的文件；macOS 由 Finder 启动时系统注入的 -psn_xxx
        // 等参数会被 is_file 自然过滤。file_loader 同时只支持一个待加载项，
        // 所以只取第一个。
        let cli_file = std::env::args_os()
            .skip(1)
            .find(|a| std::path::Path::new(a).is_file());
        if let Some(path) = cli_file
            && let Some(s) = path.to_str()
        {
            app.jobs.file_loader.load_path(
                s.to_string(),
                app.settings.audio_mut().file_tasks.midi_import_encoding,
            );
        }

        app
    }

    pub(crate) fn with_settings(
        cc: &eframe::CreationContext<'_>,
        audio_settings: crate::audio_settings::AudioSettings,
    ) -> Self {
        rust_i18n::set_locale(&audio_settings.locale);
        // 系统终止请求（Dock 退出等）到达时靠 ctx 唤醒主循环处理未保存确认。
        crate::platform::set_terminate_notifier(&cc.egui_ctx);
        yinhe_memtrace::with_tag(yinhe_memtrace::AllocTag::Ui, || {
            crate::fonts::install(
                &cc.egui_ctx,
                crate::fonts::WEIGHT_MEDIUM,
                &audio_settings.locale,
            );
        });

        let default_w = 1920u32;
        let default_h = 1080u32;

        let render_ctx = RenderContext::new(cc, default_w, default_h);
        let arr_render_ctx = RenderContext::new(cc, default_w, default_h / 3);
        let float_arr_render_ctx = RenderContext::new(cc, default_w, default_h / 3);

        let device = render_ctx.device().clone();
        let queue = render_ctx.queue().clone();
        let format = render_ctx.target_format();

        let wake = yinhe_core::WakeNotifier::new();
        let jobs = jobs::JobCenter::new();

        // 主题初始化（读取设置的标准色）+ 窗口/IME 深浅同步
        crate::theme::set_theme_config(
            &audio_settings.active_theme_config(),
            audio_settings.theme_mode,
        );
        cc.egui_ctx.set_theme(if crate::theme::dark_mode() {
            egui::ThemePreference::Dark
        } else {
            egui::ThemePreference::Light
        });
        // 图片加载器（欢迎页「銀」字徽标水印用 SVG；幂等，重复调用无副作用）。
        egui_extras::install_image_loaders(&cc.egui_ctx);
        // UI 缩放 / 字体（DPI + 字体大小，appearance 分类，独立比例）
        crate::scaling::apply_ui_scale(&cc.egui_ctx, audio_settings.ui_scale);
        crate::scaling::apply_font_scale(&cc.egui_ctx, audio_settings.font_scale);
        let last_automation_density = audio_settings.automation_event_density;

        // 浮动工程走带窗口的独立渲染器（主 AR 实例随后 move 走 device/queue）。
        let float_arr_renderer =
            yinhe_wgpu::InstanceRenderer::new(device.clone(), queue.clone(), format);

        let pr_render = std::sync::Arc::new(std::sync::Mutex::new(
            crate::piano_view::progressive::PrRender {
                renderer: yinhe_wgpu::InstanceRenderer::new(device.clone(), queue.clone(), format),
                progressive: Default::default(),
                ghost_handoff: Default::default(),
            },
        ));
        let pr_pump =
            crate::piano_view::progressive::PrPumpHandle::spawn(&pr_render, cc.egui_ctx.clone());
        let mut app = Self {
            gpu: render_host::RenderHost {
                pr_ctx: render_ctx,
                pr_render,
                pr_pump,
                pr_cache: yinhe_wgpu::NoteLayerCache::new(2),
                render_thread: None,
                upload_sync: Default::default(),

                arr_ctx: arr_render_ctx,
                arr_renderer: yinhe_wgpu::InstanceRenderer::new(device, queue, format),
                float_arr_ctx: float_arr_render_ctx,
                float_arr_renderer,
                arr_scheduler: Default::default(),
                float_arr_scheduler: Default::default(),
                paint_budget: Default::default(),
                controller: Vec::new(),
            },
            layout: layout_state::LayoutHost {
                transport_panel_width: audio_settings.layout.transport_panel_width,
                arr_split: audio_settings.layout.arr_split,
                right_panel_width: audio_settings.layout.right_panel_width,
                right_tab: Some(crate::right_panel::RightTab::Info),
                right_panel_layout: audio_settings.layout.right_panel_layout.clone(),
                left_panel_width: audio_settings.layout.left_panel_width,
                left_panel_open: audio_settings.layout.left_panel_open,
                left_panel_layout: audio_settings.layout.left_panel_layout.clone(),
                info_content: None,
                show_pianoroll_in_arrange: audio_settings.layout.show_pianoroll_in_arrange,
                show_arrange: audio_settings.layout.show_arrange,
                show_bottom_dock: audio_settings.layout.show_bottom_dock,
                bottom_dock_height: audio_settings.layout.bottom_dock_height,
                show_mixer_panel: audio_settings.layout.show_mixer_panel,
                mix_height: audio_settings.layout.mix_height,
                mix_height_auto: audio_settings.layout.mix_height_auto,
                show_meter_panel: audio_settings.layout.show_meter_panel,
                meter_height: audio_settings.layout.meter_height,
                meter_panel: {
                    let mut meter = crate::chrome::meter_panel::MeterPanelState::default();
                    meter.load_layout(&audio_settings.layout.meter_modules);
                    meter
                },
                float_pianoroll: audio_settings.layout.float_pianoroll.floating,
                float_bottom_dock: audio_settings.layout.float_bottom_dock.floating,
                float_mixer: audio_settings.layout.float_mixer.floating,
                float_meter: audio_settings.layout.float_meter.floating,
                float_arrange: audio_settings.layout.float_arrange.floating,
                float_rects: view_state::FloatRects {
                    pianoroll: audio_settings
                        .layout
                        .float_pianoroll
                        .rect
                        .map(floating::arr_to_rect),
                    bottom_dock: audio_settings
                        .layout
                        .float_bottom_dock
                        .rect
                        .map(floating::arr_to_rect),
                    mixer: audio_settings
                        .layout
                        .float_mixer
                        .rect
                        .map(floating::arr_to_rect),
                    meter: audio_settings
                        .layout
                        .float_meter
                        .rect
                        .map(floating::arr_to_rect),
                    arrange: audio_settings
                        .layout
                        .float_arrange
                        .rect
                        .map(floating::arr_to_rect),
                },
            },

            // 启动不预置空白工程：无文档状态由欢迎页承接（用户显式新建才创建）。
            docs: hosts::DocsHost::new(yinhe_editor_core::workspace::Workspace::empty()),
            mix_host: mix_host::MixHost::default(),

            work_time_accum: 0.0,
            startup: startup::StartupState::new(),
            jobs,
            dialogs: dialog_state::DialogState::default(),

            view_focus: ViewFocus::None,
            automation_focus: None,
            mixer_undo_pending: None,
            dock_selected: None,
            dock_context: None,
            dock_track: None,
            knob_drag: None,
            dock_param_search: String::new(),
            track_selection_anchor: None,

            automation_drag_ghost: None,

            active_tool: crate::widgets::tools_panel::Tool::Select,

            platform: platform_state::PlatformHost::default(),

            last_cursor_tick: None,
            piano_last_cursor_tick: None,
            piano_square_prev: None,
            piano_square_doc: None,
            prev_sel: Default::default(),

            follow_mode: crate::view_interaction::FollowMode::Page,

            audio: audio_host::AudioHost::default(),

            settings: hosts::SettingsHost::new(audio_settings),
            soft_synth: soft_synth::SoftSynthHost::default(),
            layout_needs_save: false,
            window_pinned: false,
            last_midi_encoding: yinhe_midi::MidiImportEncoding::Utf8,
            last_automation_density,
            wake: wake.clone(),
            wake_installed: false,
            last_conductor_color: crate::theme::conductor_color_f32(),

            sys_monitor: SystemMonitor::new(),
            frame_rate: frame_rate::FrameRateMeter::default(),

            show_mem_breakdown: false,
            show_about: false,

            event_browser_state: crate::right_panel::event_browser::EventBrowserState::default(),

            clipboard: clipboard_sync::EditorClipboard::new(),
        };

        // Spawn the independent render thread for pianoroll GPU rendering.
        {
            let device = app.gpu.pr_ctx.device().clone();
            let queue = app.gpu.pr_ctx.queue().clone();
            let format = app.gpu.pr_ctx.target_format();
            let view = app.gpu.pr_ctx.preview_view().clone();
            let wake = crate::gpu_view::UiWake::from_ctx(&cc.egui_ctx).automation_wake();
            let handle = yinhe_wgpu::RenderThreadHandle::spawn(
                device, queue, format, view, default_w, default_h, wake,
            );
            app.gpu.render_thread = Some(handle);
        }

        app.jobs.file_loader.set_wake(wake);
        app.clamp_profile_ui(&cc.egui_ctx);
        app
    }

    pub(crate) fn close_document(&mut self, index: usize) {
        if index >= self.docs.workspace_mut().documents.len() {
            return;
        }
        // 关闭的文档不再需要崩溃备份
        let doc_id = self.docs.workspace_mut().documents[index].doc_id;
        self.discard_autosave_for(doc_id);
        // 移除 + 索引修正 + teardown/purge/invalidate 全在 take_document 内
        // （与拖出新窗口共用，见 take_document 文档）。
        let _ = self.take_document(index);
    }

    /// 清空 pianoroll / arr_renderer 的 GPU cull buffer 并重置 cull 跟踪键，
    /// 让下一次渲染走 full-upload 路径。在文档切换 / 关闭 / 替换时调用，
    /// 防止前一个文档的音符数据残留到下一个文档的首帧。
    pub(crate) fn invalidate_cull_state(&mut self) {
        self.gpu.invalidate_cull_state();
    }

    /// 判断打开 MIDI/.yin 时是否应替换当前标签页而非另开一个。
    /// 已下沉至 `yinhe-editor-core::workspace`，此处薄壳代理保持调用方不变。
    pub(crate) fn should_replace_initial_untitled(&self) -> bool {
        self.docs.workspace().should_replace_initial_untitled()
    }

    /// 新建空白工程（Conductor + 一条初始音轨）并切换为活跃标签页。
    /// `execute_file_action::NewProject` 与 `execute_pending_file_action::NewProject`
    /// 共用此实现，避免两处重复 push + setup 代码。
    pub(crate) fn new_project(&mut self) {
        let mut doc = Document::empty_new_project();
        doc.sync_track_caches_with_conductor_color(crate::theme::conductor_color_f32());
        self.docs.workspace_mut().documents.push(doc);
        let idx = self.docs.workspace_mut().documents.len() - 1;
        // 重叠开关是全局设置：新文档沿用当前持久化值。
        self.docs.workspace_mut().documents[idx]
            .edit
            .allow_overlapping_notes = self.settings.audio_mut().file_tasks.allow_overlapping_notes;
        self.docs.workspace_mut().documents[idx]
            .edit
            .overlap_blocked_behavior = self
            .settings
            .audio_mut()
            .file_tasks
            .overlap_blocked_behavior;
        self.mix_host
            .mixer_racks
            .push(crate::mix::MixerRack::default());
        self.mix_host
            .instrument_racks
            .push(crate::mix::InstrumentRack::default());
        self.docs.workspace_mut().active_doc = Some(idx);
        self.teardown_audio();
    }

    /// 当前编辑器焦点是否由 PR 承载（PR 画布或其自动化面板）。
    /// 用于量化档位、网格切割等按 PR/AR 宿主二选一的视图参数。
    pub(crate) fn focus_is_pr_host(&self) -> bool {
        matches!(self.view_focus, ViewFocus::Pianoroll)
            || (self.view_focus == ViewFocus::Automation
                && matches!(self.automation_focus, Some(AutomationFocus::Pr { .. })))
    }

    /// 移除指定索引的文档及平行数组，修正 active/audio 索引。
    /// 关闭标签与拖出新窗口共用；返回被移除的三元组（关闭场景直接丢弃）。
    /// 绑定音频的文档在内部先 teardown。
    fn take_document(
        &mut self,
        index: usize,
    ) -> (Document, crate::mix::MixerRack, crate::mix::InstrumentRack) {
        let was_active = self.docs.workspace_mut().active_doc == Some(index);
        if self.audio.state.active_doc == Some(index) {
            self.teardown_audio();
        }
        let removed_doc_id = self.docs.workspace().documents[index].doc_id;
        self.dialogs.cancel_for_doc(removed_doc_id);
        self.platform
            .notifications
            .clear_sticky_key("toast.plugin_missing_title");
        if self.jobs.export.dialog_doc_id == Some(removed_doc_id) {
            self.jobs.export.show_bit_depth = false;
        }
        let doc = self.docs.workspace_mut().documents.remove(index);
        let mixer_rack = if index < self.mix_host.mixer_racks.len() {
            self.mix_host.mixer_racks.remove(index)
        } else {
            crate::mix::MixerRack::default()
        };
        let instrument_rack = if index < self.mix_host.instrument_racks.len() {
            self.mix_host.instrument_racks.remove(index)
        } else {
            crate::mix::InstrumentRack::default()
        };
        if index < self.gpu.controller.len() {
            self.gpu.controller.remove(index);
        }
        if let Some(active) = self.docs.workspace_mut().active_doc {
            if index < active {
                self.docs.workspace_mut().active_doc = Some(active - 1);
            } else if index == active {
                self.docs.workspace_mut().active_doc =
                    if self.docs.workspace_mut().documents.is_empty() {
                        None
                    } else {
                        Some(active.min(self.docs.workspace_mut().documents.len() - 1))
                    };
            }
        }
        if let Some(audio_idx) = self.audio.state.active_doc
            && audio_idx > index
        {
            self.audio.state.active_doc = Some(audio_idx - 1);
        }
        if was_active {
            self.invalidate_cull_state();
            // 强制下一帧走完整文档切换流程（prev 选框计数对齐、view dirty 标记）
            self.docs.workspace_mut().prev_active_doc = None;
        }
        yinhe_memtrace::purge_free_pages();
        (doc, mixer_rack, instrument_rack)
    }

    /// 把指定标签的工程拖拽到全新 yinhe 窗口（新进程）。
    /// 采用“临时 .yin + 新进程打开”方案，多窗口完全隔离，崩溃互不影响；
    /// 新进程把 temp 路径识别为未保存工程（见 poll.rs），Cmd+S 会弹另存为。
    pub(crate) fn detach_tab_to_new_window(&mut self, idx: usize) {
        if idx >= self.docs.workspace_mut().documents.len() {
            return;
        }
        let orig_active = self.docs.workspace_mut().active_doc;
        let orig_audio = self.audio.state.active_doc;
        let (mut doc, mut mixer_rack, mut instr_rack) = self.take_document(idx);

        // 失败回滚：插回原位并还原索引（take 只改了这几个字段）
        macro_rules! rollback {
            () => {{
                let at = idx.min(self.docs.workspace_mut().documents.len());
                self.docs.workspace_mut().documents.insert(at, doc);
                self.mix_host
                    .mixer_racks
                    .insert(at.min(self.mix_host.mixer_racks.len()), mixer_rack);
                self.mix_host
                    .instrument_racks
                    .insert(at.min(self.mix_host.instrument_racks.len()), instr_rack);
                self.docs.workspace_mut().active_doc = orig_active;
                self.audio.state.active_doc = orig_audio;
            }};
        }

        // 空白 Untitled 直接开新进程，不落盘
        let is_empty_untitled = doc.file_path.is_none()
            && doc.data.model.note_count == 0
            && !doc.history.is_dirty()
            && !doc.mixer_dirty;
        if is_empty_untitled {
            match std::env::current_exe()
                .map_err(|e| e.to_string())
                .and_then(|exe| {
                    std::process::Command::new(exe)
                        .spawn()
                        .map_err(|e| e.to_string())
                }) {
                Ok(_) => return,
                Err(e) => {
                    tracing::error!("Failed to spawn new window: {}", e);
                    self.show_error(
                        toast_text!("toast.error_title"),
                        toast_text!("title_bar.detach_spawn_failed", e = e),
                    );
                    rollback!();
                    return;
                }
            }
        }

        // 同步保存所需状态（与 save_project_async 一致）
        doc.sync_overrides_to_model();
        doc.data.sync_project_file();
        doc.data.sync_mapping_file();
        doc.data.project_file.sf_channel_overrides = doc
            .edit
            .project_sf
            .overrides
            .iter()
            .map(|(channel, entries)| yinhe_yin::SfChannelOverride {
                channel: *channel,
                entries: entries
                    .iter()
                    .map(|e| yinhe_yin::SfEntryJson {
                        path: e.path.clone(),
                        name: e.name.clone(),
                        enabled: e.enabled,
                    })
                    .collect(),
            })
            .collect();
        mixer_rack.sync_states_to(&mut doc.mixer);
        instr_rack.sync_states_to(&mut doc.mixer);
        let tmp_path = std::env::temp_dir().join(format!(
            "yinhe-detached-{}-{}.yin",
            doc.file_name,
            uuid::Uuid::new_v4()
        ));
        let save_res = yinhe_yin::save_yin_with_files(
            &doc.data.model,
            &tmp_path,
            &doc.data.project_file,
            &doc.data.mapping_file,
            Some(&doc.mixer),
        );
        if let Err(e) = save_res {
            tracing::error!("Failed to save detached document to temp: {}", e);
            self.show_error(
                toast_text!("toast.error_title"),
                toast_text!("title_bar.detach_save_failed", e = e.to_string()),
            );
            rollback!();
            return;
        }

        let spawn_res = std::env::current_exe()
            .map_err(|e| e.to_string())
            .and_then(|exe| {
                std::process::Command::new(exe)
                    .arg(&tmp_path)
                    .spawn()
                    .map_err(|e| e.to_string())
            });
        match spawn_res {
            Ok(_) => {
                tracing::info!("Detached tab {} to new window: {}", idx, tmp_path.display());
            }
            Err(e) => {
                tracing::error!("Failed to spawn new window: {}", e);
                self.show_error(
                    toast_text!("toast.error_title"),
                    toast_text!("title_bar.detach_spawn_failed", e = e),
                );
                rollback!();
                // temp 已无用
                let _ = std::fs::remove_file(&tmp_path);
            }
        }
    }

    /// 在新窗口（新进程）打开最近文件（标题栏工程选择 popup 的 ↗ 图标）。
    /// 与 `detach_tab_to_new_window` 同款方案：把文件路径作为参数启动新进程；
    /// 文件已不存在时移除记录并报错。
    pub(crate) fn open_recent_in_new_window(&mut self, path: &str) {
        if self.prune_missing_recent_file(path) {
            return;
        }
        let spawn_res = std::env::current_exe()
            .map_err(|e| e.to_string())
            .and_then(|exe| {
                std::process::Command::new(exe)
                    .arg(path)
                    .spawn()
                    .map_err(|e| e.to_string())
            });
        if let Err(e) = spawn_res {
            tracing::error!("Failed to open recent file in a new window: {}", e);
            self.show_error(
                toast_text!("toast.error_title"),
                toast_text!("title_bar.detach_spawn_failed", e = e),
            );
        }
    }
}

#[cfg(test)]
mod pending_action_tests {
    use super::PendingFileAction;

    #[test]
    fn edits_during_save_keep_close_confirmation_pending() {
        assert!(!PendingFileAction::CloseDocument(7).follows_saved_doc(7, false));
        // 退出队列会重新扫描脏文档。
        assert!(PendingFileAction::Exit.follows_saved_doc(7, false));
    }

    /// 保存完成只推进「同一个文档」的关闭请求。
    #[test]
    fn close_request_follows_its_own_document() {
        let p = PendingFileAction::CloseDocument(7);
        assert!(p.follows_saved_doc(7, true), "刚保存的就是目标文档");
        assert!(
            !p.follows_saved_doc(9, true),
            "保存另一个文档不能顺手关掉未保存的目标页"
        );
        assert!(PendingFileAction::Exit.follows_saved_doc(9, true));
        assert!(PendingFileAction::NewProject.follows_saved_doc(9, true));
    }

    #[test]
    fn save_failure_never_advances_pending_close_or_exit() {
        let actions = [
            PendingFileAction::CloseDocument(7),
            PendingFileAction::NewProject,
            PendingFileAction::Exit,
        ];
        for action in actions {
            assert!(
                !action.advance_on_save_result(false, 7, true),
                "保存失败后不得继续关闭/新建/退出：{action:?}"
            );
        }
    }

    #[test]
    fn multiple_dirty_documents_advance_only_their_own_pending_action() {
        for id in [1u64, 2, 3] {
            let close = PendingFileAction::CloseDocument(id);
            assert!(close.advance_on_save_result(true, id, true));
            for other in [1u64, 2, 3] {
                if other != id {
                    assert!(
                        !close.advance_on_save_result(true, other, true),
                        "保存文档 {other} 不能推进关闭文档 {id}"
                    );
                }
            }
            assert!(
                !close.advance_on_save_result(true, id, false),
                "保存期间又编辑后必须重新确认关闭文档 {id}"
            );
        }
        // 退出待办保存完任一文档后继续扫描其余脏文档。
        for id in [1u64, 2, 3] {
            assert!(PendingFileAction::Exit.advance_on_save_result(true, id, false));
        }
    }
}

#[cfg(test)]
mod gallery;
