//! `manual_assert`: `if cond { panic!(..) }`, which `assert!(!cond, ..)` is.

use super::{Place, Sink, peel_parens, statements};
use crate::Lint;
use crate::syntax::arguments::{self, OwnMacros, StdNames};
use crate::tokens::expr_start;
use ra_ap_syntax::ast::{self, AstNode, BinaryOp, ElseBranch};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};
use std::cell::RefCell;

/// Run the lint on `node`, an `if`. Not in the arguments of a macro: whether `panic!` is std's there isn't known.
pub(super) fn check(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if outside.is_some() {
        return;
    }
    let Some(this) = ast::IfExpr::cast(node.clone()) else { return };
    if this.else_branch().is_some() {
        return;
    }
    let (Some(cond), Some(then)) = (this.condition(), this.then_branch()) else { return };
    if has_let(&cond) {
        return;
    }
    let Some(call) = peel_blocks(then) else { return };
    // `panic!("..")`, whose text ends in the `)` that closes its arguments.
    let Some((name, tree)) = arguments::name_and_tree(call.syntax()) else { return };
    let parenthesized = tree.first_token().is_some_and(|t| t.kind() == SyntaxKind::L_PAREN)
        && tree.last_token().is_some_and(|t| t.kind() == SyntaxKind::R_PAREN)
        && call.syntax().last_token() == tree.last_token();
    if name.text() != "panic" || !parenthesized || cond.syntax().text().contains_char('\n') {
        return;
    }
    // `else if x { panic!(..) }` isn't changed into `else { assert!(x, ..) }`, which only shuffles the condition around.
    if node
        .parent()
        .and_then(ast::IfExpr::cast)
        .is_some_and(|p| matches!(p.else_branch(), Some(ElseBranch::IfExpr(e)) if e.syntax() == node))
    {
        return;
    }
    let Some(root) = crate::work::counted(node.ancestors()).last() else { return };
    let Some(path) = call.path() else { return };
    let std = match path.qualifier() {
        Some(q) => matches!(q.to_string().as_str(), "std" | "core" | "alloc" | "::std" | "::core"),
        None => !file_names_panic(&root),
    };
    if !std {
        return;
    }
    sink(Lint::ManualAssert, node, expr_start(node), "only a `panic!` in `if`-then statement".into());
}

thread_local! {
    /// The last file asked about, and whether it gives the name `panic` to a macro of its own. One scan of a file, not one for
    /// each `if` in it.
    static LAST: RefCell<Option<(SyntaxNode, bool)>> = const { RefCell::new(None) };
}

/// Does the file at `root` define or import a macro named `panic`?
fn file_names_panic(root: &SyntaxNode) -> bool {
    LAST.with_borrow_mut(|last| match last {
        Some((cached, answer)) if cached == root => *answer,
        _ => {
            let macros = StdNames::default();
            let answer = OwnMacros::new(root, &macros).has("panic");
            *last = Some((root.clone(), answer));
            answer
        }
    })
}

/// Is there a `let` in the condition, as one of the operands of its operators?
fn has_let(cond: &ast::Expr) -> bool {
    match cond {
        ast::Expr::LetExpr(_) => true,
        ast::Expr::ParenExpr(p) => p.expr().is_some_and(|e| has_let(&e)),
        ast::Expr::BinExpr(b) => {
            b.op_kind().is_some_and(|op| !matches!(op, BinaryOp::Assignment { .. })) && [b.lhs(), b.rhs()].iter().flatten().any(has_let)
        }
        _ => false,
    }
}

