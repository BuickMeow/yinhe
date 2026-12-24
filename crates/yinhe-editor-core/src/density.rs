//! 滚动条音符密度预览的派生数据。
//!
//! 全曲可见音符按 `(key, tick 桶)` 计数：**每个 key 一行**（全分辨率，
//! 只含当前可见轨道的音符）。行数随项目音域取 128（常规）或 256
//! （含扩展音域 key ≥ 128 的音符）——与 AR lane 的纵向音域一致。
//! 绘制端按滚动条的实际像素高度把 key 行聚合
//! 成像素行（24px 高 → 24 行 × 5.3 key/行；滚动条加高则自动更细），
//! 每帧绘制成本 O(桶数 × key 行)，与音符数无关——1 亿音符也只是"计数更大"。
//!
//! 增量机制与音频/GPU 上传同构：对比 `note_revisions` 快照找出脏 key，
//! 只重扫脏 key（覆盖整行计数）。`sync` 每帧在预算内处理一部分，
//! UI 线程永不被全量扫描阻塞。轨道显隐变化用 `bucket_track_stats`
//! 定位"含该轨的 key"，同样只重扫受影响的 key。

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use yinhe_core::YinModel;
use yinhe_types::NoteSource;

/// 全局单调版本源：密度内容每次变化取一个新值，供绘制端纹理缓存失效判定。
///
/// 刻意用全局计数器而非 per-map 自增——切换文档时两份数据的版本号不可能
/// 撞车（否则纹理缓存会误判命中、显示上一份文档的图）。
static NEXT_DENSITY_VERSION: AtomicU64 = AtomicU64::new(1);

fn next_density_version() -> u64 {
    NEXT_DENSITY_VERSION.fetch_add(1, Ordering::Relaxed)
}

/// 初始桶宽（tick）：1 tick 起步，`ensure_layout` 按曲长收放到
/// 「桶数不超过 [`MAX_BUCKETS`] 的最小 2 的幂」，让横向分辨率随曲长提高。
const INITIAL_BUCKET_TICKS: u32 = 1;
/// 桶数上限（2 的幂保证翻倍不改变对齐）。超出后桶宽翻倍。
const MAX_BUCKETS: usize = 8192;

/// 曲长对应的桶宽（tick）：桶数不超过 [`MAX_BUCKETS`] 的最小 2 的幂。
///
/// 固定桶宽（旧版 1024 tick）会让短曲的有效列数远小于滚动条像素宽度，
/// 预览出现周期空白；自适应后常见曲长都能用满横向分辨率，且桶宽只依赖
/// 曲长，与 PPQ 无关。
fn bucket_ticks_for(tick_len: u64) -> u32 {
    let mut bucket = 1u32;
    while tick_len.max(1).div_ceil(bucket as u64) > MAX_BUCKETS as u64 {
        bucket = bucket.saturating_mul(2);
    }
    bucket
}
/// 每帧默认重扫预算：显著低于一帧的渲染开销，编辑期不掉帧。
pub const SYNC_BUDGET: Duration = Duration::from_millis(4);

/// 预览统计的键数上限（128 = 常规，256 = 含扩展音域）。实际行数由
/// 模型是否含 key ≥ 128 的音符决定，见 [`NoteDensityMap::ensure_key_span`]。
pub const PREVIEW_KEYS: usize = 256;
/// 常规音域键数（无 key ≥ 128 音符时的预览行数）。
const REGULAR_KEYS: usize = 128;

/// `dominant` 数组中的"无数据"哨兵。
pub const NO_TRACK: u32 = u32::MAX;

/// 滚动条绘制的只读视图。
pub struct NoteDensityView<'a> {
    /// `n_keys × n_buckets` 行主序：`rows[key * n_buckets + bucket]`
    /// = 该 key 在该 tick 桶的可见音符数。tick 覆盖
    /// `[0, n_buckets * bucket_ticks)`，之外（滚动条 padding 区）视为 0。
    pub rows: &'a [u32],
    /// 与 `rows` 同形状：每格计数最大的轨道 id（[`NO_TRACK`] = 无数据）。
    /// 绘制端用它按轨道色着色；并列取 track id 小者。
    pub dominant: &'a [u32],
    /// 行数（128 = 常规，256 = 含扩展音域）。
    pub n_keys: usize,
    /// 每行的桶数。
    pub n_buckets: usize,
    /// 每桶覆盖的 tick 数。
    pub bucket_ticks: u32,
    /// 单个 (key, 桶) 格的最大计数（亮度归一化基准；绘制端聚合后允许超过）。
    /// 0 = 无数据。
    pub max_count: u32,
    /// 内容版本：每次计数/布局变化取全局新值（绘制端纹理缓存失效判定）。
    pub version: u64,
}

