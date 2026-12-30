//! The suggestions on expressions and statements that `--fix` leaves alone.

use super::sugg::{Sugg, peel_parens};
use super::{Applicability, At, Suggestion, edit, either, insert, maybe, span, unsure};
use crate::source::head_start;
use crate::syntax::flow::options::{meets, msrv_at};
use crate::syntax::{last_reserve, peel_blocks, repeated_operand};
use ra_ap_syntax::ast::{self, ArithOp, AstNode, HasArgList};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, TextRange, TextSize};

/// `'a'..'z'` as `'a'..='z'`.
pub(super) fn inclusive(at: &At<'_>) -> Option<Suggestion> {
    let rest = &at.text[usize::from(at.start)..];
    // Only characters are before the dots, also where nagz has tokens.
    let start = &rest[..rest.find("..")?];
    let is_old = !meets(msrv_at(at.node, at.config.flow.msrv), (1, 26, 0));
    if is_old || start.contains("/*") || start.contains("//") {
        return None;
    }
    let dots = TextRange::at(at.start + TextSize::of(start), TextSize::of(".."));
    maybe("use an inclusive range", vec![edit(dots, "..=")])
}

/// `match { a } {}` as `match a {}`, or with a `let` before it.
pub(super) fn scrutinee(at: &At<'_>) -> Option<Suggestion> {
    let (scrutinee, is_let) = match ast::Expr::cast(at.node.clone())? {
        ast::Expr::MatchExpr(m) => (m.expr()?, false),
        ast::Expr::LetExpr(l) => (l.expr()?, true),
        _ => return None,
    };
    let ast::Expr::BlockExpr(block) = peel_parens(scrutinee.clone())? else { return None };
    let value = at.source(block.stmt_list()?.tail_expr()?.syntax().text_range());
    let (mut outer, mut keyword) = (at.node.clone(), if is_let { "`if let`" } else { "`match`" });
    if is_let {
        // As clippy looks for it: the outermost `if` in the item, or in the first `while` around, which is then the one.
        let is_item = |n: &SyntaxNode| ast::Item::can_cast(n.kind()) && n.kind() != SyntaxKind::MACRO_CALL;
        for around in at.node.ancestors().skip(1).take_while(|n| !is_item(n)) {
            if around.kind() == SyntaxKind::WHILE_EXPR {
                (outer, keyword) = (around, "`while let`");
                break;
            } else if around.kind() == SyntaxKind::IF_EXPR {
                outer = around;
            }
        }
    }
    let (start, range) = (head_start(&outer), scrutinee.syntax().text_range());
    let bound = format!("let res = {value};\n{}", " ".repeat(at.indent(start)));
    let early = "to drop temporaries early, move them to a separate local binding (or update your `Cargo.toml` to the 2024 edition)";
    either([
        maybe(format!("to drop temporaries after the surrounding {keyword}, remove the block"), vec![edit(range, value)]),
        maybe(early, vec![insert(start, &bound), edit(range, "res")]),
    ])
}

/// `a += a + b` as `a += b`, or as `a = a + a + b`.
pub(super) fn assign_op(at: &At<'_>) -> Option<Suggestion> {
    let whole = ast::BinExpr::cast(at.node.clone())?;
    let (op, rhs, other) = repeated_operand(&whole)?;
    let (sign, is_associative) = match op {
        ArithOp::Add => ("+", true),
        ArithOp::Mul => ("*", true),
        ArithOp::BitAnd => ("&", true),
        ArithOp::BitOr => ("|", true),
        ArithOp::BitXor => ("^", true),
        ArithOp::Sub => ("-", false),
        ArithOp::Div => ("/", false),
        ArithOp::Rem => ("%", false),
        ArithOp::Shl => ("<<", false),
        ArithOp::Shr => (">>", false),
    };
    let target = whole.lhs()?;
    let (a, b) = (at.source(target.syntax().text_range()), at.source(other.syntax().text_range()));
    let (left, right) = (Sugg::of(at, &target)?, Sugg::of(at, &ast::Expr::BinExpr(rhs))?);
    let right = if is_associative { right.to_string() } else { format!("({right})") };
    let long = format!("{a} = {left} {sign} {right}");
    let range = whole.syntax().text_range();
    let help = format!("did you mean `{a} = {a} {sign} {b}` or `{long}`? Consider replacing it with");
    // Its attributes would be what it starts with.
    if range.start() != at.start {
        return None;
    }
    either([maybe(help, vec![edit(range, format!("{a} {sign}= {b}"))]), maybe("or", vec![edit(range, long)])])
}

