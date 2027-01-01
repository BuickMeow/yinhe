//! CPU `render_thread`（`use_gpu_cull=false`）PR 路径的逐帧像素回归。

use super::*;
use crate::piano_view::ghost_handoff::GhostHandoff;
use crate::piano_view::gpu::upload_and_prepare;
use crate::piano_view::gpu_upload::UploadSyncState;
use crate::render_context::RenderContext;
use crate::render_context::UiWake;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use yinhe_types::{HiddenNoteEntry, HiddenNotes, PianoRollView, TimelineViewBase};
use yinhe_wgpu::{InstanceRenderer, RenderThreadHandle};

const VIEW_W: u32 = 320;
const VIEW_H: u32 = 200;
const SCREEN_W: f32 = 380.0;
const SCREEN_H: f32 = 260.0;

fn test_view(viewport: (u32, u32)) -> PianoRollView {
    PianoRollView {
        key_height: 10.0,
        viewport_h: viewport.1 as f32,
        base: TimelineViewBase {
            pixels_per_tick: 2.0,
            scroll_x: 0.0,
            scroll_y: 620.0,
            left_panel_width: 60.0,
            dirty: true,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        },
        ..Default::default()
    }
}

fn note_center_at(viewport: (u32, u32), scroll_x: f64, tick: u32, key: u8) -> (u32, u32) {
    note_center_full(viewport, 2.0, scroll_x, tick, key)
}

fn note_center_full(
    viewport: (u32, u32),
    ppu: f64,
    scroll_x: f64,
    tick: u32,
    key: u8,
) -> (u32, u32) {
    let mut view = test_view(viewport);
    view.base.pixels_per_tick = ppu;
    view.base.scroll_x = scroll_x;
    let job = yinhe_wgpu::build_render_job(
        viewport.0,
        viewport.1,
        &view,
        &yinhe_core::Selection::default(),
        &[[0.85, 0.25, 0.2, 1.0]],
        0.0,
        false,
        0,
    );
    let u = &job.uniforms;
    let x = u.keyboard_width + (tick - u.tick_origin) as f32 * u.pixels_per_tick - u.scroll_x + 4.0;
    let row = u.key_row(key) as f32;
    let y =
        (u.row_count.max(1) as f32 - 1.0 - row) * u.key_height - u.scroll_y + u.key_height * 0.5;
    (x as u32, y as u32)
}

fn note_center(viewport: (u32, u32), tick: u32, key: u8) -> (u32, u32) {
    note_center_at(viewport, 0.0, tick, key)
}

/// 扫描音符中心行附近，返回红色音符最左像素 x（用于识别实际呈现位置）。
fn red_left_edge(image: &image::RgbaImage, center_y: u32) -> Option<u32> {
    let w = image.width();
    for y in center_y.saturating_sub(3)..=(center_y + 3).min(image.height().saturating_sub(1)) {
        for x in 0..w {
            if is_note_red(image.get_pixel(x, y).0) {
                return Some(x);
            }
        }
    }
    None
}

fn is_note_red(p: [u8; 4]) -> bool {
    p[0] > 70 && p[0] > p[1].saturating_add(20) && p[0] > p[2].saturating_add(20)
}

fn red_pixel_count(image: &image::RgbaImage) -> usize {
    image.pixels().filter(|p| is_note_red(p.0)).count()
}

fn has_red_near(image: &image::RgbaImage, center: (u32, u32), radius: i32) -> bool {
    let w = image.width() as i32;
    let h = image.height() as i32;
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let x = (center.0 as i32 + dx).clamp(0, w - 1) as u32;
            let y = (center.1 as i32 + dy).clamp(0, h - 1) as u32;
            if is_note_red(image.get_pixel(x, y).0) {
                return true;
            }
        }
    }
    false
}

struct CpuPrApp {
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: InstanceRenderer,
    render_ctx: RenderContext,
    render_thread: RenderThreadHandle,
    progressive: ProgressiveState,
    ghost_handoff: GhostHandoff,
    note_cache: yinhe_wgpu::NoteLayerCache,
    upload_sync: UploadSyncState,
    view: PianoRollView,
    midi: yinhe_test_helpers::MockMidi,
    selected: yinhe_core::Selection,
    track_visible: Vec<bool>,
    track_selected: HashSet<u16>,
    track_colors: Vec<[f32; 4]>,
    hidden: HiddenNotes,
    ghost_notes: Vec<(u32, u32, u8, u16, u8)>,
    revs: [u64; yinhe_types::KEY_COUNT],
    revision: u64,
    doc_id: u64,
    viewport: (u32, u32),
    use_gpu_cull: bool,
    lod_enabled: bool,
    last_overlay: bool,
    woke: Arc<AtomicBool>,
    wake_count: Arc<AtomicUsize>,
}

impl eframe::App for CpuPrApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ppp = ui.ctx().pixels_per_point();
        let (w, h) = self.viewport;
        let pw = (w as f32 * ppp) as u32;
        let ph = (h as f32 * ppp) as u32;
        self.view.viewport_h = h as f32;
        self.render_ctx.ensure_size(pw, ph);
        let rect = egui::Rect::from_min_size(ui.max_rect().min, egui::vec2(w as f32, h as f32));
        let note_sig = yinhe_core::note_geometry_signature(&self.revs, None);
        let tv_hash = yinhe_wgpu::hash_bools(&self.track_visible);
        let mut pending = Vec::new();
        let mut t_prepare_end = None;
        let wake = UiWake::new(None);
        let prepared = upload_and_prepare(
            &mut self.renderer,
            &mut self.note_cache,
            &mut self.render_ctx,
            &mut self.progressive,
            &mut self.ghost_handoff,
            Some(&self.render_thread),
            &self.view,
            Some(&self.midi),
            None,
            &self.selected,
            &self.track_visible,
            &self.track_selected,
            None,
            &self.hidden,
            &self.track_colors,
            self.revision,
            self.doc_id,
            note_sig,
            tv_hash,
            0,
            &self.revs,
            &mut pending,
            &mut self.upload_sync,
            self.ghost_notes.clone(),
            true,
            &[],
            None,
            &[],
            0,
            0,
            w,
            h,
            pw,
            ph,
            (0, 0),
            (pw, ph),
            0.0,
            false,
            0,
            0.75,
            self.use_gpu_cull,
            self.lod_enabled,
            false,
            None,
            false,
            &wake,
            &mut t_prepare_end,
        );
        self.last_overlay = prepared.ghost_overlay.is_some();
        let painter = ui.painter();
        painter.rect_filled(rect, 0.0, egui::Color32::from_rgb(20, 20, 20));
        crate::gpu_view::present_paint_plan(
            &prepared.paint,
            &mut self.renderer,
            &mut self.render_ctx,
            (pw, ph),
            "cpu_render_thread_test",
            painter,
            rect,
        );
        if let Some(overlay) = &prepared.ghost_overlay {
            crate::immediate_overlay::paint(painter, rect, overlay);
        }
        let _ = &self.queue;
        let _ = &self.device;
    }
}

fn build_harness() -> egui_kittest::Harness<'static, CpuPrApp> {
    build_harness_for_mode(false)
}

fn build_harness_for_mode(use_gpu_cull: bool) -> egui_kittest::Harness<'static, CpuPrApp> {
    build_harness_for_mode_lod(use_gpu_cull, false)
}

