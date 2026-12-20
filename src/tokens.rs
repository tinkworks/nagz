//! What a macro call's arguments show.
//!
//! The parser keeps a macro's arguments as tokens, and clippy sees them expanded: `assert_eq!(x.unwrap(), 1)` is an
//! `unwrap` at the place it is written. So the tokens are scanned for the lints a few tokens can answer.

use crate::Lint;
use crate::modtree::attr_text;
use crate::source::head_start;
use ra_ap_syntax::ast::{self, HasArgList, HasAttrs};
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxElement, SyntaxKind, SyntaxNode, TextSize};

/// What `unwrap_used` says of a call of `method`, for the methods it covers.
pub(crate) fn unwrap_message(method: &str) -> Option<&'static str> {
    match method {
        "unwrap" => Some("used `unwrap()` on an `Option` or a `Result` value"),
        "unwrap_err" => Some("used `unwrap_err()` on a `Result` value"),
        _ => None,
    }
}

pub(crate) const DBG: &str = "the `dbg!` macro is intended as a debugging tool";
pub(crate) const TODO: &str = "`todo` should not be present in production code";
pub(crate) const BYTE_CHARS: &str = "can be more succinctly written as a byte str";

/// `Option::unwrap(x)` and `Result::unwrap_err(x)`: the method called by its path.
pub(crate) fn unwrap_by_path(call: &ast::CallExpr) -> Option<&'static str> {
    let Some(ast::Expr::PathExpr(function)) = call.expr() else { return None };
    let path = function.path()?;
    let of = path.qualifier()?.segment()?.name_ref()?;
    let has_receiver = call.arg_list().is_some_and(|a| a.args().next().is_some());
    if !has_receiver || !matches!(of.text(), "Option" | "Result") {
        return None;
    }
    unwrap_message(path.segment()?.name_ref()?.text())
}

/// Macros whose tokens never become the code they look like: they turn into text, or into tokens for another macro.
fn keeps_tokens(name: &str) -> bool {
    matches!(name, "quote" | "quote_spanned" | "parse_quote" | "parse_quote_spanned" | "stringify" | "macro_rules")
}

/// Macros with a pattern among their arguments, where `&[b'a']` is no expression.
fn takes_a_pattern(name: &str) -> bool {
    matches!(name, "matches" | "assert_matches" | "debug_assert_matches")
}

/// Macros that take a reference to each argument (std's comparing and formatting ones, and the usual loggers), where
/// clippy leaves an array that is a whole argument alone: the reference is the macro's.
const BORROWS_ARGUMENTS: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "bail",
    "debug",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "eprint",
    "eprintln",
    "error",
    "format",
    "format_args",
    "info",
    "panic",
    "print",
    "println",
    "todo",
    "trace",
    "unimplemented",
    "unreachable",
    "warn",
    "write",
    "writeln",
];

/// The findings in the arguments of `call`, each with where clippy points.
pub(crate) fn macro_arguments(call: &ast::MacroCall) -> Vec<(Lint, TextSize, &'static str)> {
    let mut out = Vec::new();
    let name = call.path().and_then(|p| p.segment()).and_then(|s| s.name_ref()).map_or_default(|n| n.text().to_string());
    if let Some(tree) = call.token_tree()
        && !keeps_tokens(&name)
    {
        scan(tree.syntax(), !takes_a_pattern(&name), BORROWS_ARGUMENTS.contains(&name.as_str()), &mut out);
    }
    out
}

/// The tokens and groups directly in `tree`, without spaces, comments and the group's own delimiters.
fn elements(tree: &SyntaxNode) -> Vec<SyntaxElement> {
    let all: Vec<SyntaxElement> =
        tree.children_with_tokens().filter(|e| !matches!(e.kind(), SyntaxKind::WHITESPACE | SyntaxKind::COMMENT)).collect();
    all.get(1..all.len().saturating_sub(1)).unwrap_or_default().to_vec()
}

