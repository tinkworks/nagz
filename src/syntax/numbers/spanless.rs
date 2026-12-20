//! clippy's `SpanlessEq` for what is written: two expressions or patterns are the same when they say the same thing
//! apart from where and how they are spaced.
//!
//! clippy compares what the compiler made of them (its HIR), with the types of both. This compares the syntax, so it
//! says "same" only where the HIR would too, and "not the same" for what it can't know: a comparison of types, a
//! closure, a block, a macro call. The few things that need types are named where they are decided.

use super::super::bare;
use ra_ap_syntax::ast::{self, ArithOp, AstNode, BinaryOp, CmpOp, HasArgList, HasGenericArgs, HasName, Ordering, UnaryOp};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode};

/// A comparison of two expressions, which remembers the names that the patterns it has compared bind.
pub(in crate::syntax) struct Spanless {
    /// May the expressions have side effects? `false` is clippy's `eq_expr_value`: a call, a method call, an
    /// assignment and `?` are never the same as another.
    effects: bool,
    /// The names a pattern on the left binds, and the name the pattern on the right has at the same place.
    locals: Vec<(String, String)>,
}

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

fn peel_pat(mut pat: ast::Pat) -> Option<ast::Pat> {
    while let ast::Pat::ParenPat(p) = pat {
        pat = p.pat()?;
    }
    Some(pat)
}

/// The names of the types that are primitive, by what is written.
const PRIMITIVES: [&str; 17] =
    ["bool", "char", "str", "f32", "f64", "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize"];

/// Is `expr` of a primitive type, as far as what is written says: a literal, or a cast to one?
fn is_primitive(expr: &ast::Expr) -> bool {
    match expr {
        ast::Expr::Literal(_) => true,
        ast::Expr::ParenExpr(p) => p.expr().is_some_and(|e| is_primitive(&e)),
        ast::Expr::RefExpr(r) => r.expr().is_some_and(|e| is_primitive(&e)),
        ast::Expr::PrefixExpr(p) => p.op_kind() != Some(UnaryOp::Deref) && p.expr().is_some_and(|e| is_primitive(&e)),
        ast::Expr::CastExpr(c) => c.ty().is_some_and(|t| PRIMITIVES.contains(&text(t.syntax()).as_str())),
        _ => false,
    }
}

/// `op` as it is with its sides the other way round, as clippy's `swap_binop` has it: the commutative operators of a
/// primitive `left`, which is known only when it is written as one.
fn swapped(op: BinaryOp, left: &ast::Expr) -> Option<BinaryOp> {
    Some(match op {
        BinaryOp::CmpOp(CmpOp::Eq { .. }) | BinaryOp::LogicOp(_) => op,
        BinaryOp::CmpOp(CmpOp::Ord { ordering, strict }) => {
            let ordering = if ordering == Ordering::Less { Ordering::Greater } else { Ordering::Less };
            BinaryOp::CmpOp(CmpOp::Ord { ordering, strict })
        }
        BinaryOp::ArithOp(ArithOp::Add | ArithOp::Mul | ArithOp::BitAnd | ArithOp::BitOr | ArithOp::BitXor) if is_primitive(left) => op,
        _ => return None,
    })
}

/// The name of `name`, as the compiler has it.
fn name_of(name: &ast::NameRef) -> String {
    bare(name.text()).to_string()
}

fn path_text(path: Option<ast::Path>) -> Option<String> {
    path.map(|p| text(p.syntax()))
}

impl Spanless {
    pub(in crate::syntax) fn new(effects: bool) -> Spanless {
        Spanless { effects, locals: Vec::new() }
    }

