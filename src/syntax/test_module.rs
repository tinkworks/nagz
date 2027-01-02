//! `items_after_test_module`, ported from clippy 1.100.1's file of that name: an inline `#[cfg(test)] mod` with items after
//! it, in a module or a file, when none of them is a module.
//!
//! clippy sees the items of a build that has `cfg(test)`, where the test module is: an item after it that is left out
//! of that build isn't one. An item that a macro may write after it is, to this, a reason to say nothing: whether it
//! writes one is what clippy knows.

use super::empty_lines::{Kind, kind};
use super::{Place, Sink, leading};
use crate::builds::{Features, may_have, surely_has};
use crate::source::{cfg_attr, head_start, own_attrs};
use crate::{Config, Level, Lint};
use ra_ap_syntax::ast::{self, HasModuleItem};
use ra_ap_syntax::{AstNode, Direction, SyntaxKind, SyntaxNode};

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::SOURCE_FILE | SyntaxKind::MODULE)
}

pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if outside.is_some() {
        return;
    }
    let items: Vec<ast::Item> = match node.kind() {
        SyntaxKind::SOURCE_FILE => ast::SourceFile::cast(node.clone()).map_or_default(|f| f.items().collect()),
        SyntaxKind::MODULE => ast::Module::cast(node.clone()).and_then(|m| m.item_list()).map_or_default(|l| l.items().collect()),
        _ => return,
    };
    // Where it isn't known whether one is, that isn't known of what is after it either.
    let mut tests = items.iter().enumerate().filter_map(|(at, item)| match is_test_module(item, config) {
        Some(false) => None,
        known => Some(known.map(|_| at)),
    });
    let Some(Some(first)) = tests.next() else { return };
    let on = &config.features;
    // One that is left out here isn't the first to clippy, if there is another.
    let is_gone = |at: usize| has_more_attributes(&items[at]) && (left_out(&items[at], on) || a_module_left_out_here(&items[at], config));
    let here = if is_gone(first) { tests.find(|at| at.is_none_or(|at| !is_gone(at))) } else { Some(Some(first)) };
    let Some(at) = here.unwrap_or(Some(first)) else { return };
    let passed = at != first && items[..at].iter().any(|i| is_passed_over(i, config));
    let after = items[at + 1..].iter().filter(|i| !left_out(i, on));
    // A module that is left out is judged below, with more care.
    let after = after.filter(|i| matches!(i, ast::Item::Module(_)) || !left_out_here(i, config)).collect::<Vec<_>>();
    let (off, after): (Vec<&ast::Item>, Vec<&ast::Item>) = after.into_iter().partition(|i| a_module_left_out_here(i, config));
    if after.is_empty() || after.iter().any(|i| says_nothing(i, config)) || after.iter().any(|i| allowed(i, config)) {
        return;
    }
    // Without the module that is left out here there is a finding, if clippy's build has the rest: one of the items here, and the
    // test module as [`passes_over_a_module`] says.
    if (passed || !off.is_empty()) && !after.iter().any(|i| is_here(i, config)) {
        return;
    }
    let test_module = items[at].syntax();
    sink(Lint::ItemsAfterTestModule, test_module, head_start(test_module), "items after a test module".into());
}

/// `#[cfg(test)] mod tests { .. }`: written in this file, with the attribute itself, which a `cfg_attr` may give. `None` where that isn't known.
fn is_test_module(item: &ast::Item, config: &Config) -> Option<bool> {
    if !matches!(item, ast::Item::Module(m) if m.item_list().is_some()) {
        return Some(false);
    }
    one_of(own_attrs(item.syntax()).map(|a| gives_cfg_test(&a, config)))
}

/// Is the attribute `text` `cfg(test)` in the build here with `cfg(test)`?
fn gives_cfg_test(text: &str, config: &Config) -> Option<bool> {
    let Some((when, given)) = cfg_attr(text) else { return Some(text == "cfg(test)") };
    match one_of(given.into_iter().map(|a| gives_cfg_test(a, config))) {
        Some(false) => Some(false),
        gives => config.built_here(when, true).and_then(|holds| if holds { gives } else { Some(false) }),
    }
}

/// Is one of `all` true, as far as that is known?
fn one_of(all: impl Iterator<Item = Option<bool>>) -> Option<bool> {
    let mut is_known = true;
    for one in all {
        if one == Some(true) {
            return one;
        }
        is_known &= one.is_some();
    }
    is_known.then_some(false)
}

