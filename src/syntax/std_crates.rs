//! `alloc_instead_of_core`, `std_instead_of_alloc` and `std_instead_of_core` of clippy's `restriction` group: a path to an item of `core` or of `alloc`
//! that names `std` or `alloc` for its crate.
//!
//! Ported from clippy's `std_instead_of_core.rs` (rust-clippy at `rust-1.100.0`), a late pass that asks which crate an item is of and since when it is
//! stable. That is in `std-reexports.txt` here, which `scripts/std_reexports.py` writes from what the pinned clippy says of every public path of std's.
//! What one `std` of a `use` brings in is looked at together, as clippy does: a finding on the crate's name when another crate has all of it, and else
//! one on each item that another crate has.

use super::absolute_paths::starts_at;
use super::arguments::{OwnMacros, is_std};
use super::idioms::msrv_allows;
use super::restrictions::{is_built, may_leave_out};
use super::scan::wanted;
use super::walk::nodes;
use super::{Place, Sink, bare, segments};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{NodeOrToken, SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};
use rowan::GreenNodeData;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::LazyLock;

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::AllocInsteadOfCore, Lint::StdInsteadOfAlloc, Lint::StdInsteadOfCore];

/// The crates whose names the lints are about.
const NAMED: &[&str] = &["alloc", "std"];

/// The macros that `std::arch` has beside the modules of each architecture.
const OF_ARCH: &[&str] = &["asm", "global_asm", "naked_asm"];

/// The minor version of the Rust that `std-reexports.txt` is of. What `std::arch` has for an architecture came in many versions, up to that.
const LATEST: u32 = 101;

/// Where an item is from that `std` or `alloc` names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum From {
    Core {
        since: u32,
    },
    Alloc {
        since: u32,
    },
    /// From where it is unstable: clippy passes over it.
    Unstable,
}

/// The items of each module in `std-reexports.txt`.
static ITEMS: LazyLock<HashMap<&str, HashMap<&str, From>>> = LazyLock::new(|| {
    let mut out: HashMap<&str, HashMap<&str, From>> = HashMap::new();
    for line in include_str!("std-reexports.txt").lines() {
        let mut words = line.split(' ');
        let (Some(module), Some(krate)) = (words.next(), words.next()) else { continue };
        let items = out.entry(module).or_default();
        for word in words {
            let (name, since) = word.split_once(':').unwrap_or((word, ""));
            let since = since.parse().unwrap_or(0);
            let from = match krate {
                "core" => From::Core { since },
                "alloc" => From::Alloc { since },
                _ => From::Unstable,
            };
            items.insert(name, from);
        }
    }
    out
});

/// What a path is to clippy.
enum Point {
    /// One of the lints is for it.
    Found(Lint),
    /// An item that no other crate has.
    Other,
    /// Nothing: it isn't looked at.
    Passed,
}

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    kind == SyntaxKind::SOURCE_FILE
}

/// Is one of the lints on?
pub(super) fn is_on() -> bool {
    LINTS.iter().any(|lint| wanted(*lint))
}

/// Can a path in which the identifier `text` is be one for the lints?
pub(super) fn may_matter(text: &str) -> bool {
    NAMED.contains(&bare(text))
}

/// Run the lints on the paths of the file `root`, or of a macro's arguments. No walk makes a node for each path unless one of them is on.
pub(super) fn check(root: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    if !wants(root.kind()) || !is_on() {
        return;
    }
    for node in nodes(root, |kind| kind == K::PATH) {
        // Most paths start at no crate, and the green tree says so without a node made.
        if !starts_at_one(node.green()) {
            continue;
        }
        let Some(path) = ast::Path::cast(node) else { continue };
        let Some(krate) = first_name(&path) else { continue };
        let Some(parent) = path.syntax().parent() else { continue };
        // An attribute, a `pub(in ..)` and the name of a macro are no paths to clippy.
        if matches!(
            parent.kind(),
            K::KEY_VALUE_META | K::MACRO_CALL | K::PATH | K::PATH_META | K::TOKEN_TREE_META | K::VISIBILITY | K::VISIBILITY_INNER
        ) {
            continue;
        }
        let Some(names) = segments(&path) else { continue };
        let at = outside.map_or(path.syntax(), |p| p.outermost());
        if starts_at(&names, at, config) != Some(bare(krate.text())) || !is_built(path.syntax(), config, outside) {
            continue;
        }
        let names: Vec<_> = names.into_iter().skip_while(String::is_empty).collect();
        let is_allowed = |since| msrv_allows(path.syntax(), outside, config, since);
        if let Some(tree) = ast::UseTree::cast(parent) {
            // `use crate::{std::fmt};` names a module of the crate's.
            if tree.syntax().ancestors().skip(1).filter_map(ast::UseTree::cast).any(|around| around.path().is_some()) {
                continue;
            }
            of_a_use(&tree, names, &is_allowed, (path.syntax(), &krate), sink);
        } else if let Point::Found(lint) = point(&names, &is_allowed) {
            sink(lint, path.syntax(), krate.text_range().start(), message(lint).into());
        }
    }
    for call in nodes(root, |kind| kind == K::MACRO_CALL).filter_map(ast::MacroCall::cast) {
        let name = call.path().and_then(|path| path.segment()).and_then(|segment| segment.name_ref());
        if name.is_some_and(|n| n.text() == "thread_local") && is_std(&call, own) && is_built(call.syntax(), config, outside) {
            in_a_thread_local(&call, config, outside, sink);
        }
    }
}

