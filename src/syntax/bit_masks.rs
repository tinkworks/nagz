//! `decimal_bitwise_operands`, ported from `operators/decimal_bitwise_operands.rs` in clippy's source (1.100.1).

use super::Sink;
use crate::Lint;
use ra_ap_syntax::ast::{self, ArithOp, AstNode, BinaryOp};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

const DECIMAL_BITWISE: &str = "using decimal literal for bitwise operation";

/// Is `text`, a number's token, one that `decimal_bitwise_operands` can say something of?
pub(super) fn is_odd(text: &str) -> bool {
    decimal_value(text).is_some_and(|v| !is_simple(v))
}

pub(super) fn check(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(bin) = ast::BinExpr::cast(node.clone()) else { return };
    let bitwise = |op: ArithOp| matches!(op, ArithOp::BitAnd | ArithOp::BitOr | ArithOp::BitXor);
    let is_bitwise = match bin.op_kind() {
        Some(BinaryOp::ArithOp(op) | BinaryOp::Assignment { op: Some(op) }) => bitwise(op),
        _ => false,
    };
    if !is_bitwise {
        return;
    }
    for operand in [bin.lhs(), bin.rhs()].into_iter().flatten() {
        if let Some(literal) = decimal_literal(&operand) {
            sink(Lint::DecimalBitwiseOperands, node, literal, DECIMAL_BITWISE.into());
        }
    }
}

/// The start of the decimal literal that `expr` is, through what clippy looks through: a block's value, a cast,
/// a unary operator and a reference.
fn decimal_literal(expr: &ast::Expr) -> Option<ra_ap_syntax::TextSize> {
    let mut expr = expr.clone();
    loop {
        expr = match &expr {
            ast::Expr::ParenExpr(e) => e.expr()?,
            ast::Expr::BlockExpr(b) if b.async_token().is_none() && b.const_token().is_none() => b.stmt_list()?.tail_expr()?,
            ast::Expr::CastExpr(e) => e.expr()?,
            ast::Expr::PrefixExpr(e) => e.expr()?,
            ast::Expr::RefExpr(e) => e.expr()?,
            ast::Expr::Literal(l) => {
                let token = l.token();
                let value = (token.kind() == SyntaxKind::INT_NUMBER).then(|| decimal_value(token.text())).flatten()?;
                return (!is_simple(value)).then(|| token.text_range().start());
            }
            _ => return None,
        };
    }
}

/// A single digit, or a power of two, or one less than one.
fn is_simple(value: u128) -> bool {
    value <= 9 || value.is_power_of_two() || value.wrapping_add(1).is_power_of_two()
}

/// The value of a decimal integer, as it is written, with its suffix and underscores left out.
fn decimal_value(text: &str) -> Option<u128> {
    let digits = text.trim_start_matches(|c: char| c.is_ascii_digit() || c == '_');
    let number = &text[..text.len() - digits.len()];
    if number.is_empty() || !(digits.is_empty() || digits.starts_with(['i', 'u'])) {
        return None;
    }
    number.replace('_', "").parse().ok()
}

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use crate::Lint;

    /// Where, from the start of the expression `text`, the lint points.
    fn at(text: &str) -> Vec<usize> {
        let before = "fn f(x: u32, y: &mut u32) { let _ = ";
        places(Lint::DecimalBitwiseOperands, &format!("{before}{text}; }}"))
            .iter()
            .map(|&(_, column)| column as usize - 1 - before.len())
            .collect()
    }

    #[test]
    fn an_operand_is_looked_at_through_what_clippy_looks_through() {
        assert_eq!(at("x & 100"), [4]);
        assert_eq!(at("100 | x"), [0]);
        assert_eq!(at("x ^ (-(100 as u32))"), [7]);
        assert_eq!(at("x & { 1; &100 }"), [10]);
        assert_eq!(at("12 & 14"), [0, 5]);
        for text in
            ["x & 9", "x & 128", "x & 127", "x & 0x64", "x + 100", "x & (100 + 1)", "x & 100.0 as u32", "x & 1_f32 as u32", "x & y(100)"]
        {
            assert_eq!(at(text), [] as [usize; 0], "{text}");
        }
    }

    #[test]
    fn an_assignment_is_one_too() {
        let text = "fn f(x: &mut u32) { *x &= 100; *x += 100; *x ^= 250; }";
        assert_eq!(places(Lint::DecimalBitwiseOperands, text), [(1, 27), (1, 49)]);
    }
}
