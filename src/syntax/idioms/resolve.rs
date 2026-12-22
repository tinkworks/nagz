//! What a path in an expression names in std, as far as the file's own `use`s and items say.
//!
//! clippy asks the compiler for the item a path resolves to. This has the names in scope: those the blocks and the
//! module around a path declare or import. A name that is imported from std and declared nowhere else resolves; one
//! that anything else could give (a glob, a macro, a `mod` of the same name) doesn't, and the lint is left silent.

use super::super::{Place, bare};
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
    types: HashMap<String, Option<Vec<String>>>,
    values: HashMap<String, Option<Vec<String>>>,
    /// The std paths that globs import from, and whether there is a glob from anywhere else.
    globs: Vec<Vec<String>>,
    other_glob: bool,
    /// There is a `use super::*`: the names of the parent module, which `std_path` reads where the parent is in the file.
    super_glob: bool,
    /// What the globs of a module or an `enum` in this file (`use self::a::*`) name: the items of the module, or the `enum`.
    held: Vec<SyntaxNode>,
    /// A macro is called in the place of an item, which may give any name.
    has_macro: bool,
}

impl Bindings {
    fn of(scope: &SyntaxNode) -> Bindings {
        let mut out = Bindings::default();
        // The paths after `self::` of the globs of what may be in this file.
        let mut own_globs = Vec::new();
        for item in crate::work::counted(scope.children()) {
            match item.kind() {
                SyntaxKind::USE => {
                    if let Some(tree) = ast::Use::cast(item).and_then(|u| u.use_tree()) {
                        out.imports(&tree, &[], &mut own_globs);
                    }
                }
                SyntaxKind::MODULE | SyntaxKind::ENUM | SyntaxKind::UNION | SyntaxKind::TRAIT | SyntaxKind::TYPE_ALIAS => {
                    out.declare(&item, true, false);
                }
                SyntaxKind::STRUCT => out.declare(&item, true, true),
                SyntaxKind::MACRO_CALL => out.has_macro = true,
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
        if !own_globs.is_empty() {
            // `self` is the module, also in a block of it.
            let module = scope.ancestors().find(|n| matches!(n.kind(), SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE));
            let named: Option<HashSet<SyntaxNode>> = own_globs.iter().map(|path| held(module.as_ref()?, path)).collect();
            out.other_glob |= named.is_none();
            out.held = named.into_iter().flatten().collect();
        }
        out
    }

    fn declare(&mut self, item: &SyntaxNode, types: bool, values: bool) {
        if let Some(name) = ast::AnyHasName::cast(item.clone()).and_then(|n| n.name()) {
            self.put(bare(name.text()), types, values, None);
        }
    }

    fn put(&mut self, name: &str, types: bool, values: bool, path: Option<Vec<String>>) {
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

    /// The names that `tree` imports, under `prefix`. A glob of something in this scope goes to `own_globs`.
    fn imports(&mut self, tree: &ast::UseTree, prefix: &[String], own_globs: &mut Vec<Vec<String>>) {
        let mut path = prefix.to_vec();
        if let Some(own) = tree.path() {
            // `use ::std::io` and `use std::io` are the same here: `std` is a crate and not a name in scope.
            let mut segments = Vec::new();
            for segment in std::iter::successors(Some(own), ast::Path::qualifier).collect::<Vec<_>>().into_iter().rev() {
                let text = segment.segment().map_or_default(|s| s.syntax().text().to_string());
                segments.push(text.replace(char::is_whitespace, ""));
            }
            path.extend(segments);
        }
        if let Some(list) = tree.use_tree_list() {
            for inner in list.use_trees() {
                self.imports(&inner, &path, own_globs);
            }
            return;
        }
        if tree.star_token().is_some() {
            match canonical(&path) {
                Some(std) => self.globs.push(std),
                None if path == ["super"] => self.super_glob = true,
                None if path.len() > 1 && path[0] == "self" => own_globs.push(path[1..].iter().map(|n| bare(n).to_string()).collect()),
                None => self.other_glob = true,
            }
            return;
        }
        let rename = tree.rename().map(|r| r.name().map_or_else(|| "_".to_string(), |n| bare(n.text()).to_string()));
        if path.last().is_some_and(|l| l == "self") {
            path.pop();
        }
        let Some(last) = path.last().cloned() else { return };
        let name = rename.unwrap_or(last);
        if name == "_" {
            return;
        }
        // A path that starts in another crate is kept as written, for the lints that ask for one.
        self.put(bare(&name), true, true, Some(canonical(&path).unwrap_or(path)));
    }
}

/// What `path`, from the scope `scope`, leads to through modules with their items here: the items of a module, or an `enum`.
/// `None` for anything else, and for one of two things of one name.
fn held(scope: &SyntaxNode, path: &[String]) -> Option<SyntaxNode> {
    let mut at = scope.clone();
    for (i, name) in path.iter().enumerate() {
        let mut named = crate::work::counted(at.children()).filter(|n| {
            matches!(n.kind(), SyntaxKind::MODULE | SyntaxKind::ENUM)
                && ast::AnyHasName::cast(n.clone()).and_then(|n| n.name()).is_some_and(|n| bare(n.text()) == name)
        });
        let (one, None) = (named.next()?, named.next()) else { return None };
        at = match one.kind() {
            SyntaxKind::ENUM if i + 1 == path.len() => one,
            _ => ast::Module::cast(one)?.item_list()?.syntax().clone(),
        };
    }
    Some(at)
}

/// How many globs in each other are followed.
const DEEPEST: usize = 8;

/// May a glob of `held` (see [`Bindings`]) give the name `name`? Yes when what it has isn't all known.
fn may_give(held: &SyntaxNode, name: &str, of_file: bool, depth: usize) -> bool {
    if let Some(e) = ast::Enum::cast(held.clone()) {
        let mut variants = e.variant_list().into_iter().flat_map(|l| l.variants());
        return variants.any(|v| v.name().is_none_or(|n| bare(n.text()) == name));
    }
    let of = bindings(held, of_file);
    depth == 0
        || of.other_glob
        || of.super_glob
        || !of.globs.is_empty()
        || of.has_macro
        || of.types.contains_key(name)
        || of.values.contains_key(name)
        || of.held.iter().any(|h| may_give(h, name, of_file, depth - 1))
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
    locals: HashMap<SyntaxNode, Rc<HashSet<String>>>,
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

/// What `scope`, a block or a module, binds. A scope of the file's own tree is read once.
fn bindings(scope: &SyntaxNode, of_file: bool) -> Rc<Bindings> {
    if !of_file {
        return Rc::new(Bindings::of(scope));
    }
    cached(scope, |cache| Rc::clone(cache.scopes.entry(scope.clone()).or_insert_with(|| Rc::new(Bindings::of(scope)))))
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

/// Does a `let`, a parameter or a pattern in the function around `node` bind `name`? The function is the outermost one
/// in the file's tree.
fn bound_in_function(node: &SyntaxNode, outside: Option<&Place<'_>>, name: &str) -> bool {
    let mut at = node.clone();
    let mut place = outside;
    while let Some(p) = place {
        at = p.call.clone();
        place = p.outside;
    }
    let Some(function) = at.ancestors().filter(|n| n.kind() == SyntaxKind::FN).last() else { return false };
    let names = cached(&function, |cache| {
        Rc::clone(cache.locals.entry(function.clone()).or_insert_with(|| {
            let patterns = crate::work::counted(function.descendants()).filter_map(ast::IdentPat::cast);
            Rc::new(patterns.filter_map(|p| p.name().map(|n| bare(n.text()).to_string())).collect())
        }))
    });
    names.contains(name)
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
                let mut out = binding.clone()?;
                out.extend(names[1..].iter().cloned());
                return Some(out);
            }
            if rooted {
                continue;
            }
            if found.other_glob || found.held.iter().any(|h| may_give(h, first, of_file, DEEPEST)) {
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
        "Drop" => "ops",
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
