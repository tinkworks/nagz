//! What a path names, as far as the file around it says: the `use`s and the items of each scope from the path up to the
//! file, then the preludes. The lints that look for one of std's traits or types by its name ask here, so that a crate
//! with a trait of its own with that name isn't taken for std's.
//!
//! The answer is [`Name::Foreign`] only when a `use`, a path or a prelude leads out of the crate by itself. A path that
//! begins at the crate (`use crate::prelude::Add`), a name a glob of the crate or a macro may give, and one the file
//! can't follow is [`Name::Unknown`], which no lint takes for a finding: those are stated misses, never false findings.
//! A scope's names are read once, and where each import and each glob leads is worked out once; the table of each scope is kept
//! for the file that is being linted.

use super::bare;
use super::definitions::is_module;
use super::impls::Written;
use super::scan::is_the_root;
use crate::syntax::walk::nodes;
use crate::trail::Trail;
use ra_ap_syntax::ast::{self, HasGenericParams, HasName};
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxKind, SyntaxNode};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// What a path means.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Name {
    /// An item of another crate, as its path is written there from the crate's name: `["std", "cmp", "PartialEq"]`.
    Foreign(Vec<String>),
    /// Something the file itself defines: a type, a trait, a module or a generic parameter.
    Here,
    /// Something the file can't settle.
    Unknown,
}

/// What one scope says of a name.
enum Entry {
    /// An item, or a type in an `extern` block.
    Here(SyntaxNode),
    /// `use a::b` (or `extern crate a`): where it leads, as written.
    Use(Trail),
}

/// The names a scope has: its items and its imports, in the namespace of types.
#[derive(Default)]
struct Table {
    types: HashMap<String, Vec<Entry>>,
    /// The paths of its globs.
    globs: Vec<Trail>,
    /// The identifiers in the item-position macro calls of the scope, and in the macros of the file that they call: any
    /// of those may be an item with that name.
    from_macros: HashSet<String>,
}

/// The globs of a scope, by where they lead.
#[derive(Default)]
struct Globs {
    /// The paths of those that lead to a module of std's with an item that is asked about: a path that is there twice, or more
    /// often, is here twice.
    std: Vec<Vec<String>>,
    /// One leads to a module that the file can't settle.
    unknown: bool,
}

/// How many imports a name is followed through.
const DEEPEST: usize = 12;

/// The tables of the file that was linted last, kept with its root so that no other file is taken for it.
struct Memo {
    root: SyntaxNode,
    tables: HashMap<SyntaxNode, Rc<Table>>,
    /// Where the globs of a scope lead, by how many imports may be followed.
    globs: HashMap<(SyntaxNode, usize), Rc<Globs>>,
    /// What the names that a scope has are, by how many imports may be followed.
    meanings: HashMap<(SyntaxNode, usize), HashMap<String, Name>>,
    /// The identifiers in each `macro_rules!` of the file, by its name.
    macros: Option<Rc<HashMap<String, HashSet<String>>>>,
    /// What each `use .. as name` of the file renames: the last name of its path.
    renames: Option<Rc<HashMap<String, Vec<String>>>>,
    /// Whether the file has an `as` after the name of a function of std's that returns `!`, for [`renames_here`].
    renames_an_ending: Option<bool>,
    /// The `impl`s of a trait that a scope has, by the last names of the trait and the type; for those that were asked.
    impls: HashMap<SyntaxNode, HashMap<(String, String), Vec<ast::Impl>>>,
    /// What a body says of its `impl`s, for those that were asked.
    written: HashMap<SyntaxNode, Rc<Written>>,
    /// The `impl`s of a `Display` in the file's bodies.
    displays_in_bodies: Option<Rc<Vec<ast::Impl>>>,
}

thread_local! {
    static MEMO: RefCell<Option<Memo>> = const { RefCell::new(None) };
}

