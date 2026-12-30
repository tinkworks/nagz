//! `unexpected_cfgs`, one of rustc's own lints: a name in a `cfg`, or the value of one, that nothing declares.
//!
//! What a package declares is [`crate::check_cfg`]'s. rustc looks at each `cfg` that it evaluates (`cfg_matches` in 1.100.1's
//! `compiler/rustc_attr_parsing/src/attributes/cfg.rs`): in an attribute, in `cfg!` and in `cfg_select!`. It takes the attributes of an item in
//! turn and stops at the first `cfg` that is off, and never looks into what that leaves out. The level is that of what is around the item: an
//! `allow` on the item itself doesn't count, as rustc has no node for it yet.

use super::arguments::{self, OwnMacros};
use super::attributes::meta::{self, Args, Inner, Meta};
use super::bare;
use crate::check_cfg::{CheckCfg, Unexpected};
use crate::modtree::attr_text;
use crate::source::{keeps, own_attr_nodes, own_attrs};
use crate::{Config, Lint, cfg};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{GreenNode, NodeOrToken, SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};
use std::borrow::Cow;
use std::ops::Deref;

type Green = <GreenNode as Deref>::Target;

pub(crate) const GAP: &str = "a `cfg` that a macro writes or is given, but for the arguments of std's, isn't seen, and neither is one in a file of a package without a \
     manifest; where a build script has dependencies, other files or puts together what it prints, any name may be declared, and only features \
     are looked at; in the script itself what it declares counts as declared; `version(..)`, `target(..)` and `accessible(..)` are left alone";

/// What takes a finding: the node whose place sets its level, where, what it says, and the `cfg`s that it is under beside those on that node
/// and around it.
type Report<'a> = dyn FnMut(&SyntaxNode, TextSize, Cow<'static, str>, Vec<String>) + 'a;

/// What takes a finding in an attribute: where, what it says, and the `cfg`s before it.
type InAttribute<'a> = dyn FnMut(TextSize, Cow<'static, str>, &[String]) + 'a;

/// Run the lint on `node`, an attribute or a macro's call.
pub(super) fn check(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, report: &mut Report<'_>) {
    let Some(expected) = config.check_cfg.as_deref().filter(|_| config.on.has(Lint::UnexpectedCfgs)) else { return };
    if !may_be_one(node.green()) {
        return;
    }
    // Asked of a finding alone: few files have any.
    let report: &mut Report<'_> = &mut |around, at, message, under| {
        // Of a file's own attributes those before this one are `under`.
        let above = around.ancestors().filter(|n| node.parent().as_ref() != Some(n)).flat_map(|n| own_attrs(&n));
        if !above.chain(under.iter().cloned()).any(|attr| is_off(&attr, expected, config)) {
            report(around, at, message, under);
        }
    };
    match node.kind() {
        SyntaxKind::ATTR => on_attribute(node, expected, report),
        SyntaxKind::MACRO_CALL => on_call(node, expected, own, report),
        _ => {}
    }
}

/// Does the attribute `attr` leave out what it is on because nothing declares a name in it? Where a build script may set any name, nothing else
/// says that such a one is off. One that is set and not declared is on.
fn is_off(attr: &str, expected: &CheckCfg, config: &Config) -> bool {
    let known =
        |predicate: &str| cfg::with_names(predicate, &|name, value| expected.is_off(name, value, &config.features).then_some(false));
    attr.contains("cfg") && keeps(attr, &known) == Some(false)
}

