//! 极高 PPQ 下多个 tick 映射到同一 sample 时，实时、Chase 与 CLI 的时间因果一致。

use super::*;
use std::sync::Arc;
use yinhe_core::{ConductorData, NoteEvent, ProjectMeta, TrackData, YinModel};
use yinhe_types::{AutomationEvent, AutomationLane, AutomationTarget, SegmentShape};

const SR: u32 = 48_000;

fn ev(tick: u32, value: f32) -> AutomationEvent {
    AutomationEvent {
        id: 0,
        tick,
        value,
        shape: SegmentShape::Step,
    }
}

fn lane(cc: u8, tick: u32, value: f32) -> AutomationLane {
    AutomationLane {
        target: AutomationTarget::CC { controller: cc },
        track: 0,
        events: vec![ev(tick, value)],
    }
}

fn model(lanes: Vec<AutomationLane>, note_tick: u32) -> Arc<YinModel> {
    let conductor = ConductorData {
        tempo: AutomationLane {
            target: AutomationTarget::Tempo,
            track: 0,
            events: vec![ev(0, 120.0)],
        },
        time_sig: Vec::new(),
        key_sig: Vec::new(),
        markers: Vec::new(),
        lyrics: Vec::new(),
        chord: Vec::new(),
    };
    let mut track = TrackData::new(0, 0);
    track.name = "Lead".into();
    track.automation_lanes = lanes;
    let mut model = YinModel {
        conductor: Arc::new(conductor),
        tracks: vec![Arc::new(track)],
        meta: ProjectMeta {
            ppq: 96_000,
            default_bpm: 120.0,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.load_track_notes(vec![vec![NoteEvent {
        id: 0,
        start_tick: note_tick,
        end_tick: note_tick + 4000,
        key: 60,
        velocity: 100,
    }]]);
    model.rebuild();
    Arc::new(model)
}

fn new_engine(model: &Arc<YinModel>) -> AudioEngine {
    let layout = crate::spawn::channels_for_model(model);
    let mut engine = AudioEngine::new(SR, layout);
    engine.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(model),
    });
    engine.playback.playing = true;
    engine
}

fn probe_cc74(engine: &AudioEngine) -> u8 {
    let dense = engine.channel_layout.dense_for(0);
    engine
        .synth
        .cpu_synth
        .debug_channel_probe(dense)
        .expect("probe")
        .cc[74]
}

#[test]
fn same_sample_cross_tick_reset_cc_note_is_tick_ordered_in_realtime_and_chase() {
    // ppq=96000 / 120BPM / 48k：1 tick = 0.25 sample；tick 5/6/7 同落 sample 1。
    let model = model(vec![lane(121, 5, 0.0), lane(74, 6, 80.0 / 127.0)], 7);
    assert_eq!(
        (0..2)
            .map(|i| {
                let tick = 5 + i;
                crate::audio_model::tick_to_sample(
                    tick,
                    &model.tempo_map.tempo_segments,
                    model.tempo_map.ticks_per_beat,
                    SR as f64,
                )
            })
            .collect::<Vec<_>>(),
        vec![1, 1]
    );
    let mut engine = new_engine(&model);
    let mut out = vec![0.0f32; 512 * 2];
    engine.render(&mut out);
    assert_eq!(
        probe_cc74(&engine),
        80,
        "tick5 Reset 必须先于 tick6 CC74=80"
    );

    let ref_probe = engine
        .synth
        .cpu_synth
        .debug_channel_probe(engine.channel_layout.dense_for(0))
        .expect("probe ref");
    let mut seek = new_engine(&model);
    let sample = seek.tick_to_sample(7);
    seek.seek_to(sample);
    let chase = crate::spawn::compute_chase_states_for_test(
        &model,
        seek.current_tick(),
        &seek.playback.skip_track,
    );
    seek.apply_chase_result(&chase, &[]);
    let mut out2 = vec![0.0f32; 512 * 2];
    seek.render(&mut out2);
    let got = seek
        .synth
        .cpu_synth
        .debug_channel_probe(seek.channel_layout.dense_for(0))
        .expect("probe seek");
    assert_eq!(
        got.cc[74], ref_probe.cc[74],
        "seek+chase 与连续播放 CC74 一致"
    );
    assert_eq!(
        got.cc_set, ref_probe.cc_set,
        "seek+chase 与连续播放 cc_set 一致"
    );
    assert_eq!(probe_cc74(&seek), 80);
}

