//! 通道属性面板的「默认乐器 / 鼓通道」区块。
//!
//! 默认乐器是通道级配置：同一 MIDI 通道的所有音轨共享，MIDI PC 事件优先。
//! 三个分量对应 Bank Select + Program Change：`Bank MSB`(CC0) /
//! `Bank LSB`(CC32) / `Program`。「鼓通道」是独立通道模式开关。

use eframe::egui;
use egui_material_icons::icons::ICON_CLOSE;
use rust_i18n::t;

use yinhe_editor_core::document::Document;

use super::super::drum_ui::{self, DrumLocate};

/// Program 的 GM 名字（鼓通道走鼓组表）。越界返回 None。
#[cfg(test)]
pub(crate) fn program_name(is_drum: bool, program: u8) -> Option<&'static str> {
    if is_drum {
        yinhe_types::gm::drum_kit_name(program)
    } else {
        yinhe_types::gm::melodic_name(program)
    }
}

/// 显示默认乐器（Bank MSB / Bank LSB / Program）+ 默认鼓通道开关 + 当前映射。
/// 返回是否有改动（调用方据此通知音频引擎）。
pub(super) fn show(
    ui: &mut egui::Ui,
    doc: &mut Document,
    channel: u8,
    locate: &mut Option<DrumLocate>,
) -> bool {
    let current = doc
        .data
        .model
        .channel_instruments
        .get(channel as usize)
        .copied()
        .flatten();
    show_fields(ui, doc, channel, current, locate)
}

fn show_fields(
    ui: &mut egui::Ui,
    doc: &mut Document,
    channel: u8,
    current: Option<yinhe_core::ChannelInstrument>,
    locate: &mut Option<DrumLocate>,
) -> bool {
    let tick = doc.edit.cursor_tick.map(|t| t.max(0.0) as u32).unwrap_or(0);
    let view = doc.data.model.channel_drum_view(channel, tick);

    let mut follow_midi = current.is_none();
    let mut next = current.unwrap_or_default();
    let mut changed = false;
    let mut drum_action: Option<Option<bool>> = None;

    crate::right_panel::panel_ui::field_row(
        ui,
        t!("track.instrument_follow_midi").as_ref(),
        |ui| {
            if crate::ui_kit::compat::switch_compact(ui, &mut follow_midi).changed() {
                changed = true;
            }
        },
    );

    ui.add_enabled_ui(!follow_midi, |ui| {
        let tokens = crate::ui_kit::tokens::Tokens::active(ui.ctx());
        let catalog = crate::soundfont_presets::catalog_for_channel(ui.ctx(), channel);
        let mut selection = crate::widgets::pc_selector::PcSelection::from_channel(next);
        crate::right_panel::panel_ui::field_row(ui, t!("pc.preset_label").as_ref(), |ui| {
            if crate::widgets::pc_selector::show_pc_selector(
                ui,
                &tokens,
                &mut selection,
                &catalog,
                "channel_instrument_pc",
                false,
                true,
            )
            .changed
            {
                changed = true;
            }
        });
        if changed {
            next = selection.to_channel();
        }
    });

    let drum_before = drum_ui::default_switch(&view);
    let mut drum_state = drum_before;
    let tokens = crate::ui_kit::tokens::Tokens::active(ui.ctx());
    crate::right_panel::panel_ui::field_row(ui, t!("track.drum_channel").as_ref(), |ui| {
        ui.horizontal(|ui| {
            let label = t!("track.drum_channel").to_string();
            let resp = ui
                .push_id(("channel_drum_switch", channel), |ui| {
                    let resp =
                        crate::ui_kit::controls::switch(ui, &tokens, &mut drum_state, &label, true);
                    resp.on_hover_text(drum_ui::hover_text(&view))
                })
                .inner;
            if resp.secondary_clicked() && view.default_override.is_some() {
                drum_action = Some(None);
            }
            if view.default_override.is_some() {
                let label = t!("track.drum_default_clear").to_string();
                let clear = crate::ui_kit::controls::icon_button_sized(
                    ui, &tokens, ICON_CLOSE, &label, false, true, 18.0,
                );
                crate::widgets::hint::hover(ui.ctx(), &clear, &label);
                if clear.clicked() {
                    drum_action = Some(None);
                }
            }
        });
    });
    if drum_state != drum_before {
        drum_action = Some(Some(drum_state));
    }

    // 当前有效设备映射（只读）：与默认开关并列，点击 SysEx 来源可定位事件。
    crate::right_panel::panel_ui::field_row(ui, t!("track.drum_current").as_ref(), |ui| {
        let text = drum_ui::current_text(&view);
        let locatable = drum_ui::locate_of(&view);
        let resp = if locatable.is_some() {
            ui.add(egui::Label::new(text).sense(egui::Sense::click()))
        } else {
            ui.label(text)
        };
        let tip = drum_ui::hover_text(&view);
        crate::widgets::hint::hover(ui.ctx(), &resp, &tip);
        if resp.clicked()
            && let Some(loc) = locatable
        {
            *locate = Some(loc);
        }
    });

    if let Some(value) = drum_action {
        let before = doc.capture_snapshot();
        if let Some(action) = doc.set_channel_drum_default(channel, value) {
            doc.push_undo(action, t!("undo.edit_track_info").as_ref(), before);
            return true;
        }
    }

    if !changed {
        return false;
    }
    let after = if follow_midi { None } else { Some(next) };
    if after == current {
        return false;
    }
    let before = doc.capture_snapshot();
    if let Some(action) = doc.set_channel_instrument(channel, after) {
        doc.push_undo(action, t!("undo.edit_track_info").as_ref(), before);
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn program_name_uses_kind_specific_tables() {
        assert_eq!(program_name(false, 0), Some("Acoustic Grand Piano"));
        assert!(program_name(true, 0).is_some());
        assert_eq!(program_name(false, 200), None);
        assert_eq!(program_name(true, 200), None);
    }
}
