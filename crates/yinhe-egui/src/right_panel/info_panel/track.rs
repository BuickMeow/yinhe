//! 音轨信息面板。
//!
//! 「音轨」选项卡：当前选中轨的名称 / 端口 / 通道 / 颜色。
//!
//! 图层 / 历史记录 / 音轨属性已拆为独立顶层选项卡（见 [`super::layers`] /
//! [`super::history`] / [`super::summary`]），由右栏多栏布局统一停靠。

use std::sync::Arc;

use eframe::egui;
use egui_material_icons::icons::{ICON_PIANO, ICON_RESTART_ALT};

use yinhe_core::TrackAudioTarget;
use yinhe_editor_core::document::Document;
use yinhe_editor_core::profile::{Cap, Profile};
use yinhe_types::ApGroupId;

use rust_i18n::t;

use crate::right_panel::panel_ui::{field_row, group_header, inspector_head, row_card, value_row};

/// 固定标签列 + 只读值（`BODY_FONT` + `text_bright`）。
fn field_value(ui: &mut egui::Ui, label: &str, value: impl Into<String>) {
    value_row(ui, label, value);
}

/// 音轨属性面板的改动结果。
#[derive(Clone, Copy, Default)]
pub(crate) struct TrackInfoOut {
    /// 端口/通道改变：需要重建 track cache 与音频模型。
    pub port_changed: bool,
    /// 音频目标（LC / AP / ---）改变：需要重建 ChannelLayout。
    pub routing_changed: bool,
}

/// 显示音轨属性（「音轨」选项卡）。
pub(crate) fn show_track_info(
    ui: &mut egui::Ui,
    doc: &mut Document,
    profile: Profile,
) -> TrackInfoOut {
    crate::widgets::hint::region_hint(ui, t!("hint.panel.info_track"));
    let num_tracks = doc.data.model.tracks.len();
    if num_tracks == 0 {
        crate::widgets::hint::empty_hint(ui, t!("track.no_tracks").as_ref());
        return TrackInfoOut::default();
    }

    // MIX 通道行会一次选中整组轨道；取最小索引保证面板稳定。
    let track_idx = doc
        .edit
        .track_selected
        .iter()
        .min()
        .copied()
        .map(|i| (i as usize).min(num_tracks - 1));
    if let Some(track_idx) = track_idx {
        show_track_fields(ui, doc, track_idx, profile)
    } else {
        crate::widgets::hint::empty_hint(ui, t!("panel.select_track_hint").as_ref());
        TrackInfoOut::default()
    }
}

/// 音轨字段（名称 / 端口 / 通道 / 颜色 / 音频目标）。
fn show_track_fields(
    ui: &mut egui::Ui,
    doc: &mut Document,
    track_idx: usize,
    profile: Profile,
) -> TrackInfoOut {
    let mut out = TrackInfoOut::default();
    let num_tracks = doc.data.model.tracks.len();
    let track_idx = track_idx.min(num_tracks - 1);

    let is_conductor = Some(track_idx as u16) == doc.edit.track_cache.conductor_idx;
    let title = if doc.data.model.tracks[track_idx].name.is_empty() {
        t!("hint.track", n = track_idx).to_string()
    } else {
        doc.data.model.tracks[track_idx].name.clone()
    };
    let subtitle = if is_conductor {
        t!("panel.track.subtitle_conductor").to_string()
    } else {
        track_subtitle(doc, track_idx)
    };
    inspector_head(ui, ICON_PIANO, &title, &subtitle);

    if show_conductor_fields(ui, doc, track_idx) {
        return out;
    }

    group_header(ui, t!("panel.track.group_basic").as_ref());
    row_card(ui, |ui| show_name_row(ui, doc, track_idx));

    let kind = doc.data.model.tracks[track_idx].kind;
    if kind == yinhe_core::TrackKind::Midi {
        // 黑乐谱只有共享 MIDI 源通道：不显示 LC/AP 输出选择，直接把
        // 端口+通道叫做「通道」；DAW 保留完整的音频输出选择。
        let header = if profile == Profile::BlackMidi {
            t!("track.channel")
        } else {
            t!("panel.track.group_routing")
        };
        group_header(ui, header.as_ref());
        row_card(ui, |ui| {
            show_midi_output(ui, doc, track_idx, profile, &mut out)
        });
        if out.routing_changed {
            doc.data.bump_revision();
        }
    } else if kind == yinhe_core::TrackKind::Audio && profile.has(Cap::AudioTrack) {
        group_header(ui, t!("panel.track.group_routing").as_ref());
        let mut routing_changed = false;
        row_card(ui, |ui| {
            routing_changed = show_audio_output(ui, doc, track_idx);
        });
        out.routing_changed |= routing_changed;
        if out.routing_changed {
            doc.data.bump_revision();
        }
    }

    // ── 颜色（色块 + #HEX + 重置）──
    group_header(ui, t!("panel.track.group_appearance").as_ref());
    row_card(ui, |ui| show_color_row(ui, doc, track_idx));

    out
}

