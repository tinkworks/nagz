//! Lints on numbers and on `drain`: `float_arithmetic`, `fn_to_numeric_cast_any`, `integer_division`, `integer_division_remainder_used`,
//! `lossy_float_literal` and `modulo_arithmetic` of clippy's `restriction` group, `clear_with_drain` and `iter_with_drain` of its `nursery`.
//!
//! Ported from their files in clippy (rust-clippy at `rust-1.100.0`), where each is a late pass. The types are read where they are written, with what
//! only [`Cx::exact`] tells: a value of another type, or of none that is known, has no finding.

use super::arguments::OwnMacros;
use super::calls::{ends_in, has_a};
use super::constructs::is_checked;
use super::idioms::{around, peel_parens};
use super::options::ty::{Bag, Cx, Keys, Sign, Ty, path_names};
use super::scan::{Demand, wanted};
use super::std_values::{alias, path_of};
use super::usages::late_start;
use super::{Place, Sink, bare};
use crate::source::head_start;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, ArithOp, AstNode, BinaryOp, HasArgList, RangeItem};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[
    Lint::ClearWithDrain,
    Lint::FloatArithmetic,
    Lint::FnToNumericCastAny,
    Lint::IntegerDivision,
    Lint::IntegerDivisionRemainderUsed,
    Lint::IterWithDrain,
    Lint::LossyFloatLiteral,
    Lint::ModuloArithmetic,
];

const ANY: Demand = Demand::of(LINTS);
const ON_OPERATORS: Demand =
    Demand::of(&[Lint::FloatArithmetic, Lint::IntegerDivision, Lint::IntegerDivisionRemainderUsed, Lint::ModuloArithmetic]);
const ON_DRAINS: Demand = Demand::of(&[Lint::ClearWithDrain, Lint::IterWithDrain]);

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(kind, K::BIN_EXPR | K::CAST_EXPR | K::LITERAL | K::METHOD_CALL_EXPR | K::PREFIX_EXPR)
}

/// Run the lints of this module on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    if !ANY.is_there() {
        return;
    }
    let sink: &mut Sink<'_> = &mut |lint, at: &SyntaxNode, start, message| {
        if is_checked(at, config, outside) {
            sink(lint, at, start, message);
        }
    };
    let at = At { node, own, outside };
    match node.kind() {
        K::BIN_EXPR if ON_OPERATORS.is_there() => at.operator(config, sink),
        K::CAST_EXPR if wanted(Lint::FnToNumericCastAny) => at.cast(sink),
        K::LITERAL if wanted(Lint::LossyFloatLiteral) => at.literal(sink),
        K::METHOD_CALL_EXPR if ON_DRAINS.is_there() => at.drain(sink),
        K::PREFIX_EXPR if wanted(Lint::FloatArithmetic) && has_a(node, K::MINUS) => at.float_arithmetic(sink),
        _ => {}
    }
}

/// Can the token have one of these lints find something in the arguments of a macro of std's?
pub(super) fn may_matter(kind: SyntaxKind, text: &str) -> bool {
    use SyntaxKind as K;
    match kind {
        K::SLASH | K::PERCENT | K::SLASHEQ | K::PERCENTEQ => ON_OPERATORS.is_there(),
        K::PLUS | K::MINUS | K::STAR | K::PLUSEQ | K::MINUSEQ | K::STAREQ => wanted(Lint::FloatArithmetic),
        K::AS_KW => wanted(Lint::FnToNumericCastAny),
        K::FLOAT_NUMBER | K::INT_NUMBER => wanted(Lint::LossyFloatLiteral) && text.len() > SURE_DIGITS,
        K::IDENT => ON_DRAINS.is_there() && bare(text) == "drain",
        _ => false,
    }
}

/// Is one of the lints that [`may_matter`] is for on?
pub(super) fn is_on() -> bool {
    ANY.is_there()
}

/// A number of as many digits is a whole `f32` when it is a whole number; a leading zero is told by the text.
const SURE_DIGITS: usize = 1;

/// The node that is looked at, and where it is.
struct At<'a> {
    node: &'a SyntaxNode,
    own: &'a OwnMacros<'a>,
    outside: Option<&'a Place<'a>>,
}

/// Is it so, as far as nagz can tell?
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Sure {
    Yes,
    No,
    Unknown,
}

/// The value of an expression to clippy, which folds some.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Folded {
    Int(i128, From),
    Float(f64, From),
    /// It has a part that no constant is made of.
    Not,
    /// A constant that nagz has no value of, or what may be one.
    Unknown,
}

/// Where the parts of a constant are.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum From {
    Here,
    /// One is another constant's.
    Item,
}

impl From {
    fn and(self, other: From) -> From {
        if self == From::Here { other } else { self }
    }
}

/// How many constants and operators one value is folded through.
pub(super) const DEEPEST: usize = 16;

