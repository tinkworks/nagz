//! `debug_assert_with_mut_call`, of clippy's `nursery`: `debug_assert!(a.pop().is_none())`, which a build without debug assertions leaves undone.
//!
//! Ported from `mutable_debug_assertion.rs` of clippy (rust-clippy at `rust-1.100.0`). It walks what is asserted, and at the first `&mut`, `if` or variable
//! that is borrowed as mutable it reports the expression that it went into last: for `a(1, &mut b)` that is the `1`. [`Walk`] goes the same way.
//! Whether a variable is borrowed so clippy asks rustc; here the function that is called says it, or the name of a method of std's.

use super::arguments::{self, OwnMacros};
use super::constructs::is_checked;
use super::idioms::peel_parens;
use super::options::ty::{Cx, Ty};
use super::scan::wanted;
use super::usages::late_start;
use super::{Place, bare};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasArgList, HasLoopBody, HasName};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, SyntaxToken, TextSize};

/// How many values the macro `name` of std's asserts something of, for one that is for a build with debug assertions.
fn values(name: &str) -> Option<usize> {
    match name {
        "debug_assert" => Some(1),
        "debug_assert_eq" | "debug_assert_ne" => Some(2),
        _ => None,
    }
}

/// Where the macro call `call`, of `name` with the arguments `tree`, has a finding, and what is said there. One in the arguments of another macro has none:
/// clippy asks for the outermost.
pub(super) fn check(
    call: &SyntaxNode,
    name: &SyntaxToken,
    tree: &SyntaxNode,
    config: &Config,
    own: &OwnMacros<'_>,
    outside: Option<&Place<'_>>,
) -> Vec<(TextSize, String)> {
    let name = bare(name.text());
    let Some(count) = values(name).filter(|_| outside.is_none() && wanted(Lint::DebugAssertWithMutCall)) else { return Vec::new() };
    if !ast::MacroCall::cast(call.clone()).is_some_and(|c| arguments::is_std(&c, own))
        || own.is_like_std(name, call)
        || !is_checked(call, config, None)
    {
        return Vec::new();
    }
    let Some((all, in_file)) = arguments::given(tree, own.year) else { return Vec::new() };
    let place = Place { call, outside: None, format: Some(count), depth: 0 };
    let asserted = all.arg_list().into_iter().flat_map(|l| l.args()).take(count);
    let found = asserted.filter_map(|value| {
        let mut walk = Walk { own, place: &place, last: Last::Nothing };
        if walk.goes_on(&value) {
            return None;
        }
        match walk.last {
            Last::At(start) => in_file(start),
            Last::Nothing | Last::Written => None,
        }
    });
    found.map(|start| (start, format!("do not call a function with mutable arguments inside of `{name}!`"))).collect()
}

/// The expression that was gone into last.
#[derive(Clone, Copy)]
enum Last {
    Nothing,
    At(TextSize),
    /// One that a macro or a `?` writes: where clippy says it is isn't known here.
    Written,
}

struct Walk<'a, 'o> {
    own: &'a OwnMacros<'o>,
    place: &'a Place<'a>,
    last: Last,
}

impl Walk<'_, '_> {
    fn enter(&mut self, e: &SyntaxNode) {
        self.last = Last::At(late_start(e));
    }

    fn all(&mut self, all: impl IntoIterator<Item = Option<ast::Expr>>) -> bool {
        all.into_iter().flatten().all(|e| self.goes_on(&e))
    }

