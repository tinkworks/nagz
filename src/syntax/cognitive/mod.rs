//! The size of a function: `cognitive_complexity` and `too_many_lines`. Ported from clippy's source (rust-clippy at `rust-1.100.0`).

mod bound;
mod complexity;
mod lines;

use super::arguments::OwnMacros;
use super::{Place, Sink};
use crate::work::metered;
use crate::{Config, Lint};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, TextRange};
use std::cell::Cell;

thread_local! {
    /// The largest function of the file just seen that can't be over the threshold, which its closures can't be either.
    static SPARED: Cell<Option<(u64, u64, TextRange)>> = const { Cell::new(None) };
}

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::FN | SyntaxKind::CLOSURE_EXPR)
}

/// Run every lint of this module on `node` itself. `outside` is the macro call whose arguments `node` is in.
pub(super) fn check(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    // What is in a macro's arguments is part of the function around the call, which counts it (and its closures).
    if outside.is_some() {
        return;
    }
    if matches!(node.kind(), SyntaxKind::FN | SyntaxKind::CLOSURE_EXPR) {
        metered("size_of_functions", || size(node, config, own, sink));
    }
}

fn size(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, sink: &mut Sink<'_>) {
    match node.kind() {
        SyntaxKind::FN => {
            let bound = bound::of(node);
            if bound.lines > config.too_many_lines_threshold {
                lines::check(node, config, sink);
            }
            if bound.score > config.cognitive_complexity_threshold || crate::syntax::scan::names().cognitive_complexity {
                complexity::check_fn(node, config, own, sink);
            } else {
                // Nested ones are met after it: the first stays while it is the one around.
                let (file, threshold) = (crate::syntax::scan::file_number(), config.cognitive_complexity_threshold);
                SPARED.with(|s| {
                    if s.get().is_none_or(|(f, t, r)| (f, t) != (file, threshold) || !r.contains_range(node.text_range())) {
                        s.set(Some((file, threshold, node.text_range())));
                    }
                });
            }
        }
        SyntaxKind::CLOSURE_EXPR => {
            let (file, threshold) = (crate::syntax::scan::file_number(), config.cognitive_complexity_threshold);
            if SPARED.with(Cell::get).is_some_and(|(f, t, r)| (f, t) == (file, threshold) && r.contains_range(node.text_range())) {
                return;
            }
            if bound::of(node).score > config.cognitive_complexity_threshold || crate::syntax::scan::names().cognitive_complexity {
                complexity::check_closure(node, config, own, sink);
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
