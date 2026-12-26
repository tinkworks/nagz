//! The suggestions on how a number is written, and on an escape that looks like an octal one.

use super::{At, Suggestion, edit, either, maybe};
use ra_ap_syntax::{SyntaxKind, SyntaxToken, TextRange, TextSize};

fn number(at: &At<'_>) -> Option<SyntaxToken> {
    at.token().filter(|t| matches!(t.kind(), SyntaxKind::INT_NUMBER | SyntaxKind::FLOAT_NUMBER))
}

/// `1234567` as `1_234_567`.
pub(super) fn grouped(at: &At<'_>) -> Option<Suggestion> {
    let number = number(at)?;
    maybe("consider", vec![edit(number.text_range(), crate::syntax::grouped(number.text())?)])
}

/// `1_32` as `1_i32`.
pub(super) fn mistyped(at: &At<'_>) -> Option<Suggestion> {
    let number = number(at)?;
    maybe("did you mean to write", vec![edit(number.text_range(), crate::syntax::with_letter(number.text())?)])
}

/// `012` as `12` or, where it can be, `0o12`.
pub(super) fn zero_prefixed(at: &At<'_>) -> Option<Suggestion> {
    let number = number(at)?;
    let digits = number.text().trim_start_matches(['_', '0']);
    let is_octal = !number.text().contains(['8', '9']);
    let to = |help, new| maybe(help, vec![edit(number.text_range(), new)]);
    either([
        to("if you mean to use a decimal constant, remove the `0` to avoid confusion", digits.to_string()),
        if is_octal { to("if you mean to use an octal constant, use `0o`", format!("0o{digits}")) } else { None },
    ])
}

/// `\033` as `\x1b` or `\x0033`.
pub(super) fn octal_escape(at: &At<'_>) -> Option<Suggestion> {
    let digits = at.text.get(usize::from(at.start)..)?.strip_prefix("\\0")?.as_bytes();
    let octal = |i: usize| digits.get(i).filter(|b| matches!(b, b'0'..=b'7')).copied();
    let (high, low, len) = match (octal(0)?, octal(1)) {
        (high, Some(low)) => (high, low, 4),
        (low, None) => (b'0', low, 3),
    };
    let range = TextRange::at(at.start, TextSize::new(len));
    let hex = ((high - b'0') << 3) | (low - b'0');
    either([
        maybe("if an octal escape is intended, use a hex escape instead", vec![edit(range, format!("\\x{hex:02x}"))]),
        maybe(
            "if a null escape is intended, disambiguate using",
            vec![edit(range, format!("\\x00{}{}", char::from(high), char::from(low)))],
        ),
    ])
}
