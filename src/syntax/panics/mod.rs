//! The `restriction` lints that keep code from panicking: `indexing_slicing`, `string_slice`, `panic_in_result_fn`, and
//! what `expect_used` and `panic` need beside [`crate::tokens`], which finds a method's or a macro's call by its name;
//! and `unwrap_in_result` and, of clippy's `nursery`, `fallible_impl_from` ([`unwraps`]).
//! Ported from clippy's source (`indexing_slicing.rs`, `strings.rs`, `panic_in_result_fn.rs`, `panic_unimplemented.rs` and
//! `methods/unwrap_expect_used.rs`, of 1.100.1).
//!
//! clippy asks the compiler for the type of what is indexed. This reads it where it is written ([`super::options::ty`]) and
//! says nothing where it isn't.

pub(in crate::syntax) mod result_fn;
pub(in crate::syntax) mod unwraps;

use super::arguments::OwnMacros;
use super::idioms::resolve::{Ns, std_path};
use super::idioms::{around, in_const, peel_parens};
use super::options::ty::{Cx, Length, Ty};
use super::scan::wanted;
use super::{Place, Sink, bare};
use crate::tokens::expr_start;
use crate::work::metered;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasArgList, RangeItem};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(kind, K::CALL_EXPR | K::FN | K::IMPL | K::INDEX_EXPR | K::METHOD_CALL_EXPR)
}

/// Run every lint of this module on `node` itself. `outside` is the macro call whose arguments `node` is in.
pub(super) fn check(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    match node.kind() {
        SyntaxKind::INDEX_EXPR if looks_at_indices() => metered("indices", || index(node, config, own, outside, sink)),
        SyntaxKind::CALL_EXPR => {
            if wanted(Lint::Panic) {
                metered("panic_any", || panic_any(node, outside, sink));
            }
            if wanted(Lint::UnwrapInResult) {
                metered("unwrap_in_result", || unwraps::in_result(node, config, outside, sink));
            }
        }
        SyntaxKind::METHOD_CALL_EXPR if wanted(Lint::UnwrapInResult) => {
            metered("unwrap_in_result", || unwraps::in_result(node, config, outside, sink));
        }
        SyntaxKind::IMPL if outside.is_none() && wanted(Lint::FallibleImplFrom) => {
            metered("fallible_impl_from", || unwraps::from(node, config, own, sink));
        }
        SyntaxKind::FN if wanted(Lint::PanicInResultFn) => metered("panic_in_result_fn", || result_fn::check(node, own, sink)),
        _ => {}
    }
}

/// Does a lint of this file look at what is indexed?
pub(super) fn looks_at_indices() -> bool {
    wanted(Lint::IndexingSlicing) || wanted(Lint::StringSlice)
}

/// Can the name `text` have `unwrap_in_result` find something in the arguments of a macro of std's?
pub(super) fn may_matter(text: &str) -> bool {
    matches!(text, "expect" | "unwrap") && wanted(Lint::UnwrapInResult)
}

/// `indexing_slicing` and `string_slice` on the index `node`.
fn index(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(expr) = ast::IndexExpr::cast(node.clone()) else { return };
    let (Some(base), Some(index)) = (expr.base(), expr.index().and_then(peel_parens)) else { return };
    let cx = Cx::new(node, outside);
    let ty = cx.expr(&base);
    // One that std makes, as by a `format!`, is only known when more is asked.
    let is_made_text = || ty == Ty::Unknown && wanted(Lint::StringSlice) && is_text(&Cx::new(node, outside).exact(own).expr(&base));
    if is_text(&ty) || is_made_text() {
        let message = "indexing into a string may panic if the index is within a UTF-8 character";
        sink(Lint::StringSlice, node, expr_start(node), message.into());
        return;
    }
    let may_panic = match (&index, &ty.clone().peeled()) {
        (ast::Expr::RangeExpr(r), Ty::Array(_, length)) => range_may_panic(&cx, r, *length),
        // `v[..]` is all of it.
        (ast::Expr::RangeExpr(r), _) => r.start().is_some() || r.end().is_some(),
        // rustc finds a constant index that is out of bounds.
        (_, Ty::Array(..)) => varies(&cx, &index),
        _ => true,
    };
    if !may_panic || !has_get(&ty) || (config.suppress_restriction_lint_in_const && in_const(node, outside)) {
        return;
    }
    // What of it is in the range is for its help (`src/suggest/helps.rs`).
    let message = match &index {
        ast::Expr::RangeExpr(r) => match (r.start().is_some(), r.end().is_some()) {
            (false, _) => "slicing may panic\n  = help: ..n",
            (_, false) => "slicing may panic\n  = help: n..",
            _ => "slicing may panic\n  = help: n..m",
        },
        _ => "indexing may panic",
    };
    sink(Lint::IndexingSlicing, node, expr_start(node), message.into());
}

