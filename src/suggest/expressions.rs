//! The suggestions on expressions, patterns and types.

use super::{At, Suggestion, edit, insert, sure};
use crate::Lint;
use crate::source::head_start;
use ra_ap_syntax::ast::{self, AstNode, HasName};
use ra_ap_syntax::{SyntaxNode, TextRange};

/// `(a)` as `a`.
pub(super) fn without_parens(at: &At<'_>, help: &'static str) -> Option<Suggestion> {
    let outer = at.outermost::<ast::ParenExpr>()?;
    let mut inner = outer.expr()?;
    if help == "try" {
        // A literal, which all of the parentheses go from.
        while let ast::Expr::ParenExpr(p) = &inner {
            inner = p.expr()?;
        }
    }
    sure(help, vec![edit(outer.syntax().text_range(), at.source(inner.syntax().text_range()))])
}

/// `let a: _ = b`.
pub(super) fn underscore_type(at: &At<'_>) -> Option<Suggestion> {
    let stmt = at.outermost::<ast::LetStmt>()?;
    let range = TextRange::new(stmt.colon_token()?.text_range().start(), stmt.ty()?.syntax().text_range().end());
    sure("remove the explicit type `_` declaration", vec![edit(at.with_leading_space(range), "")])
}

/// `self: &mut Self` as `&mut self`.
pub(super) fn self_type(at: &At<'_>) -> Option<Suggestion> {
    let param = at.outermost::<ast::SelfParam>()?;
    let (ty, name) = (param.ty()?, param.name()?);
    let mut edits = vec![edit(TextRange::new(name.syntax().text_range().end(), ty.syntax().text_range().end()), "")];
    if let ast::Type::RefType(r) = &ty {
        let lifetime = r.lifetime().map_or_else(String::new, |l| format!("{} ", l.syntax().text()));
        let mutable = if r.mut_token().is_some() { "mut " } else { "" };
        edits.push(insert(at.start, &format!("&{lifetime}{mutable}")));
    }
    sure("remove the type", edits)
}

/// `a << 1 + 2` as `a << (1 + 2)`, and `|| a.b()` as `(|| a).b()`.
pub(super) fn precedence(at: &At<'_>) -> Option<Suggestion> {
    if let Some(call) = ast::MethodCallExpr::cast(at.node.clone()) {
        let ast::Expr::ClosureExpr(closure) = call.receiver()? else { return None };
        let end = closure.body()?.syntax().text_range().end();
        return sure("consider parenthesizing the closure", vec![insert(head_start(closure.syntax()), "("), insert(end, ")")]);
    }
    let whole = ast::BinExpr::cast(at.node.clone())?;
    let binds = |e: &ast::Expr| matches!(e, ast::Expr::BinExpr(b) if is_tighter(b, &whole));
    let side = |e: ast::Expr| {
        let text = at.source(e.syntax().text_range());
        if binds(&e) { format!("({text})") } else { text.to_string() }
    };
    let new = format!("{} {} {}", side(whole.lhs()?), whole.op_token()?.text(), side(whole.rhs()?));
    // Its attributes would be what it starts with.
    let range = whole.syntax().text_range();
    (range.start() == at.start).then(|| sure("consider parenthesizing your expression", vec![edit(range, new)]))?
}

/// Whether `side`, an operand of `whole`, is one that clippy puts in parentheses there: arithmetic, or a shift where `whole` isn't one.
fn is_tighter(side: &ast::BinExpr, whole: &ast::BinExpr) -> bool {
    use ast::{ArithOp as A, BinaryOp::ArithOp};
    let is_shift = |op| matches!(op, Some(ArithOp(A::Shl | A::Shr)));
    match side.op_kind() {
        Some(ArithOp(A::Add | A::Sub | A::Mul | A::Div | A::Rem)) => true,
        op => is_shift(op) && !is_shift(whole.op_kind()),
    }
}

