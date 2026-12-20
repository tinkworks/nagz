//! `manual_noop_waker` and `some_filter`.

use super::imports::Imports;
use super::options::{self, BOOL_THEN_SOME, WAKER_NOOP};
use super::{Sink, is_empty_block, peel_parens};
use crate::source::head_start;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, HasArgList, HasGenericArgs, HasLoopBody, HasName};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode};

/// The names of a path, or none if there is more than names in it.
pub(super) fn segments(path: &ast::Path) -> Option<Vec<String>> {
    names_of(path, false)
}

/// The names of a path, with the generic arguments that it has put aside: they don't change what a name is.
fn segments_ignoring_arguments(path: &ast::Path) -> Option<Vec<String>> {
    names_of(path, true)
}

fn names_of(path: &ast::Path, ignore_arguments: bool) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for p in std::iter::successors(Some(path.clone()), ast::Path::qualifier) {
        let s = p.segment()?;
        if (!ignore_arguments && s.generic_arg_list().is_some()) || s.parenthesized_arg_list().is_some() || s.type_anchor().is_some() {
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
    let Some(names) = callee.path().as_ref().and_then(segments_ignoring_arguments) else { return };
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

/// Does the closure's body use the name: as a path that no pattern in the body hides, or among the tokens of a macro's
/// call, where a format string names it between braces?
fn is_used(closure: &ast::ClosureExpr, name: &str) -> bool {
    let Some(body) = closure.body() else { return false };
    body.syntax().descendants_with_tokens().any(|e| match e {
        ra_ap_syntax::NodeOrToken::Node(n) => match n.kind() {
            SyntaxKind::PATH_EXPR => n.text() == name && !is_hidden(&n, body.syntax(), name),
            // `S { name }`
            SyntaxKind::RECORD_EXPR_FIELD => {
                ast::RecordExprField::cast(n.clone())
                    .is_some_and(|f| f.colon_token().is_none() && f.name_ref().is_some_and(|r| r.text() == name))
                    && !is_hidden(&n, body.syntax(), name)
            }
            _ => false,
        },
        ra_ap_syntax::NodeOrToken::Token(t) => {
            t.parent().is_some_and(|p| p.ancestors().any(|a| a.kind() == SyntaxKind::TOKEN_TREE))
                && match t.kind() {
                    SyntaxKind::IDENT => t.text() == name,
                    SyntaxKind::STRING => names_in_format(t.text(), name),
                    _ => false,
                }
        }
    })
}

/// Does the format string have `{name}` or `{name:..}`, with `{{` as a brace that is only a brace?
fn names_in_format(text: &str, name: &str) -> bool {
    let mut rest = text;
    while let Some(at) = rest.find('{') {
        rest = &rest[at + 1..];
        if let Some(after) = rest.strip_prefix('{') {
            rest = after;
        } else if let Some(after) = rest.strip_prefix(name)
            && after.starts_with(['}', ':'])
        {
            return true;
        }
    }
    false
}

/// Does a pattern around `at`, inside `body`, bind `name` where `at` is?
fn is_hidden(at: &SyntaxNode, body: &SyntaxNode, name: &str) -> bool {
    let binds = |pat: Option<ast::Pat>| {
        pat.is_some_and(|p| p.syntax().descendants().filter_map(ast::IdentPat::cast).any(|i| i.name().is_some_and(|n| n.text() == name)))
    };
    let inside = |part: Option<SyntaxNode>| part.is_some_and(|p| p.text_range().contains_range(at.text_range()));
    for scope in at.ancestors().skip(1).take_while(|a| a != body) {
        let hides = match_kind(&scope, at, &binds, &inside);
        if hides {
            return true;
        }
    }
    false
}

fn match_kind(
    scope: &SyntaxNode,
    at: &SyntaxNode,
    binds: &dyn Fn(Option<ast::Pat>) -> bool,
    inside: &dyn Fn(Option<SyntaxNode>) -> bool,
) -> bool {
    if let Some(list) = ast::StmtList::cast(scope.clone()) {
        // A `let` before the statement that holds `at`.
        return list.statements().any(|s| match s {
            ast::Stmt::LetStmt(l) => l.syntax().text_range().end() <= at.text_range().start() && binds(l.pat()),
            _ => false,
        });
    }
    if let Some(arm) = ast::MatchArm::cast(scope.clone()) {
        return binds(arm.pat()) && !inside(arm.pat().map(|p| p.syntax().clone()));
    }
    if let Some(c) = ast::ClosureExpr::cast(scope.clone()) {
        return c.param_list().is_some_and(|l| l.params().any(|p| binds(p.pat()))) && inside(c.body().map(|b| b.syntax().clone()));
    }
    if let Some(f) = ast::ForExpr::cast(scope.clone()) {
        return binds(f.pat()) && inside(f.loop_body().map(|b| b.syntax().clone()));
    }
    if let Some(i) = ast::IfExpr::cast(scope.clone()) {
        return inside(i.then_branch().map(|b| b.syntax().clone())) && let_binds(i.condition(), binds);
    }
    if let Some(w) = ast::WhileExpr::cast(scope.clone()) {
        return inside(w.loop_body().map(|b| b.syntax().clone())) && let_binds(w.condition(), binds);
    }
    false
}

/// Does a `let` of the condition bind it?
fn let_binds(condition: Option<ast::Expr>, binds: &dyn Fn(Option<ast::Pat>) -> bool) -> bool {
    condition.is_some_and(|c| c.syntax().descendants().filter_map(ast::LetExpr::cast).any(|l| binds(l.pat())))
}
