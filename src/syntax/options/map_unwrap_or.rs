//! `map_unwrap_or`: `opt.map(f).unwrap_or(a)` and `opt.map(f).unwrap_or_else(g)` on an `Option` or a `Result`.
//! Ported from `clippy_lints/src/methods/map_unwrap_or.rs` and `map_unwrap_or_else.rs`.

use super::super::idioms::{msrv_allows, peel_parens};
use super::super::{Place, Sink};
use super::ty::{Cx, Ty};
use super::uses::{mentioned_before, mentions, mutates};
use crate::tokens::expr_start;
use crate::{Config, Lint};
use ra_ap_syntax::SyntaxNode;
use ra_ap_syntax::ast::{self, AstNode, HasArgList};

/// The Rust that has `Result::map_or` and `Result::map_or_else`.
const RESULT_MAP_OR: u32 = 41;
/// The Rust that has `Option::is_some_and` and `Result::is_ok_and`.
const IS_VARIANT_AND: u32 = 70;

/// Run the lint on a method call `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(unwrap) = ast::MethodCallExpr::cast(node.clone()) else { return };
    let Some(name) = unwrap.name_ref() else { return };
    let or_else = match name.text() {
        "unwrap_or" => false,
        "unwrap_or_else" => true,
        _ => return,
    };
    let Some(arg) = single_argument(&unwrap) else { return };
    let Some(ast::Expr::MethodCallExpr(map)) = unwrap.receiver().and_then(peel_parens) else { return };
    if map.name_ref().is_none_or(|n| n.text() != "map") {
        return;
    }
    let (Some(map_arg), Some(source)) = (single_argument(&map), map.receiver()) else { return };
    // clippy doesn't see what a macro expanded to: the arguments and the receiver are written, not made by one.
    if [&arg, &map_arg, &source].iter().any(|e| matches!(e, ast::Expr::MacroExpr(_))) {
        return;
    }
    let cx = Cx::new(node, outside);
    let kind = match cx.expr(&source).peeled() {
        Ty::Option(_) => Kind::Option,
        Ty::Result(_) | Ty::Sure(_) if msrv_allows(node, outside, config, RESULT_MAP_OR) => Kind::Result,
        _ => return,
    };
    let message = if or_else {
        if !no_conflict(&cx, &source, &arg) {
            return;
        }
        format!("called `map(<f>).unwrap_or_else(<g>)` on {} value", kind.with_article())
    } else {
        if !unconflicted_move(&cx, node, outside, &arg) {
            return;
        }
        let suggestion = if kind == Kind::Option && is_none(&cx, &arg) {
            "None"
        } else if matches!(peel_parens(arg.clone()), Some(ast::Expr::Literal(l)) if matches!(l.kind(), ast::LiteralKind::Bool(false)))
            && msrv_allows(node, outside, config, IS_VARIANT_AND)
        {
            "false"
        } else {
            "<a>"
        };
        format!("called `map(<f>).unwrap_or({suggestion})` on {} value", kind.with_article())
    };
    sink(Lint::MapUnwrapOr, node, expr_start(node), message.into());
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Option,
    Result,
}

impl Kind {
    fn with_article(self) -> &'static str {
        match self {
            Kind::Option => "an `Option`",
            Kind::Result => "a `Result`",
        }
    }
}

/// The one argument of the call, if it has just one.
fn single_argument(call: &ast::MethodCallExpr) -> Option<ast::Expr> {
    let mut args = call.arg_list()?.args();
    let (first, rest) = (args.next()?, args.next());
    rest.is_none().then_some(first)
}

fn is_none(cx: &Cx<'_>, arg: &ast::Expr) -> bool {
    let Some(ast::Expr::PathExpr(p)) = peel_parens(arg.clone()) else { return false };
    let Some(path) = p.path() else { return false };
    path.qualifier().is_none() && path.syntax().text() == "None" && !cx.facts.declares("None") && !cx.facts.foreign_glob
}

/// `.unwrap_or(a)` moves what `a` names, and `map_or(a, f)` puts the move before the borrow that `f` has: that doesn't compile
/// when the receiver or the closure used a local that `a` moves, and clippy is silent on it, for a type that is not `Copy`.
///
/// clippy compares spans: a local that `a` starts with is a smaller span than `a`, so it is "before" it (`a` is `name.clone()`).
fn unconflicted_move(cx: &Cx<'_>, node: &SyntaxNode, outside: Option<&Place<'_>>, arg: &ast::Expr) -> bool {
    if cx.expr(arg).is_copy() {
        return true;
    }
    let names: Vec<String> = mentions(arg.syntax()).into_iter().map(|m| m.name).collect();
    names.is_empty() || !mentioned_before(&names, node, outside, arg.syntax().text_range())
}

/// `map_or_else(g, f)` borrows what the receiver and `g` use: clippy is silent when both mutate one local (they would be two
/// mutable borrows). A local that one of them surely only reads is no conflict.
fn no_conflict(cx: &Cx<'_>, source: &ast::Expr, arg: &ast::Expr) -> bool {
    let in_source = mentions(source.syntax());
    let in_arg = mentions(arg.syntax());
    let both = |name: &str| {
        in_source.iter().filter(|m| m.name == name).any(|m| mutates(cx, m))
            && in_arg.iter().filter(|m| m.name == name).any(|m| mutates(cx, m))
    };
    !in_source.iter().any(|m| both(&m.name))
}
