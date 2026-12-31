//! 共享 Yinhe PC 选择器（通道默认乐器 / 时间线 PC 编辑共用）。
//!
//! 一个共同的值模型覆盖 Bank MSB、Bank LSB、Program（可选缺省 Bank 以区分
//! `0xFF` 与显式 0）、鼓组模式；提供音色速查弹层（名称/编号搜索，已加载音源
//! 预设优先，GM 参考明确标识）与原始数字直接输入。组件只读预设目录快照，
//! 不扫描音色文件。

use eframe::egui;
use egui_material_icons::icons::ICON_CLOSE;
use rust_i18n::t;

use yinhe_core::ChannelInstrument;
use yinhe_types::PcEvent;

use crate::soundfont_presets::{PresetCatalog, PresetEntry};
use crate::ui_kit::components;
use crate::ui_kit::controls;
use crate::ui_kit::tokens::Tokens;

/// 选择器的统一值（ChannelInstrument 与 PcEvent 双向转换）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PcSelection {
    pub bank_msb: Option<u8>,
    pub bank_lsb: Option<u8>,
    pub program: u8,
    pub is_drum: bool,
}

impl Default for PcSelection {
    fn default() -> Self {
        Self {
            bank_msb: Some(0),
            bank_lsb: Some(0),
            program: 0,
            is_drum: false,
        }
    }
}

impl PcSelection {
    pub(crate) fn from_channel(inst: ChannelInstrument) -> Self {
        Self {
            bank_msb: Some(inst.bank_msb),
            bank_lsb: Some(inst.bank_lsb),
            program: inst.program,
            is_drum: inst.is_drum,
        }
    }

    pub(crate) fn to_channel(self) -> ChannelInstrument {
        ChannelInstrument {
            bank_msb: self.bank_msb.unwrap_or(0),
            bank_lsb: self.bank_lsb.unwrap_or(0),
            program: self.program,
            is_drum: self.is_drum,
        }
    }

    pub(crate) fn from_event(event: &PcEvent) -> Self {
        Self {
            bank_msb: (event.bank_msb != 0xFF).then_some(event.bank_msb),
            bank_lsb: (event.bank_lsb != 0xFF).then_some(event.bank_lsb),
            program: event.program,
            is_drum: false,
        }
    }

    /// 事件导出：缺省 Bank 保持 `0xFF`，不凭空补零；鼓组模式不附加真实 Bank。
    pub(crate) fn to_event(self, tick: u32) -> PcEvent {
        if self.is_drum {
            PcEvent {
                tick,
                program: self.program,
                bank_msb: 0xFF,
                bank_lsb: 0xFF,
            }
        } else {
            PcEvent {
                tick,
                program: self.program,
                bank_msb: self.bank_msb.unwrap_or(0xFF),
                bank_lsb: self.bank_lsb.unwrap_or(0xFF),
            }
        }
    }

    pub(crate) fn apply_entry(&mut self, entry: &PresetEntry) {
        self.is_drum = entry.is_drum;
        self.program = entry.program;
        self.bank_msb = Some(entry.bank_msb);
        self.bank_lsb = Some(entry.bank_lsb);
    }

    fn matches_entry(&self, entry: &PresetEntry) -> bool {
        if self.is_drum != entry.is_drum || self.program != entry.program {
            return false;
        }
        if self.is_drum {
            // 鼓组预设只由鼓组模式/音色编号匹配；缺省 Bank 仍可识别。
            self.bank_msb.is_none_or(|b| b == entry.bank_msb)
                && self.bank_lsb.is_none_or(|b| b == entry.bank_lsb)
        } else {
            self.bank_msb == Some(entry.bank_msb) && self.bank_lsb == Some(entry.bank_lsb)
        }
    }

