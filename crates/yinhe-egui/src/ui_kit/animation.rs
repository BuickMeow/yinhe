//! 统一动效时长、缓动与可打断数值过渡。
//!
//! 原则：
//! - 只对界面状态/面板布局做缓动，音符和播放指针等编辑反馈保持即时；
//! - 首次出现直接落到目标值，程序状态变化可显式跳过过渡，避免串台；
//! - 复用 egui 的临时数据与重绘机制，不引入动画库，也不逐音符保存状态。

use eframe::egui::{self, Color32};

/// 统一动效时长（秒）。新增动画优先复用这些档位。
pub(crate) mod duration {
    /// 悬停反馈。
    pub(crate) const HOVER: f32 = 0.08;
    /// 状态切换（选中、图标切换等）。
    pub(crate) const STATE: f32 = 0.12;
    /// 控件位移（分段滑块、标签宽度等）。
    pub(crate) const MOVE: f32 = 0.16;
    /// 面板布局（侧栏、设备链、自动化区域）。
    pub(crate) const PANEL: f32 = 0.18;
    /// PR 选区浮动操作栏首次出现。
    pub(crate) const SELECTION_BAR: f32 = 0.08;
    /// 标题栏通知的状态切换与到期淡出。
    pub(crate) const TOAST: f32 = 0.15;
    /// AR 自动化子行展开/收起与箭头旋转。
    pub(crate) const AR_EXPAND: f32 = 0.15;
    /// 模态弹窗入场。
    pub(crate) const MODAL_IN: f32 = 0.14;
    /// 模态弹窗退场。
    pub(crate) const MODAL_OUT: f32 = 0.10;
}

const EPS: f32 = 1e-4;

#[derive(Clone, Copy)]
struct Tween {
    from: f32,
    to: f32,
    start: f64,
    duration: f32,
}

/// 半帧外推，与 `egui::Context::animate_value` 保持一致，减少一帧延迟感。
fn effective_now(ctx: &egui::Context) -> f64 {
    let pred = ctx.input(|i| i.predicted_dt) as f64 * 0.5;
    ctx.input(|i| i.time) + pred
}

fn ease_out(t: f32) -> f32 {
    egui::emath::easing::cubic_out(t.clamp(0.0, 1.0))
}

/// 可打断的 easing 过渡：`for` 变化时从当前显示值续播到新目标。
///
/// `animate = false` 表示本次变化不是用户主动操作（例如切换页面后控件位置
/// 复用）或属于必须立即跟手的拖动，此时直接落到目标值。首次出现也只落到
/// 目标值，不播放过渡。
pub(crate) fn animate_f32(
    ctx: &egui::Context,
    id: egui::Id,
    target: f32,
    duration: f32,
    animate: bool,
) -> f32 {
    if duration <= 0.0 || !target.is_finite() {
        ctx.data_mut(|d| d.remove::<Tween>(id));
        return target;
    }
    let now = effective_now(ctx);
    let (cur, needs_repaint) = ctx.data_mut(|data| {
        match data.get_temp::<Tween>(id) {
            Some(mut anim) => {
                let changed = (anim.to - target).abs() > EPS;
                if changed {
                    if !animate {
                        data.insert_temp(
                            id,
                            Tween {
                                from: target,
                                to: target,
                                start: now,
                                duration,
                            },
                        );
                        return (target, false);
                    }
                    // 从当前显示值开始新过渡，连续且可反向打断。
                    let current = evaluate(&anim, now);
                    anim = Tween {
                        from: current,
                        to: target,
                        start: now,
                        duration,
                    };
                    data.insert_temp(id, anim);
                    return (current, true);
                }
                let t = elapsed(&anim, now);
                let cur = evaluate(&anim, now);
                if t < 1.0 && (anim.from - anim.to).abs() > EPS {
                    (cur, true)
                } else {
                    (anim.to, false)
                }
            }
            None => {
                data.insert_temp(
                    id,
                    Tween {
                        from: target,
                        to: target,
                        start: now,
                        duration,
                    },
                );
                (target, false)
            }
        }
    });
    if needs_repaint {
        ctx.request_repaint();
    }
    cur
}

fn elapsed(anim: &Tween, now: f64) -> f32 {
    ((now - anim.start) as f32 / anim.duration).clamp(0.0, 1.0)
}

#[derive(Clone, Copy)]
struct RectTween {
    from: egui::Rect,
    to: egui::Rect,
    start: f64,
    duration: f32,
}

