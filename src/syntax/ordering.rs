//! `arbitrary_source_item_ordering` of clippy's `restriction` group: whether the items of a module, the fields of a struct, the variants of an enum
//! and the items of a trait or an `impl` are in the order that `clippy.toml` says, or clippy's own.
//!
//! Ported from clippy's file of its name (rust-clippy at `rust-1.100.0`). Each is compared with the one before it alone. Where it isn't known what
//! is there, for a `cfg` or for a macro that writes items, the one after is compared with nothing.

use super::scan::wanted;
use super::{Place, Sink, bare, leading};
use crate::order_options::OrderOptions;
use crate::source::{head_start, own_attrs, predicate};
use crate::syntax::arguments::{OwnMacros, is_known_std};
use crate::syntax::constructs::is_checked;
use crate::syntax::restrictions::gives_a_cfg;
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{GreenNode, NodeOrToken, SyntaxKind, SyntaxNode, TextRange, TextSize};
use std::borrow::Cow;
use std::cell::OnceCell;
use std::cmp::Ordering;
use std::ops::Deref;

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::ArbitrarySourceItemOrdering];

const LINT: Lint = Lint::ArbitrarySourceItemOrdering;

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(kind, K::ENUM | K::IMPL | K::MODULE | K::SOURCE_FILE | K::STRUCT | K::TRAIT)
}

/// Run the lint on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    if !wants(node.kind()) || outside.is_some() || own.is_within() || !wanted(LINT) {
        return;
    }
    let order = &config.items.order;
    let category = match node.kind() {
        K::ENUM => "enum",
        K::IMPL => "impl",
        K::STRUCT => "struct",
        K::TRAIT => "trait",
        _ => "module",
    };
    if !order.is_ordered(category) {
        return;
    }
    // Whether the code is there is asked where there is something to say, once.
    let is_there = OnceCell::new();
    let sink: &mut Sink<'_> = &mut |lint, at: &SyntaxNode, start, message| {
        if *is_there.get_or_init(|| is_checked(node, config, None)) {
            sink(lint, at, start, message);
        }
    };
    let cx = At { node, config, own, order };
    match node.kind() {
        K::MODULE | K::SOURCE_FILE => cx.module(sink),
        // Another language may say how it is laid out.
        _ if leading(node).next().is_some()
            && own_attrs(node).any(|a| a.starts_with("repr(") || (a.starts_with("cfg_attr(") && a.contains("repr"))) => {}
        K::ENUM => cx.members(K::VARIANT_LIST, K::VARIANT, sink),
        K::STRUCT => cx.members(K::RECORD_FIELD_LIST, K::RECORD_FIELD, sink),
        K::TRAIT => {
            if ast::Trait::cast(node.clone()).is_some_and(|t| t.auto_token().is_none()) {
                cx.associated("trait", sink);
            }
        }
        _ => {
            let is_of_a_trait = ast::Impl::cast(node.clone()).is_some_and(|i| i.trait_().is_some());
            if !(is_of_a_trait && order.as_in_the_trait) {
                cx.associated("impl", sink);
            }
        }
    }
}

/// Is something with attributes there?
#[derive(PartialEq, Eq)]
enum Presence {
    There,
    Gone,
    Unknown,
}

/// What may be right before the next one: `None` is nothing, or something that isn't known. More than one, after some that aren't in every build.
struct Before<T>(Vec<Option<T>>);

impl<T> Before<T> {
    fn new() -> Before<T> {
        Before(vec![None])
    }

    /// The message that all of them have about the next one, if they have the same.
    fn say<M: PartialEq>(&self, about: impl Fn(&T) -> Option<M>) -> Option<M> {
        let mut all = self.0.iter().map(|one| one.as_ref().and_then(&about));
        let first = all.next().flatten()?;
        all.all(|other| other.as_ref() == Some(&first)).then_some(first)
    }

    /// The next one is `this`, where it is there.
    fn then(&mut self, this: T, presence: &Presence) {
        if *presence == Presence::There {
            self.0.clear();
        }
        self.0.push(Some(this));
    }

    /// Something may be there that isn't known.
    fn then_unknown(&mut self) {
        self.0 = vec![None];
    }
}

type Green = <GreenNode as Deref>::Target;

/// A node in a list, read off its green tree: a file has many items, and nearly none has a finding.
#[derive(Clone, Copy)]
struct Child<'g> {
    green: &'g Green,
    kind: SyntaxKind,
    start: TextSize,
}