    pub(in crate::syntax) fn expr(&mut self, left: &ast::Expr, right: &ast::Expr) -> bool {
        let (Some(left), Some(right)) = (peel(left.clone()), peel(right.clone())) else { return false };
        match (&left, &right) {
            (ast::Expr::Literal(l), ast::Expr::Literal(r)) => literal(l, r),
            (ast::Expr::PathExpr(l), ast::Expr::PathExpr(r)) => match (l.path(), r.path()) {
                (Some(l), Some(r)) => self.path(&l, &r),
                _ => false,
            },
            (ast::Expr::FieldExpr(l), ast::Expr::FieldExpr(r)) => {
                let name = l.name_ref().map(|n| name_of(&n));
                name.is_some() && name == r.name_ref().map(|n| name_of(&n)) && self.some(l.expr(), r.expr())
            }
            (ast::Expr::IndexExpr(l), ast::Expr::IndexExpr(r)) => self.some(l.base(), r.base()) && self.some(l.index(), r.index()),
            (ast::Expr::PrefixExpr(l), ast::Expr::PrefixExpr(r)) => {
                l.op_kind().is_some() && l.op_kind() == r.op_kind() && self.some(l.expr(), r.expr())
            }
            (ast::Expr::RefExpr(l), ast::Expr::RefExpr(r)) => {
                let kind = |e: &ast::RefExpr| (e.raw_token().is_some(), e.mut_token().is_some(), e.const_token().is_some());
                kind(l) == kind(r) && self.some(l.expr(), r.expr())
            }
            (ast::Expr::CastExpr(l), ast::Expr::CastExpr(r)) => {
                // The same type is the same text; `&'a u8` and `&u8` are the same to clippy too, and aren't here.
                let ty = l.ty().map(|t| text(t.syntax()));
                ty.is_some() && ty == r.ty().map(|t| text(t.syntax())) && self.some(l.expr(), r.expr())
            }
            (ast::Expr::TupleExpr(l), ast::Expr::TupleExpr(r)) => self.all(l.fields(), r.fields()),
            (ast::Expr::ArrayExpr(l), ast::Expr::ArrayExpr(r)) => {
                l.semicolon_token().is_none() && r.semicolon_token().is_none() && self.all(l.exprs(), r.exprs())
            }
            (ast::Expr::BinExpr(l), ast::Expr::BinExpr(r)) => self.binary(l, r),
            (ast::Expr::CallExpr(l), ast::Expr::CallExpr(r)) => {
                self.effects
                    && self.some(l.expr(), r.expr())
                    && match (l.arg_list(), r.arg_list()) {
                        (Some(l), Some(r)) => self.all(l.args(), r.args()),
                        _ => false,
                    }
            }
            (ast::Expr::MethodCallExpr(l), ast::Expr::MethodCallExpr(r)) => {
                let name = l.name_ref().map(|n| name_of(&n));
                self.effects
                    && name.is_some()
                    && name == r.name_ref().map(|n| name_of(&n))
                    && l.generic_arg_list().map(|g| text(g.syntax())) == r.generic_arg_list().map(|g| text(g.syntax()))
                    && self.some(l.receiver(), r.receiver())
                    && match (l.arg_list(), r.arg_list()) {
                        (Some(l), Some(r)) => self.all(l.args(), r.args()),
                        _ => false,
                    }
            }
            // `x?` is a call of `branch` in a `match`.
            (ast::Expr::TryExpr(l), ast::Expr::TryExpr(r)) => self.effects && self.some(l.expr(), r.expr()),
            (ast::Expr::BlockExpr(l), ast::Expr::BlockExpr(r)) => self.block(l, r),
            (ast::Expr::LetExpr(l), ast::Expr::LetExpr(r)) => self.pat_opt(l.pat(), r.pat()) && self.some(l.expr(), r.expr()),
            _ => false,
        }
    }

