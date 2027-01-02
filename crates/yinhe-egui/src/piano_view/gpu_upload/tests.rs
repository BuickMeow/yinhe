use super::*;
use std::collections::HashSet;
use yinhe_core::NoteEvent;
use yinhe_editor_core::Document;
use yinhe_editor_core::history::NoteDelta;
use yinhe_test_helpers::{MockMidi, make_midi, make_stress_model};
use yinhe_types::{Note, NoteBucket};

use super::test_util::{headless_device as headless_components, read_rgba};

fn make_target(device: &wgpu::Device, pw: u32, ph: u32) -> (wgpu::Texture, wgpu::TextureView) {
    super::test_util::make_target(device, pw, ph, wgpu::TextureFormat::Rgba8UnormSrgb)
}

fn render_uniforms_and_colors(
    pw: u32,
    ph: u32,
    track_colors: &[[f32; 4]],
) -> (yinhe_wgpu::PianorollRenderJob, yinhe_types::PianoRollView) {
    let view_data = yinhe_types::PianoRollView {
        key_height: 20.0,
        viewport_h: ph as f32,
        main_size: 0.0,
        orientation: yinhe_types::Orientation::Horizontal,
        scope_ticks: None,
        scope_viewport_w: 0.0,
        base: yinhe_types::TimelineViewBase {
            pixels_per_tick: 0.1,
            scroll_x: 0.0,
            scroll_y: 2000.0,
            left_panel_width: 60.0,
            dirty: true,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        },
        layout: yinhe_types::PitchLayout::default(),
        square_lock_ticks: None,
    };
    let job = yinhe_wgpu::build_render_job(
        pw,
        ph,
        &view_data,
        &yinhe_core::Selection::default(),
        track_colors,
        0.0,
        false,
        0,
    );
    (job, view_data)
}

fn setup_renderer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    job: &yinhe_wgpu::PianorollRenderJob,
) -> InstanceRenderer {
    let mut renderer = InstanceRenderer::new(
        device.clone(),
        queue.clone(),
        wgpu::TextureFormat::Rgba8UnormSrgb,
    );
    renderer.upload_track_colors(&job.track_colors);
    renderer.upload_selection(&job.selection);
    renderer.upload_uniforms(job.uniforms);
    renderer
}

#[allow(clippy::too_many_arguments)]
fn upload_state_with(
    renderer: &mut InstanceRenderer,
    midi: &dyn NoteSource,
    tv: &[bool],
    hidden: &HashSet<(u16, u32, u8)>,
    revisions: &[u64; KEY_COUNT],
    cache: &mut UploadSyncState,
    revision: u64,
    pending: Option<&mut Vec<yinhe_editor_core::history::NoteDelta>>,
) {
    upload(GpuUploadState {
        pianoroll: renderer,
        midi: Some(midi),
        revision,
        note_revisions: revisions,
        lod_enabled: true,
        track_visible: tv,
        track_selected: &HashSet::new(),
        hidden_notes: hidden,
        tv_hash: yinhe_wgpu::hash_bools(tv),
        hidden_hash: yinhe_wgpu::hash_hidden(hidden),
        sync: cache,
        cancel: None,
        pending_note_deltas: pending,
    });
}

fn upload_state(
    renderer: &mut InstanceRenderer,
    midi: &dyn NoteSource,
    tv: &[bool],
    hidden: &HashSet<(u16, u32, u8)>,
    revisions: &[u64; KEY_COUNT],
    cache: &mut UploadSyncState,
) {
    upload_state_with(renderer, midi, tv, hidden, revisions, cache, 1, None);
}

fn draw_to(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut InstanceRenderer,
    view: &wgpu::TextureView,
    pw: u32,
    ph: u32,
) {
    let mut enc = device.create_command_encoder(&Default::default());
    renderer.draw(&mut enc, view, pw, ph);
    queue.submit([enc.finish()]);
}

/// 决策表：仅选中轨变化 + 修订/视口无变化时，帧被跳过但选中 mask 仍上传，
/// 且尚未消费的增量日志不得被丢弃；仅全局修订变化无脏 key 时不写 GPU。
#[test]
fn skip_frame_updates_selected_mask_and_preserves_pending_log() {
    let Some((device, queue)) = headless_components() else {
        return;
    };
    let pw = 640u32;
    let ph = 400u32;
    let colors = [[0.2, 0.7, 1.0, 1.0], [1.0, 0.3, 0.2, 1.0]];
    let (job, _) = render_job_view(pw, ph, 0.1, 0.0, &colors);
    let model = make_midi(vec![(5, 0, 100, 0, 90), (5, 50, 150, 1, 80)]);
    let tv = vec![true, true];
    let hidden: HashSet<(u16, u32, u8)> = HashSet::new();
    let revisions = [0u64; KEY_COUNT];
    let mut renderer = setup_renderer(&device, &queue, &job);
    let mut cache = UploadSyncState::default();
    upload_state_with(
        &mut renderer,
        &model,
        &tv,
        &hidden,
        &revisions,
        &mut cache,
        1,
        None,
    );
    assert!(renderer.cull_ready());

    // 同 revision/tv/hidden → note_key 命中跳过；但 selected mask 更新仍要执行。
    let selected: HashSet<u16> = [0u16].into_iter().collect();
    let mut pending = vec![yinhe_editor_core::history::NoteDelta {
        before: vec![],
        after: vec![(
            yinhe_types::Note {
                id: 999,
                start_tick: 10,
                end_tick: 20,
                velocity: 80,
                track: 0,
            },
            5,
        )],
    }];
    let before = renderer.gpu_upload_stats();
    upload(GpuUploadState {
        pianoroll: &mut renderer,
        midi: Some(&model),
        revision: 1,
        note_revisions: &revisions,
        lod_enabled: true,
        track_visible: &tv,
        track_selected: &selected,
        hidden_notes: &hidden,
        tv_hash: yinhe_wgpu::hash_bools(&tv),
        hidden_hash: yinhe_wgpu::hash_hidden(&hidden),
        sync: &mut cache,
        cancel: None,
        pending_note_deltas: Some(&mut pending),
    });
    let after = renderer.gpu_upload_stats();
    assert!(
        after.mask_calls > before.mask_calls,
        "选中轨变化必须上传 mask"
    );
    assert_eq!(after.note_bytes, before.note_bytes, "跳过帧不重传音符");
    assert_eq!(
        after.summary_bytes, before.summary_bytes,
        "跳过帧不重传摘要"
    );
    assert_eq!(pending.len(), 1, "跳过帧不得消费尚未同步的增量日志");

    // 仅全局 revision 递增（无脏 key、无日志）：不写 note/summary，但记录已同步。
    let before = renderer.gpu_upload_stats();
    upload_state_with(
        &mut renderer,
        &model,
        &tv,
        &hidden,
        &revisions,
        &mut cache,
        2,
        None,
    );
    let after = renderer.gpu_upload_stats();
    assert_eq!(after.note_bytes, before.note_bytes);
    assert_eq!(after.summary_bytes, before.summary_bytes);
    assert_eq!(after.copy_calls, before.copy_calls);
    assert!(cache.done_revision == 2);
}

/// 决策表：隐藏恢复必须覆盖旧隐藏 key 的并集，包括 key 255（末位掩码字）。
#[test]
fn hidden_restore_union_covers_key_255() {
    let Some((device, queue)) = headless_components() else {
        return;
    };
    let pw = 800u32;
    let ph = 600u32;
    let colors = [[0.2, 0.7, 1.0, 1.0]];
    let layout = yinhe_types::PitchLayout::for_key_count(256);
    let view = yinhe_types::PianoRollView {
        key_height: 4.0,
        viewport_h: ph as f32,
        main_size: pw as f32,
        orientation: yinhe_types::Orientation::Horizontal,
        scope_ticks: None,
        scope_viewport_w: 0.0,
        base: yinhe_types::TimelineViewBase {
            pixels_per_tick: 0.5,
            scroll_x: 0.0,
            scroll_y: 0.0,
            left_panel_width: 0.0,
            dirty: true,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        },
        layout,
        square_lock_ticks: None,
    };
    let job = yinhe_wgpu::build_render_job(
        pw,
        ph,
        &view,
        &yinhe_core::Selection::default(),
        &colors,
        0.0,
        false,
        0,
    );
    let model = make_midi(vec![(255, 0, 100, 0, 100), (5, 0, 100, 0, 100)]);
    let tv = vec![true];
    let empty: HashSet<(u16, u32, u8)> = HashSet::new();
    let hidden: HashSet<(u16, u32, u8)> = [(0, 0, 255)].into_iter().collect();
    let revisions = [0u64; KEY_COUNT];

    let (hidden_target, hidden_view) = make_target(&device, pw, ph);
    let (restored_target, restored_view) = make_target(&device, pw, ph);
    let (ref_target, ref_view) = make_target(&device, pw, ph);
    let mut renderer = setup_renderer(&device, &queue, &job);
    let mut cache = UploadSyncState::default();
    upload_state(&mut renderer, &model, &tv, &hidden, &revisions, &mut cache);
    draw_to(&device, &queue, &mut renderer, &hidden_view, pw, ph);
    let hidden_img = read_rgba(&device, &queue, &hidden_target, pw, ph);

    upload_state(&mut renderer, &model, &tv, &empty, &revisions, &mut cache);
    draw_to(&device, &queue, &mut renderer, &restored_view, pw, ph);
    let restored_img = read_rgba(&device, &queue, &restored_target, pw, ph);
    assert_ne!(hidden_img, restored_img, "恢复 key 255 后画面应变化");

    let mut reference = setup_renderer(&device, &queue, &job);
    let mut ref_cache = UploadSyncState::default();
    upload_state(
        &mut reference,
        &model,
        &tv,
        &empty,
        &revisions,
        &mut ref_cache,
    );
    draw_to(&device, &queue, &mut reference, &ref_view, pw, ph);
    let ref_img = read_rgba(&device, &queue, &ref_target, pw, ph);
    assert_eq!(restored_img, ref_img, "恢复后应与全新无隐藏上传逐像素一致");
    let non_black = restored_img
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[0] > 8 || p[1] > 8 || p[2] > 8)
        .count();
    assert!(non_black > 0, "256 键布局下 key 255 应在画面内");
}

/// 决策表：同帧编辑 + 轨道显隐 + 隐藏集合同时变化时，原始层与摘要层都基于
/// 同一新版本；不得先写部分旧摘要，结果必须与干净全量上传逐像素一致。
#[test]
fn simultaneous_edit_visibility_and_hidden_matches_fresh_upload() {
    let Some((device, queue)) = headless_components() else {
        return;
    };
    let pw = 800u32;
    let ph = 600u32;
    let colors = [[0.2, 0.7, 1.0, 1.0], [1.0, 0.3, 0.2, 1.0]];
    let old_model = make_midi(vec![
        (5, 0, 100, 0, 90),
        (5, 0, 200, 1, 80),
        (6, 50, 150, 0, 70),
    ]);
    let new_model = make_midi(vec![
        (5, 10, 120, 0, 120),
        (5, 0, 200, 1, 80),
        (5, 250, 280, 0, 100),
        (6, 50, 150, 0, 70),
    ]);
    let mut revisions = [0u64; KEY_COUNT];
    let old_tv = vec![true, true];
    let new_tv = vec![true, false];
    let old_hidden: HashSet<(u16, u32, u8)> = HashSet::new();
    let new_hidden: HashSet<(u16, u32, u8)> = [(0, 50, 6)].into_iter().collect();

    let (inc_target, inc_view) = make_target(&device, pw, ph);
    let (ref_target, ref_view) = make_target(&device, pw, ph);
    let (job, view) = render_job_view(pw, ph, 0.1, 0.0, &colors);
    let mut inc = setup_renderer(&device, &queue, &job);
    let mut reference = setup_renderer(&device, &queue, &job);
    let mut inc_cache = UploadSyncState::default();
    let mut ref_cache = UploadSyncState::default();
    upload_state(
        &mut inc,
        &old_model,
        &old_tv,
        &old_hidden,
        &revisions,
        &mut inc_cache,
    );

    // 同帧：改 key5 音符、插入新音符；同时切轨显隐、隐藏 key6 音符。
    let mut pending = vec![yinhe_editor_core::history::NoteDelta {
        before: vec![(
            yinhe_types::Note {
                id: 1,
                start_tick: 0,
                end_tick: 100,
                velocity: 90,
                track: 0,
            },
            5,
        )],
        after: vec![
            (
                yinhe_types::Note {
                    id: 1,
                    start_tick: 10,
                    end_tick: 120,
                    velocity: 120,
                    track: 0,
                },
                5,
            ),
            (
                yinhe_types::Note {
                    id: 4,
                    start_tick: 250,
                    end_tick: 280,
                    velocity: 100,
                    track: 0,
                },
                5,
            ),
        ],
    }];
    revisions[5] = 1;
    upload_state_with(
        &mut inc,
        &new_model,
        &new_tv,
        &new_hidden,
        &revisions,
        &mut inc_cache,
        2,
        Some(&mut pending),
    );
    assert!(pending.is_empty(), "同帧变化应消费增量日志");

    upload_state(
        &mut reference,
        &new_model,
        &new_tv,
        &new_hidden,
        &revisions,
        &mut ref_cache,
    );
    let view_ppus = [(0.1f32, "summary"), (0.5, "raw")];
    for (ppu, tag) in view_ppus {
        let v = yinhe_types::PianoRollView {
            base: yinhe_types::TimelineViewBase {
                pixels_per_tick: f64::from(ppu),
                ..view.base.clone()
            },
            ..view.clone()
        };
        let uniforms = yinhe_wgpu::build_render_job(
            pw,
            ph,
            &v,
            &yinhe_core::Selection::default(),
            &colors,
            0.0,
            false,
            0,
        )
        .uniforms;
        inc.upload_uniforms(uniforms);
        reference.upload_uniforms(uniforms);
        draw_to(&device, &queue, &mut inc, &inc_view, pw, ph);
        draw_to(&device, &queue, &mut reference, &ref_view, pw, ph);
        let a = read_rgba(&device, &queue, &inc_target, pw, ph);
        let b = read_rgba(&device, &queue, &ref_target, pw, ph);
        assert_eq!(a, b, "{tag}: 同帧编辑+显隐+隐藏应与干净上传一致");
    }
}