impl<'g> Child<'g> {
    /// The nodes in `node`, which starts at `start`.
    fn all(node: &'g Green, start: TextSize) -> impl Iterator<Item = Child<'g>> {
        let mut at = start;
        counted(node.children()).filter_map(move |child| {
            let start = at;
            at += child.text_len();
            child.into_node().map(|green| Child { green, kind: SyntaxKind::from(green.kind().0), start })
        })
    }

    fn inside(self) -> impl Iterator<Item = Child<'g>> {
        Child::all(self.green, self.start)
    }

    fn first(self, kind: SyntaxKind) -> Option<Child<'g>> {
        self.inside().find(|c| c.kind == kind)
    }

    /// Its first token, for a name.
    fn word(self) -> Option<(&'g str, TextSize)> {
        let token = self.green.children().next()?.into_token()?;
        Some((bare(token.text()), self.start))
    }

    /// Its own name, and where that is.
    fn name(self) -> Option<(&'g str, TextSize)> {
        self.first(SyntaxKind::NAME)?.word()
    }

    /// The name that an `as` in it gives, `_` too.
    fn renamed(self) -> Option<(&'g str, TextSize)> {
        let rename = self.first(SyntaxKind::RENAME)?;
        let mut at = rename.start;
        rename.name().or_else(|| {
            rename.green.children().find_map(|c| {
                let start = at;
                at += c.text_len();
                c.into_token().filter(|t| t.text() == "_").map(|t| (t.text(), start))
            })
        })
    }

    /// Has an attribute of it a name that `is_it` says yes to?
    fn has_an_attribute_with(self, is_it: fn(&str) -> bool) -> bool {
        let mut attributes =
            self.green.children().filter_map(NodeOrToken::into_node).filter(|n| SyntaxKind::from(n.kind().0) == SyntaxKind::ATTR);
        attributes.any(|attribute| has_a_word(attribute, is_it))
    }

    /// The node of it in `list`.
    fn node(self, list: &SyntaxNode) -> Option<SyntaxNode> {
        list.child_or_token_at_range(TextRange::at(self.start, self.green.text_len())).and_then(NodeOrToken::into_node)
    }
}

/// Is there a word in `node` that `is_it` says yes to? `cfg` is no identifier to the parser.
fn has_a_word(node: &Green, is_it: fn(&str) -> bool) -> bool {
    node.children().any(|child| match child {
        NodeOrToken::Node(inner) => has_a_word(inner, is_it),
        NodeOrToken::Token(token) => is_it(token.text()),
    })
}

/// What an item of a module is compared by.
struct Item<'g> {
    group: usize,
    is_sorted: bool,
    is_use: bool,
    name: Cow<'g, str>,
    start: TextSize,
}

struct At<'a> {
    node: &'a SyntaxNode,
    config: &'a Config,
    own: &'a OwnMacros<'a>,
    order: &'a OrderOptions,
}

