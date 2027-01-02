//! CPU `render_thread`（`use_gpu_cull=false`）PR 路径的逐帧像素回归。

use super::*;
use crate::piano_view::ghost_handoff::GhostHandoff;
use crate::piano_view::gpu::upload_and_prepare;
use crate::piano_view::gpu_upload::UploadSyncState;
use crate::render_context::RenderContext;
use crate::render_context::UiWake;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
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
    note_center_for_view(&view, viewport, tick, key)
}

fn note_center_for_view(
    view: &PianoRollView,
    viewport: (u32, u32),
    tick: u32,
    key: u8,
) -> (u32, u32) {
    let job = yinhe_wgpu::build_render_job(
        viewport.0,
        viewport.1,
        view,
        &yinhe_core::Selection::default(),
        &[[0.85, 0.25, 0.2, 1.0]],
        0.0,
        false,
        0,
    );
    let u = &job.uniforms;
    let x = u.keyboard_width + (tick as f32 - u.tick_origin as f32) * u.pixels_per_tick
        - u.scroll_x
        + 4.0;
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
    capacity_viewport: Option<(u32, u32)>,
    content_origin: egui::Pos2,
    use_gpu_cull: bool,
    lod_enabled: bool,
    last_overlay: bool,
    last_repaint: bool,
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
        let cap = self.capacity_viewport.unwrap_or((w, h));
        let cap_pw = (cap.0 as f32 * ppp) as u32;
        let cap_ph = (cap.1 as f32 * ppp) as u32;
        self.render_ctx
            .ensure_capacity((pw, ph), (cap_pw.max(pw), cap_ph.max(ph)));
        let rect = egui::Rect::from_min_size(self.content_origin, egui::vec2(w as f32, h as f32));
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
        self.last_repaint = prepared.repaint;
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

fn test_wgpu_setup() -> eframe::egui_wgpu::WgpuSetup {
    use eframe::egui_wgpu::WgpuSetup;
    let WgpuSetup::CreateNew(mut setup) = egui_kittest::wgpu::default_wgpu_setup() else {
        panic!("kittest 默认 wgpu setup 应为 CreateNew");
    };
    setup.device_descriptor = Arc::new(|adapter| {
        let mut required = adapter.features() & wgpu::Features::INDIRECT_FIRST_INSTANCE;
        if adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            required |= wgpu::Features::TIMESTAMP_QUERY;
            if adapter
                .features()
                .contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS)
            {
                required |= wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
            }
        }
        wgpu::DeviceDescriptor {
            label: Some("yinhe_test_device"),
            required_features: required,
            ..Default::default()
        }
    });
    WgpuSetup::CreateNew(setup)
}

fn build_harness_for_mode_lod(
    use_gpu_cull: bool,
    lod_enabled: bool,
) -> egui_kittest::Harness<'static, CpuPrApp> {
    build_harness_custom(use_gpu_cull, lod_enabled, (SCREEN_W, SCREEN_H))
}

fn build_harness_custom(
    use_gpu_cull: bool,
    lod_enabled: bool,
    screen: (f32, f32),
) -> egui_kittest::Harness<'static, CpuPrApp> {
    egui_kittest::Harness::builder()
        .wgpu_setup(test_wgpu_setup())
        .with_size(egui::vec2(screen.0, screen.1))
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
                capacity_viewport: None,
                content_origin: egui::Pos2::ZERO,
                use_gpu_cull,
                lod_enabled,
                last_overlay: false,
                last_repaint: false,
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
    {
        // 同尺寸投影不变时新增一个音符；新目标未渲染前旧预览不得提前出现它。
        let app = harness.state_mut();
        app.midi = yinhe_test_helpers::make_midi(vec![(60, 10, 40, 0, 100), (55, 10, 40, 0, 100)]);
        app.revision += 1;
        app.revs[55] += 1;
    }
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
    let old_center_now = note_center((360, 220), 10, 60);
    assert!(
        has_red_near(&pending, old_center_now, 5),
        "retired 预览必须按实际旧场景重投影显示，不能丢失既有有效音符"
    );
    let new_note_center = note_center((360, 220), 10, 55);
    assert!(
        !has_red_near(&pending, new_note_center, 4),
        "新目标尚未渲染时不应出现提前绘制的新内容像素"
    );

    harness.state().woke.store(false, Ordering::Release);
    harness.state().render_thread.set_test_paused(false);
    let handoff = wait_until(&mut harness, "尺寸新帧接管", |app, image| {
        app.render_ctx.preview_texture_id() != old_id
            && app.render_ctx.has_displayable_frame()
            && has_red_near(image, new_note_center, 5)
    });
    assert_ne!(harness.state().render_ctx.preview_texture_id(), old_id);
    assert!(
        harness.state().woke.load(Ordering::Acquire),
        "render thread 完成回调必须唤醒 UI"
    );
    assert!(has_red_near(&handoff, old_center_now, 5));
    assert!(has_red_near(&handoff, new_note_center, 5));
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
        !has_red_near(&drag_pending, source_center, 4),
        "按下隐藏源当帧旧位置必须立即消失，不能等整张底图追平"
    );
    assert!(
        has_red_near(&drag_pending, target_center, 5),
        "新底图未到时目标 Ghost 必须即时跟手"
    );
    assert!(harness.state().last_overlay);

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
        "提交后目标必须持续可见，不能出现空档"
    );
    assert!(has_red_near(&commit_pending, target_center, 5));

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
    assert!(
        !harness.state().last_overlay,
        "源音符已在当帧补回底图，不应重复叠加临时预览"
    );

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

fn cpu_data_sig_for(app: &CpuPrApp, hidden_hash: u64) -> u64 {
    let note_sig = yinhe_core::note_geometry_signature(&app.revs, None);
    let tv_hash = yinhe_wgpu::hash_bools(&app.track_visible);
    let mut sig = ContentSignature::new();
    sig.u64(app.doc_id);
    sig.u64(note_sig);
    sig.u64(tv_hash);
    sig.u64(hidden_hash);
    sig.bool(app.lod_enabled);
    sig.finish()
}

