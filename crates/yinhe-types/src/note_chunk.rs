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
    /// 少量例外：`(index << 8) | value`，按 index 升序；pages 为每 256 音符页的起始下标。
    Sparse {
        base: u8,
        exceptions: Vec<u32>,
        pages: Vec<u32>,
    },
    /// 块内力度字典 + 定宽索引列（适合 2~16 种常用低力度）。
    Palette {
        dict: Vec<u8>,
        data: PackedU32,
    },
    Dense(Vec<u8>),
}

impl Default for VelocityColumn {
    fn default() -> Self {
        Self::Uniform(0)
    }
}

const VEL_PAGE_SHIFT: usize = 8;
const VEL_PAGE_SIZE: usize = 1 << VEL_PAGE_SHIFT;

impl VelocityColumn {
    fn page_count(len: usize) -> usize {
        len.div_ceil(VEL_PAGE_SIZE)
    }

    fn sparse_cost(len: usize, exceptions: usize) -> usize {
        1 + exceptions * 4 + (Self::page_count(len) + 1) * 4
    }

    fn build_pages(len: usize, exceptions: &[u32]) -> Vec<u32> {
        let pages_count = Self::page_count(len);
        let mut pages = vec![0u32; pages_count + 1];
        for &e in exceptions {
            let idx = (e >> 8) as usize;
            let page = idx >> VEL_PAGE_SHIFT;
            debug_assert!(page < pages_count);
            pages[page + 1] += 1;
        }
        for i in 0..pages_count {
            pages[i + 1] += pages[i];
        }
        pages
    }

    fn materialize_sparse(base: u8, exceptions: &[u32], len: usize) -> Vec<u8> {
        let mut values = vec![base; len];
        for &e in exceptions {
            let idx = (e >> 8) as usize;
            if idx < len {
                values[idx] = e as u8;
            }
        }
        values
    }

    pub(crate) fn from_values(values: &[u8], counts: &[u32; 256]) -> Self {
        let len = values.len();
        if len == 0 {
            return Self::Uniform(0);
        }
        let mut distinct = 0usize;
        let mut max_count = 0u32;
        let mut base = values[0];
        let mut dict_len = 0usize;
        for (v, &count) in counts.iter().enumerate() {
            if count == 0 {
                continue;
            }
            distinct += 1;
            dict_len += 1;
            if count > max_count {
                max_count = count;
                base = v as u8;
            }
        }
        if distinct <= 1 {
            return Self::Uniform(values[0]);
        }
        let dense_cost = len;
        let palette_width = bits_needed(dict_len as u32 - 1);
        let palette_cost =
            dict_len + PackedU32::words_for(len, palette_width) * std::mem::size_of::<u64>();
        let sparse_cost = Self::sparse_cost(len, len - max_count as usize);

        // 按实际字节数选最短编码；选择是确定性的，不含业务阈值。
        if sparse_cost <= dense_cost && sparse_cost <= palette_cost {
            let mut exceptions = Vec::with_capacity(len - max_count as usize);
            for (i, &v) in values.iter().enumerate() {
                if v != base {
                    exceptions.push(((i as u32) << 8) | u32::from(v));
                }
            }
            let pages = Self::build_pages(len, &exceptions);
            return Self::Sparse {
                base,
                exceptions,
                pages,
            };
        }
        if palette_cost <= dense_cost {
            let mut dict = Vec::with_capacity(dict_len);
            let mut map = [0u16; 256];
            for (v, &count) in counts.iter().enumerate() {
                if count > 0 {
                    map[v] = dict.len() as u16;
                    dict.push(v as u8);
                }
            }
            let mut data = PackedU32::new(0, palette_width, len);
            for (i, &v) in values.iter().enumerate() {
                data.set_raw(i, u32::from(map[usize::from(v)]));
            }
            return Self::Palette { dict, data };
        }
        Self::Dense(values.to_vec())
    }

