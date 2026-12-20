//! What an edit can reach. The engine keeps the database only where this module is sure of the answer.
//!
//! rust-analyzer's trait solver answers from a cache per thread, and an answer from there isn't recorded as something
//! the asking query read. A body that infers another one inside its own inference (to see whether an `async fn`'s future
//! is `Send`) shares the cache with it, so after an edit it can keep an answer that is no longer true. Nothing in the
//! public API closes that: the cache can be emptied, but not at the moment the inner inference returns.
//!
//! A lost dependency does no harm while what it was on keeps its value. So [`Around`] names an edit for which nothing
//! the solver can read has changed: one inside the braces of one function, where
//!
//! - the rest of the file parses to the same tree, and every item in it keeps its id;
//! - the body declares no item, before or after: an impl in it would count outside it;
//! - the function isn't `const`: a constant's value, and so a type, may come from its body;
//! - no macro but a built-in attribute (`#[test]`) sees it: a procedural macro may write anything from a body;
//! - what its `impl Trait` or its future stands for is the same type, and it can't define an associated type's.
//!
//! That holds in each crate whose modules the file is in. The engine refuses a file that a macro reads or a body has as a module
//! (see "What a kept answer depends on"): there the same body can mean, and hide, something else.
//!
//! The solver reads signatures, items, impls, constants' values and those hidden types, and nothing else of a body:
//! `coroutine_hidden_types` in `ra_ap_hir_ty` 0.0.372 is empty, so not even what a future holds across an `await`. Check
//! that again with every bump. For any other edit the engine makes a new database from the old one's inputs ([`fresh`]).
//!
//! # What a kept answer depends on
//!
//! After an edit that [`Around`] can't vouch for, the engine makes a new database and keeps the answer (`Answer`) of each
//! crate that doesn't use an edited one. That answer was computed from every file the crate read, so it is true only while
//! each of them is as it was. The rule, for an edit of the file `F`:
//!
//! 1. A crate that has `F` as a module of its tree is linted again, and so is every crate that uses it. These are the
//!    crates the edit "reaches".
//! 2. If any crate, reached or not, has `F` any other way (below), the engine can't tell which crates it reaches: it ends
//!    every answer and lints all again. That file is "hidden".
//! 3. If no crate has `F` at all, the same: the edit is one the engine knows nothing of.
//!
//! The ways to have a file, and where each is remembered. All of them are filled in by `Engine::check` when it has linted a
//! crate whole, are part of that crate's `Answer`, and so survive `start_over` with it. Nothing is asked of the database
//! at the time of an edit: after `start_over` it is empty, and a crate whose answer was kept has expanded nothing in it.
//!
//! | The crate reads `F` as                                                  | Kept in            | Read from                        |
//! |-------------------------------------------------------------------------|--------------------|----------------------------------|
//! | a module of its tree: `mod f;`, `#[path]`, `cfg_attr(.., path)`, in a macro's output | `files`   | the crate's `DefMap`             |
//! | a module in a function's body (also in a block in a body)               | `in_bodies`        | the body's block `DefMap`s       |
//! | `include!` at the top level, in a body, or through a macro (its own, or another crate's) | `included` | [`included`], the macro calls |
//! | `include_str!`, `include_bytes!`, the same ways                          | `included`         | [`included`]                     |
//! | build output (`include!(concat!(env!("OUT_DIR"), ..))`)                  | `included`         | [`included`]: any file, named or not |
//! | `env!`, `option_env!`                                                    | nothing            | the crate's env, which only a load sets: `change` takes no `Cargo.toml` |
//!
//! Not known, and said so in the README: a file outside every package or one whose name doesn't end in `.rs`, and a
//! procedural macro that reads a file itself.

use std::collections::HashMap;