/// 修订增量路径必须真正上传发生修订变化的 key。
#[test]
fn revision_incremental_uploads_dirty_key() {
    let Some((device, queue)) = headless_components() else {
        return;
    };
    let mut renderer = InstanceRenderer::new(
        device.clone(),
        queue.clone(),
        wgpu::TextureFormat::Rgba8UnormSrgb,
    );
    let model = make_stress_model(1, 1000);
    let mut note_revisions = model.note_revisions;
    let hidden = HashSet::new();
    let tv = vec![true];
    let mut cache = UploadSyncState::default();
    upload_state(
        &mut renderer,
        &model,
        &tv,
        &hidden,
        &note_revisions,
        &mut cache,
    );
    let key = 5u8;
    let initial_revision = note_revisions[key as usize];
    assert_eq!(
        renderer.uploaded_key_revisions()[key as usize],
        initial_revision
    );

    note_revisions[key as usize] = initial_revision + 1;
    let mut doc_cache = cache;
    doc_cache.done_revision = 0;
    upload(GpuUploadState {
        pianoroll: &mut renderer,
        midi: Some(&model),
        revision: 2,
        note_revisions: &note_revisions,
        lod_enabled: false,
        track_visible: &tv,
        track_selected: &HashSet::new(),
        hidden_notes: &hidden,
        tv_hash: yinhe_wgpu::hash_bools(&tv),
        hidden_hash: yinhe_wgpu::hash_hidden(&hidden),
        sync: &mut doc_cache,
        cancel: None,
        pending_note_deltas: None,
    });
    assert_eq!(
        renderer.uploaded_key_revisions()[key as usize],
        initial_revision + 1,
        "修订号变化的 key 必须被增量上传并更新已上传修订"
    );
}

fn render_job_view(
    pw: u32,
    ph: u32,
    ppu: f32,
    scroll_x: f32,
    track_colors: &[[f32; 4]],
) -> (yinhe_wgpu::PianorollRenderJob, yinhe_types::PianoRollView) {
    let view_data = yinhe_types::PianoRollView {
        key_height: 20.0,
        viewport_h: ph as f32,
        main_size: 0.0,
        orientation: yinhe_types::Orientation::Horizontal,
        scope_ticks: None,
        scope_viewport_w: 0.0,
        base: yinhe_types::TimelineViewBase {
            pixels_per_tick: f64::from(ppu),
            scroll_x: f64::from(scroll_x),
            scroll_y: 2000.0,
            left_panel_width: 60.0,
            dirty: true,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        },
        layout: yinhe_types::PitchLayout::default(),
        square_lock_ticks: None,
    };
    let job = yinhe_wgpu::build_render_job(
        pw,
        ph,
        &view_data,
        &yinhe_core::Selection::default(),
        track_colors,
        0.0,
        false,
        0,
    );
    (job, view_data)
}

fn diff_px(a: &[u8], b: &[u8]) -> usize {
    super::test_util::diff_images(a, b).1
}

fn model_notes(model: &MockMidi, key: u8) -> Vec<Note> {
    model.notes[key as usize].iter().copied().collect()
}

fn replace_model_notes(model: &mut MockMidi, key: u8, mut notes: Vec<Note>) {
    notes.sort_by_key(|n| n.start_tick);
    model.notes[key as usize] = NoteBucket::from_sorted(notes);
}

/// 增量编辑路径（原始层分段写/拷贝 + 全部摘要档段级替换）必须与
/// 重新全量上传逐像素一致，且单音符等长编辑只写 12B、不搬移整键。
#[test]
fn incremental_edits_match_full_upload_and_touch_only_changed_data() {
    let Some((device, queue)) = headless_components() else {
        return;
    };
    let pw = 800u32;
    let ph = 600u32;
    let colors = [[0.2, 0.7, 1.0, 1.0], [1.0, 0.3, 0.2, 1.0]];
    let (job, _) = render_job_view(pw, ph, 0.1, 0.0, &colors);
    let mut model = make_midi(vec![
        (60, 0, 100, 0, 100),
        (60, 0, 200, 1, 80),
        (60, 50, 150, 0, 70),
        (60, 50, 150, 1, 90),
        (60, 100, 400, 0, 120),
        (60, 420, 460, 1, 60),
        (62, 10, 60, 0, 100),
        (62, 30, 90, 1, 90),
        (61, 70, 120, 0, 85),
    ]);
    let mut revisions = [0u64; KEY_COUNT];
    let tv = vec![true, true];
    let hidden: HashSet<(u16, u32, u8)> = HashSet::new();
    let (inc_target, inc_view) = make_target(&device, pw, ph);
    let (ref_target, ref_view) = make_target(&device, pw, ph);
    let mut inc = setup_renderer(&device, &queue, &job);
    let mut reference = setup_renderer(&device, &queue, &job);
    let mut inc_cache = UploadSyncState::default();
    let mut ref_cache = UploadSyncState::default();
    let mut revision = 1u64;
    upload_state_with(
        &mut inc,
        &model,
        &tv,
        &hidden,
        &revisions,
        &mut inc_cache,
        revision,
        None,
    );
    upload_state_with(
        &mut reference,
        &model,
        &tv,
        &hidden,
        &revisions,
        &mut ref_cache,
        revision,
        None,
    );

    let compare_views = |inc: &mut InstanceRenderer,
                         reference: &mut InstanceRenderer,
                         device: &wgpu::Device,
                         queue: &wgpu::Queue,
                         label: &str| {
        for (ppu, scroll_x, tag) in [
            (0.1f32, 0.0f32, "summary16"),
            (0.04, 0.0, "summary64"),
            (0.01, 0.0, "summary256"),
            (0.002, 0.0, "summary1024"),
            (0.5, 0.0, "raw"),
        ] {
            let view = yinhe_types::PianoRollView {
                key_height: 20.0,
                viewport_h: ph as f32,
                main_size: 0.0,
                orientation: yinhe_types::Orientation::Horizontal,
                scope_ticks: None,
                scope_viewport_w: 0.0,
                base: yinhe_types::TimelineViewBase {
                    pixels_per_tick: f64::from(ppu),
                    scroll_x: f64::from(scroll_x),
                    scroll_y: 2000.0,
                    left_panel_width: 60.0,
                    dirty: true,
                    track_panel_row_height: 40.0,
                    track_panel_scroll_y: 0.0,
                    follow_target: None,
                    follow_anim_start: 0.0,
                    follow_anim_elapsed: 0.0,
                },
                layout: yinhe_types::PitchLayout::default(),
                square_lock_ticks: None,
            };
            let uniforms = yinhe_wgpu::build_render_job(
                pw,
                ph,
                &view,
                &yinhe_core::Selection::default(),
                &colors,
                0.0,
                false,
                0,
            )
            .uniforms;
            inc.upload_uniforms(uniforms);
            reference.upload_uniforms(uniforms);
            draw_to(device, queue, inc, &inc_view, pw, ph);
            draw_to(device, queue, reference, &ref_view, pw, ph);
            let a = read_rgba(device, queue, &inc_target, pw, ph);
            let b = read_rgba(device, queue, &ref_target, pw, ph);
            assert_eq!(
                diff_px(&a, &b),
                0,
                "{label}/{tag}: 增量上传与全量重传必须逐像素一致"
            );
        }
    };
    compare_views(&mut inc, &mut reference, &device, &queue, "init");

    let step_edit = |inc: &mut InstanceRenderer,
                     reference: &mut InstanceRenderer,
                     model: &MockMidi,
                     delta: NoteDelta,
                     revisions: &mut [u64; KEY_COUNT],
                     inc_cache: &mut UploadSyncState,
                     ref_cache: &mut UploadSyncState,
                     revision: &mut u64,
                     label: &str|
     -> yinhe_wgpu::GpuUploadStats {
        for (_, key) in delta.before.iter().chain(delta.after.iter()) {
            revisions[*key as usize] += 1;
        }
        *revision += 1;
        let mut pending = vec![delta];
        let before = inc.gpu_upload_stats();
        upload_state_with(
            inc,
            model,
            &tv,
            &hidden,
            revisions,
            inc_cache,
            *revision,
            Some(&mut pending),
        );
        assert!(pending.is_empty(), "{label}: 增量日志应被消费");
        let stats_diff = {
            let after = inc.gpu_upload_stats();
            yinhe_wgpu::GpuUploadStats {
                note_bytes: after.note_bytes - before.note_bytes,
                note_calls: after.note_calls - before.note_calls,
                summary_bytes: after.summary_bytes - before.summary_bytes,
                summary_calls: after.summary_calls - before.summary_calls,
                copy_bytes: after.copy_bytes - before.copy_bytes,
                copy_calls: after.copy_calls - before.copy_calls,
                ..Default::default()
            }
        };
        reference.clear_cull();
        *ref_cache = UploadSyncState::default();
        upload_state_with(
            reference, model, &tv, &hidden, revisions, ref_cache, *revision, None,
        );
        stats_diff
    };

    // 0) 纯修订号变化：0 字节、0 调用。
    revision += 1;
    let before = inc.gpu_upload_stats();
    upload_state_with(
        &mut inc,
        &model,
        &tv,
        &hidden,
        &revisions,
        &mut inc_cache,
        revision,
        None,
    );
    let after = inc.gpu_upload_stats();
    assert_eq!(after.note_bytes, before.note_bytes);
    assert_eq!(after.summary_bytes, before.summary_bytes);
    assert_eq!(after.copy_calls, before.copy_calls);

    // 1) 速度修改（排序不变）：只写 12B 原始实例，无 GPU 搬移。
    let mut key60 = model_notes(&model, 60);
    let target = key60
        .iter_mut()
        .find(|n| n.start_tick == 420 && n.id != 0)
        .expect("target note");
    let old = *target;
    target.velocity = 127;
    let new = *target;
    replace_model_notes(&mut model, 60, key60);
    let delta = NoteDelta {
        before: vec![(old, 60)],
        after: vec![(new, 60)],
    };
    let st = step_edit(
        &mut inc,
        &mut reference,
        &model,
        delta,
        &mut revisions,
        &mut inc_cache,
        &mut ref_cache,
        &mut revision,
        "velocity",
    );
    assert_eq!(st.note_bytes, 12, "等长单音符力度修改只写 12B");
    assert_eq!(st.note_calls, 1);
    assert_eq!(st.copy_calls, 0, "排序不变不得搬移");
    compare_views(&mut inc, &mut reference, &device, &queue, "velocity");

    // 2) 块内移动起点（同 key 重排）：走 GPU 拷贝，CPU 写入小。
    let mut key60 = model_notes(&model, 60);
    let idx = key60
        .iter()
        .position(|n| n.start_tick == 420)
        .expect("note");
    let old = key60[idx];
    key60[idx].start_tick = 280;
    key60[idx].end_tick = 320;
    let new = key60[idx];
    replace_model_notes(&mut model, 60, key60);
    let st = step_edit(
        &mut inc,
        &mut reference,
        &model,
        NoteDelta {
            before: vec![(old, 60)],
            after: vec![(new, 60)],
        },
        &mut revisions,
        &mut inc_cache,
        &mut ref_cache,
        &mut revision,
        "move-in-key",
    );
    assert!(st.copy_calls > 0, "重排应走 GPU 搬移");
    compare_views(&mut inc, &mut reference, &device, &queue, "move-in-key");

    // 3) 变长/改 gate（同 key 同块计数不变，但终点变长）。
    let mut key60 = model_notes(&model, 60);
    let idx = key60
        .iter()
        .position(|n| n.start_tick == 280)
        .expect("note");
    let old = key60[idx];
    key60[idx].end_tick = 500;
    let new = key60[idx];
    replace_model_notes(&mut model, 60, key60);
    step_edit(
        &mut inc,
        &mut reference,
        &model,
        NoteDelta {
            before: vec![(old, 60)],
            after: vec![(new, 60)],
        },
        &mut revisions,
        &mut inc_cache,
        &mut ref_cache,
        &mut revision,
        "resize",
    );
    compare_views(&mut inc, &mut reference, &device, &queue, "resize");

    // 4) 插入新音符（数量变化）：新 buffer 拷贝 + 新段写入。
    let mut key60 = model_notes(&model, 60);
    let inserted = Note {
        id: 9001,
        start_tick: 160,
        end_tick: 220,
        velocity: 77,
        track: 1,
    };
    key60.push(inserted);
    replace_model_notes(&mut model, 60, key60);
    let st = step_edit(
        &mut inc,
        &mut reference,
        &model,
        NoteDelta {
            before: vec![],
            after: vec![(inserted, 60)],
        },
        &mut revisions,
        &mut inc_cache,
        &mut ref_cache,
        &mut revision,
        "insert",
    );
    assert!(st.copy_calls > 0 && st.note_bytes <= 12);
    compare_views(&mut inc, &mut reference, &device, &queue, "insert");

    // 5) 删除一个音符（数量变化）。
    let mut key62 = model_notes(&model, 62);
    let removed = key62
        .iter()
        .copied()
        .find(|n| n.start_tick == 30)
        .expect("note");
    key62.retain(|n| n.id != removed.id);
    replace_model_notes(&mut model, 62, key62);
    step_edit(
        &mut inc,
        &mut reference,
        &model,
        NoteDelta {
            before: vec![(removed, 62)],
            after: vec![],
        },
        &mut revisions,
        &mut inc_cache,
        &mut ref_cache,
        &mut revision,
        "delete",
    );
    compare_views(&mut inc, &mut reference, &device, &queue, "delete");

    // 6) 跨 key 移动（旧 key 删除 + 新 key 插入，长音跨块摘要）。
    let mut key61 = model_notes(&model, 61);
    let old = key61
        .iter()
        .copied()
        .find(|n| n.start_tick == 70)
        .expect("note");
    key61.retain(|n| n.id != old.id);
    replace_model_notes(&mut model, 61, key61);
    let moved = Note {
        id: old.id,
        start_tick: 120,
        end_tick: 700,
        velocity: old.velocity,
        track: old.track,
    };
    let mut key64 = model_notes(&model, 64);
    key64.push(moved);
    replace_model_notes(&mut model, 64, key64);
    step_edit(
        &mut inc,
        &mut reference,
        &model,
        NoteDelta {
            before: vec![(old, 61)],
            after: vec![(moved, 64)],
        },
        &mut revisions,
        &mut inc_cache,
        &mut ref_cache,
        &mut revision,
        "cross-key-move",
    );
    compare_views(&mut inc, &mut reference, &device, &queue, "cross-key-move");

    // 7) 跨块远移 + 改轨（旧/新摘要块不相邻，校验多段 patch 与块数变化）。
    let mut key60 = model_notes(&model, 60);
    let old = key60
        .iter()
        .copied()
        .find(|n| n.start_tick == 100 && n.end_tick == 400)
        .expect("long note");
    let oi = key60.iter().position(|n| n.id == old.id).expect("idx");
    key60[oi].start_tick = 3600;
    key60[oi].end_tick = 3700;
    key60[oi].track = 1;
    let new = key60[oi];
    replace_model_notes(&mut model, 60, key60);
    step_edit(
        &mut inc,
        &mut reference,
        &model,
        NoteDelta {
            before: vec![(old, 60)],
            after: vec![(new, 60)],
        },
        &mut revisions,
        &mut inc_cache,
        &mut ref_cache,
        &mut revision,
        "far-move-track",
    );
    compare_views(&mut inc, &mut reference, &device, &queue, "far-move-track");

    // 8) 同一帧内两次修改同一音符：合并日志后只应用最终状态。
    let mut key60 = model_notes(&model, 60);
    let old = key60
        .iter()
        .copied()
        .find(|n| n.start_tick == 0 && n.end_tick == 100)
        .expect("note");
    let mid = Note {
        velocity: 110,
        ..old
    };
    let fin = Note {
        velocity: 125,
        ..old
    };
    let oi = key60.iter().position(|n| n.id == old.id).expect("idx");
    key60[oi] = fin;
    replace_model_notes(&mut model, 60, key60);
    revisions[60] += 1;
    revision += 1;
    let mut pending = vec![
        NoteDelta {
            before: vec![(old, 60)],
            after: vec![(mid, 60)],
        },
        NoteDelta {
            before: vec![(mid, 60)],
            after: vec![(fin, 60)],
        },
    ];
    upload_state_with(
        &mut inc,
        &model,
        &tv,
        &hidden,
        &revisions,
        &mut inc_cache,
        revision,
        Some(&mut pending),
    );
    assert!(pending.is_empty());
    reference.clear_cull();
    ref_cache = UploadSyncState::default();
    upload_state_with(
        &mut reference,
        &model,
        &tv,
        &hidden,
        &revisions,
        &mut ref_cache,
        revision,
        None,
    );
    compare_views(&mut inc, &mut reference, &device, &queue, "coalesced");
}

