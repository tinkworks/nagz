//! The lints on docs: `doc_suspicious_footnotes`, `four_forward_slashes`, `needless_doctest_main`,
//! `suspicious_doc_comments` and `test_attr_in_doctest`, ported from clippy 1.100.1's `doc/mod.rs` and the files of
//! its lints.
//!
//! clippy reads the docs of every node that has attributes, once, as one markdown text. `suspicious_doc_comments` is
//! read from the attributes and ends the reading when it finds something; the others are read from the markdown.
//! Docs that nagz can't read, from `include_str!` or from a `cfg_attr` that is on in some builds, are left alone.

mod doctests;
mod four_slashes;
mod fragments;

use super::Sink;
use super::attributes::list::{Entry, List};
use crate::safety_doc::{Kind, markdown};
use crate::{Config, Lint};
use fragments::{Fragment, Mapper};
use ra_ap_syntax::{SyntaxNode, TextRange, TextSize};
use std::borrow::Cow;
use std::collections::HashMap;

pub(super) use four_slashes::check as four_slashes;

/// The lints on the docs in `list`, the attributes of `owner`.
pub(super) fn check(list: &List, owner: &SyntaxNode, sink: &mut Sink<'_>) {
    if list.docs_unknown {
        return;
    }
    let Pieces { texts, fragments, suspicious, hidden } = pieces(list);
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
    in_markdown(texts, &fragments, owner, &mut |at, found, _| sink(found.lint, owner, to_size(at), Cow::Borrowed(found.message)));
}

/// The docs of one list of attributes.
struct Pieces {
    /// The text of each, for the markdown.
    texts: Vec<(Kind, String)>,
    fragments: Vec<Fragment>,
    /// Where the first comment is that was meant to be an inner one.
    suspicious: Option<TextSize>,
    /// Whether they are `#[doc(hidden)]`.
    hidden: bool,
}

fn pieces(list: &List) -> Pieces {
    let mut texts = Vec::new();
    let mut fragments = Vec::new();
    let mut suspicious: Option<TextSize> = None;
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
            }
            Entry::Attr { meta, .. } if meta.has_name("doc") => {
                if meta.list().into_iter().flatten().filter_map(|i| i.meta()).any(|m| m.has_name("hidden")) {
                    hidden = true;
                }
                if let super::attributes::meta::Args::Value(lit) = &meta.args
                    && let Some(text) = lit.string()
                {
                    fragments.push(Fragment::new(Kind::Raw, range_of(lit.range), &text));
                    texts.push((Kind::Raw, text));
                }
            }
            _ => {}
        }
    }
    Pieces { texts, fragments, suspicious, hidden }
}

/// What the markdown of `pieces` has, each with its place in the file and its text.
fn in_markdown(pieces: Vec<(Kind, String)>, fragments: &[Fragment], owner: &SyntaxNode, out: &mut dyn FnMut(usize, doctests::Found, &str)) {
    let doc = markdown(pieces);
    if doc.trim().is_empty() {
        return;
    }
    let text = |range: std::ops::Range<usize>| -> String {
        let root = owner.ancestors().last();
        let range = TextRange::new(to_size(range.start), to_size(range.end));
        root.map_or_default(|r| r.text().slice(range).to_string())
    };
    let mapper = Mapper::new(&doc, fragments, &text);
    let place = |range: &std::ops::Range<usize>| mapper.start_of(range);
    for (at, found) in doctests::check(&doc, fragments, &place) {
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
    let Pieces { texts, fragments, .. } = pieces(&list);
    let raw: Vec<Option<String>> = texts.iter().map(|(kind, text)| (*kind == Kind::Raw).then(|| text.clone())).collect();
    let mut found = HashMap::new();
    in_markdown(texts, &fragments, node, &mut |at, one, label| {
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
    found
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
