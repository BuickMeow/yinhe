//! D 工单：创建工程、批量编辑（含 dry-run）、可逆反黑分析。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};
use yinhe_core::{TrackData, TrackKind, YinModel};
use yinhe_types::{AutomationEvent, AutomationLane, AutomationTarget, Note, SegmentShape};

use crate::args::{OptionDef, ParsedArgs, parse_f64_arg, parse_u32_arg, parse_u64_str};
use crate::error::{CliError, CliResult};
use crate::selection::{QueryFilter, resolve_track_mask};
use crate::source::{LoadedProject, save_yin_document};
use crate::util;

// =========================================================
// create
// =========================================================

pub fn run_create(tokens: &[String]) -> CliResult<Value> {
    let schema = [
        OptionDef::value("output", &["-o"]),
        OptionDef::value("ppq", &[]),
        OptionDef::value("bpm", &[]),
        OptionDef::value("time-sig", &[]),
        OptionDef::value("name", &[]),
        OptionDef::value("initial-tracks", &[]),
        OptionDef::flag("help", &["-h"]),
    ];
    let args = ParsedArgs::parse(tokens, &schema)?;
    if args.flag("help") {
        return Ok(
            json!({ "usage": "yinhe-cli create --ppq 1920 --bpm 120 -o blank.yin [--time-sig 4/4] [--name Song] [--initial-tracks 0]" }),
        );
    }
    args.expect_positional_count(0)?;
    let output_str = args
        .get("output")
        .ok_or_else(|| CliError::argument("create 需要 -o <output.yin>"))?;
    let output = Path::new(output_str);
    let ppq = match args.get("ppq") {
        Some(v) => parse_u32_arg("ppq", v)?,
        None => 480,
    };
    if ppq == 0 {
        return Err(CliError::argument("--ppq 必须大于 0"));
    }
    let bpm = match args.get("bpm") {
        Some(v) => parse_f64_arg("bpm", v)?,
        None => 120.0,
    };
    if !bpm.is_finite() || bpm <= 0.0 {
        return Err(CliError::argument("--bpm 必须是大于 0 的有限数字"));
    }
    let time_sig = match args.get("time-sig") {
        Some(v) => util::parse_time_sig(v)?,
        None => (4, 2),
    };
    let initial_tracks = match args.get("initial-tracks") {
        Some(v) => parse_u64_str("initial-tracks", v)?,
        None => 0,
    };
    if initial_tracks > 256 {
        return Err(CliError::argument("--initial-tracks 不能超过 256"));
    }
    util::ensure_new_output(output, None)?;
    let mut model = YinModel::default();
    model.meta.ppq = ppq;
    model.meta.default_bpm = bpm as f32;
    model.meta.default_time_sig = time_sig;
    if let Some(name) = args.get("name") {
        model.meta.name = name.to_string();
        model.meta.artist = String::new();
    }
    model.channel_instruments = vec![None; yinhe_types::MIDI_CHANNEL_COUNT];
    model.channel_instruments[9] = Some(yinhe_core::ChannelInstrument {
        bank_msb: 0,
        bank_lsb: 0,
        program: 0,
        is_drum: true,
    });
    let mut master = TrackData::new(0, 0);
    master.name = "Master".to_string();
    master.kind = TrackKind::Master;
    model.tracks.push(Arc::new(master));
    for i in 0..initial_tracks {
        let ch = (i % 16) as u8;
        let port = (i / 16) as u8;
        let mut t = TrackData::new(port, ch);
        t.name = format!("Track {}", i + 1);
        model.tracks.push(Arc::new(t));
    }
    model.rebuild();
    let sf = yinhe_yin::ProjectSoundFonts::default();
    save_yin_document(&model, output, &sf, None, None)?;
    let bytes = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);
    let revision = util::hash_file(output)?;
    let tracks: Vec<Value> = model
        .tracks
        .iter()
        .map(|t| {
            json!({
                "uuid": t.uuid,
                "name": t.name,
                "kind": util::track_kind_str(t.kind),
                "port": t.port,
                "channel": t.channel,
                "global_channel": t.global_channel(),
            })
        })
        .collect();
    Ok(json!({
        "output": {
            "path": output.display().to_string(),
            "format": "yin",
            "version": yinhe_yin::VERSION,
            "bytes": bytes,
            "revision": revision,
        },
        "project": {
            "ppq": ppq,
            "default_bpm": bpm,
            "default_time_sig": {
                "numerator": time_sig.0,
                "denominator_power": time_sig.1,
                "text": util::time_sig_text(time_sig),
            },
            "notes": 0,
            "tracks": tracks,
        },
        "input_revision": revision,
        "created": {
            "tracks": model.tracks.len(),
            "master_only": initial_tracks == 0,
        },
    }))
}

// =========================================================
// apply
// =========================================================

#[derive(Default, Clone, Debug)]
struct TrackDiff {
    created: bool,
    renamed: bool,
    modified_track: bool,
    notes_added: u64,
    notes_deleted: u64,
    notes_modified: u64,
    controls_added: u64,
    controls_removed: u64,
    controls_modified: u64,
    clips_added: u64,
}

struct EditCtx {
    revision: String,
    aliases: HashMap<String, String>,
    diff: BTreeMap<String, TrackDiff>,
    job_dir: PathBuf,
    warnings: Vec<String>,
    generated_notes: u64,
    generated_clips: u64,
    generated_tracks: u64,
}

impl EditCtx {
    fn diff_for(&mut self, uuid: &str) -> &mut TrackDiff {
        self.diff.entry(uuid.to_string()).or_default()
    }
}

fn op_index_error(mut err: CliError, index: usize, op_name: &str) -> CliError {
    let details = match err.details.take() {
        Some(Value::Object(mut map)) => {
            map.insert("operation_index".into(), json!(index));
            map.insert("operation".into(), json!(op_name));
            Value::Object(map)
        }
        Some(other) => json!({ "operation_index": index, "operation": op_name, "details": other }),
        None => json!({ "operation_index": index, "operation": op_name }),
    };
    err.details = Some(details);
    err
}

pub fn run_apply(tokens: &[String]) -> CliResult<Value> {
    let schema = [
        OptionDef::value("job", &["-j"]),
        OptionDef::value("output", &["-o"]),
        OptionDef::flag("dry-run", &[]),
        OptionDef::value("expected-revision", &[]),
        OptionDef::value("encoding", &[]),
        OptionDef::flag("help", &["-h"]),
    ];
    let args = ParsedArgs::parse(tokens, &schema)?;
    if args.flag("help") {
        return Ok(
            json!({ "usage": "yinhe-cli apply <input.yin|song.mid> --job edit.json [--dry-run] [-o variant.yin] [--expected-revision REV]" }),
        );
    }
    args.expect_positional_count(1)?;
    let input = Path::new(args.require_positional(0, "input")?);
    let job_path = args
        .get("job")
        .ok_or_else(|| CliError::argument("apply 需要 --job <edit.json>"))?;
    let job_path = Path::new(job_path);
    let dry_run = args.flag("dry-run");
    let output = args.get("output").map(Path::new);
    if !dry_run && output.is_none() {
        return Err(CliError::argument(
            "apply 需要 -o <variant.yin>（或使用 --dry-run 只预览）",
        ));
    }
    if let Some(out) = output
        && !dry_run
    {
        util::ensure_new_output(out, Some(input))?;
    }
    let encoding = match args.get("encoding") {
        Some(v) => util::parse_encoding(v)?,
        None => yinhe_midi::MidiImportEncoding::Utf8,
    };
    let job_bytes = std::fs::read(job_path)
        .map_err(|e| CliError::read(format!("无法读取任务文件 {}: {e}", job_path.display())))?;
    let job: Value = serde_json::from_slice(&job_bytes).map_err(|e| {
        CliError::argument(format!(
            "任务文件 JSON 解析失败 {}: {e}",
            job_path.display()
        ))
    })?;
    let loaded = LoadedProject::load(input, encoding)?;
    let job_dir = job_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let expected = args.get("expected-revision");
    let (model, mut result) = execute_job(
        &loaded,
        &job,
        &job_dir,
        expected,
        dry_run,
        &job_path.display().to_string(),
    )?;
    if dry_run {
        let _ = output;
        return Ok(result);
    }
    let output = output.ok_or_else(|| CliError::argument("apply 需要 -o <variant.yin>"))?;
    save_yin_document(
        &model,
        output,
        &loaded.sf,
        loaded.mixer.as_ref(),
        loaded.cover.as_ref(),
    )?;
    let output_bytes = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);
    let output_revision = util::hash_file(output)?;
    result["written"] = json!(true);
    result["output"] = json!({
        "path": output.display().to_string(),
        "format": "yin",
        "version": yinhe_yin::VERSION,
        "bytes": output_bytes,
        "revision": output_revision,
    });
    result["project_resources"] = crate::source::project_preservation_report(&model, &loaded.sf);
    Ok(result)
}