    /// Two blocks of one expression each, and what is written around it the same: `{ x }`. A block with a statement isn't
    /// compared, nor is an `async`, a `const`, a `gen` or a `try` one, which aren't blocks to clippy.
    fn block(&mut self, left: &ast::BlockExpr, right: &ast::BlockExpr) -> bool {
        /// The expression, and the tokens before it and after it in the block, but for spaces and `;`.
        fn parts(block: &ast::BlockExpr) -> Option<(ast::Expr, String, String)> {
            if block.async_token().is_some()
                || block.const_token().is_some()
                || block.gen_token().is_some()
                || block.try_block_modifier().is_some()
            {
                return None;
            }
            let list = block.stmt_list().filter(|l| l.statements().next().is_none())?;
            let tail = list.tail_expr()?;
            let range = tail.syntax().text_range();
            let (mut before, mut after) = (String::new(), String::new());
            for token in block.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token) {
                if matches!(token.kind(), SyntaxKind::WHITESPACE | SyntaxKind::SEMICOLON) || range.contains_range(token.text_range()) {
                    continue;
                }
                let side = if token.text_range().end() <= range.start() { &mut before } else { &mut after };
                side.push_str(token.text());
            }
            Some((tail, before, after))
        }
        match (parts(left), parts(right)) {
            (Some((l, lb, la)), Some((r, rb, ra))) => lb == rb && la == ra && self.expr(&l, &r),
            _ => false,
        }
    }

    fn some(&mut self, left: Option<ast::Expr>, right: Option<ast::Expr>) -> bool {
        match (left, right) {
            (Some(l), Some(r)) => self.expr(&l, &r),
            _ => false,
        }
    }

    fn all(&mut self, left: impl Iterator<Item = ast::Expr>, right: impl Iterator<Item = ast::Expr>) -> bool {
        let (left, right): (Vec<_>, Vec<_>) = (left.collect(), right.collect());
        left.len() == right.len() && left.iter().zip(&right).all(|(l, r)| self.expr(l, r))
    }

    fn binary(&mut self, left: &ast::BinExpr, right: &ast::BinExpr) -> bool {
        let (Some(l_op), Some(r_op)) = (left.op_kind(), right.op_kind()) else { return false };
        let (Some(ll), Some(lr), Some(rl), Some(rr)) = (left.lhs(), left.rhs(), right.lhs(), right.rhs()) else { return false };
        match (l_op, r_op) {
            // An assignment is a side effect.
            (BinaryOp::Assignment { op: l }, BinaryOp::Assignment { op: r }) => {
                self.effects && l == r && self.expr(&ll, &rl) && self.expr(&lr, &rr)
            }
            (BinaryOp::Assignment { .. }, _) | (_, BinaryOp::Assignment { .. }) => false,
            _ => {
                (l_op == r_op && self.expr(&ll, &rl) && self.expr(&lr, &rr))
                    || (swapped(l_op, &ll) == Some(r_op) && self.expr(&lr, &rl) && self.expr(&ll, &rr))
            }
        }
    }

    /// Do two paths name the same? The same text does, unless a pattern that was the same bound a name on one side that
    /// the other has another for.
    fn path(&self, left: &ast::Path, right: &ast::Path) -> bool {
        let (l, r) = (text(left.syntax()), text(right.syntax()));
        if left.qualifier().is_none() && right.qualifier().is_none() {
            if let Some((_, mapped)) = self.locals.iter().rev().find(|(name, _)| *name == l) {
                return *mapped == r;
            }
            if self.locals.iter().any(|(_, name)| *name == r) {
                return false;
            }
        }
        l == r
    }

    pub(in crate::syntax) fn pat(&mut self, left: &ast::Pat, right: &ast::Pat) -> bool {
        let (Some(left), Some(right)) = (peel_pat(left.clone()), peel_pat(right.clone())) else { return false };
        match (&left, &right) {
            (ast::Pat::WildcardPat(_), ast::Pat::WildcardPat(_)) | (ast::Pat::RestPat(_), ast::Pat::RestPat(_)) => true,
            (ast::Pat::IdentPat(l), ast::Pat::IdentPat(r)) => self.ident(l, r),
            (ast::Pat::PathPat(l), ast::Pat::PathPat(r)) => l.path().is_some() && path_text(l.path()) == path_text(r.path()),
            (ast::Pat::LiteralPat(_), ast::Pat::LiteralPat(_)) | (ast::Pat::RangePat(_), ast::Pat::RangePat(_)) => {
                text(left.syntax()) == text(right.syntax())
            }
            (ast::Pat::RefPat(l), ast::Pat::RefPat(r)) => {
                l.mut_token().is_some() == r.mut_token().is_some() && self.pat_opt(l.pat(), r.pat())
            }
            (ast::Pat::TuplePat(l), ast::Pat::TuplePat(r)) => self.pats(l.fields(), r.fields()),
            (ast::Pat::SlicePat(l), ast::Pat::SlicePat(r)) => self.pats(l.pats(), r.pats()),
            (ast::Pat::TupleStructPat(l), ast::Pat::TupleStructPat(r)) => {
                l.path().is_some() && path_text(l.path()) == path_text(r.path()) && self.pats(l.fields(), r.fields())
            }
            (ast::Pat::RecordPat(l), ast::Pat::RecordPat(r)) => {
                let fields = |p: &ast::RecordPat| p.record_pat_field_list().map(|l| l.fields().collect::<Vec<_>>());
                let (Some(lf), Some(rf)) = (fields(l), fields(r)) else { return false };
                l.path().is_some()
                    && path_text(l.path()) == path_text(r.path())
                    && lf.len() == rf.len()
                    && lf.iter().zip(&rf).all(|(l, r)| self.field(l, r))
            }
            // An or-pattern is never the same as another to clippy's comparison, nor is a `box`, a macro or a block.
            _ => false,
        }
    }

    fn pat_opt(&mut self, left: Option<ast::Pat>, right: Option<ast::Pat>) -> bool {
        match (left, right) {
            (Some(l), Some(r)) => self.pat(&l, &r),
            _ => false,
        }
    }

    fn pats(&mut self, left: impl Iterator<Item = ast::Pat>, right: impl Iterator<Item = ast::Pat>) -> bool {
        let (left, right): (Vec<_>, Vec<_>) = (left.collect(), right.collect());
        left.len() == right.len() && left.iter().zip(&right).all(|(l, r)| self.pat(l, r))
    }

    fn field(&mut self, left: &ast::RecordPatField, right: &ast::RecordPatField) -> bool {
        let name = |f: &ast::RecordPatField| match (f.name_ref(), f.pat()) {
            (Some(n), _) => Some(name_of(&n)),
            (None, Some(ast::Pat::IdentPat(p))) => p.name().map(|n| bare(n.text()).to_string()),
            _ => None,
        };
        name(left).is_some() && name(left) == name(right) && self.pat_opt(left.pat(), right.pat())
    }

    /// A name in a pattern is a binding, or a constant or a unit variant that is named. Which one needs what the names
    /// mean: a name that starts in lower case is taken for a binding, and one in upper case for the other.
    fn ident(&mut self, left: &ast::IdentPat, right: &ast::IdentPat) -> bool {
        let (Some(l), Some(r)) = (left.name(), right.name()) else { return false };
        let (l, r) = (bare(l.text()).to_string(), bare(r.text()).to_string());
        let mode = |p: &ast::IdentPat| (p.ref_token().is_some(), p.mut_token().is_some());
        let plain = |p: &ast::IdentPat| mode(p) == (false, false) && p.pat().is_none();
        let binds = |name: &str| name.chars().next().is_some_and(|c| c == '_' || c.is_lowercase());
        let alike = if plain(left) && plain(right) && l == r {
            true
        } else if (binds(&l) || !plain(left)) && (binds(&r) || !plain(right)) {
            mode(left) == mode(right)
                && match (left.pat(), right.pat()) {
                    (None, None) => true,
                    (Some(l), Some(r)) => self.pat(&l, &r),
                    _ => false,
                }
        } else {
            false
        };
        if alike {
            self.locals.push((l, r));
        }
        alike
    }
}

