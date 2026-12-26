//! The lints on operators that do by hand what a method does, by the rules of clippy 1.100.1: `duration_subsec` (`operators/`),
//! `manual_rem_euclid` and `manual_rotate`; and `cast_nan_to_int` (`casts/`), for a cast whose operand is always a NaN.
//!
//! The first three take a value only from the expression itself (`ConstEvalCtxt::eval_local`), the last that of a named constant too. All
//! look at what macros make, but `manual_rem_euclid` and `cast_nan_to_int` not at what a macro of another crate writes.

use super::bodies::{is_unknown, item_of};
use super::bounds::{has_a_variable, node_of, place, variable};
use super::constants::{Found, token_of};
use super::consts::{self, Consts, Int, No, Value};
use super::made::{Of, Seen};
use super::same::{Same, has_side_effects};
use super::spans::{self, Expansion, tokens};
use super::stores;
use crate::Lint;
use ra_ap_hir_def::expr_store::Body;
use ra_ap_hir_def::hir::type_ref::{TypeRef, TypeRefId};
use ra_ap_hir_def::hir::{ArithOp, Array, BinaryOp, BindingId, Expr, ExprId, Pat, PatId, Statement};
use ra_ap_hir_def::resolver::{HasResolver, TypeNs};
use ra_ap_hir_def::signatures::StructSignature;
use ra_ap_hir_def::{AdtId, ExpressionStoreOwnerId, HasModule};
use ra_ap_hir_expand::MacroCallId;
use ra_ap_hir_ty::next_solver::{Ty, TyKind};
use ra_ap_syntax::{AstNode, ast};

/// The lints that are answered here.
pub(super) const LINTS: &[Lint] = &[Lint::CastNanToInt, Lint::DurationSubsec, Lint::ManualRemEuclid, Lint::ManualRotate];

const EUCLID: &str = "manual `rem_euclid` implementation";
const ROTATE: &str = "there is no need to manually implement bit rotation";
const MILLIS: &str = "calling `subsec_millis()` is more concise than this calculation";
const MICROS: &str = "calling `subsec_micros()` is more concise than this calculation";

/// What a lint says, if anything, and the minor version of Rust 1 that has what it asks for, or 0.
type Answer = Result<Option<(&'static str, u32)>, No>;

/// The macro whose definition has something, or none for a file: rustc's `SyntaxContext`.
type Context = Option<MacroCallId>;

/// What [`LINTS`] among `lints` say of the body `of`.
pub(super) fn read(of: &Of<'_>, lints: &[Lint]) -> Found {
    let mut out = Found::default();
    if !LINTS.iter().any(|lint| lints.contains(lint)) {
        return out;
    }
    for (id, expr) in of.body.exprs() {
        let lint = match *expr {
            Expr::Cast { .. } => Lint::CastNanToInt,
            Expr::BinaryOp { op: Some(BinaryOp::ArithOp(ArithOp::Div)), .. } => Lint::DurationSubsec,
            Expr::BinaryOp { op: Some(BinaryOp::ArithOp(ArithOp::Rem)), .. } => Lint::ManualRemEuclid,
            Expr::BinaryOp { op: Some(BinaryOp::ArithOp(ArithOp::Add | ArithOp::BitOr)), .. } => Lint::ManualRotate,
            _ => continue,
        };
        if !lints.contains(&lint) {
            continue;
        }
        let Some(node) = node_of(of, id) else { continue };
        let token = token_of(&node.value).and_then(|token| node.with_value(token).original_file_range_opt(of.db));
        out.looked_at.extend(token.map(|at| (at.file_id.file_id(of.db), at.range.start())));
        let asker = Asker { of, id };
        let answer = match *expr {
            Expr::Cast { expr, type_ref } if asker.may_be_nan(expr) => asker.casts_a_nan(expr, type_ref),
            Expr::BinaryOp { lhs, rhs, .. } => match lint {
                Lint::DurationSubsec => match asker.part_of_a_second(lhs, rhs) {
                    Some((receiver, name)) => asker.divides_a_duration(receiver, name, rhs),
                    None => continue,
                },
                Lint::ManualRemEuclid => match asker.remainders(lhs, rhs) {
                    Some(remainders) => asker.is_euclids(&remainders),
                    None => continue,
                },
                _ => match asker.shifts(lhs, rhs) {
                    Some(shifts) => asker.rotates(&shifts),
                    None => continue,
                },
            },
            _ => continue,
        };
        out.inferred = true;
        let (message, since) = match answer {
            Ok(Some((message, since))) => (Some(message.into()), since),
            Ok(None) | Err(No::Constant) => continue,
            Err(No::Answer) => (None, 0),
        };
        let place = place(of, &node);
        out.seen.push(Seen { lint, expr: Some(id), node, message, since, place });
    }
    out
}

/// What `duration_subsec` says of the method `name` of a `Duration`, divided by `by`.
pub(super) fn subsec(name: &str, by: u128) -> Option<&'static str> {
    match (name, by) {
        ("subsec_micros", 1_000) | ("subsec_nanos", 1_000_000) => Some(MILLIS),
        ("subsec_nanos", 1_000) => Some(MICROS),
        _ => None,
    }
}

