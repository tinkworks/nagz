//! What is written and does nothing, or has a newer form: `ellipsis_inclusive_range_patterns`, `redundant_semicolons`, `unused_doc_comments`,
//! `unused_labels` and `while_true`, five of rustc's own lints ([`LINTS`]).
//!
//! Ported from rustc 1.100.1: `compiler/rustc_lint/src/builtin.rs` and `redundant_semicolon.rs`, and for `unused_labels`
//! `compiler/rustc_resolve/src/late.rs`. What is written decides all of them.

use super::{Sink, any_token};
use crate::modtree::attr_text;
use crate::source::head_start;
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{NodeOrToken, SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken};

pub(super) const LINTS: &[Lint] =
    &[Lint::EllipsisInclusiveRangePatterns, Lint::RedundantSemicolons, Lint::UnusedDocComments, Lint::UnusedLabels, Lint::WhileTrue];

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(kind, K::ATTR | K::DOC_COMMENT | K::LABEL | K::RANGE_PAT | K::STMT_LIST | K::WHILE_EXPR)
}

/// Run the lints of this module on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    let on = |lint| config.on.has(lint);
    match node.kind() {
        K::ATTR | K::DOC_COMMENT if on(Lint::UnusedDocComments) => doc(node, sink),
        K::LABEL if on(Lint::UnusedLabels) => label(node, sink),
        K::RANGE_PAT if on(Lint::EllipsisInclusiveRangePatterns) && config.edition < 2021 => ellipsis(node, sink),
        K::STMT_LIST if on(Lint::RedundantSemicolons) => semicolons(node, sink),
        K::WHILE_EXPR if on(Lint::WhileTrue) => while_true(node, sink),
        _ => {}
    }
}

/// Can the token have one of these lints find something in the arguments of a macro of std's? `last` is the kind of the token before it, and
/// `solid` that of the one before it that is no space.
pub(super) fn may_matter(kind: SyntaxKind, text: &str, last: SyntaxKind, solid: SyntaxKind) -> bool {
    use SyntaxKind as K;
    match kind {
        K::WHILE_KW => true,
        K::COLON => solid == K::LIFETIME_IDENT,
        K::DOT => last == K::DOT,
        K::SEMICOLON => matches!(solid, K::L_CURLY | K::R_CURLY | K::SEMICOLON),
        K::COMMENT => text.starts_with("///") || text.starts_with("/**"),
        _ => false,
    }
}

/// `'a: loop {}`: `node` is the label, which nothing in the loop or the block jumps to.
fn label(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(name) = node.first_token().filter(|t| !t.text().starts_with("'_")) else { return };
    let Some(whole) = node.parent() else { return };
    let text = name.text();
    let mut there = 0;
    if any_token(&whole, |kind, t| {
        there += u32::from(kind == SyntaxKind::LIFETIME_IDENT as u16 && t == text);
        there > 1
    }) && is_used(&whole, text)
    {
        return;
    }
    sink(Lint::UnusedLabels, &whole, name.text_range().start(), "unused label".into());
}

/// Does something in the loop or block `whole` jump to its label `name`? A name in the arguments of a macro is taken for one that does.
fn is_used(whole: &SyntaxNode, name: &str) -> bool {
    use SyntaxKind as K;
    let has = |n: &SyntaxNode, kind| n.children().any(|c| c.kind() == kind && c.first_token().is_some_and(|t| t.text() == name));
    let uses = |token: &SyntaxToken| {
        let Some(jump) = token.parent_ancestors().find(|n| matches!(n.kind(), K::BREAK_EXPR | K::CONTINUE_EXPR | K::LABEL | K::TOKEN_TREE))
        else {
            return false;
        };
        if jump.kind() == K::LABEL || (jump.kind() != K::TOKEN_TREE && !has(&jump, K::LIFETIME)) {
            return false;
        }
        // The value that a `for` goes over is before its label.
        let is_before = |n: &SyntaxNode| {
            let value = ast::ForExpr::cast(n.clone()).and_then(|f| f.iterable());
            value.is_some_and(|v| v.syntax().text_range().contains_range(jump.text_range()))
        };
        // The innermost label of that name has it.
        counted(jump.ancestors()).find(|n| has(n, K::LABEL) && !is_before(n)).is_some_and(|n| n == *whole)
    };
    let tokens = counted(whole.descendants_with_tokens()).filter_map(NodeOrToken::into_token);
    tokens.filter(|t| t.kind() == K::LIFETIME_IDENT && t.text() == name).any(|t| uses(&t))
}