/// 音轨头部副标题：真实轨道类型 / MIDI 通道或音频通道 / 音轨编号。
fn track_subtitle(doc: &Document, track_idx: usize) -> String {
    let track = &doc.data.model.tracks[track_idx];
    match track.kind {
        yinhe_core::TrackKind::Midi => {
            // 端口 + 通道（A01 / B05…），只写通道号会丢失端口信息。
            let ch = crate::channel_labels::midi_label(track.port, track.channel);
            t!("panel.track.subtitle_midi", ch = ch, track = track_idx).to_string()
        }
        yinhe_core::TrackKind::Audio => {
            let ch = track.audio_channel.unwrap_or(0) as u32 + 1;
            t!("panel.track.subtitle_audio", ch = ch, track = track_idx).to_string()
        }
        yinhe_core::TrackKind::Folder => {
            t!("panel.track.subtitle_folder", track = track_idx).to_string()
        }
        yinhe_core::TrackKind::Master => {
            t!("panel.track.subtitle_master", track = track_idx).to_string()
        }
    }
}

fn show_conductor_fields(ui: &mut egui::Ui, doc: &mut Document, track_idx: usize) -> bool {
    if Some(track_idx as u16) != doc.edit.track_cache.conductor_idx {
        return false;
    }
    crate::widgets::hint::region_hint(ui, t!("hint.panel.info_conductor"));
    ui.add_space(crate::theme::GAP);
    row_card(ui, |ui| {
        if !doc.data.model.meta.name.is_empty() {
            field_value(
                ui,
                t!("track.song_title").as_ref(),
                doc.data.model.meta.name.clone(),
            );
        }
        field_value(
            ui,
            t!("track.tempo_count").as_ref(),
            format!("{}", doc.data.model.conductor.tempo.events.len()),
        );
        field_value(
            ui,
            t!("track.timesig_count").as_ref(),
            format!("{}", doc.data.model.conductor.time_sig.len()),
        );
    });
    true
}

/// 名称行：编辑中的改动直接写 model，失焦时提交 undo。
fn show_name_row(ui: &mut egui::Ui, doc: &mut Document, track_idx: usize) {
    let mut name_change: Option<String> = None;
    let mut name_resp_id: Option<egui::Id> = None;
    let mut name_gained_focus = false;
    let mut name_lost_focus = false;
    field_row(ui, t!("track.name").as_ref(), |ui| {
        let mut name = doc.data.model.tracks[track_idx].name.clone();
        let resp = crate::ui_kit::compat::control_text_input(
            ui,
            &mut name,
            ui.available_width().max(1.0),
            ("track_name", track_idx),
            None,
        );
        crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.info.track_name"));
        if resp.changed() {
            name_change = Some(name);
        }
        name_resp_id = Some(resp.id);
        name_gained_focus = resp.gained_focus();
        name_lost_focus = resp.lost_focus();
    });
    if let Some(id) = name_resp_id {
        if name_gained_focus {
            yinhe_editor_core::history::begin_edit(
                &mut doc.edit.pending_edits,
                id.value(),
                &doc.data.model.tracks[track_idx].name,
            );
        }
        if let Some(new_name) = name_change {
            if let Some(td) = Arc::make_mut(&mut doc.data.model).tracks.get_mut(track_idx) {
                Arc::make_mut(td).name = new_name.clone();
            }
            if let Some(ti_mut) = doc.edit.track_cache.info.get_mut(track_idx) {
                ti_mut.name = new_name;
            }
        }
        if name_lost_focus {
            let name = doc.data.model.tracks[track_idx].name.clone();
            yinhe_editor_core::history::commit_track_name(doc, id.value(), track_idx, &name);
        }
    }
}

