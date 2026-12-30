//! Whether two expressions of a body are the same to clippy: `SpanlessEq` of its `clippy_utils/src/hir_utils.rs` (1.100.0), for two that
//! have no side effects ([`has_side_effects`]).
//!
//! That leaves out no index, where anything may be: of two that both have a block, a `match` or a `let` there, this has no answer.

use super::bounds::{node_of, variable};
use super::constants::is_same;
use super::consts::{self, Consts, No};
use super::made::Of;
use super::spans::{Expansion, tokens};
use ra_ap_hir_def::expr_store::path::{GenericArg, GenericArgs, Path};
use ra_ap_hir_def::hir::type_ref::{TypeRef, TypeRefId};
use ra_ap_hir_def::hir::{ArithOp, Array, BinaryOp, CmpOp, Expr, ExprId, Ordering, RecordSpread};
use ra_ap_hir_def::resolver::{HasResolver, ValueNs};
use ra_ap_hir_expand::{MacroCallId, MacroCallKind};
use ra_ap_hir_ty::next_solver::TyKind;
use std::cell::Cell;
use std::mem::discriminant;

/// None may be an answer: see the head of this file.
type Answer = Result<bool, No>;

/// The macro whose definition has something, or none for a file: rustc's `SyntaxContext`.
type Context = Option<MacroCallId>;

/// rustc's `Expr::can_have_side_effects`. An index is taken to have none, whatever is in it.
pub(super) fn has_side_effects(of: &Of<'_>, expr: ExprId) -> bool {
    let any = |exprs: &[ExprId]| exprs.iter().any(|e| has_side_effects(of, *e));
    match &of.body[expr] {
        Expr::Path(_) | Expr::Literal(_) | Expr::OffsetOf(_) => false,
        Expr::UnaryOp { expr, .. }
        | Expr::Field { expr, .. }
        | Expr::Index { base: expr, .. }
        | Expr::Ref { expr, .. }
        | Expr::Cast { expr, .. }
        | Expr::Array(Array::Repeat { initializer: expr, .. }) => has_side_effects(of, *expr),
        Expr::BinaryOp { op: Some(BinaryOp::Assignment { .. }) | None, .. } => true,
        Expr::BinaryOp { lhs, rhs, .. } => any(&[*lhs, *rhs]),
        Expr::Tuple { exprs } | Expr::Array(Array::ElementList { elements: exprs }) => any(exprs),
        Expr::RecordLit { fields, spread, .. } => {
            fields.iter().any(|field| has_side_effects(of, field.expr))
                || matches!(spread, RecordSpread::Expr(rest) if has_side_effects(of, *rest))
        }
        Expr::Call { callee, args } => !makes_a_value(of, *callee) || any(args),
        _ => true,
    }
}

/// Whether `callee` is a tuple struct's own name, or a variant's.
fn makes_a_value(of: &Of<'_>, callee: ExprId) -> bool {
    let Expr::Path(path) = &of.body[callee] else { return false };
    let mut resolver = of.def.resolver(of.db);
    let _ = resolver.update_to_inner_scope(of.db, of.def, callee);
    let named = resolver.resolve_path_in_value_ns_fully(of.db, path, of.body.expr_path_hygiene(callee));
    matches!(named, Some(ValueNs::StructId(_) | ValueNs::EnumVariantId(_)))
}

/// Clippy's `HirEqInterExpr`: for one comparison, as it keeps where the last two expressions were from.
pub(super) struct Same<'a, 'b> {
    of: &'b Of<'a>,
    /// Where the two are looked at from.
    from: Context,
    /// None before the types are known: then two that only a value may make the same have no answer.
    consts: Option<&'b Consts<'a>>,
    /// The contexts of the last two that were compared.
    last: Cell<(Context, Context)>,
}

impl<'a, 'b> Same<'a, 'b> {
    pub(super) fn new(of: &'b Of<'a>, from: Context, consts: Option<&'b Consts<'a>>) -> Same<'a, 'b> {
        Same { of, from, consts, last: Cell::new((from, from)) }
    }

