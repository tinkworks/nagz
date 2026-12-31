//! `needless_borrowed_reference`, `manual_range_patterns` and `infallible_destructuring_match`.

use super::{Sink, peel_parens};
use crate::Lint;
use crate::source::head_start;
use crate::work::counted;
use ra_ap_syntax::ast::{self, HasGenericArgs, HasName, RangeItem, RangeOp};
use ra_ap_syntax::{AstNode, SyntaxNode};

/// HIR has no parentheses in patterns.
pub(super) fn peel_pat(mut pat: ast::Pat) -> ast::Pat {
    while let ast::Pat::ParenPat(p) = &pat {
        let Some(inner) = p.pat() else { break };
        pat = inner;
    }
    pat
}

/// Is `pat` the name of a binding? Without names resolved, a name that starts with a capital letter is taken for a
/// constant, a unit struct or a variant, as the style of Rust has it.
pub(super) fn is_binding(pat: &ast::IdentPat) -> bool {
    pat.ref_token().is_some()
        || pat.mut_token().is_some()
        || pat.pat().is_some()
        || pat.name().is_some_and(|n| !n.text().starts_with(|c: char| c.is_uppercase()))
}

/// `ref name`, which is `BindingMode::REF` with no sub-pattern.
fn is_ref_binding(pat: &ast::Pat) -> bool {
    matches!(pat, ast::Pat::IdentPat(i) if i.ref_token().is_some() && i.mut_token().is_none() && i.pat().is_none())
}

/// The patterns of a pattern list, with no `..` of a tuple's or a slice's.
fn without_rest(pats: impl Iterator<Item = ast::Pat>) -> Vec<ast::Pat> {
    pats.map(peel_pat).filter(|p| !matches!(p, ast::Pat::RestPat(_))).collect()
}

pub(super) fn needless_borrowed_reference(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(ast::Pat::RefPat(reference)) = ast::Pat::cast(node.clone()) else { return };
    if reference.mut_token().is_some() {
        return;
    }
    // A pattern in an or-pattern needs the same binding mode in each arm. This looks through the patterns above it
    // and no further: a field of a struct pattern is not a pattern in HIR.
    let mut above = node.parent();
    while let Some(parent) = above.filter(|p| ast::Pat::can_cast(p.kind())) {
        if ast::OrPat::can_cast(parent.kind()) {
            return;
        }
        above = parent.parent();
    }
    let Some(inner) = reference.pat().map(peel_pat) else { return };
    let at = head_start(node);
    let message = match &inner {
        ast::Pat::IdentPat(_) if is_ref_binding(&inner) => "this pattern takes a reference on something that is being dereferenced",
        ast::Pat::SlicePat(slice) => {
            let mut pats = slice.pats();
            let all: Vec<_> = pats.by_ref().map(peel_pat).collect();
            // The middle is `..` or nothing, not `rest @ ..`.
            if all.iter().any(|p| matches!(p, ast::Pat::IdentPat(i) if matches!(i.pat(), Some(ast::Pat::RestPat(_))))) {
                return;
            }
            let elements = without_rest(all.into_iter());
            if !every_field_takes_a_reference(&elements) {
                return;
            }
            "dereferencing a slice pattern where every element takes a reference"
        }
        ast::Pat::TuplePat(tuple) => {
            if !every_field_takes_a_reference(&without_rest(tuple.fields())) {
                return;
            }
            "dereferencing a tuple pattern where every element takes a reference"
        }
        ast::Pat::TupleStructPat(tuple) => {
            if !every_field_takes_a_reference(&without_rest(tuple.fields())) {
                return;
            }
            "dereferencing a tuple pattern where every element takes a reference"
        }
        ast::Pat::RecordPat(record) => {
            let Some(list) = record.record_pat_field_list() else { return };
            let fields: Vec<_> = list.fields().filter_map(|f| f.pat()).map(peel_pat).collect();
            if fields.len() != list.fields().count() || !every_field_takes_a_reference(&fields) {
                return;
            }
            "dereferencing a struct pattern where every field's pattern takes a reference"
        }
        _ => return,
    };
    sink(Lint::NeedlessBorrowedReference, node, at, message.into());
}

/// Each is `ref name` or `_`, and one at least is `ref name`.
fn every_field_takes_a_reference(pats: &[ast::Pat]) -> bool {
    pats.iter().all(|p| is_ref_binding(p) || matches!(p, ast::Pat::WildcardPat(_))) && pats.iter().any(is_ref_binding)
}

/// An integer in a pattern: `-3`, or `7u8`, which is what clippy's `Num::new` takes. Not a number: a character or
/// anything with a name.
pub(crate) fn number(pat: &ast::Pat) -> Option<i128> {
    let ast::Pat::LiteralPat(literal) = pat else { return None };
    // Of the characters and bytes clippy takes the ASCII letters and digits alone: `'<'..='>'` says little.
    let readable = |c: char| c.is_ascii_alphanumeric().then_some(i128::from(u32::from(c)));
    let value = match literal.literal()?.kind() {
        ast::LiteralKind::IntNumber(int) => i128::try_from(int.value().ok()?).ok()?,
        ast::LiteralKind::Char(c) => readable(c.value().ok()?)?,
        ast::LiteralKind::Byte(b) => readable(char::from(b.value().ok()?))?,
        _ => return None,
    };
    Some(if literal.minus_token().is_some() { -value } else { value })
}

