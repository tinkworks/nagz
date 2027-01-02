//! `from_over_into` and `infallible_try_from`.

use super::super::std_items::Std;
use super::super::{OneBuild, Sink};
use super::constructors::built_with_tests;
use super::types::{args_of, is_primitive, own_adt, single, std_type, unparen};
use super::{implements, trait_argument};
use crate::gated::{Candidate, Implemented, Via, When, in_modules};
use crate::source::{head_start, own_attrs};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, HasGenericParams, HasName};
use ra_ap_syntax::{AstNode, SyntaxNode};

const PREFER_FROM: &str = "an implementation of `From` is preferred since it gives you `Into<_>` for free where the reverse isn't true";

/// `impl Into<T> for U`, which `impl From<U> for T` gives and more. One in a body for a type of the file is for [`from_over_into_here`].
pub(super) fn from_over_into(imp: &ast::Impl, out: &mut Vec<Candidate>) {
    let node = imp.syntax();
    let Some(self_ty) = self_of_an_into(imp) else { return };
    let via = if is_foreign(&self_ty) {
        Via::Never
    } else {
        let Some(ty) = own_adt(&self_ty).filter(|_| in_modules(node)).and_then(|adt| name_of(&adt)) else { return };
        // Another file can have one.
        Via::Lacks(Implemented { of: "From".to_string(), ty })
    };
    out.push(candidate(Lint::FromOverInto, node, PREFER_FROM.into(), When::FromForForeign, via));
}

/// [`from_over_into`] for an `impl` in a body, for a type of the same body: nothing else sees the type, so the body's own `impl`s say in
/// which builds it has no `impl<T> From<T>`.
pub(super) fn from_over_into_here(imp: &ast::Impl, config: &Config, one_build: &OneBuild, sink: &mut Sink<'_>) {
    let node = imp.syntax();
    if !When::FromForForeign.holds(config) {
        return;
    }
    let Some(adt) = self_of_an_into(imp).filter(|ty| !is_foreign(ty)).and_then(|ty| own_adt(&ty)) else { return };
    let Some(list) = adt.parent().filter(|list| node.parent().as_ref() == Some(list)) else { return };
    let Some(name) = name_of(&adt) else { return };
    let body = super::scope::written(&list);
    let under = body.under("From", &name, &super::Renamed::new());
    let has = built_with_tests(node, config);
    let in_build = |build: usize| {
        let is_found = has[build] == Some(true) && !under.iter().any(|cfgs| super::may_be_there(cfgs, build == 1, config));
        is_found.then(|| (Lint::FromOverInto, node.clone(), head_start(node), PREFER_FROM.into()))
    };
    one_build.report([0, 1].map(in_build), sink);
}

/// The type that `imp` is for, if it is an `impl` of std's `Into` with its method alone, for a Rust in which a `From` would do.
fn self_of_an_into(imp: &ast::Impl) -> Option<ast::Type> {
    let mut items = imp.assoc_item_list().into_iter().flat_map(|l| l.assoc_items());
    let only_a_method = matches!((items.next(), items.next()), (Some(ast::AssocItem::Fn(_)), None));
    if !only_a_method || trait_argument(imp).is_none() || !implements(imp, Std::Into) || !msrv_allows(imp.syntax()) {
        return None;
    }
    imp.self_ty().map(unparen)
}

/// Is `ty` one of the language's or of std's, for which no crate can have an `impl<T> From<T>`?
fn is_foreign(ty: &ast::Type) -> bool {
    matches!(ty, ast::Type::RefType(_) | ast::Type::TupleType(_) | ast::Type::ArrayType(_) | ast::Type::SliceType(_))
        || is_primitive(ty)
        || matches!(std_type(ty), Some(Std::String | Std::Vec))
}

fn name_of(adt: &SyntaxNode) -> Option<String> {
    Some(super::bare(ast::AnyHasName::cast(adt.clone())?.name()?.text()).to_string())
}

/// The finding of `lint` on `node`.
pub(super) fn candidate(lint: Lint, node: &SyntaxNode, message: String, when: When, via: Via) -> Candidate {
    let start = head_start(node);
    Candidate {
        lint,
        node: node.clone(),
        start,
        message,
        when,
        via,
        traits: Vec::new(),
        hides: Vec::new(),
        asks: None,
        unbuilt: None,
        spare: true,
    }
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
