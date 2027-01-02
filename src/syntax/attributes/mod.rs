//! The lints on attributes: `blanket_clippy_restriction_lints`, `deprecated_cfg_attr`, `deprecated_clippy_cfg_attr`,
//! `deprecated_semver`, `duplicated_attributes`, `inline_fn_without_body`, `mixed_attributes_style`, `non_minimal_cfg`,
//! `repr_packed_without_abi`, `unnecessary_clippy_cfg` and `useless_attribute`.
//!
//! Four of them look before macros are expanded, at each attribute as it is written ([`cfg_attrs`]). The others look at
//! the list of attributes of one node after expansion ([`list`]).

mod cfg_attrs;
mod item_attrs;
mod lint_attrs;
pub(super) mod list;
mod lists;
pub(super) mod meta;

pub(crate) use lint_attrs::place_of_a_useless_one;
pub(crate) use lists::levels_of_file;

use super::docs;
use crate::work::metered;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, TextSize};
use std::borrow::Cow;

/// What a lint found: which, where, and what it says.
type Found = (Lint, TextSize, Cow<'static, str>);

/// The kinds of node that [`check`] is for: an attribute, and what may have some that a macro's call doesn't take with it.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    let is_macro = matches!(kind, K::MACRO_CALL | K::MACRO_EXPR | K::MACRO_STMTS | K::MACRO_ITEMS | K::MACRO_PAT | K::MACRO_TYPE);
    kind == K::ATTR || (!is_macro && (ast::AnyHasAttrs::can_cast(kind) || is_item_kind(kind)))
}

/// Run the lints on attributes on `node`: on it, if it is an attribute, and on the list of those that it has. `report` gets the
/// item with the attributes, and last the `cfg` that the finding is under, when it is in only one of the two builds. `within` says that `node` is of what a
/// macro writes.
pub(super) fn check(node: &SyntaxNode, config: &Config, within: bool, report: &mut dyn FnMut(&SyntaxNode, Found, Option<&'static str>)) {
    use SyntaxKind as K;
    match node.kind() {
        K::ATTR => {
            if let (Some(attr), Some(owner)) = (ast::Attr::cast(node.clone()), node.parent()) {
                cfg_attrs::check(&meta::Attr::of(&attr), &owner, config, &mut |lint, owner, at, message| {
                    report(owner, (lint, at, message), None);
                });
            }
        }
        // The attributes of a call are gone with it.
        K::MACRO_CALL | K::MACRO_EXPR | K::MACRO_STMTS | K::MACRO_ITEMS | K::MACRO_PAT | K::MACRO_TYPE => {}
        _ => {
            let list = list::of(node, &config.features);
            let is_item = is_item(node);
            if list.entries.is_empty() && !is_item {
                return;
            }
            // What a `cfg_attr` for a feature or a target gives counts where the run here has it.
            if !list.by_build && list.undecided.is_empty() {
                for found in of_list(&list, node, config, within) {
                    report(node, found, None);
                }
                return;
            }
            let [plain, test] = [false, true].map(|test| {
                let found = of_list(&list::here(node, test, config), node, config, within);
                // Of code that no build here has, which a run may ask for, what such a `cfg_attr` gives can't be told.
                if found.is_empty() || !crate::source::is_off(node, test, config) {
                    return found;
                }
                of_list(&list::in_build(node, test, &config.features), node, config, within)
            });
            for found in &plain {
                report(node, found.clone(), (!test.contains(found)).then_some("cfg(not(test))"));
            }
            for found in test.into_iter().filter(|f| !plain.contains(f)) {
                report(node, found, Some("cfg(test)"));
            }
        }
    }
}

/// What the lints find on the attributes of `node`, which are in `list`.
fn of_list(list: &list::List, node: &SyntaxNode, config: &Config, within: bool) -> Vec<Found> {
    use SyntaxKind as K;
    let mut found: Vec<Found> = Vec::new();
    let mut collect = |lint: Lint, _: &SyntaxNode, at: TextSize, message: Cow<'static, str>| {
        crate::work::found(lint);
        found.push((lint, at, message));
    };
    let is_item = is_item(node);
    if is_item {
        metered("docs", || docs::four_slashes(node, list, &mut collect));
    }
    if !list.entries.is_empty() {
        lint_attrs::check(list, node, &mut collect);
        lists::duplicated(list, node, &mut collect);
        metered("docs", || docs::check(list, node, &mut collect));
        if is_item {
            lists::mixed(list, node, &mut collect);
        }
    }
    match node.kind() {
        K::USE => lint_attrs::useless(list, node, (true, within), &mut collect),
        K::EXTERN_CRATE => lint_attrs::useless(list, node, (false, within), &mut collect),
        K::STRUCT | K::ENUM | K::UNION => item_attrs::repr_packed(list, node, config, &mut collect),
        K::FN => item_attrs::inline_without_body(list, node, &mut collect),
        _ => {}
    }
    // These come after macros and `cfg`s are expanded: what a `cfg` takes away has no finding.
    if !found.is_empty() && (list.removed || list::is_removed(node, &config.features)) {
        found.clear();
    }
    found
}

