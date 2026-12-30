//! `--facts`: an index that can't be used says so and nothing is called clean, and the lints that it has are clippy's.
//! Crates are written under `CARGO_TARGET_TMPDIR`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

const LIB: &str = "pub mod a;\npub fn f() { Some(1u8).unwrap(); }\npub fn g() { a::make().unwrap(); }\n";
const A: &str = "pub fn make() -> Option<u8> { None }\npub fn other() { make().unwrap(); }\n";

fn krate(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("facts-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).expect("a directory");
    let manifest = format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[workspace]\n");
    std::fs::write(dir.join("Cargo.toml"), manifest).expect("a manifest");
    files.iter().for_each(|(path, text)| std::fs::write(dir.join(path), text).expect("a file"));
    dir
}

/// The exit code, the places of the findings, and stderr.
fn facts(dir: &Path, what: &str) -> (i32, BTreeSet<(String, String)>, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nagz-hir-spike"));
    let index = dir.with_extension("index");
    let out = command.arg(dir).arg("--facts").arg(index).arg(what).output().expect("the binary runs");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    (out.status.code().expect("an exit code"), places(&text), String::from_utf8_lossy(&out.stderr).into_owned())
}

fn places(text: &str) -> BTreeSet<(String, String)> {
    let mut lines = text.lines();
    let mut out = BTreeSet::new();
    while let Some(line) = lines.next() {
        if let Some(at) = line.trim_start().strip_prefix("--> ") {
            let lint = lines.next().and_then(|l| l.split('`').nth(1)).unwrap_or_default();
            out.insert((at.rsplit_once(':').expect("a column").0.to_owned(), lint.to_owned()));
        }
    }
    out
}

fn at(places: &[&str]) -> BTreeSet<(String, String)> {
    places.iter().map(|p| ((*p).to_owned(), "clippy::unwrap_used".to_owned())).collect()
}

fn built(name: &str) -> PathBuf {
    let dir = krate(name, &[("src/lib.rs", LIB), ("src/a.rs", A)]);
    let _ = std::fs::remove_file(dir.with_extension("index"));
    let (code, _, said) = facts(&dir, "build");
    assert_eq!(code, 0, "{said}");
    dir
}

#[test]
fn an_edit_leaves_the_facts_that_it_does_not_reach() {
    let dir = built("edit");
    let all = at(&["src/lib.rs:2", "src/lib.rs:3", "src/a.rs:2"]);
    assert_eq!(facts(&dir, "check").1, all);
    // Another type for `make`: what calls it isn't known, and `f` moved a line down.
    let write = |file: &str, text: &str| std::fs::write(dir.join(file), text).expect("a file");
    write("src/a.rs", &A.replace("Option<u8> { None }", "std::sync::MutexGuard<'static, u8> { loop {} }"));
    write("src/lib.rs", &LIB.replace("pub fn f", "// A comment.\npub fn f"));
    let (code, found, said) = facts(&dir, "check");
    assert_eq!((code, found), (3, at(&["src/lib.rs:3"])), "{said}");
    assert!(said.contains("not known: src/lib.rs:4 Fn g") && said.contains("not known: src/a.rs:2 Fn other"), "{said}");
    // Brought up to date, all of it is known again.
    write("src/a.rs", &A.replace("Option<u8> { None }", "Result<u8, u8> { Ok(1) }"));
    let (code, _, said) = facts(&dir, "verify");
    assert_eq!(code, 0, "{said}");
    assert!(said.contains(": 0 differences"), "{said}");
    let (code, found, said) = facts(&dir, "check");
    assert_eq!((code, found), (0, at(&["src/lib.rs:3", "src/lib.rs:4", "src/a.rs:2"])), "{said}");
}

/// rust-analyzer reads `\r\n` as `\n`, so its places are those of another text.
#[test]
fn a_file_with_other_line_endings_has_its_findings_in_place() {
    let lib = format!("{}{LIB}", "// A line.\n".repeat(40)).replace('\n', "\r\n");
    let dir = krate("endings", &[("src/lib.rs", &lib), ("src/a.rs", A)]);
    let _ = std::fs::remove_file(dir.with_extension("index"));
    assert_eq!(facts(&dir, "build").0, 0);
    let (code, found, said) = facts(&dir, "check");
    assert_eq!((code, found), (0, at(&["src/lib.rs:42", "src/lib.rs:43", "src/a.rs:2"])), "{said}");
}

fn is_refused(dir: &Path, why: &str) {
    let (code, found, said) = facts(dir, "check");
    assert_eq!((code, found.len()), (3, 0), "{said}");
    assert!(said.contains("not used: ") && said.contains(why) && said.contains("No type lint was checked"), "{said}");
}

#[test]
fn an_index_that_is_missing_is_not_used() {
    let dir = krate("missing", &[("src/lib.rs", LIB), ("src/a.rs", A)]);
    let _ = std::fs::remove_file(dir.with_extension("index"));
    is_refused(&dir, "No such file");
}

#[test]
fn a_damaged_index_is_not_used() {
    let dir = built("damaged");
    let index = dir.with_extension("index");
    let whole = std::fs::read(&index).expect("an index");
    let mut other = whole.clone();
    let middle = other.len() / 2;
    other[middle] ^= 1;
    for (bytes, why) in
        [(&other[..], "damaged"), (&whole[..whole.len() - 1], "damaged"), (&whole[..9], "isn't an index"), (&[][..], "isn't an index")]
    {
        std::fs::write(&index, bytes).expect("a file");
        is_refused(&dir, why);
    }
    // An update makes a new one, and says that it did.
    let (code, _, said) = facts(&dir, "update");
    assert_eq!(code, 0, "{said}");
    assert!(said.contains("built anew"), "{said}");
    assert_eq!(facts(&dir, "check").0, 0);
}

#[test]
fn an_index_of_another_key_is_not_used() {
    let dir = built("key");
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).expect("a manifest");
    std::fs::write(dir.join("Cargo.toml"), format!("{manifest}\n[features]\nx = []\n")).expect("a manifest");
    is_refused(&dir, "built with another Cargo.toml");
    std::fs::write(dir.join("Cargo.toml"), manifest).expect("a manifest");
    assert_eq!(facts(&dir, "check").0, 0);
    std::fs::write(dir.join("clippy.toml"), "enum-variant-size-threshold = 10\n").expect("a file");
    is_refused(&dir, "built with another clippy.toml");
}

