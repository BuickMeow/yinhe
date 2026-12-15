//! 平台相关运行状态：macOS 菜单栏、窗口标题“已编辑”标记、Ctrl+左键改写、
//! App Nap 抑制，以及通知中心（Toast + 历史）。
//!
//! 通知被几乎所有错误路径直接调用，属于全局服务而非文档状态；归在这里
//! 后 `App` 不再单独持有它，后续可继续抽成独立的 ServiceHost。

pub(crate) struct PlatformHost {
    // macOS 原生菜单只能在主线程创建。离屏测试不轮询菜单。
    #[cfg(test)]
    pub menu_bar: std::cell::LazyCell<crate::platform::MenuBar>,
    #[cfg(not(test))]
    pub menu_bar: crate::platform::MenuBar,
    /// 通知中心（Toast + 历史）。
    pub notifications: crate::widgets::toast::Notifications,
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
            #[cfg(test)]
            menu_bar: std::cell::LazyCell::new(crate::platform::MenuBar::new),
            #[cfg(not(test))]
            menu_bar: crate::platform::MenuBar::new(),
            notifications: crate::widgets::toast::Notifications::new(),
            last_dirty_state: false,
            #[cfg(target_os = "macos")]
            ctrl_click_active: false,
            app_nap_active: false,
        }
    }
}
