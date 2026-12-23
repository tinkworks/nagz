//! `must_use_unit` and `manual_async_fn`: what a function's signature says of itself.

use super::super::Sink;
use super::super::std_items::Std;
use super::types::{args_of, is_adt, is_primitive, parameters, path_of, single, std_type, unparen};
use super::{bare, may_be_rewritten, scope};
use crate::source::{head_start, own_attrs};
use crate::{Config, Lint};
use ra_ap_syntax::ast;
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode};

pub(super) fn check(function: &ast::Fn, config: &Config, sink: &mut Sink<'_>) {
    let node = function.syntax();
    if node.parent().is_some_and(|p| p.kind() == SyntaxKind::EXTERN_ITEM_LIST) {
        return;
    }
    must_use_unit(function, sink);
    manual_async_fn(function, config, sink);
}

/// `#[must_use]` on a function that gives `()` or nothing.
fn must_use_unit(function: &ast::Fn, sink: &mut Sink<'_>) {
    let gives_nothing = match function.ret_type() {
        None => true,
        Some(ret) => ret.ty().map(unparen).is_some_and(|t| match t {
            ast::Type::TupleType(t) => t.fields().next().is_none(),
            ast::Type::NeverType(_) => true,
            _ => false,
        }),
    };
    let node = function.syntax();
    // An `async fn` gives a future.
    if !gives_nothing || function.async_token().is_some() || function.gen_token().is_some() {
        return;
    }
    if own_attrs(node).any(|a| a == "must_use" || a.starts_with("must_use=")) && !may_be_rewritten(node) {
        let message = "this unit-returning function has a `#[must_use]` attribute";
        sink(Lint::MustUseUnit, node, head_start(node), message.into());
    }
}

/// `fn f() -> impl Future<Output = T> { async { .. } }`.
fn manual_async_fn(function: &ast::Fn, config: &Config, sink: &mut Sink<'_>) {
    let node = function.syntax();
    if function.async_token().is_some() {
        return;
    }
    let Some(ast::Type::ImplTraitType(opaque)) = function.ret_type().and_then(|r| r.ty()).map(unparen) else { return };
    // Of the bounds, clippy asks the first that is a trait.
    let first = opaque.type_bound_list().into_iter().flat_map(|l| l.bounds()).find_map(|b| b.ty());
    if !first.is_some_and(|t| is_future_with_an_output(&t)) || !is_an_async_block(function) {
        return;
    }
    // A trait's method can't be `async` without a change to what it promises, which clippy leaves alone.
    let holder = node.parent().and_then(|p| p.parent());
    if holder.as_ref().is_some_and(|h| h.kind() == SyntaxKind::TRAIT) || may_be_rewritten(node) {
        return;
    }
    let imp = holder.and_then(ast::Impl::cast);
    if captures_every_lifetime(function, imp.as_ref(), opaque.syntax(), config) {
        let message = "this function can be simplified using the `async fn` syntax";
        sink(Lint::ManualAsyncFn, node, head_start(node), message.into());
    }
}

/// Is `bound` std's `Future<Output = T>`?
fn is_future_with_an_output(bound: &ast::Type) -> bool {
    let Some(path) = path_of(bound) else { return false };
    let mut constraints = args_of(&path).into_iter().filter_map(|a| match a {
        ast::GenericArg::AssocTypeArg(a) => Some(a),
        _ => None,
    });
    let (Some(output), None) = (constraints.next(), constraints.next()) else { return false };
    output.name_ref().is_some_and(|n| n.text() == "Output") && output.ty().is_some() && std_type(bound) == Some(Std::Future)
}

/// Is the body one `async` block and nothing else?
fn is_an_async_block(function: &ast::Fn) -> bool {
    let Some(list) = function.body().and_then(|b| b.stmt_list()) else { return false };
    if list.statements().next().is_some() {
        return false;
    }
    let mut tail = list.tail_expr();
    while let Some(ast::Expr::ParenExpr(p)) = tail {
        tail = p.expr();
    }
    matches!(tail, Some(ast::Expr::BlockExpr(b)) if b.async_token().is_some() && b.gen_token().is_none())
}

