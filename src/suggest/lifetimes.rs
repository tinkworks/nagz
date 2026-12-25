//! What `needless_lifetimes` and `elidable_lifetime_names` suggest.

use super::{At, Edit, Suggestion, edit, span, sure};
use ra_ap_syntax::ast::{self, AstNode, HasAttrs, HasGenericParams, HasName, HasTypeBounds};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, SyntaxToken, TextSize};

/// `fn f<'a>(x: &'a T<'a>)` as `fn f(x: &T<'_>)`: the finding says which lifetimes go.
pub(super) fn elided(at: &At<'_>) -> Option<Suggestion> {
    let (_, names) = at.said.split_once("could be elided: ")?;
    let names: Vec<&str> = names.split(", ").collect();
    let (params, places): (_, Vec<SyntaxNode>) = if let Some(f) = ast::Fn::cast(at.node.clone()) {
        // rustc has the lifetimes of an `async fn` elsewhere, and clippy no edit.
        if f.async_token().is_some() {
            return None;
        }
        let places = [f.param_list().map(|p| p.syntax().clone()), f.ret_type().map(|r| r.syntax().clone())];
        (f.generic_param_list()?, places.into_iter().flatten().collect())
    } else {
        let this = ast::Impl::cast(at.node.clone())?;
        let params = this.generic_param_list()?;
        let rest = this.syntax().children().filter(|n| n.text_range().start() >= params.syntax().text_range().end());
        (params.clone(), rest.collect())
    };
    let mut edits = without(&params, &names)?;
    let tokens = places.iter().flat_map(SyntaxNode::descendants_with_tokens).filter_map(ra_ap_syntax::NodeOrToken::into_token);
    // An item in a body sees none of the lifetimes around it: one of the same name is its own.
    let is_in_an_item = |t: &SyntaxToken| {
        let within = t.parent_ancestors().take_while(|n| n != at.node);
        within.filter(|n| ast::Item::can_cast(n.kind())).any(|n| n.parent().is_some_and(|p| p.kind() == SyntaxKind::STMT_LIST))
    };
    let is_one = |t: &SyntaxToken| t.kind() == SyntaxKind::LIFETIME_IDENT && names.contains(&t.text()) && !is_in_an_item(t);
    let uses: Vec<SyntaxToken> = tokens.filter(is_one).collect();
    // Of an `impl`, each has one use.
    if at.node.kind() == SyntaxKind::IMPL && uses.len() != names.len() {
        return None;
    }
    for token in uses {
        edits.push(at.used(&token)?);
    }
    sure("elide the lifetimes", edits)
}

impl At<'_> {
    /// A use of an elided lifetime: gone after a `&`, and `'_` anywhere else.
    fn used(&self, token: &SyntaxToken) -> Option<Edit> {
        let range = token.text_range();
        let of = token.parent()?.parent()?;
        if !matches!(of.kind(), SyntaxKind::REF_TYPE | SyntaxKind::SELF_PARAM) {
            return Some(edit(range, "'_"));
        }
        let rest = &self.text[usize::from(range.end())..];
        let space = TextSize::of(&rest[..rest.len() - rest.trim_start().len()]);
        Some(edit(span(range.start(), range.end() + space)?, ""))
    }
}

/// `params` without those of `names`: each goes with the comma after it, but the last ones with the comma before.
fn without(params: &ast::GenericParamList, names: &[&str]) -> Option<Vec<Edit>> {
    let all: Vec<ast::GenericParam> = params.generic_params().collect();
    if all.len() == names.len() {
        return Some(vec![edit(params.syntax().text_range(), "")]);
    }
    if all.iter().any(|p| p.attrs().next().is_some()) {
        return None;
    }
    // What rustc has as the span of a lifetime is its name, without its bounds.
    let name = |p: &ast::GenericParam| match p {
        ast::GenericParam::LifetimeParam(l) => l.lifetime().map(|l| l.syntax().text_range()),
        ast::GenericParam::TypeParam(t) => t.name().map(|n| n.syntax().text_range()),
        ast::GenericParam::ConstParam(c) => Some(c.syntax().text_range()),
    };
    let is_elided =
        |p: &ast::GenericParam| matches!(p, ast::GenericParam::LifetimeParam(l) if l.lifetime().is_some_and(|l| names.contains(&l.text())));
    let mut edits = Vec::new();
    let mut to_the_end = true;
    for (i, param) in all.iter().enumerate().rev() {
        if !is_elided(param) {
            to_the_end = false;
            continue;
        }
        let range = match all.get(i + 1) {
            Some(next) if !to_the_end => span(name(param)?.start(), name(next)?.start())?,
            _ => {
                let before = all.get(i.checked_sub(1)?)?;
                // Its bounds would go too.
                if matches!(before, ast::GenericParam::LifetimeParam(l) if l.type_bound_list().is_some()) {
                    return None;
                }
                span(name(before)?.end(), param.syntax().text_range().end())?
            }
        };
        edits.push(edit(range, ""));
    }
    Some(edits)
}
