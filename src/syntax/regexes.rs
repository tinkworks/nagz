//! `trivial_regex` of clippy's `nursery` group: a regular expression that a method of `str` would do for.
//!
//! Ported from clippy's `regex.rs` (rust-clippy at `rust-1.101.0`), a late pass over the calls of the crate `regex`, which reads the expression with
//! `regex-syntax`. That is without its tables of Unicode here: what it then refuses, such as `\d`, is a class, and no class of several letters is trivial.

use super::constructs::is_checked;
use super::idioms::peel_parens;
use super::idioms::resolve::{Mode, Ns, resolve};
use super::options::ty::Cx;
use super::scan::{Demand, file_number, has_ident};
use super::usages::late_start;
use super::{Place, Sink, bare};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, AstToken, HasArgList};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};
use regex_syntax::hir::{Hir, HirKind, Look};
use std::cell::Cell;

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::TrivialRegex];

const ON: Demand = Demand::of(LINTS);

/// What this gets wrong, for [`Lint::gap`].
pub(crate) const GAP: &str = "a type of the crate `regex` by an alias, by another name in the arguments of a macro, by a glob of that crate or by a path that starts with `self` or `super`, one in `<..>`, and a function of one in parentheses; an expression that a macro makes (`concat!`), or a constant of another file, one by a path, one with a small letter in its name or one that is set to another; \
     one that ignores the case of a letter outside of ASCII that has none";

/// The types of the crate `regex` that clippy looks at, in its root and in `bytes`.
const TYPES: [&str; 3] = ["Regex", "RegexBuilder", "RegexSet"];

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    kind == SyntaxKind::CALL_EXPR
}

/// Can the token have the lint find something in the arguments of a macro of std's? By the name of the type, as many more have a `new`.
pub(super) fn may_matter(kind: SyntaxKind, text: &str) -> bool {
    kind == SyntaxKind::IDENT && TYPES.contains(&bare(text))
}

/// Is the lint on?
pub(super) fn is_on() -> bool {
    ON.is_there()
}

/// Run the lint on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !ON.is_there()
        || !super::calls::ends_in(node, Some(SyntaxKind::PATH_EXPR), |name| bare(name) == "new")
        || !has_a_text(node)
        || !names_the_crate(node, outside)
    {
        return;
    }
    let Some(call) = ast::CallExpr::cast(node.clone()) else { return };
    let Some(ast::Expr::PathExpr(function)) = call.expr() else { return };
    let Some(path) = function.path().filter(|p| p.qualifier().is_some()) else { return };
    let Some(mut given) = call.arg_list().map(|l| l.args()) else { return };
    let (Some(given), None) = (given.next(), given.next()) else { return };
    let mode = Mode { prelude: false, crates: &["regex".to_string()] };
    let Some(names) = resolve(&path, Ns::Value, node, outside, &|_| false, &mode) else { return };
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let (name, is_bytes) = match names[..] {
        ["regex", name, "new"] => (name, false),
        ["regex", "bytes", name, "new"] => (name, true),
        _ => return,
    };
    if !TYPES.contains(&name) || !is_checked(node, config, outside) {
        return;
    }
    let cx = Cx::new(node, outside);
    let mut look = |e: &ast::Expr| {
        if text_of(e, &cx).is_some_and(|text| is_trivial(&text, !is_bytes)) {
            sink(Lint::TrivialRegex, e.syntax(), late_start(e.syntax()), "trivial regex".into());
        }
    };
    if name != "RegexSet" {
        look(&given);
    } else if let Some(ast::Expr::RefExpr(r)) = peel_parens(given)
        && r.mut_token().is_none()
        && let Some(ast::Expr::ArrayExpr(list)) = r.expr().and_then(peel_parens)
        && list.semicolon_token().is_none()
    {
        list.exprs().for_each(|e| look(&e));
    }
}

/// Has the file that `node` is in the name `regex`? Without it no path there leads to the crate, and most files haven't.
fn names_the_crate(node: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    thread_local! {
        static LAST: Cell<(u64, bool)> = const { Cell::new((0, false)) };
    }
    let file = file_number();
    let (last, known) = LAST.get();
    if file == last && file != 0 {
        return known;
    }
    let found = outside.map_or(node, Place::outermost).ancestors().last().is_some_and(|root| has_ident(&root, "regex"));
    LAST.set((file, found));
    found
}

/// Is there a text in `node`, or a name that is like that of a constant? Off the green tree: most calls of a `new` have neither.
fn has_a_text(node: &SyntaxNode) -> bool {
    super::any_token(node, |kind, text| match SyntaxKind::from(kind) {
        SyntaxKind::STRING => true,
        SyntaxKind::IDENT => !text.contains(char::is_lowercase),
        _ => false,
    })
}

/// The text that `e` is: a literal, or a constant of the file that is set to one.
fn text_of(e: &ast::Expr, cx: &Cx<'_>) -> Option<String> {
    let literal = |e: ast::Expr| match super::flow::peel_blocks(e)? {
        ast::Expr::Literal(l) => Some(ast::String::cast(l.token())?.value().ok()?.into_owned()),
        _ => None,
    };
    match peel_parens(e.clone())? {
        ast::Expr::PathExpr(p) => literal(cx.constant_value(&p)?),
        e => literal(e),
    }
}

/// Clippy's `is_trivial_regex`, of an expression that `regex` can read.
fn is_trivial(text: &str, utf8: bool) -> bool {
    let parse = |unicode| regex_syntax::ParserBuilder::new().unicode(unicode).utf8(utf8).build().parse(text).ok();
    // A `(?i)` needs a table of Unicode's, and ASCII does without.
    let Some(read) = parse(true).or_else(|| parse(false).filter(|_| text.is_ascii())) else { return false };
    match read.kind() {
        HirKind::Empty | HirKind::Look(_) | HirKind::Literal(_) => true,
        HirKind::Alternation(parts) => parts.iter().all(|part| matches!(part.kind(), HirKind::Empty)),
        HirKind::Concat(parts) => {
            let is = |part: Option<&Hir>, look| part.is_some_and(|part| matches!(part.kind(), HirKind::Look(l) if *l == look));
            let from = usize::from(is(parts.first(), Look::Start));
            let to = parts.len() - usize::from(is(parts.last(), Look::End));
            parts.get(from..to).is_some_and(|parts| parts.iter().all(|part| matches!(part.kind(), HirKind::Literal(_))))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::is_trivial;

    // The answers are clippy 1.101.0's (2027-01-02).
    #[test]
    fn what_a_method_of_str_would_do_for_is_trivial() {
        for text in
            ["", "^", "$", "^$", "a", "^a", "a$", "^a$", r"\Aa\z", r"a\.b", "[a]", "(?:a)", "a{1}", "(?i)1", "(?i)\\x31", "|", "é", r"\b"]
        {
            assert!(is_trivial(text, true), "{text}");
        }
        for text in
            ["a|", "a|b", ".", "a*", "(a)", "[ab]", "^^", "a^", "$a", "(?m)^a", "(?i)a", "(?i)é", r"\ba\b", r"\d", r"\p{Greek}", "("]
        {
            assert!(!is_trivial(text, true), "{text}");
        }
        // Not UTF-8, which only `bytes` may find.
        assert!(is_trivial(r"(?-u)\xff", false) && !is_trivial(r"(?-u)\xff", true));
    }
}
