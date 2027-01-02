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
use super::restrictions::{has_attributes, is_in_no_build, is_statement_left_out};
use super::scan::{Demand, wanted};
use super::usages::{late_start, with_parentheses};
use super::values::{called, never_returns, path_of};
use super::{Place, Sink, bare};
use crate::expansion::Expanded;
use crate::returns::is_a_body;
use crate::source::{head_start, is_builtin, own_attrs};
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasLoopBody};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, SyntaxToken, TextSize};
use std::collections::HashMap;

/// The lint of this module.
pub(super) const LINTS: &[Lint] = &[Lint::ImplicitReturn];

pub(crate) const MESSAGE: &str = "missing `return` statement";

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
    let Some((tails, is_known)) = of_a_body(node, config, own, outside, false) else { return };
    if tails.found.is_empty() || is_rewritten_by_a_macro(node) {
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
            sink(Lint::ImplicitReturn, tail, late_start(tail), MESSAGE.into());
        }
    }
}

/// What gives the value of the body of `node`, a function, a closure or an `async` block, and whether it is known to be something. `None` for one that clippy
/// leaves alone. `is_given` says that the body of a closure is a call that gives what it is given: clippy has that where it is written.
fn of_a_body<'a, 'o>(
    node: &SyntaxNode,
    config: &'a Config,
    own: &'a OwnMacros<'o>,
    outside: Option<&'a Place<'a>>,
    is_given: bool,
) -> Option<(Tails<'a, 'o>, bool)> {
    // Clippy leaves a body alone that a macro is given and puts into a function or a closure of its own.
    let is_from_elsewhere = |body: &SyntaxNode| own.is_written(node) != own.is_written(body);
    let mut tails = Tails { config, own, outside, found: Vec::new() };
    let is_known = if let Some(function) = ast::Fn::cast(node.clone()) {
        let body = function.body().filter(|_| function.gen_token().is_none())?;
        // What an `async` one gives is a future to clippy, also where it says nothing of what comes of that.
        let gives_something = || function.ret_type().and_then(|r| r.ty()).is_some_and(|ty| !gives_nothing(&ty));
        if function.async_token().is_none() && !gives_something() {
            return None;
        }
        if is_from_elsewhere(body.syntax()) {
            return None;
        }
        tails.of(&ast::Expr::BlockExpr(body));
        true
    } else if let Some(closure) = ast::ClosureExpr::cast(node.clone()) {
        let body = closure.body().filter(|_| closure.gen_token().is_none())?;
        let ty = closure.ret_type().and_then(|r| r.ty());
        let is_async = closure.async_token().is_some();
        // What a macro writes isn't of the closure around its call, for clippy, and it takes a range for something that is written so.
        let is_a_macro_s = match &body {
            ast::Expr::MacroExpr(_) => !is_given,
            body => matches!(peel_parens(body.clone()), Some(ast::Expr::MacroExpr(_) | ast::Expr::RangeExpr(_))),
        };
        if !is_async && ty.as_ref().is_some_and(gives_nothing) || is_a_macro_s {
            return None;
        }
        if is_from_elsewhere(body.syntax()) {
            return None;
        }
        tails.of(&body);
        let gives_nothing = || tails.found.iter().any(|tail| tails.kind(&tail.value) == Some(Kind::Nothing));
        is_async || ty.is_some_and(|ty| !matches!(ty, ast::Type::InferType(_))) || (is_asked_for_a_value(&closure) && !gives_nothing())
    } else {
        let list = ast::BlockExpr::cast(node.clone()).and_then(|b| b.stmt_list())?;
        tails.list(&list);
        false
    };
    Some((tails, is_known))
}

/// What the values that the file itself writes in a body say of its type.
#[derive(Clone, Copy)]
struct Body {
    /// Whether it is known to give something, whatever those are.
    is_known: bool,
    /// Whether one of them is a `()`, which is asked only when that isn't known.
    has_nothing: bool,
    /// Whether one of them is something else, which is asked only then too.
    has_value: bool,
}

/// The bodies of a file that calls give the value of, each read once however many calls do. `None` is for one that clippy leaves alone. Each goes with
/// `is_given` of [`of_a_body`].
#[derive(Default)]
pub(crate) struct Bodies(HashMap<(SyntaxNode, bool), Option<Body>>);

