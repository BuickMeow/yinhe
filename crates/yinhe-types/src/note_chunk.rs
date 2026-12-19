//! 65536 音符块内的无损列式存储。
//!
//! 迁移前每个块是 `Arc<Vec<Note>>`（16B/音符 AoS）。这里按列保存：
//! - `id`：完整 `u32` 列；
//! - `start_tick`：块内 base + 每块确定位宽的差值列（随机访问 O(1)）；
//! - `end_tick`：等价于 `start_tick + gate`，保存每块确定位宽的 gate 列；
//! - `track`：块内字典 + 确定位宽索引列；
//! - `velocity`：块内全同值走 `Uniform`，否则退化为 1B/音符 `Dense` 列。
//!
//! 位宽按块内实际最大值确定，不做业务阈值分支、不丢精度、不依赖变长逐音符解码。
//! 最坏情况下所有列字段与旧 16B `Note` 等价或略小（不会膨胀）。
//! 编辑路径通过列式插入/删除/改值维护这些列，保持 `start_tick` 有序由
//! `NoteBucket` 负责。

use crate::Note;

#[derive(Clone, Debug, Default)]
pub(crate) struct PackedU32 {
    base: u32,
    width: u8,
    len: usize,
    words: Vec<u64>,
}

pub(crate) fn bits_needed(v: u32) -> u8 {
    if v == 0 {
        0
    } else {
        (32 - v.leading_zeros()) as u8
    }
}

impl PackedU32 {
    fn new(base: u32, width: u8, len: usize) -> Self {
        debug_assert!(width <= 32);
        Self {
            base,
            width,
            len,
            words: vec![0; Self::words_for(len, width)],
        }
    }

    fn words_for(len: usize, width: u8) -> usize {
        if len == 0 || width == 0 {
            0
        } else {
            (len * usize::from(width)).div_ceil(64)
        }
    }

    pub(crate) fn base(&self) -> u32 {
        self.base
    }

    pub(crate) fn width(&self) -> u8 {
        self.width
    }

    /// 读出原始差值（不含 base）。
    pub(crate) fn get_raw(&self, index: usize) -> u32 {
        debug_assert!(index < self.len);
        if self.width == 0 {
            return 0;
        }
        read_bits(&self.words, index * usize::from(self.width), self.width) as u32
    }

    /// 读出逻辑值（base + 差值）。
    #[inline]
    pub(crate) fn get(&self, index: usize) -> u32 {
        self.base + self.get_raw(index)
    }

    fn set_raw(&mut self, index: usize, raw: u32) {
        debug_assert!(index < self.len);
        if self.width == 0 {
            debug_assert_eq!(raw, 0);
            return;
        }
        debug_assert!(u64::from(raw) <= mask(self.width));
        write_bits(
            &mut self.words,
            index * usize::from(self.width),
            self.width,
            u64::from(raw),
        );
    }

    fn ensure_width(&mut self, new_width: u8) {
        debug_assert!(new_width <= 32);
        if new_width <= self.width {
            return;
        }
        let base = self.base;
        let len = self.len;
        let old = std::mem::replace(
            self,
            Self {
                base,
                width: new_width,
                len,
                words: vec![0; Self::words_for(len, new_width)],
            },
        );
        for i in 0..len {
            let raw = old.get_raw(i);
            self.set_raw(i, raw);
        }
    }

    fn set_value(&mut self, index: usize, value: u32) -> bool {
        if value < self.base {
            return false;
        }
        let raw = value - self.base;
        self.ensure_width(bits_needed(raw));
        self.set_raw(index, raw);
        true
    }

    /// 在指定位置插入逻辑值；值低于 base 时返回 false，由调用方走块重建。
    pub(crate) fn insert_value(&mut self, index: usize, value: u32) -> bool {
        if self.len == 0 {
            self.base = value;
            self.width = 0;
            self.words.clear();
            self.len = 1;
            return true;
        }
        if value < self.base {
            return false;
        }
        let raw = value - self.base;
        self.ensure_width(bits_needed(raw));
        self.insert_raw(index, raw);
        true
    }

