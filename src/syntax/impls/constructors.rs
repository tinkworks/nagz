//! `self_named_constructors`, `new_ret_no_self`, `inherent_to_string` and `inherent_to_string_shadow_display`: what a method
//! is called and what it gives.

use super::super::Sink;
use super::super::std_items::Std;
use super::conversions::{candidate, lacks};
use super::types::{Holds, holds_self, may_be_given_impls, own_adt, parameters, std_type, unparen};
use super::{bare, implements, may_be_rewritten, scope};
use crate::Lint;
use crate::gated::{Candidate, Via, When};
use crate::modtree::squeeze;
use crate::source::head_start;
use ra_ap_syntax::ast::{self, HasGenericParams, HasName};
use ra_ap_syntax::{AstNode, SyntaxKind};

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
pub(super) fn to_string(imp: &ast::Impl, out: &mut Vec<Candidate>) {
    for item in imp.assoc_item_list().into_iter().flat_map(|l| l.assoc_items()) {
        let ast::AssocItem::Fn(function) = item else { continue };
        if function.name().is_none_or(|n| n.text() != "to_string")
            || !gives_a_string_of_self(&function)
            || may_be_rewritten(function.syntax())
        {
            continue;
        }
        let Some(self_ty) = imp.self_ty().map(unparen) else { continue };
        let Some(adt) = own_adt(&self_ty) else { continue };
        let written = super::type_name(&self_ty).unwrap_or_else(|| squeeze(self_ty.syntax()));
        let Some(name) = ast::AnyHasName::cast(adt.clone()).and_then(|n| n.name()) else { continue };
        let displays = scope::impls(imp.syntax(), "Display", bare(name.text()));
        let settled = displays.iter().all(|d| super::cfgs(d.syntax()).is_empty());
        if displays.iter().any(|d| implements(d, Std::Display)) {
            // With parameters, whether these are such as `Display` is for isn't known.
            if settled && parameters(&adt).is_empty() {
                let message = format!(
                    "type `{written}` implements inherent method `to_string(&self) -> String` which shadows the implementation of `Display`"
                );
                out.push(candidate(Lint::InherentToStringShadowDisplay, function.syntax(), message, When::Always, Via::Never));
            }
        } else if !may_be_given_impls(&adt)
            && let Some(via) = lacks("Display", &adt, imp.syntax())
        {
            let message = format!("implementation of inherent method `to_string(&self) -> String` for type `{written}`");
            out.push(candidate(Lint::InherentToString, function.syntax(), message, When::Always, via));
        }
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
