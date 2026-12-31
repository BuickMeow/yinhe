//! 统一事件时间线：选中轨道（或全局）的所有事件按 tick 混合排序显示。

use std::cell::RefCell;
use std::sync::Arc;

use eframe::egui;
use egui_extras::{Column, TableBuilder};
use rust_i18n::t;
use yinhe_editor_core::document::Document;
use yinhe_theme::AutomationTargetLabel;

use super::bar_lookup::BarLookup;
use super::state::{EventBrowserState, EventFilter, JumpRequest, SysexRequest};
use yinhe_types::{SysexCategory, SysexVendor, interpret_sysex};

#[derive(Clone)]
enum EventKind {
    Note {
        key: u8,
        velocity: u8,
        end_tick: u32,
    },
    Pc {
        program: u8,
        bank_msb: u8,
        bank_lsb: u8,
        track: u16,
        occurrence: u16,
    },
    Automation {
        label: String,
        value: String,
    },
    Lyric(String),
    Chord(String),
    Tempo(f32),
    TimeSig(u8, u8),
    KeySig(u8, String),
    Marker(String),
    Sysex {
        id: u32,
        detail: String,
    },
}

#[derive(Clone)]
struct UnifiedEvent {
    tick: u32,
    kind: EventKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SysexMenuAction {
    Edit,
    Copy,
    Paste,
    Delete,
}

struct CacheEntry {
    doc_id: u64,
    scope: Option<u16>,
    revision: u64,
    filter: EventFilter,
    automation_target: Option<yinhe_types::AutomationTarget>,
    events: Vec<UnifiedEvent>,
}

thread_local! {
    static CACHE: RefCell<Option<CacheEntry>> = const { RefCell::new(None) };
}

const ROOT_NAMES: [&str; 12] = [
    "C", "C#/Db", "D", "D#/Eb", "E", "F", "F#/Gb", "G", "G#/Ab", "A", "A#/Bb", "B",
];

/// 事件表数据行高（逻辑像素）：比常规列表行 32 紧凑，便于同屏查看大量事件。
pub(crate) const EVENT_ROW_H: f32 = 22.0;

fn sysex_detail(status: u8, track: u16, port: u8, data: &[u8], global: bool) -> String {
    let info = interpret_sysex(status, data);
    let summary = crate::sysex_text::summary_from_info(&info);
    let status_label = if status == 0xF0 { "F0" } else { "F7" };
    let preview_len = data.len().min(12);
    let mut hex = yinhe_types::format_hex_bytes(&data[..preview_len]);
    if data.len() > preview_len {
        hex.push_str(" …");
    }
    if global {
        format!(
            "T{track} P{port} · {summary} · {status_label} · {} B · {hex}",
            data.len()
        )
    } else {
        format!("{summary} · {status_label} · {} B · {hex}", data.len())
    }
}

fn build_events(
    doc: &Document,
    scope: Option<u16>,
    filter: EventFilter,
    automation_target: Option<&yinhe_types::AutomationTarget>,
) -> Vec<UnifiedEvent> {
    let model = &doc.data.model;
    let mut out = Vec::new();
    // 选中自动化轨时自动只显示该目标的事件（覆盖其它类型勾选）；
    // 每个自动化轨只有一种事件，所以选中哪个自动化轨就只看哪类事件。
    if let Some(target) = automation_target {
        if *target == yinhe_types::AutomationTarget::Tempo {
            for e in &model.conductor.tempo.events {
                out.push(UnifiedEvent {
                    tick: e.tick,
                    kind: EventKind::Tempo(e.value),
                });
            }
        } else if let Some(track_idx) = scope
            && let Some(track) = model.tracks.get(track_idx as usize)
            && let Some(lane) = track.automation_lanes.iter().find(|l| &l.target == target)
        {
            let label = lane.target.display_name();
            for e in &lane.events {
                out.push(UnifiedEvent {
                    tick: e.tick,
                    kind: EventKind::Automation {
                        label: label.clone(),
                        value: yinhe_types::midi_value::format_target_value(&lane.target, e.value)
                            .text(),
                    },
                });
            }
        }
        out.sort_by_key(|e| e.tick);
        return out;
    }
    let push_sysex =
        |out: &mut Vec<UnifiedEvent>, e: &yinhe_core::SysexEvent, port: u8, global: bool| {
            if !filter.sysex {
                return;
            }
            if filter.sysex_track.is_some_and(|t| t != e.track)
                || filter.sysex_port.is_some_and(|p| p != port)
                || filter.sysex_tick_min.is_some_and(|t| e.tick < t)
                || filter.sysex_tick_max.is_some_and(|t| e.tick > t)
            {
                return;
            }
            let info = interpret_sysex(e.status, &e.data);
            if filter.sysex_vendor.is_some_and(|v| match (v, info.vendor) {
                (SysexVendor::Unknown(_), SysexVendor::Unknown(_)) => false,
                _ => v != info.vendor,
            }) || filter.sysex_category.is_some_and(|c| c != info.category())
            {
                return;
            }
            out.push(UnifiedEvent {
                tick: e.tick,
                kind: EventKind::Sysex {
                    id: e.id,
                    detail: sysex_detail(e.status, e.track, port, &e.data, global),
                },
            });
        };
    match scope {
        Some(track_idx) => {
            let Some(track) = model.tracks.get(track_idx as usize) else {
                return out;
            };
            if filter.notes {
                for (key, bucket) in model.notes.iter().enumerate() {
                    if !model.bucket_track_stats[key].contains_key(&track_idx) {
                        continue;
                    }
                    for n in bucket.iter().filter(|n| n.track == track_idx) {
                        out.push(UnifiedEvent {
                            tick: n.start_tick,
                            kind: EventKind::Note {
                                key: key as u8,
                                velocity: n.velocity,
                                end_tick: n.end_tick,
                            },
                        });
                    }
                }
            }
            if filter.pc {
                let mut prev_tick: Option<u32> = None;
                let mut occurrence = 0u16;
                for e in &track.program_change {
                    if prev_tick == Some(e.tick) {
                        occurrence = occurrence.saturating_add(1);
                    } else {
                        prev_tick = Some(e.tick);
                        occurrence = 0;
                    }
                    out.push(UnifiedEvent {
                        tick: e.tick,
                        kind: EventKind::Pc {
                            program: e.program,
                            bank_msb: e.bank_msb,
                            bank_lsb: e.bank_lsb,
                            track: track_idx,
                            occurrence,
                        },
                    });
                }
            }
            if filter.automation {
                for lane in &track.automation_lanes {
                    let label = lane.target.display_name();
                    for e in &lane.events {
                        out.push(UnifiedEvent {
                            tick: e.tick,
                            kind: EventKind::Automation {
                                label: label.clone(),
                                value: yinhe_types::midi_value::format_target_value(
                                    &lane.target,
                                    e.value,
                                )
                                .text(),
                            },
                        });
                    }
                }
            }
            for e in &model.sysex_events {
                if e.track == track_idx {
                    push_sysex(&mut out, e, track.port, false);
                }
            }
            if filter.text {
                for e in &track.lyrics {
                    out.push(UnifiedEvent {
                        tick: e.tick,
                        kind: EventKind::Lyric(e.text.clone()),
                    });
                }
                for e in &track.chord {
                    out.push(UnifiedEvent {
                        tick: e.tick,
                        kind: EventKind::Chord(e.text.clone()),
                    });
                }
            }
        }
        None => {
            let c = &model.conductor;
            if filter.tempo {
                for e in &c.tempo.events {
                    out.push(UnifiedEvent {
                        tick: e.tick,
                        kind: EventKind::Tempo(e.value),
                    });
                }
            }
            if filter.time_sig {
                for e in &c.time_sig {
                    out.push(UnifiedEvent {
                        tick: e.tick,
                        kind: EventKind::TimeSig(
                            e.numerator,
                            1u16.checked_shl(u32::from(e.denominator)).unwrap_or(0) as u8,
                        ),
                    });
                }
            }
            if filter.key_sig {
                for e in &c.key_sig {
                    out.push(UnifiedEvent {
                        tick: e.tick,
                        kind: EventKind::KeySig(e.root % 12, e.scale.english_name().to_string()),
                    });
                }
            }
            if filter.markers {
                for e in &c.markers {
                    out.push(UnifiedEvent {
                        tick: e.tick,
                        kind: EventKind::Marker(e.text.clone()),
                    });
                }
            }
            if filter.text {
                for e in &c.lyrics {
                    out.push(UnifiedEvent {
                        tick: e.tick,
                        kind: EventKind::Lyric(e.text.clone()),
                    });
                }
                for e in &c.chord {
                    out.push(UnifiedEvent {
                        tick: e.tick,
                        kind: EventKind::Chord(e.text.clone()),
                    });
                }
            }
            // 全局视角包含所有轨道的 SysEx，便于跨轨按端口/厂商/类型检索。
            if filter.sysex {
                for e in &model.sysex_events {
                    let port = model
                        .tracks
                        .get(usize::from(e.track))
                        .map(|t| t.port)
                        .unwrap_or(0);
                    push_sysex(&mut out, e, port, true);
                }
            }
        }
    }
    out.sort_by_key(|e| e.tick);
    out
}

fn with_events<R>(
    doc: &mut Document,
    scope: Option<u16>,
    filter: EventFilter,
    automation_target: Option<&yinhe_types::AutomationTarget>,
    f: impl FnOnce(&mut Document, &[UnifiedEvent]) -> R,
) -> R {
    let doc_id = doc.doc_id;
    let revision = doc.data.revision;
    let automation_target = automation_target.cloned();
    let mut entry = CACHE.with(|c| c.borrow_mut().take());
    let valid = matches!(
        &entry,
        Some(e) if e.doc_id == doc_id
            && e.scope == scope
            && e.revision == revision
            && e.filter == filter
            && e.automation_target == automation_target
    );
    if !valid {
        entry = Some(CacheEntry {
            doc_id,
            scope,
            revision,
            filter,
            automation_target: automation_target.clone(),
            events: build_events(doc, scope, filter, automation_target.as_ref()),
        });
    }
    let result = match &entry {
        Some(e) => f(doc, &e.events),
        None => f(doc, &[]),
    };
    CACHE.with(|c| *c.borrow_mut() = entry);
    result
}

fn maintain_state(doc: &mut Document, state: &mut EventBrowserState) {
    if state.last_doc_id != Some(doc.doc_id) {
        state.last_doc_id = Some(doc.doc_id);
        state.selected_sysex.clear();
        state.sysex_request = None;
    }
    let main = doc.edit.main_track();
    let tracks_len = doc.data.model.tracks.len();
    if !state.track_initialized || main != state.last_main_track {
        state.selected_track = main.or_else(|| (tracks_len > 0).then_some(0));
        state.last_main_track = main;
        state.track_initialized = true;
    }
    if let Some(idx) = state.selected_track
        && idx as usize >= tracks_len
    {
        state.selected_track = main.or_else(|| (tracks_len > 0).then_some(0));
    }
    state.fingerprint = Some(doc.data.revision);
}

/// 事件表当前应自动套用的自动化目标。
///
/// 选中某个自动化轨后，表内只看该自动化目标的事件；切换/取消自动化轨时立即
/// 把 scope 与目标同步到新选择，不依赖漏斗菜单里的手动开关。
fn sync_auto_automation_filter(
    doc: &Document,
    state: &mut EventBrowserState,
) -> Option<yinhe_types::AutomationTarget> {
    let current = doc
        .edit
        .arr_am_selected
        .iter()
        .min_by_key(|(track, target)| (*track, target.clone()))
        .map(|(track, target)| (*track, target.clone()));
    if current != state.last_auto_automation {
        if let Some((track, _)) = &current {
            state.selected_track = Some(*track);
        }
        state.last_auto_automation = current.clone();
    }
    current.map(|(_, target)| target)
}

/// 「事件」选项卡：统一时间线 + 轨道选择 + 漏斗筛选。返回跳转请求。
pub fn show_events(
    ui: &mut egui::Ui,
    doc: Option<&mut Document>,
    state: &mut EventBrowserState,
) -> Option<JumpRequest> {
    let Some(doc) = doc else {
        crate::widgets::hint::empty_hint(ui, t!("panel.select_event_hint").as_ref());
        return None;
    };
    crate::widgets::hint::region_hint(ui, t!("hint.panel.event_table"));
    maintain_state(doc, state);
    let auto_automation = sync_auto_automation_filter(doc, state);
    let bar_lookup = BarLookup::build(
        doc.data.model.meta.ppq,
        doc.data.model.tempo_map.time_sig_default.0,
        &super::bar_lookup::ts_changes(&doc.data.model),
    );

    // ── 顶部：轨道选择 + 漏斗筛选 ──
    let row_h = crate::ui_kit::control::h(ui.ctx());
    let gap = crate::scaling::scaled_font(ui.ctx(), crate::theme::GAP);
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), row_h),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = gap;
            let global_label = t!("event_browser.scope.global").to_string();
            let current = match state.selected_track {
                Some(i) => doc
                    .data
                    .model
                    .tracks
                    .get(i as usize)
                    .map(|tr| {
                        if tr.name.is_empty() {
                            t!("event_browser.track_unnamed", n = i).to_string()
                        } else {
                            tr.name.clone()
                        }
                    })
                    .unwrap_or_else(|| t!("event_browser.track_unnamed", n = i).to_string()),
                None => global_label.clone(),
            };
            let icon_w = row_h;
            let combo_w = (ui.available_width() - icon_w * 2.0 - gap * 2.0).max(40.0);
            crate::ui_kit::compat::combo_box(ui, "eb_track_scope", current, combo_w, |ui| {
                if crate::ui_kit::compat::combo_item(
                    ui,
                    state.selected_track.is_none(),
                    global_label.as_str(),
                )
                .clicked()
                {
                    state.selected_track = None;
                }
                for (i, track) in doc.data.model.tracks.iter().enumerate() {
                    let name = &track.name;
                    let label = if name.is_empty() {
                        t!("event_browser.track_unnamed", n = i).to_string()
                    } else {
                        name.clone()
                    };
                    if crate::ui_kit::compat::combo_item(
                        ui,
                        state.selected_track == Some(i as u16),
                        label,
                    )
                    .clicked()
                    {
                        state.selected_track = Some(i as u16);
                    }
                }
            });
            let add_resp = crate::ui_kit::compat::flat_button_filled_ghost(
                ui,
                egui_material_icons::icons::ICON_ADD
                    .rich_text()
                    .size(crate::scaling::scaled_font(
                        ui.ctx(),
                        crate::theme::ICON_BTN_FONT,
                    ))
                    .color(crate::theme::text_secondary()),
                egui::vec2(icon_w, row_h),
                None,
                true,
            );
            crate::widgets::hint::hover(ui.ctx(), &add_resp, t!("sysex.add_title"));
            if add_resp.clicked() {
                let tick = doc.edit.cursor_tick.map(|t| t.max(0.0) as u32).unwrap_or(0);
                let track = state
                    .selected_track
                    .or_else(|| doc.edit.main_track())
                    .unwrap_or(0);
                state.sysex_request = Some(SysexRequest::Add { tick, track });
            }
            let active = !state.filter.is_all() || auto_automation.is_some();
            let color = if active {
                crate::theme::accent()
            } else {
                crate::theme::text_secondary()
            };
            let resp = crate::ui_kit::compat::flat_button_filled_ghost(
                ui,
                egui_material_icons::icons::ICON_FILTER_ALT
                    .rich_text()
                    .size(crate::scaling::scaled_font(
                        ui.ctx(),
                        crate::theme::ICON_BTN_FONT,
                    ))
                    .color(color),
                egui::vec2(icon_w, row_h),
                active.then_some(crate::theme::accent_soft()),
                true,
            );
            crate::widgets::hint::hover(ui.ctx(), &resp, t!("event_browser.filter.title"));
            let filter_labels = [
                t!("event_browser.filter.notes"),
                t!("event_browser.filter.automation"),
                t!("event_browser.filter.pc"),
                t!("event_browser.filter.text"),
                t!("event_browser.filter.tempo"),
                t!("event_browser.filter.timesig"),
                t!("event_browser.filter.keysig"),
                t!("event_browser.filter.markers"),
                t!("event_browser.filter.sysex"),
            ];
            let width = filter_labels
                .iter()
                .map(|label| {
                    crate::widgets::menu::measure_item_width(ui.ctx(), label.as_ref(), None)
                        + crate::scaling::scaled_font(ui.ctx(), 20.0)
                })
                .fold(0.0, f32::max);
            let width = width.max(crate::scaling::scaled_font(ui.ctx(), 250.0));
            let width = crate::ui_kit::popup::clamp_width(ui.ctx(), width);
            egui::Popup::from_toggle_button_response(&resp)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .width(width)
                .show(|ui| {
                    crate::ui_kit::popup::fit_width(ui, width);
                    crate::widgets::menu::popup_scroll(
                        ui,
                        ("event_filter_scroll", resp.id),
                        |ui| {
                            ui.label(t!("event_browser.filter.title"));
                            let f = &mut state.filter;
                            crate::ui_kit::compat::checkbox(
                                ui,
                                &mut f.notes,
                                t!("event_browser.filter.notes"),
                            );
                            crate::ui_kit::compat::checkbox(
                                ui,
                                &mut f.automation,
                                t!("event_browser.filter.automation"),
                            );
                            crate::ui_kit::compat::checkbox(
                                ui,
                                &mut f.pc,
                                t!("event_browser.filter.pc"),
                            );
                            crate::ui_kit::compat::checkbox(
                                ui,
                                &mut f.text,
                                t!("event_browser.filter.text"),
                            );
                            ui.separator();
                            crate::ui_kit::compat::checkbox(
                                ui,
                                &mut f.tempo,
                                t!("event_browser.filter.tempo"),
                            );
                            crate::ui_kit::compat::checkbox(
                                ui,
                                &mut f.time_sig,
                                t!("event_browser.filter.timesig"),
                            );
                            crate::ui_kit::compat::checkbox(
                                ui,
                                &mut f.key_sig,
                                t!("event_browser.filter.keysig"),
                            );
                            crate::ui_kit::compat::checkbox(
                                ui,
                                &mut f.markers,
                                t!("event_browser.filter.markers"),
                            );
                            ui.separator();
                            crate::ui_kit::compat::checkbox(
                                ui,
                                &mut f.sysex,
                                t!("event_browser.filter.sysex"),
                            );
                            if f.sysex {
                                crate::ui_kit::compat::form_row(
                                    ui,
                                    t!("event_browser.filter.sysex_tick_min").as_ref(),
                                    |ui| {
                                        let w = (ui.available_width()
                                            / crate::ui_kit::tokens::Tokens::active(ui.ctx())
                                                .factor)
                                            .max(1.0);
                                        let tokens =
                                            crate::ui_kit::tokens::Tokens::active(ui.ctx());
                                        let _ = crate::ui_kit::controls::text_field(
                                            ui,
                                            &tokens,
                                            &mut state.sysex_tick_min_text,
                                            w,
                                            "",
                                            "eb_sysex_tick_min_filter",
                                            true,
                                        );
                                    },
                                );
                                f.sysex_tick_min =
                                    state.sysex_tick_min_text.trim().parse::<u32>().ok();
                                crate::ui_kit::compat::form_row(
                                    ui,
                                    t!("event_browser.filter.sysex_tick_max").as_ref(),
                                    |ui| {
                                        let tokens =
                                            crate::ui_kit::tokens::Tokens::active(ui.ctx());
                                        let w = (ui.available_width() / tokens.factor).max(1.0);
                                        let _ = crate::ui_kit::controls::text_field(
                                            ui,
                                            &tokens,
                                            &mut state.sysex_tick_max_text,
                                            w,
                                            "",
                                            "eb_sysex_tick_max_filter",
                                            true,
                                        );
                                    },
                                );
                                // 空字符串表示不限；非空但无法解析时不应用范围上限。
                                f.sysex_tick_max = if state.sysex_tick_max_text.trim().is_empty() {
                                    None
                                } else {
                                    state.sysex_tick_max_text.trim().parse::<u32>().ok()
                                };
                                let track_options: Vec<(Option<u16>, String)> = std::iter::once((
                                    None,
                                    t!("event_browser.filter.sysex_all_tracks").to_string(),
                                ))
                                .chain(doc.data.model.tracks.iter().enumerate().map(|(i, tr)| {
                                    let label = if tr.name.is_empty() {
                                        t!("event_browser.track_unnamed", n = i).to_string()
                                    } else {
                                        tr.name.clone()
                                    };
                                    (Some(i as u16), label)
                                }))
                                .collect();
                                crate::ui_kit::compat::form_row(
                                    ui,
                                    t!("event_browser.filter.sysex_track").as_ref(),
                                    |ui| {
                                        let _ = crate::ui_kit::compat::combo_select(
                                            ui,
                                            "eb_sysex_track_filter",
                                            &mut f.sysex_track,
                                            ui.available_width(),
                                            &track_options,
                                        );
                                    },
                                );
                                let port_options: Vec<(Option<u8>, String)> = std::iter::once((
                                    None,
                                    t!("event_browser.filter.sysex_all_ports").to_string(),
                                ))
                                .chain((0..=15u8).map(|p| (Some(p), format!("Port {p}"))))
                                .collect();
                                crate::ui_kit::compat::form_row(
                                    ui,
                                    t!("event_browser.filter.sysex_port").as_ref(),
                                    |ui| {
                                        let _ = crate::ui_kit::compat::combo_select(
                                            ui,
                                            "eb_sysex_port_filter",
                                            &mut f.sysex_port,
                                            ui.available_width(),
                                            &port_options,
                                        );
                                    },
                                );
                                let vendor_options: Vec<(Option<SysexVendor>, String)> =
                                    std::iter::once((
                                        None,
                                        t!("event_browser.filter.sysex_all_vendors").to_string(),
                                    ))
                                    .chain(
                                        [
                                            SysexVendor::UniversalNonRealtime,
                                            SysexVendor::UniversalRealtime,
                                            SysexVendor::Roland,
                                            SysexVendor::Yamaha,
                                            SysexVendor::Korg,
                                            SysexVendor::Casio,
                                            SysexVendor::Unknown(0),
                                            SysexVendor::None,
                                        ]
                                        .into_iter()
                                        .map(|v| (Some(v), crate::sysex_text::vendor_label(v))),
                                    )
                                    .collect();
                                crate::ui_kit::compat::form_row(
                                    ui,
                                    t!("event_browser.filter.sysex_vendor").as_ref(),
                                    |ui| {
                                        let _ = crate::ui_kit::compat::combo_select(
                                            ui,
                                            "eb_sysex_vendor_filter",
                                            &mut f.sysex_vendor,
                                            ui.available_width(),
                                            &vendor_options,
                                        );
                                    },
                                );
                                let category_options: Vec<(Option<SysexCategory>, String)> =
                                    std::iter::once((
                                        None,
                                        t!("event_browser.filter.sysex_all_categories").to_string(),
                                    ))
                                    .chain(
                                        [
                                            SysexCategory::GmReset,
                                            SysexCategory::GsReset,
                                            SysexCategory::XgReset,
                                            SysexCategory::MasterVolume,
                                            SysexCategory::RhythmPart,
                                            SysexCategory::PartMapping,
                                            SysexCategory::RolandDt1,
                                            SysexCategory::Escape,
                                            SysexCategory::Unknown,
                                        ]
                                        .into_iter()
                                        .map(|c| (Some(c), crate::sysex_text::category_label(c))),
                                    )
                                    .collect();
                                crate::ui_kit::compat::form_row(
                                    ui,
                                    t!("event_browser.filter.sysex_category").as_ref(),
                                    |ui| {
                                        let _ = crate::ui_kit::compat::combo_select(
                                            ui,
                                            "eb_sysex_category_filter",
                                            &mut f.sysex_category,
                                            ui.available_width(),
                                            &category_options,
                                        );
                                    },
                                );
                            }
                        },
                    );
                });
        },
    );
    ui.add_space(crate::scaling::scaled_font(ui.ctx(), crate::theme::GAP_SM));

    let scope = state.selected_track;
    let filter = state.filter;
    let clicked = Arc::new(std::sync::Mutex::new(None::<(u32, Option<(u16, u8)>)>));
    let clicked_cb = clicked.clone();
    let pc_edit = Arc::new(std::sync::Mutex::new(None::<super::state::PcEditRequest>));
    let pc_edit_write = pc_edit.clone();
    let sysex_request_slot = Arc::new(std::sync::Mutex::new(None::<SysexRequest>));
    let sysex_request_write = sysex_request_slot.clone();
    let selected_slot = Arc::new(std::sync::Mutex::new(state.selected_sysex.clone()));
    let selected_write = selected_slot.clone();
    let clipboard_non_empty = !state.sysex_clipboard.is_empty();
    with_events(
        doc,
        scope,
        filter,
        auto_automation.as_ref(),
        |doc, events| {
            if events.is_empty() {
                crate::widgets::hint::empty_hint(ui, t!("event_browser.empty_events").as_ref());
                return;
            }
            let event_count = events.len();
            let header_h = crate::ui_kit::control::h(ui.ctx());
            let body_h = crate::scaling::scaled_font(ui.ctx(), EVENT_ROW_H);
            let font = egui::FontId::proportional(crate::scaling::scaled_font(
                ui.ctx(),
                crate::theme::BODY_FONT,
            ));
            crate::right_panel::panel_ui::row_card(ui, |ui| {
                // 事件表行高即数据行高：去掉 egui 表格默认的上下各 2px 单元格外边距。
                ui.visuals_mut().table.cell_margin = egui::Margin::symmetric(
                    crate::ui_kit::tokens::Tokens::active(ui.ctx())
                        .px(4.0)
                        .round() as i8,
                    0,
                );
                let tb = TableBuilder::new(ui)
                    .id_salt("eb_unified")
                    .striped(true)
                    .resizable(true)
                    .sense(egui::Sense::click())
                    .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                    .column(Column::initial(54.0).at_least(46.0).clip(true))
                    .column(Column::initial(62.0).at_least(52.0).clip(true))
                    .column(Column::remainder().clip(true));
                tb.header(header_h, |mut h| {
                    for (col_idx, label) in [
                        t!("event_browser.header.position").to_string(),
                        t!("event_browser.column.type").to_string(),
                        t!("event_browser.column.detail").to_string(),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        h.col(|ui| {
                            let layout = if col_idx == 0 {
                                egui::Layout::right_to_left(egui::Align::Center)
                            } else {
                                egui::Layout::left_to_right(egui::Align::Center)
                            };
                            ui.with_layout(layout, |ui| {
                                let text = crate::right_panel::panel_ui::kicker_rich_text(
                                    ui.ctx(),
                                    &label,
                                );
                                ui.add(egui::Label::new(text).truncate());
                            });
                        });
                    }
                })
                .body(|body| {
                    body.rows(body_h, event_count, |mut row| {
                        let ev = &events[row.index()];
                        let (type_label, detail) = match &ev.kind {
                            EventKind::Note {
                                key,
                                velocity,
                                end_tick,
                            } => (
                                t!("event_browser.title.notes").to_string(),
                                t!(
                                    "event_browser.detail.note",
                                    key = key,
                                    velocity = velocity,
                                    gate = end_tick.saturating_sub(ev.tick)
                                )
                                .to_string(),
                            ),
                            EventKind::Pc {
                                program,
                                bank_msb,
                                bank_lsb,
                                ..
                            } => (
                                t!("event_browser.title.program_change").to_string(),
                                if *bank_msb == 0xFF && *bank_lsb == 0xFF {
                                    t!("event_browser.detail.program", program = program)
                                        .to_string()
                                } else {
                                    format!(
                                        "{} · Bank {}:{}",
                                        t!("event_browser.detail.program", program = program),
                                        if *bank_msb == 0xFF {
                                            "–".to_string()
                                        } else {
                                            bank_msb.to_string()
                                        },
                                        if *bank_lsb == 0xFF {
                                            "–".to_string()
                                        } else {
                                            bank_lsb.to_string()
                                        }
                                    )
                                },
                            ),
                            EventKind::Automation { label, value } => {
                                (label.clone(), value.clone())
                            }
                            EventKind::Lyric(text) => {
                                (t!("event_browser.title.lyrics").to_string(), text.clone())
                            }
                            EventKind::Chord(text) => {
                                (t!("event_browser.title.chord").to_string(), text.clone())
                            }
                            EventKind::Tempo(bpm) => (
                                t!("event_browser.title.tempo").to_string(),
                                format!("{bpm:.2} BPM"),
                            ),
                            EventKind::TimeSig(num, den) => (
                                t!("event_browser.title.timesig").to_string(),
                                format!("{num}/{den}"),
                            ),
                            EventKind::KeySig(root, scale) => (
                                t!("event_browser.title.keysig").to_string(),
                                format!("{} {scale}", ROOT_NAMES[*root as usize % 12]),
                            ),
                            EventKind::Marker(text) => {
                                (t!("event_browser.title.marker").to_string(), text.clone())
                            }
                            EventKind::Sysex { detail, .. } => {
                                (t!("event_browser.filter.sysex").to_string(), detail.clone())
                            }
                        };
                        let sysex_selected = match &ev.kind {
                            EventKind::Sysex { id, .. } => selected_write
                                .lock()
                                .map(|g| g.contains(id))
                                .unwrap_or(false),
                            _ => false,
                        };
                        let detail_color = if sysex_selected {
                            crate::theme::accent()
                        } else {
                            crate::theme::text_secondary()
                        };
                        row.col(|ui| {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(bar_lookup.format(ev.tick))
                                                .size(font.size)
                                                .color(crate::theme::text_secondary()),
                                        )
                                        .truncate(),
                                    );
                                },
                            );
                        });
                        row.col(|ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(type_label)
                                        .size(font.size)
                                        .color(crate::theme::text_secondary()),
                                )
                                .truncate(),
                            );
                        });
                        row.col(|ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(detail)
                                        .size(font.size)
                                        .color(detail_color),
                                )
                                .truncate(),
                            );
                        });
                        let row_resp = row.response();
                        let row_resp = row_resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                        if row_resp.double_clicked() {
                            match &ev.kind {
                                EventKind::Pc {
                                    track, occurrence, ..
                                } => {
                                    *pc_edit_write.lock().unwrap() =
                                        Some(super::state::PcEditRequest {
                                            track: *track,
                                            tick: ev.tick,
                                            occurrence: *occurrence,
                                        });
                                }
                                EventKind::Sysex { id, .. } => {
                                    *sysex_request_write.lock().unwrap() =
                                        Some(SysexRequest::Edit { id: *id });
                                }
                                _ => {}
                            }
                        }
                        if row_resp.clicked() {
                            match &ev.kind {
                                EventKind::Sysex { id, .. } => {
                                    let modifiers = row_resp.ctx.input(|i| i.modifiers);
                                    if let Ok(mut sel) = selected_write.lock() {
                                        if modifiers.command || modifiers.shift {
                                            if let Some(pos) = sel.iter().position(|x| x == id) {
                                                sel.remove(pos);
                                            } else {
                                                sel.push(*id);
                                            }
                                        } else {
                                            *sel = vec![*id];
                                        }
                                    }
                                }
                                _ => {
                                    if let Ok(mut sel) = selected_write.lock() {
                                        sel.clear();
                                    }
                                }
                            }
                            let note = match ev.kind {
                                EventKind::Note { key, .. } => scope.map(|t| (t, key)),
                                _ => None,
                            };
                            *clicked_cb.lock().unwrap() = Some((ev.tick, note));
                        }
                        if let EventKind::Sysex { id, .. } = ev.kind {
                            if row_resp.secondary_clicked() {
                                let mut sel = selected_write.lock().unwrap();
                                if !sel.contains(&id) {
                                    *sel = vec![id];
                                }
                            }
                            let target_ids: Vec<u32> = {
                                let sel = selected_write.lock().unwrap();
                                if sel.contains(&id) && !sel.is_empty() {
                                    sel.clone()
                                } else {
                                    vec![id]
                                }
                            };
                            let cursor_tick =
                                doc.edit.cursor_tick.map(|t| t.max(0.0) as u32).unwrap_or(0);
                            if let Some(choice) =
                                crate::widgets::context_menu::show_for_response(&row_resp, || {
                                    use crate::menu_model::{Menu, MenuItem};
                                    let mut menu = Menu::new();
                                    menu.item(
                                        MenuItem::new(
                                            t!("sysex.menu.edit").to_string(),
                                            SysexMenuAction::Edit,
                                        )
                                        .icon(egui_material_icons::icons::ICON_EDIT),
                                    );
                                    menu.item(
                                        MenuItem::new(
                                            t!("sysex.menu.copy").to_string(),
                                            SysexMenuAction::Copy,
                                        )
                                        .icon(egui_material_icons::icons::ICON_CONTENT_COPY),
                                    );
                                    menu.item(
                                        MenuItem::new(
                                            t!("sysex.menu.paste").to_string(),
                                            SysexMenuAction::Paste,
                                        )
                                        .enabled(clipboard_non_empty),
                                    );
                                    menu.separator();
                                    menu.item(
                                        MenuItem::new(
                                            t!("sysex.menu.delete").to_string(),
                                            SysexMenuAction::Delete,
                                        )
                                        .icon(egui_material_icons::icons::ICON_DELETE),
                                    );
                                    menu
                                })
                            {
                                let request = match choice {
                                    SysexMenuAction::Edit => Some(SysexRequest::Edit { id }),
                                    SysexMenuAction::Copy => {
                                        Some(SysexRequest::Copy { ids: target_ids })
                                    }
                                    SysexMenuAction::Paste => Some(SysexRequest::Paste {
                                        tick: cursor_tick,
                                        target_track: scope,
                                    }),
                                    SysexMenuAction::Delete => {
                                        Some(SysexRequest::Delete { ids: target_ids })
                                    }
                                };
                                if let Some(request) = request {
                                    *sysex_request_write.lock().unwrap() = Some(request);
                                }
                            }
                        }
                    });
                });
            });
            ui.add_space(2.0);
            crate::right_panel::panel_ui::caption(
                ui,
                t!("panel.event_browser.caption", n = event_count).as_ref(),
            );
        },
    );
    let req = clicked.lock().ok().and_then(|mut g| g.take());
    if let Some(edit) = pc_edit.lock().ok().and_then(|mut g| g.take()) {
        state.pc_edit_request = Some(edit);
    }
    if let Ok(sel) = selected_slot.lock() {
        state.selected_sysex = sel.clone();
    }
    if let Some(request) = sysex_request_slot.lock().ok().and_then(|mut g| g.take()) {
        state.sysex_request = Some(request);
    }
    req.map(|(tick, note)| JumpRequest { tick, note })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unified_events_are_sorted_and_filtered() {
        let doc = yinhe_test_helpers::make_test_document();
        let all = build_events(&doc, Some(0), EventFilter::default(), None);
        assert!(all.windows(2).all(|w| w[0].tick <= w[1].tick));
        let f = EventFilter {
            notes: false,
            ..Default::default()
        };
        let no_notes = build_events(&doc, Some(0), f, None);
        assert!(
            no_notes
                .iter()
                .all(|e| !matches!(e.kind, EventKind::Note { .. }))
        );
    }

    /// 选中自动化轨后自动只显示该目标的事件；切换/取消后立即变化。
    #[test]
    fn automation_target_filter_keeps_only_that_target() {
        use yinhe_types::AutomationTarget;
        let mut doc = yinhe_test_helpers::make_test_document();
        let target = AutomationTarget::CC { controller: 7 };
        let track_idx = doc
            .data
            .model
            .tracks
            .iter()
            .position(|t| t.automation_lanes.iter().any(|l| l.target == target))
            .expect("测试模型应含 CC7 自动化");
        let filter = EventFilter::default();
        let events = build_events(&doc, Some(track_idx as u16), filter, Some(&target));
        assert_eq!(events.len(), 2, "只应保留 CC7 的两个锚点");
        assert!(events.iter().all(|e| match &e.kind {
            EventKind::Automation { label, .. } => label == &target.display_name(),
            _ => false,
        }));

        let mut state = EventBrowserState {
            selected_track: Some(0),
            ..Default::default()
        };
        doc.edit
            .arr_am_selected
            .insert((track_idx as u16, target.clone()));
        let auto = sync_auto_automation_filter(&doc, &mut state);
        assert_eq!(auto.as_ref(), Some(&target));
        assert_eq!(state.selected_track, Some(track_idx as u16));
        assert!(
            !build_events(
                &doc,
                state.selected_track,
                EventFilter::default(),
                auto.as_ref()
            )
            .iter()
            .any(|e| matches!(e.kind, EventKind::Note { .. }))
        );

        // 换另一个自动化目标 → 自动筛选立即跟着变。
        let other = AutomationTarget::CC { controller: 10 };
        doc.edit.arr_am_selected.clear();
        doc.edit
            .arr_am_selected
            .insert((track_idx as u16, other.clone()));
        let auto = sync_auto_automation_filter(&doc, &mut state);
        assert_eq!(auto.as_ref(), Some(&other));
        assert!(build_events(&doc, Some(track_idx as u16), filter, auto.as_ref()).is_empty());

        // 取消选中自动化轨 → 恢复普通类型筛选。
        doc.edit.arr_am_selected.clear();
        assert_eq!(sync_auto_automation_filter(&doc, &mut state), None);
    }

    /// Tempo 自动化轨自动筛选时走 Conductor tempo，不受 scope 影响。
    #[test]
    fn automation_target_filter_handles_tempo() {
        use yinhe_types::AutomationTarget;
        let doc = yinhe_test_helpers::make_test_document();
        let target = AutomationTarget::Tempo;
        let count = doc.data.model.conductor.tempo.events.len();
        let events = build_events(&doc, Some(0), EventFilter::default(), Some(&target));
        assert_eq!(events.len(), count);
        assert!(events.iter().all(|e| matches!(e.kind, EventKind::Tempo(_))));
    }

    #[test]
    fn sysex_events_filter_by_track_port_vendor_and_category() {
        let mut doc = yinhe_test_helpers::make_test_document();
        {
            let model = Arc::make_mut(&mut doc.data.model);
            assert!(model.tracks.len() >= 3);
            Arc::make_mut(&mut model.tracks[2]).port = 1;
            model.sysex_events = vec![
                yinhe_core::SysexEvent {
                    tick: 0,
                    track: 1,
                    status: 0xF0,
                    data: vec![0x7E, 0x7F, 0x09, 0x01, 0xF7],
                    id: 0,
                },
                yinhe_core::SysexEvent {
                    tick: 10,
                    track: 2,
                    status: 0xF0,
                    data: vec![0x55, 0xAA, 0x12, 0xF7],
                    id: 0,
                },
                yinhe_core::SysexEvent {
                    tick: 20,
                    track: 1,
                    status: 0xF7,
                    data: vec![0x80, 0xFF, 0x00],
                    id: 0,
                },
                yinhe_core::SysexEvent {
                    tick: 30,
                    track: 1,
                    status: 0xF0,
                    data: vec![0x41, 0x10, 0x42, 0x12, 0x40, 0x1A, 0x15, 0x02, 0x0F, 0xF7],
                    id: 0,
                },
            ];
            model.ensure_sysex_ids();
        }
        let count_sysex = |scope, filter: EventFilter| {
            build_events(&doc, scope, filter, None)
                .into_iter()
                .filter(|e| matches!(e.kind, EventKind::Sysex { .. }))
                .collect::<Vec<_>>()
        };
        // 选中 track1：只显示该轨的 3 条 SysEx（含未知/F7/GS）。
        let track1 = count_sysex(Some(1), EventFilter::default());
        assert_eq!(track1.len(), 3);
        assert!(
            track1
                .iter()
                .all(|e| matches!(e.kind, EventKind::Sysex { .. }))
        );
        // 全局视角可跨轨看到全部 4 条并按 tick 有序。
        let all = count_sysex(None, EventFilter::default());
        assert_eq!(all.len(), 4);
        assert!(all.windows(2).all(|w| w[0].tick <= w[1].tick));
        // 未知厂商摘要不猜设备，且详情保留原始十六进制。
        let unknown = all.iter().find(|e| e.tick == 10).expect("unknown event");
        let EventKind::Sysex { detail, .. } = &unknown.kind else {
            panic!("expected sysex");
        };
        assert!(detail.contains("55 AA 12 F7"));
        assert!(
            !detail.contains("GS Reset"),
            "未知厂商不得猜成已知设备: {detail}"
        );
        assert!(detail.contains("T2 P1"), "全局列表标明轨道与端口: {detail}");
        // 按类型 / 厂商 / 轨道 / 端口筛选。
        let gm_only = count_sysex(
            None,
            EventFilter {
                sysex_category: Some(SysexCategory::GmReset),
                ..Default::default()
            },
        );
        assert_eq!(gm_only.len(), 1);
        assert_eq!(gm_only[0].tick, 0);
        let roland = count_sysex(
            None,
            EventFilter {
                sysex_vendor: Some(SysexVendor::Roland),
                ..Default::default()
            },
        );
        assert_eq!(roland.len(), 1);
        assert_eq!(roland[0].tick, 30);
        let escape = count_sysex(
            None,
            EventFilter {
                sysex_category: Some(SysexCategory::Escape),
                ..Default::default()
            },
        );
        assert_eq!(escape.len(), 1);
        assert_eq!(escape[0].tick, 20);
        let port1 = count_sysex(
            None,
            EventFilter {
                sysex_port: Some(1),
                ..Default::default()
            },
        );
        assert_eq!(port1.len(), 1);
        assert_eq!(port1[0].tick, 10);
        let track2 = count_sysex(
            None,
            EventFilter {
                sysex_track: Some(2),
                ..Default::default()
            },
        );
        assert_eq!(track2.len(), 1);
        assert_eq!(track2[0].tick, 10);
        let tick_range = count_sysex(
            None,
            EventFilter {
                sysex_tick_min: Some(10),
                sysex_tick_max: Some(20),
                ..Default::default()
            },
        );
        assert_eq!(tick_range.len(), 2);
        assert_eq!(
            tick_range.iter().map(|e| e.tick).collect::<Vec<_>>(),
            vec![10, 20]
        );
        // 关闭 SysEx 漏斗后全局不再含 SysEx。
        let disabled = count_sysex(
            None,
            EventFilter {
                sysex: false,
                ..Default::default()
            },
        );
        assert!(disabled.is_empty());
        // 类型筛选缓存键包含全部 SysEx 子筛选，切换后立即重建。
        let f1 = EventFilter::default();
        let f2 = EventFilter {
            sysex_vendor: Some(SysexVendor::Roland),
            ..Default::default()
        };
        assert_ne!(f1, f2);
        assert!(f1.is_all());
        assert!(!f2.is_all());
    }

    /// 事件表：数据行采用紧凑行高，且奇偶行绘制主题斑马纹。
    #[test]
    fn event_rows_use_compact_height_and_striped_fill() {
        assert_eq!(EVENT_ROW_H, 22.0);
        struct St {
            doc: Document,
            state: EventBrowserState,
        }
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
                crate::theme::apply_to_ctx(ctx);
            })
            .with_size(egui::vec2(340.0, 400.0))
            .build_ui_state(
                |ui, st: &mut St| {
                    crate::ui_kit::control::compact_scope(ui, |ui| {
                        let _ = show_events(ui, Some(&mut st.doc), &mut st.state);
                    });
                },
                St {
                    doc: yinhe_test_helpers::make_test_document(),
                    state: {
                        let doc = yinhe_test_helpers::make_test_document();
                        let state = EventBrowserState {
                            track_initialized: true,
                            last_main_track: doc.edit.main_track(),
                            selected_track: None,
                            ..Default::default()
                        }; // 全局事件：tempo/time sig 共 4 行
                        state
                    },
                },
            );
        h.run();
        let stripe = crate::theme::stripe_bg();
        let stripes: Vec<egui::Rect> = h
            .output()
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.fill == stripe => Some(r.rect),
                _ => None,
            })
            .collect();
        assert!(
            stripes.len() >= 2,
            "应至少绘制两行主题斑马纹，实际 {} 行",
            stripes.len()
        );
        let row_h = crate::scaling::scaled_font(&h.ctx, EVENT_ROW_H);
        for r in &stripes {
            assert!(
                (r.height() - row_h).abs() <= 1.0,
                "斑马纹行高应贴合紧凑行高 {row_h}，实际 {r:?}"
            );
        }
    }
}
