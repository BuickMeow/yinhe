//! 选框信息面板：显示当前选框的位置 / 数量 / 跨度，并与 HUD 共用字段编辑。

use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::document::Document;

use crate::selection::panel::{SelData, SelView, compute_cached, fmt_tick, fmt_val};

/// 「选框属性」：只读跨度 + 与 HUD 共用的普通音符字段编辑。返回是否发生文档编辑。
pub(super) fn show_info(ui: &mut egui::Ui, doc: &mut Document) -> bool {
    crate::widgets::hint::region_hint(ui, t!("hint.panel.selection"));
    let Some(d) = compute_cached(ui.ctx(), doc) else {
        crate::widgets::hint::empty_hint(ui, t!("panel.select_hint").as_ref());
        return false;
    };
    let SelData {
        view,
        pr_rects,
        ar_rects,
        am_rects,
        summary,
        am,
        t0,
        t1,
    } = d;

    // ── 渲染 ──
    crate::right_panel::panel_ui::group_header(ui, t!("panel.selection.box").as_ref());
    crate::right_panel::panel_ui::row_card(ui, |ui| {
        let pos_label = match view {
            SelView::Pr => t!("sel.pos_pr"),
            SelView::Ar => t!("sel.pos_ar"),
            SelView::Am => t!("sel.pos_am"),
        };
        info_row(ui, t!("sel.pos"), pos_label);
        let rect_count = match view {
            SelView::Pr => pr_rects.len(),
            SelView::Ar => ar_rects.len(),
            SelView::Am => am_rects.iter().map(|(_, rs)| rs.len()).sum(),
        };
        info_row(ui, t!("sel.count"), rect_count.to_string());
        info_row(
            ui,
            t!("sel.note_count"),
            summary
                .as_ref()
                .map(|s| s.count.to_string())
                .unwrap_or_else(|| "0".to_string()),
        );
        info_row(
            ui,
            t!("sel.event_count"),
            match view {
                SelView::Am => am.count.to_string(),
                _ => "0".to_string(),
            },
        );
    });
    crate::right_panel::panel_ui::group_header(ui, t!("panel.selection.range").as_ref());
    crate::right_panel::panel_ui::row_card(ui, |ui| {
        info_row(
            ui,
            t!("sel.tick_span"),
            format!(
                "{}，{}",
                t!("sel.from_to", a = fmt_tick(t0), b = fmt_tick(t1)),
                t!("sel.total_ticks", n = fmt_tick(t1 - t0))
            ),
        );
        match view {
            SelView::Pr => {
                let (kl, kh) = pr_rects
                    .iter()
                    .fold((u8::MAX, 0u8), |(a, b), &(_, _, kl, kh)| {
                        (a.min(kl), b.max(kh))
                    });
                info_row(
                    ui,
                    t!("sel.key_span"),
                    format!(
                        "{}，{}",
                        t!("sel.from_to", a = kl, b = kh),
                        t!("sel.total_keys", n = kh as i32 - kl as i32 + 1)
                    ),
                );
            }
            SelView::Ar => {
                let (tl, th) = ar_rects
                    .iter()
                    .fold((usize::MAX, 0usize), |(a, b), &(_, _, tl, th)| {
                        (a.min(tl), b.max(th))
                    });
                info_row(
                    ui,
                    t!("sel.track_span"),
                    format!(
                        "{}，{}",
                        t!("sel.from_to", a = tl, b = th),
                        t!("sel.total_tracks", n = th - tl + 1)
                    ),
                );
            }
            SelView::Am => {
                // value 跨度：所有 rect 的 value_range 并集；None（垂直全选）→ 全范围
                let mut rng: Option<(f32, f32)> = None;
                let mut full = false;
                for (_, rs) in &am_rects {
                    for r in rs {
                        match r.value_range {
                            None => full = true,
                            Some((lo, hi)) => {
                                let (lo, hi) = (lo.min(hi), lo.max(hi));
                                rng = Some(match rng {
                                    Some((a, b)) => (a.min(lo), b.max(hi)),
                                    None => (lo, hi),
                                });
                            }
                        }
                    }
                }
                let text = if full {
                    t!("sel.full_range").to_string()
                } else {
                    match rng {
                        Some((lo, hi)) => t!(
                            "sel.from_to",
                            a = fmt_val(lo as f64),
                            b = fmt_val(hi as f64)
                        )
                        .to_string(),
                        None => String::new(),
                    }
                };
                info_row(ui, t!("sel.value_span"), text);
            }
        }
    });

    let mut changed = false;
    if matches!(view, SelView::Pr | SelView::Ar)
        && let Some(summary) = summary
        && summary.count > 0
    {
        crate::right_panel::panel_ui::group_header(ui, t!("menu.edit").as_ref());
        let tokens = crate::ui_kit::tokens::Tokens::active(ui.ctx());
        let target = crate::selection::note_fields::FieldTargetKey::from_doc(doc);
        let req = crate::right_panel::panel_ui::row_card(ui, |ui| {
            crate::selection::note_fields::show_note_fields(ui, &tokens, &summary, target, true)
        });
        if let Some(req) = req
            && crate::selection::note_fields::commit_request_to_doc(
                doc,
                &req,
                t!("undo.batch_edit").as_ref(),
            )
        {
            changed = true;
        }
    }
    changed
}

