//! 拖动预览时“原位置隐藏”的音符集合。
//!
//! 移动端用按 note id 索引的分页位图（[`HiddenNotes`]）：大选区（百万级）
//! 只占几十 KB，且 hash/count 是 O(1) 维护，不再在 UI 线程遍历 HashSet。
//!
//! 桌面 egui 与移动端都按 note id 隐藏；旧的 `(track, start_tick, key)`
//! 位置集合实现仅留给对照测试/基准，避免同位置重音被误隐藏。
//! 两者通过 [`HiddenFilter`] 统一给 wgpu 的实例构建使用。

use std::collections::HashSet;

use crate::note::Note;
use crate::note_bitset::{NoteBitset, NoteBitsetBuilder};

/// 音高数量（hidden 的 key 掩码按它取位）。
const KEY_COUNT: usize = crate::KEY_COUNT;
const KEY_WORDS: usize = KEY_COUNT.div_ceil(64);

/// 隐藏集合中单条带几何信息的音符（供 GPU 原始层局部切换隐藏位）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HiddenNoteEntry {
    pub id: u32,
    pub key: u8,
    pub start_tick: u32,
    pub end_tick: u32,
    pub track: u16,
    pub velocity: u8,
    /// 调用方是否提供了完整几何（仅 id+key 的来源为 false）。
    pub geometry_valid: bool,
}

impl HiddenNoteEntry {
    /// 只有身份没有几何（通用 `insert(id, key)` 路径）。
    pub fn identity(id: u32, key: u8) -> Self {
        Self {
            id,
            key,
            start_tick: 0,
            end_tick: 0,
            track: 0,
            velocity: 0,
            geometry_valid: false,
        }
    }

    pub fn from_note(
        id: u32,
        key: u8,
        start_tick: u32,
        end_tick: u32,
        track: u16,
        velocity: u8,
    ) -> Self {
        Self {
            id,
            key,
            start_tick,
            end_tick,
            track,
            velocity,
            geometry_valid: true,
        }
    }
}

/// 渲染层判断“这个音符当前是否被拖动 ghost 替代”。
pub trait HiddenFilter: Send + Sync {
    /// `key` 是音符所在音高桶（位置集合需要它定位；id 位图忽略）。
    fn is_hidden(&self, note: &Note, key: u8) -> bool;
    /// 隐藏音符数量（缓存失效判定用）。
    fn hidden_count(&self) -> u64;
    /// 内容指纹：内容相同必须得到相同值，空集合必须为 0。
    fn hidden_hash(&self) -> u64;
    /// 隐藏集合影响的音高桶掩码（GPU 增量上传用）。
    /// 默认全部 key，表示无法精确定位时安全回退为全量重建。
    fn key_mask(&self) -> [u64; KEY_WORDS] {
        [u64::MAX; KEY_WORDS]
    }
    fn is_empty_hidden(&self) -> bool {
        self.hidden_count() == 0
    }

    /// 枚举隐藏条目的 id+key(+几何) 供 GPU 原始层局部更新。
    /// 返回 false 表示该来源不支持枚举（安全回退为整键重建）。
    fn hidden_entries(&self, out: &mut Vec<HiddenNoteEntry>) -> bool {
        let _ = out;
        false
    }
    /// 直接借出完整条目切片（支持枚举的来源可零拷贝读取）。
    fn hidden_entries_slice(&self) -> Option<&[HiddenNoteEntry]> {
        None
    }
}

/// 位置集合（仅供旧测试/基准对照）：按 `(track, start_tick, key)` 判定。
impl HiddenFilter for HashSet<(u16, u32, u8)> {
    fn is_hidden(&self, note: &Note, key: u8) -> bool {
        self.contains(&(note.track, note.start_tick, key))
    }

    fn hidden_count(&self) -> u64 {
        self.len() as u64
    }

    fn hidden_hash(&self) -> u64 {
        // 顺序无关的内容 hash（与旧 `yinhe_wgpu::hash_hidden` 相同算法）。
        self.iter().fold(0u64, |acc, &(trk, tick, key)| {
            acc.wrapping_add(u64::from(trk))
                .wrapping_mul(6364136223846793005)
                .wrapping_add(u64::from(tick))
                .wrapping_mul(6364136223846793005)
                .wrapping_add(u64::from(key))
        })
    }

    fn key_mask(&self) -> [u64; KEY_WORDS] {
        let mut mask = [0u64; KEY_WORDS];
        for &(_, _, key) in self {
            let k = key as usize;
            if k < KEY_COUNT {
                mask[k / 64] |= 1u64 << (k % 64);
            }
        }
        mask
    }
}