/// Is `ty` a string, itself or by what it derefs to?
fn is_text(ty: &Ty) -> bool {
    match ty {
        Ty::Str | Ty::String => true,
        Ty::Ref(inner, _) | Ty::Owner(inner, _) => is_text(inner),
        _ => false,
    }
}

/// Does `ty` deref to a slice or an array, or have a `get` that gives what an index does? Clippy looks for that `get`
/// where the type isn't a reference.
fn has_get(ty: &Ty) -> bool {
    let mut at = ty;
    while let Ty::Ref(inner, _) | Ty::Owner(inner, _) = at {
        at = inner;
    }
    match at {
        Ty::Slice(_) | Ty::Array(..) | Ty::Vec(_) => true,
        Ty::Keyed(..) => !matches!(ty, Ty::Ref(..)),
        _ => false,
    }
}

/// May the range `r` be out of an array of `length`, as clippy says it: not where both ends are constants, and not where one
/// is and is past the end, which `out_of_bounds_indexing` reports?
fn range_may_panic(cx: &Cx<'_>, r: &ast::RangeExpr, length: Length) -> bool {
    /// One end of a range: a number, something that varies, or a constant that isn't read here.
    enum End {
        Is(u128),
        Varies,
        Unread,
    }
    let end = |e: Option<ast::Expr>, open: End| match e.and_then(peel_parens) {
        None => open,
        Some(e) if varies(cx, &e) => End::Varies,
        Some(e) => cx.number(&e).map_or(End::Unread, End::Is),
    };
    let closed = r.op_kind() == Some(ast::RangeOp::Inclusive);
    let written = match (end(r.start(), End::Is(0)), end(r.end(), End::Is(0))) {
        (End::Varies, End::Varies) => return length != Length::Unknown,
        // Up to the array's own end.
        (End::Varies, End::Is(_)) if r.end().is_none() => 0,
        (End::Varies, End::Is(n)) => n.saturating_add(u128::from(closed)),
        (End::Is(n), End::Varies) => n,
        _ => return false,
    };
    match length {
        Length::Is(length) => written <= length,
        // At least none.
        Length::Some => written == 0,
        Length::Unknown => false,
    }
}

/// Is `e` surely no constant to clippy, which folds operators, literals and named constants and nothing else here?
fn varies(cx: &Cx<'_>, e: &ast::Expr) -> bool {
    match e {
        ast::Expr::ParenExpr(p) => p.expr().is_some_and(|e| varies(cx, &e)),
        // A local, whatever it is set to.
        ast::Expr::PathExpr(p) => cx.is_local(p),
        ast::Expr::PrefixExpr(p) => p.expr().is_some_and(|e| varies(cx, &e)),
        ast::Expr::BinExpr(b) => {
            let folds = matches!(b.op_kind(), Some(ast::BinaryOp::ArithOp(_)));
            folds && (b.lhs().is_some_and(|e| varies(cx, &e)) || b.rhs().is_some_and(|e| varies(cx, &e)))
        }
        ast::Expr::FieldExpr(f) => f.expr().is_some_and(|e| varies(cx, &e)),
        ast::Expr::CallExpr(c) => c.arg_list().is_some_and(|a| a.args().next().is_some()),
        ast::Expr::AwaitExpr(_) | ast::Expr::CastExpr(_) | ast::Expr::MethodCallExpr(_) | ast::Expr::TryExpr(_) => true,
        _ => false,
    }
}

