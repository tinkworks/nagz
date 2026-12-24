//! nagz#9's question, measured on the spike's engine: how much of `unwrap_used` and `unused_must_use` can a table of
//! signatures answer, with no inference at lint time?
//!
//! The table is built once from rust-analyzer's database, from item signatures only (no function body is inferred):
//! every function and method of every crate the workspace sees, by name, with whether it is `#[must_use]` and what
//! its return type is (`Option`, `Result`, another must-use type, `()`, something else, or a type parameter). A
//! lint then reads only the syntax of the change and looks names up:
//!
//! - `unused_must_use` on `f(..);` and `x.m(..);`: every function or method of that name agrees that the value is
//!   must-use (report), or that it isn't (silent); when they disagree the answer is unknown and nothing is said.
//! - `unwrap_used` on `<call>.unwrap()`: the receiver is a call whose candidates all return `Option` or `Result`
//!   (report) or none do (silent); any other receiver (a variable, a field, an index) is unknown.
//!
//! What it can't see: a macro's expansion (the syntax tier's limit), and any receiver whose type only inference knows.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::time::Instant;

use hir::{AsAssocItem, Semantics};
use ide_db::RootDatabase;
use ra_ap_hir as hir;
use ra_ap_hir_def as hir_def;
use ra_ap_ide_db as ide_db;
use ra_ap_syntax::{AstNode, SyntaxNode, ast};
use ra_ap_vfs::{FileId, Vfs};

use crate::Finding;

/// What a function's return value is, for these two lints.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ret {
    Option,
    Result,
    /// Another type or trait marked `#[must_use]`.
    MustUse,
    Unit,
    Other,
    /// A type parameter or something the table can't name: unknown until called.
    Param,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Sig {
    pub must_use: bool,
    pub ret: Ret,
}

impl Sig {
    fn value_must_use(self) -> Option<bool> {
        match self.ret {
            _ if self.must_use => Some(true),
            Ret::Result | Ret::MustUse => Some(true),
            Ret::Param => None,
            Ret::Option | Ret::Unit | Ret::Other => Some(false),
        }
    }
}

#[derive(Default)]
pub struct Index {
    /// Free functions and associated functions by their name, methods (with `self`) by theirs.
    pub fns: HashMap<String, Vec<Sig>>,
    pub methods: HashMap<String, Vec<Sig>>,
}

fn is_must_use(db: &RootDatabase, owner: hir_def::AttrDefId) -> bool {
    hir_def::attrs::AttrFlags::query(db, owner).contains(hir_def::attrs::AttrFlags::IS_MUST_USE)
}

fn classify(db: &RootDatabase, ty: &hir::Type<'_>) -> Ret {
    if ty.is_unit() || ty.is_never() {
        return Ret::Unit;
    }
    if ty.as_type_param(db).is_some() || ty.is_unknown() {
        return Ret::Param;
    }
    if let Some(adt) = ty.as_adt() {
        let name = adt.name(db);
        let core = adt.module(db).krate(db).display_name(db).is_some_and(|n| n.to_string() == "core");
        if core && name.as_str() == "Option" {
            return Ret::Option;
        }
        if core && name.as_str() == "Result" {
            return Ret::Result;
        }
        return if is_must_use(db, hir_def::AdtId::from(adt).into()) { Ret::MustUse } else { Ret::Other };
    }
    if let Some(mut traits) = ty.as_impl_traits(db) {
        return if traits.any(|t| is_must_use(db, hir_def::TraitId::from(t).into())) { Ret::MustUse } else { Ret::Other };
    }
    Ret::Other
}

fn add(db: &RootDatabase, index: &mut Index, f: hir::Function) {
    let Ok(id) = hir_def::FunctionId::try_from(f) else { return };
    let mut must_use = is_must_use(db, id.into());
    if !must_use
        && let Some(t) = f.as_assoc_item(db).and_then(|a| a.implemented_trait(db))
        && let Some(decl) = t.function(db, f.name(db))
        && let Ok(did) = hir_def::FunctionId::try_from(decl)
    {
        must_use = is_must_use(db, did.into());
    }
    let sig = Sig { must_use, ret: classify(db, &f.ret_type(db)) };
    let name = f.name(db).as_str().to_owned();
    let map = if f.has_self_param(db) { &mut index.methods } else { &mut index.fns };
    let list = map.entry(name).or_default();
    if !list.contains(&sig) {
        list.push(sig);
    }
}

