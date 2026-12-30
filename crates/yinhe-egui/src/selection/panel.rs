//! 选框公共数据：PR/AR/AM 选框范围、音符/锚点统计与显示值格式化。
//!
//! 选框信息面板与批处理弹窗共用，调用方只消费计算后的只读快照。

use yinhe_editor_core::batch_ops::{SelectedNoteSummary, summarize_selected};
use yinhe_editor_core::document::Document;
use yinhe_types::{AnchorSelRect, AutomationTarget};

/// 当前拥有选框的视图（三视图互斥，同一时刻只有一个）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SelView {
    /// 钢琴卷帘
    Pr,
    /// 走带（arrange）
    Ar,
    /// 自动化
    Am,
}

/// 选框的公共数据（「选框属性」与「批处理」两个面板共用）。
pub(crate) struct SelData {
    pub(crate) view: SelView,
    pub(crate) pr_rects: Vec<(f64, f64, u8, u8)>,
    pub(crate) ar_rects: Vec<(f64, f64, usize, usize)>,
    pub(crate) am_rects: Vec<(usize, Vec<AnchorSelRect>)>,
    pub(crate) summary: Option<SelectedNoteSummary>,
    pub(crate) am: AmAnchors,
    pub(crate) t0: f64,
    pub(crate) t1: f64,
}

/// 采集当前选框数据；无选框时返回 `None`。
pub(crate) fn compute(doc: &Document) -> Option<SelData> {
    let pr_rects = doc.edit.sel_rect.effective_rects();
    let ar_rects = doc.edit.arr_sel_rect.clone();
    let am_rects: Vec<(usize, Vec<AnchorSelRect>)> = doc
        .edit
        .controller_panels
        .iter()
        .enumerate()
        .filter(|(_, p)| !p.show_velocity && !p.anchor_sel_rects.is_empty())
        .map(|(i, p)| (i, p.anchor_sel_rects.clone()))
        .collect();
    let view = if !pr_rects.is_empty() {
        SelView::Pr
    } else if !ar_rects.is_empty() {
        SelView::Ar
    } else if !am_rects.is_empty() {
        SelView::Am
    } else {
        return None;
    };

    let summary = match view {
        SelView::Pr | SelView::Ar => Some(summarize_selected(&doc.data.model, &doc.edit.selected)),
        SelView::Am => None,
    };
    let am = match view {
        SelView::Am => collect_am_anchors(doc, &am_rects),
        _ => AmAnchors::default(),
    };

    let (t0, t1) = match view {
        SelView::Pr => pr_rects
            .iter()
            .map(|&(ts, te, _, _)| (ts, te))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), (x, y)| {
                (a.min(x), b.max(y))
            }),
        SelView::Ar => ar_rects
            .iter()
            .map(|&(ts, te, _, _)| (ts, te))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), (x, y)| {
                (a.min(x), b.max(y))
            }),
        SelView::Am => am_rects
            .iter()
            .flat_map(|(_, rs)| rs.iter())
            .map(|r| (r.tick_start.min(r.tick_end), r.tick_start.max(r.tick_end)))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), (x, y)| {
                (a.min(x), b.max(y))
            }),
    };

    Some(SelData {
        view,
        pr_rects,
        ar_rects,
        am_rects,
        summary,
        am,
        t0,
        t1,
    })
}

/// AM 选中锚点统计（自动化事件量小，直接收集）。
#[derive(Default)]
pub(crate) struct AmAnchors {
    pub(crate) count: usize,
    /// 全部锚点 value 相同时为 Some。
    pub(crate) uniform_value: Option<f32>,
    /// 全部锚点 tick 相同时为 Some。
    pub(crate) uniform_tick: Option<u32>,
}

/// 面板选框覆盖的锚点事件列表（讲解行统计与 info panel 共用事件来源逻辑）。
/// Tempo 面板读 conductor.tempo，其他面板读主音轨的匹配 lane。
pub(crate) fn selected_am_events(
    doc: &Document,
    panel: &yinhe_types::AutomationPanelView,
    rects: &[AnchorSelRect],
) -> Vec<(u32, f32)> {
    let target = &panel.selected_target;
    let events: Vec<(u32, f32)> = if matches!(target, AutomationTarget::Tempo) {
        doc.data
            .model
            .conductor
            .tempo
            .events
            .iter()
            .map(|e| (e.tick, e.value))
            .collect()
    } else {
        let Some(track) = doc
            .edit
            .main_track()
            .and_then(|i| doc.data.model.tracks.get(i as usize))
        else {
            return Vec::new();
        };
        let Some(lane) = track.automation_lanes.iter().find(|l| l.target == *target) else {
            return Vec::new();
        };
        lane.events.iter().map(|e| (e.tick, e.value)).collect()
    };
    events
        .into_iter()
        .filter(|(t, v)| rects.iter().any(|r| r.contains(*t, *v)))
        .collect()
}

fn collect_am_anchors(doc: &Document, panels: &[(usize, Vec<AnchorSelRect>)]) -> AmAnchors {
    let mut out = AmAnchors::default();
    let mut first = true;
    for (panel_idx, rects) in panels {
        let panel = &doc.edit.controller_panels[*panel_idx];
        for (tick, value) in selected_am_events(doc, panel, rects) {
            out.count += 1;
            if first {
                out.uniform_value = Some(value);
                out.uniform_tick = Some(tick);
                first = false;
            } else {
                if out.uniform_value.is_some() && out.uniform_value != Some(value) {
                    out.uniform_value = None;
                }
                if out.uniform_tick.is_some() && out.uniform_tick != Some(tick) {
                    out.uniform_tick = None;
                }
            }
        }
    }
    out
}

pub(crate) fn fmt_int(v: f64) -> String {
    format!("{v:.0}")
}

pub(crate) fn fmt_val(v: f64) -> String {
    if (v - v.round()).abs() < 1e-6 {
        format!("{v:.0}")
    } else {
        format!("{v:.3}")
    }
}

pub(crate) fn fmt_tick(v: f64) -> String {
    format!("{v:.0}")
}
