//! Lints of clippy's late passes that this reads off what is written: a literal, a path into std that the file's `use`s
//! name, a macro of std's and its format string. Each family is in its own file, ported from the file of the same lint in
//! clippy's source (1.100.1).

mod approx_constant;
mod casts_and_ranges;
mod comparisons;
mod concat;
mod format_string;
pub(in crate::syntax) mod print;
mod resolve;
mod std_calls;

use crate::source::own_attrs;
use crate::syntax::arguments::{self, OwnMacros};
use crate::syntax::{Place, Sink, bare};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};
use std::borrow::Cow;

/// Run every lint of this module on `node` itself. `outside` is the macro call whose arguments `node` is in.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if node.kind() == SyntaxKind::LITERAL {
        approx_constant::check(node, config, outside, sink);
    }
    casts_and_ranges::check(node, config, outside, sink);
    match node.kind() {
        SyntaxKind::BIN_EXPR => comparisons::check(node, config, outside, sink),
        SyntaxKind::CALL_EXPR => std_calls::check(node, config, outside, sink),
        SyntaxKind::METHOD_CALL_EXPR => {
            print::explicit_write_method(node, outside, sink);
            std_calls::check_method(node, config, outside, sink);
        }
        _ => {}
    }
}

/// Can the token `token`, in a macro's arguments, be part of what a lint of this module finds? It may say yes for nothing:
/// most arguments have nothing and aren't parsed.
pub(super) fn may_matter(token: &SyntaxToken) -> bool {
    use SyntaxKind as K;
    let text = token.text();
    match token.kind() {
        K::INT_NUMBER | K::FLOAT_NUMBER => {
            approx_constant::is_known(text) || casts_and_ranges::is_zero_cast(token) || casts_and_ranges::is_parenthesized_bound(token)
        }
        K::CHAR | K::BYTE => casts_and_ranges::is_parenthesized_bound(token),
        // The names of what a lint looks for: a method, a function, a type, a macro.
        K::IDENT => matches!(
            text,
            "chars"
                | "null"
                | "null_mut"
                | "Empty"
                | "concat"
                | "stdout"
                | "stderr"
                | "CStr"
                | "as_ptr"
                | "print"
                | "println"
                | "eprint"
                | "eprintln"
                | "write"
                | "writeln"
        ),
        _ => comparisons::may_matter(token),
    }
}

/// The next token after `token` that is no trivia and none of `skipped`, and the kinds of those it passed.
fn next_but(token: &SyntaxToken, skipped: &[SyntaxKind]) -> Option<SyntaxKind> {
    std::iter::successors(token.next_token(), SyntaxToken::next_token).map(|t| t.kind()).find(|k| !k.is_trivia() && !skipped.contains(k))
}

/// `expr` without the parentheses around it.
fn peel_parens(mut expr: ast::Expr) -> Option<ast::Expr> {
    while let ast::Expr::ParenExpr(p) = expr {
        expr = p.expr()?;
    }
    Some(expr)
}

/// Is `node` in a place where a constant is computed: a constant, a `const fn`, a `const` block, an array's length?
fn in_const(node: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    use SyntaxKind as K;
    for n in around(node, outside) {
        match n.kind() {
            K::FN => return ast::Fn::cast(n).is_some_and(|f| f.const_token().is_some()),
            K::CLOSURE_EXPR => return false,
            K::CONST | K::STATIC | K::CONST_ARG | K::VARIANT => return true,
            K::BLOCK_EXPR if ast::BlockExpr::cast(n.clone()).is_some_and(|b| b.const_token().is_some()) => return true,
            _ => {}
        }
        let after_semicolon = std::iter::successors(n.prev_sibling_or_token(), SyntaxElement::prev_sibling_or_token)
            .find(|e| !e.kind().is_trivia())
            .is_some_and(|before| before.kind() == K::SEMICOLON);
        if after_semicolon && n.parent().is_some_and(|p| p.kind() == K::ARRAY_EXPR) {
            return true;
        }
    }
    false
}

/// `node` and what is around it, innermost first. A macro's arguments are parsed apart: the nodes around its call go on
/// from the last of those in the arguments.
fn around(node: &SyntaxNode, outside: Option<&Place<'_>>) -> Vec<SyntaxNode> {
    let mut out: Vec<SyntaxNode> = node.ancestors().collect();
    let mut place = outside;
    while let Some(p) = place {
        // Not the `fn f() {..}` that the arguments were put in, and its file.
        out.truncate(out.len().saturating_sub(2));
        out.extend(p.call.ancestors());
        place = p.outside;
    }
    out
}

