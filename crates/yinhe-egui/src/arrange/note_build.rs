//! AR 音符实例的纯 CPU 构建与独立 GPU 上传接口。
//!
//! 将昂贵扫描/聚合/合并与 wgpu 资源写入拆开，供同步路径与后续后台构建共用。

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use yinhe_core::YinModel;
use yinhe_types::{ArrangementView, HiddenFilter, HiddenNotes};
use yinhe_wgpu::{
    ArrNoteBuildStats, InstanceRenderer, NoteInstance, SUMMARY_BLOCK_TICKS,
    build_arr_notes_culled_in_window_timed_cancellable, layer_cache_key, select_summary_level,
};

/// AR 音符层请求/结果的轻量校验元数据（不持有模型/大数组）。
///
/// 身份使用会话内稳定的 `doc_id` + 音符几何指纹 `note_sig`，不再使用
/// `Arc<YinModel>` 指针或文档全局 `revision`：写时复制/样式编辑/混音参数
/// 变化不会让无关编辑推翻正在进行的音符层构建。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ArrNoteBuildMeta {
    pub key: u64,
    pub doc_id: u64,
    pub note_sig: u64,
    pub tv_hash: u64,
    pub hidden_hash: u64,
    pub summary_block: u64,
    pub merge_gap_ticks: u32,
    pub win_lo: f64,
    pub win_hi: f64,
    pub track_range: (usize, usize),
    pub visible_lo: f64,
    pub visible_hi: f64,
    pub visible_tracks: (usize, usize),
}

impl ArrNoteBuildMeta {
    /// 文档与显隐身份：不含随预取窗口变化的 `note_sig`。
    ///
    /// `note_sig` 是各候选在自己窗口上的内容指纹，不同窗口的哈希不可直接
    /// 当作文档版本比较；内容是否仍有效由 [`candidate_still_valid`] 在候选
    /// 自己的窗口上用当前模型重算判断。
    pub(crate) fn same_document_identity(&self, other: &Self) -> bool {
        self.doc_id == other.doc_id
            && self.tv_hash == other.tv_hash
            && self.hidden_hash == other.hidden_hash
    }

    /// 影响可见像素几何的构建参数（摘要档位与合并间距）。
    pub(crate) fn same_build_params(&self, other: &Self) -> bool {
        self.summary_block == other.summary_block && self.merge_gap_ticks == other.merge_gap_ticks
    }

    /// 本结果的时间/轨道窗口是否完整覆盖 `other` 的当前可见范围。
    pub(crate) fn covers(&self, other: &Self) -> bool {
        self.win_lo <= other.visible_lo
            && self.win_hi >= other.visible_hi
            && self.track_range.0 <= other.visible_tracks.0
            && self.track_range.1 >= other.visible_tracks.1
    }

    /// 本构建窗口（时间 + 轨道范围）是否包含 `other` 的完整构建窗口。
    pub(crate) fn covers_window(&self, other: &Self) -> bool {
        self.win_lo <= other.win_lo
            && self.win_hi >= other.win_hi
            && self.track_range.0 <= other.track_range.0
            && self.track_range.1 >= other.track_range.1
    }
}

/// 提交到后台线程的 AR 音符构建输入（只共享 Arc 模型与小组参数，不深拷贝 MIDI）。
pub(crate) struct ArrNoteBuildInputs {
    pub meta: ArrNoteBuildMeta,
    pub model: Arc<YinModel>,
    pub view: ArrangementView,
    pub track_visible: Vec<bool>,
    pub hidden_notes: HiddenNotes,
    pub cancel: Arc<AtomicBool>,
}

/// 后台构建完成的纯 CPU 实例结果，等待 UI 线程校验并上传。
pub(crate) struct ArrNoteBuildOutput {
    pub meta: ArrNoteBuildMeta,
    pub notes: Vec<NoteInstance>,
    pub stats: ArrNoteBuildStats,
    pub build_ms: f64,
}

fn arr_note_build_params(
    view: &ArrangementView,
    hidden_notes: &HiddenNotes,
    lod_enabled: bool,
) -> (u64, u32) {
    let ppu = view.base.pixels_per_tick as f32;
    let summary_block = if lod_enabled && hidden_notes.is_empty_hidden() {
        select_summary_level(ppu)
            .map(|level| u64::from(SUMMARY_BLOCK_TICKS[level]))
            .unwrap_or(0)
    } else {
        0
    };
    let merge_gap_ticks = (1.0 / ppu).ceil() as u32;
    (summary_block, merge_gap_ticks)
}