#[test]
fn a_change_that_no_edge_records_leaves_nothing_known() {
    let dir = built("untraceable");
    std::fs::write(dir.join("src/lib.rs"), format!("#![recursion_limit = \"64\"]\n{LIB}")).expect("a file");
    is_refused(&dir, "other inner attributes");
}

/// What the engine couldn't lint has no fact, and an index that says it is clean isn't saved.
#[test]
fn an_index_of_what_was_not_read_is_not_saved() {
    let missing = "pub fn f() { Some(1u8).unwrap(); }\nmod gone;\n";
    let include = "pub fn f() { Some(1u8).unwrap(); }\ninclude!(\"gone.rs\");\n";
    for (name, lib, why) in [("no-module", missing, "the file of `mod gone;`"), ("no-include", include, "the `include!` at src/lib.rs:2")] {
        let dir = krate(name, &[("src/lib.rs", lib)]);
        let _ = std::fs::remove_file(dir.with_extension("index"));
        let (code, _, said) = facts(&dir, "build");
        assert_eq!(code, 3, "{name}: {said}");
        assert!(said.contains("not linted: ") && said.contains(why) && said.contains("not saved"), "{name}: {said}");
        is_refused(&dir, "No such file");
    }
}

/// A crate beside the workspace that it depends on by a path: its sources aren't among the workspace's.
#[test]
fn an_edit_of_a_path_dependency_outside_is_another_key() {
    let dep = krate("outside-dep", &[("src/lib.rs", "pub fn make() -> Option<u8> { None }\n")]);
    let dir = krate("outside", &[("src/lib.rs", "pub fn f() { dep::make().unwrap(); }\n")]);
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).expect("a manifest");
    let depends = format!("{manifest}\n[dependencies]\ndep = {{ package = \"outside-dep\", path = {:?} }}\n", dep.display().to_string());
    std::fs::write(dir.join("Cargo.toml"), depends).expect("a manifest");
    let (code, _, said) = facts(&dir, "build");
    assert_eq!(code, 0, "{said}");
    assert_eq!(facts(&dir, "check").0, 0);
    std::fs::write(dep.join("src/lib.rs"), "pub struct S; impl S { pub fn unwrap(&self) {} } pub fn make() -> S { S }\n").expect("a file");
    is_refused(&dir, "facts-outside-dep");
}

/// `check` where a variable has this value.
fn check_with(dir: &Path, variable: &str, value: &str) -> (i32, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nagz-hir-spike"));
    let out = command.env(variable, value).arg(dir).arg("--facts").arg(dir.with_extension("index")).arg("check").output();
    let out = out.expect("the binary runs");
    (out.status.code().expect("an exit code"), String::from_utf8_lossy(&out.stderr).into_owned())
}

