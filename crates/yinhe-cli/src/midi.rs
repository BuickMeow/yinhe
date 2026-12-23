//! B 工单：MIDI 导入/导出与语义往返校验。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};
use yinhe_core::{
    OrCommand, OrGrouping, OrInput, OrMode, OrOptions, OrPriority, TrackAudioTarget, TrackKind,
    YinModel,
};
use yinhe_types::{AutomationTarget, PcEvent};

use crate::args::{OptionDef, ParsedArgs, parse_u64_str};
use crate::error::{CliError, CliResult};
use crate::midi_scan;
use crate::source::{LoadedProject, build_save_files};
use crate::util;

fn temp_beside(output: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = output
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "out".to_string());
    parent.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

pub fn run_import_midi(tokens: &[String]) -> CliResult<Value> {
    let schema = [
        OptionDef::value("output", &["-o"]),
        OptionDef::value("encoding", &[]),
        OptionDef::value("channel-mode", &[]),
        OptionDef::flag("merge-tracks", &[]),
        OptionDef::flag("help", &["-h"]),
    ];
    let args = ParsedArgs::parse(tokens, &schema)?;
    if args.flag("help") {
        return Ok(
            json!({ "usage": "yinhe-cli import-midi <song.mid> -o <song.yin> [--encoding utf8] [--channel-mode keep|allocate-free] [--merge-tracks]" }),
        );
    }
    args.expect_positional_count(1)?;
    let input = Path::new(args.require_positional(0, "input.mid")?);
    let output_str = args
        .get("output")
        .ok_or_else(|| CliError::argument("import-midi 需要 -o <output.yin>"))?;
    let output = Path::new(output_str);
    let encoding = match args.get("encoding") {
        Some(v) => util::parse_encoding(v)?,
        None => yinhe_midi::MidiImportEncoding::Utf8,
    };
    let channel_mode = args.get("channel-mode").unwrap_or("keep");
    if !matches!(channel_mode, "keep" | "allocate-free") {
        return Err(CliError::argument(format!(
            "--channel-mode 只支持 keep 或 allocate-free: {channel_mode}"
        )));
    }
    util::ensure_new_output(output, Some(input))?;
    if !input.exists() {
        return Err(CliError::read(format!(
            "输入文件不存在: {}",
            input.display()
        )));
    }
    let ext = input
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !matches!(ext.as_str(), "mid" | "midi") {
        return Err(CliError::unsupported_format(format!(
            "import-midi 仅支持 .mid/.midi 输入: {}",
            input.display()
        )));
    }
    let start = std::time::Instant::now();
    let raw_stats = midi_scan::scan_smf_path(input)?;
    let mut model = yinhe_midi::parse_file_with_encoding(input, encoding, |_| {})
        .map_err(crate::source::map_midi_load_error)?;
    let merge_enabled = args.flag("merge-tracks");
    let merge_report = if merge_enabled {
        Some(crate::track_merge::merge_tracks_by_port_channel(&mut model).to_json())
    } else {
        None
    };
    if channel_mode == "allocate-free" {
        allocate_free_channels(&mut model);
    }
    let load_ms = start.elapsed().as_secs_f64() * 1000.0;
    let (project, mapping) =
        build_save_files(&model, &yinhe_yin::ProjectSoundFonts::default(), None);
    yinhe_yin::save_yin_with_files(&model, output, &project, &mapping, None)
        .map_err(|e| CliError::read(format!("保存工程失败: {e}")))?;
    let output_bytes = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);
    let mut warnings = Vec::new();
    if raw_stats.unpaired_note_on > 0 {
        warnings.push(format!(
            "原始 SMF 有 {} 个未配对的正力度 NoteOn，解析时被丢弃",
            raw_stats.unpaired_note_on
        ));
    }
    if raw_stats.sysex_events > 0 || raw_stats.aftertouch_events > 0 {
        warnings.push("原始 SMF 含 SysEx/Aftertouch 事件，当前工程模型不保存这些事件".to_string());
    }
    let tracks: Vec<Value> = model
        .tracks
        .iter()
        .enumerate()
        .map(|(i, t)| {
            json!({
                "index": i,
                "uuid": t.uuid,
                "name": t.name,
                "kind": util::track_kind_str(t.kind),
                "port": t.port,
                "channel": t.channel,
                "global_channel": t.global_channel(),
                "notes": model.track_note_count.get(i).copied().unwrap_or(0),
                "automation_lanes": t.automation_lanes.len(),
                "program_changes": t.program_change.len(),
            })
        })
        .collect();
    Ok(json!({
        "input": {
            "path": input.display().to_string(),
            "bytes": std::fs::metadata(input).map(|m| m.len()).unwrap_or(0),
            "format": "midi",
            "encoding": util::encoding_name(encoding),
        },
        "output": {
            "path": output.display().to_string(),
            "bytes": output_bytes,
            "format": "yin",
            "version": yinhe_yin::VERSION,
        },
        "options": {
            "encoding": {
                "value": util::encoding_name(encoding),
                "default": "utf8",
                "description": "SMF 文本事件（轨道名/标记/歌词）解码编码",
            },
            "channel_mode": {
                "value": channel_mode,
                "default": "keep",
                "values": ["keep", "allocate-free"],
                "description": "keep 保留源端口/通道；allocate-free 为每条导入轨分配唯一全局通道（0..255）",
            },
            "track_merge": {
                "value": if merge_enabled { "same-port-channel" } else { "none" },
                "default": "none",
                "option": "--merge-tracks",
                "description": "默认每轨独立；--merge-tracks 将同 port/channel 的 MIDI 轨合并到首轨并合并音符/自动化/PC/歌词/和弦",
            },
            "mute": {
                "value": "cleared",
                "default": "cleared",
                "description": "导入的轨道 muted 默认 false",
            },
            "port_routing": {
                "value": "preserve_source",
                "default": "preserve_source",
                "description": "SMF MIDI Port meta 写入 port（0 起），通道写入 channel（0 起）",
            },
        },
        "track_merge_report": merge_report,
        "stats": {
            "ppq": model.meta.ppq,
            "tracks": model.tracks.len(),
            "notes": model.note_count,
            "raw_smf_positive_note_on": raw_stats.positive_note_on,
            "raw_smf_zero_velocity_note_on": raw_stats.zero_velocity_note_on,
            "tempo_events": model.conductor.tempo.events.len(),
            "time_sig_events": model.conductor.time_sig.len(),
            "program_changes": model.tracks.iter().map(|t| t.program_change.len()).sum::<usize>(),
            "control_events": model.tracks.iter().map(|t| t.automation_lanes.iter().map(|l| l.events.len()).sum::<usize>()).sum::<usize>(),
            "elapsed_ms": load_ms,
        },
        "raw_smf": raw_stats.to_json(),
        "tracks": tracks,
        "skipped_or_approximated": {
            "unpaired_positive_note_on": raw_stats.unpaired_note_on,
            "unmatched_note_off_or_zero_velocity": raw_stats.unmatched_note_off,
            "sysex_events": raw_stats.sysex_events,
            "aftertouch_events": raw_stats.aftertouch_events,
            "zero_velocity_note_on_policy": "视为 NoteOff（SMF 语义）",
            "same_pitch_overlap_pairing": {
                "policy": "LIFO：同端口/通道/音高的 NoteOff 或零力度 NoteOn 关闭最近一次未结束的 NoteOn",
                "overlap_note_on_events": raw_stats.overlapping_same_key_note_on,
                "overlap_pairs": raw_stats.overlapping_same_key_pairs,
                "notes": "不与工程内已有音符自动去重；同音叠加按事件流保留",
            },
            "other_non_note_events": "Tempo/拍号/调号/标记/歌词/CC/弯音/Program Change/RPN/NRPN 导入；SysEx/Aftertouch 忽略",
        },
        "project_resources": crate::source::project_preservation_report(&model, &yinhe_yin::ProjectSoundFonts::default()),
        "warnings": warnings,
    }))
}

