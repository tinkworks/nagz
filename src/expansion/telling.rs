//! Whether what a call gives a library's macro may have a finding at all. Most such calls are of `json!`, `info!` and the like with names,
//! texts and small numbers, and a macro that takes one token after another writes many times what it is given.

use super::rules::{KEYWORDS, TELLING};
use crate::reexports::has_word;
use ra_ap_syntax::SyntaxKind;

/// Keywords that no lint which looks into expansions ([`crate::Lint::within`]) has a finding for by themselves.
const PLAIN: [&str; 11] = ["Self", "as", "await", "crate", "dyn", "false", "in", "mut", "self", "super", "true"];

/// Macros of std's that no such lint is about. What they are given is a part of the text.
const PLAIN_MACROS: [&str; 10] =
    ["concat", "env", "file", "format", "format_args", "include_bytes", "include_str", "line", "stringify", "vec"];

/// Methods that a lint is about wherever they are called, a trait that one is about wherever it is implemented, a type of std's that one is about
/// where its `default` is called, and a keyword that is one only before a name.
const WORDS: [&str; 10] = ["Empty", "Wake", "expect", "expect_err", "max_value", "min_value", "push_str", "union", "unwrap", "unwrap_err"];

/// The modules of std's that have constants which a type has too (`std::u32::MAX`), and what a cast is checked against (`u32::MAX`).
fn is_of_numbers(word: &str, next: &str) -> bool {
    let is_type = |name: &str| super::rules::is_number_type(name);
    let first = |rest: &str| {
        let rest = rest.trim_start();
        rest[..rest.find(|c: char| !in_word(c)).unwrap_or(rest.len())].to_string()
    };
    let Some(after) = next.strip_prefix("::") else { return false };
    let second = first(after);
    matches!(word, "core" | "std") && is_type(&second) || is_type(word) && matches!(second.as_str(), "MAX" | "MIN")
}

fn in_word(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

/// The end of the text that starts with a `"` before `rest`; `None` when a lint may be about an escape in it.
fn after_text(rest: &str) -> Option<&str> {
    let mut chars = rest.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return Some(&rest[at + 1..]),
            // `\0` may be meant as an octal escape.
            '\\' if chars.next().is_none_or(|(_, escaped)| escaped == '0') => return None,
            _ => {}
        }
    }
    None
}

/// Whether the number `word` before `rest` is one that nobody would write in another way: short, with no zero before it, no suffix and at
/// most one digit after a `.`.
fn is_plain_number(word: &str, rest: &str) -> bool {
    let fraction = rest.strip_prefix('.').map_or("", |rest| &rest[..rest.find(|c: char| !in_word(c)).unwrap_or(rest.len())]);
    let is_short = |digits: &str, most: usize| digits.len() <= most && digits.bytes().all(|b| b.is_ascii_digit());
    is_short(word, 4) && (word == "0" || !word.starts_with('0')) && is_short(fraction, 1)
}

