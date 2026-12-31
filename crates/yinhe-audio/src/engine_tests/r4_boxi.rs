//! R4 波隙漂浮 A07/A08 真实样本回归（独奏/跳转/循环/离线/UI 交接）。

use super::r4_state_solo::{SR, engine_for, probe};
use super::*;

/// 读取本地波隙漂浮样本；ignored 样本用例缺文件必须失败，不得静默通过。
fn boxi_floating_model() -> Arc<YinModel> {
    let path = std::env::var("YINHE_TEST_BOXI_MIDI").unwrap_or_else(|_| {
        "/Users/jieneng/Downloads/波隙漂浮（MIDI）/JINGYAN&灵社幻声 - 波隙漂浮.mid".into()
    });
    let model = yinhe_midi::parse_path(&path)
        .unwrap_or_else(|e| panic!("缺少或无法解析波隙漂浮样本 {path}: {e}"));
    Arc::new(model)
}

/// 按 global channel + 源轨索引核对样本身份（A07=ch6/track9，A08=ch7/track10）。
fn boxi_channel_fixture(
    model: &Arc<YinModel>,
    global_ch: usize,
    expected_track: usize,
) -> (usize, u32) {
    let has_notes = |track_idx: usize| {
        model
            .notes
            .iter()
            .flat_map(|bucket| bucket.iter())
            .any(|n| n.track as usize == track_idx)
    };
    let track_idx = model
        .tracks
        .iter()
        .enumerate()
        .find(|(i, t)| {
            t.kind == yinhe_core::TrackKind::Midi
                && t.midi_target_channel() == Some(global_ch as u8)
                && has_notes(*i)
        })
        .map(|(i, _)| i)
        .unwrap_or_else(|| panic!("找不到 global_ch={global_ch} 的有音符轨"));
    assert_eq!(track_idx, expected_track, "源轨索引必须与界面标签一致");
    assert_eq!(
        model.tracks[track_idx].global_channel(),
        global_ch as u8,
        "global channel"
    );
    let first_tick = model
        .notes
        .iter()
        .flat_map(|bucket| bucket.iter())
        .filter(|n| n.track as usize == track_idx)
        .map(|n| n.start_tick)
        .min()
        .expect("有音符轨首音");
    assert_eq!(first_tick, 251_520, "首音 tick");
    (track_idx, first_tick)
}

/// 比较 A07 关键控制状态（全部 CC/cc_set、Program/Bank、PB/调音）。
fn assert_boxi_state_eq(
    got: &yinhe_synth::ChannelProbe,
    want: &yinhe_synth::ChannelProbe,
    ctx: &str,
) {
    assert_eq!(got.program, want.program, "{ctx}: program");
    assert_eq!(
        (got.bank, got.bank_lsb),
        (want.bank, want.bank_lsb),
        "{ctx}: bank"
    );
    assert_eq!(got.cc, want.cc, "{ctx}: cc[128]");
    assert_eq!(got.cc_set, want.cc_set, "{ctx}: cc_set");
    assert!(
        (got.pitch_bend - want.pitch_bend).abs() < 1e-4,
        "{ctx}: pitch_bend {} vs {}",
        got.pitch_bend,
        want.pitch_bend
    );
    assert!(
        (got.pitch_bend_sensitivity - want.pitch_bend_sensitivity).abs() < 1e-4,
        "{ctx}: pitch_bend_sensitivity {} vs {}",
        got.pitch_bend_sensitivity,
        want.pitch_bend_sensitivity
    );
    assert!(
        (got.fine_tune - want.fine_tune).abs() < 0.1,
        "{ctx}: fine_tune {} vs {}",
        got.fine_tune,
        want.fine_tune
    );
    assert!(
        (got.coarse_tune - want.coarse_tune).abs() < 1e-4,
        "{ctx}: coarse_tune {} vs {}",
        got.coarse_tune,
        want.coarse_tune
    );
}

/// 单台 AudioEngine 栈体积较大；测试里需要多台时用独立栈帧装箱，避免 debug
/// 测试线程 2MB 栈同时驻留多份引擎临时量导致栈溢出。
#[inline(never)]
fn boxed_engine(model: &Arc<YinModel>) -> Box<AudioEngine> {
    Box::new(engine_for(model))
}