    /// 当前值在目录中的匹配（优先实际加载的音源预设，其次 GM 参考）。
    fn current_entry<'a>(&self, catalog: &'a PresetCatalog) -> Option<&'a PresetEntry> {
        catalog
            .entries
            .iter()
            .find(|e| !e.is_reference && self.matches_entry(e))
            .or_else(|| catalog.entries.iter().find(|e| self.matches_entry(e)))
    }

    /// 当前值显示文案：匹配预设名称/来源，否则保留原始数字。
    pub(crate) fn display_label(&self, catalog: &PresetCatalog) -> String {
        if let Some(entry) = self.current_entry(catalog) {
            let source = if entry.is_reference {
                t!("pc.reference").to_string()
            } else {
                entry.source.clone()
            };
            return format!("{} · {}", entry.name, source);
        }
        if catalog.loading {
            return t!("pc.loading").to_string();
        }
        let bank = match (self.bank_msb, self.bank_lsb) {
            (Some(msb), Some(lsb)) => format!("{msb}:{lsb}"),
            (Some(msb), None) => format!("{msb}:–"),
            (None, Some(lsb)) => format!("–:{lsb}"),
            (None, None) => t!("pc.unspecified").to_string(),
        };
        format!(
            "{} · Bank {} · Program {}",
            t!("pc.unmatched"),
            bank,
            self.program
        )
    }
}

/// 选择器输出。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PcSelectorOutput {
    pub changed: bool,
}

/// 弹出内容：直接数值输入 + 音色预设 / GM 参考速查列表。
fn popup_contents(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    selection: &mut PcSelection,
    catalog: &PresetCatalog,
    id_salt: &str,
    allow_unspecified_bank: bool,
) -> bool {
    let mut changed = false;
    changed |= show_direct_inputs(
        ui,
        tokens,
        selection,
        allow_unspecified_bank,
        &format!("{id_salt}_popup"),
        true,
    );
    ui.add_space(tokens.px(4.0));
    let query_key = ui.make_persistent_id((id_salt, "pc_query"));
    let enter = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    let mut query = ui
        .data(|d| d.get_temp::<String>(query_key))
        .unwrap_or_default();
    let _search = controls::search_field(
        ui,
        tokens,
        &mut query,
        ui.available_width(),
        t!("pc.hint.search").as_ref(),
        (id_salt, "pc_search"),
        true,
    );
    ui.data_mut(|d| d.insert_temp(query_key, query.clone()));
    let results = catalog.matching(&query);
    if results.is_empty() {
        crate::widgets::hint::empty_hint(ui, t!("pc.no_match").as_ref());
        return changed;
    }
    if enter {
        let entry = &catalog.entries[results[0]];
        selection.apply_entry(entry);
        changed = true;
        ui.close();
        return changed;
    }
    let row_h = tokens.px(28.0);
    let gap = tokens.px(4.0);
    let max_rows = 8usize;
    let list_h = (row_h + gap) * (results.len().min(max_rows) as f32);
    egui::ScrollArea::vertical()
        .id_salt((id_salt, "pc_results"))
        .auto_shrink([false, true])
        .max_height(list_h.max(row_h))
        .show_rows(ui, row_h + gap, results.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = gap;
            for pos in range {
                let Some(&idx) = results.get(pos) else {
                    continue;
                };
                let entry = &catalog.entries[idx];
                let selected = selection.matches_entry(entry);
                let right = format!(
                    "B{}:{} · P{} (目录 {})",
                    entry.bank_msb, entry.bank_lsb, entry.program, entry.catalog_program
                );
                let name = if entry.is_reference {
                    format!("{} · {}", entry.name, t!("pc.reference"))
                } else if entry.is_drum {
                    format!("{} · {}", entry.name, t!("pc.kind_drum"))
                } else {
                    entry.name.clone()
                };
                let row =
                    components::list_row_sized(ui, tokens, &name, &right, selected, true, row_h);
                if row.clicked() {
                    selection.apply_entry(entry);
                    changed = true;
                    ui.close();
                }
            }
        });
    changed
}

