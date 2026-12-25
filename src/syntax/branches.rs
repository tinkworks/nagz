//! `same_functions_in_if_condition` and `unnested_or_patterns`.

mod or_patterns;

use super::flow::spanless::Eq;
use super::numbers::spanless::peel;
use super::{Place, Sink};
use crate::tokens::expr_start;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextRange};
use std::collections::HashMap;

/// The first Rust with or-patterns inside of other patterns (`unnested_or_patterns`).
const OR_PATTERNS: u32 = 53;

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::IF_EXPR | SyntaxKind::MATCH_ARM | SyntaxKind::LET_EXPR | SyntaxKind::PARAM | SyntaxKind::LET_STMT)
}

/// Run the lints of this file on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    match node.kind() {
        SyntaxKind::IF_EXPR => same_functions_in_if_condition(node, sink),
        SyntaxKind::MATCH_ARM | SyntaxKind::LET_EXPR | SyntaxKind::PARAM | SyntaxKind::LET_STMT => {
            or_patterns::check(node, config, outside, sink);
        }
        _ => {}
    }
}

/// Can the token `token`, in a macro's arguments, be part of what a lint of this file finds? It may say yes for nothing: most
/// arguments have nothing and aren't parsed.
pub(super) fn may_matter(token: &SyntaxToken) -> bool {
    // An `if` of `same_functions_in_if_condition`, and the `|` of an or-pattern, which a closure has too.
    matches!(token.kind(), SyntaxKind::IF_KW | SyntaxKind::PIPE)
}

/// Where the pattern of a finding of `unnested_or_patterns` on `node` is, and what clippy writes there.
pub(crate) fn nested_or_pattern(node: &SyntaxNode) -> Option<(TextRange, String)> {
    or_patterns::nested(node)
}

/// What these lints get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::SameFunctionsInIfCondition => {
            "a condition that clippy finds the same by its type or its value and not by what is written (`x == 1u32`, `x + y` against \
             `y + x`, a computed constant), or that is a macro call, a closure or a block with a statement; a name in a pattern is a \
             binding when it starts in lower case, which a constant may not; code that a macro writes or in the arguments of a macro \
             that isn't std's"
        }
        Lint::UnnestedOrPatterns => {
            "a `#[clippy::msrv]` on a `mod` of another file isn't applied in that file; code that a macro writes or in the arguments \
             of a macro that isn't std's"
        }
        _ => "not ported yet",
    }
}

/// Is `node`, an `if`, the `if` of an `else if`?
fn is_else_clause(node: &SyntaxNode) -> bool {
    node.parent()
        .and_then(ast::IfExpr::cast)
        .is_some_and(|p| matches!(p.else_branch(), Some(ast::ElseBranch::IfExpr(e)) if e.syntax() == node))
}

/// `if f(x) { .. } else if f(x) { .. }`: conditions that are the same, with a call that could have a side effect in them. The
/// same without a call is `ifs_same_cond`'s.
fn same_functions_in_if_condition(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(first) = ast::IfExpr::cast(node.clone()) else { return };
    // Two conditions or more.
    if is_else_clause(node) || !matches!(first.else_branch(), Some(ast::ElseBranch::IfExpr(_))) {
        return;
    }
    let mut conds = Vec::new();
    let mut current = Some(first);
    while let Some(branch) = current {
        let Some(cond) = branch.condition().and_then(peel) else { return };
        conds.push(cond);
        current = match branch.else_branch() {
            Some(ast::ElseBranch::IfExpr(next)) => Some(next),
            _ => None,
        };
    }
    let eq = |l: &ast::Expr, r: &ast::Expr| Eq::new(true).expr(l, r) && !Eq::new(false).expr(l, r);
    // A condition with no call or other side effect is no pair of `eq`, which needs one: dropping it first keeps a long chain
    // of plain conditions from being compared with each other.
    // A macro call is left alone too: clippy compares what it expands to, which this can't see.
    conds.retain(|c| !Eq::new(false).expr(c, c) && !c.syntax().descendants().any(|n| n.kind() == SyntaxKind::MACRO_CALL));
    for group in same_ones(&conds, eq) {
        let message = "these `if` branches have the same function call";
        sink(Lint::SameFunctionsInIfCondition, node, expr_start(group[0].syntax()), message.into());
    }
}