/// 供 `apply` CLI 与常驻 session 共用的任务执行核心。
pub fn execute_job(
    loaded: &LoadedProject,
    job: &Value,
    job_dir: &Path,
    expected_revision: Option<&str>,
    dry_run: bool,
    job_label: &str,
) -> CliResult<(YinModel, Value)> {
    let obj = job
        .as_object()
        .ok_or_else(|| CliError::argument("任务文件顶层必须是 JSON 对象"))?;
    let version = obj.get("version").and_then(Value::as_u64).unwrap_or(1);
    if version != 1 {
        return Err(CliError::with_details(
            "version_conflict",
            format!("不支持的任务格式版本: {version}（只支持 version: 1）"),
            json!({ "job_version": version, "supported_version": 1 }),
        ));
    }
    let operations = obj
        .get("operations")
        .and_then(Value::as_array)
        .ok_or_else(|| CliError::argument("任务文件缺少 operations 数组"))?;
    let expected_job = obj.get("expected_revision").and_then(Value::as_str);
    if let Some(expected) = expected_revision.or(expected_job)
        && expected != loaded.revision
    {
        return Err(CliError::version_conflict(
            "输入修订标识与预演时不一致，拒绝套用旧选区/旧任务",
            expected,
            &loaded.revision,
        ));
    }
    let before_tracks = snapshot_track_stats(&loaded.model);
    let mut model = loaded.model.clone();
    let mut ctx = EditCtx {
        revision: loaded.revision.clone(),
        aliases: HashMap::new(),
        diff: BTreeMap::new(),
        job_dir: job_dir.to_path_buf(),
        warnings: Vec::new(),
        generated_notes: 0,
        generated_clips: 0,
        generated_tracks: 0,
    };
    let mut op_results = Vec::with_capacity(operations.len());
    for (index, op) in operations.iter().enumerate() {
        let op_name = op.get("op").and_then(Value::as_str).ok_or_else(|| {
            CliError::argument_with(
                format!("operations[{index}] 缺少 op 字段"),
                json!({ "operation_index": index }),
            )
        })?;
        let result = apply_one(&mut model, &mut ctx, op, op_name)
            .map_err(|e| op_index_error(e, index, op_name))?;
        op_results.push(json!({
            "index": index,
            "op": op_name,
            "result": result,
        }));
    }
    model.rebuild();
    model.renumber_automation_ids_keep_duplicates();
    let after_tracks = snapshot_track_stats(&model);
    let per_track_diffs = build_track_diffs(&model, &before_tracks, &after_tracks, &ctx.diff);
    let summary_before = model_overview(&before_tracks, &loaded.model);
    let summary_after = model_summary(&model);
    let generated = json!({
        "notes": ctx.generated_notes,
        "clips": ctx.generated_clips,
        "tracks": ctx.generated_tracks,
    });
    let matched = op_results
        .iter()
        .map(|r| r["result"]["matched"].as_u64().unwrap_or(0))
        .sum::<u64>();
    let result = json!({
        "action": if dry_run { "dry_run" } else { "apply" },
        "dry_run": dry_run,
        "job": {
            "path": job_label,
            "version": version,
            "operations": operations.len(),
            "relative_path_base": job_dir.display().to_string(),
        },
        "input": {
            "path": loaded.path.display().to_string(),
            "format": loaded.format.as_str(),
            "revision": loaded.revision,
        },
        "input_revision": loaded.revision,
        "operations": op_results,
        "matched": matched,
        "generated": generated,
        "summary_before": summary_before,
        "summary_after": summary_after,
        "per_track_diff": per_track_diffs.clone(),
        "track_diffs": per_track_diffs,
        "warnings": ctx.warnings,
        "written": false,
    });
    Ok((model, result))
}

#[derive(Clone, Debug)]
struct TrackSnap {
    uuid: String,
    name: String,
    notes: u64,
    controls: u64,
    clips: u64,
}

fn snapshot_track_stats(model: &YinModel) -> Vec<TrackSnap> {
    model
        .tracks
        .iter()
        .enumerate()
        .map(|(i, t)| TrackSnap {
            uuid: t.uuid.clone(),
            name: t.name.clone(),
            notes: u64::from(model.track_note_count.get(i).copied().unwrap_or(0)),
            controls: t
                .automation_lanes
                .iter()
                .map(|l| l.events.len() as u64)
                .sum::<u64>()
                + t.program_change.len() as u64,
            clips: t.clips.len() as u64,
        })
        .collect()
}

fn model_overview(before: &[TrackSnap], model: &YinModel) -> Value {
    json!({
        "ppq": model.meta.ppq,
        "tracks": before.len(),
        "notes": before.iter().map(|t| t.notes).sum::<u64>(),
        "control_events": before.iter().map(|t| t.controls).sum::<u64>(),
        "clips": before.iter().map(|t| t.clips).sum::<u64>(),
    })
}

fn model_summary(model: &YinModel) -> Value {
    json!({
        "ppq": model.meta.ppq,
        "tracks": model.tracks.len(),
        "notes": model.note_count,
        "control_events": model.tracks.iter().map(|t| t.automation_lanes.iter().map(|l| l.events.len() as u64).sum::<u64>() + t.program_change.len() as u64).sum::<u64>(),
        "clips": model.tracks.iter().map(|t| t.clips.len()).sum::<usize>(),
        "end_tick": util::content_end_tick(model),
    })
}

fn build_track_diffs(
    model: &YinModel,
    before: &[TrackSnap],
    after: &[TrackSnap],
    counters: &BTreeMap<String, TrackDiff>,
) -> Vec<Value> {
    let before_map: HashMap<&str, &TrackSnap> =
        before.iter().map(|t| (t.uuid.as_str(), t)).collect();
    let after_map: HashMap<&str, &TrackSnap> = after.iter().map(|t| (t.uuid.as_str(), t)).collect();
    let mut uuids: Vec<String> = Vec::new();
    for t in before.iter().chain(after.iter()) {
        if !uuids.contains(&t.uuid) {
            uuids.push(t.uuid.clone());
        }
    }
    let mut out = Vec::new();
    for uuid in uuids {
        let b = before_map.get(uuid.as_str()).copied();
        let a = after_map.get(uuid.as_str()).copied();
        let c = counters.get(&uuid).cloned().unwrap_or_default();
        let bn = b.map_or(0, |x| x.notes);
        let an = a.map_or(0, |x| x.notes);
        let bc = b.map_or(0, |x| x.controls);
        let ac = a.map_or(0, |x| x.controls);
        let bcl = b.map_or(0, |x| x.clips);
        let acl = a.map_or(0, |x| x.clips);
        let changed = c.created
            || c.renamed
            || c.modified_track
            || c.notes_added > 0
            || c.notes_deleted > 0
            || c.notes_modified > 0
            || c.controls_added > 0
            || c.controls_removed > 0
            || c.controls_modified > 0
            || c.clips_added > 0
            || bn != an
            || bc != ac
            || bcl != acl;
        if !changed {
            continue;
        }
        let snap = a.or(b);
        let name = model
            .tracks
            .iter()
            .find(|t| t.uuid == uuid)
            .map(|t| t.name.clone())
            .or_else(|| snap.map(|s| s.name.clone()))
            .unwrap_or_default();
        let index = model.tracks.iter().position(|t| t.uuid == uuid);
        out.push(json!({
            "track": uuid,
            "uuid": uuid,
            "name": name,
            "index": index,
            "created": c.created,
            "renamed": c.renamed,
            "notes_before": bn,
            "notes_after": an,
            "notes_delta": an as i64 - bn as i64,
            "notes_added": c.notes_added,
            "notes_deleted": c.notes_deleted,
            "notes_modified": c.notes_modified,
            "control_events_before": bc,
            "control_events_after": ac,
            "control_events_delta": ac as i64 - bc as i64,
            "control_events_added": c.controls_added,
            "control_events_removed": c.controls_removed,
            "control_events_modified": c.controls_modified,
            "clips_before": bcl,
            "clips_after": acl,
            "clips_added": c.clips_added,
        }));
    }
    out
}

fn val_string(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_string)
}

fn val_u64(v: &Value, key: &str) -> Option<u64> {
    v.get(key).and_then(Value::as_u64)
}

fn val_i64(v: &Value, key: &str) -> Option<i64> {
    v.get(key).and_then(Value::as_i64)
}

fn val_bool(v: &Value, key: &str) -> Option<bool> {
    v.get(key).and_then(Value::as_bool)
}

fn require_str<'a>(v: &'a Value, key: &str, op: &str) -> CliResult<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| CliError::argument(format!("{op} 缺少字符串字段 {key}")))
}

fn resolve_track_ref(model: &YinModel, ctx: &EditCtx, v: &Value) -> CliResult<usize> {
    let raw = match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Object(map) => {
            if let Some(s) = map.get("uuid").and_then(Value::as_str) {
                s.to_string()
            } else if let Some(s) = map.get("ref").and_then(Value::as_str) {
                s.to_string()
            } else if let Some(s) = map.get("track").and_then(Value::as_str) {
                s.to_string()
            } else {
                return Err(CliError::argument("轨道引用对象缺少 uuid/ref/track"));
            }
        }
        _ => return Err(CliError::argument("轨道引用必须是 UUID/别名/索引")),
    };
    let mapped = ctx
        .aliases
        .get(&raw)
        .cloned()
        .unwrap_or_else(|| raw.clone());
    if let Some(idx) = model.tracks.iter().position(|t| t.uuid == mapped) {
        return Ok(idx);
    }
    if let Ok(idx) = raw.parse::<usize>()
        && idx < model.tracks.len()
    {
        return Ok(idx);
    }
    Err(CliError::argument_with(
        format!("无效轨道引用: {raw}"),
        json!({ "kind": "invalid_reference", "track": raw }),
    ))
}

fn resolve_track_field(
    model: &YinModel,
    ctx: &EditCtx,
    op: &Value,
    required: bool,
) -> CliResult<Option<usize>> {
    for key in [
        "track",
        "track_uuid",
        "track_ref",
        "target_track",
        "track_id",
    ] {
        if let Some(v) = op.get(key)
            && !v.is_null()
        {
            return resolve_track_ref(model, ctx, v).map(Some);
        }
    }
    if required {
        Err(CliError::argument("操作缺少 track 字段"))
    } else {
        Ok(None)
    }
}

