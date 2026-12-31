//! `out_of_bounds_indexing`: a constant index, or a constant end of a range, that is past the end of an array, by the rules of
//! clippy 1.100.1's `indexing_slicing.rs`.
//!
//! It looks at what a macro's definition writes too, but not at what clippy takes for a proc macro's. An end of a range has a place of its own, and
//! the levels are those of the whole index.

use super::bodies::is_unknown;
use super::constants::{Found, token_of};
use super::consts::{self, Consts, Int, No};
use super::disallowed::with_dollar;
use super::made::{Of, Seen};
use super::spans::{At, Expansion, expression, tokens};
use crate::Lint;
use ra_ap_hir_def::expr_store::ExpressionStore;
use ra_ap_hir_def::hir::{BinaryOp, BindingId, Expr, ExprId};
use ra_ap_hir_def::resolver::{HasResolver, ValueNs};
use ra_ap_hir_expand::InFile;
use ra_ap_hir_ty::next_solver::TyKind;
use ra_ap_syntax::ast::RangeItem;
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode, SyntaxToken, TextRange, ast};

pub(super) const LINT: Lint = Lint::OutOfBoundsIndexing;

const INDEX: &str = "index is out of bounds";
const RANGE: &str = "range is out of bounds";

/// What is between the brackets.
enum Index {
    One(ExprId),
    Range {
        start: Option<ExprId>,
        end: Option<ExprId>,
        /// `..=`
        is_closed: bool,
    },
}

/// What [`LINT`] says of the body `of`, if it is among `lints`.
pub(super) fn read(of: &Of<'_>, lints: &[Lint]) -> Found {
    let mut out = Found::default();
    if !lints.contains(&LINT) {
        return out;
    }
    for (id, expr) in of.body.exprs() {
        let Expr::Index { base, index } = *expr else { continue };
        let Some(node) = node_of(of, id) else { continue };
        let bracket = token_of(&node.value).and_then(|token| node.with_value(token).original_file_range_opt(of.db));
        out.looked_at.extend(bracket.map(|at| (at.file_id.file_id(of.db), at.range.start())));
        let index = Index::of(of, index);
        if !index.may_be_past_an_end(of) {
            continue;
        }
        out.inferred = true;
        let (at, message) = match outside(of, id, base, &index) {
            Ok(None) | Err(No::Constant) => continue,
            Ok(Some((at, message))) => (at, Some(message)),
            Err(No::Answer) => (id, None),
        };
        if !is_taken_for_a_proc_macro_s(of, &node) {
            let place = node_of(of, at).and_then(|node| place(of, &node));
            out.seen.push(Seen { lint: LINT, expr: Some(id), node, message: message.map(Into::into), since: 0, place });
        }
    }
    out
}

pub(super) fn node_of(of: &Of<'_>, expr: ExprId) -> Option<InFile<SyntaxNode>> {
    let source = of.map.expr_syntax(expr).ok()?;
    Some(source.map(|ptr| ptr.syntax_node_ptr().to_node(&source.file_id.parse_or_expand(of.db))))
}

/// Clippy's `is_from_proc_macro` for `node`, an index or a comparison: whether the text where rustc has it doesn't begin or end as it does. So it is for what
/// a proc macro wrote, and for a definition's `$name[9]` or `$name $index`, where the first is an `ident` and the other has the brackets.
pub(super) fn is_taken_for_a_proc_macro_s(of: &Of<'_>, node: &InFile<SyntaxNode>) -> bool {
    let Some(call) = node.file_id.macro_file() else { return false };
    // Clippy takes the text without the parentheses that it begins with.
    let first = tokens(&node.value).find(|token| token.kind() != SyntaxKind::L_PAREN);
    let (Some(first), Some(last)) = (first, tokens(&node.value).last()) else { return false };
    let within = Expansion { db: of.db, spans: of.spans, call };
    if [&first, &last].into_iter().any(|token| within.by_proc_macro(token).is_some()) {
        return true;
    }
    // One that it put at an argument.
    if [&first, &last].into_iter().all(|token| within.writer(token).is_none())
        && within.written_whole(&node.value).is_some_and(|at| !within.is_there(&node.value, at))
    {
        return true;
    }
    let is_a_definition_s = within.place(&node.value).is_some_and(|(_, by_definition)| by_definition);
    is_a_definition_s && (within.is_a_name(&first) || !within.is_by_definition(&last))
}

/// Where rustc has the expression `node`: without the attributes before it, and what a proc macro wrote at its call.
pub(super) fn place(of: &Of<'_>, node: &InFile<SyntaxNode>) -> Option<At> {
    let within = node.file_id.macro_file().map(|call| Expansion { db: of.db, spans: of.spans, call });
    if let Some(within) = &within
        && let Some(at) = tokens(&node.value).find_map(|token| within.by_proc_macro(&token))
    {
        return Some(at);
    }
    let ((file, range), _) = expression(of.db, of.spans, node)?;
    let written = |token: &SyntaxToken| match &within {
        Some(within) => within.written(token).1.start(),
        None => token.text_range().start(),
    };
    let is_attribute_s =
        |token: &SyntaxToken| token.parent_ancestors().take_while(|n| *n != node.value).any(|n| n.kind() == SyntaxKind::ATTR);
    let (first, own) = (tokens(&node.value).next()?, tokens(&node.value).find(|token| !is_attribute_s(token))?);
    let starts_with_one = first != own && written(&first) == range.start() && written(&own) < range.end();
    let start = if starts_with_one { written(&own) } else { range.start() };
    Some(with_dollar(of.db, (file, TextRange::new(start, range.end()))))
}

