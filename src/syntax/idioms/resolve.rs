//! What a path in an expression names in std, as far as the file's own `use`s and items say.
//!
//! clippy asks the compiler for the item a path resolves to. This has the names in scope: those the blocks and the
//! module around a path declare or import. A name that is imported from std and declared nowhere else resolves; one
//! that anything else could give (a glob, a macro, a `mod` of the same name) doesn't, and the lint is left silent.

use super::super::{Place, bare};
use crate::syntax::walk::nodes;
use crate::trail::Trail;
use ra_ap_syntax::ast::{self, AstNode, HasGenericParams, HasName};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// Where a single name is looked up: a path of one segment names a value when it is called, a type when it is
/// followed by `::`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::syntax) enum Ns {
    Type,
    Value,
}

/// What names a scope gives, by namespace: the std path it imports, or `None` for anything else.
#[derive(Default)]
struct Bindings {
    types: HashMap<String, Option<Trail>>,
    values: HashMap<String, Option<Trail>>,
    /// The std paths that globs import from, and whether there is a glob from anywhere else.
    globs: Vec<Trail>,
    other_glob: bool,
    /// There is a `use super::*`: the names of the parent module, which `std_path` reads where the parent is in the file.
    super_glob: bool,
}

impl Bindings {
    fn of(scope: &SyntaxNode) -> Bindings {
        let mut out = Bindings::default();
        for item in crate::work::counted(scope.children()) {
            match item.kind() {
                SyntaxKind::USE => {
                    if let Some(tree) = ast::Use::cast(item).and_then(|u| u.use_tree()) {
                        out.imports(&tree, (&Trail::new(), false));
                    }
                }
                SyntaxKind::MODULE | SyntaxKind::ENUM | SyntaxKind::UNION | SyntaxKind::TRAIT | SyntaxKind::TYPE_ALIAS => {
                    out.declare(&item, true, false);
                }
                SyntaxKind::STRUCT => out.declare(&item, true, true),
                SyntaxKind::FN | SyntaxKind::CONST | SyntaxKind::STATIC => out.declare(&item, false, true),
                SyntaxKind::EXTERN_CRATE => {
                    let name = ast::ExternCrate::cast(item).and_then(|c| c.rename().and_then(|r| r.name()).map(|n| n.text().to_string()));
                    // `extern crate x;` binds the name of the crate itself, which this doesn't read.
                    if let Some(name) = name {
                        out.put(&name, true, true, None);
                    }
                }
                _ => {}
            }
        }
        out
    }

    fn declare(&mut self, item: &SyntaxNode, types: bool, values: bool) {
        if let Some(name) = ast::AnyHasName::cast(item.clone()).and_then(|n| n.name()) {
            self.put(bare(name.text()), types, values, None);
        }
    }

    fn put(&mut self, name: &str, types: bool, values: bool, path: Option<Trail>) {
        for (on, map) in [(types, &mut self.types), (values, &mut self.values)] {
            if on {
                // Two things of one name: whichever it is, it isn't known.
                let new = match map.get(name) {
                    Some(old) if *old != path => None,
                    _ => path.clone(),
                };
                map.insert(name.to_string(), new);
            }
        }
    }

    /// The names that `tree` imports, under `prefix`, in which `core` is `std`: `from_core` says that it is written so.
    fn imports(&mut self, tree: &ast::UseTree, (prefix, mut from_core): (&Trail, bool)) {
        let mut own_path = Vec::new();
        if let Some(own) = tree.path() {
            // `use ::std::io` and `use std::io` are the same here: `std` is a crate and not a name in scope.
            let mut segments = Vec::new();
            for segment in std::iter::successors(Some(own), ast::Path::qualifier).collect::<Vec<_>>().into_iter().rev() {
                let text = segment.segment().map_or_default(|s| s.syntax().text().to_string());
                segments.push(text.replace(char::is_whitespace, ""));
            }
            if prefix.is_empty() && segments.first().is_some_and(|first| first == "core") {
                segments[0] = "std".to_string();
                from_core = true;
            }
            own_path = segments;
        }
        if let Some(list) = tree.use_tree_list() {
            let path = prefix.then(own_path);
            for inner in list.use_trees() {
                self.imports(&inner, (&path, from_core));
            }
            return;
        }
        if tree.star_token().is_some() {
            let path = prefix.then(own_path);
            match path.first().map(String::as_str) {
                Some("std" | "alloc") => self.globs.push(path),
                Some("super") if path.len() == 1 => self.super_glob = true,
                _ => self.other_glob = true,
            }
            return;
        }
        let rename = tree.rename().map(|r| r.name().map_or_else(|| "_".to_string(), |n| bare(n.text()).to_string()));
        let path = prefix.then(own_path);
        let path = if path.last().is_some_and(|l| l == "self") { path.up_to(path.len() - 1) } else { path };
        let last = if from_core && path.len() == 1 { Some("core") } else { path.last().map(String::as_str) };
        let Some(last) = last.map(ToString::to_string) else { return };
        let name = rename.unwrap_or(last);
        if name == "_" {
            return;
        }
        // A path that starts in another crate is kept as written, for the lints that ask for one.
        self.put(bare(&name), true, true, Some(path));
    }
}

