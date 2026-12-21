//! `four_forward_slashes`, ported from clippy 1.100.1's `four_forward_slashes.rs`: comments of four slashes that are
//! above an item, among its docs and attributes, and are most likely meant as docs.

use crate::Lint;
use crate::source::head_start;
use crate::syntax::Sink;
use crate::syntax::attributes::list::{Entry, List};
use crate::work::step;
use ra_ap_syntax::{SyntaxNode, TextSize};
use std::cell::RefCell;

/// The lines of the file, read once for all its items.
struct Lines {
    root: SyntaxNode,
    text: String,
    /// Whether any comment of four slashes is in it, which nearly no file has.
    any: bool,
    /// Where each line starts.
    starts: Vec<usize>,
    /// The topmost line with a comment of four slashes, over the item whose own line is the one that is named: the last
    /// answer, for the items that are on one line.
    last: Option<(usize, Option<usize>)>,
}

thread_local! {
    static LINES: RefCell<Option<Lines>> = const { RefCell::new(None) };
}

impl Lines {
    fn new(root: SyntaxNode) -> Lines {
        let text = root.text().to_string();
        let starts = std::iter::once(0).chain(text.match_indices('\n').map(|(at, _)| at + 1)).collect();
        let any = text.contains("////");
        Lines { root, text, any, starts, last: None }
    }

    /// The line `at` is in, from 0.
    fn line_of(&self, at: usize) -> usize {
        self.starts.partition_point(|&start| start <= at) - 1
    }

    fn line(&self, number: usize) -> &str {
        let end = self.starts.get(number + 1).map_or(self.text.len(), |&next| next - 1);
        self.text[self.starts[number]..end].trim()
    }

    /// Where the topmost comment of four slashes starts, in the lines above `own`, which run up from it while they are empty,
    /// comments or attributes.
    fn top(&mut self, own: usize) -> Option<usize> {
        if let Some((_, found)) = self.last.filter(|(line, _)| *line == own) {
            return found;
        }
        let mut top = None;
        for number in (0..own).rev() {
            step(1);
            let contents = self.line(number);
            // Keep looking until the next item.
            if !contents.is_empty() && !contents.starts_with("//") && !contents.starts_with("#[") {
                break;
            }
            if contents.starts_with("////") && !matches!(contents.chars().nth(4), Some('/' | '!')) {
                top = Some(self.starts[number]);
            }
        }
        self.last = Some((own, top));
        top
    }
}

/// The comment lines of four slashes above `item`.
pub(in crate::syntax) fn check(item: &SyntaxNode, list: &List, sink: &mut Sink<'_>) {
    let Some(root) = item.ancestors().last() else { return };
    let start = usize::from(head_start(item));
    let top = LINES.with_borrow_mut(|slot| {
        if slot.as_ref().is_none_or(|lines| lines.root != root) {
            *slot = Some(Lines::new(root));
        }
        let lines = slot.as_mut()?;
        if !lines.any {
            return None;
        }
        let own = lines.line_of(start);
        lines.top(own)
    });
    // The span is the comments' and the item's docs together, which starts where the first of them does.
    let docs = list.entries.iter().find_map(|e| match e {
        Entry::Doc { inner: false, start, .. } => Some(usize::from(*start)),
        _ => None,
    });
    if let Some(at) = top.map(|top| docs.map_or(top, |docs| docs.min(top))) {
        let at = TextSize::try_from(at).unwrap_or_default();
        sink(
            Lint::FourForwardSlashes,
            item,
            at,
            "this item has comments with 4 forward slashes (`////`). These look like doc comments, but they aren't".into(),
        );
    }
}
