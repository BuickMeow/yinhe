//! 增量编辑的纯计算：定位旧/新实例下标、规划原始层拷贝区间与摘要脏块补丁。
//!
//! 不接触 GPU 资源、Device/Queue 或上传编排；结果由 edit.rs 交给资源拥有者
//! 执行写入/拷贝。可在无 GPU 环境下单测。

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};

use yinhe_types::{Note, NoteBucket, NoteSource};

use crate::cull::bucket::{BLOCK_CHUNKS, KeyBucketIndex};
use crate::cull::summary::{BlockPresence, KeySummaryPatch};
use crate::pianoroll::summary::build_key_summary_blocks_with;
use crate::vertex::NoteInstance;

#[inline]
pub(crate) fn inst_from_note(note: &Note, key: u8) -> NoteInstance {
    NoteInstance {
        start_tick: note.start_tick,
        end_tick: note.end_tick,
        packed: NoteInstance::pack(key, note.track, note.velocity),
    }
}

/// GPU 原始实例的全序：起点升序、终点降序、力度升序、轨道升序。
#[inline]
pub(crate) fn inst_cmp(a: &NoteInstance, b: &NoteInstance) -> Ordering {
    a.start_tick
        .cmp(&b.start_tick)
        .then_with(|| b.end_tick.cmp(&a.end_tick))
        .then_with(|| a.velocity().cmp(&b.velocity()))
        .then_with(|| a.track().cmp(&b.track()))
}

#[inline]
pub(crate) fn inst_less(a: &NoteInstance, b: &NoteInstance) -> bool {
    inst_cmp(a, b) == Ordering::Less
}

pub(crate) fn inst_eq(a: &NoteInstance, b: &NoteInstance) -> bool {
    a.start_tick == b.start_tick
        && a.end_tick == b.end_tick
        && a.velocity() == b.velocity()
        && a.track() == b.track()
}

#[inline]
pub(crate) fn inst_size() -> u64 {
    std::mem::size_of::<NoteInstance>() as u64
}

/// 从当前模型桶保守重建原始 key 的 tick 桶索引。
///
/// 原始 GPU 实例按起点主序排列，与模型桶的起点分布一致；同起点内重排
/// 只影响同一 65536 块（及共享同起点的相邻块）内的元素归属。因此每个
/// 256-note GPU chunk 用模型块起点作下界、用相邻同起点块组的 max_end 作
/// 上界，保证可见 chunk 范围不漏。复杂度 O(块数 + chunk 数)。
/// 一个 key 的双流视图：普通音符权威桶 + 按需窗口生成的区域音符。
///
/// 下游规划只需要按 tick 查询起点分组/前缀数量，不能为了普通编辑重新
/// 构造合并后的整桶（那会复制上千万普通音符，也会全量生成高密度区域）。
struct KeyView<'a> {
    midi: &'a dyn NoteSource,
    key: u8,
}

impl KeyView<'_> {
    fn raw(&self) -> &NoteBucket {
        self.midi.key_notes(self.key)
    }

    fn total_len(&self) -> usize {
        self.raw()
            .len()
            .saturating_add(self.midi.region_note_count(self.key))
    }

    fn count_before_tick(&self, tick: u32) -> usize {
        self.raw()
            .count_before_tick(tick)
            .saturating_add(self.midi.region_notes_before(self.key, tick))
    }

    fn for_each_starting_at(&self, tick: u32, mut f: impl FnMut(&Note)) {
        self.raw().for_each_starting_at(tick, &mut f);
        if self.midi.has_region_notes(self.key) {
            let mut notes = Vec::new();
            self.midi.collect_region_notes_start_range(
                self.key,
                tick,
                tick.saturating_add(1),
                &mut notes,
            );
            for note in &notes {
                f(note);
            }
        }
    }

    /// 含区域时使用保守全键索引（chunk_total 仍按实际音符数计算），
    /// 避免扫描/复制整个普通音符桶来重建 chunk 边界；无区域时保持原索引。
    fn conservative_index(&self) -> Option<KeyBucketIndex> {
        let total = self.total_len();
        if total == 0 {
            return None;
        }
        if self.midi.region_note_count(self.key) > 0 {
            Some(KeyBucketIndex::full(
                (total as u64).div_ceil(256).min(u64::from(u32::MAX)) as u32,
            ))
        } else {
            conservative_raw_index(self.raw())
        }
    }
}

