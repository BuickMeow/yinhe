//! M5：控制器顺序、设备状态、往返与任意位置起播回归。

use super::*;
use std::sync::{Arc, Mutex};
use yinhe_mixer::{InstrumentProcessor, PluginEvent};

fn vlq(mut value: u32) -> Vec<u8> {
    let mut out = vec![(value & 0x7F) as u8];
    value >>= 7;
    while value > 0 {
        out.push(((value & 0x7F) | 0x80) as u8);
        value >>= 7;
    }
    out.reverse();
    out
}

/// 构造单轨 SMF（事件已按 tick 顺序，事件字节包含 status）。
fn single_track_smf(events: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut body = Vec::new();
    // 默认 120 BPM tempo
    body.extend(vlq(0));
    body.extend([0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20]);
    let mut last = 0u32;
    for (tick, bytes) in events {
        body.extend(vlq(tick.saturating_sub(last)));
        body.extend_from_slice(bytes);
        last = *tick;
    }
    body.extend(vlq(last));
    body.extend([0xFF, 0x2F, 0x00]);
    let mut smf = b"MThd".to_vec();
    smf.extend(6u32.to_be_bytes());
    smf.extend(0u16.to_be_bytes()); // format 0
    smf.extend(1u16.to_be_bytes()); // one track
    smf.extend(480u16.to_be_bytes());
    smf.extend(b"MTrk");
    smf.extend((body.len() as u32).to_be_bytes());
    smf.extend(body);
    smf
}

struct Capture {
    seen: Arc<Mutex<Vec<PluginEvent>>>,
}

impl InstrumentProcessor for Capture {
    fn process(&mut self, events: &[PluginEvent], _l: &mut [f32], _r: &mut [f32], _pos: u64) {
        self.seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend_from_slice(events);
    }
    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any + Send> {
        self
    }
}

fn install_capture(engine: &mut AudioEngine, dense: usize) -> Arc<Mutex<Vec<PluginEvent>>> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut source = crate::instrument::InstrumentSource::new();
    source.chain.push(crate::instrument::InstrumentProc {
        slot_id: 1,
        params: Vec::new(),
        processor: Box::new(Capture {
            seen: Arc::clone(&seen),
        }),
    });
    engine.plugins.instruments[dense] = Some(source);
    seen
}

fn captured_midi(events: &[PluginEvent]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for ev in events {
        match ev {
            PluginEvent::Midi { data, .. } => out.push(data.to_vec()),
            PluginEvent::NoteOn {
                channel,
                key,
                velocity,
                ..
            } => out.push(vec![
                0x90 | (*channel & 0x0F),
                *key,
                (velocity * 127.0).round().clamp(0.0, 127.0) as u8,
            ]),
            PluginEvent::NoteOff { channel, key, .. } => {
                out.push(vec![0x80 | (*channel & 0x0F), *key, 0])
            }
            _ => {}
        }
    }
    out
}

fn interleaved_bank_pc_notes_smf() -> Vec<u8> {
    single_track_smf(&[
        (0, vec![0xB0, 0, 8]),    // CC0=8
        (0, vec![0xC0, 40]),      // PC40
        (0, vec![0x90, 72, 100]), // NoteOn72
        (0, vec![0xB0, 0, 1]),    // CC0=1
        (0, vec![0xC0, 41]),      // PC41
        (0, vec![0x90, 60, 100]), // NoteOn60
        (240, vec![0x80, 72, 0]),
        (240, vec![0x80, 60, 0]),
    ])
}