    #[inline]
    pub(crate) fn get(&self, index: usize) -> u8 {
        match self {
            Self::Uniform(v) => *v,
            Self::Sparse {
                base,
                exceptions,
                pages,
            } => {
                let page = index >> VEL_PAGE_SHIFT;
                if let (Some(&start), Some(&end)) = (pages.get(page), pages.get(page + 1)) {
                    for &e in &exceptions[start as usize..end as usize] {
                        if (e >> 8) as usize == index {
                            return e as u8;
                        }
                    }
                }
                *base
            }
            Self::Palette { dict, data } => dict[data.get(index) as usize],
            Self::Dense(values) => values[index],
        }
    }

    pub(crate) fn set(&mut self, index: usize, value: u8, len: usize) {
        let this = std::mem::take(self);
        *self = match this {
            Self::Uniform(base) => {
                if base == value {
                    Self::Uniform(base)
                } else {
                    let exceptions = vec![((index as u32) << 8) | u32::from(value)];
                    if Self::sparse_cost(len, 1) <= len {
                        let pages = Self::build_pages(len, &exceptions);
                        Self::Sparse {
                            base,
                            exceptions,
                            pages,
                        }
                    } else {
                        let mut values = vec![base; len];
                        values[index] = value;
                        Self::Dense(values)
                    }
                }
            }
            Self::Sparse {
                base,
                mut exceptions,
                pages: _,
            } => {
                let pos = exceptions.partition_point(|&e| (e >> 8) < index as u32);
                let found = exceptions
                    .get(pos)
                    .is_some_and(|&e| (e >> 8) == index as u32);
                if value == base {
                    if found {
                        exceptions.remove(pos);
                    }
                    if exceptions.is_empty() {
                        Self::Uniform(base)
                    } else {
                        let pages = Self::build_pages(len, &exceptions);
                        Self::Sparse {
                            base,
                            exceptions,
                            pages,
                        }
                    }
                } else {
                    let packed = ((index as u32) << 8) | u32::from(value);
                    if found {
                        exceptions[pos] = packed;
                    } else {
                        exceptions.insert(pos, packed);
                    }
                    if Self::sparse_cost(len, exceptions.len()) > len {
                        let values = Self::materialize_sparse(base, &exceptions, len);
                        Self::Dense(values)
                    } else {
                        let pages = Self::build_pages(len, &exceptions);
                        Self::Sparse {
                            base,
                            exceptions,
                            pages,
                        }
                    }
                }
            }
            Self::Palette { mut dict, mut data } => {
                if let Some(pos) = dict.iter().position(|&v| v == value) {
                    let ok = data.set_value(index, pos as u32);
                    debug_assert!(ok);
                    Self::Palette { dict, data }
                } else {
                    let pos = dict.len() as u32;
                    dict.push(value);
                    let ok = data.set_value(index, pos);
                    debug_assert!(ok);
                    let cost = dict.len()
                        + PackedU32::words_for(len, data.width()) * std::mem::size_of::<u64>();
                    if data.width() >= 8 || cost >= len {
                        let mut values = Vec::with_capacity(len);
                        for i in 0..len {
                            values.push(dict[data.get(i) as usize]);
                        }
                        Self::Dense(values)
                    } else {
                        Self::Palette { dict, data }
                    }
                }
            }
            Self::Dense(mut values) => {
                values[index] = value;
                Self::Dense(values)
            }
        };
    }

