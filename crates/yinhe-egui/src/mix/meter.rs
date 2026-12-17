use super::*;

/// 读某 dense 通道电平并做 UI 侧弹道处理，返回 ((level L,R), (hold L,R))。
pub(crate) fn smoothed_peak(
    handle: Option<&yinhe_audio::CpalAudioHandle>,
    smoothed: &mut [MeterState],
    dense: usize,
    dt: f32,
) -> ((f32, f32), (f32, f32)) {
    let raw = handle
        .and_then(|a| a.handle.channel_meter_read(dense))
        .unwrap_or((0.0, 0.0));
    let Some(s) = smoothed.get_mut(dense) else {
        return (raw, raw);
    };
    s.update(raw, dt);
    (s.level(), s.hold())
}

/// 更新总输出电平弹道（每帧一次，main_loop 在快捷操作栏之前调用）。结果存入
/// [`MixUiState::master_display`]，供混音台 master 条与播放栏时间码表复用。
pub(crate) fn update_master_meter(app: &mut App, dt: f32) -> ((f32, f32), (f32, f32)) {
    let raw = app
        .audio
        .state
        .handle
        .as_ref()
        .map(|a| a.handle.master_meter_read())
        .unwrap_or((0.0, 0.0));
    let s = &mut app.mix_host.ui.smoothed_master;
    s.update(raw, dt);
    app.mix_host.ui.master_display = (s.level(), s.hold());
    app.mix_host.ui.master_display
}

/// 更新每轨电平表弹道（每帧一次，main_loop 在快捷操作栏/编排视图之前调用）。
/// 读数来自引擎（仅播放时非零），结果存入 [`MixUiState::track_display`]。
pub(crate) fn update_track_meters(app: &mut App, dt: f32) {
    let n = app
        .docs
        .workspace_mut()
        .active_doc
        .map(|idx| {
            app.docs.workspace_mut().documents[idx]
                .data
                .model
                .tracks
                .len()
        })
        .unwrap_or(0);
    if app.mix_host.ui.smoothed_tracks.len() != n {
        app.mix_host.ui.smoothed_tracks = vec![MeterState::default(); n];
    }
    app.mix_host.ui.track_display.clear();
    for i in 0..n {
        let raw = app
            .audio
            .state
            .handle
            .as_ref()
            .map(|a| a.handle.track_meter_read(i))
            .unwrap_or((0.0, 0.0));
        let s = &mut app.mix_host.ui.smoothed_tracks[i];
        s.update(raw, dt);
        app.mix_host.ui.track_display.push((s.level(), s.hold()));
    }
}

/// 混音台自动高度：基础布局 + 聚焦发送区一行。
pub(crate) fn auto_panel_height() -> f32 {
    strip::auto_panel_height()
}
