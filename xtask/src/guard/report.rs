//! guard 报告输出：target/guard/run-*/report.md 与 report.json，并打印摘要。

use std::fmt::Write as _;
use std::fs;

use super::exec::{CommandRecord, Profile, RunReport, Status, TestCounts};
use super::json::escape;
use super::scope::short;

pub fn write_report(report: &RunReport) -> Result<(), String> {
    let dir = &report.report_dir;
    fs::write(dir.join("report.md"), render_markdown(report))
        .map_err(|e| format!("写 report.md 失败: {e}"))?;
    fs::write(dir.join("report.json"), render_json(report))
        .map_err(|e| format!("写 report.json 失败: {e}"))?;
    Ok(())
}

fn status_key(status: Status) -> &'static str {
    match status {
        Status::Passed => "passed",
        Status::Failed => "failed",
        Status::Blocked => "blocked",
        Status::Untested => "untested",
        Status::NotApplicable => "not_applicable",
    }
}

fn render_markdown(r: &RunReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# Yinhe guard 报告\n");
    let _ = writeln!(out, "- 总体状态：**{}**", r.status.label());
    let _ = writeln!(
        out,
        "- 实际版本：{}（branch: {}，仓库状态: {}）",
        r.version
            .head
            .as_deref()
            .map(short)
            .unwrap_or_else(|| "无提交".into()),
        r.version.branch,
        r.version.repo_status
    );
    if let Some(head) = &r.version.head {
        let _ = writeln!(out, "- HEAD：`{head}`");
    }
    let _ = writeln!(out, "- 选测范围：{}", r.mode_label);
    let _ = writeln!(
        out,
        "- 比较端点：`{}` → `{}`",
        r.scope.base_endpoint, r.scope.head_endpoint
    );
    if let Some(mb) = &r.scope.merge_base {
        let _ = writeln!(out, "- 实际合并基点：`{mb}`");
    }
    let _ = writeln!(
        out,
        "- 实际运行快照：期望 {}，实际 {}{}",
        r.scope.snapshot.expected,
        r.scope.snapshot.actual,
        if r.scope.snapshot.polluted {
            "（已污染，未冒充目标快照）"
        } else {
            ""
        }
    );
    if let Some(reason) = &r.scope.snapshot.reason {
        let _ = writeln!(out, "- 快照说明：{reason}");
    }
    let _ = writeln!(
        out,
        "- 执行配置：{}",
        match r.profile {
            Profile::Full => "完整检查",
            Profile::Fast => "pre-commit 快检",
            Profile::Editor => "CI editor 检查（测试/静态）",
            Profile::Perf => "CI perf 基准",
            Profile::Flutter => "CI 移动端 Flutter 检查",
        }
    );
    let _ = writeln!(
        out,
        "- 耗时：构建 {} ms，检查/测试 {} ms（分阶段计时，不混算）",
        r.build_total_ms, r.test_total_ms
    );
    let _ = writeln!(out, "- 报告目录：`{}`", r.report_dir.display());
    if !r.scope.warnings.is_empty() {
        let _ = writeln!(out, "\n## 范围警告");
        for w in &r.scope.warnings {
            let _ = writeln!(out, "- {w}");
        }
    }
    if !r.plan.warnings.is_empty() {
        let _ = writeln!(out, "\n## 选测警告");
        for w in &r.plan.warnings {
            let _ = writeln!(out, "- {w}");
        }
    }

    let _ = writeln!(out, "\n## 差异范围（{} 个文件）", r.scope.changes.len());
    if r.scope.changes.is_empty() {
        let _ = writeln!(out, "- 空差异");
    }
    for ch in &r.scope.changes {
        let origins: Vec<&str> = ch.origins.iter().map(|o| o.label()).collect();
        let _ = writeln!(out, "- `{}`（{}）", ch.describe(), origins.join("/"));
    }

    let _ = writeln!(out, "\n## 命中的行为与入选原因");
    if r.plan.hits.is_empty() {
        let _ = writeln!(out, "- 无");
    }
    for hit in &r.plan.hits {
        let _ = writeln!(
            out,
            "- **{}**（{}）：{}",
            hit.behavior,
            hit.paths.join(", "),
            hit.reason
        );
    }

    let _ = writeln!(out, "\n## 检查结果");
    let _ = writeln!(
        out,
        "| 状态 | 检查 | 类型 | 要求 | 用例数 | 耗时(ms) | 退出码 | 原因 |"
    );
    let _ = writeln!(out, "|---|---|---|---|---|---:|---|---|");
    for item in &r.results {
        let counts = item
            .counts
            .as_ref()
            .map(|c| format!("{} 通过 / {} 失败 / {} 忽略", c.passed, c.failed, c.ignored))
            .unwrap_or_else(|| "-".into());
        let _ = writeln!(
            out,
            "| {} | {} `{}` | {} | {} | {} | {} | {} | {} |",
            item.status.label(),
            item.title,
            item.id,
            item.kind_label,
            item.requirement.label(),
            counts,
            item.duration_ms,
            item.exit_code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "-".into()),
            item.reason.clone().unwrap_or_default().replace('|', "\\|")
        );
    }

    if !r.build_commands.is_empty() {
        let _ = writeln!(out, "\n## 构建阶段");
        for c in &r.build_commands {
            let _ = writeln!(
                out,
                "- {} ms，退出码 {}，`{}`{}",
                c.duration_ms,
                c.exit_code
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "无".into()),
                c.command,
                metric_log(c)
            );
        }
    }

    let _ = writeln!(out, "\n## 命令、用例数与证据");
    for item in &r.results {
        let _ = writeln!(
            out,
            "\n### {} `{}` — {}",
            item.status.label(),
            item.id,
            item.title
        );
        for reason in &item.reasons {
            let _ = writeln!(out, "- 入选原因：{reason}");
        }
        if let Some(reason) = &item.reason {
            let _ = writeln!(out, "- 状态说明：{reason}");
        }
        if let Some(c) = &item.counts {
            let _ = writeln!(
                out,
                "- 用例计数：{} 个套件，{} 通过，{} 失败，{} 忽略，{} 过滤；跳过证据 {} 条",
                c.suites,
                c.passed,
                c.failed,
                c.ignored,
                c.filtered_out,
                c.skip_markers.len()
            );
            for marker in &c.skip_markers {
                let _ = writeln!(out, "  - {marker}");
            }
        }
        if let Some(bench) = &item.bench {
            let _ = writeln!(
                out,
                "- 基准：{} 个用例，ok={}，workload_ok={}，Undo/Redo 零重扫检查 {} 个",
                bench.cases.len(),
                bench.ok,
                bench.workload_ok,
                bench.checked_zero_rescan
            );
            for c in &bench.cases {
                let _ = writeln!(
                    out,
                    "  - {}：median {:.3} ms，correctness={}，workload_ok={}，stats_rescan_notes={}",
                    c.name,
                    c.median_ms,
                    c.correctness,
                    c.workload_ok,
                    c.stats_rescan_notes
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "-".into())
                );
            }
        }
        for cmd in &item.commands {
            let _ = writeln!(
                out,
                "- 命令（{} ms，退出码 {}）：`{}`{}",
                cmd.duration_ms,
                cmd.exit_code
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "无".into()),
                cmd.command,
                metric_log(cmd)
            );
            if let Some(note) = &cmd.note {
                let _ = writeln!(out, "  - 备注：{note}");
            }
        }
    }

    let _ = writeln!(
        out,
        "\n## 限制与未覆盖\n\
         - 设备/样本条件项（GPU、真实 MIDI、SFZ）若缺少环境会标记「未测」，不算通过。\n\
         - 通用 CI 不提供真实 GPU 设备验收与真实 MIDI/SFZ 样本；这些条件项在本机缺失时同样只报告未测。\n\
         - pre-commit 快检只运行文档/格式/分层检查，测试、Clippy 与基准由 pre-push 或 CI 执行。\n\
         - guard 不修改工作树、不自动 stash、不自动覆盖 perf/baseline.json，也不修改全局 Git 配置。"
    );
    out
}

