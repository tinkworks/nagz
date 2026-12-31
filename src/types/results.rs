//! The lints on an expression whose result is always the same, by the rules of clippy 1.100.1: `min_max` (`minmax.rs`), for what is above a
//! high bound and below a low one, and `zero_divided_by_zero` (`zero_div_zero.rs`).
//!
//! Both take a value only from the expression itself (`ConstEvalCtxt::eval_local`), and both look at what any macro makes. A value is from
//! the expression when it is written where that is: in the same file, or in the definition of the same macro.

use super::bodies::is_unknown;
use super::bounds::{has_a_variable, node_of, place};
use super::comparisons::context;
use super::constants::{Found, ordering, token_of};
use super::consts::{self, Consts, No, Value};
use super::made::{Of, Seen};
use crate::Lint;
use crate::suggest::Told;
use ra_ap_hir_def::hir::{ArithOp, BinaryOp, Expr, ExprId};
use ra_ap_hir_def::resolver::{HasResolver, ValueNs};
use ra_ap_hir_def::signatures::{FunctionSignature, TraitSignature};
use ra_ap_hir_def::{FunctionId, HasModule, ItemContainerId, Lookup};
use ra_ap_hir_ty::next_solver::TyKind;
use std::cmp::Ordering;

/// The lints that are answered here.
pub(super) const LINTS: &[Lint] = &[Lint::MinMax, Lint::ZeroDividedByZero];

const CONSTANT: &str = "this `min`/`max` combination leads to constant result";
const NAN: &str = "constant division of `0.0` with `0.0` will always result in NaN";

type Answer<T> = Result<T, No>;

/// What [`LINTS`] among `lints` say of the body `of`.
pub(super) fn read(of: &Of<'_>, lints: &[Lint]) -> Found {
    let mut out = Found::default();
    let is_on = |lint: Lint| lints.contains(&lint);
    if !LINTS.iter().any(|lint| is_on(*lint)) {
        return out;
    }
    for (id, expr) in of.body.exprs() {
        let lint = match expr {
            Expr::BinaryOp { op: Some(BinaryOp::ArithOp(ArithOp::Div)), .. } => Lint::ZeroDividedByZero,
            Expr::Call { args, .. } if args.len() == 2 => Lint::MinMax,
            Expr::MethodCall { method_name, args, .. } if args.len() == 1 && is_max(method_name.as_str()).is_some() => Lint::MinMax,
            _ => continue,
        };
        if !is_on(lint) {
            continue;
        }
        let Some(node) = node_of(of, id) else { continue };
        let token = token_of(&node.value).and_then(|token| node.with_value(token).original_file_range_opt(of.db));
        out.looked_at.extend(token.map(|at| (at.file_id.file_id(of.db), at.range.start())));
        let asker = Asker { of, id };
        let mut told = Told::Nothing;
        let (answer, message) = match *expr {
            Expr::BinaryOp { lhs, rhs, .. } => {
                if !(asker.may_be_constant(lhs) && asker.may_be_constant(rhs)) {
                    continue;
                }
                let answer = asker.is_nan(lhs, rhs);
                if answer == Ok(true) {
                    told = asker.named_nan(lhs);
                }
                (answer, NAN)
            }
            _ => match asker.nested() {
                Some((outer, inner)) => (asker.is_constant(&outer, &inner), CONSTANT),
                None => continue,
            },
        };
        out.inferred = true;
        let message = match answer {
            Ok(true) => Some(message.into()),
            Ok(false) | Err(No::Constant) => continue,
            Err(No::Answer) => None,
        };
        let place = place(of, &node);
        out.seen.push(Seen { lint, expr: Some(id), node, message, since: 0, place, told });
    }
    out
}

/// Whether a function or a method with this name gives the greater of two, or nothing when it gives neither.
pub(super) fn is_max(name: &str) -> Option<bool> {
    match name {
        "max" => Some(true),
        "min" => Some(false),
        _ => None,
    }
}

