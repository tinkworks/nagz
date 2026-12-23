//! `mut_from_ref`, ported from clippy 1.100.1's `ptr/mut_from_ref.rs`: a `&mut` in a function's result that lives as long
//! as only immutable references of its parameters, in a function that has `unsafe` in it or a signature alone.
//!
//! Which lifetime each reference has is what the elision rules say of what is written: `&self` gives its own to the
//! result, else the one lifetime that the parameters use. A lifetime that a type gives with no mark of it
//! (`Ref<T>` with no `'a`) isn't seen, and where it would make the answer one, nothing is reported.

use super::{Place, Sink};
use crate::Lint;
use crate::source::head_start;
use ra_ap_syntax::ast;
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxKind, SyntaxNode, TextSize};
use std::collections::BTreeSet;

/// Which lifetime a reference has: its name, or none given, so a one of its own.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Region {
    Named(String),
    /// By the index of the occurrence among the parameters.
    Elided(usize),
}

/// A lifetime where a parameter has one, and what it is on.
struct Use {
    region: Region,
    /// An immutable reference, whose span a finding notes.
    immutable_reference: bool,
}

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::FN)
}

pub(super) fn check(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(f) = ast::Fn::cast(node.clone()).filter(|_| outside.is_none()) else { return };
    // An inherent method, a function of the crate or a trait's: not a trait impl's, which the trait's signature fixes, and
    // not a function of an extern block.
    let parent = node.parent();
    let owner = parent.as_ref().and_then(SyntaxNode::parent);
    let in_trait_impl = owner.as_ref().and_then(|o| ast::Impl::cast(o.clone())).is_some_and(|imp| imp.trait_().is_some());
    match parent.as_ref().map(SyntaxNode::kind) {
        Some(SyntaxKind::ASSOC_ITEM_LIST) if in_trait_impl => return,
        Some(SyntaxKind::EXTERN_ITEM_LIST) => return,
        _ => {}
    }
    // The output of an `async fn` is a type that the compiler wrote.
    if f.async_token().is_some() {
        return;
    }
    let Some(output) = f.ret_type().and_then(|r| r.ty()) else { return };
    let mut outs = Vec::new();
    mutable_references(output.syntax(), &mut outs);
    if outs.is_empty() {
        return;
    }
    if let Some(body) = f.body()
        && f.unsafe_token().is_none()
        && !has_unsafe(body.syntax())
    {
        return;
    }
    let Some(list) = f.param_list() else { return };
    let (inputs, self_region) = inputs(&list);
    for (span, lifetime) in outs {
        let region = match lifetime {
            Some(l) if l != "'_" => Region::Named(l),
            // Elided: the one the elision rules give it.
            _ => {
                let distinct: BTreeSet<&Region> = inputs.iter().map(|u| &u.region).collect();
                let mut distinct = distinct.into_iter();
                match (&self_region, distinct.next(), distinct.next()) {
                    (Some(region), _, _) => region.clone(),
                    (None, Some(only), None) => only.clone(),
                    _ => continue,
                }
            }
        };
        let same: Vec<&Use> = inputs.iter().filter(|u| u.region == region).collect();
        if !same.is_empty() && same.iter().all(|u| u.immutable_reference) {
            sink(Lint::MutFromRef, node, span, "mutable borrow from immutable input(s)".into());
        }
    }
}

/// Whether a body has an `unsafe` block, in a closure too but not in an item, or a macro's call with the word in it. What
/// a macro of the crate writes that has no mention of it is what clippy sees; this can't.
fn has_unsafe(body: &SyntaxNode) -> bool {
    let mut todo = vec![body.clone()];
    while let Some(node) = todo.pop() {
        for child in node.children() {
            let is_call = child.kind() == SyntaxKind::MACRO_CALL;
            // What an item holds is another body.
            if ast::Item::can_cast(child.kind()) && !is_call {
                continue;
            }
            let block = ast::BlockExpr::cast(child.clone()).is_some_and(|b| b.unsafe_token().is_some());
            let in_call =
                is_call && child.descendants_with_tokens().filter_map(NodeOrToken::into_token).any(|t| t.kind() == SyntaxKind::UNSAFE_KW);
            if block || in_call {
                return true;
            }
            todo.push(child);
        }
    }
    false
}

