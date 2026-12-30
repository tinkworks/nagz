//! `suspicious_operation_groupings` of clippy's `nursery`: `a.x == b.x && a.y == b.y && a.z == b.y`, where one of the operations of a
//! sequence doesn't have the names that the others lead one to expect.
//!
//! Ported from clippy's `suspicious_operation_groupings.rs` (rust-clippy at `rust-1.100.0`), an early pass that compares the names in the two sides
//! of each operation, in their order, and nothing else of them.

use super::arguments::is_wrapper;
use super::restrictions::is_built;
use super::scan::wanted;
use super::{Place, Sink, bare};
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, BinaryOp, HasAttrs};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, TextRange, WalkEvent};
use std::cell::RefCell;
use std::collections::HashSet;

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::SuspiciousOperationGroupings];

thread_local! {
    /// The places that have been reported in the tree of this root: an operation is in more than one sequence, and is reported once.
    static REPORTED: RefCell<Option<(SyntaxNode, HashSet<TextRange>)>> = const { RefCell::new(None) };
}

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(kind, K::BIN_EXPR | K::BLOCK_EXPR | K::IF_EXPR | K::PAREN_EXPR | K::PREFIX_EXPR)
}

/// Run the lint on the expression `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !wanted(Lint::SuspiciousOperationGroupings) || is_wrapper(node, outside) {
        return;
    }
    let Some(expr) = ast::Expr::cast(node.clone()).filter(is_an_expression) else { return };
    let mut ops = Vec::new();
    chained(&expr, &mut ops);
    of_ifs(&expr, &mut ops);
    if ops.len() < 2 {
        return;
    }
    let mut found = Vec::new();
    found.extend(suspicious(&ops.iter().collect::<Vec<_>>()));
    let mut kinds: Vec<BinaryOp> = Vec::new();
    for op in &ops {
        if !kinds.contains(&op.op) {
            kinds.push(op.op);
        }
    }
    for kind in kinds {
        found.extend(suspicious(&ops.iter().filter(|o| o.op == kind).collect::<Vec<_>>()));
    }
    for at in found {
        if is_new(node, at) && is_built(node, config, outside) {
            sink(Lint::SuspiciousOperationGroupings, node, at.start(), "this sequence of operators looks suspiciously like a bug".into());
        }
    }
}

/// Is `at` the first finding there, in the tree of `node`?
fn is_new(node: &SyntaxNode, at: TextRange) -> bool {
    let Some(root) = node.ancestors().last() else { return false };
    REPORTED.with_borrow_mut(|reported| {
        if reported.as_ref().is_none_or(|(of, _)| *of != root) {
            *reported = Some((root, HashSet::new()));
        }
        reported.as_mut().is_some_and(|(_, places)| places.insert(at))
    })
}

/// Is `expr` an expression to rustc, and no body? The block of a function, of a loop or of an `if` that holds isn't one.
fn is_an_expression(expr: &ast::Expr) -> bool {
    use SyntaxKind as K;
    let ast::Expr::BlockExpr(block) = expr else { return true };
    if !is_plain(block) {
        return false;
    }
    match block.syntax().parent() {
        Some(around) if around.kind() == K::IF_EXPR => {
            let first = ast::IfExpr::cast(around).and_then(|i| i.then_branch());
            first.is_none_or(|b| b != *block)
        }
        Some(around) => !matches!(around.kind(), K::FN | K::FOR_EXPR | K::LET_ELSE | K::LOOP_EXPR | K::WHILE_EXPR),
        None => false,
    }
}

/// `{ .. }` and `unsafe { .. }`, not `async { .. }` and the like, which are other kinds of expression.
fn is_plain(block: &ast::BlockExpr) -> bool {
    block.async_token().is_none() && block.const_token().is_none() && block.try_block_modifier().is_none()
}

/// An operation of two sides.
struct Operation {
    op: BinaryOp,
    at: TextRange,
    left: ast::Expr,
    right: ast::Expr,
}

/// The two sides of `expr`, when it is an operation and no assignment.
fn sides(expr: &ast::Expr) -> Option<Operation> {
    let ast::Expr::BinExpr(e) = expr else { return None };
    let op = e.op_kind().filter(|op| !matches!(op, BinaryOp::Assignment { .. }))?;
    Some(Operation { op, at: e.syntax().text_range(), left: e.lhs()?, right: e.rhs()? })
}

/// What `(expr)`, `!expr`, `-expr` and `*expr` hold.
fn inside(expr: &ast::Expr) -> Option<ast::Expr> {
    match expr {
        ast::Expr::ParenExpr(e) => e.expr(),
        ast::Expr::PrefixExpr(e) => e.expr(),
        _ => None,
    }
}