    /// Whether clippy takes the two for the same.
    pub(super) fn exprs(self, left: ExprId, right: ExprId) -> Answer {
        self.are_same(left, right)
    }

    fn are_same(&self, left: ExprId, right: ExprId) -> Answer {
        let by_value = match self.contexts(left, right) {
            Some(false) => return Ok(false),
            None => self.have_one_value(left, right),
            Some(true) => Ok(false),
        };
        if by_value == Ok(true) {
            return Ok(true);
        }
        let as_written = self.as_written(left, right);
        if as_written == Ok(false) { by_value } else { as_written }
    }

    /// [`Same::are_same`] by what they are made of.
    fn as_written(&self, left: ExprId, right: ExprId) -> Answer {
        let body = self.of.body;
        match (&body[left], &body[right]) {
            (Expr::Missing, _) | (_, Expr::Missing) => Err(No::Answer),
            (Expr::Path(l), Expr::Path(r)) => {
                let variable = |e| variable(self.of, body, e);
                match (variable(left), variable(right)) {
                    (None, None) => self.paths(l, r),
                    (l, r) => Ok(l == r),
                }
            }
            (Expr::Literal(l), Expr::Literal(r)) => Ok(l == r),
            (Expr::Ref { expr: l, rawness: lraw, mutability: lmut }, Expr::Ref { expr: r, rawness: rraw, mutability: rmut })
                if lraw == rraw && lmut == rmut =>
            {
                self.are_same(*l, *r)
            }
            (Expr::UnaryOp { expr: l, op: lop }, Expr::UnaryOp { expr: r, op: rop }) if lop == rop => self.are_same(*l, *r),
            (Expr::Field { expr: l, name: lname }, Expr::Field { expr: r, name: rname }) if lname == rname => self.are_same(*l, *r),
            (Expr::Index { base: l, index: li }, Expr::Index { base: r, index: ri }) => {
                and(self.are_same(*l, *r), || self.are_same(*li, *ri))
            }
            (Expr::Cast { expr: l, type_ref: lty }, Expr::Cast { expr: r, type_ref: rty }) => {
                and(self.are_same(*l, *r), || self.types(*lty, *rty))
            }
            (Expr::BinaryOp { lhs: ll, rhs: lr, op: Some(lop) }, Expr::BinaryOp { lhs: rl, rhs: rr, op: Some(rop) }) => {
                let both = |l, r| and(self.are_same(l, *rl), || self.are_same(r, *rr));
                let as_written = if lop == rop { both(*ll, *lr) } else { Ok(false) };
                if as_written == Ok(true) || swapped(*lop) != Some(*rop) {
                    return as_written;
                }
                let turned = and(self.may_turn(*lop, *ll), || both(*lr, *ll));
                if turned == Ok(false) { as_written } else { turned }
            }
            (Expr::Tuple { exprs: l }, Expr::Tuple { exprs: r })
            | (Expr::Array(Array::ElementList { elements: l }), Expr::Array(Array::ElementList { elements: r })) => self.all(l, r),
            (Expr::Array(Array::Repeat { initializer: l, repeat: ln }), Expr::Array(Array::Repeat { initializer: r, repeat: rn })) => {
                and(self.are_same(*l, *r), || self.lengths(*ln, *rn))
            }
            (Expr::Call { callee: l, args: largs }, Expr::Call { callee: r, args: rargs }) => {
                and(self.are_same(*l, *r), || self.all(largs, rargs))
            }
            (
                Expr::MethodCall { receiver: l, method_name: lname, args: largs, generic_args: lgeneric },
                Expr::MethodCall { receiver: r, method_name: rname, args: rargs, generic_args: rgeneric },
            ) if lname == rname => {
                let args = self.generic_args(lgeneric.as_deref(), rgeneric.as_deref());
                and(and(args, || self.are_same(*l, *r)), || self.all(largs, rargs))
            }
            (Expr::RecordLit { path: l, fields: lf, spread: ls }, Expr::RecordLit { path: r, fields: rf, spread: rs }) => {
                let rest = || match (ls, rs) {
                    (RecordSpread::Expr(l), RecordSpread::Expr(r)) => self.are_same(*l, *r),
                    (l, r) => Ok(discriminant(l) == discriminant(r)),
                };
                let fields = || {
                    if lf.len() == rf.len() && lf.iter().zip(rf).all(|(l, r)| l.name == r.name) {
                        all(lf.iter().zip(rf).map(|(l, r)| self.are_same(l.expr, r.expr)))
                    } else {
                        Ok(false)
                    }
                };
                and(and(self.paths(l, r), rest), fields)
            }
            (
                Expr::If { condition: lc, then_branch: lt, else_branch: le },
                Expr::If { condition: rc, then_branch: rt, else_branch: re },
            ) => {
                let other = || match (le, re) {
                    (Some(l), Some(r)) => self.are_same(*l, *r),
                    (l, r) => Ok(l == r),
                };
                and(and(self.are_same(*lc, *rc), || self.are_same(*lt, *rt)), other)
            }
            (Expr::Const(l), Expr::Const(r)) => self.are_same(*l, *r),
            // Clippy takes no two of these for the same.
            (Expr::Closure { .. } | Expr::InlineAsm(_), _) => Ok(false),
            (l, r) if discriminant(l) != discriminant(r) => Ok(false),
            // The same kind, but they differ by what the arms above ask first.
            (Expr::Ref { .. } | Expr::UnaryOp { .. } | Expr::Field { .. } | Expr::MethodCall { .. } | Expr::Array(_), _) => Ok(false),
            _ => Err(No::Answer),
        }
    }

