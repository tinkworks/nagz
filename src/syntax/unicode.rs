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
    if text.chars().zip(text.nfc()).any(|(a, b)| a != b) {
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
    if text.chars().zip(text.nfc()).any(|(a, b)| a != b) {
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
        config.set(Lint::DeadCode, Level::Allow);
        config.set(Lint::UnicodeNotNfc, Level::Warn);
        assert_eq!(lints(&config), [Lint::UnicodeNotNfc]);
        config.set(Lint::NonAsciiLiteral, Level::Warn);
        assert_eq!(lints(&config), [Lint::NonAsciiLiteral]);
    }

    /// The places are clippy 1.100.1's (2026-12-25).
    #[test]
    fn a_dbg_in_another_macro_s_arguments_makes_a_literal_of_its_own_text() {
        let mut config = Config::default();
        config.set(Lint::DeadCode, Level::Allow);
        config.set(Lint::NonAsciiLiteral, Level::Warn);
        let at = |body: &str| lint_source(&format!("fn f() {{ {body}; }}\n"), &config).iter().map(|f| f.column).collect::<Vec<_>>();
        assert_eq!(at("assert!({ dbg!(\"\u{e9}\"); true })"), [20, 25]);
        assert_eq!(at("assert!({ dbg!(1 /* \u{e9} */); true })"), [20]);
        assert_eq!(at("vec![dbg!(\u{e9})]"), [15]);
        assert_eq!(at("dbg!(dbg!(\"\u{e9}\"))"), [10, 15, 20]);
        assert_eq!(at("assert!(vec![dbg!(1 /* \u{e9} */)].len() == 1)"), [23]);
        // Beside the `dbg!`, and in a macro that isn't std's.
        assert_eq!(at("assert!({ dbg!(1); /* \u{e9} */ true })"), [0; 0]);
        assert_eq!(at("assert!(my::dbg!(1 /* \u{e9} */))"), [0; 0]);
        assert_eq!(lint_source("macro_rules! dbg { () => {} }\nfn f() { vec![dbg!(1 /* \u{e9} */)]; }\n", &config), []);
    }

    /// Each as clippy 1.100.1 has it in a run with `--all-targets` (2026-12-25).
    #[test]
    fn unicode_not_nfc_looks_in_each_build_that_allows_non_ascii_literal() {
        const ALLOW: &str = "allow(clippy::non_ascii_literal)";
        const EXPECT: &str = "expect(clippy::non_ascii_literal)";
        const WARN: &str = "warn(clippy::non_ascii_literal)";
        let mut config = Config::default();
        config.set(Lint::UnicodeNotNfc, Level::Warn);
        for (attrs, found) in [
            (format!("#[{EXPECT}]"), false),
            (format!("#[{EXPECT}] #[{ALLOW}]"), true),
            (format!("#[{ALLOW}] #[{EXPECT}]"), false),
            (format!("#[{EXPECT}] #[cfg_attr(test, {ALLOW})]"), true),
            (format!("#[{EXPECT}] #[cfg_attr(not(test), {ALLOW})]"), true),
            (format!("#[cfg_attr(test, {ALLOW})] #[{EXPECT}]"), false),
            (format!("#[{EXPECT}] #[cfg_attr(docsrs, {ALLOW})]"), false),
            (format!("#[{EXPECT}] #[cfg_attr(test, allow(clippy::restriction))]"), true),
            (format!("#[cfg_attr(all(), {EXPECT})]"), false),
            (format!("#[cfg_attr(test, {EXPECT})]"), true),
            (format!("#[cfg_attr(test, {WARN})]"), true),
            (format!("#[cfg(test)] #[cfg_attr(test, {EXPECT})]"), false),
            (format!("#[cfg(not(test))] #[{EXPECT}] #[cfg_attr(test, {ALLOW})]"), false),
        ] {
            let text = format!("{attrs}\nfn f() {{ g(\"e\u{301}\"); vec![\"e\u{301}\"]; }}\n");
            let count = lint_source(&text, &config).iter().filter(|f| f.lint == Lint::UnicodeNotNfc).count();
            assert_eq!(count, if found { 2 } else { 0 }, "{attrs}");
        }
    }

    #[test]
    fn a_composed_string_is_nfc() {
        let mut config = Config::default();
        config.set(Lint::DeadCode, Level::Allow);
        config.set(Lint::UnicodeNotNfc, Level::Warn);
        assert_eq!(lint_source("const A: &str = \"\u{e9} \u{65e5}\u{672c}\";\n", &config), []);
    }
}
