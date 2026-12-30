//! 顶部操作栏左侧：PR 工具岛 + AR/PR 双量化岛。
//!
//! 选区决定操作谁，工具决定怎么操作；量化决定下一次编辑如何吸附。
//! 两者都属于编辑上下文，常驻在顶部操作栏左侧，不再塞进播放栏或 PR 视图内。

use crate::widgets::quantize_selector;
use crate::widgets::tools_panel::{ALL_TOOLS, Tool};
use eframe::egui;
use yinhe_editor_core::quantize::QuantizePreset;

const TOOL_BTN_SIZE: f32 = crate::theme::ICON_BTN_SIZE;
const TOOL_GAP: f32 = 2.0;
const TOOL_PAD: f32 = 2.0;
const QUANT_PAD: f32 = 2.0;
const QUANT_GAP: f32 = 2.0;

/// 顶部操作栏编辑上下文快照（只读；变更通过响应写回）。
#[derive(Clone, Copy, Debug)]
pub struct TopToolbarState {
    pub has_doc: bool,
    pub active_tool: Tool,
    pub quantize_arrange: QuantizePreset,
    pub quantize_arrange_last: QuantizePreset,
    pub quantize_pianoroll: QuantizePreset,
    pub quantize_pianoroll_last: QuantizePreset,
    pub ppq: u32,
    pub ar_auto: QuantizePreset,
    pub pr_auto: QuantizePreset,
}

impl TopToolbarState {
    pub(crate) fn for_frame(
        doc: Option<&yinhe_editor_core::Document>,
        active_tool: Tool,
        customizing: bool,
    ) -> Option<Self> {
        let Some(doc) = doc else {
            // 无工程时只有自定义预览需要占位值，不能写入用户量化设置。
            let ar = QuantizePreset::Fraction(1, 4);
            let pr = QuantizePreset::Fraction(1, 16);
            return customizing.then_some(Self {
                has_doc: false,
                active_tool,
                quantize_arrange: ar,
                quantize_arrange_last: ar,
                quantize_pianoroll: pr,
                quantize_pianoroll_last: pr,
                ppq: 480,
                ar_auto: pr,
                pr_auto: pr,
            });
        };
        let edit = &doc.edit;
        let ppq = doc.data.model.meta.ppq;
        let (num, den) = doc.data.model.tempo_map.time_sig_default;
        let resolve = |preset: QuantizePreset, scale, pr| {
            preset.resolved_with_time_sig(scale, ppq, num, den, pr)
        };
        Some(Self {
            has_doc: true,
            active_tool,
            quantize_arrange: edit.quantize_arrange,
            quantize_arrange_last: edit.quantize_arrange_last,
            quantize_pianoroll: edit.quantize_pianoroll,
            quantize_pianoroll_last: edit.quantize_pianoroll_last,
            ppq,
            ar_auto: resolve(
                edit.quantize_arrange,
                edit.arrange_view.base.pixels_per_tick as f32,
                false,
            ),
            pr_auto: resolve(
                edit.quantize_pianoroll,
                edit.pianoroll_view.base.pixels_per_tick as f32,
                true,
            ),
        })
    }
}

#[derive(Default)]
pub struct TopToolbarResponse {
    pub set_tool: Option<Tool>,
    pub set_quantize_arrange: Option<QuantizePreset>,
    pub set_quantize_arrange_last: Option<QuantizePreset>,
    pub set_quantize_pianoroll: Option<QuantizePreset>,
    pub set_quantize_pianoroll_last: Option<QuantizePreset>,
    /// 指针是否悬停在任一工具/量化控件上（供操作栏空白右键判定）。
    pub hovered_control: bool,
}

fn tools_width() -> f32 {
    ALL_TOOLS.len() as f32 * TOOL_BTN_SIZE
        + (ALL_TOOLS.len().saturating_sub(1)) as f32 * TOOL_GAP
        + TOOL_PAD * 2.0
}

fn quantize_width(ui: &egui::Ui) -> f32 {
    quantize_selector::width(ui) * 2.0 + QUANT_GAP + QUANT_PAD * 2.0
}

/// 左侧两块岛加岛间 gap 的总宽度；供操作栏给右侧图钉岛留位置。
pub(crate) fn width(ui: &egui::Ui) -> f32 {
    tools_width() + crate::theme::ISLAND_GAP + quantize_width(ui)
}

fn island<R>(ui: &mut egui::Ui, width: f32, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(width, crate::theme::PLAYBACK_ISLAND_H),
        egui::Sense::hover(),
    );
    ui.painter()
        .rect_filled(rect, crate::theme::ISLAND_RADIUS, crate::theme::island_bg());
    let inner = ui
        .scope_builder(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
            add_contents,
        )
        .inner;
    ui.add_space((rect.max.x - ui.cursor().min.x).max(0.0));
    inner
}

