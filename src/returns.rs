//! `needless_return`, ported from clippy 1.100's `returns/needless_return.rs` as far as syntax reaches.

use crate::Lint;
use crate::modtree::attr_text;
use ra_ap_syntax::ast::{self, HasArgList, HasAttrs, UnaryOp};
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxKind, SyntaxNode, WalkEvent};

type Sink<'a> = dyn FnMut(Lint, &SyntaxNode, String) + 'a;

/// A `return` in the last place of a function's `body`.
pub(crate) fn in_function(body: &ast::BlockExpr, at: &mut Sink<'_>) {
    if let Some(list) = body.stmt_list() {
        last_of(&list, at);
    }
}

/// Is `node` a closure or an `async` block, whose `return` gives its own value? Every block of a file is asked: it makes no node.
pub(crate) fn is_a_body(node: &SyntaxNode) -> bool {
    let has = |kind: SyntaxKind| node.green().children().any(|c| c.kind().0 == u16::from(kind));
    match node.kind() {
        SyntaxKind::CLOSURE_EXPR => true,
        SyntaxKind::BLOCK_EXPR => has(SyntaxKind::ASYNC_KW) && !has(SyntaxKind::GEN_KW),
        _ => false,
    }
}

/// A `return` in the last place of `node`, a body that is an expression ([`is_a_body`]).
pub(crate) fn in_expression(node: &SyntaxNode, at: &mut Sink<'_>) {
    if let Some(body) = ast::ClosureExpr::cast(node.clone()).and_then(|c| c.body()) {
        last_expr(&body, at);
    } else if let Some(block) = ast::BlockExpr::cast(node.clone()) {
        in_function(&block, at);
    }
}

/// `return x;` as the last statement of `list`, or `return x` as its tail, or either in the last place of an `if`/`else`, a
/// `match` arm or a block there.
fn last_of(list: &ast::StmtList, at: &mut Sink<'_>) {
    if let Some(tail) = list.tail_expr() {
        last_expr(&tail, at);
        return;
    }
    let Some(last) = list.statements().last() else { return };
    // clippy skips a block whose last statement is followed by a `#[cfg]`: with that cfg off, the
    // statement before is the last one. nagz sees every cfg at once, so a last statement under a
    // `cfg` is that case for some build, and a `return` with attributes is skipped anyway (below).
    let attrs_of = match &last {
        ast::Stmt::ExprStmt(s) => s.expr().and_then(|e| ast::AnyHasAttrs::cast(e.syntax().clone())),
        other => ast::AnyHasAttrs::cast(other.syntax().clone()),
    };
    if attrs_of.is_some_and(|s| s.attrs().any(|a| attr_text(&a).starts_with("cfg("))) {
        return;
    }
    if let ast::Stmt::ExprStmt(s) = last
        && let Some(e) = s.expr()
    {
        last_expr(&e, at);
    }
}

fn last_expr(e: &ast::Expr, at: &mut Sink<'_>) {
    match e {
        // A `return` with attributes is how code puts `#[cfg]` or `#[allow]` on a final
        // expression: clippy accepts it (clippy#9361), save an `expect` of this lint.
        ast::Expr::ReturnExpr(r) if has_attrs(r) => {}
        ast::Expr::ReturnExpr(r) => {
            if !r.expr().is_some_and(|value| borrows_from_a_guard(&value)) {
                at(Lint::NeedlessReturn, r.syntax(), "unneeded `return` statement".into());
            }
        }
        // rustc's span for what is in parentheses has them.
        ast::Expr::ParenExpr(p) => {
            if let Some(inner) = p.expr() {
                last_expr(&inner, &mut |lint, node, message| {
                    let is_inner = node == inner.syntax();
                    at(lint, if is_inner { p.syntax() } else { node }, message);
                });
            }
        }
        ast::Expr::IfExpr(i) => {
            for block in [
                i.then_branch(),
                match i.else_branch() {
                    Some(ast::ElseBranch::Block(b)) => Some(b),
                    _ => None,
                },
            ]
            .into_iter()
            .flatten()
            {
                if let Some(list) = block.stmt_list() {
                    last_of(&list, at);
                }
            }
            if let Some(ast::ElseBranch::IfExpr(inner)) = i.else_branch() {
                last_expr(&ast::Expr::IfExpr(inner), at);
            }
        }
        ast::Expr::MatchExpr(m) => {
            for arm in m.match_arm_list().into_iter().flat_map(|l| l.arms()) {
                if let Some(e) = arm.expr() {
                    last_expr(&e, at);
                }
            }
        }
        // An `async` block is a body of its own, and a `return` in a `try` one, a `const` or a `gen` isn't its value.
        ast::Expr::BlockExpr(b)
            if b.async_token().is_none() && b.gen_token().is_none() && b.const_token().is_none() && b.try_block_modifier().is_none() =>
        {
            if let Some(list) = b.stmt_list() {
                last_of(&list, at);
            }
        }
        _ => {}
    }
}

