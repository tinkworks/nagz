//! clippy's `SpanlessEq`: are two expressions or blocks the same, whatever their spans?
//!
//! HIR has the names resolved, and the bindings that two blocks make are told apart by their `HirId`s: `{ let x = 1; x }`
//! and `{ let y = 1; y }` are equal. Here a name that a pattern in the compared code binds is looked up in the scopes
//! that the code makes, and two of them are the same if the patterns that bind them are equal; any other name is
//! outside the code and is the same if it is spelled the same. Types decide a few cases that this can't: those are
//! unequal here (`1 + 1` and `2`, and an operator's operands swapped, which clippy swaps only for primitive types).

use super::{DEEPEST, bare, peel_parens};
use crate::work::counted;
use ra_ap_syntax::ast::{self, AstNode, HasArgList, HasGenericArgs, HasLoopBody, HasName, RangeItem};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken};

/// A name bound in the code that is compared, on one side.
#[derive(Default)]
struct Scope {
    names: Vec<(String, u32)>,
    frames: Vec<usize>,
}

impl Scope {
    fn open(&mut self) {
        self.frames.push(self.names.len());
    }

    fn close(&mut self) {
        if let Some(len) = self.frames.pop() {
            self.names.truncate(len);
        }
    }

    fn find(&self, name: &str) -> Option<u32> {
        self.names.iter().rev().find(|(n, _)| n == name).map(|(_, id)| *id)
    }
}

/// Two expressions, blocks or patterns being compared.
pub(in crate::syntax) struct Eq {
    /// `false` for what clippy calls `deny_side_effects`: an assignment, a call or a method call is never equal.
    side_effects: bool,
    left: Scope,
    right: Scope,
    next: u32,
    /// How deep in expressions, patterns and types the comparison is.
    depth: usize,
}

impl Eq {
    pub(in crate::syntax) fn new(side_effects: bool) -> Eq {
        Eq { side_effects, left: Scope::default(), right: Scope::default(), next: 0, depth: 0 }
    }

    /// clippy's `eq_expr_value`: two places or values that have no side effects.
    pub(super) fn values(left: &ast::Expr, right: &ast::Expr) -> bool {
        Eq::new(false).expr(left, right)
    }

    fn both<T>(l: Option<T>, r: Option<T>, mut same: impl FnMut(&T, &T) -> bool) -> bool {
        match (l, r) {
            (None, None) => true,
            (Some(l), Some(r)) => same(&l, &r),
            _ => false,
        }
    }

    // ---- expressions

    pub(in crate::syntax) fn expr(&mut self, left: &ast::Expr, right: &ast::Expr) -> bool {
        if self.depth >= DEEPEST {
            return false;
        }
        self.depth += 1;
        crate::work::step(1);
        let same = self.expr_inside(left, right);
        self.depth -= 1;
        same
    }

