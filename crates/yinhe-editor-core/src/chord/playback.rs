//! 播放头处按轨分析。所有证据来自当前或更早的起音，结果与 UI 刷新率和 seek 历史无关。
use super::{TrackOverride, YinModel, recognize};
use yinhe_types::NoteSource;

#[derive(Clone, Default)]
struct Evidence {
    // 同音级重复不会增加权重，低音用于决定转位。
    weight: [u32; 12],
    bass: [u8; 12],
    mask: u16,
}

impl Evidence {
    fn add(&mut self, key: u8, weight: u32) {
        let pc = usize::from(key % 12);
        if weight > self.weight[pc] || (weight == self.weight[pc] && key < self.bass[pc]) {
            self.bass[pc] = key;
        }
        self.mask |= 1 << pc;
        self.weight[pc] = self.weight[pc].max(weight);
    }

    fn candidate(&self) -> Option<(String, f64, usize)> {
        let n = self.mask.count_ones() as usize;
        if !(2..=7).contains(&n) {
            return None;
        }
        let mut keys = [0; 7];
        let mut mask = self.mask;
        for k in &mut keys[..n] {
            *k = self.bass[mask.trailing_zeros() as usize];
            mask &= mask - 1;
        }
        let weight = |k: u8| self.weight[(k % 12) as usize];
        keys[..n].sort_unstable_by_key(|k| std::cmp::Reverse(weight(*k)));
        // 对同等证据不做任意拆分。归一化内积在完整和弦与去掉短装饰音的
        // 核心之间选择；仅两个音时才允许 power chord，避免误删三音。
        let mut best = None;
        let mut sum = 0.;
        for i in 0..n {
            sum += f64::from(weight(keys[i]));
            let len = i + 1;
            if len < n && (len < 3 || weight(keys[i]) == weight(keys[len])) {
                continue;
            }
            let score = sum / (len as f64).sqrt();
            if best.as_ref().is_none_or(|(_, s, _)| score > *s)
                && let Some(name) = recognize(&keys[..len])
            {
                best = Some((name, score, len));
            }
        }
        best
    }
}

#[derive(Default, Clone)]
struct Track {
    tones: Evidence,
    enabled: bool,
}

fn choose(tracks: &[Track], main: Option<u16>, require_triad: bool) -> Option<String> {
    let mut best = None;
    for (idx, t) in tracks.iter().enumerate() {
        let Some((name, score, len)) = t.tones.candidate() else {
            continue;
        };
        if require_triad && len < 3 {
            continue;
        }
        let primary = Some(idx as u16) == main;
        if best
            .as_ref()
            .is_none_or(|(_, s, p)| score > *s || (score == *s && primary && !p))
        {
            best = Some((name, score, primary));
        }
    }
    best.map(|(name, _, _)| name)
}

pub(super) fn playback(
    model: &YinModel,
    tick: u32,
    main: Option<u16>,
    visible: &[bool],
    overrides: &[TrackOverride],
    conductor: Option<u16>,
) -> Option<String> {
    let solo = |i: usize| {
        overrides
            .get(i)
            .map_or(model.tracks[i].soloed, |o| o.soloed)
    };
    let has_solo = (0..model.tracks.len()).any(solo);
    let mut tracks: Vec<_> = model
        .tracks
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let muted = overrides.get(i).map_or(t.muted, |o| o.muted);
            let drum = model
                .channel_instruments
                .get(t.global_channel() as usize)
                .and_then(Option::as_ref)
                .is_some_and(|inst| inst.is_drum);
            let enabled = Some(i as u16) != conductor
                && visible.get(i) == Some(&true)
                && !drum
                && (if has_solo { solo(i) } else { !muted })
                && model
                    .track_audible_count
                    .get(i)
                    .copied()
                    .unwrap_or_default()
                    > 0;
            Track {
                enabled,
                ..Default::default()
            }
        })
        .collect();
    if !tracks.iter().any(|t| t.enabled) {
        return None;
    }
    let beat = model.meta.ppq.max(1);
    let hi = tick.saturating_add(1);
    let lo = hi.saturating_sub(beat);
    // 先听当前完整和弦。只有缺少足够证据时才用过去一拍的起音补全分解和弦。
    for history in [false, true] {
        for key in 0..128u8 {
            let notes = if history {
                model.key_notes(key).range(lo, hi)
            } else {
                model.key_notes_in_range(key, tick, hi)
            };
            for note in notes {
                if note.velocity <= 1 || history != (note.end_tick <= tick) {
                    continue;
                }
                let Some(track) = tracks.get_mut(note.track as usize) else {
                    continue;
                };
                if !track.enabled {
                    continue;
                }
                let gate = note.end_tick.saturating_sub(note.start_tick).min(beat);
                if gate == 0 {
                    continue;
                }
                let weight = gate.saturating_mul(u32::from(note.velocity));
                track.tones.add(key, weight);
            }
        }
        if let Some(name) = choose(&tracks, main, true) {
            return Some(name);
        }
    }
    choose(&tracks, main, false)
}