/// The path's names, as written: `crate`, `self`, `super` and `Self` are names; a leading `::` is an empty first one.
/// `None` for one with a type in front (`<T as Tr>::X`).
pub(crate) fn segments(path: &ast::Path) -> Option<Vec<String>> {
    let mut out = match path.qualifier() {
        Some(q) => segments(&q)?,
        None => Vec::new(),
    };
    let segment = path.segment()?;
    if segment.coloncolon_token().is_some() && out.is_empty() {
        out.push(String::new());
    }
    out.push(match segment.kind()? {
        ast::PathSegmentKind::Name(n) => n.text().strip_prefix("r#").unwrap_or(n.text()).to_string(),
        ast::PathSegmentKind::SelfTypeKw => "Self".into(),
        ast::PathSegmentKind::SelfKw => "self".into(),
        ast::PathSegmentKind::SuperKw => "super".into(),
        ast::PathSegmentKind::CrateKw => "crate".into(),
        ast::PathSegmentKind::Type { .. } => return None,
    });
    Some(out)
}

/// Does a `use` of the file give the name `name` to one of `originals`?
pub(super) fn renames_one_of(at: &SyntaxNode, name: &str, originals: &[&str]) -> bool {
    with_memo(at, |memo| {
        let renames = memo.renames.get_or_insert_with(|| {
            let mut out: HashMap<String, Vec<String>> = HashMap::new();
            // The `use`s of the file's modules; one in a body isn't looked at.
            let mut todo = vec![memo.root.clone()];
            while let Some(node) = todo.pop() {
                for child in node.children() {
                    match child.kind() {
                        SyntaxKind::MODULE | SyntaxKind::ITEM_LIST => todo.push(child),
                        SyntaxKind::USE => {
                            for tree in child.descendants().filter_map(ast::UseTree::cast) {
                                let new = tree.rename().and_then(|r| r.name());
                                if let (Some(path), Some(new)) = (tree.path().and_then(|p| segments(&p)), new)
                                    && let Some(last) = path.last()
                                {
                                    out.entry(new.text().to_string()).or_default().push(last.clone());
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            Rc::new(out)
        });
        renames.get(name).is_some_and(|o| o.iter().any(|o| originals.contains(&o.as_str())))
    })
}

/// Does the nearest `use` that gives the name `name` at `at`, in a body too, give it to one of `endings`, the functions of std's that return
/// `!`, or to one of `libc`'s?
pub(super) fn renames_here(at: &SyntaxNode, name: &str, endings: &[&str]) -> bool {
    // Nearly no file does, and each call in a loop asks.
    let may = with_memo(at, |memo| {
        let root = &memo.root;
        *memo.renames_an_ending.get_or_insert_with(|| super::scan::renames(root, |word| endings.contains(&word)))
    });
    may && import_of(name, at).is_some_and(|(by, to)| {
        // One of the crate's own may have the name too: `use crate::m::exit as quit`.
        let Name::Foreign(path) = imported(to, &by) else { return false };
        match path.as_slice() {
            [of, .., last] if is_std(of) => endings.contains(&last.as_str()),
            [of, last] => of == "libc" && matches!(last.as_str(), "abort" | "exit"),
            _ => false,
        }
    })
}

/// Is `name` the name of one of std's crates?
fn is_std(name: &str) -> bool {
    matches!(name, "alloc" | "core" | "std")
}

/// What the path `to` of an import in the scope `by` names, through the modules that the file writes out and their imports too. A macro call beside
/// the import may have the word `std` in it, which doesn't make it another crate.
pub(super) fn imported(to: Vec<String>, by: &SyntaxNode) -> Name {
    let (mut to, mut by) = (to, by.clone());
    for _ in 0..DEEPEST {
        match in_scope(&to, &by) {
            Name::Unknown if to.first().is_some_and(|of| is_std(of)) => return Name::Foreign(to),
            Name::Unknown => {}
            meant => return meant,
        }
        let Some(next) = through_an_import(&to, &by) else { return Name::Unknown };
        (by, to) = next;
    }
    Name::Unknown
}

/// The path `to` in the scope `by` with the first import on its way put in, and the scope of that: `super::process::exit` is `std::process::exit`
/// where the module around has `use std::process`. `None` where the file has no such import, or two.
fn through_an_import(to: &[String], by: &SyntaxNode) -> Option<(SyntaxNode, Vec<String>)> {
    let and = |path: Vec<String>, rest: &[String]| path.into_iter().chain(rest.iter().cloned()).collect();
    let ups = to.iter().take_while(|name| matches!(name.as_str(), "crate" | "self" | "super")).count();
    if ups == 0 {
        let (first, rest) = to.split_first()?;
        return import_of(first, by).map(|(scope, path)| (scope, and(path, rest)));
    }
    let mut module = if to[0] == "crate" {
        // `crate` is this file only where it is a crate's root.
        by.ancestors().last().filter(|_| is_the_root())?
    } else {
        let supers = to[..ups].iter().filter(|name| *name == "super").count();
        by.ancestors().filter(is_module).nth(supers)?
    };
    let mut rest = &to[ups..];
    while let Some((name, after)) = rest.split_first() {
        let item = with_memo(&module, |memo| match table_of(memo, &module).types.get(name).map(Vec::as_slice) {
            Some([Entry::Use(path)]) => Some(Err(path.iter().cloned().collect())),
            Some([Entry::Here(item)]) => Some(Ok(item.clone())),
            _ => None,
        });
        match item? {
            Ok(item) => module = ast::Module::cast(item)?.item_list()?.syntax().clone(),
            Err(path) => return Some((module, and(path, after))),
        }
        rest = after;
    }
    None
}

/// What `path` names, from where it is written.
pub(crate) fn resolve(path: &ast::Path) -> Name {
    match segments(path) {
        Some(segments) => in_scope(&segments, path.syntax()),
        None => Name::Unknown,
    }
}

/// What the file has by one name.
pub(super) enum Own {
    /// The one item with it in the nearest scope that has it.
    Item(SyntaxNode),
    /// A generic parameter.
    Parameter,
    /// No scope gives it, but for a glob that isn't of std, if `globs` says there is one.
    Nothing { globs: bool },
    /// An import, or a name that two items have (under `cfg`s).
    Unclear,
    /// A name that is in a macro's call or definition, which may write an item with it.
    InAMacro,
}

/// What gives the name `name` in the scopes around `at`.
pub(super) fn own(name: &str, at: &SyntaxNode) -> Own {
    with_memo(at, |memo| {
        let mut foreign_globs = false;
        for scope in at.ancestors() {
            if declares_parameter(&scope, name) {
                return Own::Parameter;
            }
            if !matches!(scope.kind(), SyntaxKind::STMT_LIST | SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE) {
                continue;
            }
            let table = table_of(memo, &scope);
            match table.types.get(name).map(Vec::as_slice) {
                Some([Entry::Here(item)]) => return Own::Item(item.clone()),
                Some(_) => return Own::Unclear,
                None if table.from_macros.contains(name) => return Own::InAMacro,
                None => {}
            }
            let of_std = |glob: &Trail| matches!(glob.first().map(String::as_str), Some("std" | "core" | "alloc"));
            foreign_globs |= !table.globs.iter().all(of_std);
            if matches!(scope.kind(), SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE) {
                break;
            }
        }
        Own::Nothing { globs: foreign_globs }
    })
}

/// The items with the name `name` in the scope for which [`own`] says [`Own::Unclear`], which `cfg`s pick one of. None where an import has it too.
pub(super) fn picked_by_cfg(name: &str, at: &SyntaxNode) -> Vec<SyntaxNode> {
    let item = |entry: &Entry| match entry {
        Entry::Here(item) => Some(item.clone()),
        Entry::Use(_) => None,
    };
    with_memo(at, |memo| {
        let mut scopes =
            at.ancestors().filter(|s| matches!(s.kind(), SyntaxKind::STMT_LIST | SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE));
        let items =
            scopes.find_map(|scope| table_of(memo, &scope).types.get(name).map(|all| all.iter().map(item).collect::<Option<Vec<_>>>()));
        items.flatten().unwrap_or_default()
    })
}

/// As [`picked_by_cfg`], where an import may have the name too: the items alone.
pub(super) fn items_of(name: &str, at: &SyntaxNode) -> Vec<SyntaxNode> {
    let item = |entry: &Entry| match entry {
        Entry::Here(item) => Some(item.clone()),
        Entry::Use(_) => None,
    };
    with_memo(at, |memo| {
        let mut scopes =
            at.ancestors().filter(|s| matches!(s.kind(), SyntaxKind::STMT_LIST | SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE));
        scopes.find_map(|scope| table_of(memo, &scope).types.get(name).map(|all| all.iter().filter_map(item).collect())).unwrap_or_default()
    })
}

/// The import of the name `name` that the code at `at` sees, where no glob gives it: its scope and its path as written. Unlike [`in_scope`] this takes
/// no macro call for one that may write an item with the name, so it answers for a name in a macro's arguments too.
pub(super) fn import_of(name: &str, at: &SyntaxNode) -> Option<(SyntaxNode, Vec<String>)> {
    with_memo(at, |memo| {
        for scope in at.ancestors() {
            if !matches!(scope.kind(), SyntaxKind::STMT_LIST | SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE) {
                continue;
            }
            match table_of(memo, &scope).types.get(name).map(Vec::as_slice) {
                Some([Entry::Use(path)]) => return Some((scope, path.iter().cloned().collect())),
                None if scope.kind() == SyntaxKind::STMT_LIST => {}
                _ => return None,
            }
        }
        None
    })
}

/// The `use` in the scope `scope` that gives the name `name`, as [`import_of`] has found that one does.
pub(super) fn use_of(name: &str, scope: &SyntaxNode) -> Option<SyntaxNode> {
    let gives = |tree: ast::UseTree| match tree.rename() {
        Some(new) => new.name().is_some_and(|n| bare(n.text()) == name),
        None => {
            tree.use_tree_list().is_none() && tree.path().and_then(|p| segments(&p)).is_some_and(|s| s.last().is_some_and(|n| n == name))
        }
    };
    let mut uses = crate::work::counted(scope.children()).filter(|n| n.kind() == SyntaxKind::USE);
    uses.find(|u| u.descendants().filter_map(ast::UseTree::cast).any(gives))
}

/// How many `impl`s of one trait for one type are kept: more than code has.
const MOST_IMPLS: usize = 16;

/// The `impl`s of a trait with the last name `of` for the type `ty`, in the file's scope or module that holds `at`.
pub(super) fn impls(at: &SyntaxNode, of: &str, ty: &str) -> Vec<ast::Impl> {
    let Some(scope) = at.parent() else { return Vec::new() };
    with_memo(at, |memo| {
        let found = memo.impls.entry(scope.clone()).or_insert_with(|| {
            let mut out: HashMap<(String, String), Vec<ast::Impl>> = HashMap::new();
            for imp in crate::work::counted(scope.children()).filter_map(ast::Impl::cast) {
                let last = |ty: Option<ast::Type>| match ty {
                    Some(ast::Type::PathType(p)) => p.path().and_then(|p| segments(&p)).and_then(|mut s| s.pop()),
                    _ => None,
                };
                let (Some(of), Some(ty)) = (last(imp.trait_()), last(imp.self_ty())) else { continue };
                let same = out.entry((of, ty)).or_default();
                if same.len() < MOST_IMPLS {
                    same.push(imp);
                }
            }
            out
        });
        found.get(&(of.to_string(), ty.to_string())).cloned().unwrap_or_default()
    })
}

/// What the code in the body `list` says of the `impl`s that it has.
pub(super) fn written(list: &SyntaxNode) -> Rc<Written> {
    if let Some(known) = with_memo(list, |memo| memo.written.get(list).cloned()) {
        return known;
    }
    // Not under the memo, which reading the names of traits takes too.
    let written = Rc::new(Written::of(list));
    with_memo(list, |memo| memo.written.insert(list.clone(), written.clone()));
    written
}

/// The `impl`s in the bodies of the file of `at` that are of a trait whose last name is `Display`: read once, for the few files that ask.
pub(super) fn displays_in_bodies(at: &SyntaxNode) -> Rc<Vec<ast::Impl>> {
    with_memo(at, |memo| {
        let root = &memo.root;
        let read = || {
            let is_display = |imp: &ast::Impl| match imp.trait_() {
                Some(ast::Type::PathType(of)) => {
                    of.path().and_then(|p| segments(&p)).is_some_and(|s| s.last().is_some_and(|n| n == "Display"))
                }
                _ => false,
            };
            let all = crate::work::counted(super::walk::nodes(root, |kind| kind == SyntaxKind::IMPL)).filter_map(ast::Impl::cast);
            Rc::new(all.filter(|imp| is_display(imp) && !crate::gated::in_modules(imp.syntax())).collect())
        };
        Rc::clone(memo.displays_in_bodies.get_or_insert_with(read))
    })
}

/// What the names `segments` name, from the scopes around `at`.
pub(super) fn in_scope(segments: &[String], at: &SyntaxNode) -> Name {
    with_memo(at, |memo| lookup_path(memo, segments, at, true, DEEPEST))
}

fn with_memo<R>(at: &SyntaxNode, f: impl FnOnce(&mut Memo) -> R) -> R {
    let root = at.ancestors().last().unwrap_or_else(|| at.clone());
    MEMO.with(|memo| {
        let mut memo = memo.borrow_mut();
        if memo.as_ref().is_none_or(|m| m.root != root) {
            *memo = Some(Memo {
                root,
                tables: HashMap::new(),
                globs: HashMap::new(),
                meanings: HashMap::new(),
                macros: None,
                renames: None,
                renames_an_ending: None,
                impls: HashMap::new(),
                written: HashMap::new(),
                displays_in_bodies: None,
            });
        }
        f(memo.as_mut().unwrap_or_else(|| unreachable!("it was just made")))
    })
}

fn lookup_path<S: AsRef<str>>(memo: &mut Memo, segments: &[S], at: &SyntaxNode, globs: bool, depth: usize) -> Name {
    let Some((first, rest)) = segments.split_first() else { return Name::Unknown };
    let first = first.as_ref();
    let rest = || rest.iter().map(|name| name.as_ref().to_string());
    if first.is_empty() {
        // `::std::cmp::PartialEq`: the first name after it is a crate's.
        return Name::Foreign(rest().collect());
    }
    if matches!(first, "crate" | "self" | "super") {
        return Name::Unknown;
    }
    match find(memo, first, at, segments.len() > 1, globs, depth) {
        Name::Foreign(mut path) => {
            path.extend(rest());
            Name::Foreign(path)
        }
        other => other,
    }
}

/// The name of one segment, from the scopes around `at`. A glob can shadow a prelude name and nothing else, since one
/// that gives a crate's name is an error beside the crate: only a path that is written to be read (`globs`) looks at
/// them, and not the path of an import.
fn find(memo: &mut Memo, name: &str, at: &SyntaxNode, prefix: bool, globs: bool, depth: usize) -> Name {
    if name == "Self" {
        return Name::Here;
    }
    if depth == 0 {
        return Name::Unknown;
    }
    let mut blocked = false;
    for scope in at.ancestors() {
        if declares_parameter(&scope, name) {
            return Name::Here;
        }
        if !matches!(scope.kind(), SyntaxKind::STMT_LIST | SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE) {
            continue;
        }
        let table = table_of(memo, &scope);
        if let Some(entries) = table.types.get(name) {
            return meaning(memo, name, entries, &scope, depth);
        }
        if table.from_macros.contains(name) {
            return Name::Unknown;
        }
        if globs {
            // A glob gives a name that its module has; one of std's is taken to have it when std has an item of that name.
            let globs = globs_of(memo, &table, &scope, depth);
            blocked |= globs.unknown;
            let with_name = |glob: &Vec<String>| glob.iter().cloned().chain([name.to_string()]).collect::<Vec<_>>();
            let mut candidates: Vec<_> = globs.std.iter().map(with_name).filter(|path| crate::syntax::std_items::exists(path)).collect();
            match candidates.len() {
                0 => {}
                1 => return Name::Foreign(candidates.remove(0)),
                _ => return Name::Unknown,
            }
        }
        if matches!(scope.kind(), SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE) {
            break;
        }
    }
    outside(name, prefix, blocked)
}

/// What `name` is in `scope`, which has these `entries` for it.
fn meaning(memo: &mut Memo, name: &str, entries: &[Entry], scope: &SyntaxNode, depth: usize) -> Name {
    let key = (scope.clone(), depth);
    if let Some(known) = memo.meanings.get(&key).and_then(|names| names.get(name)) {
        return known.clone();
    }
    let mut found = crate::work::counted(entries.iter()).map(|entry| match entry {
        Entry::Here(_) => Name::Here,
        Entry::Use(path) => lookup_path(memo, &path.names(), scope, false, depth - 1),
    });
    // Two entries of one name (under `cfg`s) that mean the same thing mean it.
    let first = found.next().unwrap_or(Name::Unknown);
    let out = if found.all(|f| f == first) { first } else { Name::Unknown };
    memo.meanings.entry(key).or_default().insert(name.to_string(), out.clone());
    out
}

/// Where the globs of `scope`, whose table is `table`, lead.
fn globs_of(memo: &mut Memo, table: &Table, scope: &SyntaxNode, depth: usize) -> Rc<Globs> {
    let key = (scope.clone(), depth);
    if let Some(known) = memo.globs.get(&key) {
        return Rc::clone(known);
    }
    let mut out = Globs::default();
    for glob in crate::work::counted(table.globs.iter()) {
        match lookup_path(memo, &glob.names(), scope, false, depth - 1) {
            Name::Foreign(path) => {
                // Two globs that give a name make it unknown, and more say no more.
                if crate::syntax::std_items::has_items(&path) && out.std.iter().filter(|p| **p == path).count() < 2 {
                    out.std.push(path);
                }
            }
            _ => out.unknown = true,
        }
    }
    let out = Rc::new(out);
    memo.globs.insert(key, Rc::clone(&out));
    out
}

/// A name that no scope of the file has: the prelude's, which a glob may shadow, or a crate's.
fn outside(name: &str, prefix: bool, shadowed: bool) -> Name {
    match crate::syntax::std_items::prelude(name) {
        Some(_) if shadowed => Name::Unknown,
        Some(path) => Name::Foreign(path),
        // A name that starts a longer path is a crate's, and one alone is some item that the file doesn't show.
        None if prefix => Name::Foreign(vec![name.to_string()]),
        None => Name::Unknown,
    }
}

/// Does `scope` (an item with generics) have a generic parameter called `name`? `r#type` is the name `type`.
pub(crate) fn declares_parameter(scope: &SyntaxNode, name: &str) -> bool {
    let Some(item) = ast::AnyHasGenericParams::cast(scope.clone()) else { return false };
    let name = bare(name);
    item.generic_param_list().is_some_and(|list| {
        list.generic_params().any(|p| match p {
            ast::GenericParam::TypeParam(p) => p.name().is_some_and(|n| bare(n.text()) == name),
            ast::GenericParam::ConstParam(p) => p.name().is_some_and(|n| bare(n.text()) == name),
            ast::GenericParam::LifetimeParam(_) => false,
        })
    })
}

fn table_of(memo: &mut Memo, scope: &SyntaxNode) -> Rc<Table> {
    if let Some(table) = memo.tables.get(scope) {
        return Rc::clone(table);
    }
    let macros = Rc::clone(memo.macros.get_or_insert_with(|| macro_rules_of(&memo.root)));
    let table = Rc::new(build(scope, &macros));
    memo.tables.insert(scope.clone(), Rc::clone(&table));
    table
}

/// The identifiers in each `macro_rules!` of a file.
fn macro_rules_of(root: &SyntaxNode) -> Rc<HashMap<String, HashSet<String>>> {
    let mut out: HashMap<String, HashSet<String>> = HashMap::new();
    for node in nodes(root, |kind| kind == SyntaxKind::MACRO_RULES) {
        if let Some(rules) = ast::MacroRules::cast(node) {
            let Some(name) = rules.name() else { continue };
            out.entry(name.text().to_string()).or_default().extend(idents(rules.syntax()));
        }
    }
    Rc::new(out)
}

fn idents(node: &SyntaxNode) -> impl Iterator<Item = String> + use<> {
    node.descendants_with_tokens()
        .filter_map(NodeOrToken::into_token)
        .filter(|t| t.kind() == SyntaxKind::IDENT)
        .map(|t| t.text().strip_prefix("r#").unwrap_or(t.text()).to_string())
}

/// The items of a scope: the `use`s and definitions in the file's top, in a module's body or in a block.
fn build(scope: &SyntaxNode, macros: &HashMap<String, HashSet<String>>) -> Table {
    let items: Vec<ast::Item> = match scope.kind() {
        SyntaxKind::STMT_LIST => scope
            .children()
            .filter_map(|n| match ast::Stmt::cast(n.clone()) {
                Some(ast::Stmt::Item(item)) => Some(item),
                // A macro in a statement may write items.
                Some(ast::Stmt::ExprStmt(s)) => s.syntax().descendants().find_map(ast::MacroCall::cast).map(ast::Item::MacroCall),
                _ => None,
            })
            .collect(),
        _ => scope.children().filter_map(ast::Item::cast).collect(),
    };
    let mut table = Table::default();
    for item in items {
        match &item {
            ast::Item::Use(u) => {
                if let Some(tree) = u.use_tree() {
                    flatten(&tree, &Trail::new(), &mut table);
                }
            }
            ast::Item::ExternCrate(c) => {
                if let Some(of) = c.name_ref() {
                    let name = c.rename().and_then(|r| r.name()).map_or_else(|| of.text().to_string(), |n| n.text().to_string());
                    table.types.entry(name).or_default().push(Entry::Use(vec![String::new(), of.text().to_string()].into()));
                }
            }
            ast::Item::MacroCall(call) => {
                table.from_macros.extend(idents(call.syntax()));
                if let Some(rules) = call.path().and_then(|p| p.segment()).and_then(|s| s.name_ref()).and_then(|n| macros.get(n.text())) {
                    table.from_macros.extend(rules.iter().cloned());
                }
            }
            ast::Item::Struct(s) => {
                table.types.entry(named(s)).or_default().push(Entry::Here(item.syntax().clone()));
            }
            ast::Item::Enum(e) => table.types.entry(named(e)).or_default().push(Entry::Here(item.syntax().clone())),
            ast::Item::Union(e) => table.types.entry(named(e)).or_default().push(Entry::Here(item.syntax().clone())),
            ast::Item::Trait(e) => table.types.entry(named(e)).or_default().push(Entry::Here(item.syntax().clone())),
            ast::Item::TypeAlias(e) => table.types.entry(named(e)).or_default().push(Entry::Here(item.syntax().clone())),
            ast::Item::Module(e) => table.types.entry(named(e)).or_default().push(Entry::Here(item.syntax().clone())),
            ast::Item::ExternBlock(b) => {
                for item in b.extern_item_list().into_iter().flat_map(|l| l.extern_items()) {
                    match item {
                        ast::ExternItem::TypeAlias(t) => {
                            table.types.entry(named(&t)).or_default().push(Entry::Here(t.syntax().clone()));
                        }
                        ast::ExternItem::MacroCall(c) => table.from_macros.extend(idents(c.syntax())),
                        ast::ExternItem::Fn(_) | ast::ExternItem::Static(_) => {}
                    }
                }
            }
            _ => {}
        }
    }
    table
}

fn named(item: &impl HasName) -> String {
    item.name().map_or_default(|n| n.text().strip_prefix("r#").unwrap_or(n.text()).to_string())
}

/// `use a::{b as c, d::*}` as the entries `c` -> `a::b` and the glob of `a::d`.
fn flatten(tree: &ast::UseTree, above: &Trail, table: &mut Table) {
    let mut own = Vec::new();
    if let Some(p) = tree.path() {
        let Some(more) = segments(&p) else { return };
        own = more;
    }
    if let Some(list) = tree.use_tree_list() {
        let path = above.then(own);
        for inner in list.use_trees() {
            flatten(&inner, &path, table);
        }
        return;
    }
    if tree.star_token().is_some() {
        table.globs.push(above.then(own));
        return;
    }
    // `a::{self}` is `a`.
    if above.len() + own.len() > 1 && own.last().is_some_and(|s| s == "self") {
        own.pop();
    }
    let path = above.then(own);
    let name = match tree.rename() {
        Some(r) => match r.name() {
            Some(n) => n.text().to_string(),
            // `as _`: no name.
            None => return,
        },
        None => path.last().cloned().unwrap_or_default(),
    };
    if name.is_empty() || name == "_" {
        return;
    }
    let name = name.strip_prefix("r#").unwrap_or(&name).to_string();
    table.types.entry(name).or_default().push(Entry::Use(path));
}

#[cfg(test)]
mod tests {
    use super::*;
    use ra_ap_syntax::{Edition, SourceFile};

    /// What the first path after `/*here*/` in `text` is, as written (`/*here*/ Add` in a trait bound or a path).
    fn name_of(text: &str) -> Name {
        let file = SourceFile::parse(text, Edition::Edition2024).tree();
        let at = text.find("/*here*/").expect("a marker");
        let node = file.syntax().token_at_offset(u32::try_from(at + 8).expect("small").into()).right_biased().expect("a token");
        let path = node.parent_ancestors().find_map(ast::Path::cast).expect("a path");
        // The longest path that starts there.
        let path = path.syntax().ancestors().take_while(|n| n.kind() == SyntaxKind::PATH).last().and_then(ast::Path::cast).unwrap_or(path);
        resolve(&path)
    }

    fn foreign(path: &[&str]) -> Name {
        Name::Foreign(path.iter().map(ToString::to_string).collect())
    }

    #[test]
    fn a_prelude_name_and_a_crate_s_path() {
        assert_eq!(name_of("impl /*here*/PartialEq for S {}"), foreign(&["std", "cmp", "PartialEq"]));
        assert_eq!(name_of("impl /*here*/std::ops::Add for S {}"), foreign(&["std", "ops", "Add"]));
        assert_eq!(name_of("impl /*here*/::core::ops::Add for S {}"), foreign(&["core", "ops", "Add"]));
        assert_eq!(name_of("impl /*here*/serde::de::Visitor<'de> for S {}"), foreign(&["serde", "de", "Visitor"]));
    }

    #[test]
    fn an_import_leads_out_of_the_crate_or_into_it() {
        assert_eq!(name_of("use std::ops::Add;\nimpl /*here*/Add for S {}"), foreign(&["std", "ops", "Add"]));
        assert_eq!(name_of("use std::ops::{self, Sub as Minus};\nimpl /*here*/Minus for S {}"), foreign(&["std", "ops", "Sub"]));
        assert_eq!(name_of("use std::ops;\nimpl /*here*/ops::Add for S {}"), foreign(&["std", "ops", "Add"]));
        assert_eq!(name_of("use std::ops;\nuse ops::Add as A;\nimpl /*here*/A for S {}"), foreign(&["std", "ops", "Add"]));
        assert_eq!(name_of("use crate::ops::Add;\nimpl /*here*/Add for S {}"), Name::Unknown);
        assert_eq!(name_of("use super::*;\nimpl /*here*/PartialEq for S {}"), Name::Unknown);
    }

    #[test]
    fn what_the_file_defines_is_its_own() {
        assert_eq!(name_of("trait PartialEq {}\nimpl /*here*/PartialEq for S {}"), Name::Here);
        assert_eq!(name_of("mod m { trait Add {} }\nimpl /*here*/Add for S {}"), Name::Unknown);
        assert_eq!(name_of("mod m { trait Add {} impl /*here*/Add for S {} }"), Name::Here);
        assert_eq!(name_of("fn f() { struct Vec; let _: /*here*/Vec; }"), Name::Here);
        assert_eq!(name_of("impl<PartialEq> /*here*/PartialEq {}"), Name::Here);
        assert_eq!(name_of("mod m { use std::ops::Add; }\nimpl /*here*/Add for S {}"), Name::Unknown);
    }

    #[test]
    fn a_glob_of_std_gives_what_std_has() {
        assert_eq!(name_of("use std::ops::*;\nimpl /*here*/Add for S {}"), foreign(&["std", "ops", "Add"]));
        assert_eq!(name_of("use std::ops::*;\nimpl /*here*/PartialEq for S {}"), foreign(&["std", "cmp", "PartialEq"]));
        assert_eq!(name_of("use std::ops::*;\nuse super::*;\nimpl /*here*/Add for S {}"), foreign(&["std", "ops", "Add"]));
        assert_eq!(name_of("use std::ops::*;\nuse super::*;\nimpl /*here*/Mine for S {}"), Name::Unknown);
    }

    #[test]
    fn a_macro_that_writes_items_may_write_the_name() {
        assert_eq!(name_of("m!(PartialEq);\nimpl /*here*/PartialEq for S {}"), Name::Unknown);
        assert_eq!(name_of("m!(Other);\nimpl /*here*/PartialEq for S {}"), foreign(&["std", "cmp", "PartialEq"]));
        assert_eq!(name_of("macro_rules! m { () => { trait PartialEq {} } }\nm!();\nimpl /*here*/PartialEq for S {}"), Name::Unknown);
    }

    #[test]
    fn imports_that_lead_back_to_themselves_end() {
        assert_eq!(name_of("use a::b as c;\nuse c::d as a;\nimpl /*here*/a for S {}"), Name::Unknown);
        assert_eq!(name_of("use a as b;\nuse b as a;\nimpl /*here*/a for S {}"), Name::Unknown);
    }
}
