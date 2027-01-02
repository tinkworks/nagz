//! `absolute_paths` of clippy's `restriction` group: a path that starts at a crate and is longer than `absolute-paths-max-segments`.
//!
//! Ported from clippy's `absolute_paths.rs` (rust-clippy at `rust-1.100.0`), a late pass that asks what the first name of a path is. The file
//! says that here ([`starts_at`]). Clippy doesn't count what a path names in a type, an enum or a trait: here the first name in it that is
//! written as a type's ends what is counted.

use super::restrictions::is_built;
use super::scan::wanted;
use super::scope::{Own, import_of, in_scope, own};
use super::walk::nodes;
use super::{Name, Place, Sink, any_token, segments};
use crate::gated::{Asks, Candidate, Via, When, in_modules};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasGenericArgs};
use ra_ap_syntax::{NodeOrToken, SyntaxElement, SyntaxKind, SyntaxNode};

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::AbsolutePaths];

/// The names of std's crates, which a glob isn't taken to give to something else.
const STD: &[&str] = &["alloc", "core", "proc_macro", "std"];

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    kind == SyntaxKind::SOURCE_FILE
}

/// Run the lint on the paths of the file `root`, or of a macro's arguments. Paths are the most of what a file has, and no other lint is for them: the
/// walk over a file makes no node for each unless this is on. A path to a type of the crate's is for [`candidates`].
pub(super) fn check(root: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !wants(root.kind()) || !wanted(Lint::AbsolutePaths) {
        return;
    }
    for node in nodes(root, is_a_path) {
        if matches!(long(&node, config, outside), Some(Long::Always)) {
            sink(Lint::AbsolutePaths, &node, node.text_range().start(), MESSAGE.into());
        }
    }
}

fn is_a_path(kind: SyntaxKind) -> bool {
    kind == SyntaxKind::PATH
}

const MESSAGE: &str = "consider bringing this path into scope with the `use` keyword";

/// The paths in `item` that are findings when the type of the crate's that they name has no lifetime.
pub(crate) fn candidates(item: &SyntaxNode, config: &Config, out: &mut Vec<Candidate>) {
    // The items of a module have their own, and what is in a body is that item's.
    let is_named =
        || any_token(item, |kind, _| kind == SyntaxKind::CRATE_KW as u16 || kind == SyntaxKind::COLON2 as u16 && config.edition < 2018);
    if item.kind() == SyntaxKind::MODULE || !in_modules(item) || !is_named() {
        return;
    }
    for node in nodes(item, is_a_path) {
        if let Some(Long::WithoutALifetime(path)) = long(&node, config, None) {
            crate::work::found(Lint::AbsolutePaths);
            out.push(Candidate {
                lint: Lint::AbsolutePaths,
                start: node.text_range().start(),
                node,
                message: MESSAGE.to_string(),
                when: When::Always,
                via: Via::Never,
                traits: Vec::new(),
                hides: Vec::new(),
                asks: Some(Box::new(Asks::NoLifetime(path))),
                unbuilt: None,
                spare: true,
            });
        }
    }
}

/// A path that is one for the lint.
enum Long {
    Always,
    /// When the type of the crate's at this path has no lifetime.
    WithoutALifetime(Vec<String>),
}

