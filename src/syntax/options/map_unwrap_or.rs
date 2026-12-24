//! `map_unwrap_or`: `opt.map(f).unwrap_or(a)`, `opt.map(f).unwrap_or_else(g)` and `opt.map(f).unwrap_or_default()` on an
//! `Option` or a `Result`. Ported from `clippy_lints/src/methods/map_unwrap_or.rs`, `map_unwrap_or_else.rs` and
//! `map_unwrap_or_default.rs`.

use super::super::idioms::{msrv_allows, peel_parens};
use super::super::{Place, Sink};
use super::ty::{Cx, Ty, path_names};
use super::uses::{mentioned_before, mentions, mutates};
use crate::tokens::expr_start;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasArgList};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

/// The Rust that has `Result::map_or` and `Result::map_or_else`.
const RESULT_MAP_OR: u32 = 41;
/// The Rust that has `Option::is_some_and` and `Result::is_ok_and`.
const IS_VARIANT_AND: u32 = 70;
/// The Rust that has `Option::map_or_default` and `Result::map_or_default`.
const MAP_OR_DEFAULT: u32 = 98;

/// Run the lint on a method call `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(unwrap) = ast::MethodCallExpr::cast(node.clone()) else { return };
    let Some(name) = unwrap.name_ref() else { return };
    let or_else = match name.text() {
        "unwrap_or" => false,
        "unwrap_or_else" => true,
        "unwrap_or_default" => return check_default(&unwrap, config, outside, sink),
        _ => return,
    };
    let Some(arg) = single_argument(&unwrap) else { return };
    let Some((source, _)) = mapped(&unwrap) else { return };
    // clippy doesn't see what a macro expanded to: the arguments and the receiver are written, not made by one.
    if matches!(arg, ast::Expr::MacroExpr(_)) {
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

/// `opt.map(f).unwrap_or_default()`, whose value is no `bool`: clippy leaves one that is to `manual_is_variant_and`.
fn check_default(unwrap: &ast::MethodCallExpr, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let node = unwrap.syntax();
    if unwrap.arg_list().is_none_or(|l| l.args().next().is_some()) {
        return;
    }
    let Some((source, f)) = mapped(unwrap) else { return };
    let cx = Cx::new(node, outside);
    let kind = match cx.expr(&source).peeled() {
        Ty::Option(_) => Kind::Option,
        Ty::Result(_) | Ty::Sure(_) => Kind::Result,
        _ => return,
    };
    if !(expects_no_bool(&cx, node) || gives_no_bool(&cx, &f)) || !msrv_allows(node, outside, config, MAP_OR_DEFAULT) {
        return;
    }
    let message = format!("called `map(_).unwrap_or_default()` on {} value", kind.with_article());
    sink(Lint::MapUnwrapOr, node, expr_start(node), message.into());
}

/// The receiver and the argument of the `map` that `unwrap` is called on, both written and not made by a macro.
fn mapped(unwrap: &ast::MethodCallExpr) -> Option<(ast::Expr, ast::Expr)> {
    let ast::Expr::MethodCallExpr(map) = unwrap.receiver().and_then(peel_parens)? else { return None };
    if map.name_ref()?.text() != "map" {
        return None;
    }
    let (source, f) = (map.receiver()?, single_argument(&map)?);
    (![&source, &f].iter().any(|e| matches!(e, ast::Expr::MacroExpr(_)))).then_some((source, f))
}

/// Does the place of the expression `node` write its type, and one that isn't `bool`: it is the value of a function with a
/// written return type, or of a `let` with a written type?
fn expects_no_bool(cx: &Cx<'_>, node: &SyntaxNode) -> bool {
    let Some(parent) = node.ancestors().skip(1).find(|n| n.kind() != SyntaxKind::PAREN_EXPR) else { return false };
    let written = match parent.kind() {
        SyntaxKind::LET_STMT => ast::LetStmt::cast(parent).and_then(|l| l.ty()),
        SyntaxKind::STMT_LIST => {
            let is_tail = ast::StmtList::cast(parent.clone())
                .and_then(|l| l.tail_expr())
                .is_some_and(|t| t.syntax().text_range().contains_range(node.text_range()));
            let function = parent.parent().and_then(|block| block.parent()).and_then(ast::Fn::cast);
            function.filter(|_| is_tail).and_then(|f| f.ret_type()).and_then(|r| r.ty())
        }
        _ => None,
    };
    written.is_some_and(|t| writes_no_bool(cx, &t))
}

/// Is the written type `ty` surely another than `bool`? A name that isn't settled may be an alias of it.
fn writes_no_bool(cx: &Cx<'_>, ty: &ast::Type) -> bool {
    match cx.ty(ty) {
        Ty::Unknown | Ty::Named | Ty::Never => matches!(ty, ast::Type::TupleType(_)),
        // An alias of a number, or of `bool`, reads as one too, so the name decides.
        Ty::Prim => is_number_or_char(&ty.syntax().text().to_string()),
        _ => true,
    }
}

fn is_number_or_char(name: &str) -> bool {
    let bits = name.strip_prefix(['i', 'u']);
    matches!(name, "char" | "f32" | "f64") || bits.is_some_and(|bits| matches!(bits, "8" | "16" | "32" | "64" | "128" | "size"))
}

/// Does `f`, the argument of `map`, surely give another type than `bool`?
fn gives_no_bool(cx: &Cx<'_>, f: &ast::Expr) -> bool {
    match f {
        ast::Expr::PathExpr(p) => {
            let names = p.path().and_then(|p| path_names(&p));
            let names: Vec<&str> = names.iter().flatten().map(String::as_str).collect();
            matches!(names.as_slice(), ["ToString", "to_string"] | ["String", "from"]) && !cx.facts.declares(names[0])
        }
        ast::Expr::ClosureExpr(c) => match c.ret_type().and_then(|r| r.ty()) {
            Some(written) => writes_no_bool(cx, &written),
            None => c.body().is_some_and(|body| is_no_bool(cx, &body)),
        },
        _ => false,
    }
}

/// Is the value of `e` surely no `bool`?
fn is_no_bool(cx: &Cx<'_>, e: &ast::Expr) -> bool {
    match e {
        ast::Expr::ParenExpr(p) => p.expr().is_some_and(|e| is_no_bool(cx, &e)),
        ast::Expr::Literal(l) => !matches!(l.kind(), ast::LiteralKind::Bool(_)),
        ast::Expr::TupleExpr(_) => true,
        ast::Expr::CastExpr(c) => c.ty().is_some_and(|t| writes_no_bool(cx, &t)),
        _ => match cx.expr(e) {
            Ty::Unknown | Ty::Named | Ty::Never => false,
            // Of the operators on two numbers or two `bool`s, only these have no `bool` for a value.
            Ty::Prim => matches!(e, ast::Expr::BinExpr(b) if matches!(b.op_kind(), Some(ast::BinaryOp::ArithOp(
                ast::ArithOp::Add | ast::ArithOp::Sub | ast::ArithOp::Mul | ast::ArithOp::Div | ast::ArithOp::Rem)))),
            _ => true,
        },
    }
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
