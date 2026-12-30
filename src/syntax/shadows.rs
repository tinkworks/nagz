//! Lints that clippy checks only where another is allowed: `needless_raw_string_hashes` where `needless_raw_strings` is,
//! and `unicode_not_nfc` where `non_ascii_literal` is.

use crate::Lint;
use ra_ap_syntax::TextSize;

/// The lint that clippy looks for before `lint` at the same place, looking for `lint` only where it is allowed.
fn before(lint: Lint) -> Option<Lint> {
    match lint {
        Lint::NeedlessRawStringHashes => Some(Lint::NeedlessRawStrings),
        Lint::UnicodeNotNfc => Some(Lint::NonAsciiLiteral),
        _ => None,
    }
}

/// The last finding in a file of a lint that may shadow another, whether it is on or not. Its family says it right before that of
/// the other, and says none where the other has the place to itself.
#[derive(Default)]
pub(crate) struct Shadow(Option<(Lint, TextSize)>);

impl Shadow {
    /// The lint that has to be allowed for the finding of `lint` at `start` to be one: the one that found something there too.
    /// Asked of every finding, in order.
    pub(crate) fn over(&mut self, lint: Lint, start: TextSize) -> Option<Lint> {
        if let Some(shadow) = before(lint) {
            return self.0.filter(|last| *last == (shadow, start)).map(|_| shadow);
        }
        if matches!(lint, Lint::NeedlessRawStrings | Lint::NonAsciiLiteral) {
            self.0 = Some((lint, start));
        }
        None
    }
}
