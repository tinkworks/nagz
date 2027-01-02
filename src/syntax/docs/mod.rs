//! The lints on docs: `doc_suspicious_footnotes`, `four_forward_slashes`, `needless_doctest_main`,
//! `suspicious_doc_comments` and `test_attr_in_doctest`, ported from clippy 1.100.1's `doc/mod.rs` and the files of
//! its lints.
//!
//! clippy reads the docs of every node that has attributes, once, as one markdown text. `suspicious_doc_comments` is
//! read from the attributes and ends the reading when it finds something; the others are read from the markdown.
//! `doc_include_without_cfg`, `doc_link_code` and `doc_paragraphs_missing_punctuation` (#112) are looked for only where something turns
//! them on ([`wanted`]), and [`exported`] has the two on docs that wait for what the crate exports.
//! Docs that nagz can't read, from `include_str!` or from a `cfg_attr` of which it can't tell whether the run here
//! has it, are left alone.

mod doctests;
pub(crate) mod exported;
mod four_slashes;
pub(super) mod fragments;
pub(crate) mod may_panic;
mod paragraphs;

use super::Sink;
use super::attributes::list::{Entry, List};
use super::doc_markdown::{self, may_be_rewritten};
use super::scan::wanted;
use crate::safety_doc::{Kind, markdown};
use crate::work::metered;
use crate::{Config, Lint};
use fragments::{Fragment, Mapper};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, TextRange, TextSize};
use std::borrow::Cow;
use std::collections::HashMap;

pub(super) use four_slashes::check as four_slashes;

/// The lints on the docs in `list`, the attributes of `owner`.
pub(super) fn check(list: &List, owner: &SyntaxNode, sink: &mut Sink<'_>) {
    if list.docs_unknown {
        return;
    }
    let Pieces { texts, fragments, suspicious, hidden, .. } = pieces(list);
    if let Some(at) = suspicious {
        sink(
            Lint::SuspiciousDocComments,
            owner,
            at,
            "this is an outer doc comment and does not apply to the parent module or crate".into(),
        );
        return;
    }
    if hidden || texts.is_empty() {
        return;
    }
    let doc = markdown(texts);
    if doc.trim().is_empty() {
        return;
    }
    metered("doc_paragraphs", || paragraphs(&doc, &fragments, owner, sink));
    in_markdown(&doc, &fragments, owner, &mut |at, found, _| sink(found.lint, owner, to_size(at), Cow::Borrowed(found.message)));
}

/// `doc_link_code` and `doc_paragraphs_missing_punctuation`, in the docs of `owner`.
fn paragraphs(doc: &str, fragments: &[Fragment], owner: &SyntaxNode, sink: &mut Sink<'_>) {
    let (code, ends) = (wanted(Lint::DocLinkCode), wanted(Lint::DocParagraphsMissingPunctuation));
    // An attribute macro may take the docs away, or give others.
    if !(code || ends) || !doc_markdown::wants(owner.kind()) || owner.ancestors().any(|n| may_be_rewritten(&n, false)) {
        return;
    }
    let text = |range| text_of(owner, range);
    let mapper = Mapper::new(doc, fragments, &text);
    if code {
        for at in paragraphs::code_beside_a_link(doc).iter().filter_map(|range| mapper.start_of(range)) {
            sink(Lint::DocLinkCode, owner, to_size(at), "code link adjacent to code text".into());
        }
    }
    if ends {
        for at in paragraphs::unpunctuated(doc).into_iter().filter_map(|end| mapper.start_of(&(end..end))) {
            let message = "doc paragraphs should end with a terminal punctuation mark";
            sink(Lint::DocParagraphsMissingPunctuation, owner, to_size(at), message.into());
        }
    }
}

/// `#[doc = include_str!("a.md")]`, by the text of the attribute, as in clippy. One in a `cfg_attr` is what clippy asks for.
pub(super) fn include(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let is_named = |kind, text: &str| kind == SyntaxKind::IDENT as u16 && text == "include_str";
    if !wanted(Lint::DocIncludeWithoutCfg) || !super::any_token(node, is_named) {
        return;
    }
    let text = node.text().to_string();
    let inside = text.split_once('[').and_then(|(_, rest)| Some(rest.rsplit_once(']')?.0));
    let value = inside.and_then(|i| i.trim().strip_prefix("doc")?.trim().strip_prefix('='));
    if value.is_some_and(|v| v.trim().starts_with("include_str!")) && !super::attributes::list::is_removed(node, &config.features) {
        sink(Lint::DocIncludeWithoutCfg, node, node.text_range().start(), "included a file in documentation unconditionally".into());
    }
}

/// What the doc lints of #112 get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::DocIncludeWithoutCfg => "an attribute that a macro writes or that is on the call of one",
        Lint::DocLinkCode | Lint::DocParagraphsMissingPunctuation => {
            "docs that have an `include_str!` or another macro, or a `cfg_attr` of which nagz can't tell whether the run here has it, and those of an item with an \
             attribute macro that nagz doesn't know, which are left alone; the docs on a `mod` and those in its file, which clippy reads as one; docs \
             that a macro writes"
        }
        Lint::TooLongFirstDocParagraph => {
            "docs that have an `include_str!` or another macro, or a `cfg_attr` that a feature or the target decides, and those of an item with an \
             attribute macro that nagz doesn't know, which are left alone; a module with docs on its `mod` and in its file, which clippy reads as one; \
             an item that a proc macro writes, or a `macro_rules!` whose call isn't expanded, or one that starts with a `$vis` or a `$name` that the call gives"
        }
        _ => {
            "docs that have an `include_str!` or another macro, or a `cfg_attr` that a feature or the target decides, and those of an item with an \
             attribute macro that nagz doesn't know, which are left alone; an item that a macro writes"
        }
    }
}

