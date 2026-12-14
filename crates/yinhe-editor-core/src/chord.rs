//! 和弦识别（纯逻辑）：把“当前按下的琴键集合”识别为和弦名，供 PR 视图的和弦指示器使用。
//!
//! 防乱按规则：不同音级超过 7 个、或按键跨度超过 24 半音（两个八度）时不识别，
//! 避免双手乱拍被误识别成莫名其妙的和弦。匹配不上任何和弦时也返回 None（宁缺毋滥）。

use yinhe_core::YinModel;
use yinhe_types::NOTE_NAMES;
mod playback;
mod readout;
pub use readout::ChordReadout;

use crate::document::TrackOverride;

/// 音级集合转 bitmask：bit i 置位表示音级 i 出现。
const fn pc_mask(pcs: &[u8]) -> u16 {
    let mut mask = 0u16;
    let mut i = 0;
    while i < pcs.len() {
        mask |= 1 << pcs[i];
        i += 1;
    }
    mask
}

/// 和弦表：相对根音的音级 bitmask（精确相等才匹配）到后缀名，全部为 ASCII。
/// 按音数从多到少排列（虽然精确匹配不会误判，但保持优先级清晰）。
/// 标准取 Real Book/Berklee 文本型（m/maj/dim/aug/sus/b/#），6/9 等计为五音。
const CHORDS: &[(u16, &str)] = &[
    // 五音和弦
    (pc_mask(&[0, 2, 4, 7, 10]), "9"),
    (pc_mask(&[0, 2, 4, 7, 11]), "maj9"),
    (pc_mask(&[0, 2, 3, 7, 10]), "m9"),
    (pc_mask(&[0, 2, 4, 7, 9]), "6/9"),
    (pc_mask(&[0, 2, 3, 7, 9]), "m6/9"),
    (pc_mask(&[0, 1, 4, 7, 10]), "7b9"),
    (pc_mask(&[0, 3, 4, 7, 10]), "7#9"),
    (pc_mask(&[0, 4, 6, 7, 10]), "7#11"),
    (pc_mask(&[0, 4, 6, 7, 11]), "maj7#11"),
    // 四音和弦
    (pc_mask(&[0, 4, 7, 10]), "7"),
    (pc_mask(&[0, 4, 7, 11]), "maj7"),
    (pc_mask(&[0, 3, 7, 10]), "m7"),
    (pc_mask(&[0, 3, 7, 11]), "m(maj7)"),
    (pc_mask(&[0, 3, 6, 9]), "dim7"),
    (pc_mask(&[0, 3, 6, 10]), "m7b5"),
    (pc_mask(&[0, 4, 8, 10]), "aug7"),
    (pc_mask(&[0, 4, 7, 9]), "6"),
    (pc_mask(&[0, 3, 7, 9]), "m6"),
    (pc_mask(&[0, 2, 4, 7]), "add9"),
    (pc_mask(&[0, 2, 3, 7]), "m(add9)"),
    (pc_mask(&[0, 5, 7, 10]), "7sus4"),
    (pc_mask(&[0, 3, 5, 7]), "m11"),
    // 三音和弦（大三和弦后缀为空，只显示根音名）
    (pc_mask(&[0, 4, 7]), ""),
    (pc_mask(&[0, 3, 7]), "m"),
    (pc_mask(&[0, 3, 6]), "dim"),
    (pc_mask(&[0, 4, 8]), "aug"),
    (pc_mask(&[0, 2, 7]), "sus2"),
    (pc_mask(&[0, 5, 7]), "sus4"),
    (pc_mask(&[0, 3, 5]), "m(add4)"),
    (pc_mask(&[0, 4, 5]), "add4"),
    // 二音（power chord）
    (pc_mask(&[0, 7]), "5"),
];