fn parse_where_filter(
    model: &YinModel,
    ctx: &EditCtx,
    op: &Value,
    op_name: &str,
) -> CliResult<QueryFilter> {
    let source = op.get("where").unwrap_or(op);
    let mut filter = QueryFilter::default();
    let model_end = util::content_end_tick(model);
    let from = source
        .get("from")
        .or_else(|| source.get("from_tick"))
        .or_else(|| source.get("start_tick"))
        .and_then(Value::as_u64);
    let to = source
        .get("to")
        .or_else(|| source.get("to_tick"))
        .or_else(|| source.get("end_tick"))
        .and_then(Value::as_u64);
    filter.from = match from {
        Some(v) => u32::try_from(v).map_err(|_| CliError::argument("from 超出 u32 范围"))?,
        None => 0,
    };
    filter.to = match to {
        Some(v) => u32::try_from(v).map_err(|_| CliError::argument("to 超出 u32 范围"))?,
        None => model_end.max(1),
    };
    if let Some(mode) = source.get("mode").and_then(Value::as_str) {
        match mode {
            "onset" => filter.overlap = false,
            "overlap" => filter.overlap = true,
            _ => {
                return Err(CliError::argument(format!(
                    "{op_name} 的 where.mode 只支持 onset/overlap: {mode}"
                )));
            }
        }
    }
    if let Some(v) = source
        .get("velocity_min")
        .or_else(|| source.get("vel_min"))
        .and_then(Value::as_u64)
    {
        filter.velocity_min =
            u8::try_from(v).map_err(|_| CliError::argument("velocity_min 超出 0..127"))?;
    }
    if let Some(v) = source
        .get("velocity_max")
        .or_else(|| source.get("vel_max"))
        .and_then(Value::as_u64)
    {
        filter.velocity_max =
            u8::try_from(v).map_err(|_| CliError::argument("velocity_max 超出 0..127"))?;
    }
    if let Some(v) = source.get("key_min").and_then(Value::as_u64) {
        filter.key_min = u8::try_from(v).map_err(|_| CliError::argument("key_min 超出 0..127"))?;
    }
    if let Some(v) = source.get("key_max").and_then(Value::as_u64) {
        filter.key_max = u8::try_from(v).map_err(|_| CliError::argument("key_max 超出 0..127"))?;
    }
    let mut add_tracks = |val: &Value| -> CliResult<()> {
        match val {
            Value::String(s) => {
                if !s.is_empty() {
                    for part in s.split(',') {
                        if !part.trim().is_empty() {
                            filter.tracks.push(part.trim().to_string());
                        }
                    }
                }
            }
            Value::Array(arr) => {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        filter.tracks.push(s.to_string());
                    } else if let Some(n) = item.as_u64() {
                        filter.tracks.push(n.to_string());
                    } else {
                        return Err(CliError::argument("where.tracks 元素必须是 UUID 或索引"));
                    }
                }
            }
            Value::Number(n) => filter.tracks.push(n.to_string()),
            Value::Null => {}
            _ => return Err(CliError::argument("where.tracks 类型无效")),
        }
        Ok(())
    };
    for key in ["track", "tracks", "track_uuid", "track_ref"] {
        if let Some(v) = source.get(key)
            && !v.is_null()
        {
            add_tracks(v)?;
        }
    }
    for key in ["port", "ports"] {
        if let Some(v) = source.get(key) {
            match v {
                Value::Number(n) => {
                    let p = n
                        .as_u64()
                        .ok_or_else(|| CliError::argument("port 必须是非负整数"))?;
                    filter
                        .ports
                        .push(u8::try_from(p).map_err(|_| CliError::argument("port 超出范围"))?);
                }
                Value::Array(arr) => {
                    for item in arr {
                        let p = item
                            .as_u64()
                            .ok_or_else(|| CliError::argument("ports 元素必须是非负整数"))?;
                        filter.ports.push(
                            u8::try_from(p).map_err(|_| CliError::argument("port 超出范围"))?,
                        );
                    }
                }
                _ => return Err(CliError::argument("port/ports 类型无效")),
            }
        }
    }
    for key in ["channel", "channels"] {
        if let Some(v) = source.get(key) {
            match v {
                Value::Number(n) => {
                    let p = n
                        .as_u64()
                        .ok_or_else(|| CliError::argument("channel 必须是非负整数"))?;
                    filter
                        .channels
                        .push(u8::try_from(p).map_err(|_| CliError::argument("channel 超出范围"))?);
                }
                Value::Array(arr) => {
                    for item in arr {
                        let p = item
                            .as_u64()
                            .ok_or_else(|| CliError::argument("channels 元素必须是非负整数"))?;
                        filter.channels.push(
                            u8::try_from(p).map_err(|_| CliError::argument("channel 超出范围"))?,
                        );
                    }
                }
                _ => return Err(CliError::argument("channel/channels 类型无效")),
            }
        }
    }
    if let Some(v) = source
        .get("clip_id")
        .or_else(|| source.get("clip"))
        .and_then(Value::as_u64)
    {
        filter.clip_id =
            Some(u32::try_from(v).map_err(|_| CliError::argument("clip_id 超出 u32"))?);
    }
    if let Some(v) = source.get("playable_only").and_then(Value::as_bool) {
        filter.playable_only = v;
    }
    // operator 顶层 track 也作为轨道筛选（若 where 未提供）
    if let Some(tv) = op
        .get("track")
        .filter(|_| source.get("track").is_none() && source.get("tracks").is_none())
    {
        match tv {
            Value::String(s) => filter.tracks.push(s.clone()),
            Value::Number(n) => filter.tracks.push(n.to_string()),
            _ => return Err(CliError::argument("track 类型无效")),
        }
    }
    // 支持同一任务 create_track 的 alias/ref 与轨道索引，统一归一化为 UUID。
    let raw_tracks = std::mem::take(&mut filter.tracks);
    for raw in raw_tracks {
        let idx = resolve_track_ref(model, ctx, &Value::String(raw))?;
        filter.tracks.push(model.tracks[idx].uuid.clone());
    }
    filter.validate()?;
    Ok(filter)
}

fn select_notes(model: &YinModel, filter: &QueryFilter) -> CliResult<Vec<(u8, Note)>> {
    let mask = resolve_track_mask(model, filter)?;
    let mut out = Vec::new();
    for key in filter.key_min..=filter.key_max {
        let bucket = &model.notes[key as usize];
        if filter.overlap {
            for n in bucket.range_including_long(filter.from, filter.to) {
                if !(n.start_tick < filter.to
                    && (n.end_tick > filter.from || n.start_tick >= filter.from))
                {
                    continue;
                }
                if note_selected(model, &mask, filter, key, &n) {
                    out.push((key, n));
                }
            }
        } else {
            for n in bucket.range(filter.from, filter.to) {
                if note_selected(model, &mask, filter, key, &n) {
                    out.push((key, n));
                }
            }
        }
    }
    Ok(out)
}

fn note_selected(model: &YinModel, mask: &[bool], filter: &QueryFilter, key: u8, n: &Note) -> bool {
    let track_idx = n.track as usize;
    if track_idx >= model.tracks.len() || !mask.get(track_idx).copied().unwrap_or(false) {
        return false;
    }
    if n.velocity < filter.velocity_min || n.velocity > filter.velocity_max {
        return false;
    }
    if key >= filter.key_min && key <= filter.key_max {
        return crate::selection::note_matches_clip(
            &model.tracks[track_idx],
            filter.clip_id,
            n.start_tick,
        );
    }
    false
}

fn apply_one(
    model: &mut YinModel,
    ctx: &mut EditCtx,
    op: &Value,
    op_name: &str,
) -> CliResult<Value> {
    match op_name {
        "create_track" | "add_track" => op_create_track(model, ctx, op),
        "rename_track" | "set_track" | "update_track" => op_update_track(model, ctx, op),
        "add_clip" | "create_clip" => op_add_clip(model, ctx, op),
        "insert_notes" | "add_notes" | "write_notes" => op_insert_notes(model, ctx, op),
        "delete_notes" | "remove_notes" => op_delete_notes(model, ctx, op, op_name),
        "transpose" | "transpose_notes" => op_transpose(model, ctx, op),
        "set_velocity" | "set_notes_velocity" | "change_velocity" => {
            op_set_velocity(model, ctx, op, op_name)
        }
        "set_gate" | "set_notes_gate" | "change_gate" => op_set_gate(model, ctx, op, op_name),
        "write_cc" | "write_controllers" | "write_automation" | "write_pitch_bend" | "write_pb" => {
            op_write_automation(model, ctx, op, op_name)
        }
        "anti_black" | "remove_black_notes" => op_anti_black(model, ctx, op, op_name),
        other => Err(CliError::argument_with(
            format!("不支持的批量操作: {other}"),
            json!({ "kind": "unsupported_operation", "op": other }),
        )),
    }
}

fn op_create_track(model: &mut YinModel, ctx: &mut EditCtx, op: &Value) -> CliResult<Value> {
    let name = val_string(op, "name").unwrap_or_else(|| format!("Track {}", model.tracks.len()));
    let port = match val_u64(op, "port") {
        Some(v) => {
            u8::try_from(v).map_err(|_| CliError::argument("create_track 的 port 超出 0..15"))?
        }
        None => 0,
    };
    if port > 15 {
        return Err(CliError::argument("create_track 的 port 超出 0..15"));
    }
    let channel = match val_u64(op, "channel") {
        Some(v) => {
            u8::try_from(v).map_err(|_| CliError::argument("create_track 的 channel 超出 0..15"))?
        }
        None => {
            let used: HashSet<u8> = model
                .tracks
                .iter()
                .filter(|t| t.port == port && t.kind == TrackKind::Midi)
                .map(|t| t.channel)
                .collect();
            (0..16u8).find(|c| !used.contains(c)).unwrap_or(0)
        }
    };
    if channel > 15 {
        return Err(CliError::argument("create_track 的 channel 超出 0..15"));
    }
    let alias = ["as", "alias", "ref", "track_ref", "id"]
        .iter()
        .find_map(|k| val_string(op, k));
    if let Some(alias) = &alias
        && ctx.aliases.contains_key(alias)
    {
        return Err(CliError::argument(format!("别名重复: {alias}")));
    }
    let mut td = TrackData::new(port, channel);
    td.uuid = util::deterministic_midi_uuid(
        &format!(
            "{}:create_track:{}:{}",
            ctx.revision,
            ctx.generated_tracks,
            alias.as_deref().unwrap_or(&name)
        ),
        ctx.generated_tracks as usize,
    );
    td.name = name.clone();
    if let Some(b) = val_bool(op, "muted") {
        td.muted = b;
    }
    if let Some(b) = val_bool(op, "soloed") {
        td.soloed = b;
    }
    let uuid = td.uuid.clone();
    model.tracks.push(Arc::new(td));
    model.push_empty_track_stats(1);
    if let Some(alias) = &alias {
        ctx.aliases.insert(alias.clone(), uuid.clone());
    }
    ctx.diff_for(&uuid).created = true;
    ctx.generated_tracks += 1;
    Ok(json!({
        "matched": 1,
        "track": uuid,
        "uuid": uuid,
        "alias": alias,
        "name": name,
        "port": port,
        "channel": channel,
        "global_channel": (port << 4) | channel,
        "generated_tracks": 1,
    }))
}

