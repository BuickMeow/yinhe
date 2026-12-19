//! GPU cull 模式下的音符与摘要 buffer 上传逻辑。
//!
//! 原始音符 buffer 不再按 `track_visible` 过滤：轨道显隐由 GPU `track_mask`
//! 实时过滤，因此切轨不需要重传/重建原始音符，任意多轨隐藏与恢复都能首帧
//! 精确生效。摘要段依赖可见轨道的票数/起止/最大力度，不能只靠主导轨 mask；
//! 切轨时从音符源按完整块与当前显隐同步重算全部保留档位并替换，首帧即正确。
//! `hidden_notes` 影响原始成员与摘要统计，按受影响 key 增量重建；
//! `revision` 变化按 key revisions 的脏 key 增量上传。

#[cfg(test)]
mod architecture_bench;
#[cfg(test)]
mod retirement_bench;
#[cfg(test)]
mod retirement_synth;

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use yinhe_types::{KEY_COUNT, MAX_KEY, NoteSource};
use yinhe_wgpu::{InstanceRenderer, NoteInstance, SUMMARY_BLOCK_TICKS};

/// 流式上传每批在 GPU 队列中积压的写入字节上限：超过即提交并等待 GPU，
/// 避免 staging 随整曲上传线性增长。超出只是排队点，不改变上传内容。
const STREAM_FLUSH_BYTES: u64 = 64 * 1024 * 1024;
/// 构建线程向主线程交付结果的有界通道深度。
const STREAM_CHANNEL_DEPTH: usize = 2;

struct BuiltKey {
    key: u8,
    raw: Vec<NoteInstance>,
    summaries: Vec<(usize, Vec<NoteInstance>)>,
}

