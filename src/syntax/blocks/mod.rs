//! Blocks and conditions: `collapsible_else_if`, `if_not_else`, `items_after_statements`, `manual_assert` and `undocumented_unsafe_blocks`. Ported from clippy's source (rust-clippy at `rust-1.100.0`).

mod collapsible_else_if;
mod if_not_else;
mod items_after_statements;
mod manual_assert;
pub(super) mod unsafe_comments;

pub(crate) use unsafe_comments::may_be_explained;

use super::arguments::OwnMacros;
use super::{Place, Sink};
use crate::work::metered;
use crate::{Config, Lint};
use ra_ap_syntax::ast;
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::IF_EXPR | SyntaxKind::STMT_LIST | SyntaxKind::BLOCK_EXPR | SyntaxKind::IMPL)
}

/// Run every lint of this module on `node` itself. `outside` is the macro call whose arguments `node` is in.
pub(super) fn check(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    match node.kind() {
        SyntaxKind::IF_EXPR => {
            metered("collapsible_else_if", || collapsible_else_if::check(node, config, sink));
            metered("if_not_else", || if_not_else::check(node, sink));
            metered("manual_assert", || manual_assert::check(node, own, outside, sink));
        }
        SyntaxKind::STMT_LIST => metered("items_after_statements", || items_after_statements::check(node, sink)),
        SyntaxKind::BLOCK_EXPR => metered("undocumented_unsafe_blocks", || unsafe_comments::block(node, config, outside, sink)),
        SyntaxKind::IMPL => metered("undocumented_unsafe_blocks", || unsafe_comments::unsafe_impl(node, config, outside, sink)),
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

/// What a block is, for `expr_block` in `clippy_lints/src/collapsible_if.rs`: the one expression that it is, as a tail or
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
        Lint::CollapsibleElseIf => {
            "code that a macro writes, such as the body of a `macro_rules!`, and in the arguments of a macro that isn't std's"
        }
        Lint::IfNotElse => {
            "a constant that is 0 and isn't a literal (`1 - 1`, a named constant of another file, a path with `::`), which clippy evaluates with its \
             type: a name in capitals that this can't read the value of is left alone; code that a macro writes or in the arguments of a macro that \
             isn't std's"
        }
        Lint::ItemsAfterStatements => {
            "a macro that isn't std's, `log`'s or `tracing`'s and writes items, which clippy sees and stops at: a call of one of those \
             after the first statement ends the lint here, and one before it is no statement (clippy counts a call of a `macro_rules!` of \
             the file that writes statements); the body of a function with an attribute macro that wraps it in a block of its own (`#[tracing::instrument]`) has \
             nothing that clippy lints, and this leaves alone the body of any function with an attribute that is neither rustc's nor one \
             of `tokio::main`, `tokio::test` and `async_trait`, which are known to leave it, so a macro that leaves it is a miss; an item or a statement that \
             `#[cfg]` removes; code that a macro writes"
        }
        Lint::ManualAssert => {
            "a `panic!` that a `#[macro_use]` from another file or `macro_rules!` of another file of the package renames; an `if` in the \
             arguments of a macro; code that a macro writes"
        }
        Lint::UndocumentedUnsafeBlocks => {
            "an `unsafe` block or `unsafe impl` that a macro writes, which clippy checks against the text of the macro's definition (a \
             `macro_rules!` body, and the arguments of a macro that isn't std's); an `unsafe` block in the arguments of std's macros; \
             the first item of a file that nagz doesn't see loaded (nothing is said of it); an item before an `unsafe impl` or a \
             `const` that one build alone has, as under `#[cfg(test)]`, which moves where clippy looks in the other; a macro call before an `unsafe impl` that writes no item; in what a macro writes, one with a `SAFETY:` comment anywhere \
             between it and the statement or the item before"
        }
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use crate::work::steps;
    use crate::{Config, Level, Lint, lint_source};

    /// Each input has one thing `n` times. With four times as many, the steps grow by about four: by sixteen if each
    /// looks at all the others.
    #[test]
    fn the_steps_grow_with_the_size() {
        type Input = fn(usize) -> String;
        let inputs: [(&str, Input); 11] = [
            ("unsafe impls that no build has", |n| "#[cfg(any())]\nunsafe impl Send for S {}\n".repeat(n)),
            ("unsafe impls after items that no build has", |n| "#[cfg(any())]\nfn f() {}\nunsafe impl Send for S {}\n".repeat(n)),
            ("unsafe blocks with nothing above", |n| format!("fn f() {{\n{}}}\n", "    g();\n    unsafe { g(); }\n".repeat(n))),
            ("unsafe blocks after a block comment", |n| {
                format!("fn f() {{\n    /* a */\n{}}}\n", "    g();\n    unsafe { g(); }\n".repeat(n))
            }),
            ("unsafe blocks under attributes", |n| format!("fn f() {{\n{}}}\n", "    #[allow(unused)]\n    unsafe { g(); }\n".repeat(n))),
            ("unsafe blocks under comments", |n| format!("fn f() {{\n{}}}\n", "    // a\n    // b\n    unsafe { g(); }\n".repeat(n))),
            ("unsafe blocks in lets", |n| format!("fn f() {{\n{}}}\n", "    let a = (g(), (unsafe { g() }));\n".repeat(n))),
            ("unsafe impls", |n| "struct S;\nunsafe impl Send for S {}\n".repeat(n)),
            ("ifs with a panic", |n| format!("fn f(a: bool) {{\n{}}}\n", "    if a { panic!(\"a\"); }\n".repeat(n))),
            ("else with an if", |n| format!("fn f(a: bool) {{\n{}}}\n", "    if a { g(); } else { if a { g(); } }\n".repeat(n))),
            ("items after statements", |n| format!("fn f() {{\n    g();\n{}}}\n", "    fn g() {}\n".repeat(n))),
        ];
        let mut config = Config::default();
        for lint in
            [Lint::UndocumentedUnsafeBlocks, Lint::ManualAssert, Lint::CollapsibleElseIf, Lint::ItemsAfterStatements, Lint::IfNotElse]
        {
            config.set(lint, Level::Warn);
        }
        for (name, input) in inputs {
            let [small, large] = [100, 400].map(|n| {
                let text = input(n);
                steps(|| drop(lint_source(&text, &config)))
            });
            assert!(small > 0, "{name}: nothing is counted");
            assert!(large < small * 6, "{name}: {small} steps, then {large}");
        }
    }
}