fn tool_button(
    ui: &mut egui::Ui,
    tool: Tool,
    active_tool: Tool,
    enabled: bool,
    interactive: bool,
) -> (Option<Tool>, bool) {
    let is_active = active_tool == tool;
    let color = if is_active {
        crate::theme::accent_text()
    } else {
        crate::theme::text_primary()
    };
    let sel_bg = is_active.then(crate::theme::accent_soft);
    let resp = ui
        .push_id(("top_tool_btn", tool.pin_index()), |ui| {
            crate::widgets::flat::flat_button_filled_ghost(
                ui,
                tool.icon()
                    .rich_text()
                    .size(crate::theme::ICON_BTN_FONT)
                    .color(color),
                egui::vec2(TOOL_BTN_SIZE, TOOL_BTN_SIZE),
                sel_bg,
                enabled,
            )
        })
        .inner;
    let name = rust_i18n::t!(tool.label_key()).to_string();
    crate::widgets::a11y::name_button(&resp, name);
    let hint = crate::chrome::menu_actions::tool_hint(tool);
    crate::widgets::hint::hover(ui.ctx(), &resp, hint);
    if resp.hovered() && enabled {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let hovered = resp.contains_pointer();
    ((interactive && resp.clicked()).then_some(tool), hovered)
}

/// 渲染左侧工具岛 + 量化岛。
pub(crate) fn show(
    ui: &mut egui::Ui,
    state: &TopToolbarState,
    interactive: bool,
) -> TopToolbarResponse {
    let mut out = TopToolbarResponse::default();
    let tools_w = tools_width();
    island(ui, tools_w, |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(TOOL_PAD);
        for (idx, &tool) in ALL_TOOLS.iter().enumerate() {
            if idx > 0 {
                ui.add_space(TOOL_GAP);
            }
            let (clicked, hovered) =
                tool_button(ui, tool, state.active_tool, state.has_doc, interactive);
            out.hovered_control |= hovered;
            if let Some(t) = clicked {
                out.set_tool = Some(t);
            }
        }
    });
    ui.add_space(crate::theme::ISLAND_GAP);
    let q_w = quantize_width(ui);
    island(ui, q_w, |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(QUANT_PAD);
        let mut ar = state.quantize_arrange;
        let mut ar_last = state.quantize_arrange_last;
        let (ar_changed, ar_hovered) = quantize_selector::show(
            ui,
            "AR",
            &mut ar,
            &mut ar_last,
            state.ppq,
            state.ar_auto,
            "top_quantize_ar",
            interactive,
        );
        out.hovered_control |= ar_hovered;
        if ar_changed && state.has_doc {
            out.set_quantize_arrange = Some(ar);
            out.set_quantize_arrange_last = Some(ar_last);
        }
        ui.add_space(QUANT_GAP);
        let mut pr = state.quantize_pianoroll;
        let mut pr_last = state.quantize_pianoroll_last;
        let (pr_changed, pr_hovered) = quantize_selector::show(
            ui,
            "PR",
            &mut pr,
            &mut pr_last,
            state.ppq,
            state.pr_auto,
            "top_quantize_pr",
            interactive,
        );
        out.hovered_control |= pr_hovered;
        if pr_changed && state.has_doc {
            out.set_quantize_pianoroll = Some(pr);
            out.set_quantize_pianoroll_last = Some(pr_last);
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable as _;
    use rust_i18n::t;
    use std::sync::Arc;

    #[derive(Default)]
    struct State {
        top: Option<TopToolbarState>,
        out: TopToolbarResponse,
    }

    fn harness(state: TopToolbarState) -> egui_kittest::Harness<'static, State> {
        let mut first_frame = true;
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
            })
            .with_size(egui::vec2(1200.0, 80.0))
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_ui_state(
                move |ui, state: &mut State| {
                    if first_frame {
                        first_frame = false;
                        ui.ctx().add_font(egui_material_icons::font_insert());
                        return;
                    }
                    if let Some(top) = state.top {
                        let r = egui::Panel::top("top_toolbar_test")
                            .exact_size(44.0)
                            .show(ui, |ui| {
                                ui.with_layout(
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| show(ui, &top, true),
                                )
                                .inner
                            })
                            .inner;
                        state.out.set_tool = r.set_tool.or(state.out.set_tool);
                        state.out.set_quantize_arrange =
                            r.set_quantize_arrange.or(state.out.set_quantize_arrange);
                        state.out.set_quantize_arrange_last = r
                            .set_quantize_arrange_last
                            .or(state.out.set_quantize_arrange_last);
                        state.out.set_quantize_pianoroll = r
                            .set_quantize_pianoroll
                            .or(state.out.set_quantize_pianoroll);
                        state.out.set_quantize_pianoroll_last = r
                            .set_quantize_pianoroll_last
                            .or(state.out.set_quantize_pianoroll_last);
                    }
                },
                State {
                    top: Some(state),
                    out: TopToolbarResponse::default(),
                },
            );
        h.step();
        h.step();
        h
    }

    fn default_state() -> TopToolbarState {
        TopToolbarState {
            has_doc: true,
            active_tool: Tool::Select,
            quantize_arrange: QuantizePreset::Fraction(1, 4),
            quantize_arrange_last: QuantizePreset::Fraction(1, 4),
            quantize_pianoroll: QuantizePreset::Fraction(1, 16),
            quantize_pianoroll_last: QuantizePreset::Fraction(1, 16),
            ppq: 480,
            ar_auto: QuantizePreset::Fraction(1, 16),
            pr_auto: QuantizePreset::Fraction(1, 16),
        }
    }

    #[test]
    fn shows_tools_and_two_independent_quantize_selectors() {
        let mut h = harness(default_state());
        h.get_by_label(t!("tool.pencil").as_ref()).click();
        h.step();
        assert_eq!(h.state().out.set_tool, Some(Tool::Pencil));
        // 两个量化选择器同时存在且可独立点击。
        let pr_magnet = format!("PR {}", t!("hint.quantize.magnet"));
        h.get_by_label(pr_magnet.as_str()).click();
        h.step();
        let out = &h.state().out;
        assert_eq!(out.set_quantize_pianoroll, Some(QuantizePreset::Off));
        assert_eq!(
            out.set_quantize_pianoroll_last,
            Some(QuantizePreset::Fraction(1, 16))
        );
        assert_eq!(out.set_quantize_arrange, None, "AR 不应被 PR 磁吸切换影响");
    }

    #[test]
    fn for_frame_placeholders_without_doc_and_resolves_doc_views_independently() {
        // 无工程普通模式：工具栏不显示。
        assert!(TopToolbarState::for_frame(None, Tool::Select, false).is_none());

        // 无工程自定义模式：占位 AR 1/4、PR 1/16、PPQ 480，双 auto 维持 1/16。
        let placeholder = TopToolbarState::for_frame(None, Tool::Pencil, true).unwrap();
        assert!(!placeholder.has_doc);
        assert_eq!(placeholder.active_tool, Tool::Pencil);
        assert_eq!(placeholder.quantize_arrange, QuantizePreset::Fraction(1, 4));
        assert_eq!(
            placeholder.quantize_arrange_last,
            QuantizePreset::Fraction(1, 4)
        );
        assert_eq!(
            placeholder.quantize_pianoroll,
            QuantizePreset::Fraction(1, 16)
        );
        assert_eq!(
            placeholder.quantize_pianoroll_last,
            QuantizePreset::Fraction(1, 16)
        );
        assert_eq!(placeholder.ppq, 480);
        assert_eq!(placeholder.ar_auto, QuantizePreset::Fraction(1, 16));
        assert_eq!(placeholder.pr_auto, QuantizePreset::Fraction(1, 16));

        // 有工程：ppq/拍号取自文档，当前与上一次量化原样保留；
        // 同缩放下 AR Auto 不细于拍线、PR Auto 允许拍线以下细分。
        let mut doc = yinhe_editor_core::Document::empty();
        let model = Arc::make_mut(&mut doc.data.model);
        model.meta.ppq = 960;
        Arc::make_mut(&mut model.tempo_map).time_sig_default = (3, 2);
        doc.edit.quantize_arrange = QuantizePreset::Auto;
        doc.edit.quantize_arrange_last = QuantizePreset::Fraction(1, 8);
        doc.edit.quantize_pianoroll = QuantizePreset::Auto;
        doc.edit.quantize_pianoroll_last = QuantizePreset::Fraction(1, 32);
        doc.edit.arrange_view.base.pixels_per_tick = 10.0;
        doc.edit.pianoroll_view.base.pixels_per_tick = 10.0;
        let state = TopToolbarState::for_frame(Some(&doc), Tool::Pencil, false).unwrap();
        assert!(state.has_doc);
        assert_eq!(state.ppq, 960);
        assert_eq!(state.active_tool, Tool::Pencil);
        assert_eq!(state.quantize_arrange, QuantizePreset::Auto);
        assert_eq!(state.quantize_arrange_last, QuantizePreset::Fraction(1, 8));
        assert_eq!(state.quantize_pianoroll, QuantizePreset::Auto);
        assert_eq!(
            state.quantize_pianoroll_last,
            QuantizePreset::Fraction(1, 32)
        );
        assert!(
            state.ar_auto.tick_interval(960) >= 960,
            "AR Auto 不得细于拍线: {:?}",
            state.ar_auto
        );
        assert!(
            state.pr_auto.tick_interval(960) < 960,
            "PR Auto 应允许拍线以下细分: {:?}",
            state.pr_auto
        );
    }
}