    fn expr_inside(&mut self, left: &ast::Expr, right: &ast::Expr) -> bool {
        use ast::Expr as E;
        // Expressions of literals that come to one value are one, as clippy's constant evaluation has it.
        if let (Some(l), Some(r)) = (fold(left), fold(right))
            && l == r
        {
            return true;
        }
        let (left, right) = (reduce(peel_parens(left.clone())), reduce(peel_parens(right.clone())));
        let (left, right) = match (left, right) {
            (Reduced::Unit, Reduced::Unit) => return true,
            (Reduced::Expr(l), Reduced::Expr(r)) => (l, r),
            _ => return false,
        };
        match (&left, &right) {
            (E::ArrayExpr(l), E::ArrayExpr(r)) => match (l.kind(), r.kind()) {
                (ast::ArrayExprKind::ElementList(l), ast::ArrayExprKind::ElementList(r)) => self.exprs(l.collect(), r.collect()),
                (
                    ast::ArrayExprKind::Repeat { initializer: li, repeat: ln },
                    ast::ArrayExprKind::Repeat { initializer: ri, repeat: rn },
                ) => Eq::both(li, ri, |a, b| self.expr(a, b)) && Eq::both(ln, rn, |a, b| self.expr(a, b)),
                _ => false,
            },
            (E::AwaitExpr(l), E::AwaitExpr(r)) => Eq::both(l.expr(), r.expr(), |a, b| self.expr(a, b)),
            (E::BinExpr(l), E::BinExpr(r)) => self.binary(l, r),
            (E::BlockExpr(l), E::BlockExpr(r)) => self.block_expr(l, r),
            (E::BreakExpr(l), E::BreakExpr(r)) => {
                Eq::both(l.lifetime(), r.lifetime(), |a, b| a.text() == b.text()) && Eq::both(l.expr(), r.expr(), |a, b| self.expr(a, b))
            }
            (E::CallExpr(l), E::CallExpr(r)) => {
                self.side_effects
                    && Eq::both(l.expr(), r.expr(), |a, b| self.expr(a, b))
                    && Eq::both(l.arg_list(), r.arg_list(), |a, b| self.exprs(a.args().collect(), b.args().collect()))
            }
            (E::CastExpr(l), E::CastExpr(r)) => {
                Eq::both(l.expr(), r.expr(), |a, b| self.expr(a, b)) && Eq::both(l.ty(), r.ty(), |a, b| self.ty(a, b))
            }
            (E::ContinueExpr(l), E::ContinueExpr(r)) => Eq::both(l.lifetime(), r.lifetime(), |a, b| a.text() == b.text()),
            (E::FieldExpr(l), E::FieldExpr(r)) => {
                Eq::both(l.name_ref(), r.name_ref(), |a, b| a.text() == b.text()) && Eq::both(l.expr(), r.expr(), |a, b| self.expr(a, b))
            }
            (E::ForExpr(l), E::ForExpr(r)) => self.for_loop(l, r),
            (E::IfExpr(l), E::IfExpr(r)) => self.if_expr(l, r),
            (E::IndexExpr(l), E::IndexExpr(r)) => {
                Eq::both(l.base(), r.base(), |a, b| self.expr(a, b)) && Eq::both(l.index(), r.index(), |a, b| self.expr(a, b))
            }
            (E::LetExpr(l), E::LetExpr(r)) => {
                // The pattern is first, and its names are for what comes after.
                self.pat_declared(l.pat(), r.pat()) && Eq::both(l.expr(), r.expr(), |a, b| self.expr(a, b))
            }
            (E::Literal(l), E::Literal(r)) => literal(l).is_some() && literal(l) == literal(r),
            (E::LoopExpr(l), E::LoopExpr(r)) => {
                Eq::both(l.label(), r.label(), |a, b| {
                    a.lifetime().map(|l| l.text().to_string()) == b.lifetime().map(|l| l.text().to_string())
                }) && Eq::both(l.loop_body(), r.loop_body(), |a, b| self.block(a, b))
            }
            (E::MacroExpr(l), E::MacroExpr(r)) => Eq::both(l.macro_call(), r.macro_call(), |a, b| self.macro_call(a, b)),
            (E::MatchExpr(l), E::MatchExpr(r)) => self.match_expr(l, r),
            (E::MethodCallExpr(l), E::MethodCallExpr(r)) => {
                self.side_effects
                    && Eq::both(l.name_ref(), r.name_ref(), |a, b| a.text() == b.text())
                    && Eq::both(l.generic_arg_list(), r.generic_arg_list(), |a, b| self.generic_args(a, b))
                    && Eq::both(l.receiver(), r.receiver(), |a, b| self.expr(a, b))
                    && Eq::both(l.arg_list(), r.arg_list(), |a, b| self.exprs(a.args().collect(), b.args().collect()))
            }
            (E::PathExpr(l), E::PathExpr(r)) => Eq::both(l.path(), r.path(), |a, b| self.value_path(a, b)),
            (E::PrefixExpr(l), E::PrefixExpr(r)) => l.op_kind() == r.op_kind() && Eq::both(l.expr(), r.expr(), |a, b| self.expr(a, b)),
            (E::RangeExpr(l), E::RangeExpr(r)) => {
                l.op_kind() == r.op_kind()
                    && Eq::both(l.start(), r.start(), |a, b| self.expr(a, b))
                    && Eq::both(l.end(), r.end(), |a, b| self.expr(a, b))
            }
            (E::RecordExpr(l), E::RecordExpr(r)) => self.record(l, r),
            (E::RefExpr(l), E::RefExpr(r)) => {
                l.raw_token().is_some() == r.raw_token().is_some()
                    && l.mut_token().is_some() == r.mut_token().is_some()
                    && l.const_token().is_some() == r.const_token().is_some()
                    && Eq::both(l.expr(), r.expr(), |a, b| self.expr(a, b))
            }
            (E::ReturnExpr(l), E::ReturnExpr(r)) => Eq::both(l.expr(), r.expr(), |a, b| self.expr(a, b)),
            (E::TryExpr(l), E::TryExpr(r)) => Eq::both(l.expr(), r.expr(), |a, b| self.expr(a, b)),
            (E::TupleExpr(l), E::TupleExpr(r)) => self.exprs(l.fields().collect(), r.fields().collect()),
            (E::WhileExpr(l), E::WhileExpr(r)) => self.while_loop(l, r),
            (E::YieldExpr(l), E::YieldExpr(r)) => Eq::both(l.expr(), r.expr(), |a, b| self.expr(a, b)),
            _ => false,
        }
    }

    fn exprs(&mut self, left: Vec<ast::Expr>, right: Vec<ast::Expr>) -> bool {
        left.len() == right.len() && left.iter().zip(&right).all(|(l, r)| self.expr(l, r))
    }

    fn binary(&mut self, l: &ast::BinExpr, r: &ast::BinExpr) -> bool {
        use ast::{ArithOp, BinaryOp, CmpOp, Ordering};
        let (Some(lop), Some(rop)) = (l.op_kind(), r.op_kind()) else { return false };
        if matches!(lop, BinaryOp::Assignment { .. }) {
            return self.side_effects
                && lop == rop
                && Eq::both(l.lhs(), r.lhs(), |a, b| self.expr(a, b))
                && Eq::both(l.rhs(), r.rhs(), |a, b| self.expr(a, b));
        }
        let (Some((ll, lr)), Some((rl, rr))) = (l.lhs().zip(l.rhs()), r.lhs().zip(r.rhs())) else { return false };
        if lop == rop && self.expr(&ll, &rl) && self.expr(&lr, &rr) {
            return true;
        }
        // Operands swapped, where that doesn't change what the operator means for any type: `==`, `!=` and the
        // orderings turned around.
        let swapped = match lop {
            BinaryOp::CmpOp(CmpOp::Eq { .. }) | BinaryOp::LogicOp(_) => Some(lop),
            BinaryOp::CmpOp(CmpOp::Ord { ordering, strict }) => {
                let ordering = match ordering {
                    Ordering::Less => Ordering::Greater,
                    Ordering::Greater => Ordering::Less,
                };
                Some(BinaryOp::CmpOp(CmpOp::Ord { ordering, strict }))
            }
            // `+`, `*`, `&`, `|` and `^` are swapped for primitive types, which this tells by the left operand that is a
            // literal or a cast, and not by what it is a name of. `&&` and `||` are on `bool`s, which are such.
            BinaryOp::ArithOp(ArithOp::Add | ArithOp::Mul | ArithOp::BitAnd | ArithOp::BitOr | ArithOp::BitXor)
                if is_primitive_value(&ll) =>
            {
                Some(lop)
            }
            _ => None,
        };
        swapped == Some(rop) && self.expr(&lr, &rl) && self.expr(&ll, &rr)
    }

