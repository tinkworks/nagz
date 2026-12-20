//! Code whose spaces say something else than its tokens: `possible_missing_comma`, `possible_missing_else`,
//! `suspicious_assignment_formatting`, `suspicious_else_formatting` and `suspicious_unary_op_formatting`.

use super::{Place, Sink, arguments, between};
use crate::Lint;
use crate::source::head_start;
use crate::work::counted;
use ra_ap_syntax::ast::{self, ArithOp, BinaryOp, LogicOp, UnaryOp};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};
use std::cell::OnceCell;

pub(super) fn check(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    match node.kind() {
        SyntaxKind::BIN_EXPR if node.last_child().is_some_and(|n| n.kind() == SyntaxKind::PREFIX_EXPR) => {
            if let Some(e) = ast::BinExpr::cast(node.clone()) {
                unary_right(&e, outside, sink);
            }
        }
        SyntaxKind::IF_EXPR => {
            missing_else(node, sink);
            if let Some(e) = ast::IfExpr::cast(node.clone()) {
                else_on_its_line(&e, sink);
            }
        }
        SyntaxKind::ARRAY_EXPR => {
            // In `[x; n]` nothing can miss a comma. Looked for once, and only when an element may.
            let repeats = OnceCell::new();
            let repeats = || *repeats.get_or_init(|| counted(node.children_with_tokens()).any(|e| e.kind() == SyntaxKind::SEMICOLON));
            for element in node.children().filter(|n| n.kind() == SyntaxKind::BIN_EXPR).filter_map(ast::BinExpr::cast) {
                if let Some(at) = missing_comma(&element).filter(|_| !repeats()) {
                    sink(Lint::PossibleMissingComma, node, at, "possibly missing a comma here".into());
                }
            }
        }
        _ => {}
    }
}

/// `a =- b` and `a &&! b`.
fn unary_right(e: &ast::BinExpr, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let (Some(lhs), Some(ast::Expr::PrefixExpr(rhs)), Some(op)) = (e.lhs(), e.rhs(), e.op_token()) else { return };
    let (Some(unary), Some(operand), Some(sign)) = (rhs.op_kind(), rhs.expr(), rhs.op_token()) else { return };
    // What a macro made has a place of its own.
    if matches!(lhs, ast::Expr::MacroExpr(_)) || op.text_range().end() != sign.text_range().start() {
        return;
    }
    let unary = match unary {
        UnaryOp::Deref => "*",
        UnaryOp::Not => "!",
        UnaryOp::Neg => "-",
    };
    let at = lhs.syntax().text_range().end();
    match e.op_kind() {
        Some(BinaryOp::Assignment { op: None }) if !arguments::is_named(e.syntax(), outside) => {
            let message = format!("this looks like you are trying to use `.. {unary}= ..`, but you really are doing `.. = ({unary} ..)`");
            sink(Lint::SuspiciousAssignmentFormatting, e.syntax(), at, message.into());
        }
        Some(BinaryOp::ArithOp(_) | BinaryOp::LogicOp(_) | BinaryOp::CmpOp(_))
            if !matches!(operand, ast::Expr::MacroExpr(_)) && after_sign(&sign, &operand).ends_with(' ') =>
        {
            let op = op.text();
            let message = format!("by not having a space between `{op}` and `{unary}` it looks like `{op}{unary}` is a single operator");
            sink(Lint::SuspiciousUnaryOpFormatting, e.syntax(), at, message.into());
        }
        _ => {}
    }
}

/// What is between a unary operator and its operand.
fn after_sign(sign: &SyntaxToken, operand: &ast::Expr) -> String {
    let next = std::iter::successors(sign.next_token(), SyntaxToken::next_token);
    next.take_while(|t| t.text_range().start() < operand.syntax().text_range().start()).map(|t| t.text().to_string()).collect()
}

