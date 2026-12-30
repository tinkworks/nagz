//! Where an item has code: in its body, or in the constants of the types in its head or its fields, as `[u8; 1 + 2]`. rust-analyzer
//! keeps each apart, and infers each of those constants alone.

use ra_ap_hir_def::expr_store::ExpressionStore;
use ra_ap_hir_def::hir::ExprId;
use ra_ap_hir_def::signatures::FunctionSignature;
use ra_ap_hir_def::{DefWithBodyId, ExpressionStoreOwnerId, FunctionId};
use ra_ap_hir_ty::InferenceResult;
use ra_ap_hir_ty::db::{AnonConstId, HirDatabase};
use ra_ap_ide_db::RootDatabase;

/// What was inferred with `expr`, which `def` has in `store`: the types of the body, or those of the constant in a type. None when
/// rust-analyzer infers nothing for that one.
pub(super) fn infer<'db>(
    db: &'db RootDatabase,
    def: ExpressionStoreOwnerId,
    store: &ExpressionStore,
    expr: ExprId,
) -> Option<&'db InferenceResult<'db>> {
    let constants: Vec<AnonConstId<'db>> = match def {
        ExpressionStoreOwnerId::Body(def) => return Some(InferenceResult::of(db, def)),
        ExpressionStoreOwnerId::Signature(def) => AnonConstId::all_from_signature(db, def).collect(),
        ExpressionStoreOwnerId::VariantFields(def) => db.field_types_with_diagnostics(def).defined_anon_consts().to_vec(),
    };
    let root = store.find_root_for_expr(expr);
    let of = constants.into_iter().find(|of| of.loc(db).owner == def && of.loc(db).expr == root)?;
    Some(InferenceResult::of(db, of))
}

/// The function whose body `def` is.
pub(super) fn function(def: ExpressionStoreOwnerId) -> Option<FunctionId> {
    match def {
        ExpressionStoreOwnerId::Body(DefWithBodyId::FunctionId(f)) => Some(f),
        _ => None,
    }
}

/// Whether `def` only runs, or may run, when a constant is computed.
pub(super) fn is_const(db: &RootDatabase, def: ExpressionStoreOwnerId) -> bool {
    function(def).is_none_or(|f| FunctionSignature::of(db, f).is_const())
}