    fn if_expr(&mut self, l: &ast::IfExpr, r: &ast::IfExpr) -> bool {
        // A chain of `else if`s is gone through, not recursed into.
        let (mut l, mut r) = (l.clone(), r.clone());
        loop {
            crate::work::step(1);
            self.left.open();
            self.right.open();
            let same = Eq::both(l.condition(), r.condition(), |a, b| self.expr(a, b))
                && Eq::both(l.then_branch(), r.then_branch(), |a, b| {
                    self.expr(&ast::Expr::BlockExpr(a.clone()), &ast::Expr::BlockExpr(b.clone()))
                });
            self.left.close();
            self.right.close();
            if !same {
                return false;
            }
            match (l.else_branch(), r.else_branch()) {
                (None, None) => return true,
                (Some(ast::ElseBranch::Block(a)), Some(ast::ElseBranch::Block(b))) => {
                    return self.expr(&ast::Expr::BlockExpr(a), &ast::Expr::BlockExpr(b));
                }
                (Some(ast::ElseBranch::IfExpr(a)), Some(ast::ElseBranch::IfExpr(b))) => (l, r) = (a, b),
                _ => return false,
            }
        }
    }

    fn while_loop(&mut self, l: &ast::WhileExpr, r: &ast::WhileExpr) -> bool {
        self.left.open();
        self.right.open();
        let same = Eq::both(l.condition(), r.condition(), |a, b| self.expr(a, b))
            && Eq::both(l.loop_body(), r.loop_body(), |a, b| self.expr(&ast::Expr::BlockExpr(a.clone()), &ast::Expr::BlockExpr(b.clone())));
        self.left.close();
        self.right.close();
        same && Eq::both(l.label(), r.label(), |a, b| {
            a.lifetime().map(|l| l.text().to_string()) == b.lifetime().map(|l| l.text().to_string())
        })
    }

    fn for_loop(&mut self, l: &ast::ForExpr, r: &ast::ForExpr) -> bool {
        if !Eq::both(l.iterable(), r.iterable(), |a, b| self.expr(a, b)) {
            return false;
        }
        self.left.open();
        self.right.open();
        let same = self.pat_declared(l.pat(), r.pat())
            && Eq::both(l.loop_body(), r.loop_body(), |a, b| self.expr(&ast::Expr::BlockExpr(a.clone()), &ast::Expr::BlockExpr(b.clone())));
        self.left.close();
        self.right.close();
        same && Eq::both(l.label(), r.label(), |a, b| {
            a.lifetime().map(|l| l.text().to_string()) == b.lifetime().map(|l| l.text().to_string())
        })
    }

    fn match_expr(&mut self, l: &ast::MatchExpr, r: &ast::MatchExpr) -> bool {
        if !Eq::both(l.expr(), r.expr(), |a, b| self.expr(a, b)) {
            return false;
        }
        let arms = |m: &ast::MatchExpr| m.match_arm_list().map_or_default(|l| l.arms().collect::<Vec<_>>());
        let (la, ra) = (arms(l), arms(r));
        la.len() == ra.len()
            && la.iter().zip(&ra).all(|(a, b)| {
                self.left.open();
                self.right.open();
                let guard = |arm: &ast::MatchArm| arm.guard().and_then(|g| g.syntax().children().find_map(ast::Expr::cast));
                let same = self.pat_declared(a.pat(), b.pat())
                    && Eq::both(guard(a), guard(b), |x, y| self.expr(x, y))
                    && Eq::both(a.expr(), b.expr(), |x, y| self.expr(x, y));
                self.left.close();
                self.right.close();
                same
            })
    }

    fn record(&mut self, l: &ast::RecordExpr, r: &ast::RecordExpr) -> bool {
        if !Eq::both(l.path(), r.path(), |a, b| self.path(a, b)) {
            return false;
        }
        let (Some(lf), Some(rf)) = (l.record_expr_field_list(), r.record_expr_field_list()) else { return false };
        let fields = |list: &ast::RecordExprFieldList| list.fields().collect::<Vec<_>>();
        let (lfs, rfs) = (fields(&lf), fields(&rf));
        // `S { a }` is `S { a: a }`: its name is what it is called and the value it has.
        let name = |f: &ast::RecordExprField| match f.name_ref() {
            Some(n) => Some(n.text().to_string()),
            None => match f.expr()? {
                ast::Expr::PathExpr(p) => single(&p.path()?),
                _ => None,
            },
        };
        lfs.len() == rfs.len()
            && lfs
                .iter()
                .zip(&rfs)
                .all(|(a, b)| name(a).is_some() && name(a) == name(b) && Eq::both(a.expr(), b.expr(), |x, y| self.expr(x, y)))
            && (lf.dotdot_token().is_some() == rf.dotdot_token().is_some())
            && Eq::both(lf.spread(), rf.spread(), |a, b| self.expr(a, b))
    }