/// A script writes other code once what it reads is another, wherever that is.
#[test]
fn what_a_build_script_says_it_reads_is_part_of_the_key() {
    let script = |more: &str| {
        format!(
            "fn main() {{
                println!(\"cargo::rerun-if-changed=../facts-reads.txt\");
                println!(\"cargo::rerun-if-env-changed=NAGZ_FACTS_TEST\");
                {more}
                let made = std::fs::read_to_string(\"../facts-reads.txt\").expect(\"a file\");
                std::fs::write(std::path::Path::new(&std::env::var(\"OUT_DIR\").expect(\"set\")).join(\"made.rs\"), made).expect(\"a file\");
            }}"
        )
    };
    let lib = "include!(concat!(env!(\"OUT_DIR\"), \"/made.rs\"));\npub fn f() { make().unwrap(); }\n";
    let dir = krate("reads", &[("src/lib.rs", lib), ("build.rs", &script(""))]);
    let reads = dir.with_file_name("facts-reads.txt");
    let _ = std::fs::remove_file(dir.with_extension("index"));
    let gives = |ty: &str| std::fs::write(&reads, format!("pub fn make() -> {ty} {{ loop {{}} }}")).expect("a file");
    gives("Option<u8>");
    let (code, _, said) = facts(&dir, "build");
    assert_eq!(code, 0, "{said}");
    assert_eq!(facts(&dir, "check").1, at(&["src/lib.rs:2"]));
    gives("std::sync::MutexGuard<'static, u8>");
    is_refused(&dir, "what a build script reads: ");
    gives("Option<u8>");
    assert_eq!(facts(&dir, "check").0, 0);
    let (code, said) = check_with(&dir, "NAGZ_FACTS_TEST", "1");
    assert!(code == 3 && said.contains("variable for a build script: NAGZ_FACTS_TEST"), "{said}");
    // Another script can read something else: an update has that in its key.
    std::fs::write(dir.join("build.rs"), script("println!(\"cargo::rerun-if-changed=../facts-reads-too.txt\");")).expect("a file");
    is_refused(&dir, "build.rs is run at compile time");
    let (code, _, said) = facts(&dir, "update");
    assert_eq!(code, 0, "{said}");
    assert_eq!(facts(&dir, "check").0, 0);
    let too = dir.with_file_name("facts-reads-too.txt");
    std::fs::write(&too, "").expect("a file");
    is_refused(&dir, "facts-reads-too.txt");
    std::fs::remove_file(too).expect("a file");
}

/// For cargo such a script reads all of its package.
#[test]
fn a_build_script_that_says_nothing_may_read_the_sources() {
    let reads = "fn main() { assert!(!std::fs::read(\"src/a.rs\").unwrap().is_empty()); }";
    let links = "fn main() { if std::env::var(\"CARGO_CFG_TARGET_OS\").is_err() { println!(\"cargo::rustc-link-arg=-x\"); } }";
    for (name, script, refused) in [("says-nothing", reads, true), ("only-links", links, false)] {
        let dir = krate(name, &[("src/lib.rs", LIB), ("src/a.rs", A), ("build.rs", script)]);
        let _ = std::fs::remove_file(dir.with_extension("index"));
        assert_eq!(facts(&dir, "build").0, 0);
        assert_eq!(facts(&dir, "check").0, 0);
        std::fs::write(dir.join("src/a.rs"), format!("// A comment.\n{A}")).expect("a file");
        if refused {
            is_refused(&dir, "what a build script reads: ");
        } else {
            assert_eq!(facts(&dir, "check").0, 0);
        }
    }
}

/// A macro of the crate that an import in the body gives the name of std's isn't std's: this one drops a `Result`.
#[test]
fn a_macro_renamed_in_a_body_is_not_stds() {
    let lib = |h: &str| {
        format!(
            "#[macro_export]\nmacro_rules! dropping {{ ($a:expr) => {{ {{ $crate::make(); let _ = $a; }} }} }}\n\
             pub fn make() -> Result<u8, u8> {{ Ok(1) }}\npub fn h(a: bool) {{ {h} }}\n"
        )
    };
    let dir = krate("renamed", &[("src/lib.rs", &lib("let _ = a;"))]);
    let _ = std::fs::remove_file(dir.with_extension("index"));
    assert_eq!(facts(&dir, "build").0, 0);
    std::fs::write(dir.join("src/lib.rs"), lib("use crate::dropping as assert; assert!(a)")).expect("a file");
    let (code, _, said) = facts(&dir, "check");
    assert_eq!(code, 3, "{said}");
}

/// An edited item in which nothing can fire has its answer in its text, and one in which something may hasn't.
#[test]
fn an_edit_that_no_lint_can_fire_in_is_answered() {
    let dir = built("answered");
    let write = |b: &str| std::fs::write(dir.join("src/a.rs"), format!("{A}{b}")).expect("a file");
    write("pub fn b(n: u8) -> u8 { assert_eq!(n, 1); let m = n; m }\n");
    let (code, _, said) = facts(&dir, "check");
    assert_eq!(code, 0, "{said}");
    write("pub fn b(n: u8) -> u8 { make().unwrap(); n }\n");
    let (code, _, said) = facts(&dir, "check");
    assert!(code == 3 && said.contains("not known: src/a.rs:3 Fn b"), "{said}");
    // The place of a finding that the index has, and the item has none now.
    std::fs::write(dir.join("src/a.rs"), A.replace("make().unwrap();", "let a = make();")).expect("a file");
    let (code, found, said) = facts(&dir, "check");
    assert_eq!((code, found), (0, at(&["src/lib.rs:2", "src/lib.rs:3"])), "{said}");
    // The name is another macro's: what that writes isn't known.
    write("pub fn b(n: u8) -> u8 { assert_eq!(n, 1); n }\nmacro_rules! assert_eq { ($a:expr, $b:expr) => { make().unwrap() } }\n");
    let (code, _, said) = facts(&dir, "check");
    assert!(code == 3 && said.contains("not known: src/a.rs:3 Fn b"), "{said}");
}

/// cargo reads the configuration of the directories above too.
#[test]
fn a_configuration_above_is_part_of_the_key() {
    let above = Path::new(env!("CARGO_TARGET_TMPDIR")).join("facts-above");
    let _ = std::fs::remove_dir_all(&above);
    std::fs::create_dir_all(&above).expect("a directory");
    let made = built("below");
    let dir = above.join("below");
    std::fs::rename(&made, &dir).expect("the same file system");
    assert_eq!(facts(&dir, "build").0, 0);
    assert_eq!(facts(&dir, "check").0, 0);
    std::fs::create_dir_all(above.join(".cargo")).expect("a directory");
    std::fs::write(above.join(".cargo/config.toml"), "[build]\nrustflags = [\"--cfg=x\"]\n").expect("a file");
    is_refused(&dir, "config.toml");
}

/// cargo finds an example by its place, so the package has a crate more and its manifest is the same.
#[test]
fn a_new_example_is_a_crate_that_an_update_sees() {
    let dir = built("example");
    std::fs::create_dir_all(dir.join("examples")).expect("a directory");
    std::fs::write(dir.join("examples/e.rs"), "fn main() { example::a::make().unwrap(); }\n").expect("a file");
    let (code, found, said) = facts(&dir, "check");
    assert_eq!((code, found.len()), (3, 3), "{said}");
    let (code, _, said) = facts(&dir, "verify");
    assert_eq!(code, 0, "{said}");
    assert!(facts(&dir, "check").1.contains(&("examples/e.rs:1".to_owned(), "clippy::unwrap_used".to_owned())));
}

#[test]
fn the_lints_of_items_are_clippys() {
    are_clippys("items", include_str!("item_lints.rs.txt"), &["clone_on_copy", "large_enum_variant"]);
}

#[test]
fn needless_borrow_is_clippys() {
    are_clippys("borrows", include_str!("needless_borrow.rs.txt"), &["needless_borrow"]);
}

/// The marks of a file, the index and clippy, on that file. The marks are of these lints alone.
fn are_clippys(name: &str, text: &str, lints: &[&str]) {
    let dir = krate(name, &[("src/main.rs", text)]);
    let _ = std::fs::remove_file(dir.with_extension("index"));
    let mut marks = BTreeSet::new();
    for (n, line) in (1..).zip(text.lines()) {
        if let Some((before, lint)) = line.split_once("//~") {
            // `//~^` is about the line above, or the first above that isn't a mark.
            let up = usize::from(lint.starts_with('^'));
            assert!(up == 0 || before.trim().is_empty(), "line {n}");
            marks.insert((n - up, lint.trim_start_matches('^').trim().to_owned()));
        }
    }
    let ours: BTreeSet<_> = {
        let (code, found, said) = facts(&dir, "build");
        assert_eq!((code, found.len()), (0, 0), "{said}");
        let found = facts(&dir, "check").1.into_iter();
        let lint = |l: String| l.trim_start_matches("clippy::").to_owned();
        let found = found.map(|(at, l)| (at.rsplit_once(':').expect("a line").1.parse::<usize>().expect("a line"), lint(l)));
        found.filter(|(_, l)| lints.contains(&l.as_str())).collect()
    };
    let mut clippy = Command::new("cargo");
    clippy.args(["clippy", "--message-format=json", "--", "-Aclippy::all"]).args(lints.iter().map(|l| format!("-Wclippy::{l}")));
    let out = clippy.current_dir(&dir).env("CARGO_TARGET_DIR", dir.join("target")).output().expect("cargo runs");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let mut theirs = BTreeSet::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let message: serde_json::Value = serde_json::from_str(line).expect("JSON");
        let Some(code) = message["message"]["code"]["code"].as_str() else { continue };
        // rustc's own lints are on too.
        if !code.starts_with("clippy::") {
            continue;
        }
        let spans = message["message"]["spans"].as_array().expect("spans");
        let primary = spans.iter().find(|s| s["is_primary"] == true).expect("a primary span");
        let line = usize::try_from(primary["line_start"].as_u64().expect("a line")).expect("small");
        theirs.insert((line, code.trim_start_matches("clippy::").to_owned()));
    }
    let differ = |a: &BTreeSet<_>, b: &BTreeSet<_>| a.difference(b).cloned().collect::<Vec<(usize, String)>>();
    assert_eq!((differ(&theirs, &marks), differ(&marks, &theirs)), (vec![], vec![]), "clippy's alone, then the marks' alone");
    assert_eq!((differ(&ours, &marks), differ(&marks, &ours)), (vec![], vec![]), "the index's alone, then the marks' alone");
}

/// The declaration is as it was, and what the file held isn't there to be called clean.
#[test]
fn a_module_whose_file_goes_is_not_clean() {
    let dir = krate("gone", &[("src/lib.rs", "mod a;\n"), ("src/a.rs", "pub fn f() { Some(1u8).unwrap(); }\n")]);
    assert_eq!(facts(&dir, "build").0, 0);
    let index = std::fs::read(dir.with_extension("index")).expect("an index");
    std::fs::remove_file(dir.join("src/a.rs")).expect("a file");
    is_refused(&dir, "src/a.rs");
    // An update can't read it either, and leaves the index as it was.
    let (code, _, said) = facts(&dir, "update");
    assert!(code == 3 && said.contains("the file of `mod a;` at src/lib.rs:1"), "{said}");
    assert_eq!(std::fs::read(dir.with_extension("index")).expect("an index"), index);
}

/// rust-analyzer follows a link to a directory and the walk of the files doesn't: what is there has no fact.
#[test]
fn code_under_a_linked_directory_is_not_clean() {
    let dir = krate("linked", &[("src/lib.rs", "mod a;\n")]);
    let _ = std::fs::remove_file(dir.with_extension("index"));
    let real = dir.join("real");
    std::fs::create_dir_all(&real).expect("a directory");
    std::fs::write(real.join("mod.rs"), "pub fn f() { Some(1u8).unwrap(); }\n").expect("a file");
    std::fs::rename(&real, dir.with_extension("real"))
        .or_else(|_| {
            std::fs::remove_dir_all(dir.with_extension("real"))?;
            std::fs::rename(&real, dir.with_extension("real"))
        })
        .expect("the same file system");
    std::os::unix::fs::symlink(dir.with_extension("real"), dir.join("src/a")).expect("a link");
    let (code, _, said) = facts(&dir, "build");
    assert_eq!(code, 3, "{said}");
    assert!(said.contains("src/a/mod.rs") && said.contains("not saved"), "{said}");
    is_refused(&dir, "No such file");
}

/// One of the two would be ignored without a word, and `--errors` can load the workspace for another target.
#[test]
fn another_experiment_beside_it_is_refused() {
    let dir = krate("beside", &[("src/lib.rs", "pub fn f() {}\n")]);
    let index = dir.with_extension("index");
    let mut command = Command::new(env!("CARGO_BIN_EXE_nagz-hir-spike"));
    let out = command.arg(&dir).arg("--facts").arg(&index).args(["build", "--errors", "--no-default-features"]).output().expect("it runs");
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--facts takes no --errors"));
    assert!(!index.exists());
}