/// 同轨同 tick：CC0=8 → PC40 → NoteOn72 → CC0=1 → PC41 → NoteOn60。
/// 实际播放必须逐条保序，Bank1 不能被 max 聚合吞掉；chase 与导出重读一致。
#[test]
fn same_tick_bank_pc_interleave_preserves_order_in_playback_chase_and_export() {
    let smf = interleaved_bank_pc_notes_smf();
    let model = Arc::new(yinhe_midi::parse_bytes(&smf).expect("parse"));
    let layout = crate::spawn::channels_for_model(&model);
    let mut engine = AudioEngine::new(48_000, layout.clone());
    engine.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(&model),
    });
    engine.playback.playing = true;
    let dense = engine.channel_layout.dense_for(0);
    assert_ne!(dense, u32::MAX);
    let seen = install_capture(&mut engine, dense as usize);
    engine.dispatch_and_find_next(0, 480);
    let mut block = vec![0.0f32; 512 * 2];
    engine.render(&mut block);
    let midi = captured_midi(&seen.lock().unwrap());
    let expected: Vec<Vec<u8>> = vec![
        vec![0xB0, 0, 8],
        vec![0xC0, 40, 0],
        vec![0x90, 72, 100],
        vec![0xB0, 0, 1],
        vec![0xC0, 41, 0],
        vec![0x90, 60, 100],
    ];
    assert_eq!(
        &midi[..expected.len()],
        expected.as_slice(),
        "实际播放顺序错误: {midi:?}"
    );

    // 内置音源（无插件）探针：tick0 最终状态为 Bank 1 / Program 41。
    let mut builtin = AudioEngine::new(48_000, layout.clone());
    builtin.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(&model),
    });
    builtin.playback.playing = true;
    builtin.dispatch_and_find_next(0, 480);
    let mut builtin_block = vec![0.0f32; 512 * 2];
    builtin.render(&mut builtin_block);
    let p = builtin
        .synth
        .cpu_synth
        .debug_channel_probe(dense)
        .expect("probe");
    assert_eq!(p.program, 41);
    assert_eq!((p.bank, p.bank_lsb), (1, 0));

    // chase：同 tick 多条 Bank/PC 按顺序应用，最终状态一致。
    let states = crate::spawn::compute_chase_states_for_test(&model, 0, &[false]);
    let state = states[0].as_ref().expect("state");
    assert_eq!(state.program, 41);
    assert_eq!((state.bank_msb, state.bank_lsb), (1, 0));
    let mut seek = AudioEngine::new(48_000, layout.clone());
    seek.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(&model),
    });
    seek.seek_to(0);
    seek.apply_chase_result(&states, &[]);
    let p = seek
        .synth
        .cpu_synth
        .debug_channel_probe(dense)
        .expect("probe");
    assert_eq!(p.program, 41);
    assert_eq!((p.bank, p.bank_lsb), (1, 0));

    // 导出 → 重读后再次实际播放，顺序与状态必须保持。
    let exported = yinhe_midi::write_to_bytes(&model).expect("export");
    let reparsed = Arc::new(yinhe_midi::parse_bytes(&exported).expect("reparse"));
    let layout2 = crate::spawn::channels_for_model(&reparsed);
    let mut engine2 = AudioEngine::new(48_000, layout2);
    engine2.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(&reparsed),
    });
    engine2.playback.playing = true;
    let dense2 = engine2.channel_layout.dense_for(0);
    let seen2 = install_capture(&mut engine2, dense2 as usize);
    engine2.dispatch_and_find_next(0, 480);
    engine2.render(&mut block);
    let midi2 = captured_midi(&seen2.lock().unwrap());
    assert_eq!(
        &midi2[..expected.len()],
        expected.as_slice(),
        "导出重读后播放顺序错误: {midi2:?}"
    );
}

