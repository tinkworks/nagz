//! `implicit_return`, of clippy's `restriction` group: what a function, a closure or an `async` block gives without a `return`.
//!
//! Ported from `implicit_return.rs` of clippy (rust-clippy at `rust-1.100.0`), a late pass that asks for two types. A body of type `()` or `!` is left
//! alone: a function says that where it is written, and for a closure [`Kind`] goes by how its value is written. And a call that never
//! returns gives nothing, which [`never_returns`] tells.

use super::arguments::{self, OwnMacros};
use super::calls::has_a;
use super::constructs::is_checked;
use super::idioms::peel_parens;
use super::options::facts::facts;
use super::options::ty::{Cx, Ty};
use super::scan::{Demand, wanted};
use super::usages::late_start;
use super::values::{called, never_returns, path_of};
use super::{Place, Sink, bare};
use crate::returns::is_a_body;
use crate::source::{is_builtin, own_attrs};
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasLoopBody};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};

/// The lint of this module.
pub(super) const LINTS: &[Lint] = &[Lint::ImplicitReturn];

const ANY: Demand = Demand::of(LINTS);

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::BLOCK_EXPR | SyntaxKind::CLOSURE_EXPR | SyntaxKind::FN)
}

/// Can the token have the lint find something in the arguments of a macro of std's? `solid` is the kind of the token before it that is no space. A function
/// there is looked at for other lints too.
pub(super) fn may_matter(kind: SyntaxKind, solid: SyntaxKind) -> bool {
    use SyntaxKind as K;
    match kind {
        K::ASYNC_KW => ANY.is_there(),
        // The first `|` of a closure.
        K::PIPE => !matches!(solid, K::IDENT | K::R_PAREN | K::R_BRACK | K::R_CURLY | K::INT_NUMBER) && ANY.is_there(),
        _ => false,
    }
}

/// Is the lint on?
pub(super) fn is_on() -> bool {
    ANY.is_there()
}

/// Run the lint on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !wanted(Lint::ImplicitReturn) || !(node.kind() == SyntaxKind::FN || is_a_body(node)) {
        return;
    }
    // Clippy leaves a body alone that a macro is given and puts into a function or a closure of its own.
    let is_from_elsewhere = |body: &SyntaxNode| own.is_written(node) != own.is_written(body);
    let mut tails = Tails { own, outside, found: Vec::new() };
    let is_known = if let Some(function) = ast::Fn::cast(node.clone()) {
        let Some(body) = function.body().filter(|_| function.gen_token().is_none()) else { return };
        // What an `async` one gives is a future to clippy, also where it says nothing of what comes of that.
        let gives_something = || function.ret_type().and_then(|r| r.ty()).is_some_and(|ty| !gives_nothing(&ty));
        if function.async_token().is_none() && !gives_something() {
            return;
        }
        if is_from_elsewhere(body.syntax()) {
            return;
        }
        tails.of(&ast::Expr::BlockExpr(body));
        true
    } else if let Some(closure) = ast::ClosureExpr::cast(node.clone()) {
        let Some(body) = closure.body().filter(|_| closure.gen_token().is_none()) else { return };
        let ty = closure.ret_type().and_then(|r| r.ty());
        let is_async = closure.async_token().is_some();
        // What a macro writes isn't of the closure around its call, for clippy, and it takes a range for something that is written so.
        if !is_async && ty.as_ref().is_some_and(gives_nothing)
            || matches!(peel_parens(body.clone()), Some(ast::Expr::MacroExpr(_) | ast::Expr::RangeExpr(_)))
        {
            return;
        }
        if is_from_elsewhere(body.syntax()) {
            return;
        }
        tails.of(&body);
        let gives_nothing = || tails.found.iter().any(|tail| tails.kind(&tail.value) == Some(Kind::Nothing));
        is_async || ty.is_some_and(|ty| !matches!(ty, ast::Type::InferType(_))) || (is_asked_for_a_value(&closure) && !gives_nothing())
    } else {
        let Some(list) = ast::BlockExpr::cast(node.clone()).and_then(|b| b.stmt_list()) else { return };
        tails.list(&list);
        false
    };
    // A macro may write it anew, and then clippy says something else of it, or somewhere else.
    if tails.found.is_empty() || own_attrs(node).any(|a| !is_builtin(&a) && !a.starts_with("cfg") && a != "test") {
        return;
    }
    // They have one type, so one of them says it for all.
    if !is_known && !tails.found.iter().find_map(|tail| tails.kind(&tail.value)).is_some_and(|kind| kind == Kind::Value) {
        return;
    }
    if !is_checked(node, config, outside) {
        return;
    }
    for Tail { node: tail, .. } in &tails.found {
        // Hardly any has an attribute of its own around it, and what is around the body is the same for all.
        let mut within = tail.ancestors().take_while(|n| n != node);
        if !within.any(|n| has_a(&n, SyntaxKind::ATTR)) || is_checked(tail, config, outside) {
            sink(Lint::ImplicitReturn, tail, late_start(tail), "missing `return` statement".into());
        }
    }
}