/// The paths in the arguments of `call`, a `thread_local!`, which it writes as they are. They are read as tokens, as they aren't the code of one
/// expression.
fn in_a_thread_local(call: &ast::MacroCall, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    let Some(tree) = call.token_tree() else { return };
    let node = call.syntax();
    let at = outside.map_or(node, |p| p.outermost());
    let tokens: Vec<_> =
        tree.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token).filter(|t| !t.kind().is_trivia()).collect();
    let quiet = quiet_statics(tree.syntax(), &tokens);
    for (i, krate) in tokens.iter().enumerate().filter(|(_, t)| t.kind() == K::IDENT && may_matter(t.text())) {
        if quiet.iter().any(|at| at.contains(&i)) {
            continue;
        }
        let colons = |at: usize| tokens.get(at..at + 2).is_some_and(|two| two.iter().all(|t| t.kind() == K::COLON));
        // `a::std::b` and `<T>::std::b`, and not `a: ::std::b`, `-> ::std::b` or `=> ::std::b`.
        let goes_on = i >= 3
            && colons(i - 2)
            && match tokens[i - 3].kind() {
                K::IDENT => true,
                K::R_ANGLE => i < 4 || !matches!(tokens[i - 4].kind(), K::MINUS | K::EQ),
                _ => false,
            };
        // What another macro is given isn't known to be a path.
        let is_given = krate.parent_ancestors().take_while(|t| t != tree.syntax()).any(|t| is_after_a_bang(&t));
        if goes_on || is_given {
            continue;
        }
        let mut names = vec![bare(krate.text()).to_string()];
        let mut next = i + 1;
        while let Some(name) = tokens.get(next + 2).filter(|t| colons(next) && t.kind() == K::IDENT) {
            names.push(bare(name.text()).to_string());
            next += 3;
        }
        // `a!(..)` names a macro.
        let is_a_macro = tokens.get(next).is_some_and(|t| t.kind() == K::BANG);
        if names.len() < 2 || is_a_macro || starts_at(&names, at, config) != Some(names[0].as_str()) {
            continue;
        }
        if let Point::Found(lint) = point(&names, &|since| msrv_allows(node, outside, config, since)) {
            sink(lint, node, krate.text_range().start(), message(lint).into());
        }
    }
}

/// Where in `tokens`, those of the arguments `tree` of a `thread_local!`, the statics are that have an `allow`, an `expect` or a `cfg`, on them or in
/// them. What is under one may have another level, or be in no build.
fn quiet_statics(tree: &SyntaxNode, tokens: &[SyntaxToken]) -> Vec<Range<usize>> {
    use SyntaxKind as K;
    let ends = tokens.iter().enumerate().filter(|(_, t)| t.kind() == K::SEMICOLON && t.parent().as_ref() == Some(tree));
    let mut start = 0;
    let mut out = Vec::new();
    for end in ends.map(|(i, _)| i + 1).chain([tokens.len()]) {
        let is_quiet = tokens[start..end].windows(3).any(|three| {
            let name = three[2].text();
            three[0].kind() == K::POUND && three[1].kind() == K::L_BRACK && (matches!(name, "allow" | "expect") || may_leave_out(name))
        });
        if is_quiet {
            out.push(start..end);
        }
        start = end;
    }
    out
}

/// Is `tree` what a macro is given?
fn is_after_a_bang(tree: &SyntaxNode) -> bool {
    let before = std::iter::successors(tree.prev_sibling_or_token(), SyntaxElement::prev_sibling_or_token);
    before.map(|e| e.kind()).find(|kind| !kind.is_trivia()) == Some(SyntaxKind::BANG)
}

