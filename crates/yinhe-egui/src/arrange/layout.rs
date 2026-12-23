/// AR 自动化子行展开/收起动画时长（秒，设计稿 150ms）。
const AM_EXPAND_TIME: f32 = crate::ui_kit::animation::duration::AR_EXPAND;

#[derive(Clone, Copy)]
struct ExpandTween {
    from: f32,
    to: f32,
    start: f64,
}

#[derive(Clone)]
struct ExpandAnimState {
    doc_id: u64,
    prev: Vec<bool>,
    tweens: Vec<ExpandTween>,
}

fn eval_expand(tween: &ExpandTween, now: f64) -> f32 {
    let t = ((now - tween.start) as f32 / AM_EXPAND_TIME).clamp(0.0, 1.0);
    egui::lerp(tween.from..=tween.to, egui::emath::easing::cubic_out(t))
}

fn expand_finished(tween: &ExpandTween, now: f64) -> bool {
    (now - tween.start) as f32 >= AM_EXPAND_TIME || (tween.from - tween.to).abs() <= f32::EPSILON
}

/// 每轨自动化子行展开进度（0..=1）。仅对状态变化的轨道 150ms cubic_out 过渡，
/// 展开/收起可中途反向；首帧/切换文档直接落位，不播放动画。
pub(super) fn am_expand_progress(ctx: &egui::Context, doc_id: u64, expanded: &[bool]) -> Vec<f32> {
    let id = egui::Id::unique("arr_am_expand_progress");
    let now = ctx.input(|i| i.time);
    let pred = ctx.input(|i| i.predicted_dt) as f64 * 0.5;
    let now_eff = now + pred;
    let mut needs_repaint = false;
    let out = ctx.data_mut(|d| {
        let existing = d.get_temp::<ExpandAnimState>(id);
        let mut state = match existing {
            Some(st) if st.doc_id == doc_id && st.prev.len() == expanded.len() => st,
            _ => {
                let tweens = expanded
                    .iter()
                    .map(|&open| {
                        let v = if open { 1.0 } else { 0.0 };
                        ExpandTween {
                            from: v,
                            to: v,
                            start: now_eff,
                        }
                    })
                    .collect();
                ExpandAnimState {
                    doc_id,
                    prev: expanded.to_vec(),
                    tweens,
                }
            }
        };
        let mut out = Vec::with_capacity(expanded.len());
        for (i, &open) in expanded.iter().enumerate() {
            let target = if open { 1.0 } else { 0.0 };
            let prev_open = state.prev.get(i).copied().unwrap_or(false);
            if prev_open != open {
                let current = eval_expand(&state.tweens[i], now_eff);
                state.tweens[i] = ExpandTween {
                    from: current,
                    to: target,
                    start: now_eff,
                };
            }
            let tween = &state.tweens[i];
            if !expand_finished(tween, now_eff) {
                needs_repaint = true;
            }
            out.push(eval_expand(tween, now_eff));
        }
        state.prev = expanded.to_vec();
        d.insert_temp(id, state);
        out
    });
    if needs_repaint {
        ctx.request_repaint();
    }
    out
}