/// Every function of every crate: signatures only.
pub fn build(db: &RootDatabase) -> Index {
    let mut index = Index::default();
    for krate in hir::Crate::all(db) {
        for module in krate.modules(db) {
            for def in module.declarations(db) {
                match def {
                    hir::ModuleDef::Function(f) => add(db, &mut index, f),
                    hir::ModuleDef::Trait(t) => {
                        for item in t.items(db) {
                            if let hir::AssocItem::Function(f) = item {
                                add(db, &mut index, f);
                            }
                        }
                    }
                    _ => {}
                }
            }
            for imp in module.impl_defs(db) {
                for item in imp.items(db) {
                    if let hir::AssocItem::Function(f) = item {
                        add(db, &mut index, f);
                    }
                }
            }
        }
    }
    index
}

/// The answer of every candidate, or `None` when they disagree or there is none.
fn agree(sigs: Option<&Vec<Sig>>, ask: impl Fn(Sig) -> Option<bool>) -> Option<bool> {
    let sigs = sigs?;
    let mut answer = None;
    for &s in sigs {
        let a = ask(s)?;
        if answer.is_some_and(|b| b != a) {
            return None;
        }
        answer = Some(a);
    }
    answer
}

fn callee<'i>(index: &'i Index, expr: &ast::Expr) -> Option<&'i Vec<Sig>> {
    match expr {
        ast::Expr::MethodCallExpr(m) => index.methods.get(m.name_ref()?.text()),
        ast::Expr::CallExpr(c) => match c.expr()? {
            ast::Expr::PathExpr(p) => {
                let name = p.path()?.segment()?.name_ref()?.text().to_string();
                // `Type::method(x)` may name a method too.
                index.fns.get(&name).or_else(|| index.methods.get(&name))
            }
            _ => None,
        },
        _ => None,
    }
}

pub struct Counts {
    pub unknown_must_use: usize,
    pub unknown_unwrap: usize,
}

/// Lint `files` with the table and syntax only. Findings go through the spike's `report`, so the lint levels are
/// the same as the inference engine's.
pub fn lint(
    sema: &Semantics<'_, RootDatabase>,
    index: &Index,
    vfs: &Vfs,
    root: &Path,
    files: &[FileId],
    found: &mut BTreeSet<Finding>,
) -> Counts {
    let mut counts = Counts { unknown_must_use: 0, unknown_unwrap: 0 };
    for &file in files {
        if sema.file_to_module_def(file).is_none() {
            continue;
        }
        let tree = sema.parse_guess_edition(file);
        for node in tree.syntax().descendants() {
            if let Some(stmt) = ast::ExprStmt::cast(node.clone()) {
                let (Some(expr), Some(_)) = (stmt.expr(), stmt.semicolon_token()) else { continue };
                if !matches!(expr, ast::Expr::MethodCallExpr(_) | ast::Expr::CallExpr(_)) {
                    continue;
                }
                match agree(callee(index, &expr), Sig::value_must_use) {
                    Some(true) => report(sema, expr.syntax(), "unused_must_use", "unused value that must be used".into(), found, vfs, root),
                    Some(false) => {}
                    None => counts.unknown_must_use += 1,
                }
            } else if let Some(call) = ast::MethodCallExpr::cast(node.clone()) {
                if !call.name_ref().is_some_and(|n| n.text() == "unwrap" || n.text() == "unwrap_err") {
                    continue;
                }
                let Some(receiver) = call.receiver() else { continue };
                let wraps = |s: Sig| match s.ret {
                    Ret::Option | Ret::Result => Some(true),
                    Ret::Param => None,
                    _ => Some(false),
                };
                match agree(callee(index, &receiver), wraps) {
                    Some(true) => report(sema, call.syntax(), "clippy::unwrap_used", "used `unwrap()`".into(), found, vfs, root),
                    Some(false) => {}
                    None => counts.unknown_unwrap += 1,
                }
            }
        }
    }
    counts
}