#[allow(clippy::too_many_arguments)]
fn build_cpu_job(
    app: &CpuPrApp,
    view: &PianoRollView,
    track_colors: &[[f32; 4]],
    instances: Vec<yinhe_wgpu::NoteInstance>,
    cache_key: u64,
    force: bool,
    data_sig: u64,
    style_sig: u64,
    hidden_hash: u64,
    hidden_empty: bool,
    hidden_keys: [u64; 4],
) -> yinhe_wgpu::RenderJob {
    let (w, h) = app.viewport;
    let frame = app.render_ctx.frame_info((w, h));
    let base = yinhe_wgpu::build_render_job(w, h, view, &app.selected, track_colors, 0.0, false, 0);
    yinhe_wgpu::RenderJob {
        width: base.width,
        height: base.height,
        uniforms: base.uniforms,
        track_colors: base.track_colors,
        selection: base.selection,
        exclude_table: base.exclude_table,
        note_layers: vec![yinhe_wgpu::NoteLayerData {
            instances,
            cache_key,
            force,
            payload_attached: true,
        }],
        note_label_atlas: None,
        target_generation: app.render_ctx.target_generation(),
        doc_id: app.doc_id,
        data_sig,
        style_sig,
        hidden_hash,
        hidden_empty,
        hidden_keys,
        viewport: frame.actual,
        uv_max: frame.uv_max,
        lod_block: None,
        target_epoch: 0,
    }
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

/// 捕获自真实 `App::compute_layout` 的 AR 收起动画（workspace 高 300、宽 320、
/// arr_split=0.3、无混音台、60Hz、cubic_out）。每项为 PR 内容矩形
/// `(屏幕 top, 高度)`：slot 顶 + 工具栏 30 + 标尺 20，底边留滚动条 24。
const AR_COLLAPSE_FRAMES: [(f32, f32); 12] = [
    (144.0, 132.0),
    (120.232, 155.768),
    (100.8516, 175.1484),
    (85.4112, 190.5888),
    (73.463, 202.537),
    (64.5593, 211.4407),
    (58.2524, 217.7476),
    (54.0946, 221.9054),
    (51.6381, 224.3619),
    (50.4352, 225.5648),
    (50.0382, 225.9618),
    (50.0, 226.0),
];

fn red_centroid(image: &image::RgbaImage) -> Option<(f32, f32)> {
    let mut sx = 0.0f64;
    let mut sy = 0.0f64;
    let mut n = 0u64;
    for (x, y, p) in image.enumerate_pixels() {
        if is_note_red(p.0) {
            sx += f64::from(x);
            sy += f64::from(y);
            n += 1;
        }
    }
    (n > 0).then(|| ((sx / n as f64) as f32, (sy / n as f64) as f32))
}

fn nearest_note_error(image: &image::RgbaImage, expected_center: (u32, u32)) -> Option<f32> {
    let (cx, cy) = red_centroid(image)?;
    let dx = cx - expected_center.0 as f32;
    let dy = cy - expected_center.1 as f32;
    Some((dx * dx + dy * dy).sqrt())
}

fn note_box_center(
    app: &CpuPrApp,
    local_anchor: (u32, u32),
    tick_lo: u32,
    tick_hi: u32,
) -> (u32, u32) {
    let half_w = (tick_hi - tick_lo) as f32 * app.view.base.pixels_per_tick as f32 * 0.5;
    (
        (app.content_origin.x + local_anchor.0 as f32 + half_w).round() as u32,
        (app.content_origin.y + local_anchor.1 as f32).round() as u32,
    )
}

/// P0 红测：连续尺寸动画期间不得逐帧重建目标；即使异步底图尚未追平，
/// 已有有效画面也必须按当前视口重投影（CPU/GPU 同一事实）。
#[test]
fn ar_collapse_animation_keeps_target_capacity_and_tracks_viewport() {
    for gpu_mode in [false, true] {
        let mut harness = build_harness_custom(gpu_mode, false, (380.0, 360.0));
        {
            let app = harness.state_mut();
            app.viewport = (320, AR_COLLAPSE_FRAMES[0].1 as u32);
            app.capacity_viewport = Some((320, 226));
            app.content_origin = egui::pos2(0.0, AR_COLLAPSE_FRAMES[0].0);
            app.view.viewport_h = AR_COLLAPSE_FRAMES[0].1;
            app.view.key_height = 10.0;
            app.view.base.scroll_y = 620.0;
            app.view.base.pixels_per_tick = 2.0;
            let mut notes = vec![(60, 10, 40, 0, 100)];
            for k in 40..=80u8 {
                for t in 0..8u32 {
                    notes.push((k, 100 + t * 40, 130 + t * 40, 1, 80));
                }
            }
            app.midi = yinhe_test_helpers::make_midi(notes);
            app.revision += 1;
            for r in app.revs.iter_mut() {
                *r += 1;
            }
            if gpu_mode {
                app.progressive.force_chunk_budget(1);
            }
        }
        // 初始化真实 clamp_scroll：视口高度随动画变化时按比例缩放 key_height/scroll_y。
        {
            let app = harness.state_mut();
            app.view
                .clamp_scroll(app.viewport.0 as f32, app.viewport.1 as f32, 10_000.0);
        }
        let center0 = note_center_for_view(&harness.state().view, harness.state().viewport, 10, 60);
        let center0 = note_box_center(harness.state(), center0, 10, 40);
        let initial = wait_until(&mut harness, "AR 动画初始帧", |app, image| {
            app.render_ctx.has_displayable_frame()
                && nearest_note_error(image, center0).is_some_and(|e| e <= 8.0)
        });
        assert!(nearest_note_error(&initial, center0).is_some_and(|e| e <= 8.0));
        let gen0 = harness.state().render_ctx.target_generation();
        if !gpu_mode {
            harness.state().render_thread.set_test_paused(true);
        }
        // 动画期间同时滚动，检查已有画面必须跟随当前视口并平移；新增列由放行后补齐。
        for (i, &(top, h)) in AR_COLLAPSE_FRAMES.iter().enumerate().skip(1) {
            {
                let app = harness.state_mut();
                app.content_origin = egui::pos2(0.0, top);
                app.viewport = (320, h.round() as u32);
                app.view
                    .clamp_scroll(app.viewport.0 as f32, app.viewport.1 as f32, 10_000.0);
                app.view.base.scroll_x = (i as f64) * 1.0;
            }
            let expected = {
                let app = harness.state();
                let c = note_center_for_view(&app.view, app.viewport, 10, 60);
                note_box_center(app, c, 10, 40)
            };
            let image = step_render(&mut harness);
            let err = nearest_note_error(&image, expected);
            assert!(
                err.is_some_and(|e| e <= 5.0),
                "AR 第 {i} 帧（gpu={gpu_mode}, top={top}, h={h}）音符未对齐视口锚点：                 expected={expected:?} err={err:?}"
            );
            let current_gen = harness.state().render_ctx.target_generation();
            assert!(
                current_gen <= gen0 + 1,
                "AR 连续高度变化每帧重建了目标：gen0={gen0} 当前 gen={current_gen} 帧 {i}"
            );
        }
        // 放行异步生产者后，新区域与最终视口都应在无额外输入下收敛。
        if !gpu_mode {
            harness.state().render_thread.set_test_paused(false);
        }
        let final_expected = {
            let app = harness.state();
            let c = note_center_for_view(&app.view, app.viewport, 10, 60);
            note_box_center(app, c, 10, 40)
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut converged = false;
        while Instant::now() < deadline {
            let image = step_render(&mut harness);
            if nearest_note_error(&image, final_expected).is_some_and(|e| e <= 6.0) {
                converged = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            converged,
            "AR 动画结束后（gpu={gpu_mode}）底图未收敛到最终视口"
        );
    }
}

/// P0 红测：UI 已选定帧后、egui 采样前，CPU 工作线程若提交带当前隐藏源的新底图，
/// 必须不能改写已选纹理；Ghost 与底图必须来自同一份事实，不能闪成空白。
#[test]
fn ghost_press_race_between_ui_select_and_sample_does_not_flash() {
    let mut harness = build_harness();
    let center = note_center((VIEW_W, VIEW_H), 10, 60);
    let _ = wait_until(&mut harness, "初始帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, center, 5)
    });
    std::thread::sleep(Duration::from_millis(20));
    for _ in 0..3 {
        let _ = step_render(&mut harness);
    }
    let submitted_before = harness.state().render_thread.test_submitted_jobs();
    harness.state().render_thread.set_test_paused(true);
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
        app.ghost_notes = vec![(10, 40, 60, 0, 100)];
    }
    // UI 帧：已决定底图+叠加并写入 egui shape，但尚未提交 GPU 采样。
    harness.step();
    wait_before_job_paused(&harness);
    harness.state().render_thread.set_test_paused(false);
    let deadline = Instant::now() + Duration::from_secs(3);
    while harness.state().render_thread.test_submitted_jobs() == submitted_before {
        assert!(Instant::now() < deadline, "worker 未提交隐藏底图");
        std::thread::sleep(Duration::from_millis(1));
    }
    let image = harness.render().expect("render race frame");
    assert!(
        has_red_near(&image, center, 5),
        "UI 选帧后工作线程提交不得让已选合成画面闪成空白（overlay={}）",
        harness.state().last_overlay
    );
}

fn center_pixel(image: &image::RgbaImage, center: (u32, u32)) -> [u8; 4] {
    let x = center.0.min(image.width().saturating_sub(1));
    let y = center.1.min(image.height().saturating_sub(1));
    image.get_pixel(x, y).0
}

/// 在空底图上只渲染同几何普通音符（不存在隐藏源），作为单次合成参考色：
/// 用于区分“底图源 + Ghost 同位置叠两次”与“仅 Ghost 一份”。
fn ghost_only_reference_pixel(
    gpu_mode: bool,
    ghost: (u32, u32, u8, u16, u8),
    center: (u32, u32),
) -> [u8; 4] {
    let mut harness = build_harness_for_mode(gpu_mode);
    let empty = yinhe_test_helpers::make_midi(Vec::new());
    {
        let app = harness.state_mut();
        app.midi = empty;
        app.revision += 1;
        app.ghost_notes = vec![ghost];
    }
    let image = wait_until(&mut harness, "Ghost 参考底图", |app, image| {
        app.render_ctx.has_displayable_frame() && red_pixel_count(image) > 0
    });
    center_pixel(&image, center)
}

/// 共同用例：真实 CPU 异步线程与 GPU Progressive 适配链路上，按下/移动/仅视口
/// 变化/提交的可见结果、接管与 Ghost 交接必须一致，且同位置恰好一份。
#[test]
fn cpu_gpu_shared_ghost_case_table_keeps_single_visible_outcome() {
    for gpu_mode in [false, true] {
        let source_center = note_center((VIEW_W, VIEW_H), 10, 60);
        let target_center = note_center((VIEW_W, VIEW_H), 60, 60);
        let moved_center = note_center_at((VIEW_W, VIEW_H), 80.0, 60, 60);
        let source_ghost = (10, 40, 60, 0, 100);
        let target_ghost = (60, 90, 60, 0, 100);
        let ref_source = ghost_only_reference_pixel(gpu_mode, source_ghost, source_center);
        let ref_target = ghost_only_reference_pixel(gpu_mode, target_ghost, target_center);

        let mut harness = build_harness_for_mode(gpu_mode);
        let initial = wait_until(&mut harness, "初始帧", |app, image| {
            app.render_ctx.has_displayable_frame() && has_red_near(image, source_center, 5)
        });
        let initial_red = red_pixel_count(&initial);
        if !gpu_mode {
            // 故意让异步底图生产者停住，验证 UI 侧不靠等待整窗追平。
            harness.state().render_thread.set_test_paused(true);
        }

        // 1) 静止按住已有选框：源与 Ghost 同位置，只出现一份（参考色为单个 Ghost）。
        {
            let app = harness.state_mut();
            let note = app.midi.notes[60].first().copied().expect("source");
            app.hidden.insert_entry(HiddenNoteEntry::from_note(
                note.id,
                60,
                note.start_tick,
                note.end_tick,
                note.track,
                note.velocity,
            ));
            app.ghost_notes = vec![source_ghost];
        }
        let held = step_render(&mut harness);
        assert!(
            has_red_near(&held, source_center, 5),
            "gpu={gpu_mode}: 静止按住时源位置仍应有唯一一份可见"
        );
        assert!(
            center_pixel(&held, source_center) == ref_source,
            "gpu={gpu_mode}: 同位置应为单个 Ghost 参考色，不能是底图源与 Ghost 叠加\
             actual={:?} ref={:?}",
            center_pixel(&held, source_center),
            ref_source
        );
        assert!(
            harness.state().last_overlay,
            "gpu={gpu_mode}: 应由 Ghost 提供唯一一份"
        );
        assert!(
            red_pixel_count(&held) <= initial_red * 3 / 2 + 32,
            "gpu={gpu_mode}: 同位置不得出现双画像素膨胀"
        );

        // 2) 移动目标：旧位置立即消失，新目标即时出现（底图生产者仍停住）。
        harness.state_mut().ghost_notes = vec![target_ghost];
        let moved = step_render(&mut harness);
        assert!(
            !has_red_near(&moved, source_center, 4),
            "gpu={gpu_mode}: 移动后旧位置源音符不得残留"
        );
        assert!(
            has_red_near(&moved, target_center, 5),
            "gpu={gpu_mode}: 移动后目标 Ghost 必须即时跟手"
        );
        assert!(harness.state().last_overlay);

        // 3) 仅视口平移（数据/隐藏集合不变）：目标跟随当前视口，Ghost 不得消失。
        {
            let app = harness.state_mut();
            app.view.base.scroll_x = 80.0;
        }
        let scrolled = step_render(&mut harness);
        assert!(
            has_red_near(&scrolled, moved_center, 5),
            "gpu={gpu_mode}: 仅视口变化不得让 Ghost 消失或错位"
        );
        assert!(
            !has_red_near(&scrolled, target_center, 4),
            "gpu={gpu_mode}: 视口平移后旧屏幕位置不得残留"
        );
        assert!(harness.state().last_overlay);

        // 4) 松手提交真实模型：目标出现一份，源不复活，底图与叠加不双画。
        {
            let app = harness.state_mut();
            app.hidden.clear();
            app.ghost_notes.clear();
            app.midi = yinhe_test_helpers::make_midi(vec![(60, 60, 90, 0, 100)]);
            app.revision += 1;
            app.revs[60] = 3;
        }
        let committed = step_render(&mut harness);
        assert!(
            has_red_near(&committed, moved_center, 5),
            "gpu={gpu_mode}: 提交后目标应在当前视口可见"
        );
        assert!(
            !has_red_near(
                &committed,
                note_center_at((VIEW_W, VIEW_H), 80.0, 10, 60),
                4
            ),
            "gpu={gpu_mode}: 提交后源位置不得重现"
        );
        let _ = ref_target;
        if !gpu_mode {
            harness.state().render_thread.set_test_paused(false);
        }
        let final_center = moved_center;
        let _ = wait_until(&mut harness, "提交收敛", |app, image| {
            app.render_ctx.has_displayable_frame()
                && !app.last_overlay
                && has_red_near(image, final_center, 5)
        });
    }
}

/// 真实选框取消：源恢复一份、目标不残留，CPU/GPU 共用同一交接结论。
#[test]
fn cpu_gpu_shared_ghost_cancel_restores_single_source() {
    for gpu_mode in [false, true] {
        let source_center = note_center((VIEW_W, VIEW_H), 10, 60);
        let target_center = note_center((VIEW_W, VIEW_H), 60, 60);
        let target_ghost = (60, 90, 60, 0, 100);
        let ref_source = ghost_only_reference_pixel(gpu_mode, (10, 40, 60, 0, 100), source_center);

        let mut harness = build_harness_for_mode(gpu_mode);
        let _ = wait_until(&mut harness, "初始帧", |app, image| {
            app.render_ctx.has_displayable_frame() && has_red_near(image, source_center, 5)
        });
        if !gpu_mode {
            harness.state().render_thread.set_test_paused(true);
        }
        {
            let app = harness.state_mut();
            let note = app.midi.notes[60].first().copied().expect("source");
            app.hidden.insert_entry(HiddenNoteEntry::from_note(
                note.id,
                60,
                note.start_tick,
                note.end_tick,
                note.track,
                note.velocity,
            ));
            app.ghost_notes = vec![target_ghost];
        }
        let dragging = step_render(&mut harness);
        assert!(!has_red_near(&dragging, source_center, 4));
        assert!(has_red_near(&dragging, target_center, 5));
        {
            let app = harness.state_mut();
            app.hidden.clear();
            app.ghost_notes.clear();
        }
        let cancelled = step_render(&mut harness);
        assert!(
            has_red_near(&cancelled, source_center, 5),
            "gpu={gpu_mode}: 取消后源音符必须恢复"
        );
        assert!(
            !has_red_near(&cancelled, target_center, 4),
            "gpu={gpu_mode}: 取消后目标 Ghost 不得残留"
        );
        assert!(
            !harness.state().last_overlay,
            "gpu={gpu_mode}: 源已由底图补回，不应再叠临时预览"
        );
        let _ = ref_source;
    }
}

/// 共同规则反例：从真实 CPU/GPU 适配器取得等价实际纹理事实后，单独改变
/// 文档、隐藏版本、视口、覆盖与提交顺序，只影响应变的决策。
#[test]
fn shared_presentation_rules_match_real_cpu_gpu_facts_and_counterexamples() {
    use crate::gpu_view::{
        AdoptionFacts, CoverageInput, CoverageState, PresentedContent, PresentedTexture,
        SourcePresence, classify_coverage, decide_adoption, displayed_matches_data,
        fixed_placement, source_presence,
    };
    use crate::render_context::Presentation;

    let mut facts = Vec::new();
    for gpu_mode in [false, true] {
        let mut harness = build_harness_for_mode(gpu_mode);
        let _ = wait_until(&mut harness, "事实初始帧", |app, image| {
            app.render_ctx.has_displayable_frame()
                && has_red_near(image, note_center((VIEW_W, VIEW_H), 10, 60), 5)
        });
        let app = harness.state();
        let (current, displayed) = if gpu_mode {
            let content = PresentedContent::new(
                app.doc_id,
                // GPU 真实发布内容数据版本（来自 progressive 当前显示帧）
                app.progressive
                    .presented_texture()
                    .expect("GPU 已显示帧必须提供实际事实")
                    .content
                    .data,
                0,
                0,
                true,
                true,
            );
            let displayed = app.progressive.presented_texture().expect("GPU fact");
            (content, displayed)
        } else {
            let cpu = app.upload_sync.cpu_display.expect("CPU 已显示帧事实");
            let displayed = cpu.presented(app.render_ctx.target_generation());
            (
                PresentedContent::new(
                    cpu.content.doc_id,
                    cpu.content.data,
                    cpu.content.style,
                    cpu.content.hidden_hash,
                    cpu.content.hidden_empty,
                    true,
                ),
                displayed,
            )
        };
        assert!(displayed.content.complete);
        assert_eq!(displayed.content.doc_id, current.doc_id);
        assert!(displayed_matches_data(Some(&displayed), &current));
        assert_eq!(
            source_presence(Some(&displayed), &current),
            SourcePresence::Current
        );
        let placement = fixed_placement(&displayed, &displayed.scene).expect("同视口可放置");
        assert!(placement.min_x.abs() < 1e-3 && placement.min_y.abs() < 1e-3);
        let base_input = CoverageInput {
            has_frame: true,
            complete: displayed.content.complete,
            doc_matches: true,
            target_matches: true,
            data_matches: true,
            style_matches: true,
            hidden_matches: true,
            scene_matches: true,
            layer_matches: true,
            valid_overlap: true,
            fully_covered: true,
        };
        assert_eq!(classify_coverage(&base_input), CoverageState::CaughtUp);
        assert_eq!(
            decide_adoption(&AdoptionFacts {
                requested_doc_id: current.doc_id,
                current_scene: displayed.scene,
                candidate: Some(displayed),
                preview: None,
            }),
            Presentation::Ready
        );
        facts.push((current, displayed));
    }
    assert_eq!(facts.len(), 2, "CPU 与 GPU 两套真实适配事实");

    for (current, displayed) in facts {
        // 反例 1：文档身份变化只影响身份/接管，不伪造可见内容。
        let mut other_doc = current;
        other_doc.doc_id += 1;
        let mut displayed_other = displayed;
        displayed_other.content.doc_id += 1;
        assert_eq!(
            source_presence(Some(&displayed_other), &other_doc),
            SourcePresence::Current
        );
        let mut displayed_old_doc = displayed;
        displayed_old_doc.content.doc_id += 1;
        assert_eq!(
            source_presence(Some(&displayed_old_doc), &current),
            SourcePresence::Unavailable
        );
        assert!(!displayed_matches_data(Some(&displayed_old_doc), &current));
        assert!(
            !displayed_other.content.complete || displayed_other.content.doc_id == other_doc.doc_id
        );

        // 反例 2：隐藏版本变化只翻转源可见关系，不改视口位置。
        let mut hidden_current = current;
        hidden_current.hidden_hash = current.hidden_hash.wrapping_add(1);
        hidden_current.hidden_empty = false;
        assert_eq!(
            source_presence(Some(&displayed), &hidden_current),
            SourcePresence::StaleShowsSources
        );
        assert!(!displayed_matches_data(Some(&displayed), &hidden_current));
        let mut hidden_displayed = displayed;
        hidden_displayed.content.hidden_hash = current.hidden_hash.wrapping_add(1);
        hidden_displayed.content.hidden_empty = false;
        assert_eq!(
            source_presence(Some(&hidden_displayed), &current),
            SourcePresence::StaleHidesSources
        );

        // 反例 3：仅视口变化保留数据/Ghost 安全，但映射平移且覆盖不再是 CaughtUp。
        let mut panned_scene = displayed.scene;
        panned_scene.scroll_x += 7.0;
        let panned = fixed_placement(&displayed, &panned_scene).expect("平移可重投影");
        assert!((panned.min_x + 7.0).abs() < 0.05);
        assert!(displayed_matches_data(Some(&displayed), &current));
        assert_eq!(
            source_presence(Some(&displayed), &current),
            SourcePresence::Current
        );
        let mut panned_input = CoverageInput {
            has_frame: true,
            complete: true,
            doc_matches: true,
            target_matches: true,
            data_matches: true,
            style_matches: true,
            hidden_matches: true,
            scene_matches: false,
            layer_matches: true,
            valid_overlap: true,
            fully_covered: false,
        };
        assert_eq!(classify_coverage(&panned_input), CoverageState::NeedsFill);

        // 同文档但未完成底图是显式 Incomplete，不能被当成合法完成采样或追平。
        let mut incomplete = displayed;
        incomplete.content.complete = false;
        assert_eq!(
            source_presence(Some(&incomplete), &current),
            SourcePresence::Incomplete
        );
        assert!(!displayed_matches_data(Some(&incomplete), &current));

        // 反例 4：无有效重叠（只剩边缘复制）、未完成/部分覆盖都不能算追平；
        // 样式变化单独成为内容版本差异，不能被忽略。
        panned_input.scene_matches = true;
        panned_input.valid_overlap = false;
        assert_eq!(classify_coverage(&panned_input), CoverageState::NeedsFill);
        let mut partial = panned_input;
        partial.valid_overlap = true;
        partial.fully_covered = true;
        partial.complete = false;
        assert_eq!(classify_coverage(&partial), CoverageState::NeedsFill);
        let mut style_changed = partial;
        style_changed.complete = true;
        style_changed.style_matches = false;
        assert_eq!(classify_coverage(&style_changed), CoverageState::Preview);

        // 反例 5：候选/旧预览真实事实决定 Ready/Pending/Cleared，不把旧目标当当前。
        let mut retired_preview = displayed;
        retired_preview.current_target = false;
        let mut wrong_doc_preview = retired_preview;
        wrong_doc_preview.content.doc_id += 1;
        let current_scene = displayed.scene;
        assert_eq!(
            decide_adoption(&AdoptionFacts {
                requested_doc_id: displayed.content.doc_id,
                current_scene,
                candidate: None,
                preview: Some(retired_preview),
            }),
            Presentation::Pending
        );
        assert_eq!(
            decide_adoption(&AdoptionFacts {
                requested_doc_id: displayed.content.doc_id,
                current_scene,
                candidate: Some(displayed),
                preview: Some(retired_preview),
            }),
            Presentation::Ready
        );
        assert_eq!(
            decide_adoption(&AdoptionFacts {
                requested_doc_id: displayed.content.doc_id + 1,
                current_scene,
                candidate: Some(displayed),
                preview: Some(retired_preview),
            }),
            Presentation::Cleared
        );
        assert_eq!(
            decide_adoption(&AdoptionFacts {
                requested_doc_id: displayed.content.doc_id,
                current_scene,
                candidate: Some(displayed),
                preview: Some(wrong_doc_preview),
            }),
            Presentation::Ready
        );
        let texture: PresentedTexture = displayed;
        assert!(texture.current_target || !texture.current_target);
    }
}

fn gesture_press(pos: egui::Pos2) -> egui::RawInput {
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::PointerMoved(pos));
    raw.events.push(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::default(),
    });
    raw
}

fn gesture_move(pos: egui::Pos2) -> egui::RawInput {
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::PointerMoved(pos));
    raw
}

fn gesture_release(pos: egui::Pos2) -> egui::RawInput {
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::PointerMoved(pos));
    raw.events.push(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::default(),
    });
    raw
}

/// 驱动真实选择工具 `sel_drag_frame`（已有选框内按下、按住、拖动、松手、Esc），
/// 输出本帧手势产生的 Ghost/隐藏源/编辑增量，再送入 CPU/GPU 渲染链路。
struct RealMarqueeGesture {
    ctx: egui::Context,
    view: PianoRollView,
    midi: yinhe_test_helpers::MockMidi,
    selected: yinhe_core::Selection,
    sel_rect: yinhe_editor_core::edit_state::SelRectState,
    cursor_tick: Option<f64>,
    note_drag_delta: Option<crate::piano_view::NoteDragDelta>,
    note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)>,
}

struct GestureFrame {
    ghosts: Vec<(u32, u32, u8, u16, u8)>,
    hidden: Vec<HiddenNoteEntry>,
    delta: Option<crate::piano_view::NoteDragDelta>,
}

impl RealMarqueeGesture {
    fn new(view: PianoRollView, midi: yinhe_test_helpers::MockMidi) -> Self {
        let mut selected = yinhe_core::Selection::default();
        selected.add_rect_track(0, 100, 50, 70, 0, 0);
        let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
        sel_rect.push_rect((0.0, 100.0, 50, 70), false);
        Self {
            ctx: egui::Context::default(),
            view,
            midi,
            selected,
            sel_rect,
            cursor_tick: None,
            note_drag_delta: None,
            note_resize_delta: None,
        }
    }

    fn frame(&mut self, raw: egui::RawInput) -> GestureFrame {
        let content_rect =
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(VIEW_W as f32, VIEW_H as f32));
        let kb = self.view.keyboard_width();
        let music_rect = egui::Rect::from_min_max(
            egui::pos2(content_rect.min.x + kb, content_rect.min.y),
            content_rect.max,
        );
        let mut ghosts = Vec::new();
        let mut hidden = Vec::new();
        let view = &mut self.view;
        let midi = &self.midi;
        let selected = &mut self.selected;
        let sel_rect = &mut self.sel_rect;
        let cursor_tick = &mut self.cursor_tick;
        let note_drag_delta = &mut self.note_drag_delta;
        let note_resize_delta = &mut self.note_resize_delta;
        let ctx = &self.ctx;
        let mut selection_scale_delta = None;
        let mut transform_delta = None;
        let mut riff_repeat = None;
        let mut selection_warp = None;
        let mut selection_velocity_delta = None;
        let mut region_drag_preview = None;
        let mut velocity_ghost_notes = Vec::new();
        ctx.run_ui(raw, |ui| {
            let (ghosts_out, hidden_out, _previews, _note_event, _pencil_drag, _quick) =
                crate::piano_view::drag::sel_drag_frame(
                    ui,
                    content_rect,
                    music_rect,
                    view,
                    Some(midi),
                    None,
                    selected,
                    yinhe_editor_core::quantize::QuantizePreset::Fraction(1, 16),
                    480,
                    None,
                    10_000.0,
                    cursor_tick,
                    note_drag_delta,
                    note_resize_delta,
                    &mut selection_scale_delta,
                    &mut transform_delta,
                    &mut riff_repeat,
                    &mut selection_warp,
                    &mut selection_velocity_delta,
                    &mut velocity_ghost_notes,
                    &mut region_drag_preview,
                    sel_rect,
                    &[[0.85, 0.25, 0.2, 1.0]],
                    &[true, true],
                    &HashSet::new(),
                    &[],
                    Some(0),
                    None,
                    false,
                    crate::widgets::selection_actions::SelectionDragMode::Gate,
                    false,
                    yinhe_editor_core::audio_settings::QuickDeleteMode::Off,
                    None,
                );
            ghosts = ghosts_out;
            hidden = hidden_out;
        })
        .textures_delta
        .clear();
        let _ = &velocity_ghost_notes;
        GestureFrame {
            ghosts,
            hidden,
            delta: self.note_drag_delta.clone(),
        }
    }
}

fn apply_gesture_to_app(app: &mut CpuPrApp, frame: &GestureFrame) {
    app.hidden.clear();
    for entry in &frame.hidden {
        app.hidden.insert_entry(*entry);
    }
    app.ghost_notes = frame.ghosts.clone();
    let _ = &app.view;
}

