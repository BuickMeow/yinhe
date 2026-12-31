//! R1：源轨身份/空轨经 SMF → 工程 → .yin → SMF 三轮往返、追加、删轨与失败保护。

use yinhe_core::{TrackData, YinModel};
use yinhe_editor_core::document::Document;
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_midi::{MidiExportOptions, parse_bytes, write_with_options};
use yinhe_yin::{MappingFile, ProjectFile};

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

fn meta(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut v = vec![0xFF, kind];
    v.extend(vlq(payload.len() as u32));
    v.extend_from_slice(payload);
    v
}

fn track_body(events: &[(u32, Vec<u8>)], end_tick: u32) -> Vec<u8> {
    let mut body = Vec::new();
    let mut last = 0u32;
    for (tick, bytes) in events {
        body.extend(vlq(*tick - last));
        body.extend_from_slice(bytes);
        last = *tick;
    }
    body.extend(vlq(end_tick.saturating_sub(last)));
    body.extend_from_slice(&[0xFF, 0x2F, 0x00]);
    body
}

fn make_smf(tracks: &[Vec<u8>]) -> Vec<u8> {
    let mut smf = b"MThd".to_vec();
    smf.extend(6u32.to_be_bytes());
    smf.extend(1u16.to_be_bytes());
    smf.extend((tracks.len() as u16).to_be_bytes());
    smf.extend(960u16.to_be_bytes());
    for body in tracks {
        smf.extend(b"MTrk");
        smf.extend((body.len() as u32).to_be_bytes());
        smf.extend(body);
    }
    smf
}

fn fixture_smf(tag: &str) -> Vec<u8> {
    let name = |s: &str| meta(0x03, s.as_bytes());
    let t0 = track_body(
        &[
            (0, name(&format!("{tag} Global"))),
            (0, meta(0x51, &[0x07, 0xA1, 0x20])),
            (0, meta(0x58, &[4, 2, 24, 8])),
        ],
        480,
    );
    let t1 = track_body(&[], 960);
    let t2 = track_body(&[(0, name(&format!("{tag} NameOnly")))], 240);
    let t3 = track_body(
        &[(0, name(&format!("{tag} Lyrics"))), (0, meta(0x05, b"la"))],
        480,
    );
    let t4 = track_body(
        &[
            (0, name(&format!("{tag} CCOnly"))),
            (0, meta(0x21, &[1])),
            (10, vec![0xB2, 7, 100]),
        ],
        100,
    );
    let t5 = track_body(
        &[
            (0, name(&format!("{tag} SysExOnly"))),
            (20, vec![0xF0, 3, 0x55, 0x01, 0xF7]),
        ],
        100,
    );
    let t6 = track_body(&[(0, name("Dup")), (0, vec![0xC3, 5])], 50);
    let t7 = track_body(
        &[
            (0, name("Dup")),
            (0, vec![0x94, 60, 100]),
            (20, vec![0x84, 60, 0]),
        ],
        200,
    );
    make_smf(&[t0, t1, t2, t3, t4, t5, t6, t7])
}

fn doc_from_model(model: YinModel) -> Document {
    Document::from_built_model(
        "fixture.mid",
        model,
        QuantizePreset::Fraction(1, 4),
        QuantizePreset::Fraction(1, 16),
        ProjectFile::default(),
        MappingFile::default(),
        None,
    )
    .expect("document")
}

#[derive(Debug, PartialEq, Eq)]
struct Facts {
    source_index: u16,
    name: String,
    port: u8,
    end: u32,
    cc7: Vec<(u32, u8, u8)>,
    pc: Vec<(u32, u8)>,
    sysex: Vec<(u32, u8, Vec<u8>)>,
    lyrics: Vec<(u32, String)>,
    notes: Vec<(u32, u8)>,
}

