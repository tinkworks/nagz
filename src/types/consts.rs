//! The value of a constant expression as clippy computes it: a port of `ConstEvalCtxt` in its `clippy_utils/src/consts.rs`
//! (1.100.0), which folds a few kinds of expression and asks the compiler for the named constants. What clippy doesn't fold
//! has no value here either (a cast, a call, an element of an array but a float), however constant it is.

use super::spans::{Expansion, Spans};
use ra_ap_hir_def::expr_store::path::Path as HirPath;
use ra_ap_hir_def::expr_store::{ExpressionStore, ExpressionStoreSourceMap};
use ra_ap_hir_def::hir::type_ref::TypeRef;
use ra_ap_hir_def::hir::{ArithOp, Array, BinaryOp, CmpOp, Expr, ExprId, Literal, LogicOp, Ordering, UnaryOp};
use ra_ap_hir_def::resolver::{HasResolver, TypeNs, ValueNs};
use ra_ap_hir_def::{AdtId, ConstId, ExpressionStoreOwnerId, HasModule, ItemContainerId, Lookup, VariantId};
use ra_ap_hir_expand::MacroCallId;
use ra_ap_hir_ty::consteval::try_const_usize;
use ra_ap_hir_ty::db::{GeneralConstId, HirDatabase};
use ra_ap_hir_ty::method_resolution::{CandidateId, lookup_impl_const};
use ra_ap_hir_ty::next_solver::infer::DbInternerInferExt;
use ra_ap_hir_ty::next_solver::{Const, ConstKind, DbInterner, GenericArgs, Ty, TyKind, TypingMode};
use ra_ap_hir_ty::{InferenceResult, MemoryMap, ParamEnvAndCrate};
use ra_ap_ide_db::RootDatabase;
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxKind, ast};
use std::cell::Cell;

/// An integer, by the kind of its type: clippy's patterns tell an unsigned 1 from a signed one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Int {
    Signed(i128),
    Unsigned(u128),
}

/// See [`Consts::local`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Local {
    pub(super) bits: u128,
    pub(super) refs: usize,
}

/// Why there is no value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum No {
    /// It is no constant for clippy.
    Constant,
    /// It may be one, and rust-analyzer can't say which.
    Answer,
}

