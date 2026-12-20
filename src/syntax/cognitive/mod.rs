//! The size of a function: `cognitive_complexity` and `too_many_lines`. Ported from clippy's source (rust-clippy at `rust-1.100.0`).

mod bound;
mod complexity;
mod lines;

use super::{Place, Sink};
use crate::{Config, Lint};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};
use std::cell::RefCell;

thread_local! {
    /// Whether the last file looked at names the attribute that sets a threshold.
    static ATTRIBUTE: RefCell<Option<(SyntaxNode, bool)>> = const { RefCell::new(None) };
}

/// Does the file of `node` name `cognitive_complexity`, as an attribute that sets a threshold does? Read once for each file.
fn file_sets_a_threshold(node: &SyntaxNode) -> bool {
    let root = node.ancestors().last().unwrap_or_else(|| node.clone());
    ATTRIBUTE.with(|cell| {
        let mut cell = cell.borrow_mut();
        match cell.as_ref() {
            Some((file, answer)) if *file == root => *answer,
            _ => {
                let answer = bound::mentions_the_attribute(&root);
                *cell = Some((root, answer));
                answer
            }
        }
    })
}

/// Run every lint of this module on `node` itself. `outside` is the macro call whose arguments `node` is in.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    // What is in a macro's arguments is part of the function around the call, which counts it (and its closures).
    if outside.is_some() {
        return;
    }
    match node.kind() {
        SyntaxKind::FN => {
            let bound = bound::of(node);
            if bound.lines > config.too_many_lines_threshold {
                lines::check(node, config, sink);
            }
            if bound.score > config.cognitive_complexity_threshold || file_sets_a_threshold(node) {
                complexity::check_fn(node, config, sink);
            }
        }
        SyntaxKind::CLOSURE_EXPR => {
            if bound::of(node).score > config.cognitive_complexity_threshold || file_sets_a_threshold(node) {
                complexity::check_closure(node, config, sink);
            }
        }
        _ => {}
    }
}

/// What the lints of this module get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::CognitiveComplexity => {
            "A macro that isn't std's (another crate's, one the package defines, a proc macro) may expand to anything: where the function has one, it is reported only when its score is over the threshold \
             without the macro, by more than one for each such call (a `return` takes one from a function that returns a `Result`), and a function with an attribute macro is not reported. \
             The score printed leaves them out. Where the return type may be a `Result` by another name, or a `#[cfg]` leaves out some of the code, it is reported when every way of counting is over the threshold. \
             A function that a macro defines isn't seen, and neither is the code in the arguments of a macro that isn't std's."
        }
        Lint::TooManyLines => {
            "Functions that a macro defines aren't seen, and nothing is said of a function with an attribute macro (clippy skips the ones whose code another crate's macro writes)."
        }
        _ => "",
    }
}

#[cfg(test)]
mod tests;
