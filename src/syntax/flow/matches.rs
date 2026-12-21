//! `match_single_binding`: a `match` with one arm that can't fail, which could be a `let`.

use super::imports::Lazy;
use super::patterns::{is_binding, peel_pat};
use super::{DEEPEST, Sink, peel_parens};
use crate::Lint;
use crate::source::head_start;
use ra_ap_syntax::ast::{self, HasArgList, HasAttrs, HasName};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Refutable {
    No,
    Yes,
    /// What a name is, or the type of a slice, would say.
    Unknown,
}

/// clippy's `is_refutable`, as far as syntax tells: a struct's pattern is irrefutable if the file has the struct.
/// An array's pattern is irrefutable if its elements are, but a slice's is not, and no type says which it is: the value
/// it is matched with does, if it is written out.
fn is_refutable(pat: &ast::Pat, value: &ast::Expr, node: &SyntaxNode, imports: &Lazy<'_>) -> Refutable {
    refutable_inside(pat, Some(value), node, imports, 0)
}

fn refutable_inside(pat: &ast::Pat, value: Option<&ast::Expr>, node: &SyntaxNode, imports: &Lazy<'_>, depth: usize) -> Refutable {
    use Refutable::{No, Unknown, Yes};
    if depth >= DEEPEST {
        return Unknown;
    }
    // What the value, if it is written out, has where the pattern has its parts.
    let value = value.map(|v| peel_parens(v.clone()));
    let all = |pats: Vec<ast::Pat>, values: Vec<Option<ast::Expr>>| {
        let mut out = No;
        for (i, p) in pats.into_iter().enumerate() {
            match refutable_inside(&p, values.get(i).and_then(Option::as_ref), node, imports, depth + 1) {
                Yes => return Yes,
                Unknown => out = Unknown,
                No => {}
            }
        }
        out
    };
    // A path that is a struct's, which has no other variants: a name of the file.
    let struct_path = |path: Option<ast::Path>| match path.as_ref().and_then(super::calls::segments) {
        Some(names) => imports.get().is_struct_path(node, &names),
        None => false,
    };
    let none = |n: usize| vec![None; n];
    match peel_pat(pat.clone()) {
        ast::Pat::WildcardPat(_) | ast::Pat::RestPat(_) => No,
        ast::Pat::IdentPat(i) => {
            if is_binding(&i) {
                i.pat().map_or(No, |p| refutable_inside(&p, value.as_ref(), node, imports, depth + 1))
            } else {
                Unknown
            }
        }
        ast::Pat::RefPat(r) => {
            let inner = match &value {
                Some(ast::Expr::RefExpr(v)) => v.expr(),
                _ => None,
            };
            r.pat().map_or(Unknown, |p| refutable_inside(&p, inner.as_ref(), node, imports, depth + 1))
        }
        ast::Pat::TuplePat(t) => {
            let fields: Vec<_> = t.fields().collect();
            let values = match &value {
                Some(ast::Expr::TupleExpr(v)) if !fields.iter().any(|f| matches!(f, ast::Pat::RestPat(_))) => {
                    v.fields().map(Some).collect()
                }
                _ => none(fields.len()),
            };
            all(fields, values)
        }
        // An array, where the value is an array that is written out, or a reference to one.
        ast::Pat::SlicePat(s) => {
            let mut value = value;
            while let Some(ast::Expr::RefExpr(r)) = &value {
                value = r.expr().map(peel_parens);
            }
            let pats: Vec<_> = s.pats().collect();
            match value {
                Some(ast::Expr::ArrayExpr(_)) => all(pats, Vec::new()),
                _ => Unknown,
            }
        }
        ast::Pat::OrPat(o) => {
            let pats: Vec<_> = o.pats().collect();
            let n = pats.len();
            all(pats, vec![value.clone(); n])
        }
        ast::Pat::RecordPat(r) => {
            if !struct_path(r.path()) {
                return Unknown;
            }
            let pats: Vec<_> = r.record_pat_field_list().into_iter().flat_map(|l| l.fields()).filter_map(|f| f.pat()).collect();
            let n = pats.len();
            all(pats, none(n))
        }
        ast::Pat::TupleStructPat(t) => {
            if !struct_path(t.path()) {
                return Unknown;
            }
            let fields: Vec<_> = t.fields().collect();
            let n = fields.len();
            all(fields, none(n))
        }
        ast::Pat::LiteralPat(_) | ast::Pat::RangePat(_) | ast::Pat::ConstBlockPat(_) => Yes,
        _ => Unknown,
    }
}