/// Clippy's `Constant`.
#[derive(Clone, Debug)]
pub(super) enum Value<'db> {
    /// The bits of the type's width; the others are 0.
    Int(u128),
    Bool(bool),
    Ref(Box<Value<'db>>),
    /// The bytes of a struct.
    Struct(Box<[u8]>, Ty<'db>),
    /// An `f32` or an `f64`, which an `if` may compare; clippy folds no other float.
    F32(f32),
    F64(f64),
    /// That of a literal: clippy has no value for a named one.
    Char(char),
    Str(Box<str>),
    /// The elements of an array that is written out, or of a named one of floats.
    List(Vec<Value<'db>>),
    Repeat(Box<Value<'db>>, u128),
    Tuple(Vec<Value<'db>>),
}

type Result<T> = std::result::Result<T, No>;

impl Value<'_> {
    /// Clippy's `==`: two structs are never one.
    fn is_one(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::Int(l), Value::Int(r)) => l == r,
            (Value::Bool(l), Value::Bool(r)) => l == r,
            (Value::Char(l), Value::Char(r)) => l == r,
            (Value::Str(l), Value::Str(r)) => l == r,
            (Value::Ref(l), Value::Ref(r)) => l.is_one(r),
            (Value::List(l), Value::List(r)) | (Value::Tuple(l), Value::Tuple(r)) => {
                l.len() == r.len() && l.iter().zip(r).all(|(l, r)| l.is_one(r))
            }
            (Value::Repeat(l, many), Value::Repeat(r, times)) => many == times && l.is_one(r),
            (l, r) => is_same_float(l, r),
        }
    }

    /// Whether this is an `f32` or an `f64` that is `0.0`, and not `-0.0`.
    pub(super) fn is_zero_float(&self) -> bool {
        matches!(self, Value::F32(f) if f.to_bits() == 0) || matches!(self, Value::F64(f) if f.to_bits() == 0)
    }
}

/// What a body's constants are read with.
pub(crate) struct Consts<'db> {
    pub(crate) db: &'db RootDatabase,
    pub(crate) def: ExpressionStoreOwnerId,
    pub(crate) body: &'db ExpressionStore,
    pub(crate) map: &'db ExpressionStoreSourceMap,
    pub(crate) infer: &'db InferenceResult<'db>,
    /// Whether what was read since [`Consts::local`] began is all from the expression itself: clippy's `ConstantSource`.
    is_local: Cell<bool>,
    /// The macro whose definition has what is asked for its local value, or none for a file.
    within: Cell<Option<(&'db Spans, MacroCallId)>>,
}

/// Clippy's `eval_int` for what needs no type: an integer literal, and one with a `-` before it.
pub(crate) fn literal(body: &ExpressionStore, expr: ExprId) -> Option<Int> {
    let digits = |expr: ExprId| match body[expr] {
        Expr::Literal(Literal::Int(n, _)) => Some(n.cast_unsigned()),
        Expr::Literal(Literal::Uint(n, _)) => Some(n),
        _ => None,
    };
    match body[expr] {
        Expr::UnaryOp { expr, op: UnaryOp::Neg } => digits(expr).map(|n| Int::Signed(n.cast_signed().wrapping_neg())),
        _ => digits(expr).map(Int::Unsigned),
    }
}

/// Whether `expr` is of a kind that clippy folds, so that its value needs types.
pub(crate) fn may_fold(body: &ExpressionStore, expr: ExprId) -> bool {
    match &body[expr] {
        Expr::Missing | Expr::Path(_) | Expr::If { .. } | Expr::Const(_) | Expr::Field { .. } | Expr::Literal(_) => true,
        Expr::UnaryOp { expr, .. } | Expr::Ref { expr, .. } => may_fold(body, *expr),
        Expr::BinaryOp { lhs, rhs, op: Some(op) } => {
            !matches!(op, BinaryOp::Assignment { .. }) && may_fold(body, *lhs) && may_fold(body, *rhs)
        }
        Expr::Block { statements, tail: Some(tail), .. } => statements.is_empty() && may_fold(body, *tail),
        Expr::Call { args, .. } => args.is_empty(),
        _ => false,
    }
}

/// [`may_fold`] for a value that is compared with another, which may be a tuple or an array too.
pub(super) fn may_compare(body: &ExpressionStore, expr: ExprId) -> bool {
    match &body[expr] {
        Expr::Tuple { exprs } | Expr::Array(Array::ElementList { elements: exprs }) => exprs.iter().all(|e| may_compare(body, *e)),
        Expr::Array(Array::Repeat { initializer: expr, .. }) | Expr::Ref { expr, .. } | Expr::UnaryOp { expr, .. } => {
            may_compare(body, *expr)
        }
        Expr::Index { base, .. } => may_compare(body, *base),
        Expr::Block { statements, tail: Some(tail), .. } => statements.is_empty() && may_compare(body, *tail),
        Expr::BinaryOp { lhs, rhs, op: Some(op) } => {
            !matches!(op, BinaryOp::Assignment { .. }) && may_compare(body, *lhs) && may_compare(body, *rhs)
        }
        _ => may_fold(body, expr),
    }
}

/// Whether [`Consts::local`] may have a value for `expr`: [`may_fold`], with no name but those that may be of an integer type's own.
pub(super) fn may_be_local(body: &ExpressionStore, expr: ExprId) -> bool {
    let all = |of: &[ExprId]| of.iter().all(|e| may_be_local(body, *e));
    match &body[expr] {
        Expr::Path(path) => {
            let segments = path.segments();
            let name = segments.last().map_or("", |s| s.name.as_str());
            // `u8::MAX`, or a `MAX` that a `use` has from the module `std::u8`.
            !name.contains(char::is_lowercase) && (segments.len() > 1 || path.type_anchor().is_some() || matches!(name, "MIN" | "MAX"))
        }
        Expr::If { condition, then_branch, else_branch } => {
            // Only the branch that is taken counts.
            may_be_local(body, *condition) && (may_be_local(body, *then_branch) || else_branch.is_some_and(|e| may_be_local(body, e)))
        }
        Expr::Const(of) | Expr::UnaryOp { expr: of, .. } | Expr::Ref { expr: of, .. } => may_be_local(body, *of),
        Expr::Literal(_) => true,
        Expr::BinaryOp { lhs, rhs, op: Some(op) } => match op {
            BinaryOp::Assignment { .. } => false,
            // Its right side may count for nothing.
            BinaryOp::LogicOp(_) => may_be_local(body, *lhs),
            _ => all(&[*lhs, *rhs]),
        },
        Expr::Block { statements, tail: Some(tail), .. } => statements.is_empty() && may_be_local(body, *tail),
        Expr::Call { callee, args } => {
            args.is_empty()
                && matches!(&body[*callee], Expr::Path(p) if p.segments().last().is_some_and(|s| s.name.as_str() == "max_value"))
        }
        _ => false,
    }
}

impl<'db> Consts<'db> {
    pub(super) fn new(
        db: &'db RootDatabase,
        def: ExpressionStoreOwnerId,
        (body, map): (&'db ExpressionStore, &'db ExpressionStoreSourceMap),
        infer: &'db InferenceResult<'db>,
    ) -> Consts<'db> {
        Consts { db, def, body, map, infer, is_local: Cell::new(false), within: Cell::new(None) }
    }

    /// Clippy's `eval_local`, for an expression that is written in a file: the bits of an integer, behind `refs` references. A value
    /// that needs another item, or a macro, is none: it may change without the expression.
    pub(super) fn local(&self, expr: ExprId) -> Result<Local> {
        self.is_local.set(true);
        let value = self.expr(expr);
        if !self.is_local.replace(false) {
            return Err(No::Constant);
        }
        let (mut value, mut refs) = (value?, 0);
        while let Value::Ref(of) = value {
            (value, refs) = (*of, refs + 1);
        }
        match value {
            Value::Int(bits) => Ok(Local { bits, refs }),
            _ => Err(No::Constant),
        }
    }

    /// The local value of `expr`, one from a file or from the definition of the macro `within`: clippy's `eval_local` with that context.
    pub(super) fn locally(&self, expr: ExprId, within: Option<(&'db Spans, MacroCallId)>) -> Result<Value<'db>> {
        self.within.set(within);
        self.is_local.set(true);
        let value = self.expr(expr);
        self.within.set(None);
        if self.is_local.replace(false) { value } else { Err(No::Constant) }
    }

    /// Whether `left` and `right`, both from one file or both from the definition of the macro `within`, have local values that are one: an
    /// equality of clippy's `Constant`s.
    pub(super) fn are_one(&self, left: ExprId, right: ExprId, within: Option<(&'db Spans, MacroCallId)>) -> Result<bool> {
        match (self.locally(left, within), self.locally(right, within)) {
            (Ok(left), Ok(right)) => Ok(left.is_one(&right)),
            (Err(No::Constant), _) | (_, Err(No::Constant)) => Ok(false),
            _ => Err(No::Answer),
        }
    }

    /// Whether clippy has a value for `expr`.
    pub(super) fn has_value(&self, expr: ExprId) -> Result<bool> {
        match self.expr(expr) {
            Ok(_) => Ok(true),
            Err(No::Constant) => Ok(false),
            Err(No::Answer) => Err(No::Answer),
        }
    }

    /// Whether the value of `expr` is an `f32` or an `f64` that is a NaN.
    pub(super) fn is_nan(&self, expr: ExprId) -> Result<bool> {
        Ok(match self.expr(expr)? {
            Value::F32(f) => f.is_nan(),
            Value::F64(f) => f.is_nan(),
            _ => false,
        })
    }

    /// The number that `bits` are in the type `ty`, if it is an integer's.
    pub(super) fn number(&self, bits: u128, ty: Ty<'_>) -> Result<Int> {
        let int = self.width(ty).ok_or_else(|| unless_known(ty))?;
        Ok(if int.signed { Int::Signed(int.extended(bits)) } else { Int::Unsigned(bits) })
    }

    /// Whether `bits` are all that an integer of the type `ty` has.
    pub(super) fn is_all_ones(&self, bits: u128, ty: Ty<'_>) -> Result<bool> {
        self.width(ty).map(|int| int.clipped(u128::MAX) == bits).ok_or_else(|| unless_known(ty))
    }

    /// Clippy's `check_ctxt` and what `block` asks of the text: whether `expr` itself is from where the whole is.
    fn is_written(&self, expr: ExprId) -> bool {
        if let Some((spans, of)) = self.within.get() {
            let Ok(source) = self.map.expr_syntax(expr) else { return false };
            let node = source.value.syntax_node_ptr().to_node(&source.file_id.parse_or_expand(self.db));
            let call = source.file_id.macro_file();
            return call.is_some_and(|call| Expansion { db: self.db, spans, call }.context(&node) == Some(of));
        }
        let Some((node, ..)) = super::bodies::written_at(self.db, self.map, expr) else { return false };
        let Some(block) = ast::BlockExpr::cast(node.value) else { return true };
        // Nothing before the value but the brace: a statement under a `cfg` or a macro that makes none is something.
        let Some(tail) = block.stmt_list().and_then(|list| list.tail_expr()) else { return !matches!(self.body[expr], Expr::Block { .. }) };
        let is_const = block.const_token().is_some();
        let tokens = block.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token);
        let before = tokens.take_while(|t| t.text_range().start() < tail.syntax().text_range().start());
        let before = before.filter(|t| !t.kind().is_trivia() && t.kind() != SyntaxKind::SEMICOLON);
        before.map(|t| t.kind()).filter(|k| !(is_const && *k == SyntaxKind::CONST_KW)).eq([SyntaxKind::L_CURLY])
    }

    /// Clippy's `eval_int`.
    pub(crate) fn int(&self, expr: ExprId) -> Result<Int> {
        if let Some(literal) = literal(self.body, expr) {
            return Ok(literal);
        }
        // What is no constant is none whatever its type is.
        let value = self.expr(expr)?;
        let ty = self.infer.expr_ty(expr);
        let Some(int) = self.width(ty) else { return Err(unless_known(ty)) };
        match value {
            Value::Int(n) if int.signed => Ok(Int::Signed(int.extended(n))),
            Value::Int(n) => Ok(Int::Unsigned(n)),
            _ => Err(No::Constant),
        }
    }

    /// The bits of `expr`, if its value is an integer.
    pub(super) fn bits(&self, expr: ExprId) -> Result<u128> {
        match self.expr(expr)? {
            Value::Int(bits) => Ok(bits),
            _ => Err(No::Constant),
        }
    }

    /// Which end of its type the value of `expr` is, for an integer and a `bool`: `Less` for the least, `Greater` for the greatest.
    pub(super) fn extreme(&self, expr: ExprId) -> Result<Option<std::cmp::Ordering>> {
        use std::cmp::Ordering as O;
        let value = self.expr(expr)?;
        let ty = self.infer.expr_ty(expr);
        match (value, self.width(ty)) {
            (Value::Bool(b), _) if matches!(ty.inner().internee, TyKind::Bool) => Ok(Some(if b { O::Greater } else { O::Less })),
            (Value::Int(bits), Some(int)) => {
                let (least, greatest) = int.ends();
                Ok(if bits == least { Some(O::Less) } else { (bits == greatest).then_some(O::Greater) })
            }
            _ if super::bodies::is_unknown(ty) => Err(No::Answer),
            _ => Ok(None),
        }
    }

    /// Clippy's `Constant::partial_cmp` for the values of two expressions, by the type of the first. None when they have no order.
    pub(super) fn order(&self, one: ExprId, other: ExprId) -> Result<Option<std::cmp::Ordering>> {
        let (l, r) = match (self.expr(one), self.expr(other)) {
            (Ok(l), Ok(r)) => (l, r),
            (Err(No::Constant), _) | (_, Err(No::Constant)) => return Err(No::Constant),
            _ => return Err(No::Answer),
        };
        self.order_of(self.infer.expr_ty(one), &l, &r)
    }

    /// [`Consts::order`] of two values, by the type `ty` of what they are compared for.
    pub(super) fn order_of(&self, ty: Ty<'db>, one: &Value<'db>, other: &Value<'db>) -> Result<Option<std::cmp::Ordering>> {
        // The first pair that isn't equal decides, and then the lengths do.
        let first = |tys: &mut dyn Iterator<Item = Ty<'db>>, l: &[Value<'db>], r: &[Value<'db>]| {
            for ((l, r), ty) in l.iter().zip(r).zip(tys) {
                match self.order_of(ty, l, r)? {
                    Some(std::cmp::Ordering::Equal) => {}
                    decided => return Ok(decided),
                }
            }
            Ok(Some(l.len().cmp(&r.len())))
        };
        let kind = ty.inner().internee;
        Ok(match (one, other) {
            (Value::Str(l), Value::Str(r)) => Some(l.cmp(r)),
            (Value::Char(l), Value::Char(r)) => Some(l.cmp(r)),
            (Value::Bool(l), Value::Bool(r)) => Some(l.cmp(r)),
            (Value::F32(l), Value::F32(r)) => l.partial_cmp(r),
            (Value::F64(l), Value::F64(r)) => l.partial_cmp(r),
            (Value::Int(l), Value::Int(r)) => {
                let int = self.width(ty).ok_or_else(|| unless_known(ty))?;
                Some(if int.signed { int.extended(*l).cmp(&int.extended(*r)) } else { l.cmp(r) })
            }
            (Value::Tuple(l), Value::Tuple(r)) => match kind {
                TyKind::Tuple(of) if of.len() == l.len() && l.len() == r.len() => first(&mut of.iter(), l, r)?,
                _ => None,
            },
            (Value::List(l), Value::List(r)) => match kind {
                TyKind::Array(of, _) | TyKind::Slice(of) => first(&mut std::iter::repeat(of), l, r)?,
                _ => None,
            },
            (Value::Repeat(l, many), Value::Repeat(r, times)) => match kind {
                TyKind::Array(of, _) => self.order_of(of, l, r)?.map(|order| order.then(many.cmp(times))),
                _ => None,
            },
            (Value::Ref(l), Value::Ref(r)) => match kind {
                TyKind::Ref(_, of, _) => self.order_of(of, l, r)?,
                _ => None,
            },
            _ => None,
        })
    }

    fn width(&self, ty: Ty<'_>) -> Option<Width> {
        let pointer = || self.db.target_data_layout_or_default(self.def.krate(self.db)).pointer_size().bits();
        let (signed, bits) = match ty.inner().internee {
            TyKind::Int(int) => (true, int.bit_width().unwrap_or_else(pointer)),
            TyKind::Uint(int) => (false, int.bit_width().unwrap_or_else(pointer)),
            _ => return None,
        };
        Some(Width { signed, bits: u32::try_from(bits).ok()? })
    }

    fn expr(&self, expr: ExprId) -> Result<Value<'db>> {
        if self.is_local.get() && !self.is_written(expr) {
            self.is_local.set(false);
        }
        match &self.body[expr] {
            Expr::Missing => Err(No::Answer),
            Expr::Const(inner) => self.expr(*inner),
            Expr::Block { statements, tail: Some(tail), .. } if statements.is_empty() => self.expr(*tail),
            Expr::Literal(literal) => match literal {
                Literal::Int(n, _) => Ok(Value::Int(n.cast_unsigned())),
                Literal::Uint(n, _) => Ok(Value::Int(*n)),
                Literal::Bool(b) => Ok(Value::Bool(*b)),
                Literal::Char(c) => Ok(Value::Char(*c)),
                Literal::String(text) => Ok(Value::Str(text.as_str().into())),
                Literal::Float(f, _) => match self.infer.expr_ty(expr).inner().internee {
                    TyKind::Float(of) if of.bit_width() == 32 => f.to_string().parse().map(Value::F32).map_err(|_| No::Answer),
                    TyKind::Float(of) if of.bit_width() == 64 => f.to_string().parse().map(Value::F64).map_err(|_| No::Answer),
                    TyKind::Float(_) => Err(No::Constant),
                    _ => Err(No::Answer),
                },
                _ => Err(No::Constant),
            },
            Expr::Path(path) => self.path(expr, path),
            Expr::Ref { expr, .. } => Ok(Value::Ref(Box::new(self.expr(*expr)?))),
            Expr::Tuple { exprs } => self.all(exprs).map(Value::Tuple),
            Expr::Array(Array::ElementList { elements }) => self.all(elements).map(Value::List),
            Expr::Array(Array::Repeat { initializer, .. }) => {
                let ty = self.infer.expr_ty(expr);
                let TyKind::Array(_, times) = ty.inner().internee else { return Err(unless_known(ty)) };
                let times = length(self.db, times)?;
                Ok(Value::Repeat(Box::new(self.expr(*initializer)?), times))
            }
            Expr::Index { base, index } => self.element(*base, *index),
            Expr::UnaryOp { expr: of, op } => {
                let value = self.expr(*of)?;
                self.unary(*op, value, self.infer.expr_ty(expr))
            }
            Expr::If { condition, then_branch, else_branch } => match (self.expr(*condition)?, else_branch) {
                (Value::Bool(true), _) => self.expr(*then_branch),
                (Value::Bool(false), Some(other)) => self.expr(*other),
                _ => Err(No::Constant),
            },
            Expr::BinaryOp { lhs, rhs, op: Some(op) } => self.binary(*op, *lhs, *rhs),
            Expr::Call { callee, args } if args.is_empty() => self.max_value(expr, *callee),
            Expr::Field { expr: base, name } => {
                let ty = self.infer.expr_ty(*base);
                if self.infer.expr_adjustment(*base).and_then(<[_]>::last).is_some_and(|a| a.target.as_ref() != ty) {
                    return Err(No::Constant);
                }
                let Value::Struct(bytes, of) = self.expr(*base)? else { return Err(No::Constant) };
                let Some((AdtId::StructId(id), _)) = of.as_adt() else { return Err(No::Constant) };
                let field = VariantId::StructId(id).fields(self.db).field(name).ok_or(No::Answer)?;
                let at = usize::try_from(field.into_raw().into_u32()).map_err(|_| No::Answer)?;
                let layout = |ty: Ty<'db>| self.db.layout_of_ty(ty.store(), self.env().store()).map_err(|_| No::Answer);
                let ty = self.infer.expr_ty(expr);
                let start = layout(of)?.fields.offset(at).bytes_usize();
                let end = start.checked_add(layout(ty)?.size.bytes_usize()).ok_or(No::Answer)?;
                value(bytes.get(start..end).ok_or(No::Answer)?, ty)
            }
            _ => Err(No::Constant),
        }
    }

    fn all(&self, exprs: &[ExprId]) -> Result<Vec<Value<'db>>> {
        exprs.iter().map(|e| self.expr(*e)).collect()
    }

    /// Clippy's `index`: an element of an array that is written out, only if it is a float. All that are the same are any of them.
    fn element(&self, base: ExprId, index: ExprId) -> Result<Value<'db>> {
        let (list, index) = (self.expr(base), self.expr(index));
        let Value::List(list) = list? else { return Err(No::Constant) };
        let found = match index {
            Ok(Value::Int(at)) => usize::try_from(at).ok().and_then(|at| list.get(at)),
            Err(No::Answer) => return Err(No::Answer),
            _ => list.first().filter(|one| list.iter().all(|other| is_same_float(one, other))),
        };
        found.filter(|of| matches!(of, Value::F32(_) | Value::F64(_))).cloned().ok_or(No::Constant)
    }

    fn env(&self) -> ParamEnvAndCrate<'db> {
        let param_env = self.db.trait_environment(self.def.generic_def(self.db));
        ParamEnvAndCrate { param_env, krate: self.def.krate(self.db) }
    }

    /// The value of a named constant.
    fn path(&self, expr: ExprId, path: &HirPath) -> Result<Value<'db>> {
        let (id, args) = match self.infer.assoc_resolutions_for_expr(expr) {
            Some((CandidateId::ConstId(id), args)) => (id, args),
            Some(_) => return Err(No::Constant),
            None if self.infer.variant_resolution_for_expr(expr).is_some() => return Err(No::Constant),
            None => {
                let mut resolver = self.def.resolver(self.db);
                let _ = resolver.update_to_inner_scope(self.db, self.def, expr);
                match resolver.resolve_path_in_value_ns_fully(self.db, path, self.body.expr_path_hygiene(expr)) {
                    Some(ValueNs::ConstId(id)) => (id, GenericArgs::empty()),
                    Some(_) => return Err(No::Constant),
                    None => return Err(No::Answer),
                }
            }
        };
        if self.is_local.get() && !self.is_of_a_number_type(expr, path, id) {
            // Its value is no answer then.
            self.is_local.set(false);
            return Err(No::Constant);
        }
        self.named(id, args)
    }

    /// Whether `path`, at `expr`, names one of the constants of std that clippy takes for a literal: `u8::MAX` by the type's own
    /// name, or the older `std::u8::MAX`. Those of `usize` and `isize` depend on the target.
    fn is_of_a_number_type(&self, expr: ExprId, path: &HirPath, id: ConstId) -> bool {
        const TYPES: [&str; 13] = ["i8", "i16", "i32", "i64", "i128", "u8", "u16", "u32", "u64", "u128", "f32", "f64", "char"];
        if !id.krate(self.db).data(self.db).origin.is_lang() {
            return false;
        }
        let is_min = path.segments().last().is_some_and(|s| s.name.as_str() == "MIN");
        let is_known = |of: &str| TYPES.contains(&of) || (of == "usize" && is_min);
        match id.lookup(self.db).container {
            ItemContainerId::ModuleId(module) => {
                module.name(self.db).is_some_and(|name| is_known(name.as_str()) || name.as_str() == "consts")
            }
            ItemContainerId::ImplId(of) if ra_ap_hir_def::signatures::ImplSignature::of(self.db, of).target_trait.is_none() => {
                let mut resolver = self.def.resolver(self.db);
                let _ = resolver.update_to_inner_scope(self.db, self.def, expr);
                let of = |ty: &HirPath| {
                    matches!(resolver.resolve_path_in_type_ns_fully(self.db, ty), Some(TypeNs::BuiltinType(_)))
                        && ty.segments().last().is_some_and(|s| is_known(s.name.as_str()))
                };
                match path.type_anchor() {
                    Some(anchor) => path.segments().len() == 1 && matches!(&self.body[anchor], TypeRef::Path(ty) if of(ty)),
                    None => HirPath::qualifier(path).is_some_and(|ty| of(&ty)),
                }
            }
            _ => false,
        }
    }

    fn named(&self, id: ConstId, args: GenericArgs<'db>) -> Result<Value<'db>> {
        let env = self.env();
        let infcx = DbInterner::new_with(self.db, env.krate).infer_ctxt().build(TypingMode::PostAnalysis);
        let (id, args) = lookup_impl_const(&infcx, env.param_env, id, args);
        // A trait's own, for a type that isn't known yet: rustc has no value for it, whatever its default is.
        if matches!(id.lookup(self.db).container, ItemContainerId::TraitId(_)) && args.types().next().is_none_or(|of| is_generic(of)) {
            return Err(No::Constant);
        }
        match self.db.const_eval(id, args, Some(env)) {
            Ok(made) => match made.ty.inner().internee {
                TyKind::Ref(_, of, _) if of.is_str() => text(&made.memory, &made.memory_map).ok_or(No::Answer),
                TyKind::Array(of, _) if matches!(of.inner().internee, TyKind::Float(_)) => floats(&made.memory, of),
                _ => value(&made.memory, made.ty),
            },
            Err(_) if has_generic(args) => Err(No::Constant),
            Err(_) => Err(No::Answer),
        }
    }

    /// `i32::max_value()` and those of the other signed integers, the only calls that clippy has a value for.
    fn max_value(&self, call: ExprId, callee: ExprId) -> Result<Value<'db>> {
        let Some((CandidateId::FunctionId(f), _)) = self.infer.assoc_resolutions_for_expr(callee) else { return Err(No::Constant) };
        let is_std = f.krate(self.db).data(self.db).origin.is_lang();
        let name = ra_ap_hir_def::signatures::FunctionSignature::of(self.db, f).name.as_str().to_owned();
        match self.width(self.infer.expr_ty(call)) {
            // Clippy leaves out `isize`.
            Some(int) if is_std && name == "max_value" && int.signed && !self.is_isize(call) => Ok(Value::Int(int.max().cast_unsigned())),
            _ => Err(No::Constant),
        }
    }

    fn is_isize(&self, expr: ExprId) -> bool {
        matches!(self.infer.expr_ty(expr).inner().internee, TyKind::Int(int) if int.bit_width().is_none())
    }

    fn unary(&self, op: UnaryOp, value: Value<'db>, ty: Ty<'_>) -> Result<Value<'db>> {
        match (op, value) {
            (UnaryOp::Deref, Value::Ref(inner)) => Ok(*inner),
            (UnaryOp::Deref, value) => Ok(value),
            (UnaryOp::Not, Value::Bool(b)) => Ok(Value::Bool(!b)),
            (UnaryOp::Neg, Value::F32(f)) => Ok(Value::F32(-f)),
            (UnaryOp::Neg, Value::F64(f)) => Ok(Value::F64(-f)),
            (op, Value::Int(n)) => {
                let int = self.width(ty).ok_or_else(|| unless_known(ty))?;
                match op {
                    UnaryOp::Not => Ok(Value::Int(int.clipped(!n))),
                    _ if int.signed => {
                        let negated = int.extended(n).checked_neg().filter(|n| int.fits(*n)).ok_or(No::Constant)?;
                        Ok(Value::Int(int.clipped(negated.cast_unsigned())))
                    }
                    _ => Err(No::Constant),
                }
            }
            _ => Err(No::Constant),
        }
    }

    fn binary(&self, op: BinaryOp, left: ExprId, right: ExprId) -> Result<Value<'db>> {
        let l = self.expr(left)?;
        // Read whatever comes of it: a name in it is another item's.
        let r = self.expr(right);
        // `true || x` has a value whatever `x` is.
        match (op, &l) {
            (BinaryOp::LogicOp(LogicOp::And), Value::Bool(false)) => return Ok(Value::Bool(false)),
            (BinaryOp::LogicOp(LogicOp::Or), Value::Bool(true)) => return Ok(Value::Bool(true)),
            _ => {}
        }
        match (l, r?) {
            (Value::Int(l), Value::Int(r)) => {
                let ty = self.infer.expr_ty(left);
                let int = self.width(ty).ok_or_else(|| unless_known(ty))?;
                int.binary(op, l, r).map(|made| match made {
                    Made::Int(n) => Value::Int(n),
                    Made::Bool(b) => Value::Bool(b),
                })
            }
            (Value::Bool(l), Value::Bool(r)) => match op {
                BinaryOp::LogicOp(_) => Ok(Value::Bool(r)),
                BinaryOp::ArithOp(ArithOp::BitXor) => Ok(Value::Bool(l ^ r)),
                BinaryOp::ArithOp(ArithOp::BitAnd) => Ok(Value::Bool(l & r)),
                BinaryOp::ArithOp(ArithOp::BitOr) => Ok(Value::Bool(l | r)),
                _ => Err(No::Constant),
            },
            (Value::F32(l), Value::F32(r)) => match op {
                BinaryOp::ArithOp(op) => folded(op, l, r).map(Value::F32),
                op => compared(op, l.partial_cmp(&r)).map(Value::Bool),
            },
            (Value::F64(l), Value::F64(r)) => match op {
                BinaryOp::ArithOp(op) => folded(op, l, r).map(Value::F64),
                op => compared(op, l.partial_cmp(&r)).map(Value::Bool),
            },
            _ => Err(No::Constant),
        }
    }
}