fn lerp_rect(a: egui::Rect, b: egui::Rect, t: f32) -> egui::Rect {
    egui::Rect::from_min_max(
        egui::pos2(
            egui::lerp(a.min.x..=b.min.x, t),
            egui::lerp(a.min.y..=b.min.y, t),
        ),
        egui::pos2(
            egui::lerp(a.max.x..=b.max.x, t),
            egui::lerp(a.max.y..=b.max.y, t),
        ),
    )
}

fn rect_close(a: egui::Rect, b: egui::Rect) -> bool {
    (a.min - b.min).length() < 0.05 && (a.max - b.max).length() < 0.05
}

/// 矩形可打断过渡，供分段选择器选中背景等位移场景使用。
///
/// 与 [`animate_f32`] 相同：首次出现或 `animate = false` 时直接落到目标。
pub(crate) fn animate_rect(
    ctx: &egui::Context,
    id: egui::Id,
    target: egui::Rect,
    duration: f32,
    animate: bool,
) -> egui::Rect {
    if duration <= 0.0 {
        ctx.data_mut(|d| d.remove::<RectTween>(id));
        return target;
    }
    let now = effective_now(ctx);
    let (cur, needs_repaint) = ctx.data_mut(|data| match data.get_temp::<RectTween>(id) {
        Some(mut anim) => {
            let changed = !rect_close(anim.to, target);
            if changed {
                if !animate {
                    data.insert_temp(
                        id,
                        RectTween {
                            from: target,
                            to: target,
                            start: now,
                            duration,
                        },
                    );
                    return (target, false);
                }
                let t = elapsed_rect(&anim, now);
                let current = lerp_rect(anim.from, anim.to, ease_out(t));
                anim = RectTween {
                    from: current,
                    to: target,
                    start: now,
                    duration,
                };
                data.insert_temp(id, anim);
                return (current, true);
            }
            let t = elapsed_rect(&anim, now);
            if t < 1.0 && !rect_close(anim.from, anim.to) {
                (lerp_rect(anim.from, anim.to, ease_out(t)), true)
            } else {
                (anim.to, false)
            }
        }
        None => {
            data.insert_temp(
                id,
                RectTween {
                    from: target,
                    to: target,
                    start: now,
                    duration,
                },
            );
            (target, false)
        }
    });
    if needs_repaint {
        ctx.request_repaint();
    }
    cur
}

fn elapsed_rect(anim: &RectTween, now: f64) -> f32 {
    ((now - anim.start) as f32 / anim.duration).clamp(0.0, 1.0)
}

fn evaluate(anim: &Tween, now: f64) -> f32 {
    egui::lerp(anim.from..=anim.to, ease_out(elapsed(anim, now)))
}

#[derive(Clone, Copy)]
struct ResetTween {
    from: f32,
    to: f32,
    start: f64,
    duration: f32,
}

/// 开始一次「重置到默认值」的过渡：从当前值缓出到目标值。
/// 返回 `true` 表示无需动画（已直接落到目标）；调用方据此决定是否立即保存。
pub(crate) fn start_reset_anim(
    ctx: &egui::Context,
    id: egui::Id,
    value: &mut f32,
    target: f32,
    duration: f32,
) -> bool {
    if duration <= 0.0 || !target.is_finite() || (*value - target).abs() <= 0.01 {
        *value = target;
        ctx.data_mut(|d| d.remove::<ResetTween>(id));
        return true;
    }
    let start = effective_now(ctx);
    let from = *value;
    ctx.data_mut(|d| {
        d.insert_temp(
            id,
            ResetTween {
                from,
                to: target,
                start,
                duration,
            },
        )
    });
    ctx.request_repaint();
    false
}

/// 取消重置过渡（例如用户中途拖拽接管，后续直接跟手，不继续缓动）。
pub(crate) fn cancel_reset_anim(ctx: &egui::Context, id: egui::Id) {
    ctx.data_mut(|d| d.remove::<ResetTween>(id));
}

/// 推进一帧重置过渡并写回 `value`；返回 `true` 表示本帧刚好到达目标。
pub(crate) fn step_reset_anim(ctx: &egui::Context, id: egui::Id, value: &mut f32) -> bool {
    let now = effective_now(ctx);
    let mut finished = false;
    let stepped = ctx.data_mut(|d| {
        let Some(tween) = d.get_temp::<ResetTween>(id) else {
            return false;
        };
        let elapsed = ((now - tween.start) as f32 / tween.duration).clamp(0.0, 1.0);
        if elapsed >= 1.0 {
            *value = tween.to;
            d.remove::<ResetTween>(id);
            finished = true;
        } else {
            *value = egui::lerp(tween.from..=tween.to, ease_out(elapsed));
        }
        true
    });
    if stepped {
        // 完成帧也要再绘一帧，确保下一帧使用最终值。
        ctx.request_repaint();
    }
    finished
}

