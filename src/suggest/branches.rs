//! The suggestions that write an `if` in another way.

use super::control::reindented;
use super::sugg::{Binding, Sugg, binding, peel_parens, with_parens};
use super::{At, Suggestion, edit, span, sure};
use crate::syntax::peel_blocks_with_stmt;
use ra_ap_syntax::ast::{self, AstNode, AstToken, HasArgList, HasAttrs};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

/// Clippy's `is_parent_stmt`: `outer`, an `if` with its parentheses, is a statement, or all that a block has.
fn is_statement(outer: &SyntaxNode) -> bool {
    let Some(parent) = outer.parent() else { return false };
    match ast::StmtList::cast(parent.clone()) {
        Some(list) => list.statements().all(|s| matches!(s, ast::Stmt::ExprStmt(e) if e.expr().is_none())),
        None => parent.kind() == SyntaxKind::EXPR_STMT,
    }
}

/// Is `outer` what an `else` has?
fn is_after_else(outer: &SyntaxNode) -> bool {
    let of = outer.parent().and_then(ast::IfExpr::cast);
    of.is_some_and(|of| matches!(of.else_branch(), Some(ast::ElseBranch::IfExpr(e)) if e.syntax() == outer))
}

/// The `if` that the finding is on, when it has no attribute: clippy's span has those.
fn plain_if(at: &At<'_>) -> Option<(ast::IfExpr, SyntaxNode)> {
    let this = ast::IfExpr::cast(at.node.clone()).filter(|i| i.attrs().next().is_none())?;
    let outer = with_parens(this.syntax());
    Some((this, outer))
}

/// The bool that `e` is, in blocks and parentheses.
fn bool_literal(e: ast::Expr) -> Option<bool> {
    match peel_blocks_with_stmt(e) {
        ast::Expr::Literal(l) => match l.kind() {
            ast::LiteralKind::Bool(value) => Some(value),
            _ => None,
        },
        _ => None,
    }
}

/// `if a { true } else { false }` as `a`, and `if a { return true; } false` too.
pub(super) fn needless_bool(at: &At<'_>) -> Option<Suggestion> {
    let help = "you can reduce it to";
    // That it is always the same has no edit.
    if at.said.contains("always") {
        return None;
    }
    let (this, outer) = plain_if(at)?;
    let cond = this.condition()?;
    let mut new = Sugg::of(at, &cond)?;
    let (value, returns) = match peel_blocks_with_stmt(ast::Expr::BlockExpr(this.then_branch()?)) {
        ast::Expr::ReturnExpr(r) => (r.expr()?, true),
        e => (e, false),
    };
    if this.else_branch().is_none() {
        let list = outer.ancestors().skip(1).find_map(ast::StmtList::cast)?;
        let tail = list.tail_expr()?;
        let range = span(outer.text_range().start(), tail.syntax().text_range().end())?;
        let (value, of) = match peel_blocks_with_stmt(tail) {
            // `Ok(false)`, after a `return Ok(true);`.
            ast::Expr::CallExpr(call) => (call.arg_list()?.args().next()?, Some(call.expr()?)),
            e => (e, None),
        };
        if bool_literal(value)? {
            new = !new;
        }
        let new = match of {
            Some(of) => format!("{}({new})", at.source(of.syntax().text_range())),
            None => new.to_string(),
        };
        return sure(help, vec![edit(range, new)]);
    }
    if !bool_literal(value)? {
        new = !new;
    }
    if returns {
        new = Sugg::Plain(format!("return {new}"));
    }
    if is_after_else(&outer) {
        new = Sugg::Plain(format!("{{ {new} }}"));
    }
    let is_operand = matches!(binding(&outer), Binding::Operator | Binding::Unary)
        || outer.parent().is_some_and(|p| matches!(p.kind(), SyntaxKind::BIN_EXPR | SyntaxKind::METHOD_CALL_EXPR));
    if is_operand || (is_statement(&outer) && starts_with_block(cond)?) {
        new = new.receiver();
    }
    sure(help, vec![edit(outer.text_range(), new.to_string())])
}

/// Clippy's `condition_needs_parentheses`: `{ a } == b`, which as a statement would end after its block.
fn starts_with_block(cond: ast::Expr) -> Option<bool> {
    let mut e = peel_parens(cond)?;
    loop {
        let first = match e {
            ast::Expr::BinExpr(b) => b.lhs()?,
            ast::Expr::CallExpr(c) => c.expr()?,
            ast::Expr::CastExpr(c) => c.expr()?,
            ast::Expr::IndexExpr(i) => i.base()?,
            _ => return Some(false),
        };
        e = peel_parens(first)?;
        let is_block = match &e {
            ast::Expr::BlockExpr(b) => b.async_token().is_none() && b.gen_token().is_none(),
            // `?` and `.await` are a `match` to rustc.
            e => matches!(
                e,
                ast::Expr::IfExpr(_)
                    | ast::Expr::MatchExpr(_)
                    | ast::Expr::LoopExpr(_)
                    | ast::Expr::WhileExpr(_)
                    | ast::Expr::ForExpr(_)
                    | ast::Expr::TryExpr(_)
                    | ast::Expr::AwaitExpr(_)
            ),
        };
        if is_block {
            return Some(true);
        }
    }
}

