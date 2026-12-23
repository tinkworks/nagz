//! `empty_loop` and `single_element_loop`.

use super::{Sink, bare, is_empty_block, peel_parens};
use crate::source::head_start;
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, HasArgList, HasAttrs, HasLoopBody, HasName, RangeItem};
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken, TextSize, WalkEvent};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

/// `loop {}`, but not in a `#[panic_handler]`, where it is what the function is for.
pub(super) fn empty_loop(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(body) = ast::LoopExpr::cast(node.clone()).and_then(|l| l.loop_body()) else { return };
    if !is_empty_block(&body) {
        return;
    }
    let function = node.ancestors().find_map(ast::Fn::cast);
    // Also one that a `cfg_attr` gives, whose condition isn't evaluated.
    let is_handler = |a: ast::Attr| match a.simple_name().as_deref() {
        Some("panic_handler") => true,
        Some("cfg_attr") => a
            .syntax()
            .descendants_with_tokens()
            .filter_map(NodeOrToken::into_token)
            .any(|t| t.kind() == SyntaxKind::IDENT && t.text() == "panic_handler"),
        _ => false,
    };
    if function.is_some_and(|f| f.attrs().any(is_handler)) {
        return;
    }
    sink(Lint::EmptyLoop, node, head_start(node), "empty `loop {}` wastes CPU cycles".into());
}

/// The one element of `&[x]`, `&mut [x]`, `[x].iter()`, `[x].iter_mut()`, `[x].into_iter()` and, from edition 2021,
/// `[x]`.
fn single_element(iterable: ast::Expr, edition: u16) -> Option<ast::Expr> {
    let one = |e: ast::Expr| match peel_parens(e) {
        ast::Expr::ArrayExpr(array) => {
            let ast::ArrayExprKind::ElementList(elements) = array.kind() else { return None };
            let mut elements = elements;
            let (Some(only), None) = (elements.next(), elements.next()) else { return None };
            Some(only)
        }
        _ => None,
    };
    match peel_parens(iterable) {
        ast::Expr::RefExpr(r) => one(r.expr()?),
        ast::Expr::MethodCallExpr(call) => {
            let name = call.name_ref()?;
            let no_arguments = call.arg_list()?.args().next().is_none();
            if no_arguments && matches!(bare(name.text()), "iter" | "iter_mut" | "into_iter") { one(call.receiver()?) } else { None }
        }
        array @ ast::Expr::ArrayExpr(_) if edition >= 2021 => one(array),
        _ => None,
    }
}

pub(super) fn single_element_loop(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(for_loop) = ast::ForExpr::cast(node.clone()) else { return };
    let (Some(iterable), Some(body)) = (for_loop.iterable(), for_loop.loop_body()) else { return };
    let Some(element) = single_element(iterable.clone(), config.flow.edition) else { return };
    // The block has something in it, and nothing in it jumps.
    if is_empty_block(&body) || jumps(body.syntax()) {
        return;
    }
    // A range that has a start is what was meant to be the iterable.
    let ast::Expr::RangeExpr(range) = peel_parens(element.clone()) else {
        sink(Lint::SingleElementLoop, node, head_start(node), "for loop over a single element".into());
        return;
    };
    if range.start().is_some() {
        let pattern = for_loop.pat().map_or_else(String::new, |p| p.syntax().text().to_string());
        let pattern = if matches!(for_loop.pat(), Some(ast::Pat::OrPat(_))) { format!("({pattern})") } else { pattern };
        let message = format!("this loops only once with `{pattern}` being `{}`", element.syntax().text());
        sink(Lint::SingleElementLoop, iterable.syntax(), head_start(iterable.syntax()), message.into());
    } else {
        sink(Lint::SingleElementLoop, node, head_start(node), "for loop over a single element".into());
    }
}

/// The macros of std, which don't jump out of the code that calls them.
const STD_MACROS: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "cfg",
    "column",
    "compile_error",
    "concat",
    "dbg",
    "debug_assert",
    "debug_assert_eq",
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
    "option_env",
    "panic",
    "print",
    "println",
    "stringify",
    "todo",
    "unimplemented",
    "unreachable",
    "vec",
    "write",
    "writeln",
];

/// Where a file jumps: each word that is a [`jump`], and each call of a macro that the file defines with one in it, with
/// where the closure, `async` or `const` block or item around it starts. Read once for the file, since the loops in one another each ask.
struct Jumps {
    /// In the order of the file.
    at: Vec<(TextSize, Option<TextSize>)>,
}

thread_local! {
    static LAST: RefCell<Option<(SyntaxNode, Rc<Jumps>)>> = const { RefCell::new(None) };
}