impl<'a> At<'a> {
    fn cx(&self) -> Cx<'a> {
        Cx::new(self.node, self.outside).exact(self.own)
    }

    /// The node that `node` is a part of, without the parentheses around it, which rustc no longer has.
    fn parent(&self) -> Option<SyntaxNode> {
        self.node.ancestors().skip(1).find(|n| n.kind() != SyntaxKind::PAREN_EXPR)
    }

    fn report(&self, lint: Lint, message: impl Into<std::borrow::Cow<'static, str>>, sink: &mut Sink<'_>) {
        sink(lint, self.node, late_start(self.node), message.into());
    }

    /// `a / b`, `a %= b` and, for floats, the other operators.
    fn operator(&self, config: &Config, sink: &mut Sink<'_>) {
        let Some(whole) = ast::BinExpr::cast(self.node.clone()) else { return };
        let (op, sets) = match whole.op_kind() {
            Some(BinaryOp::ArithOp(op)) => (op, false),
            Some(BinaryOp::Assignment { op: Some(op) }) => (op, true),
            _ => return,
        };
        if wanted(Lint::FloatArithmetic) && is_of_floats(op) {
            self.float_arithmetic(sink);
        }
        if !matches!(op, ArithOp::Div | ArithOp::Rem) {
            return;
        }
        let (Some(a), Some(b)) = (whole.lhs().and_then(peel_parens), whole.rhs().and_then(peel_parens)) else { return };
        let of = (self.cx().expr(&a), self.cx().expr(&b));
        if op == ArithOp::Div && !sets && of.0.is_integer() && (of.1.is_integer() || of.1 == Ty::NonZero) {
            self.report(Lint::IntegerDivision, "integer division", sink);
        }
        if of.0.clone().peeled().is_integer() && of.1.clone().peeled().is_integer() {
            let sign = if op == ArithOp::Div { "/" } else { "%" };
            self.report(Lint::IntegerDivisionRemainderUsed, format!("use of `{sign}` has been disallowed in this context"), sink);
        }
        if op == ArithOp::Rem && wanted(Lint::ModuloArithmetic) {
            self.modulo((&a, &of.0), (&b, &of.1), config.allow_comparison_to_zero && !sets, sink);
        }
    }

    /// `a % b`, whose sign is that of `a`.
    fn modulo(&self, (a, of_a): (&ast::Expr, &Ty), (b, of_b): (&ast::Expr, &Ty), but_with_zero: bool, sink: &mut Sink<'_>) {
        if but_with_zero && self.is_compared_with_zero() {
            return;
        }
        let cx = self.cx();
        let message = match (fold(a, &cx, DEEPEST), fold(b, &cx, DEEPEST)) {
            (Folded::Not, _) | (_, Folded::Not) => {
                // A literal has the type of what is beside it.
                let ty = if matches!(of_a, Ty::Int(Sign::Open)) { of_b.clone().peeled() } else { of_a.clone() };
                if !matches!(ty, Ty::Float | Ty::Int(Sign::Signed)) {
                    return;
                }
                "you are using modulo operator on types that might have different signs".to_string()
            }
            (Folded::Int(a, _), Folded::Int(b, _)) if (a < 0) != (b < 0) => different(&a.to_string(), &b.to_string()),
            (Folded::Float(a, _), Folded::Float(b, _)) if (a < 0.0) != (b < 0.0) => different(&format!("{a:.3}"), &format!("{b:.3}")),
            _ => return,
        };
        self.report(Lint::ModuloArithmetic, message, sink);
    }

    /// Is `node` a side of `a % 2 == 0`?
    fn is_compared_with_zero(&self) -> bool {
        let Some(compared) = self.parent().and_then(ast::BinExpr::cast) else { return false };
        if !matches!(compared.op_kind(), Some(BinaryOp::CmpOp(ast::CmpOp::Eq { .. }))) {
            return false;
        }
        let cx = self.cx();
        [compared.lhs(), compared.rhs()].into_iter().flatten().any(|e| fold(&e, &cx, DEEPEST) == Folded::Int(0, From::Here))
    }

    /// `a + b`, `a += b` and `-a` on floats: the outermost of an expression.
    fn float_arithmetic(&self, sink: &mut Sink<'_>) {
        if self.is_found_as_float(self.node) != Sure::Yes {
            return;
        }
        // What isn't known may be a float, and then it has the finding.
        let chain = around(self.node, self.outside);
        if chain.iter().any(is_constant_item) || chain.iter().skip(1).any(|n| self.is_found_as_float(n) != Sure::No) {
            return;
        }
        self.report(Lint::FloatArithmetic, "floating-point arithmetic detected", sink);
    }

    /// Does `float_arithmetic` report `node`, where nothing around it has the finding?
    fn is_found_as_float(&self, node: &SyntaxNode) -> Sure {
        // `node` may be around the arguments of a macro that this looks at.
        let of = |e: &ast::Expr| self.cx().expr(e).peeled();
        if let Some(whole) = ast::BinExpr::cast(node.clone()) {
            let Some(BinaryOp::ArithOp(op) | BinaryOp::Assignment { op: Some(op) }) = whole.op_kind() else { return Sure::No };
            let (Some(a), Some(b)) = (whole.lhs(), whole.rhs()) else { return Sure::No };
            return match (is_of_floats(op), of(&a), of(&b)) {
                (false, ..) => Sure::No,
                (_, Ty::Float, Ty::Float) => Sure::Yes,
                (_, a, b) if may_be_a_float(&a) && may_be_a_float(&b) => Sure::Unknown,
                _ => Sure::No,
            };
        }
        let Some(negated) = ast::PrefixExpr::cast(node.clone()).filter(|p| p.op_kind() == Some(ast::UnaryOp::Neg)) else {
            return Sure::No;
        };
        let Some(value) = negated.expr() else { return Sure::No };
        let cx = self.cx();
        let ty = cx.expr(&value);
        if !may_be_a_float(&ty) || matches!(ty, Ty::Ref(..)) {
            return Sure::No;
        }
        match fold(&value, &cx, DEEPEST) {
            Folded::Int(_, From::Here) | Folded::Float(_, From::Here) => Sure::No,
            Folded::Unknown => Sure::Unknown,
            _ if ty == Ty::Float => Sure::Yes,
            _ => Sure::Unknown,
        }
    }

    /// `f as usize`, where `f` is a function.
    fn cast(&self, sink: &mut Sink<'_>) {
        let Some(cast) = ast::CastExpr::cast(self.node.clone()) else { return };
        let (Some(value), Some(ast::Type::PathType(to))) = (cast.expr(), cast.ty()) else { return };
        let cx = self.cx();
        let is_number = |t: &Ty| matches!(t, Ty::Float | Ty::Int(_));
        if to.path().is_none_or(|p| p.qualifier().is_some()) || !is_number(&cx.ty(&ast::Type::PathType(to.clone()))) {
            return;
        }
        if cx.expr(&value) == Ty::Fn {
            let to = self.number(&to).unwrap_or_else(|| to.syntax().text().to_string());
            let message = format!("casting function pointer `{}` to `{to}`", value.syntax().text());
            self.report(Lint::FnToNumericCastAny, message, sink);
        }
    }

    /// The name of the number that `ty` is, which clippy says for an alias of it and for the `Self` of its `impl`.
    fn number(&self, ty: &ast::PathType) -> Option<String> {
        let mut path = ty.path()?;
        for _ in 0..DEEPEST {
            let of = if path_names(&path).is_some_and(|n| n == ["Self"]) {
                path.syntax().ancestors().find_map(ast::Impl::cast)?.self_ty()
            } else {
                alias(&path, self.outside)
            };
            let Some(of) = of else { return Some(path.syntax().text().to_string()) };
            path = path_of(&of)?;
        }
        None
    }

    /// `16_777_217.0_f32`.
    fn literal(&self, sink: &mut Sink<'_>) {
        let Some(literal) = ast::Literal::cast(self.node.clone()) else { return };
        let (digits, suffix) = match literal.kind() {
            ast::LiteralKind::FloatNumber(n) => (n.value_string(), n.suffix().map(str::to_string)),
            ast::LiteralKind::IntNumber(n) if n.suffix().is_some_and(|s| matches!(s, "f32" | "f64")) => {
                (n.value_string(), n.suffix().map(str::to_string))
            }
            _ => return,
        };
        let Some((whole, _)) = digits.split_once('.').or(Some((digits.as_str(), ""))) else { return };
        // A pattern has no expression in it. An exponent is for `excessive_precision`.
        if digits.contains(['e', 'E']) || self.parent().is_some_and(|p| p.kind() == SyntaxKind::LITERAL_PAT) {
            return;
        }
        // rustc takes a number that nothing around it makes an `f32` for an `f64`: where that isn't known, it has to be lost in both.
        let is_lost = match suffix.or_else(|| self.expected()).as_deref() {
            Some("f32") => is_lost_in_f32(whole, &digits),
            Some("f64") => is_lost_in_f64(whole, &digits),
            _ => is_lost_in_f32(whole, &digits) && is_lost_in_f64(whole, &digits),
        };
        if is_lost {
            let message = "literal cannot be represented as the underlying type without loss of precision";
            self.report(Lint::LossyFloatLiteral, message, sink);
        }
    }

    /// The type that is written for the literal `node`: by a cast of it, a `let` or a constant.
    fn expected(&self) -> Option<String> {
        let is_through = |n: &SyntaxNode| {
            n.kind() == SyntaxKind::PAREN_EXPR || ast::PrefixExpr::cast(n.clone()).is_some_and(|p| p.op_kind() == Some(ast::UnaryOp::Neg))
        };
        let holder = self.node.ancestors().skip(1).find(|n| !is_through(n))?;
        let kinds = [SyntaxKind::CAST_EXPR, SyntaxKind::CONST, SyntaxKind::LET_STMT, SyntaxKind::STATIC];
        let ty = holder.children().filter(|_| kinds.contains(&holder.kind())).find_map(ast::Type::cast)?;
        (self.cx().ty(&ty) == Ty::Float).then(|| ty.syntax().text().to_string())
    }

    /// `a.drain(..);` and `a.drain(..)` that is used.
    fn drain(&self, sink: &mut Sink<'_>) {
        if !ends_in(self.node, Some(SyntaxKind::NAME_REF), |name| bare(name) == "drain") {
            return;
        }
        let Some(call) = ast::MethodCallExpr::cast(self.node.clone()) else { return };
        let (Some(name), Some(on), Some(list)) = (call.name_ref(), call.receiver().and_then(peel_parens), call.arg_list()) else {
            return;
        };
        let mut arguments = list.args();
        let (range, None) = (arguments.next(), arguments.next()) else { return };
        let is_statement = self.parent().is_some_and(|p| p.kind() == SyntaxKind::EXPR_STMT && has_a(&p, SyntaxKind::SEMICOLON));
        let lint = if is_statement { Lint::ClearWithDrain } else { Lint::IterWithDrain };
        if !wanted(lint) {
            return;
        }
        let of = match (self.cx().expr(&on), &range) {
            (Ty::Vec(_), Some(_)) => "Vec",
            (Ty::Keyed(_, Keys::VecDeque), Some(_)) => "VecDeque",
            (Ty::String, Some(_)) if is_statement => "String",
            (Ty::Keyed(_, Keys::HashMap), None) if is_statement => "HashMap",
            (Ty::Bag(Bag::HashSet), None) if is_statement => "HashSet",
            (Ty::Bag(Bag::BinaryHeap), None) if is_statement => "BinaryHeap",
            _ => return,
        };
        if range.is_some_and(|r| !is_all_of(&r, &on)) {
            return;
        }
        let message = match lint {
            Lint::ClearWithDrain => format!("`drain` used to clear a `{of}`"),
            // What is in a field can't be moved out.
            _ if matches!(on, ast::Expr::FieldExpr(_)) => return,
            _ => format!("`drain(..)` used on a `{of}`"),
        };
        sink(lint, self.node, head_start(name.syntax()), message.into());
    }
}