fn render_to_sample(engine: &mut AudioEngine, target: u64) {
    let mut out = vec![0.0f32; 512 * 2];
    while engine.sample_position() < target {
        let frames = ((target - engine.sample_position()) as usize).min(512);
        engine.render(&mut out[..frames * 2]);
    }
}

/// 固定推进 `frames` 帧（允许跨越循环回绕，不要求绝对 sample 单调递增）。
fn render_frames(engine: &mut AudioEngine, mut frames: u64) {
    let mut out = vec![0.0f32; 512 * 2];
    while frames > 0 {
        let n = (frames as usize).min(512);
        engine.render(&mut out[..n * 2]);
        frames -= n as u64;
    }
}

/// Solo 恢复回归（A07/A08 分离）：global channel 与源轨索引参数化。
fn run_boxi_solo_restore(
    model: &Arc<YinModel>,
    global_ch: usize,
    expected_track: usize,
    expected_pb: f32,
    label: &str,
) {
    let (track_idx, first_tick) = boxi_channel_fixture(model, global_ch, expected_track);
    let dense = crate::spawn::channels_for_model(model).dense_for(global_ch);
    let mut engine = engine_for(model);
    let target_tick = first_tick + 32;
    let target_sample = engine.tick_to_sample(target_tick);
    engine.seek_to(target_sample);
    let chase = crate::spawn::compute_chase_states_for_test(
        model,
        engine.current_tick(),
        &engine.playback.skip_track,
    );
    engine.apply_chase_result(&chase, &[]);
    let mut out = vec![0.0f32; 512 * 2];
    for _ in 0..4 {
        engine.render(&mut out);
    }
    let before = engine
        .synth
        .cpu_synth
        .debug_channel_probe(dense)
        .expect("probe");
    assert_eq!(before.cc[74], 127, "{label}: 首音附近 CC74=127");
    assert_eq!(before.cc[91], 127, "{label}: 首音附近 CC91=127");
    assert_eq!(before.cc[73], 72, "{label}: 首音附近 CC73=72");
    assert_eq!(before.cc[11], 56, "{label}: 首音附近 CC11=56");
    assert!(
        (before.pitch_bend - expected_pb).abs() < 1e-4,
        "{label}: 首音同 tick 的 PB={} 应为 {expected_pb}",
        before.pitch_bend
    );

    let n = model.tracks.len();
    let control = vec![false; n];
    let notes_muted = vec![false; n];
    let mut solo_notes = vec![true; n];
    solo_notes[track_idx] = false;
    engine.apply_track_masks(&control, &notes_muted, &control, &solo_notes);
    engine.render(&mut out);
    let p = engine
        .synth
        .cpu_synth
        .debug_channel_probe(dense)
        .expect("probe");
    assert_boxi_state_eq(&p, &before, &format!("{label}: Solo 保持控制状态"));
    engine.apply_track_masks(&control, &solo_notes, &control, &notes_muted);
    engine.render(&mut out);
    let p = engine
        .synth
        .cpu_synth
        .debug_channel_probe(dense)
        .expect("probe");
    assert_boxi_state_eq(&p, &before, &format!("{label}: 退出 Solo 保持控制状态"));
}

/// A08（global ch7、源轨 10）首音附近 PB=max；保留原有回归。
#[test]
#[ignore = "需要本地波隙漂浮 MIDI 文件"]
fn boxi_floating_a08_solo_restore_keeps_automation_state() {
    let model = boxi_floating_model();
    run_boxi_solo_restore(&model, 7, 10, (16383.0 - 8192.0) / 8192.0, "A08");
}

/// A07（global ch6、源轨 9；界面标签 A07）首音附近 PB=center。
#[test]
#[ignore = "需要本地波隙漂浮 MIDI 文件"]
fn boxi_floating_a07_solo_restore_keeps_automation_state() {
    let model = boxi_floating_model();
    run_boxi_solo_restore(&model, 6, 9, 0.0, "A07");
}