impl Bodies {
    fn get(&mut self, body: &SyntaxNode, config: &Config, of_file: &OwnMacros<'_>, is_given: bool) -> Option<Body> {
        let read = || {
            let (tails, is_known) = of_a_body(body, config, of_file, None, is_given)?;
            if is_rewritten_by_a_macro(body) {
                return None;
            }
            let kinds: Vec<Kind> = if is_known { Vec::new() } else { tails.found.iter().filter_map(|t| tails.kind(&t.value)).collect() };
            Some(Body { is_known, has_nothing: kinds.contains(&Kind::Nothing), has_value: kinds.contains(&Kind::Value) })
        };
        *self.0.entry((body.clone(), is_given)).or_insert_with(read)
    }
}

/// Run the lint on `made`, what a call of a `macro_rules!` of the crate writes, where that gives the value of a body in the file. `all` is what the calls
/// of the file write, `own` the macros as the code there has them, and `bodies` what the calls before it have read.
/// `sink` gets the node that the finding is on, and where the file has it.
pub(crate) fn in_a_call(
    made: &Expanded,
    all: &[Expanded],
    config: &Config,
    own: &OwnMacros<'_>,
    bodies: &mut Bodies,
    sink: &mut dyn FnMut(&SyntaxNode, TextSize),
) {
    if !wanted(Lint::ImplicitReturn) {
        return;
    }
    let Some(value) = made.value().map(|value| made.without_put_parentheses(value)) else { return };
    let Some(is_given) = made.is_given_whole(value.syntax()) else { return };
    let Some(At { call, is_whole, body }) = place_of(made, all, 0) else { return };
    let is_given = is_given && !is_whole;
    let place = Place { call: &made.call, outside: None, format: None, depth: 0 };
    let mut tails = Tails { config, own, outside: Some(&place), found: Vec::new() };
    tails.of(&value);
    if tails.found.is_empty() {
        return;
    }
    // The body in the file is asked as if no macro were around it.
    let Some(of_body) = bodies.get(&body, config, own.of_the_file(), is_given) else { return };
    if !of_body.is_known {
        let kinds: Vec<Kind> = tails.found.iter().filter_map(|tail| tails.kind(&tail.value)).collect();
        if of_body.has_nothing || kinds.contains(&Kind::Nothing) || !(of_body.has_value || kinds.contains(&Kind::Value)) {
            return;
        }
    }
    if !is_checked(&made.call, config, None) {
        return;
    }
    for Tail { node: tail, .. } in &tails.found {
        if !is_given {
            sink(tail, call);
            continue;
        }
        // The parentheses around it are a part of it where the call has them, and those around the call where the file does.
        let whole = with_parentheses(tail);
        let is_all = whole == with_parentheses(value.syntax());
        let start = start_of_given(made, whole);
        if let Some(start) = start {
            sink(tail, if is_all { around_calls(made, all, 0).unwrap_or(start) } else { start });
        }
    }
}

/// How deep calls are followed out of what others write.
const DEEPEST: usize = 16;

/// The expansion that has the call which `made` is of, when that isn't in the file.
fn around<'a>(made: &Expanded, all: &'a [Expanded]) -> Option<&'a Expanded> {
    let root = made.of.ancestors().last()?;
    all.iter().find(|outer| outer.root == root)
}

/// What a call gives a value to.
struct At {
    /// Where the file has the call, or the one that writes it.
    call: TextSize,
    /// Whether all that it gives is there: a definition has something of its own around it, such as a block.
    is_whole: bool,
    /// The body in the file whose value it is.
    body: SyntaxNode,
}

/// What the call that `made` is of gives a value to, if it is a body in the file.
fn place_of(made: &Expanded, all: &[Expanded], depth: usize) -> Option<At> {
    if made.of == made.call {
        return Some(At { call: made.call.text_range().start(), is_whole: false, body: body_ended_by(&made.of, None)? });
    }
    let outer = around(made, all).filter(|_| depth < DEEPEST)?;
    let value = outer.without_put_parentheses(outer.value()?);
    body_ended_by(&made.of, Some(value.syntax()))?;
    let at = place_of(outer, all, depth + 1)?;
    if at.is_whole {
        return Some(at);
    }
    if outer.is_given_whole(value.syntax())? {
        return Some(At { call: outer.in_file(made.of.text_range().start())?, ..at });
    }
    Some(At { is_whole: made.of.parent().as_ref() != Some(value.syntax()), ..at })
}

