//! Lints that clippy checks only where another is allowed: `needless_raw_string_hashes` where `needless_raw_strings` is,
//! and `unicode_not_nfc` where `non_ascii_literal` is.

use crate::preview::LintSet;
use crate::source::own_attrs;
use crate::{Finding, Level, Lint};
use ra_ap_syntax::SyntaxNode;

/// The lints that don't look where the other one is not allowed.
const SHADOWS: &[(Lint, Lint)] = &[(Lint::NeedlessRawStrings, Lint::NeedlessRawStringHashes), (Lint::NonAsciiLiteral, Lint::UnicodeNotNfc)];

/// Does `lint` hide findings of one that is checked? Then its own are needed though it is off: clippy, for which the levels are
/// written, has it at its level all the same.
pub(crate) fn hides_one_of(lint: Lint, on: &LintSet) -> bool {
    SHADOWS.iter().any(|&(shadow, hidden)| shadow == lint && on.has(hidden))
}

/// Drop the findings of a lint that a finding of the lint that shadows it, at the same place, says clippy doesn't make, and then
/// those that were looked for only for that: of a lint that is off ([`hides_one_of`]), or at allow, as they aren't printed
/// ([`Config::levels_at`](crate::Config::levels_at)).
pub(crate) fn drop_shadowed(found: &mut Vec<Finding>, on: &LintSet) {
    for &(shadow, hidden) in SHADOWS {
        let shadows: std::collections::HashSet<(u32, u32)> =
            found.iter().filter(|f| f.lint == shadow).map(|f| (f.line, f.column)).collect();
        if !shadows.is_empty() {
            found.retain(|f| {
                (f.lint != hidden || !shadows.contains(&(f.line, f.column)))
                    && (f.lint != shadow || (on.has(shadow) && f.level != Level::Allow))
            });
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