/// 自构造双 preset SF2：program 40 采样极低幅度（近似静音），program 41
/// 为可听正弦循环；用于验证同 tick 交错 PC 下每个音符实际使用的预设。
fn write_two_program_sf2(dir: &std::path::Path) -> std::path::PathBuf {
    const SR: u32 = 48_000;
    const FRAMES: usize = 2048;
    const GEN_INSTRUMENT: u16 = 41;
    const GEN_SAMPLE_ID: u16 = 53;
    const GEN_SAMPLE_MODES: u16 = 54;

    fn push_chunk(out: &mut Vec<u8>, id: &[u8; 4], body: &[u8]) {
        out.extend_from_slice(id);
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(body);
        if body.len() % 2 == 1 {
            out.push(0);
        }
    }
    fn list(body: &[u8], typ: &[u8; 4]) -> Vec<u8> {
        let mut chunks = Vec::with_capacity(body.len() + 8);
        chunks.extend_from_slice(typ);
        chunks.extend_from_slice(body);
        chunks
    }
    fn fixed_name(text: &str) -> [u8; 20] {
        let mut name = [0u8; 20];
        let bytes = text.as_bytes();
        let n = bytes.len().min(19);
        name[..n].copy_from_slice(&bytes[..n]);
        name
    }
    fn make_gen(id: u16, amount: i16) -> Vec<u8> {
        let mut out = Vec::with_capacity(4);
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&amount.to_le_bytes());
        out
    }

    let mut smpl = Vec::with_capacity(FRAMES * 4);
    for (freq, amp) in [(220.0f32, 10.0f32), (375.0f32, 0.4 * i16::MAX as f32)] {
        for i in 0..FRAMES {
            let phase = 2.0 * std::f32::consts::PI * freq * i as f32 / SR as f32;
            let v = (phase.sin() * amp) as i16;
            smpl.extend_from_slice(&v.to_le_bytes());
        }
    }
    let mut sdta_chunks = Vec::new();
    push_chunk(&mut sdta_chunks, b"smpl", &smpl);
    let sdta = list(&sdta_chunks, b"sdta");

    let mut shdr = Vec::new();
    for (idx, name) in ["quiet40", "loud41"].iter().enumerate() {
        let mut rec = Vec::with_capacity(46);
        rec.extend_from_slice(&fixed_name(name));
        let start = (idx * FRAMES) as u32;
        let end = ((idx + 1) * FRAMES) as u32;
        rec.extend_from_slice(&start.to_le_bytes());
        rec.extend_from_slice(&end.to_le_bytes());
        rec.extend_from_slice(&start.to_le_bytes());
        rec.extend_from_slice(&(end - 1).to_le_bytes());
        rec.extend_from_slice(&SR.to_le_bytes());
        rec.push(60);
        rec.push(0);
        rec.extend_from_slice(&0u16.to_le_bytes());
        rec.extend_from_slice(&1u16.to_le_bytes());
        assert_eq!(rec.len(), 46);
        shdr.extend_from_slice(&rec);
    }
    let mut eos = [0u8; 46];
    eos[..3].copy_from_slice(b"EOS");
    shdr.extend_from_slice(&eos);

    let mut inst = Vec::new();
    for (idx, name) in ["quiet40", "loud41"].iter().enumerate() {
        let mut rec = Vec::with_capacity(22);
        rec.extend_from_slice(&fixed_name(name));
        rec.extend_from_slice(&(idx as u16).to_le_bytes());
        assert_eq!(rec.len(), 22);
        inst.extend_from_slice(&rec);
    }
    let mut eoi = [0u8; 22];
    eoi[..3].copy_from_slice(b"EOI");
    inst.extend_from_slice(&eoi);

    let mut ibag = Vec::new();
    for idx in 0..2u16 {
        ibag.extend_from_slice(&(idx * 2).to_le_bytes());
        ibag.extend_from_slice(&0u16.to_le_bytes());
    }
    let mut igen = Vec::new();
    for idx in 0..2i16 {
        igen.extend(make_gen(GEN_SAMPLE_ID, idx));
        igen.extend(make_gen(GEN_SAMPLE_MODES, 1));
    }

    let mut pbag = Vec::new();
    for idx in 0..2u16 {
        pbag.extend_from_slice(&idx.to_le_bytes());
        pbag.extend_from_slice(&0u16.to_le_bytes());
    }
    let mut pgen = Vec::new();
    for idx in 0..2i16 {
        pgen.extend(make_gen(GEN_INSTRUMENT, idx));
    }

    let mut phdr = Vec::new();
    for (preset, name, bag) in [(40u16, "quiet40", 0u16), (41, "loud41", 1)] {
        let mut rec = Vec::with_capacity(38);
        rec.extend_from_slice(&fixed_name(name));
        rec.extend_from_slice(&preset.to_le_bytes());
        rec.extend_from_slice(&0u16.to_le_bytes());
        rec.extend_from_slice(&bag.to_le_bytes());
        rec.extend_from_slice(&0u32.to_le_bytes());
        rec.extend_from_slice(&0u32.to_le_bytes());
        rec.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(rec.len(), 38);
        phdr.extend_from_slice(&rec);
    }
    let mut eop = [0u8; 38];
    eop[..3].copy_from_slice(b"EOP");
    phdr.extend_from_slice(&eop);

    let mut pdta_chunks = Vec::new();
    push_chunk(&mut pdta_chunks, b"phdr", &phdr);
    push_chunk(&mut pdta_chunks, b"pbag", &pbag);
    push_chunk(&mut pdta_chunks, b"pmod", &[]);
    push_chunk(&mut pdta_chunks, b"pgen", &pgen);
    push_chunk(&mut pdta_chunks, b"inst", &inst);
    push_chunk(&mut pdta_chunks, b"ibag", &ibag);
    push_chunk(&mut pdta_chunks, b"imod", &[]);
    push_chunk(&mut pdta_chunks, b"igen", &igen);
    push_chunk(&mut pdta_chunks, b"shdr", &shdr);
    let pdta = list(&pdta_chunks, b"pdta");

    let mut sfbk = Vec::new();
    push_chunk(&mut sfbk, b"LIST", &sdta);
    push_chunk(&mut sfbk, b"LIST", &pdta);
    let mut file = Vec::with_capacity(12 + sfbk.len());
    file.extend_from_slice(b"RIFF");
    file.extend_from_slice(&(sfbk.len() as u32).to_le_bytes());
    file.extend_from_slice(b"sfbk");
    file.extend_from_slice(&sfbk);
    let path = dir.join("two_programs.sf2");
    std::fs::write(&path, file).expect("write sf2");
    path
}

