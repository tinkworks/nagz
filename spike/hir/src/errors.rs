//! nagz#12, experiment 2: the compile errors of a workspace as another target builds it, from rust-analyzer's
//! diagnostics. `--errors --target aarch64-apple-darwin` on Linux asks what `cargo check --target` would, without checking
//! a crate: only build scripts and proc macros are compiled, and those for the host.
//!
//! Each error is printed with rustc's code for it, at the line rustc gives (the name of the method, not the start of its
//! chain), so `scripts/errors_compare.py` can put the two side by side. Diagnostics that are no error of rustc's (code that a
//! `cfg` leaves out, style) are dropped; one that has no single code of rustc's is printed as `ra::<kind>`.
//!
//! Two things rust-analyzer's diagnostics don't do and rustc does. They say nothing of a type, a trait or the front of a
//! path that names nothing (E0433, E0425, E0405): [`paths`] looks for those, in code that no macro writes. And they go on
//! after a name that names nothing, to methods missing on the type it would have had: [`follows`] says which those are, and
//! they are counted, not printed, until the names in their module are right.

use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use hir::{AnyDiagnostic, HirDisplay, InFile, Module, Semantics};
use ide_db::RootDatabase;
use ra_ap_hir as hir;
use ra_ap_ide_db as ide_db;
use ra_ap_syntax::{AstNode, SyntaxNode, SyntaxNodePtr, TextRange, WalkEvent, ast};
use ra_ap_vfs::FileId;

use crate::Finding;

/// Where a diagnostic is: a node, whose name is looked for, or a range.
enum Place {
    Node(InFile<SyntaxNodePtr>),
    Range(InFile<TextRange>),
    /// Only the module it is in, for a kind `error` has no place for.
    Module,
}

/// What the pass found, and the modules it couldn't check because rust-analyzer panicked.
pub(crate) struct Errors {
    pub(crate) found: BTreeSet<Finding>,
    pub(crate) failed: Vec<String>,
    pub(crate) modules: usize,
    /// How many errors weren't printed since they may only follow from a name that names nothing.
    pub(crate) follow: usize,
}

/// The errors in every module of the crates whose root file `ours` names and cargo builds, on `threads` threads.
pub(crate) fn check(
    db: &RootDatabase,
    threads: usize,
    ours: &(dyn Fn(FileId) -> Option<String> + Sync),
    not_built: &dyn Fn(FileId) -> bool,
) -> Errors {
    let krates = hir::Crate::all(db).into_iter().filter(|k| ours(k.root_file(db)).is_some() && !not_built(k.root_file(db)));
    let modules: Vec<Module> = krates.flat_map(|k| k.modules(db)).collect();
    let next = AtomicUsize::new(0);
    let out = Mutex::new((BTreeSet::new(), Vec::new(), 0));
    let work = |db: &RootDatabase| {
        hir::attach_db(db, || {
            while let Some(&module) = modules.get(next.fetch_add(1, Ordering::Relaxed)) {
                let one = catch_unwind(AssertUnwindSafe(|| of_module(db, module, ours)));
                let mut out = out.lock().expect("no thread panics with the lock");
                match one {
                    Ok((found, follow)) => {
                        out.0.extend(found);
                        out.2 += follow;
                    }
                    Err(_) => {
                        let file = module.definition_source_file_id(db).original_file(db).file_id(db);
                        out.1.push(format!("a module in {}: rust-analyzer panicked", ours(file).unwrap_or_default()));
                    }
                }
            }
        });
    };
    std::thread::scope(|s| {
        for _ in 0..threads.max(1) {
            let db = db.clone();
            let thread = std::thread::Builder::new().stack_size(64 << 20);
            thread.spawn_scoped(s, move || work(&{ db })).expect("a thread");
        }
    });
    let (found, failed, follow) = out.into_inner().expect("no thread panics with the lock");
    Errors { found, failed, modules: modules.len(), follow }
}