impl At<'_> {
    /// Is `child` of `list`, in what is looked at, in every build that this is in?
    fn presence(&self, child: Child<'_>, list: &SyntaxNode) -> Presence {
        // Most attributes say nothing of it, and a test's says it by its name.
        if !child.has_an_attribute_with(|word| matches!(word, "cfg" | "cfg_attr")) {
            return if child.has_an_attribute_with(|word| word == "test") { Presence::Unknown } else { Presence::There };
        }
        let Some(node) = child.node(list) else { return Presence::Unknown };
        let mut all = Presence::There;
        for attribute in own_attrs(&node) {
            // The build with the tests has a test, and the other hasn't.
            if gives_a_cfg(&attribute) || attribute == "test" {
                return Presence::Unknown;
            }
            let Some(when) = predicate(&attribute) else { continue };
            match [false, true].map(|test| self.config.surely_here(when, test)) {
                [Some(false), Some(false)] => return Presence::Gone,
                [Some(true), Some(true)] => {}
                _ => all = Presence::Unknown,
            }
        }
        all
    }

    /// The nodes of `kind` in the list of the kind `list`, by their names, in the order of the alphabet.
    fn members(&self, list: SyntaxKind, kind: SyntaxKind, sink: &mut Sink<'_>) {
        let Some(list) = self.node.children().find(|n| n.kind() == list) else { return };
        let mut before = Before::new();
        for member in Child::all(list.green(), list.text_range().start()).filter(|c| c.kind == kind) {
            let presence = self.presence(member, &list);
            if presence == Presence::Gone {
                continue;
            }
            let Some((name, start)) = member.name() else { return };
            if presence == Presence::There && before.say(|b| (*b > name).then_some(())).is_some() {
                sink(LINT, self.node, start, ALPHABET.into());
            }
            before.then(name, &presence);
        }
    }

    /// The items of a trait or an `impl`, which is the category `of`.
    fn associated(&self, of: &str, sink: &mut Sink<'_>) {
        let Some(list) = self.node.children().find(|n| n.kind() == SyntaxKind::ASSOC_ITEM_LIST) else { return };
        let mut before = Before::new();
        for item in Child::all(list.green(), list.text_range().start()) {
            let kind = match item.kind {
                SyntaxKind::CONST => "const",
                SyntaxKind::TYPE_ALIAS => "type",
                SyntaxKind::FN => "fn",
                SyntaxKind::MACRO_CALL => {
                    before.then_unknown();
                    continue;
                }
                _ => continue,
            };
            let presence = self.presence(item, &list);
            if presence == Presence::Gone {
                continue;
            }
            let Some((name, start)) = item.name() else { return };
            let this = (self.order.place_of(kind), name);
            // Whether it is the name that is wrong, or the kind.
            let wrong = before.say(|b: &(usize, &str)| match b.0.cmp(&this.0) {
                Ordering::Equal => (b.1 > this.1).then_some(true),
                Ordering::Greater => Some(false),
                Ordering::Less => None,
            });
            match wrong.filter(|_| presence == Presence::There) {
                Some(true) => sink(LINT, self.node, start, ALPHABET.into()),
                Some(false) => {
                    let message = format!("incorrect ordering of {of} items (defined order: {})", self.order.printed());
                    let start = item.node(&list).map_or(start, |n| head_start(&n));
                    sink(LINT, self.node, start, message.into());
                }
                None => {}
            }
            before.then(this, &presence);
        }
    }

    fn module(&self, sink: &mut Sink<'_>) {
        let list = if self.node.kind() == SyntaxKind::MODULE {
            self.node.children().find(|n| n.kind() == SyntaxKind::ITEM_LIST)
        } else {
            Some(self.node.clone())
        };
        let Some(list) = list else { return };
        let mut before = Before::new();
        for child in Child::all(list.green(), list.text_range().start()) {
            if child.kind == SyntaxKind::MACRO_CALL {
                // What a macro of std's writes is no item to clippy.
                let call = child.node(&list).and_then(ast::MacroCall::cast);
                if !call.is_some_and(|call| is_known_std(&call, self.own) || self.is_thread_local(&call)) {
                    before.then_unknown();
                }
                continue;
            }
            let Some(item) = self.item(child, &list) else { continue };
            // Clippy passes over the tests.
            if child.has_an_attribute_with(|word| word == "cfg")
                && child.node(&list).is_some_and(|n| own_attrs(&n).any(|a| a == "cfg(test)"))
            {
                continue;
            }
            let presence = self.presence(child, &list);
            if presence == Presence::Gone {
                continue;
            }
            let message = before.say(|b: &Item<'_>| match b.group.cmp(&item.group) {
                Ordering::Greater => Some("incorrect ordering of items (module item groupings specify another order)"),
                Ordering::Equal => (!item.is_use && item.is_sorted && b.name > item.name).then_some(ALPHABET),
                Ordering::Less => None,
            });
            if let Some(message) = message.filter(|_| presence == Presence::There) {
                let is_an_impl = child.kind == SyntaxKind::IMPL;
                let start = child.node(&list).filter(|_| is_an_impl).map_or(item.start, |n| head_start(&n));
                sink(LINT, self.node, start, message.into());
            }
            before.then(item, &presence);
        }
    }

    fn is_thread_local(&self, call: &ast::MacroCall) -> bool {
        let name = call.path().and_then(|p| p.segment()?.name_ref());
        name.is_some_and(|n| n.text() == "thread_local") && super::arguments::is_std(call, self.own)
    }

    /// What the item `child` of a module, whose items are in `list`, is compared by; `None` for one that clippy doesn't look at.
    fn item<'g>(&self, child: Child<'g>, list: &SyntaxNode) -> Option<Item<'g>> {
        use SyntaxKind as K;
        let kind = match child.kind {
            K::EXTERN_CRATE => "extern_crate",
            K::USE => "use",
            K::MODULE => "mod",
            K::MACRO_RULES | K::MACRO_DEF => "macro",
            K::STATIC => "static",
            K::CONST => "const",
            K::FN => "fn",
            K::TYPE_ALIAS => "ty_alias",
            K::ENUM => "enum",
            K::STRUCT => "struct",
            K::UNION => "union",
            K::TRAIT => "trait",
            K::IMPL => "impl",
            _ => return None,
        };
        let (group, is_sorted) = self.order.group_of(kind);
        let (name, start) = if child.kind == K::IMPL {
            // The type is the last that is written there.
            let ty = child.inside().filter(|c| ast::Type::can_cast(c.kind)).last()?;
            match ty.kind {
                K::PATH_TYPE if !is_sorted => (Cow::Borrowed(""), child.start),
                K::PATH_TYPE | K::PAREN_TYPE => (Cow::Owned(implemented(&child.node(list)?)?), child.start),
                _ => return None,
            }
        } else {
            let (name, start) = match child.kind {
                K::EXTERN_CRATE => child.renamed().or_else(|| child.first(K::NAME_REF)?.word())?,
                K::USE => import(child)?,
                _ => child.name()?,
            };
            if name.starts_with('_') {
                return None;
            }
            (Cow::Borrowed(name), start)
        };
        Some(Item { group, is_sorted, is_use: kind == "use", name, start })
    }
}

