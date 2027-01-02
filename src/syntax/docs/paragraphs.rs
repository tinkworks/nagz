//! `doc_link_code` and `doc_paragraphs_missing_punctuation`, ported from clippy's `doc/mod.rs` (`check_for_code_clusters`) and
//! `doc/doc_paragraphs_missing_punctuation.rs` at its `rust-1.100.0` tag. Each reads the markdown once more, as in clippy, so only
//! where something turns it on.

use super::doctests::OPTIONS;
use pulldown_cmark::{BrokenLink, CowStr, Event, Parser, Tag, TagEnd};
use std::ops::Range;

/// The groups of code beside code, one of them a link, in `doc`.
pub(super) fn code_beside_a_link(doc: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    // A link without code can't be in one.
    if !(doc.contains('`') && doc.contains('[')) {
        return out;
    }
    let mut fake = |_: BrokenLink<'_>| Some((CowStr::from("fake"), CowStr::from("fake")));
    let mut events = Parser::new_with_broken_link_callback(doc, OPTIONS, Some(&mut fake)).into_offset_iter().peekable();
    // Where the group starts, where it ends once it has two, and whether one is a link.
    let (mut start, mut end, mut has_link) = (None, None, false);
    while let Some((event, range)) = events.next() {
        let is_link = matches!(event, Event::Start(Tag::Link { .. })) && matches!(events.peek(), Some((Event::Code(_), _)));
        if is_link || matches!(event, Event::Code(_)) {
            if start.is_some() {
                end = Some(range.end);
            } else {
                start = Some(range.start);
            }
            if is_link {
                has_link = true;
                // The code in the link is the link's.
                events.next();
            }
        } else if !matches!(event, Event::End(TagEnd::Link)) {
            if let (Some(start), Some(end), true) = (start, end, has_link) {
                out.push(start..end);
            }
            (start, end, has_link) = (None, None, false);
        }
    }
    out
}

/// Where the paragraphs of `doc` end that have no punctuation there.
pub(super) fn unpunctuated(doc: &str) -> Vec<usize> {
    // Inside a heading, a table, a list and the like nothing is asked.
    let mut left_alone = 0_usize;
    let mut out = Vec::new();
    let mut open = None;
    let (mut just_found, mut after_image) = (false, false);
    for (event, range) in Parser::new_ext(doc, OPTIONS).into_offset_iter() {
        let last_found = std::mem::take(&mut just_found);
        let last_image = std::mem::take(&mut after_image);
        match event {
            Event::Start(Tag::FootnoteDefinition(_) | Tag::Heading { .. } | Tag::HtmlBlock | Tag::Table(_)) => left_alone += 1,
            Event::Start(Tag::CodeBlock(_) | Tag::List(_)) => {
                left_alone += 1;
                // The paragraph before leads to it.
                if last_found {
                    out.pop();
                }
            }
            Event::End(TagEnd::FootnoteDefinition) => left_alone = left_alone.saturating_sub(1),
            Event::End(TagEnd::CodeBlock | TagEnd::Heading(_) | TagEnd::HtmlBlock | TagEnd::List(_) | TagEnd::Table) => {
                left_alone = left_alone.saturating_sub(1);
                open = None;
            }
            Event::InlineHtml(_) | Event::Start(Tag::Image { .. }) => open = None,
            Event::End(TagEnd::Image) => {
                after_image = true;
                open = None;
            }
            Event::End(TagEnd::Paragraph) => {
                if let Some(at) = open {
                    out.push(at);
                    just_found = true;
                }
            }
            Event::Code(_) | Event::Start(Tag::Link { .. }) | Event::End(TagEnd::Link) if left_alone == 0 && !range.is_empty() => {
                let ended = without_symbols(&doc[..range.end]).ends_with(MARKS) || last_image;
                open = (!ended).then_some(range.end);
            }
            Event::Text(_) if left_alone == 0 && !range.is_empty() => {
                let text = without_symbols(&doc[..range.end]);
                let inside = text.strip_suffix([')', '"']).unwrap_or(text);
                open = (!text.ends_with(MARKS) && !inside.ends_with(MARKS)).then_some(range.end);
            }
            _ => {}
        }
    }
    out
}

/// What may end a paragraph. A colon leads to a list or a table.
const MARKS: [char; 5] = ['.', '?', '!', '…', ':'];

/// `text` without the space and the emoji at its end.
fn without_symbols(text: &str) -> &str {
    text.trim_end_matches(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '\u{1F300}'..='\u{1F5FF}'
                    | '\u{1F600}'..='\u{1F64F}'
                    | '\u{1F900}'..='\u{1F9FF}'
                    | '\u{2700}'..='\u{27BF}'
                    | '\u{1FA70}'..='\u{1FAFF}'
                    | '\u{1F680}'..='\u{1F6FF}'
                    | '\u{2600}'..='\u{26FF}'
                    | '\u{FE00}'..='\u{FE0F}'
            )
    })
}

#[cfg(test)]
mod tests {
    use crate::Lint;
    use crate::syntax::tests::places;

