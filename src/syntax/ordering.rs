//! `arbitrary_source_item_ordering` of clippy's `restriction` group: whether the items of a module, the fields of a struct, the variants of an enum
//! and the items of a trait or an `impl` are in the order that `clippy.toml` says, or clippy's own.
//!
//! Ported from clippy's file of its name (rust-clippy at `rust-1.100.0`). Each is compared with the one before it alone, in the build
//! without `cfg(test)` and in the one with it. Where it isn't known what is there, for another `cfg` or for a macro, the one after is compared with nothing.

use super::scan::wanted;
use super::{BuildSink, OneBuild, Place, Sink, bare, leading};
use crate::expansion::Expanded;
use crate::order_options::OrderOptions;
use crate::source::{head_start, is_test_attr, keeps, may_give, own_attrs, predicate};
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
use std::collections::{HashMap, HashSet};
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
pub(super) fn check(
    node: &SyntaxNode,
    config: &Config,
    own: &OwnMacros<'_>,
    outside: Option<&Place<'_>>,
    one_build: &OneBuild,
    sink: &mut Sink<'_>,
) {
    if !wants(node.kind()) || outside.is_some() || own.is_within() || !wanted(LINT) {
        return;
    }
    At { node, config, own, order: &config.items.order, written: None }.check(one_build, sink);
}

/// Run the lint again on what has a macro's call among its items: what is after one is compared with what `written` says that it writes. It says what
/// [`check`] does there too.
pub(crate) fn after_calls(written: &[Expanded], config: &Config, own: &OwnMacros<'_>, sink: &mut BuildSink<'_>) {
    if !config.on.has(LINT) {
        return;
    }
    let of_a_list = |made: &&Expanded| made.of == made.call && made.call.parent().is_some_and(|list| is_a_list(list.kind()));
    let mut lists: Vec<SyntaxNode> = written.iter().filter(of_a_list).filter_map(|made| made.call.parent()).collect();
    lists.dedup();
    if lists.is_empty() {
        return;
    }
    let by_call: HashMap<&SyntaxNode, &Expanded> = written.iter().map(|made| (&made.of, made)).collect();
    let mut seen = HashSet::new();
    for list in lists.into_iter().filter(|list| seen.insert(list.clone())) {
        let node = if list.kind() == SyntaxKind::SOURCE_FILE { Some(list) } else { list.parent() };
        let Some(node) = node.filter(|n| wants(n.kind())) else { continue };
        let one_build = OneBuild::default();
        let sink: &mut Sink<'_> = &mut |lint, at: &SyntaxNode, start, message| sink(lint, at, start, message, one_build.0.get());
        At { node: &node, config, own, order: &config.items.order, written: Some(&by_call) }.check(&one_build, sink);
    }
}

/// Is a node of `kind` one that has the items of a module, a trait or an `impl`?
fn is_a_list(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::ASSOC_ITEM_LIST | SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE)
}

/// Is something with attributes there, in one of the builds?
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Presence {
    There,
    Gone,
    Unknown,
}

/// [`Presence`] in the build without `cfg(test)` and in the one with it: clippy looks at each by itself.
type InBuilds = [Presence; 2];

/// What is there wherever the code around it is.
const THERE: InBuilds = [Presence::There; 2];

/// What `#[test]` is on.
const A_TEST: InBuilds = [Presence::Gone, Presence::There];

/// Is what is `inner` by itself there where what it is in is `outer`?
fn within(outer: InBuilds, inner: InBuilds) -> InBuilds {
    [0, 1].map(|build| match (outer[build], inner[build]) {
        (Presence::Gone, _) | (_, Presence::Gone) => Presence::Gone,
        (Presence::There, Presence::There) => Presence::There,
        _ => Presence::Unknown,
    })
}

/// What may be right before the next one in a build: `None` is nothing, or something that isn't known. More than one, after some that may be there.
#[derive(Clone)]
struct Before<T>(Vec<Option<T>>);