    // ---- blocks and statements

    /// A block as an expression: `unsafe` and a label aren't looked at; an `async` or `try` block is a closure.
    fn block_expr(&mut self, l: &ast::BlockExpr, r: &ast::BlockExpr) -> bool {
        let modifiers = |b: &ast::BlockExpr| b.async_token().is_some() || b.gen_token().is_some() || b.try_block_modifier().is_some();
        // A `const` block is another kind of expression.
        if modifiers(l) || modifiers(r) || l.const_token().is_some() != r.const_token().is_some() {
            return false;
        }
        self.block(l, r)
    }

    /// clippy's `eq_block`: the same statements, and the same words between them, which a comment is.
    pub(super) fn block(&mut self, l: &ast::BlockExpr, r: &ast::BlockExpr) -> bool {
        let (Some(ll), Some(rl)) = (l.stmt_list(), r.stmt_list()) else { return false };
        let (ls, rs) = (statements(&ll), statements(&rl));
        if ls.len() != rs.len() {
            return false;
        }
        self.left.open();
        self.right.open();
        let same = self.statements_and_gaps(l, r, &ll, &rl, &ls, &rs);
        self.left.close();
        self.right.close();
        same
    }

    fn statements_and_gaps(
        &mut self,
        l: &ast::BlockExpr,
        r: &ast::BlockExpr,
        ll: &ast::StmtList,
        rl: &ast::StmtList,
        ls: &[ast::Stmt],
        rs: &[ast::Stmt],
    ) -> bool {
        let (mut lgap, mut rgap) = (block_opening(l), block_opening(r));
        for (a, b) in ls.iter().zip(rs) {
            lgap.extend(gap_before(ll, a.syntax()));
            rgap.extend(gap_before(rl, b.syntax()));
            lgap.extend(leading_attributes(a.syntax()));
            rgap.extend(leading_attributes(b.syntax()));
            if lgap != rgap || !self.stmt(a, b) {
                return false;
            }
            lgap.clear();
            rgap.clear();
        }
        match (ll.tail_expr(), rl.tail_expr()) {
            (Some(a), Some(b)) => {
                lgap.extend(gap_before(ll, a.syntax()));
                rgap.extend(gap_before(rl, b.syntax()));
                lgap.extend(leading_attributes(a.syntax()));
                rgap.extend(leading_attributes(b.syntax()));
                self.expr(&a, &b) && lgap == rgap
            }
            (None, None) => {
                lgap.extend(gap_before_end(ll));
                rgap.extend(gap_before_end(rl));
                lgap == rgap
            }
            _ => false,
        }
    }

    fn stmt(&mut self, l: &ast::Stmt, r: &ast::Stmt) -> bool {
        match (l, r) {
            (ast::Stmt::LetStmt(l), ast::Stmt::LetStmt(r)) => {
                // The pattern last: what it binds is for what comes after the statement.
                Eq::both(l.initializer(), r.initializer(), |a, b| self.expr(a, b))
                    && Eq::both(l.ty(), r.ty(), |a, b| self.ty(a, b))
                    && Eq::both(l.let_else().and_then(|e| e.block_expr()), r.let_else().and_then(|e| e.block_expr()), |a, b| {
                        self.block(a, b)
                    })
                    && self.pat_declared(l.pat(), r.pat())
            }
            (ast::Stmt::ExprStmt(l), ast::Stmt::ExprStmt(r)) => {
                l.semicolon_token().is_some() == r.semicolon_token().is_some() && Eq::both(l.expr(), r.expr(), |a, b| self.expr(a, b))
            }
            // clippy compares some items. `use` is the one that is common in a block.
            (ast::Stmt::Item(ast::Item::Use(l)), ast::Stmt::Item(ast::Item::Use(r))) => tokens_of(l.syntax()) == tokens_of(r.syntax()),
            _ => false,
        }
    }

    // ---- macros

    /// Calls of one macro of std's with the same tokens, where each name that is bound in the code means the same on both
    /// sides. What another macro makes of its tokens isn't known: it may write where it is called (`line!`, `file!`), as
    /// `dbg!` and the macros of the logging crates do, and then no two calls are the same. `todo!` and `unimplemented!`
    /// are never the same as another, which is clippy's.
    fn macro_call(&mut self, l: &ast::MacroCall, r: &ast::MacroCall) -> bool {
        let name = |m: &ast::MacroCall| m.path().map(|p| p.syntax().text().to_string().replace(char::is_whitespace, ""));
        let (Some(ln), Some(rn)) = (name(l), name(r)) else { return false };
        let last = ln.rsplit("::").next().unwrap_or("");
        let alone = !ln.contains("::") && super::pure_macros::of(l.syntax()).contains(&ln);
        if ln != rn || !self.side_effects || !(super::pure_macros::OF_STD.contains(&bare(last)) || alone) {
            return false;
        }
        let (lt, rt) = (tokens_of(l.syntax()), tokens_of(r.syntax()));
        if lt != rt {
            return false;
        }
        // A name that the code binds on one side and not on the other, or to another binding, is another value.
        let words = |tokens: &[(SyntaxKind, String)]| -> Vec<String> {
            let mut out = Vec::new();
            for (kind, text) in tokens {
                match kind {
                    SyntaxKind::IDENT => out.push(text.clone()),
                    SyntaxKind::STRING => {
                        out.extend(text.split(|c: char| c != '_' && !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from));
                    }
                    _ => {}
                }
            }
            out
        };
        words(&lt)
            .iter()
            .all(|w| self.left.find(w) == self.right.find(w) || (self.left.find(w).is_some() && self.left.find(w) == self.right.find(w)))
    }

