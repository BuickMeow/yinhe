//! 通道属性面板（MIX 右侧栏）。
//!
//! 与「音轨属性」的分工：
//! - 音轨属性：名称 / 端口 / 轨道→通道路由 / 颜色；
//! - 通道属性：通道级乐器、音量/声像、M/S、主输出、发送、插入。
//!
//! 通道由 `InfoContent::Channel` 显式指定；未指定时从选中轨推导（多选跨
//! 多个通道则不显示，避免随机取一条轨道造成误导）。

use eframe::egui;
use egui_material_icons::icons::ICON_SPEAKER;
use rust_i18n::t;

use yinhe_editor_core::document::Document;
use yinhe_editor_core::profile::{Cap, Profile};
use yinhe_mixer::StripParams;
use yinhe_types::{ChannelId, ChannelSource, RackId, RackOutputMode};

use crate::right_panel::panel_ui::{field_row, group_header, inspector_head, row_card, value_row};

mod instrument;

/// 通道面板本帧改动。
#[derive(Default)]
pub(crate) struct ChannelInfoOut {
    /// 通道默认乐器等模型级改动（需重建音频模型）。
    pub model_changed: bool,
    /// 混音参数 / 主输出改动（需推送引擎）。
    pub mixer_changed: bool,
    /// 本帧混音改动前的参数快照（在改动发生前抓取，供 undo 合并器使用）。
    pub mixer_before: Option<Box<yinhe_mixer::MixerParams>>,
    /// 请求打开该通道的内置音源音色库配置窗口。
    pub open_synth_config: Option<u8>,
    /// 当前鼓映射来源定位请求（点击当前状态）。
    pub locate: Option<crate::right_panel::info_panel::DrumLocate>,
}

/// 从 `info_content` 或选中轨解析当前通道。
pub(crate) fn resolve_channel(
    doc: &Document,
    info_content: &Option<crate::panel_state::InfoContent>,
) -> Option<ChannelId> {
    if let Some(crate::panel_state::InfoContent::Channel(ch)) = info_content {
        return Some(*ch);
    }
    let mut channels = doc
        .edit
        .track_selected
        .iter()
        .filter_map(|&t| doc.track_channel_id(t as usize));
    let first = channels.next()?;
    channels.all(|c| c == first).then_some(first)
}

/// 「通道属性」选项卡。
pub(crate) fn show_channel_info(
    ui: &mut egui::Ui,
    doc: &mut Document,
    info_content: &mut Option<crate::panel_state::InfoContent>,
    per_track_supported: bool,
    profile: Profile,
) -> ChannelInfoOut {
    crate::widgets::hint::region_hint(ui, t!("hint.panel.info_channel"));
    let Some(ch) = resolve_channel(doc, info_content) else {
        crate::widgets::hint::empty_hint(ui, t!("panel.select_track_hint").as_ref());
        return ChannelInfoOut::default();
    };
    // 显式固定下来：后续拖动推子时 `track_selected` 变化不会让面板跳通道。
    *info_content = Some(crate::panel_state::InfoContent::Channel(ch));

    if ch == ChannelId::Master {
        show_master(ui, doc, profile)
    } else {
        show_channel(ui, doc, ch, per_track_supported, profile)
    }
}

/// 通道标题：AP = A01；音频 LC = Audio-XX；每轨 LC = 轨道号 + 名称。
fn channel_title(doc: &Document, ch: ChannelId) -> String {
    match ch {
        ChannelId::Ap(ap) => crate::channel_labels::channel_label(ap.group.0 as u8),
        ChannelId::Master => t!("mix.master").to_string(),
        ChannelId::Lc(lc) => match doc.mixer.source_of(ch) {
            Some(ChannelSource::Audio(ach)) => crate::channel_labels::audio_label(ach),
            Some(ChannelSource::Track(t)) => doc
                .edit
                .track_cache
                .info
                .get(t as usize)
                .map(|ti| format!("{:03} {}", ti.index, ti.display_name()))
                .unwrap_or_else(|| format!("{:03}", t)),
            _ => crate::channel_labels::lc_label(
                doc.mixer.lc_display_map().get(&lc).copied().unwrap_or(0),
            ),
        },
    }
}

