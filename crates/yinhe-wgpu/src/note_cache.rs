//! UI 无关的 PR 可见音符缓存。
//!
//! 目标：把“可见范围 + 预取窗口 + key 分桶 + LOD + hidden/selection”收成一份
//! 逻辑，供 Flutter / egui 两个壳复用。这里不依赖任何 UI 线程或窗口系统，
//! 只负责回答三件事：
//!
//! 1. 当前应该覆盖哪一段 tick / key（`plan_window`）；
//! 2. 哪些 key 的实例缓存过期，需要重建；
//! 3. 拼好的扁平 `NoteInstance` 列表和上传缓存键。
//!
//! 关键性质：实例里只有 tick/key/track/velocity，**没有滚动像素**。因此
//! 只要 tick 窗口和 key 范围不变，滚动/缩放只改 uniform 即可，不需要重传
//! 音符层。窗口在屏幕外预取半个视口，避免每滚动一像素就重建。

use std::collections::HashSet;

use yinhe_core::Selection;
use yinhe_types::{KEY_COUNT, NoteSource, PianoRollView};

use crate::layer_cache_key;
use crate::pianoroll::{build_key_notes_in_range, lod_summary_block};
use crate::vertex::NoteInstance;

/// 预取窗口（tick 已量化到视口跨度，滚动在窗口内不会改变它）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoteWindow {
    pub tick_start: u32,
    pub tick_end: u32,
    pub key_lo: u8,
    pub key_hi: u8,
}

/// 规划当前可见窗口。
///
/// `tick` 窗口按“一个可见跨度”对齐，并在两侧各预取半屏；`key` 范围直接用
/// 视图的可见 key 范围（`visible_cross_range` 本身已含 1 键 padding）。
/// 窗口变化只发生在滚动跨过一个可见跨度时，而不是每一像素。
pub fn plan_window(view: &PianoRollView, width: f32, height: f32) -> NoteWindow {
    let (lo, hi) = view.visible_main_range(view.main_axis_len(width, height));
    let span = (hi - lo).max(1.0);
    let block = span;
    let pad = span * 0.5;
    let start = ((lo - pad) / block).floor() * block;
    let end = ((hi + pad) / block).ceil() * block;
    let tick_start = start.max(0.0).min(f64::from(u32::MAX)) as u32;
    let tick_end = end
        .max(f64::from(tick_start) + 1.0)
        .min(f64::from(u32::MAX)) as u32;
    let (key_lo, key_hi) = view.visible_cross_range(view.cross_axis_len(width, height));
    NoteWindow {
        tick_start,
        tick_end,
        key_lo,
        key_hi,
    }
}

/// 以游标位置估算候选起音数，避免为预取先遍历音符。编辑后的非满块可能
/// 高估跨度，只会压缩预取，不会收窄可见范围。两侧分别按一屏起音量预取，稀疏时给每键留一个起音的余量。
fn fit_prefetch(midi: &dyn NoteSource, mut window: NoteWindow, lo: u32, hi: u32) -> NoteWindow {
    let rank = |tick| {
        (window.key_lo..=window.key_hi)
            .map(|key| {
                let raw = {
                    let c = midi.key_notes(key).cursor_at(tick);
                    u64::from(c.chunk) * yinhe_types::BUCKET_CHUNK_CAP as u64 + u64::from(c.idx)
                };
                let region = midi.region_notes_before(key, tick) as u64;
                raw.saturating_add(region)
            })
            .sum::<u64>()
    };
    let left = rank(lo);
    let right = rank(hi);
    let allowance = (right - left).max(u64::from(window.key_hi.saturating_sub(window.key_lo)) + 1);
    let mut start = window.tick_start.min(lo);
    let mut end = window.tick_end.max(hi);
    while left - rank(start) > allowance {
        start += (lo - start).div_ceil(2);
    }
    while rank(end) - right > allowance {
        end -= (end - hi).div_ceil(2);
    }
    window.tick_start = start;
    window.tick_end = end;
    window
}

/// 摘要把超出工程末尾的 tick 右界归一化到 `tick_length + 1`。
///
/// 摘要层只关心实际覆盖到的音符范围：当计划窗口右界越过工程末尾时，所有
/// 音符（`start <= end <= tick_length`）都已包含在窗口内；不同缩放/预取对齐
/// 产生的 `tick_end > tick_length` 只是无效尾部范围，不应改变键桶身份或
/// 上传缓存键。工程长度未知（`None`）时保持原窗口。
fn summary_project_end_limit(midi: &dyn NoteSource) -> Option<u32> {
    midi.tick_length()
        .filter(|&len| len < u64::from(u32::MAX))
        .map(|len| (len + 1) as u32)
}

fn canonical_summary_window(midi: &dyn NoteSource, mut window: NoteWindow) -> NoteWindow {
    if let Some(limit) = summary_project_end_limit(midi)
        && window.tick_end > limit.saturating_sub(1)
    {
        window.tick_end = limit;
    }
    window
}

/// 一次缓存更新所需的输入。
pub struct NoteCacheParams<'a> {
    pub midi: &'a dyn NoteSource,
    pub view: &'a PianoRollView,
    pub width: f32,
    pub height: f32,
    pub track_visible: &'a [bool],
    pub track_selected: &'a HashSet<u16>,
    pub hidden_notes: &'a dyn yinhe_types::HiddenFilter,
    /// `hidden_notes` 的预计算 hash；避免每帧重扫大选区隐藏集合。
    pub hidden_hash: u64,
    /// `None` = 不做选中位/选中排序。
    pub selection: Option<&'a Selection>,
    pub note_revisions: &'a [u64; KEY_COUNT],
    /// 是否允许 LOD 摘要层（桌面设置可关闭；Flutter 固定 true）。
    pub lod_enabled: bool,
    /// 模型身份：换文档时必须变化，避免新旧模型 revision 恰好相同导致复用旧实例。
    /// Flutter 传模型 Arc 地址；桌面可传 Arc 地址或文档 epoch。
    pub source_tag: u64,
}

struct KeyBucket {
    instances: Vec<NoteInstance>,
    tick_start: u32,
    tick_end: u32,
    note_revision: u64,
    track_visible_hash: u64,
    hidden_hash: u64,
    selection_hash: u64,
    track_selected_hash: u64,
    summary_block: Option<u32>,
}

/// 每个 key 的可见实例缓存 + 扁平输出。
pub struct NoteLayerCache {
    buckets: [Option<KeyBucket>; KEY_COUNT],
    flat: Vec<NoteInstance>,
    /// 上传缓存键：只随窗口/依赖/可见 key 的 revision 变化，不随滚动像素变化。
    cache_key: u64,
    last_plan: Option<NoteWindow>,
    last_window: Option<NoteWindow>,
    last_summary: Option<u32>,
    /// 上次构建摘要扁平层时的选中轨集合 hash（摘要层只重排、不重建分键桶）。
    last_summary_track_selected_hash: u64,
    last_layout_hash: Option<u64>,
    source_tag: u64,
    /// 区分 PR/AR 等不同消费方，避免切换视图时 layer 缓存键碰撞。
    layer_tag: u64,
    /// 最近一次 update 重建的可见 key（供 CPU 局部补画只重传受影响行）。
    dirty_keys: Vec<u8>,
    /// 当前窗口按绘制顺序排列的可见 key（供从分键桶恢复未消费实例）。
    visible_keys: Vec<u8>,
    #[cfg(any(test, feature = "test-support"))]
    cached_copy_calls: u64,
    #[cfg(any(test, feature = "test-support"))]
    cached_copy_instances: u64,
}

/// 分键桶统一拼装：桶内保持规范顺序存储，不复制整窗缓存；摘要层按 key
/// 使用当前置顶轨集合重排，Raw 保持原有顺序。整窗、恢复、局部取键与补画
/// 全部走这一份逻辑。
fn append_key_bucket(
    out: &mut Vec<NoteInstance>,
    bucket: &KeyBucket,
    summary: bool,
    track_selected: &HashSet<u16>,
) {
    let start = out.len();
    out.extend_from_slice(&bucket.instances);
    if summary {
        crate::pianoroll::instances::sort_key_z_order_selected(&mut out[start..], track_selected);
    }
}