/// Whether shifts by `one` and by `other`, in two directions, are a rotation of so many `bits`.
pub(super) fn is_all_of(bits: u128, one: u128, other: u128) -> bool {
    one.wrapping_add(other) == bits
}

/// Whether `from op s` is what is left of so many `bits` after `s`: `32 - s`, or `31 ^ s`.
pub(super) fn is_the_rest(bits: u128, from: u128, op: ArithOp) -> bool {
    match op {
        ArithOp::Sub => from == bits,
        ArithOp::BitXor => bits.checked_sub(from) == Some(1),
        _ => false,
    }
}

/// `(x % c + c) % c`, by its parts.
struct Remainders {
    /// `x % c + c`.
    sum: ExprId,
    /// The last `c`.
    by: ExprId,
    /// The two sides of the sum.
    sides: [ExprId; 2],
}

/// Two shifts in two directions, and what puts them together: what is shifted, and by how much.
struct Shifts {
    left: (ExprId, ExprId),
    right: (ExprId, ExprId),
}

/// One expression, with what it is asked in.
struct Asker<'a> {
    of: &'a Of<'a>,
    id: ExprId,
}

impl<'a> Asker<'a> {
    fn consts(&self) -> Result<Consts<'a>, No> {
        let infer = self.of.infer(self.id).ok_or(No::Answer)?;
        Ok(Consts::new(self.of.db, self.of.def, (self.of.body, self.of.map), infer))
    }

    /// Where rustc has `expr`, with the parentheses around it.
    fn context(&self, expr: ExprId) -> Result<Context, No> {
        let node = node_of(self.of, expr).ok_or(No::Answer)?;
        // What a proc macro wrote has no place of its own, and of a `$name:ident` rustc has the path in the definition.
        let is_put_there = |call: &MacroCallId| {
            let within = Expansion { db: self.of.db, spans: self.of.spans, call: *call };
            let is_a_path = matches!(self.of.body[expr], Expr::Path(_));
            let first = tokens(&node.value).next();
            first.is_some_and(|token| within.by_proc_macro(&token).is_some() || (is_a_path && within.is_a_name(&token)))
        };
        let writer = node.file_id.macro_file().filter(is_put_there);
        writer.map_or_else(|| spans::context(self.of.db, self.of.spans, &node), |call| Ok(Some(call)))
    }

    /// The bits of `expr` as the whole sees it: none when its value isn't an integer, or is from elsewhere.
    fn bits(&self, consts: &Consts<'a>, expr: ExprId) -> Result<Option<u128>, No> {
        let within = self.context(self.id)?;
        match consts.locally(expr, within.map(|call| (self.of.spans, call))) {
            Ok(Value::Int(bits)) => Ok(Some(bits)),
            Ok(_) | Err(No::Constant) => Ok(None),
            Err(No::Answer) => Err(No::Answer),
        }
    }

    /// Whether [`Asker::bits`] may have some for `expr`.
    fn may_be_local(&self, expr: ExprId) -> bool {
        consts::may_be_local(self.of.body, expr)
    }

    /// Whether a macro of another crate, or a proc macro, wrote the whole: rustc's `in_external_macro`.
    fn is_from_elsewhere(&self) -> bool {
        let krate = self.of.def.krate(self.of.db);
        self.context(self.id).ok().flatten().is_some_and(|call| call.loc(self.of.db).def.krate != krate)
    }

    /// `left / right` as a method that gives a part of a second, by a number that may be the right one: what it is called on, and its name.
    fn part_of_a_second(&self, left: ExprId, right: ExprId) -> Option<(ExprId, &'a str)> {
        let Expr::MethodCall { receiver, method_name, args, .. } = &self.of.body[left] else { return None };
        let name = method_name.as_str();
        let may_be = match consts::literal(self.of.body, right) {
            Some(Int::Unsigned(by)) => subsec(name, by).is_some(),
            Some(Int::Signed(_)) => false,
            None => matches!(name, "subsec_micros" | "subsec_nanos") && self.may_be_local(right),
        };
        (args.is_empty() && may_be).then_some((*receiver, name))
    }

    /// Clippy's `duration_subsec`, which asks for no more of the method than its name.
    fn divides_a_duration(&self, receiver: ExprId, name: &str, by: ExprId) -> Answer {
        let consts = self.consts()?;
        let Some(message) = self.bits(&consts, by)?.and_then(|by| subsec(name, by)) else { return Ok(None) };
        let ty = consts.infer.expr_ty(receiver).strip_references();
        if is_unknown(ty) {
            return Err(No::Answer);
        }
        let db = self.of.db;
        let is_duration = matches!(ty.as_adt(), Some((AdtId::StructId(of), _)) if of.krate(db).data(db).origin.is_lang()
            && StructSignature::of(db, of).name.as_str() == "Duration");
        Ok(is_duration.then_some((message, 0)))
    }

    /// `left % right` as the end of a `(x % c + c) % c`.
    fn remainders(&self, left: ExprId, right: ExprId) -> Option<Remainders> {
        let Expr::BinaryOp { lhs, rhs, op: Some(BinaryOp::ArithOp(ArithOp::Add)) } = self.of.body[left] else { return None };
        let has_one = [(lhs, rhs), (rhs, lhs)].into_iter().any(|(by, other)| {
            self.may_be_local(by) && self.remainder(other).is_some_and(|(of, _)| variable(self.of, self.of.body, of).is_some())
        });
        (has_one && self.may_be_local(right)).then_some(Remainders { sum: left, by: right, sides: [lhs, rhs] })
    }

    fn remainder(&self, expr: ExprId) -> Option<(ExprId, ExprId)> {
        match self.of.body[expr] {
            Expr::BinaryOp { lhs, rhs, op: Some(BinaryOp::ArithOp(ArithOp::Rem)) } => Some((lhs, rhs)),
            _ => None,
        }
    }

    /// Clippy's `manual_rem_euclid`: all of it is written in one place.
    fn is_euclids(&self, of: &Remainders) -> Answer {
        let whole = self.context(self.id)?;
        let is_beside = |e: ExprId| self.context(e).map(|at| at == whole);
        for part in [of.sum, of.by, of.sides[0], of.sides[1]] {
            if !is_beside(part)? {
                return Ok(None);
            }
        }
        if self.is_from_elsewhere() {
            return Ok(None);
        }
        let consts = self.consts()?;
        let number = |e: ExprId| {
            let Some(bits) = self.bits(&consts, e)? else { return Ok(None) };
            Ok(match consts.number(bits, consts.infer.expr_ty(e)) {
                Ok(Int::Unsigned(n)) => Some(n),
                Ok(Int::Signed(n)) => u128::try_from(n).ok(),
                Err(No::Constant) => None,
                Err(No::Answer) => return Err(No::Answer),
            })
        };
        let Some(by) = number(of.by)? else { return Ok(None) };
        // The left one is the number when both are.
        let [left, right] = of.sides;
        let (added, other) = match number(left)? {
            Some(added) => (added, right),
            None => match number(right)? {
                Some(added) => (added, left),
                None => return Ok(None),
            },
        };
        let Some((of, first)) = self.remainder(other).filter(|_| added == by) else { return Ok(None) };
        let Some(variable) = variable(self.of, self.of.body, of) else { return Ok(None) };
        if number(first)? != Some(by) || !is_beside(of)? || !is_beside(first)? || !self.has_a_written_type(variable) {
            return Ok(None);
        }
        // `rem_euclid` is of 1.38, and a constant may call it since 1.52.
        Ok(Some((EUCLID, if self.is_const() { 52 } else { 38 })))
    }

    /// Whether `variable` is all of a parameter, or of what a `let` with a type is for: a number without one may have none for a method.
    fn has_a_written_type(&self, variable: BindingId) -> bool {
        let body = self.of.body;
        let is_it = |pat: PatId| matches!(body[pat], Pat::Bind { id, .. } if id == variable);
        if let ExpressionStoreOwnerId::Body(def) = self.of.def {
            let of = Body::of(self.of.db, def);
            if of.self_param.is_some_and(|param| param.formal == variable) || of.params.iter().any(|param| is_it(param.formal)) {
                return true;
            }
        }
        body.exprs().any(|(_, expr)| match expr {
            Expr::Closure { args, .. } => args.iter().any(|arg| is_it(*arg)),
            Expr::Block { statements, .. } => statements.iter().any(|statement| match *statement {
                Statement::Let { pat, type_ref: Some(ty), .. } => is_it(pat) && !matches!(body[ty], TypeRef::Placeholder),
                _ => false,
            }),
            _ => false,
        })
    }

    /// Clippy's `is_in_const_context`: a closure is none, whatever it is in.
    fn is_const(&self) -> bool {
        let body = self.of.body;
        let mut todo: Vec<(ExprId, bool)> = body.expr_roots().map(|root| (root, stores::is_const(self.of.db, self.of.def))).collect();
        while let Some((expr, is_const)) = todo.pop() {
            if expr == self.id {
                return is_const;
            }
            let length = if let Expr::Array(Array::Repeat { repeat, .. }) = body[expr] { Some(repeat) } else { None };
            let within = match body[expr] {
                Expr::Closure { .. } => false,
                Expr::Const(_) => true,
                _ => is_const,
            };
            body.walk_child_exprs(expr, |child| todo.push((child, within || length == Some(child))));
        }
        false
    }

    /// `left | right` as two shifts in two directions.
    fn shifts(&self, left: ExprId, right: ExprId) -> Option<Shifts> {
        let shift = |e: ExprId| match self.of.body[e] {
            Expr::BinaryOp { lhs, rhs, op: Some(BinaryOp::ArithOp(op @ (ArithOp::Shl | ArithOp::Shr))) } => Some((op, (lhs, rhs))),
            _ => None,
        };
        let ((one, left), (other, right)) = (shift(left)?, shift(right)?);
        let may_be = |e: ExprId| self.may_be_local(e) || self.rest(e).is_some_and(|(from, ..)| self.may_be_local(from));
        (one != other && (may_be(left.1) || may_be(right.1)) && !has_side_effects(self.of, left.0)).then_some(Shifts { left, right })
    }

    /// `expr` as something `op` something.
    fn rest(&self, expr: ExprId) -> Option<(ExprId, BinaryOp, ExprId)> {
        match self.of.body[expr] {
            // An assignment is of another kind for clippy.
            Expr::BinaryOp { op: Some(BinaryOp::Assignment { .. }), .. } => None,
            Expr::BinaryOp { lhs, rhs, op: Some(op) } => Some((lhs, op, rhs)),
            _ => None,
        }
    }

    /// Clippy's `manual_rotate`.
    fn rotates(&self, of: &Shifts) -> Answer {
        let whole = self.context(self.id)?;
        let consts = self.consts()?;
        let are_same =
            |one: ExprId, other: ExprId| Ok(!has_side_effects(self.of, one) && Same::new(self.of, whole, Some(&consts)).exprs(one, other)?);
        let ty = consts.infer.expr_ty(self.id);
        let bits = match ty.inner().internee {
            TyKind::Int(int) => int.bit_width(),
            TyKind::Uint(int) => int.bit_width(),
            _ if has_no_answer(ty) => return Err(No::Answer),
            _ => None,
        };
        // Those of a `usize` depend on the target.
        let Some(bits) = bits.map(u128::from) else { return Ok(None) };
        let ((shifted, left), (other, right)) = (of.left, of.right);
        if !are_same(shifted, other)? {
            return Ok(None);
        }
        if let (Some(one), Some(other)) = (self.bits(&consts, left)?, self.bits(&consts, right)?)
            && is_all_of(bits, one, other)
        {
            return Ok(Some((ROTATE, 0)));
        }
        let (amount, (from, op, less)) = match (self.rest(right), self.rest(left)) {
            (Some(rest), _) => (left, rest),
            (None, Some(rest)) => (right, rest),
            (None, None) => return Ok(None),
        };
        let BinaryOp::ArithOp(op) = op else { return Ok(None) };
        let is_the_rest = self.bits(&consts, from)?.is_some_and(|from| is_the_rest(bits, from, op));
        Ok((is_the_rest && are_same(amount, less)?).then_some((ROTATE, 0)))
    }

    /// Whether clippy may have a NaN for `expr`: a literal is none.
    fn may_be_nan(&self, expr: ExprId) -> bool {
        let body = self.of.body;
        !matches!(body[expr], Expr::Literal(_)) && consts::may_compare(body, expr) && !has_a_variable(self.of, body, expr)
    }

    /// Clippy's `cast_nan_to_int`, for a cast to the type `to`.
    fn casts_a_nan(&self, from: ExprId, to: TypeRefId) -> Answer {
        let consts = self.consts()?;
        // What is no float is none whatever its value is.
        let ty = consts.infer.expr_ty(from);
        if !matches!(ty.inner().internee, TyKind::Float(_)) {
            // rust-analyzer gives a name that it doesn't find the type that it is cast to.
            return if has_no_answer(ty) || self.has_no_item(&consts, from) { Err(No::Answer) } else { Ok(None) };
        }
        if !consts.is_nan(from)? || self.is_from_elsewhere() || self.is_under_a_cfg(to) {
            return Ok(None);
        }
        let ty = consts.infer.expr_ty(self.id);
        if is_unknown(ty) { Err(No::Answer) } else { Ok(of_a_nan(ty).map(|message| (message, 0))) }
    }

    /// Whether `expr` is a name that is of nothing.
    fn has_no_item(&self, consts: &Consts<'a>, expr: ExprId) -> bool {
        let Expr::Path(path) = &self.of.body[expr] else { return false };
        let db = self.of.db;
        let mut resolver = self.of.def.resolver(db);
        let _ = resolver.update_to_inner_scope(db, self.of.def, expr);
        consts.infer.assoc_resolutions_for_expr(expr).is_none()
            && consts.infer.variant_resolution_for_expr(expr).is_none()
            && resolver.resolve_path_in_value_ns_fully(db, path, self.of.body.expr_path_hygiene(expr)).is_none()
    }

    /// What clippy asks of the type of every cast: whether `ty` is an alias with a `cfg` of its own.
    fn is_under_a_cfg(&self, ty: TypeRefId) -> bool {
        let TypeRef::Path(path) = &self.of.body[ty] else { return false };
        let db = self.of.db;
        let mut resolver = self.of.def.resolver(db);
        let _ = resolver.update_to_inner_scope(db, self.of.def, self.id);
        let Some(TypeNs::TypeAliasId(alias)) = resolver.resolve_path_in_type_ns_fully(db, path) else { return false };
        let item = item_of(db, ExpressionStoreOwnerId::Signature(alias.into()));
        item.is_some_and(|item| {
            let metas = item.value.children().filter_map(ast::Attr::cast).filter_map(|attr| attr.meta());
            metas.into_iter().any(|meta| matches!(meta, ast::Meta::CfgMeta(_) | ast::Meta::CfgAttrMeta(_)))
        })
    }
}