pub(crate) fn conservative_raw_index(bucket: &NoteBucket) -> Option<KeyBucketIndex> {
    let metas = bucket.chunk_metas();
    let total: usize = metas.iter().map(|m| m.len).sum();
    if total == 0 || metas.is_empty() {
        return None;
    }
    // 相邻模型块共享边界起点时视为同一组（同起点音符可跨块重排）。
    let mut group_of = vec![0usize; metas.len()];
    let mut groups = 0usize;
    for j in 0..metas.len() {
        if j > 0 && metas[j - 1].last_start == metas[j].first_start {
            group_of[j] = groups - 1;
        } else {
            group_of[j] = groups;
            groups += 1;
        }
    }
    let mut group_max_end = vec![0u32; groups];
    for (j, m) in metas.iter().enumerate() {
        let g = group_of[j];
        group_max_end[g] = group_max_end[g].max(m.max_end);
    }
    let chunk_total = total.div_ceil(256);
    let mut chunk_start = vec![0u32; chunk_total];
    let mut chunk_max_end = vec![0u32; chunk_total];
    let mut mi = 0usize;
    let mut meta_start = 0usize;
    for (c, (cs, ce)) in chunk_start
        .iter_mut()
        .zip(chunk_max_end.iter_mut())
        .enumerate()
    {
        let range_start = c * 256;
        let range_end = (range_start + 256).min(total);
        while mi + 1 < metas.len() && meta_start + metas[mi].len <= range_start {
            meta_start += metas[mi].len;
            mi += 1;
        }
        let mut j = mi;
        let mut off = meta_start;
        let mut min_start = u32::MAX;
        let mut max_end = 0u32;
        while j < metas.len() && off < range_end {
            min_start = min_start.min(metas[j].first_start);
            max_end = max_end.max(group_max_end[group_of[j]]);
            off += metas[j].len;
            j += 1;
        }
        if min_start == u32::MAX {
            min_start = 0;
        }
        *cs = min_start;
        *ce = max_end;
    }
    for c in 1..chunk_total {
        debug_assert!(chunk_start[c - 1] <= chunk_start[c]);
    }
    let n_blocks = chunk_max_end.len().div_ceil(BLOCK_CHUNKS);
    let mut per_block_max = vec![0u32; n_blocks];
    for (ci, &m) in chunk_max_end.iter().enumerate() {
        per_block_max[ci / BLOCK_CHUNKS] = per_block_max[ci / BLOCK_CHUNKS].max(m);
    }
    let mut block_prefix_max = Vec::new();
    let mut cur = 0u32;
    for (bi, &m) in per_block_max.iter().enumerate() {
        cur = cur.max(m);
        if bi % BLOCK_CHUNKS == BLOCK_CHUNKS - 1 || bi == n_blocks - 1 {
            block_prefix_max.push(cur);
        }
    }
    let mut block_suffix_max = Vec::with_capacity(n_blocks);
    let mut cur = 0u32;
    for &m in per_block_max.iter().rev() {
        cur = cur.max(m);
        block_suffix_max.push(cur);
    }
    block_suffix_max.reverse();
    Some(KeyBucketIndex {
        full: false,
        chunk_start,
        chunk_max_end,
        block_prefix_max,
        block_suffix_max,
        chunk_total: chunk_total as u32,
    })
}

/// 计算被删/旧实例在旧数组中的下标，以及新增/新实例在新数组中的下标。
/// 返回 `(removed, inserted)`，均按“比较器顺序”排序（非下标序）。
type InstanceRanks = (Vec<(u32, NoteInstance)>, Vec<(u32, NoteInstance)>);