fn build_harness_for_mode_lod(
    use_gpu_cull: bool,
    lod_enabled: bool,
) -> egui_kittest::Harness<'static, CpuPrApp> {
    egui_kittest::Harness::builder()
        .wgpu()
        .with_size(egui::vec2(SCREEN_W, SCREEN_H))
        .with_pixels_per_point(1.0)
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .build_eframe(move |cc| {
            let wgpu_state = cc
                .wgpu_render_state
                .clone()
                .expect("kittest wgpu render state");
            let device = wgpu_state.device.clone();
            let queue = wgpu_state.queue.clone();
            let format = wgpu_state.target_format;
            let render_ctx = RenderContext::from_render_state(Arc::new(wgpu_state), VIEW_W, VIEW_H);
            let woke = Arc::new(AtomicBool::new(false));
            let woke2 = Arc::clone(&woke);
            let wake_count = Arc::new(AtomicUsize::new(0));
            let wake_count2 = Arc::clone(&wake_count);
            let ctx = cc.egui_ctx.clone();
            let handle = RenderThreadHandle::spawn(
                device.clone(),
                queue.clone(),
                format,
                render_ctx.preview_view().clone(),
                VIEW_W,
                VIEW_H,
                Some(Box::new(move || {
                    woke2.store(true, Ordering::Release);
                    wake_count2.fetch_add(1, Ordering::AcqRel);
                    ctx.request_repaint();
                })),
            );
            CpuPrApp {
                device,
                queue,
                renderer: InstanceRenderer::new(
                    render_ctx.wgpu_state().device.clone(),
                    render_ctx.wgpu_state().queue.clone(),
                    render_ctx.wgpu_state().target_format,
                ),
                render_ctx,
                render_thread: handle,
                progressive: ProgressiveState::default(),
                ghost_handoff: GhostHandoff::default(),
                note_cache: yinhe_wgpu::NoteLayerCache::new(1),
                upload_sync: UploadSyncState::default(),
                view: test_view((VIEW_W, VIEW_H)),
                midi: yinhe_test_helpers::make_midi(vec![(60, 10, 40, 0, 100)]),
                selected: yinhe_core::Selection::default(),
                track_visible: vec![true, true],
                track_selected: HashSet::new(),
                track_colors: vec![[0.85, 0.25, 0.2, 1.0], [0.25, 0.75, 0.35, 1.0]],
                hidden: HiddenNotes::default(),
                ghost_notes: Vec::new(),
                revs: [0u64; yinhe_types::KEY_COUNT],
                revision: 1,
                doc_id: 1,
                viewport: (VIEW_W, VIEW_H),
                use_gpu_cull,
                lod_enabled,
                last_overlay: false,
                woke,
                wake_count,
            }
        })
}

fn step_render(harness: &mut egui_kittest::Harness<'_, CpuPrApp>) -> image::RgbaImage {
    harness.step();
    harness.render().expect("渲染 CPU PR 帧失败")
}

fn wait_until<F>(
    harness: &mut egui_kittest::Harness<'_, CpuPrApp>,
    what: &str,
    mut done: F,
) -> image::RgbaImage
where
    F: FnMut(&CpuPrApp, &image::RgbaImage) -> bool,
{
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let _ = harness
            .state()
            .device
            .poll(wgpu::PollType::wait_indefinitely());
        let image = step_render(harness);
        if done(harness.state(), &image) {
            return image;
        }
        assert!(Instant::now() < deadline, "等待超时: {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// CPU render_thread 尺寸切换：暂停渲染线程模拟新帧晚到，必须持续显示
/// retired 旧尺寸预览而不是空目标；恢复后完成回调唤醒，新目标才接管。
#[test]
fn cpu_render_thread_size_change_keeps_retired_preview_until_rendered() {
    let mut harness = build_harness();
    let old_center = note_center((VIEW_W, VIEW_H), 10, 60);
    let initial = wait_until(&mut harness, "初始帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, old_center, 5)
    });
    assert!(has_red_near(&initial, old_center, 5));
    let old_id = harness.state().render_ctx.preview_texture_id();

    harness.state().render_thread.set_test_paused(true);
    harness.state_mut().viewport = (360, 220);
    let pending = step_render(&mut harness);
    {
        let app = harness.state();
        assert_eq!(
            app.render_ctx.preview_texture_id(),
            old_id,
            "新目标未渲染前必须继续显示 retired 旧纹理"
        );
        assert!(
            app.render_ctx.has_displayable_frame(),
            "尺寸交接期间应有可展示画面"
        );
        assert!(
            !app.render_thread
                .is_target_submitted(app.render_ctx.target_generation(), app.doc_id)
        );
    }
    // 旧纹理按新 rect 拉伸显示：旧音符中心按 360/320、220/200 映射后仍可见。
    let scaled_old = (
        (old_center.0 as f32 * 360.0 / VIEW_W as f32) as u32,
        (old_center.1 as f32 * 220.0 / VIEW_H as f32) as u32,
    );
    assert!(
        has_red_near(&pending, scaled_old, 8),
        "retired 预览必须实际合成到最终画面，不能只保留纹理 id 却画空白"
    );
    let new_center = note_center((360, 220), 10, 60);
    assert!(
        !has_red_near(&pending, new_center, 3),
        "新目标尚未渲染时不应出现提前绘制的目标像素"
    );

    harness.state().woke.store(false, Ordering::Release);
    harness.state().render_thread.set_test_paused(false);
    let handoff = wait_until(&mut harness, "尺寸新帧接管", |app, image| {
        app.render_ctx.preview_texture_id() != old_id
            && app.render_ctx.has_displayable_frame()
            && has_red_near(image, new_center, 5)
    });
    assert_ne!(harness.state().render_ctx.preview_texture_id(), old_id);
    assert!(
        harness.state().woke.load(Ordering::Acquire),
        "render thread 完成回调必须唤醒 UI"
    );
    assert!(has_red_near(&handoff, new_center, 5));
}

/// CPU render_thread 首次编辑：隐藏源音符后等待新底图期间不叠双影；
/// 底图完成后显示目标 Ghost，提交松手由独立 Ghost 交接补位，新底图到达撤销。
#[test]
fn cpu_render_thread_first_edit_and_commit_keep_continuous_pixels() {
    let mut harness = build_harness();
    let source_center = note_center((VIEW_W, VIEW_H), 10, 60);
    let target_center = note_center((VIEW_W, VIEW_H), 60, 60);
    let initial = wait_until(&mut harness, "初始帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, source_center, 5)
    });
    assert!(has_red_near(&initial, source_center, 5));
    assert!(!has_red_near(&initial, target_center, 4));

    // 暂停渲染线程：拖动隐藏源音符并给出目标 Ghost，新底图尚未到达。
    harness.state().render_thread.set_test_paused(true);
    {
        let app = harness.state_mut();
        let note = app.midi.notes[60].first().copied().expect("source note");
        app.hidden.insert_entry(HiddenNoteEntry::from_note(
            note.id,
            60,
            note.start_tick,
            note.end_tick,
            note.track,
            note.velocity,
        ));
        app.ghost_notes = vec![(60, 90, 60, 0, 100)];
    }
    let drag_pending = step_render(&mut harness);
    assert!(
        has_red_near(&drag_pending, source_center, 5),
        "新底图未到时应继续显示已有源画面，不得整层清空"
    );
    assert!(
        !has_red_near(&drag_pending, target_center, 4),
        "隐藏源底图未就绪时不得同时叠目标 Ghost 形成双影"
    );
    assert!(!harness.state().last_overlay);

    // 恢复：源隐藏底图完成并唤醒后，源消失、目标 Ghost 出现。
    harness.state().render_thread.set_test_paused(false);
    let dragging = wait_until(&mut harness, "隐藏底图与 Ghost", |app, image| {
        app.render_ctx.has_displayable_frame()
            && has_red_near(image, target_center, 5)
            && !has_red_near(image, source_center, 4)
    });
    assert!(harness.state().last_overlay);
    assert!(has_red_near(&dragging, target_center, 5));

    // 松手提交：新底图仍暂停在队列中，旧底图隐藏源，保留 Ghost 补位目标。
    let new_midi = yinhe_test_helpers::make_midi(vec![(60, 60, 90, 0, 100)]);
    harness.state().render_thread.set_test_paused(true);
    {
        let app = harness.state_mut();
        app.hidden.clear();
        app.ghost_notes.clear();
        app.midi = new_midi;
        app.revision = 2;
        app.revs[60] = 1;
    }
    let commit_pending = step_render(&mut harness);
    assert!(
        !has_red_near(&commit_pending, source_center, 4),
        "提交底图未到时源位置不得重现"
    );
    assert!(
        has_red_near(&commit_pending, target_center, 5),
        "提交底图未到时保留 Ghost 不得让目标消失"
    );
    assert!(harness.state().last_overlay);

    // 新底图完成：Ghost 撤销，真实音符接管，旁观范围无变化。
    harness.state().render_thread.set_test_paused(false);
    let committed = wait_until(&mut harness, "提交底图接管", |app, image| {
        app.render_ctx.has_displayable_frame()
            && !app.last_overlay
            && has_red_near(image, target_center, 5)
            && !has_red_near(image, source_center, 4)
    });
    assert!(!harness.state().last_overlay);
    assert!(has_red_near(&committed, target_center, 5));
    assert!(!has_red_near(&committed, source_center, 4));

    // 撤销回到源位置，再重做回到目标位置：底图异步更新并收敛。
    {
        let app = harness.state_mut();
        app.midi = yinhe_test_helpers::make_midi(vec![(60, 10, 40, 0, 100)]);
        app.revision = 3;
        app.revs[60] = 2;
    }
    let undone = wait_until(&mut harness, "撤销底图", |app, image| {
        app.render_ctx.has_displayable_frame()
            && has_red_near(image, source_center, 5)
            && !has_red_near(image, target_center, 4)
    });
    assert!(has_red_near(&undone, source_center, 5));
    {
        let app = harness.state_mut();
        app.midi = yinhe_test_helpers::make_midi(vec![(60, 60, 90, 0, 100)]);
        app.revision = 4;
        app.revs[60] = 3;
    }
    let redone = wait_until(&mut harness, "重做底图", |app, image| {
        app.render_ctx.has_displayable_frame()
            && has_red_near(image, target_center, 5)
            && !has_red_near(image, source_center, 4)
    });
    assert!(has_red_near(&redone, target_center, 5));
}