fn allocate_free_channels(model: &mut YinModel) {
    let mut used: Vec<u8> = Vec::new();
    for track in &mut model.tracks {
        let track = std::sync::Arc::make_mut(track);
        if track.kind != TrackKind::Midi {
            continue;
        }
        let Some(ch) = (0..=255u16).map(|c| c as u8).find(|c| !used.contains(c)) else {
            break;
        };
        used.push(ch);
        track.port = ch >> 4;
        track.channel = ch & 0x0F;
    }
}

pub fn run_export_midi(tokens: &[String]) -> CliResult<Value> {
    let schema = [
        OptionDef::value("output", &["-o"]),
        OptionDef::value("encoding", &[]),
        OptionDef::value("rpn-mode", &[]),
        OptionDef::flag("curve-interpolate", &[]),
        OptionDef::value("curve-density", &[]),
        OptionDef::flag("keep-empty-tracks", &[]),
        OptionDef::flag("dedup-overlaps", &[]),
        OptionDef::flag("midi-only-automation", &[]),
        OptionDef::flag("skip-muted", &[]),
        OptionDef::flag("merge-tracks", &[]),
        OptionDef::flag("no-verify", &[]),
        OptionDef::flag("help", &["-h"]),
    ];
    let args = ParsedArgs::parse(tokens, &schema)?;
    if args.flag("help") {
        return Ok(
            json!({ "usage": "yinhe-cli export-midi <song.yin|song.mid> -o <out.mid> [--encoding utf8] [--rpn-mode compact|full] [--curve-interpolate] [--curve-density 1] [--keep-empty-tracks] [--dedup-overlaps] [--midi-only-automation] [--skip-muted] [--merge-tracks] [--no-verify]" }),
        );
    }
    args.expect_positional_count(1)?;
    let input = Path::new(args.require_positional(0, "input")?);
    let output_str = args
        .get("output")
        .ok_or_else(|| CliError::argument("export-midi 需要 -o <output.mid>"))?;
    let output = Path::new(output_str);
    let encoding = match args.get("encoding") {
        Some(v) => util::parse_encoding(v)?,
        None => yinhe_midi::MidiImportEncoding::Utf8,
    };
    let rpn_mode = args.get("rpn-mode").unwrap_or("compact");
    if !matches!(rpn_mode, "full" | "compact") {
        return Err(CliError::argument(format!(
            "--rpn-mode 只支持 full 或 compact: {rpn_mode}"
        )));
    }
    let curve_density = match args.get("curve-density") {
        Some(v) => {
            let n = parse_u64_str("curve-density", v)?;
            if n == 0 {
                return Err(CliError::argument("--curve-density 必须大于 0"));
            }
            n.min(u64::from(u32::MAX)) as u32
        }
        None => 1,
    };
    util::ensure_new_output(output, Some(input))?;
    let loaded = LoadedProject::load(input, encoding)?;
    let mut model_owned = loaded.model.clone();
    let skip_muted = args.flag("skip-muted");
    if skip_muted {
        filter_tracks_for_export(&mut model_owned, skip_muted);
    }
    let merge_enabled = args.flag("merge-tracks");
    let merge_report = if merge_enabled {
        Some(crate::track_merge::merge_tracks_by_port_channel(&mut model_owned).to_json())
    } else {
        None
    };
    let model = &model_owned;
    let opts = yinhe_midi::MidiExportOptions {
        encoding,
        rpn_full: rpn_mode == "full",
        curve_interpolate: args.flag("curve-interpolate"),
        curve_density,
        strip_empty_tracks: !args.flag("keep-empty-tracks"),
        dedup_overlaps: args.flag("dedup-overlaps"),
        midi_only_automation: args.flag("midi-only-automation"),
    };
    let tmp = temp_beside(output);
    let start = std::time::Instant::now();
    let write_result = yinhe_midi::write_to_file_with_progress(model, &tmp, &opts, |_| {});
    if let Err(e) = write_result {
        let _ = std::fs::remove_file(&tmp);
        return Err(CliError::read(format!("导出 MIDI 失败: {e}")));
    }
    if let Err(e) = std::fs::rename(&tmp, output) {
        let _ = std::fs::remove_file(&tmp);
        return Err(CliError::read(format!("发布 MIDI 输出失败: {e}")));
    }
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    let output_bytes = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);

    let verify = if args.flag("no-verify") {
        json!({ "performed": false, "reason": "--no-verify" })
    } else {
        verify_roundtrip(
            model,
            output,
            encoding,
            rpn_mode == "full",
            args.flag("dedup-overlaps"),
        )
    };

    let mut skipped = Vec::new();
    let audio_sources = model.audio_sources.len();
    let mut audio_clips = 0usize;
    let mut audio_tracks = Vec::new();
    let mut folder_tracks = Vec::new();
    let mut unsupported_lanes = Vec::new();
    let mut clips_metadata = 0usize;
    for t in &model.tracks {
        if t.kind == TrackKind::Audio {
            audio_tracks
                .push(json!({ "uuid": t.uuid, "name": t.name, "clips": t.audio_clips.len() }));
        }
        if t.kind == TrackKind::Folder {
            folder_tracks.push(json!({ "uuid": t.uuid, "name": t.name }));
        }
        audio_clips += t.audio_clips.len();
        clips_metadata += t.clips.len();
        for lane in &t.automation_lanes {
            if !lane.target.is_midi_native()
                || matches!(
                    lane.target,
                    AutomationTarget::Param { .. }
                        | AutomationTarget::MixerGain { .. }
                        | AutomationTarget::MixerPan { .. }
                        | AutomationTarget::MixerSend { .. }
                        | AutomationTarget::InsertParam { .. }
                )
            {
                unsupported_lanes.push(json!({
                    "track": t.uuid,
                    "target": format!("{:?}", lane.target),
                    "events": lane.events.len(),
                }));
            }
        }
    }
    if audio_sources > 0 || audio_clips > 0 {
        skipped.push(json!({
            "kind": "audio",
            "audio_sources": audio_sources,
            "audio_clips": audio_clips,
            "tracks": audio_tracks,
            "reason": "SMF 不能表达内嵌音频素材/音频片段",
        }));
    }
    if !folder_tracks.is_empty() {
        skipped.push(json!({
            "kind": "folder_tracks",
            "tracks": folder_tracks,
            "reason": "Folder 轨是工程组织结构，SMF 不导出",
        }));
    }
    if !unsupported_lanes.is_empty() {
        skipped.push(json!({
            "kind": "non_midi_automation",
            "lanes": unsupported_lanes,
            "reason": "混音/插件参数自动化无法由 SMF 表达",
        }));
    }
    if loaded.mixer.is_some() || model.synth_params.iter().any(|p| !p.is_default()) {
        skipped.push(json!({
            "kind": "mixer_synth_settings",
            "mixer_params": loaded.mixer.is_some(),
            "synth_param_overrides": model.synth_params.iter().filter(|p| !p.is_default()).count(),
            "reason": "混音台参数、insert 效果器/插件状态与内置音源调音不在 SMF 中",
        }));
    }
    let tracks_with_rack: Vec<Value> = model
        .tracks
        .iter()
        .filter(|t| {
            matches!(
                t.effective_audio_target(),
                Some(TrackAudioTarget::OwnLc { rack: Some(_), .. })
            )
        })
        .map(|t| json!({"uuid": t.uuid, "name": t.name, "lc": t.lc}))
        .collect();
    if !tracks_with_rack.is_empty() {
        skipped.push(json!({
            "kind": "instrument_racks_or_plugins",
            "tracks": tracks_with_rack,
            "reason": "SMF 不能表达 Rack/CLAP/VST3 乐器或效果器实例及其参数",
        }));
    }
    if clips_metadata > 0 {
        skipped.push(json!({
            "kind": "clip_metadata",
            "clips": clips_metadata,
            "reason": "MIDI Clip 命名时间区间是工程元数据，SMF 不表达；音符内容照常导出",
        }));
    }
    let default_instruments: Vec<Value> = model
        .channel_instruments
        .iter()
        .enumerate()
        .filter_map(|(ch, inst)| {
            inst.map(|i| {
                json!({
                    "global_channel": ch,
                    "program": i.program,
                    "bank_msb": i.bank_msb,
                    "bank_lsb": i.bank_lsb,
                    "is_drum": i.is_drum,
                })
            })
        })
        .collect();
    if !default_instruments.is_empty() {
        skipped.push(json!({
            "kind": "channel_default_instruments",
            "instruments": default_instruments,
            "reason": "通道级默认乐器（无显式 Program Change 事件）不是 SMF 事件，导出不写成 PC",
        }));
    }
    let overlap_stats = count_same_key_overlaps(model);
    let warnings = loaded.warnings.clone();
    Ok(json!({
        "input": {
            "path": input.display().to_string(),
            "format": loaded.format.as_str(),
            "bytes": loaded.bytes_len,
        },
        "output": {
            "path": output.display().to_string(),
            "format": "midi",
            "bytes": output_bytes,
            "elapsed_ms": elapsed_ms,
        },
        "options": {
            "encoding": { "value": util::encoding_name(encoding), "default": "utf8" },
            "rpn_full": { "value": opts.rpn_full, "default": false, "description": "compact（默认）在 LSB=0 时省略 CC38，减少与原始 MIDI 的 CC 计数差异；full 始终发送 CC101/100+CC6+CC38" },
            "curve_interpolate": { "value": opts.curve_interpolate, "default": false, "description": "Linear/Curve 自动化段是否插值补事件" },
            "curve_density": { "value": opts.curve_density, "default": 1, "unit": "tick" },
            "strip_empty_tracks": { "value": opts.strip_empty_tracks, "default": true, "description": "--keep-empty-tracks 可关闭" },
            "dedup_overlaps": { "value": opts.dedup_overlaps, "default": false, "description": "默认保留同音重叠；开启后移除同轨同 key 被完全覆盖的音符" },
            "midi_only_automation": { "value": opts.midi_only_automation, "default": false },
            "skip_muted": { "value": skip_muted, "default": false },
            "ports": { "value": "preserve_source_route", "default": "preserve_source_route", "description": "AP 轨保留源 port/channel；OwnLc 独立轨按桌面导出规则分配 Port A 空闲通道" },
            "track_merge": { "value": if merge_enabled { "same-port-channel" } else { "none" }, "default": "none", "option": "--merge-tracks", "description": "默认每轨写一个 SMF MTrk；--merge-tracks 先按 port/channel 合并 MIDI 轨再导出" },
            "note_off_encoding": "NoteOn velocity 0（SMF 允许，与 NoteOff 等义）",
            "same_tick_off_retrigger_order": "同一 tick 先 NoteOff 旧音再 NoteOn 新音；解析端同 tick 以 LIFO 配对",
        },
        "track_merge_report": merge_report,
        "stats": {
            "tracks_total": model.tracks.len(),
            "notes": model.note_count,
            "tempo_events": model.conductor.tempo.events.len(),
            "time_sig_events": model.conductor.time_sig.len(),
            "program_changes": model.tracks.iter().map(|t| t.program_change.len()).sum::<usize>(),
            "control_events": model.tracks.iter().map(|t| t.automation_lanes.iter().map(|l| l.events.len()).sum::<usize>()).sum::<usize>(),
        },
        "skipped_or_approximated": {
            "items": skipped,
            "note_overlaps": {
                "policy": if opts.dedup_overlaps { "dedup_overlaps=true：同轨同 key 被完全覆盖的音符被移除" } else { "默认保留全部同音叠加，不静默去重" },
                "same_key_overlapping_note_pairs": overlap_stats.0,
                "overlap_involving_notes": overlap_stats.1,
            },
            "audio_sources": audio_sources,
            "audio_clips": audio_clips,
            "mixer_params_present": loaded.mixer.is_some(),
            "clip_metadata_count": clips_metadata,
        },
        "roundtrip_verification": verify,
        "warnings": warnings,
    }))
}