/// 识别按下的琴键集合对应的和弦名。
///
/// - 空输入或单音返回 None（单音不视为和弦，`layout` 层不再显示 `G#3` 这类音名）
/// - 两个及以上键做精确和弦匹配；根音不等于低音时用 slash 记法（如 "C/E"）
/// - 匹配不上、音级超过 7 个、或跨度超过 24 半音时返回 None
pub fn recognize(keys: &[u8]) -> Option<String> {
    if keys.len() < 2 {
        return None;
    }
    let mut mask = 0u16;
    let mut low = u8::MAX;
    let mut high = u8::MIN;
    for &key in keys {
        mask |= 1 << (key % 12);
        low = low.min(key);
        high = high.max(key);
    }
    // 防乱按：音级太多或跨度太大都不识别。
    if mask.count_ones() > 7 || high - low > 24 {
        return None;
    }
    let bass_pc = low % 12;
    // 候选根音：低音优先，其余出现的音级按升序。
    let roots = std::iter::once(bass_pc)
        .chain((0..12u8).filter(|&pc| pc != bass_pc && mask & (1 << pc) != 0));
    for root in roots {
        // 以 root 为根音，把所有出现的音级折算成相对音级。
        let mut rel = 0u16;
        for pc in 0..12u8 {
            if mask & (1 << pc) != 0 {
                rel |= 1 << ((pc + 12 - root) % 12);
            }
        }
        if let Some(&(_, suffix)) = CHORDS.iter().find(|&&(m, _)| m == rel) {
            let name = format!("{}{}", NOTE_NAMES[root as usize], suffix);
            if root == bass_pc {
                return Some(name);
            }
            // 转位：slash 记法标出实际低音。
            return Some(format!("{}/{}", name, NOTE_NAMES[bass_pc as usize]));
        }
    }
    None
}

// ── 和弦指示器（原 yinhe-egui/src/app/layout/chord.rs，下沉至此） ──

/// 和弦指示器文本：实时 MIDI 直通按键优先；无按键且播放中 → 播放头处发声音符的和弦。
///
/// 播放时按可见、可听的非鼓轨收集证据，优先识别当前和弦，再回看一拍补全分解和弦。
#[allow(clippy::too_many_arguments)]
pub fn indicator_text(
    thru_keys: &std::collections::HashMap<u8, u8>,
    is_playing: bool,
    cursor_tick: Option<f64>,
    model: Option<&YinModel>,
    main_track: Option<u16>,
    pr_visible: &[bool],
    track_overrides: &[TrackOverride],
    conductor_track_idx: Option<u16>,
) -> Option<String> {
    if !thru_keys.is_empty() {
        let mut keys: Vec<u8> = thru_keys.keys().copied().collect();
        keys.sort_unstable();
        return recognize(&keys);
    }
    if !is_playing {
        return None;
    }
    let tick = cursor_tick?.max(0.0) as u32;
    playback::playback(
        model?,
        tick,
        main_track,
        pr_visible,
        track_overrides,
        conductor_track_idx,
    )
}

#[cfg(test)]
mod tests {
    use super::recognize;

    #[test]
    fn single_key_shows_note_name() {
        // 单音不再视为和弦
        assert_eq!(recognize(&[60]), None);
    }

    #[test]
    fn major_triad() {
        assert_eq!(recognize(&[60, 64, 67]), Some("C".to_string()));
    }

    #[test]
    fn minor_triad() {
        assert_eq!(recognize(&[60, 63, 67]), Some("Cm".to_string()));
    }

    #[test]
    fn dominant_seventh() {
        assert_eq!(recognize(&[60, 64, 67, 70]), Some("C7".to_string()));
    }

    #[test]
    fn inversion_slash_notation() {
        // C/E：低音是 E。
        assert_eq!(recognize(&[64, 67, 72]), Some("C/E".to_string()));
    }

    #[test]
    fn sus4() {
        assert_eq!(recognize(&[60, 65, 67]), Some("Csus4".to_string()));
    }

    #[test]
    fn dim7() {
        assert_eq!(recognize(&[60, 63, 66, 69]), Some("Cdim7".to_string()));
    }

    #[test]
    fn add9() {
        assert_eq!(recognize(&[60, 62, 64, 67]), Some("Cadd9".to_string()));
    }

    #[test]
    fn ninth() {
        assert_eq!(recognize(&[60, 62, 64, 67, 70]), Some("C9".to_string()));
    }

    #[test]
    fn too_many_pitch_classes_rejected() {
        // 8 个不同音级，属于乱按，不识别。
        assert_eq!(recognize(&[60, 61, 62, 63, 64, 65, 66, 67]), None);
    }

    #[test]
    fn wide_span_rejected() {
        // 跨度 25 半音 > 24，不识别。
        assert_eq!(recognize(&[60, 85]), None);
    }

    #[test]
    fn unrecognized_returns_none() {
        // {0,1} 不在和弦表里。
        assert_eq!(recognize(&[60, 61]), None);
    }

    #[test]
    fn empty_returns_none() {
        assert_eq!(recognize(&[]), None);
    }

