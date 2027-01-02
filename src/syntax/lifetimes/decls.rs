//! Whether a type's path hides lifetime parameters (`Ref<u8>` is `Ref<'_, u8>`), as far as the file and std's well-known names
//! say. For a name from another crate or file this has no answer.

use super::refs::Scope;
use crate::syntax::walk::nodes;
use crate::trail::{Before, Trail};
use ra_ap_syntax::ast::{self, AstNode, HasGenericArgs, HasName};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// The inline modules from the file's root down to where a node is: `mod a { mod b { .. } }` is `["a", "b"]`.
type Module = Vec<String>;

/// A `use`, by the name it brings in.
struct Import {
    /// Where the `use` is.
    module: Trail,
    /// Its path, before any `as`.
    path: Trail,
}

/// What a file declares and imports, by name, and where.
#[derive(Default)]
pub(super) struct Decls {
    /// A struct, enum, union, alias or trait, by name, with its module and whether it has lifetime parameters.
    items: HashMap<String, Vec<(Trail, bool)>>,
    imports: HashMap<String, Vec<Import>>,
    /// The modules that this file has inline.
    modules: HashSet<Module>,
    /// The names that something in a body, an item or a `use`, may bring in: they say nothing of the same name elsewhere.
    locals: HashSet<String>,
    /// The modules with a `use` of everything in a path outside std, which may bring in anything.
    globs: HashSet<Module>,
    /// The `macro_rules!` of this file, and the lifetimes that what they write has.
    macros: HashMap<String, Vec<String>>,
}

thread_local! {
    /// The declarations of the file last asked about, so that each function of it doesn't read the file again.
    static LAST: RefCell<Option<(SyntaxNode, Rc<Decls>)>> = const { RefCell::new(None) };
}

/// The declarations of the file that `node` is in.
pub(super) fn of(node: &SyntaxNode) -> Rc<Decls> {
    let root = node.ancestors().last().unwrap_or_else(|| node.clone());
    LAST.with(|last| {
        let mut last = last.borrow_mut();
        if let Some((tree, decls)) = last.as_ref()
            && *tree == root
        {
            return decls.clone();
        }
        let decls = Rc::new(Decls::scan(&root));
        *last = Some((root, decls.clone()));
        decls
    })
}

/// The inline modules around `node`, and whether a block is.
pub(super) fn module_of(node: &SyntaxNode) -> Module {
    let mut path: Module = node
        .ancestors()
        .filter(|a| a.kind() == SyntaxKind::MODULE)
        .filter_map(|m| m.children().find_map(ast::Name::cast).map(|n| n.text().to_string()))
        .collect();
    path.reverse();
    path
}

fn in_block(node: &SyntaxNode) -> bool {
    node.ancestors().skip(1).any(|a| a.kind() == SyntaxKind::STMT_LIST)
}

impl Decls {
    fn scan(root: &SyntaxNode) -> Decls {
        let mut out = Decls::default();
        let (mut modules, mut paths) = (Before::default(), Before::default());
        out.modules.insert(Vec::new());
        let read = |kind| {
            use SyntaxKind as K;
            matches!(kind, K::STRUCT | K::ENUM | K::UNION | K::TYPE_ALIAS | K::TRAIT | K::MACRO_RULES | K::MODULE | K::USE_TREE)
        };
        for node in nodes(root, read) {
            match node.kind() {
                SyntaxKind::STRUCT | SyntaxKind::ENUM | SyntaxKind::UNION | SyntaxKind::TYPE_ALIAS | SyntaxKind::TRAIT => {
                    let Some(name) = node.children().find_map(ast::Name::cast) else { continue };
                    let name = name.text().to_string();
                    // An associated type of a trait or an impl isn't a name of the module.
                    if node.parent().is_some_and(|p| p.kind() == SyntaxKind::ASSOC_ITEM_LIST) {
                        continue;
                    }
                    if in_block(&node) {
                        out.locals.insert(name);
                        continue;
                    }
                    let lifetimes =
                        node.children().find_map(ast::GenericParamList::cast).is_some_and(|l| l.lifetime_params().next().is_some());
                    out.items.entry(name).or_default().push((modules.same(module_of(&node)), lifetimes));
                }
                SyntaxKind::MACRO_RULES => {
                    let Some(name) = node.children().find_map(ast::Name::cast) else { continue };
                    let written = node.descendants_with_tokens().filter_map(NodeOrToken::into_token);
                    let written = written.filter(|t| t.kind() == SyntaxKind::LIFETIME_IDENT).map(|t| t.text().to_string());
                    let known = out.macros.entry(name.text().to_string()).or_default();
                    for lifetime in written {
                        if !known.contains(&lifetime) {
                            known.push(lifetime);
                        }
                    }
                }
                SyntaxKind::MODULE => {
                    if node.children().any(|c| c.kind() == SyntaxKind::ITEM_LIST) {
                        out.modules.insert(module_of(&node));
                    }
                }
                SyntaxKind::USE_TREE => {
                    if let Some(tree) = ast::UseTree::cast(node) {
                        out.import(&tree, (&mut modules, &mut paths));
                    }
                }
                _ => {}
            }
        }
        out
    }

