//! Lints on a value that std has something else for, or that nothing takes: `if a { Some(b) } else { None }`, `[a].iter()`, `None.iter()`, `a.ok();`,
//! and a `loop` that nothing ends: [`LINTS`]. `iter_on_empty_collections` and `iter_on_single_items` are of clippy's `nursery`, and the others of its
//! `restriction` group.
//!
//! Ported from their files in clippy (rust-clippy at `rust-1.100.0`), where each is a late pass. What is written decides them, but for `unused_result_ok`,
//! which asks for a `Result`, and `infinite_loop`, which asks which functions never return: [`never_returns`] says what it goes by. What a macro
//! that isn't known writes may leave a loop or a function: the two lints that ask that leave such code alone ([`Leaving`]).

use super::arguments::{OwnMacros, is_known_std, is_wrapper, match_of};
use super::calls::{ends_in, has_a};
use super::constructs::is_checked;
use super::flow::peel_blocks;
use super::idioms::{around, in_const, msrv_allows, peel_parens};
use super::options::facts::facts;
use super::options::ty::{Cx, Ty};
use super::restrictions::{built_within, is_in_no_build, is_left_out, is_statement_left_out};
use super::scan::{Demand, wanted};
use super::scope::{import_of, imported, in_scope, renames_here, renames_one_of};
use super::usages::late_start;
use super::{At, Name, Place, Sink, bare, segments};
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasArgList, HasLoopBody};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken};
use std::cell::Cell;

/// The lints of this module.
pub(super) const LINTS: &[Lint] =
    &[Lint::IfThenSomeElseNone, Lint::InfiniteLoop, Lint::IterOnEmptyCollections, Lint::IterOnSingleItems, Lint::UnusedResultOk];

const ANY: Demand = Demand::of(LINTS);
const ON_ITERATORS: Demand = Demand::of(&[Lint::IterOnEmptyCollections, Lint::IterOnSingleItems]);

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(kind, K::EXPR_STMT | K::IF_EXPR | K::LOOP_EXPR | K::METHOD_CALL_EXPR)
}

/// Run the lints of this module on `node`.
pub(super) fn check(node: &SyntaxNode, at: &At<'_, '_>, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    let At { config, own, outside, .. } = *at;
    if !ANY.is_there() {
        return;
    }
    let sink: &mut Sink<'_> = &mut |lint, at: &SyntaxNode, start, message| {
        if is_checked(at, config, outside) {
            sink(lint, at, start, message);
        }
    };
    match node.kind() {
        K::EXPR_STMT if wanted(Lint::UnusedResultOk) => dropped_result(node, outside, sink),
        K::IF_EXPR if wanted(Lint::IfThenSomeElseNone) => some_or_none(node, config, own, outside, sink),
        K::LOOP_EXPR if wanted(Lint::InfiniteLoop) => endless(node, at, sink),
        K::METHOD_CALL_EXPR if ON_ITERATORS.is_there() => iterator_of_one(node, outside, sink),
        _ => {}
    }
}

/// Can the token have one of these lints find something in the arguments of a macro of std's?
pub(super) fn may_matter(kind: SyntaxKind, text: &str) -> bool {
    match kind {
        SyntaxKind::IF_KW => wanted(Lint::IfThenSomeElseNone),
        SyntaxKind::LOOP_KW => wanted(Lint::InfiniteLoop),
        SyntaxKind::IDENT => match bare(text) {
            "into_iter" | "iter" | "iter_mut" => ON_ITERATORS.is_there(),
            "ok" => wanted(Lint::UnusedResultOk),
            _ => false,
        },
        _ => false,
    }
}

/// Is one of the lints that [`may_matter`] is for on?
pub(super) fn is_on() -> bool {
    ANY.is_there()
}

/// `a.ok();`.
///
/// Only a `Result`'s is meant. Where the type of `a` isn't known it is taken for one, unless the file has a function of that name, which may be the one.
fn dropped_result(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !has_a(node, SyntaxKind::METHOD_CALL_EXPR) && !has_a(node, SyntaxKind::PAREN_EXPR) {
        return;
    }
    let Some(statement) = ast::ExprStmt::cast(node.clone()).filter(|s| s.semicolon_token().is_some()) else { return };
    let Some(ast::Expr::MethodCallExpr(call)) = statement.expr().and_then(peel_parens) else { return };
    if call.name_ref().is_none_or(|n| bare(n.text()) != "ok") || call.arg_list().is_none_or(|l| l.args().next().is_some()) {
        return;
    }
    let Some(receiver) = call.receiver() else { return };
    let cx = Cx::new(call.syntax(), outside);
    let is_result = match cx.expr(&receiver).peeled() {
        Ty::Result(_) | Ty::Sure(_) => true,
        Ty::Unknown => receiver.syntax().text() != "self" && !cx.facts.defs.contains_key("ok"),
        _ => false,
    };
    if is_result {
        let node = call.syntax();
        sink(Lint::UnusedResultOk, node, late_start(node), "ignoring a result with `.ok()` is misleading".into());
    }
}

/// Is `path` the variant `name` of std's `Option`, by its name alone or after `Option`?
fn names_a_variant(path: &ast::Path, name: &str, outside: Option<&Place<'_>>) -> bool {
    let is = |path: &ast::Path, name: &str| path.segment().and_then(|s| s.name_ref()).is_some_and(|n| bare(n.text()) == name);
    if !is(path, name) {
        return false;
    }
    let first = match path.qualifier() {
        None => name,
        Some(of) if is(&of, "Option") => "Option",
        Some(_) => return false,
    };
    !facts(path.syntax(), outside).declares(first)
}

/// What is in `e` if it is a `Some(..)`.
fn in_some(e: &ast::Expr, outside: Option<&Place<'_>>) -> Option<ast::Expr> {
    let ast::Expr::CallExpr(call) = e else { return None };
    let ast::Expr::PathExpr(callee) = call.expr().and_then(peel_parens)? else { return None };
    let mut args = call.arg_list()?.args();
    let (Some(arg), None) = (args.next(), args.next()) else { return None };
    names_a_variant(&callee.path()?, "Some", outside).then_some(arg)
}

fn is_none(e: &ast::Expr, outside: Option<&Place<'_>>) -> bool {
    matches!(e, ast::Expr::PathExpr(p) if p.path().is_some_and(|p| names_a_variant(&p, "None", outside)))
}

/// Is there a `let` among the conditions of `e`?
fn has_let(e: ast::Expr) -> bool {
    let mut todo = vec![e];
    while let Some(e) = todo.pop() {
        match e {
            ast::Expr::LetExpr(_) => return true,
            ast::Expr::ParenExpr(p) => todo.extend(p.expr()),
            ast::Expr::BinExpr(b) if b.op_kind() == Some(ast::BinaryOp::LogicOp(ast::LogicOp::And)) => {
                todo.extend(b.lhs());
                todo.extend(b.rhs());
            }
            _ => {}
        }
    }
    false
}

/// `if a { Some(b) } else { None }`.
fn some_or_none(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(e) = ast::IfExpr::cast(node.clone()) else { return };
    let (Some(then), Some(ast::ElseBranch::Block(other))) = (e.then_branch(), e.else_branch()) else { return };
    let Some(tail) = then.tail_expr().and_then(peel_parens) else { return };
    // The one after an `else` is a part of that `if`.
    let is_else = || node.parent().is_some_and(|p| p.kind() == SyntaxKind::IF_EXPR) && node.prev_sibling().is_some();
    if in_some(&tail, outside).is_none()
        || !peel_blocks(other.into()).is_some_and(|e| is_none(&e, outside))
        || is_else()
        || e.condition().is_none_or(has_let)
        || in_const(node, outside)
        || !msrv_allows(node, outside, config, 50)
        || (Leaving { own, outside, config, of_a_loop: false, build: None, differs: Cell::new(false) }).is_in(then.syntax(), None)
    {
        return;
    }
    let method = if is_eager(&e, config, own, outside) && msrv_allows(node, outside, config, 62) { "then_some" } else { "then" };
    let message = format!("this could be simplified with `bool::{method}`");
    sink(Lint::IfThenSomeElseNone, node, late_start(node), message.into());
}

