//! `if_not_else`: `if !x { a } else { b }` and `if x != y { a } else { b }`.

use super::{Sink, peel_parens};
use crate::Lint;
use crate::tokens::expr_start;
use ra_ap_syntax::ast::{self, ArithOp, AstNode, BinaryOp, CmpOp, ElseBranch, HasName, UnaryOp};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

/// Run the lint on `node`, an `if`.
pub(super) fn check(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(this) = ast::IfExpr::cast(node.clone()) else { return };
    // `else if` is left alone, and so is an `if` with no `else`.
    if !matches!(this.else_branch(), Some(ElseBranch::Block(_))) {
        return;
    }
    let Some(cond) = this.condition().and_then(peel_parens) else { return };
    let message = match cond {
        ast::Expr::PrefixExpr(p) if p.op_kind() == Some(UnaryOp::Not) => "unnecessary boolean `not` operation",
        // Not `… != 0`, as these are likely to be bit tests.
        ast::Expr::BinExpr(b) if b.op_kind() == Some(BinaryOp::CmpOp(CmpOp::Eq { negated: true })) => {
            match b.rhs().and_then(peel_parens).map(|rhs| value(&rhs, node)) {
                Some(Value::Is(0) | Value::Unknown) | None => return,
                Some(_) => "unnecessary `!=` operation",
            }
        }
        _ => return,
    };
    // `else if !a { .. } else { .. }` just shuffles the condition around.
    if node
        .parent()
        .and_then(ast::IfExpr::cast)
        .is_some_and(|p| matches!(p.else_branch(), Some(ElseBranch::IfExpr(e)) if e.syntax() == node))
    {
        return;
    }
    sink(Lint::IfNotElse, node, expr_start(node), message.into());
}

/// What clippy's `integer_const` makes of an expression, as far as it is written.
#[derive(Debug, PartialEq)]
enum Value {
    /// An integer constant of this value.
    Is(i128),
    /// Not a constant integer: a variable, a call, a float.
    Not,
    /// A constant that this can't read.
    Unknown,
}

/// The value of `expr`, which is in `at`'s file.
fn value(expr: &ast::Expr, at: &SyntaxNode) -> Value {
    value_in(expr, at, 0)
}

fn value_in(expr: &ast::Expr, at: &SyntaxNode, depth: usize) -> Value {
    use ast::Expr as E;
    if depth > 8 {
        return Value::Unknown;
    }
    match expr {
        E::Literal(l) => match l.token().kind() {
            SyntaxKind::INT_NUMBER => int(l.token().text()).map_or(Value::Not, Value::Is),
            _ => Value::Not,
        },
        E::ParenExpr(p) => p.expr().map_or(Value::Unknown, |e| value_in(&e, at, depth + 1)),
        E::PrefixExpr(p) => match (p.op_kind(), p.expr().map(|e| value_in(&e, at, depth + 1))) {
            (Some(UnaryOp::Neg), Some(Value::Is(v))) => v.checked_neg().map_or(Value::Unknown, Value::Is),
            (_, Some(Value::Not)) if p.op_kind() == Some(UnaryOp::Neg) => Value::Not,
            // `*x`, `!x`: what it is depends on a type.
            (Some(UnaryOp::Deref), _) => Value::Not,
            _ => Value::Unknown,
        },
        E::BinExpr(b) => {
            let (Some(l), Some(r)) = (b.lhs(), b.rhs()) else { return Value::Unknown };
            let (l, r) = (value_in(&l, at, depth + 1), value_in(&r, at, depth + 1));
            let Some(BinaryOp::ArithOp(op)) = b.op_kind() else {
                // A comparison, a `&&`, an assignment: a `bool` or `()`.
                return Value::Not;
            };
            match (l, r) {
                (Value::Is(l), Value::Is(r)) => arithmetic(op, l, r).map_or(Value::Unknown, Value::Is),
                (Value::Not, _) | (_, Value::Not) => Value::Not,
                _ => Value::Unknown,
            }
        }
        E::CastExpr(c) => match c.expr().map(|e| value_in(&e, at, depth + 1)) {
            Some(Value::Is(0)) => Value::Is(0),
            // A small one is the same in any integer type, and no integer in the others.
            Some(Value::Is(v)) if (-127..=127).contains(&v) => Value::Is(v),
            Some(Value::Not) => Value::Not,
            _ => Value::Unknown,
        },
        E::PathExpr(p) => p.path().map_or(Value::Unknown, |path| path_value(&path, at, depth)),
        E::BlockExpr(_) | E::IfExpr(_) | E::MatchExpr(_) | E::MacroExpr(_) | E::LoopExpr(_) => Value::Unknown,
        _ => Value::Not,
    }
}

