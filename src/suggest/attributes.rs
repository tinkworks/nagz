//! The suggestions on attributes that `--fix` leaves alone.

use super::{Applicability, At, Suggestion, edit, maybe, span, unsure};
use ra_ap_syntax::ast::{self, AstNode, HasAttrs};
use ra_ap_syntax::{SyntaxKind, SyntaxToken, TextSize};

/// `any(a)` in a `cfg` as `a`.
pub(super) fn minimal_cfg(at: &At<'_>) -> Option<Suggestion> {
    let name = at.token().filter(|t| matches!(t.text(), "any" | "all"))?;
    let mut after = std::iter::successors(name.next_token(), SyntaxToken::next_token).filter(|t| !t.kind().is_trivia());
    let open = after.next().filter(|t| t.kind() == SyntaxKind::L_PAREN)?;
    let mut depth = 1_usize;
    let mut last: Option<SyntaxToken> = None;
    let close = after.find(|t| {
        match t.kind() {
            SyntaxKind::L_PAREN => depth += 1,
            SyntaxKind::R_PAREN => depth -= 1,
            _ => {}
        }
        // The comma after the one condition isn't its.
        if depth > 0 && !(depth == 1 && t.kind() == SyntaxKind::COMMA) {
            last = Some(t.clone());
        }
        depth == 0
    })?;
    let first = std::iter::successors(open.next_token(), SyntaxToken::next_token).find(|t| !t.kind().is_trivia())?;
    let inner = span(first.text_range().start(), last?.text_range().end())?;
    maybe("try", vec![edit(span(at.start, close.text_range().end())?, at.source(inner))])
}

/// `#[should_panic]` with a place for what is expected.
pub(super) fn expected_panic(at: &At<'_>) -> Option<Suggestion> {
    let range = if at.token()?.kind() == SyntaxKind::POUND {
        at.outermost::<ast::Attr>()?.syntax().text_range()
    } else {
        // What a `cfg_attr` gives.
        at.outermost::<ast::Meta>()?.syntax().text_range()
    };
    let new = "#[should_panic(expected = /* panic message */)]";
    unsure(Applicability::HasPlaceholders, "consider specifying the expected panic", vec![edit(range, new)])
}

/// `#[allow(a)]` on a `use` as `#![allow(a)]`. The finding is where the line starts.
pub(super) fn inner(at: &At<'_>) -> Option<Suggestion> {
    let from = usize::from(at.start);
    let line = at.text[..from].rfind('\n').map_or(0, |n| n + 1);
    let end = at.text[from..].find('\n').map_or(at.text.len(), |n| from + n);
    let line = span(TextSize::of(&at.text[..line]), TextSize::of(&at.text[..end]))?;
    // Which of two on a line it is for isn't said.
    let mut on_it = ast::AnyHasAttrs::cast(at.node.clone())?.attrs().filter(|a| line.contains_inclusive(a.syntax().text_range().start()));
    let (Some(attr), None) = (on_it.next(), on_it.next()) else { return None };
    let end = match attr.meta()? {
        // Clippy's place for it ends where what the `cfg_attr` gives does.
        ast::Meta::CfgAttrMeta(m) => {
            let mut given = m.metas();
            let (Some(one), None) = (given.next(), given.next()) else { return None };
            one.syntax().text_range().end()
        }
        _ => attr.syntax().text_range().end(),
    };
    let range = span(at.start, end)?;
    maybe("if you just forgot a `!`, use", vec![edit(range, at.source(range).replacen("#[", "#![", 1))])
}