/// Where the file has the start of `node`, in `made`, or of what is in the parentheses there that the file doesn't have.
fn start_of_given(made: &Expanded, node: SyntaxNode) -> Option<TextSize> {
    let inside = |n: &SyntaxNode| n.first_child().filter(|_| n.kind() == SyntaxKind::PAREN_EXPR);
    std::iter::successors(Some(node), inside).find_map(|n| made.in_file(head_start(&n)))
}

/// Where the outermost parentheses start that the file has around the call that `made` is of.
fn around_calls(made: &Expanded, all: &[Expanded], depth: usize) -> Option<TextSize> {
    let call = made.of.parent()?;
    let whole = with_parentheses(&call);
    let has_some = whole != call;
    if made.of == made.call {
        return has_some.then(|| head_start(&whole));
    }
    let outer = around(made, all).filter(|_| depth < DEEPEST)?;
    let is_all = outer.value().is_some_and(|value| with_parentheses(value.syntax()) == whole);
    let further = if is_all { around_calls(outer, all, depth + 1) } else { None };
    further.or_else(|| start_of_given(outer, whole).filter(|_| has_some))
}

/// The function, the closure or the `async` block whose value `call` gives: it is in the last place there. With a `value`, that, when `call` is
/// in the last place of it.
fn body_ended_by(call: &SyntaxNode, value: Option<&SyntaxNode>) -> Option<SyntaxNode> {
    use SyntaxKind as K;
    let mut at = call.clone();
    loop {
        crate::work::step(1);
        if value == Some(&at) {
            return Some(at);
        }
        let parent = at.parent()?;
        let is = |part: Option<ast::Expr>| part.is_some_and(|part| *part.syntax() == at);
        let goes_on = match parent.kind() {
            K::MACRO_EXPR | K::PAREN_EXPR | K::MATCH_ARM_LIST => true,
            K::STMT_LIST => is(ast::StmtList::cast(parent.clone())?.tail_expr()),
            K::BLOCK_EXPR if is_a_body(&parent) => return Some(parent),
            K::BLOCK_EXPR => is_run_here(&ast::BlockExpr::cast(parent.clone())?),
            K::FN => return Some(parent),
            K::CLOSURE_EXPR => return is(ast::ClosureExpr::cast(parent.clone())?.body()).then_some(parent),
            K::IF_EXPR => {
                let of = ast::IfExpr::cast(parent.clone())?;
                of.else_branch().is_some() && !is(of.condition())
            }
            K::MATCH_ARM => is(ast::MatchArm::cast(parent.clone())?.expr()),
            K::MATCH_EXPR => at.kind() == K::MATCH_ARM_LIST,
            _ => false,
        };
        if !goes_on {
            return None;
        }
        at = parent;
    }
}

/// Is an attribute on `node` one that may be a macro? That may write it anew, and then clippy says something else of it, or somewhere else.
fn is_rewritten_by_a_macro(node: &SyntaxNode) -> bool {
    own_attrs(node).any(|a| !is_builtin(&a) && !a.starts_with("cfg") && a != "test")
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
    config: &'a Config,
    own: &'a OwnMacros<'o>,
    outside: Option<&'a Place<'a>>,
    found: Vec<Tail>,
}

impl Tails<'_, '_> {
    fn list(&mut self, list: &ast::StmtList) {
        let Some(last) = list.syntax().last_child() else { return };
        // Without one the block gives `()` or nothing, in a build that has what is written last.
        let tail = ast::Expr::cast(last.clone());
        // Another one is the last in a build that hasn't this one, which takes a `cfg` on it.
        if !has_attributes(&last) {
            _ = tail.map(|e| self.of(&e));
            return;
        }
        let mut found: Vec<ast::Expr> = [false, true].iter().filter_map(|&test| self.last_in(&last, test)).collect();
        // With `--check-cfg-off` what is off is looked at too.
        found.extend(tail.filter(|_| !self.config.only_built));
        found.sort_by_key(|e| e.syntax().text_range().start());
        found.dedup();
        for e in &found {
            self.of(e);
        }
    }

