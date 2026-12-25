//! `modulo_one`, `cmp_null`, `chars_next_cmp` and `chars_last_cmp`: a comparison, or a remainder, that a method says better.

use super::resolve::{Ns, std_path};
use super::{Place, Sink, peel_parens};
use crate::tokens::expr_start;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, ArithOp, AstNode, BinaryOp, CmpOp, HasArgList, UnaryOp};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

/// Run the lints of this file on `node`.
pub(super) fn check(node: &SyntaxNode, _config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(binary) = ast::BinExpr::cast(node.clone()) else { return };
    match binary.op_kind() {
        Some(BinaryOp::ArithOp(ArithOp::Rem)) => modulo_one(&binary, sink),
        Some(BinaryOp::CmpOp(CmpOp::Eq { .. })) if !cmp_null(&binary, outside, sink) => chars_cmp(&binary, sink),
        _ => {}
    }
}

pub(crate) const CMP_NULL: &str = "comparing with null is better expressed by the `.is_null()` method";
pub(crate) const MODULO_ONE: &str = "any number modulo 1 will be 0";
pub(crate) const MODULO_MINUS_ONE: &str = "any number modulo -1 will panic/overflow or result in 0";

/// `x % 1` and `x % -1`. A constant that evaluates to either (`2 - 1`, a named one, `!0`) is clippy's too, by its type: `--types`
/// has those (`src/types/consts.rs`).
fn modulo_one(binary: &ast::BinExpr, sink: &mut Sink<'_>) {
    let Some(right) = binary.rhs().and_then(peel_parens) else { return };
    let one = |literal: &ast::Literal| {
        literal.token().kind() == SyntaxKind::INT_NUMBER && super::casts_and_ranges::int_value(literal.token().text()) == Some(1)
    };
    let message = match right {
        ast::Expr::Literal(l) if one(&l) => MODULO_ONE,
        ast::Expr::PrefixExpr(p) if p.op_kind() == Some(UnaryOp::Neg) => match p.expr().and_then(peel_parens) {
            Some(ast::Expr::Literal(l)) if one(&l) => MODULO_MINUS_ONE,
            _ => return,
        },
        _ => return,
    };
    sink(Lint::ModuloOne, binary.syntax(), expr_start(binary.syntax()), message.into());
}

/// `p == ptr::null()`. Whether it found one.
fn cmp_null(binary: &ast::BinExpr, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) -> bool {
    let (Some(left), Some(right)) = (binary.lhs().and_then(peel_parens), binary.rhs().and_then(peel_parens)) else { return false };
    let is_null = |e: &ast::Expr| is_null_call(e, binary.syntax(), outside);
    if is_null(&left) == is_null(&right) {
        return false;
    }
    sink(Lint::CmpNull, binary.syntax(), expr_start(binary.syntax()), CMP_NULL.into());
    true
}

/// `ptr::null()` and `ptr::null_mut()`, as std's.
pub(crate) fn is_null_call(expr: &ast::Expr, at: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    let ast::Expr::CallExpr(call) = expr else { return false };
    if call.arg_list().is_none_or(|l| l.args().next().is_some()) {
        return false;
    }
    let Some(ast::Expr::PathExpr(callee)) = call.expr().and_then(peel_parens) else { return false };
    let Some(path) = callee.path() else { return false };
    // A name of one segment may be `null` under another name, by a `use`.
    let name = path.segment().and_then(|s| s.name_ref());
    if path.qualifier().is_some() && !name.is_some_and(|n| matches!(n.text(), "null" | "null_mut")) {
        return false;
    }
    let is_null = |p: &[String]| matches!(p, [a, b, c] if a == "std" && b == "ptr" && (c == "null" || c == "null_mut"));
    std_path(&path, Ns::Value, at, outside, &is_null).is_some_and(|p| is_null(&p))
}

pub(crate) const STARTS_WITH: &str = "you should use the `starts_with` method";
pub(crate) const ENDS_WITH: &str = "you should use the `ends_with` method";