    fn all(&self, left: &[ExprId], right: &[ExprId]) -> Answer {
        if left.len() == right.len() { all(left.iter().zip(right).map(|(l, r)| self.are_same(*l, *r))) } else { Ok(false) }
    }

    /// Whether both have a value that is all from themselves, and it is one.
    fn have_one_value(&self, left: ExprId, right: ExprId) -> Answer {
        let body = self.of.body;
        if !consts::may_be_local(body, left) || !consts::may_be_local(body, right) {
            return Ok(false);
        }
        if let (Some(l), Some(r)) = (consts::literal(body, left), consts::literal(body, right))
            && l != r
        {
            return Ok(false);
        }
        // The same literal is the same without its value, whatever its type is.
        if let (Expr::Literal(l), Expr::Literal(r)) = (&body[left], &body[right])
            && l == r
        {
            return Ok(true);
        }
        let consts = self.consts.ok_or(No::Answer)?;
        if !is_same(consts.infer.expr_ty(left), consts.infer.expr_ty(right)) {
            return Ok(false);
        }
        consts.are_one(left, right, self.from.map(|call| (self.of.spans, call)))
    }

    /// Whether the operands of `op`, of which the first is `left`, may change places: of an operator on numbers, or of any comparison.
    fn may_turn(&self, op: BinaryOp, left: ExprId) -> Answer {
        if matches!(op, BinaryOp::CmpOp(_)) {
            return Ok(true);
        }
        let consts = self.consts.ok_or(No::Answer)?;
        let ty = consts.infer.type_of_expr_with_adjust(left).unwrap_or_else(|| consts.infer.expr_ty(left)).strip_references();
        match ty.inner().internee {
            TyKind::Bool | TyKind::Char | TyKind::Int(_) | TyKind::Uint(_) | TyKind::Float(_) => Ok(true),
            _ if super::bodies::is_unknown(ty) => Err(No::Answer),
            _ => Ok(false),
        }
    }

    /// `eq_const_arg`: the length of an array, or an argument of a type.
    fn lengths(&self, left: ExprId, right: ExprId) -> Answer {
        let body = self.of.body;
        match (&body[left], &body[right]) {
            (Expr::Path(_), Expr::Path(_)) | (Expr::Underscore, Expr::Underscore) => {
                if self.contexts(left, right) == Some(false) {
                    return Ok(false);
                }
                let (Expr::Path(l), Expr::Path(r)) = (&body[left], &body[right]) else { return Ok(true) };
                self.paths(l, r)
            }
            // Of `2` and `1 + 1` clippy knows that they are one, but the types of this body don't say what they are.
            _ => Same::new(self.of, self.from, None).exprs(left, right),
        }
    }

