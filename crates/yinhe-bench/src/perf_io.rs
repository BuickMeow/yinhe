//! 性能历史记录、基线、比较与本地 HTML 报告。
//!
//! 历史记录默认写入 `target/perf/history.jsonl`（不进版本库）；基线是显式
//! 更新的 `perf/baseline.json`。比较只报告时间变化，不以缺少历史波动依据的
//! 阈值阻断；正确性与工作量不变量失败会令命令返回失败。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::Args;

fn repo_root() -> PathBuf {
    std::process::Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()
        .and_then(|out| {
            out.status
                .success()
                .then(|| String::from_utf8(out.stdout).ok())
                .flatten()
        })
        .map(|s| PathBuf::from(s.trim()))
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

fn resolve_path(value: Option<&str>, default: PathBuf) -> PathBuf {
    match value {
        Some(v) => {
            let p = PathBuf::from(v);
            if p.is_absolute() {
                p
            } else {
                repo_root().join(p)
            }
        }
        None => default,
    }
}

fn history_path(args: &Args) -> PathBuf {
    resolve_path(
        args.value("history"),
        repo_root().join("target/perf/history.jsonl"),
    )
}

fn baseline_path(args: &Args) -> PathBuf {
    resolve_path(
        args.value("baseline"),
        repo_root().join("perf/baseline.json"),
    )
}

fn report_path(args: &Args) -> PathBuf {
    resolve_path(
        args.value("output"),
        repo_root().join("target/perf/report.html"),
    )
}

pub(crate) fn append_history(value: &Value) -> Result<(), String> {
    let path = repo_root().join("target/perf/history.jsonl");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建性能历史目录失败: {e}"))?;
    }
    let line = serde_json::to_string(value).map_err(|e| format!("序列化性能历史失败: {e}"))?;
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("打开性能历史失败: {e}"))?;
    writeln!(file, "{line}").map_err(|e| format!("写入性能历史失败: {e}"))?;
    Ok(())
}

fn read_history(path: &Path) -> Result<Vec<Value>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("读取性能历史失败 {}: {e}", path.display()))?;
    let mut entries = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(line) {
            Ok(value) => entries.push(value),
            Err(e) => eprintln!("[perf] 跳过历史第 {} 行（解析失败: {e}）", idx + 1),
        }
    }
    Ok(entries)
}

fn read_json_file(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("读取 JSON 失败 {}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("解析 JSON 失败 {}: {e}", path.display()))
}

fn write_json_file(path: &Path, value: &Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
    }
    let text = serde_json::to_string_pretty(value).map_err(|e| format!("序列化 JSON 失败: {e}"))?;
    std::fs::write(path, format!("{text}\n"))
        .map_err(|e| format!("写入失败 {}: {e}", path.display()))
}

fn cases_of(value: &Value) -> Result<&[Value], String> {
    value
        .get("cases")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| "性能结果缺少 cases 数组".to_string())
}

fn find_case<'a>(cases: &'a [Value], name: &str) -> Option<&'a Value> {
    cases
        .iter()
        .find(|case| case.get("case").and_then(Value::as_str) == Some(name))
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn workload_of(case: &Value) -> BTreeMap<String, f64> {
    case.get("workload")
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .filter_map(|(k, v)| v.as_f64().map(|n| (k.clone(), n)))
                .collect()
        })
        .unwrap_or_default()
}

fn workload_changes(base: &Value, cur: &Value) -> Vec<String> {
    let base_work = workload_of(base);
    let cur_work = workload_of(cur);
    let mut keys: Vec<&String> = base_work.keys().chain(cur_work.keys()).collect();
    keys.sort_unstable();
    keys.dedup();
    let mut out = Vec::new();
    for key in keys {
        let b = base_work.get(key).copied();
        let c = cur_work.get(key).copied();
        if b != c {
            let fmt = |v: Option<f64>| {
                v.map(|n| {
                    if n.fract() == 0.0 {
                        format!("{}", n as i64)
                    } else {
                        format!("{n:.3}")
                    }
                })
                .unwrap_or_else(|| "-".to_string())
            };
            out.push(format!("{key}: {} → {}", fmt(b), fmt(c)));
        }
    }
    out
}