/// Clippy's `mir_to_const`, as far as it leads to an integer.
fn value<'db>(bytes: &[u8], ty: Ty<'db>) -> Result<Value<'db>> {
    let bits = || {
        let mut wide = [0; 16];
        wide.get_mut(..bytes.len()).ok_or(No::Answer)?.copy_from_slice(bytes);
        Ok(u128::from_le_bytes(wide))
    };
    match ty.inner().internee {
        TyKind::Int(_) | TyKind::Uint(_) => Ok(Value::Int(bits()?)),
        TyKind::Bool => Ok(Value::Bool(bits()? != 0)),
        TyKind::Float(_) => float(bytes, ty),
        _ if matches!(ty.as_adt(), Some((AdtId::StructId(_), _))) => Ok(Value::Struct(bytes.into(), ty)),
        _ => Err(unless_known(ty)),
    }
}

/// The `&str` of the bytes of its pointer and its length.
fn text<'db>(bytes: &[u8], map: &MemoryMap<'_>) -> Option<Value<'db>> {
    let (at, length) = bytes.split_at_checked(bytes.len() / 2)?;
    let number = |bytes: &[u8]| {
        let mut wide = [0; 8];
        wide.get_mut(..bytes.len())?.copy_from_slice(bytes);
        usize::try_from(u64::from_le_bytes(wide)).ok()
    };
    let length = number(length)?;
    let text = map.get(number(at)?, length).filter(|text| text.len() == length)?;
    std::str::from_utf8(text).ok().map(|text| Value::Str(text.into()))
}