fn rank_key_changes(
    view: &KeyView<'_>,
    key: u8,
    old_insts: &mut [NoteInstance],
    new_insts: &mut [NoteInstance],
) -> InstanceRanks {
    old_insts.sort_by(inst_cmp);
    new_insts.sort_by(inst_cmp);
    // 抵消两边完全相同的实例（例如仅 id 改名/复合 delta 中未变项），
    // 对原始层字节无影响。
    let mut old_c = Vec::with_capacity(old_insts.len());
    let mut new_c = Vec::with_capacity(new_insts.len());
    let (mut oi, mut ni) = (0usize, 0usize);
    while oi < old_insts.len() && ni < new_insts.len() {
        match inst_cmp(&old_insts[oi], &new_insts[ni]) {
            Ordering::Less => {
                old_c.push(old_insts[oi]);
                oi += 1;
            }
            Ordering::Greater => {
                new_c.push(new_insts[ni]);
                ni += 1;
            }
            Ordering::Equal => {
                oi += 1;
                ni += 1;
            }
        }
    }
    old_c.extend_from_slice(&old_insts[oi..]);
    new_c.extend_from_slice(&new_insts[ni..]);
    if old_c.is_empty() && new_c.is_empty() {
        return (Vec::new(), Vec::new());
    }

    // 按起点分组（列表已按起点/全序升序）。
    let mut starts: Vec<u32> = Vec::new();
    for x in old_c.iter().chain(new_c.iter()) {
        starts.push(x.start_tick);
    }
    starts.sort_unstable();
    starts.dedup();

    let mut removed = Vec::with_capacity(old_c.len());
    let mut inserted = Vec::with_capacity(new_c.len());
    let old_before = |tick: u32| old_c.partition_point(|x| x.start_tick < tick) as u32;
    let new_before = |tick: u32| new_c.partition_point(|x| x.start_tick < tick) as u32;
    for s in starts {
        let oa = old_c.partition_point(|x| x.start_tick < s);
        let ob = old_c.partition_point(|x| x.start_tick <= s);
        let na = new_c.partition_point(|x| x.start_tick < s);
        let nb = new_c.partition_point(|x| x.start_tick <= s);
        let old_at = &old_c[oa..ob];
        let new_at = &new_c[na..nb];

        // 合并旧/新目标元组并去重（升序）。
        let mut targets: Vec<NoteInstance> = Vec::with_capacity(old_at.len() + new_at.len());
        targets.extend_from_slice(old_at);
        targets.extend_from_slice(new_at);
        targets.sort_by(inst_cmp);
        targets.dedup_by(|a, b| inst_eq(a, b));

        // 当前模型中起点为 s 的完整 run：O(run * log U)。
        let mut diff = vec![0u32; targets.len() + 1];
        let mut run_count = 0u64;
        view.for_each_starting_at(s, |note| {
            run_count += 1;
            let inst = inst_from_note(note, key);
            let j = targets.partition_point(|t| !inst_less(&inst, t));
            if j < targets.len() {
                diff[j] += 1;
            }
        });
        let mut counts_run = vec![0u32; targets.len()];
        let mut acc = 0u32;
        for (i, &d) in diff.iter().enumerate().take(targets.len()) {
            acc += d;
            counts_run[i] = acc;
        }

        let before_current = view.count_before_tick(s) as i64;
        let before_old_state = before_current - new_before(s) as i64 + old_before(s) as i64;
        debug_assert!(before_old_state >= 0);
        debug_assert!(counts_run.iter().all(|&c| (c as u64) <= run_count));

        // 同一相等实例的多次出现依次占用相邻下标。
        let mut old_seen: Vec<(NoteInstance, u32)> = Vec::new();
        for inst in old_at {
            let idx = targets
                .binary_search_by(|t| inst_cmp(t, inst))
                .expect("target exists");
            let less_run = counts_run[idx] as i64;
            let less_new = new_at.partition_point(|x| inst_less(x, inst)) as i64;
            let less_old = old_at.partition_point(|x| inst_less(x, inst)) as i64;
            let base = before_old_state + less_run - less_new + less_old;
            debug_assert!(base >= 0);
            let occ = old_seen
                .iter()
                .find(|(x, _)| inst_eq(x, inst))
                .map(|(_, n)| *n)
                .unwrap_or(0);
            removed.push((base as u32 + occ, *inst));
            if let Some(entry) = old_seen.iter_mut().find(|(x, _)| inst_eq(x, inst)) {
                entry.1 += 1;
            } else {
                old_seen.push((*inst, 1));
            }
        }
        let mut new_seen: Vec<(NoteInstance, u32)> = Vec::new();
        for inst in new_at {
            let idx = targets
                .binary_search_by(|t| inst_cmp(t, inst))
                .expect("target exists");
            let less_run = counts_run[idx] as i64;
            let base = before_current + less_run;
            let occ = new_seen
                .iter()
                .find(|(x, _)| inst_eq(x, inst))
                .map(|(_, n)| *n)
                .unwrap_or(0);
            inserted.push((base as u32 + occ, *inst));
            if let Some(entry) = new_seen.iter_mut().find(|(x, _)| inst_eq(x, inst)) {
                entry.1 += 1;
            } else {
                new_seen.push((*inst, 1));
            }
        }
    }
    removed.sort_by_key(|(rank, _)| *rank);
    inserted.sort_by_key(|(rank, _)| *rank);
    debug_assert!(removed.windows(2).all(|w| w[0].0 < w[1].0));
    debug_assert!(inserted.windows(2).all(|w| w[0].0 < w[1].0));
    (removed, inserted)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RawPlanError {
    OutOfBounds,
    CopyPlanStalled,
}

/// 原始层的 GPU 应用计划：由 edit.rs 交给 RawLayer 执行。
#[derive(Debug)]
pub(crate) enum RawEditPlan {
    /// 新内容为空：释放该 key 的原始资源。
    Clear,
    /// 净变化在排序抵消后为空：无需写入。
    Unchanged,
    /// 数量与下标一一对应：只写变化实例。
    Direct {
        inserted: Vec<(u32, NoteInstance)>,
        bucket_index: Option<KeyBucketIndex>,
    },
    /// 重排或数量变化：新 buffer + 未变段拷贝 + 写插入项。
    Replace {
        new_count: u32,
        new_size: u64,
        inserted: Vec<(u32, NoteInstance)>,
        copy_plan: Vec<(u32, u32, u32)>,
        bucket_index: Option<KeyBucketIndex>,
    },
}

/// 规划单个 key 的原始层编辑；不访问 GPU，只根据当前模型桶与旧/新音符计算。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub(crate) fn plan_raw_key_edit(
    midi: &dyn NoteSource,
    key: u8,
    old_count: u32,
    new_count: u32,
    old_notes: &[Note],
    new_notes: &[Note],
    has_existing_buffer: bool,
) -> Result<RawEditPlan, RawPlanError> {
    if new_count == 0 {
        return Ok(RawEditPlan::Clear);
    }
    let mut old_insts: Vec<NoteInstance> =
        old_notes.iter().map(|n| inst_from_note(n, key)).collect();
    let mut new_insts: Vec<NoteInstance> =
        new_notes.iter().map(|n| inst_from_note(n, key)).collect();
    let view = KeyView { midi, key };
    let (removed, inserted) = rank_key_changes(&view, key, &mut old_insts, &mut new_insts);
    build_raw_edit_plan(
        old_count,
        new_count,
        &removed,
        inserted,
        has_existing_buffer,
        view.conservative_index(),
    )
}