fn op_update_track(model: &mut YinModel, ctx: &mut EditCtx, op: &Value) -> CliResult<Value> {
    let idx = resolve_track_field(model, ctx, op, true)?
        .ok_or_else(|| CliError::argument("update_track 缺少 track"))?;
    let uuid = model.tracks[idx].uuid.clone();
    let mut changed = Vec::new();
    if let Some(name) = val_string(op, "name") {
        Arc::make_mut(&mut model.tracks[idx]).name = name.clone();
        changed.push(json!({ "field": "name", "value": name }));
        ctx.diff_for(&uuid).renamed = true;
    }
    if let Some(b) = val_bool(op, "muted") {
        Arc::make_mut(&mut model.tracks[idx]).muted = b;
        changed.push(json!({ "field": "muted", "value": b }));
        ctx.diff_for(&uuid).modified_track = true;
    }
    if let Some(b) = val_bool(op, "soloed") {
        Arc::make_mut(&mut model.tracks[idx]).soloed = b;
        changed.push(json!({ "field": "soloed", "value": b }));
        ctx.diff_for(&uuid).modified_track = true;
    }
    if let Some(v) = val_u64(op, "port") {
        let p = u8::try_from(v).map_err(|_| CliError::argument("port 超出 0..15"))?;
        if p > 15 {
            return Err(CliError::argument("port 超出 0..15"));
        }
        Arc::make_mut(&mut model.tracks[idx]).port = p;
        changed.push(json!({ "field": "port", "value": p }));
        ctx.diff_for(&uuid).modified_track = true;
    }
    if let Some(v) = val_u64(op, "channel") {
        let c = u8::try_from(v).map_err(|_| CliError::argument("channel 超出 0..15"))?;
        if c > 15 {
            return Err(CliError::argument("channel 超出 0..15"));
        }
        Arc::make_mut(&mut model.tracks[idx]).channel = c;
        changed.push(json!({ "field": "channel", "value": c }));
        ctx.diff_for(&uuid).modified_track = true;
    }
    Ok(json!({ "matched": 1, "track": uuid, "changed": changed }))
}

fn op_add_clip(model: &mut YinModel, ctx: &mut EditCtx, op: &Value) -> CliResult<Value> {
    let idx = resolve_track_field(model, ctx, op, true)?
        .ok_or_else(|| CliError::argument("add_clip 缺少 track"))?;
    let start = op
        .get("start_tick")
        .or_else(|| op.get("from"))
        .or_else(|| op.get("from_tick"))
        .and_then(Value::as_u64)
        .ok_or_else(|| CliError::argument("add_clip 缺少 start_tick/from"))?;
    let end = op
        .get("end_tick")
        .or_else(|| op.get("to"))
        .or_else(|| op.get("to_tick"))
        .and_then(Value::as_u64)
        .ok_or_else(|| CliError::argument("add_clip 缺少 end_tick/to"))?;
    let start = u32::try_from(start).map_err(|_| CliError::argument("clip start 超出 u32"))?;
    let end = u32::try_from(end).map_err(|_| CliError::argument("clip end 超出 u32"))?;
    if end <= start {
        return Err(CliError::argument_with(
            "片段结束必须大于开始",
            json!({ "kind": "invalid_range", "start_tick": start, "end_tick": end }),
        ));
    }
    let uuid = model.tracks[idx].uuid.clone();
    if let Some(existing) = model.tracks[idx]
        .clips
        .iter()
        .find(|c| start < c.end_tick && c.start_tick < end)
    {
        return Err(CliError::argument_with(
            "新片段与现有片段重叠",
            json!({ "kind": "invalid_reference", "clip_id": existing.id }),
        ));
    }
    let id = model.alloc_clip_id();
    let name = val_string(op, "name").unwrap_or_default();
    let clip = yinhe_core::Clip::new(id, name.clone(), start, end);
    {
        let track = Arc::make_mut(&mut model.tracks[idx]);
        track.clips.push(clip.clone());
        track.clips.sort_by_key(|c| c.start_tick);
    }
    model.sync_next_clip_id();
    ctx.diff_for(&uuid).clips_added += 1;
    ctx.generated_clips += 1;
    Ok(json!({
        "matched": 1,
        "track": uuid,
        "clip_id": id,
        "clip": { "id": id, "name": name, "start_tick": start, "end_tick": end },
        "generated_clips": 1,
    }))
}

fn parse_note_value(item: &Value, op_name: &str) -> CliResult<(u32, u8, u32, Option<u32>, u8)> {
    if let Some(arr) = item.as_array() {
        if arr.len() != 4 && arr.len() != 5 {
            return Err(CliError::argument(format!(
                "{op_name} 音符数组格式应为 [tick,key,gate,velocity] 或 [tick,key,gate,velocity,end_tick]"
            )));
        }
        let tick = arr[0]
            .as_u64()
            .ok_or_else(|| CliError::argument("音符 tick 必须是非负整数"))?;
        let key = arr[1]
            .as_u64()
            .ok_or_else(|| CliError::argument("音符 key 必须是非负整数"))?;
        let gate = arr[2]
            .as_u64()
            .ok_or_else(|| CliError::argument("音符 gate 必须是非负整数"))?;
        let vel = arr[3]
            .as_u64()
            .ok_or_else(|| CliError::argument("音符 velocity 必须是非负整数"))?;
        let tick = u32::try_from(tick).map_err(|_| CliError::argument("音符 tick 超出 u32"))?;
        let key = u8::try_from(key).map_err(|_| CliError::argument("音符 key 超出 0..127"))?;
        let gate = u32::try_from(gate).map_err(|_| CliError::argument("音符 gate 超出 u32"))?;
        let vel = u8::try_from(vel).map_err(|_| CliError::argument("音符 velocity 超出 0..127"))?;
        if key > 127 || vel > 127 {
            return Err(CliError::argument("音符 key/velocity 超出 0..127"));
        }
        let end_override = if arr.len() == 5 {
            let e = arr[4]
                .as_u64()
                .ok_or_else(|| CliError::argument("音符 end_tick 必须是非负整数"))?;
            Some(u32::try_from(e).map_err(|_| CliError::argument("音符 end_tick 超出 u32"))?)
        } else {
            None
        };
        return Ok((tick, key, gate, end_override, vel));
    }
    let obj = item
        .as_object()
        .ok_or_else(|| CliError::argument(format!("{op_name} 的音符项必须是对象或数组")))?;
    let tick = obj
        .get("tick")
        .or_else(|| obj.get("start_tick"))
        .and_then(Value::as_u64)
        .ok_or_else(|| CliError::argument("音符缺少 tick/start_tick"))?;
    let key = obj
        .get("key")
        .and_then(Value::as_u64)
        .ok_or_else(|| CliError::argument("音符缺少 key"))?;
    let gate = obj.get("gate").and_then(Value::as_u64);
    let end = obj
        .get("end_tick")
        .or_else(|| obj.get("end"))
        .and_then(Value::as_u64);
    let velocity = obj.get("velocity").and_then(Value::as_u64).unwrap_or(100);
    let tick = u32::try_from(tick).map_err(|_| CliError::argument("音符 tick 超出 u32"))?;
    let key = u8::try_from(key).map_err(|_| CliError::argument("音符 key 超出 0..127"))?;
    let velocity =
        u8::try_from(velocity).map_err(|_| CliError::argument("音符 velocity 超出 0..127"))?;
    if key > 127 || velocity > 127 {
        return Err(CliError::argument("音符 key/velocity 超出 0..127"));
    }
    let (gate, end_override) = match (gate, end) {
        (Some(g), _) => (
            u32::try_from(g).map_err(|_| CliError::argument("音符 gate 超出 u32"))?,
            None,
        ),
        (None, Some(e)) => {
            let end = u32::try_from(e).map_err(|_| CliError::argument("音符 end_tick 超出 u32"))?;
            let g = end.checked_sub(tick).ok_or_else(|| {
                CliError::argument_with(
                    "音符 end_tick 小于 start_tick",
                    json!({ "kind": "invalid_range", "tick": tick, "end_tick": end }),
                )
            })?;
            (g, None)
        }
        (None, None) => {
            return Err(CliError::argument("音符必须包含 gate 或 end_tick"));
        }
    };
    Ok((tick, key, gate, end_override, velocity))
}