/// Attributes on a `return` (a statement's attributes are its expression's).
fn has_attrs(r: &ast::ReturnExpr) -> bool {
    r.attrs().any(|a| !attr_text(&a).starts_with("expect("))
}

/// Does `value` use a guard that it makes and doesn't keep: `m.lock().unwrap().len()`? Without the `return` that guard is dropped
/// after the locals of the body are, so clippy is silent (`leaks_droppable_temporary_with_limited_lifetime`). It goes by the type;
/// this goes by the names of std's methods that give one.
fn borrows_from_a_guard(value: &ast::Expr) -> bool {
    let mut nodes = value.syntax().preorder();
    while let Some(event) = nodes.next() {
        let WalkEvent::Enter(node) = event else { continue };
        // What is in these is dropped where they end. The tail of a block isn't among them, nor is a macro's call.
        let ends = matches!(node.kind(), SyntaxKind::CLOSURE_EXPR | SyntaxKind::MATCH_ARM)
            || (ast::Stmt::can_cast(node.kind()) && node.kind() != SyntaxKind::MACRO_CALL)
            || ast::BlockExpr::cast(node.clone()).is_some_and(|b| b.async_token().is_some());
        if ends {
            nodes.skip_subtree();
        } else if let Some(call) = ast::MacroCall::cast(node.clone()) {
            if matches_a_guard(&call) {
                return true;
            }
        } else if let Some(call) = ast::MethodCallExpr::cast(node)
            && let Some(guard) = guard_of(&call)
            && is_borrowed(call.into(), guard)
        {
            return true;
        }
    }
    false
}

/// What has a destructor and borrows from what it is made of.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Guard {
    /// Of a lock or a cell, or a `Result` with one.
    Lock,
    /// An iterator that takes from a collection.
    Drain,
}

/// The guard that a method of this name and number of arguments gives, when it is one of std's: `x.lock()`, `x.drain(..)`.
fn guard_named(name: &str, args: usize) -> Option<Guard> {
    match name {
        "lock" | "read" | "write" | "borrow" | "borrow_mut" | "try_lock" | "try_read" | "try_write" | "try_borrow" | "try_borrow_mut"
        | "peek_mut"
            if args == 0 =>
        {
            Some(Guard::Lock)
        }
        "drain" if args <= 1 => Some(Guard::Drain),
        _ => None,
    }
}

fn guard_of(call: &ast::MethodCallExpr) -> Option<Guard> {
    guard_named(call.name_ref()?.text(), call.arg_list().map_or(0, |l| l.args().count()))
}

/// `matches!(*m.lock().unwrap(), ..)`, a `match` on it.
fn matches_a_guard(call: &ast::MacroCall) -> bool {
    let is_matches = call.path().and_then(|p| p.segment()).and_then(|s| s.name_ref()).is_some_and(|n| n.text() == "matches");
    let Some(tree) = call.token_tree().filter(|_| is_matches) else { return false };
    let tokens = tree.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token);
    tokens.filter(|t| t.kind() == SyntaxKind::IDENT).any(|t| guard_named(t.text(), 0) == Some(Guard::Lock))
}