/// Can the scrutinee have a side effect, as `Expr::can_have_side_effects` of rustc has it?
fn can_have_side_effects(e: &ast::Expr) -> bool {
    side_effects_inside(e, 0)
}

fn side_effects_inside(e: &ast::Expr, depth: usize) -> bool {
    use ast::Expr as E;
    if depth >= DEEPEST {
        return true;
    }
    let any = |es: &mut dyn Iterator<Item = ast::Expr>| {
        for x in es {
            if side_effects_inside(&x, depth + 1) {
                return true;
            }
        }
        false
    };
    match peel_parens(e.clone()) {
        E::PathExpr(_) | E::Literal(_) => false,
        E::PrefixExpr(p) => p.expr().is_some_and(|x| side_effects_inside(&x, depth + 1)),
        E::FieldExpr(f) => f.expr().is_some_and(|x| side_effects_inside(&x, depth + 1)),
        E::IndexExpr(i) => i.base().is_some_and(|x| side_effects_inside(&x, depth + 1)),
        E::RefExpr(r) => r.expr().is_some_and(|x| side_effects_inside(&x, depth + 1)),
        E::CastExpr(c) => c.expr().is_some_and(|x| side_effects_inside(&x, depth + 1)),
        E::BinExpr(b) => {
            b.lhs().is_some_and(|x| side_effects_inside(&x, depth + 1)) || b.rhs().is_some_and(|x| side_effects_inside(&x, depth + 1))
        }
        E::TupleExpr(t) => any(&mut t.fields()),
        E::ArrayExpr(a) => match a.kind() {
            ast::ArrayExprKind::ElementList(mut l) => any(&mut l),
            ast::ArrayExprKind::Repeat { initializer, .. } => initializer.is_some_and(|x| side_effects_inside(&x, depth + 1)),
        },
        E::RecordExpr(r) => {
            let list = r.record_expr_field_list();
            list.as_ref().is_some_and(|l| {
                l.fields().filter_map(|f| f.expr()).any(|x| side_effects_inside(&x, depth + 1))
                    || l.spread().is_some_and(|x| side_effects_inside(&x, depth + 1))
            })
        }
        // A call of a constructor, by the look of its name.
        E::CallExpr(c) => {
            let ctor = matches!(c.expr().map(peel_parens), Some(E::PathExpr(p)) if p.path().and_then(|p| p.segment()).and_then(|s| s.name_ref()).is_some_and(|n| n.text().starts_with(|ch: char| ch.is_uppercase())));
            !ctor || c.arg_list().is_some_and(|a| any(&mut a.args()))
        }
        _ => true,
    }
}

/// The scrutinee of a pattern that is the same as the expression it is matched with: `match (a, b) { (a, b) => .. }`.
fn is_identity(pat: &ast::Pat, expr: &ast::Expr) -> bool {
    identity_inside(pat, expr, 0)
}