/// 全曲音符密度（每 key 一行 × tick 桶）。
pub struct NoteDensityMap {
    bucket_ticks: u32,
    n_buckets: usize,
    /// 行数（128 / 256），由模型的扩展音域决定。
    n_keys: usize,
    /// `n_keys × n_buckets` 行主序计数（已按可见轨道过滤）。
    rows: Vec<u32>,
    /// 与 `rows` 同形状的主导轨（每格计数最大的 track，`NO_TRACK` = 无）。
    dominant: Vec<u32>,
    /// 每行的最大格计数（维护全局 `max_count` 用，避免全量扫描）。
    row_max: Vec<u32>,
    max_count: u32,
    /// 内容版本（见 [`NoteDensityView::version`]）。
    version: u64,
    /// 每个 key 上次重扫时的 revision；`None` = 必须重扫（新模型/桶宽变化）。
    rev_snapshot: Vec<Option<u64>>,
    visible_snapshot: Vec<bool>,
    model_ptr: usize,
    /// 待重扫 key（配合 `pending_mask` 去重）。
    pending: Vec<u8>,
    pending_mask: Vec<bool>,
    /// 下一次 `sync` 需要全量并行重建（模型换代/桶宽变化/音域变化）。
    full_rebuild_due: bool,
    /// `rescan_key` 的复用缓冲，避免每次分配。
    scratch: Vec<u32>,
    /// 主导轨统计的每桶临时计数（复用，避免每次分配）。
    track_scratch: Vec<(u16, u32)>,
}

impl Default for NoteDensityMap {
    fn default() -> Self {
        Self::new()
    }
}

impl NoteDensityMap {
    pub fn new() -> Self {
        Self {
            bucket_ticks: INITIAL_BUCKET_TICKS,
            n_buckets: 0,
            n_keys: REGULAR_KEYS,
            rows: Vec::new(),
            dominant: Vec::new(),
            row_max: vec![0; REGULAR_KEYS],
            max_count: 0,
            version: next_density_version(),
            rev_snapshot: vec![None; REGULAR_KEYS],
            visible_snapshot: Vec::new(),
            model_ptr: 0,
            pending: Vec::new(),
            pending_mask: vec![false; REGULAR_KEYS],
            full_rebuild_due: true,
            scratch: Vec::new(),
            track_scratch: Vec::new(),
        }
    }