/// 全量上传：原始音符保留所有轨道（仅过滤 hidden_notes），摘要按当前显隐从源构建。
///
/// 按音高桶流式构建并上传：每次只保留有限个 key 的临时实例（工作线程池 +
/// 有界通道），主线程按 key 上传并释放，队列中积压写入超过上限时提交等待，
/// 不再先构造整曲 `Vec<NoteInstance>` 与原位大数组。
/// 返回 false 表示被取消或中途失败：已清空半成品，调用方不得标记为已上传。
pub(crate) fn upload_all_with_summaries(
    pianoroll: &mut InstanceRenderer,
    midi_src: &dyn NoteSource,
    hidden_notes: &HashSet<(u16, u32, u8)>,
    track_visible: &[bool],
    note_revisions: &[u64; KEY_COUNT],
    lod_enabled: bool,
    cancel: Option<&AtomicBool>,
) -> bool {
    pianoroll.begin_streaming_cull_upload();
    let cancelled = Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::sync_channel::<BuiltKey>(STREAM_CHANNEL_DEPTH);
    let mut uploaded_bytes = 0u64;
    let mut pending_bytes = 0u64;
    let mut upload_ok = true;
    let next_key = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let worker_count = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(KEY_COUNT);

    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            let tx = tx.clone();
            let next_key = next_key.clone();
            let cancelled_worker = cancelled.clone();
            handles.push(scope.spawn(move || {
                loop {
                    if cancelled_worker.load(Ordering::Relaxed)
                        || cancel.is_some_and(|c| c.load(Ordering::Relaxed))
                    {
                        break;
                    }
                    let key = next_key.fetch_add(1, Ordering::Relaxed);
                    if key >= KEY_COUNT {
                        break;
                    }
                    let key = key as u8;
                    let raw = yinhe_wgpu::build_key_notes(midi_src, key, hidden_notes, &[]);
                    let mut summaries = Vec::new();
                    if lod_enabled {
                        for (level, &block) in SUMMARY_BLOCK_TICKS.iter().enumerate() {
                            summaries.push((
                                level,
                                yinhe_wgpu::build_key_summary_from_source(
                                    midi_src,
                                    key,
                                    block,
                                    track_visible,
                                    hidden_notes,
                                ),
                            ));
                        }
                    }
                    if cancelled_worker.load(Ordering::Relaxed)
                        || cancel.is_some_and(|c| c.load(Ordering::Relaxed))
                    {
                        break;
                    }
                    if tx
                        .send(BuiltKey {
                            key,
                            raw,
                            summaries,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
        drop(tx);

        while let Ok(built) = rx.recv() {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                cancelled.store(true, Ordering::Relaxed);
                upload_ok = false;
                break;
            }
            let mut bytes = built.raw.len() as u64 * std::mem::size_of::<NoteInstance>() as u64;
            if upload_ok
                && !pianoroll.stream_upload_key_raw(
                    built.key,
                    &built.raw,
                    note_revisions[built.key as usize],
                )
            {
                upload_ok = false;
                cancelled.store(true, Ordering::Relaxed);
            }
            for (level, notes) in &built.summaries {
                bytes += notes.len() as u64 * std::mem::size_of::<NoteInstance>() as u64;
                if upload_ok && !pianoroll.stream_upload_key_summary(*level, built.key, notes) {
                    upload_ok = false;
                    cancelled.store(true, Ordering::Relaxed);
                }
            }
            uploaded_bytes += bytes;
            pending_bytes += bytes;
            if pending_bytes >= STREAM_FLUSH_BYTES {
                pianoroll.flush_cull_stream_writes();
                pending_bytes = 0;
            }
            if !upload_ok {
                cancelled.store(true, Ordering::Relaxed);
                break;
            }
        }
        drop(rx);
        cancelled.store(true, Ordering::Relaxed);
        for handle in handles {
            let _ = handle.join();
        }
    });

    if pending_bytes > 0 || uploaded_bytes > 0 {
        pianoroll.flush_cull_stream_writes();
    }
    if !upload_ok || cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
        pianoroll.begin_streaming_cull_upload();
        return false;
    }
    true
}

/// 单 key 增量上传原始音符 + 所有保留档摘要。返回 false 表示需回退全量。
pub(crate) fn upload_key_with_summaries(
    pianoroll: &mut InstanceRenderer,
    midi_src: &dyn NoteSource,
    key: u8,
    hidden_notes: &HashSet<(u16, u32, u8)>,
    track_visible: &[bool],
    revision: u64,
    lod_enabled: bool,
) -> bool {
    let raw_notes = yinhe_wgpu::build_key_notes(midi_src, key, hidden_notes, &[]);
    if !pianoroll.try_incremental_key_upload(key, &raw_notes, revision) {
        return false;
    }
    if !lod_enabled {
        return true;
    }
    for (level, &block) in yinhe_wgpu::SUMMARY_BLOCK_TICKS.iter().enumerate() {
        let summary = yinhe_wgpu::build_key_summary_from_source(
            midi_src,
            key,
            block,
            track_visible,
            hidden_notes,
        );
        if !pianoroll.try_incremental_summary_key(level, key, &summary) {
            return false;
        }
    }
    true
}

/// GPU cull 上传所需的状态（含跨帧缓存的 revision/hash）。
pub struct GpuUploadState<'a> {
    pub pianoroll: &'a mut InstanceRenderer,
    pub midi: Option<&'a dyn NoteSource>,
    pub revision: u64,
    pub note_revisions: &'a [u64; KEY_COUNT],
    pub lod_enabled: bool,
    pub track_visible: &'a [bool],
    /// 选中轨道集合：驱动 cull 的「选中置顶」分区（每帧同步，内部去重）。
    pub track_selected: &'a HashSet<u16>,
    pub hidden_notes: &'a HashSet<(u16, u32, u8)>,
    /// 调用方预先算好的 `track_visible` hash（mask 同步与 note_key 共用）。
    pub tv_hash: u64,
    /// 调用方预先算好的 `hidden_notes` hash（增量判定与 note_key 共用）。
    pub hidden_hash: u64,
    /// 跨帧缓存：上次完整上传的 note_key.value()。变化时触发上传。
    pub last_cull_revision: &'a mut u64,
    /// 跨帧缓存：上次 revision（用于增量检测）。
    pub last_cull_revision_only: &'a mut u64,
    /// 跨帧缓存：上次 hidden_notes hash（用于增量检测）。
    pub last_hidden_hash: &'a mut u64,
    /// 跨帧缓存：上次 track_visible hash（track_mask 变化检测）。
    pub last_tv_hash: &'a mut u64,
    /// 跨帧缓存：上次上传时 hidden_notes 的 key 位图（hidden 增量重建的
    /// 受影响 key 判定：当前 ∪ 上次 = 需重建的 key 并集）。
    pub last_hidden_keys: &'a mut HiddenKeyMask,
    /// 可选的取消标志：流式全量上传在 key 间检查，取消后释放半成品。
    pub cancel: Option<&'a AtomicBool>,
}

/// 本帧是否可跳过上传（纯函数）。cull 未 ready 时即使 note_key 命中初始
/// 值也绝不早退：`hash_bools([true]) == 1` 时单轨首帧
/// `note_key = revision(1) ^ 1 ^ 0 = 0`，0 == 0 碰撞会把「强制失效」
/// 抵消掉，导致首帧跳过全量上传而空屏。
fn can_skip_upload(cull_was_ready: bool, note_key_value: u64, last_cull_revision: u64) -> bool {
    cull_was_ready && note_key_value == last_cull_revision
}

/// Track 显隐 mask 同步：任何变化立即上传（8KB 写入，让 cull shader
/// 立即按当前轨道集合过滤原始层与摘要层）。
fn sync_track_mask(
    pianoroll: &mut InstanceRenderer,
    track_visible: &[bool],
    tv_hash: u64,
    last_tv_hash: &mut u64,
) {
    if tv_hash != *last_tv_hash {
        pianoroll.upload_track_mask(track_visible);
        *last_tv_hash = tv_hash;
    }
}

/// 同步全量构建 + 上传（所有兜底路径的统一入口）。
fn full_upload(
    pianoroll: &mut InstanceRenderer,
    midi_src: &dyn NoteSource,
    hidden_notes: &HashSet<(u16, u32, u8)>,
    track_visible: &[bool],
    note_revisions: &[u64; KEY_COUNT],
    lod_enabled: bool,
    cancel: Option<&AtomicBool>,
) -> bool {
    upload_all_with_summaries(
        pianoroll,
        midi_src,
        hidden_notes,
        track_visible,
        note_revisions,
        lod_enabled,
        cancel,
    )
}

/// 对给定 key 逐个构建 + 增量上传（原始音符 + 摘要）；失败返回 false 需回退全量。
fn upload_dirty_keys(
    pianoroll: &mut InstanceRenderer,
    midi_src: &dyn NoteSource,
    hidden_notes: &HashSet<(u16, u32, u8)>,
    track_visible: &[bool],
    note_revisions: &[u64; KEY_COUNT],
    lod_enabled: bool,
    keys: impl Iterator<Item = u8>,
) -> bool {
    for key in keys {
        if !upload_key_with_summaries(
            pianoroll,
            midi_src,
            key,
            hidden_notes,
            track_visible,
            note_revisions[key as usize],
            lod_enabled,
        ) {
            return false;
        }
    }
    true
}

/// 跨帧上传追踪：统一收尾时写入的缓存字段。
struct UploadTracking<'a> {
    last_cull_revision: &'a mut u64,
    last_cull_revision_only: &'a mut u64,
    last_hidden_hash: &'a mut u64,
    last_hidden_keys: &'a mut HiddenKeyMask,
}