    pub(crate) fn insert(&mut self, index: usize, value: u8, len_before: usize) {
        let len = len_before + 1;
        let this = std::mem::take(self);
        *self = match this {
            Self::Uniform(base) => {
                if base == value {
                    Self::Uniform(base)
                } else {
                    let exceptions = vec![((index as u32) << 8) | u32::from(value)];
                    if Self::sparse_cost(len, 1) <= len {
                        let pages = Self::build_pages(len, &exceptions);
                        Self::Sparse {
                            base,
                            exceptions,
                            pages,
                        }
                    } else {
                        let mut values = vec![base; len];
                        values[index] = value;
                        Self::Dense(values)
                    }
                }
            }
            Self::Sparse {
                base,
                mut exceptions,
                pages: _,
            } => {
                for e in exceptions.iter_mut() {
                    if (*e >> 8) as usize >= index {
                        *e += 1 << 8;
                    }
                }
                if value != base {
                    let packed = ((index as u32) << 8) | u32::from(value);
                    let pos = exceptions.partition_point(|&e| (e >> 8) < index as u32);
                    exceptions.insert(pos, packed);
                }
                if exceptions.is_empty() {
                    Self::Uniform(base)
                } else if Self::sparse_cost(len, exceptions.len()) > len {
                    let values = Self::materialize_sparse(base, &exceptions, len);
                    Self::Dense(values)
                } else {
                    let pages = Self::build_pages(len, &exceptions);
                    Self::Sparse {
                        base,
                        exceptions,
                        pages,
                    }
                }
            }
            Self::Palette { mut dict, mut data } => {
                let pos = if let Some(pos) = dict.iter().position(|&v| v == value) {
                    pos as u32
                } else {
                    let pos = dict.len() as u32;
                    dict.push(value);
                    pos
                };
                let ok = data.insert_value(index, pos);
                debug_assert!(ok);
                let cost = dict.len()
                    + PackedU32::words_for(len, data.width()) * std::mem::size_of::<u64>();
                if data.width() >= 8 || cost >= len {
                    let mut values = Vec::with_capacity(len);
                    for i in 0..len {
                        values.push(dict[data.get(i) as usize]);
                    }
                    Self::Dense(values)
                } else {
                    Self::Palette { dict, data }
                }
            }
            Self::Dense(mut values) => {
                values.insert(index, value);
                Self::Dense(values)
            }
        };
    }

    pub(crate) fn remove(&mut self, index: usize, len_before: usize) {
        let len = len_before - 1;
        let this = std::mem::take(self);
        *self = match this {
            Self::Uniform(v) => Self::Uniform(v),
            Self::Sparse {
                base,
                mut exceptions,
                pages: _,
            } => {
                let pos = exceptions.partition_point(|&e| (e >> 8) < index as u32);
                if exceptions
                    .get(pos)
                    .is_some_and(|&e| (e >> 8) == index as u32)
                {
                    exceptions.remove(pos);
                }
                for e in exceptions.iter_mut() {
                    if (*e >> 8) as usize > index {
                        *e -= 1 << 8;
                    }
                }
                if exceptions.is_empty() {
                    Self::Uniform(base)
                } else {
                    let pages = Self::build_pages(len, &exceptions);
                    Self::Sparse {
                        base,
                        exceptions,
                        pages,
                    }
                }
            }
            Self::Palette { dict, mut data } => {
                data.remove(index);
                Self::Palette { dict, data }
            }
            Self::Dense(mut values) => {
                values.remove(index);
                Self::Dense(values)
            }
        };
    }
}

const GATE_PAGE_SHIFT: usize = 8;
const GATE_PAGE_SIZE: usize = 1 << GATE_PAGE_SHIFT;

#[derive(Clone, Debug)]
pub(crate) enum GateColumn {
    Fixed(PackedU32),
    /// 大多数 gate 落在 base_width(8 或 16) 位内，超长值放例外表。
    Except {
        base_width: u8,
        data: PackedU32,
        /// `(index << 32) | gate`，按 index 升序。
        exceptions: Vec<u64>,
        pages: Vec<u32>,
    },
}

impl Default for GateColumn {
    fn default() -> Self {
        Self::Fixed(PackedU32::default())
    }
}

impl GateColumn {
    fn page_count(len: usize) -> usize {
        len.div_ceil(GATE_PAGE_SIZE)
    }

    fn build_pages(len: usize, exceptions: &[u64]) -> Vec<u32> {
        let page_count = Self::page_count(len);
        let mut pages = vec![0u32; page_count + 1];
        for &e in exceptions {
            let idx = (e >> 32) as usize;
            pages[(idx >> GATE_PAGE_SHIFT) + 1] += 1;
        }
        for i in 0..page_count {
            pages[i + 1] += pages[i];
        }
        pages
    }

    #[inline]
    fn get_inner(data: &PackedU32, exceptions: &[u64], pages: &[u32], index: usize) -> u32 {
        let page = index >> GATE_PAGE_SHIFT;
        if let (Some(&start), Some(&end)) = (pages.get(page), pages.get(page + 1)) {
            for &e in &exceptions[start as usize..end as usize] {
                if (e >> 32) as usize == index {
                    return e as u32;
                }
            }
        }
        data.get(index)
    }

