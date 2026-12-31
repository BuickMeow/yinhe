//! 音频正确性持续回归：纯自主构造音色/事件，不依赖私人 MIDI 或第三方音色。
//!
//! 覆盖：非静音/静音区间、PCM 全有限、确定性波形与差分、不同块长、自构造
//! SF2 的 LFO + 弯音换速、空工程首个音符（两种到达顺序）、Undo/Redo 后播放。
//! 全部场景同时断言最终输出安全防线未被触发，避免用静音掩盖正确性问题。

use super::*;

/// 自构造最小 SF2：单 preset(0/0) → 单 instrument → 40 帧/周期正弦循环采样，
/// 带 Mod LFO/Vib LFO → Pitch 调制，用于覆盖 SF2 LFO 与块内换速路径。
pub(super) fn write_test_sf2(dir: &std::path::Path) -> std::path::PathBuf {
    const SR: u32 = 48_000;
    const FRAMES: usize = 2_048;
    const GEN_MODLFO_TO_PITCH: u16 = 5;
    const GEN_VIBLFO_TO_PITCH: u16 = 6;
    const GEN_FREQ_MODLFO: u16 = 22;
    const GEN_FREQ_VIBLFO: u16 = 24;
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

    // sdta: 单声道 16-bit 正弦采样（循环区间 0..FRAMES-1）。
    let mut smpl = Vec::with_capacity(FRAMES * 2);
    for i in 0..FRAMES {
        let phase = 2.0 * std::f32::consts::PI * 40.0 * i as f32 / FRAMES as f32;
        let v = (phase.sin() * 0.35 * i16::MAX as f32) as i16;
        smpl.extend_from_slice(&v.to_le_bytes());
    }
    let mut sdta_chunks = Vec::new();
    push_chunk(&mut sdta_chunks, b"smpl", &smpl);
    let sdta = list(&sdta_chunks, b"sdta");

    // shdr: 一个有效采样 + EOS 终止记录（46 字节）。
    let mut shdr = Vec::new();
    let mut rec = Vec::with_capacity(46);
    rec.extend_from_slice(&fixed_name("tone"));
    rec.extend_from_slice(&0u32.to_le_bytes()); // start
    rec.extend_from_slice(&(FRAMES as u32).to_le_bytes()); // end
    rec.extend_from_slice(&0u32.to_le_bytes()); // loop_start
    rec.extend_from_slice(&((FRAMES - 1) as u32).to_le_bytes()); // loop_end
    rec.extend_from_slice(&SR.to_le_bytes());
    rec.push(60); // originalPitch
    rec.push(0); // pitchCorrection
    rec.extend_from_slice(&0u16.to_le_bytes()); // sampleLink
    rec.extend_from_slice(&1u16.to_le_bytes()); // sampleType (mono)
    assert_eq!(rec.len(), 46);
    shdr.extend_from_slice(&rec);
    let mut eos = [0u8; 46];
    eos[..3].copy_from_slice(b"EOS");
    shdr.extend_from_slice(&eos);

    // inst: 单个 instrument + EOI 终止记录（22 字节）。
    let mut inst = Vec::new();
    let mut inst_rec = Vec::with_capacity(22);
    inst_rec.extend_from_slice(&fixed_name("inst"));
    inst_rec.extend_from_slice(&0u16.to_le_bytes()); // bagNdx
    assert_eq!(inst_rec.len(), 22);
    inst.extend_from_slice(&inst_rec);
    let mut eoi = [0u8; 22];
    eoi[..3].copy_from_slice(b"EOI");
    inst.extend_from_slice(&eoi);

    // igen: 采样 + 连续循环 + LFO 音高调制。
    let make_gen = |id: u16, amount: i16| {
        let mut out = Vec::with_capacity(4);
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&amount.to_le_bytes());
        out
    };
    let mut igen = Vec::new();
    igen.extend(make_gen(GEN_SAMPLE_ID, 0));
    igen.extend(make_gen(GEN_SAMPLE_MODES, 1)); // LoopContinuous
    igen.extend(make_gen(GEN_MODLFO_TO_PITCH, 600)); // ±600 cents
    igen.extend(make_gen(GEN_VIBLFO_TO_PITCH, 300)); // ±300 cents
    igen.extend(make_gen(GEN_FREQ_MODLFO, 0)); // 8.176 Hz
    igen.extend(make_gen(GEN_FREQ_VIBLFO, 0));

    // pgen: preset zone → instrument 0。
    let mut pgen = Vec::new();
    pgen.extend(make_gen(GEN_INSTRUMENT, 0));
    // 各 zone 一个 bag 条目（gen 0.., mod 0..），末尾索引由 chunk 长度确定。
    let mut ibag = Vec::new();
    ibag.extend_from_slice(&0u16.to_le_bytes());
    ibag.extend_from_slice(&0u16.to_le_bytes());
    let mut pbag = Vec::new();
    pbag.extend_from_slice(&0u16.to_le_bytes());
    pbag.extend_from_slice(&0u16.to_le_bytes());

    // phdr: 单 preset(0/0) + EOP 终止记录（38 字节）。
    let mut phdr = Vec::new();
    let mut phdr_rec = Vec::with_capacity(38);
    phdr_rec.extend_from_slice(&fixed_name("preset"));
    phdr_rec.extend_from_slice(&0u16.to_le_bytes()); // preset
    phdr_rec.extend_from_slice(&0u16.to_le_bytes()); // bank
    phdr_rec.extend_from_slice(&0u16.to_le_bytes()); // presetBagNdx
    phdr_rec.extend_from_slice(&0u32.to_le_bytes()); // library
    phdr_rec.extend_from_slice(&0u32.to_le_bytes()); // genre
    phdr_rec.extend_from_slice(&0u32.to_le_bytes()); // morphology
    assert_eq!(phdr_rec.len(), 38);
    phdr.extend_from_slice(&phdr_rec);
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
    let path = dir.join("tone.sf2");
    std::fs::write(&path, file).expect("write sf2");
    path
}

