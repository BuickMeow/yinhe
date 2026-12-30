//! 提交快照的结构证据。按包内顶层模块统计显式依赖，不推断运行时调用。
#[path = "../tests/support/imports.rs"]
mod paths;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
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

    /// 模块有向图：节点为 `包::顶层模块`，边只保留两端都在当前模块集合中的显式导入。
    fn graph(&self) -> BTreeMap<String, BTreeSet<String>> {
        let mut graph: BTreeMap<String, BTreeSet<String>> = self
            .modules
            .iter()
            .map(|m| (m.clone(), BTreeSet::new()))
            .collect();
        for edge in self.edges.keys() {
            let Some((pkg, a, b)) = parts(edge) else {
                continue;
            };
            let from = format!("{pkg}::{a}");
            let to = format!("{pkg}::{b}");
            if graph.contains_key(&to)
                && let Some(targets) = graph.get_mut(&from)
            {
                targets.insert(to);
            }
        }
        graph
    }

    /// 每个顶层模块的 `(扇入, 扇出)`：按不同相邻模块计数，不按文件或导入次数重复计。
    fn fan_io(&self) -> BTreeMap<String, (usize, usize)> {
        let graph = self.graph();
        let mut fan: BTreeMap<String, (usize, usize)> = graph
            .iter()
            .map(|(node, targets)| (node.clone(), (0, targets.len())))
            .collect();
        for targets in graph.values() {
            for target in targets {
                if let Some((fan_in, _)) = fan.get_mut(target) {
                    *fan_in += 1;
                }
            }
        }
        fan
    }

    /// Tarjan 强连通分量：返回全部分量（含单节点），分量内与分量间顺序确定。
    fn sccs(&self) -> Vec<Vec<String>> {
        let graph = self.graph();
        let mut state = SccState {
            graph: &graph,
            next_index: 0,
            indices: BTreeMap::new(),
            low: BTreeMap::new(),
            stack: Vec::new(),
            on_stack: BTreeSet::new(),
            out: Vec::new(),
        };
        for node in graph.keys() {
            if !state.indices.contains_key(node) {
                strong_connect(node, &mut state);
            }
        }
        state.out.sort();
        state.out
    }

    /// 有环强连通分量（长度 >= 2）；显式导入不含模块自身，故无自环情形。
    fn cyclic_sccs(&self) -> Vec<Vec<String>> {
        self.sccs()
            .into_iter()
            .filter(|component| component.len() > 1)
            .collect()
    }

    /// 已消除的关键依赖边若在当前版本重新出现，返回命中的边名。
    fn forbidden_hits<'a>(&self, forbidden: &'a [&'a str]) -> Vec<&'a str> {
        forbidden
            .iter()
            .copied()
            .filter(|edge| self.edges.contains_key(*edge))
            .collect()
    }

    fn report(&self) {
        let cycles = self.cyclic_sccs();
        let fan = self.fan_io();
        println!(
            "Rust 源文件 {}，顶层模块 {}，显式有向边 {}，双向模块对 {}，有环强连通分量 {}",
            self.files,
            self.modules.len(),
            self.edges.len(),
            self.pairs().len(),
            cycles.len()
        );
        for component in &cycles {
            println!("循环\t{}", component.join(","));
        }
        for (module, (fan_in, fan_out)) in &fan {
            println!("扇形\t{module}\t扇入={fan_in}\t扇出={fan_out}");
        }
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

struct SccState<'a> {
    graph: &'a BTreeMap<String, BTreeSet<String>>,
    next_index: usize,
    indices: BTreeMap<String, usize>,
    low: BTreeMap<String, usize>,
    stack: Vec<String>,
    on_stack: BTreeSet<String>,
    out: Vec<Vec<String>>,
}

fn strong_connect(node: &str, state: &mut SccState<'_>) {
    let index = state.next_index;
    state.next_index += 1;
    state.indices.insert(node.to_string(), index);
    state.low.insert(node.to_string(), index);
    state.stack.push(node.to_string());
    state.on_stack.insert(node.to_string());
    let neighbors: Vec<String> = state
        .graph
        .get(node)
        .map(|targets| targets.iter().cloned().collect())
        .unwrap_or_default();
    for next in neighbors {
        if !state.indices.contains_key(&next) {
            strong_connect(&next, state);
            let next_low = state.low.get(&next).copied().unwrap_or(index);
            if let Some(low) = state.low.get_mut(node) {
                *low = (*low).min(next_low);
            }
        } else if state.on_stack.contains(&next)
            && let Some(&next_index) = state.indices.get(&next)
            && let Some(low) = state.low.get_mut(node)
        {
            *low = (*low).min(next_index);
        }
    }
    if state.low.get(node) == state.indices.get(node) {
        let mut component = Vec::new();
        while let Some(member) = state.stack.pop() {
            state.on_stack.remove(&member);
            let done = member == node;
            component.push(member);
            if done {
                break;
            }
        }
        component.sort();
        state.out.push(component);
    }
}

fn parts(edge: &str) -> Option<(&str, &str, &str)> {
    let (p, rest) = edge.split_once("::")?;
    let (a, b) = rest.split_once("::")?;
    Some((p, a, b))
}

fn compare(old: &Audit, new: &Audit, goal: Option<&str>, forbidden: &[&str]) -> Result<()> {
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
    let old_fan = old.fan_io();
    let new_fan = new.fan_io();
    for module in old_fan
        .keys()
        .chain(new_fan.keys())
        .collect::<BTreeSet<_>>()
    {
        let a = old_fan.get(module).copied().unwrap_or_default();
        let b = new_fan.get(module).copied().unwrap_or_default();
        if a != b {
            println!(
                "扇形变化\t{module}\t扇入 {}→{}\t扇出 {}→{}",
                a.0, b.0, a.1, b.1
            );
        }
    }

    // 循环结构对照：旧环拆解是允许结果；新增循环、现有循环扩大（含新增中间模块
    // 把旧环成员重新连在一起）是确定性红线，不依赖数量阈值。
    let old_cycles = old.cyclic_sccs();
    let new_cycles = new.cyclic_sccs();
    println!(
        "循环基线\t{}",
        old_cycles
            .iter()
            .map(|c| c.join(","))
            .collect::<Vec<_>>()
            .join("; ")
    );
    println!(
        "循环当前\t{}",
        new_cycles
            .iter()
            .map(|c| c.join(","))
            .collect::<Vec<_>>()
            .join("; ")
    );
    let mut redlines = Vec::new();
    for baseline in &old_cycles {
        match new_cycles
            .iter()
            .find(|current| baseline.iter().all(|member| current.contains(member)))
        {
            Some(current) if current == baseline => {}
            Some(current) => {
                println!("循环扩大\t{} → {}", baseline.join(","), current.join(","));
                redlines.push(format!("循环扩大 {}", current.join(",")));
            }
            None => println!("循环拆解\t{}", baseline.join(",")),
        }
    }
    for current in &new_cycles {
        if old_cycles.contains(current) {
            continue;
        }
        // 严格包含某个旧循环的分量已按「循环扩大」报告。
        if old_cycles.iter().any(|baseline| {
            baseline != current && baseline.iter().all(|member| current.contains(member))
        }) {
            continue;
        }
        // 旧循环缩小或拆分出的子循环（当前分量是某个旧分量的子集）不是新循环。
        if old_cycles
            .iter()
            .any(|baseline| current.iter().all(|member| baseline.contains(member)))
        {
            println!("循环缩小\t{}", current.join(","));
            continue;
        }
        println!("新增循环\t{}", current.join(","));
        redlines.push(format!("新增循环 {}", current.join(",")));
    }
    for edge in new.forbidden_hits(forbidden) {
        println!("禁重回\t{edge}");
        redlines.push(format!("已消除依赖重返 {edge}"));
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
    if let Some(goal) = goal {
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
    }
    if !redlines.is_empty() {
        return Err(format!("架构红线未通过：{}", redlines.join("；")).into());
    }
    Ok(())
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."))
}

fn git(args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .current_dir(repo_root())
        .args(args)
        .output()?;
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

/// 已消除、不得重新出现的关键显式依赖边（第一、二轮架构重构成果）。
/// 只固化有源码证明的具体边，不用行数/方法数/依赖总数做门槛。
const FORBIDDEN_EDGES: &[&str] = &[
    // 第一轮 A：标题栏几何归 ui_kit 后，ui_kit 不再反向引用 chrome
    "yinhe-egui::ui_kit::chrome",
    // 第一轮 B：自动化编辑收尾归编辑核心，widgets 不再反向引用 right_panel
    "yinhe-egui::widgets::right_panel",
    // 第一轮 C：PR 音符弹层归 piano_view，widgets 不再反向引用 piano_view
    "yinhe-egui::widgets::piano_view",
    // 第二轮：主题常量/颜色规则下沉，消除 theme 内部及对 ui_kit 的反向边
    "yinhe-egui::theme::ui_kit",
    "yinhe-theme::base::color",
    // 第二轮：自动化值域规则归还类型层，消除设备链/右栏对 piano_view 的反向边
    "yinhe-egui::chrome::piano_view",
    "yinhe-egui::right_panel::piano_view",
    // 第二轮：通知平台动作改意图、对话框队列归异步任务中心
    "yinhe-egui::widgets::platform",
    "yinhe-egui::file_dialog::app",
    // 第二轮：共享类型下沉，消除探针/右栏/渲染上下文的反向边
    "yinhe-audio::soft_synth_probe::live_synth",
    "yinhe-egui::right_panel::chrome",
    "yinhe-egui::render_context::gpu_view",
    // 第二轮：搬运 delta 组装归历史模块
    "yinhe-editor-core::batch_ops::history",
    // 第三轮：工具类型/模态输入归共享输入层，解除 widgets、chrome 反向边
    "yinhe-egui::view_interaction::widgets",
    "yinhe-egui::view_interaction::chrome",
    // 第三轮：批处理与弹窗外壳归属整理，解除弹窗/混音对右栏与 chrome 的反向边
    "yinhe-egui::dialogs::right_panel",
    "yinhe-egui::dialogs::mix",
    "yinhe-egui::dialogs::chrome",
    // 第三轮：插件实例/通道标签/混音节点模型归属整理
    "yinhe-egui::isolated_insert::mix",
    "yinhe-egui::plugin_scan::mix",
    "yinhe-egui::right_panel::mix",
    "yinhe-egui::mix::chrome",
    // 第三轮：基础控件度量下沉 ui_kit，解除 ui_kit 对 widgets 的反向依赖
    "yinhe-egui::ui_kit::widgets",
    // 第三轮：时间线菜单模型与弹层归属整理，解除 arrange/piano_view/widgets 循环
    "yinhe-egui::piano_view::arrange",
    "yinhe-egui::widgets::arrange",
    "yinhe-egui::arrange::right_panel",
    // 第三轮：视图共享状态脱离 App，解除 arrange/piano_view 对 App 的反向引用
    "yinhe-egui::arrange::app",
    "yinhe-egui::piano_view::app",
    // 第三轮：滤波器类型归 SFZ 数据模型，解除 sfz 对解析器的反向依赖
    "yinhe-synth::sfz::sf_parser",
];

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
        compare(&scan(b)?, &head, goal, FORBIDDEN_EDGES)?;
    } else {
        let hits = head.forbidden_hits(FORBIDDEN_EDGES);
        if !hits.is_empty() {
            return Err(format!("已消除依赖重返：{}", hits.join("，")).into());
        }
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

    fn graph(files: &[(&str, &str)]) -> Audit {
        let mut a = Audit::default();
        for (name, code) in files {
            a.record("pkg", name, &syn::parse_file(code).unwrap());
        }
        a
    }

    fn ids(component: &[String]) -> Vec<&str> {
        component.iter().map(String::as_str).collect()
    }

    #[test]
    fn removal_requires_existing_edge_stable_endpoints_and_no_new_pair() {
        let old = fixture("use crate::{b as other};");
        let mut new = fixture("#[cfg(test)] mod tests {use crate::b;}");
        let goal = Some("pkg::a::b");
        assert!(compare(&old, &new, goal, &[]).is_ok());
        assert!(compare(&old, &old, goal, &[]).is_err());
        assert!(compare(&new, &new, goal, &[]).is_err());
        assert!(compare(&old, &fixture("use crate::c;"), goal, &[]).is_err());
        new.modules.remove("pkg::b");
        assert!(compare(&old, &new, goal, &[]).is_err());
    }

    #[test]
    fn shared_fields_across_impls_count_once_per_method_pair() {
        let a = fixture(
            "struct X{x:u8,y:u8,z:u8} impl X{fn a(&self){self.x; self.y;}} impl X{fn b(&self){self.x;self.y;} fn c(&self){self.z;} #[cfg(test)] fn extra(&self){self.x;}}",
        );
        assert_eq!(a.objects["pkg::X"].cohesion(), (1, 3));
    }

    #[test]
    fn three_node_cycle_is_detected_and_acyclic_convergence_is_not_a_cycle() {
        let cycle = graph(&[
            ("a.rs", "use crate::b;"),
            ("b.rs", "use crate::c;"),
            ("c.rs", "use crate::a;"),
        ]);
        let cycles = cycle.cyclic_sccs();
        assert_eq!(cycles.len(), 1);
        assert_eq!(ids(&cycles[0]), ["pkg::a", "pkg::b", "pkg::c"]);

        // 无环汇聚 a→c、b→c：既不是循环，也不因扇入汇聚而报错。
        let converge = graph(&[
            ("a.rs", "use crate::c;"),
            ("b.rs", "use crate::c;"),
            ("c.rs", ""),
        ]);
        assert!(converge.cyclic_sccs().is_empty());
        let fan = converge.fan_io();
        assert_eq!(fan["pkg::a"], (0, 1));
        assert_eq!(fan["pkg::b"], (0, 1));
        assert_eq!(fan["pkg::c"], (2, 0));
        let converge_base = graph(&[("a.rs", ""), ("b.rs", ""), ("c.rs", "")]);
        assert!(compare(&converge_base, &converge, None, &[]).is_ok());

        // 从无环图新增三节点环：判定为新增循环。
        let path = graph(&[
            ("a.rs", "use crate::b;"),
            ("b.rs", "use crate::c;"),
            ("c.rs", ""),
        ]);
        assert!(
            compare(&path, &cycle, None, &[])
                .expect_err("新环必须失败")
                .to_string()
                .contains("新增循环")
        );
    }

    #[test]
    fn old_cycle_split_is_allowed_but_mediator_cannot_hide_enlarged_cycle() {
        let old = graph(&[
            ("a.rs", "use crate::b;"),
            ("b.rs", "use crate::c;"),
            ("c.rs", "use crate::a;"),
        ]);
        // 删除 c→a 后旧三节点环拆解为无环路径，允许通过。
        let split = graph(&[
            ("a.rs", "use crate::b;"),
            ("b.rs", "use crate::c;"),
            ("c.rs", ""),
        ]);
        assert!(compare(&old, &split, None, &[]).is_ok());
        assert!(split.cyclic_sccs().is_empty());

        // 旧二节点环 a↔b；新增中间模块 x 并把 a→b 改为 a→x→b：环成员扩大为 a,b,x。
        let two = graph(&[("a.rs", "use crate::b;"), ("b.rs", "use crate::a;")]);
        assert_eq!(two.cyclic_sccs()[0], ["pkg::a", "pkg::b"]);
        let mediated = graph(&[
            ("a.rs", "use crate::x;"),
            ("x.rs", "use crate::b;"),
            ("b.rs", "use crate::a;"),
        ]);
        let cycles = mediated.cyclic_sccs();
        assert_eq!(cycles.len(), 1);
        assert_eq!(ids(&cycles[0]), ["pkg::a", "pkg::b", "pkg::x"]);
        let err = compare(&two, &mediated, None, &[]).expect_err("中间模块不得隐藏扩大循环");
        let message = err.to_string();
        assert!(message.contains("循环扩大"), "{message}");
        assert!(message.contains("pkg::x"), "{message}");
    }

    #[test]
    fn forbidden_edges_are_strict_redline_not_metric() {
        let base = graph(&[("a.rs", ""), ("b.rs", "")]);
        let returned = graph(&[("a.rs", "use crate::b;"), ("b.rs", "")]);
        // 普通无环扇入变化只是报告指标，不失败。
        let fan_change = graph(&[
            ("a.rs", "use crate::b;"),
            ("b.rs", ""),
            ("c.rs", "use crate::b;"),
        ]);
        assert!(compare(&base, &fan_change, None, &[]).is_ok());
        // 禁用边重返是确定性红线。
        let err = compare(&base, &returned, None, &["pkg::a::b"]).expect_err("禁用边不得重返");
        assert!(err.to_string().contains("pkg::a::b"));
        assert_eq!(returned.forbidden_hits(&["pkg::a::b"]), ["pkg::a::b"]);
        assert!(returned.forbidden_hits(&["pkg::a::c"]).is_empty());
    }

    #[test]
    fn head_does_not_reintroduce_removed_key_edges() {
        let head = scan("HEAD").expect("扫描 HEAD");
        let hits = head.forbidden_hits(super::FORBIDDEN_EDGES);
        assert!(hits.is_empty(), "已消除的关键架构边重新出现：{hits:?}");
    }
}