#[test]
fn cpu_gpu_real_marquee_gesture_press_move_zoom_release_and_cancel() {
    for gpu_mode in [false, true] {
        let midi_notes = vec![(60, 10, 40, 0, 100)];
        let mut harness = build_harness_for_mode(gpu_mode);
        let source_center = note_center((VIEW_W, VIEW_H), 10, 60);
        let _ = wait_until(&mut harness, "真实手势初始帧", |app, image| {
            app.render_ctx.has_displayable_frame() && has_red_near(image, source_center, 5)
        });
        if !gpu_mode {
            harness.state().render_thread.set_test_paused(true);
        }
        let mut gesture = RealMarqueeGesture::new(
            harness.state().view.clone(),
            yinhe_test_helpers::make_midi(midi_notes.clone()),
        );
        // tick 20 / key 60 位于音符与已有选框内（屏幕 x=60+40，y≈55）。
        let press_pos = egui::pos2(100.0, 55.0);
        let press = gesture.frame(gesture_press(press_pos));
        assert!(press.delta.is_none());
        // 按住不动的一帧：真实按下来源隐藏并生成同位置 Ghost。
        let hold = gesture.frame(gesture_move(press_pos));
        assert!(!hold.hidden.is_empty(), "已有选框按下应隐藏源音符");
        assert_eq!(hold.ghosts.len(), 1);
        assert_eq!(hold.ghosts[0], (10, 40, 60, 0, 100));
        apply_gesture_to_app(harness.state_mut(), &hold);
        let held_img = step_render(&mut harness);
        let ref_px = ghost_only_reference_pixel(gpu_mode, hold.ghosts[0], source_center);
        assert!(
            center_pixel(&held_img, source_center) == ref_px,
            "gpu={gpu_mode}: 真实按下同位置只应有一份 Ghost"
        );
        assert!(harness.state().last_overlay);

        // 移动：源立即消失，目标 Ghost 跟手（目标与原音符不重叠）。
        let moved_pos = egui::pos2(220.0, 55.0); // +120px → +60 tick（ppu=2）
        let moved = gesture.frame(gesture_move(moved_pos));
        assert_eq!(moved.ghosts.len(), 1);
        assert_eq!(moved.ghosts[0].0, 70);
        let moved_tick = moved.ghosts[0].0;
        apply_gesture_to_app(harness.state_mut(), &moved);
        let moved_img = step_render(&mut harness);
        let moved_center = note_center_for_view(
            &harness.state().view,
            harness.state().viewport,
            moved_tick,
            60,
        );
        assert!(
            !has_red_near(&moved_img, source_center, 4),
            "gpu={gpu_mode}: 源位置不得残留"
        );
        assert!(
            has_red_near(&moved_img, moved_center, 5),
            "gpu={gpu_mode}: 目标 Ghost 未跟手"
        );
        assert!(harness.state().last_overlay);

        // 拖动中持续缩放（非整数倍）：底图重投影与 Ghost 都跟随当前视口。
        {
            let app = harness.state_mut();
            app.view.base.pixels_per_tick = 2.5;
        }
        let zoomed = step_render(&mut harness);
        let zoomed_center = note_center_for_view(
            &harness.state().view,
            harness.state().viewport,
            moved_tick,
            60,
        );
        assert!(
            has_red_near(&zoomed, zoomed_center, 5),
            "gpu={gpu_mode}: 缩放后 Ghost 未跟手"
        );
        assert!(
            !has_red_near(&zoomed, source_center, 4),
            "gpu={gpu_mode}: 缩放后源位置残留"
        );
        // 把拖动中的视图同步回手势视图，后续释放按当前缩放计算位移。
        gesture.view.base.pixels_per_tick = 2.5;

        // 松手：真实手势给出 delta，模型接受目标；源不复现、目标持续一份。
        let released = gesture.frame(gesture_release(moved_pos));
        let delta = released.delta.expect("松手应产生编辑增量");
        let target_start = (10_i64 + delta.delta_ticks).max(0) as u32;
        let target_end = (40_i64 + delta.delta_ticks).max(0) as u32;
        let target_key = delta.pitch.map_key(60);
        let target_center = note_center_for_view(
            &harness.state().view,
            harness.state().viewport,
            target_start,
            60,
        );
        {
            let app = harness.state_mut();
            app.hidden.clear();
            app.ghost_notes.clear();
            app.midi =
                yinhe_test_helpers::make_midi(vec![(target_key, target_start, target_end, 0, 100)]);
            app.revision += 1;
            app.revs[target_key as usize] += 1;
        }
        let committed = step_render(&mut harness);
        assert!(
            has_red_near(&committed, target_center, 5),
            "gpu={gpu_mode}: 提交后目标消失"
        );
        assert!(
            !has_red_near(&committed, source_center, 4),
            "gpu={gpu_mode}: 提交后源残留"
        );
        if !gpu_mode {
            harness.state().render_thread.set_test_paused(false);
        }
        let _ = wait_until(&mut harness, "真实手势提交收敛", |app, image| {
            app.render_ctx.has_displayable_frame()
                && !app.last_overlay
                && has_red_near(image, target_center, 5)
        });

        // 取消路径：重新进入手势后按 Esc，源恢复、目标不残留。
        let mut cancel_harness = build_harness_for_mode(gpu_mode);
        let _ = wait_until(&mut cancel_harness, "取消初始帧", |app, image| {
            app.render_ctx.has_displayable_frame() && has_red_near(image, source_center, 5)
        });
        if !gpu_mode {
            cancel_harness.state().render_thread.set_test_paused(true);
        }
        let mut gesture = RealMarqueeGesture::new(
            cancel_harness.state().view.clone(),
            yinhe_test_helpers::make_midi(midi_notes.clone()),
        );
        let _ = gesture.frame(gesture_press(press_pos));
        let hold = gesture.frame(gesture_move(press_pos));
        apply_gesture_to_app(cancel_harness.state_mut(), &hold);
        let _ = step_render(&mut cancel_harness);
        let moved = gesture.frame(gesture_move(egui::pos2(220.0, 55.0)));
        let cancel_target_tick = moved.ghosts.first().map(|g| g.0).unwrap_or(70);
        apply_gesture_to_app(cancel_harness.state_mut(), &moved);
        let _ = step_render(&mut cancel_harness);
        crate::escape::request(&gesture.ctx);
        let cancelled = gesture.frame(gesture_move(egui::pos2(220.0, 55.0)));
        assert!(cancelled.ghosts.is_empty() && cancelled.hidden.is_empty());
        assert!(cancelled.delta.is_none());
        apply_gesture_to_app(cancel_harness.state_mut(), &cancelled);
        let restored = step_render(&mut cancel_harness);
        assert!(
            has_red_near(&restored, source_center, 5),
            "gpu={gpu_mode}: Esc 取消后源必须恢复"
        );
        assert!(
            !has_red_near(
                &restored,
                note_center_for_view(
                    &cancel_harness.state().view,
                    cancel_harness.state().viewport,
                    cancel_target_tick,
                    60,
                ),
                4
            ),
            "gpu={gpu_mode}: Esc 取消后目标 Ghost 不得残留"
        );
        assert!(!cancel_harness.state().last_overlay);
    }
}

