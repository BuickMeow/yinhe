//! guard 的 Git 差异范围与快照信息。
//!
//! 所有命令只读：不使用 stash / reset / checkout / write-tree，不触碰其他会话的
//! 暂存区和工作树。混合暂存只在报告中标记污染，由调用方决定是否阻止执行。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use super::ScopeMode;

pub const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ChangeStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
    Other,
}

impl ChangeStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Added => "A",
            Self::Modified => "M",
            Self::Deleted => "D",
            Self::Renamed => "R",
            Self::Copied => "C",
            Self::TypeChanged => "T",
            Self::Other => "?",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    Staged,
    Unstaged,
    Untracked,
}

impl Origin {
    pub fn label(self) -> &'static str {
        match self {
            Self::Staged => "已暂存",
            Self::Unstaged => "未暂存",
            Self::Untracked => "未跟踪",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub old_path: Option<String>,
    pub status: ChangeStatus,
    pub raw_status: String,
    pub origins: BTreeSet<Origin>,
}

impl Change {
    pub fn describe(&self) -> String {
        match &self.old_path {
            Some(old) if old != &self.path => {
                format!("{} {} -> {}", self.status.label(), old, self.path)
            }
            _ => format!("{} {}", self.status.label(), self.path),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SnapshotInfo {
    /// `worktree` / `index` / `commit`
    pub expected: String,
    pub actual: String,
    pub dirty_paths: Vec<String>,
    pub untracked: Vec<String>,
    pub polluted: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Scope {
    pub mode: ScopeMode,
    pub base_sha: Option<String>,
    pub head_sha: Option<String>,
    pub merge_base: Option<String>,
    pub base_endpoint: String,
    pub head_endpoint: String,
    pub changes: Vec<Change>,
    pub snapshot: SnapshotInfo,
    pub diff_check_args: Vec<String>,
    pub warnings: Vec<String>,
}

impl Scope {
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// 规则匹配路径：重命名同时包含新旧路径，删除保留原路径。
    pub fn touched_paths(&self) -> BTreeMap<String, Vec<String>> {
        let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for ch in &self.changes {
            let origin_labels: Vec<&str> = ch.origins.iter().map(|o| o.label()).collect();
            let origin_text = if origin_labels.is_empty() {
                String::new()
            } else {
                format!("（{}）", origin_labels.join("/"))
            };
            if let Some(old) = &ch.old_path
                && old != &ch.path
            {
                out.entry(old.clone())
                    .or_default()
                    .push(format!("重命名旧路径 → {} {}", ch.path, origin_text));
            }
            out.entry(ch.path.clone()).or_default().push(format!(
                "{}{}",
                ch.describe(),
                origin_text
            ));
        }
        out
    }

    /// 规则范围里出现的文档路径（跳过删除项）。
    pub fn existing_doc_paths(&self, root: &Path) -> Vec<String> {
        let mut out = BTreeSet::new();
        for ch in &self.changes {
            if ch.status == ChangeStatus::Deleted {
                continue;
            }
            if is_markdown(&ch.path) && root.join(&ch.path).is_file() {
                out.insert(ch.path.clone());
            }
        }
        out.into_iter().collect()
    }
}

pub fn is_markdown(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".md")
}

pub fn repo_root_from_cwd(cwd: &Path) -> Result<PathBuf, String> {
    let out = git_output(cwd, &["rev-parse", "--show-toplevel"])?;
    let text = String::from_utf8_lossy(&out).trim().to_string();
    if text.is_empty() {
        return Err("无法确定 Git 仓库根目录（git rev-parse --show-toplevel 为空）".into());
    }
    Ok(PathBuf::from(text))
}

fn git_output(cwd: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .output()
        .map_err(|e| format!("执行 git {} 失败: {e}", args.join(" ")))?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(format!("git {} 失败: {err}", args.join(" ")))
    }
}

fn git_stdout_text(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let out = git_output(cwd, args)?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

fn resolve_commit(cwd: &Path, rev: &str) -> Option<String> {
    git_output(
        cwd,
        &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
    )
    .ok()
    .map(|b| String::from_utf8_lossy(&b).trim().to_string())
    .filter(|s| !s.is_empty())
}

fn current_head(cwd: &Path) -> Option<String> {
    resolve_commit(cwd, "HEAD")
}

fn is_shallow(cwd: &Path) -> bool {
    git_stdout_text(cwd, &["rev-parse", "--is-shallow-repository"])
        .map(|s| s == "true")
        .unwrap_or(false)
}

fn is_zero_oid(s: &str) -> bool {
    s.len() >= 7 && s.chars().all(|c| c == '0')
}

fn untracked_files(cwd: &Path) -> Result<Vec<String>, String> {
    let out = git_output(cwd, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    Ok(parse_nul_paths(&out))
}

fn dirty_worktree_paths(cwd: &Path) -> Result<Vec<String>, String> {
    // 相对 HEAD 的全部未提交差异（已暂存 + 未暂存 + 未跟踪），用于 --base 快照污染检测。
    let mut out = Vec::new();
    let unstaged = git_output(cwd, &["diff", "--name-only", "-z"])?;
    out.extend(parse_nul_paths(&unstaged));
    let staged = git_output(cwd, &["diff", "--cached", "--name-only", "-z"])?;
    for p in parse_nul_paths(&staged) {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    for p in untracked_files(cwd)? {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out.sort();
    Ok(out)
}

fn staged_pollution_paths(cwd: &Path) -> Result<Vec<String>, String> {
    // 相对 index 的工作树差异：未暂存修改 + 未跟踪文件；已暂存内容属于索引快照本身。
    let mut out = Vec::new();
    let unstaged = git_output(cwd, &["diff", "--name-only", "-z"])?;
    out.extend(parse_nul_paths(&unstaged));
    for p in untracked_files(cwd)? {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out.sort();
    Ok(out)
}

pub fn collect_scope(
    root: &Path,
    mode: ScopeMode,
    base_arg: Option<&str>,
) -> Result<Scope, String> {
    match mode {
        ScopeMode::Worktree => collect_worktree(root),
        ScopeMode::Staged => collect_staged(root),
        ScopeMode::Base => {
            let base = base_arg.ok_or_else(|| "--base 需要提交基点".to_string())?;
            collect_base(root, base)
        }
    }
}

fn collect_worktree(root: &Path) -> Result<Scope, String> {
    let head = current_head(root);
    let base_endpoint = head
        .clone()
        .unwrap_or_else(|| format!("空树 {EMPTY_TREE}（尚无提交）"));
    let mut changes: BTreeMap<(String, Option<String>), Change> = BTreeMap::new();

    // 已暂存：HEAD/空树 → index。
    let staged = git_output(root, &["diff", "--cached", "--name-status", "-z", "-M"])?;
    merge_changes(&mut changes, parse_name_status(&staged)?, Origin::Staged);

    // 未暂存：index → 工作树。
    let unstaged = git_output(root, &["diff", "--name-status", "-z", "-M"])?;
    merge_changes(
        &mut changes,
        parse_name_status(&unstaged)?,
        Origin::Unstaged,
    );

    // 未跟踪。
    for p in untracked_files(root)? {
        add_simple_change(
            &mut changes,
            p,
            ChangeStatus::Added,
            "?".to_string(),
            Origin::Untracked,
        );
    }

    let untracked = untracked_files(root)?;
    let snapshot = SnapshotInfo {
        expected: "worktree".into(),
        actual: "worktree".into(),
        dirty_paths: Vec::new(),
        untracked,
        polluted: false,
        reason: None,
    };

    let diff_check_args = if head.is_some() {
        vec!["diff".into(), "HEAD".into(), "--check".into()]
    } else {
        vec!["diff".into(), "--cached".into(), "--check".into()]
    };

    Ok(Scope {
        mode: ScopeMode::Worktree,
        base_sha: head.clone(),
        head_sha: head,
        merge_base: None,
        base_endpoint,
        head_endpoint: "工作树（已暂存 + 未暂存 + 未跟踪）".into(),
        changes: sorted_changes(changes),
        snapshot,
        diff_check_args,
        warnings: Vec::new(),
    })
}

fn collect_staged(root: &Path) -> Result<Scope, String> {
    let head = current_head(root);
    let base_endpoint = head
        .clone()
        .unwrap_or_else(|| format!("空树 {EMPTY_TREE}（尚无提交）"));
    let out = git_output(root, &["diff", "--cached", "--name-status", "-z", "-M"])?;
    let mut changes = BTreeMap::new();
    merge_changes(&mut changes, parse_name_status(&out)?, Origin::Staged);

    let dirty_paths = staged_pollution_paths(root)?;
    let untracked = untracked_files(root)?;
    let polluted = !dirty_paths.is_empty();
    let snapshot = SnapshotInfo {
        expected: "index".into(),
        actual: if polluted {
            "worktree".into()
        } else {
            "index".into()
        },
        dirty_paths: dirty_paths.clone(),
        untracked,
        polluted,
        reason: if polluted {
            Some(format!(
                "暂存区与工作树不一致，工作树含 {} 个未暂存/未跟踪变更；运行结果不能代表暂存快照",
                dirty_paths.len()
            ))
        } else {
            None
        },
    };

    Ok(Scope {
        mode: ScopeMode::Staged,
        base_sha: head.clone(),
        head_sha: None,
        merge_base: None,
        base_endpoint,
        head_endpoint: "暂存区（index）".into(),
        changes: sorted_changes(changes),
        snapshot,
        diff_check_args: vec!["diff".into(), "--cached".into(), "--check".into()],
        warnings: Vec::new(),
    })
}

fn collect_base(root: &Path, base: &str) -> Result<Scope, String> {
    if base.is_empty() {
        return Err("--base 不能为空".into());
    }
    if base.starts_with('-') {
        return Err(format!("非法基点 {base:?}：不能以 '-' 开头"));
    }
    let head = current_head(root).ok_or_else(|| {
        "仓库尚无提交，无法用 --base 比较；请用 --staged 或默认工作树范围".to_string()
    })?;

    let mut warnings = Vec::new();
    let (base_resolved, merge_base) = if is_zero_oid(base) {
        warnings.push("基点是全零提交，按首个提交（空树）处理".into());
        (None, EMPTY_TREE.to_string())
    } else {
        let Some(resolved) = resolve_commit(root, base) else {
            let shallow_hint = if is_shallow(root) {
                "；当前是浅克隆，请先 git fetch --unshallow 或 fetch 基点提交"
            } else {
                ""
            };
            return Err(format!("找不到基点提交 {base:?}{shallow_hint}"));
        };
        let mb_out = Command::new("git")
            .current_dir(root)
            .args(["merge-base", &resolved, &head])
            .output()
            .map_err(|e| format!("执行 git merge-base 失败: {e}"))?;
        if !mb_out.status.success() {
            if is_shallow(root) {
                return Err(format!(
                    "浅克隆找不到 {base} 与 HEAD 的合并基点；请 git fetch --unshallow 或 fetch 完整历史"
                ));
            }
            let err = String::from_utf8_lossy(&mb_out.stderr).trim().to_string();
            return Err(format!("找不到 {base} 与 HEAD 的合并基点: {err}"));
        }
        let mb = String::from_utf8_lossy(&mb_out.stdout).trim().to_string();
        (Some(resolved), mb)
    };

    let out = git_output(
        root,
        &["diff", "--name-status", "-z", "-M", &merge_base, &head],
    )?;
    let mut changes = BTreeMap::new();
    merge_changes(&mut changes, parse_name_status(&out)?, Origin::Staged);

    let dirty_paths = dirty_worktree_paths(root)?;
    let untracked = untracked_files(root)?;
    let polluted = !dirty_paths.is_empty();
    let snapshot = SnapshotInfo {
        expected: "commit".into(),
        actual: if polluted {
            "worktree".into()
        } else {
            "commit".into()
        },
        dirty_paths: dirty_paths.clone(),
        untracked,
        polluted,
        reason: if polluted {
            Some(format!(
                "工作树含 {} 个未提交变更，实际运行快照不是 {}..HEAD；CI 会对提交复验",
                dirty_paths.len(),
                short(&merge_base)
            ))
        } else {
            None
        },
    };

    let base_sha_display = base_resolved
        .clone()
        .unwrap_or_else(|| EMPTY_TREE.to_string());
    Ok(Scope {
        mode: ScopeMode::Base,
        base_sha: base_resolved,
        head_sha: Some(head.clone()),
        merge_base: Some(merge_base.clone()),
        base_endpoint: format!("{}（请求基点 {} 的合并基点）", merge_base, base_sha_display),
        head_endpoint: head,
        changes: sorted_changes(changes),
        snapshot,
        diff_check_args: vec!["diff".into(), merge_base, "HEAD".into(), "--check".into()],
        warnings,
    })
}

/// pre-push 需要一次检查多条引用更新；这里只解析并返回 (base, head) 列表。
pub fn parse_pre_push_lines(input: &str) -> Vec<PushRange> {
    let mut out = Vec::new();
    for line in input.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 4 {
            continue;
        }
        let local_ref = parts[0];
        let local_sha = parts[1];
        let remote_ref = parts[2];
        let remote_sha = parts[3];
        if is_zero_oid(local_sha) {
            continue; // 删除远端引用
        }
        out.push(PushRange {
            local_ref: local_ref.to_string(),
            remote_ref: remote_ref.to_string(),
            local_sha: local_sha.to_string(),
            remote_sha: remote_sha.to_string(),
        });
    }
    out
}

#[derive(Debug, Clone)]
pub struct PushRange {
    pub local_ref: String,
    pub remote_ref: String,
    pub local_sha: String,
    pub remote_sha: String,
}

pub fn collect_scope_for_push_range(root: &Path, range: &PushRange) -> Result<Scope, String> {
    let base = if is_zero_oid(&range.remote_sha) {
        // 新引用：用远端默认分支/远端跟踪分支的合并基点；找不到则按该引用根提交。
        let remote_branch = range
            .remote_ref
            .strip_prefix("refs/heads/")
            .unwrap_or(&range.remote_ref);
        let mut candidates = vec![
            format!("refs/remotes/origin/{remote_branch}"),
            "refs/remotes/origin/HEAD".to_string(),
            "refs/remotes/origin/master".to_string(),
            "refs/remotes/origin/main".to_string(),
        ];
        candidates.dedup();
        let mut base = None;
        for cand in &candidates {
            if let Some(cand_sha) = resolve_commit(root, cand)
                && let Ok(mb) = git_stdout_text(root, &["merge-base", &range.local_sha, &cand_sha])
            {
                base = Some(mb);
                break;
            }
        }
        // 找不到远端分支历史时按全部历史（空树）检查，不能悄悄当成无改动。
        base.unwrap_or_else(|| EMPTY_TREE.to_string())
    } else {
        range.remote_sha.clone()
    };
    let mut scope = collect_range(root, &base, &range.local_sha)?;
    scope.head_endpoint = format!("{}（推送 {}）", range.local_sha, range.local_ref);
    // 实际执行仍在当前 checkout；与推送提交不一致时明确标记污染。
    let checkout_head = current_head(root).unwrap_or_default();
    if checkout_head != range.local_sha {
        scope.snapshot.polluted = true;
        let reason = format!(
            "当前 checkout HEAD 为 {}，与待推送提交 {} 不一致；不能拿当前工作树结果冒充推送快照",
            short(&checkout_head),
            short(&range.local_sha)
        );
        scope.snapshot.reason = Some(reason);
        scope.snapshot.actual = "worktree（非待推送提交）".into();
    } else if scope.snapshot.polluted {
        scope.snapshot.reason = Some(format!(
            "{}（推送快照 {}）",
            scope.snapshot.reason.clone().unwrap_or_default(),
            short(&range.local_sha)
        ));
    }
    Ok(scope)
}

/// 显式 base..head 区间（pre-push 用），避免和当前 HEAD 做 merge-base。
fn collect_range(root: &Path, base: &str, head: &str) -> Result<Scope, String> {
    let base_arg = if is_zero_oid(base) { EMPTY_TREE } else { base };
    let base_commit =
        if base_arg == EMPTY_TREE {
            None
        } else {
            Some(resolve_commit(root, base_arg).ok_or_else(|| {
                format!("找不到推送基点提交 {base_arg:?}（浅克隆请 fetch 完整历史）")
            })?)
        };
    let head_commit =
        resolve_commit(root, head).ok_or_else(|| format!("找不到待推送提交 {head:?}"))?;
    let out = git_output(
        root,
        &["diff", "--name-status", "-z", "-M", base_arg, &head_commit],
    )?;
    let mut changes = BTreeMap::new();
    merge_changes(&mut changes, parse_name_status(&out)?, Origin::Staged);
    let dirty_paths = dirty_worktree_paths(root)?;
    let untracked = untracked_files(root)?;
    let polluted = !dirty_paths.is_empty();
    let checkout_head = current_head(root).unwrap_or_default();
    let snapshot = SnapshotInfo {
        expected: "commit".into(),
        actual: if polluted {
            "worktree".into()
        } else {
            "commit".into()
        },
        dirty_paths: dirty_paths.clone(),
        untracked,
        polluted,
        reason: if polluted {
            Some(format!(
                "工作树含 {} 个未提交变更，实际运行快照不是 {}..{}",
                dirty_paths.len(),
                short(base_arg),
                short(&head_commit)
            ))
        } else {
            None
        },
    };
    Ok(Scope {
        mode: ScopeMode::Base,
        base_sha: base_commit,
        head_sha: Some(head_commit.clone()),
        merge_base: Some(base_arg.to_string()),
        base_endpoint: format!("{}（推送区间基点）", short(base_arg)),
        head_endpoint: head_commit,
        changes: sorted_changes(changes),
        snapshot,
        diff_check_args: vec![
            "diff".into(),
            base_arg.to_string(),
            head.to_string(),
            "--check".into(),
        ],
        warnings: if checkout_head.is_empty() {
            vec!["无法读取当前 checkout HEAD".into()]
        } else {
            Vec::new()
        },
    })
}

pub fn short(sha: &str) -> String {
    if sha.len() > 12 {
        sha[..12].to_string()
    } else {
        sha.to_string()
    }
}

/// 合并多条推送范围（pre-push 可能一次推多个 ref）。
pub fn merge_scopes(scopes: Vec<Scope>) -> Scope {
    let mut iter = scopes.into_iter();
    let Some(mut merged) = iter.next() else {
        return Scope {
            mode: ScopeMode::Base,
            base_sha: None,
            head_sha: None,
            merge_base: None,
            base_endpoint: String::new(),
            head_endpoint: String::new(),
            changes: Vec::new(),
            snapshot: SnapshotInfo {
                expected: "commit".into(),
                actual: "commit".into(),
                ..Default::default()
            },
            diff_check_args: Vec::new(),
            warnings: Vec::new(),
        };
    };
    let mut change_map: BTreeMap<(String, Option<String>), Change> = BTreeMap::new();
    for ch in merged.changes.clone() {
        change_map.insert((ch.path.clone(), ch.old_path.clone()), ch);
    }
    for other in iter {
        merged.base_endpoint.push_str(" ; ");
        merged.base_endpoint.push_str(&other.base_endpoint);
        merged.head_endpoint.push_str(" ; ");
        merged.head_endpoint.push_str(&other.head_endpoint);
        merged.merge_base = None;
        for w in other.warnings {
            if !merged.warnings.contains(&w) {
                merged.warnings.push(w);
            }
        }
        for ch in other.changes {
            match change_map.get_mut(&(ch.path.clone(), ch.old_path.clone())) {
                Some(existing) => existing.origins.extend(ch.origins),
                None => {
                    change_map.insert((ch.path.clone(), ch.old_path.clone()), ch);
                }
            }
        }
        if other.snapshot.polluted && !merged.snapshot.polluted {
            merged.snapshot.polluted = true;
            merged.snapshot.actual = other.snapshot.actual;
            merged.snapshot.reason = other.snapshot.reason;
        }
        for p in other.snapshot.dirty_paths {
            if !merged.snapshot.dirty_paths.contains(&p) {
                merged.snapshot.dirty_paths.push(p);
            }
        }
        for p in other.snapshot.untracked {
            if !merged.snapshot.untracked.contains(&p) {
                merged.snapshot.untracked.push(p);
            }
        }
    }
    merged.changes = change_map.into_values().collect();
    merged
        .warnings
        .push("本次推送包含多个引用更新，选测路径为各推送区间的并集".into());
    merged
}

fn sorted_changes(map: BTreeMap<(String, Option<String>), Change>) -> Vec<Change> {
    map.into_values().collect()
}

fn add_simple_change(
    map: &mut BTreeMap<(String, Option<String>), Change>,
    path: String,
    status: ChangeStatus,
    raw_status: String,
    origin: Origin,
) {
    let key = (path.clone(), None);
    let entry = map.entry(key).or_insert_with(|| Change {
        path,
        old_path: None,
        status,
        raw_status: raw_status.clone(),
        origins: BTreeSet::new(),
    });
    entry.origins.insert(origin);
}

fn merge_changes(
    map: &mut BTreeMap<(String, Option<String>), Change>,
    parsed: Vec<Change>,
    origin: Origin,
) {
    for mut ch in parsed {
        ch.origins.insert(origin);
        let key = (ch.path.clone(), ch.old_path.clone());
        if let Some(existing) = map.get_mut(&key) {
            existing.origins.extend(ch.origins);
            existing.status = ch.status;
            existing.raw_status = ch.raw_status;
        } else {
            map.insert(key, ch);
        }
    }
}

pub fn parse_nul_paths(bytes: &[u8]) -> Vec<String> {
    bytes
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect()
}

/// 解析 `git diff --name-status -z`。状态与路径以 NUL 分隔；R/C 条目有两个路径。
pub fn parse_name_status(bytes: &[u8]) -> Result<Vec<Change>, String> {
    let tokens: Vec<&[u8]> = bytes.split(|b| *b == 0).collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < tokens.len() {
        let raw = tokens[i];
        i += 1;
        if raw.is_empty() {
            continue;
        }
        let raw_status = String::from_utf8_lossy(raw).into_owned();
        let code = raw_status.chars().next().unwrap_or('?');
        let status = match code {
            'A' => ChangeStatus::Added,
            'M' => ChangeStatus::Modified,
            'D' => ChangeStatus::Deleted,
            'R' => ChangeStatus::Renamed,
            'C' => ChangeStatus::Copied,
            'T' => ChangeStatus::TypeChanged,
            _ => ChangeStatus::Other,
        };
        let next_path = |i: &mut usize| -> Result<String, String> {
            let Some(tok) = tokens.get(*i) else {
                return Err(format!("git diff 输出不完整：状态 {raw_status} 缺少路径"));
            };
            *i += 1;
            Ok(String::from_utf8_lossy(tok).into_owned())
        };
        match status {
            ChangeStatus::Renamed | ChangeStatus::Copied => {
                let old = next_path(&mut i)?;
                let new = next_path(&mut i)?;
                out.push(Change {
                    path: new,
                    old_path: Some(old),
                    status,
                    raw_status: raw_status.clone(),
                    origins: BTreeSet::new(),
                });
            }
            _ => {
                let path = next_path(&mut i)?;
                out.push(Change {
                    path,
                    old_path: None,
                    status,
                    raw_status,
                    origins: BTreeSet::new(),
                });
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_add_modify_delete_rename_and_non_ascii() {
        let bytes = b"A\0new file.rs\0M\0\xe4\xb8\xad\xe6\x96\x87.md\0D\0old.rs\0R100\0old name.rs\0new name.rs\0";
        let parsed = parse_name_status(bytes).expect("parse");
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0].path, "new file.rs");
        assert_eq!(parsed[1].path, "中文.md");
        assert_eq!(parsed[2].status, ChangeStatus::Deleted);
        assert_eq!(parsed[2].path, "old.rs");
        assert_eq!(parsed[3].old_path.as_deref(), Some("old name.rs"));
        assert_eq!(parsed[3].path, "new name.rs");
        assert_eq!(parsed[3].status, ChangeStatus::Renamed);
    }

    #[test]
    fn parses_pre_push_lines_skips_deletes() {
        let input = "refs/heads/main 111 refs/heads/main 222\nrefs/heads/old 0000000000000000000000000000000000000000 refs/heads/old 333\n";
        let r = parse_pre_push_lines(input);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].local_sha, "111");
        assert_eq!(r[0].remote_sha, "222");
    }
}