    // ---- patterns

    /// Equal patterns, and what they bind is now a name on each side, the same one.
    fn pat_declared(&mut self, l: Option<ast::Pat>, r: Option<ast::Pat>) -> bool {
        let mut declared = Vec::new();
        let same = Eq::both(l, r, |a, b| self.pat(a, b, &mut declared));
        if same {
            for (l, r, id) in declared {
                self.left.names.push((l, id));
                self.right.names.push((r, id));
            }
        }
        same
    }

    fn pats(&mut self, l: Vec<ast::Pat>, r: Vec<ast::Pat>, declared: &mut Vec<(String, String, u32)>) -> bool {
        l.len() == r.len() && l.iter().zip(&r).all(|(a, b)| self.pat(a, b, declared))
    }

    fn pat(&mut self, l: &ast::Pat, r: &ast::Pat, declared: &mut Vec<(String, String, u32)>) -> bool {
        if self.depth >= DEEPEST {
            return false;
        }
        self.depth += 1;
        crate::work::step(1);
        let same = self.pat_inside(l, r, declared);
        self.depth -= 1;
        same
    }

    fn pat_inside(&mut self, l: &ast::Pat, r: &ast::Pat, declared: &mut Vec<(String, String, u32)>) -> bool {
        use ast::Pat as P;
        let (l, r) = (super::patterns::peel_pat(l.clone()), super::patterns::peel_pat(r.clone()));
        match (&l, &r) {
            (P::IdentPat(a), P::IdentPat(b)) => {
                let (a_binds, b_binds) = (super::patterns::is_binding(a), super::patterns::is_binding(b));
                if a_binds != b_binds {
                    return false;
                }
                let (Some(an), Some(bn)) = (a.name(), b.name()) else { return false };
                if !a_binds {
                    return an.text() == bn.text();
                }
                let same = a.ref_token().is_some() == b.ref_token().is_some()
                    && a.mut_token().is_some() == b.mut_token().is_some()
                    && Eq::both(a.pat(), b.pat(), |x, y| self.pat(x, y, declared));
                if same {
                    self.next += 1;
                    declared.push((an.text().to_string(), bn.text().to_string(), self.next));
                }
                same
            }
            (P::WildcardPat(_), P::WildcardPat(_)) | (P::RestPat(_), P::RestPat(_)) => true,
            (P::LiteralPat(a), P::LiteralPat(b)) => {
                a.minus_token().is_some() == b.minus_token().is_some()
                    && Eq::both(a.literal(), b.literal(), |x, y| literal(x).is_some() && literal(x) == literal(y))
            }
            (P::PathPat(a), P::PathPat(b)) => Eq::both(a.path(), b.path(), |x, y| self.path(x, y)),
            (P::RangePat(a), P::RangePat(b)) => {
                a.op_kind() == b.op_kind()
                    && Eq::both(a.start(), b.start(), |x, y| self.pat(x, y, declared))
                    && Eq::both(a.end(), b.end(), |x, y| self.pat(x, y, declared))
            }
            (P::TuplePat(a), P::TuplePat(b)) => self.pats(a.fields().collect(), b.fields().collect(), declared),
            (P::TupleStructPat(a), P::TupleStructPat(b)) => {
                Eq::both(a.path(), b.path(), |x, y| self.path(x, y)) && self.pats(a.fields().collect(), b.fields().collect(), declared)
            }
            (P::RecordPat(a), P::RecordPat(b)) => {
                if !Eq::both(a.path(), b.path(), |x, y| self.path(x, y)) {
                    return false;
                }
                let fields = |p: &ast::RecordPat| p.record_pat_field_list().map_or_default(|l| l.fields().collect::<Vec<_>>());
                let (af, bf) = (fields(a), fields(b));
                // `S { x }` has no name of the field but the one of its pattern.
                let name = |f: &ast::RecordPatField| match f.name_ref() {
                    Some(n) => Some(n.text().to_string()),
                    None => match f.pat()? {
                        ast::Pat::IdentPat(i) => Some(i.name()?.text().to_string()),
                        _ => None,
                    },
                };
                af.len() == bf.len()
                    && af.iter().zip(&bf).all(|(x, y)| {
                        name(x).is_some() && name(x) == name(y) && Eq::both(x.pat(), y.pat(), |p, q| self.pat(p, q, declared))
                    })
            }
            (P::RefPat(a), P::RefPat(b)) => {
                a.mut_token().is_some() == b.mut_token().is_some() && Eq::both(a.pat(), b.pat(), |x, y| self.pat(x, y, declared))
            }
            (P::SlicePat(a), P::SlicePat(b)) => self.pats(a.pats().collect(), b.pats().collect(), declared),
            _ => false,
        }
    }

    // ---- paths and types

    /// A path in an expression: a name that the code binds is the same if the other side's is the one that was matched
    /// with it.
    fn value_path(&mut self, l: &ast::Path, r: &ast::Path) -> bool {
        if let (Some(a), Some(b)) = (single(l), single(r)) {
            return match (self.left.find(&a), self.right.find(&b)) {
                (Some(x), Some(y)) => x == y,
                (None, None) => a == b,
                _ => false,
            };
        }
        // A path that isn't one name starts with something that isn't local.
        self.path(l, r)
    }