fn filter_tracks_for_export(model: &mut YinModel, skip_muted: bool) {
    let mut excluded = vec![false; model.tracks.len()];
    for (i, t) in model.tracks.iter().enumerate() {
        if t.kind != TrackKind::Midi {
            continue;
        }
        excluded[i] = skip_muted && t.muted;
    }
    if !excluded.iter().any(|x| *x) {
        return;
    }
    for (idx, ex) in excluded.iter().enumerate() {
        if !*ex {
            continue;
        }
        for bucket in model.notes.iter_mut() {
            let bucket = std::sync::Arc::make_mut(bucket);
            bucket.retain(|n| n.track as usize != idx);
        }
        let track = std::sync::Arc::make_mut(&mut model.tracks[idx]);
        track.automation_lanes.clear();
        track.program_change.clear();
        track.lyrics.clear();
        track.chord.clear();
    }
    model.rebuild();
}

fn count_same_key_overlaps(model: &YinModel) -> (u64, u64) {
    // 按 (track, key) 排序后检测 start < prev_end 的音符对。
    let mut groups: HashMap<(u16, u8), Vec<(u32, u32)>> = HashMap::new();
    for (key, bucket) in model.notes.iter().enumerate() {
        for n in bucket.iter() {
            groups
                .entry((n.track, key as u8))
                .or_default()
                .push((n.start_tick, n.end_tick));
        }
    }
    let mut pairs = 0u64;
    let mut involving = 0u64;
    for notes in groups.values_mut() {
        if notes.len() < 2 {
            continue;
        }
        notes.sort_unstable();
        let mut max_end = 0u32;
        let mut prev_overlap = false;
        for &(start, end) in notes.iter() {
            if start < max_end {
                pairs += 1;
                involving += 1;
                if !prev_overlap {
                    involving += 1;
                }
                prev_overlap = true;
            } else {
                prev_overlap = false;
            }
            max_end = max_end.max(end);
        }
    }
    (pairs, involving)
}

