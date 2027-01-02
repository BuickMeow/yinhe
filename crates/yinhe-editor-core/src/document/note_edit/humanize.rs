//! 人性化：起始时间 / 力度 / 音符长度随机偏差。
//!
//! 随机量由 `(seed, 轨道, 起点, 音符身份)` 纯函数派生：
//! - 同一随机种子下，同一组音符得到完全相同的结果（弹窗预览与提交共用）；
//! - 同轨同起点音符（和弦）按 `chord_sync` 共享随机量，无需预先收集和弦；
//! - 时间支持毫秒（按音符位置的速度换算）/ tick，长度支持相对百分比 / tick；
//! - 起始时间平移只整体移动 start/end，曲首截断不再改变音符长度。

use std::collections::HashMap;
use std::sync::Arc;

use crate::document::Document;
use crate::history::{NoteDelta, UndoAction};

use super::{HumanizeDistribution, HumanizeGateUnit, HumanizeParams, HumanizeTimingUnit};

impl Document {
    /// 人性化：给选中音符注入随机偏差，一键操作、一次撤销。
    /// 随机种子每次由调用方新生成；返回 `None` 表示没有音符被修改。
    pub fn humanize_selected(&mut self, params: HumanizeParams) -> Option<UndoAction> {
        let seed = uuid::Uuid::new_v4().as_u128() as u64;
        self.humanize_selected_with_seed(params, seed)
    }

    /// 确定性版本：相同 `params + seed + 选中音符` 得到相同结果。
    pub fn humanize_selected_with_seed(
        &mut self,
        params: HumanizeParams,
        seed: u64,
    ) -> Option<UndoAction> {
        if self.edit.selected.is_empty() || params.is_noop() {
            return None;
        }
        let sync = params.chord_sync.min(100);

        // Phase 1（只读）：扫描选中音符并计算新值，只保留实际发生变化的音符。
        let mut changes: Vec<(yinhe_types::Note, yinhe_types::Note, u8)> = Vec::new();
        let mut selected_ids: Vec<u32> = Vec::new();
        {
            let model: &yinhe_core::YinModel = &self.data.model;
            crate::batch_ops::for_each_selected(model, &self.edit.selected, |note, key| {
                selected_ids.push(note.id);
                let updated = humanize_note(&model.tempo_map, *note, key, params, sync, seed);
                if updated.start_tick != note.start_tick
                    || updated.end_tick != note.end_tick
                    || updated.velocity != note.velocity
                {
                    changes.push((*note, updated, key));
                }
            });
        }
        if changes.is_empty() {
            return None;
        }

        // Phase 2（写回）：按 key 分组，只改实际变化的音符，再重排受影响的桶。
        let mut plans: HashMap<u8, HashMap<u32, yinhe_types::Note>> = HashMap::new();
        for (before, after, key) in &changes {
            plans.entry(*key).or_default().insert(before.id, *after);
        }
        let model = Arc::make_mut(&mut self.data.model);
        for (key, plan) in &plans {
            let bucket = Arc::make_mut(&mut model.notes[*key as usize]);
            let touched = bucket.update_matching(
                |n| plan.contains_key(&n.id),
                |n| {
                    if let Some(updated) = plan.get(&n.id) {
                        *n = *updated;
                    }
                },
            );
            if touched {
                bucket.sort();
                model.mark_dirty(*key);
            }
        }
        model.rebuild_dirty();
        self.data.bump_revision();
        // 选区显式锁定为本次实际被操作音符，并让矩形跟随新起止点；
        // 时间/时值随机变化后音符仍保持在选区内，不会被下一次删除/编辑漏掉。
        if !selected_ids.is_empty() {
            self.edit.selected.set_members(selected_ids);
            for (_, after, key) in &changes {
                self.edit.selected.follow_member_note(after, *key);
            }
            if !self.edit.sel_rect.rects.is_empty() {
                self.edit.sel_rect.rects = self
                    .edit
                    .selected
                    .rects
                    .iter()
                    .map(|&(t0, t1, k0, k1, _, _)| (f64::from(t0), f64::from(t1), k0, k1))
                    .collect();
                self.edit.sel_rect.auto_vertical = vec![false; self.edit.sel_rect.rects.len()];
            }
        }

        let before: Vec<_> = changes.iter().map(|(b, _, k)| (*b, *k)).collect();
        let after: Vec<_> = changes.iter().map(|(_, a, k)| (*a, *k)).collect();
        Some(UndoAction::Notes(NoteDelta { before, after }))
    }
}

