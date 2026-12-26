//! The lints on what is compared with a constant, by the rules of clippy 1.100.1: `absurd_extreme_comparisons`, `bad_bit_mask`,
//! `ineffective_bit_mask`, `impossible_comparisons` and `redundant_comparisons` (`operators/`), and `manual_range_contains` (`ranges.rs`).
//!
//! The first looks only at what is written in a file. The two on masks want the comparison, its operators and its constants to be from one
//! place, and leave alone what a macro of another crate writes. The last three take what any macro makes.

use super::bodies::{is_unknown, written_at};
use super::bounds::{has_a_variable, is_taken_for_a_proc_macro_s, node_of, place, variable};
use super::constants::{Found, is_same, token_of};
use super::consts::{self, Consts, Int, No};
use super::made::{Of, Seen};
use super::same::{Same, has_side_effects};
use super::spans::{At, Expansion, without_parens};
use crate::Lint;
use crate::suggest::Told;
use ra_ap_hir_def::HasModule;
use ra_ap_hir_def::expr_store::ExpressionStore;
use ra_ap_hir_def::hir::{ArithOp, BinaryOp, BindingId, CmpOp, Expr, ExprId, LogicOp, Ordering as Direction};
use ra_ap_hir_expand::{InFile, MacroCallId};
use ra_ap_hir_ty::next_solver::{Ty, TyKind};
use ra_ap_ide_db::base_db::SourceDatabase;
use ra_ap_syntax::{SyntaxNode, TextRange, TextSize};
use std::cmp::Ordering;

/// The lints that are answered here.
pub(super) const LINTS: &[Lint] = &[
    Lint::AbsurdExtremeComparisons,
    Lint::BadBitMask,
    Lint::ImpossibleComparisons,
    Lint::IneffectiveBitMask,
    Lint::ManualRangeContains,
    Lint::RedundantComparisons,
];
/// Those of two comparisons of one thing.
const ON_PAIRS: [Lint; 2] = [Lint::ImpossibleComparisons, Lint::RedundantComparisons];

const ABSURD: &str =
    "this comparison involving the minimum or maximum element for this type contains a case that is always true or always false";
const ALWAYS: &str = "this comparison is always true";
const NEVER: &str = "this comparison is always false";
const UNAFFECTED: &str = "this comparison's result is unaffected by the bitwise operation";
const IMPOSSIBLE: &str = "boolean expression will never evaluate to 'true'";
const LEFT: &str = "left-hand side of `&&` operator has no effect";
const RIGHT: &str = "right-hand side of `&&` operator has no effect";

type Answer<T> = Result<T, No>;

/// What [`LINTS`] among `lints` say of the body `of`.
pub(super) fn read(of: &Of<'_>, lints: &[Lint]) -> Found {
    let mut reader = Reader { of, out: Found::default() };
    let is_on = |lint: Lint| lints.contains(&lint);
    if !LINTS.iter().any(|lint| is_on(*lint)) {
        return reader.out;
    }
    for (id, expr) in of.body.exprs() {
        let Expr::BinaryOp { lhs, rhs, op: Some(op) } = *expr else { continue };
        let compares = matches!(op, BinaryOp::CmpOp(_));
        let combines = joins(op).is_some();
        if !(compares || combines) {
            continue;
        }
        let Some(node) = node_of(of, id) else { continue };
        let operator = token_of(&node.value).and_then(|token| node.with_value(token).original_file_range_opt(of.db));
        reader.out.looked_at.extend(operator.map(|at| (at.file_id.file_id(of.db), at.range.start())));
        if let Some(is_and) = joins(op).filter(|_| is_on(Lint::ManualRangeContains)) {
            reader.ranges((id, &node), is_and, op, (lhs, rhs));
        }
        if op == BinaryOp::LogicOp(LogicOp::And) && ON_PAIRS.into_iter().any(is_on) {
            let answer = reader.pair((id, &node), lhs, rhs);
            if answer != Ok(None) {
                for lint in ON_PAIRS.into_iter().filter(|lint| is_on(*lint)) {
                    let of_lint = answer.map(|found| found.filter(|(of, _)| *of == lint).map(|(_, message)| message));
                    reader.say(lint, (id, &node), of_lint);
                }
            }
        }
        let BinaryOp::CmpOp(op) = op else { continue };
        if is_on(Lint::AbsurdExtremeComparisons)
            && let CmpOp::Ord { ordering, strict } = op
        {
            let (less, more) = if ordering == Direction::Less { (lhs, rhs) } else { (rhs, lhs) };
            if reader.may_be_absurd(less, more, strict) && reader.context(&node).is_none() {
                let answer = reader.absurd(id, less, more, strict);
                let told = answer.ok().flatten().and_then(|absurd| reader.explained(absurd, lhs, rhs)).unwrap_or_default();
                let at = place(of, &node);
                reader.say_at(Lint::AbsurdExtremeComparisons, (id, &node), at, answer.map(|found| found.map(|_| ABSURD)), told);
            }
        }
        if is_on(Lint::BadBitMask) || is_on(Lint::IneffectiveBitMask) {
            let answer = reader.mask((id, &node), op, lhs, rhs);
            if answer != Ok(None) && !reader.is_left_alone((id, &node)) {
                // Without an answer it may be either.
                for lint in [Lint::BadBitMask, Lint::IneffectiveBitMask].into_iter().filter(|lint| is_on(*lint)) {
                    let of_lint = answer.map(|found| found.filter(|(of, _)| *of == lint).map(|(_, message)| message));
                    reader.say(lint, (id, &node), of_lint);
                }
            }
        }
    }
    reader.out
}