/// Is `ty` written as `()` or `!`?
fn gives_nothing(ty: &ast::Type) -> bool {
    match ty {
        ast::Type::NeverType(_) => true,
        ast::Type::ParenType(p) => p.ty().is_some_and(|t| gives_nothing(&t)),
        ast::Type::TupleType(t) => t.fields().next().is_none(),
        _ => false,
    }
}

/// Is `closure` given to a method of std's that makes something of what it gives, by the name of that method? One that `map` calls may give nothing, which
/// clippy has two lints on.
fn is_asked_for_a_value(closure: &ast::ClosureExpr) -> bool {
    let call = closure.syntax().parent().filter(|l| l.kind() == SyntaxKind::ARG_LIST).and_then(|l| l.parent());
    let named = |call: Option<SyntaxNode>| call.and_then(ast::MethodCallExpr::cast).and_then(|c| c.name_ref());
    // `a.map(|x| f(x)).is_some()` asks for nothing that `f` gives.
    let next = named(call.as_ref().and_then(SyntaxNode::parent));
    if next.is_some_and(|n| matches!(n.text(), "is_err" | "is_none" | "is_ok" | "is_some")) {
        return false;
    }
    let name = named(call);
    name.is_some_and(|n| {
        matches!(
            n.text(),
            "all"
                | "and_then"
                | "any"
                | "binary_search_by"
                | "binary_search_by_key"
                | "dedup_by"
                | "dedup_by_key"
                | "filter"
                | "filter_map"
                | "find"
                | "find_map"
                | "flat_map"
                | "is_err_and"
                | "is_none_or"
                | "is_ok_and"
                | "is_some_and"
                | "map"
                | "map_err"
                | "map_while"
                | "max_by"
                | "max_by_key"
                | "min_by"
                | "min_by_key"
                | "ok_or_else"
                | "partition"
                | "position"
                | "retain"
                | "rposition"
                | "skip_while"
                | "sort_by"
                | "sort_by_cached_key"
                | "sort_by_key"
                | "sort_unstable_by"
                | "sort_unstable_by_key"
                | "take_while"
        )
    })
}

/// What the way a value is written says of its type.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// It is `()`.
    Nothing,
    /// It is neither that nor `!`.
    Value,
}

/// A place that gives the value of a body.
struct Tail {
    /// What is reported.
    node: SyntaxNode,
    /// The value: that of a `break` for one.
    value: ast::Expr,
}

/// The places that give the value of a body, but for a `return`.
struct Tails<'a, 'o> {
    own: &'a OwnMacros<'o>,
    outside: Option<&'a Place<'a>>,
    found: Vec<Tail>,
}

impl Tails<'_, '_> {
    fn list(&mut self, list: &ast::StmtList) {
        // Without one the block gives `()` or nothing.
        if let Some(tail) = list.tail_expr() {
            self.of(&tail);
        }
    }