// ────────────────────────────────────────────────────────────────
// 工具函数
// ────────────────────────────────────────────────────────────────

/// 只读信息行：标签（灰小字）+ 值（亮色）——统一走 [`crate::widgets::rows`]。
fn info_row(ui: &mut egui::Ui, label: impl Into<String>, value: impl Into<String>) {
    crate::right_panel::panel_ui::value_row(ui, label, value);
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Event, Key, Role};
    use egui_kittest::kittest::Queryable as _;

    struct SidebarState {
        doc: Document,
        changed: bool,
    }

    fn doc_with_two_velocities() -> Document {
        use yinhe_core::NoteEvent;
        let mut doc = Document::empty();
        let track = 1u16;
        let n = doc.data.model.tracks.len();
        doc.edit.track_pianoroll_visible = vec![true; n];
        doc.edit.track_visible = vec![true; n];
        doc.edit.track_locked = vec![false; n];
        doc.edit.track_selected = [track].into_iter().collect();
        for (start, vel) in [(0u32, 40u8), (100u32, 80u8)] {
            doc.add_note(
                track,
                NoteEvent {
                    id: 0,
                    start_tick: start,
                    end_tick: start + 100,
                    key: 60,
                    velocity: vel,
                },
            )
            .unwrap();
        }
        doc.edit.selected.clear();
        doc.edit
            .selected
            .add_rect_track(0, 300, 60, 60, track, track);
        doc.edit.sel_rect.rects = vec![(0.0, 300.0, 60, 60)];
        doc
    }

    #[test]
    fn sidebar_selection_fields_edit_with_shared_parser_and_one_undo() {
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
            })
            .allow_missing_glyphs()
            .with_size(egui::vec2(380.0, 520.0))
            .build_ui_state(
                |ui, st: &mut SidebarState| {
                    if show_info(ui, &mut st.doc) {
                        st.changed = true;
                    }
                },
                SidebarState {
                    doc: doc_with_two_velocities(),
                    changed: false,
                },
            );
        h.run();
        let label = crate::selection::note_fields::field_label(
            yinhe_editor_core::document::note_edit::NoteField::Velocity,
        )
        .to_string();
        h.get_by_role_and_label(Role::TextInput, &label).click();
        h.step();
        h.event(Event::Text("+10".into()));
        h.key_press(Key::Enter);
        h.step();
        h.step();
        assert!(h.state().changed);
        let doc = &mut h.state_mut().doc;
        let mut v: Vec<u8> = doc.data.model.notes[60]
            .iter()
            .map(|n| n.velocity)
            .collect();
        v.sort_unstable();
        assert_eq!(v, vec![50, 90]);
        assert_eq!(doc.undo_past_len(), 1);
        assert!(doc.undo());
        let mut v: Vec<u8> = doc.data.model.notes[60]
            .iter()
            .map(|n| n.velocity)
            .collect();
        v.sort_unstable();
        assert_eq!(v, vec![40, 80]);
    }
}