    /// 绘制视图（为空/未就绪时 `max_count == 0`）。
    pub fn view(&self) -> NoteDensityView<'_> {
        NoteDensityView {
            rows: &self.rows,
            dominant: &self.dominant,
            n_keys: self.n_keys,
            n_buckets: self.n_buckets,
            bucket_ticks: self.bucket_ticks.max(1),
            max_count: self.max_count,
            version: self.version,
        }
    }

    /// 每帧调用：在 `budget` 内增量重扫脏 key。至少完成一个 key
    /// （预算再小也不会饿死），其余留到下帧。
    pub fn sync(&mut self, model: &YinModel, track_visible: &[bool], budget: Duration) {
        self.ensure_model(model);
        self.ensure_key_span(model);
        self.ensure_layout(model.view_tick_length());
        if self.full_rebuild_due {
            self.full_rebuild_due = false;
            self.rebuild_all(model, track_visible);
        }
        self.collect_visible_changes(model, track_visible);
        self.collect_revision_changes(model);
        self.consume(model, track_visible, budget);
    }

    // ── 内部 ──

    /// 模型换代 / 桶宽变化：清空计数与快照，下一次 `sync` 全量并行重扫。
    ///
    /// `rescale_ppq` 就地替换 `doc.data.model` 后必须显式调用（tick 语义
    /// 全变）；其余模型替换由 [`Self::ensure_model`] 的指针检测兜底。
    pub fn reset(&mut self) {
        self.reset_counts();
        self.rev_snapshot.fill(None);
        self.visible_snapshot.clear();
        self.pending.clear();
        self.pending_mask.fill(false);
        self.full_rebuild_due = true;
    }

    /// 模型替换检测（加载/新建/undo 恢复）：指针变化即为新模型。
    /// 指针复用（ABA）概率极低且叠加 revision 对比兜底；rescale 等
    /// 显式替换点直接调用 [`Self::reset`]。
    fn ensure_model(&mut self, model: &YinModel) {
        let ptr = model as *const YinModel as usize;
        if ptr == self.model_ptr {
            return;
        }
        self.model_ptr = ptr;
        self.reset();
    }

    /// 预览行数：常规 128；项目出现 key ≥ 128 的音符时切成 256。
    /// 行数变化会让旧的行主序布局作废，必须重新分配并全量重建。
    fn ensure_key_span(&mut self, model: &YinModel) {
        let n_keys = model.display_key_count() as usize;
        if n_keys == self.n_keys {
            return;
        }
        self.n_keys = n_keys;
        self.rows.clear();
        self.dominant.clear();
        self.n_buckets = 0; // 强制 grow 按新行数重新分配
        self.row_max = vec![0; n_keys];
        self.rev_snapshot = vec![None; n_keys];
        self.pending_mask = vec![false; n_keys];
        self.visible_snapshot.clear();
        self.pending.clear();
        self.full_rebuild_due = true;
        self.version = next_density_version();
    }

    /// 桶宽/桶数维护：桶宽取「桶数不超过上限的最小 2 的幂」（分辨率随曲长
    /// 自动提高，且只依赖曲长，与 PPQ 无关）；桶数按需增长（1.5x 摊还，
    /// 曲尾连续加音符不频繁重排）。
    fn ensure_layout(&mut self, tick_len: u64) {
        let tick_len = tick_len.max(1);
        let bucket = bucket_ticks_for(tick_len);
        if bucket != self.bucket_ticks {
            self.bucket_ticks = bucket;
            self.reset();
        }
        let need = tick_len.div_ceil(self.bucket_ticks as u64) as usize;
        if need > self.n_buckets {
            self.grow(need);
        }
    }

    /// 行主序数组扩容（补零保留旧数据）。
    fn grow(&mut self, need: usize) {
        let old_n = self.n_buckets;
        let n = need.max(old_n + old_n / 2).max(16);
        let n_keys = self.n_keys;
        let mut new_rows = vec![0u32; n_keys * n];
        let mut new_dominant = vec![NO_TRACK; n_keys * n];
        if old_n > 0 {
            for k in 0..n_keys {
                new_rows[k * n..k * n + old_n]
                    .copy_from_slice(&self.rows[k * old_n..k * old_n + old_n]);
                new_dominant[k * n..k * n + old_n]
                    .copy_from_slice(&self.dominant[k * old_n..k * old_n + old_n]);
            }
        }
        self.rows = new_rows;
        self.dominant = new_dominant;
        self.scratch.resize(n, 0);
        self.n_buckets = n;
        self.version = next_density_version();
    }

    fn reset_counts(&mut self) {
        self.rows.fill(0);
        self.dominant.fill(NO_TRACK);
        self.row_max.fill(0);
        self.max_count = 0;
        self.version = next_density_version();
    }

    fn mark(&mut self, key: usize) {
        if key >= self.n_keys {
            return;
        }
        if !self.pending_mask[key] {
            self.pending_mask[key] = true;
            self.pending.push(key as u8);
        }
    }

    /// 显隐变化：用 `bucket_track_stats` 找出"含该轨的 key"重扫。
    /// 只算变化的 track（通常 1 个）；长度差按新增轨默认可见处理。
    fn collect_visible_changes(&mut self, model: &YinModel, visible: &[bool]) {
        if visible == self.visible_snapshot.as_slice() {
            return;
        }
        let n = visible.len().max(self.visible_snapshot.len());
        for t in 0..n {
            let old = self.visible_snapshot.get(t).copied().unwrap_or(true);
            let new = visible.get(t).copied().unwrap_or(true);
            if old == new {
                continue;
            }
            let track = t as u16;
            for (k, stats) in model
                .bucket_track_stats
                .iter()
                .enumerate()
                .take(self.n_keys)
            {
                if stats.contains_key(&track) {
                    self.mark(k);
                }
            }
            // 区域派生桶不参与 bucket_track_stats；含该轨的区域所在 key 也要
            // 重扫，否则纯区域轨显隐变化后滚动条仍显示旧计数。
            if model.regions.values().any(|region| region.track == track) {
                for k in 0..self.n_keys {
                    if model.has_region_view(k as u8) {
                        self.mark(k);
                    }
                }
            }
        }
        self.visible_snapshot = visible.to_vec();
    }

    /// revision 变化（编辑/undo/批量，由 note_write 统一 bump）→ 标脏。
    /// 分帧期间已扫过的 key 快照已更新，不会重复入队。
    fn collect_revision_changes(&mut self, model: &YinModel) {
        for k in 0..self.n_keys {
            if self.rev_snapshot[k] != Some(model.note_revisions[k]) {
                self.mark(k);
            }
        }
    }

    /// 预算内消费待重扫队列。
    fn consume(&mut self, model: &YinModel, visible: &[bool], budget: Duration) {
        if self.pending.is_empty() {
            return;
        }
        let start = Instant::now();
        let mut rescanned = false;
        while let Some(k) = self.pending.pop() {
            self.pending_mask[k as usize] = false;
            self.rescan_key(model, visible, k as usize);
            rescanned = true;
            if self.pending.is_empty() {
                break;
            }
            // 至少完成一个 key；超出预算留到下帧。
            if start.elapsed() >= budget {
                break;
            }
        }
        if rescanned {
            // 全局最大 = 各行最大值的最大（O(key 行)，无需全量扫描）。
            self.max_count = self.row_max.iter().copied().max().unwrap_or(0);
            self.version = next_density_version();
        }
    }

    /// 全量并行重建（模型换代 / 桶宽变化后第一次 `sync`）。
    ///
    /// rayon 按 key 并行一次完成——1 亿音符约 10-20ms（低频操作），
    /// 避免"逐帧从一头扫到另一头"的可见扫描感。增量编辑不走这里。
    fn rebuild_all(&mut self, model: &YinModel, visible: &[bool]) {
        use rayon::prelude::*;
        let n = self.n_buckets;
        if n == 0 || self.n_keys == 0 {
            return;
        }
        debug_assert_eq!(self.rows.len(), self.n_keys * n);
        let bucket = self.bucket_ticks.max(1);
        let Self {
            rows,
            dominant,
            row_max,
            rev_snapshot,
            pending,
            pending_mask,
            visible_snapshot,
            ..
        } = self;
        rows.par_chunks_mut(n)
            .zip(dominant.par_chunks_mut(n))
            .zip(row_max.par_iter_mut())
            .zip(rev_snapshot.par_iter_mut())
            .enumerate()
            .for_each(|(key, (((row, dom), peak), rev))| {
                let mut scratch = Vec::new();
                let mut track_scratch = Vec::new();
                *peak = scan_key(
                    model.key_notes_all(key as u8),
                    visible,
                    bucket,
                    row,
                    dom,
                    &mut scratch,
                    &mut track_scratch,
                );
                *rev = Some(model.note_revisions[key]);
            });
        pending.clear();
        pending_mask.fill(false);
        *visible_snapshot = visible.to_vec();
        self.max_count = row_max.iter().copied().max().unwrap_or(0);
        self.version = next_density_version();
    }

    /// 重扫一个 key：统计可见音符，覆盖该行、更新行最大与主导轨。
    fn rescan_key(&mut self, model: &YinModel, visible: &[bool], key: usize) {
        let n = self.n_buckets;
        if n == 0 || key >= self.n_keys {
            return;
        }
        let bucket = self.bucket_ticks.max(1);
        let Self {
            rows,
            dominant,
            row_max,
            rev_snapshot,
            scratch,
            track_scratch,
            ..
        } = self;
        let row = &mut rows[key * n..(key + 1) * n];
        let dom = &mut dominant[key * n..(key + 1) * n];
        row_max[key] = scan_key(
            model.key_notes_all(key as u8),
            visible,
            bucket,
            row,
            dom,
            scratch,
            track_scratch,
        );
        rev_snapshot[key] = Some(model.note_revisions[key]);
    }
}