/// `path` with `core` as `std`, when it starts in a crate of std's.
fn canonical(path: &[String]) -> Option<Vec<String>> {
    let first = path.first()?;
    if !matches!(first.as_str(), "std" | "core" | "alloc") {
        return None;
    }
    let mut out = path.to_vec();
    if first == "core" {
        out[0] = "std".to_string();
    }
    Some(out)
}

/// What is known of the tree of the file being linted, which is the one tree that is asked about again and again: the
/// bindings of its scopes and the names that each function binds, each read once however many paths ask.
#[derive(Default)]
struct Cache {
    root: Option<SyntaxNode>,
    scopes: HashMap<SyntaxNode, Rc<Bindings>>,
    /// By the function, or by the one that a macro's arguments were put in.
    locals: HashMap<SyntaxNode, HashSet<String>>,
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::new(Cache::default());
}

/// Run `ask` on the cache, emptied when `node` is in another tree than the last one asked about.
fn cached<T>(node: &SyntaxNode, ask: impl FnOnce(&mut Cache) -> T) -> T {
    CACHE.with_borrow_mut(|cache| {
        let top = node.ancestors().last();
        if cache.root != top {
            *cache = Cache { root: top, ..Cache::default() };
        }
        ask(cache)
    })
}

/// What `scope`, a block or a module, binds, read once. One in a macro's arguments isn't in the file's own tree: it is kept as
/// long as what is known of that.
fn bindings(scope: &SyntaxNode, of_file: bool) -> Rc<Bindings> {
    let ask = |cache: &mut Cache| Rc::clone(cache.scopes.entry(scope.clone()).or_insert_with(|| Rc::new(Bindings::of(scope))));
    if of_file { cached(scope, ask) } else { CACHE.with_borrow_mut(ask) }
}

/// The scopes that a name written at `node` is looked up in, innermost first, and whether each is in the file's own tree:
/// the blocks around it and the module that holds them. In a macro's arguments, which are parsed apart, those around the
/// call go on from those in the arguments.
pub(in crate::syntax) fn scopes(node: &SyntaxNode, outside: Option<&Place<'_>>) -> Vec<(SyntaxNode, bool)> {
    let mut out = Vec::new();
    let (mut at, mut place) = (node.clone(), outside);
    loop {
        for n in at.ancestors() {
            match n.kind() {
                SyntaxKind::STMT_LIST => out.push((n, place.is_none())),
                SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE if place.is_none() => {
                    out.push((n, true));
                    return out;
                }
                _ => {}
            }
        }
        let Some(p) = place else { return out };
        at = p.call.clone();
        place = p.outside;
    }
}

/// Does a scope around `node` give `name`, which a path starts in, another meaning than the crate of that name?
pub(in crate::syntax) fn hides_a_crate(node: &SyntaxNode, outside: Option<&Place<'_>>, name: &str) -> bool {
    scopes(node, outside).iter().any(|(scope, of_file)| {
        let found = bindings(scope, *of_file);
        found
            .types
            .get(name)
            .is_some_and(|path| path.as_ref().is_none_or(|path| path.len() != 1 || path.first().is_none_or(|one| one != name)))
    })
}

/// Does a scope around `node`, out to `home`, give a value named `name`, or may a glob there? `home` itself isn't asked.
pub(in crate::syntax) fn hides_a_value(node: &SyntaxNode, home: &SyntaxNode, name: &str) -> bool {
    let inner = scopes(node, None).into_iter().take_while(|(scope, _)| scope != home);
    inner.into_iter().any(|(scope, of_file)| {
        let found = bindings(&scope, of_file);
        found.values.contains_key(name) || found.other_glob || found.super_glob || !found.globs.is_empty()
    })
}