use hir_def::expr_store::Body;
use hir_def::nameres::crate_def_map;
use hir_def::{DefWithBodyId, FunctionId, Lookup};
use hir_expand::builtin::include_input_to_file_id;
use hir_expand::proc_macro::ProcMacros;
use hir_expand::{HirFileId, MacroCallId, MacroCallKind, MacroDefKind};
use hir_ty::InferenceResult;
use hir_ty::db::InternedClosure;
use hir_ty::next_solver::{GenericArgs, StoredTy, Ty, TyKind};
use ide_db::RootDatabase;
use ide_db::base_db::salsa::plumbing::{FromId, SalsaStructInDb, ZalsaDatabase};
use ide_db::base_db::salsa::{Durability, Setter};
use ide_db::base_db::{
    Crate, CrateGraphBuilder, DependencyBuilder, EditionedFileId, FileChange, LibraryRoots, LocalRoots, SourceDatabase, SourceRoot,
    SourceRootId, all_crates,
};
use ra_ap_hir_def as hir_def;
use ra_ap_hir_expand as hir_expand;
use ra_ap_hir_ty as hir_ty;
use ra_ap_ide_db as ide_db;
use ra_ap_rustc_type_ir::{TypeFlags, TypeVisitableExt, inherent::IntoKind};
use ra_ap_syntax::ast;
use ra_ap_syntax::{AstNode, NodeOrToken, Parse, SyntaxKind, SyntaxNode, TextRange, TextSize, WalkEvent};
use ra_ap_vfs::FileId;
use ra_ap_vfs::file_set::FileSet;

use super::crate_bodies;

/// Where two texts differ, as a range in each.
pub fn difference(old: &str, new: &str) -> (TextRange, TextRange) {
    let same = |a: &mut dyn Iterator<Item = (u8, u8)>| a.take_while(|(a, b)| a == b).count();
    let start = same(&mut old.bytes().zip(new.bytes()));
    let most = old.len().min(new.len()) - start;
    let end = same(&mut old.bytes().rev().zip(new.bytes().rev())).min(most);
    let range = |text: &str| TextRange::new(size(start), size(text.len() - end));
    (range(old), range(new))
}

fn size(n: usize) -> TextSize {
    TextSize::try_from(n).expect("a file below 4 GiB")
}

/// All that the rest of a crate can see of one function and of the file around its body.
pub struct Around {
    tree: Parse<ast::SourceFile>,
    body: TextRange,
    /// Two when the crate has the file as two modules.
    functions: Vec<FunctionId>,
    /// The ids of the items and blocks outside the body, in the file's order.
    ids: Vec<u32>,
    /// What each `impl Trait` in a function's return type stands for.
    hidden: Vec<(u32, StoredTy)>,
}

