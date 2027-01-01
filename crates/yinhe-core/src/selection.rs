//! Unified selection model for notes.
//!
//! 选区由两部分组成：
//! - `rects`：矩形范围 (tick, key, track)，负责框选输入、选框显示与扫描范围；
//! - `members`：可选的显式成员位图（按 note id）。PR 框选提交时物化，
//!   之后命中判定以成员为准，音符移动/复制后成员身份不变，落点处的
//!   其他音符不会被"顶替"进选区。
//!
//! 矩形态（`members = None`）保留给全选 / AR 轨道选择 / 临时删除指令等
//! 无法（或无需）按 id 物化的场景，判定语义与旧版一致。
//!
//! Memory: 1 亿音符全选（矩形态）= 1 个 rect (~40 bytes)；框选物化后
//! 成员位图 1 bit/音符（1 亿 ≈ 12.5MB），远低于旧的 `HashSet` (800MB)。
//! 属性筛选 `filter` 始终是动态谓词，叠加在矩形/成员判定之上。

use std::collections::BTreeSet;
use std::sync::Arc;

use yinhe_types::{
    AutomationEvent, AutomationTarget, HiddenFilter, KeySet, MAX_KEY, Note, NoteSource, PitchShift,
    RegionId,
};

use crate::NoteBitset;

/// 选区属性边界（作用于选中判定的附加约束）。
///
/// 默认全空 = 只按矩形空间判定（现状）。筛选弹窗写入这里的字段，
/// 之后所有选择操作（拖动/删除/复制/统计）自动按边界过滤。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SelectionFilter {
    /// 音高范围（含端点，0–127），与选框 key 范围取交集。
    pub key: Option<(u8, u8)>,
    /// 轨道范围（含端点），与选框 track 范围取交集。
    pub track: Option<(u16, u16)>,
    /// 力度范围（含端点，0–127）。
    pub velocity: Option<(u8, u8)>,
    /// gate 范围（`end_tick - start_tick`，含端点）。
    pub gate: Option<(u32, u32)>,
    /// 自动化事件类型白名单（`None` = 不限制）。作用于 AR 联动的
    /// 自动化搬运与锚点选择收窄。
    pub automation_targets: Option<Vec<AutomationTarget>>,
    /// 自动化 value 范围（含端点，`None` = 不限制）。
    pub automation_value: Option<(f32, f32)>,
    /// 反选：矩形范围内不满足音符属性边界的音符变为选中。
    /// 只在至少一个音符属性边界存在时生效。
    pub invert: bool,
}

impl SelectionFilter {
    /// 是否未设任何边界（此时判定与无筛选完全一致）。
    pub fn is_empty(&self) -> bool {
        self.key.is_none()
            && self.track.is_none()
            && self.velocity.is_none()
            && self.gate.is_none()
            && self.automation_targets.is_none()
            && self.automation_value.is_none()
            && !self.invert
    }

    /// 是否设置了音符属性边界（key/track/velocity/gate）。
    pub fn has_note_bounds(&self) -> bool {
        self.key.is_some() || self.track.is_some() || self.velocity.is_some() || self.gate.is_some()
    }

    /// 是否设置了自动化边界。
    pub fn has_automation_bounds(&self) -> bool {
        self.automation_targets.is_some() || self.automation_value.is_some()
    }

    /// 音符是否满足属性边界（invert 之前）。
    pub fn note_matches(&self, note: &Note, key: u8) -> bool {
        if let Some((lo, hi)) = self.key
            && !(lo..=hi).contains(&key)
        {
            return false;
        }
        if let Some((lo, hi)) = self.track
            && !(lo..=hi).contains(&note.track)
        {
            return false;
        }
        if let Some((lo, hi)) = self.velocity
            && !(lo..=hi).contains(&note.velocity)
        {
            return false;
        }
        if let Some((lo, hi)) = self.gate {
            let gate = note.end_tick.saturating_sub(note.start_tick);
            if !(lo..=hi).contains(&gate) {
                return false;
            }
        }
        true
    }

    /// 完整音符判定（含反选）。无音符边界时恒为 true（反选无对象）。
    pub fn accepts_note(&self, note: &Note, key: u8) -> bool {
        if !self.has_note_bounds() {
            return true;
        }
        self.note_matches(note, key) != self.invert
    }

    /// 自动化锚点判定：target 在白名单内且 value 在范围内。
    pub fn accepts_automation(&self, target: &AutomationTarget, value: f32) -> bool {
        if let Some(list) = &self.automation_targets
            && !list.iter().any(|t| t == target)
        {
            return false;
        }
        if let Some((lo, hi)) = self.automation_value
            && !(lo..=hi).contains(&value)
        {
            return false;
        }
        true
    }
}

/// PR 可编辑键约束：当前视图键集 + 每矩形框选时固化的键集。
#[derive(Clone, Debug, Default, PartialEq)]
struct KeyFilterState {
    current: Option<KeySet>,
    rect_keys: Vec<Option<KeySet>>,
}

/// Unified selection model for notes.
#[derive(Clone, Debug, Default)]
pub struct Selection {
    /// Rectangular ranges: (tick_start, tick_end, key_lo, key_hi, track_lo, track_hi).
    /// tick_end is exclusive (half-open range). track_lo..=track_hi inclusive.
    pub rects: Vec<(u32, u32, u8, u8, u16, u16)>,
    /// 属性边界（筛选）。空 = 只按矩形空间判定。
    pub filter: SelectionFilter,
    /// 显式成员集（按 note id，见 [`Selection::materialize_pending`]）。
    /// `Some` = 成员态：命中以位图为准，`rects` 退化为扫描范围/选框显示；
    /// `None` = 矩形态：全选 / AR 轨道选择 / 临时删除指令等按矩形判定。
    members: Option<NoteBitset>,
    /// 显式成员的附加扫描范围：成员起点被翻转等操作移到选框外时，
    /// 用这份紧致范围继续按矩形查找到成员。不参与选框显示、命中显示与
    /// 翻转轴计算；每次操作整体替换（不累加），新选区路径清空。
    member_scan_rect: Option<(u32, u32, u8, u8, u16, u16)>,
    /// PR 视图可编辑键集合与每矩形固化键集（装箱以保持 Selection 紧凑）。
    key_filter: Option<Box<KeyFilterState>>,
    /// `rects[..materialized_rects]` 已采样进成员位图。`add_rect*` 只追加
    /// 矩形（不动该计数），`materialize_pending` 采样未物化部分并推进；
    /// 这样"全选（矩形态）+ shift 加选"不会丢掉旧范围。
    materialized_rects: usize,
    /// 自动化事件成员集（按 `AutomationEvent.id`，与音符 id 空间独立）。
    /// `Some` = 成员态（AR 框选物化，见 [`Selection::materialize_automation_pending`]）：
    /// AR 自动化搬运按位图判定；`None` = 矩形态（按 tick/track 范围判定）。
    automation_members: Option<NoteBitset>,
    /// `rects[..materialized_automation_rects]` 已采样进自动化成员位图。
    materialized_automation_rects: usize,
    /// MIRINAE 区域对象显式成员（RegionId 独立空间，始终是显式集合）。
    /// 不使用派生音符 id 反推区域，框选时按区域起点与 RegionId 物化。
    region_members: BTreeSet<RegionId>,
}

impl Selection {
    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    pub fn clear(&mut self) {
        self.rects.clear();
        self.filter = SelectionFilter::default();
        self.members = None;
        self.member_scan_rect = None;
        self.materialized_rects = 0;
        self.automation_members = None;
        self.materialized_automation_rects = 0;
        self.region_members.clear();
        self.key_filter = None;
    }

    /// Clear only the rectangles, keeping the attribute filter.
    /// Used by操作式 undo 重建选择集时（filter 属于"筛选器"状态，不随操作回滚）。
    pub fn clear_rects(&mut self) {
        self.rects.clear();
        if let Some(st) = self.key_filter.as_deref_mut() {
            st.rect_keys.clear();
        }
        self.members = None;
        self.member_scan_rect = None;
        self.materialized_rects = 0;
        self.automation_members = None;
        self.materialized_automation_rects = 0;
        self.region_members.clear();
    }

