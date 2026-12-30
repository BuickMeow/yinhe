//! 提交快照的结构证据。按包内顶层模块统计显式依赖，不推断运行时调用。
#[path = "../tests/support/imports.rs"]
mod paths;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader, Read, Write},
    process::{Command, Stdio},
};
use syn::visit::{self, Visit};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Names = BTreeSet<String>;

#[derive(Default)]
struct Object {
    files: Names,
    fields: Names,
    methods: usize,
    // 每个直接字段对应使用它的方法编号，避免按方法名合并不同 impl。
    users: BTreeMap<String, BTreeSet<usize>>,
}

impl Object {
    fn cohesion(&self) -> (usize, usize) {
        let mut linked = BTreeSet::new();
        let mut active = BTreeSet::new();
        for ids in self.users.values() {
            for &i in ids {
                active.insert(i);
                for &j in ids.range(..i) {
                    linked.insert((j, i));
                }
            }
        }
        let n = active.len();
        (linked.len(), n * n.saturating_sub(1) / 2)
    }
}

#[derive(Default)]
struct Audit {
    modules: Names,
    edges: BTreeMap<String, Names>,
    objects: BTreeMap<String, Object>,
    files: usize,
}

struct Methods<'a> {
    package: &'a str,
    path: &'a str,
    objects: &'a mut BTreeMap<String, Object>,
}

struct Reads<'a>(&'a mut Object);
impl<'ast> Visit<'ast> for Reads<'_> {
    fn visit_expr_field(&mut self, f: &'ast syn::ExprField) {
        if let syn::Expr::Path(p) = &*f.base
            && p.path.is_ident("self")
            && let syn::Member::Named(name) = &f.member
        {
            self.0
                .users
                .entry(name.to_string())
                .or_default()
                .insert(self.0.methods);
        }
        visit::visit_expr_field(self, f);
    }
}

impl<'ast> Visit<'ast> for Methods<'_> {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        if paths::test_item(item) {
            return;
        }
        match item {
            syn::Item::Mod(m) => visit::visit_item_mod(self, m),
            syn::Item::Struct(s) => {
                let o = self
                    .objects
                    .entry(format!("{}::{}", self.package, s.ident))
                    .or_default();
                o.fields.extend(
                    s.fields
                        .iter()
                        .filter_map(|f| f.ident.as_ref().map(ToString::to_string)),
                );
            }
            syn::Item::Impl(i) => {
                let syn::Type::Path(t) = &*i.self_ty else {
                    return;
                };
                let Some(last) = t.path.segments.last() else {
                    return;
                };
                let o = self
                    .objects
                    .entry(format!("{}::{}", self.package, last.ident))
                    .or_default();
                for member in &i.items {
                    if let syn::ImplItem::Fn(m) = member
                        && m.sig.receiver().is_some()
                        && !paths::test_attrs(&m.attrs)
                    {
                        o.files.insert(self.path.into());
                        o.methods += 1;
                        Reads(o).visit_block(&m.block);
                    }
                }
            }
            _ => {}
        }
    }
}

impl Audit {
    fn record(&mut self, package: &str, rel: &str, file: &syn::File) {
        self.files += 1;
        Methods {
            package,
            path: rel,
            objects: &mut self.objects,
        }
        .visit_file(file);
        let top = rel.split('/').next().unwrap_or(rel).trim_end_matches(".rs");
        if matches!(top, "lib" | "main" | "bin") {
            return;
        }
        self.modules.insert(format!("{package}::{top}"));
        let depth = rel.split('/').count() - usize::from(rel.ends_with("/mod.rs"));
        for target in paths::imports(file, depth, true) {
            if top != target {
                self.edges
                    .entry(format!("{package}::{top}::{target}"))
                    .or_default()
                    .insert(rel.into());
            }
        }
    }