type SemanticNote = (u8, u8, u8, u32, u32, u8); // port, channel, key, start, end, vel
type SemanticPc = (u8, u8, u32, u8, Option<u8>, Option<u8>);
type SemanticCc = (u8, u8, u8, u32, u16); // port, ch, controller, tick, raw

#[derive(Default)]
struct Semantic {
    ppq: u32,
    tempo: Vec<(u32, u32)>,
    time_sig: Vec<(u32, u8, u8)>,
    notes: Vec<SemanticNote>,
    pc: Vec<SemanticPc>,
    cc: Vec<SemanticCc>,
    pb: Vec<(u8, u8, u32, u16)>,
    rpn: Vec<(u8, u8, u32, u16, u16)>,
    nrpn: Vec<(u8, u8, u32, u16, u16)>,
}

fn export_channel_map(model: &YinModel) -> Vec<(u8, u8)> {
    let mut out: Vec<(u8, u8)> = model
        .tracks
        .iter()
        .map(|t| (t.port & 0x0F, t.channel & 0x0F))
        .collect();
    let mut used_a = [false; 16];
    for (i, track) in model.tracks.iter().enumerate() {
        if track.kind != TrackKind::Midi {
            continue;
        }
        if matches!(
            track.effective_audio_target(),
            Some(TrackAudioTarget::Ap { .. })
        ) {
            let port = track.port & 0x0F;
            let ch = track.channel & 0x0F;
            out[i] = (port, ch);
            if port == 0 {
                used_a[ch as usize] = true;
            }
        }
    }
    let mut next = 0usize;
    for (i, track) in model.tracks.iter().enumerate() {
        if track.kind != TrackKind::Midi {
            continue;
        }
        if matches!(
            track.effective_audio_target(),
            Some(TrackAudioTarget::Ap { .. })
        ) {
            continue;
        }
        let mut tries = 0;
        while used_a[next] && tries < 16 {
            next = (next + 1) % 16;
            tries += 1;
        }
        out[i] = (0, next as u8);
        next = (next + 1) % 16;
    }
    out
}

