//! 选择筛选对话框。
//!
//! 在现有选框（矩形空间范围：tick/key/track）之上叠加属性边界：
//! - 音符：音高/轨道/力度/gate，可反选
//! - 自动化：事件类型（target 白名单）、value 范围
//!
//! 应用后 `Selection.filter` 生效，所有选择操作（拖动/删除/复制/统计）
//! 只作用于匹配对象；不物化匹配音符，内存仍是 O(rect 数)。
//! v1 不做逐音符高亮，命中数量由 Info 面板显示。

use eframe::egui;
use rust_i18n::t;
use yinhe_core::{Selection, SelectionFilter, YinModel};
use yinhe_types::AutomationTarget;

use yinhe_theme::AutomationTargetLabel;

use crate::ui_kit::components;
use crate::ui_kit::controls;
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

/// 自动化事件类型条目。
pub(crate) struct AutomationTargetEntry {
    pub target: AutomationTarget,
    pub label: String,
    pub checked: bool,
}

/// 对话框状态（挂在 App 上，跨帧保留；打开时从当前选区/筛选初始化）。
#[derive(Default)]
pub(crate) struct FilterDialogState {
    pub open: bool,
    /// 本帧刚打开（dialog_dispatch 用于把窗口提升到前台）。
    pub just_opened: bool,

    // ── 音符边界（开关 + 范围）──
    pub key_enabled: bool,
    pub key_lo: u8,
    pub key_hi: u8,
    pub track_enabled: bool,
    pub track_lo: u16,
    pub track_hi: u16,
    pub velocity_enabled: bool,
    pub velocity_lo: u8,
    pub velocity_hi: u8,
    pub gate_enabled: bool,
    pub gate_lo: u32,
    pub gate_hi: u32,
    pub invert: bool,

    // ── 自动化边界 ──
    pub automation_enabled: bool,
    pub automation_targets: Vec<AutomationTargetEntry>,
    pub automation_value_enabled: bool,
    pub automation_value_lo: f32,
    pub automation_value_hi: f32,
}

/// 对话框返回动作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FilterDialogAction {
    None,
    /// 应用筛选（保持窗口打开，便于继续调整）。
    Apply,
    /// 应用并关闭。
    Confirm,
    /// 清除筛选（保留选框）。
    Clear,
    /// 取消（不修改）。
    Cancel,
}

impl FilterDialogState {
    /// 打开对话框，从当前选区/筛选与文档自动化类型初始化。
    pub fn open(&mut self, selection: &Selection, model: &YinModel) {
        self.open = true;
        self.just_opened = true;

        let f = &selection.filter;
        self.key_enabled = f.key.is_some();
        let (klo, khi) = f.key.unwrap_or((0, yinhe_types::MAX_KEY));
        self.key_lo = klo;
        self.key_hi = khi;
        self.track_enabled = f.track.is_some();
        let max_track = model.tracks.len().saturating_sub(1) as u16;
        let (tlo, thi) = f.track.unwrap_or((0, max_track));
        self.track_lo = tlo;
        self.track_hi = thi;
        self.velocity_enabled = f.velocity.is_some();
        let (vlo, vhi) = f.velocity.unwrap_or((0, 127));
        self.velocity_lo = vlo;
        self.velocity_hi = vhi;
        self.gate_enabled = f.gate.is_some();
        let (glo, ghi) = f.gate.unwrap_or((1, 100_000));
        self.gate_lo = glo;
        self.gate_hi = ghi;
        self.invert = f.invert;

        let targets = collect_automation_targets(model);
        self.automation_enabled = f.automation_targets.is_some();
        self.automation_targets = targets
            .into_iter()
            .map(|target| {
                let checked = f
                    .automation_targets
                    .as_ref()
                    .map(|list| list.contains(&target))
                    .unwrap_or(true);
                let label = target.display_name();
                AutomationTargetEntry {
                    target,
                    label,
                    checked,
                }
            })
            .collect();
        self.automation_value_enabled = f.automation_value.is_some();
        // 统一参数模型：自动化事件值统一归一化 0..1（Tempo 除外，但筛选按 lane 值比较）。
        let (alo, ahi) = f.automation_value.unwrap_or((0.0, 1.0));
        self.automation_value_lo = alo;
        self.automation_value_hi = ahi;
    }