/// `if a { x = true } else { x = false }` as `x = a;`.
pub(super) fn needless_bool_assign(at: &At<'_>) -> Option<Suggestion> {
    let (this, outer) = plain_if(at)?;
    let cond = Sugg::of(at, &this.condition()?)?;
    let ast::ElseBranch::Block(other) = this.else_branch()? else { return None };
    let assigned = |block: ast::BlockExpr| {
        let ast::Expr::BinExpr(assign) = peel_blocks_with_stmt(ast::Expr::BlockExpr(block)) else { return None };
        Some((assign.lhs()?, bool_literal(assign.rhs()?)?))
    };
    let ((place, a), (_, b)) = (assigned(this.then_branch()?)?, assigned(other)?);
    let place = at.source(place.syntax().text_range());
    let new = match (a, b) {
        _ if a == b => format!("{cond}; {place} = {a};"),
        (true, _) => format!("{place} = {cond};"),
        (false, _) => format!("{place} = {};", !cond),
    };
    let new = if is_after_else(&outer) {
        format!("{{ {new} }}")
    } else if outer.parent().is_some_and(|p| matches!(p.kind(), SyntaxKind::EXPR_STMT | SyntaxKind::STMT_LIST)) {
        new
    } else {
        // A `;` where an expression is.
        return None;
    };
    sure("you can reduce it to", vec![edit(outer.text_range(), new)])
}

/// `if a { panic!("b"); }` as `assert!(!a, "b");`.
pub(super) fn assert(at: &At<'_>) -> Option<Suggestion> {
    let (this, outer) = plain_if(at)?;
    let ast::Expr::MacroExpr(panic) = peel_blocks_with_stmt(ast::Expr::BlockExpr(this.then_branch()?)) else { return None };
    let call = at.source(panic.macro_call()?.syntax().text_range());
    let (_, args) = call.strip_suffix(')')?.split_once('(')?;
    let range = outer.text_range();
    let tokens = outer.descendants_with_tokens().filter_map(ra_ap_syntax::NodeOrToken::into_token);
    let comments: String = tokens.filter_map(ast::AnyComment::cast).map(|c| format!("{}\n", c.syntax().text().trim_end())).collect();
    let end = if is_statement(&outer) { ";" } else { "" };
    let new = format!("{comments}assert!({}, {args}){end}", !Sugg::of(at, &this.condition()?)?);
    sure("replace `if`-then-`panic!` with `assert!`", vec![edit(range, reindented(&new, at.indent(range.start()))?)])
}

/// `if flag { flag = false; true } else { false }` as `std::mem::take(&mut flag)`.
pub(super) fn take(at: &At<'_>) -> Option<Suggestion> {
    let (this, outer) = plain_if(at)?;
    let value = bool_literal(this.then_branch()?.stmt_list()?.tail_expr()?)?;
    if !value && binding(&outer) == Binding::Postfix {
        return None;
    }
    let flag = at.source(this.condition()?.syntax().text_range());
    let new = format!("{}{}::mem::take(&mut {flag})", if value { "" } else { "!" }, at.std());
    sure("use", vec![edit(outer.text_range(), new)])
}

/// `if !a { b } else { c }` as `if a { c } else { b }`.
pub(super) fn swapped(at: &At<'_>) -> Option<Suggestion> {
    let (this, outer) = plain_if(at)?;
    let source = |node: &SyntaxNode| at.source(node.text_range());
    let ast::ElseBranch::Block(other) = this.else_branch()? else { return None };
    let cond = match peel_parens(this.condition()?)? {
        ast::Expr::PrefixExpr(not) => source(not.expr()?.syntax()).to_string(),
        ast::Expr::BinExpr(b) => format!("{} == {}", source(b.lhs()?.syntax()), source(b.rhs()?.syntax())),
        _ => return None,
    };
    let new = format!("if {cond} {} else {}", source(other.syntax()), source(this.then_branch()?.syntax()));
    let range = outer.text_range();
    sure("try", vec![edit(range, reindented(&new, at.indent(range.start()))?)])
}

/// `if { a } {}` as `if a {}`, and `if { b(); a } {}` as `let res = { b(); a }; if res {}`.
pub(super) fn block_condition(at: &At<'_>) -> Option<Suggestion> {
    let (cond, keyword) = match ast::Expr::cast(at.node.clone())? {
        ast::Expr::IfExpr(i) => (i.condition()?, "if"),
        ast::Expr::MatchExpr(m) => (m.expr()?, "match"),
        _ => return None,
    };
    let ast::Expr::BlockExpr(block) = peel_parens(cond.clone())? else { return None };
    let outer = with_parens(at.node);
    let indent = at.indent(outer.text_range().start());
    let range = cond.syntax().text_range();
    if at.said.starts_with("omit") {
        let value = block.stmt_list()?.tail_expr()?;
        let new = reindented(at.source(value.syntax().text_range()), indent)?;
        return (!matches!(value, ast::Expr::MacroExpr(_))).then(|| sure("remove the braces", vec![edit(range, new)]))?;
    }
    // A `let` goes before a statement or the end of a block; and is the only thing there with that name.
    let parent = outer.parent()?;
    let list = outer.ancestors().skip(1).find_map(ast::StmtList::cast)?;
    let is_in_block = matches!(parent.kind(), SyntaxKind::EXPR_STMT | SyntaxKind::STMT_LIST);
    let has_res = list.syntax().descendants_with_tokens().any(|t| t.as_token().is_some_and(|t| t.text() == "res"));
    if outer != *at.node || !is_in_block || has_res || ast::AnyHasAttrs::cast(at.node.clone())?.attrs().next().is_some() {
        return None;
    }
    let new = format!("let res = {}; {keyword} res", reindented(at.source(block.syntax().text_range()), indent)?);
    sure("use a binding instead", vec![edit(span(outer.text_range().start(), range.end())?, new)])
}