impl Around {
    /// The function whose body `change` is in, as `krate` has it. `None` is "can't tell".
    pub fn of(db: &RootDatabase, krate: Crate, file: FileId, change: TextRange) -> Option<Around> {
        let edited = EditionedFileId::new(db, file, krate.data(db).edition);
        let tree = edited.parse(db);
        let (node, body) = tree.syntax_node().descendants().filter_map(ast::Fn::cast).find_map(|f| {
            let body = f.body()?.stmt_list()?;
            let range = body.syntax().text_range();
            let within = range.start() < change.start() && change.end() < range.end();
            (within && body.l_curly_token().is_some() && body.r_curly_token().is_some()).then_some((f, body))
        })?;
        if node.const_token().is_some() || attributes_reach_out(&body) || may_define_an_associated_type(&node) {
            return None;
        }
        let at = (file, node.syntax().text_range());
        let mut functions: Vec<FunctionId> = Vec::new();
        for def in crate_bodies(db, krate) {
            if let DefWithBodyId::FunctionId(f) = *def
                && written_at(db, f, file) == Some(at)
            {
                functions.push(f);
            }
        }
        // Less than one per module: something hides the function (a `cfg`, a macro), so its body may count elsewhere.
        if functions.is_empty() || functions.len() != crate_def_map(db, krate).modules_for_file(db, file).count() {
            return None;
        }
        let mut hidden = Vec::new();
        for &f in &functions {
            for (_, block) in Body::of(db, f.into()).blocks(db) {
                let nothing = |(_, m): (_, &hir_def::nameres::ModuleData)| {
                    m.scope.declarations().next().is_none() && m.scope.impls().next().is_none() && m.scope.unnamed_consts().next().is_none()
                };
                if !block.modules().all(nothing) {
                    return None;
                }
            }
            hir_ty::next_solver::clear_tls_solver_cache();
            let infer = InferenceResult::of(db, DefWithBodyId::from(f));
            let mut types: Vec<_> =
                infer.return_position_impl_trait_types(db).map(|(i, ty)| (i.into_raw().into_u32(), ty.store())).collect();
            types.sort_by_key(|(i, _)| *i);
            hidden.extend(types);
        }
        let body = body.syntax().text_range();
        let map = HirFileId::from(edited).ast_id_map(db);
        let id = |node: SyntaxNode| match ast::BlockExpr::cast(node.clone()) {
            Some(block) => map.ast_id_for_block(&block).map(|id| id.erase().into_raw()),
            None => ast::Item::cast(node).map(|item| map.ast_id(&item).erase().into_raw()),
        };
        let nodes = outside(tree.syntax_node(), body).filter_map(|e| match e {
            WalkEvent::Enter(NodeOrToken::Node(node)) => Some(node),
            _ => None,
        });
        Some(Around { ids: nodes.filter_map(id).collect(), tree, body, functions, hidden })
    }

    /// Whether the edit that made `self` into `new` changed nothing outside the body.
    pub fn is_as_before(&self, db: &RootDatabase, new: &Around) -> bool {
        let shape = |a: &Around| {
            outside(a.tree.syntax_node(), a.body).map(|e| match e {
                WalkEvent::Enter(NodeOrToken::Token(t)) => (t.kind(), Some(t.text().to_owned())),
                WalkEvent::Enter(e) => (e.kind(), None),
                WalkEvent::Leave(e) => (e.kind(), None),
            })
        };
        self.functions == new.functions
            && self.ids == new.ids
            && self.hidden.len() == new.hidden.len()
            && self.hidden.iter().zip(&new.hidden).all(|((i, a), (j, b))| i == j && same_to_the_solver(db, a.as_ref(), b.as_ref()))
            && shape(self).eq(shape(new))
    }
}

type Event = WalkEvent<ra_ap_syntax::SyntaxElement>;

/// A walk over the file that leaves out what is in `body`.
fn outside(root: SyntaxNode, body: TextRange) -> impl Iterator<Item = Event> {
    let mut walk = root.preorder_with_tokens();
    std::iter::from_fn(move || {
        let event = walk.next()?;
        if let WalkEvent::Enter(NodeOrToken::Node(node)) = &event
            && node.kind() == SyntaxKind::STMT_LIST
            && node.text_range().start() == body.start()
        {
            walk.skip_subtree();
        }
        Some(event)
    })
}

/// `#![cfg(..)]` at the top of a body is the function's own, and an exported macro is the crate's.
fn attributes_reach_out(body: &ast::StmtList) -> bool {
    let inner = |e: NodeOrToken<SyntaxNode, ra_ap_syntax::SyntaxToken>| match e {
        NodeOrToken::Node(n) => ast::Attr::cast(n).is_some_and(|a| a.excl_token().is_some()),
        NodeOrToken::Token(t) => t.kind() == SyntaxKind::COMMENT && (t.text().starts_with("//!") || t.text().starts_with("/*!")),
    };
    body.syntax().children_with_tokens().any(inner) || body.syntax().text().to_string().contains("macro_export")
}