/// 该通道绑定的 MIDI 源通道（AP / OwnLc 轨有；音频轨没有）。
fn midi_channel_of(doc: &Document, ch: ChannelId) -> Option<u8> {
    match ch {
        ChannelId::Ap(ap) => Some(ap.group.0 as u8),
        ChannelId::Lc(_) => match doc.mixer.source_of(ch) {
            Some(ChannelSource::Track(t)) => doc
                .data
                .model
                .tracks
                .get(t as usize)
                .map(|t| t.global_channel()),
            _ => None,
        },
        ChannelId::Master => None,
    }
}

fn show_channel(
    ui: &mut egui::Ui,
    doc: &mut Document,
    ch: ChannelId,
    per_track_supported: bool,
    profile: Profile,
) -> ChannelInfoOut {
    let mut out = ChannelInfoOut::default();
    let title = channel_title(doc, ch);
    let tracks = tracks_on_channel(doc, ch);
    let kind = channel_kind_label(doc, ch);
    let subtitle = if tracks.is_empty() {
        kind
    } else {
        let count = t!("ca.tracks", n = tracks.len()).to_string();
        t!("panel.channel.subtitle", count = count, kind = kind).to_string()
    };
    header(ui, title, subtitle);

    if profile.has(Cap::MixerStrip) {
        group_header(ui, t!("panel.channel.strip").as_ref());
        let mut strip = doc.mixer.node_strip(ch);
        let mut click = None;
        let changed = row_card(ui, |ui| strip_controls(ui, &mut strip, &mut click));
        let mut before = None;
        if changed {
            before = Some(Box::new(doc.mixer.clone()));
            doc.mixer_mut().set_node_strip(ch, strip);
            out.mixer_changed = true;
        }
        if click == Some(MuteClick::Solo) {
            let snapshot = Box::new(doc.mixer.clone());
            if doc.solo_channel(ch) {
                before.get_or_insert(snapshot);
                out.mixer_changed = true;
            }
        }
        if out.mixer_before.is_none() {
            out.mixer_before = before;
        }
    }

    if profile.has(Cap::MixerRouting) {
        group_header(ui, t!("panel.channel.routing").as_ref());
        let global = midi_channel_of(doc, ch);
        let mut changed = false;
        row_card(ui, |ui| {
            if output_selector(ui, doc, ch) {
                changed = true;
            }
            if let Some(global) = global {
                show_rack_output(ui, doc, global, per_track_supported, &mut out);
            }
        });
        if changed {
            out.mixer_changed = true;
        }
    }

    if let Some(global) = midi_channel_of(doc, ch) {
        if global < 16 {
            group_header(ui, t!("track.default_instrument").as_ref());
            let mut model_changed = false;
            row_card(ui, |ui| {
                model_changed |= instrument::show(ui, doc, global, &mut out.locate);
                if profile.has(Cap::SoundFont) {
                    field_row(ui, t!("soundfont.title").as_ref(), |ui| {
                        if crate::ui_kit::compat::flat_button_filled_auto(
                            ui,
                            t!("soundfont.open").as_ref(),
                            true,
                        )
                        .clicked()
                        {
                            out.open_synth_config = Some(global);
                        }
                    });
                }
            });
            out.model_changed |= model_changed;
        } else if profile.has(Cap::SoundFont) {
            field_row(ui, t!("soundfont.title").as_ref(), |ui| {
                if crate::ui_kit::compat::flat_button_filled_auto(
                    ui,
                    t!("soundfont.open").as_ref(),
                    true,
                )
                .clicked()
                {
                    out.open_synth_config = Some(global);
                }
            });
        }

        if profile.has(Cap::PluginInstrument) {
            group_header(ui, t!("mix.instrument").as_ref());
            row_card(ui, |ui| show_instrument_summary(ui, doc, global));
        }
    }

    if profile.has(Cap::MixerSend) || profile.has(Cap::PluginEffect) {
        group_header(ui, t!("panel.channel.sends_inserts").as_ref());
        row_card(ui, |ui| {
            if profile.has(Cap::MixerSend) {
                show_channel_sends(ui, doc, ch);
            }
            if profile.has(Cap::PluginEffect) {
                show_inserts(
                    ui,
                    doc.mixer
                        .channel_node(ch)
                        .map(|node| node.inserts.as_slice()),
                );
            }
        });
    }
    out
}