/// The name that the `use` `item` brings in. One with braces or a `*` has none to clippy.
fn import(item: Child<'_>) -> Option<(&str, TextSize)> {
    let tree = item.first(SyntaxKind::USE_TREE)?;
    if tree.first(SyntaxKind::USE_TREE_LIST).is_some() || tree.green.children().any(|c| SyntaxKind::from(c.kind().0) == SyntaxKind::STAR) {
        return None;
    }
    if tree.first(SyntaxKind::RENAME).is_some() {
        return tree.renamed();
    }
    tree.first(SyntaxKind::PATH)?.first(SyntaxKind::PATH_SEGMENT)?.first(SyntaxKind::NAME_REF)?.word()
}

const ALPHABET: &str = "incorrect ordering of items (must be alphabetically ordered)";

/// What an `impl` is sorted by: the path of its type, then that of its trait. `None` for one of a type that is no path.
fn implemented(node: &SyntaxNode) -> Option<String> {
    let item = ast::Impl::cast(node.clone())?;
    let names = |ty: ast::Type| {
        let ast::Type::PathType(p) = ty else { return None };
        let path = p.path()?;
        let mut names: Vec<String> = std::iter::successors(Some(path), ast::Path::qualifier)
            .map(|p| p.segment().and_then(|s| s.name_ref()).map_or_default(|n| bare(n.text()).to_string()))
            .collect();
        names.reverse();
        Some(names)
    };
    let mut ty = item.self_ty()?;
    while let ast::Type::ParenType(inner) = ty {
        ty = inner.ty()?;
    }
    let mut all = names(ty)?;
    all.extend(item.trait_().and_then(names).unwrap_or_default());
    all.push(String::new());
    Some(all.join("!!"))
}