    #[inline]
    pub(crate) fn get(&self, index: usize) -> u32 {
        match self {
            Self::Fixed(data) => data.get(index),
            Self::Except {
                data,
                exceptions,
                pages,
                ..
            } => Self::get_inner(data, exceptions, pages, index),
        }
    }

    fn materialize_fixed(data: PackedU32, exceptions: &[u64], len: usize) -> Self {
        let mut values = Vec::with_capacity(len);
        let mut ei = 0usize;
        for i in 0..len {
            if ei < exceptions.len() && (exceptions[ei] >> 32) as usize == i {
                values.push(exceptions[ei] as u32);
                ei += 1;
            } else {
                values.push(data.get(i));
            }
        }
        let max = values.iter().copied().max().unwrap_or(0);
        let mut fixed = PackedU32::new(0, bits_needed(max), len);
        for (i, &v) in values.iter().enumerate() {
            fixed.set_raw(i, v);
        }
        Self::Fixed(fixed)
    }

    fn should_convert_to_fixed(len: usize, exceptions: &[u64]) -> bool {
        if exceptions.is_empty() {
            return false;
        }
        let max_exc = exceptions.iter().map(|&e| e as u32).max().unwrap_or(0);
        let fixed_bytes = PackedU32::words_for(len, bits_needed(max_exc)) * 8;
        let exc_bytes = exceptions.len() * 8 + (Self::page_count(len) + 1) * 4;
        exc_bytes > fixed_bytes
    }

    pub(crate) fn set(&mut self, index: usize, gate: u32, len: usize) {
        let this = std::mem::take(self);
        *self = match this {
            Self::Fixed(mut data) => {
                let ok = data.set_value(index, gate);
                debug_assert!(ok);
                Self::Fixed(data)
            }
            Self::Except {
                base_width,
                mut data,
                mut exceptions,
                pages: _,
            } => {
                let max_fit = if base_width == 8 {
                    u32::from(u8::MAX)
                } else {
                    u32::from(u16::MAX)
                };
                let pos = exceptions.partition_point(|&e| (e >> 32) < index as u64);
                let found = exceptions
                    .get(pos)
                    .is_some_and(|&e| (e >> 32) as usize == index);
                if gate <= max_fit {
                    if found {
                        exceptions.remove(pos);
                    }
                    let ok = data.set_value(index, gate);
                    debug_assert!(ok);
                    if exceptions.is_empty() {
                        Self::Fixed(data)
                    } else {
                        let pages = Self::build_pages(len, &exceptions);
                        Self::Except {
                            base_width,
                            data,
                            exceptions,
                            pages,
                        }
                    }
                } else {
                    let entry = ((index as u64) << 32) | u64::from(gate);
                    if found {
                        exceptions[pos] = entry;
                    } else {
                        let ok = data.set_value(index, 0);
                        debug_assert!(ok);
                        exceptions.insert(pos, entry);
                    }
                    if Self::should_convert_to_fixed(len, &exceptions) {
                        Self::materialize_fixed(data, &exceptions, len)
                    } else {
                        let pages = Self::build_pages(len, &exceptions);
                        Self::Except {
                            base_width,
                            data,
                            exceptions,
                            pages,
                        }
                    }
                }
            }
        };
    }