/// 构建 AR 行布局（含展开的 AM 子行）。
///
/// `progress` 为每轨展开进度（0..=1）；`None` 时按展开开关直接全高（测试/静态路径）。
pub(super) fn build_row_layout(
    edit: &yinhe_editor_core::edit_state::EditState,
    model: &yinhe_core::YinModel,
    num_tracks: usize,
    conductor_idx: Option<u16>,
    track_mixer_lanes: &[Vec<(yinhe_types::ChannelId, Vec<yinhe_types::AutomationLane>)>],
    midi_only: bool,
    progress: Option<&[f32]>,
) -> yinhe_types::ArRowLayout {
    let counts: Vec<u32> = (0..num_tracks)
        .map(|i| {
            let expanded = edit.arr_am_expanded.get(i).copied().unwrap_or(false);
            let p = progress
                .and_then(|values| values.get(i).copied())
                .unwrap_or(if expanded { 1.0 } else { 0.0 });
            if p <= 0.0 {
                return 0;
            }
            if Some(i as u16) == conductor_idx {
                // Conductor 只有 Tempo 自动化；有事件才显示可展开子行。
                return u32::from(!model.conductor.tempo.events.is_empty());
            }
            model
                .tracks
                .get(i)
                .map(|t| {
                    super::am_lanes::visible_lane_count(&t.automation_lanes, midi_only)
                        + if midi_only {
                            0
                        } else {
                            track_mixer_lanes
                                .get(i)
                                .map(|lanes| lanes.iter().map(|(_, l)| l.len()).sum::<usize>())
                                .unwrap_or(0)
                        }
                })
                .unwrap_or(0) as u32
        })
        .collect();
    let visible = model.folder_visible_mask();
    match progress {
        Some(progress) => {
            yinhe_types::ArRowLayout::new_with_visible_and_progress(&counts, &visible, progress)
        }
        None => yinhe_types::ArRowLayout::new_with_visible(&counts, &visible),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_types::ArRow;

    #[test]
    fn am_expand_progress_animates_expand_and_collapse() {
        let ctx = egui::Context::default();
        let run = |time: f64, open: bool| -> f32 {
            let input = egui::RawInput {
                time: Some(time),
                predicted_dt: 1.0 / 60.0,
                ..Default::default()
            };
            ctx.begin_pass(input);
            let value = am_expand_progress(&ctx, 1, &[open])[0];
            let mut out = ctx.end_pass();
            out.textures_delta.clear();
            value
        };
        assert_eq!(run(0.0, false), 0.0);
        assert_eq!(run(0.02, true), 0.0, "展开当帧从 0 起步");
        let mid = run(0.07, true);
        assert!(mid > 0.0 && mid < 1.0, "展开中段应处于过渡值：{mid}");
        assert!((run(0.22, true) - 1.0).abs() < 1e-4);
        let closing = run(0.22, false);
        assert!(closing > 0.9, "收起应从当前最大值续播：{closing}");
        assert_eq!(run(0.42, false), 0.0);
    }

    #[test]
    fn conductor_tempo_lane_is_collapsible_child_row() {
        let mut doc = yinhe_test_helpers::make_test_document();
        let conductor = doc.edit.track_cache.conductor_idx.expect("conductor");
        let cidx = conductor as usize;
        let num_tracks = doc.data.model.tracks.len();
        let mixer_lanes = vec![Vec::new(); num_tracks];
        doc.edit.arr_am_expanded.resize(num_tracks, false);

        // 折叠：不显示 Tempo 子行（不再直显在 Master 行上）。
        let collapsed = build_row_layout(
            &doc.edit,
            &doc.data.model,
            num_tracks,
            Some(conductor),
            &mixer_lanes,
            true,
            None,
        );
        assert_eq!(collapsed.lane_count(cidx), 0);
        assert_eq!(
            collapsed.row_hit(collapsed.track_row(cidx)),
            Some(ArRow::Track(cidx))
        );

        // 展开且存在 Tempo 事件：显示 1 条 Tempo 子行，并在 GPU 行映射到 Tempo lane。
        doc.edit.arr_am_expanded[cidx] = true;
        let expanded = build_row_layout(
            &doc.edit,
            &doc.data.model,
            num_tracks,
            Some(conductor),
            &mixer_lanes,
            true,
            None,
        );
        assert_eq!(expanded.lane_count(cidx), 1);
        let lane_row = expanded.lane_row(cidx, 0);
        assert_eq!(expanded.row_hit(lane_row), Some(ArRow::Automation(cidx, 0)));
        let rows = crate::arrange::am_lanes::visible_am_rows(
            &expanded,
            0,
            expanded.total_rows(),
            Some(conductor),
            &doc.data.model.tracks,
            &mixer_lanes,
            40.0,
            true,
        );
        let tempo_row = rows
            .iter()
            .find(|r| r.track == cidx)
            .expect("应生成 Tempo AM 行");
        assert!(
            tempo_row.sub.is_none(),
            "Tempo 行以 sub=None 表示 conductor lane"
        );
        assert!((tempo_row.y_top - lane_row as f32 * 40.0).abs() < 1e-3);
        assert!(
            rows.iter()
                .all(|r| !(r.track == cidx && r.sub.is_none() && r.y_top < lane_row as f32 * 40.0)),
            "主行位置不再直接生成 Tempo 行"
        );

        // 删除 Tempo 自动化后即使展开也不占子行。
        assert!(doc.delete_tempo_automation().is_some());
        let no_tempo = build_row_layout(
            &doc.edit,
            &doc.data.model,
            num_tracks,
            Some(conductor),
            &mixer_lanes,
            true,
            None,
        );
        assert_eq!(no_tempo.lane_count(cidx), 0);
    }
}