/// AR 音符层的真实构建参数缓存键：只编码实际影响实例输出的
/// 摘要档位、合并间距、窗口边界、轨道范围与数据版本，不直接放入
/// 原始 ppu 浮点值，避免同一输出参数下的微小倍率抖动触发整层重建。
#[allow(clippy::too_many_arguments)]
pub(crate) fn arr_note_layer_key(
    view: &ArrangementView,
    hidden_notes: &HiddenNotes,
    lod_enabled: bool,
    win_lo: f64,
    win_hi: f64,
    track_range: (usize, usize),
    tv_hash: u64,
    doc_id: u64,
    note_sig: u64,
) -> u64 {
    let (summary_block, merge_gap_ticks) = arr_note_build_params(view, hidden_notes, lod_enabled);
    let merge_gap_ticks = u64::from(merge_gap_ticks);
    layer_cache_key(&[
        win_lo.to_bits(),
        win_hi.to_bits(),
        summary_block,
        merge_gap_ticks,
        track_range.0 as u64,
        track_range.1 as u64,
        tv_hash,
        doc_id,
        note_sig,
        hidden_notes.hidden_count(),
        hidden_notes.hidden_hash(),
    ])
}

/// 由已更新的元数据与当前隐藏音符数重算音符层缓存键（局部编辑后使用）。
pub(crate) fn arr_note_layer_key_for_meta(meta: &ArrNoteBuildMeta, hidden_count: u64) -> u64 {
    yinhe_wgpu::layer_cache_key(&[
        meta.win_lo.to_bits(),
        meta.win_hi.to_bits(),
        meta.summary_block,
        u64::from(meta.merge_gap_ticks),
        meta.track_range.0 as u64,
        meta.track_range.1 as u64,
        meta.tv_hash,
        meta.doc_id,
        meta.note_sig,
        hidden_count,
        meta.hidden_hash,
    ])
}

/// 按明确窗口边界计算 AR 音符内容指纹（统一 tick 取整）。
///
/// 直接使用模型按块修订汇总的窗口指纹，窗口外音符编辑不会改变它。
/// 候选保存的 `note_sig` 必须在候选自己当时的 `[win_lo, win_hi]` 上重算比较。
pub(crate) fn arr_window_note_signature_at(model: &YinModel, win_lo: f64, win_hi: f64) -> u64 {
    let tick_start = win_lo.max(0.0) as u32;
    let tick_end = win_hi.max(win_lo + 1.0) as u32;
    model.window_note_signature(tick_start, tick_end)
}

/// 当前 AR 预取窗口内的音符内容指纹。
pub(crate) fn arr_window_note_signature(model: &YinModel, view: &ArrangementView, w: f32) -> u64 {
    let (win_lo, win_hi) = yinhe_wgpu::plan_arr_window(view, w);
    arr_window_note_signature_at(model, win_lo, win_hi)
}

/// 候选保存的窗口内容指纹在当前模型上是否仍然成立。
///
/// 同窗口直接复用本帧当前请求已算出的 `current.note_sig`；不同窗口按候选
/// 自己的窗口边界重算（按块取候选修订，不扫全曲、不复制模型）。
pub(crate) fn content_still_valid(
    meta: &ArrNoteBuildMeta,
    current: &ArrNoteBuildMeta,
    model: &YinModel,
) -> bool {
    if meta.win_lo == current.win_lo && meta.win_hi == current.win_hi {
        meta.note_sig == current.note_sig
    } else {
        arr_window_note_signature_at(model, meta.win_lo, meta.win_hi) == meta.note_sig
    }
}

/// 候选（GPU 层/后台结果/运行任务/前纹理）的统一有效性判定：
/// 文档与显隐身份一致，且候选窗口内容在当前模型上未变。
pub(crate) fn candidate_still_valid(
    meta: &ArrNoteBuildMeta,
    current: &ArrNoteBuildMeta,
    model: Option<&YinModel>,
) -> bool {
    if !meta.same_document_identity(current) {
        return false;
    }
    if meta.win_lo == current.win_lo && meta.win_hi == current.win_hi {
        return meta.note_sig == current.note_sig;
    }
    match model {
        Some(model) => content_still_valid(meta, current, model),
        // 生产路径只要有当前请求就必带模型；无模型的窗口变化不作为失效依据。
        None => true,
    }
}