impl NoteLayerCache {
    pub fn new(layer_tag: u64) -> Self {
        Self {
            buckets: std::array::from_fn(|_| None),
            flat: Vec::new(),
            cache_key: 0,
            last_plan: None,
            last_window: None,
            last_summary: None,
            last_summary_track_selected_hash: 0,
            last_layout_hash: None,
            source_tag: 0,
            layer_tag,
            dirty_keys: Vec::new(),
            visible_keys: Vec::new(),
            #[cfg(any(test, feature = "test-support"))]
            cached_copy_calls: 0,
            #[cfg(any(test, feature = "test-support"))]
            cached_copy_instances: 0,
        }
    }

    /// 当前扁平实例（仅在 `update` 返回 true 或首次调用后有内容）。
    pub fn instances(&self) -> &[NoteInstance] {
        &self.flat
    }

    /// 最近一次 update 重建过的可见 key；无重建为空。
    pub fn dirty_keys(&self) -> &[u8] {
        &self.dirty_keys
    }

    /// 从已构建的分键桶恢复完整窗口实例（不重建、不扫描模型）。
    /// 用于任务被目标换代丢弃后恢复尚未上传消费的载荷，避免空数组缓存旧键；
    /// 与正常整窗使用同一分键拼装逻辑和当前置顶轨事实。
    pub fn cached_instances(&mut self, track_selected: &HashSet<u16>) -> Vec<NoteInstance> {
        #[cfg(any(test, feature = "test-support"))]
        {
            self.cached_copy_calls = self.cached_copy_calls.saturating_add(1);
        }
        let total: usize = self
            .visible_keys
            .iter()
            .filter_map(|&key| self.buckets[key as usize].as_ref())
            .map(|bucket| bucket.instances.len())
            .sum();
        let mut out = Vec::with_capacity(total);
        let summary = self.last_summary.is_some();
        for &key in &self.visible_keys {
            if let Some(Some(bucket)) = self.buckets.get(key as usize) {
                append_key_bucket(&mut out, bucket, summary, track_selected);
            }
        }
        #[cfg(any(test, feature = "test-support"))]
        {
            self.cached_copy_instances =
                self.cached_copy_instances.saturating_add(out.len() as u64);
        }
        out
    }

    /// 测试计数：恢复载荷物化次数与复制实例总数（不进入生产构建）。
    #[cfg(any(test, feature = "test-support"))]
    pub fn cached_copy_stats(&self) -> (u64, u64) {
        (self.cached_copy_calls, self.cached_copy_instances)
    }

    /// 为当前缓存中**仍属当前更新身份且覆盖指定场景 tick 范围**的受影响 key
    /// 生成补画实例；任一受影响 key 缺少新鲜桶或窗口不覆盖则返回 None，调用方
    /// 不得用局部行补画把整张旧纹理标成最新。
    pub fn patch_instances_for_scene(
        &self,
        p: &NoteCacheParams<'_>,
        key_mask: &[u64; KEY_COUNT / 64],
        scene_tick_start: u32,
        scene_tick_end: u32,
    ) -> Option<Vec<NoteInstance>> {
        let summary_block = lod_summary_block(p.lod_enabled, p.view.base.pixels_per_tick as f32);
        let tv_hash = crate::hash_bools(p.track_visible);
        let selection_hash = if summary_block.is_none() {
            p.selection.map(Selection::state_hash).unwrap_or(0)
        } else {
            0
        };
        let track_selected_hash = hash_track_set(p.track_selected);
        let bucket_track_selected_hash = if summary_block.is_none() {
            track_selected_hash
        } else {
            0
        };
        let mut need_lo = scene_tick_start;
        let mut need_hi = scene_tick_end;
        if let Some(limit) = summary_project_end_limit(p.midi) {
            need_hi = need_hi.min(limit);
            need_lo = need_lo.min(need_hi);
        }
        let mut out = Vec::new();
        let mut any = false;
        for key in 0..KEY_COUNT {
            if key_mask[key / 64] & (1u64 << (key % 64)) == 0 {
                continue;
            }
            any = true;
            let bucket = self.buckets[key].as_ref()?;
            let revision = p.note_revisions[key];
            if bucket.summary_block != summary_block
                || bucket.tick_start > need_lo
                || bucket.tick_end < need_hi
                || bucket.note_revision != revision
                || bucket.track_visible_hash != tv_hash
                || bucket.hidden_hash != p.hidden_hash
                || bucket.selection_hash != selection_hash
                || bucket.track_selected_hash != bucket_track_selected_hash
            {
                return None;
            }
            append_key_bucket(&mut out, bucket, summary_block.is_some(), p.track_selected);
        }
        any.then_some(out)
    }

    /// 按 key 取已缓存桶的实例快照（用于局部补画只重传受影响行，
    /// 不扫描模型或重建其他 key）；摘要按同一分键拼装逻辑使用当前置顶轨。
    pub fn instances_for_keys(
        &self,
        keys: &[u8],
        track_selected: &HashSet<u16>,
    ) -> Vec<NoteInstance> {
        let mut unique: Vec<u8> = keys.to_vec();
        unique.sort_unstable();
        unique.dedup();
        let mut out = Vec::new();
        let summary = self.last_summary.is_some();
        for key in unique {
            if let Some(Some(bucket)) = self.buckets.get(key as usize) {
                append_key_bucket(&mut out, bucket, summary, track_selected);
            }
        }
        out
    }

    /// 在 update 返回 true 后把本批实例移交渲染线程。
    /// 分键数据保留，下一次重建前 instances() 为空。
    pub fn take_instances(&mut self) -> Vec<NoteInstance> {
        std::mem::take(&mut self.flat)
    }

    /// 上传缓存键。相同键表示 GPU 上的层内容无需重传。
    pub fn cache_key(&self) -> u64 {
        self.cache_key
    }

    pub fn window(&self) -> Option<NoteWindow> {
        self.last_window
    }

