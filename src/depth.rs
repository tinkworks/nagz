//! How deep a text's code can nest, so that no Rust code overflows the stack (#29).
//!
//! The parser, and the tree it makes, take some stack for each level of nesting, and `a.b().c()` or `a + b + c` nests as
//! deep as it is long. A crash is no answer, and neither is silence: so the work on a text runs on a stack made for its
//! nesting, and a text that would need too big a one isn't worked on, which a run reports.
//!
//! The nesting isn't known before the parse. What bounds it is known from a scan: each level takes a token, and those
//! that count are the ones in the groups (`(..)`, `[..]`, `{..}`) still open, since the last `;` or `,` in each, or since
//! the last `{..}` that what comes next can't go on from.
//!
//! That holds for code. In a text that no Rust parser accepts, the parser may take any token for part of what came
//! before, so thousands of copies of one nonsense line can nest deeper than the scan says, such as 5,000 of
//! `> ; *{} < break a{}` in a function: the process then aborts (SIGABRT), which no run takes for success.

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

/// `work`, which parses `text` and looks at the tree, on a stack that has room for its nesting. `None`, and no work, when
/// the text may nest too deep.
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

/// A group that is open.
#[derive(Default)]
struct Group {
    /// Its closing delimiter.
    close: u8,
    /// The tokens in it since what came before was over.
    tokens: usize,
    /// Those of the groups in it that may not be over where they seem to be.
    kept: usize,
    /// How many `<` among them no `>` has closed.
    angles: usize,
    /// Whether one of them is a `|`, which may open a closure's parameters.
    bars: bool,
    /// Whether one of them may open a list that isn't a group (`<a, b>` and `|a, b|`), where a comma ends nothing.
    listed: bool,
    /// Whether the last thing in it is a `{..}`.
    braced: bool,
    /// The first character of the last token in it.
    last: u8,
    /// Whether the last thing in it is a `#` or a `#!`.
    pound: bool,
    /// It is an attribute's `[..]`.
    attribute: bool,
    /// Whether the last thing in it needs more, for which the parser may take a `;`, a `,` or the closing delimiter.
    unfinished: bool,
    /// Whether one of them is an `impl` whose `for` hasn't come.
    implements: bool,
    /// What comes after a pattern, of a `for` or a `let`, until it has come: the parser goes on from the braces without.
    awaits: Option<&'static [u8]>,
}

impl Group {
    fn new(close: u8) -> Group {
        Group { close, ..Group::default() }
    }
}

/// No less than the levels that the code in `text` nests; for a text that isn't Rust it may be less.
fn bound(text: &str) -> usize {
    starts(text).into_iter().map(|at| scan(&text.as_bytes()[at..])).max().unwrap_or(0)
}

/// Where the code may start: at the start, or after a `#!` line and a script's `---` block, whose text is no code.
fn starts(text: &str) -> Vec<usize> {
    let line = |from: usize| text[from..].find('\n').map_or(text.len(), |n| from + n + 1);
    let mut out = vec![0];
    if text.starts_with("#!") {
        out.push(line(0));
    }
    let from = out[out.len() - 1];
    let block = text[from..].trim_start();
    let fence = &block[..block.bytes().take_while(|&b| b == b'-').count()];
    if fence.len() > 2
        && let Some(end) = block.find(&format!("\n{fence}"))
    {
        out.push(line(text.len() - block.len() + end + 1));
    }
    out
}

