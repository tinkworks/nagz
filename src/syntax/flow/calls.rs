//! `manual_noop_waker` and `some_filter`.

use super::imports::Imports;
use super::options::{self, BOOL_THEN_SOME, WAKER_NOOP};
use super::{Sink, is_empty_block, peel_parens};
use crate::source::head_start;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, HasArgList, HasGenericArgs, HasName};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode};

/// The names of a path, or none if there is more than names in it.
fn segments(path: &ast::Path) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for p in std::iter::successors(Some(path.clone()), ast::Path::qualifier) {
        let s = p.segment()?;
        if s.generic_arg_list().is_some() || s.parenthesized_arg_list().is_some() || s.type_anchor().is_some() {
            return None;
        }
        out.push(s.name_ref()?.text().to_string());
    }
    out.reverse();
    Some(out)
}

/// `impl Wake for T` that does nothing.
pub(super) fn manual_noop_waker(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(imp) = ast::Impl::cast(node.clone()) else { return };
    let Some(ast::Type::PathType(of)) = imp.trait_() else { return };
    let Some(path) = of.path() else { return };
    let Some(names) = segments(&path) else { return };
    if names.last().map(String::as_str) != Some("Wake")
        || !Imports::of(node).path_is(node, &names, &["std::task::Wake", "alloc::task::Wake"], false)
    {
        return;
    }
    if !options::meets(options::msrv_at(node, config.flow.msrv), WAKER_NOOP) {
        return;
    }
    for item in imp.assoc_item_list().into_iter().flat_map(|l| l.assoc_items()) {
        if let ast::AssocItem::Fn(f) = item
            && !f.body().is_some_and(|b| is_empty_block(&b))
        {
            return;
        }
    }
    sink(Lint::ManualNoopWaker, node, head_start(path.syntax()), "manual implementation of a no-op waker".into());
}

/// `Some(x).filter(|_| cond)`.
pub(super) fn some_filter(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(call) = ast::MethodCallExpr::cast(node.clone()) else { return };
    if call.name_ref().is_none_or(|n| n.text() != "filter") {
        return;
    }
    let Some(args) = call.arg_list() else { return };
    let mut args = args.args();
    let (Some(ast::Expr::ClosureExpr(closure)), None) = (args.next(), args.next()) else { return };
    // The receiver is a call of `Some` with one argument.
    let Some(ast::Expr::CallExpr(some)) = call.receiver().map(peel_parens) else { return };
    let Some(ast::Expr::PathExpr(callee)) = some.expr().map(peel_parens) else { return };
    let Some(names) = callee.path().as_ref().and_then(segments) else { return };
    if some.arg_list().is_none_or(|a| a.args().count() != 1) {
        return;
    }
    // `Some`, which is in the prelude, or `Option::Some`.
    let imports = Imports::of(node);
    let is_some = match names.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["Some"] => imports.is_std(node, "Some", &["std::option::Option::Some", "core::option::Option::Some"], true),
        ["Option", "Some"] => imports.is_std(node, "Option", &["std::option::Option", "core::option::Option"], true),
        _ => imports.path_is(node, &names, &["std::option::Option::Some", "core::option::Option::Some"], false),
    };
    if !is_some {
        return;
    }
    // One parameter, `_` or a name that starts with `_` and isn't used.
    let Some(params) = closure.param_list() else { return };
    let mut params = params.params();
    let (Some(param), None) = (params.next(), params.next()) else { return };
    let Some(pat) = param.pat().map(super::patterns::peel_pat) else { return };
    let wild = match &pat {
        ast::Pat::WildcardPat(_) => true,
        ast::Pat::IdentPat(i) => i.pat().is_none() && i.name().is_some_and(|n| n.text().starts_with('_') && !is_used(&closure, n.text())),
        _ => false,
    };
    if !wild || !options::meets(options::msrv_at(node, config.flow.msrv), BOOL_THEN_SOME) {
        return;
    }
    sink(Lint::SomeFilter, node, head_start(node), "use of `Some(x).filter(|_| predicate)`".into());
}

/// Does the closure's body use the name: as a path, or among the tokens of a macro's call, where a format string names it?
fn is_used(closure: &ast::ClosureExpr, name: &str) -> bool {
    let Some(body) = closure.body() else { return false };
    body.syntax().descendants_with_tokens().any(|e| match e {
        ra_ap_syntax::NodeOrToken::Node(n) => n.kind() == SyntaxKind::PATH_EXPR && n.text() == name,
        ra_ap_syntax::NodeOrToken::Token(t) => {
            matches!(t.kind(), SyntaxKind::IDENT | SyntaxKind::STRING)
                && t.parent().is_some_and(|p| p.ancestors().any(|a| a.kind() == SyntaxKind::TOKEN_TREE))
                && t.text().contains(name)
        }
    })
}
