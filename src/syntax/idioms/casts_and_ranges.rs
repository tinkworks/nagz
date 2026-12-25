//! `zero_ptr`: `0 as *const T`, and `needless_parens_on_range_literals`: `(0)..10`.

use super::{Place, Sink, in_const, msrv_allows, peel_parens};
use crate::tokens::expr_start;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, RangeItem};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};

/// Run the lints of this file on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    match node.kind() {
        SyntaxKind::CAST_EXPR => zero_ptr(node, config, outside, sink),
        SyntaxKind::RANGE_EXPR => needless_parens(node, sink),
        _ => {}
    }
}

/// The value of an integer literal, or `None` for a number that isn't one (a float, or an integer with a float suffix).
pub(crate) fn int_value(text: &str) -> Option<u128> {
    let (radix, digits) = match text.get(..2) {
        Some("0x") => (16, &text[2..]),
        Some("0o") => (8, &text[2..]),
        Some("0b") => (2, &text[2..]),
        _ => (10, text),
    };
    let end = digits.find(['i', 'u']).unwrap_or(digits.len());
    let (digits, suffix) = digits.split_at(end);
    if !suffix.is_empty() && !is_int_suffix(suffix) {
        return None;
    }
    // A decimal one with a float's suffix, or a float, has no integer value.
    if radix == 10 && digits.contains(['.', 'e', 'E', 'f']) {
        return None;
    }
    let mut value: u128 = 0;
    for c in digits.chars().filter(|&c| c != '_') {
        value = value.saturating_mul(u128::from(radix)).saturating_add(u128::from(c.to_digit(radix)?));
    }
    Some(value)
}

pub(super) fn is_int_suffix(suffix: &str) -> bool {
    ["i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize"].contains(&suffix)
}

/// `0 as *const _` and `0 as *mut T`.
fn zero_ptr(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(message) = ast::CastExpr::cast(node.clone()).and_then(|cast| zero_cast(&cast)) else { return };
    // Constants could not call `ptr::null` before 1.24.
    if in_const(node, outside) && !msrv_allows(node, outside, config, 24) {
        return;
    }
    sink(Lint::ZeroPtr, node, expr_start(node), message.into());
}

/// What clippy says of `cast`, if it is a literal 0's to a pointer.
fn zero_cast(cast: &ast::CastExpr) -> Option<&'static str> {
    let ast::Expr::Literal(from) = cast.expr().and_then(peel_parens)? else { return None };
    let token = from.token();
    let is_zero = token.kind() == SyntaxKind::INT_NUMBER && int_value(token.text()) == Some(0);
    if is_zero { zero_to(&cast.ty()?) } else { None }
}

/// What clippy says of a cast of a 0 to `ty`, if that is a pointer.
pub(crate) fn zero_to(ty: &ast::Type) -> Option<&'static str> {
    let ast::Type::PtrType(to) = ty else { return None };
    Some(if to.mut_token().is_some() { "`0 as *mut _` detected" } else { "`0 as *const _` detected" })
}

/// Is `token`, in a macro's arguments, a `0` that a cast follows (`0 as`, `(0) as`)?
pub(crate) fn is_zero_cast(token: &SyntaxToken) -> bool {
    int_value(token.text()) == Some(0) && super::next_but(token, &[SyntaxKind::R_PAREN]) == Some(SyntaxKind::AS_KW)
}

/// Is `token` a literal alone in parentheses with a range's `..` or `..=` before or after them?
pub(crate) fn is_parenthesized_bound(token: &SyntaxToken) -> bool {
    let solid = |next: bool| {
        let near = |t: &SyntaxToken| if next { t.next_token() } else { t.prev_token() };
        std::iter::successors(near(token), near).map(|t| t.kind()).find(|k| !k.is_trivia())
    };
    solid(false) == Some(SyntaxKind::L_PAREN) && solid(true) == Some(SyntaxKind::R_PAREN) && {
        // In a macro's tokens the dots of a range are apart.
        let range = |t: Option<SyntaxToken>| {
            t.is_some_and(|t| {
                let dot = |t: Option<SyntaxToken>| t.is_some_and(|t| t.kind() == SyntaxKind::DOT);
                matches!(t.kind(), SyntaxKind::DOT2 | SyntaxKind::DOT2EQ)
                    || (t.kind() == SyntaxKind::DOT && (dot(t.next_token()) || dot(t.prev_token())))
            })
        };
        let outside = |next: bool| {
            let first = if next { token.next_token() } else { token.prev_token() };
            let step = |t: &SyntaxToken| if next { t.next_token() } else { t.prev_token() };
            // The parenthesis, then what is beyond it.
            std::iter::successors(first, step).filter(|t| !t.kind().is_trivia()).nth(1)
        };
        range(outside(false)) || range(outside(true))
    }
}

pub(crate) const PARENS: &str = "needless parenthesis on range literals can be removed";

/// A literal, or a range's, in parentheses.
fn needless_parens(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(range) = ast::RangeExpr::cast(node.clone()) else { return };
    for (operand, _) in parenthesized(&range) {
        sink(Lint::NeedlessParensOnRangeLiterals, node, expr_start(operand.syntax()), PARENS.into());
    }
}

/// The bounds of `range` that are a literal in parentheses, each with the literal.
pub(crate) fn parenthesized(range: &ast::RangeExpr) -> impl Iterator<Item = (ast::Expr, ast::Literal)> + use<> {
    [(range.start(), true), (range.end(), false)].into_iter().filter_map(|(operand, is_start)| {
        let operand = operand.filter(|e| matches!(e, ast::Expr::ParenExpr(_)))?;
        let ast::Expr::Literal(literal) = peel_parens(operand.clone())? else { return None };
        may_lose_parens(&literal, is_start).then_some((operand, literal))
    })
}

/// Whether the parentheses around `literal`, a range's bound, do nothing. A float with no suffix at the start of a range: `(1.0)..` may be
/// there to keep `1.` from being read as `1.0`.
pub(crate) fn may_lose_parens(literal: &ast::Literal, is_start: bool) -> bool {
    let token = literal.token();
    let suffixed = ["f16", "f32", "f64", "f128"].iter().any(|s| token.text().ends_with(s));
    !is_start || token.kind() != SyntaxKind::FLOAT_NUMBER || suffixed
}

#[cfg(test)]
mod tests {
    use super::int_value;

    #[test]
    fn an_integer_s_value_is_read_through_its_form() {
        for (text, want) in [
            ("0", Some(0)),
            ("0_0", Some(0)),
            ("0x0", Some(0)),
            ("0b1_0", Some(2)),
            ("0usize", Some(0)),
            ("0f32", None),
            ("1.0", None),
            ("0xfu8", Some(15)),
            ("0x1f32", Some(0x1f32)),
        ] {
            assert_eq!(int_value(text), want, "{text}");
        }
    }
}