/// Whether the Rust version that the crate says it needs, at `node`, is before 1.`minor`: the nearest
/// `#![clippy::msrv = ".."]`, or else the crate's `msrv` or `rust-version`.
fn msrv_before(node: &SyntaxNode, config: &Config, minor: u32) -> bool {
    let nearest = node
        .ancestors()
        .find_map(|n| crate::source::own_attrs(&n).filter_map(|a| a.strip_prefix("clippy::msrv=").map(str::to_string)).last());
    match nearest {
        Some(version) => crate::config::is_before(version.trim_matches('"'), minor),
        None => config.msrv_before(minor),
    }
}

/// An item of a module or a block: `check_item`'s, and not an associated or a foreign item's.
fn is_item(node: &SyntaxNode) -> bool {
    is_item_kind(node.kind())
        && !node.parent().is_some_and(|p| matches!(p.kind(), SyntaxKind::ASSOC_ITEM_LIST | SyntaxKind::EXTERN_ITEM_LIST))
}

/// The kinds of an item, in a list of a module's or of another item's.
pub(super) fn is_item_kind(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(
        kind,
        K::CONST
            | K::ENUM
            | K::EXTERN_BLOCK
            | K::EXTERN_CRATE
            | K::FN
            | K::IMPL
            | K::MACRO_DEF
            | K::MACRO_RULES
            | K::MODULE
            | K::STATIC
            | K::STRUCT
            | K::TRAIT
            | K::TYPE_ALIAS
            | K::UNION
            | K::USE
    )
}

/// What the fixtures can't hold, since the crate they are in doesn't compile with it, or has no proc macro.
#[cfg(test)]
mod tests {
    use crate::Lint;
    use crate::syntax::tests::places;

    #[test]
    fn a_derive_is_gone_and_an_attribute_macro_leaves_the_item_alone() {
        // clippy 1.100.1: the line of the first attribute that is left, which is not the derive's.
        let derived = "#[derive(Debug)]\n#[allow(unused)]\nstruct S;\nfn f() {}\n";
        assert_eq!(places(Lint::MixedAttributesStyle, derived), []);
        let first = "#[test]\n#[allow(unused)]\nfn f() {\n    #![allow(dead_code)]\n}\n";
        assert_eq!(places(Lint::MixedAttributesStyle, first), [(2, 1)]);
        // An attribute that may be a macro may have rewritten the item.
        let unknown = "#[tokio::main]\n#[allow(unused)]\nfn f() {\n    #![allow(dead_code)]\n}\n";
        assert_eq!(places(Lint::MixedAttributesStyle, unknown), []);
        assert_eq!(places(Lint::DuplicatedAttributes, "#[serde(skip)]\n#[serde(skip)]\nstruct S;\n"), []);
    }

    #[test]
    fn a_lint_that_clippy_takes_for_a_use_s_own_ends_the_check() {
        let useless = |attrs: &str| places(Lint::UselessAttribute, &format!("{attrs}\nuse std::io;\n")).len();
        assert_eq!(useless("#[allow(foo)]"), 1);
        assert_eq!(useless("#[allow(unused)]\n#[allow(foo)]"), 0);
        assert_eq!(useless("#[allow(foo)]\n#[allow(unused)]"), 1);
        assert_eq!(useless("#[allow(a::b::c)]"), 0);
        assert_eq!(useless("#[allow(rustc::foo)]"), 0);
        assert_eq!(useless("#[allow(::foo)]"), 0);
        assert_eq!(useless("#[allow(\"x\")]"), 0);
        assert_eq!(useless("#[allow(foo = \"x\")]"), 1);
        assert_eq!(useless("#[allow(clippy::unused_trait_names)]"), 0);
        assert_eq!(useless("#[allow(clippy::allow_attributes)]"), 0);
        assert_eq!(useless("#[allow(clippy::todo)]"), 1);
        let crate_ = |attrs: &str| places(Lint::UselessAttribute, &format!("{attrs}\nextern crate alloc;\n")).len();
        assert_eq!(crate_("#[macro_use]\n#[allow(unused_imports)]"), 0);
        assert_eq!(crate_("#[allow(unused_imports)]"), 1);
        assert_eq!(crate_("#[allow(unused_extern_crates)]"), 0);
        assert_eq!(crate_("#[allow(unused_imports, unused_extern_crates)]"), 0);
        // The first line of the attribute, from its first character that isn't whitespace, where it is on that line.
        assert_eq!(places(Lint::UselessAttribute, "fn f() {\n    let a = 1; #[allow(foo)]\n    use std::io;\n}\n"), [(2, 5)]);
        assert_eq!(places(Lint::UselessAttribute, "#[cfg_attr(\n    clippy,\n    allow(foo)\n)]\nuse std::io;\n"), []);
    }

