//! R1：空轨、纯名称、纯 Meta、纯 CC/PC/SysEx 轨的导入/导出保真与源轨布局。

use midly::{MetaMessage, TrackEventKind};
use yinhe_midi::{MidiExportOptions, parse_bytes, write_to_bytes};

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

fn fixture_smf() -> Vec<u8> {
    let name = |s: &str| meta(0x03, s.as_bytes());
    let t0 = track_body(
        &[
            (0, name("Global")),
            (0, meta(0x51, &[0x07, 0xA1, 0x20])),
            (0, meta(0x58, &[4, 2, 24, 8])),
            (0, meta(0x59, &[0, 0])),
            (0, meta(0x06, b"Mark")),
        ],
        480,
    );
    let t1 = track_body(&[], 960);
    let t2 = track_body(&[(0, name("NameOnly"))], 240);
    let t3 = track_body(&[(0, name("Lyrics")), (0, meta(0x05, b"la"))], 480);
    let t4 = track_body(
        &[
            (0, name("CCOnly")),
            (0, meta(0x21, &[1])),
            (10, vec![0xB2, 7, 100]),
        ],
        100,
    );
    let t5 = track_body(
        &[
            (0, name("SysExOnly")),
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

#[derive(Debug, PartialEq, Eq)]
struct TrackFacts {
    name: String,
    port: Option<u8>,
    end_tick: u32,
    cc7: Vec<(u32, u8, u8)>,
    pc: Vec<(u32, u8)>,
    sysex: Vec<(u32, u8, Vec<u8>)>,
    lyrics: Vec<String>,
    note_ons: Vec<(u32, u8)>,
}

fn inspect_smf(bytes: &[u8]) -> Vec<TrackFacts> {
    let smf = midly::Smf::parse(bytes).expect("valid smf");
    smf.tracks
        .iter()
        .map(|events| {
            let mut facts = TrackFacts {
                name: String::new(),
                port: None,
                end_tick: 0,
                cc7: Vec::new(),
                pc: Vec::new(),
                sysex: Vec::new(),
                lyrics: Vec::new(),
                note_ons: Vec::new(),
            };
            let mut tick = 0u32;
            for ev in events {
                tick += ev.delta.as_int();
                match ev.kind {
                    TrackEventKind::Meta(MetaMessage::TrackName(n)) => {
                        facts.name = String::from_utf8_lossy(n).into_owned();
                    }
                    TrackEventKind::Meta(MetaMessage::MidiPort(p)) => {
                        facts.port = Some(p.as_int());
                    }
                    TrackEventKind::Meta(MetaMessage::Lyric(l)) => {
                        facts.lyrics.push(String::from_utf8_lossy(l).into_owned());
                    }
                    TrackEventKind::Meta(MetaMessage::EndOfTrack) => facts.end_tick = tick,
                    TrackEventKind::Midi { channel, message } => match message {
                        midly::MidiMessage::Controller { controller, value }
                            if controller.as_int() == 7 =>
                        {
                            facts.cc7.push((tick, channel.as_int(), value.as_int()));
                        }
                        midly::MidiMessage::ProgramChange { program } => {
                            facts.pc.push((tick, program.as_int()));
                        }
                        midly::MidiMessage::NoteOn { key, vel } if vel.as_int() > 0 => {
                            facts.note_ons.push((tick, key.as_int()));
                        }
                        _ => {}
                    },
                    TrackEventKind::SysEx(data) => {
                        facts.sysex.push((tick, 0xF0, data.to_vec()));
                    }
                    TrackEventKind::Escape(data) => {
                        facts.sysex.push((tick, 0xF7, data.to_vec()));
                    }
                    _ => {}
                }
            }
            facts
        })
        .collect()
}

#[test]
fn all_source_tracks_survive_three_smf_rounds_with_identity_and_metadata() {
    let source = fixture_smf();
    let expected = inspect_smf(&source);
    assert_eq!(expected.len(), 8);

    let mut bytes = source;
    for round in 0..3 {
        let model = parse_bytes(&bytes).expect("parse");
        bytes = write_to_bytes(&model).expect("write");
        let got = inspect_smf(&bytes);
        assert_eq!(got.len(), expected.len(), "round {round}: track count");
        for (i, (g, e)) in got.iter().zip(expected.iter()).enumerate() {
            assert_eq!(g.name, e.name, "round {round} track {i} name");
            assert_eq!(g.port, e.port, "round {round} track {i} port");
            assert_eq!(g.end_tick, e.end_tick, "round {round} track {i} EOT");
            assert_eq!(g.cc7, e.cc7, "round {round} track {i} CC7");
            assert_eq!(g.pc, e.pc, "round {round} track {i} PC");
            assert_eq!(g.sysex, e.sysex, "round {round} track {i} SysEx");
            assert_eq!(g.lyrics, e.lyrics, "round {round} track {i} lyrics");
            assert_eq!(g.note_ons, e.note_ons, "round {round} track {i} notes");
        }
    }
}

#[test]
fn default_midi_export_options_keep_empty_tracks() {
    assert!(!MidiExportOptions::default().strip_empty_tracks);
}

#[test]
fn source_track0_with_channel_events_keeps_layout_and_global_events() {
    let name = |s: &str| meta(0x03, s.as_bytes());
    let t0 = track_body(
        &[
            (0, name("ContentConductor")),
            (0, meta(0x51, &[0x07, 0xA1, 0x20])),
            (0, meta(0x58, &[4, 2, 24, 8])),
            (0, vec![0xB0, 7, 100]),
            (0, vec![0xC0, 5]),
            (0, vec![0x90, 60, 100]),
            (20, vec![0x80, 60, 0]),
        ],
        50,
    );
    let t1 = track_body(&[], 100);
    let t2 = track_body(&[(0, name("Last"))], 30);
    let source = make_smf(&[t0, t1, t2]);
    let expected = inspect_smf(&source);
    assert_eq!(expected.len(), 3);

    let mut bytes = source;
    for _ in 0..3 {
        let model = parse_bytes(&bytes).expect("parse");
        assert_eq!(model.conductor.tempo.events.len(), 1);
        assert_eq!(model.conductor.time_sig.len(), 1);
        bytes = write_to_bytes(&model).expect("write");
        let got = inspect_smf(&bytes);
        assert_eq!(got.len(), 3, "全局事件并入源轨 0，不额外增加指挥轨");
        for (i, (g, e)) in got.iter().zip(expected.iter()).enumerate() {
            assert_eq!(g.name, e.name, "track {i} name");
            assert_eq!(g.end_tick, e.end_tick, "track {i} EOT");
            assert_eq!(g.cc7, e.cc7, "track {i} CC7");
            assert_eq!(g.pc, e.pc, "track {i} PC");
            assert_eq!(g.note_ons, e.note_ons, "track {i} notes");
        }
        let smf = midly::Smf::parse(&bytes).unwrap();
        let tempo_count = smf
            .tracks
            .iter()
            .flat_map(|t| t.iter())
            .filter(|ev| matches!(ev.kind, TrackEventKind::Meta(MetaMessage::Tempo(_))))
            .count();
        assert_eq!(tempo_count, 1, "tempo 只写一次，不能指挥轨与源轨重复");
    }
}
