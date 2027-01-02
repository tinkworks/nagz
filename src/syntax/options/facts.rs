//! What a file says about its own names, which is all the evidence of a type that this reads: the items it defines, the names
//! it imports from outside std, the impls of each type, and the methods that take `&mut self`. Read once for a file, when a
//! lint of this module first asks.

use super::super::scan::is_the_root;
use super::super::{Place, bare};
use crate::syntax::walk::nodes;
use ra_ap_syntax::ast::{self, AstNode, HasName};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

#[derive(Default)]
pub(in crate::syntax) struct Facts {
    /// The items of the file of each name, at any depth.
    pub(in crate::syntax) defs: HashMap<String, Vec<SyntaxNode>>,
    /// The names that a `use` outside std brings in, as written after `as`, but for one of the file's own items ([`Near`]).
    pub(in crate::syntax) foreign: HashSet<String>,
    /// The names of the generic parameters, which hide any type of the same name.
    pub(in crate::syntax) generics: HashSet<String>,
    /// The `impl`s of each type, by the last name of the type that they are for.
    pub(in crate::syntax) impls: HashMap<String, Vec<ast::Impl>>,
    /// The names of the methods that take `&mut self`, which a method of std's of the same name may not.
    pub(super) mut_methods: HashSet<String>,
    /// There is a glob import from outside std: any name may come from it.
    pub(in crate::syntax) foreign_glob: bool,
}

/// A `use` of one name through `super` or `self`, which may be an item of this file: `use super::Reader` in its tests.
struct Near {
    name: String,
    /// The module of this file that the path starts from: an `ITEM_LIST` or the `SOURCE_FILE`.
    from: SyntaxNode,
    /// The modules that the path goes through from there.
    through: Vec<String>,
}

impl Near {
    /// The import of `path` as `name` by the `use` item `item`. `None` when the path starts elsewhere, or above the file.
    fn of(item: &SyntaxNode, path: &[String], name: &str) -> Option<Near> {
        let (last, modules) = path.split_last()?;
        let ups = modules.iter().take_while(|m| matches!(m.as_str(), "self" | "super")).count();
        // Under another name it hides no item that has its own.
        if ups == 0 || bare(last) != name {
            return None;
        }
        let supers = modules[..ups].iter().filter(|m| *m == "super").count();
        let from = item.ancestors().filter(is_module).nth(supers)?;
        Some(Near { name: name.to_string(), from, through: modules[ups..].iter().map(|m| bare(m).to_string()).collect() })
    }

    /// Is `item`, of the same name, what the path leads to?
    fn is(&self, item: &SyntaxNode) -> bool {
        is_below(item, &self.from, &self.through)
    }
}

/// Is `item` in the module that `through` leads to from the module `from`?
fn is_below(item: &SyntaxNode, from: &SyntaxNode, through: &[String]) -> bool {
    let mut at = item.parent();
    for name in through.iter().rev() {
        let module = at.filter(is_module).and_then(|list| list.parent()).and_then(ast::Module::cast);
        let Some(module) = module.filter(|m| m.name().is_some_and(|n| bare(n.text()) == name)) else { return false };
        at = module.syntax().parent();
    }
    at.as_ref() == Some(from)
}

/// Is `node` what holds the items of a module: the file, or the braces of a `mod`?
fn is_module(node: &SyntaxNode) -> bool {
    node.kind() == SyntaxKind::SOURCE_FILE
        || (node.kind() == SyntaxKind::ITEM_LIST && node.parent().is_some_and(|p| p.kind() == SyntaxKind::MODULE))
}