fn scan(bytes: &[u8]) -> usize {
    // The file's own group, which nothing closes: a space doesn't get that far.
    let mut open = vec![Group::new(b' ')];
    let (mut now, mut most, mut i) = (0usize, 0usize, 0usize);
    while i < bytes.len() {
        let byte = bytes[i];
        let space = blank(bytes, i);
        if space > 0 {
            i += space;
            continue;
        }
        if byte == b'/' && matches!(bytes.get(i + 1), Some(b'/' | b'*')) {
            i = after_comment(bytes, i);
            continue;
        }
        let Some(group) = open.last_mut() else { break };
        if byte == group.close {
            let Group { tokens, kept, attribute, .. } = *group;
            // `{ a, .. }` and `a::{*}` are whole.
            let unfinished = group.unfinished && !matches!(group.last, b'.' | b'*');
            open.pop();
            if let Some(around) = open.last_mut() {
                (around.braced, around.unfinished) = (byte == b'}' && !unfinished, unfinished || attribute);
                // Then the parser may take the delimiter for what is missing, and the group goes on.
                if unfinished {
                    around.kept += tokens + kept;
                } else {
                    now -= tokens + kept;
                }
            }
            i += 1;
            continue;
        }
        let ends = !group.unfinished && group.awaits.is_none() && (byte == b';' || (byte == b',' && !group.listed));
        // What comes after isn't in what came before.
        if ends || (group.braced && group.angles == 0 && !group.bars && group.awaits.is_none() && starts_anew(bytes, i)) {
            now -= group.tokens;
            *group = Group { kept: group.kept, attribute: group.attribute, ..Group::new(group.close) };
        }
        if ends {
            i += 1;
            continue;
        }
        group.braced = false;
        group.tokens += 1;
        now += 1;
        most = most.max(now);
        let end = match byte {
            b'"' => after_string(bytes, i),
            b'\'' => after_quote(bytes, i),
            _ if in_a_name(byte) => after_name(bytes, i),
            _ => i + 1,
        };
        // The end of `->` or `=>`.
        let arrow = i > 0 && matches!(bytes[i - 1], b'-' | b'=');
        let token = bytes.get(i..end).unwrap_or_default();
        let attribute = byte == b'[' && group.pound;
        group.pound = byte == b'#' || (group.pound && byte == b'!');
        group.unfinished = needs_more(token) || (byte == b'>' && (group.angles == 0 || arrow || group.unfinished));
        group.last = byte;
        match token {
            b"impl" => group.implements = true,
            // `for<'a> fn(&'a T)` is a type.
            b"for" if bytes.get(end) == Some(&b'<') => {}
            b"for" if !std::mem::take(&mut group.implements) => group.awaits = Some(b"in"),
            b"let" => group.awaits = Some(b"="),
            _ if group.awaits == Some(token) => group.awaits = None,
            _ => {}
        }
        match byte {
            b'<' => (group.angles, group.listed) = (group.angles + 1, true),
            b'>' if !arrow => group.angles = group.angles.saturating_sub(1),
            b'|' => (group.bars, group.listed) = (true, true),
            b'(' => open.push(Group::new(b')')),
            b'[' => open.push(Group { attribute, ..Group::new(b']') }),
            b'{' => open.push(Group::new(b'}')),
            _ => {}
        }
        i = end;
    }
    most
}

/// Is the token at `i`, after a `{..}` and outside every `<..>` and `|..|`, in nothing that the braces end: the next
/// item, statement or arm? An operator goes on from the braces, and so do a few keywords.
fn starts_anew(bytes: &[u8], i: usize) -> bool {
    match bytes[i] {
        b'#' | b'"' | b'\'' => true,
        byte if byte.is_ascii_alphanumeric() || byte == b'_' => {
            !matches!(&bytes[i..after_name(bytes, i)], b"as" | b"else" | b"in" | b"where")
        }
        _ => false,
    }
}

/// Is `token` an operator, or a keyword that something must follow?
fn needs_more(token: &[u8]) -> bool {
    match token {
        // A lifetime, or a character.
        [b'\'', .., last] => *last != b'\'',
        [b'_' | b'"' | b'>' | b'?', ..] => false,
        [byte, ..] if byte.is_ascii_punctuation() => true,
        _ => matches!(
            token,
            b"as"
                | b"async"
                | b"const"
                | b"dyn"
                | b"else"
                | b"enum"
                | b"extern"
                | b"fn"
                | b"for"
                | b"if"
                | b"impl"
                | b"in"
                | b"let"
                | b"loop"
                | b"match"
                | b"mod"
                | b"move"
                | b"mut"
                | b"pub"
                | b"ref"
                | b"static"
                | b"struct"
                | b"trait"
                | b"type"
                | b"unsafe"
                | b"use"
                | b"where"
                | b"while"
        ),
    }
}

