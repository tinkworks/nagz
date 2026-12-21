//! `non_ascii_literal` and `unicode_not_nfc`, ported from `unicode.rs` in clippy's source (1.100.1).

use super::{Place, Sink, arguments};
use ra_ap_syntax::ast::{self, AstNode, AstToken};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};
use unicode_normalization::UnicodeNormalization as _;

use crate::Lint;
use crate::source::head_start;

/// Can the literal `token` text have a finding?
pub(super) fn is_odd(text: &str) -> bool {
    !text.is_ascii()
}

pub(super) fn check(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(token) = ast::Literal::cast(node.clone()).map(|l| l.token()) else { return };
    if !matches!(token.kind(), SyntaxKind::STRING | SyntaxKind::CHAR) || token.text().is_ascii() {
        return;
    }
    // A pattern and an attribute's value aren't expressions to clippy's late pass.
    if node.parent().is_some_and(|p| matches!(p.kind(), SyntaxKind::LITERAL_PAT | SyntaxKind::RANGE_PAT))
        || node.ancestors().any(|n| n.kind() == SyntaxKind::ATTR)
    {
        return;
    }
    // A format string that has an argument to put in is lowered with it: its pieces aren't the literal.
    if arguments::is_format_string(node, outside) && ast::String::cast(token.clone()).is_none_or(|s| has_placeholder(&s)) {
        return;
    }
    let text = token.text();
    let start = token.text_range().start();
    sink(Lint::NonAsciiLiteral, node, start, "literal non-ASCII character detected".into());
    if text.chars().zip(text.nfc()).any(|(a, b)| a != b) && !super::shadows::is_expected(node, outside, Lint::NonAsciiLiteral) {
        sink(Lint::UnicodeNotNfc, node, start, "non-NFC Unicode sequence detected".into());
    }
}

/// A call of std's `dbg!` with a character that isn't ASCII anywhere in it: the literal that `dbg!` makes of its argument's
/// text has the call's span, and clippy reads the text of that span (found by running clippy on it, as for
/// `invisible_characters`).
pub(super) fn dbg_call(call: &SyntaxNode, own: &arguments::OwnMacros, sink: &mut Sink<'_>) {
    let Some(macro_call) = ast::MacroCall::cast(call.clone()) else { return };
    let is_std_dbg = crate::source::std_macro(&macro_call).is_some_and(|(lint, _)| lint == Lint::DbgMacro) && !own.defines(&macro_call);
    if !is_std_dbg || call.text().try_for_each_chunk(|chunk| if chunk.is_ascii() { Ok(()) } else { Err(()) }).is_ok() {
        return;
    }
    let start = head_start(call);
    sink(Lint::NonAsciiLiteral, call, start, "literal non-ASCII character detected".into());
    let text = call.text().to_string();
    if text.chars().zip(text.nfc()).any(|(a, b)| a != b) && !super::shadows::is_expected(call, None, Lint::NonAsciiLiteral) {
        sink(Lint::UnicodeNotNfc, call, start, "non-NFC Unicode sequence detected".into());
    }
}

/// Does the format string have a `{..}` that takes an argument?
fn has_placeholder(string: &ast::String) -> bool {
    let Ok(value) = string.value() else { return true };
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            // `{{` and `}}` are braces.
            '{' | '}' if chars.clone().next() == Some(c) => {
                chars.next();
            }
            '{' => return true,
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use crate::{Config, Level, Lint, lint_source};

    #[test]
    fn unicode_not_nfc_looks_where_non_ascii_literal_is_allowed() {
        let text = "const A: &str = \"e\u{0301}\";\n";
        let lints = |config: &Config| lint_source(text, config).iter().map(|f| f.lint).collect::<Vec<_>>();
        let mut config = Config::default();
        config.set(Lint::UnicodeNotNfc, Level::Warn);
        assert_eq!(lints(&config), [Lint::UnicodeNotNfc]);
        config.set(Lint::NonAsciiLiteral, Level::Warn);
        assert_eq!(lints(&config), [Lint::NonAsciiLiteral]);
    }

    #[test]
    fn a_composed_string_is_nfc() {
        let mut config = Config::default();
        config.set(Lint::UnicodeNotNfc, Level::Warn);
        assert_eq!(lint_source("const A: &str = \"\u{e9} \u{65e5}\u{672c}\";\n", &config), []);
    }
}
