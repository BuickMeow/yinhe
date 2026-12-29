mod version_shared {
    include!("version_shared.rs");
}

use std::fs;
use std::path::{Path, PathBuf};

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
        .unwrap_or_else(|| manifest_dir.clone());
    println!(
        "cargo:rerun-if-changed={}",
        root.join("Cargo.toml").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        manifest_dir.join("version_shared.rs").display()
    );

    // 提交数/短哈希随 git 变化：盯住 HEAD 与当前分支引用，
    // 保证本地 `cargo xtask app` 在提交后自动拿到最新 Build。
    if let Some(git_dir) =
        version_shared::git_output(&root, &["rev-parse", "--git-dir"]).map(PathBuf::from)
    {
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

    // 两个包均 version.workspace = true：Cargo 已注入根 [workspace.package] 版本，
    // 无需再解析根 Cargo.toml 维护第二份规则。
    let version = env!("CARGO_PKG_VERSION");
    let build = version_shared::git_build(&root);
    let commit = version_shared::git_short_commit(&root);

    println!("cargo:rustc-env=YINHE_VERSION={version}");
    println!("cargo:rustc-env=YINHE_BUILD={build}");
    println!("cargo:rustc-env=YINHE_COMMIT={commit}");
}

fn watch(path: &Path) {
    if path.exists() {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}
