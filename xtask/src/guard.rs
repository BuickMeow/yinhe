//! `cargo xtask guard`：自动选择受影响检查并执行，带快照/证据与报告。
//!
//! 用法：
//!   cargo xtask guard                          # 默认工作树（已暂存+未暂存+未跟踪）
//!   cargo xtask guard --plan                   # 只输出选测计划、端点与原因
//!   cargo xtask guard --staged                 # 只检查暂存区快照
//!   cargo xtask guard --base <commit>          # 检查 merge-base(base, HEAD)..HEAD
//!   cargo xtask guard --staged --hook pre-commit
//!   cargo xtask guard --hook pre-push          # 读取 git pre-push stdin 的实际推送区间
//!   cargo xtask guard hooks status|install|uninstall [pre-commit|pre-push|all]

pub mod checks;
mod docs;
mod exec;
mod hooks;
mod json;
mod report;
mod rules;
mod scope;

use std::io::Read;
use std::path::Path;
use std::process::ExitCode;

use crate::workspace::WorkspaceModel;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeMode {
    Worktree,
    Staged,
    Base,
}

struct GuardArgs {
    plan: bool,
    staged: bool,
    base: Option<String>,
    hook: Option<String>,
    profile: Option<String>,
}

pub fn run(args: &[String]) -> ExitCode {
    if args.first().map(String::as_str) == Some("hooks") {
        return hooks::run(&args[1..]);
    }
    if matches!(
        args.first().map(String::as_str),
        Some("help" | "-h" | "--help")
    ) {
        print_help();
        return ExitCode::SUCCESS;
    }
    let parsed = match parse_args(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("guard: {e}\n");
            print_help();
            return ExitCode::from(2);
        }
    };
    match run_inner(parsed) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("guard: {e}");
            ExitCode::from(2)
        }
    }
}

fn parse_args(args: &[String]) -> Result<GuardArgs, String> {
    let mut parsed = GuardArgs {
        plan: false,
        staged: false,
        base: None,
        hook: None,
        profile: None,
    };
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--plan" => parsed.plan = true,
            "--staged" => parsed.staged = true,
            "--base" => {
                let Some(value) = args.get(i + 1) else {
                    return Err("--base 需要提交基点".into());
                };
                if value.starts_with("--") {
                    return Err("--base 需要提交基点，不能是选项".into());
                }
                parsed.base = Some(value.clone());
                i += 1;
            }
            "--hook" => {
                let Some(value) = args.get(i + 1) else {
                    return Err("--hook 需要 pre-commit 或 pre-push".into());
                };
                if !matches!(value.as_str(), "pre-commit" | "pre-push") {
                    return Err(format!(
                        "未知 hook 配置: {value}（可选 pre-commit / pre-push）"
                    ));
                }
                parsed.hook = Some(value.clone());
                i += 1;
            }
            "--profile" => {
                let Some(value) = args.get(i + 1) else {
                    return Err("--profile 需要 full/editor/perf/flutter".into());
                };
                if !matches!(value.as_str(), "full" | "editor" | "perf" | "flutter") {
                    return Err(format!(
                        "未知 profile: {value}（可选 full / editor / perf / flutter）"
                    ));
                }
                parsed.profile = Some(value.clone());
                i += 1;
            }
            other => return Err(format!("未知参数: {other}（--help 看用法）")),
        }
        i += 1;
    }
    if parsed.staged && parsed.base.is_some() {
        return Err("--staged 与 --base 不能同时使用".into());
    }
    if parsed.hook.as_deref() == Some("pre-commit") && parsed.base.is_some() {
        return Err("pre-commit hook 只检查暂存区，不能与 --base 同用".into());
    }
    if parsed.hook.is_some() && parsed.profile.is_some() {
        return Err("--hook 与 --profile 不能同时使用".into());
    }
    Ok(parsed)
}

fn print_help() {
    println!(
        "cargo xtask guard [--plan] [--staged] [--base <commit>] [--hook pre-commit|pre-push]\n\
         或 cargo xtask guard hooks <status|install|uninstall> [pre-commit|pre-push|all]\n\n  \
         默认范围：已暂存 + 未暂存 + 未跟踪的相关源文件（实际运行即当前工作树）。\n  \
         --plan    只展示比较端点、命中的行为、去重后的检查计划与入选原因。\n  \
         --staged  仅按暂存区差异选测；工作树与暂存区不一致时报告污染并拒绝冒充索引快照。\n  \
         --base    显式基点，比较 merge-base(base, HEAD)..HEAD 的已提交区间。\n  \
         --hook pre-commit  fast profile：文档/格式/分层快检（安装在 .git/hooks/pre-commit）。\n  \
         --hook pre-push    从 stdin 读取实际推送区间，完整选测（安装在 .git/hooks/pre-push）。\n  \
         --profile <name>   full/editor/perf/flutter，CI 分工执行同一份选测计划。\n\n  \
         报告写入 target/guard/run-<时间>-<pid>/，包含 report.md、report.json 与日志。\n  \
         状态区分：通过 / 失败 / 受阻 / 未测 / 不适用；零命中、超时、缺样本和设备跳过不会冒充成功。"
    );
}