/// MIDI 轨输出：Master / LC / AP 三层（DAW）；黑乐谱只编辑 MIDI 源通道。
fn show_midi_output(
    ui: &mut egui::Ui,
    doc: &mut Document,
    track_idx: usize,
    profile: Profile,
    out: &mut TrackInfoOut,
) {
    //
    // 用户口径：
    // - 选 LC 时不再显示端口/通道（LC 是独立音频通道，不需要 MIDI 源）；
    // - 选 AP 才显示端口 + 通道（AP 本质就是一个 MIDI 源通道）；
    // - 选 Master 时两者都不显示。
    let (target, global, midi_port, midi_channel) = {
        let track = &doc.data.model.tracks[track_idx];
        (
            track.effective_audio_target(),
            track.global_channel(),
            track.port,
            track.channel,
        )
    };
    if profile == Profile::BlackMidi {
        // 黑乐谱工作区：音轨只按 MIDI 源通道组织，没有 LC/AP 可选；
        // 若原工程是 AP 目标就同步 AP id，OwnLc 目标保留以便切回 DAW。
        let is_ap = matches!(target, Some(TrackAudioTarget::Ap { .. }));
        show_port_channel(ui, doc, track_idx, out, midi_port, midi_channel, "", is_ap);
        return;
    }
    show_output_kind(ui, doc, track_idx, out, target, global);

    // 当前类型（可能刚切换）→ 决定子选择器。
    // OwnLc 的 home LC 唯一（一轨一通道），没有可选的子选择器；
    // 需要"多轨进同一音频流"时走 send 或 AP，而不是改 home LC。
    let target = doc.data.model.tracks[track_idx].effective_audio_target();
    if matches!(target, Some(TrackAudioTarget::Ap { .. })) {
        show_port_channel(
            ui,
            doc,
            track_idx,
            out,
            midi_port,
            midi_channel,
            t!("track.port_channel").as_ref(),
            true,
        );
    }
}

/// 输出类型：LC / AP。
fn show_output_kind(
    ui: &mut egui::Ui,
    doc: &mut Document,
    track_idx: usize,
    out: &mut TrackInfoOut,
    target: Option<TrackAudioTarget>,
    global: u8,
) {
    // 0 = LC，1 = AP
    let current_kind = match target {
        Some(TrackAudioTarget::Ap { .. }) => 1usize,
        _ => 0usize,
    };
    let mut kind_sel = current_kind;
    let options = vec![
        (0usize, t!("track.output_lc").to_string()),
        (1usize, t!("track.output_ap").to_string()),
    ];
    field_row(ui, t!("track.output").as_ref(), |ui| {
        crate::ui_kit::compat::combo_select(
            ui,
            "track_output_kind",
            &mut kind_sel,
            ui.available_width().max(1.0),
            &options,
        );
    });
    if kind_sel != current_kind {
        let changed = match kind_sel {
            1 => doc.link_track_to_ap(track_idx, ApGroupId::new(u16::from(global))),
            _ => doc.link_track_to_own_lc(track_idx),
        };
        if changed {
            out.routing_changed = true;
        }
    }
}

