//! The suggestions on what a doc comment says.

use super::{Applicability, At, Suggestion, edit, insert, maybe, sure, unsure};
use crate::Lint;
use crate::syntax::doc_markdown::{Fix, Fixes, fixes};
use crate::syntax::{Footnote, Footnotes, footnotes};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, TextRange, TextSize};
use std::cell::RefCell;

/// The fixes in the docs of the last item with a finding, which are read once however many it has.
#[derive(Default)]
pub(crate) struct Docs {
    fixes: RefCell<Option<(SyntaxNode, Fixes)>>,
    footnotes: RefCell<Option<(SyntaxNode, Footnotes)>>,
}

impl Docs {
    fn fix(&self, at: &At<'_>, lint: Lint) -> Option<Fix> {
        let mut last = self.fixes.borrow_mut();
        of_last(&mut last, at.node, || fixes(at.node, at.config)).get(&(lint, at.start.into())).cloned()
    }

    fn footnote(&self, at: &At<'_>) -> Option<Footnote> {
        let mut last = self.footnotes.borrow_mut();
        of_last(&mut last, at.node, || footnotes(at.node, at.config)).get(&at.start).cloned()?
    }
}

/// What `last` has for `node`, which `read` gives when it is of another.
fn of_last<'a, T>(last: &'a mut Option<(SyntaxNode, T)>, node: &SyntaxNode, read: impl FnOnce() -> T) -> &'a T {
    if last.as_ref().is_none_or(|(of, _)| of != node) {
        *last = None;
    }
    &last.get_or_insert_with(|| (node.clone(), read())).1
}

/// `foo_bar` in backticks, and a line of a list or a quote with what it lacks.
pub(super) fn text(at: &At<'_>, lint: Lint) -> Option<Suggestion> {
    let size = |n: usize| TextSize::try_from(n).ok();
    let line = |from: usize, len: usize| {
        let range = TextRange::new(at.start + size(from)?, at.start + size(len)?);
        (!at.text.get(range.start().into()..range.end().into())?.contains('\n')).then_some(range)
    };
    match at.docs.fix(at, lint)? {
        Fix::None => None,
        Fix::Word { len, url } => {
            let range = line(0, len)?;
            let word = at.source(range);
            sure("try", vec![edit(range, if url { format!("<{word}>") } else { format!("`{word}`") })])
        }
        Fix::Quote { skip, len, markers } => sure("add markers to start of line", vec![edit(line(skip, len)?, markers)]),
        Fix::Label { len } => {
            maybe("for an intra-doc link, add `[]` between the label and the colon", vec![insert(line(0, len)?.end(), "[]")])
        }
        Fix::Indent { len, by } => {
            unsure(Applicability::MaybeIncorrect, "indent this line", vec![insert(line(0, len)?.end(), &" ".repeat(by))])
        }
        Fix::Reindent { len, to } => {
            let new = " ".repeat(to);
            unsure(Applicability::MaybeIncorrect, format!("try using `{new}` ({to} spaces)"), vec![edit(line(0, len)?, new)])
        }
    }
}

/// Two spaces at the end of a line as a `\`.
pub(super) fn line_breaks(at: &At<'_>) -> Option<Suggestion> {
    let mut edits = Vec::new();
    for start in crate::syntax::doc_breaks::all(at.node)? {
        // Clippy leaves a third space after the `\`, which is no break then.
        let rest = at.text.get(usize::from(start)..)?.strip_prefix("  ")?;
        if !rest.starts_with(['\n', '\r']) {
            return None;
        }
        edits.push(edit(TextRange::at(start, TextSize::of("  ")), "\\"));
    }
    sure("replace this double space with a backslash:", edits)
}

/// A footnote's definition, after the comment that has the reference.
pub(super) fn footnote(at: &At<'_>) -> Option<Suggestion> {
    let Footnote { within, label, raw } = at.docs.footnote(at)?;
    let definition = format!("{label}: <!-- description -->");
    let edit = if let Some(raw) = raw {
        edit(within, format!("r#\"{raw}\n\n{definition}\"#"))
    } else {
        let new = match at.source(within).get(..3)? {
            "///" => format!("\n///\n/// {definition}"),
            "//!" => format!("\n//!\n//! {definition}"),
            "/**" => format!("\n/** {definition} */"),
            _ => format!("\n/*! {definition} */"),
        };
        insert(within.end(), &new)
    };
    unsure(Applicability::HasPlaceholders, "add footnote definition", vec![edit])
}

/// `///! a` as `//! a`, and so each of an item's.
pub(super) fn inner(at: &At<'_>) -> Option<Suggestion> {
    let comments = at.node.children().filter(|n| n.kind() == SyntaxKind::DOC_COMMENT);
    let edits = comments.filter_map(|comment| {
        let text = at.source(comment.text_range());
        let new = match (text.strip_prefix("///!"), text.strip_prefix("/**!")) {
            (Some(rest), _) => format!("//!{rest}"),
            (_, Some(rest)) => format!("/*!{rest}"),
            _ => return None,
        };
        Some(edit(comment.text_range(), new))
    });
    maybe("use an inner doc comment to document the parent module or crate", edits.collect())
}

/// Each tab as four spaces.
pub(super) fn tabs(at: &At<'_>) -> Option<Suggestion> {
    let rest = &at.text[usize::from(at.start)..];
    let tabs = &rest[..rest.len() - rest.trim_start_matches('\t').len()];
    let edits = vec![edit(TextRange::at(at.start, TextSize::of(tabs)), "    ".repeat(tabs.len()))];
    maybe("consider using four spaces per tab", edits)
}