fn of_module(db: &RootDatabase, module: Module, ours: &(dyn Fn(FileId) -> Option<String> + Sync)) -> (Vec<Finding>, usize) {
    let sema = Semantics::new(db);
    let mut all = Vec::new();
    module.diagnostics(db, &mut all, false);
    let target = module.krate(db).to_display_target(db);
    let mut errors: Vec<_> = all.iter().filter_map(|d| Some((error(db, target, d)?, follows(d)))).collect();
    errors.extend(paths(&sema, module, &all).into_iter().map(|e| (e, Follows::No)));
    let names = errors.iter().any(|((code, ..), _)| NAMES.contains(code));
    let before = errors.len();
    errors.retain(|(_, follows)| match follows {
        Follows::No => true,
        Follows::ANameHere => !names,
        Follows::Always => false,
    });
    let follow = before - errors.len();
    let placed = errors.into_iter().filter_map(|((code, place, message), _)| {
        let at = match place {
            Place::Node(node) => {
                let root = sema.parse_or_expand(node.file_id);
                let named = named(node.value.to_node(&root));
                sema.diagnostics_display_range(node.with_value(SyntaxNodePtr::new(&named)))
            }
            Place::Range(range) => sema.diagnostics_display_range_for_range(range),
            Place::Module => {
                let source = module.definition_source_file_id(db);
                sema.diagnostics_display_range_for_range(InFile::new(source, TextRange::empty(0.into())))
            }
        };
        let path = ours(at.file_id)?;
        let pos = ide_db::line_index(db, at.file_id).line_col(at.range.start());
        Some((path, pos.line + 1, pos.col + 1, code, message))
    });
    (placed.collect(), follow)
}

/// The codes of a name that names nothing.
const NAMES: [&str; 6] = ["E0405", "E0425", "E0432", "E0433", "E0463", "ra::UnresolvedMacroCall"];

/// Whether an error can be there only because a name elsewhere names nothing.
enum Follows {
    No,
    /// If there is such a name in its module: a trait that wasn't imported, a type that inference never learns.
    ANameHere,
    /// Its type isn't known, so something else is wrong first. rustc says nothing of these.
    Always,
}

fn follows(d: &AnyDiagnostic<'_>) -> Follows {
    use AnyDiagnostic as D;
    let of = |unknown: bool| if unknown { Follows::Always } else { Follows::ANameHere };
    match d {
        D::TypeMismatch(d) if d.expected.contains_unknown() || d.actual.contains_unknown() => Follows::Always,
        D::UnresolvedMethodCall(d) => of(d.receiver.contains_unknown()),
        D::UnresolvedField(d) => of(d.receiver.contains_unknown()),
        D::UnimplementedTrait(_) | D::TypeMustBeKnown(_) | D::UnresolvedAssocItem(_) => Follows::ANameHere,
        _ => Follows::No,
    }
}

