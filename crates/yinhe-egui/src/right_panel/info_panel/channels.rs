//! 通道面板（黑乐谱工作区）：按工程实际使用的 MIDI 源通道列出，
//! 一页快速编辑默认乐器（Bank MSB/LSB/Program）、鼓通道与每通道音色库入口。
//!
//! 行单位 = MIDI 源通道（`TrackData::global_channel` = port*16 + channel），
//! 与 `YinModel.channel_instruments` 的索引一致；同一源通道的多轨共享。
//! 只承载黑乐谱核心能力（`Cap::SoundFont`），不含混音/插件等 DAW 控件；
//! 这些参数在黑乐谱工作区会被 `engine_mixer_params` 中性化。

use std::collections::BTreeMap;

use eframe::egui;
use egui_material_icons::icons::{ICON_CLOSE, ICON_LIBRARY_MUSIC, ICON_LOCATION_ON};
use rust_i18n::t;

use yinhe_core::{ChannelInstrument, TrackKind};
use yinhe_editor_core::document::Document;

use crate::right_panel::panel_ui::row_card;
use crate::ui_kit::controls;
use crate::ui_kit::layout::SlotRow;
use crate::ui_kit::tokens::Tokens;

/// 通道面板本帧改动。
#[derive(Default)]
pub(crate) struct ChannelsOut {
    /// 默认乐器 / 鼓等模型级改动（需通知音频模型）。
    pub model_changed: bool,
    /// 请求打开某源通道的内置音源音色库配置窗口。
    pub open_synth_config: Option<u8>,
    /// 当前鼓映射来源定位请求。
    pub locate: Option<crate::right_panel::info_panel::DrumLocate>,
}

/// 一行 = 一个被工程使用的 MIDI 源通道。
struct ChannelRow {
    channel: u8,
    /// 使用该源通道的轨道下标（`YinModel.tracks`）。
    tracks: Vec<usize>,
}

/// 未提交的乐器编辑预览：连续拖动/输入期间只改这里，手势结束后一次性
/// 写模型并压入一条撤销记录。
#[derive(Clone, Copy)]
struct PendingInstrument {
    doc_id: u64,
    channel: u8,
    value: Option<ChannelInstrument>,
}

/// 实际用到的 MIDI 源通道（按源通道号升序）；跳过 Conductor 与非 MIDI 轨。
fn collect_channels(doc: &Document) -> Vec<ChannelRow> {
    let conductor = doc.edit.track_cache.conductor_idx;
    let mut map: BTreeMap<u8, Vec<usize>> = BTreeMap::new();
    for (i, track) in doc.data.model.tracks.iter().enumerate() {
        if Some(i as u16) == conductor || track.kind != TrackKind::Midi {
            continue;
        }
        map.entry(track.global_channel()).or_default().push(i);
    }
    map.into_iter()
        .map(|(channel, tracks)| ChannelRow { channel, tracks })
        .collect()
}

fn track_tooltip(doc: &Document, row: &ChannelRow) -> String {
    let mut names = Vec::with_capacity(row.tracks.len());
    for &ti in &row.tracks {
        let name = doc
            .data
            .model
            .tracks
            .get(ti)
            .map(|t| t.name.as_str())
            .unwrap_or("");
        if name.is_empty() {
            names.push(format!("{ti:03}"));
        } else {
            names.push(format!("{ti:03} {name}"));
        }
    }
    format!(
        "{} · {}",
        t!("ca.tracks", n = row.tracks.len()),
        names.join(", ")
    )
}

/// 表格列：通道 / 跟随 / 共享 Yinhe PC 选择器 / 鼓 / 音色库。
///
/// 各列固定宽度：默认右栏（320）内容区恰好完整放下；面板拖窄时右侧列
/// 会被裁剪而不是把数字框压成零宽。
fn table_slots(tokens: &Tokens, control_h: f32, height: f32) -> SlotRow {
    SlotRow::new()
        .fixed(tokens.px(30.0))
        .fixed(control_h + tokens.px(16.0))
        .fraction(1.0)
        .fixed(control_h + tokens.px(16.0) + tokens.px(32.0))
        .fixed(tokens.px(20.0))
        .gap(tokens.px(4.0))
        .height(height)
}