fn arithmetic(op: ArithOp, l: i128, r: i128) -> Option<i128> {
    match op {
        ArithOp::Add => l.checked_add(r),
        ArithOp::Sub => l.checked_sub(r),
        ArithOp::Mul => l.checked_mul(r),
        ArithOp::Div => l.checked_div(r),
        ArithOp::Rem => l.checked_rem(r),
        ArithOp::Shl => u32::try_from(r).ok().and_then(|r| l.checked_shl(r)).filter(|_| r < 64),
        ArithOp::Shr => u32::try_from(r).ok().and_then(|r| l.checked_shr(r)).filter(|_| r < 64),
        ArithOp::BitAnd => Some(l & r),
        ArithOp::BitOr => Some(l | r),
        ArithOp::BitXor => Some(l ^ r),
    }
}

/// The value of an integer literal's text, with its suffix.
fn int(text: &str) -> Option<i128> {
    let (radix, digits) = match text.get(..2) {
        Some("0x") => (16, &text[2..]),
        Some("0o") => (8, &text[2..]),
        Some("0b") => (2, &text[2..]),
        _ => (10, text),
    };
    let end = if radix == 16 { digits.find(['i', 'u']) } else { digits.find(|c: char| !(c.is_ascii_digit() || c == '_')) };
    let digits = &digits[..end.unwrap_or(digits.len())];
    let mut value: i128 = 0;
    for c in digits.chars().filter(|&c| c != '_') {
        value = value.checked_mul(radix.into())?.checked_add(c.to_digit(radix)?.into())?;
    }
    Some(value)
}

