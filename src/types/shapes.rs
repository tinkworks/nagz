//! What in a file's syntax looks like a finding of the lints that only types answer, for the places that have no answer: code
//! that no build rust-analyzer looks at has, and the arguments of a macro that it can't expand.
//!
//! A shape is no finding. Whatever clippy reports has one, but in a macro's arguments, where a pattern `S {}` that nothing after
//! it tells from an expression has none.

use crate::Lint;
use ra_ap_syntax::ast::{self, HasArgList, HasAttrs};
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxElement, SyntaxKind as K, SyntaxNode, SyntaxToken, TextSize};

/// Whether `text` may have a finding of `lint`, one of those that only types answer. It says yes for more than has one: what a
/// macro made may have no space between its words (`matcho{`), so a word is looked for in any other.
pub(super) fn may_have(text: &str, lint: Lint) -> bool {
    match lint {
        Lint::ManualMap => text.contains("match") || ["if", "let", "else"].iter().all(|word| text.contains(word)),
        Lint::UnneededStructPattern => text.match_indices('{').any(|(at, _)| is_empty_brace(&text[at + 1..]) && !after_a_head(&text[..at])),
        _ => false,
    }
}

/// Whether the `{` before `rest` closes with nothing in it but `..`.
fn is_empty_brace(rest: &str) -> bool {
    let rest = skip_blank(rest);
    skip_blank(rest.strip_prefix("..").unwrap_or(rest)).starts_with('}')
}

/// Whether what ends in `before` is the head of a function without a result.
fn after_a_head(before: &str) -> bool {
    before.trim_end().ends_with(')')
}

/// `text` without the spaces and comments that it starts with.
fn skip_blank(mut text: &str) -> &str {
    loop {
        text = text.trim_start();
        let after = match text.get(..2) {
            Some("//") => text.split_once('\n').map(|(_, rest)| rest),
            // One in another ends early here, and what is left is then taken for code.
            Some("/*") => text.split_once("*/").map(|(_, rest)| rest),
            _ => return text,
        };
        let Some(rest) = after else { return "" };
        text = rest;
    }
}

