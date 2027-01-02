//! `lint_tree` on a small workspace: which levels each package gets, what is skipped, what the
//! cache answers.

use nagz::{Cache, Config, Level, Lint, lint_tree};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// A directory under the system temp directory, removed on drop. Its name starts with the
/// prefix the repository's leak check looks for.
struct Dir(PathBuf);

impl Dir {
    #[expect(clippy::disallowed_methods, reason = "the one place these tests' temp directory comes from")]
    fn new() -> Dir {
        static N: AtomicU32 = AtomicU32::new(0);
        let name = format!("nagz-test-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).expect("a temp directory");
        Dir(path)
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.0.join(rel);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
        std::fs::write(path, text).expect("a file");
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const ROOT: &str = "[workspace]\nmembers = [\"a\", \"b\"]\nexclude = [\"skipped\"]\n[workspace.lints.clippy]\nunwrap_used = \"warn\"\ndbg_macro = \"deny\"\n";
const UNWRAP: &str = "pub fn f(o: Option<u8>) -> u8 { o.unwrap() }\n";

fn workspace() -> Dir {
    let d = Dir::new();
    d.write("Cargo.toml", ROOT);
    d.write("a/Cargo.toml", "[package]\nname = \"a\"\n[lints]\nworkspace = true\n");
    d.write("a/src/lib.rs", &format!("#![cfg_attr(test, allow(clippy::unwrap_used))]\nmod t;\n{UNWRAP}"));
    d.write("a/src/t.rs", &format!("#[cfg(test)]\nmod tests {{\n{UNWRAP}}}\n"));
    d.write("a/tests/it.rs", UNWRAP);
    d.write("b/Cargo.toml", "[package]\nname = \"b\"\n[lints.clippy]\nunwrap_used = \"allow\"\n");
    d.write("b/src/lib.rs", UNWRAP);
    d.write("skipped/src/lib.rs", UNWRAP);
    d.write("other/Cargo.toml", "[package]\nname = \"c\"\n[workspace]\n");
    d.write("other/src/lib.rs", UNWRAP);
    d.write("target/debug/x.rs", UNWRAP);
    d
}

#[test]
fn each_package_gets_its_own_levels_and_other_workspaces_are_skipped() {
    let d = workspace();
    let report = lint_tree(d.path(), &Config::with_every_preview(), &mut Cache::default(), 2);
    let shown: Vec<_> = report.findings.iter().map(|(p, f)| (p.as_str(), f.lint, f.line)).collect();
    // As clippy 1.100.1 has it (2026-12-20): the root's cfg_attr allows a/src/t.rs, which is test code, and not a's
    // test, which is a crate of its own. b allows it, `skipped` is excluded, `other` is its own workspace and `target`
    // is never read.
    assert_eq!(shown, [("a/src/lib.rs", Lint::UnwrapUsed, 3), ("a/tests/it.rs", Lint::UnwrapUsed, 1)]);
    assert_eq!(report.files, 4);
}

#[test]
fn the_packages_of_another_workspace_are_left_alone_too() {
    let d = workspace();
    // A member of `other`, a package that `other` excludes, and one that is below no workspace's root but this one's.
    d.write("other/Cargo.toml", "[workspace]\nmembers = [\"in\"]\nexclude = [\"out\"]\n[workspace.lints.clippy]\nunwrap_used = \"warn\"\n");
    d.write("other/in/Cargo.toml", "[package]\nname = \"in\"\n[lints]\nworkspace = true\n");
    d.write("other/in/src/lib.rs", UNWRAP);
    d.write("other/out/Cargo.toml", "[package]\nname = \"out\"\n[lints.clippy]\nunwrap_used = \"warn\"\n");
    d.write("other/out/src/lib.rs", UNWRAP);
    d.write("other/out/src/used.rs", UNWRAP);
    d.write("loose/Cargo.toml", "[package]\nname = \"loose\"\n[lints.clippy]\nunwrap_used = \"warn\"\n");
    d.write("loose/src/lib.rs", UNWRAP);
    let report = lint_tree(d.path(), &Config::with_every_preview(), &mut Cache::default(), 2);
    let shown: Vec<_> = report.findings.iter().map(|(p, f)| (p.as_str(), f.line)).collect();
    assert_eq!(shown, [("a/src/lib.rs", 3), ("a/tests/it.rs", 1), ("loose/src/lib.rs", 1)]);
    // `in` takes its lints from `other`, which is right there: nothing to warn about.
    assert_eq!((report.warnings, report.refused), (vec![], vec![]));

    // A file in there that a member of this workspace loads is one of its crate.
    d.write("b/Cargo.toml", "[package]\nname = \"b\"\n[lints.clippy]\nunwrap_used = \"warn\"\n");
    d.write("b/src/lib.rs", "#[path = \"../../other/out/src/used.rs\"]\nmod used;\n");
    assert!(found(&d).contains(&("other/out/src/used.rs".to_string(), Lint::UnwrapUsed)));

    // A member of this workspace is linted wherever it is.
    d.write("Cargo.toml", &ROOT.replace("\"b\"]", "\"b\", \"other/out\"]"));
    assert!(found(&d).contains(&("other/out/src/lib.rs".to_string(), Lint::UnwrapUsed)));

    // As the root of its own run, each is linted.
    for (root, file) in [("other", "in/src/lib.rs"), ("other/out", "src/lib.rs")] {
        let report = lint_tree(&d.path().join(root), &Config::with_every_preview(), &mut Cache::default(), 2);
        assert!(report.findings.iter().any(|(p, _)| p == file), "{root}");
    }
}

#[test]
fn a_second_run_answers_every_file_from_the_cache_and_a_changed_file_alone_is_linted() {
    let d = workspace();
    let mut cache = Cache::default();
    let first = lint_tree(d.path(), &Config::with_every_preview(), &mut cache, 3);
    assert_eq!(first.hits, 0);
    let again = lint_tree(d.path(), &Config::with_every_preview(), &mut cache, 1);
    assert_eq!((again.hits, again.files), (4, 4));
    assert_eq!(again.findings, first.findings);
    d.write("a/src/lib.rs", &format!("#![cfg_attr(test, allow(clippy::unwrap_used))]\nmod t;\n{UNWRAP}pub fn g() {{ dbg!(1); }}\n"));
    let changed = lint_tree(d.path(), &Config::with_every_preview(), &mut cache, 1);
    assert_eq!(changed.hits, 3);
    assert_eq!(changed.findings.len(), 3);
}

#[test]
fn a_change_to_the_crate_root_s_allows_lints_the_crate_again() {
    let d = workspace();
    let mut cache = Cache::default();
    let _ = lint_tree(d.path(), &Config::with_every_preview(), &mut cache, 1);
    d.write("a/src/lib.rs", &format!("mod t;\n{UNWRAP}"));
    let again = lint_tree(d.path(), &Config::with_every_preview(), &mut cache, 1);
    // The root's allow was part of the answers of its crate's files, and not of b's file or of a's test, a crate of its own.
    assert_eq!(again.hits, 2);
    assert_eq!(again.findings.len(), 3);
}

/// A workspace of one package whose lints are `levels` (a `[workspace.lints.clippy]` body).
fn one_package(levels: &str) -> Dir {
    let d = Dir::new();
    d.write("Cargo.toml", &format!("[workspace]\nmembers = [\"a\"]\n[workspace.lints.clippy]\n{levels}"));
    d.write("a/Cargo.toml", "[package]\nname = \"a\"\n[lints]\nworkspace = true\n");
    d
}

fn found(d: &Dir) -> Vec<(String, Lint)> {
    let report = lint_tree(d.path(), &Config::with_every_preview(), &mut Cache::default(), 2);
    report.findings.into_iter().map(|(p, f)| (p, f.lint)).collect()
}

#[test]
fn an_allow_in_a_parent_file_covers_the_child_file_its_mod_declares() {
    let d = one_package("unwrap_used = \"warn\"\n");
    d.write("a/src/lib.rs", "mod parent;\n");
    // The shape of simee's broker/requirement/tests.rs and tests/ported.rs.
    d.write("a/src/parent.rs", "#![allow(clippy::unwrap_used)]\nmod child;\n");
    d.write("a/src/parent/child.rs", UNWRAP);
    d.write("a/src/other.rs", UNWRAP); // no mod reaches it: linted as before
    assert_eq!(found(&d), [("a/src/other.rs".to_string(), Lint::UnwrapUsed)]);
}

#[test]
fn a_path_attribute_and_an_inline_module_lead_to_the_file_and_hand_down_their_allows() {
    let d = one_package("unwrap_used = \"warn\"\n");
    d.write(
        "a/src/lib.rs",
        "#[allow(clippy::unwrap_used)]\n#[path = \"elsewhere/x.rs\"]\nmod x;\nmod outer {\n    #![allow(clippy::unwrap_used)]\n    mod inner;\n}\nmod plain;\n",
    );
    d.write("a/src/elsewhere/x.rs", UNWRAP);
    d.write("a/src/outer/inner.rs", UNWRAP);
    d.write("a/src/plain/mod.rs", UNWRAP);
    assert_eq!(found(&d), [("a/src/plain/mod.rs".to_string(), Lint::UnwrapUsed)]);
}

/// #42: what clippy 1.100.1 reports with `--all-targets` (2026-12-23). An integration test and a benchmark have only a build
/// with `cfg(test)`, and an example only one without.
#[test]
fn an_attribute_that_a_cfg_attr_gives_to_no_build_of_the_target_is_not_there() {
    let d = one_package("allow_attributes = \"warn\"\ninline_always = \"warn\"\n");
    let gives = |on: &str| format!("#[cfg_attr({on}, allow(clippy::todo), inline(always))]\npub fn f() -> u8 {{ 1 }}\n");
    let text = format!("{}{}", gives("not(test)"), gives("test").replace("f()", "g()"));
    let main = format!("{text}fn main() {{}}\n");
    for file in ["a/src/lib.rs", "a/tests/t.rs", "a/benches/b.rs"] {
        d.write(file, &text);
    }
    d.write("a/examples/e.rs", &main);
    d.write("a/src/bin/b.rs", &main);
    // A module of the test, and one that both a test and an example have.
    d.write("a/tests/m/main.rs", "mod only;\n#[path = \"../../shared.rs\"]\nmod shared;\n");
    d.write("a/tests/m/only.rs", &text);
    d.write("a/examples/m/main.rs", "#[path = \"../../shared.rs\"]\nmod shared;\nfn main() {}\n");
    d.write("a/shared.rs", &text);
    // A macro loads it: in which builds isn't seen.
    d.write("a/src/lib.rs", &format!("{text}macro_rules! on {{ ($($t:tt)*) => {{ $($t)* }} }}\non! {{ mod loaded; }}\n"));
    d.write("a/src/loaded.rs", &text);
    let report = lint_tree(d.path(), &Config::with_every_preview(), &mut Cache::default(), 2);
    for lint in [Lint::AllowAttributes, Lint::InlineAlways] {
        let of =
            |file: &str| -> Vec<u32> { report.findings.iter().filter(|(p, f)| p == file && f.lint == lint).map(|(_, f)| f.line).collect() };
        for (file, lines) in [
            ("a/src/lib.rs", &[1, 3][..]),
            ("a/src/bin/b.rs", &[1, 3]),
            ("a/src/loaded.rs", &[1, 3]),
            ("a/tests/t.rs", &[3]),
            ("a/tests/m/only.rs", &[3]),
            ("a/benches/b.rs", &[3]),
            ("a/examples/e.rs", &[1]),
            ("a/shared.rs", &[1, 3]),
        ] {
            assert_eq!(of(file), lines, "{file} {lint:?}");
        }
    }
}

#[test]
fn a_cfg_test_mod_makes_its_file_test_code_for_cfg_attr_test_allows() {
    let d = one_package("unwrap_used = \"warn\"\n");
    d.write("a/src/lib.rs", "#![cfg_attr(test, allow(clippy::unwrap_used))]\n#[cfg(test)]\nmod checks;\nmod helpers;\n");
    d.write("a/src/checks.rs", UNWRAP);
    d.write("a/src/helpers.rs", UNWRAP);
    // helpers.rs isn't test code: the crate's test-only allow doesn't reach it.
    assert_eq!(found(&d), [("a/src/helpers.rs".to_string(), Lint::UnwrapUsed)]);
}

#[test]
fn forbid_is_not_lowered_by_an_allow_handed_down() {
    let d = one_package("unwrap_used = \"forbid\"\n");
    d.write("a/src/lib.rs", "#[allow(clippy::unwrap_used)]\nmod x;\n");
    d.write("a/src/x.rs", UNWRAP);
    assert_eq!(found(&d), [("a/src/x.rs".to_string(), Lint::UnwrapUsed)]);
}

#[test]
fn a_change_to_a_parent_s_allow_lints_the_child_again_and_the_cache_knows_it() {
    let d = one_package("unwrap_used = \"warn\"\n");
    d.write("a/src/lib.rs", "#[allow(clippy::unwrap_used)]\nmod x;\n");
    d.write("a/src/x.rs", UNWRAP);
    let mut cache = Cache::default();
    assert_eq!(lint_tree(d.path(), &Config::with_every_preview(), &mut cache, 1).findings, []);
    d.write("a/src/lib.rs", "mod x;\n");
    let again = lint_tree(d.path(), &Config::with_every_preview(), &mut cache, 1);
    assert_eq!(again.findings.len(), 1);
    assert_eq!(again.hits, 0);
}

#[test]
fn files_in_memory_give_the_same_answer_as_the_directory() {
    let d = workspace();
    let on_disk = lint_tree(d.path(), &Config::with_every_preview(), &mut Cache::default(), 2);
    let mut held = Vec::new();
    for rel in [
        "Cargo.toml",
        "a/Cargo.toml",
        "a/src/lib.rs",
        "a/src/t.rs",
        "a/tests/it.rs",
        "b/Cargo.toml",
        "b/src/lib.rs",
        "skipped/src/lib.rs",
        "other/Cargo.toml",
        "other/src/lib.rs",
        "target/debug/x.rs",
    ] {
        held.push((PathBuf::from(rel), std::fs::read(d.path().join(rel)).expect("a file")));
    }
    let in_memory = nagz::lint_files(&nagz::Memory::new(held), &Config::with_every_preview(), &mut Cache::default(), 2);
    assert_eq!(in_memory.findings, on_disk.findings);
    assert_eq!(in_memory.files, on_disk.files);
}

#[test]
fn a_path_attribute_that_climbs_finds_its_file() {
    let d = one_package("unwrap_used = \"warn\"\n");
    d.write("a/src/lib.rs", "mod inner;\n");
    d.write("a/src/inner/mod.rs", "#[allow(clippy::unwrap_used)]\n#[path = \"../shared.rs\"]\nmod shared;\n");
    d.write("a/src/shared.rs", UNWRAP);
    assert_eq!(found(&d), []);
}

#[test]
fn an_inner_warn_raises_a_lint_an_outer_allow_lowered() {
    let d = one_package("unwrap_used = \"warn\"\n");
    d.write("a/src/lib.rs", "#![allow(clippy::unwrap_used)]\nmod quiet;\nmod loud;\n");
    d.write("a/src/quiet.rs", UNWRAP);
    d.write("a/src/loud.rs", &format!("#![warn(clippy::unwrap_used)]\n{UNWRAP}"));
    assert_eq!(found(&d), [("a/src/loud.rs".to_string(), Lint::UnwrapUsed)]);
}

#[test]
fn a_crate_root_s_forbid_beats_an_allow_on_an_item() {
    let d = one_package("unwrap_used = \"allow\"\n");
    d.write("a/src/lib.rs", &format!("#![forbid(clippy::unwrap_used)]\nmod x;\n#[allow(clippy::unwrap_used)]\n{UNWRAP}"));
    d.write("a/src/x.rs", &format!("#[allow(clippy::unwrap_used)]\n{UNWRAP}"));
    assert_eq!(found(&d), [("a/src/lib.rs".to_string(), Lint::UnwrapUsed), ("a/src/x.rs".to_string(), Lint::UnwrapUsed)]);
}

#[test]
fn a_group_in_the_manifest_sets_its_lints_in_priority_order() {
    // clippy::restriction holds unwrap_used: the group turns it on, and the lint's own entry, later by priority, off.
    // clippy tells of the group on the command line too, once for each crate: `blanket_clippy_restriction_lints` is allowed, and
    // so are `implicit_return`, `min_ident_chars` and `missing_inline_in_public_items`, which the code has findings of too.
    let d = one_package(
        "restriction = { level = \"warn\", priority = -1 }\nblanket_clippy_restriction_lints = \"allow\"\nimplicit_return = \"allow\"\nmin_ident_chars = \"allow\"\nmissing_inline_in_public_items = \"allow\"\n",
    );
    d.write("a/src/lib.rs", UNWRAP);
    assert_eq!(found(&d), [("a/src/lib.rs".to_string(), Lint::UnwrapUsed)]);
    let d = one_package(
        "restriction = { level = \"warn\", priority = -1 }\nblanket_clippy_restriction_lints = \"allow\"\nimplicit_return = \"allow\"\nmin_ident_chars = \"allow\"\nmissing_inline_in_public_items = \"allow\"\nunwrap_used = \"allow\"\n",
    );
    d.write("a/src/lib.rs", UNWRAP);
    assert_eq!(found(&d), []);
}

#[test]
fn allow_unwrap_in_tests_in_clippy_toml_spares_test_code_only() {
    let d = one_package("unwrap_used = \"warn\"\n");
    d.write("clippy.toml", "allow-unwrap-in-tests = true\n");
    d.write(
        "a/src/lib.rs",
        "#[test]\nfn t() { Some(1u8).unwrap(); }\npub fn helper() { Some(1u8).unwrap(); }\n#[cfg(test)]\nmod tests { pub fn h() { Some(1u8).unwrap(); } }\n",
    );
    let report = lint_tree(d.path(), &Config::with_every_preview(), &mut Cache::default(), 2);
    let lines: Vec<u32> = report.findings.iter().map(|(_, f)| f.line).collect();
    assert_eq!(lines, [3], "the helper beside the test, not the test or the cfg(test) module");
}

#[test]
fn clippy_toml_thresholds_apply_to_the_package_below_it() {
    let d = one_package("");
    d.write("a/clippy.toml", "too-many-arguments-threshold = 2\n");
    d.write("a/src/lib.rs", "pub fn f(a: u8, b: u8, c: u8) -> u8 { a + b + c }\n");
    assert_eq!(found(&d), [("a/src/lib.rs".to_string(), Lint::TooManyArguments)]);
}

#[test]
fn force_warn_reports_what_a_manifest_or_an_attribute_allows_in_every_package() {
    let d = workspace();
    d.write("a/src/lib.rs", "#![allow(clippy::unwrap_used)]\npub fn f(o: Option<u8>) -> u8 { o.unwrap() }\n");
    d.write("b/src/lib.rs", UNWRAP);
    let mut config = Config::with_every_preview();
    config.force_warn.push(Lint::UnwrapUsed);
    let report = lint_tree(d.path(), &config, &mut Cache::default(), 2);
    let files: Vec<&str> = report.findings.iter().filter(|(_, f)| f.lint == Lint::UnwrapUsed).map(|(p, _)| p.as_str()).collect();
    assert_eq!(files, ["a/src/lib.rs", "a/src/t.rs", "a/tests/it.rs", "b/src/lib.rs"]);
}

#[test]
fn a_root_package_has_its_own_lints_and_the_workspace_s_only_when_it_asks() {
    let own = Dir::new();
    own.write(
        "Cargo.toml",
        "[package]\nname = \"a\"\n[lints.clippy]\nunwrap_used = \"warn\"\n[workspace]\n[workspace.lints.clippy]\ntodo = \"warn\"\n",
    );
    own.write("src/lib.rs", &format!("{UNWRAP}pub fn t() {{ todo!() }}\n"));
    let found = lint_tree(own.path(), &Config::with_every_preview(), &mut Cache::default(), 1);
    let lints: Vec<Lint> = found.findings.iter().map(|(_, f)| f.lint).collect();
    assert_eq!(lints, [Lint::UnwrapUsed]);

    let inherits = Dir::new();
    inherits.write(
        "Cargo.toml",
        "[package]\nname = \"a\"\n[lints]\nworkspace = true\n[workspace]\n[workspace.lints.clippy]\ntodo = \"warn\"\n",
    );
    inherits.write("src/lib.rs", &format!("{UNWRAP}pub fn t() {{ todo!() }}\n"));
    let found = lint_tree(inherits.path(), &Config::with_every_preview(), &mut Cache::default(), 1);
    let lints: Vec<Lint> = found.findings.iter().map(|(_, f)| f.lint).collect();
    assert_eq!(lints, [Lint::Todo]);
}

#[test]
fn a_crate_root_s_levels_hold_in_its_crate_and_no_other_of_the_package() {
    let d = workspace();
    d.write("a/src/lib.rs", "#![allow(warnings)]\nmod t;\n");
    d.write("a/src/t.rs", UNWRAP);
    d.write("a/src/bin/tool.rs", UNWRAP);
    d.write("a/tests/it.rs", UNWRAP);
    let found = |d: &Dir| {
        let report = lint_tree(d.path(), &Config::with_every_preview(), &mut Cache::default(), 2);
        report.findings.into_iter().map(|(p, f)| (p, f.level)).collect::<Vec<_>>()
    };
    let others = |level| [("a/src/bin/tool.rs".to_string(), level), ("a/tests/it.rs".to_string(), level)];
    assert_eq!(found(&d), others(nagz::Level::Warn));
    d.write("a/src/lib.rs", "#![deny(warnings)]\nmod t;\n");
    let [tool, test] = others(nagz::Level::Warn);
    assert_eq!(found(&d), [tool, ("a/src/t.rs".to_string(), nagz::Level::Deny), test]);
}

/// clippy lints a file once for each crate that has it, and prints what differs. Each is clippy 1.100.1's answer with
/// `--all-targets` (2026-12-20).
#[test]
fn a_file_that_crates_share_has_the_levels_of_each() {
    const BOOL: &str = "pub fn f(c: bool) -> bool { if c { true } else { false } }\n";
    const ALLOW: &str = "#![allow(clippy::needless_bool)]\n";
    const DENY: &str = "#![deny(clippy::needless_bool)]\n";
    use Level::{Deny, Warn};
    type Crates<'a> = &'a [(&'a str, &'a str, &'a str)];
    let cases: [(&str, Crates<'_>, &[Level]); 8] = [
        ("src/m.rs", &[("src/lib.rs", "", "pub mod m;\n"), ("src/main.rs", DENY, "mod m;\nfn main() {}\n")], &[Warn, Deny]),
        ("src/m.rs", &[("src/lib.rs", ALLOW, "pub mod m;\n"), ("src/main.rs", "", "mod m;\nfn main() {}\n")], &[Warn]),
        ("src/m.rs", &[("src/lib.rs", ALLOW, "pub mod m;\n"), ("src/main.rs", ALLOW, "mod m;\nfn main() {}\n")], &[]),
        ("tests/common/mod.rs", &[("tests/a.rs", ALLOW, "mod common;\n"), ("tests/b.rs", "", "mod common;\n")], &[Warn]),
        // A test of its own, and a module of another.
        ("tests/common.rs", &[("tests/a.rs", ALLOW, "mod common;\n")], &[Warn]),
        ("src/m.rs", &[("src/lib.rs", ALLOW, "pub mod m;\n"), ("build.rs", "", "#[path = \"src/m.rs\"]\nmod m;\n")], &[Warn]),
        // A library is built without `cfg(test)` and with it, an example only without.
        ("src/m.rs", &[("src/lib.rs", "#![cfg_attr(not(test), deny(warnings))]\n", "pub mod m;\n")], &[Warn, Deny]),
        ("examples/m/mod.rs", &[("examples/e.rs", "#![cfg_attr(not(test), deny(warnings))]\n", "mod m;\n")], &[Deny]),
    ];
    for (shared, crates, want) in cases {
        let d = Dir::new();
        d.write("Cargo.toml", "[package]\nname = \"a\"\nedition = \"2024\"\n");
        d.write(shared, BOOL);
        for (path, attrs, text) in crates {
            d.write(path, &format!("{attrs}{text}"));
        }
        let mut cache = Cache::default();
        for run in ["first", "cached"] {
            let report = lint_tree(d.path(), &Config::with_every_preview(), &mut cache, 2);
            let levels: Vec<Level> = report.findings.iter().filter(|(path, _)| path == shared).map(|(_, f)| f.level).collect();
            assert_eq!(levels, want, "{shared}, {run}: {crates:?}");
        }
    }
}

/// `pub_underscore_fields` reports a `pub` field of a struct that the crate exports: clippy 1.100.1 is silent on one in a
/// file that a private module loads, and nagz can only know that from the module tree.
#[test]
fn a_pub_underscore_field_is_reported_only_in_a_file_that_every_module_above_makes_pub() {
    let found_in = |decl: &str| {
        let d = one_package("pub_underscore_fields = \"warn\"\n");
        d.write("a/src/lib.rs", &format!("{decl}\n"));
        d.write("a/src/a.rs", "pub struct S {\n    pub _a: u8,\n}\n");
        found(&d).into_iter().filter(|(_, l)| *l == Lint::PubUnderscoreFields).count()
    };
    assert_eq!(found_in("pub mod a;"), 1);
    assert_eq!(found_in("mod a;"), 0);
    assert_eq!(found_in("pub(crate) mod a;"), 0);
}

/// clippy 1.100.1 reads a module's attributes and its file's inner docs as one list, and skips it when `#[doc(hidden)]` is in it.
#[test]
fn the_inner_docs_of_a_file_that_a_hidden_module_loads_are_not_read() {
    let found_in = |decl: &str| {
        let d = one_package("doc_markdown = \"warn\"\n");
        d.write("a/src/lib.rs", &format!("{decl}\npub mod b;\n"));
        d.write("a/src/a.rs", "//! Calls foo_bar.\n");
        d.write("a/src/b.rs", "//! Calls foo_bar.\n");
        found(&d).into_iter().filter(|(_, l)| *l == Lint::DocMarkdown).map(|(p, _)| p).collect::<Vec<_>>()
    };
    assert_eq!(found_in("pub mod a;").len(), 2);
    assert_eq!(found_in("#[doc(hidden)]\npub mod a;").len(), 1);
    assert_eq!(found_in("#[cfg_attr(docsrs, doc(hidden))]\npub mod a;").len(), 1);
}

/// Whether `repr_packed_without_abi`, which clippy gives only from 1.74 on, is found in the member `m`, with the
/// workspace's `rust-version` `1.70` and the member's `[package]` lines `package`.
fn packed_found(package: &str, inherits_lints: bool) -> bool {
    let d = Dir::new();
    d.write("Cargo.toml", "[workspace]\nmembers = [\"m\"]\n[workspace.package]\nrust-version = \"1.70\"\n[workspace.lints.clippy]\nrepr_packed_without_abi = \"warn\"\n");
    let lints = if inherits_lints { "[lints]\nworkspace = true\n" } else { "[lints.clippy]\nrepr_packed_without_abi = \"warn\"\n" };
    d.write("m/Cargo.toml", &format!("[package]\nname = \"m\"\n{package}{lints}"));
    d.write("m/src/lib.rs", "#[repr(packed)]\npub struct S(u8);\n");
    found(&d).iter().any(|(_, lint)| *lint == Lint::ReprPackedWithoutAbi)
}

#[test]
fn the_rust_version_is_the_members_own_or_the_workspaces_only_when_it_says_so() {
    for inherits_lints in [true, false] {
        // Its own version counts, though the workspace has another.
        assert!(packed_found("rust-version = \"1.80\"\n", inherits_lints), "own, inherits {inherits_lints}");
        assert!(!packed_found("rust-version = \"1.60\"\n", inherits_lints), "own old, inherits {inherits_lints}");
        // `rust-version.workspace = true` takes the workspace's 1.70.
        assert!(!packed_found("rust-version.workspace = true\n", inherits_lints), "shared, inherits {inherits_lints}");
        // None says none, not the workspace's.
        assert!(packed_found("", inherits_lints), "none, inherits {inherits_lints}");
    }
}

#[test]
fn lint_groups_priority_is_a_finding_of_each_crate_with_the_attributes_of_its_own_root() {
    let d = Dir::new();
    d.write("Cargo.toml", "[package]\nname = \"a\"\nedition = \"2021\"\n[lints.rust]\nunused = \"warn\"\ndead_code = \"allow\"\n[lints.clippy]\nall = { level = \"allow\", priority = 0 }\n");
    d.write("src/lib.rs", "");
    // The group allows the lint in the only crate: nothing is said.
    assert!(found(&d).is_empty(), "{:?}", found(&d));
    // An example that raises `clippy::all` is a crate where it is said.
    d.write("examples/ex/main.rs", "#![warn(clippy::all)]\nfn main() {}\n");
    assert_eq!(found(&d), [("Cargo.toml".to_string(), Lint::LintGroupsPriority)]);
}

#[test]
fn what_is_said_of_a_package_is_in_its_own_manifest_and_wildcards_are_of_the_first_member() {
    let d = Dir::new();
    d.write("Cargo.toml", "[workspace]\nmembers = [\"z\", \"a\"]\n[workspace.dependencies]\nx = \"*\"\n");
    for name in ["a", "z"] {
        let manifest = format!("[package]\nname = \"{name}\"\n[features]\nno-{name} = []\n[dependencies]\nx.workspace = true\n");
        d.write(&format!("{name}/Cargo.toml"), &manifest);
        d.write(&format!("{name}/src/lib.rs"), "");
    }
    assert!(found(&d).is_empty(), "off by default: {:?}", found(&d));
    d.write("a/src/lib.rs", "#![warn(clippy::cargo)]\n");
    let at = |path: &str, lint| (path.to_string(), lint);
    let want = [
        at("a/Cargo.toml", Lint::NegativeFeatureNames),
        at("z/Cargo.toml", Lint::NegativeFeatureNames),
        at("z/Cargo.toml", Lint::WildcardDependencies),
    ];
    assert_eq!(found(&d), want);
}

#[test]
fn a_target_that_needs_a_feature_that_is_off_is_not_a_crate_for_lint_groups_priority() {
    let d = Dir::new();
    let manifest = |default: &str| {
        format!(
            "[package]\nname = \"a\"\nedition = \"2021\"\n[features]\nextra = []\ndefault = [{default}]\n[[bin]]\nname = \"b\"\npath = \"src/main.rs\"\nrequired-features = [\"extra\"]\n[lints.rust]\nunused = \"warn\"\ndead_code = \"allow\"\n[lints.clippy]\nall = {{ level = \"allow\", priority = 0 }}\n"
        )
    };
    d.write("src/lib.rs", "");
    d.write("src/main.rs", "#![warn(clippy::all)]\nfn main() {}\n");
    d.write("Cargo.toml", &manifest(""));
    assert!(found(&d).is_empty(), "{:?}", found(&d));
    d.write("Cargo.toml", &manifest("\"extra\""));
    assert_eq!(found(&d), [("Cargo.toml".to_string(), Lint::LintGroupsPriority)]);
}