/// Does the future have every lifetime of the function's, as that of an `async fn` does? No when that isn't sure.
fn captures_every_lifetime(function: &ast::Fn, imp: Option<&ast::Impl>, opaque: &SyntaxNode, config: &Config) -> bool {
    // `use<'a>`: what it names, and nothing else.
    let named = opaque.descendants().find(|n| n.kind() == SyntaxKind::USE_BOUND_GENERIC_ARGS);
    // That of a trait's method has them all in every edition.
    if named.is_none() && (config.edition >= 2024 || imp.is_some_and(|i| i.trait_().is_some())) {
        return true;
    }
    let of_items = [Some(function.syntax()), imp.map(AstNode::syntax)].into_iter().flatten().flat_map(parameters);
    let mut lifetimes: Vec<String> = of_items.filter(|p| p.starts_with('\'')).collect();
    let mut written = Vec::new();
    if let Some(imp) = imp {
        written.extend(imp.self_ty());
        written.extend(imp.trait_());
    }
    if let Some(list) = function.param_list() {
        if let Some(this) = list.self_param() {
            if this.ty().is_some() {
                return false;
            }
            if this.amp_token().is_some() && this.lifetime().is_none() {
                lifetimes.push("'_".into());
            }
        }
        for param in list.params() {
            let Some(ty) = param.ty() else { return false };
            written.push(ty);
        }
    }
    for ty in &written {
        let Some(elided) = elided_lifetimes(ty) else { return false };
        lifetimes.extend(std::iter::repeat_n("'_".to_string(), elided));
    }
    let is_in = |n: &SyntaxNode, name: &String| n.descendants().filter_map(ast::Lifetime::cast).any(|l| l.text() == *name);
    match (&named, lifetimes.as_slice()) {
        (_, []) => true,
        (Some(named), all) => all.iter().all(|l| l != "'_" && is_in(named, l)),
        (None, [one]) => is_in(opaque, one),
        (None, _) => false,
    }
}

/// How many lifetimes `ty` has that no name is written for, or `None` when one of its types may hide one.
fn elided_lifetimes(ty: &ast::Type) -> Option<usize> {
    let within = |t: Option<ast::Type>| elided_lifetimes(&t?);
    match ty {
        ast::Type::ParenType(t) => within(t.ty()),
        ast::Type::PtrType(t) => within(t.ty()),
        ast::Type::SliceType(t) => within(t.ty()),
        ast::Type::ArrayType(t) => within(t.ty()),
        ast::Type::RefType(t) => Some(within(t.ty())? + usize::from(t.lifetime().is_none_or(|l| l.text() == "'_"))),
        ast::Type::TupleType(t) => t.fields().map(|t| elided_lifetimes(&t)).sum(),
        ast::Type::NeverType(_) => Some(0),
        ast::Type::PathType(t) => {
            let path = t.path()?;
            let args = args_of(&path);
            let hides_none = is_primitive(ty)
                || std_type(ty).is_some_and(|s| s != Std::Cow)
                || match scope::own(&single(&path)?, path.syntax()) {
                    scope::Own::Item(item) if is_adt(&item) => {
                        let has = parameters(&item).iter().filter(|p| p.starts_with('\'')).count();
                        has == args.iter().filter(|a| matches!(a, ast::GenericArg::LifetimeArg(_))).count()
                    }
                    scope::Own::Parameter => true,
                    _ => bare(&single(&path)?) == "Self",
                };
            if !hides_none {
                return None;
            }
            args.iter()
                .map(|a| match a {
                    ast::GenericArg::TypeArg(a) => elided_lifetimes(&a.ty()?),
                    ast::GenericArg::LifetimeArg(l) => Some(usize::from(l.lifetime()?.text() == "'_")),
                    ast::GenericArg::ConstArg(_) => Some(0),
                    ast::GenericArg::AssocTypeArg(_) => None,
                })
                .sum()
        }
        _ => None,
    }
}