#[test]
fn same_sample_ticks_at_block_boundary_keep_tick_order() {
    // tick 2048/2049/2050 在 sample 512（第二块起点）同 sample：先 Reset 后 CC74。
    let reset_tick = 2048u32;
    let cc_tick = 2049u32;
    let note_tick = 2050u32;
    let model = model(
        vec![lane(121, reset_tick, 0.0), lane(74, cc_tick, 80.0 / 127.0)],
        note_tick,
    );
    let sample = |tick| {
        crate::audio_model::tick_to_sample(
            tick,
            &model.tempo_map.tempo_segments,
            model.tempo_map.ticks_per_beat,
            SR as f64,
        )
    };
    assert_eq!(sample(reset_tick), 512);
    assert_eq!(sample(cc_tick), 512);
    assert_eq!(sample(note_tick), 512);

    let mut engine = new_engine(&model);
    let mut out = vec![0.0f32; 512 * 2];
    engine.render(&mut out); // 块 0：0..512
    engine.render(&mut out); // 块 1：512..1024，tick 2048..2050 应在此块按顺序派发
    assert_eq!(
        probe_cc74(&engine),
        80,
        "块边界 sample 上 tick 2048 Reset 必须早于 tick 2049 CC74=80"
    );

    // 同 sample 的 seek 目标按右连续 tick 包含全部事件；与连续播放结果一致。
    let mut seek = new_engine(&model);
    seek.seek_to(512);
    let chase = crate::spawn::compute_chase_states_for_test(
        &model,
        seek.current_tick(),
        &seek.playback.skip_track,
    );
    seek.apply_chase_result(&chase, &[]);
    seek.render(&mut out);
    assert_eq!(probe_cc74(&seek), 80, "块边界 seek+chase CC74=80");
}

#[test]
fn same_sample_cross_tick_cross_track_reset_cc_note_is_tick_ordered() {
    let lead = {
        let mut t = TrackData::new(0, 0);
        t.name = "Lead".into();
        t.automation_lanes = vec![lane(74, 6, 80.0 / 127.0)];
        t
    };
    let setup = {
        let mut t = TrackData::new(0, 0);
        t.name = "Setup".into();
        t
    };
    let conductor = ConductorData {
        tempo: AutomationLane {
            target: AutomationTarget::Tempo,
            track: 0,
            events: vec![ev(0, 120.0)],
        },
        ..Default::default()
    };
    let mut model = YinModel {
        conductor: Arc::new(conductor),
        // 低轨号 Lead 在后 tick，高轨号 Setup 在前 tick：轨序不得压过 tick。
        tracks: vec![Arc::new(lead), Arc::new(setup)],
        meta: ProjectMeta {
            ppq: 96_000,
            default_bpm: 120.0,
            ..ProjectMeta::default()
        },
        sysex_events: vec![yinhe_core::SysexEvent {
            tick: 5,
            track: 1,
            status: 0xF0,
            data: vec![0x7E, 0x7F, 0x09, 0x01, 0xF7],
            id: 0,
        }],
        ..Default::default()
    };
    model.load_track_notes(vec![
        vec![NoteEvent {
            id: 0,
            start_tick: 7,
            end_tick: 4000,
            key: 60,
            velocity: 100,
        }],
        Vec::new(),
    ]);
    model.ensure_sysex_ids();
    model.rebuild();
    let model = Arc::new(model);
    let mut engine = new_engine(&model);
    let mut out = vec![0.0f32; 512 * 2];
    engine.render(&mut out);
    assert_eq!(
        probe_cc74(&engine),
        80,
        "跨轨 tick5 Reset 必须先于 tick6 CC74=80"
    );
    assert!(
        !engine.playback.active_notes.is_empty(),
        "tick7 NoteOn 应起音"
    );
    let dense = engine.channel_layout.dense_for(0);
    let p = engine
        .synth
        .cpu_synth
        .debug_channel_probe(dense)
        .expect("probe");
    assert!(p.cc_set & (1u128 << 74) != 0);
    assert_eq!(p.cc[72], 0);
}
