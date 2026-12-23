//! `unused_unit`: a `-> ()` that says nothing, a `()` that returns nothing and a `()` that ends a block.

use super::{DEEPEST, Sink, peel_parens};
use crate::source::head_start;
use crate::syntax::walk::nodes;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, HasAttrs, HasLoopBody, HasName};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode, TextSize};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

fn is_unit_type(ty: Option<ast::Type>) -> bool {
    matches!(ty, Some(ast::Type::TupleType(t)) if t.fields().next().is_none())
}

/// Where clippy points at a `-> ()`: the space before the arrow, or the arrow.
fn arrow_start(arrow: &ra_ap_syntax::SyntaxToken) -> TextSize {
    let mut start = arrow.text_range().start();
    let mut before = arrow.prev_token();
    while let Some(space) = before.filter(|t| t.kind() == SyntaxKind::WHITESPACE) {
        start = space.text_range().start();
        before = space.prev_token();
    }
    start
}

/// `fn f() -> ()` with a body, which isn't `async`'s.
pub(super) fn return_type(function: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(f) = ast::Fn::cast(function.clone()) else { return };
    let Some(ret) = f.ret_type().filter(|r| is_unit_type(r.ty())) else { return };
    let Some(body) = f.body() else { return };
    if f.async_token().is_some() {
        return;
    }
    // From edition 2024 a `()` may be what a function that never returns is written with.
    if config.flow.edition >= 2024 && body.tail_expr().is_some_and(|e| diverges(&e) != Tri::No) {
        return;
    }
    let Some(arrow) = ret.thin_arrow_token() else { return };
    sink(Lint::UnusedUnit, function, arrow_start(&arrow), "unneeded unit return type".into());
}

/// What clippy's `is_never_expr` finds, as far as syntax tells: no type says what a call returns.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tri {
    No,
    Yes,
    Unknown,
}

/// The macros of std, core and alloc that return and have no `!` among their arguments' values, by their path in std (1.100).
/// Left out: `panic`, `todo`, `unimplemented` and `unreachable`, which never return; `include`, `cfg_select` and `asm`, which
/// may be anything; `compile_error`, which builds nothing.
const RETURNING: &[&str] = &[
    "arch::is_aarch64_feature_detected",
    "arch::is_loongarch_feature_detected",
    "arch::is_riscv_feature_detected",
    "arch::is_s390x_feature_detected",
    "arch::is_x86_feature_detected",
    "assert",
    "assert_eq",
    "assert_matches",
    "assert_ne",
    "cfg",
    "column",
    "concat",
    "dbg",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_matches",
    "debug_assert_ne",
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
    "mem::offset_of",
    "module_path",
    "option_env",
    "pin::pin",
    "print",
    "println",
    "ptr::addr_of",
    "ptr::addr_of_mut",
    "stringify",
    "task::ready",
    "vec",
    "write",
    "writeln",
];

/// Is `m` one of the macros of std that return? Its path in std, after `std::`, `core::` or `alloc::` (`::` first or not), or
/// the last name of one, which a `use` may bring in. A `macro_rules!` of the file of the same name counts as std's. One whose
/// arguments call another macro may not: `matches!(todo!(), 1)`.
fn returns(m: &ast::MacroExpr) -> bool {
    let Some(call) = m.macro_call() else { return false };
    let Some(path) = call.path() else { return false };
    let names: Option<Vec<String>> = path.segments().map(|s| s.name_ref().map(|n| n.text().to_string())).collect();
    let Some(names) = names else { return false };
    let rest = match names.split_first() {
        Some((first, rest)) if !rest.is_empty() && matches!(first.as_str(), "std" | "core" | "alloc") => rest,
        _ => &names[..],
    };
    returning(&rest.join("::")) && !call.token_tree().is_some_and(|t| calls_another_macro(&t))
}

/// Is `path`, after `std::`, one of std's macros that return, or the last name of one?
fn returning(path: &str) -> bool {
    RETURNING.iter().any(|known| *known == path || (!path.contains(':') && known.rsplit("::").next() == Some(path)))
}

