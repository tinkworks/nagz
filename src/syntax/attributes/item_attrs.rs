//! `repr_packed_without_abi` and `inline_fn_without_body`, ported from clippy 1.100.1's `attrs/repr_attributes.rs` and
//! `inline_fn_without_body.rs`: what one attribute says of the item it is on.

use super::list::{Entry, List};
use super::meta::Inner;
use crate::source::head_start;
use crate::syntax::Sink;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasName};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

/// A `packed` representation with no `C` and no `Rust` beside it. The `repr`s of an item are one list, wherever they are
/// written.
pub(super) fn repr_packed(list: &List, node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let (mut packed, mut abi) = (false, false);
    let settled = list.entries.iter().filter_map(|e| if let Entry::Attr { meta, .. } = e { Some((meta, true)) } else { None });
    // One that a feature or a target decides may be the ABI, and isn't taken for a `packed`.
    for (meta, is_settled) in settled.chain(list.undecided.iter().map(|(_, meta)| (meta, false))) {
        if !meta.has_name("repr") {
            continue;
        }
        for item in meta.list().into_iter().flatten().filter_map(Inner::meta) {
            match (item.ident(), item.is_word()) {
                (Some("packed"), _) => packed |= is_settled,
                (Some("C" | "Rust"), true) => abi = true,
                _ => {}
            }
        }
    }
    // `repr(Rust)` is from Rust 1.74, and no one before it can write what the lint asks for.
    if packed && !abi && !super::msrv_before(node, config, 74) {
        sink(Lint::ReprPackedWithoutAbi, node, head_start(node), "item uses `packed` representation without ABI-qualification".into());
    }
}

/// `#[inline]` on a method of a trait that has no body.
pub(super) fn inline_without_body(list: &List, node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(method) = ast::Fn::cast(node.clone()).filter(|f| f.body().is_none()) else { return };
    let in_trait = node
        .parent()
        .filter(|p| p.kind() == SyntaxKind::ASSOC_ITEM_LIST)
        .and_then(|p| p.parent())
        .is_some_and(|t| t.kind() == SyntaxKind::TRAIT);
    if !in_trait {
        return;
    }
    let inline = list.entries.iter().find_map(|e| match e {
        Entry::Attr { start, meta, .. } if meta.has_name("inline") && (meta.is_word() || meta.list().is_some()) => Some(*start),
        _ => None,
    });
    if let (Some(at), Some(name)) = (inline, method.name()) {
        sink(Lint::InlineFnWithoutBody, node, at, format!("use of `#[inline]` on trait method `{name}` which has no body").into());
    }
}
