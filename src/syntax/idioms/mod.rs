//! Lints of clippy's late passes that this reads off what is written: a literal, a path into std that the file's `use`s
//! name, a macro of std's and its format string. Each family is in its own file, ported from the file of the same lint in
//! clippy's source (1.100.1).

mod approx_constant;
mod casts_and_ranges;
mod comparisons;
mod concat;
pub(super) mod format_string;
pub(super) mod print;
pub(in crate::syntax) mod resolve;
mod std_calls;

#[cfg(feature = "types")]
pub(crate) use approx_constant::known as known_constants;
#[cfg(feature = "types")]
pub(crate) use casts_and_ranges::{PARENS, int_value, is_parenthesized_bound, is_zero_cast, may_lose_parens, parenthesized, zero_to};
pub(crate) use comparisons::is_null_call;
#[cfg(feature = "types")]
pub(crate) use comparisons::{CMP_NULL, ENDS_WITH, MODULO_MINUS_ONE, MODULO_ONE, STARTS_WITH};
#[cfg(feature = "types")]
pub(crate) use concat::{CONCAT, is_useless_as};
#[cfg(feature = "types")]
pub(crate) use std_calls::{C_STR_LITERALS, FROM_BYTES, FROM_PTR, MANUALLY, is_nul_terminated};

use super::arguments::{self, OwnMacros};
use super::{Place, Sink, bare};
use crate::source::own_attrs;
use crate::work::metered;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};
use std::borrow::Cow;

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::LITERAL
            | SyntaxKind::CAST_EXPR
            | SyntaxKind::RANGE_EXPR
            | SyntaxKind::BIN_EXPR
            | SyntaxKind::CALL_EXPR
            | SyntaxKind::METHOD_CALL_EXPR
    )
}

/// Run every lint of this module on `node` itself. `outside` is the macro call whose arguments `node` is in.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    match node.kind() {
        SyntaxKind::LITERAL => metered("approx_constant", || approx_constant::check(node, config, outside, sink)),
        SyntaxKind::CAST_EXPR | SyntaxKind::RANGE_EXPR => {
            metered("casts_and_ranges", || casts_and_ranges::check(node, config, outside, sink));
        }
        SyntaxKind::BIN_EXPR => metered("comparisons", || comparisons::check(node, config, outside, sink)),
        SyntaxKind::CALL_EXPR => metered("std_calls", || std_calls::check(node, config, outside, sink)),
        SyntaxKind::METHOD_CALL_EXPR => {
            metered("explicit_write", || print::explicit_write_method(node, outside, sink));
            metered("std_calls", || std_calls::check_method(node, config, outside, sink));
        }
        _ => {}
    }
}

/// Can the token `token`, in a macro's arguments, be part of what a lint of this module finds? It may say yes for nothing:
/// most arguments have nothing and aren't parsed.
pub(super) fn may_matter(token: &SyntaxToken) -> bool {
    use SyntaxKind as K;
    let text = token.text();
    if super::numbers::may_matter(token) || super::branches::may_matter(token) {
        return true;
    }
    match token.kind() {
        K::INT_NUMBER | K::FLOAT_NUMBER => {
            approx_constant::is_known(text) || casts_and_ranges::is_zero_cast(token) || casts_and_ranges::is_parenthesized_bound(token)
        }
        K::CHAR | K::BYTE => casts_and_ranges::is_parenthesized_bound(token),
        // The names of what a lint looks for: a method, a function, a type, a macro.
        K::IDENT => {
            matches!(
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
            ) || super::options::may_matter(text)
        }
        _ => comparisons::may_matter(token),
    }
}

/// The next token after `token` that is no trivia and none of `skipped`, and the kinds of those it passed.
fn next_but(token: &SyntaxToken, skipped: &[SyntaxKind]) -> Option<SyntaxKind> {
    std::iter::successors(token.next_token(), SyntaxToken::next_token).map(|t| t.kind()).find(|k| !k.is_trivia() && !skipped.contains(k))
}

/// `expr` without the parentheses around it.
pub(crate) fn peel_parens(mut expr: ast::Expr) -> Option<ast::Expr> {
    while let ast::Expr::ParenExpr(p) = expr {
        expr = p.expr()?;
    }
    Some(expr)
}

