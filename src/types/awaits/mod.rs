//! `await_holding_lock` and `await_holding_refcell_ref`, by the rules of clippy 1.100.1's `await_holding_invalid.rs`: a guard of a lock
//! or of a `RefCell` that a future keeps while it waits.
//!
//! Clippy asks rustc what the future keeps (`mir_coroutine_witnesses`), which rust-analyzer doesn't answer: it lowers no `.await`.
//! - `lower`: the control flow of an `async` body, with what makes, moves, borrows and ends its guards, as rustc's MIR has it;
//! - `scopes`: which temporaries live as long as a variable;
//! - `flow`: which of them are kept at an `.await`.

mod flow;
mod lower;
mod scopes;

use super::bodies::{Site, Verdict, attrs, in_file, is_unknown, item_of, written};
use super::disallowed::Paths;
use super::made::{Made, Of, is_core, is_std};
use super::spans::{expression, without_parens};
use crate::Lint;
use lower::{Context, Lowering, Origin};
use ra_ap_hir_def::hir::{ClosureKind, CoroutineKind, CoroutineSource, Expr, ExprId};
use ra_ap_hir_def::signatures::StructSignature;
use ra_ap_hir_def::{AdtId, HasModule, StructId};
use ra_ap_hir_expand::InFile;
use ra_ap_hir_ty::db::HirDatabase;
use ra_ap_hir_ty::next_solver::infer::DbInternerInferExt;
use ra_ap_hir_ty::next_solver::{DbInterner, Ty, TypingMode};
use ra_ap_ide_db::RootDatabase;

use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, TextRange, TextSize};
use ra_ap_vfs::FileId;

/// The lints that are answered here.
pub(super) const LINTS: [Lint; 2] = [Lint::AwaitHoldingLock, Lint::AwaitHoldingRefcellRef];

const LOCK: &str = "this `MutexGuard` is held across an await point";
const REFCELL: &str = "this `RefCell` reference is held across an await point";

/// What one body gives.
#[derive(Default)]
pub(super) struct Found {
    pub(super) sites: Vec<(FileId, Site)>,
    pub(super) made: Vec<(FileId, Made)>,
    /// The `await` of each that was read.
    pub(super) looked_at: Vec<(FileId, TextSize)>,
    pub(super) inferred: bool,
}

/// What the lints of [`LINTS`] among `lints` say of the body `of`.
pub(super) fn read(of: &Of<'_>, lints: &[Lint]) -> Found {
    let mut out = Found::default();
    let lints: Vec<Lint> = LINTS.into_iter().filter(|lint| lints.contains(lint)).collect();
    if lints.is_empty() {
        return out;
    }
    let mut waits = false;
    for (id, expr) in of.body.exprs() {
        if matches!(expr, Expr::Await { .. }) {
            waits = true;
            out.looked_at.extend(keyword_of(of, id));
        }
    }
    if !waits {
        return out;
    }
    for (id, expr) in of.body.exprs() {
        if let Expr::Closure { body, closure_kind: ClosureKind::Coroutine { kind: CoroutineKind::Async, source }, .. } = expr {
            out.inferred = true;
            of_body(of, &lints, (id, *body, *source), &mut out);
        }
    }
    out
}

/// Where the `await` of `expr` is written, if a file has it.
fn keyword_of(of: &Of<'_>, expr: ExprId) -> Option<(FileId, TextSize)> {
    let source = of.map.expr_syntax(expr).ok()?;
    let node = source.value.syntax_node_ptr().to_node(&source.file_id.parse_or_expand(of.db));
    let mut tokens = node.children_with_tokens().filter_map(NodeOrToken::into_token);
    let keyword = tokens.find(|t| t.kind() == SyntaxKind::AWAIT_KW)?;
    let at = InFile::new(source.file_id, keyword).original_file_range_opt(of.db)?;
    Some((at.file_id.file_id(of.db), at.range.start()))
}

