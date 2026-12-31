use eframe::egui;

use yinhe_types::midi_value::format_target_value;

/// Hover/drag tooltip 数据。锚点和控制点用不同的显示内容。
#[derive(Clone, Copy, Debug)]
pub(crate) enum HoverTooltip {
    /// 锚点（或拖拽锚点）：显示 tick（小节:拍:tick）+ automation value
    Anchor {
        tick: u32,
        value: f32,
        pos: egui::Pos2,
    },
    /// 贝塞尔控制点（或拖拽控制点）：显示 CSS 风格 4 值 (x1, y1, x2, y2)
    ControlPoint {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        pos: egui::Pos2,
    },
}

/// 控制点端别：cubic Bézier 有两个控制点，分别是 P1（起点出）和 P2（终点入）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CtrlEnd {
    /// 第一控制点 P1 = P0 + (P3-P0) * (x1, y1)，对应 CSS `cubic-bezier(x1, y1, _, _)`
    Out,
    /// 第二控制点 P2 = P0 + (P3-P0) * (x2, y2)，对应 CSS `cubic-bezier(_, _, x2, y2)`
    In,
}

/// 命中曲线控制点的结果（`dist_sq` 仅用于选最近命中，调用方不消费）。
#[derive(Clone, Copy)]
pub(crate) struct ControlPointHit {
    pub(crate) prev_tick: u32,
    pub(crate) which: CtrlEnd,
    pub(crate) x1: f32,
    pub(crate) y1: f32,
    pub(crate) x2: f32,
    pub(crate) y2: f32,
    pub(crate) pos: egui::Pos2,
    pub(crate) dist_sq: f32,
}

/// 把自动化悬停/拖拽提示统一格式化为多行文本 + 锚点位置。
///
/// PR 面板与 AR 展开 lane 共用同一份实现，避免 tick/value 文案分叉。
pub(crate) fn tooltip_lines(
    tip: &HoverTooltip,
    target: &yinhe_types::AutomationTarget,
    show_velocity: bool,
    bar_line_data: Option<(u32, u8, u8, &[yinhe_types::TimeSigEvent])>,
) -> (Vec<String>, egui::Pos2) {
    use yinhe_types::time_format::format_tick_bar_beat_with_time_sig;
    match tip {
        HoverTooltip::Anchor { tick, value, pos } => {
            let pos_str = if let Some((ppq, num, den, ts_events)) = bar_line_data {
                format_tick_bar_beat_with_time_sig(*tick as f64, ppq, ts_events, num, den)
            } else {
                format!("{tick}")
            };
            let val_str = if show_velocity {
                format!("{}", value.round() as i32)
            } else if *target == yinhe_types::AutomationTarget::Tempo {
                format!("{value:.2} BPM")
            } else {
                format_target_value(target, *value).text()
            };
            (vec![pos_str, val_str], *pos)
        }
        HoverTooltip::ControlPoint {
            x1,
            y1,
            x2,
            y2,
            pos,
        } => (
            vec![
                format!("X1: {x1:.2}"),
                format!("Y1: {y1:.2}"),
                format!("X2: {x2:.2}"),
                format!("Y2: {y2:.2}"),
            ],
            *pos,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooltip_lines_format_tempo_velocity_and_control_points() {
        let pos = egui::pos2(10.0, 20.0);
        let tip = HoverTooltip::Anchor {
            tick: 480,
            value: 140.0,
            pos,
        };
        let (lines, p) = tooltip_lines(&tip, &yinhe_types::AutomationTarget::Tempo, false, None);
        assert_eq!(lines[0], "480");
        assert_eq!(lines[1], "140.00 BPM");
        assert_eq!(p, pos);
        let (lines, _) = tooltip_lines(&tip, &yinhe_types::AutomationTarget::Tempo, true, None);
        assert_eq!(lines[1], "140");
        let cp = HoverTooltip::ControlPoint {
            x1: 0.1,
            y1: 0.2,
            x2: 0.3,
            y2: 0.4,
            pos,
        };
        let (lines, _) = tooltip_lines(&cp, &yinhe_types::AutomationTarget::Tempo, false, None);
        assert_eq!(lines.len(), 4);
        assert!(lines[0].starts_with("X1:"));
    }

    #[test]
    fn tooltip_lines_show_raw_value_with_shared_units() {
        let pos = egui::pos2(0.0, 0.0);
        let tip = HoverTooltip::Anchor {
            tick: 0,
            value: 64.0 / 127.0,
            pos,
        };
        let cc7 = yinhe_types::AutomationTarget::CC { controller: 7 };
        let (lines, _) = tooltip_lines(&tip, &cc7, false, None);
        assert_eq!(lines[1], "64 · -11.9 dB");
        let cc73 = yinhe_types::AutomationTarget::CC { controller: 73 };
        let tip73 = HoverTooltip::Anchor {
            tick: 0,
            value: 80.0 / 127.0,
            pos,
        };
        let (lines, _) = tooltip_lines(&tip73, &cc73, false, None);
        assert_eq!(lines[1], "80 · +234.375 ms");
        let cc91 = yinhe_types::AutomationTarget::CC { controller: 91 };
        let (lines, _) = tooltip_lines(&tip, &cc91, false, None);
        assert_eq!(lines[1], "64", "无可靠映射只显示原值");
    }
}