/// How long the white space at `i` is, as rustc's lexer has it: one character, or 0 for none.
fn blank(bytes: &[u8], i: usize) -> usize {
    match bytes[i..] {
        [b'\t'..=b'\r' | b' ', ..] => 1,
        [0xC2, 0x85, ..] => 2,
        [0xE2, 0x80, 0x8E | 0x8F | 0xA8 | 0xA9, ..] => 3,
        _ => 0,
    }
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
    let end = (i..bytes.len()).find(|&n| !in_a_name(bytes[n]) || blank(bytes, n) > 0).unwrap_or(bytes.len());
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
    use ra_ap_syntax::{AstNode, WalkEvent};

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
            // Siblings, and what goes on from the braces.
            ("fn a() {} fn b() {} #[c] fn d() {}", 6),
            ("A => {} \"b\" => {} 1 => {} _ => {}", 4),
            ("a {} + a {} as b {} else {} where {} in {}", 14),
            ("V<{} fn V<{} fn", 8),
            ("V<a> {} fn", 5),
            ("f() -> V<{} a", 8),
            ("|a {} b {} c", 6),
            ("a\u{2028}a\u{85}a\u{b}a", 4),
            ("#!/bin/x \"\na b c d e", 7),
            ("#![a(b c d)]\ne", 8),
            ("#!x\n\n---y\n\"\n---\na b c d e", 8),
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

    /// The levels of the tree of `text`.
    fn levels(text: &str) -> usize {
        let (mut now, mut most) = (0usize, 0);
        for event in tree(text).syntax().preorder() {
            match event {
                WalkEvent::Enter(_) => now += 1,
                WalkEvent::Leave(_) => now -= 1,
            }
            most = most.max(now);
        }
        most
    }

    /// Short texts, each many times over: whatever nests more for each time is in the bound.
    #[test]
    fn nothing_that_repeats_nests_deeper_than_the_bound() {
        let parts = "{} {} {} S{} { } ( ) [ ] < > | , ; : :: = => -> + - ! & * . .. ? #[a] # @ 1 \"s\" 'a a T V< V::< as async \
                     break const dyn else enum extern fn for for< if impl in let loop m! macro_rules! match mod move mut pub ref \
                     return static struct trait type unsafe use where while";
        let parts: Vec<&str> = parts.split(' ').collect();
        let mut seed = 1usize;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        // What 1,200,000 random ones found, where the parser takes a delimiter for something else.
        let found = [
            "; = -",
            "S {} for &",
            "for S {} in",
            "let S {} match match",
            "let S {} ; ..",
            "# } T { [ ] loop static",
            "#[a] ; *",
            "> ; | V< ..",
            "for let 'a ; <",
            "{ 'a # } fn {} a async",
            "; impl ( V::< : for< )",
            "async | # T mut ; =",
        ];
        let random = (0..1_500).map(|_| (0..2 + next(7)).map(|_| parts[next(parts.len())]).collect::<Vec<_>>().join(" "));
        for unit in found.map(str::to_string).into_iter().chain(random) {
            for before in ["", "fn f() { ", "type A = ", "m!( "] {
                let text = |n: usize| format!("{before}{}", format!("{unit} ").repeat(n));
                let (few, many) = (text(10), text(40));
                let (deeper, more) = (levels(&many).saturating_sub(levels(&few)), bound(&many) - bound(&few));
                // A token nests a few nodes: a name in an expression is four.
                assert!(deeper <= more * 8, "{before}{unit}: {deeper} levels more, {more} tokens");
            }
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
