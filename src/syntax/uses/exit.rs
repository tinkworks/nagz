//! `exit`: a call of `std::process::exit` in a function that isn't `main`.

use super::super::idioms::resolve::{Mode, Ns, resolve};
use super::super::{Place, Sink, bare};
use super::around;
use crate::Lint;
use crate::tokens::expr_start;
use ra_ap_syntax::ast::{self, AstNode, HasArgList, HasName};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

/// Run the lint on a call `node`.
pub(super) fn check(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    // A call of `exit` has the word in the file, where it is imported or called.
    if !crate::syntax::scan::names(node).exit {
        return;
    }
    let Some(call) = ast::CallExpr::cast(node.clone()) else { return };
    // `exit` takes one argument.
    let mut args = call.arg_list().map(|l| l.args()).into_iter().flatten();
    if args.next().is_none() || args.next().is_some() {
        return;
    }
    let Some(mut callee) = call.expr() else { return };
    while let ast::Expr::ParenExpr(p) = &callee {
        let Some(inner) = p.expr() else { return };
        callee = inner;
    }
    let ast::Expr::PathExpr(callee) = callee else { return };
    let Some(path) = callee.path() else { return };
    // Most calls are of something else: a path of several names is read before it is resolved. A single name may be one
    // that `use .. as` gives.
    let name = path.segment().and_then(|s| s.name_ref());
    if name.is_none_or(|n| path.qualifier().is_some() && bare(n.text()) != "exit") {
        return;
    }
    let wanted = |p: &[String]| matches!(p, [a, b, c] if a == "std" && b == "process" && c == "exit");
    if !resolve(&path, Ns::Value, node, outside, &wanted, &Mode::default()).is_some_and(|p| wanted(&p)) {
        return;
    }
    // clippy asks for the item that the call is in: a function that is not an associated one, and not `main`. A `const`, a
    // `static` and a method have no finding.
    let Some(owner) = around(node, outside).into_iter().find(is_owner) else { return };
    let in_item_fn = ast::Fn::cast(owner.clone()).is_some_and(|f| {
        let associated = owner.parent().is_some_and(|p| p.kind() == SyntaxKind::ASSOC_ITEM_LIST);
        !associated && f.name().is_some_and(|n| bare(n.text()) != "main")
    });
    if in_item_fn {
        sink(Lint::Exit, node, expr_start(node), "usage of `process::exit`".into());
    }
}

/// Is `node` something that owns the code in it, as clippy sees it: an item, a method?
fn is_owner(node: &SyntaxNode) -> bool {
    matches!(
        node.kind(),
        SyntaxKind::FN
            | SyntaxKind::CONST
            | SyntaxKind::STATIC
            | SyntaxKind::VARIANT
            | SyntaxKind::TYPE_ALIAS
            | SyntaxKind::STRUCT
            | SyntaxKind::ENUM
            | SyntaxKind::UNION
            | SyntaxKind::TRAIT
            | SyntaxKind::IMPL
    )
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::places;
    use crate::Lint;

    fn exit(text: &str) -> Vec<(u32, u32)> {
        places(Lint::Exit, text)
    }

    #[test]
    fn a_call_outside_main_is_found() {
        assert_eq!(exit("fn f() {\n    std::process::exit(1)\n}\n"), [(2, 5)]);
        assert_eq!(exit("use std::process;\nfn f() { process::exit(1) }\n"), [(2, 10)]);
        assert_eq!(exit("use std::process::exit;\nfn f() { exit(1) }\n"), [(2, 10)]);
        assert_eq!(exit("use std::process::exit as quit;\nfn f() { quit(1) }\n"), [(2, 10)]);
        assert_eq!(exit("fn f() { ::std::process::exit(1) }\n"), [(1, 10)]);
    }

    #[test]
    fn main_and_what_is_not_a_function_are_silent() {
        assert_eq!(exit("fn main() { std::process::exit(1) }\n").len(), 0);
        assert_eq!(exit("fn main() { let c = || std::process::exit(1); c() }\n").len(), 0);
        assert_eq!(exit("const C: () = { let _ = || std::process::exit(1); };\n").len(), 0);
        assert_eq!(exit("struct S;\nimpl S { fn f(&self) { std::process::exit(1) } }\n").len(), 0);
        assert_eq!(exit("trait T { fn f() { std::process::exit(1) } }\n").len(), 0);
        assert_eq!(exit("mod m { fn main() { std::process::exit(1) } }\n").len(), 0);
    }

    #[test]
    fn a_function_inside_main_is_not_main() {
        assert_eq!(exit("fn main() { fn inner() { std::process::exit(1) } }\n"), [(1, 26)]);
        assert_eq!(exit("struct S;\nfn main() { impl S { fn f() { std::process::exit(1) } } }\n").len(), 0);
    }

    #[test]
    fn closures_and_blocks_belong_to_their_function() {
        assert_eq!(exit("fn f() { let c = || std::process::exit(1); c() }\n").len(), 1);
        assert_eq!(exit("fn f() { unsafe { std::process::exit(1) } }\n").len(), 1);
        assert_eq!(exit("async fn f() { let _ = async { std::process::exit(1) }; }\n").len(), 1);
        assert_eq!(exit("fn f() { (std::process::exit)(1) }\n"), [(1, 10)]);
    }

    #[test]
    fn another_exit_is_not_std_s() {
        assert_eq!(exit("fn exit(_: i32) {}\nfn f() { exit(1) }\n").len(), 0);
        assert_eq!(exit("mod process { pub fn exit(_: i32) {} }\nfn f() { process::exit(1) }\n").len(), 0);
        assert_eq!(exit("use other::exit;\nfn f() { exit(1) }\n").len(), 0);
        assert_eq!(exit("use other::*;\nfn f() { exit(1) }\n").len(), 0);
        assert_eq!(exit("fn f(exit: fn(i32)) { exit(1) }\n").len(), 0);
        assert_eq!(exit("fn f() { let exit = |_| (); exit(1) }\n").len(), 0);
        assert_eq!(exit("fn f() { std::process::exit() }\n").len(), 0);
        assert_eq!(exit("fn f() { let _ = std::process::exit; }\n").len(), 0);
    }

    #[test]
    fn a_glob_of_process_is_std_s() {
        assert_eq!(exit("use std::process::*;\nfn f() { exit(1) }\n"), [(2, 10)]);
    }

    #[test]
    fn a_level_on_an_item_applies() {
        assert_eq!(exit("#[allow(clippy::exit)]\nfn f() { std::process::exit(1) }\n").len(), 0);
    }
}
