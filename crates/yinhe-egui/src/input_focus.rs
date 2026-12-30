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
