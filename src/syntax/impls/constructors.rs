//! `self_named_constructors`, `new_ret_no_self`, `inherent_to_string` and `inherent_to_string_shadow_display`: what a method
//! is called and what it gives.

use super::super::std_items::Std;
use super::super::{OneBuild, Sink};
use super::conversions::{candidate, lacks};
use super::types::{Holds, holds_self, may_be_given_impls, own_adt, own_adt_in, own_adts, parameters, std_type, unparen};
use super::{bare, built_in, implements, may_be_rewritten, scope};
use crate::gated::{Candidate, When, in_modules};
use crate::modtree::squeeze;
use crate::source::head_start;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, HasGenericParams, HasName};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode};

/// Run `self_named_constructors` and `new_ret_no_self` on a function.
pub(super) fn check(function: &ast::Fn, sink: &mut Sink<'_>) {
    let node = function.syntax();
    let Some(holder) = node.parent().filter(|p| p.kind() == SyntaxKind::ASSOC_ITEM_LIST).and_then(|p| p.parent()) else { return };
    let Some(name) = function.name() else { return };
    let name = bare(name.text());
    // What an `async fn` gives is a type that the compiler writes.
    if function.async_token().is_some() || function.gen_token().is_some() {
        return;
    }
    let result = function.ret_type().and_then(|r| r.ty());
    let message = "methods called `new` usually return `Self`";
    if holder.kind() == SyntaxKind::TRAIT {
        if name == "new" && result.as_ref().map_or(Holds::No, |t| holds_self(t, None)) == Holds::No && !may_be_rewritten(node) {
            sink(Lint::NewRetNoSelf, node, head_start(node), message.into());
        }
        return;
    }
    let Some(imp) = ast::Impl::cast(holder).filter(|i| i.trait_().is_none()) else { return };
    let Some(self_ty) = imp.self_ty() else { return };
    // The name is asked first: few methods have one that matters.
    let last = super::types::path_of(&self_ty).and_then(|p| p.segment()).and_then(|s| s.name_ref());
    let is_named_after = last.is_some_and(|ty| {
        let ty = || bare(ty.text()).chars().flat_map(char::to_lowercase);
        ty().eq(name.chars()) || ty().eq(name.chars().filter(|&c| c != '_'))
    });
    if name != "new" && !is_named_after {
        return;
    }
    let Some(adt) = own_adt(&self_ty) else { return };
    let holds = result.as_ref().map_or(Holds::No, |t| holds_self(t, Some(&adt)));
    if name == "new" && holds == Holds::No && !may_be_rewritten(node) {
        sink(Lint::NewRetNoSelf, node, head_start(node), message.into());
    }
    if is_named_after && holds == Holds::Yes && !has_implicit_self(function) && !may_be_rewritten(node) {
        let message = format!("constructor `{name}` has the same name as the type");
        sink(Lint::SelfNamedConstructors, node, head_start(node), message.into());
    }
}

/// Does a method take `self`, `&self` or `&mut self`? One with a type of its own (`self: Box<Self>`) isn't that to clippy.
fn has_implicit_self(function: &ast::Fn) -> bool {
    function.param_list().and_then(|l| l.self_param()).is_some_and(|p| p.ty().is_none())
}

/// The methods of `imp`, an inherent `impl`, that are a `to_string` as `Display` gives one.
fn methods(imp: &ast::Impl) -> impl Iterator<Item = ast::Fn> {
    imp.assoc_item_list().into_iter().flat_map(|l| l.assoc_items()).filter_map(|item| match item {
        ast::AssocItem::Fn(f) if f.name().is_some_and(|n| n.text() == "to_string") => {
            (gives_a_string_of_self(&f) && !may_be_rewritten(f.syntax())).then_some(f)
        }
        _ => None,
    })
}

/// The type of `imp` as it is written, for the messages.
fn written(self_ty: &ast::Type) -> String {
    super::type_name(self_ty).unwrap_or_else(|| squeeze(self_ty.syntax()))
}

