//! `unnecessary_literal_bound` (`clippy_lints/src/unnecessary_literal_bound.rs`): `-> &str` of a function that returns
//! nothing but string literals.

use super::super::Sink;
use super::bools::is_primitive;
use crate::Lint;
use ra_ap_syntax::ast::{self, AstNode, HasName};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, WalkEvent};

/// Macros of std's that return nothing and don't hide a `return`, as far as their arguments say.
const HARMLESS: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "dbg",
    "eprint",
    "eprintln",
    "format",
    "panic",
    "print",
    "println",
    "todo",
    "unimplemented",
    "unreachable",
    "vec",
    "write",
    "writeln",
];

/// A function with a body that returns `&str`, as `&'_ str` or without a lifetime, and returns only string literals.
pub(super) fn check(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(function) = ast::Fn::cast(node.clone()) else { return };
    // An `async fn` returns a future, not the `&str`.
    if function.async_token().is_some() {
        return;
    }
    let Some(ast::Type::RefType(ret)) = function.ret_type().and_then(|r| r.ty()) else { return };
    if ret.mut_token().is_some() || ret.lifetime().is_some_and(|l| l.text() != "'_") {
        return;
    }
    let Some(ast::Type::PathType(inner)) = ret.ty() else { return };
    let is_str = inner.path().is_some_and(|p| is_primitive(&p, "str"));
    let Some(body) = function.body() else { return };
    if !is_str || !returns_only_literals(&body) {
        return;
    }
    sink(
        Lint::UnnecessaryLiteralBound,
        node,
        ret.syntax().text_range().start(),
        "returning a `str` unnecessarily tied to the lifetime of arguments".into(),
    );
}

/// `expr`, without the parentheses, is a string literal, or a call of one of std's macros that expands to one.
fn is_str_literal(expr: Option<ast::Expr>) -> bool {
    let mut expr = expr;
    while let Some(ast::Expr::ParenExpr(p)) = expr {
        expr = p.expr();
    }
    match expr {
        Some(ast::Expr::Literal(l)) => l.token().kind() == SyntaxKind::STRING,
        Some(ast::Expr::MacroExpr(m)) => m.macro_call().is_some_and(|c| expands_to_str(&c)),
        _ => false,
    }
}

/// The macros of std's that expand to a string literal.
const LITERAL_MACROS: &[&str] = &["concat", "env", "file", "include_str", "module_path", "stringify"];

/// Is `call` one of those, as far as the file says: no `macro_rules!` of its name in the file?
fn expands_to_str(call: &ast::MacroCall) -> bool {
    let Some(path) = call.path() else { return false };
    let Some(name) = path.segment().and_then(|s| s.name_ref()) else { return false };
    let std = match path.qualifier() {
        None => true,
        Some(q) => matches!(q.to_string().as_str(), "std" | "core" | "::std" | "::core"),
    };
    let name = name.text();
    std && LITERAL_MACROS.contains(&name)
        && !call
            .syntax()
            .ancestors()
            .last()
            .is_some_and(|root| root.descendants().filter_map(ast::MacroRules::cast).any(|m| m.name().is_some_and(|n| n.text() == name)))
}

/// The tail of the body is a string literal, and so is what each `return` in it, but not in a closure or another item,
/// gives. clippy asks the same of the tail only when there is one: a body that ends in `return "a";` has none.
fn returns_only_literals(body: &ast::BlockExpr) -> bool {
    if !is_str_literal(body.tail_expr()) {
        return false;
    }
    let mut walk = body.syntax().preorder();
    while let Some(event) = walk.next() {
        let WalkEvent::Enter(node) = event else { continue };
        if node == *body.syntax() {
            continue;
        }
        match node.kind() {
            // Bodies of their own.
            SyntaxKind::CLOSURE_EXPR => walk.skip_subtree(),
            SyntaxKind::BLOCK_EXPR
                if ast::BlockExpr::cast(node.clone()).is_some_and(|b| b.async_token().is_some() || b.const_token().is_some()) =>
            {
                walk.skip_subtree();
            }
            SyntaxKind::RETURN_EXPR => {
                if let Some(value) = ast::ReturnExpr::cast(node).and_then(|r| r.expr())
                    && !is_str_literal(Some(value))
                {
                    return false;
                }
            }
            // `?` is a `return` of what the residual makes.
            SyntaxKind::TRY_EXPR => return false,
            SyntaxKind::MACRO_CALL => {
                let Some(call) = ast::MacroCall::cast(node) else { continue };
                if !is_harmless(&call) && !expands_to_str(&call) {
                    return false;
                }
                walk.skip_subtree();
            }
            kind if ast::Item::can_cast(kind) => walk.skip_subtree(),
            _ => {}
        }
    }
    true
}