fn text(e: &SyntaxElement) -> String {
    match e {
        NodeOrToken::Node(_) => String::new(),
        NodeOrToken::Token(t) => t.text().to_string(),
    }
}

/// Is `e` a group opened by `open`?
fn is_group(e: &SyntaxElement, open: SyntaxKind) -> bool {
    e.as_node().is_some_and(|n| n.first_token().is_some_and(|t| t.kind() == open))
}

fn is_colon(e: &SyntaxElement) -> bool {
    matches!(e.kind(), SyntaxKind::COLON | SyntaxKind::COLON2)
}

/// Scan `tree`. `byte_chars` says an array here can be an expression; `borrowed` says the macro takes a reference to each
/// argument in it.
fn scan(tree: &SyntaxNode, byte_chars: bool, borrowed: bool, out: &mut Vec<(Lint, TextSize, &'static str)>) {
    let items = elements(tree);
    for (i, item) in items.iter().enumerate() {
        let before = i.checked_sub(1).and_then(|p| items.get(p));
        let after = items.get(i + 1);
        if let Some(group) = item.as_node() {
            if byte_chars && is_group(item, SyntaxKind::L_BRACK) && all_byte_chars(group) {
                let next_is_arm = after.is_some_and(|a| matches!(text(a).as_str(), "=" | "=>" | "|"));
                let whole_argument =
                    borrowed && before.is_none_or(|b| b.kind() == SyntaxKind::COMMA) && after.is_none_or(|a| a.kind() == SyntaxKind::COMMA);
                if let Some(at) = array_start(&items, i).filter(|_| !next_is_arm && !whole_argument) {
                    out.push((Lint::ByteCharSlices, at, BYTE_CHARS));
                }
            }
            // `quote!{..}` or `matches!(..)` inside another macro's arguments.
            let called = before.filter(|b| text(b) == "!").and_then(|_| i.checked_sub(2)).and_then(|n| items.get(n)).map(text);
            let called = called.unwrap_or_default();
            if !keeps_tokens(&called) {
                scan(group, byte_chars && !takes_a_pattern(&called), BORROWS_ARGUMENTS.contains(&called.as_str()), out);
            }
            continue;
        }
        let word = text(item);
        let called = after.is_some_and(|a| text(a) == "!") && items.get(i + 2).is_some_and(|g| g.as_node().is_some());
        if called && (word == "dbg" || word == "todo") {
            if let Some(at) = std_macro_start(&items, i) {
                let (lint, message) = if word == "dbg" { (Lint::DbgMacro, DBG) } else { (Lint::Todo, TODO) };
                out.push((lint, at, message));
            }
        } else if let Some(message) = unwrap_message(&word)
            && before.is_some_and(|b| b.kind() == SyntaxKind::DOT)
            && after.is_some_and(|a| is_group(a, SyntaxKind::L_PAREN) && a.as_node().is_some_and(|n| elements(n).is_empty()))
        {
            out.push((Lint::UnwrapUsed, receiver_start(&items, i - 1).unwrap_or_else(|| item.text_range().start()), message));
        }
    }
}

/// Where the macro call whose name is `items[i]` starts, when it can be std's: `dbg!` or `std::dbg!`.
fn std_macro_start(items: &[SyntaxElement], i: usize) -> Option<TextSize> {
    let mut at = i;
    while at > 0 && is_colon(&items[at - 1]) {
        at -= 1;
    }
    if at == i {
        return Some(items[i].text_range().start());
    }
    let root = items.get(at.checked_sub(1)?)?;
    matches!(text(root).as_str(), "std" | "core").then(|| root.text_range().start())
}

/// Where the expression starts that the `.` at `items[dot]` ends: back over calls, indexes, fields, `?` and paths.
fn receiver_start(items: &[SyntaxElement], dot: usize) -> Option<TextSize> {
    let mut at = dot;
    let mut start = None;
    while let Some(mut i) = at.checked_sub(1) {
        // `::<u8>` back to its `<`.
        if items[i].kind() == SyntaxKind::R_ANGLE {
            i = generics_start(items, i)?;
        }
        let item = &items[i];
        start = Some(item.text_range().start());
        at = i;
        let Some(joined) = i.checked_sub(1).map(|p| &items[p]) else { break };
        let goes_on = match item.kind() {
            SyntaxKind::QUESTION | SyntaxKind::DOT | SyntaxKind::COLON | SyntaxKind::COLON2 | SyntaxKind::BANG | SyntaxKind::L_ANGLE => {
                true
            }
            // `(..)`, `[..]` or `{..}` after a name, a group, generics or a `?` is a call, an index or a macro's arguments.
            SyntaxKind::TOKEN_TREE => match joined.kind() {
                SyntaxKind::TOKEN_TREE | SyntaxKind::QUESTION | SyntaxKind::IDENT | SyntaxKind::SELF_KW => true,
                SyntaxKind::R_ANGLE => generics_start(items, i - 1).is_some(),
                SyntaxKind::BANG => i.checked_sub(2).is_some_and(|n| items[n].kind() == SyntaxKind::IDENT),
                _ => false,
            },
            _ => joined.kind() == SyntaxKind::DOT || is_colon(joined),
        };
        if !goes_on {
            break;
        }
    }
    start
}

/// The `<` of the `::<..>` that the `>` at `items[end]` closes.
fn generics_start(items: &[SyntaxElement], end: usize) -> Option<usize> {
    let mut depth = 0usize;
    for i in (1..=end).rev() {
        match items[i].kind() {
            SyntaxKind::R_ANGLE if items[i - 1].kind() != SyntaxKind::MINUS => depth += 1,
            SyntaxKind::L_ANGLE => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return is_colon(&items[i - 1]).then_some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Where the lint on the array `items[i]` points: the `&` before it, or the array. None for an index, an attribute or
/// a nested macro's arguments.
fn array_start(items: &[SyntaxElement], i: usize) -> Option<TextSize> {
    let array = items[i].text_range().start();
    let Some(before) = i.checked_sub(1).map(|p| &items[p]) else { return Some(array) };
    match before.kind() {
        // A reference: no operator `&` takes an array.
        SyntaxKind::AMP => Some(before.text_range().start()),
        SyntaxKind::COMMA | SyntaxKind::EQ | SyntaxKind::R_ANGLE | SyntaxKind::MUT_KW | SyntaxKind::RETURN_KW => Some(array),
        _ => None,
    }
}

/// A `[..]` group of byte literals only, with no comment in it.
fn all_byte_chars(group: &SyntaxNode) -> bool {
    let items = elements(group);
    !items.is_empty()
        && items.iter().enumerate().all(|(i, e)| e.kind() == if i % 2 == 0 { SyntaxKind::BYTE } else { SyntaxKind::COMMA })
        && !has_comment(group)
}

fn has_comment(node: &SyntaxNode) -> bool {
    node.descendants_with_tokens().any(|e| e.kind() == SyntaxKind::COMMENT)
}

/// The array of `byte_char_slices`: not empty, byte literals only, and neither a comment nor a `#[cfg]` inside.
/// One behind a shared reference is reported at the `&`, so `expr` is the reference or a bare array.
pub(crate) fn is_byte_char_slice(expr: &ast::Expr) -> bool {
    let shared = |r: &ast::RefExpr| r.mut_token().is_none() && r.raw_token().is_none();
    let array = match expr {
        ast::Expr::RefExpr(r) if shared(r) => match r.expr() {
            Some(ast::Expr::ArrayExpr(a)) => a,
            _ => return false,
        },
        ast::Expr::ArrayExpr(a) if !a.syntax().parent().and_then(ast::RefExpr::cast).is_some_and(|r| shared(&r)) => a.clone(),
        _ => return false,
    };
    array.semicolon_token().is_none() && array.exprs().next().is_some() && array.exprs().all(is_byte) && !has_comment(array.syntax())
}

fn is_byte(expr: ast::Expr) -> bool {
    match expr {
        ast::Expr::ParenExpr(p) => p.expr().is_some_and(is_byte),
        ast::Expr::Literal(l) => l.token().kind() == SyntaxKind::BYTE && !l.attrs().any(|a| attr_text(&a).starts_with("cfg(")),
        _ => false,
    }
}

/// Where clippy points at the expression `node`: the parentheses around it are part of it.
pub(crate) fn expr_start(node: &SyntaxNode) -> TextSize {
    let outer = node.ancestors().skip(1).take_while(|n| n.kind() == SyntaxKind::PAREN_EXPR).last();
    head_start(outer.as_ref().unwrap_or(node))
}

#[cfg(test)]
mod tests {
    use crate::{Config, Level, Lint, lint_source};

    /// Line and column (from 1) of what `lint` finds in a function of the statements `body`, which starts on line 2.
    fn found(lint: Lint, body: &str) -> Vec<(u32, u32)> {
        let mut config = Config::default();
        config.set(lint, Level::Warn);
        let found = lint_source(&format!("fn f() {{\n{body}\n}}\n"), &config);
        found.iter().filter(|f| f.lint == lint).map(|f| (f.line, f.column)).collect()
    }

    // The places are clippy 0.1.100's (2026-12-19).
    #[test]
    fn a_method_call_is_reported_where_its_expression_starts() {
        for (body, want) in [
            ("let a = x\n.map(g)\n.unwrap();", (2, 9)),
            ("if !(\nx.unwrap()\n) {}", (2, 5)),
            ("id!(x\n.map(g)\n.unwrap());", (2, 5)),
            ("id!(&x.unwrap());", (2, 6)),
            ("id!(1 + v[0].unwrap());", (2, 9)),
            ("id!((1, x).1.unwrap());", (2, 5)),
            ("id!(Some::<u8>(1).unwrap());", (2, 5)),
            ("id!(a::B::<u8>::c(1)\n.iter().collect::<Vec<u8>>()\n.first().unwrap_err());", (2, 5)),
            ("id!(return x?.y(1)?.unwrap());", (2, 12)),
        ] {
            assert_eq!(found(Lint::UnwrapUsed, body), [want], "{body}");
        }
    }

    #[test]
    fn a_name_that_is_no_call_of_the_method_is_not_found() {
        for body in
            ["id!(x.unwrap_or(0), x.unwrap, unwrap(), x.unwrap(1));", "stringify!(x.unwrap());", "macro_rules! m { () => { x.unwrap() } }"]
        {
            assert_eq!(found(Lint::UnwrapUsed, body), [], "{body}");
        }
    }

    #[test]
    fn only_std_s_macros_are_found_in_arguments() {
        assert_eq!(found(Lint::DbgMacro, "id!(dbg!(1), std::dbg!(1), my::dbg!(1), dbg);"), [(2, 5), (2, 14)]);
        assert_eq!(found(Lint::Todo, "id!({ todo!(); 1 });"), [(2, 7)]);
    }

    #[test]
    fn an_index_or_an_attribute_or_a_pattern_is_no_byte_array() {
        for body in
            ["id!(t[b'a']);", "id!(g(1)[b'a']);", "id!(match s { [b'a'] | [b'b'] => 1 });", "matches!(s, &[b'a']);", "id!(vec![b'a']);"]
        {
            assert_eq!(found(Lint::ByteCharSlices, body), [], "{body}");
        }
    }

    #[test]
    fn no_cut_of_a_file_makes_it_panic() {
        let src = "impl<'a> S<'a> { fn f(&self, x: Vec<Box<dyn for<'b> Fn(&'b u8)>>) -> <T as U>::V { id!(a::<B<u8>>(1)?.c[0].unwrap(), &[b'a']); self.y.unwrap() } }\n";
        for (end, _) in src.char_indices() {
            let _ = lint_source(&src[..end], &Config::default());
            let _ = lint_source(&src[end..], &Config::default());
        }
    }
}
