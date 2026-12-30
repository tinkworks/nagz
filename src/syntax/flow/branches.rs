//! `block_scrutinee`, `blocks_in_conditions`, `collapsible_if`, `if_same_then_else`, `needless_bool_assign` and
//! `needless_ifs`.

use super::super::arguments::is_the_match_of_a_macro;
use super::options::{self, LET_CHAINS};
use super::patterns::peel_blocks;
use super::spanless::Eq;
use super::{DEEPEST, Place, Sink, bare, is_plain, peel_parens};
use crate::source::head_start;
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, HasArgList, HasAttrs};
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxKind, SyntaxNode};

/// Is there a `let` in the condition, as clippy's `has_let_expr` looks: in an operand of a binary operator?
fn has_let_expr(cond: &ast::Expr) -> bool {
    match peel_parens(cond.clone()) {
        ast::Expr::LetExpr(_) => true,
        ast::Expr::BinExpr(b) => b.lhs().is_some_and(|e| has_let_expr(&e)) || b.rhs().is_some_and(|e| has_let_expr(&e)),
        _ => false,
    }
}

/// Is this the `else` of an `if`?
fn is_else_clause(node: &SyntaxNode) -> bool {
    node.parent()
        .and_then(ast::IfExpr::cast)
        .is_some_and(|parent| matches!(parent.else_branch(), Some(ast::ElseBranch::IfExpr(i)) if i.syntax() == node))
}

/// `if a { x } else if b { y } else { z }`: the conditions, and the blocks.
fn if_sequence(first: &ast::IfExpr) -> (Vec<Option<ast::Expr>>, Vec<ast::BlockExpr>) {
    let (mut conds, mut blocks) = (Vec::new(), Vec::new());
    let mut current = first.clone();
    loop {
        conds.push(current.condition());
        let Some(then) = current.then_branch() else { return (conds, blocks) };
        blocks.push(then);
        match current.else_branch() {
            Some(ast::ElseBranch::IfExpr(next)) => current = next,
            Some(ast::ElseBranch::Block(block)) => {
                blocks.push(block);
                return (conds, blocks);
            }
            None => return (conds, blocks),
        }
    }
}

pub(super) fn if_same_then_else(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(first) = ast::IfExpr::cast(node.clone()) else { return };
    if is_else_clause(node) {
        return;
    }
    let (conds, blocks) = if_sequence(&first);
    for (i, pair) in blocks.windows(2).enumerate() {
        let lets = |c: Option<&Option<ast::Expr>>| c.and_then(Option::as_ref).is_some_and(has_let_expr);
        if lets(conds.get(i)) || lets(conds.get(i + 1)) {
            continue;
        }
        if Eq::new(true).block(&pair[0], &pair[1]) {
            sink(Lint::IfSameThenElse, node, head_start(pair[0].syntax()), "this `if` has identical blocks".into());
        }
    }
}

/// `if a {}` as a statement.
pub(super) fn needless_ifs(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(stmt) = ast::ExprStmt::cast(node.clone()) else { return };
    let Some(ast::Expr::IfExpr(e)) = stmt.expr() else { return };
    // `if a {};` is a statement with a semicolon, and the last `if` of a block is its value.
    if stmt.semicolon_token().is_some() || node.parent().is_none_or(|p| p.kind() != SyntaxKind::STMT_LIST) {
        return;
    }
    let (Some(cond), Some(then)) = (e.condition(), e.then_branch()) else { return };
    if e.else_branch().is_some() || has_let_expr(&cond) {
        return;
    }
    // Nothing between the braces, a comment and a `cfg`d out statement included.
    let bare_braces = then.syntax().descendants_with_tokens().all(|t| match t {
        NodeOrToken::Token(t) => matches!(t.kind(), SyntaxKind::L_CURLY | SyntaxKind::R_CURLY | SyntaxKind::WHITESPACE),
        NodeOrToken::Node(n) => n.kind() == SyntaxKind::STMT_LIST || n == *then.syntax(),
    });
    if bare_braces {
        sink(Lint::NeedlessIfs, e.syntax(), head_start(e.syntax()), "this `if` branch is empty".into());
    }
}