/// 纯预览：对锁定目标的原始音符快照应用与提交完全相同的随机规则。
///
/// 不读写文档选区与模型，可用于非模态任务在目标锁定后生成 ghost 与试听；
/// 目标顺序不影响每个音符的结果，返回顺序与输入一致。
pub fn humanize_preview_notes(
    model: &yinhe_core::YinModel,
    targets: &[(yinhe_types::Note, u8)],
    params: HumanizeParams,
    seed: u64,
) -> Vec<(yinhe_types::Note, u8)> {
    targets
        .iter()
        .map(|(note, key)| {
            (
                humanize_preview_note_with_tempo(&model.tempo_map, *note, *key, params, seed),
                *key,
            )
        })
        .collect()
}

/// 单音符纯预览：与提交逐字段一致，供 HUD 只对视口窗口候选增量生成。
pub fn humanize_preview_note(
    model: &yinhe_core::YinModel,
    note: yinhe_types::Note,
    key: u8,
    params: HumanizeParams,
    seed: u64,
) -> yinhe_types::Note {
    humanize_preview_note_with_tempo(&model.tempo_map, note, key, params, seed)
}

/// 单音符纯预览（显式 tempo 快照）：任务侧只保存轻量速度表，避免持有整模型 Arc。
pub fn humanize_preview_note_with_tempo(
    tempo_map: &yinhe_core::TempoMap,
    note: yinhe_types::Note,
    key: u8,
    params: HumanizeParams,
    seed: u64,
) -> yinhe_types::Note {
    let sync = params.chord_sync.min(100);
    humanize_note(tempo_map, note, key, params, sync, seed)
}

/// SplitMix64 finalizer：把输入混合成雪崩良好的伪随机值。
#[inline]
fn mix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// 纯函数随机流：`(seed, domain, a, b, c)` → 伪随机 u64。
#[inline]
fn hash_rand(seed: u64, domain: u64, a: u64, b: u64, c: u64) -> u64 {
    let h = seed ^ domain.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let h = mix64(h ^ a.wrapping_mul(0xD1B5_4A32_D192_ED03));
    let h = mix64(h ^ b.wrapping_mul(0x94D0_49BB_1331_11EB));
    mix64(h ^ c.wrapping_mul(0xBF58_476D_1CE4_E5B9))
}

/// 从两路随机值生成闭区间 `[-amp, amp]` 的偏差。
fn offset_from_parts(distribution: HumanizeDistribution, r1: u64, r2: u64, amp: u32) -> i64 {
    if amp == 0 {
        return 0;
    }
    let amp64 = amp as u64;
    match distribution {
        HumanizeDistribution::Uniform => {
            let span = amp64 * 2 + 1;
            (r1 % span) as i64 - amp as i64
        }
        HumanizeDistribution::Natural => {
            // 两个独立均匀数之差 → 三角分布，天然有界且集中靠近 0。
            let u1 = (r1 % (amp64 + 1)) as i64;
            let u2 = (r2 % (amp64 + 1)) as i64;
            u1 - u2
        }
    }
}

/// 属性随机域：区分共享轨道/音符独立流，再分开时间/力度/长度。
const DOM_TIMING_SHARED: u64 = 0x01;
const DOM_TIMING_INDEP: u64 = 0x02;
const DOM_VELOCITY_SHARED: u64 = 0x11;
const DOM_VELOCITY_INDEP: u64 = 0x12;
const DOM_GATE_INDEP: u64 = 0x21;
const HASH_SECOND: u64 = 0x5EED_0000_0000_0001;

