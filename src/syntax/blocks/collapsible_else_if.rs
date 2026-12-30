//! `collapsible_else_if`: `else { if .. }`, which `else if ..` is.

use super::{Sink, expr_block, peel_parens};
use crate::source::head_start;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, ElseBranch};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, WalkEvent};

/// Run the lint on `node`, an `if`.
pub(super) fn check(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(this) = ast::IfExpr::cast(node.clone()) else { return };
    let (Some(then), Some(ElseBranch::Block(else_block))) = (this.then_branch(), this.else_branch()) else { return };
    // Both branches a lone `if .. else ..`: collapsing one makes the other worse (clippy#4971).
    if single_inner_if_else(&then) && single_inner_if_else(&else_block) {
        return;
    }
    let Some(inner) = expr_block(&else_block).and_then(only_if) else { return };
    let (inner_if, outer) = inner;
    if !is_collapsible(&else_block, &inner_if, &outer, config) {
        return;
    }
    sink(
        Lint::CollapsibleElseIf,
        inner_if.syntax(),
        head_start(else_block.syntax()),
        "this `else { if .. }` block can be collapsed".into(),
    );
}

/// The `if` that `expr` is, and the outermost parentheses around it.
fn only_if(expr: ast::Expr) -> Option<(ast::IfExpr, SyntaxNode)> {
    let outer = expr.syntax().clone();
    match peel_parens(expr)? {
        ast::Expr::IfExpr(i) => Some((i, outer)),
        _ => None,
    }
}

/// Is `block` one `if .. else ..` and nothing else?
fn single_inner_if_else(block: &ast::BlockExpr) -> bool {
    if block.unsafe_token().is_some() || block.async_token().is_some() || block.const_token().is_some() || block.label().is_some() {
        return false;
    }
    expr_block(block).and_then(peel_parens).is_some_and(|e| matches!(e, ast::Expr::IfExpr(i) if i.else_branch().is_some()))
}

/// Is there nothing significant between the `{` of `block` and the `if` that is all of it, but an `expect` of the lint?
/// `outer` is where the `if` starts, with the parentheses around it.
fn is_collapsible(block: &ast::BlockExpr, inner: &ast::IfExpr, outer: &SyntaxNode, config: &Config) -> bool {
    // The attributes of the `if`, and of the parentheses around it: an `outer` that isn't it.
    let mut attrs: Vec<ast::Attr> = Vec::new();
    for node in std::iter::successors(Some(inner.syntax().clone()), |n| (n != outer).then(|| n.parent()).flatten()) {
        attrs.extend(node.children().filter_map(ast::Attr::cast));
    }
    let Some(list) = block.stmt_list() else { return false };
    let Some(open) = list.l_curly_token() else { return false };
    let start = head_start(outer);
    let mut events = list.syntax().preorder_with_tokens();
    let mut significant = false;
    while let Some(event) = events.next() {
        match event {
            WalkEvent::Enter(element) if element.text_range().start() < open.text_range().end() => {}
            WalkEvent::Enter(element) if element.text_range().start() >= start => break,
            WalkEvent::Enter(element) => match element {
                ra_ap_syntax::NodeOrToken::Node(n) if n.kind() == SyntaxKind::ATTR => events.skip_subtree(),
                ra_ap_syntax::NodeOrToken::Node(_) => {}
                ra_ap_syntax::NodeOrToken::Token(t) => match t.kind() {
                    // Doc comments are attributes.
                    SyntaxKind::COMMENT if !config.flow.commented_code => significant = true,
                    SyntaxKind::WHITESPACE | SyntaxKind::COMMENT => {}
                    _ => significant = true,
                },
            },
            WalkEvent::Leave(_) => {}
        }
    }
    match attrs.as_slice() {
        [] => !significant,
        [attr] => !significant && is_expect_of_this(attr),
        _ => false,
    }
}

/// `#[expect(clippy::collapsible_else_if)]`, or `style` or `all` for it, and maybe more after it.
fn is_expect_of_this(attr: &ast::Attr) -> bool {
    let text: String = attr.syntax().text().to_string().chars().filter(|c| !c.is_whitespace()).collect();
    let Some(rest) = text.strip_prefix("#[expect(clippy::") else { return false };
    let name = rest.split([',', ')']).next().unwrap_or_default();
    matches!(name, "collapsible_else_if" | "style" | "all") && rest[name.len()..].starts_with([',', ')'])
}

#[cfg(test)]
mod tests {
    use crate::syntax::tests::places;
    use crate::{Config, Level, Lint, lint_source};

    fn found(body: &str) -> Vec<(u32, u32)> {
        places(Lint::CollapsibleElseIf, &format!("fn f(a: bool, b: bool, o: Option<u8>) {{\n{body}\n}}\n"))
    }

    #[test]
    fn an_else_with_only_an_if_is_found_where_its_block_starts() {
        assert_eq!(found("if a { g(); } else {\n    if b { h(); }\n}"), [(2, 20)]);
        assert_eq!(found("if a { g(); } else { if b { h(); } }"), [(2, 20)]);
        assert_eq!(found("if a { g(); } else { if b { h(); }; }"), [(2, 20)]);
        assert_eq!(found("if a { g(); } else { if b { h(); } else { i(); } }"), [(2, 20)]);
        assert_eq!(found("if a { g(); } else { if let Some(x) = o { h(x); } }"), [(2, 20)]);
        assert_eq!(found("if a { g(); } else { (if b { h(); }) }"), [(2, 20)]);
        assert_eq!(found("if a { g(); } else { ((if b { h(); })); }"), [(2, 20)]);
        assert_eq!(found("if a { if b { g(); } } else { if b { h(); } }"), [(2, 29)]);
        assert_eq!(found("if a { g(); } else { if b { h(); } else { i(); } };"), [(2, 20)]);
        assert_eq!(found("if a { g(); } else if b { h(); } else { if a { i(); } }"), [(2, 39)]);
    }