/// The elements, of the type `of`, of an array of floats.
fn floats<'db>(bytes: &[u8], of: Ty<'db>) -> Result<Value<'db>> {
    let TyKind::Float(float_type) = of.inner().internee else { return Err(No::Constant) };
    let size = usize::try_from(float_type.bit_width() / 8).map_err(|_| No::Answer)?;
    bytes.chunks(size).map(|bytes| float(bytes, of)).collect::<Result<_>>().map(Value::List)
}

/// Clippy's `==` for two floats: `0.0` isn't `-0.0`, and no NaN is one.
fn is_same_float(one: &Value<'_>, other: &Value<'_>) -> bool {
    match (one, other) {
        (Value::F32(l), Value::F32(r)) => l.to_bits() == r.to_bits() && !l.is_nan(),
        (Value::F64(l), Value::F64(r)) => l.to_bits() == r.to_bits() && !l.is_nan(),
        _ => false,
    }
}

/// The value of the bytes of a float of the type `ty`.
fn float<'db>(bytes: &[u8], ty: Ty<'_>) -> Result<Value<'db>> {
    let wide = |bytes: &[u8]| bytes.try_into().map(f64::from_le_bytes);
    match (ty.inner().internee, bytes.len()) {
        (TyKind::Float(of), _) if !matches!(of.bit_width(), 32 | 64) => Err(No::Constant),
        (TyKind::Float(_), 4) => bytes.try_into().map(|b| Value::F32(f32::from_le_bytes(b))).map_err(|_| No::Answer),
        (TyKind::Float(_), _) => wide(bytes).map(Value::F64).map_err(|_| No::Answer),
        _ => Err(No::Answer),
    }
}

