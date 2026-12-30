use yinhe_types::AutomationTarget;
use yinhe_types::automation::{BUILTIN_SYNTH_PARAMS, CHANNEL_DSP_PARAMS};

use crate::theme;

/// 已知自动化目标（PR 自动化面板下拉 + AR「添加自动化」窗口共用）。
///
/// 统一参数模型：CC 绑定的内置参数映射回低层 `CC{controller}` lane（回放时
/// 广播给订阅的效果器 / 走合成器常规路径）；PB/RPN 仍是设备参数（`Param`）。
/// `channel == None`（无具体设备通道）时只返回 Tempo。
pub fn automation_targets(channel: Option<u8>) -> Vec<AutomationTarget> {
    let mut out = vec![AutomationTarget::Tempo];
    if channel.is_none() {
        return out;
    }
    out.extend(
        BUILTIN_SYNTH_PARAMS
            .iter()
            .map(AutomationTarget::from_builtin_param),
    );
    out.extend(
        CHANNEL_DSP_PARAMS
            .iter()
            .map(AutomationTarget::from_builtin_param),
    );
    out
}

/// 锚点命中半径（像素）。鼠标在此半径内点击视为选中该锚点。
pub const ANCHOR_HIT_PX: f32 = 10.0;

/// Height of the split/handle between automation panels.
pub const SPLIT_H: f32 = theme::AUTO_PANEL_SPLIT_H;

/// 悬停在锚点上多久后显示 tooltip（秒）。
pub const HOVER_DELAY: f64 = 0.6;

/// 选框拖拽触发阈值（像素）。小于此距离视为点击，不触发选区清空。
pub const MARQUEE_THRESHOLD: f32 = 3.0;

#[cfg(test)]
mod tests {
    use super::*;
    /// 设备参数列表按通道生成：Tempo + 全部内置参数（低层 MIDI 目标）。
    #[test]
    fn automation_targets_lists_builtin_params() {
        let targets = automation_targets(Some(5));
        assert_eq!(targets[0], AutomationTarget::Tempo);
        let builtin = BUILTIN_SYNTH_PARAMS.len() + CHANNEL_DSP_PARAMS.len();
        assert_eq!(targets.len(), 1 + builtin);

        // XSynth（64/72/73）与通道 DSP（7/11/10）都列低层 CC。
        // CC71/74 归音源层，不在内置参数表里（仍可作为普通 CC lane 添加）。
        for cc in [64u8, 72, 73, 7, 11, 10] {
            assert!(
                targets.contains(&AutomationTarget::CC { controller: cc }),
                "CC{cc} 应列出"
            );
        }
        // PB / RPN 也统一为低层目标。
        assert!(targets.contains(&AutomationTarget::PitchBend));
        assert!(targets.contains(&AutomationTarget::Rpn { parameter: 0 }));
        assert_eq!(automation_targets(None), vec![AutomationTarget::Tempo]);
    }
}
