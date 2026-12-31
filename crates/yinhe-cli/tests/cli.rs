use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use tempfile::TempDir;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_yinhe-cli")
}

fn parse_single_json(stdout: &str) -> Value {
    let trimmed = stdout.trim();
    assert!(trimmed.starts_with('{'), "stdout 应为 JSON 对象: {trimmed}");
    assert!(
        trimmed.ends_with('}'),
        "stdout 应为单个 JSON 对象: {trimmed}"
    );
    serde_json::from_str(trimmed).unwrap_or_else(|e| panic!("JSON 解析失败: {e}\n{trimmed}"))
}

fn run(args: &[&str]) -> (i32, Value) {
    let out = Command::new(bin())
        .args(args)
        .output()
        .expect("spawn yinhe-cli");
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let value = parse_single_json(&stdout);
    (out.status.code().unwrap_or(-1), value)
}

fn run_ok(args: &[&str]) -> Value {
    let (code, value) = run(args);
    assert_eq!(code, 0, "命令失败: {args:?}\n{value:#}");
    assert_eq!(value["ok"], true, "{value:#}");
    assert_eq!(value["protocol"], "yinhe-cli/1");
    value
}

fn run_err(args: &[&str]) -> Value {
    let (code, value) = run(args);
    assert_ne!(code, 0, "命令应失败: {args:?}\n{value:#}");
    assert_eq!(value["ok"], false, "{value:#}");
    value
}

fn s(p: &Path) -> String {
    p.display().to_string()
}

fn vlq(mut n: u32) -> Vec<u8> {
    let mut out = vec![(n & 0x7F) as u8];
    n >>= 7;
    while n > 0 {
        out.push(((n & 0x7F) as u8) | 0x80);
        n >>= 7;
    }
    out.reverse();
    out
}

fn track_bytes(mut events: Vec<(u32, Vec<u8>)>) -> Vec<u8> {
    events.sort_by_key(|(t, _)| *t);
    let mut data = Vec::new();
    let mut last = 0u32;
    for (tick, ev) in events {
        data.extend(vlq(tick - last));
        last = tick;
        data.extend(ev);
    }
    data.extend([0x00, 0xFF, 0x2F, 0x00]);
    let mut out = b"MTrk".to_vec();
    out.extend((data.len() as u32).to_be_bytes());
    out.extend(data);
    out
}

fn smf(tracks: Vec<Vec<(u32, Vec<u8>)>>, ppq: u16) -> Vec<u8> {
    let mut out = b"MThd".to_vec();
    out.extend(6u32.to_be_bytes());
    out.extend(1u16.to_be_bytes());
    out.extend((tracks.len() as u16).to_be_bytes());
    out.extend(ppq.to_be_bytes());
    for t in tracks {
        out.extend(track_bytes(t));
    }
    out
}

fn meta_name(name: &str) -> Vec<u8> {
    let b = name.as_bytes();
    let mut out = vec![0xFF, 0x03, b.len() as u8];
    out.extend(b);
    out
}

fn tempo(bpm: u32) -> Vec<u8> {
    let mpq = (60_000_000.0 / bpm as f64).round() as u32;
    vec![
        0xFF,
        0x51,
        0x03,
        (mpq >> 16) as u8,
        (mpq >> 8) as u8,
        mpq as u8,
    ]
}

fn time_sig() -> Vec<u8> {
    vec![0xFF, 0x58, 0x04, 4, 2, 24, 8]
}

fn note_on(ch: u8, key: u8, vel: u8) -> Vec<u8> {
    vec![0x90 | ch, key, vel]
}

fn note_off(ch: u8, key: u8) -> Vec<u8> {
    vec![0x80 | ch, key, 0]
}

fn cc(ch: u8, c: u8, v: u8) -> Vec<u8> {
    vec![0xB0 | ch, c, v]
}

fn pc(ch: u8, p: u8) -> Vec<u8> {
    vec![0xC0 | ch, p]
}

fn pb(ch: u8, v: u16) -> Vec<u8> {
    vec![0xE0 | ch, (v & 0x7F) as u8, ((v >> 7) & 0x7F) as u8]
}

fn port_meta(p: u8) -> Vec<u8> {
    vec![0xFF, 0x21, 0x01, p]
}

fn fixture_smf() -> Vec<u8> {
    let t0 = vec![
        (0, meta_name("Test Song")),
        (0, tempo(120)),
        (0, time_sig()),
        (960, tempo(240)),
    ];
    let e1 = vec![
        (0, port_meta(0)),
        (0, note_on(0, 60, 100)),
        (10, pc(0, 42)),
        (0, cc(0, 7, 100)),
        (100, cc(0, 64, 127)),
        (1200, cc(0, 64, 0)),
        (200, pb(0, 8192)),
        (400, pb(0, 12000)),
        (480, cc(0, 101, 0)),
        (480, cc(0, 100, 0)),
        (480, cc(0, 6, 12)),
        (480, cc(0, 38, 0)),
        (480, note_on(0, 60, 90)),
        (960, note_on(0, 60, 0)),
        (1500, note_on(0, 60, 0)),
        (480, note_on(0, 62, 80)),
        (480, note_off(0, 62)),
        (480, note_on(0, 64, 70)),
        (600, note_off(0, 64)),
        (960, note_on(0, 65, 100)),
        (1440, note_off(0, 65)),
        (0, note_on(0, 67, 50)),
        (480, note_off(0, 67)),
        (480, note_on(0, 67, 60)),
        (960, note_off(0, 67)),
    ];
    let e2 = vec![
        (0, port_meta(1)),
        (0, note_on(0, 72, 110)),
        (480, note_off(0, 72)),
        (0, cc(0, 1, 50)),
    ];
    let e3 = vec![(0, note_on(9, 36, 100)), (400, note_off(9, 36))];
    smf(vec![t0, e1, e2, e3], 480)
}

fn write_fixture(dir: &Path) -> PathBuf {
    let p = dir.join("test song [中文].mid");
    std::fs::write(&p, fixture_smf()).unwrap();
    p
}

fn write_tone_sfz(dir: &Path) -> PathBuf {
    let sr = 44_100u32;
    let n = (0.12 * f64::from(sr)) as usize;
    let frames: Vec<i16> = (0..n)
        .map(|i| {
            (0.4 * 32767.0 * (2.0 * std::f64::consts::PI * 440.0 * i as f64 / f64::from(sr)).sin())
                as i16
        })
        .collect();
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: sr,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let wav = dir.join("tone.wav");
    let mut w = hound::WavWriter::create(&wav, spec).unwrap();
    for f in frames {
        w.write_sample(f).unwrap();
    }
    w.finalize().unwrap();
    let sfz = dir.join("tone.sfz");
    std::fs::write(&sfz, "<region>\nsample=tone.wav key=60\n").unwrap();
    sfz
}

