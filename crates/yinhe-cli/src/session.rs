//! F 工单：常驻 stdin/stdout NDJSON 会话，一次加载支持多次查询/编辑/渲染/另存/关闭。

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use serde_json::{Map, Value, json};

use crate::error::{CliError, CliResult};
use crate::selection::{EventKind, QueryFilter};
use crate::source::{LoadedProject, save_yin_document};
use crate::{edit, query, render, util};

struct SessionDoc {
    loaded: LoadedProject,
    mutation_count: u64,
    original_path: PathBuf,
}

struct SessionMetrics {
    started_at: Instant,
    first_load_ms: Option<f64>,
    load_count: u64,
    query_count: u64,
    query_total_ms: f64,
    query_max_ms: f64,
    last_query_ms: f64,
    apply_count: u64,
    render_count: u64,
    save_count: u64,
    peak_rss_bytes: u64,
    sys: Option<sysinfo::System>,
}

impl SessionMetrics {
    fn new() -> Self {
        let sys = sysinfo::System::new().ok();
        let mut m = Self {
            started_at: Instant::now(),
            first_load_ms: None,
            load_count: 0,
            query_count: 0,
            query_total_ms: 0.0,
            query_max_ms: 0.0,
            last_query_ms: 0.0,
            apply_count: 0,
            render_count: 0,
            save_count: 0,
            peak_rss_bytes: 0,
            sys,
        };
        m.sample_memory();
        m
    }

    fn sample_memory(&mut self) {
        let Some(sys) = self.sys.as_mut() else {
            return;
        };
        let Ok(pid) = sysinfo::get_current_pid() else {
            return;
        };
        sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), false);
        if let Some(p) = sys.process(pid) {
            self.peak_rss_bytes = self.peak_rss_bytes.max(p.memory());
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "session_elapsed_ms": self.started_at.elapsed().as_secs_f64() * 1000.0,
            "first_load_ms": self.first_load_ms,
            "load_count": self.load_count,
            "query_count": self.query_count,
            "query_total_ms": self.query_total_ms,
            "query_max_ms": self.query_max_ms,
            "query_avg_ms": if self.query_count > 0 { self.query_total_ms / self.query_count as f64 } else { 0.0 },
            "last_query_ms": self.last_query_ms,
            "apply_count": self.apply_count,
            "render_count": self.render_count,
            "save_count": self.save_count,
            "peak_rss_bytes": if self.peak_rss_bytes == 0 { Value::Null } else { json!(self.peak_rss_bytes) },
            "loads_only_once_per_open": true,
        })
    }

    fn record_query(&mut self, ms: f64) {
        self.query_count += 1;
        self.query_total_ms += ms;
        self.query_max_ms = self.query_max_ms.max(ms);
        self.last_query_ms = ms;
    }
}

pub fn run_session() -> CliResult<Value> {
    let code = run_session_loop();
    if code == 0 {
        Ok(json!({ "session_ended": true }))
    } else {
        Err(CliError::read("会话输入读取失败"))
    }
}

pub fn run_session_loop() -> i32 {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut doc: Option<SessionDoc> = None;
    let mut metrics = SessionMetrics::new();
    let mut request_counter = 0u64;
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) => {
                eprintln!("读取 stdin 失败: {e}");
                break;
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let request: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let resp = session_error_response(
                    Value::Null,
                    &CliError::argument(format!("请求 JSON 解析失败: {e}")),
                    None,
                    &metrics,
                );
                write_line(&stdout, &resp);
                continue;
            }
        };
        let id = request.get("id").cloned().unwrap_or_else(|| {
            request_counter += 1;
            json!(request_counter)
        });
        let current_revision = doc.as_ref().map(|d| d.loaded.revision.clone());
        let result = handle_request(&mut doc, &mut metrics, &request);
        let resp = match result {
            Ok(mut result) => {
                let rev = doc.as_ref().map(|d| d.loaded.revision.clone());
                if let Some(obj) = result.as_object_mut() {
                    if let Some(m) = obj.remove("warnings") {
                        let warnings = m;
                        json!({
                            "protocol": crate::PROTOCOL,
                            "id": id,
                            "ok": true,
                            "revision": rev,
                            "result": result,
                            "warnings": warnings,
                            "metrics": metrics.to_json(),
                        })
                    } else {
                        json!({
                            "protocol": crate::PROTOCOL,
                            "id": id,
                            "ok": true,
                            "revision": rev,
                            "result": result,
                            "warnings": [],
                            "metrics": metrics.to_json(),
                        })
                    }
                } else {
                    json!({
                        "protocol": crate::PROTOCOL,
                        "id": id,
                        "ok": true,
                        "revision": rev,
                        "result": result,
                        "warnings": [],
                        "metrics": metrics.to_json(),
                    })
                }
            }
            Err(err) => session_error_response_with_rev(
                id,
                &err,
                current_revision.or_else(|| doc.as_ref().map(|d| d.loaded.revision.clone())),
                &metrics,
            ),
        };
        write_line(&stdout, &resp);
        metrics.sample_memory();
        if request.get("op").and_then(Value::as_str) == Some("shutdown")
            || request.get("op").and_then(Value::as_str) == Some("exit")
        {
            break;
        }
    }
    // 退出不自动覆盖输入：session 只在显式 save_as/save 时写文件。
    0
}