    /// 同步当前 PR 视图可编辑键集合（`None` = 不限制）。
    pub fn set_editable_keys(&mut self, keys: Option<KeySet>) {
        match keys {
            Some(keys) => {
                let st = self
                    .key_filter
                    .get_or_insert_with(|| Box::new(KeyFilterState::default()));
                st.current = Some(keys);
            }
            None => {
                if let Some(st) = self.key_filter.as_deref_mut() {
                    st.current = None;
                }
            }
        }
    }

    /// 该键在当前可编辑键集合内（未设置限制时恒 true）。
    pub fn key_editable(&self, key: u8) -> bool {
        self.key_filter
            .as_deref()
            .and_then(|s| s.current)
            .is_none_or(|ks| ks.contains(key))
    }

    /// 某矩形在某键上是否允许（矩形固化键集 ∩ 当前可编辑键集）。
    pub fn key_allowed(&self, rect_idx: usize, key: u8) -> bool {
        if let Some(st) = self.key_filter.as_deref() {
            if let Some(cur) = &st.current
                && !cur.contains(key)
            {
                return false;
            }
            if let Some(Some(fixed)) = st.rect_keys.get(rect_idx)
                && !fixed.contains(key)
            {
                return false;
            }
        }
        true
    }

    /// 矩形 `idx` 的生效键集合（用于 GPU 选区 uniform 的键域/音级掩码）。
    /// 返回 `None` 表示该矩形不限制键。
    pub fn rect_allowed_keys(&self, idx: usize) -> Option<KeySet> {
        let st = self.key_filter.as_deref()?;
        let fixed = st.rect_keys.get(idx).copied().flatten();
        match (fixed, st.current) {
            (Some(a), Some(b)) => Some(a.intersect(&b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    /// 选区是否存在键限制（当前可编辑键集或矩形固化键集）。
    pub fn has_key_restriction(&self) -> bool {
        self.key_filter
            .as_deref()
            .is_some_and(|s| s.current.is_some() || s.rect_keys.iter().any(|k| k.is_some()))
    }

    /// 是否处于成员态（框选物化后）。
    pub fn has_explicit_members(&self) -> bool {
        self.members.is_some()
    }

    /// 是否选中了任何对象（音符矩形/成员或区域对象）。
    pub fn has_any_object(&self) -> bool {
        !self.rects.is_empty() || !self.region_members.is_empty()
    }

    /// 显式选中的 MIRINAE 区域集合（RegionId 升序）。
    pub fn region_members(&self) -> &BTreeSet<RegionId> {
        &self.region_members
    }

    pub fn has_region_members(&self) -> bool {
        !self.region_members.is_empty()
    }

    pub fn region_members_contains(&self, id: RegionId) -> bool {
        self.region_members.contains(&id)
    }

    pub fn region_member_count(&self) -> usize {
        self.region_members.len()
    }

    /// 用给定 RegionId 集合替换显式区域选择。
    pub fn set_region_members(&mut self, ids: impl IntoIterator<Item = RegionId>) {
        self.region_members = ids.into_iter().collect();
    }

    pub fn add_region_members(&mut self, ids: impl IntoIterator<Item = RegionId>) {
        self.region_members.extend(ids);
    }

    pub fn remove_region_members(&mut self, ids: impl IntoIterator<Item = RegionId>) {
        for id in ids {
            self.region_members.remove(&id);
        }
    }

    pub fn toggle_region_member(&mut self, id: RegionId) {
        if !self.region_members.remove(&id) {
            self.region_members.insert(id);
        }
    }

    /// 清除区域对象选择（不影响音符选区）。
    pub fn clear_region_selection(&mut self) {
        self.region_members.clear();
    }

    /// 清除自动化锚点选择（“仅选择音符”用），不影响音符选区与筛选器。
    pub fn clear_automation_selection(&mut self) {
        // None 表示按框内的 tick 和轨道匹配，仍会命中 CC。明确记录空集，
        // 并把现有矩形标为已处理，后续追加框选时只采样新增矩形。
        self.set_automation_members([]);
    }

    /// 成员位图是否包含该 id（矩形态恒 false）。
    pub fn members_contains(&self, id: u32) -> bool {
        self.members.as_ref().is_some_and(|bits| bits.contains(id))
    }

    /// 显式成员数量（矩形态返回 `None`）。
    pub fn explicit_member_count(&self) -> Option<u64> {
        self.members.as_ref().map(NoteBitset::count)
    }

    /// 恰好单选一个显式成员时返回其 id（用于重叠候选命中优先）。
    pub fn single_explicit_member(&self) -> Option<u32> {
        self.members.as_ref().and_then(NoteBitset::single_id)
    }

    /// 把尚未物化的矩形（`rects[materialized_rects..]`）采样为显式成员
    /// （PR/AR 框选提交时调用）。
    ///
    /// 只按空间采样（`start_tick` 起点 ∈ 范围 + key + track），不应用属性
    /// 筛选——`filter` 保持动态谓词，由 [`Selection::accepts_note`] 叠加。
    /// 之前处于矩形态的选择（全选等）会在首次加选时一并物化。
    pub fn materialize_pending(&mut self, source: &dyn NoteSource) {
        if self.materialized_rects >= self.rects.len() {
            return;
        }
        let pending_from = self.materialized_rects;
        // 新选区最常见的状态是 members=None：用 builder 一次分配、O(1) 置位、
        // 最后只取一次版本号。已有成员时只能逐位合并（新增 rect 通常很少）。
        let allowed: Vec<Option<KeySet>> = (pending_from..self.rects.len())
            .map(|idx| self.rect_allowed_keys(idx))
            .collect();
        let mut builder = self
            .members
            .is_none()
            .then(yinhe_types::NoteBitsetBuilder::new);
        let mut existing = self.members.as_mut();
        for (pending_i, idx) in (pending_from..self.rects.len()).enumerate() {
            let (tick_start, tick_end, key_lo, key_hi, track_lo, track_hi) = self.rects[idx];
            for key in key_lo..=key_hi {
                if allowed[pending_i].is_some_and(|ks| !ks.contains(key)) {
                    continue;
                }
                for n in source.key_notes_in_range(key, tick_start, tick_end) {
                    // `key_notes_in_range` 左边界按 max_note_len 保守外扩，需精确过滤。
                    if n.start_tick < tick_start || n.start_tick >= tick_end {
                        continue;
                    }
                    if n.track < track_lo || n.track > track_hi {
                        continue;
                    }
                    if n.id == 0 {
                        continue; // 发号器哨兵（未分配），不进位图
                    }
                    if let Some(builder) = builder.as_mut() {
                        builder.insert(n.id);
                    } else if let Some(bits) = existing.as_mut() {
                        bits.insert(n.id);
                    }
                }
            }
        }
        if let Some(builder) = builder {
            self.members = Some(builder.build());
        }
        self.materialized_rects = self.rects.len();
    }

    /// 音符编辑提交后，保证仍属于显式选区的音符落在至少一个扫描矩形内。
    ///
    /// 选区矩形既用于显示也用于按空间扫描候选音符；单音符移动/拉伸若只改
    /// 模型不改选区范围，会出现「成员仍在、批量查询却找不到」的失同步。
    /// 单选成员时矩形直接跟随新范围；多成员时仅在未覆盖时补一个紧致矩形，
    /// 避免把旧矩形扩成跨越大段空白的大框。
    pub fn follow_member_note(&mut self, note: &Note, key: u8) -> bool {
        if !self.members_contains(note.id) {
            return false;
        }
        let end = note.end_tick.max(note.start_tick.saturating_add(1));
        let covered = self.rects.iter().any(|&(ts, te, kl, kh, tl, th)| {
            note.track >= tl
                && note.track <= th
                && key >= kl
                && key <= kh
                && note.start_tick >= ts
                && note.start_tick < te
        });
        // 成员被单音符编辑移动后，附加扫描范围跟随（包含新位置；为空时
        // 由矩形覆盖，不在这里扩张）。
        if let Some((ts, te, kl, kh, tl, th)) = self.member_scan_rect {
            self.member_scan_rect = Some((
                ts.min(note.start_tick),
                te.max(note.start_tick.saturating_add(1)),
                kl.min(key),
                kh.max(key),
                tl.min(note.track),
                th.max(note.track),
            ));
        }
        if covered && self.explicit_member_count() != Some(1) {
            return false;
        }
        if self.explicit_member_count() == Some(1) {
            self.rects.clear();
            if let Some(st) = self.key_filter.as_deref_mut() {
                st.rect_keys.clear();
            }
            self.rects
                .push((note.start_tick, end, key, key, note.track, note.track));
            if let Some(st) = self.key_filter.as_deref_mut() {
                while st.rect_keys.len() < self.rects.len() {
                    st.rect_keys.push(None);
                }
            }
            self.materialized_rects = self.rects.len();
        } else {
            self.rects
                .push((note.start_tick, end, key, key, note.track, note.track));
            if let Some(st) = self.key_filter.as_deref_mut() {
                while st.rect_keys.len() < self.rects.len() {
                    st.rect_keys.push(None);
                }
            }
            self.materialized_rects = self.rects.len();
        }
        true
    }

    /// 用批量构建的成员位图替换当前成员集（移动/复制/拉伸提交后让选区
    /// 精确跟随「实际被操作音符」，不吸收落点路人）。
    ///
    /// `member_scan_rect` 保留：调用方通常已把它随选区一起偏移，副本/移动
    /// 后的新成员仍在同一相对扫描范围内。
    pub fn set_members_bitset(&mut self, bits: NoteBitset) {
        self.members = Some(bits);
        // 现有 rects 视作已物化（成员由调用方精确给出）。
        self.materialized_rects = self.rects.len();
    }

    /// 当前显式成员的附加扫描范围（仅成员态有效；不参与显示/镜像轴）。
    pub fn member_scan_rect(&self) -> Option<(u32, u32, u8, u8, u16, u16)> {
        if self.members.is_some() {
            self.member_scan_rect
        } else {
            None
        }
    }

    /// 替换显式成员附加扫描范围（不累加；传 None 清除）。
    pub fn set_member_scan_rect(&mut self, rect: Option<(u32, u32, u8, u8, u16, u16)>) {
        self.member_scan_rect = rect.filter(|_| self.members.is_some());
    }

    fn contains_member_scan(&self, track: u16, start_tick: u32, key: u8) -> bool {
        self.member_scan_rect()
            .is_some_and(|(ts, te, kl, kh, tl, th)| {
                track >= tl
                    && track <= th
                    && key >= kl
                    && key <= kh
                    && start_tick >= ts
                    && start_tick < te
            })
    }

    /// 向当前显式成员集追加 id（对象转换/栅格化后保留原有成员并加入新成员）。
    ///
    /// 调用方在矩形态有选中对象时应先 `materialize_pending(source)`，避免
    /// 直接覆盖掉矩形选区内的已有成员。
    pub fn add_members(&mut self, ids: impl IntoIterator<Item = u32>) {
        if let Some(bits) = self.members.as_mut() {
            for id in ids {
                bits.insert(id);
            }
            self.materialized_rects = self.rects.len();
            return;
        }
        let mut builder = yinhe_types::NoteBitsetBuilder::new();
        for id in ids {
            builder.insert(id);
        }
        self.members = Some(builder.build());
        self.materialized_rects = self.rects.len();
    }

    /// 仅追加一个扫描矩形，不改变成员语义（成员态仍按位图精确命中）。
    pub fn add_scan_rect(&mut self, rect: (u32, u32, u8, u8, u16, u16)) {
        self.rects.push(rect);
        if let Some(st) = self.key_filter.as_deref_mut() {
            while st.rect_keys.len() < self.rects.len() {
                st.rect_keys.push(None);
            }
        }
        if self.members.is_some() {
            self.materialized_rects = self.rects.len();
        }
    }

    /// 把已构建的成员位图并入当前显式成员集（成员态或空选区可用）。
    ///
    /// `bits` 为空时不改变当前形态，避免把矩形态选区意外转成显式成员集；
    /// 已有成员位图时逐 id 合并，不复制现有页。
    pub fn add_members_bitset(&mut self, bits: NoteBitset) {
        if bits.is_empty() {
            return;
        }
        match self.members.as_mut() {
            Some(existing) => bits.for_each_id(|id| {
                existing.insert(id);
            }),
            None => self.members = Some(bits),
        }
        self.materialized_rects = self.rects.len();
    }

    /// 从显式成员集移除给定位图覆盖的成员，返回是否实际移除。
    ///
    /// 矩形态（无显式成员）不猜测成员身份，直接返回 false；调用方需要先
    /// 按当前矩形物化再减选。保留矩形扫描范围，移除后为空由调用方收敛。
    pub fn remove_members_bitset(&mut self, bits: &NoteBitset) -> bool {
        let Some(existing) = self.members.as_mut() else {
            return false;
        };
        let mut removed = false;
        bits.for_each_id(|id| {
            removed |= existing.remove(id);
        });
        if removed {
            self.materialized_rects = self.rects.len();
        }
        removed
    }

    /// 用给定 id 重建显式成员集（复制/粘贴后让选区跟随新音符）。
    pub fn set_members(&mut self, ids: impl IntoIterator<Item = u32>) {
        let mut builder = yinhe_types::NoteBitsetBuilder::new();
        for id in ids {
            builder.insert(id);
        }
        self.members = Some(builder.build());
        self.member_scan_rect = None;
        // 现有 rects 视作已物化（成员由调用方精确给出）。
        self.materialized_rects = self.rects.len();
    }

    /// 操作式撤销回放专用：锁定精确成员位图并清空动态属性筛选/键限制。
    ///
    /// 操作可能改变音符属性（例如拉伸后 gate 不再满足原 gate 筛选）或音高，
    /// 历史回放不能再叠加用户当时的动态筛选，否则会找不到刚操作过的成员；
    /// 只按成员 id 与调用方维护的几何搜索范围命中。
    pub fn set_history_members(&mut self, bits: NoteBitset) {
        self.members = Some(bits);
        self.clear_dynamic_filters();
        self.materialized_rects = self.rects.len();
    }

    /// 清空动态属性筛选与键限制，不清成员位图。
    ///
    /// 供操作式撤销在复用现有成员位图时同步去掉当时的动态筛选。
    pub fn clear_dynamic_filters(&mut self) {
        self.filter = SelectionFilter::default();
        self.key_filter = None;
    }

    /// 丢弃显式成员集，退回矩形态。供"纯几何查询"使用（目标位置重叠
    /// 检测等内部场景），不是用户可见的选择操作。
    pub fn drop_members(&mut self) {
        self.members = None;
        self.member_scan_rect = None;
        self.materialized_rects = 0;
        self.automation_members = None;
        self.materialized_automation_rects = 0;
        self.region_members.clear();
    }

    /// 是否处于自动化成员态（AR 框选物化后）。
    pub fn has_explicit_automation_members(&self) -> bool {
        self.automation_members.is_some()
    }

    /// 自动化成员数量（矩形态返回 `None`）。
    pub fn automation_member_count(&self) -> Option<u64> {
        self.automation_members.as_ref().map(NoteBitset::count)
    }

    /// 把尚未物化的矩形采样为自动化事件成员（AR 框选提交时调用）。
    ///
    /// 覆盖 `rects[materialized_automation_rects..]` 的 tick × track 范围内的
    /// 全部 lane 事件（不含 `conductor.tempo`，与 AR 搬运范围一致）。
    /// 只按空间采样，属性筛选保持动态谓词。
    pub fn materialize_automation_pending(&mut self, tracks: &[Arc<crate::TrackData>]) {
        if self.materialized_automation_rects >= self.rects.len() {
            return;
        }
        let Some(last_track) = tracks.len().checked_sub(1) else {
            return;
        };
        let pending: Vec<(u32, u32, u8, u8, u16, u16)> =
            self.rects[self.materialized_automation_rects..].to_vec();
        let mut builder = self
            .automation_members
            .is_none()
            .then(yinhe_types::NoteBitsetBuilder::new);
        let mut existing = self.automation_members.as_mut();
        for (tick_start, tick_end, _, _, track_lo, track_hi) in pending {
            let hi = (track_hi as usize).min(last_track);
            for track_idx in track_lo as usize..=hi {
                let Some(track) = tracks.get(track_idx) else {
                    continue;
                };
                for lane in &track.automation_lanes {
                    for evt in lane.events_in_range(tick_start, tick_end) {
                        if evt.id == 0 {
                            continue;
                        }
                        if let Some(builder) = builder.as_mut() {
                            builder.insert(evt.id);
                        } else if let Some(bits) = existing.as_mut() {
                            bits.insert(evt.id);
                        }
                    }
                }
            }
        }
        if let Some(builder) = builder {
            self.automation_members = Some(builder.build());
        }
        self.materialized_automation_rects = self.rects.len();
    }

    /// 自动化事件是否被选中：成员态查位图，矩形态按 rect 的 tick/track
    /// 范围判定；两种情况都叠加属性筛选。
    pub fn accepts_automation_event(
        &self,
        track: u16,
        target: &AutomationTarget,
        ev: &AutomationEvent,
    ) -> bool {
        let hit = match &self.automation_members {
            Some(bits) => bits.contains(ev.id),
            None => self.rects.iter().any(|&(ts, te, _, _, tl, th)| {
                track >= tl && track <= th && ev.tick >= ts && ev.tick < te
            }),
        };
        hit && self.filter.accepts_automation(target, ev.value)
    }

    /// 用给定 id 重建自动化成员集（复制后让选择跟随副本）。
    pub fn set_automation_members(&mut self, ids: impl IntoIterator<Item = u32>) {
        let mut builder = yinhe_types::NoteBitsetBuilder::new();
        for id in ids {
            builder.insert(id);
        }
        self.automation_members = Some(builder.build());
        self.materialized_automation_rects = self.rects.len();
    }

    /// 异步物化回填前校验：当前选区仍与排程时的输入完全一致。
    ///
    /// 除矩形和筛选外，还必须确认没有新出现显式成员、可编辑键限制或
    /// 自动化选区变化，且尚未物化的矩形范围未变；否则旧结果必须丢弃。
    pub fn materialization_input_unchanged(&self, snapshot: &Selection) -> bool {
        self.rects == snapshot.rects
            && self.filter == snapshot.filter
            && self.members.is_none()
            && snapshot.members.is_none()
            && self.materialized_rects == snapshot.materialized_rects
            && self.key_filter == snapshot.key_filter
            && self.materialized_automation_rects == snapshot.materialized_automation_rects
            && match (&self.automation_members, &snapshot.automation_members) {
                (None, None) => true,
                (Some(a), Some(b)) => a.state_hash() == b.state_hash(),
                _ => false,
            }
    }

    /// 渲染缓存用的选择状态指纹：矩形 + 音符属性边界 + 成员位图。
    /// 只包含影响音符判定的字段（automation 筛选不影响音符渲染）。
    pub fn state_hash(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.rects.hash(&mut h);
        if let Some(st) = self.key_filter.as_deref() {
            st.current.hash(&mut h);
            st.rect_keys.hash(&mut h);
        }
        self.filter.key.hash(&mut h);
        self.filter.track.hash(&mut h);
        self.filter.velocity.hash(&mut h);
        self.filter.gate.hash(&mut h);
        self.filter.invert.hash(&mut h);
        self.materialized_rects.hash(&mut h);
        self.members
            .as_ref()
            .map(NoteBitset::state_hash)
            .hash(&mut h);
        self.member_scan_rect.hash(&mut h);
        self.region_members.hash(&mut h);
        h.finish()
    }

    /// Add a rect with full (tick, key, track) range.
    /// Defaults track_lo=0, track_hi=65535 (match all tracks).
    pub fn add_rect(&mut self, tick_start: u32, tick_end: u32, key_lo: u8, key_hi: u8) {
        self.add_rect_track(tick_start, tick_end, key_lo, key_hi, 0, u16::MAX);
    }

    /// Add a rect with explicit track range.
    pub fn add_rect_track(
        &mut self,
        tick_start: u32,
        tick_end: u32,
        key_lo: u8,
        key_hi: u8,
        track_lo: u16,
        track_hi: u16,
    ) {
        self.add_rect_track_keys(
            tick_start, tick_end, key_lo, key_hi, track_lo, track_hi, None,
        );
    }

    /// 追加矩形，并固化当次框选的可编辑键集合。
    #[allow(clippy::too_many_arguments)]
    pub fn add_rect_track_keys(
        &mut self,
        tick_start: u32,
        tick_end: u32,
        key_lo: u8,
        key_hi: u8,
        track_lo: u16,
        track_hi: u16,
        keys: Option<KeySet>,
    ) {
        if tick_end > tick_start {
            if keys.is_some() {
                let st = self
                    .key_filter
                    .get_or_insert_with(|| Box::new(KeyFilterState::default()));
                while st.rect_keys.len() < self.rects.len() {
                    st.rect_keys.push(None);
                }
                st.rect_keys.push(keys);
            } else if let Some(st) = self.key_filter.as_deref_mut() {
                while st.rect_keys.len() < self.rects.len() {
                    st.rect_keys.push(None);
                }
                st.rect_keys.push(None);
            }
            self.rects
                .push((tick_start, tick_end, key_lo, key_hi, track_lo, track_hi));
        }
    }

    /// Check if a specific note is selected **by space only** (filter ignored).
    ///
    /// 纯矩形判定（成员态也走矩形）——选框绘制/hit-test/Android 等几何
    /// 场景专用。编辑路径请用 [`Selection::accepts_note`]，它优先成员位图。
    pub fn contains(&self, track: u16, start_tick: u32, key: u8) -> bool {
        self.rects
            .iter()
            .enumerate()
            .any(|(i, &(ts, te, kl, kh, tl, th))| {
                track >= tl
                    && track <= th
                    && key >= kl
                    && key <= kh
                    && start_tick >= ts
                    && start_tick < te
                    && self
                        .key_filter
                        .as_deref()
                        .and_then(|st| st.rect_keys.get(i).copied().flatten())
                        .is_none_or(|ks| ks.contains(key))
            })
    }

    /// 按 key 合并各 rect 的 tick 区间（升序、并集），供流式遍历去重。
    ///
    /// 按 rect 循环的遍历（`for_each_selected` 等）在**重叠选框**下会把同一
    /// 音符回调多次（重复复制/重复移动）。遍历前先取每 key 的不重叠扫描区间，
    /// 命中判定仍由 [`Selection::accepts_note`] 负责（track/成员/筛选精确判定）。
    pub fn merged_tick_ranges_by_key(&self) -> [Vec<(u32, u32)>; yinhe_types::KEY_COUNT] {
        let mut by_key: [Vec<(u32, u32)>; yinhe_types::KEY_COUNT] =
            std::array::from_fn(|_| Vec::new());
        for (idx, &(ts, te, kl, kh, _, _)) in self.rects.iter().enumerate() {
            for key in kl..=kh {
                if self.key_allowed(idx, key) {
                    by_key[key as usize].push((ts, te));
                }
            }
        }
        // 显式成员的附加扫描范围（翻转后成员落到选框外）。
        if let Some((ts, te, kl, kh, _, _)) = self.member_scan_rect() {
            for key in kl..=kh {
                by_key[key as usize].push((ts, te));
            }
        }
        for ranges in &mut by_key {
            if ranges.len() <= 1 {
                continue;
            }
            ranges.sort_unstable();
            let mut merged: Vec<(u32, u32)> = Vec::with_capacity(ranges.len());
            for &(lo, hi) in ranges.iter() {
                match merged.last_mut() {
                    Some(last) if lo <= last.1 => last.1 = last.1.max(hi),
                    _ => merged.push((lo, hi)),
                }
            }
            *ranges = merged;
        }
        by_key
    }

    /// Full note acceptance: 成员态查位图，矩形态查矩形；再叠加属性筛选。
    pub fn accepts_note(&self, note: &Note, key: u8) -> bool {
        if !self.key_editable(key) {
            return false;
        }
        let hit = match &self.members {
            Some(bits) => bits.contains(note.id),
            None => self.contains(note.track, note.start_tick, key),
        };
        if !self.filter.has_note_bounds() {
            return hit;
        }
        hit && self.filter.accepts_note(note, key)
    }

    /// 矩形式扫描资格：起点命中任一扫描矩形，且通过成员/筛选判定。
    ///
    /// 与 [`Selection::accepts_note`] 的区别：成员态下仍要求音符落在某个
    /// 扫描矩形内（物化成员理应位于矩形内；越界成员不参与按矩形遍历的
    /// 批量字段编辑）。批量操作按矩形扫描时统一用这个判定，替代各处手写
    /// 的 `rects.iter().any(...) && accepts_note(...)`。
    pub fn accepts_in_rects(&self, note: &Note, key: u8) -> bool {
        (self.contains(note.track, note.start_tick, key)
            || self.contains_member_scan(note.track, note.start_tick, key))
            && self.accepts_note(note, key)
    }
    /// 是否设置了任何筛选边界。
    pub fn has_filter(&self) -> bool {
        !self.filter.is_empty()
    }

    /// Number of rects (for undo snapshot size estimation).
    pub fn len(&self) -> usize {
        self.rects.len()
    }

    /// Offset all rects by (delta_ticks, delta_keys).
    /// Clamps key to [0, MAX_KEY], tick to >= 0. Track range unchanged.
    /// Attribute filter touched by neither ticks nor keys.
    pub fn offset(&mut self, delta_ticks: i64, delta_keys: i32) {
        self.offset_pitch(delta_ticks, &PitchShift::Semitones(delta_keys));
    }

    /// 按音高变换平移所有矩形（半音或按音阶行）。
    pub fn offset_pitch(&mut self, delta_ticks: i64, pitch: &PitchShift) {
        for rect in &mut self.rects {
            let (ts, te, kl, kh, tl, th) = *rect;
            let new_ts = (ts as i64 + delta_ticks).max(0) as u32;
            let new_te = (te as i64 + delta_ticks).max(0) as u32;
            let (new_kl, new_kh) = pitch.offset_key_range(kl, kh);
            if new_te > new_ts {
                *rect = (new_ts, new_te, new_kl, new_kh, tl, th);
            }
        }
        if let Some((ts, te, kl, kh, tl, th)) = self.member_scan_rect {
            let new_ts = (ts as i64 + delta_ticks).max(0) as u32;
            let new_te = (te as i64 + delta_ticks).max(0) as u32;
            let (new_kl, new_kh) = pitch.offset_key_range(kl, kh);
            self.member_scan_rect = if new_te > new_ts {
                Some((new_ts, new_te, new_kl, new_kh, tl, th))
            } else {
                None
            };
        }
    }

    /// Offset only the tick range of all rects (used by AR arrange drag).
    pub fn offset_ticks(&mut self, delta_ticks: i64) {
        for rect in &mut self.rects {
            let (ts, te, kl, kh, tl, th) = *rect;
            let new_ts = (ts as i64 + delta_ticks).max(0) as u32;
            let new_te = (te as i64 + delta_ticks).max(0) as u32;
            if new_te > new_ts {
                *rect = (new_ts, new_te, kl, kh, tl, th);
            }
        }
        if let Some((ts, te, kl, kh, tl, th)) = self.member_scan_rect {
            let new_ts = (ts as i64 + delta_ticks).max(0) as u32;
            let new_te = (te as i64 + delta_ticks).max(0) as u32;
            self.member_scan_rect = if new_te > new_ts {
                Some((new_ts, new_te, kl, kh, tl, th))
            } else {
                None
            };
        }
    }

    /// Offset only the track range of all rects (used by AR arrange drag).
    pub fn offset_tracks(&mut self, delta_tracks: i32) {
        for rect in &mut self.rects {
            let (ts, te, kl, kh, tl, th) = *rect;
            let new_tl = (tl as i32 + delta_tracks).max(0) as u16;
            let new_th = (th as i32 + delta_tracks).max(0) as u16;
            *rect = (ts, te, kl, kh, new_tl, new_th);
        }
        if let Some((ts, te, kl, kh, tl, th)) = self.member_scan_rect {
            let new_tl = (tl as i32 + delta_tracks).max(0) as u16;
            let new_th = (th as i32 + delta_tracks).max(0) as u16;
            self.member_scan_rect = Some((ts, te, kl, kh, new_tl, new_th));
        }
    }

    /// 目标重叠检测用的「落点选区」：矩形按 `(delta_ticks, delta_keys,
    /// delta_tracks)` 平移（tick 下限 0；key clamp `[0, MAX_KEY]`；track
    /// clamp `[0, track_max]`），并丢弃成员位图（落点检测只看几何范围）。
    ///
    /// `track_max = i32::MAX` 表示 track 不参与平移（`delta_tracks = 0` 时
    /// 恒等）。返回新选区，不改动自身。
    pub fn dest_overlap_selection(
        &self,
        delta_ticks: i64,
        delta_keys: i32,
        delta_tracks: i32,
        track_max: i32,
    ) -> Selection {
        self.dest_overlap_selection_pitch(
            delta_ticks,
            &PitchShift::Semitones(delta_keys),
            delta_tracks,
            track_max,
        )
    }

    /// 按音高变换平移后的落点选区（成员位图丢弃，仅几何范围）。
    pub fn dest_overlap_selection_pitch(
        &self,
        delta_ticks: i64,
        pitch: &PitchShift,
        delta_tracks: i32,
        track_max: i32,
    ) -> Selection {
        let mut dest = self.clone();
        for r in &mut dest.rects {
            r.0 = (r.0 as i64 + delta_ticks).max(0) as u32;
            r.1 = (r.1 as i64 + delta_ticks).max(0) as u32;
            let (kl, kh) = pitch.offset_key_range(r.2, r.3);
            r.2 = kl;
            r.3 = kh;
            r.4 = (r.4 as i32 + delta_tracks).clamp(0, track_max) as u16;
            r.5 = (r.5 as i32 + delta_tracks).clamp(0, track_max) as u16;
        }
        dest.drop_members();
        dest
    }

    /// Remove rects matching the given PR selection-box rects
    /// `(tick_start, tick_end, key_lo, key_hi)`. Used by cross-view selection
    /// exclusivity (PR/AR/AM 三视图选框互斥).
    ///
    /// 摘除任何 rect 都会整体丢弃成员位图（被摘 rect 对应的成员无法精确
    /// 识别），退回矩形态——保守但不会错删。
    pub fn remove_rects(&mut self, rects: &[(u32, u32, u8, u8)]) {
        let before = self.rects.len();
        self.rects.retain(|r| {
            !rects
                .iter()
                .any(|q| q.0 == r.0 && q.1 == r.1 && q.2 == r.2 && q.3 == r.3)
        });
        if self.rects.len() != before {
            self.key_filter = None;
            self.members = None;
            self.member_scan_rect = None;
            self.materialized_rects = 0;
            self.automation_members = None;
            self.materialized_automation_rects = 0;
        }
    }

    /// Remove rects matching the given AR selection-box rects
    /// `(tick_start, tick_end, track_lo, track_hi)`.
    ///
    /// AR 的 rect 在 Selection 中总是 key 全范围 (kl=0, kh=MAX_KEY)，据此匹配避免误伤 PR 的 rect。
    pub fn remove_rects_track(&mut self, rects: &[(u32, u32, u16, u16)]) {
        let before = self.rects.len();
        self.rects.retain(|r| {
            !(r.2 == 0
                && r.3 == MAX_KEY
                && rects
                    .iter()
                    .any(|q| q.0 == r.0 && q.1 == r.1 && q.2 == r.4 && q.3 == r.5))
        });
        if self.rects.len() != before {
            self.key_filter = None;
            self.members = None;
            self.member_scan_rect = None;
            self.materialized_rects = 0;
            self.automation_members = None;
            self.materialized_automation_rects = 0;
        }
    }
}

/// 选区本身就能回答「这个音符是否要隐藏」：拖动预览无需再物化一份
/// `HiddenNotes`。矩形态走 rect 判定，成员态走位图。
impl HiddenFilter for Selection {
    fn is_hidden(&self, note: &Note, key: u8) -> bool {
        self.accepts_note(note, key)
    }

    fn hidden_count(&self) -> u64 {
        self.explicit_member_count().unwrap_or(0)
    }

    fn hidden_hash(&self) -> u64 {
        self.state_hash()
    }

    fn key_mask(&self) -> [u64; yinhe_types::KEY_COUNT.div_ceil(64)] {
        // 选区矩形可能覆盖任意 key；保守返回全量，安全回退整键重建。
        [u64::MAX; yinhe_types::KEY_COUNT.div_ceil(64)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(start: u32, end: u32, velocity: u8, track: u16) -> Note {
        Note {
            id: 0,
            start_tick: start,
            end_tick: end,
            velocity,
            track,
        }
    }

    fn note_id(id: u32, start: u32, end: u32, velocity: u8, track: u16) -> Note {
        Note {
            id,
            start_tick: start,
            end_tick: end,
            velocity,
            track,
        }
    }

    /// 测试用音符源：按 key 分桶。
    struct MockSource {
        buckets: Vec<yinhe_types::NoteBucket>,
    }

    impl MockSource {
        fn new(notes: &[(u8, Note)]) -> Self {
            let mut by_key: Vec<Vec<Note>> = vec![Vec::new(); yinhe_types::KEY_COUNT];
            for (key, n) in notes {
                by_key[*key as usize].push(*n);
            }
            Self {
                buckets: by_key
                    .into_iter()
                    .map(yinhe_types::NoteBucket::from_sorted)
                    .collect(),
            }
        }
    }

    impl yinhe_types::NoteSource for MockSource {
        fn key_notes(&self, key: u8) -> &yinhe_types::NoteBucket {
            &self.buckets[key as usize]
        }
        fn duration(&self) -> f64 {
            0.0
        }
    }

    /// 核心回归：框选物化后，选区平移到落点不会把落点处未被选中的音符
    /// 拉进选区（修复"拖动两次拐卖路人"）。
    #[test]
    fn materialized_members_stay_stable_across_move() {
        let n1 = note_id(1, 0, 100, 100, 0);
        let n2 = note_id(2, 300, 400, 100, 0);
        let source = MockSource::new(&[(60, n1), (60, n2)]);

        let mut sel = Selection::default();
        sel.add_rect(0, 100, 60, 60);
        sel.materialize_pending(&source);
        assert!(sel.has_explicit_members());
        assert_eq!(sel.explicit_member_count(), Some(1));
        assert!(sel.accepts_note(&n1, 60));
        assert!(!sel.accepts_note(&n2, 60));

        // 模拟移动提交：选区矩形平移到落点（+300），n1 也移动到 300..400。
        sel.offset(300, 0);
        let moved_n1 = note_id(1, 300, 400, 100, 0);
        assert!(sel.accepts_note(&moved_n1, 60), "移动后的成员仍被选中");
        assert!(!sel.accepts_note(&n2, 60), "落点处的路人音符不得被选中");
    }

    /// 操作式历史身份：锁定成员并清空动态 gate 筛选/键限制，属性变化后仍命中。
    #[test]
    fn history_members_ignore_dynamic_filters() {
        let mut sel = Selection::default();
        sel.add_rect(100, 201, 60, 60);
        sel.filter.gate = Some((100, 100));
        sel.set_editable_keys(Some(yinhe_types::KeySet::EMPTY));
        let mut builder = yinhe_types::NoteBitsetBuilder::new();
        builder.insert(1);
        sel.set_history_members(builder.build());

        let resized = note_id(1, 100, 220, 100, 0); // gate 120 != 旧筛选 100
        assert!(
            sel.accepts_note(&resized, 60),
            "历史回放不能重新叠加用户当时的动态筛选/键限制"
        );
        assert!(sel.has_explicit_members());
    }

    /// 物化只采样矩形内按起点判定的音符：长音符起点在范围外不入选，
    /// track 范围外的音符不入选。
    #[test]
    fn materialize_pending_respects_tick_and_track_bounds() {
        let long = note_id(1, 0, 500, 100, 0); // 起点在查询范围 [200,300) 之前
        let inside = note_id(2, 250, 260, 100, 0);
        let other_track = note_id(3, 250, 260, 100, 5);
        let source = MockSource::new(&[(60, long), (60, inside), (60, other_track)]);

        let mut sel = Selection::default();
        sel.add_rect_track(200, 300, 60, 60, 0, 0);
        sel.materialize_pending(&source);

        assert!(!sel.accepts_note(&long, 60), "起点在范围外不入选");
        assert!(sel.accepts_note(&inside, 60));
        assert!(!sel.accepts_note(&other_track, 60), "track 范围外不入选");
        assert_eq!(sel.explicit_member_count(), Some(1));
    }

    /// filter 仍是动态谓词：物化后改筛选只收窄/翻转，不改变成员位图。
    #[test]
    fn filter_stays_dynamic_on_top_of_members() {
        let loud = note_id(1, 0, 100, 100, 0);
        let quiet = note_id(2, 10, 100, 30, 0);
        let source = MockSource::new(&[(60, loud), (60, quiet)]);

        let mut sel = Selection::default();
        sel.add_rect(0, 200, 60, 60);
        sel.materialize_pending(&source);
        assert_eq!(sel.explicit_member_count(), Some(2));

        sel.filter.velocity = Some((90, 127));
        assert!(sel.accepts_note(&loud, 60));
        assert!(!sel.accepts_note(&quiet, 60));
        assert_eq!(
            sel.explicit_member_count(),
            Some(2),
            "筛选不物化、不收缩成员位图"
        );
    }

    #[test]
    fn selection_can_be_used_as_hidden_filter() {
        let mut sel = Selection::default();
        sel.add_rect(0, 100, 60, 60);
        let inside = note_id(1, 0, 50, 100, 0);
        let outside = note_id(2, 200, 250, 100, 0);
        assert!(HiddenFilter::is_hidden(&sel, &inside, 60));
        assert!(!HiddenFilter::is_hidden(&sel, &outside, 60));
        assert_eq!(HiddenFilter::hidden_hash(&sel), sel.state_hash());
    }

    /// 矩形态（未物化）的判定语义与旧版一致。
    #[test]
    fn rect_mode_unchanged_without_members() {
        let mut sel = Selection::default();
        sel.add_rect(100, 200, 60, 60);
        assert!(sel.accepts_note(&note_id(9, 150, 160, 100, 0), 60));
        assert!(!sel.accepts_note(&note_id(9, 250, 260, 100, 0), 60));
    }

    /// 摘除矩形时成员位图整体失效（保守降级，避免残留过期成员）。
    #[test]
    fn remove_rects_drops_members() {
        let n = note_id(1, 0, 100, 100, 0);
        let source = MockSource::new(&[(60, n)]);
        let mut sel = Selection::default();
        sel.add_rect(0, 100, 60, 60);
        sel.materialize_pending(&source);
        assert!(sel.has_explicit_members());

        sel.remove_rects(&[(0, 100, 60, 60)]);
        assert!(!sel.has_explicit_members());
        assert!(sel.rects.is_empty());
    }

    /// set_members 用新 id 重建成员（复制/粘贴后跟随副本）。
    #[test]
    fn set_members_rebuilds_member_set() {
        let mut sel = Selection::default();
        sel.add_rect(0, 100, 60, 60);
        sel.set_members([10, 20, 20, 0]);
        assert_eq!(sel.explicit_member_count(), Some(2), "重复与哨兵 0 不计入");
        assert!(sel.accepts_note(&note_id(10, 0, 50, 100, 0), 60));
        assert!(
            sel.accepts_note(&note_id(20, 999, 1050, 100, 0), 60),
            "成员态不受矩形限制"
        );
        assert!(!sel.accepts_note(&note_id(30, 0, 50, 100, 0), 60));
    }

    /// 全选（矩形态）后 shift 加选：物化必须覆盖旧矩形，否则旧选择失效。
    #[test]
    fn materialize_pending_covers_previous_rects() {
        let a = note_id(1, 0, 100, 100, 0);
        let b = note_id(2, 500, 600, 100, 0);
        let source = MockSource::new(&[(60, a), (60, b)]);
        let mut sel = Selection::default();
        sel.add_rect(0, u32::MAX, 0, MAX_KEY); // 全选（矩形态，未物化）
        sel.add_rect(500, 600, 60, 60); // shift 加选
        sel.materialize_pending(&source);
        assert_eq!(
            sel.explicit_member_count(),
            Some(2),
            "全选与加选矩形都要物化"
        );
        assert!(sel.accepts_note(&a, 60), "全选范围内的旧音符不得丢失");
        assert!(sel.accepts_note(&b, 60));
    }

    /// 重叠 rect 的区间并集：同一 key 的重叠区间合并、独立区间保留。
    #[test]
    fn merged_tick_ranges_dedups_overlaps() {
        let mut sel = Selection::default();
        sel.add_rect(50, 150, 60, 60);
        sel.add_rect(100, 200, 60, 60); // 与第一个重叠 → 并成 (50, 200)
        sel.add_rect(300, 400, 60, 60); // 独立区间
        sel.add_rect(0, 10, 64, 64);
        let merged = sel.merged_tick_ranges_by_key();
        assert_eq!(merged[60], vec![(50, 200), (300, 400)]);
        assert_eq!(merged[64], vec![(0, 10)]);
        assert!(merged[0].is_empty(), "未覆盖的 key 无区间");
    }

    /// 渲染缓存指纹：矩形/成员/筛选变化都会改变。
    #[test]
    fn state_hash_tracks_selection_changes() {
        let n = note_id(1, 0, 100, 100, 0);
        let source = MockSource::new(&[(60, n)]);
        let mut sel = Selection::default();
        let h_empty = sel.state_hash();
        sel.add_rect(0, 100, 60, 60);
        let h_rect = sel.state_hash();
        assert_ne!(h_empty, h_rect);
        sel.materialize_pending(&source);
        let h_members = sel.state_hash();
        assert_ne!(h_rect, h_members, "物化成员后指纹变化");
        sel.filter.velocity = Some((10, 20));
        assert_ne!(h_members, sel.state_hash(), "筛选变化后指纹变化");
    }

    #[test]
    fn remove_rects_only_matches_exact_pr_rects() {
        let mut sel = Selection::default();
        // 两个 PR 矩形（key 局部范围）+ 一个 AR 矩形（key 全范围）
        sel.add_rect(0, 100, 60, 70); // PR
        sel.add_rect(200, 300, 40, 50); // PR
        sel.add_rect_track(0, 100, 0, MAX_KEY, 3, 5); // AR

        sel.remove_rects(&[(0, 100, 60, 70)]);

        // 只删掉第一个 PR 矩形，其余保留（用不重叠的 tick/key 验证）
        assert_eq!(sel.rects.len(), 2);
        assert!(!sel.contains(0, 50, 65));
        assert!(sel.contains(0, 250, 45));
        assert!(sel.contains(3, 50, 65));
    }

    #[test]
    fn remove_rects_track_removes_ar_rects_not_pr() {
        let mut sel = Selection::default();
        sel.add_rect(0, 100, 60, 70); // PR：key 局部范围，必须保留
        sel.add_rect_track(0, 100, 0, MAX_KEY, 3, 5); // AR：命中 track 3..=5
        sel.add_rect_track(0, 100, 0, MAX_KEY, 7, 9); // AR：不命中 track，保留

        sel.remove_rects_track(&[(0, 100, 3, 5)]);

        assert_eq!(sel.rects.len(), 2);
        assert!(sel.contains(0, 50, 65)); // PR 矩形不受影响
        assert!(!sel.contains(3, 50, 80)); // 命中的 AR 矩形被删除（key 80 避开 PR 矩形范围）
        assert!(sel.contains(7, 50, 80)); // 未命中的 AR 矩形保留
    }

    #[test]
    fn remove_rects_track_matches_full_tick_range_only() {
        let mut sel = Selection::default();
        sel.add_rect_track(0, 100, 0, MAX_KEY, 0, 0); // tick 范围相同
        sel.add_rect_track(50, 150, 0, MAX_KEY, 0, 0); // tick 不同，保留

        sel.remove_rects_track(&[(0, 100, 0, 0)]);

        assert_eq!(sel.rects.len(), 1);
        assert!(!sel.contains(0, 10, 64)); // tick 10 只属于被删的矩形
        assert!(sel.contains(0, 60, 64)); // tick 60 只属于保留的矩形
    }

    #[test]
    fn empty_filter_is_transparent() {
        let mut sel = Selection::default();
        sel.add_rect(0, 1000, 0, MAX_KEY);
        let n = note(100, 200, 50, 0);
        assert!(sel.filter.is_empty());
        assert!(sel.accepts_note(&n, 60));
    }

    #[test]
    fn velocity_filter_narrows_selection() {
        let mut sel = Selection::default();
        sel.add_rect(0, 1000, 0, MAX_KEY);
        sel.filter.velocity = Some((1, 63));

        assert!(sel.accepts_note(&note(100, 200, 1, 0), 60));
        assert!(sel.accepts_note(&note(100, 200, 63, 0), 60));
        assert!(!sel.accepts_note(&note(100, 200, 64, 0), 60));
        assert!(!sel.accepts_note(&note(100, 200, 127, 0), 60));
        // 矩形外仍然不选
        assert!(!sel.accepts_note(&note(2000, 2100, 10, 0), 60));
    }

    #[test]
    fn gate_filter_uses_note_length() {
        let mut sel = Selection::default();
        sel.add_rect(0, 1000, 0, MAX_KEY);
        sel.filter.gate = Some((100, 200));

        assert!(sel.accepts_note(&note(0, 100, 10, 0), 60)); // gate 100
        assert!(sel.accepts_note(&note(0, 200, 10, 0), 60)); // gate 200
        assert!(!sel.accepts_note(&note(0, 99, 10, 0), 60));
        assert!(!sel.accepts_note(&note(0, 201, 10, 0), 60));
    }

    #[test]
    fn invert_flips_note_bounds_only() {
        let mut sel = Selection::default();
        sel.add_rect(0, 1000, 0, MAX_KEY);
        sel.filter.velocity = Some((1, 63));
        sel.filter.invert = true;

        assert!(!sel.accepts_note(&note(100, 200, 30, 0), 60));
        assert!(sel.accepts_note(&note(100, 200, 100, 0), 60));
        // 没有音符边界时 invert 不生效（避免"全部反选掉"）
        let mut sel2 = Selection::default();
        sel2.add_rect(0, 1000, 0, MAX_KEY);
        sel2.filter.invert = true;
        assert!(sel2.accepts_note(&note(100, 200, 30, 0), 60));
    }

    #[test]
    fn automation_filter_checks_target_and_value() {
        let mut filter = SelectionFilter::default();
        let cc = AutomationTarget::CC { controller: 74 };
        let tempo = AutomationTarget::Tempo;
        assert!(filter.accepts_automation(&cc, 10.0));

        filter.automation_targets = Some(vec![cc.clone()]);
        assert!(filter.accepts_automation(&cc, 10.0));
        assert!(!filter.accepts_automation(&tempo, 120.0));

        filter.automation_value = Some((0.0, 64.0));
        assert!(filter.accepts_automation(&cc, 64.0));
        assert!(!filter.accepts_automation(&cc, 65.0));
    }

    #[test]
    fn clear_resets_filter_but_clear_rects_keeps_it() {
        let mut sel = Selection::default();
        sel.add_rect(0, 100, 0, MAX_KEY);
        sel.filter.velocity = Some((1, 63));

        let mut keep = sel.clone();
        keep.clear_rects();
        assert!(keep.rects.is_empty());
        assert_eq!(keep.filter.velocity, Some((1, 63)));

        sel.clear();
        assert!(sel.rects.is_empty());
        assert!(sel.filter.is_empty());
    }

    /// 落点选区：tick/key/track 平移 + clamp，并丢弃成员位图；自身不变。
    #[test]
    fn dest_overlap_selection_shifts_and_drops_members() {
        let n = note_id(1, 0, 100, 100, 0);
        let source = MockSource::new(&[(60, n)]);
        let mut sel = Selection::default();
        sel.add_rect_track(100, 200, 60, 62, 0, 0);
        sel.materialize_pending(&source);
        assert!(sel.has_explicit_members());

        // tick +50；key -100 双向 clamp 到 0；track +2（上限 5）。
        let dest = sel.dest_overlap_selection(50, -100, 2, 5);
        assert_eq!(dest.rects, vec![(150, 250, 0, 0, 2, 2)]);
        assert!(!dest.has_explicit_members(), "落点选区必须是纯几何态");
        assert!(sel.has_explicit_members(), "原选区不受影响");
        assert_eq!(sel.rects[0], (100, 200, 60, 62, 0, 0));

        // track_max = i32::MAX 且 delta_tracks = 0 → track 恒等。
        let same = sel.dest_overlap_selection(0, 0, 0, i32::MAX);
        assert_eq!(same.rects, sel.rects);
        assert!(!same.has_explicit_members());
    }

    /// 矩形式扫描资格：成员也要落在扫描矩形内；筛选照常生效。
    #[test]
    fn accepts_in_rects_requires_member_inside_scan_range() {
        let mut sel = Selection::default();
        sel.add_rect(100, 200, 60, 60);
        let inside = note_id(1, 150, 190, 100, 0);
        let outside = note_id(2, 500, 540, 100, 0);
        sel.set_members([inside.id, outside.id]);

        assert!(sel.accepts_in_rects(&inside, 60));
        // 成员态下 accepts_note 认位图，但批量扫描仍要求落在矩形内。
        assert!(sel.accepts_note(&outside, 60));
        assert!(!sel.accepts_in_rects(&outside, 60));

        // 属性筛选叠加：力度边界外的音符不参与。
        sel.filter.velocity = Some((80, 127));
        let quiet = note_id(3, 150, 190, 10, 0);
        sel.set_members([quiet.id]);
        assert!(!sel.accepts_in_rects(&quiet, 60));
    }

    /// 音阶隐藏键：矩形固化键集与当前可编辑键集共同过滤成员/扫描。
    #[test]
    fn hidden_keys_filtered_by_editable_and_fixed_keys() {
        let n_c = note_id(1, 0, 100, 100, 0);
        let n_cs = note_id(2, 0, 100, 100, 0);
        let n_d = note_id(3, 0, 100, 100, 0);
        let source = MockSource::new(&[(60, n_c), (61, n_cs), (62, n_d)]);
        let layout = yinhe_types::PitchLayout::new(
            128,
            yinhe_types::WorkingScale::C_MAJOR,
            yinhe_types::ScaleViewMode::Scale,
        );
        let keys = layout.editable_keys();
        assert!(keys.contains(60) && !keys.contains(61) && keys.contains(62));

        let mut sel = Selection::default();
        sel.set_editable_keys(Some(keys));
        sel.add_rect_track_keys(0, 100, 60, 62, 0, 0, Some(keys));
        sel.materialize_pending(&source);
        assert_eq!(sel.explicit_member_count(), Some(2), "C# 不进入成员位图");
        assert!(!sel.accepts_note(&n_cs, 61));
        assert!(!sel.contains(0, 0, 61), "矩形固化的键集过滤隐藏键");
        assert!(sel.accepts_note(&n_c, 60) && sel.accepts_note(&n_d, 62));

        // 合并扫描范围不包含隐藏键的桶。
        let ranges = sel.merged_tick_ranges_by_key();
        assert!(ranges[61].is_empty());
        assert!(!ranges[60].is_empty() && !ranges[62].is_empty());

        // 展开高亮（不限制当前键）：旧框仍受固化键集约束，不吸入新成员。
        sel.set_editable_keys(None);
        assert!(!sel.accepts_note(&n_cs, 61));
        assert!(sel.accepts_note(&n_c, 60));

        // 反向：成员位图里本来含隐藏键时，音阶可编辑键集在操作前过滤它。
        sel.set_members([n_c.id, n_cs.id, n_d.id]);
        sel.set_editable_keys(Some(keys));
        assert!(sel.accepts_note(&n_c, 60));
        assert!(!sel.accepts_note(&n_cs, 61), "隐藏成员不参与操作");
        assert!(sel.accepts_note(&n_d, 62));
    }

    #[test]
    fn rect_allowed_keys_encodes_gpu_mask_intersection() {
        let layout = yinhe_types::PitchLayout::new(
            128,
            yinhe_types::WorkingScale::C_MAJOR,
            yinhe_types::ScaleViewMode::Scale,
        );
        let keys = layout.editable_keys();
        let mut sel = Selection::default();
        sel.add_rect_track_keys(0, 100, 60, 62, 0, 0, Some(keys));
        sel.set_editable_keys(Some(keys));
        let allowed = sel.rect_allowed_keys(0).expect("受限键集");
        assert!(allowed.contains(60) && !allowed.contains(61) && allowed.contains(62));
        // Key 63 不在矩形范围但属于可编辑键集；GPU builder 会再与矩形范围相交。
        assert!(allowed.contains(64));
    }
    /// 成员位图批量合并/移除：空位图不把矩形态意外转成成员态；
    /// 移除仅针对显式成员，清空后由调用方收敛矩形（保持空选区与未指定区分）。
    #[test]
    fn add_and_remove_members_bitset_preserves_mode_and_counts() {
        let mut sel = Selection::default();
        sel.add_rect_track(0, 100, 60, 60, 0, 0);
        let mut empty_builder = yinhe_types::NoteBitsetBuilder::new();
        empty_builder.insert(0); // 哨兵忽略
        sel.add_members_bitset(empty_builder.build());
        assert!(!sel.has_explicit_members(), "空位图不改变矩形态");

        let mut add = yinhe_types::NoteBitsetBuilder::new();
        add.insert(1);
        add.insert(2);
        sel.add_members_bitset(add.build());
        assert_eq!(sel.explicit_member_count(), Some(2));
        let mut more = yinhe_types::NoteBitsetBuilder::new();
        more.insert(2);
        more.insert(3);
        sel.add_members_bitset(more.build());
        assert_eq!(sel.explicit_member_count(), Some(3));
        assert!(sel.members_contains(1) && sel.members_contains(3));

        let mut remove = yinhe_types::NoteBitsetBuilder::new();
        remove.insert(1);
        remove.insert(9);
        let mut bits = yinhe_types::NoteBitsetBuilder::new();
        bits.insert(1);
        bits.insert(2);
        bits.insert(3);
        sel.set_members_bitset(bits.build());
        let remove_bits = remove.build();
        assert!(sel.remove_members_bitset(&remove_bits));
        assert_eq!(sel.explicit_member_count(), Some(2));
        assert!(!sel.members_contains(1) && sel.members_contains(2));
        assert!(
            !sel.remove_members_bitset(&remove_bits),
            "重复移除不改变状态"
        );

        let mut rect_only = Selection::default();
        rect_only.add_rect_track(0, 10, 0, 127, 0, 0);
        assert!(!rect_only.remove_members_bitset(&remove_bits));
        assert!(!rect_only.has_explicit_members(), "矩形态不做猜测删除");
    }
}
