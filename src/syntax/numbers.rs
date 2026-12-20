//! `double_comparisons`, `verbose_bit_mask`, `checked_conversions` and `legacy_numeric_constants`.

use super::{Place, Sink};
use crate::{Config, Lint};
use ra_ap_syntax::SyntaxNode;

/// Run the lints of this file on `node`.
pub(super) fn check(_node: &SyntaxNode, _config: &Config, _outside: Option<&Place<'_>>, _sink: &mut Sink<'_>) {}

/// What these lints get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        _ => "not ported yet",
    }
}