    fn of(&mut self, e: &ast::Expr) {
        crate::work::step(1);
        match e {
            ast::Expr::ParenExpr(p) => _ = p.expr().map(|inner| self.of(&inner)),
            ast::Expr::BlockExpr(b) if is_run_here(b) => _ = b.stmt_list().map(|list| self.list(&list)),
            // One without an `else` gives `()`.
            ast::Expr::IfExpr(i) => {
                let Some(last) = i.else_branch() else { return };
                _ = i.then_branch().map(|b| self.of(&ast::Expr::BlockExpr(b)));
                match last {
                    ast::ElseBranch::Block(b) => self.of(&ast::Expr::BlockExpr(b)),
                    ast::ElseBranch::IfExpr(i) => self.of(&ast::Expr::IfExpr(i)),
                }
            }
            ast::Expr::MatchExpr(m) => {
                let arms = counted(m.match_arm_list().into_iter().flat_map(|l| l.arms()));
                arms.filter_map(|arm| arm.expr()).for_each(|e| self.of(&e));
            }
            ast::Expr::LoopExpr(l) => self.breaks(l),
            ast::Expr::ReturnExpr(_) => {}
            ast::Expr::CallExpr(_) | ast::Expr::MethodCallExpr(_) if self.never_returns(e.syntax()) => {}
            ast::Expr::MacroExpr(m) if !self.is_a_value_of_std_s(m) => {}
            _ => self.found.push(Tail { node: e.syntax().clone(), value: e.clone() }),
        }
    }

    fn never_returns(&self, call: &SyntaxNode) -> bool {
        let Some(name) = called(call) else { return false };
        // Those of std's are functions, so that a method is asked for in the file alone, and none makes a tuple struct or a variant.
        let may_be_std_s = call.kind() == SyntaxKind::CALL_EXPR && !name.starts_with(char::is_uppercase);
        (may_be_std_s || facts(call, self.outside).defs.contains_key(&name)) && never_returns(&name, || path_of(call), call, self.outside)
    }

    /// Is `e` the call of a macro of std's that gives a value? One that isn't known may write the end of the body, or a `return`.
    fn is_a_value_of_std_s(&self, e: &ast::MacroExpr) -> bool {
        const NAMES: &[&str] = &[
            "cfg",
            "column",
            "concat",
            "dbg",
            "env",
            "file",
            "format",
            "format_args",
            "include_bytes",
            "include_str",
            "line",
            "matches",
            "module_path",
            "option_env",
            "stringify",
            "vec",
            "write",
            "writeln",
        ];
        let Some(call) = e.macro_call() else { return false };
        let name = call.path().and_then(|p| p.segment()?.name_ref());
        name.is_some_and(|n| NAMES.contains(&bare(n.text()))) && arguments::is_known_std(&call, self.own)
    }

    /// Each `break` of the loop `l` that has a value, reported whole.
    fn breaks(&mut self, l: &ast::LoopExpr) {
        use SyntaxKind as K;
        let label = l.label().and_then(|l| l.lifetime()).map(|l| l.text().to_string());
        let mut todo: Vec<(SyntaxNode, bool)> = l.loop_body().map(|b| (b.syntax().clone(), false)).into_iter().collect();
        let from = self.found.len();
        // Whether one is in another loop, whose own `break`s have no label.
        while let Some((node, is_deeper)) = todo.pop() {
            crate::work::step(1);
            match node.kind() {
                K::CLOSURE_EXPR | K::CONST_ARG | K::MACRO_CALL => continue,
                K::BLOCK_EXPR if ast::BlockExpr::cast(node.clone()).is_some_and(|b| !is_run_here(&b)) => continue,
                kind if ast::Item::can_cast(kind) => continue,
                _ => {}
            }
            if let Some(e) = ast::BreakExpr::cast(node.clone()) {
                let to = e.lifetime().map(|l| l.text().to_string());
                let is_its = if to.is_some() { to == label } else { !is_deeper };
                if let Some(value) = e.expr().filter(|_| is_its) {
                    self.found.push(Tail { node: node.clone(), value });
                }
            }
            let is_deeper = is_deeper || (matches!(node.kind(), K::FOR_EXPR | K::LOOP_EXPR | K::WHILE_EXPR));
            todo.extend(counted(node.children()).map(|child| (child, is_deeper)));
        }
        self.found[from..].sort_by_key(|tail| tail.node.text_range().start());
    }