/// `x & 15 == 0` as `x.trailing_zeros() >= 4`.
pub(super) fn trailing_zeros(at: &At<'_>) -> Option<Suggestion> {
    let whole = ast::BinExpr::cast(at.node.clone())?;
    let ast::Expr::BinExpr(masked) = peel_parens(whole.lhs()?)? else { return None };
    let ast::Expr::Literal(mask) = peel_parens(masked.rhs()?)? else { return None };
    let ast::LiteralKind::IntNumber(mask) = mask.kind() else { return None };
    let value = Sugg::of(at, &masked.lhs()?)?.receiver();
    let new = format!("{value}.trailing_zeros() >= {}", mask.value().ok()?.count_ones());
    let range = whole.syntax().text_range();
    if range.start() == at.start { maybe("try", vec![edit(range, new)]) } else { None }
}

/// `let mut v = Vec::new(); v.reserve(n);` as `let mut v = Vec::with_capacity(n);`.
pub(super) fn with_capacity(at: &At<'_>) -> Option<Suggestion> {
    let first = at.token()?.parent_ancestors().filter_map(ast::Stmt::cast).find(|s| head_start(s.syntax()) == at.start)?;
    let value = match &first {
        ast::Stmt::LetStmt(l) => l.initializer()?,
        ast::Stmt::ExprStmt(s) => match s.expr()? {
            ast::Expr::BinExpr(a) => a.rhs()?,
            _ => return None,
        },
        ast::Stmt::Item(_) => return None,
    };
    let last = last_reserve(&first)?;
    let ast::Expr::MethodCallExpr(call) = last.expr()? else { return None };
    let count = call.arg_list()?.args().next()?;
    let before = at.source(span(at.start, value.syntax().text_range().start())?);
    let new = format!("{before}Vec::with_capacity({});", at.source(count.syntax().text_range()));
    let range = span(at.start, last.syntax().text_range().end())?;
    let help = "consider using `Vec::with_capacity(/* Space hint */)`";
    unsure(Applicability::HasPlaceholders, help, vec![edit(range, new)])
}

/// `Some(a).filter(|_| b)` as `b.then_some(a)`.
pub(super) fn then_some(at: &At<'_>) -> Option<Suggestion> {
    use ast::Expr as E;
    let call = ast::MethodCallExpr::cast(at.node.clone())?;
    let ast::Expr::CallExpr(some) = peel_parens(call.receiver()?)? else { return None };
    let ast::Expr::ClosureExpr(closure) = call.arg_list()?.args().next()? else { return None };
    let (value, body) = (some.arg_list()?.args().next()?, closure.body()?);
    let has_comment = body.syntax().descendants_with_tokens().any(|t| t.kind() == SyntaxKind::COMMENT);
    let condition = if has_comment { body } else { inside_blocks(body)? };
    // Clippy has the text of what a macro makes there.
    if matches!(peel_parens(value.clone())?, ast::Expr::MacroExpr(_)) || call.syntax().text_range().start() != at.start {
        return None;
    }
    // It adds them to what has some, too.
    let binds_less = matches!(
        peel_parens(condition.clone())?,
        E::BinExpr(_)
            | E::PrefixExpr(_)
            | E::RefExpr(_)
            | E::CastExpr(_)
            | E::RangeExpr(_)
            | E::ClosureExpr(_)
            | E::LetExpr(_)
            | E::ReturnExpr(_)
            | E::BreakExpr(_)
            | E::ContinueExpr(_)
    );
    let text = at.source(condition.syntax().text_range());
    let text = if binds_less { format!("({text})") } else { text.to_string() };
    let new = format!("{text}.then_some({})", at.source(value.syntax().text_range()));
    maybe("consider using `bool::then_some` instead", vec![edit(call.syntax().text_range(), new)])
}

/// What the blocks around `e` hold, with the parentheses that are around that.
fn inside_blocks(e: ast::Expr) -> Option<ast::Expr> {
    let inner = peel_blocks(e.clone())?;
    let within = inner.syntax().ancestors().skip(1).take_while(|n| n.kind() == SyntaxKind::PAREN_EXPR);
    within.last().map_or(Some(inner), ast::Expr::cast)
}

/// `.truncate(true)` after the `.create(true)`.
pub(super) fn truncate(at: &At<'_>) -> Option<Suggestion> {
    let call = at.token()?.parent_ancestors().find_map(ast::MethodCallExpr::cast)?;
    maybe("add", vec![insert(call.syntax().text_range().end(), ".truncate(true)")])
}
