//! Which temporaries of a `let` live as long as its variables: rustc's `resolve_local` (`rustc_hir_analysis`, `check/region.rs`).

use super::lower::Lowering;
use ra_ap_hir_def::CallableDefId;
use ra_ap_hir_def::hir::{Array, BindingAnnotation, Expr, ExprId, Pat, PatId, RecordSpread, Statement, UnaryOp};
use ra_ap_hir_ty::next_solver::TyKind;
use ra_ap_syntax::{AstNode, SyntaxKind, ast};

/// Tells a scope from the others of its body.
pub(super) type ScopeId = usize;

impl Lowering<'_> {
    /// Extends what the initializer `expr` borrows to `scope`: rustc's `record_rvalue_scope_if_borrow_expr`.
    pub(super) fn extend_borrowed(&mut self, expr: ExprId, scope: ScopeId) {
        let body = self.body;
        match &body[expr] {
            Expr::Ref { expr, .. } => {
                self.extend_borrowed(*expr, scope);
                self.extend_all(*expr, scope);
            }
            Expr::RecordLit { fields, spread, .. } => {
                fields.iter().for_each(|f| self.extend_borrowed(f.expr, scope));
                debug_assert!(!matches!(spread, RecordSpread::Expr(e) if *e == expr));
            }
            Expr::Array(Array::ElementList { elements }) => elements.iter().for_each(|e| self.extend_borrowed(*e, scope)),
            Expr::Tuple { exprs } => exprs.iter().for_each(|e| self.extend_borrowed(*e, scope)),
            Expr::Cast { expr, .. } => self.extend_borrowed(*expr, scope),
            Expr::Block { statements, tail, .. } => {
                if let Some(tail) = tail {
                    self.extend_borrowed(*tail, scope);
                }
                for statement in statements {
                    if let Statement::Let { pat, .. } = statement
                        && self.is_super(expr, *pat)
                    {
                        self.extended_lets.insert(*pat, scope);
                    }
                }
            }
            Expr::If { then_branch, else_branch, .. } => {
                self.extend_borrowed(*then_branch, scope);
                if let Some(or) = else_branch {
                    self.extend_borrowed(*or, scope);
                }
            }
            Expr::Match { arms, .. } => arms.iter().for_each(|arm| self.extend_borrowed(arm.expr, scope)),
            Expr::Call { callee, args } if self.is_constructor(*callee) => args.iter().for_each(|e| self.extend_borrowed(*e, scope)),
            _ => {}
        }
    }

    /// Extends `expr` and the places it is based on to `scope`: rustc's `record_subexpr_extended_temp_scopes`.
    pub(super) fn extend_all(&mut self, expr: ExprId, scope: ScopeId) {
        self.extended.insert(expr, scope);
        match &self.body[expr] {
            Expr::Ref { expr, .. }
            | Expr::UnaryOp { expr, op: UnaryOp::Deref }
            | Expr::Field { expr, .. }
            | Expr::Index { base: expr, .. } => self.extend_all(*expr, scope),
            _ => {}
        }
    }

    /// Whether `pat` has a `ref` that is written: rustc's `is_binding_pat`.
    pub(super) fn borrows(&self, pat: PatId) -> bool {
        match &self.body[pat] {
            Pat::Bind { id, .. } => matches!(self.body[*id].mode, BindingAnnotation::Ref | BindingAnnotation::RefMut),
            Pat::Ref { .. } => false,
            pat => {
                let mut any = false;
                pat.walk_child_pats(|p| any |= self.borrows(p));
                any
            }
        }
    }

    /// Whether the `let` of `pat` in `block` is a `super let`. rust-analyzer writes a plain one where `format_args!` has two of them.
    pub(super) fn is_super(&self, block: ExprId, pat: PatId) -> bool {
        match self.map.pat_syntax(pat) {
            Ok(at) => {
                let node = at.value.syntax_node_ptr().to_node(&at.file_id.parse_or_expand(self.db));
                node.parent().and_then(ast::LetStmt::cast).is_some_and(|l| l.super_token().is_some())
            }
            Err(_) => self.map.expr_syntax(block).is_ok_and(|at| at.value.syntax_node_ptr().kind() == SyntaxKind::FORMAT_ARGS_EXPR),
        }
    }

    /// Whether `callee` makes a value of a tuple struct or a variant, and calls nothing.
    pub(super) fn is_constructor(&self, callee: ExprId) -> bool {
        matches!(self.infer.expr_ty(callee).inner().internee, TyKind::FnDef(of, _) if !matches!(of.0, CallableDefId::FunctionId(_)))
    }
}
