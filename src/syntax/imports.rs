//! `wildcard_imports`, `enum_glob_use` and `macro_use_imports`.
//!
//! clippy's `wildcard_imports` and `enum_glob_use` are one pass over the `use` items: a glob is `enum_glob_use` when
//! its path is an enum and `wildcard_imports` when it is anything else, unless an exception holds. That needs to know
//! what the path names, which is a lookup in the file and in a table of std's modules and enums ([`Cur`]). A path
//! whose target is in another file or another crate is not known, and says nothing.
//!
//! What a scope declares and uses, and what a glob of a module gives, is worked out once for each file ([`Memo`]): many
//! globs can ask for the same.

use super::{Place, Sink, any_token, bare};
use crate::trail::Trail;
use crate::work;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasName, HasVisibility};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, WalkEvent};
use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::rc::Rc;

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::USE)
}

/// Run the lints of this file on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, _outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(item) = ast::Use::cast(node.clone()) else { return };
    let options = &config.imports;
    if !options.warn_on_all && !is_private(&item) {
        return;
    }
    let Some(top) = item.use_tree() else { return };
    let globs = globs(&top);
    let Some(scope) = node.parent().filter(|_| !globs.is_empty() && !is_for_tests(node)) else { return };
    let memo = &memo_of(node, config.edition >= 2018);
    // The names that the item itself looks up, which don't use its globs.
    let own = OnceCell::new();
    for tree in globs {
        let (path, global) = full_path(&tree);
        if path.is_empty() || (!options.warn_on_all && is_exempt(&path, &options.allowed)) {
            continue;
        }
        let cur = resolve(&path, global, node, memo, DEEPEST);
        // clippy is silent on a glob that nothing uses: only one whose names are known, and one of them used, is a finding.
        if !is_used(&cur, &scope, node, &own, memo) {
            continue;
        }
        // A glob that gives `_` (a trait imported `as _`), used by a method call, is used as `_`: clippy says nothing of it.
        if gives_an_underscore(&cur, node, memo, DEEPEST) && calls_a_method(&scope, memo) {
            continue;
        }
        let (lint, message) = match classify(&cur) {
            Known::Enum => (Lint::EnumGlobUse, "usage of wildcard import for enum variants"),
            Known::Module if imports_as_an_underscore(&cur, &scope, node, memo) => continue,
            Known::Module => (Lint::WildcardImports, "usage of wildcard import"),
            Known::No => continue,
        };
        // Where the path starts: for `use a::{*, b}` the star.
        sink(lint, node, tree.syntax().text_range().start(), message.into());
    }
}

/// Is `node` under a `#[cfg(test)]`? clippy skips the one build that has it, so what the glob gives needn't be looked for.
fn is_for_tests(node: &SyntaxNode) -> bool {
    node.ancestors().any(|n| crate::source::own_attrs(&n).any(|a| crate::source::predicate(&a) == Some("test")))
}

/// Every `*` of a tree.
fn globs(top: &ast::UseTree) -> Vec<ast::UseTree> {
    top.syntax().descendants().filter_map(ast::UseTree::cast).filter(|t| t.star_token().is_some()).collect()
}

/// A `use` whose visibility is the module it is in, which is what clippy looks at: no `pub`, or `pub(self)`. A
/// `pub(crate)` is too in the crate's root, which the file can't tell.
fn is_private(item: &ast::Use) -> bool {
    item.visibility().is_none_or(|v| {
        let text: String = v.syntax().text().to_string().split_whitespace().collect();
        matches!(text.as_str(), "pub(self)" | "pub(inself)")
    })
}

/// The names of the path that a glob is of, the ones of the `use` trees around it first, and whether it starts with `::`.
fn full_path(tree: &ast::UseTree) -> (Vec<String>, bool) {
    let mut chain: Vec<ast::UseTree> = tree.syntax().ancestors().filter_map(ast::UseTree::cast).collect();
    chain.reverse();
    let global = chain.first().is_some_and(is_global);
    let names = chain.iter().filter_map(ast::UseTree::path).flat_map(|p| names(&p)).collect();
    (names, global)
}

/// Does the `use` tree start with `::`?
fn is_global(tree: &ast::UseTree) -> bool {
    match tree.path() {
        None => tree.coloncolon_token().is_some(),
        Some(path) => path.segments().next().is_some_and(|s| s.syntax().text().to_string().trim_start().starts_with(':')),
    }
}

fn names(path: &ast::Path) -> Vec<String> {
    path.segments().map(|s| bare(s.syntax().text().to_string().trim_start_matches([':', ' ']).trim()).to_string()).collect()
}

/// clippy's exceptions: a prelude, one of the names in `allowed-wildcard-imports`.
fn is_exempt(path: &[String], allowed: &HashSet<String>) -> bool {
    path.iter().any(|s| s.contains("prelude") || allowed.contains(s))
}

/// What is known where a path has got to.
#[derive(Clone)]
enum Cur {
    /// A module of this file, with its items: a file, or the body of a `mod`.
    Scope(SyntaxNode),
    /// A module whose items aren't known: another file's.
    Opaque,
    /// A path from the crate's root, which the file can't tell to be its own.
    Crate(Vec<String>),
    /// A path in `std` or `core`, below the crate.
    Std(String),
    /// An enum, which is a node of this file.
    Enum(SyntaxNode),
    Unknown,
}

enum Known {
    Module,
    Enum,
    No,
}

/// How many `use`s may be followed.
const DEEPEST: u8 = 8;

/// What was worked out for one tree. An answer that depends on how many `use`s may still be followed is kept by that number,
/// and one that depends on whether the asking `use` is in the module, which then sees what isn't `pub`, by that.
struct Memo {
    /// Edition 2018 or later: a path may start with a name in scope.
    modern: bool,
    /// What the items of a scope call each name in the namespace of types: None for a name of more than one thing.
    defs: Kept<SyntaxNode, Rc<HashMap<String, Option<Def>>>>,
    /// Where the import that is a leaf of a `use` leads.
    imports: Kept<(SyntaxNode, u8), Cur>,
    /// [`provided`], of a module.
    provided: Kept<Glob, Option<Names>>,
    /// [`gives_an_underscore`], of a module.
    underscore: Kept<Glob, bool>,
    /// The scopes that a glob was looked for in.
    asked: RefCell<HashSet<SyntaxNode>>,
    /// The names that a scope looks up and doesn't declare, each with how often.
    wanted: Kept<SyntaxNode, Rc<HashMap<String, usize>>>,
    /// Those of a scope's names that a glob there of the second node gives.
    given: Kept<(SyntaxNode, SyntaxNode), Rc<Vec<String>>>,
    /// [`calls_a_method`].
    methods: Kept<SyntaxNode, bool>,
    /// [`underscored`].
    underscored: Kept<SyntaxNode, Names>,
}

/// The names that a glob gives.
type Names = Rc<HashSet<String>>;

/// A glob of a module, by its body, whether the `use` is inside it, and how many `use`s may be followed.
type Glob = (SyntaxNode, bool, u8);

/// Answers by what was asked.
struct Kept<K, V>(RefCell<HashMap<K, V>>);

impl<K, V> Default for Kept<K, V> {
    fn default() -> Kept<K, V> {
        Kept(RefCell::default())
    }
}

impl<K: Hash + Eq, V: Clone> Kept<K, V> {
    /// The answer to `key`, which `find` works out the first time. `find` may ask for others.
    fn get(&self, key: K, find: impl FnOnce() -> V) -> V {
        if let Some(known) = self.0.borrow().get(&key) {
            return known.clone();
        }
        let new = find();
        self.0.borrow_mut().insert(key, new.clone());
        new
    }
}

/// The memos of one file, by the root of the tree: the file's own, and that of each macro call's arguments.
#[derive(Default)]
struct Memos {
    /// Which file they are of ([`super::scan::file_number`]).
    file: u64,
    of: HashMap<SyntaxNode, Rc<Memo>>,
}