/// Is the first name of `path`, a path, `std` or `alloc`?
fn starts_at_one(path: &GreenNodeData) -> bool {
    let mut at = path;
    while let Some(within) = child(at, SyntaxKind::PATH) {
        at = within;
    }
    let name = child(at, SyntaxKind::PATH_SEGMENT).and_then(|segment| child(segment, SyntaxKind::NAME_REF));
    name.is_some_and(|name| name.children().filter_map(NodeOrToken::into_token).any(|t| may_matter(t.text())))
}

fn child(node: &GreenNodeData, kind: SyntaxKind) -> Option<&GreenNodeData> {
    node.children().filter_map(NodeOrToken::into_node).find(|n| SyntaxKind::from(n.kind().0) == kind)
}

/// The first name of `path`, past a `::` before it. None for one that begins with a type, whose trait is a path of its own.
fn first_name(path: &ast::Path) -> Option<SyntaxToken> {
    path.first_segment()?.name_ref()?.ident_token()
}

/// What `tree` of a `use` brings in by the crate that its path starts at, whose name is `krate`. The findings are on `path`, that path.
fn of_a_use(
    tree: &ast::UseTree,
    names: Vec<String>,
    is_allowed: &dyn Fn(u32) -> bool,
    (path, krate): (&SyntaxNode, &SyntaxToken),
    sink: &mut Sink<'_>,
) {
    let mut points = Vec::new();
    // Clippy doesn't see a `*` in braces, those around the crate's name too.
    let is_in_braces = tree.syntax().parent().is_some_and(|around| around.kind() == SyntaxKind::USE_TREE_LIST);
    leaves(tree, names, is_in_braces, krate, &mut |names, last| match point(names, is_allowed) {
        Point::Found(lint) => points.push(Some((lint, last.text_range().start()))),
        Point::Other => points.push(None),
        Point::Passed => {}
    });
    let Some(&Some((lint, _))) = points.first() else { return each(points, path, sink) };
    if points.iter().all(|point| point.is_some_and(|(l, _)| l == lint)) {
        sink(lint, path, krate.text_range().start(), message(lint).into());
    } else {
        each(points, path, sink);
    }
}

/// A finding on each of `points` that has a lint.
fn each(points: Vec<Option<(Lint, TextSize)>>, path: &SyntaxNode, sink: &mut Sink<'_>) {
    for (lint, start) in points.into_iter().flatten() {
        sink(lint, path, start, message(lint).into());
    }
}

/// Each path that `tree` of a `use` brings in, with its last name: `names` are those up to and with its own, of which `last` is the last one.
fn leaves(tree: &ast::UseTree, names: Vec<String>, is_in_braces: bool, last: &SyntaxToken, out: &mut dyn FnMut(&[String], &SyntaxToken)) {
    let own = tree.path().and_then(|path| path.segment()).and_then(|segment| {
        let name = segment.name_ref()?;
        name.ident_token().or_else(|| name.self_token())
    });
    let last = own.as_ref().unwrap_or(last);
    let Some(list) = tree.use_tree_list() else {
        if tree.star_token().is_none() || !is_in_braces {
            out(&names, last);
        }
        return;
    };
    for inner in list.use_trees() {
        let more = match inner.path() {
            Some(path) => segments(&path),
            None => Some(Vec::new()),
        };
        let Some(more) = more else { continue };
        leaves(&inner, [names.as_slice(), &more].concat(), true, last, out);
    }
}

/// What the path `names`, which starts at `std` or `alloc`, is to clippy. `is_allowed` says whether the `msrv` allows a version.
fn point(names: &[String], is_allowed: &dyn Fn(u32) -> bool) -> Point {
    let Some(from) = from(names) else { return Point::Other };
    let (lint, since) = match (from, names[0].as_str()) {
        (From::Unstable, _) => return Point::Passed,
        (From::Core { since }, "alloc") => (Lint::AllocInsteadOfCore, since),
        (From::Core { since }, _) => (Lint::StdInsteadOfCore, since),
        (From::Alloc { since }, _) => (Lint::StdInsteadOfAlloc, since),
    };
    if is_allowed(since) { Point::Found(lint) } else { Point::Passed }
}

/// Where the item is from that `names` names, or the type or trait of which they name a part. None for one of the crate's own, and one that isn't known.
fn from(names: &[String]) -> Option<From> {
    let item = |names: &[String]| {
        let (name, module) = names.split_last()?;
        ITEMS.get(module.join("::").as_str())?.get(name.as_str()).copied()
    };
    match names {
        // `self` in braces is a name as any other to clippy, and no crate has an item of that name.
        [.., last] if last == "self" => None,
        [krate, arch, of, ..] if krate == "std" && arch == "arch" && !of.starts_with("is_") => {
            Some(if OF_ARCH.contains(&of.as_str()) { From::Unstable } else { From::Core { since: LATEST } })
        }
        [krate, primitive, _] if krate == "std" && primitive == "primitive" => Some(From::Unstable),
        _ => item(names).or_else(|| {
            let of = &names[..names.len() - 1];
            of.last().filter(|name| name.starts_with(char::is_uppercase)).and_then(|_| item(of))
        }),
    }
}