    fn wide_model(
        track_count: usize,
        hot_track: usize,
        notes: Vec<(u8, u32, u32)>,
    ) -> yinhe_core::YinModel {
        use std::sync::Arc;
        let tracks: Vec<Arc<yinhe_core::TrackData>> = (0..track_count)
            .map(|_| Arc::new(yinhe_core::TrackData::new(0, 0)))
            .collect();
        let mut per_track: Vec<Vec<yinhe_core::NoteEvent>> =
            (0..track_count).map(|_| Vec::new()).collect();
        per_track[hot_track] = notes
            .into_iter()
            .map(|(key, start_tick, end_tick)| yinhe_core::NoteEvent {
                id: 0,
                start_tick,
                end_tick,
                key,
                velocity: 100,
            })
            .collect();
        let mut model = yinhe_core::YinModel {
            tracks,
            ..Default::default()
        };
        model.load_track_notes(per_track);
        model.rebuild();
        model
    }

    #[test]
    fn many_tracks_sim_path_no_oob() {
        use std::collections::HashMap;
        // 回归：轨道数 >256（如 762 号轨）时同时发声路径曾用固定 [false; 256] 越界闪退。
        let model = wide_model(800, 762, vec![(60, 0, 480), (64, 0, 480), (67, 0, 480)]);
        let pr_visible = vec![true; 800];
        let out = super::indicator_text(
            &HashMap::new(),
            true,
            Some(0.0),
            Some(&model),
            None,
            &pr_visible,
            &[],
            None,
        );
        assert_eq!(out, Some("C".to_string()));
    }

    #[test]
    fn many_tracks_window_path_no_oob() {
        use std::collections::HashMap;
        // 分解和弦回退（窗口聚合）同理曾用固定 256 数组：sim 处仅单音，靠窗口还原 C。
        let model = wide_model(800, 762, vec![(60, 0, 100), (64, 120, 220), (67, 240, 340)]);
        let pr_visible = vec![true; 800];
        let out = super::indicator_text(
            &HashMap::new(),
            true,
            Some(240.0),
            Some(&model),
            None,
            &pr_visible,
            &[],
            None,
        );
        assert_eq!(out, Some("C".to_string()));
    }

    fn at(model: &yinhe_core::YinModel, tick: u32) -> Option<String> {
        super::indicator_text(
            &Default::default(),
            true,
            Some(tick as f64),
            Some(model),
            Some(0),
            &[true],
            &[],
            None,
        )
    }

    #[test]
    fn passing_tone_does_not_turn_triad_into_add9_but_held_ninth_does() {
        let model = wide_model(
            1,
            0,
            vec![
                (60, 0, 480),
                (64, 0, 480),
                (67, 0, 480),
                (62, 100, 115),
                (62, 200, 480),
            ],
        );
        assert_eq!(at(&model, 101).as_deref(), Some("C"));
        assert_eq!(at(&model, 200).as_deref(), Some("Cadd9"));
        assert_eq!(at(&model, 99).as_deref(), Some("C"));
    }

    #[test]
    fn short_arpeggios_scale_with_resolution_and_do_not_anticipate() {
        for ppq in [96u32, 480, 960] {
            let mut model = wide_model(
                1,
                0,
                vec![
                    (60, 0, ppq / 8),
                    (64, ppq / 4, ppq * 3 / 8),
                    (67, ppq / 2, ppq * 5 / 8),
                ],
            );
            model.meta.ppq = ppq;
            assert_eq!(at(&model, ppq / 2 - 1), None);
            assert_eq!(at(&model, ppq / 2).as_deref(), Some("C"));
            assert_eq!(at(&model, ppq * 2), None);
        }
    }

    #[test]
    fn explicit_drums_do_not_supply_harmony_and_live_input_bypasses_playback() {
        let mut model = wide_model(1, 0, vec![(60, 0, 480), (64, 0, 480), (67, 0, 480)]);
        model.channel_instruments[0] = Some(yinhe_core::ChannelInstrument {
            bank_msb: 0,
            bank_lsb: 0,
            program: 0,
            is_drum: true,
        });
        assert_eq!(at(&model, 100), None);
        let live = [(57, 90), (60, 100), (64, 100)].into_iter().collect();
        assert_eq!(
            super::indicator_text(&live, false, None, None, None, &[], &[], None).as_deref(),
            Some("Am")
        );
    }
}