/// Is the path `node` one for the lint? Clippy takes a path to a type
/// for a macro's when the type has a lifetime that isn't written.
fn long(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>) -> Option<Long> {
    use SyntaxKind as K;
    // An attribute, a `pub(in ..)` and the name of a macro are no paths to clippy.
    let is_none = |kind| {
        let of_an_attribute = matches!(kind, K::KEY_VALUE_META | K::PATH_META | K::TOKEN_TREE_META);
        of_an_attribute || matches!(kind, K::MACRO_CALL | K::PATH | K::VISIBILITY | K::VISIBILITY_INNER)
    };
    let parent = node.parent().filter(|p| !is_none(p.kind()) && (p.kind() != K::USE_TREE || is_in_a_group(p)))?;
    let around = parent.kind();
    let most = usize::try_from(config.items.absolute_paths_max_segments).unwrap_or(usize::MAX);
    // Most paths are short, and the green tree says so without a node made.
    if !may_be_long(node, most) {
        return None;
    }
    let path = ast::Path::cast(node.clone())?;
    let names = segments(&path).or_else(|| of_a_trait(&path))?;
    // `<T as a::B>::c` is one path, `a::B::c`, which starts at its `<`. The one in it is no path of its own.
    if is_the_trait_of_a_path(node) {
        return None;
    }
    let root = usize::from(names.first().is_some_and(String::is_empty));
    let (last, before) = names[root..].split_last()?;
    let ends_at = before.iter().position(|n| is_a_type_s(n));
    let length = ends_at.map_or(before.len() + 1, |at| at + 1);
    if length <= most || length < 2 {
        return None;
    }
    let krate = starts_at(&names, outside.map_or(node, |p| p.outermost()), config)?;
    if config.items.absolute_paths_allowed_crates.iter().any(|c| c == krate) || !is_built(node, config, outside) {
        return None;
    }
    // Whether clippy's path ends at a type: with what the type has after it (`a::B::new`), but for a variant, which is a part of it.
    let has_more = ends_at.is_some_and(|at| at + 1 < before.len() || !is_a_variant_s(last));
    let is_a_type = has_more || (ends_at.is_none() && matches!(around, K::PATH_TYPE | K::RECORD_EXPR | K::RECORD_PAT));
    if !is_a_type || path.qualifier().is_some_and(|q| segments(&q).is_none()) {
        return Some(Long::Always);
    }
    let of_the_type = names.len() - root - length;
    let ty = std::iter::successors(Some(path), ast::Path::qualifier).nth(of_the_type)?;
    let segment = ty.segment()?;
    if segment.generic_arg_list().is_some() {
        return Some(Long::Always);
    }
    // `Fn(u8) -> u8` has some, and clippy looks for a `>` after them.
    if segment.parenthesized_arg_list().is_some() {
        let text = ty.syntax().text().to_string();
        return text.trim_end_matches(|c: char| c.is_whitespace() || c == ')' || c == ',').ends_with('>').then_some(Long::Always);
    }
    if !has_more && names_a_bound(&parent) {
        return Some(Long::Always);
    }
    let named = &names[..root + length];
    if krate == "crate" {
        return Some(Long::WithoutALifetime(named.to_vec()));
    }
    (STD.contains(&krate) && !hides_a_lifetime(named)).then_some(Long::Always)
}

/// Is `tree` in the braces of a `use { .. }`, with nothing before them? Clippy looks at the paths there, and at no other `use`.
fn is_in_a_group(tree: &SyntaxNode) -> bool {
    let list = tree.parent().filter(|list| list.kind() == SyntaxKind::USE_TREE_LIST);
    let group = list.and_then(|list| list.parent()).and_then(ast::UseTree::cast);
    group.is_some_and(|group| group.path().is_none() && group.syntax().parent().is_some_and(|item| item.kind() == SyntaxKind::USE))
}

/// Is the type `ty` the trait of an `impl` or of a bound, where rustc refuses one whose lifetime isn't written? It takes that in `dyn A`.
fn names_a_bound(ty: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    let Some(around) = ty.parent() else { return false };
    if around.kind() == K::IMPL {
        let after = std::iter::successors(ty.next_sibling_or_token(), SyntaxElement::next_sibling_or_token);
        return after.map(|e| e.kind()).find(|kind| !kind.is_trivia()) == Some(K::FOR_KW);
    }
    let holder = around.parent().and_then(|list| list.parent());
    around.kind() == K::TYPE_BOUND && holder.is_some_and(|h| !matches!(h.kind(), K::DYN_TRAIT_TYPE | K::IMPL_TRAIT_TYPE))
}

/// Is `name` written as a variant's, and not as a constant's or a function's? One capital may be either.
fn is_a_variant_s(name: &str) -> bool {
    is_a_type_s(name) && name.contains(char::is_lowercase)
}

