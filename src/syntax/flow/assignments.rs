//! `manual_take`, `misrefactored_assign_op`, `reserve_after_initialization` and `self_assignment`.

use super::imports::Lazy;
use super::options::{self, MEM_TAKE};
use super::spanless::Eq;
use super::{Sink, peel_parens};
use crate::source::head_start;
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, ArithOp, BinaryOp, HasArgList, HasName};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode};

/// How an assignment assigns.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Assigns {
    /// `=`.
    Plain,
    /// `+=` and the others, with the operator.
    Compound(ArithOp),
}

fn assignment(e: &ast::BinExpr) -> Option<Assigns> {
    match e.op_kind()? {
        BinaryOp::Assignment { op: None } => Some(Assigns::Plain),
        BinaryOp::Assignment { op: Some(op) } => Some(Assigns::Compound(op)),
        _ => None,
    }
}

/// Does HIR have a plain assignment here, and not a destructuring one?
fn is_plain_target(lhs: &ast::Expr) -> bool {
    !matches!(
        peel_parens(lhs.clone()),
        ast::Expr::TupleExpr(_)
            | ast::Expr::ArrayExpr(_)
            | ast::Expr::RecordExpr(_)
            | ast::Expr::CallExpr(_)
            | ast::Expr::UnderscoreExpr(_)
    )
}

/// `a = a`.
pub(super) fn self_assignment(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(e) = ast::BinExpr::cast(node.clone()) else { return };
    if assignment(&e) != Some(Assigns::Plain) {
        return;
    }
    let (Some(lhs), Some(rhs)) = (e.lhs(), e.rhs()) else { return };
    if !is_plain_target(&lhs) || !Eq::values(&lhs, &rhs) {
        return;
    }
    // What clippy prints is the text of each side, as written.
    let text = |e: &ast::Expr| e.syntax().text().to_string();
    sink(Lint::SelfAssignment, node, head_start(node), format!("self-assignment of `{}` to `{}`", text(&rhs), text(&lhs)).into());
}

/// Of `a += a + b`: the operator, the `a + b` and the `b`.
pub(crate) fn repeated_operand(e: &ast::BinExpr) -> Option<(ArithOp, ast::BinExpr, ast::Expr)> {
    let Some(Assigns::Compound(op)) = assignment(e) else { return None };
    let lhs = e.lhs()?;
    let ast::Expr::BinExpr(binary) = peel_parens(e.rhs()?) else { return None };
    if binary.op_kind() != Some(BinaryOp::ArithOp(op)) {
        return None;
    }
    let (l, r) = (binary.lhs()?, binary.rhs()?);
    let commutative = matches!(op, ArithOp::Add | ArithOp::Mul | ArithOp::BitXor | ArithOp::BitAnd | ArithOp::BitOr);
    let other = if Eq::values(&lhs, &l) {
        r
    } else if commutative && Eq::values(&lhs, &r) {
        l
    } else {
        return None;
    };
    Some((op, binary, other))
}

/// `a += a + b`.
pub(super) fn misrefactored_assign_op(node: &SyntaxNode, sink: &mut Sink<'_>) {
    if ast::BinExpr::cast(node.clone()).is_some_and(|e| repeated_operand(&e).is_some()) {
        sink(Lint::MisrefactoredAssignOp, node, head_start(node), "variable appears on both sides of an assignment operation".into());
    }
}

fn bool_literal(e: &ast::Expr) -> Option<bool> {
    match peel_parens(e.clone()) {
        ast::Expr::Literal(l) => match l.kind() {
            ast::LiteralKind::Bool(b) => Some(b),
            _ => None,
        },
        _ => None,
    }
}

/// `if flag { flag = false; true } else { false }`.
pub(super) fn manual_take(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(e) = ast::IfExpr::cast(node.clone()) else { return };
    let (Some(cond), Some(then), Some(ast::ElseBranch::Block(other))) = (e.condition(), e.then_branch(), e.else_branch()) else { return };
    let ast::Expr::PathExpr(_) = peel_parens(cond.clone()) else { return };
    // The two blocks: one statement and a value, and only a value.
    let (Some(then_list), Some(else_list)) = (then.stmt_list(), other.stmt_list()) else { return };
    let stmts =
        |l: &ast::StmtList| l.statements().filter(|s| !matches!(s, ast::Stmt::ExprStmt(e) if e.expr().is_none())).collect::<Vec<_>>();
    let then_stmts = stmts(&then_list);
    let ([ast::Stmt::ExprStmt(stmt)], Some(then_value)) = (then_stmts.as_slice(), then_list.tail_expr()) else { return };
    if !stmts(&else_list).is_empty() || stmt.semicolon_token().is_none() {
        return;
    }
    let (Some(else_value), Some(ast::Expr::BinExpr(assign))) = (else_list.tail_expr(), stmt.expr()) else { return };
    if assignment(&assign) != Some(Assigns::Plain) {
        return;
    }
    let (Some(target), Some(set)) = (assign.lhs(), assign.rhs()) else { return };
    let ast::Expr::PathExpr(_) = peel_parens(target.clone()) else { return };
    if bool_literal(&set) != Some(false) || !Eq::new(true).expr(&cond, &target) {
        return;
    }
    let (Some(a), Some(b)) = (bool_literal(&then_value), bool_literal(&else_value)) else { return };
    if a == b || !options::meets(options::msrv_at(node, config.flow.msrv), MEM_TAKE) {
        return;
    }
    sink(Lint::ManualTake, node, head_start(node), "manual implementation of `mem::take`".into());
}