/// `1...5`, before edition 2021, where it doesn't compile.
fn ellipsis(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let tokens = node.children_with_tokens().filter_map(NodeOrToken::into_token);
    let Some(dots) = { tokens }.find(|t| t.kind() == SyntaxKind::DOT3) else { return };
    let start = match node.parent().filter(|p| p.kind() == SyntaxKind::REF_PAT) {
        Some(reference) => head_start(&reference),
        None => dots.text_range().start(),
    };
    sink(Lint::EllipsisInclusiveRangePatterns, node, start, "`...` range patterns are deprecated".into());
}

/// `while true {}`, with parentheses or not.
fn while_true(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let mut condition = ast::WhileExpr::cast(node.clone()).and_then(|w| w.condition());
    while let Some(ast::Expr::ParenExpr(p)) = &condition {
        condition = p.expr();
    }
    if let Some(ast::Expr::Literal(l)) = condition
        && l.token().kind() == SyntaxKind::TRUE_KW
    {
        sink(Lint::WhileTrue, node, head_start(node), "denote infinite loops with `loop { ... }`".into());
    }
}

/// The `;`s in a block that end no statement: one finding for those that nothing is between.
fn semicolons(node: &SyntaxNode, sink: &mut Sink<'_>) {
    if !node.green().children().any(|c| c.into_token().is_some_and(|t| t.kind().0 == SyntaxKind::SEMICOLON as u16)) {
        return;
    }
    let mut run: Option<(SyntaxToken, bool)> = None;
    let mut tell = |run: Option<(SyntaxToken, bool)>| {
        if let Some((first, more)) = run {
            let message = if more { "unnecessary trailing semicolons" } else { "unnecessary trailing semicolon" };
            sink(Lint::RedundantSemicolons, node, first.text_range().start(), message.into());
        }
    };
    for child in counted(node.children_with_tokens()) {
        match child {
            NodeOrToken::Token(t) if t.kind() == SyntaxKind::SEMICOLON => {
                run = Some(run.map_or((t, false), |(first, _)| (first, true)));
            }
            NodeOrToken::Token(_) => {}
            NodeOrToken::Node(_) => tell(run.take()),
        }
    }
    tell(run);
}

/// Docs on what has none: `node` is a doc comment or an attribute.
fn doc(node: &SyntaxNode, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    let Some(on) = node.parent() else { return };
    let is_comment = node.kind() == K::DOC_COMMENT;
    if on.kind() == K::MACRO_CALL || on.kind() == K::MACRO_EXPR {
        // rustc points at the first attribute, whatever it is, and only for a comment.
        let leading = || counted(on.children()).take_while(|n| matches!(n.kind(), K::ATTR | K::DOC_COMMENT));
        if is_comment && leading().find(|n| n.kind() == K::DOC_COMMENT).as_ref() == Some(node) {
            let start = leading().next().map_or(node.text_range(), |first| first.text_range()).start();
            sink(Lint::UnusedDocComments, &on, start, "unused doc comment".into());
        }
        return;
    }
    if !has_no_docs(&on) {
        return;
    }
    // Comments that follow each other are one.
    let goes_on = || {
        let before = std::iter::successors(node.prev_sibling_or_token(), SyntaxElement::prev_sibling_or_token);
        let mut before = before.filter(|e| !matches!(e.kind(), K::COMMENT | K::WHITESPACE));
        before.next().is_some_and(|e| e.kind() == K::DOC_COMMENT)
    };
    let is_found = if is_comment { !goes_on() } else { ast::Attr::cast(node.clone()).is_some_and(|a| is_doc(&attr_text(&a))) };
    if is_found {
        sink(Lint::UnusedDocComments, &on, node.text_range().start(), "unused doc comment".into());
    }
}

/// `doc = ".."` or `doc(..)`.
fn is_doc(attr: &str) -> bool {
    attr.strip_prefix("doc").is_some_and(|rest| rest.starts_with(['=', '(']))
}

/// Is `node` something that rustdoc doesn't document and that rustc looks at?
fn has_no_docs(node: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    let kind = node.kind();
    matches!(
        kind,
        K::CONST_PARAM
            | K::EXPR_STMT
            | K::EXTERN_BLOCK
            | K::LET_STMT
            | K::LIFETIME_PARAM
            | K::MATCH_ARM
            | K::RECORD_EXPR_FIELD
            | K::RECORD_PAT_FIELD
            | K::TYPE_PARAM
    ) || ast::Expr::can_cast(kind)
}