/// Is the guard that `made` gives, itself or in a `Result` that is unwrapped, used by reference where it is made?
fn is_borrowed(mut made: ast::Expr, guard: Guard) -> bool {
    loop {
        let Some(parent) = made.syntax().parent().and_then(ast::Expr::cast) else { return false };
        let is = |part: Option<ast::Expr>| part.is_some_and(|p| p.syntax() == made.syntax());
        match &parent {
            ast::Expr::ParenExpr(_) | ast::Expr::TryExpr(_) | ast::Expr::AwaitExpr(_) => {}
            ast::Expr::MethodCallExpr(call) => {
                let name = call.name_ref();
                match (guard, name.as_ref().map_or("", |n| n.text())) {
                    // It has the guard.
                    (Guard::Lock, "expect" | "map_err" | "ok" | "unwrap" | "unwrap_or_else")
                    | (
                        Guard::Drain,
                        "chain" | "enumerate" | "filter" | "filter_map" | "flat_map" | "fuse" | "inspect" | "map" | "peekable" | "rev"
                        | "skip" | "skip_while" | "step_by" | "take" | "take_while" | "zip",
                    ) => {}
                    // It takes the guard.
                    (Guard::Lock, "and_then" | "is_ok_and" | "is_some_and" | "lines" | "map" | "map_or" | "map_or_else")
                    | (
                        Guard::Drain,
                        "collect" | "count" | "fold" | "for_each" | "last" | "max" | "max_by" | "max_by_key" | "min" | "min_by"
                        | "min_by_key" | "partition" | "product" | "sum" | "unzip",
                    ) => return false,
                    _ => return true,
                }
            }
            ast::Expr::RefExpr(_) | ast::Expr::FieldExpr(_) | ast::Expr::LetExpr(_) => return true,
            ast::Expr::MatchExpr(m) => return is(m.expr()),
            ast::Expr::PrefixExpr(p) => return p.op_kind() == Some(UnaryOp::Deref),
            ast::Expr::IndexExpr(i) => return is(i.base()),
            _ => return false,
        }
        made = parent;
    }
}

#[cfg(test)]
mod tests {
    use crate::{Config, Lint, lint_source};

    /// How many findings `value` has as what a function returns, and a closure, and an `async` block.
    fn returns(value: &str) -> [usize; 3] {
        ["fn f() { return VALUE; }", "fn f() { let _ = || { return VALUE; }; }", "fn f() { let _ = async { return VALUE; }; }"]
            .map(|body| count(&body.replace("VALUE", value)))
    }

    fn count(text: &str) -> usize {
        lint_source(text, &Config::default()).iter().filter(|f| f.lint == Lint::NeedlessReturn).count()
    }

    #[test]
    fn a_return_that_ends_a_closure_or_an_async_block_is_needless() {
        for (text, want) in [
            ("|| return 1", 1),
            ("|| return", 1),
            ("|x| match x { 1 => return 2, _ => 3 }", 1),
            ("|x| if x { return 1 } else { return 2 }", 2),
            ("async || { return 1; }", 1),
            // One each, and not one more for the closure around it.
            ("|| async move { return 1; }", 1),
            ("|| || return 1", 1),
            ("|| async { if x { return 1; } 2 }", 0),
            ("|| { loop { return 1; } }", 0),
            ("|| { #[cfg(unix)] return 1; #[cfg(not(unix))] return 2; }", 0),
            ("|| { #[allow(clippy::needless_return)] return 1; }", 0),
        ] {
            assert_eq!(count(&format!("fn f() {{ let _ = {text}; }}")), want, "{text}");
        }
        assert_eq!(count("fn f() -> impl Fn() -> u8 { return || { return 1; }; }"), 2);
        assert_eq!(count("fn f() -> impl Future { async { return 1; } }"), 1);
    }

    #[test]
    fn a_return_in_any_block_or_parentheses_is_needless() {
        for body in ["unsafe { return 1; }", "'a: { return 1; }", "(return 1)", "{ { return 1; } }", "match x { _ => unsafe { return 1 } }"]
        {
            assert_eq!(count(&format!("fn f() -> u8 {{ {body} }}")), 1, "{body}");
        }
    }

    #[test]
    fn a_return_that_keeps_a_guard_from_outliving_the_locals_is_left_alone() {
        for value in [
            "m.lock().unwrap().len()",
            "m.lock().expect(\"a lock\").a",
            "m.lock().is_ok()",
            "m.lock().await.len()",
            "m.read()?[0]",
            "*m.borrow()",
            "(m.borrow_mut()).a.b + 1",
            "g(&m.borrow())",
            "v.drain(..).next()",
            "v.drain(..).map(g).next()",
            "m.lock().ok()?.take()",
            "match m.lock() { Ok(g) => g.len(), _ => 0 }",
            "matches!(*m.lock().unwrap(), Some(1))",
            "{ m.borrow().len() }",
        ] {
            assert_eq!(returns(value), [0; 3], "{value}");
        }
        for value in [
            "m.lock().unwrap()",
            "m.lock()",
            "g(m.borrow())",
            "v[m.borrow()]",
            "r.read(b).len()",
            "v.iter().max()",
            "g(|| m.borrow().len())",
            "{ let n = m.borrow().len(); n }",
            "v.drain(..).collect()",
            "m.lock().map(|g| g.len()).unwrap_or(0)",
            "matches!(x, Some(1))",
            "match c { 1 => m.lock().unwrap().len(), _ => 0 }",
        ] {
            assert_eq!(returns(value), [1; 3], "{value}");
        }
    }
}