/// `panic`'s other finding: a call of `std::panic::panic_any`.
fn panic_any(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(call) = ast::CallExpr::cast(node.clone()) else { return };
    let Some(ast::Expr::PathExpr(callee)) = call.expr().and_then(peel_parens) else { return };
    let Some(path) = callee.path() else { return };
    if path.segment().and_then(|s| s.name_ref()).is_none_or(|n| bare(n.text()) != "panic_any") {
        return;
    }
    let wanted = |p: &[String]| matches!(p, [a, b, c] if a == "std" && b == "panic" && c == "panic_any");
    let is_std = std_path(&path, Ns::Value, node, outside, &wanted).is_some_and(|p| wanted(&p));
    let constant = || around(node, outside).iter().find_map(crate::tokens::const_context).unwrap_or(false);
    if is_std && !constant() {
        sink(Lint::Panic, node, expr_start(node), "`panic_any` should not be present in production code".into());
    }
}

/// Is `call`, a call of a method `expect` or `expect_err`, one of an `Option`'s or a `Result`'s? `outer` is the macro call whose
/// arguments it is in. A parser may have a method of that name, so where the receiver's type isn't written, the argument must be
/// a message.
pub(crate) fn expects(call: &ast::MethodCallExpr, outer: Option<&SyntaxNode>) -> bool {
    let mut args = call.arg_list().into_iter().flat_map(|l| l.args());
    let (Some(message), None) = (args.next(), args.next()) else { return false };
    let Some(receiver) = call.receiver() else { return false };
    let err = call.name_ref().is_some_and(|n| n.text() == "expect_err");
    let place = outer.map(|call| Place { call, outside: None, format: None, depth: 0 });
    let cx = Cx::new(call.syntax(), place.as_ref());
    match cx.expr(&receiver).peeled() {
        Ty::Option(_) => !err,
        Ty::Result(ok) => !err || *ok != Ty::Never,
        Ty::Sure(ok) => err && *ok != Ty::Never,
        Ty::Unknown => !is_self(&receiver) && !cx.facts.defs.contains_key("expect") && is_message(&cx, &message),
        _ => false,
    }
}

fn is_self(e: &ast::Expr) -> bool {
    matches!(e, ast::Expr::PathExpr(p) if p.syntax().text() == "self")
}

/// Is `e` a text for a person: not one of signs alone, as a parser is given?
fn is_message(cx: &Cx<'_>, e: &ast::Expr) -> bool {
    let formats = |e: &ast::Expr| {
        let ast::Expr::MacroExpr(m) = e else { return false };
        let name = m.macro_call().and_then(|c| c.path()).and_then(|p| p.segment()).and_then(|s| s.name_ref());
        name.is_some_and(|n| matches!(n.text(), "concat" | "format"))
    };
    match e {
        ast::Expr::Literal(l) if matches!(l.kind(), ast::LiteralKind::String(_)) => l.token().text().contains(char::is_alphabetic),
        ast::Expr::ParenExpr(p) => p.expr().is_some_and(|e| is_message(cx, &e)),
        ast::Expr::RefExpr(r) if r.expr().is_some_and(|e| formats(&e)) => true,
        e => formats(e) || matches!(cx.expr(e).peeled(), Ty::Str | Ty::String),
    }
}