fn interleaved_pc_notes_smf(include_first_note: bool) -> Vec<u8> {
    let mut events = vec![];
    if include_first_note {
        events.push((0, vec![0xC0, 40]));
        events.push((0, vec![0x90, 72, 100]));
    }
    events.push((0, vec![0xC0, 41]));
    events.push((0, vec![0x90, 60, 100]));
    events.push((4800, vec![0x80, 72, 0]));
    events.push((4800, vec![0x80, 60, 0]));
    single_track_smf(&events)
}

fn render_rms(smf: &[u8], sf2: &std::path::Path, frames: usize) -> (f64, usize) {
    let model = Arc::new(yinhe_midi::parse_bytes(smf).expect("parse"));
    let layout = crate::spawn::channels_for_model(&model);
    let mut engine = AudioEngine::new(48_000, layout);
    engine.handle_command(AudioCommand::LoadModel { model });
    engine
        .synth
        .cpu_synth
        .load_dense_soundfonts(0, std::slice::from_ref(&sf2.to_path_buf()))
        .expect("load sf2");
    engine.mix.mixer_params.ensure_ap(0);
    let params = engine.mix.mixer_params.clone();
    engine.set_mixer_params(params);
    engine.sync_track_lc_routing();
    engine.playback.playing = true;
    // 触发实时复音预算上限（limit = 64），但两个音符都应被容纳。
    engine.adapt_voice_budget(
        std::time::Duration::from_millis(80),
        std::time::Duration::from_millis(10),
        0.0,
        1000,
    );
    let limit = engine.synth.voice_budget.onset_limit();
    assert!(limit.is_some(), "应进入复音预算受限路径");
    assert!(limit.unwrap() >= 2, "预算应容纳两个音符: {limit:?}");
    let mut out = vec![0.0f32; frames];
    engine.render(&mut out);
    let voices = engine.synth.cpu_synth.voice_count();
    let start = frames / 4;
    let rms = (out[start..]
        .iter()
        .map(|v| f64::from(*v) * f64::from(*v))
        .sum::<f64>()
        / (frames - start) as f64)
        .sqrt();
    (rms, voices)
}

