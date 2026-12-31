//! 事件浏览器的运行时状态：当前查看的轨道（或全局）与事件类型筛选。

use yinhe_types::{SysexCategory, SysexVendor};

/// 事件表格行点击产生的跳转请求。
#[derive(Clone, Debug)]
pub struct JumpRequest {
    pub tick: u32,
    /// 音符事件：`Some((track, key))`；其他事件：`None`。
    pub note: Option<(u16, u8)>,
}

/// 事件类型漏斗筛选（全部默认开启）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EventFilter {
    pub notes: bool,
    pub automation: bool,
    pub pc: bool,
    pub text: bool,
    pub tempo: bool,
    pub time_sig: bool,
    pub key_sig: bool,
    pub markers: bool,
    pub sysex: bool,
    /// SysEx 附加筛选：None = 不过滤。
    pub sysex_track: Option<u16>,
    pub sysex_port: Option<u8>,
    pub sysex_vendor: Option<SysexVendor>,
    pub sysex_category: Option<SysexCategory>,
    /// SysEx 时间范围（tick 闭区间；None = 不限）。
    pub sysex_tick_min: Option<u32>,
    pub sysex_tick_max: Option<u32>,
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
            sysex: true,
            sysex_track: None,
            sysex_port: None,
            sysex_vendor: None,
            sysex_category: None,
            sysex_tick_min: None,
            sysex_tick_max: None,
        }
    }
}

impl EventFilter {
    pub fn is_all(self) -> bool {
        self == Self::default()
    }
}

/// 打开时间线 PC 编辑窗口的请求（由事件浏览器双击 PC 行发起）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PcEditRequest {
    pub track: u16,
    pub tick: u32,
    /// 同轨同 tick 第几条 PC（0 起，按列表顺序；区分重复事件身份）。
    pub occurrence: u16,
}

/// 事件浏览器发起的 SysEx 编辑动作（由 App 在同一帧或下一帧处理）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SysexRequest {
    Add {
        tick: u32,
        track: u16,
    },
    Edit {
        id: u32,
    },
    Delete {
        ids: Vec<u32>,
    },
    Copy {
        ids: Vec<u32>,
    },
    Paste {
        tick: u32,
        target_track: Option<u16>,
    },
}

#[derive(Default)]
pub struct EventBrowserState {
    /// 当前显示的轨道；`None` = 全局（Conductor）事件。
    pub selected_track: Option<u16>,
    pub filter: EventFilter,
    /// 待 App 处理的 PC 编辑请求（双击 PC 行写入，App 取出后清空）。
    pub pc_edit_request: Option<PcEditRequest>,
    /// 待 App 处理的 SysEx 编辑请求。
    pub sysex_request: Option<SysexRequest>,
    /// 当前多选的 SysEx 显式 id（按事件身份，不按 tick/载荷匹配）。
    pub selected_sysex: Vec<u32>,
    /// SysEx 剪贴板（跨文档/跨轨粘贴；新粘贴分配新 id）。
    pub sysex_clipboard: Vec<yinhe_core::SysexEvent>,
    /// 时间范围筛选的原始输入（空 = 不限；非法输入不应用）。
    pub sysex_tick_min_text: String,
    pub sysex_tick_max_text: String,
    pub(super) fingerprint: Option<u64>,
    pub(super) last_doc_id: Option<u64>,
    pub(super) last_main_track: Option<u16>,
    pub(super) track_initialized: bool,
    /// 上一次自动跟随的选中自动化轨；变化时把事件表 scope 切到该轨。
    pub(super) last_auto_automation: Option<(u16, yinhe_types::AutomationTarget)>,
}
