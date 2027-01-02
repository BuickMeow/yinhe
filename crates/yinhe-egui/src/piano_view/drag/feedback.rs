//! PR 拖动实时反馈：按当前帧暂存，供 HUD 同帧读取；下一帧自动失效。
//!
//! Riff 与时间渐变的拖动/松手提示和 HUD 面板都读这一份值，避免各自重算。

use eframe::egui;

/// Riff 拖动中的实际延伸量与原选框周期。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RiffDragFeedback {
    pub(crate) extent_ticks: i64,
    pub(crate) extent_keys: i64,
    pub(crate) period_ticks: i64,
    pub(crate) period_keys: i64,
}

/// 时间渐变拖动中的实际弯曲值与派生前后读数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WarpDragFeedback {
    pub(crate) t0: f64,
    pub(crate) t1: f64,
    pub(crate) bend: f32,
    pub(crate) front_percent: i32,
    pub(crate) back_percent: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct DragFeedback {
    pub(crate) riff: Option<RiffDragFeedback>,
    pub(crate) warp: Option<WarpDragFeedback>,
}

#[derive(Clone, Copy, Debug)]
struct Stored {
    frame: u64,
    feedback: DragFeedback,
}

fn feedback_id(ctx: &egui::Context) -> egui::Id {
    egui::Id::unique("yinhe_pr_drag_feedback").with(ctx.viewport_id())
}

fn mutate(ctx: &egui::Context, f: impl FnOnce(&mut DragFeedback)) {
    let frame = ctx.cumulative_frame_nr();
    let id = feedback_id(ctx);
    let mut stored = ctx
        .data_mut(|d| d.get_persisted::<Stored>(id))
        .filter(|s| s.frame == frame)
        .unwrap_or(Stored {
            frame,
            feedback: DragFeedback::default(),
        });
    stored.frame = frame;
    f(&mut stored.feedback);
    ctx.data_mut(|d| d.insert_persisted(id, stored));
}

pub(crate) fn set_riff(ctx: &egui::Context, fb: RiffDragFeedback) {
    mutate(ctx, |d| {
        d.riff = Some(fb);
        d.warp = None;
    });
}

pub(crate) fn set_warp(ctx: &egui::Context, fb: WarpDragFeedback) {
    mutate(ctx, |d| {
        d.warp = Some(fb);
        d.riff = None;
    });
}

/// 仅当反馈写入于当前帧时返回；旧帧残留自动忽略。
pub(crate) fn current(ctx: &egui::Context) -> DragFeedback {
    let frame = ctx.cumulative_frame_nr();
    let id = feedback_id(ctx);
    ctx.data_mut(|d| d.get_persisted::<Stored>(id))
        .filter(|s| s.frame == frame)
        .map(|s| s.feedback)
        .unwrap_or_default()
}

/// 延伸量按原周期拆成完整周期与尾段（绝对值）。
pub(crate) fn riff_extent_breakdown(extent: i64, period: i64) -> (u64, u64) {
    let period = u128::from(period.unsigned_abs().max(1));
    let total = u128::from(extent.unsigned_abs());
    let full = (total / period).min(u128::from(u64::MAX)) as u64;
    let tail = (total % period) as u64;
    (full, tail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn riff_breakdown_keeps_partial_tail_without_rounding() {
        assert_eq!(riff_extent_breakdown(200, 100), (2, 0));
        assert_eq!(riff_extent_breakdown(250, 100), (2, 50));
        assert_eq!(riff_extent_breakdown(-150, 100), (1, 50));
        assert_eq!(riff_extent_breakdown(0, 100), (0, 0));
        // 零周期防御。
        assert_eq!(riff_extent_breakdown(7, 0), (7, 0));
    }

    #[test]
    fn feedback_is_scoped_to_current_frame() {
        let ctx = egui::Context::default();
        ctx.run_ui(Default::default(), |_ui| {
            set_riff(
                &ctx,
                RiffDragFeedback {
                    extent_ticks: 120,
                    extent_keys: 2,
                    period_ticks: 240,
                    period_keys: 1,
                },
            );
            let cur = current(&ctx);
            assert_eq!(cur.riff.map(|r| r.extent_ticks), Some(120));
            ctx.request_repaint();
        })
        .drop_without_applying_deltas();
        ctx.run_ui(Default::default(), |_ui| {
            assert!(current(&ctx).riff.is_none(), "上一帧反馈不得残留到新帧");
        })
        .drop_without_applying_deltas();
    }
}