/// Whether the greater of `inner` and anything is never below `outer`, for a `min` of that and `outer`; or the other way around.
pub(super) fn is_always_outer(outer_is_max: bool, outer_to_inner: Ordering) -> bool {
    if outer_is_max { outer_to_inner.is_ge() } else { outer_to_inner.is_le() }
}

/// A `min` or a `max` of two.
#[derive(Clone, Copy)]
struct End {
    id: ExprId,
    is_max: bool,
    /// The first, when it is the receiver of a method, whose type then counts.
    receiver: Option<ExprId>,
    of: [ExprId; 2],
}

/// One expression, with what it is asked in.
struct Asker<'a> {
    of: &'a Of<'a>,
    id: ExprId,
}

impl<'a> Asker<'a> {
    /// Whether clippy may have a value for `expr`.
    fn may_be_constant(&self, expr: ExprId) -> bool {
        consts::may_compare(self.of.body, expr) && !has_a_variable(self.of, self.of.body, expr)
    }

    fn end(&self, id: ExprId) -> Option<End> {
        match &self.of.body[id] {
            Expr::Call { callee, args } if args.len() == 2 => {
                Some(End { id, is_max: self.calls_max(*callee)?, receiver: None, of: [args[0], args[1]] })
            }
            Expr::MethodCall { receiver, method_name, args, .. } if args.len() == 1 => {
                Some(End { id, is_max: is_max(method_name.as_str())?, receiver: Some(*receiver), of: [*receiver, args[0]] })
            }
            _ => None,
        }
    }

    /// Whether `callee` is `std::cmp::max`, or nothing when it isn't `std::cmp::min` either: under any name.
    fn calls_max(&self, callee: ExprId) -> Option<bool> {
        let Expr::Path(path) = &self.of.body[callee] else { return None };
        let db = self.of.db;
        let mut resolver = self.of.def.resolver(db);
        let _ = resolver.update_to_inner_scope(db, self.of.def, callee);
        let named = resolver.resolve_path_in_value_ns_fully(db, path, self.of.body.expr_path_hygiene(callee));
        let Some(ValueNs::FunctionId(function)) = named else { return None };
        let ItemContainerId::ModuleId(module) = function.lookup(db).container else { return None };
        let is_cmp = function.krate(db).data(db).origin.is_lang() && module.name(db).is_some_and(|name| name.as_str() == "cmp");
        is_cmp.then(|| is_max(FunctionSignature::of(db, function).name.as_str())).flatten()
    }

    /// This one and the other that is in it, when one may undo the other. Most have two literals that say so without types.
    fn nested(&self) -> Option<(End, End)> {
        let outer = self.end(self.id)?;
        let [left, right] = outer.of;
        [(left, right), (right, left)].into_iter().find_map(|(bound, other)| {
            let inner = self.end(other).filter(|inner| inner.is_max != outer.is_max && self.may_be_constant(bound))?;
            let may_be = |of: &ExprId| {
                let literals = consts::literal(self.of.body, bound).zip(consts::literal(self.of.body, *of));
                self.may_be_constant(*of) && literals.is_none_or(|(o, i)| is_always_outer(outer.is_max, ordering(o, i)))
            };
            inner.of.iter().any(may_be).then_some((outer, inner))
        })
    }