    #[test]
    fn a_cfg_that_a_clippy_run_settles_decides() {
        let found = |text: &str| places(Lint::DuplicatedAttributes, text).len();
        let twice = "#[allow(dead_code)]\n#[allow(dead_code)]\nfn f() {}\n";
        assert_eq!(found(twice), 1);
        assert_eq!(found(&format!("#[cfg(any())]\n{twice}")), 0);
        assert_eq!(found(&format!("#[cfg(clippy)]\n{twice}")), 1);
        assert_eq!(found(&format!("#[cfg(any())]\nmod m {{\n{twice}}}\n")), 0);
        // What a feature or a target says is not known: the item is taken to be there, and its `cfg_attr` not to have given anything.
        assert_eq!(found(&format!("#[cfg(feature = \"a\")]\n{twice}")), 1);
        assert_eq!(found("#[allow(dead_code)]\n#[cfg_attr(feature = \"a\", allow(dead_code))]\nfn f() {}\n"), 0);
        assert_eq!(found("#[allow(dead_code)]\n#[cfg_attr(clippy, allow(dead_code))]\nfn f() {}\n"), 1);
    }

    /// #42: what clippy 1.100.1 reports for a library with `--all-targets` (2026-12-23).
    #[test]
    fn a_cfg_attr_that_asks_for_test_gives_its_attributes_in_one_of_the_builds() {
        let duplicated = |text: &str| places(Lint::DuplicatedAttributes, &format!("{text}fn f() {{}}\n"));
        assert_eq!(duplicated("#[allow(dead_code)]\n#[cfg_attr(test, allow(dead_code))]\n"), [(2, 24)]);
        assert_eq!(duplicated("#[cfg_attr(not(test), allow(dead_code))]\n#[cfg_attr(test, allow(dead_code))]\n"), []);
        assert_eq!(duplicated("#[allow(dead_code)]\n#[cfg_attr(all(test, feature = \"a\"), allow(dead_code))]\n"), []);
        // The one build has the first two, the other the last two.
        let both = "#[cfg_attr(test, allow(dead_code))]\n#[allow(dead_code)]\n#[cfg_attr(not(test), allow(dead_code))]\n";
        assert_eq!(duplicated(both), [(2, 9), (3, 29)]);
        assert_eq!(places(Lint::BlanketClippyRestrictionLints, "#[cfg_attr(test, warn(clippy::restriction))]\nstruct Named;\n"), [(1, 23)]);
        let useless = |attrs: &str| places(Lint::UselessAttribute, &format!("{attrs}\nuse std::io;\n"));
        assert_eq!(useless("#[cfg_attr(test, allow(foo))]"), [(1, 1)]);
        // An `allow` that a `use` may have ends the check, in the builds that have it.
        assert_eq!(useless("#[cfg_attr(test, allow(unused))]\n#[allow(foo)]"), [(2, 1)]);
        assert_eq!(useless("#[cfg_attr(test, allow(unused))]\n#[cfg_attr(not(test), allow(unused))]\n#[allow(foo)]"), []);
    }

    /// #42: what clippy 1.100.1 reports where the predicate holds is nothing (2026-12-30).
    #[test]
    fn an_attribute_that_may_be_there_leaves_nothing_sure() {
        let useless = |attrs: &str| places(Lint::UselessAttribute, &format!("{attrs}\nuse std::io;\n"));
        assert_eq!(useless("#[cfg_attr(debug_assertions, deny(dead_code))]\n#[allow(foo)]"), []);
        assert_eq!(useless("#[cfg_attr(debug_assertions, cfg_attr(overflow_checks, inline, expect(unused)))]\n#[allow(foo)]"), []);
        // Only what comes after it, and only if it may be there and ends the check.
        assert_eq!(useless("#[allow(foo)]\n#[cfg_attr(debug_assertions, deny(dead_code))]"), [(1, 1)]);
        assert_eq!(useless("#[cfg_attr(debug_assertions, deny(bar))]\n#[allow(foo)]"), [(2, 1)]);
        assert_eq!(useless("#[cfg_attr(debug_assertions, cfg_attr(any(), allow(unused)))]\n#[allow(foo)]"), [(2, 1)]);
        assert_eq!(useless("#[cfg_attr(all(test, debug_assertions), allow(unused))]\n#[allow(foo)]"), [(2, 1)]);
        let crate_ = |attrs: &str| places(Lint::UselessAttribute, &format!("{attrs}\nextern crate alloc;\n")).len();
        assert_eq!(crate_("#[allow(unused_imports)]\n#[cfg_attr(debug_assertions, macro_use)]"), 0);
        assert_eq!(crate_("#[cfg_attr(debug_assertions, allow(unused_extern_crates))]\n#[allow(foo)]"), 0);
        let packed = |attrs: &str| places(Lint::ReprPackedWithoutAbi, &format!("{attrs}\nstruct S(u8);\n")).len();
        assert_eq!(packed("#[repr(packed)]\n#[cfg_attr(debug_assertions, repr(C))]"), 0);
        assert_eq!(packed("#[cfg_attr(debug_assertions, repr(Rust))]\n#[repr(packed)]"), 0);
        assert_eq!(packed("#[repr(packed)]\n#[cfg_attr(debug_assertions, derive(Debug))]"), 1);
        assert_eq!(packed("#[repr(packed)]\n#[cfg_attr(all(test, debug_assertions), repr(C))]"), 1);
        assert_eq!(packed("#[cfg_attr(debug_assertions, repr(packed))]"), 0);
    }

