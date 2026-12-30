//! CPU `render_thread`（`use_gpu_cull=false`）PR 路径的逐帧像素回归。

use super::*;
use crate::piano_view::ghost_handoff::GhostHandoff;
use crate::piano_view::gpu::upload_and_prepare;
use crate::piano_view::gpu_upload::UploadSyncState;
use crate::render_context::RenderContext;
use crate::render_context::UiWake;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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

fn note_center(viewport: (u32, u32), tick: u32, key: u8) -> (u32, u32) {
    let view = test_view(viewport);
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

fn is_note_red(p: [u8; 4]) -> bool {
    p[0] > 70 && p[0] > p[1].saturating_add(20) && p[0] > p[2].saturating_add(20)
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
    last_overlay: bool,
    woke: Arc<AtomicBool>,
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
            false,
            false,
            false,
            None,
            false,
            &wake,
            &mut t_prepare_end,
        );
        self.last_overlay = prepared.ghost_overlay.is_some();
        let painter = ui.painter();
        painter.rect_filled(rect, 0.0, egui::Color32::from_rgb(20, 20, 20));
        self.render_ctx.paint_texture_only(pw, ph, painter, rect);
        if let Some(overlay) = &prepared.ghost_overlay {
            crate::immediate_overlay::paint(painter, rect, overlay);
        }
        let _ = &self.queue;
        let _ = &self.device;
    }
}

fn build_harness() -> egui_kittest::Harness<'static, CpuPrApp> {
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
                last_overlay: false,
                woke,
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
                .is_target_rendered(app.render_ctx.target_generation())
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
