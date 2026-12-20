//! `print_literal`, `print_with_newline`, `println_empty_string` and their `write` kin, and `explicit_write`: what clippy
//! reads in the format string and the arguments of `print!`, `println!`, `eprint!`, `eprintln!`, `write!` and `writeln!`.

use super::format_string::{Piece, Position, parse};
use super::resolve::{Ns, std_path};
use super::{Place, peel_parens};
use crate::Lint;
use crate::tokens::expr_start;
use ra_ap_syntax::ast::{self, AstNode, AstToken, BinaryOp, HasArgList, HasGenericArgs, IsString};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, TextSize};
use std::borrow::Cow;
use std::collections::HashMap;

/// The macros of this file, and the index of their format string among the arguments.
pub(in crate::syntax) fn format_index(name: &str) -> Option<usize> {
    match name {
        "print" | "println" | "eprint" | "eprintln" => Some(0),
        "write" | "writeln" => Some(1),
        _ => None,
    }
}

/// What takes a finding: the lint, where, and what it says.
type Out<'a> = dyn FnMut(Lint, TextSize, Cow<'static, str>) + 'a;

/// The text that a string literal stands for. (`ast::String::value` keeps the whitespace after a `\` that ends the line, when
/// nothing follows it.)
fn string_value(string: &ast::String) -> Option<String> {
    // rustc reads a file's line ends as `\n`.
    let text = string.text_without_quotes().replace("\r\n", "\n");
    if string.is_raw() {
        return Some(text);
    }
    let (mut out, mut valid) = (String::new(), true);
    string.unescape(&text, |_, unit| match unit {
        Ok(c) => out.push(c),
        Err(_) => valid = false,
    });
    valid.then_some(out)
}

/// An argument after the format string: its name if it has one, and its value.
struct Argument {
    name: Option<String>,
    value: ast::Expr,
}

/// Run the lints of this file on the call of `name`, whose arguments are `wrapper`'s: `in_file` says where a place in them
/// is in the file that the call is in. `place` is the call.
pub(in crate::syntax) fn check(
    call: &SyntaxNode,
    name: &str,
    wrapper: &ast::CallExpr,
    place: &Place<'_>,
    in_file: &dyn Fn(TextSize) -> Option<TextSize>,
    out: &mut Out<'_>,
) {
    let Some(index) = format_index(name) else { return };
    // Whole as an argument of another macro of std's, clippy sees none of it.
    if is_argument(call, place.outside) {
        return;
    }
    // Where a call is in another macro's arguments, these are the print lints' to say, as they are of its format string.
    if place.outside.is_some()
        && let Some((lint, message)) = crate::printing::of(name)
    {
        out(lint, call.text_range().start(), message.into());
    }
    let Some(list) = wrapper.arg_list() else { return };
    let all: Vec<ast::Expr> = list.args().collect();
    // `writeln!(dst)` has no format string of its own to find.
    if index == 1
        && all.len() > 1
        && let Some(destination) = all.first()
    {
        explicit_write(call, name, destination, place, out);
    }
    let Some(ast::Expr::Literal(format)) = all.get(index) else { return };
    let Some(string) = ast::String::cast(format.token()) else { return };
    let Some(value) = string_value(&string) else { return };
    let lines = name.ends_with("ln");
    let Some(pieces) = parse(&if lines { format!("{value}\n") } else { value }) else { return };
    let arguments: Vec<Argument> = all[index + 1..].iter().map(argument).collect();
    let at = call.text_range().start();
    if lines {
        if matches!(pieces.as_slice(), [Piece::Text(t)] if t == "\n") {
            let lint = if name == "writeln" { Lint::WritelnEmptyString } else { Lint::PrintlnEmptyString };
            out(lint, at, format!("empty string literal in `{name}!`").into());
        }
    } else if let Some(Piece::Text(last)) = pieces.last() {
        let vertical = pieces
            .iter()
            .filter_map(|p| if let Piece::Text(t) = p { Some(t) } else { None })
            .flat_map(|t| t.chars())
            .filter(|c| matches!(c, '\r' | '\n'))
            .count();
        if last.ends_with('\n') && vertical == 1 {
            let lint = if name == "write" { Lint::WriteWithNewline } else { Lint::PrintWithNewline };
            out(lint, at, format!("using `{name}!()` with a format string that ends in a single newline").into());
        }
    }
    literal(name, string.text(), &pieces, &arguments, in_file, out);
}