/// `expr` without what [`inside`] takes off.
fn stripped(expr: &ast::Expr) -> ast::Expr {
    counted(std::iter::successors(Some(expr.clone()), inside)).last().unwrap_or_else(|| expr.clone())
}

/// Clippy's `chained_binops`: the operations on both sides of `expr`, down to those whose sides aren't operations both.
fn chained(expr: &ast::Expr, out: &mut Vec<Operation>) {
    if let Some(whole) = sides(&stripped(expr)) {
        pairs(&whole, out);
    }
}

/// Clippy's `chained_binops_helper`: whether both sides of `whole` are operations. Its work grows with those of them that are.
fn pairs(whole: &Operation, out: &mut Vec<Operation>) -> bool {
    let (Some(left), Some(right)) = (sides(&stripped(&whole.left)), sides(&stripped(&whole.right))) else { return false };
    for side in [left, right] {
        if !pairs(&side, out) {
            out.push(side);
        }
    }
    true
}

/// Clippy's `if_statement_binops`: the operations in the condition of an `if`, or of each one that is a statement of a block.
fn of_ifs(expr: &ast::Expr, out: &mut Vec<Operation>) {
    match expr {
        ast::Expr::IfExpr(e) => {
            if let Some(condition) = e.condition() {
                chained(&condition, out);
            }
        }
        ast::Expr::ParenExpr(e) => {
            if let Some(e) = e.expr() {
                of_ifs(&e, out);
            }
        }
        ast::Expr::BlockExpr(block) if is_plain(block) => {
            let Some(list) = block.stmt_list() else { return };
            let statements = counted(list.statements()).filter_map(|s| if let ast::Stmt::ExprStmt(e) = s { e.expr() } else { None });
            statements.chain(list.tail_expr()).for_each(|e| of_ifs(&e, out));
        }
        _ => {}
    }
}

/// How the names of two sides differ, by their places in the order of the names.
#[derive(Clone, Copy, PartialEq)]
enum Difference {
    None,
    One(usize),
    Two(usize, usize),
    /// More than two, or sides that can't be compared.
    Unlike,
}

/// The names in `expr`, in their order; `None` where a macro or an attribute may have more.
fn names(expr: &ast::Expr) -> Option<Vec<String>> {
    use SyntaxKind as K;
    let mut out = Vec::new();
    for event in counted(expr.syntax().preorder_with_tokens()) {
        match event {
            WalkEvent::Enter(NodeOrToken::Node(n)) if matches!(n.kind(), K::MACRO_CALL | K::ATTR) => return None,
            WalkEvent::Enter(NodeOrToken::Token(t)) => {
                let is_name = matches!(t.kind(), K::IDENT | K::LIFETIME_IDENT | K::SELF_KW | K::SELF_TYPE_KW | K::SUPER_KW | K::CRATE_KW);
                // `a.0`.
                let is_field = || t.kind() == K::INT_NUMBER && t.parent().is_some_and(|p| p.kind() == K::NAME_REF);
                if is_name || is_field() {
                    out.push(bare(t.text()).to_string());
                }
            }
            _ => {}
        }
    }
    Some(out)
}

/// Whether rustc has one kind for both expressions, and clippy looks at that kind.
fn are_alike(left: &ast::Expr, right: &ast::Expr) -> bool {
    /// What tells apart the expressions that are of one kind here, and not there.
    fn finer(e: &ast::Expr) -> u8 {
        match e {
            ast::Expr::BinExpr(e) => match e.op_kind() {
                Some(BinaryOp::Assignment { op: None }) => 1,
                Some(BinaryOp::Assignment { op: Some(_) }) => 2,
                _ => 0,
            },
            ast::Expr::ArrayExpr(e) => u8::from(e.semicolon_token().is_some()),
            ast::Expr::BlockExpr(e) if e.async_token().is_some() => 1,
            ast::Expr::BlockExpr(e) if e.const_token().is_some() => 2,
            ast::Expr::BlockExpr(e) if e.try_block_modifier().is_some() => 3,
            _ => 0,
        }
    }
    let kind = left.syntax().kind();
    kind == right.syntax().kind() && kind != SyntaxKind::UNDERSCORE_EXPR && finer(left) == finer(right)
}

fn difference(op: &Operation, left: &[String], right: &[String]) -> Difference {
    if !are_alike(&stripped(&op.left), &stripped(&op.right)) || left.len() != right.len() {
        return Difference::Unlike;
    }
    let mut differ = left.iter().zip(right).enumerate().filter(|(_, (l, r))| l != r).map(|(i, _)| i);
    match (differ.next(), differ.next(), differ.next()) {
        (None, ..) => Difference::None,
        (Some(one), None, _) => Difference::One(one),
        (Some(one), Some(two), None) => Difference::Two(one, two),
        _ => Difference::Unlike,
    }
}