/// Whether `op` is one of clippy's `and`s, for one that has two comparisons for its sides, or one of its `or`s.
fn joins(op: BinaryOp) -> Option<bool> {
    match op {
        BinaryOp::LogicOp(LogicOp::And) | BinaryOp::ArithOp(ArithOp::BitAnd) => Some(true),
        BinaryOp::LogicOp(LogicOp::Or) | BinaryOp::ArithOp(ArithOp::BitOr) => Some(false),
        _ => None,
    }
}

/// An expression with its syntax.
type Whole<'a> = (ExprId, &'a InFile<SyntaxNode>);

struct Reader<'a> {
    of: &'a Of<'a>,
    out: Found,
}

/// A variable's comparison with a constant.
struct Bound {
    variable: BindingId,
    /// Where it is named.
    name: ExprId,
    value: ExprId,
    /// Which side of the value the variable is on.
    side: Ordering,
    is_closed: bool,
}

/// Why a comparison is absurd: `end` is the least value of its type, or else the greatest.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Absurd {
    end: ExprId,
    is_least: bool,
    so: Always,
}

/// Clippy's `AbsurdComparisonResult`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Always {
    False,
    True,
    /// The two sides are equal wherever it is true.
    Equal,
}

impl<'a> Reader<'a> {
    fn say(&mut self, lint: Lint, (id, node): Whole<'_>, answer: Answer<Option<&'static str>>) {
        let at = place(self.of, node);
        self.say_at(lint, (id, node), at, answer, Told::Nothing);
    }

    fn say_at(&mut self, lint: Lint, (id, node): Whole<'_>, at: Option<At>, answer: Answer<Option<&'static str>>, told: Told) {
        let message = match answer {
            Ok(None) | Err(No::Constant) => return,
            Ok(Some(message)) => Some(message.into()),
            Err(No::Answer) => None,
        };
        // `RangeInclusive::contains` is of 1.35.
        let since = if lint == Lint::ManualRangeContains { 35 } else { 0 };
        self.out.seen.push(Seen { lint, expr: Some(id), node: node.clone(), message, since, place: at, told });
    }