fn folded<T>(op: ArithOp, l: T, r: T) -> Result<T>
where
    T: std::ops::Add<Output = T> + std::ops::Sub<Output = T> + std::ops::Mul<Output = T>,
    T: std::ops::Div<Output = T> + std::ops::Rem<Output = T>,
{
    match op {
        ArithOp::Add => Ok(l + r),
        ArithOp::Sub => Ok(l - r),
        ArithOp::Mul => Ok(l * r),
        ArithOp::Div => Ok(l / r),
        ArithOp::Rem => Ok(l % r),
        _ => Err(No::Constant),
    }
}

/// What the comparison `op` says of two numbers in `order`, which those have none in when one is a NaN.
fn compared(op: BinaryOp, order: Option<std::cmp::Ordering>) -> Result<bool> {
    let BinaryOp::CmpOp(op) = op else { return Err(No::Constant) };
    Ok(match op {
        CmpOp::Eq { negated } => order.is_some_and(std::cmp::Ordering::is_eq) != negated,
        CmpOp::Ord { ordering: Ordering::Less, strict } => order.is_some_and(|o| o.is_lt() || (!strict && o.is_eq())),
        CmpOp::Ord { ordering: Ordering::Greater, strict } => order.is_some_and(|o| o.is_gt() || (!strict && o.is_eq())),
    })
}

