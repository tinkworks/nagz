//! `default_instead_of_iter_empty`: `Empty::default()` for `iter::empty()`, and `manual_c_str_literals`: `b"a\0".as_ptr()`
//! and `CStr::from_bytes_with_nul(b"a\0")` for `c"a"`.

use super::resolve::{Ns, std_path};
use super::{Place, Sink, msrv_allows, peel_parens};
use crate::tokens::expr_start;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, AstToken, HasArgList, IsString};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};

/// Run the lints of this file on a call `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(call) = ast::CallExpr::cast(node.clone()) else { return };
    default_instead_of_iter_empty(&call, config, outside, sink);
    c_str_function(&call, config, outside, sink);
}

/// Run the lints of this file on a method call `node`.
pub(super) fn check_method(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(call) = ast::MethodCallExpr::cast(node.clone()) else { return };
    as_ptr(&call, config, outside, sink);
}

/// The Rust that has `c".."` literals.
pub(crate) const C_STR_LITERALS: u32 = 77;

/// Can the crate use a `c".."` literal: it is in edition 2021 or later, and its `msrv` is Rust 1.77 or later?
fn allows_c_str(node: &SyntaxNode, outside: Option<&Place<'_>>, config: &Config) -> bool {
    config.edition >= 2021 && msrv_allows(node, outside, config, C_STR_LITERALS)
}

/// The literal in `expr` (parentheses peeled) when it is a string or a byte string with escapes and no `r`, that ends in the
/// nul that a `c".."` literal doesn't write: its token, and whether it is a byte string.
fn nul_terminated(expr: &ast::Expr, byte_string_only: bool) -> Option<ast::Literal> {
    let ast::Expr::Literal(literal) = peel_parens(expr.clone())? else { return None };
    is_nul_terminated(literal.token(), byte_string_only).then_some(literal)
}

/// Whether the literal `token` is what [`nul_terminated`] looks for.
pub(crate) fn is_nul_terminated(token: SyntaxToken, byte_string_only: bool) -> bool {
    fn read<S: IsString>(string: &S) -> Option<(String, String)> {
        (!string.is_raw()).then(|| Some((string.text_without_quotes().to_string(), unescape(string)?)))?
    }
    let read = match token.kind() {
        SyntaxKind::BYTE_STRING => ast::ByteString::cast(token).and_then(|s| read(&s)),
        SyntaxKind::STRING if !byte_string_only => ast::String::cast(token).and_then(|s| read(&s)),
        _ => None,
    };
    // The nul is written as itself, `\x00` or `\0`: another way (`\u{0}`) leaves nothing to suggest.
    read.is_some_and(|(text, content)| {
        content.ends_with('\0') && (text.ends_with('\0') || text.ends_with("\\x00") || text.ends_with("\\0"))
    })
}

/// What the escapes of a string stand for, or none when one is wrong.
fn unescape(string: &impl ast::IsString) -> Option<String> {
    let text = string.text_without_quotes().replace("\r\n", "\n");
    let (mut out, mut valid) = (String::new(), true);
    string.unescape(&text, |_, unit| match unit {
        Ok(c) => out.push(c),
        Err(_) => valid = false,
    });
    valid.then_some(out)
}

/// The expression around `node`, past parentheses; for an argument it is the call.
fn parent_expr(node: &SyntaxNode) -> Option<SyntaxNode> {
    let mut at = node.parent()?;
    while at.kind() == SyntaxKind::PAREN_EXPR {
        at = at.parent()?;
    }
    if at.kind() == SyntaxKind::ARG_LIST { at.parent() } else { Some(at) }
}

/// What `expr` is a cast of: `x.cast()` and `x as *const _` are casts of `x`.
fn cast_target(expr: &ast::Expr) -> Option<ast::Expr> {
    match expr {
        ast::Expr::MethodCallExpr(m)
            if m.name_ref().is_some_and(|n| n.text() == "cast") && m.arg_list().is_some_and(|l| l.args().next().is_none()) =>
        {
            m.receiver()
        }
        ast::Expr::CastExpr(c) => c.expr(),
        _ => None,
    }
}

/// `expr` without the casts on it.
fn peel_casts(expr: ast::Expr) -> Option<ast::Expr> {
    let mut at = peel_parens(expr)?;
    while let Some(inner) = cast_target(&at) {
        at = peel_parens(inner)?;
    }
    Some(at)
}

/// Is `func` a path of a function of std's `CStr`: `CStr::from_ptr`, whichever it is?
fn c_str_function_name(func: &ast::Expr, node: &SyntaxNode, outside: Option<&Place<'_>>, any: bool) -> Option<String> {
    let ast::Expr::PathExpr(callee) = peel_parens(func.clone())? else { return None };
    let path = callee.path()?;
    let name = path.segment()?.name_ref()?.text().to_string();
    // Most calls are of something else: the name is read before the path is resolved.
    if !any && !matches!(name.as_str(), "from_ptr" | "from_bytes_with_nul" | "from_bytes_with_nul_unchecked") {
        return None;
    }
    let wanted = |p: &[String]| {
        matches!(p, [a, b, c] if a == "std" && b == "ffi" && c == "CStr")
            || matches!(p, [a, b, c, d] if a == "std" && b == "ffi" && c == "c_str" && d == "CStr")
    };
    let ty = path.qualifier()?;
    // `<CStr>::from_ptr`.
    let found = match ty.segment().and_then(|s| s.type_anchor()) {
        Some(anchor) if anchor.as_token().is_none() => {
            let Some(ast::Type::PathType(inner)) = anchor.syntax().children().find_map(ast::Type::cast) else { return None };
            std_path(&inner.path()?, Ns::Type, node, outside, &wanted)
        }
        Some(_) => None,
        None => std_path(&ty, Ns::Type, node, outside, &wanted),
    };
    found.filter(|p| wanted(p)).map(|_| name)
}