fn engine_for_model(model: YinModel, sfz: &std::path::Path, sr: u32) -> AudioEngine {
    let layout = crate::spawn::channels_for_model(&model);
    let mut engine = AudioEngine::new(sr, layout);
    engine.load_model(&Arc::new(model));
    engine
        .synth
        .cpu_synth
        .load_dense_soundfonts(0, std::slice::from_ref(&sfz.to_path_buf()))
        .expect("load test tone");
    engine.mix.mixer_params.ensure_ap(0);
    let params = engine.mix.mixer_params.clone();
    engine.set_mixer_params(params);
    engine.sync_track_lc_routing();
    engine
}

fn render_frames(engine: &mut AudioEngine, block: usize, total_frames: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(total_frames * 2);
    let mut buf = vec![0.0f32; block * 2];
    let mut done = 0usize;
    while done < total_frames {
        let n = block.min(total_frames - done);
        let slice = &mut buf[..n * 2];
        engine.render(slice);
        out.extend_from_slice(slice);
        done += n;
    }
    out
}

fn max_abs_diff(a: &[f32], b: &[f32]) -> f32 {
    assert_eq!(a.len(), b.len(), "波形长度应一致");
    a.iter()
        .zip(b)
        .fold(0.0f32, |m, (x, y)| m.max((x - y).abs()))
}