/// `a @ _` and `[a @ ..]` as `a`.
pub(super) fn binding(at: &At<'_>, lint: Lint) -> Option<Suggestion> {
    let (range, pat, help) = if lint == Lint::RedundantPattern {
        let pat = ast::IdentPat::cast(at.node.clone())?;
        (pat.syntax().text_range(), pat, "try")
    } else {
        let slice = ast::SlicePat::cast(at.node.clone())?;
        let Some(ast::Pat::IdentPat(pat)) = slice.pats().next() else { return None };
        (slice.syntax().text_range(), pat, "this is better represented with just the binding")
    };
    let name = pat.name()?;
    // Clippy writes `r#type @ _` as `type`, which isn't Rust.
    if lint == Lint::RedundantPattern && name.text().starts_with("r#") {
        return None;
    }
    let by_ref = if pat.ref_token().is_some() { "ref " } else { "" };
    let mutable = if pat.mut_token().is_some() { "mut " } else { "" };
    sure(help, vec![edit(range, format!("{by_ref}{mutable}{}", name.text()))])
}

/// `S { a: a }` as `S { a }`.
pub(super) fn field_name(at: &At<'_>) -> Option<Suggestion> {
    let field = at.outermost::<ast::RecordExprField>()?;
    let range = TextRange::new(at.start, field.syntax().text_range().end());
    sure("replace it with", vec![edit(range, field.name_ref()?.text().to_string())])
}

/// `&'static str` as `&str`: the finding is at the lifetime, and the edit is on the whole type.
pub(super) fn static_lifetime(at: &At<'_>) -> Option<Suggestion> {
    let ty = at.token()?.parent_ancestors().find_map(ast::RefType::cast)?;
    let mutable = if ty.mut_token().is_some() { "mut " } else { "" };
    let new = format!("&{mutable}{}", at.source(ty.ty()?.syntax().text_range()));
    sure("consider removing `'static`", vec![edit(ty.syntax().text_range(), new)])
}

/// `(a, _, ..)` as `(a, ..)`.
pub(super) fn wildcards(at: &At<'_>) -> Option<Suggestion> {
    let is_wild = |p: &ast::Pat| matches!(p, ast::Pat::WildcardPat(_));
    let start_of = |n: &SyntaxNode| n.text_range().start();
    let (range, count) = if let Some(pat) = ast::RecordPat::cast(at.node.clone()) {
        let list = pat.record_pat_field_list()?;
        let count = list.fields().filter(|f| start_of(f.syntax()) >= at.start).count();
        (TextRange::new(at.start, start_of(list.rest_pat()?.syntax())), count)
    } else {
        let fields: Vec<ast::Pat> = match ast::Pat::cast(at.node.clone())? {
            ast::Pat::TuplePat(p) => p.fields().collect(),
            ast::Pat::TupleStructPat(p) => p.fields().collect(),
            _ => return None,
        };
        let rest = fields.iter().position(|p| matches!(p, ast::Pat::RestPat(_)))?;
        let after = fields[rest].syntax().text_range().end();
        if at.start == after {
            let wild = fields[rest + 1..].iter().take_while(|p| is_wild(p));
            let (count, last) = wild.enumerate().last()?;
            (TextRange::new(after, last.syntax().text_range().end()), count + 1)
        } else {
            let count = fields[..rest].iter().filter(|p| start_of(p.syntax()) >= at.start).count();
            (TextRange::new(at.start, start_of(fields[rest].syntax())), count)
        }
    };
    sure(if count == 1 { "remove it" } else { "remove them" }, vec![edit(range, "")])
}

/// `Some(1) | Some(2)` as `Some(1 | 2)`.
pub(super) fn nested_or_pattern(at: &At<'_>) -> Option<Suggestion> {
    let (range, new) = crate::syntax::branches::nested_or_pattern(at.node)?;
    (range.start() == at.start).then(|| sure("nest the patterns", vec![edit(range, new)]))?
}
