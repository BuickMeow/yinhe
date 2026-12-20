/// 构建 AR 行布局（含展开的 AM 子行）。
pub(super) fn build_row_layout(
    edit: &yinhe_editor_core::edit_state::EditState,
    model: &yinhe_core::YinModel,
    num_tracks: usize,
    conductor_idx: Option<u16>,
    track_mixer_lanes: &[Vec<(yinhe_types::ChannelId, Vec<yinhe_types::AutomationLane>)>],
    midi_only: bool,
) -> yinhe_types::ArRowLayout {
    let counts: Vec<u32> = (0..num_tracks)
        .map(|i| {
            if !edit.arr_am_expanded.get(i).copied().unwrap_or(false) {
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
    yinhe_types::ArRowLayout::new_with_visible(&counts, &visible)
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_types::ArRow;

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
        );
        assert_eq!(no_tempo.lane_count(cidx), 0);
    }
}