impl Jumps {
    fn of(node: &SyntaxNode) -> Rc<Jumps> {
        let root = node.ancestors().last().unwrap_or_else(|| node.clone());
        LAST.with(|last| {
            if let Some((r, jumps)) = last.borrow().as_ref()
                && *r == root
            {
                return Rc::clone(jumps);
            }
            let jumps = Rc::new(Jumps::read(&root));
            *last.borrow_mut() = Some((root, Rc::clone(&jumps)));
            jumps
        })
    }

    fn read(root: &SyntaxNode) -> Jumps {
        let mut at = Vec::new();
        // The macros of the file that write a jump.
        let jumping: HashSet<String> = counted(root.descendants())
            .filter_map(ast::MacroRules::cast)
            .filter(|m| m.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token).any(|t| jump(&t)))
            .filter_map(|m| m.name().map(|n| n.text().to_string()))
            .collect();
        // The start of each closure, `async` or `const` block and item that is being walked.
        let mut around: Vec<TextSize> = Vec::new();
        let mut closures: Vec<bool> = Vec::new();
        for event in counted(root.preorder_with_tokens()) {
            match event {
                WalkEvent::Enter(NodeOrToken::Node(n)) => {
                    let opens = n.kind() == SyntaxKind::CLOSURE_EXPR
                        || (ast::Item::can_cast(n.kind()) && n.kind() != SyntaxKind::MACRO_CALL)
                        || ast::BlockExpr::cast(n.clone()).is_some_and(|b| b.async_token().is_some() || b.const_token().is_some());
                    closures.push(opens);
                    if opens {
                        around.push(n.text_range().start());
                    }
                    // A call of a macro that the file defines: do the words of its definition jump?
                    if n.kind() == SyntaxKind::MACRO_CALL && calls_one_of(&n, &jumping) {
                        at.push((n.text_range().start(), around.last().copied()));
                    }
                }
                WalkEvent::Leave(NodeOrToken::Node(_)) => {
                    if closures.pop() == Some(true) {
                        around.pop();
                    }
                }
                WalkEvent::Enter(NodeOrToken::Token(t)) => {
                    if jump(&t) {
                        at.push((t.text_range().start(), around.last().copied()));
                    }
                }
                WalkEvent::Leave(NodeOrToken::Token(_)) => {}
            }
        }
        Jumps { at }
    }

    /// Is there one in `body`, in no closure, `async` or `const` block or item of it?
    fn in_body(&self, body: &SyntaxNode) -> bool {
        let range = body.text_range();
        let first = self.at.partition_point(|(p, _)| *p < range.start());
        counted(self.at[first..].iter().take_while(|(p, _)| *p < range.end())).any(|(_, closure)| closure.is_none_or(|c| c < range.start()))
    }
}

/// Is `token` a `break` or a `continue`, or the word of what the compiler writes with a `break` before clippy looks: a `for`, a
/// `while` or an `.await`? A `loop` is none.
fn jump(token: &SyntaxToken) -> bool {
    match token.kind() {
        SyntaxKind::BREAK_KW | SyntaxKind::CONTINUE_KW | SyntaxKind::WHILE_KW | SyntaxKind::AWAIT_KW => true,
        // Not the one of `impl A for B` or `for<'a> fn(&'a u8)`. In the tokens of a macro, only a loop's has an `in` after it
        // and before the next `for`.
        SyntaxKind::FOR_KW => match token.parent().map(|p| p.kind()) {
            Some(SyntaxKind::FOR_EXPR) => true,
            Some(SyntaxKind::TOKEN_TREE) => {
                counted(std::iter::successors(token.next_sibling_or_token(), SyntaxElement::next_sibling_or_token))
                    .map(|t| t.kind())
                    .find(|k| matches!(k, SyntaxKind::FOR_KW | SyntaxKind::IN_KW))
                    == Some(SyntaxKind::IN_KW)
            }
            _ => false,
        },
        _ => false,
    }
}

/// Does `body` hold a jump, in a closure, an `async` or `const` block or an item excepted? A call of a macro that the file
/// defines does if its definition has one: what it writes is looked for in the tokens.
fn jumps(body: &SyntaxNode) -> bool {
    Jumps::of(body).in_body(body)
}

/// Is `call` one of a macro of that name, which isn't one of std's?
fn calls_one_of(call: &SyntaxNode, names: &HashSet<String>) -> bool {
    let Some(path) = ast::MacroCall::cast(call.clone()).and_then(|c| c.path()) else { return false };
    let Some(name) = path.segment().and_then(|s| s.name_ref()) else { return false };
    path.qualifier().is_none() && !STD_MACROS.contains(&bare(name.text())) && names.contains(name.text())
}
