use std::sync::Arc;

use yinhe_core::{NoteEvent, ProjectMeta, TrackData, TrackKind, YinModel};

use crate::error::FlpError;
use crate::{
    FlpExportProgress, FlpExportStage, write_to_bytes, write_to_file_with_progress,
    write_zip_to_file_with_progress,
};

#[derive(Clone, Debug)]
enum EvData {
    Value(u32),
    Bytes(Vec<u8>),
}

#[derive(Clone, Debug)]
struct Ev {
    id: u8,
    data: EvData,
}

impl Ev {
    fn bytes(&self) -> &[u8] {
        match &self.data {
            EvData::Bytes(bytes) => bytes,
            EvData::Value(_) => panic!("event 0x{:02x} is not data", self.id),
        }
    }

    fn value(&self) -> u32 {
        match self.data {
            EvData::Value(value) => value,
            EvData::Bytes(_) => panic!("event 0x{:02x} is data", self.id),
        }
    }
}

struct ParsedFlp {
    format: u16,
    channels: u16,
    ppq: u16,
    events: Vec<Ev>,
}

fn read_varint(bytes: &[u8], pos: &mut usize) -> u32 {
    let mut value = 0u32;
    let mut shift = 0u32;
    loop {
        let byte = bytes[*pos];
        *pos += 1;
        value |= u32::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return value;
        }
        shift += 7;
    }
}

fn parse_flp(bytes: &[u8]) -> ParsedFlp {
    assert_eq!(&bytes[0..4], b"FLhd");
    assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 6);
    let format = u16::from_le_bytes(bytes[8..10].try_into().unwrap());
    let channels = u16::from_le_bytes(bytes[10..12].try_into().unwrap());
    let ppq = u16::from_le_bytes(bytes[12..14].try_into().unwrap());
    assert_eq!(&bytes[14..18], b"FLdt");
    let fltd_len = u32::from_le_bytes(bytes[18..22].try_into().unwrap()) as usize;
    assert_eq!(bytes.len(), 22 + fltd_len);
    let stream = &bytes[22..];
    let mut pos = 0usize;
    let mut events = Vec::new();
    while pos < stream.len() {
        let id = stream[pos];
        pos += 1;
        let data = if id < 64 {
            let value = u32::from(stream[pos]);
            pos += 1;
            EvData::Value(value)
        } else if id < 128 {
            let value = u32::from(u16::from_le_bytes(stream[pos..pos + 2].try_into().unwrap()));
            pos += 2;
            EvData::Value(value)
        } else if id < 192 {
            let value = u32::from_le_bytes(stream[pos..pos + 4].try_into().unwrap());
            pos += 4;
            EvData::Value(value)
        } else {
            let len = read_varint(stream, &mut pos) as usize;
            let data = stream[pos..pos + len].to_vec();
            pos += len;
            EvData::Bytes(data)
        };
        events.push(Ev { id, data });
    }
    ParsedFlp {
        format,
        channels,
        ppq,
        events,
    }
}

fn note(start: u32, end: u32, key: u8, velocity: u8) -> NoteEvent {
    NoteEvent {
        id: 0,
        start_tick: start,
        end_tick: end,
        key,
        velocity,
    }
}

fn track(name: &str, port: u8, channel: u8, color: [f32; 4], muted: bool) -> TrackData {
    let mut track = TrackData::new(port, channel);
    track.name = name.to_string();
    track.color = color;
    track.muted = muted;
    track
}

fn model_with_tracks(tracks: Vec<TrackData>, notes: Vec<Vec<NoteEvent>>) -> YinModel {
    let mut master = TrackData::new(0, 0);
    master.kind = TrackKind::Master;
    master.name = "Master".into();
    let mut all_tracks = vec![Arc::new(master)];
    all_tracks.extend(tracks.into_iter().map(Arc::new));
    let mut model = YinModel {
        tracks: all_tracks,
        meta: ProjectMeta {
            ppq: 480,
            default_bpm: 120.0,
            default_time_sig: (4, 2),
            ..ProjectMeta::default()
        },
        ..YinModel::default()
    };
    let mut per_track = vec![Vec::new()];
    per_track.extend(notes);
    model.load_track_notes(per_track);
    model
}

