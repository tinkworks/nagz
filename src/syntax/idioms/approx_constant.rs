//! `approx_constant`: a float literal that is a constant of `std::f64::consts`, to the digits it has.

use super::{Sink, msrv_allows};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};
use std::f64::consts;

/// The constant, its name, the digits a literal must have for it, and the minor version of Rust that has it (0 for all).
const KNOWN: [(f64, &str, usize, u32); 21] = [
    (consts::E, "E", 4, 0),
    (consts::FRAC_1_PI, "FRAC_1_PI", 4, 0),
    (consts::FRAC_1_SQRT_2, "FRAC_1_SQRT_2", 5, 0),
    (consts::FRAC_2_PI, "FRAC_2_PI", 5, 0),
    (consts::FRAC_2_SQRT_PI, "FRAC_2_SQRT_PI", 5, 0),
    (consts::FRAC_PI_2, "FRAC_PI_2", 5, 0),
    (consts::FRAC_PI_3, "FRAC_PI_3", 5, 0),
    (consts::FRAC_PI_4, "FRAC_PI_4", 5, 0),
    (consts::FRAC_PI_6, "FRAC_PI_6", 5, 0),
    (consts::FRAC_PI_8, "FRAC_PI_8", 5, 0),
    (consts::LN_2, "LN_2", 5, 0),
    (consts::LN_10, "LN_10", 5, 0),
    (consts::LOG2_10, "LOG2_10", 5, 43),
    (consts::LOG2_E, "LOG2_E", 5, 0),
    (consts::LOG10_2, "LOG10_2", 5, 43),
    (consts::LOG10_E, "LOG10_E", 5, 0),
    (consts::PI, "PI", 3, 0),
    (consts::SQRT_2, "SQRT_2", 5, 0),
    (consts::TAU, "TAU", 3, 47),
    (consts::EULER_GAMMA, "EULER_GAMMA", 5, 94),
    (consts::GOLDEN_RATIO, "GOLDEN_RATIO", 5, 94),
];

pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&super::Place<'_>>, sink: &mut Sink<'_>) {
    let Some(literal) = ast::Literal::cast(node.clone()) else { return };
    let token = literal.token();
    if !matches!(token.kind(), SyntaxKind::FLOAT_NUMBER | SyntaxKind::INT_NUMBER) || token.text().len() < 4 {
        return;
    }
    // An attribute's value isn't an expression to clippy's late pass.
    if node.ancestors().any(|n| n.kind() == SyntaxKind::ATTR) {
        return;
    }
    if let Some((message, _)) = known(token.text()).find(|&(_, since)| since == 0 || msrv_allows(node, outside, config, since)) {
        sink(Lint::ApproxConstant, node, token.text_range().start(), message.into());
    }
}

/// What clippy says of a literal that is written `text`, for each constant that it is near, and the minor version of Rust 1 that
/// has it.
pub(crate) fn known(text: &str) -> impl Iterator<Item = (String, u32)> + use<> {
    let read = float(text).and_then(|(symbol, module)| Some((symbol.parse::<f64>().ok()?, symbol, module)));
    read.into_iter().flat_map(|(value, symbol, module)| {
        let near = KNOWN.into_iter().filter(move |&(constant, _, digits, _)| is_approx(constant, &symbol, value, digits));
        near.map(move |(_, name, _, since)| (format!("approximate value of `{module}::consts::{name}` found"), since))
    })
}

/// Is `text`, a number, a constant that some version of Rust has?
pub(crate) fn is_known(text: &str) -> bool {
    text.len() >= 4
        && float(text).is_some_and(|(symbol, _)| {
            symbol
                .parse::<f64>()
                .is_ok_and(|value| KNOWN.iter().any(|&(constant, _, digits, _)| is_approx(constant, &symbol, value, digits)))
        })
}

/// The digits of a float literal as rustc keeps them (no underscores, no suffix) and the module of the constants that
/// it could be one of. `None` for an integer.
fn float(text: &str) -> Option<(String, &'static str)> {
    if text.starts_with("0x") || text.starts_with("0o") || text.starts_with("0b") {
        return None;
    }
    for (suffix, module) in [("f16", "f16"), ("f32", "f32"), ("f64", "f64"), ("f128", "f128")] {
        if let Some(body) = text.strip_suffix(suffix) {
            return Some((body.replace('_', ""), module));
        }
    }
    text.contains(['.', 'e', 'E']).then(|| (text.replace('_', ""), "f{32, 64}"))
}

fn digits_after_dot(input: &str) -> usize {
    input.char_indices().find(|(_, ch)| *ch == '.').map_or(0, |(i, _)| input.len() - i - 1)
}

/// `false` when `value` has fewer than `min_digits`; else whether it is `constant` to the digits it has.
fn is_approx(constant: f64, value: &str, float: f64, min_digits: usize) -> bool {
    if value.len() <= min_digits {
        false
    } else if float.to_string().len() > min_digits && constant.to_string().starts_with(&float.to_string()) {
        true
    } else {
        // A truncated constant: the constant at the width and the precision of `value`.
        let width = value.len();
        let precision = digits_after_dot(value);
        value == format!("{constant:0width$.precision$}")
    }
}

#[cfg(test)]
mod tests {
    use crate::Lint;
    use crate::syntax::tests::found;

    #[test]
    fn a_float_that_is_a_constant_is_found() {
        let text = "fn f() { let a = 3.14159; let b = 2.718_281_8_f32; let c = 1.5; let d = 3.14; let e = 0x3f32; }";
        let found = found(Lint::ApproxConstant, text);
        let places: Vec<_> = found.iter().map(|f| (f.0, f.1)).collect();
        assert_eq!(places, [(1, 18), (1, 35), (1, 73)]);
        assert_eq!(found[1].2, "approximate value of `f32::consts::E` found");
    }
}