    fn import(&mut self, tree: &ast::UseTree, (modules, paths): (&mut Before, &mut Before)) {
        let block = in_block(tree.syntax());
        if tree.use_tree_list().is_some() {
            return;
        }
        let mut chain: Vec<ast::UseTree> = tree.syntax().ancestors().filter_map(ast::UseTree::cast).collect();
        chain.reverse();
        let mut names: Vec<String> = Vec::new();
        for tree in &chain {
            let mut segments: Vec<String> = Vec::new();
            let mut path = tree.path();
            while let Some(p) = path {
                segments.extend(p.segment().and_then(|s| s.name_ref()).map(|n| n.text().to_string()));
                path = p.qualifier();
            }
            segments.reverse();
            names.extend(segments);
        }
        let module = module_of(tree.syntax());
        if tree.star_token().is_some() {
            if !block && !matches!(names.first().map(String::as_str), Some("std" | "core" | "alloc")) {
                self.globs.insert(module);
            }
            return;
        }
        // `use a::b::{self}` names `b`.
        if names.last().is_some_and(|n| n == "self") {
            names.pop();
        }
        let Some(last) = names.last() else { return };
        let imported = match tree.rename() {
            Some(rename) => rename.name().map(|n| n.text().to_string()),
            None => Some(last.clone()),
        };
        if let Some(imported) = imported {
            if block {
                self.locals.insert(imported);
            } else {
                self.imports.entry(imported).or_default().push(Import { module: modules.same(module), path: paths.but_last(names) });
            }
        }
    }

    /// The lifetimes that the macro `name` writes, if it is one of this file's.
    pub(super) fn lifetimes_written(&self, name: &str) -> Option<&[String]> {
        self.macros.get(name).map(Vec::as_slice)
    }

    /// The items called `name` in `module`: whether they have lifetimes, if they agree.
    fn declared(&self, name: &str, module: &Module) -> Option<bool> {
        let mut here = self.items.get(name)?.iter().filter(|(m, _)| m.iter().eq(module)).map(|(_, l)| *l);
        let first = here.next()?;
        here.all(|l| l == first).then_some(first)
    }

    /// Does `module` have an item or a `use` of this name?
    fn has(&self, name: &str, module: &Module) -> bool {
        self.items.get(name).is_some_and(|v| v.iter().any(|(m, _)| m.iter().eq(module)))
            || self.imports.get(name).is_some_and(|v| v.iter().any(|i| i.module.iter().eq(module)))
    }

    /// The module a path of modules, from `base`, names, if this file has it inline.
    fn walk(&self, base: &Module, segments: &[String]) -> Option<Module> {
        let mut at = base.clone();
        for segment in segments {
            match segment.as_str() {
                "self" => {}
                "super" => {
                    at.pop()?;
                }
                _ => {
                    at.push(segment.clone());
                    if !self.modules.contains(&at) {
                        return None;
                    }
                }
            }
        }
        Some(at)
    }