    fn pairs(&self) -> Names {
        self.edges
            .keys()
            .filter_map(|edge| {
                let (pkg, a, b) = parts(edge)?;
                (a < b && self.edges.contains_key(&format!("{pkg}::{b}::{a}")))
                    .then(|| edge.clone())
            })
            .collect()
    }

    fn report(&self) {
        println!(
            "Rust 源文件 {}，顶层模块 {}，显式有向边 {}，双向模块对 {}",
            self.files,
            self.modules.len(),
            self.edges.len(),
            self.pairs().len()
        );
        println!(
            "对象\t直接字段\t接收者方法\t实现文件\t共享字段方法对/直接用字段方法对\t使用方法最多的字段"
        );
        for (key, o) in &self.objects {
            if o.methods == 0 {
                continue;
            }
            let (linked, total) = o.cohesion();
            let mut usage: Vec<_> = o.users.iter().map(|(k, v)| (v.len(), k)).collect();
            usage.sort_unstable();
            let names = usage
                .iter()
                .rev()
                .take(4)
                .map(|(n, k)| format!("{k}={n}"))
                .collect::<Vec<_>>();
            println!(
                "{key}\t{}\t{}\t{}\t{linked}/{total}\t{}",
                o.fields.len(),
                o.methods,
                o.files.len(),
                names.join(",")
            );
        }
        for (e, files) in &self.edges {
            println!("依赖\t{e}\t{files:?}");
        }
        for pair in self.pairs() {
            println!("双向\t{pair}");
        }
    }
}

fn parts(edge: &str) -> Option<(&str, &str, &str)> {
    let (p, rest) = edge.split_once("::")?;
    let (a, b) = rest.split_once("::")?;
    Some((p, a, b))
}

fn compare(old: &Audit, new: &Audit, goal: Option<&str>) -> Result<()> {
    for (name, b) in &new.objects {
        if let Some(a) = old.objects.get(name)
            && (a.methods != b.methods
                || a.fields != b.fields
                || a.files != b.files
                || a.users != b.users)
        {
            println!(
                "对象变化\t{name}\t字段 {}→{} 方法 {}→{} 实现文件 {}→{} 共享对 {:?}→{:?}",
                a.fields.len(),
                b.fields.len(),
                a.methods,
                b.methods,
                a.files.len(),
                b.files.len(),
                a.cohesion(),
                b.cohesion()
            );
        }
    }
    let added: Vec<_> = new.pairs().difference(&old.pairs()).cloned().collect();
    for (label, a, b) in [("新增", new, old), ("移除", old, new)] {
        for (edge, files) in &a.edges {
            if !b.edges.contains_key(edge) {
                println!("{label}依赖\t{edge}\t{files:?}");
            }
        }
    }
    for pair in &added {
        println!("新增双向\t{pair}");
    }
    let Some(goal) = goal else { return Ok(()) };
    let (p, a, b) = parts(goal).ok_or("依赖格式应为 包::来源::目标")?;
    for m in [a, b] {
        let key = format!("{p}::{m}");
        if !old.modules.contains(&key) || !new.modules.contains(&key) {
            return Err(format!("两端需保留模块 {key}").into());
        }
    }
    if !old.edges.contains_key(goal) {
        return Err("基点没有目标依赖".into());
    }
    if new.edges.contains_key(goal) {
        return Err("目标依赖仍存在".into());
    }
    if !added.is_empty() {
        return Err("出现新的双向依赖，需人工复核".into());
    }
    println!("显式依赖已移除 {goal}，仍需审查转发、行为与工作量");
    Ok(())
}

fn git(args: &[&str]) -> Result<String> {
    let out = Command::new("git").args(args).output()?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
    }
    Ok(String::from_utf8(out.stdout)?)
}