    /// `eq_qpath`, for what isn't a variable. Two with the same names in one place are of the same item.
    fn paths(&self, left: &Path, right: &Path) -> Answer {
        if let (Path::LangItem(..), _) | (_, Path::LangItem(..)) = (left, right) {
            return Ok(left == right);
        }
        if left.kind() != right.kind() || left.segments().len() != right.segments().len() {
            return Ok(false);
        }
        let anchors = match (left.type_anchor(), right.type_anchor()) {
            (Some(l), Some(r)) => self.types(l, r),
            (l, r) => Ok(l.is_none() && r.is_none()),
        };
        let (left, right) = (left.segments(), right.segments());
        and(anchors, || {
            all(left
                .iter()
                .zip(right.iter())
                .map(|(l, r)| if l.name == r.name { self.generic_args(l.args_and_bindings, r.args_and_bindings) } else { Ok(false) }))
        })
    }

    fn generic_args(&self, left: Option<&GenericArgs>, right: Option<&GenericArgs>) -> Answer {
        let (left, right) = match (left, right) {
            (Some(l), Some(r)) => (l, r),
            (None, None) => return Ok(true),
            (Some(one), None) | (None, Some(one)) => return Ok(one.args.is_empty() && one.bindings.is_empty()),
        };
        let is_alike = left.parenthesized == right.parenthesized
            && left.has_self_type == right.has_self_type
            && left.args.len() == right.args.len()
            && left.bindings.len() == right.bindings.len();
        if !is_alike {
            return Ok(false);
        }
        let args = left.args.iter().zip(&right.args).map(|args| match args {
            (GenericArg::Type(l), GenericArg::Type(r)) => self.types(*l, *r),
            (GenericArg::Const(l), GenericArg::Const(r)) => self.lengths(l.expr, r.expr),
            (GenericArg::Lifetime(l), GenericArg::Lifetime(r)) => Ok(self.of.body[*l] == self.of.body[*r]),
            _ => Ok(false),
        });
        let bindings = left.bindings.iter().zip(&right.bindings).map(|(l, r)| match (l.type_ref, r.type_ref) {
            (Some(lty), Some(rty)) if l.name == r.name => self.types(lty, rty),
            _ => Ok(false),
        });
        all(args.chain(bindings))
    }

    /// `eq_ty`: a type of another kind than these is no other's.
    fn types(&self, left: TypeRefId, right: TypeRefId) -> Answer {
        match (&self.of.body[left], &self.of.body[right]) {
            (TypeRef::Error, _) | (_, TypeRef::Error) => Err(No::Answer),
            (TypeRef::Path(l), TypeRef::Path(r)) => self.paths(l, r),
            (TypeRef::Slice(l), TypeRef::Slice(r)) => self.types(*l, *r),
            (TypeRef::RawPtr(l, lmut), TypeRef::RawPtr(r, rmut)) if lmut == rmut => self.types(*l, *r),
            (TypeRef::Reference(l), TypeRef::Reference(r)) if l.mutability == r.mutability => self.types(l.ty, r.ty),
            (TypeRef::Array(l), TypeRef::Array(r)) => and(self.types(l.ty, r.ty), || self.lengths(l.len.expr, r.len.expr)),
            (TypeRef::Tuple(l), TypeRef::Tuple(r)) if l.len() == r.len() => all(l.iter().zip(r).map(|(l, r)| self.types(*l, *r))),
            (TypeRef::Placeholder, TypeRef::Placeholder) => Ok(true),
            _ => Ok(false),
        }
    }

    fn context(&self, expr: ExprId) -> Context {
        let node = node_of(self.of, expr)?;
        let within = Expansion { db: self.of.db, spans: self.of.spans, call: node.file_id.macro_file()? };
        // An `$x:ident` is a path where the definition has it.
        let mut all = tokens(&node.value);
        let is_a_name = all.next().is_some_and(|first| within.is_a_name(&first)) && all.next().is_none();
        if is_a_name { Some(within.call) } else { within.context(&node.value) }
    }

