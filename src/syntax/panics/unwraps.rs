//! `unwrap_in_result` and `fallible_impl_from`: an `unwrap` where the function could hand the failure on, or is a `From` that has none to hand on.
//!
//! Ported from `unwrap_in_result.rs` and `fallible_impl_from.rs` of clippy (rust-clippy at `rust-1.100.0`).

use super::super::arguments::OwnMacros;
use super::super::calls::ends_in;
use super::super::constructs::is_checked;
use super::super::idioms::{around, peel_parens};
use super::super::options::facts::facts;
use super::super::options::ty::{Cx, Ty};
use super::super::usages::late_start;
use super::super::{Name, Place, Sink, bare, resolve};
use super::result_fn::is_result;
use crate::source::{head_start, is_std_path};
use crate::tokens::{Names, const_context, failures_in_arguments};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasArgList, HasName};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, WalkEvent};

/// Which of the two types a value is of.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Option,
    Result,
}

impl Kind {
    fn of(ty: &Ty) -> Option<Kind> {
        match ty {
            Ty::Option(_) => Some(Kind::Option),
            Ty::Result(_) | Ty::Sure(_) => Some(Kind::Result),
            _ => None,
        }
    }
}

/// `unwrap_in_result` on the call `node`: `a.unwrap()` or `Option::unwrap(a)`.
pub(super) fn in_result(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let is_one = |name: &str| matches!(name, "expect" | "unwrap");
    // Most calls are of another name, and those make no node.
    let named = if node.kind() == SyntaxKind::METHOD_CALL_EXPR { SyntaxKind::NAME_REF } else { SyntaxKind::PATH_EXPR };
    if !ends_in(node, Some(named), |name| is_one(bare(name))) {
        return;
    }
    let (name, receiver) = if let Some(call) = ast::MethodCallExpr::cast(node.clone()) {
        let Some(name) = call.name_ref().map(|n| bare(n.text()).to_string()).filter(|n| is_one(n)) else { return };
        (name, call.receiver())
    } else {
        let callee = ast::CallExpr::cast(node.clone()).and_then(|c| c.expr()).and_then(peel_parens);
        let Some(ast::Expr::PathExpr(callee)) = callee else { return };
        let Some(path) = callee.path() else { return };
        let Some(name) = path.segment().and_then(|s| s.name_ref()).map(|n| bare(n.text()).to_string()).filter(|n| is_one(n)) else {
            return;
        };
        let Some(given) = returned(node, outside) else { return };
        if path.qualifier().and_then(|of| wrapper(&of)) == Some(given) {
            report(node, &name, given, config, outside, sink);
        }
        return;
    };
    // What the function returns is the cheaper question.
    let (Some(receiver), Some(given)) = (receiver, returned(node, outside)) else { return };
    if kind_of(&receiver, node, outside) == Some(given) {
        report(node, &name, given, config, outside, sink);
    }
}

fn report(node: &SyntaxNode, name: &str, given: Kind, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if is_checked(node, config, outside) {
        let what = if given == Kind::Option { "an `Option`" } else { "a `Result`" };
        sink(Lint::UnwrapInResult, node, late_start(node), format!("`{name}` used in a function that returns {what}").into());
    }
}

/// Which of std's two types `path` names.
fn wrapper(path: &ast::Path) -> Option<Kind> {
    let Name::Foreign(names) = resolve(path) else { return None };
    match names.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["std" | "core", "option", "Option"] => Some(Kind::Option),
        ["std" | "core", "fmt" | "io" | "result" | "thread", "Result"] => Some(Kind::Result),
        _ => None,
    }
}