fn write_line(out: &std::io::Stdout, value: &Value) {
    let text = serde_json::to_string(value).unwrap_or_else(|_| "{}".to_string());
    let stdout = out.lock();
    let mut lock = stdout;
    let _ = writeln!(lock, "{text}");
    let _ = lock.flush();
}

fn session_error_response(
    id: Value,
    err: &CliError,
    revision: Option<String>,
    metrics: &SessionMetrics,
) -> Value {
    session_error_response_with_rev(id, err, revision, metrics)
}

fn session_error_response_with_rev(
    id: Value,
    err: &CliError,
    revision: Option<String>,
    metrics: &SessionMetrics,
) -> Value {
    let mut err_obj = serde_json::Map::new();
    err_obj.insert("code".into(), json!(err.code));
    err_obj.insert("message".into(), json!(err.message));
    if let Some(Value::Object(map)) = &err.details {
        for (k, v) in map {
            err_obj.insert(k.clone(), v.clone());
        }
    }
    json!({
        "protocol": crate::PROTOCOL,
        "id": id,
        "ok": false,
        "revision": revision,
        "result": null,
        "error": Value::Object(err_obj),
        "warnings": [],
        "metrics": metrics.to_json(),
    })
}

fn flatten_request(request: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(obj) = request.get("params").and_then(Value::as_object) {
        for (k, v) in obj {
            out.insert(k.clone(), v.clone());
        }
    }
    if let Some(obj) = request.as_object() {
        for (k, v) in obj {
            if k != "params" {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    out
}

fn field<'a>(req: &'a Map<String, Value>, names: &[&str]) -> Option<&'a Value> {
    for name in names {
        if let Some(v) = req.get(*name)
            && !v.is_null()
        {
            return Some(v);
        }
    }
    None
}

fn field_str(req: &Map<String, Value>, names: &[&str]) -> Option<String> {
    field(req, names).and_then(|v| v.as_str().map(str::to_string))
}

fn field_bool(req: &Map<String, Value>, names: &[&str], default: bool) -> bool {
    field(req, names)
        .and_then(Value::as_bool)
        .unwrap_or(default)
}

fn field_u64(req: &Map<String, Value>, names: &[&str]) -> CliResult<Option<u64>> {
    match field(req, names) {
        None => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or_else(|| CliError::argument(format!("字段 {} 必须是非负整数", names[0]))),
    }
}

fn handle_request(
    doc: &mut Option<SessionDoc>,
    metrics: &mut SessionMetrics,
    request: &Value,
) -> CliResult<Value> {
    if !request.is_object() {
        return Err(CliError::argument("请求必须是 JSON 对象"));
    }
    let req = flatten_request(request);
    let op = field_str(&req, &["op", "operation", "command"])
        .ok_or_else(|| CliError::argument("请求缺少 op/operation 字段"))?;
    let expected_revision = field_str(&req, &["expected_revision"]);

    if !matches!(op.as_str(), "open" | "close" | "ping" | "capabilities") {
        let Some(d) = doc.as_ref() else {
            return Err(CliError::argument("当前没有打开的文档，请先执行 open"));
        };
        if let Some(expected) = expected_revision.as_deref()
            && expected != d.loaded.revision
        {
            return Err(CliError::version_conflict(
                "expected_revision 与当前 revision 不一致，拒绝执行",
                expected,
                &d.loaded.revision,
            ));
        }
    }

    match op.as_str() {
        "ping" => Ok(json!({ "pong": true, "protocol": crate::PROTOCOL })),
        "capabilities" => crate::capabilities::run_capabilities(),
        "open" => {
            let path_str = field_str(&req, &["path", "file", "input"])
                .ok_or_else(|| CliError::argument("open 需要 path 字段"))?;
            let path = Path::new(&path_str);
            let encoding = match field_str(&req, &["encoding"]) {
                Some(v) => util::parse_encoding(&v)?,
                None => yinhe_midi::MidiImportEncoding::Utf8,
            };
            let start = Instant::now();
            let loaded = LoadedProject::load(path, encoding)?;
            let load_ms = start.elapsed().as_secs_f64() * 1000.0;
            metrics.load_count += 1;
            if metrics.first_load_ms.is_none() {
                metrics.first_load_ms = Some(load_ms);
            }
            let summary = json!({
                "opened": true,
                "path": path.display().to_string(),
                "format": loaded.format.as_str(),
                "ppq": loaded.model.meta.ppq,
                "tracks": loaded.model.tracks.len(),
                "notes": loaded.model.note_count,
                "end_tick": util::content_end_tick(&loaded.model),
                "revision": loaded.revision,
                "load_ms": load_ms,
            });
            let original_path = path.to_path_buf();
            *doc = Some(SessionDoc {
                loaded,
                mutation_count: 0,
                original_path,
            });
            Ok(summary)
        }
        "close" => {
            let had = doc.is_some();
            *doc = None;
            Ok(json!({ "closed": had, "auto_saved": false }))
        }
        "summary" | "state" => {
            let d = doc
                .as_ref()
                .ok_or_else(|| CliError::argument("没有打开的文档"))?;
            let mut s = query::run_summary(&d.loaded)?;
            if let Some(obj) = s.as_object_mut() {
                obj.insert("revision".into(), json!(d.loaded.revision));
            }
            Ok(s)
        }
        "query" => {
            let d = doc
                .as_ref()
                .ok_or_else(|| CliError::argument("没有打开的文档"))?;
            let opts = parse_session_query(&req, &d.loaded)?;
            let start = Instant::now();
            let result = query::run_query(&d.loaded, &opts)?;
            metrics.record_query(start.elapsed().as_secs_f64() * 1000.0);
            Ok(result)
        }
        "apply" | "apply_job" => {
            let d = doc
                .as_mut()
                .ok_or_else(|| CliError::argument("没有打开的文档"))?;
            let dry_run = field_bool(&req, &["dry_run"], false);
            let (job, job_dir) = build_session_job(&req)?;
            let start = Instant::now();
            let (new_model, mut result) = edit::execute_job(
                &d.loaded,
                &job,
                &job_dir,
                expected_revision.as_deref(),
                dry_run,
                "<session>",
            )?;
            if !dry_run {
                d.mutation_count += 1;
                let prev = d.loaded.revision.clone();
                let count = d.mutation_count;
                let seed = format!("{prev}:{count}:{}", result["matched"]);
                d.loaded.model = new_model;
                d.loaded.revision = util::revision_of_bytes(seed.as_bytes());
                d.loaded.load_elapsed = start.elapsed();
                metrics.apply_count += 1;
                result["revision_after"] = json!(d.loaded.revision);
            }
            Ok(result)
        }
        "render" => {
            let d = doc
                .as_ref()
                .ok_or_else(|| CliError::argument("没有打开的文档"))?;
            let output = field_str(&req, &["output", "path"])
                .ok_or_else(|| CliError::argument("render 需要 output/path 字段"))?;
            let output_path = Path::new(&output);
            util::ensure_new_output(output_path, Some(&d.loaded.path))?;
            // 用当前内存模型写临时 yin 供 render 共用实现（同目录以保留相对音色库路径）。
            let temp = temp_render_yin(&d.loaded.path);
            save_yin_document(
                &d.loaded.model,
                &temp,
                &d.loaded.sf,
                d.loaded.mixer.as_ref(),
                d.loaded.cover.as_ref(),
            )?;
            let mut tokens = vec![temp.display().to_string(), "-o".to_string(), output.clone()];
            if let Some(v) = field(&req, &["soundfont", "soundfonts"]) {
                match v {
                    Value::String(s) => tokens.extend(["--soundfont".into(), s.clone()]),
                    Value::Array(arr) => {
                        for item in arr {
                            if let Some(s) = item.as_str() {
                                tokens.extend(["--soundfont".into(), s.to_string()]);
                            }
                        }
                    }
                    _ => {}
                }
            }
            let numeric_keys = [
                ("from", "--from"),
                ("to", "--to"),
                ("sample_rate", "--sample-rate"),
                ("bit_depth", "--bit-depth"),
                ("max_voices", "--max-voices"),
                ("key_voice_limit", "--key-voice-limit"),
                ("ignore_velocity", "--ignore-velocity"),
                ("tail_ms", "--tail-ms"),
                ("automation_density", "--automation-density"),
                ("interpolation", "--interpolation"),
                ("encoding", "--encoding"),
                ("timeout_ms", "--timeout-ms"),
                ("cancel_file", "--cancel-file"),
                ("gain_db", "--gain-db"),
            ];
            for (key, flag) in numeric_keys {
                if let Some(v) = field(&req, &[key]) {
                    let s = match v {
                        Value::String(s) => s.clone(),
                        Value::Number(n) => n.to_string(),
                        _ => continue,
                    };
                    tokens.push(flag.to_string());
                    tokens.push(s);
                }
            }
            if field_bool(&req, &["include_muted"], false) {
                tokens.push("--include-muted".to_string());
            }
            if field_bool(&req, &["approx", "fast_approx"], false) {
                tokens.push("--approx".to_string());
            }
            if field_bool(&req, &["normalize"], false) {
                tokens.push("--normalize".to_string());
            }
            let start = Instant::now();
            let render_outcome = render::run_render(&tokens);
            let _ = std::fs::remove_file(&temp);
            let mut result = render_outcome?;
            if let Some(obj) = result.get_mut("input").and_then(Value::as_object_mut) {
                obj.insert("path".into(), json!(d.original_path.display().to_string()));
                obj.insert("session_memory_model".into(), json!(true));
            }
            result["render_ms_session"] = json!(start.elapsed().as_secs_f64() * 1000.0);
            metrics.render_count += 1;
            Ok(result)
        }
        "save" | "save_as" | "saveas" => {
            let d = doc
                .as_mut()
                .ok_or_else(|| CliError::argument("没有打开的文档"))?;
            let path_str = field_str(&req, &["path", "output"])
                .ok_or_else(|| CliError::argument("save/save_as 需要 path/output 字段"))?;
            let output = Path::new(&path_str);
            util::ensure_new_output(output, Some(&d.loaded.path))?;
            let start = Instant::now();
            save_yin_document(
                &d.loaded.model,
                output,
                &d.loaded.sf,
                d.loaded.mixer.as_ref(),
                d.loaded.cover.as_ref(),
            )?;
            let bytes = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);
            let revision = util::hash_file(output)?;
            d.loaded.path = output.to_path_buf();
            d.loaded.revision = revision.clone();
            d.loaded.load_elapsed = start.elapsed();
            metrics.save_count += 1;
            Ok(json!({
                "saved": true,
                "output": {
                    "path": output.display().to_string(),
                    "format": "yin",
                    "version": yinhe_yin::VERSION,
                    "bytes": bytes,
                    "revision": revision,
                },
                "overwrote_input": false,
                "project_resources": crate::source::project_preservation_report(&d.loaded.model, &d.loaded.sf),
            }))
        }
        "shutdown" | "exit" => Ok(json!({ "shutdown": true, "auto_saved": false })),
        other => Err(CliError::argument_with(
            format!("不支持的会话操作: {other}"),
            json!({ "op": other, "supported": ["open","summary","query","apply","render","save","save_as","close","ping","capabilities","shutdown"] }),
        )),
    }
}