/// 共享（和弦）与独立随机量的加权组合，结果仍在 `[-amp, amp]`。
#[allow(clippy::too_many_arguments)]
fn correlated_offset(
    seed: u64,
    shared_domain: u64,
    indep_domain: u64,
    track: u16,
    start_tick: u32,
    key: u8,
    id: u32,
    amp: u32,
    sync: u8,
    distribution: HumanizeDistribution,
) -> i64 {
    if amp == 0 {
        return 0;
    }
    let shared = offset_from_parts(
        distribution,
        hash_rand(seed, shared_domain, track as u64, start_tick as u64, 0),
        hash_rand(
            seed,
            shared_domain ^ HASH_SECOND,
            track as u64,
            start_tick as u64,
            0,
        ),
        amp,
    );
    let indep = offset_from_parts(
        distribution,
        hash_rand(
            seed,
            indep_domain,
            track as u64,
            start_tick as u64,
            (u64::from(key) << 32) | u64::from(id),
        ),
        hash_rand(
            seed,
            indep_domain ^ HASH_SECOND,
            track as u64,
            start_tick as u64,
            (u64::from(key) << 32) | u64::from(id),
        ),
        amp,
    );
    match sync {
        0 => indep,
        100.. => shared,
        s => {
            let w = f64::from(s) / 100.0;
            (shared as f64 * w + indep as f64 * (1.0 - w)).round() as i64
        }
    }
}

/// 毫秒长度按 `tick` 所在速度换算成 tick；无效速度回退 120 BPM。
fn milliseconds_to_ticks(tempo_map: &yinhe_core::TempoMap, tick: u32, ms: u32) -> u32 {
    if ms == 0 {
        return 0;
    }
    let ppq = tempo_map.ticks_per_beat.max(1) as f64;
    let bpm = tempo_map.bpm_at_tick(u64::from(tick));
    let bpm = if bpm.is_finite() && bpm > 0.0 {
        f64::from(bpm)
    } else {
        yinhe_core::DEFAULT_BPM
    };
    (f64::from(ms) * ppq * bpm / 60_000.0).round().max(0.0) as u32
}