    /// What the item that a path names, from `module`, is: its last segment is the name, in a module of this file or in std.
    fn resolve(&self, segments: &[String], module: &Module) -> Option<bool> {
        let (name, middle) = segments.split_last()?;
        let first = middle.first()?;
        if matches!(first.as_str(), "std" | "core" | "alloc") {
            return std_name(segments);
        }
        match first.as_str() {
            "crate" => self.declared(name, &self.walk(&Vec::new(), &middle[1..])?),
            "self" | "super" => self.declared(name, &self.walk(module, middle)?),
            // Relative to the module in 2018 and from the root in 2015: a name where they differ is no one's.
            _ => {
                let here = self.walk(module, middle).and_then(|m| self.declared(name, &m));
                let from_root = self.walk(&Vec::new(), middle).and_then(|m| self.declared(name, &m));
                if module.is_empty() || here == from_root { here } else { None }
            }
        }
    }

    /// What the name says, used in `module`: it is a type or a trait of the module, or it is std's.
    fn by_name(&self, name: &str, module: &Module) -> Option<bool> {
        if self.locals.contains(name) {
            return None;
        }
        let imports: Vec<&Import> = self.imports.get(name).into_iter().flatten().filter(|i| i.module.iter().eq(module)).collect();
        let item = self.items.get(name).is_some_and(|v| v.iter().any(|(m, _)| m.iter().eq(module)));
        match (item, imports.is_empty()) {
            (true, true) => self.declared(name, module),
            (true, false) => None,
            (false, false) => {
                let mut answers = imports.iter().map(|i| self.resolve_import(i));
                let first = answers.next()??;
                answers.all(|a| a == Some(first)).then_some(first)
            }
            (false, true) => {
                // A glob may bring in a name that takes the prelude's place.
                (prelude(name) && (is_primitive(name) || !self.globs.contains(module))).then_some(false)
            }
        }
    }

    fn resolve_import(&self, import: &Import) -> Option<bool> {
        let whole = |list: &Trail| list.iter().cloned().collect::<Vec<_>>();
        self.resolve(&whole(&import.path), &whole(&import.module))
    }
}

/// Does the type or trait that `path` names have lifetime parameters that the path leaves out? `None` is that this doesn't
/// know.
pub(super) fn hides(path: &ast::Path, scope: &Scope) -> Option<bool> {
    let mut segments = Vec::new();
    let mut next = Some(path.clone());
    while let Some(p) = next {
        let segment = p.segment()?;
        // `<T as Trait>::Name` is an associated type, which hides nothing.
        if segment.type_anchor().is_some() {
            return Some(false);
        }
        segments.push((segment.name_ref()?.text().to_string(), segment));
        next = p.qualifier();
    }
    segments.reverse();
    let (last_name, last) = segments.last()?;
    if last.generic_arg_list().is_some_and(|l| l.lifetime_args().next().is_some()) || last.parenthesized_arg_list().is_some() {
        return Some(false);
    }
    let first = &segments.first()?.0;
    if first == "Self" || scope.generics.contains(first) {
        return Some(false);
    }
    if segments.len() == 1 {
        return scope.decls.by_name(first, &scope.module);
    }
    if scope.decls.locals.contains(first) {
        return None;
    }
    let names: Vec<String> = segments.iter().map(|(n, _)| n.clone()).collect();
    let from_std = |root: &str| matches!(root, "std" | "core" | "alloc");
    if from_std(first) {
        return std_name(&names);
    }
    // A module that the file imports from std: `use std::fmt;` and `fmt::Formatter`.
    let imported = scope.decls.imports.get(first).filter(|i| i.iter().any(|i| i.module.iter().eq(&scope.module)));
    if let Some(imports) = imported {
        let std = |i: &Import| i.path.first().is_some_and(|root| from_std(root)) && i.path.last() == Some(first);
        return imports
            .iter()
            .filter(|i| i.module.iter().eq(&scope.module))
            .all(std)
            .then(|| std_name(&[first.clone(), last_name.clone()]))
            .flatten();
    }
    if scope.decls.has(first, &scope.module) {
        return None;
    }
    scope.decls.resolve(&names, &scope.module)
}