fn parse_source_notes_file(
    model: &mut YinModel,
    ctx: &mut EditCtx,
    op: &Value,
    op_name: &str,
    target_default: Option<usize>,
) -> CliResult<Vec<(usize, u8, Note)>> {
    let file_str = require_str(op, "file", op_name)?;
    let path = if Path::new(file_str).is_absolute() {
        PathBuf::from(file_str)
    } else {
        ctx.job_dir.join(file_str)
    };
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let target_ppq = model.meta.ppq.max(1);
    let scale_tick = |tick: u32, src_ppq: u32| -> u32 {
        if src_ppq == target_ppq || src_ppq == 0 {
            tick
        } else {
            let num = u128::from(target_ppq);
            let den = u128::from(src_ppq);
            ((u128::from(tick) * num + den / 2) / den).min(u128::from(u32::MAX)) as u32
        }
    };
    let mut mapping: HashMap<usize, usize> = HashMap::new();
    if let Some(map_val) = op.get("track_mapping") {
        let map_obj = map_val
            .as_object()
            .ok_or_else(|| CliError::argument("track_mapping 必须是对象"))?;
        for (src_key, target_val) in map_obj {
            let src_idx = src_key.parse::<usize>().map_err(|_| {
                CliError::argument(format!("track_mapping 键必须是源轨索引: {src_key}"))
            })?;
            let target_idx = resolve_track_ref(model, ctx, target_val)?;
            mapping.insert(src_idx, target_idx);
        }
    }
    let mut out: Vec<(usize, u8, Note)> = Vec::new();
    if matches!(ext.as_str(), "mid" | "midi") {
        let enc = match op.get("encoding").and_then(Value::as_str) {
            Some(v) => util::parse_encoding(v)?,
            None => yinhe_midi::MidiImportEncoding::Utf8,
        };
        let src = yinhe_midi::parse_file_with_encoding(&path, enc, |_| {})
            .map_err(crate::source::map_midi_load_error)?;
        let src_ppq = op
            .get("source_ppq")
            .or_else(|| op.get("ppq"))
            .and_then(Value::as_u64)
            .map(|v| v as u32)
            .unwrap_or(src.meta.ppq);
        if src_ppq == 0 {
            return Err(CliError::argument("source_ppq 必须大于 0"));
        }
        let midi_track_order: Vec<usize> = src
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| t.kind == TrackKind::Midi)
            .map(|(i, _)| i)
            .collect();
        for (key, bucket) in src.notes.iter().enumerate() {
            for n in bucket.iter() {
                let src_track = n.track as usize;
                let midi_position = midi_track_order.iter().position(|&i| i == src_track);
                let mapped = mapping
                    .get(&src_track)
                    .copied()
                    .or_else(|| midi_position.and_then(|pos| mapping.get(&pos).copied()));
                let target = match mapped {
                    Some(t) => t,
                    None => match target_default {
                        Some(t) => t,
                        None => {
                            return Err(CliError::argument_with(
                                format!(
                                    "SMF 源轨 {src_track} 未在 track_mapping 中指定目标轨，且操作没有 target track"
                                ),
                                json!({ "kind": "invalid_reference", "source_track": src_track }),
                            ));
                        }
                    },
                };
                let start = scale_tick(n.start_tick, src_ppq);
                let end = scale_tick(n.end_tick, src_ppq).max(start);
                let note = Note {
                    id: 0,
                    start_tick: start,
                    end_tick: end,
                    velocity: n.velocity,
                    track: target as u16,
                };
                let _ = n.id;
                out.push((target, key as u8, note));
            }
        }
    } else if matches!(ext.as_str(), "jsonl" | "ndjson" | "json") {
        let text = std::fs::read_to_string(&path)
            .map_err(|e| CliError::read(format!("无法读取事件文件 {}: {e}", path.display())))?;
        let src_ppq = op
            .get("source_ppq")
            .or_else(|| op.get("ppq"))
            .and_then(Value::as_u64)
            .map(|v| v as u32)
            .unwrap_or(target_ppq);
        if src_ppq == 0 {
            return Err(CliError::argument("source_ppq 必须大于 0"));
        }
        let target = match target_default {
            Some(t) => t,
            None => {
                if let Some((_, v)) = mapping.iter().next().map(|(k, v)| (*k, *v)) {
                    let _ = v;
                    v
                } else {
                    return Err(CliError::argument(
                        "事件文件需要 target track 或 track_mapping",
                    ));
                }
            }
        };
        for (line_no, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let item: Value = serde_json::from_str(line).map_err(|e| {
                CliError::argument(format!(
                    "事件文件 {} 第 {} 行 JSON 解析失败: {e}",
                    path.display(),
                    line_no + 1
                ))
            })?;
            let items = if let Some(arr) = item.as_array() {
                if arr.len() >= 3 && arr.iter().all(|x| x.is_number()) {
                    vec![item]
                } else {
                    arr.clone()
                }
            } else {
                vec![item]
            };
            for note_val in items {
                let (tick, key, gate, end_override, velocity) =
                    parse_note_value(&note_val, op_name)?;
                let target_track = if let Some(tv) = note_val.get("track") {
                    resolve_track_ref(model, ctx, tv)?
                } else {
                    target
                };
                let start = scale_tick(tick, src_ppq);
                let end = if let Some(e) = end_override {
                    scale_tick(e, src_ppq)
                } else {
                    start.saturating_add(scale_tick(gate, src_ppq))
                };
                let end = if end < start { start } else { end };
                out.push((
                    target_track,
                    key,
                    Note {
                        id: 0,
                        start_tick: start,
                        end_tick: end,
                        velocity,
                        track: target_track as u16,
                    },
                ));
            }
        }
    } else {
        return Err(CliError::unsupported_format(format!(
            "不支持的批量音符文件格式: {}（支持 .mid/.midi/.jsonl/.ndjson）",
            path.display()
        )));
    }
    Ok(out)
}

fn op_insert_notes(model: &mut YinModel, ctx: &mut EditCtx, op: &Value) -> CliResult<Value> {
    let target_default = resolve_track_field(model, ctx, op, false)?;
    let mut incoming: Vec<(usize, u8, Note)> = Vec::new();
    if let Some(file) = op.get("file").and_then(Value::as_str) {
        let _ = file;
        let parsed = parse_source_notes_file(model, ctx, op, "insert_notes", target_default)?;
        incoming.extend(parsed);
    } else {
        let notes_arr = op
            .get("notes")
            .and_then(Value::as_array)
            .ok_or_else(|| CliError::argument("insert_notes 需要 notes 数组或 file"))?;
        for item in notes_arr {
            let (tick, key, gate, end_override, velocity) = parse_note_value(item, "insert_notes")?;
            let target = if let Some(tv) = item.get("track") {
                resolve_track_ref(model, ctx, tv)?
            } else if let Some(tv) = item.get("track_uuid") {
                resolve_track_ref(model, ctx, tv)?
            } else {
                target_default.ok_or_else(|| {
                    CliError::argument_with(
                        "insert_notes 缺少目标轨道（track 或每项 track）",
                        json!({ "kind": "invalid_reference" }),
                    )
                })?
            };
            let end = if let Some(e) = end_override {
                e
            } else {
                tick.checked_add(gate).ok_or_else(|| {
                    CliError::argument_with(
                        "音符 tick + gate 溢出 u32",
                        json!({ "kind": "invalid_range", "tick": tick, "gate": gate }),
                    )
                })?
            };
            if end < tick {
                return Err(CliError::argument("音符结束早于开始"));
            }
            incoming.push((
                target,
                key,
                Note {
                    id: 0,
                    start_tick: tick,
                    end_tick: end,
                    velocity,
                    track: target as u16,
                },
            ));
        }
    }
    // 预留 ID 与校验轨道
    let count = incoming.len() as u32;
    if count > 0 {
        let id_start = model
            .alloc_note_id_range(count)
            .ok_or_else(|| CliError::render("音符 ID 耗尽，无法继续分配"))?;
        let mut per_bucket: HashMap<u8, Vec<Note>> = HashMap::new();
        let mut touched_tracks: Vec<usize> = Vec::new();
        for (i, (track_idx, key, mut note)) in incoming.into_iter().enumerate() {
            if track_idx >= model.tracks.len() {
                return Err(CliError::argument("目标轨道索引越界"));
            }
            if model.tracks[track_idx].kind != TrackKind::Midi {
                return Err(CliError::argument_with(
                    "目标轨道不是 MIDI 轨，不能写入音符",
                    json!({ "kind": "invalid_reference", "track": model.tracks[track_idx].uuid }),
                ));
            }
            note.id = id_start + i as u32;
            note.track = track_idx as u16;
            per_bucket.entry(key).or_default().push(note);
            if !touched_tracks.contains(&track_idx) {
                touched_tracks.push(track_idx);
            }
        }
        for (key, notes) in per_bucket {
            let bucket = Arc::make_mut(&mut model.notes[key as usize]);
            bucket.insert_batch_sorted(notes);
            model.mark_dirty(key);
        }
        model.rebuild_dirty();
        for track_idx in &touched_tracks {
            let uuid = model.tracks[*track_idx].uuid.clone();
            ctx.diff_for(&uuid).notes_added += count as u64;
            normalize_track_clips(model, *track_idx, ctx);
        }
        ctx.generated_notes += count as u64;
    }
    Ok(json!({
        "matched": count,
        "inserted": count,
        "generated_notes": count,
        "track": target_default.map(|i| model.tracks[i].uuid.clone()),
    }))
}

