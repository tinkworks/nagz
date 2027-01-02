//! `float_cmp_const` of clippy's `restriction` group: `a == ONE`, of floats.
//!
//! Ported from `operators/float_cmp.rs` in clippy (rust-clippy at `rust-1.100.0`), a late pass, which has `float_cmp` for two floats that are no constant's.
//! The value of a constant is [`fold`]ed, and the type of what isn't one is read where it is written, with what only [`Cx::exact`] tells.

use super::arguments::{self, OwnMacros};
use super::arithmetic::{DEEPEST, Folded, From, fold};
use super::constructs::is_checked;
use super::idioms::around;
use super::options::ty::{Cx, Ty};
use super::scan::Demand;
use super::usages::late_start;
use super::{Place, Sink, bare};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, BinaryOp, CmpOp, HasArgList, HasName};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::FloatCmpConst];

const LINT: Lint = Lint::FloatCmpConst;

const ON: Demand = Demand::of(LINTS);

/// What a finding says.
pub(super) const MESSAGE: &str = "strict comparison of `f32` or `f64` constant";

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    kind == SyntaxKind::BIN_EXPR
}

/// Can the token have the lint find something in the arguments of a macro of std's? `last` is the kind of the token before it: `==` is two of them. What is
/// compared has to be beside something that may be a constant.
pub(super) fn may_matter(token: &SyntaxToken, last: SyntaxKind) -> bool {
    token.kind() == SyntaxKind::EQ
        && matches!(last, SyntaxKind::EQ | SyntaxKind::BANG)
        && token.parent().is_some_and(|tree| names_a_constant(&tree))
}

/// Is the lint on?
pub(super) fn is_on() -> bool {
    ON.is_there()
}

/// Run the lint on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !wants(node.kind()) || !ON.is_there() || !may_compare(node) {
        return;
    }
    let Some(compared) = ast::BinExpr::cast(node.clone()) else { return };
    if !matches!(compared.op_kind(), Some(BinaryOp::CmpOp(CmpOp::Eq { .. }))) {
        return;
    }
    let (Some(left), Some(right)) = (compared.lhs(), compared.rhs()) else { return };
    let cx = Cx::new(node, outside).exact(own);
    let sides = [value(&left, &cx), value(&right, &cx)];
    let is_one = sides.contains(&Value::Constant) && sides.iter().all(|v| matches!(v, Value::Constant | Value::Other));
    if is_one && is_a_float(&left, sides[0], &cx) && !compares(node, outside) && is_checked(node, config, outside) {
        sink(LINT, node, late_start(node), MESSAGE.into());
    }
}

/// Is the operator of `node` a `==` or a `!=`, and is there a name in it that starts as that of a constant? Off the green tree: most have neither.
fn may_compare(node: &SyntaxNode) -> bool {
    let compares = node.green().children().filter_map(|c| c.as_token().map(|t| matches!(t.text(), "==" | "!="))).any(|is| is);
    compares && names_a_constant(node)
}

/// Has `name` no small letter, as the name of a constant has none?
fn is_like_a_constant(name: &str) -> bool {
    name.starts_with(|c: char| c.is_uppercase()) && !name.contains(char::is_lowercase)
}

/// Is there a name in `node` that is like that of a constant?
fn names_a_constant(node: &SyntaxNode) -> bool {
    super::any_token(node, |kind, text| SyntaxKind::from(kind) == SyntaxKind::IDENT && is_like_a_constant(bare(text)))
}

/// Is `call`, of the macro `name` with the arguments `tree`, an `assert_eq!` or an `assert_ne!` of std's on a float constant? Whatever it is compared with
/// counts here, zero too.
pub(super) fn assertion(
    call: &SyntaxNode,
    name: &SyntaxToken,
    tree: &SyntaxNode,
    config: &Config,
    own: &OwnMacros<'_>,
    outside: Option<&Place<'_>>,
) -> bool {
    let name = bare(name.text());
    if !matches!(name.strip_prefix("debug_").unwrap_or(name), "assert_eq" | "assert_ne") || !ON.is_there() || !names_a_constant(tree) {
        return false;
    }
    if !ast::MacroCall::cast(call.clone()).is_some_and(|c| arguments::is_std(&c, own))
        || own.is_like_std(name, outside.map_or(call, Place::outermost))
        || !is_checked(call, config, outside)
    {
        return false;
    }
    let Some((all, _)) = arguments::given(tree, own.year) else { return false };
    let mut compared = all.arg_list().into_iter().flat_map(|l| l.args());
    let (Some(left), Some(right)) = (compared.next(), compared.next()) else { return false };
    let place = Place { call, outside, format: Some(2), depth: outside.map_or(0, |p| p.depth + 1) };
    let cx = Cx::new(all.syntax(), Some(&place)).exact(own);
    let first = value(&left, &cx);
    (first == Value::Constant || value(&right, &cx) == Value::Constant) && is_a_float(&left, first, &cx)
}

