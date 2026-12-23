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
                if t < 1.0 {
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

fn evaluate(anim: &Tween, now: f64) -> f32 {
    egui::lerp(anim.from..=anim.to, ease_out(elapsed(anim, now)))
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
}