#[test]
fn exports_tracks_channels_playlist_and_notes() {
    let tracks = vec![
        track("钢琴", 0, 0, [1.0, 0.25, 0.0, 1.0], false),
        track("Bass", 0, 0, [0.0, 0.5, 1.0, 1.0], true),
        track("", 0, 1, [0.5, 0.5, 0.5, 1.0], false),
    ];
    let piano = vec![
        note(480, 720, 64, 90),
        // Three identical black-MIDI notes must survive (no dedup).
        note(0, 120, 60, 100),
        note(0, 120, 60, 100),
        note(0, 120, 60, 100),
        // Velocity 0 and zero gate are data, not playback filters.
        note(240, 240, 62, 0),
        note(240, 242, 200, 127),
    ];
    let bass = vec![note(240, 960, 36, 1)];
    let extra = vec![note(480, 600, 48, 80)];
    let model = model_with_tracks(tracks, vec![piano.clone(), bass, extra]);

    let bytes = write_to_bytes(&model).expect("export");
    let parsed = parse_flp(&bytes);
    assert_eq!(parsed.format, 0);
    assert_eq!(parsed.channels, 2);
    assert_eq!(parsed.ppq, 480);

    let version = parsed
        .events
        .iter()
        .find(|event| event.id == 199)
        .expect("version")
        .bytes();
    assert_eq!(version, b"12.3.0.33\0");
    let tempo = parsed
        .events
        .iter()
        .find(|event| event.id == 156)
        .expect("tempo")
        .value();
    assert_eq!(tempo, 120_000);

    let channel_names: Vec<String> = parsed
        .events
        .iter()
        .filter(|event| event.id == 203)
        .map(|event| decode_utf16(event.bytes()))
        .collect();
    assert_eq!(channel_names, vec!["Port A · Ch 1", "Port A · Ch 2"]);

    let note_payloads: Vec<Vec<u8>> = parsed
        .events
        .iter()
        .filter(|event| event.id == 224)
        .map(|event| event.bytes().to_vec())
        .collect();
    assert_eq!(note_payloads.len(), 3);
    assert!(note_payloads.iter().all(|payload| payload.len() % 24 == 0));
    let piano_notes = parse_notes(&note_payloads[0]);
    assert_eq!(piano_notes.len(), piano.len());
    assert_eq!(piano_notes[0].key, 60);
    assert_eq!(piano_notes[0].velocity, 100);
    assert_eq!(piano_notes[3].key, 62);
    assert_eq!(piano_notes[3].velocity, 0);
    assert_eq!(piano_notes[3].length, 0);
    assert_eq!(piano_notes[4].key, 200);
    assert_eq!(piano_notes[4].length, 2);
    assert_eq!(piano_notes[0].rack_channel, 0);
    assert_eq!(piano_notes[0].flags, 0x4000);
    assert_eq!(piano_notes[0].fine_pitch, 120);
    assert_eq!(piano_notes[0].release, 64);
    assert_eq!(piano_notes[0].pan, 64);
    assert_eq!(piano_notes[0].mod_x, 128);
    assert_eq!(piano_notes[0].mod_y, 128);
    assert_eq!(piano_notes[0].color, 0);
    let bass_notes = parse_notes(&note_payloads[1]);
    assert_eq!(bass_notes[0].rack_channel, 0);
    assert_eq!(bass_notes[0].velocity, 1);
    let extra_notes = parse_notes(&note_payloads[2]);
    assert_eq!(extra_notes[0].rack_channel, 1);
    assert_eq!(extra_notes[0].color, 1);

    let playlist = parsed
        .events
        .iter()
        .find(|event| event.id == 233)
        .expect("playlist")
        .bytes();
    assert_eq!(playlist.len(), 3 * 32);
    assert_eq!(
        u16::from_le_bytes(playlist[6..8].try_into().unwrap()),
        20481
    );
    assert_eq!(
        u16::from_le_bytes(playlist[12..14].try_into().unwrap()),
        198
    );
    assert_eq!(
        u16::from_le_bytes(playlist[18..20].try_into().unwrap()),
        0x0040
    );
    assert_eq!(
        u16::from_le_bytes(playlist[32 + 18..32 + 20].try_into().unwrap()),
        0x2040,
        "muted clip flag"
    );
    assert_eq!(
        u16::from_le_bytes(playlist[32 + 12..32 + 14].try_into().unwrap()),
        197
    );
    assert_eq!(
        u16::from_le_bytes(playlist[64 + 12..64 + 14].try_into().unwrap()),
        196
    );
    assert_eq!(
        u32::from_le_bytes(playlist[28..32].try_into().unwrap()),
        960
    );

    let track_data: Vec<&Ev> = parsed
        .events
        .iter()
        .filter(|event| event.id == 238)
        .collect();
    assert_eq!(track_data.len(), 199);
    assert_eq!(track_data[0].bytes()[0..4], 1u32.to_le_bytes());
    let track_names: Vec<String> = parsed
        .events
        .iter()
        .filter(|event| event.id == 239)
        .map(|event| decode_utf16(event.bytes()))
        .collect();
    assert_eq!(track_names, vec!["钢琴", "Bass"]);

    // Pattern names and colors are emitted once after channel blocks.
    let pattern_names: Vec<String> = parsed
        .events
        .iter()
        .filter(|event| event.id == 193)
        .map(|event| decode_utf16(event.bytes()))
        .collect();
    assert_eq!(pattern_names, vec!["钢琴", "Bass"]);
    assert_eq!(
        parsed.events.iter().filter(|event| event.id == 150).count(),
        3
    );
}