    /// 生成 `SelectionFilter`。
    pub fn build_filter(&self) -> SelectionFilter {
        let mut f = SelectionFilter::default();
        if self.key_enabled {
            f.key = Some((self.key_lo.min(self.key_hi), self.key_lo.max(self.key_hi)));
        }
        if self.track_enabled {
            f.track = Some((
                self.track_lo.min(self.track_hi),
                self.track_lo.max(self.track_hi),
            ));
        }
        if self.velocity_enabled {
            f.velocity = Some((
                self.velocity_lo.min(self.velocity_hi),
                self.velocity_lo.max(self.velocity_hi),
            ));
        }
        if self.gate_enabled {
            f.gate = Some((
                self.gate_lo.min(self.gate_hi),
                self.gate_lo.max(self.gate_hi),
            ));
        }
        if self.automation_enabled {
            f.automation_targets = Some(
                self.automation_targets
                    .iter()
                    .filter(|e| e.checked)
                    .map(|e| e.target.clone())
                    .collect(),
            );
        }
        if self.automation_value_enabled {
            f.automation_value = Some((
                self.automation_value_lo.min(self.automation_value_hi),
                self.automation_value_lo.max(self.automation_value_hi),
            ));
        }
        f.invert = self.invert;
        f
    }
}

/// 收集文档中实际存在的自动化 target（Tempo + 各轨 lane）。
fn collect_automation_targets(model: &YinModel) -> Vec<AutomationTarget> {
    let mut targets: Vec<AutomationTarget> = Vec::new();
    if !model.conductor.tempo.events.is_empty() {
        targets.push(AutomationTarget::Tempo);
    }
    for track in &model.tracks {
        for lane in &track.automation_lanes {
            if !targets.iter().any(|t| t == &lane.target) {
                targets.push(lane.target.clone());
            }
        }
    }
    targets
}

/// 筛选窗口首帧尺寸：按当前可见的属性行与需首屏展示的自动化目标数估算，
/// 目标过多时只在内容区滚动，保持底部按钮固定。
fn filter_window_size(ctx: &egui::Context, state: &FilterDialogState) -> [f32; 2] {
    let note_title = t!("dialog.filter.note_bounds").to_string();
    let auto_title = t!("dialog.filter.automation").to_string();
    let no_auto = state
        .automation_targets
        .is_empty()
        .then(|| t!("dialog.filter.no_automation").to_string());
    let mut paragraphs: Vec<&str> = vec![note_title.as_str(), auto_title.as_str()];
    if let Some(no_auto) = no_auto.as_deref() {
        paragraphs.push(no_auto);
    }
    let mut rows = 5; // 音符 4 个范围行 + 反选
    if !state.automation_targets.is_empty() {
        rows += 2; // 类型白名单 + 数值范围
        if state.automation_enabled {
            rows += state.automation_targets.len().min(6);
        }
    }
    let mut size = crate::chrome::dialog::content_size(ctx, 480., &paragraphs, rows);
    // 音符区实际行高 32 + 间距 8，并按 8 间距排 checkbox，比 content_size 的紧凑行估算更高；
    // 补足 22（反选行余量）+ 6（区间距）+ 28（自动化分组标题）保证首屏完整显示反选行与分组标题。
    size[1] += crate::scaling::scaled_font(ctx, 56.0);
    size
}