fn different(a: &str, b: &str) -> String {
    format!("you are using modulo operator on constants with different signs: `{a} % {b}`")
}

/// Is there the operator on two floats?
fn is_of_floats(op: ArithOp) -> bool {
    matches!(op, ArithOp::Add | ArithOp::Sub | ArithOp::Mul | ArithOp::Div | ArithOp::Rem)
}

/// Is `ty` a float, or one that isn't known to be another type: an alias of another file, or a parameter, may be one?
fn may_be_a_float(ty: &Ty) -> bool {
    match ty {
        Ty::Float | Ty::Named | Ty::Param(_) | Ty::Unknown => true,
        Ty::Ref(inner, _) => may_be_a_float(inner),
        _ => false,
    }
}

/// Is `node` a constant, which clippy leaves with all that is in it: also a `const` block, the length of an array and a discriminant?
fn is_constant_item(node: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    match node.kind() {
        K::CONST | K::STATIC | K::CONST_ARG | K::VARIANT => true,
        K::BLOCK_EXPR => ast::BlockExpr::cast(node.clone()).is_some_and(|b| b.const_token().is_some()),
        _ => {
            let array = node.parent().and_then(ast::ArrayExpr::cast);
            matches!(array.map(|a| a.kind()), Some(ast::ArrayExprKind::Repeat { repeat: Some(r), .. }) if r.syntax() == node)
        }
    }
}