    /// Goes through `e`, and says whether nothing that is mutable was found.
    fn goes_on(&mut self, e: &ast::Expr) -> bool {
        use ast::Expr;
        crate::work::step(1);
        let node = e.syntax();
        match e {
            Expr::ParenExpr(p) => return self.all([p.expr()]),
            Expr::RefExpr(r) if r.mut_token().is_some() && r.raw_token().is_none() => return false,
            Expr::IfExpr(_) => return false,
            Expr::PathExpr(p) => return !self.is_borrowed_as_mutable(p),
            Expr::AwaitExpr(_) => return true,
            Expr::MacroExpr(m) => return self.macro_goes_on(m),
            // What it goes over, and then the `next(&mut ..)` of its iterator, which is said to be there.
            Expr::ForExpr(f) => {
                self.enter(node);
                if self.all([f.iterable()])
                    && let Some(over) = f.iterable()
                {
                    self.enter(over.syntax());
                }
                return false;
            }
            _ => self.enter(node),
        }
        match e {
            // It is an `if` in a `loop`.
            Expr::WhileExpr(_) => false,
            Expr::BinExpr(b) if matches!(b.op_kind(), Some(ast::BinaryOp::Assignment { .. })) => self.all([b.rhs(), b.lhs()]),
            Expr::BinExpr(b) => self.all([b.lhs(), b.rhs()]),
            Expr::CallExpr(c) => self.all([c.expr()]) && self.all(c.arg_list().into_iter().flat_map(|l| l.args()).map(Some)),
            Expr::MethodCallExpr(m) => self.all([m.receiver()]) && self.all(m.arg_list().into_iter().flat_map(|l| l.args()).map(Some)),
            Expr::MatchExpr(m) => {
                let arms = m.match_arm_list().into_iter().flat_map(|l| l.arms());
                self.all([m.expr()]) && self.all(arms.flat_map(|arm| [arm.guard().and_then(|g| g.condition()), arm.expr()]))
            }
            Expr::ClosureExpr(c) => self.all([c.body()]),
            Expr::LoopExpr(l) => l.loop_body().is_none_or(|b| self.block(&b)),
            Expr::BlockExpr(b) => self.block(b),
            Expr::TryExpr(t) => {
                let goes_on = self.all([t.expr()]);
                if goes_on {
                    self.last = Last::Written;
                }
                goes_on
            }
            Expr::RecordExpr(r) => {
                let list = r.record_expr_field_list();
                let spread = list.as_ref().and_then(ast::RecordExprFieldList::spread);
                self.all(list.into_iter().flat_map(|l| l.fields()).map(|f| f.expr())) && self.all([spread])
            }
            Expr::ArrayExpr(a) if a.semicolon_token().is_some() => self.all([a.exprs().next()]),
            // The rest have their parts in the order that they are written in.
            _ => self.all(node.children().filter_map(Expr::cast).map(Some)),
        }
    }

    fn block(&mut self, block: &ast::BlockExpr) -> bool {
        let Some(list) = block.stmt_list() else { return true };
        list.statements().all(|s| match s {
            ast::Stmt::ExprStmt(s) => self.all([s.expr()]),
            ast::Stmt::LetStmt(s) => {
                let other = s.let_else().and_then(|e| e.block_expr());
                self.all([s.initializer()]) && other.is_none_or(|b| self.goes_on(&ast::Expr::BlockExpr(b)))
            }
            ast::Stmt::Item(_) => true,
        }) && self.all([list.tail_expr()])
    }

    /// [`Walk::goes_on`] for the call of a macro. One that isn't known ends the walk, as what it writes may have anything in it.
    fn macro_goes_on(&mut self, m: &ast::MacroExpr) -> bool {
        self.last = Last::Written;
        let Some(call) = m.macro_call().filter(|c| arguments::is_known_std(c, self.own)) else { return false };
        let Some((name, tree)) = arguments::name_and_tree(call.syntax()) else { return false };
        match bare(name.text()) {
            "cfg" | "column" | "concat" | "env" | "file" | "include_bytes" | "include_str" | "line" | "module_path" | "option_env"
            | "stringify" => true,
            // Not followed: a finding in it would be missed, and none is said to be elsewhere.
            _ => !super::any_token(&tree, |kind, text| {
                matches!(SyntaxKind::from(kind), SyntaxKind::MUT_KW | SyntaxKind::IF_KW | SyntaxKind::FOR_KW | SyntaxKind::WHILE_KW)
                    || takes_mut_self(bare(text))
            }),
        }
    }

