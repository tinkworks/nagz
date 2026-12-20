//! `just_underscores_and_digits`: a name such as `_1` or `__`.
//!
//! clippy looks at the parameters of a function with a body, and at each `let` and `match` arm in it; not at closures'
//! parameters, `if let` or `for`, and not at a trait's default methods.

use super::{Place, Sink, bare};
use crate::Lint;
use ra_ap_syntax::ast::{self, AstNode, HasName};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

pub(super) fn check(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let pat = node.children().find_map(ast::Pat::cast);
    let mut found = Vec::new();
    if let Some(pat) = &pat {
        names(pat, &mut found);
    }
    if found.is_empty() {
        return;
    }
    // The level is the function's: an attribute between it and the name sets none.
    let Some(function) = looked_at_from(node, outside) else { return };
    for name in found {
        sink(
            Lint::JustUnderscoresAndDigits,
            &function,
            name.syntax().text_range().start(),
            "consider choosing a more descriptive name".into(),
        );
    }
}

/// The names in `pat` without a letter.
fn names(pat: &ast::Pat, found: &mut Vec<ast::Name>) {
    match pat {
        // What is bound after an `@` isn't looked at.
        ast::Pat::IdentPat(p) => found.extend(p.name().filter(|n| bare(n.text()).bytes().all(|b| b == b'_' || b.is_ascii_digit()))),
        // `S { _1 }` has its name from the struct.
        ast::Pat::RecordPat(p) => {
            let fields = p.record_pat_field_list().into_iter().flat_map(|l| l.fields());
            fields.filter(|f| f.colon_token().is_some()).filter_map(|f| f.pat()).for_each(|p| names(&p, found));
        }
        // Each of them binds the same.
        ast::Pat::OrPat(p) => p.pats().take(1).for_each(|p| names(&p, found)),
        ast::Pat::MacroPat(_) => {}
        _ => pat.syntax().children().filter_map(ast::Pat::cast).for_each(|p| names(&p, found)),
    }
}

/// The function from which clippy gets to the `let`, arm or parameter `node`. For one in a macro's arguments it is what
/// stands for that function there.
fn looked_at_from(node: &SyntaxNode, outside: Option<&Place<'_>>) -> Option<SyntaxNode> {
    let mut last = node.clone();
    while let Some(up) = last.parent() {
        match up.kind() {
            SyntaxKind::FN => {
                if let Some(place) = outside.filter(|_| up.text_range().start() == 0.into()) {
                    return looked_at_from(place.call, place.outside).map(|_| up);
                }
                let is_declared_by_a_trait = up.parent().and_then(|l| l.parent()).is_some_and(|t| t.kind() == SyntaxKind::TRAIT);
                let has_body = up.children().any(|n| n.kind() == SyntaxKind::BLOCK_EXPR);
                let in_it = last.kind() == SyntaxKind::BLOCK_EXPR || (last.kind() == SyntaxKind::PARAM_LIST && last == params_of(node));
                return (has_body && in_it && !is_declared_by_a_trait).then_some(up);
            }
            // Patterns, types and guards aren't walked, and neither are the items in a function.
            SyntaxKind::MATCH_GUARD | SyntaxKind::SOURCE_FILE => return None,
            kind if ast::Type::can_cast(kind)
                || ast::Pat::can_cast(kind)
                || ast::Item::can_cast(kind) && kind != SyntaxKind::MACRO_CALL =>
            {
                return None;
            }
            SyntaxKind::CLOSURE_EXPR if last.kind() == SyntaxKind::PARAM_LIST => return None,
            _ => {}
        }
        last = up;
    }
    None
}

/// The list that `node` is directly in.
fn params_of(node: &SyntaxNode) -> SyntaxNode {
    node.parent().unwrap_or_else(|| node.clone())
}

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use crate::Lint;

    #[test]
    fn the_level_is_the_function_s() {
        let count = |text: &str| places(Lint::JustUnderscoresAndDigits, text).len();
        assert_eq!(count("fn f(#[allow(clippy::all)] _1: u8) { #[allow(clippy::style)] { let _2 = 1; } }"), 2);
        assert_eq!(count("fn f() { assert!({ #[allow(clippy::all)] let _1 = a; _1 == 1 }); }"), 1);
        assert_eq!(count("#[allow(clippy::all)] fn f(_1: u8) { assert!({ let _1 = a; _1 == 1 }); }"), 0);
        assert_eq!(count("fn f(_1: u8) { #![allow(clippy::all)] }"), 0);
    }
}