/// 统计一个 key 的可见音符：`row`（桶计数）与 `dom`（每桶主导轨）就地覆盖，
/// `scratch`/`track_scratch` 为复用缓冲。返回最大格计数。
///
/// 音符按 `start_tick` 有序 → 桶索引单调，单遍分组统计每桶主导轨。
fn scan_key<'a>(
    notes: impl Iterator<Item = &'a yinhe_types::Note>,
    visible: &[bool],
    bucket: u32,
    row: &mut [u32],
    dom: &mut [u32],
    scratch: &mut Vec<u32>,
    track_scratch: &mut Vec<(u16, u32)>,
) -> u32 {
    let n = row.len();
    scratch.clear();
    scratch.resize(n, 0);
    dom.fill(NO_TRACK);
    track_scratch.clear();
    let mut cur_bucket = usize::MAX;
    for note in notes {
        if !visible.get(note.track as usize).copied().unwrap_or(true) {
            continue;
        }
        let b = (note.start_tick / bucket) as usize;
        if b >= n {
            continue;
        }
        scratch[b] += 1;
        if b != cur_bucket {
            if cur_bucket != usize::MAX {
                dom[cur_bucket] = dominant_of(track_scratch);
            }
            cur_bucket = b;
            track_scratch.clear();
        }
        if let Some(e) = track_scratch.iter_mut().find(|(t, _)| *t == note.track) {
            e.1 += 1;
        } else {
            track_scratch.push((note.track, 1));
        }
    }
    if cur_bucket != usize::MAX {
        dom[cur_bucket] = dominant_of(track_scratch);
    }
    let mut row_peak = 0u32;
    for (slot, &new) in row.iter_mut().zip(scratch.iter()) {
        *slot = new;
        if new > row_peak {
            row_peak = new;
        }
    }
    row_peak
}