/// 由已算好的旧下标/新下标构造原始层编辑计划（模型桶与局部轨道 shadow 共用）。
fn build_raw_edit_plan(
    old_count: u32,
    new_count: u32,
    removed: &[(u32, NoteInstance)],
    mut inserted: Vec<(u32, NoteInstance)>,
    has_existing_buffer: bool,
    bucket_index: Option<KeyBucketIndex>,
) -> Result<RawEditPlan, RawPlanError> {
    if new_count == 0 {
        return Ok(RawEditPlan::Clear);
    }
    if (removed.len() as u32) > old_count
        || (new_count as i64) != old_count as i64 - removed.len() as i64 + inserted.len() as i64
    {
        return Err(RawPlanError::OutOfBounds);
    }
    inserted.sort_by_key(|(rank, _)| *rank);
    if removed.is_empty() && inserted.is_empty() {
        return Ok(RawEditPlan::Unchanged);
    }
    let mut removed_sorted: Vec<(u32, NoteInstance)> = removed.to_vec();
    removed_sorted.sort_by_key(|(rank, _)| *rank);
    // 情况 1：数量不变、变化项下标一一对应 → 直接按 12B 写入，不搬移。
    let direct = old_count == new_count
        && removed_sorted.len() == inserted.len()
        && removed_sorted
            .iter()
            .zip(inserted.iter())
            .all(|(r, i)| r.0 == i.0);
    if direct && has_existing_buffer {
        return Ok(RawEditPlan::Direct {
            inserted,
            bucket_index,
        });
    }
    // 情况 2：重排或数量变化 → 新 buffer + GPU 拷贝未变段 + 写新段。
    let new_size = (new_count as u64 * inst_size()).max(4096);
    let mut copy_plan: Vec<(u32, u32, u32)> = Vec::new();
    let mut ri = 0usize;
    let mut oi = 0u32;
    let mut new_pos = 0u32;
    let mut ii = 0usize;
    while new_pos < new_count {
        if ii < inserted.len() && inserted[ii].0 == new_pos {
            new_pos += 1;
            ii += 1;
            continue;
        }
        while ri < removed_sorted.len() && removed_sorted[ri].0 == oi {
            oi += 1;
            ri += 1;
        }
        let next_removed = removed_sorted.get(ri).map(|r| r.0).unwrap_or(old_count);
        let next_insert = inserted.get(ii).map(|i| i.0).unwrap_or(new_count);
        let by_old = next_removed.saturating_sub(oi);
        let by_new = next_insert.saturating_sub(new_pos);
        let len = by_old.min(by_new).min(old_count.saturating_sub(oi));
        if len == 0 {
            return Err(RawPlanError::CopyPlanStalled);
        }
        copy_plan.push((oi, new_pos, len));
        oi += len;
        new_pos += len;
    }
    Ok(RawEditPlan::Replace {
        new_count,
        new_size,
        inserted,
        copy_plan,
        bucket_index,
    })
}

