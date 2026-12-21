//! `permissions_set_readonly_false`: `permissions.set_readonly(false)` on a `std::fs::Permissions`.
//! Ported from `clippy_lints/src/permissions_set_readonly_false.rs`.

use super::super::idioms::peel_parens;
use super::super::{Place, Sink};
use super::ty::{Cx, Ty};
use crate::Lint;
use crate::tokens::expr_start;
use ra_ap_syntax::SyntaxNode;
use ra_ap_syntax::ast::{self, AstNode, HasArgList};

/// Run the lint on a method call `node`.
pub(super) fn check(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(call) = ast::MethodCallExpr::cast(node.clone()) else { return };
    if call.name_ref().is_none_or(|n| n.text() != "set_readonly") {
        return;
    }
    let mut args = call.arg_list().into_iter().flat_map(|l| l.args());
    let (Some(arg), None) = (args.next(), args.next()) else { return };
    // The argument is the literal itself, as the parentheses around it are not in what clippy reads.
    if !matches!(peel_parens(arg), Some(ast::Expr::Literal(l)) if matches!(l.kind(), ast::LiteralKind::Bool(false))) {
        return;
    }
    let Some(receiver) = call.receiver() else { return };
    // The type as it is, not under its references: a `&mut Permissions` is not one that clippy reports.
    if Cx::new(node, outside).expr(&receiver) == Ty::Permissions {
        sink(Lint::PermissionsSetReadonlyFalse, node, expr_start(node), "call to `set_readonly` with argument `false`".into());
    }
}
