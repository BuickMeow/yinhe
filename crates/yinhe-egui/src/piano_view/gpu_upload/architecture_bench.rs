//! 正式架构对照 bench：现有 CPU / 全曲 GPU / 局部块直接绘制（A）/ 局部块内 Compute Cull（B），
//! 以及真实内容编辑和 LOD 预构建对照。
//!
//! 原型仅在测试模块中，不接生产设置、不替换桌面路径：
//! - `architecture_bench`：合成候选量矩阵（LOD 关闭）四方案 + D 代理驻留/工作区估算
//! - `architecture_edit_bench`：真实内容编辑（仅修订、移动、力度、插入、删除、撤销/重做）
//! - `architecture_lod_bench`：真实黑乐谱八档 LOD 预构建、连续跨档缩放与缩小换位再放大
//!
//! 运行（每行单独进程，测试时间 <120s）：
//!   YIN_ARCH_N=1000000 YIN_ARCH_OVERLAP=low \
//!     cargo test -p yinhe-egui --release architecture_bench -- --ignored --nocapture

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rayon::prelude::*;
use wgpu::{Device, Queue, Texture, TextureFormat, TextureView};
use yinhe_core::{Selection, YinModel};
use yinhe_types::{KEY_COUNT, Note, NoteSource};

use super::retirement_bench::{
    CpuPath, GpuInitMetrics, GpuPath, HEIGHT, WIDTH, diff_images, empty_selection_uniform,
    headless_device, make_colors, make_target, make_uniforms, make_view, read_rgba,
};
use super::retirement_synth::{Overlap, SynthMidi, build_synth};
use yinhe_wgpu::{
    GpuUploadStats, InstanceRenderer, NoteInstance, SUMMARY_BLOCK_TICKS, Uniforms,
    build_key_notes_in_range, compact_identical_geometry, select_summary_level,
};

const TRACKS: usize = 64;
const KEY_LIMIT: u8 = 128;

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

fn gpu_mb() -> f64 {
    yinhe_memtrace::gpu_resource_bytes() as f64 / 1_048_576.0
}

