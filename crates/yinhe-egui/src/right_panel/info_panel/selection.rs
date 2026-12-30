//! 选框信息面板：只读显示当前选框的位置 / 数量 / 跨度。
//!
//! 选框数据计算在 `selection::panel`，批处理编辑在 `dialogs::batch::panel`。

use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::document::Document;

use crate::selection::panel::{SelData, SelView, compute, fmt_tick, fmt_val};

/// 「选框属性」：只读的选框位置 / 数量 / 跨度。
pub(super) fn show_info(ui: &mut egui::Ui, doc: &Document) {
    crate::widgets::hint::region_hint(ui, t!("hint.panel.selection"));
    let Some(d) = compute(doc) else {
        crate::widgets::hint::empty_hint(ui, t!("panel.select_hint").as_ref());
        return;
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
}

// ────────────────────────────────────────────────────────────────
// 工具函数
// ────────────────────────────────────────────────────────────────

/// 只读信息行：标签（灰小字）+ 值（亮色）——统一走 [`crate::widgets::rows`]。
fn info_row(ui: &mut egui::Ui, label: impl Into<String>, value: impl Into<String>) {
    crate::right_panel::panel_ui::value_row(ui, label, value);
}