fn run_inner(args: GuardArgs) -> Result<ExitCode, String> {
    let cwd = std::env::current_dir().map_err(|e| format!("无法读取当前目录: {e}"))?;
    let root = scope::repo_root_from_cwd(&cwd)?;
    let ws = WorkspaceModel::load(&root)?;
    let profile = match args.hook.as_deref() {
        Some("pre-commit") => exec::Profile::Fast,
        _ => match args.profile.as_deref() {
            Some("editor") => exec::Profile::Editor,
            Some("perf") => exec::Profile::Perf,
            Some("flutter") => exec::Profile::Flutter,
            _ => exec::Profile::Full,
        },
    };

    if args.hook.as_deref() == Some("pre-push") {
        return run_pre_push(&root, &ws, args.plan, profile);
    }

    let scope = if args.staged || args.hook.as_deref() == Some("pre-commit") {
        scope::collect_scope(&root, ScopeMode::Staged, None)?
    } else if let Some(base) = &args.base {
        scope::collect_scope(&root, ScopeMode::Base, Some(base))?
    } else {
        scope::collect_scope(&root, ScopeMode::Worktree, None)?
    };

    if args.plan {
        let plan = rules::build_plan(&root, &ws, &scope);
        print_plan(&scope, &plan);
        return Ok(ExitCode::SUCCESS);
    }

    let version = exec::collect_version(&root, &scope);
    if scope.snapshot.polluted {
        let plan = rules::build_plan(&root, &ws, &scope);
        let reason = format!(
            "发现快照不一致/污染：{}；guard 不会自动 stash/清理工作树，也不拿工作树结果冒充索引或提交快照",
            scope
                .snapshot
                .reason
                .clone()
                .unwrap_or_else(|| "未知污染".into())
        );
        let report = exec::blocked_for_snapshot(&root, &scope, &plan, profile, version, &reason)?;
        report::write_report(&report)?;
        report::print_summary(&report);
        return Ok(ExitCode::from(1));
    }

    let plan = rules::build_plan(&root, &ws, &scope);
    print_plan(&scope, &plan);
    let report = exec::execute(&root, &scope, &plan, profile, version)?;
    report::write_report(&report)?;
    report::print_summary(&report);
    Ok(exit_for_status(report.status))
}

fn run_pre_push(
    root: &Path,
    ws: &WorkspaceModel,
    plan_only: bool,
    profile: exec::Profile,
) -> Result<ExitCode, String> {
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .map_err(|e| format!("读取 pre-push stdin 失败: {e}"))?;
    let ranges = scope::parse_pre_push_lines(&input);
    if ranges.is_empty() {
        println!("pre-push: 没有需要检查的引用更新（删除远端引用不运行守卫）");
        return Ok(ExitCode::SUCCESS);
    }
    let mut scopes = Vec::new();
    for range in &ranges {
        scopes.push(scope::collect_scope_for_push_range(root, range)?);
    }
    let scope = if scopes.len() == 1 {
        scopes.pop().expect("one scope")
    } else {
        scope::merge_scopes(scopes)
    };
    if plan_only {
        let plan = rules::build_plan(root, ws, &scope);
        print_plan(&scope, &plan);
        return Ok(ExitCode::SUCCESS);
    }
    let version = exec::collect_version(root, &scope);
    if scope.snapshot.polluted {
        let plan = rules::build_plan(root, ws, &scope);
        let reason = format!(
            "推送快照与当前 checkout 不一致/工作树不干净：{}；guard 不以当前工作树结果冒充推送提交",
            scope
                .snapshot
                .reason
                .clone()
                .unwrap_or_else(|| "未知污染".into())
        );
        let report = exec::blocked_for_snapshot(root, &scope, &plan, profile, version, &reason)?;
        report::write_report(&report)?;
        report::print_summary(&report);
        return Ok(ExitCode::from(1));
    }
    let plan = rules::build_plan(root, ws, &scope);
    print_plan(&scope, &plan);
    let report = exec::execute(root, &scope, &plan, profile, version)?;
    report::write_report(&report)?;
    report::print_summary(&report);
    Ok(exit_for_status(report.status))
}

fn exit_for_status(status: exec::Status) -> ExitCode {
    match status {
        exec::Status::Passed | exec::Status::NotApplicable => ExitCode::SUCCESS,
        _ => ExitCode::from(1),
    }
}

fn print_plan(scope: &scope::Scope, plan: &checks::Plan) {
    println!("guard 选测计划");
    println!(
        "比较端点: {} -> {}",
        scope.base_endpoint, scope.head_endpoint
    );
    println!(
        "实际运行快照: 期望 {}，实际 {}{}",
        scope.snapshot.expected,
        scope.snapshot.actual,
        if scope.snapshot.polluted {
            "（污染）"
        } else {
            ""
        }
    );
    if let Some(reason) = &scope.snapshot.reason {
        println!("快照警告: {reason}");
    }
    for w in &scope.warnings {
        println!("范围警告: {w}");
    }
    println!("变更文件 ({}):", scope.changes.len());
    if scope.changes.is_empty() {
        println!("  (空差异)");
    }
    for ch in &scope.changes {
        let origins: Vec<&str> = ch.origins.iter().map(|o| o.label()).collect();
        println!("  {} （{}）", ch.describe(), origins.join("/"));
    }
    if !plan.hits.is_empty() {
        println!("\n命中的行为:");
        for hit in &plan.hits {
            println!("  - {}：{}", hit.behavior, hit.paths.join(", "));
            println!("    原因: {}", hit.reason);
        }
    }
    println!("\n选测检查 ({}):", plan.items.len());
    if plan.items.is_empty() {
        println!("  (无适用检查：空差异或仅纯文档外的非执行项)");
    }
    for item in &plan.items {
        println!(
            "  - [{}] {} — {}",
            item.requirement.label(),
            item.id,
            item.title
        );
        for reason in &item.reasons {
            println!("      原因: {reason}");
        }
        println!("      命令: {}", item.command_preview());
    }
    if !plan.warnings.is_empty() {
        println!("\n选测警告:");
        for w in &plan.warnings {
            println!("  - {w}");
        }
    }
}