    /// #42: `tests/props/vs_clippy.rs` compares the same with clippy, but for code that no build here has.
    #[test]
    fn an_attribute_that_the_run_here_is_known_to_have_counts() {
        let here = "not(target_os = \"none\")";
        let useless = |attrs: &str| places(Lint::UselessAttribute, &format!("{attrs}\nuse std::io;\n"));
        assert_eq!(useless(&format!("#[cfg_attr({here}, allow(foo))]")), [(1, 1)]);
        assert_eq!(useless(&format!("#[cfg_attr({here}, deny(dead_code))]\n#[allow(foo)]")), []);
        assert_eq!(useless(&format!("#[cfg_attr(not({here}), deny(dead_code))]\n#[allow(foo)]")), [(2, 1)]);
        let duplicated = |text: &str| places(Lint::DuplicatedAttributes, text).len();
        assert_eq!(duplicated(&format!("#[allow(dead_code)]\n#[cfg_attr({here}, allow(dead_code))]\nfn f() {{}}\n")), 1);
        assert_eq!(duplicated(&format!("#[allow(dead_code)]\n#[cfg_attr(not({here}), allow(dead_code))]\nfn f() {{}}\n")), 0);
        // What no build here has is looked at when a run asks for it, and then what this run would say of a `cfg_attr` counts for nothing.
        let off = |given: &str| {
            format!("#[cfg(not({here}))]\nmod m {{\n#[cfg_attr({given}, allow(dead_code))]\n#[allow(foo)]\nuse std::io;\n}}\n")
        };
        assert_eq!(places(Lint::UselessAttribute, &off(&format!("not({here})"))), []);
        let twice = format!("#[cfg(not({here}))]\nmod m {{\n#[allow(dead_code)]\n#[cfg_attr({here}, allow(dead_code))]\nfn f() {{}}\n}}\n");
        assert_eq!(duplicated(&twice), 0);
        // One in both builds, which differ in another.
        let both =
            format!("#[cfg_attr({here}, allow(dead_code))]\n#[cfg_attr(test, allow(dead_code))]\n#[allow(dead_code)]\nfn f() {{}}\n");
        assert_eq!(places(Lint::DuplicatedAttributes, &both), [(2, 24), (3, 9)]);
    }

    #[test]
    fn a_meta_item_is_read_however_deep_it_is() {
        let deep = |n: usize| format!("#[cfg({}unix{})]\nfn f() {{}}\n", "all(".repeat(n), ")".repeat(n));
        assert_eq!(places(Lint::NonMinimalCfg, &deep(10)).len(), 10);
        assert_eq!(places(Lint::NonMinimalCfg, &deep(300)).len(), 300);
    }

    #[test]
    fn a_version_is_what_the_semver_crate_reads() {
        let bad = |since: &str| places(Lint::DeprecatedSemver, &format!("#[deprecated(since = \"{since}\")]\nfn f() {{}}\n")).len();
        for good in
            ["0.0.0", "1.2.3", "10.20.30", "1.2.3-alpha.1", "1.2.3-0a", "1.2.3+001", "1.2.3-x-y+a-b.c", "TBD", "CURRENT_RUSTC_VERSION"]
        {
            assert_eq!(bad(good), 0, "{good}");
        }
        for wrong in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "01.2.3",
            "1.2.03",
            "1.2.3-",
            "1.2.3-01",
            "1.2.3+",
            "1.2.3-a..b",
            "1.2.3 ",
            "v1.2.3",
            "99999999999999999999.0.0",
            "1.2.3-é",
        ] {
            assert_eq!(bad(wrong), 1, "{wrong}");
        }
        assert_eq!(places(Lint::DeprecatedSemver, "#[deprecated(since = 1)]\nfn f() {}\n").len(), 1);
    }
}
