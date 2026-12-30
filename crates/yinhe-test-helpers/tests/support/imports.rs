use std::collections::BTreeSet;
use syn::{
    UseTree,
    visit::{self, Visit},
};

// 顶层模块文件的深度为 1。显式 crate 与回到根的 super 路径共用判断。
struct Imports {
    depth: usize,
    production: bool,
    targets: BTreeSet<String>,
}

impl Imports {
    fn check(&mut self, path: &[String]) {
        let up = path.iter().take_while(|s| *s == "super").count();
        let root = if path.first().is_some_and(|s| s == "crate") {
            1
        } else if up == self.depth {
            up
        } else {
            return;
        };
        if let Some(target) = path.get(root) {
            self.targets.insert(target.clone());
        }
    }

    fn tree(&mut self, tree: &UseTree, path: &mut Vec<String>) {
        match tree {
            UseTree::Group(g) => {
                for item in &g.items {
                    self.tree(item, path);
                }
            }
            UseTree::Path(p) => {
                path.push(p.ident.to_string());
                self.tree(&p.tree, path);
                path.pop();
            }
            leaf => {
                path.push(match leaf {
                    UseTree::Name(n) => n.ident.to_string(),
                    UseTree::Rename(n) => n.ident.to_string(),
                    _ => "*".into(),
                });
                self.check(path);
                path.pop();
            }
        }
    }
}

impl<'a> Visit<'a> for Imports {
    fn visit_item(&mut self, item: &'a syn::Item) {
        if self.production && test_item(item) {
            return;
        }
        visit::visit_item(self, item);
    }
    fn visit_impl_item_fn(&mut self, m: &'a syn::ImplItemFn) {
        if !self.production || !test_attrs(&m.attrs) {
            visit::visit_impl_item_fn(self, m);
        }
    }
    fn visit_item_use(&mut self, item: &'a syn::ItemUse) {
        self.tree(&item.tree, &mut Vec::new());
    }
    fn visit_path(&mut self, path: &'a syn::Path) {
        self.check(
            &path
                .segments
                .iter()
                .map(|s| s.ident.to_string())
                .collect::<Vec<_>>(),
        );
        visit::visit_path(self, path);
    }
    fn visit_item_mod(&mut self, item: &'a syn::ItemMod) {
        self.depth += 1;
        visit::visit_item_mod(self, item);
        self.depth -= 1;
    }
}

pub fn imports(file: &syn::File, depth: usize, production: bool) -> BTreeSet<String> {
    let mut scan = Imports {
        depth,
        production,
        targets: BTreeSet::new(),
    };
    scan.visit_file(file);
    scan.targets
}

pub fn test_attrs(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("test")
            || (a.path().is_ident("cfg") && a.parse_args::<syn::Ident>().is_ok_and(|i| i == "test"))
    })
}
pub fn test_item(item: &syn::Item) -> bool {
    test_attrs(match item {
        syn::Item::Mod(m) => &m.attrs,
        syn::Item::Impl(m) => &m.attrs,
        syn::Item::Fn(m) => &m.attrs,
        syn::Item::Use(m) => &m.attrs,
        syn::Item::Struct(m) => &m.attrs,
        _ => return false,
    })
}
