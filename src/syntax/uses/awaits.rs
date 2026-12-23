//! `await_holding_invalid_type`: a value of a type that clippy.toml's `await-holding-invalid-types` names, held over an `.await`.
//!
//! clippy asks the compiler which variables a future keeps while it waits. This knows it for a variable that a later
//! statement uses, and for one of a type that has something to drop and that nothing took before.

use super::super::{Place, Sink, bare};
use super::disallowed::{binding, find, say, type_of, type_of_written, written_type};
use super::paths::{canonical, has_drop, is_std_type};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasName};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode};

/// How many statements after the variable are read: each has the later ones to read too.
const FURTHEST: usize = 64;

/// Run the lint on `node`, a `let` or a parameter.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if config.await_holding_invalid_types.is_empty() || outside.is_some() {
        return;
    }
    let Some((pat, ty)) = variable(node) else { return };
    // The other lints of clippy's file have the guards of std's locks.
    let known = canonical(&ty).is_some_and(|ty| is_std_type(&ty) || is_guard_of_tracing(&ty));
    let Some(entry) = find(&config.await_holding_invalid_types, config, &ty).filter(|_| known) else { return };
    let Some((body, statements)) = after(node) else { return };
    let Some(name) = pat.name() else { return };
    let name = bare(name.text());
    // One of the name alone, which nothing sets again.
    if binding(name, node, None).as_ref() != Some(&pat)
        || super::is_rewritten(&body)
        || !is_held(&statements, name, has_drop(&ty) || is_guard_of_tracing(&ty))
    {
        return;
    }
    let message = say("type", entry).replacen("use of a disallowed type", "holding a disallowed type across an await point", 1);
    sink(Lint::AwaitHoldingInvalidType, &body, pat.syntax().text_range().start(), message.into());
}

/// The guards that a span of `tracing` gives, which do nothing but wait to be dropped.
fn is_guard_of_tracing(ty: &[String]) -> bool {
    matches!(ty, [a, b, c] if a == "tracing" && b == "span" && matches!(c.as_str(), "Entered" | "EnteredSpan"))
}

/// The variable of a `let` or a parameter, and its type, which is no reference.
fn variable(node: &SyntaxNode) -> Option<(ast::IdentPat, Vec<String>)> {
    let (pat, init) = if let Some(stmt) = ast::LetStmt::cast(node.clone()) {
        if stmt.let_else().is_some() {
            return None;
        }
        (stmt.pat()?, Some(stmt.initializer()?))
    } else {
        (ast::Param::cast(node.clone())?.pat()?, None)
    };
    let ast::Pat::IdentPat(pat) = pat else { return None };
    if pat.ref_token().is_some() || pat.pat().is_some() {
        return None;
    }
    let ty = match (written_type(&pat), init) {
        (Some(ty @ ast::Type::PathType(_)), _) => type_of_written(&ty, node, None, &["tracing".to_string()])?,
        (None, Some(init @ ast::Expr::CallExpr(_))) => type_of(&init, node, None, 2)?,
        _ => return None,
    };
    Some((pat, ty))
}

/// The `async` function, block or closure whose variable `node` declares, and the statements that come after it.
fn after(node: &SyntaxNode) -> Option<(SyntaxNode, Vec<SyntaxNode>)> {
    let (block, statements) = if node.kind() == SyntaxKind::LET_STMT {
        let list = node.parent().filter(|p| p.kind() == SyntaxKind::STMT_LIST)?;
        (list, node.siblings(ra_ap_syntax::Direction::Next).skip(1).take(FURTHEST).collect())
    } else {
        let owner = node.ancestors().find(|n| matches!(n.kind(), SyntaxKind::FN | SyntaxKind::CLOSURE_EXPR))?;
        let body = match ast::Fn::cast(owner.clone()) {
            Some(f) => f.body()?,
            None => match ast::ClosureExpr::cast(owner)?.body()? {
                ast::Expr::BlockExpr(b) if b.modifier().is_none() => b,
                _ => return None,
            },
        };
        let list = body.stmt_list()?.syntax().clone();
        let statements = list.children().take(FURTHEST).collect();
        (list, statements)
    };
    let body = block.ancestors().find(|n| {
        matches!(n.kind(), SyntaxKind::FN | SyntaxKind::CLOSURE_EXPR | SyntaxKind::CONST | SyntaxKind::STATIC)
            || ast::BlockExpr::cast(n.clone())
                .is_some_and(|b| b.async_token().is_some() || b.gen_token().is_some() || b.const_token().is_some())
    })?;
    let is_async = match body.kind() {
        SyntaxKind::FN => ast::Fn::cast(body.clone())?.async_token().is_some(),
        SyntaxKind::CLOSURE_EXPR => ast::ClosureExpr::cast(body.clone())?.async_token().is_some(),
        SyntaxKind::BLOCK_EXPR => ast::BlockExpr::cast(body.clone())?.async_token().is_some(),
        _ => false,
    };
    is_async.then_some((body, statements))
}

