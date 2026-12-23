//! What the types of a workspace say of its calls of `unwrap`, `expect` and their `_err` forms, by the rules of clippy's
//! `methods/unwrap_expect_used.rs` (1.100.0).
//!
//! Inference is the dear part, so a body gets there only when it may have something to find: its text has one of the names,
//! and then so has its lowered code, at a place that is written in a file and not made by a macro.
//!
//! One database answers once here and nothing is edited, so the solver cache of rust-analyzer that loses a dependency
//! (`spike/hir/README.md`, "rust-analyzer loses a dependency") changes no answer: that needs an edit.

use crate::modtree::attr_text;
use crate::{Lint, source};
use ra_ap_hir as hir;
use ra_ap_hir_def::expr_store::{Body, ExpressionStore, StoreVisitor, path::Path as HirPath};
use ra_ap_hir_def::hir::{Expr, ExprId, PatId};
use ra_ap_hir_def::nameres::diagnostics::DefDiagnosticKind;
use ra_ap_hir_def::nameres::{DefMap, crate_def_map};
use ra_ap_hir_def::signatures::FunctionSignature;
use ra_ap_hir_def::{AdtId, AssocItemId, DefWithBodyId, EnumId, HasModule, Lookup, ModuleDefId};
use ra_ap_hir_expand::{HirFileId, InFile};
use ra_ap_hir_ty::InferenceResult;
use ra_ap_hir_ty::method_resolution::CandidateId;
use ra_ap_hir_ty::next_solver::{Ty, TyKind};
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::Crate;
use ra_ap_syntax::{AstNode, Edition, SyntaxNode, TextRange};
use ra_ap_vfs::FileId;
use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};

/// What the receiver's type makes of a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// A finding, with its message.
    Fires(&'static str),
    /// The receiver is something else, or its other side can't be.
    Quiet,
    /// rust-analyzer has no type for the receiver.
    Unknown,
}

/// One call of one of the names, written in a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Site {
    pub(crate) lint: Lint,
    pub(crate) range: TextRange,
    pub(crate) verdict: Verdict,
    /// It runs only when a constant is computed.
    pub(crate) constant: bool,
    /// The attributes above it in the code that macros made of what is around it, outermost first, as [`attr_text`] gives them.
    pub(crate) attrs: Vec<String>,
}

/// The names that the two lints look for, each with its lint and whether it takes the other side of a `Result`.
pub(crate) fn named(name: &str) -> Option<(Lint, bool)> {
    match name {
        "unwrap" => Some((Lint::UnwrapUsed, false)),
        "unwrap_err" => Some((Lint::UnwrapUsed, true)),
        "expect" => Some((Lint::ExpectUsed, false)),
        "expect_err" => Some((Lint::ExpectUsed, true)),
        _ => None,
    }
}

/// Whether `text` may lead to a call of a name of one of `lints`: it has the name as a word, or includes a file.
pub(crate) fn may_call(text: &str, lints: &[Lint]) -> bool {
    let word = |c: char| c == '_' || c.is_alphanumeric();
    let has = |name: &str| {
        text.match_indices(name).any(|(at, _)| {
            let rest = &text[at + name.len()..];
            let rest = rest.strip_prefix("_err").unwrap_or(rest);
            !text[..at].ends_with(word) && !rest.starts_with(word)
        })
    };
    (lints.contains(&Lint::UnwrapUsed) && has("unwrap"))
        || (lints.contains(&Lint::ExpectUsed) && has("expect"))
        || text.contains("include!")
}

/// What one body gives.
#[derive(Default)]
struct Found {
    sites: Vec<(FileId, Site)>,
    /// What couldn't be read of it: where, and why.
    gaps: Vec<(FileId, TextRange, String)>,
    nested: Vec<DefWithBodyId>,
    inferred: bool,
}

/// What all of them give.
#[derive(Default)]
pub(crate) struct Answers {
    pub(crate) sites: HashMap<FileId, Vec<Site>>,
    pub(crate) gaps: Vec<(FileId, TextRange, String)>,
    /// The crates that have each file as a module.
    pub(crate) owners: HashMap<FileId, Vec<Crate>>,
    pub(crate) bodies: usize,
    pub(crate) inferred: usize,
}