    fn consts(&self) -> Answer<Consts<'a>> {
        let infer = self.of.infer(self.id).ok_or(No::Answer)?;
        Ok(Consts::new(self.of.db, self.of.def, (self.of.body, self.of.map), infer))
    }

    /// The value of `expr` as `whole`, which it is in, sees it: none when it is from elsewhere.
    fn local(&self, consts: &Consts<'a>, whole: ExprId, expr: ExprId) -> Answer<Value<'a>> {
        let node = node_of(self.of, whole).ok_or(No::Answer)?;
        consts.locally(expr, context(self.of, &node).map(|call| (self.of.spans, call)))
    }

    /// The one of the two of `end` that has a value, with the other. None when both have one.
    fn bound(&self, consts: &Consts<'a>, end: &End) -> Answer<(Value<'a>, ExprId)> {
        let [left, right] = end.of;
        match (self.local(consts, end.id, left), self.local(consts, end.id, right)) {
            (Ok(value), Err(No::Constant)) => Ok((value, right)),
            (Err(No::Constant), Ok(value)) => Ok((value, left)),
            (Ok(_), Ok(_)) | (Err(No::Constant), Err(No::Constant)) => Err(No::Constant),
            _ => Err(No::Answer),
        }
    }

    /// Clippy's `min_max`.
    fn is_constant(&self, outer: &End, inner: &End) -> Answer<bool> {
        let consts = self.consts()?;
        let (bound, other) = self.bound(&consts, outer)?;
        if other != inner.id {
            return Ok(false);
        }
        let (within, varies) = self.bound(&consts, inner)?;
        let order = consts.order_of(consts.infer.expr_ty(varies), &bound, &within)?;
        Ok(order.is_some_and(|order| is_always_outer(outer.is_max, order))
            && self.is_of_an_order(&consts, outer)?
            && self.is_of_an_order(&consts, inner)?)
    }

    /// Whether the method of `end` is `Ord`'s, or any of a float.
    fn is_of_an_order(&self, consts: &Consts<'a>, end: &End) -> Answer<bool> {
        let Some(receiver) = end.receiver else { return Ok(true) };
        let ty = consts.infer.expr_ty(receiver);
        if is_unknown(ty) {
            return Err(No::Answer);
        }
        if matches!(ty.inner().internee, TyKind::Float(_)) {
            return Ok(true);
        }
        consts.infer.method_resolution(end.id).map(|(method, _)| self.is_ords(method)).ok_or(No::Answer)
    }

    fn is_ords(&self, method: FunctionId) -> bool {
        let db = self.of.db;
        matches!(method.lookup(db).container, ItemContainerId::TraitId(of)
            if of.krate(db).data(db).origin.is_lang() && TraitSignature::of(db, of).name.as_str() == "Ord")
    }

    /// Clippy's `zero_divided_by_zero`. A `-0.0` is no `0.0`.
    fn is_nan(&self, left: ExprId, right: ExprId) -> Answer<bool> {
        let consts = self.consts()?;
        let is_zero = |of: ExprId| self.local(&consts, self.id, of).map(|value| value.is_zero_float());
        match (is_zero(left), is_zero(right)) {
            (Ok(left), Ok(right)) => Ok(left && right),
            (Ok(false) | Err(No::Constant), _) | (_, Ok(false) | Err(No::Constant)) => Ok(false),
            _ => Err(No::Answer),
        }
    }

    /// What to write for a `0.0 / 0.0` whose operands are of the type of `zero`.
    fn named_nan(&self, zero: ExprId) -> Told {
        let is_f32 = self
            .of
            .infer(self.id)
            .is_some_and(|infer| matches!(infer.expr_ty(zero).inner().internee, TyKind::Float(of) if of.bit_width() == 32));
        let ty = if is_f32 { "f32" } else { "f64" };
        Told::Help(format!("consider using `{ty}::NAN` if you would like a constant representing NaN"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Against every number: the result is the outer bound whatever is between.
    #[test]
    fn a_result_is_constant_when_no_number_changes_it() {
        for (outer, inner) in (0..5).flat_map(|outer| (0..5).map(move |inner| (outer * 2, inner * 2))) {
            for outer_is_max in [false, true] {
                let result = |x: i32| if outer_is_max { x.min(inner).max(outer) } else { x.max(inner).min(outer) };
                let is_constant = (-1..10).all(|x| result(x) == outer);
                assert_eq!(is_always_outer(outer_is_max, outer.cmp(&inner)), is_constant, "{outer_is_max} {outer} {inner}");
            }
        }
    }
}