/// Is `range` all of the collection `on`: `..`, `0..` or `..on.len()`?
fn is_all_of(range: &ast::Expr, on: &ast::Expr) -> bool {
    let Some(ast::Expr::RangeExpr(range)) = peel_parens(range.clone()) else { return false };
    let is_zero =
        |e: &ast::Expr| matches!(e, ast::Expr::Literal(l) if matches!(l.kind(), ast::LiteralKind::IntNumber(n) if n.value() == Ok(0)));
    if RangeItem::start(&range).and_then(peel_parens).is_some_and(|e| !is_zero(&e)) {
        return false;
    }
    let Some(end) = RangeItem::end(&range).and_then(peel_parens) else { return true };
    let ast::Expr::MethodCallExpr(end) = end else { return false };
    let name_of = |e: &ast::Expr| match e {
        ast::Expr::PathExpr(p) => p.path().and_then(|p| path_names(&p)).filter(|n| n.len() == 1),
        _ => None,
    };
    let counted = end.receiver().and_then(peel_parens).and_then(|e| name_of(&e));
    RangeItem::op_kind(&range) == Some(ast::RangeOp::Exclusive)
        && end.name_ref().is_some_and(|n| bare(n.text()) == "len")
        && end.arg_list().is_some_and(|l| l.args().next().is_none())
        && counted.is_some()
        && counted == name_of(on)
}

/// Is the number of the text `digits`, with `whole` before its point, another as an `f32`?
fn is_lost_in_f32(whole: &str, digits: &str) -> bool {
    digits.parse::<f32>().is_ok_and(|n| n.is_finite() && n.fract().to_bits() == 0 && n.to_string() != whole)
}

fn is_lost_in_f64(whole: &str, digits: &str) -> bool {
    digits.parse::<f64>().is_ok_and(|n| n.is_finite() && n.fract().to_bits() == 0 && n.to_string() != whole)
}

