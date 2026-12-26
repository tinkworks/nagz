//! The lints that ask for the value of a constant and for the type beside it, by the rules of clippy 1.100.1: `identity_op` and
//! `erasing_op` (`operators/`), `iterator_step_by_zero`, `iter_skip_zero`, `iter_nth_zero`, `repeat_once`, `is_digit_ascii_radix` and
//! `suspicious_splitn` (`methods/`) and `reversed_empty_ranges` (`ranges.rs`).
//!
//! The two on operators and those on `skip`, `nth`, `repeat` and `is_digit` take a value only from the expression itself (`ConstEvalCtxt::eval_local`): `x + ZERO`
//! is no finding. The others take that of a named constant too. Only `reversed_empty_ranges` looks at what a macro's definition writes.

use super::bodies::{Site, Verdict, attrs, is_unknown, written_at};
use super::bounds::{is_taken_for_a_proc_macro_s, node_of};
use super::comparisons::has_its_end;
use super::consts::{self, Consts, Int, Local, No};
use super::made::{Of, Seen};
use super::spans::{expression, has_parens, without_parens};
use super::stores;
use crate::Lint;
use crate::suggest::Told;
use ra_ap_hir_def::expr_store::Body;
use ra_ap_hir_def::expr_store::ExpressionStore;
use ra_ap_hir_def::expr_store::path::Path;
use ra_ap_hir_def::hir::type_ref::{Rawness, TypeRef};
use ra_ap_hir_def::hir::{ArithOp, Array, BinaryOp, Expr, ExprId, Literal, Statement};
use ra_ap_hir_def::lang_item::lang_items;
use ra_ap_hir_def::resolver::{HasResolver, TypeNs};
use ra_ap_hir_def::signatures::{FunctionSignature, ImplSignature, StructSignature};
use ra_ap_hir_def::{AdtId, DefWithBodyId, ExpressionStoreOwnerId, FunctionId, GenericDefId, HasModule, ItemContainerId, Lookup};
use ra_ap_hir_expand::InFile;
use ra_ap_hir_ty::next_solver::{GenericArgs, Ty, TyKind};
use ra_ap_syntax::ast::{HasArgList, RangeItem};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode, SyntaxToken, TextRange, TextSize, ast};
use ra_ap_vfs::FileId;
use std::cmp::Ordering;

/// The lints that are answered here.
pub(super) const LINTS: &[Lint] = &[
    Lint::ErasingOp,
    Lint::IdentityOp,
    Lint::IsDigitAsciiRadix,
    Lint::IterNthZero,
    Lint::IterSkipZero,
    Lint::IteratorStepByZero,
    Lint::RepeatOnce,
    Lint::ReversedEmptyRanges,
    Lint::SuspiciousSplitn,
];

const IDENTITY: &str = "this operation has no effect";
const ERASING: &str = "this operation will always return zero. This is likely not the intended outcome";
const STEP: &str = "`Iterator::step_by(0)` will panic at runtime";
const SKIP: &str = "usage of `.skip(0)`";
const NTH: &str = "called `.nth(0)` on a `std::iter::Iterator`, when `.next()` is equivalent";
const EMPTY: &str = "this range is empty so it will yield no values";
/// The local value of a `0`.
const NONE: Local = Local { bits: 0, refs: 0 };
const REVERSED_INDEX: &str = "this range is reversed and using it to index a slice will panic at run-time";

/// What one body gives.
#[derive(Default)]
pub(super) struct Found {
    /// The findings, and what has no answer.
    pub(super) sites: Vec<(FileId, Site)>,
    pub(super) seen: Vec<Seen>,
    /// The operator or the name of each expression that was asked for.
    pub(super) looked_at: Vec<(FileId, TextSize)>,
    pub(super) inferred: bool,
}

/// An expression of the kinds that the lints look at.
#[derive(Clone, Copy)]
enum Look {
    Operator(ArithOp, ExprId, ExprId),
    /// `receiver.step_by(by)`, or the like of another lint.
    Step {
        lint: Lint,
        receiver: ExprId,
        by: ExprId,
        /// The pattern of a `splitn(by, pattern)`.
        more: Option<ExprId>,
    },
    Range {
        start: ExprId,
        end: ExprId,
    },
}

impl Look {
    fn of(expr: &Expr, kind: impl FnOnce() -> Option<SyntaxKind>) -> Option<Look> {
        let (start, end) = match expr {
            Expr::BinaryOp { lhs, rhs, op: Some(BinaryOp::ArithOp(op)) } => return Some(Look::Operator(*op, *lhs, *rhs)),
            Expr::MethodCall { receiver, method_name, args, .. } => {
                let lint = by_number(method_name.as_str(), args.len())?;
                return Some(Look::Step { lint, receiver: *receiver, by: args[0], more: args.get(1).copied() });
            }
            // What lowering makes of a range.
            Expr::RecordLit { fields, .. } if fields.len() == 2 => (fields[0].expr, fields[1].expr),
            Expr::Call { args, .. } if args.len() == 2 => (args[0], args[1]),
            _ => return None,
        };
        (kind()? == SyntaxKind::RANGE_EXPR).then_some(Look::Range { start, end })
    }