/// What the function whose own code `node` is in returns, when it is one of the two. That of a closure, an `async` block or a constant isn't a function's, and clippy looks at no
/// function that a trait has a body for.
fn returned(node: &SyntaxNode, outside: Option<&Place<'_>>) -> Option<Kind> {
    let mut below: Option<SyntaxNode> = None;
    for n in around(node, outside) {
        crate::work::step(1);
        match n.kind() {
            SyntaxKind::CLOSURE_EXPR => return None,
            SyntaxKind::BLOCK_EXPR => {
                let block = ast::BlockExpr::cast(n.clone())?;
                if block.async_token().is_some() || block.gen_token().is_some() || block.const_token().is_some() {
                    return None;
                }
            }
            SyntaxKind::FN => {
                let function = ast::Fn::cast(n.clone())?;
                let of_a_trait = n.parent().and_then(|l| l.parent()).is_some_and(|t| t.kind() == SyntaxKind::TRAIT);
                // What is in its head is a constant.
                let in_body = below.is_some_and(|b| b.kind() == SyntaxKind::BLOCK_EXPR);
                if of_a_trait || !in_body || function.async_token().is_some() || function.gen_token().is_some() {
                    return None;
                }
                let ty = function.ret_type()?.ty()?;
                let cx = Cx::new(&n, None);
                return Kind::of(&cx.ty(&ty)).or_else(|| is_result(ty, &cx.facts).then_some(Kind::Result));
            }
            _ if const_context(&n) == Some(true) => return None,
            _ => {}
        }
        below = Some(n);
    }
    None
}

/// Which of the two `receiver` is: by its type, or by the name of the function of std's that gives it where the file has none of that name.
fn kind_of(receiver: &ast::Expr, at: &SyntaxNode, outside: Option<&Place<'_>>) -> Option<Kind> {
    let cx = Cx::new(at, outside);
    let ty = cx.expr(receiver).peeled();
    if ty != Ty::Unknown {
        return Kind::of(&ty);
    }
    let last = |p: ast::Path| p.segment().and_then(|s| s.name_ref()).map(|n| bare(n.text()).to_string());
    let (name, count) = match peel_parens(receiver.clone())? {
        ast::Expr::MethodCallExpr(m) => (bare(m.name_ref()?.text()).to_string(), m.arg_list()?.args().count()),
        ast::Expr::CallExpr(c) => {
            let ast::Expr::PathExpr(callee) = c.expr().and_then(peel_parens)? else { return None };
            let name = last(callee.path()?)?;
            let is_made = matches!(name.as_str(), "from_str" | "from_utf8" | "try_from");
            return (is_made && !cx.facts.defs.contains_key(&name)).then_some(Kind::Result);
        }
        ast::Expr::MacroExpr(m) => {
            let path = m.macro_call()?.path()?;
            let is_write = matches!(last(path.clone())?.as_str(), "write" | "writeln") && is_std_path(&path);
            return is_write.then_some(Kind::Result);
        }
        _ => return None,
    };
    if cx.facts.defs.contains_key(&name) {
        return None;
    }
    if let (ast::Expr::MethodCallExpr(m), "strip_prefix" | "strip_suffix") = (peel_parens(receiver.clone())?, name.as_str()) {
        return match cx.expr(&m.receiver()?).peeled() {
            Ty::Str | Ty::String => Some(Kind::Option),
            Ty::Path | Ty::PathBuf => Some(Kind::Result),
            _ => None,
        };
    }
    match (name.as_str(), count) {
        (
            "back" | "file_name" | "file_stem" | "first" | "front" | "last" | "max" | "min" | "next" | "next_back" | "pop" | "pop_back"
            | "pop_front" | "split_first" | "split_last",
            0,
        )
        | (
            "checked_add" | "checked_div" | "checked_mul" | "checked_pow" | "checked_rem" | "checked_sub" | "find" | "get" | "get_mut"
            | "max_by" | "max_by_key" | "min_by" | "min_by_key" | "nth" | "position" | "rposition" | "rsplit_once" | "split_once"
            | "to_digit",
            1,
        ) => Some(Kind::Option),
        ("flush" | "join" | "lock" | "parse" | "recv" | "try_into" | "try_lock" | "wait", 0)
        | ("map_err" | "ok_or" | "ok_or_else" | "read_exact" | "read_to_end" | "read_to_string" | "write_all" | "write_fmt", 1) => {
            Some(Kind::Result)
        }
        _ => None,
    }
}