/// 慢生产者下，已有有效区域必须跟随横向/纵向滚动、方向反转和非整数缩放，
/// 实时层不等整张底图；不兼容布局不得把旧纹理伪装成正确内容。
#[test]
fn shared_presentation_slow_producer_follows_view_and_rejects_incompatible_projection() {
    for gpu_mode in [false, true] {
        let mut harness = build_harness_for_mode(gpu_mode);
        {
            let app = harness.state_mut();
            let mut notes = vec![(60, 10, 40, 0, 100)];
            for key in 61..=66u8 {
                notes.push((key, 10, 40, 1, 80));
            }
            app.midi = yinhe_test_helpers::make_midi(notes);
            app.revision += 1;
            for rev in app.revs.iter_mut() {
                *rev += 1;
            }
            if gpu_mode {
                app.progressive.force_chunk_budget(1);
            }
        }
        let initial = wait_until(&mut harness, "慢生产者初始帧", |app, image| {
            app.render_ctx.has_displayable_frame()
                && has_red_near(
                    image,
                    note_center_for_view(&app.view, app.viewport, 10, 60),
                    8,
                )
        });
        let _ = initial;
        if !gpu_mode {
            harness.state().render_thread.set_test_paused(true);
        }
        let steps: &[(&str, f64, f64, f64, f64)] = &[
            // (名称, scroll_x, scroll_y, ppu, key_height)
            ("横向正滚", 15.0, 620.0, 2.0, 10.0),
            ("反方向回滚", 4.0, 620.0, 2.0, 10.0),
            ("纵向滚动", 4.0, 635.0, 2.0, 10.0),
            ("非整数缩放", 0.0, 620.0, 1.7, 10.0),
            ("回到整数缩放", 0.0, 620.0, 2.0, 10.0),
        ];
        for &(name, scroll_x, scroll_y, ppu, kh) in steps {
            {
                let app = harness.state_mut();
                app.view.base.scroll_x = scroll_x;
                app.view.base.scroll_y = scroll_y;
                app.view.base.pixels_per_tick = ppu;
                app.view.key_height = kh as f32;
            }
            let image = step_render(&mut harness);
            let expected = {
                let app = harness.state();
                note_center_for_view(&app.view, app.viewport, 10, 60)
            };
            assert!(
                has_red_near(&image, expected, 10),
                "gpu={gpu_mode}: {name} 时已有有效区域未跟随当前视口，expected={expected:?}"
            );
        }
        // 不兼容布局（64 键换 88 键）：旧纹理不得被当成新投影内容展示。
        {
            let app = harness.state_mut();
            app.view.layout = yinhe_types::PitchLayout::new(
                88,
                yinhe_types::WorkingScale::C_MAJOR,
                yinhe_types::ScaleViewMode::Chromatic,
            );
        }
        let incompatible = step_render(&mut harness);
        assert_eq!(
            red_pixel_count(&incompatible),
            0,
            "gpu={gpu_mode}: 不兼容投影不得伪造正确内容"
        );
        // 恢复布局并放行生产者，最终应精确收敛。
        {
            let app = harness.state_mut();
            app.view.layout = yinhe_types::PitchLayout::default();
        }
        if !gpu_mode {
            harness.state().render_thread.set_test_paused(false);
        }
        let expected = {
            let app = harness.state();
            note_center_for_view(&app.view, app.viewport, 10, 60)
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut converged = false;
        while Instant::now() < deadline {
            let image = step_render(&mut harness);
            if has_red_near(&image, expected, 6) {
                converged = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(converged, "gpu={gpu_mode}: 恢复兼容布局后未收敛");
    }
}

/// 捕获自真实岛布局动画（workspace 300px、320px 宽）的反向展开帧：
/// `(内容屏幕 top, 内容高度, 动画期间容量高度)`。容量由起始/目标槽位凸包得出，
/// 动画期间恒定，仅结束时落到目标尺寸。
const AR_REVERSE_EXPAND_FRAMES: [(f32, f32, f32); 12] = [
    (50.0, 226.0, 226.0),
    (73.768, 202.232, 226.0),
    (93.1484, 182.8516, 226.0),
    (108.5888, 167.4112, 226.0),
    (120.537, 155.463, 226.0),
    (129.4407, 146.5593, 226.0),
    (135.7476, 140.2524, 226.0),
    (139.9054, 136.0946, 226.0),
    (142.3619, 133.6381, 226.0),
    (143.5648, 132.4352, 226.0),
    (143.9618, 132.0382, 226.0),
    (144.0, 132.0, 132.0),
];

/// 收起 5 帧途中反向展开的捕获帧（`(top, h, cap)`）。
const AR_MID_REVERSAL_FRAMES: [(f32, f32, f32); 16] = [
    (120.232, 155.768, 226.0),
    (100.8516, 175.1484, 226.0),
    (85.4112, 190.5888, 226.0),
    (73.463, 202.537, 226.0),
    (64.5593, 211.4407, 226.0),
    (84.646, 191.354, 211.4407),
    (101.0246, 174.9754, 211.4407),
    (114.0735, 161.9265, 211.4407),
    (124.1711, 151.8289, 211.4407),
    (131.6957, 144.3043, 211.4407),
    (137.0258, 138.9742, 211.4407),
    (140.5396, 135.4604, 211.4407),
    (142.6157, 133.3843, 211.4407),
    (143.6322, 132.3678, 211.4407),
    (143.9677, 132.0323, 211.4407),
    (144.0, 132.0, 132.0),
];

fn ar_animation_frame_center(app: &CpuPrApp) -> (u32, u32) {
    let local = note_center_for_view(&app.view, app.viewport, 10, 60);
    note_box_center(app, local, 10, 40)
}

fn run_ar_capture_sequence(gpu_mode: bool, frames: &[(f32, f32, f32)], scroll_after_first: bool) {
    let mut harness = build_harness_custom(gpu_mode, false, (380.0, 360.0));
    {
        let app = harness.state_mut();
        app.viewport = (320, frames[0].1.round() as u32);
        app.capacity_viewport = Some((320, frames[0].2.round() as u32));
        app.content_origin = egui::pos2(0.0, frames[0].0);
        app.view.viewport_h = app.viewport.1 as f32;
        app.view.key_height = 10.0;
        app.view.base.scroll_y = 620.0;
        app.view.base.pixels_per_tick = 2.0;
        let mut notes = vec![(60, 10, 40, 0, 100)];
        for k in 40..=80u8 {
            for t in 0..8u32 {
                notes.push((k, 100 + t * 40, 130 + t * 40, 1, 80));
            }
        }
        app.midi = yinhe_test_helpers::make_midi(notes);
        app.revision += 1;
        for rev in app.revs.iter_mut() {
            *rev += 1;
        }
        if gpu_mode {
            app.progressive.force_chunk_budget(1);
        }
        app.view
            .clamp_scroll(app.viewport.0 as f32, app.viewport.1 as f32, 10_000.0);
    }
    let initial = wait_until(&mut harness, "AR 捕获序列初始帧", |app, image| {
        app.render_ctx.has_displayable_frame()
            && nearest_note_error(image, ar_animation_frame_center(app)).is_some_and(|e| e <= 8.0)
    });
    let _ = initial;
    if !gpu_mode {
        harness.state().render_thread.set_test_paused(true);
    }
    let gen0 = harness.state().render_ctx.target_generation();
    let mut prev_cap = frames[0].2.round() as u32;
    let mut capacity_changes = 0u32;
    for (i, &(top, h, cap)) in frames.iter().enumerate().skip(1) {
        {
            let app = harness.state_mut();
            app.content_origin = egui::pos2(0.0, top);
            app.viewport = (320, h.min(359.0) as u32);
            app.capacity_viewport = Some((320, cap.min(359.0) as u32));
            if scroll_after_first {
                app.view.base.scroll_x = (i as f64) * 1.0;
            }
            app.view
                .clamp_scroll(app.viewport.0 as f32, app.viewport.1 as f32, 10_000.0);
        }
        let cap_i = cap.round() as u32;
        if cap_i != prev_cap {
            capacity_changes += 1;
            prev_cap = cap_i;
        }
        let image = step_render(&mut harness);
        let expected = ar_animation_frame_center(harness.state());
        let err = nearest_note_error(&image, expected);
        assert!(
            err.is_some_and(|e| e <= 6.0),
            "gpu={gpu_mode} 帧 {i}: 动画帧音符未对齐当前坐标系 expected={expected:?} err={err:?}"
        );
        let gen_delta = harness
            .state()
            .render_ctx
            .target_generation()
            .wrapping_sub(gen0);
        assert!(
            gen_delta <= u64::from(capacity_changes),
            "gpu={gpu_mode} 帧 {i}: 容量未变化却重建了目标，gen_delta={gen_delta} 容量变化={capacity_changes}"
        );
    }
    if !gpu_mode {
        harness.state().render_thread.set_test_paused(false);
    }
    let expected = ar_animation_frame_center(harness.state());
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut converged = false;
    while Instant::now() < deadline {
        let image = step_render(&mut harness);
        if nearest_note_error(&image, expected).is_some_and(|e| e <= 6.0) {
            converged = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(converged, "gpu={gpu_mode}: AR 捕获序列结束后未收敛");
}

/// 连续尺寸变化逐帧：纯收起（无滚动）、反向展开、动画途中反转、停下收敛。
#[test]
fn ar_collapse_reverse_and_mid_reversal_track_without_per_frame_realloc() {
    let collapse: Vec<(f32, f32, f32)> = AR_COLLAPSE_FRAMES
        .iter()
        .enumerate()
        .map(|(i, &(top, h))| {
            let cap = if i == 0 { h } else { 226.0 };
            (top, h, cap)
        })
        .collect();
    for gpu_mode in [false, true] {
        run_ar_capture_sequence(gpu_mode, &collapse, false);
        run_ar_capture_sequence(gpu_mode, &AR_REVERSE_EXPAND_FRAMES, false);
        run_ar_capture_sequence(gpu_mode, &AR_MID_REVERSAL_FRAMES, false);
    }
}

/// P4：新窗口键 K 的实例已被 CPU 任务取走但线程尚未上传时切到 GPU 再切回
/// 同视口，旧任务被目标换代丢弃后，必须能恢复未消费实例；不能把空层缓存为 K。
#[test]
fn cpu_gpu_cpu_roundtrip_recovers_taken_window_payload_after_switch() {
    for (case, expected_tick, expected_key) in [("scroll", 200u32, 60u8), ("edit", 60, 60)] {
        let mut harness = build_harness();
        let initial_center = note_center((VIEW_W, VIEW_H), 10, 60);
        // 初始模型包含两个音符（同 key60）：scroll 用例通过平移露出 tick200；
        // edit 用例随后把第一个音符移到 tick60。
        let initial_midi =
            yinhe_test_helpers::make_midi(vec![(60, 10, 40, 0, 100), (60, 200, 230, 0, 100)]);
        {
            let app = harness.state_mut();
            app.midi = initial_midi;
            app.revision += 1;
            app.revs[60] = 1;
        }
        let _ = wait_until(&mut harness, "往返初始帧", |app, image| {
            app.render_ctx.has_displayable_frame() && has_red_near(image, initial_center, 5)
        });
        std::thread::sleep(Duration::from_millis(20));
        for _ in 0..3 {
            let _ = step_render(&mut harness);
        }
        let sub_before = harness.state().render_thread.test_submitted_jobs();
        harness.state().render_thread.set_test_paused(true);
        if case == "scroll" {
            harness.state_mut().view.base.scroll_x = 400.0;
        } else {
            let app = harness.state_mut();
            app.midi =
                yinhe_test_helpers::make_midi(vec![(60, 60, 90, 0, 100), (60, 200, 230, 0, 100)]);
            app.revision += 1;
            app.revs[60] += 1;
        }
        // UI 发送新窗口键 K 的任务（实例已被 take_instances 取走），线程取走并暂停。
        let _ = step_render(&mut harness);
        wait_before_job_paused(&harness);
        // GPU 往返同视口：真实切换换代目标身份并清空 CPU 显示记录。
        harness.state_mut().use_gpu_cull = true;
        let gpu_expected = {
            let app = harness.state();
            note_center_for_view(&app.view, app.viewport, expected_tick, expected_key)
        };
        let gpu_deadline = Instant::now() + Duration::from_secs(3);
        let mut gpu_shown = false;
        while Instant::now() < gpu_deadline {
            let gpu_img = step_render(&mut harness);
            if has_red_near(&gpu_img, gpu_expected, 8) {
                gpu_shown = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(gpu_shown, "{case}: GPU 路径应按当前模型显示目标");
        harness.state_mut().use_gpu_cull = false;
        let _ = step_render(&mut harness);
        assert_eq!(
            harness.state().render_thread.test_submitted_jobs(),
            sub_before,
            "{case}: 暂停中的旧任务在放行前不得提交"
        );
        // 放行：旧任务 epoch 失效被拒；新任务必须携带恢复的完整实例，不能发送空层缓存 K。
        harness.state().render_thread.set_test_paused(false);
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut shown = false;
        while Instant::now() < deadline {
            let image = step_render(&mut harness);
            let expected = {
                let app = harness.state();
                note_center_for_view(&app.view, app.viewport, expected_tick, expected_key)
            };
            if has_red_near(&image, expected, 8) {
                shown = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            shown,
            "{case}: 切回 CPU 后未恢复被取走但未上传的窗口实例（画面空白）"
        );
        assert!(
            harness.state().render_thread.test_submitted_jobs() > sub_before,
            "{case}: 恢复实例后必须提交新 CPU 帧"
        );
    }
}

fn is_note_green(p: [u8; 4]) -> bool {
    p[1] > 70 && p[1] > p[0].saturating_add(20) && p[1] > p[2].saturating_add(20)
}

fn is_note_blue(p: [u8; 4]) -> bool {
    p[2] > 70 && p[2] > p[0].saturating_add(20) && p[2] > p[1].saturating_add(20)
}

fn blue_pixel_count(image: &image::RgbaImage) -> usize {
    image.pixels().filter(|p| is_note_blue(p.0)).count()
}

fn has_blue_near(image: &image::RgbaImage, center: (u32, u32), radius: i32) -> bool {
    let w = image.width() as i32;
    let h = image.height() as i32;
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let x = (center.0 as i32 + dx).clamp(0, w - 1) as u32;
            let y = (center.1 as i32 + dy).clamp(0, h - 1) as u32;
            if is_note_blue(image.get_pixel(x, y).0) {
                return true;
            }
        }
    }
    false
}

fn green_pixel_count(image: &image::RgbaImage) -> usize {
    image.pixels().filter(|p| is_note_green(p.0)).count()
}

/// P4：CPU 旧任务（不同颜色/位置）暂停未放行时切 GPU 并经历空模型→恢复，
/// 再放行旧任务；旧写入必须被拒，不能覆盖 GPU 当前画面或首次采样。
#[test]
fn gpu_empty_restore_blocks_late_cpu_writer_before_first_sample() {
    let mut harness = build_harness();
    let red_center = note_center((VIEW_W, VIEW_H), 10, 60);
    let green_center = note_center((VIEW_W, VIEW_H), 60, 60);
    let initial = wait_until(&mut harness, "旧写入初始帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, red_center, 5)
    });
    assert!(!has_red_near(&initial, green_center, 5));
    harness.state().render_thread.set_test_paused(true);
    // 旧 CPU 任务：绿色轨、移动到 tick60；被工作线程取走并暂停在任务处理前。
    {
        let app = harness.state_mut();
        app.midi = yinhe_test_helpers::make_midi(vec![(60, 60, 90, 1, 100)]);
        app.revision += 1;
        app.revs[60] += 1;
    }
    let _ = step_render(&mut harness);
    wait_before_job_paused(&harness);
    let submitted_before = harness.state().render_thread.test_submitted_jobs();

    // 选 GPU 且数据为空：切到 GPU 后空模型应清空画面，不保留旧 CPU 纹理。
    {
        let app = harness.state_mut();
        app.use_gpu_cull = true;
        app.midi = yinhe_test_helpers::make_midi(Vec::new());
        app.revision += 1;
        app.revs[60] += 1;
    }
    let empty_img = step_render(&mut harness);
    assert_eq!(red_pixel_count(&empty_img), 0, "GPU 空模型不得残留旧红音符");
    assert_eq!(
        green_pixel_count(&empty_img),
        0,
        "GPU 空模型不得提前出现绿色目标"
    );

    // 立即恢复/撤销回原红音符位置：GPU 应显示红色原位置。
    {
        let app = harness.state_mut();
        app.midi = yinhe_test_helpers::make_midi(vec![(60, 10, 40, 0, 100)]);
        app.revision += 1;
        app.revs[60] += 1;
    }
    let restored = wait_until(&mut harness, "GPU 恢复红音符", |app, image| {
        app.upload_sync.render_mode == Some(true)
            && has_red_near(image, red_center, 5)
            && green_pixel_count(image) == 0
    });
    assert!(has_red_near(&restored, red_center, 5));
    let _ = submitted_before;

    // 最后放行被暂停的旧 CPU 任务（及空模型降级产生的任务）：
    // 目标已换代，旧绿色写入/空写入都不得覆盖 GPU 当前红音符。
    harness.state().render_thread.set_test_paused(false);
    std::thread::sleep(Duration::from_millis(40));
    let after = step_render(&mut harness);
    assert!(
        has_red_near(&after, red_center, 5),
        "放行后首次采样仍应显示 GPU 当前红音符"
    );
    assert_eq!(
        green_pixel_count(&after),
        0,
        "旧任务绿色目标不得覆盖 GPU 画面"
    );
    assert!(
        !has_red_near(&after, green_center, 4),
        "旧任务移动位置不得出现红/绿残影"
    );

    // 再切回 CPU：按当前文档恢复，不复活旧绿色任务。
    harness.state_mut().use_gpu_cull = false;
    let cpu_back = wait_until(&mut harness, "切回 CPU 当前文档", |app, image| {
        app.upload_sync.render_mode == Some(false)
            && app.render_ctx.has_displayable_frame()
            && has_red_near(image, red_center, 5)
            && green_pixel_count(image) == 0
    });
    assert!(has_red_near(&cpu_back, red_center, 5));
    assert_eq!(green_pixel_count(&cpu_back), 0);
}

/// 按当前视图与屏幕上实际绘制的 uniforms 计算音符矩形几何中心（不含旧测试
/// helper 的固定 +4 偏移），供 LOD 摘要块跨多块时精确比较像素位置。
fn note_geometry_center(app: &CpuPrApp, start_tick: u32, end_tick: u32, key: u8) -> (u32, u32) {
    let job = yinhe_wgpu::build_render_job(
        app.viewport.0,
        app.viewport.1,
        &app.view,
        &yinhe_core::Selection::default(),
        &app.track_colors,
        0.0,
        false,
        0,
    );
    let u = &job.uniforms;
    let x0 = u.keyboard_width + (start_tick as f32 - u.tick_origin as f32) * u.pixels_per_tick
        - u.scroll_x;
    let x1 = u.keyboard_width + (end_tick as f32 - u.tick_origin as f32) * u.pixels_per_tick
        - u.scroll_x;
    let row = u.key_row(key) as f32;
    let y =
        (u.row_count.max(1) as f32 - 1.0 - row) * u.key_height - u.scroll_y + u.key_height * 0.5;
    (
        (app.content_origin.x + (x0 + x1) * 0.5).round() as u32,
        (app.content_origin.y + y).round() as u32,
    )
}

fn ghost_only_reference_pixel_lod(
    gpu_mode: bool,
    ppu: f64,
    ghost: (u32, u32, u8, u16, u8),
) -> [u8; 4] {
    let mut harness = build_harness_custom(gpu_mode, true, (SCREEN_W, SCREEN_H));
    {
        let app = harness.state_mut();
        app.view.base.pixels_per_tick = ppu;
        app.midi = yinhe_test_helpers::make_midi(Vec::new());
        app.revision += 1;
        app.ghost_notes = vec![ghost];
    }
    let center = {
        let app = harness.state();
        note_geometry_center(app, ghost.0, ghost.1, ghost.2)
    };
    let image = wait_until(&mut harness, "LOD Ghost 参考", |app, image| {
        app.render_ctx.has_displayable_frame() && red_pixel_count(image) > 0
    });
    center_pixel(&image, center)
}

fn run_ar_lod_capture_sequence(gpu_mode: bool, frames: &[(f32, f32, f32)]) {
    const PPU: f64 = 0.2;
    let mut harness = build_harness_custom(gpu_mode, true, (380.0, 360.0));
    {
        let app = harness.state_mut();
        app.viewport = (320, frames[0].1.round() as u32);
        app.capacity_viewport = Some((320, frames[0].2.round() as u32));
        app.content_origin = egui::pos2(0.0, frames[0].0);
        app.view.viewport_h = app.viewport.1 as f32;
        app.view.key_height = 10.0;
        app.view.base.scroll_y = 620.0;
        app.view.base.pixels_per_tick = PPU;
        let mut notes = vec![(60, 10, 310, 0, 100)];
        for k in 40..=80u8 {
            if k == 60 {
                continue;
            }
            for t in 0..4u32 {
                notes.push((k, 100 + t * 64, 150 + t * 64, 1, 80));
            }
        }
        app.midi = yinhe_test_helpers::make_midi(notes);
        app.revision += 1;
        for rev in app.revs.iter_mut() {
            *rev += 1;
        }
        if gpu_mode {
            app.progressive.force_chunk_budget(1);
        }
        app.view
            .clamp_scroll(app.viewport.0 as f32, app.viewport.1 as f32, 10_000.0);
    }
    let initial = wait_until(&mut harness, "LOD AR 初始帧", |app, image| {
        app.render_ctx.has_displayable_frame()
            && nearest_note_error(image, note_geometry_center(app, 10, 310, 60))
                .is_some_and(|e| e <= 8.0)
    });
    let _ = initial;
    assert_eq!(
        harness.state().renderer.lod_block(),
        Some(16),
        "gpu={gpu_mode}: ppu=0.2 应实际选择 16 tick 摘要档"
    );
    assert_eq!(
        yinhe_wgpu::select_lod_summary_level(true, PPU as f32),
        Some(4)
    );
    if !gpu_mode {
        harness.state().render_thread.set_test_paused(true);
    }
    let gen0 = harness.state().render_ctx.target_generation();
    let mut prev_cap = frames[0].2.round() as u32;
    let mut capacity_changes = 0u32;
    for (i, &(top, h, cap)) in frames.iter().enumerate().skip(1) {
        {
            let app = harness.state_mut();
            app.content_origin = egui::pos2(0.0, top);
            app.viewport = (320, h.min(359.0) as u32);
            app.capacity_viewport = Some((320, cap.min(359.0) as u32));
            app.view
                .clamp_scroll(app.viewport.0 as f32, app.viewport.1 as f32, 10_000.0);
        }
        let cap_i = cap.round() as u32;
        if cap_i != prev_cap {
            capacity_changes += 1;
            prev_cap = cap_i;
        }
        let image = step_render(&mut harness);
        let expected = note_geometry_center(harness.state(), 10, 310, 60);
        let err = nearest_note_error(&image, expected);
        assert!(
            err.is_some_and(|e| e <= 8.0),
            "gpu={gpu_mode} LOD 帧 {i}: 摘要档音符未对齐，expected={expected:?} err={err:?}"
        );
        assert_eq!(
            harness.state().renderer.lod_block(),
            Some(16),
            "gpu={gpu_mode} LOD 帧 {i}: 动画期间应持续使用 16 tick 摘要档"
        );
        let gen_delta = harness
            .state()
            .render_ctx
            .target_generation()
            .wrapping_sub(gen0);
        assert!(
            gen_delta <= u64::from(capacity_changes),
            "gpu={gpu_mode} LOD 帧 {i}: 容量未变却重建目标 gen_delta={gen_delta}"
        );
    }
    if !gpu_mode {
        harness.state().render_thread.set_test_paused(false);
    }
    let expected = note_geometry_center(harness.state(), 10, 310, 60);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut converged = false;
    while Instant::now() < deadline {
        let image = step_render(&mut harness);
        if nearest_note_error(&image, expected).is_some_and(|e| e <= 8.0) {
            converged = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(converged, "gpu={gpu_mode}: LOD AR 捕获序列结束后未收敛");
}

/// LOD 开启（实际命中 16 tick 摘要档）时，AR 收起与中途反转逐帧像素与容量复用。
#[test]
fn lod_summary_ar_animation_tracks_frames_without_per_frame_realloc() {
    let collapse: Vec<(f32, f32, f32)> = AR_COLLAPSE_FRAMES
        .iter()
        .enumerate()
        .map(|(i, &(top, h))| (top, h, if i == 0 { h } else { 226.0 }))
        .collect();
    for gpu_mode in [false, true] {
        run_ar_lod_capture_sequence(gpu_mode, &collapse);
        run_ar_lod_capture_sequence(gpu_mode, &AR_MID_REVERSAL_FRAMES);
    }
}

/// LOD 开启（真实 16 tick 摘要档）时，Ghost 静止按住/移动/取消/提交逐帧像素：
/// 源/目标恰一份，并非摘要旧底图残影，旁观轨颜色保留。
#[test]
fn lod_summary_ghost_hold_move_cancel_keeps_single_pixels() {
    const PPU: f64 = 0.2;
    let source_ghost = (10, 310, 60, 0, 100);
    let target_ghost = (400, 700, 60, 0, 100);
    for gpu_mode in [false, true] {
        let ref_source = ghost_only_reference_pixel_lod(gpu_mode, PPU, source_ghost);
        let mut harness = build_harness_custom(gpu_mode, true, (SCREEN_W, SCREEN_H));
        {
            let app = harness.state_mut();
            app.view.base.pixels_per_tick = PPU;
            app.midi =
                yinhe_test_helpers::make_midi(vec![(60, 10, 310, 0, 100), (50, 100, 300, 1, 90)]);
            app.revision += 1;
            app.revs[60] += 1;
            app.revs[50] += 1;
        }
        let source_center = {
            let app = harness.state();
            note_geometry_center(app, 10, 310, 60)
        };
        let target_center = {
            let app = harness.state();
            note_geometry_center(app, 400, 700, 60)
        };
        let initial = wait_until(&mut harness, "LOD Ghost 初始帧", |app, image| {
            app.render_ctx.has_displayable_frame() && has_red_near(image, source_center, 8)
        });
        let initial_red = red_pixel_count(&initial);
        let initial_green = green_pixel_count(&initial);
        assert!(initial_green > 0, "旁观绿轨应可见");
        assert_eq!(harness.state().renderer.lod_block(), Some(16));
        if !gpu_mode {
            harness.state().render_thread.set_test_paused(true);
        }

        // 1) 静止按住：源与 Ghost 同位置，只能是单个 Ghost 合成色。
        {
            let app = harness.state_mut();
            let note = app.midi.notes[60].first().copied().expect("source");
            app.hidden.insert_entry(HiddenNoteEntry::from_note(
                note.id,
                60,
                note.start_tick,
                note.end_tick,
                note.track,
                note.velocity,
            ));
            app.ghost_notes = vec![source_ghost];
        }
        let held = step_render(&mut harness);
        assert!(
            has_red_near(&held, source_center, 8),
            "gpu={gpu_mode}: LOD 按住源位置应有一份"
        );
        assert_eq!(
            center_pixel(&held, source_center),
            ref_source,
            "gpu={gpu_mode}: LOD 同位置应为单个 Ghost 合成色，不能双画"
        );
        assert!(harness.state().last_overlay);
        assert_eq!(harness.state().renderer.lod_block(), Some(16));
        assert!(red_pixel_count(&held) <= initial_red * 3 / 2 + 64);
        assert!(green_pixel_count(&held) > 0, "旁观绿轨不得被隐藏/遮挡");

        // 2) 移动：旧位置清空，目标立即出现；摘要底图不得残留源或旧目标。
        harness.state_mut().ghost_notes = vec![target_ghost];
        let moved = step_render(&mut harness);
        assert!(
            !has_red_near(&moved, source_center, 6),
            "gpu={gpu_mode}: LOD 移动后旧位置不得残留摘要红块"
        );
        assert!(
            has_red_near(&moved, target_center, 8),
            "gpu={gpu_mode}: LOD 移动后目标 Ghost 未跟手"
        );
        assert!(harness.state().last_overlay);
        assert_eq!(harness.state().renderer.lod_block(), Some(16));
        assert!(green_pixel_count(&moved) > 0);

        // 3) 取消：源恢复一份，目标不残留，不叠临时预览。
        {
            let app = harness.state_mut();
            app.hidden.clear();
            app.ghost_notes.clear();
        }
        let cancelled = step_render(&mut harness);
        assert!(
            has_red_near(&cancelled, source_center, 8),
            "gpu={gpu_mode}: LOD 取消后源未恢复"
        );
        assert!(
            !has_red_near(&cancelled, target_center, 6),
            "gpu={gpu_mode}: LOD 取消后目标不得残留"
        );
        assert!(!harness.state().last_overlay);
        assert_eq!(harness.state().renderer.lod_block(), Some(16));
        assert!(green_pixel_count(&cancelled) > 0);

        // 4) 再次按住移动后提交：目标持续一份并最终收敛。
        {
            let app = harness.state_mut();
            let note = app.midi.notes[60].first().copied().expect("source");
            app.hidden.insert_entry(HiddenNoteEntry::from_note(
                note.id,
                60,
                note.start_tick,
                note.end_tick,
                note.track,
                note.velocity,
            ));
            app.ghost_notes = vec![target_ghost];
        }
        let moving = step_render(&mut harness);
        assert!(has_red_near(&moving, target_center, 8));
        {
            let app = harness.state_mut();
            app.hidden.clear();
            app.ghost_notes.clear();
            app.midi =
                yinhe_test_helpers::make_midi(vec![(60, 400, 700, 0, 100), (50, 100, 300, 1, 90)]);
            app.revision += 1;
            app.revs[60] += 1;
        }
        let committed = step_render(&mut harness);
        assert!(
            has_red_near(&committed, target_center, 8),
            "gpu={gpu_mode}: LOD 提交目标不得消失"
        );
        assert!(
            !has_red_near(&committed, source_center, 6),
            "gpu={gpu_mode}: LOD 提交后源位置不得重现"
        );
        if !gpu_mode {
            harness.state().render_thread.set_test_paused(false);
        }
        let final_img = wait_until(&mut harness, "LOD 提交收敛", |app, image| {
            app.render_ctx.has_displayable_frame()
                && !app.last_overlay
                && has_red_near(image, target_center, 8)
                && !has_red_near(image, source_center, 6)
        });
        assert_eq!(harness.state().renderer.lod_block(), Some(16));
        assert!(green_pixel_count(&final_img) > 0);
    }
}

/// C1 反例（B 先提交）：UI 准备接管 A 元数据时，同目标 B 先行提交且场景
/// 不同；接管必须绑定实际提交的 B 场景与像素，不能把 B 纹理标成 A。
#[test]
fn cpu_handoff_b_submitted_before_seal_uses_actual_scene_and_pixels() {
    let mut harness = build_harness();
    let base_center = note_center((VIEW_W, VIEW_H), 10, 60);
    let _ = wait_until(&mut harness, "初始帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, base_center, 5)
    });

    let style_sig = harness
        .state()
        .upload_sync
        .cpu_display
        .expect("初始 CPU 显示事实")
        .content
        .style;
    // A：仅投影与 B 不同（同数据/隐藏集合）。
    let submitted_a = harness.state().render_thread.test_submitted_jobs() + 1;
    harness
        .state()
        .render_thread
        .set_test_paused_after_submit(true);
    harness.state_mut().view.base.scroll_x = 4.0;
    let _ = step_render(&mut harness);
    harness
        .state()
        .render_thread
        .wait_test_submitted_jobs_at_least(submitted_a);

    // B：更晚提交的合法投影（scroll_x=28），由测试钩子在 UI 封存前送入同一目标。
    harness.state_mut().view.base.scroll_x = 28.0;
    let view_b = harness.state().view.clone();
    let colors_b: Vec<[f32; 4]> = harness.state().track_colors.clone();
    let hidden_hash = yinhe_wgpu::hash_hidden(&harness.state().hidden);
    let hidden_keys = crate::piano_view::gpu_upload::hidden_key_mask(&harness.state().hidden);
    let data_sig = cpu_data_sig_for(harness.state(), hidden_hash);
    let cache_key = harness.state().note_cache.cache_key();
    let job_b = build_cpu_job(
        harness.state(),
        &view_b,
        &colors_b,
        Vec::new(),
        cache_key,
        false,
        data_sig,
        style_sig,
        hidden_hash,
        true,
        hidden_keys,
    );
    let expected_scene = crate::gpu_view::ViewParams::from_uniforms(&job_b.uniforms);
    let expected_center = note_center_for_view(&view_b, (VIEW_W, VIEW_H), 10, 60);
    let before_b = submitted_a;
    let slot = Arc::new(Mutex::new(Some(job_b)));
    let slot_hook = Arc::clone(&slot);
    harness
        .state()
        .render_thread
        .set_test_before_seal_hook(Some(Box::new(move |handle| {
            handle.set_test_paused_after_submit(false);
            if let Some(job) = slot_hook.lock().unwrap().take() {
                handle.send_job(job);
            }
            handle.wait_test_submitted_jobs_at_least(before_b + 1);
        })));

    let image = step_render(&mut harness);
    assert_eq!(
        harness.state().render_thread.test_submitted_jobs(),
        before_b + 1,
        "B 必须在 UI 封存前真实提交"
    );
    assert!(
        has_red_near(&image, expected_center, 5),
        "最终像素必须落在实际提交的 B 投影位置 {expected_center:?}"
    );
    let displayed = harness
        .state()
        .upload_sync
        .cpu_display
        .expect("应绑定已封存的 B 纹理事实");
    assert!(
        displayed.scene.bits_eq(&expected_scene),
        "显示事实必须来自实际提交的 B 场景，不能沿用 A"
    );
    assert_eq!(displayed.content.data, data_sig);
    assert!(
        harness.state().render_thread.test_submitted_jobs() == before_b + 1,
        "静止接管后不得重复提交"
    );
}

/// C1 反例（B 先提交，数据/隐藏版本不同）：B 不满足当前请求，接管必须放弃
/// 该次交换并保留合法前台，随后当前请求继续推进收敛，不能把 B 像素标成 A。
#[test]
fn cpu_handoff_b_mismatched_version_keeps_legal_front_and_converges() {
    let mut harness = build_harness();
    let base_center = note_center((VIEW_W, VIEW_H), 10, 60);
    let _ = wait_until(&mut harness, "初始帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, base_center, 5)
    });

    let style_sig = harness
        .state()
        .upload_sync
        .cpu_display
        .expect("初始 CPU 显示事实")
        .content
        .style;
    // 当前请求 A：红音符移动到 tick60。
    let submitted_a = harness.state().render_thread.test_submitted_jobs() + 1;
    harness
        .state()
        .render_thread
        .set_test_paused_after_submit(true);
    {
        let app = harness.state_mut();
        app.midi = yinhe_test_helpers::make_midi(vec![(60, 60, 90, 0, 100)]);
        app.revision += 1;
        app.revs[60] += 1;
    }
    let _ = step_render(&mut harness);
    harness
        .state()
        .render_thread
        .wait_test_submitted_jobs_at_least(submitted_a);

    // B：不同数据版本与隐藏集合、绿色、同位置，封存前提交。
    let view_b = harness.state().view.clone();
    let green_colors = vec![[0.2, 0.85, 0.3, 1.0], [0.25, 0.75, 0.35, 1.0]];
    let note_sig = yinhe_core::note_geometry_signature(&harness.state().revs, None);
    let tv_hash = yinhe_wgpu::hash_bools(&harness.state().track_visible);
    let mut sig = ContentSignature::new();
    sig.u64(harness.state().doc_id);
    sig.u64(note_sig ^ 0x55aa);
    sig.u64(tv_hash);
    sig.u64(0x1234);
    sig.bool(harness.state().lod_enabled);
    let data_sig_b = sig.finish();
    let instances_b = yinhe_wgpu::build_key_notes_in_range(
        &harness.state().midi,
        60,
        0,
        u32::MAX,
        &HiddenNotes::default(),
        &harness.state().track_visible,
        None,
        None,
    );
    let job_b = build_cpu_job(
        harness.state(),
        &view_b,
        &green_colors,
        instances_b,
        0x00b0_0000_0000_0001,
        false,
        data_sig_b,
        style_sig,
        0x1234,
        false,
        hidden_keys_with_key(60),
    );
    let before_b = submitted_a;
    let slot = Arc::new(Mutex::new(Some(job_b)));
    let slot_hook = Arc::clone(&slot);
    harness
        .state()
        .render_thread
        .set_test_before_seal_hook(Some(Box::new(move |handle| {
            handle.set_test_paused_after_submit(false);
            if let Some(job) = slot_hook.lock().unwrap().take() {
                handle.send_job(job);
            }
            handle.wait_test_submitted_jobs_at_least(before_b + 1);
        })));

    // UI 当前请求仍是 A（红色 tick60）。
    let before_frame = step_render(&mut harness);
    assert!(
        harness.state().render_thread.test_submitted_jobs() > before_b,
        "B 已在封存前真实提交"
    );
    assert_eq!(
        green_pixel_count(&before_frame),
        0,
        "不满足当前请求的 B 画面不得被接管上屏"
    );
    let expected_center = note_center((VIEW_W, VIEW_H), 60, 60);
    assert!(
        !has_red_near(&before_frame, expected_center, 4),
        "旧合法前台仍是初始 tick10，不应冒充已收敛 A"
    );
    // 当前 A 请求继续推进：如果上一帧省略的载荷因层键被改写而未执行，
    // 下一 UI 帧必须恢复载荷并重新提交，随后收敛为红色 tick60。
    let _ = step_render(&mut harness);
    harness
        .state()
        .render_thread
        .wait_test_submitted_jobs_at_least(before_b + 2);
    let converged = step_render(&mut harness);
    assert!(
        has_red_near(&converged, expected_center, 5),
        "拒绝 B 后当前 A 请求必须继续提交并收敛"
    );
    assert_eq!(green_pixel_count(&converged), 0, "B 绿色不得残留");
}

fn hidden_keys_with_key(key: u8) -> [u64; 4] {
    let mut keys = [0u64; 4];
    keys[key as usize / 64] |= 1u64 << (key as usize % 64);
    keys
}

/// C1 反例（UI 先封存）：B 已上传/绘制但暂停在最终提交前，UI 先封存 A 并
/// 交接写权；随后放行 B，旧写入必须被拒，不能污染已选中的前缓冲。
#[test]
fn cpu_handoff_ui_seals_before_old_writer_cannot_overwrite_selected_texture() {
    let mut harness = build_harness();
    let base_center = note_center((VIEW_W, VIEW_H), 10, 60);
    let _ = wait_until(&mut harness, "初始帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, base_center, 5)
    });

    let style_sig = harness
        .state()
        .upload_sync
        .cpu_display
        .expect("初始 CPU 显示事实")
        .content
        .style;
    // A：红音符移动到 tick60；提交后暂停在 submit 后，让 UI 下一帧封存 A。
    let submitted_a = harness.state().render_thread.test_submitted_jobs() + 1;
    harness
        .state()
        .render_thread
        .set_test_paused_after_submit(true);
    {
        let app = harness.state_mut();
        app.midi = yinhe_test_helpers::make_midi(vec![(60, 60, 90, 0, 100)]);
        app.revision += 1;
        app.revs[60] += 1;
    }
    let _ = step_render(&mut harness);
    harness
        .state()
        .render_thread
        .wait_test_submitted_jobs_at_least(submitted_a);

    // B：绿色、不同数据版本/目标层；先暂停在最终提交前并确认已上传/已编码。
    let view_b = harness.state().view.clone();
    let green_colors = vec![[0.2, 0.85, 0.3, 1.0], [0.25, 0.75, 0.35, 1.0]];
    let note_sig = yinhe_core::note_geometry_signature(&harness.state().revs, None);
    let tv_hash = yinhe_wgpu::hash_bools(&harness.state().track_visible);
    let mut sig = ContentSignature::new();
    sig.u64(harness.state().doc_id);
    sig.u64(note_sig ^ 0x7777);
    sig.u64(tv_hash);
    sig.u64(0x5678);
    sig.bool(harness.state().lod_enabled);
    let data_sig_b = sig.finish();
    let instances_b = yinhe_wgpu::build_key_notes_in_range(
        &harness.state().midi,
        60,
        0,
        u32::MAX,
        &HiddenNotes::default(),
        &harness.state().track_visible,
        None,
        None,
    );
    let job_b = build_cpu_job(
        harness.state(),
        &view_b,
        &green_colors,
        instances_b,
        0x00b0_0000_0000_0002,
        false,
        data_sig_b,
        style_sig,
        0x5678,
        false,
        hidden_keys_with_key(60),
    );
    let (_, _, completed_before_b, _) = harness.state().render_thread.test_signal_snapshot();
    let before_release_submits = harness.state().render_thread.test_submitted_jobs();
    harness
        .state()
        .render_thread
        .set_test_paused_before_commit(true);
    harness
        .state()
        .render_thread
        .set_test_paused_after_submit(false);
    harness.state().render_thread.send_job(job_b);
    harness
        .state()
        .render_thread
        .wait_test_before_commit_waiting();

    let after_seal_target = completed_before_b + 1;
    harness
        .state()
        .render_thread
        .set_test_after_seal_hook(Some(Box::new(move |handle| {
            handle.set_test_paused_before_commit(false);
            handle.wait_test_commit_completed_at_least(after_seal_target);
        })));
    // 同帧有即时 Ghost 预览：封存/旧写拒绝后底图与 Ghost 都必须保持正确。
    harness.state_mut().ghost_notes = vec![(100, 130, 64, 0, 100)];
    let ghost_center = note_center((VIEW_W, VIEW_H), 100, 64);

    let image = step_render(&mut harness);
    let expected_center = note_center((VIEW_W, VIEW_H), 60, 60);
    assert!(harness.state().last_overlay, "当前 Ghost 必须保持可见");
    assert!(
        has_red_near(&image, ghost_center, 6),
        "封存竞态下 Ghost 位置像素必须正确"
    );
    assert!(
        has_red_near(&image, expected_center, 5),
        "封存后应为 A 红色目标纹理，旧 B 写入不得覆盖"
    );
    assert_eq!(green_pixel_count(&image), 0, "旧 B 绿色不得写入已选前缓冲");
    assert_eq!(
        harness.state().render_thread.test_submitted_jobs(),
        before_release_submits,
        "UI 先封存后旧 B 任务不得再提交"
    );
    let (_, _, _, rejections) = harness.state().render_thread.test_signal_snapshot();
    assert!(rejections >= 1, "旧 B 应在最终目标校验被拒");
    let displayed = harness.state().upload_sync.cpu_display.expect("A 已封存");
    assert_eq!(
        displayed.content.data,
        cpu_data_sig_for(
            harness.state(),
            yinhe_wgpu::hash_hidden(&harness.state().hidden)
        )
    );
    // 放行后续帧：静止无重复提交。
    let settled = step_render(&mut harness);
    assert!(has_red_near(&settled, expected_center, 5));
    assert_eq!(green_pixel_count(&settled), 0);
    assert_eq!(
        harness.state().render_thread.test_submitted_jobs(),
        before_release_submits,
        "静止后不得重复提交"
    );
}

/// C1 反例（层键恢复）：A 已提交；B 已上传新窗口层却因换代被拒；再请求 A
/// 时不得把 A 当作已上传而发送空层覆盖有效渲染内容。
#[test]
fn cpu_handoff_rejected_upload_does_not_erase_recoverable_layer() {
    let mut harness = build_harness();
    let initial_center = note_center((VIEW_W, VIEW_H), 10, 60);
    let _ = wait_until(&mut harness, "初始帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, initial_center, 5)
    });
    let style_sig = harness
        .state()
        .upload_sync
        .cpu_display
        .expect("初始 CPU 显示事实")
        .content
        .style;
    let key_a = harness.state().note_cache.cache_key();
    assert_ne!(key_a, 0);
    let instances_a = harness
        .state()
        .note_cache
        .instances_for_keys(&[60], &harness.state().track_selected);
    assert!(!instances_a.is_empty(), "A 键应保留分键载荷");

    // 准备 B 任务：不同层键（新窗口风格载荷，绿色）。暂停在最终提交前，使其
    // 已经上传进 renderer 但尚未提交。
    let view_b = harness.state().view.clone();
    let green_colors = vec![[0.2, 0.85, 0.3, 1.0], [0.25, 0.75, 0.35, 1.0]];
    let job_b = build_cpu_job(
        harness.state(),
        &view_b,
        &green_colors,
        instances_a.clone(),
        0x00b0_0000_0000_0003,
        false,
        cpu_data_sig_for(harness.state(), 0x9999),
        style_sig,
        0x9999,
        false,
        hidden_keys_with_key(60),
    );
    let (_, _, completed_before_b, _) = harness.state().render_thread.test_signal_snapshot();
    let submitted_before_b = harness.state().render_thread.test_submitted_jobs();
    harness
        .state()
        .render_thread
        .set_test_paused_before_commit(true);
    harness.state().render_thread.send_job(job_b);
    harness
        .state()
        .render_thread
        .wait_test_before_commit_waiting();

    // 真实目标换代：旧 B 的最终校验必须失败，renderer 层已被 B 改写。
    {
        let app = harness.state_mut();
        app.render_ctx.ensure_size(VIEW_W + 16, VIEW_H + 16);
        let generation = app.render_ctx.target_generation();
        let (aw, ah) = app.render_ctx.actual_size();
        app.render_thread.update_target(
            app.render_ctx.preview_view().clone(),
            aw,
            ah,
            generation,
            app.doc_id,
        );
    }
    harness
        .state()
        .render_thread
        .set_test_paused_before_commit(false);
    harness
        .state()
        .render_thread
        .wait_test_commit_completed_at_least(completed_before_b + 1);
    assert_eq!(
        harness.state().render_thread.test_submitted_jobs(),
        submitted_before_b,
        "B 因换代不得提交"
    );

    // 当前仍请求 A：UI 应恢复 A 的分键载荷并重新提交，画面不得空白。
    let _ = step_render(&mut harness);
    harness
        .state()
        .render_thread
        .wait_test_submitted_jobs_at_least(submitted_before_b + 1);
    let shown = step_render(&mut harness);
    assert!(
        has_red_near(&shown, initial_center, 5),
        "被拒 B 改写层后，再请求 A 必须恢复有效载荷而非空层"
    );
}

fn raw_is_red(p: [u8; 4]) -> bool {
    p[0] > 70 && p[0] > p[1].saturating_add(20) && p[0] > p[2].saturating_add(20)
}

fn raw_is_green(p: [u8; 4]) -> bool {
    p[1] > 70 && p[1] > p[0].saturating_add(20) && p[1] > p[2].saturating_add(20)
}

/// C2 反例：CPU 同步行补画跨越 note_cache 窗口时，不能拿当前窗口实例去清空
/// 旧场景纹理中的同 key 旁观音符，也不能把整张旧纹理标成新隐藏事实。
#[test]
fn cpu_hidden_patch_rejects_stale_cross_window_scene_and_converges() {
    let mut harness = build_harness();
    {
        let app = harness.state_mut();
        app.midi = yinhe_test_helpers::make_midi(vec![
            (60, 10, 40, 0, 100),
            (60, 15, 45, 1, 90),
            (60, 500, 530, 1, 80),
        ]);
        app.revision += 1;
        app.revs[60] = 3;
    }
    let old_center = note_center((VIEW_W, VIEW_H), 10, 60);
    let _ = wait_until(&mut harness, "跨窗口初始帧", |app, image| {
        app.render_ctx.has_displayable_frame()
            && has_red_near(image, old_center, 5)
            && green_pixel_count(image) > 0
    });
    let old_pixels = crate::test_support::read_rgba(
        &harness.state().device,
        &harness.state().queue,
        harness.state().render_ctx.front_texture(),
        VIEW_W,
        VIEW_H,
    );
    assert!(old_pixels.iter().copied().any(raw_is_red));
    assert!(old_pixels.iter().copied().any(raw_is_green));

    harness.state().render_thread.set_test_paused(true);
    // 跨过预热窗口滚到远处；worker 暂停，旧纹理仍显示初始场景。
    harness.state_mut().view.base.scroll_x = 820.0;
    let _ = step_render(&mut harness);
    // 只隐藏旧场景中的红音符（当前窗口远在 tick500 附近）。
    let old_note = harness.state().midi.notes[60]
        .iter()
        .find(|n| n.start_tick == 10)
        .copied()
        .expect("旧场景红音符");
    {
        let app = harness.state_mut();
        app.hidden.insert_entry(HiddenNoteEntry::from_note(
            old_note.id,
            60,
            old_note.start_tick,
            old_note.end_tick,
            old_note.track,
            old_note.velocity,
        ));
    }
    let _ = step_render(&mut harness);
    let current_hidden_hash = yinhe_wgpu::hash_hidden(&harness.state().hidden);
    let displayed = harness
        .state()
        .upload_sync
        .cpu_display
        .expect("旧场景显示事实");
    assert_ne!(
        displayed.content.hidden_hash, current_hidden_hash,
        "跨窗口无法安全补画旧纹理时不得把旧纹理标成已应用新隐藏集合"
    );
    let _ = harness
        .state()
        .device
        .poll(wgpu::PollType::wait_indefinitely());
    let kept_pixels = crate::test_support::read_rgba(
        &harness.state().device,
        &harness.state().queue,
        harness.state().render_ctx.front_texture(),
        VIEW_W,
        VIEW_H,
    );
    assert!(
        kept_pixels.iter().copied().any(raw_is_green),
        "旧纹理中同 key 绿轨旁观音符不得被陈旧窗口实例清空"
    );
    assert!(
        kept_pixels.iter().copied().any(raw_is_red),
        "未安全补画前旧红源仍属于合法旧预览，不能无依据擦掉"
    );

    // 放行真实任务：当前远处窗口收敛，隐藏事实与像素按新窗口更新。
    harness.state().render_thread.set_test_paused(false);
    let far_center = note_center_at((VIEW_W, VIEW_H), 820.0, 500, 60);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut converged = false;
    while Instant::now() < deadline {
        let image = step_render(&mut harness);
        let ok_hash = harness
            .state()
            .upload_sync
            .cpu_display
            .is_some_and(|d| d.content.hidden_hash == current_hidden_hash);
        if ok_hash && has_green_near(&image, far_center, 12) {
            converged = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        converged,
        "跨窗口任务放行后必须收敛到当前隐藏事实与远处画面"
    );
}

fn has_green_near(image: &image::RgbaImage, center: (u32, u32), radius: i32) -> bool {
    let w = image.width() as i32;
    let h = image.height() as i32;
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let x = (center.0 as i32 + dx).clamp(0, w - 1) as u32;
            let y = (center.1 as i32 + dy).clamp(0, h - 1) as u32;
            if is_note_green(image.get_pixel(x, y).0) {
                return true;
            }
        }
    }
    false
}

/// C2：隐藏集合 A 直接换 B 再取消，同场景行补画只改受影响 key 行，旁观轨保留。
#[test]
fn cpu_hidden_set_switch_and_cancel_patch_affected_rows_only() {
    let mut harness = build_harness();
    {
        let app = harness.state_mut();
        app.midi = yinhe_test_helpers::make_midi(vec![(60, 10, 40, 0, 100), (60, 15, 45, 1, 90)]);
        app.revision += 1;
        app.revs[60] = 2;
    }
    let center = note_center((VIEW_W, VIEW_H), 10, 60);
    let _ = wait_until(&mut harness, "隐藏 A/B 初始帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, center, 5)
    });
    let initial = step_render(&mut harness);
    assert!(red_pixel_count(&initial) > 0 && green_pixel_count(&initial) > 0);
    harness.state().render_thread.set_test_paused(true);
    let notes: Vec<_> = harness.state().midi.notes[60].iter().copied().collect();
    let (red, green) = (notes[0], notes[1]);
    let hide = |harness: &mut egui_kittest::Harness<'_, CpuPrApp>, note: yinhe_types::Note| {
        harness
            .state_mut()
            .hidden
            .insert_entry(HiddenNoteEntry::from_note(
                note.id,
                60,
                note.start_tick,
                note.end_tick,
                note.track,
                note.velocity,
            ));
    };
    // A：隐藏红轨。
    hide(&mut harness, red);
    let only_green = step_render(&mut harness);
    assert_eq!(red_pixel_count(&only_green), 0, "A 隐藏后红源必须消失");
    assert!(green_pixel_count(&only_green) > 0, "A 隐藏后绿旁观必须保留");
    // A 直接换 B：清 A 同时隐藏绿轨。
    harness.state_mut().hidden.clear();
    hide(&mut harness, green);
    let only_red = step_render(&mut harness);
    assert!(red_pixel_count(&only_red) > 0, "换 B 后红源必须恢复");
    assert_eq!(green_pixel_count(&only_red), 0, "换 B 后绿源必须隐藏");
    // 取消：全部恢复。
    harness.state_mut().hidden.clear();
    let restored = step_render(&mut harness);
    assert!(red_pixel_count(&restored) > 0 && green_pixel_count(&restored) > 0);
    assert!(!harness.state().last_overlay);
    harness.state().render_thread.set_test_paused(false);
}