/// MIDI 源通道选择：端口 + 通道。
///
/// `sync_ap_target` 为真时改端口/通道会同步 AP id（AP 必须对应 MIDI 通道）；
/// 黑乐谱下 OwnLc 轨道保持原音频目标不动，便于切回 DAW 后恢复。
#[allow(clippy::too_many_arguments)]
fn show_port_channel(
    ui: &mut egui::Ui,
    doc: &mut Document,
    track_idx: usize,
    out: &mut TrackInfoOut,
    midi_port: u8,
    midi_channel: u8,
    label: &str,
    sync_ap_target: bool,
) {
    let mut port_changed = false;
    let mut new_port = midi_port;
    let mut new_ch = midi_channel;
    field_row(ui, label, |ui| {
        let ch_options: Vec<(usize, String)> =
            (0..16).map(|c| (c, format!("{:02}", c + 1))).collect();
        let port_options: Vec<(usize, String)> = (0..16)
            .map(|p| (p, format!("Port {}", (b'A' + p as u8) as char)))
            .collect();
        let row_h = crate::widgets::control::h(ui.ctx());
        crate::ui_kit::layout::SlotRow::new()
            .fraction(1.0)
            .fixed(60.0)
            .gap(6.0)
            .height(row_h)
            .show(ui, &[], |cells| {
                cells.child_centered(0, |ui| {
                    let mut port_sel = midi_port as usize;
                    let port_id = ui.scope_id().with("track_port");
                    if crate::ui_kit::compat::combo_select(
                        ui,
                        "track_port",
                        &mut port_sel,
                        ui.available_width().max(1.0),
                        &port_options,
                    ) {
                        new_port = port_sel as u8;
                        port_changed = true;
                    }
                    if let Some(resp) = ui.ctx().read_response(port_id) {
                        crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.info.port"));
                    }
                });
                cells.child_centered(1, |ui| {
                    let mut ch_sel = midi_channel as usize;
                    let ch_id = ui.scope_id().with("track_channel");
                    if crate::ui_kit::compat::combo_select(
                        ui,
                        "track_channel",
                        &mut ch_sel,
                        ui.available_width().max(1.0),
                        &ch_options,
                    ) {
                        new_ch = ch_sel as u8;
                        port_changed = true;
                    }
                    if let Some(resp) = ui.ctx().read_response(ch_id) {
                        crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.info.channel"));
                    }
                });
            });
    });
    if port_changed {
        out.port_changed = true;
        {
            let model = Arc::make_mut(&mut doc.data.model);
            if track_idx < model.tracks.len() {
                let td = Arc::make_mut(&mut model.tracks[track_idx]);
                td.port = new_port;
                td.channel = new_ch;
                if sync_ap_target {
                    // AP 目标绑定 MIDI 通道：改端口/通道后同步 AP id。
                    let global = ((new_port & 0x0F) << 4) | (new_ch & 0x0F);
                    td.set_audio_target(TrackAudioTarget::Ap {
                        ap: ApGroupId::new(u16::from(global)),
                    });
                }
            }
            // A10（索引 9）默认鼓通道；显式关鼓会保存 is_drum=false，不会被覆盖。
            if new_ch == 9 && model.channel_instruments[9].is_none() {
                model.channel_instruments[9] = Some(yinhe_core::ChannelInstrument {
                    bank_msb: 0,
                    bank_lsb: 0,
                    program: 0,
                    is_drum: true,
                });
            }
        }
        doc.data.rebuild_model();
        doc.edit.track_cache.rebuild_info(&doc.data);
        doc.edit.track_cache.rebuild_pc_map(&doc.data);
        doc.ensure_rack_track_lcs();
        doc.data.bump_revision();
    }
}

/// 音频轨输出：home LC（音频通道号）；返回 routing_changed。
fn show_audio_output(ui: &mut egui::Ui, doc: &mut Document, track_idx: usize) -> bool {
    let mut routing_changed = false;
    let kind = doc.data.model.tracks[track_idx].kind;
    if kind == yinhe_core::TrackKind::Audio {
        let current_ch = doc.data.model.tracks[track_idx]
            .audio_target_channel()
            .unwrap_or(0);
        // C：home LC 唯一；这里只列出空闲音频通道（当前通道始终保留）。
        let used: Vec<u16> = doc
            .data
            .model
            .tracks
            .iter()
            .enumerate()
            .filter(|(i, t)| {
                *i != track_idx
                    && t.kind == yinhe_core::TrackKind::Audio
                    && t.audio_channel.is_some()
            })
            .filter_map(|(_, t)| t.audio_channel)
            .collect();
        let max_ch = current_ch
            .max(used.iter().copied().max().unwrap_or(0).saturating_add(1))
            .max(31);
        let options: Vec<(usize, String)> = (0..=max_ch as usize)
            .filter(|ch| *ch as u16 == current_ch || !used.contains(&(*ch as u16)))
            .map(|ch| (ch, crate::channel_labels::audio_label(ch as u16)))
            .collect();
        field_row(ui, t!("track.mixer_channel").as_ref(), |ui| {
            let mut sel = current_ch as usize;
            if crate::ui_kit::compat::combo_select(
                ui,
                "track_audio_output",
                &mut sel,
                ui.available_width().max(1.0),
                &options,
            ) {
                if let Some(td) = Arc::make_mut(&mut doc.data.model).tracks.get_mut(track_idx) {
                    Arc::make_mut(td).audio_channel = Some(sel as u16);
                }
                routing_changed = true;
            }
        });
    }

    routing_changed
}