/// Is `node` in a place where a constant is computed: a constant, a `const fn`, a `const` block, an array's length?
pub(super) fn in_const(node: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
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
pub(in crate::syntax) fn around(node: &SyntaxNode, outside: Option<&Place<'_>>) -> Vec<SyntaxNode> {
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
pub(in crate::syntax) fn msrv_allows(node: &SyntaxNode, outside: Option<&Place<'_>>, config: &Config, since: u32) -> bool {
    let attribute = around(node, outside).iter().flat_map(|n| own_attrs(n).collect::<Vec<_>>()).find_map(|a| {
        let version = a.strip_prefix("clippy::msrv=\"")?.strip_suffix('"')?;
        Some(crate::config::parse_version(version))
    });
    attribute.unwrap_or_else(|| config.msrv()).is_none_or(|msrv| msrv >= (1, u64::from(since), 0))
}

/// [`msrv_allows`] for a `node` of a file, not of a macro's arguments.
#[cfg(feature = "types")]
pub(crate) fn msrv_has(node: &SyntaxNode, config: &Config, since: u32) -> bool {
    since == 0 || msrv_allows(node, None, config, since)
}

/// Run the lints of this module that need only the name of a macro, on its call `call`: the one with `name` in the
/// arguments of `outside`, if it is.
pub(super) fn macro_call(
    call: &SyntaxNode,
    name: &SyntaxToken,
    own: &OwnMacros<'_>,
    sink: &mut dyn FnMut(Lint, TextSize, Cow<'static, str>),
) {
    if bare(name.text()) == "concat"
        && ast::MacroCall::cast(call.clone()).is_some_and(|c| arguments::is_std(&c, own))
        && concat::is_useless(call)
    {
        sink(Lint::UselessConcat, call.text_range().start(), concat::CONCAT.into());
    }
}

/// What `lint`, one of this module's, gets wrong: the doc's fidelity table.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::ApproxConstant => {
            "a literal that a macro writes or that is in the arguments of a macro that isn't std's, which `--types` finds; a \
             `#[clippy::msrv]` on a `mod` of another file isn't applied in that file"
        }
        Lint::ZeroPtr => {
            "code that a macro writes, such as the body of a `macro_rules!` that clippy reports where it is written, and in the arguments \
             of a macro that isn't std's, which `--types` finds"
        }
        Lint::NeedlessParensOnRangeLiterals => {
            "code that a macro writes, such as the body of a `macro_rules!`, and in the arguments of a macro that isn't std's, which \
             `--types` finds, but not a bound that is all a macro's call (`five!()..9`)"
        }
        Lint::CharsLastCmp | Lint::CharsNextCmp => {
            "`s.chars().next() == Some(c)` (and `last()` and `next_back()`) for any receiver but a string literal, which clippy takes for \
             a `str` by its type; a chain on a call of a macro that gives its argument back (`same!(s).chars()`); code in the arguments of a \
             macro that isn't std's. With `--types` it is as clippy has it"
        }
        Lint::CmpNull => {
            "a name of a macro's `use` or of a glob of another crate; a `ptr::null` that a `use` renames, in the arguments of a macro; \
             code that a macro writes or in the arguments of a macro that isn't std's, which `--types` finds"
        }
        Lint::DefaultInsteadOfIterEmpty => {
            "`Empty` from a macro's `use` or from a glob of another crate; code that a macro writes or in the arguments of a macro that \
             isn't std's, which `--types` finds"
        }
        Lint::ExplicitWrite => {
            "`stdout` or `stderr` from a macro's `use` or from a glob of another crate; a `format_args!` inside another expression \
             before `write_fmt`; a block that names the result (`{ let r = writeln!(stderr(), \"a\"); r }.unwrap()`), with `--types` too; \
             code that a macro writes or in the arguments of a macro that isn't std's, which `--types` finds"
        }
        Lint::ManualCStrLiterals => {
            "an `edition` that a `[lib]` or a `[[bin]]` sets of its own isn't read; a `#[clippy::msrv]` on a `mod` of another file isn't applied in \
             that file; `CStr` from a macro's `use` or from a glob of another \
             crate; code in the arguments of a macro that isn't std's, which `--types` finds"
        }
        Lint::ModuloOne => {
            "a divisor that is an unsigned 1 or a -1 and isn't a literal (`2 - 1`, `!0`, a named constant), which clippy evaluates with \
             its type; code that a macro writes, such as the body of a `macro_rules!`, and in the arguments of a macro that isn't std's. \
             `--types` finds them"
        }
        Lint::UselessConcat => {
            "a `concat!` in a `macro_rules!` body, and in the arguments of a macro that isn't std's, which `--types` finds"
        }
        Lint::PrintLiteral
        | Lint::PrintWithNewline
        | Lint::PrintlnEmptyString
        | Lint::WriteLiteral
        | Lint::WriteWithNewline
        | Lint::WritelnEmptyString => {
            "a call in the arguments of a macro that isn't std's, which `--types` finds; a format string that another macro \
             writes (`concat!`) is left alone, as clippy does"
        }
        _ => "",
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