    /// Is the variable `p` borrowed as mutable where it is, with no `&mut` written: is a method called on it that takes `&mut self`, or is it a `&mut` that a
    /// function is given which asks for one?
    fn is_borrowed_as_mutable(&self, p: &ast::PathExpr) -> bool {
        let node = p.syntax();
        let mut whole = node.clone();
        while let Some(around) = whole.parent().filter(|n| n.kind() == SyntaxKind::PAREN_EXPR) {
            whole = around;
        }
        let Some(name) = p.path().filter(|p| p.qualifier().is_none()).and_then(|p| p.segment()?.name_ref()) else { return false };
        let name = bare(name.text());
        let Some(parent) = whole.parent() else { return false };
        let cx = Cx::new(node, Some(self.place));
        let of = cx.expr(&ast::Expr::PathExpr(p.clone()));
        if let Some(call) = ast::MethodCallExpr::cast(parent.clone()) {
            let Some(method) = call.name_ref() else { return false };
            let method = bare(method.text());
            let is_mutable = matches!(of, Ty::Ref(_, true));
            return match of.peeled() {
                Ty::Adt(adt) => {
                    let found = cx.methods_of(&adt, method);
                    !found.is_empty() && found.iter().all(asks_for_mut_self)
                }
                Ty::Option(_) => matches!(method, "as_mut" | "get_or_insert" | "get_or_insert_with" | "insert" | "replace" | "take"),
                Ty::Str | Ty::Prim | Ty::Result(_) | Ty::Sure(_) | Ty::Lock(_) | Ty::Path => false,
                _ => takes_mut_self(method) && !cx.facts.defs.contains_key(method) && (is_mutable || self.is_a_mut_binding(name)),
            };
        }
        // An argument, of a function of the file alone.
        if parent.kind() != SyntaxKind::ARG_LIST || !matches!(of, Ty::Ref(_, true)) {
            return false;
        }
        let Some(at) = parent.children().position(|n| n == whole) else { return false };
        let Some(call) = parent.parent().and_then(ast::CallExpr::cast) else { return false };
        let Some(ast::Expr::PathExpr(callee)) = call.expr().and_then(peel_parens) else { return false };
        let Some(called) = callee.path().filter(|p| p.qualifier().is_none()).and_then(|p| p.segment()?.name_ref()) else { return false };
        // A method of the name isn't what is called.
        let of_a_type = |item: &&SyntaxNode| item.parent().is_some_and(|l| l.kind() == SyntaxKind::ASSOC_ITEM_LIST);
        let mut functions = cx.facts.defs.get(bare(called.text())).into_iter().flatten().filter(|item| !of_a_type(item));
        let (Some(one), None) = (functions.next(), functions.next()) else { return false };
        let parameter = ast::Fn::cast(one.clone()).and_then(|f| f.param_list()?.params().nth(at)?.ty());
        matches!(parameter, Some(ast::Type::RefType(r)) if r.mut_token().is_some())
    }

    /// Is `name` bound by a `mut name` in the function around the call?
    fn is_a_mut_binding(&self, name: &str) -> bool {
        let Some(function) = self.place.call.ancestors().find(|n| n.kind() == SyntaxKind::FN) else { return false };
        let mut patterns = super::walk::nodes(&function, |kind| kind == SyntaxKind::IDENT_PAT).filter_map(ast::IdentPat::cast);
        patterns.any(|p| p.mut_token().is_some() && p.name().is_some_and(|n| bare(n.text()) == name))
    }
}

/// Does `method` take `&mut self`?
fn asks_for_mut_self(method: &ast::Fn) -> bool {
    let this = method.param_list().and_then(|l| l.self_param());
    this.is_some_and(|s| {
        (s.amp_token().is_some() && s.mut_token().is_some()) || matches!(s.ty(), Some(ast::Type::RefType(r)) if r.mut_token().is_some())
    })
}

/// Is `method` one that takes `&mut self` in the collections, the iterators or the readers of std's?
fn takes_mut_self(method: &str) -> bool {
    matches!(
        method,
        "all"
            | "any"
            | "append"
            | "by_ref"
            | "clear"
            | "dedup"
            | "drain"
            | "extend"
            | "first_mut"
            | "get_mut"
            | "insert"
            | "iter_mut"
            | "last_mut"
            | "next"
            | "next_back"
            | "nth"
            | "nth_back"
            | "pop"
            | "pop_back"
            | "pop_first"
            | "pop_front"
            | "pop_last"
            | "position"
            | "push"
            | "push_back"
            | "push_front"
            | "push_str"
            | "read_to_end"
            | "read_to_string"
            | "remove"
            | "retain"
            | "reverse"
            | "sort"
            | "sort_by"
            | "sort_by_key"
            | "sort_unstable"
            | "swap"
            | "swap_remove"
            | "truncate"
            | "values_mut"
    )
}