/// 生产编辑日志链路：Document 的 add/set_end/delete 与 undo/redo 写入
/// pending_gpu_note_deltas，增量上传消费后逐像素等同全量重传；无变化编辑
/// 不产生日志/写入，旁观音符不受影响。
#[test]
fn document_edit_and_undo_redo_flow_matches_full_upload() {
    let Some((device, queue)) = headless_components() else {
        return;
    };
    let pw = 800u32;
    let ph = 600u32;
    let colors = [[0.2, 0.7, 1.0, 1.0], [1.0, 0.3, 0.2, 1.0]];
    let (job, _) = render_job_view(pw, ph, 0.1, 0.0, &colors);
    let mut doc = Document::empty();
    let tv = vec![true; 16];

    let add = |doc: &mut Document, track: u16, key: u8, start: u32, end: u32, vel: u8| {
        let before = doc.capture_snapshot();
        let ev = NoteEvent {
            id: 0,
            start_tick: start,
            end_tick: end,
            key,
            velocity: vel,
        };
        let action = doc.add_note(track, ev).expect("add_note");
        doc.push_undo(action, "add", before);
    };
    add(&mut doc, 1, 60, 0, 100, 90);
    add(&mut doc, 1, 60, 50, 150, 80);
    add(&mut doc, 2, 60, 420, 460, 60);
    add(&mut doc, 1, 62, 30, 90, 100);
    add(&mut doc, 2, 64, 70, 120, 70);

    let (inc_target, inc_view) = make_target(&device, pw, ph);
    let (ref_target, ref_view) = make_target(&device, pw, ph);
    let mut inc = setup_renderer(&device, &queue, &job);
    let mut reference = setup_renderer(&device, &queue, &job);
    let mut inc_cache = UploadSyncState::default();
    let mut ref_cache = UploadSyncState::default();
    let hidden: HashSet<(u16, u32, u8)> = HashSet::new();

    // 初始上传（全量；日志一并清空）。
    for (r, c) in [(&mut inc, &mut inc_cache), (&mut reference, &mut ref_cache)] {
        upload_state_with(
            r,
            doc.data.model.as_ref(),
            &tv,
            &hidden,
            &doc.data.model.note_revisions,
            c,
            doc.data.revision,
            Some(&mut doc.data.pending_gpu_note_deltas),
        );
    }
    assert!(doc.data.pending_gpu_note_deltas.is_empty());

    let compare = |inc: &mut InstanceRenderer,
                   reference: &mut InstanceRenderer,
                   inc_cache: &mut UploadSyncState,
                   ref_cache: &mut UploadSyncState,
                   doc: &mut Document,
                   label: &str| {
        let before = inc.gpu_upload_stats();
        upload_state_with(
            inc,
            doc.data.model.as_ref(),
            &tv,
            &hidden,
            &doc.data.model.note_revisions,
            inc_cache,
            doc.data.revision,
            Some(&mut doc.data.pending_gpu_note_deltas),
        );
        assert!(
            doc.data.pending_gpu_note_deltas.is_empty(),
            "{label}: 日志应被增量上传消费"
        );
        let after = inc.gpu_upload_stats();
        let diff = yinhe_wgpu::GpuUploadStats {
            note_bytes: after.note_bytes - before.note_bytes,
            note_calls: after.note_calls - before.note_calls,
            summary_bytes: after.summary_bytes - before.summary_bytes,
            summary_calls: after.summary_calls - before.summary_calls,
            copy_bytes: after.copy_bytes - before.copy_bytes,
            copy_calls: after.copy_calls - before.copy_calls,
            ..Default::default()
        };
        reference.clear_cull();
        *ref_cache = UploadSyncState::default();
        upload_state_with(
            reference,
            doc.data.model.as_ref(),
            &tv,
            &hidden,
            &doc.data.model.note_revisions,
            ref_cache,
            doc.data.revision,
            None,
        );
        for (ppu, tag) in [(0.1f32, "summary"), (0.5, "raw")] {
            let view = yinhe_types::PianoRollView {
                key_height: 20.0,
                viewport_h: ph as f32,
                main_size: 0.0,
                orientation: yinhe_types::Orientation::Horizontal,
                scope_ticks: None,
                scope_viewport_w: 0.0,
                base: yinhe_types::TimelineViewBase {
                    pixels_per_tick: f64::from(ppu),
                    scroll_x: 0.0,
                    scroll_y: 2000.0,
                    left_panel_width: 60.0,
                    dirty: true,
                    track_panel_row_height: 40.0,
                    track_panel_scroll_y: 0.0,
                    follow_target: None,
                    follow_anim_start: 0.0,
                    follow_anim_elapsed: 0.0,
                },
                layout: yinhe_types::PitchLayout::default(),
                square_lock_ticks: None,
            };
            let uniforms = yinhe_wgpu::build_render_job(
                pw,
                ph,
                &view,
                &yinhe_core::Selection::default(),
                &colors,
                0.0,
                false,
                0,
            )
            .uniforms;
            inc.upload_uniforms(uniforms);
            reference.upload_uniforms(uniforms);
            draw_to(&device, &queue, inc, &inc_view, pw, ph);
            draw_to(&device, &queue, reference, &ref_view, pw, ph);
            let a = read_rgba(&device, &queue, &inc_target, pw, ph);
            let b = read_rgba(&device, &queue, &ref_target, pw, ph);
            assert_eq!(diff_px(&a, &b), 0, "{label}/{tag}: 像素不一致");
        }
        diff
    };

    // 1) 修改唯一音符的 end_tick（排序不变）→ 12B 直接写。
    let note = {
        let bucket = &doc.data.model.notes[60];
        *bucket.iter().find(|n| n.start_tick == 420).expect("note")
    };
    let before = doc.capture_snapshot();
    let action = doc
        .set_note_end_tick(60, note.start_tick, note.track, note.id, 500)
        .expect("set end");
    doc.push_undo(action, "set-end", before);
    let diff = compare(
        &mut inc,
        &mut reference,
        &mut inc_cache,
        &mut ref_cache,
        &mut doc,
        "set-end",
    );
    assert_eq!(diff.note_bytes, 12, "单音符等长/排序不变修改只写 12B");
    assert_eq!(diff.note_calls, 1);
    assert_eq!(diff.copy_calls, 0);

    // 2) 旁观 key 的删除：只动 key 62。
    let victim = *doc.data.model.notes[62]
        .iter()
        .find(|n| n.start_tick == 30)
        .expect("note");
    let before = doc.capture_snapshot();
    let action = doc
        .delete_single_note(victim.track, victim.start_tick, 62)
        .expect("delete");
    doc.push_undo(action, "delete", before);
    compare(
        &mut inc,
        &mut reference,
        &mut inc_cache,
        &mut ref_cache,
        &mut doc,
        "delete",
    );
    assert!(doc.data.model.notes[64].iter().any(|n| n.start_tick == 70));

    // 3) 新增音符到 key 60。
    add(&mut doc, 2, 60, 200, 260, 77);
    compare(
        &mut inc,
        &mut reference,
        &mut inc_cache,
        &mut ref_cache,
        &mut doc,
        "add",
    );

    // 4) 连续两次撤销（撤销新增、删除）与重做（删除恢复）。
    assert!(doc.undo());
    compare(
        &mut inc,
        &mut reference,
        &mut inc_cache,
        &mut ref_cache,
        &mut doc,
        "undo-add",
    );
    assert!(doc.undo());
    compare(
        &mut inc,
        &mut reference,
        &mut inc_cache,
        &mut ref_cache,
        &mut doc,
        "undo-delete",
    );
    assert!(doc.redo());
    compare(
        &mut inc,
        &mut reference,
        &mut inc_cache,
        &mut ref_cache,
        &mut doc,
        "redo-delete",
    );

    // 5) 无变化编辑不写日志、不推进 revision、不写 GPU。
    let rev_before = doc.data.revision;
    let pending_len = doc.data.pending_gpu_note_deltas.len();
    let cur = *doc.data.model.notes[60]
        .iter()
        .find(|n| n.start_tick == 420)
        .expect("note");
    let same_end = doc.set_note_end_tick(60, cur.start_tick, cur.track, cur.id, cur.end_tick);
    assert!(same_end.is_none(), "无变化编辑不应产生 undo action");
    assert_eq!(doc.data.revision, rev_before);
    assert_eq!(doc.data.pending_gpu_note_deltas.len(), pending_len);
    let before = inc.gpu_upload_stats();
    upload_state_with(
        &mut inc,
        doc.data.model.as_ref(),
        &tv,
        &hidden,
        &doc.data.model.note_revisions,
        &mut inc_cache,
        doc.data.revision,
        Some(&mut doc.data.pending_gpu_note_deltas),
    );
    let after = inc.gpu_upload_stats();
    assert_eq!(after.note_bytes, before.note_bytes);
    assert_eq!(after.summary_bytes, before.summary_bytes);
    assert_eq!(after.copy_calls, before.copy_calls);

    // 6) 操作式 MoveNotes（无 clamp/重叠）：移动、Undo、Redo 都必须走增量，
    // 而不是因为 UndoAction 不含 NoteDelta 就退回整键重建。
    let moved_notes: Vec<yinhe_types::Note> = doc.data.model.notes[60]
        .iter()
        .filter(|n| n.start_tick >= 50)
        .copied()
        .collect();
    assert_eq!(moved_notes.len(), 2);
    let mut move_sel = yinhe_core::Selection::default();
    move_sel.add_scan_rect((50, 1000, 60, 60, 0, u16::MAX));
    move_sel.set_members(moved_notes.iter().map(|n| n.id));
    doc.edit.selected = move_sel.clone();
    doc.edit.allow_overlapping_notes = true;
    let before = doc.capture_snapshot();
    let action = doc.move_selected_notes(17, 0).expect("operational move");
    assert!(
        matches!(
            action,
            yinhe_editor_core::history::UndoAction::MoveNotes { .. }
        ),
        "无 clamp 移动应采用操作式 MoveNotes"
    );
    doc.push_undo(action, "move-operational", before);
    let diff = compare(
        &mut inc,
        &mut reference,
        &mut inc_cache,
        &mut ref_cache,
        &mut doc,
        "move-operational",
    );
    assert_eq!(diff.note_bytes, 2 * 12, "只应写入两个变化音符");
    assert_eq!(diff.note_calls, 1);
    assert_eq!(diff.copy_calls, 0);
    assert!(doc.undo());
    let diff = compare(
        &mut inc,
        &mut reference,
        &mut inc_cache,
        &mut ref_cache,
        &mut doc,
        "undo-move-operational",
    );
    assert_eq!(diff.note_bytes, 2 * 12);
    assert_eq!(diff.copy_calls, 0);
    assert!(doc.redo());
    let diff = compare(
        &mut inc,
        &mut reference,
        &mut inc_cache,
        &mut ref_cache,
        &mut doc,
        "redo-move-operational",
    );
    assert_eq!(diff.note_bytes, 2 * 12);
    assert_eq!(diff.copy_calls, 0);

    // 7) 操作式移动后立即 Undo（GPU 尚未同步中间状态）：日志完整且净变化为空，
    // Incremental 只更新版本，不写原始层/摘要、不拷贝。
    let before = doc.capture_snapshot();
    let action = doc
        .move_selected_notes(-17, 0)
        .expect("immediate undo move");
    assert!(matches!(
        action,
        yinhe_editor_core::history::UndoAction::MoveNotes { .. }
    ));
    doc.push_undo(action, "move-before-undo", before);
    assert!(doc.undo());
    let diff = compare(
        &mut inc,
        &mut reference,
        &mut inc_cache,
        &mut ref_cache,
        &mut doc,
        "operational-net-zero-undo",
    );
    assert_eq!(diff.note_bytes, 0);
    assert_eq!(diff.summary_bytes, 0);
    assert_eq!(diff.copy_calls, 0);
    assert_eq!(diff.note_calls, 0);
}