impl Facts {
    fn of(root: &SyntaxNode) -> Facts {
        let mut out = Facts::default();
        let mut near = Vec::new();
        let read = |kind| {
            use SyntaxKind as K;
            let is_item = matches!(kind, K::STRUCT | K::ENUM | K::UNION | K::TRAIT | K::TYPE_ALIAS | K::FN | K::CONST | K::STATIC);
            is_item || matches!(kind, K::MODULE | K::TYPE_PARAM | K::CONST_PARAM | K::USE | K::EXTERN_CRATE | K::IMPL)
        };
        for node in nodes(root, read) {
            match node.kind() {
                SyntaxKind::STRUCT
                | SyntaxKind::ENUM
                | SyntaxKind::UNION
                | SyntaxKind::TRAIT
                | SyntaxKind::TYPE_ALIAS
                | SyntaxKind::FN
                | SyntaxKind::CONST
                | SyntaxKind::STATIC
                | SyntaxKind::MODULE => {
                    if let Some(name) = ast::AnyHasName::cast(node.clone()).and_then(|n| n.name()) {
                        out.defs.entry(bare(name.text()).to_string()).or_default().push(node.clone());
                    }
                    if let Some(f) = ast::Fn::cast(node.clone())
                        && f.param_list().and_then(|l| l.self_param()).is_some_and(|s| s.amp_token().is_some() && s.mut_token().is_some())
                        && let Some(name) = f.name()
                    {
                        out.mut_methods.insert(bare(name.text()).to_string());
                    }
                }
                SyntaxKind::TYPE_PARAM | SyntaxKind::CONST_PARAM => {
                    if let Some(name) = ast::AnyHasName::cast(node.clone()).and_then(|n| n.name()) {
                        out.generics.insert(bare(name.text()).to_string());
                    }
                }
                SyntaxKind::USE => {
                    if let Some(tree) = ast::Use::cast(node.clone()).and_then(|u| u.use_tree()) {
                        out.imports(&node, &tree, &mut Vec::new(), &mut near);
                    }
                }
                SyntaxKind::EXTERN_CRATE => {
                    if let Some(name) = ast::ExternCrate::cast(node.clone()).and_then(|c| c.rename().and_then(|r| r.name()).or(None)) {
                        out.foreign.insert(bare(name.text()).to_string());
                    }
                }
                SyntaxKind::IMPL => {
                    if let Some(imp) = ast::Impl::cast(node.clone())
                        && let Some(name) = imp.self_ty().and_then(|t| type_name(&t))
                    {
                        out.impls.entry(name).or_default().push(imp);
                    }
                }
                _ => {}
            }
        }
        for import in near {
            // Where the file has two items of the name, no lint takes either of them.
            let own = matches!(out.defs.get(&import.name).map(Vec::as_slice), Some([one]) if import.is(one));
            if !own {
                out.foreign.insert(import.name);
            }
        }
        out
    }

    /// The names that `tree`, in the `use` item `item`, brings in. One that may be the file's own goes to `near`.
    fn imports(&mut self, item: &SyntaxNode, tree: &ast::UseTree, prefix: &mut Vec<String>, near: &mut Vec<Near>) {
        let before = prefix.len();
        if let Some(path) = tree.path() {
            let mut segments: Vec<String> = std::iter::successors(Some(path), ast::Path::qualifier)
                .filter_map(|p| p.segment().map(|s| s.syntax().text().to_string().replace(char::is_whitespace, "")))
                .collect();
            segments.reverse();
            prefix.extend(segments);
        }
        let in_std = prefix.first().is_some_and(|f| matches!(f.as_str(), "std" | "core" | "alloc"));
        if let Some(list) = tree.use_tree_list() {
            for inner in list.use_trees() {
                self.imports(item, &inner, prefix, near);
            }
        } else if tree.star_token().is_some() {
            self.foreign_glob |= !in_std;
        } else if !in_std {
            let last = prefix.last().cloned().filter(|l| l != "self").or_else(|| prefix.iter().rev().nth(1).cloned());
            let name = tree.rename().and_then(|r| r.name()).map(|n| bare(n.text()).to_string()).or(last);
            if let Some(name) = name {
                match Near::of(item, prefix, &name) {
                    Some(import) => near.push(import),
                    None => _ = self.foreign.insert(name),
                }
            }
        }
        prefix.truncate(before);
    }