    /// 更新缓存。返回 true 表示窗口/依赖变化，调用方应重传扁平层。
    pub fn update(&mut self, p: &NoteCacheParams<'_>) -> bool {
        if self.source_tag != p.source_tag {
            self.buckets = std::array::from_fn(|_| None);
            self.flat.clear();
            self.last_window = None;
            self.last_summary = None;
            self.last_summary_track_selected_hash = 0;
            self.last_layout_hash = None;
            self.cache_key = 0;
            self.source_tag = p.source_tag;
            self.dirty_keys.clear();
            self.visible_keys.clear();
        }
        let plan = plan_window(p.view, p.width, p.height);
        let summary_block = lod_summary_block(p.lod_enabled, p.view.base.pixels_per_tick as f32);
        let (lo, hi) = p
            .view
            .visible_main_range(p.view.main_axis_len(p.width, p.height));
        let (lo, hi) = (lo as u32, hi.ceil() as u32);
        let window = match summary_block {
            None => self
                .last_window
                .filter(|w| {
                    self.last_plan == Some(plan)
                        && self.last_summary.is_none()
                        && w.tick_start <= lo
                        && w.tick_end >= hi
                })
                .unwrap_or_else(|| fit_prefetch(p.midi, plan, lo, hi.max(lo))),
            Some(block) => {
                let canonical = canonical_summary_window(p.midi, plan);
                // 摘要层：只要旧窗口仍覆盖当前有效可见范围、LOD 档位与可见键
                // 不变，就直接复用旧窗口；缩放/滚动在预取范围内不再因计划窗口
                // 微小浮动或超出工程末尾的无效范围触发全键重建。
                let (covered_lo, covered_hi) = match summary_project_end_limit(p.midi) {
                    Some(limit) => (lo.min(limit), hi.min(limit)),
                    None => (lo, hi),
                };
                self.last_window
                    .filter(|w| {
                        self.last_summary == Some(block)
                            && w.key_lo == plan.key_lo
                            && w.key_hi == plan.key_hi
                            && w.tick_start <= covered_lo
                            && w.tick_end >= covered_hi
                    })
                    .unwrap_or(canonical)
            }
        };
        self.last_plan = Some(plan);
        let tv_hash = crate::hash_bools(p.track_visible);
        let hidden_hash = p.hidden_hash;
        // 摘要层不带逐音符选中位，但绘制顺序仍要跟随原始层的选中轨置顶
        // （当前编辑轨/多选轨在后绘制、压在最上层）。摘要分键桶不依赖
        // selection/track_selected；track_selected 变化时只重排扁平摘要并重传，
        // 不重扫模型。selection 变化仅影响着色 uniform，不重排摘要。
        let selection_hash = if summary_block.is_none() {
            p.selection.map(Selection::state_hash).unwrap_or(0)
        } else {
            0
        };
        let track_selected_hash = hash_track_set(p.track_selected);
        let bucket_track_selected_hash = if summary_block.is_none() {
            track_selected_hash
        } else {
            0
        };
        let summary_order_hash = if summary_block.is_some() {
            track_selected_hash
        } else {
            0
        };

        // 当前布局可见键（Scale 模式跳过隐藏键桶，原始层与 LOD 同步）。
        let visible_keys: Vec<u8> = p
            .view
            .layout
            .visible_keys_in(window.key_lo, window.key_hi)
            .map(|k| k as u8)
            .collect();
        let layout_hash = p.view.layout.geometry_hash();

        // 只收集失效的可见键；各键独立构建后按原可见键顺序合并，避免在工作
        // 线程共享可变键桶。窗口命中与单键修订逻辑不变。
        let mut dirty: Vec<(u8, u64)> = Vec::new();
        for &key in &visible_keys {
            let revision = p.note_revisions.get(key as usize).copied().unwrap_or(0);
            let up_to_date = self.buckets[key as usize].as_ref().is_some_and(|b| {
                b.tick_start == window.tick_start
                    && b.tick_end == window.tick_end
                    && b.note_revision == revision
                    && b.track_visible_hash == tv_hash
                    && b.hidden_hash == hidden_hash
                    && b.selection_hash == selection_hash
                    && b.track_selected_hash == bucket_track_selected_hash
                    && b.summary_block == summary_block
            });
            if !up_to_date {
                dirty.push((key, revision));
            }
        }

        self.dirty_keys.clear();
        self.dirty_keys.extend(dirty.iter().map(|&(key, _)| key));
        let mut rebuilt = false;
        if !dirty.is_empty() {
            let built: Vec<Vec<NoteInstance>> = if let Some(block) = summary_block {
                let keys: Vec<u8> = dirty.iter().map(|&(key, _)| key).collect();
                crate::pianoroll::summary::build_key_summaries_in_range(
                    p.midi,
                    &keys,
                    window.tick_start,
                    window.tick_end,
                    block,
                    p.track_visible,
                    p.hidden_notes,
                )
            } else {
                use rayon::prelude::*;
                let build_one = |key: u8| {
                    let mut instances = build_key_notes_in_range(
                        p.midi,
                        key,
                        window.tick_start,
                        window.tick_end,
                        p.hidden_notes,
                        p.track_visible,
                        p.selection,
                        Some(p.track_selected),
                    );
                    // 可见原始层：同 key 同几何连续重音只保留最上层，
                    // 减少上传实例与 GPU 绘制。隐藏/选区/编辑变化会按桶重建。
                    crate::pianoroll::instances::compact_identical_geometry(&mut instances);
                    instances
                };
                if dirty.len() == 1 {
                    vec![build_one(dirty[0].0)]
                } else {
                    dirty.par_iter().map(|&(key, _)| build_one(key)).collect()
                }
            };
            for ((key, revision), instances) in dirty.into_iter().zip(built) {
                self.buckets[key as usize] = Some(KeyBucket {
                    instances,
                    tick_start: window.tick_start,
                    tick_end: window.tick_end,
                    note_revision: revision,
                    track_visible_hash: tv_hash,
                    hidden_hash,
                    selection_hash,
                    track_selected_hash: bucket_track_selected_hash,
                    summary_block,
                });
                rebuilt = true;
            }
        }

        let layout_changed = self.last_window != Some(window)
            || self.last_summary != summary_block
            || self.last_layout_hash != Some(layout_hash);
        let order_changed = self.last_summary_track_selected_hash != summary_order_hash;
        self.visible_keys = visible_keys.clone();
        if rebuilt || layout_changed || order_changed {
            self.flat.clear();
            let total: usize = visible_keys
                .iter()
                .filter_map(|&key| self.buckets[key as usize].as_ref())
                .map(|b| b.instances.len())
                .sum();
            self.flat.reserve_exact(total);
            // 摘要段沿用原始层的同 key z-order：未选中轨按起点顺序在下，
            // 选中轨按轨号降序分组置顶；整窗/恢复/局部共用同一份拼装逻辑。
            for &key in &visible_keys {
                if let Some(bucket) = self.buckets[key as usize].as_ref() {
                    append_key_bucket(
                        &mut self.flat,
                        bucket,
                        summary_block.is_some(),
                        p.track_selected,
                    );
                }
            }
            self.last_window = Some(window);
            self.last_summary = summary_block;
            self.last_summary_track_selected_hash = summary_order_hash;
            self.last_layout_hash = Some(layout_hash);
        }

        let key_count = usize::from(window.key_hi.saturating_sub(window.key_lo)) + 1;
        let mut parts = Vec::with_capacity(16 + key_count);
        parts.push(self.layer_tag);
        parts.push(p.source_tag);
        parts.push(u64::from(p.view.orientation as u8));
        parts.push(window.tick_start as u64);
        parts.push(window.tick_end as u64);
        parts.push(u64::from(window.key_lo));
        parts.push(u64::from(window.key_hi));
        parts.push(summary_block.map_or(0, u64::from));
        parts.push(tv_hash);
        parts.push(hidden_hash);
        parts.push(selection_hash);
        parts.push(track_selected_hash);
        parts.push(layout_hash);
        for key in window.key_lo..=window.key_hi {
            parts.push(p.note_revisions.get(key as usize).copied().unwrap_or(0));
        }
        self.cache_key = layer_cache_key(&parts).max(1);
        rebuilt || layout_changed || order_changed
    }
}

impl Default for NoteLayerCache {
    fn default() -> Self {
        Self::new(0)
    }
}

/// 与顺序无关的轨道集合 hash。
///
/// 逐元素乘以常数后直接相加会让 `{0, 3}` 与 `{1, 2}` 等集合产生确定碰撞；
/// 先做 splitmix64 混合再相加，空集合仍返回 0。
fn hash_track_set(set: &HashSet<u16>) -> u64 {
    set.iter().fold(0u64, |acc, &track| {
        acc.wrapping_add(mix_u64(u64::from(track) + 1))
    })
}

