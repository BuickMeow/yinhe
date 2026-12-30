//! 仅测试目标使用 syn。守住明确的依赖方向，不对文件或函数长度打分。
use std::{collections::BTreeSet, fs, path::Path, process::Command};
#[path = "support/imports.rs"]
mod paths;
fn imports(src: &str, depth: usize) -> BTreeSet<String> {
    paths::imports(
        &syn::parse_file(src).expect("Rust 源码解析失败"),
        depth,
        false,
    )
}

#[test]
fn production_dependencies_point_inward() {
    let out = Command::new(env!("CARGO"))
        .args(["metadata", "--locked", "--no-deps", "--format-version", "1"])
        .output()
        .expect("cargo metadata");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let meta: serde_json::Value = serde_json::from_slice(&out.stdout).expect("Cargo JSON");
    let packages = meta["packages"].as_array().expect("packages");
    let mut errors = Vec::new();
    for owner in [
        "yinhe-types",
        "yinhe-core",
        "yinhe-editor-core",
        "yinhe-wgpu",
        "yinhe-audio",
        "yinhe-synth",
    ] {
        let pkg = packages.iter().find(|p| p["name"] == owner).expect(owner);
        for dep in pkg["dependencies"].as_array().expect("dependencies") {
            if !dep["kind"].is_null() {
                continue;
            }
            let name = dep["name"].as_str().expect("name");
            let forbidden = matches!(
                name,
                "egui" | "eframe" | "yinhe-egui" | "yinhe-flutter" | "yinhe-cli"
            ) || (owner != "yinhe-wgpu" && matches!(name, "wgpu" | "yinhe-wgpu"))
                || (matches!(owner, "yinhe-types" | "yinhe-core")
                    && name.starts_with("yinhe-")
                    && name != "yinhe-types")
                || (owner != "yinhe-editor-core" && name == "yinhe-editor-core")
                || (owner != "yinhe-audio" && name == "yinhe-audio");
            if forbidden {
                errors.push(format!("{owner} → {name}"));
            }
        }
    }
    assert!(
        errors.is_empty(),
        "核心层反向依赖，改由上层组装或传入数据 {errors:?}"
    );
}

#[test]
fn catches_grouped_aliases_nested_paths_and_calls() {
    let targets = imports(
        r#"
        use crate::{app as shell, dialogs::settings};
        mod child { use super::super::arrange; use super::local; }
        fn draw() { crate::piano_view::draw(); }
        // crate::mix
        const S: &str = "crate::right_panel";
    "#,
        1,
    );
    assert_eq!(
        targets,
        ["app", "dialogs", "arrange", "piano_view"]
            .map(String::from)
            .into()
    );
}

fn check_file(src: &Path, file: &Path, errors: &mut Vec<String>) {
    if file.is_dir() {
        for entry in fs::read_dir(file).expect("读取模块目录") {
            check_file(src, &entry.expect("目录项").path(), errors);
        }
    } else if file.extension().is_some_and(|ext| ext == "rs") {
        let rel = file.strip_prefix(src).expect("src");
        let depth = rel.components().count() - usize::from(file.ends_with("mod.rs"));
        for name in imports(&fs::read_to_string(file).expect("读取模块"), depth) {
            let own = rel.iter().next().and_then(|s| s.to_str());
            if own != Some(name.as_str())
                && matches!(
                    name.as_str(),
                    "app" | "dialogs" | "arrange" | "piano_view" | "mix" | "right_panel" | "*"
                )
            {
                errors.push(format!("{} → crate::{name}", rel.display()));
            }
        }
    }
}

#[test]
fn shared_ui_and_gpu_do_not_import_business_views() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../yinhe-egui/src");
    let mut errors = Vec::new();
    for module in [
        "ui_kit",
        "gpu_view",
        "render_context",
        "paint_budget",
        "immediate_overlay",
        "arrange/scheduler",
        "piano_view/progressive",
        "piano_view/gpu_upload",
    ] {
        let path = src.join(module);
        let root = path.with_extension("rs");
        assert!(root.is_file(), "请核对守护模块是否迁移 {}", root.display());
        check_file(&src, &root, &mut errors);
        if path.exists() {
            check_file(&src, &path, &mut errors);
        }
    }
    assert!(
        errors.is_empty(),
        "共享层不应调用具体页面，请把业务决策交给调用方 {errors:?}"
    );
}