    fn consts(&mut self, id: ExprId) -> Answer<Consts<'a>> {
        self.out.inferred = true;
        let infer = self.of.infer(id).ok_or(No::Answer)?;
        Ok(Consts::new(self.of.db, self.of.def, (self.of.body, self.of.map), infer))
    }

    fn may_be_constant(&self, expr: ExprId) -> bool {
        consts::may_compare(self.of.body, expr) && !has_a_variable(self.of, self.of.body, expr)
    }

    fn within(&self, node: &InFile<SyntaxNode>) -> Option<Expansion<'a>> {
        within(self.of, node)
    }

    /// The macro call whose definition rustc has `node` in, or none for a file: its `SyntaxContext`.
    fn context(&self, node: &InFile<SyntaxNode>) -> Option<MacroCallId> {
        context(self.of, node)
    }

    /// Whether the types may say that `less < more`, or `less <= more` if it isn't `strict`, is absurd.
    fn may_be_absurd(&self, less: ExprId, more: ExprId, strict: bool) -> bool {
        let is_zero = |n: Int| matches!(n, Int::Unsigned(0) | Int::Signed(0));
        let is_greatest = |n: Int| matches!(n, Int::Unsigned(n) if n >= 0x7f && n.checked_add(1).is_none_or(u128::is_power_of_two));
        let may_be = |e: ExprId, is_least: bool, is_most: bool| match consts::literal(self.of.body, e) {
            // The least of a signed type has no value for clippy when it is written so.
            Some(n) => (is_least && is_zero(n)) || (is_most && is_greatest(n)),
            None => self.may_be_constant(e),
        };
        may_be(less, !strict, true) || may_be(more, true, !strict)
    }

    /// Clippy's `detect_absurd_comparison`.
    fn absurd(&mut self, id: ExprId, less: ExprId, more: ExprId, strict: bool) -> Answer<Option<Absurd>> {
        let consts = self.consts(id)?;
        let (one, other) = (consts.infer.expr_ty(less), consts.infer.expr_ty(more));
        let (left, right) = (consts.extreme(less), consts.extreme(more));
        if (left, right) == (Err(No::Constant), Err(No::Constant)) {
            return Ok(None);
        }
        // The type of a number may be known by the other side alone.
        if is_unknown(one) || is_unknown(other) {
            return Err(No::Answer);
        }
        if !is_same(one, other) || self.casts_a_size(&consts, less)? || self.casts_a_size(&consts, more)? {
            return Ok(None);
        }
        let end = |end: Answer<Option<Ordering>>| if end == Err(No::Constant) { Ok(None) } else { end };
        let (left, right) = (end(left)?, end(right)?);
        let (is_least, is_greatest) = (|end| end == Some(Ordering::Less), |end| end == Some(Ordering::Greater));
        let so = |end: ExprId, is_least: bool, so: Always| Some(Absurd { end, is_least, so });
        Ok(match strict {
            true if is_greatest(left) => so(less, false, Always::False),
            true if is_least(right) => so(more, true, Always::False),
            false if is_least(left) => so(less, true, Always::True),
            false if is_greatest(left) => so(less, false, Always::Equal),
            false if is_least(right) => so(more, true, Always::Equal),
            false if is_greatest(right) => so(more, false, Always::True),
            _ => None,
        })
    }

    /// Why `lhs` and `rhs` are absurd to compare, as clippy says it.
    fn explained(&self, absurd: Absurd, lhs: ExprId, rhs: ExprId) -> Option<Told> {
        let so = match absurd.so {
            Always::False => "this comparison is always false".to_owned(),
            Always::True => "this comparison is always true".to_owned(),
            Always::Equal => format!(
                "the case where the two sides are not equal never occurs, consider using `{} == {}` instead",
                self.source(lhs)?,
                self.source(rhs)?
            ),
        };
        let which = if absurd.is_least { "minimum" } else { "maximum" };
        Some(Told::Help(format!("because `{}` is the {which} value for this type, {so}", self.source(absurd.end)?)))
    }

    /// The text of `expr` with the parentheses around it, when it is written in a file and no macro's.
    fn source(&self, expr: ExprId) -> Option<&'a str> {
        let (node, ..) = written_at(self.of.db, self.of.map, expr)?;
        let (file, range) = place(self.of, &node)?;
        self.of.db.file_text(file).text(self.of.db).get(range.start().into()..range.end().into())
    }

    /// Whether `expr` is a cast between a `usize` or an `isize` and another type.
    fn casts_a_size(&self, consts: &Consts<'a>, expr: ExprId) -> Answer<bool> {
        let Expr::Cast { expr: from, .. } = self.of.body[expr] else { return Ok(false) };
        let is_size = |ty: Ty<'_>| match ty.inner().internee {
            TyKind::Int(int) => Ok(int.bit_width().is_none()),
            TyKind::Uint(int) => Ok(int.bit_width().is_none()),
            _ if is_unknown(ty) => Err(No::Answer),
            _ => Ok(false),
        };
        Ok(is_size(consts.infer.expr_ty(from))? != is_size(consts.infer.expr_ty(expr))?)
    }

    /// Clippy's `bit_mask`: which lint the comparison has, and what it says.
    fn mask(&mut self, (id, node): Whole<'_>, op: CmpOp, lhs: ExprId, rhs: ExprId) -> Answer<Option<(Lint, &'static str)>> {
        let compared = Compared::of(op);
        let masks = [Mask::of(self.of.body, lhs, rhs, compared), Mask::of(self.of.body, rhs, lhs, compared.swapped())];
        let masks: Vec<Mask> = masks.into_iter().flatten().filter(|mask| self.may_judge(mask)).collect();
        if masks.is_empty() {
            return Ok(None);
        }
        let context = self.context(node);
        let consts = self.consts(id)?;
        let ty = |e: ExprId| consts.infer.expr_ty(e).strip_references();
        let is_integer = |e: ExprId| match ty(e).inner().internee {
            TyKind::Int(_) | TyKind::Uint(_) => Ok(true),
            _ if is_unknown(ty(e)) => Err(No::Answer),
            _ => Ok(false),
        };
        let bits = |e: ExprId| match consts.bits(e) {
            Ok(bits) => Ok(self.is_seen_from(e, context).then_some(bits)),
            Err(No::Constant) => Ok(None),
            Err(No::Answer) => Err(No::Answer),
        };
        for Mask { whole, op, left, right, value, compared } in masks {
            if !self.has_its_operator_in(whole, context) {
                continue;
            }
            let Some(number) = bits(value)? else { continue };
            if !is_integer(value)? {
                continue;
            }
            if !is_integer(left)? || !is_integer(right)? {
                return Ok(None);
            }
            let mask = match bits(right)? {
                Some(mask) => Some(mask),
                None => bits(left)?,
            };
            let is_unsigned = matches!(ty(left).inner().internee, TyKind::Uint(_));
            return Ok(mask.and_then(|mask| judge(op, compared, mask, number, is_unsigned)));
        }
        Ok(None)
    }

    /// Clippy's `const_comparisons`, for `left && right`: which lint it has, and what that says.
    fn pair(&mut self, (id, node): Whole<'_>, left: ExprId, right: ExprId) -> Answer<Option<(Lint, &'static str)>> {
        let (Some(one), Some(other)) = (Against::of(self.of.body, left), Against::of(self.of.body, right)) else { return Ok(None) };
        let context = self.context(node);
        let is_a_pair = |one: &Against, other: &Against| {
            let literal = |of: &Against| match consts::literal(self.of.body, of.value) {
                Some(Int::Unsigned(n)) => Some(n),
                _ => None,
            };
            let may_find = literal(one).zip(literal(other)).is_none_or(|(l, r)| paired(one.op, other.op, l.cmp(&r)).is_some());
            may_find
                && self.may_be_constant(one.value)
                && self.may_be_constant(other.value)
                && Same::new(self.of, context, None).exprs(one.compared, other.compared) != Ok(false)
                && !has_side_effects(self.of, one.compared)
        };
        // Which side of each has a value may need the types too.
        let may_be = [&one, &one.turned()].into_iter().any(|one| [&other, &other.turned()].into_iter().any(|other| is_a_pair(one, other)));
        if !may_be {
            return Ok(None);
        }
        let consts = self.consts(id)?;
        let with_its_value = |of: Against| {
            let has_value = |e: ExprId| if self.may_be_constant(e) { consts.has_value(e) } else { Ok(false) };
            Ok(match (has_value(of.value)?, has_value(of.compared)?) {
                (true, false) => Some(of),
                (false, true) => Some(of.turned()),
                _ => None,
            })
        };
        let (Some(one), Some(other)) = (with_its_value(one)?, with_its_value(other)?) else { return Ok(None) };
        if has_side_effects(self.of, one.compared) || !Same::new(self.of, context, Some(&consts)).exprs(one.compared, other.compared)? {
            return Ok(None);
        }
        let (ty, with) = (consts.infer.expr_ty(one.value), consts.infer.expr_ty(other.value));
        if [ty, with, consts.infer.expr_ty(one.compared)].into_iter().any(is_unknown) {
            return Err(No::Answer);
        }
        if !is_same(ty, with) {
            return Ok(None);
        }
        Ok(consts.order(one.value, other.value)?.and_then(|order| paired(one.op, other.op, order)))
    }

    /// Whether the types may say something of `mask`. Most are literals that are as they should be, and need none.
    fn may_judge(&self, mask: &Mask) -> bool {
        let Mask { op, left, right, value, compared, .. } = *mask;
        let (is_left, is_right) = (self.may_be_constant(left), self.may_be_constant(right));
        if !self.may_be_constant(value) || !(is_left || is_right) {
            return false;
        }
        let bits = if is_right { right } else { left };
        match (consts::literal(self.of.body, bits), consts::literal(self.of.body, value)) {
            (Some(Int::Unsigned(bits)), Some(Int::Unsigned(value))) => judge(op, compared, bits, value, true).is_some(),
            _ => true,
        }
    }

    /// Whether the operator of `expr` is written where `context` is.
    fn has_its_operator_in(&self, expr: ExprId, context: Option<MacroCallId>) -> bool {
        let Some(node) = node_of(self.of, expr) else { return false };
        let writer = token_of(&node.value).and_then(|operator| self.within(&node)?.writer(&operator));
        writer == context
    }

    /// Clippy's `walk_span_to_context`: whether `expr` is from `context`, or from a macro that is called there.
    fn is_seen_from(&self, expr: ExprId, context: Option<MacroCallId>) -> bool {
        let Some(node) = node_of(self.of, expr) else { return false };
        let outer = |call: &MacroCallId| call.loc(self.of.db).ctxt.outer_expn(self.of.db).map(MacroCallId::from);
        context.is_none() || std::iter::successors(self.context(&node), outer).any(|call| Some(call) == context)
    }

    /// Whether a macro of another crate, or a proc macro, wrote the comparison `node`.
    fn is_left_alone(&self, (id, node): Whole<'_>) -> bool {
        let krate = self.of.def.krate(self.of.db);
        self.context(node).is_some_and(|call| call.loc(self.of.db).def.krate != krate)
            || is_taken_for_a_proc_macro_s(self.of, node)
            || !(has_its_end(self.of, (id, node), true) && has_its_end(self.of, (id, node), false))
    }

    /// Clippy's `check_possible_range_contains`, for `left && right` or `left || right`. Of `a && x >= 1 && x < 9` the last two are looked at too.
    fn ranges(&mut self, whole: Whole<'_>, is_and: bool, op: BinaryOp, (mut left, right): (ExprId, ExprId)) {
        // Without a comparison on its right it has none at all.
        let Some(last) = self.bound(right) else { return };
        let mut at = None;
        loop {
            let first = self.bound(left).filter(|first| first.variable == last.variable && first.side != last.side);
            if let Some(first) = first {
                let answer = self.range(whole.0, is_and, &first, &last);
                let told = if matches!(answer, Ok(Some(_))) { self.contains(is_and, &first, &last) } else { None };
                let told = told.unwrap_or_default();
                match at {
                    None => self.say_at(Lint::ManualRangeContains, whole, place(self.of, whole.1), answer, told),
                    at => self.say_at(Lint::ManualRangeContains, whole, at, answer, told),
                }
            }
            match self.of.body[left] {
                Expr::BinaryOp { rhs, op: Some(of), .. } if of == op => left = rhs,
                _ => return,
            }
            at = self.between(left, right);
            if at.is_none() {
                return;
            }
        }
    }

    /// Where the code from `first` to `last` is, unless a parenthesis in it has no other.
    fn between(&self, first: ExprId, last: ExprId) -> Option<At> {
        let place = |e: ExprId| place(self.of, &node_of(self.of, e)?);
        let ((file, start), (other, end)) = (place(first)?, place(last)?);
        let range = TextRange::new(start.start().min(end.end()), start.start().max(end.end()));
        let text = self.of.db.file_text(file).text(self.of.db);
        let text = text.get(range.start().into()..range.end().into()).filter(|_| file == other)?;
        (text.matches('(').count() == text.matches(')').count()).then_some((file, range))
    }

    /// Clippy's `check_range_bounds`, but for whether the value has one.
    fn bound(&self, expr: ExprId) -> Option<Bound> {
        let Expr::BinaryOp { lhs, rhs, op: Some(BinaryOp::CmpOp(CmpOp::Ord { ordering, strict })) } = self.of.body[expr] else {
            return None;
        };
        let side = if ordering == Direction::Less { Ordering::Less } else { Ordering::Greater };
        let (variable, name, value, side) = match variable(self.of, self.of.body, lhs) {
            Some(variable) => (variable, lhs, rhs, side),
            None => (variable(self.of, self.of.body, rhs)?, rhs, lhs, side.reverse()),
        };
        self.may_be_constant(value).then_some(Bound { variable, name, value, side, is_closed: !strict })
    }

    /// The call of `contains` that says what `one` and `other` do, which [`Reader::range`] is right for.
    fn contains(&self, is_and: bool, one: &Bound, other: &Bound) -> Option<Told> {
        // Of an `or`, what is below the range is below its start.
        let (lower, upper) = if (one.side == Ordering::Less) == is_and { (other, one) } else { (one, other) };
        let dots = if upper.is_closed == is_and { "..=" } else { ".." };
        let (name, low, high) = (self.source(one.name)?, self.source(lower.value)?, self.source(upper.value)?);
        let (not, space) = (if is_and { "" } else { "!" }, if low.ends_with('.') { " " } else { "" });
        Some(Told::Contains(format!("{not}({low}{space}{dots}{high}).contains(&{name})")))
    }

    /// What clippy says of the bounds `one` and `other`, on two sides of one variable.
    fn range(&mut self, id: ExprId, is_and: bool, one: &Bound, other: &Bound) -> Answer<Option<&'static str>> {
        let literal = |bound: &Bound| consts::literal(self.of.body, bound.value);
        let (order, is_float) = if let (Some(Int::Unsigned(one)), Some(Int::Unsigned(other))) = (literal(one), literal(other)) {
            (Some(one.cmp(&other)), false)
        } else {
            let consts = self.consts(id)?;
            let is_float = matches!(consts.infer.expr_ty(one.value).inner().internee, TyKind::Float(_));
            (consts.order(one.value, other.value)?, is_float)
        };
        let below = if is_and { other.side } else { one.side };
        // A NaN is outside of any range, and neither below nor above it.
        if order != Some(below) || (!is_and && is_float) {
            return Ok(None);
        }
        let (lower, upper) = if below == Ordering::Less { (one, other) } else { (other, one) };
        Ok(match (is_and, lower.is_closed, upper.is_closed) {
            (true, true, false) => Some("manual `Range::contains` implementation"),
            (true, true, true) => Some("manual `RangeInclusive::contains` implementation"),
            (false, false, true) => Some("manual `!Range::contains` implementation"),
            (false, false, false) => Some("manual `!RangeInclusive::contains` implementation"),
            _ => None,
        })
    }
}