fn show_master(ui: &mut egui::Ui, doc: &mut Document, profile: Profile) -> ChannelInfoOut {
    let mut out = ChannelInfoOut::default();
    if !profile.has(Cap::MixerView) {
        return out;
    }
    header(ui, t!("mix.master").to_string(), String::new());

    group_header(ui, t!("panel.channel.strip").as_ref());
    let mut gain_db = crate::widgets::meter::gain_to_db(doc.mixer.master.gain);
    row_card(ui, |ui| {
        field_row(ui, t!("track.gain").as_ref(), |ui| {
            ui.add(
                crate::ui_kit::compat::decimal_drag_value(&mut gain_db)
                    .range(crate::widgets::meter::DB_MIN..=crate::widgets::meter::DB_MAX)
                    .speed(0.1)
                    .suffix(" dB"),
            );
        });
    });
    let gain = crate::widgets::meter::db_to_gain(gain_db);
    if (gain - doc.mixer.master.gain).abs() > f32::EPSILON {
        out.mixer_before = Some(Box::new(doc.mixer.clone()));
        doc.mixer_mut().master.gain = gain;
        out.mixer_changed = true;
    }

    group_header(ui, t!("channel.inserts").as_ref());
    row_card(ui, |ui| {
        show_inserts(ui, Some(doc.mixer.master.inserts.as_slice()))
    });
    out
}

fn header(ui: &mut egui::Ui, title: String, subtitle: String) {
    inspector_head(ui, ICON_SPEAKER, &title, &subtitle);
}

/// 通道副标题里的类型：AP / LC / 音频通道 / Master。
fn channel_kind_label(doc: &Document, ch: ChannelId) -> String {
    match ch {
        ChannelId::Ap(_) => t!("track.output_ap").to_string(),
        ChannelId::Master => t!("mix.master").to_string(),
        ChannelId::Lc(_) => match doc.mixer.source_of(ch) {
            Some(ChannelSource::Audio(ach)) => crate::channel_labels::audio_label(ach),
            Some(ChannelSource::Track(_)) | None => t!("track.output_lc").to_string(),
            _ => t!("track.output_lc").to_string(),
        },
    }
}

/// 通道条参数面板里静音开关的右键动作。
#[derive(Clone, Copy, PartialEq, Eq)]
enum MuteClick {
    Solo,
}

/// 通道条参数行：音量 / 声像 / 听感圆点。返回音量/声像是否有改动。
fn strip_controls(
    ui: &mut egui::Ui,
    strip: &mut StripParams,
    click: &mut Option<MuteClick>,
) -> bool {
    let before = *strip;
    let mut gain_db = crate::widgets::meter::gain_to_db(strip.gain);
    field_row(ui, t!("track.gain").as_ref(), |ui| {
        ui.add(
            crate::ui_kit::compat::decimal_drag_value(&mut gain_db)
                .range(crate::widgets::meter::DB_MIN..=crate::widgets::meter::DB_MAX)
                .speed(0.1)
                .suffix(" dB"),
        );
    });
    strip.gain = crate::widgets::meter::db_to_gain(gain_db);

    field_row(ui, t!("channel.pan").as_ref(), |ui| {
        ui.add(
            crate::ui_kit::compat::decimal_drag_value(&mut strip.pan)
                .range(-1.0..=1.0)
                .speed(0.01),
        );
    });
    field_row(ui, t!("mix.mute").as_ref(), |ui| {
        let mut muted = strip.mute;
        let resp = crate::ui_kit::compat::switch_compact(ui, &mut muted);
        crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.mix.mute"));
        if muted != strip.mute {
            strip.mute = muted;
        }
        if resp.secondary_clicked() {
            *click = Some(MuteClick::Solo);
        }
    });
    *strip != before
}

fn tracks_on_channel(doc: &Document, ch: ChannelId) -> Vec<u16> {
    (0..doc.data.model.tracks.len())
        .filter(|&i| doc.track_channel_id(i) == Some(ch))
        .map(|i| i as u16)
        .collect()
}

