//! 仓库级可选 Git hooks：pre-commit 快检与 pre-push 专项。
//!
//! 只写入 `.git/hooks`（或 `git rev-parse --git-path hooks`）中的 guard 自有文件；
//! 不覆盖用户已有 hook，不修改 `core.hooksPath` 或全局 Git 配置，不自动安装到当前仓库。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const MARKER: &str = "# yinhe-guard-hook:";

const HOOKS: [(&str, &str); 2] = [
    (
        "pre-commit",
        "#!/bin/sh\n# yinhe-guard-hook: pre-commit\n# 由 cargo xtask guard hooks install 生成；卸载用 cargo xtask guard hooks uninstall pre-commit\nexec cargo xtask guard --staged --hook pre-commit\n",
    ),
    (
        "pre-push",
        "#!/bin/sh\n# yinhe-guard-hook: pre-push\n# 由 cargo xtask guard hooks install 生成；卸载用 cargo xtask guard hooks uninstall pre-push\nexec cargo xtask guard --hook pre-push\n",
    ),
];

pub fn run(args: &[String]) -> ExitCode {
    let Some(action) = args.first().map(String::as_str) else {
        print_help();
        return ExitCode::from(2);
    };
    if matches!(action, "help" | "-h" | "--help") {
        print_help();
        return ExitCode::SUCCESS;
    }
    let selector = args.get(1).map(String::as_str).unwrap_or("all");
    let selected: Vec<(&str, &str)> = match selector {
        "all" => HOOKS.to_vec(),
        "pre-commit" => vec![HOOKS[0]],
        "pre-push" => vec![HOOKS[1]],
        other => {
            eprintln!("未知 hook: {other}（可选 pre-commit / pre-push / all）");
            return ExitCode::from(2);
        }
    };
    if args.len() > 2 {
        eprintln!("未知参数: {}（--help 看用法）", args[2]);
        return ExitCode::from(2);
    }
    let root = match repo_root() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("guard hooks: {e}");
            return ExitCode::from(2);
        }
    };
    let hooks_dir = match hooks_dir(&root) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("guard hooks: {e}");
            return ExitCode::from(2);
        }
    };
    let hooks_path_conflict = configured_hooks_path(&root);
    match action {
        "status" => status(&root, &hooks_dir, hooks_path_conflict.as_deref()),
        "install" => install(&hooks_dir, &selected, hooks_path_conflict.as_deref()),
        "uninstall" => uninstall(&hooks_dir, &selected),
        other => {
            eprintln!("未知 guard hooks 动作: {other}（status / install / uninstall）");
            ExitCode::from(2)
        }
    }
}

fn print_help() {
    println!(
        "cargo xtask guard hooks <status|install|uninstall> [pre-commit|pre-push|all]\n\n  \
         仓库级可选 Git hooks：pre-commit 只跑文档/格式/分层快检，pre-push 按实际推送区间运行完整选测。\n  \
         不会覆盖已有用户 hook；检测到非 guard hook 或 core.hooksPath 时拒绝安装并提示冲突。\n  \
         不会修改全局 Git 配置，也不会自动安装到当前仓库；请在临时仓库验证后再按需手动安装。"
    );
}