/// 复音预算 onset_limit 生效时：同 tick 交错 PC/NoteOn 的每个音符必须使用
/// 各自生效时刻的 Program，不能因统一延迟 start 而全部用最终 Program。
#[test]
fn onset_budget_interleaved_notes_use_their_own_program_from_real_presets() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sf2 = write_two_program_sf2(dir.path());
    let smf = interleaved_pc_notes_smf(true);
    let (rms_both, voices_both) = render_rms(&smf, &sf2, 8192);
    let reference_smf = interleaved_pc_notes_smf(false);
    let (rms_ref, voices_ref) = render_rms(&reference_smf, &sf2, 8192);
    assert_eq!(voices_both, 2, "预算受限仍应容纳两个音符");
    assert_eq!(voices_ref, 1);
    assert!(rms_ref > 1e-4, "program 41 参考应产生有效音频: {rms_ref}");
    // 正确：key72 使用 program40（近似静音），只有 key60 的 program41 出声。
    // 旧缺陷：两音都在最终 PC41 后起音，两个都走 program41，RMS 约 ×√2。
    assert!(
        rms_both <= rms_ref * 1.2,
        "交错音符使用了最终 Program: both={rms_both:.6} ref={rms_ref:.6}"
    );
    assert!(
        rms_both >= rms_ref * 0.8,
        "正确 Program 的音符不应丢失: both={rms_both:.6} ref={rms_ref:.6}"
    );
}

fn m5_state_smf() -> Vec<u8> {
    let mut ev = Vec::new();
    // tick 0: RPN0=24、PC37、Bank MSB=5、PB +0.5、CC11=100
    ev.extend([
        (0, vec![0xB0, 101, 0]),
        (0, vec![0xB0, 100, 0]),
        (0, vec![0xB0, 6, 24]),
        (0, vec![0xB0, 38, 0]),
        (0, vec![0xB0, 0, 5]),
        (0, vec![0xC0, 37]),
        (0, vec![0xE0, 0, 96]), // raw 12288 = 0.5 normalized
        (0, vec![0xB0, 11, 100]),
    ]);
    // tick 10: 已知 CC96 步进 RPN0 → 24.01；随后 RPN1=96.00
    ev.push((10, vec![0xB0, 96, 0]));
    ev.extend([
        (10, vec![0xB0, 101, 0]),
        (10, vec![0xB0, 100, 1]),
        (10, vec![0xB0, 6, 96]),
        (10, vec![0xB0, 38, 0]),
    ]);
    // tick 20: 未知 NRPN 0x1234 = 64/0
    ev.extend([
        (20, vec![0xB0, 99, 0x24]),
        (20, vec![0xB0, 98, 0x34]),
        (20, vec![0xB0, 6, 64]),
        (20, vec![0xB0, 38, 0]),
    ]);
    // tick 30: RPN2=70 后 CC96 → 71
    ev.extend([
        (30, vec![0xB0, 101, 0]),
        (30, vec![0xB0, 100, 2]),
        (30, vec![0xB0, 6, 70]),
        (30, vec![0xB0, 96, 0]),
    ]);
    // tick 40: CC121 重置；随后裸 CC6=55
    ev.push((40, vec![0xB0, 121, 0]));
    ev.push((40, vec![0xB0, 6, 55]));
    // tick 50: 再次写未知 NRPN；tick 60 未知 CC96 保留为普通 CC
    ev.extend([
        (50, vec![0xB0, 99, 0x24]),
        (50, vec![0xB0, 98, 0x34]),
        (50, vec![0xB0, 6, 20]),
    ]);
    ev.push((60, vec![0xB0, 96, 7]));
    // tick 70: PB 回中心
    ev.push((70, vec![0xE0, 0, 64]));
    single_track_smf(&ev)
}