/// A call of one of the macros of std's that return nothing, with no `return` or `?` in its arguments.
fn is_harmless(call: &ast::MacroCall) -> bool {
    let Some(path) = call.path() else { return false };
    let named = path.qualifier().is_none() && path.segment().and_then(|s| s.name_ref()).is_some_and(|n| HARMLESS.contains(&n.text()));
    named
        && call.token_tree().is_some_and(|t| {
            !t.syntax().descendants_with_tokens().any(|e| matches!(e.kind(), SyntaxKind::RETURN_KW | SyntaxKind::QUESTION))
        })
}

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use crate::Lint;

    const L: Lint = Lint::UnnecessaryLiteralBound;

    #[test]
    fn a_function_that_returns_a_literal() {
        assert_eq!(places(L, "impl S { fn f(&self) -> &str { \"a\" } }"), [(1, 25)]);
        assert_eq!(places(L, "impl S { fn f(&self) -> &'_ str { \"a\" } }"), [(1, 25)]);
        assert_eq!(places(L, "fn f(x: &u8) -> &str { (\"a\") }"), [(1, 17)]);
        assert_eq!(places(L, "fn f(x: &u8) -> &str { r#\"a\"# }"), [(1, 17)]);
        assert_eq!(places(L, "trait T { fn f(&self) -> &str { \"a\" } }"), [(1, 26)]);
        assert_eq!(places(L, "impl T for S { fn f(&self) -> &str { \"a\" } }"), [(1, 31)]);
        assert_eq!(places(L, "fn f(x: &u8) -> &str { if x { return \"a\"; } \"b\" }"), [(1, 17)]);
        assert_eq!(places(L, "fn f(x: &u8) -> &str { unreachable!(\"x\"); \"b\" }"), [(1, 17)]);
    }

    #[test]
    fn what_is_not_a_literal_or_not_a_str_is_left_alone() {
        assert_eq!(places(L, "fn f(x: &u8) -> &'static str { \"a\" }"), []);
        assert_eq!(places(L, "fn f<'a>(x: &'a u8) -> &'a str { \"a\" }"), []);
        assert_eq!(places(L, "fn f(x: &mut u8) -> &mut str { \"a\" }"), []);
        assert_eq!(places(L, "fn f(x: &u8) -> &[u8] { \"a\" }"), []);
        assert_eq!(places(L, "fn f(x: &u8) -> String { \"a\" }"), []);
        assert_eq!(places(L, "fn f(x: &u8) -> &str { x.name() }"), []);
        assert_eq!(places(L, "fn f(x: &u8) -> &str { if x { \"a\" } else { \"b\" } }"), []);
        assert_eq!(places(L, "fn f(x: &u8) -> &str { b\"a\" }"), []);
        assert_eq!(places(L, "fn f(x: &u8) -> &str { return \"a\"; }"), []);
        assert_eq!(places(L, "fn f(x: &u8) -> &str { if x { return x.name(); } \"b\" }"), []);
        assert_eq!(places(L, "fn f(x: &u8) -> &str { m!(); \"b\" }"), []);
        assert_eq!(places(L, "fn f(x: &u8) -> &str { println!(\"{}\", return x.name()); \"b\" }"), []);
        assert_eq!(places(L, "trait T { fn f(&self) -> &str; }"), []);
        assert_eq!(places(L, "async fn f(x: &u8) -> &str { \"a\" }"), []);
        assert_eq!(
            places(L, "fn f(x: &u8) -> &str { \"a\" }\n#[allow(clippy::unnecessary_literal_bound)]\nfn g(x: &u8) -> &str { \"a\" }"),
            [(1, 17)]
        );
    }

    #[test]
    fn a_macro_of_std_that_expands_to_a_literal() {
        assert_eq!(places(L, "fn f(x: &u8) -> &str { concat!(\"a\", \"b\") }"), [(1, 17)]);
        assert_eq!(places(L, "fn f(x: &u8) -> &str { stringify!(a) }"), [(1, 17)]);
        assert_eq!(places(L, "fn f(x: &u8) -> &str { std::module_path!() }"), [(1, 17)]);
        assert_eq!(places(L, "fn f(x: &u8) -> &str { if x { return file!(); } \"b\" }"), [(1, 17)]);
        assert_eq!(places(L, "fn f(x: &u8) -> &str { line!() }"), []);
        assert_eq!(places(L, "fn f(x: &u8) -> &str { other::concat!(\"a\") }"), []);
        assert_eq!(places(L, "macro_rules! concat { () => { x } }\nfn f(x: &u8) -> &str { concat!() }"), []);
        assert_eq!(places(L, "fn f(x: &u8) -> &std::primitive::str { \"a\" }"), [(1, 17)]);
        assert_eq!(places(L, "fn f(x: &u8) -> &other::primitive::str { \"a\" }"), []);
    }

    #[test]
    fn closures_and_items_in_the_body_have_returns_of_their_own() {
        assert_eq!(places(L, "fn f(x: &u8) -> &str { let g = || { return 1; }; \"b\" }"), [(1, 17)]);
        assert_eq!(places(L, "fn f(x: &u8) -> &str { fn g() -> u8 { return 1; } \"b\" }"), [(1, 17)]);
        assert_eq!(places(L, "fn f(x: &u8) -> &str { let g = async { return 1; }; \"b\" }"), [(1, 17)]);
        assert_eq!(places(L, "fn f(x: &u8) -> &str { let g = |x| { x }; fn h(x: &u8) -> &str { \"c\" } \"b\" }"), [(1, 17), (1, 59)]);
    }
}