/// 操作式移动 + 拖动隐藏源音符 → 释放帧解除隐藏：记录隐藏/释放/撤销的
/// 上传动作与字节数（LOD 开/关对照）。
#[test]
fn hidden_drag_release_move_and_undo_uploads() {
    use yinhe_types::{HiddenNoteEntry, HiddenNotes};

    let Some((device, queue)) = headless_components() else {
        return;
    };
    let pw = 640u32;
    let ph = 400u32;
    let colors = [[0.2, 0.7, 1.0, 1.0]];
    let (job, _) = render_job_view(pw, ph, 0.1, 0.0, &colors);
    for lod_enabled in [false, true] {
        let mut doc = Document::empty();
        let mut model = yinhe_core::YinModel {
            tracks: vec![std::sync::Arc::new(yinhe_core::TrackData::new(0, 0))],
            ..Default::default()
        };
        model.load_track_notes(vec![vec![
            NoteEvent {
                id: 0,
                start_tick: 0,
                end_tick: 100,
                key: 60,
                velocity: 90,
            },
            NoteEvent {
                id: 0,
                start_tick: 50,
                end_tick: 150,
                key: 60,
                velocity: 80,
            },
            NoteEvent {
                id: 0,
                start_tick: 200,
                end_tick: 300,
                key: 60,
                velocity: 70,
            },
            NoteEvent {
                id: 0,
                start_tick: 10,
                end_tick: 50,
                key: 64,
                velocity: 60,
            },
        ]]);
        model.rebuild();
        doc.data.model = std::sync::Arc::new(model);
        let tv = vec![true; 16];
        let mut renderer = setup_renderer(&device, &queue, &job);
        renderer.set_lod_enabled(lod_enabled);
        let mut cache = UploadSyncState::default();
        let mut hidden = HiddenNotes::default();
        let upload_now = |renderer: &mut InstanceRenderer,
                          doc: &mut Document,
                          hidden: &HiddenNotes,
                          cache: &mut UploadSyncState|
         -> (
            UploadOutcome,
            yinhe_wgpu::GpuUploadStats,
            yinhe_wgpu::GpuUploadStats,
        ) {
            let before = renderer.gpu_upload_stats();
            let outcome = upload(GpuUploadState {
                pianoroll: renderer,
                midi: Some(doc.data.model.as_ref()),
                revision: doc.data.revision,
                note_revisions: &doc.data.model.note_revisions,
                lod_enabled,
                track_visible: &tv,
                track_selected: &HashSet::new(),
                hidden_notes: hidden,
                tv_hash: yinhe_wgpu::hash_bools(&tv),
                hidden_hash: HiddenFilter::hidden_hash(hidden),
                sync: cache,
                cancel: None,
                pending_note_deltas: Some(&mut doc.data.pending_gpu_note_deltas),
            });
            let after = renderer.gpu_upload_stats();
            (outcome, before, after)
        };
        let compare_full =
            |inc: &mut InstanceRenderer, doc: &Document, hidden_ref: &HiddenNotes, label: &str| {
                let mut reference = setup_renderer(&device, &queue, &job);
                reference.set_lod_enabled(lod_enabled);
                let mut ref_cache = UploadSyncState::default();
                let mut ref_pending = Vec::new();
                upload(GpuUploadState {
                    pianoroll: &mut reference,
                    midi: Some(doc.data.model.as_ref()),
                    revision: doc.data.revision,
                    note_revisions: &doc.data.model.note_revisions,
                    lod_enabled,
                    track_visible: &tv,
                    track_selected: &HashSet::new(),
                    hidden_notes: hidden_ref,
                    tv_hash: yinhe_wgpu::hash_bools(&tv),
                    hidden_hash: HiddenFilter::hidden_hash(hidden_ref),
                    sync: &mut ref_cache,
                    cancel: None,
                    pending_note_deltas: Some(&mut ref_pending),
                });
                let (inc_target, inc_view) = make_target(&device, pw, ph);
                let (ref_target, ref_view) = make_target(&device, pw, ph);
                for (ppu, tag) in [(0.1f32, "summary"), (0.5, "raw")] {
                    let view = yinhe_types::PianoRollView {
                        key_height: 20.0,
                        viewport_h: ph as f32,
                        main_size: 0.0,
                        orientation: yinhe_types::Orientation::Horizontal,
                        scope_ticks: None,
                        scope_viewport_w: 0.0,
                        base: yinhe_types::TimelineViewBase {
                            pixels_per_tick: f64::from(ppu),
                            scroll_x: 0.0,
                            scroll_y: 0.0,
                            left_panel_width: 60.0,
                            dirty: true,
                            track_panel_row_height: 40.0,
                            track_panel_scroll_y: 0.0,
                            follow_target: None,
                            follow_anim_start: 0.0,
                            follow_anim_elapsed: 0.0,
                        },
                        layout: yinhe_types::PitchLayout::default(),
                        square_lock_ticks: None,
                    };
                    let uniforms = yinhe_wgpu::build_render_job(
                        pw,
                        ph,
                        &view,
                        &yinhe_core::Selection::default(),
                        &colors,
                        0.0,
                        false,
                        0,
                    )
                    .uniforms;
                    inc.upload_uniforms(uniforms);
                    reference.upload_uniforms(uniforms);
                    draw_to(&device, &queue, inc, &inc_view, pw, ph);
                    draw_to(&device, &queue, &mut reference, &ref_view, pw, ph);
                    let a = read_rgba(&device, &queue, &inc_target, pw, ph);
                    let b = read_rgba(&device, &queue, &ref_target, pw, ph);
                    assert_eq!(
                        diff_px(&a, &b),
                        0,
                        "{label}/{tag}: LOD={lod_enabled} 增量与全量重传必须逐像素一致"
                    );
                }
            };
        let (initial, _, _) = upload_now(&mut renderer, &mut doc, &hidden, &mut cache);
        assert_eq!(initial.action, UploadAction::Full);
        let notes: Vec<(u8, Note)> = doc.data.model.notes[60]
            .iter()
            .filter(|n| n.start_tick < 160)
            .map(|n| (60u8, *n))
            .collect();
        assert_eq!(notes.len(), 2);
        let mut sel = yinhe_core::Selection::default();
        sel.add_scan_rect((0, 160, 60, 60, 0, u16::MAX));
        sel.set_members(notes.iter().map(|(_, n)| n.id));
        doc.edit.selected = sel;
        doc.edit.allow_overlapping_notes = true;

        // 拖动开始：隐藏源音符。
        for (key, note) in &notes {
            hidden.insert_entry(HiddenNoteEntry::from_note(
                note.id,
                *key,
                note.start_tick,
                note.end_tick,
                note.track,
                note.velocity,
            ));
        }
        let (hide_out, hb, ha) = upload_now(&mut renderer, &mut doc, &hidden, &mut cache);
        let hide_bytes = ha.note_bytes - hb.note_bytes;
        assert!(
            hide_out.partial_eligible,
            "LOD={lod_enabled} 隐藏开始应给出局部刷新范围"
        );
        assert_eq!(hide_out.note_edits.len(), 1, "仅受影响的 key60 需要重绘");
        assert_eq!(hide_out.note_edits[0].key, 60);
        if lod_enabled {
            assert_eq!(
                (
                    hide_out.note_edits[0].tick_lo,
                    hide_out.note_edits[0].tick_hi
                ),
                (0, u32::MAX),
                "摘要层按整 key 行局部重绘"
            );
        } else {
            assert!(
                hide_out.note_edits[0].tick_lo <= 50 && hide_out.note_edits[0].tick_hi >= 150,
                "Raw 层脏范围覆盖被隐藏音符的完整 tick 跨度"
            );
        }

        // 释放帧：解除隐藏并提交移动。
        hidden.clear();
        let before = doc.capture_snapshot();
        let action = doc.move_selected_notes(20, 0).expect("move");
        assert!(matches!(
            action,
            yinhe_editor_core::history::UndoAction::MoveNotes { .. }
        ));
        doc.push_undo(action, "move", before);
        let (release_out, rb, ra) = upload_now(&mut renderer, &mut doc, &hidden, &mut cache);
        let release_bytes = ra.note_bytes - rb.note_bytes;
        let release_summary = ra.summary_bytes - rb.summary_bytes;
        compare_full(&mut renderer, &doc, &hidden, "release");
        // Undo。
        assert!(doc.undo());
        doc.data.bump_revision();
        let (undo_out, ub, ua) = upload_now(&mut renderer, &mut doc, &hidden, &mut cache);
        let undo_bytes = ua.note_bytes - ub.note_bytes;
        let undo_summary = ua.summary_bytes - ub.summary_bytes;
        compare_full(&mut renderer, &doc, &hidden, "undo");
        if !lod_enabled {
            assert_eq!(hide_bytes, 24, "关 LOD 隐藏只写两个实例");
        }
        assert_eq!(release_out.action, UploadAction::Incremental);
        assert!(release_out.partial_eligible);
        assert_eq!(release_bytes, 2 * 12, "LOD 开关都只写两个移动音符");
        assert_eq!(undo_out.action, UploadAction::Incremental);
        assert_eq!(undo_bytes, 2 * 12);
        if lod_enabled {
            assert!(
                release_summary > 0 && undo_summary > 0,
                "LOD 开启时摘要仍需增量修补"
            );
        }
    }
}