/// Is `call`, in the arguments of the macro call `outside`, the whole of one of them (in parentheses perhaps, or the value
/// of a named one)? clippy doesn't lint a call of the macros of this file that std's other macros pass on whole.
fn is_argument(call: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    let Some(outer) = outside else { return false };
    let Some(mut at) = call.parent().filter(|p| p.kind() == SyntaxKind::MACRO_EXPR) else { return false };
    while let Some(parent) = at.parent() {
        let named = ast::BinExpr::cast(parent.clone())
            .is_some_and(|b| b.op_kind() == Some(BinaryOp::Assignment { op: None }) && b.rhs().is_some_and(|r| r.syntax() == &at));
        if parent.kind() != SyntaxKind::PAREN_EXPR && !named {
            break;
        }
        at = parent;
    }
    let Some(parent) = at.parent() else { return false };
    let is_root = |n: &SyntaxNode| {
        // `fn f() { <here> }`, which the arguments were put in.
        let function = n.parent().filter(|b| b.kind() == SyntaxKind::STMT_LIST).and_then(|b| b.parent()).and_then(|b| b.parent());
        function.is_some_and(|f| f.kind() == SyntaxKind::FN && f.text_range().start() == TextSize::from(0))
    };
    match parent.kind() {
        SyntaxKind::ARG_LIST => parent.parent().is_some_and(|c| super::super::arguments::is_wrapper(&c, Some(outer))),
        SyntaxKind::ARRAY_EXPR => is_root(&parent),
        SyntaxKind::MATCH_EXPR => {
            is_root(&parent) && ast::MatchExpr::cast(parent).and_then(|m| m.expr()).is_some_and(|e| e.syntax() == &at)
        }
        _ => false,
    }
}

/// `name = value`, or a value.
fn argument(expr: &ast::Expr) -> Argument {
    if let ast::Expr::BinExpr(b) = expr
        && b.op_kind() == Some(BinaryOp::Assignment { op: None })
        && let Some(ast::Expr::PathExpr(name)) = b.lhs()
        && let Some(path) = name.path()
        && path.qualifier().is_none()
        && let Some(segment) = path.segment()
        && segment.generic_arg_list().is_none()
        && let Some(n) = segment.name_ref()
        && let Some(value) = b.rhs()
    {
        return Argument { name: Some(super::super::bare(n.text()).to_string()), value };
    }
    Argument { name: None, value: expr.clone() }
}

const LITERAL: &str = "literal with an empty format string";

/// A literal argument that a placeholder of no option takes alone could have been in the format string.
fn literal(
    name: &str,
    format: &str,
    pieces: &[Piece],
    arguments: &[Argument],
    in_file: &dyn Fn(TextSize) -> Option<TextSize>,
    out: &mut Out<'_>,
) {
    let mut named: HashMap<&str, usize> = HashMap::new();
    for (i, argument) in arguments.iter().enumerate() {
        if let Some(name) = &argument.name {
            named.entry(name).or_insert(i);
        }
    }
    let take = |position: &Position| match position {
        Position::Index(i) => Some(*i),
        Position::Name(n) => named.get(n.as_str()).copied(),
    };
    let mut counts = vec![0u32; arguments.len()];
    for piece in pieces {
        if let Piece::Hole(hole) = piece
            && let Some(i) = take(&hole.argument)
            && let Some(count) = counts.get_mut(i)
        {
            *count += 1;
        }
    }
    let format_is_raw = format.starts_with('r');
    let mut start: Option<TextSize> = None;
    for piece in pieces {
        let Piece::Hole(hole) = piece else { continue };
        let Some(i) = take(&hole.argument) else { continue };
        if !hole.plain || counts.get(i) != Some(&1) {
            continue;
        }
        let Some(ast::Expr::Literal(literal)) = arguments.get(i).map(|a| &a.value) else { continue };
        let token = literal.token();
        let text = token.text();
        let (replacement, replace_raw) = match token.kind() {
            SyntaxKind::STRING => match extract_str_literal(text) {
                Some(extracted) => extracted,
                None => return,
            },
            SyntaxKind::CHAR => {
                let Some(inner) = text.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) else { return };
                (
                    match inner {
                        "\"" => "\\\"".to_string(),
                        "\\'" => "'".to_string(),
                        _ => inner.to_string(),
                    },
                    false,
                )
            }
            SyntaxKind::TRUE_KW | SyntaxKind::FALSE_KW => (text.to_string(), false),
            _ => continue,
        };
        if format_is_raw && !replace_raw && matches!(conservative_unescape(&replacement), Unescape::Ignore) {
            continue;
        }
        let at = token.text_range().start();
        start = Some(start.map_or(at, |s| s.min(at)));
    }
    if let Some(start) = start.and_then(in_file) {
        let lint = if name.starts_with("write") { Lint::WriteLiteral } else { Lint::PrintLiteral };
        out(lint, start, LITERAL.into());
    }
}