/// Does the type of std's that `path` names have a lifetime and no other parameter, so that a path to it may leave them all out?
fn hides_a_lifetime(path: &[String]) -> bool {
    const HIDING: &[&str] = &[
        "Ancestors",
        "Arguments",
        "BorrowedBuf",
        "BorrowedCursor",
        "BorrowedFd",
        "BorrowedHandle",
        "BorrowedSocket",
        "Bytes",
        "CharIndices",
        "Chars",
        "CommandArgs",
        "CommandEnvs",
        "Component",
        "Components",
        "Context",
        "ContextBuilder",
        "DebugList",
        "DebugMap",
        "DebugSet",
        "DebugStruct",
        "DebugTuple",
        "Drain",
        "EncodeUtf16",
        "EncodeWide",
        "EscapeAscii",
        "EscapeDebug",
        "EscapeDefault",
        "EscapeUnicode",
        "Formatter",
        "FromFn",
        "Incoming",
        "IntoIncoming",
        "IoSlice",
        "IoSliceMut",
        "Iter",
        "Lines",
        "LinesAny",
        "Location",
        "PanicHookInfo",
        "PanicInfo",
        "PanicMessage",
        "Prefix",
        "PrefixComponent",
        "Scope",
        "SplitAsciiWhitespace",
        "SplitWhitespace",
        "StderrLock",
        "StdinLock",
        "StdoutLock",
        "Utf8Chunk",
        "Utf8Chunks",
        "VaList",
    ];
    // `fmt::Display` is a trait, and `path::Display` has a lifetime.
    let is = |module: &str, name: &str| path.ends_with(&[module.to_string(), name.to_string()]);
    is("path", "Display") || is("os_str", "Display") || path.last().is_some_and(|name| HIDING.contains(&name.as_str()))
}

/// May `node`, a path, have more than `most` names? One that begins with a type (`<T as a::B>::c`) may.
fn may_be_long(node: &SyntaxNode, most: usize) -> bool {
    let (mut green, mut count) = (node.green(), 1);
    while let Some(within) = green.children().filter_map(NodeOrToken::into_node).find(|n| SyntaxKind::from(n.kind().0) == SyntaxKind::PATH)
    {
        (green, count) = (within, count + 1);
    }
    count > most.max(1) || node.first_token().is_some_and(|t| t.kind() == SyntaxKind::L_ANGLE)
}

/// Is `node` the `a::B` of `<T as a::B>::c`?
fn is_the_trait_of_a_path(node: &SyntaxNode) -> bool {
    let Some(ty) = node
        .parent()
        .filter(|ty| ty.parent().is_some_and(|around| matches!(around.kind(), SyntaxKind::PATH_SEGMENT | SyntaxKind::TYPE_ANCHOR)))
    else {
        return false;
    };
    let before = std::iter::successors(ty.prev_sibling_or_token(), SyntaxElement::prev_sibling_or_token);
    before.map(|e| e.kind()).find(|kind| !kind.is_trivia()) == Some(SyntaxKind::AS_KW)
}

/// The names of `<T as a::B>::c`: `a::B::c`.
fn of_a_trait(path: &ast::Path) -> Option<Vec<String>> {
    let anchor = path.qualifier()?.segment()?;
    let ast::PathSegmentKind::Type { trait_ref: Some(of), .. } = anchor.kind()? else { return None };
    let mut names = segments(&of.path()?)?;
    names.push(path.segment()?.name_ref()?.text().to_string());
    Some(names)
}

/// Is `name` written as that of a type, an enum or a trait?
fn is_a_type_s(name: &str) -> bool {
    name.starts_with(char::is_uppercase)
}

/// Would the path `node`, which a macro writes, start at a crate where the macro's call `call` is?
pub(super) fn starts_at_a_crate(node: &SyntaxNode, call: &SyntaxNode, config: &Config) -> bool {
    let names = ast::Path::cast(node.clone()).and_then(|path| segments(&path).or_else(|| of_a_trait(&path)));
    names.is_some_and(|names| starts_at(&names, call, config).is_some())
}

