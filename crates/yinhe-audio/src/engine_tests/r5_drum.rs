//! R5：通道默认鼓属性、设备时间线映射与位置重建回归。

use super::*;
use yinhe_core::SysexEvent;

fn roland_dt1(addr: [u8; 3], value: u8) -> Vec<u8> {
    let sum: u32 = addr.iter().map(|&b| u32::from(b)).sum::<u32>() + u32::from(value);
    let chk = (0x80u32.wrapping_sub(sum & 0x7F)) & 0x7F;
    vec![
        0x41, 0x10, 0x42, 0x12, addr[0], addr[1], addr[2], value, chk as u8, 0xF7,
    ]
}

fn build_model(tracks: Vec<TrackData>, sysex: Vec<SysexEvent>) -> Arc<YinModel> {
    let conductor = ConductorData {
        tempo: AutomationLane {
            target: AutomationTarget::Tempo,
            track: 0,
            events: vec![AutomationEvent {
                id: 0,
                tick: 0,
                value: 120.0,
                shape: SegmentShape::Step,
            }],
        },
        time_sig: Vec::new(),
        key_sig: Vec::new(),
        markers: Vec::new(),
        lyrics: Vec::new(),
        chord: Vec::new(),
    };
    let mut model = YinModel {
        conductor: Arc::new(conductor),
        tracks: tracks.into_iter().map(Arc::new).collect(),
        meta: ProjectMeta {
            ppq: 480,
            ..ProjectMeta::default()
        },
        sysex_events: sysex,
        ..Default::default()
    };
    model.ensure_sysex_ids();
    model.rebuild();
    Arc::new(model)
}

fn engine_for(model: &Arc<YinModel>) -> AudioEngine {
    let layout = crate::spawn::channels_for_model(model);
    let mut engine = AudioEngine::new(48_000, layout);
    engine.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(model),
    });
    engine.playback.playing = true;
    engine
}

fn advance_to_tick(engine: &mut AudioEngine, tick: u32) {
    let target = engine.tick_to_sample(tick);
    let mut out = vec![0.0f32; 512 * 2];
    while engine.sample_position() < target {
        let n = ((target - engine.sample_position()) as usize).min(512);
        engine.render(&mut out[..n * 2]);
    }
}

fn probe(engine: &AudioEngine, ch: usize) -> yinhe_synth::ChannelProbe {
    let dense = engine.channel_layout.dense_for(ch);
    assert_ne!(dense, u32::MAX);
    engine
        .synth
        .cpu_synth
        .debug_channel_probe(dense)
        .expect("probe")
}

#[test]
fn future_track_bank_does_not_change_initial_drum_mode() {
    let mut track = TrackData::new(0, 9); // GM 默认鼓 CH10
    track.program_change = vec![PcEvent {
        tick: 100,
        program: 0,
        bank_msb: 0, // 未来 melodic bank 声明
        bank_lsb: 0,
    }];
    let model = build_model(vec![track], Vec::new());
    let audio = crate::audio_model::AudioModel::from_model(&model);
    let decl0 = audio.percussion_declarations_at(0, &[false]);
    assert!(
        decl0.iter().rev().any(|&(ch, on)| ch == 9 && on),
        "tick 0 不得被未来 Bank 改成旋律: {decl0:?}"
    );
    let decl120 = audio.percussion_declarations_at(120, &[false]);
    assert!(
        decl120.iter().rev().any(|&(ch, on)| ch == 9 && !on),
        "tick 120 才应用未来 melodic Bank: {decl120:?}"
    );

    let mut engine = engine_for(&model);
    advance_to_tick(&mut engine, 50);
    assert_eq!(probe(&engine, 9).bank, 128, "tick50 仍是默认鼓组");
    advance_to_tick(&mut engine, 130);
    assert_eq!(probe(&engine, 9).bank, 0, "tick130 应用轨内 melodic Bank");
}

#[test]
fn channel_default_override_wins_before_device_timeline_and_reset_overwrites() {
    let mut model = build_model(
        vec![TrackData::new(0, 9)],
        vec![SysexEvent {
            tick: 100,
            track: 0,
            status: 0xF0,
            data: roland_dt1([0x40, 0x00, 0x7F], 0), // GS Reset 只复位端口 0
            id: 0,
        }],
    );
    {
        let m = Arc::make_mut(&mut model);
        m.ensure_channel_drum_defaults();
        m.channel_drum_defaults[9] = Some(false); // 显式默认旋律覆盖 GM CH10
        m.channel_instruments[9] = Some(yinhe_core::ChannelInstrument {
            bank_msb: 0,
            bank_lsb: 0,
            program: 0,
            is_drum: false,
        });
    }
    // 连续播放到 tick50：用户默认关鼓生效。
    let mut play = engine_for(&model);
    advance_to_tick(&mut play, 50);
    assert_eq!(probe(&play, 9).bank, 0, "默认旋律覆盖 GM CH10");
    // seek 到同一位置：前缀重放从工程初态开始，保持一致。
    play.seek_to(play.tick_to_sample(50));
    advance_to_tick(&mut play, 51);
    assert_eq!(probe(&play, 9).bank, 0, "seek 初期保持默认旋律");

    // 跨过 GS Reset：设备时间线把当前映射恢复为设备默认（CH10 鼓组），但不删除工程默认。
    advance_to_tick(&mut play, 130);
    assert_eq!(
        probe(&play, 9).bank,
        128,
        "GS Reset 后当前状态回到设备默认鼓"
    );
    assert_eq!(
        model.channel_drum_default(9),
        Some(false),
        "设备 Reset 不改写工程默认属性"
    );
    play.seek_to(play.tick_to_sample(130));
    advance_to_tick(&mut play, 131);
    assert_eq!(probe(&play, 9).bank, 128, "seek 重放 Reset 前缀一致");
}

#[test]
#[ignore = "需要本地 GENERAL SERUM MIDI 文件"]
fn general_serum_ch10_ch11_timeline_views_and_seek_banks() {
    let path = std::env::var("YINHE_TEST_GENERAL_SERUM").unwrap_or_else(|_| {
        "/Users/jieneng/Downloads/BotB 60184 Kot and A64 - ~ GENERAL SERUM ~.mid".into()
    });
    let model = yinhe_midi::parse_path(&path)
        .unwrap_or_else(|e| panic!("缺少或无法解析 GENERAL SERUM 样本 {path}: {e}"));
    let ch10 = 9u8; // port0 CH10
    let ch11 = 10u8; // port0 CH11
    let v10_159 = model.channel_drum_view(ch10, 159);
    let v10_160 = model.channel_drum_view(ch10, 160);
    assert_eq!(
        v10_159.current_map,
        yinhe_core::channel_drum::ChannelDrumMap::Map1
    );
    assert_eq!(
        v10_160.current_map,
        yinhe_core::channel_drum::ChannelDrumMap::Map1
    );
    assert_eq!(
        v10_160.source.kind,
        yinhe_core::channel_drum::ChannelDrumSourceKind::RhythmPart
    );
    let v11_163 = model.channel_drum_view(ch11, 163);
    let v11_164 = model.channel_drum_view(ch11, 164);
    assert_eq!(
        v11_163.current_map,
        yinhe_core::channel_drum::ChannelDrumMap::Off
    );
    assert_eq!(
        v11_164.current_map,
        yinhe_core::channel_drum::ChannelDrumMap::Map2
    );
    assert_eq!(v11_164.mode, yinhe_types::midi_interpret::DeviceMode::Gs);
    assert!(v11_164.source.sysex_id.is_some());
    assert_eq!(v11_164.default_override, None, "时间线不改写工程默认鼓属性");
}