/// The types, traits and qualifiers in a module's own file that name nothing, and its syntax errors. A path is blamed at
/// its first part that names nothing, and only below a module: what a type or a trait has is for inference to say.
fn paths(sema: &Semantics<'_, RootDatabase>, module: Module, all: &[AnyDiagnostic<'_>]) -> Vec<(&'static str, Place, String)> {
    let db = sema.db;
    let Some(file) = module.as_source_file_id(db) else { return Vec::new() };
    // `Semantics` reads a file as the first crate that has it does: only that crate is asked.
    if sema.file_to_module_def(file.file_id(db)) != Some(module) {
        return Vec::new();
    }
    let here = hir::HirFileId::from(file);
    let off: Vec<TextRange> = all
        .iter()
        .filter_map(|d| match d {
            AnyDiagnostic::InactiveCode(d) if d.node.file_id == here => Some(d.node.value.text_range()),
            _ => None,
        })
        .collect();
    let mut out = Vec::new();
    for e in file.parse_errors(db).into_iter().flatten() {
        out.push(("ra::syntax", Place::Range(InFile::new(here, e.range())), e.to_string()));
    }
    let mut walk = sema.parse(file).syntax().preorder();
    while let Some(event) = walk.next() {
        let WalkEvent::Enter(node) = event else { continue };
        let range = node.text_range();
        let kind = node.kind();
        let elsewhere =
            ast::Use::can_cast(kind) || ast::Attr::can_cast(kind) || ast::Visibility::can_cast(kind) || ast::MacroCall::can_cast(kind);
        if elsewhere || off.iter().any(|o| o.contains_range(range)) {
            walk.skip_subtree();
            continue;
        }
        let Some(path) = ast::Path::cast(node.clone()) else { continue };
        if path.parent_path().is_some() {
            continue;
        }
        if let Some((part, last)) = nothing(sema, &path) {
            let one = part.qualifier().is_none();
            let code = match node.parent() {
                _ if !last => "E0433",
                // Inference says this one.
                Some(p) if one && (ast::PathExpr::can_cast(p.kind()) || ast::PathPat::can_cast(p.kind())) => continue,
                Some(p) if ast::RecordExpr::can_cast(p.kind()) || ast::RecordPat::can_cast(p.kind()) => "E0422",
                Some(p) if is_trait(&p) => "E0405",
                _ => "E0425",
            };
            let segment = part.segment().map_or_else(|| part.syntax().text_range(), |s| s.syntax().text_range());
            out.push((code, Place::Range(InFile::new(here, segment)), format!("cannot find `{}`", part.syntax().text())));
        }
    }
    out
}

/// The first part of a path that names nothing, and whether it is the whole path.
fn nothing(sema: &Semantics<'_, RootDatabase>, path: &ast::Path) -> Option<(ast::Path, bool)> {
    let mut parts: Vec<ast::Path> = std::iter::successors(Some(path.clone()), ast::Path::qualifier).collect();
    parts.reverse();
    let last = parts.len() - 1;
    for (i, part) in parts.into_iter().enumerate() {
        // `<T as Trait>::`, `Self`, `crate`: never missing.
        let named = part.segment()?.name_ref()?;
        if named.Self_token().is_some() || named.text() == "Self" {
            return None;
        }
        match sema.resolve_path(&part) {
            None => return Some((part, i == last)),
            Some(hir::PathResolution::Def(hir::ModuleDef::Module(_))) => {}
            Some(_) => return None,
        }
    }
    None
}

/// Whether the type at this node is where a trait goes: a bound, or an `impl`'s trait.
fn is_trait(ty: &SyntaxNode) -> bool {
    ty.parent().is_some_and(|p| {
        ast::TypeBound::can_cast(p.kind()) || ast::Impl::cast(p).and_then(|i| i.trait_()).is_some_and(|t| t.syntax() == ty)
    })
}

/// The part of an expression rustc points at: a method's or a field's name, or a call's callee.
fn named(node: SyntaxNode) -> SyntaxNode {
    let name = |n: Option<ast::NameRef>| n.map(|n| n.syntax().clone());
    let part = if let Some(call) = ast::MethodCallExpr::cast(node.clone()) {
        name(call.name_ref())
    } else if let Some(field) = ast::FieldExpr::cast(node.clone()) {
        name(field.name_ref())
    } else if let Some(call) = ast::CallExpr::cast(node.clone()) {
        call.expr().map(|e| e.syntax().clone())
    } else {
        None
    };
    part.unwrap_or(node)
}

