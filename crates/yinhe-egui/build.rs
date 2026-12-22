use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    #[cfg(target_os = "windows")]
    {
        embed_resource::compile("icon.rc", embed_resource::NONE);
    }

    let manifest_dir = PathBuf::from(
        std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| env!("CARGO_MANIFEST_DIR").into()),
    );
    let root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or(manifest_dir);
    println!(
        "cargo:rerun-if-changed={}",
        root.join("Cargo.toml").display()
    );

    // 提交数/短哈希随 git 变化：盯住 HEAD 与当前分支引用，
    // 保证本地 `cargo xtask app` 在提交后自动拿到最新 Build。
    if let Some(git_dir) = git(&root, &["rev-parse", "--git-dir"]).map(PathBuf::from) {
        let git_dir = if git_dir.is_absolute() {
            git_dir
        } else {
            root.join(git_dir)
        };
        watch(&git_dir.join("HEAD"));
        if let Ok(head) = fs::read_to_string(git_dir.join("HEAD"))
            && let Some(reference) = head.trim().strip_prefix("ref: ")
        {
            watch(&git_dir.join(reference));
        }
        watch(&git_dir.join("packed-refs"));
    }

    let version = workspace_version(&root).unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    let build = git(&root, &["rev-list", "--count", "HEAD"])
        .filter(|s| s.chars().all(|c| c.is_ascii_digit()))
        .unwrap_or_else(|| "0".to_string());
    let commit =
        git(&root, &["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".to_string());

    println!("cargo:rustc-env=YINHE_VERSION={version}");
    println!("cargo:rustc-env=YINHE_BUILD={build}");
    println!("cargo:rustc-env=YINHE_COMMIT={commit}");
}

fn watch(path: &Path) {
    if path.exists() {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}

fn workspace_version(root: &Path) -> Option<String> {
    let text = fs::read_to_string(root.join("Cargo.toml")).ok()?;
    let mut in_workspace_package = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            in_workspace_package = line == "[workspace.package]";
            continue;
        }
        if !in_workspace_package {
            continue;
        }
        if let Some((key, value)) = line.split_once('=')
            && key.trim() == "version"
        {
            let version = value.trim().trim_matches('"').to_string();
            if !version.is_empty() {
                return Some(version);
            }
        }
    }
    None
}

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}