/// `type X = impl Trait;` beside the function: its body may say what that is.
fn may_define_an_associated_type(f: &ast::Fn) -> bool {
    let Some(items) = f.syntax().parent().and_then(ast::AssocItemList::cast) else { return false };
    let aliases = items.syntax().children().filter(|n| n.kind() == SyntaxKind::TYPE_ALIAS);
    aliases.flat_map(|n| n.descendants()).any(|n| n.kind() == SyntaxKind::IMPL_TRAIT_TYPE)
}

/// Where in `file` the function is written, if nothing but built-in attributes stands between.
fn written_at(db: &RootDatabase, f: FunctionId, file: FileId) -> Option<(FileId, TextRange)> {
    let id = f.lookup(db).id;
    if id.file_id.original_file(db).file_id(db) != file {
        return None;
    }
    let (mut at, mut range) = (id.file_id, None);
    while let Some(call) = at.macro_file() {
        let loc = call.loc(db);
        if !matches!(loc.def.kind, MacroDefKind::BuiltInAttr(..)) {
            return None;
        }
        let item = loc.to_node_item(db);
        (at, range) = (item.file_id, Some(item.value.syntax().text_range()));
    }
    Some((file, range.unwrap_or_else(|| id.to_range(db))))
}

/// Whether the solver gives the same answers for both. A closure's or a future's id holds its place in the body, which
/// moves with the edit; the solver reads its owner, its kind and its arguments (signature and captured types).
fn same_to_the_solver<'db>(db: &'db RootDatabase, a: Ty<'db>, b: Ty<'db>) -> bool {
    // The same constant in a type can have a new value: it may be an expression of the body.
    if a.has_type_flags(TypeFlags::HAS_CT_PROJECTION) || b.has_type_flags(TypeFlags::HAS_CT_PROJECTION) {
        return false;
    }
    let id = |c: InternedClosure<'db>| (c.owner, c.kind);
    let args = |a: GenericArgs<'db>, b: GenericArgs<'db>| {
        let same = |(a, b): (hir_ty::next_solver::GenericArg<'db>, hir_ty::next_solver::GenericArg<'db>)| match (a.ty(), b.ty()) {
            (Some(a), Some(b)) => same_to_the_solver(db, a, b),
            _ => a == b,
        };
        a.iter().count() == b.iter().count() && a.iter().zip(b.iter()).all(same)
    };
    a == b
        || match (a.kind(), b.kind()) {
            (TyKind::Closure(x, xs), TyKind::Closure(y, ys)) => id(x.0.loc(db)) == id(y.0.loc(db)) && args(xs, ys),
            (TyKind::Coroutine(x, xs), TyKind::Coroutine(y, ys)) => id(x.0.loc(db)) == id(y.0.loc(db)) && args(xs, ys),
            (TyKind::CoroutineClosure(x, xs), TyKind::CoroutineClosure(y, ys)) => id(x.0.loc(db)) == id(y.0.loc(db)) && args(xs, ys),
            (TyKind::Adt(x, xs), TyKind::Adt(y, ys)) => x == y && args(xs, ys),
            (TyKind::Tuple(xs), TyKind::Tuple(ys)) => {
                xs.iter().count() == ys.iter().count() && xs.iter().zip(ys.iter()).all(|(a, b)| same_to_the_solver(db, a, b))
            }
            _ => false,
        }
}

/// The files that macros read, by the crate that expanded them: every `include!`, `include_str!` and `include_bytes!` that
/// rust-analyzer has expanded, however it was written, is in its table of macro calls with the path it came to. Not a
/// search of the text. A call that it hasn't expanded has read nothing yet, so ask after a crate was linted whole.
pub fn included(db: &RootDatabase) -> HashMap<Crate, Vec<FileId>> {
    let calls = MacroCallId::entries(db.zalsa()).map(|entry| MacroCallId::from_id(entry.key_index()));
    let mut read: HashMap<Crate, Vec<FileId>> = HashMap::new();
    for call in calls.filter(|call| call.is_include_like_macro(db)) {
        let loc = call.loc(db);
        // Without one this is the call's argument on its own, which reads nothing.
        let MacroCallKind::FnLike { eager: Some(_), .. } = &loc.kind else { continue };
        let file = match include_input_to_file_id(db, call, &call.macro_arg_considering_derives(db, &loc.kind).0) {
            Ok(read) => read.file_id(db),
            // No such file, or the one the call is in.
            Err(_) => loc.kind.file_id().original_file_respecting_includes(db).file_id(db),
        };
        read.entry(loc.krate).or_default().push(file);
    }
    for files in read.values_mut() {
        files.sort_unstable();
        files.dedup();
    }
    read
}