/// `s.chars().next() == Some(c)`, `s.chars().last() == Some(c)` and the same with `next_back`, and
/// `s.chars().next().unwrap() == 'c'`. A comparison with `Some(c)` is clippy's only when the chain is a `str`'s, which
/// only a string literal says here.
fn chars_cmp(binary: &ast::BinExpr, sink: &mut Sink<'_>) {
    let (Some(left), Some(right)) = (binary.lhs(), binary.rhs()) else { return };
    for (chain, other) in [(&left, &right), (&right, &left)] {
        if let Some((lint, message)) = chars_lint(chain, other) {
            sink(lint, binary.syntax(), expr_start(binary.syntax()), message.into());
            return;
        }
    }
}

fn chars_lint(chain: &ast::Expr, other: &ast::Expr) -> Option<(Lint, &'static str)> {
    let other = peel_parens(other.clone())?;
    let next = || (Lint::CharsNextCmp, STARTS_WITH);
    let last = || (Lint::CharsLastCmp, ENDS_WITH);
    if let Some(receiver) = chain_receiver(chain, &["chars", "next"]).map(|r| (r, next())).or_else(|| {
        chain_receiver(chain, &["chars", "last"]).or_else(|| chain_receiver(chain, &["chars", "next_back"])).map(|r| (r, last()))
    }) {
        return (is_str_literal(&receiver.0) && is_some_call(&other)).then_some(receiver.1);
    }
    let is_char = matches!(&other, ast::Expr::Literal(l) if l.token().kind() == SyntaxKind::CHAR);
    if !is_char {
        return None;
    }
    if chain_receiver(chain, &["chars", "next", "unwrap"]).is_some() {
        return Some(next());
    }
    (chain_receiver(chain, &["chars", "last", "unwrap"]).is_some() || chain_receiver(chain, &["chars", "next_back", "unwrap"]).is_some())
        .then(last)
}

/// The receiver of the first of `names`, when `expr` is those methods called one on the result of the one before. Clippy leaves a
/// chain alone that is on what a macro makes, as `format!` does.
fn chain_receiver(expr: &ast::Expr, names: &[&str]) -> Option<ast::Expr> {
    let mut current = peel_parens(expr.clone())?;
    for name in names.iter().rev() {
        let ast::Expr::MethodCallExpr(call) = &current else { return None };
        if call.name_ref()?.text() != *name {
            return None;
        }
        let receiver = call.receiver()?;
        current = peel_parens(receiver)?;
        if matches!(current, ast::Expr::MacroExpr(_)) {
            return None;
        }
    }
    Some(current)
}

/// A string literal, or a reference to one: a `str` after its references are peeled.
fn is_str_literal(expr: &ast::Expr) -> bool {
    match expr {
        ast::Expr::Literal(l) => l.token().kind() == SyntaxKind::STRING,
        ast::Expr::ParenExpr(p) => p.expr().is_some_and(|e| is_str_literal(&e)),
        ast::Expr::RefExpr(r) => r.expr().is_some_and(|e| is_str_literal(&e)),
        _ => false,
    }
}

/// Is `token`, in a macro's arguments, a `%` before a number?
pub(super) fn may_matter(token: &ra_ap_syntax::SyntaxToken) -> bool {
    match token.kind() {
        SyntaxKind::PERCENT => {
            matches!(super::next_but(token, &[]), Some(SyntaxKind::INT_NUMBER | SyntaxKind::MINUS | SyntaxKind::L_PAREN))
        }
        _ => false,
    }
}

/// `Some(x)`.
fn is_some_call(expr: &ast::Expr) -> bool {
    let ast::Expr::CallExpr(call) = expr else { return false };
    let Some(ast::Expr::PathExpr(callee)) = call.expr() else { return false };
    let text = callee.syntax().text().to_string();
    matches!(text.as_str(), "Some" | "Option::Some" | "std::option::Option::Some" | "core::option::Option::Some")
        && call.arg_list().is_some_and(|l| l.args().count() == 1)
}
