//! SysEx 播放游标、seek 状态重放与 mute 跳过回归。

use super::*;
use yinhe_core::SysexEvent;

#[test]
fn sysex_playback_cursor_seek_and_mute() {
    let mut track = TrackData::new(0, 0);
    track.automation_lanes = Vec::new();
    let mut model = YinModel {
        tracks: vec![Arc::new(track)],
        meta: ProjectMeta {
            ppq: 480,
            default_bpm: 120.0,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.load_track_notes(vec![vec![NoteEvent {
        start_tick: 0,
        end_tick: 2000,
        key: 60,
        velocity: 100,
        id: 0,
    }]]);
    // tick 0: GM System On；tick 240：GS Reset；tick 480：未知私有 SysEx
    model.sysex_events = vec![
        SysexEvent {
            tick: 0,
            track: 0,
            status: 0xF0,
            data: vec![0x7E, 0x7F, 0x09, 0x01, 0xF7],
        },
        SysexEvent {
            tick: 240,
            track: 0,
            status: 0xF0,
            data: vec![0x41, 0x10, 0x42, 0x12, 0x40, 0x00, 0x7F, 0x00, 0x41, 0xF7],
        },
        SysexEvent {
            tick: 480,
            track: 0,
            status: 0xF0,
            data: vec![0x55, 0x66, 0xF7],
        },
    ];
    model.rebuild();

    let layout = crate::spawn::channels_for_model(&model);
    let model = Arc::new(model);
    let mut engine = AudioEngine::new(48_000, layout);
    engine.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(&model),
    });
    engine.playback.playing = true;
    let mut out = vec![0.0f32; 512 * 2];

    // 播放到 tick 120（< 240）：只消费 tick 0 的 GM On
    let target_120 = engine.tick_to_sample(120);
    while engine.sample_position() < target_120 + 1024 {
        engine.render(&mut out);
    }
    assert_eq!(
        engine.playback.sysex_cursor, 1,
        "tick<240 应只消费 1 条 SysEx"
    );
    assert_eq!(
        engine.playback.device_state.mode,
        crate::midi_device::DeviceMode::Gm
    );

    // 播放到 tick 300（跨过 240 GS Reset）：模式切到 Gs，sysex_cursor=2
    let target_300 = engine.tick_to_sample(300);
    while engine.sample_position() < target_300 + 1024 {
        engine.render(&mut out);
    }
    assert_eq!(engine.playback.sysex_cursor, 2);
    assert_eq!(
        engine.playback.device_state.mode,
        crate::midi_device::DeviceMode::Gs
    );

    // seek 回 tick 120（Reset 之前）：游标回退且设备状态重放为 Gm
    engine.seek_to(engine.tick_to_sample(120));
    assert_eq!(engine.current_tick(), 120);
    assert_eq!(
        engine.playback.sysex_cursor, 1,
        "seek 后游标对齐到 tick<120 前缀"
    );
    assert_eq!(
        engine.playback.device_state.mode,
        crate::midi_device::DeviceMode::Gm,
        "seek 重放不得携带 seek 后的 GS Reset 状态"
    );

    // seek 到 tick 500（全部 SysEx 之后）：游标=3 且状态为 Gs，继续渲染不重复消费
    engine.seek_to(engine.tick_to_sample(500));
    assert_eq!(engine.playback.sysex_cursor, 3);
    assert_eq!(
        engine.playback.device_state.mode,
        crate::midi_device::DeviceMode::Gs
    );
    engine.render(&mut out);
    assert_eq!(engine.playback.sysex_cursor, 3);

    // mute 该轨：seek 回 0 再播过 240，被 mute 轨的 SysEx 不触发
    engine.playback.skip_track = vec![true];
    engine.seek_to(0);
    assert_eq!(engine.playback.sysex_cursor, 0);
    while engine.sample_position() < engine.tick_to_sample(300) + 512 {
        engine.render(&mut out);
    }
    assert_eq!(
        engine.playback.sysex_cursor, 2,
        "播放到 tick 300 时游标推进前 2 条（内容因 mute 跳过）"
    );
    assert_eq!(
        engine.playback.device_state.mode,
        crate::midi_device::DeviceMode::Gm,
        "mute 轨的 GS Reset 不应生效"
    );
}
