//! Blocks and conditions: `collapsible_else_if`, `if_not_else`, `items_after_statements`, `manual_assert` and `undocumented_unsafe_blocks`. Ported from clippy's source (rust-clippy at `rust-1.100.0`).

mod collapsible_else_if;
mod if_not_else;
mod items_after_statements;
mod manual_assert;
mod unsafe_comments;

use super::{Place, Sink};
use crate::{Config, Lint};
use ra_ap_syntax::ast;
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

/// Run every lint of this module on `node` itself. `outside` is the macro call whose arguments `node` is in.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    match node.kind() {
        SyntaxKind::IF_EXPR => {
            collapsible_else_if::check(node, config, sink);
            if_not_else::check(node, sink);
            manual_assert::check(node, outside, sink);
        }
        SyntaxKind::STMT_LIST => items_after_statements::check(node, sink),
        SyntaxKind::BLOCK_EXPR => unsafe_comments::block(node, config, outside, sink),
        SyntaxKind::IMPL => unsafe_comments::unsafe_impl(node, config, outside, sink),
        _ => {}
    }
}

/// `expr` without the parentheses around it.
fn peel_parens(mut expr: ast::Expr) -> Option<ast::Expr> {
    while let ast::Expr::ParenExpr(p) = expr {
        expr = p.expr()?;
    }
    Some(expr)
}

/// The statements of a block that HIR has: not the lone `;`s, which it drops.
fn statements(list: &ast::StmtList) -> impl Iterator<Item = ast::Stmt> + use<> {
    list.statements().filter(|s| !matches!(s, ast::Stmt::ExprStmt(e) if e.expr().is_none()))
}

/// What a block is, for `expr_block` in clippy_lints/src/collapsible_if.rs: the one expression that it is, as a tail or
/// as a statement with a `;`, and no other statement. A lone `;` is nothing to HIR, and a `;` beside the tail is a
/// statement that HIR has.
fn expr_block(block: &ast::BlockExpr) -> Option<ast::Expr> {
    let list = block.stmt_list()?;
    let mut statements = statements(&list);
    match (statements.next(), statements.next(), list.tail_expr()) {
        (None, _, tail) => tail,
        (Some(ast::Stmt::ExprStmt(stmt)), None, None) if stmt.semicolon_token().is_some() => stmt.expr(),
        _ => None,
    }
}

/// What the lints of this module get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::CollapsibleElseIf => "code that a macro writes, such as the body of a `macro_rules!`, and in the arguments of a macro that isn't std's",
        Lint::IfNotElse => {
            "a constant that is 0 and isn't a literal (`1 - 1`, a named constant of another file, a path with `::`), which clippy evaluates with its \
             type: a name in capitals that this can't read the value of is left alone; code that a macro writes or in the arguments of a macro that \
             isn't std's"
        }
        Lint::ItemsAfterStatements => {
            "a macro that isn't std's and writes items, which clippy sees and stops at: a call of one of those after the first statement ends the \
             lint here, and one before it is no statement; an item or a statement that `#[cfg]` removes; code that a macro writes"
        }
        Lint::ManualAssert => {
            "a `panic!` that a `#[macro_use]` from another file or `macro_rules!` of another file of the package renames; an `if` in the \
             arguments of a macro; code that a macro writes"
        }
        Lint::UndocumentedUnsafeBlocks => {
            "an `unsafe` block or `unsafe impl` that a macro writes, which clippy checks against the text of the macro's definition (a \
             `macro_rules!` body, and the arguments of a macro that isn't std's); an `unsafe` block in the arguments of std's macros; \
             the first item of a file, whose comment above clippy takes by whether the file is a crate's root or a module's, which this \
             can't tell (nothing is said of it); an item that `#[cfg]` removes before an `unsafe impl` or a `const`, which moves where \
             clippy looks; a macro call before an `unsafe impl` that writes no item"
        }
        _ => "",
    }
}