/// 通道主输出（Master / 另一条 LC）。返回是否改动。
fn output_selector(ui: &mut egui::Ui, doc: &mut Document, ch: ChannelId) -> bool {
    let map = doc.mixer.channel_display_map();
    let source = ch;
    let mut targets: Vec<(yinhe_types::ChannelId, String)> = Vec::new();
    // 普通 LC（音频 / 每轨）+ AP 通道。
    for node in doc.mixer.nodes() {
        let id = node.channel_id();
        if id == source {
            continue;
        }
        if matches!(
            node.source,
            yinhe_types::ChannelSource::Audio(_) | yinhe_types::ChannelSource::Track(_)
        ) {
            targets.push((id, crate::channel_labels::channel_id_label(id, &map)));
        }
    }
    for ap in &doc.mixer.aps {
        let id = yinhe_types::ChannelId::Ap(yinhe_types::ApChannelId::new(ap.id, 0));
        if id != source {
            targets.push((id, crate::channel_labels::channel_id_label(id, &map)));
        }
    }
    let options: Vec<(usize, String)> = std::iter::once((0usize, "Master".to_string()))
        .chain(
            targets
                .iter()
                .enumerate()
                .map(|(i, (_, label))| (i + 1, label.clone())),
        )
        .collect();
    let current = doc.mixer.node_output(ch);
    let mut sel = current
        .and_then(|target| targets.iter().position(|(id, _)| *id == target))
        .map(|i| i + 1)
        .unwrap_or(0);
    let mut changed = false;
    field_row(ui, t!("track.output").as_ref(), |ui| {
        if crate::ui_kit::compat::combo_select(
            ui,
            "channel_main_output",
            &mut sel,
            ui.available_width().max(1.0),
            &options,
        ) {
            changed = true;
        }
    });
    if changed {
        let target = if sel == 0 {
            None
        } else {
            targets.get(sel - 1).map(|(id, _)| *id)
        };
        let accepted = doc.mixer_mut().set_node_output(ch, target);
        if accepted {
            doc.mark_mixer_dirty();
        }
        return accepted;
    }
    false
}

/// 路由分组里的「Rack 输出」行：插件单输出 / 能力不足 / 共享/按轨下拉。
fn show_rack_output(
    ui: &mut egui::Ui,
    doc: &mut Document,
    global: u8,
    per_track_supported: bool,
    out: &mut ChannelInfoOut,
) {
    let rack = RackId::from_midi_channel(global);
    let plugin = !doc.mixer.rack_instruments(rack).is_empty();
    if plugin {
        value_row(
            ui,
            t!("rack.output").as_ref(),
            format!("{} · Main · 2ch", t!("rack.output.single")),
        );
    } else if !per_track_supported {
        value_row(
            ui,
            t!("rack.output").as_ref(),
            format!(
                "{} · {}",
                t!("rack.output.shared"),
                t!("rack.output.requires_builtin_synth_cpu")
            ),
        );
    } else {
        let current = doc.rack_output_mode(global);
        let mut sel = usize::from(current == RackOutputMode::PerTrack);
        let options = [
            (0usize, t!("rack.output.shared").to_string()),
            (1usize, t!("rack.output.per_track").to_string()),
        ];
        let mut changed = false;
        field_row(ui, t!("rack.output").as_ref(), |ui| {
            changed = crate::ui_kit::compat::combo_select(
                ui,
                "rack_output_mode",
                &mut sel,
                ui.available_width().max(1.0),
                &options,
            );
        });
        if changed {
            let mode = if sel == 0 {
                RackOutputMode::Shared
            } else {
                RackOutputMode::PerTrack
            };
            if doc.set_rack_output_mode(global, mode) {
                out.model_changed = true;
                out.mixer_changed = true;
            }
        }
    }
}

fn show_instrument_summary(ui: &mut egui::Ui, doc: &Document, ch: u8) {
    let chain = doc
        .mixer
        .rack_instruments(yinhe_types::RackId::from_midi_channel(ch));
    if chain.is_empty() {
        return;
    }
    for ins in chain {
        value_row(ui, ins.name.clone(), "");
    }
}