struct ParsedNote {
    key: u16,
    length: u32,
    velocity: u8,
    rack_channel: u16,
    flags: u16,
    fine_pitch: u8,
    release: u8,
    color: u8,
    pan: u8,
    mod_x: u8,
    mod_y: u8,
}

fn decode_utf16(bytes: &[u8]) -> String {
    let (units, _) = bytes.as_chunks::<2>();
    String::from_utf16_lossy(
        &units
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .take_while(|unit| *unit != 0)
            .collect::<Vec<_>>(),
    )
}

fn parse_notes(payload: &[u8]) -> Vec<ParsedNote> {
    payload
        .as_chunks::<24>()
        .0
        .iter()
        .map(|r| ParsedNote {
            flags: u16::from_le_bytes([r[4], r[5]]),
            rack_channel: u16::from_le_bytes([r[6], r[7]]),
            length: u32::from_le_bytes(r[8..12].try_into().unwrap()),
            key: u16::from_le_bytes([r[12], r[13]]),
            fine_pitch: r[16],
            release: r[18],
            color: r[19],
            pan: r[20],
            velocity: r[21],
            mod_x: r[22],
            mod_y: r[23],
        })
        .collect()
}

#[test]
fn stacks_more_than_199_tracks_on_playlist_lanes() {
    let mut tracks = Vec::new();
    let mut notes = Vec::new();
    for i in 0..201usize {
        tracks.push(track(
            &format!("T{i}"),
            (i / 16) as u8,
            (i % 16) as u8,
            [0.5, 0.5, 0.5, 1.0],
            false,
        ));
        notes.push(vec![note(0, 100 + i as u32, 60, 100)]);
    }
    let model = model_with_tracks(tracks, notes);
    let bytes = write_to_bytes(&model).expect("export");
    let parsed = parse_flp(&bytes);
    assert_eq!(parsed.channels, 201);
    assert_eq!(
        parsed.events.iter().filter(|event| event.id == 224).count(),
        201
    );
    let playlist = parsed
        .events
        .iter()
        .find(|event| event.id == 233)
        .expect("playlist")
        .bytes();
    assert_eq!(playlist.len(), 201 * 32);
    let tracks_on_lane: Vec<u16> = playlist
        .as_chunks::<32>()
        .0
        .iter()
        .map(|record| u16::from_le_bytes(record[12..14].try_into().unwrap()))
        .collect();
    assert_eq!(tracks_on_lane[0], 198);
    assert_eq!(tracks_on_lane[198], 0);
    assert_eq!(tracks_on_lane[199], 198);
    assert_eq!(tracks_on_lane[200], 197);
    assert_eq!(
        parsed.events.iter().filter(|event| event.id == 239).count(),
        197,
        "lanes 0 and 1 hold two tracks and must not take a single track name"
    );
}

#[test]
fn rejects_empty_project() {
    let model = model_with_tracks(Vec::new(), Vec::new());
    assert!(matches!(write_to_bytes(&model), Err(FlpError::Empty)));
}

#[test]
fn rejects_more_than_999_patterns() {
    let mut tracks = Vec::with_capacity(1000);
    let mut notes = Vec::with_capacity(1000);
    for i in 0..1000usize {
        tracks.push(track(&format!("T{i}"), 0, 0, [0.5; 4], false));
        notes.push(vec![note(0, 1, (i % 128) as u8, 100)]);
    }
    let model = model_with_tracks(tracks, notes);
    assert!(matches!(
        write_to_bytes(&model),
        Err(FlpError::TooManyPatterns { actual: 1000 })
    ));
}

