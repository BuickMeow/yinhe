//! Workspace 成员、crate 依赖与公共模块识别（xtask 只依赖标准库）。
//!
//! `layers` 与 `guard` 共用同一份依赖解析，避免各自维护一份 workspace 结构。
//! 仍然只读各 `Cargo.toml` 的规整文本，不引入 toml crate。

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

/// workspace 的静态结构与内部依赖图。
#[derive(Debug, Clone)]
pub struct WorkspaceModel {
    pub root: PathBuf,
    pub members: Vec<String>,
    /// crate → 内部依赖（正常依赖 + dev 依赖，含 path 的 `yinhe-*`）。
    pub deps: BTreeMap<String, Vec<String>>,
}

impl WorkspaceModel {
    pub fn load(root: &Path) -> Result<Self, String> {
        let members = member_names(root)?;
        let mut deps = BTreeMap::new();
        for name in &members {
            let path = crate_dir(root, name).join("Cargo.toml");
            let text = std::fs::read_to_string(&path)
                .map_err(|e| format!("读取 {} 失败: {e}", path.display()))?;
            deps.insert(name.clone(), internal_deps(&text, &members));
        }
        Ok(Self {
            root: root.to_path_buf(),
            members,
            deps,
        })
    }

    pub fn crate_dir(&self, crate_name: &str) -> PathBuf {
        crate_dir(&self.root, crate_name)
    }

    pub fn is_member(&self, crate_name: &str) -> bool {
        self.members.iter().any(|m| m == crate_name)
    }

    /// 某 crate 的传递下游（依赖方向的反向 BFS，包含正常与 dev 依赖）。
    pub fn downstream(&self, crate_name: &str) -> BTreeSet<String> {
        let mut reverse: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (from, tos) in &self.deps {
            for to in tos {
                reverse.entry(to.as_str()).or_default().push(from.as_str());
            }
        }
        let mut seen = BTreeSet::new();
        let mut queue = VecDeque::new();
        queue.push_back(crate_name);
        while let Some(cur) = queue.pop_front() {
            if let Some(parents) = reverse.get(cur) {
                for parent in parents {
                    if *parent != crate_name && seen.insert((*parent).to_string()) {
                        queue.push_back(parent);
                    }
                }
            }
        }
        seen
    }

    /// `rel_path` 是 crate 内路径（如 `src/selection.rs`）。
    /// 非测试源码是否属于对外可见模块：由 `src/lib.rs` 的 `pub mod` / `pub use` 决定。
    pub fn is_public_module(&self, crate_name: &str, rel_path: &str) -> bool {
        let rel = rel_path.replace('\\', "/");
        if rel == "Cargo.toml" || rel == "build.rs" || rel == "src/lib.rs" {
            return true;
        }
        let Some(src_rel) = rel.strip_prefix("src/") else {
            return false;
        };
        if src_rel.ends_with(".rs") && rel.contains("/tests") {
            return false;
        }
        if src_rel.ends_with("_tests.rs") || src_rel == "tests.rs" {
            return false;
        }
        let module = src_rel
            .split('/')
            .next()
            .unwrap_or(src_rel)
            .trim_end_matches(".rs");
        if module.is_empty() || module == "main" || module == "lib" {
            return module == "lib";
        }
        let lib_path = self.crate_dir(crate_name).join("src/lib.rs");
        let Ok(lib) = std::fs::read_to_string(lib_path) else {
            // 没有 lib.rs 的二进制 crate 不向下游传播。
            return false;
        };
        lib.lines().any(|line| {
            let line = line.trim();
            let rest = line
                .strip_prefix("pub mod ")
                .or_else(|| line.strip_prefix("pub use "))
                .map(str::trim);
            let Some(rest) = rest else {
                return false;
            };
            let rest = rest.strip_prefix("crate::").unwrap_or(rest);
            if let Some(after) = rest.strip_prefix(module) {
                after.is_empty()
                    || after.starts_with("::")
                    || after.starts_with(';')
                    || after.starts_with(' ')
                    || after.starts_with('{')
            } else {
                false
            }
        })
    }
}

pub fn crate_dir(root: &Path, name: &str) -> PathBuf {
    if name == "xtask" {
        root.join("xtask")
    } else {
        root.join("crates").join(name)
    }
}

/// 读根 `Cargo.toml` 的 `members` 列表，返回 crate 名。
pub fn member_names(root: &Path) -> Result<Vec<String>, String> {
    let text = std::fs::read_to_string(root.join("Cargo.toml"))
        .map_err(|e| format!("读取根 Cargo.toml 失败: {e}"))?;
    let mut names = Vec::new();
    let mut in_members = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("members") {
            in_members = true;
            continue;
        }
        if in_members {
            if line.starts_with(']') {
                break;
            }
            let Some(start) = line.find('"') else {
                continue;
            };
            let Some(end) = line[start + 1..].find('"') else {
                continue;
            };
            let path = &line[start + 1..start + 1 + end];
            if let Some(name) = Path::new(path).file_name() {
                names.push(name.to_string_lossy().into_owned());
            }
        }
    }
    Ok(names)
}

/// 从单个 crate 的 Cargo.toml 中提取 workspace 内部 path 依赖（含 dev）。
fn internal_deps(text: &str, members: &[String]) -> Vec<String> {
    let mut out = BTreeSet::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') || !line.contains("path") {
            continue;
        }
        let Some((dep_name, _)) = line.split_once('=') else {
            continue;
        };
        let dep_name = dep_name.trim();
        if members.iter().any(|m| m == dep_name) {
            out.insert(dep_name.to_string());
        }
    }
    out.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_members_and_internal_deps() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let ws = WorkspaceModel::load(root).expect("workspace model");
        assert!(ws.is_member("yinhe-core"));
        assert!(ws.deps["yinhe-core"].contains(&"yinhe-types".to_string()));
        let down = ws.downstream("yinhe-types");
        assert!(down.contains("yinhe-core"));
        assert!(down.contains("yinhe-egui"));
        assert!(!down.contains("yinhe-types"));
    }

    #[test]
    fn detects_public_modules_from_lib_reexports() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let ws = WorkspaceModel::load(root).expect("workspace model");
        assert!(ws.is_public_module("yinhe-core", "src/selection.rs"));
        assert!(ws.is_public_module("yinhe-core", "src/lib.rs"));
        assert!(!ws.is_public_module("yinhe-wgpu", "src/cull/tests.rs"));
        assert!(ws.is_public_module("yinhe-wgpu", "src/cull/state.rs"));
        assert!(!ws.is_public_module("yinhe-core", "tests/foo.rs"));
    }
}