fn m5_new_engine(model: &Arc<YinModel>) -> AudioEngine {
    let layout = crate::spawn::channels_for_model(model);
    let mut engine = AudioEngine::new(48_000, layout);
    engine.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(model),
    });
    engine.playback.playing = true;
    engine
}

fn m5_advance(engine: &mut AudioEngine, sample: u64) {
    let mut out = vec![0.0f32; 512 * 2];
    while engine.sample_position() < sample {
        let frames = ((sample - engine.sample_position()) as usize).min(512);
        engine.render(&mut out[..frames * 2]);
    }
}

fn m5_assert_probe_eq(
    got: &yinhe_synth::ChannelProbe,
    want: &yinhe_synth::ChannelProbe,
    ctx: &str,
) {
    assert!((got.pitch_bend - want.pitch_bend).abs() < 1e-4, "{ctx}: pb");
    assert!(
        (got.pitch_bend_sensitivity - want.pitch_bend_sensitivity).abs() < 1e-4,
        "{ctx}: pbs {} vs {}",
        got.pitch_bend_sensitivity,
        want.pitch_bend_sensitivity
    );
    assert!((got.fine_tune - want.fine_tune).abs() < 0.05, "{ctx}: fine");
    assert!(
        (got.coarse_tune - want.coarse_tune).abs() < 1e-4,
        "{ctx}: coarse"
    );
    assert!(
        (got.pitch_multiplier - want.pitch_multiplier).abs() < 1e-4,
        "{ctx}: mult"
    );
    assert_eq!(got.program, want.program, "{ctx}: program");
    assert_eq!(
        (got.bank, got.bank_lsb),
        (want.bank, want.bank_lsb),
        "{ctx}: bank"
    );
    for cc in 0..128usize {
        if matches!(cc, 6 | 38 | 96 | 97 | 98..=101 | 120..=123) {
            continue;
        }
        assert_eq!(got.cc[cc], want.cc[cc], "{ctx}: cc{cc}");
    }
}

/// M5 控制器状态（RPN/未知 NRPN/CC96/97/CC121/裸 CC6/PB）在事件 tick 前、
/// 正好命中、之后以及反复跳转时与连续播放一致，不遗漏也不重复应用增量。
#[test]
fn m5_controller_states_match_continuous_playback_across_boundaries_and_repeated_seek() {
    let smf = m5_state_smf();
    let model = Arc::new(yinhe_midi::parse_bytes(&smf).expect("parse"));
    let ticks = [0u32, 10, 20, 30, 40, 50, 60, 70];
    for event_tick in ticks {
        let targets: Vec<u32> = if event_tick == 0 {
            vec![0, 1]
        } else {
            vec![event_tick - 1, event_tick, event_tick + 1]
        };
        for target_tick in targets {
            let ctx = format!("target={target_tick}");
            let mut seek = m5_new_engine(&model);
            let target_sample = seek.tick_to_sample(target_tick);
            seek.seek_to(target_sample);
            assert_eq!(seek.current_tick(), target_tick);
            let chase = crate::spawn::compute_chase_states_for_test(
                &model,
                seek.current_tick(),
                &seek.playback.skip_track,
            );
            seek.apply_chase_result(&chase, &[]);
            // 同一 chase 结果重复应用不得把相对增量重复生效。
            let dense = seek.channel_layout.dense_for(0);
            let once = seek
                .synth
                .cpu_synth
                .debug_channel_probe(dense)
                .expect("probe");
            seek.apply_chase_result(&chase, &[]);
            let twice = seek
                .synth
                .cpu_synth
                .debug_channel_probe(dense)
                .expect("probe");
            m5_assert_probe_eq(&twice, &once, &format!("{ctx} repeat"));

            let ref_sample = target_sample.max(1) + 1;
            let mut reference = m5_new_engine(&model);
            m5_advance(&mut reference, ref_sample);
            let want = reference
                .synth
                .cpu_synth
                .debug_channel_probe(dense)
                .expect("probe");
            m5_assert_probe_eq(&once, &want, &ctx);
        }
    }

    // 指定目标 tick 反复来回跳转：每次结果一致且不累积增量。
    for target_tick in [5u32, 15, 35, 45, 65, 75] {
        let sample = AudioEngine::new(48_000, crate::spawn::channels_for_model(&model))
            .tick_to_sample(target_tick);
        let mut last: Option<yinhe_synth::ChannelProbe> = None;
        for _ in 0..4 {
            let mut seek = m5_new_engine(&model);
            seek.seek_to(sample);
            let chase = crate::spawn::compute_chase_states_for_test(
                &model,
                seek.current_tick(),
                &seek.playback.skip_track,
            );
            seek.apply_chase_result(&chase, &[]);
            let dense = seek.channel_layout.dense_for(0);
            let p = seek
                .synth
                .cpu_synth
                .debug_channel_probe(dense)
                .expect("probe");
            if let Some(prev) = &last {
                m5_assert_probe_eq(&p, prev, &format!("repeat seek tick {target_tick}"));
            }
            last = Some(p);
        }
    }
}

