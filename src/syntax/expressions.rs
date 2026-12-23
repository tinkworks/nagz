//! `double_parens`, `int_plus_one`, `multi_assignments`, `needless_else`, `option_env_unwrap`, `precedence` and
//! `precedence_bits`.

use super::scan::wanted;
use super::{Place, Sink, after, arguments, bare, before, between};
use crate::Lint;
use crate::source::head_start;
use crate::work::counted;
use ra_ap_syntax::ast::{self, ArithOp, BinaryOp, CmpOp, Ordering, UnaryOp};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode};

pub(super) fn check(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if matches!(node.kind(), SyntaxKind::CALL_EXPR | SyntaxKind::METHOD_CALL_EXPR) {
        lone_argument(node, outside, sink);
        // The rest is about a method of something other than a place.
        if node.first_child().is_none_or(|n| !matches!(n.kind(), SyntaxKind::CLOSURE_EXPR | SyntaxKind::MACRO_EXPR)) {
            return;
        }
    }
    let Some(expr) = ast::Expr::cast(node.clone()) else { return };
    match &expr {
        ast::Expr::ParenExpr(e) => nested_parens(e, outside, sink),
        ast::Expr::MethodCallExpr(e) => {
            closure_receiver(e, sink);
            option_env(e, sink);
        }
        ast::Expr::IfExpr(e) => needless_else(e, sink),
        ast::Expr::BinExpr(e) => match e.op_kind() {
            Some(BinaryOp::ArithOp(op)) => precedence(op, e, sink),
            Some(BinaryOp::CmpOp(CmpOp::Ord { ordering, strict: false })) => int_plus_one(ordering, e, sink),
            Some(BinaryOp::Assignment { op: None }) => multi_assignments(e, outside, sink),
            _ => {}
        },
        _ => {}
    }
}

const PARENS: &str = "unnecessary parentheses";

/// `((x))` and `((x, y))`.
fn nested_parens(outer: &ast::ParenExpr, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(inner @ (ast::Expr::ParenExpr(_) | ast::Expr::TupleExpr(_))) = outer.expr() else { return };
    // As the one argument of a call it has been reported at the same place.
    let list = outer.syntax().parent().and_then(ast::ArgList::cast);
    let argument = list.is_some_and(|l| {
        let is_the_macro_s = l.syntax().parent().is_some_and(|call| arguments::is_wrapper(&call, outside));
        !is_the_macro_s && is_only(&l, outer.syntax())
    });
    if !argument && stands_in_parens(inner.syntax()) {
        sink(Lint::DoubleParens, outer.syntax(), head_start(outer.syntax()), PARENS.into());
    }
}

/// `f((x))`.
fn lone_argument(call: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(list) = call.last_child().and_then(ast::ArgList::cast) else { return };
    if let Some(argument) = list.syntax().first_child().filter(|n| n.kind() == SyntaxKind::PAREN_EXPR)
        && is_only(&list, &argument)
        && !arguments::is_wrapper(call, outside)
    {
        sink(Lint::DoubleParens, call, head_start(&argument), PARENS.into());
    }
}

fn is_only(list: &ast::ArgList, argument: &SyntaxNode) -> bool {
    counted(list.args()).nth(1).is_none() && stands_in_parens(argument)
}

/// Is `node`, which is in parentheses itself, all there is in others? A comment or a comma is something.
fn stands_in_parens(node: &SyntaxNode) -> bool {
    node.first_token().is_some_and(|t| t.kind() == SyntaxKind::L_PAREN)
        && before(node).is_some_and(|t| t.kind() == SyntaxKind::L_PAREN)
        && after(node).is_some_and(|t| t.kind() == SyntaxKind::R_PAREN)
}

