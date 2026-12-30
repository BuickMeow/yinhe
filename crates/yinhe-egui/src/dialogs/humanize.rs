//! 类人化参数弹窗：时间 / 长度 / 力度 / 和弦同步度 / 随机分布。
//!
//! 打开时生成一次随机种子；调节参数保持种子不变，「重新随机」才更换种子。
//! 取消不改工程；确定由调用方以同一 `(params, seed)` 执行，产生一次撤销。

use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::{
    HumanizeDistribution, HumanizeGateUnit, HumanizeParams, HumanizeTimingUnit,
};

use crate::context_menu_target::NoteTarget;
use crate::ui_kit::controls;
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

/// 弹窗本帧返回动作。
pub(crate) enum HumanizeDialogAction {
    None,
    Confirm {
        doc_id: u64,
        target: Option<NoteTarget>,
        params: HumanizeParams,
        seed: u64,
    },
    Cancel,
}

pub(crate) struct HumanizeDialogState {
    pub open: bool,
    owner: egui::ViewportId,
    doc_id: u64,
    /// 右键单音符入口指定的目标；None = 使用当前选中音符。
    target: Option<NoteTarget>,
    timing_ms: u32,
    timing_ticks: u32,
    timing_unit: HumanizeTimingUnit,
    gate_percent: u32,
    gate_ticks: u32,
    gate_unit: HumanizeGateUnit,
    velocity: u8,
    chord_sync: u8,
    distribution: HumanizeDistribution,
    seed: u64,
}

impl Default for HumanizeDialogState {
    fn default() -> Self {
        Self {
            open: false,
            owner: egui::ViewportId::ROOT,
            doc_id: 0,
            target: None,
            timing_ms: 8,
            timing_ticks: 8,
            timing_unit: HumanizeTimingUnit::Milliseconds,
            gate_percent: 5,
            gate_ticks: 8,
            gate_unit: HumanizeGateUnit::Percent,
            velocity: 6,
            chord_sync: 80,
            distribution: HumanizeDistribution::Natural,
            seed: 1,
        }
    }
}

impl HumanizeDialogState {
    pub(crate) fn open(
        &mut self,
        owner: egui::ViewportId,
        doc_id: u64,
        target: Option<NoteTarget>,
    ) {
        *self = Self {
            open: true,
            owner,
            doc_id,
            target,
            seed: new_seed(),
            ..Self::default()
        };
    }

    pub(crate) fn owner(&self) -> egui::ViewportId {
        self.owner
    }

    pub(crate) fn doc_id(&self) -> u64 {
        self.doc_id
    }

    pub(crate) fn close(&mut self) {
        self.open = false;
    }

    pub(crate) fn reroll_seed(&mut self) {
        self.seed = new_seed();
    }

    pub(crate) fn params(&self) -> HumanizeParams {
        HumanizeParams {
            timing: match self.timing_unit {
                HumanizeTimingUnit::Milliseconds => self.timing_ms,
                HumanizeTimingUnit::Ticks => self.timing_ticks,
            },
            timing_unit: self.timing_unit,
            velocity: self.velocity,
            gate: match self.gate_unit {
                HumanizeGateUnit::Percent => self.gate_percent,
                HumanizeGateUnit::Ticks => self.gate_ticks,
            },
            gate_unit: self.gate_unit,
            chord_sync: self.chord_sync,
            distribution: self.distribution,
        }
    }

