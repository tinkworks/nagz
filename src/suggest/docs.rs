//! The suggestions on what a doc comment says.

use super::{Applicability, At, Suggestion, edit, insert, sure, unsure};
use crate::Lint;
use crate::syntax::doc_markdown::{Fix, Fixes, fixes};
use ra_ap_syntax::{SyntaxNode, TextRange, TextSize};
use std::cell::RefCell;

/// The fixes in the docs of the last item with a finding, which are read once however many it has.
#[derive(Default)]
pub(crate) struct Docs(RefCell<Option<(SyntaxNode, Fixes)>>);

impl Docs {
    fn fix(&self, at: &At<'_>, lint: Lint) -> Option<Fix> {
        let mut last = self.0.borrow_mut();
        let (_, fixes) = match last.take() {
            Some(read) if read.0 == *at.node => last.insert(read),
            _ => last.insert((at.node.clone(), fixes(at.node, at.config))),
        };
        fixes.get(&(lint, at.start.into())).cloned()
    }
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