/// The memo of the tree that `node` is in.
fn memo_of(node: &SyntaxNode, modern: bool) -> Rc<Memo> {
    thread_local! {
        static MEMOS: RefCell<Memos> = RefCell::default();
    }
    let root = node.ancestors().last().unwrap_or_else(|| node.clone());
    MEMOS.with_borrow_mut(|memos| {
        let file = super::scan::file_number();
        if memos.file != file {
            *memos = Memos { file, of: HashMap::new() };
        }
        let new = || Memo {
            modern,
            defs: Kept::default(),
            imports: Kept::default(),
            provided: Kept::default(),
            underscore: Kept::default(),
            asked: RefCell::default(),
            wanted: Kept::default(),
            given: Kept::default(),
            methods: Kept::default(),
            underscored: Kept::default(),
        };
        Rc::clone(memos.of.entry(root).or_insert_with(|| Rc::new(new())))
    })
}

/// What a name is in a module.
#[derive(Clone)]
enum Def {
    Module(Option<SyntaxNode>),
    Enum(SyntaxNode),
    Import(Rc<Import>),
    Other,
}

/// A name that a `use` gives.
struct Import {
    /// Its leaf of the `use`'s tree.
    leaf: SyntaxNode,
    path: Trail,
    global: bool,
}

fn classify(cur: &Cur) -> Known {
    match cur {
        Cur::Scope(_) | Cur::Opaque => Known::Module,
        Cur::Enum(_) => Known::Enum,
        Cur::Std(path) if STD_ENUMS.contains(&path.as_str()) => Known::Enum,
        Cur::Std(path) if STD_MODULES.contains(&path.as_str()) => Known::Module,
        Cur::Crate(path) if path.is_empty() => Known::Module,
        Cur::Crate(_) | Cur::Std(_) | Cur::Unknown => Known::No,
    }
}

fn is_module(node: &SyntaxNode) -> bool {
    matches!(node.kind(), SyntaxKind::SOURCE_FILE | SyntaxKind::ITEM_LIST)
}

fn is_container(node: &SyntaxNode) -> bool {
    is_module(node) || node.kind() == SyntaxKind::STMT_LIST
}

/// The module that `node` is in.
fn module_of(node: &SyntaxNode) -> Option<SyntaxNode> {
    node.ancestors().find(is_module)
}

/// The module above `module`: not known when it is another file's.
fn parent_of(module: &SyntaxNode) -> Cur {
    if module.kind() != SyntaxKind::ITEM_LIST {
        return Cur::Opaque;
    }
    module.parent().and_then(|m| module_of(&m)).map_or(Cur::Unknown, Cur::Scope)
}

/// Where `path` goes, from a `use` or other node `at` in a file, when `depth` `use`s may be followed.
fn resolve<S: AsRef<str>>(path: &[S], global: bool, at: &SyntaxNode, memo: &Memo, depth: u8) -> Cur {
    let Some((first, rest)) = path.split_first() else { return Cur::Unknown };
    if depth == 0 {
        return Cur::Unknown;
    }
    let start = match first.as_ref() {
        "crate" => Cur::Crate(Vec::new()),
        "self" => module_of(at).map_or(Cur::Unknown, Cur::Scope),
        "super" => module_of(at).map_or(Cur::Unknown, |m| parent_of(&m)),
        name if global || !memo.modern => std_root(name),
        name => {
            let mut found = None;
            for scope in at.ancestors().filter(is_container) {
                found = look(&scope, name, memo, depth);
                if found.is_some() || is_module(&scope) {
                    break;
                }
            }
            found.unwrap_or_else(|| std_root(name))
        }
    };
    rest.iter().fold(start, |cur, segment| advance(cur, segment.as_ref(), memo, depth))
}

fn std_root(name: &str) -> Cur {
    if matches!(name, "std" | "core") { Cur::Std(String::new()) } else { Cur::Unknown }
}

/// `cur::segment`.
fn advance(cur: Cur, segment: &str, memo: &Memo, depth: u8) -> Cur {
    match cur {
        Cur::Scope(module) if segment == "super" => parent_of(&module),
        Cur::Scope(module) => look(&module, segment, memo, depth).unwrap_or(Cur::Unknown),
        Cur::Opaque if segment == "super" => Cur::Opaque,
        Cur::Crate(mut path) if segment != "super" => {
            path.push(segment.to_string());
            Cur::Crate(path)
        }
        Cur::Std(path) if path.is_empty() => Cur::Std(segment.to_string()),
        Cur::Std(path) => Cur::Std(format!("{path}::{segment}")),
        Cur::Opaque | Cur::Crate(_) | Cur::Enum(_) | Cur::Unknown => Cur::Unknown,
    }
}

/// The module of this file that a path before a name leads to, from `at`, where the file is taken to be the crate's root.
fn leads_to(path: &[String], global: bool, at: &SyntaxNode, memo: &Memo) -> Option<SyntaxNode> {
    let mut cur = resolve(path, global, at, memo, DEEPEST);
    // An import on the way may start at the crate again.
    for _ in 0..DEEPEST {
        match cur {
            Cur::Scope(module) => return Some(module),
            Cur::Crate(rest) => {
                let file = at.ancestors().last().filter(|root| root.kind() == SyntaxKind::SOURCE_FILE)?;
                cur = rest.iter().fold(Cur::Scope(file), |cur, segment| advance(cur, segment, memo, DEEPEST));
            }
            _ => return None,
        }
    }
    None
}

/// What `name` is in `scope`, if the scope has it: it is known only if there is one meaning.
fn look(scope: &SyntaxNode, name: &str, memo: &Memo, depth: u8) -> Option<Cur> {
    let defs = memo.defs.get(scope.clone(), || Rc::new(defs(scope)));
    Some(match defs.get(name)? {
        Some(Def::Module(Some(body))) => Cur::Scope(body.clone()),
        Some(Def::Module(None)) => Cur::Opaque,
        Some(Def::Enum(node)) => Cur::Enum(node.clone()),
        Some(Def::Import(i)) => memo.imports.get((i.leaf.clone(), depth), || resolve(&i.path.names(), i.global, scope, memo, depth - 1)),
        Some(Def::Other) | None => Cur::Unknown,
    })
}

