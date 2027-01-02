//! Platform-specific integrations (macOS menu bar, document-edited dot, etc.)

#[cfg(target_os = "macos")]
mod macos;

#[cfg(not(target_os = "macos"))]
mod stub;

/// Actions from the native menu bar.
#[derive(Clone, Debug)]
pub enum MenuAction {
    NewProject,
    Open,
    ImportAudio,
    ImportMidi,
    Save,
    SaveAs,
    CloseDocument,
    ExportAudio,
    ExportMidi,
    ExportMidi7z,
    ExportMidiMerge,
    ExportFlp,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    PasteAtOriginal,
    PasteFlipped,
    SelectAll,
    Deselect,
    SelectNotesOnly,
    FilterSelection,
    Duplicate,
    Delete,
    TransposeUp,
    TransposeDown,
    OverlapRemover,
    /// 编辑菜单「人性化」：给选中音符注入随机偏差（时间/力度/时值）。
    Humanize,
    /// 编辑菜单「填缝」：把框选内音符终点贴合到下一个起点。
    FillGaps,
    /// 编辑菜单「合并」：把框选内首尾严格相接的同 key 音符合并成一个。
    MergeNotes,
    /// 编辑菜单「变速 ×2」：选中音符时值加倍。
    LengthDouble,
    /// 编辑菜单「变速 ÷2」：选中音符时值减半。
    LengthHalf,
    /// 编辑菜单「水平翻转」。
    FlipHorizontal,
    /// 编辑菜单「垂直翻转」。
    FlipVertical,
    /// 编辑菜单「网格切割」：按当前量化切分选框内音符。
    GridSplit,
    /// 编辑菜单「Riff 精确重复」任务。
    RiffTask,
    /// 编辑菜单「时间渐变参数」任务。
    WarpTask,
    /// 编辑菜单「量化选中音符」任务。
    QuantizeNotes,
    /// 编辑菜单「参数化切分」任务。
    SplitNotes,
    /// 操作菜单「栅格化为音符」。
    RasterizeRegions,
    /// 操作菜单「水平镜像复制」。
    MirrorCopyHorizontal,
    /// 操作菜单「垂直镜像复制」。
    MirrorCopyVertical,
    /// 轨道菜单「编组选中轨」。
    TrackGroup,
    /// 插入菜单动作（透传；含弹窗类）。
    Insert(crate::insert_action::InsertAction),
    /// 播放菜单「播放/暂停」（Space）。
    TogglePlay,
    /// 播放菜单「停止」（Esc）。
    Stop,
    /// 播放菜单「录音」切换。
    ToggleRecord,
    /// 播放菜单「步进输入」切换。
    ToggleStepInput,
    /// 播放菜单「敲击测速」，打开测 BPM 弹窗。
    TapTempo,
    /// 播放菜单「循环」开关。
    ToggleLoop,
    /// 播放菜单「循环选区」。
    LoopSelection,
    /// 播放菜单「播放跟随」四档单选。
    SetFollowMode(yinhe_editor_core::follow::FollowMode),
    /// 工具菜单：切换当前工具。
    SetTool(crate::tool::Tool),
    /// 视图菜单「工作区」单选。
    SetProfile(yinhe_editor_core::profile::Profile),
    /// 视图菜单「钢琴卷帘方向」单选。
    SetOrientation(yinhe_types::Orientation),
    /// 视图菜单「自动化面板」显示开关。
    ToggleAutomationPanels,
    /// 视图菜单「编辑浮岛」显示开关。
    ToggleEditHud,
    /// 视图菜单「无目标时显示静息行」开关。
    ToggleEditHudRestingLine,
    /// 视图菜单「自定义面板…」。
    CustomizePanels,
    /// 文件菜单「最近修改的文件」子菜单选中的路径。
    OpenRecent(String),
    /// 文件菜单「欢迎页面」：打开独立欢迎窗口（与启动欢迎窗口同款）。
    Welcome,
    /// App 菜单「设置…」（⌘,），打开应用设置对话框。
    Settings,
    /// 文件菜单「工程设置…」，打开工程设置浮窗。
    ProjectSettings,
    /// App 菜单「退出」（⌘Q），走未保存检查流程。
    Exit,
    /// App 菜单「关于 Yinhe」：打开自定义关于窗口。
    About,
    /// 系统级动作：由平台层就地执行，不经过主线程通道。
    Hide,
    HideOthers,
    ShowAll,
}

/// macOS 原生菜单视图状态（视图菜单勾选与可用性同步用）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewMenuState {
    /// 当前工作区配置档（决定工作区菜单勾选）。
    pub profile: yinhe_editor_core::profile::Profile,
    /// 当前文档钢琴卷帘是否纵向（决定方向勾选与自动化面板项可用性）。
    pub pr_vertical: bool,
    /// 当前文档自动化面板是否显示。
    pub show_automation_panels: bool,
    /// 是否存在活动文档（无文档时方向/面板项禁用）。
    pub has_active_doc: bool,
    /// 当前文档是否开启循环（macOS 播放菜单勾选同步）。
    pub loop_enabled: bool,
    /// 编辑浮岛当前是否可见。
    pub show_edit_hud: bool,
    /// 无目标时是否显示 HUD 静息行。
    pub show_edit_hud_resting_line: bool,
}