    fn insert_raw(&mut self, index: usize, raw: u32) {
        debug_assert!(index <= self.len);
        let width = usize::from(self.width);
        let old_total = self.len * width;
        let new_words = Self::words_for(self.len + 1, self.width);
        self.words.resize(new_words, 0);
        if width > 0 {
            let start_bit = index * width;
            let first_bit = start_bit + width;
            let last_bit = old_total + width;
            let first_word = first_bit / 64;
            let last_word = (last_bit - 1) / 64;
            for wi in (first_word..=last_word).rev() {
                let base = wi * 64;
                let lo = first_bit.saturating_sub(base).min(64);
                let hi = last_bit.saturating_sub(base).min(64);
                let mask = low_mask(hi) & !low_mask(lo);
                let shifted = read_u64_at(&self.words, base as isize - width as isize);
                self.words[wi] = (self.words[wi] & !mask) | (shifted & mask);
            }
        }
        self.len += 1;
        self.set_raw(index, raw);
        self.zero_tail();
    }

    /// 删除并返回逻辑值。空块删除由调用方处理。
    pub(crate) fn remove(&mut self, index: usize) -> u32 {
        assert!(index < self.len);
        let raw = self.get_raw(index);
        let width = usize::from(self.width);
        if width > 0 {
            let dest_start = index * width;
            let dest_end = (self.len - 1) * width;
            if dest_start < dest_end {
                let first_word = dest_start / 64;
                let last_word = (dest_end - 1) / 64;
                for wi in first_word..=last_word {
                    let base = wi * 64;
                    let lo = dest_start.saturating_sub(base).min(64);
                    let hi = dest_end.saturating_sub(base).min(64);
                    let mask = low_mask(hi) & !low_mask(lo);
                    let shifted = read_u64_at(&self.words, (base + width) as isize);
                    self.words[wi] = (self.words[wi] & !mask) | (shifted & mask);
                }
            }
        }
        self.len -= 1;
        let new_words = Self::words_for(self.len, self.width);
        self.words.truncate(new_words);
        self.zero_tail();
        self.base + raw
    }

    fn zero_tail(&mut self) {
        if self.width == 0 || self.len == 0 {
            if self.len == 0 {
                self.words.clear();
            }
            return;
        }
        let total = self.len * usize::from(self.width);
        let rem = total % 64;
        if rem > 0
            && let Some(last) = self.words.last_mut()
        {
            *last &= (1u64 << rem) - 1;
        }
    }
}

#[inline]
fn mask(width: u8) -> u64 {
    debug_assert!(width <= 32);
    if width == 0 { 0 } else { (1u64 << width) - 1 }
}

/// 从位流读取最多 32 位，可跨 u64 边界。
#[inline]
fn read_bits(words: &[u64], bit: usize, width: u8) -> u64 {
    if width == 0 {
        return 0;
    }
    let mut out = 0u64;
    let mut done = 0usize;
    let total = usize::from(width);
    while done < total {
        let cur = bit + done;
        let wi = cur >> 6;
        let off = cur & 63;
        let take = (total - done).min(64 - off);
        let piece = (words.get(wi).copied().unwrap_or(0) >> off) & ((1u64 << take) - 1);
        out |= piece << done;
        done += take;
    }
    out
}

/// 写入最多 32 位，跨 u64 边界时按位拆分。
#[inline]
fn write_bits(words: &mut [u64], bit: usize, width: u8, value: u64) {
    if width == 0 {
        return;
    }
    let mut done = 0usize;
    let total = usize::from(width);
    let value = value & mask(width);
    while done < total {
        let cur = bit + done;
        let wi = cur >> 6;
        let off = cur & 63;
        let take = (total - done).min(64 - off);
        let piece_mask = ((1u64 << take) - 1) << off;
        let piece = ((value >> done) & ((1u64 << take) - 1)) << off;
        words[wi] = (words[wi] & !piece_mask) | piece;
        done += take;
    }
}