fn within<'a>(of: &Of<'a>, node: &InFile<SyntaxNode>) -> Option<Expansion<'a>> {
    node.file_id.macro_file().map(|call| Expansion { db: of.db, spans: of.spans, call })
}

/// See [`Reader::context`].
pub(super) fn context(of: &Of<'_>, node: &InFile<SyntaxNode>) -> Option<MacroCallId> {
    within(of, node)?.context(&node.value)
}

/// Whether the text of `whole`, an operator's or a call's, starts, or ends, with what its first operand, or its last, does. Clippy takes
/// `same!(x & 1) == 2` for a proc macro's: the macro gives back the operand that it got, which doesn't start with a `same!`.
pub(super) fn has_its_end(of: &Of<'_>, (id, node): Whole<'_>, is_start: bool) -> bool {
    let around = context(of, node);
    let mut operand = (id, node.clone());
    loop {
        let next = match &of.body[operand.0] {
            Expr::BinaryOp { lhs, rhs, .. } => *if is_start { lhs } else { rhs },
            Expr::MethodCall { receiver: e, .. }
            | Expr::Field { expr: e, .. }
            | Expr::Index { base: e, .. }
            | Expr::Cast { expr: e, .. }
                if is_start =>
            {
                *e
            }
            Expr::MethodCall { args, .. } if !is_start && !args.is_empty() => args[args.len() - 1],
            _ => break,
        };
        let Some(node) = node_of(of, next) else { return true };
        if context(of, &node) != around {
            return true;
        }
        operand = (next, node);
    }
    // Of a `u8::MIN` clippy has only how it ends.
    if is_start && is_of_a_type(of, operand.0) {
        return true;
    }
    // Clippy takes both without the parentheses, and `(one!(1))` starts with its macro.
    let end = |(file, range): At| {
        let text = of.db.file_text(file).text(of.db).get(range.start().into()..range.end().into())?;
        let is_around = |c: char| c.is_whitespace() || c == if is_start { '(' } else { ')' } || (!is_start && c == ',');
        Some(if is_start {
            range.end() - TextSize::of(text.trim_start_matches(is_around))
        } else {
            range.start() + TextSize::of(text.trim_end_matches(is_around))
        })
    };
    let alone = without_parens(of.db, of.spans, &operand.1).map(|(at, _)| at);
    place(of, node).and_then(end) == alone.and_then(end)
}