/// Each `&mut` of a result type, with the lifetime it names, in the order clippy visits them. What a function pointer, a
/// closure's `Fn(..)`, a trait object or an `impl Trait` holds has lifetimes of its own.
fn mutable_references(ty: &SyntaxNode, out: &mut Vec<(TextSize, Option<String>)>) {
    if opaque(ty) {
        return;
    }
    if let Some(r) = ast::RefType::cast(ty.clone()).filter(|r| r.mut_token().is_some()) {
        out.push((head_start(ty), r.lifetime().map(|l| l.text().to_string())));
    }
    for child in ty.children() {
        mutable_references(&child, out);
    }
}

/// A type whose lifetimes are its own or that the compiler writes.
fn opaque(node: &SyntaxNode) -> bool {
    matches!(
        node.kind(),
        SyntaxKind::FN_PTR_TYPE
            | SyntaxKind::DYN_TRAIT_TYPE
            | SyntaxKind::IMPL_TRAIT_TYPE
            | SyntaxKind::PARENTHESIZED_ARG_LIST
            | SyntaxKind::FOR_TYPE
    )
}

/// The region of a lifetime that is written, or of none.
fn region_of(lifetime: Option<ast::Lifetime>, fresh: &mut dyn FnMut() -> Region) -> Region {
    match lifetime {
        Some(l) if l.text() != "'_" => Region::Named(l.text().to_string()),
        _ => fresh(),
    }
}

/// The lifetimes that the parameters use, and the one of a `&self` or `&mut self`.
fn inputs(list: &ast::ParamList) -> (Vec<Use>, Option<Region>) {
    let mut uses = Vec::new();
    let mut self_region = None;
    let mut next = 0;
    let mut fresh = || {
        next += 1;
        Region::Elided(next)
    };
    if let Some(s) = list.self_param() {
        if s.amp_token().is_some() {
            let region = region_of(s.lifetime(), &mut fresh);
            self_region = Some(region.clone());
            uses.push(Use { region, immutable_reference: s.mut_token().is_none() });
        } else if let Some(ty) = s.ty() {
            // `self: &Self` and `self: &mut Self` give theirs as `&self` does.
            let before = uses.len();
            collect(ty.syntax(), &mut uses, &mut fresh);
            if matches!(ty, ast::Type::RefType(_)) {
                self_region = uses.get(before).map(|u| u.region.clone());
            }
        }
    }
    for param in list.params() {
        if let Some(ty) = param.ty() {
            collect(ty.syntax(), &mut uses, &mut fresh);
        }
    }
    (uses, self_region)
}

