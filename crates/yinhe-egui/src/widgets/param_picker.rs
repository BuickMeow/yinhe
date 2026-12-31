//! 共享 MIDI 参数选择器（CC / RPN / NRPN）。
//!
//! AM 目标下拉与「添加自动化」弹窗共用同一套状态、编号解析、中英文检索、
//! 十进制 / MSB:LSB 双向输入、错误提示与键盘确认/取消；未知参数按需构造，
//! Null 与设备保留值显示为不可创建。

use eframe::egui;
use rust_i18n::t;
use yinhe_types::{
    AutomationTarget, ParamClass, ParamInfo, ParamKind, ParamSearchResult, ParamUnit,
    parse_param_number, search_params, split_msb_lsb,
};

use crate::ui_kit::components;
use crate::ui_kit::controls;
use crate::ui_kit::tokens::Tokens;

/// 选择器状态（挂在弹窗状态或 egui 临时内存中，跨帧保留）。
#[derive(Clone, Debug)]
pub(crate) struct ParamPickerState {
    pub kind: ParamKind,
    pub query: String,
    pub selected: Option<AutomationTarget>,
    /// 当前已有 lane / 参数的 target，用于打开时定位并标记「当前」。
    pub current: Option<AutomationTarget>,
    /// 上一帧本选择器检索框的 egui Id（用于只在焦点属于本选择器时消费键盘）。
    search_id: Option<egui::Id>,
}

impl Default for ParamPickerState {
    fn default() -> Self {
        Self {
            kind: ParamKind::Cc,
            query: String::new(),
            // 保持既有「自定义 CC」默认值 CC0，不改变添加按钮的默认语义。
            selected: AutomationTarget::from_midi_param(ParamKind::Cc, 0),
            current: None,
            search_id: None,
        }
    }
}

/// 选择器返回动作。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ParamPickerAction {
    None,
    /// 选中项变化（未确认）。
    Selected(AutomationTarget),
    /// 确认创建/切换（Enter、双击或点击即确认模式）。
    Confirmed(AutomationTarget),
    /// Esc 取消。
    Cancelled,
}

impl ParamPickerState {
    /// 以已有 target 定位：设置类别并高亮当前项；不改写目标本身。
    pub fn locate(&mut self, target: Option<&AutomationTarget>) {
        self.current = target.cloned();
        self.query.clear();
        self.selected = target.and_then(|t| {
            let (kind, number) = t.midi_param()?;
            self.kind = kind;
            AutomationTarget::from_midi_param(kind, number)
        });
    }

    /// 切换参数类别：清空输入和选中项，避免 CC 编号/值串到 RPN/NRPN。
    pub fn switch_kind(&mut self, kind: ParamKind) {
        if self.kind != kind {
            self.kind = kind;
            self.query.clear();
            self.selected = None;
        }
    }

    /// 当前查询对应的解析错误（仅数值类输入显示越界/格式提示）。
    pub fn search(&self) -> ParamSearchResult {
        search_params(self.kind, &self.query)
    }

    /// 当前可确认的目标：已选项优先，其次非空查询的解析/首条匹配。
    ///
    /// 目标不明（空查询且无选项）或 Null/保留值时返回 None，调用方不得写入。
    pub fn resolved_target(&self) -> Option<AutomationTarget> {
        if let Some(selected) = &self.selected
            && let Some((kind, number)) = selected.midi_param()
            && kind == self.kind
            && let Some(valid) = AutomationTarget::from_midi_param(kind, number)
        {
            return Some(valid);
        }
        if self.query.trim().is_empty() {
            return None;
        }
        if let Ok(number) = parse_param_number(self.kind, &self.query) {
            return AutomationTarget::from_midi_param(self.kind, number);
        }
        let result = self.search();
        result
            .candidates
            .iter()
            .find(|info| info.class.creatable())
            .and_then(|info| AutomationTarget::from_midi_param(self.kind, info.number))
    }
}

/// 渲染配置。
#[derive(Clone, Copy, Debug)]
pub(crate) struct ParamPickerConfig<'a> {
    pub id_salt: &'a str,
    pub max_list_height: f32,
    /// 点击结果行即确认（AM 下拉）；弹窗模式仅选中，需 Add/Enter 确认。
    pub click_confirms: bool,
    pub enabled: bool,
}