/// The name of the crate that `names`, as [`segments`] has them, starts at: `None` for a path that starts at something else, or where
/// the file doesn't say. `super` and `self` may be the crate's root, which it doesn't.
pub(super) fn starts_at<'n>(names: &'n [String], at: &SyntaxNode, config: &Config) -> Option<&'n str> {
    let first = names.first()?.as_str();
    if first.is_empty() {
        // Before edition 2018 it is the crate's own root, which has the crates too.
        let of = names.get(1)?.as_str();
        return Some(if config.edition < 2018 && !STD.contains(&of) { "crate" } else { of });
    }
    if first == "crate" {
        return Some(first);
    }
    if matches!(first, "self" | "super") || is_a_type_s(first) {
        return None;
    }
    let is_a_crate = match own(first, at) {
        // A module of the file around it may have the name of a crate, which a glob brings here.
        Own::Nothing { globs } => !globs || STD.contains(&first),
        Own::Item(_) | Own::Parameter => false,
        // No macro is taken to write a module that is named as one of std's crates.
        Own::InAMacro => STD.contains(&first),
        // `use a::b;` leads to a longer path than its name, and `extern crate a as b;` to one as long.
        // `use a::{self, b};` gives `a` the name that it has.
        Own::Unclear => {
            matches!(in_scope(names, at), Name::Foreign(path) if path.len() == names.len())
                || import_of(first, at).is_some_and(|(_, path)| path == [first])
        }
    };
    is_a_crate.then_some(first)
}

/// How many `::` the path has so far that the token `kind` goes on with, in the arguments of a macro of std's, where each `:` is a token.
/// `count` is that number at the token before it, `last` is that one and `solid` the last that is no space.
pub(super) fn colons(count: usize, kind: SyntaxKind, last: SyntaxKind, solid: SyntaxKind) -> usize {
    use SyntaxKind as K;
    match kind {
        K::COLON2 => count + 1,
        K::COLON => count + usize::from(last == K::COLON),
        K::COMMENT | K::WHITESPACE => count,
        _ if matches!(solid, K::COLON | K::COLON2) => count,
        _ => 0,
    }
}

/// Can a path with `count` of them be one for the lint?
pub(super) fn may_matter(count: usize, config: &Config) -> bool {
    count >= usize::try_from(config.items.absolute_paths_max_segments).unwrap_or(usize::MAX).max(1)
}

/// Is the lint on?
pub(super) fn is_on() -> bool {
    wanted(Lint::AbsolutePaths)
}