/// What clippy's `search_same` makes of `exprs`: the groups of more than one that `eq` says are the same, in the order of
/// their first. Two are compared as they are. More are put in buckets by a hash first, and the hash of clippy's is of
/// what is written in the order it is, so `a < b` and `b > a` aren't in one bucket.
fn same_ones(exprs: &[ast::Expr], eq: impl Fn(&ast::Expr, &ast::Expr) -> bool) -> Vec<Vec<&ast::Expr>> {
    if let [a, b] = exprs {
        return if eq(a, b) { vec![vec![a, b]] } else { Vec::new() };
    }
    if exprs.len() < 2 {
        return Vec::new();
    }
    let mut buckets: Vec<(Vec<SyntaxKind>, Vec<Vec<&ast::Expr>>)> = Vec::new();
    let mut index: HashMap<Vec<SyntaxKind>, usize> = HashMap::new();
    for expr in exprs {
        let key = shape(expr);
        let at = *index.entry(key.clone()).or_insert_with(|| {
            buckets.push((key, Vec::new()));
            buckets.len() - 1
        });
        let groups = &mut buckets[at].1;
        match groups.iter_mut().find(|g| eq(expr, g[0])) {
            Some(group) => group.push(expr),
            None => groups.push(vec![expr]),
        }
    }
    buckets.into_iter().flat_map(|(_, groups)| groups).filter(|g| g.len() > 1).collect()
}

/// The kinds of the tokens of `expr` in order, without parentheses, in which the names are all one: expressions that are
/// the same have the same.
fn shape(expr: &ast::Expr) -> Vec<SyntaxKind> {
    expr.syntax()
        .descendants_with_tokens()
        .filter_map(NodeOrToken::into_token)
        .map(|t| t.kind())
        .filter(|k| !k.is_trivia() && !matches!(k, SyntaxKind::L_PAREN | SyntaxKind::R_PAREN))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::Lint;

    #[test]
    fn a_function_called_in_two_conditions_is_found_at_the_first() {
        // The places are clippy 0.1.100's (2026-12-20): the span of the first condition, and parentheses are part of it.
        let text = "fn f(v: Vec<u8>) {
    if foo() == 1 {
    } else if foo() == 1 {
    }
    if (bar(1)) { } else if (bar(1)) {}
    if v.len() > 1 { } else if 1 < v.len() {}
    if foo().is_some() {
    } else if foo().is_some() {
    } else if foo().is_none() {
    } else if foo().is_some() {
    }
    if bar(1) { } else if bar(1) { } else if bar(1) { }
    if let Some(_) = foo() && bar(1) { } else if let Some(_) = foo() && bar(1) { }
    if let Some(x) = foo() { } else if let Some(y) = foo() { }
}";
        assert_eq!(places(Lint::SameFunctionsInIfCondition, text), [(2, 8), (5, 8), (6, 8), (7, 8), (12, 8), (13, 8), (14, 8)]);
        let got = found(Lint::SameFunctionsInIfCondition, text);
        assert_eq!(got[0].2, "these `if` branches have the same function call");
    }

    #[test]
    fn a_condition_without_a_call_is_ifs_same_cond_s() {
        for text in [
            "if a == 1 { } else if a == 1 { }",
            "if f() { } else if g() { }",
            "if f() == 1 { } else if f() == 2 { }",
            "if f(a) { } else if f(b) { }",
            "if v.iter().any(|x| *x) { } else if v.iter().any(|x| *x) { }",
            "if m!() { } else if m!() { }",
            "if let Some(x) = f() { } else if let Some(y) = f() && y { }",
            "if let A | B = f() { } else if let A | B = f() { }",
            "if f() { }",
            "if f() == 1 { } else { if f() == 1 { } }",
            "if v.len() > 1 { } else if v.len() > 1 + 1 { }",
        ] {
            assert_eq!(places(Lint::SameFunctionsInIfCondition, &format!("fn f() {{ {text} }}")), [], "{text}");
        }
        // An `if` in the block of an `else` starts a sequence of its own.
        let text = "fn f() { if a { } else { if f() { } else if f() { } } }";
        assert_eq!(places(Lint::SameFunctionsInIfCondition, text), [(1, 29)]);
        // Each group of the same is a finding, and the `else if` of one `if` isn't the start of another sequence.
        let text = "fn f() { if f() { } else if g() { } else if f() { } else if g() { } }";
        assert_eq!(places(Lint::SameFunctionsInIfCondition, text), [(1, 13), (1, 29)]);
    }
}