/// `if { a } {}`, and `if { let x = a; x } {}`; and the same for the scrutinee of a `match`.
pub(super) fn blocks_in_conditions(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let cond = match ast::Expr::cast(node.clone()) {
        Some(ast::Expr::IfExpr(i)) => i.condition().filter(|c| !has_let_expr(c)),
        Some(ast::Expr::MatchExpr(m)) => m.expr(),
        _ => None,
    };
    let Some(cond) = cond else { return };
    let is_match = node.kind() == SyntaxKind::MATCH_EXPR;
    let ast::Expr::BlockExpr(block) = peel_parens(cond.clone()) else { return };
    if !is_plain(&block) || block.attrs().next().is_some() {
        return;
    }
    let Some(list) = block.stmt_list() else { return };
    let stmts: Vec<_> = list.statements().filter(|s| !matches!(s, ast::Stmt::ExprStmt(e) if e.expr().is_none())).collect();
    if stmts.is_empty() {
        let Some(tail) = list.tail_expr() else { return };
        if contains_return(tail.syntax()) || leaks(&tail) {
            return;
        }
        let at = head_start(cond.syntax());
        sink(Lint::BlocksInConditions, node, at, "omit braces around single expression condition".into());
    } else {
        let keyword = if is_match { "a `match` scrutinee" } else { "an `if` condition" };
        let message = format!(
            "in {keyword}, avoid complex blocks or closures with blocks; instead, move the block or closure higher and bind it with a `let`"
        );
        sink(Lint::BlocksInConditions, node, head_start(node), message.into());
    }
}

/// A `return` or a `?` in `node`, but in a closure: a `?` is a `return`, and so are the words of a macro's tokens.
fn contains_return(node: &SyntaxNode) -> bool {
    let mut skip_to = None;
    for element in counted(node.descendants_with_tokens()) {
        if skip_to.is_some_and(|end| element.text_range().end() <= end) {
            continue;
        }
        skip_to = None;
        match element {
            NodeOrToken::Node(n) if n.kind() == SyntaxKind::CLOSURE_EXPR => skip_to = Some(n.text_range().end()),
            NodeOrToken::Node(n) if matches!(n.kind(), SyntaxKind::RETURN_EXPR | SyntaxKind::TRY_EXPR | SyntaxKind::BECOME_EXPR) => {
                return true;
            }
            NodeOrToken::Token(t) if matches!(t.kind(), SyntaxKind::RETURN_KW | SyntaxKind::QUESTION) => return true,
            _ => {}
        }
    }
    false
}

/// Is `e` a place, or made of places and plain values, so that it has no temporary to keep? clippy asks the types of
/// what it borrows; this takes what a call returns, which is borrowed where it is used as a receiver or a scrutinee,
/// for something that may leak.
fn leaks(e: &ast::Expr) -> bool {
    leaks_inside(e, 0)
}

