//! `needless_doctest_main`, `test_attr_in_doctest` and `doc_suspicious_footnotes`, ported from clippy 1.100.1's
//! `doc/mod.rs` (`check_attrs` and `check_doc`), `doc/needless_doctest_main.rs`, `doc/test_attr_in_doctest.rs` and
//! `doc/doc_suspicious_footnotes.rs`: what is in the markdown of an item's docs.

use super::fragments::Fragment;
use crate::Lint;
use pulldown_cmark::{BrokenLink, CodeBlockKind, CowStr, Event, Options, Parser, Tag, TagEnd};
use ra_ap_rustc_lexer::{FrontmatterAllowed, TokenKind, tokenize};
use std::ops::Range;

/// rustdoc's `main_body_opts`, without smart punctuation, as clippy has them.
pub(super) const OPTIONS: Options =
    Options::ENABLE_TABLES.union(Options::ENABLE_FOOTNOTES).union(Options::ENABLE_STRIKETHROUGH).union(Options::ENABLE_TASKLISTS);

/// What the markdown says, as the place where it is in the file and the lint.
pub(super) struct Found {
    pub(super) lint: Lint,
    pub(super) range: Range<usize>,
    pub(super) message: &'static str,
}

/// What a code block's language says of it.
#[derive(Clone, Copy)]
struct CodeTags {
    no_run: bool,
    ignore: bool,
    compile_fail: bool,
    test_harness: bool,
    rust: bool,
}

impl CodeTags {
    /// rustdoc's `LangString::parse`, as clippy has it.
    fn parse(lang: &str) -> CodeTags {
        let mut tags = CodeTags { no_run: false, ignore: false, compile_fail: false, test_harness: false, rust: true };
        let (mut seen_rust_tags, mut seen_other_tags) = (false, false);
        for item in lang.split([',', ' ', '\t']) {
            match item.trim() {
                "" => {}
                "rust" => {
                    tags.rust = true;
                    seen_rust_tags = true;
                }
                "ignore" => {
                    tags.ignore = true;
                    seen_rust_tags = !seen_other_tags;
                }
                "no_run" => {
                    tags.no_run = true;
                    seen_rust_tags = !seen_other_tags;
                }
                "should_panic" => seen_rust_tags = !seen_other_tags,
                "compile_fail" => {
                    tags.compile_fail = true;
                    seen_rust_tags = !seen_other_tags || seen_rust_tags;
                }
                "test_harness" => {
                    tags.test_harness = true;
                    seen_rust_tags = !seen_other_tags || seen_rust_tags;
                }
                "standalone_crate" => seen_rust_tags = !seen_other_tags || seen_rust_tags,
                item if item.starts_with("ignore-") => seen_rust_tags = true,
                item if item.starts_with("edition") => {}
                _ => seen_other_tags = true,
            }
        }
        tags.rust &= seen_rust_tags || !seen_other_tags;
        tags
    }
}