    fn path(&mut self, l: &ast::Path, r: &ast::Path) -> bool {
        let segments = |p: &ast::Path| -> Vec<ast::PathSegment> {
            std::iter::successors(Some(p.clone()), ast::Path::qualifier).filter_map(|q| q.segment()).collect()
        };
        let (ls, rs) = (segments(l), segments(r));
        ls.len() == rs.len()
            && l.coloncolon_token().is_some() == r.coloncolon_token().is_some()
            && ls.iter().zip(&rs).all(|(a, b)| self.segment(a, b))
    }

    fn segment(&mut self, l: &ast::PathSegment, r: &ast::PathSegment) -> bool {
        if l.type_anchor().is_some() || r.type_anchor().is_some() {
            return match (l.type_anchor(), r.type_anchor()) {
                (Some(a), Some(b)) => {
                    let types = |t: &ast::TypeAnchor| t.syntax().children().filter_map(ast::Type::cast).collect::<Vec<_>>();
                    let (at, bt) = (types(&a), types(&b));
                    a.as_token().is_some() == b.as_token().is_some()
                        && at.len() == bt.len()
                        && at.iter().zip(&bt).all(|(x, y)| self.ty(x, y))
                }
                _ => false,
            };
        }
        if !Eq::both(l.name_ref(), r.name_ref(), |a, b| a.text() == b.text()) {
            return false;
        }
        if l.parenthesized_arg_list().is_some() || r.parenthesized_arg_list().is_some() {
            return false;
        }
        Eq::both(l.generic_arg_list(), r.generic_arg_list(), |a, b| self.generic_args(a, b))
    }

    pub(in crate::syntax) fn generic_args(&mut self, l: &ast::GenericArgList, r: &ast::GenericArgList) -> bool {
        let (la, ra) = (l.generic_args().collect::<Vec<_>>(), r.generic_args().collect::<Vec<_>>());
        la.len() == ra.len()
            && la.iter().zip(&ra).all(|(a, b)| match (a, b) {
                (ast::GenericArg::TypeArg(a), ast::GenericArg::TypeArg(b)) => Eq::both(a.ty(), b.ty(), |x, y| self.ty(x, y)),
                (ast::GenericArg::LifetimeArg(a), ast::GenericArg::LifetimeArg(b)) => {
                    a.lifetime().map(|l| l.syntax().text().to_string()) == b.lifetime().map(|l| l.syntax().text().to_string())
                }
                (ast::GenericArg::ConstArg(a), ast::GenericArg::ConstArg(b)) => Eq::both(a.expr(), b.expr(), |x, y| self.expr(x, y)),
                (ast::GenericArg::AssocTypeArg(a), ast::GenericArg::AssocTypeArg(b)) => {
                    Eq::both(a.name_ref(), b.name_ref(), |x, y| x.text() == y.text()) && Eq::both(a.ty(), b.ty(), |x, y| self.ty(x, y))
                }
                _ => false,
            })
    }

    /// clippy's `eq_ty`, which knows slices, arrays, pointers, references, paths, tuples and `_`.
    pub(in crate::syntax) fn ty(&mut self, l: &ast::Type, r: &ast::Type) -> bool {
        if self.depth >= DEEPEST {
            return false;
        }
        self.depth += 1;
        crate::work::step(1);
        let same = self.ty_inside(l, r);
        self.depth -= 1;
        same
    }

    fn ty_inside(&mut self, l: &ast::Type, r: &ast::Type) -> bool {
        use ast::Type as T;
        let peel = |mut t: ast::Type| {
            while let ast::Type::ParenType(p) = &t {
                let Some(inner) = p.ty() else { break };
                t = inner;
            }
            t
        };
        match (&peel(l.clone()), &peel(r.clone())) {
            (T::SliceType(a), T::SliceType(b)) => Eq::both(a.ty(), b.ty(), |x, y| self.ty(x, y)),
            (T::ArrayType(a), T::ArrayType(b)) => {
                Eq::both(a.ty(), b.ty(), |x, y| self.ty(x, y))
                    && Eq::both(a.const_arg().and_then(|c| c.expr()), b.const_arg().and_then(|c| c.expr()), |x, y| self.expr(x, y))
            }
            (T::PtrType(a), T::PtrType(b)) => {
                a.mut_token().is_some() == b.mut_token().is_some() && Eq::both(a.ty(), b.ty(), |x, y| self.ty(x, y))
            }
            (T::RefType(a), T::RefType(b)) => {
                a.mut_token().is_some() == b.mut_token().is_some() && Eq::both(a.ty(), b.ty(), |x, y| self.ty(x, y))
            }
            (T::PathType(a), T::PathType(b)) => Eq::both(a.path(), b.path(), |x, y| self.path(x, y)),
            (T::TupleType(a), T::TupleType(b)) => {
                let (af, bf) = (a.fields().collect::<Vec<_>>(), b.fields().collect::<Vec<_>>());
                af.len() == bf.len() && af.iter().zip(&bf).all(|(x, y)| self.ty(x, y))
            }
            (T::InferType(_), T::InferType(_)) => true,
            _ => false,
        }
    }
}

/// What an expression is after `{}` is `()` and `{ return x }` is `return x`.
enum Reduced {
    Unit,
    Expr(ast::Expr),
}