fn collect_semantic(
    model: &YinModel,
    use_export_channel_map: bool,
    dedup_overlaps: bool,
) -> Semantic {
    let mut s = Semantic {
        ppq: model.meta.ppq,
        ..Semantic::default()
    };
    for ev in &model.conductor.tempo.events {
        let mpq = if ev.value > 0.0 {
            (60_000_000.0 / f64::from(ev.value)).round() as u32
        } else {
            0x00FF_FFFF
        };
        s.tempo.push((ev.tick, mpq));
    }
    s.tempo.sort_unstable();
    s.time_sig = model
        .conductor
        .time_sig
        .iter()
        .map(|e| (e.tick, e.numerator, e.denominator))
        .collect();
    s.time_sig.sort_unstable();
    let channel_map = if use_export_channel_map {
        export_channel_map(model)
    } else {
        model
            .tracks
            .iter()
            .map(|t| (t.port & 0x0F, t.channel & 0x0F))
            .collect()
    };
    // group notes for optional dedup simulation
    let mut per_track_notes: Vec<Vec<(u8, u32, u32, u8)>> = vec![Vec::new(); model.tracks.len()];
    for (key, bucket) in model.notes.iter().enumerate() {
        for n in bucket.iter() {
            if let Some(v) = per_track_notes.get_mut(n.track as usize) {
                v.push((key as u8, n.start_tick, n.end_tick, n.velocity));
            }
        }
    }
    for (track_idx, track) in model.tracks.iter().enumerate() {
        if matches!(track.kind, TrackKind::Folder | TrackKind::Audio) {
            continue;
        }
        let (port, ch) = channel_map.get(track_idx).copied().unwrap_or((0, 0));
        let mut notes = std::mem::take(&mut per_track_notes[track_idx]);
        if dedup_overlaps && notes.len() > 1 {
            notes.sort_unstable_by_key(|n| (n.0, n.1, n.2));
            let opts = OrOptions {
                grouping: OrGrouping::SameTrack,
                mode: OrMode::RemoveCovered,
                priority: OrPriority::OriginalOrder,
            };
            let mut out: Vec<(u8, u32, u32, u8)> = Vec::with_capacity(notes.len());
            let mut start = 0usize;
            while start < notes.len() {
                let key = notes[start].0;
                let mut end = start + 1;
                while end < notes.len() && notes[end].0 == key {
                    end += 1;
                }
                let seg = &notes[start..end];
                let mut keep = vec![false; seg.len()];
                yinhe_core::run_overlap_remover(
                    seg.iter().enumerate().map(|(i, n)| OrInput {
                        handle: i as u32,
                        track: 0,
                        port: 0,
                        channel: 0,
                        start_tick: n.1,
                        end_tick: n.2,
                        velocity: n.3,
                    }),
                    opts,
                    &mut |cmd| {
                        if let OrCommand::Keep { handle } = cmd
                            && let Some(slot) = keep.get_mut(handle as usize)
                        {
                            *slot = true;
                        }
                    },
                );
                for (i, n) in seg.iter().enumerate() {
                    if keep[i] {
                        out.push(*n);
                    }
                }
                start = end;
            }
            notes = out;
        }
        for (key, start, end, vel) in notes {
            s.notes.push((port, ch, key, start, end, vel));
        }
        for pc in &track.program_change {
            s.pc.push((
                port,
                ch,
                pc.tick,
                pc.program,
                (pc.bank_msb != 0xFF).then_some(pc.bank_msb),
                (pc.bank_lsb != 0xFF).then_some(pc.bank_lsb),
            ));
        }
        for lane in &track.automation_lanes {
            match &lane.target {
                AutomationTarget::CC { controller } => {
                    for ev in &lane.events {
                        s.cc.push((port, ch, *controller, ev.tick, util::raw_cc_value(ev.value)));
                    }
                }
                AutomationTarget::PitchBend => {
                    for ev in &lane.events {
                        s.pb.push((port, ch, ev.tick, util::raw_pb_value(ev.value)));
                    }
                }
                AutomationTarget::Rpn { parameter } => {
                    for ev in &lane.events {
                        s.rpn.push((
                            port,
                            ch,
                            ev.tick,
                            *parameter,
                            util::raw_rpn_value(ev.value, *parameter),
                        ));
                    }
                }
                AutomationTarget::Nrpn { parameter } => {
                    for ev in &lane.events {
                        s.nrpn.push((
                            port,
                            ch,
                            ev.tick,
                            *parameter,
                            util::raw_rpn_value(ev.value, 0),
                        ));
                    }
                }
                _ => {}
            }
        }
    }
    s.notes.sort_unstable();
    s.pc.sort_unstable();
    s.cc.sort_unstable();
    s.pb.sort_unstable();
    s.rpn.sort_unstable();
    s.nrpn.sort_unstable();
    s
}

