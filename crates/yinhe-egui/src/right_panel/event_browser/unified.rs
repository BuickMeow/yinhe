//! 统一事件时间线：选中轨道（或全局）的所有事件按 tick 混合排序显示。

use std::cell::RefCell;
use std::sync::Arc;

use eframe::egui;
use egui_extras::{Column, TableBuilder};
use rust_i18n::t;
use yinhe_editor_core::document::Document;
use yinhe_theme::AutomationTargetLabel;

use super::bar_lookup::BarLookup;
use super::state::{EventBrowserState, EventFilter, JumpRequest};

#[derive(Clone)]
enum EventKind {
    Note {
        key: u8,
        velocity: u8,
        end_tick: u32,
    },
    Pc {
        program: u8,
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
}

#[derive(Clone)]
struct UnifiedEvent {
    tick: u32,
    kind: EventKind,
}

struct CacheEntry {
    doc_id: u64,
    scope: Option<u16>,
    revision: u64,
    filter_bits: u16,
    events: Vec<UnifiedEvent>,
}

thread_local! {
    static CACHE: RefCell<Option<CacheEntry>> = const { RefCell::new(None) };
}

const ROOT_NAMES: [&str; 12] = [
    "C", "C#/Db", "D", "D#/Eb", "E", "F", "F#/Gb", "G", "G#/Ab", "A", "A#/Bb", "B",
];

fn build_events(doc: &Document, scope: Option<u16>, filter: EventFilter) -> Vec<UnifiedEvent> {
    let model = &doc.data.model;
    let mut out = Vec::new();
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
                for e in &track.program_change {
                    out.push(UnifiedEvent {
                        tick: e.tick,
                        kind: EventKind::Pc { program: e.program },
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
                                value: crate::piano_view::automation_panel::format_display_value(
                                    &lane.target,
                                    e.value,
                                ),
                            },
                        });
                    }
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
                        kind: EventKind::KeySig(e.root % 12, e.scale.display_name().to_string()),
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
        }
    }
    out.sort_by_key(|e| e.tick);
    out
}