fn lacks_a_display(self_ty: &ast::Type) -> String {
    format!("implementation of inherent method `to_string(&self) -> String` for type `{}`", written(self_ty))
}

/// The `impl`s of std's `Display` for `adt` beside `imp`.
fn displays(imp: &ast::Impl, adt: &SyntaxNode) -> Vec<ast::Impl> {
    let Some(name) = ast::AnyHasName::cast(adt.clone()).and_then(|n| n.name()) else { return Vec::new() };
    let mut all = scope::impls(imp.syntax(), "Display", bare(name.text()));
    all.retain(|d| implements(d, Std::Display));
    all
}

/// The methods of `imp`, in a module, that wait to hear in which builds the crate has no `Display` for the type.
pub(super) fn to_string(imp: &ast::Impl, out: &mut Vec<Candidate>) {
    if !in_modules(imp.syntax()) {
        return;
    }
    for function in methods(imp) {
        let Some(self_ty) = imp.self_ty().map(unparen) else { continue };
        let adts = own_adts(&self_ty);
        let Some(adt) = adts.first().filter(|_| !adts.iter().any(may_be_given_impls)) else { continue };
        // One that is there whenever the method is settles it.
        if displays(imp, adt).iter().any(|d| super::cfgs(d.syntax()).is_empty()) {
            continue;
        }
        if let Some(via) = lacks("Display", adt, imp.syntax()) {
            out.push(candidate(Lint::InherentToString, function.syntax(), lacks_a_display(&self_ty), When::Always, via));
        }
    }
}

/// What the file says by itself of the methods of `imp`, in each build: that a `Display` beside it is shadowed, and in a body, where nothing
/// else sees the type, that there is none too.
pub(super) fn to_string_here(imp: &ast::Impl, config: &Config, one_build: &OneBuild, sink: &mut Sink<'_>) {
    for function in methods(imp) {
        let Some(self_ty) = imp.self_ty().map(unparen) else { continue };
        let (adts, has) = (own_adt_in(&self_ty, config), built_in(function.syntax(), config));
        let in_build = |build: usize| {
            let adt = adts[build].as_ref().filter(|_| has[build] == Some(true))?;
            let said = |lint, message: String| Some((lint, function.syntax().clone(), head_start(function.syntax()), message.into()));
            if displays(imp, adt).iter().any(|d| built_in(d.syntax(), config)[build] == Some(true)) {
                // With parameters, whether these are such as `Display` is for isn't known.
                let message = || {
                    let ty = written(&self_ty);
                    format!(
                        "type `{ty}` implements inherent method `to_string(&self) -> String` which shadows the implementation of `Display`"
                    )
                };
                return parameters(adt).is_empty().then(|| said(Lint::InherentToStringShadowDisplay, message()))?;
            }
            if in_modules(imp.syntax()) || may_be_given_impls(adt) {
                return None;
            }
            let list = adt.parent().filter(|list| imp.syntax().parent().as_ref() == Some(list))?;
            let name = ast::AnyHasName::cast(adt.clone())?.name()?;
            let body = scope::written(&list);
            let under = body.under("Display", bare(name.text()), &super::Renamed::new());
            let is_there = under.iter().any(|cfgs| super::may_be_there(cfgs, build == 1, config));
            if is_there { None } else { said(Lint::InherentToString, lacks_a_display(&self_ty)) }
        };
        one_build.report([0, 1].map(in_build), sink);
    }
}

/// Is `function` safe, of Rust's ABI, with a `self` and no other parameter but lifetimes, and does it give a `String`?
fn gives_a_string_of_self(function: &ast::Fn) -> bool {
    let is_plain = function.unsafe_token().is_none() && function.async_token().is_none() && function.abi().is_none();
    let mut generics = function.generic_param_list().into_iter().flat_map(|l| l.generic_params());
    is_plain
        && has_implicit_self(function)
        && function.param_list().is_some_and(|l| l.params().next().is_none())
        && generics.all(|p| matches!(p, ast::GenericParam::LifetimeParam(_)))
        && function.ret_type().and_then(|r| r.ty()).is_some_and(|t| std_type(&t) == Some(Std::String))
}
