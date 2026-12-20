//! `excessive_nesting`: a block, or a trait, an `impl` or a `mod` with its items in the file, more deeply in others than
//! `excessive-nesting-threshold` says. clippy reports the outermost one, and doesn't look inside it.

use super::{Place, Sink};
use crate::Config;
use crate::Lint;
use crate::source::head_start;
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, WalkEvent};

/// The lints of the whole file, which is walked once here.
pub(super) fn check(file: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let threshold = config.flow.nesting_threshold;
    if threshold == 0 {
        return;
    }
    // The depth of the blocks and items around the node being left, and how deep a node that isn't looked into is.
    let mut depth: u64 = 0;
    let mut skip: usize = 0;
    let mut counted: Vec<bool> = Vec::new();
    for event in crate::work::counted(file.preorder()) {
        match event {
            WalkEvent::Enter(node) => {
                let kind = node.kind();
                let is_block = kind == SyntaxKind::STMT_LIST && node.parent().and_then(ast::BlockExpr::cast).is_some();
                let is_item = matches!(kind, SyntaxKind::TRAIT | SyntaxKind::IMPL)
                    || (kind == SyntaxKind::MODULE && node.children().any(|c| c.kind() == SyntaxKind::ITEM_LIST));
                if skip > 0 {
                    skip += 1;
                    counted.push(false);
                    continue;
                }
                let mut counts = false;
                if is_block {
                    // `unsafe { .. }` and `'a: { .. }` don't start with a brace: they are not blocks to count, and
                    // nothing in them is looked at.
                    let block = node.parent().and_then(ast::BlockExpr::cast);
                    if block.is_some_and(|b| b.unsafe_token().is_some() || b.label().is_some()) {
                        skip = 1;
                        counted.push(false);
                        continue;
                    }
                    counts = true;
                } else if is_item {
                    counts = true;
                }
                if counts {
                    depth += 1;
                    if depth > threshold {
                        let (level_of, at) = if is_block {
                            (node.parent().unwrap_or_else(|| node.clone()), node.text_range().start())
                        } else {
                            (node.clone(), head_start(&node))
                        };
                        sink(Lint::ExcessiveNesting, &level_of, at, "this block is too nested".into());
                        // Not looked into.
                        skip = 1;
                    }
                }
                counted.push(counts);
            }
            WalkEvent::Leave(_) => {
                let counts = counted.pop().unwrap_or(false);
                skip = skip.saturating_sub(1);
                depth -= u64::from(counts);
            }
        }
    }
}

/// How many blocks and items are around `node`, itself included, in its tree: `None` if one is `unsafe` or labeled, and
/// nothing in it is looked at.
fn level(node: &SyntaxNode, wrapper: bool) -> Option<u64> {
    let mut count = 0;
    for around in node.ancestors() {
        crate::work::step(1);
        match around.kind() {
            SyntaxKind::STMT_LIST => {
                let block = around.parent().and_then(ast::BlockExpr::cast);
                if block.as_ref().is_some_and(|b| b.unsafe_token().is_some() || b.label().is_some()) {
                    return None;
                }
                count += u64::from(block.is_some());
            }
            SyntaxKind::TRAIT | SyntaxKind::IMPL => count += 1,
            SyntaxKind::MODULE if around.children().any(|c| c.kind() == SyntaxKind::ITEM_LIST) => count += 1,
            _ => {}
        }
    }
    // The function that the arguments are put in has a block of its own.
    Some(count.saturating_sub(u64::from(wrapper)))
}

/// The depth of the call of the macro in `place`, which is where its arguments start.
fn base(place: &Place<'_>) -> Option<u64> {
    let own = level(place.call, place.outside.is_some())?;
    Some(own + place.outside.map_or(Some(0), base)?)
}

/// Is `node`, in the arguments of the macro in `place`, outside what the macro writes of its own? A block of the macro's
/// is one that clippy doesn't look into, so what `println!` has among its arguments isn't looked at, and what `write!`
/// has is. `assert!` has the condition outside its block, and the message in it.
fn is_outside_the_macro_s_block(node: &SyntaxNode, place: &Place<'_>) -> bool {
    let name = ast::MacroCall::cast(place.call.clone()).and_then(|c| c.path()).and_then(|p| p.segment()).and_then(|s| s.name_ref());
    match name.as_ref().map(|n| super::bare(n.text())) {
        Some(
            "println" | "print" | "eprintln" | "eprint" | "format" | "assert_eq" | "assert_ne" | "debug_assert" | "debug_assert_eq"
            | "debug_assert_ne",
        ) => false,
        Some("assert") => {
            // The first argument of the call that the arguments are put in.
            let wrapper = node.ancestors().find(|a| {
                a.parent().is_some_and(|l| {
                    l.kind() == SyntaxKind::ARG_LIST
                        && super::super::arguments::is_wrapper(&l.parent().unwrap_or_else(|| l.clone()), Some(place))
                })
            });
            wrapper.is_some_and(|arg| arg.prev_sibling().is_none())
        }
        _ => true,
    }
}

/// A block in the arguments of one of std's macros. clippy sees these as written, at the depth the call is.
pub(super) fn in_arguments(block: &SyntaxNode, place: &Place<'_>, config: &Config, sink: &mut Sink<'_>) {
    let threshold = config.flow.nesting_threshold;
    if threshold == 0 || block.kind() != SyntaxKind::STMT_LIST || block.parent().and_then(ast::BlockExpr::cast).is_none() {
        return;
    }
    // Each macro around it must let it be seen.
    let (mut node, mut around) = (block.clone(), Some(place));
    while let Some(p) = around {
        if !is_outside_the_macro_s_block(&node, p) {
            return;
        }
        (node, around) = (p.call.clone(), p.outside);
    }
    let (Some(local), Some(base)) = (level(block, true), base(place)) else { return };
    if local > 0 && base + local == threshold + 1 {
        let level_of = block.parent().unwrap_or_else(|| block.clone());
        sink(Lint::ExcessiveNesting, &level_of, block.text_range().start(), "this block is too nested".into());
    }
}