fn with_events<R>(
    doc: &mut Document,
    scope: Option<u16>,
    filter: EventFilter,
    f: impl FnOnce(&mut Document, &[UnifiedEvent]) -> R,
) -> R {
    let doc_id = doc.doc_id;
    let revision = doc.data.revision;
    let bits = filter.bits();
    let mut entry = CACHE.with(|c| c.borrow_mut().take());
    let valid = matches!(
        &entry,
        Some(e) if e.doc_id == doc_id && e.scope == scope && e.revision == revision && e.filter_bits == bits
    );
    if !valid {
        entry = Some(CacheEntry {
            doc_id,
            scope,
            revision,
            filter_bits: bits,
            events: build_events(doc, scope, filter),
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
    crate::right_panel::region_hint(ui, t!("hint.panel.event_table"));
    maintain_state(doc, state);
    let bar_lookup = BarLookup::build(
        doc.data.model.meta.ppq,
        doc.data.model.tempo_map.time_sig_default.0,
        &super::bar_lookup::ts_changes(&doc.data.model),
    );

    // ── 顶部：轨道选择 + 漏斗筛选 ──
    let row_h = crate::widgets::control::h(ui.ctx());
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), row_h),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            let global_label = t!("event_browser.scope.global").to_string();
            let current = match state.selected_track {
                Some(i) => doc
                    .data
                    .model
                    .tracks
                    .get(i as usize)
                    .map(|tr| {
                        if tr.name.is_empty() {
                            format!("(track #{i})")
                        } else {
                            tr.name.clone()
                        }
                    })
                    .unwrap_or_else(|| format!("(track #{i})")),
                None => global_label.clone(),
            };
            let combo_w = (ui.available_width() - 36.0).clamp(80.0, 220.0);
            crate::widgets::combo::combo_box(ui, "eb_track_scope", current, combo_w, |ui| {
                if crate::widgets::combo::combo_item(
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
                        format!("(track #{i})")
                    } else {
                        name.clone()
                    };
                    if crate::widgets::combo::combo_item(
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
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let active = !state.filter.is_all();
                let color = if active {
                    crate::theme::accent_active()
                } else {
                    crate::theme::text_primary()
                };
                let resp = crate::widgets::flat::flat_button_filled_ghost(
                    ui,
                    egui_material_icons::icons::ICON_FILTER
                        .rich_text()
                        .size(crate::theme::ICON_FONT_LG)
                        .color(color),
                    egui::vec2(24.0, row_h),
                    active.then_some(crate::theme::selected_bg()),
                    true,
                );
                crate::widgets::hint::hover(ui.ctx(), &resp, t!("event_browser.filter.title"));
                egui::Popup::from_toggle_button_response(&resp)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        ui.set_min_width(150.0);
                        ui.spacing_mut().item_spacing.y = crate::theme::GAP_SM;
                        ui.label(t!("event_browser.filter.title"));
                        let f = &mut state.filter;
                        crate::widgets::checkbox::checkbox(
                            ui,
                            &mut f.notes,
                            t!("event_browser.filter.notes"),
                        );
                        crate::widgets::checkbox::checkbox(
                            ui,
                            &mut f.automation,
                            t!("event_browser.filter.automation"),
                        );
                        crate::widgets::checkbox::checkbox(
                            ui,
                            &mut f.pc,
                            t!("event_browser.filter.pc"),
                        );
                        crate::widgets::checkbox::checkbox(
                            ui,
                            &mut f.text,
                            t!("event_browser.filter.text"),
                        );
                        ui.separator();
                        crate::widgets::checkbox::checkbox(
                            ui,
                            &mut f.tempo,
                            t!("event_browser.filter.tempo"),
                        );
                        crate::widgets::checkbox::checkbox(
                            ui,
                            &mut f.time_sig,
                            t!("event_browser.filter.timesig"),
                        );
                        crate::widgets::checkbox::checkbox(
                            ui,
                            &mut f.key_sig,
                            t!("event_browser.filter.keysig"),
                        );
                        crate::widgets::checkbox::checkbox(
                            ui,
                            &mut f.markers,
                            t!("event_browser.filter.markers"),
                        );
                    });
            });
        },
    );
    ui.add_space(4.0);

    let scope = state.selected_track;
    let filter = state.filter;
    let clicked = Arc::new(std::sync::Mutex::new(None::<(u32, Option<(u16, u8)>)>));
    let clicked_cb = clicked.clone();
    with_events(doc, scope, filter, |_doc, events| {
        if events.is_empty() {
            crate::widgets::hint::empty_hint(ui, t!("event_browser.empty_events").as_ref());
            return;
        }
        let row_h = crate::widgets::control::h(ui.ctx());
        let font = egui::FontId::proportional(crate::scaling::scaled_font(
            ui.ctx(),
            crate::theme::BODY_FONT,
        ));
        crate::right_panel::panel_ui::row_card(ui, |ui| {
            let tb = TableBuilder::new(ui)
                .id_salt("eb_unified")
                .striped(true)
                .resizable(true)
                .sense(egui::Sense::click())
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .column(Column::initial(96.0).at_least(70.0).clip(true))
                .column(Column::initial(104.0).at_least(60.0).clip(true))
                .column(Column::remainder().clip(true));
            tb.header(row_h, |mut h| {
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
                    });
                }
            })
            .body(|body| {
                body.rows(row_h, events.len(), |mut row| {
                    let ev = &events[row.index()];
                    let (type_label, detail) = match &ev.kind {
                        EventKind::Note {
                            key,
                            velocity,
                            end_tick,
                        } => (
                            t!("event_browser.title.notes").to_string(),
                            format!(
                                "key {key} · vel {velocity} · gate {}",
                                end_tick.saturating_sub(ev.tick)
                            ),
                        ),
                        EventKind::Pc { program } => (
                            t!("event_browser.title.program_change").to_string(),
                            format!("program {program}"),
                        ),
                        EventKind::Automation { label, value } => (label.clone(), value.clone()),
                        EventKind::Lyric(text) => {
                            (t!("event_browser.title.lyrics").to_string(), text.clone())
                        }
                        EventKind::Chord(text) => {
                            (t!("event_browser.title.chord").to_string(), text.clone())
                        }
                        EventKind::Tempo(bpm) => ("Tempo".to_string(), format!("{bpm:.2} BPM")),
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
                    };
                    row.col(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(bar_lookup.format(ev.tick))
                                        .size(font.size)
                                        .color(crate::theme::text_label()),
                                )
                                .truncate(),
                            );
                        });
                    });
                    row.col(|ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(type_label)
                                    .size(font.size)
                                    .color(crate::theme::text_primary()),
                            )
                            .truncate(),
                        );
                    });
                    row.col(|ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(detail)
                                    .size(font.size)
                                    .color(crate::theme::text_bright()),
                            )
                            .truncate(),
                        );
                    });
                    if row
                        .response()
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        let note = match ev.kind {
                            EventKind::Note { key, .. } => scope.map(|t| (t, key)),
                            _ => None,
                        };
                        *clicked_cb.lock().unwrap() = Some((ev.tick, note));
                    }
                });
            });
        });
    });
    let req = clicked.lock().ok().and_then(|mut g| g.take());
    req.map(|(tick, note)| JumpRequest { tick, note })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unified_events_are_sorted_and_filtered() {
        let doc = yinhe_test_helpers::make_test_document();
        let all = build_events(&doc, Some(0), EventFilter::default());
        assert!(all.windows(2).all(|w| w[0].tick <= w[1].tick));
        let f = EventFilter {
            notes: false,
            ..Default::default()
        };
        let no_notes = build_events(&doc, Some(0), f);
        assert!(
            no_notes
                .iter()
                .all(|e| !matches!(e.kind, EventKind::Note { .. }))
        );
    }
}
