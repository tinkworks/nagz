//! `unused_async` and `unused_async_trait_impl`: an `async fn` with no `.await` in it.

use super::super::{Sink, bare};
use super::{is_rewritten, is_stub};
use crate::Lint;
use crate::source::head_start;
use ra_ap_syntax::ast::{self, AstNode, HasName, HasVisibility};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken};

/// Run the lints on a function `node`.
pub(super) fn check(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(function) = ast::Fn::cast(node.clone()) else { return };
    if function.async_token().is_none() {
        return;
    }
    let Some(body) = function.body() else { return };
    let container = node.parent().filter(|p| p.kind() == SyntaxKind::ASSOC_ITEM_LIST).and_then(|p| p.parent());
    let in_trait = container.as_ref().is_some_and(|c| c.kind() == SyntaxKind::TRAIT);
    let trait_impl = container.as_ref().and_then(|c| ast::Impl::cast(c.clone())).is_some_and(|i| i.trait_().is_some());
    // A provided method of a trait is skipped, and one of an impl of a trait has a lint of its own.
    if in_trait || is_rewritten(node) || is_stub(&body) || awaits(body.syntax()) {
        return;
    }
    let start = head_start(node);
    if !trait_impl && (container.is_some() || is_local_and_unnamed_as_a_value(&function)) {
        sink(Lint::UnusedAsync, node, start, "unused `async` for function with no await statements".into());
    }
    // Inherent methods too: clippy's pass looks at every item of an impl.
    if container.as_ref().is_some_and(|c| c.kind() == SyntaxKind::IMPL) && tail_is_returned(&body) && !has_uninhabited_param(&function) {
        sink(Lint::UnusedAsyncTraitImpl, node, start, "unused `async` for async trait impl function with no `.await` statements".into());
    }
}

/// Is there an `.await` that is the function's own: not in a nested closure, item or `async` block? The tokens of a macro
/// are not read as code, so an `await` among them counts, wherever the macro puts it.
fn awaits(body: &SyntaxNode) -> bool {
    let mut stack = vec![body.clone()];
    while let Some(node) = stack.pop() {
        for child in crate::work::counted(node.children_with_tokens()) {
            match child {
                NodeOrToken::Token(t) => {
                    if t.kind() == SyntaxKind::AWAIT_KW {
                        return true;
                    }
                }
                NodeOrToken::Node(n) => match n.kind() {
                    SyntaxKind::AWAIT_EXPR => return true,
                    SyntaxKind::MACRO_CALL if may_await(&n) => return true,
                    SyntaxKind::CLOSURE_EXPR | SyntaxKind::FN | SyntaxKind::CONST | SyntaxKind::STATIC => {}
                    SyntaxKind::BLOCK_EXPR if ast::BlockExpr::cast(n.clone()).is_some_and(|b| b.async_token().is_some()) => {}
                    _ => stack.push(n),
                },
            }
        }
    }
    false
}