/// 共享 Yinhe PC 选择器：单个组合按钮，弹层内同时提供音色速查（名称/编号）
/// 与 Bank MSB / Bank LSB / Program 直接数值输入。
pub(crate) fn show_pc_selector(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    selection: &mut PcSelection,
    catalog: &PresetCatalog,
    id_salt: &str,
    allow_unspecified_bank: bool,
    enabled: bool,
) -> PcSelectorOutput {
    let label = selection.display_label(catalog);
    let width = ui.available_width().max(1.0);
    let resp = controls::combo_button(ui, tokens, &label, width, id_salt, enabled);
    if !enabled {
        return PcSelectorOutput::default();
    }
    let mut changed = false;
    let popup_w = tokens.px(320.0).max(width);
    let viewport_h = ui.ctx().content_rect().height();
    let max_h = (viewport_h - tokens.px(64.0)).clamp(tokens.px(140.0), tokens.px(380.0));
    let _ = egui::Popup::from_toggle_button_response(&resp)
        .align(egui::RectAlign::BOTTOM_START)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .width(crate::ui_kit::popup::clamp_width(ui.ctx(), popup_w))
        .show(|ui| {
            crate::ui_kit::popup::fit_width(ui, popup_w);
            egui::ScrollArea::vertical()
                .id_salt((id_salt, "pc_popup_scroll"))
                .auto_shrink([false, true])
                .max_height(max_h)
                .show(ui, |ui| {
                    changed |= popup_contents(
                        ui,
                        tokens,
                        selection,
                        catalog,
                        id_salt,
                        allow_unspecified_bank,
                    );
                });
        });
    PcSelectorOutput { changed }
}

/// 直接数值输入（Bank MSB / Bank LSB / Program）。
///
/// `allow_unspecified_bank` 为真时 Bank 字段区分「未指定」(None) 与显式 0；
/// 通道默认乐器始终有具体 Bank（None 视为 0，不悄悄丢弃字段）。
pub(crate) fn show_direct_inputs(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    selection: &mut PcSelection,
    allow_unspecified_bank: bool,
    id_salt: &str,
    enabled: bool,
) -> bool {
    let mut changed = false;
    ui.add_enabled_ui(enabled, |ui| {
        changed |= optional_bank_row(
            ui,
            tokens,
            t!("track.bank_msb").as_ref(),
            &mut selection.bank_msb,
            allow_unspecified_bank,
            (id_salt, "msb"),
        );
        changed |= optional_bank_row(
            ui,
            tokens,
            t!("track.bank_lsb").as_ref(),
            &mut selection.bank_lsb,
            allow_unspecified_bank,
            (id_salt, "lsb"),
        );
        crate::right_panel::panel_ui::field_row(ui, t!("track.program_label").as_ref(), |ui| {
            let mut value = i32::from(selection.program);
            let w = ui.available_width().max(1.0);
            let resp =
                controls::number_field(ui, tokens, &mut value, 0..=127, 1, w, "Program", true);
            if resp.changed() {
                let new = value.clamp(0, 127) as u8;
                if new != selection.program {
                    selection.program = new;
                    changed = true;
                }
            }
        });
    });
    changed
}