/// Reads every body of `crates` for `lints`, on `threads` threads.
pub(crate) fn read(db: &RootDatabase, crates: &[Crate], lints: &[Lint], threads: usize) -> Answers {
    let mut out = Answers::default();
    let mut todo = Vec::new();
    for (krate, list) in crates.iter().zip(each(db, crates, threads, |db, krate| list_crate(db, *krate, lints))) {
        match list {
            Ok(List { files, defs, bodies, gaps }) => {
                for file in files {
                    out.owners.entry(file).or_default().push(*krate);
                }
                out.bodies += bodies;
                out.gaps.extend(gaps);
                todo.extend(defs);
            }
            Err(why) => {
                let why = format!("rust-analyzer panicked on the crate: {why}");
                out.gaps.push((krate.data(db).root_file_id, TextRange::default(), why));
            }
        }
    }
    while !todo.is_empty() {
        let mut nested = Vec::new();
        for (def, found) in todo.iter().zip(each(db, &todo, threads, |db, def| body(db, *def, lints))) {
            match found {
                Ok(found) => {
                    out.inferred += usize::from(found.inferred);
                    out.gaps.extend(found.gaps);
                    nested.extend(found.nested);
                    found.sites.into_iter().for_each(|(file, site)| {
                        let sites = out.sites.entry(file).or_default();
                        // A file that two crates have gives each site twice.
                        if !sites.contains(&site) {
                            sites.push(site);
                        }
                    });
                }
                Err(why) => {
                    let root = def.krate(db).data(db).root_file_id;
                    let (file, range) = catch_unwind(AssertUnwindSafe(|| written(db, *def))).unwrap_or((root, TextRange::default()));
                    out.gaps.push((file, range, format!("rust-analyzer panicked on this body: {why}")));
                }
            }
        }
        todo = nested;
    }
    out
}

/// `work` on each of `items`, on `threads` threads that each have a handle on the database; in the items' order. The error is
/// the first line of a panic's message.
fn each<T: Sync, R: Send>(
    db: &RootDatabase,
    items: &[T],
    threads: usize,
    work: impl Fn(&RootDatabase, &T) -> R + Sync,
) -> Vec<Result<R, String>> {
    /// Neighbors share the parse of their file.
    const RUN: usize = 8;
    /// Inference recurses deeply.
    const STACK: usize = 64 << 20;
    let next = AtomicUsize::new(0);
    let one = |db: RootDatabase| {
        let mut mine = Vec::new();
        hir::attach_db(&db, || {
            loop {
                let start = next.fetch_add(RUN, Ordering::Relaxed);
                let run = items.iter().enumerate().skip(start).take(RUN);
                if run.len() == 0 {
                    break;
                }
                mine.extend(run.map(|(i, item)| (i, catch_unwind(AssertUnwindSafe(|| work(&db, item))).map_err(|why| said(&*why)))));
            }
        });
        mine
    };
    let mut done: Vec<(usize, Result<R, String>)> = std::thread::scope(|scope| {
        let start = |_| {
            let db = db.clone();
            std::thread::Builder::new().stack_size(STACK).spawn_scoped(scope, || one(db)).expect("a thread")
        };
        let workers: Vec<_> = (0..threads.max(1)).map(start).collect();
        workers.into_iter().flat_map(|w| w.join().unwrap_or_else(|e| std::panic::resume_unwind(e))).collect()
    });
    done.sort_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, r)| r).collect()
}

fn said(why: &(dyn std::any::Any + Send)) -> String {
    let text = why.downcast_ref::<String>().map(String::as_str).or_else(|| why.downcast_ref::<&str>().copied());
    text.and_then(|t| t.lines().next()).unwrap_or("no message").to_owned()
}

/// The files and the bodies of one crate.
struct List {
    files: Vec<FileId>,
    /// Those that may have something to find.
    defs: Vec<DefWithBodyId>,
    /// How many there are.
    bodies: usize,
    gaps: Vec<(FileId, TextRange, String)>,
}

