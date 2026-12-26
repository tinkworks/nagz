//! The suggestions that write an item in another way or in another place, and what clippy.toml says to write.

use super::control::reindented;
use super::{At, Suggestion, edit, insert, span, sure};
use crate::source::own_attrs;
use ra_ap_syntax::ast::{self, AstNode, HasAttrs, HasVisibility};
use ra_ap_syntax::{Direction, SyntaxKind, SyntaxNode, TextRange};

/// The `replacement` of an entry of `disallowed-methods`. Clippy writes it over the whole path, and its generic arguments would go:
/// `size_of::<T>()` as `ours()`.
pub(super) fn replacement(at: &At<'_>) -> Option<Suggestion> {
    let (_, help) = at.said.split_once(crate::diagnostic::HELP)?;
    let (reason, new) = help.strip_suffix('`')?.rsplit_once(": `")?;
    let range = match ast::Expr::cast(at.node.clone())? {
        ast::Expr::PathExpr(path) => {
            if path.syntax().descendants().any(|n| n.kind() == SyntaxKind::GENERIC_ARG_LIST) {
                return None;
            }
            path.syntax().text_range()
        }
        ast::Expr::MethodCallExpr(call) => call.name_ref()?.syntax().text_range(),
        _ => return None,
    };
    (range.start() == at.start).then(|| sure(reason.to_string(), vec![edit(range, new)]))?
}

/// What is after `#[cfg(test)] mod tests { .. }`, before it.
pub(super) fn before_tests(at: &At<'_>) -> Option<Suggestion> {
    // The item before it in clippy's build has to be the one before it here, and to end where it does: a list of a `use` is items of its own, and
    // what an attribute makes comes after the item.
    let is_plain = |item: &SyntaxNode| {
        let has_list = ast::Use::cast(item.clone()).is_some_and(|u| u.use_tree().is_some_and(|t| t.use_tree_list().is_some()));
        let kept = |a: String| ["allow(", "warn(", "deny(", "expect(", "doc", "inline", "must_use"].iter().any(|k| a.starts_with(k));
        !has_list && item.kind() != SyntaxKind::MACRO_CALL && own_attrs(item).all(kept)
    };
    let items = |direction| at.node.siblings(direction).skip(1).filter(|n| ast::Item::can_cast(n.kind()));
    let before = items(Direction::Prev).next().filter(is_plain)?;
    let after: Vec<SyntaxNode> = items(Direction::Next).collect();
    if !after.iter().all(is_plain) {
        return None;
    }
    let moved = span(at.node.text_range().end(), after.last()?.text_range().end())?;
    let edits = vec![insert(before.text_range().end(), at.source(moved)), edit(moved, "")];
    sure("move the items to before the test module was defined", edits)
}

/// `fn f() -> impl Future<Output = T> { async { .. } }` as `async fn f() -> T { .. }`.
pub(super) fn async_fn(at: &At<'_>) -> Option<Suggestion> {
    let function = ast::Fn::cast(at.node.clone())?;
    let arrow = function.ret_type()?;
    let body = function.body()?;
    let ast::Expr::BlockExpr(future) = body.stmt_list()?.tail_expr()? else { return None };
    // Without its attributes the block may not be what it was; `const` and `async` don't go together.
    if future.async_token().is_none() || future.attrs().next().is_some() || function.const_token().is_some() {
        return None;
    }
    // Clippy only says so of a trait's method.
    let holder = function.syntax().parent().and_then(|list| list.parent()).and_then(ast::Impl::cast);
    if holder.is_some_and(|i| i.trait_().is_some()) {
        return None;
    }
    let ast::Type::ImplTraitType(opaque) = arrow.ty()? else { return None };
    let outputs = opaque.type_bound_list()?.syntax().descendants().filter_map(ast::AssocTypeArg::cast);
    let output = outputs.into_iter().find(|a| a.name_ref().is_some_and(|n| n.text() == "Output"))?.ty()?;
    let output = match &output {
        ast::Type::TupleType(t) if t.fields().next().is_none() => String::new(),
        _ => format!(" -> {}", at.source(output.syntax().text_range())),
    };
    let head = span(at.start, arrow.syntax().text_range().start())?;
    let head = at.source(head).trim_end();
    let new = match function.visibility() {
        Some(vis) => {
            let vis = at.source(vis.syntax().text_range());
            format!("{vis} async {}{output}", head.strip_prefix(vis)?.strip_prefix(' ')?)
        }
        None => format!("async {head}{output}"),
    };
    let block = body.syntax().text_range();
    let inner = reindented(at.source(future.stmt_list()?.syntax().text_range()), at.indent(block.start()))?;
    let header = TextRange::new(at.start, arrow.syntax().text_range().end());
    sure("make the function `async` and return the output of the future directly", vec![edit(header, new), edit(block, inner)])
}