fn verify_roundtrip(
    model: &YinModel,
    output: &Path,
    encoding: yinhe_midi::MidiImportEncoding,
    rpn_full: bool,
    dedup_overlaps: bool,
) -> Value {
    let parsed = match yinhe_midi::parse_file_with_encoding(output, encoding, |_| {}) {
        Ok(m) => m,
        Err(e) => {
            return json!({
                "performed": true,
                "ok": false,
                "error": format!("无法重新读取导出的 MIDI: {e}"),
            });
        }
    };
    let mut expected = collect_semantic(model, true, dedup_overlaps);
    let actual = collect_semantic(&parsed, false, false);
    let mut differences = Vec::new();
    let mut ok = true;
    let cmp = |name: &str, a: Value, b: Value, ok_ref: &mut bool, diff: &mut Vec<Value>| {
        if a != b {
            *ok_ref = false;
            diff.push(json!({ "field": name, "expected": a, "actual": b }));
        }
    };
    cmp(
        "ppq",
        json!(expected.ppq),
        json!(actual.ppq),
        &mut ok,
        &mut differences,
    );
    // Tempo: writer may emit default no event if none; compare normalized events.
    expected.tempo.sort_unstable();
    cmp(
        "tempo_events",
        json!(expected.tempo),
        json!(actual.tempo),
        &mut ok,
        &mut differences,
    );
    cmp(
        "time_sig_events",
        json!(expected.time_sig),
        json!(actual.time_sig),
        &mut ok,
        &mut differences,
    );
    cmp(
        "notes_count",
        json!(expected.notes.len()),
        json!(actual.notes.len()),
        &mut ok,
        &mut differences,
    );
    if expected.notes != actual.notes {
        ok = false;
        let first_diff = expected
            .notes
            .iter()
            .zip(actual.notes.iter())
            .enumerate()
            .find(|(_, (a, b))| a != b)
            .map(|(i, (a, b))| {
                json!({
                    "sorted_index": i,
                    "expected_tuple": a,
                    "actual_tuple": b,
                    "tuple_fields": ["port","channel","key","start_tick","end_tick","velocity"],
                })
            });
        differences.push(json!({
            "field": "notes_semantic",
            "expected_count": expected.notes.len(),
            "actual_count": actual.notes.len(),
            "description": "按 (port, channel, key, start, end, velocity) 排序后的音符语义列表不同",
            "first_difference": first_diff,
            "first_expected": expected.notes.first(),
            "first_actual": actual.notes.first(),
        }));
    }
    cmp(
        "program_changes",
        json!(expected.pc),
        json!(actual.pc),
        &mut ok,
        &mut differences,
    );
    // compact RPN omits CC38 when LSB==0: parser still reconstructs same value via previous/0 default.
    let _ = rpn_full;
    cmp(
        "cc_events",
        json!(expected.cc),
        json!(actual.cc),
        &mut ok,
        &mut differences,
    );
    cmp(
        "pitch_bend_events",
        json!(expected.pb),
        json!(actual.pb),
        &mut ok,
        &mut differences,
    );
    cmp(
        "rpn_events",
        json!(expected.rpn),
        json!(actual.rpn),
        &mut ok,
        &mut differences,
    );
    cmp(
        "nrpn_events",
        json!(expected.nrpn),
        json!(actual.nrpn),
        &mut ok,
        &mut differences,
    );
    json!({
        "performed": true,
        "ok": ok,
        "method": "重新解析导出的 SMF，按 PPQ/速度/拍号/音符起音-时长-力度-通道-端口/Program Change/CC/弯音/RPN/NRPN 事件语义排序比较",
        "expected": {
            "ppq": expected.ppq,
            "tempo_events": expected.tempo.len(),
            "time_sig_events": expected.time_sig.len(),
            "notes": expected.notes.len(),
            "program_changes": expected.pc.len(),
            "cc_events": expected.cc.len(),
            "pitch_bend_events": expected.pb.len(),
            "rpn_events": expected.rpn.len(),
            "nrpn_events": expected.nrpn.len(),
        },
        "actual": {
            "ppq": actual.ppq,
            "tempo_events": actual.tempo.len(),
            "time_sig_events": actual.time_sig.len(),
            "notes": actual.notes.len(),
            "program_changes": actual.pc.len(),
            "cc_events": actual.cc.len(),
            "pitch_bend_events": actual.pb.len(),
            "rpn_events": actual.rpn.len(),
            "nrpn_events": actual.nrpn.len(),
        },
        "differences": differences,
    })
}

#[allow(dead_code)]
fn pc_bank_or_none(pc: &PcEvent, msb: bool) -> Option<u8> {
    if msb {
        (pc.bank_msb != 0xFF).then_some(pc.bank_msb)
    } else {
        (pc.bank_lsb != 0xFF).then_some(pc.bank_lsb)
    }
}