#[inline]
fn low_mask(bits: usize) -> u64 {
    if bits >= 64 {
        u64::MAX
    } else if bits == 0 {
        0
    } else {
        (1u64 << bits) - 1
    }
}

/// 读取从有符号 bit 位置开始的 64 位窗口；bit<0 视为左侧补 0。
#[inline]
fn read_u64_at(words: &[u64], bit: isize) -> u64 {
    if bit < 0 {
        let shift = (-bit) as usize;
        if shift >= 64 {
            return 0;
        }
        return read_u64_at(words, 0) << shift;
    }
    let bit = bit as usize;
    let wi = bit / 64;
    let off = bit % 64;
    let lo = words.get(wi).copied().unwrap_or(0);
    if off == 0 {
        lo
    } else {
        let hi = words.get(wi + 1).copied().unwrap_or(0);
        (lo >> off) | (hi << (64 - off))
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct TrackColumn {
    dict: Vec<u16>,
    data: PackedU32,
}

impl TrackColumn {
    #[inline]
    pub(crate) fn get(&self, index: usize) -> u16 {
        self.dict[self.data.get(index) as usize]
    }

    fn index_for(&mut self, track: u16) -> u32 {
        if let Some(pos) = self.dict.iter().position(|&t| t == track) {
            return pos as u32;
        }
        let pos = self.dict.len() as u32;
        self.dict.push(track);
        pos
    }

    fn widen_for(&mut self, index: u32) {
        let need = bits_needed(index);
        if need > self.data.width() {
            self.data.ensure_width(need);
        }
    }

    pub(crate) fn set(&mut self, index: usize, track: u16) {
        let pos = self.index_for(track);
        self.widen_for(pos);
        let ok = self.data.set_value(index, pos);
        debug_assert!(ok);
    }

    pub(crate) fn insert(&mut self, index: usize, track: u16) {
        let pos = self.index_for(track);
        self.widen_for(pos);
        let ok = self.data.insert_value(index, pos);
        debug_assert!(ok);
    }

    pub(crate) fn remove(&mut self, index: usize) {
        self.data.remove(index);
    }
}

#[derive(Clone, Debug)]
pub(crate) enum VelocityColumn {
    Uniform(u8),
    Dense(Vec<u8>),
}

impl Default for VelocityColumn {
    fn default() -> Self {
        Self::Uniform(0)
    }
}

impl VelocityColumn {
    #[inline]
    pub(crate) fn get(&self, index: usize) -> u8 {
        match self {
            Self::Uniform(v) => *v,
            Self::Dense(values) => values[index],
        }
    }

    pub(crate) fn set(&mut self, index: usize, value: u8, len: usize) {
        match self {
            Self::Uniform(base) => {
                if *base != value {
                    let mut values = vec![*base; len];
                    values[index] = value;
                    *self = Self::Dense(values);
                }
            }
            Self::Dense(values) => values[index] = value,
        }
    }

    pub(crate) fn insert(&mut self, index: usize, value: u8, len_before: usize) {
        match self {
            Self::Uniform(base) => {
                if *base != value {
                    let mut values = vec![*base; len_before + 1];
                    values[index] = value;
                    *self = Self::Dense(values);
                }
            }
            Self::Dense(values) => values.insert(index, value),
        }
    }

    pub(crate) fn remove(&mut self, index: usize) {
        if let Self::Dense(values) = self {
            values.remove(index);
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct NoteChunk {
    ids: Vec<u32>,
    starts: PackedU32,
    gates: PackedU32,
    tracks: TrackColumn,
    velocities: VelocityColumn,
}

impl NoteChunk {
    pub(crate) fn from_notes(notes: &[Note]) -> Self {
        if notes.is_empty() {
            return Self::default();
        }
        let len = notes.len();
        let mut ids = Vec::with_capacity(len);
        let mut min_start = u32::MAX;
        let mut max_start = 0u32;
        let mut max_gate = 0u32;
        let mut max_track = 0u16;
        let vel0 = notes[0].velocity;
        let mut uniform_vel = true;
        for n in notes {
            ids.push(n.id);
            min_start = min_start.min(n.start_tick);
            max_start = max_start.max(n.start_tick);
            max_gate = max_gate.max(n.end_tick.wrapping_sub(n.start_tick));
            max_track = max_track.max(n.track);
            if n.velocity != vel0 {
                uniform_vel = false;
            }
        }
        let mut starts = PackedU32::new(min_start, bits_needed(max_start - min_start), len);
        let mut gates = PackedU32::new(0, bits_needed(max_gate), len);
        let mut lut = vec![u32::MAX; usize::from(max_track) + 1];
        let mut dict: Vec<u16> = Vec::new();
        let mut track_indices: Vec<u16> = Vec::with_capacity(len);
        let mut dense_vel = (!uniform_vel).then(|| Vec::with_capacity(len));
        for (i, n) in notes.iter().enumerate() {
            starts.set_raw(i, n.start_tick - min_start);
            gates.set_raw(i, n.end_tick.wrapping_sub(n.start_tick));
            let slot = &mut lut[usize::from(n.track)];
            let idx = if *slot == u32::MAX {
                let idx = dict.len() as u32;
                dict.push(n.track);
                *slot = idx;
                idx
            } else {
                *slot
            };
            track_indices.push(idx as u16);
            if let Some(vels) = dense_vel.as_mut() {
                vels.push(n.velocity);
            }
        }
        let track_width = bits_needed(dict.len().saturating_sub(1) as u32);
        let mut track_data = PackedU32::new(0, track_width, len);
        for (i, idx) in track_indices.into_iter().enumerate() {
            track_data.set_raw(i, u32::from(idx));
        }
        let tracks = TrackColumn {
            dict,
            data: track_data,
        };
        let velocities = match dense_vel {
            Some(vels) => VelocityColumn::Dense(vels),
            None => VelocityColumn::Uniform(vel0),
        };
        Self {
            ids,
            starts,
            gates,
            tracks,
            velocities,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.ids.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    #[inline]
    pub(crate) fn start_at(&self, index: usize) -> u32 {
        self.starts.get(index)
    }

    #[inline]
    pub(crate) fn end_at(&self, index: usize) -> u32 {
        self.start_at(index).wrapping_add(self.gates.get(index))
    }

    #[inline]
    pub(crate) fn get(&self, index: usize) -> Note {
        let start_tick = self.starts.get(index);
        Note {
            id: self.ids[index],
            start_tick,
            end_tick: start_tick.wrapping_add(self.gates.get(index)),
            velocity: self.velocities.get(index),
            track: self.tracks.get(index),
        }
    }

    pub(crate) fn first(&self) -> Option<Note> {
        (!self.is_empty()).then(|| self.get(0))
    }

    pub(crate) fn last(&self) -> Option<Note> {
        self.len().checked_sub(1).map(|i| self.get(i))
    }

    pub(crate) fn max_end(&self) -> u32 {
        let mut max = 0u32;
        for i in 0..self.len() {
            max = max.max(self.end_at(i));
        }
        max
    }

    pub(crate) fn is_sorted(&self) -> bool {
        let len = self.len();
        if len <= 1 {
            return true;
        }
        let mut prev = self.start_at(0);
        for i in 1..len {
            let cur = self.start_at(i);
            if prev > cur {
                return false;
            }
            prev = cur;
        }
        true
    }

    pub(crate) fn partition_point_start(&self, pred: impl Fn(u32) -> bool) -> usize {
        let mut lo = 0usize;
        let mut hi = self.len();
        while lo < hi {
            let mid = (lo + hi) >> 1;
            if pred(self.start_at(mid)) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }

    pub(crate) fn iter(&self) -> NoteChunkIter<'_> {
        self.iter_range(0, self.len())
    }

    pub(crate) fn iter_range(&self, start: usize, end: usize) -> NoteChunkIter<'_> {
        debug_assert!(start <= end && end <= self.len());
        NoteChunkIter {
            chunk: self,
            idx: start,
            end,
        }
    }

    pub(crate) fn insert(&mut self, index: usize, note: Note) {
        if self.is_empty() {
            *self = Self::from_notes(&[note]);
            return;
        }
        if note.start_tick < self.starts.base() {
            let mut notes: Vec<Note> = self.iter().collect();
            notes.insert(index, note);
            *self = Self::from_notes(&notes);
            return;
        }
        let old_len = self.len();
        self.starts.insert_value(index, note.start_tick);
        let gate = note.end_tick.wrapping_sub(note.start_tick);
        self.gates.insert_value(index, gate);
        self.tracks.insert(index, note.track);
        self.velocities.insert(index, note.velocity, old_len);
        self.ids.insert(index, note.id);
    }

    pub(crate) fn remove(&mut self, index: usize) -> Note {
        let note = self.get(index);
        self.ids.remove(index);
        self.starts.remove(index);
        self.gates.remove(index);
        self.tracks.remove(index);
        self.velocities.remove(index);
        note
    }

    /// 原位替换一个位置（可改变 start_tick；不负责重新排序）。
    pub(crate) fn set(&mut self, index: usize, note: Note) {
        debug_assert!(index < self.len());
        self.ids[index] = note.id;
        if !self.starts.set_value(index, note.start_tick) {
            self.rebuild_starts_with(index, note.start_tick);
        }
        let _ = self
            .gates
            .set_value(index, note.end_tick.wrapping_sub(note.start_tick));
        self.tracks.set(index, note.track);
        let len = self.len();
        self.velocities.set(index, note.velocity, len);
    }

    fn rebuild_starts_with(&mut self, index: usize, value: u32) {
        let len = self.len();
        let mut values = Vec::with_capacity(len);
        for i in 0..len {
            values.push(if i == index { value } else { self.start_at(i) });
        }
        let min = values.iter().copied().min().unwrap_or(0);
        let max = values.iter().copied().max().unwrap_or(0);
        let mut starts = PackedU32::new(min, bits_needed(max - min), len);
        for (i, v) in values.into_iter().enumerate() {
            starts.set_raw(i, v - min);
        }
        self.starts = starts;
    }
}

pub(crate) struct NoteChunkIter<'a> {
    chunk: &'a NoteChunk,
    idx: usize,
    end: usize,
}

impl Iterator for NoteChunkIter<'_> {
    type Item = Note;

    #[inline]
    fn next(&mut self) -> Option<Note> {
        if self.idx >= self.end {
            return None;
        }
        let note = self.chunk.get(self.idx);
        self.idx += 1;
        Some(note)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remain = self.end - self.idx;
        (remain, Some(remain))
    }
}

impl ExactSizeIterator for NoteChunkIter<'_> {}

#[cfg(test)]
impl NoteChunk {
    fn storage_bytes(&self) -> usize {
        let mut bytes = self.ids.capacity() * std::mem::size_of::<u32>();
        bytes += self.starts.words.capacity() * std::mem::size_of::<u64>();
        bytes += self.gates.words.capacity() * std::mem::size_of::<u64>();
        bytes += self.tracks.dict.capacity() * std::mem::size_of::<u16>();
        bytes += self.tracks.data.words.capacity() * std::mem::size_of::<u64>();
        if let VelocityColumn::Dense(v) = &self.velocities {
            bytes += v.capacity();
        }
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: u32, start: u32, end: u32, velocity: u8, track: u16) -> Note {
        Note {
            id,
            start_tick: start,
            end_tick: end,
            velocity,
            track,
        }
    }

    fn check_packed(width: u8) {
        let mut p = PackedU32::new(10, width, 0);
        let max_raw = if width == 32 {
            u32::MAX
        } else {
            (1u32 << width) - 1
        };
        let mut expected = Vec::new();
        for i in 0..40u32 {
            let raw = if width == 0 {
                0
            } else {
                (((i as u64).wrapping_mul(2654435761) * 7) as u32) & max_raw
            };
            let pos = if expected.is_empty() {
                0
            } else {
                (i as usize * 7) % (expected.len() + 1)
            };
            let value = 10 + raw;
            assert!(p.insert_value(pos, value));
            expected.insert(pos, value);
            assert_eq!(p.len, expected.len());
            for (j, &v) in expected.iter().enumerate() {
                assert_eq!(p.get(j), v, "width={width} insert {i} pos={pos}");
            }
        }
        while !expected.is_empty() {
            let pos = (expected.len() * 3) % expected.len();
            let want = expected.remove(pos);
            assert_eq!(p.remove(pos), want);
            for (j, &v) in expected.iter().enumerate() {
                assert_eq!(p.get(j), v);
            }
        }
    }

    #[test]
    fn packed_u32_all_widths_insert_remove() {
        for width in 0..=32 {
            check_packed(width);
        }
    }

    #[test]
    fn packed_u32_widening_preserves_values() {
        let mut p = PackedU32::new(0, 0, 10);
        // width 0: all zero
        for i in 0..10 {
            assert_eq!(p.get(i), 0);
        }
        assert!(p.set_value(3, 255));
        assert_eq!(p.width(), 8);
        p.ensure_width(17);
        p.set_value(5, 70_000);
        assert_eq!(p.get(3), 255);
        assert_eq!(p.get(5), 70_000);
        for i in 0..10 {
            if i != 3 && i != 5 {
                assert_eq!(p.get(i), 0);
            }
        }
    }

    fn collect(chunk: &NoteChunk) -> Vec<Note> {
        chunk.iter().collect()
    }

    #[test]
    fn note_chunk_roundtrip_and_mutation() {
        let notes: Vec<Note> = (0..100u32)
            .map(|i| {
                note(
                    i,
                    i % 7,
                    i % 7 + (i % 3) * 100,
                    if i % 5 == 0 { 1 } else { 100 },
                    i as u16 % 4,
                )
            })
            .collect();
        let mut chunk = NoteChunk::from_notes(&notes);
        assert_eq!(collect(&chunk), notes);
        assert_eq!(
            chunk.max_end(),
            notes.iter().map(|n| n.end_tick).max().unwrap()
        );

        // 插到中间、删除、原位改值（start/end/track/velocity）。
        for (i, n) in notes.iter().enumerate() {
            if i % 3 == 0 {
                chunk.insert(i / 2, *n);
            }
        }
        let mut expected = notes.clone();
        for (i, n) in notes.iter().enumerate() {
            if i % 3 == 0 {
                expected.insert(i / 2, *n);
            }
        }
        assert_eq!(collect(&chunk), expected);

        chunk.set(0, note(999, 1, 2, 77, 42));
        expected[0] = note(999, 1, 2, 77, 42);
        assert_eq!(collect(&chunk), expected);

        let removed = chunk.remove(5);
        assert_eq!(removed, expected.remove(5));
        assert_eq!(collect(&chunk), expected);
    }

    #[test]
    fn note_chunk_insert_before_base_rebuilds() {
        let notes: Vec<Note> = (10..20u32)
            .map(|i| note(i, i * 10, i * 10 + 5, 100, 0))
            .collect();
        let mut chunk = NoteChunk::from_notes(&notes);
        chunk.insert(0, note(1, 0, 3, 50, 7));
        let out = collect(&chunk);
        assert_eq!(out[0].start_tick, 0);
        assert_eq!(out[1].start_tick, 100);
    }
    fn rng_next(state: &mut u64) -> u64 {
        *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    #[test]
    fn note_chunk_columns_actually_compress() {
        let notes: Vec<Note> = (0..65_536u32)
            .map(|i| {
                let start = i * 3;
                note(i, start, start + 10 + (i % 7), 1, (i % 3) as u16)
            })
            .collect();
        let chunk = NoteChunk::from_notes(&notes);
        assert!(matches!(chunk.velocities, VelocityColumn::Uniform(1)));
        assert_eq!(chunk.tracks.dict.len(), 3);
        assert_eq!(chunk.tracks.data.width(), 2);
        assert!(
            chunk.starts.width() <= 18,
            "starts width={}",
            chunk.starts.width()
        );
        assert!(
            chunk.gates.width() <= 6,
            "gates width={}",
            chunk.gates.width()
        );
        let bytes = chunk.storage_bytes();
        let per_note = bytes as f64 / notes.len() as f64;
        assert!(
            per_note < 12.0,
            "压缩后应低于 12B/音符，实际 {per_note:.2}B (bytes={bytes})"
        );
        assert_eq!(collect(&chunk), notes);
    }

    #[test]
    fn note_chunk_random_oracle_and_full_width_values() {
        let mut state = 0xA11C_E5EEDu64;
        let mut expected: Vec<Note> = vec![
            note(0, 0, u32::MAX, 1, 0),
            note(1, u32::MAX, 0, 127, 65535),
            note(2, 0x7FFF_FFFF, 0x8000_0000, 0, 42),
        ];
        for i in 0..5000u32 {
            let start = rng_next(&mut state) as u32;
            let end = rng_next(&mut state) as u32;
            let vel = (rng_next(&mut state) % 128) as u8;
            let track = (rng_next(&mut state) % 1000) as u16;
            expected.push(note(10 + i, start, end, vel, track));
        }
        let mut chunk = NoteChunk::from_notes(&expected);
        assert_eq!(collect(&chunk), expected);
        // 随机插删改必须与朴素 Vec<Note> 完全一致（含 end < start 的 u32 回绕值）。
        for i in 0..600u32 {
            let op = rng_next(&mut state) % 3;
            match op {
                0 => {
                    let pos = (rng_next(&mut state) as usize) % (expected.len() + 1);
                    let n = note(
                        100_000 + i,
                        rng_next(&mut state) as u32,
                        rng_next(&mut state) as u32,
                        (rng_next(&mut state) % 128) as u8,
                        (rng_next(&mut state) % 2000) as u16,
                    );
                    chunk.insert(pos, n);
                    expected.insert(pos, n);
                }
                1 if !expected.is_empty() => {
                    let pos = (rng_next(&mut state) as usize) % expected.len();
                    assert_eq!(chunk.remove(pos), expected.remove(pos));
                }
                _ if !expected.is_empty() => {
                    let pos = (rng_next(&mut state) as usize) % expected.len();
                    let n = note(
                        200_000 + i,
                        rng_next(&mut state) as u32,
                        rng_next(&mut state) as u32,
                        (rng_next(&mut state) % 128) as u8,
                        (rng_next(&mut state) % 2000) as u16,
                    );
                    chunk.set(pos, n);
                    expected[pos] = n;
                }
                _ => {}
            }
            if i % 25 == 0 {
                assert_eq!(collect(&chunk), expected, "第 {i} 步不一致");
                assert_eq!(chunk.len(), expected.len());
            }
        }
        assert_eq!(collect(&chunk), expected);
        assert_eq!(chunk.len(), expected.len());
    }

    #[test]
    fn note_chunk_partition_point_matches_sorted_starts() {
        let notes: Vec<Note> = (0..10_000u32)
            .map(|i| {
                let start = (i / 3) * 17;
                note(i, start, start + 5, 100, (i % 4) as u16)
            })
            .collect();
        let chunk = NoteChunk::from_notes(&notes);
        assert!(chunk.is_sorted());
        for tick in [0u32, 1, 17, 50, 1_000, 56_000, u32::MAX] {
            let a = chunk.partition_point_start(|s| s < tick);
            let b = chunk.partition_point_start(|s| s <= tick);
            assert_eq!(a, notes.iter().take_while(|n| n.start_tick < tick).count());
            assert_eq!(b, notes.iter().take_while(|n| n.start_tick <= tick).count());
        }
    }
}