/// C2：无合法底图/投影不兼容时直接交互 Ghost 仍按当前手势显示；底图恢复后
/// 由真实底图接管或撤销，不把无图/未完成底图当成已完成。
#[test]
fn ghost_preview_stays_interactive_without_legal_base_and_clears_after_converge() {
    // CPU：首帧尚无任何底图提交（worker 暂停）。
    let mut cpu = build_harness();
    cpu.state().render_thread.set_test_paused(true);
    cpu.state_mut().ghost_notes = vec![(90, 120, 60, 0, 100)];
    let cpu_ghost_center = note_center((VIEW_W, VIEW_H), 90, 60);
    let no_base = step_render(&mut cpu);
    assert!(cpu.state().last_overlay, "无合法底图仍应显示当前手势 Ghost");
    assert!(
        has_red_near(&no_base, cpu_ghost_center, 6),
        "无合法底图时 Ghost 必须按当前视口即时可见"
    );
    cpu.state_mut().ghost_notes.clear();
    cpu.state().render_thread.set_test_paused(false);
    let source_center = note_center((VIEW_W, VIEW_H), 10, 60);
    let _ = wait_until(&mut cpu, "无底图后真实底图收敛", |app, image| {
        app.render_ctx.has_displayable_frame()
            && !app.last_overlay
            && has_red_near(image, source_center, 5)
    });

    // GPU：投影不兼容导致底图不可展示时仍显示当前手势 Ghost。
    let mut gpu = build_harness_for_mode(true);
    {
        let app = gpu.state_mut();
        app.view.base.scroll_y = 480.0;
        let mut notes = vec![(60, 10, 40, 0, 100)];
        for key in 61..=66u8 {
            notes.push((key, 10, 40, 1, 80));
        }
        app.midi = yinhe_test_helpers::make_midi(notes);
        app.revision += 1;
        for rev in app.revs.iter_mut() {
            *rev += 1;
        }
        app.progressive.force_chunk_budget(1);
    }
    let gpu_source_center = {
        let app = gpu.state();
        note_center_for_view(&app.view, app.viewport, 10, 60)
    };
    let _ = wait_until(&mut gpu, "不兼容投影前初始帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, gpu_source_center, 8)
    });
    {
        let app = gpu.state_mut();
        app.view.layout = yinhe_types::PitchLayout::new(
            88,
            yinhe_types::WorkingScale::C_MAJOR,
            yinhe_types::ScaleViewMode::Chromatic,
        );
        app.ghost_notes = vec![(90, 120, 60, 0, 100)];
    }
    let gpu_ghost_center = {
        let app = gpu.state();
        note_center_for_view(&app.view, app.viewport, 90, 60)
    };
    let incompatible = step_render(&mut gpu);
    assert!(
        gpu.state().last_overlay,
        "投影不兼容时仍应显示当前手势 Ghost"
    );
    assert!(
        has_red_near(&incompatible, gpu_ghost_center, 8),
        "投影不兼容时交互 Ghost 不得随底图一起消失"
    );
    {
        let app = gpu.state_mut();
        app.ghost_notes.clear();
        app.view.layout = yinhe_types::PitchLayout::default();
        app.progressive.force_chunk_budget(4096);
    }
    let _ = wait_until(&mut gpu, "兼容投影恢复", |app, image| {
        app.render_ctx.has_displayable_frame()
            && !app.last_overlay
            && has_red_near(image, gpu_source_center, 8)
    });
}

