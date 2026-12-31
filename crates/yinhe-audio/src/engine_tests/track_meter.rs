//! R2：AR 来源轨电平与 MIX 通道电平分离。

use super::*;
use std::sync::Arc;

fn render_and_levels(engine: &mut AudioEngine, blocks: usize, buf: &mut [f32]) -> Vec<(f32, f32)> {
    for _ in 0..blocks {
        engine.render(buf);
    }
    engine.publish_track_levels();
    engine.meter.track_levels.lock().unwrap().clone()
}

#[test]
fn source_track_meters_isolate_shared_channel_tracks_and_mix_fader() {
    let dir = tempfile::tempdir().unwrap();
    let sf2 = super::audio_correctness::write_test_sf2(dir.path());
    let mut t0 = TrackData::new(0, 0);
    t0.name = "Lead".into();
    let mut t1 = TrackData::new(0, 0);
    t1.name = "CCOnly".into();
    t1.automation_lanes = vec![AutomationLane {
        target: AutomationTarget::CC { controller: 7 },
        track: 1,
        events: vec![AutomationEvent {
            id: 0,
            tick: 0,
            value: 100.0 / 127.0,
            shape: SegmentShape::Step,
        }],
    }];
    let mut t2 = TrackData::new(0, 0);
    t2.name = "Later".into();
    let mut model = YinModel {
        tracks: vec![Arc::new(t0), Arc::new(t1), Arc::new(t2)],
        meta: ProjectMeta {
            ppq: 480,
            default_bpm: 120.0,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.load_track_notes(vec![
        vec![NoteEvent {
            start_tick: 0,
            end_tick: 120,
            key: 60,
            velocity: 100,
            id: 0,
        }],
        vec![],
        vec![NoteEvent {
            start_tick: 480,
            end_tick: 960,
            key: 64,
            velocity: 110,
            id: 0,
        }],
    ]);
    model.rebuild();
    let layout = crate::spawn::channels_for_model(&model);
    let dense = layout.dense_for(0);
    assert_ne!(dense, u32::MAX, "三轨共享 A01 同一通道");
    let mut engine = AudioEngine::new(48_000, layout.clone());
    engine.handle_command(AudioCommand::LoadModel {
        model: Arc::new(model),
    });
    let mut synth = yinhe_synth::CpuSynth::new(48_000);
    synth
        .load_dense_soundfonts(dense, &[sf2])
        .expect("load synthetic sf2");
    engine.synth.cpu_synth = synth;
    engine.sync_track_lc_routing();
    engine.handle_command(AudioCommand::Play { from_sample: 0 });
    let mut out = vec![0.0f32; 512 * 2];

    let levels = render_and_levels(&mut engine, 4, &mut out);
    assert_eq!(levels.len(), 3);
    assert!(
        levels[0].0 > 0.0 || levels[0].1 > 0.0,
        "发声轨应有来源峰值: {levels:?}"
    );
    assert_eq!(levels[1], (0.0, 0.0), "纯 CC 旁观轨必须保持空");
    assert_eq!(levels[2], (0.0, 0.0), "未来休止轨不得随旁观轨起伏");

    // 通道推子只影响 MIX 通道表，不改 AR 来源轨峰值。
    engine.mix.mixer.set_strip(
        dense as usize,
        yinhe_mixer::StripParams {
            gain: 0.25,
            ..Default::default()
        },
    );
    for _ in 0..2 {
        engine.render(&mut out);
    }
    engine.publish_track_levels();
    let levels_after = engine.meter.track_levels.lock().unwrap().clone();
    let synth_peak = engine.synth.cpu_synth.track_peak(0);
    assert!(synth_peak.0 > 0.0 || synth_peak.1 > 0.0);
    assert_eq!(levels_after[0], synth_peak, "AR 来源峰值等于轨道混音前峰值");
    let mix_peak = engine
        .mix
        .mixer
        .channel_meter_reading(dense as usize)
        .unwrap()
        .read();
    assert!(
        mix_peak.0 < synth_peak.0 && mix_peak.1 < synth_peak.1,
        "MIX 通道表应反映 post-fader 衰减: mix={mix_peak:?} source={synth_peak:?}"
    );

    // 跳到后段：只有后段轨发声，其他轨恢复为 0。
    engine.seek_to(engine.tick_to_sample(500));
    engine.playback.playing = true;
    let levels = render_and_levels(&mut engine, 6, &mut out);
    assert_eq!(levels[0], (0.0, 0.0), "前段轨无当前 voice");
    assert_eq!(levels[1], (0.0, 0.0));
    assert!(
        levels[2].0 > 0.0 || levels[2].1 > 0.0,
        "后段轨应有来源峰值: {levels:?}"
    );
}

#[test]
fn plugin_instrument_differs_from_source_track_meter() {
    // 共享插件只有混合返回：不把通道/插件返回峰值伪造为来源轨电平。
    let mut t = TrackData::new(0, 0);
    t.name = "Plugin".into();
    let mut model = YinModel {
        tracks: vec![Arc::new(t)],
        meta: ProjectMeta {
            ppq: 480,
            default_bpm: 120.0,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.load_track_notes(vec![vec![NoteEvent {
        start_tick: 0,
        end_tick: 480,
        key: 60,
        velocity: 100,
        id: 0,
    }]]);
    model.rebuild();
    let layout = crate::spawn::channels_for_model(&model);
    let mut engine = AudioEngine::new(48_000, layout);
    engine.handle_command(AudioCommand::LoadModel {
        model: Arc::new(model),
    });
    // 用最小处理器输出恒定音频，证明它进 MIX 通道但不伪造 AR 来源轨峰值。
    struct Tone;
    impl yinhe_mixer::InstrumentProcessor for Tone {
        fn process(
            &mut self,
            _events: &[yinhe_mixer::PluginEvent],
            l: &mut [f32],
            r: &mut [f32],
            _: u64,
        ) {
            l.fill(0.25);
            r.fill(0.25);
        }
        fn into_any(self: Box<Self>) -> Box<dyn std::any::Any + Send> {
            self
        }
    }
    let mut source = crate::instrument::InstrumentSource::new();
    source.chain.push(crate::instrument::InstrumentProc {
        slot_id: 1,
        params: Vec::new(),
        processor: Box::new(Tone),
    });
    engine.plugins.instruments[0] = Some(source);
    engine.handle_command(AudioCommand::Play { from_sample: 0 });
    let mut out = vec![0.0f32; 512 * 2];
    let levels = render_and_levels(&mut engine, 4, &mut out);
    assert_eq!(levels, vec![(0.0, 0.0)], "插件轨不伪造来源峰值");
    let mix = engine.mix.mixer.channel_meter_reading(0).unwrap().read();
    assert!(mix.0 > 0.0, "插件混合返回仍进入 MIX 通道表");
}
