//! 音高轴布局（PitchLayout）：键数（88/128/256）、起始键、工作调式与显示模式。
//!
//! 布局把实际 MIDI 键域映射到等高的「行」：
//! - 全部（Chromatic）/ 高亮（Highlight）：键域内每个半音占一行；
//! - 音阶（Scale）：只保留工作调式调内音，每行一个音阶成员，调外音不占行、不可命中。
//!
//! 行高统一为 1 单位（像素换算由调用方乘 `key_height`），不再有细条行。
//! 最多 256 个键，布局在构造时一次生成双向映射表，单点查询 O(1)。

use crate::metadata::ScaleType;

/// 88 键钢琴的最低键：A0 = 21。
pub const PIANO88_START: u16 = 21;

/// 隐藏键（没有可见行）的行号哨兵；有效行号最大 255。
pub const HIDDEN_ROW: u16 = u16::MAX;

/// 256 位键集合（按键号索引，最多支持 0..=255）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct KeySet {
    bits: [u64; 4],
}

impl KeySet {
    pub const EMPTY: Self = Self { bits: [0; 4] };
    pub const ALL: Self = Self {
        bits: [u64::MAX; 4],
    };

    #[inline]
    pub fn insert(&mut self, key: u8) {
        self.bits[(key >> 6) as usize] |= 1u64 << (key & 63);
    }

    #[inline]
    pub fn contains(&self, key: u8) -> bool {
        self.bits[(key >> 6) as usize] & (1u64 << (key & 63)) != 0
    }

    /// 键域 `start .. start + count` 的连续闭区间集合。
    pub fn from_range(start: u16, count: u16) -> Self {
        let mut set = Self::EMPTY;
        let end = start.saturating_add(count).min(256);
        for key in start.min(256)..end {
            set.insert(key as u8);
        }
        set
    }

    pub fn union(&self, other: &Self) -> Self {
        let mut out = *self;
        for (a, b) in out.bits.iter_mut().zip(other.bits) {
            *a |= b;
        }
        out
    }

    pub fn intersect(&self, other: &Self) -> Self {
        let mut out = *self;
        for (a, b) in out.bits.iter_mut().zip(other.bits) {
            *a &= b;
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.bits.iter().all(|&w| w == 0)
    }

    pub fn count(&self) -> u32 {
        self.bits.iter().map(|w| w.count_ones()).sum()
    }

    pub fn words(&self) -> [u64; 4] {
        self.bits
    }
}

impl IntoIterator for KeySet {
    type Item = u8;
    type IntoIter = KeySetIter;

    fn into_iter(self) -> Self::IntoIter {
        KeySetIter {
            words: self.bits,
            word: 0,
            bit: 0,
        }
    }
}

pub struct KeySetIter {
    words: [u64; 4],
    word: usize,
    bit: u32,
}

impl Iterator for KeySetIter {
    type Item = u8;

    fn next(&mut self) -> Option<u8> {
        while self.word < 4 {
            let w = self.words[self.word];
            if w == 0 {
                self.word += 1;
                self.bit = 0;
                continue;
            }
            while self.bit < 64 && (w >> self.bit) & 1 == 0 {
                self.bit += 1;
            }
            if self.bit < 64 {
                let key = (self.word * 64) as u8 + self.bit as u8;
                self.bit += 1;
                return Some(key);
            }
            self.word += 1;
            self.bit = 0;
        }
        None
    }
}

/// PR 音高显示模式：全部 / 高亮 / 音阶。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ScaleViewMode {
    /// 全部：标准半音卷帘，按半音编辑。
    #[default]
    Chromatic,
    /// 高亮：完整半音卷帘，突出调内音与主音，按半音编辑。
    Highlight,
    /// 音阶：只显示调内音，每行等高，按音级编辑。
    Scale,
}

/// 作曲工作调式：主音 + 音阶类型（保留身份，不能只靠 mask 判断变化）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WorkingScale {
    pub root: u8,
    pub scale: ScaleType,
}

