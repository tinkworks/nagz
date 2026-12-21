//! `needless_raw_string_hashes` and `needless_raw_strings`, ported from `raw_strings.rs` in clippy's source (1.100.1).

use super::{Sink, literals};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&super::Place<'_>>, sink: &mut Sink<'_>) {
    let Some(token) = ast::Literal::cast(node.clone()).map(|l| l.token()) else { return };
    let prefix = match token.kind() {
        SyntaxKind::STRING => "r",
        SyntaxKind::BYTE_STRING => "br",
        SyntaxKind::C_STRING => "cr",
        _ => return,
    };
    let text = token.text();
    // Few strings are raw.
    if !text.starts_with(prefix) || !literals::is_expression(node) {
        return;
    }
    let max = text[prefix.len()..].bytes().take_while(|&b| b == b'#').count();
    let Some(content) = text.get(prefix.len() + max + 1..text.len().saturating_sub(max + 1)) else { return };
    let start = token.text_range().start();
    if !content.contains(['\\', '"']) {
        sink(Lint::NeedlessRawStrings, node, start, "unnecessary raw string literal".into());
    }
    let mut required = hashes_needed(content, max);
    if config.allow_one_hash_in_raw_strings {
        required = required.max(1);
    }
    // `needless_raw_strings` is looked at before this, and is none of this when it is expected.
    let hidden = !content.contains(['\\', '"']) && super::shadows::is_expected(node, outside, Lint::NeedlessRawStrings);
    if required < max && !hidden {
        sink(Lint::NeedlessRawStringHashes, node, start, "unnecessary hashes around raw string literal".into());
    }
}

/// Is `text`, a string's token, a raw string that one of the two lints may report: one that needs no raw string, or has
/// more hashes than it needs? Most raw strings need what they have.
pub(super) fn may_report(text: &str) -> bool {
    let Some(rest) = text.trim_start_matches(['b', 'c']).strip_prefix('r').filter(|_| text.starts_with(['r', 'b', 'c'])) else {
        return false;
    };
    let max = rest.bytes().take_while(|&b| b == b'#').count();
    let Some(content) = rest.get(max + 1..rest.len().saturating_sub(max + 1)) else { return false };
    !content.contains(['\\', '"']) || hashes_needed(content, max) < max
}

/// How many `#` the raw string with `max` of them and `content` needs, as clippy counts: the longest run of a quote and
/// the hashes after it, that doesn't end the count where it is `max`.
fn hashes_needed(content: &str, max: usize) -> usize {
    let (mut following_quote, mut required, mut most) = (false, 0, 0);
    // One more byte than there is, so that a string ending in hashes is counted.
    for b in content.bytes().chain(std::iter::once(0)) {
        match b {
            b'"' if !following_quote => (following_quote, required) = (true, 1),
            b'#' => required += usize::from(following_quote),
            _ if following_quote => {
                following_quote = false;
                if required == max {
                    return required;
                }
                most = most.max(required);
            }
            _ => {}
        }
    }
    most
}

#[cfg(test)]
mod tests {
    use super::hashes_needed;
    use crate::{Config, Level, Lint, lint_source};

    #[test]
    fn the_hashes_a_string_needs_are_counted_as_clippy_counts_them() {
        for (content, max, needed) in [
            ("abc", 1, 0),
            ("a\"b", 2, 1),
            ("a\"#b", 2, 2),
            ("a\"#b", 3, 2),
            ("a\"##b", 3, 3),
            ("a\"#", 2, 2),
            ("a\"", 2, 1),
            ("\"\"#", 2, 1),
            ("\"\"##", 3, 1),
            ("a\"#\"##", 3, 2),
            ("\"\"", 2, 1),
        ] {
            assert_eq!(hashes_needed(content, max), needed, "{content} in {max}");
        }
    }

    #[test]
    fn allow_one_hash_in_raw_strings_keeps_one() {
        let text = "const A: &str = r#\"a \\ b\"#;\nconst B: &str = r##\"a \\ b\"##;\n";
        let mut config = Config::default();
        config.set(Lint::NeedlessRawStringHashes, Level::Warn);
        let at = |config: &Config| lint_source(text, config).iter().map(|f| f.line).collect::<Vec<_>>();
        assert_eq!(at(&config), [1, 2]);
        config.apply_clippy_toml("allow-one-hash-in-raw-strings = true").expect("valid");
        assert_eq!(at(&config), [2]);
    }

    #[test]
    fn needless_raw_strings_tells_of_the_string_alone() {
        let text = "const A: &str = r#\"abc\"#;\n";
        let mut config = Config::default();
        config.set(Lint::NeedlessRawStringHashes, Level::Warn);
        let lints = |config: &Config| lint_source(text, config).iter().map(|f| f.lint).collect::<Vec<_>>();
        assert_eq!(lints(&config), [Lint::NeedlessRawStringHashes]);
        config.set(Lint::NeedlessRawStrings, Level::Warn);
        assert_eq!(lints(&config), [Lint::NeedlessRawStrings]);
    }

    #[test]
    fn a_raw_string_that_needs_what_it_has_is_not_worth_a_parse_of_arguments() {
        for text in [r#"r"a""#, r##"r#"a"#"##, r###"r##"a "b" c"##"###, r#"br"a""#, r#"cr"a""#] {
            assert!(super::may_report(text), "{text}");
        }
        for text in [r#""a""#, r#"r"\d""#, r##"r#"a "b" c"#"##, r#"b"a""#, "'r'"] {
            assert!(!super::may_report(text), "{text}");
        }
    }

    #[test]
    fn an_expect_around_a_macro_hides_the_lint_it_shadows_in_its_arguments() {
        let mut config = Config::default();
        for lint in [Lint::NeedlessRawStringHashes, Lint::UnicodeNotNfc] {
            config.set(lint, Level::Warn);
        }
        let lints = |text: &str| lint_source(text, &config).iter().map(|f| f.lint).collect::<Vec<_>>();
        let raw = "fn f() { let _ = format!(\"{}\", r#\"a\"#); }\n";
        assert_eq!(lints(raw), [Lint::NeedlessRawStringHashes]);
        assert_eq!(lints(&format!("#[expect(clippy::needless_raw_strings)]\n{raw}")), []);
        let nfc = "fn f() { let _ = format!(\"{}\", \"e\u{301}\"); }\n";
        assert_eq!(lints(nfc), [Lint::UnicodeNotNfc]);
        assert_eq!(lints(&format!("#[expect(clippy::non_ascii_literal)]\n{nfc}")), []);
    }
}