/// Whether `expr` is a path that goes on from a type, as `u8::MIN`, and not a `<u8 as Trait>::NAME`.
fn is_of_a_type(of: &Of<'_>, expr: ExprId) -> bool {
    let Expr::Path(path) = &of.body[expr] else { return false };
    let has_a_trait = path.segments().iter().any(|s| s.args_and_bindings.is_some_and(|args| args.has_self_type));
    !has_a_trait && of.infer(expr).is_some_and(|infer| infer.assoc_resolutions_for_expr(expr).is_some())
}

/// `x < 9`, as clippy's `const_comparisons` has it: with the constant on the right.
#[derive(Clone, Copy)]
struct Against {
    compared: ExprId,
    op: Order,
    value: ExprId,
}

impl Against {
    fn of(body: &ExpressionStore, expr: ExprId) -> Option<Against> {
        match body[expr] {
            Expr::BinaryOp { lhs, rhs, op: Some(BinaryOp::CmpOp(CmpOp::Ord { ordering, strict })) } => {
                Some(Against { compared: lhs, op: Order { is_less: ordering == Direction::Less, strict }, value: rhs })
            }
            _ => None,
        }
    }

    fn turned(self) -> Against {
        Against { compared: self.value, op: self.op.turned(), value: self.compared }
    }
}

