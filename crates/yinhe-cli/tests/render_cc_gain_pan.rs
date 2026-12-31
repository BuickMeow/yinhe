//! 端到端回归：`yinhe-cli render` 离线导出必须把 CC7/10/11 经通道 DSP 应用到输出，
//! 不再把裸音源缓冲直接相加导致音量/声像失效。

use std::process::Command;

fn vlq(mut v: u32) -> Vec<u8> {
    let mut out = vec![(v & 0x7F) as u8];
    v >>= 7;
    while v > 0 {
        out.push(((v & 0x7F) | 0x80) as u8);
        v >>= 7;
    }
    out.reverse();
    out
}

fn write_test_sfz(dir: &std::path::Path) -> std::path::PathBuf {
    let wav = dir.join("tone.wav");
    let mut w = hound::WavWriter::create(
        &wav,
        hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .expect("create wav");
    // 2 秒 220Hz 正弦，电平适中
    for i in 0..96_000u32 {
        let s = (2.0 * std::f32::consts::PI * 220.0 * i as f32 / 48_000.0).sin() * 0.25;
        w.write_sample((s * i16::MAX as f32) as i16).unwrap();
    }
    w.finalize().unwrap();
    let sfz = dir.join("tone.sfz");
    std::fs::write(&sfz, "<region>\nsample=tone.wav key=60 volume=0\n").unwrap();
    sfz
}

fn rms_stereo(samples: &[f32], ch: usize, t0: f64, t1: f64, sr: usize) -> f64 {
    let i0 = (t0 * sr as f64) as usize;
    let i1 = (t1 * sr as f64) as usize;
    let n = (i1 - i0).max(1);
    let sum: f64 = (i0..i1)
        .map(|i| f64::from(samples[i * 2 + ch]).powi(2))
        .sum();
    (sum / n as f64).sqrt()
}

#[test]
fn cli_render_applies_cc7_volume_and_cc10_pan() {
    let dir = tempfile::tempdir().unwrap();
    let sfz = write_test_sfz(dir.path());

    // 三段音符（120 BPM，每段 1.0s）：
    // seg0: CC7=127, CC10=64（中置）；seg1: CC7=64（音量约 (64/127)^2 = -12.05dB）；seg2: CC10=127（极右，左声道近静音）
    let mut body: Vec<u8> = vec![0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20];
    let mut push_ev = |last: &mut u32, tick: u32, bytes: &[u8]| {
        body.extend(vlq(tick - *last));
        body.extend_from_slice(bytes);
        *last = tick;
    };
    let mut last = 0u32;
    push_ev(&mut last, 0, &[0xB0, 7, 127]);
    push_ev(&mut last, 0, &[0xB0, 10, 64]);
    push_ev(&mut last, 0, &[0x90, 60, 100]);
    push_ev(&mut last, 960, &[0x80, 60, 0]);
    push_ev(&mut last, 960, &[0xB0, 7, 64]);
    push_ev(&mut last, 960, &[0x90, 60, 100]);
    push_ev(&mut last, 1920, &[0x80, 60, 0]);
    push_ev(&mut last, 1920, &[0xB0, 7, 127]);
    push_ev(&mut last, 1920, &[0xB0, 10, 127]);
    push_ev(&mut last, 1920, &[0x90, 60, 100]);
    push_ev(&mut last, 2880, &[0x80, 60, 0]);
    body.extend([0x00, 0xFF, 0x2F, 0x00]);

    let mut smf = b"MThd".to_vec();
    smf.extend(6u32.to_be_bytes());
    smf.extend(0u16.to_be_bytes());
    smf.extend(1u16.to_be_bytes());
    smf.extend(480u16.to_be_bytes());
    smf.extend(b"MTrk");
    smf.extend((body.len() as u32).to_be_bytes());
    smf.extend(&body);
    let midi = dir.path().join("test.mid");
    std::fs::write(&midi, smf).unwrap();

    let wav_out = dir.path().join("out.wav");
    let output = Command::new(env!("CARGO_BIN_EXE_yinhe-cli"))
        .arg("render")
        .arg(&midi)
        .arg("--soundfont")
        .arg(&sfz)
        .arg("-o")
        .arg(&wav_out)
        .arg("--bit-depth")
        .arg("32f")
        .output()
        .expect("run yinhe-cli render");
    assert!(
        output.status.success(),
        "CLI render failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let mut reader = hound::WavReader::open(&wav_out).expect("open output wav");
    let samples: Vec<f32> = reader.samples::<f32>().map(|s| s.unwrap()).collect();
    let sr = 48_000usize;

    let base_r = rms_stereo(&samples, 1, 0.2, 0.8, sr);
    let seg1_r = rms_stereo(&samples, 1, 1.2, 1.8, sr);
    let seg2_l = rms_stereo(&samples, 0, 2.2, 2.8, sr);
    let seg2_r = rms_stereo(&samples, 1, 2.2, 2.8, sr);

    let cc7_rel_db = 20.0 * (seg1_r / base_r).log10();
    // (64/127)^2 = 0.254 → 20log10 = -11.9dB（10ms 斜坡已结束），允许 SFZ volume=0 偏差 1dB。
    assert!(
        (cc7_rel_db - (-11.9)).abs() < 1.0,
        "CC7=64 相对 CC7=127 衰减应为约 -11.9dB，实测 {cc7_rel_db:.2}dB"
    );
    assert!(
        seg2_l < seg2_r * 0.05,
        "CC10=127 应使左声道接近静音，实测 L={seg2_l:.5} R={seg2_r:.5}"
    );
}
