//! How numbers are written (`inconsistent_digit_grouping`, `mistyped_literal_suffixes`, `mixed_case_hex_literals`,
//! `unusual_byte_groupings` and `zero_prefixed_literal`), and `octal_escapes` in strings.

use super::{Place, Sink, arguments};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, TextSize};
use std::borrow::Cow;

pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(token) = ast::Literal::cast(node.clone()).map(|l| l.token()) else { return };
    let start = token.text_range().start();
    match token.kind() {
        SyntaxKind::INT_NUMBER | SyntaxKind::FLOAT_NUMBER => {
            // Most are one digit.
            if token.text().len() > 1
                && let Some(number) = Number::of(token.text())
                && is_expression(node)
            {
                for (lint, message) in number.lints(config.lint_fractions) {
                    sink(lint, node, start, message.into());
                }
            }
        }
        SyntaxKind::STRING | SyntaxKind::BYTE_STRING | SyntaxKind::C_STRING => {
            let text = token.text();
            // A backslash in a raw string escapes nothing.
            let open = if text.starts_with('"') { 1 } else { 2 };
            if text.contains("\\0") && !text[..open].contains('r') && is_expression(node) && !arguments::is_format_string(node, outside) {
                octal_escapes(&text[open..], |at| {
                    let at = u32::try_from(open + at).map_or(start, |at| start + TextSize::from(at));
                    sink(Lint::OctalEscapes, node, at, "octal-looking escape in a literal".into());
                });
            }
        }
        _ => {}
    }
}

/// In an attribute, `name = literal` has an expression and the rest are tokens; what a `cfg_attr` holds may not be there.
pub(super) fn is_expression(literal: &SyntaxNode) -> bool {
    let Some(meta) = literal.ancestors().find(|n| ast::Meta::can_cast(n.kind())) else { return true };
    meta.kind() == SyntaxKind::KEY_VALUE_META && meta.parent().is_some_and(|p| p.kind() == SyntaxKind::ATTR)
}

/// Can one of the lints on numbers find something in `text`?
pub(super) fn is_odd(text: &str) -> bool {
    text.len() > 1 && Number::of(text).is_some_and(|n| [false, true].iter().any(|&fractions| !n.lints(fractions).is_empty()))
}

/// The suffix of the number `text`, if it has one, and whether an underscore is before it.
pub(super) fn suffix(text: &str) -> Option<(&str, bool)> {
    let suffix = Number::of(text).map(|n| n.suffix).filter(|s| !s.is_empty())?;
    Some((suffix, text[..text.len() - suffix.len()].ends_with('_')))
}

/// The value of the decimal integer `text`; none for a float, `1f32` too, and for one that is in another radix or too large.
pub(super) fn decimal(text: &str) -> Option<u128> {
    let number = Number::of(text).filter(|n| n.radix == 10 && !n.float)?;
    number.integer.replace('_', "").parse().ok()
}

/// Is `text` an integer, in any radix? `1f32` isn't.
pub(super) fn integer(text: &str) -> bool {
    Number::of(text).is_some_and(|n| !n.float)
}

/// The value of the float `text`, `1f32` too.
pub(super) fn float(text: &str) -> Option<f64> {
    let number = Number::of(text).filter(|n| n.radix == 10 && n.float)?;
    text[..text.len() - number.suffix.len()].replace('_', "").parse().ok()
}

/// Is an octal digit at `at`?
pub(super) fn is_octal(text: &str, at: usize) -> bool {
    matches!(text.as_bytes().get(at), Some(b'0'..=b'7'))
}

/// Call `found` with the place of each `\0` in `text` that one or two octal digits follow.
fn octal_escapes(text: &str, mut found: impl FnMut(usize)) {
    let bytes = text.as_bytes();
    let octal = |at: usize| is_octal(text, at);
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'\\' {
            at += 1;
            continue;
        }
        let mut end = at + 2;
        if bytes.get(at + 1) == Some(&b'0') && octal(end) {
            end += if octal(end + 1) { 2 } else { 1 };
            found(at);
        }
        at = end;
    }
}

const INCONSISTENT: &str = "digits grouped inconsistently by underscores";
const LARGE: &str = "digit groups should be smaller";
const UNREADABLE: &str = "long literal lacking separators";
const MISTYPED: &str = "mistyped literal suffix";
const MIXED_CASE: &str = "inconsistent casing in hexadecimal literal";
const UNUSUAL: &str = "digits of hex, binary or octal literal not in groups of equal size";
const ZERO_PREFIXED: &str = "this is a decimal constant";

/// The lengths of a UUID's groups of digits.
const UUID: [usize; 5] = [8, 4, 4, 4, 12];

