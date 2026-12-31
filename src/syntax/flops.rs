//! `imprecise_flops` and `suboptimal_flops` of clippy's `nursery` group: what a method of std's computes more exactly, or faster.
//!
//! Ported from `floating_point_arithmetic/` of clippy (rust-clippy at `rust-1.100.0`), a late pass with a check for each shape. A float is known as for the
//! lints of `arithmetic.rs`, with [`Cx::exact`]; the checks on `if a > 0.0 { a } else { -a }`, on the quotient of two logarithms and on angles ask for no type,
//! as clippy's don't.

use super::arguments::OwnMacros;
use super::arithmetic::{DEEPEST, Folded, From, fold};
use super::calls::ends_in;
use super::constructs::is_checked;
use super::flow::spanless::Eq;
use super::idioms::resolve::{Ns, std_path};
use super::idioms::{around, msrv_allows, peel_parens};
use super::options::ty::{Cx, Ty};
use super::scan::Demand;
use super::usages::late_start;
use super::{Place, Sink, bare};
use crate::tokens::const_context;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, ArithOp, AstNode, BinaryOp, CmpOp, HasArgList, UnaryOp};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::ImpreciseFlops, Lint::SuboptimalFlops];

const ANY: Demand = Demand::of(LINTS);
const ON_SUMS: Demand = Demand::of(&[Lint::SuboptimalFlops]);

/// The Rust in which a `const fn` may call `mul_add`.
const MUL_ADD: u32 = 94;
/// The Rust in which one may call `abs`, `to_degrees` and `to_radians`.
const ABS: u32 = 85;

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::BIN_EXPR | SyntaxKind::IF_EXPR | SyntaxKind::METHOD_CALL_EXPR)
}

/// Run the lints of this module on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !ANY.is_there() {
        return;
    }
    let sink: &mut Sink<'_> = &mut |lint, at: &SyntaxNode, start, message| {
        if is_checked(at, config, outside) {
            sink(lint, at, start, message);
        }
    };
    let at = At { node, config, own, outside };
    match node.kind() {
        SyntaxKind::BIN_EXPR => at.operator(sink),
        SyntaxKind::IF_EXPR if ON_SUMS.is_there() => at.size(sink),
        SyntaxKind::METHOD_CALL_EXPR => at.method(sink),
        _ => {}
    }
}

/// Can the token have one of these lints find something in the arguments of a macro of std's?
pub(super) fn may_matter(kind: SyntaxKind, text: &str) -> bool {
    use SyntaxKind as K;
    match kind {
        K::MINUS => true,
        K::PLUS | K::SLASH | K::PLUSEQ | K::MINUSEQ => ON_SUMS.is_there(),
        K::IDENT => is_a_method(bare(text)),
        _ => false,
    }
}

/// Is one of the lints that [`may_matter`] is for on?
pub(super) fn is_on() -> bool {
    ANY.is_there()
}

fn is_a_method(name: &str) -> bool {
    matches!(name, "ln" | "log" | "powf" | "powi" | "sqrt")
}

/// The node that is looked at, and where it is.
struct At<'a> {
    node: &'a SyntaxNode,
    config: &'a Config,
    own: &'a OwnMacros<'a>,
    outside: Option<&'a Place<'a>>,
}

/// The constants of std's that these lints look for, which [`fold`] has no value of.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Known {
    E,
    Pi,
}