/// 颜色行：色块（点击直接弹出取色器）+ 重置按钮。
fn show_color_row(ui: &mut egui::Ui, doc: &mut Document, track_idx: usize) {
    let mut undo_color: Option<([f32; 4], [f32; 4])> = None;
    let edit_id = ui.scope_id().with("track_color_edit");
    let was_editing = ui.data(|d| d.get_temp::<bool>(edit_id)).unwrap_or(false);

    field_row(ui, t!("track.color").as_ref(), |ui| {
        let cur = current_track_color(doc, track_idx);
        let stored_color = doc.data.model.tracks[track_idx].color;
        let color32 = crate::theme::rgba_to_color32((cur[0], cur[1], cur[2], cur[3]));
        // 未自定义（模型存默认哨兵）时显示「默认」，不把调色板推导出的
        // 实际色号当成用户已设置的颜色展示。
        let value_text = if stored_color == yinhe_core::DEFAULT_TRACK_COLOR {
            t!("track.color_default").to_string()
        } else {
            format!("#{:02X}{:02X}{:02X}", color32.r(), color32.g(), color32.b())
        };
        // 尺寸需求：色块固定、重置按钮按内容实测宽，#HEX 吃剩余并可截断；
        // 窄窗时由弹性 HEX 列吸收收缩，不再让三个固定宽度元素挤出控件槽。
        let tokens = crate::ui_kit::tokens::Tokens::active(ui.ctx());
        let reset_job = crate::widgets::icon_text::icon_text(
            ICON_RESTART_ALT,
            t!("panel.track.reset_color").as_ref(),
            crate::scaling::scaled_font(ui.ctx(), crate::theme::BODY_FONT),
            crate::theme::text_secondary(),
        );
        let reset_w = ui.painter().layout_job(reset_job).size().x + tokens.px(20.0);
        let chip = crate::widgets::control::h(ui.ctx());
        let mut srgba = color32;
        let mut reset_clicked = false;
        let mut changed = false;
        crate::ui_kit::layout::SlotRow::new()
            .fixed(chip)
            .fraction(1.0)
            .fixed(reset_w)
            .gap(tokens.px(crate::theme::GAP))
            .height(chip)
            .show(ui, &[], |cells| {
                cells.child_centered(0, |ui| {
                    // 色块即取色器按钮：点击一次直接展开调色板。
                    let resp = crate::widgets::color_picker::color_edit_button(
                        ui,
                        &mut srgba,
                        egui::vec2(chip, chip),
                        t!("hint.info.color").as_ref(),
                    );
                    crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.info.color"));
                    if resp.changed() {
                        changed = true;
                    }
                });
                cells.child_centered(1, |ui| {
                    // 窄槽（150%/窄窗下弹性列被压到近 0）时省略 HEX 辅助文字，
                    // 避免不可见内容仍占据最小字形宽度而越出槽位。
                    if ui.available_width() < tokens.px(40.0) {
                        return;
                    }
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(value_text)
                                .size(crate::scaling::scaled_font(
                                    ui.ctx(),
                                    crate::theme::SMALL_FONT,
                                ))
                                .color(crate::theme::text_label())
                                .extra_letter_spacing(crate::scaling::scaled_font(ui.ctx(), 0.33)),
                        )
                        .truncate(),
                    );
                });
                cells.child_end(2, |ui| {
                    // 按钮宽度服从父级槽位：窄窗/150% 下槽位收缩时按钮随之收缩，
                    // 不因固定文字宽度反过来撑破槽位（极端窄时文字由按钮内部裁剪）。
                    let btn_w = ui.available_width().max(1.0);
                    let reset_btn = ui
                        .push_id(("track_color_reset", track_idx), |ui| {
                            crate::ui_kit::compat::flat_button_filled_ghost(
                                ui,
                                crate::widgets::icon_text::icon_text(
                                    ICON_RESTART_ALT,
                                    t!("panel.track.reset_color").as_ref(),
                                    crate::scaling::scaled_font(ui.ctx(), crate::theme::BODY_FONT),
                                    crate::theme::text_secondary(),
                                ),
                                egui::vec2(btn_w, chip),
                                None,
                                stored_color != yinhe_core::DEFAULT_TRACK_COLOR,
                            )
                        })
                        .inner;
                    crate::widgets::hint::hover(ui.ctx(), &reset_btn, t!("hint.info.reset_color"));
                    if reset_btn.clicked() {
                        reset_clicked = true;
                    }
                });
            });

        let editing = changed;
        if editing && !was_editing {
            ui.data_mut(|d| d.insert_temp(edit_id.with("old"), cur));
        }
        if changed {
            let new = [
                srgba.r() as f32 / 255.0,
                srgba.g() as f32 / 255.0,
                srgba.b() as f32 / 255.0,
                srgba.a() as f32 / 255.0,
            ];
            apply_track_color(doc, track_idx, new);
        }
        if reset_clicked {
            undo_color = Some(reset_track_color(doc, track_idx));
        }
        if !editing && was_editing {
            let old = ui
                .data(|d| d.get_temp::<[f32; 4]>(edit_id.with("old")))
                .unwrap_or(cur);
            let new = current_track_color(doc, track_idx);
            if old != new {
                undo_color = Some((old, new));
            }
        }
        ui.data_mut(|d| d.insert_temp(edit_id, editing));
    });

    if let Some((old, new)) = undo_color {
        let snapshot = doc.capture_snapshot();
        doc.push_undo(
            yinhe_editor_core::history::UndoAction::TrackColor {
                track_idx,
                old,
                new,
            },
            "Edit track color",
            snapshot,
        );
    }
}

