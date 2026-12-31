//! 新旧 SMF 解析器语义差分测试。
//!
//! 旧实现（midly 惰性迭代）作为测试内参考解析器保留；覆盖管线元信息、
//! 音符配对、自动化、RPN/NRPN、KAR、颜色、文本编码与容错边界。

#[path = "../src/kar.rs"]
mod kar;
mod legacy_parser;

use yinhe_core::{TrackData, YinModel};
use yinhe_midi::{MidiImportEncoding, parse_bytes_with_encoding};
use yinhe_types::NoteSource;

fn vlq(value: u32) -> Vec<u8> {
    let mut out = [0u8; 4];
    let mut n = 0;
    for i in (0..4).rev() {
        let b = ((value >> (i * 7)) & 0x7F) as u8;
        if n == 0 && b == 0 && i != 0 {
            continue;
        }
        out[n] = if i == 0 { b } else { b | 0x80 };
        n += 1;
    }
    out[..n].to_vec()
}

struct Track {
    bytes: Vec<u8>,
    last_tick: u32,
}

impl Track {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            last_tick: 0,
        }
    }

    fn raw(&mut self, tick: u32, bytes: &[u8]) {
        self.bytes
            .extend_from_slice(&vlq(tick.saturating_sub(self.last_tick)));
        self.bytes.extend_from_slice(bytes);
        self.last_tick = tick;
    }

    fn meta(&mut self, tick: u32, type_byte: u8, data: &[u8]) {
        let mut b = vec![0xFF, type_byte];
        b.extend_from_slice(&vlq(data.len() as u32));
        b.extend_from_slice(data);
        self.raw(tick, &b);
    }

    fn text(&mut self, tick: u32, type_byte: u8, text: &str) {
        self.meta(tick, type_byte, text.as_bytes());
    }

    fn midi(&mut self, tick: u32, status: u8, data: &[u8]) {
        let mut b = vec![status];
        b.extend_from_slice(data);
        self.raw(tick, &b);
    }

    fn note_on(&mut self, tick: u32, ch: u8, key: u8, vel: u8) {
        self.midi(tick, 0x90 | (ch & 0x0F), &[key & 0x7F, vel & 0x7F]);
    }

    fn note_off(&mut self, tick: u32, ch: u8, key: u8, vel: u8) {
        self.midi(tick, 0x80 | (ch & 0x0F), &[key & 0x7F, vel & 0x7F]);
    }

    fn finish(mut self) -> Vec<u8> {
        self.meta(self.last_tick, 0x2F, &[]);
        self.bytes
    }
}

fn smf(format: u16, tpq: u16, tracks: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"MThd");
    out.extend_from_slice(&6u32.to_be_bytes());
    out.extend_from_slice(&format.to_be_bytes());
    out.extend_from_slice(&(tracks.len() as u16).to_be_bytes());
    out.extend_from_slice(&tpq.to_be_bytes());
    for track in tracks {
        out.extend_from_slice(b"MTrk");
        out.extend_from_slice(&(track.len() as u32).to_be_bytes());
        out.extend_from_slice(track);
    }
    out
}

fn conductor_track() -> Track {
    let mut t = Track::new();
    t.text(0, 0x03, "Diff Song");
    t.text(0, 0x02, "Artist One");
    t.text(0, 0x02, "Artist Two");
    t.text(0, 0x02, "Artist One");
    t.meta(0, 0x51, &[0x07, 0xA1, 0x20]); // 120 BPM
    t.meta(10, 0x51, &[0x03, 0xD0, 0x90]); // 250 BPM
    t.meta(20, 0x51, &[0x05, 0x1B, 0xE8]); // 同 tick 后者生效
    t.meta(20, 0x51, &[0x06, 0x1A, 0x80]);
    t.meta(0, 0x58, &[3, 2, 24, 8]);
    t.meta(48, 0x58, &[6, 3, 24, 8]);
    t.meta(0, 0x59, &[2, 0]);
    t.meta(96, 0x59, &[0, 1]);
    t.text(0, 0x06, "Intro");
    t.text(4, 0x07, "Cue");
    t.text(8, 0x05, "la");
    t.text(16, 0x05, "li");
    t
}