impl Default for WorkingScale {
    fn default() -> Self {
        Self {
            root: 0,
            scale: ScaleType::Major,
        }
    }
}

impl WorkingScale {
    pub const C_MAJOR: Self = Self {
        root: 0,
        scale: ScaleType::Major,
    };

    #[inline]
    pub fn pitch_classes(&self) -> u16 {
        self.scale.pitch_classes(self.root % 12)
    }

    #[inline]
    pub fn in_scale(&self, key: u16) -> bool {
        self.pitch_classes() & (1u16 << (key % 12)) != 0
    }

    #[inline]
    pub fn is_root(&self, key: u16) -> bool {
        key % 12 == u16::from(self.root % 12)
    }
}

/// 音高移动变换（拖动预览 / 落点提交 / 撤销重放共用的唯一规则）。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PitchShift {
    /// 半音位移（全部/高亮模式，或显式半音/八度命令）。
    Semitones(i32),
    /// 按音阶行等差移动（音阶模式）：冻结手势开始时的布局与行差。
    Rows {
        layout: PitchLayout,
        delta_rows: i32,
    },
}

impl PitchShift {
    #[inline]
    pub fn is_zero(&self) -> bool {
        match self {
            Self::Semitones(d) => *d == 0,
            Self::Rows { delta_rows, .. } => *delta_rows == 0,
        }
    }

    /// 展示/比较用的位移量（半音数或行数）。
    #[inline]
    pub fn amount(&self) -> i32 {
        match self {
            Self::Semitones(d) => *d,
            Self::Rows { delta_rows, .. } => *delta_rows,
        }
    }

    #[inline]
    pub fn map_key(&self, key: u8) -> u8 {
        match self {
            Self::Semitones(d) => (key as i32 + d).clamp(0, crate::MAX_KEY as i32) as u8,
            Self::Rows { layout, delta_rows } => {
                let Some(row) = layout.key_to_row(u16::from(key)) else {
                    return key;
                };
                let max_row = layout.row_count().saturating_sub(1) as i32;
                let target = (row as i32 + delta_rows).clamp(0, max_row) as u16;
                layout.row_to_key(target).map_or(key, |k| k as u8)
            }
        }
    }

    /// 该位移对 `key` 是否精确无夹取（用于撤销回退判定）。
    pub fn is_exact(&self, key: u8) -> bool {
        match self {
            Self::Semitones(d) => {
                let k = key as i32 + d;
                (0..=crate::MAX_KEY as i32).contains(&k)
            }
            Self::Rows { layout, delta_rows } => {
                let Some(row) = layout.key_to_row(u16::from(key)) else {
                    return false;
                };
                let max_row = layout.row_count().saturating_sub(1) as i32;
                let target = row as i32 + delta_rows;
                (0..=max_row).contains(&target)
            }
        }
    }

    /// 缩放选框键范围，使其跟随本次位移。
    pub fn offset_key_range(&self, key_lo: u8, key_hi: u8) -> (u8, u8) {
        match self {
            Self::Semitones(d) => {
                let (lo, hi) = (key_lo.min(key_hi) as i32, key_lo.max(key_hi) as i32);
                let lo = (lo + d).clamp(0, crate::MAX_KEY as i32) as u8;
                let hi = (hi + d).clamp(0, crate::MAX_KEY as i32) as u8;
                (lo.min(hi), lo.max(hi))
            }
            Self::Rows { layout, delta_rows } => {
                layout.shift_key_range_rows(key_lo, key_hi, *delta_rows)
            }
        }
    }
}

/// 音高轴布局（按行等高）。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PitchLayout {
    /// 起始键（88 键 = 21，其余 = 0）。
    pub start: u16,
    /// 键数（88 / 128 / 256）。
    pub count: u16,
    /// 显示模式。
    pub mode: ScaleViewMode,
    /// 工作调式。
    pub working: WorkingScale,
    /// 绝对 MIDI 键 → 行号；隐藏键 = [`HIDDEN_ROW`]。
    key_to_row: Box<[u16; 256]>,
    /// 行号 → 绝对 MIDI 键（升序，长度 = 行数）。
    row_to_key: Vec<u16>,
    /// 可编辑键集合 = 可见键集合。
    editable: KeySet,
}