/// 局部轨道原始层的增量编辑：GPU raw key 只包含 `raw_track_filter` 允许的
/// 轨道（以及 hidden 保留实例），用 CPU shadow 直接定位旧/新下标，不扫描
/// 模型音高桶。返回 `(GPU 计划, 新 shadow)`；shadow 为 None 表示无需改动。
#[allow(clippy::too_many_arguments)]
pub(crate) fn plan_filtered_raw_key_edit(
    key: u8,
    shadow: &[NoteInstance],
    old_count: u32,
    old_notes: &[Note],
    new_notes: &[Note],
    raw_track_filter: &[bool],
    has_existing_buffer: bool,
) -> Result<(RawEditPlan, Option<Vec<NoteInstance>>), RawPlanError> {
    if old_count as usize != shadow.len() {
        return Err(RawPlanError::OutOfBounds);
    }
    let included = |n: &Note| {
        raw_track_filter
            .get(n.track as usize)
            .copied()
            .unwrap_or(true)
    };
    let mut old_f: Vec<NoteInstance> = old_notes
        .iter()
        .filter(|n| included(n))
        .map(|n| inst_from_note(n, key))
        .collect();
    let mut new_f: Vec<NoteInstance> = new_notes
        .iter()
        .filter(|n| included(n))
        .map(|n| inst_from_note(n, key))
        .collect();
    if old_f.is_empty() && new_f.is_empty() {
        return Ok((RawEditPlan::Unchanged, None));
    }
    old_f.sort_by(inst_cmp);
    new_f.sort_by(inst_cmp);
    let new_count_i = old_count as i64 - old_f.len() as i64 + new_f.len() as i64;
    if new_count_i < 0 || new_count_i > u32::MAX as i64 {
        return Err(RawPlanError::OutOfBounds);
    }
    let new_count = new_count_i as u32;

    // 旧实例在 shadow 中的下标：重复几何按出现顺序占用连续槽位。
    let mut removed: Vec<(u32, NoteInstance)> = Vec::with_capacity(old_f.len());
    let mut i = 0usize;
    while i < old_f.len() {
        let inst = old_f[i];
        let mut j = i + 1;
        while j < old_f.len() && inst_eq(&old_f[j], &inst) {
            j += 1;
        }
        let lo = shadow.partition_point(|x| inst_less(x, &inst));
        for occ in 0..(j - i) {
            let pos = lo + occ;
            if pos >= shadow.len() || !inst_eq(&shadow[pos], &inst) {
                return Err(RawPlanError::OutOfBounds);
            }
            removed.push((pos as u32, inst));
        }
        i = j;
    }
    removed.sort_by_key(|(rank, _)| *rank);

    // 新实例在替换后数组中的下标：old_less - removed_less + new_less + occ。
    let mut inserted: Vec<(u32, NoteInstance)> = Vec::with_capacity(new_f.len());
    let mut i = 0usize;
    while i < new_f.len() {
        let inst = new_f[i];
        let mut j = i + 1;
        while j < new_f.len() && inst_eq(&new_f[j], &inst) {
            j += 1;
        }
        let old_less = shadow.partition_point(|x| inst_less(x, &inst)) as i64;
        let removed_less = old_f.partition_point(|x| inst_less(x, &inst)) as i64;
        let new_less = new_f.partition_point(|x| inst_less(x, &inst)) as i64;
        let base = old_less - removed_less + new_less;
        for occ in 0..(j - i) as i64 {
            let rank = base + occ;
            if rank < 0 || rank >= new_count as i64 {
                return Err(RawPlanError::OutOfBounds);
            }
            inserted.push((rank as u32, inst));
        }
        i = j;
    }
    inserted.sort_by_key(|(rank, _)| *rank);
    if inserted.windows(2).any(|w| w[0].0 == w[1].0) {
        return Err(RawPlanError::OutOfBounds);
    }

    // 构造替换后的 shadow：跳过已移除的旧下标，与 new_f 归并。
    let mut skip = vec![false; shadow.len()];
    for &(rank, _) in &removed {
        if rank as usize >= skip.len() || skip[rank as usize] {
            return Err(RawPlanError::OutOfBounds);
        }
        skip[rank as usize] = true;
    }
    let mut new_shadow: Vec<NoteInstance> = Vec::with_capacity(new_count as usize);
    let mut surviving = shadow
        .iter()
        .enumerate()
        .filter_map(|(idx, &inst)| (!skip[idx]).then_some(inst))
        .peekable();
    let mut pending_new = new_f.iter().copied().peekable();
    while let (Some(&a), Some(&b)) = (surviving.peek(), pending_new.peek()) {
        if inst_less(&b, &a) {
            new_shadow.push(b);
            pending_new.next();
        } else {
            new_shadow.push(a);
            surviving.next();
        }
    }
    new_shadow.extend(surviving);
    new_shadow.extend(pending_new);
    if new_shadow.len() != new_count as usize {
        return Err(RawPlanError::OutOfBounds);
    }
    let bucket_index = if new_count == 0 {
        None
    } else {
        Some(KeyBucketIndex::build(&new_shadow))
    };
    let plan = build_raw_edit_plan(
        old_count,
        new_count,
        &removed,
        inserted,
        has_existing_buffer,
        bucket_index,
    )?;
    Ok((plan, Some(new_shadow)))
}

