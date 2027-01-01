//! `almost_complete_range`, `redundant_at_rest_pattern`, `redundant_pattern` and `unneeded_wildcard_pattern`.

use super::idioms::around;
use super::{Place, Sink, bare};
use crate::source::{head_start, own_attrs, predicate};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, HasName, RangeItem, RangeOp};
use ra_ap_syntax::{AstNode, SyntaxNode, TextSize};

pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    match ast::Pat::cast(node.clone()) {
        Some(ast::Pat::IdentPat(p)) => {
            if let (Some(ast::Pat::WildcardPat(_)), Some(name)) = (p.pat(), p.name()) {
                let name = bare(name.text());
                let message = format!("the `{name} @ _` pattern can be written as just `{name}`");
                sink(Lint::RedundantPattern, node, head_start(node), message.into());
            }
        }
        Some(ast::Pat::SlicePat(p)) => {
            let mut pats = p.pats();
            if let (Some(ast::Pat::IdentPat(one)), None) = (pats.next(), pats.next())
                && matches!(one.pat(), Some(ast::Pat::RestPat(_)))
            {
                let message = "using a rest pattern to bind an entire slice to a local";
                sink(Lint::RedundantAtRestPattern, node, head_start(node), message.into());
            }
        }
        Some(ast::Pat::TuplePat(p)) => beside_the_rest(node, &p.fields().collect::<Vec<_>>(), sink),
        Some(ast::Pat::TupleStructPat(p)) => beside_the_rest(node, &p.fields().collect::<Vec<_>>(), sink),
        Some(ast::Pat::RecordPat(p)) => {
            let Some(fields) = p.record_pat_field_list().filter(|l| l.rest_pat().is_some()) else { return };
            let fields: Vec<_> = fields.fields().collect();
            let wild = |f: &&ast::RecordPatField| matches!(f.pat(), Some(ast::Pat::WildcardPat(_)));
            let count = fields.iter().rev().take_while(wild).count();
            if let Some(first) = fields.len().checked_sub(count).and_then(|at| fields.get(at))
                && !is_rest_disallowed(node, config, outside)
            {
                unneeded(node, count, first.syntax().text_range().start(), sink);
            }
        }
        _ => {}
    }
}

/// Is `rest_pattern_accessible_field` on at `node`, a pattern? It asks for the `_`s that `unneeded_wildcard_pattern` would take out.
fn is_rest_disallowed(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>) -> bool {
    let attrs: Vec<String> = around(node, outside).iter().rev().flat_map(own_attrs).collect();
    let cfgs: Vec<&str> = attrs.iter().filter_map(|a| predicate(a)).collect();
    !config.allows_lint(Lint::RestPatternAccessibleField, false, &cfgs, attrs.iter().map(String::as_str))
}

/// `_`s next to a tuple's `..`.
fn beside_the_rest(node: &SyntaxNode, fields: &[ast::Pat], sink: &mut Sink<'_>) {
    let Some(rest) = fields.iter().position(|p| matches!(p, ast::Pat::RestPat(_))) else { return };
    let wild = |p: &&ast::Pat| matches!(p, ast::Pat::WildcardPat(_));
    let left = fields[..rest].iter().rev().take_while(wild).count();
    if left > 0 {
        unneeded(node, left, fields[rest - left].syntax().text_range().start(), sink);
    }
    let right = fields[rest + 1..].iter().take_while(wild).count();
    if right > 0 {
        unneeded(node, right, fields[rest].syntax().text_range().end(), sink);
    }
}

fn unneeded(node: &SyntaxNode, count: usize, at: TextSize, sink: &mut Sink<'_>) {
    let message = if count == 1 {
        "this pattern is unneeded as the `..` pattern can match that element"
    } else {
        "these patterns are unneeded as the `..` pattern can match those elements"
    };
    sink(Lint::UnneededWildcardPattern, node, at, message.into());
}

/// A character or a byte, perhaps in parentheses.
fn character(expr: Option<ast::Expr>) -> Option<char> {
    let mut expr = expr?;
    while let ast::Expr::ParenExpr(inner) = expr {
        expr = inner.expr()?;
    }
    let ast::Expr::Literal(literal) = expr else { return None };
    match literal.kind() {
        ast::LiteralKind::Char(c) => c.value().ok(),
        ast::LiteralKind::Byte(b) => b.value().ok().map(char::from),
        _ => None,
    }
}

pub(super) fn almost_complete_range(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let literal = |p: Option<ast::Pat>| match p {
        Some(ast::Pat::LiteralPat(p)) => p.literal().map(ast::Expr::Literal),
        _ => None,
    };
    let (op, start, end) = if let Some(e) = ast::RangeExpr::cast(node.clone()) {
        (e.op_kind(), e.start(), e.end())
    } else if let Some(p) = ast::RangePat::cast(node.clone()) {
        (p.op_kind(), literal(p.start()), literal(p.end()))
    } else {
        return;
    };
    if op == Some(RangeOp::Exclusive)
        && let (Some(start), Some(end)) = (character(start), character(end))
        && matches!((start, end), ('a', 'z') | ('A', 'Z') | ('0', '9'))
    {
        sink(Lint::AlmostCompleteRange, node, head_start(node), "almost complete ascii range".into());
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::found;
    use crate::Lint;

    #[test]
    fn a_struct_s_wildcard_stays_where_the_rest_is_to_name_its_fields() {
        let of = |level: &str| {
            found(
                Lint::UnneededWildcardPattern,
                &format!("#[{level}(clippy::rest_pattern_accessible_field)] fn f() {{ let S {{ a: _, .. }} = s; }}"),
            )
            .len()
        };
        assert_eq!((of("allow"), of("warn"), of("expect")), (1, 0, 0));
        // A tuple's is another matter.
        let tuple = "#![warn(clippy::rest_pattern_accessible_field)] fn f() { let (_, ..) = s; }";
        assert_eq!(found(Lint::UnneededWildcardPattern, tuple).len(), 1);
    }

    #[test]
    fn the_place_is_the_first_pattern_or_after_the_rest() {
        let one = "this pattern is unneeded as the `..` pattern can match that element".to_string();
        let more = "these patterns are unneeded as the `..` pattern can match those elements".to_string();
        let got = found(Lint::UnneededWildcardPattern, "fn f() { let (_, _, .., _) = t; let S { a, b: _, .. } = s; }");
        assert_eq!(got, [(1, 15, more), (1, 23, one.clone()), (1, 44, one)]);
    }

    #[test]
    fn a_raw_name_is_the_name() {
        let got = found(Lint::RedundantPattern, "fn f() { let ref r#type @ _ = t; }");
        assert_eq!(got, [(1, 14, "the `type @ _` pattern can be written as just `type`".to_string())]);
    }
}