fn source_roots(db: &RootDatabase) -> Vec<SourceRoot> {
    let roots = LocalRoots::get(db).roots(db).len() + LibraryRoots::get(db).roots(db).len();
    (0..roots).map(|i| SourceRoot::clone(&db.source_root(SourceRootId(i.try_into().expect("a root's id"))).source_root(db))).collect()
}

/// Puts the packages whose files are `ours` into one source root. rust-analyzer makes one for each package and doesn't
/// follow a path out of it, so a `#[path]` or an `include!` of another package's file would be no file.
pub fn one_source_root(db: &mut RootDatabase, ours: impl Fn(FileId) -> bool) {
    let (ours, mut roots): (Vec<_>, Vec<_>) = source_roots(db).into_iter().partition(|r| !r.is_library && r.iter().any(&ours));
    let mut files = FileSet::default();
    for root in &ours {
        for file in root.iter() {
            files.insert(file, root.path_for_file(&file).expect("a file of the root").clone());
        }
    }
    roots.push(SourceRoot::new_local(files));
    let mut change = FileChange::default();
    change.set_roots(roots);
    change.apply(db);
}

/// A new database with the same files, crates and procedural macros and nothing computed, and each crate's new id.
pub fn fresh(old: &RootDatabase) -> (RootDatabase, HashMap<Crate, Crate>) {
    let mut change = FileChange::default();
    let roots = source_roots(old);
    for file in roots.iter().flat_map(|root| root.iter()) {
        change.change_file(file, Some(old.file_text(file).text(old).to_string()));
    }
    change.set_roots(roots);

    let mut graph = CrateGraphBuilder::default();
    let mut ids = HashMap::new();
    // In `all_crates` a crate comes after its dependencies.
    for &krate in all_crates(old).iter() {
        let (data, extra) = (krate.data(old), krate.extra_data(old));
        let attribute = |a: &str| a.strip_prefix("#![").and_then(|a| a.strip_suffix(']')).expect("an inner attribute").to_owned();
        let id = graph.add_crate_root(
            data.root_file_id,
            data.edition,
            extra.display_name.clone(),
            extra.version.clone(),
            krate.cfg_options(old).clone(),
            extra.potential_cfg_options.clone(),
            krate.env(old).clone(),
            data.origin.clone(),
            data.crate_attrs.iter().map(|a| attribute(a)).collect(),
            data.target_kind,
            data.proc_macro_cwd.clone(),
            krate.workspace_data(old).clone(),
        );
        for dep in &data.dependencies {
            let dep = DependencyBuilder::with_prelude(dep.name.clone(), ids[&dep.crate_id], dep.is_prelude(), dep.is_sysroot());
            graph.add_dep(id, dep).expect("the old graph has no cycle");
        }
        ids.insert(krate, id);
    }
    change.set_crate_graph(graph);

    let mut db = RootDatabase::new(None);
    db.enable_proc_attr_macros();
    let built = change.apply(&mut db).expect("a crate graph was set");
    let ids: HashMap<Crate, Crate> = ids.into_iter().map(|(old, id)| (old, built[&id])).collect();
    let macros = ProcMacros::get(old).by_crate(old).iter().map(|(krate, macros)| (ids[krate], macros.clone())).collect();
    ProcMacros::get(&db).set_by_crate(&mut db).with_durability(Durability::HIGH).to(macros);
    (db, ids)
}