/// What the lints of this module get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::ExpectUsed => {
            "an `expect` of a receiver whose type isn't written is taken for Option's or Result's when its argument is a message (a string \
             with a letter, a `format!`, or a name whose type is written as a string) and the file has no function `expect`: one of a type \
             that another file defines is reported where only an expression without a written type leads to it, and an `expect` with any other \
             argument is missed; so is one of a type whose name is an alias of another file and doesn't end in `Option` or `Result`; an \
             error that can't be is seen only where the `Result` is written with `Infallible` or `!`; in a macro's arguments, a call that \
             the macro drops, rewrites or makes part of a constant; with `allow-expect-in-tests`, a function that another file's macro makes \
             a `#[test]` of; code under a `cfg` that nagz can't tell to be off here is reported"
        }
        Lint::IndexingSlicing => {
            "reports only what is indexed by a written type: a binding, a parameter or a constant of one, a field of a struct of the same \
             file (missed where a `use` of the file imports the struct by a path that starts with `crate`, or another file's of that name), a function or a method of the same file that returns one, and what an index, `as_bytes`, `as_slice`, `to_vec`, `clone` or a \
             dereference gives of those; for `Vec`, `VecDeque`, `HashMap`, `BTreeMap`, slices and arrays, and a `Box`, an `Rc`, an `Arc` or a `Cow` \
             of one. Any other receiver waits for the type tier: one whose type has to be inferred (`vec![..]`, `collect()`), or that is of \
             another file or crate, or has a `get` of its own. An index into an array is reported when it surely isn't constant, and a \
             range of one is missed when an end or the length is neither a number, a constant of the file that is set to one, nor surely not constant; an index in the arguments of a macro that isn't std's is missed; a `Vec` or a `String` that \
             a glob gives is taken for std's; code under a `cfg` that nagz can't tell to be off here is reported"
        }
        Lint::StringSlice => {
            "reports only what is sliced by a written type, as `indexing_slicing` does: a `str`, a `String`, a `Box`, an `Rc`, an `Arc` or a `Cow` of \
             one, a string literal, and what `as_str` and `trim` give of those; one whose type has to be inferred waits for the type tier, \
             and a slice in the arguments of a macro that isn't std's is missed; code under a `cfg` that nagz can't tell to be off here is reported"
        }
        Lint::PanicInResultFn => {
            "a function whose return type is an alias of another file or crate than std (`anyhow::Result`), or one that a `mod` of the file imports by name from its parent, and an `async` one that a macro's \
             attribute makes into one that isn't (`#[tokio::main]`), are missed; so is a panic that a macro writes, and one in a package where a file gives the name of its macro to one that others may call; in the arguments of a macro \
             that isn't std's, a panic that the macro drops, or puts whole in an expression of its own, counts; a macro of the name that a glob or `#[macro_use]` brings from another \
             crate is taken for std's; code under a `cfg` that nagz can't tell to be off here is reported"
        }
        Lint::Panic | Lint::Unimplemented | Lint::Unreachable => {
            "a macro of that name that comes from another crate by `#[macro_use]` or a glob is taken for std's; a call of std's is missed in a \
             package where a file gives the name to a macro that others may call; in another macro's arguments, a call that the macro drops \
             or rewrites, or puts whole in an expression of its own where it isn't std's; one that a macro writes is missed, as clippy misses it; a macro that a `use` renames \
             inside a function, or in the arguments of another macro; a `panic_any` in the arguments of a macro; with `allow-panic-in-tests`, a function that another file's macro makes a `#[test]` of; code under a `cfg` that nagz can't tell to be off here is reported"
        }
        Lint::UnwrapInResult => {
            "reports only an `unwrap` or an `expect` of something that is known for the type that the function returns: by a written type, or by the name of a method of std's that gives it \
             (`next`, `parse`), which a method of another file or crate may have and give the other. A function whose return type is an alias of another file or crate than std is missed; so are \
             an `unwrap` in the arguments of a macro that isn't std's and one that is called by a path through an alias (`Answer::unwrap(a)`); code under a `cfg` that nagz can't tell to be on here"
        }
        Lint::FallibleImplFrom => {
            "an `unwrap` of something whose type isn't written is taken for an `Option`'s or a `Result`'s unless the file has a function `unwrap`: one of a type of another file or crate is \
             reported; a `From` that a macro writes is missed, and so is a panic that a macro of the file writes; code under a `cfg` that nagz can't tell to be on here"
        }
        _ => "",
    }
}

#[cfg(test)]
mod tests;