/// 流式上传取消与半成品清理：取消后不留下部分 key/摘要；切换文档清空旧    /// 流式上传取消与半成品清理：取消后不留下部分 key/摘要；切换文档清空旧
/// 资源后重新全量上传，画面只包含新内容；完整流式上传与普通上传逐像素一致。
#[test]
fn streaming_upload_cancel_and_partial_release() {
    let Some((device, queue)) = headless_components() else {
        return;
    };
    let pw = 800u32;
    let ph = 600u32;
    let colors = [[0.2, 0.7, 1.0, 1.0]];
    let (job, _) = render_uniforms_and_colors(pw, ph, &colors);
    let old_model = make_midi(vec![(5, 0, 100, 0, 100), (7, 50, 150, 0, 80)]);
    let new_model = make_midi(vec![(5, 40, 80, 0, 90), (9, 120, 300, 0, 70)]);
    let tv = vec![true];
    let hidden = HashSet::new();
    let revisions = [0u64; KEY_COUNT];

    let (ref_target, ref_view) = make_target(&device, pw, ph);
    let mut reference = setup_renderer(&device, &queue, &job);
    let mut ref_cache = UploadSyncState::default();
    upload_state(
        &mut reference,
        &new_model,
        &tv,
        &hidden,
        &revisions,
        &mut ref_cache,
    );
    draw_to(&device, &queue, &mut reference, &ref_view, pw, ph);
    let ref_img = read_rgba(&device, &queue, &ref_target, pw, ph);

    let (gpu_target, gpu_view) = make_target(&device, pw, ph);
    let mut renderer = setup_renderer(&device, &queue, &job);
    let mut cache = UploadSyncState::default();
    let cancel = std::sync::atomic::AtomicBool::new(true);
    upload(GpuUploadState {
        pianoroll: &mut renderer,
        midi: Some(&old_model),
        revision: 1,
        note_revisions: &revisions,
        lod_enabled: true,
        track_visible: &tv,
        track_selected: &HashSet::new(),
        hidden_notes: &hidden,
        tv_hash: yinhe_wgpu::hash_bools(&tv),
        hidden_hash: yinhe_wgpu::hash_hidden(&hidden),
        sync: &mut cache,
        cancel: Some(&cancel),
        pending_note_deltas: None,
    });
    assert!(
        !renderer.cull_ready(),
        "取消的流式上传不得留下部分 key 使 cull_ready 提前为真"
    );
    assert!(
        renderer.uploaded_key_revisions().iter().all(|&r| r == 0),
        "取消后不得更新已上传修订"
    );
    assert_eq!(cache.done_revision, 0, "失败/取消不得提交完成版本");
    assert_eq!(cache.done_key, 0, "失败/取消不得提交完成 note key");

    // 模拟切文档/关闭前只上传了部分 key 的半成品，再清空并上传新文档。
    renderer.begin_streaming_cull_upload();
    let partial = yinhe_wgpu::build_key_notes(&old_model, 5, &hidden, &[]);
    assert!(renderer.stream_upload_key_raw(5, &partial, 1));
    let s0 = yinhe_wgpu::build_key_summary_from_source(&old_model, 5, 16, &tv, &hidden);
    assert!(renderer.stream_upload_key_summary(0, 5, &s0));
    renderer.flush_cull_stream_writes();
    renderer.begin_streaming_cull_upload();
    assert!(!renderer.cull_ready());
    assert!(renderer.uploaded_key_revisions().iter().all(|&r| r == 0));

    cancel.store(false, std::sync::atomic::Ordering::SeqCst);
    upload_state(
        &mut renderer,
        &new_model,
        &tv,
        &hidden,
        &revisions,
        &mut cache,
    );
    assert!(renderer.cull_ready());
    assert!(renderer.summary_ready());
    draw_to(&device, &queue, &mut renderer, &gpu_view, pw, ph);
    let gpu_img = read_rgba(&device, &queue, &gpu_target, pw, ph);
    assert_eq!(gpu_img, ref_img, "取消/清理后重新上传必须只显示新文档");
    let non_black = gpu_img
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[0] > 8 || p[1] > 8 || p[2] > 8)
        .count();
    assert!(non_black > 0, "视口内应有摘要段");
}

/// 纯决策：hash 组合入口 `from_hashes` 与按输入现算等价。
#[test]
fn note_buffer_key_from_hashes_matches_new() {
    let tv = vec![true, false, true];
    let hidden: HashSet<(u16, u32, u8)> = [(0, 120, 1), (1, 240, 2)].into_iter().collect();
    let tv_hash = yinhe_wgpu::hash_bools(&tv);
    let hidden_hash = yinhe_wgpu::hash_hidden(&hidden);
    assert_eq!(
        yinhe_wgpu::NoteBufferKey::from_hashes(42, tv_hash, hidden_hash).value(),
        42 ^ tv_hash ^ hidden_hash
    );
}

/// hidden 变化（拖拽按下/取消）走按 key 增量重建，恢复后逐像素一致。
#[test]
fn hidden_change_incremental_rebuild() {
    let Some((device, queue)) = headless_components() else {
        return;
    };
    let pw = 800u32;
    let ph = 600u32;
    let (target, target_view) = make_target(&device, pw, ph);
    let model = make_stress_model(1, 1000);
    let note_revisions = model.note_revisions;
    let tv = vec![true];
    let colors = [[0.2, 0.7, 1.0, 1.0]];
    let (job, _) = render_uniforms_and_colors(pw, ph, &colors);
    let mut renderer = setup_renderer(&device, &queue, &job);
    let mut cache = UploadSyncState::default();
    let empty = HashSet::new();
    upload_state(
        &mut renderer,
        &model,
        &tv,
        &empty,
        &note_revisions,
        &mut cache,
    );
    draw_to(&device, &queue, &mut renderer, &target_view, pw, ph);
    let px0 = read_rgba(&device, &queue, &target, pw, ph);

    let mut hidden: HashSet<(u16, u32, u8)> = HashSet::new();
    for n in (0..1000u32).filter(|n| n % 128 == 10) {
        hidden.insert((0, n * 120, 10));
    }
    upload_state(
        &mut renderer,
        &model,
        &tv,
        &hidden,
        &note_revisions,
        &mut cache,
    );
    draw_to(&device, &queue, &mut renderer, &target_view, pw, ph);
    let px1 = read_rgba(&device, &queue, &target, pw, ph);
    assert_ne!(px1, px0, "hidden 的音符应从显示中消失");

    upload_state(
        &mut renderer,
        &model,
        &tv,
        &empty,
        &note_revisions,
        &mut cache,
    );
    draw_to(&device, &queue, &mut renderer, &target_view, pw, ph);
    let px2 = read_rgba(&device, &queue, &target, pw, ph);
    assert_eq!(px2, px0, "取消拖拽后应逐像素恢复");
}

/// 摘要层切轨：第一帧就必须等于按当前显隐从源重算的 CPU 参考画面；
/// 连续隐藏第一、第二主导候选再恢复、多轨同时修改都逐像素一致。
#[test]
fn track_visibility_summary_first_frame_matches_cpu_reference() {
    let Some((device, queue)) = headless_components() else {
        return;
    };
    let pw = 800u32;
    let ph = 600u32;
    let colors = [
        [0.2, 0.7, 1.0, 1.0],
        [1.0, 0.2, 0.2, 1.0],
        [0.2, 1.0, 0.3, 1.0],
    ];
    let (job, _) = render_uniforms_and_colors(pw, ph, &colors);
    // ppu=0.1 → 16 tick 摘要档。三条轨道同键同块，存在票数/起止/力度差异。
    let model = make_midi(vec![
        (5, 0, 200, 0, 90),
        (5, 30, 50, 0, 60),
        (5, 10, 150, 1, 127),
        (5, 20, 120, 2, 100),
        (5, 300, 400, 0, 100),
        (5, 320, 360, 1, 70),
        (5, 330, 390, 2, 110),
    ]);
    let revisions = [0u64; KEY_COUNT];
    let empty = HashSet::new();
    let block = *yinhe_wgpu::SUMMARY_BLOCK_TICKS.last().unwrap();
    let (ref_target, ref_view) = make_target(&device, pw, ph);
    let (gpu_target, gpu_view) = make_target(&device, pw, ph);
    let mut ref_renderer = setup_renderer(&device, &queue, &job);
    let mut gpu_renderer = setup_renderer(&device, &queue, &job);
    let mut cache = UploadSyncState::default();

    let mut ref_key = 0u64;
    for tv in [
        vec![true, true, true],
        vec![false, true, true],  // 隐藏第一候选 track0 → track1
        vec![false, false, true], // 隐藏第二候选 track1 → track2
        vec![false, true, true],
        vec![true, false, true],
        vec![true, true, true],
        vec![false, true, false],
        vec![true, true, true],
    ] {
        upload_state(
            &mut gpu_renderer,
            &model,
            &tv,
            &empty,
            &revisions,
            &mut cache,
        );
        draw_to(&device, &queue, &mut gpu_renderer, &gpu_view, pw, ph);
        let gpu_img = read_rgba(&device, &queue, &gpu_target, pw, ph);

        // 独立 CPU 参考：从源按当前显隐构建同一档摘要，走 legacy 绘制。
        let (summary, _) = yinhe_wgpu::build_summary_from_source(&model, block, &tv, &empty);
        ref_renderer.upload_track_colors(&job.track_colors);
        ref_renderer.upload_selection(&job.selection);
        ref_renderer.upload_uniforms(job.uniforms);
        ref_key += 1;
        ref_renderer.upload_owned_notes(0, ref_key, summary);
        draw_to(&device, &queue, &mut ref_renderer, &ref_view, pw, ph);
        let ref_img = read_rgba(&device, &queue, &ref_target, pw, ph);
        let diff = gpu_img
            .as_chunks::<4>()
            .0
            .iter()
            .zip(ref_img.as_chunks::<4>().0.iter())
            .filter(|(a, b)| a != b)
            .count();
        let non_black = gpu_img
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] > 8 || p[1] > 8 || p[2] > 8)
            .count();
        let ref_non_black = ref_img
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] > 8 || p[1] > 8 || p[2] > 8)
            .count();
        if diff != 0 {
            let sample: Vec<String> = gpu_img
                .as_chunks::<4>()
                .0
                .iter()
                .zip(ref_img.as_chunks::<4>().0.iter())
                .enumerate()
                .filter(|(_, (a, b))| a != b)
                .take(6)
                .map(|(i, (a, b))| format!("i={i} gpu={a:?} ref={b:?}"))
                .collect();
            panic!(
                "切轨 {:?} 后第一帧不一致 diff={diff} (gpu_nonblack={non_black} ref_nonblack={ref_non_black}) {sample:?}",
                tv
            );
        }
        assert!(non_black > 0, "视口内应有可见摘要段");
    }
}