/// 当前音轨颜色（优先 track_cache，未初始化时用默认色）。
fn current_track_color(doc: &Document, track_idx: usize) -> [f32; 4] {
    doc.edit
        .track_cache
        .colors
        .get(track_idx)
        .copied()
        .unwrap_or(yinhe_core::DEFAULT_TRACK_COLOR)
}

/// 写入音轨颜色（model + track_cache），并 bump revision。
fn apply_track_color(doc: &mut Document, track_idx: usize, color: [f32; 4]) {
    {
        let model = Arc::make_mut(&mut doc.data.model);
        if track_idx < model.tracks.len() {
            let td = Arc::make_mut(&mut model.tracks[track_idx]);
            td.color = color;
        }
    }
    if let Some(c) = doc.edit.track_cache.colors.get_mut(track_idx) {
        *c = color;
    }
    doc.data.bump_revision();
}

/// 恢复默认色，返回 `(旧色, 新色)` 供 undo。
fn reset_track_color(doc: &mut Document, track_idx: usize) -> ([f32; 4], [f32; 4]) {
    let old = current_track_color(doc, track_idx);
    {
        let model = Arc::make_mut(&mut doc.data.model);
        if track_idx < model.tracks.len() {
            let td = Arc::make_mut(&mut model.tracks[track_idx]);
            td.color = yinhe_core::DEFAULT_TRACK_COLOR;
        }
    }
    if let Some(c) = doc.edit.track_cache.colors.get_mut(track_idx) {
        *c = yinhe_editor_core::document::track_color(
            &doc.data.model.tracks[track_idx],
            track_idx,
            doc.edit.track_cache.conductor_idx,
        );
    }
    doc.data.bump_revision();
    (old, yinhe_core::DEFAULT_TRACK_COLOR)
}