fn metric_log(cmd: &CommandRecord) -> String {
    match &cmd.log_path {
        Some(log) => format!("（日志 `{log}`）"),
        None => String::new(),
    }
}

fn render_json(r: &RunReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{{");
    let _ = writeln!(out, "  \"schema\": 1,");
    let _ = writeln!(out, "  \"generated_unix\": {},", r.generated_unix);
    let _ = writeln!(out, "  \"overall_status\": \"{}\",", status_key(r.status));
    let _ = writeln!(
        out,
        "  \"profile\": \"{}\",",
        match r.profile {
            Profile::Full => "full",
            Profile::Fast => "pre-commit-fast",
            Profile::Editor => "ci-editor",
            Profile::Perf => "ci-perf",
            Profile::Flutter => "ci-flutter",
        }
    );
    let _ = writeln!(out, "  \"mode\": \"{}\",", escape(&r.mode_label));
    let _ = writeln!(out, "  \"version\": {{");
    let _ = writeln!(out, "    \"head\": {},", opt_str(r.version.head.as_deref()));
    let _ = writeln!(out, "    \"branch\": \"{}\",", escape(&r.version.branch));
    let _ = writeln!(
        out,
        "    \"repo_status\": \"{}\",",
        escape(&r.version.repo_status)
    );
    let _ = writeln!(out, "    \"worktree_dirty\": {},", r.version.worktree_dirty);
    let _ = writeln!(out, "    \"index_dirty\": {},", r.version.index_dirty);
    let _ = writeln!(
        out,
        "    \"untracked_count\": {}",
        r.version.untracked_count
    );
    let _ = writeln!(out, "  }},");
    let _ = writeln!(out, "  \"scope\": {{");
    let _ = writeln!(
        out,
        "    \"base\": {},",
        opt_str(r.scope.base_sha.as_deref())
    );
    let _ = writeln!(
        out,
        "    \"head\": {},",
        opt_str(r.scope.head_sha.as_deref())
    );
    let _ = writeln!(
        out,
        "    \"merge_base\": {},",
        opt_str(r.scope.merge_base.as_deref())
    );
    let _ = writeln!(
        out,
        "    \"base_endpoint\": \"{}\",",
        escape(&r.scope.base_endpoint)
    );
    let _ = writeln!(
        out,
        "    \"head_endpoint\": \"{}\",",
        escape(&r.scope.head_endpoint)
    );
    let _ = writeln!(out, "    \"snapshot\": {{");
    let _ = writeln!(
        out,
        "      \"expected\": \"{}\",",
        escape(&r.scope.snapshot.expected)
    );
    let _ = writeln!(
        out,
        "      \"actual\": \"{}\",",
        escape(&r.scope.snapshot.actual)
    );
    let _ = writeln!(out, "      \"polluted\": {},", r.scope.snapshot.polluted);
    let _ = writeln!(
        out,
        "      \"reason\": {},",
        opt_str(r.scope.snapshot.reason.as_deref())
    );
    let _ = writeln!(
        out,
        "      \"dirty_paths\": {},",
        json_str_array(&r.scope.snapshot.dirty_paths)
    );
    let _ = writeln!(
        out,
        "      \"untracked\": {}",
        json_str_array(&r.scope.snapshot.untracked)
    );
    let _ = writeln!(out, "    }},");
    let _ = writeln!(
        out,
        "    \"warnings\": {},",
        json_str_array(&r.scope.warnings)
    );
    let _ = writeln!(out, "    \"changes\": [");
    for (i, ch) in r.scope.changes.iter().enumerate() {
        let origins: Vec<String> = ch.origins.iter().map(|o| o.label().to_string()).collect();
        let comma = if i + 1 == r.scope.changes.len() {
            ""
        } else {
            ","
        };
        let _ = writeln!(
            out,
            "      {{\"path\": \"{}\", \"old_path\": {}, \"status\": \"{}\", \"raw_status\": \"{}\", \"origins\": {}}}{comma}",
            escape(&ch.path),
            opt_str(ch.old_path.as_deref()),
            escape(ch.status.label()),
            escape(&ch.raw_status),
            json_str_array(&origins)
        );
    }
    let _ = writeln!(out, "    ]");
    let _ = writeln!(out, "  }},");
    let _ = writeln!(
        out,
        "  \"unknown_paths\": {},",
        json_str_array(&r.plan.unknown_paths)
    );
    let _ = writeln!(out, "  \"warnings\": {},", json_str_array(&r.plan.warnings));
    let _ = writeln!(out, "  \"behaviors\": [");
    for (i, hit) in r.plan.hits.iter().enumerate() {
        let comma = if i + 1 == r.plan.hits.len() { "" } else { "," };
        let _ = writeln!(
            out,
            "    {{\"behavior\": \"{}\", \"reason\": \"{}\", \"paths\": {}}}{comma}",
            escape(&hit.behavior),
            escape(&hit.reason),
            json_str_array(&hit.paths)
        );
    }
    let _ = writeln!(out, "  ],");
    let _ = writeln!(out, "  \"build_total_ms\": {},", r.build_total_ms);
    let _ = writeln!(out, "  \"test_total_ms\": {},", r.test_total_ms);
    let _ = writeln!(out, "  \"build_commands\": [");
    for (i, c) in r.build_commands.iter().enumerate() {
        let comma = if i + 1 == r.build_commands.len() {
            ""
        } else {
            ","
        };
        let _ = writeln!(out, "    {}{comma}", json_command(c));
    }
    let _ = writeln!(out, "  ],");
    let _ = writeln!(out, "  \"checks\": [");
    for (i, item) in r.results.iter().enumerate() {
        let comma = if i + 1 == r.results.len() { "" } else { "," };
        let _ = writeln!(out, "    {{");
        let _ = writeln!(out, "      \"id\": \"{}\",", escape(&item.id));
        let _ = writeln!(out, "      \"title\": \"{}\",", escape(&item.title));
        let _ = writeln!(out, "      \"kind\": \"{}\",", escape(&item.kind_label));
        let _ = writeln!(
            out,
            "      \"requirement\": \"{}\",",
            item.requirement.label()
        );
        let _ = writeln!(out, "      \"status\": \"{}\",", status_key(item.status));
        let _ = writeln!(out, "      \"reasons\": {},", json_str_array(&item.reasons));
        let _ = writeln!(out, "      \"duration_ms\": {},", item.duration_ms);
        let _ = writeln!(
            out,
            "      \"exit_code\": {},",
            item.exit_code
                .map(|v| v.to_string())
                .unwrap_or_else(|| "null".into())
        );
        let _ = writeln!(
            out,
            "      \"reason\": {},",
            opt_str(item.reason.as_deref())
        );
        let _ = writeln!(out, "      \"deferred\": {},", item.deferred);
        let _ = writeln!(out, "      \"commands\": [");
        for (j, c) in item.commands.iter().enumerate() {
            let ccomma = if j + 1 == item.commands.len() {
                ""
            } else {
                ","
            };
            let _ = writeln!(out, "        {}{ccomma}", json_command(c));
        }
        let _ = writeln!(out, "      ],");
        let _ = writeln!(
            out,
            "      \"counts\": {},",
            item.counts
                .as_ref()
                .map(json_counts)
                .unwrap_or_else(|| "null".into())
        );
        let _ = writeln!(
            out,
            "      \"bench\": {}",
            item.bench
                .as_ref()
                .map(json_bench)
                .unwrap_or_else(|| "null".into())
        );
        let _ = writeln!(out, "    }}{comma}");
    }
    let _ = writeln!(out, "  ]");
    let _ = writeln!(out, "}}");
    out
}

fn opt_str(s: Option<&str>) -> String {
    match s {
        Some(s) => format!("\"{}\"", escape(s)),
        None => "null".into(),
    }
}

fn json_str_array(items: &[String]) -> String {
    let mut out = String::from("[");
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push('"');
        out.push_str(&escape(item));
        out.push('"');
    }
    out.push(']');
    out
}

fn json_command(c: &CommandRecord) -> String {
    format!(
        "{{\"phase\": \"{}\", \"name\": \"{}\", \"command\": \"{}\", \"exit_code\": {}, \"timed_out\": {}, \"duration_ms\": {}, \"log\": {}, \"note\": {}}}",
        escape(c.phase),
        escape(&c.name),
        escape(&c.command),
        c.exit_code
            .map(|v| v.to_string())
            .unwrap_or_else(|| "null".into()),
        c.timed_out,
        c.duration_ms,
        opt_str(c.log_path.as_deref()),
        opt_str(c.note.as_deref())
    )
}

fn json_counts(c: &TestCounts) -> String {
    format!(
        "{{\"suites\": {}, \"passed\": {}, \"failed\": {}, \"ignored\": {}, \"filtered_out\": {}, \"skip_markers\": {}}}",
        c.suites,
        c.passed,
        c.failed,
        c.ignored,
        c.filtered_out,
        json_str_array(&c.skip_markers)
    )
}

fn json_bench(b: &super::exec::BenchSummary) -> String {
    let mut cases = String::from("[");
    for (i, c) in b.cases.iter().enumerate() {
        if i > 0 {
            cases.push_str(", ");
        }
        let _ = write!(
            cases,
            "{{\"case\": \"{}\", \"median_ms\": {:.3}, \"correctness\": {}, \"workload_ok\": {}, \"stats_rescan_notes\": {}}}",
            escape(&c.name),
            c.median_ms,
            c.correctness,
            c.workload_ok,
            c.stats_rescan_notes
                .map(|v| v.to_string())
                .unwrap_or_else(|| "null".into())
        );
    }
    cases.push(']');
    format!(
        "{{\"ok\": {}, \"workload_ok\": {}, \"checked_zero_rescan\": {}, \"cases\": {cases}}}",
        b.ok, b.workload_ok, b.checked_zero_rescan
    )
}

pub fn print_summary(report: &RunReport) {
    println!("\n=== guard 结果 ===");
    println!(
        "比较端点: {} -> {}",
        report.scope.base_endpoint, report.scope.head_endpoint
    );
    println!("总体状态: {}", report.status.label());
    for item in &report.results {
        let detail = item.reason.clone().unwrap_or_default();
        let counts = item
            .counts
            .as_ref()
            .map(|c| format!("，{} 通过/{} 失败/{} 忽略", c.passed, c.failed, c.ignored))
            .unwrap_or_default();
        println!(
            "  [{}] {} ({}) — {}{}{}",
            item.status.label(),
            item.id,
            item.requirement.label(),
            item.title,
            counts,
            if detail.is_empty() {
                String::new()
            } else {
                format!("；{detail}")
            }
        );
    }
    println!("报告: {}", report.report_dir.display());
    println!(
        "耗时: 构建 {} ms，检查/测试 {} ms",
        report.build_total_ms, report.test_total_ms
    );
}