    pub(crate) fn insert(&mut self, index: usize, gate: u32, len_before: usize) {
        let len = len_before + 1;
        let this = std::mem::take(self);
        *self = match this {
            Self::Fixed(mut data) => {
                let ok = data.insert_value(index, gate);
                debug_assert!(ok);
                Self::Fixed(data)
            }
            Self::Except {
                base_width,
                mut data,
                mut exceptions,
                pages: _,
            } => {
                let max_fit = if base_width == 8 {
                    u32::from(u8::MAX)
                } else {
                    u32::from(u16::MAX)
                };
                let low = if gate <= max_fit { gate } else { 0 };
                let ok = data.insert_value(index, low);
                debug_assert!(ok);
                for e in exceptions.iter_mut() {
                    if (*e >> 32) as usize >= index {
                        *e += 1u64 << 32;
                    }
                }
                if gate > max_fit {
                    let entry = ((index as u64) << 32) | u64::from(gate);
                    let pos = exceptions.partition_point(|&e| (e >> 32) < index as u64);
                    exceptions.insert(pos, entry);
                }
                if exceptions.is_empty() {
                    Self::Fixed(data)
                } else if Self::should_convert_to_fixed(len, &exceptions) {
                    Self::materialize_fixed(data, &exceptions, len)
                } else {
                    let pages = Self::build_pages(len, &exceptions);
                    Self::Except {
                        base_width,
                        data,
                        exceptions,
                        pages,
                    }
                }
            }
        };
    }