fn reduce(e: ast::Expr) -> Reduced {
    match &e {
        ast::Expr::TupleExpr(t) if t.fields().next().is_none() => Reduced::Unit,
        ast::Expr::BlockExpr(b) if b.async_token().is_none() && b.const_token().is_none() && b.try_block_modifier().is_none() => {
            let Some(list) = b.stmt_list() else { return Reduced::Expr(e) };
            let stmts = statements(&list);
            match (stmts.as_slice(), list.tail_expr()) {
                ([], None) => {
                    // Only comments and space between the braces.
                    let words = list.syntax().children_with_tokens().filter(|t| {
                        !matches!(t.kind(), SyntaxKind::WHITESPACE | SyntaxKind::COMMENT | SyntaxKind::L_CURLY | SyntaxKind::R_CURLY)
                    });
                    if words.count() == 0 { Reduced::Unit } else { Reduced::Expr(e) }
                }
                ([], Some(ast::Expr::ReturnExpr(r))) => Reduced::Expr(ast::Expr::ReturnExpr(r)),
                ([ast::Stmt::ExprStmt(s)], None) => match s.expr() {
                    Some(ast::Expr::ReturnExpr(r)) => Reduced::Expr(ast::Expr::ReturnExpr(r)),
                    _ => Reduced::Expr(e),
                },
                _ => Reduced::Expr(e),
            }
        }
        _ => Reduced::Expr(e),
    }
}

/// The statements HIR has: a lone `;` is none.
fn statements(list: &ast::StmtList) -> Vec<ast::Stmt> {
    list.statements().filter(|s| !matches!(s, ast::Stmt::ExprStmt(e) if e.expr().is_none())).collect()
}

/// The tokens that `clippy` compares between statements: all but space and `;`.
fn significant(token: &SyntaxToken) -> Option<(SyntaxKind, String)> {
    (!matches!(token.kind(), SyntaxKind::WHITESPACE | SyntaxKind::SEMICOLON)).then(|| (token.kind(), token.text().to_string()))
}

/// The tokens of a block before its first statement or expression that clippy reads: its modifier and its brace.
fn block_opening(b: &ast::BlockExpr) -> Vec<(SyntaxKind, String)> {
    let mut out = Vec::new();
    for t in b.syntax().children_with_tokens().filter_map(NodeOrToken::into_token) {
        if t.kind() == SyntaxKind::UNSAFE_KW || t.kind() == SyntaxKind::CONST_KW {
            out.push((t.kind(), t.text().to_string()));
        }
    }
    out
}

/// The tokens in the statement list between the one before `node` and `node`, or the brace: as clippy sees the text
/// between two statements' spans.
fn gap_before(list: &ast::StmtList, node: &SyntaxNode) -> Vec<(SyntaxKind, String)> {
    let mut gap = Vec::new();
    let mut at = node.prev_sibling_or_token();
    while let Some(e) = at {
        crate::work::step(1);
        match &e {
            // The statement before is a node: the gap starts after it.
            NodeOrToken::Node(n) if ast::Stmt::can_cast(n.kind()) || ast::Expr::can_cast(n.kind()) => break,
            NodeOrToken::Node(_) => {}
            NodeOrToken::Token(t) => gap.extend(significant(t)),
        }
        at = e.prev_sibling_or_token();
    }
    // The statement before keeps its own `;`.
    let _ = list;
    gap.reverse();
    gap
}

/// The tokens after the last statement, up to and with the closing brace.
fn gap_before_end(list: &ast::StmtList) -> Vec<(SyntaxKind, String)> {
    let Some(close) = list.r_curly_token() else { return Vec::new() };
    let mut gap = Vec::new();
    let mut at = close.prev_sibling_or_token();
    gap.extend(significant(&close));
    let mut tokens = Vec::new();
    while let Some(e) = at {
        crate::work::step(1);
        match &e {
            NodeOrToken::Node(n) if ast::Stmt::can_cast(n.kind()) || ast::Expr::can_cast(n.kind()) => break,
            NodeOrToken::Node(_) => {}
            NodeOrToken::Token(t) => tokens.extend(significant(t)),
        }
        at = e.prev_sibling_or_token();
    }
    tokens.reverse();
    tokens.extend(gap);
    tokens
}

/// The tokens of the attributes that start `node`: they are between the statements, as far as clippy's spans go.
fn leading_attributes(node: &SyntaxNode) -> Vec<(SyntaxKind, String)> {
    let mut out = Vec::new();
    for element in counted(node.descendants_with_tokens()) {
        match element {
            NodeOrToken::Node(n) if n.kind() == SyntaxKind::ATTR => out.extend(tokens_of(&n)),
            NodeOrToken::Node(_) => {}
            NodeOrToken::Token(t) if t.kind().is_trivia() => {}
            NodeOrToken::Token(t) => {
                // The first token of the statement itself, unless it is inside an attribute.
                if !t.parent_ancestors().any(|a| a.kind() == SyntaxKind::ATTR) {
                    break;
                }
            }
        }
    }
    out
}

/// The tokens of `node`, with no space or comment.
fn tokens_of(node: &SyntaxNode) -> Vec<(SyntaxKind, String)> {
    node.descendants_with_tokens()
        .filter_map(NodeOrToken::into_token)
        .filter(|t| !t.kind().is_trivia())
        .map(|t| (t.kind(), t.text().to_string()))
        .collect()
}