/// 对单个音符施加三路偏差（见 [`Document::humanize_selected`]）。
fn humanize_note(
    tempo_map: &yinhe_core::TempoMap,
    note: yinhe_types::Note,
    key: u8,
    params: HumanizeParams,
    sync: u8,
    seed: u64,
) -> yinhe_types::Note {
    let mut n = note;
    let original_len = note.end_tick.saturating_sub(note.start_tick).max(1);

    // 1) 起始时间：整体平移 start/end，长度不变；start 不越过 0。
    let timing_amp = match params.timing_unit {
        HumanizeTimingUnit::Milliseconds => {
            milliseconds_to_ticks(tempo_map, note.start_tick, params.timing)
        }
        HumanizeTimingUnit::Ticks => params.timing,
    };
    let dt = correlated_offset(
        seed,
        DOM_TIMING_SHARED,
        DOM_TIMING_INDEP,
        note.track,
        note.start_tick,
        key,
        note.id,
        timing_amp,
        sync,
        params.distribution,
    );
    if dt != 0 {
        let max_start = i64::from(u32::MAX) - i64::from(original_len);
        let new_start = (i64::from(note.start_tick) + dt).clamp(0, max_start.max(0));
        let new_end = new_start + i64::from(original_len);
        n.start_tick = new_start as u32;
        n.end_tick = new_end.clamp(new_start + 1, i64::from(u32::MAX)) as u32;
    }

    // 2) 力度：和弦共享偏移 + 单音符独立偏移，clamp 0..=127。
    let dv = correlated_offset(
        seed,
        DOM_VELOCITY_SHARED,
        DOM_VELOCITY_INDEP,
        note.track,
        note.start_tick,
        key,
        note.id,
        u32::from(params.velocity),
        sync,
        params.distribution,
    );
    if dv != 0 {
        n.velocity = (i64::from(n.velocity) + dv).clamp(0, 127) as u8;
    }

    // 3) 音符长度：按原始长度的百分比或固定 tick，最短 1 tick。
    let gate_amp = match params.gate_unit {
        HumanizeGateUnit::Percent => {
            (f64::from(original_len) * f64::from(params.gate) / 100.0).round() as u32
        }
        HumanizeGateUnit::Ticks => params.gate,
    };
    if gate_amp > 0 {
        let r1 = hash_rand(
            seed,
            DOM_GATE_INDEP,
            note.track as u64,
            note.start_tick as u64,
            (u64::from(key) << 32) | u64::from(note.id),
        );
        let r2 = hash_rand(
            seed,
            DOM_GATE_INDEP ^ HASH_SECOND,
            note.track as u64,
            note.start_tick as u64,
            (u64::from(key) << 32) | u64::from(note.id),
        );
        let dg = offset_from_parts(params.distribution, r1, r2, gate_amp);
        if dg != 0 {
            let new_len = (i64::from(original_len) + dg).max(1);
            let max_end = i64::from(u32::MAX);
            let new_end =
                (i64::from(n.start_tick) + new_len).clamp(i64::from(n.start_tick) + 1, max_end);
            n.end_tick = new_end as u32;
        }
    }

    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_core::{TempoMap, TempoSegment, YinModel};

    #[test]
    fn natural_distribution_is_bounded_and_centered() {
        let samples = 20_000u64;
        let amp = 50u32;
        let mut natural_abs = 0u64;
        let mut uniform_abs = 0u64;
        let mut natural_extreme = 0u64;
        let mut uniform_extreme = 0u64;
        for i in 0..samples {
            let r1 = hash_rand(123, 1, i, 0, 0);
            let r2 = hash_rand(123, 2, i, 0, 0);
            let n = offset_from_parts(HumanizeDistribution::Natural, r1, r2, amp);
            let u = offset_from_parts(HumanizeDistribution::Uniform, r1, r2, amp);
            assert!(n.abs() <= i64::from(amp));
            assert!(u.abs() <= i64::from(amp));
            natural_abs += n.unsigned_abs();
            uniform_abs += u.unsigned_abs();
            if n.abs() >= i64::from(amp) - 2 {
                natural_extreme += 1;
            }
            if u.abs() >= i64::from(amp) - 2 {
                uniform_extreme += 1;
            }
        }
        // 三角分布平均绝对偏差约为均匀分布的 2/3，且极端值明显更少。
        assert!(
            natural_abs * 4 < uniform_abs * 3,
            "自然分布应更集中：{natural_abs} vs {uniform_abs}"
        );
        assert!(
            natural_extreme * 2 < uniform_extreme,
            "自然分布极端值应更少：{natural_extreme} vs {uniform_extreme}"
        );
    }

    #[test]
    fn milliseconds_convert_with_local_tempo() {
        let model_at = |micros_per_quarter| YinModel {
            tempo_map: Arc::new(TempoMap {
                ticks_per_beat: 480,
                tempo_segments: vec![TempoSegment {
                    start_tick: 0,
                    start_time: 0.0,
                    micros_per_quarter,
                }],
                ..TempoMap::default()
            }),
            ..YinModel::default()
        };
        // 120 BPM、480 PPQ：1 ms = 0.96 tick，100 ms = 96 tick。
        assert_eq!(
            milliseconds_to_ticks(&model_at(500_000).tempo_map, 0, 100),
            96
        );
        // 60 BPM：同样 100 ms 为 48 tick。
        assert_eq!(
            milliseconds_to_ticks(&model_at(1_000_000).tempo_map, 0, 100),
            48
        );
        assert_eq!(
            milliseconds_to_ticks(&model_at(1_000_000).tempo_map, 0, 0),
            0
        );
    }
}
