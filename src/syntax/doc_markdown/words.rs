//! `doc_markdown`'s look at the words of a piece of text, ported from clippy's `doc/markdown.rs`.

use super::url::{self, Parsed};
use std::ops::Range;

/// What is wrong with a word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Problem {
    /// A bare URL.
    Url,
    /// Code that has no backticks.
    Ticks,
}

/// The words of `text` (the bytes of each) that have a problem, with the words in `valid` left out. `code_level` and
/// `quote_level` are how many `<code>` and quotes the text is in.
pub(super) fn check(text: &str, valid: &dyn Fn(&str) -> bool, code_level: isize, quote_level: isize) -> Vec<(Range<usize>, Problem)> {
    let mut out = Vec::new();
    for orig_word in text.split(|c: char| c.is_whitespace() || c == '\'') {
        // Trim punctuation as in `some comment (see foo::bar).`, or `_foo bar_`, which is emphasized. A `::` at either end
        // stays.
        let trim_pattern = |c: char| !c.is_alphanumeric() && c != ':';
        let mut word = orig_word.trim_end_matches(trim_pattern);

        // If the word is followed by `()`, take them back.
        if let Some(with_parens) = orig_word.get(..word.len() + 2)
            && with_parens.ends_with("()")
        {
            word = with_parens;
        }

        let original_len = word.len();
        word = word.trim_start_matches(trim_pattern);

        // A single `:` at either end may be part of a sentence.
        if word.starts_with(':') && !word.starts_with("::") {
            word = word.trim_start_matches(':');
        }
        if word.ends_with(':') && !word.ends_with("::") {
            word = word.trim_end_matches(':');
        }

        if valid(word) || word.chars().all(|c| c == ':') {
            continue;
        }

        // Take the closing parentheses that match the opening ones, as far as the word goes.
        let size_diff = original_len - word.len();
        let open_parens = word.chars().filter(|&c| c == '(').count();
        let mut close_parens = word.chars().filter(|&c| c == ')').count();
        while close_parens < open_parens
            && let Some(with_paren) = orig_word.get(size_diff..=(word.len() + size_diff))
            && with_paren.ends_with(')')
        {
            word = with_paren;
            close_parens += 1;
        }

        let at = word.as_ptr().addr() - text.as_ptr().addr();
        if let Some(problem) = check_word(word, code_level, quote_level) {
            out.push((at..at + word.len(), problem));
        }
    }
    out
}

fn check_word(word: &str, code_level: isize, quote_level: isize) -> Option<Problem> {
    // A word with a base URL is one. `foo::bar` parses too, and can't be a base.
    match url::parse(word) {
        Parsed::Url { base: true, .. } => return Some(Problem::Url),
        Parsed::Unsure => return None,
        Parsed::Url { .. } | Parsed::Not => {}
    }

    // Mixed-case words are not meant to be in backticks (#2343), nor is what is in a quote (#10262).
    if code_level > 0 || quote_level > 0 || (has_underscore(word) && has_hyphen(word)) {
        return None;
    }

    (has_underscore(word) || word.contains("::") || is_camel_case(word) || word.ends_with("()")).then_some(Problem::Ticks)
}

/// Upper camel case: it starts with an upper case letter, has at least two of them and one lower case letter (`Clippy` is
/// ok, `NASA` is ok). Plurals are left out (`IDs`).
fn is_camel_case(s: &str) -> bool {
    if s.starts_with(|c: char| c.is_ascii_digit() | c.is_ascii_lowercase()) {
        return false;
    }

    let s = if let Some(prefix) = s.strip_suffix("es")
        && prefix.chars().all(|c| c.is_ascii_uppercase())
        && matches!(prefix.chars().last(), Some('S' | 'X'))
    {
        prefix
    } else if let Some(prefix) = s.strip_suffix("ified")
        && prefix.chars().all(|c| c.is_ascii_uppercase())
    {
        prefix
    } else {
        s.strip_suffix('s').unwrap_or(s)
    };

    s.chars().all(char::is_alphanumeric)
        && s.chars().filter(|&c| c.is_uppercase()).take(2).count() > 1
        && s.chars().filter(|&c| c.is_lowercase()).take(1).count() > 0
}

fn has_underscore(s: &str) -> bool {
    s != "_" && !s.contains("\\_") && s.contains('_')
}

fn has_hyphen(s: &str) -> bool {
    s != "-" && s.contains('-')
}

#[cfg(test)]
mod tests {
    use super::{Problem, check};

    fn found(text: &str) -> Vec<(&str, Problem)> {
        check(text, &|w| w == "GitHub", 0, 0).into_iter().map(|(at, p)| (&text[at], p)).collect()
    }

    #[test]
    fn code_without_backticks_is_found() {
        assert_eq!(found("a foo_bar b"), [("foo_bar", Problem::Ticks)]);
        assert_eq!(found("see std::io::Error."), [("std::io::Error", Problem::Ticks)]);
        assert_eq!(found("call foo() now"), [("foo()", Problem::Ticks)]);
        assert_eq!(found("an IoError and a MyType"), [("IoError", Problem::Ticks), ("MyType", Problem::Ticks)]);
    }

    #[test]
    fn what_is_not_code_is_left() {
        assert_eq!(found("Clippy NASA IDs GitHub _ - a-b foo\\_bar snake_and-hyphen"), []);
        assert_eq!(found("HashMaps and Boxes are IPs"), [("HashMaps", Problem::Ticks)]);
    }

    #[test]
    fn a_url_is_a_problem_of_its_own() {
        assert_eq!(found("go to http://a.b/c_d now"), [("http://a.b/c_d", Problem::Url)]);
        assert_eq!(found("go to (http://a.b)."), [("http://a.b", Problem::Url)]);
    }

    #[test]
    fn code_in_code_or_a_quote_is_left() {
        assert_eq!(check("foo_bar", &|_| false, 1, 0), []);
        assert_eq!(check("foo_bar", &|_| false, 0, 1), []);
        assert_eq!(check("http://a.b foo_bar", &|_| false, 1, 1), [(0..10, Problem::Url)]);
    }

    #[test]
    fn the_parentheses_of_a_word_go_with_it() {
        assert_eq!(found("(see foo_bar(1))"), [("foo_bar(1)", Problem::Ticks)]);
        assert_eq!(found("(a foo_bar)"), [("foo_bar", Problem::Ticks)]);
    }
}
