use crate::note::TimeSigEvent;

/// Format seconds as `mm:ss.ms` (e.g. 0:00.000).
pub fn format_time(seconds: f64) -> String {
    let mins = (seconds / 60.0) as u32;
    let secs = (seconds % 60.0) as u32;
    let ms = ((seconds % 1.0) * 1000.0) as u32;
    format!("{}:{:02}.{:03}", mins, secs, ms)
}

/// Format BPM with two decimal places (e.g. 120.00).
pub fn format_bpm(bpm: f32) -> String {
    format!("{:.2}", bpm)
}

/// 事件行用的紧凑 BPM 文本：去掉无意义的尾零（120.00 → 120、120.50 → 120.5）。
pub fn format_bpm_compact(bpm: f32) -> String {
    let text = format!("{bpm:.2}");
    let trimmed = text.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Format time signature from numerator / denominator power.
/// `denominator` is the power of 2 (e.g. 2 means 2^2 = 4).
pub fn format_time_sig(numerator: u8, denominator_power: u8) -> String {
    let denom = 2u32.pow(denominator_power as u32);
    format!("{}/{}", numerator, denom)
}

/// 解析拍号输入：中间一个标点（`/`、`.` 或 `。`），两边是数字。
///
/// 返回 `(numerator, denominator_power)`，如 `"4/4"` / `"4.4"` / `"4。4"` → `(4, 2)`。
/// 分母必须是 2 的幂（1..=64），分子 1..=64。
pub fn parse_time_sig(s: &str) -> Option<(u8, u8)> {
    let normalized = s.trim().replace('。', ".");
    let sep = normalized.find(['/', '.'])?;
    let (num_str, rest) = normalized.split_at(sep);
    let den_str = &rest[1..];
    let numerator: u32 = num_str.trim().parse().ok()?;
    let denominator: u32 = den_str.trim().parse().ok()?;
    if !(1..=64).contains(&numerator) || !(1..=64).contains(&denominator) {
        return None;
    }
    if !denominator.is_power_of_two() {
        return None;
    }
    Some((numerator as u8, denominator.ilog2() as u8))
}

/// 解析时间输入 `m:ss.mmm`（分:秒.毫秒），接受 `。` 代替 `.`。
///
/// 无冒号时按纯秒数解析；秒数部分支持小数（如 `"0:01.500"` → 1.5）。
pub fn parse_time(s: &str) -> Option<f64> {
    let normalized = s.trim().replace('。', ".");
    match normalized.split_once(':') {
        Some((m, rest)) => {
            let mins: f64 = m.trim().parse().ok()?;
            let secs: f64 = rest.trim().parse().ok()?;
            if secs < 0.0 || mins < 0.0 {
                return None;
            }
            Some(mins * 60.0 + secs)
        }
        None => {
            let secs: f64 = normalized.parse().ok()?;
            (secs >= 0.0).then_some(secs)
        }
    }
}

/// Convert tick to `bar.beat.tick_in_beat` format (all 1-indexed).
///
/// NOTE: This function assumes a single uniform time signature throughout the
/// entire project.  Use [`format_tick_bar_beat_with_time_sig`] when there are
/// time signature changes.
pub fn format_tick_bar_beat(tick: f64, ppq: u32, numerator: u8) -> String {
    let ticks_per_bar = ppq * numerator as u32;
    let bar = (tick / ticks_per_bar as f64).floor() as u32 + 1;
    let beat = ((tick % ticks_per_bar as f64) / ppq as f64).floor() as u32 + 1;
    let tick_in_beat = (tick % ppq as f64) as u32;
    format!("{}.{}.{:03}", bar, beat, tick_in_beat)
}

/// Convert tick to `bar.beat.tick_in_beat` format, correctly accounting for
/// variable (changing) time signatures by segmenting the timeline.
///
/// Uses the same segment+build logic as the time ruler so the two displays
/// always agree.
pub fn format_tick_bar_beat_with_time_sig(
    tick: f64,
    ppq: u32,
    time_sig_events: &[TimeSigEvent],
    default_num: u8,
    default_den: u8,
) -> String {
    // 不分配 segments/offsets：只累积 tick 之前已结束的完整小节数。
    // 高密度拍号事件下，时间码每帧调用也不会产生两个 Vec。
    let tick_u32 = tick.max(0.0) as u32;
    let mut seg_start = 0u32;
    let mut num = default_num;
    let mut den = default_den;
    let mut bar_offset = 0u32;
    for ev in time_sig_events {
        if ev.tick > tick_u32 {
            break;
        }
        if ev.tick > seg_start {
            let ticks_per_measure = measure_ticks(ppq, num, den).max(1);
            bar_offset = bar_offset.saturating_add((ev.tick - seg_start) / ticks_per_measure);
        }
        seg_start = ev.tick;
        num = ev.numerator;
        den = ev.denominator;
    }
    let local = tick_u32 - seg_start;

    let ticks_per_measure = measure_ticks(ppq, num, den).max(1);
    let ticks_per_beat = (ticks_per_measure / u32::from(num.max(1))).max(1);
    let bar = bar_offset + (local / ticks_per_measure) + 1;
    let beat = ((local % ticks_per_measure) / ticks_per_beat) + 1;
    // tick 字段是"拍内 tick"，必须以本段实际拍长取模（分母 ≠ 4 时拍长 ≠ ppq）。
    let tick_in_beat = local % ticks_per_beat;

    format!("{}.{}.{:03}", bar, beat, tick_in_beat)
}

/// 反向解析 `bar.beat.tick`（全 1-indexed，如 `1.1.000`）为 tick。
///
/// 与 [`format_tick_bar_beat_with_time_sig`] 对应：支持拍号变化，
/// bar 按 segment 的 bar 偏移定位。bar/beat 必须 ≥ 1，格式为三段。
pub fn parse_bar_beat_tick(
    s: &str,
    ppq: u32,
    time_sig_events: &[TimeSigEvent],
    default_num: u8,
    default_den: u8,
) -> Option<u64> {
    let parts: Vec<&str> = s.trim().split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let bar: u32 = parts[0].parse().ok()?;
    let beat: u32 = parts[1].parse().ok()?;
    let tick_part: u32 = parts[2].parse().ok()?;
    if bar == 0 || beat == 0 {
        return None;
    }
    let segments = build_time_sig_segments(time_sig_events, default_num, default_den);
    let bar_offsets = compute_bar_offsets(ppq, &segments);
    let target = bar - 1;
    let seg_idx = bar_offsets
        .partition_point(|&o| o <= target)
        .saturating_sub(1);
    let (seg_start, num, den) = segments[seg_idx];
    let measure = measure_ticks(ppq, num, den);
    let ticks_per_beat = (measure / num as u32).max(1);
    let bars_into_seg = target - bar_offsets[seg_idx];
    let total = seg_start as u64
        + bars_into_seg as u64 * measure as u64
        + (beat - 1) as u64 * ticks_per_beat as u64
        + tick_part as u64;
    Some(total)
}

/// Compute ticks per measure from time signature.
///
/// `denominator_power` is the power-of-2 encoding: 2 = quarter note (4), 3 = eighth (8), etc.
pub fn measure_ticks(tpb: u32, numerator: u8, denominator_power: u8) -> u32 {
    if numerator == 0 {
        return (tpb * 4).max(1);
    }
    let num = numerator as f64;
    let den = (1u32 << denominator_power) as f64;
    ((tpb as f64 * num / den * 4.0).round() as u32).max(1)
}

/// 多小节合并的步长倍数上限，避免无限翻倍。
const MAX_MEASURE_DIVISOR: u32 = 65_536;

/// 计算多小节合并的步长倍数。
///
/// 当 `pixels_per_measure < min_px` 时，按 2 的幂次合并相邻小节，
/// 直到合并后的间距 >= `min_px` 或达到上限（64）。
/// 返回值始终 >= 1。
///
/// 网格线和时间标尺共用此逻辑，各自传入合适的 `min_px`：
/// 网格线较细可用较小阈值，标尺 label 需要更大间距。
pub fn compute_measure_divisor(pixels_per_measure: f32, min_px: f32) -> u32 {
    if pixels_per_measure >= min_px {
        return 1;
    }
    let mut divisor = 1u32;
    while (pixels_per_measure * divisor as f32) < min_px {
        divisor *= 2;
        if divisor >= MAX_MEASURE_DIVISOR {
            break;
        }
    }
    divisor
}

/// Build sorted time-signature segments starting from tick 0.
///
/// Returns `Vec<(start_tick, numerator, denominator_power)>` sorted by tick.
/// Always includes a segment starting at tick 0 (using defaults if needed).
pub fn build_time_sig_segments(
    time_sig_events: &[TimeSigEvent],
    default_num: u8,
    default_den: u8,
) -> Vec<(u32, u8, u8)> {
    let mut segments: Vec<(u32, u8, u8)> = Vec::new();
    let mut prev_tick = 0u32;
    let mut prev_num = default_num;
    let mut prev_den = default_den;
    for ev in time_sig_events {
        if ev.tick > prev_tick {
            segments.push((prev_tick, prev_num, prev_den));
        }
        prev_tick = ev.tick;
        prev_num = ev.numerator;
        prev_den = ev.denominator;
    }
    segments.push((prev_tick, prev_num, prev_den));
    segments
}

/// Compute the cumulative number of complete bars before each segment.
pub fn compute_bar_offsets(tpb: u32, segments: &[(u32, u8, u8)]) -> Vec<u32> {
    let mut offsets = Vec::with_capacity(segments.len());
    let mut acc = 0u32;
    for i in 0..segments.len() {
        offsets.push(acc);
        if i + 1 < segments.len() {
            let (start, num, den) = segments[i];
            let end = segments[i + 1].0;
            let tm = measure_ticks(tpb, num, den);
            if tm > 0 && end > start {
                acc += (end - start) / tm;
            }
        }
    }
    offsets
}

/// Given a tick and time signature info, return the previous and next
/// bar-line positions. Respects time-signature changes.
pub fn measure_bounds_at_tick(
    tick: f64,
    ticks_per_beat: u32,
    default_num: u8,
    default_den: u8,
    time_sig_events: &[TimeSigEvent],
) -> (f64, f64) {
    let tick_u = tick.max(0.0) as u32;
    let segments = build_time_sig_segments(time_sig_events, default_num, default_den);

    let seg_idx = segments
        .partition_point(|&(start, _, _)| start <= tick_u)
        .saturating_sub(1);
    let (seg_start, num, den) = segments[seg_idx];
    let seg_end = segments
        .get(seg_idx + 1)
        .map_or(u32::MAX, |&(end, _, _)| end);

    let measure = measure_ticks(ticks_per_beat, num, den);
    let offset = tick_u.saturating_sub(seg_start);
    let bars_past = offset / measure;
    let prev_bar = seg_start + bars_past * measure;
    let next_bar = (prev_bar + measure).min(seg_end);

    (prev_bar as f64, next_bar as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_time_zero() {
        assert_eq!(format_time(0.0), "0:00.000");
    }

    #[test]
    fn test_format_time_seconds() {
        assert_eq!(format_time(65.123), "1:05.123");
    }

    #[test]
    fn test_format_bpm() {
        assert_eq!(format_bpm(120.0), "120.00");
        assert_eq!(format_bpm(140.5), "140.50");
    }

    #[test]
    fn test_format_bpm_compact() {
        assert_eq!(format_bpm_compact(120.0), "120");
        assert_eq!(format_bpm_compact(140.5), "140.5");
        assert_eq!(format_bpm_compact(118.25), "118.25");
        assert_eq!(format_bpm_compact(0.0), "0");
    }

    #[test]
    fn test_format_time_sig_4_4() {
        assert_eq!(format_time_sig(4, 2), "4/4");
    }

    #[test]
    fn test_format_time_sig_6_8() {
        assert_eq!(format_time_sig(6, 3), "6/8");
    }

    #[test]
    fn test_format_tick_bar_beat_with_time_sig_den_not_four() {
        // 1/8（ppq=960 → 小节 480、拍 480）：小节线处拍内 tick 必须是 0。
        let ev = [TimeSigEvent {
            tick: 0,
            numerator: 1,
            denominator: 3,
        }];
        assert_eq!(
            format_tick_bar_beat_with_time_sig(0.0, 960, &ev, 4, 2),
            "1.1.000"
        );
        assert_eq!(
            format_tick_bar_beat_with_time_sig(480.0, 960, &ev, 4, 2),
            "2.1.000"
        );
        assert_eq!(
            format_tick_bar_beat_with_time_sig(720.0, 960, &ev, 4, 2),
            "2.1.240"
        );
    }

    #[test]
    fn format_tick_bar_beat_with_time_sig_matches_segment_reference() {
        let ev = [
            TimeSigEvent {
                tick: 0,
                numerator: 3,
                denominator: 2,
            },
            TimeSigEvent {
                tick: 0,
                numerator: 4,
                denominator: 2,
            },
            TimeSigEvent {
                tick: 960,
                numerator: 6,
                denominator: 3,
            },
            TimeSigEvent {
                tick: 1920,
                numerator: 7,
                denominator: 3,
            },
        ];
        fn reference(tick: f64, ppq: u32, events: &[TimeSigEvent], dn: u8, dd: u8) -> String {
            let segments = build_time_sig_segments(events, dn, dd);
            let offsets = compute_bar_offsets(ppq, &segments);
            let t = tick.max(0.0) as u32;
            let idx = segments
                .partition_point(|&(s, _, _)| s <= t)
                .saturating_sub(1);
            let (seg_start, num, den) = segments[idx];
            let local = t - seg_start;
            let tm = measure_ticks(ppq, num, den).max(1);
            let tb = (tm / u32::from(num.max(1))).max(1);
            format!(
                "{}.{}.{:03}",
                offsets[idx] + local / tm + 1,
                (local % tm) / tb + 1,
                local % tb
            )
        }
        for tick in (0..=6000).step_by(37) {
            let tick = tick as f64;
            assert_eq!(
                format_tick_bar_beat_with_time_sig(tick, 480, &ev, 4, 2),
                reference(tick, 480, &ev, 4, 2),
                "tick={tick}"
            );
        }
    }

    #[test]
    fn test_format_tick_bar_beat_start() {
        // tick=0, ppq=480, num=4 → 1.1.000
        assert_eq!(format_tick_bar_beat(0.0, 480, 4), "1.1.000");
    }

    #[test]
    fn test_format_tick_bar_beat_second_beat() {
        // tick=480, ppq=480, num=4 → beat 2 of bar 1
        assert_eq!(format_tick_bar_beat(480.0, 480, 4), "1.2.000");
    }

    #[test]
    fn test_format_tick_bar_beat_second_bar() {
        // tick=1920 (480*4), ppq=480, num=4 → bar 2
        assert_eq!(format_tick_bar_beat(1920.0, 480, 4), "2.1.000");
    }

    #[test]
    fn test_parse_bar_beat_tick_start() {
        assert_eq!(parse_bar_beat_tick("1.1.000", 480, &[], 4, 2), Some(0));
    }

    #[test]
    fn test_parse_bar_beat_tick_second_beat() {
        assert_eq!(parse_bar_beat_tick("1.2.000", 480, &[], 4, 2), Some(480));
    }

    #[test]
    fn test_parse_bar_beat_tick_second_bar() {
        assert_eq!(parse_bar_beat_tick("2.1.000", 480, &[], 4, 2), Some(1920));
    }

    #[test]
    fn test_parse_bar_beat_tick_round_trip() {
        // format(2400) = "2.2.000"，反向应还原
        assert_eq!(format_tick_bar_beat(2400.0, 480, 4), "2.2.000");
        assert_eq!(parse_bar_beat_tick("2.2.000", 480, &[], 4, 2), Some(2400));
    }

    #[test]
    fn test_parse_bar_beat_tick_invalid() {
        assert_eq!(parse_bar_beat_tick("", 480, &[], 4, 2), None);
        assert_eq!(parse_bar_beat_tick("1.1", 480, &[], 4, 2), None);
        assert_eq!(parse_bar_beat_tick("0.1.000", 480, &[], 4, 2), None);
        assert_eq!(parse_bar_beat_tick("1.0.000", 480, &[], 4, 2), None);
        assert_eq!(parse_bar_beat_tick("abc.1.000", 480, &[], 4, 2), None);
    }

    /// 拍号解析：接受 `/`、`.`、`。` 分隔，分母必须 2 的幂。
    #[test]
    fn test_parse_time_sig() {
        assert_eq!(parse_time_sig("4/4"), Some((4, 2)));
        assert_eq!(parse_time_sig("4.4"), Some((4, 2)));
        assert_eq!(parse_time_sig("4。4"), Some((4, 2)));
        assert_eq!(parse_time_sig(" 3 / 8 "), Some((3, 3)));
        assert_eq!(parse_time_sig("6/8"), Some((6, 3)));
        assert_eq!(parse_time_sig("7/16"), Some((7, 4)));
        // 非法：非 2 的幂分母 / 缺分隔符 / 越界 / 空
        assert_eq!(parse_time_sig("4/3"), None);
        assert_eq!(parse_time_sig("44"), None);
        assert_eq!(parse_time_sig("0/4"), None);
        assert_eq!(parse_time_sig("4/0"), None);
        assert_eq!(parse_time_sig("4/128"), None);
        assert_eq!(parse_time_sig(""), None);
        assert_eq!(parse_time_sig("a/b"), None);
    }

    /// 时间解析：`m:ss.mmm`，接受 `。`；无冒号按纯秒数。
    #[test]
    fn test_parse_time() {
        assert_eq!(parse_time("0:01.500"), Some(1.5));
        assert_eq!(parse_time("0:01。500"), Some(1.5));
        assert_eq!(parse_time("1:30"), Some(90.0));
        assert_eq!(parse_time("2:00.000"), Some(120.0));
        assert_eq!(parse_time("90"), Some(90.0));
        assert_eq!(parse_time("1.5"), Some(1.5));
        assert_eq!(parse_time("-1"), None);
        assert_eq!(parse_time("a:b"), None);
        assert_eq!(parse_time(""), None);
    }
}
