//! 平台相关运行状态：macOS 菜单栏、窗口标题“已编辑”标记、Ctrl+左键改写、
//! App Nap 抑制。与文档内容、渲染、音频无关，整组放在这里。
//!
//! 通知（Notifications）暂不并入：它被几乎所有错误路径直接调用（60 处），
//! 等“共享服务”组出现时再一起搬，避免只做一次纯改名。

pub(crate) struct PlatformHost {
    pub menu_bar: crate::platform::MenuBar,
    /// 上一次 `is_dirty` 状态，避免重复调用 `setDocumentEdited`。
    pub last_dirty_state: bool,
    /// macOS：正在进行的 Ctrl+左键（已被改写为右键）拖拽。
    #[cfg(target_os = "macos")]
    pub ctrl_click_active: bool,
    /// 播放期间抑制 App Nap。
    pub app_nap_active: bool,
}

impl Default for PlatformHost {
    fn default() -> Self {
        Self {
            menu_bar: crate::platform::MenuBar::new(),
            last_dirty_state: false,
            #[cfg(target_os = "macos")]
            ctrl_click_active: false,
            app_nap_active: false,
        }
    }
}