/// 显示筛选对话框。返回用户动作。
pub(crate) fn show_viewport(
    ctx: &egui::Context,
    state: &mut FilterDialogState,
    num_tracks: usize,
) -> FilterDialogAction {
    let viewport_id = egui::ViewportId::from_hash_of("selection_filter_dialog");
    crate::chrome::dialog::raise_on_open(ctx, viewport_id);
    let title = t!("dialog.filter.title").to_string();
    let mut action = FilterDialogAction::None;
    let mut close = false;

    ctx.show_viewport_immediate(
        viewport_id,
        crate::chrome::dialog::centered_viewport_builder(
            ctx,
            title.as_ref(),
            filter_window_size(ctx, state),
            true,
        ),
        |vctx, _class| {
            if vctx.input(|i| i.viewport().close_requested()) {
                close = true;
            }
            let tokens = Tokens::new(vctx.ctx(), crate::theme::dark_mode());
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(tokens.palette.bg)
                        .inner_margin(egui::Margin::same(0)),
                )
                .show(vctx, |ui| {
                    let window = ui.max_rect();
                    ui.painter().rect_filled(window, 0.0, tokens.palette.bg);
                    let mut title_close = false;
                    components::dialog_titlebar_left(
                        ui,
                        &tokens,
                        &title,
                        "selection_filter",
                        true,
                        &mut title_close,
                    );
                    if title_close {
                        close = true;
                    }
                    let body = egui::Rect::from_min_max(
                        egui::pos2(
                            window.min.x + tokens.px(20.0),
                            window.min.y + tokens.px(crate::theme::TITLE_BAR_H + 14.0),
                        ),
                        egui::pos2(
                            window.max.x - tokens.px(20.0),
                            window.max.y - tokens.px(66.0),
                        ),
                    );
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(body)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| {
                            egui::ScrollArea::vertical()
                                .auto_shrink([false, false])
                                .max_height(ui.available_height())
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width().max(1.0));
                                    ui.spacing_mut().item_spacing.y = tokens.px(8.0);
                                    show_note_section(ui, &tokens, state, num_tracks);
                                    ui.add_space(tokens.px(6.0));
                                    show_automation_section(ui, &tokens, state);
                                });
                        },
                    );
                    let footer = egui::Rect::from_min_max(
                        egui::pos2(
                            window.min.x + tokens.px(20.0),
                            window.max.y - tokens.px(50.0),
                        ),
                        egui::pos2(
                            window.max.x - tokens.px(20.0),
                            window.max.y - tokens.px(18.0),
                        ),
                    );
                    let clear = t!("dialog.filter.clear").to_string();
                    let cancel = t!("dialog.filter.cancel").to_string();
                    let apply = t!("dialog.filter.apply").to_string();
                    let ok = t!("dialog.filter.ok").to_string();
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(footer)
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = tokens.px(8.0);
                            if controls::button(
                                ui,
                                &tokens,
                                &clear,
                                controls::ButtonKind::Ghost,
                                true,
                            )
                            .clicked()
                            {
                                action = FilterDialogAction::Clear;
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = tokens.px(8.0);
                                    if controls::button(
                                        ui,
                                        &tokens,
                                        &ok,
                                        controls::ButtonKind::Primary,
                                        true,
                                    )
                                    .clicked()
                                    {
                                        action = FilterDialogAction::Confirm;
                                    } else if controls::button(
                                        ui,
                                        &tokens,
                                        &apply,
                                        controls::ButtonKind::Secondary,
                                        true,
                                    )
                                    .clicked()
                                    {
                                        action = FilterDialogAction::Apply;
                                    } else if controls::button(
                                        ui,
                                        &tokens,
                                        &cancel,
                                        controls::ButtonKind::Ghost,
                                        true,
                                    )
                                    .clicked()
                                    {
                                        action = FilterDialogAction::Cancel;
                                    }
                                },
                            );
                        },
                    );
                });
            if close && action == FilterDialogAction::None {
                action = FilterDialogAction::Cancel;
            }
            if matches!(
                action,
                FilterDialogAction::Confirm | FilterDialogAction::Cancel
            ) {
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        },
    );

    action
}

/// 分组标题：H2 13/20 主文字。
fn section_title(ui: &mut egui::Ui, tokens: &Tokens, text: &str) {
    let _ = typography::text(ui, tokens, TypeStyle::H2, text);
}