    /// 渲染内部模态；只在所属窗口调用。
    pub(crate) fn show_modal(&mut self, ctx: &egui::Context) -> HumanizeDialogAction {
        if !self.open || self.owner != ctx.viewport_id() {
            return HumanizeDialogAction::None;
        }
        let title = t!("dialog.humanize.title").to_string();
        let reroll_label = t!("dialog.humanize.reroll").to_string();
        let cancel_label = t!("common.cancel").to_string();
        let ok_label = t!("common.ok").to_string();
        let doc_id = self.doc_id;
        let outcome = crate::chrome::modal::show_with_footer(
            ctx,
            crate::chrome::modal::ModalOptions {
                id: egui::Id::unique("humanize_modal"),
                title: &title,
                width: 500.0,
                dismiss: crate::chrome::modal::ModalDismiss::CANCEL,
                alert: false,
                scope: crate::view_interaction::modal_input::ModalScope::Viewport,
                doc_id: Some(doc_id),
                draggable: false,
            },
            |ui, tokens| {
                ui.set_width(ui.available_width().max(1.0));
                ui.spacing_mut().item_spacing.y = tokens.px(10.0);
                self.body(ui, tokens);
            },
            crate::chrome::modal::ModalFooter::new(vec![
                crate::chrome::modal::ModalButton::ghost(reroll_label),
                crate::chrome::modal::ModalButton::ghost(cancel_label),
                crate::chrome::modal::ModalButton::primary(ok_label),
            ]),
        );
        let Some(outcome) = outcome else {
            return HumanizeDialogAction::None;
        };
        match outcome.footer_clicked {
            Some(0) => {
                self.reroll_seed();
                HumanizeDialogAction::None
            }
            Some(1) => {
                self.open = false;
                crate::chrome::modal::release_current(ctx);
                HumanizeDialogAction::Cancel
            }
            Some(2) => {
                self.open = false;
                crate::chrome::modal::release_current(ctx);
                HumanizeDialogAction::Confirm {
                    doc_id,
                    target: self.target,
                    params: self.params(),
                    seed: self.seed,
                }
            }
            _ if outcome.dismissed => {
                self.open = false;
                crate::chrome::modal::release_current(ctx);
                HumanizeDialogAction::Cancel
            }
            _ => HumanizeDialogAction::None,
        }
    }

    fn body(&mut self, ui: &mut egui::Ui, tokens: &Tokens) {
        // 起始时间：毫秒 / tick 两套值分别保留，切换单位不丢失已调数值。
        let timing_was_ticks = self.timing_unit == HumanizeTimingUnit::Ticks;
        let mut timing_ticks = timing_was_ticks;
        let mut timing_value = if timing_ticks {
            self.timing_ticks
        } else {
            self.timing_ms
        };
        let timing_max = if timing_ticks { 120 } else { 100 };
        let timing_label = t!("dialog.humanize.timing");
        row_with_slider(
            ui,
            tokens,
            timing_label.as_ref(),
            &mut timing_value,
            timing_max,
            if timing_ticks { "tick" } else { "ms" },
            |ui, tokens| {
                let options = [
                    t!("dialog.humanize.unit.ms"),
                    t!("dialog.humanize.unit.tick"),
                ];
                let refs: Vec<&str> = options.iter().map(|s| s.as_ref()).collect();
                let mut index = usize::from(timing_ticks);
                if controls::segmented_control(
                    ui,
                    tokens,
                    &refs,
                    &mut index,
                    "humanize_timing_unit",
                    true,
                ) {
                    timing_ticks = index == 1;
                    self.timing_unit = if timing_ticks {
                        HumanizeTimingUnit::Ticks
                    } else {
                        HumanizeTimingUnit::Milliseconds
                    };
                }
            },
        );
        if timing_was_ticks {
            self.timing_ticks = timing_value.min(120);
        } else {
            self.timing_ms = timing_value.min(100);
        }

        // 音符长度：百分比 / tick。
        let gate_was_ticks = self.gate_unit == HumanizeGateUnit::Ticks;
        let mut gate_ticks = gate_was_ticks;
        let mut gate_value = if gate_ticks {
            self.gate_ticks
        } else {
            self.gate_percent
        };
        let gate_max = if gate_ticks { 120 } else { 100 };
        let gate_label = t!("dialog.humanize.gate");
        row_with_slider(
            ui,
            tokens,
            gate_label.as_ref(),
            &mut gate_value,
            gate_max,
            if gate_ticks { "tick" } else { "%" },
            |ui, tokens| {
                let options = [
                    t!("dialog.humanize.unit.percent"),
                    t!("dialog.humanize.unit.tick"),
                ];
                let refs: Vec<&str> = options.iter().map(|s| s.as_ref()).collect();
                let mut index = usize::from(gate_ticks);
                if controls::segmented_control(
                    ui,
                    tokens,
                    &refs,
                    &mut index,
                    "humanize_gate_unit",
                    true,
                ) {
                    gate_ticks = index == 1;
                    self.gate_unit = if gate_ticks {
                        HumanizeGateUnit::Ticks
                    } else {
                        HumanizeGateUnit::Percent
                    };
                }
            },
        );
        if gate_was_ticks {
            self.gate_ticks = gate_value.min(120);
        } else {
            self.gate_percent = gate_value.min(100);
        }

        // 力度：0..=127。
        let mut velocity = u32::from(self.velocity);
        let velocity_label = t!("dialog.humanize.velocity");
        row_with_slider(
            ui,
            tokens,
            velocity_label.as_ref(),
            &mut velocity,
            127,
            "",
            |_, _| {},
        );
        self.velocity = velocity.min(127) as u8;

        // 和弦同步度：0..=100%。
        let mut sync = u32::from(self.chord_sync);
        let sync_label = t!("dialog.humanize.chord_sync");
        row_with_slider(
            ui,
            tokens,
            sync_label.as_ref(),
            &mut sync,
            100,
            "%",
            |_, _| {},
        );
        self.chord_sync = sync.min(100) as u8;

        // 随机分布：自然分布 / 均匀分布。
        let dist_label = t!("dialog.humanize.distribution");
        row_labeled(ui, tokens, dist_label.as_ref(), |ui, tokens| {
            let options = [
                t!("dialog.humanize.dist.natural"),
                t!("dialog.humanize.dist.uniform"),
            ];
            let refs: Vec<&str> = options.iter().map(|s| s.as_ref()).collect();
            let mut index = usize::from(self.distribution == HumanizeDistribution::Uniform);
            if controls::segmented_control(
                ui,
                tokens,
                &refs,
                &mut index,
                "humanize_distribution",
                true,
            ) {
                self.distribution = if index == 1 {
                    HumanizeDistribution::Uniform
                } else {
                    HumanizeDistribution::Natural
                };
            }
        });
    }
}