fn normalize_track_clips(model: &mut YinModel, track_idx: usize, ctx: &mut EditCtx) {
    // 仅处理该轨：确保每个音符 start 落在某个 clip 内；左 clip 扩展或新建/合并。
    let uuid = model.tracks[track_idx].uuid.clone();
    let mut notes_ranges: Vec<(u32, u32)> = Vec::new();
    for bucket in model.notes.iter() {
        for n in bucket.iter() {
            if n.track as usize == track_idx {
                notes_ranges.push((n.start_tick, n.end_tick));
            }
        }
    }
    if notes_ranges.is_empty() {
        return;
    }
    notes_ranges.sort_unstable();
    let mut clips = model.tracks[track_idx].clips.clone();
    let mut changed = false;
    for (start, end) in notes_ranges {
        let covered = clips.iter().any(|c| c.contains_tick(start));
        if covered {
            continue;
        }
        changed = true;
        // 找左侧最近 clip
        let left_idx = clips.iter().rposition(|c| c.start_tick <= start);
        let mut new_start = start;
        let mut new_end = end.max(start.saturating_add(1));
        let mut merge_from = None;
        if let Some(li) = left_idx {
            new_start = clips[li].start_tick.min(start);
            new_end = clips[li].end_tick.max(new_end);
            merge_from = Some(li);
        }
        // 与右侧已有 clip 重叠则合并
        let mut keep: Vec<yinhe_core::Clip> = Vec::new();
        let mut absorbed_id: Option<u32> = None;
        for (i, c) in clips.iter().enumerate() {
            if Some(i) == merge_from {
                absorbed_id = Some(c.id);
                new_end = new_end.max(c.end_tick);
                continue;
            }
            if c.start_tick < new_end && new_start < c.end_tick {
                new_end = new_end.max(c.end_tick);
                continue;
            }
            keep.push(c.clone());
        }
        let id = absorbed_id.unwrap_or_else(|| model.alloc_clip_id());
        keep.push(yinhe_core::Clip::new(id, String::new(), new_start, new_end));
        keep.sort_by_key(|c| c.start_tick);
        clips = keep;
        model.sync_next_clip_id();
    }
    if changed {
        Arc::make_mut(&mut model.tracks[track_idx]).clips = clips;
        ctx.diff_for(&uuid).clips_added += 1;
    }
}

fn op_delete_notes(
    model: &mut YinModel,
    ctx: &mut EditCtx,
    op: &Value,
    op_name: &str,
) -> CliResult<Value> {
    let filter = parse_where_filter(model, ctx, op, op_name)?;
    let matched = select_notes(model, &filter)?;
    if matched.is_empty() {
        return Ok(json!({
            "matched": 0,
            "deleted": 0,
            "per_track": [],
        }));
    }
    let mut by_key: HashMap<u8, HashSet<u32>> = HashMap::new();
    let mut by_track: BTreeMap<String, u64> = BTreeMap::new();
    for (key, n) in &matched {
        by_key.entry(*key).or_default().insert(n.id);
        if let Some(t) = model.tracks.get(n.track as usize) {
            *by_track.entry(t.uuid.clone()).or_default() += 1;
        }
    }
    for (key, ids) in &by_key {
        let bucket = Arc::make_mut(&mut model.notes[*key as usize]);
        bucket.remove_by_ids(ids);
        model.mark_dirty(*key);
    }
    model.rebuild_dirty();
    let mut per_track = Vec::new();
    for (uuid, count) in &by_track {
        ctx.diff_for(uuid).notes_deleted += count;
        per_track.push(json!({ "track": uuid, "deleted": count }));
    }
    Ok(json!({
        "matched": matched.len(),
        "deleted": matched.len(),
        "per_track": per_track,
        "mode": if filter.overlap { "overlap" } else { "onset" },
        "range": { "from": filter.from, "to": filter.to },
    }))
}

fn op_transpose(model: &mut YinModel, ctx: &mut EditCtx, op: &Value) -> CliResult<Value> {
    let filter = parse_where_filter(model, ctx, op, "transpose")?;
    let semitones = val_i64(op, "semitones")
        .or_else(|| val_i64(op, "delta"))
        .or_else(|| val_i64(op, "by"))
        .ok_or_else(|| CliError::argument("transpose 缺少 semitones 字段"))?;
    if !(-127..=127).contains(&semitones) {
        return Err(CliError::argument("semitones 超出合理范围 -127..=127"));
    }
    let matched = select_notes(model, &filter)?;
    if matched.is_empty() {
        return Ok(json!({ "matched": 0, "modified": 0, "semitones": semitones }));
    }
    // 先整体校验越界，再修改，避免半成品。
    let mut moved: Vec<(u8, u8, Note)> = Vec::with_capacity(matched.len());
    for (old_key, n) in &matched {
        let new_key_i64 = i64::from(*old_key) + semitones;
        if !(0..=127).contains(&new_key_i64) {
            return Err(CliError::argument_with(
                format!("移调后音高越界: key {old_key} + {semitones}"),
                json!({ "kind": "invalid_range", "key": old_key, "semitones": semitones }),
            ));
        }
        let new_key = new_key_i64 as u8;
        let mut nn = *n;
        nn.track = n.track;
        moved.push((*old_key, new_key, nn));
    }
    // remove old IDs
    let mut remove_ids: HashMap<u8, HashSet<u32>> = HashMap::new();
    for (old_key, n) in &matched {
        remove_ids.entry(*old_key).or_default().insert(n.id);
    }
    for (key, ids) in &remove_ids {
        Arc::make_mut(&mut model.notes[*key as usize]).remove_by_ids(ids);
        model.mark_dirty(*key);
    }
    let mut inserts: HashMap<u8, Vec<Note>> = HashMap::new();
    let mut by_track: BTreeMap<String, u64> = BTreeMap::new();
    for (_, new_key, n) in &moved {
        if let Some(t) = model.tracks.get(n.track as usize) {
            *by_track.entry(t.uuid.clone()).or_default() += 1;
        }
        inserts.entry(*new_key).or_default().push(*n);
    }
    for (key, notes) in inserts {
        Arc::make_mut(&mut model.notes[key as usize]).insert_batch_sorted(notes);
        model.mark_dirty(key);
    }
    model.rebuild_dirty();
    let mut per_track = Vec::new();
    for (uuid, count) in &by_track {
        ctx.diff_for(uuid).notes_modified += count;
        per_track.push(json!({ "track": uuid, "modified": count }));
    }
    Ok(json!({
        "matched": matched.len(),
        "modified": matched.len(),
        "semitones": semitones,
        "per_track": per_track,
    }))
}

fn op_set_velocity(
    model: &mut YinModel,
    ctx: &mut EditCtx,
    op: &Value,
    op_name: &str,
) -> CliResult<Value> {
    let filter = parse_where_filter(model, ctx, op, op_name)?;
    let mode = val_string(op, "mode").unwrap_or_else(|| "set".to_string());
    let matched = select_notes(model, &filter)?;
    if matched.is_empty() {
        return Ok(json!({ "matched": 0, "modified": 0, "mode": mode }));
    }
    let mut updates: Vec<(u8, u32, u8)> = Vec::new();
    match mode.as_str() {
        "set" => {
            let value = op
                .get("value")
                .or_else(|| op.get("velocity"))
                .and_then(Value::as_u64)
                .ok_or_else(|| CliError::argument("set_velocity 缺少 value/velocity"))?;
            let vel =
                u8::try_from(value).map_err(|_| CliError::argument("velocity 超出 0..127"))?;
            if vel > 127 {
                return Err(CliError::argument("velocity 超出 0..127"));
            }
            for (key, n) in &matched {
                if n.velocity != vel {
                    updates.push((*key, n.id, vel));
                }
            }
        }
        "add" | "delta" => {
            let delta = val_i64(op, "delta")
                .or_else(|| val_i64(op, "value"))
                .ok_or_else(|| CliError::argument("velocity add 需要整数 delta"))?;
            for (key, n) in &matched {
                let v = (i64::from(n.velocity) + delta).clamp(0, 127) as u8;
                if v != n.velocity {
                    updates.push((*key, n.id, v));
                }
            }
        }
        "scale" | "multiply" => {
            let factor = op
                .get("factor")
                .or_else(|| op.get("value"))
                .and_then(Value::as_f64)
                .ok_or_else(|| CliError::argument("velocity scale 需要 factor"))?;
            if !factor.is_finite() || factor < 0.0 {
                return Err(CliError::argument("velocity scale factor 无效"));
            }
            for (key, n) in &matched {
                let v = (f64::from(n.velocity) * factor).round().clamp(0.0, 127.0) as u8;
                if v != n.velocity {
                    updates.push((*key, n.id, v));
                }
            }
        }
        other => {
            return Err(CliError::argument(format!(
                "set_velocity 的 mode 只支持 set/add/scale: {other}"
            )));
        }
    }
    let mut by_track: BTreeMap<String, u64> = BTreeMap::new();
    for (key, id, vel) in &updates {
        let bucket = Arc::make_mut(&mut model.notes[*key as usize]);
        if let Some(n) = bucket.update_by_id(*id, |n| n.velocity = *vel)
            && let Some(t) = model.tracks.get(n.track as usize)
        {
            *by_track.entry(t.uuid.clone()).or_default() += 1;
        }
        model.mark_dirty(*key);
    }
    model.rebuild_dirty();
    let mut per_track = Vec::new();
    for (uuid, count) in &by_track {
        ctx.diff_for(uuid).notes_modified += count;
        per_track.push(json!({ "track": uuid, "modified": count }));
    }
    Ok(json!({
        "matched": matched.len(),
        "modified": updates.len(),
        "mode": mode,
        "per_track": per_track,
    }))
}

