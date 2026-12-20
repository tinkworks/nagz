//! `borrowed_box`, `linkedlist`, `init_numbered_fields`, `no_mangle_with_rust_abi` and `pub_underscore_fields`.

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

/// The `clippy.toml` options of these lints.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Options {}

impl Options {
    /// Read the options of this file from a parsed `clippy.toml`, with an error naming a key of the wrong type.
    pub(crate) fn apply(&mut self, _doc: &toml::Table) -> Result<(), String> {
        Ok(())
    }
}