/// rustc's code for a diagnostic, where it is and what it says; `None` for one that isn't an error of rustc's.
fn error(db: &RootDatabase, target: hir::DisplayTarget, d: &AnyDiagnostic<'_>) -> Option<(&'static str, Place, String)> {
    use AnyDiagnostic as D;
    macro_rules! at {
        ($e:expr) => {
            Place::Node($e.clone().map(Into::into))
        };
    }
    Some(match d {
        D::InactiveCode(_)
        | D::IncorrectCase(_)
        | D::RemoveTrailingReturn(_)
        | D::RemoveUnnecessaryElse(_)
        | D::ReplaceFilterMapNextWithFindMap(_)
        | D::UnusedMustUse(_) => return None,
        D::MissingUnsafe(d) if !matches!(d.lint, hir::UnsafeLint::HardError) => return None,
        D::ElidedLifetimesInPath(d) if !d.hard_error => return None,
        D::MacroError(d) if !d.error => return None,
        D::UnresolvedImport(d) => ("E0432", at!(d.decl), "unresolved import".into()),
        D::UnresolvedExternCrate(d) => ("E0463", at!(d.decl), "can't find crate".into()),
        D::UnresolvedModule(d) => ("E0583", at!(d.decl), "file not found for module".into()),
        D::UnresolvedIdent(d) => {
            let node = d.node.clone();
            let place = match node.value.1 {
                Some(range) => Place::Range(node.with_value(range)),
                None => Place::Node(node.map(|(expr, _)| expr.into())),
            };
            ("E0425", place, "cannot find value or function in this scope".into())
        }
        D::UnresolvedMacroCall(d) => {
            let message = format!("cannot find macro `{}`", d.path.display(db, target.edition));
            ("ra::UnresolvedMacroCall", Place::Range(d.range), message)
        }
        D::MacroError(d) => ("ra::MacroError", Place::Range(d.range), d.message.clone()),
        D::UnresolvedAssocItem(d) => ("E0599", at!(d.expr_or_pat), "no such associated item".into()),
        D::UnresolvedMethodCall(d) => {
            let (name, ty) = (d.name.display(db, target.edition), d.receiver.display(db, target));
            ("E0599", at!(d.expr), format!("no method `{name}` on type `{ty}`"))
        }
        D::UnresolvedField(d) => {
            let (name, ty) = (d.name.display(db, target.edition), d.receiver.display(db, target));
            ("E0609", at!(d.expr), format!("no field `{name}` on type `{ty}`"))
        }
        D::MismatchedArgCount(d) => {
            let code = if d.is_fn_trait_call { "E0057" } else { "E0061" };
            (code, at!(d.call_expr), format!("takes {} arguments but {} were supplied", d.expected, d.found))
        }
        D::TypeMismatch(d) => {
            let (expected, actual) = (d.expected.display(db, target), d.actual.display(db, target));
            ("E0308", at!(d.expr_or_pat), format!("mismatched types: expected `{expected}`, found `{actual}`"))
        }
        D::MissingFields(d) => {
            let node: SyntaxNodePtr = d.field_list_parent.clone().into();
            ("E0063", Place::Node(InFile::new(d.file, node)), "missing fields".into())
        }
        D::NoSuchField(d) => ("E0560", at!(d.field), "no such field".into()),
        D::MissingMatchArms(d) => ("E0004", at!(d.scrutinee_expr), format!("not covered: {}", d.uncovered_patterns)),
        D::MissingUnsafe(d) => ("E0133", at!(d.node), "needs an unsafe block".into()),
        D::PrivateField(d) => ("E0616", at!(d.expr), "private field".into()),
        D::PrivateAssocItem(d) => ("E0624", at!(d.expr_or_pat), "private item".into()),
        D::UnimplementedTrait(d) => {
            let place = Place::Node(d.span.clone().map(Into::into));
            ("E0277", place, "the trait bound is not satisfied".into())
        }
        D::TypeMustBeKnown(d) => ("E0282", Place::Node(d.at_point.clone().map(Into::into)), "type annotations needed".into()),
        D::TraitImplMissingAssocItems(d) => {
            ("E0046", Place::Node(InFile::new(d.file_id, d.impl_.clone().into())), "not all trait items implemented".into())
        }
        D::TraitImplRedundantAssocItems(d) => {
            ("E0407", Place::Node(InFile::new(d.file_id, d.impl_.clone().into())), "an item the trait doesn't have".into())
        }
        // Said, with its kind, rather than left out.
        other => {
            let kind = format!("{other:?}").split(['(', ' ', '{']).next().unwrap_or_default().to_owned();
            ("ra::other", Place::Module, format!("{kind}, somewhere in this module"))
        }
    })
}