/// Whether rust-analyzer doesn't know `ty`, or only that it is what an operator makes of a type that it doesn't know.
fn has_no_answer(ty: Ty<'_>) -> bool {
    is_unknown(ty) || matches!(ty.inner().internee, TyKind::Alias(of) if of.args.types().any(is_unknown))
}

/// What clippy says of a NaN that is cast to `ty`, if that is an integer.
fn of_a_nan(ty: Ty<'_>) -> Option<&'static str> {
    macro_rules! says {
        ($($name:literal)*) => { [$(($name, concat!("casting a known NaN to ", $name))),*] };
    }
    let (letter, bits) = match ty.inner().internee {
        TyKind::Int(int) => ("i", int.bit_width()),
        TyKind::Uint(int) => ("u", int.bit_width()),
        _ => return None,
    };
    let name = bits.map_or_else(|| format!("{letter}size"), |bits| format!("{letter}{bits}"));
    let all = says!("i8" "i16" "i32" "i64" "i128" "isize" "u8" "u16" "u32" "u64" "u128" "usize");
    all.into_iter().find(|(of, _)| *of == name).map(|(_, message)| message)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Against every shift of a byte: the two are its rotation.
    #[test]
    fn shifts_by_all_of_the_bits_rotate() {
        for (one, other) in (1..8_u32).flat_map(|one| (1..8_u32).map(move |other| (one, other))) {
            let is_rotation = (0..=u8::MAX).all(|x| (x << one) | (x >> other) == x.rotate_left(one));
            assert_eq!(is_all_of(8, one.into(), other.into()), is_rotation, "{one} {other}");
        }
    }

    /// Against every shift of a byte but by none: what is left is the other shift.
    #[test]
    fn the_rest_is_what_is_left_of_the_bits() {
        for from in 0..16_u32 {
            let is_rest = |rest: fn(u32, u32) -> u32| (1..8).all(|s| rest(from, s) == 8 - s);
            assert_eq!(is_the_rest(8, from.into(), ArithOp::Sub), is_rest(u32::wrapping_sub), "{from}");
            // `7 ^ s` is one less than that: clippy takes it for the rest all the same.
            assert_eq!(is_the_rest(8, from.into(), ArithOp::BitXor), (1..8).all(|s| from ^ s == 7 - s), "{from}");
            assert!(!is_the_rest(8, from.into(), ArithOp::Add));
        }
    }

    #[test]
    fn a_part_of_a_second_has_a_method() {
        let part = std::time::Duration::new(1, 987_654_321);
        let (micros, nanos) = (part.subsec_micros(), part.subsec_nanos());
        assert_eq!((subsec("subsec_nanos", 1_000_000), nanos / 1_000_000), (Some(MILLIS), part.subsec_millis()));
        assert_eq!((subsec("subsec_nanos", 1_000), nanos / 1_000), (Some(MICROS), micros));
        assert_eq!((subsec("subsec_micros", 1_000), micros / 1_000), (Some(MILLIS), part.subsec_millis()));
        assert_eq!([subsec("subsec_micros", 1_000_000), subsec("subsec_millis", 1_000), subsec("subsec_nanos", 10)], [None; 3]);
    }
}