fn op_set_gate(
    model: &mut YinModel,
    ctx: &mut EditCtx,
    op: &Value,
    op_name: &str,
) -> CliResult<Value> {
    let filter = parse_where_filter(model, ctx, op, op_name)?;
    let mode = val_string(op, "mode").unwrap_or_else(|| "set".to_string());
    let matched = select_notes(model, &filter)?;
    if matched.is_empty() {
        return Ok(json!({ "matched": 0, "modified": 0, "mode": mode }));
    }
    let mut updates: Vec<(u8, u32, u32, u32)> = Vec::new(); // key,id,star,end
    match mode.as_str() {
        "set" => {
            let gate = op
                .get("gate")
                .or_else(|| op.get("value"))
                .and_then(Value::as_u64)
                .ok_or_else(|| CliError::argument("set_gate 缺少 gate/value"))?;
            let gate = u32::try_from(gate).map_err(|_| CliError::argument("gate 超出 u32"))?;
            for (key, n) in &matched {
                let end = n.start_tick.checked_add(gate).ok_or_else(|| {
                    CliError::argument_with(
                        "start_tick + gate 溢出 u32",
                        json!({ "kind": "invalid_range", "tick": n.start_tick, "gate": gate }),
                    )
                })?;
                if end != n.end_tick {
                    updates.push((*key, n.id, n.start_tick, end));
                }
            }
        }
        "add" | "delta" => {
            let delta = val_i64(op, "delta")
                .or_else(|| val_i64(op, "value"))
                .ok_or_else(|| CliError::argument("gate add 需要整数 delta"))?;
            for (key, n) in &matched {
                let cur_gate = i64::from(n.end_tick.saturating_sub(n.start_tick));
                let new_gate = (cur_gate + delta).max(0) as u64;
                let end = u64::from(n.start_tick)
                    .checked_add(new_gate)
                    .filter(|v| *v <= u64::from(u32::MAX))
                    .ok_or_else(|| CliError::argument("gate 修改后超出 u32"))?
                    as u32;
                if end != n.end_tick {
                    updates.push((*key, n.id, n.start_tick, end));
                }
            }
        }
        "scale" | "multiply" => {
            let factor = op
                .get("factor")
                .or_else(|| op.get("value"))
                .and_then(Value::as_f64)
                .ok_or_else(|| CliError::argument("gate scale 需要 factor"))?;
            if !factor.is_finite() || factor < 0.0 {
                return Err(CliError::argument("gate scale factor 无效"));
            }
            for (key, n) in &matched {
                let cur_gate = f64::from(n.end_tick.saturating_sub(n.start_tick));
                let new_gate = (cur_gate * factor).round().max(0.0);
                let end_u64 = f64::from(n.start_tick) + new_gate;
                if end_u64 > f64::from(u32::MAX) {
                    return Err(CliError::argument("gate 修改后超出 u32"));
                }
                let end = end_u64 as u32;
                if end != n.end_tick {
                    updates.push((*key, n.id, n.start_tick, end));
                }
            }
        }
        other => {
            return Err(CliError::argument(format!(
                "set_gate 的 mode 只支持 set/add/scale: {other}"
            )));
        }
    }
    let mut by_track: BTreeMap<String, u64> = BTreeMap::new();
    for (key, id, _start, end) in &updates {
        let bucket = Arc::make_mut(&mut model.notes[*key as usize]);
        if let Some(n) = bucket.update_by_id(*id, |n| n.end_tick = *end)
            && let Some(t) = model.tracks.get(n.track as usize)
        {
            *by_track.entry(t.uuid.clone()).or_default() += 1;
        }
        model.mark_dirty(*key);
    }
    model.rebuild_dirty();
    let mut per_track = Vec::new();
    for (uuid, count) in &by_track {
        ctx.diff_for(uuid).notes_modified += count;
        per_track.push(json!({ "track": uuid, "modified": count }));
    }
    Ok(json!({
        "matched": matched.len(),
        "modified": updates.len(),
        "mode": mode,
        "per_track": per_track,
    }))
}

fn op_write_automation(
    model: &mut YinModel,
    ctx: &mut EditCtx,
    op: &Value,
    op_name: &str,
) -> CliResult<Value> {
    let idx = resolve_track_field(model, ctx, op, true)?
        .ok_or_else(|| CliError::argument("write automation 缺少 track"))?;
    let uuid = model.tracks[idx].uuid.clone();
    let (target, value_max, _normalized_input_allowed) =
        if matches!(op_name, "write_pitch_bend" | "write_pb") {
            (AutomationTarget::PitchBend, 16383.0f64, true)
        } else if matches!(op_name, "write_cc" | "write_controllers") {
            let controller = op
                .get("controller")
                .or_else(|| op.get("cc"))
                .and_then(Value::as_u64)
                .ok_or_else(|| CliError::argument("write_cc 缺少 controller/cc"))?;
            let controller =
                u8::try_from(controller).map_err(|_| CliError::argument("CC 编号超出 0..127"))?;
            if controller > 127 {
                return Err(CliError::argument("CC 编号超出 0..127"));
            }
            (AutomationTarget::CC { controller }, 127.0f64, false)
        } else {
            match op.get("target").and_then(Value::as_str).unwrap_or("cc") {
                "cc" | "controller" => {
                    let controller = op
                        .get("controller")
                        .or_else(|| op.get("cc"))
                        .and_then(Value::as_u64)
                        .ok_or_else(|| {
                            CliError::argument("write_automation target=cc 缺少 controller/cc")
                        })?;
                    let controller = u8::try_from(controller)
                        .map_err(|_| CliError::argument("CC 编号超出 0..127"))?;
                    if controller > 127 {
                        return Err(CliError::argument("CC 编号超出 0..127"));
                    }
                    (AutomationTarget::CC { controller }, 127.0f64, false)
                }
                "pitch_bend" | "pb" => (AutomationTarget::PitchBend, 16383.0f64, true),
                "rpn" => {
                    let parameter = op
                        .get("parameter")
                        .or_else(|| op.get("rpn"))
                        .and_then(Value::as_u64)
                        .ok_or_else(|| {
                            CliError::argument("write_automation target=rpn 缺少 parameter")
                        })?;
                    let parameter = u16::try_from(parameter)
                        .map_err(|_| CliError::argument("RPN 参数超出 u16"))?;
                    let max = f64::from(util::rpn_max(parameter));
                    (AutomationTarget::Rpn { parameter }, max, true)
                }
                "nrpn" => {
                    let parameter =
                        op.get("parameter").and_then(Value::as_u64).ok_or_else(|| {
                            CliError::argument("write_automation target=nrpn 缺少 parameter")
                        })?;
                    let parameter = u16::try_from(parameter)
                        .map_err(|_| CliError::argument("NRPN 参数超出 u16"))?;
                    (AutomationTarget::Nrpn { parameter }, 16383.0f64, true)
                }
                other => {
                    return Err(CliError::argument(format!(
                        "write_automation 的 target 不支持: {other}"
                    )));
                }
            }
        };
    let normalized_explicit = val_bool(op, "normalized").unwrap_or(false);
    let events_arr = op
        .get("events")
        .or_else(|| op.get("points"))
        .or_else(|| op.get("values"))
        .and_then(Value::as_array)
        .ok_or_else(|| CliError::argument(format!("{op_name} 缺少 events/points 数组")))?;
    let mut parsed_events: Vec<(u32, f32)> = Vec::with_capacity(events_arr.len());
    for item in events_arr {
        let (tick, value) = if let Some(arr) = item.as_array() {
            if arr.len() != 2 {
                return Err(CliError::argument("控制事件数组格式应为 [tick, value]"));
            }
            (
                arr[0]
                    .as_u64()
                    .ok_or_else(|| CliError::argument("控制事件 tick 必须是非负整数"))?,
                arr[1]
                    .as_f64()
                    .ok_or_else(|| CliError::argument("控制事件 value 必须是数字"))?,
            )
        } else {
            let obj = item
                .as_object()
                .ok_or_else(|| CliError::argument("控制事件必须是对象或数组"))?;
            let tick = obj
                .get("tick")
                .and_then(Value::as_u64)
                .ok_or_else(|| CliError::argument("控制事件缺少 tick"))?;
            let normalized = obj
                .get("normalized")
                .and_then(Value::as_bool)
                .unwrap_or(normalized_explicit)
                || obj.contains_key("value_normalized")
                || obj.contains_key("normalized_value");
            let value = if let Some(v) = obj
                .get("value_normalized")
                .or_else(|| obj.get("normalized_value"))
            {
                let v = v
                    .as_f64()
                    .ok_or_else(|| CliError::argument("value_normalized 必须是数字"))?;
                if !(0.0..=1.0).contains(&v) {
                    return Err(CliError::argument("value_normalized 必须在 0..1"));
                }
                v
            } else {
                let v = obj
                    .get("value")
                    .and_then(Value::as_f64)
                    .ok_or_else(|| CliError::argument("控制事件缺少 value"))?;
                if normalized {
                    if !(0.0..=1.0).contains(&v) {
                        return Err(CliError::argument("normalized 控制值必须在 0..1"));
                    }
                    v
                } else {
                    if !(0.0..=value_max).contains(&v) {
                        return Err(CliError::argument_with(
                            format!("控制值 {v} 超出 0..{value_max}"),
                            json!({ "kind": "invalid_range", "value": v, "max": value_max }),
                        ));
                    }
                    v / value_max
                }
            };
            (tick, value)
        };
        let tick = u32::try_from(tick).map_err(|_| CliError::argument("控制事件 tick 超出 u32"))?;
        if !value.is_finite() {
            return Err(CliError::argument("控制值不是有限数字"));
        }
        let norm = if item.is_array()
            || (normalized_explicit && !item.get("value_normalized").is_some())
        {
            // 数组与顶层 normalized 语义：若 normalized_explicit=true 则 value 已是 0..1，否则数组按原始值
            if normalized_explicit {
                if !(0.0..=1.0).contains(&value) {
                    return Err(CliError::argument("normalized 控制值必须在 0..1"));
                }
                value
            } else {
                if !(0.0..=value_max).contains(&value) {
                    return Err(CliError::argument(format!(
                        "控制值 {value} 超出 0..{value_max}"
                    )));
                }
                value / value_max
            }
        } else {
            value
        };
        parsed_events.push((tick, norm.clamp(0.0, 1.0) as f32));
    }
    // 同 tick 顺序：按输入顺序处理，后到覆盖先到（MIDI 语义）。
    let from = op
        .get("from")
        .or_else(|| op.get("from_tick"))
        .or_else(|| op.get("left_boundary"))
        .and_then(Value::as_u64)
        .map(|v| u32::try_from(v).unwrap_or(u32::MAX));
    let to = op
        .get("to")
        .or_else(|| op.get("to_tick"))
        .or_else(|| op.get("right_boundary"))
        .and_then(Value::as_u64)
        .map(|v| u32::try_from(v).unwrap_or(u32::MAX));
    if let (Some(f), Some(t)) = (from, to)
        && f > t
    {
        return Err(CliError::argument_with(
            "控制曲线编辑的左右边界无效（from > to）",
            json!({ "kind": "invalid_range", "from": f, "to": t }),
        ));
    }
    let restore_after = val_bool(op, "restore_after").unwrap_or(false)
        || val_bool(op, "restore_end").unwrap_or(false);
    if restore_after && to.is_none() && op.get("restore_at").is_none() {
        return Err(CliError::argument(
            "restore_after 需要 to/right_boundary 或 restore_at 指定恢复位置",
        ));
    }
    let mut next_automation_id = model.next_automation_id.max(1);
    let track = Arc::make_mut(&mut model.tracks[idx]);
    let mut lane_idx = AutomationLane::index_by_target(&track.automation_lanes, &target);
    // 先捕获区间结束后的原状态（用于恢复）
    let restore_tick = op
        .get("restore_at")
        .and_then(Value::as_u64)
        .map(|v| u32::try_from(v).unwrap_or(u32::MAX))
        .or(to);
    let old_lane_events = lane_idx.map(|i| track.automation_lanes[i].events.clone());
    let old_state_at_restore = if restore_after {
        let restore_at = restore_tick.unwrap_or(0);
        let from_old = old_lane_events.as_ref().and_then(|events| {
            let lane = AutomationLane {
                target: target.clone(),
                track: idx as u16,
                events: events.clone(),
            };
            let ev = lane.events.partition_point(|e| e.tick <= restore_at);
            if ev == 0 {
                None
            } else {
                Some(lane.events[ev - 1].value)
            }
        });
        Some(from_old.unwrap_or_else(|| target.default_value()))
    } else {
        None
    };
    if lane_idx.is_none() {
        track.automation_lanes.push(AutomationLane {
            target: target.clone(),
            track: idx as u16,
            events: Vec::new(),
        });
        lane_idx = Some(track.automation_lanes.len() - 1);
    }
    let lane = &mut track.automation_lanes[lane_idx.unwrap_or(0)];
    let before_count = lane.events.len();
    let mut removed_in_range = 0u64;
    if let (Some(f), Some(t)) = (from, to) {
        let old_len = lane.events.len();
        lane.events.retain(|e| e.tick < f || e.tick >= t);
        removed_in_range = (old_len - lane.events.len()) as u64;
    }
    // 同一 tick 在本次输入里后写覆盖先写，且与现有事件 upsert 覆盖。
    let mut final_points: Vec<(u32, f32)> = parsed_events.clone();
    final_points.sort_by_key(|(t, _)| *t); // 稳定排序：同 tick 保留输入顺序
    let mut written = 0u64;
    let mut upserted = 0u64;
    let mut last_tick_value: Option<(u32, f32)> = None;
    for (tick, value) in final_points {
        if last_tick_value.is_some_and(|(t, _)| t == tick) {
            // 同 tick 重复：覆盖前一个本次输入值
            let ev_id = next_automation_id;
            next_automation_id = next_automation_id.wrapping_add(1);
            let ev = AutomationEvent {
                id: ev_id,
                tick,
                value,
                shape: SegmentShape::Step,
            };
            // 先移除该 tick 上本次已写的事件（同 tick 后到覆盖先到）
            lane.events.retain(|e| e.tick != tick);
            lane.events.push(ev);
            lane.events.sort_by_key(|e| e.tick);
            upserted += 1;
            last_tick_value = Some((tick, value));
            continue;
        }
        let existing = lane.events.iter().any(|e| e.tick == tick);
        let ev_id = next_automation_id;
        next_automation_id = next_automation_id.wrapping_add(1);
        let ev = AutomationEvent {
            id: ev_id,
            tick,
            value,
            shape: SegmentShape::Step,
        };
        lane.upsert(ev);
        if existing {
            upserted += 1;
        } else {
            written += 1;
        }
        last_tick_value = Some((tick, value));
    }
    let mut restore_event = Value::Null;
    if restore_after && let Some(value) = old_state_at_restore {
        let tick = restore_tick.unwrap_or(0);
        let existed = lane.events.iter().any(|e| e.tick == tick);
        let ev_id = next_automation_id;
        next_automation_id = next_automation_id.wrapping_add(1);
        let ev = AutomationEvent {
            id: ev_id,
            tick,
            value,
            shape: SegmentShape::Step,
        };
        lane.upsert(ev);
        restore_event = json!({
            "tick": tick,
            "value_normalized": value,
            "value_raw": (f64::from(value) * value_max).round(),
            "replaced_existing": existed,
        });
    }
    let after_count = lane.events.len();
    model.next_automation_id = next_automation_id;
    ctx.diff_for(&uuid).controls_added += written + upserted;
    ctx.diff_for(&uuid).controls_removed += removed_in_range;
    ctx.diff_for(&uuid).controls_modified += upserted;
    Ok(json!({
        "matched": parsed_events.len(),
        "written_events": written,
        "upserted_events": upserted,
        "replaced_in_range": removed_in_range,
        "target": format!("{:?}", target),
        "value_domain_raw": [0, value_max],
        "events_total_before": before_count,
        "events_total_after": after_count,
        "boundary": {
            "left_tick": from,
            "right_tick": to,
            "replace_rule": if from.is_some() && to.is_some() { "replace existing events in [left, right)" } else { "append/upsert at event ticks only" },
            "same_tick_order": "last value wins (input order)",
            "restore_after": restore_after,
            "restore_event": restore_event,
        },
        "track": uuid,
    }))
}