/// 为当前 AR 视图生成一个后台音符构建请求（只做 O(track 数) 浅拷贝）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn plan_arr_note_build_request(
    model: Arc<YinModel>,
    view: &ArrangementView,
    w: f32,
    lod_enabled: bool,
    track_range: (usize, usize),
    visible_tracks: (usize, usize),
    track_visible: &[bool],
    hidden_notes: &HiddenNotes,
    tv_hash: u64,
    doc_id: u64,
    note_sig: u64,
) -> ArrNoteBuildInputs {
    let (win_lo, win_hi) = yinhe_wgpu::plan_arr_window(view, w);
    let (visible_lo, visible_hi) = view.visible_tick_range(w);
    let hidden_hash = hidden_notes.hidden_hash();
    let (summary_block, merge_gap_ticks) = arr_note_build_params(view, hidden_notes, lod_enabled);
    let key = arr_note_layer_key(
        view,
        hidden_notes,
        lod_enabled,
        win_lo,
        win_hi,
        track_range,
        tv_hash,
        doc_id,
        note_sig,
    );
    ArrNoteBuildInputs {
        meta: ArrNoteBuildMeta {
            key,
            doc_id,
            note_sig,
            tv_hash,
            hidden_hash,
            summary_block,
            merge_gap_ticks,
            win_lo,
            win_hi,
            track_range,
            visible_lo,
            visible_hi,
            visible_tracks,
        },
        model,
        view: view.clone(),
        track_visible: track_visible.to_vec(),
        hidden_notes: hidden_notes.clone(),
        cancel: Arc::new(AtomicBool::new(false)),
    }
}

