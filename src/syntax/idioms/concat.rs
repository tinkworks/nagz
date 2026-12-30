//! `useless_concat`: `concat!("a")`, of one argument.

use ra_ap_syntax::{Edition, NodeOrToken, SyntaxKind, SyntaxNode};

pub(crate) const CONCAT: &str = "unneeded use of `concat!` macro";

/// Is `call`, a call of `concat!` in an expression, one that does nothing: it has one literal, or none, and no name
/// other than its own? clippy reads the macro's text for that: `std::concat!`, `concat!{..}` and `concat!["a"]` aren't
/// seen, and `concat!("a", true)` is.
pub(super) fn is_useless(call: &SyntaxNode) -> bool {
    if call.parent().is_none_or(|p| p.kind() != SyntaxKind::MACRO_EXPR) || call.ancestors().any(|n| n.kind() == SyntaxKind::ATTR) {
        return false;
    }
    is_useless_as(call, &call.text().to_string())
}

/// [`is_useless`] of a `call` that is an expression, written as `text`.
pub(crate) fn is_useless_as(call: &SyntaxNode, text: &str) -> bool {
    let mut parts = text.split('!');
    if parts.next().is_none_or(|p| p.trim() != "concat") || parts.next().is_none_or(|p| !p.trim().starts_with('(')) {
        return false;
    }
    let (mut literal, mut commas, mut names) = (false, 0, 0);
    for token in call.descendants_with_tokens().filter_map(NodeOrToken::into_token) {
        match token.kind() {
            SyntaxKind::INT_NUMBER
            | SyntaxKind::FLOAT_NUMBER
            | SyntaxKind::STRING
            | SyntaxKind::BYTE_STRING
            | SyntaxKind::C_STRING
            | SyntaxKind::CHAR
            | SyntaxKind::BYTE => {
                if literal {
                    return false;
                }
                literal = true;
            }
            SyntaxKind::TRUE_KW | SyntaxKind::FALSE_KW => literal = true,
            kind if kind == SyntaxKind::IDENT || kind.is_keyword(Edition::Edition2024) || kind == SyntaxKind::UNDERSCORE => names += 1,
            SyntaxKind::COMMA => {
                commas += 1;
                if commas > 1 {
                    return false;
                }
            }
            SyntaxKind::DOLLAR => return false,
            _ => {}
        }
    }
    // The name of the macro itself.
    names == 1
}
