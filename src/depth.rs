//! How deep a text's code can nest, so that no file overflows the stack (#29).
//!
//! The parser, and the tree it makes, take some stack for each level of nesting, and `a.b().c()` or `a + b + c` nests as
//! deep as it is long. A crash is no answer, and neither is silence: so the work on a text runs on a stack that its
//! nesting can't fill, and a text that would need too big a one isn't worked on, which a run reports.
//!
//! The nesting isn't known before the parse. What bounds it is known from a scan: each level takes a token, and those
//! that count are the ones in the groups (`(..)`, `[..]`, `{..}`) still open, since the last `;` or `,` in each.

use ra_ap_syntax::{Edition, Parse, SourceFile};
use std::cell::Cell;
use std::thread;

/// The most tokens that may nest. Of the 80,686 files of published crates on the machine this was written on, the one
/// with the most (ash 0.38's `definitions.rs`) has 58,571 by [`bound`], and all but 1 in 10,000 have under 18,200.
pub(crate) const MOST: usize = 64_000;

/// What a level takes of the stack, at most, with room to spare: see the test `the_deepest_code_fits`.
const PER_TOKEN: usize = if cfg!(debug_assertions) { 24 << 10 } else { 3 << 10 };

/// How many tokens' nesting any thread has room for: the smallest stack, of those this runs on, is 2 MiB.
const ANYWHERE: usize = (3 << 19) / PER_TOKEN;

/// What is left for everything that isn't nesting.
const REST: usize = 1 << 20;

/// How many tokens' nesting the parser crate has room for where it drops a tree: on a thread of its own, whose stack
/// is 2 MiB whatever this does.
const DROPPED: usize = ANYWHERE * 2;

thread_local! {
    /// Whether this thread works on a text that nests deeper than [`DROPPED`].
    static KEEPS: Cell<bool> = const { Cell::new(false) };
}

/// The tree of `text`, a file's in edition 2024. Only inside a [`within`].
pub(crate) fn tree(text: &str) -> SourceFile {
    let parse = SourceFile::parse(text, Edition::Edition2024);
    let tree = parse.tree();
    done_with(parse);
    tree
}

/// Drop `parse`, or leave its memory for the end of the process when dropping it would overflow a stack: that takes
/// code such as no one writes, and the parser crate keeps the trees of a run that long anyway.
pub(crate) fn done_with(parse: Parse<SourceFile>) {
    if KEEPS.get() {
        std::mem::forget(parse);
    }
}