fn scan(rev: &str) -> Result<Audit> {
    let sha = git(&[
        "rev-parse",
        "--verify",
        "--end-of-options",
        &format!("{rev}^{{commit}}"),
    ])?;
    let listing = git(&["ls-tree", "-rz", sha.trim(), "--", "crates", "xtask/src"])?;
    let mut child = Command::new("git")
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().ok_or("git stdin")?;
    let mut output = BufReader::new(child.stdout.take().ok_or("git stdout")?);
    let mut audit = Audit::default();
    for entry in listing.split_terminator('\0') {
        let (meta, path) = entry.split_once('\t').ok_or("git 文件名缺失")?;
        let Some((pkg, rel)) = path.trim_start_matches("crates/").split_once("/src/") else {
            continue;
        };
        if !rel.ends_with(".rs")
            || rel.split('/').any(|s| {
                matches!(
                    s,
                    "tests" | "tests.rs" | "benches" | "test_support" | "test_support.rs"
                ) || s.ends_with("_tests.rs")
                    || s.ends_with("_bench.rs")
            })
        {
            continue;
        }
        let id = meta.split_whitespace().last().ok_or("缺少 Git 对象")?;
        writeln!(input, "{id}")?;
        let mut header = String::new();
        output.read_line(&mut header)?;
        let len: usize = header
            .split_whitespace()
            .last()
            .ok_or("缺少 blob")?
            .parse()?;
        let mut bytes = vec![0; len + 1];
        output.read_exact(&mut bytes)?;
        let file = syn::parse_file(std::str::from_utf8(&bytes[..len])?)
            .map_err(|e| format!("{path}: {e}"))?;
        audit.record(pkg, rel, &file);
    }
    drop(input);
    if !child.wait()?.success() || audit.files == 0 || audit.edges.is_empty() {
        return Err("读取不完整或无有效模块依赖".into());
    }
    audit.edges.retain(|e, _| {
        parts(e).is_some_and(|(p, _, b)| audit.modules.contains(&format!("{p}::{b}")))
    });
    eprintln!("{} 已解析 {} 文件", sha.trim(), audit.files);
    Ok(audit)
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let (base, goal) = match args.as_slice() {
        [] => (None, None),
        [flag, b] if flag == "--base" => (Some(b), None),
        [flag, b, f, g] if flag == "--base" && f == "--remove-edge" => (Some(b), Some(g.as_str())),
        _ => {
            return Err(
                "用法 quality --audit [--base <提交> [--remove-edge 包::来源::目标]]".into(),
            );
        }
    };
    let head = scan("HEAD")?;
    head.report();
    if let Some(b) = base {
        compare(&scan(b)?, &head, goal)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(src: &str) -> Audit {
        let mut a = Audit::default();
        for (name, code) in [
            ("a.rs", src),
            ("b.rs", "use crate::a;"),
            ("c.rs", "use crate::a;"),
        ] {
            a.record("pkg", name, &syn::parse_file(code).unwrap());
        }
        a
    }
    #[test]
    fn removal_requires_existing_edge_stable_endpoints_and_no_new_pair() {
        let old = fixture("use crate::{b as other};");
        let mut new = fixture("#[cfg(test)] mod tests {use crate::b;}");
        let goal = Some("pkg::a::b");
        assert!(compare(&old, &new, goal).is_ok());
        assert!(compare(&old, &old, goal).is_err());
        assert!(compare(&new, &new, goal).is_err());
        assert!(compare(&old, &fixture("use crate::c;"), goal).is_err());
        new.modules.remove("pkg::b");
        assert!(compare(&old, &new, goal).is_err());
    }
    #[test]
    fn shared_fields_across_impls_count_once_per_method_pair() {
        let a = fixture(
            "struct X{x:u8,y:u8,z:u8} impl X{fn a(&self){self.x; self.y;}} impl X{fn b(&self){self.x;self.y;} fn c(&self){self.z;} #[cfg(test)] fn extra(&self){self.x;}}",
        );
        assert_eq!(a.objects["pkg::X"].cohesion(), (1, 3));
    }
}