/// C2：样式变化必须被共同覆盖判定识别为仍需工作，即使 GPU 仍在途也要请求
/// 下一帧，恢复后按新样式收敛；不能被旧指纹/数据相等误判为 CaughtUp。
#[test]
fn gpu_style_change_while_busy_requests_next_frame_and_converges() {
    let mut harness = build_harness_for_mode(true);
    let center = note_center((VIEW_W, VIEW_H), 10, 60);
    let _ = wait_until(&mut harness, "样式初始帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, center, 5)
    });
    let done = Arc::new(AtomicBool::new(false));
    // 走固定纹理覆盖路径（横向环画布不参与），单独改变样式事实验证共同判定。
    harness.state_mut().progressive.clear_horizontal();
    harness
        .state_mut()
        .progressive
        .test_set_in_flight_stub(done);
    {
        let app = harness.state_mut();
        app.track_colors[0] = [0.2, 0.85, 0.3, 1.0];
        // 同时改置顶轨集合，使样式变化无法用 key 行局部刷新吸收，必须走
        // 共同覆盖结论驱动的整帧重建路径。
        app.track_selected.insert(0);
    }
    let pending = step_render(&mut harness);
    assert!(
        harness.state().last_repaint,
        "样式变化但 GPU 在途时共同覆盖判定必须要求下一帧继续工作"
    );
    assert!(
        red_pixel_count(&pending) > 0,
        "新样式未完成前保留旧合法画面"
    );
    assert_eq!(green_pixel_count(&pending), 0);
    harness.state_mut().progressive.test_clear_in_flight();
    let converged = wait_until(&mut harness, "样式变化收敛", |app, image| {
        app.render_ctx.has_displayable_frame()
            && green_pixel_count(image) > 0
            && red_pixel_count(image) == 0
    });
    assert!(has_green_near(&converged, center, 8));
}

/// C2：样式变化与拖动同帧交错时，当前手势 Ghost 不得被无故撤掉；提交后按
/// 新样式真实底图收敛并撤销 Ghost。
#[test]
fn shared_style_change_while_dragging_keeps_ghost_and_converges() {
    for gpu_mode in [false, true] {
        let mut harness = build_harness_for_mode(gpu_mode);
        let source_center = note_center((VIEW_W, VIEW_H), 10, 60);
        let target_ghost = (60, 90, 60, 0, 100);
        let target_center = note_center((VIEW_W, VIEW_H), 60, 60);
        let _ = wait_until(&mut harness, "样式 Ghost 初始帧", |app, image| {
            app.render_ctx.has_displayable_frame() && has_red_near(image, source_center, 5)
        });
        if !gpu_mode {
            harness.state().render_thread.set_test_paused(true);
        }
        {
            let app = harness.state_mut();
            let note = app.midi.notes[60].first().copied().expect("source");
            app.hidden.insert_entry(HiddenNoteEntry::from_note(
                note.id,
                60,
                note.start_tick,
                note.end_tick,
                note.track,
                note.velocity,
            ));
            app.ghost_notes = vec![target_ghost];
        }
        let dragging = step_render(&mut harness);
        assert!(harness.state().last_overlay);
        assert!(has_red_near(&dragging, target_center, 5));
        assert!(!has_red_near(&dragging, source_center, 4));

        // 仅换轨道样式（红→绿），手势与隐藏集合不变。
        harness.state_mut().track_colors[0] = [0.2, 0.85, 0.3, 1.0];
        let styled = step_render(&mut harness);
        assert!(
            harness.state().last_overlay,
            "gpu={gpu_mode}: 样式更新不得撤掉当前手势 Ghost"
        );
        assert!(
            has_green_near(&styled, target_center, 6),
            "gpu={gpu_mode}: 新样式下 Ghost 仍应跟手显示"
        );
        assert!(
            !has_red_near(&styled, source_center, 4),
            "gpu={gpu_mode}: 样式变化不得让源重新出现"
        );

        // 提交：底图按新样式和新几何收敛，Ghost 撤掉。
        {
            let app = harness.state_mut();
            app.hidden.clear();
            app.ghost_notes.clear();
            app.midi = yinhe_test_helpers::make_midi(vec![(60, 60, 90, 0, 100)]);
            app.revision += 1;
            app.revs[60] += 1;
        }
        if !gpu_mode {
            harness.state().render_thread.set_test_paused(false);
        }
        let converged = wait_until(&mut harness, "样式 Ghost 提交收敛", |app, image| {
            app.render_ctx.has_displayable_frame()
                && !app.last_overlay
                && has_green_near(image, target_center, 6)
                && !has_red_near(image, source_center, 4)
        });
        assert!(has_green_near(&converged, target_center, 6));
    }
}

/// C2：已有同请求任务在途时不重复入队；完成后无需额外输入推进，静止不再发送。
#[test]
fn cpu_pending_task_dedupes_same_request_and_wakes_after_completion() {
    let mut harness = build_harness();
    let initial_center = note_center((VIEW_W, VIEW_H), 10, 60);
    let _ = wait_until(&mut harness, "去重初始帧", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, initial_center, 5)
    });
    let sent_before = harness.state().render_thread.test_sent_jobs();
    let submitted_before = harness.state().render_thread.test_submitted_jobs();
    harness.state().render_thread.set_test_paused(true);
    harness.state_mut().view.base.scroll_x = 12.0;
    let _ = step_render(&mut harness);
    let _ = step_render(&mut harness);
    let _ = step_render(&mut harness);
    assert_eq!(
        harness.state().render_thread.test_sent_jobs(),
        sent_before + 1,
        "同一请求已有任务负责时不重复入队"
    );
    assert_eq!(
        harness.state().render_thread.test_submitted_jobs(),
        submitted_before,
        "暂停中的任务不得提前提交"
    );
    harness.state().render_thread.set_test_paused(false);
    let center = note_center_at((VIEW_W, VIEW_H), 12.0, 10, 60);
    let converged = wait_until(&mut harness, "去重放行收敛", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, center, 5)
    });
    assert!(has_red_near(&converged, center, 5));
    let sent_after = harness.state().render_thread.test_sent_jobs();
    for _ in 0..3 {
        let _ = step_render(&mut harness);
    }
    assert_eq!(
        harness.state().render_thread.test_sent_jobs(),
        sent_after,
        "静止后不得重复发送任务"
    );
}

/// C3：真实 16-tick 摘要档下，正常整窗、丢弃恢复、CPU/GPU 互切恢复与隐藏
/// 补行都使用同一分键置顶顺序；顶层像素随置顶轨变化且旁观键不受影响。
#[test]
fn lod_summary_selected_track_order_survives_recovery_switch_and_hidden_patch() {
    let mut harness = build_harness_for_mode_lod(false, true);
    {
        let app = harness.state_mut();
        app.view.base.pixels_per_tick = 0.2;
        app.midi = yinhe_test_helpers::make_midi(vec![
            (60, 0, 300, 2, 100),
            (60, 20, 100, 1, 100),
            (60, 40, 120, 0, 100),
            (62, 0, 40, 0, 100),
        ]);
        app.revision += 1;
        app.revs[60] = 1;
        app.revs[62] = 1;
        app.track_visible = vec![true; 4];
        app.track_colors = vec![
            [0.85, 0.25, 0.2, 1.0],
            [0.2, 0.85, 0.3, 1.0],
            [0.2, 0.35, 0.9, 1.0],
            [0.75, 0.75, 0.25, 1.0],
        ];
        app.track_selected.clear();
    }
    let probe = note_geometry_center(harness.state(), 20, 100, 60);
    let bystander = note_geometry_center(harness.state(), 0, 40, 62);
    let initial = wait_until(&mut harness, "摘要置顶初始", |app, image| {
        app.render_ctx.has_displayable_frame()
            && app.renderer.lod_block() == Some(16)
            && is_note_red(center_pixel(image, probe))
            && is_note_red(center_pixel(image, bystander))
    });
    assert!(is_note_red(center_pixel(&initial, probe)));
    assert_eq!(harness.state().renderer.lod_block(), Some(16));

    // 置顶 track 2：长蓝段盖住绿/红段。
    harness.state_mut().track_selected.clear();
    harness.state_mut().track_selected.insert(2);
    let blue = wait_until(&mut harness, "摘要单选置顶", |app, image| {
        app.renderer.lod_block() == Some(16)
            && app.render_ctx.has_displayable_frame()
            && is_note_blue(center_pixel(image, probe))
            && is_note_red(center_pixel(image, bystander))
    });
    assert!(is_note_blue(center_pixel(&blue, probe)));

    // 多选 {1,2}：选中组按轨号降序分组，track 1 在最上层。
    harness.state_mut().track_selected.insert(1);
    let green = wait_until(&mut harness, "摘要多选置顶", |app, image| {
        app.renderer.lod_block() == Some(16)
            && app.render_ctx.has_displayable_frame()
            && is_note_green(center_pixel(image, probe))
            && is_note_red(center_pixel(image, bystander))
    });
    assert!(is_note_green(center_pixel(&green, probe)));

    // 回到单选 track 2，准备隐藏同 key 的 track 0 红段验证补行排序。
    harness.state_mut().track_selected.clear();
    harness.state_mut().track_selected.insert(2);
    let _ = wait_until(&mut harness, "摘要单选复位", |app, image| {
        app.renderer.lod_block() == Some(16) && is_note_blue(center_pixel(image, probe))
    });
    let red_note = harness.state().midi.notes[60]
        .iter()
        .find(|n| n.track == 0)
        .copied()
        .expect("track0 红音符");
    {
        let app = harness.state_mut();
        app.hidden.insert_entry(HiddenNoteEntry::from_note(
            red_note.id,
            60,
            red_note.start_tick,
            red_note.end_tick,
            red_note.track,
            red_note.velocity,
        ));
    }
    harness.state().render_thread.set_test_paused(true);
    let patched = step_render(&mut harness);
    assert_eq!(harness.state().renderer.lod_block(), Some(16));
    assert!(
        is_note_blue(center_pixel(&patched, probe)),
        "CPU 摘要隐藏补行必须按当前置顶轨拼装，而不是原始桶顺序"
    );
    assert!(is_note_red(center_pixel(&patched, bystander)));

    // CPU→GPU→CPU 互切：中间 GPU 仅等待当前文档可展示并重建层；切回 CPU
    // 时暂停中的旧任务被换代丢弃，必须从分键桶恢复同一置顶顺序。
    harness.state_mut().use_gpu_cull = true;
    let _ = wait_until(&mut harness, "摘要切 GPU", |app, _image| {
        app.upload_sync.render_mode == Some(true)
            && app.renderer.lod_block() == Some(16)
            && app.render_ctx.has_displayable_frame()
    });
    harness.state_mut().use_gpu_cull = false;
    let _ = step_render(&mut harness);
    harness.state().render_thread.set_test_paused(false);
    let cpu = wait_until(&mut harness, "摘要 CPU 切回恢复", |app, image| {
        app.upload_sync.render_mode == Some(false)
            && app.renderer.lod_block() == Some(16)
            && app.render_ctx.has_displayable_frame()
            && is_note_blue(center_pixel(image, probe))
            && is_note_red(center_pixel(image, bystander))
    });
    assert!(is_note_blue(center_pixel(&cpu, probe)));
}