/// A path as a value: a variable, a variant, a constant of this file or one that is only a name here.
fn path_value(path: &ast::Path, at: &SyntaxNode, depth: usize) -> Value {
    let Some(name) = path.segment().and_then(|s| s.name_ref()) else { return Value::Unknown };
    let name = name.text().to_string();
    let is_constant = name.chars().any(char::is_alphabetic) && !name.chars().any(char::is_lowercase);
    let first = std::iter::successors(Some(path.clone()), ast::Path::qualifier).last().and_then(|p| p.segment()?.name_ref());
    if path.qualifier().is_some() {
        // `u8::MIN`.
        let Some(first) = first.map(|f| f.text().to_string()) else { return Value::Unknown };
        let signed = first.starts_with('i');
        let is_int = ["u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize"].contains(&first.as_str());
        return match (is_int, name.as_str()) {
            (true, "MIN") if !signed => Value::Is(0),
            (true, "MIN" | "MAX" | "BITS") => Value::Is(1),
            _ if is_constant => Value::Unknown,
            _ => Value::Not,
        };
    }
    if !is_constant {
        return Value::Not;
    }
    // A constant of this file, by its name.
    let Some(root) = at.ancestors().last() else { return Value::Unknown };
    let mut found = root
        .descendants()
        .filter_map(ast::Const::cast)
        .filter(|c| c.name().is_some_and(|n| n.text() == name.as_str()))
        .map(|c| c.body().map_or(Value::Unknown, |b| value_in(&b, &root, depth + 1)));
    match (found.next(), found.next()) {
        (Some(v), None) => v,
        _ => Value::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use crate::Lint;
    use crate::syntax::tests::places;

    fn found(body: &str) -> Vec<(u32, u32)> {
        places(Lint::IfNotElse, &format!("fn f(a: bool, b: u8, c: u8, o: Option<u8>) {{\n{body}\n}}\n"))
    }

    #[test]
    fn a_not_or_an_unequal_with_an_else_is_found() {
        assert_eq!(found("if !a { 1 } else { 2 };"), [(2, 1)]);
        assert_eq!(found("if b != c { 1 } else { 2 };"), [(2, 1)]);
        assert_eq!(found("if (!a) { 1 } else { 2 };"), [(2, 1)]);
        assert_eq!(found("if !(b == c) { 1 } else { 2 };"), [(2, 1)]);
        assert_eq!(found("if b != 1 { 1 } else { 2 };"), [(2, 1)]);
        assert_eq!(found("if b != c() { 1 } else { 2 };"), [(2, 1)]);
        assert_eq!(found("let x = (if !a { 1 } else { 2 });"), [(2, 9)]);
        assert_eq!(found("if !a { 1 } else { if !a { 3 } else { 2 } };"), [(2, 1), (2, 20)]);
        assert_eq!(found("if !a { if !a { 1 } else { 3 } } else { 2 };"), [(2, 1), (2, 9)]);
    }

    #[test]
    fn what_has_no_else_block_or_is_not_a_negation_is_not() {
        assert_eq!(found("if !a { 1 };"), []);
        assert_eq!(found("if !a { 1 } else if b == 1 { 2 } else { 3 };"), []);
        assert_eq!(found("if b == c { 1 } else { 2 };"), []);
        assert_eq!(found("if b < c { 1 } else { 2 };"), []);
        assert_eq!(found("if !a && b == c { 1 } else { 2 };"), []);
        assert_eq!(found("if let Some(x) = o { 1 } else { 2 };"), []);
        assert_eq!(found("if let Some(x) = o && x != 3 { 1 } else { 2 };"), []);
        assert_eq!(found("while !a { 1 }"), []);
        assert_eq!(found("let x = !a;"), []);
    }

    #[test]
    fn an_else_if_is_left_alone_and_a_block_in_an_else_is_not() {
        assert_eq!(found("if b == c { 1 } else if !a { 2 } else { 3 };"), []);
        assert_eq!(found("if b == c { 1 } else if b != c { 2 } else { 3 };"), []);
        assert_eq!(found("if b == c { 1 } else { if !a { 2 } else { 3 } };"), [(2, 24)]);
    }

    #[test]
    fn a_comparison_with_zero_is_a_bit_test() {
        for rhs in
            ["0", "0u8", "0_u8", "0x0", "0b0", "0o0", "(0)", "((0))", "1 - 1", "0 * 5", "-0", "0 as u8", "2 - 1 - 1", "u8::MIN", "ZERO"]
        {
            assert_eq!(found(&format!("if b != {rhs} {{ 1 }} else {{ 2 }};")), [], "{rhs}");
        }
        for rhs in ["1", "0.0", "'a'", "u8::MAX", "i8::MIN", "-1", "c", "c.min(0)", "0 + 1", "1u8", "0x10", "None", "Foo::Bar", "(1)"] {
            assert_eq!(found(&format!("if b != {rhs} {{ 1 }} else {{ 2 }};")), [(2, 1)], "{rhs}");
        }
    }

    #[test]
    fn a_constant_is_read_from_its_file() {
        let found = |consts: &str| places(Lint::IfNotElse, &format!("{consts}\nfn f(b: u8) {{ if b != NAME {{ 1 }} else {{ 2 }}; }}\n"));
        assert_eq!(found("const NAME: u8 = 0;"), []);
        assert_eq!(found("const NAME: u8 = 1;"), [(2, 15)]);
        assert_eq!(found("const NAME: u8 = 1 - 1;"), []);
        assert_eq!(found("const NAME: u8 = OTHER;"), []);
        assert_eq!(found("const OTHER: u8 = 3; const NAME: u8 = OTHER;"), [(2, 15)]);
        // Where it is from isn't known.
        assert_eq!(found("use other::NAME;"), []);
        assert_eq!(found(""), []);
    }

    #[test]
    fn a_zero_in_another_type_does_not_count_for_a_float() {
        assert_eq!(places(Lint::IfNotElse, "fn f(x: f64) { if x != 0.0 { 1 } else { 2 }; }"), [(1, 16)]);
    }
}
