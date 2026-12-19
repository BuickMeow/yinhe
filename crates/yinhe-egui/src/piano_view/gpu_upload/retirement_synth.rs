//! CPU Cull vs GPU Cull 候选量缩放矩阵基准（ignored）。
//!
//! 固定 1536×1024 视口、关闭 LOD，构造三个可见跨度的合成黑乐谱：
//! - 低重叠：同键音符时间区间互不重叠、几何不重复
//! - 高重叠：同键 32 个同起点、不同长度/轨道的重音组，区间大幅重叠但几何不重复
//! - 完全重合：同键同起止重音，仅轨道/力度不同（CPU 原始层压紧只留最上层）
//!
//! 运行单行：
//!   YIN_SYNTH_N=1000000 YIN_SYNTH_OVERLAP=low \
//!     cargo test -p yinhe-egui --release retirement_synth_bench -- --ignored --nocapture
//!
//! 环境变量：
//!   YIN_SYNTH_N       每屏可见候选量（默认 100_000）
//!   YIN_SYNTH_OVERLAP low | high | exact（默认 low）
//!   YIN_SYNTH_STATIC_FRAMES 静止观测帧数（默认 3）

use std::collections::HashSet;
use std::time::{Duration, Instant};

use wgpu::TextureFormat;
use yinhe_core::Selection;
use yinhe_types::{KEY_COUNT, Note, NoteBucket, NoteSource};

use super::retirement_bench::{
    CpuPath, FrameMetrics, GpuPath, WIDTH, make_colors, make_uniforms, make_view,
};
use super::test_util::{diff_images, headless_device};

const TRACKS: usize = 64;
const SCREENS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Overlap {
    Low,
    High,
    Exact,
}

impl Overlap {
    pub(super) fn parse(raw: &str) -> Self {
        match raw {
            "high" => Self::High,
            "exact" => Self::Exact,
            _ => Self::Low,
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::High => "high",
            Self::Exact => "exact",
        }
    }
}

pub(super) struct SynthMidi {
    pub(super) buckets: Box<[NoteBucket; KEY_COUNT]>,
    pub(super) tick_len: u64,
    /// 基准编辑产生的净变化日志（模拟生产 Document 的 pending 日志）。
    pub(super) pending_note_deltas: Vec<yinhe_editor_core::history::NoteDelta>,
}

impl SynthMidi {
    /// 基准用：替换某 key 的排序音符桶（真实内容编辑后重建桶，不计入渲染帧耗时）。
    pub(super) fn replace_key_notes(&mut self, key: u8, mut notes: Vec<Note>) {
        use std::collections::HashMap;
        let old: HashMap<u32, Note> = self.buckets[key as usize]
            .iter()
            .map(|n| (n.id, *n))
            .collect();
        notes.sort_by_key(|n| (n.start_tick, n.end_tick, n.track));
        let new: HashMap<u32, Note> = notes.iter().map(|n| (n.id, *n)).collect();
        let mut before = Vec::new();
        let mut after = Vec::new();
        for (id, old_note) in &old {
            match new.get(id) {
                Some(new_note) if new_note == old_note => {}
                Some(new_note) => {
                    before.push((*old_note, key));
                    after.push((*new_note, key));
                }
                None => before.push((*old_note, key)),
            }
        }
        for (id, new_note) in &new {
            if !old.contains_key(id) {
                after.push((*new_note, key));
            }
        }
        if !before.is_empty() || !after.is_empty() {
            self.pending_note_deltas
                .push(yinhe_editor_core::history::NoteDelta { before, after });
        }
        self.buckets[key as usize] = NoteBucket::from_sorted(notes);
    }

    pub(super) fn take_pending_deltas(&mut self) -> Vec<yinhe_editor_core::history::NoteDelta> {
        std::mem::take(&mut self.pending_note_deltas)
    }
}

impl NoteSource for SynthMidi {
    fn key_notes(&self, key: u8) -> &NoteBucket {
        &self.buckets[key as usize]
    }

    fn duration(&self) -> f64 {
        60.0
    }

    fn tick_length(&self) -> Option<u64> {
        Some(self.tick_len)
    }
}