/// The lifetimes in a parameter's type: of its references, and the ones that a path names.
fn collect(ty: &SyntaxNode, out: &mut Vec<Use>, fresh: &mut dyn FnMut() -> Region) {
    // A function pointer's and a `Fn(..)`'s lifetimes are its own.
    if matches!(ty.kind(), SyntaxKind::FN_PTR_TYPE | SyntaxKind::PARENTHESIZED_ARG_LIST | SyntaxKind::FOR_TYPE) {
        return;
    }
    if let Some(r) = ast::RefType::cast(ty.clone()) {
        let region = region_of(r.lifetime(), fresh);
        out.push(Use { region, immutable_reference: r.mut_token().is_none() });
    }
    if let Some(arg) = ast::LifetimeArg::cast(ty.clone()) {
        let region = region_of(arg.lifetime(), fresh);
        out.push(Use { region, immutable_reference: false });
    }
    for child in ty.children() {
        collect(&child, out, fresh);
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use crate::Lint;

    /// How many findings, each at a `&` of the text.
    fn n(text: &str) -> usize {
        let at = places(Lint::MutFromRef, text);
        for (line, column) in &at {
            let rest: String = text.lines().nth(*line as usize - 1).unwrap_or("").chars().skip(*column as usize - 1).collect();
            assert!(rest.starts_with('&'), "{rest}");
        }
        at.len()
    }

    #[test]
    fn a_mutable_result_from_immutable_input_with_unsafe_in_the_body() {
        assert_eq!(n("fn f(x: &u8) -> &mut u8 { unsafe { g(x) } }\n"), 1);
        assert_eq!(n("fn f(x: &u8) -> &mut u8 { g(x) }\n"), 0);
        assert_eq!(n("unsafe fn f(x: &u8) -> &mut u8 { g(x) }\n"), 1);
        assert_eq!(n("fn f<'a>(x: &'a u8, y: &u8) -> &'a mut u8 { unsafe { g(x) } }\n"), 1);
        assert_eq!(n("fn f<'a>(x: &'a u8, y: &'a mut u8) -> &'a mut u8 { unsafe { g(x) } }\n"), 0);
        assert_eq!(n("fn f(x: &mut u8) -> &mut u8 { unsafe { g(x) } }\n"), 0);
        assert_eq!(n("fn f(x: u8) -> &'static mut u8 { unsafe { g(x) } }\n"), 0);
    }

    #[test]
    fn a_trait_s_method_without_a_body_needs_no_unsafe() {
        assert_eq!(n("trait T { fn f(&self) -> &mut u8; fn g(&mut self) -> &mut u8; }\n"), 1);
        assert_eq!(n("trait T { fn f(&self) -> &mut u8 { g() } }\n"), 0);
        assert_eq!(n("trait T { fn f(&self) -> &mut u8 { unsafe { g() } } }\n"), 1);
        assert_eq!(n("impl T for S { fn f(&self) -> &mut u8; }\n"), 0);
        assert_eq!(n("impl S { fn f(&self) -> &mut u8 { unsafe { g() } } }\n"), 1);
    }

    #[test]
    fn the_result_takes_the_lifetime_of_self_or_of_the_one_input() {
        assert_eq!(n("impl S { fn f(&self, x: &mut u8) -> &mut u8 { unsafe { g() } } }\n"), 1);
        assert_eq!(n("impl S { fn f(&mut self, x: &u8) -> &mut u8 { unsafe { g() } } }\n"), 0);
        assert_eq!(n("fn f(x: &u8, y: u8) -> &mut u8 { unsafe { g() } }\n"), 1);
        assert_eq!(n("fn f(x: &u8, y: Foo) -> &mut u8 { unsafe { g() } }\n"), 1);
        assert_eq!(n("fn f(x: Foo<'_>) -> &mut u8 { unsafe { g() } }\n"), 0);
        assert_eq!(n("fn f(x: &u8) -> Option<&mut u8> { unsafe { g() } }\n"), 1);
        assert_eq!(n("fn f(x: &u8) -> (&mut u8, &mut u8) { unsafe { g() } }\n"), 2);
        assert_eq!(n("fn f(x: &u8) -> impl Iterator<Item = &mut u8> { unsafe { g() } }\n"), 0);
        assert_eq!(n("fn f(x: &u8) -> Box<dyn FnMut(&mut u8)> { unsafe { g() } }\n"), 0);
        assert_eq!(n("fn f(f: fn(&u8) -> &mut u8, y: &u8) -> &mut u8 { unsafe { g() } }\n"), 1);
    }

    #[test]
    fn what_has_no_body_of_its_own_or_is_async_is_left_alone() {
        assert_eq!(n("extern \"C\" { fn f(x: &u8) -> &mut u8; }\n"), 0);
        assert_eq!(n("async fn f(x: &u8) -> &mut u8 { unsafe { g() } }\n"), 0);
        // A block in a nested item is another body's; one in a closure or in a macro's arguments is the function's.
        assert_eq!(n("fn f(x: &u8) -> &mut u8 { fn g() { unsafe {} } h() }\n"), 0);
        assert_eq!(n("fn f(x: &u8) -> &mut u8 { assert!(unsafe { g() }); h() }\n"), 1);
        assert_eq!(n("fn f(x: &u8) -> &mut u8 { m!(unsafe { g() }) }\n"), 1);
        assert_eq!(n("fn f(x: &u8) -> &mut u8 { println!(\"{}\", x); h() }\n"), 0);
        assert_eq!(n("fn f(x: &u8) -> &mut u8 { let c = || unsafe { g() }; c() }\n"), 1);
    }
}
