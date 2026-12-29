//! guard CLI 的临时仓库集成反例：混合暂存、重命名删除、非 ASCII、首提交、
//! 错误基点、浅克隆、hooks 冲突与 pre-push 实际推送区间。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static NONCE: AtomicU64 = AtomicU64::new(0);

struct TempRepo {
    dir: PathBuf,
    git_dir: PathBuf,
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl TempRepo {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yinhe-guard-{tag}-{}-{}",
            std::process::id(),
            NONCE.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let git_dir = dir.clone();
        let repo = Self { dir, git_dir };
        repo.git(&["init", "-q"]);
        repo.git(&["config", "user.name", "guard-test"]);
        repo.git(&["config", "user.email", "guard@test.invalid"]);
        repo
    }

    fn dir(&self) -> &Path {
        &self.dir
    }

    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(&self.git_dir)
            .args(args)
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn write(&self, rel: &str, content: &str) {
        let path = self.dir.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }

    fn fixture_workspace(&self) {
        self.write(
            "Cargo.toml",
            "[workspace]\nmembers = [\n    \"crates/yinhe-types\",\n    \"crates/yinhe-core\",\n]\n",
        );
        self.write(
            "crates/yinhe-types/Cargo.toml",
            "[package]\nname = \"yinhe-types\"\nversion = \"0.1.0\"\n",
        );
        self.write("crates/yinhe-types/src/lib.rs", "pub mod note_bucket;\n");
        self.write(
            "crates/yinhe-types/src/note_bucket.rs",
            "pub struct NoteBucket;\n#[cfg(test)]\nmod tests { #[test] fn bucket() {} }\n",
        );
        self.write(
            "crates/yinhe-core/Cargo.toml",
            "[package]\nname = \"yinhe-core\"\nversion = \"0.1.0\"\n\n[dependencies]\nyinhe-types = { path = \"../yinhe-types\" }\n",
        );
        self.write(
            "crates/yinhe-core/src/lib.rs",
            "pub use selection::Selection;\nmod selection;\n",
        );
        self.write(
            "crates/yinhe-core/src/selection.rs",
            "pub struct Selection;\n#[cfg(test)]\nmod tests { #[test] fn selection() {} }\n",
        );
        self.write("docs/README.md", "# docs\n\n[ok](README.md)\n");
        self.write("TODOS.md", "# todos\n");
        self.write(".gitignore", "/target\n");
        self.git(&[
            "add",
            "Cargo.toml",
            "crates",
            "docs",
            "TODOS.md",
            ".gitignore",
        ]);
        self.git(&["commit", "-q", "-m", "base"]);
    }
}

fn run_guard(repo: &Path, args: &[&str], stdin: Option<&str>) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_xtask"));
    cmd.env_remove("CARGO_TARGET_DIR")
        .current_dir(repo)
        .args(args)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn xtask");
    if let Some(input) = stdin {
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
    }
    child.wait_with_output().expect("wait xtask")
}

fn text(out: &Output) -> String {
    format!(
        "STDOUT:\n{}\nSTDERR:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn plan_default_staged_mixed_and_untracked_do_not_fake_index_snapshot() {
    let repo = TempRepo::new("mixed");
    repo.fixture_workspace();
    // 已暂存
    repo.write(
        "crates/yinhe-core/src/selection.rs",
        "pub struct Selection;\n// staged\n",
    );
    repo.git(&["add", "crates/yinhe-core/src/selection.rs"]);
    // 未暂存
    repo.write("docs/README.md", "# docs\n\n[ok](README.md)\nunstaged\n");
    // 未跟踪（非 ASCII）
    repo.write("docs/中文 文档.md", "# 中文\n\n[ok](README.md)\n");

    let out = run_guard(repo.dir(), &["guard", "--plan"], None);
    assert!(out.status.success(), "{}", text(&out));
    let s = text(&out);
    assert!(s.contains("crates/yinhe-core/src/selection.rs"), "{s}");
    assert!(s.contains("docs/README.md"), "{s}");
    assert!(s.contains("docs/中文 文档.md"), "{s}");
    assert!(s.contains("已暂存"), "{s}");
    assert!(s.contains("未暂存"), "{s}");
    assert!(s.contains("未跟踪"), "{s}");
    assert!(s.contains("core-selection"), "{s}");
    assert!(s.contains("docs-links"), "{s}");

    let out = run_guard(repo.dir(), &["guard", "--staged", "--plan"], None);
    assert!(out.status.success(), "{}", text(&out));
    let s = text(&out);
    assert!(s.contains("crates/yinhe-core/src/selection.rs"), "{s}");
    assert!(
        !s.contains("docs/中文 文档.md"),
        "暂存计划不应包含未跟踪文件: {s}"
    );
    assert!(!s.contains("unstaged"), "暂存计划不应包含未暂存内容: {s}");
    assert!(s.contains("污染"), "混合暂存计划应明确报告快照污染: {s}");
    assert!(s.contains("暂存区"), "{s}");
    assert!(s.contains("core-selection"), "{s}");

    // 执行 --staged 不得用工作树结果冒充索引快照，也不得 stash/清理工作树。
    let before = repo.git(&["status", "--porcelain"]);
    let out = run_guard(repo.dir(), &["guard", "--staged"], None);
    assert!(
        !out.status.success(),
        "混合暂存必须阻断而不是冒充成功: {}",
        text(&out)
    );
    let s = text(&out);
    assert!(s.contains("污染") || s.contains("不一致"), "{s}");
    assert_eq!(repo.git(&["status", "--porcelain"]), before);
    assert_eq!(repo.git(&["stash", "list"]), "");
    let reports = repo.dir().join("target/guard");
    assert!(reports.is_dir(), "报告应写入 target/guard");
    let report_dir = fs::read_dir(&reports)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| p.join("report.md").is_file() && p.join("report.json").is_file())
        .expect("report.md/json");
    let report = fs::read_to_string(report_dir.join("report.md")).unwrap();
    assert!(report.contains("受阻"), "{report}");
    assert!(
        report.contains("index") || report.contains("暂存区"),
        "{report}"
    );
}