/// Does a `let`, a parameter or a pattern in the function around `node` bind `name`? The function is the outermost one
/// in the file's tree, and in a macro's arguments those of each call around `node` count too.
pub(in crate::syntax) fn bound_in_function(node: &SyntaxNode, outside: Option<&Place<'_>>, name: &str) -> bool {
    let mut functions = Vec::new();
    let (mut at, mut place) = (node, outside);
    loop {
        functions.extend(at.ancestors().filter(|n| n.kind() == SyntaxKind::FN).last());
        let Some(p) = place else { break };
        (at, place) = (p.call, p.outside);
    }
    // `at` is in the file's own tree now.
    cached(at, |cache| {
        functions.into_iter().any(|function| {
            let names = cache.locals.entry(function).or_insert_with_key(|function| {
                let patterns = nodes(function, ast::IdentPat::can_cast).filter_map(ast::IdentPat::cast);
                patterns.filter_map(|p| p.name().map(|n| bare(n.text()).to_string())).collect()
            });
            names.contains(name)
        })
    })
}

/// The std path that `path`, written at `node` (in the arguments of the macro call `outside`, if it is), names: `core`
/// as `std`. `single` says what a path of one segment names. A name that a glob of std's may give is taken for the path
/// `wanted` accepts, which the code, compiling, has no other glob give.
pub(in crate::syntax) fn std_path(
    path: &ast::Path,
    single: Ns,
    node: &SyntaxNode,
    outside: Option<&Place<'_>>,
    wanted: &dyn Fn(&[String]) -> bool,
) -> Option<Vec<String>> {
    resolve(path, single, node, outside, wanted, &Mode::default())
}

/// [`std_path`] for a type, where `Option` alone is the prelude's when nothing in scope gives the name.
pub(crate) fn std_type(
    path: &ast::Path,
    node: &SyntaxNode,
    outside: Option<&Place<'_>>,
    wanted: &dyn Fn(&[String]) -> bool,
) -> Option<Vec<String>> {
    resolve(path, Ns::Type, node, outside, wanted, &Mode { prelude: true, crates: &[] })
}

/// What else a path may name: the prelude's names, and the crates (other than std's) that the caller looks for.
#[derive(Default)]
pub(in crate::syntax) struct Mode<'a> {
    pub(in crate::syntax) prelude: bool,
    pub(in crate::syntax) crates: &'a [String],
}

/// [`std_path`], and what `mode` adds: a name of the prelude is its std path, and a path that starts in one of the
/// `crates` (no scope declares that name) is itself.
pub(in crate::syntax) fn resolve(
    path: &ast::Path,
    single: Ns,
    node: &SyntaxNode,
    outside: Option<&Place<'_>>,
    wanted: &dyn Fn(&[String]) -> bool,
    mode: &Mode<'_>,
) -> Option<Vec<String>> {
    let mut segments = Vec::new();
    for part in std::iter::successors(Some(path.clone()), ast::Path::qualifier).collect::<Vec<_>>().into_iter().rev() {
        let segment = part.segment()?;
        if segment.type_anchor().is_some() {
            return None;
        }
        segments.push((bare(segment.name_ref()?.text()).to_string(), segment.coloncolon_token().is_some()));
    }
    let global = segments.first()?.1;
    let names: Vec<String> = segments.into_iter().map(|(n, _)| n).collect();
    let first = names.first()?;
    if matches!(first.as_str(), "crate" | "self" | "super" | "Self") {
        return None;
    }
    let ns = if names.len() == 1 { single } else { Ns::Type };
    // A path of several segments that starts in a crate of std's names it unless a scope declares that first name: a glob
    // can't hide it, as no glob of the code that compiles gives a name `std`.
    let rooted = names.len() > 1 && (canonical(&names).is_some() || mode.crates.contains(first));
    if !global {
        let mut queue = scopes(node, outside);
        queue.reverse();
        while let Some((scope, of_file)) = queue.pop() {
            let found = bindings(&scope, of_file);
            let map = if ns == Ns::Type { &found.types } else { &found.values };
            if let Some(binding) = map.get(first) {
                if names.len() == 1 && bound_in_function(node, outside, first) {
                    return None;
                }
                let mut out: Vec<String> = binding.as_ref()?.iter().cloned().collect();
                out.extend(names[1..].iter().cloned());
                return Some(out);
            }
            if rooted {
                continue;
            }
            if found.other_glob {
                return None;
            }
            if found.super_glob && found.globs.is_empty() && of_file {
                // The parent module's names, up to its own globs.
                let module = scope.parent().filter(|m| m.kind() == SyntaxKind::MODULE);
                let parent = module
                    .and_then(|m| m.ancestors().skip(1).find(|n| matches!(n.kind(), SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE)));
                queue.push((parent?, true));
                continue;
            }
            if found.super_glob {
                return None;
            }
            if !found.globs.is_empty() {
                let through = found.globs.iter().map(|g| g.iter().chain(&names).cloned().collect::<Vec<_>>());
                return through.into_iter().find(|p| wanted(p));
            }
        }
        if names.len() == 1 && bound_in_function(node, outside, first) {
            return None;
        }
    }
    canonical(&names)
        .or_else(|| if mode.prelude { prelude(&names) } else { None })
        .or_else(|| (names.len() > 1 && mode.crates.contains(first)).then(|| names.clone()))
}