fn model_facts(model: &YinModel) -> Vec<Facts> {
    let mut out = Vec::new();
    for (track_idx, t) in model.tracks.iter().enumerate() {
        let Some(src) = t.source_index else {
            continue;
        };
        let mut f = Facts {
            source_index: src,
            name: t.name.clone(),
            port: t.port,
            end: t.source_end_tick.unwrap_or(0),
            cc7: Vec::new(),
            pc: t
                .program_change
                .iter()
                .map(|p| (p.tick, p.program))
                .collect(),
            sysex: model
                .sysex_events
                .iter()
                .filter(|e| e.track as usize == track_idx)
                .map(|e| (e.tick, e.status, e.data.clone()))
                .collect(),
            lyrics: t.lyrics.iter().map(|l| (l.tick, l.text.clone())).collect(),
            notes: Vec::new(),
        };
        if t.kind == yinhe_core::TrackKind::Master {
            // Master 承载源轨 0：名称/全局歌词由工程视图保存。
            f.name = model.meta.name.clone();
            f.cc7.clear();
            f.pc.clear();
            f.notes.clear();
            f.lyrics = model
                .conductor
                .lyrics
                .iter()
                .map(|l| (l.tick, l.text.clone()))
                .collect();
        } else {
            for lane in &t.automation_lanes {
                if matches!(
                    lane.target,
                    yinhe_types::AutomationTarget::CC { controller: 7 }
                ) {
                    for e in &lane.events {
                        f.cc7.push((
                            e.tick,
                            t.channel,
                            (e.value * 127.0).round().clamp(0.0, 127.0) as u8,
                        ));
                    }
                }
            }
        }
        out.push(f);
    }
    // 音符不属于 track 快照字段：按源轨 0.. 顺序从桶里补。
    for key in 0..128 {
        for note in model.notes[key].iter() {
            if let Some(t) = model.tracks.get(note.track as usize)
                && let Some(src) = t.source_index
                && let Some(f) = out.iter_mut().find(|f| f.source_index == src)
            {
                f.notes.push((note.start_tick, key as u8));
            }
        }
    }
    for f in &mut out {
        f.notes.sort();
        f.notes.dedup();
    }
    out.sort_by_key(|f| f.source_index);
    out
}

fn facts(bytes: &[u8]) -> Vec<Facts> {
    let model = parse_bytes(bytes).expect("parse smf facts");
    model_facts(&model)
}

#[test]
fn three_rounds_smf_yin_smf_keep_all_source_tracks_and_eof() {
    let mut bytes = fixture_smf("A");
    let expected = facts(&bytes);
    for round in 0..3 {
        let model = parse_bytes(&bytes).expect("parse midi");
        let doc = doc_from_model(model);
        let yin = yinhe_yin::save_yin_bytes(&doc.data.model).expect("save yin");
        let loaded = yinhe_yin::load_yin_bytes(&yin).expect("load yin");
        assert_eq!(loaded.tracks.len(), doc.data.model.tracks.len());
        for (a, b) in doc.data.model.tracks.iter().zip(&loaded.tracks) {
            assert_eq!(a.uuid, b.uuid);
            assert_eq!(a.name, b.name);
            assert_eq!(a.source_index, b.source_index);
            assert_eq!(a.source_end_tick, b.source_end_tick);
        }
        let doc = doc_from_model(loaded);
        bytes = write_with_options(&doc.data.model, &MidiExportOptions::default()).expect("export");
        let got = facts(&bytes);
        assert_eq!(got, expected, "round {round}");
    }
}

#[test]
fn append_import_keeps_second_file_tracks_and_undo_restores_model() {
    let mut doc = doc_from_model(parse_bytes(&fixture_smf("A")).expect("parse A"));
    let before_tracks = doc.data.model.tracks.clone();
    let before_sysex = doc.data.model.sysex_events.clone();
    let action = doc
        .import_midi_with_progress(
            parse_bytes(&fixture_smf("B")).expect("parse B"),
            &Default::default(),
            |_| {},
        )
        .expect("import");
    let model = &doc.data.model;
    assert!(
        model.tracks.len() > before_tracks.len() + 5,
        "第二轮空/名称/歌词轨全部追加"
    );
    assert!(
        model
            .tracks
            .iter()
            .any(|t| t.name == "B NameOnly" && t.source_index.is_some())
    );
    assert!(
        model.tracks.iter().filter(|t| t.name == "Dup").count() >= 4,
        "跨文件重名与同文件重名都保持独立"
    );
    assert!(
        model
            .tracks
            .iter()
            .any(|t| { t.kind == yinhe_core::TrackKind::Midi && t.source_end_tick == Some(960) })
    );
    let _ = action;
    // 追加导入撤销：只回退新增轨与事件，原有轨保持不变。
    assert!(doc.undo());
    assert_eq!(doc.data.model.tracks.len(), before_tracks.len());
    assert_eq!(doc.data.model.sysex_events, before_sysex);
    for (a, b) in doc.data.model.tracks.iter().zip(&before_tracks) {
        assert_eq!(a.uuid, b.uuid);
        assert_eq!(a.name, b.name);
        assert_eq!(a.source_index, b.source_index);
        assert_eq!(a.source_end_tick, b.source_end_tick);
    }
}