/// 渲染统一参数选择器。
pub(crate) fn show_param_picker(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    state: &mut ParamPickerState,
    cfg: ParamPickerConfig<'_>,
) -> ParamPickerAction {
    let mut action = ParamPickerAction::None;
    let enabled = cfg.enabled;
    // 输入框可能先消费 Enter（失焦确认）；在渲染正文前读取键盘动作。
    // 仅在焦点不在其他输入控件（如设备搜索框）或属于本选择器时消费。
    let focus_ok = enabled
        && ui.ctx().memory(|m| {
            m.focused()
                .is_none_or(|focused| state.search_id == Some(focused))
        });
    let (enter_pressed, esc_pressed) = if focus_ok {
        ui.input_mut(|i| {
            let enter = i.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
            let esc = i.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
            (enter, esc)
        })
    } else {
        (false, false)
    };
    ui.add_enabled_ui(enabled, |ui| {
        ui.spacing_mut().item_spacing.y = tokens.px(6.0);
        let row_h = tokens.px(26.0);
        let font = crate::scaling::scaled_font(ui.ctx(), crate::theme::BODY_FONT);

        // 类别切换（CC / RPN / NRPN）。
        let labels = ["CC", "RPN", "NRPN"];
        let active_idx = ParamKind::ALL
            .iter()
            .position(|k| *k == state.kind)
            .unwrap_or(0);
        let seg_id = format!("{}_kind", cfg.id_salt);
        if let Some(clicked) = crate::widgets::segmented::segmented(
            ui,
            &labels,
            Some(active_idx),
            tokens.px(42.0),
            row_h,
            font,
            &seg_id,
        ) && let Some(kind) = ParamKind::ALL.get(clicked)
        {
            state.switch_kind(*kind);
        }

        // 编号 / MSB:LSB / 中英文名称检索。
        let search_resp = controls::search_field(
            ui,
            tokens,
            &mut state.query,
            ui.available_width(),
            t!("hint.param.search").as_ref(),
            format!("{}_query", cfg.id_salt),
            enabled,
        );
        if search_resp.changed() {
            // 输入改变后旧选中不再代表查询结果，交给解析/首条匹配。
            state.selected = None;
        }
        state.search_id = Some(search_resp.id);

        let result = state.search();
        if let Some(err) = &result.error {
            let message = match err {
                yinhe_types::ParamNumberError::OutOfRange { max } => {
                    t!("automation.param_out_of_range", max = max).to_string()
                }
                yinhe_types::ParamNumberError::ComponentOutOfRange => {
                    t!("automation.param_component_range").to_string()
                }
                yinhe_types::ParamNumberError::WrongKind { expected, found } => t!(
                    "automation.param_wrong_kind",
                    expected = expected.label(),
                    found = *found
                )
                .to_string(),
                _ => t!("automation.param_invalid").to_string(),
            };
            ui.label(
                egui::RichText::new(message)
                    .size(font)
                    .color(tokens.palette.danger_text),
            );
        }

        let mut candidates = result.candidates;
        // 空查询时把当前已有但不在已知表中的目标（如未知 RPN/NRPN）放到列表顶部。
        if state.query.trim().is_empty()
            && let Some(current) = &state.current
            && let Some((kind, number)) = current.midi_param()
            && kind == state.kind
            && let Some(info) = yinhe_types::param_info(kind, number)
            && !candidates.iter().any(|c| c.number == info.number)
        {
            candidates.insert(0, info);
        }

        let row_h = tokens.px(28.0);
        let gap = tokens.px(4.0);
        if candidates.is_empty() && result.error.is_none() {
            ui.add_space(tokens.px(4.0));
            crate::widgets::hint::empty_hint(ui, t!("automation.param_no_match").as_ref());
        } else if !candidates.is_empty() {
            let list_h = cfg
                .max_list_height
                .min((row_h + gap) * candidates.len() as f32)
                .max(row_h);
            egui::ScrollArea::vertical()
                .id_salt(format!("{}_list", cfg.id_salt))
                .auto_shrink([false, true])
                .max_height(list_h)
                .show_rows(ui, row_h + gap, candidates.len(), |ui, range| {
                    ui.spacing_mut().item_spacing.y = gap;
                    for idx in range {
                        let Some(info) = candidates.get(idx).copied() else {
                            continue;
                        };
                        let target = AutomationTarget::from_midi_param(state.kind, info.number);
                        let selected = target.is_some() && state.selected == target;
                        let is_current = state
                            .current
                            .as_ref()
                            .is_some_and(|cur| cur.midi_param() == Some((state.kind, info.number)));
                        let label = candidate_label(&info, target.is_some());
                        let mut right = candidate_right(&info, is_current);
                        if target.is_none() {
                            right = t!("automation.param_not_creatable").to_string();
                        }
                        let row = components::list_row_sized(
                            ui,
                            tokens,
                            &label,
                            &right,
                            selected,
                            enabled && target.is_some(),
                            row_h,
                        );
                        let Some(target) = target else {
                            continue;
                        };
                        if row.clicked() {
                            state.selected = Some(target.clone());
                            action = if cfg.click_confirms || row.double_clicked() {
                                ParamPickerAction::Confirmed(target)
                            } else {
                                ParamPickerAction::Selected(target)
                            };
                        } else if row.double_clicked() {
                            state.selected = Some(target.clone());
                            action = ParamPickerAction::Confirmed(target);
                        }
                    }
                });
        }
    });

    if action == ParamPickerAction::None {
        if esc_pressed {
            return ParamPickerAction::Cancelled;
        }
        if enter_pressed && let Some(target) = state.resolved_target() {
            return ParamPickerAction::Confirmed(target);
        }
    }
    action
}