impl Index {
    fn of(of: &Of<'_>, index: ExprId) -> Index {
        // A `Range { start: 1, end: 2 }` is no range for clippy.
        let written = of.map.expr_syntax(index).ok().filter(|at| at.value.syntax_node_ptr().kind() == SyntaxKind::RANGE_EXPR);
        let Some(range) = written.and_then(|_| ast::RangeExpr::cast(node_of(of, index)?.value)) else { return Index::One(index) };
        let is_closed = range.op_kind() == Some(ast::RangeOp::Inclusive);
        let (start, end) = match &of.body[index] {
            Expr::RecordLit { fields, .. } => {
                let (starts, ends): (Vec<_>, Vec<_>) = fields.iter().partition(|field| field.name.as_str() == "start");
                (starts.first().map(|field| field.expr), ends.first().map(|field| field.expr))
            }
            Expr::Call { args, .. } => (args.first().copied(), args.get(1).copied()),
            _ => (None, None),
        };
        Index::Range { start, end, is_closed }
    }

    /// Whether the types may say that this is past an array's end. Most indices are variables, and need none.
    fn may_be_past_an_end(&self, of: &Of<'_>) -> bool {
        let is_zero = |e: ExprId| consts::literal(of.body, e) == Some(Int::Unsigned(0));
        match *self {
            // Clippy leaves a `const { .. }` to rustc.
            Index::One(e) => !matches!(of.body[e], Expr::Const(_)) && may_be_constant(of, e),
            Index::Range { start, end, is_closed } => {
                start.is_some_and(|e| !is_zero(e) && may_be_constant(of, e))
                    || end.is_some_and(|e| (is_closed || !is_zero(e)) && may_be_constant(of, e))
            }
        }
    }
}

/// Whether clippy may have a value for `expr`: it has none for what a variable is in.
fn may_be_constant(of: &Of<'_>, expr: ExprId) -> bool {
    consts::may_fold(of.body, expr) && !has_a_variable(of, of.body, expr)
}

/// The variable that `expr` is.
pub(super) fn variable(of: &Of<'_>, body: &ExpressionStore, expr: ExprId) -> Option<BindingId> {
    let Expr::Path(path) = &body[expr] else { return None };
    if path.segments().len() > 1 {
        return None;
    }
    let mut resolver = of.def.resolver(of.db);
    let _ = resolver.update_to_inner_scope(of.db, of.def, expr);
    match resolver.resolve_path_in_value_ns_fully(of.db, path, body.expr_path_hygiene(expr)) {
        Some(ValueNs::LocalBinding(variable)) => Some(variable),
        _ => None,
    }
}

pub(super) fn has_a_variable(of: &Of<'_>, body: &ExpressionStore, expr: ExprId) -> bool {
    match &body[expr] {
        Expr::Path(_) => variable(of, body, expr).is_some(),
        Expr::Tuple { exprs } => exprs.iter().any(|e| has_a_variable(of, body, *e)),
        Expr::UnaryOp { expr, .. } | Expr::Field { expr, .. } | Expr::Ref { expr, .. } | Expr::Index { base: expr, .. } => {
            has_a_variable(of, body, *expr)
        }
        // `false && x` has a value.
        Expr::BinaryOp { lhs, rhs, op: Some(BinaryOp::ArithOp(_)) } => [lhs, rhs].into_iter().any(|e| has_a_variable(of, body, *e)),
        _ => false,
    }
}

/// What of the index `id` into `base` is past the end, and what clippy says of it.
fn outside(of: &Of<'_>, id: ExprId, base: ExprId, index: &Index) -> Result<Option<(ExprId, &'static str)>, No> {
    let infer = of.infer(id).ok_or(No::Answer)?;
    let ty = infer.expr_ty(base).strip_references();
    let length = match ty.inner().internee {
        TyKind::Array(_, length) => consts::length(of.db, length)?,
        _ if is_unknown(ty) => return Err(No::Answer),
        _ => return Ok(None),
    };
    let consts = Consts::new(of.db, of.def, (of.body, of.map), infer);
    let value = |e: ExprId| match consts.int(e) {
        Ok(Int::Unsigned(n)) => Ok(Some(n)),
        Ok(Int::Signed(_)) | Err(No::Constant) => Ok(None),
        Err(No::Answer) => Err(No::Answer),
    };
    match *index {
        Index::One(e) => {
            let Some(n) = value(e)? else { return Ok(None) };
            let ty = infer.expr_ty(e);
            match ty.inner().internee {
                TyKind::Uint(int) if int.bit_width().is_none() => Ok((n >= length).then_some((id, INDEX))),
                _ if is_unknown(ty) => Err(No::Answer),
                _ => Ok(None),
            }
        }
        Index::Range { start, end, is_closed } => {
            let is_past = |e: ExprId, more: u128| Ok(value(e)?.is_some_and(|n| n.saturating_add(more) > length));
            for (e, more) in [(start, 0), (end, u128::from(is_closed))] {
                if let Some(e) = e
                    && is_past(e, more)?
                {
                    return Ok(Some((e, RANGE)));
                }
            }
            Ok(None)
        }
    }
}