#[test]
fn remove_middle_empty_track_and_undo_restore_source_identity() {
    let mut doc = doc_from_model(parse_bytes(&fixture_smf("A")).expect("parse"));
    let before: Vec<(String, Option<u16>, Option<u32>, bool)> = doc
        .data
        .model
        .tracks
        .iter()
        .map(|t| {
            (
                t.name.clone(),
                t.source_index,
                t.source_end_tick,
                t.empty_for_source_roundtrip(),
            )
        })
        .collect();
    let empty_idx = doc
        .data
        .model
        .tracks
        .iter()
        .position(|t| t.name.is_empty())
        .expect("空轨应保留");
    let action = doc.remove_track(empty_idx).expect("删除空轨");
    let before_snap = doc.capture_snapshot();
    doc.push_undo(action, "remove", before_snap);
    assert_eq!(doc.data.model.tracks.len(), before.len() - 1);
    assert!(doc.undo());
    let after: Vec<(String, Option<u16>, Option<u32>, bool)> = doc
        .data
        .model
        .tracks
        .iter()
        .map(|t| {
            (
                t.name.clone(),
                t.source_index,
                t.source_end_tick,
                t.empty_for_source_roundtrip(),
            )
        })
        .collect();
    assert_eq!(after, before);
}

trait EmptyTrackExt {
    fn empty_for_source_roundtrip(&self) -> bool;
}

impl EmptyTrackExt for TrackData {
    fn empty_for_source_roundtrip(&self) -> bool {
        self.automation_lanes.is_empty()
            && self.program_change.is_empty()
            && self.lyrics.is_empty()
            && self.chord.is_empty()
    }
}

#[test]
fn save_failure_keeps_original_yin_with_source_metadata() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!(
        "yinhe-r1-save-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let sub = dir.join("locked");
    std::fs::create_dir_all(&sub).unwrap();
    let path = sub.join("source.yin");
    let doc = doc_from_model(parse_bytes(&fixture_smf("A")).expect("parse"));
    let original = yinhe_yin::save_yin_bytes(&doc.data.model).unwrap();
    std::fs::write(&path, &original).unwrap();
    std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o555)).unwrap();
    let result = yinhe_yin::save_yin(&doc.data.model, &path);
    let after = std::fs::read(&path).unwrap();
    let _ = std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(result.is_err());
    assert_eq!(after, original, "失败写盘不得破坏原工程");
    let loaded = yinhe_yin::load_yin_bytes(&after).unwrap();
    assert_eq!(loaded.tracks.len(), doc.data.model.tracks.len());
    assert!(loaded.tracks.iter().any(|t| t.name.is_empty()));
    assert_eq!(loaded.tracks[0].source_index, Some(0));
}

#[test]
fn legacy_config_strip_true_without_explicit_opt_in_is_lossless() {
    let cfg: yinhe_editor_core::audio_settings::FileTaskConfig =
        serde_json::from_str(r#"{"midi_export_strip_empty_tracks":true}"#).unwrap();
    assert!(!cfg.effective_midi_export_strip_empty_tracks());
    let explicit: yinhe_editor_core::audio_settings::FileTaskConfig = serde_json::from_str(
        r#"{"midi_export_strip_empty_tracks":true,"midi_export_strip_empty_tracks_explicit":true}"#,
    )
    .unwrap();
    assert!(explicit.effective_midi_export_strip_empty_tracks());
    let default = yinhe_editor_core::audio_settings::FileTaskConfig::default();
    assert!(!default.effective_midi_export_strip_empty_tracks());
}