// ---- reserve_after_initialization

/// Is the path one of a `Vec`: `Vec`, `std::vec::Vec`, `alloc::vec::Vec`, with arguments or not?
fn is_vec_path(path: &ast::Path, imports: &Lazy<'_>) -> bool {
    let node = path.syntax();
    let mut names: Vec<String> = Vec::new();
    for p in std::iter::successors(Some(path.clone()), ast::Path::qualifier) {
        match p.segment().and_then(|s| s.name_ref()) {
            Some(n) => names.push(n.text().to_string()),
            None => return false,
        }
    }
    names.reverse();
    match names.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["Vec"] => imports.get().is_std(node, "Vec", &["std::vec::Vec", "alloc::vec::Vec"], true),
        ["std" | "alloc", "vec", "Vec"] => imports.get().is_free(node, &names[0]),
        _ => false,
    }
}

/// `Vec::new()`, `Vec::default()`, `vec![]`, and `Default::default()` for a `Vec` that the code writes the type of.
fn vec_init(e: &ast::Expr, annotation: Option<ast::Type>, imports: &Lazy<'_>) -> bool {
    match peel_parens(e.clone()) {
        ast::Expr::CallExpr(call) => {
            if call.arg_list().is_none_or(|a| a.args().next().is_some()) {
                return false;
            }
            let Some(ast::Expr::PathExpr(callee)) = call.expr() else { return false };
            let Some(path) = callee.path() else { return false };
            let (Some(name), Some(owner)) = (path.segment().and_then(|s| s.name_ref()), path.qualifier()) else { return false };
            match name.text() {
                "new" | "default" => {
                    // `Vec::<u8>::new()` and `<Vec<u8>>::new()`.
                    if let Some(anchor) = owner.segment().and_then(|s| s.type_anchor()) {
                        let types: Vec<_> = anchor.syntax().children().filter_map(ast::Type::cast).collect();
                        return anchor.as_token().is_none()
                            && matches!(types.as_slice(), [ast::Type::PathType(t)] if t.path().is_some_and(|p| is_vec_path(&p, imports)));
                    }
                    is_vec_path(&owner, imports)
                        || (name.text() == "default" && is_default_trait(&owner) && annotation_is_vec(annotation, imports))
                }
                _ => false,
            }
        }
        ast::Expr::MacroExpr(m) => {
            let Some(call) = m.macro_call() else { return false };
            let named = call.path().is_some_and(|p| p.qualifier().is_none() && p.syntax().text() == "vec");
            let empty = call.token_tree().is_some_and(|t| t.syntax().children_with_tokens().filter(|c| !c.kind().is_trivia()).count() == 2);
            named && empty && imports.get().is_std(m.syntax(), "vec", &["std::vec", "alloc::vec", "std::vec::vec", "alloc::vec::vec"], true)
        }
        _ => false,
    }
}

fn is_default_trait(path: &ast::Path) -> bool {
    matches!(
        path.syntax().text().to_string().as_str(),
        "Default" | "std::default::Default" | "core::default::Default" | "::std::default::Default"
    )
}

fn annotation_is_vec(ty: Option<ast::Type>, imports: &Lazy<'_>) -> bool {
    matches!(ty, Some(ast::Type::PathType(t)) if t.path().is_some_and(|p| is_vec_path(&p, imports)))
}

/// A statement `x.reserve(n);` of the local `name`, and `n`.
fn reserve_call(stmt: &ast::Stmt, name: &str) -> bool {
    let ast::Stmt::ExprStmt(s) = stmt else { return false };
    let Some(ast::Expr::MethodCallExpr(call)) = s.expr() else { return false };
    let receiver_is_it = matches!(call.receiver().map(peel_parens), Some(ast::Expr::PathExpr(p)) if p.path().is_some_and(|p| p.qualifier().is_none() && p.syntax().text() == name));
    let one = call.arg_list().is_some_and(|a| a.args().count() == 1);
    receiver_is_it && one && call.name_ref().is_some_and(|n| n.text() == "reserve")
}