/// Puts in `out` what the `async` body `root`, all of `coroutine`, holds while it waits.
fn of_body(of: &Of<'_>, lints: &[Lint], (coroutine, root, source): (ExprId, ExprId, CoroutineSource), out: &mut Found) {
    let Some(infer) = of.infer(coroutine) else { return };
    let (db, krate) = (of.db, of.def.krate(of.db));
    let context = Context {
        db,
        def: of.def,
        body: of.body,
        map: of.map,
        infer,
        types: &DbInterner::new_with(db, krate).infer_ctxt().build(TypingMode::PostAnalysis),
        env: db.trait_environment(of.def.generic_def(db)),
        module: of.def.module(db),
        edition: krate.data(db).edition,
        follows: &|ty| is_unknown(ty) || guard(db, ty).is_some(),
    };
    let lowered = Lowering::of(context, root, source != CoroutineSource::Block);
    let held = lowered.flow.held(lowered.locals.len());
    let kept = lowered.locals.iter().zip(held).filter_map(|(local, held)| held.then_some(*local));
    // The body has the levels, and not what it holds.
    let around = body_of(of, coroutine);
    let within = around.as_ref().map_or_else(|| written(db, of.def), |node| in_file(db, node.file_id, node.value.text_range()));
    let attrs = around.or_else(|| item_of(db, of.def)).map_or_else(Vec::new, |node| attrs(db, node));
    for (origin, ty) in kept {
        let known = guard(db, ty);
        for lint in lints.iter().copied().filter(|lint| known.is_none_or(|known| known == *lint)) {
            let message = known.map(|lint| if lint == Lint::AwaitHoldingLock { LOCK } else { REFCELL });
            let place = place_of(of, origin);
            match place {
                Some(((file, range), false)) if file == within.0 => {
                    let verdict = message.map_or(Verdict::Unknown, Verdict::Fires);
                    let attrs = attrs.clone();
                    let (key, within) = (range.end(), Some(within.1));
                    out.sites.push((
                        file,
                        Site {
                            lint,
                            range,
                            key,
                            verdict,
                            allowing: None,
                            within,
                            constant: false,
                            attrs,
                            of_crate: false,
                            paths: Paths::default(),
                        },
                    ));
                }
                _ => out.made.push((
                    within.0,
                    Made {
                        lint,
                        at: place.map(|(at, _)| at),
                        message: message.map(Into::into),
                        since: 0,
                        call: within.1,
                        constant: false,
                        attrs: attrs.clone(),
                        of_crate: false,
                        paths: Paths::default(),
                    },
                )),
            }
        }
    }
}

/// The syntax of an `async` block or closure. None for a function's body, which its item has.
fn body_of(of: &Of<'_>, coroutine: ExprId) -> Option<InFile<SyntaxNode>> {
    let closure = || {
        let mut closures = of.body.exprs().filter_map(|(id, expr)| match expr {
            Expr::Closure { body, closure_kind: ClosureKind::CoroutineClosure(_), .. } if *body == coroutine => Some(id),
            _ => None,
        });
        of.map.expr_syntax(closures.next()?).ok()
    };
    let source = of.map.expr_syntax(coroutine).ok().or_else(closure)?;
    Some(source.map(|ptr| ptr.syntax_node_ptr().to_node(&source.file_id.parse_or_expand(of.db))))
}

/// Where rustc has the local from `origin`, and whether a macro's definition has it.
fn place_of(of: &Of<'_>, origin: Origin) -> Option<((FileId, TextRange), bool)> {
    let source = match origin {
        Origin::Variable(pat) => of.map.pat_syntax(pat).ok()?,
        Origin::Temporary(expr) => of.map.expr_syntax(expr).ok()?,
    };
    let node = source.map(|ptr| ptr.syntax_node_ptr().to_node(&source.file_id.parse_or_expand(of.db)));
    match origin {
        Origin::Variable(_) => without_parens(of.db, of.spans, &node),
        Origin::Temporary(_) => expression(of.db, of.spans, &node),
    }
}

/// The lint that a value of the type `ty` is for: a guard of std's locks or of `lock_api`'s, which `parking_lot` has, or of a `RefCell`.
fn guard(db: &RootDatabase, ty: Ty<'_>) -> Option<Lint> {
    let Some((AdtId::StructId(of), _)) = ty.as_adt() else { return None };
    let name = &StructSignature::of(db, of).name;
    match name.as_str() {
        "MutexGuard" if is_in(db, of, "mutex") => Some(Lint::AwaitHoldingLock),
        "RwLockReadGuard" | "RwLockWriteGuard" if is_in(db, of, "rwlock") => Some(Lint::AwaitHoldingLock),
        "Ref" | "RefMut" if is_core(db, of.krate(db)) && names_of(db, of) == ["cell"] => Some(Lint::AwaitHoldingRefcellRef),
        _ => None,
    }
}

/// Whether `of` is in the module `name` of `lock_api`, or in that of std's locks that can be poisoned: clippy has no name for the others.
fn is_in(db: &RootDatabase, of: StructId, name: &str) -> bool {
    let krate = of.krate(db);
    let is_lock_api = || krate.extra_data(db).display_name.as_ref().is_some_and(|n| n.crate_name().as_str() == "lock_api");
    let names = names_of(db, of);
    if is_std(db, krate) { names == [name, "poison", "sync"] } else { names == [name] && is_lock_api() }
}

/// The modules that `of` is in, innermost first.
fn names_of(db: &RootDatabase, of: StructId) -> Vec<String> {
    let modules = std::iter::successors(Some(of.module(db)), |module| module.containing_module(db));
    modules.filter_map(|module| Some(module.name(db)?.as_str().to_owned())).collect()
}
