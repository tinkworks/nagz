//! `duplicate_mod`, ported from clippy 1.100.1's `duplicate_mod.rs`: a file that one crate loads as a module more
//! than once, which takes a `#[path]`.
//!
//! Clippy gives one finding for the file, at the first `mod` item (its attributes included) that doesn't allow the
//! lint, at the crate root's level. An `allow` on a `mod`, around it or in the file takes that load out, and one load
//! left is no finding. Targets are crates of their own: a file that two of them load is no duplicate.

use crate::builds::may_have;
use crate::krate::{Crate, Load};
use crate::outline::At;
use crate::{Config, Finding, Level, Lint, cfg};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Every finding in a crate, with its file. `root` is the tree's, which the message's path leaves out.
pub(crate) fn check(krate: &Crate<'_>, config: &Config, root: &Path, out: &mut Vec<(PathBuf, Finding)>) {
    // The same finding in two builds is one.
    let mut known = BTreeSet::new();
    let only_tests = krate.modules.first().is_some_and(|top| top.attrs.test);
    for &test in krate.builds.all().iter().filter(|&&test| test || !only_tests) {
        let mut found = Vec::new();
        check_build(krate, config, root, test, &mut found);
        out.extend(found.into_iter().filter(|(path, f)| known.insert((path.clone(), f.line, f.column, f.level))));
    }
}

/// The findings in the build that has `cfg(test)` or not, as `test` says.
fn check_build(krate: &Crate<'_>, config: &Config, root: &Path, test: bool, out: &mut Vec<(PathBuf, Finding)>) {
    let Some(top) = krate.modules.first() else { return };
    let level = config.level_at(Lint::DuplicateMod, test, top.attrs.levels.iter().map(String::as_str));
    if level == Level::Allow {
        return;
    }
    let mut files: BTreeMap<&Path, Vec<&Load>> = BTreeMap::new();
    let has = |cfg: &String| may_have(cfg, test, &config.features);
    for load in krate.loads.iter().filter(|l| (test || !l.attrs.test) && l.attrs.cfg.iter().all(has)) {
        let levels = load.attrs.levels.iter().map(String::as_str);
        if config.level_at(Lint::DuplicateMod, test, levels) != Level::Allow {
            files.entry(&load.file).or_default().push(load);
        }
    }
    for (file, loads) in files {
        let shown = file.strip_prefix(root).unwrap_or(file).display();
        let mut counted = vec![false; loads.len()];
        for (i, first) in loads.iter().enumerate() {
            if counted[i] {
                continue;
            }
            // Loads that no build has together, such as one per platform, are no duplicates. Nor are two of which a build may
            // have only one: a feature or a target that isn't known decides.
            let again: Vec<usize> = (i + 1..loads.len())
                .filter(|&j| !krate.alternatives(first.module, loads[j].module))
                .filter(|&j| cfg::together(first.attrs.cfg.iter().chain(&loads[j].attrs.cfg).map(String::as_str)) == Some(true))
                .filter(|&j| both_or_none(&first.attrs.cfg, &loads[j].attrs.cfg, test))
                .collect();
            if again.is_empty() {
                continue;
            }
            for j in again {
                counted[j] = true;
            }
            let At { line, column } = first.at;
            let message = format!("file is loaded as a module multiple times: `{shown}`");
            out.push((first.from.clone(), Finding { lint: Lint::DuplicateMod, level, line, column, message }));
        }
    }
}

/// Whether each build with `cfg(test)`, or each without it, as `test` says, has code under all the predicates `a` when it has code
/// under all of `b`, and the other way round.
fn both_or_none(a: &[String], b: &[String], test: bool) -> bool {
    let build = if test { "test" } else { "not(test)" };
    let of = |cfgs: &[String]| -> Vec<String> { cfgs.iter().cloned().chain([build.to_string()]).collect() };
    let (a, b) = (of(a), of(b));
    let (a, b): (Vec<&str>, Vec<&str>) = (a.iter().map(String::as_str).collect(), b.iter().map(String::as_str).collect());
    let fuel = Cell::new(usize::MAX);
    a == b || (cfg::implies(&a, &b, &fuel) && cfg::implies(&b, &a, &fuel))
}

#[cfg(test)]
mod tests {
    use crate::Lint;
    use crate::crate_lints::tests::found;

    fn duplicates(files: &[(&str, &str)]) -> Vec<String> {
        found(files, Lint::DuplicateMod)
    }