/// 上传结果摘要：普通音符增量上传报告受影响范围供局部重绘；撤销同样
/// 报告旧范围；隐藏变化等非纯音符增量不得标记为可局部重绘。
#[test]
fn incremental_note_edit_reports_partial_ranges_and_undo() {
    let Some((device, queue)) = headless_components() else {
        return;
    };
    let pw = 640u32;
    let ph = 400u32;
    let colors = [[0.2, 0.7, 1.0, 1.0], [1.0, 0.3, 0.2, 1.0]];
    let (job, _) = render_job_view(pw, ph, 0.1, 0.0, &colors);
    let mut doc = Document::empty();
    let tv = vec![true; 16];
    let hidden: HashSet<(u16, u32, u8)> = HashSet::new();
    let add = |doc: &mut Document, key: u8, start: u32, end: u32, vel: u8| {
        let before = doc.capture_snapshot();
        let ev = NoteEvent {
            id: 0,
            start_tick: start,
            end_tick: end,
            key,
            velocity: vel,
        };
        let action = doc.add_note(1, ev).expect("add_note");
        doc.push_undo(action, "add", before);
    };
    add(&mut doc, 60, 10, 90, 90);
    let mut renderer = setup_renderer(&device, &queue, &job);
    let mut cache = UploadSyncState::default();
    let upload_doc = |renderer: &mut InstanceRenderer,
                      doc: &mut Document,
                      cache: &mut UploadSyncState,
                      hidden: &HashSet<(u16, u32, u8)>| {
        upload(GpuUploadState {
            pianoroll: renderer,
            midi: Some(doc.data.model.as_ref()),
            revision: doc.data.revision,
            note_revisions: &doc.data.model.note_revisions,
            lod_enabled: false,
            track_visible: &tv,
            track_selected: &HashSet::new(),
            hidden_notes: hidden,
            tv_hash: yinhe_wgpu::hash_bools(&tv),
            hidden_hash: yinhe_wgpu::hash_hidden(hidden),
            sync: cache,
            cancel: None,
            pending_note_deltas: Some(&mut doc.data.pending_gpu_note_deltas),
        })
    };
    let initial = upload_doc(&mut renderer, &mut doc, &mut cache, &hidden);
    assert!(!initial.partial_eligible, "首次全量上传不是增量编辑");

    let before = doc.capture_snapshot();
    let ev = NoteEvent {
        id: 0,
        start_tick: 40,
        end_tick: 120,
        key: 60,
        velocity: 100,
    };
    let action = doc.add_note(1, ev).expect("add_note");
    doc.push_undo(action, "add", before);
    doc.data.bump_revision();
    let added = upload_doc(&mut renderer, &mut doc, &mut cache, &hidden);
    assert!(added.partial_eligible, "单音符新增应可局部刷新");
    assert_eq!(
        added.note_edits,
        vec![DirtyKeyRange {
            key: 60,
            tick_lo: 40,
            tick_hi: 120
        }]
    );

    doc.undo_with_sync();
    doc.data.bump_revision();
    let undone = upload_doc(&mut renderer, &mut doc, &mut cache, &hidden);
    assert!(undone.partial_eligible, "撤销单音符应可局部刷新");
    assert_eq!(
        undone.note_edits,
        vec![DirtyKeyRange {
            key: 60,
            tick_lo: 40,
            tick_hi: 120
        }]
    );

    // 隐藏阻断：隐藏当前 key 触发整键重建，不允许局部刷新。
    let hidden_block: HashSet<(u16, u32, u8)> = [(1, 40, 60)].into_iter().collect();
    let hidden_out = upload_doc(&mut renderer, &mut doc, &mut cache, &hidden_block);
    assert!(!hidden_out.partial_eligible, "显隐变化不得局部刷新");
}

/// 区域生成音符 id 恒为 0：隐藏 diff 必须按几何元组比较，
/// 多条区域条目不能因同 id 互相覆盖而漏切或重复切。
#[test]
fn hidden_toggles_diff_covers_region_entries_per_geometry() {
    use super::hidden_toggles_from_diff;
    use yinhe_types::HiddenNoteEntry;
    let region_a = HiddenNoteEntry::from_note(0, 60, 100, 220, 1, 90);
    let region_b = HiddenNoteEntry::from_note(0, 60, 240, 360, 1, 90);
    let raw = HiddenNoteEntry::from_note(7, 62, 0, 120, 0, 100);

    // 空 -> 区域+普通：三条各切一次（旧按 id 建表会只剩一条区域条目）。
    let toggles = hidden_toggles_from_diff(&[], &[region_a, region_b, raw]).expect("应全几何");
    assert_eq!(toggles.len(), 3, "每条几何各生成一个隐藏切换");
    assert!(toggles.iter().all(|&(_, _, hidden)| hidden));
    assert_eq!(
        toggles
            .iter()
            .filter(|&&(key, _, _)| key == 60)
            .count(),
        2,
        "同一 key 的两条区域条目都必须切换"
    );

    // 仅区域 A 恢复：只生成一条取消隐藏，B 与普通音符不动。
    let toggles =
        hidden_toggles_from_diff(&[region_a, region_b, raw], &[region_b, raw]).expect("应全几何");
    assert_eq!(toggles.len(), 1);
    assert_eq!(toggles[0].0, 60);
    assert_eq!(toggles[0].1.start_tick, 100);
    assert!(!toggles[0].2);
    assert_eq!(toggles[0].1.id, 0);
}

/// 生产 HiddenNotes（带完整几何条目）隐藏切换：只写受影响实例的 12B，
/// 不重建整 key 缓冲；画面与全新全量上传逐像素一致；恢复后同样只写差异。
#[test]
fn hidden_toggle_with_note_entries_patches_only_changed_instances() {
    let Some((device, queue)) = headless_components() else {
        return;
    };
    let pw = 800u32;
    let ph = 600u32;
    let colors = [[0.2, 0.7, 1.0, 1.0], [1.0, 0.3, 0.2, 1.0]];
    let (_, mut view) = render_job_view(pw, ph, 0.5, 0.0, &colors);
    view.base.scroll_y = 900.0;
    let job = yinhe_wgpu::build_render_job(
        pw,
        ph,
        &view,
        &yinhe_core::Selection::default(),
        &colors,
        0.0,
        false,
        0,
    );
    let mut doc = Document::empty();
    let tv = vec![true; 16];
    let mut add = |key: u8, start: u32, end: u32, vel: u8| {
        let before = doc.capture_snapshot();
        let ev = NoteEvent {
            id: 0,
            start_tick: start,
            end_tick: end,
            key,
            velocity: vel,
        };
        let action = doc.add_note(1, ev).expect("add_note");
        doc.push_undo(action, "add", before);
    };
    for i in 0..32u32 {
        add(60, i * 20, i * 20 + 15, 70 + (i % 40) as u8);
    }
    add(62, 40, 120, 90);
    doc.data.pending_gpu_note_deltas.clear();
    let empty_hidden = yinhe_types::HiddenNotes::default();
    let mut hidden_builder = yinhe_types::HiddenNotesBuilder::new();
    for note in doc.data.model.notes[60].iter().take(5) {
        hidden_builder.insert_entry(yinhe_types::HiddenNoteEntry::from_note(
            note.id,
            60,
            note.start_tick,
            note.end_tick,
            note.track,
            note.velocity,
        ));
    }
    let hidden = hidden_builder.build();

    let mut renderer = setup_renderer(&device, &queue, &job);
    let mut reference = setup_renderer(&device, &queue, &job);
    let mut cache = UploadSyncState::default();
    let mut ref_cache = UploadSyncState::default();
    let upload_hidden = |r: &mut InstanceRenderer,
                         doc: &Document,
                         cache: &mut UploadSyncState,
                         hidden: &yinhe_types::HiddenNotes|
     -> UploadOutcome {
        upload(GpuUploadState {
            pianoroll: r,
            midi: Some(doc.data.model.as_ref()),
            revision: doc.data.revision,
            note_revisions: &doc.data.model.note_revisions,
            lod_enabled: false,
            track_visible: &tv,
            track_selected: &HashSet::new(),
            hidden_notes: hidden,
            tv_hash: yinhe_wgpu::hash_bools(&tv),
            hidden_hash: yinhe_wgpu::hash_hidden(hidden),
            sync: cache,
            cancel: None,
            pending_note_deltas: None,
        })
    };
    let _ = upload_hidden(&mut renderer, &doc, &mut cache, &empty_hidden);
    assert!(
        cache
            .done_hidden_entries
            .as_deref()
            .is_some_and(|e| e.is_empty()),
        "初始上传应记录支持枚举的空隐藏表"
    );
    let (target, view_tex) = make_target(&device, pw, ph);
    let (ref_target, ref_view) = make_target(&device, pw, ph);

    // 隐藏 5 个音符：只能写入 5×12B，不得重建整 key（32×12B+）。
    let before = renderer.gpu_upload_stats();
    let out = upload_hidden(&mut renderer, &doc, &mut cache, &hidden);
    let after = renderer.gpu_upload_stats();
    assert_eq!(
        after.note_bytes - before.note_bytes,
        5 * std::mem::size_of::<yinhe_wgpu::NoteInstance>() as u64,
        "隐藏 5 个音符只应写 5 个实例（不能整键重建），实际 {} bytes",
        after.note_bytes - before.note_bytes
    );
    assert_eq!(after.note_calls - before.note_calls, 1);
    assert!(
        out.partial_eligible,
        "带几何条目的隐藏切换应按受影响行局部刷新而不是整层重建"
    );
    assert_eq!(
        out.note_edits,
        vec![DirtyKeyRange {
            key: 60,
            tick_lo: 0,
            tick_hi: 95
        }],
        "隐藏切换的脏范围必须覆盖全部旧/新隐藏音符"
    );
    assert_eq!(
        cache.done_hidden_entries.as_deref().map(<[_]>::len),
        Some(5)
    );
    let _ = upload_hidden(&mut reference, &doc, &mut ref_cache, &hidden);
    draw_to(&device, &queue, &mut renderer, &view_tex, pw, ph);
    draw_to(&device, &queue, &mut reference, &ref_view, pw, ph);
    let a = read_rgba(&device, &queue, &target, pw, ph);
    let b = read_rgba(&device, &queue, &ref_target, pw, ph);
    assert_eq!(diff_px(&a, &b), 0, "局部隐藏后画面必须与全量上传逐像素一致");

    // 恢复：同样只写原被隐藏的 5 个实例，画面回到全显。
    let before = renderer.gpu_upload_stats();
    let _ = upload_hidden(&mut renderer, &doc, &mut cache, &empty_hidden);
    let after = renderer.gpu_upload_stats();
    assert_eq!(
        after.note_bytes - before.note_bytes,
        5 * std::mem::size_of::<yinhe_wgpu::NoteInstance>() as u64,
        "恢复隐藏也应只写差异实例"
    );
    let _ = upload_hidden(&mut reference, &doc, &mut ref_cache, &empty_hidden);
    draw_to(&device, &queue, &mut renderer, &view_tex, pw, ph);
    draw_to(&device, &queue, &mut reference, &ref_view, pw, ph);
    let a = read_rgba(&device, &queue, &target, pw, ph);
    let b = read_rgba(&device, &queue, &ref_target, pw, ph);
    assert_eq!(diff_px(&a, &b), 0, "恢复后画面必须与全量上传逐像素一致");
    assert!(
        a.as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[0] > 8 || p[1] > 8 || p[2] > 8)
    );

    // 手势提交帧：旧隐藏 5 个音符尚未恢复，同时 5 个隐藏原音符都被编辑。
    // 关闭 LOD 时增量日志覆盖全部旧隐藏实例，隐藏位随旧实例移除自然清除，
    // 仍只写 5 个新实例而非整 key 重建。
    let _ = upload_hidden(&mut renderer, &doc, &mut cache, &hidden);
    let hidden_notes: Vec<_> = doc.data.model.notes[60].iter().take(5).copied().collect();
    for note in hidden_notes {
        let before = doc.capture_snapshot();
        let action = doc
            .set_note_end_tick(60, note.start_tick, note.track, note.id, note.end_tick + 5)
            .expect("set end");
        doc.push_undo(action, "set-end", before);
    }
    let before = renderer.gpu_upload_stats();
    let out = upload(GpuUploadState {
        pianoroll: &mut renderer,
        midi: Some(doc.data.model.as_ref()),
        revision: doc.data.revision,
        note_revisions: &doc.data.model.note_revisions,
        lod_enabled: false,
        track_visible: &tv,
        track_selected: &HashSet::new(),
        hidden_notes: &empty_hidden,
        tv_hash: yinhe_wgpu::hash_bools(&tv),
        hidden_hash: yinhe_wgpu::hash_hidden(&empty_hidden),
        sync: &mut cache,
        cancel: None,
        pending_note_deltas: Some(&mut doc.data.pending_gpu_note_deltas),
    });
    let after = renderer.gpu_upload_stats();
    assert!(
        doc.data.pending_gpu_note_deltas.is_empty(),
        "提交帧增量日志应被消费"
    );
    assert_eq!(
        after.note_bytes - before.note_bytes,
        5 * std::mem::size_of::<yinhe_wgpu::NoteInstance>() as u64,
        "隐藏清空 + 5 个编辑应只写 5 个实例，不能整键重建"
    );
    assert_eq!(
        after.copy_calls, before.copy_calls,
        "排序不变不应分配拷贝缓冲"
    );
    assert!(
        out.partial_eligible,
        "隐藏清空且编辑覆盖旧隐藏实例时可局部刷新"
    );
    assert_eq!(
        cache.done_hidden_entries.as_deref().map(<[_]>::len),
        Some(0),
        "提交后同步状态应记录空隐藏表"
    );
    let _ = upload_hidden(&mut reference, &doc, &mut ref_cache, &empty_hidden);
    draw_to(&device, &queue, &mut renderer, &view_tex, pw, ph);
    draw_to(&device, &queue, &mut reference, &ref_view, pw, ph);
    let a = read_rgba(&device, &queue, &target, pw, ph);
    let b = read_rgba(&device, &queue, &ref_target, pw, ph);
    assert_eq!(
        diff_px(&a, &b),
        0,
        "隐藏清空 + 编辑提交后画面必须与全量上传逐像素一致"
    );
}