impl<'a> At<'a> {
    fn cx(&self) -> Cx<'a> {
        Cx::new(self.node, self.outside).exact(self.own)
    }

    fn report(&self, lint: Lint, message: &'static str, sink: &mut Sink<'_>) {
        sink(lint, self.node, late_start(self.node), message.into());
    }

    /// May the crate have no std, where these methods aren't?
    fn may_have_no_std(&self) -> bool {
        self.config.no_std || self.config.names_no_std
    }

    /// Is `node` in the body of a constant or of a `const fn`? A closure there has a body of its own.
    fn is_constant(&self) -> bool {
        let of = |n: &SyntaxNode| match ast::Fn::cast(n.clone()) {
            Some(function) => Some(function.const_token().is_some()),
            None if ast::BlockExpr::cast(n.clone()).is_some_and(|b| b.async_token().is_some()) => Some(false),
            None => const_context(n),
        };
        around(self.node, self.outside).iter().find_map(of).unwrap_or(false)
    }

    /// May the method be called here, one that a `const fn` may call since Rust 1.`since`?
    fn may_call(&self, since: u32) -> bool {
        !self.is_constant() || msrv_allows(self.node, self.outside, self.config, since)
    }

    /// The constant of std's that `e` is, by its path or an import.
    fn known(&self, e: &ast::Expr) -> Option<Known> {
        let Some(ast::Expr::PathExpr(p)) = peel_parens(e.clone()) else { return None };
        let path = p.path()?;
        let last = path.segment()?.name_ref()?;
        if !matches!(last.text(), "E" | "PI") {
            return None;
        }
        let is_one = |p: &[String]| match p {
            [std, float, consts, _] => std == "std" && matches!(float.as_str(), "f32" | "f64") && consts == "consts",
            _ => false,
        };
        let found = std_path(&path, Ns::Value, self.node, self.outside, &is_one).filter(|p| is_one(p))?;
        match found.last()?.as_str() {
            "E" => Some(Known::E),
            "PI" => Some(Known::Pi),
            _ => None,
        }
    }

    /// The value of `e` as a float, and where its parts are.
    fn float(&self, e: &ast::Expr) -> Option<(f64, From)> {
        match fold(e, &self.cx(), DEEPEST) {
            Folded::Float(n, from) => Some((n, from)),
            _ => None,
        }
    }

    /// Is `e` a float of the value `n`?
    fn is_float(&self, e: &ast::Expr, n: f64) -> bool {
        self.float(e).is_some_and(|(found, _)| is(found, n))
    }

    /// Is `e` the integer 2?
    fn is_two(&self, e: &ast::Expr) -> bool {
        matches!(fold(e, &self.cx(), DEEPEST), Folded::Int(2, _))
    }

    fn is_of_float(&self, e: &ast::Expr) -> bool {
        self.known(e).is_some() || self.cx().expr(e) == Ty::Float
    }

    /// `a.ln()`, `a.log(2.0)`, `a.powf(2.0)`, `a.powi(2)` and `a.sqrt()`.
    fn method(&self, sink: &mut Sink<'_>) {
        if !ends_in(self.node, Some(SyntaxKind::NAME_REF), |name| is_a_method(bare(name))) {
            return;
        }
        let Some((name, on, arguments)) = called(ast::Expr::cast(self.node.clone()).as_ref()) else { return };
        if self.may_have_no_std() || !self.is_of_float(&on) || self.is_constant() {
            return;
        }
        match (name.as_str(), arguments.as_slice()) {
            ("ln", []) => {
                if let Some((a, b)) = sides(&on, ArithOp::Add)
                    && (self.is_float(&a, 1.0) || self.is_float(&b, 1.0))
                {
                    self.report(Lint::ImpreciseFlops, "ln(1 + x) can be computed more accurately", sink);
                }
            }
            ("log", [base]) => {
                // One that is a constant of the crate's may be set to another.
                let is_written = |n| self.float(base).is_some_and(|(found, from)| from == From::Here && is(found, n));
                if is_written(2.0) || is_written(10.0) || self.known(base) == Some(Known::E) {
                    self.report(Lint::SuboptimalFlops, "logarithm for bases 2, 10 and e can be computed more accurately", sink);
                }
            }
            ("powf", [power]) => self.power(&on, power, sink),
            ("powi", [power]) if self.is_two(power) => self.square(sink),
            ("sqrt", []) if self.is_a_hypotenuse(&on) => {
                self.report(Lint::ImpreciseFlops, "hypotenuse can be computed more accurately", sink);
            }
            _ => {}
        }
    }

    /// `on.powf(power)`.
    fn power(&self, on: &ast::Expr, power: &ast::Expr, sink: &mut Sink<'_>) {
        if self.is_float(on, 2.0) || self.known(on) == Some(Known::E) {
            self.report(Lint::SuboptimalFlops, "exponent for bases 2 and e can be computed more accurately", sink);
        }
        let Some((power, _)) = self.float(power) else { return };
        if is(power, 0.5) {
            self.report(Lint::SuboptimalFlops, "square-root of a number can be computed more efficiently and accurately", sink);
        } else if is(power, 1.0 / 3.0) {
            self.report(Lint::ImpreciseFlops, "cube-root of a number can be computed more accurately", sink);
        } else if is(power.fract().abs(), 0.0) && (-16_777_215.0..16_777_216.0).contains(&power) {
            // For an `f64` clippy goes further, and which of the two it is isn't known here.
            self.report(Lint::SuboptimalFlops, "exponentiation with integer powers can be computed more efficiently", sink);
        }
    }

    /// `a.powi(2) + b`, for the `a.powi(2)`.
    fn square(&self, sink: &mut Sink<'_>) {
        let Some(sum) = parent(self.node).filter(is_a_sum) else { return };
        if !self.is_under_a_root(&sum) {
            let message = "multiply and add expressions can be calculated more efficiently and accurately";
            sink(Lint::SuboptimalFlops, &sum, late_start(&sum), message.into());
        }
    }

    /// Is `sum` what `(a * a + b * b).sqrt()` has the root of, for which `imprecise_flops` has the call?
    fn is_under_a_root(&self, sum: &SyntaxNode) -> bool {
        let root = parent(sum).filter(|p| p.kind() == SyntaxKind::METHOD_CALL_EXPR);
        let called = called(root.and_then(ast::Expr::cast).as_ref());
        called.is_some_and(|(name, on, _)| name == "sqrt" && self.is_a_hypotenuse(&on))
    }

    /// Is `e` one of `a * a + b * b`, `a.powi(2) + b.powi(2)` and `a.mul_add(a, b * b)`?
    fn is_a_hypotenuse(&self, e: &ast::Expr) -> bool {
        let is_squared = |e: &ast::Expr| sides(e, ArithOp::Mul).is_some_and(|(a, b)| is_one_value(&a, &b));
        if let Some((a, b)) = sides(e, ArithOp::Add) {
            let is_powi = |e: &ast::Expr| {
                called(Some(e)).is_some_and(|(name, _, arguments)| name == "powi" && matches!(arguments.as_slice(), [n] if self.is_two(n)))
            };
            return (is_squared(&a) && is_squared(&b)) || (is_powi(&a) && is_powi(&b));
        }
        let Some((name, on, arguments)) = called(Some(e)) else { return false };
        matches!(arguments.as_slice(), [a, b] if name == "mul_add" && is_one_value(&on, a) && is_squared(b) && self.is_of_float(&on))
    }

    /// `a * b + c`, `a.exp() - 1.0`, `a.ln() / b.ln()` and `a * PI / 180.0`.
    fn operator(&self, sink: &mut Sink<'_>) {
        let Some(whole) = ast::BinExpr::cast(self.node.clone()) else { return };
        let (op, sets) = match whole.op_kind() {
            Some(BinaryOp::ArithOp(op @ (ArithOp::Add | ArithOp::Sub | ArithOp::Div))) => (op, false),
            Some(BinaryOp::Assignment { op: Some(op @ (ArithOp::Add | ArithOp::Sub)) }) => (op, true),
            _ => return,
        };
        let (Some(a), Some(b)) = (whole.lhs().and_then(peel_parens), whole.rhs().and_then(peel_parens)) else { return };
        if op == ArithOp::Div {
            self.quotient(&a, &b, sink);
            return;
        }
        if self.may_have_no_std() {
            return;
        }
        if op == ArithOp::Sub
            && !sets
            && called(Some(&a)).is_some_and(|(name, on, arguments)| name == "exp" && arguments.is_empty() && self.is_of_float(&on))
            && self.is_float(&b, 1.0)
            && !self.is_constant()
        {
            self.report(Lint::ImpreciseFlops, "(e.pow(x) - 1) can be computed more accurately", sink);
        }
        if !ON_SUMS.is_there() {
            return;
        }
        let is_product = |e: &ast::Expr| sides(e, ArithOp::Mul).is_some_and(|(a, b)| self.is_of_float(&a) && self.is_of_float(&b));
        let is_one = (is_product(&b) && self.is_of_float(&a)) || (!sets && is_product(&a) && self.is_of_float(&b));
        if is_one && (sets || !self.is_under_a_root(self.node)) && self.may_call(MUL_ADD) {
            let message = "multiply and add expressions may be calculated more efficiently and accurately";
            self.report(Lint::SuboptimalFlops, message, sink);
        }
    }

    /// `a / b`.
    fn quotient(&self, a: &ast::Expr, b: &ast::Expr, sink: &mut Sink<'_>) {
        if !ON_SUMS.is_there() {
            return;
        }
        if let (Some((of_a, _, by_a)), Some((of_b, _, by_b))) = (called(Some(a)), called(Some(b)))
            && of_a == of_b
            && by_a.len() == by_b.len()
            && (matches!(of_a.as_str(), "ln" | "log2" | "log10")
                || matches!((of_a.as_str(), by_a.as_slice(), by_b.as_slice()), ("log", [a], [b]) if is_one_value(a, b)))
            && !self.may_have_no_std()
            && !self.is_constant()
        {
            self.report(Lint::SuboptimalFlops, "log base can be expressed more clearly", sink);
        }
        let Some((_, by)) = sides(a, ArithOp::Mul) else { return };
        let message = if self.known(b) == Some(Known::Pi) && self.is_float(&by, 180.0) {
            "conversion to degrees can be done more accurately"
        } else if self.known(&by) == Some(Known::Pi) && self.is_float(b, 180.0) {
            "conversion to radians can be done more accurately"
        } else {
            return;
        };
        if self.may_call(ABS) {
            self.report(Lint::SuboptimalFlops, message, sink);
        }
    }

    /// `if a > 0.0 { a } else { -a }`.
    fn size(&self, sink: &mut Sink<'_>) {
        let Some(whole) = ast::IfExpr::cast(self.node.clone()) else { return };
        let Some(ast::ElseBranch::Block(last)) = whole.else_branch() else { return };
        let Some(ast::Expr::BinExpr(asked)) = whole.condition().and_then(peel_parens) else { return };
        let Some(BinaryOp::CmpOp(CmpOp::Ord { ordering, .. })) = asked.op_kind() else { return };
        let (Some(then), Some(last)) = (whole.then_branch().and_then(|b| given_by(&b)), given_by(&last)) else { return };
        let (Some(left), Some(right)) = (asked.lhs(), asked.rhs()) else { return };
        let (is_positive, value) = match (negated(&then), negated(&last)) {
            (Some(inner), _) if is_one_value(&inner, &last) => (false, last),
            (_, Some(inner)) if is_one_value(&then, &inner) => (true, then),
            _ => return,
        };
        let is_zero = |e: &ast::Expr| match fold(e, &self.cx(), DEEPEST) {
            Folded::Int(0, From::Here) => true,
            Folded::Float(n, From::Here) => is(n.abs(), 0.0),
            _ => false,
        };
        let is_greater = ordering == ast::Ordering::Greater;
        let asks_for_positive = if is_zero(&right) && is_one_value(&left, &value) {
            is_greater
        } else if is_zero(&left) && is_one_value(&right, &value) {
            !is_greater
        } else {
            return;
        };
        if self.may_have_no_std() || !self.may_call(ABS) {
            return;
        }
        let message = if asks_for_positive == is_positive {
            "manual implementation of `abs` method"
        } else {
            "manual implementation of negation of `abs` method"
        };
        self.report(Lint::SuboptimalFlops, message, sink);
    }
}