fn temp_render_yin(original: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = original
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = original
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "session".to_string());
    parent.join(format!(
        ".{stem}.session-render.{}.{}.yin",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn build_session_job(req: &Map<String, Value>) -> CliResult<(Value, PathBuf)> {
    if let Some(job_val) = req.get("job")
        && !job_val.is_null()
    {
        let job = if job_val.is_string() {
            let p = PathBuf::from(job_val.as_str().unwrap_or_default());
            let bytes = std::fs::read(&p)
                .map_err(|e| CliError::read(format!("无法读取任务文件 {}: {e}", p.display())))?;
            serde_json::from_slice::<Value>(&bytes).map_err(|e| {
                CliError::argument(format!("任务文件 JSON 解析失败 {}: {e}", p.display()))
            })?
        } else {
            job_val.clone()
        };
        let dir = match field_str(req, &["job_dir"]) {
            Some(d) => PathBuf::from(d),
            None => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        };
        return Ok((job, dir));
    }
    if let Some(path_str) = field_str(req, &["job_path"]) {
        let p = PathBuf::from(&path_str);
        let bytes = std::fs::read(&p)
            .map_err(|e| CliError::read(format!("无法读取任务文件 {}: {e}", p.display())))?;
        let job: Value = serde_json::from_slice(&bytes).map_err(|e| {
            CliError::argument(format!("任务文件 JSON 解析失败 {}: {e}", p.display()))
        })?;
        let dir = p
            .parent()
            .filter(|x| !x.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        return Ok((job, dir));
    }
    let operations = req
        .get("operations")
        .cloned()
        .ok_or_else(|| CliError::argument("apply 需要 job、job_path 或 operations 字段"))?;
    let mut job = Map::new();
    job.insert(
        "version".into(),
        req.get("version").cloned().unwrap_or(json!(1)),
    );
    job.insert("operations".into(), operations);
    if let Some(v) = req.get("expected_revision") {
        job.insert("expected_revision".into(), v.clone());
    }
    let dir = match field_str(req, &["job_dir"]) {
        Some(d) => PathBuf::from(d),
        None => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    };
    Ok((Value::Object(job), dir))
}

fn parse_session_query(
    req: &Map<String, Value>,
    loaded: &LoadedProject,
) -> CliResult<query::QueryOptions> {
    let mut filter = QueryFilter::default();
    if let Some(v) = field(req, &["track", "tracks", "track_uuid"]) {
        match v {
            Value::String(s) => filter.tracks.push(s.clone()),
            Value::Array(arr) => {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        filter.tracks.push(s.to_string());
                    }
                }
            }
            _ => return Err(CliError::argument("track 必须是 UUID 字符串或数组")),
        }
    }
    let parse_u8_list = |names: &[&str], out: &mut Vec<u8>| -> CliResult<()> {
        if let Some(v) = field(req, names) {
            match v {
                Value::Number(n) => {
                    let x = n
                        .as_u64()
                        .ok_or_else(|| CliError::argument("数值必须是非负整数"))?;
                    out.push(u8::try_from(x).map_err(|_| CliError::argument("数值超出范围"))?);
                }
                Value::Array(arr) => {
                    for item in arr {
                        let x = item
                            .as_u64()
                            .ok_or_else(|| CliError::argument("数组元素必须是非负整数"))?;
                        out.push(u8::try_from(x).map_err(|_| CliError::argument("数值超出范围"))?);
                    }
                }
                Value::String(s) => {
                    for part in s.split(',') {
                        if part.trim().is_empty() {
                            continue;
                        }
                        let x: u64 = part
                            .trim()
                            .parse()
                            .map_err(|_| CliError::argument(format!("无效整数: {part}")))?;
                        out.push(u8::try_from(x).map_err(|_| CliError::argument("数值超出范围"))?);
                    }
                }
                _ => return Err(CliError::argument("筛选值类型无效")),
            }
        }
        Ok(())
    };
    parse_u8_list(&["port", "ports"], &mut filter.ports)?;
    parse_u8_list(&["channel", "channels"], &mut filter.channels)?;
    if let Some(n) = field_u64(req, &["from", "from_tick"])? {
        filter.from = u32::try_from(n).map_err(|_| CliError::argument("from 超出 u32"))?;
    }
    let end = util::content_end_tick(&loaded.model);
    filter.to = match field_u64(req, &["to", "to_tick"])? {
        Some(n) => u32::try_from(n).map_err(|_| CliError::argument("to 超出 u32"))?,
        None => end.saturating_add(1),
    };
    if let Some(n) = field_u64(req, &["key_min", "key-min"])? {
        filter.key_min = u8::try_from(n).map_err(|_| CliError::argument("key_min 超出 0..127"))?;
    }
    if let Some(n) = field_u64(req, &["key_max", "key-max"])? {
        filter.key_max = u8::try_from(n).map_err(|_| CliError::argument("key_max 超出 0..127"))?;
    }
    if let Some(n) = field_u64(req, &["velocity_min", "velocity-min"])? {
        filter.velocity_min =
            u8::try_from(n).map_err(|_| CliError::argument("velocity_min 超出 0..127"))?;
    }
    if let Some(n) = field_u64(req, &["velocity_max", "velocity-max"])? {
        filter.velocity_max =
            u8::try_from(n).map_err(|_| CliError::argument("velocity_max 超出 0..127"))?;
    }
    if let Some(v) = field(req, &["kind", "kinds", "event_kinds", "event-kind"]) {
        let mut kinds = Vec::new();
        match v {
            Value::String(s) => {
                for k in EventKind::parse_list(s)? {
                    if !kinds.contains(&k) {
                        kinds.push(k);
                    }
                }
            }
            Value::Array(arr) => {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        for k in EventKind::parse_list(s)? {
                            if !kinds.contains(&k) {
                                kinds.push(k);
                            }
                        }
                    }
                }
            }
            _ => return Err(CliError::argument("kind 必须是字符串或数组")),
        }
        if !kinds.is_empty() {
            filter.kinds = Some(kinds);
        }
    }
    if let Some(v) = field(req, &["cc", "controllers"]) {
        let mut ccs = Vec::new();
        match v {
            Value::Number(n) => {
                let x = n
                    .as_u64()
                    .ok_or_else(|| CliError::argument("cc 必须是非负整数"))?;
                ccs.push(u8::try_from(x).map_err(|_| CliError::argument("cc 超出 0..127"))?);
            }
            Value::Array(arr) => {
                for item in arr {
                    let x = item
                        .as_u64()
                        .ok_or_else(|| CliError::argument("cc 元素必须是非负整数"))?;
                    ccs.push(u8::try_from(x).map_err(|_| CliError::argument("cc 超出 0..127"))?);
                }
            }
            Value::String(s) => {
                for part in s.split(',') {
                    if part.trim().is_empty() {
                        continue;
                    }
                    let x: u64 = part
                        .trim()
                        .parse()
                        .map_err(|_| CliError::argument(format!("无效 CC: {part}")))?;
                    ccs.push(u8::try_from(x).map_err(|_| CliError::argument("cc 超出 0..127"))?);
                }
            }
            _ => return Err(CliError::argument("cc 类型无效")),
        }
        if !ccs.is_empty() {
            filter.cc = Some(ccs);
        }
    }
    filter.overlap = field_bool(req, &["overlap"], false);
    filter.playable_only = field_bool(req, &["playable_only", "playable-only"], false);
    if let Some(n) = field_u64(req, &["clip_id"])? {
        filter.clip_id =
            Some(u32::try_from(n).map_err(|_| CliError::argument("clip_id 超出 u32"))?);
    }
    filter.validate()?;
    let limit = field_u64(req, &["limit"])?.unwrap_or(0);
    let offset = field_u64(req, &["offset"])?.unwrap_or(0);
    let bin_ticks = match field_u64(req, &["bin", "time_bin", "time-bin"])? {
        Some(n) => {
            let b = u32::try_from(n).map_err(|_| CliError::argument("bin 超出 u32"))?;
            if b == 0 {
                return Err(CliError::argument("bin 必须大于 0"));
            }
            Some(b)
        }
        None => None,
    };
    let include_control_state = field_bool(req, &["include_control_state", "control_state"], true)
        && !field_bool(req, &["no_control_state"], false);
    Ok(query::QueryOptions {
        filter,
        bin_ticks,
        limit,
        offset,
        include_control_state,
    })
}