#[test]
fn rejects_pattern_over_signed_32bit_event_limit() {
    let model = model_with_tracks(vec![track("Huge", 0, 0, [0.5; 4], false)], vec![Vec::new()]);
    let error = crate::plan::ExportPlan::build(
        &model,
        &[0, crate::plan::MAX_PATTERN_NOTES + 1],
        u64::from(u32::MAX),
        u32::MAX,
    )
    .err()
    .expect("must reject");
    assert!(matches!(error, FlpError::PatternTooLarge { .. }));
}

#[test]
fn rejects_invalid_ppq_and_tempo() {
    let mut model = model_with_tracks(
        vec![track("A", 0, 0, [0.5; 4], false)],
        vec![vec![note(0, 1, 60, 100)]],
    );
    model.meta.ppq = 70_000;
    assert!(matches!(
        write_to_bytes(&model),
        Err(FlpError::InvalidPpq(70_000))
    ));
    model.meta.ppq = 480;
    model.meta.default_bpm = 0.0;
    assert!(matches!(
        write_to_bytes(&model),
        Err(FlpError::InvalidTempo(_))
    ));
}

#[test]
fn writes_file_and_zip_with_progress() {
    let model = model_with_tracks(
        vec![track("Piano", 0, 0, [0.2, 0.4, 0.8, 1.0], false)],
        vec![vec![note(0, 480, 60, 100), note(480, 960, 64, 90)]],
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let flp_path = dir.path().join("song.flp");
    let mut fractions = Vec::new();
    let stats = write_to_file_with_progress(&model, &flp_path, |p| {
        fractions.push(p.fraction());
        assert!(matches!(
            p.stage,
            FlpExportStage::Indexing
                | FlpExportStage::Sorting
                | FlpExportStage::Writing
                | FlpExportStage::Compressing
        ));
    })
    .expect("file export");
    assert_eq!(stats.notes, 2);
    assert_eq!(stats.patterns, 1);
    assert_eq!(stats.channels, 1);
    assert_eq!(stats.playlist_tracks, 1);
    assert_eq!(stats.bytes, std::fs::metadata(&flp_path).unwrap().len());
    assert!(fractions.windows(2).all(|pair| pair[0] <= pair[1]));
    assert_eq!(fractions.last().copied(), Some(1.0));

    let zip_path = dir.path().join("song.zip");
    let mut zip_fractions = Vec::new();
    let zip_stats = write_zip_to_file_with_progress(&model, &zip_path, |p: FlpExportProgress| {
        zip_fractions.push(p.fraction());
    })
    .expect("zip export");
    assert_eq!(zip_stats.notes, 2);
    assert!(zip_fractions.windows(2).all(|pair| pair[0] <= pair[1]));
    assert_eq!(zip_fractions.last().copied(), Some(1.0));
    let zip_bytes = std::fs::read(&zip_path).expect("read zip");
    assert_eq!(&zip_bytes[0..2], b"PK");
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes)).expect("zip archive");
    assert_eq!(archive.len(), 1);
    let mut entry = archive.by_index(0).expect("entry");
    assert_eq!(entry.name().unwrap(), "song.flp");
    let mut inner = Vec::new();
    std::io::Read::read_to_end(&mut entry, &mut inner).expect("read entry");
    let parsed = parse_flp(&inner);
    assert_eq!(parsed.ppq, 480);
    assert_eq!(
        parsed.events.iter().filter(|event| event.id == 224).count(),
        1
    );
}

/// 区域生成音符与普通音符一起进入 FLP 导出，不被当成空工程或漏掉。
#[test]
fn exports_region_generated_notes() {
    use yinhe_types::{MirinaeRegion, Region, RegionId};

    let mut model = model_with_tracks(
        vec![track("Region", 0, 0, [1.0, 0.25, 0.0, 1.0], false)],
        vec![vec![note(240, 300, 60, 100)]],
    );
    model.rebuild();
    let geometry = Region::swept_line((0.0, 62.0), (480.0, 64.0), 120.0);
    assert_eq!(geometry.note_slots(480).len(), 3);
    assert!(model.insert_region(MirinaeRegion::new(RegionId(1), 1, geometry, 90)));
    model.bump_region_revision();
    model.rebuild_region_views();
    assert_eq!(model.view_note_count(), 4);

    let bytes = write_to_bytes(&model).expect("export");
    let parsed = parse_flp(&bytes);
    let total_notes: usize = parsed
        .events
        .iter()
        .filter(|event| event.id == 224)
        .map(|event| event.bytes().len() / 24)
        .sum();
    assert_eq!(total_notes, 4, "1 普通 + 3 区域音符都应写入 FLP");
}
