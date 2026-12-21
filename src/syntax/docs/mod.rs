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
use crate::Lint;
use crate::safety_doc::{Kind, markdown};
use fragments::{Fragment, Mapper};
use ra_ap_syntax::{SyntaxNode, TextRange, TextSize};
use std::borrow::Cow;

pub(super) use four_slashes::check as four_slashes;

/// The lints on the docs in `list`, the attributes of `owner`.
pub(super) fn check(list: &List, owner: &SyntaxNode, sink: &mut Sink<'_>) {
    if list.docs_unknown {
        return;
    }
    let mut pieces = Vec::new();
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
                pieces.push((kind, comment));
            }
            Entry::Attr { meta, .. } if meta.has_name("doc") => {
                if meta.list().into_iter().flatten().filter_map(|i| i.meta()).any(|m| m.has_name("hidden")) {
                    hidden = true;
                }
                if let super::attributes::meta::Args::Value(lit) = &meta.args
                    && let Some(text) = lit.string()
                {
                    fragments.push(Fragment::new(Kind::Raw, range_of(lit.range), &text));
                    pieces.push((Kind::Raw, text));
                }
            }
            _ => {}
        }
    }
    if let Some(at) = suspicious {
        sink(
            Lint::SuspiciousDocComments,
            owner,
            at,
            "this is an outer doc comment and does not apply to the parent module or crate".into(),
        );
        return;
    }
    if hidden || pieces.is_empty() {
        return;
    }
    let doc = markdown(pieces);
    if doc.trim().is_empty() {
        return;
    }
    let text = |range: std::ops::Range<usize>| -> String {
        let root = owner.ancestors().last();
        let range = TextRange::new(to_size(range.start), to_size(range.end));
        root.map_or_default(|r| r.text().slice(range).to_string())
    };
    let mapper = Mapper::new(&doc, &fragments, &text);
    let place = |range: &std::ops::Range<usize>| mapper.start_of(range);
    for (at, found) in doctests::check(&doc, &fragments, &place) {
        sink(found.lint, owner, to_size(at), Cow::Borrowed(found.message));
    }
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