/// 计算每轨 skip mask 并发给音频引擎。
pub(crate) fn send_skip_tracks(doc: &Document, audio: Option<&yinhe_audio::CpalAudioHandle>) {
    let skip = doc.compute_skip_mask();
    if let Some(audio) = audio {
        audio.handle.set_skip_tracks(skip);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midi_subtitle_includes_port_and_channel() {
        let mut doc = Document::empty();
        assert_eq!(
            track_subtitle(&doc, 1),
            t!("panel.track.subtitle_midi", ch = "A01", track = 1).to_string()
        );
        let model = Arc::make_mut(&mut doc.data.model);
        let track = Arc::make_mut(&mut model.tracks[1]);
        track.port = 1;
        track.channel = 4;
        assert_eq!(
            track_subtitle(&doc, 1),
            t!("panel.track.subtitle_midi", ch = "B05", track = 1).to_string()
        );
    }

    /// 音频轨现在只有 home LC：不再有 "--- (Master)" 选项。
    #[test]
    fn audio_output_has_no_master_option() {
        let doc = Document::empty();
        let track = doc.data.model.tracks[1].as_ref();
        assert!(matches!(
            track.effective_audio_target(),
            Some(TrackAudioTarget::OwnLc { .. }) | Some(TrackAudioTarget::Ap { .. })
        ));
    }

    fn track_panel_labels(profile: Profile) -> Vec<String> {
        let mut doc = yinhe_test_helpers::make_test_document();
        doc.edit.track_selected.clear();
        doc.edit.track_selected.insert(1);
        let doc = std::cell::RefCell::new(doc);
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(340.0, 700.0))
            .build_ui(|ui| {
                crate::widgets::control::compact_scope(ui, |ui| {
                    let out = show_track_info(ui, &mut doc.borrow_mut(), profile);
                    let _ = out;
                });
            });
        h.run();
        h.step();
        h.output()
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect()
    }

    /// 黑乐谱工作区音轨属性：不显示 LC/AP 音频输出选择，直接只显示「通道」。
    #[test]
    fn black_midi_track_panel_shows_channel_only() {
        let labels = track_panel_labels(Profile::BlackMidi);
        let channel = t!("track.channel").to_string();
        assert!(
            labels.iter().any(|l| l == &channel),
            "黑乐谱应显示「通道」分组：{labels:?}"
        );
        let output = t!("track.output").to_string();
        assert!(
            !labels.iter().any(|l| l == &output),
            "黑乐谱不应显示音频输出选择：{labels:?}"
        );
        let port_channel = t!("track.port_channel")
            .trim_end_matches([':', '：', ' '])
            .to_string();
        assert!(
            !labels.iter().any(|l| l == &port_channel),
            "黑乐谱不应出现旧「端口/通道」字段名：{labels:?}"
        );
        // DAW 仍保留 LC/AP 输出选择。
        let daw = track_panel_labels(Profile::Daw);
        assert!(
            daw.iter().any(|l| l == &port_channel),
            "DAW 应保留端口/通道字段：{daw:?}"
        );
    }
    /// 未自定义颜色（默认哨兵）时显示「默认」，不显示调色板推导出的 #HEX。
    #[test]
    fn track_color_row_shows_default_label_when_unset() {
        let mut doc = yinhe_test_helpers::make_test_document();
        doc.edit.track_selected.clear();
        doc.edit.track_selected.insert(1);
        let doc = std::cell::RefCell::new(doc);
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(340.0, 500.0))
            .build_ui(|ui| {
                crate::widgets::control::compact_scope(ui, |ui| {
                    let _ = show_track_info(ui, &mut doc.borrow_mut(), Profile::Daw);
                });
            });
        h.run();
        h.step();
        let texts: Vec<String> = h
            .output()
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            texts.contains(&t!("track.color_default").to_string()),
            "默认色应显示默认文案：{texts:?}"
        );
        assert!(
            !texts.iter().any(|s| s.starts_with('#') && s.len() == 7),
            "未设颜色时不得显示 #HEX 色号：{texts:?}"
        );
    }
}