    fn lints(self) -> &'static [Lint] {
        match self {
            Look::Operator(..) => &[Lint::ErasingOp, Lint::IdentityOp],
            Look::Step { lint: Lint::IterNthZero, .. } => &[Lint::IterNthZero],
            Look::Step { lint: Lint::IterSkipZero, .. } => &[Lint::IterSkipZero],
            Look::Step { lint: Lint::RepeatOnce, .. } => &[Lint::RepeatOnce],
            Look::Step { lint: Lint::IsDigitAsciiRadix, .. } => &[Lint::IsDigitAsciiRadix],
            Look::Step { lint: Lint::SuspiciousSplitn, .. } => &[Lint::SuspiciousSplitn],
            Look::Step { .. } => &[Lint::IteratorStepByZero],
            Look::Range { .. } => &[Lint::ReversedEmptyRanges],
        }
    }
}

/// The lint on a method with this name and so many arguments, of which the first is a number.
pub(super) fn by_number(method: &str, args: usize) -> Option<Lint> {
    match (method, args) {
        ("is_digit", 1) => Some(Lint::IsDigitAsciiRadix),
        ("nth", 1) => Some(Lint::IterNthZero),
        ("repeat", 1) => Some(Lint::RepeatOnce),
        ("rsplitn" | "rsplitn_mut" | "splitn" | "splitn_mut", 2) => Some(Lint::SuspiciousSplitn),
        ("skip", 1) => Some(Lint::IterSkipZero),
        ("step_by", 1) => Some(Lint::IteratorStepByZero),
        _ => None,
    }
}

/// Whether the number `n` is one that `lint`, of [`by_number`], looks for.
pub(super) fn is_looked_for(lint: Lint, n: Int) -> bool {
    let n = match n {
        Int::Unsigned(n) => n,
        Int::Signed(n) => n.cast_unsigned(),
    };
    match lint {
        Lint::IsDigitAsciiRadix => matches!(n, 10 | 16),
        Lint::RepeatOnce => n == 1,
        Lint::SuspiciousSplitn => n <= 1,
        _ => n == 0,
    }
}

/// The token that tells `node` from the others of its lint, which [`super::shapes`] finds too.
pub(super) fn token_of(node: &SyntaxNode) -> Option<SyntaxToken> {
    match node.kind() {
        SyntaxKind::BIN_EXPR => ast::BinExpr::cast(node.clone())?.op_token(),
        SyntaxKind::RANGE_EXPR => ast::RangeExpr::cast(node.clone())?.op_token(),
        SyntaxKind::INDEX_EXPR => ast::IndexExpr::cast(node.clone())?.l_brack_token(),
        SyntaxKind::METHOD_CALL_EXPR => ast::MethodCallExpr::cast(node.clone())?.name_ref()?.syntax().first_token(),
        SyntaxKind::CALL_EXPR => ast::CallExpr::cast(node.clone())?.arg_list()?.l_paren_token(),
        _ => None,
    }
}

/// What the lints of [`LINTS`] among `lints` say of the body `of`.
pub(super) fn read(of: &Of<'_>, lints: &[Lint]) -> Found {
    let mut out = Found::default();
    if !lints.iter().any(|lint| LINTS.contains(lint)) {
        return out;
    }
    for (id, expr) in of.body.exprs() {
        let kind = || Some(of.map.expr_syntax(id).ok()?.value.syntax_node_ptr().kind());
        let Some(look) = Look::of(expr, kind) else { continue };
        if !look.lints().iter().any(|lint| lints.contains(lint)) {
            continue;
        }
        let written = written_at(of.db, of.map, id);
        if let Some((node, file, _)) = &written
            && let Some(token) = token_of(&node.value)
            && let Some(at) = node.with_value(token).original_file_range_opt(of.db)
        {
            out.looked_at.push((*file, at.range.start()));
        }
        let made = of.is_of_a_definition(id, written.is_some());
        // Clippy leaves the others alone in what a definition makes.
        if made && !matches!(look, Look::Range { .. }) {
            continue;
        }
        let asker = Asker { of, id };
        for (lint, verdict, told) in asker.ask(look, lints, &mut out.inferred) {
            if verdict == Verdict::Quiet {
                continue;
            }
            if made {
                out.seen.extend(seen(of, id, lint, verdict));
            } else if let Some((node, file, range)) = &written {
                // The parentheses around it are a part of it, but not around a range.
                let is_apart = !matches!(look, Look::Range { .. }) && has_parens(of.db, node);
                let around = if is_apart { expression(of.db, of.spans, node) } else { None };
                let range = around.filter(|((of, _), _)| of == file).map_or(*range, |((_, around), _)| around.cover(*range));
                let attrs = attrs(of.db, node.clone());
                let key = range.end();
                // Clippy points at what is skipped.
                let range = match look {
                    Look::Step { lint: Lint::IterSkipZero, by, .. } => argument(of, by, *file).unwrap_or(range),
                    _ => range,
                };
                // `char::is_ascii_digit` is of 1.24.
                let since = if lint == Lint::IsDigitAsciiRadix { 24 } else { 0 };
                out.sites.push((*file, Site { attrs, since, told, ..Site::of(lint, range, key, verdict) }));
            }
        }
    }
    out
}