fn new_seed() -> u64 {
    uuid::Uuid::new_v4().as_u128() as u64
}

fn row_labeled(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    label: &str,
    add_control: impl FnOnce(&mut egui::Ui, &Tokens),
) {
    let row_h = tokens.px(32.0);
    let label_w = tokens.px(92.0);
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width().max(1.0), row_h),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = tokens.px(8.0);
            ui.allocate_ui_with_layout(
                egui::vec2(label_w, row_h),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    let _ = typography::text(ui, tokens, TypeStyle::Body, label);
                },
            );
            add_control(ui, tokens);
        },
    );
}

fn row_with_slider(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    label: &str,
    value: &mut u32,
    max: u32,
    suffix: &str,
    add_unit: impl FnOnce(&mut egui::Ui, &Tokens),
) {
    row_labeled(ui, tokens, label, |ui, tokens| {
        let row_h = tokens.px(32.0);
        let resp = controls::slider(ui, tokens, value, 0..=max, 170.0, label, true, None);
        if resp.changed() {
            ui.ctx().request_repaint();
        }
        let value_text = if suffix == "%" {
            format!("{}%", *value)
        } else {
            format!("± {}", *value)
        };
        ui.allocate_ui_with_layout(
            egui::vec2(tokens.px(58.0), row_h),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                let _ = typography::text(ui, tokens, TypeStyle::Body, &value_text);
            },
        );
        add_unit(ui, tokens);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_design_and_seed_is_stable_across_param_edits() {
        let mut state = HumanizeDialogState::default();
        state.open(egui::ViewportId::ROOT, 7, None);
        assert_eq!(state.timing_ms, 8);
        assert_eq!(state.gate_percent, 5);
        assert_eq!(state.velocity, 6);
        assert_eq!(state.chord_sync, 80);
        assert_eq!(state.distribution, HumanizeDistribution::Natural);

        let seed = state.seed;
        state.velocity = 20;
        state.timing_ms = 12;
        assert_eq!(state.seed, seed, "调参必须保持随机种子不变");
        state.reroll_seed();
        assert_ne!(state.seed, seed, "重新随机才更换种子");

        let params = state.params();
        assert_eq!(params.timing, 12);
        assert_eq!(params.timing_unit, HumanizeTimingUnit::Milliseconds);
        assert_eq!(params.gate, 5);
        assert_eq!(params.gate_unit, HumanizeGateUnit::Percent);
    }
}