/// `<`, `<=`, `>` or `>=`.
#[derive(Clone, Copy, Debug)]
pub(super) struct Order {
    pub(super) is_less: bool,
    pub(super) strict: bool,
}

impl Order {
    pub(super) fn turned(self) -> Order {
        Order { is_less: !self.is_less, ..self }
    }
}

/// What clippy says of `x one a && x other b`, for an `a` that is `order` to `b`.
pub(super) fn paired(one: Order, other: Order, order: Ordering) -> Option<(Lint, &'static str)> {
    // `x >= 1 && x <= 1` is another lint's.
    if !one.strict && !other.strict && order == Ordering::Equal {
        return None;
    }
    if one.is_less != other.is_less {
        let is_possible = order == if one.is_less { Ordering::Greater } else { Ordering::Less };
        return (!is_possible).then_some((Lint::ImpossibleComparisons, IMPOSSIBLE));
    }
    let is_left_useless = match order {
        Ordering::Equal => !one.strict,
        Ordering::Less => !one.is_less,
        Ordering::Greater => one.is_less,
    };
    Some((Lint::RedundantComparisons, if is_left_useless { LEFT } else { RIGHT }))
}

/// `left & right` and the like, compared with a value.
#[derive(Clone, Copy)]
struct Mask {
    whole: ExprId,
    op: ArithOp,
    left: ExprId,
    right: ExprId,
    value: ExprId,
    /// With the value on the right.
    compared: Compared,
}