/// The value that clippy has for `e`.
pub(super) fn fold(e: &ast::Expr, cx: &Cx<'_>, depth: usize) -> Folded {
    let Some(depth) = depth.checked_sub(1) else { return Folded::Unknown };
    let of = |e: Option<ast::Expr>| e.map_or(Folded::Unknown, |e| fold(&e, cx, depth));
    // A part that isn't one makes the whole none; of the others the value isn't worked out.
    let part = |e: Option<ast::Expr>| if of(e) == Folded::Not { Folded::Not } else { Folded::Unknown };
    match e {
        ast::Expr::ParenExpr(p) => of(p.expr()),
        ast::Expr::Literal(l) => match l.kind() {
            ast::LiteralKind::IntNumber(n) if n.suffix().is_some_and(|s| s.starts_with('f')) => {
                n.value_string().parse().map_or(Folded::Unknown, |n| Folded::Float(n, From::Here))
            }
            ast::LiteralKind::IntNumber(n) => {
                n.value().ok().and_then(|n| i128::try_from(n).ok()).map_or(Folded::Unknown, |n| Folded::Int(n, From::Here))
            }
            ast::LiteralKind::FloatNumber(n) => n.value_string().parse().map_or(Folded::Unknown, |n| Folded::Float(n, From::Here)),
            _ => Folded::Unknown,
        },
        ast::Expr::PrefixExpr(p) => match (p.op_kind(), of(p.expr())) {
            (Some(ast::UnaryOp::Neg), Folded::Int(n, from)) => n.checked_neg().map_or(Folded::Unknown, |n| Folded::Int(n, from)),
            (Some(ast::UnaryOp::Neg), Folded::Float(n, from)) => Folded::Float(-n, from),
            (_, Folded::Not) => Folded::Not,
            _ => Folded::Unknown,
        },
        ast::Expr::BinExpr(b) => {
            let (l, r) = (of(b.lhs()), of(b.rhs()));
            match b.op_kind() {
                Some(BinaryOp::ArithOp(op)) => folded_with(op, l, r),
                _ if l == Folded::Not => Folded::Not,
                _ => Folded::Unknown,
            }
        }
        ast::Expr::PathExpr(p) if cx.is_local(p) => Folded::Not,
        ast::Expr::PathExpr(p) if p.path().is_some_and(|p| p.qualifier().is_some()) => of_a_number(p),
        ast::Expr::PathExpr(p) => match cx.constant_value(p).map(|e| fold(&e, cx, depth)) {
            Some(Folded::Int(n, _)) => Folded::Int(n, From::Item),
            Some(Folded::Float(n, _)) => Folded::Float(n, From::Item),
            _ => Folded::Unknown,
        },
        ast::Expr::FieldExpr(f) => part(f.expr()),
        ast::Expr::IndexExpr(i) => part(i.base()),
        ast::Expr::RefExpr(r) => part(r.expr()),
        // An old `i32::max_value()` is one.
        ast::Expr::CallExpr(c) if c.arg_list().is_none_or(|l| l.args().next().is_none()) => Folded::Unknown,
        ast::Expr::AwaitExpr(_)
        | ast::Expr::CallExpr(_)
        | ast::Expr::CastExpr(_)
        | ast::Expr::MethodCallExpr(_)
        | ast::Expr::TryExpr(_) => Folded::Not,
        _ => Folded::Unknown,
    }
}

/// The value of a constant that std has on each number, `i32::MAX`, which clippy takes for one that is written here.
fn of_a_number(p: &ast::PathExpr) -> Folded {
    let names = p.path().and_then(|p| path_names(&p)).unwrap_or_default();
    let [ty, name] = names.as_slice() else { return Folded::Unknown };
    if let Some(bits) = ty.strip_prefix(['i', 'u']).and_then(|b| if b == "size" { Some(64) } else { b.parse::<u32>().ok() }) {
        let most = if ty.starts_with('i') { bits.checked_sub(1) } else { Some(bits) };
        let most = most.and_then(|b| 1_i128.checked_shl(b)).and_then(|n| n.checked_sub(1));
        return match (most, name.as_str()) {
            (Some(most), "MAX") => Folded::Int(most, From::Here),
            (Some(most), "MIN") if ty.starts_with('i') => Folded::Int(!most, From::Here),
            (Some(_), "MIN") => Folded::Int(0, From::Here),
            _ => Folded::Unknown,
        };
    }
    let (largest, smallest, step) = match ty.as_str() {
        "f32" => (f64::from(f32::MAX), f64::from(f32::MIN_POSITIVE), f64::from(f32::EPSILON)),
        "f64" => (f64::MAX, f64::MIN_POSITIVE, f64::EPSILON),
        _ => return Folded::Unknown,
    };
    let value = match name.as_str() {
        "EPSILON" => step,
        "INFINITY" => f64::INFINITY,
        "MAX" => largest,
        "MIN" => -largest,
        "MIN_POSITIVE" => smallest,
        "NAN" => f64::NAN,
        "NEG_INFINITY" => f64::NEG_INFINITY,
        _ => return Folded::Unknown,
    };
    Folded::Float(value, From::Here)
}