/// Whether a lint that looks into expansions may have a finding in `text`, the tokens that a file or a macro of its crate gives a library's.
/// `whose` says of the name of a macro that is known whether only libraries have it: one of the crate's own may be given by its name, for the
/// library's to call. `names` are those that `clippy.toml` disallows. It may say yes for nothing, and says yes to what it doesn't know. It isn't
/// asked where a lint is on that is about plain names and values. A name that a definition makes a type's or a constant's is missed.
pub(super) fn may_tell(text: &str, names: &[&str], whose: &dyn Fn(&str) -> Option<bool>) -> bool {
    // One of them may be one that can't be seen.
    if !text.is_ascii() {
        return true;
    }
    let mut rest = text;
    // The word before, when only spaces and one `:` are after it, and whether there is a `=` since the last `,`.
    let (mut before, mut joins, mut assigns) = ("", false, false);
    // What follows the last `,`, and the part of it before a `=` until a word comes: `x.a = x.a` starts with the same word on both sides.
    let (mut piece, mut assigned) = (text, "");
    // Whether a value may end here, so that a `-` takes something from it.
    let mut ends_value = false;
    while let Some(first) = rest.chars().next() {
        let after_value = ends_value;
        ends_value =
            in_word(first) || matches!(first, '"' | ')' | ']' | '}' | '?') || (first.is_whitespace() || first == '/') && after_value;
        if in_word(first) {
            let (word, after) = rest.split_at(rest.find(|c: char| !in_word(c)).unwrap_or(rest.len()));
            let next = after.trim_start();
            if first.is_ascii_digit() {
                // `S { 0: a }` names a field by its number.
                if !is_plain_number(word, after) || next.starts_with([':', '&']) {
                    return true;
                }
                // The digit after a `.` is a part of it.
                let fraction = after.strip_prefix('.').filter(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
                rest = fraction.map_or(after, |rest| &rest[1..]);
                (before, joins) = ("", false);
                continue;
            }
            let is_call = next.starts_with('!') && !next.starts_with("!=");
            let tells = word.chars().all(|c| c == '_' || c.is_ascii_digit())
                || TELLING.contains(&word)
                || names.contains(&word)
                || WORDS.contains(&word)
                || is_of_numbers(word, next)
                // `ptr::null()`, and not the `null` of `json!`.
                || matches!(word, "null" | "null_mut") && next.starts_with(['(', ':'])
                || SyntaxKind::from_keyword(word, KEYWORDS).is_some() && !PLAIN.contains(&word)
                || whose(word) == Some(false)
                || is_call && !PLAIN_MACROS.contains(&word) && whose(word).is_none()
                // `r".."`, `b'a'`, `r#name`, `a = a` and `S { a: a }`.
                || after.starts_with(['"', '\'', '#'])
                || has_word(std::mem::take(&mut assigned), word)
                || joins && word == before;
            if tells {
                return true;
            }
            (before, joins, rest) = (word, false, after);
            continue;
        }
        rest = &rest[first.len_utf8()..];
        match first {
            '"' => match after_text(rest) {
                Some(after) => rest = after,
                None => return true,
            },
            '/' if rest.starts_with('/') => rest = rest.split_once('\n').map_or("", |(_, after)| after),
            '=' if rest.starts_with('=') => (rest, before) = (&rest[1..], ""),
            '=' if rest.starts_with('>') || assigns => return true,
            '=' => (assigned, joins, assigns) = (&piece[..piece.len() - rest.len() - 1], false, true),
            ':' if rest.starts_with(':') => (rest, before) = (&rest[1..], ""),
            ':' => joins = !before.is_empty(),
            ',' => (piece, assigned, before, joins, assigns) = (rest, "", "", false, false),
            '.' if rest.starts_with('.') => return true,
            // A sign, and not what takes one from another.
            '-' if rest.starts_with(|c: char| c.is_ascii_digit()) && before.is_empty() && !after_value => {}
            // A reference, and not what takes two numbers' bits or two conditions.
            '&' if !rest.starts_with(|c: char| c.is_whitespace() || c.is_ascii_digit() || matches!(c, '&' | '=')) => before = "",
            '*' | '%' if !rest.starts_with('=') => before = "",
            '!' | '<' | '>' if !rest.starts_with(first) => before = "",
            '(' | ')' | '[' | ']' | '{' | '}' | '?' | '.' | '$' => (before, joins) = ("", false),
            _ if first.is_whitespace() => {}
            _ => return true,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::may_tell;

    fn tells(text: &str) -> bool {
        may_tell(text, &["widget"], &|name| match name {
            "json" => Some(true),
            "mine" => Some(false),
            _ => None,
        })
    }

    #[test]
    fn names_texts_and_small_numbers_say_nothing() {
        for text in [
            r#"({ "a": 1, "b": [x.y, -1, 2.5], "c": null, "d": { "e": self.name.as_str() } })"#,
            r#"(target: "a", id = %self.id, count = xs.len(), ok = true, "a \"b\" {}", name)"#,
            "(a == b, \"{a:?}\", &x, *y, z as u32)",
            r#"({ "a": json!({}), "b": format!("{x}"), "c": vec![1, 2] })"#,
            "(a // because of 0x1F\n, b)",
            "(u32::from(b), std::cmp::max(a, b))",
            "(-1, [-1, 2], a == -1, \"b\": -1)",
            "(x.a = y.a, b = x.a, c = b.c)",
            "",
        ] {
            assert!(!tells(text), "{text}");
        }
    }

    /// Each has a finding by one of the lints that look into expansions, when a macro writes it as it is.
    #[test]
    fn what_a_lint_is_about_says_something() {
        for text in [
            "01",
            "0xAb",
            "12345",
            "1u32",
            "3.14",
            "1.0f32",
            "1_0",
            "x.0 & 1",
            "1 & x",
            "99 & x",
            "x & 99",
            "'a'..'z'",
            "x + 1 >= y",
            "x - 1 >= y",
            "a.len() -1 >= b",
            "a[0] -1 >= b",
            "a? -1 >= b",
            "x.0 -1 >= b",
            "a() // b\n -1 >= c",
            "a -1 >= b",
            "a || b",
            "a && b",
            "|x| x",
            "a = a",
            "x.a = x.a",
            "f, x.a.b = x.a.b",
            "x[a] = x[a]",
            "*a = *a",
            "a = b = c",
            "a += a + b",
            "a *= a * b",
            "S { a: a }",
            "S { 0: b }",
            "return",
            "unsafe { f() }",
            "let a = b;",
            "x.unwrap()",
            "x.expect(\"a\")",
            "panic!()",
            "dbg!(x)",
            "own!(x)",
            "r\"a\"",
            "r#\"a\"#",
            "\"\\033\"",
            "&'a u8",
            "#[allow(a)] b",
            "foo",
            "widget",
            "__1",
            "_",
            "A => b",
            "pub",
            "x @ y",
            "loop {}",
            "b'a'",
            "mine",
            "\"a\u{200b}b\"",
            "std::iter::Empty::<u8>::default()",
            "std::task::Wake",
            "union A { b: u8 }",
            "p == std::ptr::null()",
            "p == std::ptr::null_mut::<u8>()",
            "s.push_str(&format!(\"{x}\"))",
            "a <= u32::MAX as u64",
            "std::u32::EPSILON",
            "core :: f64::EPSILON",
            "u8::max_value()",
            "a == \"b\\0\".as_ptr()",
            "0 as *const u8",
            "write!(a, \"b\")",
        ] {
            assert!(tells(text), "{text}");
        }
    }
}