    /// Is `name` something this file, or an import of it from outside std, gives a meaning of its own?
    pub(in crate::syntax) fn declares(&self, name: &str) -> bool {
        self.defs.contains_key(name) || self.foreign.contains(name)
    }

    /// As [`Facts::declares`], for the name of a type, which a function, a constant or a `static` of the file doesn't hide.
    pub(in crate::syntax) fn declares_type(&self, name: &str) -> bool {
        let is_value = |item: &SyntaxNode| matches!(item.kind(), SyntaxKind::FN | SyntaxKind::CONST | SyntaxKind::STATIC);
        self.foreign.contains(name) || self.defs.get(name).is_some_and(|items| !items.iter().all(is_value))
    }

    /// The one definition of `name` that is a `struct`, an `enum` or a `union`, when there is exactly one item of the name.
    pub(in crate::syntax) fn adt(&self, name: &str) -> Option<&SyntaxNode> {
        match self.defs.get(name)?.as_slice() {
            [one] if matches!(one.kind(), SyntaxKind::STRUCT | SyntaxKind::ENUM | SyntaxKind::UNION) && !self.foreign.contains(name) => {
                Some(one)
            }
            _ => None,
        }
    }
}

impl Facts {
    /// The [`Facts::adt`] that the path `names`, written at `at`, leads to. A path of more than one name is followed through the modules that this file writes
    /// out; `crate` is this file only where it is a crate's root. `None` where the path leads elsewhere or can't be followed: the file may have another type of
    /// the same last name.
    pub(in crate::syntax) fn adt_at(&self, names: &[String], at: &SyntaxNode) -> Option<&SyntaxNode> {
        let (name, modules) = names.split_last()?;
        let item = self.adt(name)?;
        let Some(first) = modules.first() else { return Some(item) };
        let ups = modules.iter().take_while(|m| matches!(m.as_str(), "self" | "super")).count();
        let from = if first == "crate" {
            at.ancestors().last().filter(|_| is_the_root())?
        } else {
            let supers = modules[..ups].iter().filter(|m| *m == "super").count();
            at.ancestors().filter(is_module).nth(supers)?
        };
        let through = &modules[if first == "crate" { 1 } else { ups }..];
        is_below(item, &from, through).then_some(item)
    }
}

/// The last name of the type `ty` (a path), as a struct's impl names it.
fn type_name(ty: &ast::Type) -> Option<String> {
    match ty {
        ast::Type::PathType(p) => Some(bare(p.path()?.segment()?.name_ref()?.text()).to_string()),
        ast::Type::ParenType(p) => type_name(&p.ty()?),
        _ => None,
    }
}

#[derive(Default)]
struct Cache {
    root: Option<SyntaxNode>,
    facts: Option<Rc<Facts>>,
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::new(Cache::default());
}

/// The tree of the file that `node` is in, which is the one the macro call around it is in when it is in a macro's arguments.
pub(in crate::syntax) fn file_root(node: &SyntaxNode, outside: Option<&Place<'_>>) -> SyntaxNode {
    let mut at = node.clone();
    let mut place = outside;
    while let Some(p) = place {
        at = p.call.clone();
        place = p.outside;
    }
    at.ancestors().last().unwrap_or(at)
}

/// What the file around `node` says of its names.
pub(in crate::syntax) fn facts(node: &SyntaxNode, outside: Option<&Place<'_>>) -> Rc<Facts> {
    let root = file_root(node, outside);
    CACHE.with_borrow_mut(|cache| {
        if cache.root.as_ref() != Some(&root) || cache.facts.is_none() {
            cache.facts = Some(Rc::new(Facts::of(&root)));
            cache.root = Some(root);
        }
        cache.facts.clone().unwrap_or_default()
    })
}