/// The text of a string literal without its quotes, `r` and `#`s, and whether it was raw. `r#"a"#` is `a`.
fn extract_str_literal(literal: &str) -> Option<(String, bool)> {
    let (literal, raw) = match literal.strip_prefix('r') {
        Some(stripped) => (stripped.trim_matches('#'), true),
        None => (literal, false),
    };
    Some((literal.strip_prefix('"')?.strip_suffix('"')?.to_string(), raw))
}

enum Unescape {
    /// A raw format string can't hold it, but the lint is still there.
    Lint,
    /// Something this doesn't unescape: no lint.
    Ignore,
    Ok,
}

/// Can the escaped text of a normal string be put in a raw one?
fn conservative_unescape(literal: &str) -> Unescape {
    let mut chars = literal.chars();
    let mut err = false;
    while let Some(ch) = chars.next() {
        match ch {
            '#' => err = true,
            '\\' => match chars.next() {
                Some('\\') => {}
                Some('"') => err = true,
                _ => return Unescape::Ignore,
            },
            _ => {}
        }
    }
    if err { Unescape::Lint } else { Unescape::Ok }
}

/// `write!(stdout(), ..).unwrap()` and `writeln!(stderr(), ..).unwrap()`, in a call `call` of `write!` or `writeln!`.
fn explicit_write(call: &SyntaxNode, name: &str, destination: &ast::Expr, place: &Place<'_>, out: &mut Out<'_>) {
    // The call is the receiver of an `unwrap()`.
    let mut receiver = call.parent().filter(|p| p.kind() == SyntaxKind::MACRO_EXPR);
    while let Some(r) = receiver.as_ref().and_then(SyntaxNode::parent).filter(|p| p.kind() == SyntaxKind::PAREN_EXPR) {
        receiver = Some(r);
    }
    let Some(unwrap) = receiver.and_then(|r| r.parent()).and_then(ast::MethodCallExpr::cast) else { return };
    if unwrap.name_ref().is_none_or(|n| n.text() != "unwrap") || unwrap.arg_list().is_none_or(|l| l.args().next().is_some()) {
        return;
    }
    let Some(dest) = stdout_or_stderr(destination, Some(place)) else { return };
    out(Lint::ExplicitWrite, expr_start(unwrap.syntax()), format!("use of `{name}!({dest}(), ...).unwrap()`").into());
}

/// `stdout().write_fmt(format_args!(..)).unwrap()`, with no macro of `write`'s: `node` is the call of `unwrap`.
pub(super) fn explicit_write_method(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut super::Sink<'_>) {
    let Some(unwrap) = ast::MethodCallExpr::cast(node.clone()) else { return };
    if unwrap.name_ref().is_none_or(|n| n.text() != "unwrap") || unwrap.arg_list().is_none_or(|l| l.args().next().is_some()) {
        return;
    }
    let Some(ast::Expr::MethodCallExpr(write)) = unwrap.receiver().and_then(peel_parens) else { return };
    if write.name_ref().is_none_or(|n| n.text() != "write_fmt") {
        return;
    }
    let mut arguments = write.arg_list().into_iter().flat_map(|l| l.args());
    let (Some(argument), None) = (arguments.next(), arguments.next()) else { return };
    let Some(ast::Expr::MacroExpr(call)) = peel_parens(argument) else { return };
    let named =
        |c: &ast::MacroCall| c.path().and_then(|p| p.segment()).and_then(|s| s.name_ref()).is_some_and(|n| n.text() == "format_args");
    if !call.macro_call().is_some_and(|c| named(&c)) {
        return;
    }
    let Some(receiver) = write.receiver() else { return };
    if let Some(dest) = stdout_or_stderr(&receiver, outside) {
        sink(Lint::ExplicitWrite, node, expr_start(node), format!("use of `{dest}().write_fmt(...).unwrap()`").into());
    }
}

/// `"stdout"` or `"stderr"` when `expr` is a call of `std::io::stdout` or `std::io::stderr`.
fn stdout_or_stderr(expr: &ast::Expr, outside: Option<&Place<'_>>) -> Option<&'static str> {
    let ast::Expr::CallExpr(call) = peel_parens(expr.clone())? else { return None };
    if call.arg_list().is_none_or(|l| l.args().next().is_some()) {
        return None;
    }
    let ast::Expr::PathExpr(callee) = peel_parens(call.expr()?)? else { return None };
    let path = callee.path()?;
    let is_std = |p: &[String]| matches!(p, [a, b, c] if a == "std" && b == "io" && (c == "stdout" || c == "stderr"));
    let found = std_path(&path, Ns::Value, callee.syntax(), outside, &is_std).filter(|p| is_std(p))?;
    Some(if found[2] == "stdout" { "stdout" } else { "stderr" })
}