/// `work`, which parses `text` and looks at the tree, on a stack that it can't overflow. `None`, and no work, when the
/// text may nest too deep.
pub(crate) fn within<R: Send>(text: &str, work: impl FnOnce() -> R + Send) -> Option<R> {
    let deepest = bound(text);
    if deepest <= ANYWHERE {
        return Some(work());
    }
    if deepest > MOST {
        return None;
    }
    // The system gives memory to the part of a stack that is used, so one too many costs a thread's start alone.
    let stack = deepest * PER_TOKEN + REST;
    let work = move || {
        KEEPS.set(deepest > DROPPED);
        work()
    };
    thread::scope(|scope| {
        let worker = thread::Builder::new().stack_size(stack).spawn_scoped(scope, work).ok()?;
        match worker.join() {
            Ok(done) => Some(done),
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

/// A group that is open: its closing delimiter, the tokens in it since what came before was over, and whether one of
/// them may open a list that isn't a group (`<a, b>` and `|a, b|`), where a comma ends nothing.
struct Group {
    close: u8,
    tokens: usize,
    listed: bool,
}

/// No less than the levels that the code in `text` nests.
fn bound(text: &str) -> usize {
    let bytes = text.as_bytes();
    let at = |i: usize| bytes.get(i).copied().unwrap_or(0);
    // The file's own group, which nothing closes: a space doesn't get that far.
    let mut open = vec![Group { close: b' ', tokens: 0, listed: false }];
    let (mut now, mut most, mut i) = (0usize, 0usize, 0usize);
    while i < bytes.len() {
        let byte = bytes[i];
        if byte.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if byte == b'/' && matches!(at(i + 1), b'/' | b'*') {
            i = after_comment(bytes, i);
            continue;
        }
        let Some(group) = open.last_mut() else { break };
        if byte == group.close {
            now -= group.tokens;
            open.pop();
            i += 1;
            continue;
        }
        // What comes after isn't in what came before.
        if byte == b';' || (byte == b',' && !group.listed) {
            now -= group.tokens;
            (group.tokens, group.listed) = (0, false);
            i += 1;
            continue;
        }
        group.tokens += 1;
        now += 1;
        most = most.max(now);
        i = match byte {
            b'"' => after_string(bytes, i),
            b'\'' => after_quote(bytes, i),
            _ if in_a_name(byte) => after_name(bytes, i),
            _ => i + 1,
        };
        match byte {
            b'<' | b'|' => group.listed = true,
            b'(' => open.push(Group { close: b')', tokens: 0, listed: false }),
            b'[' => open.push(Group { close: b']', tokens: 0, listed: false }),
            b'{' => open.push(Group { close: b'}', tokens: 0, listed: false }),
            _ => {}
        }
    }
    most
}

fn in_a_name(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || !byte.is_ascii()
}

/// The end of the comment that starts at `i`: a block comment holds others.
fn after_comment(bytes: &[u8], mut i: usize) -> usize {
    if bytes[i + 1] == b'/' {
        return bytes[i..].iter().position(|&b| b == b'\n').map_or(bytes.len(), |n| i + n);
    }
    let mut depth = 0usize;
    while i < bytes.len() {
        match bytes.get(i..i + 2) {
            Some(b"/*") => (depth, i) = (depth + 1, i + 2),
            Some(b"*/") => (depth, i) = (depth - 1, i + 2),
            _ => i += 1,
        }
        if depth == 0 {
            break;
        }
    }
    i
}

/// The end of the string whose quote is at `i`.
fn after_string(bytes: &[u8], mut i: usize) -> usize {
    i += 1;
    while i < bytes.len() && bytes[i] != b'"' {
        i += if bytes[i] == b'\\' { 2 } else { 1 };
    }
    i + 1
}

/// The end of the character or the lifetime whose quote is at `i`, as rustc's lexer has it.
fn after_quote(bytes: &[u8], i: usize) -> usize {
    let at = |i: usize| bytes.get(i).copied().unwrap_or(0);
    // A character may take several bytes.
    let next = (i + 2..bytes.len()).find(|&n| bytes[n] & 0xC0 != 0x80).unwrap_or(bytes.len());
    if at(next) == b'\'' && at(i + 1) != b'\\' {
        return next + 1;
    }
    if in_a_name(at(i + 1)) {
        let end = after_name(bytes, i + 1);
        return if at(end) == b'\'' { end + 1 } else { end };
    }
    let mut end = i + 1;
    loop {
        match at(end) {
            b'\'' => return end + 1,
            b'/' => return end,
            b'\n' if at(end + 1) != b'\'' => return end,
            b'\\' => end += 2,
            _ => end += 1,
        }
        if end >= bytes.len() {
            return bytes.len();
        }
    }
}

/// The end of the name, number or raw string that starts at `i`.
fn after_name(bytes: &[u8], i: usize) -> usize {
    let end = bytes[i..].iter().position(|&b| !in_a_name(b)).map_or(bytes.len(), |n| i + n);
    if !matches!(&bytes[i..end], b"r" | b"br" | b"cr") {
        return end;
    }
    let hashes = bytes[end..].iter().take_while(|&&b| b == b'#').count();
    if bytes.get(end + hashes) != Some(&b'"') {
        return end;
    }
    let mut close = vec![b'#'; hashes + 1];
    close[0] = b'"';
    let from = end + hashes + 1;
    // No `windows`: a file of raw strings is read once.
    let mut at = from;
    while at < bytes.len() {
        if bytes[at] == b'"' && bytes[at..].starts_with(&close) {
            return at + close.len();
        }
        at += 1;
    }
    bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, Level, Lint, lint_source};

    #[test]
    fn what_is_open_counts_and_what_is_over_does_not() {
        for (text, want) in [
            ("", 0),
            ("a b c", 3),
            ("a; b; c d;", 2),
            ("f(a, b c, d)", 4),
            ("{ a; { b; c d } e }", 4),
            ("V<a, V<b, c", 9),
            ("|a, b| c", 6),
            ("// a b c\na /* b /* c */ d */ b", 2),
            ("\"a ( \\\" ( \" b", 2),
            ("r#\"a \" ( \"# b", 2),
            ("r#a b", 4),
            ("'(' '\\'' 'a' '\u{e9}' 'b", 5),
            ("br\"\\\" ( (", 3),
        ] {
            assert_eq!(bound(text), want, "{text}");
        }
    }

    #[test]
    fn no_text_makes_the_scan_panic() {
        let parts = ["'", "\"", "\\", "r#", "/*", "*/", "//", "\n", "(", ")", "}", ";", ",", "|", "\u{e9}", "a", " "];
        let mut seed = 1usize;
        for _ in 0..20_000 {
            let text: String = (0..8)
                .map(|_| {
                    seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                    parts[(seed >> 33) % parts.len()]
                })
                .collect();
            let _ = bound(&text);
        }
    }

    /// Every way to nest that takes the most stack for a token, a little below what is refused and above it.
    #[test]
    fn the_deepest_code_fits() {
        let mut config = Config::default();
        for &lint in Lint::ALL {
            config.set(lint, Level::Warn);
        }
        // Each is past what any thread has room for. The parser's time grows with the square of the nesting.
        let n = 2_000;
        for (before, link, after, close) in [
            ("fn f() {", "!", "x.unwrap();}", ""),
            ("fn f() {", "{", "x.unwrap()", "}"),
            ("fn f() {", "match ", "x.unwrap();}", ""),
            ("fn f() {", "return ", "x.unwrap();}", ""),
            ("fn f() {a", ".b()", ".unwrap();}", ""),
            ("fn f() {id!(", "!", "x.unwrap());}", ""),
            ("fn f() {id!(a", ".b()", ".unwrap());}", ""),
            ("type A = ", "V<", "u", ">"),
            ("", "mod a{", "pub unsafe fn f() {}", "}"),
        ] {
            let text = format!("{before}{}{after}{}", link.repeat(n), close.repeat(n));
            let _ = within(&text, || lint_source(&text, &config)).expect("within the bound");
        }
        assert!(within(&format!("fn f() {{ {}x; }}", "!".repeat(MOST)), || ()).is_none());
    }
}
