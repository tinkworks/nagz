//! `derived_hash_with_manual_eq`, `derive_ord_xor_partial_ord` and `impl_hash_borrow_with_str_and_bytes`: traits that have to
//! agree, of which one is derived and the other written.

use super::super::Sink;
use super::super::std_items::Std;
use super::types::{derives, own_adt, parameters, std_type, unparen};
use super::{implements, is_there_with, may_be_rewritten, trait_argument};
use crate::modtree::squeeze;
use crate::source::{head_start, own_attrs};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, HasGenericArgs};
use ra_ap_syntax::{AstNode, SyntaxNode};

/// Run the lints on `imp`, an `impl` of `PartialEq`, `PartialOrd` or `Ord`.
pub(super) fn check(imp: &ast::Impl, config: &Config, sink: &mut Sink<'_>) {
    if own_attrs(imp.syntax()).any(|a| a.contains("automatically_derived")) {
        return;
    }
    let Some(adt) = imp.self_ty().and_then(|t| own_adt(&t)) else { return };
    if may_be_rewritten(&adt) {
        return;
    }
    // The derived `impl`, which is where the type is, and the written one are both there.
    if !is_of_the_whole_type(imp, &adt) || !is_there_with(&adt, imp.syntax(), config) || !is_there_with(imp.syntax(), &adt, config) {
        return;
    }
    if implements(imp, Std::PartialEq) {
        if let Some(at) = derives(&adt, Std::Hash) {
            let message = "you are deriving `Hash` but have implemented `PartialEq` explicitly";
            sink(Lint::DerivedHashWithManualEq, &adt, at, message.into());
        }
    } else if implements(imp, Std::PartialOrd) {
        if let Some(at) = derives(&adt, Std::Ord) {
            let message = "you are deriving `Ord` but have implemented `PartialOrd` explicitly";
            sink(Lint::DeriveOrdXorPartialOrd, &adt, at, message.into());
        }
    } else if implements(imp, Std::Ord) && derives(&adt, Std::PartialOrd).is_some() && !allows(&adt, imp.syntax()) {
        let message = "you are implementing `Ord` explicitly but have derived `PartialOrd`";
        sink(Lint::DeriveOrdXorPartialOrd, imp.syntax(), head_start(imp.syntax()), message.into());
    }
}

/// Is `imp` for `adt` as the derives are, with the same parameters, and of the trait for the type itself: `PartialEq`,
/// `PartialEq<Self>` or `PartialEq<S> for S`?
fn is_of_the_whole_type(imp: &ast::Impl, adt: &SyntaxNode) -> bool {
    let Some(self_ty) = imp.self_ty().map(unparen) else { return false };
    let written = squeeze(self_ty.syntax());
    let has_argument = matches!(imp.trait_(), Some(ast::Type::PathType(t))
        if t.path().and_then(|p| p.segment()).is_some_and(|s| s.generic_arg_list().is_some()));
    if has_argument && !trait_argument(imp).is_some_and(|a| matches!(squeeze(unparen(a).syntax()), a if a == "Self" || a == written)) {
        return false;
    }
    let of_type = parameters(adt);
    if of_type.is_empty() {
        return true;
    }
    // The compiler tells two parameters apart by their place and their name.
    let ast::Type::PathType(path) = self_ty else { return false };
    let args = path.path().map_or_default(|p| super::types::args_of(&p));
    parameters(imp.syntax()) == of_type && args.iter().map(|a| squeeze(a.syntax())).eq(of_type)
}

/// Does an attribute of `adt`, or of what holds it and not `imp`, allow the lint? clippy asks there too.
fn allows(adt: &SyntaxNode, imp: &SyntaxNode) -> bool {
    let apart = adt.ancestors().take_while(|a| !a.text_range().contains_range(imp.text_range()));
    let names = ["clippy::all", "clippy::correctness", "clippy::derive_ord_xor_partial_ord"];
    apart.flat_map(|n| own_attrs(&n).collect::<Vec<_>>()).any(|a| names.iter().any(|n| a.contains(n)))
}

/// `impl Hash` for a type that has `Borrow<str>` and `Borrow<[u8]>`. `imp` is an `impl` of `Borrow`: the one of `[u8]`, which few
/// types have, asks for the others.
pub(super) fn hash_and_borrow(imp: &ast::Impl, config: &Config, sink: &mut Sink<'_>) {
    let borrows = |imp: &ast::Impl, of: &str| implements(imp, Std::Borrow) && trait_argument(imp).is_some_and(|t| is(&t, of));
    if !borrows(imp, "[u8]") {
        return;
    }
    let Some(adt) = imp.self_ty().and_then(|t| own_adt(&t)).filter(|a| parameters(a).is_empty()) else { return };
    let Some(name) = ast::AnyHasName::cast(adt.clone()).and_then(|n| ast::HasName::name(&n)) else { return };
    let node = imp.syntax();
    let with = |other: &SyntaxNode| is_there_with(node, other, config) && is_there_with(other, node, config);
    let others = |of| super::scope::impls(node, of, super::bare(name.text())).into_iter().filter(|i| with(i.syntax()));
    if may_be_rewritten(&adt) || !with(&adt) || !others("Borrow").any(|i| borrows(&i, "str")) {
        return;
    }
    let message =
        "the semantics of `Borrow<T>` around `Hash` can't be satisfied when both `Borrow<str>` and `Borrow<[u8]>` are implemented";
    if let Some(at) = derives(&adt, Std::Hash) {
        sink(Lint::ImplHashBorrowWithStrAndBytes, &adt, at, message.into());
    } else if let Some(hash) = others("Hash").find(|i| implements(i, Std::Hash))
        && let Some(of) = hash.trait_()
    {
        sink(Lint::ImplHashBorrowWithStrAndBytes, hash.syntax(), of.syntax().text_range().start(), message.into());
    }
}

/// Is `ty` the primitive type `of`, `str` or `[u8]`?
fn is(ty: &ast::Type, of: &str) -> bool {
    let ty = unparen(ty.clone());
    let primitive = match &ty {
        ast::Type::SliceType(s) => s.ty().is_some_and(|t| super::types::is_primitive(&t)),
        other => std_type(other).is_none() && super::types::is_primitive(other),
    };
    primitive && squeeze(ty.syntax()) == of
}
