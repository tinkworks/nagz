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

#[test]
fn deny_warnings_fails_on_a_finding_at_warn() {
    let d = repo();
    // `old.rs` has a finding at warn; `new.rs` gets one that an attribute keeps at warn.
    assert_eq!(d.nagz(&[]).status.code(), Some(0));
    for args in [&["-D", "warnings"][..], &["-Dwarnings"], &["--deny", "warnings"], &["--deny=warnings"]] {
        let out = d.nagz(args);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(out.status.code(), Some(1), "{args:?} {stdout}");
        assert!(stdout.contains("error: ") && !stdout.contains("warning: "), "{args:?} {stdout}");
    }
    assert_eq!(d.nagz(&["-D", "warnings", "--base", "main"]).status.code(), Some(0));
    d.write("src/new.rs", "pub fn loud(o: Option<u8>) -> u8 {\n    o.unwrap()\n}\n");
    assert_eq!(d.nagz(&["-D", "warnings", "--base", "main"]).status.code(), Some(1));
    d.write("src/new.rs", "#![warn(warnings)]\npub fn loud(o: Option<u8>) -> u8 {\n    o.unwrap()\n}\n");
    assert_eq!(d.nagz(&["-D", "warnings", "--base", "main"]).status.code(), Some(0));
    assert_eq!(d.nagz(&["-D", "clippy::todo"]).status.code(), Some(2));
    assert_eq!(d.nagz(&["-D"]).status.code(), Some(2));
}

#[test]
fn a_cache_from_a_run_without_deny_warnings_is_not_its_answer() {
    let d = repo();
    let cache = d.0.join("cache.json");
    let cache = cache.to_str().expect("a path in UTF-8");
    assert_eq!(d.nagz(&["--cache", cache]).status.code(), Some(0));
    assert_eq!(d.nagz(&["--cache", cache, "-D", "warnings"]).status.code(), Some(1));
    assert_eq!(d.nagz(&["--cache", cache]).status.code(), Some(0));
}

#[test]
fn a_finding_that_one_of_two_crates_denies_fails() {
    let d = Dir::new();
    d.write("Cargo.toml", "[package]\nname = \"a\"\n");
    d.write("src/lib.rs", "pub mod m;\n");
    d.write("src/main.rs", "#![deny(clippy::unwrap_used)]\nmod m;\nfn main() {}\n");
    d.write("src/m.rs", "pub fn f(o: Option<u8>) -> u8 { o.unwrap() }\n");
    let out = d.nagz(&[]);
    assert_eq!(out.status.code(), Some(1), "{}", String::from_utf8_lossy(&out.stdout));
}