fn is_zh_locale() -> bool {
    rust_i18n::locale().starts_with("zh")
}

/// 候选行名称：按当前语言显示已知名称；未定义/通道模式等显示类别说明。
pub(crate) fn candidate_label(info: &ParamInfo, creatable: bool) -> String {
    let localized = if is_zh_locale() && !info.name_zh.is_empty() {
        info.name_zh
    } else {
        info.name_en
    };
    let name = if !localized.is_empty() {
        localized.to_string()
    } else {
        match info.class {
            ParamClass::ChannelMode => t!("automation.param_channel_mode").to_string(),
            ParamClass::DeviceReserved => t!("automation.param_not_creatable").to_string(),
            ParamClass::Null => t!("automation.param_not_creatable").to_string(),
            ParamClass::Undefined => t!("automation.param_undefined").to_string(),
            ParamClass::Standard => String::new(),
        }
    };
    let mut text = if name.is_empty() {
        format!("{} {:03}", info.kind.label(), info.number)
    } else {
        format!("{} {:03} {}", info.kind.label(), info.number, name)
    };
    if matches!(info.kind, ParamKind::Rpn | ParamKind::Nrpn) && info.number >= 128 && creatable {
        let (msb, lsb) = split_msb_lsb(info.number);
        text.push_str(&format!(
            " ({})",
            t!("automation.param_msb_lsb", msb = msb, lsb = lsb)
        ));
    }
    text
}

/// 候选行右侧：当前标记 + 编号进制/位宽（RPN/NRPN 显示 MSB:LSB）。
fn candidate_right(info: &ParamInfo, is_current: bool) -> String {
    let detail = if matches!(info.kind, ParamKind::Rpn | ParamKind::Nrpn) && info.value_bits > 0 {
        let (msb, lsb) = split_msb_lsb(info.number);
        format!("{msb}:{lsb} · {}b", info.value_bits)
    } else if info.value_bits > 0 {
        format!("{}b", info.value_bits)
    } else {
        String::new()
    };
    let current = if is_current {
        t!("automation.param_current").to_string()
    } else {
        String::new()
    };
    match (current.is_empty(), detail.is_empty()) {
        (false, false) => format!("{current} · {detail}"),
        (false, true) => current,
        (true, false) => detail,
        (true, true) => String::new(),
    }
}

