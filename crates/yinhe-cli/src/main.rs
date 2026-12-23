//! 银河无头 CLI 入口：stdout 始终输出单个 UTF-8 JSON 对象，日志/进度走 stderr。

mod args;
mod capabilities;
mod edit;
mod error;
mod flp;
mod midi;
mod midi_scan;
mod query;
mod render;
mod selection;
mod session;
mod snapshot;
mod source;
mod track_merge;
mod util;

use std::io::Write;

use serde_json::{Value, json};

use crate::args::{OptionDef, ParsedArgs, parse_u32_arg, parse_u64_str};
use crate::error::{CliError, CliResult};

pub const PROTOCOL: &str = "yinhe-cli/1";

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if matches!(argv.first().map(String::as_str), Some("session" | "serve")) {
        match args::ParsedArgs::parse(&argv[1..], &[OptionDef::flag("help", &["-h"])]) {
            Ok(parsed) if parsed.flag("help") => {
                print_success(json!({
                    "usage": "yinhe-cli session",
                    "protocol": "NDJSON request/response on stdin/stdout",
                    "request": {"id": "any JSON value", "op": "open|summary|query|apply|render|save|save_as|close|ping|capabilities|shutdown", "params": "op-specific fields (also accepted at top level)", "expected_revision": "optional revision check"},
                    "response": {"protocol": PROTOCOL, "id": "echoed", "ok": true, "revision": "current input revision or null", "result": "object", "warnings": [], "metrics": "session timing/memory"},
                    "notes": "每次请求一行 JSON；退出不自动覆盖输入，写文件只用显式 save/save_as",
                }));
                std::process::exit(0);
            }
            Ok(_) => std::process::exit(session::run_session_loop()),
            Err(err) => {
                print_json(&err.to_json());
                eprintln!("{}: {}", err.code, err.message);
                std::process::exit(err.exit_code());
            }
        }
    }
    let code = match dispatch(&argv) {
        Ok(value) => {
            print_success(value);
            0
        }
        Err(err) => {
            print_json(&err.to_json());
            eprintln!("{}: {}", err.code, err.message);
            err.exit_code()
        }
    };
    std::process::exit(code);
}

fn print_success(result: Value) {
    let warnings = result
        .get("warnings")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut result = result;
    if let Some(obj) = result.as_object_mut() {
        obj.remove("warnings");
    }
    print_json(&json!({
        "protocol": PROTOCOL,
        "ok": true,
        "result": result,
        "warnings": warnings,
    }));
}

fn print_json(value: &Value) {
    match serde_json::to_string_pretty(value) {
        Ok(text) => {
            let stdout = std::io::stdout();
            let mut lock = stdout.lock();
            let _ = writeln!(lock, "{text}");
            let _ = lock.flush();
        }
        Err(e) => {
            eprintln!("序列化 JSON 失败: {e}");
        }
    }
}

fn dispatch(argv: &[String]) -> CliResult<Value> {
    let Some(first) = argv.first() else {
        return Err(CliError::argument(
            "缺少命令；使用 `yinhe-cli capabilities` 查看可用命令",
        ));
    };
    let rest = &argv[1..];
    match first.as_str() {
        "capabilities" => {
            args::ParsedArgs::parse(rest, &[OptionDef::flag("help", &["-h"])])?;
            capabilities::run_capabilities()
        }
        "summary" => command_summary(rest),
        "query" => command_query(rest),
        "import-midi" => midi::run_import_midi(rest),
        "export-midi" => midi::run_export_midi(rest),
        "export-flp" => flp::run_export_flp(rest),
        "render" => render::run_render(rest),
        "create" => edit::run_create(rest),
        "apply" => edit::run_apply(rest),
        "snapshot" => snapshot::run_snapshot(rest),
        "session" | "serve" => {
            args::ParsedArgs::parse(rest, &[OptionDef::flag("help", &["-h"])])?;
            session::run_session()
        }
        "--version" | "-V" | "version" => Ok(json!({
            "program": "yinhe-cli",
            "program_version": env!("CARGO_PKG_VERSION"),
            "protocol": PROTOCOL,
            "yin_format_version": yinhe_yin::VERSION,
        })),
        "--help" | "-h" | "help" => capabilities::run_capabilities(),
        other => Err(CliError::argument_with(
            format!("未知命令: {other}"),
            json!({ "argument": other }),
        )),
    }
}

fn command_summary(tokens: &[String]) -> CliResult<Value> {
    let schema = [
        OptionDef::value("encoding", &[]),
        OptionDef::flag("help", &["-h"]),
    ];
    let args = ParsedArgs::parse(tokens, &schema)?;
    if args.flag("help") {
        return Ok(json!({ "usage": "yinhe-cli summary <song.yin|song.mid> [--encoding utf8]" }));
    }
    args.expect_positional_count(1)?;
    let path = std::path::Path::new(args.require_positional(0, "input")?);
    let encoding = match args.get("encoding") {
        Some(v) => util::parse_encoding(v)?,
        None => yinhe_midi::MidiImportEncoding::Utf8,
    };
    let loaded = source::LoadedProject::load(path, encoding)?;
    query::run_summary(&loaded)
}

