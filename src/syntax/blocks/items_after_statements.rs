//! `items_after_statements`: an item in a block after a statement that isn't one.

use super::{Sink, statements};
use crate::Lint;
use crate::source::head_start;
use ra_ap_syntax::SyntaxNode;
use ra_ap_syntax::ast::{self, AstNode};

/// Run the lint on `node`, the statements of a block.
pub(super) fn check(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(list) = ast::StmtList::cast(node.clone()) else { return };
    let mut statements = crate::work::counted(statements(&list));
    // Those before the first statement are skipped: what may be an item or a statement, and is no more known than that,
    // isn't one.
    if !statements.by_ref().any(|stmt| what_it_is(&stmt) == What::Statement) {
        return;
    }
    for stmt in statements {
        match (what_it_is(&stmt), &stmt) {
            (What::Item, ast::Stmt::Item(item)) => sink(
                Lint::ItemsAfterStatements,
                item.syntax(),
                head_start(item.syntax()),
                "adding items after statements is confusing, since items exist from the start of the scope".into(),
            ),
            (What::Item | What::Macro | What::Statement, _) => {}
            // clippy stops at an item that a macro writes, and this doesn't know whether one does.
            (What::Unknown, _) => return,
        }
    }
}

#[derive(PartialEq)]
enum What {
    /// An item that is in the source.
    Item,
    /// A `macro_rules!`, which clippy doesn't count.
    Macro,
    /// A statement, or a call of a macro of std's that writes expressions.
    Statement,
    /// A call of a macro that may write items.
    Unknown,
}

fn what_it_is(stmt: &ast::Stmt) -> What {
    match stmt {
        ast::Stmt::LetStmt(_) => What::Statement,
        ast::Stmt::ExprStmt(e) => match e.expr() {
            Some(ast::Expr::MacroExpr(m)) => m.macro_call().map_or(What::Unknown, |c| of_call(&c)),
            _ => What::Statement,
        },
        ast::Stmt::Item(ast::Item::MacroRules(_) | ast::Item::MacroDef(_)) => What::Macro,
        ast::Stmt::Item(ast::Item::MacroCall(call)) => of_call(call),
        ast::Stmt::Item(_) => What::Item,
    }
}

fn of_call(call: &ast::MacroCall) -> What {
    let known = call.path().is_some_and(|p| {
        let std = p.qualifier().is_none_or(|q| matches!(q.to_string().as_str(), "std" | "core" | "alloc" | "::std" | "::core"));
        std && p.segment().and_then(|s| s.name_ref()).is_some_and(|n| EXPRESSIONS.contains(&n.text()))
    });
    if known { What::Statement } else { What::Unknown }
}

/// The macros of std that write an expression and no item.
const EXPRESSIONS: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "cfg",
    "column",
    "compile_error",
    "concat",
    "dbg",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "env",
    "eprint",
    "eprintln",
    "file",
    "format",
    "format_args",
    "include_bytes",
    "include_str",
    "line",
    "matches",
    "module_path",
    "option_env",
    "panic",
    "print",
    "println",
    "stringify",
    "todo",
    "unimplemented",
    "unreachable",
    "vec",
    "write",
    "writeln",
];

#[cfg(test)]
mod tests {
    use crate::Lint;
    use crate::syntax::tests::places;

    fn found(body: &str) -> Vec<(u32, u32)> {
        places(Lint::ItemsAfterStatements, &format!("fn f() {{\n{body}\n}}\n"))
    }

    #[test]
    fn an_item_after_a_statement_is_found_where_it_starts() {
        assert_eq!(found("let a = 1;\nfn g() {}"), [(3, 1)]);
        assert_eq!(
            found(
                "g();\nstruct S;\nenum E {}\nuse std::io;\nconst C: u8 = 1;\nstatic D: u8 = 1;\nimpl S {}\nmod m {}\ntrait T {}\ntype A = u8;"
            ),
            [(3, 1), (4, 1), (5, 1), (6, 1), (7, 1), (8, 1), (9, 1), (10, 1), (11, 1)]
        );
        assert_eq!(found("let a = 1;\n#[inline]\npub fn g() {}"), [(4, 1)]);
        assert_eq!(found("let a = 1;\n/// doc\nfn g() {}"), [(4, 1)]);
        assert_eq!(found("let a = 1; fn g() {} fn h() {}"), [(2, 12), (2, 22)]);
        assert_eq!(found("let a = 1;\nfn g() {}\na"), [(3, 1)]);
        assert_eq!(found("fn g() {}\nlet a = 1;\nfn h() {}"), [(4, 1)]);
        assert_eq!(found("use std::io;\nlet a = 1;\nuse std::fmt;"), [(4, 1)]);
        assert_eq!(found("g();\nfn g() {}"), [(3, 1)]);
        assert_eq!(found("if a() {\n    g();\n    fn h() {}\n}"), [(4, 5)]);
        assert_eq!(found("let c = || {\n    g();\n    fn h() {}\n};"), [(4, 5)]);
        assert_eq!(found("println!();\nfn g() {}"), [(3, 1)]);
        assert_eq!(found("assert!(true);\nfn g() {}"), [(3, 1)]);
    }

    #[test]
    fn an_item_before_every_statement_or_alone_is_not() {
        assert_eq!(found("fn g() {}\nfn h() {}\ng();"), []);
        assert_eq!(found("fn g() {}\nlet a = 1;"), []);
        assert_eq!(found("fn g() {}"), []);
        assert_eq!(found("fn g() {}\nuse std::io;\nstruct S;"), []);
        assert_eq!(found("g();\n1"), []);
        assert_eq!(found(""), []);
        assert_eq!(found("macro_rules! m { () => {} }\nfn g() {}\ng();"), []);
        assert_eq!(found(";\nfn g() {}\ng();"), []);
        assert_eq!(found("fn g() {}\n;\nlet a = 1;"), []);
    }

    #[test]
    fn a_macro_is_no_item_of_its_own() {
        // `macro_rules!` is no item to clippy here, before or after.
        assert_eq!(found("let a = 1;\nmacro_rules! m { () => {} }"), []);
        assert_eq!(found("let a = 1;\nmacro_rules! m { () => {} }\nfn g() {}"), [(4, 1)]);
        assert_eq!(found("macro_rules! m { () => {} }\nlet a = 1;\nfn g() {}"), [(4, 1)]);
    }

    #[test]
    fn a_call_of_a_macro_that_may_write_items_ends_the_lint() {
        assert_eq!(found("let a = 1;\nm!();\nfn g() {}"), []);
        assert_eq!(found("let a = 1;\nfn g() {}\nm!{}\nfn h() {}"), [(3, 1)]);
        assert_eq!(found("let a = 1;\nfn g() {}\nthread_local! { static X: u8 = 1; }\nfn h() {}"), [(3, 1)]);
        // Before the first statement, what it writes may be items or statements: the items after it are no more known.
        assert_eq!(found("m!{}\nfn g() {}\nlet a = 1;\nfn h() {}"), [(5, 1)]);
        assert_eq!(found("m!{}\nfn g() {}"), []);
        assert_eq!(found("m!();\nfn g() {}\nlet a = 1;\nfn h() {}"), [(5, 1)]);
    }

    #[test]
    fn a_level_on_the_item_applies() {
        assert_eq!(found("let a = 1;\n#[allow(clippy::items_after_statements)]\nfn g() {}\nfn h() {}"), [(5, 1)]);
        assert_eq!(found("#[allow(clippy::items_after_statements)]\nlet a = 1;\nfn g() {}"), [(4, 1)]);
    }
}