fn mix_id(id: u32) -> u64 {
    u64::from(id).wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

/// 按 note id 位图表示的隐藏集合（移动端）。
#[derive(Clone, Default)]
pub struct HiddenNotes {
    bits: NoteBitset,
    keys: [u64; KEY_WORDS],
    hash: u64,
    count: u64,
    entries: Vec<HiddenNoteEntry>,
}

impl HiddenNotes {
    /// 只隐藏一个音符（单音符拖动）。
    pub fn single(id: u32, key: u8) -> Self {
        let mut out = Self::default();
        out.insert(id, key);
        out
    }

    /// 加入一个隐藏音符；重复 id 不会重复计数（id 0 忽略）。
    pub fn insert(&mut self, id: u32, key: u8) {
        self.insert_entry(HiddenNoteEntry::identity(id, key));
    }

    /// 带完整音符几何的隐藏条目（GPU 局部切换隐藏位用）。
    pub fn insert_entry(&mut self, entry: HiddenNoteEntry) {
        if entry.id == 0 {
            return;
        }
        if self.bits.insert(entry.id) {
            self.count += 1;
            self.hash = self.hash.wrapping_add(mix_id(entry.id));
            self.entries.push(entry);
        } else if entry.geometry_valid {
            // 已存在但之前只有身份：补全几何，仍只保留一条。
            if let Some(slot) = self.entries.iter_mut().find(|e| e.id == entry.id)
                && !slot.geometry_valid
            {
                *slot = entry;
            }
        }
        self.keys[entry.key as usize / 64] |= 1u64 << (entry.key % 64);
    }

    pub fn entries(&self) -> &[HiddenNoteEntry] {
        &self.entries
    }

    /// 含隐藏音符的音高桶掩码（GPU 增量上传判定用）。
    pub fn key_mask(&self) -> [u64; KEY_WORDS] {
        self.keys
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn len(&self) -> u64 {
        self.count
    }

    pub fn clear(&mut self) {
        self.bits.clear();
        self.keys = [0u64; KEY_WORDS];
        self.hash = 0;
        self.count = 0;
        self.entries.clear();
    }

    /// 合并另一个按身份隐藏的集合（用于多个预览来源合并）。
    pub fn extend_from(&mut self, other: &HiddenNotes) {
        if other.count == 0 {
            return;
        }
        for &entry in &other.entries {
            self.insert_entry(entry);
        }
        for (dst, src) in self.keys.iter_mut().zip(other.keys) {
            *dst |= src;
        }
    }
}

impl HiddenFilter for HiddenNotes {
    fn is_hidden(&self, note: &Note, _key: u8) -> bool {
        self.bits.contains(note.id)
    }

    fn hidden_count(&self) -> u64 {
        self.count
    }

    fn hidden_hash(&self) -> u64 {
        self.hash
    }

    fn key_mask(&self) -> [u64; KEY_WORDS] {
        self.keys
    }

    fn hidden_entries(&self, out: &mut Vec<HiddenNoteEntry>) -> bool {
        out.extend_from_slice(&self.entries);
        true
    }

    fn hidden_entries_slice(&self) -> Option<&[HiddenNoteEntry]> {
        Some(&self.entries)
    }
}

/// 流式构建位图（百万级插入不需要逐次 BTreeMap 查找）。
#[derive(Default)]
pub struct HiddenNotesBuilder {
    bits: NoteBitsetBuilder,
    keys: [u64; KEY_WORDS],
    hash: u64,
    count: u64,
    entries: Vec<HiddenNoteEntry>,
}

impl HiddenNotesBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, id: u32, key: u8) {
        self.insert_entry(HiddenNoteEntry::identity(id, key));
    }

    pub fn insert_entry(&mut self, entry: HiddenNoteEntry) {
        if entry.id == 0 {
            return;
        }
        if self.bits.insert(entry.id) {
            self.count += 1;
            self.hash = self.hash.wrapping_add(mix_id(entry.id));
            self.entries.push(entry);
        }
        self.keys[entry.key as usize / 64] |= 1u64 << (entry.key % 64);
    }

    pub fn build(self) -> HiddenNotes {
        HiddenNotes {
            bits: self.bits.build(),
            keys: self.keys,
            hash: self.hash,
            count: self.count,
            entries: self.entries,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: u32, track: u16, start: u32) -> Note {
        Note {
            id,
            track,
            start_tick: start,
            end_tick: start + 10,
            velocity: 100,
        }
    }

    #[test]
    fn empty_hash_is_zero() {
        assert_eq!(HiddenNotes::default().hidden_hash(), 0);
        assert!(HiddenNotes::default().is_empty());
    }

    #[test]
    fn hash_is_content_stable_and_order_independent() {
        let mut a = HiddenNotesBuilder::new();
        a.insert(10, 60);
        a.insert(11, 61);
        let a = a.build();
        let mut b = HiddenNotesBuilder::new();
        b.insert(11, 61);
        b.insert(10, 60);
        let b = b.build();
        assert_eq!(a.hidden_hash(), b.hidden_hash());
        assert_eq!(a.hidden_count(), 2);
        // 重复插入不改变计数/hash。
        let mut c = HiddenNotes::default();
        c.insert(10, 60);
        c.insert(10, 60);
        assert_eq!(c.hidden_count(), 1);
        assert_eq!(c.hidden_hash(), HiddenNotes::single(10, 60).hidden_hash());
    }

    #[test]
    fn merge_clear_and_key_mask_follow_ids() {
        let mut a = HiddenNotes::default();
        a.insert(1, 60);
        let mut b = HiddenNotes::default();
        b.insert(2, 61);
        a.extend_from(&b);
        assert_eq!(a.hidden_count(), 2);
        let expected: Vec<u64> = b
            .key_mask()
            .iter()
            .zip(HiddenNotes::single(1, 60).key_mask())
            .map(|(left, right)| left | right)
            .collect();
        assert_eq!(a.key_mask().to_vec(), expected);
        a.clear();
        assert!(a.is_empty());
        assert_eq!(a.hidden_hash(), 0);
        assert_eq!(a.key_mask(), [0u64; KEY_WORDS]);
    }

    #[test]
    fn id_bitset_hides_only_matching_note() {
        let mut hidden = HiddenNotes::default();
        hidden.insert(42, 60);
        let hit = note(42, 1, 100);
        let other = note(43, 1, 100);
        assert!(hidden.is_hidden(&hit, 60));
        assert!(!hidden.is_hidden(&other, 60));
        assert_eq!(hidden.key_mask(), {
            let mut mask = [0u64; KEY_WORDS];
            mask[60 / 64] |= 1 << 60;
            mask
        });
    }
}