/// A line that ends after `else`.
fn else_on_its_line(e: &ast::IfExpr, sink: &mut Sink<'_>) {
    let (Some(then), Some(other)) = (e.then_branch(), e.else_branch()) else { return };
    let (other, desc) = match &other {
        ast::ElseBranch::Block(b) => (b.syntax(), "{..}"),
        ast::ElseBranch::IfExpr(i) => (i.syntax(), "if"),
    };
    let text = between(then.syntax(), other);
    let Some((before, after)) = text.split_once("else").filter(|_| !text.contains('/')) else { return };
    let Some((_, after)) = after.split_once('\n') else { return };
    // `}`, `else` and `{` on a line each.
    let allman = before.split_once('\n').is_some_and(|(_, rest)| !rest.contains('\n')) && !after.contains('\n');
    if desc == "if" || !allman {
        let message = format!("this is an `else {desc}` but the formatting might hide it");
        sink(Lint::SuspiciousElseFormatting, e.syntax(), then.syntax().text_range().end(), message.into());
    }
}

/// Where a comma may be missing in an element of an array: before a line that starts with `-`, `*` or `&&`, no further in
/// than the line before.
fn missing_comma(e: &ast::BinExpr) -> Option<TextSize> {
    let like_unary = matches!(e.op_kind(), Some(BinaryOp::LogicOp(LogicOp::And) | BinaryOp::ArithOp(ArithOp::Mul | ArithOp::Sub)));
    let (true, Some(lhs), Some(op)) = (like_unary, e.lhs(), e.op_token()) else { return None };
    let end = lhs.syntax().text_range().end();
    let mut gap = std::iter::successors(op.prev_token(), SyntaxToken::prev_token).take_while(|t| t.text_range().start() >= end);
    let found = !matches!(lhs, ast::Expr::MacroExpr(_))
        && gap.any(|t| t.text().contains('\n'))
        && arguments::column(&op) <= lhs.syntax().first_token().map_or(0, |t| arguments::column(&t));
    found.then_some(end)
}

/// The `if` of a statement and, on its line, a block or another `if`.
fn missing_else(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(first) = node.parent().and_then(ast::ExprStmt::cast).filter(|s| s.semicolon_token().is_none()) else { return };
    let first = first.syntax();
    let Some(second) = first.next_sibling() else { return };
    let expr = match ast::ExprStmt::cast(second.clone()) {
        Some(statement) => statement.expr(),
        None => ast::Expr::cast(second.clone()),
    };
    let Some(expr) = expr else { return };
    let looks_like = match &expr {
        ast::Expr::IfExpr(_) => "an `else if`",
        ast::Expr::BlockExpr(b) if is_plain(b) => "an `else {..}`",
        _ => return,
    };
    let has_attribute = head_start(expr.syntax()) != expr.syntax().text_range().start();
    if !has_attribute
        && between(first, &second).chars().all(|c| c != '\n' && c.is_whitespace())
        && let Some(list) = first.parent()
    {
        let message = format!("this looks like {looks_like} but the `else` is missing");
        sink(Lint::PossibleMissingElse, &list, first.text_range().end(), message.into());
    }
}

/// Is `block` only a block, perhaps with a label or `unsafe`?
fn is_plain(block: &ast::BlockExpr) -> bool {
    block.async_token().is_none() && block.const_token().is_none() && block.gen_token().is_none() && block.try_block_modifier().is_none()
}

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use crate::Lint;

    #[test]
    fn the_place_is_after_what_comes_first() {
        assert_eq!(places(Lint::SuspiciousAssignmentFormatting, "fn f() { a =- 1; }"), [(1, 11)]);
        assert_eq!(places(Lint::SuspiciousUnaryOpFormatting, "fn f() { a &&! b; }"), [(1, 11)]);
        assert_eq!(places(Lint::SuspiciousElseFormatting, "fn f() { if a {} else\nif b {} }"), [(1, 17)]);
        assert_eq!(places(Lint::PossibleMissingElse, "fn f() { if a {} if b {} }"), [(1, 17)]);
        assert_eq!(places(Lint::PossibleMissingComma, "const A: [i8; 1] = [\n  1\n  - 2];"), [(2, 4)]);
        assert_eq!(places(Lint::PossibleMissingComma, "const A: [i8; 1] = [\n  1\n  - 2; 1];"), []);
    }

    #[test]
    fn an_array_that_starts_in_a_macro_s_line_has_its_column() {
        assert_eq!(places(Lint::PossibleMissingComma, "fn f() {\n    vec![1\n        - 2, 3];\n}\n"), [(2, 11)]);
        assert_eq!(places(Lint::PossibleMissingComma, "fn f() {\nvec![1\n        - 2, 3];\n}\n"), []);
    }
}