pub(super) fn build_synth(
    visible_per_screen: usize,
    overlap: Overlap,
) -> (SynthMidi, u32, u32, usize) {
    let per_key = visible_per_screen.div_ceil(128).max(1);
    let screen_ticks = match overlap {
        Overlap::Low => (per_key as u32).max(1536),
        Overlap::High => {
            let groups = per_key.div_ceil(32).max(1) as u32;
            (groups * 32).max(1536)
        }
        Overlap::Exact => 1536,
    };
    let mut total = 0usize;
    let buckets: [NoteBucket; KEY_COUNT] = std::array::from_fn(|key| {
        if key >= 128 {
            return NoteBucket::from_sorted(Vec::new());
        }
        let mut notes = Vec::with_capacity(per_key * SCREENS);
        let mut id = (key as u32).wrapping_mul(1_000_000_007).wrapping_add(1);
        for screen in 0..SCREENS {
            let base = screen as u32 * screen_ticks;
            match overlap {
                Overlap::Low => {
                    for i in 0..per_key {
                        let start =
                            base + ((i as u64 * u64::from(screen_ticks)) / per_key as u64) as u32;
                        notes.push(Note {
                            id,
                            start_tick: start,
                            end_tick: start + 1,
                            velocity: 40 + (i % 88) as u8,
                            track: ((key * 13 + i * 7 + screen * 3) % TRACKS) as u16,
                        });
                        id = id.wrapping_add(1);
                    }
                }
                Overlap::High => {
                    for i in 0..per_key {
                        let group = i / 32;
                        let member = i % 32;
                        let start = base + (group as u32) * 32;
                        notes.push(Note {
                            id,
                            start_tick: start,
                            end_tick: start + 1 + member as u32,
                            velocity: 40 + ((group + member) % 88) as u8,
                            track: ((key * 5 + group * 3 + member) % TRACKS) as u16,
                        });
                        id = id.wrapping_add(1);
                    }
                }
                Overlap::Exact => {
                    let start = base + screen_ticks / 2;
                    for i in 0..per_key {
                        notes.push(Note {
                            id,
                            start_tick: start,
                            end_tick: start + 1,
                            velocity: 40 + (i % 88) as u8,
                            track: (i % TRACKS) as u16,
                        });
                        id = id.wrapping_add(1);
                    }
                }
            }
        }
        total += notes.len();
        NoteBucket::from_sorted(notes)
    });
    let actual_per_screen = per_key * 128;
    let model = SynthMidi {
        buckets: Box::new(buckets),
        tick_len: u64::from(screen_ticks) * SCREENS as u64,
        pending_note_deltas: Vec::new(),
    };
    (model, actual_per_screen as u32, screen_ticks, total)
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

fn stat(values: &[f64]) -> (f64, f64, f64) {
    if values.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    let mut v = values.to_vec();
    v.sort_by(f64::total_cmp);
    let p50 = v[v.len() / 2];
    let p95 = v[((v.len() as f64 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(v.len() - 1)];
    (p50, p95, *v.last().unwrap())
}

fn gpu_mb() -> f64 {
    yinhe_memtrace::gpu_resource_bytes() as f64 / 1_048_576.0
}

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn cpu_upload_bytes(fm: &FrameMetrics) -> usize {
    fm.upload_write_bytes as usize
}

struct Acc {
    cpu_block: Vec<f64>,
    cpu_upload: Vec<f64>,
    cpu_draw: Vec<f64>,
    cpu_total: Vec<f64>,
    cpu_prepared_bytes: u64,
    cpu_write_calls: u64,
    cpu_upload_bytes: u64,
    gpu_block: Vec<f64>,
    gpu_draw: Vec<f64>,
    gpu_total: Vec<f64>,
    gpu_upload_bytes: usize,
    rebuilds: usize,
}

impl Acc {
    fn new() -> Self {
        Self {
            cpu_block: Vec::new(),
            cpu_upload: Vec::new(),
            cpu_draw: Vec::new(),
            cpu_total: Vec::new(),
            cpu_prepared_bytes: 0,
            cpu_write_calls: 0,
            cpu_upload_bytes: 0,
            gpu_block: Vec::new(),
            gpu_draw: Vec::new(),
            gpu_total: Vec::new(),
            gpu_upload_bytes: 0,
            rebuilds: 0,
        }
    }

    fn push(&mut self, cpu: &FrameMetrics, gpu: &FrameMetrics) {
        self.cpu_block.push(ms(cpu.prepare));
        self.cpu_upload.push(ms(cpu.upload));
        self.cpu_draw.push(ms(cpu.draw));
        self.cpu_total.push(ms(cpu.total()));
        self.cpu_prepared_bytes += cpu.upload_prepared_bytes;
        self.cpu_write_calls += u64::from(cpu.upload_write_calls);
        self.cpu_upload_bytes += cpu_upload_bytes(cpu) as u64;
        self.rebuilds += usize::from(cpu.changed);
        self.gpu_block.push(ms(gpu.upload));
        self.gpu_draw.push(ms(gpu.draw));
        self.gpu_total.push(ms(gpu.total()));
    }

    fn print(&self, label: &str) {
        let cb = stat(&self.cpu_block);
        let cu = stat(&self.cpu_upload);
        let cd = stat(&self.cpu_draw);
        let ct = stat(&self.cpu_total);
        let gb = stat(&self.gpu_block);
        let gd = stat(&self.gpu_draw);
        let gt = stat(&self.gpu_total);
        println!(
            "[{label}] n={} rebuilds={} | CPU block {:.2}/{:.2}/{:.2} upload {:.2}/{:.2}/{:.2} (prep {:.1} MiB / write {:.1} MiB / {} calls) draw {:.2}/{:.2}/{:.2} total {:.2}/{:.2}/{:.2} ms | GPU block {:.2}/{:.2}/{:.2} draw {:.2}/{:.2}/{:.2} total {:.2}/{:.2}/{:.2} ms gpu_up {:.1} MiB",
            self.cpu_block.len(),
            self.rebuilds,
            cb.0,
            cb.1,
            cb.2,
            cu.0,
            cu.1,
            cu.2,
            self.cpu_prepared_bytes as f64 / 1_048_576.0,
            self.cpu_upload_bytes as f64 / 1_048_576.0,
            self.cpu_write_calls,
            cd.0,
            cd.1,
            cd.2,
            ct.0,
            ct.1,
            ct.2,
            gb.0,
            gb.1,
            gb.2,
            gd.0,
            gd.1,
            gd.2,
            gt.0,
            gt.1,
            gt.2,
            self.gpu_upload_bytes as f64 / 1_048_576.0,
        );
    }
}

#[test]
#[ignore]
fn retirement_synth_bench() {
    let requested_n = env_usize("YIN_SYNTH_N", 100_000);
    let overlap = Overlap::parse(&std::env::var("YIN_SYNTH_OVERLAP").unwrap_or_default());
    let static_frames = env_usize("YIN_SYNTH_STATIC_FRAMES", 3).max(1);
    println!(
        "== synth requested_n={requested_n} overlap={} ==",
        overlap.name()
    );
    let t = Instant::now();
    let (model, visible_per_screen, screen_ticks, total_notes) = build_synth(requested_n, overlap);
    let ppu = WIDTH as f32 / screen_ticks as f32;
    println!(
        "model build {:.1}ms | visible/screen={} per_screen_ticks={} ppu={:.6} screens={} total_notes={} ({:.1} MiB Note) tick_len={}",
        t.elapsed().as_secs_f64() * 1e3,
        visible_per_screen,
        screen_ticks,
        ppu,
        SCREENS,
        total_notes,
        total_notes as f64 * std::mem::size_of::<Note>() as f64 / 1_048_576.0,
        model.tick_len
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
    let mut revisions = [0u64; KEY_COUNT];
    let mut revision = 0u64;

    let mut cpu = CpuPath::new(&device, &queue, format, &colors);
    let mut gpu = GpuPath::new(&device, &queue, format, &colors);
    cpu.set_lod_enabled(false);
    gpu.set_lod_enabled(false);

    let gpu_before = gpu_mb();
    let t = Instant::now();
    let init = gpu.init_timed_source(&model, &revisions, &track_visible, &hidden, revision, false);
    let init_total = t.elapsed().as_secs_f64() * 1e3;
    let gpu_delta = gpu_mb() - gpu_before;
    println!(
        "[gpu_init] total {init_total:.1}ms build_notes={:.1}ms upload_notes={:.1}ms ({} notes, {:.1} MiB) gpu_resident_delta={gpu_delta:.1} MiB",
        init.build_notes,
        init.upload_notes,
        init.notes_count,
        init.notes_count as f64 * 12.0 / 1_048_576.0
    );

    let f = screen_ticks as f32;
    let step = |cpu: &mut CpuPath,
                gpu: &mut GpuPath,
                left_ticks: f32,
                revisions: &[u64; KEY_COUNT],
                revision: u64|
     -> (FrameMetrics, FrameMetrics) {
        let view = make_view(ppu, left_ticks * ppu);
        let uniforms = make_uniforms(&view, TRACKS);
        let cf = cpu.frame(
            &device,
            &queue,
            &model,
            &view,
            uniforms,
            &track_visible,
            &track_selected,
            &hidden,
            &selection,
            revisions,
        );
        let gf = gpu.frame_with_source(
            &device,
            &queue,
            &model,
            None,
            uniforms,
            revision,
            revisions,
            &track_visible,
            &track_selected,
            &hidden,
        );
        (cf, gf)
    };

    // 首次进入视口（左沿 0）
    let (cf, gf) = step(&mut cpu, &mut gpu, 0.0, &revisions, revision);
    let mut first = Acc::new();
    first.push(&cf, &gf);
    first.print("first");
    let cpu_img = cpu.readback(&device, &queue);
    let gpu_img = gpu.readback(&device, &queue);
    let (bytes, pixels) = diff_images(&cpu_img, &gpu_img);
    println!(
        "[pixel_first] diff {bytes} bytes / {pixels} px ({} bytes)",
        cpu_img.len()
    );

    // 视口静止（重复帧）
    let mut still = Acc::new();
    for _ in 0..static_frames {
        let (cf, gf) = step(&mut cpu, &mut gpu, 0.0, &revisions, revision);
        still.push(&cf, &gf);
    }
    still.print("still");

    // 连续滚动：跨过预取窗口边界（0.35S 0.7S 1.05S 1.4S 1.75S 2.0S）
    let mut scroll = Acc::new();
    for frac in [0.35f32, 0.7, 1.05, 1.4, 1.75, 2.0] {
        let (cf, gf) = step(&mut cpu, &mut gpu, frac * f, &revisions, revision);
        scroll.push(&cf, &gf);
        if (frac - 0.7).abs() < 0.01 || (frac - 1.75).abs() < 0.01 {
            println!(
                "  scroll frac={frac:.2} cpu_changed={} instances={} cpu_total={:.2}ms gpu_total={:.2}ms",
                cf.changed,
                cf.instances,
                ms(cf.total()),
                ms(gf.total())
            );
        }
    }
    scroll.print("scroll");

    // 连续随机跳转
    let mut jump = Acc::new();
    for frac in [0.85f32, 0.05, 0.65, 0.25, 0.95, 0.45, 0.75, 0.15] {
        let (cf, gf) = step(&mut cpu, &mut gpu, frac * f, &revisions, revision);
        jump.push(&cf, &gf);
    }
    jump.print("jump");

    // 单键编辑后重建（key 60，连续 3 次）
    // 先切到中间屏并稳定一帧（不计入 edit 统计）
    let _ = step(&mut cpu, &mut gpu, f, &revisions, revision);
    let key = 60u8;
    let key_notes = model.key_notes(key).len();
    let gpu_key_bytes = key_notes * 12;
    let mut edit = Acc::new();
    for _ in 0..3 {
        revisions[key as usize] += 1;
        revision += 1;
        let (cf, gf) = step(&mut cpu, &mut gpu, f, &revisions, revision);
        edit.gpu_upload_bytes += gpu_key_bytes;
        edit.push(&cf, &gf);
    }
    edit.print("edit");
    println!(
        "  edit key={key} key_notes={key_notes} gpu_key_bytes={:.1} MiB",
        gpu_key_bytes as f64 / 1_048_576.0
    );
}