#[test]
fn summary_and_query_acceptance() {
    let tmp = TempDir::new().unwrap();
    let mid = write_fixture(tmp.path());
    let v = run_ok(&["summary", &s(&mid)]);
    let r = &v["result"];
    assert_eq!(r["project"]["ppq"], 480);
    assert_eq!(r["project"]["tempo_event_count"], 2);
    assert_eq!(r["project"]["time_sig_event_count"], 1);
    assert!((r["project"]["duration_seconds"].as_f64().unwrap() - 1.28125).abs() < 1e-6);
    assert_eq!(r["notes"]["stored_notes"], 9);
    assert_eq!(r["notes"]["raw_smf_positive_note_on"], 9);
    assert_eq!(r["notes"]["playable_onsets"], 9);
    assert_eq!(r["notes"]["zero_length_notes"], 1);
    assert_eq!(r["overview"]["tracks"], 4);
    assert_eq!(r["overview"]["ports"], 2);
    let tracks = r["tracks"].as_array().unwrap();
    let track1 = tracks.iter().find(|t| t["index"] == 1).unwrap();
    assert_eq!(track1["name"], "", "原始未命名轨保留空名");
    let track1_uuid = track1["uuid"].as_str().unwrap().to_string();
    assert_eq!(track1["port"], 0);
    assert_eq!(track1["channel"], 0);
    assert_eq!(track1["notes"], 7);
    let track2 = tracks.iter().find(|t| t["index"] == 2).unwrap();
    assert_eq!(track2["name"], "");
    assert_eq!(track2["port"], 1);
    assert_eq!(track2["channel"], 0);
    assert_eq!(track2["global_channel"], 16);

    let qa = run_ok(&[
        "query",
        &s(&mid),
        "--from",
        "0",
        "--to",
        "960",
        "--kind",
        "notes",
        "--limit",
        "0",
    ]);
    let qb = run_ok(&[
        "query",
        &s(&mid),
        "--from",
        "960",
        "--to",
        "1920",
        "--kind",
        "notes",
        "--limit",
        "0",
    ]);
    assert_eq!(qa["result"]["counts"]["notes"], 8);
    assert_eq!(qb["result"]["counts"]["notes"], 1);
    assert_eq!(
        qa["result"]["counts"]["notes"].as_u64().unwrap()
            + qb["result"]["counts"]["notes"].as_u64().unwrap(),
        9
    );

    let ov = run_ok(&[
        "query",
        &s(&mid),
        "--from",
        "480",
        "--to",
        "960",
        "--kind",
        "notes",
        "--overlap",
        "--limit",
        "20",
    ]);
    assert_eq!(ov["result"]["counts"]["notes"], 5);
    let details = ov["result"]["details"].as_array().unwrap();
    let long = details
        .iter()
        .find(|d| d["key"] == 60 && d["tick"] == 0)
        .expect("长音应在 overlap 模式出现");
    assert_eq!(long["gate"], 1500);
    assert_eq!(long["track"], track1_uuid);
    let zero = details
        .iter()
        .find(|d| d["key"] == 62)
        .expect("零长度音应在 overlap 模式出现");
    assert_eq!(zero["gate"], 0);
    assert_eq!(zero["start_tick"], zero["end_tick"]);

    let bad = run_err(&["query", &s(&mid), "--from", "1000", "--to", "500"]);
    assert_eq!(bad["error"]["code"], "argument_error");
    assert_eq!(bad["error"]["kind"], "invalid_range");

    let l0 = run_ok(&[
        "query",
        &s(&mid),
        "--from",
        "0",
        "--to",
        "1000",
        "--limit",
        "0",
    ]);
    let l12 = run_ok(&[
        "query",
        &s(&mid),
        "--from",
        "0",
        "--to",
        "1000",
        "--limit",
        "12",
    ]);
    assert_eq!(
        l0["result"]["stats"]["pitch"],
        l12["result"]["stats"]["pitch"]
    );
    assert_eq!(
        l0["result"]["stats"]["velocity"],
        l12["result"]["stats"]["velocity"]
    );
    assert_eq!(l0["result"]["stats"]["cc"], l12["result"]["stats"]["cc"]);
    assert_eq!(
        l0["result"]["stats"]["pitch_bend"],
        l12["result"]["stats"]["pitch_bend"]
    );
    assert_eq!(l0["result"]["counts"]["notes"], 9);
    assert_eq!(l0["result"]["stats"]["onset_peak"]["count"], 4);
    assert_eq!(l0["result"]["stats"]["onset_peak"]["first_tick"], 0);
    assert_eq!(l0["result"]["stats"]["pitch"]["min"], 36);
    assert_eq!(l0["result"]["stats"]["pitch"]["max"], 72);
    assert_eq!(l0["result"]["stats"]["pitch"]["distinct"], 7);

    let vel = run_ok(&[
        "query",
        &s(&mid),
        "--from",
        "0",
        "--to",
        "1000",
        "--velocity-max",
        "10",
        "--limit",
        "0",
    ]);
    assert_eq!(vel["result"]["counts"]["notes"], 0);
    assert!(vel["result"]["counts"]["control_events"].as_u64().unwrap() > 0);
    assert_eq!(vel["result"]["stats"]["cc"].as_array().unwrap().len(), 3);

    let p1 = run_ok(&[
        "query",
        &s(&mid),
        "--from",
        "0",
        "--to",
        "1000",
        "--port",
        "1",
        "--kind",
        "notes",
        "--limit",
        "5",
    ]);
    assert_eq!(p1["result"]["counts"]["notes"], 1);
    assert_eq!(p1["result"]["details"][0]["key"], 72);

    let by_track = run_ok(&[
        "query",
        &s(&mid),
        "--from",
        "0",
        "--to",
        "2000",
        "--track",
        &track1_uuid,
        "--kind",
        "notes",
        "--limit",
        "0",
    ]);
    assert_eq!(by_track["result"]["counts"]["notes"], 7);

    let st = run_ok(&[
        "query",
        &s(&mid),
        "--from",
        "500",
        "--to",
        "1000",
        "--limit",
        "0",
    ]);
    let state = &st["result"]["control_state_at_from"];
    let t1 = state["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["uuid"] == track1_uuid.as_str())
        .unwrap();
    assert_eq!(t1["program_change"]["program"], 42);
    assert_eq!(t1["program_change"]["source"], "written");
    assert_eq!(t1["sustain"]["down"], true);
    assert_eq!(t1["sustain"]["source"], "written");
    assert_eq!(t1["cc"]["7"]["value_raw"], 100);
    assert_eq!(t1["pitch_bend"]["value_raw"], 12000);
    assert_eq!(t1["rpn"]["pitch_bend_sensitivity"]["semitones"], 12.0);
    let st0 = run_ok(&[
        "query",
        &s(&mid),
        "--from",
        "0",
        "--to",
        "100",
        "--limit",
        "0",
    ]);
    let t1_0 = st0["result"]["control_state_at_from"]["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["uuid"] == track1_uuid.as_str())
        .unwrap();
    assert_eq!(t1_0["program_change"]["source"], "default");
    assert_eq!(t1_0["pitch_bend"]["value_raw"], 8192);

    let q = run_ok(&[
        "query",
        &s(&mid),
        "--from",
        "0",
        "--to",
        "1000",
        "--kind",
        "cc",
        "--cc",
        "64",
        "--limit",
        "5",
    ]);
    assert_eq!(q["result"]["counts"]["notes"], 0);
    assert_eq!(q["result"]["counts"]["cc_events"], 1);
    let d = &q["result"]["details"][0];
    assert_eq!(d["kind"], "cc");
    assert_eq!(d["controller"], 64);
    assert_eq!(d["value_raw"], 127);
    assert_eq!(d["origin"], "raw_event");

    let binned = run_ok(&[
        "query",
        &s(&mid),
        "--from",
        "0",
        "--to",
        "960",
        "--kind",
        "notes",
        "--bin",
        "480",
        "--limit",
        "0",
    ]);
    let bins = binned["result"]["stats"]["time_bins"].as_array().unwrap();
    assert_eq!(bins.len(), 2);
    assert_eq!(bins[0]["notes"], 4);
    assert_eq!(bins[1]["notes"], 4);
}

#[test]
fn import_export_roundtrip_acceptance() {
    let tmp = TempDir::new().unwrap();
    let mid = write_fixture(tmp.path());
    let yin = tmp.path().join("song.yin");
    let imp = run_ok(&["import-midi", &s(&mid), "-o", &s(&yin)]);
    let r = &imp["result"];
    assert_eq!(r["stats"]["notes"], 9);
    assert_eq!(r["stats"]["raw_smf_positive_note_on"], 9);
    assert_eq!(r["options"]["encoding"]["default"], "utf8");
    assert_eq!(r["options"]["channel_mode"]["default"], "keep");
    assert!(
        r["skipped_or_approximated"]["same_pitch_overlap_pairing"]["policy"]
            .as_str()
            .unwrap()
            .contains("LIFO")
    );
    assert_eq!(r["skipped_or_approximated"]["unpaired_positive_note_on"], 0);
    assert!(yin.exists());

    let exists = run_err(&["import-midi", &s(&mid), "-o", &s(&yin)]);
    assert_eq!(exists["error"]["code"], "output_exists");
    let same = run_err(&["import-midi", &s(&mid), "-o", &s(&mid)]);
    assert_eq!(same["error"]["code"], "output_exists");

    let sum = run_ok(&["summary", &s(&yin)]);
    assert_eq!(
        sum["result"]["notes"]["raw_smf_positive_note_on"],
        Value::Null
    );
    assert_eq!(sum["result"]["notes"]["stored_notes"], 9);
    assert_eq!(sum["result"]["notes"]["playable_onsets"], 9);

    let rt = tmp.path().join("roundtrip.mid");
    let exp = run_ok(&["export-midi", &s(&yin), "-o", &s(&rt)]);
    assert_eq!(
        exp["result"]["roundtrip_verification"]["ok"], true,
        "{:#}",
        exp["result"]["roundtrip_verification"]
    );
    assert_eq!(
        exp["result"]["roundtrip_verification"]["expected"]["notes"],
        9
    );
    assert_eq!(
        exp["result"]["roundtrip_verification"]["actual"]["notes"],
        9
    );
    assert_eq!(
        exp["result"]["options"]["strip_empty_tracks"]["default"],
        false
    );
    assert_eq!(exp["result"]["options"]["dedup_overlaps"]["default"], false);
    let p1 = run_ok(&[
        "query",
        &s(&rt),
        "--from",
        "0",
        "--to",
        "1000",
        "--port",
        "1",
        "--kind",
        "notes",
        "--limit",
        "5",
    ]);
    assert_eq!(p1["result"]["counts"]["notes"], 1);
    assert_eq!(p1["result"]["details"][0]["key"], 72);
    let qrt = run_ok(&[
        "query",
        &s(&rt),
        "--from",
        "0",
        "--to",
        "2000",
        "--kind",
        "notes",
        "--limit",
        "0",
    ]);
    assert_eq!(qrt["result"]["counts"]["notes"], 9);
    let yin_ov = run_ok(&[
        "query",
        &s(&yin),
        "--from",
        "0",
        "--to",
        "1000",
        "--kind",
        "notes",
        "--limit",
        "20",
    ]);
    let overlaps = yin_ov["result"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["key"] == 60)
        .count();
    assert_eq!(overlaps, 2);

    let rt_dedup = tmp.path().join("dedup.mid");
    let exp_dedup = run_ok(&[
        "export-midi",
        &s(&yin),
        "--dedup-overlaps",
        "-o",
        &s(&rt_dedup),
    ]);
    assert_eq!(exp_dedup["result"]["roundtrip_verification"]["ok"], true);
    assert!(
        exp_dedup["result"]["roundtrip_verification"]["expected"]["notes"]
            .as_u64()
            .unwrap()
            < 9
    );

    let model = {
        let mut m = yinhe_core::YinModel::default();
        let mut master = yinhe_core::TrackData::new(0, 0);
        master.name = "Master".into();
        master.kind = yinhe_core::TrackKind::Master;
        m.tracks.push(std::sync::Arc::new(master));
        let midi_track = yinhe_core::TrackData::new(0, 0);
        let mut midi_track = midi_track;
        midi_track.name = "Piano".into();
        m.tracks.push(std::sync::Arc::new(midi_track));
        let mut audio_track = yinhe_core::TrackData::new(0, 0);
        audio_track.name = "Audio".into();
        audio_track.kind = yinhe_core::TrackKind::Audio;
        audio_track.audio_channel = Some(0);
        audio_track.audio_clips.push(yinhe_core::AudioClip {
            id: 1,
            source: "audio-uuid".into(),
            start_seconds: 0.0,
            offset_seconds: 0.0,
            duration_seconds: 1.0,
            gain: 1.0,
            fade_in_seconds: 0.0,
            fade_out_seconds: 0.0,
            reversed: false,
            start_beat: None,
            warp: None,
        });
        m.tracks.push(std::sync::Arc::new(audio_track));
        m.audio_sources
            .push(std::sync::Arc::new(yinhe_core::AudioSource {
                uuid: "audio-uuid".into(),
                name: "tone.wav".into(),
                data: std::sync::Arc::new(vec![1, 2, 3, 4]),
                duration_seconds: 1.0,
            }));
        m.rebuild();
        m
    };
    let sf = yinhe_yin::ProjectSoundFonts {
        overrides: vec![yinhe_yin::SfChannelOverride {
            channel: 0,
            entries: vec![yinhe_yin::SfEntryJson {
                path: "/tmp/example.sf2".into(),
                name: "Example".into(),
                enabled: true,
            }],
        }],
    };
    let rich = tmp.path().join("rich.yin");
    yinhe_yin::save_yin_with_sf(&model, &rich, &sf).unwrap();
    let job = tmp.path().join("rename.json");
    std::fs::write(
        &job,
        serde_json::to_vec(&json!({"version":1,"operations":[{"op":"update_track","track":1,"name":"Piano Renamed"}]})).unwrap(),
    )
    .unwrap();
    let variant = tmp.path().join("rich_variant.yin");
    let applied = run_ok(&["apply", &s(&rich), "--job", &s(&job), "-o", &s(&variant)]);
    assert_eq!(applied["result"]["project_resources"]["audio_sources"], 1);
    assert_eq!(
        applied["result"]["project_resources"]["unresolved_audio_refs"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    let (loaded, loaded_sf, mapping, _mixer) = yinhe_yin::load_yin_with_sf(&variant).unwrap();
    assert_eq!(loaded_sf.overrides.len(), 1);
    assert_eq!(loaded_sf.overrides[0].entries[0].path, "/tmp/example.sf2");
    assert_eq!(loaded.audio_sources.len(), 1);
    let audio_track = loaded.tracks.iter().find(|t| t.name == "Audio").unwrap();
    assert_eq!(audio_track.audio_clips.len(), 1);
    assert!(
        loaded
            .audio_source(&audio_track.audio_clips[0].source)
            .is_some()
    );
    assert!(
        mapping
            .flat_tracks()
            .any(|(_, _, t)| t.name == "Piano Renamed")
    );
}

#[test]
fn edit_and_anti_black_acceptance() {
    let tmp = TempDir::new().unwrap();
    let blank = tmp.path().join("blank.yin");
    let created = run_ok(&["create", "--ppq", "1920", "--bpm", "120", "-o", &s(&blank)]);
    assert_eq!(created["result"]["project"]["ppq"], 1920);
    assert_eq!(created["result"]["project"]["default_bpm"], 120.0);
    assert!(blank.exists());
    let blank_bytes = std::fs::read(&blank).unwrap();
    let _ = blank_bytes;

    let job = tmp.path().join("edit.json");
    let job_value = json!({
        "version": 1,
        "operations": [
            {"op":"create_track","name":"Melody","channel":0,"ref":"melody"},
            {"op":"create_track","name":"Bass","channel":1,"ref":"bass"},
            {"op":"add_clip","track":"melody","start_tick":0,"end_tick":3840,"name":"Intro"},
            {"op":"add_clip","track":"bass","start_tick":0,"end_tick":3840},
            {"op":"insert_notes","track":"melody","notes":[
                {"tick":0,"key":60,"gate":480,"velocity":100},
                {"tick":480,"key":62,"gate":480,"velocity":5},
                {"tick":480,"key":60,"gate":480,"velocity":80},
                {"tick":480,"key":60,"gate":240,"velocity":90},
                {"tick":960,"key":64,"gate":960,"velocity":120}
            ]},
            {"op":"insert_notes","track":"bass","notes":[[0,36,960,110],[960,36,960,100]]},
            {"op":"write_cc","track":"melody","controller":64,"events":[{"tick":0,"value":0},{"tick":480,"value":127},{"tick":1440,"value":0}]},
            {"op":"write_pitch_bend","track":"melody","events":[{"tick":0,"value":8192},{"tick":960,"value":12000}]}
        ]
    });
    std::fs::write(&job, serde_json::to_vec_pretty(&job_value).unwrap()).unwrap();
    let dry = run_ok(&["apply", &s(&blank), "--job", &s(&job), "--dry-run"]);
    assert_eq!(dry["result"]["written"], false);
    assert_eq!(dry["result"]["summary_after"]["notes"], 7);
    let variant = tmp.path().join("variant.yin");
    let applied = run_ok(&["apply", &s(&blank), "--job", &s(&job), "-o", &s(&variant)]);
    assert_eq!(applied["result"]["matched"], dry["result"]["matched"]);
    assert_eq!(
        applied["result"]["summary_after"],
        dry["result"]["summary_after"]
    );
    assert_eq!(
        applied["result"]["per_track_diff"],
        dry["result"]["per_track_diff"]
    );
    assert_eq!(
        std::fs::read(&blank).unwrap(),
        blank_bytes,
        "输入文件不得被修改"
    );
    assert!(variant.exists());

    let sum = run_ok(&["summary", &s(&variant)]);
    assert_eq!(sum["result"]["project"]["ppq"], 1920);
    assert_eq!(sum["result"]["notes"]["stored_notes"], 7);
    assert_eq!(sum["result"]["overview"]["tracks"], 3);
    assert_eq!(sum["result"]["overview"]["clips"], 2);
    let q = run_ok(&[
        "query",
        &s(&variant),
        "--from",
        "0",
        "--to",
        "4000",
        "--limit",
        "100",
    ]);
    assert_eq!(q["result"]["counts"]["notes"], 7);
    assert_eq!(q["result"]["counts"]["cc_events"], 3);
    assert_eq!(q["result"]["stats"]["pitch_bend"]["count"], 2);
    let same_key = q["result"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["kind"] == "note" && d["key"] == 60 && d["tick"] == 480)
        .count();
    assert_eq!(same_key, 2, "合法同音叠加不得自动去重");

    let melody_uuid = dry["result"]["per_track_diff"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "Melody")
        .unwrap()["uuid"]
        .as_str()
        .unwrap()
        .to_string();
    let rerun = run_ok(&["apply", &s(&blank), "--job", &s(&job), "--dry-run"]);
    let melody_uuid2 = rerun["result"]["per_track_diff"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "Melody")
        .unwrap()["uuid"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(melody_uuid, melody_uuid2, "预演与实际生成的新轨 UUID 稳定");

    let bad_job = tmp.path().join("bad.json");
    std::fs::write(
        &bad_job,
        serde_json::to_vec(&json!({"version":1,"operations":[
            {"op":"delete_notes","where":{"from":0,"to":2000,"velocity_max":10}},
            {"op":"delete_notes","where":{"track":"00000000-0000-0000-0000-000000000000"}}
        ]}))
        .unwrap(),
    )
    .unwrap();
    let bad_out = tmp.path().join("bad.yin");
    let bad = run_err(&[
        "apply",
        &s(&variant),
        "--job",
        &s(&bad_job),
        "-o",
        &s(&bad_out),
    ]);
    assert_eq!(bad["error"]["code"], "argument_error");
    assert_eq!(bad["error"]["operation_index"], 1);
    assert!(!bad_out.exists());
    let after_bad = run_ok(&["summary", &s(&variant)]);
    assert_eq!(after_bad["result"]["notes"]["stored_notes"], 7);

    let conflict_job = tmp.path().join("conflict.json");
    std::fs::write(
        &conflict_job,
        serde_json::to_vec(
            &json!({"version":1,"expected_revision":"deadbeefdeadbeef","operations":[]}),
        )
        .unwrap(),
    )
    .unwrap();
    let conflict = run_err(&[
        "apply",
        &s(&variant),
        "--job",
        &s(&conflict_job),
        "--dry-run",
    ]);
    assert_eq!(conflict["error"]["code"], "version_conflict");
    let conflict_out = tmp.path().join("conflict.yin");
    let conflict = run_err(&[
        "apply",
        &s(&variant),
        "--job",
        &s(&conflict_job),
        "-o",
        &s(&conflict_out),
    ]);
    assert_eq!(conflict["error"]["code"], "version_conflict");
    assert!(!conflict_out.exists());

    let anti_missing = tmp.path().join("anti_missing.json");
    std::fs::write(
        &anti_missing,
        br#"{"version":1,"operations":[{"op":"anti_black"}]}"#,
    )
    .unwrap();
    let miss = run_err(&[
        "apply",
        &s(&variant),
        "--job",
        &s(&anti_missing),
        "--dry-run",
    ]);
    assert_eq!(miss["error"]["code"], "argument_error");
    let anti = tmp.path().join("anti.json");
    std::fs::write(
        &anti,
        br#"{"version":1,"operations":[{"op":"anti_black","velocity_max":10}]}"#,
    )
    .unwrap();
    let anti_dry = run_ok(&["apply", &s(&variant), "--job", &s(&anti), "--dry-run"]);
    let anti_result = &anti_dry["result"]["operations"][0]["result"];
    assert_eq!(anti_result["removed"]["notes"], 1);
    assert_eq!(anti_result["retained"]["notes"], 6);
    assert_eq!(anti_result["controllers_preserved"], true);
    assert_eq!(anti_result["overlap_deduplicated"], false);
    assert_eq!(anti_result["threshold"]["explicit"], true);
    assert_eq!(anti_dry["result"]["summary_after"]["control_events"], 5);

    let sub = tmp.path().join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(
        sub.join("notes.jsonl"),
        "{\"tick\":480,\"key\":60,\"gate\":480,\"velocity\":100}\n[960,64,480,90]\n",
    )
    .unwrap();
    std::fs::write(
        sub.join("insert.json"),
        serde_json::to_vec(&json!({"version":1,"operations":[
            {"op":"insert_notes","track":"melody","file":"notes.jsonl","source_ppq":480}
        ]}))
        .unwrap(),
    )
    .unwrap();
    let inserted_out = tmp.path().join("inserted.yin");
    let insert_job = tmp.path().join("insert_full.json");
    std::fs::write(
        &insert_job,
        serde_json::to_vec(&json!({"version":1,"operations":[
            {"op":"create_track","name":"Scratch","ref":"scratch"},
            {"op":"insert_notes","track":"scratch","notes":[]}
        ]}))
        .unwrap(),
    )
    .unwrap();
    let _ = insert_job;
    // notes.jsonl 的目标轨通过 alias 在同一个任务里创建
    std::fs::write(
        sub.join("insert2.json"),
        serde_json::to_vec(&json!({"version":1,"operations":[
            {"op":"create_track","name":"Imp","ref":"imp"},
            {"op":"insert_notes","track":"imp","file":"notes.jsonl","source_ppq":480}
        ]}))
        .unwrap(),
    )
    .unwrap();
    let ins = run_ok(&[
        "apply",
        &s(&variant),
        "--job",
        &s(&sub.join("insert2.json")),
        "-o",
        &s(&inserted_out),
    ]);
    assert_eq!(ins["result"]["generated"]["notes"], 2);
    let iq = run_ok(&[
        "query",
        &s(&inserted_out),
        "--from",
        "0",
        "--to",
        "10000",
        "--kind",
        "notes",
        "--limit",
        "0",
    ]);
    assert_eq!(iq["result"]["counts"]["notes"], 9);
    let iqd = run_ok(&[
        "query",
        &s(&inserted_out),
        "--from",
        "1920",
        "--to",
        "3840",
        "--kind",
        "notes",
        "--limit",
        "10",
    ]);
    assert_eq!(iqd["result"]["counts"]["notes"], 1);
    assert_eq!(
        iqd["result"]["details"][0]["tick"], 1920,
        "源 PPQ 480 -> 目标 1920 应换算"
    );
    assert_eq!(iqd["result"]["details"][0]["key"], 60);

    let cc_job = tmp.path().join("cc.json");
    std::fs::write(
        &cc_job,
        serde_json::to_vec(&json!({"version":1,"operations":[
            {"op":"write_cc","track":melody_uuid,"controller":1,"from":0,"to":1920,"restore_after":true,
             "events":[{"tick":160,"value":10},{"tick":160,"value":64},{"tick":1440,"value":100}]}
        ]})).unwrap(),
    )
    .unwrap();
    let cc_out = tmp.path().join("cc_out.yin");
    let cc_res = run_ok(&[
        "apply",
        &s(&variant),
        "--job",
        &s(&cc_job),
        "-o",
        &s(&cc_out),
    ]);
    let boundary = &cc_res["result"]["operations"][0]["result"]["boundary"];
    assert_eq!(boundary["same_tick_order"], "last value wins (input order)");
    assert_eq!(boundary["restore_event"]["tick"], 1920);
    let ccq = run_ok(&[
        "query",
        &s(&cc_out),
        "--from",
        "0",
        "--to",
        "2000",
        "--kind",
        "cc",
        "--cc",
        "1",
        "--limit",
        "10",
    ]);
    let pts = ccq["result"]["details"].as_array().unwrap();
    assert_eq!(pts.iter().filter(|d| d["tick"] == 160).count(), 1);
    assert_eq!(
        pts.iter().find(|d| d["tick"] == 160).unwrap()["value_raw"],
        64
    );
    assert!(pts.iter().any(|d| d["tick"] == 1920));

    let ops = tmp.path().join("ops.json");
    std::fs::write(
        &ops,
        serde_json::to_vec(&json!({"version":1,"operations":[
            {"op":"transpose","where":{"track":melody_uuid,"from":0,"to":480},"semitones":2},
            {"op":"set_velocity","where":{"track":melody_uuid,"from":480,"to":960},"mode":"add","delta":50},
            {"op":"set_gate","where":{"track":melody_uuid,"from":960,"to":1440},"mode":"set","gate":120},
            {"op":"delete_notes","where":{"track":melody_uuid,"from":480,"to":481,"key_min":62,"key_max":62}}
        ]})).unwrap(),
    )
    .unwrap();
    let ops_dry = run_ok(&["apply", &s(&variant), "--job", &s(&ops), "--dry-run"]);
    let ops_actual = tmp.path().join("ops.yin");
    let ops_apply = run_ok(&[
        "apply",
        &s(&variant),
        "--job",
        &s(&ops),
        "-o",
        &s(&ops_actual),
    ]);
    assert_eq!(
        ops_dry["result"]["per_track_diff"],
        ops_apply["result"]["per_track_diff"]
    );
    assert_eq!(ops_apply["result"]["summary_after"]["notes"], 6);
    let oq = run_ok(&[
        "query",
        &s(&ops_actual),
        "--from",
        "0",
        "--to",
        "4000",
        "--kind",
        "notes",
        "--limit",
        "20",
    ]);
    assert!(
        oq["result"]["details"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["tick"] == 0 && d["key"] == 62)
    );
    assert!(
        oq["result"]["details"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["tick"] == 480 && d["key"] == 60 && d["velocity"] == 127)
    );
}

#[test]
fn headless_render_acceptance() {
    let tmp = TempDir::new().unwrap();
    let mid = write_fixture(tmp.path());
    let sfz = write_tone_sfz(tmp.path());
    let full = tmp.path().join("full.wav");
    let full_res = run_ok(&[
        "render",
        &s(&mid),
        "--soundfont",
        &s(&sfz),
        "--tail-ms",
        "500",
        "-o",
        &s(&full),
    ]);
    let r = &full_res["result"];
    assert_eq!(r["audio"]["engine"], "yinhe-cpu-cpusynth");
    assert_eq!(r["audio"]["requires_audio_output_device"], false);
    assert_eq!(r["audio"]["sample_rate"], 48000);
    assert_eq!(r["audio"]["bit_depth"], "16");
    assert_eq!(r["audio"]["frames"], r["audio"]["expected_frames"]);
    assert_eq!(
        r["range"]["preroll"]["mode"],
        "render_from_tick_0_discard_before_from"
    );
    assert_eq!(r["soundfonts"]["explicit_override"], true);
    assert_eq!(
        r["dropped_voices"]["max_voices"],
        yinhe_types::DEFAULT_MAX_VOICES
    );
    assert!(full.exists());

    let prev = tmp.path().join("preview.wav");
    let prev_res = run_ok(&[
        "render",
        &s(&mid),
        "--soundfont",
        &s(&sfz),
        "--from",
        "480",
        "--to",
        "960",
        "--tail-ms",
        "500",
        "-o",
        &s(&prev),
    ]);
    let rr = &prev_res["result"];
    assert_eq!(rr["range"]["from_tick"], 480);
    assert_eq!(rr["range"]["to_tick"], 960);
    assert_eq!(rr["range"]["preroll"]["preroll_frames"], 24000);
    let mut wf = hound::WavReader::open(&full).unwrap();
    let mut wp = hound::WavReader::open(&prev).unwrap();
    let full_samples: Vec<f64> = wf
        .samples::<i16>()
        .map(|x| f64::from(x.unwrap()) / 32768.0)
        .collect();
    let prev_samples: Vec<f64> = wp
        .samples::<i16>()
        .map(|x| f64::from(x.unwrap()) / 32768.0)
        .collect();
    let from_frame = 24000usize;
    let to_frame = 48000usize;
    let main = &full_samples[from_frame * 2..to_frame * 2];
    let prev_main = &prev_samples[..(to_frame - from_frame) * 2];
    assert_eq!(main.len(), prev_main.len());
    let mut peak = 0.0f64;
    let mut sum_sq = 0.0f64;
    for (a, b) in main.iter().zip(prev_main) {
        let d = (a - b).abs();
        peak = peak.max(d);
        sum_sq += d * d;
    }
    let rms = (sum_sq / main.len() as f64).sqrt();
    assert_eq!(peak, 0.0, "主区间直出与全曲裁切应逐样本一致");
    assert_eq!(rms, 0.0);
    assert_eq!(rr["audio"]["frames"], 48000);

    let no_sf = tmp.path().join("nosf.wav");
    let yin = tmp.path().join("song.yin");
    run_ok(&["import-midi", &s(&mid), "-o", &s(&yin)]);
    let err = run_err(&["render", &s(&yin), "-o", &s(&no_sf)]);
    assert_eq!(err["error"]["code"], "missing_resource");
    assert!(!no_sf.exists());

    let exists = run_err(&["render", &s(&mid), "--soundfont", &s(&sfz), "-o", &s(&full)]);
    assert_eq!(exists["error"]["code"], "output_exists");
}

#[test]
fn snapshot_acceptance() {
    let tmp = TempDir::new().unwrap();
    let blank = tmp.path().join("blank.yin");
    run_ok(&["create", "--ppq", "1920", "-o", &s(&blank)]);
    let job = tmp.path().join("snap.json");
    std::fs::write(
        &job,
        serde_json::to_vec(&json!({"version":1,"operations":[
            {"op":"create_track","name":"T","ref":"t"},
            {"op":"add_clip","track":"t","start_tick":0,"end_tick":3840},
            {"op":"insert_notes","track":"t","notes":[
                {"tick":0,"key":0,"gate":1920,"velocity":100},
                {"tick":0,"key":127,"gate":1920,"velocity":100},
                {"tick":960,"key":60,"gate":1920,"velocity":100},
                {"tick":960,"key":60,"gate":480,"velocity":100},
                {"tick":3000,"key":64,"gate":120,"velocity":10}
            ]}
        ]}))
        .unwrap(),
    )
    .unwrap();
    let yin = tmp.path().join("snap.yin");
    run_ok(&["apply", &s(&blank), "--job", &s(&job), "-o", &s(&yin)]);
    let png = tmp.path().join("roll.png");
    let roll = run_ok(&[
        "snapshot",
        &s(&yin),
        "--view",
        "roll",
        "--from",
        "960",
        "--to",
        "1920",
        "--width",
        "400",
        "--height",
        "200",
        "-o",
        &s(&png),
    ]);
    let r = &roll["result"];
    assert_eq!(r["viewport"]["key_range"], json!([0, 127]));
    assert_eq!(r["viewport"]["from_tick"], 960);
    assert_eq!(r["viewport"]["to_tick"], 1920);
    assert_eq!(r["viewport"]["x_direction"], "left_to_right");
    assert_eq!(r["stats"]["notes_drawn"], 4);
    assert_eq!(&std::fs::read(&png).unwrap()[..8], b"\x89PNG\r\n\x1a\n");
    let img = image::load_from_memory(&std::fs::read(&png).unwrap())
        .unwrap()
        .to_rgba8();
    assert_eq!((img.width(), img.height()), (400, 200));
    let pixel = img.get_pixel(0, 0);
    assert!(
        pixel.0 != [16, 16, 20, 255],
        "key 127 的跨边界音符应绘制在左上角，实际 {:?}",
        pixel.0
    );
    let qv = run_ok(&[
        "query",
        &s(&yin),
        "--from",
        "960",
        "--to",
        "1920",
        "--kind",
        "notes",
        "--limit",
        "0",
    ]);
    assert_eq!(qv["result"]["counts"]["notes"], 2);
    assert_eq!(r["stats"]["notes_considered"], 4);

    let png2 = tmp.path().join("density.png");
    let data = tmp.path().join("density.json");
    let density = run_ok(&[
        "snapshot",
        &s(&yin),
        "--view",
        "density",
        "--from",
        "0",
        "--to",
        "3840",
        "--width",
        "300",
        "--height",
        "150",
        "--density-max",
        "16",
        "--data-out",
        &s(&data),
        "-o",
        &s(&png2),
    ]);
    let dr = &density["result"];
    assert_eq!(dr["density_scale"]["max_count"], 16.0);
    assert_eq!(dr["density_scale"]["type"], "log1p_fixed_max");
    assert!(dr["stats"]["nonzero_bins"].as_u64().unwrap() > 0);
    assert_eq!(&std::fs::read(&png2).unwrap()[..8], b"\x89PNG\r\n\x1a\n");
    let data_json: Value = serde_json::from_slice(&std::fs::read(&data).unwrap()).unwrap();
    assert_eq!(data_json["density_scale"]["max_count"], 16.0);

    let anti_job = tmp.path().join("anti.json");
    std::fs::write(
        &anti_job,
        br#"{"version":1,"operations":[{"op":"anti_black","velocity_max":11}]}"#,
    )
    .unwrap();
    let variant = tmp.path().join("snap_variant.yin");
    run_ok(&[
        "apply",
        &s(&yin),
        "--job",
        &s(&anti_job),
        "-o",
        &s(&variant),
    ]);
    let png3 = tmp.path().join("density_variant.png");
    let density2 = run_ok(&[
        "snapshot",
        &s(&variant),
        "--view",
        "density",
        "--from",
        "0",
        "--to",
        "3840",
        "--width",
        "300",
        "--height",
        "150",
        "--density-max",
        "16",
        "-o",
        &s(&png3),
    ]);
    assert_eq!(density2["result"]["palette"], density["result"]["palette"]);
    assert_eq!(
        density2["result"]["density_scale"],
        density["result"]["density_scale"]
    );
    assert_eq!(
        density2["result"]["viewport"],
        density["result"]["viewport"]
    );
    assert!(
        density2["result"]["stats"]["notes_considered"]
            .as_u64()
            .unwrap()
            < dr["stats"]["notes_considered"].as_u64().unwrap()
    );
}

#[test]
fn session_acceptance() {
    let tmp = TempDir::new().unwrap();
    let mid = write_fixture(tmp.path());
    let yin = tmp.path().join("session.yin");
    run_ok(&["import-midi", &s(&mid), "-o", &s(&yin)]);
    let saved = tmp.path().join("saved variant.yin");
    let requests = [
        json!({"id": 1, "op": "open", "path": s(&yin)}),
        json!({"id": 2, "op": "query", "params": {"from": 0, "to": 1000, "limit": 0}}),
        json!({"id": 3, "op": "query", "params": {"from": 0, "to": 1000, "limit": 0}}),
        json!({"id": 4, "op": "apply", "expected_revision": "bad", "operations": [{"op":"delete_notes","where":{"from":0,"to":1000,"velocity_max":50}}]}),
        json!({"id": 5, "op": "apply", "operations": [{"op":"delete_notes","where":{"from":0,"to":1000,"velocity_max":50}}]}),
        json!({"id": 6, "op": "query", "params": {"from": 0, "to": 2000, "limit": 0}}),
        json!({"id": 7, "op": "save_as", "path": s(&saved)}),
        json!({"id": 8, "op": "save_as", "path": s(&saved)}),
        json!({"id": 9, "op": "close"}),
        json!({"id": 10, "op": "query"}),
        json!({"id": 11, "op": "apply", "operations": [{"op":"anti_black"}]}),
    ];
    let mut child = Command::new(bin())
        .arg("session")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = child.stdin.as_mut().unwrap();
        for req in &requests {
            writeln!(stdin, "{}", serde_json::to_string(req).unwrap()).unwrap();
        }
    }
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let responses: Vec<Value> = stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("NDJSON 行"))
        .collect();
    assert_eq!(responses.len(), 11, "每个请求一个 JSON 行: {stdout}");
    assert_eq!(responses[0]["id"], 1);
    assert_eq!(responses[0]["ok"], true);
    let rev = responses[0]["revision"].as_str().unwrap().to_string();
    assert_eq!(responses[1]["revision"], rev);
    assert_eq!(responses[1]["result"]["counts"]["notes"], 9);
    assert_eq!(responses[2]["result"]["counts"]["notes"], 9);
    assert_eq!(responses[2]["metrics"]["query_count"], 2);
    assert!(responses[2]["metrics"]["first_load_ms"].as_f64().is_some());
    assert_eq!(responses[3]["ok"], false);
    assert_eq!(responses[3]["error"]["code"], "version_conflict");
    assert_eq!(responses[3]["revision"], rev);
    assert_eq!(responses[4]["ok"], true);
    let new_rev = responses[4]["revision"].as_str().unwrap().to_string();
    assert_ne!(new_rev, rev);
    assert_eq!(responses[5]["ok"], true);
    assert_eq!(responses[5]["result"]["counts"]["notes"], 8);
    assert_eq!(responses[5]["revision"], new_rev);
    assert_eq!(responses[6]["ok"], true);
    assert!(saved.exists());
    assert_eq!(responses[7]["ok"], false);
    assert_eq!(responses[7]["error"]["code"], "output_exists");
    assert_eq!(responses[8]["ok"], true);
    assert_eq!(responses[8]["result"]["auto_saved"], false);
    assert_eq!(responses[9]["ok"], false);
    assert_eq!(responses[10]["ok"], false);
    let sum = run_ok(&["summary", &s(&saved)]);
    assert_eq!(sum["result"]["notes"]["stored_notes"], 8);
    let orig = run_ok(&["summary", &s(&yin)]);
    assert_eq!(orig["result"]["notes"]["stored_notes"], 9);
}

#[test]
fn capabilities_and_protocol_acceptance() {
    let cap = run_ok(&["capabilities"]);
    let r = &cap["result"];
    assert_eq!(r["protocol"], "yinhe-cli/1");
    assert_eq!(r["render_backend"]["requires_audio_output_device"], false);
    assert_eq!(r["render_backend"]["offline"], true);
    assert_eq!(r["task_format"]["version"], 1);
    assert!(r["task_format"]["operations"]["delete_notes"].is_object());
    assert_eq!(
        r["examples"]["job_example"]["operations"][0]["where"]["velocity_max"],
        10
    );
    let commands: Vec<&str> = r["implemented_commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    for expected in [
        "capabilities",
        "summary",
        "query",
        "import-midi",
        "export-midi",
        "render",
        "create",
        "apply",
        "snapshot",
        "session",
    ] {
        assert!(commands.contains(&expected), "缺失命令 {expected}");
    }
    let render_cmd = r["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "render")
        .unwrap();
    let render_arg_names: Vec<&str> = render_cmd["args"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|a| a["name"].as_str())
        .collect();
    for flag in ["--timeout-ms", "--cancel-file", "--approx"] {
        assert!(
            render_arg_names.contains(&flag),
            "render capabilities 缺少 {flag}"
        );
    }
    let import_cmd = r["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "import-midi")
        .unwrap();
    assert!(
        import_cmd["args"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["name"] == "--merge-tracks")
    );
    let export_cmd = r["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "export-midi")
        .unwrap();
    assert!(
        export_cmd["args"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["name"] == "--merge-tracks")
    );
    assert!(
        r["render_backend"]["timeout_cancel"]
            .as_str()
            .unwrap()
            .contains("--timeout-ms")
    );
    let err = run_err(&["unknown-command"]);
    assert_eq!(err["error"]["code"], "argument_error");
    let err = run_err(&["summary", "--unknown", "x"]);
    assert_eq!(err["error"]["code"], "argument_error");
    let ver = run_ok(&["--version"]);
    assert_eq!(ver["result"]["protocol"], "yinhe-cli/1");
}

// ---------- 追加：B 轨道合并可执行选项 ----------

fn fork_channel_smf() -> Vec<u8> {
    let t0 = vec![(0, meta_name("Fork")), (0, tempo(120)), (0, time_sig())];
    let a = vec![
        (0, port_meta(0)),
        (0, note_on(0, 60, 100)),
        (480, note_off(0, 60)),
        (0, cc(0, 7, 90)),
    ];
    let b = vec![
        (0, port_meta(0)),
        (0, note_on(0, 62, 90)),
        (480, note_off(0, 62)),
        (10, pc(0, 12)),
    ];
    smf(vec![t0, a, b], 480)
}

#[test]
fn track_merge_option_acceptance() {
    let tmp = TempDir::new().unwrap();
    let mid = tmp.path().join("fork.mid");
    std::fs::write(&mid, fork_channel_smf()).unwrap();

    let plain = tmp.path().join("plain.yin");
    let plain_res = run_ok(&["import-midi", &s(&mid), "-o", &s(&plain)]);
    assert_eq!(
        plain_res["result"]["options"]["track_merge"]["value"],
        "none"
    );
    assert_eq!(
        plain_res["result"]["stats"]["tracks"], 3,
        "Master + 两条同通道 MIDI 轨"
    );
    let plain_sum = run_ok(&["summary", &s(&plain)]);
    let plain_tracks = plain_sum["result"]["tracks"].as_array().unwrap();
    let plain_midi: Vec<_> = plain_tracks
        .iter()
        .filter(|t| t["kind"] == "midi")
        .collect();
    assert_eq!(plain_midi.len(), 2);
    assert_eq!(plain_sum["result"]["notes"]["stored_notes"], 2);

    let merged = tmp.path().join("merged.yin");
    let merged_res = run_ok(&["import-midi", &s(&mid), "--merge-tracks", "-o", &s(&merged)]);
    assert_eq!(
        merged_res["result"]["options"]["track_merge"]["value"],
        "same-port-channel"
    );
    assert_eq!(merged_res["result"]["stats"]["tracks"], 2);
    assert_eq!(merged_res["result"]["stats"]["notes"], 2);
    assert_eq!(
        merged_res["result"]["track_merge_report"]["merged_track_count"],
        1
    );
    let merged_groups = merged_res["result"]["track_merge_report"]["merged_groups"]
        .as_array()
        .unwrap();
    assert_eq!(merged_groups.len(), 1);
    assert_eq!(merged_groups[0]["port"], 0);
    assert_eq!(merged_groups[0]["channel"], 0);
    assert_eq!(merged_groups[0]["merged"].as_array().unwrap().len(), 1);
    let merged_sum = run_ok(&["summary", &s(&merged)]);
    let merged_tracks = merged_sum["result"]["tracks"].as_array().unwrap();
    let merged_midi: Vec<_> = merged_tracks
        .iter()
        .filter(|t| t["kind"] == "midi")
        .collect();
    assert_eq!(merged_midi.len(), 1);
    assert_eq!(merged_midi[0]["notes"], 2);
    assert_eq!(merged_midi[0]["port"], 0);
    assert_eq!(merged_midi[0]["channel"], 0);
    assert_eq!(merged_sum["result"]["notes"]["stored_notes"], 2);
    assert_eq!(merged_sum["result"]["overview"]["notes_in_clips"], 2);
    let mq = run_ok(&[
        "query",
        &s(&merged),
        "--from",
        "0",
        "--to",
        "1000",
        "--kind",
        "notes,cc,program_change",
        "--limit",
        "10",
    ]);
    assert_eq!(mq["result"]["counts"]["notes"], 2);
    assert_eq!(mq["result"]["counts"]["cc_events"], 1);
    assert_eq!(mq["result"]["counts"]["program_changes"], 1);

    // 导出 --merge-tracks：把同通道两条轨合并成一个 MTrk，语义校验仍通过
    let rt_plain = tmp.path().join("rt_plain.mid");
    run_ok(&["export-midi", &s(&plain), "-o", &s(&rt_plain)]);
    let rt_plain_sum = run_ok(&["summary", &s(&rt_plain)]);
    assert_eq!(
        rt_plain_sum["result"]["tracks"].as_array().unwrap().len(),
        3
    );

    let rt_merged = tmp.path().join("rt_merged.mid");
    let exp = run_ok(&[
        "export-midi",
        &s(&plain),
        "--merge-tracks",
        "-o",
        &s(&rt_merged),
    ]);
    assert_eq!(
        exp["result"]["options"]["track_merge"]["value"],
        "same-port-channel"
    );
    assert_eq!(exp["result"]["track_merge_report"]["merged_track_count"], 1);
    assert_eq!(exp["result"]["roundtrip_verification"]["ok"], true);
    let rt_merged_sum = run_ok(&["summary", &s(&rt_merged)]);
    assert_eq!(
        rt_merged_sum["result"]["tracks"].as_array().unwrap().len(),
        2
    );
    assert_eq!(rt_merged_sum["result"]["notes"]["stored_notes"], 2);
    let q = run_ok(&[
        "query",
        &s(&rt_merged),
        "--from",
        "0",
        "--to",
        "1000",
        "--kind",
        "notes,cc,program_change",
        "--limit",
        "10",
    ]);
    assert_eq!(q["result"]["counts"]["notes"], 2);
    assert_eq!(q["result"]["counts"]["cc_events"], 1);
    assert_eq!(q["result"]["counts"]["program_changes"], 1);
}

// ---------- 追加：C 超时、取消与严格资源检查 / 显式近似 ----------

fn save_yin_with_mixer(
    path: &Path,
    model: &yinhe_core::YinModel,
    mixer: &yinhe_mixer::MixerParams,
) {
    let project = yinhe_yin::ProjectFile::from_meta(&model.meta);
    let mapping = yinhe_yin::MappingFile::from_tracks(&model.tracks);
    yinhe_yin::save_yin_with_files(model, path, &project, &mapping, Some(mixer)).unwrap();
}

fn small_note_model() -> yinhe_core::YinModel {
    let mut model = yinhe_core::YinModel::default();
    let mut master = yinhe_core::TrackData::new(0, 0);
    master.name = "Master".into();
    master.kind = yinhe_core::TrackKind::Master;
    let mut track = yinhe_core::TrackData::new(0, 0);
    track.name = "Lead".into();
    model.tracks.push(std::sync::Arc::new(master));
    model.tracks.push(std::sync::Arc::new(track));
    model.load_track_notes(vec![
        vec![],
        vec![yinhe_core::NoteEvent {
            id: 0,
            start_tick: 0,
            end_tick: 480,
            key: 60,
            velocity: 100,
        }],
    ]);
    model.rebuild();
    model
}

#[test]
fn render_timeout_cancel_and_plugin_resource_acceptance() {
    let tmp = TempDir::new().unwrap();
    let mid = write_fixture(tmp.path());
    let sfz = write_tone_sfz(tmp.path());

    // 超时：返回结构化 render_error(kind=timeout)，不发布输出、不留临时 WAV
    let out_timeout = tmp.path().join("timeout.wav");
    let err = run_err(&[
        "render",
        &s(&mid),
        "--soundfont",
        &s(&sfz),
        "--timeout-ms",
        "1",
        "-o",
        &s(&out_timeout),
    ]);
    assert_eq!(err["error"]["code"], "render_error");
    assert_eq!(err["error"]["kind"], "timeout");
    assert!(!out_timeout.exists());
    let leftovers: Vec<_> = std::fs::read_dir(tmp.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(".timeout.wav."))
        .collect();
    assert!(
        leftovers.is_empty(),
        "超时后不得留下临时文件: {leftovers:?}"
    );

    // 取消标志文件：立即返回 cancelled，不发布输出
    let cancel_flag = tmp.path().join("cancel.flag");
    std::fs::write(&cancel_flag, b"cancel").unwrap();
    let out_cancel = tmp.path().join("cancelled.wav");
    let err = run_err(&[
        "render",
        &s(&mid),
        "--soundfont",
        &s(&sfz),
        "--cancel-file",
        &s(&cancel_flag),
        "-o",
        &s(&out_cancel),
    ]);
    assert_eq!(err["error"]["code"], "render_error");
    assert_eq!(err["error"]["kind"], "cancelled");
    assert!(!out_cancel.exists());

    // session 透传 timeout_ms / cancel_file，失败不污染后续请求
    let sess_cancel = tmp.path().join("sess_cancel.flag");
    std::fs::write(&sess_cancel, b"cancel").unwrap();
    let sess_out = tmp.path().join("sess_cancel.wav");
    let requests = [
        json!({"id":1,"op":"open","path":s(&mid)}),
        json!({"id":2,"op":"render","output":s(&sess_out),"soundfont":s(&sfz),"cancel_file":s(&sess_cancel)}),
        json!({"id":3,"op":"ping"}),
    ];
    let mut child = Command::new(bin())
        .arg("session")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = child.stdin.as_mut().unwrap();
        for req in &requests {
            writeln!(stdin, "{}", serde_json::to_string(req).unwrap()).unwrap();
        }
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let lines: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[1]["ok"], false);
    assert_eq!(lines[1]["error"]["code"], "render_error");
    assert_eq!(lines[1]["error"]["kind"], "cancelled");
    assert_eq!(lines[2]["ok"], true);
    assert!(!sess_out.exists());

    // 构造含插件乐器/insert/非默认推子/发送链的工程：默认严格模式失败并列出资源
    let model = small_note_model();
    let mut mixer = yinhe_mixer::MixerParams::default();
    mixer.ensure_len();
    mixer.racks[0].instruments.push(yinhe_mixer::InsertRef {
        uid: 1,
        plugin_path: PathBuf::from("/tmp/missing-example-synth.clap"),
        plugin_id: "com.example.synth".into(),
        name: "Missing Synth".into(),
        format: yinhe_mixer::PluginFormat::Clap,
        bypassed: false,
        state: None,
    });
    mixer.master.inserts.push(yinhe_mixer::InsertRef {
        uid: 0,
        plugin_path: PathBuf::new(),
        plugin_id: "builtin.echo".into(),
        name: "Builtin Echo".into(),
        format: yinhe_mixer::PluginFormat::Builtin,
        bypassed: false,
        state: None,
    });
    let node_id = yinhe_types::ChannelId::lc(yinhe_types::LogicalChannelId(256));
    let mut node = yinhe_mixer::MixerNode::new(node_id, yinhe_types::ChannelSource::Track(1));
    node.strip.gain = 0.5;
    mixer.nodes.push(node);
    mixer.channel_sends.push(yinhe_mixer::ChannelSend::new(
        node_id,
        yinhe_types::ChannelId::Master,
        0.5,
        false,
    ));
    let plugin_yin = tmp.path().join("plugin.yin");
    save_yin_with_mixer(&plugin_yin, &model, &mixer);

    let strict_out = tmp.path().join("strict.wav");
    let err = run_err(&[
        "render",
        &s(&plugin_yin),
        "--soundfont",
        &s(&sfz),
        "-o",
        &s(&strict_out),
    ]);
    assert_eq!(err["error"]["code"], "missing_resource");
    assert!(!strict_out.exists());
    let resources = err["error"]["resources"].as_array().unwrap();
    let kinds: Vec<&str> = resources
        .iter()
        .filter_map(|r| r["kind"].as_str())
        .collect();
    assert!(kinds.contains(&"plugin_instrument"), "{kinds:?}");
    assert!(kinds.contains(&"mixer_insert"), "{kinds:?}");
    assert!(kinds.contains(&"mixer_strip"), "{kinds:?}");
    assert!(kinds.contains(&"mixer_send_chain"), "{kinds:?}");
    let synth = resources
        .iter()
        .find(|r| r["kind"] == "plugin_instrument")
        .unwrap();
    assert_eq!(synth["plugin_path"], "/tmp/missing-example-synth.clap");
    assert_eq!(synth["exists"], false);
    assert_eq!(synth["name"], "Missing Synth");

    // 显式 --approx 才允许跳过，并在结果中列出被跳过资源
    let approx_out = tmp.path().join("approx.wav");
    let approx = run_ok(&[
        "render",
        &s(&plugin_yin),
        "--soundfont",
        &s(&sfz),
        "--approx",
        "-o",
        &s(&approx_out),
    ]);
    assert_eq!(approx["result"]["approximation"]["enabled"], true);
    assert_eq!(approx["result"]["settings"]["approx"], true);
    let skipped = approx["result"]["approximation"]["skipped_resources"]
        .as_array()
        .unwrap();
    assert!(skipped.len() >= 4);
    assert!(approx_out.exists());
    let warnings = approx["warnings"].as_array().unwrap();
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().unwrap_or("").contains("--approx"))
    );

    // 普通的默认 passthrough 混音台（默认推子/0dB Master 发送、无插件）不应误报
    let mut plain_mixer = yinhe_mixer::MixerParams::default();
    plain_mixer.ensure_len();
    let node_id = yinhe_types::ChannelId::lc(yinhe_types::LogicalChannelId(256));
    let node = yinhe_mixer::MixerNode::new(node_id, yinhe_types::ChannelSource::Track(1));
    plain_mixer.nodes.push(node);
    plain_mixer.ensure_master_sends();
    let plain_yin = tmp.path().join("plain_mixer.yin");
    save_yin_with_mixer(&plain_yin, &model, &plain_mixer);
    let plain_out = tmp.path().join("plain_mixer.wav");
    let plain = run_ok(&[
        "render",
        &s(&plain_yin),
        "--soundfont",
        &s(&sfz),
        "-o",
        &s(&plain_out),
    ]);
    assert_eq!(plain["result"]["approximation"]["enabled"], false);
    assert!(plain_out.exists());

    // 缺音色库在 --approx 下仍然失败，不能把缺失音源当成功
    let no_sf = tmp.path().join("approx_nosf.wav");
    let err = run_err(&["render", &s(&plugin_yin), "--approx", "-o", &s(&no_sf)]);
    assert_eq!(err["error"]["code"], "missing_resource");
    assert!(!no_sf.exists());
}

// ---------- 追加：渲染增益/归一化/削波统计与 CC 流往返回归 ----------

fn raw_cc_counts(bytes: &[u8]) -> std::collections::BTreeMap<u8, u64> {
    let smf = midly::Smf::parse(bytes).unwrap();
    let mut counts = std::collections::BTreeMap::new();
    for track in &smf.tracks {
        for ev in track {
            if let midly::TrackEventKind::Midi {
                message: midly::MidiMessage::Controller { controller, .. },
                ..
            } = ev.kind
            {
                *counts.entry(controller.as_int()).or_insert(0) += 1;
            }
        }
    }
    counts
}

#[test]
fn render_gain_normalize_and_clip_stats_acceptance() {
    let tmp = TempDir::new().unwrap();
    let mid = write_fixture(tmp.path());
    let sfz = write_tone_sfz(tmp.path());

    let loud = tmp.path().join("loud.wav");
    let res = run_ok(&[
        "render",
        &s(&mid),
        "--soundfont",
        &s(&sfz),
        "--from",
        "0",
        "--to",
        "480",
        "--tail-ms",
        "100",
        "--gain-db",
        "60",
        "-o",
        &s(&loud),
    ]);
    let ai = &res["result"]["audio"];
    assert_eq!(ai["gain_db"], 60.0);
    assert_eq!(ai["normalized"], false);
    assert_eq!(ai["clipping_applied"], true);
    assert!(ai["pre_clip_peak_abs"].as_f64().unwrap() > 1.0);
    assert!(ai["gain_applied_peak_abs"].as_f64().unwrap() > 1.0);
    assert!(ai["clipped_samples"].as_u64().unwrap() > 0);
    assert!(ai["full_scale_samples"].as_u64().unwrap() > 0);
    assert!(ai["post_clip_peak_abs"].as_f64().unwrap() <= 1.0);
    assert!(ai["peak_abs"].as_f64().unwrap() <= 1.0);
    assert!(ai["pre_clip_peak_dbfs"].as_f64().unwrap() > 0.0);

    // 归一化消除削波，输出峰值约 1.0（目标 0.999999）
    let norm = tmp.path().join("norm.wav");
    let norm_res = run_ok(&[
        "render",
        &s(&mid),
        "--soundfont",
        &s(&sfz),
        "--from",
        "0",
        "--to",
        "480",
        "--tail-ms",
        "100",
        "--gain-db",
        "60",
        "--normalize",
        "-o",
        &s(&norm),
    ]);
    let ni = &norm_res["result"]["audio"];
    assert_eq!(ni["normalized"], true);
    assert_eq!(ni["clipped_samples"], 0);
    assert_eq!(ni["full_scale_samples"], 0);
    assert!(ni["normalization_gain_linear"].as_f64().unwrap() < 1.0);
    assert!(ni["normalization_gain_db"].as_f64().unwrap() < 0.0);
    let peak = ni["post_clip_peak_abs"].as_f64().unwrap();
    assert!(
        (peak - 0.999999).abs() < 2e-5,
        "归一化峰值应接近目标: {peak}"
    );
    assert!(ni["pre_clip_peak_abs"].as_f64().unwrap() <= 1.0);
    assert!(norm.exists());

    // 32-bit float 不削波，保留 >1.0 的浮点样本
    let f32_out = tmp.path().join("loud32.wav");
    let f32_res = run_ok(&[
        "render",
        &s(&mid),
        "--soundfont",
        &s(&sfz),
        "--from",
        "0",
        "--to",
        "480",
        "--tail-ms",
        "100",
        "--gain-db",
        "60",
        "--bit-depth",
        "32f",
        "-o",
        &s(&f32_out),
    ]);
    let fi = &f32_res["result"]["audio"];
    assert_eq!(fi["bit_depth"], "32f");
    assert_eq!(fi["clipping_applied"], false);
    assert!(fi["clipped_samples"].as_u64().unwrap() > 0);
    assert!(fi["post_clip_peak_abs"].as_f64().unwrap() > 1.0);
    let mut reader = hound::WavReader::open(&f32_out).unwrap();
    assert_eq!(reader.spec().sample_format, hound::SampleFormat::Float);
    let max_sample = reader
        .samples::<f32>()
        .map(|v| v.unwrap().abs())
        .fold(0.0f32, f32::max);
    assert!(
        max_sample > 1.0,
        "32f 应保留超过 0 dBFS 的样本: {max_sample}"
    );

    // 负增益降低削波前峰值
    let quiet = tmp.path().join("quiet.wav");
    let quiet_res = run_ok(&[
        "render",
        &s(&mid),
        "--soundfont",
        &s(&sfz),
        "--from",
        "0",
        "--to",
        "480",
        "--tail-ms",
        "100",
        "--gain-db",
        "-12",
        "-o",
        &s(&quiet),
    ]);
    let qi = &quiet_res["result"]["audio"];
    assert_eq!(qi["clipped_samples"], 0);
    assert_eq!(qi["full_scale_samples"], 0);
    assert!(qi["gain_applied_peak_abs"].as_f64().unwrap() < 1.0);
}

#[test]
fn midi_cc_stream_roundtrip_acceptance() {
    // 同 tick 重复 CC73/74 + 无 CC38 的 RPN CC6 序列，跟踪真实作品回归。
    let t0 = vec![(0, meta_name("CC Flow")), (0, tempo(120))];
    let e1 = vec![
        (0, note_on(0, 60, 100)),
        (480, note_off(0, 60)),
        (100, cc(0, 73, 64)),
        (100, cc(0, 73, 80)),
        (100, cc(0, 74, 10)),
        (100, cc(0, 74, 127)),
        (200, cc(0, 101, 0)),
        (200, cc(0, 100, 0)),
        (200, cc(0, 6, 12)),
    ];
    let tmp = TempDir::new().unwrap();
    let mid = tmp.path().join("cc_flow.mid");
    std::fs::write(&mid, smf(vec![t0, e1], 480)).unwrap();
    let orig_counts = raw_cc_counts(&std::fs::read(&mid).unwrap());
    assert_eq!(orig_counts[&73], 2);
    assert_eq!(orig_counts[&74], 2);
    assert_eq!(orig_counts.get(&38), None);

    let yin = tmp.path().join("cc_flow.yin");
    run_ok(&["import-midi", &s(&mid), "-o", &s(&yin)]);
    let q = run_ok(&[
        "query",
        &s(&yin),
        "--from",
        "0",
        "--to",
        "1000",
        "--kind",
        "cc,rpn",
        "--cc",
        "73,74",
        "--limit",
        "20",
    ]);
    assert_eq!(q["result"]["counts"]["cc_events"], 4);
    assert_eq!(
        q["result"]["stats"]["cc"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["count"].as_u64().unwrap())
            .sum::<u64>(),
        4
    );

    let rt = tmp.path().join("cc_flow_rt.mid");
    let exp = run_ok(&["export-midi", &s(&yin), "-o", &s(&rt)]);
    assert_eq!(
        exp["result"]["roundtrip_verification"]["ok"], true,
        "{:#}",
        exp["result"]["roundtrip_verification"]
    );
    assert_eq!(exp["result"]["options"]["rpn_full"]["value"], false);
    let rt_counts = raw_cc_counts(&std::fs::read(&rt).unwrap());
    assert_eq!(rt_counts[&73], 2, "同 tick 重复 CC73 应保留: {rt_counts:?}");
    assert_eq!(rt_counts[&74], 2, "同 tick 重复 CC74 应保留: {rt_counts:?}");
    assert_eq!(
        rt_counts.get(&38),
        None,
        "默认 compact RPN 不应新增 CC38: {rt_counts:?}"
    );
    assert_eq!(rt_counts[&6], 1);
    assert_eq!(rt_counts[&100], 1);
    assert_eq!(rt_counts[&101], 1);

    let full = tmp.path().join("cc_flow_full.mid");
    run_ok(&[
        "export-midi",
        &s(&yin),
        "--rpn-mode",
        "full",
        "-o",
        &s(&full),
    ]);
    let full_counts = raw_cc_counts(&std::fs::read(&full).unwrap());
    assert_eq!(full_counts[&38], 1, "full 模式仍显式发送 CC38=0");
    assert_eq!(full_counts[&73], 2);
    assert_eq!(full_counts[&74], 2);
}

#[test]
fn export_flp_writes_flp_and_zipped_project() {
    let tmp = TempDir::new().unwrap();
    let mid = write_fixture(tmp.path());
    let flp = tmp.path().join("song.flp");
    let out = run_ok(&["export-flp", &s(&mid), "-o", &s(&flp)]);
    assert_eq!(out["result"]["output"]["format"], "flp");
    assert_eq!(out["result"]["options"]["min_version"], "12.3");
    assert_eq!(out["result"]["stats"]["notes"], 9);
    assert!(out["result"]["stats"]["patterns"].as_u64().unwrap() >= 1);
    let bytes = std::fs::read(&flp).unwrap();
    assert_eq!(&bytes[0..4], b"FLhd");
    assert_eq!(&bytes[14..18], b"FLdt");
    assert!(bytes.windows(10).any(|w| w == b"12.3.0.33\0"));

    let exists = run_err(&["export-flp", &s(&mid), "-o", &s(&flp)]);
    assert_eq!(exists["error"]["code"], "output_exists");

    let zip = tmp.path().join("song.zip");
    let out = run_ok(&["export-flp", &s(&mid), "-o", &s(&zip)]);
    assert_eq!(out["result"]["output"]["format"], "flp_zip");
    let zip_bytes = std::fs::read(&zip).unwrap();
    assert_eq!(&zip_bytes[0..2], b"PK");
}