/// What the lint gets wrong, which [`Lint::gap`] says.
pub(crate) const GAP: &str = "a path that a definition writes, or a macro that nagz can't expand writes or gets, but for std's; one that starts at `super` or `self` where that is the crate's \
     root, and one that starts at a crate that a glob or a macro of the file may give another meaning, or that a `use a as b` renames; a module whose name is written as a type's, which this takes for one, and a type \
     whose name is written as a module's, which counts as one more; a path to a type of another crate than std's without its parameters, as clippy says nothing where the type \
     has a lifetime, and one to a type of the crate's in a macro's arguments; code under a `cfg` that isn't known to be on here";

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use crate::{Config, Level, Lint, lint_source};

    fn found(text: &str) -> Vec<(u32, u32)> {
        places(Lint::AbsolutePaths, text)
    }

    #[test]
    fn a_path_from_a_crate_with_three_names_is_found() {
        assert_eq!(found("fn f() { std::mem::drop(1); }"), [(1, 10)]);
        assert_eq!(found("fn f() { crate::a::b(); ::std::mem::drop(1); }"), [(1, 10), (1, 25)]);
        assert_eq!(found("fn f(a: std::vec::Vec<std::string::String>) {}"), [(1, 9), (1, 23)]);
        assert_eq!(found("use std::fmt::Debug;\nfn f() { fmt::a::b(); std::process(); }\nuse std::fmt;"), []);
        assert_eq!(found("pub(in crate::a::b) fn f() { std::a::b!(); }"), []);
    }

    #[test]
    fn what_a_type_has_does_not_count() {
        assert_eq!(found("fn f() { crate::B::new(); crate::E::A; }"), []);
        assert_eq!(found("mod a { pub struct B; }\nfn f() { crate::a::B::new(); std::default::Default::default() }"), [(2, 10), (2, 30)]);
        assert_eq!(found("fn f() { <u8 as std::default::Default>::default(); <u8 as Default>::default(); }"), [(1, 10)]);
        assert_eq!(found("fn f() { <std::vec::Vec<u8>>::new(); }"), [(1, 11)]);
    }

    #[test]
    fn a_type_with_a_lifetime_that_is_not_written_is_left_alone() {
        assert_eq!(found("fn f(a: &mut std::fmt::Formatter, b: std::fmt::Formatter<'_>, c: std::path::Display) {}"), [(1, 38)]);
        assert_eq!(found("fn f(a: &dyn std::ops::Fn(u8) -> u8, b: &dyn std::ops::Fn(u8) -> Vec<u8>) {}"), [(1, 46)]);
        assert_eq!(found("fn f(a: a::b::C, b: a::b::C<u8>) { a::b::C(1); a::b::C::Dd; }"), [(1, 21), (1, 36), (1, 48)]);
        let m = "mod m { pub struct A<'a>(&'a u8); pub struct B; pub type C = A<'static>; }\n";
        assert_eq!(found(&format!("{m}fn f(a: crate::m::A, b: crate::m::B, c: crate::m::C) {{}}")), [(2, 25), (2, 41)]);
        assert_eq!(
            found(&format!("{m}fn f() {{ crate::m::A::new(); crate::m::B::new(); crate::m::B {{}}; crate::m::Z::new(); }}")),
            [(2, 30), (2, 50)]
        );
    }

    #[test]
    fn a_group_that_nothing_is_before_has_paths_and_other_uses_have_none() {
        assert_eq!(found("use {std::collections::HashMap, std::fmt};\nuse std::{collections::hash_map::{Entry, Keys}, io};"), [(1, 6)]);
        assert_eq!(found("use {std::collections::hash_map::{Entry, Keys}, a::b};"), [(1, 6)]);
    }

    #[test]
    fn a_trait_with_a_lifetime_that_is_not_written_is_left_alone_where_rustc_takes_it() {
        assert_eq!(found("impl a::b::C for u8 {}\nfn f<T: a::b::C>(a: &dyn a::b::C) {}"), [(1, 6), (2, 9)]);
        let m = "mod m { pub trait A<'a> {} pub trait B {} }\n";
        assert_eq!(found(&format!("{m}fn f(a: &dyn crate::m::A, b: &dyn crate::m::B) {{}}")), [(2, 35)]);
    }

    #[test]
    fn the_first_name_is_a_crate_s() {
        assert_eq!(found("mod a {}\nfn f() { a::b::c(); }"), []);
        assert_eq!(found("fn f() { a::b::c(); }"), [(1, 10)]);
        assert_eq!(found("use super::*;\nfn f() { a::b::c(); std::a::b(); }"), [(2, 21)]);
        assert_eq!(found("use b::a;\nfn f() { a::b::c(); }"), []);
        assert_eq!(found("extern crate b as a;\nfn f() { a::b::c(); }"), [(2, 10)]);
        assert_eq!(found("extern crate a;\nfn f() { a::b::c(); self::a::b(); }"), [(2, 10)]);
    }

    #[test]
    fn the_arguments_of_std_s_macros_are_read() {
        assert_eq!(found("fn f() { println!(\"{}\", std::a::b()); other!(std::a::b()); }"), [(1, 25)]);
        assert_eq!(found("mod a {}\nfn f() { assert!(a::b::c()); }"), []);
    }

    #[test]
    fn the_options_say_how_long_and_which_crates() {
        let of = |options: &str| {
            let mut config = Config::default();
            for &l in Lint::ALL {
                config.set(l, Level::Allow);
            }
            config.set(Lint::AbsolutePaths, Level::Warn);
            config.apply_clippy_toml(options).expect("a valid file");
            lint_source("fn f() { std::mem::drop(1); crate::a::b(); core::a::b::c(); }", &config).len()
        };
        assert_eq!(of(""), 3);
        assert_eq!(of("absolute-paths-max-segments = 3"), 1);
        assert_eq!(of("absolute-paths-allowed-crates = [\"crate\", \"std\"]"), 1);
    }
}