impl Default for PitchLayout {
    fn default() -> Self {
        Self::for_key_count(128)
    }
}

impl PitchLayout {
    /// 按键数构造，全部模式 + C 大调。
    pub fn for_key_count(count: u16) -> Self {
        Self::new(count, WorkingScale::default(), ScaleViewMode::Chromatic)
    }

    /// 按当前显示模式与工作调式构造布局，O(键数)。
    pub fn new(count: u16, working: WorkingScale, mode: ScaleViewMode) -> Self {
        let start = if count == 88 { PIANO88_START } else { 0 };
        let count = count.min(256 - start.min(256)).max(1);
        let end = start.saturating_add(count).saturating_sub(1);
        let mask = working.pitch_classes();
        let mut key_to_row = Box::new([HIDDEN_ROW; 256]);
        let mut row_to_key = Vec::with_capacity(count as usize);
        let mut editable = KeySet::EMPTY;
        for key in start..=end {
            let visible = match mode {
                ScaleViewMode::Chromatic | ScaleViewMode::Highlight => true,
                ScaleViewMode::Scale => mask & (1u16 << (key % 12)) != 0,
            };
            if visible {
                let row = row_to_key.len() as u16;
                key_to_row[key as usize] = row;
                row_to_key.push(key);
                editable.insert(key as u8);
            }
        }
        Self {
            start,
            count,
            mode,
            working,
            key_to_row,
            row_to_key,
            editable,
        }
    }

    #[inline]
    pub fn end(&self) -> u16 {
        self.start.saturating_add(self.count).saturating_sub(1)
    }

    #[inline]
    pub fn row_count(&self) -> u16 {
        self.row_to_key.len() as u16
    }

    /// 几何身份哈希（只含影响行坐标/可见性的字段；忽略工作调式与显示模式身份，
    /// 避免仅改主音/高亮切换时无谓刷新 GPU 层与剔除状态）。
    pub fn geometry_hash(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.start.hash(&mut h);
        self.count.hash(&mut h);
        self.key_to_row.hash(&mut h);
        self.row_to_key.hash(&mut h);
        h.finish()
    }

    /// 几何是否完全一致（行到键、键到行、键域均相同；忽略模式/主音身份）。
    pub fn same_geometry(&self, other: &Self) -> bool {
        self.start == other.start
            && self.count == other.count
            && self.row_to_key == other.row_to_key
            && *self.key_to_row == *other.key_to_row
    }

    /// 键 → 行号；键不在键域内或在该显示模式下隐藏时返回 `None`。
    #[inline]
    pub fn key_to_row(&self, key: u16) -> Option<u16> {
        let row = *self.key_to_row.get(key as usize)?;
        (row != HIDDEN_ROW).then_some(row)
    }

    /// 行号 → 键。
    #[inline]
    pub fn row_to_key(&self, row: u16) -> Option<u16> {
        self.row_to_key.get(row as usize).copied()
    }

    #[inline]
    pub fn is_visible_key(&self, key: u16) -> bool {
        self.key_to_row(key).is_some()
    }

    /// 可编辑键集合（键域 ∩ 当前可见键）。
    #[inline]
    pub fn editable_keys(&self) -> KeySet {
        self.editable
    }

    #[inline]
    pub fn is_editable_key(&self, key: u16) -> bool {
        key < 256 && self.editable.contains(key as u8)
    }

    #[inline]
    pub fn in_scale(&self, key: u16) -> bool {
        self.working.in_scale(key)
    }

    #[inline]
    pub fn is_root(&self, key: u16) -> bool {
        self.working.is_root(key)
    }