impl<T> Before<T> {
    /// The message that all of them have about the next one, if they have the same.
    fn say<M: PartialEq>(&self, about: impl Fn(&T) -> Option<M>) -> Option<M> {
        let mut all = self.0.iter().map(|one| one.as_ref().and_then(&about));
        let first = all.next().flatten()?;
        all.all(|other| other.as_ref() == Some(&first)).then_some(first)
    }

    /// The next one is `this`, or something that isn't known, where it is there.
    fn then(&mut self, this: Option<T>, presence: Presence) {
        match presence {
            Presence::Gone => return,
            Presence::There => self.0.clear(),
            Presence::Unknown => {}
        }
        // What isn't known stands for anything.
        if this.is_none() {
            self.0.clear();
        }
        self.0.push(this);
    }
}

/// [`Before`] in both builds: the second is there where it isn't the same as the first.
struct Both<T>(Before<T>, Option<Before<T>>);

impl<T: Clone> Both<T> {
    fn new() -> Both<T> {
        Both(Before(vec![None]), None)
    }

    /// What each build says about the next one, which `is` says whether it has.
    fn say<M: PartialEq + Clone>(&self, is: InBuilds, about: impl Fn(&T) -> Option<M>) -> [Option<M>; 2] {
        let [without, with] = is.map(|p| p == Presence::There);
        let first = if without || (with && self.1.is_none()) { self.0.say(&about) } else { None };
        let second = if with { self.1.as_ref().map_or_else(|| first.clone(), |test| test.say(&about)) } else { None };
        [first.filter(|_| without), second]
    }

    fn then(&mut self, this: Option<T>, is: InBuilds) {
        if is == THERE {
            self.1 = None;
        } else if is[0] != is[1] && self.1.is_none() {
            self.1 = Some(self.0.clone());
        }
        if let Some(test) = &mut self.1 {
            test.then(this.clone(), is[1]);
        }
        self.0.then(this, is[0]);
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

    /// Are its attributes with the word `test` all `#[test]`, and not `#[tokio::test]` or the like?
    fn is_a_plain_test(self) -> bool {
        let nodes = self.green.children().filter_map(NodeOrToken::into_node);
        let mut of_tests = nodes.filter(|n| SyntaxKind::from(n.kind().0) == SyntaxKind::ATTR && has_a_word(n, |word| word == "test"));
        of_tests.all(|attribute| usize::from(attribute.text_len()) == "#[test]".len())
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

/// What takes a message for the build without `cfg(test)` and for the one with it, and its place.
type Says<'a> = dyn FnMut(TextSize, [Option<Cow<'static, str>>; 2]) + 'a;

/// What an item of a module, a trait or an `impl` is compared by.
#[derive(Clone)]
struct Item<'g> {
    group: usize,
    is_sorted: bool,
    is_use: bool,
    name: Cow<'g, str>,
    start: TextSize,
}

impl Item<'_> {
    fn owned(self) -> Item<'static> {
        Item { name: Cow::Owned(self.name.into_owned()), ..self }
    }
}

struct At<'a> {
    node: &'a SyntaxNode,
    config: &'a Config,
    own: &'a OwnMacros<'a>,
    order: &'a OrderOptions,
    /// What each call writes, by the call: `None` where that isn't asked.
    written: Option<&'a HashMap<&'a SyntaxNode, &'a Expanded>>,
}