    /// What `value` says of its type, where that is something.
    fn kind(&self, value: &ast::Expr) -> Option<Kind> {
        let of = |is_a_value: bool| Some(if is_a_value { Kind::Value } else { Kind::Nothing });
        match peel_parens(value.clone())? {
            ast::Expr::TupleExpr(t) => of(t.fields().next().is_some()),
            ast::Expr::ForExpr(_) | ast::Expr::WhileExpr(_) => of(false),
            ast::Expr::BinExpr(b) => of(!matches!(b.op_kind()?, ast::BinaryOp::Assignment { .. })),
            // A place is hardly ever a `()`, and nothing else is asked for by its name.
            ast::Expr::ArrayExpr(_)
            | ast::Expr::CastExpr(_)
            | ast::Expr::ClosureExpr(_)
            | ast::Expr::FieldExpr(_)
            | ast::Expr::IndexExpr(_)
            | ast::Expr::LetExpr(_)
            | ast::Expr::Literal(_)
            | ast::Expr::RangeExpr(_)
            | ast::Expr::RecordExpr(_)
            | ast::Expr::RefExpr(_) => Some(Kind::Value),
            // Only the parameter of a closure that says so is a `()` here.
            ast::Expr::PathExpr(p) => match Cx::new(p.syntax(), self.outside).expr(&ast::Expr::PathExpr(p)) {
                Ty::Named | Ty::Never => None,
                _ => Some(Kind::Value),
            },
            ast::Expr::PrefixExpr(p) => (p.op_kind()? != ast::UnaryOp::Deref).then_some(Kind::Value),
            ast::Expr::BlockExpr(b) => b.async_token().map(|_| Kind::Value),
            ast::Expr::MacroExpr(m) => {
                let is_dbg = m.macro_call()?.path()?.segment()?.name_ref()?.text() == "dbg";
                (!is_dbg).then_some(Kind::Value)
            }
            e @ (ast::Expr::CallExpr(_) | ast::Expr::MethodCallExpr(_) | ast::Expr::TryExpr(_)) => {
                let cx = Cx::new(e.syntax(), self.outside);
                let is_known = !matches!(cx.expr(&e), Ty::Unknown | Ty::Named | Ty::Never);
                (is_known || has_the_name_of_one_that_gives_a_value(&e, &cx)).then_some(Kind::Value)
            }
            _ => None,
        }
    }
}

/// Is `call` of something that gives a value by its name: a tuple struct or a variant, `T::new`, or a method of std's that no type of the file has too?
fn has_the_name_of_one_that_gives_a_value(call: &ast::Expr, cx: &Cx<'_>) -> bool {
    let Some(name) = called(call.syntax()) else { return false };
    if matches!(call, ast::Expr::CallExpr(_)) {
        return name.starts_with(char::is_uppercase)
            || matches!(name.as_str(), "default" | "from" | "new" | "null" | "null_mut" | "with_capacity");
    }
    let is_std_s = matches!(
        name.as_str(),
        "abs"
            | "chars"
            | "checked_add"
            | "checked_sub"
            | "clone"
            | "cloned"
            | "cmp"
            | "collect"
            | "contains"
            | "contains_key"
            | "copied"
            | "count"
            | "ends_with"
            | "eq"
            | "filter"
            | "first"
            | "get"
            | "into"
            | "into_iter"
            | "iter"
            | "last"
            | "len"
            | "lines"
            | "map"
            | "max"
            | "min"
            | "next"
            | "nth"
            | "parse"
            | "partial_cmp"
            | "split"
            | "starts_with"
            | "then_some"
            | "trim"
    );
    (is_std_s || ["as_", "into_", "is_", "to_"].iter().any(|start| name.starts_with(start))) && !cx.facts.defs.contains_key(&name)
}