/// Can the macro call `call` expand to an `.await`? clippy reads the expansion, where `tokio::select!`, `join!` and the like have
/// one that this can't see; only the macros of std's that are known to write none are left out.
fn may_await(call: &SyntaxNode) -> bool {
    const PLAIN: &[&str] = &[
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
        "include",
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
    let Some(path) = ast::MacroCall::cast(call.clone()).and_then(|c| c.path()) else { return true };
    let std_path = path.qualifier().is_none_or(|q| matches!(q.to_string().as_str(), "std" | "core" | "::std" | "::core"));
    let name = path.segment().and_then(|s| s.name_ref()).map(|n| bare(n.text()).to_string());
    !(std_path && name.is_some_and(|n| PLAIN.contains(&n.as_str())))
}

/// Does the body end in an expression, which `core::future::ready` would take?
fn tail_is_returned(body: &ast::BlockExpr) -> bool {
    body.tail_expr().is_some()
}

/// Is a parameter of a type that nothing has a value of: `!`, `Infallible`, an `enum` of the file with no variants? clippy
/// leaves such a function alone, as the future can never be polled.
fn has_uninhabited_param(function: &ast::Fn) -> bool {
    let Some(params) = function.param_list() else { return false };
    let empty_enums = &super::facts::of(function.syntax()).empty_enums;
    params.params().filter_map(|p| p.ty()).any(|ty| {
        let text = ty.syntax().text().to_string();
        let text = text.trim_start_matches(['&', ' ']).trim_start_matches("mut ").trim();
        text == "!"
            || text.rsplit("::").next().is_some_and(|last| {
                let last = last.split('<').next().unwrap_or_default().trim();
                last == "Infallible" || empty_enums.contains(last)
            })
    })
}

/// A free function: clippy says nothing when some path names it without calling it (`let f = name;`, `spawn(name)`, a
/// `use`), as its `async` may be needed for what that is passed to. This reads the file for such a path, and where another
/// file could have one it says no: a function that isn't private to the module, or a module with files of its own.
fn is_local_and_unnamed_as_a_value(function: &ast::Fn) -> bool {
    let node = function.syntax();
    let Some(name) = function.name().map(|n| bare(n.text()).to_string()) else { return false };
    let Some(scope) = node.parent() else { return false };
    match scope.kind() {
        // A function in a block can be named in that block only.
        SyntaxKind::STMT_LIST => {}
        SyntaxKind::SOURCE_FILE | SyntaxKind::ITEM_LIST => {
            if function.visibility().is_some() || super::facts::of(node).out_of_line_scopes.contains(&scope.text_range()) {
                return false;
            }
        }
        _ => return false,
    }
    !super::facts::of(node).value_names.contains(&name)
}

/// Is `token` a name `name` that something may use as a value: any mention but a call of the path, and the function's own
/// name and what is called by that name as a method?
pub(super) fn is_value_use(token: &SyntaxToken, name: &str) -> bool {
    if token.kind() != SyntaxKind::IDENT || bare(token.text()) != name {
        return false;
    }
    let Some(parent) = token.parent() else { return false };
    match parent.kind() {
        SyntaxKind::NAME => !parent.parent().is_some_and(|d| ast::Fn::can_cast(d.kind())),
        SyntaxKind::NAME_REF => {
            let Some(grand) = parent.parent() else { return true };
            match grand.kind() {
                SyntaxKind::METHOD_CALL_EXPR | SyntaxKind::FIELD_EXPR => false,
                SyntaxKind::PATH_SEGMENT => {
                    // The path is a callee when it is the whole of what the call's function is.
                    let path = grand.parent();
                    let is_last = path.as_ref().and_then(SyntaxNode::parent).is_none_or(|pp| pp.kind() != SyntaxKind::PATH);
                    let callee = path.as_ref().and_then(SyntaxNode::parent).filter(|e| e.kind() == SyntaxKind::PATH_EXPR);
                    let call = callee.as_ref().and_then(SyntaxNode::parent).filter(|c| c.kind() == SyntaxKind::CALL_EXPR);
                    !(is_last && call.is_some_and(|c| c.first_child() == callee))
                }
                _ => true,
            }
        }
        // In the tokens of a macro: a call is a name before `(` that no `.` goes before.
        SyntaxKind::TOKEN_TREE => {
            let next = std::iter::successors(token.next_token(), SyntaxToken::next_token).find(|t| !t.kind().is_trivia());
            let before = std::iter::successors(token.prev_token(), SyntaxToken::prev_token).find(|t| !t.kind().is_trivia());
            let called = next.is_some_and(|t| t.kind() == SyntaxKind::L_PAREN);
            let method_or_item = before.is_some_and(|t| matches!(t.kind(), SyntaxKind::DOT | SyntaxKind::FN_KW));
            !(called || method_or_item)
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::places;
    use crate::Lint;

    fn unused(text: &str) -> Vec<(u32, u32)> {
        places(Lint::UnusedAsync, text)
    }

    fn in_impl(text: &str) -> Vec<(u32, u32)> {
        places(Lint::UnusedAsyncTraitImpl, text)
    }

    #[test]
    fn an_async_fn_with_no_await_is_found() {
        assert_eq!(unused("async fn f() -> u8 { 4 }\n"), [(1, 1)]);
        assert_eq!(unused("\n#[inline]\n/// d\nasync fn f() {}\n"), [(4, 1)]);
        assert_eq!(unused("fn g() { async fn f() {} f(); }\n"), [(1, 10)]);
        assert_eq!(unused("struct S;\nimpl S {\n    pub async fn m(&self) {}\n}\n"), [(3, 5)]);
        assert_eq!(unused("struct S;\nimpl S {\n    async fn m() {}\n}\n"), [(3, 5)]);
    }

    #[test]
    fn an_await_of_the_function_s_own_is_not() {
        assert_eq!(unused("async fn f() { g().await; }\n").len(), 0);
        assert_eq!(unused("async fn f() { if a { g().await } }\n").len(), 0);
        assert_eq!(unused("async fn f() { let _ = (g().await, 1); }\n").len(), 0);
        assert_eq!(unused("async fn f() { m!(g().await); }\n").len(), 0);
        assert_eq!(unused("async fn f() { println!(\"{}\", g().await); }\n").len(), 0);
    }

    #[test]
    fn an_await_in_something_else_is_not_the_function_s() {
        assert_eq!(unused("async fn f() { let _ = async { g().await }; }\n").len(), 1);
        assert_eq!(unused("async fn f() { let _ = async move { g().await }; }\n").len(), 1);
        assert_eq!(unused("async fn f() { let _ = async || g().await; }\n").len(), 1);
        assert_eq!(unused("async fn f() { async fn h() { g().await } }\n").len(), 1);
        assert_eq!(unused("async fn f() { const C: u8 = { async { g().await }; 1 }; }\n").len(), 1);
    }

    #[test]
    fn a_trait_s_function_is_left_to_the_other_lint() {
        assert_eq!(unused("trait T { async fn f(&self) { 1 } }\n").len(), 0);
        assert_eq!(unused("trait T { async fn f(&self); }\nstruct S;\nimpl T for S { async fn f(&self) { 1 } }\n").len(), 0);
        assert_eq!(
            in_impl("trait T { async fn f(&self) -> u8; }\nstruct S;\nimpl T for S {\n    async fn f(&self) -> u8 { 1 }\n}\n"),
            [(4, 5)]
        );
    }

    #[test]
    fn a_stub_is_left_alone() {
        assert_eq!(unused("async fn f() { todo!() }\n").len(), 0);
        assert_eq!(unused("async fn f() { unimplemented!(); }\n").len(), 0);
        assert_eq!(unused("async fn f() { let _ = 1; std::todo!() }\n").len(), 0);
        assert_eq!(unused("async fn f() { todo!(); let _ = 1; }\n").len(), 1);
        assert_eq!(unused("async fn f() { let _ = todo!(); }\n").len(), 1);
    }

    #[test]
    fn a_function_named_as_a_value_is_left_alone() {
        assert_eq!(unused("async fn f() {}\nfn g() { spawn(f); }\n").len(), 0);
        assert_eq!(unused("async fn f() {}\nfn g() { let h = f; }\n").len(), 0);
        assert_eq!(unused("async fn f() {}\nuse self::f as h;\n").len(), 0);
        assert_eq!(unused("async fn f() {}\nfn g() { spawn(m!(f)); }\n").len(), 0);
        assert_eq!(unused("async fn f() {}\nfn g() { m!(f); }\n").len(), 0);
        assert_eq!(unused("async fn f() {}\nfn g() { S { f }; }\n").len(), 0);
        assert_eq!(unused("async fn f() {}\nfn g() { f(); self::f(); x.f(); S::f(); }\n").len(), 1);
        assert_eq!(unused("async fn f() {}\nfn g() { m!(f(1)); m!(x.f); }\n").len(), 1, "a call in a macro's tokens");
    }

    #[test]
    fn a_function_that_other_files_may_name_is_left_alone() {
        assert_eq!(unused("pub async fn f() {}\n").len(), 0);
        assert_eq!(unused("pub(crate) async fn f() {}\n").len(), 0);
        assert_eq!(unused("async fn f() {}\nmod other;\n").len(), 0);
        assert_eq!(unused("mod m { async fn f() {} mod other; }\n").len(), 0);
        assert_eq!(unused("mod m { async fn f() {} }\nmod other;\n").len(), 1);
    }

    #[test]
    fn a_macro_that_may_await_leaves_the_function_alone() {
        // clippy reads the expansion: `tokio::select!` and `join!` poll with an `.await` that the call doesn't show.
        assert_eq!(unused("async fn f() { tokio::select! { _ = g() => {} } }\n").len(), 0);
        assert_eq!(unused("async fn f() { futures::join!(a, b); }\n").len(), 0);
        assert_eq!(unused("async fn f() { my_macro!(a); }\n").len(), 0);
        assert_eq!(unused("async fn f() { println!(\"x\"); assert!(true); }\n").len(), 1);
        assert_eq!(unused("async fn f() { std::println!(\"x\"); }\n").len(), 1);
    }

    #[test]
    fn a_method_may_be_public() {
        assert_eq!(unused("struct S;\nimpl S { pub async fn m(&self) {} }\n").len(), 1);
    }

    #[test]
    fn a_rewriting_attribute_leaves_it_alone() {
        assert_eq!(unused("#[tokio::main]\nasync fn main() {}\n").len(), 0);
        assert_eq!(unused("#[async_trait]\nimpl T for S { async fn f(&self) -> u8 { 1 } }\n").len(), 0);
        assert_eq!(in_impl("#[async_trait]\nimpl T for S { async fn f(&self) -> u8 { 1 } }\n").len(), 0);
        assert_eq!(unused("#[get(\"/\")]\nasync fn f() {}\n").len(), 0);
        assert_eq!(unused("#[inline]\n#[allow(dead_code)]\n#[cfg_attr(test, inline)]\nasync fn f() {}\n").len(), 1);
        assert_eq!(unused("#[cfg_attr(test, tokio::test)]\nasync fn f() {}\n").len(), 0);
    }

    #[test]
    fn the_impl_lint_needs_a_tail_expression_and_inhabited_parameters() {
        let imp =
            |sig: &str, body: &str| in_impl(&format!("enum E {{}}\nstruct S;\nimpl T for S {{\n    async fn f({sig}) -> u8 {body}\n}}\n"));
        assert_eq!(imp("&self", "{ 1 }").len(), 1);
        assert_eq!(imp("&self", "{ g(); }").len(), 0);
        assert_eq!(imp("&self", "{ return 1; }").len(), 0);
        assert_eq!(imp("&self", "{ g().await }").len(), 0);
        assert_eq!(imp("&self, x: !", "{ 1 }").len(), 0);
        assert_eq!(imp("&self, x: &E", "{ 1 }").len(), 0);
        assert_eq!(imp("&self, x: std::convert::Infallible", "{ 1 }").len(), 0);
        assert_eq!(imp("&self, x: u8", "{ 1 }").len(), 1);
        assert_eq!(imp("&self", "{ todo!() }").len(), 0);
    }

    #[test]
    fn an_inherent_method_has_both_lints() {
        let text = "struct S;\nimpl S {\n    async fn f(&self) -> u8 { 1 }\n}\n";
        assert_eq!(unused(text), [(3, 5)]);
        assert_eq!(in_impl(text), [(3, 5)]);
    }

    #[test]
    fn a_level_on_the_function_or_around_it_applies() {
        assert_eq!(unused("#[allow(clippy::unused_async)]\nasync fn f() {}\n").len(), 0);
        assert_eq!(unused("#[allow(clippy::pedantic)]\nmod m { async fn f() {} }\n").len(), 0);
        assert_eq!(in_impl("#[allow(clippy::unused_async_trait_impl)]\nimpl T for S { async fn f(&self) -> u8 { 1 } }\n").len(), 0);
    }
}
