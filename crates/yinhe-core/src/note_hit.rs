//! 音符命中查询：tick 窗口 + 候选打分。
//!
//! 桌面 PR 与移动端 PR 的命中入口各自做像素换算、轨道作用域与边缘模式判定，
//! 但「在按下点附近找哪些音符、选哪一个」必须只有一份实现，否则两端会在
//! 长音、相邻音符、外扩容差上分叉（历史上桌面取第一个、移动端取最近）。
//!
//! 本模块只依赖 tick 与调用方给的闭包：
//! - 候选范围由 `pad_ticks` 决定（tick 窗口，`key_notes_in_range` 内部还会按
//!   最长音符向左放宽，长音不会漏）；
//! - 像素映射 `x_of` 与指针位置由端上提供；
//! - 作用域（轨道/可见/锁定）与纵向行判定由 `accept` 闭包决定；
//! - 打分 = 指针到音符水平区间的距离，超出 `pad_px` 丢弃，取最小；
//!   距离相同时保留先遍历到的（桌面 `pad_px = 0` 时即「第一个包含点的音符」）。

use yinhe_types::{Note, NoteSource};

/// 在 `key` 上找离 `pointer_x` 最近的可编辑音符。
///
/// 返回 `(音符, 水平距离)`。调用方用返回的音符自行计算边缘/移动模式：
/// 桌面按固定 6px，移动端按 `min(EDGE, 宽度/3)`，这是有意保留的端上差异。
#[allow(clippy::too_many_arguments)] // 跨端共享命中契约：几何参数显式传入，避免引入额外上下文结构
pub fn best_note_hit(
    source: &dyn NoteSource,
    key: u8,
    tick: u32,
    pad_ticks: u32,
    mut accept: impl FnMut(&Note) -> bool,
    x_of: impl Fn(u32) -> f32,
    pointer_x: f32,
    pad_px: f32,
) -> Option<(&Note, f32)> {
    let t = i64::from(tick);
    let pad = i64::from(pad_ticks);
    let lo = tick.saturating_sub(pad_ticks);
    let hi = tick.saturating_add(pad_ticks).saturating_add(1);
    let mut best: Option<(&Note, f32)> = None;
    for note in source.key_notes_in_range(key, lo, hi) {
        let start = i64::from(note.start_tick);
        let end = i64::from(note.end_tick);
        // tick 窗口外（含外扩容差）直接跳过；避免长音被 max_note_len 左扩带进来。
        if start > t.saturating_add(pad) || end < t.saturating_sub(pad) {
            continue;
        }
        if !accept(note) {
            continue;
        }
        let x0 = x_of(note.start_tick);
        let x1 = x_of(note.end_tick);
        let dist = if pointer_x < x0 {
            x0 - pointer_x
        } else if pointer_x > x1 {
            pointer_x - x1
        } else {
            0.0
        };
        if dist > pad_px {
            continue;
        }
        if best.is_none_or(|(_, best_dist)| dist < best_dist) {
            best = Some((note, dist));
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_types::NoteBucket;

    struct MockSource {
        bucket: NoteBucket,
    }

    impl NoteSource for MockSource {
        fn key_notes(&self, key: u8) -> &NoteBucket {
            if key == 60 {
                &self.bucket
            } else {
                static EMPTY: std::sync::LazyLock<NoteBucket> =
                    std::sync::LazyLock::new(NoteBucket::default);
                &EMPTY
            }
        }

        fn duration(&self) -> f64 {
            0.0
        }
    }

    fn note(id: u32, start: u32, end: u32) -> Note {
        Note {
            id,
            start_tick: start,
            end_tick: end,
            velocity: 100,
            track: 0,
        }
    }

    fn source(notes: Vec<Note>) -> MockSource {
        MockSource {
            bucket: NoteBucket::from_sorted(notes),
        }
    }

    /// 桌面配置：无 tick/像素外扩，取第一个包含点的音符。
    #[test]
    fn desktop_config_returns_first_containing_note() {
        let src = source(vec![note(1, 100, 200), note(2, 100, 200)]);
        let hit = best_note_hit(&src, 60, 150, 0, |_| true, |t| t as f32, 150.0, 0.0);
        assert_eq!(
            hit.map(|(n, _)| n.id),
            Some(1),
            "距离同为 0 时保留先遍历到的"
        );
        // 指针落在间隙：pad_px = 0 时不应命中。
        let miss = best_note_hit(&src, 60, 150, 0, |_| true, |t| t as f32, 250.0, 0.0);
        assert!(miss.is_none());
    }

    /// 移动端配置：带像素外扩，取最近的那个，而不是先遍历到的。
    #[test]
    fn mobile_config_picks_nearest_with_padding() {
        let src = source(vec![note(1, 100, 200), note(2, 210, 300)]);
        // 指针在 206（两音之间），外扩 10px：都在范围内，离 2 更近（4 vs 6）。
        let hit = best_note_hit(&src, 60, 206, 20, |_| true, |t| t as f32, 206.0, 10.0);
        assert_eq!(hit.map(|(n, _)| n.id), Some(2));
        // 外扩外的音符被丢弃。
        let miss = best_note_hit(&src, 60, 206, 20, |_| true, |t| t as f32, 400.0, 10.0);
        assert!(miss.is_none());
    }

    /// 长音：起点远早于按下点，仍应命中（依赖 key_notes_in_range 的左扩）。
    #[test]
    fn long_note_starting_before_pointer_is_hit() {
        let src = source(vec![note(7, 0, 1_000)]);
        let hit = best_note_hit(&src, 60, 800, 0, |_| true, |t| t as f32, 800.0, 0.0);
        assert_eq!(hit.map(|(n, _)| n.id), Some(7));
    }

    /// 作用域由闭包决定：被拒绝的音符即使几何命中也不返回。
    #[test]
    fn accept_closure_filters_scope() {
        let src = source(vec![note(1, 100, 200)]);
        let hit = best_note_hit(&src, 60, 150, 0, |n| n.track == 3, |t| t as f32, 150.0, 0.0);
        assert!(hit.is_none(), "轨道作用域外不命中");
    }
}
