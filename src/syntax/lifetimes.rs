//! `needless_lifetimes`, `elidable_lifetime_names` and `extra_unused_lifetimes`.
//!
//! Ported from clippy's `lifetimes.rs` (1.100.1), which reads the HIR: a lifetime there is resolved, and so are the paths
//! that hide one (`Ref<u8>` is `Ref<'_, u8>`). Here a path is looked up in the file and among std's well-known names
//! ([`decls`]); where that gives no answer and the answer decides, a lint says nothing.

mod decls;
mod elision;
mod function;
mod implementation;
mod refs;

use super::{Place, Sink};
use crate::source::own_attrs;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode};

/// Run the lints of this file on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if outside.is_some() {
        return;
    }
    match node.kind() {
        SyntaxKind::FN => function::check(node, config, sink),
        SyntaxKind::IMPL => implementation::check(node, sink),
        SyntaxKind::TYPE_BOUND => unused_binder_lifetimes(node, sink),
        _ => {}
    }
}

/// `for<'a> Trait`, where `'a` isn't in the trait.
fn unused_binder_lifetimes(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(bound) = ast::TypeBound::cast(node.clone()) else { return };
    let (Some(binder), Some(ty)) = (bound.for_binder(), bound.ty()) else { return };
    for param in binder.generic_param_list().iter().flat_map(ast::GenericParamList::lifetime_params) {
        let Some(lifetime) = param.lifetime() else { continue };
        let used = ty.syntax().descendants_with_tokens().any(|e| matches!(e, NodeOrToken::Token(t) if t.kind() == SyntaxKind::LIFETIME_IDENT && t.text() == lifetime.text()));
        if !used {
            sink(Lint::ExtraUnusedLifetimes, node, lifetime.syntax().text_range().start(), "this lifetime isn't used in the type".into());
        }
    }
}

/// An item, which has generics of its own.
fn is_item(node: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    matches!(
        node.kind(),
        K::FN | K::STRUCT | K::ENUM | K::UNION | K::TRAIT | K::IMPL | K::TYPE_ALIAS | K::CONST | K::STATIC | K::MODULE | K::EXTERN_BLOCK | K::MACRO_RULES
            | K::MACRO_DEF
    )
}

/// Does the `msrv` that holds at `node`, which the innermost `#[clippy::msrv = ".."]` and then the crate's gives, include Rust
/// 1.`since`?
fn msrv_allows(node: &SyntaxNode, config: &Config, since: u32) -> bool {
    let attribute = node.ancestors().flat_map(|n| own_attrs(&n).collect::<Vec<_>>()).find_map(|a| {
        let version = a.strip_prefix("clippy::msrv=\"")?.strip_suffix('"')?;
        Some(crate::config::minor_of(version))
    });
    attribute.unwrap_or(config.msrv).is_none_or(|msrv| msrv >= since)
}

/// What these lints get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        _ => "not ported yet",
    }
}

#[cfg(test)]
mod tests {
    use crate::Lint;
    use crate::syntax::tests::{found, places};

    const ALL: [Lint; 3] = [Lint::NeedlessLifetimes, Lint::ElidableLifetimeNames, Lint::ExtraUnusedLifetimes];

    /// Every lint's findings in `text`: where and what.
    fn all(text: &str) -> Vec<(u32, u32, String)> {
        let mut out: Vec<_> = ALL.into_iter().flat_map(|lint| found(lint, text)).collect();
        out.sort();
        out
    }

    #[test]
    fn dump() {
        use ra_ap_syntax::{Edition, SourceFile};
        let text = std::fs::read_to_string("/workspaces/tmp-lifetimes/dump.rs").unwrap();
        println!("{:#?}", SourceFile::parse(&text, Edition::Edition2024).tree().syntax());
        let _ = places(Lint::NeedlessLifetimes, "");
        let _ = all("");
    }
}