    pub(crate) fn remove(&mut self, index: usize, len_before: usize) {
        let len = len_before - 1;
        let this = std::mem::take(self);
        *self = match this {
            Self::Fixed(mut data) => {
                data.remove(index);
                Self::Fixed(data)
            }
            Self::Except {
                base_width,
                mut data,
                mut exceptions,
                pages: _,
            } => {
                data.remove(index);
                let pos = exceptions.partition_point(|&e| (e >> 32) < index as u64);
                if exceptions
                    .get(pos)
                    .is_some_and(|&e| (e >> 32) as usize == index)
                {
                    exceptions.remove(pos);
                }
                for e in exceptions.iter_mut() {
                    if (*e >> 32) as usize > index {
                        *e -= 1u64 << 32;
                    }
                }
                if exceptions.is_empty() {
                    Self::Fixed(data)
                } else {
                    let pages = Self::build_pages(len, &exceptions);
                    Self::Except {
                        base_width,
                        data,
                        exceptions,
                        pages,
                    }
                }
            }
        };
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct NoteChunk {
    ids: Vec<u32>,
    starts: PackedU32,
    gates: GateColumn,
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
        let mut gate_over8 = 0usize;
        let mut gate_over16 = 0usize;
        let mut max_track = 0u16;
        let mut vel_counts = [0u32; 256];
        for n in notes {
            ids.push(n.id);
            min_start = min_start.min(n.start_tick);
            max_start = max_start.max(n.start_tick);
            let gate = n.end_tick.wrapping_sub(n.start_tick);
            max_gate = max_gate.max(gate);
            if gate > u32::from(u8::MAX) {
                gate_over8 += 1;
            }
            if gate > u32::from(u16::MAX) {
                gate_over16 += 1;
            }
            max_track = max_track.max(n.track);
            vel_counts[usize::from(n.velocity)] += 1;
        }
        let uniform_vel = vel_counts.iter().filter(|&&c| c > 0).count() <= 1;
        let vel0 = notes[0].velocity;
        let mut starts = PackedU32::new(min_start, bits_needed(max_start - min_start), len);
        let gate_dir_bytes = (GateColumn::page_count(len) + 1) * std::mem::size_of::<u32>();
        let fixed_gate_bytes =
            PackedU32::words_for(len, bits_needed(max_gate)) * std::mem::size_of::<u64>();
        let gate8_bytes = PackedU32::words_for(len, 8) * std::mem::size_of::<u64>()
            + gate_over8 * std::mem::size_of::<u64>()
            + gate_dir_bytes;
        let gate16_bytes = PackedU32::words_for(len, 16) * std::mem::size_of::<u64>()
            + gate_over16 * std::mem::size_of::<u64>()
            + gate_dir_bytes;
        let gate_plan: u8 = if fixed_gate_bytes <= gate8_bytes && fixed_gate_bytes <= gate16_bytes {
            0
        } else if gate8_bytes <= gate16_bytes {
            8
        } else {
            16
        };
        let gate_width = if gate_plan == 0 {
            bits_needed(max_gate)
        } else {
            gate_plan
        };
        let mut gate_data = PackedU32::new(0, gate_width, len);
        let gate_exc_cap = if gate_plan == 8 {
            gate_over8
        } else if gate_plan == 16 {
            gate_over16
        } else {
            0
        };
        let mut gate_exceptions: Vec<u64> = Vec::with_capacity(gate_exc_cap);
        let mut lut = vec![u32::MAX; usize::from(max_track) + 1];
        let mut dict: Vec<u16> = Vec::new();
        let mut track_indices: Vec<u16> = Vec::with_capacity(len);
        let mut dense_vel = (!uniform_vel).then(|| Vec::with_capacity(len));
        for (i, n) in notes.iter().enumerate() {
            starts.set_raw(i, n.start_tick - min_start);
            let gate = n.end_tick.wrapping_sub(n.start_tick);
            if gate_plan == 0 {
                gate_data.set_raw(i, gate);
            } else {
                let max_fit = if gate_plan == 8 {
                    u32::from(u8::MAX)
                } else {
                    u32::from(u16::MAX)
                };
                if gate <= max_fit {
                    gate_data.set_raw(i, gate);
                } else {
                    gate_data.set_raw(i, 0);
                    gate_exceptions.push(((i as u64) << 32) | u64::from(gate));
                }
            }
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
            Some(vels) => VelocityColumn::from_values(&vels, &vel_counts),
            None => VelocityColumn::Uniform(vel0),
        };
        let gates = if gate_plan == 0 {
            GateColumn::Fixed(gate_data)
        } else {
            let pages = GateColumn::build_pages(len, &gate_exceptions);
            GateColumn::Except {
                base_width: gate_plan,
                data: gate_data,
                exceptions: gate_exceptions,
                pages,
            }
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
        self.gates.insert(index, gate, old_len);
        self.tracks.insert(index, note.track);
        self.velocities.insert(index, note.velocity, old_len);
        self.ids.insert(index, note.id);
    }

    pub(crate) fn remove(&mut self, index: usize) -> Note {
        let note = self.get(index);
        let old_len = self.len();
        self.ids.remove(index);
        self.starts.remove(index);
        self.gates.remove(index, old_len);
        self.tracks.remove(index);
        self.velocities.remove(index, old_len);
        note
    }

    /// 原位替换一个位置（可改变 start_tick；不负责重新排序）。
    pub(crate) fn set(&mut self, index: usize, note: Note) {
        debug_assert!(index < self.len());
        self.ids[index] = note.id;
        if !self.starts.set_value(index, note.start_tick) {
            self.rebuild_starts_with(index, note.start_tick);
        }
        let len = self.len();
        self.gates
            .set(index, note.end_tick.wrapping_sub(note.start_tick), len);
        self.tracks.set(index, note.track);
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
        match &self.gates {
            GateColumn::Fixed(data) => {
                bytes += data.words.capacity() * std::mem::size_of::<u64>();
            }
            GateColumn::Except {
                data,
                exceptions,
                pages,
                ..
            } => {
                bytes += data.words.capacity() * std::mem::size_of::<u64>();
                bytes += exceptions.capacity() * std::mem::size_of::<u64>();
                bytes += pages.capacity() * std::mem::size_of::<u32>();
            }
        }
        bytes += self.tracks.dict.capacity() * std::mem::size_of::<u16>();
        bytes += self.tracks.data.words.capacity() * std::mem::size_of::<u64>();
        match &self.velocities {
            VelocityColumn::Uniform(_) => {}
            VelocityColumn::Sparse {
                exceptions, pages, ..
            } => {
                bytes += exceptions.capacity() * std::mem::size_of::<u32>();
                bytes += pages.capacity() * std::mem::size_of::<u32>();
            }
            VelocityColumn::Palette { dict, data } => {
                bytes += dict.capacity();
                bytes += data.words.capacity() * std::mem::size_of::<u64>();
            }
            VelocityColumn::Dense(v) => bytes += v.capacity(),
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
        match &chunk.gates {
            GateColumn::Fixed(data) => {
                assert!(data.width() <= 6, "gates width={}", data.width());
            }
            other => panic!("短长度测试块应走 Fixed gate，实际 {other:?}"),
        }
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
    #[test]
    fn velocity_column_picks_sparse_palette_dense() {
        // 绝大多数同值 + 少量例外：Sparse 且存储开销近似只和例外数相关。
        let mut notes: Vec<Note> = (0..65_536u32).map(|i| note(i, i, i + 10, 4, 0)).collect();
        for i in [5usize, 65_000, 65_535] {
            notes[i].velocity = 16;
        }
        let chunk = NoteChunk::from_notes(&notes);
        let vel_bytes = match &chunk.velocities {
            VelocityColumn::Sparse {
                exceptions, pages, ..
            } => {
                exceptions.capacity() * std::mem::size_of::<u32>()
                    + pages.capacity() * std::mem::size_of::<u32>()
            }
            other => panic!("应为 Sparse，实际 {other:?}"),
        };
        assert!(
            vel_bytes < 2000,
            "Sparse 力度列应远小于 dense(64KB)，实际 {vel_bytes}B"
        );
        assert_eq!(collect(&chunk), notes);

        // 两种常用力度交替：Palette 1 bit/音符，不应退化成 Dense。
        let notes: Vec<Note> = (0..65_536u32)
            .map(|i| note(i, i, i + 20, if i % 2 == 0 { 4 } else { 16 }, 0))
            .collect();
        let chunk = NoteChunk::from_notes(&notes);
        match &chunk.velocities {
            VelocityColumn::Palette { dict, data } => {
                assert_eq!(dict.as_slice(), &[4, 16]);
                assert_eq!(data.width(), 1);
            }
            other => panic!("应为 Palette，实际 {other:?}"),
        }
        assert_eq!(collect(&chunk), notes);

        // 1..=16 的常用低力度集合：字典 + 4 bit 索引。
        let notes: Vec<Note> = (0..65_536u32)
            .map(|i| note(i, i, i + 30, 1 + (i % 16) as u8, 0))
            .collect();
        let chunk = NoteChunk::from_notes(&notes);
        match &chunk.velocities {
            VelocityColumn::Palette { dict, data } => {
                assert_eq!(dict.len(), 16);
                assert_eq!(data.width(), 4);
            }
            other => panic!("应为 Palette，实际 {other:?}"),
        }
        assert_eq!(collect(&chunk), notes);

        // 全 256 种力度：Palette 宽 8bit + 字典比 Dense 更贵，应选 Dense。
        let notes: Vec<Note> = (0..65_536u32)
            .map(|i| note(i, i, i + 40, (i % 256) as u8, 0))
            .collect();
        let chunk = NoteChunk::from_notes(&notes);
        assert!(matches!(chunk.velocities, VelocityColumn::Dense(_)));
        assert_eq!(collect(&chunk), notes);
    }

    #[test]
    fn velocity_column_mode_transitions_are_lossless() {
        let mut notes: Vec<Note> = (0..1000u32).map(|i| note(i, i, i + 5, 16, 0)).collect();
        let mut chunk = NoteChunk::from_notes(&notes);
        assert!(matches!(chunk.velocities, VelocityColumn::Uniform(16)));
        // Uniform -> Sparse
        let mut n = notes[17];
        n.velocity = 4;
        chunk.set(17, n);
        notes[17].velocity = 4;
        assert!(matches!(chunk.velocities, VelocityColumn::Sparse { .. }));
        assert_eq!(collect(&chunk), notes);
        // Sparse 插入/删除/设置
        let ins = note(999, 0, 0, 64, 0);
        chunk.insert(3, ins);
        notes.insert(3, ins);
        chunk.remove(17);
        notes.remove(17);
        let mut n = notes[2];
        n.velocity = 16;
        chunk.set(2, n);
        notes[2].velocity = 16;
        assert_eq!(collect(&chunk), notes);
        // 逐步把大量值改成 4，超出 Sparse/Dense 门限后仍一致
        for i in (0..100).step_by(2) {
            let mut n = notes[i];
            n.velocity = 4;
            chunk.set(i, n);
            notes[i].velocity = 4;
        }
        assert_eq!(collect(&chunk), notes);
        // Palette 路径的改值与插删
        let mut pnotes: Vec<Note> = (0..2000u32)
            .map(|i| note(i, i, i + 9, if i % 2 == 0 { 4 } else { 16 }, 0))
            .collect();
        let mut p = NoteChunk::from_notes(&pnotes);
        assert!(matches!(p.velocities, VelocityColumn::Palette { .. }));
        let mut n = pnotes[10];
        n.velocity = 100;
        p.set(10, n);
        pnotes[10].velocity = 100;
        let ins = note(12345, 0, 0, 127, 0);
        p.insert(5, ins);
        pnotes.insert(5, ins);
        p.remove(11);
        pnotes.remove(11);
        assert_eq!(collect(&p), pnotes);
    }
    #[test]
    fn gate_column_picks_exception_modes_and_transitions_losslessly() {
        // 大多数短 gate + 少量 >255：应选 8-bit 基础列 + 例外表。
        let make = |rare_gate: u32| -> Vec<Note> {
            (0..65_536u32)
                .map(|i| {
                    let gate = if i % 1024 == 7 {
                        rare_gate
                    } else {
                        10 + (i % 50)
                    };
                    note(i, i * 2, i * 2 + gate, 100, 0)
                })
                .collect()
        };
        let notes = make(500);
        let chunk = NoteChunk::from_notes(&notes);
        match &chunk.gates {
            GateColumn::Except { base_width, .. } => assert_eq!(*base_width, 8),
            other => panic!("应选 Except(8)，实际 {other:?}"),
        }
        assert_eq!(collect(&chunk), notes);

        // 大多 gate≈1000 + 少量 >65535：应选 16-bit 基础列 + 例外表。
        let notes16: Vec<Note> = (0..65_536u32)
            .map(|i| {
                let gate = if i == 12 { 70_000 } else { 1_000 + (i % 100) };
                note(i, i * 3, i * 3 + gate, 100, 0)
            })
            .collect();
        let chunk16 = NoteChunk::from_notes(&notes16);
        match &chunk16.gates {
            GateColumn::Except { base_width, .. } => assert_eq!(*base_width, 16),
            other => panic!("应选 Except(16)，实际 {other:?}"),
        }
        assert_eq!(collect(&chunk16), notes16);

        // 大量 gate 超过 255：例外表不如固定位宽，应回到 Fixed。
        let many_long: Vec<Note> = (0..65_536u32)
            .map(|i| note(i, i, i + 300 + (i % 7), 100, 0))
            .collect();
        let chunk_long = NoteChunk::from_notes(&many_long);
        assert!(matches!(chunk_long.gates, GateColumn::Fixed(_)));
        assert_eq!(collect(&chunk_long), many_long);

        // 编辑：例外改短、插删、增加到触发转 Fixed，全量对拍。
        let mut chunk = chunk;
        let mut notes = notes;
        let mut n = notes[7];
        n.end_tick = n.start_tick + 12;
        chunk.set(7, n);
        notes[7].end_tick = n.end_tick;
        assert_eq!(collect(&chunk), notes);

        let ins = note(999_999, 12, 12 + 700, 100, 0);
        chunk.insert(7, ins);
        notes.insert(7, ins);
        chunk.remove(20);
        notes.remove(20);
        assert_eq!(collect(&chunk), notes);

        // 把一个普通值设成超长例外，再改回短值。
        let mut n = notes[3];
        n.end_tick = n.start_tick + 90_000;
        chunk.set(3, n);
        notes[3].end_tick = n.end_tick;
        assert_eq!(collect(&chunk), notes);
        n.end_tick = n.start_tick + 5;
        chunk.set(3, n);
        notes[3].end_tick = n.end_tick;
        assert_eq!(collect(&chunk), notes);

        // 把大量音符改长，应触发自动转 Fixed 且保持值不变。
        for i in (0..65_536usize).step_by(4) {
            if i >= notes.len() {
                break;
            }
            let mut n = notes[i];
            n.end_tick = n.start_tick + 500;
            chunk.set(i, n);
            notes[i].end_tick = n.end_tick;
        }
        assert_eq!(collect(&chunk), notes);
        assert_eq!(
            chunk.max_end(),
            notes.iter().map(|n| n.end_tick).max().unwrap()
        );
    }
}