/// 用可测音域内的小弯音比例（固定 +6 半音）实际渲染双预设 SF2 的频率，
/// 核实 RPN0 24/36/48/96/127 与 127+非零 LSB 均未被截到 24。
#[test]
fn pitch_bend_range_values_produce_actual_expected_pitch_without_24_clamp() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sf2 = write_two_program_sf2(dir.path());
    let sr = 48_000u32;
    let base_hz = 375.0f64;
    let expected_cents = 6.0f64;
    let expected_hz = base_hz * 2f64.powf(expected_cents / 12.0);
    for (msb, lsb) in [
        (24u8, 0u8),
        (36, 0),
        (48, 0),
        (96, 0),
        (127, 0),
        (127, 50),
        (127, 127),
    ] {
        let sens = f64::from(msb) + f64::from(lsb) / 100.0;
        let bend = expected_cents / sens;
        let mut synth = yinhe_synth::CpuSynth::new(sr);
        synth.set_interpolation(1);
        synth
            .load_dense_soundfonts(0, std::slice::from_ref(&sf2))
            .expect("load sf2");
        synth.send_event(yinhe_synth::SynthEvent::NoteOn {
            track: 0,
            sample: 0,
            channel: 0,
            key: 60,
            velocity: 100,
            end_sample: u64::MAX,
        });
        synth.apply_chase(
            0,
            &[
                yinhe_synth::ControlEvent::ProgramChange(41),
                yinhe_synth::ControlEvent::Raw(101, 0.0),
                yinhe_synth::ControlEvent::Raw(100, 0.0),
                yinhe_synth::ControlEvent::Raw(6, f32::from(msb)),
                yinhe_synth::ControlEvent::Raw(38, f32::from(lsb)),
                yinhe_synth::ControlEvent::PitchBend(bend as f32),
            ],
        );
        let frames = 24_000usize;
        let mut buffers: Vec<yinhe_mixer::ChannelBuffers> = vec![yinhe_mixer::ChannelBuffers {
            left: vec![0.0; frames],
            right: vec![0.0; frames],
        }];
        synth.render_range(&mut buffers, 0, frames);
        let left = &buffers[0].left;
        let start = 4_800usize;
        let mut crossings = 0usize;
        for i in start + 1..frames {
            if left[i - 1] < 0.0 && left[i] >= 0.0 {
                crossings += 1;
            }
        }
        let seconds = (frames - start) as f64 / f64::from(sr);
        let got_hz = crossings as f64 / seconds;
        assert!(
            (got_hz - expected_hz).abs() / expected_hz < 0.03,
            "RPN0 {msb}+{lsb}: rendered {got_hz:.1} Hz, expect {expected_hz:.1} Hz",
        );
    }
}