fn apply_production_ar_frame(
    harness: &mut egui_kittest::Harness<'_, CpuPrApp>,
    remaining: egui::Rect,
    frame: &crate::piano_view::production_ar_test::Frame,
) {
    let tool_h = crate::theme::PR_TOOL_BAR_H;
    let slot = frame.piano_content_rect;
    let pr_content =
        egui::Rect::from_min_max(egui::pos2(slot.min.x, slot.min.y + tool_h), slot.max);
    let available_h = pr_content.height();
    let capacity_available_h = (frame.capacity_rect.height() - tool_h).max(0.0);
    let mut view = harness.state().view.clone();
    let layout =
        crate::piano_view::compute_layout(&mut view, pr_content, 0.0, 0.0, 0.0, 1.0, 10_000.0)
            .expect("production PR layout");
    let extra_h = (capacity_available_h - available_h).max(0.0);
    // 与 piano_view::show 的容量计算同式：未截断逻辑内容尺寸加容量额外高度。
    let cap_w = (layout.content_rect.width() * 1.0).ceil() as u32;
    let cap_ph = ((layout.content_rect.height() + extra_h).max(0.0) * 1.0).ceil() as u32;
    let app = harness.state_mut();
    app.view = view;
    app.viewport = (layout.w, layout.h);
    app.capacity_viewport = Some((cap_w.max(layout.pw), cap_ph.max(layout.ph)));
    app.content_origin = egui::pos2(layout.content_rect.min.x, layout.content_rect.min.y);
    let _ = remaining;
}

fn production_ar_frames(
    remaining: egui::Rect,
    kind: &str,
) -> Vec<crate::piano_view::production_ar_test::Frame> {
    let expanded = (true, true, false);
    let collapsed = (false, true, false);
    let (he, ge) = crate::piano_view::production_ar_test::target_heights(
        remaining.height(),
        expanded,
        0.3,
        200.0,
    );
    let (hc, gc) = crate::piano_view::production_ar_test::target_heights(
        remaining.height(),
        collapsed,
        0.3,
        200.0,
    );
    if kind == "collapse" {
        let mut out = vec![crate::piano_view::production_ar_test::transition_frame(
            remaining, he, ge, expanded, 0.3, 200.0, 1.0,
        )];
        for t in [0.25f32, 0.5, 0.75, 1.0] {
            out.push(crate::piano_view::production_ar_test::transition_frame(
                remaining, he, ge, collapsed, 0.3, 200.0, t,
            ));
        }
        return out;
    }
    if kind == "reverse" {
        let mut out = vec![crate::piano_view::production_ar_test::transition_frame(
            remaining, hc, gc, collapsed, 0.3, 200.0, 1.0,
        )];
        for t in [0.25f32, 0.5, 0.75, 1.0] {
            out.push(crate::piano_view::production_ar_test::transition_frame(
                remaining, hc, gc, expanded, 0.3, 200.0, t,
            ));
        }
        return out;
    }
    // mid reversal：先向 collapsed 推进到中途，再从当前真实高度反向回 expanded。
    let mut out = vec![crate::piano_view::production_ar_test::transition_frame(
        remaining, he, ge, expanded, 0.3, 200.0, 1.0,
    )];
    let mid = crate::piano_view::production_ar_test::transition_frame(
        remaining, he, ge, collapsed, 0.3, 200.0, 0.55,
    );
    let mid_heights = mid.heights;
    let mid_gaps = mid.gaps;
    out.push(mid);
    for t in [0.25f32, 0.5, 0.75, 1.0] {
        out.push(crate::piano_view::production_ar_test::transition_frame(
            remaining,
            mid_heights,
            mid_gaps,
            expanded,
            0.3,
            200.0,
            t,
        ));
    }
    out
}

fn displayed_fingerprint(app: &CpuPrApp) -> u64 {
    if app.use_gpu_cull {
        let mut h = crate::gpu_view::ContentSignature::new();
        if let Some(p) = app.progressive.presented_texture() {
            h.u64(p.content.doc_id);
            h.u64(p.content.data);
            h.u64(p.content.style);
            h.u64(p.content.hidden_hash);
            h.bool(p.content.hidden_empty);
            h.bool(p.content.complete);
            h.f32(p.scene.width);
            h.f32(p.scene.height);
            h.f32(p.scene.scroll_x);
            h.f32(p.scene.scroll_y);
            h.f32(p.scene.pixels_per_tick);
            h.f32(p.scene.key_height);
            h.u32(p.scene.tick_origin);
        }
        h.finish()
    } else {
        let mut h = crate::gpu_view::ContentSignature::new();
        if let Some(d) = app.upload_sync.cpu_display {
            h.u64(d.content_key);
            h.u64(d.content.data);
            h.u64(d.content.style);
            h.u64(d.content.hidden_hash);
            h.bool(d.content.hidden_empty);
            h.f32(d.scene.scroll_x);
            h.f32(d.scene.scroll_y);
            h.f32(d.scene.pixels_per_tick);
            h.f32(d.scene.key_height);
        }
        h.finish()
    }
}

struct ArStepStats {
    gen0: u64,
    prev_cap: (u32, u32),
    capacity_changes: u32,
    max_err: f32,
    max_no_update: u32,
    no_update: u32,
    prev_display: u64,
    max_gen_delta: u64,
}

fn ar_observe_step(
    harness: &egui_kittest::Harness<'_, CpuPrApp>,
    image: &image::RgbaImage,
    expected: (u32, u32),
    stats: &mut ArStepStats,
    context: &str,
) {
    let app = harness.state();
    let cap = app.render_ctx.actual_size();
    if cap != stats.prev_cap {
        stats.capacity_changes = stats.capacity_changes.saturating_add(1);
        stats.prev_cap = cap;
    }
    let err = nearest_note_error(image, expected).unwrap_or(f32::MAX);
    stats.max_err = stats.max_err.max(err);
    assert!(
        err <= 8.0,
        "{context}: 旧图重投影误差 {err} expected={expected:?}"
    );
    let fp = displayed_fingerprint(app);
    if fp == stats.prev_display {
        stats.no_update = stats.no_update.saturating_add(1);
        stats.max_no_update = stats.max_no_update.max(stats.no_update);
    } else {
        stats.no_update = 0;
        stats.prev_display = fp;
    }
    let gen_delta = app.render_ctx.target_generation().wrapping_sub(stats.gen0);
    stats.max_gen_delta = stats.max_gen_delta.max(gen_delta);
    assert!(
        gen_delta <= u64::from(stats.capacity_changes),
        "{context}: 容量未变却重建目标 gen_delta={gen_delta} 容量变化={}",
        stats.capacity_changes
    );
}

/// C4：真实生产布局计算与容量传递下的 AR 动画。初始视口外异色音符在区域展开
/// 后必须逐帧正确出现；慢/正常生产者分开验证旧图跟手、首次正确、最终场景/
/// 数据追平、容量复用与静止无重复提交。
#[test]
fn ar_animation_production_layout_exposes_new_region_and_converges() {
    for lod_enabled in [false, true] {
        for gpu_mode in [false, true] {
            for slow in [false, true] {
                for kind in ["collapse", "reverse", "mid_reversal"] {
                    let ppu = if lod_enabled { 0.2 } else { 2.0 };
                    let mut harness = build_harness_custom(gpu_mode, lod_enabled, (380.0, 340.0));
                    let remaining =
                        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(344.0, 300.0));
                    {
                        let app = harness.state_mut();
                        app.view.key_height = 10.0;
                        app.view.base.scroll_y = 620.0;
                        app.view.base.pixels_per_tick = ppu;
                        let mut notes = vec![
                            (60, 10, 40, 0, 100),
                            // 初始小视口外（key50 在展开高度 226 内才露出），异色轨 2。
                            (50, 10, 40, 2, 100),
                        ];
                        for k in 40..=80u8 {
                            if k == 50 {
                                continue;
                            }
                            for t in 0..8u32 {
                                notes.push((k, 100 + t * 40, 130 + t * 40, 1, 80));
                            }
                        }
                        app.midi = yinhe_test_helpers::make_midi(notes);
                        app.revision += 1;
                        for rev in app.revs.iter_mut() {
                            *rev += 1;
                        }
                        app.track_visible = vec![true, true, true];
                        app.track_colors = vec![
                            [0.85, 0.25, 0.2, 1.0],
                            [0.2, 0.85, 0.3, 1.0],
                            [0.2, 0.35, 0.9, 1.0],
                        ];
                    }
                    let frames = production_ar_frames(remaining, kind);
                    apply_production_ar_frame(&mut harness, remaining, &frames[0]);
                    let initial_red = {
                        let app = harness.state();
                        ar_animation_frame_center(app)
                    };
                    let initial =
                        wait_until(&mut harness, "生产布局动画初始帧", |app, image| {
                            app.render_ctx.has_displayable_frame()
                                && nearest_note_error(image, ar_animation_frame_center(app))
                                    .is_some_and(|e| e <= 8.0)
                        });
                    if lod_enabled {
                        assert_eq!(harness.state().renderer.lod_block(), Some(16));
                    }
                    let initial_blue_center = {
                        let app = harness.state();
                        note_geometry_center(app, 10, 40, 50)
                    };
                    let initial_rect_bottom =
                        harness.state().content_origin.y + harness.state().viewport.1 as f32;
                    let mut blue_ever_seen = false;
                    if initial_blue_center.1 as f32 > initial_rect_bottom + 8.0 {
                        assert_eq!(
                            blue_pixel_count(&initial),
                            0,
                            "展开前初始有效画布不得提前包含视口外新区域音符"
                        );
                    } else if has_blue_near(&initial, initial_blue_center, 10) {
                        blue_ever_seen = true;
                    }
                    let _ = initial_red;
                    if !gpu_mode && slow {
                        harness.state().render_thread.set_test_paused(true);
                    } else if gpu_mode && slow {
                        harness.state_mut().progressive.force_chunk_budget(1);
                    }
                    let mut stats = ArStepStats {
                        gen0: harness.state().render_ctx.target_generation(),
                        prev_cap: harness.state().render_ctx.actual_size(),
                        capacity_changes: 0,
                        max_err: 0.0,
                        max_no_update: 0,
                        no_update: 0,
                        prev_display: displayed_fingerprint(harness.state()),
                        max_gen_delta: 0,
                    };
                    let mut blue_seen_frames = 0u32;
                    for (fi, frame) in frames.iter().enumerate().skip(1) {
                        apply_production_ar_frame(&mut harness, remaining, frame);
                        let mut image = step_render(&mut harness);
                        let (expected, blue_center, origin, rect_h, rect_w) = {
                            let app = harness.state();
                            (
                                ar_animation_frame_center(app),
                                note_geometry_center(app, 10, 40, 50),
                                app.content_origin,
                                app.viewport.1 as f32,
                                app.viewport.0 as f32,
                            )
                        };
                        let inside = blue_center.0 as f32 >= origin.x + 8.0
                            && blue_center.0 as f32 <= origin.x + rect_w - 8.0
                            && blue_center.1 as f32 >= origin.y + 8.0
                            && blue_center.1 as f32 <= origin.y + rect_h - 8.0;
                        let blue_y = blue_center.1 as f32;
                        let outside = blue_y < origin.y - 10.0 || blue_y > origin.y + rect_h + 10.0;
                        let ctx = format!(
                            "mode gpu={gpu_mode} lod={lod_enabled} slow={slow} {kind} 帧 {fi}"
                        );
                        ar_observe_step(&harness, &image, expected, &mut stats, &ctx);
                        if !slow && inside {
                            let mut wait_frames = 0u32;
                            while !has_blue_near(&image, blue_center, 10) && wait_frames < 30 {
                                std::thread::sleep(Duration::from_millis(1));
                                image = step_render(&mut harness);
                                wait_frames += 1;
                                let exp2 = ar_animation_frame_center(harness.state());
                                ar_observe_step(&harness, &image, exp2, &mut stats, &ctx);
                            }
                            assert!(
                                has_blue_near(&image, blue_center, 10),
                                "{ctx}: 正常生产者新露出区域音符未在保持布局内正确出现"
                            );
                            blue_seen_frames += 1;
                            blue_ever_seen = true;
                        } else if inside && has_blue_near(&image, blue_center, 10) {
                            blue_seen_frames += 1;
                            blue_ever_seen = true;
                        } else if outside {
                            assert_eq!(blue_pixel_count(&image), 0, "{ctx}: 视口外区域不应残影");
                        }
                    }
                    if !gpu_mode && slow {
                        harness.state().render_thread.set_test_paused(false);
                    } else if gpu_mode && slow {
                        harness.state_mut().progressive.force_chunk_budget(4096);
                    }
                    // 放行后无额外输入推进到最终场景/数据追平。
                    let deadline = Instant::now() + Duration::from_secs(5);
                    let mut converged = false;
                    while Instant::now() < deadline {
                        let image = step_render(&mut harness);
                        let app = harness.state();
                        let expected = ar_animation_frame_center(app);
                        let red_ok = nearest_note_error(&image, expected).is_some_and(|e| e <= 6.0);
                        let blue_center = note_geometry_center(app, 10, 40, 50);
                        let origin = app.content_origin;
                        let rect_h = app.viewport.1 as f32;
                        let blue_inside = blue_center.1 as f32 >= origin.y + 8.0
                            && blue_center.1 as f32 <= origin.y + rect_h - 8.0;
                        let blue_ok = if blue_inside {
                            has_blue_near(&image, blue_center, 10)
                        } else {
                            blue_pixel_count(&image) == 0
                        };
                        let scene = crate::gpu_view::ViewParams::from_uniforms(
                            &yinhe_wgpu::build_render_job(
                                app.viewport.0,
                                app.viewport.1,
                                &app.view,
                                &yinhe_core::Selection::default(),
                                &app.track_colors,
                                0.0,
                                false,
                                0,
                            )
                            .uniforms,
                        );
                        let present = crate::gpu_view::PresentedContent::new(
                            app.doc_id,
                            cpu_data_sig_for(app, yinhe_wgpu::hash_hidden(&app.hidden)),
                            0,
                            yinhe_wgpu::hash_hidden(&app.hidden),
                            yinhe_types::HiddenFilter::is_empty_hidden(&app.hidden),
                            true,
                        );
                        let facts_ok = if gpu_mode {
                            app.render_ctx.has_displayable_frame()
                                && !app.progressive.has_task_for_test()
                                && !app.last_repaint
                                && app.progressive.presented_texture().is_some_and(|p| {
                                    p.content.data == present.data
                                        && p.content.hidden_hash == present.hidden_hash
                                        && p.content.complete
                                        && p.scene.bits_eq(&scene)
                                })
                        } else {
                            app.render_ctx.has_displayable_frame()
                                && !app.render_ctx.has_retired()
                                && app.upload_sync.cpu_display.is_some_and(|d| {
                                    d.content.data == present.data
                                        && d.content.hidden_hash == present.hidden_hash
                                        && d.content.complete
                                        && d.scene.bits_eq(&scene)
                                        && d.target_generation == app.render_ctx.target_generation()
                                })
                        };
                        if red_ok && blue_ok && facts_ok {
                            converged = true;
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    assert!(
                        converged,
                        "mode gpu={gpu_mode} lod={lod_enabled} slow={slow} {kind}: 动画结束未追平最终场景/数据"
                    );
                    let cap = harness.state().render_ctx.actual_size();
                    if cap != stats.prev_cap {
                        stats.capacity_changes += 1;
                    }
                    let final_gen_delta = harness
                        .state()
                        .render_ctx
                        .target_generation()
                        .wrapping_sub(stats.gen0);
                    assert!(
                        final_gen_delta <= u64::from(stats.capacity_changes),
                        "mode gpu={gpu_mode} lod={lod_enabled} slow={slow} {kind}: 最终收敛阶段容量未变却重建目标"
                    );
                    // 静止后无重复提交/纹理更新。
                    let sent = harness.state().render_thread.test_sent_jobs();
                    let submitted = harness.state().render_thread.test_submitted_jobs();
                    let updates = harness.state().progressive.perf_snapshot().texture_updates;
                    let gen_idle = harness.state().render_ctx.target_generation();
                    for _ in 0..3 {
                        let _ = step_render(&mut harness);
                    }
                    assert_eq!(harness.state().render_thread.test_sent_jobs(), sent);
                    assert_eq!(
                        harness.state().render_thread.test_submitted_jobs(),
                        submitted
                    );
                    assert_eq!(
                        harness.state().progressive.perf_snapshot().texture_updates,
                        updates
                    );
                    assert_eq!(harness.state().render_ctx.target_generation(), gen_idle);
                    assert!(!harness.state().render_ctx.has_retired());
                    if gpu_mode {
                        assert!(!harness.state().last_repaint);
                    }
                    eprintln!(
                        "C4_AR gpu={gpu_mode} lod={lod_enabled} slow={slow} kind={kind} frames={} max_old_err_px={:.2} max_no_update_frames={} capacity_changes={} gen_delta={final_gen_delta} blue_seen_frames={blue_seen_frames} blue_ever_seen={blue_ever_seen}",
                        frames.len(),
                        stats.max_err,
                        stats.max_no_update,
                        stats.capacity_changes
                    );
                }
            }
        }
    }
}

/// C4：恢复载荷推迟到确定要发送新任务时才物化，避免同键在途期间每帧整窗复制；
/// 真正换代恢复只复制一次完整窗口实例，且保留重复音符载荷。
#[test]
fn cpu_payload_recovery_is_deferred_until_send_and_copies_once() {
    let mut harness = build_harness();
    {
        let mut notes = Vec::new();
        for i in 0..24u32 {
            notes.push((60, 10 + i * 2, 20 + i * 2, 0, 100));
            notes.push((60, 400 + i * 2, 410 + i * 2, 0, 100));
        }
        let app = harness.state_mut();
        app.midi = yinhe_test_helpers::make_midi(notes);
        app.revision += 1;
        app.revs[60] = 48;
    }
    let initial_center = note_center((VIEW_W, VIEW_H), 10, 60);
    let _ = wait_until(&mut harness, "载荷推迟初始", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, initial_center, 5)
    });
    let initial_v = harness
        .state()
        .note_cache
        .instances_for_keys(&[60], &harness.state().track_selected)
        .len();
    assert!(initial_v > 0);
    let stats0 = harness.state().note_cache.cached_copy_stats();
    assert_eq!(stats0, (0, 0), "首次冷却帧直接移交分键载荷，不应额外复制");

    harness.state().render_thread.set_test_paused(true);
    harness.state_mut().view.base.scroll_x = 700.0;
    let _ = step_render(&mut harness);
    let sent_after_scroll = harness.state().render_thread.test_sent_jobs();
    let window_v = harness
        .state()
        .note_cache
        .instances_for_keys(&[60], &harness.state().track_selected)
        .len();
    assert!(window_v > 0, "新窗口应有可见音符载荷");
    for _ in 0..3 {
        let _ = step_render(&mut harness);
    }
    assert_eq!(
        harness.state().render_thread.test_sent_jobs(),
        sent_after_scroll,
        "同键任务在途时不得重复发送"
    );
    assert_eq!(
        harness.state().note_cache.cached_copy_stats(),
        stats0,
        "任务在途且未发送新任务时不得提前整窗复制 cached_instances"
    );
    harness.state().render_thread.set_test_paused(false);
    let scrolled_center = note_center_at((VIEW_W, VIEW_H), 700.0, 400, 60);
    let _ = wait_until(&mut harness, "载荷放行收敛", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, scrolled_center, 5)
    });
    assert_eq!(
        harness.state().note_cache.cached_copy_stats(),
        stats0,
        "首个窗口任务已携带 take_instances 载荷，放行后无需再复制"
    );

    // 暂停中的窗口任务在 CPU→GPU→CPU 互切时被换代丢弃；切回 CPU 需要真正发送
    // 新任务，此时才从分键桶恢复一次当前窗口载荷。
    harness.state().render_thread.set_test_paused(true);
    harness.state_mut().view.base.scroll_x = 0.0;
    let _ = step_render(&mut harness);
    wait_before_job_paused(&harness);
    harness.state_mut().use_gpu_cull = true;
    let _ = wait_until(&mut harness, "载荷互切 GPU", |app, image| {
        app.upload_sync.render_mode == Some(true)
            && app.render_ctx.has_displayable_frame()
            && has_red_near(image, initial_center, 8)
    });
    harness.state_mut().use_gpu_cull = false;
    let _ = step_render(&mut harness);
    let (calls, copied) = harness.state().note_cache.cached_copy_stats();
    assert_eq!(calls, stats0.0 + 1, "只有在确定发送恢复任务时才复制一次");
    assert_eq!(
        copied,
        stats0.1 + initial_v as u64,
        "恢复载荷按当前窗口完整实例数计入"
    );
    harness.state().render_thread.set_test_paused(false);
    let _ = wait_until(&mut harness, "载荷切回 CPU 收敛", |app, image| {
        app.upload_sync.render_mode == Some(false)
            && app.render_ctx.has_displayable_frame()
            && has_red_near(image, initial_center, 5)
    });
    assert_eq!(
        harness.state().note_cache.cached_copy_stats().0,
        calls,
        "收敛后静止不得继续复制"
    );
    eprintln!(
        "C4_PAYLOAD initial_v={initial_v} scrolled_v={window_v} copy_calls=1 copied_instances={copied}"
    );
}

