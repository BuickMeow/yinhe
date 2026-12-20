//! 事件浏览器的运行时状态：当前查看的轨道（或全局）与事件类型筛选。

/// 事件表格行点击产生的跳转请求。
#[derive(Clone, Debug)]
pub struct JumpRequest {
    pub tick: u32,
    /// 音符事件：`Some((track, key))`；其他事件：`None`。
    pub note: Option<(u16, u8)>,
}

/// 事件类型漏斗筛选（全部默认开启）。
///
/// `automation_target`：非空时只显示该自动化目标的锚点（按选中自动化轨筛选），
/// 覆盖其它类型勾选；清空后恢复普通类型筛选。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventFilter {
    pub notes: bool,
    pub automation: bool,
    pub pc: bool,
    pub text: bool,
    pub tempo: bool,
    pub time_sig: bool,
    pub key_sig: bool,
    pub markers: bool,
    pub automation_target: Option<yinhe_types::AutomationTarget>,
}

impl Default for EventFilter {
    fn default() -> Self {
        Self {
            notes: true,
            automation: true,
            pc: true,
            text: true,
            tempo: true,
            time_sig: true,
            key_sig: true,
            markers: true,
            automation_target: None,
        }
    }
}

impl EventFilter {
    pub fn bits(&self) -> u16 {
        (self.notes as u16)
            | (self.automation as u16) << 1
            | (self.pc as u16) << 2
            | (self.text as u16) << 3
            | (self.tempo as u16) << 4
            | (self.time_sig as u16) << 5
            | (self.key_sig as u16) << 6
            | (self.markers as u16) << 7
    }

    pub fn is_all(&self) -> bool {
        self.automation_target.is_none() && self.bits() == u16::from(u8::MAX)
    }
}

#[derive(Default)]
pub struct EventBrowserState {
    /// 当前显示的轨道；`None` = 全局（Conductor）事件。
    pub selected_track: Option<u16>,
    pub filter: EventFilter,
    pub(super) fingerprint: Option<u64>,
    pub(super) last_main_track: Option<u16>,
    pub(super) track_initialized: bool,
}