/// Clippy's `is_useless_with_eq_exprs`: `eq_op` is for an operation on the same thing twice.
fn is_useless_on_one(op: BinaryOp) -> bool {
    use ast::ArithOp as A;
    !matches!(op, BinaryOp::ArithOp(A::Add | A::Mul | A::Rem | A::Shl | A::Shr))
}

/// Clippy's `check_binops`: the operation of `ops` that doesn't fit the others.
fn suspicious(ops: &[&Operation]) -> Option<TextRange> {
    if ops.len() < 2 {
        return None;
    }
    let mut sides = Vec::with_capacity(ops.len());
    let (mut singles, mut same, mut double, mut expected) = (0, None, None, None);
    for (i, op) in ops.iter().enumerate() {
        let has_attrs = |e: &ast::Expr| e.attrs().next().is_some();
        if has_attrs(&op.left) || has_attrs(&op.right) {
            return None;
        }
        let (left, right) = (names(&op.left)?, names(&op.right)?);
        match difference(op, &left, &right) {
            Difference::None if is_useless_on_one(op.op) => return None,
            Difference::None => same = Some(i),
            Difference::One(at) => {
                singles += 1;
                if *expected.get_or_insert(at) != at {
                    return None;
                }
            }
            Difference::Two(one, two) => double = Some((i, one, two)),
            Difference::Unlike => return None,
        }
        sides.push((left, right));
    }
    let expected = expected?;
    match (same, double) {
        // Another of them has a name there that this one could have.
        (Some(i), None) => {
            let (left, right) = &sides[i];
            let others = || sides.iter().enumerate().filter(move |(other, _)| *other != i).map(|(_, names)| names);
            let differs = |own: &[String], other: &[String]| own.get(expected).zip(other.get(expected)).is_some_and(|(a, b)| a != b);
            others().any(|(l, r)| differs(left, l) || differs(right, r)).then(|| ops[i].at)
        }
        (None, Some((i, one, two))) => (singles == ops.len() - 1 && (one == expected || two == expected)).then(|| ops[i].at),
        _ => None,
    }
}

/// The least operations that the arguments of a macro of std's have where the lint finds something: `a + b && c + d`.
pub(super) const FEWEST: usize = 3;

/// Is the token, after a value, an operation that the lint looks at?
pub(super) fn is_operation(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    let is_arithmetic = matches!(kind, K::CARET | K::MINUS | K::PERCENT | K::PLUS | K::SLASH | K::STAR);
    let is_comparison = matches!(kind, K::BANG | K::EQ | K::EQ2 | K::GTEQ | K::L_ANGLE | K::LTEQ | K::NEQ | K::R_ANGLE);
    is_arithmetic || is_comparison || matches!(kind, K::AMP | K::AMP2 | K::PIPE | K::PIPE2 | K::SHL | K::SHR)
}

/// Is the lint on?
pub(super) fn is_on() -> bool {
    wanted(Lint::SuspiciousOperationGroupings)
}

/// What the lint gets wrong, which [`Lint::gap`] says.
pub(crate) const GAP: &str = "a sequence in which an operation has a macro's call or an attribute, which is left alone; code that a macro writes or gets as its arguments, but \
     for std's; code under a `cfg` that a feature or a target decides";

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use crate::Lint;

    fn found(body: &str) -> Vec<(u32, u32)> {
        places(Lint::SuspiciousOperationGroupings, &format!("fn f() {{\n{body}\n}}"))
    }

    #[test]
    fn an_operation_that_does_not_fit_is_found_once() {
        assert_eq!(found("a.x == b.x && a.y == b.y && a.z == b.y"), [(2, 29)]);
        assert_eq!(found("a.x == b.x && a.y == b.y && a.z == b.z"), []);
        assert_eq!(found("a.x == b.x && a.y == a.y && a.z == b.z"), []);
        assert_eq!(found("a.x * a.x + a.y * b.y"), [(2, 1)]);
        assert_eq!(found("(a.0 * b.0) + (a.1 * b.1) + (a.2 * a.2)"), [(2, 30)]);
    }

    #[test]
    fn sides_of_another_kind_are_not_compared() {
        assert_eq!(found("a.x == 1 && a.y == b.y && a.z == b.y"), []);
        assert_eq!(found("a.x == m!() && a.y == b.y && a.z == b.y"), []);
    }

    #[test]
    fn the_ifs_of_a_block_are_read_together() {
        let ifs = "if a.x < b.x && a.y < b.y { 1 } else { 2 };";
        assert_eq!(found(ifs), []);
        assert_eq!(found("if a.x < b.x && a.y < b.y && a.z < b.y { 1 } else { 2 };"), [(2, 30)]);
        assert_eq!(found("assert!(a.x < b.x && a.y < b.y && a.z < b.y);"), [(2, 35)]);
    }
}