/// Handle to the native menu bar and its action receiver.
pub struct MenuBar {
    inner: MenuBarInner,
}

impl MenuBar {
    pub fn new() -> Self {
        Self {
            inner: MenuBarInner::new(),
        }
    }

    /// Poll for pending menu actions.
    /// keybindings 用于检测快捷键配置变化并同步原生菜单加速键（macOS）；
    /// suspend 为 true（设置窗口打开/快捷键录制中）时暂停原生菜单加速键，
    /// 避免系统级拦截组合键。
    /// recent_files / follow_mode / view 用于同步原生菜单的动态内容
    /// （最近文件子菜单、跟随档勾选、视图菜单勾选与可用性），与 transport bar 一致。
    pub fn poll(
        &mut self,
        keybindings: &yinhe_editor_core::shortcuts::Keybindings,
        suspend: bool,
        recent_files: &[String],
        follow_mode: yinhe_editor_core::follow::FollowMode,
        active_tool: crate::tool::Tool,
        view: ViewMenuState,
    ) -> Vec<MenuAction> {
        self.inner.poll(
            keybindings,
            suspend,
            recent_files,
            follow_mode,
            active_tool,
            view,
        )
    }

    /// Poll for file paths passed in by the OS (Finder "Open With" on macOS).
    pub fn poll_open_files(&mut self) -> Vec<String> {
        self.inner.poll_open_files()
    }
}

/// Set the document-edited dot in the macOS traffic light close button.
/// On non-macOS platforms this is a no-op.
pub fn set_document_edited(frame: &eframe::Frame, edited: bool) {
    set_document_edited_inner(frame, edited);
}

/// 让 macOS Dock 栏图标跳动，提示用户注意。
/// 非 macOS 平台为空操作。
pub fn request_user_attention() {
    request_user_attention_inner();
}

/// 在系统文件管理器中打开文件所在目录（macOS open / Windows explorer / Linux xdg-open）。
/// 路径不存在或启动失败时静默忽略（toast 场景不值得弹错）。
pub fn open_containing_folder(path: &std::path::Path) {
    let dir: &std::path::Path = if path.is_dir() {
        path
    } else {
        let Some(parent) = path.parent() else {
            return;
        };
        parent
    };
    if dir.as_os_str().is_empty() {
        return;
    }
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(dir).spawn();
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("explorer").arg(dir).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
}

/// macOS：播放时阻止 App Nap（防止系统降低定时器精度）；非 macOS 平台为空操作。
pub fn set_app_nap_enabled(enabled: bool) {
    set_app_nap_enabled_inner(enabled);
}

/// 禁用系统标题栏区域的背景拖动（macOS：content view 的
/// `mouseDownCanMoveWindow` → NO）；非 macOS 平台为空操作。
/// 窗口拖动由 title_bar / action_bar 的手动 StartDrag 追踪负责。
pub fn disable_background_window_drag(frame: &eframe::Frame) {
    disable_background_window_drag_inner(frame);
}

/// 登记用于唤醒主循环的 egui 上下文（系统终止请求到达时请求重绘）。
/// 非 macOS 平台为空操作。
pub fn set_terminate_notifier(ctx: &eframe::egui::Context) {
    set_terminate_notifier_inner(ctx);
}

/// 主循环每帧调用：是否收到系统级退出请求（macOS Dock 退出、活动监视器退出、
/// 注销/关机）。非 macOS 平台恒为 false。
pub fn take_terminate_request() -> bool {
    take_terminate_request_inner()
}

/// 回答待处理的系统终止请求（macOS `replyToApplicationShouldTerminate:`）。
/// 没有待答请求时为空操作。
pub fn reply_terminate(allow: bool) {
    reply_terminate_inner(allow);
}

// Re-export the platform-specific inner type and function.
#[cfg(target_os = "macos")]
use macos::{
    MenuBarInner, disable_background_window_drag as disable_background_window_drag_inner,
    reply_terminate as reply_terminate_inner,
    request_user_attention as request_user_attention_inner,
    set_app_nap_enabled as set_app_nap_enabled_inner,
    set_document_edited as set_document_edited_inner,
    set_terminate_notifier as set_terminate_notifier_inner,
    take_terminate_request as take_terminate_request_inner,
};
#[cfg(not(target_os = "macos"))]
use stub::{
    MenuBarInner, disable_background_window_drag as disable_background_window_drag_inner,
    reply_terminate as reply_terminate_inner,
    request_user_attention as request_user_attention_inner,
    set_app_nap_enabled as set_app_nap_enabled_inner,
    set_document_edited as set_document_edited_inner,
    set_terminate_notifier as set_terminate_notifier_inner,
    take_terminate_request as take_terminate_request_inner,
};