/// Are `a` and `b` one number?
fn is(a: f64, b: f64) -> bool {
    a.to_bits() == b.to_bits()
}

/// Are `a` and `b` one value, with nothing in them that may do something?
fn is_one_value(a: &ast::Expr, b: &ast::Expr) -> bool {
    Eq::new(false).expr(a, b)
}

/// The node that `node` is a part of, without the parentheses around it, which rustc no longer has.
fn parent(node: &SyntaxNode) -> Option<SyntaxNode> {
    node.ancestors().skip(1).find(|n| n.kind() != SyntaxKind::PAREN_EXPR)
}

/// Is `node` `a + b` or `a - b`?
fn is_a_sum(node: &SyntaxNode) -> bool {
    let op = ast::BinExpr::cast(node.clone()).and_then(|b| b.op_kind());
    matches!(op, Some(BinaryOp::ArithOp(ArithOp::Add | ArithOp::Sub)))
}

/// The two sides of `e`, if that is the operator `op`.
fn sides(e: &ast::Expr, op: ArithOp) -> Option<(ast::Expr, ast::Expr)> {
    let ast::Expr::BinExpr(whole) = peel_parens(e.clone())? else { return None };
    if whole.op_kind() != Some(BinaryOp::ArithOp(op)) {
        return None;
    }
    Some((peel_parens(whole.lhs()?)?, peel_parens(whole.rhs()?)?))
}

