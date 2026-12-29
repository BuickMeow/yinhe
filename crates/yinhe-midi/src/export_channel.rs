//! MIDI 导出的端口/通道分配规则（CLI 语义校验与写出器共用唯一实现）。
//!
//! 方案 C：AP 共享轨保留自己的 MIDI 通道（A01..P16）；独立 OwnLc MIDI 轨
//! 只占 Port A 的 16 个通道，优先使用 AP 未占用的空闲通道，耗尽后从 A1 起复用。
//! 非 MIDI 轨不参与分配，保留原 `(port, channel)` 供调用方按需使用。

use yinhe_core::{TrackAudioTarget, TrackKind, YinModel};

/// 返回与 `model.tracks` 对齐的每轨 `(port, channel)` 导出分配。
pub fn export_channel_map(model: &YinModel) -> Vec<(u8, u8)> {
    let mut out: Vec<(u8, u8)> = model
        .tracks
        .iter()
        .map(|t| (t.port & 0x0F, t.channel & 0x0F))
        .collect();
    let mut used_a = [false; 16];

    // AP 轨先占位（保留原通道，含 Port A）。
    for (i, track) in model.tracks.iter().enumerate() {
        if track.kind != TrackKind::Midi {
            continue;
        }
        if matches!(
            track.effective_audio_target(),
            Some(TrackAudioTarget::Ap { .. })
        ) {
            let port = track.port & 0x0F;
            let ch = track.channel & 0x0F;
            out[i] = (port, ch);
            if port == 0 {
                used_a[ch as usize] = true;
            }
        }
    }

    // 独立轨（OwnLc）只用 Port A 的空闲通道；满了就复用 A1..。
    let mut next = 0usize;
    for (i, track) in model.tracks.iter().enumerate() {
        if track.kind != TrackKind::Midi {
            continue;
        }
        if matches!(
            track.effective_audio_target(),
            Some(TrackAudioTarget::Ap { .. })
        ) {
            continue;
        }
        let mut tries = 0;
        while used_a[next] && tries < 16 {
            next = (next + 1) % 16;
            tries += 1;
        }
        out[i] = (0, next as u8);
        next = (next + 1) % 16;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use yinhe_core::{TrackData, TrackKind};
    use yinhe_types::{LogicalChannelId, TRACK_LC_BASE};

    fn own(port: u8, channel: u8, lc_offset: u16) -> Arc<TrackData> {
        let mut t = TrackData::new(port, channel);
        t.lc = Some(LogicalChannelId(TRACK_LC_BASE + lc_offset));
        Arc::new(t)
    }

    fn ap(port: u8, channel: u8) -> Arc<TrackData> {
        // MIDI 轨无 lc 时 effective_audio_target() = Ap，共享其源通道。
        Arc::new(TrackData::new(port, channel))
    }

    fn model_with(tracks: Vec<Arc<TrackData>>) -> YinModel {
        YinModel {
            tracks,
            ..Default::default()
        }
    }

    #[test]
    fn mixed_ap_own_and_non_midi_tracks_preserve_fixed_expectations() {
        let mut audio = TrackData::new(3, 7);
        audio.kind = TrackKind::Audio;
        let model = model_with(vec![
            ap(0, 4),
            own(7, 9, 0),
            Arc::new(audio),
            ap(0, 0),
            own(15, 15, 1),
        ]);
        assert_eq!(
            export_channel_map(&model),
            vec![(0, 4), (0, 1), (3, 7), (0, 0), (0, 2)]
        );
    }

    #[test]
    fn port_b_ap_does_not_consume_port_a_slots() {
        let model = model_with(vec![ap(5, 2), own(1, 1, 0), ap(0, 2), own(2, 2, 1)]);
        assert_eq!(
            export_channel_map(&model),
            vec![(5, 2), (0, 0), (0, 2), (0, 1)]
        );
    }

    #[test]
    fn shared_channel_reuses_ap_channel_and_own_tracks_get_unique_port_a() {
        let model = model_with(vec![ap(0, 1), ap(0, 1), own(4, 4, 0), own(4, 4, 1)]);
        assert_eq!(
            export_channel_map(&model),
            vec![(0, 1), (0, 1), (0, 0), (0, 2)]
        );
    }

    #[test]
    fn channel_exhaustion_wraps_from_a1() {
        let tracks: Vec<Arc<TrackData>> = (0..17).map(|i| own(8, 8, i)).collect();
        let map = export_channel_map(&model_with(tracks));
        let expected: Vec<(u8, u8)> = (0..16).map(|c| (0, c as u8)).chain([(0, 0)]).collect();
        assert_eq!(map, expected);
    }
}