/// CPU render_thread 切文档：旧内容立即停止展示，新文档首帧完成后接管。
#[test]
fn cpu_render_thread_document_switch_hides_old_until_new_frame() {
    let mut harness = build_harness();
    let old_center = note_center((VIEW_W, VIEW_H), 10, 60);
    let new_center = note_center((VIEW_W, VIEW_H), 60, 60);
    let _ = wait_until(&mut harness, "旧文档首帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, old_center, 5)
    });
    harness.state().render_thread.set_test_paused(true);
    {
        let app = harness.state_mut();
        app.doc_id = 2;
        app.revision = 3;
        app.revs = [0u64; yinhe_types::KEY_COUNT];
        app.revs[60] = 7;
        app.midi = yinhe_test_helpers::make_midi(vec![(60, 60, 90, 0, 100)]);
    }
    let switched = step_render(&mut harness);
    assert!(
        !harness.state().render_ctx.has_displayable_frame(),
        "切文档后旧画面必须立即失效等待新帧"
    );
    assert!(
        !has_red_near(&switched, old_center, 5),
        "新文档首帧未到时不得继续显示旧文档音符"
    );
    harness.state().render_thread.set_test_paused(false);
    let shown = wait_until(&mut harness, "新文档首帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, new_center, 5)
    });
    assert!(has_red_near(&shown, new_center, 5));
    assert!(!has_red_near(&shown, old_center, 4));
}

/// CPU render_thread 取消拖动：旧底图仍隐藏源时用源音符临时补位，恢复底图
/// 完成后立即撤销补位；取消不留下目标 Ghost 残影。
#[test]
fn cpu_render_thread_cancel_restores_source_preview_without_gap() {
    let mut harness = build_harness();
    let source_center = note_center((VIEW_W, VIEW_H), 10, 60);
    let target_center = note_center((VIEW_W, VIEW_H), 60, 60);
    let _ = wait_until(&mut harness, "初始帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, source_center, 5)
    });
    {
        let app = harness.state_mut();
        let note = app.midi.notes[60].first().copied().expect("source note");
        app.hidden.insert_entry(HiddenNoteEntry::from_note(
            note.id,
            60,
            note.start_tick,
            note.end_tick,
            note.track,
            note.velocity,
        ));
        app.ghost_notes = vec![(60, 90, 60, 0, 100)];
    }
    let _ = wait_until(&mut harness, "拖动隐藏底图完成", |app, image| {
        app.render_ctx.has_displayable_frame()
            && app.last_overlay
            && has_red_near(image, target_center, 5)
            && !has_red_near(image, source_center, 4)
    });

    harness.state().render_thread.set_test_paused(true);
    {
        let app = harness.state_mut();
        app.hidden.clear();
        app.ghost_notes.clear();
    }
    let cancel_pending = step_render(&mut harness);
    assert!(
        has_red_near(&cancel_pending, source_center, 5),
        "取消后恢复底图未完成时源音符不得缺失"
    );
    assert!(
        !has_red_near(&cancel_pending, target_center, 4),
        "取消后不得残留目标 Ghost"
    );
    assert!(harness.state().last_overlay, "源音符应通过临时预览补位");

    harness.state().render_thread.set_test_paused(false);
    let restored = wait_until(&mut harness, "取消恢复底图", |app, image| {
        app.render_ctx.has_displayable_frame()
            && !app.last_overlay
            && has_red_near(image, source_center, 5)
            && !has_red_near(image, target_center, 4)
    });
    assert!(has_red_near(&restored, source_center, 5));
    assert!(!has_red_near(&restored, target_center, 4));
}