/// `fallible_impl_from` on the `impl` `node`, which is in no macro's arguments.
pub(super) fn from(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, sink: &mut Sink<'_>) {
    let Some(imp) = ast::Impl::cast(node.clone()) else { return };
    let Some(ast::Type::PathType(of)) = imp.trait_() else { return };
    let Some(path) = of.path().filter(|p| p.segment().and_then(|s| s.name_ref()).is_some()) else { return };
    let is_from = match resolve(&path) {
        Name::Foreign(names) => {
            matches!(names.iter().map(String::as_str).collect::<Vec<_>>().as_slice(), ["std" | "core", "convert", "From"])
        }
        // A macro beside it has the name, and makes no trait of it unless the file has one.
        Name::Unknown => {
            let is_named = path.segment().and_then(|s| s.name_ref()).is_some_and(|n| n.text() == "From");
            is_named && path.qualifier().is_none() && !facts(node, None).declares("From")
        }
        Name::Here => false,
    };
    if !is_from {
        return;
    }
    let functions = imp.assoc_item_list().into_iter().flat_map(|l| l.assoc_items());
    for item in functions {
        let ast::AssocItem::Fn(function) = item else { continue };
        if function.name().is_none_or(|n| bare(n.text()) != "from") {
            continue;
        }
        if function.body().is_some_and(|b| may_fail(b.syntax(), config, own)) {
            sink(Lint::FallibleImplFrom, node, head_start(node), "consider implementing `TryFrom` instead".into());
        }
    }
}

/// Is there a `panic!` or an `unwrap` of one of the two types in `body`? Clippy goes into no closure, `async` block or constant there.
fn may_fail(body: &SyntaxNode, config: &Config, own: &OwnMacros<'_>) -> bool {
    let names = Names::new(own.year);
    let mut walk = body.preorder();
    while let Some(event) = walk.next() {
        let WalkEvent::Enter(node) = event else { continue };
        crate::work::step(1);
        let is_apart = match node.kind() {
            SyntaxKind::CLOSURE_EXPR => true,
            SyntaxKind::BLOCK_EXPR => {
                ast::BlockExpr::cast(node.clone()).is_some_and(|b| b.async_token().is_some() || b.gen_token().is_some())
            }
            SyntaxKind::MACRO_CALL => false,
            kind => ast::Item::can_cast(kind),
        };
        if is_apart || const_context(&node) == Some(true) {
            walk.skip_subtree();
            continue;
        }
        let found = if let Some(call) = ast::MethodCallExpr::cast(node.clone()) {
            is_unwrap(&call)
        } else if let Some(call) = ast::MacroCall::cast(node.clone()) {
            is_panic(&call, own) || {
                let has_own = Cx::new(&node, None).facts.defs.contains_key("unwrap");
                failures_in_arguments(&call, &names, |name, at| if name == "unwrap" { has_own } else { own.defines_at(name, at) })
            }
        } else {
            false
        };
        if found && is_checked(&node, config, None) {
            return true;
        }
    }
    false
}

/// Is `call` one of std's `panic!`?
fn is_panic(call: &ast::MacroCall, own: &OwnMacros<'_>) -> bool {
    let Some(path) = call.path() else { return false };
    let is_named = path.segment().and_then(|s| s.name_ref()).is_some_and(|n| bare(n.text()) == "panic");
    is_named && is_std_path(&path) && !own.defines(call)
}