/// The macro call that is all of `block`, or of the blocks in it: `{ panic!() }`, `{ panic!(); }` and `{ { panic!() } }`,
/// but not an `unsafe` block or `{ let x = 1; panic!() }`.
fn peel_blocks(block: ast::BlockExpr) -> Option<ast::MacroCall> {
    let mut block = block;
    loop {
        if block.unsafe_token().is_some()
            || block.async_token().is_some()
            || block.const_token().is_some()
            || block.try_block_modifier().is_some()
        {
            return None;
        }
        let list = block.stmt_list()?;
        let mut stmts = statements(&list);
        let inner = match (stmts.next(), stmts.next(), list.tail_expr()) {
            (None, _, tail) => tail?,
            (Some(ast::Stmt::ExprStmt(s)), None, None) => s.expr()?,
            _ => return None,
        };
        match peel_parens(inner)? {
            ast::Expr::BlockExpr(inner) => block = inner,
            ast::Expr::MacroExpr(m) => return m.macro_call(),
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::Lint;
    use crate::syntax::tests::places;

    fn found(body: &str) -> Vec<(u32, u32)> {
        places(Lint::ManualAssert, &format!("fn f(a: bool, o: Option<u8>) {{\n{body}\n}}\n"))
    }

    #[test]
    fn an_if_with_only_a_panic_is_found() {
        assert_eq!(found("if a { panic!(\"a\") }"), [(2, 1)]);
        assert_eq!(found("if a { panic!(\"a\"); }"), [(2, 1)]);
        assert_eq!(found("if !a { panic!() }"), [(2, 1)]);
        assert_eq!(found("if a { { panic!(\"{}\", 1); } }"), [(2, 1)]);
        assert_eq!(found("if a { ((panic!(\"a\"))) }"), [(2, 1)]);
        assert_eq!(found("if a { std::panic!(\"a\") }"), [(2, 1)]);
        assert_eq!(found("if a { core::panic!(\"a\") }"), [(2, 1)]);
        assert_eq!(found("if a && !a { panic!(\"a\") }"), [(2, 1)]);
        assert_eq!(found("if a {\n    // why\n    panic!(\"a\");\n}"), [(2, 1)]);
        assert_eq!(found("if a { 1 } else { if a { panic!(\"a\") } }"), [(2, 19)]);
        assert_eq!(found("let x = (if a { panic!(\"a\") });"), [(2, 9)]);
    }

    #[test]
    fn what_has_more_than_a_panic_or_another_panic_is_not() {
        assert_eq!(found("if a { panic!(\"a\") } else { 1 }"), []);
        assert_eq!(found("if a { 1 } else if a { panic!(\"a\") }"), []);
        assert_eq!(found("if a { println!(); panic!(\"a\") }"), []);
        assert_eq!(found("if a { panic!(\"a\"); 1 }"), []);
        assert_eq!(found("if a { let x = 1; panic!(\"a\") }"), []);
        assert_eq!(found("if a { unsafe { panic!(\"a\") } }"), []);
        assert_eq!(found("if a { return }"), []);
        assert_eq!(found("if a { unreachable!(\"a\") }"), []);
        assert_eq!(found("if a { todo!() }"), []);
        assert_eq!(found("if a { unimplemented!() }"), []);
        assert_eq!(found("if a { assert!(false) }"), []);
        assert_eq!(found("if a { }"), []);
        assert_eq!(found("if a { panic!{\"a\"} }"), []);
        assert_eq!(found("if a { panic![\"a\"] }"), []);
        assert_eq!(found("if a { my::panic!(\"a\") }"), []);
        assert_eq!(found("if a { std::panic::panic_any(1) }"), []);
        assert_eq!(found("while a { panic!(\"a\") }"), []);
    }

    #[test]
    fn a_let_in_the_condition_or_a_long_one_is_not() {
        assert_eq!(found("if let Some(x) = o { panic!(\"a\") }"), []);
        assert_eq!(found("if let Some(x) = o && x > 1 { panic!(\"a\") }"), []);
        assert_eq!(found("if a && let Some(x) = o { panic!(\"a\") }"), []);
        assert_eq!(found("if a &&\n    !a { panic!(\"a\") }"), []);
        assert_eq!(found("if (a\n) { panic!(\"a\") }"), []);
        assert_eq!(found("if a { panic!(\n\"a\") }"), [(2, 1)]);
    }

    #[test]
    fn a_panic_that_the_file_names_is_not_std_s() {
        let found = |head: &str| places(Lint::ManualAssert, &format!("{head}\nfn f(a: bool) {{ if a {{ panic!(\"a\") }} }}\n"));
        assert_eq!(found(""), [(2, 17)]);
        assert_eq!(found("macro_rules! panic { ($($t:tt)*) => {}; }"), []);
        assert_eq!(found("use mine::panic;"), []);
        assert_eq!(found("use std::panic;"), [(2, 17)]);
        assert_eq!(found("macro_rules! other { () => {}; }"), [(2, 17)]);
    }
}