/// The std path of a name that the prelude gives, or the primitive type's name.
fn prelude(names: &[String]) -> Option<Vec<String>> {
    let module = match names.first()?.as_str() {
        "Box" => "boxed",
        "Vec" => "vec",
        "String" | "ToString" => "string",
        "Option" | "Some" | "None" => "option",
        "Result" | "Ok" | "Err" => "result",
        "Clone" => "clone",
        "Default" => "default",
        "ToOwned" => "borrow",
        "Into" | "From" | "TryFrom" | "TryInto" | "AsRef" | "AsMut" => "convert",
        "Iterator" | "IntoIterator" | "Extend" | "FromIterator" | "DoubleEndedIterator" | "ExactSizeIterator" => "iter",
        "PartialEq" | "Eq" | "PartialOrd" | "Ord" => "cmp",
        "Copy" | "Send" | "Sized" | "Sync" | "Unpin" => "marker",
        "Drop" | "Fn" | "FnMut" | "FnOnce" => "ops",
        "drop" => "mem",
        "bool" | "char" | "str" | "u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "i8" | "i16" | "i32" | "i64" | "i128" | "isize"
        | "f32" | "f64" => return Some(names.to_vec()),
        _ => return None,
    };
    let first = names[0].as_str();
    // A variant is in its enum.
    let parent = match first {
        "Some" | "None" => Some("Option"),
        "Ok" | "Err" => Some("Result"),
        _ => None,
    };
    let mut out = vec!["std".to_string(), module.to_string()];
    out.extend(parent.map(str::to_string));
    out.extend(names.iter().cloned());
    Some(out)
}

/// Does `path`, a type written at `node`, name an item of std's that `wanted` accepts? What [`std_path`] resolves is one;
/// so is a name of one segment that std's prelude gives (`prelude` says which) when no scope around `node` declares or
/// imports it, nor can a glob that isn't std's, or a type parameter, give it.
pub(in crate::syntax) fn names_std_type(
    path: &ast::Path,
    node: &SyntaxNode,
    outside: Option<&Place<'_>>,
    wanted: &dyn Fn(&[String]) -> bool,
    prelude: Option<&str>,
) -> bool {
    if std_path(path, Ns::Type, node, outside, wanted).is_some_and(|p| wanted(&p)) {
        return true;
    }
    let Some(name) = prelude else { return false };
    let Some(segment) = path.segment() else { return false };
    let is_the_name = path.qualifier().is_none()
        && segment.coloncolon_token().is_none()
        && segment.type_anchor().is_none()
        && segment.name_ref().is_some_and(|n| bare(n.text()) == name);
    is_the_name && !is_shadowed(name, node, outside)
}

/// Could something other than std's prelude give `name`, as a type, at `node`?
fn is_shadowed(name: &str, node: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    let has_name = |list: ast::GenericParamList| {
        list.generic_params().any(|p| match p {
            ast::GenericParam::TypeParam(p) => p.name().is_some_and(|n| bare(n.text()) == name),
            ast::GenericParam::ConstParam(p) => p.name().is_some_and(|n| bare(n.text()) == name),
            ast::GenericParam::LifetimeParam(_) => false,
        })
    };
    let generics = node.ancestors().filter_map(ast::AnyHasGenericParams::cast).filter_map(|g| g.generic_param_list());
    if generics.into_iter().any(has_name) {
        return true;
    }
    // A `use super::*` gives what the module's parent has, when that is in the file.
    let mut todo = scopes(node, outside);
    while let Some((scope, of_file)) = todo.pop() {
        let found = bindings(&scope, of_file);
        if found.types.contains_key(name) || found.other_glob {
            return true;
        }
        if found.super_glob {
            let module = scope.parent().filter(|m| m.kind() == SyntaxKind::MODULE);
            let parent = module
                .filter(|_| of_file)
                .and_then(|m| m.ancestors().skip(1).find(|n| matches!(n.kind(), SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE)));
            match parent {
                Some(parent) => todo.push((parent, true)),
                None => return true,
            }
        }
    }
    false
}