#[test]
fn staged_rename_delete_and_first_commit_are_handled() {
    let repo = TempRepo::new("rename");
    repo.fixture_workspace();
    repo.git(&[
        "mv",
        "crates/yinhe-core/src/selection.rs",
        "docs/重命名 文档.md",
    ]);
    repo.git(&["rm", "-q", "crates/yinhe-types/src/note_bucket.rs"]);
    let out = run_guard(repo.dir(), &["guard", "--staged", "--plan"], None);
    assert!(out.status.success(), "{}", text(&out));
    let s = text(&out);
    assert!(
        s.contains("R crates/yinhe-core/src/selection.rs -> docs/重命名 文档.md"),
        "应识别重命名: {s}"
    );
    assert!(
        s.contains("core-selection"),
        "重命名旧路径必须触发旧模块检查: {s}"
    );
    assert!(
        s.contains("docs-links"),
        "重命名新路径必须触发文档检查: {s}"
    );
    assert!(s.contains("crates/yinhe-types/src/note_bucket.rs"), "{s}");
    assert!(s.contains("types-note-bucket"), "删除按原路径触发检查: {s}");

    // 尚无首提交的仓库：--staged 以空树为基点。
    let unborn = TempRepo::new("unborn");
    unborn.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\n    \"crates/yinhe-core\",\n]\n",
    );
    unborn.write(
        "crates/yinhe-core/Cargo.toml",
        "[package]\nname = \"yinhe-core\"\nversion = \"0.1.0\"\n",
    );
    unborn.write(
        "crates/yinhe-core/src/selection.rs",
        "pub struct Selection;\n",
    );
    unborn.git(&["add", "Cargo.toml", "crates"]);
    let out = run_guard(unborn.dir(), &["guard", "--staged", "--plan"], None);
    assert!(out.status.success(), "{}", text(&out));
    let s = text(&out);
    assert!(s.contains("空树"), "首提交应报告空树端点: {s}");
    assert!(s.contains("core-selection"), "{s}");
}

#[test]
fn base_requires_valid_commit_reports_empty_diff_and_shallow_limit() {
    let repo = TempRepo::new("base");
    repo.fixture_workspace();
    repo.write(
        "crates/yinhe-core/src/selection.rs",
        "pub struct Selection;\n// second\n",
    );
    repo.git(&["add", "."]);
    repo.git(&["commit", "-q", "-m", "second"]);

    let out = run_guard(repo.dir(), &["guard", "--base", "HEAD", "--plan"], None);
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("空差异"), "{}", text(&out));
    assert!(text(&out).contains("选测检查 (0)"), "{}", text(&out));

    let out = run_guard(
        repo.dir(),
        &["guard", "--base", "NO_SUCH_BASE", "--plan"],
        None,
    );
    assert!(!out.status.success());
    assert!(text(&out).contains("找不到基点提交"), "{}", text(&out));

    let zeros = "0000000000000000000000000000000000000000";
    let out = run_guard(repo.dir(), &["guard", "--base", zeros, "--plan"], None);
    assert!(out.status.success(), "{}", text(&out));
    let s = text(&out);
    assert!(s.contains("空树"), "全零基点应按空树处理: {s}");
    assert!(s.contains("core-selection"), "{s}");

    // 浅克隆无法找到缺失的基点，必须明确报错而不是当成空差异。
    let origin = TempRepo::new("origin");
    origin.fixture_workspace();
    let origin_first = origin.git(&["rev-parse", "HEAD"]);
    origin.write(
        "crates/yinhe-core/src/selection.rs",
        "pub struct Selection;\n// two\n",
    );
    origin.git(&["add", "."]);
    origin.git(&["commit", "-q", "-m", "two"]);

    let shallow = TempRepo::new("shallow");
    let dest = shallow.dir().join("clone");
    let out = Command::new("git")
        .args([
            "clone",
            "-q",
            "--depth",
            "1",
            &format!("file://{}", origin.dir().display()),
            &dest.to_string_lossy(),
        ])
        .output()
        .expect("git clone");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = run_guard(&dest, &["guard", "--base", &origin_first, "--plan"], None);
    assert!(
        !out.status.success(),
        "浅克隆缺失基点应报错: {}",
        text(&out)
    );
    assert!(text(&out).contains("浅克隆"), "{}", text(&out));
}

