//! 音符横向拖动的“自由调节 / 粘性量化”状态。
//!
//! 规则（类似 Ableton Live）：
//! - 横向拖动意图达到框架拖动容差前，时间位移恒为 0：纯垂直移动时，
//!   鼠标的几像素横向抖动不会把原本不量化的 tick（如 493）改成 495。
//! - 开放横向移动后，位移未达到 1 个量化间隔：不吸附，按原始 tick 跟手。
//! - 一旦越过 1 个量化间隔：本手势剩余时间都按量化吸附，即使再拖回起点附近。
//! - 拖回原始 X 位置时时间增量回到 0，精确恢复原始 tick（即使原始位置不在网格上）。
//!
//! 两个轴独立判定：横向意图只决定是否开放 X 位移，不会锁死纵向音高移动。
//! 垂直音高移动始终按 key 吸附，不参与这里的判断。

use eframe::egui;
use yinhe_editor_core::quantize::QuantizePreset;

#[derive(Clone, Copy, Debug)]
struct FreeQuant {
    press_raw_tick: f64,
    /// 按下时主轴像素坐标；用于判断是否出现明确的横向拖动意图。
    press_main_px: f32,
    /// 横向意图一旦达到容差就保持开放，缩回后仍按原规则计算。
    x_intent: bool,
    /// 横向位移超过一个量化间隔后锁存吸附。
    latched: bool,
}

/// 按下时记录原始指针 tick 与主轴像素；两者必须来自同一次按下的音乐坐标。
pub(crate) fn begin(ui: &egui::Ui, key: &'static str, raw_tick: f64, press_main_px: f32) {
    ui.data_mut(|d| {
        d.insert_temp(
            ui.scope_id().with(key),
            FreeQuant {
                press_raw_tick: raw_tick,
                press_main_px,
                x_intent: false,
                latched: false,
            },
        )
    });
}

/// 计算本次移动的 tick 增量。
///
/// `press_snapped_tick` 是按下时吸附后的 tick，`snapped_tick` 是当前吸附 tick；
/// 状态缺失时用 `press_snapped_tick` 作为原始按下点兜底。
/// `cur_main_px` 是当前指针的主轴像素坐标（与 [`begin`] 同一坐标系）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn delta(
    ui: &egui::Ui,
    key: &'static str,
    raw_tick: f64,
    press_snapped_tick: f64,
    snapped_tick: f64,
    quantize: QuantizePreset,
    ppq: u32,
    cur_main_px: f32,
) -> i64 {
    let id = ui.scope_id().with(key);
    let mut state: FreeQuant = ui.data_mut(|d| {
        d.get_temp(id).unwrap_or(FreeQuant {
            press_raw_tick: press_snapped_tick,
            press_main_px: cur_main_px,
            x_intent: false,
            latched: false,
        })
    });
    // 复用 egui 自己的点击/拖动容差，不额外引入像素阈值。
    let drag_slop = egui::InputOptions::default().max_click_dist;
    if !state.x_intent && (cur_main_px - state.press_main_px).abs() >= drag_slop {
        state.x_intent = true;
    }
    if !state.x_intent {
        ui.data_mut(|d| d.insert_temp(id, state));
        return 0;
    }
    let interval = f64::from(quantize.tick_interval(ppq));
    if !state.latched && interval > 0.0 && (raw_tick - state.press_raw_tick).abs() >= interval {
        state.latched = true;
    }
    let dt = if state.latched {
        (snapped_tick - press_snapped_tick).round() as i64
    } else {
        (raw_tick - state.press_raw_tick).round() as i64
    };
    ui.data_mut(|d| d.insert_temp(id, state));
    dt
}

/// 手势结束/取消时清理。
pub(crate) fn clear(ui: &egui::Ui, key: &'static str) {
    ui.data_mut(|d| d.remove::<FreeQuant>(ui.scope_id().with(key)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_until_one_quantize_then_latched() {
        let ctx = egui::Context::default();
        let mut out = Vec::new();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(100.0, 100.0),
            )),
            ..Default::default()
        };
        ctx.run_ui(input, |ui| {
            begin(ui, "fq_test", 100.0, 100.0);
            // 自由区：29 tick 内跟手（横向已超过拖动容差）。
            out.push(delta(
                ui,
                "fq_test",
                119.0,
                90.0,
                120.0,
                QuantizePreset::Fraction(1, 64),
                480,
                119.0,
            ));
            // 越过 30 tick：锁存量化的 snapped 增量。
            out.push(delta(
                ui,
                "fq_test",
                130.0,
                90.0,
                120.0,
                QuantizePreset::Fraction(1, 64),
                480,
                130.0,
            ));
            // 缩回自由区：仍保持量化。
            out.push(delta(
                ui,
                "fq_test",
                101.0,
                90.0,
                90.0,
                QuantizePreset::Fraction(1, 64),
                480,
                101.0,
            ));
        })
        .drop_without_applying_deltas();
        assert_eq!(out, vec![19, 30, 0]);
    }

    #[test]
    fn horizontal_jitter_below_drag_slop_keeps_time_and_original_tick_anchor() {
        let ctx = egui::Context::default();
        let mut out = Vec::new();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(100.0, 100.0),
            )),
            ..Default::default()
        };
        ctx.run_ui(input, |ui| {
            let q = QuantizePreset::Fraction(1, 16);
            // 原始 tick 493 不在 1/16 网格（480/600）上。按下点在 500。
            begin(ui, "fq_jitter", 500.0, 100.0);
            // 横向只抖 2px，再垂直移动：时间位移必须为 0。
            out.push(delta(ui, "fq_jitter", 502.0, 480.0, 480.0, q, 480, 102.0));
            // 横向真正超过拖动容差后正常位移。
            out.push(delta(ui, "fq_jitter", 520.0, 480.0, 480.0, q, 480, 120.0));
            // 回到原始 X 位置：精确回到 0 增量（从而保留原始 tick 493）。
            out.push(delta(ui, "fq_jitter", 500.0, 480.0, 480.0, q, 480, 100.0));
            // 越过一个量化间隔后锁存；再回到原始位置仍是 0。
            out.push(delta(ui, "fq_jitter", 620.0, 480.0, 600.0, q, 480, 220.0));
            out.push(delta(ui, "fq_jitter", 500.0, 480.0, 480.0, q, 480, 100.0));
        })
        .drop_without_applying_deltas();
        assert_eq!(out, vec![0, 20, 0, 120, 0]);
    }

    #[test]
    fn clear_resets_latch() {
        let ctx = egui::Context::default();
        let mut out = Vec::new();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(100.0, 100.0),
            )),
            ..Default::default()
        };
        ctx.run_ui(input, |ui| {
            begin(ui, "fq_test", 100.0, 100.0);
            let _ = delta(
                ui,
                "fq_test",
                130.0,
                90.0,
                120.0,
                QuantizePreset::Fraction(1, 64),
                480,
                130.0,
            );
            clear(ui, "fq_test");
            begin(ui, "fq_test", 100.0, 100.0);
            out.push(delta(
                ui,
                "fq_test",
                110.0,
                90.0,
                90.0,
                QuantizePreset::Fraction(1, 64),
                480,
                110.0,
            ));
        })
        .drop_without_applying_deltas();
        assert_eq!(out, vec![10], "重新起手后应重新进入自由区");
    }
}