/// Do the arguments `tt` call a macro by a name that isn't one of std's that return? Not where a `|`, `fn` or `async`
/// among them may make a closure or an item, whose body the call doesn't run.
fn calls_another_macro(tt: &ast::TokenTree) -> bool {
    let parts: Vec<_> = tt.syntax().descendants_with_tokens().skip(1).filter(|e| !e.kind().is_trivia()).collect();
    if parts.iter().any(|e| matches!(e.kind(), SyntaxKind::PIPE | SyntaxKind::PIPE2 | SyntaxKind::FN_KW | SyntaxKind::ASYNC_KW)) {
        return false;
    }
    parts.windows(3).any(|w| {
        w[0].kind() == SyntaxKind::IDENT
            && w[1].kind() == SyntaxKind::BANG
            && w[2].kind() == SyntaxKind::TOKEN_TREE
            && w[0].as_token().is_some_and(|name| !returning(name.text()))
    })
}

/// Does `e`, the end of a block, never get to its end? `Unknown` where only the type of a call says.
fn diverges(e: &ast::Expr) -> Tri {
    diverges_inside(e, 0)
}

fn diverges_inside(e: &ast::Expr, depth: usize) -> Tri {
    use ast::Expr as E;
    if depth >= DEEPEST {
        return Tri::Unknown;
    }
    let all = |parts: Vec<Tri>| {
        if parts.contains(&Tri::No) {
            Tri::No
        } else if parts.iter().all(|t| *t == Tri::Yes) {
            Tri::Yes
        } else {
            Tri::Unknown
        }
    };
    let any = |parts: Vec<Tri>| {
        if parts.contains(&Tri::Yes) {
            Tri::Yes
        } else if parts.iter().all(|t| *t == Tri::No) {
            Tri::No
        } else {
            Tri::Unknown
        }
    };
    let kids =
        |e: &ast::Expr| -> Vec<Tri> { e.syntax().children().filter_map(ast::Expr::cast).map(|k| diverges_inside(&k, depth + 1)).collect() };
    match e {
        E::ReturnExpr(_) | E::BreakExpr(_) | E::ContinueExpr(_) | E::BecomeExpr(_) | E::YeetExpr(_) => Tri::Yes,
        E::Literal(_) | E::PathExpr(_) | E::ClosureExpr(_) => Tri::No,
        E::CallExpr(_) | E::MethodCallExpr(_) | E::AwaitExpr(_) | E::TryExpr(_) | E::MacroExpr(_) => {
            let known = matches!(e, E::MacroExpr(m) if returns(m));
            let inside = any(kids(e));
            match inside {
                Tri::Yes => Tri::Yes,
                _ if known => Tri::No,
                _ => Tri::Unknown,
            }
        }
        E::BlockExpr(b) => {
            let Some(list) = b.stmt_list() else { return Tri::Unknown };
            let mut parts: Vec<Tri> = list
                .statements()
                .map(|s| match s {
                    ast::Stmt::ExprStmt(s) => s.expr().map_or(Tri::No, |e| diverges_inside(&e, depth + 1)),
                    ast::Stmt::LetStmt(l) => l.initializer().map_or(Tri::No, |e| diverges_inside(&e, depth + 1)),
                    ast::Stmt::Item(_) => Tri::No,
                })
                .collect();
            parts.extend(list.tail_expr().map(|t| diverges_inside(&t, depth + 1)));
            any(parts)
        }
        E::IfExpr(i) => {
            let cond = i.condition().map_or(Tri::No, |c| diverges_inside(&c, depth + 1));
            let then = i.then_branch().map_or(Tri::No, |t| diverges_inside(&E::BlockExpr(t), depth + 1));
            let other = match i.else_branch() {
                Some(ast::ElseBranch::Block(b)) => Some(diverges_inside(&E::BlockExpr(b), depth + 1)),
                Some(ast::ElseBranch::IfExpr(i)) => Some(diverges_inside(&E::IfExpr(i), depth + 1)),
                None => None,
            };
            match (cond, other) {
                (Tri::Yes, _) => Tri::Yes,
                (_, Some(other)) => all(vec![then, other]),
                (_, None) => Tri::No,
            }
        }
        E::MatchExpr(m) => {
            let scrutinee = m.expr().map_or(Tri::No, |s| diverges_inside(&s, depth + 1));
            let arms: Vec<_> = m
                .match_arm_list()
                .into_iter()
                .flat_map(|l| l.arms())
                .map(|a| a.expr().map_or(Tri::No, |e| diverges_inside(&e, depth + 1)))
                .collect();
            if scrutinee == Tri::Yes {
                Tri::Yes
            } else if arms.is_empty() {
                Tri::Unknown
            } else {
                all(arms)
            }
        }
        E::LoopExpr(_) | E::WhileExpr(_) | E::ForExpr(_) => diverges_loop(e, depth),
        E::ParenExpr(p) => p.expr().map_or(Tri::Unknown, |e| diverges_inside(&e, depth + 1)),
        // A value made of others: it never gets to its end if one of them doesn't.
        _ => {
            let parts = kids(e);
            if parts.contains(&Tri::Yes) {
                Tri::Yes
            } else if parts.iter().all(|t| *t == Tri::No) {
                Tri::No
            } else {
                Tri::Unknown
            }
        }
    }
}