impl Mask {
    fn of(body: &ExpressionStore, whole: ExprId, value: ExprId, compared: Compared) -> Option<Mask> {
        match body[whole] {
            Expr::BinaryOp { lhs, rhs, op: Some(BinaryOp::ArithOp(op @ (ArithOp::BitAnd | ArithOp::BitOr | ArithOp::BitXor))) } => {
                Some(Mask { whole, op, left: lhs, right: rhs, value, compared })
            }
            _ => None,
        }
    }
}

/// A comparison as clippy has it: one that is negated is `!=`, `>=` for `Less` and `<=` for `Greater`.
#[derive(Clone, Copy)]
pub(super) struct Compared {
    kind: Ordering,
    is_negated: bool,
}

impl Compared {
    pub(super) fn of(op: CmpOp) -> Compared {
        let (kind, is_negated) = match op {
            CmpOp::Eq { negated } => (Ordering::Equal, negated),
            CmpOp::Ord { ordering: Direction::Less, strict: true } => (Ordering::Less, false),
            CmpOp::Ord { ordering: Direction::Less, strict: false } => (Ordering::Greater, true),
            CmpOp::Ord { ordering: Direction::Greater, strict: true } => (Ordering::Greater, false),
            CmpOp::Ord { ordering: Direction::Greater, strict: false } => (Ordering::Less, true),
        };
        Compared { kind, is_negated }
    }

    pub(super) fn swapped(self) -> Compared {
        Compared { kind: self.kind.reverse(), ..self }
    }
}