/// Is `call` an `unwrap` of an `Option` or a `Result`? Where the type of what it is called on isn't known it is taken for one, unless the file has a function of that name.
pub(in crate::syntax) fn is_unwrap(call: &ast::MethodCallExpr) -> bool {
    if call.name_ref().is_none_or(|n| bare(n.text()) != "unwrap") || call.arg_list().is_none_or(|l| l.args().next().is_some()) {
        return false;
    }
    let Some(receiver) = call.receiver().and_then(peel_parens) else { return false };
    // Clippy leaves alone what a macro gives.
    if matches!(receiver, ast::Expr::MacroExpr(_)) {
        return false;
    }
    let cx = Cx::new(call.syntax(), None);
    match cx.expr(&receiver).peeled() {
        Ty::Unknown => !cx.facts.defs.contains_key("unwrap"),
        ty => Kind::of(&ty).is_some(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::{found, places};
    use crate::Lint;

    // The places and the answers in these tests are clippy 1.100.1's (2026-12-30).

    /// How many findings `unwrap_in_result` has in a function with `body` that returns `ty`.
    fn count(ty: &str, body: &str) -> usize {
        places(Lint::UnwrapInResult, &format!("fn f(o: Option<u8>, r: Result<u8, u8>, s: &str) -> {ty} {{ {body} }}")).len()
    }

    #[test]
    fn an_unwrap_of_what_the_function_returns_is_found() {
        for (option, result, body) in [
            (1, 0, "o.unwrap();"),
            (0, 1, "r.expect(\"a\");"),
            (0, 1, "Result::unwrap(r);"),
            (1, 0, "s.chars().next().unwrap();"),
            (0, 1, "s.parse::<u8>().unwrap();"),
            (1, 0, "s.strip_prefix(\"a\").unwrap();"),
            (0, 1, "u8::try_from(1).unwrap();"),
            (1, 1, "println!(\"{} {}\", o.unwrap(), r.unwrap());"),
            (0, 1, "writeln!(s, \"a\").unwrap();"),
            (0, 0, "a!(s).unwrap();"),
            (0, 0, "a().unwrap();"),
            (0, 0, "o.unwrap_or(1); r.unwrap_err();"),
            (0, 0, "|| (o.unwrap(), r.unwrap());"),
            (0, 0, "async { (o.unwrap(), r.unwrap()) };"),
            (0, 0, "const A: u8 = Some(1).unwrap(); [1; Some(1).unwrap()];"),
            (0, 0, "fn g(o: Option<u8>) { o.unwrap(); }"),
        ] {
            assert_eq!((count("Option<u8>", body), count("Result<u8, u8>", body)), (option, result), "{body}");
        }
        for ty in ["std::io::Result<u8>", "std::fmt::Result"] {
            assert_eq!(count(ty, "r.unwrap();"), 1, "{ty}");
        }
        assert_eq!(count("u8", "r.unwrap();"), 0);
        let message = &found(Lint::UnwrapInResult, "fn f(o: Option<u8>) -> Option<u8> { o.unwrap(); }")[0].2;
        assert_eq!(message, "`unwrap` used in a function that returns an `Option`");
    }

    #[test]
    fn a_method_of_the_file_s_own_is_none_of_std_s() {
        let own = "struct P;\nimpl P { fn next(&mut self) -> Result<u8, u8> { Err(1) } }\n";
        let count = |text: &str| places(Lint::UnwrapInResult, &format!("{own}{text}")).len();
        assert_eq!(count("impl P { fn unwrap(self) {} } fn f(p: P) -> Option<u8> { p.unwrap(); }"), 0);
        assert_eq!(count("fn f(p: Q) -> Option<u8> { p.next().unwrap(); }"), 0);
        assert_eq!(count("fn f(p: P) -> Result<u8, u8> { p.next().unwrap(); }"), 1);
    }

    /// `ignore`'s `DirEntry` gives an `Option<FileType>`, and std's a `Result`: neither is told by the name of the method.
    #[test]
    fn a_file_type_of_an_unknown_value_is_neither() {
        for ty in ["Option<u8>", "Result<u8, u8>"] {
            for body in ["e.file_type().unwrap();", "let t = e.file_type(); t.unwrap();"] {
                let text =
                    format!("use ignore::DirEntry;\nfn f(e: DirEntry) -> {ty} {{ {body} }}\nfn g() -> {ty} {{ let e = a(); {body} }}");
                assert_eq!(places(Lint::UnwrapInResult, &text), [], "{ty}: {body}");
            }
        }
    }

    #[test]
    fn a_file_type_of_std_s_entry_is_a_result() {
        let count = |entry: &str, ty: &str| {
            places(Lint::UnwrapInResult, &format!("{entry}\nfn f(e: &DirEntry) -> {ty} {{ e.file_type().unwrap(); }}")).len()
        };
        let own = "struct DirEntry;\nimpl DirEntry { fn file_type(&self) -> Option<u8> { None } }";
        for (entry, option, result) in [("use std::fs::DirEntry;", 0, 1), ("use ignore::DirEntry;", 0, 0), (own, 1, 0)] {
            assert_eq!((count(entry, "Option<u8>"), count(entry, "Result<u8, u8>")), (option, result), "{entry}");
        }
    }

    #[test]
    fn which_functions_are_looked_at() {
        let count = |text: &str| places(Lint::UnwrapInResult, text).len();
        assert_eq!(count("impl S { fn f(o: Option<u8>) -> Option<u8> { o.unwrap(); } }"), 1);
        assert_eq!(count("trait T { fn f(o: Option<u8>) -> Option<u8> { o.unwrap(); } }"), 0);
        assert_eq!(count("async fn f(o: Option<u8>) -> Option<u8> { o.unwrap(); }"), 0);
        assert_eq!(count("type A = Option<u8>; fn f(o: A) -> A { o.unwrap(); }"), 1);
    }

    #[test]
    fn a_from_that_may_fail_is_found() {
        let count = |body: &str| {
            places(Lint::FallibleImplFrom, &format!("impl From<Option<u8>> for S {{ fn from(o: Option<u8>) -> S {{ {body} }} }}")).len()
        };
        for body in [
            "o.unwrap();",
            "panic!();",
            "if a { std::panic!(\"b\") }",
            "a().unwrap();",
            "println!(\"{}\", o.unwrap());",
            "vec![b(panic!())];",
            "o.unwrap(); o.unwrap();",
        ] {
            assert_eq!(count(body), 1, "{body}");
        }
        for body in [
            "o.expect(\"a\");",
            "assert!(a);",
            "todo!();",
            "|| o.unwrap();",
            "vec![|| o.unwrap()];",
            "fn g() { panic!() }",
            "const A: u8 = Some(1).unwrap();",
            "a!().unwrap();",
            "vec![a!().unwrap()];",
            "o.unwrap_or(1);",
        ] {
            assert_eq!(count(body), 0, "{body}");
        }
    }

    #[test]
    fn a_from_is_std_s() {
        let count = |text: &str| places(Lint::FallibleImplFrom, text).len();
        let of = |path: &str| format!("impl {path}<A> for S {{ fn from(a: A) -> S {{ panic!() }} }}");
        for path in ["From", "std::convert::From", "core::convert::From"] {
            assert_eq!(count(&of(path)), 1, "{path}");
        }
        assert_eq!(count(&of("TryFrom")), 0);
        assert_eq!(count(&of("a::From")), 0);
        assert_eq!(count("impl S { fn from(a: A) -> S { panic!() } }"), 0);
        assert_eq!(count(&format!("trait From<A> {{ fn from(a: A) -> Self; }}\n{}", of("From"))), 0);
        // A macro that writes one brings no other `From`.
        let made = "macro_rules! made { () => { impl From<u8> for S { fn from(a: u8) -> S { S } } } }\nmade!();\n";
        assert_eq!(count(&format!("{made}{}", of("From"))), 1);
        // One of the file's has the name, so that of `a` isn't known.
        let own = "impl A { fn unwrap(self) {} }\n";
        assert_eq!(count(&format!("{own}impl From<A> for S {{ fn from(a: A) -> S {{ a.unwrap() }} }}")), 0);
    }
}