/// 尺寸切换后连续改变视口：新目标一旦有合法提交画面就接管，不能等待
/// “最新内容指纹”命中（连续滚动每帧指纹都不同）。接管后旧尺寸纹理释放，
/// 多个已提交位置真正呈现，停下后追平最终视口。
#[test]
fn cpu_render_thread_continuous_scroll_after_resize_adopts_submitted_target() {
    let mut harness = build_harness();
    let old_center = note_center((VIEW_W, VIEW_H), 10, 60);
    let _ = wait_until(&mut harness, "初始帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, old_center, 5)
    });
    let old_id = harness.state().render_ctx.preview_texture_id();

    harness.state().render_thread.set_test_paused(true);
    harness.state_mut().viewport = (360, 220);
    let pending = step_render(&mut harness);
    assert_eq!(
        harness.state().render_ctx.preview_texture_id(),
        old_id,
        "新尺寸未提交前仍显示旧尺寸预览"
    );
    assert!(
        harness.state().render_ctx.has_displayable_frame(),
        "旧预览在交接期间必须保持可展示"
    );
    let scaled_old = (
        (old_center.0 as f32 * 360.0 / VIEW_W as f32) as u32,
        (old_center.1 as f32 * 220.0 / VIEW_H as f32) as u32,
    );
    assert!(has_red_near(&pending, scaled_old, 8));

    harness.state().render_thread.set_test_paused(false);
    let y = note_center((360, 220), 10, 60).1;
    let mut positions = std::collections::HashSet::new();
    let mut adopted = false;
    let deadline = Instant::now() + Duration::from_secs(8);
    for i in 0..80u32 {
        // 每帧都换不同视口，避免当前内容指纹恰好等于刚完成的任务。
        harness.state_mut().view.base.scroll_x = f64::from(i) * 0.1;
        let image = step_render(&mut harness);
        if harness.state().render_ctx.preview_texture_id() != old_id {
            adopted = true;
            if let Some(x) = red_left_edge(&image, y) {
                positions.insert(x);
            }
            if positions.len() >= 2 {
                break;
            }
        }
        assert!(Instant::now() < deadline, "连续滚动等待超时");
    }
    assert!(
        adopted,
        "连续改尺寸/滚动时，新目标有合法提交画面就应接管，不能等最新指纹命中"
    );
    assert!(
        positions.len() >= 2,
        "接管后至少两个不同已提交位置应真正呈现，实际 {positions:?}"
    );
    assert!(
        !harness.state().render_ctx.has_retired(),
        "接管后旧尺寸纹理必须退出"
    );

    // 停止输入后必须追平最终视口位置。
    let final_scroll = harness.state().view.base.scroll_x;
    let final_center = note_center_at((360, 220), final_scroll, 10, 60);
    let expected_left = final_center.0.saturating_sub(4);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut converged = false;
    while Instant::now() < deadline {
        let image = step_render(&mut harness);
        if has_red_near(&image, final_center, 3)
            && red_left_edge(&image, y).is_some_and(|x| x.abs_diff(expected_left) <= 2)
        {
            converged = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(converged, "停下后必须追平最终视口位置");
}

/// 新文档（旧纹理已被切文档清空）首次提交：不依赖 UI 主动 poll、截图、
/// 定时重绘或输入，有效提交本身必须触发 UI 唤醒；随后正常 UI 处理能显示
/// 正确像素。空闲后不得继续重复提交或自唤醒。
#[test]
fn cpu_render_thread_first_frame_wakes_ui_on_submission_before_completion() {
    let mut harness = build_harness();
    let old_center = note_center((VIEW_W, VIEW_H), 10, 60);
    let _ = wait_until(&mut harness, "旧文档首帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, old_center, 5)
    });
    // 让旧任务的完成回调先落地，避免干扰新文档的唤醒计数。
    std::thread::sleep(Duration::from_millis(20));
    for _ in 0..3 {
        let _ = step_render(&mut harness);
    }
    let submitted_before = harness.state().render_thread.test_submitted_jobs();
    harness
        .state()
        .render_thread
        .set_test_paused_after_submit(true);
    harness.state().wake_count.store(0, Ordering::Release);
    {
        let app = harness.state_mut();
        app.doc_id = 2;
        app.revision = 3;
        app.revs = [0u64; yinhe_types::KEY_COUNT];
        app.revs[60] = 7;
        app.midi = yinhe_test_helpers::make_midi(vec![(60, 60, 90, 0, 100)]);
    }
    // 只跑一帧 UI：切文档清空旧画面并只发出新文档的一个任务；之后不调用
    // render/readback/poll，也不再 step，只等待提交唤醒。
    harness.step();
    assert!(
        !harness.state().render_ctx.has_displayable_frame(),
        "切文档立即阻断旧画面，新文档提交前没有可展示纹理"
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    while harness.state().wake_count.load(Ordering::Acquire) == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        harness.state().wake_count.load(Ordering::Acquire) > 0,
        "有效提交必须在 GPU 完成回调注册/触发之前主动唤醒 UI"
    );
    assert_eq!(
        harness.state().render_thread.test_submitted_jobs(),
        submitted_before + 1,
        "新文档只应提交一帧任务"
    );

    // 此时渲染线程仍暂停在提交后、完成回调注册前；UI 收到唤醒后的正常帧
    // 必须能展示已提交的画面。
    let center = note_center((VIEW_W, VIEW_H), 60, 60);
    let shown = step_render(&mut harness);
    assert!(
        has_red_near(&shown, center, 5),
        "提交后应直接出现新文档音符"
    );
    assert!(!has_red_near(&shown, old_center, 4), "不得残留旧文档音符");
    assert!(harness.state().render_ctx.has_displayable_frame());

    // 放行完成回调路径，随后在无输入情况下观察空闲：不得重复提交或自唤醒。
    harness
        .state()
        .render_thread
        .set_test_paused_after_submit(false);
    let _ = wait_until(&mut harness, "完成后稳定", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, center, 5)
    });
    for _ in 0..3 {
        let _ = step_render(&mut harness);
    }
    let wakes = harness.state().wake_count.load(Ordering::Acquire);
    let submitted = harness.state().render_thread.test_submitted_jobs();
    std::thread::sleep(Duration::from_millis(80));
    for _ in 0..3 {
        let _ = step_render(&mut harness);
    }
    assert_eq!(
        harness.state().wake_count.load(Ordering::Acquire),
        wakes,
        "静止空闲时不得重复自唤醒"
    );
    assert_eq!(
        harness.state().render_thread.test_submitted_jobs(),
        submitted,
        "静止空闲时不得重复提交任务"
    );
}