/// The digits of `part` in groups of `size`, from the right or, for a fraction, from the left; with zeros before them when `pads`.
fn group(out: &mut String, part: &str, size: usize, from_the_right: bool, pads: bool) -> Option<()> {
    let part = part.replace('_', "");
    let digits = part.strip_prefix('-').unwrap_or(&part);
    out.push_str(&part[..part.len() - digits.len()]);
    let first = if from_the_right { digits.len().checked_sub(1)? % size + 1 } else { size };
    if pads {
        out.extend(std::iter::repeat_n('0', size - first));
    }
    for (i, digit) in digits.chars().enumerate() {
        if i >= first && (i - first).is_multiple_of(size) {
            out.push('_');
        }
        out.push(digit);
    }
    Some(())
}

/// The number `text` with its digits in groups, as clippy writes it.
pub(crate) fn grouped(text: &str) -> Option<String> {
    Number::of(text)?.grouped()
}

/// The number `text`, which ends in a suffix without its letter, with that.
pub(crate) fn with_letter(text: &str) -> Option<String> {
    Number::of(text)?.with_letter()
}

/// What clippy says of the hexadecimal number `text` in both cases.
pub(crate) fn in_one_case(text: &str) -> Option<Cow<'static, str>> {
    let suffix = Number::of(text)?.suffix;
    let digits = text.strip_prefix("0x")?.strip_suffix(suffix)?;
    let (digits, suffix) =
        if suffix.is_empty() { (digits, String::new()) } else { (digits.strip_suffix('_').unwrap_or(digits), format!("_{suffix}")) };
    Some(format!("consider using `0x{}{suffix}` or `0x{}{suffix}`", digits.to_lowercase(), digits.to_uppercase()).into())
}

/// What clippy says of the decimal number `text` that is taken for its bits.
pub(crate) fn in_other_bases(text: &str) -> Option<Cow<'static, str>> {
    let number = Number::of(text)?;
    let value: u128 = number.integer.replace('_', "").parse().ok()?;
    let to = |digits: String| grouped(&format!("{digits}{}", number.suffix));
    let (binary, hex, octal) = (to(format!("{value:#b}"))?, to(format!("{value:#x}"))?, to(format!("{value:#o}"))?);
    Some(format!("use binary ({binary}), hex ({hex}), or octal ({octal}) notation for better readability").into())
}

/// A number as it is written.
struct Number<'a> {
    text: &'a str,
    radix: u32,
    /// The digits before a fraction and an exponent, without the `0x` or the suffix and an underscore before it.
    integer: &'a str,
    fraction: Option<&'a str>,
    exponent: Option<&'a str>,
    suffix: &'a str,
    float: bool,
}