fn leaks_inside(e: &ast::Expr, depth: usize) -> bool {
    use ast::Expr as E;
    if depth >= DEEPEST {
        return true;
    }
    let call_like = |e: &ast::Expr| {
        matches!(
            peel_parens(e.clone()),
            E::CallExpr(_)
                | E::MethodCallExpr(_)
                | E::MacroExpr(_)
                | E::AwaitExpr(_)
                | E::TryExpr(_)
                | E::IfExpr(_)
                | E::MatchExpr(_)
                | E::BlockExpr(_)
                | E::LoopExpr(_)
                | E::WhileExpr(_)
                | E::ForExpr(_)
        )
    };
    let borrowed = |e: Option<ast::Expr>| e.is_some_and(|e| call_like(&e) || leaks_inside(&e, depth + 1));
    let consumed = |e: Option<ast::Expr>| e.is_some_and(|e| leaks_inside(&e, depth + 1));
    match e {
        E::Literal(_) | E::PathExpr(_) | E::ClosureExpr(_) => false,
        E::ParenExpr(p) => consumed(p.expr()),
        E::BlockExpr(b) => {
            b.stmt_list().is_none_or(|l| l.statements().next().is_some() || l.tail_expr().is_none_or(|t| leaks_inside(&t, depth + 1)))
        }
        E::PrefixExpr(p) => {
            if p.op_kind() == Some(ast::UnaryOp::Deref) {
                borrowed(p.expr())
            } else {
                consumed(p.expr())
            }
        }
        E::RefExpr(r) => borrowed(r.expr()),
        E::FieldExpr(f) => borrowed(f.expr()),
        E::IndexExpr(i) => borrowed(i.base()) || consumed(i.index()),
        E::CastExpr(c) => consumed(c.expr()),
        E::BinExpr(b) => consumed(b.lhs()) || consumed(b.rhs()),
        E::CallExpr(c) => consumed(c.expr()) || c.arg_list().is_none_or(|a| a.args().any(|x| leaks_inside(&x, depth + 1))),
        E::MethodCallExpr(m) => borrowed(m.receiver()) || m.arg_list().is_none_or(|a| a.args().any(|x| leaks_inside(&x, depth + 1))),
        E::TupleExpr(t) => t.fields().any(|x| leaks_inside(&x, depth + 1)),
        E::ArrayExpr(a) => a.exprs().any(|x| leaks_inside(&x, depth + 1)),
        E::MacroExpr(m) => !m.macro_call().and_then(|c| c.path()).is_some_and(|p| {
            p.qualifier().is_none()
                && matches!(
                    bare(&p.syntax().text().to_string()),
                    "line" | "column" | "file" | "stringify" | "concat" | "env" | "option_env"
                )
        }),
        _ => true,
    }
}

/// A scrutinee in braces, before edition 2024: `match { f() } {}` and `if let A = { f() } {}`. The `match` that `matches!` makes is none of the file's.
pub(super) fn block_scrutinee(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if config.flow.edition >= 2024 || is_the_match_of_a_macro(node, outside) {
        return;
    }
    let scrutinee = match ast::Expr::cast(node.clone()) {
        Some(ast::Expr::MatchExpr(m)) => m.expr(),
        Some(ast::Expr::LetExpr(l)) => l.expr(),
        _ => None,
    };
    let Some(scrutinee) = scrutinee else { return };
    let ast::Expr::BlockExpr(block) = peel_parens(scrutinee.clone()) else { return };
    if !is_plain(&block) {
        return;
    }
    let Some(list) = block.stmt_list() else { return };
    if list.statements().all(|s| matches!(&s, ast::Stmt::ExprStmt(e) if e.expr().is_none())) && list.tail_expr().is_some() {
        sink(Lint::BlockScrutinee, node, head_start(scrutinee.syntax()), "this scrutinee is wrapped in a block".into());
    }
}

/// `if c { x = true } else { x = false }`.
pub(super) fn needless_bool_assign(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(e) = ast::IfExpr::cast(node.clone()) else { return };
    let (Some(cond), Some(then), Some(ast::ElseBranch::Block(other))) = (e.condition(), e.then_branch(), e.else_branch()) else { return };
    if has_let_expr(&cond) {
        return;
    }
    let (Some(a), Some(b)) = (assigned_bool(ast::Expr::BlockExpr(then)), assigned_bool(ast::Expr::BlockExpr(other))) else { return };
    // A comment anywhere in the `if` is something that a fix would delete.
    if Eq::new(true).expr(&a, &b) && !node.descendants_with_tokens().any(|t| t.kind() == SyntaxKind::COMMENT) {
        sink(Lint::NeedlessBoolAssign, node, head_start(node), "this if-then-else expression assigns a bool literal".into());
    }
}