/// A loop ends if something in it breaks out of it, and so does one that tests a condition or has an iterator to run out
/// of, whatever it calls.
fn diverges_loop(e: &ast::Expr, depth: usize) -> Tri {
    // What a loop tests or runs through may call what never returns, which a type tells; by the name, as far as it goes.
    let ends_if_not = |part: Option<ast::Expr>| match part {
        Some(p) if diverges_inside(&p, depth + 1) == Tri::Yes => Tri::Yes,
        Some(p) if calls_what_may_not_return(p.syntax()) => Tri::Unknown,
        _ => Tri::No,
    };
    match e {
        ast::Expr::LoopExpr(l) => {
            let label = l.label().and_then(|l| l.lifetime()).map(|l| l.text().to_string());
            if breaks_out_of(l.syntax(), label) { Tri::No } else { Tri::Yes }
        }
        ast::Expr::WhileExpr(w) => ends_if_not(w.condition()),
        ast::Expr::ForExpr(f) => ends_if_not(f.iterable()),
        _ => Tri::Unknown,
    }
}

/// The names of the functions of the file that are written with `-> !`, found once for each file and kept for the next
/// loop of it.
fn never_functions(root: &SyntaxNode) -> Rc<HashSet<String>> {
    thread_local! {
        static LAST: RefCell<Option<(SyntaxNode, Rc<HashSet<String>>)>> = const { RefCell::new(None) };
    }
    LAST.with_borrow_mut(|last| {
        if let Some((seen, names)) = last.as_ref().filter(|(seen, _)| seen == root) {
            let _ = seen;
            return Rc::clone(names);
        }
        let names: HashSet<String> = nodes(root, ast::Fn::can_cast)
            .filter_map(ast::Fn::cast)
            .filter(|f| f.ret_type().is_some_and(|r| matches!(r.ty(), Some(ast::Type::NeverType(_)))))
            .filter_map(|f| f.name().map(|n| n.text().to_string()))
            .collect();
        let names = Rc::new(names);
        *last = Some((root.clone(), Rc::clone(&names)));
        names
    })
}

/// The functions of std that return `!`, the functions of the file that are written with `-> !`, and a macro that isn't one
/// of std's that return: `todo!()`, `panic!()` and a macro of another crate may never return, which only its expansion
/// tells. Calls go by the name alone, so a method or a function of the file named `exit` or `abort` that returns counts too.
/// What a closure, an `async` block or an item in the head holds doesn't count: the head doesn't run it.
fn calls_what_may_not_return(head: &SyntaxNode) -> bool {
    const NEVER: &[&str] = &["abort", "exit", "panic_any", "resume_unwind", "unreachable_unchecked"];
    head.descendants().filter(|n| n.ancestors().take_while(|a| a != head).all(|a| !runs_later(&a))).any(|n| {
        let name = match ast::Expr::cast(n) {
            Some(ast::Expr::MacroExpr(m)) => return !returns(&m),
            Some(ast::Expr::CallExpr(c)) => match c.expr() {
                Some(ast::Expr::PathExpr(p)) => p.path().and_then(|p| p.segment()).and_then(|s| s.name_ref()),
                _ => None,
            },
            Some(ast::Expr::MethodCallExpr(m)) => m.name_ref(),
            _ => None,
        };
        name.is_some_and(|name| {
            NEVER.contains(&name.text()) || {
                let root = head.ancestors().last().unwrap_or_else(|| head.clone());
                never_functions(&root).contains(name.text())
            }
        })
    })
}