fn wait_before_job_paused(harness: &egui_kittest::Harness<'_, CpuPrApp>) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !harness.state().render_thread.test_before_job_waiting() {
        assert!(Instant::now() < deadline, "渲染线程未在任务处理前暂停");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// 尺寸链 A→B→C：旧尺寸任务晚到时不得提交写入新目标，预览持续有效，
/// 最终只由 C 任务接管并释放旧纹理。
#[test]
fn cpu_render_thread_resize_chain_rejects_superseded_target_jobs() {
    let mut harness = build_harness();
    let center_a = note_center((VIEW_W, VIEW_H), 10, 60);
    let _ = wait_until(&mut harness, "A 首帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, center_a, 5)
    });
    let id_a = harness.state().render_ctx.preview_texture_id();
    std::thread::sleep(Duration::from_millis(20));
    for _ in 0..3 {
        let _ = step_render(&mut harness);
    }
    let submitted_before = harness.state().render_thread.test_submitted_jobs();

    harness.state().render_thread.set_test_paused(true);
    harness.state_mut().viewport = (360, 220);
    let _ = step_render(&mut harness);
    wait_before_job_paused(&harness);
    // 线程持有 B 任务时把目标直接推进到 C 代次（尚未发送 C 任务）。
    {
        let app = harness.state_mut();
        app.render_ctx.ensure_size(340, 210);
        let generation = app.render_ctx.target_generation();
        let (aw, ah) = app.render_ctx.actual_size();
        app.viewport = (340, 210);
        app.render_thread.update_target(
            app.render_ctx.preview_view().clone(),
            aw,
            ah,
            generation,
            app.doc_id,
        );
    }
    assert_eq!(
        harness.state().render_ctx.preview_texture_id(),
        id_a,
        "C 目标尚未提交前必须继续显示 A 预览"
    );
    harness.state().render_thread.set_test_paused(false);
    std::thread::sleep(Duration::from_millis(40));
    assert_eq!(
        harness.state().render_thread.test_submitted_jobs(),
        submitted_before,
        "被取代的 B 任务不得提交写入 C 目标"
    );
    assert_eq!(
        harness.state().render_ctx.preview_texture_id(),
        id_a,
        "无新画面提交时 A 预览保持"
    );

    let center_c = note_center((340, 210), 10, 60);
    let shown = wait_until(&mut harness, "C 接管", |app, image| {
        app.render_ctx.preview_texture_id() != id_a
            && app.render_ctx.has_displayable_frame()
            && has_red_near(image, center_c, 5)
    });
    assert!(has_red_near(&shown, center_c, 5));
    assert!(!harness.state().render_ctx.has_retired());
    assert_eq!(
        harness.state().render_thread.test_submitted_jobs(),
        submitted_before + 1,
        "只有当前 C 目标任务提交"
    );
}

/// 同尺寸切文档：共享同一个目标视图时，暂停在队列里的旧文档任务即使
/// 代次相同也不得提交写入新文档画面；只提交新文档任务并清掉旧像素。
#[test]
fn cpu_render_thread_same_size_document_switch_rejects_pending_old_doc_job() {
    let mut harness = build_harness();
    let old_center = note_center((VIEW_W, VIEW_H), 10, 60);
    let _ = wait_until(&mut harness, "旧文档首帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, old_center, 5)
    });
    std::thread::sleep(Duration::from_millis(20));
    for _ in 0..3 {
        let _ = step_render(&mut harness);
    }
    let generation = harness.state().render_ctx.target_generation();
    let submitted_before = harness.state().render_thread.test_submitted_jobs();

    harness.state().render_thread.set_test_paused(true);
    // 旧文档视图变化，发出一个旧文档任务并让线程取走暂停在检查前。
    harness.state_mut().view.base.scroll_x = 2.0;
    let _ = step_render(&mut harness);
    wait_before_job_paused(&harness);

    // 同尺寸切到新文档：代次不变，目标视图复用。
    {
        let app = harness.state_mut();
        app.doc_id = 2;
        app.view.base.scroll_x = 0.0;
        let (aw, ah) = app.render_ctx.actual_size();
        app.render_thread.update_target(
            app.render_ctx.preview_view().clone(),
            aw,
            ah,
            generation,
            app.doc_id,
        );
        app.render_ctx.sync_document(app.doc_id);
    }
    harness.state().render_thread.set_test_paused(false);
    std::thread::sleep(Duration::from_millis(40));
    assert_eq!(
        harness.state().render_thread.test_submitted_jobs(),
        submitted_before,
        "旧文档任务不得写入复用中的同尺寸新目标"
    );
    assert_eq!(
        harness.state().render_ctx.target_generation(),
        generation,
        "同尺寸切换不重建目标"
    );

    {
        let app = harness.state_mut();
        app.revision = 3;
        app.revs = [0u64; yinhe_types::KEY_COUNT];
        app.revs[60] = 7;
        app.midi = yinhe_test_helpers::make_midi(vec![(60, 60, 90, 0, 100)]);
    }
    let switched = step_render(&mut harness);
    assert!(
        !has_red_near(&switched, old_center, 4),
        "切文档首帧不得继续显示旧文档"
    );
    let new_center = note_center((VIEW_W, VIEW_H), 60, 60);
    let shown = wait_until(&mut harness, "新文档首帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, new_center, 5)
    });
    assert!(has_red_near(&shown, new_center, 5));
    assert!(!has_red_near(&shown, old_center, 4));
    assert_eq!(
        harness.state().render_thread.test_submitted_jobs(),
        submitted_before + 1,
        "旧文档任务被拒绝，只提交新文档帧"
    );
}

/// 回到原尺寸后内容指纹与初始相同但目标代次已变化，必须重新提交渲染；
/// 静止空闲重复帧由去重阻止重复提交与自唤醒。
#[test]
fn cpu_render_thread_same_fingerprint_rerequest_and_idle_no_repeat() {
    let mut harness = build_harness();
    let center_a = note_center((VIEW_W, VIEW_H), 10, 60);
    let _ = wait_until(&mut harness, "A 首帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, center_a, 5)
    });
    std::thread::sleep(Duration::from_millis(20));
    for _ in 0..3 {
        let _ = step_render(&mut harness);
    }
    let submitted_before = harness.state().render_thread.test_submitted_jobs();
    let wakes_before = harness.state().wake_count.load(Ordering::Acquire);
    for _ in 0..3 {
        let _ = step_render(&mut harness);
    }
    std::thread::sleep(Duration::from_millis(50));
    for _ in 0..3 {
        let _ = step_render(&mut harness);
    }
    assert_eq!(
        harness.state().render_thread.test_submitted_jobs(),
        submitted_before,
        "静止相同指纹帧不得重复提交"
    );
    assert_eq!(
        harness.state().wake_count.load(Ordering::Acquire),
        wakes_before,
        "静止相同指纹帧不得自唤醒"
    );

    // A → B → A：回到初始尺寸，内容指纹恢复相同，但代次已变化。
    harness.state_mut().viewport = (360, 220);
    let center_b = note_center((360, 220), 10, 60);
    let _ = wait_until(&mut harness, "B 首帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, center_b, 5)
    });
    let id_b = harness.state().render_ctx.preview_texture_id();
    harness.state_mut().viewport = (VIEW_W, VIEW_H);
    let shown = wait_until(&mut harness, "A2 首帧", |app, image| {
        app.render_ctx.preview_texture_id() != id_b
            && app.render_ctx.has_displayable_frame()
            && has_red_near(image, center_a, 5)
    });
    assert!(has_red_near(&shown, center_a, 5));
    assert_eq!(
        harness.state().render_thread.test_submitted_jobs(),
        submitted_before + 2,
        "相同内容指纹在不同目标代次下必须重新提交"
    );
}

