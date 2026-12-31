use yinhe_types::time_format::format_tick_bar_beat_with_time_sig;
use yinhe_types::{AnchorSelRect, AutomationTarget};

use crate::batch_ops::summarize_selected;
use crate::document::Document;

/// 讲解行的选框统计（layout.rs 每帧计算，视图命中选框后显示）。
#[derive(Clone)]
pub struct SelHintInfo {
    /// 选中音符数（PR/AR）或事件数（AM）。
    pub count: u32,
    /// 时间跨度（bar.beat.tick→bar.beat.tick）。
    pub span: String,
}

fn selected_am_event_count(doc: &Document, panel: &yinhe_types::AutomationPanelView) -> usize {
    let target = &panel.selected_target;
    let events: &[yinhe_types::AutomationEvent] = if matches!(target, AutomationTarget::Tempo) {
        &doc.data.model.conductor.tempo.events
    } else {
        let Some(track) = doc
            .edit
            .main_track()
            .and_then(|i| doc.data.model.tracks.get(i as usize))
        else {
            return 0;
        };
        let Some(lane) = track.automation_lanes.iter().find(|l| l.target == *target) else {
            return 0;
        };
        &lane.events
    };
    // 成员态按 id 判定；矩形态回退选框几何（与拖动/删除口径一致）。
    events.iter().filter(|e| panel.accepts_anchor(e)).count()
}

/// 全 tick 矩形选区（全选、AR 按可编辑轨道分段的整轨选择）的直接计数。
///
/// 每个矩形都覆盖 `[0, tick_length)` 且轨道区间两两不相交时，选中集合就是
/// 「矩形轨道 ∩ 矩形键范围 ∩ 键限制」的音符并集；读取模型每键每轨的音符数
/// 统计即可，不扫描任何音符。返回 `None` 表示不满足条件，由调用方走通用统计。
fn count_full_tick_rect_selection(
    model: &yinhe_core::YinModel,
    selection: &yinhe_core::Selection,
) -> Option<u32> {
    if selection.rects.is_empty()
        || selection.has_explicit_members()
        || selection.filter.has_note_bounds()
    {
        return None;
    }
    if !selection
        .rects
        .iter()
        .all(|&(ts, te, _, _, _, _)| ts == 0 && te as u64 >= model.tick_length)
    {
        return None;
    }
    let mut ranges: Vec<(u16, u16)> = selection
        .rects
        .iter()
        .map(|&(_, _, _, _, tl, th)| (tl, th))
        .collect();
    ranges.sort_unstable();
    if ranges.windows(2).any(|w| w[0].1 >= w[1].0) {
        return None;
    }
    let mut total = 0u64;
    for (rect_idx, &(_, _, kl, kh, tl, th)) in selection.rects.iter().enumerate() {
        for key in kl..=kh {
            if !selection.key_allowed(rect_idx, key) {
                continue;
            }
            let Some(stats) = model.bucket_track_stats.get(key as usize) else {
                continue;
            };
            for (&track, &(count, _)) in stats {
                if track >= tl && track <= th {
                    total += u64::from(count);
                }
            }
        }
    }
    Some(total.min(u64::from(u32::MAX)) as u32)
}

/// 只统计选中音符数量（讲解行选框提示使用）。
///
/// 显式成员态且无筛选/键限制时直接读位图计数；全 tick 矩形直接读每键每轨
/// 统计；其余形态复用 `summarize_selected` 的既有语义。
fn selected_note_count(model: &yinhe_core::YinModel, selection: &yinhe_core::Selection) -> u32 {
    if !selection.filter.has_note_bounds()
        && !selection.has_key_restriction()
        && let Some(bits) = selection.explicit_member_count()
    {
        return bits.min(u64::from(u32::MAX)) as u32;
    }
    if let Some(count) = count_full_tick_rect_selection(model, selection) {
        return count;
    }
    summarize_selected(model, selection).count
}