    #[test]
    fn something_else_in_the_block_is_not() {
        assert_eq!(found("if a { g(); } else if b { h(); }"), []);
        assert_eq!(found("if a { g(); } else { g(); if b { h(); } }"), []);
        assert_eq!(found("if a { g(); } else { if b { h(); } g() }"), []);
        assert_eq!(found("if a { g(); } else { if b { h(); } if a { i(); } }"), []);
        assert_eq!(found("if a { g(); } else { if b { h(); }; g(); }"), []);
        assert_eq!(found("if a { g(); } else { let x = if b { 1 } else { 2 }; }"), []);
        assert_eq!(found("if a { g(); } else { ; if b { h(); } }"), []);
        assert_eq!(found("if a { g(); } else { { if b { h(); } } }"), []);
        assert_eq!(found("if a { g(); } else { unsafe { if b { h(); } } }"), []);
        assert_eq!(found("if a { g(); } else { match a { _ => if b { h(); } } }"), []);
        assert_eq!(found("if a { g(); } else { while a { if b { h(); } } }"), []);
        assert_eq!(found("if a { g(); } else { }"), []);
        assert_eq!(found("if a { g(); } else { return if b { 1 } else { 2 }; }"), []);
        assert_eq!(found("if a { g(); } else { (if b { 1 } else { 2 }) + 1 }"), []);
    }

    #[test]
    fn two_branches_that_are_both_an_if_else_are_left_alone() {
        assert_eq!(found("if a { if b { g(); } else { i(); } } else { if a { h(); } else { j(); } }"), []);
        assert_eq!(found("if a { if b { g(); } else { i(); } } else { if a { h(); } }"), [(2, 43)]);
        assert_eq!(found("if a { if b { g(); } } else { if a { h(); } else { j(); } }"), [(2, 29)]);
        assert_eq!(found("if a { if b { g(); } else { i(); }; } else { if a { h(); } else { j(); }; }"), []);
        assert_eq!(found("if a { if b { g(); } else { i(); } g() } else { if a { h(); } else { j(); } }"), [(2, 47)]);
    }

    #[test]
    fn a_comment_is_something_unless_the_configuration_says_it_is_not() {
        let text = "fn f(a: bool, b: bool) {\n    if a { g(); } else {\n        // why\n        if b { h(); }\n    }\n    if a { g(); } else {\n        if b { h(); } /* after */\n    }\n    if a { g(); } else { /* a */ if b { h(); } }\n}\n";
        let mut config = Config::default();
        config.set(Lint::DeadCode, Level::Allow);
        config.set(Lint::CollapsibleElseIf, Level::Warn);
        let places = |config: &Config| lint_source(text, config).into_iter().map(|f| (f.line, f.column)).collect::<Vec<_>>();
        assert_eq!(places(&config), [(6, 24)]);
        config.flow.commented_code = true;
        assert_eq!(places(&config), [(2, 24), (6, 24), (9, 24)]);
    }

    #[test]
    fn an_attribute_on_the_if_is_something_but_an_expect_of_the_lint() {
        assert_eq!(found("if a { g(); } else { #[allow(clippy::all)] if b { h(); } }"), []);
        assert_eq!(found("if a { g(); } else { #[cfg(all())] if b { h(); } }"), []);
        assert_eq!(found("if a { g(); } else { #[rustfmt::skip] if b { h(); } }"), []);
        assert_eq!(found("if a { g(); } else { /// doc\n if b { h(); } }"), []);
        assert_eq!(found("if a { g(); } else { #[expect(clippy::collapsible_if)] if b { h(); } }"), []);
        assert_eq!(found("if a { g(); } else { #[expect(clippy::collapsible_else_if)] #[expect(unused)] if b { h(); } }"), []);
        // The `expect` is what the lint's level is: nothing is said of it, and what it expects is there.
        for name in ["collapsible_else_if", "collapsible_else_if, reason = \"x\""] {
            assert_eq!(found(&format!("if a {{ g(); }} else {{ #[expect(clippy::{name})] if b {{ h(); }} }}")), [], "{name}");
        }
        // `style` and `all` don't have this lint, which is pedantic: its level is the one that is set, and it is found.
        for name in ["style", "all"] {
            assert_eq!(found(&format!("if a {{ g(); }} else {{ #[expect(clippy::{name})] if b {{ h(); }} }}")), [(2, 20)], "{name}");
        }
        assert_eq!(found("if a { g(); } else { ; #[expect(clippy::all)] if b { h(); } }"), []);
    }

    #[test]
    fn a_level_above_the_if_applies() {
        assert_eq!(found("#[allow(clippy::collapsible_else_if)] if a { g(); } else { if b { h(); } }"), []);
        assert_eq!(found("#[allow(clippy::pedantic)] if a { g(); } else { if b { h(); } }"), []);
        assert_eq!(found("#[warn(clippy::collapsible_else_if)] if a { g(); } else { if b { h(); } }"), [(2, 57)]);
    }
}