/// The one name of a path of one segment, with no arguments.
fn single(p: &ast::Path) -> Option<String> {
    if p.qualifier().is_some() || p.coloncolon_token().is_some() {
        return None;
    }
    let segment = p.segment()?;
    if segment.generic_arg_list().is_some() || segment.type_anchor().is_some() {
        return None;
    }
    segment.name_ref().map(|n| n.text().to_string())
}

/// What a literal says, as rustc's constant evaluation sees it: the value, and the suffix. `1.0` and `1.00` are one
/// value, `"a"` and `r"a"` are one value, and `1` and `1u8` are two, since the types they get are not known here.
#[derive(Clone, PartialEq, Debug)]
enum Lit {
    Int(i128, String),
    Float(u64, String),
    Str(String),
    ByteStr(Vec<u8>),
    CStr(Vec<u8>),
    Char(char),
    Byte(u8),
    Bool(bool),
}

fn literal(l: &ast::Literal) -> Option<Lit> {
    use ast::AstToken;
    match l.kind() {
        ast::LiteralKind::IntNumber(n) => Some(Lit::Int(i128::try_from(n.value().ok()?).ok()?, n.suffix().unwrap_or_default().to_string())),
        ast::LiteralKind::FloatNumber(n) => {
            let suffix = n.suffix().unwrap_or_default().to_string();
            let text = n.text().replace('_', "");
            let number = text.strip_suffix(suffix.as_str()).unwrap_or(&text);
            Some(Lit::Float(number.parse::<f64>().ok()?.to_bits(), suffix))
        }
        ast::LiteralKind::String(s) => Some(Lit::Str(s.value().ok()?.into_owned())),
        ast::LiteralKind::ByteString(s) => Some(Lit::ByteStr(s.value().ok()?.into_owned())),
        ast::LiteralKind::CString(s) => Some(Lit::CStr(s.value().ok()?.into_owned())),
        ast::LiteralKind::Char(c) => c.value().ok().map(Lit::Char),
        ast::LiteralKind::Byte(b) => b.value().ok().map(Lit::Byte),
        ast::LiteralKind::Bool(b) => Some(Lit::Bool(b)),
    }
}

/// What an expression of literals comes to, as clippy's constant evaluation has it: `1 + 1` and `2`.
fn fold(e: &ast::Expr) -> Option<Lit> {
    fold_inside(e, 0)
}

fn fold_inside(e: &ast::Expr, depth: usize) -> Option<Lit> {
    use ast::{ArithOp, BinaryOp, CmpOp, LogicOp, Ordering, UnaryOp};
    if depth >= DEEPEST {
        return None;
    }
    match peel_parens(e.clone()) {
        ast::Expr::Literal(l) => literal(&l),
        ast::Expr::PrefixExpr(p) => match (p.op_kind()?, fold_inside(&p.expr()?, depth + 1)?) {
            (UnaryOp::Neg, Lit::Int(n, s)) => Some(Lit::Int(n.checked_neg()?, s)),
            (UnaryOp::Not, Lit::Bool(b)) => Some(Lit::Bool(!b)),
            _ => None,
        },
        ast::Expr::BinExpr(b) => {
            let (l, r) = (fold_inside(&b.lhs()?, depth + 1)?, fold_inside(&b.rhs()?, depth + 1)?);
            match (b.op_kind()?, l, r) {
                (BinaryOp::ArithOp(op), Lit::Int(x, s), Lit::Int(y, t)) if s == t => {
                    let v = match op {
                        ArithOp::Add => x.checked_add(y)?,
                        ArithOp::Sub => x.checked_sub(y)?,
                        ArithOp::Mul => x.checked_mul(y)?,
                        ArithOp::Div => x.checked_div(y)?,
                        ArithOp::Rem => x.checked_rem(y)?,
                        ArithOp::BitAnd => x & y,
                        ArithOp::BitOr => x | y,
                        ArithOp::BitXor => x ^ y,
                        ArithOp::Shl | ArithOp::Shr => return None,
                    };
                    Some(Lit::Int(v, s))
                }
                (BinaryOp::CmpOp(CmpOp::Eq { negated }), Lit::Int(x, s), Lit::Int(y, t)) if s == t => Some(Lit::Bool((x == y) != negated)),
                (BinaryOp::CmpOp(CmpOp::Ord { ordering, strict }), Lit::Int(x, s), Lit::Int(y, t)) if s == t => {
                    Some(Lit::Bool(match (ordering, strict) {
                        (Ordering::Less, true) => x < y,
                        (Ordering::Less, false) => x <= y,
                        (Ordering::Greater, true) => x > y,
                        (Ordering::Greater, false) => x >= y,
                    }))
                }
                (BinaryOp::LogicOp(LogicOp::And), Lit::Bool(x), Lit::Bool(y)) => Some(Lit::Bool(x && y)),
                (BinaryOp::LogicOp(LogicOp::Or), Lit::Bool(x), Lit::Bool(y)) => Some(Lit::Bool(x || y)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// An expression whose type is a primitive one, as far as its spelling tells.
fn is_primitive_value(e: &ast::Expr) -> bool {
    match peel_parens(e.clone()) {
        ast::Expr::Literal(_) => true,
        ast::Expr::CastExpr(c) => {
            matches!(c.ty(), Some(ast::Type::PathType(t)) if t.path().is_some_and(|p| p.qualifier().is_none() && matches!(p.syntax().text().to_string().as_str(), "u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "f32" | "f64" | "bool" | "char")))
        }
        _ => false,
    }
}
