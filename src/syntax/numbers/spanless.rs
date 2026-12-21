//! What a lint of this file needs of the text of an expression: what is written, and an expression without its parentheses.
//! Whether two are the same is [`super::super::flow`]'s `Eq`, which is clippy's `SpanlessEq` for everything.

use ra_ap_syntax::ast;
use ra_ap_syntax::{NodeOrToken, SyntaxNode};

/// What is written in `node`, without whitespace and comments: the same text is the same thing.
pub(in crate::syntax) fn text(node: &SyntaxNode) -> String {
    node.descendants_with_tokens()
        .filter_map(NodeOrToken::into_token)
        .filter(|t| !t.kind().is_trivia())
        .map(|t| t.text().to_string())
        .collect()
}

/// `expr` without the parentheses around it, which clippy never sees.
pub(in crate::syntax) fn peel(mut expr: ast::Expr) -> Option<ast::Expr> {
    while let ast::Expr::ParenExpr(p) = expr {
        expr = p.expr()?;
    }
    Some(expr)
}