/// 属性边界行：左侧复选框 92 宽，右侧固定 184 宽范围控件。
fn bound_row(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    title: &str,
    enabled: &mut bool,
    add_range: impl FnOnce(&mut egui::Ui, &Tokens, bool),
) {
    let width = ui.available_width().max(1.0);
    let h = tokens.px(32.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, h), egui::Sense::hover());
    let left = egui::Rect::from_min_max(
        rect.min,
        egui::pos2(rect.min.x + tokens.px(92.0), rect.max.y),
    );
    // 范围区要容纳两个数字框、中间的 "~" 与列间距，数值（如 10000、0.000）不能压到加减按钮。
    let range_w = tokens.px(272.0);
    let right = egui::Rect::from_min_max(egui::pos2(rect.max.x - range_w, rect.min.y), rect.max);
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(left)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            controls::checkbox(ui, tokens, enabled, title, true);
        },
    );
    let is_enabled = *enabled;
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(right)
            .layout(egui::Layout::right_to_left(egui::Align::Center))
            .ui_stack_info(egui::UiStackInfo::default()),
        |ui| {
            ui.spacing_mut().item_spacing.x = tokens.px(6.0);
            add_range(ui, tokens, is_enabled);
        },
    );
}

/// 无范围的独立复选项。
fn checkbox_row(ui: &mut egui::Ui, tokens: &Tokens, title: &str, checked: &mut bool) {
    let _ = controls::checkbox(ui, tokens, checked, title, true);
}

fn range_number(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    value: &mut i64,
    max: i64,
    min: i64,
    enabled: bool,
    name: &str,
) -> bool {
    let before = *value;
    let resp = controls::number_field_i64(ui, tokens, value, min..=max, 1, 124.0, name, enabled);
    resp.changed() && *value != before
}

#[cfg(test)]
fn drag_u32(ui: &mut egui::Ui, v: &mut u32, max: u32) {
    let w = crate::scaling::scaled_font(ui.ctx(), 76.0);
    ui.add(
        crate::widgets::numeric_input::decimal_drag_value(v)
            .range(0..=max)
            .speed(1.0)
            .width(w),
    );
}

fn show_note_section(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    state: &mut FilterDialogState,
    num_tracks: usize,
) {
    section_title(ui, tokens, t!("dialog.filter.note_bounds").as_ref());
    let max_track = num_tracks.saturating_sub(1) as i64;

    bound_row(
        ui,
        tokens,
        t!("dialog.filter.key").as_ref(),
        &mut state.key_enabled,
        |ui, tokens, enabled| {
            let mut hi = i64::from(state.key_hi);
            let _ = range_number(ui, tokens, &mut hi, 127, 0, enabled, "Key Hi");
            state.key_hi = hi.clamp(0, 127) as u8;
            let _ =
                typography::text_colored(ui, tokens, TypeStyle::Micro, tokens.palette.text_3, "~");
            let mut lo = i64::from(state.key_lo);
            let _ = range_number(ui, tokens, &mut lo, 127, 0, enabled, "Key Lo");
            state.key_lo = lo.clamp(0, 127) as u8;
        },
    );
    bound_row(
        ui,
        tokens,
        t!("dialog.filter.track").as_ref(),
        &mut state.track_enabled,
        |ui, tokens, enabled| {
            let mut hi = i64::from(state.track_hi);
            let _ = range_number(ui, tokens, &mut hi, max_track, 0, enabled, "Track Hi");
            state.track_hi = hi.clamp(0, max_track) as u16;
            let _ =
                typography::text_colored(ui, tokens, TypeStyle::Micro, tokens.palette.text_3, "~");
            let mut lo = i64::from(state.track_lo);
            let _ = range_number(ui, tokens, &mut lo, max_track, 0, enabled, "Track Lo");
            state.track_lo = lo.clamp(0, max_track) as u16;
        },
    );
    bound_row(
        ui,
        tokens,
        t!("dialog.filter.velocity").as_ref(),
        &mut state.velocity_enabled,
        |ui, tokens, enabled| {
            let mut hi = i64::from(state.velocity_hi);
            let _ = range_number(ui, tokens, &mut hi, 127, 0, enabled, "Velocity Hi");
            state.velocity_hi = hi.clamp(0, 127) as u8;
            let _ =
                typography::text_colored(ui, tokens, TypeStyle::Micro, tokens.palette.text_3, "~");
            let mut lo = i64::from(state.velocity_lo);
            let _ = range_number(ui, tokens, &mut lo, 127, 0, enabled, "Velocity Lo");
            state.velocity_lo = lo.clamp(0, 127) as u8;
        },
    );
    bound_row(
        ui,
        tokens,
        t!("dialog.filter.gate").as_ref(),
        &mut state.gate_enabled,
        |ui, tokens, enabled| {
            let mut hi = i64::from(state.gate_hi);
            let _ = range_number(
                ui,
                tokens,
                &mut hi,
                i64::from(u32::MAX),
                1,
                enabled,
                "Gate Hi",
            );
            state.gate_hi = hi.clamp(1, i64::from(u32::MAX)) as u32;
            let _ =
                typography::text_colored(ui, tokens, TypeStyle::Micro, tokens.palette.text_3, "~");
            let mut lo = i64::from(state.gate_lo);
            let _ = range_number(
                ui,
                tokens,
                &mut lo,
                i64::from(u32::MAX),
                1,
                enabled,
                "Gate Lo",
            );
            state.gate_lo = lo.clamp(1, i64::from(u32::MAX)) as u32;
        },
    );
    checkbox_row(
        ui,
        tokens,
        t!("dialog.filter.invert").as_ref(),
        &mut state.invert,
    );
}