    // The places in these tests are clippy 1.100.1's (2026-12-26).

    /// The lint's places in the docs `docs` of a struct.
    fn of(lint: Lint, docs: &str) -> Vec<(u32, u32)> {
        places(lint, &format!("{docs}\npub struct S;\n"))
    }

    #[test]
    fn code_beside_a_link_with_code_is_found_at_the_first_of_them() {
        let found = |docs: &str| of(Lint::DocLinkCode, docs);
        assert_eq!(found("/// [`Vec`]`<u8>` is a list."), [(1, 5)]);
        assert_eq!(found("/// A `Vec<`[`u8`](u8)`>`, and [`String`]`s`."), [(1, 7), (1, 32)]);
        assert_eq!(found("/** `a`[`u8`] */"), [(1, 5)]);
        assert_eq!(found("#[doc = \"`a`[`u8`]\"]"), [(1, 10)]);
        // Since 1.101.0 what another of them says doesn't matter, and what its own says twice still does.
        let doc = "#[doc = \"`a`[`u8`]\"]";
        assert_eq!(found(&format!("{doc}\n{doc}")), [(1, 10), (2, 10)]);
        assert_eq!(found(&format!("/// `a`[`u8`]\n///\n{doc}")), [(1, 5), (3, 10)]);
        assert_eq!(found(&format!("#[doc = \"`a`[`u8`] `a`[`u8`]\"]\n{doc}")), [(2, 10)]);
        for docs in ["/// `a`[u8]`b`", "/// `a` [`u8`]", "/// [`a`][`b`]", "/// [`a`]", "/// ```text\n/// `a`[`b`]\n/// ```"] {
            assert_eq!(found(docs), [], "{docs}");
        }
    }

    #[test]
    fn a_paragraph_without_a_mark_at_its_end_is_found_there() {
        let found = |docs: &str| of(Lint::DocParagraphsMissingPunctuation, docs);
        assert_eq!(found("/// a\n///\n/// b.\n///\n/// c,\n/// d"), [(1, 6), (6, 6)]);
        assert_eq!(found("/// `a`\n///\n/// [a](b)\n///\n/// a (b)\n///\n/// \"a\""), [(1, 8), (3, 11), (5, 10), (7, 8)]);
        // The mark that code ends with is in the code.
        assert_eq!(found("/// `a.`"), [(1, 9)]);
        assert_eq!(found("/**\n * é\n */"), [(2, 5)]);
        assert_eq!(found("#[doc(hidden)]\n/// a"), []);
        for docs in [
            "/// a.",
            "/// a? 🎉",
            "/// (a.)",
            "/// # a",
            "/// a\n///\n/// - b",
            "/// a\n/// ```\n/// ```",
            "/// ![a](b)",
            "/// <b>a</b>",
            "/// | a |\n/// |---|",
            "///",
        ] {
            assert_eq!(found(docs), [], "{docs}");
        }
    }

    /// The docs in a file are those of its `mod`, which may be hidden.
    #[test]
    fn the_docs_in_the_file_of_a_hidden_module_are_hidden() {
        let of = |attribute: &str| {
            let lib = format!("#![warn(clippy::doc_paragraphs_missing_punctuation)]\n{attribute}\npub mod a;\n");
            let files = [("src/lib.rs", lib.as_str()), ("src/a.rs", "//! a\n\n/// b\npub struct S;\n")];
            crate::crate_lints::tests::found(&files, Lint::DocParagraphsMissingPunctuation)
        };
        assert_eq!(of(""), ["src/a.rs:1", "src/a.rs:3"]);
        assert_eq!(of("#[doc(hidden)]"), ["src/a.rs:3"]);
    }

    #[test]
    fn docs_that_a_macro_may_change_are_left_alone() {
        assert_eq!(of(Lint::DocParagraphsMissingPunctuation, "/// a\n#[unknown::macro_of]"), []);
        assert_eq!(of(Lint::DocParagraphsMissingPunctuation, "/// a\n#[doc = include_str!(\"b.md\")]"), []);
        assert_eq!(of(Lint::DocParagraphsMissingPunctuation, "/// a\n#[derive(Debug)]"), [(1, 6)]);
    }

    #[test]
    fn an_included_file_is_found_by_the_text_of_its_attribute() {
        let found = |docs: &str| of(Lint::DocIncludeWithoutCfg, docs);
        assert_eq!(found("/// a\n#[doc = include_str!(\"a.md\")]"), [(2, 1)]);
        assert_eq!(found("#[doc=include_str!(\"a.md\")]"), [(1, 1)]);
        for docs in ["#[cfg_attr(doc, doc = include_str!(\"a.md\"))]", "#[doc = std::include_str!(\"a.md\")]", "#[doc = \"include_str!\"]"]
        {
            assert_eq!(found(docs), [], "{docs}");
        }
        assert_eq!(places(Lint::DocIncludeWithoutCfg, "#![doc = include_str!(\"a.md\")]\n"), [(1, 1)]);
    }
}