/// Is the attribute or the macro's call `green` one with a predicate, by its name? Read off the green tree: nearly every one is another, and
/// then no node is made.
fn may_be_one(green: &Green) -> bool {
    let is_attribute = SyntaxKind::from(green.kind().0) == SyntaxKind::ATTR;
    // `cfg` begins what is in an attribute, and ends the path of a call.
    let named = if is_attribute {
        green.children().find_map(NodeOrToken::into_node)
    } else {
        green.children().filter_map(NodeOrToken::into_node).find(|n| SyntaxKind::from(n.kind().0) == SyntaxKind::PATH)
    };
    let mut at = named;
    while let Some(node) = at {
        let child = if is_attribute { node.children().next() } else { node.children().last() };
        match child {
            Some(NodeOrToken::Node(inner)) => at = Some(inner),
            Some(NodeOrToken::Token(token)) => return may_matter(bare(token.text())),
            None => return false,
        }
    }
    false
}

/// Can the token have the lint find something in the arguments of a macro of std's?
pub(super) fn may_matter(text: &str) -> bool {
    matches!(text, "cfg" | "cfg_attr" | "cfg_select")
}

fn on_attribute(node: &SyntaxNode, expected: &CheckCfg, report: &mut Report<'_>) {
    let Some(meta) = ast::Attr::cast(node.clone()).and_then(|attr| meta::Attr::of(&attr).meta) else { return };
    let Some(place) = node.parent() else { return };
    // A `#![..]` in the body of an item is the item's, after those before it.
    let item = match place.kind() {
        SyntaxKind::ASSOC_ITEM_LIST | SyntaxKind::EXTERN_ITEM_LIST | SyntaxKind::ITEM_LIST => place.parent(),
        SyntaxKind::STMT_LIST => place.parent().and_then(|block| block.parent()).filter(|f| f.kind() == SyntaxKind::FN),
        _ => None,
    };
    let above = item.iter().chain([&place]).flat_map(own_attr_nodes);
    let above = above.take_while(|attr| attr.syntax() != node).map(|attr| attr_text(&attr));
    let mut under: Vec<String> = above.filter(|text| text.starts_with("cfg(") || text.contains(",cfg(")).collect();
    // The file has no node around it.
    let around = item.as_ref().unwrap_or(&place).parent().unwrap_or(place);
    evaluate(&meta, expected, &mut under, &mut |at, message, under| report(&around, at, message, under.to_vec()));
}

/// Look at the attribute `meta` where the `cfg`s `under` hold, and add its own to them.
fn evaluate(meta: &Meta, expected: &CheckCfg, under: &mut Vec<String>, report: &mut InAttribute<'_>) {
    let Some(list) = meta.list() else { return };
    let Some(predicate) = list.first().and_then(Inner::meta) else { return };
    let on = format!("cfg({})", text(predicate));
    if meta.has_name("cfg") {
        names(predicate, expected, &mut |at, message| report(at, message, under));
        under.push(on);
    } else if meta.has_name("cfg_attr") {
        names(predicate, expected, &mut |at, message| report(at, message, under));
        let mut inside = under.clone();
        inside.push(on.clone());
        for given in list.iter().skip(1).filter_map(Inner::meta) {
            evaluate(given, expected, &mut inside, report);
        }
        // What is after it is under what it gives, in the builds in which it does.
        let given = inside.iter().skip(under.len() + 1).cloned().collect::<Vec<_>>();
        under.extend(given.into_iter().map(|given| format!("cfg_attr({},{given})", &on["cfg(".len()..on.len() - 1])));
    }
}