/// What the items of `scope` call each name in the namespace of types, which a path's start and a module are in: None for
/// two things of one name.
fn defs(scope: &SyntaxNode) -> HashMap<String, Option<Def>> {
    let mut out = HashMap::new();
    let mut put = |name: Option<String>, def: Def| {
        if let Some(name) = name {
            out.entry(name).and_modify(|d| *d = None).or_insert(Some(def));
        }
    };
    let text = |n: Option<ast::Name>| n.map(|n| bare(n.text()).to_string());
    for item in work::counted(scope.children()).filter_map(ast::Item::cast) {
        match &item {
            ast::Item::Module(m) => put(text(m.name()), Def::Module(m.item_list().map(|l| l.syntax().clone()))),
            ast::Item::Enum(e) => put(text(e.name()), Def::Enum(e.syntax().clone())),
            ast::Item::Struct(i) => put(text(i.name()), Def::Other),
            ast::Item::Union(i) => put(text(i.name()), Def::Other),
            ast::Item::Trait(i) => put(text(i.name()), Def::Other),
            ast::Item::TypeAlias(i) => put(text(i.name()), Def::Other),
            ast::Item::ExternCrate(c) => {
                let name = match c.rename() {
                    Some(rename) => text(rename.name()),
                    None => c.name_ref().map(|n| bare(n.text()).to_string()),
                };
                put(name, Def::Other);
            }
            ast::Item::Use(u) => {
                if let Some(tree) = u.use_tree() {
                    let mut leaves = Vec::new();
                    leaves_of(&tree, &Trail::new(), is_global(&tree), &mut leaves);
                    for (name, Import { leaf, path, global }) in leaves {
                        // `use a::{self}` names `a` by an `a` that is not in the module before it: it is the crate's.
                        let own = path.len() == 1 || path.first() == Some(&name);
                        put(Some(name), Def::Import(Rc::new(Import { leaf, path, global: global || own })));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Does the module that a glob of `cur`, used at `from`, imports have a `use .. as _;`, which the glob gives as `_`? Used by a
/// method call, that is the name clippy finds the glob used by, and says nothing of it. A trait that is named is no such name.
fn gives_an_underscore(cur: &Cur, from: &SyntaxNode, memo: &Memo, depth: u8) -> bool {
    let Cur::Scope(body) = cur else { return false };
    if depth == 0 {
        return true;
    }
    let inside = from.ancestors().any(|a| a == *body);
    memo.underscore.get((body.clone(), inside, depth), || {
        work::counted(body.children()).filter_map(ast::Item::cast).any(|item| {
            let visible = inside || ast::AnyHasVisibility::cast(item.syntax().clone()).is_some_and(|v| v.visibility().is_some());
            match &item {
                ast::Item::Use(u) if visible => u.use_tree().is_none_or(|tree| {
                    tree.syntax().descendants().filter_map(ast::Rename::cast).any(|r| r.underscore_token().is_some())
                        || globs(&tree).iter().any(|glob| {
                            let (path, global) = full_path(glob);
                            gives_an_underscore(&resolve(&path, global, u.syntax(), memo, depth - 1), u.syntax(), memo, depth - 1)
                        })
                }),
                _ => false,
            }
        })
    })
}

/// Does code in `scope` import a name that a glob there of `cur` gives as `_`, for a method call? Where an outer module has the glob, `use
/// super::T as _;` uses it by the name `_`, which clippy says nothing of.
fn imports_as_an_underscore(cur: &Cur, scope: &SyntaxNode, glob: &SyntaxNode, memo: &Memo) -> bool {
    let names = memo.underscored.get(scope.clone(), || Rc::new(underscored(scope, memo)));
    !names.is_empty() && provided(cur, glob, memo, DEEPEST).is_some_and(|given| names.iter().any(|name| given.contains(name)))
}

/// The names of `scope` that no item of it declares and that a `use .. as _;` in it imports, where a method is called.
fn underscored(scope: &SyntaxNode, memo: &Memo) -> HashSet<String> {
    let mut out = HashSet::new();
    // `as _`, whatever is between the two.
    let mut after_as = false;
    let as_underscore = |kind, _: &str| {
        let found = after_as && kind == SyntaxKind::UNDERSCORE as u16;
        after_as = kind == SyntaxKind::AS_KW as u16 || (after_as && kind == SyntaxKind::WHITESPACE as u16);
        found
    };
    if !any_token(scope, as_underscore) {
        return out;
    }
    let item_of = |token: &SyntaxToken| {
        // The last name of the path alone: those before it are used by their own.
        let path = token.parent_ancestors().nth(2).and_then(ast::Path::cast)?;
        let tree = ast::UseTree::cast(path.syntax().parent()?)?;
        tree.rename()?.underscore_token()?;
        tree.syntax().ancestors().find(|n| n.kind() == SyntaxKind::USE)?.parent()
    };
    let calls = |token: &SyntaxToken| item_of(token).is_some_and(|user| calls_a_method(&user, memo));
    each_name(scope, None, memo, &calls, &mut |name| {
        out.insert(name.to_string());
        false
    });
    let own = declared(scope);
    out.retain(|name| !own.contains(name));
    out
}

/// Is there a method call, or what may be one, in `scope`?
fn calls_a_method(scope: &SyntaxNode, memo: &Memo) -> bool {
    memo.methods.get(scope.clone(), || any_token(scope, |kind, _| kind == SyntaxKind::DOT as u16))
}

/// The names that a glob of `cur` gives to a `use` at `from`, or None when they aren't known.
fn provided(cur: &Cur, from: &SyntaxNode, memo: &Memo, depth: u8) -> Option<Names> {
    match cur {
        Cur::Enum(e) => memo.provided.get((e.clone(), false, 0), || {
            let list = ast::Enum::cast(e.clone())?.variant_list()?;
            Some(Rc::new(work::counted(list.variants()).filter_map(|v| v.name()).map(|n| bare(n.text()).to_string()).collect()))
        }),
        Cur::Scope(body) if depth > 0 => {
            let inside = from.ancestors().any(|a| a == *body);
            memo.provided.get((body.clone(), inside, depth), || module_names(body, inside, memo, depth))
        }
        Cur::Std(path) => STD_VARIANTS.iter().find(|(p, _)| p == path).map(|(_, v)| Rc::new(v.iter().map(ToString::to_string).collect())),
        Cur::Scope(_) | Cur::Opaque | Cur::Crate(_) | Cur::Unknown => None,
    }
}

/// The names that a glob of the module with `body` gives to a `use`: those it declares and, for a name that isn't `pub`, only
/// where the `use` is `inside` it. None when it has something that may declare more.
fn module_names(body: &SyntaxNode, inside: bool, memo: &Memo, depth: u8) -> Option<Names> {
    let mut own = HashSet::new();
    // What its globs give, each module's once.
    let mut others: Vec<Names> = Vec::new();
    let mut seen = HashSet::new();
    for item in work::counted(body.children()).filter_map(ast::Item::cast) {
        // What a `cfg` may leave out is not a name that is known.
        if crate::source::own_attrs(item.syntax()).any(|a| crate::source::predicate(&a).is_some()) {
            continue;
        }
        let visible = inside || ast::AnyHasVisibility::cast(item.syntax().clone()).is_some_and(|v| v.visibility().is_some());
        match &item {
            ast::Item::MacroCall(_) | ast::Item::ExternBlock(_) => return None,
            ast::Item::Use(u) if visible => {
                let tree = u.use_tree()?;
                for glob in globs(&tree) {
                    let (path, global) = full_path(&glob);
                    let names = provided(&resolve(&path, global, u.syntax(), memo, depth - 1), u.syntax(), memo, depth - 1)?;
                    if seen.insert(Rc::as_ptr(&names)) {
                        others.push(names);
                    }
                }
                own.extend(imported(&tree));
            }
            _ if visible => own.extend(item_name(&item)),
            _ => {}
        }
    }
    // The largest set is taken as it is when the others add nothing to it: a module that only hands on another's names.
    others.sort_by_key(|names| std::cmp::Reverse(names.len()));
    let mut others = others.into_iter();
    let Some(first) = others.next() else { return Some(Rc::new(own)) };
    own.retain(|name| !first.contains(name));
    for names in others {
        own.extend(work::counted(names.iter()).filter(|name| !first.contains(*name)).cloned());
    }
    if own.is_empty() {
        return Some(first);
    }
    own.extend(work::counted(first.iter()).cloned());
    Some(Rc::new(own))
}

/// What the items of `scope` declare, as a name of anything, and no glob gives.
fn declared(scope: &SyntaxNode) -> HashSet<String> {
    let mut out = HashSet::new();
    for item in scope.children().filter_map(ast::Item::cast) {
        match &item {
            ast::Item::Use(u) => out.extend(u.use_tree().iter().flat_map(imported)),
            _ => out.extend(item_name(&item)),
        }
    }
    out
}

fn imported(tree: &ast::UseTree) -> Vec<String> {
    let mut leaves = Vec::new();
    leaves_of(tree, &Trail::new(), false, &mut leaves);
    leaves.into_iter().map(|(name, _)| name).collect()
}

/// The name that an item declares.
fn item_name(item: &ast::Item) -> Option<String> {
    let name = match item {
        ast::Item::Module(i) => i.name(),
        ast::Item::Enum(i) => i.name(),
        ast::Item::Struct(i) => i.name(),
        ast::Item::Union(i) => i.name(),
        ast::Item::Trait(i) => i.name(),
        ast::Item::TypeAlias(i) => i.name(),
        ast::Item::Fn(i) => i.name(),
        ast::Item::Const(i) => i.name(),
        ast::Item::Static(i) => i.name(),
        ast::Item::MacroDef(i) => i.name(),
        ast::Item::ExternCrate(i) => {
            return i.rename().and_then(|r| r.name()).map(|n| n.text().to_string()).or_else(|| i.name_ref().map(|n| n.text().to_string()));
        }
        _ => None,
    };
    name.map(|n| bare(n.text()).to_string())
}

/// Does a name that a glob of `cur` gives occur in `scope`, outside the `use` that is the `glob` and code a `cfg` may leave out,
/// and is not declared there? `own` is what the `use` itself looks up.
fn is_used(cur: &Cur, scope: &SyntaxNode, glob: &SyntaxNode, own: &OnceCell<HashMap<String, usize>>, memo: &Memo) -> bool {
    let Some(given) = provided(cur, glob, memo, DEEPEST) else { return false };
    if given.is_empty() {
        return false;
    }
    // Most scopes have one glob, and most globs are used soon after: only a scope that is asked about again is read to its end.
    if memo.asked.borrow_mut().insert(scope.clone()) {
        let own = declared(scope);
        let wanted = |token: &SyntaxToken| given.contains(bare(token.text())) && !own.contains(bare(token.text()));
        return each_name(scope, Some(glob), memo, &wanted, &mut |_| true);
    }
    let wanted = memo.wanted.get(scope.clone(), || {
        let mut names = looked_up(scope, memo);
        for name in declared(scope) {
            names.remove(&name);
        }
        Rc::new(names)
    });
    let both = || -> Vec<String> {
        if given.len() < wanted.len() {
            work::counted(given.iter()).filter(|n| wanted.contains_key(*n)).cloned().collect()
        } else {
            work::counted(wanted.keys()).filter(|n| given.contains(*n)).cloned().collect()
        }
    };
    let both = match cur {
        Cur::Scope(node) | Cur::Enum(node) => memo.given.get((scope.clone(), node.clone()), || Rc::new(both())),
        _ => Rc::new(both()),
    };
    both.iter().any(|name| wanted.get(name) > own.get_or_init(|| looked_up(glob, memo)).get(name))
}

/// The names that `node` looks up outside code that a `cfg` may leave out, each with how often.
fn looked_up(node: &SyntaxNode, memo: &Memo) -> HashMap<String, usize> {
    let mut out = HashMap::new();
    each_name(node, None, memo, &|_| true, &mut |name| {
        *out.entry(name.to_string()).or_default() += 1;
        false
    });
    out
}

/// The scopes inside the one that is read, from the outermost in. A name in an inner module is looked up in the outer one only
/// through a glob (`use super::*`), and not when the module declares it, or by a path that leads there (`super::S`): what is there is what each module or block with a glob of its
/// own declares, and `None` for a module without one.
#[derive(Default)]
struct Inner(Vec<(SyntaxNode, Option<HashSet<String>>)>);

impl Inner {
    fn enter(&mut self, node: &SyntaxNode) {
        let module = node.kind() == SyntaxKind::ITEM_LIST;
        if module || (node.kind() == SyntaxKind::STMT_LIST && !self.0.is_empty()) {
            let uses = work::counted(node.children()).filter_map(ast::Use::cast);
            let glob = uses.filter_map(|u| u.use_tree()).any(|tree| !globs(&tree).is_empty());
            if module || glob {
                self.0.push((node.clone(), glob.then(|| declared(node))));
            }
        }
    }

    fn leave(&mut self, node: &SyntaxNode) {
        if self.0.last().is_some_and(|(n, _)| n == node) {
            self.0.pop();
        }
    }

    /// Whether `name`, looked up here, may be one of the scope that is read.
    fn lets_out(&self, name: &str) -> bool {
        self.0.last().is_none_or(|(_, own)| own.as_ref().is_some_and(|own| !own.contains(name)))
    }

    /// Whether `name`, in the module that is `ups` above this one, may be one of `scope`, the one that is read.
    fn leads_out(&self, ups: usize, name: &str, scope: &SyntaxNode) -> bool {
        let is_module = |n: &SyntaxNode| n.kind() == SyntaxKind::ITEM_LIST;
        // Where the scope is a block, `super` is the module around it.
        if !is_module(scope) && scope.kind() != SyntaxKind::SOURCE_FILE {
            return false;
        }
        let modules = || self.0.iter().filter(|(n, _)| is_module(n));
        match modules().rev().nth(ups) {
            Some((_, own)) => own.as_ref().is_some_and(|own| !own.contains(name)),
            None => modules().count() == ups,
        }
    }
}

/// The variables and generic parameters of the code that is being walked, which hide what a glob outside of it gives.
#[derive(Default)]
struct Locals {
    /// The nodes around that may have some, from the outermost in.
    around: Vec<Around>,
    /// How many of those that the code can name now have each name: variables, `const` parameters, and types.
    variables: HashMap<String, usize>,
    constants: HashMap<String, usize>,
    types: HashMap<String, usize>,
}

/// A node with names of its own.
struct Around {
    node: SyntaxNode,
    /// The variables that its patterns bind.
    binds: Vec<String>,
    /// Whether the code that is walked now can name them: not in the value of the `let` that binds them.
    seen: bool,
    generics: Vec<(String, SyntaxKind)>,
}

impl Locals {
    fn enter(&mut self, node: &SyntaxNode) {
        use SyntaxKind as K;
        let kind = node.kind();
        // What a loop or a branch binds, its body can name.
        if kind == K::BLOCK_EXPR
            && let Some(top) = self.around.last_mut().filter(|top| !top.seen && top.node.kind() == K::FOR_EXPR)
            && top.node.last_child().as_ref() == Some(node)
        {
            top.seen = true;
            count(&mut self.variables, &top.binds);
        }
        // An item in a function can't name the function's variables: rustc has an error for one of their names, so they stay.
        let item = ast::Item::can_cast(kind) && !matches!(kind, K::USE | K::MACRO_CALL | K::MACRO_RULES);
        let seen = item || matches!(kind, K::STMT_LIST | K::CLOSURE_EXPR | K::MATCH_ARM | K::IF_EXPR | K::WHILE_EXPR);
        if seen || matches!(kind, K::LET_STMT | K::LET_EXPR | K::FOR_EXPR) {
            self.around.push(Around { node: node.clone(), binds: Vec::new(), seen, generics: Vec::new() });
        }
    }

    /// Take in the variable or generic parameter that `token` is the name of, if it is one's.
    fn declare(&mut self, token: &SyntaxToken) {
        let Some(of) = token.parent().filter(|n| n.kind() == SyntaxKind::NAME).and_then(|n| n.parent()) else { return };
        let Some(top) = self.around.last_mut() else { return };
        let (kind, name) = (of.kind(), || vec![bare(token.text()).to_string()]);
        match kind {
            SyntaxKind::IDENT_PAT if ast::IdentPat::cast(of).is_some_and(|pattern| is_a_variable(&pattern, token.text())) => {
                let name = name();
                if top.seen {
                    count(&mut self.variables, &name);
                }
                top.binds.extend(name);
            }
            SyntaxKind::TYPE_PARAM | SyntaxKind::CONST_PARAM => {
                let name = name();
                count(if kind == SyntaxKind::TYPE_PARAM { &mut self.types } else { &mut self.constants }, &name);
                top.generics.extend(name.into_iter().map(|name| (name, kind)));
            }
            _ => {}
        }
    }

    fn leave(&mut self, node: &SyntaxNode) {
        // The branch of an `if` can name what its condition binds, and the `else` can't.
        if let Some(top) = self.around.last_mut().filter(|top| top.node.kind() == SyntaxKind::IF_EXPR && !top.binds.is_empty())
            && ast::IfExpr::cast(top.node.clone()).and_then(|i| i.then_branch()).is_some_and(|then| then.syntax() == node)
        {
            uncount(&mut self.variables, &std::mem::take(&mut top.binds));
        }
        let Some(gone) = self.around.pop_if(|top| top.node == *node) else { return };
        for (name, kind) in &gone.generics {
            let of = if *kind == SyntaxKind::TYPE_PARAM { &mut self.types } else { &mut self.constants };
            uncount(of, std::slice::from_ref(name));
        }
        if matches!(node.kind(), SyntaxKind::LET_STMT | SyntaxKind::LET_EXPR) {
            // What comes after it in the block, the condition or the branch can name them.
            if let Some(top) = self.around.last_mut().filter(|top| top.seen) {
                count(&mut self.variables, &gone.binds);
                top.binds.extend(gone.binds);
            }
        } else if gone.seen {
            uncount(&mut self.variables, &gone.binds);
        }
    }

    /// Whether the name that `path` starts with is one of them.
    fn hide(&self, path: &ast::Path, name: &str) -> bool {
        let has = |of: &HashMap<String, usize>| of.contains_key(name);
        if self.variables.is_empty() && self.constants.is_empty() && self.types.is_empty() {
            return false;
        }
        // A value is looked up among the values, and a type or what is before a `::` among the types.
        match path.syntax().parent().map(|p| p.kind()) {
            Some(SyntaxKind::PATH_EXPR) => has(&self.variables) || has(&self.constants),
            Some(SyntaxKind::PATH_TYPE | SyntaxKind::PATH) => has(&self.types) || has(&self.constants),
            _ => false,
        }
    }
}

fn count(of: &mut HashMap<String, usize>, names: &[String]) {
    for name in names {
        *of.entry(name.clone()).or_default() += 1;
    }
}

fn uncount(of: &mut HashMap<String, usize>, names: &[String]) {
    for name in names {
        if let Some(n) = of.get_mut(name) {
            *n -= 1;
            if *n == 0 {
                of.remove(name);
            }
        }
    }
}

/// Does the pattern bind a variable, whatever is in scope? `x` may be a constant's, a unit struct's or a variant's name too: it is taken
/// for one when it is written like one, as rustc's own lints ask.
fn is_a_variable(pattern: &ast::IdentPat, name: &str) -> bool {
    let plain = || pattern.ref_token().is_none() && pattern.mut_token().is_none() && pattern.at_token().is_none();
    !bare(name).starts_with(char::is_uppercase) || !plain()
}

/// Call `found` on each name that `node` looks up and `wanted` says yes to, outside `skipped` and code that a `cfg` may leave out or that
/// only tests have, until it says yes: did it?
fn each_name(
    node: &SyntaxNode,
    skipped: Option<&SyntaxNode>,
    memo: &Memo,
    wanted: &dyn Fn(&SyntaxToken) -> bool,
    found: &mut dyn FnMut(&str) -> bool,
) -> bool {
    let mut inner = Inner::default();
    let mut locals = Locals::default();
    // The names of a `use` are looked up in the scope that has it.
    let scope = if node.kind() == SyntaxKind::USE { node.parent() } else { None };
    let scope = scope.as_ref().unwrap_or(node);
    let mut walk = node.preorder_with_tokens();
    while let Some(event) = walk.next() {
        work::step(1);
        match event {
            WalkEvent::Enter(NodeOrToken::Node(n))
                if skipped == Some(&n)
                    || crate::source::own_attrs(&n).any(|a| crate::source::predicate(&a).is_some() || crate::source::is_test(&a)) =>
            {
                walk.skip_subtree();
            }
            WalkEvent::Enter(NodeOrToken::Node(n)) => {
                if n != *node {
                    inner.enter(&n);
                }
                locals.enter(&n);
            }
            WalkEvent::Leave(NodeOrToken::Node(n)) => {
                inner.leave(&n);
                locals.leave(&n);
            }
            WalkEvent::Enter(NodeOrToken::Token(t)) if t.kind() == SyntaxKind::IDENT && wanted(&t) => {
                locals.declare(&t);
                if looks_up(&t, &inner, &locals, scope, memo) && found(bare(t.text())) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// Is `token` a name that may be looked up in `scope`, the one that is read: the start of a path, a pattern, or what comes after `super::`
/// and the like or after the scope's own name, and no declaration?
fn looks_up(token: &SyntaxToken, inner: &Inner, locals: &Locals, scope: &SyntaxNode, memo: &Memo) -> bool {
    let Some(parent) = token.parent() else { return false };
    let name = bare(token.text());
    match parent.kind() {
        SyntaxKind::NAME_REF => {
            let path = parent.parent().filter(|p| p.kind() == SyntaxKind::PATH_SEGMENT).and_then(|p| ast::Path::cast(p.parent()?));
            path.is_some_and(|path| match before(&path) {
                Before::Nothing => inner.lets_out(name) && !locals.hide(&path, name),
                Before::Supers(ups) => inner.leads_out(ups, name, scope),
                // The file can't tell whether it is the crate's root: it is taken to be.
                Before::Crate => scope.kind() == SyntaxKind::SOURCE_FILE,
                Before::AName => {
                    is_module(scope) && {
                        let (before, global) = names_before(&path);
                        leads_to(&before, global, path.syntax(), memo).as_ref() == Some(scope)
                    }
                }
            })
        }
        SyntaxKind::NAME => {
            parent.parent().and_then(ast::IdentPat::cast).is_some_and(|pattern| !is_a_variable(&pattern, name)) && inner.lets_out(name)
        }
        _ => false,
    }
}

/// What is before the last name of a path, the `use` trees around it included.
enum Before {
    Nothing,
    /// `self` or none, and so many `super`.
    Supers(usize),
    Crate,
    /// The name is looked up in what another one names.
    AName,
}

fn before(path: &ast::Path) -> Before {
    let whole = path.syntax().ancestors().take_while(|n| n.kind() == SyntaxKind::PATH).last();
    let tree = whole.and_then(|n| ast::UseTree::cast(n.parent()?));
    let around = tree.into_iter().flat_map(|tree| tree.syntax().ancestors().skip(1).filter_map(ast::UseTree::cast));
    let mut ups = None;
    // From the nearest out: most paths have a name there.
    for path in path.qualifier().into_iter().chain(around.filter_map(|tree| tree.path())) {
        for path in std::iter::successors(Some(path), ast::Path::qualifier) {
            match path.segment().and_then(|s| s.kind()) {
                Some(ast::PathSegmentKind::SuperKw) => ups = Some(ups.unwrap_or(0) + 1),
                Some(ast::PathSegmentKind::SelfKw) => ups = ups.or(Some(0)),
                Some(ast::PathSegmentKind::CrateKw) => return Before::Crate,
                _ => return Before::AName,
            }
        }
    }
    ups.map_or(Before::Nothing, Before::Supers)
}

/// The names before the last one of a path, those of the `use` trees around it first, and whether they start with `::`.
fn names_before(path: &ast::Path) -> (Vec<String>, bool) {
    let whole = path.syntax().ancestors().take_while(|n| n.kind() == SyntaxKind::PATH).last();
    let tree = whole.as_ref().and_then(|n| ast::UseTree::cast(n.parent()?));
    let mut chain: Vec<ast::UseTree> =
        tree.iter().flat_map(|tree| tree.syntax().ancestors().skip(1).filter_map(ast::UseTree::cast)).collect();
    chain.reverse();
    let mut out: Vec<String> = chain.iter().filter_map(ast::UseTree::path).flat_map(|p| names(&p)).collect();
    out.extend(path.qualifier().iter().flat_map(names));
    let first = whole.as_ref().and_then(SyntaxNode::first_token).is_some_and(|t| t.text().starts_with(':'));
    (out, chain.first().map_or(first, is_global))
}

/// The name that each import of a `use` tree gives, with what it is.
fn leaves_of(tree: &ast::UseTree, above: &Trail, global: bool, out: &mut Vec<(String, Import)>) {
    let mut own: Vec<String> = tree.path().iter().flat_map(names).collect();
    if tree.star_token().is_some() {
        return;
    }
    if let Some(list) = tree.use_tree_list() {
        let path = above.then(own);
        for inner in list.use_trees() {
            leaves_of(&inner, &path, global, out);
        }
        return;
    }
    // `use self as up;` names the module itself.
    if above.len() + own.len() > 1 && own.last().is_some_and(|l| l == "self") {
        own.pop();
    }
    let path = above.then(own);
    let name = match tree.rename() {
        Some(rename) => rename.name().map(|n| bare(n.text()).to_string()),
        None => path.last().cloned(),
    };
    if let Some(name) = name {
        out.push((name, Import { leaf: tree.syntax().clone(), path, global }));
    }
}

/// The enums that std and core have, by path from the crate.
const STD_ENUMS: &[&str] = &[
    "borrow::Cow",
    "cmp::Ordering",
    "collections::btree_map::Entry",
    "collections::hash_map::Entry",
    "convert::Infallible",
    "env::VarError",
    "io::ErrorKind",
    "io::SeekFrom",
    "net::IpAddr",
    "net::Shutdown",
    "net::SocketAddr",
    "num::FpCategory",
    "ops::Bound",
    "ops::ControlFlow",
    "option::Option",
    "path::Component",
    "result::Result",
    "slice::GetDisjointMutError",
    "sync::atomic::Ordering",
    "sync::mpsc::RecvTimeoutError",
    "sync::mpsc::TryRecvError",
    "sync::mpsc::TrySendError",
    "task::Poll",
];

/// The variants of the enums above that are few.
const STD_VARIANTS: &[(&str, &[&str])] = &[
    ("borrow::Cow", &["Borrowed", "Owned"]),
    ("cmp::Ordering", &["Less", "Equal", "Greater"]),
    ("collections::btree_map::Entry", &["Occupied", "Vacant"]),
    ("collections::hash_map::Entry", &["Occupied", "Vacant"]),
    ("convert::Infallible", &[]),
    ("io::SeekFrom", &["Start", "End", "Current"]),
    ("net::IpAddr", &["V4", "V6"]),
    ("net::Shutdown", &["Read", "Write", "Both"]),
    ("net::SocketAddr", &["V4", "V6"]),
    ("ops::Bound", &["Included", "Excluded", "Unbounded"]),
    ("ops::ControlFlow", &["Continue", "Break"]),
    ("option::Option", &["None", "Some"]),
    ("result::Result", &["Ok", "Err"]),
    ("slice::GetDisjointMutError", &["IndexOutOfBounds", "OverlappingIndices"]),
    ("sync::atomic::Ordering", &["Relaxed", "Release", "Acquire", "AcqRel", "SeqCst"]),
    ("task::Poll", &["Ready", "Pending"]),
];

/// The modules that std and core have, by path from the crate, `""` being the crate.
const STD_MODULES: &[&str] = &[
    "",
    "alloc",
    "any",
    "array",
    "ascii",
    "borrow",
    "boxed",
    "cell",
    "char",
    "clone",
    "cmp",
    "collections",
    "collections::binary_heap",
    "collections::btree_map",
    "collections::btree_set",
    "collections::hash_map",
    "collections::hash_set",
    "collections::linked_list",
    "collections::vec_deque",
    "convert",
    "default",
    "env",
    "error",
    "f32",
    "f64",
    "ffi",
    "fmt",
    "fs",
    "future",
    "hash",
    "hint",
    "i128",
    "i16",
    "i32",
    "i64",
    "i8",
    "io",
    "io::prelude",
    "isize",
    "iter",
    "marker",
    "mem",
    "net",
    "num",
    "ops",
    "option",
    "os",
    "panic",
    "path",
    "pin",
    "prelude",
    "prelude::v1",
    "process",
    "ptr",
    "rc",
    "result",
    "slice",
    "str",
    "string",
    "sync",
    "sync::atomic",
    "sync::mpsc",
    "task",
    "thread",
    "time",
    "u128",
    "u16",
    "u32",
    "u64",
    "u8",
    "usize",
    "vec",
];

/// What these lints get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::WildcardImports => {
            "reports a glob only of a `mod` of the same file (by `self`, `super` or a name) whose names it knows, when one of them is \
             used: a glob of std, another crate or another file says nothing, as does a `pub(crate)` use, a name that only a `cfg`, a \
             macro or a glob it can't see gives or that is used only in a macro's tokens, through another glob or by a pattern that has a constant's lowercase name, a use in code that \
             only the build with `cfg(test)` has (clippy skips that build), and a glob of a module that has a `use .. as _;`, or of a trait \
             that one names through the glob, when the code there has a method call, which clippy counts as a use of `_` and then leaves; it reports the second of two globs that give a name too, of \
             which rustc uses the first alone, and one that nothing uses when an inner module with a glob looks up a name that it gives and \
             that a scope between the two declares, when a block has the name of its own, when a variable that is written like a constant has \
             it, or when `crate::` is before the name in a file that isn't the crate's root"
        }
        Lint::EnumGlobUse => {
            "reports only a glob of an enum of the same file, or of one in a table of std's, when one of its variants is used: a path \
             into another file or crate says nothing, nor does a variant that only a macro's tokens or a `cfg` may use, which isn't counted as used; it \
             reports one that nothing uses when an inner module with a glob looks up a name that it gives and that a scope between the two declares, when a block has the name of its own, when a variable that is written like a variant has it, or when `crate::` is before the name in a file that isn't the crate's root"
        }
        _ => {
            "never reports: it needs the macros of an external crate's module, and that no other macro, `println!` too, is used \
             in the crate, which a file doesn't show"
        }
    }
}

/// The `clippy.toml` options of these lints.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Options {
    /// `warn-on-all-wildcard-imports`.
    warn_on_all: bool,
    /// `allowed-wildcard-imports`.
    allowed: HashSet<String>,
}

impl Options {
    /// Read the options of this file from a parsed `clippy.toml`, with an error naming a key of the wrong type.
    pub(crate) fn apply(&mut self, doc: &toml::Table) -> Result<(), String> {
        if let Some(value) = doc.get("warn-on-all-wildcard-imports") {
            self.warn_on_all = value.as_bool().ok_or("clippy.toml: warn-on-all-wildcard-imports is not true or false")?;
        }
        if let Some(value) = doc.get("allowed-wildcard-imports") {
            let error = "clippy.toml: allowed-wildcard-imports is not a list of names";
            let list = value.as_array().ok_or(error)?;
            self.allowed = list.iter().map(|v| v.as_str().map(String::from).ok_or(error)).collect::<Result<_, _>>()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::syntax::tests::{found, places};
    use crate::{Config, Level, Lint};

    const WILD: Lint = Lint::WildcardImports;
    const ENUM: Lint = Lint::EnumGlobUse;
    const NONE: [(u32, u32); 0] = [];

    fn only(lint: Lint) -> Config {
        let mut config = Config::default();
        for &other in Lint::ALL {
            config.set(other, Level::Allow);
        }
        config.set(lint, Level::Warn);
        config
    }

    #[test]
    fn a_glob_of_a_known_module() {
        let text = "mod a { pub fn f() {} }\nuse a::*;\nuse self::a::*;\nmod b { use super::*; use super::a::*; fn g() { f(); h(); } }\nfn h() { f(); let _: Result; }\n";
        // `std::fmt` and a module of another file have names that aren't known: no finding.
        assert_eq!(places(WILD, text), [(2, 5), (3, 5), (4, 13), (4, 27)]);
        assert_eq!(places(WILD, "use std::fmt::*;\nmod b { use super::*; fn g() { h(); } }\nfn h() {}\n"), NONE);
        let text = "mod a { pub fn f() {} }\nuse a::*;\nfn g() { f() }\n";
        assert_eq!(found(WILD, text), [(2, 5, "usage of wildcard import".to_string())]);
        assert_eq!(places(WILD, "mod m;\nuse m::*;\nuse super::*;\nfn f() { x(); }\n"), NONE);
    }

    #[test]
    fn a_glob_of_a_known_enum() {
        let text = "enum E { A }\nuse E::*;\nuse std::cmp::Ordering::*;\nuse std::cmp::Ordering as O;\nuse O::*;\nmod m { use super::E::*; fn f() { A; } }\nfn f() { A; Less; }\n";
        assert_eq!(places(ENUM, text), [(2, 5), (3, 5), (5, 5), (6, 13)]);
        assert_eq!(found(ENUM, "use Option::*;\n").len(), 0);
        assert_eq!(found(ENUM, "use core::option::Option::*;\nfn f() { None; }\n")[0].2, "usage of wildcard import for enum variants");
        assert_eq!(places(WILD, text), NONE);
    }

    #[test]
    fn a_glob_that_nothing_uses_is_no_finding() {
        let enums = "enum E { A, B }\nuse E::*;\nfn f() { let A = 1; }\nmod m { fn g() { A } }\n";
        assert_eq!(places(ENUM, enums), [(2, 5)]);
        assert_eq!(places(ENUM, "enum E { A, B }\nuse E::*;\nfn f() { let x = 1; }\n"), NONE);
        // A name that the module has itself isn't the glob's.
        assert_eq!(places(ENUM, "enum E { A }\nuse E::*;\nstruct A;\nfn f() { A }\n"), NONE);
        assert_eq!(places(ENUM, "use std::cmp::Ordering::*;\nfn f() { Option::None; }\n"), NONE);
        assert_eq!(places(ENUM, "use std::cmp::Ordering::*;\nfn f() { m!(Less); }\n"), NONE);
        // What a module gives: its `pub` names, its globs' and, to a module in it, the others.
        let text = "mod a { pub mod b { pub fn x() {} fn y() {} } pub use self::b::*; mod c { use super::b::*; fn z() { y(); } } }\nuse a::*;\nfn f() { y(); }\n";
        assert!(places(WILD, text).iter().all(|p| p.0 != 2));
        assert_eq!(places(WILD, &text.replace("y();", "x();")).iter().filter(|p| p.0 == 2).count(), 1);
        // A module that a macro may add to.
        assert_eq!(places(WILD, "mod a { m!(); }\nuse a::*;\nfn f() { 1; }\n"), NONE);
    }

    /// The first glob of a scope is looked for in another way than those after it.
    #[test]
    fn the_paths_of_a_use_do_not_use_its_own_globs() {
        let text = "mod b { pub mod x { pub fn f() {} } }\nuse b::{*, x::*};\n";
        assert_eq!(places(WILD, text), NONE);
        assert_eq!(places(WILD, &format!("mod c {{ pub fn h() {{}} }}\nuse c::*;\n{text}")), NONE);
        // Nor does the path in another `use`, which names what is in `b`: clippy 1.100.1 says nothing.
        assert_eq!(places(WILD, &format!("{text}use b::{{*, x::*}};\n")), NONE);
    }

    #[test]
    fn what_is_not_known_says_nothing() {
        let text = "use serde::*;\nuse crate::a::*;\nuse super::a::*;\nuse a::*;\nuse std::unknown::*;\nuse E::*;\nstruct S; use S::*;\nmod m;\nuse m::x::*;\n";
        assert_eq!((places(WILD, text), places(ENUM, text)), (NONE.to_vec(), NONE.to_vec()));
        // Two things of one name.
        assert_eq!(places(ENUM, "#[cfg(a)] enum E { A }\n#[cfg(b)] enum E { A }\nuse E::*;\nfn f() { A }\n"), NONE);
        // Not in edition 2015, where a path starts at the root.
        let mut config = only(WILD);
        config.edition = 2015;
        assert_eq!(crate::lint_source("mod a { pub fn f() {} }\nuse a::*;\nfn g() { f() }\n", &config).len(), 0);
    }

    #[test]
    fn a_nested_glob_starts_where_clippy_does() {
        let text = "mod a { pub mod b { pub fn f() {} } pub fn g() {} }\nuse self::{a::*, a::b::*};\nfn h() { f(); g(); }\n";
        assert_eq!(places(WILD, text), [(2, 12), (2, 18)]);
        let text = "mod a { pub mod b { pub fn f() {} } }\nuse self::a::{b::*};\nfn h() { f(); }\n";
        assert_eq!(places(WILD, text), [(2, 15)]);
    }

    #[test]
    fn the_exceptions() {
        let text = "mod prelude { pub fn p() {} }\nmod a { pub mod utils { pub fn u() {} } }\nuse prelude::*;\nuse std::io::prelude::*;\nuse self::a::utils::*;\nfn f() { p(); u(); }\n";
        assert_eq!(places(WILD, text), [(5, 5)]);
        let vis = "mod m { pub fn f() {} }\npub use m::*;\npub(crate) use m::*;\npub(self) use m::*;\nfn g() { f() }\n";
        assert_eq!(places(WILD, vis), [(4, 15)]);
        let mut config = only(WILD);
        config.apply_clippy_toml("allowed-wildcard-imports = [\"utils\"]\n").unwrap();
        assert_eq!(crate::lint_source(text, &config).len(), 0);
        config.apply_clippy_toml("allowed-wildcard-imports = []\nwarn-on-all-wildcard-imports = true\n").unwrap();
        assert_eq!(crate::lint_source(text, &config).len(), 2);
        assert_eq!(crate::lint_source(vis, &config).len(), 3);
        assert!(config.apply_clippy_toml("allowed-wildcard-imports = 1\n").is_err());
        assert!(config.apply_clippy_toml("warn-on-all-wildcard-imports = \"x\"\n").is_err());
    }

    #[test]
    fn clippy_skips_a_crate_built_for_tests() {
        let text = "mod a { pub mod b {} }\n#[cfg(test)]\nmod tests {\n    use super::a::*;\n}\nmod other { use super::*; fn g() { a::b; } }\n#[cfg(test)]\nfn t() { use a::*; }\n";
        assert_eq!(places(WILD, text), [(6, 17)]);
        assert_eq!(crate::lint_source_in("mod a { pub fn f() {} }\nuse a::*;\nfn g() { f() }\n", &only(WILD), true).len(), 0);
        assert_eq!(crate::lint_source_in("enum E { A }\nuse E::*;\nfn f() { A }\n", &only(ENUM), true).len(), 0);
    }

    /// clippy 1.100.1 (2026-12-21): the crate that is built for tests is skipped, so a module that only that build has says
    /// nothing, whatever else its `cfg` says; one that another build may have does.
    #[test]
    fn a_module_that_only_the_build_for_tests_has_is_skipped_whatever_its_cfg_says() {
        let module = |cfg: &str| {
            format!("mod a {{ pub fn f() {{}} }}\n#[cfg({cfg})]\nmod tests {{\n    use super::a::*;\n    fn g() {{ f() }}\n}}\n")
        };
        for cfg in ["test", "all(test, not(loom))", "all(test, unix)", "all(test, feature = \"x\")", "any(test, feature = \"x\")"] {
            assert_eq!(places(WILD, &module(cfg)), NONE, "{cfg}");
        }
        for cfg in ["any(test, unix)", "any(test, windows)", "not(loom)"] {
            assert_eq!(places(WILD, &module(cfg)), [(4, 9)], "{cfg}");
        }
    }

    /// clippy 1.100.1 (2026-12-21): a glob that gives `_` and is used by a method call is used as `_`.
    #[test]
    fn a_glob_that_gives_an_underscore_for_a_method_call_is_left() {
        let module = |user: &str, parent: &str| {
            format!(
                "mod a {{\n    pub trait T {{ fn m(&self) {{}} }}\n    pub fn h() {{}}\n    {parent}\n    mod u {{\n        use super::*;\n        fn f() {{ {user} }}\n    }}\n}}\n"
            )
        };
        assert_eq!(places(WILD, &module("h(); 1u8.m();", "use self::T as _;")), NONE);
        assert_eq!(places(WILD, &module("h();", "use self::T as _;")), [(6, 13)]);
        assert_eq!(places(WILD, &module("h(); 1u8.m();", "use self::T;")), [(6, 13)]);
    }

    /// clippy 1.100.1 (2026-12-24): a trait that the glob gives and another module imports `as _` is used by the name `_`.
    #[test]
    fn a_glob_whose_trait_another_import_has_as_an_underscore_is_left() {
        let root = |inner: &str| {
            format!(
                "mod a {{ pub fn h() {{}} pub trait T {{ fn m(&self) {{}} }} impl T for u8 {{}} }}\nuse a::*;\nmod n {{ {inner} }}\nfn g() {{ h(); }}\n"
            )
        };
        let call = "fn f(x: u8) { x.m(); }";
        for by in ["use super::T as _;", "use crate::T as _;", "use super::{T as _};"] {
            assert_eq!(places(WILD, &root(&format!("{by} {call}"))), NONE, "{by}");
        }
        // Not through the glob, without a method call, or by a name of its own.
        for inner in [&format!("use super::a::T as _; {call}"), "use super::T as _;", &format!("use super::T; {call}")] {
            assert_eq!(places(WILD, &root(inner)), [(2, 5)], "{inner}");
        }
    }

    /// clippy 1.100.1 (2026-12-24): what a variable or a generic parameter names isn't the glob's.
    #[test]
    fn a_variable_or_a_generic_of_the_same_name_does_not_use_the_glob() {
        let root = |code: &str| format!("mod a {{ pub fn v() -> u8 {{ 1 }} pub struct S; pub const K: u8 = 1; }}\nuse a::*;\n{code}\n");
        for code in [
            "fn g(v: u8) -> u8 { v }",
            "fn g() -> u8 { let v = 1; v }",
            "fn g() { let c = |v: u8| v; c(1); }",
            "fn g(o: Option<u8>) -> u8 { let Some(v) = o else { return 0 }; v }",
            "fn g(o: Option<u8>) -> u8 { if let Some(v) = o && v > 1 { v } else { 0 } }",
            "fn g(o: Option<u8>) { while let Some(v) = o { drop(v); } }",
            "fn g(o: Option<u8>) -> u8 { match o { Some(v) if v > 1 => v, _ => 0 } }",
            "fn g() { for v in 0..3 { drop(v); } }",
            "fn g<S>(s: S) -> S { s }",
            "struct W<S>(S);",
            "fn g<const K: usize>() -> usize { K }",
        ] {
            assert_eq!(places(WILD, &root(code)), NONE, "{code}");
        }
        for code in [
            "fn g() { let v = v(); }",
            "fn g() -> u8 { { let v = 1; } v() }",
            "fn g(o: Option<u8>) -> u8 { let Some(v) = o else { return v() }; v }",
            "fn g(o: Option<u8>) -> u8 { if let Some(v) = o { v } else { v() } }",
            "fn g(o: Option<u8>) -> u8 { match o { Some(v) => v, None => v() } }",
            "fn g() { for v in 0..v() { drop(v); } }",
            "fn g<S>(s: S) {} fn h(s: S) {}",
            "fn g(x: u8) -> bool { match x { K => true, _ => false } }",
        ] {
            assert_eq!(places(WILD, &root(code)), [(2, 5)], "{code}");
        }
    }

    /// clippy 1.100.1 (2026-12-24): the build without tests, the one that it looks at, has no `#[test]` function.
    #[test]
    fn a_test_function_does_not_use_a_glob() {
        let text = "mod a { pub fn f() {} }\nuse a::*;\n#[test]\nfn t() { f(); }\n";
        assert_eq!(places(WILD, text), NONE);
        assert_eq!(places(WILD, &format!("{text}fn g() {{ f(); }}\n")), [(2, 5)]);
    }

    /// clippy 1.100.1 (2026-12-24): a path that leads back to the module uses its glob, whatever names it goes by.
    #[test]
    fn a_path_through_the_name_of_a_module_uses_its_glob() {
        let named = |path: &str| {
            format!(
                "mod a {{ pub fn f() {{}} }}\nmod o {{ pub fn f() {{}} }}\nmod m {{ use super::a::*; mod n {{ fn z() {{ {path}(); }} }} }}\n"
            )
        };
        for path in ["super::super::m::f", "crate::m::f", "super::f"] {
            assert_eq!(places(WILD, &named(path)), [(3, 13)], "{path}");
        }
        for path in ["super::super::o::f", "crate::o::f", "crate::a::f"] {
            assert_eq!(places(WILD, &named(path)), NONE, "{path}");
        }
        let renamed = |import: &str| {
            format!("mod a {{ pub fn f() {{}} }}\nmod o {{ pub fn f() {{}} }}\nuse a::*;\nmod n {{ {import} fn z() {{ up::f(); }} }}\n")
        };
        for import in ["use super as up;", "use crate as up;", "use super::{self as up};"] {
            assert_eq!(places(WILD, &renamed(import)), [(3, 5)], "{import}");
        }
        assert_eq!(places(WILD, &renamed("use super::o as up;")), NONE);
        assert_eq!(places(WILD, "mod a { pub fn f() {} }\nuse a::*;\nuse self as up;\nmod n { fn z() { super::up::f(); } }\n"), [(2, 5)]);
    }

    #[test]
    fn levels_apply_to_the_use() {
        let text = "mod m { pub fn f() {} }\n#[allow(clippy::wildcard_imports)]\nuse m::*;\n#[allow(clippy::enum_glob_use)]\nuse m::*;\nfn g() { use m::*; f() }\n";
        assert_eq!(places(WILD, text), [(5, 5), (6, 14)]);
    }

    /// Found by the property tests: clippy says nothing of the first four.
    #[test]
    fn a_name_that_an_inner_module_looks_up_is_the_outer_ones_only_through_a_glob() {
        let own = "pub mod c {\n    pub struct S;\n    pub fn f() -> S { S }\n}\n";
        assert_eq!(places(WILD, &format!("use self::c::*;\n{own}")), NONE);
        assert_eq!(places(WILD, &format!("use self::c::*;\n{own}pub use self::c::*;\n")), NONE);
        assert_eq!(
            places(WILD, "use self::c::*;\npub mod c {\n    use super::*;\n    pub struct S;\n    pub fn f() -> S { S }\n}\n"),
            NONE
        );
        assert_eq!(places(WILD, &format!("use self::c::*;\n{own}mod d {{ fn g() {{ S; }} }}\n")), NONE);
        for user in ["use super::*; fn g() { S; }", "fn g() { use super::*; S; }", "mod e { use super::super::*; fn g() { S; } }"] {
            assert_eq!(places(WILD, &format!("use self::c::*;\n{own}mod d {{ {user} }}\n"))[0], (1, 5), "{user}");
        }
        assert_eq!(places(WILD, &format!("use self::c::*;\n{own}pub fn g() -> S {{ f() }}\n")), [(1, 5)]);
    }

    /// Review of #176, each as clippy 1.100.1 has it: a path through `super`, `self` or `crate` names what is in the outer module, its
    /// globs' names too, whatever the inner one declares.
    #[test]
    fn a_path_that_leads_to_the_outer_module_uses_its_globs() {
        let with = |user: &str| format!("use self::c::*;\npub mod c {{ pub struct S; }}\npub enum E {{ A, B }}\nuse E::*;\n{user}\n");
        let both = with("mod d { use super::{A, S}; fn g() { let _ = A; S; } }");
        assert_eq!((places(WILD, &both), places(ENUM, &both)), (vec![(1, 5)], vec![(4, 5)]));
        for user in [
            "mod d { use super::S; fn g() { S; } }",
            "mod d { use super::{S}; fn g() { S; } }",
            "mod d { use crate::{S as Q}; fn g() { Q; } }",
            "mod d { use crate::S; fn g() { S; } }",
            "mod d { use super::{self as up, S as Q}; fn g() { Q; } }",
            "mod d { fn g() { super::S; } }",
            "mod d { mod e { fn g() { super::super::S; } } }",
            "mod d { mod e { use super::super::{S}; fn g() { S; } } }",
            "fn g() { self::S; }",
        ] {
            assert_eq!(places(WILD, &with(user)), [(1, 5)], "{user}");
        }
        let through_a_glob = with("mod d { use super::*; mod e { fn g() { super::S; } } }");
        assert_eq!(places(WILD, &through_a_glob), [(1, 5), (5, 13)]);
        for user in [
            // Another module's.
            "mod d { pub struct S; mod e { use super::S; fn g() { S; } } }",
            "mod d { use super::*; pub struct S; mod e { fn g() { super::S; } } }",
            "mod d { use super::c::S; fn g() { S; } }",
            "mod d { use super::c::{S}; fn g() { S; } }",
            "mod d { use crate::c::{S as Q}; fn g() { Q; } }",
            "use std::fmt::{self as S};",
        ] {
            assert_eq!(places(WILD, &with(user)), NONE, "{user}");
        }
        // `super` in a function's module is the module around the function, not its block.
        let block = "pub struct S;\npub mod c { pub struct S; }\nfn f() { use self::c::*; mod d { fn g() { super::S; } } }\n";
        assert_eq!(places(WILD, block), NONE);
    }

    #[test]
    fn a_glob_in_a_function_sees_its_block() {
        let text = "fn f() { enum E { A } use E::*; A; }\nfn g() { mod m { pub fn h() {} } use m::*; h(); }\n";
        assert_eq!(places(ENUM, text), [(1, 27)]);
        assert_eq!(places(WILD, text), [(2, 38)]);
    }
}
