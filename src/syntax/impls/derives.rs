//! `derived_hash_with_manual_eq`, `derive_ord_xor_partial_ord` and `impl_hash_borrow_with_str_and_bytes`: traits that have to
//! agree, of which one is derived and the other written.

use super::super::std_items::Std;
use super::super::{OneBuild, Said, Sink};
use super::types::{derives, imported_adt_in, parameters, single, std_type, unparen};
use super::{built_in, implements, may_be_rewritten, trait_argument};
use crate::modtree::squeeze;
use crate::source::{head_start, own_attrs};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, HasGenericArgs};
use ra_ap_syntax::{AstNode, SyntaxNode};

/// Run the lints on `imp`, an `impl` of `PartialEq`, `PartialOrd` or `Ord`.
pub(super) fn check(imp: &ast::Impl, config: &Config, one_build: &OneBuild, sink: &mut Sink<'_>) {
    if own_attrs(imp.syntax()).any(|a| a.contains("automatically_derived")) {
        return;
    }
    let Some(ty) = imp.self_ty() else { return };
    let types = types_in_the_builds_of(imp, &ty, config);
    let [without, with] = those_the_trait_is_of(imp, &ty, types, config);
    let says = |adt: &SyntaxNode| disagreement(imp, adt);
    // Nearly always the two have one type.
    let of_tests = if with == without { None } else { Some(with.as_ref().and_then(says)) };
    let of_others = without.as_ref().and_then(says);
    one_build.report([of_others.clone(), of_tests.unwrap_or(of_others)], sink);
}

/// The type `ty` that `imp` is for, in each build here that is known to have both: the one without `cfg(test)`, and the one with it.
fn types_in_the_builds_of(imp: &ast::Impl, ty: &ast::Type, config: &Config) -> [Option<SyntaxNode>; 2] {
    let [without, with] = imported_adt_in(ty, config);
    if without.is_none() && with.is_none() {
        return [None, None];
    }
    let is_there = built_in(imp.syntax(), config).map(|has| has == Some(true));
    [without.filter(|_| is_there[0]), with.filter(|_| is_there[1])]
}

/// `types`, what `ty` is in each build here, without those that the trait of `imp` isn't of: it is of the type itself as `PartialEq`,
/// `PartialEq<Self>`, `PartialEq<S> for S`, or with another name of a type that has no parameters, which a build may give to another one.
fn those_the_trait_is_of(imp: &ast::Impl, ty: &ast::Type, types: [Option<SyntaxNode>; 2], config: &Config) -> [Option<SyntaxNode>; 2] {
    let has_argument = matches!(imp.trait_(), Some(ast::Type::PathType(t))
        if t.path().and_then(|p| p.segment()).is_some_and(|s| s.generic_arg_list().is_some()));
    if !has_argument || types == [None, None] {
        return types;
    }
    let Some(argument) = trait_argument(imp).map(unparen) else { return [None, None] };
    let written = squeeze(argument.syntax());
    if written == "Self" || written == squeeze(unparen(ty.clone()).syntax()) {
        return types;
    }
    let [without, with] = types;
    let [of_others, of_tests] = imported_adt_in(&argument, config);
    let is_the_type = |adt: &SyntaxNode, of: Option<SyntaxNode>| of.as_ref() == Some(adt) && parameters(adt).is_empty();
    [without.filter(|adt| is_the_type(adt, of_others)), with.filter(|adt| is_the_type(adt, of_tests))]
}

/// What a lint says of `imp` for the type `adt`, where a build has both.
fn disagreement(imp: &ast::Impl, adt: &SyntaxNode) -> Option<Said> {
    if may_be_rewritten(adt) || !is_of_the_whole_type(imp, adt) {
        return None;
    }
    if implements(imp, Std::PartialEq) {
        let message = "you are deriving `Hash` but have implemented `PartialEq` explicitly";
        return Some((Lint::DerivedHashWithManualEq, adt.clone(), derives(adt, Std::Hash)?, message.into()));
    }
    if implements(imp, Std::PartialOrd) {
        let message = "you are deriving `Ord` but have implemented `PartialOrd` explicitly";
        return Some((Lint::DeriveOrdXorPartialOrd, adt.clone(), derives(adt, Std::Ord)?, message.into()));
    }
    if implements(imp, Std::Ord) && derives(adt, Std::PartialOrd).is_some() && !allows(adt, imp.syntax()) {
        let message = "you are implementing `Ord` explicitly but have derived `PartialOrd`";
        return Some((Lint::DeriveOrdXorPartialOrd, imp.syntax().clone(), head_start(imp.syntax()), message.into()));
    }
    None
}

/// Is `imp` for `adt` as the derives are, with the same parameters?
fn is_of_the_whole_type(imp: &ast::Impl, adt: &SyntaxNode) -> bool {
    let of_type = parameters(adt);
    if of_type.is_empty() {
        return true;
    }
    // The compiler tells two parameters apart by their place and their name.
    let Some(ast::Type::PathType(path)) = imp.self_ty().map(unparen) else { return false };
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
pub(super) fn hash_and_borrow(imp: &ast::Impl, config: &Config, one_build: &OneBuild, sink: &mut Sink<'_>) {
    let borrows = |imp: &ast::Impl, of: &str| implements(imp, Std::Borrow) && trait_argument(imp).is_some_and(|t| is(&t, of));
    if !borrows(imp, "[u8]") {
        return;
    }
    let Some(ty) = imp.self_ty() else { return };
    let types = types_in_the_builds_of(imp, &ty, config);
    let in_build = |build: usize| {
        let adt = types[build].as_ref().filter(|a| parameters(a).is_empty() && !may_be_rewritten(a))?;
        let name = ast::AnyHasName::cast(adt.clone()).and_then(|n| ast::HasName::name(&n))?;
        let is_there = |other: &ast::Impl| built_in(other.syntax(), config)[build] == Some(true);
        // By an import, the type may be one of another module, beside another with its name here.
        let is_of_it = |other: &ast::Impl| {
            other.self_ty().is_some_and(|ty| {
                super::types::path_of(&ty).is_some_and(|p| single(&p).is_none())
                    || imported_adt_in(&ty, config)[build].as_ref() == Some(adt)
            })
        };
        let others = |of| {
            let named = super::scope::impls(imp.syntax(), of, super::bare(name.text()));
            named.into_iter().filter(is_there).filter(is_of_it)
        };
        if !others("Borrow").any(|i| borrows(&i, "str")) {
            return None;
        }
        let message =
            "the semantics of `Borrow<T>` around `Hash` can't be satisfied when both `Borrow<str>` and `Borrow<[u8]>` are implemented";
        if let Some(at) = derives(adt, Std::Hash) {
            return Some((Lint::ImplHashBorrowWithStrAndBytes, adt.clone(), at, message.into()));
        }
        let hash = others("Hash").find(|i| implements(i, Std::Hash))?;
        let start = hash.trait_()?.syntax().text_range().start();
        Some((Lint::ImplHashBorrowWithStrAndBytes, hash.syntax().clone(), start, message.into()))
    };
    one_build.report([0, 1].map(in_build), sink);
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