fn list_crate(db: &RootDatabase, krate: Crate, lints: &[Lint]) -> List {
    let map = crate_def_map(db, krate);
    let files = map.modules().map(|(_, m)| m.definition_source(db).file_id.original_file(db).file_id(db));
    let files: HashSet<FileId> = files.collect();
    let gaps = unexpanded(db, map, lints);
    let mut defs = Vec::new();
    bodies_of(db, map, &mut defs);
    let bodies = defs.len();
    let mut known: HashMap<HirFileId, bool> = HashMap::new();
    defs.retain(|&def| {
        let (file, range) = place(db, def);
        let text = || file.parse_or_expand(db).text().to_string();
        *known.entry(file).or_insert_with(|| may_call(&text(), lints))
            && may_call(&file.parse_or_expand(db).text().slice(range).to_string(), lints)
    });
    List { files: files.into_iter().collect(), defs, bodies, gaps }
}

/// The macro calls among the items of `map` that rust-analyzer can't expand and that may have a call to find.
fn unexpanded(db: &RootDatabase, map: &DefMap, lints: &[Lint]) -> Vec<(FileId, TextRange, String)> {
    let calls = map.diagnostics().iter().filter_map(|d| match &d.kind {
        DefDiagnosticKind::UnresolvedMacroCall { ast, path } => {
            Some((ast.file_id(), InFile::new(ast.file_id(), ast.erased_ast_id()).to_range(db), path))
        }
        DefDiagnosticKind::MacroError { ast, path, .. } => Some((ast.file_id, ast.to_range(db), path)),
        _ => None,
    });
    let calls = calls.filter(|(file, range, _)| may_call(&file.parse_or_expand(db).text().slice(*range).to_string(), lints));
    calls
        .map(|(file, range, path)| {
            let (file, range) = in_file(db, file, range);
            (file, range, format!("rust-analyzer can't expand the macro `{}`", path.display(db, Edition::CURRENT)))
        })
        .collect()
}

/// Where `range` of `file` is written: of what a macro made, the outermost call.
fn in_file(db: &RootDatabase, file: HirFileId, range: TextRange) -> (FileId, TextRange) {
    let at = InFile::new(file, range).original_node_file_range_rooted(db);
    (at.file_id.file_id(db), at.range)
}

/// The item of a body, where rust-analyzer has it.
fn place(db: &RootDatabase, def: DefWithBodyId) -> (HirFileId, TextRange) {
    match def {
        DefWithBodyId::FunctionId(f) => (f.lookup(db).id.file_id, f.lookup(db).id.to_range(db)),
        DefWithBodyId::ConstId(c) => (c.lookup(db).id.file_id, c.lookup(db).id.to_range(db)),
        DefWithBodyId::StaticId(s) => (s.lookup(db).id.file_id, s.lookup(db).id.to_range(db)),
        DefWithBodyId::VariantId(v) => (v.lookup(db).id.file_id, v.lookup(db).id.to_range(db)),
    }
}

fn written(db: &RootDatabase, def: DefWithBodyId) -> (FileId, TextRange) {
    let (file, range) = place(db, def);
    in_file(db, file, range)
}

/// The bodies declared in the modules of a crate, or in those of a block.
fn bodies_of(db: &RootDatabase, map: &DefMap, out: &mut Vec<DefWithBodyId>) {
    let assoc = |item: &AssocItemId, out: &mut Vec<DefWithBodyId>| match *item {
        AssocItemId::FunctionId(f) => out.push(f.into()),
        AssocItemId::ConstId(c) => out.push(c.into()),
        AssocItemId::TypeAliasId(_) => {}
    };
    for (_, module) in map.modules() {
        for item in module.scope.declarations() {
            match item {
                ModuleDefId::FunctionId(f) => out.push(f.into()),
                ModuleDefId::ConstId(c) => out.push(c.into()),
                ModuleDefId::StaticId(s) => out.push(s.into()),
                ModuleDefId::AdtId(AdtId::EnumId(e)) => {
                    out.extend(e.enum_variants(db).variants.values().map(|(v, _)| DefWithBodyId::VariantId(*v)));
                }
                ModuleDefId::TraitId(t) => t.trait_items(db).items.iter().for_each(|(_, i)| assoc(i, out)),
                _ => {}
            }
        }
        out.extend(module.scope.unnamed_consts().map(DefWithBodyId::from));
        for i in module.scope.impls() {
            i.impl_items(db).items.iter().for_each(|(_, i)| assoc(i, out));
        }
    }
}