/// Is the variable `name` in the future at an `.await` of one of the `statements` after it?
fn is_held(statements: &[SyntaxNode], name: &str, has_drop: bool) -> bool {
    let mut named = false;
    for (i, statement) in crate::work::counted(statements.iter().enumerate()) {
        if leaves(statement) {
            return false;
        }
        named |= names(statement, name);
        if waits(statement) {
            return (has_drop && !named) || (!is_set(statements, name) && is_used_in(&statements[i + 1..], name));
        }
    }
    false
}

/// May nothing after `statement` run? What a function that never returns stands before is dead, and no future keeps anything for it.
fn leaves(statement: &SyntaxNode) -> bool {
    let expr = ast::ExprStmt::cast(statement.clone()).and_then(|s| s.expr()).or_else(|| ast::Expr::cast(statement.clone()));
    if let Some(ast::Expr::CallExpr(call)) = &expr
        && !matches!(called(call).as_deref(), Some("drop"))
    {
        return true;
    }
    let ends = |n: &SyntaxNode| match n.kind() {
        SyntaxKind::RETURN_EXPR | SyntaxKind::BREAK_EXPR | SyntaxKind::CONTINUE_EXPR | SyntaxKind::LOOP_EXPR => true,
        SyntaxKind::MACRO_CALL => {
            let path = ast::MacroCall::cast(n.clone()).and_then(|m| m.path()?.segment()?.name_ref());
            path.is_none_or(|name| !RETURNING.contains(&bare(name.text())))
        }
        SyntaxKind::CALL_EXPR => {
            let name = ast::CallExpr::cast(n.clone()).and_then(|c| called(&c));
            name.is_some_and(|n| matches!(n.as_str(), "abort" | "exit" | "panic_any" | "resume_unwind" | "unreachable_unchecked"))
        }
        SyntaxKind::METHOD_CALL_EXPR => {
            ast::MethodCallExpr::cast(n.clone()).and_then(|m| m.name_ref()).is_some_and(|n| matches!(n.text(), "abort" | "exit"))
        }
        _ => false,
    };
    // An `if` with no `else` may be passed.
    let mut nodes = statement.descendants().filter(ends);
    nodes.any(|n| {
        let mut around = n.ancestors().take_while(|a| a != statement).chain([statement.clone()]);
        !around.any(|a| ast::IfExpr::cast(a).is_some_and(|i| i.else_branch().is_none()))
    })
}

/// Macros that return: those of std's that print or make a value, and the assertions.
const RETURNING: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "dbg",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "eprint",
    "eprintln",
    "format",
    "matches",
    "print",
    "println",
    "vec",
    "write",
    "writeln",
];

/// The last name of the path that `call` calls.
fn called(call: &ast::CallExpr) -> Option<String> {
    let ast::Expr::PathExpr(callee) = call.expr()? else { return None };
    Some(bare(callee.path()?.segment()?.name_ref()?.text()).to_string())
}

/// Does one of the `statements`, which runs, use the variable?
fn is_used_in(statements: &[SyntaxNode], name: &str) -> bool {
    for statement in statements {
        if is_used(statement, name) {
            return true;
        }
        if leaves(statement) {
            return false;
        }
    }
    false
}

/// Is there an `.await` in `statement` that is run whenever the statement is?
fn waits(statement: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    let always = |n: &SyntaxNode| match n.kind() {
        K::EXPR_STMT
        | K::LET_STMT
        | K::PAREN_EXPR
        | K::TRY_EXPR
        | K::CALL_EXPR
        | K::ARG_LIST
        | K::METHOD_CALL_EXPR
        | K::REF_EXPR
        | K::AWAIT_EXPR
        | K::STMT_LIST => true,
        K::BLOCK_EXPR => ast::BlockExpr::cast(n.clone()).is_some_and(|b| b.modifier().is_none()),
        _ => false,
    };
    let awaits = statement.descendants().filter(|n| n.kind() == K::AWAIT_EXPR);
    awaits.into_iter().any(|a| {
        let mut around = a.ancestors();
        around.by_ref().take_while(|n| n != statement).all(|n| always(&n)) && always(statement)
    })
}

/// Is `name` anywhere in `statement`, a macro's arguments and the text of a string included?
fn names(statement: &SyntaxNode, name: &str) -> bool {
    let mut tokens = statement.descendants_with_tokens().filter_map(NodeOrToken::into_token);
    tokens.any(|t| match t.kind() {
        SyntaxKind::IDENT => bare(t.text()) == name,
        SyntaxKind::STRING => t.text().contains(name),
        _ => false,
    })
}