/// 桶内计数最大的轨；并列取 track id 小者（确定性）。空桶返回 [`NO_TRACK`]。
fn dominant_of(counts: &[(u16, u32)]) -> u32 {
    let mut best_track = NO_TRACK;
    let mut best_count = 0u32;
    for &(t, c) in counts {
        if c > best_count || (c == best_count && (t as u32) < best_track) {
            best_count = c;
            best_track = t as u32;
        }
    }
    best_track
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_types::Note;

    fn note(id: u32, start: u32, end: u32, track: u16) -> Note {
        Note {
            id,
            start_tick: start,
            end_tick: end,
            velocity: 100,
            track,
        }
    }

    fn model() -> YinModel {
        let mut m = YinModel::new_empty_with_16_tracks();
        m.rebuild();
        m
    }

    fn visible() -> Vec<bool> {
        vec![true; 16]
    }

    /// 全量预算：一次 sync 完成所有待扫 key。
    const FULL: Duration = Duration::MAX;

    /// 视图里 (key, 桶) 的计数。
    fn cell(d: &NoteDensityMap, key: usize, bucket: usize) -> u32 {
        let v = d.view();
        v.rows[key * v.n_buckets + bucket]
    }

    /// tick 所在的桶下标（按当前桶宽）。
    fn bucket_of(d: &NoteDensityMap, tick: u32) -> usize {
        tick as usize / d.view().bucket_ticks as usize
    }

    /// 桶宽：给定曲长总是用满桶数预算（不超过上限的最小 2 的幂）。
    #[test]
    fn bucket_width_uses_full_resolution_budget() {
        assert_eq!(bucket_ticks_for(1), 1);
        assert_eq!(bucket_ticks_for(MAX_BUCKETS as u64), 1);
        assert_eq!(bucket_ticks_for(MAX_BUCKETS as u64 + 1), 2);
        assert_eq!(bucket_ticks_for(MAX_BUCKETS as u64 * 1024), 1024);
        assert_eq!(bucket_ticks_for(MAX_BUCKETS as u64 * 1024 + 1), 2048);
        for len in [1u64, 1000, 8193, 230_400, 4_000_000, u32::MAX as u64] {
            let b = bucket_ticks_for(len);
            assert!(b.is_power_of_two(), "桶宽应是 2 的幂：{b}");
            assert!(len.div_ceil(b as u64) <= MAX_BUCKETS as u64);
        }
    }

    #[test]
    fn counts_notes_per_key_and_bucket() {
        let mut m = model();
        m.insert_note(60, note(1, 100, 200, 0));
        m.insert_note(60, note(2, 3000, 3100, 0));
        m.insert_note(30, note(3, 100, 200, 0)); // 低音 bass
        m.rebuild_dirty();
        let mut d = NoteDensityMap::new();
        d.sync(&m, &visible(), FULL);
        let v = d.view();
        assert_eq!(v.bucket_ticks, 1, "曲长 3100 tick 应每 tick 一桶");
        let b100 = bucket_of(&d, 100);
        let b3000 = bucket_of(&d, 3000);
        assert_eq!(cell(&d, 60, b100), 1);
        assert_eq!(cell(&d, 60, b3000), 1);
        assert_eq!(cell(&d, 30, b100), 1, "低音有独立的 key 行");
        assert_eq!(v.max_count, 1);
        let sum: u32 = v.rows.iter().sum();
        assert_eq!(sum, 3);
    }

    /// 编辑后只重扫脏 key，其他 key 的行不受影响。
    #[test]
    fn incremental_rescan_updates_dirty_key_only() {
        let mut m = model();
        m.insert_note(60, note(1, 100, 200, 0));
        m.rebuild_dirty();
        let mut d = NoteDensityMap::new();
        d.sync(&m, &visible(), FULL);
        assert_eq!(cell(&d, 60, bucket_of(&d, 100)), 1);

        m.insert_note(64, note(2, 100, 200, 0));
        m.rebuild_dirty();
        d.sync(&m, &visible(), FULL);
        assert_eq!(cell(&d, 60, bucket_of(&d, 100)), 1, "未动的 key 行保持不变");
        assert_eq!(cell(&d, 64, bucket_of(&d, 100)), 1, "新 key 计入自己的行");
        assert_eq!(d.view().max_count, 1);
    }

    /// 删除音符后计数回落。
    #[test]
    fn removal_decrements_counts() {
        let mut m = model();
        m.insert_note(60, note(1, 100, 200, 0));
        m.insert_note(60, note(2, 100, 200, 0));
        m.rebuild_dirty();
        let mut d = NoteDensityMap::new();
        d.sync(&m, &visible(), FULL);
        assert_eq!(cell(&d, 60, bucket_of(&d, 100)), 2);
        assert_eq!(d.view().max_count, 2);

        m.remove_note_by_id(60, 1);
        m.rebuild_dirty();
        d.sync(&m, &visible(), FULL);
        assert_eq!(cell(&d, 60, bucket_of(&d, 100)), 1);
        assert_eq!(d.view().max_count, 1);
    }

    /// 显隐切换：不可见轨的音符从计数消失，恢复后回来。
    #[test]
    fn visibility_filtering_round_trip() {
        let mut m = model();
        m.insert_note(60, note(1, 100, 200, 0));
        m.insert_note(62, note(2, 100, 200, 1));
        m.rebuild_dirty();
        let mut d = NoteDensityMap::new();
        let mut vis = visible();
        d.sync(&m, &vis, FULL);
        let b = bucket_of(&d, 100);
        assert_eq!(cell(&d, 60, b), 1);
        assert_eq!(cell(&d, 62, b), 1);

        vis[1] = false;
        d.sync(&m, &vis, FULL);
        assert_eq!(cell(&d, 60, b), 1);
        assert_eq!(cell(&d, 62, b), 0, "隐藏 track 1 后其音符消失");

        vis[1] = true;
        d.sync(&m, &vis, FULL);
        assert_eq!(cell(&d, 62, b), 1, "恢复显隐后计数回来");
    }

    /// 曲长增长：桶数自动扩容且旧计数保留。
    #[test]
    fn bucket_growth_preserves_counts() {
        let mut m = model();
        m.insert_note(60, note(1, 100, 200, 0));
        m.rebuild_dirty();
        let mut d = NoteDensityMap::new();
        d.sync(&m, &visible(), FULL);
        let n_before = d.n_buckets;
        assert!(n_before >= 16);

        // tick_length 增长远超当前桶数（1.5x 摊还会额外扩），旧桶数据必须保留。
        m.insert_note(60, note(2, 4_000_000, 4_000_100, 0));
        m.rebuild_dirty();
        d.sync(&m, &visible(), FULL);
        assert!(d.n_buckets > n_before, "桶数应增长");
        let b = bucket_of(&d, 4_000_000);
        assert_eq!(cell(&d, 60, bucket_of(&d, 100)), 1, "旧音符仍在原桶");
        assert_eq!(cell(&d, 60, b), 1, "新音符落在其桶");
        let sum: u32 = d.view().rows.iter().sum();
        assert_eq!(sum, 2);
    }

    /// 曲长超出桶数上限 → 桶宽按 2 的幂增长，计数仍正确。
    #[test]
    fn bucket_width_doubles_beyond_max_buckets() {
        let mut m = model();
        let far = (MAX_BUCKETS as u64 * INITIAL_BUCKET_TICKS as u64 + 10_000) as u32;
        m.insert_note(60, note(1, 100, 200, 0));
        m.insert_note(60, note(2, far, far + 100, 0));
        m.rebuild_dirty();
        let mut d = NoteDensityMap::new();
        d.sync(&m, &visible(), FULL);
        let v = d.view();
        // 曲长约 18k tick：4 tick/桶 → 约 4.6k 桶（= 上限内最小 2 的幂）。
        assert_eq!(v.bucket_ticks, 4, "桶宽应随曲长增长");
        assert!(v.n_buckets <= MAX_BUCKETS, "桶数不超上限");
        assert_eq!(cell(&d, 60, bucket_of(&d, 100)), 1);
        assert_eq!(cell(&d, 60, bucket_of(&d, far)), 1);
    }

    /// 全量重建（首次/换代）一次完成不依赖预算；增量编辑零预算分帧，
    /// 多次 sync 后结果与一次全量一致。
    #[test]
    fn budget_splits_work_across_syncs() {
        let mut m = model();
        m.insert_note(50, note(1, 100, 200, 0));
        m.rebuild_dirty();
        let mut split = NoteDensityMap::new();
        let zero = Duration::ZERO;
        // 首次 sync = 全量并行重建，一次完成。
        split.sync(&m, &visible(), zero);
        assert!(split.pending.is_empty(), "全量重建不依赖预算");

        for k in [55u8, 60, 64, 70, 80, 90] {
            m.insert_note(k, note(k as u32, 100, 200, 0));
        }
        m.rebuild_dirty();
        let mut frames = 0;
        loop {
            split.sync(&m, &visible(), zero);
            frames += 1;
            if split.pending.is_empty() {
                break;
            }
            assert!(frames < 20, "分帧应有限步完成");
        }
        assert!(frames >= 2, "零预算应分成多帧（实际 {frames}）");

        let mut full = NoteDensityMap::new();
        full.sync(&m, &visible(), FULL);
        assert_eq!(split.view().rows, full.view().rows);
        assert_eq!(split.view().dominant, full.view().dominant);
    }

    /// 模型替换（加载/新建）：旧计数作废，全量重扫新模型。
    #[test]
    fn model_swap_resets_counts() {
        let mut m1 = model();
        m1.insert_note(60, note(1, 100, 200, 0));
        m1.rebuild_dirty();
        let mut d = NoteDensityMap::new();
        d.sync(&m1, &visible(), FULL);
        assert_eq!(cell(&d, 60, bucket_of(&d, 100)), 1);

        let mut m2 = model();
        m2.insert_note(64, note(9, 5000, 5100, 0));
        m2.insert_note(64, note(10, 5000, 5100, 0));
        m2.rebuild_dirty();
        d.sync(&m2, &visible(), FULL);
        assert_eq!(cell(&d, 60, bucket_of(&d, 100)), 0, "旧模型的计数不得残留");
        assert_eq!(
            cell(&d, 64, bucket_of(&d, 5000)),
            2,
            "两条音符落在 tick 5000 的桶"
        );
        assert_eq!(d.view().max_count, 2);
    }

    /// 扩展音域（key ≥ 128）出现后预览行数切到 256，音符计入并参与归一化；
    /// 删除后行数回到 128。
    #[test]
    fn extended_key_range_switches_preview_rows() {
        let mut m = model();
        m.insert_note(60, note(1, 100, 200, 0));
        m.rebuild_dirty();
        let mut d = NoteDensityMap::new();
        d.sync(&m, &visible(), FULL);
        assert_eq!(d.view().n_keys, 128);
        assert_eq!(cell(&d, 60, bucket_of(&d, 100)), 1);

        m.insert_note(130, note(2, 100, 200, 0));
        m.rebuild_dirty();
        d.sync(&m, &visible(), FULL);
        let v = d.view();
        assert_eq!(v.n_keys, 256, "有扩展音域音符后预览应为 256 行");
        assert_eq!(v.max_count, 1);
        let sum: u32 = v.rows.iter().sum();
        assert_eq!(sum, 2, "常规与扩展音域音符都应计入");

        m.remove_note_by_id(130, 2);
        m.rebuild_dirty();
        d.sync(&m, &visible(), FULL);
        assert_eq!(d.view().n_keys, 128, "删掉扩展音符后回到 128 行");
    }

    /// 性能标定（手动运行）：
    /// `cargo test -p yinhe-editor-core --release bench_density_scale -- --ignored --nocapture`
    #[test]
    #[ignore = "性能标定，手动运行"]
    fn bench_density_scale() {
        use std::time::Instant;
        const PER_KEY: u32 = 40_000; // × 88 key ≈ 352 万音符
        let mut m = model();
        for key in 21u8..=108 {
            let mut notes: Vec<Note> = (0..PER_KEY)
                .map(|i| {
                    let start = (i * 31 + (i % 17) * 512) % 20_000_000;
                    Note {
                        id: key as u32 * 1_000_000 + i,
                        start_tick: start,
                        end_tick: start + 240,
                        velocity: 100,
                        track: (i % 16) as u16,
                    }
                })
                .collect();
            notes.sort_by_key(|n| n.start_tick);
            m.notes[key as usize] =
                std::sync::Arc::new(yinhe_types::NoteBucket::from_sorted(notes));
        }
        m.rebuild();
        let vis = vec![true; 16];
        println!("notes = {}", m.note_count);

        // 全量重建（加载场景）。
        let mut d = NoteDensityMap::new();
        let t = Instant::now();
        d.sync(&m, &vis, SYNC_BUDGET);
        println!(
            "full rebuild (parallel): {:?} (n_buckets={})",
            t.elapsed(),
            d.n_buckets
        );

        // 单 key 增量（编辑场景）。
        for _ in 0..5 {
            m.mark_dirty(60);
            let t = Instant::now();
            d.sync(&m, &vis, SYNC_BUDGET);
            println!("incremental 1 key: {:?}", t.elapsed());
        }

        // 128 key 全脏（全选删除级联）：受 4ms 预算分帧约束。
        for k in 0..128u8 {
            m.mark_dirty(k);
        }
        let t = Instant::now();
        d.sync(&m, &vis, SYNC_BUDGET);
        println!(
            "incremental 128 keys (budgeted): {:?}, pending after = {}",
            t.elapsed(),
            d.pending.len()
        );
    }

    /// 主导轨：桶内计数最大的轨（并列取 id 小者）；显隐过滤后随之变化。
    #[test]
    fn dominant_track_per_bucket() {
        let mut m = model();
        // tick 100：track 0 两个 + track 1 一个 → 主导 = 0。
        m.insert_note(60, note(1, 100, 200, 0));
        m.insert_note(60, note(2, 100, 210, 0));
        m.insert_note(60, note(3, 100, 220, 1));
        // tick 1500：只有 track 1 → 主导 = 1。
        m.insert_note(60, note(4, 1500, 1600, 1));
        m.rebuild_dirty();
        let mut d = NoteDensityMap::new();
        let mut vis = visible();
        d.sync(&m, &vis, FULL);
        let nb = d.n_buckets;
        let b100 = bucket_of(&d, 100);
        let b1500 = bucket_of(&d, 1500);
        assert_eq!(d.view().dominant[60 * nb + b100], 0);
        assert_eq!(d.view().dominant[60 * nb + b1500], 1);
        assert_eq!(
            d.view().dominant[60 * nb + bucket_of(&d, 300)],
            NO_TRACK,
            "空桶无主导轨"
        );

        // 隐藏 track 0 → 桶 0 主导变为 track 1。
        vis[0] = false;
        d.sync(&m, &vis, FULL);
        assert_eq!(d.view().dominant[60 * nb + b100], 1);
    }

    /// 纯区域工程与混合工程：密度布局按 view_tick_length 展开，计数走双流，
    /// 区域轨显隐切换也会刷新对应 key。
    #[test]
    fn region_notes_feed_density_with_view_length_and_dual_stream() {
        use yinhe_types::{MirinaeRegion, Region, RegionId};

        let mut m = YinModel::new_empty_with_16_tracks();
        m.rebuild();
        let geometry = Region::swept_line((1_000.0, 60.0), (1_480.0, 62.0), 120.0);
        let slots = geometry.note_slots(m.meta.ppq);
        assert!(!slots.is_empty());
        let (region_key, region_start, region_end) = slots[0];
        assert!(
            region_end > m.tick_length as u32,
            "区域应超出普通 tick_length"
        );
        assert!(m.insert_region(MirinaeRegion::new(RegionId(1), 1, geometry, 90)));
        m.bump_region_revision();
        m.rebuild_region_views();

        // 同 key 再加一颗普通音符，验证双流计数相加。
        m.insert_note(
            region_key,
            Note {
                id: 9,
                start_tick: region_start,
                end_tick: region_end,
                velocity: 100,
                track: 0,
            },
        );
        m.rebuild();

        let mut d = NoteDensityMap::new();
        let vis = visible();
        d.sync(&m, &vis, FULL);
        let v = d.view();
        let max_covered = v.n_buckets * v.bucket_ticks as usize;
        assert!(
            max_covered >= m.view_tick_length() as usize || m.view_tick_length() < 16,
            "布局应覆盖含区域长度: max_covered={max_covered}, view_len={}",
            m.view_tick_length()
        );
        let bucket = v.bucket_ticks as usize;
        let b = region_start as usize / bucket;
        assert_eq!(
            v.rows[region_key as usize * v.n_buckets + b],
            2,
            "同 key 普通 + 区域音符计数应相加"
        );

        // 纯区域生产：先清掉普通音符，并隐藏区域所在 track1。
        let mut m = model();
        let geometry = Region::swept_line((2_000.0, 65.0), (2_480.0, 67.0), 120.0);
        let slots = geometry.note_slots(m.meta.ppq);
        let (region_key, region_start, _) = slots[0];
        assert!(m.insert_region(MirinaeRegion::new(RegionId(1), 1, geometry, 90)));
        m.bump_region_revision();
        m.rebuild_region_views();
        let mut d = NoteDensityMap::new();
        let mut vis = visible();
        d.sync(&m, &vis, FULL);
        let v = d.view();
        let b = region_start as usize / v.bucket_ticks as usize;
        assert!(
            v.rows[region_key as usize * v.n_buckets + b] > 0,
            "纯区域工程应显示密度"
        );

        vis[1] = false;
        d.sync(&m, &vis, FULL);
        let v = d.view();
        assert_eq!(
            v.rows[region_key as usize * v.n_buckets + b],
            0,
            "隐藏区域轨后密度应清掉"
        );
    }
}
