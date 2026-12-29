//! 分层 Esc 的单帧状态。
//!
//! 优先级（每次只处理一层）：
//! ① 关闭菜单/右键菜单（由弹层自身处理，`popup_blocks_pointer` 阻止进入后续层）
//! ② 按策略关闭模态（由 `chrome::modal::show` 消费）
//! ③ 结束/取消文本编辑（输入框焦点让位，不触发编辑器命令）
//! ④ 取消当前拖动/绘制/缩放手势并恢复原值（交互层消费本状态并标记）
//! ⑤ 清除当前编辑器选区（主循环在内容渲染后执行）
//! ⑥ 无操作
//!
//! 主循环在键盘分发时登记本帧 Esc 请求；内容渲染期间各手势状态机检测到
//! 请求就取消自身状态并调用 [`mark_gesture_cancelled`]；帧末
//! [`finish_frame`] 返回是否还需要执行第 ⑤ 层。

use eframe::egui;

#[derive(Clone, Copy, Default)]
struct EscapeFrame {
    pending: bool,
    gesture_cancelled: bool,
}

fn state_id() -> egui::Id {
    egui::Id::unique("yinhe_escape_layer_frame")
}

fn overlay_frame_id() -> egui::Id {
    egui::Id::unique("yinhe_escape_overlay_frame")
}

/// 自绘菜单/弹层（标题栏面板、对象 popup、播放栏气泡、工具栏弹层、任务弹层）
/// 仍在显示时登记；主循环据此让 Esc 先归第 ① 层关闭弹层，而不是清选区。
pub(crate) fn mark_overlay_visible(ctx: &egui::Context) {
    let frame = ctx.cumulative_frame_nr();
    ctx.data_mut(|d| d.insert_temp(overlay_frame_id(), frame));
}

/// 上一帧（或本帧早期渲染）是否有会消费 Esc 的自绘菜单/弹层打开。
pub(crate) fn overlay_visible(ctx: &egui::Context) -> bool {
    let now = ctx.cumulative_frame_nr();
    ctx.data(|d| {
        d.get_temp::<u64>(overlay_frame_id())
            .is_some_and(|frame| now <= frame.saturating_add(1))
    })
}

/// 登记本帧有一个待分层的 Esc。
pub(crate) fn request(ctx: &egui::Context) {
    ctx.data_mut(|d| {
        d.insert_temp(
            state_id(),
            EscapeFrame {
                pending: true,
                gesture_cancelled: false,
            },
        )
    });
}

/// 当前帧是否有待处理的 Esc 层（手势取消检查用）。
pub(crate) fn gesture_cancel_requested(ctx: &egui::Context) -> bool {
    ctx.data(|d| {
        d.get_temp::<EscapeFrame>(state_id())
            .is_some_and(|state| state.pending)
    })
}

/// 交互层已取消一个活动手势：本帧 Esc 归第 ④ 层，不再清除选区。
pub(crate) fn mark_gesture_cancelled(ctx: &egui::Context) {
    ctx.data_mut(|d| {
        let mut state = d.get_temp::<EscapeFrame>(state_id()).unwrap_or_default();
        state.gesture_cancelled = true;
        d.insert_temp(state_id(), state);
    });
}

/// 若本帧有 Esc 且给定手势处于活动态，则确认取消并标记第 ④ 层已消费。
pub(crate) fn cancel_gesture_if_requested(ctx: &egui::Context, active: bool) -> bool {
    if !active || !gesture_cancel_requested(ctx) {
        return false;
    }
    mark_gesture_cancelled(ctx);
    true
}

/// 帧末收尾：消费本帧 Esc 状态，返回是否应执行第 ⑤ 层清除选区。
pub(crate) fn finish_frame(ctx: &egui::Context) -> bool {
    let state = ctx.data_mut(|d| {
        let state = d.get_temp::<EscapeFrame>(state_id());
        if state.is_some() {
            d.remove::<EscapeFrame>(state_id());
        }
        state
    });
    state.is_some_and(|state| state.pending && !state.gesture_cancelled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn esc_layer_clears_selection_only_when_no_gesture_consumes_it() {
        let ctx = egui::Context::default();
        assert!(!finish_frame(&ctx));
        request(&ctx);
        assert!(gesture_cancel_requested(&ctx));
        assert!(
            !cancel_gesture_if_requested(&ctx, false),
            "无活动手势不消费"
        );
        assert!(finish_frame(&ctx), "没有手势消费时应走清除选区层");

        request(&ctx);
        assert!(cancel_gesture_if_requested(&ctx, true));
        assert!(!finish_frame(&ctx), "手势取消后不得同帧再清选区");
    }
}