/// 单轨可见轨优先上传 / 切轨增量补轨：初始只准备可见轨原始层；切到从未上传
/// 的轨道只重建其有音符的 key；隐藏已上传轨道不重传；切回已上传轨道零重传；
/// 每一帧像素与全轨上传 + mask 参考一致。
#[test]
fn single_track_priority_upload_and_track_switch_exact() {
    let Some((device, queue)) = headless_components() else {
        return;
    };
    let pw = 800u32;
    let ph = 600u32;
    let colors = [
        [0.85, 0.25, 0.2, 1.0],
        [0.25, 0.75, 0.35, 1.0],
        [0.3, 0.45, 0.9, 1.0],
    ];
    let (_, mut view) = render_job_view(pw, ph, 0.5, 0.0, &colors);
    view.base.scroll_y = 2200.0;
    let job = yinhe_wgpu::build_render_job(
        pw,
        ph,
        &view,
        &yinhe_core::Selection::default(),
        &colors,
        0.0,
        false,
        0,
    );
    let mut doc = Document::empty();
    let mut add = |track: u16, key: u8, start: u32, end: u32, vel: u8| {
        let before = doc.capture_snapshot();
        let ev = NoteEvent {
            id: 0,
            start_tick: start,
            end_tick: end,
            key,
            velocity: vel,
        };
        let action = doc.add_note(track, ev).expect("add_note");
        doc.push_undo(action, "add", before);
    };
    // 每条音轨 2 音符，分布在 key 5 / 6（使用 track 1/2/3）。
    add(1, 5, 10, 40, 90);
    add(1, 6, 20, 60, 80);
    add(2, 5, 15, 50, 100);
    add(2, 6, 25, 70, 70);
    for key in 7..12u8 {
        add(2, key, 10 + u32::from(key), 60 + u32::from(key), 65);
    }
    add(3, 5, 30, 80, 110);
    add(3, 6, 35, 90, 120);
    doc.data.pending_gpu_note_deltas.clear();
    let hidden: HashSet<(u16, u32, u8)> = HashSet::new();

    let tv_of = |flags: [bool; 3]| -> Vec<bool> {
        let mut v = vec![false; 16];
        v[1..4].copy_from_slice(&flags);
        v
    };
    let single = tv_of([true, false, false]);
    let mut renderer = setup_renderer(&device, &queue, &job);
    let mut reference = setup_renderer(&device, &queue, &job);
    let mut cache = UploadSyncState::default();
    let mut ref_cache = UploadSyncState::default();
    let (target, target_view) = make_target(&device, pw, ph);
    let (ref_target, ref_view) = make_target(&device, pw, ph);

    let upload_with_tv = |r: &mut InstanceRenderer,
                          model: &yinhe_core::YinModel,
                          revision: u64,
                          cache: &mut UploadSyncState,
                          tv: &[bool],
                          pending: &mut Vec<NoteDelta>|
     -> UploadOutcome {
        upload(GpuUploadState {
            pianoroll: r,
            midi: Some(model),
            revision,
            note_revisions: &model.note_revisions,
            lod_enabled: false,
            track_visible: tv,
            track_selected: &HashSet::new(),
            hidden_notes: &hidden,
            tv_hash: yinhe_wgpu::hash_bools(tv),
            hidden_hash: yinhe_wgpu::hash_hidden(&hidden),
            sync: cache,
            cancel: None,
            pending_note_deltas: Some(pending),
        })
    };
    let all_tv = vec![true; 16];
    // 参考 renderer 先全轨上传一次，之后只切 GPU mask 作为逐像素基准。
    {
        let mut pending = Vec::new();
        let _ = upload_with_tv(
            &mut reference,
            doc.data.model.as_ref(),
            doc.data.revision,
            &mut ref_cache,
            &all_tv,
            &mut pending,
        );
    }
    let mut compare = |renderer: &mut InstanceRenderer,
                       cache: &mut UploadSyncState,
                       doc: &mut Document,
                       tv: &[bool],
                       label: &str|
     -> (u64, u8) {
        let before = renderer.gpu_upload_stats();
        let outcome = upload(GpuUploadState {
            pianoroll: renderer,
            midi: Some(doc.data.model.as_ref()),
            revision: doc.data.revision,
            note_revisions: &doc.data.model.note_revisions,
            lod_enabled: false,
            track_visible: tv,
            track_selected: &HashSet::new(),
            hidden_notes: &hidden,
            tv_hash: yinhe_wgpu::hash_bools(tv),
            hidden_hash: yinhe_wgpu::hash_hidden(&hidden),
            sync: cache,
            cancel: None,
            pending_note_deltas: Some(&mut doc.data.pending_gpu_note_deltas),
        });
        let after = renderer.gpu_upload_stats();
        let note_bytes = after.note_bytes - before.note_bytes;
        draw_to(&device, &queue, renderer, &target_view, pw, ph);
        let img = read_rgba(&device, &queue, &target, pw, ph);
        // 参考：mask 只显示 tv 中的三轨（其余轨道无音符）。
        reference.upload_track_mask(tv);
        draw_to(&device, &queue, &mut reference, &ref_view, pw, ph);
        let ref_img = read_rgba(&device, &queue, &ref_target, pw, ph);
        assert_eq!(
            diff_px(&img, &ref_img),
            0,
            "{label}: 可见轨优先后画面必须与全轨 + mask 参考逐像素一致"
        );
        assert!(
            img.as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[0] > 8 || p[1] > 8 || p[2] > 8)
        );
        (note_bytes, outcome.action_code() as u8)
    };

    // 1) 单轨显示首次上传：只写该轨 2 个音符 = 24B。
    let (bytes, _) = compare(&mut renderer, &mut cache, &mut doc, &single, "single-init");
    assert_eq!(
        bytes,
        2 * std::mem::size_of::<yinhe_wgpu::NoteInstance>() as u64,
        "单轨初始上传不应准备/上传其他轨道"
    );
    assert_eq!(
        cache.uploaded_tracks.iter().filter(|&&v| v).count(),
        1,
        "仅可见轨记入已上传集合"
    );

    // 2) 显示另一条从未上传的轨道：只重建受影响 key，仍不包含第三条轨道。
    let two = tv_of([true, true, false]);
    let (bytes, _) = compare(&mut renderer, &mut cache, &mut doc, &two, "add-track2");
    assert_eq!(
        bytes,
        9 * std::mem::size_of::<yinhe_wgpu::NoteInstance>() as u64,
        "track2 覆盖 key 5..11：只重建这些 key 内 track1+2 的 9 个实例，实际 {bytes}B"
    );
    // 3) 再显示第三条轨道：上传剩余轨。
    let (bytes, _) = compare(&mut renderer, &mut cache, &mut doc, &all_tv, "add-track3");
    assert_eq!(
        bytes,
        6 * std::mem::size_of::<yinhe_wgpu::NoteInstance>() as u64,
        "仅重建含新轨的 key（两 key 内 3 轨 6 个实例），不重传其他 key"
    );
    assert!(cache.uploaded_tracks.iter().all(|&v| v), "全部轨道已上传");
    // 4) 隐藏已上传轨：零重传，首帧 mask 正确。
    let (bytes, _) = compare(&mut renderer, &mut cache, &mut doc, &two, "hide-track3");
    assert_eq!(bytes, 0, "隐藏已上传轨道不应重传原始层");
    // 5) 切回已上传轨道：零重传。
    let (bytes, _) = compare(
        &mut renderer,
        &mut cache,
        &mut doc,
        &single,
        "reswitch-track1",
    );
    assert_eq!(bytes, 0, "切回已上传轨道应仅更新 GPU mask");
}