fn repo_root() -> Result<PathBuf, String> {
    let out = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .map_err(|e| format!("执行 git 失败: {e}"))?;
    if !out.status.success() {
        return Err("当前目录不在 Git 仓库中".into());
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() {
        return Err("无法确定 Git 仓库根目录".into());
    }
    Ok(PathBuf::from(text))
}

fn hooks_dir(root: &Path) -> Result<PathBuf, String> {
    let out = Command::new("git")
        .current_dir(root)
        .args(["rev-parse", "--git-path", "hooks"])
        .output()
        .map_err(|e| format!("执行 git rev-parse --git-path hooks 失败: {e}"))?;
    if !out.status.success() {
        return Err("无法定位 Git hooks 目录".into());
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() {
        return Err("Git hooks 目录为空".into());
    }
    let p = PathBuf::from(text);
    Ok(if p.is_absolute() { p } else { root.join(p) })
}

fn configured_hooks_path(root: &Path) -> Option<String> {
    let out = Command::new("git")
        .current_dir(root)
        .args(["config", "--get", "core.hooksPath"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

fn hook_state(path: &Path, name: &str) -> &'static str {
    match fs::read_to_string(path) {
        Ok(text) if text.contains(&format!("{MARKER} {name}")) => "guard-managed",
        Ok(_) => "conflict",
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "absent",
        Err(_) => "unreadable",
    }
}

fn status(root: &Path, dir: &Path, hooks_path_conflict: Option<&str>) -> ExitCode {
    println!("仓库: {}", root.display());
    println!("hooks 目录: {}", dir.display());
    if let Some(p) = hooks_path_conflict {
        println!(
            "冲突：已设置 core.hooksPath={p}；guard 不会修改 Git 配置，请手动接入或先移除该配置"
        );
    }
    let mut conflict = false;
    for (name, _) in HOOKS {
        let path = dir.join(name);
        let state = hook_state(&path, name);
        let label = match state {
            "guard-managed" => "已安装（guard 管理）",
            "conflict" => {
                conflict = true;
                "冲突（已有非 guard hook，未覆盖）"
            }
            "absent" => "未安装",
            _ => "无法读取",
        };
        println!("  {name}: {label} — {}", path.display());
    }
    if hooks_path_conflict.is_some() || conflict {
        println!("存在冲突；install 会拒绝写入，需手动处理已有 hook 或 hooksPath");
    }
    ExitCode::SUCCESS
}

fn install(dir: &Path, selected: &[(&str, &str)], hooks_path_conflict: Option<&str>) -> ExitCode {
    if let Some(p) = hooks_path_conflict {
        eprintln!(
            "安装被拒绝：已设置 core.hooksPath={p}；guard 不修改 Git 配置，也不会把 hook 写到错误目录。"
        );
        return ExitCode::FAILURE;
    }
    let mut conflicts = Vec::new();
    for (name, _) in selected {
        let path = dir.join(name);
        let state = hook_state(&path, name);
        if state != "absent" && state != "guard-managed" {
            conflicts.push(format!(
                "{name}: 已存在非 guard 管理的 hook — {}",
                path.display()
            ));
        }
    }
    if !conflicts.is_empty() {
        eprintln!("安装被拒绝：检测到已有 hook 冲突（不会自动覆盖）:");
        for c in conflicts {
            eprintln!("  - {c}");
        }
        eprintln!("请手动删除/迁移已有 hook，或把 cargo xtask guard 调用合并进现有 hook。");
        return ExitCode::FAILURE;
    }
    if let Err(e) = fs::create_dir_all(dir) {
        eprintln!("创建 hooks 目录失败 {}: {e}", dir.display());
        return ExitCode::FAILURE;
    }
    for (name, body) in selected {
        let path = dir.join(name);
        if let Err(e) = fs::write(&path, body) {
            eprintln!("写入 hook 失败 {}: {e}", path.display());
            return ExitCode::FAILURE;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Err(e) = fs::set_permissions(&path, fs::Permissions::from_mode(0o755)) {
                eprintln!("设置 hook 可执行权限失败 {}: {e}", path.display());
                return ExitCode::FAILURE;
            }
        }
        println!("已安装 {name}: {}", path.display());
    }
    println!(
        "提示：只写入仓库级 .git/hooks；不修改全局配置，不自动推送代码。跳过检查可用 git commit --no-verify / git push --no-verify（需自行承担风险）。"
    );
    ExitCode::SUCCESS
}

fn uninstall(dir: &Path, selected: &[(&str, &str)]) -> ExitCode {
    let mut conflicts = Vec::new();
    for (name, _) in selected {
        let path = dir.join(name);
        match hook_state(&path, name) {
            "guard-managed" | "absent" => {}
            _ => conflicts.push(format!("{name}: 非 guard 管理的 hook — {}", path.display())),
        }
    }
    if !conflicts.is_empty() {
        eprintln!("卸载被拒绝：检测到非 guard 管理的 hook（不会删除用户文件）:");
        for c in conflicts {
            eprintln!("  - {c}");
        }
        return ExitCode::FAILURE;
    }
    for (name, _) in selected {
        let path = dir.join(name);
        match hook_state(&path, name) {
            "guard-managed" => match fs::remove_file(&path) {
                Ok(()) => println!("已卸载 {name}: {}", path.display()),
                Err(e) => {
                    eprintln!("删除 hook 失败 {}: {e}", path.display());
                    return ExitCode::FAILURE;
                }
            },
            "absent" => println!("{name}: 未安装，无需卸载"),
            _ => {}
        }
    }
    ExitCode::SUCCESS
}