pub(super) fn manual_range_patterns(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(or) = ast::OrPat::cast(node.clone()) else { return };
    let pats: Vec<_> = or.pats().map(peel_pat).collect();
    let is_range = |p: &ast::Pat| matches!(p, ast::Pat::RangePat(_));
    // `1 | 2` is as it should be, and so is a single range with one number.
    if !(pats.len() >= 3 || (pats.len() > 1 && pats.iter().any(is_range))) {
        return;
    }
    // The intervals the alternatives cover, each from its first to its last number.
    let mut covered = Vec::with_capacity(pats.len());
    for pat in counted(pats.iter()) {
        if let Some(n) = number(pat) {
            covered.push((n, n));
        } else if let ast::Pat::RangePat(range) = pat
            && let (Some(start), Some(end)) = (range.start(), range.end())
            && let (Some(start), Some(end)) = (number(&start), number(&end))
        {
            let end = if range.op_kind() == Some(RangeOp::Exclusive) { end - 1 } else { end };
            covered.push((start, end));
        } else {
            return;
        }
    }
    let (min, max) = covered.iter().fold((i128::MAX, i128::MIN), |(lo, hi), &(a, b)| (lo.min(a), hi.max(b)));
    covered.sort_unstable();
    // `min..=max` has no gap if each interval starts at or before the end of those before it, plus one.
    let mut reached = min;
    for (from, to) in counted(covered.into_iter()) {
        if from > reached {
            return;
        }
        reached = reached.max(to.saturating_add(1));
    }
    if reached <= max {
        return;
    }
    sink(Lint::ManualRangePatterns, node, head_start(node), "this OR pattern can be rewritten using a range".into());
}

/// `let x = match target { Variant(binding) => binding };`
pub(super) fn infallible_destructuring_match(node: &SyntaxNode, sink: &mut Sink<'_>) {
    if fires(node) {
        sink(
            Lint::InfallibleDestructuringMatch,
            node,
            head_start(node),
            "you seem to be trying to use `match` to destructure a single infallible pattern".into(),
        );
    }
}

fn fires(node: &SyntaxNode) -> bool {
    let Some(stmt) = ast::LetStmt::cast(node.clone()) else { return false };
    if stmt.let_else().is_some() {
        return false;
    }
    let Some(ast::Expr::MatchExpr(matched)) = stmt.initializer().map(peel_parens) else { return false };
    let Some(arms) = matched.match_arm_list() else { return false };
    let mut arms = arms.arms();
    let (Some(arm), None) = (arms.next(), arms.next()) else { return false };
    if arm.guard().is_some() {
        return false;
    }
    let Some(ast::Pat::TupleStructPat(variant)) = arm.pat().map(peel_pat) else { return false };
    // `Self::Variant` is a path relative to a type, and so is a qualified one; `Self(x)` is a constructor.
    let Some(path) = variant.path() else { return false };
    if path.syntax().first_token().is_some_and(|t| t.text() == "<" || (t.text() == "Self" && path.qualifier().is_some())) {
        return false;
    }
    let fields: Vec<_> = variant.fields().filter(|f| !matches!(f, ast::Pat::RestPat(_))).collect();
    let [field] = fields.as_slice() else { return false };
    let mut field = peel_pat(field.clone());
    while let ast::Pat::RefPat(r) = &field {
        let Some(inner) = r.pat() else { return false };
        field = peel_pat(inner);
    }
    let ast::Pat::IdentPat(binding) = field else { return false };
    if !is_binding(&binding) {
        return false;
    }
    let Some(name) = binding.name() else { return false };
    let Some(body) = arm.expr() else { return false };
    peel_blocks(body).is_some_and(|e| matches!(e, ast::Expr::PathExpr(p) if is_the_name(&p, name.text())))
}

/// A one-segment path of that name.
fn is_the_name(path: &ast::PathExpr, name: &str) -> bool {
    path.path().is_some_and(|p| {
        p.qualifier().is_none() && p.segment().is_some_and(|s| s.generic_arg_list().is_none() && s.syntax().text() == name)
    })
}

/// clippy's `peel_blocks`: the expression of a block that has nothing else, and that isn't `unsafe`.
pub(crate) fn peel_blocks(mut e: ast::Expr) -> Option<ast::Expr> {
    loop {
        e = peel_parens(e);
        let ast::Expr::BlockExpr(block) = &e else { return Some(e) };
        if !super::is_plain(block) {
            return Some(e);
        }
        let list = block.stmt_list()?;
        match (list.statements().next(), list.tail_expr()) {
            (None, Some(tail)) => e = tail,
            _ => return Some(e),
        }
    }
}