fn message(lint: Lint) -> &'static str {
    match lint {
        Lint::AllocInsteadOfCore => "used import from `alloc` instead of `core`",
        Lint::StdInsteadOfAlloc => "used import from `std` instead of `alloc`",
        _ => "used import from `std` instead of `core`",
    }
}

/// What these lints get wrong, which [`Lint::gap`] says.
pub(crate) const GAP: &str = "which crate an item is from is known for what std's docs of Rust 1.101 have on Linux, and for all of `std::arch`, whose items have no version here: with an \
     `msrv` before 1.101 nagz says nothing of them. A path whose parts a definition and a call write together, one that a macro of another crate or a `pin!` writes or gets, and one in a call inside \
     of `thread_local!` aren't seen, nor is one in a static there that has an `allow`, an `expect` or a `cfg`. Clippy gives a finding the level of the path after it, so that an `#[allow]` on an item (not in a body) doesn't hold for \
     the last path there and does for the one before the item; here it is the level of the code itself. `std` and `alloc` are taken for the crates also where a glob or a macro may \
     give a module of that name, which is wrong where one does. Code under a `cfg` that isn't known to be on here is left alone";

#[cfg(test)]
mod tests {
    use super::super::tests::{places, places_with};
    use super::{ITEMS, LATEST, LINTS};
    use crate::{Config, Lint};

    const NONE: [u32; 0] = [];

    /// The places of each lint in `text`: those of `core`, of `alloc`, and of `core` in the place of `alloc`.
    fn found(text: &str) -> [Vec<(u32, u32)>; 3] {
        [Lint::StdInsteadOfCore, Lint::StdInsteadOfAlloc, Lint::AllocInsteadOfCore].map(|lint| places(lint, text))
    }

    /// The columns of `std_instead_of_core` in `text`, a file of one line.
    fn core(text: &str) -> Vec<u32> {
        places(Lint::StdInsteadOfCore, text).into_iter().map(|(_, column)| column).collect()
    }

    #[test]
    fn the_crate_that_has_an_item_says_which_lint_it_is() {
        assert_eq!(found("use std::mem::drop;"), [vec![(1, 5)], vec![], vec![]]);
        assert_eq!(found("use ::std::rc::Rc;"), [vec![], vec![(1, 7)], vec![]]);
        assert_eq!(found("extern crate alloc;\nuse alloc::fmt::Debug;"), [vec![], vec![], vec![(2, 5)]]);
        for none in [
            "use std::io::Read;",
            "use std::env;",
            "use core::mem;",
            "use std::collections::Bound;",
            "use alloc::vec::Vec;",
            "use std::nothing::A;",
        ] {
            assert_eq!(found(none), [vec![], vec![], vec![]], "{none}");
        }
    }

    #[test]
    fn a_path_may_go_on_after_the_item() {
        assert_eq!(core("fn f() { std::cell::Cell::new(1); std::cmp::Ordering::Less; std::u8::MAX; }"), [10, 35, 61]);
        assert_eq!(core("fn f() { <u8 as std::default::Default>::default(); <std::time::Duration>::ZERO; }"), [17, 53]);
        assert_eq!(core("fn f(a: std::option::Option<std::any::TypeId>) {}"), [9, 29]);
        assert_eq!(core("fn f() { std::mem::nothing(); std::println!(); }\n#[a(std::mem::drop)] struct S;"), NONE);
    }

    #[test]
    fn a_use_of_items_of_one_crate_is_one_finding() {
        assert_eq!(core("use std::{mem, fmt::{Debug, Write as _}};"), [5]);
        assert_eq!(found("use std::{mem, rc::{Rc, Weak}};"), [vec![(1, 11)], vec![(1, 21), (1, 25)], vec![]]);
        assert_eq!(core("use std::{mem, env};"), [11]);
        // Clippy takes `self` in braces for the name of an item.
        assert_eq!(core("use std::result::{self, Result};"), [25]);
        assert_eq!(core("use std::result::{self as r};"), NONE);
        assert_eq!(core("use {std::mem, std::env, ::std::any};"), [6, 28]);
    }