/// An item after the test module that makes clippy say nothing: a module, or what may be written by a macro (its own
/// items are of the expansion, which clippy leaves alone). A derive and a test make items, a macro's call or an
/// attribute that may be one writes what isn't known, and an `unsafe extern` block doesn't look as clippy's check of
/// where an item comes from expects, so it takes it for one a macro wrote.
fn says_nothing(item: &ast::Item, config: &Config) -> bool {
    match item {
        ast::Item::Module(_) | ast::Item::MacroCall(_) => true,
        ast::Item::ExternBlock(b) if b.unsafe_token().is_some() => true,
        _ => own_attrs(item.syntax()).any(|a| may_write(&a, config)),
    }
}

/// May the attribute `text` write an item in clippy's build with `cfg(test)`? Every one but those that stay (a level,
/// `inline`) may: std's derives and tests write items, and a macro writes what isn't known. A `cfg_attr` may when its
/// predicate isn't known to be false in that build and it gives one that may.
fn may_write(text: &str, config: &Config) -> bool {
    let (on, target) = (&config.features, config.build_target.as_deref());
    let may_hold = |when: &str| may_have(when, true, on) && crate::cfg::holds_here(when, true, on, target) != Some(false);
    match cfg_attr(text) {
        Some((when, given)) => may_hold(when) && given.into_iter().any(|a| may_write(a, config)),
        None => kind(text) != Kind::Kept,
    }
}

/// Is `item` a module that clippy's build here leaves out, by its target or by a feature that is known to be off (#42)? clippy doesn't
/// see it then. One that isn't known to be left out is a module like any other, and says nothing (#166).
fn a_module_left_out_here(item: &ast::Item, config: &Config) -> bool {
    let (on, target) = (&config.features, config.build_target.as_deref());
    let by_the_target =
        |cfg: String| crate::cfg::a_target_decides(&cfg, on) && crate::cfg::holds_here(&cfg, true, on, target) == Some(false);
    matches!(item, ast::Item::Module(_))
        && (left_out_here(item, config)
            || own_attrs(item.syntax()).filter_map(|a| a.strip_prefix("cfg(")?.strip_suffix(')').map(str::to_string)).any(by_the_target))
}

/// Has `item` an attribute beside one? That makes it a test module, so that another has to leave it out.
fn has_more_attributes(item: &ast::Item) -> bool {
    // The green tree says so without a node made.
    leading(item.syntax()).filter(|kind| *kind == SyntaxKind::ATTR).nth(1).is_some()
}

/// Is `item` a test module before the one that clippy's build here has first, which that build leaves out?
fn is_passed_over(item: &ast::Item, config: &Config) -> bool {
    has_more_attributes(item)
        && is_test_module(item, config) == Some(true)
        && !left_out(item, &config.features)
        && a_module_left_out_here(item, config)
}

/// Is a module after `test_module`, or a test module before it, one that [`check`] passed over because the build here leaves it out? The
/// finding is only one then where the build here is known to have the test module.
pub(super) fn passes_over_a_module(test_module: &SyntaxNode, config: &Config) -> bool {
    let mut after = test_module.siblings(Direction::Next).skip(1).filter_map(ast::Item::cast);
    let mut before = test_module.siblings(Direction::Prev).skip(1).filter_map(ast::Item::cast);
    after.any(|i| !left_out(&i, &config.features) && a_module_left_out_here(&i, config)) || before.any(|i| is_passed_over(&i, config))
}

/// The `calls` whose neighbours are in the module that `test_module` is in, innermost first. Each of `calls` is in what the one before it writes, and the
/// last one writes `test_module`. Past a module that one of them writes around the next there is nothing of those.
pub(crate) fn calls_in_its_module<'a>(test_module: &SyntaxNode, calls: &'a [SyntaxNode]) -> impl Iterator<Item = &'a SyntaxNode> + use<'a> {
    let is_in_a_module = |node: &SyntaxNode| node.ancestors().skip(1).any(|n| n.kind() == SyntaxKind::MODULE);
    let mut is_past_it = is_in_a_module(test_module);
    calls.iter().rev().take_while(move |call| !std::mem::replace(&mut is_past_it, is_in_a_module(call)))
}

/// The items after `test_module` in its list that are there in clippy's build here, where [`check`] has a finding on it.
pub(crate) fn items_after(test_module: &SyntaxNode, config: &Config) -> impl Iterator<Item = SyntaxNode> {
    let after = crate::work::counted(test_module.siblings(Direction::Next).skip(1)).filter_map(ast::Item::cast);
    // The modules among them are left out, or there is no finding.
    let is_there =
        |item: &ast::Item| !matches!(item, ast::Item::Module(_)) && !left_out(item, &config.features) && !left_out_here(item, config);
    after.filter(is_there).map(|item| item.syntax().clone())
}