/// 局部轨道原始层的隐藏位切换：shadow 已按 GPU 顺序存几何，直接二分定位。
pub(crate) fn plan_filtered_hidden_key_edit(
    key: u8,
    shadow: &[NoteInstance],
    toggles: &[(Note, bool)],
    raw_track_filter: &[bool],
    bucket_index: Option<KeyBucketIndex>,
) -> Result<RawEditPlan, RawPlanError> {
    let included = |n: &Note| {
        raw_track_filter
            .get(n.track as usize)
            .copied()
            .unwrap_or(true)
    };
    let mut inserted: Vec<(u32, NoteInstance)> = Vec::with_capacity(toggles.len());
    let mut seen: Vec<(NoteInstance, u32)> = Vec::new();
    for &(note, hidden) in toggles {
        if !included(&note) {
            continue;
        }
        let probe = inst_from_note(&note, key);
        let lo = shadow.partition_point(|x| inst_less(x, &probe));
        let hi = shadow.partition_point(|x| !inst_less(&probe, x));
        let occ = seen
            .iter()
            .find(|(x, _)| inst_eq(x, &probe))
            .map(|(_, n)| *n)
            .unwrap_or(0);
        let pos = lo + occ as usize;
        if pos >= hi || !inst_eq(&shadow[pos], &probe) {
            return Err(RawPlanError::OutOfBounds);
        }
        let mut inst = shadow[pos];
        inst.set_hidden(hidden);
        inserted.push((pos as u32, inst));
        if let Some(entry) = seen.iter_mut().find(|(x, _)| inst_eq(x, &probe)) {
            entry.1 += 1;
        } else {
            seen.push((probe, 1));
        }
    }
    inserted.sort_by_key(|(rank, _)| *rank);
    if inserted.windows(2).any(|w| w[0].0 == w[1].0) {
        return Err(RawPlanError::OutOfBounds);
    }
    if inserted.is_empty() {
        return Ok(RawEditPlan::Unchanged);
    }
    Ok(RawEditPlan::Direct {
        inserted,
        bucket_index,
    })
}

