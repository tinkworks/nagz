//! The built binary: `--base` in a git checkout, and its exit codes.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

/// A directory under `CARGO_TARGET_TMPDIR`, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        static N: AtomicU32 = AtomicU32::new(0);
        let name = format!("nagz-test-cli-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed));
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        std::fs::create_dir_all(&path).expect("a directory");
        Dir(path)
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.0.join(rel);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
        std::fs::write(path, text).expect("a file");
    }

    fn git(&self, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(&self.0)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .expect("git runs");
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    fn nagz(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_nagz")).arg(&self.0).args(args).output().expect("nagz runs")
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const MANIFEST: &str =
    "[package]\nname = \"a\"\n[lints]\nworkspace = true\n[workspace.lints.clippy]\nunwrap_used = \"warn\"\ndbg_macro = \"deny\"\n";

fn repo() -> Dir {
    let d = Dir::new();
    d.write("Cargo.toml", MANIFEST);
    d.write("src/lib.rs", "mod old;\nmod new;\n");
    d.write("src/old.rs", "pub fn f(o: Option<u8>) -> u8 {\n    o.unwrap()\n}\n");
    d.write("src/new.rs", "pub fn quiet() {}\n");
    d.write("src/untouched.rs", "pub fn u(o: Option<u8>) -> u8 { o.unwrap() }\n");
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["add", "-A"]);
    d.git(&["commit", "-q", "-m", "base"]);
    d
}

#[test]
fn base_prints_only_what_the_change_adds() {
    let d = repo();
    // The old finding moves down a line; a new one comes in a committed file and in an untracked one.
    d.write("src/old.rs", "\npub fn f(o: Option<u8>) -> u8 {\n    o.unwrap()\n}\n");
    d.write("src/new.rs", "pub fn quiet(o: Option<u8>) -> u8 {\n    o.unwrap()\n}\n");
    d.write("src/extra.rs", "pub fn e(o: Option<u8>) -> u8 { o.unwrap() }\n");
    let out = d.nagz(&["--base", "main"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stdout}{stderr}");
    assert!(stdout.contains("--> src/new.rs:2:5"), "{stdout}");
    assert!(stdout.contains("--> src/extra.rs:1:"), "{stdout}");
    assert!(!stdout.contains("src/old.rs") && !stdout.contains("src/untouched.rs"), "{stdout}");
    assert!(stderr.contains("changed=3 ") && stderr.contains("added=2 "), "{stderr}");
}

#[test]
fn base_fails_on_an_added_finding_at_deny() {
    let d = repo();
    d.write("src/new.rs", "pub fn quiet(x: u8) -> u8 {\n    dbg!(x)\n}\n");
    let out = d.nagz(&["--base", "main"]);
    assert_eq!(out.status.code(), Some(1), "{}", String::from_utf8_lossy(&out.stdout));
}

#[test]
fn base_with_no_change_adds_nothing() {
    let d = repo();
    let out = d.nagz(&["--base", "main"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
}

#[test]
fn an_unknown_revision_and_a_missing_one_are_errors_of_their_own() {
    let d = repo();
    assert_eq!(d.nagz(&["--base", "no-such-rev"]).status.code(), Some(3));
    assert_eq!(d.nagz(&["--base"]).status.code(), Some(2));
}

#[cfg(unix)]
#[test]
fn a_symlinked_file_is_skipped_on_both_sides() {
    let d = repo();
    d.write("shared/gen.rs", "pub fn g(o: Option<u8>) -> u8 { o.unwrap() }\n");
    std::os::unix::fs::symlink("../shared/gen.rs", d.0.join("src/gen.rs")).expect("a symlink");
    d.write("src/lib.rs", "mod old;\nmod new;\nmod gen;\n");
    d.git(&["add", "-A"]);
    d.git(&["commit", "-q", "-m", "link"]);
    d.write("src/lib.rs", "mod old;\nmod new;\nmod gen;\npub fn q() {}\n");
    let out = d.nagz(&["--base", "main"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{stdout}");
    assert!(!stdout.contains("src/gen.rs"), "{stdout}");
}

#[test]
fn a_tree_named_dot_hands_a_parent_s_allow_down() {
    let d = Dir::new();
    d.write("Cargo.toml", MANIFEST);
    d.write("src/lib.rs", "pub mod a;\n");
    d.write("src/a.rs", "#![allow(clippy::unwrap_used)]\nmod b;\n");
    d.write("src/a/b.rs", "pub fn f(o: Option<u8>) -> u8 { o.unwrap() }\n");
    let out = Command::new(env!("CARGO_BIN_EXE_nagz")).arg(".").current_dir(&d.0).output().expect("nagz runs");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
}

/// Runs nagz in `dir` with these arguments and no others.
fn nagz_in(dir: &Dir, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nagz")).args(args).current_dir(&dir.0).output().expect("nagz runs")
}

#[test]
fn the_directory_goes_anywhere_and_is_the_current_one_when_left_out() {
    let d = repo();
    for args in [&[][..], &["."], &["--threads", "2"], &["--threads", "2", "."], &[".", "--threads", "2"], &["--cache", "target/c"]] {
        let out = nagz_in(&d, args);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("--> src/old.rs:2:5"), "{args:?}: {stdout}{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(out.status.code(), Some(0), "{args:?}");
    }
    // An option is never the directory: without its own directory `--base` reads this one's git.
    let out = nagz_in(&d, &["--base", "main"]);
    assert_eq!((out.status.code(), out.stdout.len()), (Some(0), 0));
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("base="));
}

/// None of these says what to check, and a run that checks nothing isn't a pass.
#[test]
fn a_wrong_argument_is_not_a_pass() {
    let d = repo();
    let wrong = [
        &["no-such-directory"][..],
        &["src/lib.rs"],
        &[""],
        &[".", "src"],
        &["--no-such-option"],
        &["-h"],
        &[".", "--threads"],
        &[".", "--threads", "many"],
        &[".", "--cache"],
        &[".", "--cache", "--threads", "2"],
        &[".", "--base"],
        &[".", "--base", "--cache", "c"],
        &[".", "--force-warn"],
        &[".", "--force-warn", "clippy::no_such_lint"],
        &["--document-private-items"],
        &["--package", "a"],
        &["no-such-directory", "--doc-links"],
        &["--doc-links", "no-such-directory"],
        &["--doc-links", "--package"],
        &["--doc-links", "--package", "--document-private-items"],
    ];
    for args in wrong {
        let out = nagz_in(&d, args);
        assert_eq!((out.status.code(), out.stdout.len()), (Some(2), 0), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        assert!(!out.stderr.is_empty(), "{args:?}");
    }
}

/// Without the `types` feature there is no answer to give, and that isn't a pass.
#[cfg(not(feature = "types"))]
#[test]
fn doc_links_need_the_feature() {
    let dir = Dir::new();
    dir.write("src/lib.rs", "//! [`Gone`]\n");
    let out = dir.nagz(&["--doc-links"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--features types"));
}

#[test]
fn doc_link_options_need_doc_links() {
    let dir = Dir::new();
    let other_checks = ["--doc-links", "--force-warn", "clippy::todo"];
    for args in [&["--document-private-items"][..], &["--package", "x"], &["--package"], &other_checks] {
        assert_eq!(dir.nagz(args).status.code(), Some(2), "{args:?}");
    }
}