    #[test]
    fn the_first_load_in_the_crate_is_reported_and_may_be_in_another_file() {
        let files = [
            ("src/lib.rs", "mod a;\n\n#[path = \"b/c.rs\"]\nmod d;\n"),
            ("src/a.rs", "#[path = \"b/c.rs\"]\nmod c;\n"),
            ("src/b/c.rs", ""),
        ];
        assert_eq!(duplicates(&files), ["src/a.rs:1"]);
    }

    #[test]
    fn targets_are_crates_of_their_own() {
        let shared = "#[path = \"../common.rs\"]\nmod common;\n";
        let files = [("tests/a.rs", shared), ("tests/b.rs", shared), ("common.rs", "")];
        assert_eq!(duplicates(&files), [""; 0]);
        let twice = format!("{shared}#[path = \"../common.rs\"]\nmod again;\n");
        let files = [("tests/a.rs", shared), ("tests/b.rs", twice.as_str()), ("common.rs", "")];
        assert_eq!(duplicates(&files), ["tests/b.rs:1"]);
    }

    /// Clippy 1.100.1's levels with `--all-targets` (2026-12-20).
    #[test]
    fn a_load_counts_in_the_builds_that_have_it() {
        let count = |cfg: &str| {
            let root = format!(
                "#![cfg_attr(not(test), deny(clippy::duplicate_mod))]\n{cfg}\n#[path = \"x.rs\"]\nmod a;\n#[path = \"x.rs\"]\nmod b;\n"
            );
            duplicates(&[("src/lib.rs", &root), ("src/x.rs", "")]).len()
        };
        assert_eq!((count(""), count("#[cfg(test)]"), count("#[cfg(all(test, not(miri)))]"), count("#[cfg(not(test))]")), (2, 1, 1, 1));
    }

    #[test]
    fn loads_that_no_build_has_together_are_no_duplicates() {
        let two = |a: &str, b: &str| {
            let root = format!("#[cfg({a})]\n#[path = \"x.rs\"]\nmod a;\n#[cfg({b})]\n#[path = \"x.rs\"]\nmod b;\n");
            duplicates(&[("src/lib.rs", &root), ("src/x.rs", "")]).len()
        };
        assert_eq!(two("unix", "windows"), 0);
        assert_eq!(two("feature = \"a\"", "not(feature = \"a\")"), 0);
        assert_eq!(two("docsrs", "unix"), 0);
        assert_eq!(two("test", "all()"), 1);
        assert_eq!(two("unix", "unix"), 1);
        assert_eq!(two("unix", "target_os = \"wasi\""), 0);
    }

    /// #42: clippy on a Mac or Linux has one of the two loads, and none of the lint.
    #[test]
    fn a_load_that_a_build_may_lack_is_not_the_first_of_two() {
        let x = |cfg: &str, name: &str| format!("{cfg}\n#[path = \"x.rs\"]\nmod {name};\n");
        let of = |root: &str| duplicates(&[("src/lib.rs", root), ("src/x.rs", "")]);
        for cfg in ["#[cfg(windows)]", "#[cfg(unix)]", "#[cfg(feature = \"a\")]", "#[cfg(any(test, windows))]"] {
            assert_eq!(of(&format!("{}{}", x("", "a"), x(cfg, "b"))).len(), usize::from(cfg.contains("test")), "{cfg}");
        }
        // The two that every build has.
        assert_eq!(of(&format!("{}{}{}", x("#[cfg(windows)]", "a"), x("", "b"), x("", "c"))), ["src/lib.rs:5"]);
    }