fn p50_max(v: &[f64]) -> (f64, f64) {
    if v.is_empty() {
        return (0.0, 0.0);
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    (s[s.len() / 2], *s.last().unwrap())
}

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

#[derive(Clone, Copy, Default)]
struct FrameReport {
    prepare: Duration,
    copy: Duration,
    upload: Duration,
    encode: Duration,
    wait: Duration,
    prepared_bytes: u64,
    prepared_instances: usize,
    note_write_bytes: u64,
    write_bytes: u64,
    write_calls: u32,
    draw_calls: u32,
    draw_entries: u32,
    candidate_capacity: u32,
}

impl FrameReport {
    fn total(&self) -> Duration {
        self.prepare + self.copy + self.upload + self.encode + self.wait
    }
    fn main_block(&self) -> Duration {
        self.prepare + self.copy + self.upload + self.encode
    }
}

type KeyBlock = Vec<Vec<NoteInstance>>;

fn build_block_data(
    model: &dyn NoteSource,
    block_start: u32,
    block_end: u32,
    track_visible: &[bool],
) -> KeyBlock {
    let hidden: HashSet<(u16, u32, u8)> = HashSet::new();
    let parts: Vec<(u8, Vec<NoteInstance>)> = (0..KEY_LIMIT)
        .into_par_iter()
        .map(|key| {
            let mut notes = build_key_notes_in_range(
                model,
                key,
                block_start,
                block_end,
                &hidden,
                track_visible,
                None,
                None,
            );
            compact_identical_geometry(&mut notes);
            (key, notes)
        })
        .collect();
    let mut out: KeyBlock = vec![Vec::new(); KEY_LIMIT as usize];
    for (key, notes) in parts {
        out[key as usize] = notes;
    }
    out
}

fn flatten_block(per_key: &[Vec<NoteInstance>]) -> Vec<NoteInstance> {
    let total: usize = per_key.iter().map(Vec::len).sum();
    let mut flat = Vec::with_capacity(total);
    for notes in per_key {
        flat.extend_from_slice(notes);
    }
    flat
}

fn block_offsets(per_key: &[Vec<NoteInstance>]) -> [u32; KEY_COUNT + 1] {
    let mut offsets = [0u32; KEY_COUNT + 1];
    let mut total = 0u32;
    for (key, slot) in offsets[..KEY_COUNT].iter_mut().enumerate() {
        *slot = total;
        if let Some(notes) = per_key.get(key) {
            total += notes.len() as u32;
        }
    }
    offsets[KEY_COUNT] = total;
    offsets
}

fn active_blocks_for(left_ticks: f32, screen_ticks: u32, blocks: usize) -> Vec<usize> {
    let s = screen_ticks as f32;
    let lo = left_ticks.max(0.0);
    let hi = lo + s;
    let first = (lo / s).floor() as isize;
    let last = ((hi - 0.01).max(lo) / s).floor() as isize;
    let first = first.clamp(0, blocks as isize - 1) as usize;
    let last = last.clamp(first as isize, blocks as isize - 1) as usize;
    (first..=last).collect()
}

struct LocalMetrics {
    report: FrameReport,
}

struct DirectSlot {
    renderer: InstanceRenderer,
    block: Option<usize>,
}

struct LocalDirect {
    slots: [DirectSlot; 2],
    target: Texture,
    target_view: TextureView,
    next_key: u64,
}

impl LocalDirect {
    fn new(device: &Device, queue: &Queue, format: TextureFormat, colors: &[[f32; 4]]) -> Self {
        let new_slot = || {
            let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
            renderer.upload_track_colors(colors);
            renderer.upload_selection(&empty_selection_uniform());
            DirectSlot {
                renderer,
                block: None,
            }
        };
        let (target, target_view) = make_target(device, format);
        Self {
            slots: [new_slot(), new_slot()],
            target,
            target_view,
            next_key: 0,
        }
    }

    fn readback(&self, device: &Device, queue: &Queue) -> Vec<u8> {
        read_rgba(device, queue, &self.target, WIDTH, HEIGHT)
    }

    #[allow(clippy::too_many_arguments)]
    fn frame(
        &mut self,
        device: &Device,
        _queue: &Queue,
        model: &dyn NoteSource,
        active: &[usize],
        block_ticks: u32,
        track_visible: &[bool],
        uniforms: Uniforms,
    ) -> LocalMetrics {
        let mut r = FrameReport::default();
        let stats_before: [GpuUploadStats; 2] = [
            self.slots[0].renderer.gpu_upload_stats(),
            self.slots[1].renderer.gpu_upload_stats(),
        ];
        let mut active_slots = Vec::with_capacity(active.len());
        for (si, slot) in self.slots.iter_mut().enumerate() {
            if let Some(block) = slot.block
                && !active.contains(&block)
            {
                slot.block = None;
            }
            if slot.block.is_some() {
                active_slots.push(si);
            }
        }
        for &block in active {
            if self.slots.iter().any(|s| s.block == Some(block)) {
                continue;
            }
            let Some(si) = (0..2).find(|&s| self.slots[s].block.is_none()) else {
                panic!("active blocks exceed 2 direct slots");
            };
            let start = block as u32 * block_ticks;
            let end = start + block_ticks;
            let t = Instant::now();
            let per_key = build_block_data(model, start, end, track_visible);
            r.prepare += t.elapsed();
            let t = Instant::now();
            let flat = flatten_block(&per_key);
            r.copy += t.elapsed();
            let t = Instant::now();
            self.next_key += 1;
            self.slots[si]
                .renderer
                .upload_owned_notes(0, self.next_key, flat);
            r.upload += t.elapsed();
            if let Some(stats) = self.slots[si].renderer.note_layer_upload_stats(0) {
                r.prepared_bytes += stats.prepared_bytes;
                r.prepared_instances += stats.instances;
                r.note_write_bytes += stats.write_bytes;
                r.write_bytes += stats.write_bytes;
                r.write_calls += stats.write_calls;
            }
            self.slots[si].block = Some(block);
            active_slots.push(si);
        }
        // 按时间（块号）顺序绘制，保持与单层排序一致的 z-order。
        active_slots.sort_by_key(|&si| self.slots[si].block.unwrap_or(usize::MAX));
        active_slots.dedup();
        let t = Instant::now();
        for &slot_idx in &active_slots {
            self.slots[slot_idx].renderer.upload_uniforms(uniforms);
        }
        r.upload += t.elapsed();
        let t = Instant::now();
        for (draw_idx, &slot_idx) in active_slots.iter().enumerate() {
            let slot = &mut self.slots[slot_idx];
            slot.renderer
                .draw_note_layers_overlay(&self.target_view, WIDTH, HEIGHT, draw_idx == 0);
            r.draw_calls += slot.renderer.last_draw_calls();
            r.draw_entries += slot.renderer.last_draw_entries();
        }
        r.encode = t.elapsed();
        let t = Instant::now();
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll failed");
        r.wait = t.elapsed();
        for (i, slot) in self.slots.iter().enumerate() {
            let after = slot.renderer.gpu_upload_stats();
            r.write_bytes += after
                .total_bytes()
                .saturating_sub(stats_before[i].total_bytes());
            r.write_calls += after
                .total_calls()
                .saturating_sub(stats_before[i].total_calls());
        }
        LocalMetrics { report: r }
    }
}

struct CullSlot {
    renderer: InstanceRenderer,
    block: Option<usize>,
}

/// 局部块 + 块内 Compute Cull（B）：每个活跃块一个独立 GPU cull 状态，
/// 新块只上传自己的实例；离开的槽位只标记空闲（保留容量到下次覆盖）。
/// 原型代价：每块独立 compute dispatch / render pass（真正生产实现可合并）。
struct LocalCull {
    slots: [CullSlot; 2],
    target: Texture,
    target_view: TextureView,
}

impl LocalCull {
    fn new(device: &Device, queue: &Queue, format: TextureFormat, colors: &[[f32; 4]]) -> Self {
        let new_slot = || {
            let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
            renderer.upload_track_colors(colors);
            renderer.upload_selection(&empty_selection_uniform());
            renderer.upload_track_mask(&[true; TRACKS]);
            renderer.upload_track_selected(&HashSet::new());
            CullSlot {
                renderer,
                block: None,
            }
        };
        let (target, target_view) = make_target(device, format);
        Self {
            slots: [new_slot(), new_slot()],
            target,
            target_view,
        }
    }

    fn readback(&self, device: &Device, queue: &Queue) -> Vec<u8> {
        read_rgba(device, queue, &self.target, WIDTH, HEIGHT)
    }

    #[allow(clippy::too_many_arguments)]
    fn frame(
        &mut self,
        device: &Device,
        _queue: &Queue,
        model: &dyn NoteSource,
        active: &[usize],
        block_ticks: u32,
        track_visible: &[bool],
        uniforms: Uniforms,
    ) -> LocalMetrics {
        let mut r = FrameReport::default();
        let before: [GpuUploadStats; 2] = [
            self.slots[0].renderer.gpu_upload_stats(),
            self.slots[1].renderer.gpu_upload_stats(),
        ];
        let mut active_slots = Vec::with_capacity(active.len());
        for (si, slot) in self.slots.iter_mut().enumerate() {
            if let Some(block) = slot.block
                && !active.contains(&block)
            {
                slot.block = None;
            }
            if slot.block.is_some() {
                active_slots.push(si);
            }
        }
        for &block in active {
            if self.slots.iter().any(|s| s.block == Some(block)) {
                continue;
            }
            let Some(si) = (0..2).find(|&s| self.slots[s].block.is_none()) else {
                panic!("active blocks exceed 2 cull slots");
            };
            let start = block as u32 * block_ticks;
            let end = start + block_ticks;
            let t = Instant::now();
            let per_key = build_block_data(model, start, end, track_visible);
            r.prepare += t.elapsed();
            let t = Instant::now();
            let offsets = block_offsets(&per_key);
            let flat = flatten_block(&per_key);
            r.copy += t.elapsed();
            r.prepared_bytes += flat.len() as u64 * 12;
            r.prepared_instances += flat.len();
            let t = Instant::now();
            self.slots[si]
                .renderer
                .upload_all_notes_for_cull(&flat, &offsets, &[0; KEY_COUNT]);
            r.upload += t.elapsed();
            self.slots[si].block = Some(block);
            active_slots.push(si);
        }
        // 按活跃块时间顺序绘制，保持确定 z-order。
        active_slots.sort_by_key(|&si| self.slots[si].block.unwrap_or(usize::MAX));
        active_slots.dedup();
        let t = Instant::now();
        for &slot_idx in &active_slots {
            self.slots[slot_idx].renderer.upload_uniforms(uniforms);
        }
        r.upload += t.elapsed();
        let t = Instant::now();
        for (draw_idx, &slot_idx) in active_slots.iter().enumerate() {
            let slot = &mut self.slots[slot_idx];
            slot.renderer.draw_culled_notes_overlay(
                &self.target_view,
                WIDTH,
                HEIGHT,
                draw_idx == 0,
            );
            r.draw_calls += slot.renderer.last_draw_calls();
            r.draw_entries += slot.renderer.last_draw_entries();
        }
        r.encode = t.elapsed();
        r.candidate_capacity = active_slots
            .iter()
            .map(|&si| self.slots[si].renderer.last_dispatched_candidate_capacity())
            .sum();
        let t = Instant::now();
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll failed");
        r.wait = t.elapsed();
        for (i, slot) in self.slots.iter().enumerate() {
            let after = slot.renderer.gpu_upload_stats();
            r.note_write_bytes += after.note_bytes.saturating_sub(before[i].note_bytes);
            r.write_bytes += after.total_bytes().saturating_sub(before[i].total_bytes());
            r.write_calls += after.total_calls().saturating_sub(before[i].total_calls());
        }
        LocalMetrics { report: r }
    }
}

#[derive(Clone, Debug)]
struct BenchFrame {
    kind: u8,
    left_ticks: f32,
    active: Vec<usize>,
}

fn build_frames(screen_ticks: u32, blocks: usize) -> Vec<BenchFrame> {
    let s = screen_ticks as f32;
    let mut frames = Vec::new();
    frames.push(BenchFrame {
        kind: 0,
        left_ticks: 0.0,
        active: active_blocks_for(0.0, screen_ticks, blocks),
    });
    for _ in 0..2 {
        frames.push(BenchFrame {
            kind: 1,
            left_ticks: 0.0,
            active: active_blocks_for(0.0, screen_ticks, blocks),
        });
    }
    for frac in [0.35f32, 0.7, 1.05, 1.4, 1.75, 2.0] {
        let left = frac * s;
        frames.push(BenchFrame {
            kind: 2,
            left_ticks: left,
            active: active_blocks_for(left, screen_ticks, blocks),
        });
    }
    // 两个不相交密集区（首屏/末屏）反复跳转；末屏左沿最多 2S。
    for frac in [2.0f32, 0.0, 2.0, 0.0, 2.0, 0.0] {
        let left = frac * s;
        frames.push(BenchFrame {
            kind: 3,
            left_ticks: left,
            active: active_blocks_for(left, screen_ticks, blocks),
        });
    }
    frames
}

#[derive(Default)]
struct SchemeLog {
    first: FrameReport,
    still: Vec<FrameReport>,
    scroll: Vec<FrameReport>,
    jump: Vec<FrameReport>,
    diffs: Vec<(usize, usize)>, // (frame_idx, pixel count)
    max_diff_px: usize,
    peak_gpu_mib: f64,
    resident_gpu_mib: f64,
    init_ms: f64,
    init_write_bytes: u64,
    init_write_calls: u32,
    init_metrics: Option<GpuInitMetrics>,
    candidate_max: u32,
    per_frame_capacity: Vec<u32>,
}

impl SchemeLog {
    fn push(&mut self, frame_idx: usize, kind: u8, r: FrameReport) {
        match kind {
            0 => self.first = r,
            2 => self.scroll.push(r),
            3 => self.jump.push(r),
            _ => self.still.push(r),
        }
        if r.candidate_capacity > self.candidate_max {
            self.candidate_max = r.candidate_capacity;
        }
        self.per_frame_capacity.push(r.candidate_capacity);
        let _ = frame_idx;
    }
}

enum SchemeKind {
    Cpu,
    GpuFull,
    BlockDirect,
    BlockCompute,
}

fn stats_delta(before: GpuUploadStats, after: GpuUploadStats) -> (u64, u32, u64) {
    (
        after.total_bytes().saturating_sub(before.total_bytes()),
        after.total_calls().saturating_sub(before.total_calls()),
        after.note_bytes.saturating_sub(before.note_bytes),
    )
}

#[allow(clippy::too_many_arguments)]
fn run_scheme(
    kind: SchemeKind,
    device: &Device,
    queue: &Queue,
    format: TextureFormat,
    model: &SynthMidi,
    colors: &[[f32; 4]],
    screen_ticks: u32,
    frames: &[BenchFrame],
    reference: Option<&[Vec<u8>]>,
) -> (SchemeLog, Vec<Vec<u8>>) {
    let selection = Selection::default();
    let track_selected: HashSet<u16> = HashSet::new();
    let track_visible = vec![true; TRACKS];
    let hidden: HashSet<(u16, u32, u8)> = HashSet::new();
    let revisions = [0u64; KEY_COUNT];
    let ppu = WIDTH as f32 / screen_ticks as f32;
    let gpu_before = gpu_mb();

    let mut cpu = if matches!(kind, SchemeKind::Cpu) {
        let mut p = CpuPath::new(device, queue, format, colors);
        p.set_lod_enabled(false);
        Some(p)
    } else {
        None
    };
    let mut gpu = if matches!(kind, SchemeKind::GpuFull) {
        let mut p = GpuPath::new(device, queue, format, colors);
        p.set_lod_enabled(false);
        Some(p)
    } else {
        None
    };
    let mut direct = if matches!(kind, SchemeKind::BlockDirect) {
        Some(LocalDirect::new(device, queue, format, colors))
    } else {
        None
    };
    let mut local_cull = if matches!(kind, SchemeKind::BlockCompute) {
        Some(LocalCull::new(device, queue, format, colors))
    } else {
        None
    };

    let mut log = SchemeLog::default();
    let mut images = Vec::new();
    let mut peak = gpu_mb();

    if let Some(g) = gpu.as_mut() {
        let before = g.gpu_stats();
        let t = Instant::now();
        let init = g.init_timed_source(model, &revisions, &track_visible, &hidden, 0, false);
        log.init_ms = ms(t.elapsed());
        let after = g.gpu_stats();
        let (bytes, calls, _) = stats_delta(before, after);
        log.init_write_bytes = bytes;
        log.init_write_calls = calls;
        log.init_metrics = Some(init);
        peak = peak.max(gpu_mb());
    }
    for (idx, frame) in frames.iter().enumerate() {
        let view = make_view(ppu, frame.left_ticks * ppu);
        let uniforms = make_uniforms(&view, TRACKS);
        let report = match kind {
            SchemeKind::Cpu => {
                let p = cpu.as_mut().unwrap();
                let fm = p.frame(
                    device,
                    queue,
                    model,
                    &view,
                    uniforms,
                    &track_visible,
                    &track_selected,
                    &hidden,
                    &selection,
                    &revisions,
                );
                let (dc, de) = p.draw_diag();
                FrameReport {
                    prepare: fm.prepare,
                    copy: fm.copy,
                    upload: fm.upload,
                    encode: fm.draw,
                    wait: fm.wait,
                    prepared_bytes: fm.upload_prepared_bytes,
                    prepared_instances: if fm.changed { fm.instances } else { 0 },
                    note_write_bytes: fm.upload_note_bytes,
                    write_bytes: fm.upload_write_bytes,
                    write_calls: fm.upload_write_calls,
                    draw_calls: dc,
                    draw_entries: de,
                    candidate_capacity: 0,
                }
            }
            SchemeKind::GpuFull => {
                let p = gpu.as_mut().unwrap();
                let fm = p.frame_with_source(
                    device,
                    queue,
                    model,
                    None,
                    uniforms,
                    0,
                    &revisions,
                    &track_visible,
                    &track_selected,
                    &hidden,
                );
                let (dc, de) = p.draw_diag();
                FrameReport {
                    prepare: fm.prepare,
                    copy: fm.copy,
                    upload: fm.upload,
                    encode: fm.draw,
                    wait: fm.wait,
                    prepared_bytes: 0,
                    prepared_instances: 0,
                    note_write_bytes: fm.upload_note_bytes,
                    write_bytes: fm.upload_write_bytes,
                    write_calls: fm.upload_write_calls,
                    draw_calls: dc,
                    draw_entries: de,
                    candidate_capacity: p.candidate_capacity(),
                }
            }
            SchemeKind::BlockDirect => {
                let p = direct.as_mut().unwrap();
                p.frame(
                    device,
                    queue,
                    model,
                    &frame.active,
                    screen_ticks,
                    &track_visible,
                    uniforms,
                )
                .report
            }
            SchemeKind::BlockCompute => {
                let p = local_cull.as_mut().unwrap();
                p.frame(
                    device,
                    queue,
                    model,
                    &frame.active,
                    screen_ticks,
                    &track_visible,
                    uniforms,
                )
                .report
            }
        };
        peak = peak.max(gpu_mb());
        log.push(idx, frame.kind, report);

        // 像素回读/比较放在计时之外；所有帧保存参考（CPU 先跑）。
        let img = match kind {
            SchemeKind::Cpu => Some(cpu.as_ref().unwrap().readback(device, queue)),
            SchemeKind::GpuFull => Some(gpu.as_ref().unwrap().readback(device, queue)),
            SchemeKind::BlockDirect => Some(direct.as_ref().unwrap().readback(device, queue)),
            SchemeKind::BlockCompute => Some(local_cull.as_ref().unwrap().readback(device, queue)),
        }
        .unwrap();
        if let Some(reference) = reference {
            let (bytes, px) = diff_images(&reference[idx], &img);
            if px > 0 {
                log.diffs.push((idx, px));
                log.max_diff_px = log.max_diff_px.max(px);
            }
            let _ = bytes;
        }
        if matches!(kind, SchemeKind::Cpu) {
            images.push(img);
        }
    }
    log.resident_gpu_mib = (gpu_mb() - gpu_before).max(0.0);
    log.peak_gpu_mib = (peak - gpu_before).max(0.0);
    drop(cpu);
    drop(gpu);
    drop(direct);
    drop(local_cull);
    (log, images)
}

fn scene_summary(v: &[FrameReport]) -> String {
    if v.is_empty() {
        return "-".to_string();
    }
    let totals: Vec<f64> = v.iter().map(|r| ms(r.total())).collect();
    let mains: Vec<f64> = v.iter().map(|r| ms(r.main_block())).collect();
    let (tp50, tmax) = p50_max(&totals);
    let (mp50, mmax) = p50_max(&mains);
    let writes: u64 = v.iter().map(|r| r.write_bytes).sum();
    let calls: u32 = v.iter().map(|r| r.write_calls).sum();
    let preps: u64 = v.iter().map(|r| r.prepared_bytes).sum();
    let draws: u32 = v.iter().map(|r| r.draw_calls).sum();
    let entries: u32 = v.iter().map(|r| r.draw_entries).sum();
    let caps: u32 = v.iter().map(|r| r.candidate_capacity).max().unwrap_or(0);
    format!(
        "total {tp50:.2}/{tmax:.2}ms main {mp50:.2}/{mmax:.2}ms prep {:.1}MiB write {:.2}MiB/{}calls draw {draws}/{}ent cap {caps}",
        preps as f64 / 1_048_576.0,
        writes as f64 / 1_048_576.0,
        calls,
        entries
    )
}

fn report_log(name: &str, log: &SchemeLog) -> String {
    let mut s = format!("[{name}]\n");
    s.push_str(&format!(
        "  first: {}\n",
        scene_summary(std::slice::from_ref(&log.first))
    ));
    if log.init_ms > 0.0 {
        s.push_str(&format!(
            "  cold_init: {:.1}ms write {:.2}MiB/{} calls; first+init {:.1}ms\n",
            log.init_ms,
            log.init_write_bytes as f64 / 1_048_576.0,
            log.init_write_calls,
            log.init_ms + ms(log.first.total())
        ));
    }
    s.push_str(&format!("  still: {}\n", scene_summary(&log.still)));
    s.push_str(&format!("  scroll: {}\n", scene_summary(&log.scroll)));
    s.push_str(&format!("  jump: {}\n", scene_summary(&log.jump)));
    s.push_str(&format!(
        "  GPU peak +{:.1}MiB resident +{:.1}MiB | max candidate capacity {} | max pixel diff {}px {}\n",
        log.peak_gpu_mib,
        log.resident_gpu_mib,
        log.candidate_max,
        log.max_diff_px,
        if log.diffs.is_empty() {
            String::new()
        } else {
            format!("frames {:?}", log.diffs.iter().map(|d| d.0).collect::<Vec<_>>())
        }
    ));
    s
}

fn print_init_detail(init: &GpuInitMetrics) {
    let levels: Vec<String> = init
        .summary_levels
        .iter()
        .map(|(block, count, t)| {
            format!(
                "L{block}:{count}/{:.2}MiB/{t:.1}ms",
                *count as f64 * 12.0 / 1_048_576.0
            )
        })
        .collect();
    println!(
        "[GPU init] notes {} ({:.1}MiB) build {:.1}ms upload {:.1}ms | summaries {} ({:.1}MiB) build {:.1}ms upload {:.1}ms | workspace {:.1}MiB payload_bufs {:.1}MiB",
        init.notes_count,
        init.notes_count as f64 * 12.0 / 1_048_576.0,
        init.build_notes,
        init.upload_notes,
        init.summary_count,
        init.summary_count as f64 * 12.0 / 1_048_576.0,
        init.build_summaries,
        init.upload_summaries,
        init.workspace_bytes as f64 / 1_048_576.0,
        init.payload_buffer_bytes as f64 / 1_048_576.0,
    );
    if !levels.is_empty() {
        println!("[GPU init summaries] {}", levels.join(" "));
    }
}

/// 统计实际屏幕像素覆盖/过绘（PR 横向、2px 最小宽度、128 键×8px）。
/// 独立于 tick 区间重叠：MIDI tick 互不重叠也可能大量落在同一屏幕像素。
fn screen_overdraw(
    model: &SynthMidi,
    left_ticks: f32,
    screen_ticks: u32,
    track_visible: &[bool],
) -> (usize, f64, usize) {
    let ppu = WIDTH as f32 / screen_ticks as f32;
    let scroll_x = left_ticks * ppu;
    let hi = (left_ticks + screen_ticks as f32).ceil() as u32;
    let lo = left_ticks.max(0.0) as u32;
    let mut covered = vec![[0u64; 24]; KEY_LIMIT as usize];
    let mut submitted = 0usize;
    let mut area_sum = 0.0f64;
    for key in 0..KEY_LIMIT {
        let row_bits = &mut covered[key as usize];
        // 精确可见范围：NoteSource 左界保守，按像素裁剪。
        for note in model.key_notes_in_range(key, lo, hi.saturating_add(1)) {
            if note.end_tick <= note.start_tick || note.end_tick <= lo || note.start_tick >= hi {
                continue;
            }
            if !track_visible
                .get(note.track as usize)
                .copied()
                .unwrap_or(true)
            {
                continue;
            }
            if note.end_tick as f64 <= left_ticks as f64
                || note.start_tick as f64 >= left_ticks as f64 + screen_ticks as f64
            {
                continue;
            }
            let raw_x = note.start_tick as f32 * ppu - scroll_x;
            let raw_right = note.end_tick as f32 * ppu - scroll_x;
            if raw_right <= 0.0 || raw_x >= WIDTH as f32 {
                continue;
            }
            let px = raw_x.max(0.0);
            let pw = (raw_right - px).max(2.0);
            let right = (px + pw).min(WIDTH as f32);
            if right <= px {
                continue;
            }
            let y0 = key as f32 * 8.0;
            let y1 = (y0 + 8.0).min(HEIGHT as f32);
            if y1 <= 0.0 || y0 >= HEIGHT as f32 {
                continue;
            }
            submitted += 1;
            area_sum += f64::from(right - px) * f64::from(y1 - y0);
            let x0i = px.floor().max(0.0) as usize;
            let x1i = (right.ceil().min(WIDTH as f32) as usize).min(WIDTH as usize);
            for x in x0i..x1i {
                row_bits[x / 64] |= 1u64 << (x % 64);
            }
        }
    }
    // 每行 bitset 只记横向覆盖；128 键 × 8px 正好铺满 1024px 高，按行高 8 还原因果像素。
    let unique: usize = covered
        .iter()
        .flat_map(|row| row.iter())
        .map(|w| w.count_ones() as usize)
        .sum::<usize>()
        * 8;
    (submitted, area_sum, unique)
}

fn print_overdraw(label: &str, model: &SynthMidi, screen_ticks: u32, left_ticks: f32) {
    let track_visible = vec![true; TRACKS];
    let (notes, area, unique) = screen_overdraw(model, left_ticks, screen_ticks, &track_visible);
    let screen = (WIDTH * HEIGHT) as f64;
    println!(
        "[overdraw {label}] visible raw candidates {notes}; instance area {:.0}px ({:.1}x screen); unique covered {}px ({:.1}% screen)",
        area,
        area / screen,
        unique,
        unique as f64 / screen * 100.0
    );
}

#[test]
#[ignore]
fn architecture_bench() {
    let requested_n = env_usize("YIN_ARCH_N", 1_000_000);
    let overlap = Overlap::parse(&std::env::var("YIN_ARCH_OVERLAP").unwrap_or_default());
    let (model, visible_per_screen, screen_ticks, total_notes) = build_synth(requested_n, overlap);
    println!(
        "== architecture requested_n={requested_n} overlap={} visible/screen={visible_per_screen} screen_ticks={screen_ticks} total_notes={total_notes} ==",
        overlap.name()
    );
    let Some((device, queue)) = headless_device() else {
        eprintln!("no gpu adapter");
        return;
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    let colors = make_colors(TRACKS);
    let frames = build_frames(screen_ticks, 3);
    print_overdraw("first", &model, screen_ticks, 0.0);
    print_overdraw(
        "scroll_end",
        &model,
        screen_ticks,
        2.0 * screen_ticks as f32,
    );

    let (cpu_log, cpu_imgs) = run_scheme(
        SchemeKind::Cpu,
        &device,
        &queue,
        format,
        &model,
        &colors,
        screen_ticks,
        &frames,
        None,
    );
    print!("{}", report_log("CPU-window", &cpu_log));

    let (gpu_log, _) = run_scheme(
        SchemeKind::GpuFull,
        &device,
        &queue,
        format,
        &model,
        &colors,
        screen_ticks,
        &frames,
        Some(&cpu_imgs),
    );
    print!("{}", report_log("GPU-full", &gpu_log));
    if let Some(init) = &gpu_log.init_metrics {
        print_init_detail(init);
    }

    let (a_log, _) = run_scheme(
        SchemeKind::BlockDirect,
        &device,
        &queue,
        format,
        &model,
        &colors,
        screen_ticks,
        &frames,
        Some(&cpu_imgs),
    );
    print!("{}", report_log("Block-direct (A)", &a_log));

    let (b_log, _) = run_scheme(
        SchemeKind::BlockCompute,
        &device,
        &queue,
        format,
        &model,
        &colors,
        screen_ticks,
        &frames,
        Some(&cpu_imgs),
    );
    print!("{}", report_log("Block-compute (B)", &b_log));

    // D：全曲原始音符 + 全部摘要常驻，仅当前候选的可见索引/args 工作区。
    // 帧耗时用同 compute 路径（GPU-full）作上界代理；工作区按实测 dispatch 候选容量估算。
    if let Some(init) = &gpu_log.init_metrics {
        let workspace_full = init.workspace_bytes as f64 / 1_048_576.0;
        let candidate_ws = gpu_log.candidate_max as f64 * (4.0 + 40.0 / 256.0) / 1_048_576.0;
        let d_est = (gpu_log.resident_gpu_mib - workspace_full + candidate_ws).max(0.0);
        println!(
            "[D-proxy NOT implemented] frame~=GPU-full | resident raw+summaries {:.1}MiB + local workspace(peak candidates {} -> {:.2}MiB) = {:.1}MiB (GPU-full resident {:.1}MiB, saves {:.1}MiB) | 8B-compressed raw would save {:.1}MiB (estimate only, not implemented)",
            gpu_log.resident_gpu_mib - workspace_full,
            gpu_log.candidate_max,
            candidate_ws,
            d_est,
            gpu_log.resident_gpu_mib,
            gpu_log.resident_gpu_mib - d_est,
            total_notes as f64 * 4.0 / 1_048_576.0,
        );
    }
    println!(
        "gpu_init_ms={:.1} cpu_first={:.1}ms",
        gpu_log.init_ms,
        ms(cpu_log.first.total())
    );
}

// ── 真实内容编辑对照 ──

fn mutate_key(model: &mut SynthMidi, key: u8, f: impl FnOnce(&mut Vec<Note>)) {
    let mut notes: Vec<Note> = model.buckets[key as usize].iter().cloned().collect();
    f(&mut notes);
    model.replace_key_notes(key, notes);
}

#[allow(clippy::too_many_arguments)]
fn edit_frame(
    device: &Device,
    queue: &Queue,
    model: &SynthMidi,
    view: &yinhe_types::PianoRollView,
    uniforms: Uniforms,
    cpu: &mut CpuPath,
    gpu: &mut GpuPath,
    track_visible: &[bool],
    track_selected: &HashSet<u16>,
    hidden: &HashSet<(u16, u32, u8)>,
    selection: &Selection,
    revisions: &[u64; KEY_COUNT],
    revision: u64,
) -> (FrameReport, FrameReport, Vec<u8>, Vec<u8>) {
    let cf = cpu.frame(
        device,
        queue,
        model,
        view,
        uniforms,
        track_visible,
        track_selected,
        hidden,
        selection,
        revisions,
    );
    let (cdc, cde) = cpu.draw_diag();
    let creport = FrameReport {
        prepare: cf.prepare,
        copy: cf.copy,
        upload: cf.upload,
        encode: cf.draw,
        wait: cf.wait,
        prepared_bytes: cf.upload_prepared_bytes,
        prepared_instances: if cf.changed { cf.instances } else { 0 },
        note_write_bytes: cf.upload_note_bytes,
        write_bytes: cf.upload_write_bytes,
        write_calls: cf.upload_write_calls,
        draw_calls: cdc,
        draw_entries: cde,
        candidate_capacity: 0,
    };
    let gf = gpu.frame_with_source(
        device,
        queue,
        model,
        None,
        uniforms,
        revision,
        revisions,
        track_visible,
        track_selected,
        hidden,
    );
    let (gdc, gde) = gpu.draw_diag();
    let greport = FrameReport {
        prepare: gf.prepare,
        copy: gf.copy,
        upload: gf.upload,
        encode: gf.draw,
        wait: gf.wait,
        prepared_bytes: 0,
        prepared_instances: 0,
        note_write_bytes: gf.upload_note_bytes,
        write_bytes: gf.upload_write_bytes,
        write_calls: gf.upload_write_calls,
        draw_calls: gdc,
        draw_entries: gde,
        candidate_capacity: gpu.candidate_capacity(),
    };
    let cimg = cpu.readback(device, queue);
    let gimg = gpu.readback(device, queue);
    (creport, greport, cimg, gimg)
}

fn print_edit(label: &str, cpu: &FrameReport, gpu: &FrameReport, px: usize) {
    println!(
        "[edit {label}] CPU main {:.2} total {:.2} (prep {:.2} up {:.2} enc {:.2} wait {:.2}) prep {:.1}MiB write {:.3}MiB/{}calls draw {} | GPU main {:.2} total {:.2} (up {:.2} wait {:.2}) note {:.3}MiB write {:.3}MiB/{}calls draw {} | pixel_diff {px}",
        ms(cpu.main_block()),
        ms(cpu.total()),
        ms(cpu.prepare),
        ms(cpu.upload),
        ms(cpu.encode),
        ms(cpu.wait),
        cpu.prepared_bytes as f64 / 1_048_576.0,
        cpu.write_bytes as f64 / 1_048_576.0,
        cpu.write_calls,
        cpu.draw_calls,
        ms(gpu.main_block()),
        ms(gpu.total()),
        ms(gpu.upload),
        ms(gpu.wait),
        gpu.note_write_bytes as f64 / 1_048_576.0,
        gpu.write_bytes as f64 / 1_048_576.0,
        gpu.write_calls,
        gpu.draw_calls,
    );
}

#[test]
#[ignore]
fn architecture_edit_bench() {
    let requested_n = env_usize("YIN_EDIT_N", 1_000_000);
    let overlap = Overlap::parse(&std::env::var("YIN_EDIT_OVERLAP").unwrap_or_default());
    let cases = ["revision-only", "move", "velocity", "insert", "delete"];
    println!(
        "== edit requested_n={requested_n} overlap={} ==",
        overlap.name()
    );
    let Some((device, queue)) = headless_device() else {
        eprintln!("no gpu adapter");
        return;
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    let colors = make_colors(TRACKS);
    let selection = Selection::default();
    let track_selected: HashSet<u16> = HashSet::new();
    let track_visible = vec![true; TRACKS];
    let hidden: HashSet<(u16, u32, u8)> = HashSet::new();
    let key = 60u8;

    for case in cases {
        let (mut model, _vis, screen_ticks, _total) = build_synth(requested_n, overlap);
        let ppu = WIDTH as f32 / screen_ticks as f32;
        let view = make_view(ppu, screen_ticks as f32 * ppu);
        let uniforms = make_uniforms(&view, TRACKS);
        let mut revisions = [0u64; KEY_COUNT];
        let mut revision = 0u64;
        let mut cpu = CpuPath::new(&device, &queue, format, &colors);
        cpu.set_lod_enabled(false);
        let mut gpu = GpuPath::new(&device, &queue, format, &colors);
        gpu.set_lod_enabled(false);
        let before = gpu.gpu_stats();
        let init = gpu.init_timed_source(&model, &revisions, &track_visible, &hidden, 0, false);
        let (init_bytes, init_calls, _) = stats_delta(before, gpu.gpu_stats());
        let init_bytes_est = init.notes_count as f64 * 12.0 / 1_048_576.0;
        // 预热两路径，确保中间屏窗口已建立、GPU 初始全量状态已稳定。
        let _ = edit_frame(
            &device,
            &queue,
            &model,
            &view,
            uniforms,
            &mut cpu,
            &mut gpu,
            &track_visible,
            &track_selected,
            &hidden,
            &selection,
            &revisions,
            revision,
        );
        let selected_start = model.buckets[key as usize]
            .iter()
            .nth(model.buckets[key as usize].len() / 2)
            .map(|n| (n.start_tick, n.end_tick, n.velocity))
            .unwrap_or((0, 1, 100));
        match case {
            "revision-only" => {}
            "move" => mutate_key(&mut model, key, |notes| {
                if let Some(n) = notes
                    .iter_mut()
                    .find(|n| n.start_tick == selected_start.0 && n.end_tick == selected_start.1)
                {
                    n.start_tick = n.start_tick.saturating_add(4);
                    n.end_tick = n.end_tick.saturating_add(4);
                }
            }),
            "velocity" => mutate_key(&mut model, key, |notes| {
                if let Some(n) = notes
                    .iter_mut()
                    .find(|n| n.start_tick == selected_start.0 && n.end_tick == selected_start.1)
                {
                    n.velocity = n.velocity.wrapping_add(1) % 127;
                }
            }),
            "insert" => mutate_key(&mut model, key, |notes| {
                let id = notes.iter().map(|n| n.id).max().unwrap_or(0) + 1;
                notes.push(Note {
                    id,
                    start_tick: selected_start.0,
                    end_tick: selected_start.0 + 32,
                    velocity: 90,
                    track: 3,
                });
            }),
            "delete" => mutate_key(&mut model, key, |notes| {
                if let Some(pos) = notes.iter().position(|n| {
                    n.start_tick == selected_start.0 && n.end_tick == selected_start.1
                }) {
                    notes.remove(pos);
                }
            }),
            _ => {}
        }
        revisions[key as usize] += 1;
        revision += 1;
        let (creport, greport, cimg, gimg) = edit_frame(
            &device,
            &queue,
            &model,
            &view,
            uniforms,
            &mut cpu,
            &mut gpu,
            &track_visible,
            &track_selected,
            &hidden,
            &selection,
            &revisions,
            revision,
        );
        let (_, px) = diff_images(&cimg, &gimg);
        print_edit(case, &creport, &greport, px);
        if case == "move" {
            println!(
                "  init: build {:.1}ms upload {:.1}ms notes {} ({:.1}MiB) write {:.1}MiB/{} calls",
                init.build_notes,
                init.upload_notes,
                init.notes_count,
                init_bytes_est,
                init_bytes as f64 / 1_048_576.0,
                init_calls,
            );
        }
    }

    // 撤销/重做：移动 -> 撤销回原位置 -> 重做；逐帧与原始/编辑后像素对照。
    let (mut model, _vis, screen_ticks, _total) = build_synth(requested_n, overlap);
    let ppu = WIDTH as f32 / screen_ticks as f32;
    let view = make_view(ppu, screen_ticks as f32 * ppu);
    let uniforms = make_uniforms(&view, TRACKS);
    let mut revisions = [0u64; KEY_COUNT];
    let mut revision = 0u64;
    let mut cpu = CpuPath::new(&device, &queue, format, &colors);
    cpu.set_lod_enabled(false);
    let mut gpu = GpuPath::new(&device, &queue, format, &colors);
    gpu.set_lod_enabled(false);
    let _ = gpu.init_timed_source(&model, &revisions, &track_visible, &hidden, 0, false);
    let (_, _, base_c, base_g) = edit_frame(
        &device,
        &queue,
        &model,
        &view,
        uniforms,
        &mut cpu,
        &mut gpu,
        &track_visible,
        &track_selected,
        &hidden,
        &selection,
        &revisions,
        revision,
    );
    let orig = model.buckets[key as usize]
        .iter()
        .nth(model.buckets[key as usize].len() / 2)
        .map(|n| (n.id, n.start_tick, n.end_tick))
        .unwrap_or((0, 0, 1));
    mutate_key(&mut model, key, |notes| {
        if let Some(n) = notes.iter_mut().find(|n| n.id == orig.0) {
            n.start_tick = orig.1.saturating_add(4);
            n.end_tick = orig.2.saturating_add(4);
        }
    });
    revisions[key as usize] += 1;
    revision += 1;
    let (c1, g1, cimg_edit, gimg_edit) = edit_frame(
        &device,
        &queue,
        &model,
        &view,
        uniforms,
        &mut cpu,
        &mut gpu,
        &track_visible,
        &track_selected,
        &hidden,
        &selection,
        &revisions,
        revision,
    );
    print_edit(
        "move-before-undo",
        &c1,
        &g1,
        diff_images(&cimg_edit, &gimg_edit).1,
    );
    // 撤销：恢复音符并递增修订号。
    mutate_key(&mut model, key, |notes| {
        if let Some(n) = notes.iter_mut().find(|n| n.id == orig.0) {
            n.start_tick = orig.1;
            n.end_tick = orig.2;
        }
    });
    revisions[key as usize] += 1;
    revision += 1;
    let (cu, gu, cimg_u, gimg_u) = edit_frame(
        &device,
        &queue,
        &model,
        &view,
        uniforms,
        &mut cpu,
        &mut gpu,
        &track_visible,
        &track_selected,
        &hidden,
        &selection,
        &revisions,
        revision,
    );
    let (_, px_cpu_undo_base) = diff_images(&base_c, &cimg_u);
    let (_, px_gpu_undo_cpu) = diff_images(&cimg_u, &gimg_u);
    let (_, px_gpu_undo_base) = diff_images(&base_g, &gimg_u);
    println!(
        "[edit undo pixels] CPU vs pre-edit base {px_cpu_undo_base}px; CPU vs GPU {px_gpu_undo_cpu}px; GPU vs GPU pre-edit base {px_gpu_undo_base}px"
    );
    print_edit("undo", &cu, &gu, px_gpu_undo_cpu);
    // 重做：再移动一次。
    mutate_key(&mut model, key, |notes| {
        if let Some(n) = notes.iter_mut().find(|n| n.id == orig.0) {
            n.start_tick = orig.1.saturating_add(4);
            n.end_tick = orig.2.saturating_add(4);
        }
    });
    revisions[key as usize] += 1;
    revision += 1;
    let (cr, gr, cimg_r, gimg_r) = edit_frame(
        &device,
        &queue,
        &model,
        &view,
        uniforms,
        &mut cpu,
        &mut gpu,
        &track_visible,
        &track_selected,
        &hidden,
        &selection,
        &revisions,
        revision,
    );
    let (_, px_cpu_redo_edit) = diff_images(&cimg_edit, &cimg_r);
    let (_, px_gpu_redo_cpu) = diff_images(&cimg_r, &gimg_r);
    let (_, px_gpu_redo_edit) = diff_images(&gimg_edit, &gimg_r);
    println!(
        "[edit redo pixels] CPU vs prior edited frame {px_cpu_redo_edit}px; CPU vs GPU {px_gpu_redo_cpu}px; GPU vs GPU prior edited frame {px_gpu_redo_edit}px"
    );
    print_edit("redo", &cr, &gr, px_gpu_redo_cpu);
}

// ── 真实黑乐谱：预构建八档 LOD、连续跨全部档位缩放、缩小换位再放大 ──

fn dense_tick_for_arch(path: &str, model: &YinModel) -> f32 {
    if let Ok(v) = std::env::var("YIN_ARCH_CENTER_TICK")
        && let Ok(v) = v.parse::<f32>()
    {
        return v;
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    let known = if name.contains("start.mid") {
        Some(3_068_928.0)
    } else if name.contains("Reptilian") {
        Some(506_880.0)
    } else if name.contains("Ouranos") {
        Some(1_196_544.0)
    } else if name.starts_with("5K") {
        Some(1_142_784.0)
    } else if name.contains("Night Voyager") {
        Some(1_680_384.0)
    } else if name.contains("恭喜发财") {
        Some(923_136.0)
    } else {
        None
    };
    known.unwrap_or(model.tick_length as f32 * 0.5)
}

#[allow(clippy::too_many_arguments)]
fn real_frame(
    device: &Device,
    queue: &Queue,
    model_arc: &Arc<YinModel>,
    view: &yinhe_types::PianoRollView,
    uniforms: Uniforms,
    cpu: &mut CpuPath,
    gpu: &mut GpuPath,
    track_visible: &[bool],
    track_selected: &HashSet<u16>,
    hidden: &HashSet<(u16, u32, u8)>,
    selection: &Selection,
    revisions: &[u64; KEY_COUNT],
) -> (FrameReport, FrameReport, Vec<u8>, Vec<u8>) {
    let cf = cpu.frame(
        device,
        queue,
        model_arc.as_ref(),
        view,
        uniforms,
        track_visible,
        track_selected,
        hidden,
        selection,
        revisions,
    );
    let (cdc, cde) = cpu.draw_diag();
    let creport = FrameReport {
        prepare: cf.prepare,
        copy: cf.copy,
        upload: cf.upload,
        encode: cf.draw,
        wait: cf.wait,
        prepared_bytes: cf.upload_prepared_bytes,
        prepared_instances: if cf.changed { cf.instances } else { 0 },
        note_write_bytes: cf.upload_note_bytes,
        write_bytes: cf.upload_write_bytes,
        write_calls: cf.upload_write_calls,
        draw_calls: cdc,
        draw_entries: cde,
        candidate_capacity: 0,
    };
    let gf = gpu.frame_with_source(
        device,
        queue,
        model_arc.as_ref(),
        Some(model_arc),
        uniforms,
        0,
        revisions,
        track_visible,
        track_selected,
        hidden,
    );
    let (gdc, gde) = gpu.draw_diag();
    let greport = FrameReport {
        prepare: gf.prepare,
        copy: gf.copy,
        upload: gf.upload,
        encode: gf.draw,
        wait: gf.wait,
        prepared_bytes: 0,
        prepared_instances: 0,
        note_write_bytes: gf.upload_note_bytes,
        write_bytes: gf.upload_write_bytes,
        write_calls: gf.upload_write_calls,
        draw_calls: gdc,
        draw_entries: gde,
        candidate_capacity: gpu.candidate_capacity(),
    };
    let cimg = cpu.readback(device, queue);
    let gimg = gpu.readback(device, queue);
    (creport, greport, cimg, gimg)
}

fn view_centered(ppu: f32, center_tick: f32) -> yinhe_types::PianoRollView {
    let scroll_x = (center_tick * ppu - WIDTH as f32 * 0.5).max(0.0);
    make_view(ppu, scroll_x)
}

fn level_label(ppu: f32) -> String {
    match select_summary_level(ppu) {
        Some(level) => format!("L{level}({})", SUMMARY_BLOCK_TICKS[level]),
        None => "RAW".to_string(),
    }
}

#[test]
#[ignore]
fn architecture_lod_bench() {
    let path = std::env::var("YIN_ARCH_MIDI").unwrap_or_else(|_| {
        "/Users/jieneng/Music/MIDIs/Ouranos - HDSQ & The Romanticist [v1.6.6].mid".to_string()
    });
    let label = std::env::var("YIN_ARCH_LABEL").unwrap_or_else(|_| {
        path.rsplit('/')
            .next()
            .unwrap_or(&path)
            .trim_end_matches(".mid")
            .to_string()
    });
    println!("== architecture LOD [{label}] path={path} ==");
    let t = Instant::now();
    let model_arc = Arc::new(yinhe_midi::parse_path(&path).expect("parse midi failed"));
    let model: &YinModel = model_arc.as_ref();
    let tick_length = model.tick_length.max(1);
    let tracks = model.tracks.len().max(1);
    let dense_tick = dense_tick_for_arch(&path, model);
    println!(
        "parse {:.1}ms notes {} tracks {} tick_len {tick_length} dense_tick {dense_tick:.0}",
        ms(t.elapsed()),
        model.note_count,
        tracks,
    );
    let Some((device, queue)) = headless_device() else {
        eprintln!("no gpu adapter");
        return;
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    let colors = make_colors(tracks);
    let track_visible = vec![true; tracks];
    let track_selected: HashSet<u16> = HashSet::new();
    let hidden: HashSet<(u16, u32, u8)> = HashSet::new();
    let selection = Selection::default();
    let revisions = [0u64; KEY_COUNT];

    let mut cpu = CpuPath::new(&device, &queue, format, &colors);
    let mut gpu = GpuPath::new(&device, &queue, format, &colors);
    cpu.set_lod_enabled(true);
    gpu.set_lod_enabled(true);

    let gpu_before = gpu_mb();
    let stats_before = gpu.gpu_stats();
    let t = Instant::now();
    let init = gpu.init_timed_source(model, &revisions, &track_visible, &hidden, 0, true);
    let gpu_init_wall = ms(t.elapsed());
    let (init_bytes, init_calls, _) = stats_delta(stats_before, gpu.gpu_stats());
    let init_peak = (gpu_mb() - gpu_before).max(0.0);
    print_init_detail(&init);
    println!(
        "[cold GPU init] wall {gpu_init_wall:.1}ms write {:.1}MiB/{} calls levels_ready={} gpu +{init_peak:.1}MiB",
        init_bytes as f64 / 1_048_576.0,
        init_calls,
        init.summary_levels.len(),
    );
    assert_eq!(
        init.summary_levels.len(),
        8,
        "all eight LOD levels must be prebuilt"
    );
    let mut max_candidate_cap = 0u32;

    // 1) 连续跨越全部八档 + 进入原始层
    let mut plan: Vec<(f32, &'static str)> = Vec::new();
    for level in 0..8 {
        let lower = if level == 0 {
            1e-5f32
        } else {
            4.0 / SUMMARY_BLOCK_TICKS[level - 1] as f32
        };
        let upper = 4.0 / SUMMARY_BLOCK_TICKS[level] as f32;
        let ppu = if level == 0 {
            upper * 0.9
        } else {
            (lower * upper).sqrt()
        };
        plan.push((ppu, "LOD"));
    }
    plan.push((0.32f32, "RAW"));
    plan.push((0.55f32, "RAW"));
    let mut seen_levels = 0u32;
    let mut max_diff = 0usize;
    let mut cpu_totals = Vec::new();
    let mut gpu_totals = Vec::new();
    let mut cpu_mains = Vec::new();
    let mut gpu_mains = Vec::new();
    let mut cpu_writes = 0u64;
    let mut gpu_writes = 0u64;
    println!("[zoom across all levels]");
    for (idx, (ppu, tag)) in plan.iter().enumerate() {
        let expected = select_summary_level(*ppu);
        let view = view_centered(*ppu, dense_tick);
        let uniforms = make_uniforms(&view, tracks);
        let (cr, gr, cimg, gimg) = real_frame(
            &device,
            &queue,
            &model_arc,
            &view,
            uniforms,
            &mut cpu,
            &mut gpu,
            &track_visible,
            &track_selected,
            &hidden,
            &selection,
            &revisions,
        );
        let (_, px) = diff_images(&cimg, &gimg);
        max_diff = max_diff.max(px);
        max_candidate_cap = max_candidate_cap.max(gr.candidate_capacity);
        if let Some(level) = expected {
            seen_levels |= 1 << level;
        }
        let gpu_lod = gpu.lod_block();
        let expected_block = expected.map(|l| SUMMARY_BLOCK_TICKS[l]);
        println!(
            "  step {idx:02} {tag} ppu={ppu:.6} expected={} gpu_lod={:?} match={} | CPU total {:.2} main {:.2} prep {:.1}MiB write {:.2}MiB draw {} | GPU total {:.2} main {:.2} write {:.2}MiB note {:.3}MiB calls {} draw {}/{}ent cap {} | diff {px}px",
            level_label(*ppu),
            gpu_lod,
            gpu_lod == expected_block,
            ms(cr.total()),
            ms(cr.main_block()),
            cr.prepared_bytes as f64 / 1_048_576.0,
            cr.write_bytes as f64 / 1_048_576.0,
            cr.draw_calls,
            ms(gr.total()),
            ms(gr.main_block()),
            gr.write_bytes as f64 / 1_048_576.0,
            gr.note_write_bytes as f64 / 1_048_576.0,
            gr.write_calls,
            gr.draw_calls,
            gr.draw_entries,
            gr.candidate_capacity,
        );
        cpu_totals.push(ms(cr.total()));
        gpu_totals.push(ms(gr.total()));
        cpu_mains.push(ms(cr.main_block()));
        gpu_mains.push(ms(gr.main_block()));
        cpu_writes += cr.write_bytes;
        gpu_writes += gr.write_bytes;
    }
    let cp = p50_max(&cpu_totals);
    let gp = p50_max(&gpu_totals);
    let cm = p50_max(&cpu_mains);
    let gm = p50_max(&gpu_mains);
    println!(
        "[zoom summary] levels_seen=0b{seen_levels:08b} max_pixel_diff={max_diff}px | CPU total P50/max {:.1}/{:.1} main {:.1}/{:.1} write {:.1}MiB | GPU total P50/max {:.1}/{:.1} main {:.1}/{:.1} write {:.1}MiB",
        cp.0,
        cp.1,
        cm.0,
        cm.1,
        cpu_writes as f64 / 1_048_576.0,
        gp.0,
        gp.1,
        gm.0,
        gm.1,
        gpu_writes as f64 / 1_048_576.0,
    );

    // 2) 缩小 → 换位置 → 逐档放大到原始层
    let jump_target = (model.tick_length as f32 * 0.82).min(model.tick_length as f32 - 1.0);
    let mut steps = Vec::new();
    steps.push((1, "overview-start"));
    steps.push((2, "jump-at-same-ppu"));
    for level in 3..8 {
        steps.push((level, "zoom-in"));
    }
    steps.push((8, "raw"));
    let mut seen2 = 0u32;
    let mut max_diff2 = 0usize;
    println!("[overview -> jump -> zoom to raw] jump_target={jump_target:.0}");
    let mut jump_cpu = Vec::new();
    let mut jump_gpu = Vec::new();
    for (idx, (which, label)) in steps.iter().enumerate() {
        let ppu = if *which == 8 {
            0.5f32
        } else {
            let level = *which as usize;
            let lower = if level == 0 {
                1e-5f32
            } else {
                4.0 / SUMMARY_BLOCK_TICKS[level - 1] as f32
            };
            let upper = 4.0 / SUMMARY_BLOCK_TICKS[level] as f32;
            (lower * upper).sqrt()
        };
        let center = if idx == 0 { 0.0 } else { jump_target };
        let view = view_centered(ppu, center);
        let uniforms = make_uniforms(&view, tracks);
        let (cr, gr, cimg, gimg) = real_frame(
            &device,
            &queue,
            &model_arc,
            &view,
            uniforms,
            &mut cpu,
            &mut gpu,
            &track_visible,
            &track_selected,
            &hidden,
            &selection,
            &revisions,
        );
        let (_, px) = diff_images(&cimg, &gimg);
        max_diff2 = max_diff2.max(px);
        max_candidate_cap = max_candidate_cap.max(gr.candidate_capacity);
        if let Some(level) = select_summary_level(ppu) {
            seen2 |= 1 << level;
        }
        println!(
            "  step {idx:02} {label} ppu={ppu:.6} {} gpu_lod={:?} | CPU total {:.2} main {:.2} write {:.2}MiB | GPU total {:.2} main {:.2} write {:.2}MiB cap {} | diff {px}px",
            level_label(ppu),
            gpu.lod_block(),
            ms(cr.total()),
            ms(cr.main_block()),
            cr.write_bytes as f64 / 1_048_576.0,
            ms(gr.total()),
            ms(gr.main_block()),
            gr.write_bytes as f64 / 1_048_576.0,
            gr.candidate_capacity,
        );
        jump_cpu.push(ms(cr.total()));
        jump_gpu.push(ms(gr.total()));
    }
    let jcp = p50_max(&jump_cpu);
    let jgp = p50_max(&jump_gpu);
    println!(
        "[jump+zoom summary] levels_seen=0b{seen2:08b} max_pixel_diff={max_diff2}px | CPU total P50/max {:.1}/{:.1} | GPU total P50/max {:.1}/{:.1}",
        jcp.0, jcp.1, jgp.0, jgp.1
    );

    // 3) 轨道显隐（总览摘要层）：首帧正确性与后台重建收敛
    let fit_ppu = WIDTH as f32 / tick_length as f32;
    if select_summary_level(fit_ppu).is_some() && tracks > 1 {
        let mut track_vis = vec![true; tracks];
        let view = make_view(fit_ppu, 0.0);
        let uniforms = make_uniforms(&view, tracks);
        let (_, _, base_cpu, _) = real_frame(
            &device,
            &queue,
            &model_arc,
            &view,
            uniforms,
            &mut cpu,
            &mut gpu,
            &track_vis,
            &track_selected,
            &hidden,
            &selection,
            &revisions,
        );
        for (label, hide) in [("hide", true), ("restore", false)] {
            track_vis[1] = !hide;
            let t = Instant::now();
            let cf = cpu.frame(
                &device,
                &queue,
                model_arc.as_ref(),
                &view,
                uniforms,
                &track_vis,
                &track_selected,
                &hidden,
                &selection,
                &revisions,
            );
            let cpu_ms = ms(t.elapsed());
            let cpu_img = cpu.readback(&device, &queue);
            let _ = cf;
            let mut first_diff = usize::MAX;
            let mut first_correct_frame: Option<usize> = None;
            let mut first_correct_ms: Option<f64> = None;
            let mut frames = 0usize;
            let mut max_frame_ms = 0.0f64;
            let mut total_upload = 0.0f64;
            let start = Instant::now();
            loop {
                let t_frame = Instant::now();
                let gf = gpu.frame_with_source(
                    &device,
                    &queue,
                    model_arc.as_ref(),
                    Some(&model_arc),
                    uniforms,
                    0,
                    &revisions,
                    &track_vis,
                    &track_selected,
                    &hidden,
                );
                let frame_ms = ms(t_frame.elapsed());
                max_frame_ms = max_frame_ms.max(frame_ms);
                max_candidate_cap = max_candidate_cap.max(gpu.candidate_capacity());
                total_upload += ms(gf.upload);
                let img = gpu.readback(&device, &queue);
                let (_, px) = diff_images(&cpu_img, &img);
                if frames == 0 {
                    first_diff = px;
                }
                if px == 0 && first_correct_frame.is_none() {
                    first_correct_frame = Some(frames);
                    first_correct_ms = Some(ms(start.elapsed()));
                }
                frames += 1;
                if px == 0 && gpu.is_settled(0, &revisions, &track_vis, &hidden) {
                    break;
                }
                if frames >= 240 {
                    break;
                }
                let sleep = 16.667 - ms(t_frame.elapsed());
                if sleep > 0.0 {
                    std::thread::sleep(Duration::from_secs_f64(sleep / 1e3));
                }
            }
            let wall = ms(start.elapsed());
            let final_img = gpu.readback(&device, &queue);
            let (_, final_diff) = diff_images(&cpu_img, &final_img);
            println!(
                "[track {label} LOD overview] CPU {:.1}ms | GPU first_diff {}px first_correct {:?}frame/{:?}ms settle {}frames/{:.1}ms max_frame {:.1}ms upload_sum {:.1}ms final_diff {final_diff}px",
                cpu_ms,
                first_diff,
                first_correct_frame,
                first_correct_ms,
                frames,
                wall,
                max_frame_ms,
                total_upload,
            );
            let _ = &base_cpu;
        }
    } else {
        println!("[track LOD overview] skipped (fit_ppu not summary layer or single track)");
    }

    // D 代理与显存估算
    let gpu_resident = (gpu_mb() - gpu_before).max(0.0);
    let workspace_full = init.workspace_bytes as f64 / 1_048_576.0;
    let candidate_cap = max_candidate_cap;
    let candidate_ws = candidate_cap as f64 * (4.0 + 40.0 / 256.0) / 1_048_576.0;
    let d_est = (gpu_resident - workspace_full + candidate_ws).max(0.0);
    println!(
        "[D-proxy NOT implemented] full GPU resident {:.1}MiB (raw+summaries {:.1}MiB + full workspace {:.1}MiB); D estimate with max observed candidate cap {} -> workspace {:.2}MiB = {:.1}MiB (single workspace; double-buffer x2={:.2}MiB); 8B raw save estimate {:.1}MiB (not implemented)",
        gpu_resident,
        gpu_resident - workspace_full,
        workspace_full,
        candidate_cap,
        candidate_ws,
        d_est,
        candidate_ws * 2.0,
        model.note_count as f64 * 4.0 / 1_048_576.0,
    );
    println!(
        "[lod bench end] gpu init {:.1}ms parse+all steps wall {:.1}s",
        gpu_init_wall,
        t.elapsed().as_secs_f64()
    );
}