pub fn compute_sel_hint(doc: &Document) -> Option<SelHintInfo> {
    let model = &doc.data.model;
    let ppq = model.meta.ppq;
    let (def_num, def_den) = model.tempo_map.time_sig_default;
    let sig_events = model.tempo_map.time_sig_events.as_slice();
    let fmt = |t: f64| format_tick_bar_beat_with_time_sig(t, ppq, sig_events, def_num, def_den);

    let pr_rects = doc.edit.sel_rect.effective_rects();
    let ar_rects = &doc.edit.arr_sel_rect;
    let am_rects: Vec<&AnchorSelRect> = doc
        .edit
        .controller_panels
        .iter()
        .filter(|p| !p.show_velocity && !p.anchor_sel_rects.is_empty())
        .flat_map(|p| p.anchor_sel_rects.iter())
        .collect();

    if !pr_rects.is_empty() {
        let (t0, t1) = pr_rects.iter().fold(
            (f64::INFINITY, f64::NEG_INFINITY),
            |(a, b), &(ts, te, _, _)| (a.min(ts), b.max(te)),
        );
        Some(SelHintInfo {
            count: selected_note_count(model, &doc.edit.selected),
            span: format!("{}→{}", fmt(t0), fmt(t1)),
        })
    } else if !ar_rects.is_empty() {
        let (t0, t1) = ar_rects.iter().fold(
            (f64::INFINITY, f64::NEG_INFINITY),
            |(a, b), &(ts, te, _, _)| (a.min(ts), b.max(te)),
        );
        Some(SelHintInfo {
            count: selected_note_count(model, &doc.edit.selected),
            span: format!("{}→{}", fmt(t0), fmt(t1)),
        })
    } else if !doc.edit.chan_ar_sel.is_empty() {
        // 通道 AR 框选：tick 范围 + 选中音符数（共享选区）。
        let (t0, t1) = doc
            .edit
            .chan_ar_sel
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), s| {
                (a.min(s.t_start), b.max(s.t_end))
            });
        Some(SelHintInfo {
            count: selected_note_count(model, &doc.edit.selected),
            span: format!("{}→{}", fmt(t0), fmt(t1)),
        })
    } else if !am_rects.is_empty() {
        let (t0, t1) = am_rects
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), r| {
                (
                    a.min(r.tick_start.min(r.tick_end)),
                    b.max(r.tick_start.max(r.tick_end)),
                )
            });
        let count: usize = doc
            .edit
            .controller_panels
            .iter()
            .filter(|p| !p.show_velocity && !p.anchor_sel_rects.is_empty())
            .map(|p| selected_am_event_count(doc, p))
            .sum();
        Some(SelHintInfo {
            count: count as u32,
            span: format!("{}→{}", fmt(t0), fmt(t1)),
        })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 大选区选框提示统计基准（ignored，release）。
    #[test]
    #[ignore]
    fn sel_hint_large_selection_bench() {
        use std::sync::Arc;
        use std::time::Instant;
        let count = std::env::var("YIN_SEL_HINT_NOTES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1_000_000usize);
        let mut events = Vec::with_capacity(count);
        for i in 0..count {
            let tick = (i as u32 * 100_000) / count as u32;
            events.push(yinhe_core::NoteEvent {
                id: 0,
                start_tick: tick,
                end_tick: tick + 120,
                key: 60 + (i % 12) as u8,
                velocity: 64,
            });
        }
        let mut model = yinhe_core::YinModel {
            tracks: vec![Arc::new(yinhe_core::TrackData::new(0, 0))],
            ..Default::default()
        };
        model.load_track_notes(vec![events]);
        model.rebuild();
        let mut doc = crate::document::Document::empty();
        doc.data.model = Arc::new(model);
        let tick_end = doc.data.model.tick_length.max(1).saturating_add(1);
        doc.edit.arr_sel_rect = vec![(0.0, tick_end as f64, 0, 0)];
        doc.edit
            .selected
            .add_rect_track(0, tick_end as u32, 0, yinhe_types::MAX_KEY, 0, u16::MAX);
        let t = Instant::now();
        let hint = compute_sel_hint(&doc).expect("全曲选框提示");
        let full_tick_ms = t.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(hint.count as usize, count);
        let mut sample = compute_sel_hint(&doc);

        // 普通大矩形（一半 tick、全部 key/轨）：仍需扫描候选音符。
        let half_end = (tick_end / 2).max(1) as u32;
        doc.edit.arr_sel_rect = vec![(0.0, half_end as f64, 0, 0)];
        doc.edit.selected.clear();
        doc.edit
            .selected
            .add_rect_track(0, half_end, 0, yinhe_types::MAX_KEY, 0, u16::MAX);
        let t = Instant::now();
        let hint = compute_sel_hint(&doc).expect("半曲选框提示");
        let rect_ms = t.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(
            hint.count,
            summarize_selected(&doc.data.model, &doc.edit.selected).count
        );

        // 显式成员态（AR 框选物化后）：矩形 + 成员位图。
        doc.edit.selected.set_members(1..=count as u32);
        let t = Instant::now();
        let hint = compute_sel_hint(&doc).expect("成员态选框提示");
        let members_ms = t.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(hint.count as usize, count);
        for _ in 0..5 {
            sample = compute_sel_hint(&doc);
        }
        eprintln!(
            "[sel_hint_bench] notes={count} tick_end={tick_end} full_tick_ms={full_tick_ms:.3} half_rect_ms={rect_ms:.3} members_ms={members_ms:.3} sample_valid={}",
            sample.is_some()
        );
    }

    #[test]
    fn explicit_members_count_matches_summary_and_updates_after_edit_undo() {
        use std::sync::Arc;
        let mut model = yinhe_core::YinModel {
            tracks: vec![Arc::new(yinhe_core::TrackData::new(0, 0))],
            ..Default::default()
        };
        model.load_track_notes(vec![
            (0..4)
                .map(|i| yinhe_core::NoteEvent {
                    id: 0,
                    start_tick: 100 + i * 100,
                    end_tick: 180 + i * 100,
                    key: 60,
                    velocity: 64 + i as u8 * 10,
                })
                .collect::<Vec<_>>(),
        ]);
        model.rebuild();
        let mut doc = crate::document::Document::empty();
        doc.data.model = Arc::new(model);
        doc.edit.arr_sel_rect = vec![(0.0, 1000.0, 0, 0)];
        doc.edit.selected.add_rect_track(0, 1000, 0, 127, 0, 0);
        doc.edit.selected.set_members([1, 2, 3]);
        assert_eq!(selected_note_count(&doc.data.model, &doc.edit.selected), 3);
        assert_eq!(
            selected_note_count(&doc.data.model, &doc.edit.selected),
            summarize_selected(&doc.data.model, &doc.edit.selected).count,
            "成员快速计数必须与通用统计口径一致"
        );

        // 删除选中音符：选区清空，提示消失；撤销后成员与计数恢复。
        let before = doc.capture_snapshot();
        let action = doc.delete_selected().expect("应删除 3 个成员音符");
        doc.push_undo(action, "sel-hint-delete", before);
        doc.finish_history_change();
        doc.edit.arr_sel_rect.clear();
        assert!(compute_sel_hint(&doc).is_none(), "删除后选区清空");
        assert!(doc.undo());
        doc.finish_history_change();
        assert_eq!(compute_sel_hint(&doc).expect("撤销后选框恢复").count, 3);
    }

    #[test]
    fn full_tick_rect_selection_count_uses_track_totals_and_matches_summary() {
        use std::sync::Arc;
        let mut model = yinhe_core::YinModel {
            tracks: vec![Arc::new(yinhe_core::TrackData::new(0, 0))],
            ..Default::default()
        };
        let mut notes = Vec::new();
        for i in 0..1000u32 {
            notes.push(yinhe_core::NoteEvent {
                id: 0,
                start_tick: i * 10,
                end_tick: i * 10 + 5,
                key: 60,
                velocity: 64,
            });
        }
        model.load_track_notes(vec![notes]);
        model.rebuild();
        let mut doc = crate::document::Document::empty();
        doc.data.model = Arc::new(model);
        let tick_span = doc.data.model.tick_length;
        doc.edit.arr_sel_rect = vec![(0.0, (tick_span + 1) as f64, 0, 0)];
        doc.edit.selected.add_rect_track(
            0,
            (tick_span + 1) as u32,
            0,
            yinhe_types::MAX_KEY,
            0,
            u16::MAX,
        );
        let hint = compute_sel_hint(&doc).expect("全曲选框提示");
        assert_eq!(hint.count, 1000, "全曲矩形直接取轨道总数");
        assert_eq!(
            hint.count,
            summarize_selected(&doc.data.model, &doc.edit.selected).count
        );
    }

    #[test]
    fn full_tick_rect_with_key_restriction_and_track_runs_matches_summary() {
        use std::sync::Arc;
        let mut model = yinhe_core::YinModel {
            tracks: vec![
                Arc::new(yinhe_core::TrackData::new(0, 0)),
                Arc::new(yinhe_core::TrackData::new(1, 1)),
                Arc::new(yinhe_core::TrackData::new(2, 2)),
            ],
            ..Default::default()
        };
        let mut t0 = Vec::new();
        let mut t1 = Vec::new();
        for i in 0..50u32 {
            let key = (i % 10) as u8 + 60;
            t0.push(yinhe_core::NoteEvent {
                id: 0,
                start_tick: i * 10,
                end_tick: i * 10 + 5,
                key,
                velocity: 64,
            });
            t1.push(yinhe_core::NoteEvent {
                id: 0,
                start_tick: i * 10,
                end_tick: i * 10 + 5,
                key: key + 20,
                velocity: 64,
            });
        }
        model.load_track_notes(vec![t0, t1, Vec::new()]);
        model.rebuild();
        let end = model.tick_length.max(1) as u32 + 1;
        let mut doc = crate::document::Document::empty();
        doc.data.model = Arc::new(model);
        doc.edit
            .selected
            .add_rect_track_keys(0, end, 0, yinhe_types::MAX_KEY, 0, 0, None);
        doc.edit
            .selected
            .add_rect_track_keys(0, end, 0, yinhe_types::MAX_KEY, 1, 1, None);
        let fast = selected_note_count(&doc.data.model, &doc.edit.selected);
        assert_eq!(fast, 100, "两个不相交轨道段直接按统计求和");

        // 单段整轨全 tick 矩形：与通用统计口径一致。
        let mut single = crate::document::Document::empty();
        single.data.model = Arc::new((*doc.data.model).clone());
        single
            .edit
            .selected
            .add_rect_track(0, end, 0, yinhe_types::MAX_KEY, 0, 0);
        let fast_single = selected_note_count(&single.data.model, &single.edit.selected);
        assert_eq!(fast_single, 50);
        assert_eq!(
            fast_single,
            summarize_selected(&single.data.model, &single.edit.selected).count
        );

        // 叠加键限制：只保留允许键范围内的音符。
        let mut restricted = doc.edit.selected.clone();
        restricted.clear();
        let mut keys = yinhe_types::KeySet::EMPTY;
        for k in 60..=65u8 {
            keys.insert(k);
        }
        restricted.add_rect_track_keys(0, end, 0, yinhe_types::MAX_KEY, 0, 0, Some(keys));
        restricted.add_rect_track_keys(0, end, 0, yinhe_types::MAX_KEY, 1, 1, Some(keys));
        let fast = selected_note_count(&doc.data.model, &restricted);
        assert_eq!(fast, 30, "每 10 个音符 6 个落在允许键范围，两条轨各 30");

        // 轨道区间重叠时不能简单相加，必须退回通用统计。
        let mut overlap = crate::document::Document::empty();
        overlap.data.model = Arc::new((*doc.data.model).clone());
        overlap
            .edit
            .selected
            .add_rect_track(0, end, 0, yinhe_types::MAX_KEY, 0, 1);
        overlap
            .edit
            .selected
            .add_rect_track(0, end, 0, yinhe_types::MAX_KEY, 1, 2);
        // 重叠轨道区间不满足直接计数条件，退回通用统计；结果只要求不崩溃且
        // 与通用统计一致（此处不对重叠多选框的既有重复计数问题做行为变更）。
        assert_eq!(
            selected_note_count(&overlap.data.model, &overlap.edit.selected),
            summarize_selected(&overlap.data.model, &overlap.edit.selected).count
        );
    }
}