fn precedence(op: ArithOp, e: &ast::BinExpr, sink: &mut Sink<'_>) {
    let shift = matches!(op, ArithOp::Shl | ArithOp::Shr);
    if !shift && !matches!(op, ArithOp::BitAnd | ArithOp::BitOr | ArithOp::BitXor) {
        return;
    }
    let beside = |wanted: fn(ArithOp) -> bool| {
        [e.lhs(), e.rhs()].into_iter().flatten().any(|side| {
            let ast::Expr::BinExpr(side) = side else { return false };
            matches!(side.op_kind(), Some(BinaryOp::ArithOp(op)) if wanted(op))
        })
    };
    let lint = if beside(|op| matches!(op, ArithOp::Add | ArithOp::Sub | ArithOp::Mul | ArithOp::Div | ArithOp::Rem)) {
        Lint::Precedence
    } else if !shift && wanted(Lint::PrecedenceBits) && beside(|op| matches!(op, ArithOp::Shl | ArithOp::Shr)) {
        Lint::PrecedenceBits
    } else {
        return;
    };
    sink(lint, e.syntax(), head_start(e.syntax()), "operator precedence might not be obvious".into());
}

/// `|x| -> T { x }.method()`.
fn closure_receiver(call: &ast::MethodCallExpr, sink: &mut Sink<'_>) {
    let Some(ast::Expr::ClosureExpr(closure)) = call.receiver() else { return };
    // Any other body takes the call, and what looks otherwise is `gen` in an edition where it is a name.
    if closure.ret_type().is_some() || matches!(closure.body(), Some(ast::Expr::RangeExpr(_))) {
        sink(Lint::Precedence, call.syntax(), head_start(call.syntax()), "precedence might not be obvious".into());
    }
}

fn option_env(call: &ast::MethodCallExpr, sink: &mut Sink<'_>) {
    if !call.name_ref().is_some_and(|n| matches!(bare(n.text()), "unwrap" | "expect")) {
        return;
    }
    let Some(ast::Expr::MacroExpr(receiver)) = call.receiver() else { return };
    // `std::option_env!` is another name to clippy.
    let path = receiver.macro_call().and_then(|m| m.path());
    if path.is_some_and(|p| p.syntax().text() == "option_env") {
        let message = "this will panic at run-time if the environment variable doesn't exist at compile-time";
        sink(Lint::OptionEnvUnwrap, call.syntax(), head_start(call.syntax()), message.into());
    }
}

fn needless_else(e: &ast::IfExpr, sink: &mut Sink<'_>) {
    let (Some(then), Some(ast::ElseBranch::Block(block)), Some(word)) = (e.then_branch(), e.else_branch(), e.else_token()) else { return };
    // Nothing but `else`, the braces and space: a comment, an attribute or a `;` is something.
    let blank = |k: SyntaxKind| matches!(k, SyntaxKind::L_CURLY | SyntaxKind::R_CURLY | SyntaxKind::WHITESPACE);
    let empty = block.stmt_list().is_some_and(|list| list.syntax().children_with_tokens().all(|e| blank(e.kind())));
    if empty && !between(then.syntax(), block.syntax()).contains('/') {
        sink(Lint::NeedlessElse, e.syntax(), word.text_range().start(), "this `else` branch is empty".into());
    }
}

fn is_one(e: &ast::Expr) -> bool {
    let ast::Expr::Literal(l) = e else { return false };
    matches!(l.kind(), ast::LiteralKind::IntNumber(n) if n.value() == Ok(1) && !n.suffix().is_some_and(|s| s.starts_with('f')))
}

/// `x + 1` or `1 + x`.
fn is_plus_one(e: Option<ast::Expr>) -> bool {
    let Some(ast::Expr::BinExpr(e)) = e else { return false };
    e.op_kind() == Some(BinaryOp::ArithOp(ArithOp::Add)) && (e.rhs().is_some_and(|r| is_one(&r)) || e.lhs().is_some_and(|l| is_one(&l)))
}

/// `x - 1` or `-1 + x`.
fn is_minus_one(e: Option<ast::Expr>) -> bool {
    let Some(ast::Expr::BinExpr(e)) = e else { return false };
    match e.op_kind() {
        Some(BinaryOp::ArithOp(ArithOp::Sub)) => e.rhs().is_some_and(|r| is_one(&r)),
        Some(BinaryOp::ArithOp(ArithOp::Add)) => {
            let Some(ast::Expr::PrefixExpr(minus)) = e.lhs() else { return false };
            minus.op_kind() == Some(UnaryOp::Neg) && minus.expr().is_some_and(|x| is_one(&x))
        }
        _ => false,
    }
}