impl ArrNoteBuildInputs {
    /// 消费请求并在当前线程执行纯 CPU 构建；模型/输入引用在返回前释放。
    pub(crate) fn build(self) -> ArrNoteBuildOutput {
        let meta = self.meta;
        let mut notes = Vec::new();
        let started = Instant::now();
        let stats = build_arr_notes_culled_in_window_timed_cancellable(
            &mut notes,
            &*self.model,
            &self.view,
            meta.win_lo,
            meta.win_hi,
            meta.track_range,
            &self.track_visible,
            &self.hidden_notes,
            &self.cancel,
        );
        let build_ms = started.elapsed().as_secs_f64() * 1000.0;
        ArrNoteBuildOutput {
            meta,
            notes,
            stats,
            build_ms,
        }
    }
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
        let key = |v: &ArrangementView| {
            arr_note_layer_key(v, &hidden, true, 0.0, 100_000.0, (2, 30), 17, 1, 9)
        };
        let base_key = key(&view);
        assert_ne!(
            arr_note_layer_key(&view, &hidden, true, 0.0, 100_000.0, (2, 30), 17, 1, 10),
            base_key,
            "不同音符几何版本不得复用音符层"
        );
        assert_ne!(
            arr_note_layer_key(&view, &hidden, true, 0.0, 100_000.0, (2, 30), 17, 2, 9),
            base_key,
            "不同文档身份不得复用音符层"
        );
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
            arr_note_layer_key(
                &no_hidden,
                &hidden_notes,
                true,
                0.0,
                100_000.0,
                (2, 30),
                17,
                1,
                9
            ),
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
                true,
                0.0,
                100_000.0,
                (2, 30),
                17,
                1,
                9
            ),
            arr_note_layer_key(
                &no_hidden,
                &hidden_notes,
                true,
                0.0,
                100_000.0,
                (2, 30),
                17,
                1,
                9
            )
        );
    }

    #[test]
    fn arr_window_signature_and_layer_key_stable_for_out_of_window_edit() {
        use yinhe_core::{NoteEvent, TrackData, YinModel};
        let mut model = YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        model.load_track_notes(vec![vec![
            NoteEvent {
                id: 1,
                start_tick: 100,
                end_tick: 160,
                key: 60,
                velocity: 100,
            },
            NoteEvent {
                id: 2,
                start_tick: 500_000,
                end_tick: 500_060,
                key: 61,
                velocity: 100,
            },
        ]]);
        let model = Arc::new(model);
        let mut view = ArrangementView::default();
        view.base.pixels_per_tick = 0.1;
        view.base.left_panel_width = 0.0;
        view.base.scroll_x = 0.0;
        let hidden = HiddenNotes::default();
        let w = 1_000.0f32;
        let make_req = |m: &Arc<YinModel>| {
            let sig = arr_window_note_signature(m, &view, w);
            let req = plan_arr_note_build_request(
                Arc::clone(m),
                &view,
                w,
                true,
                (0, 1),
                (0, 1),
                &[true],
                &hidden,
                17,
                1,
                sig,
            );
            (sig, req.meta)
        };
        let (sig0, meta0) = make_req(&model);

        // 编辑窗口外音符：窗口指纹与音符层缓存键不变，旧结果仍有效。
        let mut outside = (*model).clone();
        let far = outside.notes[61].first().copied().expect("far note");
        outside
            .update_note_at(61, far.start_tick, far.track, far.id, |n| {
                n.velocity = 42;
            })
            .expect("edit far");
        let outside = Arc::new(outside);
        let (sig_out, meta_out) = make_req(&outside);
        assert_eq!(sig_out, sig0, "窗口外编辑不应改变窗口指纹");
        assert_eq!(meta_out.key, meta0.key, "窗口外编辑不应使音符层键失效");
        assert!(meta0.same_document_identity(&meta_out));
        assert!(candidate_still_valid(&meta0, &meta_out, Some(&outside)));

        // 编辑窗口内音符：窗口指纹与缓存键必须变化，旧结果会被拒绝。
        let mut inside = (*model).clone();
        let near = inside.notes[60].first().copied().expect("near note");
        inside
            .update_note_at(60, near.start_tick, near.track, near.id, |n| {
                n.end_tick += 30;
            })
            .expect("edit near");
        let inside = Arc::new(inside);
        let (sig_in, meta_in) = make_req(&inside);
        assert_ne!(sig_in, sig0);
        assert_ne!(meta_in.key, meta0.key);
        assert!(!candidate_still_valid(&meta0, &meta_in, Some(&inside)));
    }

    /// 23 最小反例：缩放改变预取窗口会让窗口指纹变化，但文档未编辑时
    /// 旧候选在其自己的窗口上仍然有效，不得据此取消/拒收或清除前纹理。
    #[test]
    fn window_zoom_changes_signature_but_old_candidate_stays_valid() {
        use yinhe_core::{NoteEvent, TrackData, YinModel};
        let mut model = YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        model.load_track_notes(vec![vec![
            NoteEvent {
                id: 1,
                start_tick: 100,
                end_tick: 160,
                key: 60,
                velocity: 100,
            },
            NoteEvent {
                id: 2,
                start_tick: 1800,
                end_tick: 1860,
                key: 61,
                velocity: 100,
            },
        ]]);
        let model = Arc::new(model);
        let hidden = HiddenNotes::default();
        let make = |view: &ArrangementView, w: f32| {
            let sig = arr_window_note_signature(&model, view, w);
            plan_arr_note_build_request(
                Arc::clone(&model),
                view,
                w,
                true,
                (0, 1),
                (0, 1),
                &[true],
                &hidden,
                17,
                1,
                sig,
            )
            .meta
        };

        let mut zoomed_in = ArrangementView::default();
        zoomed_in.base.pixels_per_tick = 1.0;
        zoomed_in.base.left_panel_width = 0.0;
        let old = make(&zoomed_in, 800.0);

        let mut zoomed_out = ArrangementView::default();
        zoomed_out.base.pixels_per_tick = 0.8;
        zoomed_out.base.left_panel_width = 0.0;
        let new = make(&zoomed_out, 1000.0);

        assert_ne!(old.note_sig, new.note_sig, "窗口变化导致窗口指纹不同");
        assert!(
            candidate_still_valid(&old, &new, Some(&model)),
            "文档未编辑时旧候选必须仍有效"
        );

        // 编辑旧窗口内的 tick 100：旧候选必须失效；新窗口内容也变了。
        let mut edited = (*model).clone();
        let note = edited.notes[60].first().copied().expect("tick 100 note");
        edited
            .update_note_at(60, note.start_tick, note.track, note.id, |n| {
                n.end_tick += 30;
            })
            .expect("edit tick 100");
        assert!(!candidate_still_valid(&old, &new, Some(&edited)));

        // 隐藏轨道：身份变化，候选立即失效。
        let mut hidden_notes = HiddenNotes::default();
        hidden_notes.insert(1, 60);
        let mut hidden_meta = new;
        hidden_meta.hidden_hash = hidden_notes.hidden_hash();
        assert!(!candidate_still_valid(&new, &hidden_meta, Some(&model)));
    }

    #[test]
    fn ar_lod_toggle_switches_summary_and_raw_request_key() {
        let mut model = YinModel {
            tracks: vec![Arc::new(yinhe_core::TrackData::new(0, 0))],
            ..Default::default()
        };
        model.load_track_notes(vec![vec![yinhe_core::NoteEvent {
            id: 0,
            start_tick: 100,
            end_tick: 400,
            key: 60,
            velocity: 90,
        }]]);
        model.rebuild();
        let model = Arc::new(model);
        let hidden = HiddenNotes::default();
        let mut view = ArrangementView::default();
        view.base.pixels_per_tick = 0.05;
        view.base.left_panel_width = 0.0;
        let w = 800.0;
        let sig = arr_window_note_signature(&model, &view, w);
        let make = |lod_enabled: bool| {
            plan_arr_note_build_request(
                Arc::clone(&model),
                &view,
                w,
                lod_enabled,
                (0, 1),
                (0, 1),
                &[true],
                &hidden,
                17,
                1,
                sig,
            )
            .meta
        };
        let with_lod = make(true);
        let raw = make(false);
        assert!(with_lod.summary_block > 0, "开启 LOD 时低倍率使用摘要档");
        assert_eq!(raw.summary_block, 0, "关闭 LOD 时 AR 必须走 Raw 原始层");
        assert_ne!(raw.key, with_lod.key, "LOD 开关变化必须使层缓存键失效重建");
    }
}