/// What the lints of this file get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::EllipsisInclusiveRangePatterns => "a pattern that a macro writes or that is in another macro's arguments",
        Lint::RedundantSemicolons => {
            "a `;` that a macro writes or that is in another macro's arguments; what a statement that a `cfg` turns off leaves between two"
        }
        Lint::UnusedDocComments => {
            "a comment that a macro writes or that is in another macro's arguments; one on an expression that a `cfg` that nagz can't tell to be off here \
             removes, which is reported; `//!` at the top of a block that is no function's, or in an `extern` block; a `doc` in a `cfg_attr`"
        }
        Lint::UnusedLabels => {
            "a label that a macro writes or that is in another macro's arguments; a label that the arguments of a macro in its loop name, which counts as \
             used whatever the macro does with it"
        }
        _ => "a loop that a macro writes or that is in another macro's arguments",
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places, places_with};
    use crate::{Config, Lint};

    // The answers in these tests are rustc 1.100.1's (2026-12-26).

    #[test]
    fn an_ellipsis_is_found_before_edition_2021() {
        let text = "fn f(a: u8, b: &u8) { match a { 0...5 => {} _ => {} } match b { &0...5 => {} _ => {} } }";
        let of = |edition| {
            let mut config = Config::default();
            config.edition = edition;
            places_with(Lint::EllipsisInclusiveRangePatterns, text, config)
        };
        assert_eq!(of(2018), [(1, 34), (1, 65)]);
        assert_eq!(of(2021), []);
    }

    #[test]
    fn semicolons_that_only_space_is_between_are_one_finding() {
        let one = "unnecessary trailing semicolon".to_string();
        assert_eq!(
            found(Lint::RedundantSemicolons, "fn f() { ; let a = 1; ; /* a */ ; struct S {}; }"),
            [(1, 10, one.clone()), (1, 23, format!("{one}s")), (1, 46, one)]
        );
        assert_eq!(places(Lint::RedundantSemicolons, "fn f(a: bool) { if a {}; {}; m! {}; m!(); return; }\nstruct S;"), []);
    }

    #[test]
    fn a_label_is_used_by_a_jump_to_it_alone() {
        let of = |text: &str| places(Lint::UnusedLabels, text);
        assert_eq!(of("fn f() { 'a: loop {} 'b: loop { break 'b } 'c: loop { m!(break 'c) } '_d: loop {} }"), [(1, 10)]);
        // The inner one has the jump.
        assert_eq!(of("fn f() { 'a: loop { let x = || 'a: loop { continue 'a }; } }"), [(1, 10)]);
        assert_eq!(of("fn f() { 'a: while { break 'a } {} }"), []);
        // What a `for` goes over is outside its label.
        assert_eq!(of("fn f() { 'b: loop { 'b: for _ in { break 'b; 0..1 } {} } }"), [(1, 21)]);
        assert_eq!(of("fn f() { 'b: for _ in { 'b: loop { break 'b; } 0..1 } {} }"), [(1, 10)]);
        // A lifetime of that name is none.
        assert_eq!(of("fn f() { 'a: loop { fn g<'a>(x: &'a u8) {} } }"), [(1, 10)]);
    }

    #[test]
    fn docs_are_found_where_rustdoc_reads_none() {
        let of = |text: &str| places(Lint::UnusedDocComments, text);
        assert_eq!(of("fn f() {\n/// a\n\n/// b\nlet x = 1;\n/// c\nstruct S;\n}"), [(2, 1)]);
        assert_eq!(of("fn f() {\n/// a\n#[inline]\n/// b\n#[doc = \"c\"]\nlet x = 1;\n}"), [(2, 1), (4, 1), (5, 1)]);
        // On a macro's call it is the first attribute that rustc points at.
        assert_eq!(of("#[inline]\n/// a\n/// b\nm! {}\n#[doc = \"c\"]\nm! {}\n// d\nm! {}"), [(1, 1)]);
        assert_eq!(of("/// a\nfn f(b: u8) {}\n/// c\nmod m {}"), []);
    }

    #[test]
    fn a_loop_on_true_is_found_from_its_label() {
        assert_eq!(places(Lint::WhileTrue, "fn f(b: bool) { 'a: while ((true)) {} while true || b {} }"), [(1, 17)]);
    }
}