/// Reads one body.
fn body(db: &RootDatabase, def: DefWithBodyId, lints: &[Lint]) -> Found {
    let (body, map) = Body::with_source_map(db, def);
    let mut out = Found::default();
    for (_, scope) in body.blocks(db) {
        bodies_of(db, scope, &mut out.nested);
        out.gaps.extend(unexpanded(db, scope, lints));
    }
    for (call, id) in map.expansions() {
        let node = || call.map(|ptr| ptr.to_node(&call.file_id.parse_or_expand(db)));
        if id.parse_macro_expansion(db).err.is_some() && may_call(&node().value.syntax().text().to_string(), lints) {
            let (file, range) = in_file(db, call.file_id, call.value.text_range());
            out.gaps.push((file, range, "rust-analyzer can't expand this macro call".to_owned()));
        }
    }
    let mut calls = Vec::new();
    for (id, expr) in body.exprs() {
        // The receiver, and the path that a call by path names.
        let (name, receiver, callee) = match expr {
            Expr::MethodCall { receiver, method_name, args, .. } => {
                let name = method_name.as_str();
                if args.len() != usize::from(name.starts_with("expect")) {
                    continue;
                }
                (name, *receiver, None)
            }
            Expr::Call { callee, args } => match (&body[*callee], args.first()) {
                (Expr::Path(path), Some(receiver)) => {
                    let Some(name) = last_name(path) else { continue };
                    (name, *receiver, Some(*callee))
                }
                _ => continue,
            },
            _ => continue,
        };
        let Some((lint, err)) = named(name).filter(|(lint, _)| lints.contains(lint)) else { continue };
        // One that lowering made up has no syntax.
        let Ok(source) = map.expr_syntax(id) else { continue };
        let node = source.map(|ptr| ptr.syntax_node_ptr().to_node(&source.file_id.parse_or_expand(db)));
        // Clippy looks at no expression that a macro's definition makes.
        let Some((range, _)) = node.as_ref().original_file_range_opt(db).filter(|(_, context)| context.is_root()) else { continue };
        calls.push(Call { id, lint, err, receiver, callee, file: range.file_id.file_id(db), range: range.range, attrs: attrs(db, node) });
    }
    if calls.is_empty() {
        return out;
    }
    out.inferred = true;
    let infer = InferenceResult::of(db, def);
    let runs = outside_constants(def, body);
    for Call { id, lint, err, receiver, callee, file, range, attrs } in calls {
        // By path, clippy asks for an associated function: a function `unwrap` of a module is another.
        if let Some(callee) = callee
            && !matches!(infer.assoc_resolutions_for_expr(callee), Some((CandidateId::FunctionId(f), _)) if FunctionSignature::of(db, f).name.as_str() == name_of(lint, err))
        {
            let verdict = if is_unknown(infer.expr_ty(callee)) { Verdict::Unknown } else { Verdict::Quiet };
            out.sites.push((file, Site { lint, range, verdict, constant: !runs.contains(&id), attrs }));
            continue;
        }
        let verdict = verdict(db, def, infer.expr_ty(receiver), lint, err);
        out.sites.push((file, Site { lint, range, verdict, constant: !runs.contains(&id), attrs }));
    }
    out
}

/// A call of one of the names, before its receiver has a type.
struct Call {
    id: ExprId,
    lint: Lint,
    err: bool,
    receiver: ExprId,
    callee: Option<ExprId>,
    file: FileId,
    range: TextRange,
    attrs: Vec<String>,
}

fn last_name(path: &HirPath) -> Option<&str> {
    path.segments().last().map(|s| s.name.as_str())
}

fn name_of(lint: Lint, err: bool) -> &'static str {
    match (lint, err) {
        (Lint::UnwrapUsed, false) => "unwrap",
        (Lint::UnwrapUsed, true) => "unwrap_err",
        (_, false) => "expect",
        (_, true) => "expect_err",
    }
}

fn is_unknown(ty: Ty<'_>) -> bool {
    matches!(ty.inner().internee, TyKind::Error(_) | TyKind::Infer(_))
}