/// May what is around one of `calls`, each in what the one before it writes, take the finding on `test_module` away? That may be a test module before
/// it, or an item after it that makes clippy say nothing: any but one without an attribute that is neither a module nor a macro's.
pub(super) fn depends_on_what_is_around(test_module: &SyntaxNode, calls: &[SyntaxNode]) -> bool {
    let is_plain = |item: &ast::Item| match item {
        ast::Item::Module(_) | ast::Item::MacroCall(_) | ast::Item::ExternBlock(_) => false,
        _ => own_attrs(item.syntax()).next().is_none(),
    };
    let may_be_one =
        |item: &ast::Item| matches!(item, ast::Item::Module(m) if m.item_list().is_some() && own_attrs(item.syntax()).next().is_some());
    calls_in_its_module(test_module, calls).any(|call| {
        let mut after = crate::work::counted(call.siblings(Direction::Next).skip(1)).filter_map(ast::Item::cast);
        let mut before = crate::work::counted(call.siblings(Direction::Prev).skip(1)).filter_map(ast::Item::cast);
        !after.all(|i| is_plain(&i)) || before.any(|i| may_be_one(&i))
    })
}

/// Is `item` known to be in clippy's build with `cfg(test)` here, as far as its own attributes say?
fn is_here(item: &ast::Item, config: &Config) -> bool {
    let attrs: Vec<String> = own_attrs(item.syntax()).collect();
    surely_has(attrs.iter().map(String::as_str), &config.features, config.build_target.as_deref())
}

/// Is `item` not in a build that has `cfg(test)` and the features `on`?
fn left_out(item: &ast::Item, on: &Features) -> bool {
    own_attrs(item.syntax())
        .filter_map(|a| a.strip_prefix("cfg(")?.strip_suffix(')').map(str::to_string))
        .any(|cfg| !may_have(&cfg, true, on))
}

/// Is `item` known to be left out of the build with `cfg(test)` here, in a run that checks only what is built?
fn left_out_here(item: &ast::Item, config: &Config) -> bool {
    let attrs: Vec<String> = own_attrs(item.syntax()).collect();
    config.leaves_out(true, attrs.iter().map(String::as_str))
}