/// Why there is no value of the type `ty`, which isn't one that clippy folds.
fn unless_known(ty: Ty<'_>) -> No {
    if super::bodies::is_unknown(ty) { No::Answer } else { No::Constant }
}

/// Whether a type names a parameter of what it is in. One that hides it deeper is taken for a type that is known.
fn is_generic(ty: Ty<'_>) -> bool {
    match ty.inner().internee {
        TyKind::Param(_) | TyKind::Alias(..) => true,
        TyKind::Ref(_, of, _) | TyKind::Slice(of) => is_generic(of),
        TyKind::Array(of, length) => is_generic(of) || is_generic_const(length),
        TyKind::Tuple(of) => of.iter().any(is_generic),
        TyKind::Adt(_, args) => has_generic(args),
        _ => false,
    }
}

fn is_generic_const(of: Const<'_>) -> bool {
    match of.inner().internee {
        ConstKind::Param(_) => true,
        ConstKind::Unevaluated(of) => has_generic(of.args),
        _ => false,
    }
}

/// The length of an array, as rustc has it for a type: none that a parameter is in.
pub(super) fn length<'db>(db: &'db RootDatabase, of: Const<'db>) -> Result<u128> {
    // rust-analyzer would take the default of a trait's own constant for its value.
    let is_named = matches!(of.inner().internee, ConstKind::Unevaluated(named) if matches!(named.def.0, GeneralConstId::ConstId(_)));
    if is_named && is_generic_const(of) {
        return Err(No::Constant);
    }
    try_const_usize(db, of).ok_or(if is_generic_const(of) { No::Constant } else { No::Answer })
}