/// Clippy's `check`: an `Option`, or a `Result` whose other side can be, behind any number of references.
fn verdict(db: &RootDatabase, def: DefWithBodyId, receiver: Ty<'_>, lint: Lint, err: bool) -> Verdict {
    let ty = receiver.strip_references();
    if is_unknown(ty) {
        return Verdict::Unknown;
    }
    let Some((AdtId::EnumId(e), args)) = ty.as_adt() else { return Verdict::Quiet };
    let known = ra_ap_hir_def::lang_item::lang_items(db, def.krate(db));
    // `Result` is no lang item, its variants are.
    let result: Option<EnumId> = known.ResultOk.map(|v| v.lookup(db).parent);
    if Some(e) == known.Option {
        return match (lint, err) {
            (_, true) => Verdict::Quiet,
            (Lint::UnwrapUsed, _) => Verdict::Fires("used `unwrap()` on an `Option` value"),
            _ => Verdict::Fires("used `expect()` on an `Option` value"),
        };
    }
    if Some(e) != result {
        return Verdict::Quiet;
    }
    let never = |ty: Ty<'_>| ty.is_never() || matches!(ty.as_adt(), Some((AdtId::EnumId(e), _)) if e.enum_variants(db).variants.is_empty());
    match args.types().nth(usize::from(!err)) {
        Some(other) if is_unknown(other) => Verdict::Unknown,
        Some(other) if never(other) => Verdict::Quiet,
        _ => Verdict::Fires(match (lint, err) {
            (Lint::UnwrapUsed, false) => "used `unwrap()` on a `Result` value",
            (Lint::UnwrapUsed, true) => "used `unwrap_err()` on a `Result` value",
            (_, false) => "used `expect()` on a `Result` value",
            (_, true) => "used `expect_err()` on a `Result` value",
        }),
    }
}

/// See [`Site::attrs`].
fn attrs(db: &RootDatabase, node: InFile<SyntaxNode>) -> Vec<String> {
    let made: Vec<_> = node.as_ref().ancestors_with_macros(db).take_while(|n| n.file_id.is_macro()).collect();
    made.iter().rev().flat_map(|n| source::own_attr_nodes(&n.value).map(|a| attr_text(&a)).collect::<Vec<_>>()).collect()
}

/// The expressions of a body that don't only run when a constant is computed: a constant's, a static's, a discriminant's, and
/// what is in a `const { .. }`, an array's length or a const argument. A closure there runs later, and so does a `const fn`.
fn outside_constants(def: DefWithBodyId, body: &Body) -> HashSet<ExprId> {
    struct Children<'a> {
        store: &'a ExpressionStore,
        constant: bool,
        found: Vec<(ExprId, bool)>,
    }
    impl StoreVisitor for Children<'_> {
        fn on_expr(&mut self, expr: ExprId) {
            self.found.push((expr, self.constant));
        }
        fn on_anon_const_expr(&mut self, expr: ExprId) {
            self.found.push((expr, true));
        }
        fn on_pat(&mut self, pat: PatId) {
            self.store.visit_pat_children(pat, self);
        }
    }
    let mut runs = HashSet::new();
    let mut todo = vec![(body.root_expr(), !matches!(def, DefWithBodyId::FunctionId(_)))];
    while let Some((expr, constant)) = todo.pop() {
        if !constant {
            runs.insert(expr);
        }
        let constant = constant && !matches!(body[expr], Expr::Closure { .. });
        let mut children = Children { store: body, constant, found: Vec::new() };
        body.visit_expr_children(expr, &mut children);
        todo.append(&mut children.found);
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A body that is left out has no answer, and says nothing: only one without a call of the names may be.
    #[test]
    fn a_body_is_left_out_only_without_the_names() {
        let both = [Lint::ExpectUsed, Lint::UnwrapUsed];
        for text in [
            "a.unwrap()",
            "a.unwrap_err()",
            "Option::expect(a, b)",
            "a.expect_err(b)",
            "a.unwrap_or(1).unwrap()",
            "include!(\"a.rs\")",
            "r#unwrap()",
        ] {
            assert!(may_call(text, &both), "{text}");
        }
        for text in ["", "a.unwrap_or(1)", "a.unwrap_errs()", "my_unwrap()", "expected", "a.expect_none(b)"] {
            assert!(!may_call(text, &both), "{text}");
        }
        assert!(!may_call("a.unwrap()", &[Lint::ExpectUsed]) && !may_call("a.expect(b)", &[Lint::UnwrapUsed]));
    }
}