    #[test]
    fn what_clippy_passes_over_is_not_in_the_way() {
        for passed in ["io::Read", "println", "arch::asm", "primitive::u8", "option::*", "env::*", "env::{}"] {
            assert_eq!(core(&format!("use std::{{mem, {passed}}};")), [5], "{passed}");
        }
        assert_eq!(core("use std::option::*;"), [5]);
        assert_eq!(core("use std::option::{*};"), NONE);
    }

    #[test]
    fn what_has_the_name_of_the_crate_is_not_it() {
        assert_eq!(core("mod std { pub mod mem {} } fn f() { std::mem::drop(1); ::std::mem::drop(1); }"), [58]);
        assert_eq!(found("use std::alloc; fn f() { alloc::slice::from_ref(&1); }"), [vec![], vec![], vec![]]);
        assert_eq!(core("use std::{self, mem}; fn f() { std::mem::drop(1); }"), [17, 32]);
        assert_eq!(core("use crate::{std::{mem, fmt}, a}; use a::{b::{std::any}};"), NONE);
        assert_eq!(core("use std as s; fn f() { s::mem::drop(1); }"), NONE);
    }

    #[test]
    fn a_thread_local_is_read_by_its_tokens() {
        let of = |items: &str| core(&format!("thread_local! {{ {items} }}"));
        assert_eq!(of("static A: std::cell::Cell<u8> = ::std::cell::Cell::new(1);"), [27, 51]);
        assert_eq!(of("static A: a::std::cell::Cell<u8> = a!(std::mem::drop);"), NONE);
        assert_eq!(of("static A: Option<fn() -> ::std::cell::Cell<u8>> = const { None };"), [44]);
        assert_eq!(of("static A: u8 = match 1 { _ => ::std::mem::take(&mut 1) };"), [49]);
        assert_eq!(of("static A: <T>::std::cell::Cell = 1;"), NONE);
        assert_eq!(core("macro_rules! thread_local { ($($t:tt)*) => {} } thread_local! { std::cell::Cell }"), NONE);
    }

    #[test]
    fn a_static_of_a_thread_local_with_a_level_or_a_cfg_is_left_alone() {
        let of = |items: &str| core(&format!("thread_local! {{ {items} }}"));
        for attribute in
            ["allow(clippy::std_instead_of_core)", "expect(clippy::restriction)", "cfg(windows)", "cfg_attr(unix, allow(warnings))"]
        {
            assert_eq!(of(&format!("#[{attribute}] static A: std::any::TypeId = a();")), NONE, "{attribute}");
            assert_eq!(of(&format!("static A: u8 = {{ #[{attribute}] let a = std::mem::take(b); a }}")), NONE, "{attribute}");
        }
        assert_eq!(of("#[allow(a)] static A: [std::any::TypeId; 1] = a(); static B: std::any::TypeId = a();"), [78]);
        assert_eq!(of("#[doc = \"a\"] static A: std::any::TypeId = a();"), [40]);
    }

    /// As the gap says: to leave such names alone would leave every file with a `use super::*;` alone.
    #[test]
    fn a_name_that_a_glob_may_give_is_taken_for_the_crate() {
        assert_eq!(core("use super::ours::*; fn f() { std::mem::drop(1); }"), [30]);
    }

    #[test]
    fn an_item_that_the_msrv_does_not_have_there_is_none() {
        let of = |toml: &str, text: &str| {
            let mut config = Config::default();
            config.apply_clippy_toml(toml).expect("a valid file");
            places_with(Lint::StdInsteadOfCore, text, config).len()
        };
        assert_eq!(of("msrv = \"1.80\"", "use std::error::Error;"), 0);
        assert_eq!(of("msrv = \"1.81\"", "use std::error::Error;"), 1);
        assert_eq!(of("msrv = \"1.81\"", "#[clippy::msrv = \"1.80\"] fn f(a: &dyn std::error::Error) {}"), 0);
        assert_eq!(of("msrv = \"1.90\"", "use std::arch::x86_64::_mm_pause;"), 0);
        assert_eq!(of("", "use std::arch::x86_64::_mm_pause;"), 1);
    }

    /// `scripts/std_reexports.py` asks the pinned toolchain, so a new one needs a run of it.
    #[test]
    fn the_items_are_those_of_the_pinned_toolchain() {
        let toolchain = include_str!("../../rust-toolchain.toml");
        assert!(toolchain.contains(&format!("channel = \"1.{LATEST}.")), "run scripts/std_reexports.py, then set LATEST");
        assert!(ITEMS.len() > 70 && ITEMS["std::mem"].len() > 20 && LINTS.len() == 3);
    }
}