/// The file's text in `range`, for the docs of `owner`.
fn text_of(owner: &SyntaxNode, range: std::ops::Range<usize>) -> String {
    let range = TextRange::new(to_size(range.start), to_size(range.end));
    owner.ancestors().last().map_or_default(|root| root.text().slice(range).to_string())
}

/// The docs of one list of attributes.
struct Pieces {
    /// The text of each, for the markdown.
    texts: Vec<(Kind, String)>,
    fragments: Vec<Fragment>,
    /// Where the first of them starts: an attribute at its `#`.
    first: Option<TextSize>,
    /// Where the first comment is that was meant to be an inner one.
    suspicious: Option<TextSize>,
    /// Whether they are `#[doc(hidden)]`.
    hidden: bool,
}

fn pieces(list: &List) -> Pieces {
    let mut texts = Vec::new();
    let mut fragments = Vec::new();
    let (mut first, mut suspicious): (Option<TextSize>, Option<TextSize>) = (None, None);
    let mut hidden = false;
    for entry in &list.entries {
        match entry {
            Entry::Doc { inner, block, range, text, start } => {
                let comment = comment_text(text, *inner, *block);
                if !inner && comment.starts_with('!') && suspicious.is_none() {
                    suspicious = Some(*start);
                }
                let kind = if *block { Kind::Block } else { Kind::Line };
                fragments.push(Fragment::new(kind, range_of(*range), &comment));
                texts.push((kind, comment));
                first = first.or(Some(*start));
            }
            Entry::Attr { meta, start, .. } if meta.has_name("doc") => {
                if meta.list().into_iter().flatten().filter_map(|i| i.meta()).any(|m| m.has_name("hidden")) {
                    hidden = true;
                }
                if let super::attributes::meta::Args::Value(lit) = &meta.args
                    && let Some(text) = lit.string()
                {
                    fragments.push(Fragment::new(Kind::Raw, range_of(lit.range), &text));
                    texts.push((Kind::Raw, text));
                    first = first.or(Some(*start));
                }
            }
            _ => {}
        }
    }
    Pieces { texts, fragments, first, suspicious, hidden }
}

/// What the markdown `doc` has, each with its place in the file and its text.
fn in_markdown(doc: &str, fragments: &[Fragment], owner: &SyntaxNode, out: &mut dyn FnMut(usize, doctests::Found, &str)) {
    if doc.trim().is_empty() {
        return;
    }
    let text = |range| text_of(owner, range);
    let mapper = Mapper::new(doc, fragments, &text);
    let place = |range: &std::ops::Range<usize>| mapper.start_of(range);
    for (at, found) in doctests::check(doc, fragments, &place) {
        let what = doc.get(found.range.clone()).unwrap_or_default();
        out(at, found, what);
    }
}

/// Where the definition of a footnote goes, by clippy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Footnote {
    /// The doc comment, or the string of an attribute, that clippy takes it to be in.
    pub(crate) within: TextRange,
    /// The `[^1]`: the finding may be at all of a string that has it.
    pub(crate) label: String,
    /// What the string says, for one in an attribute.
    pub(crate) raw: Option<String>,
}

/// The footnotes without a definition, by their places: `None` where there are two that differ.
pub(crate) type Footnotes = HashMap<TextSize, Option<Footnote>>;

/// Those in the docs of `node`.
pub(crate) fn footnotes(node: &SyntaxNode, config: &Config) -> Footnotes {
    let list = super::attributes::list::of(node, &config.features);
    let mut found = HashMap::new();
    if list.by_build || !list.undecided.is_empty() {
        for test in [false, true] {
            footnotes_in(node, &super::attributes::list::here(node, test, config), &mut found);
        }
    } else {
        footnotes_in(node, &list, &mut found);
    }
    found
}

/// Adds those that `node` has with the attributes `list`.
fn footnotes_in(node: &SyntaxNode, list: &List, found: &mut Footnotes) {
    let Pieces { texts, fragments, .. } = pieces(list);
    let raw: Vec<Option<String>> = texts.iter().map(|(kind, text)| (*kind == Kind::Raw).then(|| text.clone())).collect();
    in_markdown(&markdown(texts), &fragments, node, &mut |at, one, label| {
        if one.lint != Lint::DocSuspiciousFootnotes {
            return;
        }
        // As clippy counts, which leaves out the ends of the lines: it may be the one after.
        let mut from = 0;
        let of = fragments.iter().position(|f| {
            from += f.len;
            one.range.start < from
        });
        let Some(of) = of.or(fragments.len().checked_sub(1)) else { return };
        let span = &fragments[of].span;
        let within = TextRange::new(to_size(span.start), to_size(span.end));
        let one = Footnote { within, label: label.to_string(), raw: raw[of].clone() };
        let known = found.entry(to_size(at)).or_insert_with(|| Some(one.clone()));
        if known.as_ref() != Some(&one) {
            *known = None;
        }
    });
}

fn range_of(range: TextRange) -> std::ops::Range<usize> {
    usize::from(range.start())..usize::from(range.end())
}

fn to_size(at: usize) -> TextSize {
    TextSize::try_from(at).unwrap_or_default()
}

/// What rustc calls the comment of a doc comment: its text without the marks that begin and end it.
fn comment_text(text: &str, inner: bool, block: bool) -> String {
    match (block, inner) {
        (false, false) => text.strip_prefix("///"),
        (false, true) => text.strip_prefix("//!"),
        (true, false) => text.strip_prefix("/**").map(|t| t.strip_suffix("*/").unwrap_or(t)),
        (true, true) => text.strip_prefix("/*!").map(|t| t.strip_suffix("*/").unwrap_or(t)),
    }
    .unwrap_or(text)
    .to_string()
}