#[test]
fn hooks_install_conflict_hooks_path_and_uninstall_only_touch_temp_repo() {
    let repo = TempRepo::new("hooks");
    repo.write("Cargo.toml", "[workspace]\nmembers = []\n");
    repo.git(&["add", "."]);
    repo.git(&["commit", "-q", "-m", "init"]);
    let hooks = repo.dir().join(".git/hooks");

    let out = run_guard(repo.dir(), &["guard", "hooks", "status"], None);
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("未安装"), "{}", text(&out));

    let out = run_guard(
        repo.dir(),
        &["guard", "hooks", "install", "pre-commit"],
        None,
    );
    assert!(out.status.success(), "{}", text(&out));
    let pre_commit = hooks.join("pre-commit");
    let content = fs::read_to_string(&pre_commit).unwrap();
    assert!(
        content.contains("yinhe-guard-hook: pre-commit"),
        "{content}"
    );
    assert!(
        content.contains("guard --staged --hook pre-commit"),
        "{content}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_ne!(
            fs::metadata(&pre_commit).unwrap().permissions().mode() & 0o111,
            0
        );
    }
    let out = run_guard(repo.dir(), &["guard", "hooks", "status"], None);
    assert!(text(&out).contains("已安装"), "{}", text(&out));

    let out = run_guard(
        repo.dir(),
        &["guard", "hooks", "uninstall", "pre-commit"],
        None,
    );
    assert!(out.status.success(), "{}", text(&out));
    assert!(!pre_commit.exists());

    // 已有用户 hook：拒绝覆盖，内容保持不变。
    let user_hook = hooks.join("pre-push");
    fs::create_dir_all(&hooks).unwrap();
    fs::write(&user_hook, "#!/bin/sh\necho user-hook\n").unwrap();
    let out = run_guard(repo.dir(), &["guard", "hooks", "install", "pre-push"], None);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("冲突"), "{}", text(&out));
    assert_eq!(
        fs::read_to_string(&user_hook).unwrap(),
        "#!/bin/sh\necho user-hook\n"
    );
    // 卸载也不能删除非 guard hook。
    let out = run_guard(
        repo.dir(),
        &["guard", "hooks", "uninstall", "pre-push"],
        None,
    );
    assert!(!out.status.success());
    assert!(user_hook.exists());
    fs::remove_file(&user_hook).unwrap();

    // core.hooksPath 会绕过 .git/hooks：检测到冲突并拒绝安装，不修改配置。
    repo.git(&["config", "core.hooksPath", "custom-hooks"]);
    let out = run_guard(
        repo.dir(),
        &["guard", "hooks", "install", "pre-commit"],
        None,
    );
    assert!(!out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("core.hooksPath"), "{}", text(&out));
    assert!(!repo.dir().join(".git/hooks/pre-commit").exists());
    assert!(!repo.dir().join("custom-hooks").exists());
    assert_eq!(
        repo.git(&["config", "--get", "core.hooksPath"]),
        "custom-hooks"
    );
    repo.git(&["config", "--unset", "core.hooksPath"]);
}

#[test]
fn pre_push_reads_actual_push_range_from_stdin() {
    let repo = TempRepo::new("prepush");
    repo.fixture_workspace();
    let base = repo.git(&["rev-parse", "HEAD"]);
    repo.write(
        "crates/yinhe-core/src/selection.rs",
        "pub struct Selection;\n// pushed\n",
    );
    repo.git(&["add", "."]);
    repo.git(&["commit", "-q", "-m", "pushed"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    let line = format!("refs/heads/main {head} refs/heads/main {base}\n");
    let out = run_guard(
        repo.dir(),
        &["guard", "--hook", "pre-push", "--plan"],
        Some(&line),
    );
    assert!(out.status.success(), "{}", text(&out));
    let s = text(&out);
    assert!(s.contains("crates/yinhe-core/src/selection.rs"), "{s}");
    assert!(s.contains("core-selection"), "{s}");
    assert!(s.contains(&head), "端点应包含推送提交: {s}");
    assert!(!s.contains("空差异"), "{s}");
}