/// 真实 CPU↔GPU 互切：一次切换换代目标身份并清理一次；暂停中的旧 CPU
/// 任务不得写入 GPU 复用的目标；GPU 期间编辑后切回 CPU 必须恢复当前文档。
#[test]
fn cpu_gpu_mode_switch_isolates_inflight_jobs_and_recovers_edits() {
    let mut harness = build_harness();
    let initial_center = note_center((VIEW_W, VIEW_H), 10, 60);
    let _ = wait_until(&mut harness, "初始 CPU 帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, initial_center, 5)
    });
    let y = note_center((VIEW_W, VIEW_H), 10, 60).1;
    let gen0 = harness.state().render_ctx.target_generation();
    let submitted_before = harness.state().render_thread.test_submitted_jobs();

    // 暂停渲染线程并发出一个旧 CPU 任务（视口 scroll=2）。
    harness.state().render_thread.set_test_paused(true);
    harness.state_mut().view.base.scroll_x = 2.0;
    let _ = step_render(&mut harness);
    wait_before_job_paused(&harness);

    // 当前要求视口改为 scroll=12 并切到 GPU：GPU 立即按当前视口绘制，
    // 模式切换换代目标身份，旧 CPU 任务不得再提交写入同一纹理。
    harness.state_mut().view.base.scroll_x = 12.0;
    harness.state_mut().use_gpu_cull = true;
    let gpu_image = step_render(&mut harness);
    {
        let app = harness.state();
        assert_eq!(
            app.render_ctx.target_generation(),
            gen0 + 1,
            "一次真实模式切换应换代目标身份"
        );
        assert_eq!(app.upload_sync.render_mode, Some(true));
        assert!(app.renderer.cull_ready(), "首次 GPU 上传应就绪");
        assert_eq!(
            app.render_thread.test_submitted_jobs(),
            submitted_before,
            "暂停中的旧 CPU 任务不得提交"
        );
    }
    let expected_left = note_center_at((VIEW_W, VIEW_H), 12.0, 10, 60)
        .0
        .saturating_sub(4);
    let gpu_edge = red_left_edge(&gpu_image, y).expect("GPU 帧应有音符");
    assert!(
        gpu_edge.abs_diff(expected_left) <= 2,
        "GPU 帧应按当前视口 scroll=12 呈现，实际 left={gpu_edge} 期望约 {expected_left}"
    );

    // 放行渲染线程：旧代次任务被拒绝，目标代次与提交计数不变。
    harness.state().render_thread.set_test_paused(false);
    std::thread::sleep(Duration::from_millis(40));
    assert_eq!(
        harness.state().render_thread.test_submitted_jobs(),
        submitted_before,
        "旧 CPU 任务恢复后也不得写入新目标"
    );
    let gen_gpu = harness.state().render_ctx.target_generation();
    let stable = step_render(&mut harness);
    assert_eq!(
        harness.state().render_ctx.target_generation(),
        gen_gpu,
        "稳定 GPU 帧不得重复清理或换代"
    );
    let stable_edge = red_left_edge(&stable, y).expect("稳定 GPU 帧应有音符");
    assert!(
        stable_edge.abs_diff(expected_left) <= 2,
        "稳定帧保持当前 GPU 画面"
    );

    // GPU 期间编辑音符到新位置；随后切回 CPU，CPU 窗口必须按新修订重建。
    {
        let app = harness.state_mut();
        app.midi = yinhe_test_helpers::make_midi(vec![(60, 60, 90, 0, 100)]);
        app.revision += 1;
        app.revs[60] += 1;
    }
    let edited_image = step_render(&mut harness);
    let edited_center = note_center((VIEW_W, VIEW_H), 60, 60);
    let edited_edge = red_left_edge(&edited_image, y);
    assert!(
        edited_edge.is_some_and(|x| x > 120),
        "GPU 期间编辑后应显示新位置，实际 {edited_edge:?}"
    );

    harness.state_mut().use_gpu_cull = false;
    let switched = step_render(&mut harness);
    {
        let app = harness.state();
        assert_eq!(app.render_ctx.target_generation(), gen_gpu + 1);
        assert_eq!(app.upload_sync.render_mode, Some(false));
        assert!(!app.renderer.cull_ready(), "离开 GPU 应释放 cull Raw");
        assert!(!app.renderer.summary_ready(), "离开 GPU 应释放摘要");
        assert_eq!(
            app.renderer.cull_workspace_stats().resident_bytes,
            0,
            "离开 GPU 工作区常驻归零"
        );
        assert_eq!(app.upload_sync.done_key, 0);
        // CPU→GPU→CPU 首帧：CPU 任务已异步提交；当前可能仍显示旧 GPU 画面，
        // 不得把旧 GPU 画面误记为 CPU 已追平（内容指纹由 CPU 提交事实决定）。
    }
    let _ = switched;
    let shown = wait_until(&mut harness, "切回 CPU 新位置", |app, image| {
        app.render_ctx.has_displayable_frame()
            && has_red_near(image, edited_center, 5)
            && !has_red_near(image, initial_center, 4)
    });
    assert!(has_red_near(&shown, edited_center, 5));
    assert!(!has_red_near(&shown, initial_center, 4));
    assert_eq!(
        harness.state().render_thread.test_submitted_jobs(),
        submitted_before + 1,
        "切回 CPU 只提交当前文档的一帧任务"
    );
}

/// 编辑手势进行中切换 CPU/GPU：保留目标 Ghost、隐藏源不双影，取消后源恢复
/// 且目标不残留；两个方向都不得丢失预览或把旧底图当新目标。
#[test]
fn cpu_gpu_mode_switch_mid_gesture_keeps_ghost_and_cancel_rules() {
    let mut harness = build_harness();
    let source_center = note_center((VIEW_W, VIEW_H), 10, 60);
    let target_center = note_center((VIEW_W, VIEW_H), 60, 60);
    let _ = wait_until(&mut harness, "初始 CPU 帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, source_center, 5)
    });

    let begin_drag = |app: &mut CpuPrApp| {
        let note = app.midi.notes[60].first().copied().expect("source note");
        app.hidden.insert_entry(HiddenNoteEntry::from_note(
            note.id,
            60,
            note.start_tick,
            note.end_tick,
            note.track,
            note.velocity,
        ));
        app.ghost_notes = vec![(60, 90, 60, 0, 100)];
    };
    let cancel_drag = |app: &mut CpuPrApp| {
        app.hidden.clear();
        app.ghost_notes.clear();
    };

    // CPU 拖动中 → 切 GPU：目标 Ghost 继续显示，隐藏源不出现双影。
    begin_drag(harness.state_mut());
    let _ = wait_until(&mut harness, "CPU 拖动预览", |app, image| {
        app.last_overlay
            && has_red_near(image, target_center, 5)
            && !has_red_near(image, source_center, 4)
    });
    harness.state_mut().use_gpu_cull = true;
    let gpu_drag = wait_until(&mut harness, "GPU 拖动预览", |app, image| {
        app.upload_sync.render_mode == Some(true)
            && app.last_overlay
            && has_red_near(image, target_center, 5)
            && !has_red_near(image, source_center, 4)
    });
    assert!(has_red_near(&gpu_drag, target_center, 5));
    assert!(!has_red_near(&gpu_drag, source_center, 4));

    // GPU 拖动中取消：源恢复、目标 Ghost 消失。
    cancel_drag(harness.state_mut());
    let gpu_cancel = wait_until(&mut harness, "GPU 取消恢复", |app, image| {
        app.render_ctx.has_displayable_frame()
            && !app.last_overlay
            && has_red_near(image, source_center, 5)
            && !has_red_near(image, target_center, 4)
    });
    assert!(has_red_near(&gpu_cancel, source_center, 5));

    // GPU 拖动中 → 切 CPU：保留目标 Ghost 与取消规则。
    begin_drag(harness.state_mut());
    let _ = wait_until(&mut harness, "GPU 再次拖动预览", |app, image| {
        app.last_overlay
            && has_red_near(image, target_center, 5)
            && !has_red_near(image, source_center, 4)
    });
    harness.state_mut().use_gpu_cull = false;
    let cpu_drag = wait_until(&mut harness, "切回 CPU 拖动预览", |app, image| {
        app.upload_sync.render_mode == Some(false)
            && app.last_overlay
            && has_red_near(image, target_center, 5)
            && !has_red_near(image, source_center, 4)
    });
    assert!(has_red_near(&cpu_drag, target_center, 5));
    cancel_drag(harness.state_mut());
    let cpu_cancel = wait_until(&mut harness, "切回 CPU 取消恢复", |app, image| {
        app.render_ctx.has_displayable_frame()
            && !app.last_overlay
            && has_red_near(image, source_center, 5)
            && !has_red_near(image, target_center, 4)
    });
    assert!(has_red_near(&cpu_cancel, source_center, 5));
}