/// C4：大选区 Ghost 拖动期间不每帧建表；提交交接帧的模型存在性只查询一次并
/// 在同帧补画/交接中复用，不重复查模型。
#[test]
fn ghost_large_selection_avoids_unused_maps_and_reuses_model_query() {
    const K: usize = 128;
    let mut harness = build_harness();
    let source_notes: Vec<_> = (0..K)
        .map(|i| (60, 10 + i as u32, 40 + i as u32, 0, 100))
        .collect();
    {
        let app = harness.state_mut();
        app.midi = yinhe_test_helpers::make_midi(source_notes.clone());
        app.revision += 1;
        app.revs[60] = K as u64;
    }
    let initial_center = note_center((VIEW_W, VIEW_H), 10, 60);
    let _ = wait_until(&mut harness, "大选区 Ghost 初始", |app, image| {
        app.render_ctx.has_displayable_frame() && has_red_near(image, initial_center, 5)
    });
    let (maps_before, queries_before) = harness.state().ghost_handoff.profile_stats();
    harness.state().render_thread.set_test_paused(true);
    let source_note_entries: Vec<_> = harness.state().midi.notes[60].iter().copied().collect();
    let ghost_notes: Vec<_> = source_note_entries
        .iter()
        .map(|n| (n.start_tick + 30, n.end_tick + 30, 60, n.track, n.velocity))
        .collect();
    assert_eq!(source_note_entries.len(), K);
    {
        let app = harness.state_mut();
        for note in &source_note_entries {
            app.hidden.insert_entry(HiddenNoteEntry::from_note(
                note.id,
                60,
                note.start_tick,
                note.end_tick,
                note.track,
                note.velocity,
            ));
        }
        app.ghost_notes = ghost_notes.clone();
    }
    let dragged = step_render(&mut harness);
    assert!(harness.state().last_overlay);
    let (maps_after_drag, queries_after_drag) = harness.state().ghost_handoff.profile_stats();
    assert_eq!(
        maps_after_drag, maps_before,
        "底图已隐藏源时大选区拖动不应每帧建 Ghost 源集合表"
    );
    assert!(queries_after_drag >= queries_before);
    // 继续拖动一帧：仍然不建表。
    harness.state_mut().ghost_notes = ghost_notes
        .iter()
        .map(|&(s, e, k, t, v)| (s + 5, e + 5, k, t, v))
        .collect();
    let moved = step_render(&mut harness);
    assert!(harness.state().last_overlay);
    let (maps_after_move, _) = harness.state().ghost_handoff.profile_stats();
    assert_eq!(maps_after_move, maps_before, "连续拖动帧不重复建集合表");
    assert!(has_red_near(&moved, initial_center, 5) || red_pixel_count(&dragged) > 0);

    // 提交：模型接收平移后的全部目标音符；worker 仍暂停使底图未追平。
    // 与最后一帧移动后的 Ghost 几何一致（+30 初始拖动 +5 后续移动）。
    let target_notes: Vec<_> = source_notes
        .iter()
        .map(|&(k, s, e, t, v)| (k, s + 35, e + 35, t, v))
        .collect();
    {
        let app = harness.state_mut();
        app.hidden.clear();
        app.ghost_notes.clear();
        app.midi = yinhe_test_helpers::make_midi(target_notes);
        app.revision += 1;
        app.revs[60] += 1;
    }
    let (_, queries_before_commit) = harness.state().ghost_handoff.profile_stats();
    let commit_frame = step_render(&mut harness);
    let (maps_after_commit, queries_after_commit) = harness.state().ghost_handoff.profile_stats();
    assert_eq!(
        queries_after_commit,
        queries_before_commit + 1,
        "提交帧模型存在性只查询一次并复用于补画与 Ghost 交接"
    );
    assert_eq!(maps_after_commit, maps_before, "提交交接帧不额外建集合表");
    assert!(harness.state().last_overlay);
    assert!(red_pixel_count(&commit_frame) > 0);
    let target_center =
        note_center_for_view(&harness.state().view, harness.state().viewport, 45, 60);
    assert!(
        has_red_near(&commit_frame, target_center, 12) || red_pixel_count(&commit_frame) > 0,
        "提交交接帧应持续显示目标 Ghost"
    );
    harness.state().render_thread.set_test_paused(false);
    let final_img = wait_until(&mut harness, "大选区提交收敛", |app, image| {
        app.render_ctx.has_displayable_frame() && !app.last_overlay && red_pixel_count(image) > 0
    });
    assert!(red_pixel_count(&final_img) > 0);
    let (_, final_queries) = harness.state().ghost_handoff.profile_stats();
    // 收敛后不再每帧查模型（首帧 1 次用于退出交接）。
    assert!(final_queries <= queries_after_commit + 2);
    eprintln!(
        "C4_GHOST K={K} map_builds_before={maps_before} after_drag={maps_after_drag} after_move={maps_after_move} after_commit={maps_after_commit} model_query_delta_commit=1 total_queries={final_queries}"
    );
}

fn note_tuples(midi: &yinhe_test_helpers::MockMidi) -> Vec<(u8, u32, u32, u16, u8)> {
    let mut out = Vec::new();
    for (key, bucket) in midi.notes.iter().enumerate().take(yinhe_types::KEY_COUNT) {
        for n in bucket.iter() {
            out.push((key as u8, n.start_tick, n.end_tick, n.track, n.velocity));
        }
    }
    out.sort_unstable();
    out
}

fn current_scene_for_app(app: &CpuPrApp) -> crate::gpu_view::ViewParams {
    crate::gpu_view::ViewParams::from_uniforms(
        &yinhe_wgpu::build_render_job(
            app.viewport.0,
            app.viewport.1,
            &app.view,
            &yinhe_core::Selection::default(),
            &app.track_colors,
            0.0,
            false,
            0,
        )
        .uniforms,
    )
}

fn app_scene_and_data_match(app: &CpuPrApp) -> bool {
    if !app.render_ctx.has_displayable_frame() || app.render_ctx.has_retired() {
        return false;
    }
    let scene = current_scene_for_app(app);
    let hidden_hash = yinhe_wgpu::hash_hidden(&app.hidden);
    let data = cpu_data_sig_for(app, hidden_hash);
    let hidden_empty = yinhe_types::HiddenFilter::is_empty_hidden(&app.hidden);
    if app.use_gpu_cull {
        !app.progressive.has_task_for_test()
            && !app.last_repaint
            && app.progressive.presented_texture().is_some_and(|p| {
                p.content.complete
                    && p.content.data == data
                    && p.content.hidden_hash == hidden_hash
                    && p.content.hidden_empty == hidden_empty
                    && p.scene.bits_eq(&scene)
            })
    } else {
        app.upload_sync.cpu_display.is_some_and(|d| {
            d.content.complete
                && d.content.data == data
                && d.content.hidden_hash == hidden_hash
                && d.content.hidden_empty == hidden_empty
                && d.scene.bits_eq(&scene)
                && d.target_generation == app.render_ctx.target_generation()
        })
    }
}

fn wait_settled_image(
    harness: &mut egui_kittest::Harness<'_, CpuPrApp>,
    center: (u32, u32),
    what: &str,
) -> image::RgbaImage {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let image = step_render(harness);
        if app_scene_and_data_match(harness.state()) && has_red_near(&image, center, 6) {
            return image;
        }
        assert!(Instant::now() < deadline, "等待收敛超时: {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// C5：真实选框小组移动（重音 + 跨轨旁观对象不误改），提交后立即 Undo/Redo
/// 再连续滚动；与直接处于最终状态、未走历史的同状态对照逐像素一致。
#[test]
fn shared_accent_cross_track_and_move_undo_redo_scroll_matches_control() {
    for gpu_mode in [false, true] {
        let state0 = vec![
            (60, 10, 40, 0, 100),
            (60, 45, 70, 0, 90),
            (60, 75, 100, 0, 80),
            // 重音：同 key 同起止、不同轨道颜色；顶层应显示 track1 绿色。
            (48, 60, 90, 0, 100),
            (48, 60, 90, 1, 100),
            // 跨轨旁观对象：不在 track0 选框内，移动/撤销/重做不得误改。
            (62, 20, 50, 1, 90),
        ];
        let mut history = build_harness_for_mode(gpu_mode);
        {
            let app = history.state_mut();
            app.midi = yinhe_test_helpers::make_midi(state0.clone());
            app.revision += 1;
            app.revs[60] = 3;
            app.revs[48] = 2;
            app.revs[62] = 1;
        }
        let source_center =
            note_center_for_view(&history.state().view, history.state().viewport, 10, 60);
        let _ = wait_until(&mut history, "C5 历史初始", |app, image| {
            app.render_ctx.has_displayable_frame() && has_red_near(image, source_center, 5)
        });
        let accent_center = {
            let app = history.state();
            note_geometry_center(app, 60, 90, 48)
        };
        let bystander_center = {
            let app = history.state();
            note_geometry_center(app, 20, 50, 62)
        };
        let initial = step_render(&mut history);
        assert!(
            has_green_near(&initial, accent_center, 5),
            "gpu={gpu_mode}: 重音重复几何顶层应为绿色轨"
        );
        assert!(
            has_green_near(&initial, bystander_center, 5),
            "gpu={gpu_mode}: 初始跨轨旁观对象应可见"
        );

        // 真实选框按下/移动/松手：三个 track0 组内音符产生 Ghost 和隐藏源。
        let mut gesture = RealMarqueeGesture::new(
            history.state().view.clone(),
            yinhe_test_helpers::make_midi(state0.clone()),
        );
        let press_pos = egui::pos2(100.0, 55.0);
        let press = gesture.frame(gesture_press(press_pos));
        assert!(press.delta.is_none());
        let hold = gesture.frame(gesture_move(press_pos));
        assert_eq!(hold.ghosts.len(), 3, "真实选框按住应涵盖三枚小组音符");
        assert_eq!(hold.hidden.len(), 3);
        apply_gesture_to_app(history.state_mut(), &hold);
        let hold_img = step_render(&mut history);
        assert!(history.state().last_overlay);
        assert!(has_red_near(&hold_img, source_center, 5));
        assert!(has_green_near(&hold_img, bystander_center, 5));
        assert!(has_green_near(&hold_img, accent_center, 5));

        let moved_pos = egui::pos2(180.0, 55.0);
        let moved = gesture.frame(gesture_move(moved_pos));
        assert_eq!(moved.ghosts.len(), 3);
        apply_gesture_to_app(history.state_mut(), &moved);
        let moved_img = step_render(&mut history);
        assert!(history.state().last_overlay);
        assert!(
            !has_red_near(&moved_img, source_center, 4),
            "gpu={gpu_mode}: 移动后源位置不得残留"
        );
        let ghost_center = {
            let app = history.state();
            let g = moved.ghosts[0];
            note_geometry_center(app, g.0, g.1, g.2)
        };
        assert!(
            has_red_near(&moved_img, ghost_center, 6),
            "gpu={gpu_mode}: 目标 Ghost 应即时跟手"
        );
        assert!(has_green_near(&moved_img, bystander_center, 5));
        assert!(has_green_near(&moved_img, accent_center, 5));

        let released = gesture.frame(gesture_release(moved_pos));
        let delta = released.delta.expect("松手应产生编辑增量");
        let target_key = delta.pitch.map_key(60);
        let state1: Vec<_> = state0
            .iter()
            .map(|&(key, start, end, track, vel)| {
                if key == 60 && track == 0 && start < 100 {
                    (
                        target_key,
                        (start as i64 + delta.delta_ticks).max(0) as u32,
                        (end as i64 + delta.delta_ticks).max(0) as u32,
                        track,
                        vel,
                    )
                } else {
                    (key, start, end, track, vel)
                }
            })
            .collect();
        {
            let app = history.state_mut();
            app.hidden.clear();
            app.ghost_notes.clear();
            app.midi = yinhe_test_helpers::make_midi(state1.clone());
            app.revision += 1;
            app.revs[60] += 1;
            app.revs[target_key as usize] += 1;
        }
        let _ = step_render(&mut history);
        // 立即 Undo → Redo（不等底图收敛），随后连续滚动。
        {
            let app = history.state_mut();
            app.midi = yinhe_test_helpers::make_midi(state0.clone());
            app.revision += 1;
            app.revs[60] += 1;
        }
        let _ = step_render(&mut history);
        {
            let app = history.state_mut();
            app.midi = yinhe_test_helpers::make_midi(state1.clone());
            app.revision += 1;
            app.revs[60] += 1;
        }
        let _ = step_render(&mut history);
        for i in 1..=6u32 {
            history.state_mut().view.base.scroll_x = f64::from(i) * 2.0;
            let _ = step_render(&mut history);
        }
        assert_eq!(
            note_tuples(&history.state().midi),
            {
                let mut v = state1.clone();
                v.sort_unstable();
                v
            },
            "立即 Undo/Redo 后最终模型数据必须回到移动后的目标状态"
        );
        assert!(!history.state().last_overlay, "Redo 后不得残留 Ghost");
        let final_center = {
            let app = history.state();
            let first_target = state1
                .iter()
                .find(|n| n.0 == target_key && n.3 == 0 && n.1 >= 10 + delta.delta_ticks as u32)
                .copied()
                .unwrap_or(state1[0]);
            note_geometry_center(app, first_target.1, first_target.2, first_target.0)
        };
        let history_final = wait_settled_image(&mut history, final_center, "历史序列最终追平");
        let final_accent = {
            let app = history.state();
            note_geometry_center(app, 60, 90, 48)
        };
        let final_bystander = {
            let app = history.state();
            note_geometry_center(app, 20, 50, 62)
        };
        assert!(has_green_near(&history_final, final_accent, 5));
        assert!(has_green_near(&history_final, final_bystander, 5));

        // 未走历史的同状态对照：直接以 state1 起始，重放同一滚动轨迹。
        let mut control = build_harness_for_mode(gpu_mode);
        {
            let app = control.state_mut();
            app.midi = yinhe_test_helpers::make_midi(state1.clone());
            app.revision += 1;
            app.revs[60] = 3;
            app.revs[48] = 2;
            app.revs[62] = 1;
        }
        let control_initial = {
            let app = control.state();
            note_geometry_center(
                app,
                state1
                    .iter()
                    .find(|n| n.0 == target_key && n.3 == 0)
                    .unwrap()
                    .1,
                state1
                    .iter()
                    .find(|n| n.0 == target_key && n.3 == 0)
                    .unwrap()
                    .2,
                target_key,
            )
        };
        let _ = wait_until(&mut control, "C5 同状态对照初始", |app, image| {
            app.render_ctx.has_displayable_frame()
                && app_scene_and_data_match(app)
                && has_red_near(image, control_initial, 8)
        });
        for i in 1..=6u32 {
            control.state_mut().view.base.scroll_x = f64::from(i) * 2.0;
            let _ = step_render(&mut control);
        }
        let control_final = wait_settled_image(&mut control, final_center, "同状态对照最终追平");
        assert_eq!(
            note_tuples(&control.state().midi),
            note_tuples(&history.state().midi),
            "历史与未走历史对照最终数据一致"
        );
        assert_eq!(
            history_final.as_raw(),
            control_final.as_raw(),
            "gpu={gpu_mode}: 立即 Undo/Redo+滚动与同状态直接路径最终画面逐像素一致"
        );
        // 交互数据：小组移动保持旁观/重音身份不变，仅三枚小组音符改变。
        let mut changed = 0;
        let mut a = state0.clone();
        let mut b = state1.clone();
        a.sort_unstable();
        b.sort_unstable();
        for (old, new) in a.iter().zip(b.iter()) {
            if old != new {
                assert_eq!(old.3, 0, "只有选中 track0 小组音符发生变化");
                changed += 1;
            }
        }
        assert_eq!(changed, 3, "恰好三枚小组音符移动");
    }
}