/// 确定性 FNV-1a 64 位采样摘要（仅用于比较，不作为跨版本固定金值）。
fn waveform_digest(samples: &[f32]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &s in samples {
        for byte in s.to_bits().to_le_bytes() {
            h ^= u64::from(byte);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

/// 自构造 SFZ 音色 + 有效/静音两段：有效段非零，静音段严格全零，PCM 全有限。
#[test]
fn sfz_active_and_silent_regions_are_finite_and_exact() {
    let sr = 48_000u32;
    let dir = tempfile::tempdir().expect("tempdir");
    let sfz = write_test_tone(dir.path(), sr);
    // 120 BPM / 480 PPQ：1 tick = 50 samples。0.25s 发音 + 0.75s 静音。
    let model = make_model_with_notes(vec![(60, 0, 240, 100, 0)]);
    let mut engine = engine_for_model(model, &sfz, sr);
    engine.playback.playing = true;

    let mut out = Vec::new();
    let mut block = vec![0.0f32; 512 * 2];
    for b in 0..96 {
        engine.render(&mut block);
        let active = (b * 512) < 11_000;
        if active {
            assert!(
                block.iter().any(|&v| v.abs() > 1e-4),
                "有效段第 {b} 块应非静音"
            );
        } else if b * 512 >= 16_000 {
            assert!(
                block.iter().all(|&v| v == 0.0),
                "静音段第 {b} 块应严格为 0，peak={}",
                peak(&block)
            );
        }
        out.extend_from_slice(&block);
    }
    assert!(out.iter().all(|v| v.is_finite()), "PCM 必须全有限");
    assert!(
        engine.output_safety().muted_blocks == 0,
        "正常场景不得触发最终输出静音防线"
    );
}

/// 同一工程两次独立渲染逐样本一致（确定性），并输出稳定摘要。
#[test]
fn deterministic_waveform_matches_across_fresh_engines() {
    let sr = 48_000u32;
    let dir = tempfile::tempdir().expect("tempdir");
    let sfz = write_test_tone(dir.path(), sr);
    let model = || make_model_with_notes(vec![(60, 0, 360, 100, 0), (67, 80, 480, 88, 0)]);

    let mut a_engine = engine_for_model(model(), &sfz, sr);
    a_engine.playback.playing = true;
    let a = render_frames(&mut a_engine, 512, 8_192);
    let mut b_engine = engine_for_model(model(), &sfz, sr);
    b_engine.playback.playing = true;
    let b = render_frames(&mut b_engine, 512, 8_192);

    assert!(a.iter().all(|v| v.is_finite()), "PCM 必须全有限");
    assert!(peak(&a) > 1e-3, "测试场景应有可听输出");
    let diff = max_abs_diff(&a, &b);
    let da = waveform_digest(&a);
    let db = waveform_digest(&b);
    eprintln!("[audio-correctness] deterministic digest={da:016x} max_diff={diff}");
    assert_eq!(da, db, "两次确定性渲染摘要必须一致");
    assert!(diff <= 1e-6, "确定性渲染波形差应≈0，max_diff={diff}");
    assert!(
        a_engine.output_safety().muted_blocks == 0 && b_engine.output_safety().muted_blocks == 0,
        "正常场景不得触发安全防线"
    );
}

/// 不同块长渲染同一模型：波形差分保持在浮点误差内，PCM 全有限。
#[test]
fn block_size_does_not_change_waveform() {
    let sr = 48_000u32;
    let dir = tempfile::tempdir().expect("tempdir");
    let sfz = write_test_tone(dir.path(), sr);
    let model = make_model_with_notes(vec![(60, 0, 360, 100, 0), (64, 120, 480, 90, 0)]);
    let total = 8_192usize;
    let mut reference: Option<Vec<f32>> = None;
    for block in [64usize, 128, 512, 1024, 2048] {
        let mut engine = engine_for_model(model.clone(), &sfz, sr);
        engine.playback.playing = true;
        let out = render_frames(&mut engine, block, total);
        assert!(
            out.iter().all(|v| v.is_finite()),
            "block={block} PCM 全有限"
        );
        assert!(peak(&out) > 1e-3, "block={block} 应有非零输出");
        assert_eq!(engine.output_safety().muted_blocks, 0);
        if let Some(reference) = reference.as_ref() {
            let diff = max_abs_diff(&out, reference);
            eprintln!("[audio-correctness] block={block} max_diff={diff}");
            assert!(diff <= 1e-5, "block={block} 波形差超限: {diff}");
        } else {
            reference = Some(out);
        }
    }
}

/// 自构造 SF2（含 Mod/Vib LFO）+ 块内起音 + 弯音换速：全有限、幅度有界、
/// 不同块长波形一致、不触发安全防线。最低注：CpuSynth 直出未经引擎防线。
#[test]
fn sf2_lfo_and_speed_change_stays_bounded_across_block_sizes() {
    use crate::synth::{CpuSynth, SynthEvent};
    use yinhe_mixer::ChannelBuffers;

    let sr = 48_000u32;
    let dir = tempfile::tempdir().expect("tempdir");
    let sf2 = write_test_sf2(dir.path());
    let events = vec![
        SynthEvent::NoteOn {
            track: 0,
            sample: 0,
            channel: 0,
            key: 60,
            velocity: 100,
            end_sample: 48_000,
        },
        SynthEvent::Control {
            sample: 64,
            channel: 0,
            event: crate::synth::ControlEvent::PitchBend(0.6),
        },
        SynthEvent::NoteOn {
            track: 0,
            sample: 137,
            channel: 0,
            key: 67,
            velocity: 90,
            end_sample: 48_000,
        },
        SynthEvent::Control {
            sample: 300,
            channel: 0,
            event: crate::synth::ControlEvent::PitchBend(-0.5),
        },
        SynthEvent::Control {
            sample: 700,
            channel: 0,
            event: crate::synth::ControlEvent::PitchBend(0.0),
        },
        SynthEvent::NoteOn {
            track: 0,
            sample: 1_024,
            channel: 0,
            key: 72,
            velocity: 80,
            end_sample: 48_000,
        },
    ];
    let render = |block: usize| -> Vec<f32> {
        let mut synth = CpuSynth::new(sr);
        synth.set_interpolation(1);
        synth
            .load_dense_soundfonts(0, std::slice::from_ref(&sf2))
            .expect("load sf2");
        synth.load_events(events.clone());
        let mut out = Vec::new();
        let mut done = 0usize;
        while done < 8_192 {
            let n = block.min(8_192 - done);
            let mut bufs: Vec<ChannelBuffers> = (0..1)
                .map(|_| ChannelBuffers {
                    left: vec![0.0; n],
                    right: vec![0.0; n],
                })
                .collect();
            synth.render_range(&mut bufs, 0, n);
            for i in 0..n {
                out.push(bufs[0].left[i]);
                out.push(bufs[0].right[i]);
            }
            done += n;
        }
        out
    };

    let reference = render(512);
    assert!(
        reference.iter().all(|v| v.is_finite()),
        "SF2 LFO PCM 全有限"
    );
    let p = peak(&reference);
    assert!(p > 1e-3, "SF2 LFO 场景应有输出，peak={p}");
    assert!(p < 4.0, "SF2 LFO + 换速不得出现爆音级尖峰，peak={p}");
    assert!(
        reference.windows(2).any(|w| w[0] != w[1]),
        "SF2 LFO/换速场景应产生随时间变化的波形"
    );
    for block in [64usize, 128, 256, 1024] {
        let out = render(block);
        assert!(out.iter().all(|v| v.is_finite()), "block={block} 全有限");
        let diff = max_abs_diff(&out, &reference);
        eprintln!("[audio-correctness] sf2_lfo block={block} max_diff={diff}");
        assert!(diff <= 1e-4, "SF2 LFO block={block} 波形差超限: {diff}");
    }
}

/// 空工程（Master + 1 轨，OwnLc）写首音符后正式播放：两种异步到达顺序
/// （UpdateNotes 先/Play 先）都必须产生有限非零 PCM，且不触发安全防线。
#[test]
fn empty_new_project_first_note_produces_audio_in_both_arrival_orders() {
    let sr = 48_000u32;
    for play_first in [false, true] {
        let dir = tempfile::tempdir().expect("tempdir");
        let sfz = write_test_tone(dir.path(), sr);
        let mut doc = Document::empty_new_project();
        let mut engine = new_project_engine(&doc, sr, &sfz);

        if play_first {
            engine.handle_command(AudioCommand::Play { from_sample: 0 });
        }
        let (audio_model, yin_model, duration) = add_first_note_and_prepare(&mut doc, sr);
        engine.apply_notes_only(audio_model, yin_model, duration);
        if !play_first {
            engine.handle_command(AudioCommand::Play { from_sample: 0 });
        }

        let out = render_frames(&mut engine, 512, 512 * 4);
        assert!(
            out.iter().all(|v| v.is_finite()),
            "play_first={play_first} PCM 全有限"
        );
        assert!(
            peak(&out) > 1e-4,
            "play_first={play_first} 新建工程首音应非静音，peak={}",
            peak(&out)
        );
        assert_eq!(
            engine.output_safety().muted_blocks,
            0,
            "play_first={play_first} 不得靠安全静音通过"
        );
    }
}

/// Undo/Redo 后播放：撤销后无声、重做后恢复发声，且全过程 PCM 有限。
#[test]
fn undo_redo_changes_playback_audio_and_stays_finite() {
    let sr = 48_000u32;
    let dir = tempfile::tempdir().expect("tempdir");
    let sfz = write_test_tone(dir.path(), sr);
    let mut doc = Document::empty_new_project();
    let mut engine = new_project_engine(&doc, sr, &sfz);
    let (audio_model, yin_model, duration) = add_first_note_and_prepare(&mut doc, sr);
    engine.apply_notes_only(audio_model, yin_model, duration);
    let apply_notes = |doc: &Document, engine: &mut AudioEngine| {
        let (audio_model, yin_model, duration) =
            crate::prepare_model::prepare_notes(&doc.data.model, sr);
        engine.apply_notes_only(audio_model, yin_model, duration);
    };

    // 添加后播放：有声。
    apply_notes(&doc, &mut engine);
    engine.handle_command(AudioCommand::Play { from_sample: 0 });
    let added = render_frames(&mut engine, 512, 512 * 4);
    assert!(added.iter().all(|v| v.is_finite()));
    assert!(peak(&added) > 1e-4, "添加后应发声，peak={}", peak(&added));

    // 撤销后从头播放：静音。
    engine.handle_command(AudioCommand::Stop);
    assert!(doc.undo_with_sync().changed, "undo 应成功");
    apply_notes(&doc, &mut engine);
    engine.handle_command(AudioCommand::Play { from_sample: 0 });
    let undone = render_frames(&mut engine, 512, 512 * 4);
    assert!(undone.iter().all(|v| v.is_finite()), "撤销后 PCM 全有限");
    assert_eq!(peak(&undone), 0.0, "撤销后不应残留发声");

    // 重做后从头播放：恢复发声。
    engine.handle_command(AudioCommand::Stop);
    assert!(doc.redo_with_sync().changed, "redo 应成功");
    apply_notes(&doc, &mut engine);
    engine.handle_command(AudioCommand::Play { from_sample: 0 });
    let redone = render_frames(&mut engine, 512, 512 * 4);
    assert!(redone.iter().all(|v| v.is_finite()), "重做后 PCM 全有限");
    assert!(
        peak(&redone) > 1e-4,
        "重做后应恢复发声，peak={}",
        peak(&redone)
    );

    assert_eq!(engine.output_safety().muted_blocks, 0);
}