/// Is the lint allowed (or expected) at `item`, by what is around it in its file? clippy takes the lint to be
/// allowed when it is at any of the items after the test module.
fn allowed(item: &ast::Item, config: &Config) -> bool {
    let chain: Vec<SyntaxNode> = item.syntax().ancestors().collect();
    let attrs: Vec<String> = chain.iter().rev().flat_map(own_attrs).collect();
    let cfgs: Vec<&str> = attrs.iter().filter_map(|a| crate::source::predicate(a)).collect();
    config.level_at(Lint::ItemsAfterTestModule, true, &cfgs, attrs.iter().map(String::as_str)) == Level::Allow
}

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use crate::Lint;

    fn at(text: &str) -> Vec<(u32, u32)> {
        places(Lint::ItemsAfterTestModule, text)
    }

    #[test]
    fn an_item_after_the_inline_test_module_is_a_finding_at_the_module() {
        assert_eq!(at("fn a() {}\n#[cfg(test)]\nmod tests {}\nfn b() {}\n"), [(3, 1)]);
        assert_eq!(at("#[cfg(test)]\npub mod tests {}\nconst C: u8 = 1;\n"), [(2, 1)]);
        assert_eq!(at("#[cfg(test)]\nmod tests {}\n"), []);
        assert_eq!(at("#[cfg(test)]\nmod tests;\nfn b() {}\n"), []);
        assert_eq!(at("mod m {\n    fn a() {}\n    #[cfg(test)]\n    mod tests {}\n    use std::fmt;\n}\n"), [(4, 5)]);
    }

    #[test]
    fn a_module_or_a_macro_after_it_says_nothing() {
        assert_eq!(at("#[cfg(test)]\nmod tests {}\nmod other {}\nfn b() {}\n"), []);
        assert_eq!(at("#[cfg(test)]\nmod tests {}\nm!();\nfn b() {}\n"), []);
        assert_eq!(at("#[cfg(test)]\nmod tests {}\nmacro_rules! m { () => {} }\n"), [(2, 1)]);
        assert_eq!(at("#[cfg(test)]\nmod tests {}\n#[derive(Debug)]\nstruct S;\n"), []);
        assert_eq!(at("#[cfg(test)]\nmod tests {}\n#[test]\nfn t() {}\n"), []);
        assert_eq!(at("#[cfg(test)]\nmod tests {}\n#[inline]\nfn t() {}\n"), [(2, 1)]);
        assert_eq!(at("#[cfg(test)]\nmod tests {}\n#[tokio::main]\nfn t() {}\n"), []);
        assert_eq!(at("#[cfg(test)]\nmod tests {}\nunsafe extern \"C\" { fn g(); }\n"), []);
        assert_eq!(at("#[cfg(test)]\nmod tests {}\nextern \"C\" { fn g(); }\n"), [(2, 1)]);
    }

    /// #166: clippy 1.100.1 reports `pub fn f` past a module that this target's build leaves out, and says nothing past one that it has.
    #[test]
    fn a_module_that_the_target_here_leaves_out_does_not_say_nothing() {
        let after = |attr: &str| at(&format!("#[cfg(test)]\nmod tests {{}}\n{attr}\nmod c {{}}\npub fn f() {{}}\n"));
        let (off, here) = if cfg!(windows) { ("unix", "windows") } else { ("windows", "unix") };
        for cfg in [off.to_string(), format!("not({here})"), "target_os = \"none\"".to_string()] {
            assert_eq!(after(&format!("#[cfg({cfg})]")), [(2, 1)], "{cfg}");
        }
        for cfg in [here.to_string(), format!("not({off})"), format!("target_os = \"{}\"", std::env::consts::OS)] {
            assert_eq!(after(&format!("#[cfg({cfg})]")), [], "{cfg}");
        }
        for attr in ["", "#[cfg(feature = \"a\")]", "#[cfg(debug_assertions)]"] {
            assert_eq!(after(attr), [], "{attr}");
        }
        assert_eq!(at(&format!("#[cfg(test)]\nmod tests {{}}\n#[cfg({off})]\nmod c {{}}\n")), []);
    }

    /// Past a module that is left out here there is a finding only where the build is known to have the test module, what holds it and an
    /// item after it: clippy 1.100.1 says nothing of the first ones, and reports the last ones (`cargo clippy --all-targets`, 2026-12-23).
    #[test]
    fn past_a_module_that_is_left_out_the_rest_has_to_be_here() {
        let (off, here) = if cfg!(windows) { ("unix", "windows") } else { ("windows", "unix") };
        let (gone, stays) = (format!("#[cfg({off})]"), format!("#[cfg({here})]"));
        let tests = "#[cfg(test)]\nmod tests {}\n";
        for (what, text) in [
            ("the item", format!("{tests}{gone}\nmod c {{}}\n{gone}\npub fn f() {{}}\n")),
            ("the import", format!("{tests}{gone}\nmod c {{}}\n{gone}\npub use c::*;\n")),
            ("the item, by a feature", format!("{tests}{gone}\nmod c {{}}\n#[cfg(feature = \"a\")]\npub fn f() {{}}\n")),
            ("the item, by a cfg_attr", format!("{tests}{gone}\nmod c {{}}\n#[cfg_attr({here}, cfg({off}))]\npub fn f() {{}}\n")),
            ("the test module", format!("{gone}\n{tests}{gone}\nmod c {{}}\npub fn f() {{}}\n")),
            ("what holds them", format!("{gone}\npub mod p {{\n{tests}{gone}\nmod c {{}}\npub fn f() {{}}\n}}\n")),
            ("what holds them, inside", format!("pub mod p {{\n#![cfg({off})]\n{tests}{gone}\nmod c {{}}\npub fn f() {{}}\n}}\n")),
            ("the file", format!("#![cfg({off})]\n{tests}{gone}\nmod c {{}}\npub fn f() {{}}\n")),
        ] {
            assert_eq!(at(&text), [], "{what}");
        }
        for (what, text, line) in [
            ("one item of two", format!("{tests}{gone}\nmod c {{}}\n{gone}\npub fn f() {{}}\npub fn g() {{}}\n"), 2),
            ("an item for here", format!("{tests}{gone}\nmod c {{}}\n{stays}\npub fn f() {{}}\n"), 2),
            ("all for here", format!("{stays}\npub mod p {{\n{stays}\n{tests}{gone}\nmod c {{}}\npub fn f() {{}}\n}}\n"), 5),
        ] {
            assert_eq!(at(&text), [(line, 1)], "{what}");
        }
    }

    #[test]
    fn a_cfg_attr_that_gives_what_stays_says_nothing_of_items() {
        let after = |attr: &str| at(&format!("#[cfg(test)]\nmod tests {{}}\n{attr}\npub fn f() {{}}\n"));
        assert_eq!(after("#[cfg_attr(test, allow(clippy::byte_char_slices))]"), [(2, 1)]);
        assert_eq!(after("#[cfg_attr(any(test, windows), warn(clippy::complexity))]"), [(2, 1)]);
        assert_eq!(after("#[cfg_attr(test, inline, allow(dead_code))]"), [(2, 1)]);
        assert_eq!(after("#[cfg_attr(unix, cfg_attr(test, allow(dead_code)))]"), [(2, 1)]);
        assert_eq!(after("#[cfg_attr(test, allow(dead_code), instrument)]"), []);
        assert_eq!(after("#[cfg_attr(not(test), instrument)]"), [(2, 1)]);
        assert_eq!(after("#[cfg_attr(not(test), inline)]"), [(2, 1)]);
    }

    /// What std's derives and tests write in a build with `cfg(test)` is of the expansion, as a plain `#[derive]` is: clippy
    /// 1.100.1 says nothing of any of these (`cargo clippy --all-targets`, 2026-12-21), and reports those under `not(test)`.
    #[test]
    fn a_cfg_attr_that_gives_a_derive_or_a_test_with_tests_says_nothing() {
        let after = |attr: &str, item: &str| at(&format!("#[cfg(test)]\nmod tests {{}}\n{attr}\n{item}\n"));
        assert_eq!(after("#[cfg_attr(test, derive(Debug))]", "pub struct S;"), []);
        assert_eq!(after("#[cfg_attr(test, derive(Clone, Copy))]", "pub struct S;"), []);
        assert_eq!(after("#[cfg_attr(test, derive(PartialEq))]", "pub enum E { A }"), []);
        assert_eq!(after("#[cfg_attr(test, derive(serde::Serialize))]", "pub struct S;"), []);
        assert_eq!(after("#[cfg_attr(any(test, unix), derive(Debug))]", "pub struct S;"), []);
        assert_eq!(after("#[cfg_attr(all(test, unix), derive(Debug))]", "pub struct S;"), []);
        assert_eq!(after("#[cfg_attr(unix, cfg_attr(test, derive(Debug)))]", "pub struct S;"), []);
        assert_eq!(after("#[cfg_attr(test, allow(dead_code), derive(Debug))]", "pub struct S;"), []);
        assert_eq!(after("#[cfg_attr(test, test)]", "fn t() {}"), []);
        // clippy says nothing where the target gives the derive, and reports the module elsewhere.
        let (here, off) = if cfg!(windows) { ("windows", "unix") } else { ("unix", "windows") };
        assert_eq!(after(&format!("#[cfg_attr({here}, derive(Debug))]"), "pub struct S;"), []);
        assert_eq!(after(&format!("#[cfg_attr({off}, derive(Debug))]"), "pub struct S;"), [(2, 1)]);
        assert_eq!(after("#[cfg_attr(not(test), derive(Debug))]", "pub struct S;"), [(2, 1)]);
        assert_eq!(after("#[cfg_attr(not(test), test)]", "fn t() {}"), [(2, 1)]);
    }

    /// clippy 1.100.1 says nothing where a feature that is on gives the derive, and reports the module where it is off (`cargo clippy
    /// --all-targets`, for Linux and for Windows, 2026-12-25).
    #[test]
    fn a_cfg_attr_under_a_feature_gives_a_derive_where_the_feature_is_on() {
        use crate::{Config, lint_source};
        let mut config = Config::default();
        config.features.insert("on".into());
        let after = |when: &str| {
            let text = format!("#[cfg(test)]\nmod tests {{}}\n#[cfg_attr({when}, derive(Debug))]\npub struct S;\n");
            lint_source(&text, &config).iter().any(|f| f.lint == Lint::ItemsAfterTestModule)
        };
        for when in ["feature = \"on\"", "any(not(test), feature = \"on\")", "all(test, feature = \"on\")", "not(feature = \"off\")"] {
            assert!(!after(when), "{when}");
        }
        for when in ["feature = \"off\"", "any(not(test), feature = \"off\")", "all(test, feature = \"off\")", "not(feature = \"on\")"] {
            assert!(after(when), "{when}");
        }
    }

    /// clippy 1.100.1 reports the first test module that the build has (`cargo clippy --all-targets`, 2027-01-01).
    #[test]
    fn a_test_module_that_is_left_out_here_is_not_the_first() {
        let (off, here) = if cfg!(windows) { ("unix", "windows") } else { ("windows", "unix") };
        let gone = format!("#[cfg({off})]\n#[cfg(test)]\nmod a {{}}\n");
        let tests = "#[cfg(test)]\nmod b {}\n";
        assert_eq!(at(&format!("{gone}{tests}fn f() {{}}\n")), [(5, 1)]);
        assert_eq!(at(&format!("{gone}{gone}{tests}fn f() {{}}\n")), [(8, 1)]);
        assert_eq!(at(&format!("#[cfg(any())]\n#[cfg(test)]\nmod a {{}}\n{tests}fn f() {{}}\n")), [(5, 1)]);
        // One that is here is, and the other is a module after it.
        assert_eq!(at(&format!("#[cfg({here})]\n#[cfg(test)]\nmod a {{}}\n{tests}fn f() {{}}\n")), []);
        assert_eq!(at(&format!("{gone}{tests}")), []);
        assert_eq!(at(&format!("{gone}{tests}#[cfg({off})]\nfn f() {{}}\n")), []);
        assert_eq!(at(&format!("{gone}{tests}mod c {{}}\nfn f() {{}}\n")), []);
    }

    /// clippy 1.100.1 has the attribute that a `cfg_attr` gives (`cargo clippy --all-targets`, 2026-12-31).
    #[test]
    fn a_cfg_attr_may_give_the_cfg_of_a_test_module() {
        let (off, here) = if cfg!(windows) { ("unix", "windows") } else { ("windows", "unix") };
        let first = |attr: &str| at(&format!("{attr}\nmod tests {{}}\nfn b() {{}}\n"));
        assert_eq!(first(&format!("#[cfg_attr({here}, cfg(test))]")), [(2, 1)]);
        assert_eq!(first(&format!("#[cfg_attr({here}, cfg_attr(test, cfg(test)))]")), [(2, 1)]);
        assert_eq!(first(&format!("#[cfg_attr({off}, cfg(test))]")), []);
        assert_eq!(first("#[cfg_attr(feature = \"a\", cfg(test))]"), []);
        // The second module is an item after the first, where that is a test module.
        let second = |attr: &str| at(&format!("{attr}\nmod a {{}}\n#[cfg(test)]\nmod b {{}}\nfn c() {{}}\n"));
        assert_eq!(second(&format!("#[cfg_attr({here}, cfg(test))]")), []);
        assert_eq!(second("#[cfg_attr(target_feature = \"neon\", cfg(test))]"), []);
        assert_eq!(second(&format!("#[cfg_attr({off}, cfg(test))]")), [(4, 1)]);
    }

    #[test]
    fn only_a_plain_cfg_test_is_a_test_module() {
        assert_eq!(at("#[cfg(all(test, unix))]\nmod tests {}\nfn b() {}\n"), []);
        assert_eq!(at("#[cfg(not(test))]\nmod tests {}\nfn b() {}\n"), []);
        assert_eq!(at("#[test]\nmod tests {}\nfn b() {}\n"), []);
    }

    #[test]
    fn what_a_build_with_tests_has_not_is_not_after() {
        assert_eq!(at("#[cfg(test)]\nmod tests {}\n#[cfg(not(test))]\nfn b() {}\n"), []);
        assert_eq!(at("#[cfg(test)]\nmod tests {}\n#[cfg(test)]\nfn b() {}\n"), [(2, 1)]);
        assert_eq!(at("#[cfg(test)]\nmod tests {}\n#[cfg(feature = \"a\")]\nfn b() {}\n"), [(2, 1)]);
    }

    #[test]
    fn an_allow_on_the_module_or_on_an_item_after_it_silences_it() {
        assert_eq!(at("#[allow(clippy::items_after_test_module)]\n#[cfg(test)]\nmod tests {}\nfn b() {}\n"), []);
        assert_eq!(at("#[cfg(test)]\nmod tests {}\nfn a() {}\n#[allow(clippy::style)]\nfn b() {}\n"), []);
        assert_eq!(at("#![allow(clippy::items_after_test_module)]\n#[cfg(test)]\nmod tests {}\nfn b() {}\n"), []);
        assert_eq!(at("#[cfg(test)]\nmod tests {}\n#[expect(clippy::items_after_test_module)]\nfn b() {}\n"), []);
    }
}