#[inline]
fn mix_u64(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9E37_79B9_7F4A_7C15);
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build_key_notes_in_range;
    use crate::pianoroll::select_summary_level;
    use yinhe_test_helpers::make_midi;
    use yinhe_types::TimelineViewBase;

    fn make_view() -> PianoRollView {
        PianoRollView {
            base: TimelineViewBase {
                pixels_per_tick: 1.0,
                scroll_x: 0.0,
                scroll_y: 1180.0,
                left_panel_width: 0.0,
                dirty: true,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            key_height: 10.0,
            ..Default::default()
        }
    }

    fn make_model() -> yinhe_test_helpers::MockMidi {
        make_midi(vec![
            (5, 100, 200, 0, 100),
            (5, 500, 600, 0, 90),
            (5, 1500, 1600, 0, 80),
            (6, 1200, 1300, 1, 70),
        ])
    }

    fn empty_visible() -> Vec<bool> {
        vec![true, true]
    }

    #[allow(clippy::too_many_arguments)]
    fn update_cache(
        cache: &mut NoteLayerCache,
        model: &yinhe_test_helpers::MockMidi,
        view: &PianoRollView,
        visible: &[bool],
        selection: &Selection,
        tracks: &HashSet<u16>,
        hidden: &dyn yinhe_types::HiddenFilter,
        revisions: &[u64; KEY_COUNT],
    ) -> bool {
        cache.update(&NoteCacheParams {
            midi: model,
            view,
            width: 1000.0,
            height: 100.0,
            track_visible: visible,
            track_selected: tracks,
            hidden_notes: hidden,
            hidden_hash: crate::hash_hidden(hidden),
            selection: Some(selection),
            note_revisions: revisions,
            lod_enabled: true,
            source_tag: 7,
        })
    }

    #[test]
    fn window_is_stable_within_one_screen_and_moves_after_it() {
        let mut view = make_view();
        let a = plan_window(&view, 1000.0, 100.0);
        view.base.scroll_x = 200.0;
        let b = plan_window(&view, 1000.0, 100.0);
        assert_eq!(a, b, "同一跨度内滚动不应改变窗口");
        view.base.scroll_x = 900.0;
        let c = plan_window(&view, 1000.0, 100.0);
        assert_ne!(a, c, "跨过窗口边界后应重建窗口");
    }

    #[test]
    fn cache_skips_rebuild_inside_padding() {
        let model = make_model();
        let mut view = make_view();
        let mut cache = NoteLayerCache::new(1);
        let visible = empty_visible();
        let selection = Selection::default();
        let selected_tracks = HashSet::new();
        let hidden = HashSet::new();
        let revisions = [0u64; KEY_COUNT];

        assert!(update_cache(
            &mut cache,
            &model,
            &view,
            &visible,
            &selection,
            &selected_tracks,
            &hidden,
            &revisions
        ));
        assert_eq!(cache.instances().len(), 4, "窗口内应包含 4 个音符");
        let key = cache.cache_key();
        let ptr = cache.instances().as_ptr();
        let batch = cache.take_instances();
        assert_eq!(batch.as_ptr(), ptr);
        assert_eq!(batch.len(), 4);
        assert!(cache.instances().is_empty());

        view.base.scroll_x = 200.0;
        assert!(
            !update_cache(
                &mut cache,
                &model,
                &view,
                &visible,
                &selection,
                &selected_tracks,
                &hidden,
                &revisions
            ),
            "padding 内滚动不应重建"
        );
        assert_eq!(cache.cache_key(), key);

        view.base.scroll_x = 900.0;
        assert!(
            update_cache(
                &mut cache,
                &model,
                &view,
                &visible,
                &selection,
                &selected_tracks,
                &hidden,
                &revisions
            ),
            "跨窗口后应重建"
        );
    }

    #[test]
    fn cache_rebuilds_only_changed_key_revision() {
        let model = make_model();
        let view = make_view();
        let mut cache = NoteLayerCache::new(1);
        let visible = empty_visible();
        let selection = Selection::default();
        let selected_tracks = HashSet::new();
        let hidden = HashSet::new();
        let mut revisions = [0u64; KEY_COUNT];

        assert!(update_cache(
            &mut cache,
            &model,
            &view,
            &visible,
            &selection,
            &selected_tracks,
            &hidden,
            &revisions
        ));
        assert!(!update_cache(
            &mut cache,
            &model,
            &view,
            &visible,
            &selection,
            &selected_tracks,
            &hidden,
            &revisions
        ));
        revisions[5] += 1;
        assert!(
            update_cache(
                &mut cache,
                &model,
                &view,
                &visible,
                &selection,
                &selected_tracks,
                &hidden,
                &revisions
            ),
            "key 5 的 revision 变化应触发重建"
        );
        assert!(!update_cache(
            &mut cache,
            &model,
            &view,
            &visible,
            &selection,
            &selected_tracks,
            &hidden,
            &revisions
        ));
    }

    #[test]
    fn hidden_note_is_removed_from_flat() {
        let model = make_model();
        let view = make_view();
        let mut cache = NoteLayerCache::new(1);
        let visible = empty_visible();
        let selection = Selection::default();
        let selected_tracks = HashSet::new();
        let revisions = [0u64; KEY_COUNT];
        let mut hidden = HashSet::new();

        assert!(update_cache(
            &mut cache,
            &model,
            &view,
            &visible,
            &selection,
            &selected_tracks,
            &hidden,
            &revisions
        ));
        assert_eq!(cache.instances().len(), 4);
        hidden.insert((0, 100, 5));
        assert!(update_cache(
            &mut cache,
            &model,
            &view,
            &visible,
            &selection,
            &selected_tracks,
            &hidden,
            &revisions
        ));
        assert_eq!(cache.instances().len(), 3);
    }

    #[test]
    fn summary_window_normalizes_whole_song_and_reuses_on_zoom() {
        let model = make_model();
        let mut view = make_view();
        view.base.pixels_per_tick = 0.1;
        assert_eq!(
            select_summary_level(0.1),
            select_summary_level(0.12),
            "测试 ppu 必须处于同一摘要档"
        );
        let mut cache = NoteLayerCache::new(1);
        let visible = empty_visible();
        let selection = Selection::default();
        let selected = HashSet::new();
        let hidden = HashSet::new();
        let revisions = [0u64; KEY_COUNT];
        assert!(update_cache(
            &mut cache, &model, &view, &visible, &selection, &selected, &hidden, &revisions
        ));
        let window = cache.window().expect("首次更新应有窗口");
        assert_eq!(window.tick_start, 0);
        assert_eq!(
            window.tick_end, 1601,
            "越过工程末尾的窗口应归一化到 tick_length + 1"
        );
        let first_instances = cache.take_instances();
        let first_key = cache.cache_key();
        assert!(!first_instances.is_empty());

        // 同档缩放产生不同的计划窗口尾部，但有效覆盖仍是整首工程。
        view.base.pixels_per_tick = 0.12;
        assert!(
            !update_cache(
                &mut cache, &model, &view, &visible, &selection, &selected, &hidden, &revisions
            ),
            "有效数据范围不变时不应重建摘要或重传"
        );
        assert_eq!(cache.cache_key(), first_key, "上传缓存键必须保持不变");
        let fresh_instances = {
            let mut fresh = NoteLayerCache::new(1);
            assert!(update_cache(
                &mut fresh, &model, &view, &visible, &selection, &selected, &hidden, &revisions
            ));
            fresh.take_instances()
        };
        assert_eq!(
            fresh_instances, first_instances,
            "复用结果必须与新窗口完整构建内容逐字段一致（不能只比数量）"
        );
    }

    #[test]
    fn summary_window_reuses_covering_window_then_rebuilds_after_edge() {
        let model = make_midi(vec![
            (5, 0, 10, 0, 100),
            (5, 0, 150_000, 0, 80), // 跨左边界/跨块长音
            (5, 120_000, 120_010, 1, 100),
            (5, 299_990, 300_000, 0, 100),
        ]);
        let mut view = make_view();
        view.base.pixels_per_tick = 0.02; // 64 tick 摘要档，可见跨度 50000 tick
        let mut cache = NoteLayerCache::new(1);
        let visible = empty_visible();
        let selection = Selection::default();
        let selected = HashSet::new();
        let hidden = HashSet::new();
        let revisions = [0u64; KEY_COUNT];
        assert!(update_cache(
            &mut cache, &model, &view, &visible, &selection, &selected, &hidden, &revisions
        ));
        let first_window = cache.window().unwrap();
        assert!(first_window.tick_end <= 100_000);
        let first_key = cache.cache_key();
        assert!(
            cache
                .instances()
                .iter()
                .any(|n| n.start_tick() == 0 && n.end_tick() == 150_000)
        );

        // 新计划窗口会从 [0,100000) 扩到 [0,150000)，但旧窗口仍覆盖可见范围，
        // 复用旧窗口，不重建/不重传。
        view.base.scroll_x = 600.0; // left=30000，可见 [30000,80000]
        assert!(!update_cache(
            &mut cache, &model, &view, &visible, &selection, &selected, &hidden, &revisions
        ));
        assert_eq!(cache.window().unwrap(), first_window);
        assert_eq!(cache.cache_key(), first_key);

        // 可见范围越过旧窗口右缘后必须重建新窗口。
        view.base.scroll_x = 1600.0; // left=80000，可见 [80000,130000]
        assert!(update_cache(
            &mut cache, &model, &view, &visible, &selection, &selected, &hidden, &revisions
        ));
        let rebuilt_window = cache.window().unwrap();
        assert!(rebuilt_window.tick_end >= 130_000);
        assert_ne!(cache.cache_key(), first_key);
        assert!(
            cache
                .instances()
                .iter()
                .any(|n| n.start_tick() == 0 && n.end_tick() == 150_000),
            "重建窗口后跨边界长音仍保留"
        );
    }

    #[test]
    fn summary_window_keeps_notes_starting_at_project_end() {
        let model = make_midi(vec![(5, 1590, 1600, 0, 100), (5, 1600, 1600, 0, 80)]);
        let mut view = make_view();
        view.base.pixels_per_tick = 0.1;
        let mut cache = NoteLayerCache::new(1);
        let visible = vec![true];
        let selection = Selection::default();
        let selected = HashSet::new();
        let hidden = HashSet::new();
        let revisions = [0u64; KEY_COUNT];
        assert!(update_cache(
            &mut cache, &model, &view, &visible, &selection, &selected, &hidden, &revisions
        ));
        let instances = cache.take_instances();
        assert_eq!(
            instances
                .iter()
                .map(|n| (n.start_tick(), n.end_tick()))
                .collect::<Vec<_>>(),
            vec![(1590, 1600), (1600, 1600)],
            "右界归一化到 tick_length+1 不能漏掉恰好在工程末尾起点/终点的音符"
        );
    }

    #[test]
    fn selected_track_hash_distinguishes_former_collision_and_reorders() {
        let a: HashSet<u16> = [0u16, 3].into_iter().collect();
        let b: HashSet<u16> = [1u16, 2].into_iter().collect();
        assert_eq!(hash_track_set(&HashSet::new()), 0);
        assert_ne!(
            hash_track_set(&a),
            hash_track_set(&b),
            "集合 {{0,3}} 与 {{1,2}} 不得碰撞"
        );

        let model = make_midi(vec![
            (5, 0, 10, 0, 100),
            (5, 20, 30, 1, 100),
            (5, 40, 50, 2, 100),
            (5, 60, 70, 3, 100),
        ]);
        let view = make_view(); // ppu=1.0 → 原始层
        let visible = vec![true; 4];
        let selection = Selection::default();
        let hidden = HashSet::new();
        let revisions = [0u64; KEY_COUNT];
        let mut cache = NoteLayerCache::new(1);
        assert!(update_cache(
            &mut cache, &model, &view, &visible, &selection, &a, &hidden, &revisions
        ));
        let order_a: Vec<u16> = cache.instances().iter().map(|n| n.track()).collect();
        assert_eq!(order_a, vec![1, 2, 3, 0]);
        let key_a = cache.cache_key();

        assert!(
            update_cache(
                &mut cache, &model, &view, &visible, &selection, &b, &hidden, &revisions
            ),
            "换到碰撞前的另一集合必须触发重排/重建"
        );
        let order_b: Vec<u16> = cache.instances().iter().map(|n| n.track()).collect();
        assert_eq!(order_b, vec![0, 3, 2, 1]);
        assert_ne!(cache.cache_key(), key_a, "置顶集合变化必须更新上传键");
    }

    /// 摘要层（CPU NoteLayerCache）的绘制顺序跟随原始层的选中轨置顶：
    /// 未选中轨按起点在前，选中轨按轨号降序分组在后；切换选中轨只重排扁平摘要，
    /// 不增加摘要段数。
    #[test]
    fn summary_z_order_puts_selected_tracks_on_top() {
        let model = make_midi(vec![
            (5, 0, 10, 1, 100),
            (5, 20, 30, 0, 100),
            (5, 40, 50, 2, 100),
            (5, 500, 510, 1, 90),
        ]);
        let mut view = make_view();
        view.base.pixels_per_tick = 0.1; // 16 tick 摘要档
        let mut cache = NoteLayerCache::new(1);
        let visible = vec![true, true, true];
        let selection = Selection::default();
        let hidden = HashSet::new();
        let revisions = [0u64; KEY_COUNT];

        let none: HashSet<u16> = HashSet::new();
        assert!(update_cache(
            &mut cache, &model, &view, &visible, &selection, &none, &hidden, &revisions
        ));
        let order = |cache: &NoteLayerCache| -> Vec<(u32, u16)> {
            cache
                .instances()
                .iter()
                .map(|n| (n.start_tick(), n.track()))
                .collect()
        };
        assert_eq!(
            order(&cache),
            vec![(0, 1), (20, 0), (40, 2), (500, 1)],
            "无选中轨时摘要段按起点顺序"
        );
        assert!(cache.instances().iter().all(|n| n.key() == 5));
        let key_before = cache.cache_key();

        // 选中 track 0：它从起点位置移到最上层；其他轨保持原相对顺序。
        let track0: HashSet<u16> = [0u16].into_iter().collect();
        assert!(update_cache(
            &mut cache, &model, &view, &visible, &selection, &track0, &hidden, &revisions
        ));
        assert_eq!(
            order(&cache),
            vec![(0, 1), (40, 2), (500, 1), (20, 0)],
            "选中轨 0 的摘要段应置顶"
        );
        assert_ne!(
            cache.cache_key(),
            key_before,
            "选中轨变化必须让上传缓存键失效"
        );
        assert_eq!(cache.instances().len(), 4, "只重排，不新增摘要段");

        // 选中 track 0 和 track 2：选中组内按轨号降序（2 在 0 下，0 最后/最上）。
        let tracks_0_2: HashSet<u16> = [0u16, 2].into_iter().collect();
        assert!(update_cache(
            &mut cache,
            &model,
            &view,
            &visible,
            &selection,
            &tracks_0_2,
            &hidden,
            &revisions
        ));
        assert_eq!(
            order(&cache),
            vec![(0, 1), (500, 1), (40, 2), (20, 0)],
            "多选中轨按轨号降序排在未选中轨之后"
        );
    }

    #[test]
    fn summary_assembly_uses_same_key_order_for_flat_recovery_keys_and_patch() {
        let model = make_midi(vec![
            (60, 0, 300, 2, 100),
            (60, 20, 100, 1, 100),
            (60, 40, 120, 0, 100),
            (62, 0, 40, 0, 100),
        ]);
        let mut view = make_view();
        view.base.pixels_per_tick = 0.1;
        view.base.scroll_y = 600.0;
        assert_eq!(lod_summary_block(true, 0.1), Some(16));
        let mut cache = NoteLayerCache::new(1);
        let visible = vec![true, true, true];
        let selection = Selection::default();
        let hidden = HashSet::new();
        let revisions = [0u64; KEY_COUNT];
        let mut mask = [0u64; KEY_COUNT / 64];
        mask[0] |= 1u64 << 60;
        mask[0] |= 1u64 << 62;
        let extract = |instances: &[NoteInstance]| -> Vec<(u32, u16)> {
            instances
                .iter()
                .map(|n| (n.start_tick(), n.track()))
                .collect()
        };
        let expected = [
            (HashSet::new(), vec![(0, 2), (20, 1), (40, 0), (0, 0)]),
            (
                [2u16].into_iter().collect(),
                vec![(20, 1), (40, 0), (0, 2), (0, 0)],
            ),
            (
                [1u16, 2].into_iter().collect(),
                vec![(40, 0), (0, 2), (20, 1), (0, 0)],
            ),
            (
                [0u16, 1, 2].into_iter().collect(),
                vec![(0, 2), (20, 1), (40, 0), (0, 0)],
            ),
        ];
        let mut first = true;
        for (selected, want) in expected {
            let changed = update_cache(
                &mut cache, &model, &view, &visible, &selection, &selected, &hidden, &revisions,
            );
            if first {
                assert!(changed);
                first = false;
            } else {
                assert!(changed, "切换置顶轨只允许重排，不重扫模型");
                assert!(cache.dirty_keys().is_empty(), "仅置顶轨变化不得重建分键桶");
            }
            assert_eq!(extract(cache.instances()), want, "正常整窗顺序");
            let taken = cache.take_instances();
            assert_eq!(extract(&taken), want, "刚构建扁平层顺序");
            let cached = cache.cached_instances(&selected);
            assert_eq!(extract(&cached), want, "丢弃后恢复顺序");
            let keys = cache.instances_for_keys(&[60, 62], &selected);
            assert_eq!(extract(&keys), want, "局部取键顺序");
            let params = NoteCacheParams {
                midi: &model,
                view: &view,
                width: 1000.0,
                height: 100.0,
                track_visible: &visible,
                track_selected: &selected,
                hidden_notes: &hidden,
                hidden_hash: crate::hash_hidden(&hidden),
                selection: Some(&selection),
                note_revisions: &revisions,
                lod_enabled: true,
                source_tag: 7,
            };
            let patched = cache
                .patch_instances_for_scene(&params, &mask, 0, 300)
                .expect("摘要补画应可使用当前新鲜桶");
            assert_eq!(extract(&patched), want, "隐藏补行顺序");
        }
    }

    #[test]
    fn raw_assembly_keeps_selected_order_without_summary_rewrite() {
        let model = make_midi(vec![
            (60, 0, 300, 2, 100),
            (60, 20, 100, 1, 100),
            (60, 40, 120, 0, 100),
            (62, 0, 40, 0, 100),
        ]);
        let mut view = make_view();
        view.base.pixels_per_tick = 2.0;
        view.base.scroll_y = 600.0;
        assert_eq!(lod_summary_block(false, 2.0), None);
        let mut cache = NoteLayerCache::new(1);
        let visible = vec![true, true, true];
        let selection = Selection::default();
        let hidden = HashSet::new();
        let revisions = [0u64; KEY_COUNT];
        let extract = |instances: &[NoteInstance]| -> Vec<(u32, u16)> {
            instances
                .iter()
                .map(|n| (n.start_tick(), n.track()))
                .collect()
        };
        for (selected, want) in [
            (HashSet::new(), vec![(0, 2), (20, 1), (40, 0), (0, 0)]),
            (
                [2u16].into_iter().collect(),
                vec![(20, 1), (40, 0), (0, 2), (0, 0)],
            ),
            (
                [1u16, 2].into_iter().collect(),
                vec![(40, 0), (0, 2), (20, 1), (0, 0)],
            ),
        ] {
            let params = NoteCacheParams {
                midi: &model,
                view: &view,
                width: 1000.0,
                height: 100.0,
                track_visible: &visible,
                track_selected: &selected,
                hidden_notes: &hidden,
                hidden_hash: crate::hash_hidden(&hidden),
                selection: Some(&selection),
                note_revisions: &revisions,
                lod_enabled: false,
                source_tag: 7,
            };
            assert!(cache.update(&params));
            assert_eq!(extract(cache.instances()), want, "Raw 正常顺序");
            let taken = cache.take_instances();
            assert_eq!(extract(&taken), want);
            assert_eq!(
                extract(&cache.cached_instances(&selected)),
                want,
                "Raw 恢复"
            );
            assert_eq!(
                extract(&cache.instances_for_keys(&[60, 62], &selected)),
                want,
                "Raw 局部取键"
            );
        }
    }

    #[test]
    fn summary_cache_hides_tracks_and_restores() {
        let model = make_midi(vec![
            (5, 0, 10, 1, 100),
            (5, 20, 30, 1, 100),
            (5, 40, 50, 0, 80),
        ]);
        let mut view = make_view();
        view.base.pixels_per_tick = 0.02; // 64 tick LOD 摘要档
        let mut cache = NoteLayerCache::new(1);
        let all_visible = vec![true, true];
        let selection = Selection::default();
        let selected = HashSet::new();
        let empty_hidden = HashSet::new();
        let revisions = [0u64; KEY_COUNT];

        assert!(update_cache(
            &mut cache,
            &model,
            &view,
            &all_visible,
            &selection,
            &selected,
            &empty_hidden,
            &revisions
        ));
        assert_eq!(cache.instances().len(), 1);
        assert_eq!(cache.instances()[0].track(), 1, "track1 两票主导");
        assert_eq!(
            (
                cache.instances()[0].start_tick(),
                cache.instances()[0].end_tick()
            ),
            (0, 50)
        );
        assert_eq!(cache.instances()[0].velocity(), 100);
        assert!(!update_cache(
            &mut cache,
            &model,
            &view,
            &all_visible,
            &selection,
            &selected,
            &empty_hidden,
            &revisions
        ));

        // 隐藏主导轨后从模型重建，剩余 track0 成为唯一段。
        let hide_track1 = vec![true, false];
        assert!(update_cache(
            &mut cache,
            &model,
            &view,
            &hide_track1,
            &selection,
            &selected,
            &empty_hidden,
            &revisions
        ));
        assert_eq!(cache.instances().len(), 1);
        assert_eq!(cache.instances()[0].track(), 0);
        assert_eq!(cache.instances()[0].velocity(), 80);

        // 拖动隐藏单枚 track0 音符：摘要应排除它，只剩 track1 两枚。
        let hidden_track0: HashSet<(u16, u32, u8)> = [(0, 40, 5)].into_iter().collect();
        assert!(update_cache(
            &mut cache,
            &model,
            &view,
            &all_visible,
            &selection,
            &selected,
            &hidden_track0,
            &revisions
        ));
        assert_eq!(cache.instances().len(), 1);
        assert_eq!(cache.instances()[0].track(), 1);
        assert_eq!(
            (
                cache.instances()[0].start_tick(),
                cache.instances()[0].end_tick()
            ),
            (0, 30),
            "被隐藏的音符不参与 min/max 与票数"
        );

        // 恢复显隐与隐藏集后回到初始结果。
        assert!(update_cache(
            &mut cache,
            &model,
            &view,
            &all_visible,
            &selection,
            &selected,
            &empty_hidden,
            &revisions
        ));
        assert_eq!(cache.instances().len(), 1);
        assert_eq!(cache.instances()[0].track(), 1);
        assert_eq!(cache.instances()[0].velocity(), 100);
    }

    #[test]
    fn summary_cache_scale_folding_and_single_key_edit() {
        use yinhe_types::{PitchLayout, ScaleViewMode, WorkingScale};

        let model = make_midi(vec![
            (5, 0, 10, 0, 100), // F
            (6, 0, 10, 0, 100), // F#：C 大调 Scale 模式下隐藏键
        ]);
        let mut view = make_view();
        view.base.pixels_per_tick = 0.02; // 64 tick 摘要档
        view.layout = PitchLayout::new(128, WorkingScale::C_MAJOR, ScaleViewMode::Scale);
        // Scale 折叠后行数变少：让底部低音键行落入 100px 视口。
        view.base.scroll_y = f64::from(view.layout.row_count() as f32 * view.key_height - 100.0);
        let mut cache = NoteLayerCache::new(1);
        let visible = [true];
        let selection = Selection::default();
        let selected = HashSet::new();
        let hidden = HashSet::new();
        let mut revisions = [0u64; KEY_COUNT];

        assert!(update_cache(
            &mut cache, &model, &view, &visible, &selection, &selected, &hidden, &revisions
        ));
        assert_eq!(cache.instances().len(), 1);
        assert_eq!(cache.instances()[0].key(), 5, "调式隐藏键不构建摘要");
        assert!(!update_cache(
            &mut cache, &model, &view, &visible, &selection, &selected, &hidden, &revisions
        ));

        // 单键修订：只重建可见的 key5，摘要结果保持。
        revisions[5] += 1;
        assert!(update_cache(
            &mut cache, &model, &view, &visible, &selection, &selected, &hidden, &revisions
        ));
        assert_eq!(cache.instances().len(), 1);
        assert_eq!(cache.instances()[0].key(), 5);
        assert!(!update_cache(
            &mut cache, &model, &view, &visible, &selection, &selected, &hidden, &revisions
        ));
    }

    /// 转发到真实 YinModel 的测试源，同时记录是否有人走了全量区域生成。
    struct WindowOnlySource<'a> {
        model: &'a yinhe_core::YinModel,
        full_region_collects: std::sync::atomic::AtomicUsize,
    }

    impl<'a> WindowOnlySource<'a> {
        fn new(model: &'a yinhe_core::YinModel) -> Self {
            Self {
                model,
                full_region_collects: std::sync::atomic::AtomicUsize::new(0),
            }
        }
    }

    impl NoteSource for WindowOnlySource<'_> {
        fn key_notes(&self, key: u8) -> &yinhe_types::NoteBucket {
            NoteSource::key_notes(self.model, key)
        }
        fn duration(&self) -> f64 {
            NoteSource::duration(self.model)
        }
        fn ticks_per_beat(&self) -> Option<u32> {
            NoteSource::ticks_per_beat(self.model)
        }
        fn tick_length(&self) -> Option<u64> {
            NoteSource::tick_length(self.model)
        }
        fn time_sig_default(&self) -> (u8, u8) {
            NoteSource::time_sig_default(self.model)
        }
        fn default_bpm(&self) -> f32 {
            NoteSource::default_bpm(self.model)
        }
        fn time_sig_events(&self) -> &[yinhe_types::TimeSigEvent] {
            NoteSource::time_sig_events(self.model)
        }
        fn max_note_len(&self) -> u32 {
            NoteSource::max_note_len(self.model)
        }
        fn display_key_count(&self) -> u16 {
            NoteSource::display_key_count(self.model)
        }
        fn region_revisions(&self) -> Option<&[u64; KEY_COUNT]> {
            NoteSource::region_revisions(self.model)
        }
        fn collect_region_notes_in_range(
            &self,
            key: u8,
            tick_start: u32,
            tick_end: u32,
            out: &mut Vec<yinhe_types::Note>,
        ) {
            NoteSource::collect_region_notes_in_range(self.model, key, tick_start, tick_end, out);
        }
        fn collect_region_notes_start_range(
            &self,
            key: u8,
            lo: u32,
            hi: u32,
            out: &mut Vec<yinhe_types::Note>,
        ) {
            NoteSource::collect_region_notes_start_range(self.model, key, lo, hi, out);
        }
        fn collect_region_notes(&self, key: u8, out: &mut Vec<yinhe_types::Note>) {
            self.full_region_collects
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            NoteSource::collect_region_notes(self.model, key, out);
        }
        fn region_note_count(&self, key: u8) -> usize {
            NoteSource::region_note_count(self.model, key)
        }
        fn region_notes_before(&self, key: u8, tick: u32) -> usize {
            NoteSource::region_notes_before(self.model, key, tick)
        }
        fn has_region_notes(&self, key: u8) -> bool {
            NoteSource::has_region_notes(self.model, key)
        }
    }

    fn dense_region_model(len: u32) -> yinhe_core::YinModel {
        use std::sync::Arc;
        use yinhe_core::{ProjectMeta, TrackData, YinModel};
        use yinhe_types::{MirinaeRegion, Region, RegionGrid, RegionGridAlign, RegionId};

        let mut model = YinModel {
            meta: ProjectMeta {
                ppq: 480,
                ..Default::default()
            },
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        let geometry = Region {
            contours: vec![yinhe_types::Contour {
                anchors: vec![
                    yinhe_types::Anchor::new(0.0, 60.0),
                    yinhe_types::Anchor::new(f64::from(len), 60.0),
                    yinhe_types::Anchor::new(f64::from(len), 60.0),
                    yinhe_types::Anchor::new(0.0, 60.0),
                ],
                closed: true,
            }],
        };
        let mut region = MirinaeRegion::new(RegionId(1), 0, geometry, 100);
        region.grid = Some(RegionGrid::new(1, RegionGridAlign::Grid, 1.0));
        assert!(model.insert_region(region));
        model.bump_region_revision();
        model.rebuild_region_stats();
        assert_eq!(model.region_note_count, len);
        model
    }

    #[test]
    fn dense_region_grid_cache_builds_only_window_without_full_collect() {
        let model = dense_region_model(100_000);
        let source = WindowOnlySource::new(&model);

        let mut view = make_view();
        view.base.pixels_per_tick = 1.0;
        view.base.scroll_x = 50_000.0;
        view.base.scroll_y = (127.0 - 60.0) * f64::from(view.key_height);
        let visible = vec![true];
        let selected_tracks: HashSet<u16> = HashSet::new();
        let hidden: HashSet<(u16, u32, u8)> = HashSet::new();
        let mut cache = NoteLayerCache::new(1);
        let changed = cache.update(&NoteCacheParams {
            midi: &source,
            view: &view,
            width: 1000.0,
            height: 100.0,
            track_visible: &visible,
            track_selected: &selected_tracks,
            hidden_notes: &hidden,
            hidden_hash: 0,
            selection: None,
            note_revisions: &model.note_revisions,
            lod_enabled: false,
            source_tag: 7,
        });
        assert!(changed);
        let count = cache.instances().len();
        assert!(
            (1000..10_000).contains(&count),
            "原始层只应构建视口预取窗口，不能物化整个 10 万音符区域: {count}"
        );
        assert!(
            cache
                .instances()
                .iter()
                .all(|n| n.key() == 60 && n.start_tick() >= 49_000 && n.start_tick() <= 52_000)
        );
        assert_eq!(
            source
                .full_region_collects
                .load(std::sync::atomic::Ordering::Relaxed),
            0,
            "窗口渲染不得走全量区域收集"
        );

        // LOD 摘要档也只按窗口构建。
        view.base.pixels_per_tick = 0.003;
        view.base.scroll_x = 50_000.0 * 0.003;
        let changed = cache.update(&NoteCacheParams {
            midi: &source,
            view: &view,
            width: 1000.0,
            height: 100.0,
            track_visible: &visible,
            track_selected: &selected_tracks,
            hidden_notes: &hidden,
            hidden_hash: 0,
            selection: None,
            note_revisions: &model.note_revisions,
            lod_enabled: true,
            source_tag: 7,
        });
        assert!(changed);
        assert!(!cache.instances().is_empty());
        assert!(cache.instances().len() < 2000);
        assert_eq!(
            source
                .full_region_collects
                .load(std::sync::atomic::Ordering::Relaxed),
            0,
            "LOD 摘要窗口也不得走全量区域收集"
        );
    }

    /// 性能基准：高密度区域 100 万音符的 PR 缓存窗口构建与全量基线。
    ///
    /// 运行：`cargo test --release -p yinhe-wgpu --lib bench_dense_region_cache_window -- --ignored --nocapture`
    #[test]
    #[ignore = "性能基准，手动运行"]
    fn bench_dense_region_cache_window_consumption() {
        let len = 1_000_000u32;
        let model = dense_region_model(len);
        let source = WindowOnlySource::new(&model);
        let visible = [true];
        let selected_tracks: HashSet<u16> = HashSet::new();
        let hidden: HashSet<(u16, u32, u8)> = HashSet::new();

        // 全量生成基线（旧 rebuild_region_views 每轮都会做的工作）。
        let t0 = std::time::Instant::now();
        let mut full = Vec::new();
        NoteSource::collect_region_notes(&model, 60, &mut full);
        let full_ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(full.len(), len as usize);
        drop(full);

        let mut view = make_view();
        view.base.pixels_per_tick = 1.0;
        view.base.scroll_x = 500_000.0;
        view.base.scroll_y = (127.0 - 60.0) * f64::from(view.key_height);
        let mut cache = NoteLayerCache::new(1);
        let iterations = 100usize;
        let mut instances = 0usize;
        let t0 = std::time::Instant::now();
        for i in 0..iterations {
            view.base.scroll_x = 500_000.0 + i as f64 * 1000.0;
            let changed = cache.update(&NoteCacheParams {
                midi: &source,
                view: &view,
                width: 1000.0,
                height: 100.0,
                track_visible: &visible,
                track_selected: &selected_tracks,
                hidden_notes: &hidden,
                hidden_hash: 0,
                selection: None,
                note_revisions: &model.note_revisions,
                lod_enabled: false,
                source_tag: 7,
            });
            instances += usize::from(changed);
            std::hint::black_box(cache.instances().len());
        }
        let window_us = t0.elapsed().as_secs_f64() * 1e6 / iterations as f64;
        assert_eq!(instances, iterations);

        // LOD 摘要窗口（ppu=0.1 选 16 tick 块，可见约 10000 tick）。
        view.base.pixels_per_tick = 0.1;
        view.base.scroll_x = 500_000.0 * 0.1;
        let t0 = std::time::Instant::now();
        assert!(cache.update(&NoteCacheParams {
            midi: &source,
            view: &view,
            width: 1000.0,
            height: 100.0,
            track_visible: &visible,
            track_selected: &selected_tracks,
            hidden_notes: &hidden,
            hidden_hash: 0,
            selection: None,
            note_revisions: &model.note_revisions,
            lod_enabled: true,
            source_tag: 7,
        }));
        let summary_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let summary_instances = cache.instances().len();
        assert_eq!(
            source
                .full_region_collects
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        // 全曲 LOD 摘要：摘要块覆盖整首，用于观察整键区域的扫描成本边界。
        view.base.pixels_per_tick = 0.001;
        view.base.scroll_x = 0.0;
        let t0 = std::time::Instant::now();
        assert!(cache.update(&NoteCacheParams {
            midi: &source,
            view: &view,
            width: 1000.0,
            height: 100.0,
            track_visible: &visible,
            track_selected: &selected_tracks,
            hidden_notes: &hidden,
            hidden_hash: 0,
            selection: None,
            note_revisions: &model.note_revisions,
            lod_enabled: true,
            source_tag: 7,
        }));
        let whole_summary_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let whole_summary_instances = cache.instances().len();
        assert_eq!(
            source
                .full_region_collects
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        println!(
            "[bench_dense_region_cache] region={len} notes full={full_ms:.3}ms window={window_us:.1}us/次 summary_window={summary_ms:.3}ms/{summary_instances} whole_summary={whole_summary_ms:.3}ms/{whole_summary_instances}"
        );
    }

    #[test]
    fn key_range_is_restricted_to_bucket() {
        let model = make_model();
        let visible = empty_visible();
        let hidden = HashSet::new();
        let selected: HashSet<u16> = HashSet::new();
        let notes =
            build_key_notes_in_range(&model, 5, 0, 2000, &hidden, &visible, None, Some(&selected));
        assert_eq!(notes.len(), 3);
    }

    #[test]
    fn identical_geometry_notes_keep_only_topmost() {
        // 同 key、同起止的三轨重音 + 一条非全等长音（end 更长，先画）。
        // sort_key_z_order：同起点 end 降序，再 velocity 升序、track 升序；
        // 因此 end=200 组最后绘制的是 vel=100 的 track0，只应保留它。
        let model = make_midi(vec![
            (5, 100, 200, 0, 100),
            (5, 100, 200, 2, 80),
            (5, 100, 200, 1, 90),
            (5, 100, 300, 3, 90),
        ]);
        let view = make_view();
        let mut cache = NoteLayerCache::new(1);
        let visible = vec![true; 4];
        let selection = Selection::default();
        let selected = HashSet::new();
        let hidden = HashSet::new();
        let revisions = [0u64; KEY_COUNT];
        assert!(update_cache(
            &mut cache, &model, &view, &visible, &selection, &selected, &hidden, &revisions
        ));
        let insts = cache.instances();
        assert_eq!(insts.len(), 2, "三条同几何音符应压紧为一条，长音保留");
        assert_eq!(insts[0].track(), 3, "长音先画在下");
        assert_eq!(insts[1].track(), 0, "同几何保留最上层 track0");
        assert_eq!(insts[1].velocity(), 100, "保留最上层力度");
        assert_eq!((insts[1].start_tick(), insts[1].end_tick()), (100, 200));
    }

    #[test]
    fn hide_or_unselect_top_geometry_restores_lower_note() {
        let model = make_midi(vec![
            (5, 100, 200, 0, 80),
            (5, 100, 200, 1, 100),
            (5, 100, 200, 2, 90),
        ]);
        let view = make_view();
        let mut cache = NoteLayerCache::new(1);
        let selection = Selection::default();
        let selected = HashSet::new();
        let revisions = [0u64; KEY_COUNT];

        // 全轨可见、无置顶：vel=100 的 track1 最后绘制，保留 track1。
        let all_visible = vec![true; 3];
        let hidden = HashSet::new();
        assert!(update_cache(
            &mut cache,
            &model,
            &view,
            &all_visible,
            &selection,
            &selected,
            &hidden,
            &revisions
        ));
        assert_eq!(cache.instances().len(), 1);
        assert_eq!(cache.instances()[0].track(), 1);

        // 隐藏顶层轨 track1：必须从完整模型重建出下层里最靠上的 track2。
        let hide_track1 = vec![true, false, true];
        assert!(update_cache(
            &mut cache,
            &model,
            &view,
            &hide_track1,
            &selection,
            &selected,
            &hidden,
            &revisions
        ));
        assert_eq!(cache.instances().len(), 1);
        assert_eq!(
            cache.instances()[0].track(),
            2,
            "隐藏 track1 后应露出同几何的下层 track2"
        );

        // 拖动隐藏单枚音符（hidden 位置集合命中 track2）后应露出 track0。
        let hidden_top: HashSet<(u16, u32, u8)> = [(2, 100, 5)].into_iter().collect();
        assert!(update_cache(
            &mut cache,
            &model,
            &view,
            &hide_track1,
            &selection,
            &selected,
            &hidden_top,
            &revisions
        ));
        assert_eq!(cache.instances().len(), 1);
        assert_eq!(cache.instances()[0].track(), 0);

        // 恢复全轨后回到原最上层 track1（无残留压紧状态）。
        assert!(update_cache(
            &mut cache,
            &model,
            &view,
            &all_visible,
            &selection,
            &selected,
            &hidden,
            &revisions
        ));
        assert_eq!(cache.instances().len(), 1);
        assert_eq!(cache.instances()[0].track(), 1);

        // 选中轨置顶后应保留置顶轨：选中 track0 时 track0 变为最上层。
        let select_track0: HashSet<u16> = [0u16].into_iter().collect();
        assert!(update_cache(
            &mut cache,
            &model,
            &view,
            &all_visible,
            &selection,
            &select_track0,
            &hidden,
            &revisions
        ));
        assert_eq!(cache.instances().len(), 1);
        assert_eq!(
            cache.instances()[0].track(),
            0,
            "选中轨置顶顺序应先于压紧生效"
        );
    }

    #[test]
    fn prefetch_avoids_offscreen_bursts_but_includes_crossing_notes() {
        let mut notes = vec![(5, 5, 1800, 0, 70), (5, 1200, 1300, 0, 2)];
        for tick in [900, 2100] {
            notes.extend(std::iter::repeat_n((5, tick, tick + 10, 0, 3), 1000));
        }
        let model = make_midi(notes);
        let base = NoteWindow {
            tick_start: 0,
            tick_end: 3000,
            key_lo: 5,
            key_hi: 5,
        };
        let fitted = fit_prefetch(&model, base, 1000, 2000);
        assert!(fitted.tick_start > 910 && fitted.tick_start <= 1000);
        assert!((2000..=2100).contains(&fitted.tick_end));
        let out = build_key_notes_in_range(
            &model,
            5,
            fitted.tick_start,
            fitted.tick_end,
            &HashSet::new(),
            &[true],
            None,
            None,
        );
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].start_tick(), 5);
    }

    #[test]
    #[ignore = "YIN_BENCH_MIDI 指定真实 MIDI，YIN_BENCH_STARTS 指定视口左沿秒数"]
    fn bench_real_prefetch() {
        let path = std::env::var("YIN_BENCH_MIDI").expect("YIN_BENCH_MIDI");
        let midi = yinhe_midi::parse_path(&path).expect("MIDI");
        let visible = vec![true; midi.tracks.len()];
        let tracks = HashSet::from([0u16]);
        let mut view = make_view();
        view.base.pixels_per_tick = 0.625;
        view.base.scroll_y = 0.;
        for start in std::env::var("YIN_BENCH_STARTS")
            .expect("YIN_BENCH_STARTS")
            .split(',')
        {
            view.base.scroll_x = midi.tempo_map.tick_at_time(start.parse().expect("秒数"))
                * view.base.pixels_per_tick;
            let base = plan_window(&view, 1440., 2560.);
            let (lo, hi) = view.visible_main_range(view.main_axis_len(1440., 2560.));
            let build = |fit: bool| {
                let t = std::time::Instant::now();
                let w = if fit {
                    fit_prefetch(&midi, base, lo as u32, hi.ceil() as u32)
                } else {
                    base
                };
                let mut total = 0;
                let mut seen = 0;
                for key in w.key_lo..=w.key_hi {
                    let notes = build_key_notes_in_range(
                        &midi,
                        key,
                        w.tick_start,
                        w.tick_end,
                        &HashSet::new(),
                        &visible,
                        None,
                        Some(&tracks),
                    );
                    total += notes.len();
                    seen += notes
                        .iter()
                        .filter(|n| n.start_tick() < hi.ceil() as u32 && n.end_tick >= lo as u32)
                        .count();
                }
                (total, seen, t.elapsed().as_secs_f64() * 1000.)
            };
            let old = build(false);
            let new = build(true);
            assert_eq!(old.1, new.1);
            println!("{start}s (实例,可见,构建ms) {old:?} → {new:?}");
        }
    }
}