fn load_base(spec: &str, args: &Args) -> Result<Value, String> {
    if spec == "baseline" {
        let path = baseline_path(args);
        if !path.exists() {
            return Err(format!(
                "未找到性能基线 {}；先运行 `cargo xtask bench baseline`",
                path.display()
            ));
        }
        return read_json_file(&path);
    }
    let path = Path::new(spec);
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        let direct = std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf());
        if direct.exists() {
            direct
        } else {
            repo_root().join(path)
        }
    };
    if candidate.is_file() {
        return read_json_file(&candidate);
    }
    if spec.contains('/') || spec.ends_with(".json") {
        return Err(format!("未找到基线文件 {}", candidate.display()));
    }
    // 作为 commit / build 前缀在本地历史中查找最近一条记录。
    let history = read_history(&history_path(args)).unwrap_or_default();
    for entry in history.iter().rev() {
        let commit = entry.get("commit").and_then(Value::as_str).unwrap_or("");
        let build = entry
            .pointer("/machine/build")
            .and_then(Value::as_str)
            .unwrap_or("");
        if commit.starts_with(spec) || (!spec.is_empty() && build == spec) {
            return Ok(entry.clone());
        }
    }
    Err(format!(
        "历史记录中没有找到版本 `{spec}`；先运行 `cargo xtask bench quick` 或使用 --base <json路径>"
    ))
}

pub(crate) fn cmd_baseline(args: &Args) -> Result<Value, String> {
    let mut value = super::edit::quick_value(args)?;
    if !value.get("ok").and_then(Value::as_bool).unwrap_or(false) {
        return Err("性能基准正确性或工作量校验失败，拒绝更新基线".into());
    }
    let path = baseline_path(args);
    write_json_file(&path, &value)?;
    if !args.flag("no-history") {
        append_history(&value)?;
    }
    value["command"] = json!("baseline");
    value["baseline"] = json!(path.display().to_string());
    eprintln!("[perf] 已写入基线 {}", path.display());
    Ok(value)
}

pub(crate) fn cmd_compare(args: &Args) -> Result<Value, String> {
    let base_spec = args.value("base").unwrap_or("baseline");
    let base = load_base(base_spec, args)?;
    let current = if let Some(path) = args.value("current") {
        let resolved = resolve_path(Some(path), PathBuf::from(path));
        read_json_file(&resolved)?
    } else {
        super::edit::quick_value(args)?
    };
    let base_cases = cases_of(&base)?;
    let cur_cases = cases_of(&current)?;
    let mut rows = Vec::new();
    let mut all_ok = current.get("ok").and_then(Value::as_bool).unwrap_or(false);

    eprintln!(
        "{:<26} {:>10} {:>10} {:>10}  workload",
        "case", "base_ms", "cur_ms", "delta%"
    );
    for cur in cur_cases {
        let name = cur.get("case").and_then(Value::as_str).unwrap_or("?");
        let cur_ms = cur.get("median_ms").and_then(Value::as_f64).unwrap_or(0.0);
        let cur_ok = cur
            .get("correctness")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            && cur
                .get("workload_ok")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        all_ok &= cur_ok;
        let base_case = find_case(base_cases, name);
        let (base_ms, delta_ms, delta_pct) = match base_case {
            Some(case) => {
                let b = case.get("median_ms").and_then(Value::as_f64).unwrap_or(0.0);
                let pct = if b > 0.0 {
                    Some((cur_ms - b) / b * 100.0)
                } else {
                    None
                };
                (Some(b), Some(cur_ms - b), pct)
            }
            None => (None, None, None),
        };
        let changes = base_case
            .map(|case| workload_changes(case, cur))
            .unwrap_or_default();
        eprintln!(
            "{name:<26} {:>10} {:>10} {:>10}  {}",
            base_ms
                .map(|v| format!("{v:.3}"))
                .unwrap_or_else(|| "n/a".into()),
            format!("{cur_ms:.3}"),
            delta_pct
                .map(|v| format!("{v:+.1}"))
                .unwrap_or_else(|| "n/a".into()),
            if changes.is_empty() {
                "-".to_string()
            } else {
                changes.join("; ")
            }
        );
        rows.push(json!({
            "case": name,
            "base_ms": base_ms,
            "current_ms": cur_ms,
            "delta_ms": delta_ms,
            "delta_pct": delta_pct,
            "workload_changes": changes,
            "correctness": cur.get("correctness").cloned().unwrap_or(Value::Null),
            "workload_ok": cur.get("workload_ok").cloned().unwrap_or(Value::Null),
        }));
    }
    // 基线存在但当前缺失的 case 也记录为未测，避免静默丢失覆盖。
    for base_case in base_cases {
        let name = base_case.get("case").and_then(Value::as_str).unwrap_or("?");
        if find_case(cur_cases, name).is_none() {
            rows.push(json!({
                "case": name,
                "base_ms": base_case.get("median_ms").cloned().unwrap_or(Value::Null),
                "current_ms": Value::Null,
                "delta_ms": Value::Null,
                "delta_pct": Value::Null,
                "workload_changes": [],
                "correctness": Value::Null,
                "workload_ok": Value::Null,
                "note": "当前结果缺少该 case",
            }));
        }
    }
    Ok(json!({
        "schema": 1,
        "command": "compare",
        "base": base_spec,
        "base_commit": base.get("commit").cloned().unwrap_or(Value::Null),
        "current_commit": current.get("commit").cloned().unwrap_or(Value::Null),
        "rows": rows,
        "ok": all_ok,
    }))
}

