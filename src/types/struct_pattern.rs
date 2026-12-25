//! `unneeded_struct_pattern`, ported from clippy 1.100.1's `unneeded_struct_pattern.rs`: a pattern `None {}` or `None { .. }`
//! for a variant that has no fields to name.
//!
//! It needs no type, only what the path names, which may be in another crate. Clippy asks for a path that names the variant by
//! itself: `Self::V {}` and one through an alias go by a type, and are no finding.

use super::bodies::Verdict;
use ra_ap_hir_def::attrs::AttrFlags;
use ra_ap_hir_def::expr_store::{Body, ExpressionStore};
use ra_ap_hir_def::hir::{Expr, ExprId, Pat, PatId, Statement};
use ra_ap_hir_def::item_tree::FieldsShape;
use ra_ap_hir_def::resolver::{HasResolver, Resolver, TypeNs};
use ra_ap_hir_def::{ExpressionStoreOwnerId, HasModule, VariantId};
use ra_ap_ide_db::RootDatabase;

const MESSAGE: &str = "struct pattern is not needed for a unit variant";

/// The patterns of `body` with braces and no field in them, each with its answer.
pub(super) fn patterns(db: &RootDatabase, def: ExpressionStoreOwnerId, body: &ExpressionStore) -> Vec<(PatId, Verdict)> {
    if !body.pats().any(|(_, pat)| is_bare(pat)) {
        return Vec::new();
    }
    let mut resolver = def.resolver(db);
    let mut out = Vec::new();
    // What a pattern's names mean is said by an expression beside it: one around it doesn't see what its own block declares.
    let mut look = |top: PatId, beside: ExprId| {
        body.walk_pats(top, &mut |pat| {
            if is_bare(&body[pat]) {
                let outer = resolver.update_to_inner_scope(db, def, beside);
                out.push((pat, verdict(db, def, &resolver, &body[pat])));
                resolver.reset_to_guard(outer);
            }
        });
    };
    if let ExpressionStoreOwnerId::Body(def) = def {
        let whole = Body::of(db, def);
        whole.params.iter().for_each(|param| look(param.formal, whole.root_expr()));
    }
    for (id, expr) in body.exprs() {
        match expr {
            Expr::Let { pat, expr } => look(*pat, *expr),
            Expr::Assignment { target, value } => look(*target, *value),
            Expr::Match { arms, .. } => arms.iter().for_each(|arm| look(arm.pat, arm.expr)),
            Expr::Closure { args, body: inner, .. } => args.iter().for_each(|pat| look(*pat, *inner)),
            Expr::Block { statements, .. } => {
                for statement in statements {
                    if let Statement::Let { pat, initializer, else_branch, .. } = statement {
                        look(*pat, initializer.or(*else_branch).unwrap_or(id));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn is_bare(pat: &Pat) -> bool {
    matches!(pat, Pat::Record { args, .. } if args.is_empty())
}

fn verdict(db: &RootDatabase, def: ExpressionStoreOwnerId, resolver: &Resolver<'_>, pat: &Pat) -> Verdict {
    let Pat::Record { path, .. } = pat else { return Verdict::Quiet };
    let variant = match resolver.resolve_path_in_type_ns(db, path) {
        None => return Verdict::Unknown,
        Some((TypeNs::EnumVariantId(variant), None, _)) => variant,
        Some(_) => return Verdict::Quiet,
    };
    let fields = VariantId::from(variant).fields(db);
    let bare = !matches!(fields.shape, FieldsShape::Record) && fields.fields().is_empty();
    // Another crate's may get fields later, and only braces go on matching it then.
    let may_grow = || variant.krate(db) != def.krate(db) && AttrFlags::query(db, variant.into()).contains(AttrFlags::NON_EXHAUSTIVE);
    if bare && !may_grow() { Verdict::Fires(MESSAGE) } else { Verdict::Quiet }
}