    /// 按升序迭代全部可见键（真实 MIDI 键号）。
    pub fn visible_keys(&self) -> impl Iterator<Item = u16> + '_ {
        self.row_to_key.iter().copied()
    }

    /// 按升序迭代 `[lo, hi]` 内的可见键。
    pub fn visible_keys_in(&self, lo: u8, hi: u8) -> impl DoubleEndedIterator<Item = u16> + '_ {
        let lo = u16::from(lo);
        let hi = u16::from(hi);
        let a = self.row_to_key.partition_point(|&k| k < lo);
        let b = self.row_to_key.partition_point(|&k| k <= hi);
        self.row_to_key[a..b].iter().copied()
    }

    /// 距 `key` 最近的可见键；等距取低音。
    pub fn nearest_visible_key(&self, key: u16) -> u16 {
        let mut best: Option<(u16, u16)> = None; // (key, distance)
        for &k in &self.row_to_key {
            let dist = k.abs_diff(key);
            match best {
                Some((_, bd)) if dist >= bd => {}
                _ => best = Some((k, dist)),
            }
        }
        best.map(|(k, _)| k).unwrap_or(self.start)
    }

    /// 隐藏键渲染兜底：返回最近可见键对应的行（隐藏键不应参与命中/绘制）。
    #[inline]
    fn row_for_render(&self, key: u16) -> u16 {
        if let Some(row) = self.key_to_row(key) {
            return row;
        }
        let nearest = self.nearest_visible_key(key);
        self.key_to_row(nearest).unwrap_or(0)
    }

    /// 全部行占据的单位高度（每行 1 单位）。
    #[inline]
    pub fn total_units(&self) -> f32 {
        self.row_count() as f32
    }

    /// 把键范围 `[key_lo, key_hi]` 内的可见行整体平移 `delta_rows` 后的新键范围。
    pub fn shift_key_range_rows(&self, key_lo: u8, key_hi: u8, delta_rows: i32) -> (u8, u8) {
        let (lo, hi) = (key_lo.min(key_hi), key_lo.max(key_hi));
        let mut keys = self.visible_keys_in(lo, hi);
        let Some(first) = keys.next() else {
            return (lo, hi);
        };
        let last = keys.next_back().unwrap_or(first);
        let max_row = self.row_count().saturating_sub(1) as i32;
        let r0 = self.key_to_row(first).unwrap_or(0) as i32;
        let r1 = self.key_to_row(last).unwrap_or(0) as i32;
        let t0 = (r0 + delta_rows).clamp(0, max_row) as u16;
        let t1 = (r1 + delta_rows).clamp(0, max_row) as u16;
        let k0 = self.row_to_key(t0).unwrap_or(first) as u8;
        let k1 = self.row_to_key(t1).unwrap_or(last) as u8;
        (k0.min(k1), k0.max(k1))
    }

    /// 横向：`key` 行顶像素 y（相对内容区顶部；高音在上）。
    pub fn key_to_y(&self, key: u16, key_height: f32, scroll_y: f32) -> f32 {
        let row = self.row_for_render(key) as f32;
        (self.row_count() as f32 - 1.0 - row) * key_height - scroll_y
    }

    /// 横向：像素 y → 落点行的真实 MIDI 键。
    pub fn y_to_key(&self, y: f32, key_height: f32, scroll_y: f32) -> u16 {
        let rows = self.row_count();
        if key_height <= 0.0 || rows == 0 {
            return self.start;
        }
        let total = rows as f32 * key_height;
        let target = (total - scroll_y - y) / key_height;
        // 行边界归下方那一行（与旧 `ceil - 1` 语义一致）。
        let row = if target <= 0.0 {
            0
        } else if target >= rows as f32 {
            rows - 1
        } else {
            ((target.ceil() as i64) - 1).clamp(0, rows as i64 - 1) as u16
        };
        self.row_to_key[row as usize]
    }

    /// 纵向：`key` 行左缘像素 x（相对内容区左缘；低音在左）。
    pub fn key_to_x(&self, key: u16, key_height: f32, scroll_x: f32) -> f32 {
        let row = self.row_for_render(key) as f32;
        row * key_height - scroll_x
    }

    /// 纵向：像素 x → 落点行的真实 MIDI 键。
    pub fn x_to_key(&self, x: f32, key_height: f32, scroll_x: f32) -> u16 {
        let rows = self.row_count();
        if key_height <= 0.0 || rows == 0 {
            return self.start;
        }
        let target = (x + scroll_x) / key_height;
        let row = if target <= 0.0 {
            0
        } else if target >= rows as f32 {
            rows - 1
        } else {
            ((target.floor() as i64).clamp(0, rows as i64 - 1)) as u16
        };
        self.row_to_key[row as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c_major() -> WorkingScale {
        WorkingScale::C_MAJOR
    }

    #[test]
    fn chromatic_roundtrip_both_orientations() {
        let layout = PitchLayout::default();
        assert_eq!(layout.row_count(), 128);
        assert_eq!(layout.total_units(), 128.0);
        assert_eq!(layout.key_to_y(60, 12.0, 0.0), 128.0 * 12.0 - 61.0 * 12.0);
        assert_eq!(
            layout.y_to_key(layout.key_to_y(60, 12.0, 0.0) + 6.0, 12.0, 0.0),
            60
        );
        for key in 0..=127u16 {
            assert!(layout.is_visible_key(key));
            assert_eq!(layout.key_to_row(key), Some(key));
            assert_eq!(layout.row_to_key(key), Some(key));
            let cy = layout.key_to_y(key, 12.0, 0.0);
            assert_eq!(layout.y_to_key(cy + 6.0, 12.0, 0.0), key);
            let cx = layout.key_to_x(key, 12.0, 0.0);
            assert_eq!(layout.x_to_key(cx + 6.0, 12.0, 0.0), key);
        }
    }

    #[test]
    fn scale_mode_hides_out_of_scale_keys_and_uses_equal_rows() {
        let layout = PitchLayout::new(128, c_major(), ScaleViewMode::Scale);
        // C 大调每八度 7 行，调外音没有行号。
        assert_eq!(layout.row_count(), 128 * 7 / 12 + 1); // C-1..G9 含首尾 C/B
        assert_eq!(layout.key_to_row(60), Some(35)); // C4: 5 个八度 × 7
        assert_eq!(layout.key_to_row(61), None); // C#4 隐藏
        assert_eq!(layout.key_to_row(62), Some(36)); // D4
        assert_eq!(layout.row_to_key(35), Some(60));
        assert!(!layout.is_editable_key(61));
        assert!(layout.is_editable_key(62));
        assert!(layout.is_root(60));
        assert!(!layout.is_root(62));
        // 隐藏键不可反查。
        assert_eq!(layout.row_to_key(layout.row_count()), None);
    }

    #[test]
    fn scale_mode_roundtrip_every_visible_key() {
        for count in [88u16, 128, 256] {
            for root in 0..12u8 {
                for scale in [
                    ScaleType::Major,
                    ScaleType::NaturalMinor,
                    ScaleType::MajorPentatonic,
                    ScaleType::Blues,
                    ScaleType::WholeTone,
                ] {
                    let working = WorkingScale { root, scale };
                    let layout = PitchLayout::new(count, working, ScaleViewMode::Scale);
                    assert!(layout.row_count() > 0);
                    for key in layout.start..=layout.end() {
                        let visible = working.in_scale(key);
                        assert_eq!(layout.is_visible_key(key), visible);
                        if !visible {
                            continue;
                        }
                        let row = layout.key_to_row(key).expect("visible key has row");
                        assert_eq!(layout.row_to_key(row), Some(key));
                        let cy = layout.key_to_y(key, 10.0, 13.0);
                        assert_eq!(layout.y_to_key(cy + 5.0, 10.0, 13.0), key);
                        let cx = layout.key_to_x(key, 10.0, 7.0);
                        assert_eq!(layout.x_to_key(cx + 5.0, 10.0, 7.0), key);
                    }
                    // 所有可见键是真实键号的升序列表，行高均为 1。
                    let rows: Vec<_> = layout.visible_keys().collect();
                    assert!(rows.windows(2).all(|w| w[0] < w[1]));
                    assert_eq!(rows.len(), layout.row_count() as usize);
                    assert_eq!(layout.total_units(), layout.row_count() as f32);
                }
            }
        }
    }

    #[test]
    fn pentatonic_has_five_rows_per_octave() {
        let working = WorkingScale {
            root: 0,
            scale: ScaleType::MajorPentatonic,
        };
        let layout = PitchLayout::new(128, working, ScaleViewMode::Scale);
        // C-1(0) 到 B9(127) 共 10 个完整八度 + C 起 8 键。
        let in_first_octave = (0..12).filter(|&k| working.in_scale(k)).count();
        assert_eq!(in_first_octave, 5);
        let per_octave = (60..72).filter(|&k| working.in_scale(k)).count();
        assert_eq!(per_octave, 5);
        assert_eq!(layout.row_to_key(layout.key_to_row(60).unwrap()), Some(60));
        assert_eq!(
            layout.key_to_row(60).unwrap() - layout.key_to_row(48).unwrap(),
            5
        );
    }

    #[test]
    fn working_scale_identity_is_kept_even_with_same_mask() {
        let c_major = PitchLayout::new(
            128,
            WorkingScale {
                root: 0,
                scale: ScaleType::Major,
            },
            ScaleViewMode::Scale,
        );
        let a_minor = PitchLayout::new(
            128,
            WorkingScale {
                root: 9,
                scale: ScaleType::NaturalMinor,
            },
            ScaleViewMode::Scale,
        );
        assert_eq!(c_major.editable_keys(), a_minor.editable_keys());
        assert_ne!(c_major, a_minor);
        assert_ne!(c_major.working, a_minor.working);
        // 行位置不变，仅主音与音级改变。
        assert_eq!(c_major.key_to_row(60), a_minor.key_to_row(60));
        assert!(c_major.is_root(60));
        assert!(a_minor.is_root(57));
    }

    #[test]
    fn highlight_mode_shows_and_edits_all_semitones() {
        let layout = PitchLayout::new(128, c_major(), ScaleViewMode::Highlight);
        assert_eq!(layout.row_count(), 128);
        assert!(layout.is_visible_key(61));
        assert!(layout.is_editable_key(61));
        assert!(layout.in_scale(60));
        assert!(!layout.in_scale(61));
    }

    #[test]
    fn piano88_starts_at_a0_and_ends_at_c8() {
        let layout = PitchLayout::for_key_count(88);
        assert_eq!(layout.start, PIANO88_START);
        assert_eq!(layout.end(), 108);
        assert_eq!(layout.total_units(), 88.0);
        assert_eq!(layout.key_to_row(21), Some(0));
        assert_eq!(layout.key_to_row(108), Some(87));
        // 88 键音阶布局从 A0 开始，A 是可见键（C 大调第 6 级）。
        let scale = PitchLayout::new(88, c_major(), ScaleViewMode::Scale);
        assert_eq!(scale.row_to_key(0), Some(21));
        assert!(scale.is_editable_key(21));
        assert!(!scale.is_editable_key(22)); // A#0 隐藏
        assert_eq!(scale.row_to_key(scale.row_count() - 1), Some(108));
    }

    #[test]
    fn nearest_visible_key_ties_pick_lower() {
        let layout = PitchLayout::new(128, c_major(), ScaleViewMode::Scale);
        // C#4(61) 等距 C4(60)/D4(62) → 取低音 C4。
        assert_eq!(layout.nearest_visible_key(61), 60);
        // 域外低音取首个可见键。
        assert_eq!(layout.nearest_visible_key(0), 0);
        assert_eq!(layout.nearest_visible_key(255), 127); // 128 键域外取最高可见键 G9
    }

    #[test]
    fn key_set_range_and_iteration() {
        let set = KeySet::from_range(21, 88);
        assert_eq!(set.count(), 88);
        assert!(set.contains(21));
        assert!(set.contains(108));
        assert!(!set.contains(20));
        assert!(!set.contains(109));
        let keys: Vec<u8> = set.into_iter().collect();
        assert_eq!(keys.len(), 88);
        assert_eq!(keys[0], 21);
        assert_eq!(keys[87], 108);
    }
}