/// The name, the receiver and the arguments of `e`, if that is the call of a method.
fn called(e: Option<&ast::Expr>) -> Option<(String, ast::Expr, Vec<ast::Expr>)> {
    let ast::Expr::MethodCallExpr(call) = peel_parens(e?.clone())? else { return None };
    Some((bare(call.name_ref()?.text()).to_string(), peel_parens(call.receiver()?)?, call.arg_list()?.args().collect()))
}

/// The value of a block that has nothing else in it.
fn given_by(block: &ast::BlockExpr) -> Option<ast::Expr> {
    let list = block.stmt_list().filter(|l| block.modifier().is_none() && l.statements().next().is_none())?;
    match peel_parens(list.tail_expr()?)? {
        ast::Expr::BlockExpr(inner) => given_by(&inner),
        value => Some(value),
    }
}

/// The `a` of `-a`.
fn negated(e: &ast::Expr) -> Option<ast::Expr> {
    match e {
        ast::Expr::PrefixExpr(p) if p.op_kind() == Some(UnaryOp::Neg) => peel_parens(p.expr()?),
        _ => None,
    }
}

/// What each lint of this module gets wrong ([`Lint::gap`]).
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::ImpreciseFlops => {
            "a float is known by a literal, a written type, a cast, one of std's constants or a method of another: a call on one that isn't known so is missed, and so is one with a constant of \
             another file, one in a package that names `no_std`, one that a macro writes or that is in the arguments of one that isn't std's, and code under a `cfg` that nagz can't tell to be on here"
        }
        Lint::SuboptimalFlops => {
            "a float is known by a literal, a written type, a cast, one of std's constants or a method of another: a sum, a product or a call of one that isn't known so is missed, and so is one with a \
             constant of another file, a `powf` by a whole number of 16,777,216 or more, one in a package that names `no_std`, one that a macro writes or that is in the arguments of one that isn't \
             std's, and code under a `cfg` that nagz can't tell to be on here"
        }
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places, places_with};
    use crate::{Config, Lint};

    // The places and the answers are those of clippy 1.100.1 on the same shapes in the fixtures (2026-12-31); of what a gap names, nagz's.

    /// The columns of `lint` in the body of a function.
    fn columns(lint: Lint, body: &str) -> Vec<u32> {
        let text = format!("use std::f64::consts::{{E, PI}};\nfn f(a: f64, mut b: f64, c: f32, d: i32, e: Other) {{\n{body}\n}}");
        places(lint, &text).into_iter().map(|(_, column)| column).collect()
    }

    #[test]
    fn what_a_method_computes_more_exactly_is_found() {
        for body in [
            "(1.0 + a).ln();",
            "(a + 1.0).ln();",
            "a.exp() - 1.0;",
            "(a.exp()) - (1.0);",
            "c.powf(1.0 / 3.0);",
            "(a * a + b * b).sqrt();",
            "(a.powi(2) + b.powi(2)).sqrt();",
            "a.mul_add(a, b * b).sqrt();",
        ] {
            assert_eq!(columns(Lint::ImpreciseFlops, body), [1], "{body}");
        }
        for body in [
            "(2.0 + a).ln();",
            "(1.0 + a).log2();",
            "(1.0 + e).ln();",
            "a.exp() + 1.0;",
            "1.0 - a.exp();",
            "e.exp() - 1.0;",
            "a.powf(1.0 / 4.0);",
            "(a * a - b * b).sqrt();",
            "(a * b + b * b).sqrt();",
            "(a * a + b).sqrt();",
            "(a.powi(2) + b.powi(3)).sqrt();",
            "a.mul_add(b, b * b).sqrt();",
        ] {
            assert_eq!(columns(Lint::ImpreciseFlops, body), [0; 0], "{body}");
        }
        let message = "ln(1 + x) can be computed more accurately".to_string();
        assert_eq!(found(Lint::ImpreciseFlops, "fn f(a: f64) { (1.0 + a).ln(); }"), [(1, 16, message)]);
    }

    #[test]
    fn what_a_method_computes_faster_is_found() {
        for body in [
            "a * b + 1.0;",
            "1.0 - a * b;",
            "b += a * 2.0;",
            "(a * a + b).sqrt();",
            "a.powi(2) + b;",
            "b - (a.powi(2));",
            "2f64.powf(a);",
            "E.powf(a);",
            "std::f32::consts::E.powf(c);",
            "a.powf(2.0);",
            "a.powf(0.5);",
            "a.log(10.0);",
            "a.log(E);",
            "a.ln() / b.ln();",
            "a.log(5.0) / b.log(5.0);",
            "a * 180.0 / PI;",
            "a * PI / 180.0;",
            "if a > 0.0 { a } else { -a };",
            "if 0.0 >= a { a } else { -a };",
            "if d < 0 { -d } else { d };",
        ] {
            assert_eq!(columns(Lint::SuboptimalFlops, body), [1], "{body}");
        }
        for body in [
            "a * b;",
            "d * 2 + 1;",
            "e * 2.0 + e;",
            "a * &b + 1.0;",
            "b *= a * 2.0;",
            "(a * a + b * b).sqrt();",
            "(a.powi(2) + b.powi(2)).sqrt();",
            "a.powi(2) * b;",
            "b += a.powi(2);",
            "a.powf(2.5);",
            "a.powf(20_000_000.0);",
            "3f64.powf(a);",
            "a.log(3.0);",
            "a.ln() / b.log2();",
            "a.log(5.0) / b.log(6.0);",
            "180.0 * a / PI;",
            "if a > 1.0 { a } else { -a };",
            "if a > 0.0 { b } else { -b };",
            "if a > 0.0 { a } else { a };",
            "if a.sin() > 0.0 { a.sin() } else { -a.sin() };",
        ] {
            assert_eq!(columns(Lint::SuboptimalFlops, body), [0; 0], "{body}");
        }
        assert_eq!(columns(Lint::SuboptimalFlops, "2f64.powf(3.0);"), [1, 1]);
        assert_eq!(places(Lint::SuboptimalFlops, "fn f(a: f64, E: f64, PI: f64) { a.log(E); a * PI / 180.0; }"), []);
    }

    #[test]
    fn the_two_ways_to_write_abs_have_a_message_each() {
        let of =
            |body: &str| found(Lint::SuboptimalFlops, &format!("fn f(a: f64) {{ {body} }}")).into_iter().map(|f| f.2).collect::<Vec<_>>();
        assert_eq!(of("if a > 0.0 { a } else { -a };"), ["manual implementation of `abs` method"]);
        assert_eq!(of("if a > 0.0 { -a } else { a };"), ["manual implementation of negation of `abs` method"]);
    }

    #[test]
    fn a_constant_has_only_what_its_rust_may_call() {
        let of = |head: &str, body: &str| places(Lint::SuboptimalFlops, &format!("{head}fn f(a: f64) -> f64 {{ {body} }}")).len();
        for (body, since) in [("a * 2.0 + 1.0", 94), ("a * std::f64::consts::PI / 180.0", 85), ("if a > 0.0 { a } else { -a }", 85)] {
            let before = since - 1;
            assert_eq!(of(&format!("#[clippy::msrv = \"1.{since}\"] const "), body), 1, "{body}");
            assert_eq!(of(&format!("#[clippy::msrv = \"1.{before}\"] const "), body), 0, "{body}");
            assert_eq!(of(&format!("#[clippy::msrv = \"1.{before}\"] "), body), 1, "{body}");
        }
        assert_eq!(of("const ", "a.powf(2.0)"), 0);
        assert_eq!(of("const ", "let g = |a: f64| a.powf(2.0); a"), 1);
    }

    #[test]
    fn a_crate_that_may_have_no_std_has_only_the_angles() {
        let mut config = Config::default();
        config.allow_from_crate_root("#![no_std]\n");
        let text = "fn f(a: f64) {\na.powf(2.0);\na * 2.0 + 1.0;\na * core::f64::consts::PI / 180.0; }";
        assert_eq!(places_with(Lint::SuboptimalFlops, text, config), [(4, 1)]);
    }
}