fn basic_tracks() -> Vec<Vec<u8>> {
    let mut t1 = Track::new();
    t1.text(0, 0x03, "Lead");
    t1.meta(0, 0x21, &[2]); // port
    t1.meta(0, 0x20, &[3]); // channel prefix
    t1.midi(0, 0xC3, &[12]); // program
    t1.midi(0, 0xB3, &[0, 2]); // bank msb
    t1.midi(0, 0xB3, &[32, 5]); // bank lsb
    t1.note_on(0, 3, 60, 100);
    t1.note_on(10, 3, 60, 90); // 同键重叠，后进先出配对
    t1.note_off(20, 3, 60, 0);
    t1.note_off(30, 3, 60, 0);
    t1.note_on(30, 3, 64, 80);
    t1.note_on(40, 3, 64, 0); // NoteOn vel 0 = off
    t1.text(40, 0x05, "hello");
    t1.midi(50, 0xE3, &[0x00, 0x60]);
    t1.midi(60, 0xB3, &[1, 77]); // mod wheel
    t1.midi(65, 0xA3, &[2, 44]); // poly aftertouch
    t1.midi(70, 0xD3, &[99]); // channel aftertouch
    t1.note_on(80, 3, 67, 120); // 未关闭，旧实现丢弃或按结束？

    let mut t2 = Track::new();
    t2.text(0, 0x03, "Drums");
    t2.meta(0, 0x0A, &[0, 0x0F, 0x7F, 0, 10, 20, 30, 255]);
    t2.meta(0, 0x21, &[0]);
    t2.note_off(5, 0, 61, 0); // 孤立 NoteOff
    t2.note_on(10, 0, 36, 110);
    t2.note_off(20, 0, 36, 0);

    vec![conductor_track().finish(), t1.finish(), t2.finish()]
}

fn compare_models(label: &str, old: &YinModel, new: &YinModel) {
    assert_eq!(old.meta.name, new.meta.name, "{label}: meta.name");
    assert_eq!(old.meta.artist, new.meta.artist, "{label}: meta.artist");
    assert_eq!(old.meta.ppq, new.meta.ppq, "{label}: meta.ppq");
    assert_eq!(
        old.meta.language, new.meta.language,
        "{label}: meta.language"
    );
    let old_artists: Vec<&str> = old.meta.artists.iter().map(|a| a.name.as_str()).collect();
    let new_artists: Vec<&str> = new.meta.artists.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(old_artists, new_artists, "{label}: meta.artists");

    let oc = &old.conductor;
    let nc = &new.conductor;
    let tempo = |m: &YinModel| -> Vec<(u32, f32)> {
        m.conductor
            .tempo
            .events
            .iter()
            .map(|e| (e.tick, e.value))
            .collect()
    };
    assert_eq!(tempo(old), tempo(new), "{label}: conductor tempo");
    assert_eq!(
        old.conductor.time_sig, new.conductor.time_sig,
        "{label}: time_sig"
    );
    assert_eq!(
        old.conductor.key_sig, new.conductor.key_sig,
        "{label}: key_sig"
    );
    assert_eq!(
        old.conductor.markers, new.conductor.markers,
        "{label}: markers"
    );
    assert_eq!(
        old.conductor.lyrics, new.conductor.lyrics,
        "{label}: conductor lyrics"
    );
    assert_eq!(oc.chord, nc.chord, "{label}: conductor chord");

    assert_eq!(
        old.tracks.len(),
        new.tracks.len(),
        "{label}: track count (old={}, new={})",
        old.tracks.len(),
        new.tracks.len()
    );
    for (i, (ot, nt)) in old.tracks.iter().zip(&new.tracks).enumerate() {
        assert_eq!(ot.kind, nt.kind, "{label}: track {i} kind");
        // R1 起源轨空名原样保留；旧参考解析器会回退为 "Track N"，两种表示等价。
        let legacy_default = (ot.name.is_empty() && nt.name == format!("Track {i}"))
            || (nt.name.is_empty() && ot.name == format!("Track {i}"));
        assert!(
            ot.name == nt.name || legacy_default,
            "{label}: track {i} name old={:?} new={:?}",
            ot.name,
            nt.name
        );
        assert_eq!(ot.port, nt.port, "{label}: track {i} port");
        assert_eq!(ot.channel, nt.channel, "{label}: track {i} channel");
        assert_eq!(
            ot.channel_prefix, nt.channel_prefix,
            "{label}: track {i} channel_prefix"
        );
        assert_eq!(ot.color, nt.color, "{label}: track {i} color");
        assert_eq!(
            ot.program_change, nt.program_change,
            "{label}: track {i} program_change"
        );
        assert_eq!(ot.lyrics, nt.lyrics, "{label}: track {i} lyrics");
        assert_eq!(ot.chord, nt.chord, "{label}: track {i} chord");

        type LaneSnapshot = (String, u16, Vec<(u32, u32, String)>);
        let lanes = |t: &TrackData| -> Vec<LaneSnapshot> {
            let mut out: Vec<_> = t
                .automation_lanes
                .iter()
                .map(|lane| {
                    (
                        format!("{:?}", lane.target),
                        lane.track,
                        lane.events
                            .iter()
                            .map(|e| (e.tick, e.value.to_bits(), format!("{:?}", e.shape)))
                            .collect(),
                    )
                })
                .collect();
            out.sort();
            out
        };
        assert_eq!(lanes(ot), lanes(nt), "{label}: track {i} automation lanes");
    }
    let old_notes = {
        let mut out = Vec::new();
        for key in 0..128u8 {
            for n in old.key_notes_all(key) {
                out.push((key, n.track, n.start_tick, n.end_tick, n.velocity));
            }
        }
        out.sort();
        out
    };
    let new_notes = {
        let mut out = Vec::new();
        for key in 0..128u8 {
            for n in new.key_notes_all(key) {
                out.push((key, n.track, n.start_tick, n.end_tick, n.velocity));
            }
        }
        out.sort();
        out
    };
    assert_eq!(old_notes, new_notes, "{label}: notes");
    assert_eq!(
        old.track_note_count, new.track_note_count,
        "{label}: track_note_count"
    );
    assert_eq!(old.note_count, new.note_count, "{label}: note_count");
}