/// 仅切换隐藏位（几何/数量不变）的原始层编辑计划。
///
/// GPU 原始层现在保留全部音符并用 `end_tick` bit31 作为隐藏标记；隐藏集合
/// 变化只需按模型排序定位受影响音符下标，把带新标记的实例写回原位置，不再
/// 重建整 key 缓冲。找不到精确几何/计数不一致返回错误由调用方回退。
pub(crate) fn plan_hidden_key_edit(
    midi_src: &dyn NoteSource,
    key: u8,
    current_count: u32,
    toggles: &[(Note, bool)],
) -> Result<RawEditPlan, RawPlanError> {
    if toggles.is_empty() {
        return Ok(RawEditPlan::Unchanged);
    }
    let view = KeyView {
        midi: midi_src,
        key,
    };
    if view.total_len() != current_count as usize {
        return Err(RawPlanError::OutOfBounds);
    }
    let mut by_start: BTreeMap<u32, Vec<(Note, bool)>> = BTreeMap::new();
    for &(note, hidden) in toggles {
        by_start
            .entry(note.start_tick)
            .or_default()
            .push((note, hidden));
    }
    let mut inserted: Vec<(u32, NoteInstance)> = Vec::with_capacity(toggles.len());
    for (start, items) in by_start {
        let mut run: Vec<NoteInstance> = Vec::new();
        view.for_each_starting_at(start, |note| run.push(inst_from_note(note, key)));
        run.sort_by(|a, b| {
            b.end_tick()
                .cmp(&a.end_tick())
                .then(a.velocity().cmp(&b.velocity()))
                .then(a.track().cmp(&b.track()))
        });
        let before = view.count_before_tick(start) as u32;
        // 同一几何的多个重音共享连续槽位；每个被切换条目依次占用一个槽位。
        let mut seen: Vec<(NoteInstance, u32)> = Vec::new();
        for (note, hidden) in items {
            let probe = inst_from_note(&note, key);
            let same = |inst: &NoteInstance| {
                inst.start_tick() == probe.start_tick()
                    && inst.end_tick() == probe.end_tick()
                    && inst.velocity() == probe.velocity()
                    && inst.track() == probe.track()
            };
            let Some(base) = run.iter().position(same) else {
                return Err(RawPlanError::OutOfBounds);
            };
            let occ = seen
                .iter()
                .find(|(x, _)| same(x))
                .map(|(_, n)| *n)
                .unwrap_or(0);
            let pos = base as u32 + occ;
            if pos as usize >= run.len() || !same(&run[pos as usize]) {
                return Err(RawPlanError::OutOfBounds);
            }
            let mut inst = probe;
            inst.set_hidden(hidden);
            inserted.push((before + pos, inst));
            if let Some(slot) = seen.iter_mut().find(|(x, _)| same(x)) {
                slot.1 += 1;
            } else {
                seen.push((probe, 1));
            }
        }
    }
    inserted.sort_by_key(|(rank, _)| *rank);
    // 同一槽位不允许重复写入（调用方 diff 去重后不会发生）。
    if inserted.windows(2).any(|w| w[0].0 == w[1].0) {
        return Err(RawPlanError::OutOfBounds);
    }
    Ok(RawEditPlan::Direct {
        inserted,
        bucket_index: view.conservative_index(),
    })
}