fn int_plus_one(ordering: Ordering, e: &ast::BinExpr, sink: &mut Sink<'_>) {
    let found = match ordering {
        Ordering::Greater => is_minus_one(e.lhs()) || is_plus_one(e.rhs()),
        Ordering::Less => is_plus_one(e.lhs()) || is_minus_one(e.rhs()),
    };
    if found {
        sink(Lint::IntPlusOne, e.syntax(), head_start(e.syntax()), "unnecessary `>= y + 1` or `x - 1 >=`".into());
    }
}

/// Is `e` an assignment, perhaps in parentheses or the one expression of a block?
fn is_assignment(e: Option<ast::Expr>) -> bool {
    let mut e = e;
    loop {
        e = match e {
            Some(ast::Expr::ParenExpr(p)) => p.expr(),
            Some(ast::Expr::BlockExpr(b)) if b.async_token().is_none() && b.const_token().is_none() && b.gen_token().is_none() => {
                let Some(list) = b.stmt_list().filter(|l| l.statements().next().is_none()) else { return false };
                list.tail_expr()
            }
            Some(ast::Expr::BinExpr(b)) => return b.op_kind() == Some(BinaryOp::Assignment { op: None }),
            _ => return false,
        }
    }
}

fn multi_assignments(e: &ast::BinExpr, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if (is_assignment(e.lhs()) || is_assignment(e.rhs())) && !arguments::is_named(e.syntax(), outside) {
        sink(Lint::MultiAssignments, e.syntax(), head_start(e.syntax()), "assignments don't nest intuitively".into());
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::Lint;

    #[test]
    fn the_place_is_the_parentheses_or_the_whole_expression() {
        // clippy 1.100.1's places (2026-12-20).
        assert_eq!(places(Lint::DoubleParens, "fn f() { g(h((1)), ((2)), ((3, 4))); }"), [(1, 14), (1, 20), (1, 27)]);
        assert_eq!(places(Lint::Precedence, "fn f() { let a = b\n+ 1 << 2; }"), [(1, 18)]);
        assert_eq!(places(Lint::NeedlessElse, "fn f() { if a { b() }\n  else {} }"), [(2, 3)]);
        assert_eq!(places(Lint::OptionEnvUnwrap, "fn f() { g(option_env!(\"A\").unwrap()) }"), [(1, 12)]);
    }

    #[test]
    fn a_named_argument_s_name_is_not_assigned_to() {
        let count = |text: &str| places(Lint::MultiAssignments, &format!("fn f() {{ {text}; }}")).len();
        assert_eq!(count(r#"println!("{a:?}", a = b = c)"#), 0);
        assert_eq!(count(r#"println!("{a:?}", a = b = d = c)"#), 1);
        assert_eq!(count("dbg!(a = b = c)"), 1);
        assert_eq!(places(Lint::OptionEnvUnwrap, "fn f() { option_env!(\"A\").r#unwrap() }"), [(1, 10)]);
    }

    #[test]
    fn a_shift_beside_a_bit_operation_is_another_lint_s() {
        // clippy 1.100.1's answers (2026-12-23): a `+` on either side makes it `precedence`'s.
        let which = |text: &str| {
            let text = format!("fn f() {{ let x = {text}; }}");
            [Lint::Precedence, Lint::PrecedenceBits].map(|lint| places(lint, &text).len())
        };
        assert_eq!(which("a << 8 | b"), [0, 1]);
        assert_eq!(which("a & b >> 1"), [0, 1]);
        assert_eq!(which("a << 8 | b + 1"), [1, 0]);
        assert_eq!(which("a << b << 1"), [0, 0]);
        assert_eq!(which("(a << 8) | b"), [0, 0]);
        assert_eq!(which("vec![a << 8 | b]"), [0, 1]);
    }

    #[test]
    fn a_closure_has_its_own_message() {
        let got = found(Lint::Precedence, "fn f() { |a| -> u8 { a }.g(); }");
        assert_eq!(got, [(1, 10, "precedence might not be obvious".to_string())]);
        assert_eq!(found(Lint::Precedence, "fn f() { b.iter(|| gen.generate().unwrap()); }"), []);
    }
}