impl At<'_> {
    fn check(&self, one_build: &OneBuild, sink: &mut Sink<'_>) {
        use SyntaxKind as K;
        let Self { node, config, order, .. } = *self;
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
        let say: &mut Says<'_> = &mut |start, message| {
            if *is_there.get_or_init(|| is_checked(node, config, None)) {
                let said = |message| (LINT, node.clone(), start, message);
                one_build.report(message.map(|m| m.map(said)), sink);
            }
        };
        match node.kind() {
            K::MODULE | K::SOURCE_FILE => self.module(say),
            // Another language may say how it is laid out.
            _ if leading(node).next().is_some()
                && own_attrs(node).any(|a| a.starts_with("repr(") || (a.starts_with("cfg_attr(") && a.contains("repr"))) => {}
            K::ENUM => self.members(K::VARIANT_LIST, K::VARIANT, say),
            K::STRUCT => self.members(K::RECORD_FIELD_LIST, K::RECORD_FIELD, say),
            K::TRAIT => {
                if ast::Trait::cast(node.clone()).is_some_and(|t| t.auto_token().is_none()) {
                    self.associated("trait", say);
                }
            }
            _ => {
                let is_of_a_trait = ast::Impl::cast(node.clone()).is_some_and(|i| i.trait_().is_some());
                if !(is_of_a_trait && order.as_in_the_trait) {
                    self.associated("impl", say);
                }
            }
        }
    }

    /// Which builds have `child` of `list`, of those that this is in? Clippy passes over an item of a module that has a `cfg(test)`, by a
    /// `cfg_attr` too: that is as if it weren't there.
    fn presence(&self, child: Child<'_>, list: &SyntaxNode) -> InBuilds {
        // Most attributes say nothing of it, and a test's says it by its name: no node is made for these.
        if !child.has_an_attribute_with(|word| matches!(word, "cfg" | "cfg_attr")) {
            return if !child.has_an_attribute_with(|word| word == "test") {
                THERE
            } else if child.is_a_plain_test() {
                A_TEST
            } else {
                [Presence::Unknown; 2]
            };
        }
        let Some(node) = child.node(list) else { return [Presence::Unknown; 2] };
        let is_passed_over =
            child.kind != SyntaxKind::MACRO_CALL && matches!(self.node.kind(), SyntaxKind::MODULE | SyntaxKind::SOURCE_FILE);
        let here = |when: &str| self.config.surely_here(when, true);
        let mut all = THERE;
        for attribute in own_attrs(&node) {
            if is_passed_over && may_give(&attribute, "cfg(test)", &|when| here(when) == Some(false)) {
                // It is only known to be passed over where each predicate is known to hold.
                let is_given = may_give(&attribute, "cfg(test)", &|when| here(when) != Some(true));
                all = within(all, [Presence::There, if is_given { Presence::Gone } else { Presence::Unknown }]);
            }
            let is = if attribute == "test" {
                A_TEST
            } else if predicate(&attribute).is_some() || gives_a_cfg(&attribute) {
                [false, true].map(|test| match keeps(&attribute, &|when| self.config.surely_here(when, test)) {
                    Some(true) => Presence::There,
                    Some(false) => Presence::Gone,
                    None => Presence::Unknown,
                })
            } else if is_test_attr(&attribute) {
                [Presence::Unknown; 2]
            } else {
                continue;
            };
            all = within(all, is);
        }
        all
    }

    /// What the macro's call `call`, which `is` says whether a build has, puts among the items, in their order: `None` for what isn't known.
    fn written_by(&self, call: &SyntaxNode, is: InBuilds, out: &mut Vec<(Option<Item<'static>>, InBuilds)>) {
        let known = self.written.and_then(|written| written.get(call)).filter(|made| !made.has_a_library_s());
        let Some((made, list)) = known.and_then(|made| Some((made, made.list()?))) else {
            out.push((None, is));
            return;
        };
        for child in Child::all(list.green(), list.text_range().start()) {
            let Some(node) = child.node(&list).filter(|node| made.writes(node)) else { continue };
            if child.kind == SyntaxKind::MACRO_CALL {
                self.written_by(&node, within(is, self.presence(child, &list)), out);
            } else if let Some(item) = self.read(child, &list) {
                out.push((Some(item.owned()), within(is, self.presence(child, &list))));
            }
        }
    }

    /// The nodes of `kind` in the list of the kind `list`, by their names, in the order of the alphabet.
    fn members(&self, list: SyntaxKind, kind: SyntaxKind, say: &mut Says<'_>) {
        let Some(list) = self.node.children().find(|n| n.kind() == list) else { return };
        let mut before = Both::new();
        for member in Child::all(list.green(), list.text_range().start()).filter(|c| c.kind == kind) {
            let is = self.presence(member, &list);
            let Some((name, start)) = member.name() else { return };
            let wrong = before.say(is, |b| (*b > name).then_some(()));
            if wrong != [None; 2] {
                say(start, wrong.map(|w| w.map(|()| ALPHABET.into())));
            }
            before.then(Some(name), is);
        }
    }

    /// The items of a trait or an `impl`, which is the category `of`.
    fn associated(&self, of: &str, say: &mut Says<'_>) {
        let Some(list) = self.node.children().find(|n| n.kind() == SyntaxKind::ASSOC_ITEM_LIST) else { return };
        let mut before = Both::new();
        for child in Child::all(list.green(), list.text_range().start()) {
            if child.kind == SyntaxKind::MACRO_CALL {
                self.pass_call(child, &list, &mut before);
                continue;
            }
            let Some(this) = self.associated_item(child) else { continue };
            let is = self.presence(child, &list);
            // Whether it is the name that is wrong, or the kind.
            let wrong = before.say(is, |b: &Item<'_>| match b.group.cmp(&this.group) {
                Ordering::Equal => (b.name > this.name).then_some(true),
                Ordering::Greater => Some(false),
                Ordering::Less => None,
            });
            for is_name in [true, false] {
                let of_this = wrong.map(|w| w == Some(is_name));
                if of_this == [false; 2] {
                    continue;
                }
                let (start, message): (_, Cow<'static, str>) = if is_name {
                    (this.start, ALPHABET.into())
                } else {
                    let message = format!("incorrect ordering of {of} items (defined order: {})", self.order.printed());
                    (child.node(&list).map_or(this.start, |n| head_start(&n)), message.into())
                };
                say(start, of_this.map(|is| is.then(|| message.clone())));
            }
            before.then(Some(this), is);
        }
    }

    /// Something of a trait or an `impl`, by its kind and its name.
    fn associated_item<'g>(&self, child: Child<'g>) -> Option<Item<'g>> {
        let kind = match child.kind {
            SyntaxKind::CONST => "const",
            SyntaxKind::TYPE_ALIAS => "type",
            SyntaxKind::FN => "fn",
            _ => return None,
        };
        let (name, start) = child.name()?;
        Some(Item { group: self.order.place_of(kind), is_sorted: true, is_use: false, name: Cow::Borrowed(name), start })
    }

    /// What `child` of `list` is compared by, where that is one of the node's items; `None` for one that clippy doesn't look at.
    fn read<'g>(&self, child: Child<'g>, list: &SyntaxNode) -> Option<Item<'g>> {
        match self.node.kind() {
            SyntaxKind::MODULE | SyntaxKind::SOURCE_FILE => self.item(child, list),
            _ => self.associated_item(child),
        }
    }

    /// Go past the macro's call `child` of `list`: what it writes is before the next one.
    fn pass_call(&self, child: Child<'_>, list: &SyntaxNode, before: &mut Both<Item<'_>>) {
        let mut out = Vec::new();
        match child.node(list) {
            Some(call) => self.written_by(&call, self.presence(child, list), &mut out),
            None => out.push((None, THERE)),
        }
        for (item, is) in out {
            before.then(item, is);
        }
    }

    fn module(&self, say: &mut Says<'_>) {
        let list = if self.node.kind() == SyntaxKind::MODULE {
            self.node.children().find(|n| n.kind() == SyntaxKind::ITEM_LIST)
        } else {
            Some(self.node.clone())
        };
        let Some(list) = list else { return };
        let mut before = Both::new();
        for child in Child::all(list.green(), list.text_range().start()) {
            if child.kind == SyntaxKind::MACRO_CALL {
                // What a macro of std's writes is no item to clippy.
                let call = child.node(&list).and_then(ast::MacroCall::cast);
                if !call.is_some_and(|call| is_known_std(&call, self.own) || self.is_thread_local(&call)) {
                    self.pass_call(child, &list, &mut before);
                }
                continue;
            }
            let Some(item) = self.item(child, &list) else { continue };
            let is = self.presence(child, &list);
            let wrong = before.say(is, |b: &Item<'_>| match b.group.cmp(&item.group) {
                Ordering::Greater => Some("incorrect ordering of items (module item groupings specify another order)"),
                Ordering::Equal => (!item.is_use && item.is_sorted && b.name > item.name).then_some(ALPHABET),
                Ordering::Less => None,
            });
            if wrong != [None; 2] {
                let is_an_impl = child.kind == SyntaxKind::IMPL;
                let start = child.node(&list).filter(|_| is_an_impl).map_or(item.start, |n| head_start(&n));
                say(start, wrong.map(|w| w.map(Cow::Borrowed)));
            }
            before.then(Some(item), is);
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
pub(crate) const GAP: &str = "an item, a field or a variant under a `cfg` that isn't known to be on or off here has no finding itself, and one after it has one only where it has one with it and \
     without it; what is after a macro's call that isn't std's, of a library's macro or of one that isn't known, is compared with nothing; where `trait-impl-item-order` \
     allows the order of the trait, an `impl` of one is left alone; the items that a macro writes have no finding themselves, nor have those in a macro's arguments, and those that an attribute macro \
     writes or takes away; a `#[test]` in a target that has `harness = false`, where rustc takes the test away, is compared with what is before it and after it";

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
            // Only without it, and with nothing before it.
            ("struct S { c: u8, #[cfg(target_feature = \"avx\")] a: u8, b: u8 }", vec![]),
            ("#[cfg(target_feature = \"avx\")] fn f() {} struct S;", vec![]),
            ("const A: u8 = 1; #[tokio::test] fn t() {} struct S;", vec![]),
            ("struct S { c: u8, #[cfg(any())] a: u8, b: u8 }", vec![40]),
            ("struct S { c: u8, #[cfg(feature = \"x\")] a: u8, b: u8 }", vec![48]),
            // One that nagz doesn't have may write anything.
            ("fn f() {} m!(); struct S;", vec![]),
            ("impl S { fn b() {} m!(); fn a() {} }", vec![]),
        ] {
            assert_eq!(columns(text), at, "{text}");
        }
    }

    /// #371: clippy has a finding on `S` in an integration test, and none in one with `harness = false` (2027-01-02). nagz has it in both.
    /// #451: nor has it one on the test itself, which needs functions that are sorted (2027-01-02).
    #[test]
    fn a_test_without_the_harness_is_a_gap() {
        assert_eq!(columns("const A: u8 = 1; #[test] fn t() {} struct S;"), [43]);
        let mut config = Config::default();
        config.apply_clippy_toml("module-items-ordered-within-groupings = \"all\"").expect("a valid file");
        assert_eq!(places_with(LINT, "fn main() {}\n#[test]\nfn a() {}\n", config), [(3, 4)]);
        let gap = "a `#[test]` in a target that has `harness = false`, where rustc takes the test away, is compared with what is before it and after it";
        assert!(LINT.gap().contains(gap), "{}", LINT.gap());
    }

    #[test]
    fn each_build_has_its_own_order() {
        for (text, at) in [
            ("#[cfg(not(test))] fn f() {} struct S;", vec![36]),
            ("#[cfg(any(test, windows))] fn f() {} struct S;", vec![45]),
            ("fn f() {} #[cfg(any(test, windows))] struct S;", vec![45]),
            ("const A: u8 = 1; #[test] fn t() {} struct S;", vec![43]),
            ("const A: u8 = 1; #[test] #[should_panic] fn t() {} struct S;", vec![59]),
            // The first is there without the second, and the third is after either.
            ("fn f() {} #[cfg(not(test))] struct S; const A: u8 = 1;", vec![36, 45]),
            ("struct S { #[cfg(test)] c: u8, b: u8, #[cfg(not(test))] a: u8 }", vec![32, 57]),
            ("enum E { #[cfg(not(test))] C, B, #[cfg(test)] A }", vec![31, 47]),
            ("impl S { #[cfg(test)] fn c() {} fn b() {} #[cfg(not(test))] fn a() {} const Z: u8 = 1; }", vec![36, 64, 71]),
            // By a `cfg_attr`.
            ("#[cfg_attr(unix, cfg(windows))] fn f() {} struct S;", vec![]),
            ("#[cfg_attr(unix, cfg(not(windows)))] fn f() {} struct S;", vec![55]),
            ("#[cfg_attr(test, cfg(any()))] fn f() {} struct S;", vec![48]),
            ("#[cfg_attr(target_feature = \"avx\", cfg(any()))] fn f() {} struct S;", vec![]),
            // Clippy passes over the tests of a module, in the build where they are marked.
            ("fn f() {} #[cfg_attr(all(), cfg(test))] struct S; fn e() {}", vec![]),
            ("fn f() {} #[cfg_attr(test, cfg(test))] struct S;", vec![47]),
            // It isn't known whether this one is marked.
            ("fn f() {} #[cfg_attr(target_feature = \"avx\", cfg(test))] struct S; struct T;", vec![]),
            ("fn f() {} #[cfg_attr(all(), cfg_attr(target_feature = \"avx\", cfg(test)))] struct S; struct T;", vec![]),
            ("struct S { b: u8, #[cfg_attr(all(), cfg(test))] a: u8 }", vec![49]),
            // No build has both.
            ("#[cfg(test)] mod m { #[cfg(not(test))] fn f() {} struct S; }", vec![]),
            ("#[cfg(not(test))] fn f() {} #[cfg(any(test, windows))] struct S;", vec![]),
        ] {
            assert_eq!(columns(text), at, "{text}");
        }
    }

    #[test]
    fn what_a_macro_writes_is_before_what_comes_after_its_call() {
        const MACROS: &str = "macro_rules! f { ($n:ident) => { fn $n() {} }; } macro_rules! s { () => { struct G; }; } \
                              macro_rules! fs { () => { fn g() {} s!(); }; } macro_rules! i { ($i:item) => { $i }; } \
                              macro_rules! t { () => { #[cfg(not(test))] fn g() {} }; } macro_rules! d { () => { fn b(); }; } \
                              macro_rules! n { () => {}; } macro_rules! nn { () => { n!(); n!(); }; }";
        for (text, at) in [
            ("mod m { f!(g); struct S; }", vec![23]),
            ("mod m { fn f() {} s!(); struct T; }", vec![]),
            ("mod m { fn f() {} s!(); const A: u8 = 1; }", vec![31]),
            ("mod m { fs!(); struct T; }", vec![]),
            ("mod m { fs!(); const A: u8 = 1; }", vec![22]),
            ("mod m { i! { fn f() {} } struct S; }", vec![33]),
            ("mod m { f!(_f); struct S; }", vec![]),
            ("mod m { t!(); struct S; }", vec![22]),
            ("mod m { #[cfg(windows)] f!(g); struct S; }", vec![]),
            ("mod m { fn f() {} #[cfg(windows)] s!(); const A: u8 = 1; }", vec![47]),
            ("struct S; impl S { f!(b); fn a() {} }", vec![30]),
            ("trait T { d!(); fn a(); }", vec![20]),
            // One that writes nothing.
            ("mod m { fn f() {} n!(); struct S; }", vec![32]),
            ("mod m { fn f() {} nn!(); struct S; }", vec![33]),
            ("struct S; impl S { fn b() {} n!(); fn a() {} }", vec![39]),
            // One that isn't known.
            ("mod m { f!(g); other!(); struct S; }", vec![]),
        ] {
            // In a function, so that they aren't after the macros in a module.
            let found = found(LINT, &format!("{MACROS} fn around() {{\n{text}\n}}"));
            let columns: Vec<u32> = found.into_iter().map(|(line, column, _)| if line == 2 { column } else { 0 }).collect();
            assert_eq!(columns, at, "{text}");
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