/// Does `block` give the value of what is around it as it is run: is it plain, `unsafe` or labelled?
fn is_run_here(block: &ast::BlockExpr) -> bool {
    let has_none = |token: Option<SyntaxToken>| token.is_none();
    has_none(block.async_token()) && has_none(block.gen_token()) && has_none(block.const_token()) && block.try_block_modifier().is_none()
}

/// What the lint gets wrong ([`Lint::gap`]).
pub(crate) const GAP: &str = "a closure or an `async` block whose value is a call that says nothing of its type, or a variable of a type of another file, is missed, unless a method such as `map` or `filter` is given \
     the closure: one of those that gives a `()` is reported, and so is a parameter that is a `()` and doesn't say so; a function that gives a `()` by an alias or an associated type is \
     reported, and a call of one of another file that never returns; a macro that isn't std's is missed where it ends a body, with a `break` in the arguments of any and a body in those of one \
     that isn't std's, or that a macro writes; a function with an attribute that is a macro (`#[instrument]`), which clippy may report at that; the value of a body that ends in statements under `cfg`s that exclude each other is that of the last; code under a `cfg` that nagz can't tell to \
     be on here";

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::Lint;

    // The places and the answers in these tests are clippy 1.100.1's (2026-12-30).

    fn columns(text: &str) -> Vec<u32> {
        places(Lint::ImplicitReturn, text).into_iter().map(|(_, column)| column).collect()
    }

    #[test]
    fn what_ends_a_function_is_found() {
        for (body, want) in [
            ("1", vec![16]),
            ("(1)", vec![16]),
            ("unsafe { 1 }", vec![25]),
            ("const { 1 }", vec![16]),
            ("'a: { if a { break 'a 1; } 2 }", vec![43]),
            ("if a { 1 } else if b { 2 } else { 3 }", vec![23, 39, 50]),
            ("match x { 1 => { 1 } 2 => return 2, 3 => panic!(), 4 => loop {}, 5 => std::process::exit(1), _ => x }", vec![33, 114]),
            ("loop { break 1; }", vec![23]),
            ("loop { break loop { break 1 } }", vec![23]),
            ("'a: loop { loop { break 'a 1; } }", vec![34]),
            ("loop { let c = || loop { return 1; }; if a { break 2 } }", vec![61]),
            ("loop { while a { break; } return 1; }", vec![]),
            ("return 1", vec![]),
            ("return 1;", vec![]),
            ("loop {}", vec![]),
            ("todo!()", vec![]),
            ("panic!()", vec![]),
            ("{ unreachable!(\"a\") }", vec![]),
            ("format!(\"a\")", vec![16]),
            ("vec![1]", vec![16]),
            ("matches!(a, 1 | 2)", vec![16]),
            ("m!(1)", vec![]),
            ("a?", vec![16]),
            ("a.b().c", vec![16]),
            ("#[allow(unused)] 1", vec![33]),
            ("#[allow(clippy::implicit_return)] { 1 }", vec![]),
        ] {
            assert_eq!(columns(&format!("fn f() -> u8 {{ {body} }}")), want, "{body}");
        }
        assert_eq!(found(Lint::ImplicitReturn, "fn f() -> u8 { 1 }"), [(1, 16, "missing `return` statement".to_string())]);
    }

    #[test]
    fn which_functions_are_looked_at() {
        for (text, want) in [
            ("fn f() { g() }", 0),
            ("fn f() -> () { g() }", 0),
            ("fn f() -> ! { g() }", 0),
            ("async fn f() -> u8 { 1 }", 1),
            ("async fn f() { g().await }", 1),
            ("async fn f() { g().await; }", 0),
            ("async fn f() { for a in b {} }", 1),
            ("async fn f() { while a {} }", 1),
            ("async fn f() { loop {} }", 0),
            ("async fn f() { println!() }", 0),
            ("#[inline] fn f() -> u8 { 1 }", 1),
            ("#[test] fn f() -> R { a() }", 1),
            ("#[instrument] fn f() -> u8 { 1 }", 0),
            ("async fn f() -> () { g() }", 1),
            ("trait T { fn f(&self) -> u8 { 1 } fn g() -> u8; }", 1),
            ("impl S { const fn f() -> u8 { 1 } }", 1),
            ("fn f() -> u8 { d() }\nfn d() -> ! { loop {} }", 0),
            ("const A: u8 = 1;", 0),
        ] {
            assert_eq!(columns(text).len(), want, "{text}");
        }
    }

    #[test]
    fn what_ends_a_closure_or_a_future_is_found_where_it_is_something() {
        for (body, want) in [
            ("|| 1", 1),
            ("|| { 1 }", 1),
            ("|x| x == 1", 1),
            ("|x| x", 1),
            ("|x| (x, 1)", 1),
            ("|x| Some(g(x))", 1),
            ("|x| x.len()", 1),
            ("|| -> u8 { g() }", 1),
            ("|| if a { g() } else { 1 }", 2),
            ("async { 1 }", 1),
            ("async || g().await", 1),
            ("|| async { 1 }", 2),
            ("a.map(|x| g(x))", 1),
            ("a.filter(|x| g(x))", 1),
            ("println!(\"{}\", (|| 1)())", 1),
            ("assert!(a.all(|x| x == 1))", 1),
            ("|| { format!(\"a\") }", 1),
            ("async { format!(\"a\") }", 1),
            ("|| format!(\"a\")", 0),
            ("async || (format!(\"a\"))", 0),
            ("|| a.iter().nth(0)", 1),
            ("|x| x..x + 1", 0),
            ("|x| (x..x + 1)", 0),
            ("|x| { x..x + 1 }", 1),
            ("a.map(|x| g(x)).is_some()", 0),
            ("a.map_err(|_| ())", 0),
            ("|| { for a in b {} }", 0),
            ("|| g()", 0),
            ("|| {}", 0),
            ("|| ()", 0),
            ("|| -> () { g() }", 0),
            ("|x: ()| x", 0),
            ("|| x = 1", 0),
            ("|| println!()", 0),
            ("|| panic!()", 0),
            ("|| return 1", 0),
            ("async { g().await }", 0),
            ("async { g(); }", 0),
            ("a.for_each(|x| g(x))", 0),
            ("a.unwrap_or_else(|| std::process::exit(1))", 0),
        ] {
            assert_eq!(columns(&format!("fn f() {{ let _ = {body}; }}")).len(), want, "{body}");
        }
    }

    #[test]
    fn a_body_that_a_macro_is_given_is_left_alone_in_a_function_of_the_macro_s() {
        for (rule, call, want) in [
            ("($x:expr) => { (|| { $x })() }", "1", vec![(3, 20)]),
            ("($x:expr) => { (|| $x)() }", "1", vec![]),
            ("($x:expr) => { { fn g() -> u8 { $x } } }", "1", vec![(3, 20)]),
            ("($x:block) => { { fn g() -> u8 $x } }", "{ 1 }", vec![]),
            ("($x:expr) => { { fn g() -> u8 { 1 } } }", "1", vec![(1, 50)]),
        ] {
            let text = format!("macro_rules! m {{ {rule} }}\nfn f() {{\n    let _: () = m!({call});\n}}");
            assert_eq!(places(Lint::ImplicitReturn, &text), want, "{rule}");
        }
    }

    #[test]
    fn it_is_off_until_something_turns_it_on() {
        let text = "fn f() -> u8 { 1 }";
        let count =
            |text: &str| crate::lint_source(text, &crate::Config::default()).iter().filter(|f| f.lint == Lint::ImplicitReturn).count();
        assert_eq!(count(text), 0);
        assert_eq!(count(&format!("#![warn(clippy::restriction)]\n{text}")), 1);
    }
}
