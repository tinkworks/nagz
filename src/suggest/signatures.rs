//! The suggestions on the head of an item that `--fix` leaves alone.

use super::{At, Suggestion, edit, either, insert, maybe, span};
use ra_ap_syntax::ast::{self, AstNode, HasAttrs, HasName};
use ra_ap_syntax::{SyntaxKind, TextRange, TextSize};

/// `#[non_exhaustive]` on the struct or the enum.
pub(super) fn non_exhaustive(at: &At<'_>) -> Option<Suggestion> {
    // Clippy has a note for one that has it already.
    if ast::AnyHasAttrs::cast(at.node.clone())?.attrs().any(|a| a.syntax().text().to_string().contains("non_exhaustive")) {
        return None;
    }
    let new = format!("#[non_exhaustive]\n{}", at.indentation(at.start));
    maybe("use the `#[non_exhaustive]` attribute instead", vec![insert(at.start, &new)])
}

/// An `extern` before the `fn`.
pub(super) fn abi(at: &At<'_>) -> Option<Suggestion> {
    let function = ast::Fn::cast(at.node.clone())?;
    let word = function.fn_token()?.text_range();
    // Clippy looks for the last `fn` before the name, also in a comment.
    if at.source(span(word.end(), function.name()?.syntax().text_range().start())?).contains("fn") {
        return None;
    }
    let start = word.start();
    either([
        maybe("set an ABI", vec![insert(start, "extern \"C\" ")]),
        maybe("or explicitly set the default", vec![insert(start, "extern \"Rust\" ")]),
    ])
}

/// Without the type parameters that the finding names.
pub(super) fn unused_parameters(at: &At<'_>) -> Option<Suggestion> {
    let function = ast::Fn::cast(at.node.clone())?;
    let places = crate::signatures::places_of_unused(&function, &unused(at.said)?)?;
    maybe(remove_unused(at.said), places.into_iter().map(|place| edit(place, "")).collect())
}

/// The names of the parameters in what the finding says.
fn unused(said: &str) -> Option<Vec<&str>> {
    match said.split_once(LIST) {
        Some((_, names)) => Some(names.split(", ").collect()),
        None => Some(vec![said.split('`').nth(1)?]),
    }
}

const LIST: &str = "in function definition: ";

pub(super) fn remove_unused(said: &str) -> &'static str {
    if said.contains(LIST) { "consider removing the parameters" } else { "consider removing the parameter" }
}

/// Does a where-clause bound one of the parameters that the finding names? Without them it would be left with nothing to bound.
pub(super) fn has_a_where_bound(at: &At<'_>) -> bool {
    let function = ast::Fn::cast(at.node.clone());
    function.zip(unused(at.said)).is_some_and(|(function, names)| crate::signatures::is_bound_in_a_where(&function, &names))
}

/// `a` as `_a`.
pub(super) fn unused_parameter(at: &At<'_>) -> Option<Suggestion> {
    let name = at.token().filter(|t| t.kind() == SyntaxKind::IDENT)?;
    let new = format!("_{}", name.text().strip_prefix("r#").unwrap_or(name.text()));
    maybe("if this is intentional, prefix it with an underscore", vec![edit(name.text_range(), new)])
}

/// `HTTP` as `Http`, and `HTTPServer` as `HttpServer`.
pub(super) fn acronym(at: &At<'_>) -> Option<Suggestion> {
    let token = at.token().filter(|t| t.kind() == SyntaxKind::IDENT)?;
    let name = token.text().strip_prefix("r#").unwrap_or(token.text());
    let mut new = String::with_capacity(name.len());
    let mut after_upper = false;
    let mut rest = name.chars();
    let is_all = name.len() > 2 && name.bytes().all(|b| b.is_ascii_uppercase());
    while let Some(c) = rest.next() {
        // The last of a run is the first letter of the next word, but at the end.
        let in_run = is_all || rest.clone().next().is_none_or(|next| next.is_ascii_uppercase());
        new.push(if after_upper && in_run { c.to_ascii_lowercase() } else { c });
        after_upper = c.is_ascii_uppercase();
    }
    maybe("consider making the acronym lowercase, except the initial letter", vec![edit(token.text_range(), new)])
}

/// `a::{self}` and `a::self` as `a`, and `a::{self as b}` as `a as b`.
pub(super) fn self_import(at: &At<'_>) -> Option<Suggestion> {
    let is_self = |t: &ast::UseTree| t.path().is_some_and(|p| p.syntax().text() == "self");
    let ends_in_self = |t: &ast::UseTree| {
        t.use_tree_list().is_none()
            && t.path().is_some_and(|p| p.qualifier().is_some() && p.segment().is_some_and(|s| s.syntax().text() == "self"))
    };
    let whole = ast::Use::cast(at.node.clone())?.use_tree()?;
    let one = |t: &ast::UseTree| {
        let mut trees = t.use_tree_list()?.use_trees();
        trees.next().filter(|one| is_self(one) && trees.next().is_none())
    };
    // The finding is at the whole `use` when there is nothing else in it.
    let tree = if one(&whole).is_some() || ends_in_self(&whole) {
        whole
    } else {
        let around = at.token()?.parent_ancestors().filter_map(ast::UseTree::cast);
        around.take_while(|t| t.syntax().text_range().start() == at.start).find(|t| one(t).is_some() || ends_in_self(t))?
    };
    let Some(this) = one(&tree) else {
        let path = tree.path()?;
        let range = span(path.qualifier()?.syntax().text_range().end(), path.syntax().text_range().end())?;
        return maybe("consider omitting `::self`", vec![edit(range, "")]);
    };
    let last = tree.path()?.segment()?.syntax().text_range();
    let edit = match this.rename() {
        Some(rename) => {
            let name = rename.name().map_or_else(|| "_".to_string(), |n| n.text().to_string());
            edit(span(last.start(), tree.syntax().text_range().end())?, format!("{} as {name}", at.source(last)))
        }
        None => edit(span(last.end(), tree.syntax().text_range().end())?, ""),
    };
    maybe("consider omitting `::{self}`", vec![edit])
}

/// `async fn f() -> T { a }` as `fn f() -> impl Future<Output = T> { std::future::ready(a) }`.
pub(super) fn ready(at: &At<'_>) -> Option<Suggestion> {
    let function = ast::Fn::cast(at.node.clone())?;
    let body = function.body()?;
    // Each `return` has an edit in clippy's, also one that a `?` or a macro makes.
    let leaves = |kind| matches!(kind, SyntaxKind::RETURN_EXPR | SyntaxKind::TRY_EXPR | SyntaxKind::MACRO_CALL);
    if body.syntax().descendants().any(|n| leaves(n.kind())) {
        return None;
    }
    let returned = function.ret_type()?.ty()?.syntax().text_range();
    let tail = body.tail_expr()?.syntax().text_range();
    let word = function.async_token()?.text_range();
    let rest = &at.text[usize::from(word.end())..];
    let space = TextSize::of(&rest[..rest.len() - rest.trim_start().len()]);
    let (ty, value) = (at.source(returned), at.source(tail));
    let edits = vec![
        edit(TextRange::new(word.start(), word.end() + space), ""),
        edit(returned, format!("impl Future<Output = {ty}>")),
        edit(tail, format!("{}::future::ready({value})", at.std())),
    ];
    maybe(format!("consider removing the `async` from this function and returning `impl Future<Output = {ty}>` instead"), edits)
}