/// 便于数量显示/测试：值域单位仅用于元数据说明，不参与选择逻辑。
#[allow(dead_code)]
pub(crate) fn param_unit_is_time(info: &ParamInfo) -> bool {
    info.unit == ParamUnit::TimeReference
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_state_parses_creates_and_rejects_null_and_out_of_range() {
        let mut state = ParamPickerState::default();
        assert_eq!(
            state.resolved_target(),
            Some(AutomationTarget::CC { controller: 0 })
        );
        state.query = "16383".into();
        state.kind = ParamKind::Rpn;
        assert!(state.search().candidates[0].class == ParamClass::Null);
        assert_eq!(state.resolved_target(), None, "RPN Null 不得成为参数");

        state.kind = ParamKind::Rpn;
        state.query = "16384".into();
        assert!(state.search().error.is_some());
        assert_eq!(state.resolved_target(), None);

        state.query = "1:32".into();
        assert_eq!(
            state.resolved_target(),
            Some(AutomationTarget::Rpn { parameter: 160 })
        );
        state.query = "12345".into();
        assert_eq!(
            state.resolved_target(),
            Some(AutomationTarget::Rpn { parameter: 12_345 })
        );
    }

    #[test]
    fn switching_kind_clears_number_and_selection_without_carrying_value() {
        let mut state = ParamPickerState {
            query: "7".into(),
            selected: Some(AutomationTarget::CC { controller: 7 }),
            ..Default::default()
        };
        state.switch_kind(ParamKind::Rpn);
        assert_eq!(state.kind, ParamKind::Rpn);
        assert!(state.query.is_empty());
        assert_eq!(state.selected, None);
        assert_eq!(state.resolved_target(), None);

        // 相同编号在不同类别是独立目标。
        let cc7 = AutomationTarget::CC { controller: 7 };
        let rpn7 = AutomationTarget::Rpn { parameter: 7 };
        let nrpn7 = AutomationTarget::Nrpn { parameter: 7 };
        assert_ne!(cc7, rpn7);
        assert_ne!(rpn7, nrpn7);
        assert_ne!(cc7, nrpn7);
    }

    #[test]
    fn locate_existing_unknown_target_keeps_number_and_marks_current() {
        let existing = AutomationTarget::Nrpn { parameter: 12_345 };
        let mut state = ParamPickerState::default();
        state.locate(Some(&existing));
        assert_eq!(state.kind, ParamKind::Nrpn);
        assert_eq!(state.selected, Some(existing.clone()));
        assert_eq!(state.current, Some(existing.clone()));
        assert_eq!(state.resolved_target(), Some(existing));
        let info = yinhe_types::param_info(ParamKind::Nrpn, 12_345).unwrap();
        assert_eq!(info.class, ParamClass::Undefined);
        assert!(candidate_label(&info, true).contains("12345"));
    }

    #[test]
    fn widget_keyboard_confirm_cancel_and_disabled_states() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable as _;
        struct H {
            state: ParamPickerState,
            action: ParamPickerAction,
            enabled: bool,
        }
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(460.0, 460.0))
            .build_ui_state(
                |ui, st: &mut H| {
                    let tokens = Tokens::active(ui.ctx());
                    let next = show_param_picker(
                        ui,
                        &tokens,
                        &mut st.state,
                        ParamPickerConfig {
                            id_salt: "unit_picker",
                            max_list_height: 200.0,
                            click_confirms: false,
                            enabled: st.enabled,
                        },
                    );
                    if next != ParamPickerAction::None {
                        st.action = next;
                    }
                },
                H {
                    state: ParamPickerState {
                        selected: None,
                        ..Default::default()
                    },
                    action: ParamPickerAction::None,
                    enabled: true,
                },
            );
        h.run();
        h.get_by_role_and_label(egui::Role::Button, "RPN").click();
        h.step();
        assert_eq!(h.state().state.kind, ParamKind::Rpn);
        let input = h.get_by_role(egui::Role::TextInput);
        input.click();
        h.step();
        h.event(egui::Event::Text("1:32".into()));
        h.step();
        h.key_press(egui::Key::Enter);
        h.step();
        assert_eq!(
            h.state().action,
            ParamPickerAction::Confirmed(AutomationTarget::Rpn { parameter: 160 })
        );
        // 越界输入不确认。
        h.state_mut().state.query = "16384".into();
        h.state_mut().action = ParamPickerAction::None;
        h.step();
        h.key_press(egui::Key::Enter);
        h.step();
        assert_eq!(h.state().action, ParamPickerAction::None);
        assert!(h.state().state.search().error.is_some());
        // Null 不确认。
        h.state_mut().state.query = "16383".into();
        h.step();
        h.key_press(egui::Key::Enter);
        h.step();
        assert_eq!(h.state().action, ParamPickerAction::None);
        // Esc 取消。
        h.key_press(egui::Key::Escape);
        h.step();
        assert_eq!(h.state().action, ParamPickerAction::Cancelled);
        // 禁用状态不接受键盘确认。
        h.state_mut().enabled = false;
        h.state_mut().state = ParamPickerState::default();
        h.state_mut().action = ParamPickerAction::None;
        h.step();
        h.key_press(egui::Key::Enter);
        h.step();
        assert_eq!(h.state().action, ParamPickerAction::None);
    }

    #[test]
    fn search_shows_known_names_and_unknown_creation_candidate() {
        let mut state = ParamPickerState {
            query: "音量".into(),
            ..Default::default()
        };
        let result = state.search();
        assert!(result.candidates.iter().any(|p| p.number == 7));
        state.switch_kind(ParamKind::Nrpn);
        state.query = "Filter Cutoff".into();
        let result = state.search();
        assert!(result.candidates.iter().any(|p| p.number == 160));
        state.query = "1:32".into();
        assert_eq!(
            state.resolved_target(),
            Some(AutomationTarget::Nrpn { parameter: 160 })
        );
    }
}