/// Two literals are the same when their values and suffixes are: `1` and `0x1` are, `1` and `1u8` aren't.
fn literal(left: &ast::Literal, right: &ast::Literal) -> bool {
    match (left.kind(), right.kind()) {
        (ast::LiteralKind::IntNumber(l), ast::LiteralKind::IntNumber(r)) => {
            l.value().is_ok() && l.value() == r.value() && l.suffix() == r.suffix()
        }
        _ => left.token().kind() == right.token().kind() && left.token().text() == right.token().text(),
    }
}

#[cfg(test)]
mod tests {
    use super::Spanless;
    use ra_ap_syntax::ast::{self, AstNode};
    use ra_ap_syntax::{Edition, SourceFile};

    fn exprs(a: &str, b: &str) -> (ast::Expr, ast::Expr) {
        let parse = |text: &str| {
            let file = SourceFile::parse(&format!("fn f() {{ if {text} {{}} }}"), Edition::CURRENT).tree();
            file.syntax().descendants().find_map(ast::IfExpr::cast).and_then(|i| i.condition()).expect("a condition")
        };
        (parse(a), parse(b))
    }

    fn same(effects: bool, a: &str, b: &str) -> bool {
        let (a, b) = exprs(a, b);
        Spanless::new(effects).expr(&a, &b)
    }