/// Is `e` a number that clippy works out: a literal or a constant, by how it is written?
fn is_constant(e: &ast::Expr) -> bool {
    let mut todo = vec![e.clone()];
    while let Some(e) = todo.pop() {
        match e {
            ast::Expr::Literal(_) => {}
            ast::Expr::ParenExpr(p) => todo.extend(p.expr()),
            ast::Expr::PrefixExpr(p) => todo.extend(p.expr()),
            ast::Expr::BinExpr(b) => {
                todo.extend(b.lhs());
                todo.extend(b.rhs());
            }
            ast::Expr::PathExpr(p) => {
                let text = p.syntax().text().to_string();
                let name = text.rsplit("::").next().unwrap_or_default();
                if name.len() < 2 || name.contains(char::is_lowercase) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

/// Is a value of `e` one that `==` compares in one step, as far as what is written says?
fn may_be_primitive(e: &ast::Expr, cx: &Cx<'_>) -> bool {
    match e {
        ast::Expr::Literal(l) => {
            !matches!(l.kind(), ast::LiteralKind::String(_) | ast::LiteralKind::ByteString(_) | ast::LiteralKind::CString(_))
        }
        ast::Expr::RefExpr(_) | ast::Expr::TupleExpr(_) | ast::Expr::ArrayExpr(_) | ast::Expr::RecordExpr(_) => false,
        // A variant of an enum has a name that starts with a capital, and few have more than one capital and no small letter.
        ast::Expr::PathExpr(p)
            if p.path().and_then(|p| p.segment()).and_then(|s| s.name_ref()).is_some_and(|n| {
                n.text().starts_with(char::is_uppercase) && (n.text().len() == 1 || n.text().contains(char::is_lowercase))
            }) =>
        {
            false
        }
        e => matches!(cx.expr(e), Ty::Prim | Ty::Unknown),
    }
}

/// Is `e` a number with a point?
fn is_float(e: &ast::Expr) -> bool {
    matches!(e, ast::Expr::Literal(l) if l.token().kind() == SyntaxKind::FLOAT_NUMBER)
}

/// Is there nothing in `e` that is better left until its condition holds? Its message says `then_some` then, and `then` otherwise. The types that clippy
/// asks for are taken for numbers where nothing shows that they aren't.
fn is_eager(e: &ast::IfExpr, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>) -> bool {
    use SyntaxKind as K;
    use ast::{ArithOp, BinaryOp, Expr};
    let cx = Cx::new(e.syntax(), outside);
    let mut todo = vec![e.syntax().clone()];
    while let Some(node) = todo.pop() {
        crate::work::step(1);
        // With `--check-cfg-off` what is off is looked at too.
        if config.only_built && is_in_no_build(&node, config) {
            continue;
        }
        let is_statement = |n: &SyntaxNode| matches!(n.kind(), K::EXPR_STMT | K::LET_STMT) || ast::Item::can_cast(n.kind());
        let is_off = |n: &SyntaxNode| config.only_built && [false, true].iter().all(|&test| is_statement_left_out(n, config, test));
        if node.kind() == K::STMT_LIST && counted(node.children()).any(|n| is_statement(&n) && !is_off(&n)) {
            return false;
        }
        if let Some(e) = Expr::cast(node.clone()) {
            let is_fine = match &e {
                Expr::AwaitExpr(_)
                | Expr::BreakExpr(_)
                | Expr::ContinueExpr(_)
                | Expr::ForExpr(_)
                | Expr::IndexExpr(_)
                | Expr::LoopExpr(_)
                | Expr::ReturnExpr(_)
                | Expr::TryExpr(_)
                | Expr::WhileExpr(_) => false,
                Expr::ClosureExpr(_) => continue,
                // What is read through a pointer there may not be there to read.
                Expr::BlockExpr(b) if b.unsafe_token().is_some() => false,
                Expr::MacroExpr(m) => {
                    let is_matches = |c: &ast::MacroCall| {
                        let name = c.path().and_then(|p| p.segment()).and_then(|s| s.name_ref());
                        name.is_some_and(|n| bare(n.text()) == "matches") && is_known_std(c, own)
                    };
                    let call = m.macro_call().filter(is_matches);
                    let Some(made) = call.and_then(|c| match_of(c.syntax(), own.year)) else { return false };
                    // Its pattern works nothing out.
                    let guard = made.match_arm_list().and_then(|l| l.arms().next()).and_then(|a| a.guard()).and_then(|g| g.condition());
                    todo.extend(made.expr().into_iter().chain(guard).map(|e| e.syntax().clone()));
                    continue;
                }
                // What a tuple struct or a variant is made with has a capital.
                Expr::CallExpr(c) => match c.expr().and_then(peel_parens) {
                    Some(Expr::PathExpr(p)) => {
                        let name = p.path().and_then(|p| p.segment()).and_then(|s| s.name_ref());
                        name.is_some_and(|n| bare(n.text()).starts_with(char::is_uppercase))
                    }
                    _ => false,
                },
                Expr::MethodCallExpr(m) => {
                    let name = m.name_ref();
                    let is_cheap = |n: &str| match n {
                        "is_empty" | "len" => true,
                        // Those of `AsRef` and `AsMut` may do anything.
                        "as_mut" | "as_ref" => m.receiver().is_some_and(|r| matches!(cx.expr(&r).peeled(), Ty::Option(_) | Ty::Result(_))),
                        n => n.starts_with("as_"),
                    };
                    name.is_some_and(|n| is_cheap(bare(n.text())) && !cx.facts.defs.contains_key(bare(n.text())))
                        // The length of a literal is a constant, which clippy has no opinion of.
                        && !matches!(m.receiver().and_then(peel_parens), Some(Expr::Literal(_)))
                }
                Expr::PrefixExpr(p) if p.op_kind() == Some(ast::UnaryOp::Neg) => {
                    p.expr().is_some_and(|e| is_constant(&e) && !e.syntax().text().contains_char('.'))
                }
                Expr::BinExpr(b) => match (b.op_kind(), b.lhs(), b.rhs()) {
                    (Some(BinaryOp::ArithOp(op)), Some(left), Some(right)) => match op {
                        ArithOp::Shl | ArithOp::Shr => is_constant(&right),
                        // `a / -1` may overflow.
                        ArithOp::Div | ArithOp::Rem => is_constant(&right) && (is_constant(&left) || right.syntax().text() != "-1"),
                        ArithOp::Add | ArithOp::Sub | ArithOp::Mul => {
                            is_float(&left) || is_float(&right) || (is_constant(&left) && is_constant(&right))
                        }
                        ArithOp::BitAnd | ArithOp::BitOr | ArithOp::BitXor => true,
                    },
                    (Some(BinaryOp::CmpOp(_)), Some(left), Some(right)) => may_be_primitive(&left, &cx) && may_be_primitive(&right, &cx),
                    (Some(BinaryOp::LogicOp(_)), ..) => true,
                    _ => false,
                },
                _ => true,
            };
            if !is_fine {
                return false;
            }
        }
        todo.extend(node.children());
    }
    true
}

/// The macros of std's that write nothing that leaves the code around their call.
const STAYING: &[&str] = &[
    "addr_of",
    "addr_of_mut",
    "cfg",
    "column",
    "concat",
    "dbg",
    "env",
    "eprint",
    "eprintln",
    "file",
    "format",
    "format_args",
    "include_bytes",
    "include_str",
    "line",
    "matches",
    "module_path",
    "offset_of",
    "option_env",
    "print",
    "println",
    "stringify",
    "vec",
    "write",
    "writeln",
];

/// Those that may end in a panic.
const PANICKING: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "panic",
    "todo",
    "unimplemented",
    "unreachable",
];

/// The macros of the crates `log` and `tracing`, which only log.
const LOGGING: &[&str] = &["debug", "error", "event", "info", "log", "trace", "warn"];

/// What is asked of the code in a block: whether it may leave the function around it, or with `of_a_loop` the loop that it is the body of.
struct Leaving<'a, 'o> {
    own: &'a OwnMacros<'o>,
    outside: Option<&'a Place<'a>>,
    config: &'a Config,
    of_a_loop: bool,
    /// The build that is asked: the one with `cfg(test)` or the one without it. `None` for both, where what is in either counts.
    build: Option<bool>,
    /// Whether something that was looked at is in one of the two alone.
    differs: Cell<bool>,
}

/// A name in a loop's body: where it is, and the labels of the loops around it.
struct Spot {
    node: SyntaxNode,
    /// How many loops are around it.
    depth: usize,
    labels: Vec<String>,
}

fn text_of(label: Option<ast::Lifetime>) -> Option<String> {
    Some(label?.text().to_string())
}

impl Leaving<'_, '_> {
    /// Has the build that is asked nothing of `node`, by a `cfg` on it? With `--check-cfg-off` what neither build has is looked at too.
    fn leaves_out(&self, node: &SyntaxNode) -> bool {
        let lacks @ [without, with] = [false, true].map(|test| is_left_out(node, self.config, test));
        if without && with {
            return self.config.only_built;
        }
        if let Some(test) = self.build {
            return lacks[usize::from(test)];
        }
        self.differs.set(self.differs.get() || without != with);
        false
    }

    /// May something in `block`, the body of the loop with the label `label`, leave? This is clippy's walk over the code: a `break` of a loop
    /// around this one from a loop in it is none to it, and a `continue` of one is.
    fn is_in(&self, block: &SyntaxNode, label: Option<String>) -> bool {
        use SyntaxKind as K;
        let mut todo = vec![Spot { node: block.clone(), depth: 0, labels: label.clone().into_iter().collect() }];
        while let Some(Spot { node, depth, labels }) = todo.pop() {
            crate::work::step(1);
            if self.leaves_out(&node) {
                continue;
            }
            let deeper = match node.kind() {
                K::RETURN_EXPR | K::TRY_EXPR | K::YIELD_EXPR => return true,
                // The code of a future is polled from here, which is a `yield` to clippy.
                K::AWAIT_EXPR if !self.of_a_loop => return true,
                K::BREAK_EXPR if self.of_a_loop => {
                    let to = text_of(ast::BreakExpr::cast(node.clone()).and_then(|b| b.lifetime()));
                    if depth == 0 || (to.is_some() && to == label) {
                        return true;
                    }
                    continue;
                }
                K::CONTINUE_EXPR if self.of_a_loop => {
                    let to = text_of(ast::ContinueExpr::cast(node.clone()).and_then(|c| c.lifetime()));
                    if to.is_some_and(|to| !labels.contains(&to)) {
                        return true;
                    }
                    continue;
                }
                K::CLOSURE_EXPR | K::CONST_ARG => continue,
                K::MACRO_CALL => {
                    if self.may_be_written_by(&node) {
                        return true;
                    }
                    continue;
                }
                kind if ast::Item::can_cast(kind) => continue,
                K::BLOCK_EXPR => {
                    let block = ast::BlockExpr::cast(node.clone());
                    if block.is_some_and(|b| b.async_token().is_some() || b.const_token().is_some() || b.gen_token().is_some()) {
                        continue;
                    }
                    false
                }
                K::CALL_EXPR | K::METHOD_CALL_EXPR
                    if self.of_a_loop && called(&node).is_some_and(|name| never_returns(&name, || path_of(&node), &node, self.outside)) =>
                {
                    return true;
                }
                K::FOR_EXPR | K::LOOP_EXPR | K::WHILE_EXPR => true,
                _ => false,
            };
            if !deeper {
                todo.extend(counted(node.children()).map(|node| Spot { node, depth, labels: labels.clone() }));
                continue;
            }
            // What a `for` goes over is worked out before its loop.
            let iterable = ast::ForExpr::cast(node.clone()).and_then(|f| f.iterable());
            let named = node.children().find_map(ast::Label::cast).and_then(|l| text_of(l.lifetime()));
            for child in counted(node.children()).filter(|c| c.kind() != K::LABEL) {
                let is_before = iterable.as_ref().is_some_and(|i| *i.syntax() == child);
                let around = labels.iter().chain(named.as_ref().filter(|_| !is_before)).cloned().collect();
                todo.push(Spot { node: child, depth: depth + usize::from(!is_before), labels: around });
            }
        }
        false
    }

    /// May what the macro `call` writes, or what is in its arguments, leave? Of a macro that isn't known that isn't known either.
    fn may_be_written_by(&self, call: &SyntaxNode) -> bool {
        let Some(call) = ast::MacroCall::cast(call.clone()) else { return true };
        let name = call.path().and_then(|p| p.segment()).and_then(|s| s.name_ref());
        let (Some(name), Some(tree)) = (name, call.token_tree()) else { return true };
        let name = bare(name.text());
        let is_fine = if is_known_std(&call, self.own) {
            STAYING.contains(&name) || (!self.of_a_loop && PANICKING.contains(&name))
        } else {
            LOGGING.contains(&name) && !self.own.defines(&call)
        };
        !is_fine || self.is_among_the_tokens_of(tree.syntax())
    }

    /// May a token in the arguments `tree` of a macro leave, or name what does?
    fn is_among_the_tokens_of(&self, tree: &SyntaxNode) -> bool {
        use SyntaxKind as K;
        let tokens = counted(tree.descendants_with_tokens()).filter_map(NodeOrToken::into_token).filter(|t| !t.kind().is_trivia());
        let mut last: Option<SyntaxToken> = None;
        for token in tokens {
            let named = last.as_ref().filter(|t| t.kind() == K::IDENT).map(|t| bare(t.text()).to_string());
            let leaves = match token.kind() {
                K::RETURN_KW | K::QUESTION | K::YIELD_KW => true,
                K::AWAIT_KW => !self.of_a_loop,
                K::BREAK_KW | K::CONTINUE_KW => self.of_a_loop,
                // A macro in the arguments.
                K::BANG => named.is_some_and(|name| {
                    !(STAYING.contains(&name.as_str()) || (!self.of_a_loop && PANICKING.contains(&name.as_str()))) || self.own.has(&name)
                }),
                K::L_PAREN if self.of_a_loop => named.is_some_and(|name| never_returns(&name, || path_before(&token), tree, self.outside)),
                _ => false,
            };
            if leaves {
                return true;
            }
            last = Some(token);
        }
        false
    }
}

/// The last name of the function or method that `call` calls.
pub(super) fn called(call: &SyntaxNode) -> Option<String> {
    let name = match ast::MethodCallExpr::cast(call.clone()) {
        Some(method) => method.name_ref()?,
        None => match ast::CallExpr::cast(call.clone())?.expr().and_then(peel_parens)? {
            ast::Expr::PathExpr(p) => p.path()?.segment()?.name_ref()?,
            _ => return None,
        },
    };
    Some(bare(name.text()).to_string())
}

/// The path of the function that `call` calls, as it is written. `None` for a method, and for a function of a type in brackets.
pub(super) fn path_of(call: &SyntaxNode) -> Option<Vec<String>> {
    let ast::Expr::PathExpr(callee) = ast::CallExpr::cast(call.clone())?.expr().and_then(peel_parens)? else { return None };
    segments(&callee.path()?)
}

/// The path that is written before the token `open`, a `(` in the arguments of a macro. `None` for a method.
fn path_before(open: &SyntaxToken) -> Option<Vec<String>> {
    use SyntaxKind as K;
    let mut before = std::iter::successors(open.prev_token(), SyntaxToken::prev_token).filter(|t| !t.kind().is_trivia()).peekable();
    let mut path = Vec::new();
    while let Some(name) = before.next_if(|t| matches!(t.kind(), K::IDENT | K::SELF_KW | K::SELF_TYPE_KW | K::SUPER_KW | K::CRATE_KW)) {
        path.push(bare(name.text()).to_string());
        // `::` is two tokens here.
        if before.next_if(|t| t.kind() == K::COLON).is_none() || before.next_if(|t| t.kind() == K::COLON).is_none() {
            break;
        }
    }
    path.reverse();
    (path.len() != 1 || before.peek().is_none_or(|t| t.kind() != K::DOT)).then_some(path)
}

/// Is `ty` a `!`?
fn is_never(ty: Option<ast::Type>) -> bool {
    match ty {
        Some(ast::Type::NeverType(_)) => true,
        Some(ast::Type::ParenType(p)) => is_never(p.ty()),
        _ => false,
    }
}

/// The functions of std's that return `!`.
const ENDING_NAMES: &[&str] = &["abort", "exit", "handle_alloc_error", "panic_any", "resume_unwind", "unreachable_unchecked"];

/// Each of them after its module, and `libc`'s.
const ENDING: &[(&str, &str)] = &[
    ("alloc", "handle_alloc_error"),
    ("hint", "unreachable_unchecked"),
    ("libc", "abort"),
    ("libc", "exit"),
    ("panic", "panic_any"),
    ("panic", "resume_unwind"),
    ("process", "abort"),
    ("process", "exit"),
];

/// Does a function named `name` return `!`: one of the file by what it says, and another when it has the name of one of std's that does, or a `use`
/// gives it that name? Where the file has a function of the name too, `path`, as it is written, says which of them is meant.
pub(super) fn never_returns(name: &str, path: impl FnOnce() -> Option<Vec<String>>, at: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    let facts = facts(at, outside);
    // The file's `use`s are around the call of the macro that `at` is in the arguments of.
    let in_file = outside.map_or(at, Place::outermost);
    let is_one_of_std_s = ENDING_NAMES.contains(&name);
    let may_be_std_s = || is_one_of_std_s || renames_one_of(in_file, name, ENDING_NAMES) || renames_here(in_file, name, ENDING_NAMES);
    let Some(items) = facts.defs.get(name) else { return may_be_std_s() };
    let returned = |item: &SyntaxNode| ast::Fn::cast(item.clone()).and_then(|f| f.ret_type()).and_then(|r| r.ty());
    if items.iter().any(|item| is_never(returned(item))) {
        return true;
    }
    if !may_be_std_s() {
        return false;
    }
    let Some(path) = path() else { return false };
    // The nearest scope around the call with a function of the name, which is meant by the name alone unless a nearer one imports it.
    let near = if path.len() == 1 {
        let around = in_file.ancestors().take_while(|n| n.kind() != SyntaxKind::MODULE);
        let has_one =
            |list: &SyntaxNode| list.kind() != SyntaxKind::ASSOC_ITEM_LIST && items.iter().any(|item| item.parent().as_ref() == Some(list));
        counted(around).find(has_one)
    } else {
        None
    };
    let import = path.first().and_then(|first| import_of(first, in_file));
    if let Some(near) = &near
        // One scope has both only under `cfg`s that exclude each other, and then the import may be the one that is built.
        && import.as_ref().is_none_or(|(by, _)| !by.ancestors().any(|n| n == *near))
    {
        return false;
    }
    let meant = match import {
        Some((by, to)) => imported(to.into_iter().chain(path.iter().skip(1).cloned()).collect(), &by),
        None => in_scope(&path, in_file),
    };
    let path = if let Name::Foreign(meant) = meant { meant } else { path };
    match path.as_slice() {
        [root, .., last] if matches!(root.as_str(), "" | "alloc" | "core" | "std") => ENDING_NAMES.contains(&last.as_str()),
        // It may be std's, by a glob or by an import of an import.
        [_] => near.is_none() && is_one_of_std_s,
        // `process::exit`, by a `use` of std's module.
        [module, last] => ENDING.contains(&(module.as_str(), last.as_str())) && !facts.declares(module),
        _ => false,
    }
}

/// Is there a call in `node`, which a macro writes, of what returns `!` where the macro's call `call` is? One in a macro's arguments counts as well.
pub(super) fn calls_what_never_returns(node: &SyntaxNode, call: &SyntaxNode) -> bool {
    let opens = |t: &SyntaxToken| t.kind() == SyntaxKind::L_PAREN;
    counted(node.descendants_with_tokens()).filter_map(NodeOrToken::into_token).filter(opens).any(|open| {
        let name = std::iter::successors(open.prev_token(), SyntaxToken::prev_token).find(|t| !t.kind().is_trivia());
        name.filter(|t| t.kind() == SyntaxKind::IDENT).is_some_and(|name| {
            let path = || match open.parent().and_then(|list| list.parent()) {
                Some(of) if of.kind() == SyntaxKind::CALL_EXPR => path_of(&of),
                Some(of) if of.kind() == SyntaxKind::METHOD_CALL_EXPR => None,
                _ => path_before(&open),
            };
            never_returns(bare(name.text()), path, call, None)
        })
    })
}

/// `loop { a() }` with nothing that ends it, in a function that doesn't say so with a `!`.
fn endless(node: &SyntaxNode, at: &At<'_, '_>, sink: &mut Sink<'_>) {
    let At { config, own, outside, .. } = *at;
    let Some(e) = ast::LoopExpr::cast(node.clone()) else { return };
    let Some(body) = e.loop_body() else { return };
    let label = text_of(e.label().and_then(|l| l.lifetime()));
    let mut leaving = Leaving { own, outside, config, of_a_loop: true, build: None, differs: Cell::new(false) };
    let mut builds = [true; 2];
    if leaving.is_in(body.syntax(), label.clone()) {
        // What ends it may be in one of the builds alone.
        if !leaving.differs.get() {
            return;
        }
        let is_known = built_within(node, config, outside).map(|built| built.is_some());
        builds = [false, true].map(|test| {
            leaving.build = Some(test);
            is_known[usize::from(test)] && !leaving.is_in(body.syntax(), label.clone())
        });
    }
    if may_go_on_in(&around(node, outside)) {
        let said = || (Lint::InfiniteLoop, node.clone(), late_start(node), "infinite loop detected".into());
        at.one_build.report(builds.map(|is_endless| is_endless.then(said)), sink);
    }
}

/// Is a loop with no end worth a word where it has `around` around it, the nearest first: in a function or a closure that doesn't say with a `!` that
/// it never returns, and in no future that something else runs?
fn may_go_on_in(around: &[SyntaxNode]) -> bool {
    let returned = around.iter().find_map(|n| match n.kind() {
        SyntaxKind::FN => Some(ast::Fn::cast(n.clone())?.ret_type()),
        SyntaxKind::CLOSURE_EXPR => Some(ast::ClosureExpr::cast(n.clone())?.ret_type()),
        _ => None,
    });
    let Some(returned) = returned else { return false };
    let is_async = |n: &SyntaxNode| {
        ast::BlockExpr::cast(n.clone()).is_some_and(|b| b.async_token().is_some())
            || ast::ClosureExpr::cast(n.clone()).is_some_and(|c| c.async_token().is_some())
    };
    // A future that nothing awaits here is run by something else, which may end it.
    let is_spawned = || around.iter().any(is_async) && !around.iter().any(|n| n.kind() == SyntaxKind::AWAIT_EXPR);
    !is_never(returned.and_then(|r| r.ty())) && !is_spawned()
}

/// Does what is around `calls`, each in what the one before it writes, leave nothing to say of the loop `node` that the last one writes? By itself what a
/// call for a value writes looks like the body of a function that returns nothing.
pub(super) fn may_end_around(node: &SyntaxNode, calls: &[SyntaxNode]) -> bool {
    let mut all: Vec<SyntaxNode> = node.ancestors().collect();
    for call in calls.iter().rev() {
        if call.parent().is_some_and(|p| p.kind() == SyntaxKind::MACRO_EXPR) {
            // The `fn f() {..}` that what it writes was put in, and its file.
            all.truncate(all.len().saturating_sub(2));
        }
        all.extend(call.ancestors());
    }
    !may_go_on_in(&all)
}

/// `[a].iter()`, `Some(a).iter()` and `None.iter()`.
fn iterator_of_one(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !ends_in(node, Some(SyntaxKind::NAME_REF), |name| matches!(bare(name), "into_iter" | "iter" | "iter_mut")) {
        return;
    }
    let Some(call) = ast::MethodCallExpr::cast(node.clone()) else { return };
    let Some(name) = call.name_ref() else { return };
    let name = bare(name.text());
    if call.arg_list().is_none_or(|l| l.args().next().is_some()) {
        return;
    }
    let Some(receiver) = call.receiver().and_then(peel_parens) else { return };
    let is_empty = match &receiver {
        ast::Expr::ArrayExpr(array) => match array.kind() {
            ast::ArrayExprKind::ElementList(mut items) => match (items.next(), items.next()) {
                (None, _) => true,
                (Some(_), None) => false,
                _ => return,
            },
            ast::ArrayExprKind::Repeat { .. } => return,
        },
        e if is_none(e, outside) => true,
        e if in_some(e, outside).is_some() => false,
        _ => return,
    };
    let (lint, what) = if is_empty {
        (Lint::IterOnEmptyCollections, "an empty collection")
    } else {
        (Lint::IterOnSingleItems, "a collection with only one item")
    };
    if wanted(lint) && !has_a_set_type(node, outside) {
        sink(lint, node, late_start(node), format!("`{name}` call on {what}").into());
    }
}

/// Does what is around `node` need it to be of the type that it has, so that an iterator of another type can't be in its place? This is what
/// clippy goes by: the arguments of a function, the branches of an `if` or a `match`, and what is returned.
fn has_a_set_type(node: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    use SyntaxKind as K;
    let mut at = node.clone();
    while let Some(parent) = at.parent() {
        crate::work::step(1);
        match parent.kind() {
            K::MATCH_ARM_LIST | K::PAREN_EXPR | K::STMT_LIST => {}
            K::BLOCK_EXPR => {
                if ast::BlockExpr::cast(parent.clone()).is_some_and(|b| b.async_token().is_some() || b.const_token().is_some()) {
                    return true;
                }
            }
            K::MATCH_ARM if ast::MatchArm::cast(parent.clone()).and_then(|a| a.expr()).is_some_and(|e| *e.syntax() == at) => {}
            K::MATCH_EXPR => {
                if at.kind() != K::MATCH_ARM_LIST {
                    return false;
                }
                if counted(at.children()).filter(|n| n.kind() == K::MATCH_ARM).count() != 1 {
                    return true;
                }
            }
            K::IF_EXPR => {
                return !ast::IfExpr::cast(parent).and_then(|e| e.condition()).is_some_and(|c| *c.syntax() == at);
            }
            K::LET_STMT => return ast::LetStmt::cast(parent).is_some_and(|l| l.ty().is_some()),
            K::ARG_LIST => {
                let Some(call) = parent.parent() else { return true };
                if is_wrapper(&call, outside) {
                    return false;
                }
                // The type of what these start with is that of what their closure returns.
                let starts = |name: String| matches!(name.as_str(), "fold" | "map_or" | "rfold" | "try_fold" | "try_rfold");
                return call.kind() == K::CALL_EXPR || (at.prev_sibling().is_none() && called(&call).is_some_and(starts));
            }
            // `vec![a; 2]` is a call.
            K::ARRAY_EXPR => {
                let repeats = parent.children_with_tokens().any(|t| t.kind() == K::SEMICOLON);
                return repeats && outside.is_some() && parent.ancestors().nth(4).is_some_and(|f| f.text_range().start() == 0.into());
            }
            K::BIN_EXPR
            | K::CAST_EXPR
            | K::EXPR_STMT
            | K::FIELD_EXPR
            | K::INDEX_EXPR
            | K::LET_EXPR
            | K::LOOP_EXPR
            | K::METHOD_CALL_EXPR
            | K::PREFIX_EXPR
            | K::REF_EXPR
            | K::TUPLE_EXPR
            | K::WHILE_EXPR => return false,
            _ => return true,
        }
        at = parent;
    }
    true
}

/// What the lints of this module get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::IfThenSomeElseNone => {
            "a block that calls a macro that is neither std's nor one that logs, which is left alone, as the macro may return; whether the message says `then` or `then_some`, \
             where only a type or what a function does decides that; code under a `cfg` in its file that isn't known to be on here, which \
             is left alone; code that a macro that nagz can't expand writes or gets"
        }
        Lint::InfiniteLoop => {
            "a loop that calls a function of another file or crate that returns `!`, which is reported unless the function has the name of one of std's, and one of std's \
             that has another name by a glob of the module with that `use` where the file has a function of the name; one that calls \
             a function that has its name from a `use` of one of std's too, each under a `cfg`, which is left alone; one that calls a function with \
             such a name of another module of the file, by the name alone, which is left alone; a loop that calls a macro \
             that is neither std's nor one that logs, which is left alone, as the macro may end the loop; code under a `cfg` in its file that isn't known to be on here, which is left alone; a loop in an `async` block that a call gives or a definition writes, with the `.await` after the call, \
             one that a definition gives a macro of std's, as in `println!(\"{:?}\", $e)`, and one in a call among the arguments of such a macro; a loop in a closure \
             among those arguments where a macro of the file is given the call in a function that returns `!`"
        }
        Lint::UnusedResultOk => {
            "an `ok()` of a type that isn't `Result`, which is reported where nothing in the file shows the type; a `Result`'s where the file has a function of this name and \
             doesn't show the type, which isn't; code under a `cfg` in its file that isn't known to be on here, which is left \
             alone; code that a macro writes or that is in the arguments of a macro that isn't std's"
        }
        _ => {
            "a method that takes the iterator and says of its type what a closure returns, but for `fold` and its kin; code under a `cfg` in its file that isn't known to be on here, which is left alone; code that a macro writes or that is in the arguments of a macro that isn't std's"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found as findings, places, places_with};
    use crate::{Config, Level, Lint, lint_source};

    // The places and the answers in these tests are clippy 1.100.1's (2026-12-30).

    /// The configuration of a run that passes over what no build here has: one without `--check-cfg-off`.
    fn only_built() -> Config {
        let mut config = Config::default();
        config.only_built = true;
        config
    }

    /// The places of `lint` in `text`, and what it says there.
    fn lines(lint: Lint, text: &str) -> Vec<String> {
        findings(lint, text).into_iter().map(|(line, column, message)| format!("{line}:{column} {message}")).collect()
    }

    const NONE: [u32; 0] = [];

    /// The columns of `lint` in a function's `body`, from the body's start.
    fn columns(lint: Lint, body: &str) -> Vec<u32> {
        places(lint, &format!("fn f() {{\n{body}\n}}")).into_iter().map(|(_, column)| column).collect()
    }

    #[test]
    fn a_result_made_an_option_for_nothing_is_found() {
        let columns = |body: &str| columns(Lint::UnusedResultOk, body);
        for body in ["a.ok();", "(a.ok());", "write!(w, \"a\").ok();", "a.b()?.ok();", "a.r#ok();"] {
            assert_eq!(columns(body), [1], "{body}");
        }
        assert_eq!(columns("vec![{ a.ok(); 1 }]; || { a.ok(); };"), [8, 27]);
        for body in ["let b = a.ok();", "a.ok()", "a.ok().b();", "a.ok(1);", "a.err();", "ok();", "Some(1).ok();"] {
            assert_eq!(columns(body), NONE, "{body}");
        }
        // Which `ok` it is isn't known, and here it is.
        let own = "impl S { fn ok(&self) {} }\n";
        assert_eq!(places(Lint::UnusedResultOk, &format!("{own}fn f() {{ a().ok(); }}")), []);
        assert_eq!(places(Lint::UnusedResultOk, &format!("{own}fn f(a: Result<u8, u8>) {{ a.ok(); }}")), [(2, 27)]);
    }

    #[test]
    fn an_if_that_makes_an_option_is_found() {
        let columns = |body: &str| columns(Lint::IfThenSomeElseNone, body);
        for body in [
            "if a { Some(1) } else { None };",
            "(if a { (Some(1)) } else { ({ None }) });",
            "if a { b(); Option::Some(1) } else { Option::None };",
            "if a { assert!(b); Some(1) } else { None };",
            "if a { let b = || { return 1; }; Some(1) } else { None };",
            "if a { if b { break; } Some(1) } else { None };",
        ] {
            assert_eq!(columns(body), [1], "{body}");
        }
        assert_eq!(columns("vec![if a { Some(1) } else { None }];"), [6]);
        for body in [
            "if a { None } else { Some(1) };",
            "if a { Some(1) } else { b(); None };",
            "if a { Some(1) } else { unsafe { None } };",
            "if a { Some(b?) } else { None };",
            "if a { Some(b.await) } else { None };",
            "if a { if b { return; } Some(1) } else { None };",
            "if a { ensure!(b); Some(1) } else { None };",
            "if let b = a { Some(1) } else { None };",
            "if a && let Some(b) = c { Some(b) } else { None };",
            "if a { Some(1) } else if b { None } else { c };",
            "if a { Some(1) };",
            "const A: B = if a { Some(1) } else { None };",
        ] {
            assert_eq!(columns(body), NONE, "{body}");
        }
        // The second `if` is a part of the first, and the one in a block isn't.
        assert_eq!(columns("if a { b } else if c { Some(1) } else { None };"), NONE);
        assert_eq!(columns("if a { b } else { if c { Some(1) } else { None } };"), [19]);
        let own = "enum E { Some(u8), None }\nuse E::{None, Some};\nfn f() { if a { Some(1) } else { None }; }";
        assert_eq!(places(Lint::IfThenSomeElseNone, own), []);
    }

    #[test]
    fn an_if_is_reported_as_the_msrv_allows() {
        let found = |version: &str| {
            let text = format!("#[clippy::msrv = \"{version}\"]\nfn f() {{ if a {{ Some(1) }} else {{ None }}; }}");
            lines(Lint::IfThenSomeElseNone, &text)
        };
        assert_eq!(found("1.49"), [""; 0]);
        assert_eq!(found("1.50"), ["2:10 this could be simplified with `bool::then`"]);
        assert_eq!(found("1.62"), ["2:10 this could be simplified with `bool::then_some`"]);
    }

    #[test]
    fn what_may_not_be_worked_out_before_is_left_for_later() {
        let says_with = |condition: &str, value: &str, mut config: Config| {
            let text = format!("fn f(b: u8, s: &str, v: &[u8]) {{ if {condition} {{ Some({value}) }} else {{ None }}; }}");
            config.set(Lint::IfThenSomeElseNone, Level::Warn);
            let found = lint_source(&text, &config).into_iter().find(|f| f.lint == Lint::IfThenSomeElseNone);
            found.and_then(|f| Some(f.message.split("bool::").nth(1)?.trim_end_matches('`').to_string())).unwrap_or_default()
        };
        let says = |condition: &str, value: &str| says_with(condition, value, Config::default());
        for value in [
            "b", "&s.b", "-1", "1 + 1", "a + 1.0", "b << 1", "b / 2", "b as u16", "(b, [1])", "|| a()", "v.len()", "b == 2", "S(b)",
            "0..b", "*b",
        ] {
            assert_eq!(says("a", value), "then_some", "{value}");
        }
        for value in [
            "a()",
            "b + 1",
            "-b",
            "-1.0",
            "1 << b",
            "2 / b",
            "v[0]",
            "s.a()",
            "s.as_ref()",
            "\"a\".len()",
            "vec![1]",
            "{ a(); 1 }",
            "unsafe { *b }",
            "s == s",
            "a == E::A",
        ] {
            assert_eq!(says("a", value), "then", "{value}");
        }
        // A statement that no build here has is none, but for a run that checks what is off too.
        for (value, built, whole) in [
            ("{ #[cfg(any())] a(); 1 }", "then_some", "then"),
            ("{ #[cfg(any())] let c = a(); #[cfg(any())] fn d() {} 1 }", "then_some", "then"),
            ("(1, #[cfg(any())] a())", "then_some", "then"),
            ("{ #[cfg(all())] a(); 1 }", "then", "then"),
            ("{ #[cfg(test)] a(); 1 }", "then", "then"),
        ] {
            assert_eq!(says_with("a", value, only_built()), built, "{value}");
            assert_eq!(says("a", value), whole, "{value}");
        }
        // The same of an `if` that is off itself.
        let off = "fn f(x: bool) { #[cfg(any())] if x { Some(g()) } else { None }; }";
        assert_eq!(lines(Lint::IfThenSomeElseNone, off), ["1:31 this could be simplified with `bool::then`"]);
        // And of what leaves the function.
        let leaves = "fn f(x: bool) { if x { #[cfg(any())] return; Some(1) } else { None }; }";
        assert_eq!(places(Lint::IfThenSomeElseNone, leaves), []);
        assert_eq!(places_with(Lint::IfThenSomeElseNone, leaves, only_built()), [(1, 17)]);
        assert_eq!(says("a()", "1"), "then");
        assert_eq!(says("matches!(b, 1 | 2) && !v.is_empty()", "1"), "then_some");
        for path in ["std::matches", "core::matches", "::std::matches", "r#matches"] {
            assert_eq!(says(&format!("{path}!(o, Some(_))"), "1"), "then_some", "{path}");
            assert_eq!(says(&format!("{path}!(g(b), 1)"), "1"), "then", "{path}");
        }
        assert_eq!(says("other::matches!(o, Some(_))", "1"), "then");
        // The pattern of a `matches!` calls nothing.
        for condition in [
            "matches!(o, Some(_))",
            "matches!((b, 1), (1, 2))",
            "matches!(o, Some(x) if x > 1)",
            "matches!(o, Some(x) if (x > 1))",
            "matches!(r, Ok(1) | Err(W(_)))",
            "matches!(W(b), W(1))",
            "matches!(v.len(), 1)",
            "matches!(b & (b), 1)",
        ] {
            assert_eq!(says(condition, "1"), "then_some", "{condition}");
        }
        for condition in [
            "matches!(g(b), 1)",
            "matches!((g)(b), 1)",
            "matches!(o, Some(x) if g(x) > 1)",
            "matches!(o, Some(x) if x + 1 == 2)",
            "matches!(v[0], 1)",
            "matches!(b + 1, 1)",
        ] {
            assert_eq!(says(condition, "1"), "then", "{condition}");
        }
    }

    #[test]
    fn a_loop_that_nothing_ends_is_found() {
        let columns = |body: &str| columns(Lint::InfiniteLoop, body);
        for body in [
            "loop { a(); }",
            "'a: loop { continue 'a; }",
            "loop { while b { break; } for c in d { continue; } }",
            "loop { 'b: loop { break 'b; } }",
            "loop { let c = || { return 1; }; async { return 1; }; fn d() { return; } }",
            "loop { println!(\"{}?\", a()); info!(\"a\"); }",
            "loop { a.await; }",
            // One of the two builds has no end, or each lacks one.
            "loop { #[cfg(test)] break; }",
            "loop { #[cfg(not(test))] a?; }",
            "loop { #[cfg(test)] { #[cfg(not(test))] break; } }",
        ] {
            assert_eq!(columns(body), [1], "{body}");
        }
        // What no build here has ends nothing, but for a run that checks what is off too.
        for body in [
            "loop { #[cfg(target_os = \"none\")] break; }",
            "loop { match a { #[cfg(target_os = \"none\")] 1 => return, _ => {} } #[cfg(any())] { break; } }",
            "loop { #[cfg(test)] break; #[cfg(any())] return; }",
        ] {
            assert_eq!(places_with(Lint::InfiniteLoop, &format!("fn f() {{ {body} }}"), only_built()), [(1, 10)], "{body}");
            assert_eq!(columns(body), NONE, "{body}");
        }
        for body in [
            "loop { break; }",
            "loop { return; }",
            "loop { a?; }",
            "'a: loop { while b { break 'a; } }",
            "loop { 'b: { break 'b; } }",
            "loop { for c in { break; } {} }",
            "loop { panic!(); }",
            "loop { debug_assert!(a); }",
            "loop { own!(); }",
            "loop { println!(\"{}\", a?); }",
            "loop { vec![todo!()]; }",
            "loop { std::process::exit(1); }",
            "loop { a.exit(); }",
            "loop { #[cfg(not(target_os = \"none\"))] break; }",
            "loop { #[cfg(test)] break; #[cfg(not(test))] return; }",
            // A build may have this.
            "loop { #[cfg(target_feature = \"avx\")] break; }",
        ] {
            assert_eq!(columns(body), NONE, "{body}");
        }
        // clippy takes a `break` of the outer loop for none of the inner one's, unless nothing is between them, and a `continue` for one.
        assert_eq!(columns("'a: loop { loop { loop { break 'a; } } }"), [12]);
        assert_eq!(columns("'a: loop { loop { continue 'a; } }"), [1]);
    }

    #[test]
    fn a_function_of_std_s_is_told_from_one_of_the_file_with_its_name() {
        let own = "struct S;\nimpl S { fn exit(&self) {} fn abort(&self) {} }\nmod m { pub fn resume_unwind() {} pub mod process { pub fn exit() {} } }\n";
        let count = |text: &str| places(Lint::InfiniteLoop, &format!("{own}{text}")).len();
        for text in [
            "fn f() { loop { std::process::exit(1); } }",
            "fn f() { loop { ::std::process::abort(); } }",
            "use std::process::exit; fn f() { loop { exit(1); } }",
            "use std::process::exit as quit; fn f() { loop { quit(1); } }",
            "use std::process as p; fn f() { loop { p::abort(); } }",
            "fn f() { loop { println!(\"{}\", std::process::exit(1)); } }",
        ] {
            assert_eq!(count(text), 0, "{text}");
        }
        for text in [
            "fn f(s: S) { loop { s.exit(); } }",
            "fn f() { loop { S::exit(&S); } }",
            "fn f() { loop { m::resume_unwind(); } }",
            "fn f() { loop { m::process::exit(); } }",
            "use m::process; fn f() { loop { process::exit(); } }",
            "fn f() { loop { exit(); } }\nfn exit() {}",
            "fn f() { fn exit() {} loop { println!(\"{:?}\", exit()); } }",
            "fn f(s: S) { loop { println!(\"{:?}\", s.exit()); } }",
            "fn f() { loop { println!(\"{:?}\", m::process::exit()); } }",
        ] {
            assert_eq!(count(text), 1, "{text}");
        }
        // A call without a path may be of std's where no function beside it has the name.
        let method = "struct S;\nimpl S { fn exit(&self) {} }\nmod m { pub mod n { pub fn exit() {} } }\n";
        for text in [
            "use std::process; fn f() { loop { process::exit(1); } }",
            "use std::process::*; fn f() { loop { exit(1); } }",
            "use std::process::exit; fn f() { loop { println!(\"{:?}\", exit(1)); } }",
            "use std::process; fn f() { loop { println!(\"{:?}\", process::exit(1)); } }",
        ] {
            assert_eq!(places(Lint::InfiniteLoop, &format!("{method}{text}")), [], "{text}");
        }
    }

    #[test]
    fn a_function_of_std_s_with_another_name_is_told_from_one_of_the_file() {
        let count = |text: &str| {
            places(Lint::InfiniteLoop, &format!("struct S;\nimpl S {{ fn quit(&self) {{}} fn exit(&self) {{}} }}\n{text}")).len()
        };
        let quit = "use std::process::exit as quit;";
        for text in [
            "fn f() { loop { quit(1); } }",
            "fn f() { loop { println!(\"{:?}\", quit(1)); } }",
            "fn f() { loop { println!(\"{:?}\", quit(1)); quit(1); } }",
            "fn f() { fn quit(a: i32) {} { use std::process::exit as quit; loop { quit(1); } } }",
            "fn f() { use std::process::abort as ends; loop { ends(); } }",
            "fn f() { loop { println!(\"{:?}\", ends()); } use std::process::{self, abort as ends}; }",
        ] {
            assert_eq!(count(&format!("{quit}\n{text}")), 0, "{text}");
        }
        for text in [
            "fn f(s: S) { loop { s.quit(); } }",
            "fn f() { loop { S::quit(&S); } }",
            "fn f() { fn quit(a: i32) {} loop { quit(1); } }",
            "fn f(s: S) { loop { println!(\"{:?}\", s.quit()); } }",
        ] {
            assert_eq!(count(&format!("{quit}\n{text}")), 1, "{text}");
        }
        // One of the file's, or of std's that returns, has the name by the import.
        for text in [
            "use m::exit as quit; mod m { pub fn exit(a: i32) {} } fn f() { loop { quit(1); } }",
            "fn f() { use std::mem::drop as ends; loop { ends(1); } }",
            "fn f() { { use std::process::abort as ends; } loop { ends(); } }",
            "use std::mem::drop as exit; fn f() { loop { exit(1); } }",
        ] {
            assert_eq!(count(text), 1, "{text}");
        }
    }

    #[test]
    fn an_import_in_a_body_of_the_crate_s_own_function_with_a_name_of_std_s_is_not_std_s() {
        let own = "pub mod m { pub fn exit(_a: i32) {} pub fn abort() -> u8 { return 1; } }\n";
        let count = |lint: Lint, text: &str| places(lint, &format!("{own}{text}")).len();
        for text in [
            "pub fn a() { use crate::m::exit as quit; loop { quit(1); } }",
            "pub fn a() { use self::m::exit as quit; loop { quit(1); } }",
            "pub fn a() { use m::exit as quit; loop { quit(1); } }",
            "pub fn a() { use crate::m::exit as quit; loop { println!(\"{:?}\", quit(1)); } }",
        ] {
            assert_eq!(count(Lint::InfiniteLoop, text), 1, "{text}");
        }
        assert_eq!(count(Lint::ImplicitReturn, "pub fn b() -> u8 { use crate::m::abort as quit; quit() }"), 1);
        for text in [
            "pub fn a() { use std::process::exit as quit; loop { quit(1); } }",
            "pub fn a() { use ::std::process::exit as quit; loop { quit(1); } }",
            "use std::process; pub fn a() { use process::exit as quit; loop { quit(1); } }",
            "thread_local! { static A: u8 = { let std = 1; std }; } pub fn a() { use std::process::exit as quit; loop { quit(1); } }",
        ] {
            assert_eq!(count(Lint::InfiniteLoop, text), 0, "{text}");
        }
        assert_eq!(count(Lint::ImplicitReturn, "pub fn b() -> u8 { use std::process::abort as quit; quit() }"), 0);
    }

    #[test]
    fn an_import_in_a_body_is_followed_through_the_modules_of_the_file() {
        let own = "pub mod m { pub fn exit(_a: i32) {} pub fn abort() -> u8 { return 1; } }\n";
        let count = |lint: Lint, text: &str| places(lint, &format!("{own}{text}")).len();
        let body = "loop { quit(1); } }";
        for (around, import) in [
            ("use std::process; pub mod a {", "super::process::exit"),
            ("pub mod a { use std::process;", "self::process::exit"),
            ("pub mod a { pub mod b { pub use std::process as p; }", "self::b::p::exit"),
            ("use std::process::exit as ends; pub mod a {", "super::ends"),
            ("use std::process; pub mod a { use super::process as p;", "p::exit"),
            ("use std::process; pub mod a { use super::process as p; pub mod b {} ", "self::p::exit"),
            ("pub mod a {", "libc::exit"),
            ("extern crate libc as c; pub mod a {", "super::c::exit"),
        ] {
            let text = format!("{around} pub fn f() {{ use {import} as quit; {body} }}");
            assert_eq!(count(Lint::InfiniteLoop, &text), 0, "{text}");
            let text = format!("{around} pub fn quit() {{}} pub fn f() {{ use {import} as quit; {body} }}");
            assert_eq!(count(Lint::InfiniteLoop, &text), 0, "{text}");
        }
        let text =
            "use std::process; pub mod a { pub mod b { pub fn f() { use super::super::process::exit as quit; loop { quit(1); } } } }";
        assert_eq!(count(Lint::InfiniteLoop, text), 0);
        for (around, import) in [
            ("pub mod a {", "super::m::exit"),
            ("use m as process; pub mod a {", "super::process::exit"),
            ("use std::mem::drop as exit; pub mod a {", "super::exit"),
            ("use std::process; pub mod a { pub mod process { pub fn exit(_a: i32) {} }", "self::process::exit"),
            ("pub mod a { pub mod libc { pub fn exit(_a: i32) {} }", "self::libc::exit"),
            ("pub mod a { use self::c as b; use self::b as c;", "self::b::exit"),
        ] {
            let text = format!("{around} pub fn f() {{ use {import} as quit; {body} }}");
            assert_eq!(count(Lint::InfiniteLoop, &text), 1, "{text}");
        }
        for (import, want) in [("super::process::abort", 0), ("libc::abort", 0), ("super::m::abort", 1)] {
            let text = format!("use std::process; pub mod a {{ pub fn f() -> u8 {{ use {import} as quit; quit() }} }}");
            assert_eq!(count(Lint::ImplicitReturn, &text), want, "{text}");
        }
    }

    #[test]
    fn crate_is_the_file_only_where_it_is_a_root() {
        let text = "use std::process; pub mod a { pub fn f() { use crate::process::exit as quit; loop { quit(1); } } }";
        let root = ra_ap_syntax::SourceFile::parse(text, ra_ap_syntax::Edition::Edition2024).tree();
        let at = ra_ap_syntax::AstNode::syntax(&root).descendants().find(|n| n.kind() == super::SyntaxKind::LOOP_EXPR).expect("a loop");
        for (has_a_mod, want) in [(false, true), (true, false)] {
            crate::syntax::scan::enter(&at.ancestors().last().expect("a file"), (true, has_a_mod), |_| true);
            assert_eq!(super::renames_here(&at, "quit", super::ENDING_NAMES), want);
        }
    }

    #[test]
    fn an_import_of_std_s_beside_a_function_of_the_name_under_a_cfg_may_be_meant() {
        let count = |text: &str| places(Lint::InfiniteLoop, text).len();
        let both = |import: &str, name: &str| {
            format!("#[cfg(not(windows))]\nuse {import};\n#[cfg(windows)]\nfn {name}(_: i32) {{}}\npub fn f() {{ loop {{ {name}(1); }} }}")
        };
        assert_eq!(count(&both("std::process::exit", "exit")), 0);
        assert_eq!(count(&both("std::process::exit as quit", "quit")), 0);
        assert_eq!(count(&both("std::mem::drop as exit", "exit")), 1);
    }

    #[test]
    fn an_import_is_followed_beside_a_macro_call_with_the_word_std() {
        let count = |text: &str| {
            let local = "thread_local! { static A: std::cell::Cell<u8> = const { std::cell::Cell::new(0) } }";
            places(Lint::InfiniteLoop, &format!("{local}\n{text}\nmod q {{ fn process() {{}} fn exit() {{}} fn quit() {{}} }}")).len()
        };
        assert_eq!(count("use std::process::exit as quit; fn f() { loop { quit(1); } }"), 0);
        assert_eq!(count("use std::process; fn f() { loop { println!(\"{:?}\", process::exit(1)); } }"), 0);
        assert_eq!(count("use std::mem::drop as exit; fn f() { loop { exit(1); } }"), 1);
    }

    #[test]
    fn a_path_in_a_macro_s_arguments_is_followed_by_the_imports() {
        let count = |text: &str| places(Lint::InfiniteLoop, text).len();
        let of_std = "use std::process; fn f() { loop { println!(\"{:?}\", process::exit(1)); } }\nmod q { fn process() {} fn exit() {} }";
        assert_eq!(count(of_std), 0);
        let of_the_file = "use m::process; mod m { pub mod process { pub fn exit(a: i32) {} } }\nfn f() { loop { println!(\"{:?}\", process::exit(1)); } }";
        assert_eq!(count(of_the_file), 1);
        let near = "use std::process::exit; fn f() { fn exit(a: i32) {} loop { println!(\"{:?}\", exit(1)); } loop { exit(1); } }";
        assert_eq!(count(near), 2);
    }

    #[test]
    fn a_loop_may_say_that_it_never_ends() {
        let count = |text: &str| places(Lint::InfiniteLoop, text).len();
        for text in [
            "fn f() -> ! { loop { a(); } }",
            "async fn f() -> ! { loop { a(); } }",
            "fn f() { || -> ! { loop { a(); } }; }",
            "fn f() { async { loop { a(); } }; }",
            "fn f() { async || loop { a(); }; }",
            "fn f() { loop { g(); } }\nfn g() -> ! { h() }",
            "const A: u8 = loop { a(); };",
        ] {
            assert_eq!(count(text), 0, "{text}");
        }
        for text in [
            "fn f() -> ! { || loop { a(); } }",
            "async fn f() { async { loop { a(); } }.await; }",
            "impl S { fn f() { loop { a(); } } }",
            "static S: F = || loop { a(); };",
            "fn f() { loop { exit(); } }\nfn exit() {}",
        ] {
            assert_eq!(count(text), 1, "{text}");
        }
    }

    #[test]
    fn an_iterator_of_one_or_none_is_found() {
        let one = |body: &str| columns(Lint::IterOnSingleItems, body);
        let none = |body: &str| columns(Lint::IterOnEmptyCollections, body);
        assert_eq!(one("[1].iter(); ([a],).b; Some(1).iter_mut().a(); ([1,]).into_iter();"), [1, 23, 47]);
        assert_eq!(none("[].iter(); None.iter_mut(); Option::<u8>::None.into_iter(); None::<u8>.iter();"), [1, 12, 29, 61]);
        for body in
            ["[1, 2].iter();", "[1; 1].iter();", "[1].iter(2);", "vec![1].iter();", "(&[1]).iter();", "[1].len();", "a::Some(1).iter();"]
        {
            assert_eq!((one(body), none(body)), (vec![], vec![]), "{body}");
        }
        assert_eq!(lines(Lint::IterOnSingleItems, "fn f() { [1].iter(); }"), ["1:10 `iter` call on a collection with only one item"]);
        assert_eq!(lines(Lint::IterOnEmptyCollections, "fn f() { None.into_iter(); }"), ["1:10 `into_iter` call on an empty collection"]);
    }

    #[test]
    fn an_iterator_whose_type_is_set_stays() {
        let count = |body: &str| columns(Lint::IterOnSingleItems, body).len();
        for body in [
            "let a: B = [1].iter();",
            "a([1].iter());",
            "Some([1].iter());",
            "for a in [1].iter() {}",
            "if a { [1].iter() } else { b };",
            "match a { 1 => [1].iter(), _ => b };",
            "match a { _ if [1].iter() => b };",
            "|| [1].iter();",
            "return [1].iter();",
            "S { a: [1].iter() };",
            "a.fold([1].iter(), b);",
            "vec![[1].iter(); 2];",
            "async { [1].iter() };",
            "[1].iter()",
        ] {
            assert_eq!(count(body), 0, "{body}");
        }
        for body in [
            "let a = { ([1].iter()) };",
            "a.chain([1].iter());",
            "a.fold(b, [1].iter());",
            "a([1].iter().b());",
            "match [1].iter() { _ => b };",
            "match a { _ => [1].iter() };",
            "while let a = [1].iter() {}",
            "&[1].iter();",
            "vec![[1].iter()];",
            "[[1].iter(); 2];",
            "dbg!([1].iter());",
            "println!(\"{:?}\", [1].iter());",
        ] {
            assert_eq!(count(body), 1, "{body}");
        }
    }

    /// Nothing turns them on: an attribute in the file does, and so does one for their group.
    #[test]
    fn they_are_off_until_something_turns_them_on() {
        let text = "fn f() { a.ok(); [1].iter(); }\n";
        for (lint, group) in [(Lint::UnusedResultOk, "restriction"), (Lint::IterOnSingleItems, "nursery")] {
            assert_eq!(lint.default_level(), Level::Allow);
            let count = |attribute: &str| {
                lint_source(&format!("{attribute}\n{text}"), &Config::default()).iter().filter(|f| f.lint == lint).count()
            };
            assert_eq!(count(""), 0);
            assert_eq!(count(&format!("#![warn(clippy::{group})]")), 1);
            assert_eq!(places_with(lint, text, Config::default()).len(), 1);
        }
    }

    /// Twice the code takes about twice the work: a loop in a loop is walked again, as deep as code nests.
    #[test]
    fn the_steps_grow_with_the_size() {
        let mut config = Config::default();
        for &lint in super::LINTS {
            config.set(lint, Level::Warn);
        }
        let texts: [fn(usize) -> String; 4] = [
            |n| format!("fn f() {{ loop {{ {} }} }}", "a();".repeat(n)),
            |n| format!("fn f() {{ {} }}", "if a { Some(1) } else { None };".repeat(n)),
            |n| format!("fn f() {{ {} }}", "a.b([1].iter());".repeat(n)),
            |n| format!("fn f() {{ {} }}", "a.ok();".repeat(n)),
        ];
        for text in texts {
            let steps = |n: usize| crate::work::steps(|| drop(lint_source(&text(n), &config)));
            assert!(steps(400) < 5 * steps(100), "{}", &text(1));
        }
    }
}