/// Build the table, time it, and say how large it is written out one line per signature.
pub fn build_timed(db: &RootDatabase) -> Index {
    let t = Instant::now();
    let index = build(db);
    let lines: usize = index.fns.values().chain(index.methods.values()).map(Vec::len).sum();
    let bytes: usize = index.fns.iter().chain(index.methods.iter()).map(|(n, v)| (n.len() + 4) * v.len()).sum();
    eprintln!(
        "nagz-hir: index {:.2} s, {} names, {lines} signatures, about {} KB written out",
        t.elapsed().as_secs_f64(),
        index.fns.len() + index.methods.len(),
        bytes / 1024
    );
    index
}

pub fn report(
    sema: &Semantics<'_, RootDatabase>,
    node: &SyntaxNode,
    lint: &'static str,
    message: String,
    found: &mut BTreeSet<Finding>,
    vfs: &Vfs,
    root: &Path,
) {
    // rustc reports a must-use value a local macro's own definition drops at the macro call; clippy skips what a
    // macro produces.
    let range = if lint == "unused_must_use" { Some(sema.original_range(node)) } else { sema.original_range_opt(node) };
    let Some(mut range) = range else { return };
    // An expression's outer attributes (`#[cfg(unix)] call();`) are part of its node; rustc's span starts after them.
    if range.range == node.text_range()
        && let Some(first) = node.children_with_tokens().find(|e| {
            !matches!(
                e.kind(),
                ra_ap_syntax::SyntaxKind::ATTR
                    | ra_ap_syntax::SyntaxKind::WHITESPACE
                    | ra_ap_syntax::SyntaxKind::COMMENT
                    | ra_ap_syntax::SyntaxKind::DOC_COMMENT
            )
        })
    {
        range.range = ra_ap_syntax::TextRange::new(first.text_range().start(), range.range.end());
    }
    if allowed(sema, range, lint) {
        return;
    }
    let path = vfs.file_path(range.file_id.file_id(sema.db));
    let Some(path) = path.as_path() else { return };
    let path: &Path = path.as_ref();
    let Ok(rel) = path.strip_prefix(root) else { return };
    let Ok(text) = std::fs::read_to_string(path) else { return };
    let offset = usize::from(range.range.start());
    let before = &text[..offset];
    let line = before.matches('\n').count() + 1;
    let col = offset - before.rfind('\n').map_or(0, |i| i + 1) + 1;
    found.insert((rel.display().to_string(), line as u32, col as u32, lint, message));
}

/// What the attributes say about `lint` from the node at `range` outward: through its items, its file, and the `mod`
/// declarations that reach the file. The innermost attribute naming the lint decides; `cfg_attr(test, ...)` counts
/// only inside test-only code.
fn allowed(sema: &Semantics<'_, RootDatabase>, range: hir::FileRange, lint: &str) -> bool {
    let db = sema.db;
    let file = range.file_id.file_id(db);
    let tree = sema.parse_guess_edition(file);
    let Some(start) = tree.syntax().covering_element(range.range).ancestors().next() else { return false };
    let mut chain: Vec<SyntaxNode> = start.ancestors().collect();
    let mut module = sema.file_to_module_def(file);
    while let Some(m) = module {
        if let Some(decl) = m.declaration_source(db) {
            chain.extend(decl.value.syntax().ancestors());
        }
        module = m.parent(db);
    }
    let in_test = chain.iter().any(|n| {
        ast::AnyHasAttrs::cast(n.clone()).is_some_and(|a| {
            ast::HasAttrs::attrs(&a).any(|at| {
                let t = at.syntax().text().to_string().replace(' ', "");
                t.contains("cfg(test)") || t == "#[test]" || t.ends_with("::test]")
            })
        })
    });
    for n in &chain {
        let Some(owner) = ast::AnyHasAttrs::cast(n.clone()) else { continue };
        for at in ast::HasAttrs::attrs(&owner) {
            let t = at.syntax().text().to_string().replace([' ', '\n'], "");
            if !t.contains(lint) {
                continue;
            }
            let body = t.trim_start_matches("#!").trim_start_matches('#').trim_start_matches('[');
            let body = if let Some(rest) = body.strip_prefix("cfg_attr(test,") {
                if !in_test {
                    continue;
                }
                rest
            } else {
                body
            };
            if body.starts_with("allow(") || body.starts_with("expect(") {
                return true;
            }
            if body.starts_with("warn(") || body.starts_with("deny(") || body.starts_with("forbid(") {
                return false;
            }
        }
    }
    false
}