/// What the lint gets wrong ([`Lint::gap`]).
pub(crate) const GAP: &str = "a variable that is borrowed as mutable without a `&mut` is known by a method of the file, by the name of one of std's that is called on a `mut` variable or a \
     `&mut` (a type of another file may have one of that name that takes `&self`, and is reported), and as the argument of a function of the file; any other is missed, and so is what comes \
     after the call of another macro in what is asserted, or is in its arguments; an assertion that a macro that nagz can't expand writes or gets; code under a `cfg` that nagz can't tell to be on here";

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::Lint;

    // The places and the answers in these tests are clippy 1.100.1's (2026-12-30).

    /// The columns of the findings in a function with `body`.
    fn columns(body: &str) -> Vec<u32> {
        let items = "fn m(_: &mut u8) -> bool { true } fn n(_: u8, _: &mut u8) -> bool { true } fn s(_: &u8) -> bool { true } fn g<T>(_: T) -> bool { true }\nstruct W { v: Vec<u8> } impl W { fn t(&mut self) -> bool { true } fn u(&self) -> bool { true } }";
        let head = "fn f(mut x: u8, r: &mut u8, mut v: Vec<u8>, mut w: W, o: Vec<u8>) {";
        let text = format!("{items}\n{head}\n{body}\n}}");
        places(Lint::DebugAssertWithMutCall, &text).into_iter().map(|(_, column)| column).collect()
    }

    #[test]
    fn what_is_gone_into_last_is_reported() {
        for (value, want) in [
            ("m(&mut x)", Some(15)),
            ("!m(&mut x)", Some(16)),
            ("n(1, &mut x)", Some(17)),
            ("n(x, &mut x)", Some(15)),
            ("(&mut x) == &mut 1", Some(15)),
            ("x == 1 && if x == 1 { true } else { false }", Some(20)),
            ("{ while x > 1 { x -= 1; } true }", Some(17)),
            ("{ for i in 0..1 { x = i; } true }", Some(26)),
            ("{ x = { m(&mut 1); 2 }; true }", Some(23)),
            ("{ let y = m(&mut 1); y }", Some(25)),
            ("[1, 2].iter().any(|y| m(&mut 1))", Some(37)),
            ("(x, m(&mut 1)).1", Some(19)),
            ("W { v: { m(&mut 1); vec![] } }.v.is_empty()", Some(24)),
            ("(|| m(&mut 1))()", Some(19)),
            ("match x { 1 if m(&mut 1) => true, _ => false }", Some(30)),
            ("if x == 1 { true } else { false }", None),
            ("x == 1", None),
            ("s(&x)", None),
            ("async { m(&mut x) }.await", None),
        ] {
            assert_eq!(columns(&format!("debug_assert!({value});")), want.into_iter().collect::<Vec<u32>>(), "{value}");
        }
    }

    #[test]
    fn a_variable_that_is_borrowed_as_mutable_is_found() {
        for (value, is_found) in [
            ("v.pop().is_none()", true),
            ("(v.pop()).is_none()", true),
            ("v.iter_mut().next().is_none()", true),
            ("w.t()", true),
            ("m(r)", true),
            ("w.u()", false),
            ("w.v.pop().is_none()", false),
            ("v.is_empty()", false),
            ("s(r)", false),
            ("g(r)", false),
            ("r.checked_add(1).is_none()", false),
            ("*r == 1", false),
            ("v[0] == 1", false),
        ] {
            assert_eq!(columns(&format!("debug_assert!({value});")).len(), usize::from(is_found), "{value}");
        }
        assert_eq!(columns("let mut i = v.iter(); debug_assert!(i.next().is_none()); debug_assert!(i.len() == 1);"), [37]);
    }

    #[test]
    fn which_assertions_are_looked_at() {
        for (body, want) in [
            ("debug_assert_eq!(v.pop(), v.pop());", 2),
            ("debug_assert_ne!(1, 2, \"{}\", m(&mut 1));", 0),
            ("debug_assert!(m(&mut 1), \"a {}\", 1);", 1),
            ("std::debug_assert!(m(&mut 1));", 1),
            ("assert!(m(&mut 1));", 0),
            ("vec![debug_assert!(m(&mut 1))];", 0),
        ] {
            assert_eq!(columns(body).len(), want, "{body}");
        }
        let text = "fn f() { debug_assert_eq!(1, a(&mut 1)); }";
        let message = "do not call a function with mutable arguments inside of `debug_assert_eq!`".to_string();
        assert_eq!(found(Lint::DebugAssertWithMutCall, text), [(1, 30, message)]);
        assert_eq!(
            places(Lint::DebugAssertWithMutCall, "macro_rules! debug_assert { ($e:expr) => {} }\nfn f() { debug_assert!(a(&mut 1)); }"),
            []
        );
    }

    #[test]
    fn it_is_off_until_something_turns_it_on() {
        let text = "fn f() { debug_assert!(a(&mut 1)); }";
        let count = |text: &str| {
            crate::lint_source(text, &crate::Config::default()).iter().filter(|f| f.lint == Lint::DebugAssertWithMutCall).count()
        };
        assert_eq!(count(text), 0);
        assert_eq!(count(&format!("#![warn(clippy::nursery)]\n{text}")), 1);
    }
}