    #[test]
    fn what_is_written_the_same_is_the_same() {
        assert!(same(false, "a.b[1] + -c", "( a.b[0x1]  + -(c) )"));
        assert!(same(false, "x as u8", "x as u8"));
        assert!(!same(false, "x as u8", "x as u16"));
        assert!(!same(false, "1", "1u8"));
        assert!(!same(false, "a.b", "a.c"));
        assert!(same(false, "{ a }", "{  a }"));
        assert!(!same(false, "{ a }", "unsafe { a }"));
        assert!(!same(false, "{ a }", "{ /* b */ a }"));
        assert!(!same(false, "{ let b = 1; a }", "{ let b = 1; a }"));
        assert!(!same(false, "async { a }", "async { a }"));
        assert!(!same(false, "|| a", "|| a"));
        assert!(!same(false, "m!(a)", "m!(a)"));
    }

    #[test]
    fn a_call_is_a_side_effect_unless_they_are_allowed() {
        assert!(!same(false, "f(a)", "f(a)"));
        assert!(same(true, "f(a)", "f(a)"));
        assert!(!same(false, "a.f()", "a.f()"));
        assert!(same(true, "a.f::<u8>(1)", "a.f::<u8>(1)"));
        assert!(!same(true, "a.f::<u8>(1)", "a.f::<u16>(1)"));
        assert!(!same(false, "a?", "a?"));
        assert!(same(true, "a?", "a?"));
        assert!(!same(false, "a = 1", "a = 1"));
        assert!(same(true, "a += 1", "a += 1"));
    }

    #[test]
    fn the_sides_of_a_comparison_may_be_swapped() {
        assert!(same(false, "a < b", "b > a"));
        assert!(same(false, "a <= b", "b >= a"));
        assert!(same(false, "a == b", "b == a"));
        assert!(same(false, "a && b", "b && a"));
        assert!(!same(false, "a < b", "b < a"));
        assert!(!same(false, "a - b", "b - a"));
        // Only for a type that is known to be primitive.
        assert!(same(false, "1 + b", "b + 1"));
        assert!(!same(false, "a + b", "b + a"));
    }

    #[test]
    fn a_binding_that_the_same_patterns_make_is_the_same_name() {
        let same = |a: &str, b: &str| {
            let (a, b) = exprs(a, b);
            Spanless::new(true).expr(&a, &b)
        };
        assert!(same("let Some(x) = f() && x > 1", "let Some(y) = f() && y > 1"));
        assert!(!same("let Some(x) = f() && x > 1", "let Some(y) = f() && x > 1"));
        assert!(!same("let Some(x) = f()", "let None = f()"));
        assert!(!same("let A | B = f()", "let A | B = f()"));
        assert!(same("let Some(&mut x) = f()", "let Some(&mut y) = f()"));
        assert!(!same("let Some(ref x) = f()", "let Some(x) = f()"));
    }
}