pub(crate) fn cmd_report(args: &Args) -> Result<Value, String> {
    let history_file = history_path(args);
    let entries = read_history(&history_file)?;
    if entries.is_empty() {
        return Err(format!(
            "性能历史为空 {}；先运行 `cargo xtask bench quick`",
            history_file.display()
        ));
    }
    let mut case_names: Vec<String> = Vec::new();
    for entry in &entries {
        if let Ok(cases) = cases_of(entry) {
            for case in cases {
                if let Some(name) = case.get("case").and_then(Value::as_str)
                    && !case_names.iter().any(|existing| existing == name)
                {
                    case_names.push(name.to_string());
                }
            }
        }
    }
    let output = report_path(args);
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建报告目录失败: {e}"))?;
    }
    let mut html = String::from(
        "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\">\
         <title>Yinhe Performance</title><style>\
         body{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;margin:24px;color:#1d1d1f;background:#fafafa}\
         h1{font-size:20px}table{border-collapse:collapse;background:#fff;box-shadow:0 1px 4px #0001}\
         th,td{padding:6px 12px;border-bottom:1px solid #ececec;text-align:right;white-space:nowrap}\
         th:first-child,td:first-child{text-align:left;font-family:ui-monospace,monospace}\
         thead th{position:sticky;top:0;background:#fff}\
         .meta{color:#666;font-size:12px;margin-bottom:16px}</style></head><body>\
         <h1>Yinhe Performance Dashboard</h1><div class=\"meta\">历史记录来自 target/perf/history.jsonl，仅作趋势参考；绝对耗时与机器/负载有关。</div>\
         <table><thead><tr><th>case</th>",
    );
    for entry in &entries {
        let commit = entry.get("commit").and_then(Value::as_str).unwrap_or("?");
        let build = entry
            .pointer("/machine/build")
            .and_then(Value::as_str)
            .unwrap_or("?");
        html.push_str(&format!(
            "<th>Build {} / {}</th>",
            escape_html(build),
            escape_html(commit)
        ));
    }
    html.push_str("</tr></thead><tbody>");
    for name in &case_names {
        html.push_str(&format!("<tr><td>{}</td>", escape_html(name)));
        for entry in &entries {
            let cases = cases_of(entry).unwrap_or(&[]);
            match find_case(cases, name) {
                Some(case) => {
                    let ms = case.get("median_ms").and_then(Value::as_f64).unwrap_or(0.0);
                    let ok = case
                        .get("correctness")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                        && case
                            .get("workload_ok")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                    let style = if ok { "" } else { " style=\"color:#b00020\"" };
                    html.push_str(&format!("<td{style}>{ms:.3} ms</td>"));
                }
                None => html.push_str("<td>-</td>"),
            }
        }
        html.push_str("</tr>");
    }
    html.push_str("</tbody></table></body></html>");
    std::fs::write(&output, html).map_err(|e| format!("写入报告失败: {e}"))?;

    eprintln!(
        "已生成 {}（{} 条历史记录，{} 个 case）",
        output.display(),
        entries.len(),
        case_names.len()
    );
    let latest = entries.last();
    let latest_cases: Vec<Value> = latest
        .and_then(|e| cases_of(e).ok())
        .unwrap_or(&[])
        .iter()
        .map(|case| {
            json!({
                "case": case.get("case").cloned().unwrap_or(Value::Null),
                "median_ms": case.get("median_ms").cloned().unwrap_or(Value::Null),
                "workload": case.get("workload").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    Ok(json!({
        "schema": 1,
        "command": "report",
        "history": history_file.display().to_string(),
        "output": output.display().to_string(),
        "entries": entries.len(),
        "cases": case_names,
        "latest": latest_cases,
        "ok": true,
    }))
}