/// 同尺寸、同文档、同视口下直接互切：每次切换各区代一次，旧预览不被当作
/// 新模式已追平；GPU→CPU 后相同内容指纹必须按新代次重新提交，不被去重吞掉。
#[test]
fn cpu_gpu_cpu_same_state_switch_resubmits_same_fingerprint() {
    let mut harness = build_harness();
    let center = note_center((VIEW_W, VIEW_H), 10, 60);
    let _ = wait_until(&mut harness, "初始 CPU 帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, center, 5)
    });
    std::thread::sleep(Duration::from_millis(20));
    for _ in 0..3 {
        let _ = step_render(&mut harness);
    }
    let gen0 = harness.state().render_ctx.target_generation();
    let doc0 = harness.state().doc_id;
    let scroll0 = harness.state().view.base.scroll_x;
    let submitted_before = harness.state().render_thread.test_submitted_jobs();

    // 不改尺寸/文档/视口，直接 CPU → GPU。
    harness.state_mut().use_gpu_cull = true;
    let _ = wait_until(&mut harness, "同状态切 GPU", |app, image| {
        app.upload_sync.render_mode == Some(true)
            && app.renderer.cull_ready()
            && app.render_ctx.target_generation() == gen0 + 1
            && has_red_near(image, center, 5)
    });
    assert_eq!(harness.state().doc_id, doc0);
    assert_eq!(harness.state().view.base.scroll_x, scroll0);

    // 不改任何状态，直接 GPU → CPU：相同内容指纹按新代次重新提交。
    harness.state_mut().use_gpu_cull = false;
    let _ = wait_until(&mut harness, "同状态切回 CPU", |app, image| {
        app.upload_sync.render_mode == Some(false)
            && app.render_ctx.target_generation() == gen0 + 2
            && !app.renderer.cull_ready()
            && has_red_near(image, center, 5)
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    while harness.state().render_thread.test_submitted_jobs() == submitted_before {
        assert!(
            Instant::now() < deadline,
            "GPU→CPU 后相同内容指纹必须重新提交，不能被旧去重键跳过"
        );
        let _ = step_render(&mut harness);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(
        harness.state().render_thread.test_submitted_jobs(),
        submitted_before + 1,
        "同状态切回 CPU 只重新提交当前一帧"
    );
}

/// 共享场景矩阵（Raw、LOD 关闭）：同一输入序列与断言分别跑 CPU/GPU 两条
/// 路径，覆盖冷首显与静止、连续改尺寸滚动、缩放跳转、切页/空工程/全隐藏、
/// Ghost 预览提交与撤销重做后立即滚动。
#[test]
fn shared_cpu_gpu_raw_scenarios_keep_pixels_and_convergence() {
    for (gpu_mode, lod_enabled) in [(false, false), (true, false), (false, true), (true, true)] {
        let mode = match (gpu_mode, lod_enabled) {
            (false, false) => "CPU/Raw",
            (true, false) => "GPU/Raw",
            (false, true) => "CPU/LOD",
            (true, true) => "GPU/LOD",
        };
        let mut harness = build_harness_for_mode_lod(gpu_mode, lod_enabled);
        let initial_center = note_center((VIEW_W, VIEW_H), 10, 60);

        // 1) 冷首显与静止：无需额外输入出现正确音符，空闲无重复提交/换代。
        let first = wait_until(&mut harness, &format!("{mode} 冷首显"), |app, image| {
            app.render_ctx.has_displayable_frame() && has_red_near(image, initial_center, 5)
        });
        assert!(
            has_red_near(&first, initial_center, 5),
            "{mode}: 冷首显无音符"
        );
        let gen_idle = harness.state().render_ctx.target_generation();
        if gpu_mode {
            assert_eq!(harness.state().upload_sync.render_mode, Some(true));
            for _ in 0..3 {
                let _ = step_render(&mut harness);
            }
            assert_eq!(harness.state().render_ctx.target_generation(), gen_idle);
            assert!(harness.state().renderer.cull_ready());
        } else {
            std::thread::sleep(Duration::from_millis(20));
            for _ in 0..3 {
                let _ = step_render(&mut harness);
            }
            let submitted = harness.state().render_thread.test_submitted_jobs();
            for _ in 0..3 {
                let _ = step_render(&mut harness);
            }
            std::thread::sleep(Duration::from_millis(40));
            for _ in 0..2 {
                let _ = step_render(&mut harness);
            }
            assert_eq!(
                harness.state().render_thread.test_submitted_jobs(),
                submitted,
                "CPU: 静止不得重复提交"
            );
            assert_eq!(harness.state().render_ctx.target_generation(), gen_idle);
        }

        // 2) 连续改尺寸和滚动：预览始终合法，停稳后旧纹理退出并追平最终视口。
        harness.state_mut().render_thread.set_test_paused(true);
        for (i, &viewport) in [(360u32, 220u32), (340, 210), (VIEW_W, VIEW_H)]
            .iter()
            .enumerate()
        {
            harness.state_mut().viewport = viewport;
            harness.state_mut().view.base.scroll_x = i as f64 * 2.0;
            let _ = step_render(&mut harness);
            assert!(
                harness.state().render_ctx.has_displayable_frame(),
                "{mode}: 尺寸变化期间必须有合法预览"
            );
        }
        harness.state_mut().render_thread.set_test_paused(false);
        harness.state_mut().view.base.scroll_x = 5.0;
        let final_center = note_center_at((VIEW_W, VIEW_H), 5.0, 10, 60);
        let resized = wait_until(
            &mut harness,
            &format!("{mode} 尺寸滚动收敛"),
            |app, image| !app.render_ctx.has_retired() && has_red_near(image, final_center, 5),
        );
        assert!(
            has_red_near(&resized, final_center, 5),
            "{mode}: 尺寸滚动未收敛"
        );

        // 3) 播放中缩放/跳转：UI 帧保持可展示，底图最终追平新投影。
        harness.state_mut().view.base.pixels_per_tick = 1.0;
        harness.state_mut().view.base.scroll_x = 10.0;
        let _ = step_render(&mut harness);
        assert!(
            harness.state().render_ctx.has_displayable_frame(),
            "{mode}: 缩放中必须持续可展示"
        );
        harness.state_mut().view.base.pixels_per_tick = 4.0;
        harness.state_mut().view.base.scroll_x = 8.0;
        let zoomed_center = note_center_full((VIEW_W, VIEW_H), 4.0, 8.0, 10, 60);
        let zoomed = wait_until(
            &mut harness,
            &format!("{mode} 缩放收敛"),
            |app, image| {
                app.render_ctx.has_displayable_frame() && has_red_near(image, zoomed_center, 5)
            },
        );
        assert!(
            has_red_near(&zoomed, zoomed_center, 5),
            "{mode}: 缩放未收敛"
        );
        // 低倍率进入摘要档（LOD 开启时），再恢复原始层。
        harness.state_mut().view.base.pixels_per_tick = 0.1;
        harness.state_mut().view.base.scroll_x = 0.0;
        let summary_center = note_center_full((VIEW_W, VIEW_H), 0.1, 0.0, 10, 60);
        let summary = wait_until(
            &mut harness,
            &format!("{mode} 低倍率摘要档"),
            |_app, image| has_red_near(image, summary_center, 5),
        );
        assert!(
            has_red_near(&summary, summary_center, 5),
            "{mode}: 低倍率未绘制"
        );
        harness.state_mut().view.base.pixels_per_tick = 2.0;
        harness.state_mut().view.base.scroll_x = 0.0;
        let _ = wait_until(
            &mut harness,
            &format!("{mode} 视口复位"),
            |_app, image| has_red_near(image, initial_center, 5),
        );

        // 4) 切页、空工程、全隐藏再恢复。
        {
            let app = harness.state_mut();
            app.doc_id = 2;
            app.revision = 3;
            app.revs = [0u64; yinhe_types::KEY_COUNT];
            app.revs[60] = 7;
            app.midi = yinhe_test_helpers::make_midi(vec![(60, 60, 90, 0, 100)]);
        }
        let new_center = note_center((VIEW_W, VIEW_H), 60, 60);
        let switched = wait_until(&mut harness, &format!("{mode} 切页"), |app, image| {
            app.render_ctx.has_displayable_frame()
                && has_red_near(image, new_center, 5)
                && !has_red_near(image, initial_center, 4)
        });
        assert!(has_red_near(&switched, new_center, 5));
        assert!(!has_red_near(&switched, initial_center, 4));

        {
            let app = harness.state_mut();
            app.midi = yinhe_test_helpers::make_midi(Vec::new());
            app.revision += 1;
            app.revs[60] += 1;
        }
        let empty_img = wait_until(
            &mut harness,
            &format!("{mode} 空工程清空"),
            |_app, image| red_pixel_count(image) == 0,
        );
        assert_eq!(red_pixel_count(&empty_img), 0, "{mode}: 空工程残留音符");

        {
            let app = harness.state_mut();
            app.midi = yinhe_test_helpers::make_midi(vec![(60, 60, 90, 0, 100)]);
            app.revision += 1;
            app.revs[60] += 1;
        }
        let restored = wait_until(
            &mut harness,
            &format!("{mode} 空工程恢复"),
            |_app, image| has_red_near(image, new_center, 5),
        );
        assert!(has_red_near(&restored, new_center, 5));

        {
            let app = harness.state_mut();
            let note = app.midi.notes[60].first().copied().expect("note");
            app.hidden.insert_entry(HiddenNoteEntry::from_note(
                note.id,
                60,
                note.start_tick,
                note.end_tick,
                note.track,
                note.velocity,
            ));
        }
        let hidden = wait_until(&mut harness, &format!("{mode} 全隐藏"), |_app, image| {
            red_pixel_count(image) == 0
        });
        assert_eq!(red_pixel_count(&hidden), 0, "{mode}: 全隐藏残留音符");
        harness.state_mut().hidden.clear();
        let unhidden = wait_until(
            &mut harness,
            &format!("{mode} 取消隐藏"),
            |_app, image| has_red_near(image, new_center, 5),
        );
        assert!(has_red_near(&unhidden, new_center, 5));

        // 5) Ghost 预览、提交、撤销/重做后立即滚动再到最终收敛。
        let source_center = note_center((VIEW_W, VIEW_H), 60, 60);
        let ghost_target = 100u32;
        let target_center = note_center((VIEW_W, VIEW_H), ghost_target, 60);
        {
            let app = harness.state_mut();
            let note = app.midi.notes[60].first().copied().expect("source note");
            app.hidden.insert_entry(HiddenNoteEntry::from_note(
                note.id,
                60,
                note.start_tick,
                note.end_tick,
                note.track,
                note.velocity,
            ));
            app.ghost_notes = vec![(ghost_target, ghost_target + 30, 60, 0, 90)];
        }
        let dragging = wait_until(
            &mut harness,
            &format!("{mode} Ghost 预览"),
            |app, image| {
                app.last_overlay
                    && has_red_near(image, target_center, 5)
                    && !has_red_near(image, source_center, 4)
            },
        );
        assert!(has_red_near(&dragging, target_center, 5));

        // 松手提交：模型接受目标音符，底图与 Ghost 交接无空档/残影。
        {
            let app = harness.state_mut();
            app.hidden.clear();
            app.ghost_notes.clear();
            app.midi =
                yinhe_test_helpers::make_midi(vec![(60, ghost_target, ghost_target + 30, 0, 90)]);
            app.revision += 1;
            app.revs[60] += 1;
        }
        let committed = wait_until(
            &mut harness,
            &format!("{mode} Ghost 提交"),
            |_app, image| {
                has_red_near(image, target_center, 5) && !has_red_near(image, source_center, 4)
            },
        );
        assert!(has_red_near(&committed, target_center, 5));
        assert!(!has_red_near(&committed, source_center, 4));

        // 撤销回源位置，并立即滚动：第一次正确画面与最终收敛都检查。
        {
            let app = harness.state_mut();
            app.midi = yinhe_test_helpers::make_midi(vec![(60, 60, 90, 0, 100)]);
            app.revision += 1;
            app.revs[60] += 1;
            app.view.base.scroll_x = 6.0;
        }
        let scrolled_source = note_center_at((VIEW_W, VIEW_H), 6.0, 60, 60);
        let scrolled_target = note_center_at((VIEW_W, VIEW_H), 6.0, ghost_target, 60);
        let undone = wait_until(
            &mut harness,
            &format!("{mode} 撤销后滚动"),
            |app, image| {
                app.render_ctx.has_displayable_frame()
                    && has_red_near(image, scrolled_source, 5)
                    && !has_red_near(image, scrolled_target, 4)
            },
        );
        assert!(has_red_near(&undone, scrolled_source, 5));
        assert!(!has_red_near(&undone, scrolled_target, 4));

        // 重做后继续滚动到下一视口，再停下追平。
        {
            let app = harness.state_mut();
            app.midi =
                yinhe_test_helpers::make_midi(vec![(60, ghost_target, ghost_target + 30, 0, 90)]);
            app.revision += 1;
            app.revs[60] += 1;
        }
        for i in 0..4 {
            harness.state_mut().view.base.scroll_x = 6.0 + i as f64;
            let _ = step_render(&mut harness);
        }
        harness.state_mut().view.base.scroll_x = 10.0;
        let final_target_center = note_center_at((VIEW_W, VIEW_H), 10.0, ghost_target, 60);
        let redone = wait_until(
            &mut harness,
            &format!("{mode} 重做滚动"),
            |_app, image| has_red_near(image, final_target_center, 5),
        );
        assert!(has_red_near(&redone, final_target_center, 5));
    }
}
