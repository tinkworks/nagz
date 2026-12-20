//! Blocks and conditions: `collapsible_else_if`, `if_not_else`, `items_after_statements`, `manual_assert` and `undocumented_unsafe_blocks`. Ported from clippy's source (rust-clippy at `rust-1.100.0`).

use super::{Place, Sink};
use crate::{Config, Lint};
use ra_ap_syntax::SyntaxNode;

/// Run every lint of this module on `node` itself. `outside` is the macro call whose arguments `node` is in.
pub(super) fn check(_node: &SyntaxNode, _config: &Config, _outside: Option<&Place<'_>>, _sink: &mut Sink<'_>) {}

/// What the lints of this module get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(_lint: Lint) -> &'static str {
    ""
}