impl UploadTracking<'_> {
    /// 记录「当前 revision/hidden 已完整上传到 GPU」。
    fn mark_uploaded(
        &mut self,
        note_key_value: u64,
        revision: u64,
        hidden_hash: u64,
        hidden_notes: &HashSet<(u16, u32, u8)>,
    ) {
        *self.last_cull_revision = note_key_value;
        *self.last_cull_revision_only = revision;
        *self.last_hidden_hash = hidden_hash;
        *self.last_hidden_keys = hidden_key_mask(hidden_notes);
    }
}

/// 执行 GPU cull buffer 上传（仅 `use_gpu_cull = true` 时调用）。
pub fn upload(state: GpuUploadState) {
    let GpuUploadState {
        pianoroll,
        midi,
        revision,
        note_revisions,
        lod_enabled,
        track_visible,
        track_selected,
        hidden_notes,
        tv_hash,
        hidden_hash,
        last_cull_revision,
        last_cull_revision_only,
        last_hidden_hash,
        last_tv_hash,
        last_hidden_keys,
        cancel,
    } = state;

    let note_key_value =
        yinhe_wgpu::NoteBufferKey::from_hashes(revision, tv_hash, hidden_hash).value();
    let cull_was_ready = pianoroll.cull_ready();
    if !cull_was_ready {
        *last_cull_revision = 0;
    }
    let tv_changed = tv_hash != *last_tv_hash;
    let hidden_changed = hidden_hash != *last_hidden_hash;
    let revision_changed = revision != *last_cull_revision_only;

    // 1. Track 显隐 mask 与选中轨道 mask 同步：任何变化立即上传。
    sync_track_mask(pianoroll, track_visible, tv_hash, last_tv_hash);
    pianoroll.upload_track_selected(track_selected);

    if can_skip_upload(cull_was_ready, note_key_value, *last_cull_revision) {
        return;
    }

    let mut tracking = UploadTracking {
        last_cull_revision,
        last_cull_revision_only,
        last_hidden_hash,
        last_hidden_keys,
    };

    let Some(midi_src) = midi else {
        tracking.mark_uploaded(note_key_value, revision, hidden_hash, hidden_notes);
        return;
    };

    let mut full_needed = !cull_was_ready;
    if !full_needed && (hidden_changed || revision_changed) {
        // 受影响 key = hidden 变化并集 ∪ revision 脏 key。
        let mut affect = [0u64; KEY_COUNT / 64];
        if hidden_changed {
            let union = mask_union(&hidden_key_mask(hidden_notes), tracking.last_hidden_keys);
            for (dst, bits) in affect.iter_mut().zip(union) {
                *dst |= bits;
            }
        }
        if revision_changed {
            let uploaded = pianoroll.uploaded_key_revisions();
            for key in 0u8..=MAX_KEY {
                if note_revisions[key as usize] != uploaded[key as usize] {
                    affect[key as usize / 64] |= 1u64 << (key as usize % 64);
                }
            }
        }
        let keys = (0..KEY_COUNT).filter_map(|i| {
            let bit = affect[i / 64] & (1u64 << (i % 64)) != 0;
            bit.then_some(i as u8)
        });
        if !upload_dirty_keys(
            pianoroll,
            midi_src,
            hidden_notes,
            track_visible,
            note_revisions,
            lod_enabled,
            keys,
        ) {
            full_needed = true;
        }
    }
    if full_needed {
        if !full_upload(
            pianoroll,
            midi_src,
            hidden_notes,
            track_visible,
            note_revisions,
            lod_enabled,
            cancel,
        ) {
            return;
        }
    } else if tv_changed && lod_enabled {
        // 原始层已含所有轨（mask 即时过滤），只需按当前显隐重算/替换全部摘要。
        debug_assert!(!hidden_changed || !full_needed);
        let summaries =
            yinhe_wgpu::build_summaries_from_source(midi_src, track_visible, hidden_notes);
        pianoroll.upload_summary_for_cull(&summaries);
    }

    tracking.mark_uploaded(note_key_value, revision, hidden_hash, hidden_notes);
}