/// Where the argument `by` is, with the parentheses around it, if that is in `file`.
fn argument(of: &Of<'_>, by: ExprId, file: FileId) -> Option<TextRange> {
    let (node, _, range) = written_at(of.db, of.map, by)?;
    let around = expression(of.db, of.spans, &node).filter(|((at, _), _)| *at == file);
    Some(around.map_or(range, |((_, around), _)| around.cover(range)))
}

/// A range that a macro's definition wrote, or a part of.
fn seen(of: &Of<'_>, id: ExprId, lint: Lint, verdict: Verdict) -> Option<Seen> {
    let source = of.map.expr_syntax(id).ok()?;
    source.file_id.macro_file()?;
    let message = if let Verdict::Fires(message) = verdict { Some(message.into()) } else { None };
    let node = InFile::new(source.file_id, source.value.syntax_node_ptr().to_node(&source.file_id.parse_or_expand(of.db)));
    let place = without_parens(of.db, of.spans, &node).map(|(at, _)| at);
    Some(Seen { lint, expr: Some(id), node, message, since: 0, place, told: Told::Nothing })
}

/// What a lint finds, or why it can't tell.
type Answer = Result<bool, No>;

fn verdict(answer: Answer, message: &'static str) -> Verdict {
    match answer {
        Ok(true) => Verdict::Fires(message),
        Ok(false) | Err(No::Constant) => Verdict::Quiet,
        Err(No::Answer) => Verdict::Unknown,
    }
}

/// One expression, with what it is asked in.
struct Asker<'a> {
    of: &'a Of<'a>,
    id: ExprId,
}