fn run_diff(label: &str, bytes: &[u8], encoding: MidiImportEncoding) {
    let old = legacy_parser::parse_bytes_with_encoding(bytes, encoding, |_| {})
        .unwrap_or_else(|e| panic!("{label}: 旧解析器失败: {e}"));
    let new = parse_bytes_with_encoding(bytes, encoding, |_| {})
        .unwrap_or_else(|e| panic!("{label}: 新解析器失败: {e}"));
    compare_models(label, &old, &new);
}

#[test]
fn differential_basic_format1() {
    run_diff(
        "basic",
        &smf(1, 480, &basic_tracks()),
        MidiImportEncoding::Utf8,
    );
}

#[test]
fn differential_rpn_nrpn_cross_track() {
    let mut t1 = Track::new();
    t1.meta(0, 0x21, &[0]);
    t1.midi(0, 0xB0, &[101, 0]);
    t1.midi(0, 0xB0, &[100, 0]);
    t1.midi(10, 0xB0, &[6, 64]);
    t1.midi(10, 0xB0, &[38, 0]);
    t1.note_on(20, 0, 60, 100);
    t1.note_off(40, 0, 60, 0);

    let mut t2 = Track::new();
    t2.meta(0, 0x21, &[0]);
    t2.midi(5, 0xB0, &[6, 80]); // 跨轨共享 Data Entry 状态
    t2.midi(15, 0xB0, &[99, 1]);
    t2.midi(15, 0xB0, &[98, 7]);
    t2.midi(25, 0xB0, &[6, 32]);
    t2.midi(25, 0xB0, &[38, 96]);
    t2.midi(30, 0xB1, &[101, 0]);
    t2.midi(30, 0xB1, &[100, 32]);
    t2.midi(30, 0xB1, &[6, 10]);
    t2.midi(30, 0xB1, &[38, 20]);
    t2.note_on(35, 1, 62, 90);
    t2.note_off(45, 1, 62, 0);
    run_diff(
        "rpn",
        &smf(
            1,
            480,
            &[conductor_track().finish(), t1.finish(), t2.finish()],
        ),
        MidiImportEncoding::Utf8,
    );
}

#[test]
fn differential_kar_lyrics() {
    let mut c = Track::new();
    c.text(0, 0x03, "Karaoke");
    c.text(0, 0x01, "@KMIDI KARAOKE FILE");
    c.text(0, 0x01, "@T Test Song");
    c.text(0, 0x01, "@T Test Artist");
    c.text(0, 0x01, "@L en");
    let mut t = Track::new();
    t.text(0, 0x03, "Words");
    t.text(10, 0x01, "hel");
    t.text(20, 0x01, "lo/");
    t.text(30, 0x01, "world\\");
    t.meta(0, 0x51, &[0x07, 0xA1, 0x20]);
    t.note_on(0, 0, 60, 90);
    t.note_off(40, 0, 60, 0);
    run_diff(
        "kar",
        &smf(1, 480, &[c.finish(), t.finish()]),
        MidiImportEncoding::Utf8,
    );
}

#[test]
fn differential_text_encodings() {
    for encoding in [
        MidiImportEncoding::Windows1252,
        MidiImportEncoding::Gbk,
        MidiImportEncoding::ShiftJis,
    ] {
        let text = match encoding {
            MidiImportEncoding::Gbk => "银河",
            MidiImportEncoding::ShiftJis => "銀河",
            _ => "Café",
        };
        let encoded = encoding.encode(text);
        let mut c = Track::new();
        c.meta(0, 0x03, &encoded);
        c.meta(0, 0x02, &encoded);
        c.meta(4, 0x06, &encoded);
        c.meta(8, 0x05, &encoded);
        let mut t = Track::new();
        t.meta(0, 0x03, &encoded);
        t.meta(12, 0x05, &encoded);
        t.note_on(0, 0, 60, 100);
        t.note_off(24, 0, 60, 0);
        let bytes = smf(1, 960, &[c.finish(), t.finish()]);
        run_diff(&format!("encoding {encoding:?}"), &bytes, encoding);
    }
}