fn optional_bank_row(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    title: &str,
    value: &mut Option<u8>,
    allow_unspecified: bool,
    id_salt: impl std::hash::Hash + std::fmt::Debug + Copy,
) -> bool {
    let mut changed = false;
    crate::right_panel::panel_ui::field_row(ui, title, |ui| {
        if !allow_unspecified {
            let mut v = i32::from(value.unwrap_or(0));
            let w = ui.available_width().max(1.0);
            let resp = controls::number_field(ui, tokens, &mut v, 0..=127, 1, w, title, true);
            if resp.changed() {
                let clamped = v.clamp(0, 127) as u8;
                if *value != Some(clamped) {
                    *value = Some(clamped);
                    changed = true;
                }
            }
            return;
        }
        match value {
            None => {
                let label = t!("pc.unspecified");
                if controls::button(
                    ui,
                    tokens,
                    label.as_ref(),
                    controls::ButtonKind::Ghost,
                    true,
                )
                .clicked()
                {
                    *value = Some(0);
                    changed = true;
                }
            }
            Some(cur) => {
                let w = (ui.available_width() - tokens.px(22.0)).max(tokens.px(24.0));
                let mut v = i32::from(*cur);
                let resp = controls::number_field(ui, tokens, &mut v, 0..=127, 1, w, title, true);
                if resp.changed() {
                    let clamped = v.clamp(0, 127) as u8;
                    if *cur != clamped {
                        *value = Some(clamped);
                        changed = true;
                    }
                }
                let clear = crate::widgets::hover::hover_button_sized(
                    ui,
                    ICON_CLOSE.codepoint,
                    egui::FontId::new(crate::theme::ICON_FONT, ICON_CLOSE.font_family()),
                    egui::vec2(tokens.px(18.0), tokens.px(18.0)),
                    tokens.palette.text_3,
                    false,
                    t!("pc.clear_bank").as_ref(),
                );
                if clear.clicked() {
                    *value = None;
                    changed = true;
                }
                crate::widgets::hint::hover(ui.ctx(), &clear, t!("pc.clear_bank").as_ref());
            }
        }
    });
    let _ = id_salt;
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_roundtrip_distinguishes_absent_and_explicit_zero_banks() {
        for event in [
            PcEvent {
                tick: 7,
                program: 5,
                bank_msb: 0xFF,
                bank_lsb: 0xFF,
            },
            PcEvent {
                tick: 7,
                program: 5,
                bank_msb: 0,
                bank_lsb: 0xFF,
            },
            PcEvent {
                tick: 7,
                program: 5,
                bank_msb: 0xFF,
                bank_lsb: 3,
            },
            PcEvent {
                tick: 7,
                program: 5,
                bank_msb: 8,
                bank_lsb: 2,
            },
        ] {
            let sel = PcSelection::from_event(&event);
            assert_eq!(sel.to_event(7), event, "缺省/显式零/继承必须无损往返");
        }
    }

    #[test]
    fn applying_loaded_preset_sets_bank_program_and_drum_mode() {
        let catalog = PresetCatalog::build_from_paths(&[]);
        let mut sel = PcSelection::default();
        let entry = catalog
            .entries
            .iter()
            .find(|e| !e.is_drum && e.program == 0)
            .unwrap();
        sel.apply_entry(entry);
        assert_eq!(sel.program, 0);
        assert_eq!(sel.bank_msb, Some(entry.bank_msb));
        let drum = catalog
            .entries
            .iter()
            .find(|e| e.is_drum && e.program == 0)
            .unwrap();
        sel.apply_entry(drum);
        assert!(sel.is_drum);
        assert_eq!(sel.program, 0);
    }

    #[test]
    fn shared_selector_searches_by_name_and_enters_preset() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable as _;
        struct H {
            sel: PcSelection,
            catalog: PresetCatalog,
        }
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(520.0, 420.0))
            .build_ui_state(
                |ui, st: &mut H| {
                    let tokens = Tokens::active(ui.ctx());
                    let _ = show_pc_selector(
                        ui,
                        &tokens,
                        &mut st.sel,
                        &st.catalog,
                        "unit_pc",
                        false,
                        true,
                    );
                },
                H {
                    sel: PcSelection::default(),
                    catalog: PresetCatalog::gm_reference(),
                },
            );
        h.run();
        let combo = h.get_by_role(egui::Role::ComboBox);
        combo.click();
        h.step();
        h.step();
        let input = h.get_by_role(egui::Role::TextInput);
        input.click();
        h.step();
        h.event(egui::Event::Text("cello".into()));
        h.step();
        h.key_press(egui::Key::Enter);
        h.step();
        h.step();
        assert_eq!(h.state().sel.program, 42, "GM 参考按名称搜索到 Cello");
        assert!(!h.state().sel.is_drum);
        // 编号搜索（1 基目录 43 / 0 基消息 42）与直接输入仍可用。
        let combo = h.get_by_role(egui::Role::ComboBox);
        combo.click();
        h.step();
        h.step();
        let input = h.get_by_role(egui::Role::TextInput);
        input.click();
        h.step();
        h.event(egui::Event::Text("43".into()));
        h.step();
        h.key_press(egui::Key::Enter);
        h.step();
        h.step();
        assert_eq!(h.state().sel.program, 42, "目录 43 对应消息 42");
    }
}