/// Is `n` a closure, an `async` block or an item, whose body the expression around it doesn't run?
fn runs_later(n: &SyntaxNode) -> bool {
    match n.kind() {
        SyntaxKind::CLOSURE_EXPR
        | SyntaxKind::FN
        | SyntaxKind::IMPL
        | SyntaxKind::TRAIT
        | SyntaxKind::CONST
        | SyntaxKind::STATIC
        | SyntaxKind::MODULE => true,
        SyntaxKind::BLOCK_EXPR => ast::BlockExpr::cast(n.clone()).is_some_and(|b| b.async_token().is_some()),
        _ => false,
    }
}

/// Does a `break` of the loop `l`, which has the label `label`, come in it? One in a closure, an `async` block or an item
/// is not of this loop, nor is one in a loop inside it, unless it names the label.
fn breaks_out_of(l: &SyntaxNode, label: Option<String>) -> bool {
    l.descendants().filter_map(ast::BreakExpr::cast).any(|b| {
        let target = b.lifetime().map(|t| t.text().to_string());
        for above in b.syntax().ancestors().skip(1) {
            if above == *l {
                return target.is_none() || target == label;
            }
            match above.kind() {
                SyntaxKind::CLOSURE_EXPR
                | SyntaxKind::FN
                | SyntaxKind::IMPL
                | SyntaxKind::TRAIT
                | SyntaxKind::CONST
                | SyntaxKind::STATIC => return false,
                SyntaxKind::BLOCK_EXPR if ast::BlockExpr::cast(above.clone()).is_some_and(|b| b.async_token().is_some()) => return false,
                SyntaxKind::LOOP_EXPR | SyntaxKind::WHILE_EXPR | SyntaxKind::FOR_EXPR if target.is_none() => return false,
                _ => {}
            }
        }
        false
    })
}

/// `return ()` and `break ()`, with `{}` as well.
pub(super) fn returned_unit(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let value = match ast::Expr::cast(node.clone()) {
        Some(ast::Expr::ReturnExpr(r)) => r.expr(),
        Some(ast::Expr::BreakExpr(b)) => b.expr(),
        _ => return,
    };
    let Some(value) = value.map(peel_parens) else { return };
    if is_unit(&value) {
        // The parentheses are part of what is reported.
        let outer = node.children().find(|c| ast::Expr::can_cast(c.kind()));
        sink(Lint::UnusedUnit, node, outer.map_or_else(|| head_start(value.syntax()), |o| head_start(&o)), "unneeded `()`".into());
    }
}

/// `()` or `{}`.
fn is_unit(e: &ast::Expr) -> bool {
    match e {
        ast::Expr::TupleExpr(t) => t.fields().next().is_none(),
        ast::Expr::BlockExpr(b) => super::is_empty_block(b) && b.stmt_list().is_some_and(|l| l.attrs().next().is_none()),
        _ => false,
    }
}

/// `Fn(..) -> ()`, `FnMut(..) -> ()` and `FnOnce(..) -> ()` as a bound or a type: `node` is the list of its
/// arguments, which few paths have.
pub(super) fn closure_bound(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(segment) = node.parent().and_then(ast::PathSegment::cast) else { return };
    let (Some(ret), Some(name)) = (segment.ret_type(), segment.name_ref()) else { return };
    let path = segment.syntax().parent().and_then(ast::Path::cast);
    if path.is_none_or(|p| p.qualifier().is_some()) || !matches!(name.text(), "Fn" | "FnMut" | "FnOnce") || !is_unit_type(ret.ty()) {
        return;
    }
    let Some(arrow) = ret.thin_arrow_token() else { return };
    sink(Lint::UnusedUnit, segment.syntax(), arrow_start(&arrow), "unneeded unit return type".into());
}

/// A block that ends in `()`: the last expression of any block is one, as an early pass sees it.
pub(super) fn final_unit(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(list) = ast::StmtList::cast(node.clone()) else { return };
    let Some(ast::Expr::TupleExpr(tail)) = list.tail_expr() else { return };
    if tail.fields().next().is_some() || tail.attrs().next().is_some() {
        return;
    }
    sink(Lint::UnusedUnit, tail.syntax(), head_start(tail.syntax()), "unneeded unit expression".into());
}