pub(crate) const MANUALLY: &str = "manually constructing a nul-terminated string";
pub(crate) const FROM_BYTES: &str = "calling `CStr::new` with a byte string literal";
pub(crate) const FROM_PTR: &str = "calling `CStr::from_ptr` with a byte string literal";

/// `b"a\0".as_ptr()`, `"a\0".as_ptr()` and either with `.cast()` or `as *const _`: a call that `CStr`'s function around
/// it would have reported.
fn as_ptr(call: &ast::MethodCallExpr, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if call.name_ref().is_none_or(|n| n.text() != "as_ptr") || call.arg_list().is_none_or(|l| l.args().next().is_some()) {
        return;
    }
    let Some(receiver) = call.receiver() else { return };
    let node = call.syntax();
    let Some(literal) = nul_terminated(&receiver, false) else { return };
    if !allows_c_str(node, outside, config) {
        return;
    }
    let mut removed = node.clone();
    while let Some(parent) = removed.ancestors().skip(1).find(|n| n.kind() != SyntaxKind::PAREN_EXPR) {
        let target = ast::Expr::cast(parent.clone()).and_then(|e| cast_target(&e)).and_then(peel_parens);
        let is_cast = target.is_some_and(|t| *t.syntax() == removed);
        if !is_cast {
            break;
        }
        removed = parent;
    }
    let by_c_str = parent_expr(&removed)
        .and_then(ast::CallExpr::cast)
        .is_some_and(|c| c.expr().is_some_and(|f| c_str_function_name(&f, node, outside, true).is_some()));
    if by_c_str {
        return;
    }
    sink(Lint::ManualCStrLiterals, literal.syntax(), expr_start(literal.syntax()), MANUALLY.into());
}

/// `CStr::from_bytes_with_nul(b"a\0")` and the unchecked one, and `CStr::from_ptr(b"a\0".as_ptr().cast())`.
fn c_str_function(call: &ast::CallExpr, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(func) = call.expr() else { return };
    let node = call.syntax();
    let Some(name) = c_str_function_name(&func, node, outside, false) else { return };
    let mut arguments = call.arg_list().into_iter().flat_map(|l| l.args());
    let (Some(argument), None) = (arguments.next(), arguments.next()) else { return };
    if !allows_c_str(node, outside, config) {
        return;
    }
    match name.as_str() {
        "from_bytes_with_nul" | "from_bytes_with_nul_unchecked" => {
            if nul_terminated(&argument, false).is_none() {
                return;
            }
            // Where the error is handled by `unwrap` or `expect`, that is the call that is replaced.
            let parent = parent_expr(node)
                .and_then(ast::MethodCallExpr::cast)
                .filter(|m| m.name_ref().is_some_and(|n| matches!(n.text(), "unwrap" | "expect")));
            let at = parent.as_ref().map_or(node, |p| p.syntax());
            sink(Lint::ManualCStrLiterals, node, expr_start(at), FROM_BYTES.into());
        }
        "from_ptr" => {
            let Some(ast::Expr::MethodCallExpr(as_ptr)) = peel_casts(argument) else { return };
            if as_ptr.name_ref().is_none_or(|n| n.text() != "as_ptr") || as_ptr.arg_list().is_none_or(|l| l.args().next().is_some()) {
                return;
            }
            if as_ptr.receiver().and_then(|r| nul_terminated(&r, true)).is_some() {
                sink(Lint::ManualCStrLiterals, node, expr_start(node), FROM_PTR.into());
            }
        }
        _ => {}
    }
}

/// `Empty::default()`, `iter::Empty::<T>::default()` and `<std::iter::Empty<T>>::default()`: `std::iter::Empty` and no
/// other type of the name.
fn default_instead_of_iter_empty(call: &ast::CallExpr, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if call.arg_list().is_none_or(|l| l.args().next().is_some()) {
        return;
    }
    let Some(ast::Expr::PathExpr(callee)) = call.expr().and_then(peel_parens) else { return };
    let Some(path) = callee.path() else { return };
    if path.segment().and_then(|s| s.name_ref()).is_none_or(|n| n.text() != "default") {
        return;
    }
    let Some(ty) = path.qualifier() else { return };
    let node = call.syntax();
    let is_empty = |p: &[String]| matches!(p, [a, b, c] if a == "std" && b == "iter" && c == "Empty");
    // `<Empty<T>>::default`: the type in the angle brackets.
    let anchor = ty.segment().and_then(|s| s.type_anchor());
    let found = match anchor {
        Some(anchor) if anchor.as_token().is_none() => {
            let Some(ast::Type::PathType(inner)) = anchor.syntax().children().find_map(ast::Type::cast) else { return };
            inner.path().and_then(|p| std_path(&p, Ns::Type, node, outside, &is_empty))
        }
        Some(_) => None,
        None => std_path(&ty, Ns::Type, node, outside, &is_empty),
    };
    if !found.is_some_and(|p| is_empty(&p)) {
        return;
    }
    let message = format!("`{}::iter::empty()` is the more idiomatic way", if config.no_std { "core" } else { "std" });
    sink(Lint::DefaultInsteadOfIterEmpty, node, expr_start(node), message.into());
}