/// What clippy says of `x op mask` compared with `value`, by their bits. Of a `>` and a `<=` it says the opposite of what is so: that `x & 1 > 1`
/// is always true.
pub(super) fn judge(op: ArithOp, compared: Compared, mask: u128, value: u128, is_unsigned: bool) -> Option<(Lint, &'static str)> {
    use ArithOp::{BitAnd, BitOr, BitXor};
    let Compared { kind, is_negated } = compared;
    let bad = |is_true: bool| Some((Lint::BadBitMask, if is_true { ALWAYS } else { NEVER }));
    let ineffective = Some((Lint::IneffectiveBitMask, UNAFFECTED));
    if op == BitAnd && mask == 0 {
        return bad((kind == 0.cmp(&value)) != is_negated);
    }
    match (kind, op) {
        (Ordering::Equal, BitAnd) if mask & value != value => bad(is_negated),
        (Ordering::Equal, BitOr) if mask | value != value => bad(is_negated),
        (Ordering::Equal, _) => None,
        _ if !is_unsigned => None,
        (Ordering::Less, BitAnd) if mask < value => bad(!is_negated),
        (Ordering::Less, BitOr) if mask >= value => bad(is_negated),
        (Ordering::Less, BitXor) if mask == 0 && value == 0 => bad(is_negated),
        // For a 0 clippy's shift is by none, and not by all.
        (Ordering::Less, BitXor | BitOr) if u128::MAX.wrapping_shl(value.trailing_zeros()) & mask == 0 => ineffective,
        (Ordering::Greater, BitAnd) if mask <= value => bad(!is_negated),
        (Ordering::Greater, BitOr) if mask > value => bad(is_negated),
        (Ordering::Greater, BitXor | BitOr) if u128::MAX.unbounded_shl(value.trailing_ones()) & mask == 0 => ineffective,
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Compare = fn(&u128, &u128) -> bool;
    type Apply = fn(u128, u128) -> u128;

    /// Against every number of four bits: what is always so is, and a mask without effect has none.
    #[test]
    fn a_mask_is_judged_as_it_works() {
        let ops: [(CmpOp, Compare); 6] = [
            (CmpOp::Eq { negated: false }, u128::eq),
            (CmpOp::Eq { negated: true }, u128::ne),
            (CmpOp::Ord { ordering: Direction::Less, strict: true }, u128::lt),
            (CmpOp::Ord { ordering: Direction::Less, strict: false }, u128::le),
            (CmpOp::Ord { ordering: Direction::Greater, strict: true }, u128::gt),
            (CmpOp::Ord { ordering: Direction::Greater, strict: false }, u128::ge),
        ];
        let masks: [(ArithOp, Apply); 3] =
            [(ArithOp::BitAnd, |x, m| x & m), (ArithOp::BitOr, |x, m| x | m), (ArithOp::BitXor, |x, m| x ^ m)];
        let mut found = 0;
        for (cmp, compare) in ops {
            for (op, apply) in masks {
                for (mask, value) in (0..16).flat_map(|mask| (0..16).map(move |value| (mask, value))) {
                    let Some((lint, message)) = judge(op, Compared::of(cmp), mask, value, true) else { continue };
                    found += 1;
                    for x in 0..16 {
                        let is_so = compare(&apply(x, mask), &value);
                        // See `judge`; but of a mask of no bits it is right.
                        let is_reversed = Compared::of(cmp).kind == Ordering::Greater && !(op == ArithOp::BitAnd && mask == 0);
                        let expected = if message == UNAFFECTED { compare(&x, &value) } else { (message == ALWAYS) != is_reversed };
                        assert_eq!(is_so, expected, "{x} {op:?} {mask} {cmp:?} {value}");
                    }
                    assert_eq!(lint == Lint::IneffectiveBitMask, message == UNAFFECTED);
                }
            }
        }
        assert!(found > 500, "{found}");
    }

    /// Against every number: what is impossible holds for none, and what has no effect changes nothing.
    #[test]
    fn a_pair_is_judged_as_it_works() {
        let orders = [(true, true), (true, false), (false, true), (false, false)].map(|(is_less, strict)| Order { is_less, strict });
        let holds = |of: Order, x: i32, n: i32| {
            let order = if of.is_less { x.cmp(&n) } else { n.cmp(&x) };
            order.is_lt() || (!of.strict && order.is_eq())
        };
        for (one, other) in orders.into_iter().flat_map(|one| orders.map(|other| (one, other))) {
            for (a, b) in (1..4).flat_map(|a| (1..4).map(move |b| (a, b))) {
                // With something between any two of them.
                let (a, b) = (a * 2, b * 2);
                let both = |x| holds(one, x, a) && holds(other, x, b);
                let all = |is_so: &dyn Fn(i32) -> bool| (0..9).all(is_so);
                match paired(one, other, a.cmp(&b)) {
                    Some((Lint::ImpossibleComparisons, _)) => assert!(all(&|x| !both(x)), "{one:?} {a} {other:?} {b}"),
                    Some((_, LEFT)) => assert!(all(&|x| both(x) == holds(other, x, b)), "{one:?} {a} {other:?} {b}"),
                    Some(_) => assert!(all(&|x| both(x) == holds(one, x, a)), "{one:?} {a} {other:?} {b}"),
                    None if one.is_less == other.is_less => assert!(a == b && !one.strict && !other.strict),
                    None => assert!(a == b || (0..9).any(both), "{one:?} {a} {other:?} {b}"),
                }
            }
        }
    }

    #[test]
    fn the_order_of_a_signed_type_says_nothing() {
        let less = Compared::of(CmpOp::Ord { ordering: Direction::Less, strict: true });
        assert_eq!(judge(ArithOp::BitAnd, less, 1, 2, false), None);
        assert_eq!(judge(ArithOp::BitAnd, less, 1, 2, true), Some((Lint::BadBitMask, ALWAYS)));
        assert_eq!(judge(ArithOp::BitAnd, less.swapped(), 1, 2, true), Some((Lint::BadBitMask, ALWAYS)));
        assert_eq!(judge(ArithOp::BitAnd, less.swapped(), 2, 1, true), None);
    }
}