/// 单轨局部 raw 编辑链路：编辑/Undo/Redo/跨键移动/隐藏恢复都通过 CPU shadow
/// 直接定位 GPU 下标，只写变化实例或受影响 key 的拷贝段，不再整键重建；
/// 每一步像素与全模型上传（同轨道 mask）一致。
#[test]
fn single_track_edit_undo_hidden_use_partial_shadow_incrementally() {
    use yinhe_types::{HiddenFilter, HiddenNoteEntry, HiddenNotes};

    let Some((device, queue)) = headless_components() else {
        return;
    };
    let pw = 800u32;
    let ph = 600u32;
    let colors = [
        [0.85, 0.25, 0.2, 1.0],
        [0.25, 0.75, 0.35, 1.0],
        [0.3, 0.45, 0.9, 1.0],
    ];
    let (_, mut view) = render_job_view(pw, ph, 0.5, 0.0, &colors);
    view.base.scroll_y = 2200.0;
    let job = yinhe_wgpu::build_render_job(
        pw,
        ph,
        &view,
        &yinhe_core::Selection::default(),
        &colors,
        0.0,
        false,
        0,
    );
    let mut doc = Document::empty();
    let add = |doc: &mut Document, track: u16, key: u8, start: u32, end: u32, vel: u8| {
        let before = doc.capture_snapshot();
        let ev = NoteEvent {
            id: 0,
            start_tick: start,
            end_tick: end,
            key,
            velocity: vel,
        };
        let action = doc.add_note(track, ev).expect("add_note");
        doc.push_undo(action, "add", before);
    };
    // track1 为可见编辑轨，track2 为隐藏未加载轨。
    add(&mut doc, 1, 5, 10, 40, 90);
    add(&mut doc, 1, 5, 20, 60, 80);
    add(&mut doc, 1, 6, 30, 70, 70);
    add(&mut doc, 2, 5, 15, 50, 100);
    add(&mut doc, 2, 6, 25, 80, 60);
    doc.data.pending_gpu_note_deltas.clear();

    let tv_single = {
        let mut v = vec![false; 16];
        v[1] = true;
        v
    };
    let tv_all = vec![true; 16];
    let mut hidden = HiddenNotes::default();

    let mut renderer = setup_renderer(&device, &queue, &job);
    let mut reference = setup_renderer(&device, &queue, &job);
    let mut cache = UploadSyncState::default();
    let mut ref_cache = UploadSyncState::default();
    let (target, target_view) = make_target(&device, pw, ph);
    let (ref_target, ref_view) = make_target(&device, pw, ph);

    let upload_one = |r: &mut InstanceRenderer,
                      doc: &mut Document,
                      cache: &mut UploadSyncState,
                      tv: &[bool],
                      hidden: &HiddenNotes|
     -> UploadOutcome {
        upload(GpuUploadState {
            pianoroll: r,
            midi: Some(doc.data.model.as_ref()),
            revision: doc.data.revision,
            note_revisions: &doc.data.model.note_revisions,
            lod_enabled: false,
            track_visible: tv,
            track_selected: &HashSet::new(),
            hidden_notes: hidden,
            tv_hash: yinhe_wgpu::hash_bools(tv),
            hidden_hash: HiddenFilter::hidden_hash(hidden),
            sync: cache,
            cancel: None,
            pending_note_deltas: Some(&mut doc.data.pending_gpu_note_deltas),
        })
    };
    // 参考：全轨 full raw，绘制前只打开单轨 mask。
    let compare = |renderer: &mut InstanceRenderer,
                   reference: &mut InstanceRenderer,
                   cache: &mut UploadSyncState,
                   ref_cache: &mut UploadSyncState,
                   doc: &mut Document,
                   hidden: &HiddenNotes,
                   label: &str|
     -> (UploadOutcome, u64, u64, u32) {
        let before = renderer.gpu_upload_stats();
        let outcome = upload_one(renderer, doc, cache, &tv_single, hidden);
        let after = renderer.gpu_upload_stats();
        let note_bytes = after.note_bytes - before.note_bytes;
        let copy_bytes = after.copy_bytes - before.copy_bytes;
        let copy_calls = after.copy_calls - before.copy_calls;
        reference.clear_cull();
        *ref_cache = UploadSyncState::default();
        let mut pending = Vec::new();
        let _ = upload(GpuUploadState {
            pianoroll: reference,
            midi: Some(doc.data.model.as_ref()),
            revision: doc.data.revision,
            note_revisions: &doc.data.model.note_revisions,
            lod_enabled: false,
            track_visible: &tv_all,
            track_selected: &HashSet::new(),
            hidden_notes: hidden,
            tv_hash: yinhe_wgpu::hash_bools(&tv_all),
            hidden_hash: HiddenFilter::hidden_hash(hidden),
            sync: ref_cache,
            cancel: None,
            pending_note_deltas: Some(&mut pending),
        });
        reference.upload_track_mask(&tv_single);
        draw_to(&device, &queue, renderer, &target_view, pw, ph);
        let img = read_rgba(&device, &queue, &target, pw, ph);
        draw_to(&device, &queue, reference, &ref_view, pw, ph);
        let ref_img = read_rgba(&device, &queue, &ref_target, pw, ph);
        assert_eq!(
            diff_px(&img, &ref_img),
            0,
            "{label}: 单轨局部 raw 增量必须与全模型参考逐像素一致"
        );
        (outcome, note_bytes, copy_bytes, copy_calls)
    };

    // 初始仅上传 track1（3 个音符），建立局部 shadow。
    let (_o, bytes, _, _) = compare(
        &mut renderer,
        &mut reference,
        &mut cache,
        &mut ref_cache,
        &mut doc,
        &hidden,
        "initial-single",
    );
    assert_eq!(
        bytes,
        3 * std::mem::size_of::<yinhe_wgpu::NoteInstance>() as u64,
        "初始单轨只写可见轨实例"
    );
    assert_eq!(cache.uploaded_tracks.iter().filter(|&&v| v).count(), 1);

    // 1) 修改可见轨音符 end_tick：shadow 直接命中下标，只写 12B。
    let note = *doc.data.model.notes[5]
        .iter()
        .find(|n| n.start_tick == 10 && n.track == 1)
        .expect("note");
    let before = doc.capture_snapshot();
    let action = doc
        .set_note_end_tick(5, note.start_tick, note.track, note.id, 50)
        .expect("set end");
    doc.push_undo(action, "set-end", before);
    let (outcome, bytes, copy_bytes, copy_calls) = compare(
        &mut renderer,
        &mut reference,
        &mut cache,
        &mut ref_cache,
        &mut doc,
        &hidden,
        "single-edit",
    );
    assert_eq!(outcome.action_code(), 4, "应走 Incremental");
    assert_eq!(bytes, 12, "单音符排序不变修改只写 12B");
    assert_eq!(copy_bytes, 0);
    assert_eq!(copy_calls, 0);

    // 2) Undo / Redo 同一音符：继续走 shadow 增量，不整键重建。
    assert!(doc.undo());
    let (o, bytes, copy_bytes, copy_calls) = compare(
        &mut renderer,
        &mut reference,
        &mut cache,
        &mut ref_cache,
        &mut doc,
        &hidden,
        "single-undo",
    );
    assert_eq!(o.action_code(), 4);
    assert_eq!(bytes, 12, "Undo 恢复 gate 只写 12B");
    assert_eq!(copy_bytes, 0);
    assert_eq!(copy_calls, 0);
    assert!(doc.redo());
    let (o, bytes, _, _) = compare(
        &mut renderer,
        &mut reference,
        &mut cache,
        &mut ref_cache,
        &mut doc,
        &hidden,
        "single-redo",
    );
    assert_eq!(o.action_code(), 4);
    assert_eq!(bytes, 12, "Redo 只写 12B");

    // 3) 修改隐藏未加载轨道的音符：GPU 无需改动，也不能误套下标。
    let hidden_track_note = *doc.data.model.notes[5]
        .iter()
        .find(|n| n.start_tick == 15 && n.track == 2)
        .expect("hidden track note");
    let before = doc.capture_snapshot();
    let action = doc
        .set_note_end_tick(
            5,
            hidden_track_note.start_tick,
            hidden_track_note.track,
            hidden_track_note.id,
            55,
        )
        .expect("set hidden track end");
    doc.push_undo(action, "set-hidden-end", before);
    let (_o, bytes, copy_bytes, copy_calls) = compare(
        &mut renderer,
        &mut reference,
        &mut cache,
        &mut ref_cache,
        &mut doc,
        &hidden,
        "hidden-track-edit",
    );
    assert_eq!(bytes, 0, "未加载轨道编辑不写 GPU raw");
    assert_eq!(copy_bytes, 0);
    assert_eq!(copy_calls, 0);

    // 4) 可见轨跨键移动（删除旧键 + 写入新键的净变化日志）：两个 key 分别
    // 只在局部 shadow 上应用 Clear / 插入，不扫描模型音桶也不全量重传。
    let note = *doc.data.model.notes[6]
        .iter()
        .find(|n| n.start_tick == 30 && n.track == 1)
        .expect("move note");
    let before = doc.capture_snapshot();
    let action = doc
        .delete_single_note(note.track, note.start_tick, 6)
        .expect("delete old key");
    doc.push_undo(action, "move-delete", before);
    add(&mut doc, 1, 7, 30, 70, 70);
    let (o, bytes, copy_bytes, copy_calls) = compare(
        &mut renderer,
        &mut reference,
        &mut cache,
        &mut ref_cache,
        &mut doc,
        &hidden,
        "single-move-key",
    );
    assert_eq!(
        o.action_code(),
        4,
        "move action={:?} fallback={} tv={} hidden={} region={} note_bytes={bytes}",
        o.action,
        o.incremental_fallback,
        o.tv_changed,
        o.hidden_changed,
        o.region_changed
    );
    assert!(bytes >= 12, "移动需要写新位置实例");
    assert!(
        bytes < 3 * 12,
        "只更新受影响 key 的 K 级实例，不应整曲重建，实际 {bytes}B"
    );
    let _ = (copy_bytes, copy_calls);

    // 5) 隐藏/恢复可见轨音符：通过 shadow 直接切换隐藏位，仅写 12B。
    let target_note = *doc.data.model.notes[5]
        .iter()
        .find(|n| n.start_tick == 20 && n.track == 1)
        .expect("hide note");
    hidden.insert_entry(HiddenNoteEntry::from_note(
        target_note.id,
        5,
        target_note.start_tick,
        target_note.end_tick,
        target_note.track,
        target_note.velocity,
    ));
    let (hide_o, bytes, copy_bytes, copy_calls) = compare(
        &mut renderer,
        &mut reference,
        &mut cache,
        &mut ref_cache,
        &mut doc,
        &hidden,
        "single-hide",
    );
    assert_eq!(
        bytes, 12,
        "隐藏选中音符只写隐藏位实例 12B (action={:?} fallback={})",
        hide_o.action, hide_o.incremental_fallback
    );
    assert_eq!(copy_bytes, 0);
    assert_eq!(copy_calls, 0);
    hidden.clear();
    let (_o, bytes, copy_bytes, copy_calls) = compare(
        &mut renderer,
        &mut reference,
        &mut cache,
        &mut ref_cache,
        &mut doc,
        &hidden,
        "single-unhide",
    );
    assert_eq!(bytes, 12, "恢复隐藏音符只写 12B");
    assert_eq!(copy_bytes, 0);
    assert_eq!(copy_calls, 0);
}

/// Skip 帧不重建隐藏条目快照：同一隐藏集合下连续空闲帧复用同一 Arc，
/// 避免大型隐藏集合每帧克隆 Vec。
#[test]
fn skip_frame_reuses_hidden_entries_snapshot() {
    use yinhe_types::{HiddenFilter, HiddenNotes};
    let Some((device, queue)) = headless_components() else {
        return;
    };
    let pw = 800u32;
    let ph = 600u32;
    let colors = [[0.2, 0.7, 1.0, 1.0]];
    let (job, _) = render_job_view(pw, ph, 0.5, 0.0, &colors);
    let model = make_midi(vec![(5, 0, 100, 0, 100), (7, 50, 150, 0, 80)]);
    let tv = vec![true];
    let revisions = [0u64; KEY_COUNT];
    let hidden: HiddenNotes = HiddenNotes::default();
    let mut renderer = setup_renderer(&device, &queue, &job);
    let mut sync = UploadSyncState::default();
    let upload_once = |renderer: &mut InstanceRenderer, sync: &mut UploadSyncState| {
        upload(GpuUploadState {
            pianoroll: renderer,
            midi: Some(&model),
            revision: 1,
            note_revisions: &revisions,
            lod_enabled: false,
            track_visible: &tv,
            track_selected: &HashSet::new(),
            hidden_notes: &hidden,
            tv_hash: yinhe_wgpu::hash_bools(&tv),
            hidden_hash: HiddenFilter::hidden_hash(&hidden),
            sync,
            cancel: None,
            pending_note_deltas: None,
        })
    };
    let first = upload_once(&mut renderer, &mut sync);
    assert_ne!(first.action_code(), 0);
    let snap = sync.done_hidden_entries.clone().expect("隐藏快照");
    for _ in 0..4 {
        let out = upload_once(&mut renderer, &mut sync);
        assert_eq!(out.action_code(), 0, "无变化帧应为 Skip");
        assert!(
            std::sync::Arc::ptr_eq(&snap, sync.done_hidden_entries.as_ref().unwrap()),
            "Skip 帧应复用 Arc 隐藏快照"
        );
    }
}