fn identity_inside(pat: &ast::Pat, expr: &ast::Expr, depth: usize) -> bool {
    if depth >= DEEPEST {
        return false;
    }
    let (pat, expr) = (peel_pat(pat.clone()), peel_parens(expr.clone()));
    match (&pat, &expr) {
        (ast::Pat::IdentPat(i), ast::Expr::PathExpr(p)) => {
            i.ref_token().is_none()
                && is_binding(i)
                && i.name().zip(p.path()).is_some_and(|(n, path)| path.qualifier().is_none() && path.syntax().text() == n.text())
        }
        (ast::Pat::TuplePat(t), ast::Expr::TupleExpr(e)) => {
            let (fields, values): (Vec<_>, Vec<_>) = (t.fields().collect(), e.fields().collect());
            !fields.iter().any(|f| matches!(f, ast::Pat::RestPat(_)))
                && fields.len() == values.len()
                && fields.iter().zip(&values).all(|(p, e)| identity_inside(p, e, depth + 1))
        }
        (ast::Pat::SlicePat(s), ast::Expr::ArrayExpr(a)) => {
            let ast::ArrayExprKind::ElementList(values) = a.kind() else { return false };
            let (fields, values): (Vec<_>, Vec<_>) = (s.pats().collect(), values.collect());
            !fields.iter().any(|f| matches!(f, ast::Pat::RestPat(_)))
                && fields.len() == values.len()
                && fields.iter().zip(&values).all(|(p, e)| identity_inside(p, e, depth + 1))
        }
        (ast::Pat::TupleStructPat(t), ast::Expr::CallExpr(c)) => {
            let (fields, values): (Vec<_>, Vec<_>) = (t.fields().collect(), c.arg_list().map_or_else(Vec::new, |a| a.args().collect()));
            let same_path = matches!((t.path(), c.expr().map(peel_parens)), (Some(p), Some(ast::Expr::PathExpr(e))) if e.path().is_some_and(|q| q.syntax().text() == p.syntax().text()));
            same_path
                && !fields.iter().any(|f| matches!(f, ast::Pat::RestPat(_)))
                && fields.len() == values.len()
                && fields.iter().zip(&values).all(|(p, e)| identity_inside(p, e, depth + 1))
        }
        _ => false,
    }
}

pub(super) fn match_single_binding(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(m) = ast::MatchExpr::cast(node.clone()) else { return };
    let (Some(scrutinee), Some(list)) = (m.expr(), m.match_arm_list()) else { return };
    let mut arms = list.arms();
    let (Some(arm), None) = (arms.next(), arms.next()) else { return };
    let Some(pat) = arm.pat() else { return };
    // A `cfg` on an arm, which may leave none.
    if list.arms().any(|a| a.attrs().any(|at| at.simple_name().is_some_and(|n| n == "cfg"))) {
        return;
    }
    let imports = Lazy::new(node);
    if is_refutable(&pat, &scrutinee, node, &imports) != Refutable::No {
        return;
    }
    // Where the lint is: what the match is the value of.
    let mut parent = node.clone();
    while let Some(p) = parent.parent().filter(|p| p.kind() == SyntaxKind::PAREN_EXPR) {
        parent = p;
    }
    let above = parent.parent();
    // The patterns clippy has something to say of: a binding, a tuple, a struct and `_`.
    match peel_pat(pat.clone()) {
        ast::Pat::IdentPat(ref i) if is_binding(i) => {}
        ast::Pat::TuplePat(_) | ast::Pat::RecordPat(_) | ast::Pat::WildcardPat(_) => {}
        _ => return,
    }
    let wild = matches!(peel_pat(pat.clone()), ast::Pat::WildcardPat(_));
    if wild {
        let message = if can_have_side_effects(&scrutinee) {
            "this match could be replaced by its scrutinee and body"
        } else {
            "this match could be replaced by its body itself"
        };
        sink(Lint::MatchSingleBinding, node, head_start(node), message.into());
        return;
    }
    match above {
        Some(a) if ast::LetStmt::can_cast(a.kind()) => {
            sink(Lint::MatchSingleBinding, node, head_start(&a), "this match could be written as a `let` statement".into());
        }
        Some(a) if ast::BinExpr::cast(a.clone()).is_some_and(|b| b.op_kind() == Some(ast::BinaryOp::Assignment { op: None })) => {
            sink(Lint::MatchSingleBinding, node, head_start(&a), "this assignment could be simplified".into());
        }
        _ if is_identity(&pat, &scrutinee) => {
            sink(Lint::MatchSingleBinding, node, head_start(node), "this match could be replaced by its body itself".into());
        }
        _ => sink(Lint::MatchSingleBinding, node, head_start(node), "this match could be written as a `let` statement".into()),
    }
}
