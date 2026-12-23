//! What the lints of control flow and matches read of a package: its edition, its Rust version and the `clippy.toml` beside
//! it.

use nagz::{Cache, Config, Lint, lint_tree};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// A directory under `CARGO_TARGET_TMPDIR`, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        static N: AtomicU32 = AtomicU32::new(0);
        let name = format!("nagz-test-flow-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed));
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        std::fs::create_dir_all(&path).expect("a directory");
        // Nearer than nagz's own, which is above the tests' directory.
        std::fs::write(Path::new(env!("CARGO_TARGET_TMPDIR")).join("clippy.toml"), "").expect("a file");
        Dir(path)
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.0.join(rel);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
        std::fs::write(path, text).expect("a file");
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The lines of `lint`'s findings in `src/lib.rs` of the package in `dir`.
fn lines(dir: &Dir, lint: Lint, cache: &mut Cache) -> Vec<u32> {
    let report = lint_tree(&dir.0, &Config::with_every_preview(), cache, 2);
    report.findings.iter().filter(|(_, f)| f.lint == lint).map(|(_, f)| f.line).collect()
}

fn package(manifest: &str, lib: &str) -> Dir {
    let d = Dir::new();
    d.write("Cargo.toml", &format!("[package]\nname = \"a\"\nversion = \"0.0.0\"\n{manifest}"));
    d.write("src/lib.rs", lib);
    d
}

const SCRUTINEE: &str = "pub fn f(o: Option<u8>) {\n    match { o } {\n        _ => {}\n    }\n}\n";

// Each answer is clippy 1.100.1's (2026-12-20) on a package of that edition.
#[test]
fn the_edition_of_the_package_is_the_edition() {
    for (edition, found) in [("2015", true), ("2018", true), ("2021", true), ("2024", false)] {
        let d = package(&format!("edition = \"{edition}\"\n"), SCRUTINEE);
        assert_eq!(lines(&d, Lint::BlockScrutinee, &mut Cache::default()), if found { vec![2] } else { vec![] }, "{edition}");
    }
    // No edition is edition 2015.
    assert_eq!(lines(&package("", SCRUTINEE), Lint::BlockScrutinee, &mut Cache::default()), [2]);
}

#[test]
fn an_edition_from_the_workspace_is_the_edition() {
    for (edition, found) in [("2021", true), ("2024", false)] {
        let d = Dir::new();
        d.write("Cargo.toml", &format!("[workspace]\nmembers = [\"a\"]\n[workspace.package]\nedition = \"{edition}\"\n"));
        d.write("a/Cargo.toml", "[package]\nname = \"a\"\nedition.workspace = true\n");
        d.write("a/src/lib.rs", SCRUTINEE);
        assert_eq!(lines(&d, Lint::BlockScrutinee, &mut Cache::default()), if found { vec![2] } else { vec![] }, "{edition}");
    }
}

#[test]
fn a_change_of_edition_is_not_answered_from_the_cache() {
    let d = package("edition = \"2021\"\n", SCRUTINEE);
    let mut cache = Cache::default();
    assert_eq!(lines(&d, Lint::BlockScrutinee, &mut cache), [2]);
    d.write("Cargo.toml", "[package]\nname = \"a\"\nversion = \"0.0.0\"\nedition = \"2024\"\n");
    assert_eq!(lines(&d, Lint::BlockScrutinee, &mut cache), Vec::<u32>::new());
}

const LET_CHAIN: &str =
    "pub fn f(a: bool, o: Option<u8>) {\n    if a {\n        if let Some(_) = o {\n            drop(o);\n        }\n    }\n}\n";

#[test]
fn the_rust_version_of_the_package_and_of_clippy_toml_gate_the_lints_that_need_a_newer_one() {
    let edition = "edition = \"2024\"\n";
    assert_eq!(lines(&package(edition, LET_CHAIN), Lint::CollapsibleIf, &mut Cache::default()), [2]);
    let old = package(&format!("{edition}rust-version = \"1.87\"\n"), LET_CHAIN);
    assert_eq!(lines(&old, Lint::CollapsibleIf, &mut Cache::default()), Vec::<u32>::new());
    let new = package(&format!("{edition}rust-version = \"1.88\"\n"), LET_CHAIN);
    assert_eq!(lines(&new, Lint::CollapsibleIf, &mut Cache::default()), [2]);
    // `clippy.toml`'s is nearer.
    old.write("clippy.toml", "msrv = \"1.88\"\n");
    assert_eq!(lines(&old, Lint::CollapsibleIf, &mut Cache::default()), [2]);
    new.write("clippy.toml", "msrv = \"1.70\"\n");
    assert_eq!(lines(&new, Lint::CollapsibleIf, &mut Cache::default()), Vec::<u32>::new());
    // And one in the code is nearer than that.
    new.write("src/lib.rs", &format!("#[clippy::msrv = \"1.90\"]\n{LET_CHAIN}"));
    assert_eq!(lines(&new, Lint::CollapsibleIf, &mut Cache::default()), [3]);
}

#[test]
fn the_rust_version_may_be_the_workspace_s() {
    let d = Dir::new();
    d.write("Cargo.toml", "[workspace]\nmembers = [\"a\"]\n[workspace.package]\nedition = \"2024\"\nrust-version = \"1.80\"\n");
    d.write("a/Cargo.toml", "[package]\nname = \"a\"\nedition.workspace = true\nrust-version.workspace = true\n");
    d.write("a/src/lib.rs", LET_CHAIN);
    assert_eq!(lines(&d, Lint::CollapsibleIf, &mut Cache::default()), Vec::<u32>::new());
}

#[test]
fn clippy_toml_options_of_these_lints_are_read() {
    let d = package("edition = \"2024\"\n", "pub fn f(a: bool) {\n    if a {\n        if a {\n            drop(a);\n        }\n    }\n}\n");
    assert_eq!(lines(&d, Lint::ExcessiveNesting, &mut Cache::default()), Vec::<u32>::new());
    d.write("clippy.toml", "excessive-nesting-threshold = 1\n");
    assert_eq!(lines(&d, Lint::ExcessiveNesting, &mut Cache::default()), [2]);
    let commented = "pub fn f(a: bool) {\n    if a {\n        // why\n        if a {\n            drop(a);\n        }\n    }\n}\n";
    d.write("src/lib.rs", commented);
    assert_eq!(lines(&d, Lint::CollapsibleIf, &mut Cache::default()), Vec::<u32>::new());
    d.write("clippy.toml", "lint-commented-code = true\n");
    assert_eq!(lines(&d, Lint::CollapsibleIf, &mut Cache::default()), [2]);
}