fn header_row(ui: &mut egui::Ui, tokens: &Tokens, control_h: f32) {
    let labels = [
        t!("panel.channels.channel").to_string(),
        t!("panel.channels.follow").to_string(),
        t!("pc.preset_label").to_string(),
        t!("panel.channels.drum").to_string(),
        String::new(),
    ];
    table_slots(tokens, control_h, tokens.px(16.0)).show(ui, &[], |cells| {
        for (i, label) in labels.iter().enumerate() {
            if label.is_empty() {
                continue;
            }
            cells.child_centered(i, |ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(label)
                            .size(crate::scaling::scaled_font(
                                ui.ctx(),
                                crate::theme::SMALL_FONT,
                            ))
                            .color(crate::theme::text_label()),
                    )
                    .truncate(),
                );
            });
        }
    });
}

/// 把未提交的编辑一次性写回模型并压入一条撤销记录。
fn commit_pending(doc: &mut Document, pending: PendingInstrument, out: &mut ChannelsOut) {
    let before = doc.capture_snapshot();
    if let Some(action) = doc.set_channel_instrument(pending.channel, pending.value) {
        doc.push_undo(action, t!("undo.edit_track_info").as_ref(), before);
        out.model_changed = true;
    }
}

/// 显示通道面板。
pub(crate) fn show(ui: &mut egui::Ui, doc: &mut Document) -> ChannelsOut {
    crate::widgets::hint::region_hint(ui, t!("hint.panel.channels").as_ref());
    let mut out = ChannelsOut::default();
    let rows = collect_channels(doc);
    if rows.is_empty() {
        crate::widgets::hint::empty_hint(ui, t!("track.no_tracks").as_ref());
        return out;
    }

    let tokens = Tokens::active(ui.ctx());
    let control_h = crate::ui_kit::control::h(ui.ctx());
    let pending_id = ui.scope_id().with("channels_panel_pending");
    let mut pending: Option<PendingInstrument> = ui
        .data(|d| d.get_temp::<Option<PendingInstrument>>(pending_id))
        .flatten();
    // 预览属于发起时的文档：切页后旧预览直接丢弃，绝不写入别的文档。
    if pending.is_some_and(|p| p.doc_id != doc.doc_id) {
        pending = None;
    }
    let mut active_edit = false;

    ui.vertical(|ui| {
        ui.set_width(ui.available_width().max(1.0));
        let current_tick = doc.edit.cursor_tick.map(|t| t.max(0.0) as u32).unwrap_or(0);
        row_card(ui, |ui| {
            header_row(ui, &tokens, control_h);
            egui::ScrollArea::vertical()
                .id_salt("rpanel_channels_scroll")
                .auto_shrink([false; 2])
                .show(ui, |ui| {
                    for row in &rows {
                        let ch = row.channel;
                        let drum_view = doc.data.model.channel_drum_view(ch, current_tick);
                        let model_current = doc
                            .data
                            .model
                            .channel_instruments
                            .get(ch as usize)
                            .copied()
                            .flatten();
                        let current = match pending {
                            Some(p) if p.channel == ch => p.value,
                            _ => model_current,
                        };
                        let selected = row
                            .tracks
                            .iter()
                            .all(|&ti| doc.edit.track_selected.contains(&(ti as u16)));
                        let tip = track_tooltip(doc, row);

                        let mut follow = current.is_none();
                        let mut next = current.unwrap_or_default();
                        let mut changed = false;
                        let mut active = false;
                        let mut select_clicked = false;
                        let mut open_sf = false;
                        let mut drum_action: Option<Option<bool>> = None;
                        let mut locate_action: Option<crate::right_panel::info_panel::DrumLocate> =
                            None;

                        table_slots(&tokens, control_h, control_h).show(ui, &[], |cells| {
                            // ── 通道标签：点击选中该通道全部轨道 ──
                            cells.child_centered(0, |ui| {
                                let label = crate::channel_labels::channel_label(ch);
                                let color = if selected {
                                    crate::theme::accent_text()
                                } else {
                                    crate::theme::text_primary()
                                };
                                let resp = ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(label)
                                            .size(crate::scaling::scaled_font(
                                                ui.ctx(),
                                                crate::theme::BODY_FONT,
                                            ))
                                            .color(color),
                                    )
                                    .sense(egui::Sense::click()),
                                );
                                if resp.clicked() {
                                    select_clicked = true;
                                }
                                let _ = resp.on_hover_text(tip.clone());
                            });

                            // ── 跟随 MIDI ──
                            cells.child_centered(1, |ui| {
                                let mut f = follow;
                                let name = t!("track.instrument_follow_midi").to_string();
                                controls::switch(ui, &tokens, &mut f, name.as_str(), true);
                                if f != follow {
                                    follow = f;
                                    changed = true;
                                }
                                // 开关是离散点击：当帧即可提交，不延续拖动会话。
                            });

                            // ── 共享 Yinhe PC 选择器（音色速查 + 直接输入）──
                            cells.child_centered(2, |ui| {
                                let tokens = Tokens::active(ui.ctx());
                                let catalog =
                                    crate::soundfont_presets::catalog_for_channel(ui.ctx(), ch);
                                let mut selection =
                                    crate::widgets::pc_selector::PcSelection::from_channel(next);
                                ui.add_enabled_ui(!follow, |ui| {
                                    if crate::widgets::pc_selector::show_pc_selector(
                                        ui,
                                        &tokens,
                                        &mut selection,
                                        &catalog,
                                        &format!("channels_pc_{ch}"),
                                        false,
                                        !follow,
                                    )
                                    .changed
                                    {
                                        next = selection.to_channel();
                                        changed = true;
                                    }
                                });
                                if egui::Popup::is_any_open(ui.ctx())
                                    || ui.ctx().input(|i| i.pointer.any_down())
                                {
                                    active = true;
                                }
                            });

                            // ── 默认鼓通道（独立于默认 Bank/PC；当前映射在悬浮提示）──
                            cells.child_centered(3, |ui| {
                                ui.horizontal(|ui| {
                                    let before =
                                        crate::right_panel::info_panel::drum_ui::default_switch(
                                            &drum_view,
                                        );
                                    let mut d = before;
                                    let name = t!("track.drum_channel").to_string();
                                    let resp =
                                        controls::switch(ui, &tokens, &mut d, name.as_str(), true);
                                    crate::widgets::hint::hover(
                                        ui.ctx(),
                                        &resp,
                                        crate::right_panel::info_panel::drum_ui::hover_text(
                                            &drum_view,
                                        ),
                                    );
                                    if d != before {
                                        drum_action = Some(Some(d));
                                    } else if resp.secondary_clicked()
                                        && drum_view.default_override.is_some()
                                    {
                                        drum_action = Some(None);
                                    }
                                    if drum_view.default_override.is_some() {
                                        let label = t!("track.drum_default_clear").to_string();
                                        let clear = controls::icon_button_sized(
                                            ui, &tokens, ICON_CLOSE, &label, false, true, 16.0,
                                        );
                                        crate::widgets::hint::hover(ui.ctx(), &clear, &label);
                                        if clear.clicked() {
                                            drum_action = Some(None);
                                        }
                                    }
                                    if let Some(loc) =
                                        crate::right_panel::info_panel::drum_ui::locate_of(
                                            &drum_view,
                                        )
                                    {
                                        let label = t!("track.drum_locate").to_string();
                                        let icon = controls::icon_button_sized(
                                            ui,
                                            &tokens,
                                            ICON_LOCATION_ON,
                                            &label,
                                            false,
                                            true,
                                            16.0,
                                        );
                                        crate::widgets::hint::hover(ui.ctx(), &icon, &label);
                                        if icon.clicked() {
                                            locate_action = Some(loc);
                                        }
                                    }
                                });
                            });

                            // ── 此通道内置音源音色库入口 ──
                            cells.child_centered(4, |ui| {
                                let label = t!("soundfont.title").to_string();
                                let resp = controls::icon_button_sized(
                                    ui,
                                    &tokens,
                                    ICON_LIBRARY_MUSIC,
                                    label.as_str(),
                                    false,
                                    true,
                                    20.0,
                                );
                                crate::widgets::hint::hover(ui.ctx(), &resp, label.as_str());
                                if resp.clicked() {
                                    open_sf = true;
                                }
                            });
                        });

                        if let Some(loc) = locate_action {
                            out.locate = Some(loc);
                        }
                        if let Some(value) = drum_action {
                            if let Some(p) = pending.take() {
                                commit_pending(doc, p, &mut out);
                            }
                            let before = doc.capture_snapshot();
                            if let Some(action) = doc.set_channel_drum_default(ch, value) {
                                doc.push_undo(action, t!("undo.edit_track_info").as_ref(), before);
                                out.model_changed = true;
                            }
                        }
                        if select_clicked {
                            doc.edit.track_selected.clear();
                            for &ti in &row.tracks {
                                doc.edit.track_selected.insert(ti as u16);
                            }
                        }
                        if open_sf {
                            out.open_synth_config = Some(ch);
                        }

                        let pending_for_row = pending.is_some_and(|p| p.channel == ch);
                        if pending_for_row || changed {
                            active_edit |= active;
                        }
                        if changed {
                            let new_value = if follow { None } else { Some(next) };
                            if new_value != model_current {
                                if let Some(old) = pending
                                    && old.channel != ch
                                {
                                    commit_pending(doc, old, &mut out);
                                }
                                pending = Some(PendingInstrument {
                                    doc_id: doc.doc_id,
                                    channel: ch,
                                    value: new_value,
                                });
                            } else if pending_for_row {
                                // 拖回原值：丢弃预览，不产生撤销。
                                pending = None;
                            }
                        }
                    }
                });
        });

        // 指针已松开且无输入框聚焦：一次性提交未完成的编辑。
        if pending.is_some()
            && !active_edit
            && let Some(p) = pending.take()
        {
            commit_pending(doc, p, &mut out);
        }
    });

    ui.data_mut(|d| d.insert_temp(pending_id, pending));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use egui_kittest::kittest::Queryable;
    use yinhe_core::TrackData;

    fn document_with_channels(channels: &[(u8, u8)]) -> Document {
        let mut doc = Document::empty();
        let conductor = doc.data.model.tracks[0].as_ref().clone();
        let mut tracks = vec![Arc::new(conductor)];
        for &(port, ch) in channels {
            let mut t = TrackData::new(port, ch);
            t.name = format!("T{}", tracks.len());
            tracks.push(Arc::new(t));
        }
        let model = Arc::make_mut(&mut doc.data.model);
        model.tracks = tracks;
        doc.edit.track_cache.conductor_idx = Some(0);
        doc.edit.track_selected.clear();
        doc
    }

    /// 只列实际使用的 MIDI 源通道，按源通道号排序并去重。
    #[test]
    fn collects_unique_used_midi_channels_sorted() {
        let doc = document_with_channels(&[(0, 3), (0, 0), (0, 3), (1, 1)]);
        let rows = collect_channels(&doc);
        let channels: Vec<u8> = rows.iter().map(|r| r.channel).collect();
        assert_eq!(channels, vec![0, 3, 17], "A01 / A04 / B02");
        assert_eq!(rows[0].tracks.len(), 1);
        assert_eq!(rows[1].tracks.len(), 2, "同通道多轨共享一行");
    }

    fn harness(doc: Document) -> egui_kittest::Harness<'static, Document> {
        egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(360.0, 300.0))
            .build_ui_state(
                |ui, doc: &mut Document| {
                    crate::ui_kit::control::compact_scope(ui, |ui| {
                        let _ = show(ui, doc);
                    });
                },
                doc,
            )
    }

    fn click(h: &mut egui_kittest::Harness<'_, Document>, pos: egui::Pos2) {
        h.event(egui::Event::PointerMoved(pos));
        h.step();
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        h.step();
    }

    /// 鼓通道开关点击：写入频道默认乐器、只产生一次撤销，并上报模型改动。
    #[test]
    fn drum_switch_commits_one_undo_step() {
        let doc = document_with_channels(&[(0, 0)]);
        let mut h = harness(doc);
        h.step();
        h.step();
        let before = h.state().history.past_len();
        let label = t!("track.drum_channel").to_string();
        let center = h
            .query_by_role_and_label(egui::Role::CheckBox, &label)
            .expect("行内应有鼓通道开关")
            .rect()
            .center();
        click(&mut h, center);
        let slot = h.state().data.model.channel_instruments[0];
        assert_eq!(
            slot.map(|i| i.is_drum),
            Some(true),
            "点击鼓通道应写入 default instrument"
        );
        assert_eq!(
            h.state().history.past_len(),
            before + 1,
            "一次开关点击只产生一条撤销"
        );
        // 再点一次：取消鼓通道（保持覆盖，写回 is_drum=false）。
        let center = h
            .query_by_role_and_label(egui::Role::CheckBox, &label)
            .expect("行内应有鼓通道开关")
            .rect()
            .center();
        click(&mut h, center);
        assert_eq!(
            h.state().data.model.channel_instruments[0].map(|i| i.is_drum),
            Some(false)
        );
        assert_eq!(h.state().history.past_len(), before + 2);
    }

    /// 黑乐谱工作区的 `Channel` 标签渲染通道面板（标题「通道」），
    /// 而不再渲染 DAW 的单通道属性。
    #[test]
    fn black_midi_channel_tab_renders_channels_panel() {
        use crate::panel_state::{InfoContent, RightTab};
        use crate::right_panel::event_browser::EventBrowserState;
        use yinhe_editor_core::profile::Profile;
        use yinhe_editor_core::right_panel_layout::{PanelColumn, PanelKind, RightPanelLayout};

        struct State {
            doc: Document,
            layout: RightPanelLayout,
            other: RightPanelLayout,
            tab: Option<RightTab>,
            info: Option<InfoContent>,
            browser: EventBrowserState,
        }

        let doc = document_with_channels(&[(0, 0), (0, 4)]);
        let layout = RightPanelLayout {
            columns: vec![PanelColumn::single(PanelKind::Channel)],
        };
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(320.0, 300.0))
            .build_ui_state(
                |ui, state: &mut State| {
                    let State {
                        doc,
                        layout,
                        other,
                        tab,
                        info,
                        browser,
                    } = state;
                    let mut width = 320.0;
                    let _ = crate::right_panel::show(
                        ui,
                        ui.max_rect(),
                        &mut width,
                        tab,
                        layout,
                        other,
                        false,
                        Profile::BlackMidi,
                        Some(doc),
                        None,
                        None,
                        browser,
                        info,
                        None,
                    );
                },
                State {
                    doc,
                    layout,
                    other: RightPanelLayout::default(),
                    tab: Some(RightTab::Info),
                    info: None,
                    browser: EventBrowserState::default(),
                },
            );
        h.step();
        h.step();
        let tab_label = t!("panel.section.channels").to_string();
        assert!(
            h.query_all_by_role_and_label(egui::Role::Tab, &tab_label)
                .next()
                .is_some(),
            "黑乐谱下 Channel 标签标题应为「通道」"
        );
        assert!(
            h.query_all_by_role_and_label(egui::Role::CheckBox, t!("track.drum_channel").as_ref())
                .next()
                .is_some(),
            "通道面板应渲染每通道的鼓开关"
        );
        assert!(
            h.query_all_by_label("A05").next().is_some(),
            "应列出实际使用的源通道 A05"
        );
    }

    /// 通道面板共享 PC 选择器：直接从弹层内拖动 MSB，关闭弹层后只压一条撤销。
    #[test]
    fn drag_bank_msb_commits_single_undo_step() {
        let mut doc = document_with_channels(&[(0, 0)]);
        // 关闭「跟随 MIDI」，让 PC 选择器可编辑。
        doc.set_channel_instrument(0, Some(ChannelInstrument::default()));
        let mut h = harness(doc);
        h.step();
        h.step();
        let combo_center = h.get_by_role(egui::Role::ComboBox).rect().center();
        click(&mut h, combo_center);
        let label = t!("track.bank_msb").to_string();
        let center = {
            use egui_kittest::kittest::NodeT as _;
            h.query_all_by_role(egui::Role::SpinButton)
                .find(|n| {
                    n.accesskit_node()
                        .label()
                        .is_some_and(|l| l.starts_with(label.as_str()))
                })
                .expect("选择器弹层内应有 Bank MSB 数字框")
                .rect()
                .center()
        };
        let before = h.state().history.past_len();
        h.event(egui::Event::PointerMoved(center));
        h.step();
        h.event(egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        let end = center + egui::vec2(80.0, 0.0);
        for step in 1..=8 {
            let t = step as f32 / 8.0;
            h.event(egui::Event::PointerMoved(center + (end - center) * t));
            h.step();
        }
        h.event(egui::Event::PointerButton {
            pos: end,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        h.key_press(egui::Key::Escape);
        h.step();
        h.step();
        let slot = h.state().data.model.channel_instruments[0].expect("应写入默认乐器");
        assert!(slot.bank_msb > 0, "拖动后 Bank MSB 应改变：{slot:?}");
        assert_eq!(
            h.state().history.past_len(),
            before + 1,
            "持续拖动只应产生一条撤销"
        );
    }
}
