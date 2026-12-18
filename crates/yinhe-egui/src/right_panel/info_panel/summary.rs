//! 「音轨统计」选项卡：当前选中轨的音符数 / 事件数 / 音色。

use eframe::egui;

use yinhe_editor_core::document::Document;

use rust_i18n::t;

/// 「音轨统计」选项卡入口。
pub(crate) fn show_summary_panel(ui: &mut egui::Ui, doc: &Document) {
    crate::right_panel::region_hint(ui, t!("hint.panel.summary"));
    let num_tracks = doc.data.model.tracks.len();
    if num_tracks == 0 {
        crate::widgets::hint::empty_hint(ui, t!("track.no_tracks").as_ref());
        return;
    }
    let Some(track_idx) = doc
        .edit
        .track_selected
        .iter()
        .next()
        .copied()
        .map(|i| (i as usize).min(num_tracks - 1))
    else {
        crate::widgets::hint::empty_hint(ui, t!("panel.select_track_hint").as_ref());
        return;
    };
    let Some(ti) = doc.edit.track_cache.info.get(track_idx) else {
        return;
    };
    crate::right_panel::panel_ui::group_header(ui, t!("panel.summary.kicker").as_ref());
    crate::right_panel::panel_ui::row_card(ui, |ui| {
        crate::right_panel::panel_ui::value_row_styled(
            ui,
            t!("track.note_count"),
            ti.note_count.to_string(),
            crate::theme::BODY_FONT,
            crate::theme::text_primary(),
        );
        crate::right_panel::panel_ui::value_row_styled(
            ui,
            t!("track.event_count"),
            ti.event_count.to_string(),
            crate::theme::BODY_FONT,
            crate::theme::text_primary(),
        );
        // pc_map 按模型的原始通道索引。指挥轨没有 MIDI 通道，显示编号 0 不能减一。
        if doc.edit.track_cache.conductor_idx != Some(track_idx as u16)
            && let Some(pc) = doc
                .edit
                .track_cache
                .pc_map
                .get(&doc.data.model.tracks[track_idx].channel)
        {
            crate::right_panel::panel_ui::value_row_styled(
                ui,
                t!("track.program"),
                format!("PC {}", pc),
                crate::theme::BODY_FONT,
                crate::theme::text_primary(),
            );
        }
    });
}

#[test]
fn conductor_summary_has_no_program() {
    use egui_kittest::kittest::Queryable;
    let mut doc = Document::empty_new_project();
    doc.sync_track_caches_with_conductor_color(crate::theme::conductor_color_f32());
    let conductor = doc.edit.track_cache.conductor_idx.expect("指挥轨");
    doc.edit.track_selected.clear();
    doc.edit.track_selected.insert(conductor);
    doc.edit
        .track_cache
        .pc_map
        .insert(doc.data.model.tracks[conductor as usize].channel, 99);
    let mut h = egui_kittest::Harness::builder()
        .allow_missing_glyphs()
        .build_ui(|ui| show_summary_panel(ui, &doc));
    h.run();
    assert!(h.query_by_label("PC 99").is_none());
}

#[test]
fn summary_values_share_body_font_size() {
    let mut doc = yinhe_test_helpers::make_test_document();
    let num_tracks = doc.data.model.tracks.len();
    let track = (0..num_tracks)
        .find(|&i| Some(i as u16) != doc.edit.track_cache.conductor_idx)
        .expect("需要一条非指挥轨");
    doc.edit.track_selected.clear();
    doc.edit.track_selected.insert(track as u16);
    let channel = doc.data.model.tracks[track].channel;
    doc.edit.track_cache.pc_map.insert(channel, 99);
    let info = &doc.edit.track_cache.info[track];
    let values = [
        info.note_count.to_string(),
        info.event_count.to_string(),
        "PC 99".to_string(),
    ];
    let mut h = egui_kittest::Harness::builder()
        .allow_missing_glyphs()
        .build_ui(|ui| show_summary_panel(ui, &doc));
    h.run();
    let mut heights = Vec::new();
    fn collect(shape: &egui::Shape, values: &[String], heights: &mut Vec<f32>) {
        match shape {
            egui::Shape::Text(t) if values.iter().any(|v| v == t.galley.text()) => {
                heights.push(t.galley.size().y);
            }
            egui::Shape::Vec(shapes) => {
                for s in shapes {
                    collect(s, values, heights);
                }
            }
            _ => {}
        }
    }
    for cs in &h.output().shapes {
        collect(&cs.shape, &values, &mut heights);
    }
    assert_eq!(heights.len(), 3, "三个统计值都应绘制：{heights:?}");
    assert!(
        heights.iter().all(|h| (h - heights[0]).abs() < 0.5),
        "音轨统计数值字号应一致（BODY_FONT），实际高度 {heights:?}"
    );
}