#[test]
fn differential_format0_running_status_and_unpaired_notes() {
    let mut t = Track::new();
    t.meta(0, 0x03, b"F0");
    t.meta(0, 0x51, &[0x07, 0xA1, 0x20]);
    // 手写 running status：连续 NoteOn 不重复状态字节。
    t.raw(0, &[0x90, 60, 100]);
    t.raw(10, &[64, 90]);
    t.raw(20, &[60, 0]);
    t.raw(30, &[64, 0]);
    // 同一时刻叠多个同键音符，关闭顺序对应栈式配对。
    t.raw(40, &[0x90, 67, 70]);
    t.raw(40, &[0x90, 67, 80]);
    t.raw(50, &[0x80, 67, 0]);
    t.raw(60, &[0x80, 67, 0]);
    // 未配对的 NoteOn 与孤立 NoteOff。
    t.raw(70, &[0x80, 61, 0]);
    t.raw(80, &[0x90, 62, 50]);
    let bytes = smf(0, 480, &[t.finish()]);
    run_diff("format0", &bytes, MidiImportEncoding::Utf8);
}

#[test]
fn differential_smpte_header_and_port_changes() {
    let mut t0 = Track::new();
    t0.meta(0, 0x21, &[1]);
    t0.note_on(0, 2, 60, 100);
    t0.meta(10, 0x21, &[3]);
    t0.note_off(20, 2, 60, 0);
    t0.note_on(30, 2, 60, 90);
    t0.note_on(40, 2, 60, 80);
    t0.note_off(50, 2, 60, 0);
    t0.note_off(60, 2, 60, 0);
    t0.meta(70, 0x20, &[7]);
    t0.note_on(80, 2, 64, 70);
    t0.note_off(90, 2, 64, 0);
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"MThd");
    bytes.extend_from_slice(&6u32.to_be_bytes());
    bytes.extend_from_slice(&1u16.to_be_bytes());
    bytes.extend_from_slice(&1u16.to_be_bytes());
    bytes.extend_from_slice(&[0xE7, 0x28]); // SMPTE 25fps / 40 ticks → 回退 480 PPQ
    let track = t0.finish();
    bytes.extend_from_slice(b"MTrk");
    bytes.extend_from_slice(&(track.len() as u32).to_be_bytes());
    bytes.extend_from_slice(&track);
    run_diff("smpte", &bytes, MidiImportEncoding::Utf8);
}

#[test]
#[ignore = "本地真实 MIDI 语料差分，设置 YINHE_DIFF_MIDI_DIR 运行"]
fn differential_real_midi_corpus() {
    let dir = std::env::var_os("YINHE_DIFF_MIDI_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("/Users/jieneng/Music/MIDIs"));
    let max_bytes: u64 = std::env::var("YINHE_DIFF_MAX_BYTES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(30 * 1024 * 1024);
    let limit: usize = std::env::var("YINHE_DIFF_MAX_FILES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(usize::MAX);
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("读取目录失败 {}: {e}", dir.display()))
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("mid") || e.eq_ignore_ascii_case("midi"))
        })
        .filter(|p| p.metadata().is_ok_and(|m| m.len() <= max_bytes))
        .collect();
    files.sort();
    files.truncate(limit);
    let mut mismatches = Vec::new();
    let mut checked = 0usize;
    for path in &files {
        let bytes = std::fs::read(path).expect("读取 MIDI");
        let old =
            legacy_parser::parse_bytes_with_encoding(&bytes, MidiImportEncoding::Utf8, |_| {});
        let new = parse_bytes_with_encoding(&bytes, MidiImportEncoding::Utf8, |_| {});
        match (old, new) {
            (Ok(old), Ok(new)) => {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    compare_models("real", &old, &new);
                }));
                if let Err(payload) = result {
                    let msg = payload
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
                        .unwrap_or_else(|| "未知差异".into());
                    mismatches.push(format!(
                        "{}: {msg}",
                        path.file_name().unwrap().to_string_lossy()
                    ));
                }
                checked += 1;
            }
            (Err(old), Err(new)) => {
                let _ = (old, new);
                checked += 1;
            }
            (old, new) => {
                mismatches.push(format!(
                    "{}: 解析结果不一致 old_ok={} new_ok={}",
                    path.file_name().unwrap().to_string_lossy(),
                    old.is_ok(),
                    new.is_ok()
                ));
                checked += 1;
            }
        }
    }
    eprintln!(
        "[diff] 已检查 {checked} 个文件，差异 {} 个",
        mismatches.len()
    );
    assert!(
        mismatches.is_empty(),
        "差分失败:\n{}",
        mismatches.join("\n")
    );
}
