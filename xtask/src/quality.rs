//! 只读对照两个提交。统计变化供人工复核，不设行数门槛。
use std::collections::{BTreeMap, BTreeSet};
use std::process::{Command, ExitCode};

fn git(args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .current_dir(crate::cmd::workspace_root())
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "git {} 失败 {}",
            args[0],
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    String::from_utf8(out.stdout).map_err(|e| e.to_string())
}

fn snapshot(rev: &str) -> Result<BTreeMap<String, usize>, String> {
    let id = git(&[
        "rev-parse",
        "--verify",
        "--end-of-options",
        &format!("{rev}^{{commit}}"),
    ])?;
    let id = id.trim();
    let mut stats = BTreeMap::new();
    let mut owners = BTreeSet::new();
    let paths = ["crates/*/src/*.rs", "xtask/src/*.rs", "flutter/lib/*.dart"];
    let counts = git(&["grep", "-c", "^", id, "--", paths[0], paths[1], paths[2]])?;
    for line in counts.lines() {
        let (path, n) = line.rsplit_once(':').ok_or("无法解析 Git 行数")?;
        let n = n.parse::<usize>().map_err(|e| e.to_string())?;
        {
            let path = path
                .strip_prefix(id)
                .unwrap_or(path)
                .trim_start_matches(':');
            stats.insert(format!("文件 {path}"), n);
        }
        *stats.entry("源码行数".to_owned()).or_default() += n;
        *stats.entry("非空文件".to_owned()).or_default() += 1;
    }
    let hits = git(&[
        "grep",
        "-E",
        "^impl [[:alnum:]_]+ \\{|allow\\(clippy::too_many_arguments\\)",
        id,
        "--",
        paths[0],
        paths[1],
    ])?;
    for line in hits.lines() {
        let mut parts = line.splitn(3, ':');
        let [_, Some(path), Some(code)] = [parts.next(), parts.next(), parts.next()] else {
            return Err("无法解析 Git 引用".into());
        };
        if let Some(name) = code
            .strip_prefix("impl ")
            .and_then(|s| s.split_once(" {"))
            .map(|p| p.0)
        {
            let package = path
                .strip_prefix("crates/")
                .unwrap_or(path)
                .split('/')
                .next()
                .unwrap_or(path);
            if owners.insert((path, name)) {
                *stats.entry(format!("impl {package}::{name}")).or_default() += 1;
            }
        } else {
            *stats.entry("多参数豁免行".to_owned()).or_default() += 1;
        }
    }
    Ok(stats)
}

pub fn run(args: &[String]) -> ExitCode {
    let [flag, base] = args else {
        eprintln!("用法 cargo xtask quality --base <提交>");
        return ExitCode::FAILURE;
    };
    if flag != "--base" {
        eprintln!("需要 --base <提交>");
        return ExitCode::FAILURE;
    }
    let (old, new) = match snapshot(base).and_then(|a| snapshot("HEAD").map(|b| (a, b))) {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    println!("{base} → HEAD，仅已提交的 crates/xtask src Rust 与 flutter/lib Dart，含内联测试。");
    println!(
        "文件列出任一端达到 1000 行的路径。impl 只统计发生变化的简单同名实现所在文件数，不代表耦合评分。"
    );
    for key in old.keys().chain(new.keys()).collect::<BTreeSet<_>>() {
        let a = old.get(key).copied().unwrap_or_default();
        let b = new.get(key).copied().unwrap_or_default();
        if key.starts_with("文件 ") && a.max(b) < 1000 {
            continue;
        }
        if a != b || !key.starts_with("impl ") {
            println!("{key}  {a} → {b}  ({:+})", b as i64 - a as i64);
        }
    }
    ExitCode::SUCCESS
}