pub(crate) type HiddenKeyMask = [u64; KEY_COUNT / 64];

/// 用于 hidden 增量重建的受影响 key 判定。
fn hidden_key_mask(hidden_notes: &std::collections::HashSet<(u16, u32, u8)>) -> HiddenKeyMask {
    let mut mask = [0u64; KEY_COUNT / 64];
    for &(_, _, key) in hidden_notes {
        let k = key as usize;
        mask[k / 64] |= 1u64 << (k % 64);
    }
    mask
}

/// 位图按位或（a ∪ b）。
fn mask_union(a: &HiddenKeyMask, b: &HiddenKeyMask) -> HiddenKeyMask {
    core::array::from_fn(|i| a[i] | b[i])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::Arc;
    use yinhe_test_helpers::{make_midi, make_stress_model};

    fn headless_components() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
        let desc = wgpu::DeviceDescriptor {
            required_features: adapter.features() & wgpu::Features::INDIRECT_FIRST_INSTANCE,
            ..Default::default()
        };
        pollster::block_on(adapter.request_device(&desc)).ok()
    }

    fn make_target(device: &wgpu::Device, pw: u32, ph: u32) -> (wgpu::Texture, wgpu::TextureView) {
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("upload_test_target"),
            size: wgpu::Extent3d {
                width: pw,
                height: ph,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        (target, view)
    }

    fn read_rgba(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
        pw: u32,
        ph: u32,
    ) -> Vec<u8> {
        let bytes_per_row = pw * 4;
        let aligned_row = bytes_per_row.div_ceil(256) * 256;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("upload_test_readback"),
            size: (aligned_row * ph) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(aligned_row),
                    rows_per_image: Some(ph),
                },
            },
            wgpu::Extent3d {
                width: pw,
                height: ph,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([enc.finish()]);
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done2 = done.clone();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |_| {
            done2.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        assert!(done.load(std::sync::atomic::Ordering::SeqCst));
        let mapped = buffer.slice(..).get_mapped_range().expect("map");
        let mut out = Vec::with_capacity((pw * ph * 4) as usize);
        for row in 0..ph {
            let start = row as usize * aligned_row as usize;
            out.extend_from_slice(&mapped[start..start + bytes_per_row as usize]);
        }
        drop(mapped);
        buffer.unmap();
        out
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

    fn upload_state(
        renderer: &mut InstanceRenderer,
        midi: &dyn NoteSource,
        tv: &[bool],
        hidden: &HashSet<(u16, u32, u8)>,
        revisions: &[u64; KEY_COUNT],
        cache: &mut UploadCache,
    ) {
        upload(GpuUploadState {
            pianoroll: renderer,
            midi: Some(midi),
            revision: 1,
            note_revisions: revisions,
            lod_enabled: true,
            track_visible: tv,
            track_selected: &HashSet::new(),
            hidden_notes: hidden,
            tv_hash: yinhe_wgpu::hash_bools(tv),
            hidden_hash: yinhe_wgpu::hash_hidden(hidden),
            last_cull_revision: &mut cache.last_cull_revision,
            last_cull_revision_only: &mut cache.last_cull_revision_only,
            last_hidden_hash: &mut cache.last_hidden_hash,
            last_tv_hash: &mut cache.last_tv_hash,
            last_hidden_keys: &mut cache.last_hidden_keys,
            cancel: None,
        });
    }

    struct UploadCache {
        last_cull_revision: u64,
        last_cull_revision_only: u64,
        last_hidden_hash: u64,
        last_tv_hash: u64,
        last_hidden_keys: HiddenKeyMask,
    }
    impl Default for UploadCache {
        fn default() -> Self {
            Self {
                last_cull_revision: 0,
                last_cull_revision_only: 0,
                last_hidden_hash: 0,
                last_tv_hash: 0,
                last_hidden_keys: [0; KEY_COUNT / 64],
            }
        }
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
        let mut cache = UploadCache::default();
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
        doc_cache.last_cull_revision_only = 0;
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
            last_cull_revision: &mut doc_cache.last_cull_revision,
            last_cull_revision_only: &mut doc_cache.last_cull_revision_only,
            last_hidden_hash: &mut doc_cache.last_hidden_hash,
            last_tv_hash: &mut doc_cache.last_tv_hash,
            last_hidden_keys: &mut doc_cache.last_hidden_keys,
            cancel: None,
        });
        assert_eq!(
            renderer.uploaded_key_revisions()[key as usize],
            initial_revision + 1,
            "修订号变化的 key 必须被增量上传并更新已上传修订"
        );
    }

    /// 纯决策：note_key 早退条件（含 cull 未 ready 的 0 碰撞回归）。
    #[test]
    fn can_skip_upload_requires_cull_ready() {
        assert!(can_skip_upload(true, 123, 123));
        assert!(!can_skip_upload(true, 124, 123));
        assert!(!can_skip_upload(false, 0, 0));
    }

    /// 流式上传取消与半成品清理：取消后不留下部分 key/摘要；切换文档清空旧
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
        let mut ref_cache = UploadCache::default();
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
        let mut cache = UploadCache::default();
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
            last_cull_revision: &mut cache.last_cull_revision,
            last_cull_revision_only: &mut cache.last_cull_revision_only,
            last_hidden_hash: &mut cache.last_hidden_hash,
            last_tv_hash: &mut cache.last_tv_hash,
            last_hidden_keys: &mut cache.last_hidden_keys,
            cancel: Some(&cancel),
        });
        assert!(
            !renderer.cull_ready(),
            "取消的流式上传不得留下部分 key 使 cull_ready 提前为真"
        );
        assert!(
            renderer.uploaded_key_revisions().iter().all(|&r| r == 0),
            "取消后不得更新已上传修订"
        );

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
        let mut cache = UploadCache::default();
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
        let mut cache = UploadCache::default();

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
}