/// Types and traits of std with no lifetime parameters.
const WITHOUT: &[&str] = &[
    "String",
    "Vec",
    "Option",
    "Result",
    "Box",
    "Rc",
    "Arc",
    "HashMap",
    "HashSet",
    "BTreeMap",
    "BTreeSet",
    "VecDeque",
    "BinaryHeap",
    "LinkedList",
    "Cell",
    "RefCell",
    "Mutex",
    "RwLock",
    "PathBuf",
    "OsString",
    "CString",
    "Duration",
    "Instant",
    "SystemTime",
    "Ordering",
    "PhantomData",
    "Pin",
    "NonNull",
    "Weak",
    "Infallible",
    "Range",
    "RangeInclusive",
    "RangeFrom",
    "RangeTo",
    "Wrapping",
    "Reverse",
    "OnceCell",
    "OnceLock",
    "Error",
    "Iterator",
    "IntoIterator",
    "DoubleEndedIterator",
    "ExactSizeIterator",
    "Display",
    "Debug",
    "Clone",
    "Copy",
    "Send",
    "Sync",
    "Sized",
    "Unpin",
    "Default",
    "Eq",
    "PartialEq",
    "Ord",
    "PartialOrd",
    "Hash",
    "Hasher",
    "Into",
    "From",
    "TryFrom",
    "TryInto",
    "AsRef",
    "AsMut",
    "ToString",
    "ToOwned",
    "Borrow",
    "BorrowMut",
    "Future",
    "Drop",
    "Deref",
    "DerefMut",
    "Any",
    "Extend",
    "FromIterator",
    "Sum",
    "Product",
    "Add",
    "Sub",
    "Mul",
    "Div",
    "Neg",
    "Not",
    "Index",
    "IndexMut",
    "Read",
    "Write",
    "BufRead",
    "Seek",
    "FromStr",
    "Fn",
    "FnMut",
    "FnOnce",
];
/// Types of std that have one.
const WITH: &[&str] = &[
    "Formatter",
    "Ref",
    "RefMut",
    "Cow",
    "Chars",
    "CharIndices",
    "MutexGuard",
    "RwLockReadGuard",
    "RwLockWriteGuard",
    "Arguments",
    "Drain",
];

/// What std's item that `path` names is, by its last segment and the one before it.
fn std_name(path: &[String]) -> Option<bool> {
    let name = path.last()?.as_str();
    // `fmt::Display` is a trait, and `path::Display` has a lifetime.
    if name == "Display" && path.len() >= 2 && path[path.len() - 2] != "fmt" {
        return None;
    }
    // What std has in lower case is a primitive, a C type, a module or no type at all, and rustc takes a primitive's name that a `use`
    // gives to one of the last two (`use std::fmt as u8;`) for the primitive.
    let lower = name.starts_with(|c: char| c.is_ascii_lowercase() || c == '_');
    if WITHOUT.contains(&name) || lower { Some(false) } else { WITH.contains(&name).then_some(true) }
}

fn is_primitive(name: &str) -> bool {
    matches!(
        name,
        "bool"
            | "char"
            | "str"
            | "f32"
            | "f64"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
    )
}

/// What a file has without importing it, and has no lifetime parameters.
fn prelude(name: &str) -> bool {
    is_primitive(name)
        || matches!(
            name,
            "String"
                | "Vec"
                | "Option"
                | "Result"
                | "Box"
                | "Iterator"
                | "IntoIterator"
                | "DoubleEndedIterator"
                | "ExactSizeIterator"
                | "Extend"
                | "FromIterator"
                | "Clone"
                | "Copy"
                | "Send"
                | "Sync"
                | "Sized"
                | "Unpin"
                | "Default"
                | "Eq"
                | "PartialEq"
                | "Ord"
                | "PartialOrd"
                | "Into"
                | "From"
                | "TryFrom"
                | "TryInto"
                | "AsRef"
                | "AsMut"
                | "ToString"
                | "ToOwned"
                | "Drop"
                | "Fn"
                | "FnMut"
                | "FnOnce"
        )
}