/// clippy's `peel_blocks_with_stmt`: a block with one expression or one statement is that.
pub(crate) fn peel_blocks_with_stmt(mut e: ast::Expr) -> ast::Expr {
    loop {
        e = peel_parens(e);
        let ast::Expr::BlockExpr(b) = &e else { return e };
        if !is_plain(b) {
            return e;
        }
        let Some(list) = b.stmt_list() else { return e };
        let stmts: Vec<_> = list.statements().filter(|s| !matches!(s, ast::Stmt::ExprStmt(e) if e.expr().is_none())).collect();
        let next = match (stmts.as_slice(), list.tail_expr()) {
            ([], Some(tail)) => tail,
            ([ast::Stmt::ExprStmt(s)], None) => match s.expr() {
                Some(inner) => inner,
                None => return e,
            },
            _ => return e,
        };
        e = next;
    }
}

/// The place that `x = true` or `x = false` assigns to.
fn assigned_bool(e: ast::Expr) -> Option<ast::Expr> {
    let ast::Expr::BinExpr(assign) = peel_blocks_with_stmt(e) else { return None };
    if assign.op_kind() != Some(ast::BinaryOp::Assignment { op: None }) {
        return None;
    }
    let ast::Expr::Literal(lit) = peel_blocks(assign.rhs()?)? else { return None };
    matches!(lit.kind(), ast::LiteralKind::Bool(_)).then(|| assign.lhs())?
}

/// `if a { if b { .. } }`.
pub(super) fn collapsible_if(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(outer) = ast::IfExpr::cast(node.clone()) else { return };
    let (Some(cond), Some(then), None) = (outer.condition(), outer.then_branch(), outer.else_branch()) else { return };
    let can_chain = || config.flow.edition >= 2024 && options::meets(options::msrv_at(node, config.flow.msrv), LET_CHAINS);
    let is_let = |c: &ast::Expr| matches!(c, ast::Expr::LetExpr(_));
    if is_let(&cond) && !can_chain() {
        return;
    }
    let Some(list) = then.stmt_list() else { return };
    // The one expression of the block: its value, or the only statement with a semicolon.
    let stmts: Vec<_> = list.statements().filter(|s| !matches!(s, ast::Stmt::ExprStmt(e) if e.expr().is_none())).collect();
    let (inner, holder) = match (stmts.as_slice(), list.tail_expr()) {
        ([], Some(tail)) => (tail.clone(), tail.syntax().clone()),
        ([ast::Stmt::ExprStmt(s)], None) if s.semicolon_token().is_some() => match s.expr() {
            Some(e) => (e, s.syntax().clone()),
            None => return,
        },
        _ => return,
    };
    let ast::Expr::IfExpr(inner) = peel_parens(inner) else { return };
    let (Some(inner_cond), None) = (inner.condition(), inner.else_branch()) else { return };
    if is_let(&inner_cond) && !can_chain() {
        return;
    }
    // Attributes on the inner `if` are something in the way, and so are comments, unless the options say they aren't.
    // A doc comment is an attribute too.
    if inner.attrs().next().is_some() || inner.doc_comments().next().is_some() {
        return;
    }
    for t in list.syntax().children_with_tokens().take_while(|e| *e != NodeOrToken::Node(holder.clone())) {
        let significant = match t.kind() {
            SyntaxKind::L_CURLY | SyntaxKind::WHITESPACE => false,
            SyntaxKind::COMMENT => !config.flow.commented_code,
            _ => true,
        };
        if significant {
            return;
        }
    }
    // A `#[cfg(..)]` after it, which may leave nothing after it in a build.
    let after = list.syntax().children_with_tokens().skip_while(|e| *e != NodeOrToken::Node(holder.clone())).skip(1);
    if after.into_iter().any(|e| matches!(&e, NodeOrToken::Node(n) if n.descendants().any(|d| ast::Attr::cast(d).is_some_and(|a| a.simple_name().is_some_and(|n| n == "cfg"))))) {
        return;
    }
    // The level is the inner `if`'s, and the place is the outer one's.
    sink(Lint::CollapsibleIf, inner.syntax(), head_start(node), "this `if` statement can be collapsed".into());
}
