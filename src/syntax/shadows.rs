//! Lints that clippy checks only where another is allowed: `needless_raw_string_hashes` where `needless_raw_strings` is,
//! and `unicode_not_nfc` where `non_ascii_literal` is.

use crate::source::own_attrs;
use crate::{Finding, Lint};
use ra_ap_syntax::SyntaxNode;

/// The lints that don't look where the other one is not allowed.
const SHADOWS: &[(Lint, Lint)] = &[(Lint::NeedlessRawStrings, Lint::NeedlessRawStringHashes), (Lint::NonAsciiLiteral, Lint::UnicodeNotNfc)];

/// Drop the findings of a lint that a finding of the lint that shadows it, at the same place, says clippy doesn't make.
pub(crate) fn drop_shadowed(found: &mut Vec<Finding>) {
    for &(shadow, hidden) in SHADOWS {
        let shadows: std::collections::HashSet<(u32, u32)> =
            found.iter().filter(|f| f.lint == shadow).map(|f| (f.line, f.column)).collect();
        if !shadows.is_empty() {
            found.retain(|f| f.lint != hidden || !shadows.contains(&(f.line, f.column)));
        }
    }
}

/// Is `lint` under an `#[expect(..)]` of it, or of its group, around `node`? Its level is then neither allow nor warn:
/// clippy, which looks for the lint it shadows only where that is allowed, doesn't look.
pub(super) fn is_expected(node: &SyntaxNode, outside: Option<&super::Place<'_>>, lint: Lint) -> bool {
    let named = |text: &str| {
        let list = text.strip_prefix("expect(").and_then(|t| t.strip_suffix(')')).unwrap_or_default();
        list.split(',').any(|name| name == lint.name() || lint.groups().contains(&name))
    };
    super::idioms::around(node, outside).iter().flat_map(own_attrs).any(|a| named(&a))
}
