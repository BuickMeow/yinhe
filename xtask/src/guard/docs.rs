//! 纯文档改动检查：Markdown 相对链接与引用定义目标存在性。

use std::collections::BTreeSet;
use std::path::Path;

pub struct DocsCheck {
    pub links_checked: usize,
    pub errors: Vec<String>,
}

/// 检查给定 Markdown 文件（相对仓库根）中的相对链接与 `[id]: target` 引用目标。
pub fn check_markdown_links(root: &Path, files: &[String]) -> DocsCheck {
    let mut checked = 0usize;
    let mut errors = Vec::new();
    for rel in files {
        let path = root.join(rel);
        let Ok(text) = std::fs::read_to_string(&path) else {
            errors.push(format!("无法读取文档 {rel}"));
            continue;
        };
        let mut in_fence: Option<String> = None;
        let mut refs: BTreeSet<String> = BTreeSet::new();
        for (line_no, line) in text.lines().enumerate() {
            let trimmed = line.trim_start();
            if let Some(fence) = &in_fence {
                if trimmed.starts_with(fence.as_str()) {
                    in_fence = None;
                }
                continue;
            }
            if trimmed.starts_with("```") {
                in_fence = Some("```".to_string());
                continue;
            }
            if trimmed.starts_with("~~~") {
                in_fence = Some("~~~".to_string());
                continue;
            }
            let mut line_targets: Vec<(String, String)> = Vec::new();
            // 引用定义：[id]: path "title"
            if trimmed.starts_with('[')
                && let Some(close) = trimmed.find("]:")
            {
                let id = trimmed[1..close].trim().to_string();
                let target = trimmed[close + 2..].trim();
                let target = strip_title(target);
                if !id.is_empty() && !target.is_empty() {
                    refs.insert(id.to_ascii_lowercase());
                    line_targets.push(("引用".into(), target.to_string()));
                }
            }
            // 内联链接：[text](path "title")
            let bytes = line.as_bytes();
            let mut i = 0usize;
            while i + 1 < bytes.len() {
                if bytes[i] == b']' && bytes[i + 1] == b'(' {
                    let start = i + 2;
                    if let Some(close) = find_close_paren(line, start) {
                        let raw = &line[start..close];
                        let target = strip_title(raw.trim());
                        if !target.is_empty() && !target.starts_with('<') {
                            line_targets.push(("链接".into(), target.to_string()));
                        } else if target.starts_with('<') && target.ends_with('>') {
                            line_targets
                                .push(("链接".into(), target[1..target.len() - 1].to_string()));
                        }
                        i = close + 1;
                        continue;
                    }
                }
                i += 1;
            }
            for (kind, target) in line_targets {
                if is_external_or_anchor(&target) {
                    continue;
                }
                let target_path = target.split(['#', '?']).next().unwrap_or("");
                if target_path.is_empty() {
                    continue;
                }
                let decoded = decode_percent(target_path);
                let candidate = if let Some(stripped) = decoded.strip_prefix('/') {
                    root.join(stripped)
                } else {
                    path.parent().unwrap_or(root).join(&decoded)
                };
                checked += 1;
                if !candidate.exists() {
                    errors.push(format!(
                        "{rel}:{}: {kind}目标不存在: {}",
                        line_no + 1,
                        target
                    ));
                }
            }
        }
        let _ = refs;
    }
    DocsCheck {
        links_checked: checked,
        errors,
    }
}

fn strip_title(raw: &str) -> &str {
    let raw = raw.trim();
    if let Some(rest) = raw.strip_prefix('<')
        && let Some(end) = rest.find('>')
    {
        return &rest[..end];
    }
    raw.split_whitespace().next().unwrap_or("")
}

fn find_close_paren(line: &str, start: usize) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut depth = 0i32;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 1,
            b'(' => depth += 1,
            b')' => {
                if depth == 0 {
                    return Some(i);
                }
                depth -= 1;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn is_external_or_anchor(target: &str) -> bool {
    let lower = target.to_ascii_lowercase();
    target.starts_with('#')
        || lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
        || lower.starts_with("tel:")
        || lower.starts_with("file:")
}

fn decode_percent(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(v) = u8::from_str_radix(hex, 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_missing_relative_link_and_ignores_code_and_external() {
        let root = std::env::temp_dir().join(format!("yinhe-docs-test-{}", std::process::id()));
        let docs = root.join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
        std::fs::write(docs.join("ok.md"), "# ok\n").unwrap();
        std::fs::write(
            docs.join("a.md"),
            "[ok](ok.md#x) [bad](missing.md) [ext](https://example.com/x)\n```md\n[code](nope.md)\n```\n[ref]: ../Cargo.toml\n",
        )
        .unwrap();
        let out = check_markdown_links(&root, &["docs/a.md".into()]);
        assert_eq!(out.links_checked, 3);
        assert_eq!(out.errors.len(), 1);
        assert!(out.errors[0].contains("missing.md"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
