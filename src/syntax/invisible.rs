//! `invisible_characters`, ported from clippy 1.100.1's `unicode.rs`: a zero-width space, a soft hyphen or a word joiner in
//! a string or char literal that is an expression.
//!
//! A format string is one when it has no placeholder, which makes it the text clippy sees: with one the compiler writes
//! its pieces and they are no literal to clippy. `dbg!` adds a literal of its own, that has the span of the whole call.

use super::{Place, Sink, arguments};
use crate::Lint;
use crate::source::head_start;
use ra_ap_syntax::ast::{self, AstNode, AstToken};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};

const MESSAGE: &str = "invisible character detected";

/// The characters that make a literal a finding.
const INVISIBLE: [char; 3] = ['\u{200B}', '\u{ad}', '\u{2060}'];

/// Does the text of a token have an invisible character?
pub(super) fn has_one(text: &str) -> bool {
    text.contains(INVISIBLE)
}

/// A string or a char literal that is an expression.
pub(super) fn check(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(literal) = ast::Literal::cast(node.clone()) else { return };
    let token = literal.token();
    if !matches!(token.kind(), SyntaxKind::STRING | SyntaxKind::CHAR) || !has_one(token.text()) {
        return;
    }
    // A pattern is no expression, and neither is the value of an attribute.
    if node.parent().is_some_and(|p| p.kind() == SyntaxKind::LITERAL_PAT) || node.ancestors().any(|a| a.kind() == SyntaxKind::ATTR) {
        return;
    }
    if arguments::is_format_string(node, outside) && has_placeholder(&token) {
        return;
    }
    sink(Lint::InvisibleCharacters, node, token.text_range().start(), MESSAGE.into());
}

/// Does the format string `token` have a `{`, other than as `{{`?
fn has_placeholder(token: &SyntaxToken) -> bool {
    let Some(string) = ast::String::cast(token.clone()) else { return false };
    let Ok(text) = string.value() else { return false };
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.next_if_eq(&'{').is_none() => return true,
            '}' => {
                chars.next_if_eq(&'}');
            }
            _ => {}
        }
    }
    false
}

/// A call of `dbg!` with the character anywhere in it: the literal that `dbg!` makes of its argument's text has the call's span.
pub(super) fn dbg_call(call: &SyntaxNode, own: &arguments::OwnMacros, sink: &mut Sink<'_>) {
    let Some(macro_call) = ast::MacroCall::cast(call.clone()) else { return };
    let is_std_dbg = crate::source::std_macro(&macro_call).is_some_and(|(lint, _)| lint == Lint::DbgMacro) && !own.defines(&macro_call);
    if is_std_dbg && INVISIBLE.iter().any(|&c| call.text().contains_char(c)) {
        sink(Lint::InvisibleCharacters, call, head_start(call), MESSAGE.into());
    }
}