/// The value of the operator `op` on two that are folded.
fn folded_with(op: ArithOp, l: Folded, r: Folded) -> Folded {
    match (l, r) {
        (Folded::Not, _) | (_, Folded::Not) => Folded::Not,
        (Folded::Int(a, x), Folded::Int(b, y)) => {
            let value = match op {
                ArithOp::Add => a.checked_add(b),
                ArithOp::Sub => a.checked_sub(b),
                ArithOp::Mul => a.checked_mul(b),
                ArithOp::Div => a.checked_div(b),
                ArithOp::Rem => a.checked_rem(b),
                _ => None,
            };
            value.map_or(Folded::Unknown, |n| Folded::Int(n, x.and(y)))
        }
        (Folded::Float(a, x), Folded::Float(b, y)) => match op {
            ArithOp::Add => Folded::Float(a + b, x.and(y)),
            ArithOp::Sub => Folded::Float(a - b, x.and(y)),
            ArithOp::Mul => Folded::Float(a * b, x.and(y)),
            ArithOp::Div => Folded::Float(a / b, x.and(y)),
            ArithOp::Rem => Folded::Float(a % b, x.and(y)),
            _ => Folded::Unknown,
        },
        _ => Folded::Unknown,
    }
}

/// What each lint of this module gets wrong ([`Lint::gap`]).
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::ClearWithDrain | Lint::IterWithDrain => {
            "a collection is known by a written type or by what of std's makes it: one from a function of another file, a pattern or a closure's parameter is missed, and so is one that a macro \
             writes or that is in the arguments of one that isn't std's, and code under a `cfg` that nagz can't tell to be on here"
        }
        Lint::FloatArithmetic => {
            "a float is known by a literal, a written type, a cast, one of std's constants or a method of another: an operator on one that isn't known so is missed, and so is one inside an operator \
             whose sides may be floats, which would have the finding then; so is one that a macro writes or that is in the arguments of one that isn't std's, and code under a `cfg` that nagz can't \
             tell to be on here"
        }
        Lint::FnToNumericCastAny => {
            "a function is known by a name of the module that it is in, by its type in the file, or by a value with a written `fn` type: one of another module, file or crate, a tuple struct and a closure \
             are missed, and so is a cast to an alias of another module, file or crate or to one with parameters, one that a macro writes or that is in the arguments of one that \
             isn't std's, and code under a `cfg` that nagz can't tell to be on here"
        }
        Lint::IntegerDivision | Lint::IntegerDivisionRemainderUsed => {
            "an integer is known by a literal, a written type, a cast, a range that it counts or a method of another, and what a `len`, a `capacity`, a `size_of` or an `as_secs` gives is taken for one: where one side isn't known so, \
             the operator is missed, as is a division by a `NonZero`, one that a macro writes or that is in the arguments of one that isn't std's, and code under a `cfg` that nagz can't tell to be on here"
        }
        Lint::LossyFloatLiteral => {
            "a literal is known for an `f32` by its suffix, a cast or the written type of the `let` or the constant that it is the value of: one that is an `f32` by anything else is missed where an `f64` \
             has its value, and so is one that a macro writes or that is in the arguments of one that isn't std's, and code under a `cfg` that nagz can't tell to be on here"
        }
        Lint::ModuloArithmetic => {
            "a number that can be negative is known by a written type, a cast or a method of another: one of a literal without a suffix, of a function of another file, a pattern or a closure's parameter \
             is missed, and so is an operator on constants of another file, one that a macro writes or that is in the arguments of one that isn't std's, and code under a `cfg` that nagz can't tell to \
             be on here"
        }
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places, places_with};
    use crate::{Config, Lint};

    // The places and the answers are those of clippy 1.100.1 on the same shapes in the fixtures (2026-12-31); of what a gap names, nagz's.

    /// The columns of `lint` in the body of a function with the parameters `parameters`.
    fn columns(lint: Lint, parameters: &str, body: &str) -> Vec<u32> {
        places(lint, &format!("fn f({parameters}) {{\n{body}\n}}")).into_iter().map(|(_, column)| column).collect()
    }

    #[test]
    fn the_outermost_operator_on_floats_is_found() {
        let of = |body: &str| columns(Lint::FloatArithmetic, "a: f32, b: u8, c: Other", body);
        for (body, want) in [
            ("a + 1.0;", vec![1]),
            ("a * 2.0 + 1.0;", vec![1]),
            ("&a - &a;", vec![1]),
            ("-a;", vec![1]),
            ("-1.0;", vec![]),
            ("-f32::MAX;", vec![]),
            ("-(1.0 + 2.0);", vec![2]),
            ("g(a * 2.0, a / 2.0);", vec![3, 12]),
            ("let mut d = 1.0; d += a * 2.0;", vec![18]),
            ("println!(\"{}\", a * 2.0);", vec![16]),
            ("const { 1.0 + 2.0 };", vec![]),
            ("[0; (1.0 + 2.0) as usize];", vec![]),
            ("b + 1; b as f32;", vec![]),
            // Clippy has one of the two, by what `c` is.
            ("c * (a * 2.0);", vec![]),
            ("b + g(a * 2.0);", vec![7]),
        ] {
            assert_eq!(of(body), want, "{body}");
        }
        assert_eq!(places(Lint::FloatArithmetic, "const A: f32 = 1.0 * 2.0;\nstatic B: f32 = 1.0 * 2.0;"), []);
        let text = "fn f(a: f64) { a + a; }";
        assert_eq!(found(Lint::FloatArithmetic, text), [(1, 16, "floating-point arithmetic detected".to_string())]);
    }

    #[test]
    fn a_division_of_integers_is_found() {
        for (parameters, body, division, any) in [
            ("a: u8", "a / 2;", 1, 1),
            ("a: u8", "a % 2;", 0, 1),
            ("mut a: u8", "a /= 2;", 0, 1),
            ("a: &u8", "a / 2;", 0, 1),
            ("a: &u8", "*a / 2;", 1, 1),
            ("a: &[u8]", "a.len() / 2; a[a.len() / 2];", 2, 2),
            ("a: u8", "for i in (0..a).rev() { i / 2; }", 1, 1),
            ("a: u8", "for (i, _) in g() { i / 2; }", 0, 0),
            ("a: u8", "(0..a).map(|i| i / 2); (0..a).filter(|i| i % 2 == 0);", 1, 2),
            ("a: u8", "(0..a).fold(b, |i, _| i / 2); a.map(|i| i / 2);", 0, 0),
            ("a: u8", "u8::MAX / a; (a + 1) / 2; a.pow(2) / 2;", 3, 3),
            ("a: Other", "a.capacity() / 2; size_of::<u8>() / 2; std::mem::align_of::<u8>() % 2;", 2, 3),
            ("a: f32", "a / 2.0; a % 2.0;", 0, 0),
            ("a: Duration", "a / 2;", 0, 0),
            ("a: u8, b: Other", "a / b;", 0, 0),
        ] {
            assert_eq!(columns(Lint::IntegerDivision, parameters, body).len(), division, "{body}");
            assert_eq!(columns(Lint::IntegerDivisionRemainderUsed, parameters, body).len(), any, "{body}");
        }
        let text = "use std::num::NonZeroU8;\nfn f(a: u8, b: NonZeroU8) { a / b; a / NonZeroU8::from(b); }";
        assert_eq!(places(Lint::IntegerDivision, text), [(2, 29), (2, 36)]);
        assert_eq!(places(Lint::IntegerDivisionRemainderUsed, text), []);
        assert_eq!(found(Lint::IntegerDivision, "const A: u8 = 5 / 2;"), [(1, 15, "integer division".to_string())]);
        let message = "use of `%` has been disallowed in this context".to_string();
        assert_eq!(found(Lint::IntegerDivisionRemainderUsed, "const A: u8 = 5 % 2;"), [(1, 15, message)]);
    }

    #[test]
    fn a_remainder_that_may_be_negative_is_found() {
        let of = |body: &str| columns(Lint::ModuloArithmetic, "mut a: i32, b: u8, c: f64, d: &i32", body);
        for body in ["a % 2;", "1 % a;", "c % 2.0;", "a %= 2;", "a % 2 == 1;", "c % 2.0 == 0.0;", "-5 % 2;", "5.0 % -2.0;", "i32::MIN % 3;"]
        {
            assert_eq!(of(body), [1], "{body}");
        }
        for body in ["b % 2;", "d % 2;", "a % 2 == 0;", "0 != a % 2;", "(a % 2) == 1 - 1;", "5 % 2;", "-5 % -2;", "a / 2;", "g() % 2;"] {
            assert_eq!(of(body), [0; 0], "{body}");
        }
        let text = "const A: i32 = -2;\nfn f() { 5 % A; }";
        let message = "you are using modulo operator on constants with different signs: `5 % -2`".to_string();
        assert_eq!(found(Lint::ModuloArithmetic, text), [(2, 10, message)]);
        // A constant is no zero that is written there.
        assert_eq!(places(Lint::ModuloArithmetic, "const Z: i32 = 0;\nfn f(a: i32) { a % 2 == Z; }"), [(2, 16)]);
    }

    #[test]
    fn a_called_closure_has_the_type_of_its_body() {
        assert_eq!(columns(Lint::FloatArithmetic, "a: f32", "a + (|x: f32| x * 2.0)(a);"), [1]);
    }

    #[test]
    fn a_remainder_compared_with_zero_is_found_where_the_configuration_says_so() {
        let mut config = Config::default();
        config.apply_clippy_toml("allow-comparison-to-zero = false\n").unwrap();
        assert_eq!(places_with(Lint::ModuloArithmetic, "fn f(a: i32) { a % 2 == 0; }", config), [(1, 16)]);
    }

    #[test]
    fn a_function_cast_to_a_number_is_found() {
        let of = |body: &str| columns(Lint::FnToNumericCastAny, "a: fn(), b: u8", body);
        assert_eq!(of("f as usize; a as u8; let c = f; c as i64;"), [1, 13, 33]);
        assert_eq!(of("b as usize; f as *const (); f(b) as usize; g as usize; let f = 1; f as usize; a as _;"), [0; 0]);
        assert_eq!(places(Lint::FnToNumericCastAny, "struct S;\nimpl S { fn n() { Self::n as usize; S::m as usize; } }"), [(2, 19)]);
        let message = "casting function pointer `f` to `usize`".to_string();
        assert_eq!(found(Lint::FnToNumericCastAny, "fn f() { f as usize; }"), [(1, 10, message)]);
    }

    #[test]
    fn a_function_cast_to_an_alias_is_found_with_the_number_it_is() {
        let message = |to: &str| format!("casting function pointer `f` to `{to}`");
        let text = "type Num = usize;\ntype Again = (Num);\nfn f() { f as Num; f as Again; }";
        assert_eq!(found(Lint::FnToNumericCastAny, text), [(3, 10, message("usize")), (3, 20, message("usize"))]);
        let text = "fn f() { type Inner = i64; f as Inner; }";
        assert_eq!(found(Lint::FnToNumericCastAny, text), [(1, 28, message("i64"))]);
        let text = "type Num = i64;\ntrait T { fn g(); }\nfn f() {}\nimpl T for usize { fn g() { f as Self; } }\nimpl T for Num { fn g() { f as Self; } }";
        assert_eq!(found(Lint::FnToNumericCastAny, text), [(4, 29, message("usize")), (5, 27, message("i64"))]);
        // Of no number, and what the gap names: an alias by an import or a path, and one with parameters.
        let text = "mod a { pub type Far = u64; }\nuse a::Far;\ntype Ptr = *const ();\ntype Of<T> = T;\nfn f() { f as Ptr; f as Far; f as a::Far; f as Of<u8>; }";
        assert_eq!(places(Lint::FnToNumericCastAny, text), []);
    }

    #[test]
    fn a_whole_float_that_is_rounded_is_found() {
        let of = |body: &str| columns(Lint::LossyFloatLiteral, "", body);
        for (body, want) in [
            ("16_777_217.0_f32;", vec![1]),
            ("16_777_217f32;", vec![1]),
            ("let a: f32 = -16_777_217.0;", vec![15]),
            ("16_777_217.0 as f32;", vec![1]),
            ("9_007_199_254_740_993.0;", vec![1]),
            ("007.0;", vec![1]),
            ("16_777_217.0;", vec![]),
            ("16_777_217.0_f64;", vec![]),
            ("16_777_216.0_f32;", vec![]),
            ("16_777_217e0_f32;", vec![]),
            ("0.1_f32;", vec![]),
            ("0x1f32;", vec![]),
            ("if let 16_777_217.0_f32 = a {}", vec![]),
        ] {
            assert_eq!(of(body), want, "{body}");
        }
    }

    #[test]
    fn a_drain_of_all_is_found() {
        let of = |lint: Lint, ty: &str, body: &str| {
            let text = format!("use std::collections::*;\nfn f(mut a: {ty}, b: S) {{\n{body}\n}}");
            places(lint, &text).into_iter().map(|(_, column)| column).collect::<Vec<_>>()
        };
        for (ty, body, clears) in [
            ("Vec<u8>", "a.drain(..);", true),
            ("VecDeque<u8>", "a.drain(0..a.len());", true),
            ("String", "a.drain(0..);", true),
            ("HashMap<u8, u8>", "a.drain();", true),
            ("HashSet<u8>", "a.drain();", true),
            ("BinaryHeap<u8>", "a.drain();", true),
            ("&mut Vec<u8>", "a.drain(..);", false),
            ("Vec<u8>", "a.drain(1..);", false),
            ("Vec<u8>", "a.drain(..=1);", false),
            ("Vec<u8>", "a.drain(..b.len());", false),
            ("Box<Vec<u8>>", "a.drain(..);", false),
        ] {
            assert_eq!(of(Lint::ClearWithDrain, ty, body), if clears { vec![3] } else { vec![] }, "{ty} {body}");
            assert_eq!(of(Lint::IterWithDrain, ty, body), [0; 0], "{ty} {body}");
        }
        for (ty, body, want) in [
            ("Vec<u8>", "for x in a.drain(..) {}", vec![12]),
            ("VecDeque<u8>", "g(a.drain(..a.len()));", vec![5]),
            ("Vec<u8>", "a.drain(..)", vec![3]),
            ("String", "for x in a.drain(..) {}", vec![]),
            ("HashSet<u8>", "for x in a.drain() {}", vec![]),
        ] {
            assert_eq!(of(Lint::IterWithDrain, ty, body), want, "{ty} {body}");
        }
        assert_eq!(places(Lint::IterWithDrain, "struct S { a: Vec<u8> }\nfn f(s: S) { g(s.a.drain(..)); }"), []);
        assert_eq!(
            found(Lint::ClearWithDrain, "fn f(a: String) { a.drain(..); }"),
            [(1, 21, "`drain` used to clear a `String`".to_string())]
        );
        assert_eq!(
            found(Lint::IterWithDrain, "fn f(a: Vec<u8>) { g(a.drain(..)); }"),
            [(1, 24, "`drain(..)` used on a `Vec`".to_string())]
        );
    }
}
