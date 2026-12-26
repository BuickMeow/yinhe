//! AR 音符实例的纯 CPU 构建与独立 GPU 上传接口。
//!
//! 将昂贵扫描/聚合/合并与 wgpu 资源写入拆开，供同步路径与后续后台构建共用。

use std::time::Instant;

use yinhe_types::{ArrangementView, HiddenFilter, HiddenNotes, NoteSource};
use yinhe_wgpu::{
    ArrNoteBuildStats, InstanceRenderer, NoteInstance, SUMMARY_BLOCK_TICKS,
    build_arr_notes_culled_in_window_timed, layer_cache_key, select_summary_level,
};

/// AR 音符层的真实构建参数缓存键：只编码实际影响实例输出的
/// 摘要档位、合并间距、窗口边界、轨道范围与数据版本，不直接放入
/// 原始 ppu 浮点值，避免同一输出参数下的微小倍率抖动触发整层重建。
pub(crate) fn arr_note_layer_key(
    view: &ArrangementView,
    hidden_notes: &HiddenNotes,
    win_lo: f64,
    win_hi: f64,
    track_range: (usize, usize),
    tv_hash: u64,
    revision: u64,
) -> u64 {
    let ppu = view.base.pixels_per_tick as f32;
    let summary_block = if hidden_notes.is_empty_hidden() {
        select_summary_level(ppu)
            .map(|level| u64::from(SUMMARY_BLOCK_TICKS[level]))
            .unwrap_or(0)
    } else {
        0
    };
    let merge_gap_ticks = u64::from((1.0 / ppu).ceil() as u32);
    layer_cache_key(&[
        win_lo.to_bits(),
        win_hi.to_bits(),
        summary_block,
        merge_gap_ticks,
        track_range.0 as u64,
        track_range.1 as u64,
        tv_hash,
        revision,
        hidden_notes.hidden_count(),
    ])
}

/// 纯 CPU 构建 AR 音符实例（不触碰 GPU 资源）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_arr_note_instances(
    midi: &dyn NoteSource,
    view: &ArrangementView,
    win_lo: f64,
    win_hi: f64,
    track_range: (usize, usize),
    track_visible: &[bool],
    hidden_notes: &HiddenNotes,
) -> (Vec<NoteInstance>, ArrNoteBuildStats, f64) {
    let mut notes = Vec::new();
    let started = Instant::now();
    let stats = build_arr_notes_culled_in_window_timed(
        &mut notes,
        midi,
        view,
        win_lo,
        win_hi,
        track_range,
        track_visible,
        hidden_notes,
    );
    let build_ms = started.elapsed().as_secs_f64() * 1000.0;
    (notes, stats, build_ms)
}

/// 将纯 CPU 构建结果写入 AR 音符层；返回是否实际重建了图层。
pub(crate) fn upload_arr_note_instances(
    renderer: &mut InstanceRenderer,
    key: u64,
    notes: Vec<NoteInstance>,
) -> bool {
    renderer.upload_owned_notes(0, key, notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arr_note_layer_key_uses_builder_params_not_raw_ppu_bits() {
        let view = ArrangementView::default();
        let hidden = HiddenNotes::default();
        let key =
            |v: &ArrangementView| arr_note_layer_key(v, &hidden, 0.0, 100_000.0, (2, 30), 17, 9);
        let base_key = key(&view);
        let mut jitter = view.clone();
        jitter.base.pixels_per_tick *= 1.000_001;
        assert_eq!(key(&jitter), base_key);

        let mut gap_changed = view.clone();
        gap_changed.base.pixels_per_tick = 0.076;
        assert_ne!(key(&gap_changed), base_key);

        let mut lod_changed = view.clone();
        lod_changed.base.pixels_per_tick = 0.06;
        assert_ne!(key(&lod_changed), base_key);

        let no_hidden = view.clone();
        let mut hidden_notes = HiddenNotes::default();
        hidden_notes.insert(1, 60);
        assert_ne!(
            arr_note_layer_key(&no_hidden, &hidden_notes, 0.0, 100_000.0, (2, 30), 17, 9),
            base_key
        );
        let mut no_hidden = no_hidden;
        no_hidden.base.pixels_per_tick = 0.010_03;
        let mut jitter_hidden = no_hidden.clone();
        jitter_hidden.base.pixels_per_tick *= 1.000_001;
        assert_eq!(
            arr_note_layer_key(
                &jitter_hidden,
                &hidden_notes,
                0.0,
                100_000.0,
                (2, 30),
                17,
                9
            ),
            arr_note_layer_key(&no_hidden, &hidden_notes, 0.0, 100_000.0, (2, 30), 17, 9)
        );
    }
}