/// What the lint gets wrong ([`Lint::gap`]).
pub(crate) const GAP: &str = "an item, a field or a variant under a `cfg` that isn't known to be on in every build here, and a `#[test]`, has no finding itself, and one after it has one \
     only where it has one with it and without it; what is after a macro's call that isn't std's is compared with nothing; where `trait-impl-item-order` allows the order of the trait, an `impl` of \
     one is left alone; the items that a macro writes, those in a macro's arguments, and those that an attribute macro writes or takes away";

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places, places_with};
    use crate::{Config, Lint};

    const LINT: Lint = Lint::ArbitrarySourceItemOrdering;

    fn columns(text: &str) -> Vec<u32> {
        places(LINT, text).into_iter().map(|(_, column)| column).collect()
    }

    // The answers in these tests are clippy 1.100.1's (2026-12-31), but for those that say otherwise.

    #[test]
    fn a_module_has_its_items_in_groups() {
        for (text, at) in [
            ("trait T {} use a::b;", vec![19]),
            ("trait T {} use a::b as c;", vec![24]),
            ("trait T {} use a::{b, c}; use d::*; use e as _;", vec![]),
            ("trait T {} extern crate a;", vec![25]),
            ("trait T {} macro_rules! m { () => {} } const B: u8 = 1;", vec![25]),
            ("trait T {} const _: u8 = 1; const B: u8 = 1;", vec![35]),
            ("fn f() {} pub(crate) struct S; const A: u8 = 1;", vec![29, 38]),
            ("fn f() {} impl dyn T {} impl T for (u8,) {} impl<X> T for [X] {}", vec![]),
            ("fn f() {} impl T for u8 {}", vec![11]),
            ("fn f() {} unsafe extern \"C\" {} thread_local! { static A: u8 = 1; } const B: u8 = 1;", vec![74]),
            ("fn b() {} fn a() {} struct S; struct R;", vec![28]),
            ("fn f() {} #[cfg(test)] mod tests { fn f() {} mod a {} }", vec![50]),
        ] {
            assert_eq!(columns(text), at, "{text}");
        }
        let message = "incorrect ordering of items (module item groupings specify another order)".to_string();
        assert_eq!(found(LINT, "fn f() {}\n/// Docs.\n#[a] struct S;"), [(3, 13, message)]);
    }

    #[test]
    fn names_go_by_the_alphabet() {
        for (text, at) in [
            ("struct S { b: u8, a: u8, r#c: u8, B: u8 }", vec![19, 35]),
            ("struct S { b: u8, /** Docs. */ pub a: u8 }", vec![36]),
            ("enum E { B, A(u8), C { z: u8, a: u8 } }", vec![13]),
            ("struct S(u8, u16); union U { b: u8, a: u8 }", vec![]),
            ("#[repr(C)] struct S { b: u8, a: u8 }", vec![]),
            ("fn f() { struct S { b: u8, a: u8 } const B: u8 = 1; }", vec![28]),
            ("trait T { fn b(); fn a(); type A; const B: u8; const A: u8; }", vec![22, 27, 35, 54]),
            ("impl T for S { fn b() {} fn a() {} pub const A: u8 = 1; }", vec![29, 36]),
        ] {
            assert_eq!(columns(text), at, "{text}");
        }
        let says = |text: &str| found(LINT, text).pop().map(|(.., message)| message);
        assert_eq!(
            says("trait T { fn b(); type A; }").as_deref(),
            Some("incorrect ordering of trait items (defined order: [Const, Type, Fn])")
        );
        assert_eq!(
            says("impl T { fn b(); type A; }").as_deref(),
            Some("incorrect ordering of impl items (defined order: [Const, Type, Fn])")
        );
    }

    #[test]
    fn what_may_not_be_there_is_in_no_ones_way() {
        for (text, at) in [
            // What is there is wrong with it and without it.
            ("fn f() {} #[test] fn t() {} struct S;", vec![36]),
            ("struct S { c: u8, #[cfg(target_feature = \"avx\")] b: u8, a: u8 }", vec![57]),
            // Only with it.
            ("struct S { a: u8, #[cfg(target_feature = \"avx\")] c: u8, b: u8 }", vec![]),
            ("const A: u8 = 1; #[test] fn t() {} struct S;", vec![]),
            // Only without it, and with nothing before it.
            ("struct S { c: u8, #[cfg(target_feature = \"avx\")] a: u8, b: u8 }", vec![]),
            ("#[cfg(target_feature = \"avx\")] fn f() {} struct S;", vec![]),
            ("struct S { c: u8, #[cfg(any())] a: u8, b: u8 }", vec![40]),
            ("struct S { c: u8, #[cfg(feature = \"x\")] a: u8, b: u8 }", vec![48]),
            // A macro may write anything.
            ("fn f() {} m!(); struct S;", vec![]),
            ("impl S { fn b() {} m!(); fn a() {} }", vec![]),
        ] {
            assert_eq!(columns(text), at, "{text}");
        }
    }

    #[test]
    fn the_options_say_the_order() {
        let of = |options: &str, text: &str| {
            let mut config = Config::default();
            config.apply_clippy_toml(options).expect("a valid file");
            places_with(LINT, text, config).into_iter().map(|(_, column)| column).collect::<Vec<_>>()
        };
        assert_eq!(of("source-item-ordering = [\"enum\"]", "struct S { b: u8, a: u8 } enum E { B, A }"), [39]);
        let text = "impl S { fn a() {} type A = u8; } impl T for S { fn a() {} type A = u8; }";
        assert_eq!(of("trait-assoc-item-kinds-order = [\"fn\", \"type\", \"const\"]", text), [0; 0]);
        assert_eq!(of("trait-impl-item-order = \"trait_item_ordering\"", text), [20]);
        let all = "module-items-ordered-within-groupings = \"all\"";
        assert_eq!(of(all, "use b; use a; fn b() {} fn a() {} impl B {} "), [28, 35]);
        assert_eq!(of(all, "impl T for S {} impl R for S {} impl S {} impl Z for R {}"), [17, 33, 43]);
    }
}