fn show_automation_section(ui: &mut egui::Ui, tokens: &Tokens, state: &mut FilterDialogState) {
    section_title(ui, tokens, t!("dialog.filter.automation").as_ref());
    if state.automation_targets.is_empty() {
        let width = ui.available_width().max(1.0);
        let _ = typography::text_wrapped(
            ui,
            tokens,
            TypeStyle::Caption,
            tokens.palette.text_2,
            t!("dialog.filter.no_automation").as_ref(),
            width,
        );
        return;
    }
    checkbox_row(
        ui,
        tokens,
        t!("dialog.filter.automation_targets").as_ref(),
        &mut state.automation_enabled,
    );
    if state.automation_enabled {
        for entry in &mut state.automation_targets {
            checkbox_row(ui, tokens, entry.label.as_str(), &mut entry.checked);
        }
    }
    bound_row(
        ui,
        tokens,
        t!("dialog.filter.value").as_ref(),
        &mut state.automation_value_enabled,
        |ui, tokens, enabled| {
            let mut hi = state.automation_value_hi;
            let w = 124.0;
            let r = controls::number_field_f32(
                ui,
                tokens,
                &mut hi,
                0.0..=1.0,
                0.01,
                3,
                w,
                "Value Hi",
                enabled,
            );
            if r.changed() {
                state.automation_value_hi = hi.clamp(0.0, 1.0);
            }
            let _ =
                typography::text_colored(ui, tokens, TypeStyle::Micro, tokens.palette.text_3, "~");
            let mut lo = state.automation_value_lo;
            let r = controls::number_field_f32(
                ui,
                tokens,
                &mut lo,
                0.0..=1.0,
                0.01,
                3,
                w,
                "Value Lo",
                enabled,
            );
            if r.changed() {
                state.automation_value_lo = lo.clamp(0.0, 1.0);
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use yinhe_types::{AutomationEvent, AutomationLane, SegmentShape};

    fn model_with_cc() -> YinModel {
        let mut track = yinhe_core::TrackData::new(0, 0);
        track.automation_lanes.push(AutomationLane {
            target: AutomationTarget::CC { controller: 1 },
            track: 0,
            events: vec![AutomationEvent {
                id: 0,
                tick: 0,
                value: 10.0,
                shape: SegmentShape::Step,
            }],
        });
        YinModel {
            conductor: Arc::new(yinhe_core::ConductorData {
                tempo: AutomationLane {
                    target: AutomationTarget::Tempo,
                    track: 0,
                    events: vec![AutomationEvent {
                        id: 0,
                        tick: 0,
                        value: 120.0,
                        shape: SegmentShape::Step,
                    }],
                },
                ..Default::default()
            }),
            tracks: vec![Arc::new(track)],
            ..Default::default()
        }
    }

    #[test]
    fn open_restores_existing_filter() {
        let model = model_with_cc();
        let mut selection = Selection::default();
        selection.add_rect_track(100, 500, 60, 70, 0, 0);
        selection.filter.key = Some((55, 65));
        selection.filter.velocity = Some((10, 20));
        selection.filter.gate = Some((30, 40));
        selection.filter.invert = true;
        selection.filter.automation_targets = Some(vec![AutomationTarget::CC { controller: 1 }]);

        let mut state = FilterDialogState::default();
        state.open(&selection, &model);

        assert!(state.key_enabled);
        assert_eq!((state.key_lo, state.key_hi), (55, 65));
        assert!(state.velocity_enabled);
        assert_eq!((state.velocity_lo, state.velocity_hi), (10, 20));
        assert!(state.gate_enabled);
        assert_eq!((state.gate_lo, state.gate_hi), (30, 40));
        assert!(state.invert);
        assert!(state.automation_enabled);
        assert_eq!(state.automation_targets.len(), 2, "Tempo + CC1");
        let cc = state
            .automation_targets
            .iter()
            .find(|e| matches!(e.target, AutomationTarget::CC { controller: 1 }))
            .unwrap();
        assert!(cc.checked);
        let tempo = state
            .automation_targets
            .iter()
            .find(|e| matches!(e.target, AutomationTarget::Tempo))
            .unwrap();
        assert!(!tempo.checked, "白名单只含 CC1");
    }

    #[test]
    fn build_filter_roundtrip() {
        let model = model_with_cc();
        let selection = Selection::default();
        let mut state = FilterDialogState::default();
        state.open(&selection, &model);
        state.key_enabled = true;
        state.key_lo = 80;
        state.key_hi = 40; // 反着填也应规范化为 (40, 80)
        state.velocity_enabled = true;
        state.velocity_lo = 90;
        state.velocity_hi = 10; // 反着填也应规范化为 (10, 90)
        state.gate_enabled = true;
        state.gate_lo = 5;
        state.gate_hi = 100;
        state.invert = true;
        state.automation_value_enabled = true;
        state.automation_value_lo = 5.0;
        state.automation_value_hi = 1.0;

        let f = state.build_filter();
        assert_eq!(f.key, Some((40, 80)));
        assert_eq!(f.velocity, Some((10, 90)));
        assert_eq!(f.gate, Some((5, 100)));
        assert!(f.invert);
        assert_eq!(f.automation_value, Some((1.0, 5.0)));
        assert!(f.automation_targets.is_none(), "未启用类型白名单");
    }

    #[test]
    fn disabled_bounds_are_none() {
        let model = model_with_cc();
        let selection = Selection::default();
        let mut state = FilterDialogState::default();
        state.open(&selection, &model);
        state.key_enabled = false;
        state.track_enabled = false;
        state.velocity_enabled = false;
        state.gate_enabled = false;

        let f = state.build_filter();
        assert!(f.key.is_none());
        assert!(f.track.is_none());
        assert!(f.velocity.is_none());
        assert!(f.gate.is_none());
    }

    #[test]
    fn filter_note_rows_fit_above_buttons() {
        egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(420., 600.))
            .build_ui(|ui| {
                let mut state = FilterDialogState::default();
                let height = filter_window_size(ui.ctx(), &state)[1];
                let available = height
                    - crate::theme::TITLE_BAR_H
                    - crate::chrome::dialog_buttons::btn_zone_h(ui.ctx())
                    - 24.;
                let start = ui.cursor().top();
                let tokens = Tokens::active(ui.ctx());
                show_note_section(ui, &tokens, &mut state, 1);
                assert!(ui.cursor().top() - start <= available);
            })
            .run();
    }

    #[test]
    fn filter_bounds_use_checkbox_semantics() {
        use egui_kittest::kittest::Queryable as _;
        let state = std::cell::RefCell::new(FilterDialogState::default());
        let mut harness = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(420., 520.))
            .build_ui(|ui| {
                let tokens = Tokens::active(ui.ctx());
                show_note_section(ui, &tokens, &mut state.borrow_mut(), 1);
            });
        harness.step();
        harness.step();
        let key = t!("dialog.filter.key");
        let resp = harness.get_by_role_and_label(egui::Role::CheckBox, key.as_ref());
        resp.click();
        harness.step();
        assert!(state.borrow().key_enabled, "勾选音高应纳入本次筛选");
    }

    #[test]
    fn filter_window_height_tracks_visible_rows() {
        egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(520., 720.))
            .build_ui(|ui| {
                let model = model_with_cc();
                let selection = Selection::default();
                let mut state = FilterDialogState::default();
                state.open(&selection, &model);
                // default: automation target exists but disabled checkboxes
                let base = filter_window_size(ui.ctx(), &state);
                assert!(base[1] < 460., "筛选窗口应收紧，实际 {}", base[1]);
                state.automation_enabled = true;
                let expanded = filter_window_size(ui.ctx(), &state);
                assert!(expanded[1] > base[1], "展开自动化目标后应增加高度");
            })
            .run();
    }

    #[test]
    fn filter_number_text_stays_inside_spin_button() {
        use egui_kittest::kittest::Queryable as _;
        let state = std::cell::RefCell::new(FilterDialogState {
            key_enabled: true,
            key_lo: 0,
            key_hi: 127,
            track_enabled: true,
            track_lo: 0,
            track_hi: 1,
            velocity_enabled: true,
            velocity_lo: 1,
            velocity_hi: 127,
            gate_enabled: true,
            gate_lo: 1,
            gate_hi: 100_000,
            ..Default::default()
        });
        let mut harness = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(440.0, 460.0))
            .build_ui(|ui| {
                let tokens = Tokens::active(ui.ctx());
                show_note_section(ui, &tokens, &mut state.borrow_mut(), 1);
            });
        harness.run();
        let tokens = Tokens::active(&harness.ctx);
        let spins: Vec<egui::Rect> = harness
            .query_all_by_role(egui::Role::SpinButton)
            .map(|node| node.rect())
            .collect();
        assert_eq!(spins.len(), 8, "四行范围各有两个数值框");
        let fields: Vec<egui::Rect> = harness
            .output()
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(r)
                    if r.fill == tokens.palette.surface_2 && r.rect.height() >= 18.0 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .collect();
        let btn_w = tokens.px(30.0);
        for spin in &spins {
            let field = fields
                .iter()
                .find(|f| f.contains(spin.center()))
                .unwrap_or_else(|| panic!("数值控件应位于数字框背景内：spin={spin:?}"));
            assert!(
                spin.min.x >= field.min.x + btn_w - 0.5 && spin.max.x <= field.max.x - btn_w + 0.5,
                "数值区侵入加减按钮：spin={spin:?} field={field:?}"
            );
        }
        let texts: Vec<egui::Rect> = harness
            .output()
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(t) if t.galley.text() == "100000" => {
                    let pos = t.pos;
                    Some(egui::Rect::from_min_size(pos, t.galley.size()))
                }
                _ => None,
            })
            .collect();
        assert!(!texts.is_empty(), "应绘制 gate 最大值 100000");
        for shape in texts {
            let owner = spins
                .iter()
                .find(|r| shape.center().y >= r.min.y - 1.0 && shape.center().y <= r.max.y + 1.0)
                .expect("数值文字应位于某个数值框所在行");
            assert!(
                shape.min.x >= owner.min.x - 0.5 && shape.max.x <= owner.max.x + 0.5,
                "数值 100000 超出数值区：text={shape:?} spin={owner:?}"
            );
        }
    }
    #[test]
    fn filter_window_fits_note_section_and_next_heading() {
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(480.0, 600.0))
            .build_ui(|ui| {
                let tokens = Tokens::active(ui.ctx());
                ui.spacing_mut().item_spacing.y = tokens.px(8.0);
                let mut state = FilterDialogState::default();
                let height = filter_window_size(ui.ctx(), &state)[1];
                let body_avail =
                    height - tokens.px(crate::theme::TITLE_BAR_H + 14.0) - tokens.px(66.0);
                let start = ui.cursor().top();
                show_note_section(ui, &tokens, &mut state, 1);
                let note_h = ui.cursor().top() - start;
                assert!(
                    body_avail + 0.5 >= note_h + tokens.px(6.0) + tokens.px(20.0),
                    "筛选窗首屏应完整显示反选行与下一个分组标题：body={body_avail} note={note_h}"
                );
            });
        h.run();
    }
}

#[cfg(test)]
mod layout_trial;