    /// `check_ctxt`: whether what made the two is the same. None when both are where they are looked at from.
    fn contexts(&self, left: ExprId, right: ExprId) -> Option<bool> {
        let (mut left, mut right) = (self.context(left), self.context(right));
        let last = self.last.replace((left, right));
        let from = self.from;
        if left == from && right == from {
            return None;
        }
        let db = self.of.db;
        loop {
            if (left, right) == last {
                return Some(true);
            }
            // One is in fewer calls than the other.
            let is_apart = left == last.0 || right == last.1 || left == from || right == from;
            let (Some(l), Some(r)) = (left, right) else { return Some(false) };
            if is_apart || l.loc(db).def != r.loc(db).def {
                return Some(false);
            }
            let outer = |call: MacroCallId| call.loc(db).ctxt.outer_expn(db).map(MacroCallId::from);
            (left, right) = (outer(l), outer(r));
            if left == from && right == from {
                let is_a_call = matches!(l.loc(db).kind, MacroCallKind::FnLike { .. });
                return Some(!is_a_call || self.are_called_alike(l, r));
            }
        }
    }

    /// Whether the calls `left` and `right` are of the same tokens.
    fn are_called_alike(&self, left: MacroCallId, right: MacroCallId) -> bool {
        let text = |call: MacroCallId| tokens(&call.loc(self.of.db).to_node(self.of.db).value).map(|token| token.text().to_owned());
        text(left).eq(text(right))
    }
}

/// The operator that says the same of its operands when they change places, for one that has some.
fn swapped(op: BinaryOp) -> Option<BinaryOp> {
    match op {
        BinaryOp::CmpOp(CmpOp::Ord { ordering, strict }) => {
            let ordering = if ordering == Ordering::Less { Ordering::Greater } else { Ordering::Less };
            Some(BinaryOp::CmpOp(CmpOp::Ord { ordering, strict }))
        }
        BinaryOp::ArithOp(ArithOp::Shl | ArithOp::Shr | ArithOp::Rem | ArithOp::Sub | ArithOp::Div) | BinaryOp::Assignment { .. } => None,
        op => Some(op),
    }
}

/// Whether both are so: what isn't needs no answer of the other.
fn and(one: Answer, other: impl FnOnce() -> Answer) -> Answer {
    match one {
        Ok(true) => other(),
        Ok(false) => Ok(false),
        Err(no) => other().and_then(|is_so| if is_so { Err(no) } else { Ok(false) }),
    }
}

fn all(answers: impl Iterator<Item = Answer>) -> Answer {
    let mut out = Ok(true);
    for answer in answers {
        out = and(out, || answer);
        if out == Ok(false) {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_not_so_needs_no_other_answer() {
        let (yes, no, none) = (Ok(true), Ok(false), Err(No::Answer));
        for (one, other, both) in
            [(yes, yes, yes), (yes, no, no), (no, yes, no), (no, none, no), (none, no, no), (none, yes, none), (yes, none, none)]
        {
            assert_eq!(and(one, || other), both, "{one:?} {other:?}");
            assert_eq!(all([one, other].into_iter()), both, "{one:?} {other:?}");
        }
        assert_eq!(all(std::iter::empty()), yes);
    }

    #[test]
    fn a_comparison_turns_and_a_difference_does_not() {
        let ord = |ordering, strict| BinaryOp::CmpOp(CmpOp::Ord { ordering, strict });
        assert_eq!(swapped(ord(Ordering::Less, true)), Some(ord(Ordering::Greater, true)));
        assert_eq!(swapped(ord(Ordering::Greater, false)), Some(ord(Ordering::Less, false)));
        assert_eq!(swapped(BinaryOp::ArithOp(ArithOp::Add)), Some(BinaryOp::ArithOp(ArithOp::Add)));
        assert_eq!(swapped(BinaryOp::ArithOp(ArithOp::Sub)), None);
    }
}