/// The places in `node` that are the variable `name` alone.
fn places<'a>(node: &SyntaxNode, name: &'a str) -> impl Iterator<Item = SyntaxNode> + use<'a> {
    let paths = crate::work::counted(node.descendants()).filter_map(ast::PathExpr::cast);
    let is_it = move |p: &ast::PathExpr| {
        p.path().is_some_and(|p| p.qualifier().is_none() && p.segment().and_then(|s| s.name_ref()).is_some_and(|n| bare(n.text()) == name))
    };
    paths.filter(is_it).map(|p| p.syntax().clone())
}

/// Is the variable set again in one of the `statements`?
fn is_set(statements: &[SyntaxNode], name: &str) -> bool {
    statements.iter().flat_map(|s| places(s, name)).any(|place| {
        let assigned = place.parent().and_then(ast::BinExpr::cast);
        assigned
            .is_some_and(|b| matches!(b.op_kind(), Some(ast::BinaryOp::Assignment { .. })) && b.lhs().is_some_and(|l| *l.syntax() == place))
    })
}

/// Is the variable read in `statement`: the receiver of a method, an argument, borrowed or a new variable's value?
fn is_used(statement: &SyntaxNode, name: &str) -> bool {
    places(statement, name).any(|place| {
        let Some(parent) = place.parent() else { return false };
        match parent.kind() {
            SyntaxKind::METHOD_CALL_EXPR | SyntaxKind::ARG_LIST | SyntaxKind::REF_EXPR => true,
            SyntaxKind::LET_STMT => ast::LetStmt::cast(parent).is_some_and(|l| matches!(l.pat(), Some(ast::Pat::IdentPat(_)))),
            _ => false,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::{entry, with};
    use crate::Lint;

    fn found(text: &str) -> Vec<(u32, u32)> {
        with(Lint::AwaitHoldingInvalidType, text, |c| {
            let paths = ["std::string::String", "std::time::Instant", "tracing::span::Entered", "std::sync::MutexGuard", "other::Guard"];
            c.await_holding_invalid_types = paths.iter().map(|p| entry(p)).collect();
        })
    }

    #[test]
    fn what_is_dropped_or_used_after_the_wait_is_held() {
        assert_eq!(found("async fn f() { let s = String::new(); g().await; }\n"), [(1, 20)]);
        assert_eq!(found("async fn f(s: String) { g().await?; }\n"), [(1, 12)]);
        assert_eq!(found("fn f() { async { let s: String = h(); g().await; }; }\n"), [(1, 22)]);
        assert_eq!(found("use std::time::Instant;\nasync fn f() { let i = Instant::now(); g().await; i.elapsed(); }\n"), [(2, 20)]);
        assert_eq!(found("async fn f(s: String) { if a { return; } println!(); drop(b); g().await; }\n"), [(1, 12)]);
        assert_eq!(found("async fn f(s: S) { let _e: tracing::span::Entered<'_> = s.enter(); g().await; }\n"), [(1, 24)]);
    }

    #[test]
    fn what_may_be_gone_is_not() {
        for text in [
            "async fn f() { let s = String::new(); drop(s); g().await; }",
            "async fn f() { let s = String::new(); g(s).await; }",
            "async fn f() { let s = String::new(); println!(\"{s}\"); g().await; }",
            "async fn f(s: &String) { g().await; s.len(); }",
            "async fn f(i: std::time::Instant) { g().await; }",
            "async fn f(i: std::time::Instant) { if a { g().await; } i.elapsed(); }",
            "async fn f(i: std::time::Instant) { g().await; return; i.elapsed(); }",
            "async fn f(mut i: std::time::Instant) { g().await; i = h(); i.elapsed(); }",
            "async fn f(s: String) { async { g().await }; }",
            "async fn f(s: String) { return; g().await; }",
            "async fn f(s: String) { let x: u8 = todo!(); g().await; }",
            "async fn f(s: String) { if a { return } else { return }; g().await; }",
            "async fn f(s: String) { stop(); g().await; }",
            "async fn f(s: String) { let x: u8 = std::process::exit(1); g().await; }",
            "async fn f(i: std::time::Instant) { g().await; error.exit(); i.elapsed(); }",
            "async fn f(s: other::Guard) { g().await; h(s); }",
            "async fn f(s: std::sync::MutexGuard<'_, u8>) { g().await; h(s); }",
            "fn f(s: String) { g().await; }",
            "#[async_trait] impl T for S { async fn f(s: String) { g().await; } }",
            "async fn f<String>(s: String) { g().await; h(s); }",
        ] {
            assert_eq!(found(text), [], "{text}");
        }
    }
}