/// Does `node` have a block or a macro call in it? One enters a block, which clippy's search stops at.
fn has_block(node: &SyntaxNode) -> bool {
    counted(node.descendants()).any(|n| matches!(n.kind(), SyntaxKind::BLOCK_EXPR | SyntaxKind::MACRO_CALL))
}

/// The last of the calls of `reserve` that follow the statement `first`, which sets a variable.
pub(crate) fn last_reserve(first: &ast::Stmt) -> Option<ast::ExprStmt> {
    let list = ast::StmtList::cast(first.syntax().parent()?)?;
    let name = match first {
        ast::Stmt::LetStmt(l) => match l.pat()? {
            ast::Pat::IdentPat(p) => p.name()?.text().to_string(),
            _ => return None,
        },
        ast::Stmt::ExprStmt(s) => match s.expr()? {
            ast::Expr::BinExpr(a) => peel_parens(a.lhs()?).syntax().text().to_string(),
            _ => return None,
        },
        ast::Stmt::Item(_) => return None,
    };
    let after = list.statements().skip_while(|s| s != first).skip(1);
    let calls = after
        .filter(|s| !matches!(s, ast::Stmt::ExprStmt(e) if e.expr().is_none()))
        .take_while(|s| reserve_call(s, &name) && !has_block(s.syntax()));
    match calls.last()? {
        ast::Stmt::ExprStmt(s) => Some(s),
        _ => None,
    }
}

/// `let mut v = Vec::new(); v.reserve(n);`, the statements of one block.
pub(super) fn reserve_after_initialization(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(list) = ast::StmtList::cast(node.clone()) else { return };
    // Most blocks call no `reserve`.
    let reserves = |s: &ast::Stmt| matches!(s, ast::Stmt::ExprStmt(e) if matches!(e.expr(), Some(ast::Expr::MethodCallExpr(c)) if c.name_ref().is_some_and(|n| n.text() == "reserve")));
    if !list.statements().any(|s| reserves(&s)) {
        return;
    }
    let stmts: Vec<_> = list.statements().filter(|s| !matches!(s, ast::Stmt::ExprStmt(e) if e.expr().is_none())).collect();
    if stmts.len() < 2 {
        return;
    }
    let imports = Lazy::new(node);
    let mut i = 0;
    while i + 1 < stmts.len() {
        crate::work::step(1);
        let found = match &stmts[i] {
            ast::Stmt::LetStmt(l) => l.pat().zip(l.initializer()).and_then(|(pat, init)| match pat {
                ast::Pat::IdentPat(p)
                    if p.mut_token().is_some() && p.ref_token().is_none() && p.pat().is_none() && vec_init(&init, l.ty(), &imports) =>
                {
                    Some(p.name()?.text().to_string())
                }
                _ => None,
            }),
            ast::Stmt::ExprStmt(s) => match s.expr() {
                Some(ast::Expr::BinExpr(a)) if assignment(&a) == Some(Assigns::Plain) => {
                    let target = a.lhs().map(peel_parens);
                    let name = match &target {
                        Some(ast::Expr::PathExpr(p)) => p.path().filter(|p| p.qualifier().is_none()).map(|p| p.syntax().text().to_string()),
                        _ => None,
                    };
                    let init = a.rhs().is_some_and(|r| vec_init(&r, None, &imports));
                    name.filter(|n| init && n.starts_with(|c: char| c.is_lowercase() || c == '_'))
                }
                _ => None,
            },
            ast::Stmt::Item(_) => None,
        };
        let Some(name) = found else {
            i += 1;
            continue;
        };
        // The calls of `reserve` that follow, which take the place of one another.
        let mut end = i + 1;
        while end < stmts.len() && reserve_call(&stmts[end], &name) && !has_block(stmts[end].syntax()) {
            end += 1;
        }
        // A block that a statement of the search holds is entered, and the search is over.
        if end == i + 1 || (end < stmts.len() && reserve_call(&stmts[end], &name)) {
            i += 1;
            continue;
        }
        let at = match &stmts[i] {
            ast::Stmt::LetStmt(l) => head_start(l.syntax()),
            other => head_start(other.syntax()),
        };
        if end < stmts.len() {
            sink(
                Lint::ReserveAfterInitialization,
                &super::attribute_holder(stmts[end].syntax()),
                at,
                "call to `reserve` immediately after creation".into(),
            );
        } else if list.tail_expr().is_none_or(|t| !has_block(t.syntax())) {
            // The end of the block.
            let block = node.parent().unwrap_or_else(|| node.clone());
            sink(Lint::ReserveAfterInitialization, &block, at, "call to `reserve` immediately after creation".into());
        }
        i = end;
    }
}