fn show_channel_sends(ui: &mut egui::Ui, doc: &Document, ch: ChannelId) {
    let source = ch;
    let map = doc.mixer.channel_display_map();
    let sends: Vec<_> = doc.mixer.channel_sends_from(source).collect();
    if sends.is_empty() {
        value_row(ui, String::new(), t!("mix.no_sends").to_string());
        return;
    }
    for send in sends {
        let mode = if send.pre_fader {
            t!("mix.pre_fader")
        } else {
            t!("mix.post_fader")
        };
        let db = if send.amount <= 0.0 {
            "-inf".to_string()
        } else {
            format!("{:.1}", crate::widgets::meter::gain_to_db(send.amount))
        };
        value_row(
            ui,
            crate::channel_labels::channel_id_label(send.target, &map),
            format!("{db} dB · {mode}"),
        );
    }
}

fn show_inserts(ui: &mut egui::Ui, inserts: Option<&[yinhe_mixer::InsertRef]>) {
    let inserts = inserts.unwrap_or(&[]);
    if inserts.is_empty() {
        return;
    }
    for ins in inserts {
        value_row(ui, ins.name.clone(), "");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 回归：跟随 MIDI 开启时切换鼓通道必须写入通道覆盖，不能静默丢弃。
    #[test]
    fn drum_switch_while_following_midi_writes_override() {
        use egui_kittest::kittest::Queryable;
        let mut doc = yinhe_test_helpers::make_test_document();
        doc.edit.track_selected.clear();
        doc.edit.track_selected.insert(1);
        let ch = doc.data.model.tracks[1].global_channel();
        let before = doc.history.past_len();
        let doc = std::cell::RefCell::new(doc);
        let mut info = None;
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(340.0, 800.0))
            .build_ui(|ui| {
                crate::ui_kit::control::compact_scope(ui, |ui| {
                    show_channel_info(ui, &mut doc.borrow_mut(), &mut info, true, Profile::Daw);
                });
            });
        h.step();
        h.step();
        let label = t!("track.drum_channel").to_string();
        let center = h
            .query_by_role_and_label(egui::Role::CheckBox, &label)
            .expect("通道属性应有鼓通道开关")
            .rect()
            .center();
        h.event(egui::Event::PointerMoved(center));
        h.step();
        h.event(egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        h.event(egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        h.step();
        let inherited = doc.borrow();
        assert_eq!(
            inherited.data.model.channel_instruments[ch as usize].map(|i| i.is_drum),
            Some(true),
            "跟随 MIDI 时切鼓通道应写入覆盖"
        );
        assert_eq!(inherited.history.past_len(), before + 1);
    }

    /// 通道面板的分组标题与字段名不重复渲染同一文案。
    #[test]
    fn channel_headers_do_not_repeat_field_labels() {
        use egui_kittest::kittest::Queryable;
        let mut doc = yinhe_test_helpers::make_test_document();
        doc.edit.track_selected.clear();
        doc.edit.track_selected.insert(1);
        let doc = std::cell::RefCell::new(doc);
        let mut info = None;
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(340.0, 800.0))
            .build_ui(|ui| {
                crate::ui_kit::control::compact_scope(ui, |ui| {
                    show_channel_info(ui, &mut doc.borrow_mut(), &mut info, true, Profile::Daw);
                });
            });
        h.run();
        let output = t!("track.output");
        assert_eq!(
            h.query_all_by_label(output.as_ref()).count(),
            1,
            "“输出”标题不应同时作为字段名重复出现"
        );
        let instrument = t!("track.default_instrument");
        assert_eq!(
            h.query_all_by_label(instrument.as_ref()).count(),
            1,
            "“默认乐器”标题不应同时作为字段名重复出现"
        );
        let follow = t!("track.instrument_follow_midi");
        let visible = h
            .output()
            .shapes
            .iter()
            .filter(|s| match &s.shape {
                egui::Shape::Text(t) => t.galley.text() == follow.as_ref(),
                _ => false,
            })
            .count();
        assert_eq!(visible, 1, "“跟随 MIDI”字段名只应渲染一次");
    }
}