/// The findings in `doc`, whose pieces are `fragments`; `place` gives the place of a range of it in the file.
pub(super) fn check(doc: &str, fragments: &[Fragment], place: &dyn Fn(&Range<usize>) -> Option<usize>) -> Vec<(usize, Found)> {
    // Each of the three needs one of these in the text.
    if !(doc.contains("main") || doc.contains("#[test]") || doc.contains("[^")) {
        return Vec::new();
    }
    let mut fake = |_: BrokenLink<'_>| Some((CowStr::from("fake"), CowStr::from("fake")));
    let mut out = Vec::new();
    let (mut code, mut in_link, mut ticks_unbalanced): (Option<CodeTags>, Option<CowStr<'_>>, bool) = (None, None, false);
    for (event, range) in Parser::new_with_broken_link_callback(doc, OPTIONS, Some(&mut fake)).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                code = Some(match kind {
                    CodeBlockKind::Indented => CodeTags::parse(""),
                    CodeBlockKind::Fenced(lang) => CodeTags::parse(&lang),
                });
            }
            Event::End(TagEnd::CodeBlock) => code = None,
            Event::Start(Tag::Link { dest_url, .. }) => in_link = Some(dest_url),
            Event::End(TagEnd::Link) => in_link = None,
            Event::Start(Tag::Heading { .. } | Tag::Paragraph | Tag::Item) => ticks_unbalanced = false,
            Event::Text(text) => {
                ticks_unbalanced |= text.contains('`')
                    && code.is_none()
                    && doc[range.clone()]
                        .bytes()
                        .enumerate()
                        .any(|(i, c)| c == b'`' && (range.start + i == 0 || doc.as_bytes().get(range.start + i - 1) != Some(&b'\\')));
                if Some(&text) == in_link.as_ref() || ticks_unbalanced {
                    continue;
                }
                if let Some(tags) = code {
                    if tags.rust && !tags.compile_fail && !tags.ignore {
                        let found = needless_main(&text, range.start).into_iter();
                        let found = found.chain(if tags.no_run || tags.test_harness { None } else { test_attr(&text, range.start) });
                        // Where the range is in the file is what clippy needs to point at: with none it is silent.
                        out.extend(found.filter_map(|found| Some((place(&found.range)?, found))));
                    }
                } else if !in_link.as_deref().is_some_and(is_web_url) {
                    // The text of a link to a web page isn't looked at.
                    for found in footnotes(doc, &range) {
                        if let Some(at) = place(&found.range).or_else(|| piece_at(found.range.start, fragments)) {
                            out.push((at, found));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Where the piece of the docs that `at` is in starts in the file: where a footnote is, when its place isn't known.
fn piece_at(at: usize, fragments: &[Fragment]) -> Option<usize> {
    let mut position = 0;
    let mut found = fragments.last();
    for fragment in fragments {
        if at >= position && at < position + fragment.len {
            found = Some(fragment);
            break;
        }
        position += fragment.len;
    }
    found.map(|f| f.span.start)
}

/// Does the link go to a web page? `Url::parse` agrees for all but a link that isn't a URL, which is left alone here too.
fn is_web_url(link: &str) -> bool {
    let lower = link.get(..8).map_or_else(|| link.to_ascii_lowercase(), str::to_ascii_lowercase);
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// The tokens of `text` that clippy looks at, with where each is.
fn tokens(text: &str) -> impl Iterator<Item = (TokenKind, &str, Range<usize>)> {
    let mut at = 0;
    tokenize(text, FrontmatterAllowed::No).map(move |token| {
        let range = at..at + token.len as usize;
        at = range.end;
        (token.kind, &text[range.clone()], range)
    })
}

/// `fn main() { .. }` and nothing else in a code block.
fn needless_main(text: &str, offset: usize) -> Option<Found> {
    if !text.contains("main") {
        return None;
    }
    let mut tokens = tokens(text)
        .filter(|(kind, ..)| !matches!(kind, TokenKind::Whitespace | TokenKind::BlockComment { .. } | TokenKind::LineComment { .. }));
    let (TokenKind::Ident, "fn", fn_span) = tokens.next()? else { return None };
    let (TokenKind::Ident, "main", main_span) = tokens.next()? else { return None };
    let (TokenKind::OpenParen, ..) = tokens.next()? else { return None };
    let (TokenKind::CloseParen, ..) = tokens.next()? else { return None };
    let mut next = || tokens.next().map_or(TokenKind::Whitespace, |(kind, ..)| kind);
    let returns_unit = match next() {
        TokenKind::OpenBrace => true,
        TokenKind::Minus => {
            next() == TokenKind::Gt && next() == TokenKind::OpenParen && next() == TokenKind::CloseParen && next() == TokenKind::OpenBrace
        }
        _ => false,
    };
    if !returns_unit {
        return None;
    }
    let mut depth = 1;
    for (kind, ..) in &mut tokens {
        match kind {
            TokenKind::OpenBrace => depth += 1,
            TokenKind::CloseBrace => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
    }
    tokens.next().is_none().then(|| Found {
        lint: Lint::NeedlessDoctestMain,
        range: fn_span.start + offset..main_span.end + offset,
        message: "needless `fn main` in doctest",
    })
}

/// `#[test]` in a code block.
fn test_attr(text: &str, offset: usize) -> Option<Found> {
    if !text.contains("#[test]") {
        return None;
    }
    let mut tokens = tokens(text).filter(|(kind, ..)| *kind != TokenKind::Whitespace);
    let mut first = None;
    while let Some(token) = tokens.next() {
        if let (TokenKind::Pound, _, pound) = token
            && let Some((TokenKind::OpenBracket, ..)) = tokens.next()
            && let Some((TokenKind::Ident, "test", _)) = tokens.next()
            && let Some((TokenKind::CloseBracket, _, close)) = tokens.next()
        {
            first.get_or_insert(pound.start + offset..close.end + offset);
        }
    }
    first.map(|range| Found { lint: Lint::TestAttrInDoctest, range, message: "unit tests in doctest are not executed" })
}

/// `[^1]` in text, where the footnote it names isn't defined.
fn footnotes(doc: &str, range: &Range<usize>) -> Vec<Found> {
    let bytes = doc.as_bytes();
    let mut out = Vec::new();
    for (i, byte) in doc[range.clone()].bytes().enumerate() {
        let start = i + range.start;
        if byte == b'['
            && bytes.get(start + 1) == Some(&b'^')
            && let Some(end) = numbers_up_to_brace(doc, start + 2)
            && bytes.get(end) != Some(&b':')
            && start.checked_sub(1).and_then(|before| bytes.get(before)) != Some(&b'\\')
        {
            out.push(Found {
                lint: Lint::DocSuspiciousFootnotes,
                range: start..end,
                message: "looks like a footnote ref, but has no matching footnote",
            });
        }
    }
    out
}

fn numbers_up_to_brace(text: &str, from: usize) -> Option<usize> {
    for (j, c) in text.as_bytes().get(from..)?.iter().copied().enumerate().take(64) {
        if c == b']' && j != 0 {
            return Some(from + j + 1);
        }
        if !c.is_ascii_digit() {
            break;
        }
    }
    None
}