fn velocity_hist_and_counts(
    model: &YinModel,
    track_filter: Option<&HashSet<u32>>,
) -> (u64, [u64; 128], BTreeMap<String, u64>) {
    let mut total = 0u64;
    let mut hist = [0u64; 128];
    let mut by_track: BTreeMap<String, u64> = BTreeMap::new();
    for bucket in model.notes.iter() {
        for n in bucket.iter() {
            if let Some(ids) = track_filter
                && !ids.contains(&n.id)
            {
                continue;
            }
            total += 1;
            hist[n.velocity as usize] += 1;
            if let Some(t) = model.tracks.get(n.track as usize) {
                *by_track.entry(t.uuid.clone()).or_default() += 1;
            }
        }
    }
    (total, hist, by_track)
}

fn op_anti_black(
    model: &mut YinModel,
    ctx: &mut EditCtx,
    op: &Value,
    op_name: &str,
) -> CliResult<Value> {
    let mut filter = parse_where_filter(model, ctx, op, op_name)?;
    // 显式阈值：支持 threshold / max_velocity 别名映射到 velocity_max
    if let Some(v) = op
        .get("threshold")
        .or_else(|| op.get("max_velocity"))
        .and_then(Value::as_u64)
    {
        let thr = u8::try_from(v).map_err(|_| CliError::argument("threshold 超出 0..127"))?;
        filter.velocity_max = thr;
    }
    let explicit_threshold = op
        .get("where")
        .and_then(|w| w.get("velocity_max"))
        .is_some()
        || op.get("velocity_max").is_some()
        || op.get("threshold").is_some()
        || op.get("max_velocity").is_some();
    if !explicit_threshold {
        return Err(CliError::argument(
            "anti_black 必须显式指定 velocity_max/threshold；不能假定力度 1 必然无声",
        ));
    }
    filter.validate()?;
    let matched = select_notes(model, &filter)?;
    let removed_ids: HashSet<u32> = matched.iter().map(|(_, n)| n.id).collect();
    let (removed_total, removed_hist, removed_by_track) =
        velocity_hist_and_counts(model, Some(&removed_ids));
    let (total_before, _, _) = velocity_hist_and_counts(model, None);
    // 删除移除层
    if !matched.is_empty() {
        let mut by_key: HashMap<u8, HashSet<u32>> = HashMap::new();
        for (key, n) in &matched {
            by_key.entry(*key).or_default().insert(n.id);
            if let Some(t) = model.tracks.get(n.track as usize) {
                ctx.diff_for(&t.uuid).notes_deleted += 1;
            }
        }
        for (key, ids) in &by_key {
            Arc::make_mut(&mut model.notes[*key as usize]).remove_by_ids(ids);
            model.mark_dirty(*key);
        }
        model.rebuild_dirty();
    }
    let (retained_total, retained_hist, retained_by_track) = velocity_hist_and_counts(model, None);
    ctx.warnings.push(format!(
        "anti_black 仅按显式力度阈值过滤；未删除任何控制器/速度表事件，未对同音叠加自动去重（保留 {retained_total}，移除 {removed_total}）"
    ));
    Ok(json!({
        "matched": removed_total,
        "deleted": removed_total,
        "analysis_copy": true,
        "note": "反黑结果作为副本保存；控制器事件与速度表默认保留；合法同音叠加不自动去重；不假定力度 1 必然无声",
        "threshold": {
            "velocity_max": filter.velocity_max,
            "velocity_min": filter.velocity_min,
            "explicit": true,
        },
        "total_before": total_before,
        "retained": {
            "notes": retained_total,
            "velocity_histogram": retained_hist.to_vec(),
            "by_track": retained_by_track,
        },
        "removed": {
            "notes": removed_total,
            "velocity_histogram": removed_hist.to_vec(),
            "by_track": removed_by_track,
        },
        "controllers_preserved": true,
        "tempo_map_preserved": true,
        "overlap_deduplicated": false,
    }))
}
