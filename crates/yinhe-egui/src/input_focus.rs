//! 跨视口的文本输入焦点登记。
//!
//! egui 的焦点按 viewport 分开存储：主视口调用 `ctx.text_edit_focused()`
//! 看不到独立设置窗口等即时视口里的输入框。各独立窗口在自己的回调里
//! 登记本帧是否有文本输入焦点，主循环再统一汇总，避免原生菜单事件
//! （例如 macOS 的 SelectAll）绕过输入框作用到主窗口文档上。

use std::collections::BTreeMap;

use eframe::egui;

#[derive(Clone, Copy)]
struct Entry {
    root_frame: u64,
    focused: bool,
}

fn registry_id() -> egui::Id {
    egui::Id::unique("yinhe_viewport_text_focus")
}

/// 在当前视口每帧调用：登记该视口本帧是否有文本输入框聚焦。
pub(crate) fn publish_viewport_text_focus(ctx: &egui::Context) {
    let root_frame = ctx.cumulative_frame_nr_for(egui::ViewportId::ROOT);
    let focused = ctx.text_edit_focused();
    let viewport = ctx.viewport_id();
    ctx.data_mut(|d| {
        let map = d.get_temp_mut_or_default::<BTreeMap<egui::ViewportId, Entry>>(registry_id());
        map.insert(
            viewport,
            Entry {
                root_frame,
                focused,
            },
        );
    });
}

/// 最近登记的任意视口（含当前视口）是否有文本输入框聚焦。
///
/// 包含当前视口：egui 在 pass 开始时会先按 Esc 清除焦点，若只读实时
/// `ctx.text_edit_focused()`，Esc 当帧会误判为「没有文本输入」，从而穿透到
/// 取消选择。帧末登记的上一帧状态保留一帧用于这一判定。
pub(crate) fn any_text_edit_focused(ctx: &egui::Context) -> bool {
    if ctx.text_edit_focused() {
        return true;
    }
    let root_now = ctx.cumulative_frame_nr_for(egui::ViewportId::ROOT);
    ctx.data_mut(|d| {
        let map = d.get_temp_mut_or_default::<BTreeMap<egui::ViewportId, Entry>>(registry_id());
        map.retain(|_, e| root_now <= e.root_frame.saturating_add(1));
        map.values().any(|entry| entry.focused)
    })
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

fn pending_focus_id() -> egui::Id {
    egui::Id::unique("yinhe_pending_editor_focus")
}

#[derive(Clone, Debug)]
pub(crate) struct PendingEditorFocus {
    pub focus: ViewFocus,
    pub automation: Option<AutomationFocus>,
}

/// 交互层在按下自动化面板/lane 时登记编辑器焦点；主循环在本帧内容渲染后应用。
///
/// 只接受主窗口（ROOT）的请求：浮动窗口的键盘由它自己的视口处理，
/// 不应改写主窗口的命令目标。
pub(crate) fn request_editor_focus(
    ctx: &egui::Context,
    focus: ViewFocus,
    automation: Option<AutomationFocus>,
) {
    if ctx.viewport_id() != egui::ViewportId::ROOT {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(pending_focus_id(), PendingEditorFocus { focus, automation }));
}

/// 取出并清除本帧登记的编辑器焦点请求（主循环内容渲染后应用）。
pub(crate) fn take_pending_editor_focus(ctx: &egui::Context) -> Option<PendingEditorFocus> {
    ctx.data_mut(|d| {
        let value = d.get_temp::<PendingEditorFocus>(pending_focus_id());
        if value.is_some() {
            d.remove::<PendingEditorFocus>(pending_focus_id());
        }
        value
    })
}