/// 连续播放/跳转 chase/Solo 进入与取消/手动静音组合/循环回绕/离线导出模式
/// 对同一通道控制状态的一致性回归（A07/A08 参数化）。
fn run_boxi_channel_modes(
    model: &Arc<YinModel>,
    global_ch: usize,
    expected_track: usize,
    expected_pb: f32,
    label: &str,
) {
    let (track_idx, first_tick) = boxi_channel_fixture(model, global_ch, expected_track);
    let tick_to_sample = |tick: u32| {
        crate::audio_model::tick_to_sample(
            tick,
            &model.tempo_map.tempo_segments,
            model.tempo_map.ticks_per_beat,
            SR as f64,
        )
    };
    let t_before = first_tick - 120;
    let t_onset = first_tick + 32;
    let t_sustain = first_tick + 120;
    let t_later = first_tick + 480;
    let sect = |tick: u32| tick_to_sample(tick) + 2048;
    let a07_count = |engine: &AudioEngine| {
        engine
            .playback
            .active_notes
            .iter()
            .filter(|n| n.0.track as usize == track_idx)
            .count()
    };

    // 1) 连续播放基准：首音前、首音后、持续发声、后一段。
    // 每台 AudioEngine 体积较大：按块创建并及时释放，避免测试线程栈同时驻留多台引擎。
    let (
        ref_before,
        ref_onset,
        ref_onset_active,
        ref_onset_track,
        ref_sustain,
        ref_sustain_active,
        ref_sustain_track,
        ref_later,
        ref_later_active,
    ) = {
        let mut reference = boxed_engine(model);
        render_to_sample(&mut reference, sect(t_before));
        let ref_before = probe(&reference, global_ch);
        render_to_sample(&mut reference, sect(t_onset));
        let ref_onset = probe(&reference, global_ch);
        let ref_onset_active = reference.playback.active_notes.len();
        let ref_onset_track = a07_count(&reference);
        assert!(ref_onset_track > 0, "{label}: 首音后目标轨应在响");
        assert_eq!(ref_onset.cc[74], 127, "{label}: 首音附近 CC74=127");
        assert_eq!(ref_onset.cc[91], 127, "{label}: 首音附近 CC91=127");
        assert_eq!(ref_onset.cc[73], 72, "{label}: 首音附近 CC73=72");
        assert_eq!(ref_onset.cc[11], 56, "{label}: 首音附近 CC11=56");
        assert!(
            (ref_onset.pitch_bend - expected_pb).abs() < 1e-4,
            "{label}: PB={} 应为 {expected_pb}",
            ref_onset.pitch_bend
        );
        render_to_sample(&mut reference, sect(t_sustain));
        let ref_sustain = probe(&reference, global_ch);
        let ref_sustain_active = reference.playback.active_notes.len();
        let ref_sustain_track = a07_count(&reference);
        assert!(ref_sustain_track > 0, "{label}: 持续段目标轨应在响");
        render_to_sample(&mut reference, sect(t_later));
        let ref_later = probe(&reference, global_ch);
        let ref_later_active = reference.playback.active_notes.len();
        (
            ref_before,
            ref_onset,
            ref_onset_active,
            ref_onset_track,
            ref_sustain,
            ref_sustain_active,
            ref_sustain_track,
            ref_later,
            ref_later_active,
        )
    };

    // 2) 跳转 + chase（模拟 worker 异步返回后应用）。
    for (where_, tick, want) in [
        ("before", t_before, &ref_before),
        ("onset", t_onset, &ref_onset),
        ("sustain", t_sustain, &ref_sustain),
        ("later", t_later, &ref_later),
    ] {
        let mut seek = engine_for(model);
        let sample = tick_to_sample(tick);
        seek.seek_to(sample);
        let chase = crate::spawn::compute_chase_states_for_test(
            model,
            seek.current_tick(),
            &seek.playback.skip_track,
        );
        seek.apply_chase_result(&chase, &[]);
        render_to_sample(&mut seek, sect(tick));
        let got = probe(&seek, global_ch);
        assert_boxi_state_eq(&got, want, &format!("{label}: seek {where_}"));
    }

    let n = model.tracks.len();
    let control = vec![false; n];
    let notes_muted = vec![false; n];
    let mut solo_notes = vec![true; n];
    solo_notes[track_idx] = false;

    // 3) 开头即 Solo：整段只保留目标轨音符，控制时间线/状态与连续播放一致；
    //    持续段取消 Solo 后其他轨跨点音符恢复，后续状态仍一致。
    {
        let mut from_start = boxed_engine(model);
        from_start.apply_track_masks(&control, &notes_muted, &control, &solo_notes);
        render_to_sample(&mut from_start, sect(t_onset));
        assert_boxi_state_eq(
            &probe(&from_start, global_ch),
            &ref_onset,
            &format!("{label}: solo from start onset"),
        );
        assert_eq!(
            from_start.playback.active_notes.len(),
            ref_onset_track,
            "{label}: 开头 Solo 仅目标轨音符"
        );
        assert!(
            from_start
                .playback
                .active_notes
                .iter()
                .all(|n| n.0.track as usize == track_idx)
        );
        render_to_sample(&mut from_start, sect(t_sustain));
        assert_boxi_state_eq(
            &probe(&from_start, global_ch),
            &ref_sustain,
            &format!("{label}: solo from start sustain"),
        );
        assert_eq!(
            from_start.playback.active_notes.len(),
            ref_sustain_track,
            "{label}: 持续段 Solo 目标轨音符数不变"
        );
        // 取消独奏：恢复所有轨音符与跨点音符。
        from_start.apply_track_masks(&control, &solo_notes, &control, &notes_muted);
        render_to_sample(&mut from_start, sect(t_later));
        assert_boxi_state_eq(
            &probe(&from_start, global_ch),
            &ref_later,
            &format!("{label}: cancel solo later"),
        );
        assert_eq!(
            from_start.playback.active_notes.len(),
            ref_later_active,
            "{label}: 取消独奏后跨点音符集合恢复"
        );
    }

    // 4) 首音前 Solo、首音后退出：目标轨持续发声，控制状态不变，退出恢复。
    {
        let mut around_onset = boxed_engine(model);
        render_to_sample(&mut around_onset, tick_to_sample(t_before));
        around_onset.apply_track_masks(&control, &notes_muted, &control, &solo_notes);
        let solo_until = tick_to_sample(first_tick + 16);
        render_to_sample(&mut around_onset, solo_until);
        assert!(
            around_onset
                .playback
                .active_notes
                .iter()
                .all(|n| n.0.track as usize == track_idx),
            "{label}: 首音附近 Solo 播放中只应保留目标轨"
        );
        assert!(a07_count(&around_onset) > 0, "{label}: 首音后目标轨应发声");
        around_onset.apply_track_masks(&control, &solo_notes, &control, &notes_muted);
        render_to_sample(&mut around_onset, sect(t_onset));
        assert_boxi_state_eq(
            &probe(&around_onset, global_ch),
            &ref_onset,
            &format!("{label}: solo before onset restore"),
        );
        assert_eq!(
            around_onset.playback.active_notes.len(),
            ref_onset_active,
            "{label}: 首音后退出 Solo 恢复跨点音符集合"
        );
    }

    // 5) 持续发声时 Solo 进入/取消：目标轨在响音符不中断，控制状态不变。
    {
        let mut sustained = boxed_engine(model);
        render_to_sample(&mut sustained, sect(t_sustain));
        let before_toggle_track = a07_count(&sustained);
        assert_eq!(before_toggle_track, ref_sustain_track);
        sustained.apply_track_masks(&control, &notes_muted, &control, &solo_notes);
        assert_eq!(
            a07_count(&sustained),
            before_toggle_track,
            "{label}: 持续段 Solo 不得杀目标轨在响音符"
        );
        assert_boxi_state_eq(
            &probe(&sustained, global_ch),
            &ref_sustain,
            &format!("{label}: sustained solo"),
        );
        sustained.apply_track_masks(&control, &solo_notes, &control, &notes_muted);
        assert_eq!(
            sustained.playback.active_notes.len(),
            ref_sustain_active,
            "{label}: 持续段取消 Solo 恢复音符集合"
        );
        assert_boxi_state_eq(
            &probe(&sustained, global_ch),
            &ref_sustain,
            &format!("{label}: sustained cancel solo"),
        );
    }

    // 6) 手动静音组合：另一轨手动静音 + Solo 目标轨，退出 Solo 保留手动静音。
    let other_track = (0..n)
        .find(|&i| i != track_idx && model.tracks[i].kind == yinhe_core::TrackKind::Midi)
        .expect("另一 MIDI 轨");
    let mut manual_control = vec![false; n];
    let mut manual_notes = vec![false; n];
    manual_control[other_track] = true;
    manual_notes[other_track] = true;
    let mut manual_soloed = boxed_engine(model);
    manual_soloed.apply_track_masks(&control, &notes_muted, &manual_control, &manual_notes);
    render_to_sample(&mut manual_soloed, tick_to_sample(t_before));
    manual_soloed.apply_track_masks(&manual_control, &manual_notes, &manual_control, &solo_notes);
    render_to_sample(&mut manual_soloed, sect(t_onset));
    assert_boxi_state_eq(
        &probe(&manual_soloed, global_ch),
        &ref_onset,
        &format!("{label}: manual mute + solo"),
    );
    assert!(
        manual_soloed
            .playback
            .active_notes
            .iter()
            .all(|n| n.0.track as usize == track_idx)
    );
    manual_soloed.apply_track_masks(&manual_control, &solo_notes, &manual_control, &manual_notes);
    render_to_sample(&mut manual_soloed, sect(t_sustain));
    assert!(
        manual_soloed
            .playback
            .active_notes
            .iter()
            .all(|n| n.0.track as usize != other_track),
        "{label}: 退出 Solo 后手动静音轨仍不应发声"
    );
    assert_boxi_state_eq(
        &probe(&manual_soloed, global_ch),
        &ref_sustain,
        &format!("{label}: manual mute restored after solo"),
    );
    drop(manual_soloed);

    // 7) 循环回绕：第一圈 Solo 再退出，第二圈到首音附近状态仍一致。
    let loop_start_tick = first_tick - 120;
    let loop_end_tick = first_tick + 240;
    {
        let loop_start_sample = tick_to_sample(loop_start_tick);
        let loop_end_sample = tick_to_sample(loop_end_tick);
        let loop_states =
            crate::spawn::compute_chase_states_for_test(model, loop_start_tick, &control);
        let mut looped = boxed_engine(model);
        looped.seek_to(loop_start_sample);
        looped.apply_chase_result(&loop_states, &[]);
        looped.set_loop(true, loop_start_tick, loop_end_tick);
        looped.playback.loop_chase = Some(crate::engine::LoopChase {
            generation: looped.playback.chase_generation,
            start_tick: loop_start_tick,
            states: loop_states,
            plugin_params: Vec::new(),
        });
        render_to_sample(&mut looped, tick_to_sample(first_tick + 16));
        looped.apply_track_masks(&control, &notes_muted, &control, &solo_notes);
        render_to_sample(&mut looped, tick_to_sample(first_tick + 64));
        looped.apply_track_masks(&control, &solo_notes, &control, &notes_muted);
        let to_wrap = loop_end_sample + 1 - looped.sample_position();
        render_frames(&mut looped, to_wrap);
        assert!(
            looped.sample_position() > loop_start_sample
                && looped.sample_position() < loop_start_sample + 2048,
            "{label}: 循环回绕后应位于第二圈起点附近：pos={} start={loop_start_sample}",
            looped.sample_position()
        );
        render_to_sample(&mut looped, sect(t_onset));
        assert_boxi_state_eq(
            &probe(&looped, global_ch),
            &ref_onset,
            &format!("{label}: loop second lap after solo restore"),
        );
    }
    // 8) 离线导出模式忽略走带循环，连续渲染到同一位置状态一致。
    {
        let mut offline = boxed_engine(model);
        offline.export.export_mode = true;
        offline.playback.playing = false;
        offline.set_loop(true, loop_start_tick, loop_end_tick);
        offline.seek_to(0);
        offline.playback.playing = true;
        render_to_sample(&mut offline, sect(t_onset));
        assert_boxi_state_eq(
            &probe(&offline, global_ch),
            &ref_onset,
            &format!("{label}: offline export mode"),
        );
    }

    eprintln!(
        "[boxi-modes] {label} track={track_idx} global_ch={global_ch} first_tick={first_tick} pb={:.4} cc74={} cc91={} cc73={} cc11={} ok",
        ref_onset.pitch_bend,
        ref_onset.cc[74],
        ref_onset.cc[91],
        ref_onset.cc[73],
        ref_onset.cc[11]
    );
}

