//! 自绘拖动条（Slider）：开关式长胶囊。
//!
//! 左侧已填充为强调色、右侧未填充为表面色，圆形滑块；无缓动（值由用户直接拖定）。
//! 数值绘制在轨道内部（偏滑块的另一侧），文字颜色按所在底色自动取对比色。

use std::ops::RangeInclusive;

use eframe::egui;

use super::control;

/// 自绘拖动条。`width` 为整体宽度，`step` 为可选吸附步长。
pub fn control_slider<Num: egui::emath::Numeric>(
    ui: &mut egui::Ui,
    value: &mut Num,
    range: RangeInclusive<Num>,
    width: f32,
    step: Option<f64>,
    show_value: bool,
) -> egui::Response {
    let min = range.start().to_f64();
    let max = range.end().to_f64();
    let span = (max - min).max(f64::EPSILON);

    let ctx = ui.ctx().clone();
    let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
    // 与 `switch` 完全同尺寸：高 22、圆角 11、滑块半径 = 圆角 - 2（内缩 2px），随字体缩放。
    let track_h = scale(22.0);
    let radius = track_h * 0.5;
    let thumb_r = radius - scale(2.0);

    let (rect, mut resp) = ui.allocate_exact_size(
        egui::vec2(width, control::h(&ctx)),
        egui::Sense::click_and_drag(),
    );
    let track = egui::Rect::from_min_size(
        egui::pos2(rect.min.x, rect.center().y - track_h * 0.5),
        egui::vec2(width, track_h),
    );

    let mut v = value.to_f64();
    if (resp.dragged() || resp.clicked())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let t = (((pos.x - track.min.x) / track.width().max(1.0)).clamp(0.0, 1.0)) as f64;
        let mut nv = min + span * t;
        if let Some(s) = step
            && s > 0.0
        {
            nv = (nv / s).round() * s;
        }
        v = nv.clamp(min, max);
    }
    // 键盘 / 读屏动作：与 egui 原生 Slider 一致（方向键、PageUp/Down、
    // Home/End、AccessKit Increment/Decrement）。自绘 Slider 不接这些，
    // 读屏的「增大/减小」手势和键盘用户都完全无效。
    if resp.has_focus() && !resp.dragged() {
        let step_size = step.filter(|s| *s > 0.0).unwrap_or(span / 100.0);
        let mut delta = 0.0;
        ui.input(|i| {
            if i.key_pressed(egui::Key::ArrowRight) || i.key_pressed(egui::Key::ArrowUp) {
                delta += step_size;
            }
            if i.key_pressed(egui::Key::ArrowLeft) || i.key_pressed(egui::Key::ArrowDown) {
                delta -= step_size;
            }
            if i.key_pressed(egui::Key::PageUp) {
                delta += step_size * 10.0;
            }
            if i.key_pressed(egui::Key::PageDown) {
                delta -= step_size * 10.0;
            }
            if i.key_pressed(egui::Key::Home) {
                delta = min - v;
            }
            if i.key_pressed(egui::Key::End) {
                delta = max - v;
            }
            delta += i.num_accesskit_action_requests(resp.id, egui::accesskit::Action::Increment)
                as f64
                * step_size;
            delta -= i.num_accesskit_action_requests(resp.id, egui::accesskit::Action::Decrement)
                as f64
                * step_size;
        });
        if delta != 0.0 {
            v = (v + delta).clamp(min, max);
        }
    }
    // 拖动结束时 `interact_pointer_pos()` 已是 None（指针可能已离开控件），
    // 上面那段拿不到值，`*value` 会保持旧值 → 调用方的 `drag_stopped()` 分支
    // 保存的是「松手前的值」，表现为「拖动完全没用、只有点击才生效」。
    // 拖动期间的值必须持续写回 `value`（它本来就是即时反馈的绑定值），
    // 由调用方在松开时决定是否生效。
    if v != value.to_f64() {
        *value = Num::from_f64(v);
        resp.mark_changed();
    }
    let norm = ((value.to_f64() - min) / span).clamp(0.0, 1.0);
    resp.widget_info(|| egui::WidgetInfo::slider(ui.is_enabled(), norm, ""));
    let t = (((value.to_f64() - min) / span).clamp(0.0, 1.0)) as f32;

    if ui.is_rect_visible(rect) {
        let enabled = ui.is_enabled();
        let accent = if enabled {
            crate::theme::accent_active()
        } else {
            crate::theme::text_disabled().gamma_multiply(0.6)
        };
        let surface = crate::theme::control_bg();
        let knob = crate::theme::app_bg();
        let painter = ui.painter();

        // 未填充段：主题表面色胶囊（浅色主题浅、深色主题深，两端纯半圆）。
        painter.rect_filled(track, radius, surface);

        // 滑块中心（两端各内缩一个半径，使圆形滑块始终落在胶囊内）。
        let travel = (track.width() - 2.0 * radius).max(1.0);
        let thumb_cx = track.min.x + radius + travel * t;

        // 已填充段：从胶囊左端到「滑块中心 + 一个半径」，两端都是半圆的胶囊；
        // 右端半圆恰被圆形滑块整块盖住，所以不会漏色。
        let fill_right = (thumb_cx + radius).min(track.max.x);
        let fill = egui::Rect::from_min_max(track.min, egui::pos2(fill_right, track.max.y));
        painter.rect_filled(fill, radius, accent);

        // 圆形滑块：主题基色 + 阴影（与 switch 的 thumb 同款，无描边）。
        let hc = egui::pos2(thumb_cx, rect.center().y);
        let handle = if !enabled {
            crate::theme::text_disabled()
        } else if resp.is_pointer_button_down_on() {
            crate::theme::pressed_color(knob)
        } else if resp.hovered() {
            crate::theme::hover_color(knob)
        } else {
            knob
        };
        painter.circle_filled(
            hc + egui::vec2(0.0, 1.0),
            thumb_r,
            egui::Color32::from_black_alpha(40),
        );
        painter.circle_filled(hc, thumb_r, handle);

        // 数值：画在轨道内部偏滑块的另一侧，固定用主文字色。
        if show_value {
            let value_galley = painter.layout_no_wrap(
                format!("{:.2}", value.to_f64()),
                egui::FontId::proportional(scale(crate::theme::BODY_FONT)),
                crate::theme::text_primary(),
            );
            let value_left = thumb_cx > track.center().x;
            let vx = if value_left {
                track.min.x + scale(8.0)
            } else {
                track.max.x - scale(8.0) - value_galley.size().x
            };
            painter.galley(
                egui::pos2(vx, rect.center().y - value_galley.size().y * 0.5),
                value_galley,
                crate::theme::text_primary(),
            );
        }

        if resp.has_focus() {
            painter.rect_stroke(
                rect,
                control::radius(&ctx),
                control::control_stroke(&ctx, true, true),
                egui::StrokeKind::Inside,
            );
        }
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 回归：聚焦自绘 Slider 后，方向键必须能改值。
    #[test]
    fn arrow_key_changes_value() {
        let ctx = egui::Context::default();
        let mut value = 0.5f32;
        let mut id = None;
        let run = |events: Vec<egui::Event>, value: &mut f32, id: &mut Option<egui::Id>| {
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::vec2(300.0, 100.0),
                )),
                ..Default::default()
            };
            input.events = events;
            ctx.run_ui(input, |ui| {
                let resp = control_slider(ui, value, 0.0..=1.0, 120.0, Some(0.1), true);
                *id = Some(resp.id);
            })
            .drop_without_applying_deltas();
        };

        run(Vec::new(), &mut value, &mut id);
        ctx.memory_mut(|m| m.request_focus(id.expect("slider id")));
        run(
            vec![egui::Event::Key {
                key: egui::Key::ArrowRight,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            }],
            &mut value,
            &mut id,
        );
        assert!(
            (value - 0.6).abs() < 1e-5,
            "ArrowRight 应加一个 step: {value}"
        );
    }
}