    /// What gives the value of a block in the build with `cfg(test)`, or without it, as `test` says, where `last` is the last thing that is written there,
    /// a statement or a value.
    fn last_in(&self, last: &SyntaxNode, test: bool) -> Option<ast::Expr> {
        let written = std::iter::successors(Some(last.clone()), SyntaxNode::prev_sibling).filter(|n| n.kind() != SyntaxKind::ATTR);
        let there = counted(written).find(|n| !is_statement_left_out(n, self.config, test))?;
        match ast::ExprStmt::cast(there.clone()) {
            Some(s) => s.expr().filter(|_| s.semicolon_token().is_none()),
            None => ast::Expr::cast(there),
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
                // With `--check-cfg-off` what is off is looked at too.
                _ if self.config.only_built && is_in_no_build(&node, self.config) => continue,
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

/// Does `block` give the value of what is around it as it is run: is it plain, `unsafe` or labeled?
fn is_run_here(block: &ast::BlockExpr) -> bool {
    let has_none = |token: Option<SyntaxToken>| token.is_none();
    has_none(block.async_token()) && has_none(block.gen_token()) && has_none(block.const_token()) && block.try_block_modifier().is_none()
}

/// What the lint gets wrong ([`Lint::gap`]).
pub(crate) const GAP: &str = "a closure or an `async` block whose value is a call that says nothing of its type, or a variable of a type of another file, is missed, unless a method such as `map` or `filter` is given \
     the closure: one of those that gives a `()` is reported, and so is a parameter that is a `()` and doesn't say so; a function that gives a `()` by an alias or an associated type is \
     reported, and a call of one of another file that never returns; a macro that is neither std's nor a `macro_rules!` of the crate which nagz can expand is missed where it ends a body, and so \
     is one that a macro writes at the end of a body of its own, with a `break` in the arguments of any and a body in those of one that isn't std's, or that a macro writes; a function with an attribute that is a macro (`#[instrument]`), which clippy may report at that; a macro's call that ends a body with what follows it switched off is missed; code under a `cfg` that nagz can't tell to \
     be on here";

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places, places_with};
    use crate::{Config, Lint};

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
    fn the_last_statement_that_a_build_has_ends_a_body() {
        for (body, want) in [
            ("#[cfg(all())] { 1 } #[cfg(any())] { 2 }", 1),
            ("#[cfg(any())] { 1 } #[cfg(all())] { 2 }", 1),
            // Each is in a build.
            ("#[cfg(test)] { 1 } #[cfg(not(test))] { 2 }", 2),
            ("#[cfg(all())] return 1; #[cfg(any())] { 2 }", 0),
            ("#[cfg(all())] if a { 1 } else { 2 } #[cfg(any())] { 3 }", 2),
            // What is off at the end is no value.
            ("#[cfg(all())] { 1 } #[cfg(any())] return 2;", 1),
            ("#[cfg(all())] { 1 } #[cfg(any())] let _a = 2;", 1),
            ("#[cfg(all())] { 1 } #[cfg(any())] fn g() {}", 1),
            ("{ 1 } #[cfg(any())] return 2; #[cfg(any())] { 3 }", 1),
            ("#[cfg(all())] return 1; #[cfg(any())] return 2;", 0),
            ("#[cfg(any())] { 1 } #[cfg(all())] return 2;", 0),
            ("#[cfg(test)] { 1 } #[cfg(not(test))] return 2;", 1),
            ("{ 1 } #[cfg(target_feature = \"avx\")] return 2;", 0),
            ("loop { #[cfg(all())] break 1; #[cfg(any())] break 2; }", 1),
            // Which of them is there isn't known.
            ("#[cfg(target_feature = \"avx\")] { 1 } #[cfg(not(target_feature = \"avx\"))] { 2 }", 0),
        ] {
            let mut config = Config::default();
            config.only_built = true;
            assert_eq!(places_with(Lint::ImplicitReturn, &format!("fn f() -> u8 {{ {body} }}"), config).len(), want, "{body}");
        }
        // A run that checks what is off too has both.
        for (body, want) in [
            ("#[cfg(all())] { 1 } #[cfg(any())] { 2 }", 2),
            ("#[cfg(all())] { 1 } #[cfg(any())] return 2;", 1),
            ("loop { #[cfg(all())] break 1; #[cfg(any())] break 2; }", 2),
        ] {
            assert_eq!(columns(&format!("fn f() -> u8 {{ {body} }}")).len(), want, "{body}");
        }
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

    /// #42: seeds 1002 and 1005 at 60 cases. What clippy says of more of them is in `fixtures/seeded/implicit_return_in_macros.rs.txt`.
    #[test]
    fn a_body_that_ends_in_a_call_of_the_file_s_own_macro_has_a_finding() {
        for (rule, body, want) in [
            ("($e:expr) => { $e }", "m!(1)", vec![19]),
            ("($e:expr) => { ($e) }", "m!( 1 + 1)", vec![20]),
            ("($e:expr) => { { $e } }", "m!(1)", vec![16]),
            ("($e:expr) => { $e + 1 }", "m!(1)", vec![16]),
            ("($b:block) => { $b }", "m!({ 1 })", vec![16]),
            ("($e:expr) => { $e }", "m!({ 1 })", vec![21]),
            ("($e:expr) => { $e }", "(m!(1))", vec![16]),
            ("() => { 1 }", "(m!())", vec![17]),
            ("($e:expr) => { return $e }", "m!(1)", vec![]),
            ("($e:expr) => { $e }", "m!(die())", vec![]),
            ("($e:expr) => { $e }", "m!(return 1)", vec![]),
            ("($e:expr) => { $e }", "if a { m!(1) } else { m!(2) }", vec![26, 41]),
            ("($e:expr) => { $e }", "if m!(a) { return 1 } else { return 2 }", vec![]),
            ("($e:expr) => { $e }", "let a = m!(1); return a;", vec![]),
            ("($e:expr) => { $e }", "m!(1); return 1;", vec![]),
            ("($e:expr) => { $e }; () => { m!(1) }", "m!()", vec![16]),
            ("(@ $e:expr) => { $e }; ($e:expr) => { m!(@ $e) }", "m!(1)", vec![19]),
            ("(@ $e:expr) => { $e }; ($e:expr) => { { m!(@ $e) } }", "m!(1)", vec![16]),
        ] {
            let text = format!("fn f() -> u8 {{ {body} }}\nfn die() -> ! {{ loop {{}} }}");
            // The definition is on a line before it.
            let found = places(Lint::ImplicitReturn, &format!("macro_rules! m {{ {rule} }}\n{text}"));
            assert_eq!(found, want.iter().map(|&column| (2, column)).collect::<Vec<_>>(), "{rule}: {body}");
        }
    }

    /// #324: the body was read again for each call that gives its value.
    #[test]
    fn a_body_is_read_once_for_all_the_calls_that_end_it() {
        let mut config = Config::default();
        config.set(Lint::ImplicitReturn, crate::Level::Warn);
        for (before, after) in [
            ("fn f(x: u32) -> u32 { match x {", "} }"),
            ("fn f(x: u32) { let c = || match x {", "}; }"),
            ("fn f(x: u32) { let c = async { match x {", "} }; }"),
            ("fn f(x: u32) { let c = a.map(|x| match x {", "}); }"),
        ] {
            let text = |n: usize| format!("macro_rules! m {{ ($e:expr) => {{ $e }} }}\n{before} {} {after}\n", "1 => m!(1), ".repeat(n));
            assert_eq!(places(Lint::ImplicitReturn, &text(3)).len(), 3, "{before}");
            let steps = |n: usize| crate::work::steps(|| drop(crate::lint_source(&text(n), &config)));
            let [small, large] = [100, 400].map(steps);
            assert!(large < 5 * small, "{before}: {small} steps, then {large}");
        }
    }

    #[test]
    fn a_fixture_s_marks_are_what_nagz_finds() {
        let text = include_str!("../../fixtures/seeded/implicit_return_in_macros.rs.txt");
        let found: Vec<u32> = places(Lint::ImplicitReturn, text).into_iter().map(|(line, _)| line).collect();
        let marked = text.lines().zip(1..).filter(|(line, _)| line.contains("//~")).map(|(_, at)| at);
        assert_eq!(found, marked.collect::<Vec<u32>>());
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