impl<'a> Number<'a> {
    /// None for what rustc refuses.
    fn of(text: &'a str) -> Option<Number<'a>> {
        let (radix, digits) = match text.get(..2) {
            Some("0x") => (16, &text[2..]),
            Some("0o") => (8, &text[2..]),
            Some("0b") => (2, &text[2..]),
            _ => (10, text),
        };
        let is_digit = |b: u8| b == b'_' || if radix == 16 { b.is_ascii_hexdigit() } else { b.is_ascii_digit() };
        let bytes = digits.as_bytes();
        let run = |from: usize| from + bytes[from..].iter().take_while(|&&b| is_digit(b)).count();
        let mut end = run(0);
        let mut integer = &digits[..end];
        let (mut fraction, mut exponent) = (None, None);
        if radix == 10 {
            if bytes.get(end) == Some(&b'.') {
                let from = end + 1;
                end = run(from);
                fraction = Some(&digits[from..end]);
            }
            if matches!(bytes.get(end), Some(b'e' | b'E')) {
                let from = end + 1;
                end = run(from + usize::from(matches!(bytes.get(from), Some(b'+' | b'-'))));
                exponent = Some(&digits[from..end]);
                // As clippy cuts it: one underscore before the `e` is the exponent's.
                let mantissa = fraction.as_mut().unwrap_or(&mut integer);
                *mantissa = mantissa.strip_suffix('_').unwrap_or(mantissa);
            }
        }
        let suffix = &digits[end..];
        let float = fraction.is_some() || exponent.is_some() || matches!(suffix, "f16" | "f32" | "f64" | "f128");
        let integer_suffix =
            matches!(suffix, "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64" | "u128" | "usize");
        if !suffix.is_empty() && (float && !matches!(suffix, "f16" | "f32" | "f64" | "f128") || !float && !integer_suffix) {
            return None;
        }
        if !suffix.is_empty() {
            let last = exponent.as_mut().or(fraction.as_mut()).unwrap_or(&mut integer);
            *last = last.strip_suffix('_').unwrap_or(last);
        }
        // `0x` alone and the like.
        integer.bytes().any(|b| b != b'_').then_some(Number { text, radix, integer, fraction, exponent, suffix, float })
    }

    /// How clippy writes it: in groups of three digits, or of four when it is binary or hexadecimal. `None` where a part has no digit.
    fn grouped(&self) -> Option<String> {
        let (prefix, size) = match self.radix {
            16 => ("0x", 4),
            8 => ("0o", 3),
            2 => ("0b", 4),
            _ => ("", 3),
        };
        let mut out = prefix.to_string();
        group(&mut out, self.integer, size, true, self.radix == 16)?;
        if let Some(fraction) = self.fraction {
            out.push('.');
            group(&mut out, fraction, size, false, false)?;
        }
        if let Some(exponent) = self.exponent {
            if !exponent.is_empty() && exponent != "0" {
                // The `e`, and the underscore before it.
                let at = self.text.find(['e', 'E'])?;
                out.push_str(&self.text[if self.text[..at].ends_with('_') { at - 1 } else { at }..=at]);
                group(&mut out, exponent, size, true, false)?;
            } else if exponent == "0" && self.fraction.is_none() && self.suffix.is_empty() {
                out.push_str(".0");
            }
        }
        if !self.suffix.is_empty() {
            out.push_str(if out.ends_with('.') { "0_" } else { "_" });
            out.push_str(self.suffix);
        }
        Some(out)
    }

    /// `1_32` as `1_i32`.
    fn with_letter(mut self) -> Option<String> {
        if !self.is_mistyped() {
            return None;
        }
        let part = self.exponent.as_mut().unwrap_or(&mut self.integer);
        let (_, last) = part.rsplit_once('_')?;
        // The underscore stays, as in clippy, for which an exponent of `0_` isn't one of `0`.
        *part = &part[..part.len() - last.len()];
        let letter = if self.exponent.is_some() {
            'f'
        } else {
            let value = u64::from_str_radix(&self.integer.replace('_', ""), self.radix).ok()?;
            let is_signed = match last {
                "8" => i8::try_from(value).is_ok(),
                "16" => i16::try_from(value).is_ok(),
                "32" => i32::try_from(value).is_ok(),
                _ => i64::try_from(value).is_ok(),
            };
            if is_signed { 'i' } else { 'u' }
        };
        Some(format!("{}_{letter}{last}", self.grouped()?))
    }

    /// `fractions` is `unreadable-literal-lint-fractions` in clippy.toml.
    fn lints(&self, fractions: bool) -> Vec<(Lint, &'static str)> {
        let mut out = Vec::new();
        if self.radix == 10 && !self.float && self.text.starts_with('0') && self.integer.bytes().any(|b| b.is_ascii_digit() && b != b'0') {
            out.push((Lint::ZeroPrefixedLiteral, ZERO_PREFIXED));
        }
        let has = |letters: fn(&u8) -> bool| self.integer.as_bytes().iter().any(letters);
        if self.radix == 16 && has(u8::is_ascii_lowercase) && has(u8::is_ascii_uppercase) {
            out.push((Lint::MixedCaseHexLiterals, MIXED_CASE));
        }
        if self.is_mistyped() {
            out.push((Lint::MistypedLiteralSuffixes, MISTYPED));
        } else if !self.is_uuid() {
            out.extend(self.grouping(fractions));
        }
        out
    }

    /// `1_32` for `1_i32`.
    fn is_mistyped(&self) -> bool {
        if !self.suffix.is_empty() {
            return false;
        }
        if let Some(exponent) = self.exponent {
            return exponent.rsplit_once('_').is_some_and(|(_, last)| matches!(last, "32" | "64"));
        }
        if self.fraction.is_some() {
            return false;
        }
        let Some((main, last)) = self.integer.rsplit_once('_') else { return false };
        let Ok(value) = u64::from_str_radix(&main.replace('_', ""), self.radix) else { return false };
        match last {
            "8" => u8::try_from(value).is_ok(),
            "16" => u16::try_from(value).is_ok(),
            "32" => u32::try_from(value).is_ok(),
            "64" => true,
            _ => false,
        }
    }

    fn is_uuid(&self) -> bool {
        self.radix == 16 && self.integer.split('_').map(str::len).eq(UUID)
    }

    fn grouping(&self, fractions: bool) -> Option<(Lint, &'static str)> {
        let integer = match self.group_size(self.integer.split('_'), true) {
            Ok(size) => size,
            Err(lint) => return Some(lint),
        };
        let fraction = match self.fraction.map(|f| (f, self.group_size(f.rsplit('_'), fractions))) {
            None => return None,
            Some((text, Ok(size))) => (text, size),
            Some((_, Err(lint))) => return Some(lint),
        };
        let consistent = match (integer, fraction.1) {
            (None, None) => true,
            (Some(size), None) => fraction.0.len() <= size,
            (None, Some(size)) => self.integer.len() <= size,
            (Some(a), Some(b)) => a == b,
        };
        (!consistent).then_some((Lint::InconsistentDigitGrouping, INCONSISTENT))
    }

    /// How many digits a group has, if there are groups. An error ends the check with what it found, `unreadable_literal`
    /// only if `unreadable` says so.
    fn group_size<'g>(&self, groups: impl Iterator<Item = &'g str>, unreadable: bool) -> Result<Option<usize>, (Lint, &'static str)> {
        let mut groups = groups.map(str::len);
        let first = groups.next().unwrap_or(0);
        // As in clippy, the second group of a number that isn't decimal is gone below.
        if self.radix != 10
            && let Some(second) = groups.next()
            && (!groups.all(|size| size == second) || first > second)
        {
            return Err((Lint::UnusualByteGroupings, UNUSUAL));
        }
        match groups.next() {
            Some(second) if !groups.all(|size| size == second) || first > second => Err((Lint::InconsistentDigitGrouping, INCONSISTENT)),
            Some(second) if second > 4 => Err((Lint::LargeDigitGroups, LARGE)),
            Some(second) => Ok(Some(second)),
            None if unreadable && first > 5 => Err((Lint::UnreadableLiteral, UNREADABLE)),
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use super::octal_escapes;
    use crate::{Config, Level, Lint, lint_source};

    #[test]
    fn an_escape_is_found_where_it_starts() {
        let at = |text: &str| {
            let mut out = Vec::new();
            octal_escapes(text, |at| out.push(at));
            out
        };
        assert_eq!(at(r"a\033\\012\0\07\08\0"), [1, 12]);
        assert_eq!(at(r"\0123\01"), [0, 5]);
        assert_eq!(at("\\"), [] as [usize; 0]);
        assert_eq!(places(Lint::OctalEscapes, "const A: &[u8] = b\"é\\033\";"), [(1, 21)]);
        for text in ["r\"\\033\"", "br\"\\033\"", "cr#\"\\033\"#", "'\\0'"] {
            assert_eq!(places(Lint::OctalEscapes, &format!("fn f() {{ g({text}) }}")), [], "{text}");
        }
    }

    #[test]
    fn a_float_is_grouped_on_both_sides() {
        let is = |text: &str| !found(Lint::InconsistentDigitGrouping, &format!("const A: f64 = {text};")).is_empty();
        for text in ["1_23_456.5", "1_234.56789", "12345.678_9", "1_23_4e5", "1_23_4f32", "1_23_4_f32", "1.1_23_4567"] {
            assert!(is(text), "{text}");
        }
        for text in ["1_234.567_8", "1_234.5", "1_234.567891", "1_234e1_2_34", "1.", "1_23", "0.1", "1_2x"] {
            assert!(!is(text), "{text}");
        }
    }

    #[test]
    fn clippy_toml_says_whether_a_long_fraction_is_unreadable() {
        let mut config = Config::default();
        config.set(Lint::DeadCode, Level::Allow);
        let count = |config: &Config| lint_source("const A: f64 = 1_234.1234567;", config).len();
        assert_eq!(count(&config), 0);
        config.apply_clippy_toml("unreadable-literal-lint-fractions = false").expect("valid");
        assert_eq!(count(&config), 1);
    }

    #[test]
    fn a_long_number_is_unreadable_and_a_long_group_is_large() {
        let mut config = Config::default();
        config.set(Lint::DeadCode, Level::Allow);
        config.set(Lint::UnreadableLiteral, Level::Warn);
        config.set(Lint::LargeDigitGroups, Level::Warn);
        let at = |text: &str, config: &Config| {
            lint_source(&format!("const A: f64 = {text};"), config).iter().map(|f| (f.lint, f.message.clone())).collect::<Vec<_>>()
        };
        assert_eq!(at("123456", &config), [(Lint::UnreadableLiteral, "long literal lacking separators".into())]);
        assert_eq!(at("12_34567", &config), [(Lint::LargeDigitGroups, "digit groups should be smaller".into())]);
        assert_eq!(at("12345.5", &config), []);
        // The option of clippy.toml: the digits after the point aren't looked at, and a long number there is no longer one.
        assert_eq!(at("1.1234567", &config).len(), 1);
        config.apply_clippy_toml("unreadable-literal-lint-fractions = false").expect("valid");
        assert_eq!(at("1.1234567", &config), []);
        assert_eq!(at("1234567.5", &config).len(), 1);
    }

    #[test]
    fn a_hex_number_s_digits_are_no_suffix() {
        assert_eq!(places(Lint::MixedCaseHexLiterals, "const A: u32 = 0x1Af32;"), [(1, 16)]);
        assert_eq!(places(Lint::MixedCaseHexLiterals, "const A: u32 = 0xAFu32;"), []);
        assert_eq!(places(Lint::UnusualByteGroupings, "const A: u32 = 0x12345678_1234_1234_1234_123456789012;"), []);
    }
}