/// 摘要单档的编辑应用计划。
#[derive(Debug)]
pub(crate) struct SummaryKeyEditPlan {
    pub(crate) new_total: u32,
    pub(crate) new_presence: BlockPresence,
    pub(crate) patches: Vec<KeySummaryPatch>,
}

/// 规划单个 key 在一个摘要档的脏块替换；不访问 GPU。
///
/// `old_hidden_ids` 非空表示旧摘要是在这些音符被拖动隐藏时构建的：
/// 旧态重聚合时不能把这些已隐藏音符作为 extra_notes 混入，否则与 GPU 现有
/// 摘要不一致。新态调用方保证隐藏已清空。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub(crate) fn plan_summary_key_edit(
    midi_src: &dyn NoteSource,
    track_visible: &[bool],
    key: u8,
    old_notes: &[Note],
    new_notes: &[Note],
    new_ids: &HashSet<u32>,
    block_ticks: u32,
    old_total: u32,
    old_presence: &BlockPresence,
    old_hidden_ids: Option<&HashSet<u32>>,
) -> Option<SummaryKeyEditPlan> {
    let block = u64::from(block_ticks.max(1));
    let visible = |n: &Note| track_visible.get(n.track as usize).copied().unwrap_or(true);
    let mut dirty: Vec<u32> = Vec::new();
    for n in old_notes {
        if visible(n) {
            dirty.push((u64::from(n.start_tick) / block) as u32);
        }
    }
    for n in new_notes {
        if visible(n) {
            dirty.push((u64::from(n.start_tick) / block) as u32);
        }
    }
    if dirty.is_empty() {
        return Some(SummaryKeyEditPlan {
            new_total: old_total,
            new_presence: old_presence.clone(),
            patches: Vec::new(),
        });
    }
    dirty.sort_unstable();
    dirty.dedup();
    // 合并相邻脏块成区间。
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    for b in dirty {
        match ranges.last_mut() {
            Some((_, hi)) if b <= hi.saturating_add(1) => *hi = (*hi).max(b),
            _ => ranges.push((b, b)),
        }
    }

    // 旧状态 extras 在全部脏区间之间复用：每次只做一次 O(K log K) 排序，
    // 区间内按起点二分切片，避免每个脏区间重复过滤/排序全部 old_notes。
    let mut old_sorted: Vec<Note> = old_notes.to_vec();
    old_sorted.sort_by_key(|n| (n.start_tick, n.end_tick, n.track, n.id));
    if let Some(hidden_ids) = old_hidden_ids {
        old_sorted.retain(|n| !hidden_ids.contains(&n.id));
    }
    let old_sorted = old_sorted.as_slice();

    let presence = old_presence;
    let mut patches: Vec<KeySummaryPatch> = Vec::new();
    let mut new_total_i = old_total as i64;
    let mut new_presence = presence.clone();
    for (lo, hi) in ranges {
        let old_index = presence.count_before(lo) as u32;
        let old_len = presence.count_range(lo, hi) as u32;
        let old_segs = build_key_summary_blocks_with(
            midi_src,
            key,
            lo,
            hi,
            block_ticks,
            track_visible,
            Some(new_ids),
            old_sorted,
        );
        let new_segs = build_key_summary_blocks_with(
            midi_src,
            key,
            lo,
            hi,
            block_ticks,
            track_visible,
            None,
            &[],
        );
        debug_assert_eq!(
            old_segs.len() as u32,
            old_len,
            "旧摘要 presence 与重聚合段数不一致"
        );
        if old_segs == new_segs {
            continue;
        }
        new_presence.clear_range(lo, hi);
        for seg in &new_segs {
            new_presence.set((u64::from(seg.start_tick()) / block) as u32);
        }
        new_total_i += new_segs.len() as i64 - old_len as i64;
        patches.push(KeySummaryPatch {
            old_index,
            old_len,
            new_segments: new_segs,
        });
    }
    if patches.is_empty() {
        return Some(SummaryKeyEditPlan {
            new_total: old_total,
            new_presence,
            patches,
        });
    }
    if new_total_i < 0 {
        return None;
    }
    Some(SummaryKeyEditPlan {
        new_total: new_total_i as u32,
        new_presence,
        patches,
    })
}

#[cfg(test)]
mod tests;