/// The shapes in `root`, each with a token to say where it is, and where it ends.
pub(crate) fn shapes(root: &SyntaxNode, lints: &[Lint]) -> Vec<(Lint, SyntaxToken, TextSize)> {
    let mut out = Vec::new();
    let mut add = |lint: Lint, token: Option<SyntaxToken>, end: TextSize| {
        if lints.contains(&lint) {
            out.extend(token.map(|token| (lint, token, end)));
        }
    };
    if !lints.iter().any(|lint| lint.needs_types()) {
        return out;
    }
    for node in root.descendants() {
        match node.kind() {
            K::RECORD_PAT => {
                let pat = ast::RecordPat::cast(node.clone());
                if pat.as_ref().and_then(ast::RecordPat::record_pat_field_list).is_some_and(|list| list.fields().next().is_none()) {
                    add(Lint::UnneededStructPattern, node.first_token(), node.text_range().end());
                }
            }
            K::MATCH_EXPR | K::IF_EXPR => {
                let keyword = node.children_with_tokens().filter_map(NodeOrToken::into_token);
                let keyword = keyword.into_iter().find(|t| matches!(t.kind(), K::MATCH_KW | K::IF_KW));
                if ast::Expr::cast(node.clone()).is_some_and(|e| maps_by_hand(&e)) && !in_const_fn(&node) {
                    add(Lint::ManualMap, keyword, node.text_range().end());
                }
            }
            K::TOKEN_TREE if is_argument(&node) => {
                for element in node.children_with_tokens() {
                    match element {
                        NodeOrToken::Node(tree) => {
                            if is_bare_pattern(&tree) {
                                add(Lint::UnneededStructPattern, tree.first_token(), tree.text_range().end());
                            }
                        }
                        NodeOrToken::Token(token) => {
                            if let Some(end) = maps_in_tokens(&token) {
                                add(Lint::ManualMap, Some(token), end);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Whether the token tree `tree` is in a macro's call: what a macro's definition or an attribute has is no code yet.
fn is_argument(tree: &SyntaxNode) -> bool {
    let mut above = tree.ancestors().map(|n| n.kind()).skip_while(|k| *k == K::TOKEN_TREE);
    above.next() == Some(K::MACRO_CALL)
}

/// Whether `node` is in the body of a `const fn`, where clippy leaves `manual_map` alone.
fn in_const_fn(node: &SyntaxNode) -> bool {
    let body = node.ancestors().find(|n| matches!(n.kind(), K::FN | K::CLOSURE_EXPR));
    body.and_then(ast::Fn::cast).is_some_and(|f| f.const_token().is_some())
}

/// Whether `e` has two sides, of which one gives a call of something with one value and the other a name.
fn maps_by_hand(e: &ast::Expr) -> bool {
    let (one, other) = match e {
        ast::Expr::MatchExpr(m) => {
            let arms: Vec<ast::MatchArm> = m.match_arm_list().into_iter().flat_map(|l| l.arms()).collect();
            let [a, b] = &arms[..] else { return false };
            if arms.iter().any(|arm| arm.guard().is_some() || has_cfg(arm)) {
                return false;
            }
            let (Some(p), Some(q)) = (a.pat(), b.pat()) else { return false };
            if !(takes_one(p) || takes_one(q)) {
                return false;
            }
            (a.expr(), b.expr())
        }
        ast::Expr::IfExpr(i) => {
            let Some(ast::Expr::LetExpr(of)) = i.condition() else { return false };
            let Some(ast::ElseBranch::Block(or)) = i.else_branch() else { return false };
            if !of.pat().is_some_and(takes_one) {
                return false;
            }
            (i.then_branch().map(ast::Expr::from), Some(ast::Expr::from(or)))
        }
        _ => return false,
    };
    let (Some(one), Some(other)) = (one.and_then(alone), other.and_then(alone)) else { return false };
    let calls = |e: &ast::Expr| matches!(e, ast::Expr::CallExpr(c) if c.arg_list().is_some_and(|l| l.args().count() == 1));
    let names = |e: &ast::Expr| matches!(e, ast::Expr::PathExpr(_));
    (calls(&one) && names(&other)) || (names(&one) && calls(&other))
}

/// Whether `arm` has a `#[cfg]`, or something between it and the arm before it does: clippy then leaves the `match` alone.
pub(super) fn has_cfg(arm: &ast::MatchArm) -> bool {
    arm.attrs().any(|a| matches!(a.meta(), Some(ast::Meta::CfgMeta(_))))
}

/// `Some(x)` or the like, behind any `&`.
fn takes_one(mut pat: ast::Pat) -> bool {
    loop {
        pat = match pat {
            ast::Pat::RefPat(p) => match p.pat() {
                Some(p) => p,
                None => return false,
            },
            ast::Pat::ParenPat(p) => match p.pat() {
                Some(p) => p,
                None => return false,
            },
            ast::Pat::TupleStructPat(p) => {
                return p.fields().filter(|f| !matches!(f, ast::Pat::RestPat(_))).count() == 1;
            }
            _ => return false,
        }
    }
}

/// `e` without the parentheses and the blocks that have nothing else in them.
fn alone(mut e: ast::Expr) -> Option<ast::Expr> {
    loop {
        e = match e {
            ast::Expr::ParenExpr(p) => p.expr()?,
            ast::Expr::BlockExpr(b) => {
                let list = b.stmt_list()?;
                if list.statements().next().is_some() {
                    return None;
                }
                list.tail_expr()?
            }
            _ => return Some(e),
        }
    }
}

/// Where the `match` or `if let` that starts at `keyword`, in a macro's arguments, ends, if it is a shape.
fn maps_in_tokens(keyword: &SyntaxToken) -> Option<TextSize> {
    if !matches!(keyword.kind(), K::MATCH_KW | K::IF_KW) {
        return None;
    }
    let mut text = String::new();
    let mut or = keyword.kind() == K::MATCH_KW;
    let mut next: Option<SyntaxElement> = Some(NodeOrToken::Token(keyword.clone()));
    while let Some(element) = next {
        match &element {
            NodeOrToken::Node(tree) => {
                text.push_str(&tree.text().to_string());
                if or && is_brace(tree) {
                    let file = crate::nesting::tree(&format!("fn f() {{ {text} }}"))?;
                    let first = file.syntax().descendants().find(|n| matches!(n.kind(), K::MATCH_EXPR | K::IF_EXPR))?;
                    return maps_by_hand(&ast::Expr::cast(first)?).then(|| tree.text_range().end());
                }
            }
            NodeOrToken::Token(token) => {
                // A statement is over: what comes is another's.
                if token.kind() == K::SEMICOLON {
                    return None;
                }
                or |= token.kind() == K::ELSE_KW;
                text.push_str(token.text());
            }
        }
        next = element.next_sibling_or_token();
    }
    None
}

fn is_brace(tree: &SyntaxNode) -> bool {
    tree.first_token().is_some_and(|t| t.kind() == K::L_CURLY)
}

/// Whether `tree`, in a macro's arguments, is the braces of a pattern without fields: they have `..`, or what comes after them,
/// or after what they are in, is what a pattern has after it.
fn is_bare_pattern(tree: &SyntaxNode) -> bool {
    fn beside(of: &SyntaxNode, next: fn(&SyntaxElement) -> Option<SyntaxElement>) -> Option<SyntaxElement> {
        let mut at = next(&NodeOrToken::Node(of.clone()));
        while at.as_ref().is_some_and(|e| e.kind().is_trivia()) {
            at = at.as_ref().and_then(next);
        }
        at
    }
    let mut inside = tree.children_with_tokens().filter(|e| !e.kind().is_trivia()).map(|e| e.kind());
    let first = (inside.next(), inside.next());
    let rest = match first {
        (Some(K::L_CURLY), Some(K::R_CURLY)) => false,
        // `..` is two tokens in some trees.
        (Some(K::L_CURLY), Some(K::DOT | K::DOT2)) if inside.all(|k| matches!(k, K::DOT | K::R_CURLY)) => true,
        _ => return false,
    };
    let named = beside(tree, SyntaxElement::prev_sibling_or_token).is_some_and(|e| matches!(e.kind(), K::IDENT | K::R_ANGLE));
    if !named || rest {
        return named;
    }
    let mut around = Some(tree.clone());
    while let Some(of) = around.filter(|n| n.kind() == K::TOKEN_TREE) {
        let after = beside(&of, SyntaxElement::next_sibling_or_token).filter(|e| !matches!(e.kind(), K::R_PAREN | K::R_BRACK | K::COMMA));
        match after.map(|e| (e.kind(), e)) {
            None => around = of.parent(),
            Some((K::FAT_ARROW | K::PIPE | K::IF_KW, _)) => return true,
            Some((K::EQ, e)) => return e.next_sibling_or_token().is_none_or(|e| e.kind() != K::EQ),
            Some(_) => return false,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<(Lint, String)> {
        let lints = [Lint::ManualMap, Lint::UnneededStructPattern];
        let tree = crate::nesting::tree(text).expect("a file");
        let shapes = shapes(tree.syntax(), &lints);
        for (lint, ..) in &shapes {
            assert!(may_have(text, *lint), "{text}");
        }
        shapes.into_iter().map(|(lint, at, end)| (lint, text[at.text_range().start().into()..end.into()].to_owned())).collect()
    }

    fn in_body(body: &str) -> Vec<(Lint, String)> {
        found(&format!("fn f() {{ {body} }}"))
    }

    #[test]
    fn a_map_by_hand_is_seen_in_code_and_in_a_macro_s_arguments() {
        for text in [
            "match a { Some(x) => Some(x + 1), None => None }",
            "match a { None => { None } &Some(x) => unsafe { Some(f(x)) } }",
            "match (a) { Some(ref x) => (Some({ let y = x; y })), _ => None, }",
            "if let Some(x) = a { Some(x) } else { None }",
        ] {
            let want = [(Lint::ManualMap, text.to_owned())];
            assert_eq!(in_body(text), want, "{text}");
            assert_eq!(in_body(&format!("m!(1, {text})")), want, "{text}");
            assert_eq!(found(&format!("m! {{ fn f() {{ g(); {text} }} }}")), want, "{text}");
        }
    }

    #[test]
    fn what_is_no_map_has_no_shape() {
        for text in [
            "match a { Some(x) if x => Some(x), None => None }",
            "match a { Some(x) => Some(x), #[cfg(a)] None => None, }",
            "match a { Some(x) => { g(); Some(x) } None => None }",
            "match a { Some(..) => Some(1), None => None }",
            "match a { Some(x) => Some(x), None => None, _ => None }",
            "if a { Some(1) } else { None }",
            "if let Some(x) = a { Some(x) }",
            "if let Some(x) = a { Some(x) } else if b { None } else { None }",
        ] {
            assert_eq!(in_body(text), [], "{text}");
            assert_eq!(in_body(&format!("m!({text})")), [], "{text}");
        }
        assert_eq!(found("const fn f() { match a { Some(x) => Some(x), None => None } }"), []);
        assert_eq!(found("macro_rules! m { () => { match a { Some(x) => Some(x), None => None } }; }"), []);
    }

    #[test]
    fn what_a_macro_made_needs_no_space_between_words() {
        assert!(may_have("letx=matcho{Some(x)=>Some(x),None=>None}", Lint::ManualMap));
        assert!(may_have("ifletSome(x)=o{Some(x)}else{None}", Lint::ManualMap));
        assert!(may_have("matcho{None{}=>1,_=>2}", Lint::UnneededStructPattern));
        assert!(!may_have("fnf(){g({});}", Lint::ManualMap));
    }

    #[test]
    fn a_pattern_without_fields_is_seen() {
        for (text, n) in [
            ("match a { None {} => 1, None { .. } => 2, S { a } => 3, S { a, .. } => 4 }", 2),
            ("if let E::V { /* no fields */ } = a {}", 1),
            ("let Some(None {}) = a else { return };", 1),
            ("m!(a, None {} | None { .. } => 1)", 2),
            ("m!(if let Some(None {}) = a { })", 1),
            ("matches!(a, None { .. })", 1),
            ("m!(S {} == a, struct T {}, impl T {}, g(S {}))", 0),
            ("S {}; if a {} loop {}", 0),
        ] {
            let found = in_body(text);
            assert_eq!(found.len(), n, "{text}: {found:?}");
            assert!(found.iter().all(|(lint, _)| *lint == Lint::UnneededStructPattern));
        }
    }
}