/// Does the crate's `msrv` allow what Rust 1.`since` added? The innermost `#[clippy::msrv = ".."]` decides, then the
/// crate's.
fn msrv_allows(node: &SyntaxNode, outside: Option<&Place<'_>>, config: &Config, since: u32) -> bool {
    let attribute = around(node, outside).iter().flat_map(|n| own_attrs(n).collect::<Vec<_>>()).find_map(|a| {
        let version = a.strip_prefix("clippy::msrv=\"")?.strip_suffix('"')?;
        Some(crate::config::minor_of(version))
    });
    attribute.unwrap_or(config.msrv).is_none_or(|msrv| msrv >= since)
}

/// Run the lints of this module that need only the name of a macro, on its call `call`: the one with `name` in the
/// arguments of `outside`, if it is.
pub(in crate::syntax) fn macro_call(
    call: &SyntaxNode,
    name: &SyntaxToken,
    own: &OwnMacros<'_>,
    sink: &mut dyn FnMut(Lint, TextSize, Cow<'static, str>),
) {
    if bare(name.text()) == "concat"
        && ast::MacroCall::cast(call.clone()).is_some_and(|c| arguments::is_std(&c, own))
        && concat::is_useless(call)
    {
        sink(Lint::UselessConcat, call.text_range().start(), "unneeded use of `concat!` macro".into());
    }
}

#[cfg(test)]
mod tests {
    use crate::syntax::tests::{found, places};
    use crate::work::steps;
    use crate::{Config, Level, Lint, lint_source};

    #[test]
    fn no_cut_of_a_file_makes_it_panic() {
        let src = "use std::io::{self, Write};\nuse std::ptr as p;\n#![no_std]\nfn f<T>(s: &str) {\n    writeln!(io::stdout(), \"{} {a} {:.*} {:1$}\", \"x\", 1, a = 'c').unwrap();\n    print!(r#\"{}\\n\"#, \"a\\\"\"); println!(\"\"); write!(io::stderr(), concat!(\"a\")).unwrap();\n    let _ = (0 as *const u8, (0)..(1), 3.14159, x % -1, x % 1u8, p::null() == q, s.chars().next().unwrap() == 'a');\n    let _ = b\"a\\0\".as_ptr().cast::<u8>(); let _ = std::ffi::CStr::from_bytes_with_nul(b\"a\\0\").unwrap();\n    let _ = std::iter::Empty::<u8>::default(); let _ = concat!(\"a\"); vec![println!(\"{}\", \"a\")];\n}\n";
        let mut config = Config::default();
        for &lint in Lint::ALL {
            config.set(lint, Level::Warn);
        }
        assert!(lint_source(src, &config).len() > 15);
        for (end, _) in src.char_indices() {
            let _ = lint_source(&src[..end], &config);
            let _ = lint_source(&src[end..], &config);
        }
    }

    #[test]
    fn no_macro_makes_it_panic() {
        let mut config = Config::default();
        for &lint in Lint::ALL {
            config.set(lint, Level::Warn);
        }
        let tokens = [
            "\"\"",
            "\"{}\"",
            "\"{:.*}\"",
            "\"{99999}\"",
            "\"{a}\"",
            "a = \"x\"",
            "b\"x\"",
            "'c'",
            "true",
            "1",
            "()",
            "(",
            ")",
            ",",
            "..",
            "%",
            "-1",
        ];
        for name in ["print", "println", "write", "writeln", "eprint", "eprintln"] {
            for a in tokens {
                for b in tokens {
                    let _ =
                        lint_source(&format!("fn f() {{ {name}!({a}, {b}, {a}); {name}!({a} {b}); vec![{name}!({a}, {b})]; }}"), &config);
                }
            }
        }
    }

    #[test]
    fn a_name_is_what_the_file_s_use_makes_of_it() {
        let null = |text: &str| places(Lint::CmpNull, &format!("{text}\nfn f(p: *const u8) -> bool {{ p == null() }}\n")).len();
        assert_eq!(null("use std::ptr::null;"), 1);
        assert_eq!(null("use core::ptr::null;"), 1);
        assert_eq!(null("use std::ptr::*;"), 1);
        assert_eq!(null("use std::ptr::null_mut as null;"), 1);
        assert_eq!(null("use std::ptr::null; use other::null;"), 0);
        assert_eq!(null("use other::null;"), 0);
        assert_eq!(null("use other::*;"), 0);
        assert_eq!(null("use std::ptr::*; use other::*;"), 0);
        assert_eq!(null("fn null() -> *const u8 { loop {} }"), 0);
        assert_eq!(null("use std::ptr::*; fn null() -> *const u8 { loop {} }"), 0);
        assert_eq!(null(""), 0);
        assert_eq!(places(Lint::CmpNull, "use std::ptr::null;\nfn f(p: *const u8) -> bool { let null = || p; p == null() }\n").len(), 0);
        assert_eq!(places(Lint::CmpNull, "mod m { pub fn f(p: *const u8) -> bool { p == null() } }\nuse std::ptr::null;\n").len(), 0);
        assert_eq!(places(Lint::CmpNull, "mod m { use std::ptr::null; pub fn f(p: *const u8) -> bool { p == null() } }\n").len(), 1);
        assert_eq!(places(Lint::CmpNull, "fn f(p: *const u8) -> bool { use std::ptr::null; p == null() }\n").len(), 1);
        assert_eq!(places(Lint::CmpNull, "use std::ptr::null;\nfn f(p: *const u8) -> bool { assert!(p == null()); true }\n").len(), 1);
        assert_eq!(places(Lint::CmpNull, "use std::ptr::null;\nfn f(p: *const u8) { let null = 1; assert!(p == null()); }\n").len(), 0);
    }

    #[test]
    fn a_found_place_and_message_is_clippy_s() {
        let lines = |lint, text| found(lint, text).into_iter().map(|(l, c, m)| format!("{l}:{c} {m}")).collect::<Vec<_>>();
        assert_eq!(
            lines(
                Lint::PrintLiteral,
                "fn f(y: u8) {\n    println!(\"{} {}\",\n        y, \"a\");\n    println!(\"{}{}\", \"a\", \"b\");\n}"
            ),
            ["3:12 literal with an empty format string", "4:22 literal with an empty format string"]
        );
        assert_eq!(
            lines(Lint::WriteWithNewline, "fn f(o: &mut String) { write!(o, \"a\\n\").unwrap(); }"),
            ["1:24 using `write!()` with a format string that ends in a single newline"]
        );
        assert_eq!(lines(Lint::PrintlnEmptyString, "fn f() { eprintln!(\"\"); }"), ["1:10 empty string literal in `eprintln!`"]);
        assert_eq!(
            lines(Lint::ExplicitWrite, "use std::io::Write; fn f() { writeln!(std::io::stderr(), \"a\").unwrap(); }"),
            ["1:30 use of `writeln!(stderr(), ...).unwrap()`"]
        );
        assert_eq!(lines(Lint::UselessConcat, "fn f() { concat!(\"a\"); }"), ["1:10 unneeded use of `concat!` macro"]);
        assert_eq!(lines(Lint::ModuloOne, "fn f(x: u8) { (x % 1); }"), ["1:15 any number modulo 1 will be 0"]);
    }

    #[test]
    fn a_macro_of_the_file_s_own_is_left_alone() {
        for text in [
            "macro_rules! println { ($($t:tt)*) => {}; }\nfn f() { println!(\"\"); println!(\"{}\", \"a\"); }",
            "macro_rules! concat { ($($t:tt)*) => {}; }\nfn f() { concat!(\"a\"); }",
            "use mine::println;\nfn f() { println!(\"\"); }",
        ] {
            for lint in [Lint::PrintlnEmptyString, Lint::PrintLiteral, Lint::UselessConcat] {
                assert_eq!(places(lint, text), [], "{text}");
            }
        }
    }

    /// Each input has one thing `n` times. With four times as many, the steps grow by about four: by sixteen if each
    /// looks at all the others.
    #[test]
    fn the_steps_grow_with_the_size() {
        type Input = fn(usize) -> String;
        let inputs: [(&str, Input); 6] = [
            ("calls of an imported name in one function", |n| {
                format!("use std::ptr::null;\nfn f(p: *const u8) {{ {} }}\n", "assert!(p == null()); ".repeat(n))
            }),
            ("scopes that look for a name", |n| {
                format!("use std::ptr::null;\n{}", "fn f(p: *const u8) -> bool { p == null() }\n".repeat(n))
            }),
            ("items beside a name", |n| {
                format!("{}fn f(p: *const u8) -> bool {{ p == std::ptr::null() }}\n", "struct S;\nuse std::fmt::Debug as D;\n".repeat(n))
            }),
            ("named arguments", |n| format!("fn f() {{ println!(\"{}\"{}); }}\n", "{a}".repeat(n), ", a = \"x\"".repeat(n))),
            ("placeholders of one macro", |n| format!("fn f(y: u8) {{ println!(\"{}\"{}); }}\n", "{} ".repeat(n), ", \"a\"".repeat(n))),
            ("macros in macros", |n| format!("fn f() {{ {} }}\n", "assert!(vec![println!(\"{}\", \"a\")].len() == 1); ".repeat(n))),
        ];
        for (name, input) in inputs {
            let [small, large] = [100, 400].map(|n| {
                let text = input(n);
                steps(|| drop(lint_source(&text, &Config::default())))
            });
            assert!(small > 0, "{name}: nothing is counted");
            assert!(large < small * 6, "{name}: {small} steps, then {large}");
        }
    }
}
