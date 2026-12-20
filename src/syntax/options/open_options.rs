//! `nonsensical_open_options`, `suspicious_open_options` and `ineffective_open_options`: the calls on `OpenOptions` that
//! `.open(..)` ends. Ported from `clippy_lints/src/methods/open_options.rs` and `ineffective_open_options.rs`.

use super::super::idioms::peel_parens;
use super::super::idioms::resolve::{Ns, std_path};
use super::super::{Place, Sink};
use super::ty::{Cx, Ty};
use crate::Lint;
use crate::tokens::expr_start;
use ra_ap_syntax::ast::{self, AstNode, HasArgList};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, TextSize};
use std::collections::HashMap;

/// Run the lints on a method call `node`.
pub(super) fn check(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(open) = ast::MethodCallExpr::cast(node.clone()) else { return };
    if open.name_ref().is_none_or(|n| n.text() != "open") {
        return;
    }
    let mut arguments = open.arg_list().into_iter().flat_map(|l| l.args());
    if arguments.next().is_none() || arguments.next().is_some() {
        return;
    }
    let Some(receiver) = open.receiver() else { return };
    // Only the chain that starts at `OpenOptions::new()` is followed: a binding is not.
    let mut options = Vec::new();
    if collect(&receiver, node, outside, &mut options) {
        check_options(node, &options, sink);
    }
    let cx = Cx::new(node, outside);
    if cx.expr(&receiver).peeled() == Ty::OpenOptions {
        ineffective(node, &receiver, sink);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Opt {
    Append,
    Create,
    CreateNew,
    Read,
    Truncate,
    Write,
}

impl Opt {
    fn name(self) -> &'static str {
        match self {
            Opt::Append => "append",
            Opt::Create => "create",
            Opt::CreateNew => "create_new",
            Opt::Read => "read",
            Opt::Truncate => "truncate",
            Opt::Write => "write",
        }
    }

    fn of(name: &str) -> Option<Opt> {
        Some(match name {
            "append" => Opt::Append,
            "create" => Opt::Create,
            "create_new" => Opt::CreateNew,
            "read" => Opt::Read,
            "truncate" => Opt::Truncate,
            "write" => Opt::Write,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Argument {
    Set(bool),
    Unknown,
}

/// The calls of the chain `expr`, from the last, and whether it is one that starts at `OpenOptions::new()` or `File::options()`
/// with nothing but the calls that set an option on the way.
fn collect(expr: &ast::Expr, at: &SyntaxNode, outside: Option<&Place<'_>>, options: &mut Vec<(Opt, Argument, TextSize)>) -> bool {
    let Some(expr) = peel_parens(expr.clone()) else { return false };
    match &expr {
        ast::Expr::MethodCallExpr(call) => {
            let Some(first) = call.arg_list().and_then(|l| l.args().next()) else { return false };
            let Some(name) = call.name_ref() else { return false };
            // A literal that is no `bool`: the call is passed over, whatever it is (`.mode(0o600)`).
            let argument = match peel_parens(first) {
                Some(ast::Expr::Literal(l)) => match l.kind() {
                    ast::LiteralKind::Bool(b) => Some(Argument::Set(b)),
                    _ => return call.receiver().is_some_and(|r| collect(&r, at, outside, options)),
                },
                _ => Some(Argument::Unknown),
            };
            // A method of a trait (`mode`, `custom_flags`) may be a user's: clippy gives up there, and so does this.
            let Some(option) = Opt::of(name.text()) else { return false };
            if let Some(argument) = argument {
                options.push((option, argument, name.syntax().text_range().start()));
            }
            call.receiver().is_some_and(|r| collect(&r, at, outside, options))
        }
        ast::Expr::CallExpr(call) => {
            let Some(ast::Expr::PathExpr(callee)) = call.expr().and_then(peel_parens) else { return false };
            let Some(path) = callee.path() else { return false };
            let wanted = |p: &[String]| is_constructor(p);
            std_path(&path, Ns::Type, at, outside, &wanted).is_some_and(|p| is_constructor(&p))
        }
        _ => false,
    }
}

/// `std::fs::OpenOptions::new` and `std::fs::File::options`.
fn is_constructor(path: &[String]) -> bool {
    matches!(path, [a, b, c, d] if a == "std" && b == "fs" && ((c == "OpenOptions" && d == "new") || (c == "File" && d == "options")))
}

fn check_options(call: &SyntaxNode, settings: &[(Opt, Argument, TextSize)], sink: &mut Sink<'_>) {
    let mut options: HashMap<Opt, (Argument, TextSize)> = HashMap::new();
    for &(option, argument, at) in settings {
        if let Some((_, previous)) = options.insert(option, (argument, at)) {
            sink(Lint::NonsensicalOpenOptions, call, previous, format!("the method `{}` is called more than once", option.name()).into());
        }
    }
    let get = |o: Opt| options.get(&o).map(|(a, _)| *a);
    let start = expr_start(call);
    if get(Opt::Read) == Some(Argument::Set(true))
        && get(Opt::Truncate) == Some(Argument::Set(true))
        && matches!(get(Opt::Write), None | Some(Argument::Set(false)))
    {
        sink(Lint::NonsensicalOpenOptions, call, start, "file opened with `truncate` and `read`".into());
    }
    if get(Opt::Append) == Some(Argument::Set(true)) && get(Opt::Truncate) == Some(Argument::Set(true)) {
        sink(Lint::NonsensicalOpenOptions, call, start, "file opened with `append` and `truncate`".into());
    }
    if let Some((Argument::Set(true), create)) = options.get(&Opt::Create)
        && get(Opt::Truncate).is_none()
        && matches!(get(Opt::Append), None | Some(Argument::Set(false)))
    {
        sink(Lint::SuspiciousOpenOptions, call, *create, "file opened with `create`, but `truncate` behavior not defined".into());
    }
}

/// `.write(true)` and `.append(true)` of one chain: the `.write(true)` does nothing.
fn ineffective(open: &SyntaxNode, receiver: &ast::Expr, sink: &mut Sink<'_>) {
    let (mut append, mut write) = (false, None);
    let mut at = Some(receiver.clone());
    while let Some(expr) = at.and_then(peel_parens) {
        let ast::Expr::MethodCallExpr(call) = expr else { break };
        if let Some(arguments) = call.arg_list() {
            let mut args = arguments.args();
            if let (Some(arg), None) = (args.next(), args.next())
                && is_true(&arg)
                && let Some(name) = call.name_ref()
            {
                match name.text() {
                    "append" => append = true,
                    "write" => {
                        // The dot directly before the name, as the suggestion removes it.
                        let dot = call.dot_token().filter(|d| d.text_range().end() == name.syntax().text_range().start());
                        if let Some(dot) = dot {
                            write = Some(dot.text_range().start());
                        }
                    }
                    _ => {}
                }
            }
        }
        at = call.receiver();
    }
    if append && let Some(at) = write {
        sink(Lint::IneffectiveOpenOptions, open, at, "unnecessary use of `.write(true)` because there is `.append(true)`".into());
    }
}

/// Is `arg` the literal `true`, in blocks and parentheses?
fn is_true(arg: &ast::Expr) -> bool {
    let mut at = arg.clone();
    loop {
        match &at {
            ast::Expr::ParenExpr(p) => match p.expr() {
                Some(e) => at = e,
                None => return false,
            },
            ast::Expr::BlockExpr(b) if b.syntax().kind() == SyntaxKind::BLOCK_EXPR && is_plain_block(b) => match b.tail_expr() {
                Some(e) => at = e,
                None => return false,
            },
            ast::Expr::Literal(l) => return matches!(l.kind(), ast::LiteralKind::Bool(true)),
            _ => return false,
        }
    }
}

/// A block of nothing but its value: `{ true }`.
fn is_plain_block(block: &ast::BlockExpr) -> bool {
    block.label().is_none()
        && block.unsafe_token().is_none()
        && block.async_token().is_none()
        && block.const_token().is_none()
        && block.stmt_list().is_some_and(|l| l.statements().next().is_none())
}