/// What one side of a comparison is to the lint.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Value {
    /// A float that an item gives, which isn't zero or infinite.
    Constant,
    /// One of a value that anything may be compared with: a zero or an infinity.
    Allowed,
    /// A float that is written here, or what is no constant.
    Other,
    /// What nagz can't tell.
    Unknown,
}

/// `e` without the references and parentheses, which a comparison looks through.
fn peeled(e: &ast::Expr) -> ast::Expr {
    let mut e = e.clone();
    loop {
        e = match &e {
            ast::Expr::ParenExpr(p) => p.expr(),
            ast::Expr::RefExpr(r) if r.mut_token().is_none() && r.raw_token().is_none() => r.expr(),
            _ => return e,
        }
        .unwrap_or_else(|| e.clone());
        crate::work::step(1);
        if matches!(&e, ast::Expr::ParenExpr(p) if p.expr().is_none()) || matches!(&e, ast::Expr::RefExpr(r) if r.expr().is_none()) {
            return e;
        }
    }
}

fn value(e: &ast::Expr, cx: &Cx<'_>) -> Value {
    let e = peeled(e);
    match fold(&e, cx, DEEPEST) {
        // One that is no whole `f32` may be infinite there.
        Folded::Float(n, _) if n.is_finite() && n.abs() > f64::from(f32::MAX) => Value::Unknown,
        Folded::Float(n, _) if n == 0.0 || n.is_infinite() => Value::Allowed,
        Folded::Float(_, From::Item) => Value::Constant,
        Folded::Float(_, From::Here) | Folded::Not => Value::Other,
        // A function of the file is none that clippy knows the value of.
        Folded::Unknown if matches!(&e, ast::Expr::CallExpr(_)) && cx.expr(&e) == Ty::Float => Value::Other,
        Folded::Int(..) | Folded::Unknown => Value::Unknown,
    }
}

/// Is `e`, which is a `value`, a float?
fn is_a_float(e: &ast::Expr, value: Value, cx: &Cx<'_>) -> bool {
    value == Value::Constant || cx.expr(e).peeled() == Ty::Float
}

/// Is the item around `node` one that compares, by its name: `eq`, `is_nan`, `eq_a` or `a_eq`?
fn compares(node: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    let item = around(node, outside).into_iter().skip(1).find(|n| ast::Item::can_cast(n.kind()) && n.kind() != SyntaxKind::MACRO_CALL);
    let name = item.and_then(ast::AnyHasName::cast).and_then(|i| i.name());
    name.is_some_and(|n| {
        let name = bare(n.text());
        matches!(name, "eq" | "is_nan" | "ne") || name.starts_with("eq_") || name.ends_with("_eq")
    })
}

/// What the lint gets wrong ([`Lint::gap`]).
pub(crate) const GAP: &str = "a constant is known where the file has it by its name alone, in capital letters, and its value is made of literals and operators: one by a path (`Self::A`, `other::A`), of another file or of \
     an array is missed, and so is a comparison whose left side isn't known to be a float, one with what a macro writes, and code under a `cfg` that nagz can't tell to be on here";

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use crate::Lint;

    // The answers in these tests are clippy 1.100.1's (2026-12-31).

    fn count(body: &str) -> usize {
        places(
            Lint::FloatCmpConst,
            &format!("const TWO: f64 = 2.0; const NONE: f64 = 0.0; const N: u8 = 1; fn f(a: f64, s: S, n: u8) {{ {body} }}"),
        )
        .len()
    }

    #[test]
    fn a_float_constant_is_compared() {
        for body in
            ["a == TWO;", "TWO != a;", "a == -TWO;", "a == TWO * 2.0;", "n as f64 == TWO;", "&a == &TWO;", "println!(\"{}\", a == TWO);"]
        {
            assert_eq!(count(body), 1, "{body}");
        }
        for body in
            ["a == 1.0;", "a == NONE;", "TWO == 0.0;", "a == f64::MAX;", "a < TWO;", "n == N;", "a == f64::INFINITY;", "a == TWO - 2.0;"]
        {
            assert_eq!(count(body), 0, "{body}");
        }
    }

    #[test]
    fn the_left_side_is_known_to_be_a_float() {
        assert_eq!(count("s == TWO;"), 0);
        assert_eq!(count("TWO == s;"), 1);
    }

    #[test]
    fn a_function_that_compares_has_none() {
        let of = |name: &str| places(Lint::FloatCmpConst, &format!("const TWO: f64 = 2.0; fn {name}(a: f64) -> bool {{ a == TWO }}")).len();
        assert_eq!(["eq", "ne", "is_nan", "eq_a", "a_eq", "equal"].map(of), [0, 0, 0, 0, 0, 1]);
    }

    #[test]
    fn an_assertion_counts_whatever_the_other_side_is() {
        for body in ["assert_eq!(a, TWO);", "assert_ne!(TWO, 0.0, \"a\");", "debug_assert_eq!(&a, &TWO);"] {
            assert_eq!(count(body), 1, "{body}");
        }
        assert_eq!(count("assert_eq!(a, NONE); assert_eq!(a, 1.0); assert_eq!(n, N);"), 0);
    }
}