impl<'a> Asker<'a> {
    /// What the lints of `look` among `lints` say, and whether the types were `inferred` for it: most operands are seen to have no value
    /// that matters without them.
    fn ask(&self, look: Look, lints: &[Lint], inferred: &mut bool) -> Vec<(Lint, Verdict, Told)> {
        let body = self.of.body;
        let mut consts = || {
            let infer = self.of.infer(self.id)?;
            *inferred = true;
            Some(Consts::new(self.of.db, self.of.def, (body, self.of.map), infer))
        };
        let mut out = Vec::new();
        match look {
            Look::Operator(op, left, right) => {
                let is_on = |lint| lints.contains(&lint);
                let erases = is_on(Lint::ErasingOp) && may_erase(body, op, left, right);
                let is_identity = is_on(Lint::IdentityOp) && may_be_identity(body, op, left, right);
                if !erases && !is_identity {
                    return out;
                }
                let consts = consts();
                let of = |answer: &dyn Fn(&Consts<'a>) -> Answer| consts.as_ref().map_or(Err(No::Answer), answer);
                if erases {
                    out.push((Lint::ErasingOp, verdict(of(&|consts| self.erases(consts, op, left, right)), ERASING), Told::Nothing));
                }
                if is_identity {
                    let found = of(&|consts| self.is_identity(consts, op, left, right));
                    let told = consts.as_ref().filter(|_| found == Ok(true)).and_then(|consts| self.kept(consts, op, left, right));
                    out.push((Lint::IdentityOp, verdict(found, IDENTITY), told.unwrap_or_default()));
                }
            }
            Look::Step { lint, receiver, by, more } => {
                let is_it = consts::literal(body, by).map(|n| is_looked_for(lint, n));
                let is_made = |e| written_at(self.of.db, self.of.map, e).is_none() || self.of.is_of_a_definition(e, true);
                let may_be = match lint {
                    Lint::IteratorStepByZero | Lint::SuspiciousSplitn => consts::may_fold(body, by),
                    Lint::IterNthZero => consts::may_be_local(body, by) && self.is_in_an_item(),
                    _ => consts::may_be_local(body, by),
                };
                if is_it != Some(false) && may_be && ![receiver, by].into_iter().chain(more).any(is_made) {
                    let said = |answer: Answer, message: &'static str| answer.map(|found| found.then_some(message));
                    let answer = consts().map_or(Err(No::Answer), |consts| match lint {
                        Lint::IterNthZero => said(self.takes_the_first(&consts, receiver, by, &is_made), NTH),
                        Lint::IterSkipZero => said(self.skips_none(&consts, by), SKIP),
                        Lint::RepeatOnce => self.repeats_once(&consts, receiver, by),
                        Lint::IsDigitAsciiRadix => is_ascii_radix(&consts, receiver, by),
                        Lint::SuspiciousSplitn => self.splits_none(&consts, receiver, by),
                        _ => said(self.steps_by_zero(&consts, by), STEP),
                    });
                    let verdict = match answer {
                        Ok(Some(message)) => Verdict::Fires(message),
                        Ok(None) | Err(No::Constant) => Verdict::Quiet,
                        Err(No::Answer) => Verdict::Unknown,
                    };
                    out.push((lint, verdict, Told::Nothing));
                }
            }
            Look::Range { start, end } => {
                let ordering = match (consts::literal(body, start), consts::literal(body, end)) {
                    (Some(start), Some(end)) => Ok(ordering(start, end)),
                    _ if !consts::may_fold(body, start) || !consts::may_fold(body, end) => return out,
                    _ => consts().map_or(Err(No::Answer), |consts| match (consts.int(start), consts.int(end)) {
                        (Ok(start), Ok(end)) => Ok(ordering(start, end)),
                        // What is no constant has no answer to wait for.
                        (Err(No::Constant), _) | (_, Err(No::Constant)) => Err(No::Constant),
                        _ => Err(No::Answer),
                    }),
                };
                let verdict = self.is_empty(ordering);
                let is_reversed = ordering == Ok(Ordering::Greater) && verdict == Verdict::Fires(EMPTY);
                out.push((Lint::ReversedEmptyRanges, verdict, if is_reversed { Told::Reversed } else { Told::Nothing }));
            }
        }
        out
    }

    /// Clippy's `erasing_op`.
    fn erases(&self, consts: &Consts<'a>, op: ArithOp, left: ExprId, right: ExprId) -> Answer {
        let whole = consts.infer.expr_ty(self.id).strip_references();
        let one = |zero: ExprId, other: ExprId| {
            if consts.local(zero)? != NONE {
                return Ok(false);
            }
            let other = consts.infer.expr_ty(other).strip_references();
            if is_unknown(other) || is_unknown(whole) { Err(No::Answer) } else { Ok(is_same(other, whole)) }
        };
        match op {
            ArithOp::Div => one(left, right),
            _ => either(one(left, right), || one(right, left)),
        }
    }

    /// Clippy's `identity_op`.
    fn is_identity(&self, consts: &Consts<'a>, op: ArithOp, left: ExprId, right: ExprId) -> Answer {
        let ty = |e: ExprId| consts.infer.expr_ty(e).strip_references();
        let is = |e: ExprId, neutral: Neutral| is_neutral(consts, e, neutral);
        let found = match sides(op) {
            Some((neutral, true)) => either(is(left, neutral), || is(right, neutral)),
            Some((neutral, false)) => is(right, neutral),
            None if op == ArithOp::Rem => {
                let whole = |e: ExprId| match consts.local(e)? {
                    Local { bits, refs: 0 } => consts.number(bits, ty(e)),
                    _ => Err(No::Constant),
                };
                match (whole(left)?, whole(right)?) {
                    (Int::Signed(l), Int::Signed(r)) => Ok(l.unsigned_abs() < r.unsigned_abs()),
                    (Int::Unsigned(l), Int::Unsigned(r)) => Ok(l < r),
                    _ => Ok(false),
                }
            }
            None => Ok(false),
        }?;
        if !found {
            return Ok(false);
        }
        for side in [left, right] {
            match ty(side).inner().internee {
                TyKind::Int(_) | TyKind::Uint(_) => {}
                _ if is_unknown(ty(side)) => return Err(No::Answer),
                _ => return Ok(false),
            }
        }
        // `1 << 0` is how a table of bits begins.
        let value = |e| consts.local(e).ok().filter(|v| v.refs == 0).map(|v| v.bits);
        if op == ArithOp::Shl && value(left) == Some(1) && value(right) == Some(0) {
            return Ok(false);
        }
        let is_told_by_this = [left, right].into_iter().any(|side| self.gives_any_self(side));
        Ok(!is_told_by_this || self.has_a_written_type())
    }

    /// Which operand clippy leaves of one that [`Asker::is_identity`] is right for: the left one counts first.
    fn kept(&self, consts: &Consts<'a>, op: ArithOp, left: ExprId, right: ExprId) -> Option<Told> {
        let is_left = match sides(op) {
            Some((neutral, true)) => match is_neutral(consts, left, neutral) {
                Err(No::Answer) => return None,
                found => found != Ok(true),
            },
            // What is left of a `%` stays as it is written.
            None => return Some(Told::Kept { is_left: true, is_reference: false }),
            Some((_, false)) => true,
        };
        let mut kept = if is_left { left } else { right };
        while let Expr::Ref { expr, rawness: Rawness::Ref, .. } = self.of.body[kept] {
            kept = expr;
        }
        let is_reference = matches!(consts.infer.expr_ty(kept).inner().internee, TyKind::Ref(..));
        Some(Told::Kept { is_left, is_reference })
    }

    /// Whether `expr` calls a trait's function without a type, as `Default::default()`, that gives a `Self`: the other operand may be all
    /// that says which.
    fn gives_any_self(&self, mut expr: ExprId) -> bool {
        let (db, body) = (self.of.db, self.of.body);
        while let Expr::Ref { expr: inner, .. } = body[expr] {
            expr = inner;
        }
        let Expr::Call { callee, .. } = &body[expr] else { return false };
        let Expr::Path(path) = &body[*callee] else { return false };
        if path.type_anchor().is_some() {
            return false;
        }
        // `<usize as Default>::default()` has the type too.
        if path.segments().iter().any(|s| s.args_and_bindings.is_some_and(|args| args.has_self_type)) {
            return false;
        }
        let (Some(of), Some(name)) = (ra_ap_hir_def::expr_store::path::Path::qualifier(path), path.segments().last()) else { return false };
        let mut resolver = self.of.def.resolver(db);
        let _ = resolver.update_to_inner_scope(db, self.of.def, expr);
        let Some(TypeNs::TraitId(of)) = resolver.resolve_path_in_type_ns_fully(db, &of) else { return false };
        let function = of.trait_items(db).items.iter().find_map(|(n, item)| match item {
            ra_ap_hir_def::AssocItemId::FunctionId(f) if n == name.name => Some(*f),
            _ => None,
        });
        function.is_some_and(|f| {
            let signature = FunctionSignature::of(db, f);
            let ty = signature.ret_type.map(|ty| &signature.store[ty]);
            matches!(ty, Some(TypeRef::Path(p)) if p.is_self_type())
        })
    }

    /// Whether the expression is all of a `let` with a type, or of what a function gives.
    fn has_a_written_type(&self) -> bool {
        let body = self.of.body;
        let root = match self.of.def {
            ExpressionStoreOwnerId::Body(def) => stores::function(self.of.def).map(|_| Body::of(self.of.db, def).root_expr()),
            _ => None,
        };
        let given = body.exprs().flat_map(|(_, expr)| match expr {
            Expr::Return { expr: Some(expr) } => vec![*expr],
            Expr::Closure { body, .. } => vec![*body],
            Expr::Block { statements, .. } => {
                let typed = statements.iter().filter_map(|s| match s {
                    Statement::Let { type_ref: Some(_), initializer, .. } => *initializer,
                    _ => None,
                });
                typed.collect()
            }
            _ => Vec::new(),
        });
        root.into_iter().chain(given).any(|top| gives(body, top, self.id))
    }

    /// Clippy's `iterator_step_by_zero`.
    fn steps_by_zero(&self, consts: &Consts<'a>, by: ExprId) -> Answer {
        if !is_zero(consts.int(by)?) {
            return Ok(false);
        }
        self.calls_iterator(consts)
    }

    fn calls_iterator(&self, consts: &Consts<'a>) -> Answer {
        consts.infer.method_resolution(self.id).map(|(method, _)| self.is_of_iterator(method)).ok_or(No::Answer)
    }

    /// Clippy's `iter_skip_zero`.
    fn skips_none(&self, consts: &Consts<'a>, by: ExprId) -> Answer {
        Ok(consts.local(by)? == NONE && self.calls_iterator(consts)? && !self.is_a_proc_macro_s())
    }

    /// Whether clippy takes the call for a proc macro's: one with a comment after the argument too.
    fn is_a_proc_macro_s(&self) -> bool {
        let Some(node) = node_of(self.of, self.id) else { return false };
        let has = |is_start| has_its_end(self.of, (self.id, &node), is_start);
        is_taken_for_a_proc_macro_s(self.of, &node) || !(has(true) && has(false))
    }

    /// Clippy's `iter_nth_zero`, for a call in an item's own body ([`Asker::is_in_an_item`]).
    fn takes_the_first(&self, consts: &Consts<'a>, receiver: ExprId, by: ExprId, is_made: &dyn Fn(ExprId) -> bool) -> Answer {
        if consts.local(by)? != NONE || !self.calls_iterator(consts)? {
            return Ok(false);
        }
        // What is called before it may have a lint of its own then.
        match &self.of.body[receiver] {
            Expr::MethodCall { receiver: on, method_name, args, .. } if args.is_empty() && !is_made(*on) => match method_name.as_str() {
                "bytes" | "cloned" => Ok(false),
                "iter" | "iter_mut" => Ok(!self.is_a_list(consts, *on)?),
                _ => Ok(true),
            },
            _ => Ok(true),
        }
    }

    /// Clippy's `repeat_once`, which asks for no more of the method than its name.
    fn repeats_once(&self, consts: &Consts<'a>, receiver: ExprId, by: ExprId) -> Result<Option<&'static str>, No> {
        if consts.local(by)? != (Local { bits: 1, refs: 0 }) {
            return Ok(None);
        }
        let ty = consts.infer.expr_ty(receiver).strip_references();
        let string = lang_items(self.of.db, self.of.def.krate(self.of.db)).String;
        Ok(match ty.inner().internee {
            _ if is_unknown(ty) => return Err(No::Answer),
            _ if ty.is_str() => Some("calling `repeat(1)` on str"),
            TyKind::Array(..) | TyKind::Slice(_) => Some("calling `repeat(1)` on slice"),
            _ if matches!(ty.as_adt(), Some((AdtId::StructId(of), _)) if Some(of) == string) => {
                Some("calling `repeat(1)` on a string literal")
            }
            _ => None,
        })
    }

    /// Clippy's `suspicious_splitn`.
    fn splits_none(&self, consts: &Consts<'a>, receiver: ExprId, by: ExprId) -> Result<Option<&'static str>, No> {
        let body = self.of.body;
        let Expr::MethodCall { method_name, .. } = &body[self.id] else { return Ok(None) };
        let message = match (method_name.as_str(), consts.bits(by)?) {
            ("rsplitn", 0) => "`rsplitn` called with `0` splits",
            ("rsplitn", 1) => "`rsplitn` called with `1` split",
            ("rsplitn_mut", 0) => "`rsplitn_mut` called with `0` splits",
            ("rsplitn_mut", 1) => "`rsplitn_mut` called with `1` split",
            ("splitn", 0) => "`splitn` called with `0` splits",
            ("splitn", 1) => "`splitn` called with `1` split",
            ("splitn_mut", 0) => "`splitn_mut` called with `0` splits",
            ("splitn_mut", 1) => "`splitn_mut` called with `1` split",
            _ => return Ok(None),
        };
        // What is empty is split on purpose.
        let is_empty = match &body[receiver] {
            Expr::Literal(Literal::String(text)) => text.as_str().is_empty(),
            Expr::Array(Array::ElementList { elements }) => elements.is_empty(),
            _ => false,
        };
        let (method, _) = consts.infer.method_resolution(self.id).ok_or(No::Answer)?;
        Ok((!is_empty && self.is_of_a_list_or_text(method)).then_some(message))
    }

    /// Whether `method` is in an `impl [T]` or an `impl str` that is no trait's.
    fn is_of_a_list_or_text(&self, method: FunctionId) -> bool {
        let db = self.of.db;
        let ItemContainerId::ImplId(of) = method.lookup(db).container else { return false };
        let signature = ImplSignature::of(db, of);
        let is_text = |path: &Path| path.segments().len() == 1 && path.segments().last().is_some_and(|s| s.name.as_str() == "str");
        signature.target_trait.is_none()
            && match &signature.store[signature.self_ty] {
                TypeRef::Slice(_) => true,
                TypeRef::Path(path) => is_text(path),
                _ => false,
            }
    }

    /// Whether `expr` is a `Vec`, a `VecDeque` or a slice, or is taken for one to call a method on it.
    fn is_a_list(&self, consts: &Consts<'a>, expr: ExprId) -> Answer {
        let db = self.of.db;
        let ty = consts.infer.expr_ty(expr).strip_references();
        if is_unknown(ty) {
            return Err(No::Answer);
        }
        let adjusted = consts.infer.type_of_expr_with_adjust(expr).map(Ty::strip_references);
        let is_vec = matches!(ty.as_adt(), Some((AdtId::StructId(of), _)) if of.krate(db).data(db).origin.is_lang()
            && matches!(StructSignature::of(db, of).name.as_str(), "Vec" | "VecDeque"));
        Ok(is_vec || matches!(adjusted.unwrap_or(ty).inner().internee, TyKind::Slice(_)))
    }

    /// Whether what has the expression is an item, and not one of an `impl` or a trait: clippy looks for `nth(0)` nowhere else.
    fn is_in_an_item(&self) -> bool {
        let db = self.of.db;
        let container = match self.of.def {
            ExpressionStoreOwnerId::Body(DefWithBodyId::FunctionId(f)) | ExpressionStoreOwnerId::Signature(GenericDefId::FunctionId(f)) => {
                f.lookup(db).container
            }
            ExpressionStoreOwnerId::Body(DefWithBodyId::ConstId(c)) | ExpressionStoreOwnerId::Signature(GenericDefId::ConstId(c)) => {
                c.lookup(db).container
            }
            ExpressionStoreOwnerId::Signature(GenericDefId::TypeAliasId(t)) => t.lookup(db).container,
            _ => return true,
        };
        !matches!(container, ItemContainerId::ImplId(_) | ItemContainerId::TraitId(_))
    }

    fn is_of_iterator(&self, method: FunctionId) -> bool {
        let db = self.of.db;
        matches!(method.lookup(db).container, ItemContainerId::TraitId(of) if Some(of) == lang_items(db, self.of.def.krate(db)).Iterator)
    }

    /// Clippy's `check_reversed_empty_range`, for bounds in the order `ordering`.
    fn is_empty(&self, ordering: Result<Ordering, No>) -> Verdict {
        let (Ok(ordering), Ok(source)) = (ordering, self.of.map.expr_syntax(self.id)) else {
            return if ordering == Err(No::Constant) { Verdict::Quiet } else { Verdict::Unknown };
        };
        let db = self.of.db;
        let node = source.map(|ptr| ptr.syntax_node_ptr().to_node(&source.file_id.parse_or_expand(db)));
        let is_closed = ast::RangeExpr::cast(node.value.clone()).and_then(|r| r.op_kind()) == Some(ast::RangeOp::Inclusive);
        if ordering == Ordering::Less || (is_closed && ordering == Ordering::Equal) {
            return Verdict::Quiet;
        }
        let mut child = node.value.clone();
        let mut around = SyntaxKind::TOMBSTONE;
        for above in node.as_ref().ancestors_with_macros(db).skip(1) {
            use SyntaxKind as K;
            if !matches!(above.kind(), K::PAREN_EXPR | K::MACRO_EXPR | K::MACRO_CALL | K::MACRO_STMTS) {
                let is_looped_over = |f: ast::ForExpr| f.iterable().is_some_and(|e| *e.syntax() == child);
                if above.kind() == K::INDEX_EXPR || ast::ForExpr::cast(above.value.clone()).is_some_and(is_looped_over) {
                    around = above.kind();
                }
                break;
            }
            child = above.value;
        }
        match around {
            SyntaxKind::INDEX_EXPR if ordering == Ordering::Equal => Verdict::Quiet,
            SyntaxKind::INDEX_EXPR => Verdict::Fires(REVERSED_INDEX),
            // An empty `5..5` is written on purpose, but not to loop over.
            SyntaxKind::FOR_EXPR => Verdict::Fires(EMPTY),
            _ if ordering == Ordering::Equal => Verdict::Quiet,
            _ => Verdict::Fires(EMPTY),
        }
    }
}

/// Whether `expr` has the value that changes nothing, `neutral`, in its own type.
fn is_neutral(consts: &Consts<'_>, expr: ExprId, neutral: Neutral) -> Answer {
    let ty = consts.infer.expr_ty(expr).strip_references();
    let bits = consts.local(expr)?.bits;
    // One of another type has no value that counts.
    consts.number(bits, ty)?;
    match neutral {
        Neutral::Zero => Ok(bits == 0),
        Neutral::One => Ok(bits == 1),
        Neutral::Ones => consts.is_all_ones(bits, ty),
    }
}

/// Clippy's `is_digit_ascii_radix`.
fn is_ascii_radix(consts: &Consts<'_>, receiver: ExprId, by: ExprId) -> Result<Option<&'static str>, No> {
    let message = match consts.local(by)? {
        Local { bits: 10, refs: 0 } => "use of `char::is_digit` with literal radix of 10",
        Local { bits: 16, refs: 0 } => "use of `char::is_digit` with literal radix of 16",
        _ => return Ok(None),
    };
    let own = consts.infer.expr_ty(receiver);
    let ty = consts.infer.type_of_expr_with_adjust(receiver).unwrap_or(own).strip_references();
    if is_unknown(ty) { Err(No::Answer) } else { Ok(matches!(ty.inner().internee, TyKind::Char).then_some(message)) }
}

/// The answer of `one`, or that of `other` when it isn't yes.
fn either(one: Answer, other: impl FnOnce() -> Answer) -> Answer {
    match one {
        Ok(true) => Ok(true),
        Err(No::Answer) => other().and_then(|found| if found { Ok(true) } else { Err(No::Answer) }).or(Err(No::Answer)),
        _ => other(),
    }
}

/// Whether `expr` is what `top` gives, through blocks and branches.
fn gives(body: &ExpressionStore, top: ExprId, expr: ExprId) -> bool {
    let through = |e: &ExprId| gives(body, *e, expr);
    top == expr
        || match &body[top] {
            Expr::Block { tail, .. } => tail.iter().any(through),
            Expr::If { then_branch, else_branch, .. } => through(then_branch) || else_branch.iter().any(through),
            Expr::Match { arms, .. } => arms.iter().any(|arm| through(&arm.expr)),
            _ => false,
        }
}

fn is_zero(n: Int) -> bool {
    matches!(n, Int::Signed(0) | Int::Unsigned(0))
}

/// Of two numbers of one type: a literal is unsigned whatever its type is.
pub(super) fn ordering(l: Int, r: Int) -> Ordering {
    let with = |s: i128, u: u128| u128::try_from(s).map_or(Ordering::Less, |s| s.cmp(&u));
    match (l, r) {
        (Int::Signed(l), Int::Signed(r)) => l.cmp(&r),
        (Int::Unsigned(l), Int::Unsigned(r)) => l.cmp(&r),
        (Int::Signed(l), Int::Unsigned(r)) => with(l, r),
        (Int::Unsigned(l), Int::Signed(r)) => with(r, l).reverse(),
    }
}

/// The operand that an operator does nothing with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Neutral {
    Zero,
    One,
    /// All bits.
    Ones,
}

impl Neutral {
    /// Whether the literal `n` may be this, whatever its type is.
    pub(super) fn may_be(self, n: Int) -> bool {
        match (self, n) {
            (Neutral::Zero, n) => is_zero(n),
            (Neutral::One, n) => matches!(n, Int::Unsigned(1)),
            (Neutral::Ones, Int::Signed(n)) => n == -1,
            (Neutral::Ones, Int::Unsigned(n)) => n >= 0xff && n.checked_add(1).is_none_or(u128::is_power_of_two),
        }
    }
}

/// What `op` does nothing with, and whether that may be on its left too.
pub(super) fn sides(op: ArithOp) -> Option<(Neutral, bool)> {
    match op {
        ArithOp::Add | ArithOp::BitOr | ArithOp::BitXor => Some((Neutral::Zero, true)),
        ArithOp::Shl | ArithOp::Shr | ArithOp::Sub => Some((Neutral::Zero, false)),
        ArithOp::Mul => Some((Neutral::One, true)),
        ArithOp::Div => Some((Neutral::One, false)),
        ArithOp::BitAnd => Some((Neutral::Ones, true)),
        ArithOp::Rem => None,
    }
}

/// Whether the types may say that `expr` is `neutral`.
fn may_be(body: &ExpressionStore, mut expr: ExprId, neutral: Neutral) -> bool {
    while let Expr::Ref { expr: inner, .. } = body[expr] {
        expr = inner;
    }
    consts::literal(body, expr).map_or_else(|| consts::may_be_local(body, expr), |n| neutral.may_be(n))
}

fn may_be_identity(body: &ExpressionStore, op: ArithOp, left: ExprId, right: ExprId) -> bool {
    match sides(op) {
        Some((neutral, both)) => may_be(body, right, neutral) || (both && may_be(body, left, neutral)),
        None => match (consts::literal(body, left), consts::literal(body, right)) {
            (Some(Int::Unsigned(l)), Some(Int::Unsigned(r))) => l < r,
            _ => consts::may_be_local(body, left) && consts::may_be_local(body, right),
        },
    }
}

fn may_erase(body: &ExpressionStore, op: ArithOp, left: ExprId, right: ExprId) -> bool {
    match op {
        ArithOp::Mul | ArithOp::BitAnd => may_be(body, left, Neutral::Zero) || may_be(body, right, Neutral::Zero),
        ArithOp::Div => may_be(body, left, Neutral::Zero),
        _ => false,
    }
}

/// Clippy's `same_type_modulo_regions`.
pub(super) fn is_same(a: Ty<'_>, b: Ty<'_>) -> bool {
    let args = |a: GenericArgs<'_>, b: GenericArgs<'_>| {
        a.types().count() == b.types().count()
            && a.types().zip(b.types()).all(|(a, b)| is_same(a, b))
            && a.consts().zip(b.consts()).all(|(a, b)| format!("{a:?}") == format!("{b:?}"))
    };
    match (a.inner().internee, b.inner().internee) {
        (TyKind::Adt(one, of), TyKind::Adt(other, with)) => one == other && args(of, with),
        (TyKind::Ref(_, a, one), TyKind::Ref(_, b, other)) => one == other && is_same(a, b),
        (TyKind::Slice(a), TyKind::Slice(b)) => is_same(a, b),
        (TyKind::Tuple(a), TyKind::Tuple(b)) => a.len() == b.len() && a.iter().zip(b.iter()).all(|(a, b)| is_same(a, b)),
        (one, other) => format!("{one:?}") == format!("{other:?}"),
    }
}