    #[test]
    fn two_modules_of_one_name_in_one_module_are_never_both_on() {
        let pair = |a: &str, b: &str| {
            let root = format!("#[cfg({a})]\n#[path = \"x.rs\"]\nmod imp;\n#[cfg({b})]\n#[path = \"x.rs\"]\nmod imp;\n");
            duplicates(&[("src/lib.rs", &root), ("src/x.rs", "#[path = \"y.rs\"]\nmod y;\n"), ("src/y.rs", "")])
        };
        // The file that each of them loads is loaded once too.
        for (a, b) in [
            ("unix", "target_os = \"wasi\""),
            ("target_vendor = \"apple\"", "target_os = \"linux\""),
            ("target_arch = \"x86\"", "target_feature = \"neon\""),
            ("feature = \"a\"", "feature = \"b\""),
        ] {
            assert_eq!(pair(a, b), [""; 0], "{a} {b}");
        }
        // In two modules, or under two names, they can be.
        let apart = "mod a {\n#[path = \"../x.rs\"]\nmod imp;\n}\nmod b {\n#[path = \"../x.rs\"]\nmod imp;\n}\n";
        assert_eq!(duplicates(&[("src/lib.rs", apart), ("src/x.rs", "")]), ["src/lib.rs:2"]);
        let within = "#[cfg(unix)]\nmod a {\n#[path = \"../x.rs\"]\nmod b;\n#[path = \"../x.rs\"]\nmod c;\n}\n#[cfg(windows)]\nmod a {}\n";
        assert_eq!(duplicates(&[("src/lib.rs", within), ("src/x.rs", "")]), ["src/lib.rs:3"]);
    }

    #[test]
    fn a_cfg_attr_picks_the_file() {
        let root = "#[cfg_attr(unix, path = \"x.rs\")]\n#[cfg_attr(not(unix), path = \"y.rs\")]\nmod a;\n#[cfg(unix)]\n#[path = \"y.rs\"]\nmod b;\n";
        assert_eq!(duplicates(&[("src/lib.rs", root), ("src/x.rs", ""), ("src/y.rs", "")]), [""; 0]);
        let root = root.replace("#[cfg(unix)]\n", "");
        // `y.rs` is loaded twice off Unix, and once on it.
        assert_eq!(duplicates(&[("src/lib.rs", &root), ("src/x.rs", ""), ("src/y.rs", "")]), [""; 0]);
    }

    #[test]
    fn an_allow_takes_a_load_out_and_at_the_root_every_one() {
        let b = "#[path = \"x.rs\"]\nmod b;\n";
        let root = |a: &str| format!("{a}\n#[path = \"x.rs\"]\nmod a;\n{b}");
        let lines = |a: &str, x: &str| duplicates(&[("src/lib.rs", &root(a)), ("src/x.rs", x)]);
        assert_eq!(lines("", ""), ["src/lib.rs:2"]);
        assert_eq!(lines("#[allow(clippy::duplicate_mod)]", ""), [""; 0]);
        assert_eq!(lines("#![allow(clippy::all)]", ""), [""; 0]);
        assert_eq!(lines("", "#![expect(clippy::suspicious)]\n"), [""; 0]);
    }

    #[test]
    fn a_second_load_is_found_by_name_in_an_inline_module_and_in_another_package() {
        let by_name = [("src/lib.rs", "mod a { mod b; }\n#[path = \"a/b.rs\"]\nmod c;\n"), ("src/a/b.rs", "")];
        assert_eq!(duplicates(&by_name), ["src/lib.rs:1"]);
        let directory = [("src/lib.rs", "mod a;\n"), ("src/a.rs", "mod b;\n#[path = \"a/b/mod.rs\"]\nmod c;\n"), ("src/a/b/mod.rs", "")];
        assert_eq!(duplicates(&directory), ["src/a.rs:1"]);
        let inline = [("src/lib.rs", "#[path = \"x\"]\nmod a { mod b; }\n#[path = \"x/b.rs\"]\nmod c;\n"), ("src/x/b.rs", "")];
        assert_eq!(duplicates(&inline), ["src/lib.rs:2"]);
        // The other package's file holds both loads, and only this package's crate reads it.
        let elsewhere = [
            ("Cargo.toml", "[workspace]\nmembers = [\"a\", \"b\"]\n"),
            ("a/Cargo.toml", "[package]\nname = \"a\"\n"),
            ("a/src/lib.rs", "#[path = \"../../b/src/x.rs\"]\nmod x;\n"),
            ("b/Cargo.toml", "[package]\nname = \"b\"\n"),
            ("b/src/x.rs", "#[path = \"y.rs\"]\nmod y;\n#[path = \"y.rs\"]\nmod z;\n"),
            ("b/src/y.rs", ""),
        ];
        assert_eq!(duplicates(&elsewhere), ["b/src/x.rs:1"]);
    }

    #[test]
    fn a_path_that_leads_back_to_its_own_file_ends() {
        let files = [("src/lib.rs", "mod a;\n"), ("src/a.rs", "#[path = \"a.rs\"]\nmod b;\n#[path = \"lib.rs\"]\nmod c;\n")];
        assert_eq!(duplicates(&files), [""; 0]);
    }
}
