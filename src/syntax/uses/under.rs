//! Which attributes around a place in a file may leave it out of a build: a `cfg`, a `cfg_attr` that gives one, `#[test]`.
//!
//! `unused_async` asks: a use of a function as a value counts in the builds that have it.

use crate::source::{cfg_attr, is_test, own_attrs, predicate};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{NodeOrToken, SyntaxNode, SyntaxToken, TextRange, WalkEvent};

/// `attribute`, as [`crate::modtree::attr_text`] gives it, if it may leave out what it is on: `cfg(test)` for a `#[test]`, which has
/// code in a test build alone (`#[tokio::test]` writes one).
fn condition(attribute: String) -> Option<String> {
    if is_test(&attribute) {
        return Some("cfg(test)".into());
    }
    may_give_a_cfg(&attribute).then_some(attribute)
}

fn may_give_a_cfg(attribute: &str) -> bool {
    predicate(attribute).is_some() || cfg_attr(attribute).is_some_and(|(_, given)| given.into_iter().any(may_give_a_cfg))
}

/// May an attribute of `item` leave it out of a build? One inside the braces of a module, `mod m { #![cfg(a)] }`, is the module's too.
pub(super) fn may_be_left_out(item: &SyntaxNode) -> bool {
    let inside = ast::Module::cast(item.clone()).and_then(|m| m.item_list());
    own_attrs(item).chain(inside.into_iter().flat_map(|list| own_attrs(list.syntax()))).any(|a| condition(a).is_some())
}

/// The attributes of a file that may leave code out, each with the text it is on.
pub(super) struct Attributes(Vec<(TextRange, String)>);

impl Attributes {
    /// Those of the file with this text; `None` where it has none, or can't be parsed.
    pub(super) fn of(text: &str) -> Option<Attributes> {
        if !text.contains("cfg") && !text.contains("test") {
            return None;
        }
        let file = crate::nesting::tree(text)?;
        let on = |node: SyntaxNode| own_attrs(&node).filter_map(condition).map(move |a| (node.text_range(), a)).collect::<Vec<_>>();
        Some(Attributes(crate::work::counted(file.syntax().descendants()).flat_map(on).collect()))
    }

    /// Those around the byte `at`, the outermost first.
    pub(super) fn around(&self, at: usize) -> Vec<String> {
        let has = |range: &TextRange| usize::from(range.start()) <= at && at < usize::from(range.end());
        self.0.iter().filter(|(range, _)| has(range)).map(|(_, a)| a.clone()).collect()
    }
}

/// Call `found` on each token of `root` that no such attribute is around.
pub(super) fn always_there(root: &SyntaxNode, found: &mut dyn FnMut(&SyntaxToken)) {
    let mut walk = root.preorder_with_tokens();
    while let Some(event) = walk.next() {
        crate::work::step(1);
        match event {
            WalkEvent::Enter(NodeOrToken::Node(node)) if may_be_left_out(&node) => walk.skip_subtree(),
            WalkEvent::Enter(NodeOrToken::Token(token)) => found(&token),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Attributes;

    fn around(text: &str) -> Vec<String> {
        Attributes::of(text).map_or_default(|a| a.around(text.rfind('f').expect("an f")))
    }

    #[test]
    fn what_may_leave_a_place_out_is_around_it() {
        for (text, want) in [
            ("#[cfg(windows)]\nfn g() { h(f); }", &["cfg(windows)"][..]),
            ("#[cfg(windows)]\nmod m { #[cfg(test)] fn g() { h(f); } }", &["cfg(windows)", "cfg(test)"]),
            ("#![cfg(any())]\nfn g() { h(f); }", &["cfg(any())"]),
            ("mod m {\n#![cfg(any())]\nfn g() { h(f); } }", &["cfg(any())"]),
            ("fn g() { #[cfg(windows)] h(f); }", &["cfg(windows)"]),
            ("#[cfg_attr(unix, cfg(windows))]\nuse a::f;", &["cfg_attr(unix,cfg(windows))"]),
            ("#[test]\nfn t() { h(f); }", &["cfg(test)"]),
            ("#[tokio::test(start_paused = true)]\nasync fn t() { h(f); }", &["cfg(test)"]),
            // Nothing that is around it says that it may be left out.
            ("#[cfg(windows)]\nfn g() {}\nuse a::f;", &[]),
            ("#[cfg_attr(test, inline)]\nfn g() { h(f); }", &[]),
            ("#[contest]\nfn g() { h(f); }", &[]),
            ("m! { #[cfg(windows)] fn g() { h(f); } }", &[]),
            ("fn g() { if cfg!(windows) { h(f); } }", &[]),
        ] {
            assert_eq!(around(text), want, "{text}");
        }
    }
}