#[test]
#[ignore = "需要本地波隙漂浮 MIDI 文件"]
fn boxi_floating_a08_play_solo_seek_loop_modes_agree() {
    let model = boxi_floating_model();
    run_boxi_channel_modes(&model, 7, 10, (16383.0 - 8192.0) / 8192.0, "A08");
}

#[test]
#[ignore = "需要本地波隙漂浮 MIDI 文件"]
fn boxi_floating_a07_play_solo_seek_loop_modes_agree() {
    let model = boxi_floating_model();
    run_boxi_channel_modes(&model, 6, 9, 0.0, "A07");
}

/// 本地样本：从真实 A07 Document 的 GUI 独奏/取消（solo_track_overrides +
/// compute_*_skip_mask）生成 TrackMasks 交界给 AudioEngine，验证与连续播放一致。
#[test]
#[ignore = "需要本地波隙漂浮 MIDI 文件"]
fn boxi_floating_a07_ui_document_masks_handoff_to_engine() {
    let path = std::env::var("YINHE_TEST_BOXI_MIDI").unwrap_or_else(|_| {
        "/Users/jieneng/Downloads/波隙漂浮（MIDI）/JINGYAN&灵社幻声 - 波隙漂浮.mid".into()
    });
    let parsed = yinhe_midi::parse_path(&path)
        .unwrap_or_else(|e| panic!("缺少或无法解析波隙漂浮样本 {path}: {e}"));
    let mut doc = Document::from_model(
        "boxi.mid",
        parsed,
        yinhe_editor_core::QuantizePreset::Fraction(1, 4),
        yinhe_editor_core::QuantizePreset::Fraction(1, 16),
        Default::default(),
        Default::default(),
        None,
    )
    .expect("construct A07 document");
    let model = Arc::clone(&doc.data.model);
    let (track_idx, first_tick) = boxi_channel_fixture(&model, 6, 9);
    let ui_label = format!("A{:02}", (6 & 0x0F) + 1);
    assert_eq!(ui_label, "A07", "界面标签 A07 应与 global channel 6 一致");
    assert_eq!(model.tracks[track_idx].port, 0);
    assert_eq!(model.tracks[track_idx].channel, 6);
    let tick_to_sample = |tick: u32| {
        crate::audio_model::tick_to_sample(
            tick,
            &model.tempo_map.tempo_segments,
            model.tempo_map.ticks_per_beat,
            SR as f64,
        )
    };
    let t_before = first_tick - 120;
    let t_onset = first_tick + 32;
    let t_sustain = first_tick + 120;
    let sect = |tick: u32| tick_to_sample(tick) + 2048;

    // 连续播放基准（无独奏/无静音）。
    let (ref_onset, ref_active) = {
        let mut reference = engine_for(&model);
        render_to_sample(&mut reference, sect(t_onset));
        let ref_onset = probe(&reference, 6);
        let ref_active = reference.playback.active_notes.len();
        (ref_onset, ref_active)
    };

    // 模拟图层面板右键 A07 喇叭：只改 Document overrides，再按 UI→音频
    // 交接路径计算 TrackMasks 并送入引擎（与 audio_sync::sync_skip_tracks 同源）。
    let mut engine = engine_for(&model);
    render_to_sample(&mut engine, tick_to_sample(t_before));
    assert!(yinhe_editor_core::document::solo_track_overrides(
        &mut doc.edit.track_overrides,
        &model.tracks,
        track_idx
    ));
    let masks = crate::spawn::TrackMasks {
        control_skip: doc.compute_control_skip_mask(),
        note_skip: doc.compute_note_skip_mask(),
    };
    assert!(masks.control_skip.iter().all(|&s| !s), "独奏不旁通控制");
    assert!(!masks.note_skip[track_idx], "A07 音符可听");
    assert!(
        masks
            .note_skip
            .iter()
            .enumerate()
            .all(|(i, &skip)| i == track_idx || skip),
        "其他轨音符应隔离"
    );
    let n = masks.control_skip.len();
    let zero = vec![false; n];
    engine.apply_track_masks(&zero, &zero, &masks.control_skip, &masks.note_skip);
    render_to_sample(&mut engine, tick_to_sample(first_tick + 16));
    assert!(!engine.playback.active_notes.is_empty());
    assert!(
        engine
            .playback
            .active_notes
            .iter()
            .all(|n| n.0.track as usize == track_idx)
    );
    assert_boxi_state_eq(&probe(&engine, 6), &ref_onset, "A07 UI solo state");

    // 再次右键取消独奏：退出后控制/音符掩码回到共同基础，状态与连续播放一致。
    assert!(yinhe_editor_core::document::solo_track_overrides(
        &mut doc.edit.track_overrides,
        &model.tracks,
        track_idx
    ));
    let restored = crate::spawn::TrackMasks {
        control_skip: doc.compute_control_skip_mask(),
        note_skip: doc.compute_note_skip_mask(),
    };
    assert!(restored.control_skip.iter().all(|&s| !s));
    assert!(restored.note_skip.iter().all(|&s| !s));
    engine.apply_track_masks(
        &masks.control_skip,
        &masks.note_skip,
        &restored.control_skip,
        &restored.note_skip,
    );
    render_to_sample(&mut engine, sect(t_onset));
    assert_boxi_state_eq(&probe(&engine, 6), &ref_onset, "A07 UI cancel solo");
    assert_eq!(engine.playback.active_notes.len(), ref_active);

    // 手动静音 + 独奏组合：静音另一轨后 Solo A07，退出 Solo 仍保留手动静音。
    let other = (0..n)
        .find(|&i| i != track_idx && model.tracks[i].kind == yinhe_core::TrackKind::Midi)
        .expect("another MIDI track");
    doc.edit.track_overrides[other].muted = true;
    let manual = crate::spawn::TrackMasks {
        control_skip: doc.compute_control_skip_mask(),
        note_skip: doc.compute_note_skip_mask(),
    };
    assert!(manual.control_skip[other] && manual.note_skip[other]);
    engine.apply_track_masks(
        &restored.control_skip,
        &restored.note_skip,
        &manual.control_skip,
        &manual.note_skip,
    );
    assert!(yinhe_editor_core::document::solo_track_overrides(
        &mut doc.edit.track_overrides,
        &model.tracks,
        track_idx
    ));
    let mute_solo = crate::spawn::TrackMasks {
        control_skip: doc.compute_control_skip_mask(),
        note_skip: doc.compute_note_skip_mask(),
    };
    assert!(mute_solo.control_skip[other], "手动静音仍旁通其控制");
    assert!(!mute_solo.note_skip[track_idx]);
    assert!(mute_solo.note_skip[other]);
    engine.apply_track_masks(
        &manual.control_skip,
        &manual.note_skip,
        &mute_solo.control_skip,
        &mute_solo.note_skip,
    );
    render_to_sample(&mut engine, sect(t_sustain));
    assert!(
        engine
            .playback
            .active_notes
            .iter()
            .all(|n| n.0.track as usize == track_idx),
        "手动静音 + Solo 只应保留 A07"
    );
    assert!(yinhe_editor_core::document::solo_track_overrides(
        &mut doc.edit.track_overrides,
        &model.tracks,
        track_idx
    ));
    let after_mute_exit = crate::spawn::TrackMasks {
        control_skip: doc.compute_control_skip_mask(),
        note_skip: doc.compute_note_skip_mask(),
    };
    assert!(
        after_mute_exit.control_skip[other],
        "退出 Solo 保留手动静音控制掩码"
    );
    assert!(
        after_mute_exit.note_skip[other],
        "退出 Solo 保留手动静音音符掩码"
    );
    assert!(!after_mute_exit.note_skip[track_idx]);
    engine.apply_track_masks(
        &mute_solo.control_skip,
        &mute_solo.note_skip,
        &after_mute_exit.control_skip,
        &after_mute_exit.note_skip,
    );
    assert!(
        engine
            .playback
            .active_notes
            .iter()
            .all(|n| n.0.track as usize != other),
        "退出 Solo 后被手动静音的轨不发声"
    );
    eprintln!("[a07-ui-handoff] doc_track={track_idx} global_ch=6 label=A07 masks_ok");
}