fn has_generic(args: GenericArgs<'_>) -> bool {
    args.types().any(is_generic) || args.consts().any(is_generic_const)
}

/// An integer type.
#[derive(Clone, Copy, Debug)]
struct Width {
    signed: bool,
    bits: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Made {
    Int(u128),
    Bool(bool),
}

impl Width {
    /// `n` without the bits that the type hasn't.
    fn clipped(self, n: u128) -> u128 {
        n & (u128::MAX >> (128 - self.bits))
    }

    /// The signed number that the bits `n` are.
    fn extended(self, n: u128) -> i128 {
        (n << (128 - self.bits)).cast_signed() >> (128 - self.bits)
    }

    /// The greatest of a signed type.
    fn max(self) -> i128 {
        i128::MAX >> (128 - self.bits)
    }

    /// The bits of the least number and of the greatest.
    fn ends(self) -> (u128, u128) {
        if self.signed { (self.clipped((!self.max()).cast_unsigned()), self.max().cast_unsigned()) } else { (0, self.clipped(u128::MAX)) }
    }

    fn fits(self, n: i128) -> bool {
        (!self.max()..=self.max()).contains(&n)
    }

    /// Clippy's `binop` for two integers: nothing for what overflows.
    fn binary(self, op: BinaryOp, l: u128, r: u128) -> Result<Made> {
        let shift = || u32::try_from(r).ok().filter(|r| *r < self.bits);
        let BinaryOp::ArithOp(op) = op else {
            let order = if self.signed { self.extended(l).cmp(&self.extended(r)) } else { l.cmp(&r) };
            return compared(op, Some(order)).map(Made::Bool);
        };
        let made = match (op, self.signed) {
            (ArithOp::BitXor, _) => Some(l ^ r),
            (ArithOp::BitOr, _) => Some(l | r),
            (ArithOp::BitAnd, _) => Some(l & r),
            (ArithOp::Shl, _) => shift().map(|by| self.clipped(l << by)),
            (ArithOp::Shr, false) => shift().map(|by| l >> by),
            (ArithOp::Shr, true) => shift().map(|by| self.clipped((self.extended(l) >> by).cast_unsigned())),
            (op, true) => {
                let (l, r) = (self.extended(l), self.extended(r));
                let made = match op {
                    ArithOp::Add => l.checked_add(r),
                    ArithOp::Sub => l.checked_sub(r),
                    ArithOp::Mul => l.checked_mul(r),
                    ArithOp::Div => l.checked_div(r),
                    // The least number modulo -1 panics too.
                    _ if l == !self.max() && r == -1 => None,
                    _ => l.checked_rem(r),
                };
                made.filter(|n| self.fits(*n)).map(|n| self.clipped(n.cast_unsigned()))
            }
            (op, false) => {
                let made = match op {
                    ArithOp::Add => l.checked_add(r),
                    ArithOp::Sub => l.checked_sub(r),
                    ArithOp::Mul => l.checked_mul(r),
                    ArithOp::Div => l.checked_div(r),
                    _ => l.checked_rem(r),
                };
                made.filter(|n| self.clipped(*n) == *n)
            }
        };
        made.map(Made::Int).ok_or(No::Constant)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn made(signed: bool, bits: u32, op: ArithOp, l: i128, r: i128) -> Result<Made> {
        let int = Width { signed, bits };
        int.binary(BinaryOp::ArithOp(op), int.clipped(l.cast_unsigned()), int.clipped(r.cast_unsigned()))
    }

    /// The bits of `n` in `bits` bits.
    fn int(bits: u32, n: i128) -> Made {
        Made::Int(Width { signed: true, bits }.clipped(n.cast_unsigned()))
    }

    #[test]
    fn what_overflows_has_no_value() {
        let none = Err(No::Constant);
        assert_eq!(made(true, 8, ArithOp::Add, 127, 1), none);
        assert_eq!(made(true, 8, ArithOp::Sub, -128, 1), none);
        assert_eq!(made(false, 8, ArithOp::Sub, 0, 1), none);
        assert_eq!(made(false, 8, ArithOp::Mul, 16, 16), none);
        assert_eq!(made(true, 128, ArithOp::Add, i128::MAX, 1), none);
        for op in [ArithOp::Div, ArithOp::Rem] {
            assert_eq!(made(true, 32, op, i128::from(i32::MIN), -1), none);
            assert_eq!(made(true, 32, op, 1, 0), none);
            assert_eq!(made(false, 32, op, 1, 0), none);
        }
        for op in [ArithOp::Shl, ArithOp::Shr] {
            assert_eq!(made(true, 32, op, 1, 32), none);
            assert_eq!(made(true, 32, op, 1, -1), none);
            assert_eq!(made(false, 32, op, 1, 32), none);
        }
    }

    #[test]
    fn a_type_has_two_ends() {
        let ends = |signed, bits| Width { signed, bits }.ends();
        assert_eq!((ends(false, 8), ends(true, 8)), ((0, 0xff), (0x80, 0x7f)));
        assert_eq!(ends(true, 128), (1 << 127, u128::MAX >> 1));
        assert_eq!(ends(false, 128), (0, u128::MAX));
    }

    #[test]
    fn integers_wrap_to_their_width() {
        assert_eq!(made(true, 32, ArithOp::Sub, 1, 2), Ok(int(32, -1)));
        assert_eq!(made(true, 8, ArithOp::Shr, -2, 1), Ok(int(8, -1)));
        assert_eq!(made(false, 8, ArithOp::Shl, 0xff, 4), Ok(int(8, 0xf0)));
        assert_eq!(made(false, 128, ArithOp::Add, -2, 1), Ok(Made::Int(u128::MAX)));
        assert_eq!(made(true, 64, ArithOp::Rem, -7, 2), Ok(int(64, -1)));
        let less = BinaryOp::CmpOp(CmpOp::Ord { ordering: Ordering::Less, strict: true });
        let minus = |signed| Width { signed, bits: 8 }.binary(less, 0xff, 1);
        assert_eq!((minus(true), minus(false)), (Ok(Made::Bool(true)), Ok(Made::Bool(false))));
    }
}