/// 与 `animate_f32` 配套的颜色插值：两色均按预乘通道线性插值，
/// 从透明色过渡时不会出现亮度跳变。
pub(crate) fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    Color32::from_rgba_premultiplied(
        egui::lerp(a.r() as f32..=b.r() as f32, t).round() as u8,
        egui::lerp(a.g() as f32..=b.g() as f32, t).round() as u8,
        egui::lerp(a.b() as f32..=b.b() as f32, t).round() as u8,
        egui::lerp(a.a() as f32..=b.a() as f32, t).round() as u8,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step<R>(ctx: &egui::Context, time: f64, f: impl FnOnce() -> R) -> R {
        ctx.begin_pass(egui::RawInput {
            time: Some(time),
            predicted_dt: 1.0 / 60.0,
            ..Default::default()
        });
        let out = f();
        let mut end = ctx.end_pass();
        end.textures_delta.clear();
        out
    }

    #[test]
    fn first_appearance_snaps_to_target() {
        let ctx = egui::Context::default();
        let id = egui::Id::unique("anim_first");
        let value = step(&ctx, 0.0, || {
            animate_f32(&ctx, id, 1.0, duration::HOVER, true)
        });
        assert_eq!(value, 1.0);
    }

    #[test]
    fn programmatic_change_can_skip_animation() {
        let ctx = egui::Context::default();
        let id = egui::Id::unique("anim_skip");
        step(&ctx, 0.0, || {
            assert_eq!(animate_f32(&ctx, id, 0.0, duration::HOVER, false), 0.0);
        });
        step(&ctx, 1.0 / 60.0, || {
            assert_eq!(animate_f32(&ctx, id, 1.0, duration::HOVER, false), 1.0);
        });
    }

    #[test]
    fn interrupted_tween_continues_from_current_value() {
        let ctx = egui::Context::default();
        let id = egui::Id::unique("anim_interrupt");
        step(&ctx, 0.0, || {
            let _ = animate_f32(&ctx, id, 0.0, 0.2, true);
        });
        step(&ctx, 0.1, || {
            let _ = animate_f32(&ctx, id, 1.0, 0.2, true);
        });
        let mid = step(&ctx, 0.2, || animate_f32(&ctx, id, 1.0, 0.2, true));
        assert!(mid > 0.5 && mid < 1.0, "过渡中应处于中间值：{mid}");
        let reversed = step(&ctx, 0.2 + 1.0 / 60.0, || {
            animate_f32(&ctx, id, 0.0, 0.2, true)
        });
        assert!(
            reversed >= mid,
            "反向时应从当前值续播：mid={mid} reversed={reversed}"
        );
    }

    #[test]
    fn reset_anim_steps_to_target_and_can_be_cancelled() {
        let ctx = egui::Context::default();
        let id = egui::Id::unique("reset_anim_test");
        let mut value = 0.0;
        step(&ctx, 0.0, || {
            assert!(!start_reset_anim(
                &ctx,
                id,
                &mut value,
                1.0,
                duration::PANEL
            ));
        });
        let mid = step(&ctx, 0.05, || {
            assert!(!step_reset_anim(&ctx, id, &mut value));
            value
        });
        assert!(mid > 0.0 && mid < 1.0, "重置中段应缓动：{mid}");
        let done = step(&ctx, 0.25, || {
            assert!(step_reset_anim(&ctx, id, &mut value));
            value
        });
        assert_eq!(done, 1.0);

        let mut cancelled = 4.0;
        step(&ctx, 0.3, || {
            assert!(!start_reset_anim(
                &ctx,
                id,
                &mut cancelled,
                1.0,
                duration::PANEL
            ));
        });
        step(&ctx, 0.32, || {
            let _ = step_reset_anim(&ctx, id, &mut cancelled);
        });
        let held = cancelled;
        cancel_reset_anim(&ctx, id);
        step(&ctx, 0.5, || {
            assert!(!step_reset_anim(&ctx, id, &mut cancelled));
        });
        assert_eq!(cancelled, held, "取消后不再写入过渡值");
    }
}