/// Look at each name in `predicate`: rustc evaluates all of it, whatever the first of them say.
fn names(predicate: &Meta, expected: &CheckCfg, report: &mut dyn FnMut(TextSize, Cow<'static, str>)) {
    let Some(name) = predicate.ident() else { return };
    let value = match &predicate.args {
        Args::List(list) => {
            if matches!(name, "all" | "any" | "not") {
                list.iter().filter_map(Inner::meta).for_each(|meta| names(meta, expected, report));
            }
            return;
        }
        Args::Word if matches!(name, "false" | "true") => return,
        Args::Word => None,
        Args::Value(literal) => match literal.string() {
            Some(value) => Some(value),
            None => return,
        },
    };
    let message = match (expected.unexpected(name, value.as_deref()), value) {
        (None, _) => return,
        (Some(Unexpected::Name), _) => format!("unexpected `cfg` condition name: `{name}`"),
        (Some(Unexpected::Value), None) => "unexpected `cfg` condition value: (none)".into(),
        (Some(Unexpected::Value), Some(value)) => format!("unexpected `cfg` condition value: `{value}`"),
    };
    report(predicate.range.start(), message.into());
}

/// `meta` as [`attr_text`] writes it.
fn text(meta: &Meta) -> String {
    let name = meta.path.join("::");
    match &meta.args {
        Args::Word => name,
        Args::Value(literal) => format!("{name}={}", literal.text),
        Args::List(list) => {
            let list = list.iter().map(|inner| match inner {
                Inner::Meta(meta) => text(meta),
                Inner::Lit(literal) => literal.text.clone(),
            });
            format!("{name}({})", list.collect::<Vec<_>>().join(","))
        }
    }
}

/// `cfg!(..)` and `cfg_select! { .. }`.
fn on_call(node: &SyntaxNode, expected: &CheckCfg, own: &OwnMacros<'_>, report: &mut Report<'_>) {
    let Some((name, tree)) = arguments::name_and_tree(node) else { return };
    let selects = match bare(name.text()) {
        "cfg" => false,
        "cfg_select" => true,
        _ => return,
    };
    if !ast::MacroCall::cast(node.clone()).is_some_and(|call| arguments::is_std(&call, own)) {
        return;
    }
    let predicates = if selects { arms(&tree) } else { vec![inside(&tree).collect()] };
    for predicate in predicates {
        if let Some(predicate) = meta::of_tokens(predicate.into_iter().flat_map(tokens)) {
            names(&predicate, expected, &mut |at, message| report(node, at, message, Vec::new()));
        }
    }
}

/// What is between the brackets of `tree`.
fn inside(tree: &SyntaxNode) -> impl Iterator<Item = SyntaxElement> + use<> {
    let (first, last) = (tree.first_child_or_token(), tree.last_child_or_token());
    crate::work::counted(tree.children_with_tokens()).filter(move |e| Some(e) != first.as_ref() && Some(e) != last.as_ref())
}

fn tokens(element: SyntaxElement) -> Vec<SyntaxToken> {
    match element {
        NodeOrToken::Node(node) => node.descendants_with_tokens().filter_map(NodeOrToken::into_token).collect(),
        NodeOrToken::Token(token) => vec![token],
    }
}

/// The predicate of each arm in the arguments `tree` of a `cfg_select!`: `unix => { .. }`, `windows => 1,` or `_ => ..`. rustc evaluates them all,
/// also those after the one that holds.
fn arms(tree: &SyntaxNode) -> Vec<Vec<SyntaxElement>> {
    let (mut out, mut predicate) = (Vec::new(), Vec::new());
    let mut rest = inside(tree).filter(|e| !e.kind().is_trivia()).peekable();
    while let Some(element) = rest.next() {
        // An arrow is one token or two.
        let arrow = element.kind() == SyntaxKind::FAT_ARROW
            || (element.kind() == SyntaxKind::EQ && rest.next_if(|next| next.kind() == SyntaxKind::R_ANGLE).is_some());
        if !arrow {
            predicate.push(element);
            continue;
        }
        out.push(std::mem::take(&mut predicate));
        out.pop_if(|arm| matches!(arm.as_slice(), [one] if one.kind() == SyntaxKind::UNDERSCORE));
        // A block needs no comma after it.
        let opens = |e: &SyntaxElement| e.as_node().and_then(SyntaxNode::first_token).is_some_and(|t| t.kind() == SyntaxKind::L_CURLY);
        if rest.next_if(opens).is_some() {
            rest.next_if(|next| next.kind() == SyntaxKind::COMMA);
        } else {
            rest.by_ref().find(|next| next.kind() == SyntaxKind::COMMA);
        }
    }
    out
}
