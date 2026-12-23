//! `from_over_into` and `infallible_try_from`.

use super::super::Sink;
use super::super::std_items::Std;
use super::types::{args_of, is_primitive, own_adt, single, std_type, unparen};
use super::{implements, trait_argument};
use crate::Lint;
use crate::gated::{Candidate, Implemented, Via, When, in_modules};
use crate::source::{head_start, own_attrs};
use ra_ap_syntax::ast::{self, HasGenericParams, HasName};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode};

/// `impl Into<T> for U`, which `impl From<U> for T` gives and more.
pub(super) fn from_over_into(imp: &ast::Impl, out: &mut Vec<Candidate>) {
    let node = imp.syntax();
    let mut items = imp.assoc_item_list().into_iter().flat_map(|l| l.assoc_items());
    let only_a_method = matches!((items.next(), items.next()), (Some(ast::AssocItem::Fn(_)), None));
    if !only_a_method || trait_argument(imp).is_none() || !implements(imp, Std::Into) || !msrv_allows(node) {
        return;
    }
    let Some(self_ty) = imp.self_ty().map(unparen) else { return };
    let via = match &self_ty {
        ast::Type::RefType(_) | ast::Type::TupleType(_) | ast::Type::ArrayType(_) | ast::Type::SliceType(_) => Via::Never,
        ty if is_primitive(ty) || matches!(std_type(ty), Some(Std::String | Std::Vec)) => Via::Never,
        ty => {
            let Some(adt) = own_adt(ty) else { return };
            let Some(lacks) = lacks("From", &adt, node) else { return };
            lacks
        }
    };
    let message = "an implementation of `From` is preferred since it gives you `Into<_>` for free where the reverse isn't true";
    out.push(candidate(Lint::FromOverInto, node, message.into(), When::FromForForeign, via));
}

/// What a finding on `imp` waits for, which an `impl` of the trait `of` for `adt` takes away: the crate, when that can have one in
/// another file. In a body, where nothing else sees the type, the body's own `impl`s say. `None` when there is one.
pub(super) fn lacks(of: &str, adt: &SyntaxNode, imp: &SyntaxNode) -> Option<Via> {
    let ty = super::bare(ast::AnyHasName::cast(adt.clone())?.name()?.text()).to_string();
    if in_modules(imp) {
        return Some(Via::Lacks(Implemented { of: of.to_string(), ty }));
    }
    let list = adt.parent().filter(|list| imp.parent().as_ref() == Some(list))?;
    let macro_names_it = |item: SyntaxNode| {
        matches!(item.kind(), SyntaxKind::MACRO_CALL | SyntaxKind::MACRO_EXPR | SyntaxKind::EXPR_STMT)
            && super::super::any_token(&item, |_, text| super::bare(text) == ty)
    };
    (super::scope::impls(adt, of, &ty).is_empty() && !crate::work::counted(list.children()).any(macro_names_it)).then_some(Via::Never)
}

/// The finding of `lint` on `node`.
pub(super) fn candidate(lint: Lint, node: &SyntaxNode, message: String, when: When, via: Via) -> Candidate {
    let start = head_start(node);
    Candidate { lint, node: node.clone(), start, message, when, via, traits: Vec::new(), hides: Vec::new(), unbuilt: None, spare: true }
}

/// Is the `#[clippy::msrv = ".."]` around `node`, if there is one, of a Rust with `impl From<Local> for Foreign`?
fn msrv_allows(node: &SyntaxNode) -> bool {
    let of = |a: String| Some(crate::config::is_before(a.strip_prefix("clippy::msrv=")?.trim_matches('"'), 41));
    !node.ancestors().flat_map(|n| own_attrs(&n).collect::<Vec<_>>()).find_map(of).unwrap_or(false)
}

/// Is `imp`, of the trait at `path`, an `impl<T> From<T>`?
pub(super) fn is_from_anything(imp: &ast::Impl, path: &ast::Path) -> bool {
    let args = args_of(path);
    let [ast::GenericArg::TypeArg(arg)] = args.as_slice() else { return false };
    let Some(name) = arg.ty().and_then(|t| super::types::path_of(&t)).and_then(|p| single(&p)) else { return false };
    let mut parameters = imp.generic_param_list().into_iter().flat_map(|l| l.generic_params());
    parameters.any(|p| matches!(p, ast::GenericParam::TypeParam(p) if p.name().is_some_and(|n| super::bare(n.text()) == name)))
}

/// `impl TryFrom` with an error that has no value.
pub(super) fn infallible_try_from(imp: &ast::Impl, sink: &mut Sink<'_>) {
    if !implements(imp, Std::TryFrom) {
        return;
    }
    let error = imp.assoc_item_list().into_iter().flat_map(|l| l.assoc_items()).find_map(|i| match i {
        ast::AssocItem::TypeAlias(t) if t.name().is_some_and(|n| n.text() == "Error") => Some(t),
        _ => None,
    });
    let Some(error) = error.filter(|e| own_attrs(e.syntax()).all(|a| !a.starts_with("cfg"))).and_then(|e| e.ty()).map(unparen) else {
        return;
    };
    if has_no_value(&error) {
        let message = "infallible TryFrom impl; consider implementing From instead";
        sink(Lint::InfallibleTryFrom, imp.syntax(), head_start(imp.syntax()), message.into());
    }
}

/// Is `ty` `!`, `Infallible` or an `enum` of the file with no variants?
fn has_no_value(ty: &ast::Type) -> bool {
    let is_empty = |adt: SyntaxNode| ast::Enum::cast(adt).and_then(|e| e.variant_list()).is_some_and(|l| l.variants().next().is_none());
    matches!(ty, ast::Type::NeverType(_)) || std_type(ty) == Some(Std::Infallible) || own_adt(ty).is_some_and(is_empty)
}
