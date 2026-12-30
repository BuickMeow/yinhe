//! iOS 风格开关（Switch），用于设置页复选框的现代替代。
//!
//! - 无缓存、无阈值，纯 egui 绘制 + 可打断 `cubic_out`（中途反向从当前位置平滑续播）
//! - 主题化：`on` 用原色 `accent`（按下 `accent_strong`、悬停 `accent_hover`），`off` 用 `control_bg`
//! - 尺寸 38×22，圆角轨道 + 白色圆 thumb，hover/pressed 有轻微明暗反馈

use eframe::egui;

/// 单开关的打断续播状态，存于 `ctx.data` 的 temp 槽（`Id + TypeId` 隔离，不持久化）。
#[derive(Clone)]
struct SwitchAnim {
    from: f32,
    to: f32,
    start: f64,
}

const SWITCH_DURATION: f32 = 0.2;

/// 可打断的 eased 动画：`target` 翻转时从当前显示值 `from=cur` 重新起播，保证连续且双向均为 `cubic_out`。
///
/// `animate = false` 表示本次值变化不是用户交互（例如切换设置页后同一屏幕
/// 位置复用了同一个 egui Id 的开关，或列表增删导致行移位）：此时直接跳到
/// 目标值，不播放过渡动画，避免"串台"的开关动画。
pub(crate) fn animate_switch(
    ctx: &egui::Context,
    id: egui::Id,
    target: bool,
    animate: bool,
) -> f32 {
    let target_f = if target { 1.0 } else { 0.0 };
    let now = ctx.input(|i| i.time);
    // 半帧外推，与 `egui::Context::animate_value` 保持一致，减少一帧延迟感
    let pred = ctx.input(|i| i.predicted_dt) as f64 * 0.5;
    let now_eff = now + pred;

    let (cur, needs_repaint) = ctx.data_mut(|data| {
        if let Some(anim) = data.get_temp::<SwitchAnim>(id) {
            if !animate && (anim.to - target_f).abs() > f32::EPSILON {
                // 非交互变化：直接落到目标，不播放过渡
                data.insert_temp(
                    id,
                    SwitchAnim {
                        from: target_f,
                        to: target_f,
                        start: now_eff,
                    },
                );
                return (target_f, false);
            }
            let elapsed = (now_eff - anim.start) as f32 / SWITCH_DURATION;
            let t = elapsed.clamp(0.0, 1.0);
            let eased = egui::emath::easing::cubic_out(t);
            let cur = egui::lerp(anim.from..=anim.to, eased);
            if (anim.to - target_f).abs() > f32::EPSILON {
                // 目标翻转：从当前位置平滑反向
                data.insert_temp(
                    id,
                    SwitchAnim {
                        from: cur,
                        to: target_f,
                        start: now_eff,
                    },
                );
                (cur, true)
            } else if t < 1.0 {
                (cur, true)
            } else {
                (target_f, false)
            }
        } else {
            data.insert_temp(
                id,
                SwitchAnim {
                    from: target_f,
                    to: target_f,
                    start: now_eff,
                },
            );
            (target_f, false)
        }
    });

    if needs_repaint {
        ctx.request_repaint();
    }
    cur
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_interactive_value_change_skips_animation() {
        let ctx = egui::Context::default();
        let id = egui::Id::unique("test_switch_anim");
        ctx.begin_pass(egui::RawInput::default());
        // 首次出现：直接显示目标值
        assert_eq!(animate_switch(&ctx, id, true, false), 1.0);
        // 非交互变化（换页/换行复用同一 Id）：立即到位，无过渡
        assert_eq!(animate_switch(&ctx, id, false, false), 0.0);
        // 非交互又变回 true：同样立即到位
        assert_eq!(animate_switch(&ctx, id, true, false), 1.0);
        // 用户交互切换：从当前位置开始过渡（起点即当前值）
        assert_eq!(animate_switch(&ctx, id, false, true), 1.0);
        let mut out = ctx.end_pass();
        out.textures_delta.clear();
    }
}
