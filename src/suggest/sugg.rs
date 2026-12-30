//! Clippy's `Sugg`: an expression as text, with what it takes to put it under another operator.

use super::At;
use ra_ap_syntax::ast::{self, AstNode, UnaryOp};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};
use std::fmt;

#[derive(Clone, Debug)]
pub(super) enum Sugg {
    /// What needs no parentheses anywhere.
    Plain(String),
    /// What needs them as the receiver of a method.
    Maybe(String),
    /// Two sides and the operator between them.
    Binary(String, String, String),
    /// `!` or `-` before the rest.
    Unary(char, Box<Sugg>),
}

impl Sugg {
    /// Clippy's `Sugg::hir_with_context`: the parentheses around an operator are left out, and a macro's call is as it is written.
    pub(super) fn of(at: &At<'_>, e: &ast::Expr) -> Option<Sugg> {
        let text = at.source(e.syntax().text_range()).to_string();
        let source = |e: Option<ast::Expr>| Some(at.source(e?.syntax().text_range()).to_string());
        Some(match peel_parens(e.clone())? {
            ast::Expr::PrefixExpr(p) => match p.op_kind()? {
                UnaryOp::Not => Sugg::Unary('!', Box::new(Sugg::of(at, &p.expr()?)?)),
                UnaryOp::Neg => Sugg::Unary('-', Box::new(Sugg::of(at, &p.expr()?)?)),
                UnaryOp::Deref => Sugg::Maybe(text),
            },
            ast::Expr::BinExpr(b) => Sugg::Binary(format!(" {} ", b.op_token()?.text()), source(b.lhs())?, source(b.rhs())?),
            ast::Expr::CastExpr(c) => Sugg::Binary(" as ".into(), source(c.expr())?, at.source(c.ty()?.syntax().text_range()).into()),
            ast::Expr::RangeExpr(r) => {
                use ast::RangeItem;
                Sugg::Binary(r.op_token()?.text().into(), source(r.start()).unwrap_or_default(), source(r.end()).unwrap_or_default())
            }
            ast::Expr::RefExpr(_)
            | ast::Expr::IfExpr(_)
            | ast::Expr::LetExpr(_)
            | ast::Expr::ClosureExpr(_)
            | ast::Expr::MatchExpr(_)
            | ast::Expr::ForExpr(_) => Sugg::Maybe(text),
            // To rustc these are closures.
            ast::Expr::BlockExpr(b) if b.async_token().is_some() || b.gen_token().is_some() => Sugg::Maybe(text),
            _ => Sugg::Plain(text),
        })
    }

    /// Clippy's `Sugg::ast`, where parentheses are an expression of their own.
    pub(super) fn with_parens(at: &At<'_>, e: &ast::Expr) -> Option<Sugg> {
        match e {
            ast::Expr::ParenExpr(_) => Some(Sugg::Plain(at.source(e.syntax().text_range()).into())),
            _ => Sugg::of(at, e),
        }
    }

    /// As the receiver of a method: `maybe_paren`.
    pub(super) fn receiver(self) -> Sugg {
        match self {
            Sugg::Maybe(text) if !is_parenthesized(&text) => Sugg::Plain(format!("({text})")),
            Sugg::Binary(..) | Sugg::Unary(..) => Sugg::Plain(format!("({self})")),
            as_it_is => as_it_is,
        }
    }

    /// Under a unary operator, which goes before another without parentheses.
    fn operand(self) -> Sugg {
        let starts_with_one = match &self {
            Sugg::Unary(..) => true,
            Sugg::Binary(..) => false,
            Sugg::Plain(text) | Sugg::Maybe(text) => text.starts_with(['*', '!', '-', '&']),
        };
        if starts_with_one { self } else { self.receiver() }
    }

    pub(super) fn prefixed(self, op: &str) -> Sugg {
        Sugg::Maybe(format!("{op}{}", self.operand()))
    }
}

impl std::ops::Not for Sugg {
    type Output = Sugg;

    /// The opposite: of a comparison the other operator, without a look at what a float does.
    fn not(self) -> Sugg {
        match self {
            Sugg::Unary('!', inner) => *inner,
            Sugg::Binary(op, lhs, rhs) => {
                let opposite = match op.trim() {
                    "==" => "!=",
                    "!=" => "==",
                    "<" => ">=",
                    ">=" => "<",
                    ">" => "<=",
                    "<=" => ">",
                    _ => return Sugg::Binary(op, lhs, rhs).prefixed("!"),
                };
                Sugg::Binary(format!(" {opposite} "), lhs, rhs)
            }
            other => other.prefixed("!"),
        }
    }
}

impl fmt::Display for Sugg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Sugg::Plain(text) | Sugg::Maybe(text) => f.write_str(text),
            Sugg::Binary(op, lhs, rhs) => write!(f, "{lhs}{op}{rhs}"),
            Sugg::Unary(op, inner) => write!(f, "{op}{}", inner.as_ref().clone().operand()),
        }
    }
}

/// Does the `(` that `text` starts with end where it does?
fn is_parenthesized(text: &str) -> bool {
    let mut depth = 0_usize;
    let end = text.char_indices().find(|(_, c)| {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        depth == 0
    });
    text.starts_with('(') && end.is_some_and(|(at, _)| at + 1 == text.len())
}

pub(super) fn peel_parens(mut e: ast::Expr) -> Option<ast::Expr> {
    while let ast::Expr::ParenExpr(p) = &e {
        e = p.expr()?;
    }
    Some(e)
}

/// `node` and the parentheses around it: what clippy has as the expression's span.
pub(super) fn with_parens(node: &SyntaxNode) -> SyntaxNode {
    let around = node.ancestors().skip(1).take_while(|n| n.kind() == SyntaxKind::PAREN_EXPR);
    around.last().unwrap_or_else(|| node.clone())
}

/// How tightly what is around an expression binds it. An edit that takes its parentheses, or a macro's, away may write something else.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Binding {
    /// Nothing, a `&&`, a `||` or an assignment does.
    Loose,
    /// A comparison or an operator that binds more than one.
    Operator,
    /// A `!`, a `-`, a `*`, a `&` or an `as`.
    Unary,
    /// A method, a field, an index, a call, a `?` or an `.await`.
    Postfix,
}

/// What binds `outer`, an expression with its parentheses.
pub(super) fn binding(outer: &SyntaxNode) -> Binding {
    let Some(parent) = outer.parent() else { return Binding::Loose };
    let is_first = parent.children().find(|n| n.kind() != SyntaxKind::ATTR).as_ref() == Some(outer);
    match parent.kind() {
        SyntaxKind::BIN_EXPR => match ast::BinExpr::cast(parent).and_then(|b| b.op_kind()) {
            Some(ast::BinaryOp::LogicOp(_) | ast::BinaryOp::Assignment { .. }) => Binding::Loose,
            _ => Binding::Operator,
        },
        SyntaxKind::PREFIX_EXPR | SyntaxKind::REF_EXPR | SyntaxKind::CAST_EXPR => Binding::Unary,
        SyntaxKind::TRY_EXPR | SyntaxKind::AWAIT_EXPR | SyntaxKind::FIELD_EXPR => Binding::Postfix,
        SyntaxKind::METHOD_CALL_EXPR | SyntaxKind::CALL_EXPR | SyntaxKind::INDEX_EXPR if is_first => Binding::Postfix,
        _ => Binding::Loose,
    }
}
