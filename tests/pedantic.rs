//! The lints that are off unless asked for (clippy's `restriction` and `pedantic`): what turns them on, the options they
//! read, and what only a tree of files tells.

use nagz::{Cache, Config, Level, Lint, Memory, lint_files};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

/// What `lint_files` finds in a tree of `files`, as (path, line, lint).
fn found(files: &[(&str, &str)], config: &Config) -> Vec<(String, u32, Lint)> {
    let held = files.iter().map(|(path, text)| (PathBuf::from(path), text.as_bytes().to_vec()));
    let report = lint_files(&Memory::new(held), config, &mut Cache::default(), 2);
    report.findings.into_iter().map(|(path, f)| (path, f.line, f.lint)).collect()
}

fn manifest(extra: &str) -> String {
    format!("[package]\nname = \"a\"\nversion = \"0.0.0\"\n{extra}")
}

#[test]
fn a_build_script_prints_to_cargo_and_the_rest_of_the_package_doesn_t() {
    let manifest = manifest("[lints.clippy]\nprint_stdout = \"warn\"\nprint_stderr = \"warn\"\n");
    let files = [
        ("Cargo.toml", manifest.as_str()),
        ("src/lib.rs", "pub fn f() { println!(\"a\"); eprintln!(\"b\"); }\n"),
        ("build.rs", "mod helper;\nfn main() { println!(\"cargo:rerun-if-changed=build.rs\"); eprintln!(\"b\"); }\n"),
        ("helper.rs", "pub fn h() { println!(\"cargo:rustc-cfg=x\"); eprintln!(\"c\"); }\n"),
    ];
    let mut at = found(&files, &Config::with_every_preview());
    at.sort();
    let want = |path: &str, line, lint| (path.to_string(), line, lint);
    assert_eq!(
        at,
        [
            want("build.rs", 2, Lint::PrintStderr),
            want("helper.rs", 1, Lint::PrintStderr),
            want("src/lib.rs", 1, Lint::PrintStderr),
            want("src/lib.rs", 1, Lint::PrintStdout),
        ]
    );
}

#[test]
fn pedantic_in_a_manifest_turns_on_its_lints_by_priority() {
    let text = "pub fn f() -> u64 { 1234567 }\n";
    let lints = |lints: &str| {
        let manifest = manifest(lints);
        found(&[("Cargo.toml", &manifest), ("src/lib.rs", text)], &Config::with_every_preview()).len()
    };
    assert_eq!(lints(""), 0);
    assert_eq!(lints("[lints.clippy]\npedantic = \"warn\"\n"), 1);
    assert_eq!(lints("[lints.clippy]\npedantic = { level = \"warn\", priority = -1 }\nunreadable_literal = \"allow\"\n"), 0);
    assert_eq!(lints("[lints.clippy]\npedantic = { level = \"warn\", priority = 1 }\nunreadable_literal = \"allow\"\n"), 1);
    assert_eq!(lints("[lints.clippy]\nunreadable_literal = \"warn\"\n"), 1);
}

#[test]
fn the_command_line_comes_after_the_manifest_and_before_attributes() {
    let text = "#[allow(clippy::unreadable_literal, reason = \"x\")]\npub fn f() -> u64 { 1234567 }\npub fn g() -> u64 { 1234567 }\n";
    let manifest = manifest("[lints.clippy]\nunreadable_literal = \"allow\"\n");
    let files = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", text)];
    let lines = |config: &Config| found(&files, config).into_iter().map(|(_, line, _)| line).collect::<Vec<_>>();
    assert_eq!(lines(&Config::with_every_preview()), [] as [u32; 0]);
    let mut config = Config::with_every_preview();
    config.set_on_command_line("clippy::pedantic", Level::Warn);
    assert_eq!(lines(&config), [3]);
    config.set_on_command_line("clippy::unreadable_literal", Level::Allow);
    assert_eq!(lines(&config), [] as [u32; 0]);
    config.set_on_command_line("clippy::unreadable_literal", Level::Deny);
    assert_eq!(lines(&config), [3]);
}

const ALLOWS: &str = "[lints.clippy]\nallow_attributes = \"warn\"\n";

#[test]
fn the_rust_version_of_a_package_is_the_msrv_that_clippy_toml_doesn_t_give() {
    let text = "#[allow(dead_code)]\nfn f() {}\n";
    let at = |version: &str, clippy: Option<&str>| {
        let manifest = manifest(&format!("{version}{ALLOWS}"));
        let mut files = vec![("Cargo.toml", manifest.as_str()), ("src/lib.rs", text)];
        files.extend(clippy.map(|c| ("clippy.toml", c)));
        found(&files, &Config::with_every_preview()).len()
    };
    assert_eq!(at("", None), 1);
    assert_eq!(at("rust-version = \"1.80\"\n", None), 0);
    assert_eq!(at("rust-version = \"1.81.0\"\n", None), 1);
    assert_eq!(at("rust-version = \"1.80\"\n", Some("msrv = \"1.82\"")), 1);
    assert_eq!(at("rust-version = \"1.82\"\n", Some("msrv = \"1.80\"")), 0);
}

#[test]
fn a_member_that_inherits_the_workspace_rust_version_has_it() {
    let root = "[workspace]\nmembers = [\"a\"]\n[workspace.package]\nrust-version = \"1.80\"\n";
    let member = format!("{}rust-version.workspace = true\n{ALLOWS}", manifest(""));
    let text = "#[allow(dead_code)]\nfn f() {}\n";
    let files = [("Cargo.toml", root), ("a/Cargo.toml", member.as_str()), ("a/src/lib.rs", text)];
    assert_eq!(found(&files, &Config::with_every_preview()), []);
    let root = root.replace("1.80", "1.81");
    let files = [("Cargo.toml", root.as_str()), ("a/Cargo.toml", member.as_str()), ("a/src/lib.rs", text)];
    assert_eq!(found(&files, &Config::with_every_preview()).len(), 1);
}

/// A directory under `CARGO_TARGET_TMPDIR`, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        static N: AtomicU32 = AtomicU32::new(0);
        let name = format!("nagz-test-pedantic-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed));
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        std::fs::create_dir_all(path.join("src")).expect("a directory");
        // Nearer than nagz's own, which is above the tests' directory.
        std::fs::write(Path::new(env!("CARGO_TARGET_TMPDIR")).join("clippy.toml"), "").expect("a file");
        Dir(path)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_binary_takes_the_flags_of_rustc_for_a_group() {
    let d = Dir::new();
    std::fs::write(d.0.join("Cargo.toml"), manifest("")).expect("a file");
    std::fs::write(d.0.join("src/lib.rs"), "pub fn f() -> u64 { 1234567 }\n").expect("a file");
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_nagz")).arg(&d.0).args(["--preview", "all"]).args(args).output().expect("nagz runs");
        (out.status.code(), String::from_utf8_lossy(&out.stdout).matches("unreadable_literal").count())
    };
    assert_eq!(run(&[]), (Some(0), 0));
    assert_eq!(run(&["-W", "clippy::pedantic"]), (Some(0), 1));
    assert_eq!(run(&["-Wclippy::pedantic"]), (Some(0), 1));
    assert_eq!(run(&["--warn", "clippy::unreadable_literal"]), (Some(0), 1));
    assert_eq!(run(&["-D", "clippy::pedantic"]), (Some(1), 1));
    assert_eq!(run(&["-W", "clippy::pedantic", "-A", "clippy::unreadable_literal"]), (Some(0), 0));
    assert_eq!(run(&["-W", "clippy::pedantic", "-D", "warnings"]), (Some(1), 1));
}