pub(crate) fn parse_query_args(
    args: &ParsedArgs,
    default_to: u32,
) -> CliResult<query::QueryOptions> {
    let mut filter = selection::QueryFilter {
        tracks: args.all("track"),
        ..Default::default()
    };
    for v in args.all("port") {
        let n = parse_u64_str("port", &v)?;
        filter
            .ports
            .push(u8::try_from(n).map_err(|_| CliError::argument("--port 超出范围"))?);
    }
    for v in args.all("channel") {
        let n = parse_u64_str("channel", &v)?;
        filter
            .channels
            .push(u8::try_from(n).map_err(|_| CliError::argument("--channel 超出范围"))?);
    }
    if let Some(v) = args.get("from") {
        filter.from = parse_u32_arg("from", v)?;
    }
    if let Some(v) = args.get("to") {
        filter.to = parse_u32_arg("to", v)?;
    } else {
        filter.to = default_to;
    }
    if let Some(v) = args.get("key-min") {
        let n = parse_u64_str("key-min", v)?;
        filter.key_min =
            u8::try_from(n).map_err(|_| CliError::argument("--key-min 超出 0..127"))?;
    }
    if let Some(v) = args.get("key-max") {
        let n = parse_u64_str("key-max", v)?;
        filter.key_max =
            u8::try_from(n).map_err(|_| CliError::argument("--key-max 超出 0..127"))?;
    }
    if let Some(v) = args.get("velocity-min") {
        let n = parse_u64_str("velocity-min", v)?;
        filter.velocity_min =
            u8::try_from(n).map_err(|_| CliError::argument("--velocity-min 超出 0..127"))?;
    }
    if let Some(v) = args.get("velocity-max") {
        let n = parse_u64_str("velocity-max", v)?;
        filter.velocity_max =
            u8::try_from(n).map_err(|_| CliError::argument("--velocity-max 超出 0..127"))?;
    }
    if filter.key_min > 127
        || filter.key_max > 127
        || filter.velocity_min > 127
        || filter.velocity_max > 127
    {
        return Err(CliError::argument("音高/力度范围超出 0..127"));
    }
    let mut kinds = Vec::new();
    for v in args.all("kind").into_iter().chain(args.all("event-kind")) {
        for k in selection::EventKind::parse_list(&v)? {
            if !kinds.contains(&k) {
                kinds.push(k);
            }
        }
    }
    if !kinds.is_empty() {
        filter.kinds = Some(kinds);
    }
    let mut ccs: Vec<u8> = Vec::new();
    for v in args.all("cc") {
        for part in v.split(',') {
            if part.trim().is_empty() {
                continue;
            }
            let n: u64 = part
                .trim()
                .parse()
                .map_err(|_| CliError::argument(format!("无效 CC 编号: {part}")))?;
            let c = u8::try_from(n).map_err(|_| CliError::argument("CC 编号超出 0..127"))?;
            if c > 127 {
                return Err(CliError::argument("CC 编号超出 0..127"));
            }
            ccs.push(c);
        }
    }
    if !ccs.is_empty() {
        filter.cc = Some(ccs);
    }
    filter.overlap = args.flag("overlap");
    filter.playable_only = args.flag("playable-only");
    filter.validate()?;
    let limit = match args.get("limit") {
        Some(v) => parse_u64_str("limit", v)?,
        None => 0,
    };
    let offset = match args.get("offset") {
        Some(v) => parse_u64_str("offset", v)?,
        None => 0,
    };
    let bin_ticks = match args.get("bin").or_else(|| args.get("time-bin")) {
        Some(v) => {
            let n = parse_u32_arg("bin", v)?;
            if n == 0 {
                return Err(CliError::argument("--bin 必须大于 0"));
            }
            Some(n)
        }
        None => None,
    };
    Ok(query::QueryOptions {
        filter,
        bin_ticks,
        limit,
        offset,
        include_control_state: !args.flag("no-control-state"),
    })
}

fn command_query(tokens: &[String]) -> CliResult<Value> {
    let schema = [
        OptionDef::value("encoding", &[]),
        OptionDef::value("track", &["-t"]),
        OptionDef::value("port", &[]),
        OptionDef::value("channel", &[]),
        OptionDef::value("from", &[]),
        OptionDef::value("to", &[]),
        OptionDef::value("key-min", &[]),
        OptionDef::value("key-max", &[]),
        OptionDef::value("velocity-min", &[]),
        OptionDef::value("velocity-max", &[]),
        OptionDef::value("kind", &[]),
        OptionDef::value("event-kind", &[]),
        OptionDef::value("cc", &[]),
        OptionDef::flag("overlap", &[]),
        OptionDef::flag("playable-only", &[]),
        OptionDef::value("limit", &[]),
        OptionDef::value("offset", &[]),
        OptionDef::value("bin", &[]),
        OptionDef::value("time-bin", &[]),
        OptionDef::flag("no-control-state", &[]),
        OptionDef::flag("help", &["-h"]),
    ];
    let args = ParsedArgs::parse(tokens, &schema)?;
    if args.flag("help") {
        return Ok(
            json!({ "usage": "yinhe-cli query <song.mid|song.yin> [--from TICK] [--to TICK] [--track UUID] [--port N] [--channel N] [--key-min 0] [--key-max 127] [--velocity-min 0] [--velocity-max 127] [--kind note,cc,pitch_bend,program_change,rpn,nrpn] [--cc N] [--overlap] [--playable-only] [--limit N] [--offset N] [--bin TICKS] [--no-control-state]" }),
        );
    }
    args.expect_positional_count(1)?;
    let path = std::path::Path::new(args.require_positional(0, "input")?);
    let encoding = match args.get("encoding") {
        Some(v) => util::parse_encoding(v)?,
        None => yinhe_midi::MidiImportEncoding::Utf8,
    };
    let loaded = source::LoadedProject::load(path, encoding)?;
    let end = util::content_end_tick(&loaded.model);
    let default_to = end.saturating_add(1);
    let opts = parse_query_args(&args, default_to)?;
    query::run_query(&loaded, &opts)
}
